//! In-memory temporal graph: version chains, adjacency and the commit path.
//!
//! # Two structural maps, one write path
//!
//! The store keeps a dense id to record map for vertices and edges, plus a
//! directed adjacency map keyed by (vertex, relation type). Everything else is
//! derived from the version chains. Adjacency answers "which edges touch this
//! vertex", and the chain answers "did that edge exist at time t" - the two
//! questions stay separate on purpose, because merging them would force every
//! temporal read through the adjacency index.
//!
//! # Commits
//!
//! A batch of [`GraphOp`] values is the *only* way state changes. The same
//! `apply_op` function is used by live ingest and by write-ahead-log replay, so
//! recovery cannot drift from the live path.
//!
//! # Id allocation
//!
//! Ids are never reused. The store hands out ids from an in-memory counter and
//! persists a high-water mark in blocks (see [`IdHighWater`]), so a crash can
//! only *burn* ids, never recycle them. Reusing an id would resurrect deleted
//! topology under a fresh identity, which is exactly the class of bug that
//! makes incident forensics unreliable.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use crate::error::{NcError, NcResult};
use crate::graph::chain::VersionChain;
use crate::model::{
    now_micros, EntityId, EntityRef, Interner, KindId, PropValue, Props, RelTypeId, RelationId,
    Tick,
};

/// How many ids are reserved from the high-water authority at a time.
pub const ID_RESERVE_BLOCK: u64 = 4096;

/// Which id sequence a reservation applies to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdKind {
    /// Vertex ids.
    Entity,
    /// Edge ids.
    Relation,
    /// Metric series ids.
    Series,
}

impl IdKind {
    /// Stable name used in the sqlite catalog.
    pub fn as_str(self) -> &'static str {
        match self {
            IdKind::Entity => "entities",
            IdKind::Relation => "relations",
            IdKind::Series => "series",
        }
    }
}

/// Authority that persists an id high-water mark out of band (sqlite in the
/// server, an in-memory stub in unit tests).
pub trait IdHighWater: Send + Sync {
    /// Called with the first id that must never be handed out again.
    fn reserve(&self, kind: IdKind, high_water: u64) -> NcResult<()>;
}

/// No-op reservation used by tests and by purely in-memory instances.
#[derive(Debug, Default)]
pub struct NoHighWater;

impl IdHighWater for NoHighWater {
    fn reserve(&self, _kind: IdKind, _high_water: u64) -> NcResult<()> {
        Ok(())
    }
}

fn alloc_range(
    next: &mut u64,
    ceiling: &mut u64,
    kind: IdKind,
    n: u64,
    authority: Option<&Arc<dyn IdHighWater>>,
) -> NcResult<u64> {
    while (*next).saturating_add(n) > *ceiling {
        let proposed = (*ceiling).saturating_add(ID_RESERVE_BLOCK.max(n));
        if let Some(a) = authority {
            a.reserve(kind, proposed)?;
        }
        // Commit the new ceiling only after the reservation is durable.
        *ceiling = proposed;
    }
    let start = *next;
    *next = (*next).saturating_add(n);
    Ok(start)
}

/// One mutation, in the exact form it is written to the write-ahead log.
///
/// Ids are always resolved before the op is created: replay must not perform
/// any lookup that could depend on state the log has not replayed yet.
#[derive(Debug, Clone, PartialEq)]
pub enum GraphOp {
    /// Append a version to a vertex chain.
    EntityVersion {
        /// Vertex id.
        id: u64,
        /// Interned kind.
        kind: u32,
        /// Business key.
        key: String,
        /// Valid-time start.
        vt_from: Tick,
        /// Explicit valid-time end.
        vt_to: Option<Tick>,
        /// Transaction sequence.
        commit_seq: u64,
        /// Wall clock of the commit.
        ingest_ts: Tick,
        /// Full property map, or None for a disappearance marker.
        props: Option<Props>,
    },
    /// Append a version to an edge chain.
    RelationVersion {
        /// Edge id.
        id: u64,
        /// Source vertex id.
        src: u64,
        /// Destination vertex id.
        dst: u64,
        /// Interned relation type.
        rel_type: u32,
        /// Valid-time start.
        vt_from: Tick,
        /// Explicit valid-time end.
        vt_to: Option<Tick>,
        /// Transaction sequence.
        commit_seq: u64,
        /// Wall clock of the commit.
        ingest_ts: Tick,
        /// Full property map, or None for a disappearance marker.
        props: Option<Props>,
    },
}

impl GraphOp {
    /// Transaction sequence carried by the op.
    pub fn commit_seq(&self) -> u64 {
        match self {
            GraphOp::EntityVersion { commit_seq, .. } => *commit_seq,
            GraphOp::RelationVersion { commit_seq, .. } => *commit_seq,
        }
    }
}

/// A vertex record: identity plus its version chain.
#[derive(Debug, Clone)]
pub struct EntityRecord {
    /// Interned kind.
    pub kind: KindId,
    /// Business key.
    pub key: String,
    /// Version chain.
    pub chain: VersionChain,
}

/// An edge record: endpoints plus its version chain.
#[derive(Debug, Clone)]
pub struct RelationRecord {
    /// Source vertex.
    pub src: EntityId,
    /// Destination vertex.
    pub dst: EntityId,
    /// Interned relation type.
    pub rel_type: RelTypeId,
    /// Version chain.
    pub chain: VersionChain,
}

/// Kinds of change surfaced by the change feed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    /// A vertex version was written.
    Entity,
    /// An edge version was written.
    Relation,
}

/// One entry of the incremental change feed.
#[derive(Debug, Clone)]
pub struct ChangeEvent {
    /// Commit sequence.
    pub commit_seq: u64,
    /// Wall clock.
    pub ingest_ts: Tick,
    /// Vertex or edge.
    pub kind: ChangeKind,
    /// Dense id.
    pub id: u64,
    /// Valid-time start of the new version.
    pub vt_from: Tick,
    /// True when the version is a disappearance marker.
    pub absent: bool,
}

/// Everything the store keeps under one writer lock.
#[derive(Debug, Default)]
pub struct GraphInner {
    /// Interner for kinds and relation types.
    pub interner: Interner,
    /// Vertices.
    pub entities: HashMap<EntityId, EntityRecord>,
    /// Edges.
    pub relations: HashMap<RelationId, RelationRecord>,
    /// (kind, key) to id.
    pub entity_lookup: HashMap<(u32, String), EntityId>,
    /// (src, dst, type) to id.
    pub relation_lookup: HashMap<(u64, u64, u32), RelationId>,
    /// out-adjacency grouped by relation type.
    pub out_adj: HashMap<(u64, u32), Vec<RelationId>>,
    /// in-adjacency grouped by relation type.
    pub in_adj: HashMap<(u64, u32), Vec<RelationId>>,
    /// Next vertex id.
    pub next_entity: u64,
    /// Reserved ceiling for vertex ids.
    pub entity_ceiling: u64,
    /// Next edge id.
    pub next_relation: u64,
    /// Reserved ceiling for edge ids.
    pub relation_ceiling: u64,
    /// Last committed transaction sequence.
    pub commit_seq: u64,
    /// Bounded ring of recent changes.
    pub changes: VecDeque<ChangeEvent>,
    /// Number of versions across all chains.
    pub total_versions: u64,
    /// Number of anchor versions.
    pub total_anchors: u64,
}

impl GraphInner {
    /// Creates an empty graph.
    pub fn new() -> Self {
        GraphInner::default()
    }

    /// Interns a kind name.
    pub fn intern_kind(&mut self, name: &str) -> KindId {
        KindId(self.interner.intern(name))
    }

    /// Interns a relation type name.
    pub fn intern_rel(&mut self, name: &str) -> RelTypeId {
        RelTypeId(self.interner.intern(name))
    }

    /// Resolves an interned name.
    pub fn name_of(&self, id: u32) -> &str {
        self.interner.resolve(id).unwrap_or("")
    }

    /// Looks up a vertex by its external identity.
    pub fn find_entity(&self, kind: u32, key: &str) -> Option<EntityId> {
        self.entity_lookup.get(&(kind, key.to_string())).copied()
    }

    /// Looks up an edge by its endpoints and type.
    pub fn find_relation(&self, src: u64, dst: u64, rel_type: u32) -> Option<RelationId> {
        self.relation_lookup.get(&(src, dst, rel_type)).copied()
    }

    /// Restores an interned kind/relation-type symbol at its exact numeric id.
    ///
    /// Used while replaying the WAL and validating snapshots. An existing id
    /// must map to the same name; a new id must be the next dense id, otherwise
    /// subsequent lookups could disagree with the process that wrote the data.
    pub fn restore_symbol(&mut self, id: u32, name: &str) -> NcResult<()> {
        if let Some(existing) = self.interner.resolve(id) {
            if existing == name {
                return Ok(());
            }
            return Err(NcError::Unavailable(format!(
                "symbol id {id} conflicts during recovery: existing {existing:?}, recovered {name:?}"
            )));
        }
        if id as usize != self.interner.len() {
            return Err(NcError::Unavailable(format!(
                "symbol id {id} ({name:?}) is out of order; next expected id is {}",
                self.interner.len()
            )));
        }
        let assigned = self.interner.intern(name);
        if assigned != id {
            return Err(NcError::Unavailable(format!(
                "symbol name {name:?} was already interned at id {assigned}, expected id {id}"
            )));
        }
        Ok(())
    }

    /// Validates that every recovered entity kind and relation type resolves to
    /// a known symbol. Recovery must not serve empty kind/type labels.
    pub fn validate_symbols(&self) -> NcResult<()> {
        for (id, rec) in &self.entities {
            if self.interner.resolve(rec.kind.0).is_none() {
                return Err(NcError::Unavailable(format!(
                    "recovered entity {} references unresolved kind symbol {}",
                    id.0, rec.kind.0
                )));
            }
        }
        for (id, rec) in &self.relations {
            if self.interner.resolve(rec.rel_type.0).is_none() {
                return Err(NcError::Unavailable(format!(
                    "recovered relation {} references unresolved type symbol {}",
                    id.0, rec.rel_type.0
                )));
            }
        }
        Ok(())
    }

    /// Derives the next id counters from recovered entities/relations and resets
    /// both reservation ceilings to match.
    ///
    /// Snapshot counters are preserved (they may include burned id gaps), and
    /// ids observed in WAL replay are folded in via `max(id + 1)`.
    pub fn reconcile_id_counters(&mut self) {
        let max_entity = self
            .entities
            .keys()
            .map(|id| id.0.saturating_add(1))
            .max()
            .unwrap_or(1);
        let max_relation = self
            .relations
            .keys()
            .map(|id| id.0.saturating_add(1))
            .max()
            .unwrap_or(1);
        self.next_entity = self.next_entity.max(max_entity).max(1);
        self.next_relation = self.next_relation.max(max_relation).max(1);
        self.entity_ceiling = self.next_entity;
        self.relation_ceiling = self.next_relation;
    }
}

/// Applies one mutation to the in-memory graph.
///
/// This is the single write path: live ingest builds [`GraphOp`] values and
/// applies them here, and WAL replay feeds the very same ops back in. A bug in
/// this function therefore shows up twice, not once.
pub fn apply_op(
    inner: &mut GraphInner,
    op: &GraphOp,
    ring_cap: usize,
    stride: u32,
) -> NcResult<()> {
    match op {
        GraphOp::EntityVersion {
            id,
            kind,
            key,
            vt_from,
            vt_to,
            commit_seq,
            ingest_ts,
            props,
        } => {
            let id = EntityId(*id);
            inner.next_entity = inner.next_entity.max(id.0.saturating_add(1));
            let existed = inner.entities.contains_key(&id);
            if !existed {
                inner.entity_lookup.insert((*kind, key.clone()), id);
                inner.entities.insert(
                    id,
                    EntityRecord {
                        kind: KindId(*kind),
                        key: key.clone(),
                        chain: VersionChain::new(stride),
                    },
                );
            }
            let rec = inner
                .entities
                .get_mut(&id)
                .ok_or_else(|| NcError::Unavailable("entity vanished during commit".into()))?;
            rec.chain
                .insert(*vt_from, *vt_to, *commit_seq, *ingest_ts, props.clone())?;
            inner.total_versions += 1;
            inner.commit_seq = inner.commit_seq.max(*commit_seq);
            push_change(
                inner,
                ChangeEvent {
                    commit_seq: *commit_seq,
                    ingest_ts: *ingest_ts,
                    kind: ChangeKind::Entity,
                    id: id.0,
                    vt_from: *vt_from,
                    absent: props.is_none(),
                },
                ring_cap,
            );
            Ok(())
        }
        GraphOp::RelationVersion {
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
            let id = RelationId(*id);
            inner.next_relation = inner.next_relation.max(id.0.saturating_add(1));
            if !inner.entities.contains_key(&EntityId(*src)) {
                return Err(NcError::Unavailable(format!(
                    "relation {} references unknown source {}",
                    id, src
                )));
            }
            if !inner.entities.contains_key(&EntityId(*dst)) {
                return Err(NcError::Unavailable(format!(
                    "relation {} references unknown destination {}",
                    id, dst
                )));
            }
            let existed = inner.relations.contains_key(&id);
            if !existed {
                inner.relation_lookup.insert((*src, *dst, *rel_type), id);
                inner.relations.insert(
                    id,
                    RelationRecord {
                        src: EntityId(*src),
                        dst: EntityId(*dst),
                        rel_type: RelTypeId(*rel_type),
                        chain: VersionChain::new(stride),
                    },
                );
                inner.out_adj.entry((*src, *rel_type)).or_default().push(id);
                inner.in_adj.entry((*dst, *rel_type)).or_default().push(id);
            }
            let rec = inner
                .relations
                .get_mut(&id)
                .ok_or_else(|| NcError::Unavailable("relation vanished during commit".into()))?;
            rec.chain
                .insert(*vt_from, *vt_to, *commit_seq, *ingest_ts, props.clone())?;
            inner.total_versions += 1;
            inner.commit_seq = inner.commit_seq.max(*commit_seq);
            push_change(
                inner,
                ChangeEvent {
                    commit_seq: *commit_seq,
                    ingest_ts: *ingest_ts,
                    kind: ChangeKind::Relation,
                    id: id.0,
                    vt_from: *vt_from,
                    absent: props.is_none(),
                },
                ring_cap,
            );
            Ok(())
        }
    }
}

fn push_change(inner: &mut GraphInner, ev: ChangeEvent, ring_cap: usize) {
    if ring_cap == 0 {
        return;
    }
    inner.changes.push_back(ev);
    while inner.changes.len() > ring_cap {
        inner.changes.pop_front();
    }
}

/// Every relation touching a vertex, in either direction.
fn incident_relations(g: &GraphInner, node: u64) -> Vec<(u64, u32)> {
    let mut out = Vec::new();
    for (k, v) in g.out_adj.iter() {
        if k.0 == node {
            out.extend(v.iter().map(|r| (r.0, k.1)));
        }
    }
    for (k, v) in g.in_adj.iter() {
        if k.0 == node {
            out.extend(v.iter().map(|r| (r.0, k.1)));
        }
    }
    out
}

/// Direction of an adjacency walk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// Outgoing edges only.
    Out,
    /// Incoming edges only.
    In,
    /// Either direction.
    Both,
}

/// A vertex as seen at one instant.
#[derive(Debug, Clone)]
pub struct EntitySnapshot {
    /// Dense id.
    pub id: EntityId,
    /// Kind name.
    pub kind: String,
    /// Business key.
    pub key: String,
    /// Interval start.
    pub vt_from: Tick,
    /// Interval end (open when None).
    pub vt_to: Option<Tick>,
    /// Commit sequence that produced this version.
    pub commit_seq: u64,
    /// Property map.
    pub props: Props,
}

/// An edge as seen at one instant.
#[derive(Debug, Clone)]
pub struct RelationSnapshot {
    /// Dense id.
    pub id: RelationId,
    /// Source vertex.
    pub src: EntityId,
    /// Destination vertex.
    pub dst: EntityId,
    /// Relation type name.
    pub rel_type: String,
    /// Interval start.
    pub vt_from: Tick,
    /// Interval end (open when None).
    pub vt_to: Option<Tick>,
    /// Commit sequence that produced this version.
    pub commit_seq: u64,
    /// Property map.
    pub props: Props,
}

/// A batch vertex mutation as supplied by a client.
#[derive(Debug, Clone)]
pub struct EntityEvent {
    /// External identity.
    pub entity: EntityRef,
    /// Valid-time start.
    pub vt_from: Tick,
    /// Explicit valid-time end.
    pub vt_to: Option<Tick>,
    /// Property map, or None to record a disappearance.
    pub props: Option<Props>,
    /// Wall clock of the observation.
    pub ingest_ts: Tick,
}

/// A batch edge mutation as supplied by a client.
#[derive(Debug, Clone)]
pub struct RelationEvent {
    /// Source vertex identity.
    pub src: EntityRef,
    /// Destination vertex identity.
    pub dst: EntityRef,
    /// Relation type.
    pub rel_type: String,
    /// Valid-time start.
    pub vt_from: Tick,
    /// Explicit valid-time end.
    pub vt_to: Option<Tick>,
    /// Property map, or None to record a disappearance.
    pub props: Option<Props>,
    /// Wall clock of the observation.
    pub ingest_ts: Tick,
    /// Create missing endpoints implicitly at vt_from.
    pub auto_create_entities: bool,
}

/// Result of a commit.
#[derive(Debug, Clone, Default)]
pub struct CommitResult {
    /// Transaction sequence assigned to the batch.
    pub commit_seq: u64,
    /// Vertices created by this batch.
    pub new_entities: u64,
    /// Edges created by this batch.
    pub new_relations: u64,
    /// Vertex versions written.
    pub entity_ops: u64,
    /// Edge versions written.
    pub relation_ops: u64,
    /// Ids of the vertices touched, in input order.
    pub entity_ids: Vec<u64>,
    /// Ids of the edges touched, in input order.
    pub relation_ids: Vec<u64>,
}

/// Append-only commit log sink (the write-ahead log).
pub trait CommitLog: Send + Sync {
    /// Persists a committed batch. Called while the writer lock is held so the
    /// log order matches the commit order exactly.
    fn append(&self, ops: &[GraphOp]) -> NcResult<()>;

    /// Persists a committed batch together with the graph symbol table.
    ///
    /// Recovery needs the kind/relation-type names to rebuild the interner; logs
    /// that do not store symbols may keep the default implementation.
    fn append_with_symbols(&self, ops: &[GraphOp], _symbols: &[(u32, String)]) -> NcResult<()> {
        self.append(ops)
    }
}

/// The temporal graph store.
///
/// Reads take a shared lock, writes take an exclusive one. A batch is applied
/// under a single lock acquisition, which is what keeps a 30 s ingest sweep
/// from interleaving with a concurrent AS OF query and returning a graph that
/// never existed.
pub struct GraphStore {
    inner: parking_lot::RwLock<GraphInner>,
    high_water: Option<Arc<dyn IdHighWater>>,
    log: parking_lot::RwLock<Option<Arc<dyn CommitLog>>>,
    ring_cap: usize,
    anchor_stride: u32,
}

impl GraphStore {
    /// Creates an empty store.
    pub fn new(anchor_stride: u32, ring_cap: usize) -> Self {
        GraphStore {
            inner: parking_lot::RwLock::new(GraphInner::new()),
            high_water: None,
            log: parking_lot::RwLock::new(None),
            ring_cap,
            anchor_stride: anchor_stride.max(1),
        }
    }

    /// Creates a store around an already-populated graph (recovery path).
    pub fn from_inner(
        inner: GraphInner,
        anchor_stride: u32,
        ring_cap: usize,
        high_water: Option<Arc<dyn IdHighWater>>,
    ) -> Self {
        GraphStore {
            inner: parking_lot::RwLock::new(inner),
            high_water,
            log: parking_lot::RwLock::new(None),
            ring_cap,
            anchor_stride: anchor_stride.max(1),
        }
    }

    /// Installs the commit log. Called once during startup, before serving.
    pub fn attach_log(&self, log: Arc<dyn CommitLog>) {
        *self.log.write() = Some(log);
    }

    /// Detaches the commit log (used when the WAL is being truncated).
    pub fn detach_log(&self) -> Option<Arc<dyn CommitLog>> {
        self.log.write().take()
    }

    /// Anchor stride in effect.
    pub fn anchor_stride(&self) -> u32 {
        self.anchor_stride
    }

    /// Runs a closure under the read lock.
    pub fn read<R>(&self, f: impl FnOnce(&GraphInner) -> R) -> R {
        f(&self.inner.read())
    }

    /// Runs a closure under the write lock.
    pub fn write<R>(&self, f: impl FnOnce(&mut GraphInner) -> R) -> R {
        f(&mut self.inner.write())
    }

    /// Resolves an external identity to a dense id.
    pub fn entity_id(&self, r: &EntityRef) -> Option<EntityId> {
        let g = self.inner.read();
        let kind = g
            .interner
            .iter()
            .find(|(_, n)| *n == r.kind.as_str())
            .map(|(i, _)| i);
        match kind {
            Some(k) => g.find_entity(k, &r.key),
            None => None,
        }
    }

    /// Resolves an edge identity to a dense id.
    pub fn relation_id(&self, src: EntityId, dst: EntityId, rel_type: &str) -> Option<RelationId> {
        let g = self.inner.read();
        let t = g
            .interner
            .iter()
            .find(|(_, n)| *n == rel_type)
            .map(|(i, _)| i)?;
        g.find_relation(src.0, dst.0, t)
    }

    /// Resolves many external identities under one read lock.
    ///
    /// Ingest resolves thousands of endpoints per batch; taking the lock once
    /// and building a name index turns that from O(n) lock acquisitions into
    /// one.
    pub fn resolve_entities(&self, refs: &[EntityRef]) -> Vec<Option<EntityId>> {
        let g = self.inner.read();
        let names: HashMap<&str, u32> = g.interner.iter().map(|(i, n)| (n, i)).collect();
        refs.iter()
            .map(|r| {
                names
                    .get(r.kind.as_str())
                    .and_then(|k| g.find_entity(*k, &r.key))
            })
            .collect()
    }

    /// Resolves many (src, dst, type) triples under one read lock.
    pub fn resolve_relations(
        &self,
        refs: &[(EntityRef, EntityRef, String)],
    ) -> Vec<Option<RelationId>> {
        let g = self.inner.read();
        let names: HashMap<&str, u32> = g.interner.iter().map(|(i, n)| (n, i)).collect();
        refs.iter()
            .map(|(src, dst, ty)| {
                let sk = names.get(src.kind.as_str())?;
                let sid = g.find_entity(*sk, &src.key)?;
                let dk = names.get(dst.kind.as_str())?;
                let did = g.find_entity(*dk, &dst.key)?;
                let t = names.get(ty.as_str())?;
                g.find_relation(sid.0, did.0, *t)
            })
            .collect()
    }

    /// Resolves a vertex as it existed at valid time vt.
    pub fn entity_at(&self, id: EntityId, vt: Tick, tx: Option<u64>) -> Option<EntitySnapshot> {
        let g = self.inner.read();
        let rec = g.entities.get(&id)?;
        let view = rec.chain.as_of(vt, tx)?;
        if !view.present {
            return None;
        }
        Some(EntitySnapshot {
            id,
            kind: g.name_of(rec.kind.0).to_string(),
            key: rec.key.clone(),
            vt_from: view.vt_from,
            vt_to: view.vt_to,
            commit_seq: view.commit_seq,
            props: view.props,
        })
    }

    /// Resolves an edge as it existed at valid time vt.
    pub fn relation_at(
        &self,
        id: RelationId,
        vt: Tick,
        tx: Option<u64>,
    ) -> Option<RelationSnapshot> {
        let g = self.inner.read();
        let rec = g.relations.get(&id)?;
        let view = rec.chain.as_of(vt, tx)?;
        if !view.present {
            return None;
        }
        Some(RelationSnapshot {
            id,
            src: rec.src,
            dst: rec.dst,
            rel_type: g.name_of(rec.rel_type.0).to_string(),
            vt_from: view.vt_from,
            vt_to: view.vt_to,
            commit_seq: view.commit_seq,
            props: view.props,
        })
    }

    /// Adjacency lookup, filtered by relation type when one is supplied.
    pub fn adjacency(
        &self,
        id: EntityId,
        dir: Direction,
        rel_types: Option<&[u32]>,
    ) -> Vec<(RelationId, u32)> {
        let g = self.inner.read();
        let mut out = Vec::new();
        for (k, v) in g.out_adj.iter() {
            if k.0 != id.0 {
                continue;
            }
            if let Some(types) = rel_types {
                if !types.contains(&k.1) {
                    continue;
                }
            }
            if matches!(dir, Direction::Out | Direction::Both) {
                out.extend(v.iter().map(|r| (*r, k.1)));
            }
        }
        for (k, v) in g.in_adj.iter() {
            if k.0 != id.0 {
                continue;
            }
            if let Some(types) = rel_types {
                if !types.contains(&k.1) {
                    continue;
                }
            }
            if matches!(dir, Direction::In | Direction::Both) {
                out.extend(v.iter().map(|r| (*r, k.1)));
            }
        }
        out
    }

    /// Interns relation type names into ids for adjacency filtering.
    pub fn rel_type_ids(&self, names: &[String]) -> Vec<u32> {
        let g = self.inner.read();
        names
            .iter()
            .filter_map(|n| {
                g.interner
                    .iter()
                    .find(|(_, s)| *s == n.as_str())
                    .map(|(i, _)| i)
            })
            .collect()
    }

    /// Current stats snapshot.
    pub fn stats(&self) -> GraphStats {
        let g = self.inner.read();
        GraphStats {
            entities: g.entities.len(),
            relations: g.relations.len(),
            versions: g.total_versions,
            anchors: g
                .entities
                .values()
                .map(|e| e.chain.anchor_count())
                .sum::<usize>() as u64
                + g.relations
                    .values()
                    .map(|r| r.chain.anchor_count())
                    .sum::<usize>() as u64,
            commit_seq: g.commit_seq,
            interned_symbols: g.interner.len(),
            adjacency_entries: g.out_adj.values().map(|v| v.len()).sum(),
        }
    }

    /// Commits a batch of vertex and edge events atomically.
    ///
    /// Id resolution happens in one pass over the batch so that an edge whose
    /// endpoint is also declared by the same batch binds to the *same* dense
    /// id, rather than allocating a second vertex record that would later
    /// shadow the first.
    pub fn commit(
        &self,
        entities: &[EntityEvent],
        relations: &[RelationEvent],
    ) -> NcResult<CommitResult> {
        if entities.is_empty() && relations.is_empty() {
            return Err(NcError::Invalid("empty batch".into()));
        }
        let mut g = self.inner.write();
        let commit_seq = g.commit_seq + 1;
        let mut result = CommitResult {
            commit_seq,
            ..Default::default()
        };
        let mut ops: Vec<GraphOp> = Vec::with_capacity(entities.len() + relations.len() * 2 + 8);
        let mut resolved: HashMap<(String, String), EntityId> = HashMap::new();

        for ev in entities {
            let key = (ev.entity.kind.clone(), ev.entity.key.clone());
            let kind = g.intern_kind(&ev.entity.kind).0;
            let id = match resolved.get(&key) {
                Some(id) => *id,
                None => {
                    let existing = g.find_entity(kind, &ev.entity.key);
                    let id = match existing {
                        Some(id) => id,
                        None => {
                            let gi: &mut GraphInner = &mut g;
                            let start = alloc_range(
                                &mut gi.next_entity,
                                &mut gi.entity_ceiling,
                                IdKind::Entity,
                                1,
                                self.high_water.as_ref(),
                            )?;
                            result.new_entities += 1;
                            EntityId(start)
                        }
                    };
                    resolved.insert(key, id);
                    id
                }
            };
            result.entity_ids.push(id.0);
            ops.push(GraphOp::EntityVersion {
                id: id.0,
                kind,
                key: ev.entity.key.clone(),
                vt_from: ev.vt_from,
                vt_to: ev.vt_to,
                commit_seq,
                ingest_ts: ev.ingest_ts,
                props: ev.props.clone(),
            });
        }

        // Removing a vertex removes its edges. In an infrastructure topology an
        // edge is a *channel between two live things*: a container that stops
        // cannot keep receiving traffic, so leaving its edges open would make
        // AS OF answer a graph that never existed. The cascade is bounded by the
        // vertex degree and is written into the same commit, so replay and live
        // ingest agree without a second code path.
        let mut cascades: Vec<(u64, u64, u64, u32, Tick, Tick)> = Vec::new();
        for ev in entities {
            if ev.props.is_some() {
                continue;
            }
            let key = (ev.entity.kind.clone(), ev.entity.key.clone());
            let Some(id) = resolved.get(&key).copied() else {
                continue;
            };
            for (rel_id, rel_type) in incident_relations(&g, id.0) {
                let Some(rec) = g.relations.get(&RelationId(rel_id)) else {
                    continue;
                };
                if rec.chain.as_of(ev.vt_from, None).is_some() {
                    cascades.push((
                        rel_id,
                        rec.src.0,
                        rec.dst.0,
                        rel_type,
                        ev.vt_from,
                        ev.ingest_ts,
                    ));
                }
            }
        }
        let cascades = cascades;

        for ev in relations {
            let src = self.resolve_endpoint(
                &mut g,
                &ev.src,
                ev,
                commit_seq,
                &mut resolved,
                &mut ops,
                &mut result,
            )?;
            let dst = self.resolve_endpoint(
                &mut g,
                &ev.dst,
                ev,
                commit_seq,
                &mut resolved,
                &mut ops,
                &mut result,
            )?;
            let rel_type = g.intern_rel(&ev.rel_type).0;
            let id = match g.find_relation(src.0, dst.0, rel_type) {
                Some(id) => id,
                None => {
                    let gi: &mut GraphInner = &mut g;
                    let start = alloc_range(
                        &mut gi.next_relation,
                        &mut gi.relation_ceiling,
                        IdKind::Relation,
                        1,
                        self.high_water.as_ref(),
                    )?;
                    result.new_relations += 1;
                    RelationId(start)
                }
            };
            result.relation_ids.push(id.0);
            ops.push(GraphOp::RelationVersion {
                id: id.0,
                src: src.0,
                dst: dst.0,
                rel_type,
                vt_from: ev.vt_from,
                vt_to: ev.vt_to,
                commit_seq,
                ingest_ts: ev.ingest_ts,
                props: ev.props.clone(),
            });
        }

        let explicit: HashSet<u64> = result.relation_ids.iter().copied().collect();
        for (rel_id, src, dst, rel_type, vt_from, ingest_ts) in cascades {
            if explicit.contains(&rel_id) {
                continue;
            }
            ops.push(GraphOp::RelationVersion {
                id: rel_id,
                src,
                dst,
                rel_type,
                vt_from,
                vt_to: None,
                commit_seq,
                ingest_ts,
                props: None,
            });
            result.relation_ids.push(rel_id);
        }

        // Apply, then log. Both happen before the caller is acknowledged, so a
        // crash can only lose an unacknowledged batch.
        for op in &ops {
            apply_op(&mut g, op, self.ring_cap, self.anchor_stride)?;
        }
        result.entity_ops = result.entity_ids.len() as u64;
        result.relation_ops = result.relation_ids.len() as u64;

        // Persist the symbol table alongside the batch: WAL-only recovery (and
        // symbols introduced after the last snapshot) cannot reconstruct names
        // from numeric op ids alone.
        let symbols: Vec<(u32, String)> = g
            .interner
            .iter()
            .map(|(id, name)| (id, name.to_string()))
            .collect();
        if let Some(log) = self.log.read().as_ref() {
            log.append_with_symbols(&ops, &symbols)?;
        }
        Ok(result)
    }

    #[allow(clippy::too_many_arguments)]
    fn resolve_endpoint(
        &self,
        g: &mut GraphInner,
        r: &EntityRef,
        ev: &RelationEvent,
        commit_seq: u64,
        resolved: &mut HashMap<(String, String), EntityId>,
        ops: &mut Vec<GraphOp>,
        result: &mut CommitResult,
    ) -> NcResult<EntityId> {
        let key = (r.kind.clone(), r.key.clone());
        if let Some(id) = resolved.get(&key) {
            return Ok(*id);
        }
        let kind = g.intern_kind(&r.kind).0;
        if let Some(id) = g.find_entity(kind, &r.key) {
            resolved.insert(key, id);
            return Ok(id);
        }
        if !ev.auto_create_entities {
            return Err(NcError::NotFound {
                kind: "entity",
                id: r.to_string(),
            });
        }
        let gi: &mut GraphInner = g;
        let start = alloc_range(
            &mut gi.next_entity,
            &mut gi.entity_ceiling,
            IdKind::Entity,
            1,
            self.high_water.as_ref(),
        )?;
        result.new_entities += 1;
        let id = EntityId(start);
        resolved.insert(key, id);
        ops.push(GraphOp::EntityVersion {
            id: start,
            kind,
            key: r.key.clone(),
            vt_from: ev.vt_from,
            vt_to: None,
            commit_seq,
            ingest_ts: ev.ingest_ts,
            props: Some(Props::new()),
        });
        Ok(id)
    }

    /// Changes recorded at or after a commit sequence.
    pub fn changes_since(&self, since: u64, limit: usize) -> Vec<ChangeEvent> {
        let g = self.inner.read();
        g.changes
            .iter()
            .filter(|c| c.commit_seq > since)
            .take(limit)
            .cloned()
            .collect()
    }
}

/// Aggregate graph counters.
#[derive(Debug, Clone, Copy, Default)]
pub struct GraphStats {
    /// Number of vertices ever seen.
    pub entities: usize,
    /// Number of edges ever seen.
    pub relations: usize,
    /// Total versions across all chains.
    pub versions: u64,
    /// Anchor versions (full snapshots).
    pub anchors: u64,
    /// Last commit sequence.
    pub commit_seq: u64,
    /// Interned symbol count.
    pub interned_symbols: usize,
    /// Out-adjacency entries.
    pub adjacency_entries: usize,
}

/// Convenience constructor for a property value from a Rust float.
pub fn metric_prop(v: f64) -> PropValue {
    PropValue::Float(v)
}

/// Convenience constructor for an observation timestamp.
pub fn observed_now() -> Tick {
    now_micros()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restore_symbol_validates_order_names_and_conflicts() {
        let mut inner = GraphInner::new();
        inner.restore_symbol(0, "pod").unwrap();
        inner.restore_symbol(0, "pod").unwrap();
        inner.restore_symbol(1, "service").unwrap();

        assert!(inner.restore_symbol(1, "calls").is_err());
        assert!(inner.restore_symbol(3, "late").is_err());
        assert_eq!(inner.interner.names(), &["pod", "service"]);
    }

    #[test]
    fn reconcile_id_counters_uses_recovered_max_and_resets_ceilings() {
        let mut inner = GraphInner::new();
        let entity = |id: u64, key: &str| GraphOp::EntityVersion {
            id,
            kind: 0,
            key: key.to_string(),
            vt_from: 100,
            vt_to: None,
            commit_seq: 1,
            ingest_ts: 100,
            props: Some(Props::new()),
        };
        apply_op(&mut inner, &entity(5, "a"), 16, 4).unwrap();
        apply_op(&mut inner, &entity(7, "b"), 16, 4).unwrap();
        apply_op(
            &mut inner,
            &GraphOp::RelationVersion {
                id: 9,
                src: 5,
                dst: 7,
                rel_type: 0,
                vt_from: 100,
                vt_to: None,
                commit_seq: 1,
                ingest_ts: 100,
                props: Some(Props::new()),
            },
            16,
            4,
        )
        .unwrap();
        inner.next_entity = 0;
        inner.next_relation = 0;
        inner.entity_ceiling = 1;
        inner.relation_ceiling = 1;

        inner.reconcile_id_counters();

        assert_eq!(inner.next_entity, 8);
        assert_eq!(inner.entity_ceiling, 8);
        assert_eq!(inner.next_relation, 10);
        assert_eq!(inner.relation_ceiling, 10);
    }
}
