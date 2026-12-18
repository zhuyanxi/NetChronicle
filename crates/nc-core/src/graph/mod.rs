//! Temporal property graph: version chains, the in-memory store, WAL and
//! snapshots.
//!
//! The module boundary matters. [`chain`] knows nothing about graphs - it is a
//! time-indexed sequence of versioned property maps. [`store`] adds identity
//! and adjacency. [`wal`] and [`snapshot`] only know how to move [`GraphOp`]
//! values to and from bytes. Keeping the encoders outside the store is what
//! lets replay reuse the exact same apply path as live ingest.

pub mod chain;
pub mod snapshot;
pub mod store;
pub mod wal;

pub use chain::{Version, VersionBody, VersionChain, VersionView, DEFAULT_ANCHOR_STRIDE};
pub use snapshot::GraphSnapshot;
pub use store::{
    apply_op, ChangeCursor, ChangeEvent, ChangeKind, ChangePage, CommitLog, CommitResult,
    Direction, EntityEvent, EntityRecord, EntitySnapshot, GraphInner, GraphOp, GraphStats,
    GraphStore, IdHighWater, IdKind, NoHighWater, RelationEvent, RelationRecord, RelationSnapshot,
};
pub use wal::{WalRecord, WalWriter};

use crate::codec::{Decoder, Encoder};
use crate::error::{NcError, NcResult};
use crate::model::{PropOp, PropValue, Props};

/// Tag byte for a vertex version.
pub(crate) const TAG_ENTITY: u8 = 1;
/// Tag byte for an edge version.
pub(crate) const TAG_RELATION: u8 = 2;

fn encode_value(enc: &mut Encoder, v: &PropValue) {
    match v {
        PropValue::Null => enc.u8(0),
        PropValue::Bool(b) => {
            enc.u8(1);
            enc.bool(*b);
        }
        PropValue::Int(i) => {
            enc.u8(2);
            enc.i64(*i);
        }
        PropValue::Float(f) => {
            enc.u8(3);
            enc.f64(*f);
        }
        PropValue::Str(s) => {
            enc.u8(4);
            enc.str(s);
        }
    }
}

fn decode_value(dec: &mut Decoder<'_>) -> NcResult<PropValue> {
    Ok(match dec.u8()? {
        0 => PropValue::Null,
        1 => PropValue::Bool(dec.bool()?),
        2 => PropValue::Int(dec.i64()?),
        3 => PropValue::Float(dec.f64()?),
        4 => PropValue::Str(dec.str()?.to_string()),
        other => return Err(NcError::codec(dec.pos(), format!("bad value tag {other}"))),
    })
}

/// Serialises a property map.
pub(crate) fn encode_props(enc: &mut Encoder, props: &Props) {
    enc.varint(props.len() as u64);
    for (k, v) in props {
        enc.str(k);
        encode_value(enc, v);
    }
}

/// Deserialises a property map.
pub(crate) fn decode_props(dec: &mut Decoder<'_>) -> NcResult<Props> {
    let n = dec.varint()? as usize;
    let mut props = Props::new();
    for _ in 0..n {
        let k = dec.str()?.to_string();
        props.insert(k, decode_value(dec)?);
    }
    Ok(props)
}

/// Serialises an optional property map (None marks a disappearance).
pub(crate) fn encode_opt_props(enc: &mut Encoder, props: &Option<Props>) {
    match props {
        None => enc.u8(0),
        Some(p) => {
            enc.u8(1);
            encode_props(enc, p);
        }
    }
}

/// Deserialises an optional property map.
pub(crate) fn decode_opt_props(dec: &mut Decoder<'_>) -> NcResult<Option<Props>> {
    match dec.u8()? {
        0 => Ok(None),
        1 => Ok(Some(decode_props(dec)?)),
        other => Err(NcError::codec(dec.pos(), format!("bad props tag {other}"))),
    }
}

/// Serialises a property patch op list.
pub(crate) fn encode_patch(enc: &mut Encoder, ops: &[PropOp]) {
    enc.varint(ops.len() as u64);
    for op in ops {
        match op {
            PropOp::Put(k, v) => {
                enc.u8(0);
                enc.str(k);
                encode_value(enc, v);
            }
            PropOp::Del(k) => {
                enc.u8(1);
                enc.str(k);
            }
        }
    }
}

/// Deserialises a property patch op list.
pub(crate) fn decode_patch(dec: &mut Decoder<'_>) -> NcResult<Vec<PropOp>> {
    let n = dec.varint()? as usize;
    let mut ops = Vec::with_capacity(n);
    for _ in 0..n {
        match dec.u8()? {
            0 => {
                let k = dec.str()?.to_string();
                ops.push(PropOp::Put(k, decode_value(dec)?));
            }
            1 => ops.push(PropOp::Del(dec.str()?.to_string())),
            other => return Err(NcError::codec(dec.pos(), format!("bad op tag {other}"))),
        }
    }
    Ok(ops)
}

fn encode_end(enc: &mut Encoder, vt_to: &Option<i64>) {
    match vt_to {
        None => enc.u8(0),
        Some(t) => {
            enc.u8(1);
            enc.i64(*t);
        }
    }
}

fn decode_end(dec: &mut Decoder<'_>) -> NcResult<Option<i64>> {
    Ok(if dec.u8()? == 1 {
        Some(dec.i64()?)
    } else {
        None
    })
}

/// Serialises one graph op.
pub(crate) fn encode_op(enc: &mut Encoder, op: &store::GraphOp) {
    match op {
        store::GraphOp::EntityVersion {
            id,
            kind,
            key,
            vt_from,
            vt_to,
            commit_seq,
            ingest_ts,
            props,
        } => {
            enc.u8(TAG_ENTITY);
            enc.varint(*id);
            enc.varint(*kind as u64);
            enc.str(key);
            enc.i64(*vt_from);
            encode_end(enc, vt_to);
            enc.varint(*commit_seq);
            enc.i64(*ingest_ts);
            encode_opt_props(enc, props);
        }
        store::GraphOp::RelationVersion {
            id,
            src,
            dst,
            rel_type,
            vt_from,
            vt_to,
            commit_seq,
            ingest_ts,
            props,
        } => {
            enc.u8(TAG_RELATION);
            enc.varint(*id);
            enc.varint(*src);
            enc.varint(*dst);
            enc.varint(*rel_type as u64);
            enc.i64(*vt_from);
            encode_end(enc, vt_to);
            enc.varint(*commit_seq);
            enc.i64(*ingest_ts);
            encode_opt_props(enc, props);
        }
    }
}

/// Deserialises one graph op.
pub(crate) fn decode_op(dec: &mut Decoder<'_>) -> NcResult<store::GraphOp> {
    let tag = dec.u8()?;
    match tag {
        TAG_ENTITY => {
            let id = dec.varint()?;
            let kind = dec.varint()? as u32;
            let key = dec.str()?.to_string();
            let vt_from = dec.i64()?;
            let vt_to = decode_end(dec)?;
            let commit_seq = dec.varint()?;
            let ingest_ts = dec.i64()?;
            let props = decode_opt_props(dec)?;
            Ok(store::GraphOp::EntityVersion {
                id,
                kind,
                key,
                vt_from,
                vt_to,
                commit_seq,
                ingest_ts,
                props,
            })
        }
        TAG_RELATION => {
            let id = dec.varint()?;
            let src = dec.varint()?;
            let dst = dec.varint()?;
            let rel_type = dec.varint()? as u32;
            let vt_from = dec.i64()?;
            let vt_to = decode_end(dec)?;
            let commit_seq = dec.varint()?;
            let ingest_ts = dec.i64()?;
            let props = decode_opt_props(dec)?;
            Ok(store::GraphOp::RelationVersion {
                id,
                src,
                dst,
                rel_type,
                vt_from,
                vt_to,
                commit_seq,
                ingest_ts,
                props,
            })
        }
        other => Err(NcError::codec(dec.pos(), format!("bad op tag {other}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn props_roundtrip() {
        let mut p = Props::new();
        p.insert("a".into(), PropValue::Int(-5));
        p.insert("b".into(), PropValue::Str("x".into()));
        p.insert("c".into(), PropValue::Float(1.5));
        p.insert("d".into(), PropValue::Bool(true));
        p.insert("e".into(), PropValue::Null);

        let mut enc = Encoder::new();
        encode_props(&mut enc, &p);
        let buf = enc.finish();
        let mut dec = Decoder::new(&buf);
        assert_eq!(decode_props(&mut dec).unwrap(), p);
    }

    #[test]
    fn op_roundtrip_entity_and_relation() {
        let e = store::GraphOp::EntityVersion {
            id: 42,
            kind: 3,
            key: "api-7d9".into(),
            vt_from: 1_700_000_000_000_000,
            vt_to: Some(1_700_000_060_000_000),
            commit_seq: 7,
            ingest_ts: 1_700_000_060_500_000,
            props: None,
        };
        let r = store::GraphOp::RelationVersion {
            id: 9,
            src: 1,
            dst: 2,
            rel_type: 4,
            vt_from: 5,
            vt_to: None,
            commit_seq: 8,
            ingest_ts: 9,
            props: Some(Props::new()),
        };
        let mut enc = Encoder::new();
        encode_op(&mut enc, &e);
        encode_op(&mut enc, &r);
        let buf = enc.finish();
        let mut dec = Decoder::new(&buf);
        assert_eq!(decode_op(&mut dec).unwrap(), e);
        assert_eq!(decode_op(&mut dec).unwrap(), r);
        assert!(dec.at_end());
    }

    #[test]
    fn patch_roundtrip() {
        let ops = vec![
            PropOp::Put("k".into(), PropValue::Int(1)),
            PropOp::Del("j".into()),
        ];
        let mut enc = Encoder::new();
        encode_patch(&mut enc, &ops);
        let buf = enc.finish();
        let mut dec = Decoder::new(&buf);
        assert_eq!(decode_patch(&mut dec).unwrap(), ops);
    }
}
