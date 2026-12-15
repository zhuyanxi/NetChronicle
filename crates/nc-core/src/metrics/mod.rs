//! The metric plane: append-only, columnar, immutable-on-disk.
//!
//! Three layers, each with a single job:
//!
//! * [`gorilla`] encodes one series over one time bucket (delta-of-delta
//!   timestamps, byte-granular XOR values).
//! * [`segment`] packs many encoded series into one immutable file.
//! * [`store`] keeps the hot buffer, the series catalog and the merge logic
//!   that turns "buffer + N segments" into one sorted point stream.
//!
//! Nothing in this module knows what a graph is: a series is addressed by an
//! opaque owner tag, which is what lets the metric plane be tested, compacted
//! and garbage collected without loading a single version chain.

pub mod gorilla;
pub(crate) mod reconcile;
pub mod segment;
pub(crate) mod sidecar;
pub mod store;

pub use gorilla::Point;
pub use segment::SegmentMeta;
pub use store::{
    AggKind, Aggregate, BlockRef, Bucket, MetricIngestResult, MetricSample, MetricStore, Owner,
    SeriesKey, SeriesMeta,
};
