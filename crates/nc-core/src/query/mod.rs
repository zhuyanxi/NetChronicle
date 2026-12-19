//! Query layer: AS OF, DURING, DIFF, TRAVERSE and PATH over the two planes.
//!
//! The engine is deliberately read-only and stateless: it borrows a
//! [`crate::graph::store::GraphStore`] and a
//! [`crate::metrics::store::MetricStore`] for the duration of a query and owns
//! no cache. That keeps concurrent readers from pinning memory, which is the
//! mistake that makes in-process temporal databases grow without bound after a
//! few hours of incident investigation.

pub mod engine;

pub use engine::{
    diff_props, CmpOp, DiffResult, EdgeDelta, EdgeRow, MetricPredicate, NodeDelta, NodeRow,
    PathResult, PathWeight, PropChange, QueryEngine, Subgraph, TimeContext, TraversalResult,
    VisitedNode,
};
