//! Small durable sidecar written next to an in-flight segment.
//!
//! The catalog write order is: sidecar + segment file, then metric symbols and
//! series rows, then the segment row. If the process crashes between the file
//! and the catalog rows, the sidecar carries enough owner/metric metadata for
//! startup reconciliation to rebuild the missing series rows and import the
//! segment instead of quarantining it. A sidecar is removed once the segment
//! row is safely persisted.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{NcError, NcResult};
use crate::metrics::store::Owner;

/// Sidecar format version.
pub(crate) const SIDECAR_VERSION: u32 = 1;

/// Metadata needed to map a segment back to series owners and metric names.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct SidecarFile {
    /// Format version.
    pub format: u32,
    /// Segment id the metadata belongs to.
    pub segment_id: u64,
    /// Metric symbol table at flush time.
    pub symbols: Vec<String>,
    /// Owner/metric mapping for the series present in the segment.
    pub series: Vec<SidecarSeries>,
}

/// One series mapping inside a sidecar.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct SidecarSeries {
    /// Series id.
    pub id: u64,
    /// `entity` or `relation`.
    pub owner_kind: String,
    /// Owner id.
    pub owner_id: u64,
    /// Metric symbol id.
    pub metric_id: u32,
    /// Metric name (also present in `symbols`, kept here for validation).
    pub metric: String,
}

impl SidecarSeries {
    /// Builds a mapping from a live series owner.
    pub(crate) fn new(id: u64, owner: Owner, metric_id: u32, metric: String) -> Self {
        let (owner_kind, owner_id) = match owner {
            Owner::Entity(id) => ("entity", id.0),
            Owner::Relation(id) => ("relation", id.0),
        };
        SidecarSeries {
            id,
            owner_kind: owner_kind.to_string(),
            owner_id,
            metric_id,
            metric,
        }
    }

    /// Resolves the owner tag back to an [`Owner`].
    pub(crate) fn owner(&self) -> Option<Owner> {
        match self.owner_kind.as_str() {
            "entity" => Some(Owner::Entity(crate::model::EntityId(self.owner_id))),
            "relation" => Some(Owner::Relation(crate::model::RelationId(self.owner_id))),
            _ => None,
        }
    }
}

/// Path of the sidecar belonging to a segment file.
pub(crate) fn sidecar_path(segment_path: &Path) -> PathBuf {
    let mut name = segment_path.as_os_str().to_os_string();
    name.push(".sidecar");
    PathBuf::from(name)
}

/// Parses the segment id from a sidecar filename (`seg-<id>.ncm.sidecar`).
pub(crate) fn parse_sidecar_id(name: &str) -> Option<u64> {
    let middle = name.strip_prefix("seg-")?.strip_suffix(".ncm.sidecar")?;
    if middle.is_empty() || !middle.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    middle.parse().ok()
}

/// Atomically writes a sidecar (unique temp, fsync, rename, parent fsync).
pub(crate) fn write(path: &Path, data: &SidecarFile) -> NcResult<()> {
    let payload = serde_json::to_vec(data).map_err(|err| {
        NcError::Unavailable(format!(
            "could not encode metric sidecar {}: {err}",
            path.display()
        ))
    })?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| NcError::io(parent.display().to_string(), e))?;
    }
    let tmp = crate::fsutil::temp_sibling(path);
    let written = (|| -> NcResult<()> {
        use std::io::Write;
        let mut file =
            std::fs::File::create(&tmp).map_err(|e| NcError::io(tmp.display().to_string(), e))?;
        file.write_all(&payload)
            .map_err(|e| NcError::io(tmp.display().to_string(), e))?;
        file.sync_all()
            .map_err(|e| NcError::io(tmp.display().to_string(), e))?;
        Ok(())
    })();
    if let Err(err) = written {
        crate::fsutil::remove_temp(&tmp);
        return Err(err);
    }
    if let Err(err) = std::fs::rename(&tmp, path) {
        crate::fsutil::remove_temp(&tmp);
        return Err(NcError::io(path.display().to_string(), err));
    }
    crate::fsutil::sync_parent_dir(path)?;
    Ok(())
}

/// Loads and validates a sidecar.
pub(crate) fn load(path: &Path) -> NcResult<SidecarFile> {
    let bytes = std::fs::read(path).map_err(|e| NcError::io(path.display().to_string(), e))?;
    let data: SidecarFile = serde_json::from_slice(&bytes).map_err(|err| {
        NcError::Unavailable(format!(
            "metric sidecar {} is unreadable: {err}",
            path.display()
        ))
    })?;
    if data.format != SIDECAR_VERSION {
        return Err(NcError::Unavailable(format!(
            "metric sidecar {} has unsupported format {}",
            path.display(),
            data.format
        )));
    }
    if data.segment_id == 0 {
        return Err(NcError::Unavailable(format!(
            "metric sidecar {} has invalid segment id 0",
            path.display()
        )));
    }
    Ok(data)
}

/// Removes a sidecar, tolerating an already missing file.
pub(crate) fn remove(path: &Path) {
    let _ = std::fs::remove_file(path);
}
