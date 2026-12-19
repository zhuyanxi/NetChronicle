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
pub const SCHEMA_VERSION: i64 = 1;

const SCHEMA: &str = r#"
PRAGMA journal_mode=WAL;
PRAGMA synchronous=FULL;
PRAGMA foreign_keys=ON;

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
        conn.execute_batch(SCHEMA).map_err(map_err)?;
        conn.execute(
            "INSERT INTO schema_meta(key, value) VALUES('version', ?1)
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![SCHEMA_VERSION.to_string()],
        )
        .map_err(map_err)?;
        Ok(MetaStore {
            conn: Mutex::new(conn),
            path,
        })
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
        tx.commit().map_err(map_err)?;
        Ok(())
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
