//! Small filesystem helpers shared by the durable file writers.
//!
//! Snapshot, WAL and metric-segment replacement all follow the same pattern:
//! write a uniquely named sibling temp file, fsync it, rename it over the
//! target, then fsync the parent directory so the rename itself survives a
//! power loss. Unique temp names keep an orphan from a crashed writer (or a
//! concurrent checkpoint) from colliding with the next write.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::error::{NcError, NcResult};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Builds a sibling temporary path that will not collide with another writer.
pub(crate) fn temp_sibling(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("file");
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    path.with_file_name(format!(".{name}.{}.{seq}.{nanos}.tmp", std::process::id()))
}

/// Flushes the parent directory entry so a preceding rename is durable.
///
/// On non-Unix platforms opening a directory is not portable, so this is a
/// no-op there; the data file itself was already fsynced before the rename.
pub(crate) fn sync_parent_dir(path: &Path) -> NcResult<()> {
    #[cfg(unix)]
    {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                let dir = std::fs::File::open(parent)
                    .map_err(|e| NcError::io(parent.display().to_string(), e))?;
                dir.sync_all()
                    .map_err(|e| NcError::io(parent.display().to_string(), e))?;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

/// Removes a temporary file after a failed write, ignoring "already gone".
pub(crate) fn remove_temp(path: &Path) {
    let _ = std::fs::remove_file(path);
}
