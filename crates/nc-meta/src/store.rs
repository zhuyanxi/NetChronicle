//! SQLite-backed metadata: identity registry, id watermarks and the metric
//! catalog.
//!
//! # Why SQLite and not the graph store
//!
//! Everything here is *about* the data rather than *the* data: which dense id
//! belongs to which (kind, key), how far the id allocator has advanced, which
//! segment files exist and which series they hold. Keeping that in a boring,
//! transactional store buys three things the temporal engine deliberately does
//! not implement itself:
//!
//! * crash-consistent id watermarks, so an id is never handed out twice even if
//!   the process dies between a reservation and a checkpoint;
//! * an operator-queryable catalog (sqlite3 CLI, any BI tool) that never risks
//!   touching the engine's own files;
//! * a single writer-lock domain shared with the job scheduler, which is what
//!   makes "checkpoint before flush" style ordering expressible.
//!
//! Everything is written through prepared statements inside explicit
//! transactions; the connection runs in WAL mode with `synchronous=FULL` so a
//! committed catalog row survives a power cut.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use nc_core::db::{Catalog, SegmentRow, SeriesRow};
use nc_core::graph::store::IdKind;
use nc_core::metrics::store::Owner;
use nc_core::{EntityId, NcError, NcResult, RelationId};
use parking_lot::Mutex;
use rusqlite::{params, Connection, OptionalExtension};

/// Milliseconds since the Unix epoch (the unit the scheduler works in).
pub fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn map_err(e: rusqlite::Error) -> NcError {
    NcError::Unavailable(format!("sqlite: {e}"))
}

#[cfg(feature = "test-failpoints")]
fn failpoint(name: &'static str) -> NcResult<()> {
    nc_core::failpoints::hit(name)
        .map_err(|msg| NcError::Unavailable(format!("sqlite failpoint: {msg}")))
}

#[cfg(not(feature = "test-failpoints"))]
fn failpoint(_name: &'static str) -> NcResult<()> {
    Ok(())
}

/// The metadata database.
pub struct MetaStore {
    conn: Mutex<Connection>,
    path: PathBuf,
}

impl std::fmt::Debug for MetaStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MetaStore")
            .field("path", &self.path)
            .finish()
    }
}

/// Schema version bumped whenever a migration is added.
pub const SCHEMA_VERSION: i64 = 2;

const CONNECTION_SETTINGS: &str = r#"
PRAGMA journal_mode=WAL;
PRAGMA synchronous=FULL;
PRAGMA foreign_keys=ON;
"#;

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS schema_meta (
  key TEXT PRIMARY KEY,
  value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS seq (
  name TEXT PRIMARY KEY,
  high_water INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS entity_registry (
  id INTEGER PRIMARY KEY,
  kind TEXT NOT NULL,
  key TEXT NOT NULL,
  UNIQUE(kind, key)
);

CREATE TABLE IF NOT EXISTS relation_registry (
  id INTEGER PRIMARY KEY,
  src INTEGER NOT NULL,
  dst INTEGER NOT NULL,
  rel_type TEXT NOT NULL,
  UNIQUE(src, dst, rel_type)
);

CREATE TABLE IF NOT EXISTS metric_symbols (
  id INTEGER PRIMARY KEY,
  name TEXT NOT NULL UNIQUE
);

CREATE TABLE IF NOT EXISTS series (
  id INTEGER PRIMARY KEY,
  owner_kind TEXT NOT NULL,
  owner_id INTEGER NOT NULL,
  metric_id INTEGER NOT NULL,
  UNIQUE(owner_kind, owner_id, metric_id)
);

CREATE TABLE IF NOT EXISTS segments (
  id INTEGER PRIMARY KEY,
  path TEXT NOT NULL,
  start_ts INTEGER NOT NULL,
  end_ts INTEGER NOT NULL,
  bytes INTEGER NOT NULL,
  series_count INTEGER NOT NULL,
  created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS segment_series (
  segment_id INTEGER NOT NULL,
  series_id INTEGER NOT NULL,
  PRIMARY KEY (segment_id, series_id)
);

CREATE INDEX IF NOT EXISTS idx_segments_range ON segments(start_ts, end_ts);

CREATE TABLE IF NOT EXISTS jobs (
  name TEXT PRIMARY KEY,
  kind TEXT NOT NULL,
  interval_secs INTEGER NOT NULL,
  enabled INTEGER NOT NULL DEFAULT 1,
  next_run_at INTEGER NOT NULL,
  last_run_at INTEGER,
  last_status TEXT,
  last_error TEXT,
  created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS job_runs (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  job_name TEXT NOT NULL,
  trigger_kind TEXT NOT NULL,
  status TEXT NOT NULL,
  attempt INTEGER NOT NULL DEFAULT 1,
  worker TEXT,
  lease_until INTEGER,
  queued_at INTEGER NOT NULL,
  started_at INTEGER,
  finished_at INTEGER,
  detail TEXT,
  error TEXT
);

CREATE INDEX IF NOT EXISTS idx_runs_status ON job_runs(status, queued_at);
CREATE INDEX IF NOT EXISTS idx_runs_job ON job_runs(job_name, id);

CREATE TABLE IF NOT EXISTS leases (
  name TEXT PRIMARY KEY,
  owner TEXT NOT NULL,
  expires_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS settings (
  key TEXT PRIMARY KEY,
  value TEXT NOT NULL
);
"#;

impl MetaStore {
    /// Opens (or creates) the metadata database at `path`.
    pub fn open(path: impl AsRef<Path>) -> NcResult<Self> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| NcError::io(parent.display().to_string(), e))?;
        }
        let conn = Connection::open(&path).map_err(map_err)?;
        Self::init(conn, path)
    }

    /// Opens a throwaway in-memory database (tests).
    pub fn open_in_memory() -> NcResult<Self> {
        let conn = Connection::open_in_memory().map_err(map_err)?;
        Self::init(conn, PathBuf::from(":memory:"))
    }

    fn init(conn: Connection, path: PathBuf) -> NcResult<Self> {
        conn.execute_batch(CONNECTION_SETTINGS).map_err(map_err)?;
        let store = MetaStore {
            conn: Mutex::new(conn),
            path,
        };
        store.migrate()?;
        Ok(store)
    }

    pub fn migrate(&self) -> NcResult<()> {
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(map_err)?;
        let initialized: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='schema_meta')",
            [],
            |row| row.get(0),
        ).map_err(map_err)?;
        let version = if initialized {
            let raw: String = tx
                .query_row(
                    "SELECT value FROM schema_meta WHERE key='version'",
                    [],
                    |row| row.get(0),
                )
                .map_err(map_err)?;
            raw.parse::<i64>()
                .ok()
                .filter(|version| (1..=SCHEMA_VERSION).contains(version))
                .ok_or_else(|| NcError::Unavailable(format!("unsupported schema version: {raw}")))?
        } else {
            0
        };
        for target in version + 1..=SCHEMA_VERSION {
            match target {
                1 => tx.execute_batch(SCHEMA).map_err(map_err)?,
                2 => {
                    tx.execute_batch("CREATE TABLE schema_migrations (version INTEGER PRIMARY KEY, applied_at INTEGER NOT NULL);
                        CREATE TABLE IF NOT EXISTS metric_commits (
                            revision INTEGER PRIMARY KEY AUTOINCREMENT,
                            segment_id INTEGER NOT NULL REFERENCES segments(id) ON DELETE CASCADE
                        );
                        CREATE INDEX IF NOT EXISTS metric_commit_segment ON metric_commits(segment_id);
                        CREATE TABLE IF NOT EXISTS metric_revisions (
                            series_id INTEGER NOT NULL, ts INTEGER NOT NULL,
                            revision INTEGER NOT NULL REFERENCES metric_commits(revision) ON DELETE CASCADE,
                            value REAL NOT NULL, PRIMARY KEY(series_id,ts,revision)
                        ) WITHOUT ROWID;
                        CREATE INDEX IF NOT EXISTS metric_revision_gc ON metric_revisions(revision);
                        CREATE TABLE IF NOT EXISTS metric_rollups (
                            series_id INTEGER NOT NULL, revision INTEGER NOT NULL,
                            start_ts INTEGER NOT NULL, end_ts INTEGER NOT NULL, step INTEGER NOT NULL,
                            payload TEXT NOT NULL, UNIQUE(series_id, revision, start_ts, end_ts, step)
                        );
                        CREATE TRIGGER IF NOT EXISTS invalidate_rollups AFTER DELETE ON metric_commits
                        BEGIN DELETE FROM metric_rollups WHERE revision >= OLD.revision; END;").map_err(map_err)?;
                }
                _ => return Err(NcError::Unavailable(format!("missing migration {target}"))),
            }
            if target >= 2 {
                tx.execute(
                    "INSERT INTO schema_migrations VALUES (?1, ?2)",
                    params![target, now_millis()],
                )
                .map_err(map_err)?;
            }
            tx.execute(
                "INSERT INTO schema_meta(key, value) VALUES('version', ?1)
                 ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                params![target.to_string()],
            )
            .map_err(map_err)?;
        }
        tx.commit().map_err(map_err)
    }

    pub fn metric_history(
        &self,
        series: u64,
        from: i64,
        to: i64,
        revision: u64,
    ) -> NcResult<Vec<nc_core::metrics::Point>> {
        let revision = i64::try_from(revision)
            .map_err(|_| NcError::Invalid("metric_tx out of range".into()))?;
        let conn = self.conn.lock();
        Self::history_points(&conn, series, from, to, revision)
    }

    fn history_points(
        conn: &Connection,
        series: u64,
        from: i64,
        to: i64,
        revision: i64,
    ) -> NcResult<Vec<nc_core::metrics::Point>> {
        let mut statement = conn
            .prepare(
                "SELECT ts, value FROM (
            SELECT ts, value, row_number() OVER (PARTITION BY ts ORDER BY revision DESC) AS position
            FROM metric_revisions WHERE series_id=?1 AND ts>=?2 AND ts<?3 AND revision<=?4
        ) WHERE position=1 ORDER BY ts",
            )
            .map_err(map_err)?;
        let rows = statement
            .query_map(params![series, from, to, revision], |row| {
                Ok(nc_core::metrics::Point {
                    ts: row.get(0)?,
                    value: row.get(1)?,
                })
            })
            .map_err(map_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(map_err)
    }

    pub fn metric_rollup(
        &self,
        series: u64,
        from: i64,
        to: i64,
        revision: u64,
        step: i64,
    ) -> NcResult<
        Option<(
            Vec<nc_core::metrics::store::Bucket>,
            nc_core::metrics::store::Aggregate,
        )>,
    > {
        use nc_core::metrics::store::{Aggregate, MetricStore};
        if !matches!(step, 300_000_000 | 3_600_000_000)
            || from % step != 0
            || to % step != 0
            || from >= to
            || to.abs_diff(from) / step as u64 > 288
        {
            return Ok(None);
        }
        let revision = i64::try_from(revision)
            .map_err(|_| NcError::Invalid("metric_tx out of range".into()))?;
        let mut conn = self.conn.lock();
        let tx = conn.transaction().map_err(map_err)?;
        let cached: Option<String> = tx.query_row("SELECT payload FROM metric_rollups WHERE series_id=?1 AND revision=?2 AND start_ts=?3 AND end_ts=?4 AND step=?5", params![series, revision, from, to, step], |row| row.get(0)).optional().map_err(map_err)?;
        if let Some(payload) = cached {
            return serde_json::from_str(&payload)
                .map(Some)
                .map_err(|err| NcError::Unavailable(err.to_string()));
        }
        let exists: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM metric_commits WHERE revision=?1)",
                [revision],
                |row| row.get(0),
            )
            .map_err(map_err)?;
        if !exists {
            return Ok(None);
        }
        let points = Self::history_points(&tx, series, from, to, revision)?;
        let Some(summary) = Aggregate::of(&points) else {
            return Ok(None);
        };
        let result = (MetricStore::bucket_points(&points, from, step)?, summary);
        let payload =
            serde_json::to_string(&result).map_err(|err| NcError::Unavailable(err.to_string()))?;
        tx.execute(
            "INSERT INTO metric_rollups VALUES(?1,?2,?3,?4,?5,?6)",
            params![series, revision, from, to, step, payload],
        )
        .map_err(map_err)?;
        tx.execute("DELETE FROM metric_rollups WHERE rowid IN (SELECT rowid FROM metric_rollups ORDER BY rowid DESC LIMIT -1 OFFSET 1024)", []).map_err(map_err)?;
        tx.commit().map_err(map_err)?;
        Ok(Some(result))
    }

    /// Path of the database file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Current schema version recorded in the file.
    pub fn schema_version(&self) -> NcResult<i64> {
        let conn = self.conn.lock();
        let v: Option<String> = conn
            .query_row(
                "SELECT value FROM schema_meta WHERE key='version'",
                [],
                |r| r.get(0),
            )
            .optional()
            .map_err(map_err)?;
        Ok(v.and_then(|s| s.parse().ok()).unwrap_or(0))
    }

    /// Rows in the entity registry.
    pub fn entity_count(&self) -> NcResult<i64> {
        let conn = self.conn.lock();
        conn.query_row("SELECT COUNT(*) FROM entity_registry", [], |r| r.get(0))
            .map_err(map_err)
    }

    /// Rows in the series catalog.
    pub fn series_count(&self) -> NcResult<i64> {
        let conn = self.conn.lock();
        conn.query_row("SELECT COUNT(*) FROM series", [], |r| r.get(0))
            .map_err(map_err)
    }

    /// Reads a setting.
    pub fn setting(&self, key: &str) -> NcResult<Option<String>> {
        let conn = self.conn.lock();
        conn.query_row(
            "SELECT value FROM settings WHERE key=?1",
            params![key],
            |r| r.get(0),
        )
        .optional()
        .map_err(map_err)
    }

    /// Writes a setting.
    pub fn set_setting(&self, key: &str, value: &str) -> NcResult<()> {
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO settings(key, value) VALUES(?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![key, value],
        )
        .map_err(map_err)?;
        Ok(())
    }

    /// Borrows the connection for the scheduler.
    pub(crate) fn conn_guard(&self) -> parking_lot::MutexGuard<'_, Connection> {
        self.conn.lock()
    }

    /// Runs the lightweight integrity probe used by `/v1/health`.
    ///
    /// `PRAGMA quick_check(1)` walks the database's b-trees and returns a
    /// single row: `"ok"` when the file is structurally sound, or the first
    /// integrity error otherwise. Any other result (or SQLite error) is
    /// treated as a failure. A final `SELECT 1` confirms the connection can
    /// still execute a statement. The probe is read-only.
    pub fn integrity_ok(&self) -> bool {
        let conn = self.conn.lock();
        let quick: Result<String, _> = conn.query_row("PRAGMA quick_check(1)", [], |r| r.get(0));
        match quick {
            Ok(ref value) if value == "ok" => {}
            _ => return false,
        }
        conn.query_row("SELECT 1", [], |r| r.get::<_, i64>(0))
            .is_ok()
    }
}

impl Catalog for MetaStore {
    fn reserve_id(&self, kind: IdKind, high_water: u64) -> NcResult<()> {
        failpoint("meta.reserve_id.before")?;
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO seq(name, high_water) VALUES(?1, ?2)
             ON CONFLICT(name) DO UPDATE SET high_water=MAX(seq.high_water, excluded.high_water)",
            params![kind.as_str(), high_water as i64],
        )
        .map_err(map_err)?;
        Ok(())
    }

    fn id_high_water(&self, kind: IdKind) -> NcResult<u64> {
        let conn = self.conn.lock();
        let v: Option<i64> = conn
            .query_row(
                "SELECT high_water FROM seq WHERE name=?1",
                params![kind.as_str()],
                |r| r.get(0),
            )
            .optional()
            .map_err(map_err)?;
        Ok(v.unwrap_or(0).max(0) as u64)
    }

    fn save_segment(&self, row: &SegmentRow) -> NcResult<()> {
        self.publish_segment(row, &[], &[]).map(|_| ())
    }

    fn publish_segment(
        &self,
        row: &SegmentRow,
        samples: &[(u64, u32, Vec<nc_core::metrics::Point>)],
        sources: &[nc_core::metrics::segment::SegmentMeta],
    ) -> NcResult<Option<u64>> {
        let mut conn = self.conn.lock();
        failpoint("meta.save_segment.before")?;
        let tx = conn.transaction().map_err(map_err)?;
        tx.execute(
            "INSERT INTO segments(id, path, start_ts, end_ts, bytes, series_count, created_at)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(id) DO UPDATE SET path=excluded.path, start_ts=excluded.start_ts,
               end_ts=excluded.end_ts, bytes=excluded.bytes, series_count=excluded.series_count",
            params![
                row.id as i64,
                row.path,
                row.start,
                row.end,
                row.bytes as i64,
                row.series.len() as i64,
                now_millis()
            ],
        )
        .map_err(map_err)?;
        tx.execute(
            "DELETE FROM segment_series WHERE segment_id=?1",
            params![row.id as i64],
        )
        .map_err(map_err)?;
        {
            let mut stmt = tx
                .prepare(
                    "INSERT OR IGNORE INTO segment_series(segment_id, series_id) VALUES(?1, ?2)",
                )
                .map_err(map_err)?;
            for sid in &row.series {
                stmt.execute(params![row.id as i64, *sid as i64])
                    .map_err(map_err)?;
            }
        }
        for source in sources {
            tx.execute(
                "UPDATE metric_commits SET segment_id=?1 WHERE segment_id=?2",
                params![row.id, source.id],
            )
            .map_err(map_err)?;
        }
        let mut revision = None;
        if !samples.is_empty() {
            tx.execute(
                "INSERT INTO metric_commits(segment_id) VALUES (?1)",
                params![row.id],
            )
            .map_err(map_err)?;
            let current = tx.last_insert_rowid();
            let mut insert = tx.prepare("INSERT INTO metric_revisions(series_id,ts,revision,value) VALUES (?1,?2,?3,?4)").map_err(map_err)?;
            for (series, _, points) in samples {
                for point in points {
                    insert
                        .execute(params![series, point.ts, current, point.value])
                        .map_err(map_err)?;
                }
            }
            revision = Some(current as u64);
        }
        tx.commit().map_err(map_err)?;
        Ok(revision)
    }

    fn load_segments(&self) -> NcResult<Vec<SegmentRow>> {
        let conn = self.conn.lock();
        let mut stmt = conn
            .prepare("SELECT id, path, start_ts, end_ts, bytes FROM segments ORDER BY id")
            .map_err(map_err)?;
        let rows: Vec<(i64, String, i64, i64, i64)> = stmt
            .query_map([], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })
            .map_err(map_err)?
            .collect::<Result<_, _>>()
            .map_err(map_err)?;
        let mut out = Vec::with_capacity(rows.len());
        let mut ss = conn
            .prepare("SELECT series_id FROM segment_series WHERE segment_id=?1 ORDER BY series_id")
            .map_err(map_err)?;
        for (id, path, start, end, bytes) in rows {
            let series: Vec<u64> = ss
                .query_map(params![id], |r| r.get::<_, i64>(0))
                .map_err(map_err)?
                .collect::<Result<Vec<i64>, _>>()
                .map_err(map_err)?
                .into_iter()
                .map(|v| v as u64)
                .collect();
            out.push(SegmentRow {
                id: id as u64,
                path,
                start,
                end,
                series,
                bytes: bytes as u64,
            });
        }
        Ok(out)
    }

    fn delete_segment(&self, id: u64) -> NcResult<()> {
        let mut conn = self.conn.lock();
        failpoint("meta.delete_segment.before")?;
        let tx = conn.transaction().map_err(map_err)?;
        tx.execute(
            "DELETE FROM segment_series WHERE segment_id=?1",
            params![id as i64],
        )
        .map_err(map_err)?;
        tx.execute("DELETE FROM segments WHERE id=?1", params![id as i64])
            .map_err(map_err)?;
        tx.commit().map_err(map_err)?;
        Ok(())
    }

    fn save_series(&self, rows: &[SeriesRow]) -> NcResult<()> {
        let mut conn = self.conn.lock();
        failpoint("meta.save_series.before")?;
        let tx = conn.transaction().map_err(map_err)?;
        {
            let mut stmt = tx
                .prepare(
                    "INSERT INTO series(id, owner_kind, owner_id, metric_id) VALUES(?1, ?2, ?3, ?4)
                     ON CONFLICT(id) DO UPDATE SET owner_kind=excluded.owner_kind,
                       owner_id=excluded.owner_id, metric_id=excluded.metric_id",
                )
                .map_err(map_err)?;
            for row in rows {
                let (ok, oid) = match row.owner {
                    Owner::Entity(e) => ("e", e.0),
                    Owner::Relation(r) => ("r", r.0),
                };
                stmt.execute(params![row.id as i64, ok, oid as i64, row.metric as i64])
                    .map_err(map_err)?;
            }
        }
        tx.commit().map_err(map_err)?;
        Ok(())
    }

    fn load_series(&self) -> NcResult<Vec<SeriesRow>> {
        let conn = self.conn.lock();
        let mut stmt = conn
            .prepare("SELECT id, owner_kind, owner_id, metric_id FROM series ORDER BY id")
            .map_err(map_err)?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)?,
                ))
            })
            .map_err(map_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(map_err)?;
        Ok(rows
            .into_iter()
            .map(|(id, kind, oid, metric)| SeriesRow {
                id: id as u64,
                owner: if kind == "e" {
                    Owner::Entity(EntityId(oid as u64))
                } else {
                    Owner::Relation(RelationId(oid as u64))
                },
                metric: metric as u32,
            })
            .collect())
    }

    fn save_symbols(&self, names: &[String]) -> NcResult<()> {
        let mut conn = self.conn.lock();
        failpoint("meta.save_symbols.before")?;
        let tx = conn.transaction().map_err(map_err)?;
        {
            let mut stmt = tx
                .prepare(
                    "INSERT INTO metric_symbols(id, name) VALUES(?1, ?2)
                     ON CONFLICT(id) DO UPDATE SET name=excluded.name",
                )
                .map_err(map_err)?;
            for (i, n) in names.iter().enumerate() {
                stmt.execute(params![i as i64, n]).map_err(map_err)?;
            }
        }
        tx.commit().map_err(map_err)?;
        Ok(())
    }

    fn load_symbols(&self) -> NcResult<Vec<String>> {
        let conn = self.conn.lock();
        let mut stmt = conn
            .prepare("SELECT name FROM metric_symbols ORDER BY id")
            .map_err(map_err)?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(map_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(map_err)?;
        Ok(rows)
    }

    fn save_entities(&self, rows: &[(u64, String, String)]) -> NcResult<()> {
        if rows.is_empty() {
            return Ok(());
        }
        let mut conn = self.conn.lock();
        failpoint("meta.save_entities.before")?;
        let tx = conn.transaction().map_err(map_err)?;
        {
            let mut stmt = tx
                .prepare(
                    "INSERT INTO entity_registry(id, kind, key) VALUES(?1, ?2, ?3)
                     ON CONFLICT(id) DO UPDATE SET kind=excluded.kind, key=excluded.key",
                )
                .map_err(map_err)?;
            for (id, kind, key) in rows {
                stmt.execute(params![*id as i64, kind, key])
                    .map_err(map_err)?;
            }
        }
        tx.commit().map_err(map_err)?;
        Ok(())
    }

    fn save_relations(&self, rows: &[(u64, u64, u64, String)]) -> NcResult<()> {
        if rows.is_empty() {
            return Ok(());
        }
        let mut conn = self.conn.lock();
        failpoint("meta.save_relations.before")?;
        let tx = conn.transaction().map_err(map_err)?;
        {
            let mut stmt = tx
                .prepare(
                    "INSERT INTO relation_registry(id, src, dst, rel_type) VALUES(?1, ?2, ?3, ?4)
                     ON CONFLICT(id) DO UPDATE SET src=excluded.src, dst=excluded.dst,
                       rel_type=excluded.rel_type",
                )
                .map_err(map_err)?;
            for (id, src, dst, ty) in rows {
                stmt.execute(params![*id as i64, *src as i64, *dst as i64, ty])
                    .map_err(map_err)?;
            }
        }
        tx.commit().map_err(map_err)?;
        Ok(())
    }
}

/// Wraps a store in the trait object the engine expects.
pub fn as_catalog(store: Arc<MetaStore>) -> Arc<dyn Catalog> {
    store as Arc<dyn Catalog>
}
