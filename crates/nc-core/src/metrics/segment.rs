//! Immutable metric segment files.
//!
//! A segment is the unit of metric durability: one file holds every series that
//! produced points during one flush bucket. Immutability is what makes the
//! retention worker trivial - dropping history is unlinking a file plus a
//! catalog row, never a rewrite.
//!
//! ```text
//! magic "NCMSEG01" | u32 version | u64 segment_id | i64 start | i64 end
//! u32 series_count | u8 compressed | u32 payload_len | payload | u32 crc32
//! ```
//!
//! The payload is a flat sequence of per-series blocks; each block carries its
//! own length so a reader that only wants one series can skip the rest without
//! decoding them. Payloads are zstd compressed by default: the Gorilla codec
//! already removes the redundancy inside a series, and zstd removes the
//! redundancy across series that share a shape (which in a Kubernetes topology
//! is most of them).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::codec::{Decoder, Encoder};
use crate::error::{NcError, NcResult};
use crate::metrics::gorilla::{self, Point};
use crate::model::Tick;

const MAGIC: &[u8; 8] = b"NCMSEG01";
/// Segment container version.
pub const SEGMENT_VERSION: u32 = 1;

/// Catalog entry for one segment file.
#[derive(Debug, Clone)]
pub struct SegmentMeta {
    /// Monotonic segment id.
    pub id: u64,
    /// File on disk.
    pub path: PathBuf,
    /// Earliest timestamp covered.
    pub start: Tick,
    /// Latest timestamp covered.
    pub end: Tick,
    /// Series ids present in the file.
    pub series: Vec<u64>,
    /// File size in bytes.
    pub bytes: u64,
}

/// Path used for a segment with `id` inside `dir`.
pub fn segment_path(dir: &Path, id: u64) -> PathBuf {
    dir.join(format!("seg-{id:010}.ncm"))
}

/// One series block as validated by [`inspect`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SegmentSeriesInfo {
    /// Series id.
    pub series_id: u64,
    /// Metric symbol id.
    pub metric_id: u32,
    /// Number of decoded points.
    pub count: u64,
    /// Earliest point timestamp in the block.
    pub first_ts: Tick,
    /// Latest point timestamp in the block.
    pub last_ts: Tick,
}

/// Fully validated metadata for one segment file.
#[derive(Debug, Clone)]
pub struct SegmentInfo {
    /// Segment id stored in the file header.
    pub id: u64,
    /// Earliest timestamp across the segment.
    pub start: Tick,
    /// Latest timestamp across the segment.
    pub end: Tick,
    /// File size in bytes.
    pub bytes: u64,
    /// Validated series blocks in file order.
    pub series: Vec<SegmentSeriesInfo>,
}

/// Writes one segment holding the supplied series.
///
/// The caller supplies points already sorted and normalised.
pub fn write_segment(
    dir: &Path,
    id: u64,
    start: Tick,
    end: Tick,
    series: &[(u64, u32, Vec<Point>)],
    compress: bool,
) -> NcResult<SegmentMeta> {
    #[cfg(feature = "test-failpoints")]
    crate::failpoints::hit(crate::failpoints::names::SEGMENT_WRITE_BEFORE)
        .map_err(|msg| NcError::Block { block: id, msg })?;
    std::fs::create_dir_all(dir).map_err(|e| NcError::io(dir.display().to_string(), e))?;
    let mut payload = Encoder::with_capacity(series.len() * 32);
    for (sid, metric, points) in series {
        let encoded = gorilla::encode(points);
        payload.varint(*sid);
        payload.varint(*metric as u64);
        payload.varint(points.len() as u64);
        payload.varint(encoded.len() as u64);
        payload.raw(&encoded);
    }
    let payload = payload.finish();
    let body = if compress {
        zstd::encode_all(payload.as_slice(), 3).map_err(|e| NcError::Block {
            block: id,
            msg: format!("zstd: {e}"),
        })?
    } else {
        payload
    };

    let mut header = Encoder::with_capacity(48);
    header.raw(MAGIC);
    header.u32_le(SEGMENT_VERSION);
    header.u64_le(id);
    header.i64(start);
    header.i64(end);
    header.u32_le(series.len() as u32);
    header.u8(if compress { 1 } else { 0 });
    header.u32_le(body.len() as u32);
    let mut out = header.finish();
    out.extend_from_slice(&body);
    out.extend_from_slice(&crc32fast::hash(&body).to_le_bytes());

    let path = segment_path(dir, id);
    let tmp = crate::fsutil::temp_sibling(&path);
    let write_result = (|| -> NcResult<()> {
        use std::io::Write;
        let mut f =
            std::fs::File::create(&tmp).map_err(|e| NcError::io(tmp.display().to_string(), e))?;
        f.write_all(&out)
            .map_err(|e| NcError::io(tmp.display().to_string(), e))?;
        f.sync_all()
            .map_err(|e| NcError::io(tmp.display().to_string(), e))?;
        Ok(())
    })();
    if let Err(err) = write_result {
        crate::fsutil::remove_temp(&tmp);
        return Err(err);
    }
    if let Err(err) = std::fs::rename(&tmp, &path) {
        crate::fsutil::remove_temp(&tmp);
        return Err(NcError::io(path.display().to_string(), err));
    }
    crate::fsutil::sync_parent_dir(&path)?;
    #[cfg(feature = "test-failpoints")]
    crate::failpoints::hit(crate::failpoints::names::SEGMENT_WRITE_AFTER)
        .map_err(|msg| NcError::Block { block: id, msg })?;

    Ok(SegmentMeta {
        id,
        path,
        start,
        end,
        series: series.iter().map(|(s, _, _)| *s).collect(),
        bytes: out.len() as u64,
    })
}

struct SegmentHeader {
    compressed: bool,
    body: Vec<u8>,
}

struct ParsedFile {
    id: u64,
    start: Tick,
    end: Tick,
    series_count: usize,
    compressed: bool,
    body: Vec<u8>,
    bytes: u64,
}

fn parse_file(path: &Path) -> NcResult<ParsedFile> {
    let bytes = std::fs::read(path).map_err(|e| NcError::io(path.display().to_string(), e))?;
    let header_len = 8 + 4 + 8 + 8 + 8 + 4 + 1 + 4;
    if bytes.len() < header_len + 4 || &bytes[..8] != MAGIC {
        return Err(NcError::Block {
            block: 0,
            msg: format!("bad segment {}", path.display()),
        });
    }
    let mut dec = Decoder::new(&bytes);
    dec.skip(8)?;
    let version = dec.u32_le()?;
    if version != SEGMENT_VERSION {
        return Err(NcError::Block {
            block: 0,
            msg: format!("segment version {version}"),
        });
    }
    let id = dec.u64_le()?;
    let start = dec.i64()?;
    let end = dec.i64()?;
    let series_count = dec.u32_le()? as usize;
    let compressed = dec.u8()? == 1;
    let payload_len = dec.u32_le()? as usize;
    let body_start = dec.pos();
    if body_start + payload_len + 4 > bytes.len() {
        return Err(NcError::Block {
            block: id,
            msg: "truncated payload".into(),
        });
    }
    let body = &bytes[body_start..body_start + payload_len];
    let stored = u32::from_le_bytes(
        bytes[body_start + payload_len..body_start + payload_len + 4]
            .try_into()
            .unwrap(),
    );
    if crc32fast::hash(body) != stored {
        return Err(NcError::Block {
            block: id,
            msg: "checksum mismatch".into(),
        });
    }
    let decoded = if compressed {
        zstd::decode_all(body).map_err(|e| NcError::Block {
            block: id,
            msg: format!("zstd: {e}"),
        })?
    } else {
        body.to_vec()
    };
    Ok(ParsedFile {
        id,
        start,
        end,
        series_count,
        compressed,
        body: decoded,
        bytes: bytes.len() as u64,
    })
}

fn read_header(path: &Path) -> NcResult<SegmentHeader> {
    let parsed = parse_file(path)?;
    Ok(SegmentHeader {
        compressed: parsed.compressed,
        body: parsed.body,
    })
}

/// Validates a segment file and returns its metadata.
///
/// Unlike [`read_all`], this checks every series block and its Gorilla payload,
/// so startup reconciliation can quarantine a corrupt file instead of serving
/// partial data or failing later with an IO/decoder error.
pub fn inspect(path: &Path) -> NcResult<SegmentInfo> {
    let parsed = parse_file(path)?;
    let mut dec = Decoder::new(&parsed.body);
    let mut series = Vec::with_capacity(parsed.series_count);
    for _ in 0..parsed.series_count {
        let series_id = dec.varint()?;
        let metric_raw = dec.varint()?;
        if metric_raw > u32::MAX as u64 {
            return Err(NcError::Block {
                block: parsed.id,
                msg: format!("metric id {metric_raw} out of range"),
            });
        }
        let count = dec.varint()?;
        let len = dec.varint()? as usize;
        let encoded = dec.take(len)?;
        let points = gorilla::decode(encoded).map_err(|e| NcError::Block {
            block: parsed.id,
            msg: format!("series {series_id}: {e}"),
        })?;
        if points.len() as u64 != count {
            return Err(NcError::Block {
                block: parsed.id,
                msg: format!(
                    "series {series_id} declares {count} points but payload encodes {}",
                    points.len()
                ),
            });
        }
        let first_ts = points.first().map(|p| p.ts).unwrap_or(parsed.start);
        let last_ts = points.last().map(|p| p.ts).unwrap_or(parsed.end);
        series.push(SegmentSeriesInfo {
            series_id,
            metric_id: metric_raw as u32,
            count,
            first_ts,
            last_ts,
        });
    }
    if !dec.at_end() {
        return Err(NcError::Block {
            block: parsed.id,
            msg: "trailing bytes in segment payload".into(),
        });
    }
    Ok(SegmentInfo {
        id: parsed.id,
        start: parsed.start,
        end: parsed.end,
        bytes: parsed.bytes,
        series,
    })
}

/// Reads every series in a segment.
pub fn read_all(meta: &SegmentMeta) -> NcResult<HashMap<u64, Vec<Point>>> {
    let h = read_header(&meta.path)?;
    let _ = h.compressed;
    let mut out = HashMap::with_capacity(meta.series.len());
    let mut dec = Decoder::new(&h.body);
    while !dec.at_end() {
        let sid = dec.varint()?;
        let _metric = dec.varint()?;
        let _count = dec.varint()?;
        let len = dec.varint()? as usize;
        let encoded = dec.take(len)?;
        out.insert(sid, gorilla::decode(encoded)?);
    }
    Ok(out)
}

/// Reads a single series out of a segment, skipping the others.
pub fn read_series(meta: &SegmentMeta, series_id: u64) -> NcResult<Option<Vec<Point>>> {
    if !meta.series.contains(&series_id) {
        return Ok(None);
    }
    let h = read_header(&meta.path)?;
    let mut dec = Decoder::new(&h.body);
    while !dec.at_end() {
        let sid = dec.varint()?;
        let _metric = dec.varint()?;
        let _count = dec.varint()?;
        let len = dec.varint()? as usize;
        if sid == series_id {
            let encoded = dec.take(len)?;
            return Ok(Some(gorilla::decode(encoded)?));
        }
        dec.skip(len)?;
    }
    Ok(None)
}

/// Deletes a segment file, tolerating an already-deleted file.
pub fn remove(meta: &SegmentMeta) -> NcResult<()> {
    match std::fs::remove_file(&meta.path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(NcError::io(meta.path.display().to_string(), e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn points(base: i64, n: usize) -> Vec<Point> {
        (0..n)
            .map(|i| Point {
                ts: base + i as i64 * 30_000_000,
                value: i as f64 * 1.5,
            })
            .collect()
    }

    #[test]
    fn write_read_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let a = points(1_000_000, 100);
        let b = points(1_000_000, 50);
        let meta = write_segment(
            dir.path(),
            7,
            1_000_000,
            1_000_000 + 99 * 30_000_000,
            &[(1, 0, a.clone()), (2, 1, b.clone())],
            true,
        )
        .unwrap();
        assert_eq!(meta.series.len(), 2);
        assert!(meta.bytes > 0);

        let all = read_all(&meta).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[&1].len(), 100);

        let one = read_series(&meta, 2).unwrap().unwrap();
        assert_eq!(one.len(), 50);
        assert_eq!(one[1].value, 1.5);
        assert!(read_series(&meta, 99).unwrap().is_none());
    }

    #[test]
    fn uncompressed_variant_also_roundtrips() {
        let dir = tempfile::tempdir().unwrap();
        let meta = write_segment(dir.path(), 1, 0, 10, &[(5, 0, points(0, 10))], false).unwrap();
        let one = read_series(&meta, 5).unwrap().unwrap();
        assert_eq!(one.len(), 10);
    }

    #[test]
    fn corrupt_file_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let meta = write_segment(dir.path(), 2, 0, 10, &[(1, 0, points(0, 10))], true).unwrap();
        let mut bytes = std::fs::read(&meta.path).unwrap();
        let n = bytes.len();
        bytes[n - 2] ^= 0xff;
        std::fs::write(&meta.path, &bytes).unwrap();
        assert!(read_all(&meta).is_err());
    }

    #[test]
    fn remove_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let meta = write_segment(dir.path(), 3, 0, 1, &[(1, 0, points(0, 1))], false).unwrap();
        remove(&meta).unwrap();
        remove(&meta).unwrap();
        assert!(!meta.path.exists());
    }
}
