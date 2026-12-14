//! Error types shared by every `nc-core` subsystem.

use std::borrow::Cow;

/// Convenient alias used across the engine.
pub type NcResult<T> = Result<T, NcError>;

/// Everything that can go wrong inside the storage engine.
///
/// The variants are deliberately coarse: the HTTP layer maps them onto status
/// codes, so an operator reading a log line immediately knows which subsystem
/// rejected the request.
#[derive(Debug, thiserror::Error)]
pub enum NcError {
    /// A byte buffer ended before the record did, or a length prefix was
    /// impossible. Always indicates corruption or a version mismatch.
    #[error("codec error at offset {offset}: {msg}")]
    Codec {
        /// Byte offset the decoder gave up at.
        offset: usize,
        /// Human readable reason.
        msg: Cow<'static, str>,
    },

    /// A caller supplied something the engine cannot represent.
    #[error("invalid request: {0}")]
    Invalid(String),

    /// Referenced entity / relation / series does not exist.
    #[error("{kind} {id} not found")]
    NotFound {
        /// What was looked up (`"entity"`, `"relation"`, `"series"`).
        kind: &'static str,
        /// The id that did not resolve.
        id: String,
    },

    /// On-disk artefact could not be read or written.
    #[error("io error on {path}: {source}")]
    Io {
        /// File involved.
        path: String,
        /// Underlying OS error.
        source: std::io::Error,
    },

    /// The write-ahead log is corrupt; recovery must be performed manually.
    #[error("corrupt wal record at seq {seq}: {msg}")]
    Wal {
        /// Sequence number of the offending record.
        seq: u64,
        /// Reason.
        msg: String,
    },

    /// Snapshot file failed validation.
    #[error("corrupt snapshot {path}: {msg}")]
    Snapshot {
        /// Snapshot file.
        path: String,
        /// Reason.
        msg: String,
    },

    /// A metric block failed its checksum.
    #[error("corrupt metric block {block}: {msg}")]
    Block {
        /// Block id.
        block: u64,
        /// Reason.
        msg: String,
    },

    /// The engine is shutting down or the buffer pool refused the operation.
    #[error("engine unavailable: {0}")]
    Unavailable(String),
}

impl NcError {
    /// Shorthand for a codec failure at a known offset.
    pub fn codec(offset: usize, msg: impl Into<Cow<'static, str>>) -> Self {
        NcError::Codec {
            offset,
            msg: msg.into(),
        }
    }

    /// Shorthand for an io failure on a specific path.
    pub fn io(path: impl Into<String>, source: std::io::Error) -> Self {
        NcError::Io {
            path: path.into(),
            source,
        }
    }

    /// True when the error is the caller's fault (maps to HTTP 4xx).
    pub fn is_caller_fault(&self) -> bool {
        matches!(
            self,
            NcError::Invalid(_) | NcError::NotFound { .. } | NcError::Unavailable(_)
        )
    }
}
