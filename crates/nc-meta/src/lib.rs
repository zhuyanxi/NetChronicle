//! # nc-meta
//!
//! The metadata plane of NetChronicle: everything that is *about* the data.
//!
//! | table | purpose |
//! |-------|---------|
//! | `entity_registry` / `relation_registry` | dense-id to business-key mirror, for operators and id continuity |
//! | `seq` | id high-water marks so an id is never reused after a crash |
//! | `series` / `metric_symbols` | the metric catalog |
//! | `segments` / `segment_series` | which immutable segment files exist and what they hold |
//! | `jobs` / `job_runs` | the lease-based worker schedule |
//! | `leases` | single-owner election for the scheduler loop |
//!
//! Nothing here touches the temporal engine's own files, and nothing in
//! `nc-core` depends on SQLite: the engine only sees the
//! [`nc_core::db::Catalog`] trait, which this crate implements.

pub mod jobs;
pub mod store;

pub use jobs::{JobDef, JobRun, Lease, Scheduler};
pub use store::{as_catalog, now_millis, MetaStore, SCHEMA_VERSION};
