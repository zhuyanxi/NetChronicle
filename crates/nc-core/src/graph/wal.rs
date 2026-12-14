//! Write-ahead log for graph mutations.
//!
//! # Framing
//!
//! ```text
//! magic "NCWAL001"
//! repeat: [u32 payload_len][u32 crc32(payload)][payload]
//! ```
//!
//! A frame is written with a single `write_all` of a pre-built buffer, so a torn
//! write can only ever truncate the tail. Recovery stops at the first frame whose
//! length or checksum does not line up and reports the byte offset of the last
//! good frame, which the checkpoint worker uses to decide how much it may
//! truncate.
//!
//! # What is *not* here
//!
//! The log stores resolved ids, not external keys: replay must be a pure
//! function of the log. AeonG's WAL does not carry its temporal columns, so
//! recovered deltas arrive with zeroed timestamps and are silently never
//! migrated to history - a durability hole this format closes by construction,
//! because every op carries vt_from, vt_to, commit_seq and ingest_ts.

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};

use parking_lot::Mutex;

use crate::codec::{Decoder, Encoder};
use crate::error::{NcError, NcResult};
use crate::graph::store::{CommitLog, GraphOp};
use crate::graph::{decode_op, encode_op};

const MAGIC: &[u8; 8] = b"NCWAL001";
const HEADER_LEN: usize = 8;
const FRAME_HEADER: usize = 8;

/// One committed batch as recovered from disk.
#[derive(Debug, Clone)]
pub struct WalRecord {
    /// Transaction sequence of the batch.
    pub seq: u64,
    /// Mutations in apply order.
    pub ops: Vec<GraphOp>,
}

/// Whether appends force an fsync.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncMode {
    /// fsync on every commit batch (safe, ~1 ms penalty per batch).
    Always,
    /// Leave flushing to the checkpoint worker (fast, may lose the tail on a
    /// hard power cut, never on a process crash).
    Deferred,
}

struct WalState {
    file: File,
    path: PathBuf,
    bytes: u64,
    batches: u64,
    sync: SyncMode,
}

/// Durable append-only commit log.
pub struct WalWriter {
    state: Mutex<WalState>,
}

impl std::fmt::Debug for WalWriter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = self.state.lock();
        f.debug_struct("WalWriter")
            .field("path", &s.path)
            .field("bytes", &s.bytes)
            .field("batches", &s.batches)
            .finish()
    }
}

impl WalWriter {
    /// Opens (or creates) the log at `path`.
    pub fn open(path: &Path, sync: SyncMode) -> NcResult<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| NcError::io(parent.display().to_string(), e))?;
        }
        let mut file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path)
            .map_err(|e| NcError::io(path.display().to_string(), e))?;
        let len = file
            .metadata()
            .map_err(|e| NcError::io(path.display().to_string(), e))?
            .len();
        if len < HEADER_LEN as u64 {
            file.set_len(0).ok();
            file.write_all(MAGIC)
                .map_err(|e| NcError::io(path.display().to_string(), e))?;
            file.sync_all()
                .map_err(|e| NcError::io(path.display().to_string(), e))?;
        }
        let bytes = file
            .metadata()
            .map_err(|e| NcError::io(path.display().to_string(), e))?
            .len();
        Ok(WalWriter {
            state: Mutex::new(WalState {
                file,
                path: path.to_path_buf(),
                bytes,
                batches: 0,
                sync,
            }),
        })
    }

    /// Bytes currently occupied by the log.
    pub fn bytes(&self) -> u64 {
        self.state.lock().bytes
    }

    /// Number of batches appended since open.
    pub fn batches(&self) -> u64 {
        self.state.lock().batches
    }

    /// Forces pending bytes to disk.
    pub fn sync(&self) -> NcResult<()> {
        let state = self.state.lock();
        state
            .file
            .sync_all()
            .map_err(|e| NcError::io(state.path.display().to_string(), e))
    }

    /// Truncates the log to its header. Called after a snapshot has captured
    /// everything the log described.
    pub fn truncate(&self) -> NcResult<()> {
        #[cfg(feature = "test-failpoints")]
        crate::failpoints::hit(crate::failpoints::names::WAL_TRUNCATE_BEFORE)
            .map_err(|msg| NcError::Wal { seq: 0, msg })?;
        let mut state = self.state.lock();
        state
            .file
            .set_len(0)
            .map_err(|e| NcError::io(state.path.display().to_string(), e))?;
        state
            .file
            .seek(std::io::SeekFrom::Start(0))
            .map_err(|e| NcError::io(state.path.display().to_string(), e))?;
        state
            .file
            .write_all(MAGIC)
            .map_err(|e| NcError::io(state.path.display().to_string(), e))?;
        state
            .file
            .sync_all()
            .map_err(|e| NcError::io(state.path.display().to_string(), e))?;
        state.bytes = HEADER_LEN as u64;
        drop(state);
        #[cfg(feature = "test-failpoints")]
        crate::failpoints::hit(crate::failpoints::names::WAL_TRUNCATE_AFTER)
            .map_err(|msg| NcError::Wal { seq: 0, msg })?;
        Ok(())
    }
}

impl CommitLog for WalWriter {
    fn append(&self, ops: &[GraphOp]) -> NcResult<()> {
        if ops.is_empty() {
            return Ok(());
        }
        #[cfg(feature = "test-failpoints")]
        crate::failpoints::hit(crate::failpoints::names::WAL_APPEND_BEFORE).map_err(|msg| {
            NcError::Wal {
                seq: ops[0].commit_seq(),
                msg,
            }
        })?;
        let mut state = self.state.lock();
        let mut payload = Encoder::with_capacity(256);
        payload.varint(ops[0].commit_seq());
        payload.varint(ops.len() as u64);
        for op in ops {
            encode_op(&mut payload, op);
        }
        let payload = payload.finish();
        let crc = crc32fast::hash(&payload);

        let mut frame = Vec::with_capacity(FRAME_HEADER + payload.len());
        frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        frame.extend_from_slice(&crc.to_le_bytes());
        frame.extend_from_slice(&payload);

        state
            .file
            .write_all(&frame)
            .map_err(|e| NcError::io(state.path.display().to_string(), e))?;
        state.bytes += frame.len() as u64;
        state.batches += 1;
        if state.sync == SyncMode::Always {
            state
                .file
                .sync_data()
                .map_err(|e| NcError::io(state.path.display().to_string(), e))?;
        }
        drop(state);
        #[cfg(feature = "test-failpoints")]
        crate::failpoints::hit(crate::failpoints::names::WAL_APPEND_AFTER).map_err(|msg| {
            NcError::Wal {
                seq: ops[0].commit_seq(),
                msg,
            }
        })?;
        Ok(())
    }
}

/// Result of a full log scan.
#[derive(Debug, Default)]
pub struct WalScan {
    /// Records in file order.
    pub records: Vec<WalRecord>,
    /// Offset of the end of the last intact frame.
    pub valid_bytes: u64,
    /// True when the file ended with a partial or corrupt frame.
    pub truncated_tail: bool,
}

/// Reads every intact record from a log file.
///
/// A missing file is not an error: it means nothing was ever written.
pub fn scan(path: &Path) -> NcResult<WalScan> {
    let mut out = WalScan {
        valid_bytes: HEADER_LEN as u64,
        ..Default::default()
    };
    let mut file = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(out),
        Err(e) => return Err(NcError::io(path.display().to_string(), e)),
    };
    let mut buf = Vec::new();
    file.read_to_end(&mut buf)
        .map_err(|e| NcError::io(path.display().to_string(), e))?;
    if buf.len() < HEADER_LEN || &buf[..8] != MAGIC {
        if buf.is_empty() {
            return Ok(out);
        }
        return Err(NcError::Wal {
            seq: 0,
            msg: "bad magic header".into(),
        });
    }
    let mut pos = HEADER_LEN;
    while pos + FRAME_HEADER <= buf.len() {
        let len = u32::from_le_bytes([buf[pos], buf[pos + 1], buf[pos + 2], buf[pos + 3]]) as usize;
        let crc = u32::from_le_bytes([buf[pos + 4], buf[pos + 5], buf[pos + 6], buf[pos + 7]]);
        let body_start = pos + FRAME_HEADER;
        if len == 0 || body_start + len > buf.len() {
            out.truncated_tail = true;
            break;
        }
        let body = &buf[body_start..body_start + len];
        if crc32fast::hash(body) != crc {
            out.truncated_tail = true;
            break;
        }
        let mut dec = Decoder::new(body);
        let seq = dec.varint()?;
        let n = dec.varint()? as usize;
        let mut ops = Vec::with_capacity(n);
        for _ in 0..n {
            ops.push(decode_op(&mut dec)?);
        }
        out.records.push(WalRecord { seq, ops });
        pos = body_start + len;
        out.valid_bytes = pos as u64;
    }
    if pos < buf.len() {
        out.truncated_tail = true;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{PropValue, Props};

    fn op(id: u64) -> GraphOp {
        let mut p = Props::new();
        p.insert("k".into(), PropValue::Int(id as i64));
        GraphOp::EntityVersion {
            id,
            kind: 0,
            key: format!("k{id}"),
            vt_from: id as i64 * 10,
            vt_to: None,
            commit_seq: id,
            ingest_ts: id as i64 * 10,
            props: Some(p),
        }
    }

    #[test]
    fn append_and_scan_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("graph.wal");
        let w = WalWriter::open(&path, SyncMode::Always).unwrap();
        w.append(&[op(1), op(2)]).unwrap();
        w.append(&[op(3)]).unwrap();
        drop(w);

        let scan = scan(&path).unwrap();
        assert_eq!(scan.records.len(), 2);
        assert_eq!(scan.records[0].ops.len(), 2);
        assert_eq!(scan.records[1].seq, 3);
        assert!(!scan.truncated_tail);
    }

    #[test]
    fn torn_tail_is_detected_and_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("graph.wal");
        let w = WalWriter::open(&path, SyncMode::Always).unwrap();
        w.append(&[op(1)]).unwrap();
        w.append(&[op(2)]).unwrap();
        drop(w);

        let full = std::fs::read(&path).unwrap();
        std::fs::write(&path, &full[..full.len() - 3]).unwrap();

        let scan = scan(&path).unwrap();
        assert_eq!(scan.records.len(), 1);
        assert!(scan.truncated_tail);
        assert!((scan.valid_bytes as usize) < full.len());
    }

    #[test]
    fn corrupt_crc_stops_replay() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("graph.wal");
        let w = WalWriter::open(&path, SyncMode::Always).unwrap();
        w.append(&[op(1)]).unwrap();
        drop(w);
        let mut bytes = std::fs::read(&path).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 0xff;
        std::fs::write(&path, &bytes).unwrap();

        let scan = scan(&path).unwrap();
        assert_eq!(scan.records.len(), 0);
        assert!(scan.truncated_tail);
    }

    #[test]
    fn truncate_resets_to_header() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("graph.wal");
        let w = WalWriter::open(&path, SyncMode::Deferred).unwrap();
        w.append(&[op(1)]).unwrap();
        assert!(w.bytes() > HEADER_LEN as u64);
        w.truncate().unwrap();
        assert_eq!(w.bytes(), HEADER_LEN as u64);
        let scan = scan(&path).unwrap();
        assert!(scan.records.is_empty());
    }
}
