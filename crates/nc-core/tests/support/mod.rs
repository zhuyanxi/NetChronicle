//! Shared helpers for the crash/durability integration tests.
#![allow(dead_code)]

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use nc_core::db::{Catalog, DbConfig, SegmentRow, SeriesRow};
use nc_core::graph::store::{EntityEvent, RelationEvent};
use nc_core::graph::wal::SyncMode;
use nc_core::metrics::store::{MetricSample, Owner};
use nc_core::model::{EntityRef, PropValue, Props};
use nc_core::{Database, IdKind, NcResult, RelationId};
use parking_lot::Mutex;

/// Minimal persistent catalog used across database reopens in tests.
#[derive(Default)]
pub struct MemCatalog {
    watermarks: Mutex<HashMap<&'static str, u64>>,
    segments: Mutex<Vec<SegmentRow>>,
    series: Mutex<Vec<SeriesRow>>,
    symbols: Mutex<Vec<String>>,
    entities: Mutex<Vec<(u64, String, String)>>,
    relations: Mutex<Vec<(u64, u64, u64, String)>>,
}

impl Catalog for MemCatalog {
    fn reserve_id(&self, kind: IdKind, high_water: u64) -> NcResult<()> {
        let mut marks = self.watermarks.lock();
        let entry = marks.entry(kind.as_str()).or_insert(0);
        *entry = (*entry).max(high_water);
        Ok(())
    }

    fn id_high_water(&self, kind: IdKind) -> NcResult<u64> {
        Ok(*self.watermarks.lock().get(kind.as_str()).unwrap_or(&0))
    }

    fn save_segment(&self, row: &SegmentRow) -> NcResult<()> {
        let mut rows = self.segments.lock();
        rows.retain(|s| s.id != row.id);
        rows.push(row.clone());
        Ok(())
    }

    fn load_segments(&self) -> NcResult<Vec<SegmentRow>> {
        Ok(self.segments.lock().clone())
    }

    fn delete_segment(&self, id: u64) -> NcResult<()> {
        self.segments.lock().retain(|s| s.id != id);
        Ok(())
    }

    fn save_series(&self, rows: &[SeriesRow]) -> NcResult<()> {
        let mut stored = self.series.lock();
        for row in rows {
            stored.retain(|s| s.id != row.id);
            stored.push(row.clone());
        }
        Ok(())
    }

    fn load_series(&self) -> NcResult<Vec<SeriesRow>> {
        Ok(self.series.lock().clone())
    }

    fn save_symbols(&self, names: &[String]) -> NcResult<()> {
        *self.symbols.lock() = names.to_vec();
        Ok(())
    }

    fn load_symbols(&self) -> NcResult<Vec<String>> {
        Ok(self.symbols.lock().clone())
    }

    fn save_entities(&self, rows: &[(u64, String, String)]) -> NcResult<()> {
        let mut stored = self.entities.lock();
        for row in rows {
            stored.retain(|e| e.0 != row.0);
            stored.push(row.clone());
        }
        Ok(())
    }

    fn save_relations(&self, rows: &[(u64, u64, u64, String)]) -> NcResult<()> {
        let mut stored = self.relations.lock();
        for row in rows {
            stored.retain(|r| r.0 != row.0);
            stored.push(row.clone());
        }
        Ok(())
    }
}

/// Fast, fsync-every-commit configuration for deterministic tests.
pub fn config() -> DbConfig {
    DbConfig {
        anchor_stride: 4,
        change_ring: 1024,
        compress_metrics: true,
        wal_sync: SyncMode::Always,
    }
}

/// Opens a database rooted at `dir` with the supplied persistent catalog.
pub fn open_db(dir: &Path, catalog: Arc<MemCatalog>) -> Database {
    Database::open(dir, config(), Some(catalog as Arc<dyn Catalog>)).expect("open database")
}

/// Opens a database and returns the raw result (for expected startup failures).
pub fn try_open_db(dir: &Path, catalog: Arc<MemCatalog>) -> NcResult<Database> {
    Database::open(dir, config(), Some(catalog as Arc<dyn Catalog>))
}

/// Builds an entity version with string properties.
pub fn entity(kind: &str, key: &str, vt: i64, props: &[(&str, &str)]) -> EntityEvent {
    let mut p = Props::new();
    for (k, v) in props {
        p.insert((*k).to_string(), PropValue::Str((*v).to_string()));
    }
    EntityEvent {
        entity: EntityRef::new(kind, key),
        vt_from: vt,
        vt_to: None,
        props: Some(p),
        ingest_ts: vt,
    }
}

/// Builds a relation event with automatic endpoint creation enabled.
pub fn relation(
    src_kind: &str,
    src_key: &str,
    dst_kind: &str,
    dst_key: &str,
    rel_type: &str,
    vt: i64,
) -> RelationEvent {
    RelationEvent {
        src: EntityRef::new(src_kind, src_key),
        dst: EntityRef::new(dst_kind, dst_key),
        rel_type: rel_type.to_string(),
        vt_from: vt,
        vt_to: None,
        props: Some(Props::new()),
        ingest_ts: vt,
        auto_create_entities: true,
    }
}

/// Builds a relation event that refuses to create missing endpoints.
pub fn relation_no_autocreate(
    src_kind: &str,
    src_key: &str,
    dst_kind: &str,
    dst_key: &str,
    rel_type: &str,
    vt: i64,
) -> RelationEvent {
    RelationEvent {
        auto_create_entities: false,
        ..relation(src_kind, src_key, dst_kind, dst_key, rel_type, vt)
    }
}

/// Builds a metric sample for a relation owner.
pub fn sample(rel_id: u64, metric: &str, ts: i64, value: f64) -> MetricSample {
    MetricSample {
        owner: Owner::Relation(RelationId(rel_id)),
        metric: metric.to_string(),
        ts,
        value,
    }
}
