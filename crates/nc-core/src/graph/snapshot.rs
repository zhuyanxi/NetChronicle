//! Point-in-time graph snapshots.
//!
//! A snapshot captures the *entire* logical graph: interner, vertex and edge
//! chains, id counters and the commit sequence. Recovery is
//!
//! ```text
//! newest snapshot -> replay every WAL batch with seq > snapshot.commit_seq
//! ```
//!
//! Because the WAL carries full temporal columns, replay reconstructs chains
//! byte-for-byte identically to the live path. That is the property AeonG
//! loses (its recovered deltas carry zeroed timestamps and never migrate).
//!
//! Snapshots are written to a temporary file and renamed into place, so a crash
//! mid-write can never leave a half-written snapshot that looks current.

use std::path::Path;

use crate::codec::{Decoder, Encoder};
use crate::error::{NcError, NcResult};
use crate::graph::chain::{Version, VersionBody, VersionChain};
use crate::graph::store::{GraphInner, RelationRecord};
use crate::graph::{decode_patch, decode_props, encode_patch, encode_props};
use crate::model::{EntityId, Interner, RelationId, Tick};

const MAGIC: &[u8; 8] = b"NCSNAP01";
/// Bumped whenever the on-disk shape changes incompatibly.
pub const FORMAT_VERSION: u32 = 1;

/// Snapshot payload before it is turned back into a live graph.
#[derive(Debug, Default)]
pub struct GraphSnapshot {
    /// Commit sequence the snapshot represents.
    pub commit_seq: u64,
    /// Next vertex id.
    pub next_entity: u64,
    /// Next edge id.
    pub next_relation: u64,
    /// Total versions, kept for the stats endpoint.
    pub total_versions: u64,
    /// Total anchor versions.
    pub total_anchors: u64,
    /// Interned symbol table.
    pub symbols: Vec<String>,
    /// Vertices.
    pub entities: Vec<SnapshotEntity>,
    /// Edges.
    pub relations: Vec<SnapshotRelation>,
}

/// One vertex inside a snapshot.
#[derive(Debug)]
pub struct SnapshotEntity {
    /// Dense id.
    pub id: u64,
    /// Interned kind.
    pub kind: u32,
    /// Business key.
    pub key: String,
    /// Version chain.
    pub versions: Vec<Version>,
}

/// One edge inside a snapshot.
#[derive(Debug)]
pub struct SnapshotRelation {
    /// Dense id.
    pub id: u64,
    /// Source vertex.
    pub src: u64,
    /// Destination vertex.
    pub dst: u64,
    /// Interned relation type.
    pub rel_type: u32,
    /// Version chain.
    pub versions: Vec<Version>,
}

fn encode_version(enc: &mut Encoder, v: &Version) {
    enc.i64(v.vt_from);
    match v.vt_to_explicit {
        None => enc.u8(0),
        Some(t) => {
            enc.u8(1);
            enc.i64(t);
        }
    }
    enc.varint(v.commit_seq);
    enc.i64(v.ingest_ts);
    match &v.body {
        VersionBody::Anchor(p) => {
            enc.u8(0);
            encode_props(enc, p);
        }
        VersionBody::Patch(ops) => {
            enc.u8(1);
            encode_patch(enc, ops);
        }
        VersionBody::Absent => enc.u8(2),
    }
}

fn decode_version(dec: &mut Decoder<'_>) -> NcResult<Version> {
    let vt_from: Tick = dec.i64()?;
    let vt_to_explicit = if dec.u8()? == 1 {
        Some(dec.i64()?)
    } else {
        None
    };
    let commit_seq = dec.varint()?;
    let ingest_ts = dec.i64()?;
    let body = match dec.u8()? {
        0 => VersionBody::Anchor(decode_props(dec)?),
        1 => VersionBody::Patch(decode_patch(dec)?),
        2 => VersionBody::Absent,
        other => {
            return Err(NcError::codec(
                dec.pos(),
                format!("bad version tag {other}"),
            ))
        }
    };
    Ok(Version {
        vt_from,
        vt_to_explicit,
        commit_seq,
        ingest_ts,
        anchor_idx: 0,
        body,
    })
}

impl GraphSnapshot {
    /// Captures a live graph. The caller must hold the read lock.
    pub fn capture(inner: &GraphInner) -> Self {
        let entities = inner
            .entities
            .iter()
            .map(|(id, rec)| SnapshotEntity {
                id: id.0,
                kind: rec.kind.0,
                key: rec.key.clone(),
                versions: rec.chain.versions().to_vec(),
            })
            .collect();
        let relations = inner
            .relations
            .iter()
            .map(|(id, rec)| SnapshotRelation {
                id: id.0,
                src: rec.src.0,
                dst: rec.dst.0,
                rel_type: rec.rel_type.0,
                versions: rec.chain.versions().to_vec(),
            })
            .collect();
        GraphSnapshot {
            commit_seq: inner.commit_seq,
            next_entity: inner.next_entity,
            next_relation: inner.next_relation,
            total_versions: inner.total_versions,
            total_anchors: inner.total_anchors,
            symbols: inner.interner.names().to_vec(),
            entities,
            relations,
        }
    }

    /// Rebuilds a live graph from the snapshot.
    pub fn into_inner(self, anchor_stride: u32) -> GraphInner {
        let mut inner = GraphInner::new();
        inner.interner = Interner::from_names(self.symbols);
        inner.commit_seq = self.commit_seq;
        inner.next_entity = self.next_entity.max(1);
        inner.entity_ceiling = inner.next_entity;
        inner.next_relation = self.next_relation.max(1);
        inner.relation_ceiling = inner.next_relation;
        inner.total_versions = self.total_versions;
        inner.total_anchors = self.total_anchors;
        for e in self.entities {
            let id = EntityId(e.id);
            inner
                .entity_lookup
                .entry(e.kind)
                .or_default()
                .insert(e.key.clone(), id);
            inner.entities.insert(
                id,
                crate::graph::store::EntityRecord {
                    kind: crate::model::KindId(e.kind),
                    key: e.key,
                    chain: VersionChain::restore(e.versions, anchor_stride),
                },
            );
        }
        for r in self.relations {
            let id = RelationId(r.id);
            inner.relation_lookup.insert((r.src, r.dst, r.rel_type), id);
            inner.add_relation_adjacency(r.src, r.dst, r.rel_type, id);
            inner.relations.insert(
                id,
                RelationRecord {
                    src: EntityId(r.src),
                    dst: EntityId(r.dst),
                    rel_type: crate::model::RelTypeId(r.rel_type),
                    chain: VersionChain::restore(r.versions, anchor_stride),
                },
            );
        }
        inner.reconcile_id_counters();
        inner
    }

    /// Serialises the snapshot, checksum included.
    pub fn encode(&self) -> Vec<u8> {
        let mut enc = Encoder::with_capacity(1 << 16);
        enc.u32_le(FORMAT_VERSION);
        enc.varint(self.commit_seq);
        enc.varint(self.next_entity);
        enc.varint(self.next_relation);
        enc.varint(self.total_versions);
        enc.varint(self.total_anchors);
        enc.varint(self.symbols.len() as u64);
        for s in &self.symbols {
            enc.str(s);
        }
        enc.varint(self.entities.len() as u64);
        for e in &self.entities {
            enc.varint(e.id);
            enc.varint(e.kind as u64);
            enc.str(&e.key);
            enc.varint(e.versions.len() as u64);
            for v in &e.versions {
                encode_version(&mut enc, v);
            }
        }
        enc.varint(self.relations.len() as u64);
        for r in &self.relations {
            enc.varint(r.id);
            enc.varint(r.src);
            enc.varint(r.dst);
            enc.varint(r.rel_type as u64);
            enc.varint(r.versions.len() as u64);
            for v in &r.versions {
                encode_version(&mut enc, v);
            }
        }
        enc.finish()
    }

    /// Decodes a snapshot produced by [`GraphSnapshot::encode`].
    pub fn decode(buf: &[u8]) -> NcResult<Self> {
        let mut dec = Decoder::new(buf);
        let version = dec.u32_le()?;
        if version != FORMAT_VERSION {
            return Err(NcError::Snapshot {
                path: "<memory>".into(),
                msg: format!("format version {version} unsupported"),
            });
        }
        let commit_seq = dec.varint()?;
        let next_entity = dec.varint()?;
        let next_relation = dec.varint()?;
        let total_versions = dec.varint()?;
        let total_anchors = dec.varint()?;
        let nsym = dec.varint()? as usize;
        let mut symbols = Vec::with_capacity(nsym);
        for _ in 0..nsym {
            symbols.push(dec.str()?.to_string());
        }
        let nent = dec.varint()? as usize;
        let mut entities = Vec::with_capacity(nent);
        for _ in 0..nent {
            let id = dec.varint()?;
            let kind = dec.varint()? as u32;
            let key = dec.str()?.to_string();
            let nv = dec.varint()? as usize;
            let mut versions = Vec::with_capacity(nv);
            for _ in 0..nv {
                versions.push(decode_version(&mut dec)?);
            }
            entities.push(SnapshotEntity {
                id,
                kind,
                key,
                versions,
            });
        }
        let nrel = dec.varint()? as usize;
        let mut relations = Vec::with_capacity(nrel);
        for _ in 0..nrel {
            let id = dec.varint()?;
            let src = dec.varint()?;
            let dst = dec.varint()?;
            let rel_type = dec.varint()? as u32;
            let nv = dec.varint()? as usize;
            let mut versions = Vec::with_capacity(nv);
            for _ in 0..nv {
                versions.push(decode_version(&mut dec)?);
            }
            relations.push(SnapshotRelation {
                id,
                src,
                dst,
                rel_type,
                versions,
            });
        }
        Ok(GraphSnapshot {
            commit_seq,
            next_entity,
            next_relation,
            total_versions,
            total_anchors,
            symbols,
            entities,
            relations,
        })
    }

    /// Writes the snapshot atomically to `path`.
    pub fn save(&self, path: &Path) -> NcResult<u64> {
        #[cfg(feature = "test-failpoints")]
        crate::failpoints::hit(crate::failpoints::names::SNAPSHOT_SAVE_BEFORE).map_err(|msg| {
            NcError::Snapshot {
                path: path.display().to_string(),
                msg,
            }
        })?;
        let payload = self.encode();
        let crc = crc32fast::hash(&payload);
        let mut out = Vec::with_capacity(payload.len() + 16);
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&(payload.len() as u64).to_le_bytes());
        out.extend_from_slice(&payload);
        out.extend_from_slice(&crc.to_le_bytes());

        let tmp = crate::fsutil::temp_sibling(path);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| NcError::io(parent.display().to_string(), e))?;
        }
        let write_result = (|| -> NcResult<()> {
            use std::io::Write;
            let mut f = std::fs::File::create(&tmp)
                .map_err(|e| NcError::io(tmp.display().to_string(), e))?;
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
        if let Err(err) = std::fs::rename(&tmp, path) {
            crate::fsutil::remove_temp(&tmp);
            return Err(NcError::io(path.display().to_string(), err));
        }
        // The rename is only durable once the directory entry is flushed.
        crate::fsutil::sync_parent_dir(path)?;
        #[cfg(feature = "test-failpoints")]
        crate::failpoints::hit(crate::failpoints::names::SNAPSHOT_SAVE_AFTER).map_err(|msg| {
            NcError::Snapshot {
                path: path.display().to_string(),
                msg,
            }
        })?;
        Ok(out.len() as u64)
    }

    /// Loads a snapshot from `path`. Returns Ok(None) when absent.
    pub fn load(path: &Path) -> NcResult<Option<Self>> {
        let bytes = match std::fs::read(path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(NcError::io(path.display().to_string(), e)),
        };
        if bytes.len() < 16 || &bytes[..8] != MAGIC {
            return Err(NcError::Snapshot {
                path: path.display().to_string(),
                msg: "bad magic".into(),
            });
        }
        let len = u64::from_le_bytes(bytes[8..16].try_into().unwrap()) as usize;
        if 16 + len + 4 > bytes.len() {
            return Err(NcError::Snapshot {
                path: path.display().to_string(),
                msg: "truncated body".into(),
            });
        }
        let payload = &bytes[16..16 + len];
        let stored = u32::from_le_bytes(bytes[16 + len..20 + len].try_into().unwrap());
        if crc32fast::hash(payload) != stored {
            return Err(NcError::Snapshot {
                path: path.display().to_string(),
                msg: "checksum mismatch".into(),
            });
        }
        Ok(Some(Self::decode(payload)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::store::GraphOp;
    use crate::model::{PropValue, Props};

    fn props(v: i64) -> Props {
        let mut p = Props::new();
        p.insert("v".into(), PropValue::Int(v));
        p
    }

    #[test]
    fn roundtrip_through_bytes_and_disk() {
        let mut inner = GraphInner::new();
        let k = inner.intern_kind("container");
        let t = inner.intern_rel("calls");
        inner.next_entity = 1;
        inner.entity_ceiling = 10;
        inner.next_relation = 1;
        inner.relation_ceiling = 10;
        let ops = vec![
            GraphOp::EntityVersion {
                id: 0,
                kind: k.0,
                key: "a".into(),
                vt_from: 100,
                vt_to: None,
                commit_seq: 1,
                ingest_ts: 100,
                props: Some(props(1)),
            },
            GraphOp::EntityVersion {
                id: 1,
                kind: k.0,
                key: "b".into(),
                vt_from: 100,
                vt_to: None,
                commit_seq: 1,
                ingest_ts: 100,
                props: Some(props(2)),
            },
            GraphOp::RelationVersion {
                id: 0,
                src: 0,
                dst: 1,
                rel_type: t.0,
                vt_from: 100,
                vt_to: None,
                commit_seq: 1,
                ingest_ts: 100,
                props: Some(props(3)),
            },
        ];
        for op in &ops {
            crate::graph::apply_op(&mut inner, op, 64, 4).unwrap();
        }

        let snap = GraphSnapshot::capture(&inner);
        let bytes = snap.encode();
        let decoded = GraphSnapshot::decode(&bytes).unwrap();
        assert_eq!(decoded.commit_seq, 1);
        assert_eq!(decoded.entities.len(), 2);
        assert_eq!(decoded.relations.len(), 1);

        let rebuilt = decoded.into_inner(4);
        assert_eq!(rebuilt.entities.len(), 2);
        assert_eq!(rebuilt.relations.len(), 1);
        let rec = rebuilt.entities.get(&EntityId(0)).unwrap();
        assert_eq!(
            rec.chain.as_of(100, None).unwrap().props["v"],
            PropValue::Int(1)
        );

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("snap.bin");
        snap.save(&path).unwrap();
        let loaded = GraphSnapshot::load(&path).unwrap().unwrap();
        assert_eq!(loaded.entities.len(), 2);
    }

    #[test]
    fn checksum_mismatch_is_rejected() {
        let snap = GraphSnapshot::default();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("snap.bin");
        snap.save(&path).unwrap();
        let mut bytes = std::fs::read(&path).unwrap();
        let n = bytes.len();
        bytes[n - 1] ^= 0xff;
        std::fs::write(&path, &bytes).unwrap();
        assert!(GraphSnapshot::load(&path).is_err());
    }

    #[test]
    fn missing_snapshot_is_not_an_error() {
        let dir = tempfile::tempdir().unwrap();
        assert!(GraphSnapshot::load(&dir.path().join("nope.bin"))
            .unwrap()
            .is_none());
    }

    #[test]
    fn into_inner_rebuilds_adjacency_index_without_duplicate_types() {
        let mut inner = GraphInner::new();
        let kind = inner.intern_kind("container").0;
        let calls = inner.intern_rel("calls").0;
        let replies = inner.intern_rel("replies").0;
        let owns = inner.intern_rel("owns").0;
        for (key, id) in [("a", 0u64), ("b", 1), ("c", 2)] {
            let op = GraphOp::EntityVersion {
                id,
                kind,
                key: key.to_string(),
                vt_from: 100,
                vt_to: None,
                commit_seq: 1,
                ingest_ts: 100,
                props: Some(props(id as i64)),
            };
            crate::graph::apply_op(&mut inner, &op, 64, 4).unwrap();
        }
        // Two relations share `(a, calls)`; a self-loop adds `(c, calls)` to
        // both directions. Rebuild must index each node/type pair once.
        let relations = [
            (0u64, 0u64, 1u64, calls),
            (1, 0, 1, calls),
            (2, 1, 0, replies),
            (3, 2, 2, calls),
            (4, 0, 2, owns),
        ];
        for (id, src, dst, rel_type) in relations {
            let op = GraphOp::RelationVersion {
                id,
                src,
                dst,
                rel_type,
                vt_from: 100,
                vt_to: None,
                commit_seq: 1,
                ingest_ts: 100,
                props: Some(props(id as i64)),
            };
            crate::graph::apply_op(&mut inner, &op, 64, 4).unwrap();
        }

        let bytes = GraphSnapshot::capture(&inner).encode();
        let rebuilt = GraphSnapshot::decode(&bytes).unwrap().into_inner(4);

        assert_eq!(
            rebuilt.out_adj_by_node.get(&0),
            Some(&vec![calls, owns]),
            "a has outgoing calls (two relations) and owns"
        );
        assert_eq!(
            rebuilt.in_adj_by_node.get(&0),
            Some(&vec![replies]),
            "a only receives b's replies"
        );
        assert_eq!(rebuilt.out_adj_by_node.get(&1), Some(&vec![replies]));
        assert_eq!(rebuilt.in_adj_by_node.get(&1), Some(&vec![calls]));
        assert_eq!(rebuilt.out_adj_by_node.get(&2), Some(&vec![calls]));
        assert_eq!(
            rebuilt.in_adj_by_node.get(&2),
            Some(&vec![calls, owns]),
            "c receives its self-loop and a's owns"
        );
        for types in rebuilt
            .out_adj_by_node
            .values()
            .chain(rebuilt.in_adj_by_node.values())
        {
            assert!(
                types.windows(2).all(|w| w[0] < w[1]),
                "rebuilt type lists must stay sorted and duplicate-free: {types:?}"
            );
        }
        assert_eq!(rebuilt.out_adj.get(&(0, calls)).unwrap().len(), 2);
        assert_eq!(rebuilt.in_adj.get(&(2, calls)).unwrap().len(), 1);

        use crate::graph::store::{Direction, GraphStore};
        use crate::model::EntityId;
        let store = GraphStore::from_inner(rebuilt, 4, 64, None);
        assert_eq!(
            store.adjacency(EntityId(0), Direction::Out, None),
            vec![
                (RelationId(0), calls),
                (RelationId(1), calls),
                (RelationId(4), owns)
            ]
        );
        assert_eq!(
            store.adjacency(EntityId(2), Direction::In, None),
            vec![(RelationId(3), calls), (RelationId(4), owns)]
        );
        assert_eq!(
            store.adjacency(EntityId(1), Direction::Both, None),
            vec![
                (RelationId(0), calls),
                (RelationId(1), calls),
                (RelationId(2), replies)
            ]
        );
    }
}
