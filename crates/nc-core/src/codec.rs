//! Minimal, allocation-conscious binary primitives shared by the WAL, the
//! snapshot format and the metric blocks.
//!
//! The engine deliberately avoids `serde` on the hot path: every byte written
//! to disk here is produced by an explicit `Encoder` call, so the on-disk
//! format is stable, inspectable and versioned at the container level rather
//! than the serialiser level.
//!
//! Encoding rules
//! --------------
//! * unsigned integers -> LEB128 varints (1 byte for &lt; 128)
//! * signed integers   -> zig-zag then varint
//! * `f64`              -> 8 little endian bytes (bit-exact round trip)
//! * bytes / strings   -> varint length prefix followed by the payload
//!
//! A `f64` payload is *not* varint encoded: metric values are high entropy and
//! the Gorilla codec in [`crate::metrics::gorilla`] already does the
//! compression work for them.

use crate::error::{NcError, NcResult};

/// Growable binary writer.
#[derive(Debug, Default, Clone)]
pub struct Encoder {
    buf: Vec<u8>,
}

impl Encoder {
    /// Creates an empty encoder.
    pub fn new() -> Self {
        Encoder { buf: Vec::new() }
    }

    /// Creates an encoder with a preallocated backing buffer.
    pub fn with_capacity(cap: usize) -> Self {
        Encoder {
            buf: Vec::with_capacity(cap),
        }
    }

    /// Number of bytes written so far.
    #[inline]
    pub fn len(&self) -> usize {
        self.buf.len()
    }

    /// True when nothing has been written.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    /// Borrow the written bytes.
    #[inline]
    pub fn as_slice(&self) -> &[u8] {
        &self.buf
    }

    /// Consume the encoder and return the buffer.
    #[inline]
    pub fn finish(self) -> Vec<u8> {
        self.buf
    }

    /// Drops the contents while keeping the allocation.
    pub fn clear(&mut self) {
        self.buf.clear();
    }

    /// Writes one byte.
    #[inline]
    pub fn u8(&mut self, v: u8) {
        self.buf.push(v);
    }

    /// Writes a boolean as one byte.
    #[inline]
    pub fn bool(&mut self, v: bool) {
        self.buf.push(v as u8);
    }

    /// LEB128 unsigned varint.
    pub fn varint(&mut self, mut v: u64) {
        loop {
            let byte = (v & 0x7f) as u8;
            v >>= 7;
            if v == 0 {
                self.buf.push(byte);
                return;
            }
            self.buf.push(byte | 0x80);
        }
    }

    /// Zig-zag encoded signed varint.
    pub fn i64(&mut self, v: i64) {
        self.varint(zigzag_encode(v));
    }

    /// Bit-exact little-endian `f64`.
    #[inline]
    pub fn f64(&mut self, v: f64) {
        self.buf.extend_from_slice(&v.to_bits().to_le_bytes());
    }

    /// Little-endian fixed width `u32` (used by record framing).
    #[inline]
    pub fn u32_le(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    /// Writes a little-endian fixed width u64.
    #[inline]
    pub fn u64_le(&mut self, v: u64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    /// Varint length prefix followed by the raw bytes.
    pub fn bytes(&mut self, b: &[u8]) {
        self.varint(b.len() as u64);
        self.buf.extend_from_slice(b);
    }

    /// Varint length prefix followed by UTF-8 bytes.
    pub fn str(&mut self, s: &str) {
        self.bytes(s.as_bytes());
    }

    /// Raw bytes, no length prefix. The caller owns framing.
    pub fn raw(&mut self, b: &[u8]) {
        self.buf.extend_from_slice(b);
    }
}

/// Cursor over a byte slice.
#[derive(Debug, Clone)]
pub struct Decoder<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Decoder<'a> {
    /// Wraps a slice.
    #[inline]
    pub fn new(buf: &'a [u8]) -> Self {
        Decoder { buf, pos: 0 }
    }

    /// Current read offset.
    #[inline]
    pub fn pos(&self) -> usize {
        self.pos
    }

    /// Total length of the underlying slice.
    #[inline]
    pub fn len(&self) -> usize {
        self.buf.len()
    }

    /// True when the slice is empty regardless of position.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    /// True when every byte has been consumed.
    #[inline]
    pub fn at_end(&self) -> bool {
        self.pos >= self.buf.len()
    }

    /// Remaining unread bytes.
    #[inline]
    pub fn remaining(&self) -> usize {
        self.buf.len().saturating_sub(self.pos)
    }

    /// Fails when fewer than n bytes remain.
    fn need(&self, n: usize) -> NcResult<()> {
        if self.remaining() < n {
            return Err(NcError::codec(
                self.pos,
                format!("needed {} bytes, only {} left", n, self.remaining()),
            ));
        }
        Ok(())
    }

    /// Writes one byte.
    pub fn u8(&mut self) -> NcResult<u8> {
        self.need(1)?;
        let v = self.buf[self.pos];
        self.pos += 1;
        Ok(v)
    }

    /// Writes a boolean as one byte.
    pub fn bool(&mut self) -> NcResult<bool> {
        Ok(self.u8()? != 0)
    }

    /// LEB128 unsigned varint.
    pub fn varint(&mut self) -> NcResult<u64> {
        let mut result: u64 = 0;
        let mut shift = 0u32;
        loop {
            let byte = self.u8()?;
            if shift >= 64 {
                return Err(NcError::codec(self.pos, "varint overflow"));
            }
            result |= ((byte & 0x7f) as u64) << shift;
            if byte & 0x80 == 0 {
                return Ok(result);
            }
            shift += 7;
        }
    }

    /// Zig-zag decoded signed varint.
    pub fn i64(&mut self) -> NcResult<i64> {
        Ok(zigzag_decode(self.varint()?))
    }

    /// Writes eight little-endian bytes for an f64.
    pub fn f64(&mut self) -> NcResult<f64> {
        self.need(8)?;
        let mut b = [0u8; 8];
        b.copy_from_slice(&self.buf[self.pos..self.pos + 8]);
        self.pos += 8;
        Ok(f64::from_bits(u64::from_le_bytes(b)))
    }

    /// Writes a little-endian fixed width u32.
    pub fn u32_le(&mut self) -> NcResult<u32> {
        self.need(4)?;
        let mut b = [0u8; 4];
        b.copy_from_slice(&self.buf[self.pos..self.pos + 4]);
        self.pos += 4;
        Ok(u32::from_le_bytes(b))
    }

    /// Writes a little-endian fixed width u64.
    pub fn u64_le(&mut self) -> NcResult<u64> {
        self.need(8)?;
        let mut b = [0u8; 8];
        b.copy_from_slice(&self.buf[self.pos..self.pos + 8]);
        self.pos += 8;
        Ok(u64::from_le_bytes(b))
    }

    /// Reads a varint length prefix then that many bytes.
    pub fn bytes(&mut self) -> NcResult<&'a [u8]> {
        let n = self.varint()? as usize;
        self.need(n)?;
        let s = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }

    /// Reads a length-prefixed UTF-8 string.
    pub fn str(&mut self) -> NcResult<&'a str> {
        let b = self.bytes()?;
        std::str::from_utf8(b).map_err(|e| NcError::codec(self.pos, format!("bad utf8: {e}")))
    }

    /// Reads exactly `n` bytes without a length prefix.
    pub fn take(&mut self, n: usize) -> NcResult<&'a [u8]> {
        self.need(n)?;
        let s = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }

    /// Skips `n` bytes.
    pub fn skip(&mut self, n: usize) -> NcResult<()> {
        self.need(n)?;
        self.pos += n;
        Ok(())
    }
}

/// Maps a signed integer onto an unsigned one so small magnitudes stay short.
#[inline]
pub fn zigzag_encode(v: i64) -> u64 {
    ((v << 1) ^ (v >> 63)) as u64
}

/// Inverse of [`zigzag_encode`].
#[inline]
pub fn zigzag_decode(v: u64) -> i64 {
    ((v >> 1) as i64) ^ -((v & 1) as i64)
}

/// Number of bytes `v` occupies as a LEB128 varint.
#[inline]
pub fn varint_len(mut v: u64) -> usize {
    let mut n = 1;
    while v >= 0x80 {
        v >>= 7;
        n += 1;
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zigzag_roundtrip() {
        for v in [
            0i64,
            -1,
            1,
            -2,
            2,
            i64::MAX,
            i64::MIN,
            1_700_000_000_000_000,
        ] {
            assert_eq!(zigzag_decode(zigzag_encode(v)), v, "value {v}");
        }
        assert_eq!(zigzag_encode(0), 0);
        assert_eq!(zigzag_encode(-1), 1);
        assert_eq!(zigzag_encode(1), 2);
    }

    #[test]
    fn varint_roundtrip() {
        let values = [0u64, 1, 127, 128, 300, 16_383, 16_384, u64::MAX];
        let mut enc = Encoder::new();
        for v in values {
            enc.varint(v);
        }
        assert_eq!(
            enc.len(),
            values.iter().map(|v| varint_len(*v)).sum::<usize>()
        );
        let buf = enc.finish();
        let mut dec = Decoder::new(&buf);
        for v in values {
            assert_eq!(dec.varint().unwrap(), v);
        }
        assert!(dec.at_end());
    }

    #[test]
    fn roundtrip_everything() {
        let mut enc = Encoder::new();
        enc.u8(7);
        enc.bool(true);
        enc.i64(-123456789);
        enc.f64(std::f64::consts::PI);
        enc.str("container/api-7d9");
        enc.bytes(&[0, 1, 2, 3]);
        enc.u32_le(0xdead_beef);
        let buf = enc.finish();

        let mut dec = Decoder::new(&buf);
        assert_eq!(dec.u8().unwrap(), 7);
        assert!(dec.bool().unwrap());
        assert_eq!(dec.i64().unwrap(), -123456789);
        assert_eq!(dec.f64().unwrap(), std::f64::consts::PI);
        assert_eq!(dec.str().unwrap(), "container/api-7d9");
        assert_eq!(dec.bytes().unwrap(), &[0, 1, 2, 3]);
        assert_eq!(dec.u32_le().unwrap(), 0xdead_beef);
        assert!(dec.at_end());
    }

    #[test]
    fn truncated_buffer_is_an_error_not_a_panic() {
        let mut enc = Encoder::new();
        enc.varint(1_000_000);
        let buf = enc.finish();
        let mut dec = Decoder::new(&buf[..1]);
        assert!(dec.varint().is_err());
    }

    #[test]
    fn nan_and_inf_roundtrip_bit_exactly() {
        let mut enc = Encoder::new();
        enc.f64(f64::NAN);
        enc.f64(f64::INFINITY);
        enc.f64(-0.0);
        let buf = enc.finish();
        let mut dec = Decoder::new(&buf);
        assert!(dec.f64().unwrap().is_nan());
        assert_eq!(dec.f64().unwrap(), f64::INFINITY);
        assert_eq!(dec.f64().unwrap().to_bits(), (-0.0f64).to_bits());
    }
}
