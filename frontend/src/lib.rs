//! NetChronicle Console — a Topcoat v0.12.1 frontend for the NetChronicle
//! temporal property graph database.
//!
//! The binary lives in `src/main.rs`; everything is exposed through this
//! library crate so integration tests can construct the router and drive it
//! in-process with `Router::handle`.

pub mod app;
pub mod chart;
pub mod client;
pub mod components;
pub mod graph_layout;
pub mod oidc;
pub mod seed;
pub mod theme;
pub mod ui;
pub mod util;

pub use app::{CsrfPolicy, host_is_loopback, router, router_with, router_with_policy};
