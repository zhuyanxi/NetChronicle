//! # nc-core
//!
//! The temporal storage engine of **NetChronicle** — a property graph whose
//! vertices, edges and edge-metrics are *first class citizens in time*.
//!
//! The engine is split into four layers:
//!
//! | layer | module | what it owns |
//! |-------|--------|--------------|
//! | encoding | [`codec`] | varint / zig-zag / length-prefixed binary primitives |
//! | domain   | [`model`] | ids, ticks, property values, intervals |
//! | graph    | [`graph`] | append-only bitemporal version chains, adjacency, WAL, snapshots |
//! | metrics  | [`metrics`] | columnar Gorilla-encoded time-series blocks |
//! | queries  | [`query`] | `AS OF` / `DURING` / `DIFF` / `TRAVERSE` / `PATH` |
//!
//! The overarching invariant is **append-only history**:
//!
//! * Every mutation becomes a new immutable *version* stamped with an
//!   `vt_from` (valid time) and a `commit_seq` (transaction time).
//! * Interval *endpoints* are never written twice — the end of a version is
//!   derived from `min(explicit_vt_to, next_version.vt_from)`, so a
//!   late-arriving backfill never has to rewrite older records.
//! * Because endings are derived, `AS OF` can be answered at *any* transaction
//!   time as well as any valid time, without a separate undo log.
//!
//! This is the single most important design decision in the engine and it is
//! what makes `DIFF` and late-arriving metric data cheap.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod codec;
pub mod db;
pub mod dir_lock;
pub mod error;
#[cfg(feature = "test-failpoints")]
pub mod failpoints;
mod fsutil;
pub mod graph;
pub mod metrics;
pub mod model;
pub mod query;

pub use db::{
    Catalog, CheckpointReport, Database, DbConfig, DbStats, MetricRecovery, SegmentRow, SeriesRow,
    StorageCheck,
};
pub use dir_lock::DataDirLock;
pub use error::{NcError, NcResult};
pub use graph::store::IdKind;
pub use model::{
    EntityId, EntityRef, KindId, MetricId, PropOp, PropValue, Props, RelationId, RelationRef, Tick,
};

/// Crate version, surfaced by `GET /v1/health`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Sentinel used for "no upper bound" when a caller prefers `i64::MAX` over
/// `Option<Tick>` (wire formats and range scans).
pub const TICK_MAX: Tick = i64::MAX;

/// Sentinel used for "the beginning of time".
pub const TICK_MIN: Tick = i64::MIN;
