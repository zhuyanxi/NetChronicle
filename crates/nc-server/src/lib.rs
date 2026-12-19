//! NetChronicle server: HTTP surface, worker runtime and process bootstrap.
//!
//! The library target exists so the router can be exercised by integration
//! tests through tower's oneshot adapter, with no socket and no port.

pub mod api;
pub mod config;
pub mod demo;
pub mod guard;
pub mod observe;
pub mod state;
pub mod workers;
