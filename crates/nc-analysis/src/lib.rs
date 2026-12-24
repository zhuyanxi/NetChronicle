//! Cross-run load-test analysis: normalise and seal runs, compare two of them
//! and assemble a reproducible regression report.
//!
//! Reports are derived from sealed artefacts only, never from a live database.

#![forbid(unsafe_code)]

pub mod compare;
pub mod error;
pub mod evidence;
pub mod import;
pub mod input;
pub mod model;
pub mod normalize;
pub mod report;
pub mod rules;
pub mod store;

pub use error::{AnalysisError, AnalysisResult};

use sha2::{Digest, Sha256};

/// `sha256:<hex>` digest of raw bytes.
pub fn digest(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut out = String::from("sha256:");
    for byte in Sha256::digest(bytes) {
        let _ = write!(out, "{byte:02x}");
    }
    out
}
