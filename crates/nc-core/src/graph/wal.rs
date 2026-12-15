//! Write-ahead log for graph mutations.
//!
//! # Framing
//!
//! ```text
//! magic "NCWAL001"
//! repeat: [u32 payload_len][u32 crc32(payload)][payload]
//! ```
//!
//! The file is opened in append mode, so a reopened log always writes after the
//! existing header/frames instead of overwriting them. A frame is written with a
//! single `write_all` of a pre-built buffer, so a torn write can only truncate
//! the tail.
//!
//! Recovery scans from the start and stops at the first frame whose length or
//! checksum does not line up. Records before it are replayed, then the file is
//! truncated to [`WalScan::valid_bytes`] so that later appends remain readable.
//! A partial header (0-7 bytes) is treated as a torn header and reinitialized; a
//! file of at least 8 bytes with the wrong magic is rejected as corrupt rather
//! than silently treated as empty.
//!
//! Each frame also carries the writer's graph symbol table (kind and relation
//! type names) after the op list. The table is appended rather than prepended,
//! so frames written before the table existed still decode (with an empty
//! symbol table). Recovery applies each frame's symbols before its ops.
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
    /// Graph symbol table (kind / relation-type names) at commit time, ordered
    /// by dense id. Empty for legacy frames that predate symbol persistence.
    pub symbols: Vec<(u32, String)>,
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
    ///
    /// Existing logs are opened in append mode and positioned at EOF after their
    /// header is validated. A 0-7 byte file is an incomplete header left by a
    /// crash during creation: it is reinitialized with a warning. A file of at
    /// least 8 bytes with the wrong magic is rejected with [`NcError::Wal`].
    pub fn open(path: &Path, sync: SyncMode) -> NcResult<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| NcError::io(parent.display().to_string(), e))?;
        }
        let mut file = OpenOptions::new()
            .create(true)
            .read(true)
            .append(true)
            .open(path)
            .map_err(|e| NcError::io(path.display().to_string(), e))?;
        let len = file
            .metadata()
            .map_err(|e| NcError::io(path.display().to_string(), e))?
            .len();
        if len < HEADER_LEN as u64 {
            if len > 0 {
                tracing::warn!(
                    path = %path.display(),
                    bytes = len,
                    "incomplete write-ahead log header; reinitializing the log"
                );
            }
            file.set_len(0)
                .map_err(|e| NcError::io(path.display().to_string(), e))?;
            file.seek(std::io::SeekFrom::Start(0))
                .map_err(|e| NcError::io(path.display().to_string(), e))?;
            file.write_all(MAGIC)
                .map_err(|e| NcError::io(path.display().to_string(), e))?;
            file.sync_all()
                .map_err(|e| NcError::io(path.display().to_string(), e))?;
        } else {
            let mut header = [0u8; HEADER_LEN];
            file.seek(std::io::SeekFrom::Start(0))
                .map_err(|e| NcError::io(path.display().to_string(), e))?;
            file.read_exact(&mut header)
                .map_err(|e| NcError::io(path.display().to_string(), e))?;
            if &header != MAGIC {
                return Err(NcError::Wal {
                    seq: 0,
                    msg: "bad magic header".into(),
                });
            }
        }
        file.seek(std::io::SeekFrom::End(0))
            .map_err(|e| NcError::io(path.display().to_string(), e))?;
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

    /// Number of batches appended since the log was opened or last truncated.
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
        // Replace the log with a fresh header only file. A failure before the
        // rename leaves the old log (and the writer's handle to it) untouched;
        // a failure after the rename leaves a valid header only log.
        let tmp = crate::fsutil::temp_sibling(&state.path);
        let prepare = (|| -> NcResult<File> {
            let mut file = OpenOptions::new()
                .create(true)
                .truncate(true)
                .write(true)
                .open(&tmp)
                .map_err(|e| NcError::io(tmp.display().to_string(), e))?;
            file.write_all(MAGIC)
                .map_err(|e| NcError::io(tmp.display().to_string(), e))?;
            file.sync_all()
                .map_err(|e| NcError::io(tmp.display().to_string(), e))?;
            drop(file);
            OpenOptions::new()
                .read(true)
                .append(true)
                .open(&tmp)
                .map_err(|e| NcError::io(tmp.display().to_string(), e))
        })();
        let new_file = match prepare {
            Ok(file) => file,
            Err(err) => {
                crate::fsutil::remove_temp(&tmp);
                return Err(err);
            }
        };
        if let Err(err) = std::fs::rename(&tmp, &state.path) {
            crate::fsutil::remove_temp(&tmp);
            return Err(NcError::io(state.path.display().to_string(), err));
        }
        // The rename replaced the path; switch the writer before any fallible
        // directory sync so state never keeps appending to the old inode.
        state.file = new_file;
        state.bytes = HEADER_LEN as u64;
        state.batches = 0;
        let parent_sync = crate::fsutil::sync_parent_dir(&state.path);
        drop(state);
        parent_sync?;
        #[cfg(feature = "test-failpoints")]
        crate::failpoints::hit(crate::failpoints::names::WAL_TRUNCATE_AFTER)
            .map_err(|msg| NcError::Wal { seq: 0, msg })?;
        Ok(())
    }
}

impl CommitLog for WalWriter {
    fn append(&self, ops: &[GraphOp]) -> NcResult<()> {
        self.append_with_symbols(ops, &[])
    }

    fn append_with_symbols(&self, ops: &[GraphOp], symbols: &[(u32, String)]) -> NcResult<()> {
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
        // Trailing symbol table keeps legacy frames (which end after the ops)
        // decodable: an old payload simply has no table bytes.
        payload.varint(symbols.len() as u64);
        for (id, name) in symbols {
            payload.varint(*id as u64);
            payload.str(name);
        }
        let payload = payload.finish();
        let crc = crc32fast::hash(&payload);

        let mut frame = Vec::with_capacity(FRAME_HEADER + payload.len());
        frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        frame.extend_from_slice(&crc.to_le_bytes());
        frame.extend_from_slice(&payload);

        let previous_bytes = state.bytes;
        if let Err(err) = state.file.write_all(&frame) {
            rollback_frame(&mut state, previous_bytes);
            return Err(NcError::io(state.path.display().to_string(), err));
        }
        if state.sync == SyncMode::Always {
            if let Err(err) = state.file.sync_data() {
                rollback_frame(&mut state, previous_bytes);
                return Err(NcError::io(state.path.display().to_string(), err));
            }
        }
        #[cfg(feature = "test-failpoints")]
        if let Err(msg) = crate::failpoints::hit(crate::failpoints::names::WAL_APPEND_AFTER) {
            rollback_frame(&mut state, previous_bytes);
            return Err(NcError::Wal {
                seq: ops[0].commit_seq(),
                msg,
            });
        }
        state.bytes = previous_bytes.saturating_add(frame.len() as u64);
        state.batches += 1;
        Ok(())
    }
}

/// Best-effort removal of a frame that failed to append.
fn rollback_frame(state: &mut WalState, previous_bytes: u64) {
    if let Err(err) = state.file.set_len(previous_bytes) {
        tracing::error!(
            path = %state.path.display(),
            bytes = previous_bytes,
            error = %err,
            "failed to roll back a partial write-ahead log frame"
        );
    }
    let _ = state.file.sync_all();
    state.bytes = previous_bytes;
}

/// Result of a full log scan.
#[derive(Debug, Default)]
pub struct WalScan {
    /// Records in file order.
    pub records: Vec<WalRecord>,
    /// Offset of the end of the last intact frame, or `0` when the file is
    /// missing/empty or its header is incomplete.
    pub valid_bytes: u64,
    /// True when the file ended with a partial or corrupt frame/header.
    pub truncated_tail: bool,
}

/// Reads every intact record from a log file.
///
/// A missing or empty file is not an error: it means nothing was ever written.
/// A file shorter than the 8-byte header is reported as a torn header
/// (`valid_bytes = 0`, `truncated_tail = true`), because no complete frame can
/// exist in it. A file of at least 8 bytes with the wrong magic returns
/// [`NcError::Wal`]: that is corruption, not an empty log.
pub fn scan(path: &Path) -> NcResult<WalScan> {
    let mut out = WalScan {
        valid_bytes: HEADER_LEN as u64,
        ..Default::default()
    };
    let mut file = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(WalScan::default()),
        Err(e) => return Err(NcError::io(path.display().to_string(), e)),
    };
    let mut buf = Vec::new();
    file.read_to_end(&mut buf)
        .map_err(|e| NcError::io(path.display().to_string(), e))?;
    if buf.is_empty() {
        return Ok(WalScan::default());
    }
    if buf.len() < HEADER_LEN {
        return Ok(WalScan {
            records: Vec::new(),
            valid_bytes: 0,
            truncated_tail: true,
        });
    }
    if &buf[..8] != MAGIC {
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
        let mut symbols = Vec::new();
        if !dec.at_end() {
            let nsym = dec.varint()? as usize;
            symbols.reserve(nsym);
            for _ in 0..nsym {
                let id = dec.varint()? as u32;
                let name = dec.str()?.to_string();
                symbols.push((id, name));
            }
            if !dec.at_end() {
                return Err(NcError::codec(
                    dec.pos(),
                    "trailing bytes after WAL symbol table",
                ));
            }
        }
        out.records.push(WalRecord { seq, ops, symbols });
        pos = body_start + len;
        out.valid_bytes = pos as u64;
    }
    if pos < buf.len() {
        out.truncated_tail = true;
    }
    Ok(out)
}

/// Truncates a log file to `valid_bytes`, the end of the last intact frame
/// returned by [`scan`].
///
/// This is used by recovery after a torn tail or torn header has been detected,
/// before the log is reopened for appending. A `valid_bytes` of `0` leaves an
/// empty file that [`WalWriter::open`] will give a fresh header.
pub fn truncate_valid_prefix(path: &Path, valid_bytes: u64) -> NcResult<()> {
    let file = OpenOptions::new()
        .write(true)
        .open(path)
        .map_err(|e| NcError::io(path.display().to_string(), e))?;
    let len = file
        .metadata()
        .map_err(|e| NcError::io(path.display().to_string(), e))?
        .len();
    if valid_bytes > len {
        return Err(NcError::Wal {
            seq: 0,
            msg: format!("cannot truncate WAL to {valid_bytes} bytes: file is {len} bytes"),
        });
    }
    if len > valid_bytes {
        file.set_len(valid_bytes)
            .map_err(|e| NcError::io(path.display().to_string(), e))?;
        file.sync_all()
            .map_err(|e| NcError::io(path.display().to_string(), e))?;
    }
    Ok(())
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
        assert_eq!(w.batches(), 0);
        let scan = scan(&path).unwrap();
        assert!(scan.records.is_empty());
    }

    #[test]
    fn reopen_appends_at_end_and_tracks_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("graph.wal");
        let w = WalWriter::open(&path, SyncMode::Always).unwrap();
        assert_eq!(w.bytes(), HEADER_LEN as u64);
        assert_eq!(w.batches(), 0);
        w.append(&[op(1)]).unwrap();
        let after_first = std::fs::metadata(&path).unwrap().len();
        assert_eq!(w.bytes(), after_first);
        assert_eq!(w.batches(), 1);
        drop(w);

        let w = WalWriter::open(&path, SyncMode::Always).unwrap();
        assert_eq!(w.bytes(), after_first);
        assert_eq!(w.batches(), 0);
        w.append(&[op(2)]).unwrap();
        assert_eq!(w.bytes(), std::fs::metadata(&path).unwrap().len());
        assert!(w.bytes() > after_first, "reopen must append, not overwrite");
        assert_eq!(w.batches(), 1);
        drop(w);

        let scan = scan(&path).unwrap();
        assert!(!scan.truncated_tail);
        assert_eq!(
            scan.records.iter().map(|r| r.seq).collect::<Vec<_>>(),
            vec![1, 2]
        );
        assert_eq!(&std::fs::read(&path).unwrap()[..HEADER_LEN], MAGIC);
    }

    #[test]
    fn truncate_then_reopen_appends_after_header() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("graph.wal");
        let w = WalWriter::open(&path, SyncMode::Always).unwrap();
        w.append(&[op(1)]).unwrap();
        assert!(w.bytes() > HEADER_LEN as u64);
        w.truncate().unwrap();
        assert_eq!(w.bytes(), HEADER_LEN as u64);
        assert_eq!(w.batches(), 0);
        assert_eq!(std::fs::metadata(&path).unwrap().len(), HEADER_LEN as u64);
        drop(w);

        // The normal post-checkpoint case: only the 8-byte header is on disk.
        let w = WalWriter::open(&path, SyncMode::Always).unwrap();
        assert_eq!(w.bytes(), HEADER_LEN as u64);
        w.append(&[op(2)]).unwrap();
        assert_eq!(w.bytes(), std::fs::metadata(&path).unwrap().len());
        assert!(w.bytes() > HEADER_LEN as u64);
        drop(w);

        let scan = scan(&path).unwrap();
        assert!(!scan.truncated_tail);
        assert_eq!(
            scan.records.iter().map(|r| r.seq).collect::<Vec<_>>(),
            vec![2]
        );
        assert_eq!(&std::fs::read(&path).unwrap()[..HEADER_LEN], MAGIC);
    }

    #[test]
    fn torn_tail_is_truncated_then_appended() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("graph.wal");
        let w = WalWriter::open(&path, SyncMode::Always).unwrap();
        w.append(&[op(1)]).unwrap();
        w.append(&[op(2)]).unwrap();
        drop(w);

        let full = std::fs::read(&path).unwrap();
        std::fs::write(&path, &full[..full.len() - 3]).unwrap();
        let first = scan(&path).unwrap();
        assert_eq!(first.records.len(), 1);
        assert!(first.truncated_tail);
        assert_eq!(&std::fs::read(&path).unwrap()[..HEADER_LEN], MAGIC);

        truncate_valid_prefix(&path, first.valid_bytes).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().len(), first.valid_bytes);

        let w = WalWriter::open(&path, SyncMode::Always).unwrap();
        w.append(&[op(3)]).unwrap();
        drop(w);

        let after = scan(&path).unwrap();
        assert!(!after.truncated_tail);
        assert_eq!(
            after.records.iter().map(|r| r.seq).collect::<Vec<_>>(),
            vec![1, 3]
        );
    }

    #[test]
    fn mid_file_corruption_is_truncated_before_next_append() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("graph.wal");
        let w = WalWriter::open(&path, SyncMode::Always).unwrap();
        w.append(&[op(1)]).unwrap();
        w.append(&[op(2)]).unwrap();
        w.append(&[op(3)]).unwrap();
        drop(w);

        let mut bytes = std::fs::read(&path).unwrap();
        let first_len = u32::from_le_bytes(
            bytes[HEADER_LEN..HEADER_LEN + 4]
                .try_into()
                .expect("first frame length"),
        ) as usize;
        let second_start = HEADER_LEN + FRAME_HEADER + first_len;
        let second_len = u32::from_le_bytes(
            bytes[second_start..second_start + 4]
                .try_into()
                .expect("second frame length"),
        ) as usize;
        let corrupt_at = second_start + FRAME_HEADER + second_len - 1;
        bytes[corrupt_at] ^= 0xff;
        std::fs::write(&path, &bytes).unwrap();

        let first = scan(&path).unwrap();
        assert_eq!(first.records.len(), 1);
        assert!(first.truncated_tail);
        assert_eq!(first.valid_bytes, second_start as u64);

        truncate_valid_prefix(&path, first.valid_bytes).unwrap();
        let w = WalWriter::open(&path, SyncMode::Always).unwrap();
        w.append(&[op(4)]).unwrap();
        drop(w);

        let after = scan(&path).unwrap();
        assert!(!after.truncated_tail);
        assert_eq!(
            after.records.iter().map(|r| r.seq).collect::<Vec<_>>(),
            vec![1, 4],
            "recovery must stop at the first corrupt frame and drop later frames"
        );
    }

    #[test]
    fn short_header_is_reported_and_reinitialized() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("graph.wal");
        std::fs::write(&path, b"NCWA").unwrap();

        let first = scan(&path).unwrap();
        assert!(first.records.is_empty());
        assert!(first.truncated_tail);
        assert_eq!(first.valid_bytes, 0);

        truncate_valid_prefix(&path, first.valid_bytes).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().len(), 0);

        let w = WalWriter::open(&path, SyncMode::Always).unwrap();
        w.append(&[op(1)]).unwrap();
        drop(w);
        let after = scan(&path).unwrap();
        assert!(!after.truncated_tail);
        assert_eq!(
            after.records.iter().map(|r| r.seq).collect::<Vec<_>>(),
            vec![1]
        );
    }

    #[test]
    fn bad_magic_is_rejected_without_overwriting() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("graph.wal");
        let raw = b"BADMAGIC-extra-bytes";
        std::fs::write(&path, raw).unwrap();

        let err = scan(&path).unwrap_err();
        assert!(matches!(err, NcError::Wal { .. }));
        assert!(err.to_string().contains("bad magic header"));
        let err = WalWriter::open(&path, SyncMode::Always).unwrap_err();
        assert!(matches!(err, NcError::Wal { .. }));
        assert_eq!(std::fs::read(&path).unwrap(), raw);
    }

    #[test]
    fn empty_file_is_initialized_on_open() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("graph.wal");
        std::fs::write(&path, b"").unwrap();

        let first = scan(&path).unwrap();
        assert!(first.records.is_empty());
        assert!(!first.truncated_tail);
        assert_eq!(first.valid_bytes, 0);

        let w = WalWriter::open(&path, SyncMode::Always).unwrap();
        assert_eq!(w.bytes(), HEADER_LEN as u64);
        drop(w);
        let after = scan(&path).unwrap();
        assert!(after.records.is_empty());
        assert!(!after.truncated_tail);
        assert_eq!(after.valid_bytes, HEADER_LEN as u64);
    }

    #[test]
    fn symbol_table_roundtrips_per_frame() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("graph.wal");
        let w = WalWriter::open(&path, SyncMode::Always).unwrap();
        w.append_with_symbols(
            &[op(1)],
            &[(0, "container".to_string()), (1, "calls".to_string())],
        )
        .unwrap();
        w.append_with_symbols(
            &[op(2)],
            &[
                (0, "container".to_string()),
                (1, "calls".to_string()),
                (2, "rps".to_string()),
            ],
        )
        .unwrap();
        drop(w);

        let scan = scan(&path).unwrap();
        assert_eq!(scan.records.len(), 2);
        assert_eq!(
            scan.records[0].symbols,
            vec![(0, "container".to_string()), (1, "calls".to_string())]
        );
        assert_eq!(
            scan.records[1].symbols,
            vec![
                (0, "container".to_string()),
                (1, "calls".to_string()),
                (2, "rps".to_string())
            ]
        );
    }

    #[test]
    fn legacy_frames_without_symbol_table_still_decode() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("graph.wal");

        // Old frame layout: seq, op count, ops — no trailing symbol table.
        let mut payload = Encoder::new();
        payload.varint(7);
        payload.varint(1);
        encode_op(&mut payload, &op(7));
        let payload = payload.finish();
        let mut bytes = MAGIC.to_vec();
        bytes.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&crc32fast::hash(&payload).to_le_bytes());
        bytes.extend_from_slice(&payload);
        std::fs::write(&path, bytes).unwrap();

        let scan = scan(&path).unwrap();
        assert_eq!(scan.records.len(), 1);
        assert_eq!(scan.records[0].seq, 7);
        assert!(scan.records[0].symbols.is_empty());
        assert!(!scan.truncated_tail);
    }
}
