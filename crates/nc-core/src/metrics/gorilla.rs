//! Columnar time-series encoding for one series inside one time bucket.
//!
//! # Layout
//!
//! ```text
//! varint   point_count
//! zigzag   timestamp[0]
//! varint   delta[0]                     = t1 - t0          (sample period)
//! zigzag   delta-of-delta[i]            for i >= 1          (0 for a regular cadence)
//! u8       leading_zero_bytes           XOR compression of value[0]
//! bytes    significant_bytes            ...
//! ```
//!
//! Two ideas do the heavy lifting:
//!
//! * **delta-of-delta timestamps.** Infrastructure telemetry is sampled on a
//!   fixed cadence (the plan calls for one batch every 30 s). The second
//!   difference is therefore almost always zero and costs exactly one byte,
//!   where a raw `i64` would cost eight.
//! * **byte-granular XOR of consecutive values.** A floating point rps or p99
//!   series moves in the low mantissa bits; XOR with the previous value leaves
//!   the high bytes zero, and those are dropped. Gorilla uses a bit-granular
//!   variant; byte granularity trades a few percent of ratio for a codec that
//!   has no bit reader and therefore cannot silently desynchronise.
//!
//! A series that never changes costs one byte per point plus the first value.

use crate::codec::{Decoder, Encoder};
use crate::error::NcResult;
use crate::model::Tick;

/// One observation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    /// Timestamp in microseconds.
    pub ts: Tick,
    /// Measured value.
    pub value: f64,
}

/// Encodes a series of points. The input must be sorted by timestamp.
pub fn encode(points: &[Point]) -> Vec<u8> {
    let mut enc = Encoder::with_capacity(points.len() * 2 + 16);
    enc.varint(points.len() as u64);
    if points.is_empty() {
        return enc.finish();
    }

    enc.i64(points[0].ts);
    if points.len() > 1 {
        let d0 = points[1].ts.wrapping_sub(points[0].ts);
        enc.varint(d0.max(0) as u64);
        let mut prev_delta = d0;
        for w in points
            .windows(2)
            .skip(1)
            .take(points.len().saturating_sub(2))
        {
            let delta = w[1].ts.wrapping_sub(w[0].ts);
            enc.i64(delta.wrapping_sub(prev_delta));
            prev_delta = delta;
        }
    }

    // The first value is written verbatim; every later value is XORed with its
    // predecessor and only the non-zero high bytes are kept.
    let mut prev_bits = points[0].value.to_bits();
    enc.raw(&prev_bits.to_be_bytes());
    for p in &points[1..] {
        let bits = p.value.to_bits();
        let xor = bits ^ prev_bits;
        if xor == 0 {
            enc.u8(0);
        } else {
            let bytes = xor.to_be_bytes();
            let leading = bytes.iter().take_while(|b| **b == 0).count() as u8;
            enc.u8(leading + 1);
            enc.raw(&bytes[leading as usize..]);
        }
        prev_bits = bits;
    }
    enc.finish()
}

/// Decodes a series produced by [`encode`].
pub fn decode(buf: &[u8]) -> NcResult<Vec<Point>> {
    let mut dec = Decoder::new(buf);
    let n = dec.varint()? as usize;
    if n == 0 {
        return Ok(Vec::new());
    }
    let mut points = Vec::with_capacity(n);
    let mut ts = dec.i64()?;
    points.push(Point { ts, value: 0.0 });

    if n > 1 {
        let mut prev_delta = dec.varint()? as i64;
        ts = ts.wrapping_add(prev_delta);
        points.push(Point { ts, value: 0.0 });
        for _ in 2..n {
            let dd = dec.i64()?;
            prev_delta = prev_delta.wrapping_add(dd);
            ts = ts.wrapping_add(prev_delta);
            points.push(Point { ts, value: 0.0 });
        }
    }

    let mut prev_bits = 0u64;
    for (i, p) in points.iter_mut().enumerate() {
        let bits = if i == 0 {
            let mut bytes = [0u8; 8];
            bytes.copy_from_slice(dec.take(8)?);
            u64::from_be_bytes(bytes)
        } else {
            let tag = dec.u8()?;
            if tag == 0 {
                prev_bits
            } else {
                let leading = (tag - 1) as usize;
                let significant = 8usize.saturating_sub(leading);
                let mut bytes = [0u8; 8];
                bytes[leading..].copy_from_slice(dec.take(significant)?);
                prev_bits ^ u64::from_be_bytes(bytes)
            }
        };
        p.value = f64::from_bits(bits);
        prev_bits = bits;
    }
    Ok(points)
}

/// Sorts by timestamp and keeps the last value written for duplicated stamps.
///
/// Duplicate timestamps are normal in ingest: two scrapes of the same 30 s
/// bucket carry the same window start, and the later observation is the one the
/// collector believes.
pub fn normalize(points: &mut Vec<Point>) {
    if points.windows(2).any(|w| w[0].ts > w[1].ts) {
        points.sort_by_key(|p| p.ts);
    }
    let mut out: Vec<Point> = Vec::with_capacity(points.len());
    for p in points.iter() {
        match out.last_mut() {
            Some(last) if last.ts == p.ts => *last = *p,
            _ => out.push(*p),
        }
    }
    *points = out;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regular_cadence_roundtrip() {
        let mut pts = Vec::new();
        for i in 0..600 {
            pts.push(Point {
                ts: 1_700_000_000_000_000 + i * 30_000_000,
                value: 100.0 + (i % 7) as f64,
            });
        }
        let buf = encode(&pts);
        let back = decode(&buf).unwrap();
        assert_eq!(back.len(), pts.len());
        for (a, b) in pts.iter().zip(back.iter()) {
            assert_eq!(a.ts, b.ts);
            assert_eq!(a.value.to_bits(), b.value.to_bits());
        }
    }

    #[test]
    fn constant_series_is_tiny() {
        let pts: Vec<Point> = (0..1000)
            .map(|i| Point {
                ts: i * 30_000_000,
                value: 42.0,
            })
            .collect();
        let buf = encode(&pts);
        // 3 bytes per point is the delta-of-delta floor plus 1 byte per value.
        assert!(buf.len() < pts.len() * 4, "got {} bytes", buf.len());
    }

    #[test]
    fn irregular_timestamps_roundtrip() {
        let pts = vec![
            Point { ts: 5, value: 1.0 },
            Point { ts: 9, value: -1.0 },
            Point {
                ts: 9_000_000_000,
                value: 0.0,
            },
            Point {
                ts: 9_000_000_001,
                value: f64::INFINITY,
            },
        ];
        let back = decode(&encode(&pts)).unwrap();
        for (a, b) in pts.iter().zip(back.iter()) {
            assert_eq!(a.ts, b.ts);
            assert_eq!(a.value.to_bits(), b.value.to_bits());
        }
    }

    #[test]
    fn nan_survives() {
        let pts = vec![
            Point {
                ts: 1,
                value: f64::NAN,
            },
            Point { ts: 2, value: 3.25 },
        ];
        let back = decode(&encode(&pts)).unwrap();
        assert!(back[0].value.is_nan());
        assert_eq!(back[1].value, 3.25);
    }

    #[test]
    fn empty_series() {
        let buf = encode(&[]);
        assert!(decode(&buf).unwrap().is_empty());
    }

    #[test]
    fn normalize_dedupes_and_sorts() {
        let mut pts = vec![
            Point { ts: 30, value: 3.0 },
            Point { ts: 10, value: 1.0 },
            Point {
                ts: 30,
                value: 33.0,
            },
            Point { ts: 20, value: 2.0 },
        ];
        normalize(&mut pts);
        assert_eq!(pts.len(), 3);
        assert_eq!(pts[2].ts, 30);
        assert_eq!(pts[2].value, 33.0);
    }
}
