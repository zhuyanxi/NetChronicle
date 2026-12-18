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

use std::collections::hash_map::Entry;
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
    /// Zero-based position of this event inside its commit, in apply order.
    pub event_index: u32,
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

/// Position in the incremental change feed.
///
/// An event is identified by `(commit_seq, event_index)`, where `event_index`
/// is its zero-based offset inside the commit in apply order. The synthetic
/// value `u32::MAX` means "after every event of `commit_seq`"; parsing a plain
/// numeric token (`"8"`) produces that boundary, preserving the legacy
/// `since=8` meaning of "commits after 8".
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ChangeCursor {
    /// Commit sequence.
    pub commit_seq: u64,
    /// Event offset inside the commit; `u32::MAX` = after all events of the commit.
    pub event_index: u32,
}

impl ChangeCursor {
    /// Start of the feed: every event after commit 0.
    pub fn start() -> Self {
        Self::after_commit(0)
    }

    /// Position after every event of `commit_seq` (legacy `since` semantics).
    pub fn after_commit(commit_seq: u64) -> Self {
        Self {
            commit_seq,
            event_index: u32::MAX,
        }
    }

    /// Position of one concrete change event.
    pub fn event(commit_seq: u64, event_index: u32) -> Self {
        Self {
            commit_seq,
            event_index,
        }
    }

    /// Earliest cursor that returns the event at `(commit_seq, event_index)`.
    pub fn before_event(commit_seq: u64, event_index: u32) -> Self {
        if event_index > 0 {
            Self::event(commit_seq, event_index - 1)
        } else {
            Self::after_commit(commit_seq.saturating_sub(1))
        }
    }

    /// Parses an opaque token: `<commit_seq>` or `<commit_seq>.<event_index>`.
    pub fn parse(token: &str) -> NcResult<Self> {
        let invalid = || {
            NcError::Invalid(format!(
                "invalid cursor '{token}': expected '<commit_seq>' or '<commit_seq>.<event_index>'"
            ))
        };
        if token.is_empty() {
            return Err(NcError::Invalid(
                "cursor must not be empty; use '0' for the start of the feed".into(),
            ));
        }
        let (commit_part, index_part) = match token.split_once('.') {
            Some((commit, index)) => {
                if index.contains('.') {
                    return Err(invalid());
                }
                (commit, Some(index))
            }
            None => (token, None),
        };
        if commit_part.is_empty() || !commit_part.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(invalid());
        }
        let commit_seq: u64 = commit_part.parse().map_err(|_| invalid())?;
        let event_index = match index_part {
            None => u32::MAX,
            Some(index) => {
                if index.is_empty() || !index.bytes().all(|byte| byte.is_ascii_digit()) {
                    return Err(invalid());
                }
                let value: u64 = index.parse().map_err(|_| invalid())?;
                if value >= u32::MAX as u64 {
                    return Err(invalid());
                }
                value as u32
            }
        };
        Ok(Self {
            commit_seq,
            event_index,
        })
    }

    /// Canonical token for this cursor.
    pub fn token(&self) -> String {
        if self.event_index == u32::MAX {
            self.commit_seq.to_string()
        } else {
            format!("{}.{}", self.commit_seq, self.event_index)
        }
    }
}

/// One page of the incremental change feed.
#[derive(Debug, Clone)]
pub struct ChangePage {
    /// Normalized cursor the page was requested from.
    pub cursor: ChangeCursor,
    /// Cursor to pass to the next request. Equals `cursor` for an empty page.
    /// Normalized to the commit boundary (`"N"`) when the last returned event
    /// was the final event of its commit, otherwise `"N.M"`.
    pub next_cursor: ChangeCursor,
    /// Returned events in apply order.
    pub changes: Vec<ChangeEvent>,
    /// True when more retained events follow this page.
    pub has_more: bool,
    /// True when events after the requested cursor may have been dropped by the
    /// in-memory ring (overflow or restart/reset).
    pub gap: bool,
    /// Earliest cursor that still returns a retained event without a gap; `None`
    /// when the ring is empty.
    pub oldest_cursor: Option<ChangeCursor>,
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
    /// Kind id → key → entity id. Nested so lookups can borrow `&str` without
    /// allocating an owned key on every call.
    pub entity_lookup: HashMap<u32, HashMap<String, EntityId>>,
    /// (src, dst, type) to id.
    pub relation_lookup: HashMap<(u64, u64, u32), RelationId>,
    /// out-adjacency grouped by relation type.
    pub out_adj: HashMap<(u64, u32), Vec<RelationId>>,
    /// in-adjacency grouped by relation type.
    pub in_adj: HashMap<(u64, u32), Vec<RelationId>>,
    /// Node → sorted out-relation types with a non-empty `out_adj` bucket.
    ///
    /// Secondary index derived from `out_adj`: a type is present exactly when
    /// `(node, type)` has a non-empty bucket. It is never serialised; snapshots
    /// rebuild it from the relation records.
    pub out_adj_by_node: HashMap<u64, Vec<u32>>,
    /// Node → sorted in-relation types with a non-empty `in_adj` bucket.
    pub in_adj_by_node: HashMap<u64, Vec<u32>>,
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

    /// Records a newly inserted relation in the adjacency maps and keeps the
    /// node → relation-type secondary index in sync.
    pub(crate) fn add_relation_adjacency(
        &mut self,
        src: u64,
        dst: u64,
        rel_type: u32,
        id: RelationId,
    ) {
        self.out_adj.entry((src, rel_type)).or_default().push(id);
        self.in_adj.entry((dst, rel_type)).or_default().push(id);
        index_adj_type(&mut self.out_adj_by_node, src, rel_type);
        index_adj_type(&mut self.in_adj_by_node, dst, rel_type);
    }

    /// Removes a relation inserted by a rolled-back commit from both adjacency
    /// maps, dropping a secondary-index entry only once its bucket is empty.
    pub(crate) fn remove_relation_adjacency(
        &mut self,
        src: u64,
        dst: u64,
        rel_type: u32,
        id: RelationId,
    ) {
        let out_key = (src, rel_type);
        if let Some(list) = self.out_adj.get_mut(&out_key) {
            list.retain(|r| *r != id);
            if list.is_empty() {
                self.out_adj.remove(&out_key);
                unindex_adj_type(&mut self.out_adj_by_node, src, rel_type);
            }
        }
        let in_key = (dst, rel_type);
        if let Some(list) = self.in_adj.get_mut(&in_key) {
            list.retain(|r| *r != id);
            if list.is_empty() {
                self.in_adj.remove(&in_key);
                unindex_adj_type(&mut self.in_adj_by_node, dst, rel_type);
            }
        }
    }

    /// Looks up a vertex by its external identity.
    pub fn find_entity(&self, kind: u32, key: &str) -> Option<EntityId> {
        self.entity_lookup
            .get(&kind)
            .and_then(|by_key| by_key.get(key))
            .copied()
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
            let existed = inner.entities.contains_key(&id);
            if existed {
                let rec = inner
                    .entities
                    .get_mut(&id)
                    .ok_or_else(|| NcError::Unavailable("entity vanished during commit".into()))?;
                rec.chain
                    .insert(*vt_from, *vt_to, *commit_seq, *ingest_ts, props.clone())?;
            } else {
                // Validate/build the chain before publishing the record/lookup,
                // so a rejected version cannot leave an empty-chain entity.
                let mut chain = VersionChain::new(stride);
                chain.insert(*vt_from, *vt_to, *commit_seq, *ingest_ts, props.clone())?;
                inner
                    .entity_lookup
                    .entry(*kind)
                    .or_default()
                    .insert(key.clone(), id);
                inner.entities.insert(
                    id,
                    EntityRecord {
                        kind: KindId(*kind),
                        key: key.clone(),
                        chain,
                    },
                );
            }
            inner.next_entity = inner.next_entity.max(id.0.saturating_add(1));
            inner.total_versions += 1;
            inner.commit_seq = inner.commit_seq.max(*commit_seq);
            push_op_change(inner, op, ring_cap);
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
            if existed {
                let rec = inner.relations.get_mut(&id).ok_or_else(|| {
                    NcError::Unavailable("relation vanished during commit".into())
                })?;
                rec.chain
                    .insert(*vt_from, *vt_to, *commit_seq, *ingest_ts, props.clone())?;
            } else {
                // Build the chain before adding the relation to lookup/adjacency.
                let mut chain = VersionChain::new(stride);
                chain.insert(*vt_from, *vt_to, *commit_seq, *ingest_ts, props.clone())?;
                inner.relation_lookup.insert((*src, *dst, *rel_type), id);
                inner.relations.insert(
                    id,
                    RelationRecord {
                        src: EntityId(*src),
                        dst: EntityId(*dst),
                        rel_type: RelTypeId(*rel_type),
                        chain,
                    },
                );
                inner.add_relation_adjacency(*src, *dst, *rel_type, id);
            }
            inner.next_relation = inner.next_relation.max(id.0.saturating_add(1));
            inner.total_versions += 1;
            inner.commit_seq = inner.commit_seq.max(*commit_seq);
            push_op_change(inner, op, ring_cap);
            Ok(())
        }
    }
}

fn push_op_change(inner: &mut GraphInner, op: &GraphOp, ring_cap: usize) {
    let event = match op {
        GraphOp::EntityVersion {
            commit_seq,
            ingest_ts,
            id,
            vt_from,
            props,
            ..
        } => ChangeEvent {
            commit_seq: *commit_seq,
            event_index: 0,
            ingest_ts: *ingest_ts,
            kind: ChangeKind::Entity,
            id: *id,
            vt_from: *vt_from,
            absent: props.is_none(),
        },
        GraphOp::RelationVersion {
            commit_seq,
            ingest_ts,
            id,
            vt_from,
            props,
            ..
        } => ChangeEvent {
            commit_seq: *commit_seq,
            event_index: 0,
            ingest_ts: *ingest_ts,
            kind: ChangeKind::Relation,
            id: *id,
            vt_from: *vt_from,
            absent: props.is_none(),
        },
    };
    push_change(inner, event, ring_cap);
}

fn push_change(inner: &mut GraphInner, mut ev: ChangeEvent, ring_cap: usize) {
    if ring_cap == 0 {
        return;
    }
    // Events of one commit are published together; deriving the offset from
    // the previous retained event keeps it stable even when the ring drops
    // older events of the same commit.
    ev.event_index = inner
        .changes
        .back()
        .filter(|last| last.commit_seq == ev.commit_seq)
        .map(|last| last.event_index.saturating_add(1))
        .unwrap_or(0);
    inner.changes.push_back(ev);
    while inner.changes.len() > ring_cap {
        inner.changes.pop_front();
    }
}

/// Adds `rel_type` to a node→relation-type secondary index.
///
/// The per-node type list is kept sorted and duplicate-free; calling this for
/// every relation of the same bucket (snapshot rebuild) therefore never grows
/// duplicate entries.
pub(crate) fn index_adj_type(index: &mut HashMap<u64, Vec<u32>>, node: u64, rel_type: u32) {
    let types = index.entry(node).or_default();
    if let Err(pos) = types.binary_search(&rel_type) {
        types.insert(pos, rel_type);
    }
}

/// Removes `rel_type` from a node→relation-type secondary index after its
/// adjacency bucket became empty, dropping the node entry when no types remain.
pub(crate) fn unindex_adj_type(index: &mut HashMap<u64, Vec<u32>>, node: u64, rel_type: u32) {
    if let Some(types) = index.get_mut(&node) {
        if let Ok(pos) = types.binary_search(&rel_type) {
            types.remove(pos);
        }
        if types.is_empty() {
            index.remove(&node);
        }
    }
}

/// Every relation touching a vertex, in either direction.
///
/// Walks only the node's indexed relation-type buckets. A self-loop stays
/// listed twice (once per direction), matching the previous full-scan output.
fn incident_relations(g: &GraphInner, node: u64) -> Vec<(u64, u32)> {
    let mut out = Vec::new();
    if let Some(types) = g.out_adj_by_node.get(&node) {
        for rel_type in types {
            if let Some(list) = g.out_adj.get(&(node, *rel_type)) {
                out.extend(list.iter().map(|r| (r.0, *rel_type)));
            }
        }
    }
    if let Some(types) = g.in_adj_by_node.get(&node) {
        for rel_type in types {
            if let Some(list) = g.in_adj.get(&(node, *rel_type)) {
                out.extend(list.iter().map(|r| (r.0, *rel_type)));
            }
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

struct CommitBaseline {
    interner: Interner,
    next_entity: u64,
    entity_ceiling: u64,
    next_relation: u64,
    relation_ceiling: u64,
    commit_seq: u64,
    total_versions: u64,
}

impl CommitBaseline {
    fn capture(g: &GraphInner) -> Self {
        CommitBaseline {
            interner: g.interner.clone(),
            next_entity: g.next_entity,
            entity_ceiling: g.entity_ceiling,
            next_relation: g.next_relation,
            relation_ceiling: g.relation_ceiling,
            commit_seq: g.commit_seq,
            total_versions: g.total_versions,
        }
    }

    fn restore(&self, g: &mut GraphInner) {
        g.interner = self.interner.clone();
        g.next_entity = self.next_entity;
        g.entity_ceiling = self.entity_ceiling;
        g.next_relation = self.next_relation;
        g.relation_ceiling = self.relation_ceiling;
        g.commit_seq = self.commit_seq;
        g.total_versions = self.total_versions;
    }
}

struct CommitUndo {
    entities: HashMap<u64, Option<EntityRecord>>,
    relations: HashMap<u64, Option<RelationRecord>>,
    new_entities: HashMap<u64, (u32, String)>,
    new_relations: HashMap<u64, (u64, u64, u32)>,
}

impl CommitUndo {
    fn capture(g: &GraphInner, ops: &[GraphOp]) -> Self {
        let mut undo = CommitUndo {
            entities: HashMap::new(),
            relations: HashMap::new(),
            new_entities: HashMap::new(),
            new_relations: HashMap::new(),
        };
        for op in ops {
            match op {
                GraphOp::EntityVersion { id, kind, key, .. } => {
                    if !undo.entities.contains_key(id) {
                        let old = g.entities.get(&EntityId(*id)).cloned();
                        if old.is_none() {
                            undo.new_entities.insert(*id, (*kind, key.clone()));
                        }
                        undo.entities.insert(*id, old);
                    }
                }
                GraphOp::RelationVersion {
                    id,
                    src,
                    dst,
                    rel_type,
                    ..
                } => {
                    if !undo.relations.contains_key(id) {
                        let old = g.relations.get(&RelationId(*id)).cloned();
                        if old.is_none() {
                            undo.new_relations.insert(*id, (*src, *dst, *rel_type));
                        }
                        undo.relations.insert(*id, old);
                    }
                }
            }
        }
        undo
    }

    fn rollback(&self, g: &mut GraphInner) {
        for (id, old) in &self.entities {
            let eid = EntityId(*id);
            match old {
                Some(rec) => {
                    g.entities.insert(eid, rec.clone());
                }
                None => {
                    g.entities.remove(&eid);
                    if let Some((kind, key)) = self.new_entities.get(id) {
                        let remove = g
                            .entity_lookup
                            .get(kind)
                            .is_some_and(|by_key| by_key.get(key) == Some(&eid));
                        if remove {
                            if let Some(by_key) = g.entity_lookup.get_mut(kind) {
                                by_key.remove(key);
                                if by_key.is_empty() {
                                    g.entity_lookup.remove(kind);
                                }
                            }
                        }
                    }
                }
            }
        }
        for (id, old) in &self.relations {
            let rid = RelationId(*id);
            match old {
                Some(rec) => {
                    g.relations.insert(rid, rec.clone());
                }
                None => {
                    g.relations.remove(&rid);
                    if let Some((src, dst, rel_type)) = self.new_relations.get(id) {
                        let lookup_key = (*src, *dst, *rel_type);
                        if g.relation_lookup.get(&lookup_key) == Some(&rid) {
                            g.relation_lookup.remove(&lookup_key);
                        }
                        g.remove_relation_adjacency(*src, *dst, *rel_type, rid);
                    }
                }
            }
        }
    }
}

struct CommitPlan {
    ops: Vec<GraphOp>,
    result: CommitResult,
}

fn entity_exists(g: &GraphInner, r: &EntityRef) -> bool {
    g.interner
        .id_of(&r.kind)
        .and_then(|id| g.find_entity(id, &r.key))
        .is_some()
}

/// Validates every event before any interner/id/graph state is touched.
///
/// This covers intervals and endpoint resolution (including endpoints
/// auto-created by earlier relations in the same batch). Duplicate identities
/// and self-loops are valid: they append versions to the same dense id, which
/// is also how WAL replay will see them.
fn validate_batch(
    g: &GraphInner,
    entities: &[EntityEvent],
    relations: &[RelationEvent],
) -> NcResult<()> {
    for ev in entities {
        if let Some(to) = ev.vt_to {
            if to < ev.vt_from {
                return Err(NcError::Invalid(format!(
                    "vt_to {to} precedes vt_from {}",
                    ev.vt_from
                )));
            }
        }
    }
    for ev in relations {
        if let Some(to) = ev.vt_to {
            if to < ev.vt_from {
                return Err(NcError::Invalid(format!(
                    "vt_to {to} precedes vt_from {}",
                    ev.vt_from
                )));
            }
        }
    }

    let mut available: HashSet<(String, String)> = entities
        .iter()
        .map(|ev| (ev.entity.kind.clone(), ev.entity.key.clone()))
        .collect();
    for ev in relations {
        for endpoint in [&ev.src, &ev.dst] {
            let key = (endpoint.kind.clone(), endpoint.key.clone());
            if available.contains(&key) || entity_exists(g, endpoint) {
                continue;
            }
            if ev.auto_create_entities {
                available.insert(key);
            } else {
                return Err(NcError::NotFound {
                    kind: "entity",
                    id: endpoint.to_string(),
                });
            }
        }
    }
    Ok(())
}

/// Plans cascade-closing versions for deleted vertices, including relations
/// created in the same batch.
///
/// Relations are staged per id so duplicate deletes, same-batch upserts/deletes
/// and both-endpoint deletes all see a consistent chain and produce at most one
/// closing marker per live relation.
fn plan_cascades(
    g: &GraphInner,
    entities: &[EntityEvent],
    resolved: &HashMap<(String, String), EntityId>,
    explicit_ops: &[GraphOp],
    commit_seq: u64,
    stride: u32,
) -> NcResult<Vec<GraphOp>> {
    let mut relation_meta: HashMap<u64, (u64, u64, u32)> = g
        .relations
        .iter()
        .map(|(id, rec)| (id.0, (rec.src.0, rec.dst.0, rec.rel_type.0)))
        .collect();
    let mut explicit_by_rel: HashMap<u64, Vec<&GraphOp>> = HashMap::new();
    let mut batch_incident: HashMap<u64, Vec<u64>> = HashMap::new();
    for op in explicit_ops {
        if let GraphOp::RelationVersion {
            id,
            src,
            dst,
            rel_type,
            ..
        } = op
        {
            relation_meta.entry(*id).or_insert((*src, *dst, *rel_type));
            explicit_by_rel.entry(*id).or_default().push(op);
            batch_incident.entry(*src).or_default().push(*id);
            if dst != src {
                batch_incident.entry(*dst).or_default().push(*id);
            }
        }
    }

    let mut staged: HashMap<u64, VersionChain> = HashMap::new();
    let mut cascades = Vec::new();
    for ev in entities {
        if ev.props.is_some() {
            continue;
        }
        let key = (ev.entity.kind.clone(), ev.entity.key.clone());
        let Some(entity_id) = resolved.get(&key).copied() else {
            continue;
        };
        let mut candidates: HashSet<u64> = incident_relations(g, entity_id.0)
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        if let Some(batch) = batch_incident.get(&entity_id.0) {
            candidates.extend(batch.iter().copied());
        }
        let mut candidates: Vec<u64> = candidates.into_iter().collect();
        candidates.sort_unstable();
        for rel_id in candidates {
            let Some(&(src, dst, rel_type)) = relation_meta.get(&rel_id) else {
                continue;
            };
            if let Entry::Vacant(entry) = staged.entry(rel_id) {
                let mut chain = g
                    .relations
                    .get(&RelationId(rel_id))
                    .map(|rec| rec.chain.clone())
                    .unwrap_or_else(|| VersionChain::new(stride));
                if let Some(ops) = explicit_by_rel.get(&rel_id) {
                    for op in ops {
                        if let GraphOp::RelationVersion {
                            vt_from,
                            vt_to,
                            commit_seq: seq,
                            ingest_ts,
                            props,
                            ..
                        } = op
                        {
                            chain.insert(*vt_from, *vt_to, *seq, *ingest_ts, props.clone())?;
                        }
                    }
                }
                entry.insert(chain);
            }
            let chain = staged.get_mut(&rel_id).expect("staged chain inserted");
            if chain.as_of(ev.vt_from, None).is_some() {
                chain.insert(ev.vt_from, None, commit_seq, ev.ingest_ts, None)?;
                cascades.push(GraphOp::RelationVersion {
                    id: rel_id,
                    src,
                    dst,
                    rel_type,
                    vt_from: ev.vt_from,
                    vt_to: None,
                    commit_seq,
                    ingest_ts: ev.ingest_ts,
                    props: None,
                });
            }
        }
    }
    Ok(cascades)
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
        let kind = g.interner.id_of(&r.kind)?;
        g.find_entity(kind, &r.key)
    }

    /// Resolves an edge identity to a dense id.
    pub fn relation_id(&self, src: EntityId, dst: EntityId, rel_type: &str) -> Option<RelationId> {
        let g = self.inner.read();
        let t = g.interner.id_of(rel_type)?;
        g.find_relation(src.0, dst.0, t)
    }

    /// Resolves many external identities under one read lock.
    ///
    /// Ingest resolves thousands of endpoints per batch; taking the lock once
    /// turns that from O(n) lock acquisitions into one. Name lookup itself is
    /// O(1) per reference through the interner's own name→id map.
    pub fn resolve_entities(&self, refs: &[EntityRef]) -> Vec<Option<EntityId>> {
        let g = self.inner.read();
        refs.iter()
            .map(|r| {
                g.interner
                    .id_of(&r.kind)
                    .and_then(|k| g.find_entity(k, &r.key))
            })
            .collect()
    }

    /// Resolves many (src, dst, type) triples under one read lock.
    pub fn resolve_relations(
        &self,
        refs: &[(EntityRef, EntityRef, String)],
    ) -> Vec<Option<RelationId>> {
        let g = self.inner.read();
        refs.iter()
            .map(|(src, dst, ty)| {
                let sk = g.interner.id_of(&src.kind)?;
                let sid = g.find_entity(sk, &src.key)?;
                let dk = g.interner.id_of(&dst.kind)?;
                let did = g.find_entity(dk, &dst.key)?;
                let t = g.interner.id_of(ty)?;
                g.find_relation(sid.0, did.0, t)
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
    ///
    /// Visits only the buckets indexed for `id` (never all adjacency keys) and
    /// returns deterministic `(relation_id, rel_type)` pairs, ordered by
    /// relation id then relation type. `Direction::Both` emits a self-loop
    /// twice, once for each direction, exactly as the previous full scan did.
    pub fn adjacency(
        &self,
        id: EntityId,
        dir: Direction,
        rel_types: Option<&[u32]>,
    ) -> Vec<(RelationId, u32)> {
        let g = self.inner.read();
        let mut out = Vec::new();
        if matches!(dir, Direction::Out | Direction::Both) {
            if let Some(types) = g.out_adj_by_node.get(&id.0) {
                for rel_type in types {
                    if rel_types.is_some_and(|allowed| !allowed.contains(rel_type)) {
                        continue;
                    }
                    if let Some(list) = g.out_adj.get(&(id.0, *rel_type)) {
                        out.extend(list.iter().map(|r| (*r, *rel_type)));
                    }
                }
            }
        }
        if matches!(dir, Direction::In | Direction::Both) {
            if let Some(types) = g.in_adj_by_node.get(&id.0) {
                for rel_type in types {
                    if rel_types.is_some_and(|allowed| !allowed.contains(rel_type)) {
                        continue;
                    }
                    if let Some(list) = g.in_adj.get(&(id.0, *rel_type)) {
                        out.extend(list.iter().map(|r| (*r, *rel_type)));
                    }
                }
            }
        }
        out.sort_unstable_by_key(|(relation_id, rel_type)| (*relation_id, *rel_type));
        out
    }

    /// Interns relation type names into ids for adjacency filtering.
    pub fn rel_type_ids(&self, names: &[String]) -> Vec<u32> {
        let g = self.inner.read();
        names.iter().filter_map(|n| g.interner.id_of(n)).collect()
    }

    /// Current stats snapshot.
    pub fn stats(&self) -> GraphStats {
        let g = self.inner.read();
        let mut anchors = 0u64;
        let mut delta_versions = 0u64;
        let mut absent_markers = 0u64;
        // Absence markers are anchor boundaries for reconstruction but are not
        // full snapshots, so count each body kind explicitly.
        for chain in g
            .entities
            .values()
            .map(|e| &e.chain)
            .chain(g.relations.values().map(|r| &r.chain))
        {
            anchors += chain.anchor_count() as u64;
            delta_versions += chain.delta_count() as u64;
            absent_markers += chain.absent_count() as u64;
        }
        GraphStats {
            entities: g.entities.len(),
            relations: g.relations.len(),
            versions: g.total_versions,
            anchors,
            full_snapshots: anchors,
            delta_versions,
            absent_markers,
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

        // Phase 0: validate the whole batch before mutating interner, ids or
        // graph state. Once this passes, planning/apply cannot fail because of
        // caller input.
        validate_batch(&g, entities, relations)?;

        let baseline = CommitBaseline::capture(&g);
        let commit_seq = g.commit_seq.saturating_add(1);
        let plan = match self.build_commit_plan(&mut g, entities, relations, commit_seq) {
            Ok(plan) => plan,
            Err(err) => {
                // Planning may have interned symbols or allocated ids before a
                // reservation failed; graph data itself was not touched.
                baseline.restore(&mut g);
                return Err(err);
            }
        };

        // Phase 1: apply with rollback information captured for every touched
        // record. Change events stay suppressed until the WAL append succeeds.
        let undo = CommitUndo::capture(&g, &plan.ops);
        for op in &plan.ops {
            if let Err(err) = apply_op(&mut g, op, 0, self.anchor_stride) {
                undo.rollback(&mut g);
                baseline.restore(&mut g);
                return Err(err);
            }
        }

        // Phase 2: persist the batch (and symbol table). A failed append rolls
        // the in-memory graph and allocator back to the pre-commit baseline.
        let symbols: Vec<(u32, String)> = g
            .interner
            .iter()
            .map(|(id, name)| (id, name.to_string()))
            .collect();
        let append_result = if let Some(log) = self.log.read().as_ref() {
            log.append_with_symbols(&plan.ops, &symbols)
        } else {
            Ok(())
        };
        if let Err(err) = append_result {
            undo.rollback(&mut g);
            baseline.restore(&mut g);
            return Err(err);
        }

        // Phase 3: publish changes only after both apply and WAL succeeded.
        for op in &plan.ops {
            push_op_change(&mut g, op, self.ring_cap);
        }
        Ok(plan.result)
    }

    fn build_commit_plan(
        &self,
        g: &mut GraphInner,
        entities: &[EntityEvent],
        relations: &[RelationEvent],
        commit_seq: u64,
    ) -> NcResult<CommitPlan> {
        let mut result = CommitResult {
            commit_seq,
            ..Default::default()
        };
        let mut ops: Vec<GraphOp> = Vec::with_capacity(entities.len() + relations.len() * 2 + 8);
        let mut resolved: HashMap<(String, String), EntityId> = HashMap::new();
        let mut resolved_relations: HashMap<(u64, u64, u32), RelationId> = HashMap::new();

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
                            let gi: &mut GraphInner = &mut *g;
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

        for ev in relations {
            let src = self.resolve_endpoint(
                &mut *g,
                &ev.src,
                ev,
                commit_seq,
                &mut resolved,
                &mut ops,
                &mut result,
            )?;
            let dst = self.resolve_endpoint(
                &mut *g,
                &ev.dst,
                ev,
                commit_seq,
                &mut resolved,
                &mut ops,
                &mut result,
            )?;
            let rel_type = g.intern_rel(&ev.rel_type).0;
            let relation_key = (src.0, dst.0, rel_type);
            let id = match resolved_relations
                .get(&relation_key)
                .copied()
                .or_else(|| g.find_relation(src.0, dst.0, rel_type))
            {
                Some(id) => id,
                None => {
                    let gi: &mut GraphInner = &mut *g;
                    let start = alloc_range(
                        &mut gi.next_relation,
                        &mut gi.relation_ceiling,
                        IdKind::Relation,
                        1,
                        self.high_water.as_ref(),
                    )?;
                    result.new_relations += 1;
                    let id = RelationId(start);
                    resolved_relations.insert(relation_key, id);
                    id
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

        // Removing a vertex removes its edges. Cascade planning happens after
        // explicit relation ops are known so edges created or updated in this
        // same batch are staged consistently, and a relation shared by two
        // deletions is closed only once.
        let explicit_ids: HashSet<u64> = result.relation_ids.iter().copied().collect();
        let cascades = plan_cascades(g, entities, &resolved, &ops, commit_seq, self.anchor_stride)?;
        let mut cascade_seen = HashSet::new();
        for op in cascades {
            if let GraphOp::RelationVersion { id, .. } = &op {
                if !explicit_ids.contains(id) && cascade_seen.insert(*id) {
                    result.relation_ids.push(*id);
                }
            }
            ops.push(op);
        }
        result.entity_ops = result.entity_ids.len() as u64;
        result.relation_ops = result.relation_ids.len() as u64;
        Ok(CommitPlan { ops, result })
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

    /// Changes recorded after `since` (legacy `commit_seq > since` view).
    ///
    /// Prefer [`Self::change_page`] for new callers: it carries a cursor that
    /// can address events inside a commit and reports ring gaps.
    pub fn changes_since(&self, since: u64, limit: usize) -> Vec<ChangeEvent> {
        self.change_page(ChangeCursor::after_commit(since), limit)
            .changes
    }

    /// Reads one page of the incremental change feed after `cursor`.
    ///
    /// Ordering is `(commit_seq, event_index)` ascending, which is apply order.
    /// The cursor can point inside a commit so a page limit never drops sibling
    /// events. `gap` is true when the requested cursor is older than the oldest
    /// position the in-memory ring can still serve; `oldest_cursor` is the
    /// earliest cursor that still returns a retained event (passing it as
    /// `cursor` resumes without a gap).
    pub fn change_page(&self, cursor: ChangeCursor, limit: usize) -> ChangePage {
        let g = self.inner.read();
        let (gap, oldest_cursor) = match g.changes.front() {
            Some(first) => {
                let resume = ChangeCursor::before_event(first.commit_seq, first.event_index);
                (cursor < resume, Some(resume))
            }
            None => {
                // A fresh graph (commit_seq == 0) has lost nothing. With commits
                // already applied, an empty ring means the in-memory feed was
                // cleared or restarted; only a cursor already at the latest
                // commit boundary is known to be lossless.
                let latest = ChangeCursor::after_commit(g.commit_seq);
                (g.commit_seq > 0 && cursor < latest, None)
            }
        };
        let mut changes = Vec::new();
        let mut has_more = false;
        for event in g.changes.iter() {
            let position = ChangeCursor::event(event.commit_seq, event.event_index);
            if position <= cursor {
                continue;
            }
            if changes.len() >= limit {
                has_more = true;
                break;
            }
            changes.push(event.clone());
        }
        let next_cursor = match changes.last() {
            Some(last) => {
                let last_position = ChangeCursor::event(last.commit_seq, last.event_index);
                let more_in_commit = g.changes.iter().any(|event| {
                    event.commit_seq == last.commit_seq
                        && ChangeCursor::event(event.commit_seq, event.event_index) > last_position
                });
                if more_in_commit {
                    last_position
                } else {
                    // The whole commit has been consumed; advance to its
                    // boundary so polling naturally stays on commit edges.
                    ChangeCursor::after_commit(last.commit_seq)
                }
            }
            None => cursor,
        };
        ChangePage {
            cursor,
            next_cursor,
            changes,
            has_more,
            gap,
            oldest_cursor,
        }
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
    /// True Anchor versions (full snapshots). Absence markers are excluded.
    pub anchors: u64,
    /// Explicit alias of `anchors`: true full-snapshot versions only.
    pub full_snapshots: u64,
    /// Incremental [`crate::graph::chain::VersionBody::Patch`] versions.
    pub delta_versions: u64,
    /// Explicit disappearance markers (not full snapshots).
    pub absent_markers: u64,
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

    #[test]
    fn apply_op_rejects_invalid_interval_without_creating_entity() {
        let mut inner = GraphInner::new();
        let op = GraphOp::EntityVersion {
            id: 1,
            kind: 0,
            key: "bad".into(),
            vt_from: 200,
            vt_to: Some(100),
            commit_seq: 1,
            ingest_ts: 200,
            props: Some(Props::new()),
        };
        assert!(apply_op(&mut inner, &op, 16, 4).is_err());
        assert!(inner.entities.is_empty());
        assert!(inner.entity_lookup.is_empty());
        assert_eq!(inner.total_versions, 0);
        assert_eq!(inner.commit_seq, 0);
    }

    #[test]
    fn apply_op_rejects_bad_relation_without_lookup_or_adjacency() {
        let mut inner = GraphInner::new();
        let entity = |id: u64| GraphOp::EntityVersion {
            id,
            kind: 0,
            key: format!("e{id}"),
            vt_from: 100,
            vt_to: None,
            commit_seq: 1,
            ingest_ts: 100,
            props: Some(Props::new()),
        };
        apply_op(&mut inner, &entity(1), 16, 4).unwrap();
        apply_op(&mut inner, &entity(2), 16, 4).unwrap();

        let invalid_interval = GraphOp::RelationVersion {
            id: 1,
            src: 1,
            dst: 2,
            rel_type: 0,
            vt_from: 200,
            vt_to: Some(100),
            commit_seq: 2,
            ingest_ts: 200,
            props: Some(Props::new()),
        };
        assert!(apply_op(&mut inner, &invalid_interval, 16, 4).is_err());
        assert!(inner.relations.is_empty());
        assert!(inner.relation_lookup.is_empty());
        assert!(inner.out_adj.is_empty());
        assert!(inner.in_adj.is_empty());
        assert!(inner.out_adj_by_node.is_empty());
        assert!(inner.in_adj_by_node.is_empty());

        let unknown_endpoint = GraphOp::RelationVersion {
            id: 1,
            src: 1,
            dst: 99,
            rel_type: 0,
            vt_from: 200,
            vt_to: None,
            commit_seq: 2,
            ingest_ts: 200,
            props: Some(Props::new()),
        };
        assert!(apply_op(&mut inner, &unknown_endpoint, 16, 4).is_err());
        assert!(inner.relations.is_empty());
        assert!(inner.relation_lookup.is_empty());
        assert!(inner.out_adj.is_empty());
        assert!(inner.in_adj.is_empty());
        assert!(inner.out_adj_by_node.is_empty());
        assert!(inner.in_adj_by_node.is_empty());
    }

    /// Reconstructs the adjacency a full scan of `out_adj`/`in_adj` would yield.
    fn scan_adjacency(
        g: &GraphInner,
        node: u64,
        dir: Direction,
        rel_types: Option<&[u32]>,
    ) -> Vec<(u64, u32)> {
        let mut out = Vec::new();
        if matches!(dir, Direction::Out | Direction::Both) {
            for (k, v) in g.out_adj.iter() {
                if k.0 == node && rel_types.is_none_or(|t| t.contains(&k.1)) {
                    out.extend(v.iter().map(|r| (r.0, k.1)));
                }
            }
        }
        if matches!(dir, Direction::In | Direction::Both) {
            for (k, v) in g.in_adj.iter() {
                if k.0 == node && rel_types.is_none_or(|t| t.contains(&k.1)) {
                    out.extend(v.iter().map(|r| (r.0, k.1)));
                }
            }
        }
        out.sort_unstable_by_key(|(relation_id, rel_type)| (*relation_id, *rel_type));
        out
    }

    /// Asserts the node→type index is exactly the non-empty bucket set of
    /// `out_adj`/`in_adj`, with sorted unique per-node type lists.
    fn assert_adjacency_index_consistent(g: &GraphInner) {
        fn derive(adj: &HashMap<(u64, u32), Vec<RelationId>>) -> HashMap<u64, Vec<u32>> {
            let mut index: HashMap<u64, Vec<u32>> = HashMap::new();
            for ((node, rel_type), list) in adj {
                if !list.is_empty() {
                    index.entry(*node).or_default().push(*rel_type);
                }
            }
            for types in index.values_mut() {
                types.sort_unstable();
                types.dedup();
            }
            index
        }
        assert_eq!(
            g.out_adj_by_node,
            derive(&g.out_adj),
            "out_adj_by_node drifted from out_adj"
        );
        assert_eq!(
            g.in_adj_by_node,
            derive(&g.in_adj),
            "in_adj_by_node drifted from in_adj"
        );
        for (node, types) in g.out_adj_by_node.iter().chain(g.in_adj_by_node.iter()) {
            assert!(
                types.windows(2).all(|w| w[0] < w[1]),
                "index types for node {node} must be sorted and unique: {types:?}"
            );
        }
    }

    fn adjacency_test_entity(key: &str, vt: Tick) -> EntityEvent {
        EntityEvent {
            entity: EntityRef::new("pod", key),
            vt_from: vt,
            vt_to: None,
            props: Some(Props::new()),
            ingest_ts: vt,
        }
    }

    fn adjacency_test_relation(src: &str, dst: &str, ty: &str, vt: Tick) -> RelationEvent {
        RelationEvent {
            src: EntityRef::new("pod", src),
            dst: EntityRef::new("pod", dst),
            rel_type: ty.to_string(),
            vt_from: vt,
            vt_to: None,
            props: Some(Props::new()),
            ingest_ts: vt,
            auto_create_entities: true,
        }
    }

    #[test]
    fn adjacency_index_matches_full_scan_for_all_directions_and_filters() {
        let store = GraphStore::new(4, 16);
        store
            .commit(
                &[
                    adjacency_test_entity("a", 100),
                    adjacency_test_entity("b", 100),
                    adjacency_test_entity("c", 100),
                ],
                &[
                    adjacency_test_relation("a", "b", "calls", 100),
                    adjacency_test_relation("a", "c", "replies", 100),
                    adjacency_test_relation("c", "a", "calls", 100),
                    adjacency_test_relation("a", "a", "calls", 100),
                    adjacency_test_relation("a", "b", "replies", 100),
                    adjacency_test_relation("a", "b", "owns", 100),
                ],
            )
            .unwrap();
        let a = store.entity_id(&EntityRef::new("pod", "a")).unwrap();
        let b = store.entity_id(&EntityRef::new("pod", "b")).unwrap();
        let c = store.entity_id(&EntityRef::new("pod", "c")).unwrap();
        let calls = store.rel_type_ids(&["calls".to_string()]);
        let replies = store.rel_type_ids(&["replies".to_string()]);
        let owns = store.rel_type_ids(&["owns".to_string()]);
        assert_eq!((calls.len(), replies.len(), owns.len()), (1, 1, 1));

        let filters: Vec<Option<Vec<u32>>> = vec![
            None,
            Some(calls.clone()),
            Some(replies.clone()),
            Some(vec![calls[0], owns[0]]),
            Some(vec![999_999]),
            Some(Vec::new()),
        ];
        for node in [a.0, b.0, c.0, 99] {
            for dir in [Direction::Out, Direction::In, Direction::Both] {
                for filter in &filters {
                    let want = store.read(|g| scan_adjacency(g, node, dir, filter.as_deref()));
                    let got = store.adjacency(EntityId(node), dir, filter.as_deref());
                    let want: Vec<(RelationId, u32)> = want
                        .into_iter()
                        .map(|(relation_id, rel_type)| (RelationId(relation_id), rel_type))
                        .collect();
                    assert_eq!(got, want, "node={node} dir={dir:?} filter={filter:?}");
                    assert!(
                        got.windows(2).all(|w| w[0] <= w[1]),
                        "adjacency must be deterministic and sorted: {got:?}"
                    );
                }
            }
        }
        store.read(assert_adjacency_index_consistent);

        // A self-loop is one entry per direction and two entries for Both.
        let loop_id = store.relation_id(a, a, "calls").unwrap();
        let ab_calls = store.relation_id(a, b, "calls").unwrap();
        let out_calls = store.adjacency(a, Direction::Out, Some(&calls));
        let in_calls = store.adjacency(a, Direction::In, Some(&calls));
        let both_calls = store.adjacency(a, Direction::Both, Some(&calls));
        assert_eq!(out_calls.iter().filter(|(r, _)| *r == loop_id).count(), 1);
        assert_eq!(in_calls.iter().filter(|(r, _)| *r == loop_id).count(), 1);
        assert_eq!(both_calls.iter().filter(|(r, _)| *r == loop_id).count(), 2);
        assert_eq!(out_calls, vec![(ab_calls, calls[0]), (loop_id, calls[0])]);
        assert_eq!(store.adjacency(b, Direction::Out, Some(&calls)), Vec::new());
        assert!(store
            .adjacency(a, Direction::Both, Some(&[999_999]))
            .is_empty());
        assert!(store.adjacency(a, Direction::Both, Some(&[])).is_empty());
    }

    #[test]
    fn commit_rollback_removes_new_relations_from_adjacency_and_index() {
        struct FailingLog;
        impl CommitLog for FailingLog {
            fn append(&self, _ops: &[GraphOp]) -> NcResult<()> {
                Err(NcError::Unavailable("injected append failure".into()))
            }
        }

        let store = GraphStore::new(4, 16);
        store
            .commit(
                &[
                    adjacency_test_entity("a", 100),
                    adjacency_test_entity("b", 100),
                    adjacency_test_entity("c", 100),
                ],
                &[adjacency_test_relation("a", "b", "calls", 100)],
            )
            .unwrap();
        let a = store.entity_id(&EntityRef::new("pod", "a")).unwrap();
        let b = store.entity_id(&EntityRef::new("pod", "b")).unwrap();
        let c = store.entity_id(&EntityRef::new("pod", "c")).unwrap();
        let calls = store.rel_type_ids(&["calls".to_string()])[0];
        let ab = store.relation_id(a, b, "calls").unwrap();

        store.attach_log(std::sync::Arc::new(FailingLog));
        let failed = store.commit(
            &[],
            &[
                // Existing relation version: rollback must keep its adjacency.
                adjacency_test_relation("a", "b", "calls", 150),
                // New relation that shares `out_adj[(a, calls)]` with `ab`.
                adjacency_test_relation("a", "c", "calls", 150),
                // New relation whose outgoing bucket is later shared with the
                // next new relation.
                adjacency_test_relation("c", "b", "calls", 150),
                adjacency_test_relation("c", "b", "replies", 150),
            ],
        );
        assert!(failed.is_err(), "failing append must abort the commit");

        store.read(|g| {
            assert_adjacency_index_consistent(g);
            assert_eq!(
                g.relations.len(),
                1,
                "only the pre-existing relation remains"
            );
            assert!(g.relations.contains_key(&ab));
            assert_eq!(g.out_adj_by_node.get(&a.0), Some(&vec![calls]));
            assert_eq!(g.in_adj_by_node.get(&b.0), Some(&vec![calls]));
            assert_eq!(g.out_adj_by_node.get(&c.0), None);
            assert_eq!(g.in_adj_by_node.get(&c.0), None);
        });
        assert_eq!(store.stats().adjacency_entries, 1);
        assert_eq!(store.adjacency(a, Direction::Out, None), vec![(ab, calls)]);
        assert!(store.adjacency(c, Direction::Both, None).is_empty());

        // Retrying after rollback must not duplicate bucket entries or types.
        store.detach_log();
        store
            .commit(
                &[],
                &[
                    adjacency_test_relation("a", "c", "calls", 160),
                    adjacency_test_relation("c", "b", "calls", 160),
                    adjacency_test_relation("c", "b", "replies", 160),
                ],
            )
            .unwrap();
        store.read(assert_adjacency_index_consistent);
        assert_eq!(store.stats().adjacency_entries, 4);
        let ac = store.relation_id(a, c, "calls").unwrap();
        let cb_calls = store.relation_id(c, b, "calls").unwrap();
        let cb_replies = store.relation_id(c, b, "replies").unwrap();
        assert_eq!(
            store.adjacency(a, Direction::Out, None),
            vec![(ab, calls), (ac, calls)]
        );
        assert_eq!(
            store.adjacency(c, Direction::Out, None),
            vec![(cb_calls, calls), (cb_replies, calls + 1)]
        );

        // Deleting c cascades through incident_relations (which now reads the
        // secondary index); adjacency stays historical and the index intact.
        let mut gone = adjacency_test_entity("c", 200);
        gone.props = None;
        store.commit(&[gone], &[]).unwrap();
        store.read(|g| {
            assert_adjacency_index_consistent(g);
            assert!(g
                .relations
                .get(&ac)
                .and_then(|r| r.chain.as_of(250, None))
                .is_none());
            assert!(g
                .relations
                .get(&cb_calls)
                .and_then(|r| r.chain.as_of(250, None))
                .is_none());
            assert!(g
                .relations
                .get(&cb_replies)
                .and_then(|r| r.chain.as_of(250, None))
                .is_none());
            assert!(g
                .relations
                .get(&ab)
                .and_then(|r| r.chain.as_of(250, None))
                .is_some());
        });
        assert_eq!(store.stats().adjacency_entries, 4);
        assert_eq!(store.adjacency(c, Direction::Out, None).len(), 2);

        // Recreate c and add a brand-new relation: new buckets and types must
        // appear in the index without losing the historical ones.
        store
            .commit(
                &[adjacency_test_entity("c", 300)],
                &[adjacency_test_relation("c", "a", "owns", 300)],
            )
            .unwrap();
        store.read(assert_adjacency_index_consistent);
        let owns = store.rel_type_ids(&["owns".to_string()])[0];
        let ca = store.relation_id(c, a, "owns").unwrap();
        assert_eq!(
            store.adjacency(c, Direction::Out, None),
            vec![(cb_calls, calls), (cb_replies, calls + 1), (ca, owns)]
        );
        assert_eq!(
            store.adjacency(c, Direction::Out, Some(&[owns])),
            vec![(ca, owns)]
        );
        assert_eq!(
            store.adjacency(a, Direction::In, Some(&[owns])),
            vec![(ca, owns)]
        );
        assert_eq!(store.stats().adjacency_entries, 5);
    }

    #[test]
    fn identity_lookups_use_interner_map_and_ignore_unknown_names() {
        let store = GraphStore::new(4, 16);
        store
            .commit(
                &[
                    adjacency_test_entity("a", 100),
                    adjacency_test_entity("b", 100),
                ],
                &[
                    adjacency_test_relation("a", "b", "calls", 100),
                    adjacency_test_relation("b", "a", "replies", 100),
                ],
            )
            .unwrap();
        let a = store.entity_id(&EntityRef::new("pod", "a")).unwrap();
        let b = store.entity_id(&EntityRef::new("pod", "b")).unwrap();
        let ab = store.relation_id(a, b, "calls").unwrap();
        let ba = store.relation_id(b, a, "replies").unwrap();
        let symbols = store.stats().interned_symbols;

        assert_eq!(store.entity_id(&EntityRef::new("pod", "a")), Some(a));
        assert_eq!(store.entity_id(&EntityRef::new("service", "a")), None);
        assert_eq!(store.entity_id(&EntityRef::new("pod", "zzz")), None);
        assert_eq!(store.relation_id(a, b, "calls"), Some(ab));
        assert_eq!(store.relation_id(a, b, "unknown-type"), None);
        assert_eq!(store.relation_id(a, a, "calls"), None);

        let calls = store.rel_type_ids(&["calls".to_string()])[0];
        let replies = store.rel_type_ids(&["replies".to_string()])[0];
        assert_eq!(
            store.rel_type_ids(&[
                "replies".to_string(),
                "nope".to_string(),
                "calls".to_string(),
                "replies".to_string(),
            ]),
            vec![replies, calls, replies]
        );

        let refs = [
            EntityRef::new("pod", "a"),
            EntityRef::new("nope", "a"),
            EntityRef::new("pod", "zzz"),
            EntityRef::new("pod", "b"),
        ];
        assert_eq!(
            store.resolve_entities(&refs),
            vec![Some(a), None, None, Some(b)]
        );
        let rrefs = [
            (
                EntityRef::new("pod", "a"),
                EntityRef::new("pod", "b"),
                "calls".to_string(),
            ),
            (
                EntityRef::new("pod", "a"),
                EntityRef::new("pod", "b"),
                "nope".to_string(),
            ),
            (
                EntityRef::new("nope", "a"),
                EntityRef::new("pod", "b"),
                "calls".to_string(),
            ),
            (
                EntityRef::new("pod", "b"),
                EntityRef::new("pod", "a"),
                "replies".to_string(),
            ),
        ];
        assert_eq!(
            store.resolve_relations(&rrefs),
            vec![Some(ab), None, None, Some(ba)]
        );
        assert_eq!(
            store.stats().interned_symbols,
            symbols,
            "unknown-name lookups must not intern symbols"
        );

        // A symbol interned by a later commit is immediately visible to the
        // name→id map used by every lookup above.
        store
            .commit(&[], &[adjacency_test_relation("a", "b", "owns", 200)])
            .unwrap();
        assert!(
            store.relation_id(a, b, "owns").is_some(),
            "newly interned type must resolve without a rescan"
        );
        assert_eq!(store.rel_type_ids(&["owns".to_string()]).len(), 1);
    }

    fn entity_event(key: &str, vt: Tick) -> EntityEvent {
        EntityEvent {
            entity: EntityRef::new("c", key),
            vt_from: vt,
            vt_to: None,
            props: Some(Props::new()),
            ingest_ts: vt,
        }
    }

    #[test]
    fn change_cursor_parses_and_orders() {
        assert_eq!(ChangeCursor::parse("0").unwrap(), ChangeCursor::start());
        assert_eq!(
            ChangeCursor::parse("8").unwrap(),
            ChangeCursor::after_commit(8)
        );
        assert_eq!(
            ChangeCursor::parse("8.2").unwrap(),
            ChangeCursor::event(8, 2)
        );
        assert_eq!(ChangeCursor::start().token(), "0");
        assert_eq!(ChangeCursor::after_commit(8).token(), "8");
        assert_eq!(ChangeCursor::event(8, 2).token(), "8.2");
        assert!(ChangeCursor::event(8, 0) < ChangeCursor::event(8, 1));
        assert!(ChangeCursor::event(8, 1) < ChangeCursor::after_commit(8));
        assert!(ChangeCursor::after_commit(8) < ChangeCursor::event(9, 0));
        assert_eq!(ChangeCursor::before_event(8, 2), ChangeCursor::event(8, 1));
        assert_eq!(
            ChangeCursor::before_event(8, 0),
            ChangeCursor::after_commit(7)
        );
        assert_eq!(ChangeCursor::before_event(1, 0), ChangeCursor::start());
        for bad in [
            "",
            "abc",
            "8.",
            ".2",
            "8.2.3",
            "8.-1",
            "8.4294967295",
            " 8",
            "+8",
            "8. 1",
        ] {
            assert!(
                ChangeCursor::parse(bad).is_err(),
                "cursor {bad:?} must be rejected"
            );
        }
    }

    #[test]
    fn change_page_splits_commit_events_without_loss() {
        let store = GraphStore::new(4, 16);
        let committed = store
            .commit(
                &[
                    entity_event("a", 100),
                    entity_event("b", 100),
                    entity_event("c", 100),
                ],
                &[],
            )
            .unwrap();
        assert_eq!(committed.commit_seq, 1);

        // limit=2 cuts inside likely one commit; the second page must contain the
        // third sibling, and the cursor must normalize to the commit boundary.
        let first = store.change_page(ChangeCursor::start(), 2);
        assert_eq!(first.cursor, ChangeCursor::start());
        assert_eq!(first.changes.len(), 2);
        assert_eq!(
            first
                .changes
                .iter()
                .map(|event| (event.commit_seq, event.event_index))
                .collect::<Vec<_>>(),
            vec![(1, 0), (1, 1)]
        );
        assert!(first.has_more);
        assert!(!first.gap);
        assert_eq!(first.oldest_cursor, Some(ChangeCursor::start()));
        assert_eq!(first.next_cursor.token(), "1.1");

        let second = store.change_page(first.next_cursor, 2);
        assert_eq!(second.cursor.token(), "1.1");
        assert_eq!(second.changes.len(), 1);
        assert_eq!(
            (second.changes[0].commit_seq, second.changes[0].event_index),
            (1, 2)
        );
        assert!(!second.has_more);
        assert!(!second.gap);
        assert_eq!(
            second.next_cursor.token(),
            "1",
            "finishing a commit normalizes the cursor to its boundary"
        );

        let collected: Vec<u64> = first
            .changes
            .iter()
            .chain(second.changes.iter())
            .map(|event| event.id)
            .collect();
        assert_eq!(collected.len(), 3);
        assert_eq!(
            collected.iter().copied().collect::<HashSet<_>>().len(),
            3,
            "all three siblings returned exactly once"
        );

        // limit=1 walks each event; once the final event of the commit is
        // returned the cursor becomes the plain commit boundary.
        let p1 = store.change_page(ChangeCursor::start(), 1);
        assert_eq!(p1.next_cursor.token(), "1.0");
        assert!(p1.has_more);
        let p2 = store.change_page(p1.next_cursor, 1);
        assert_eq!(p2.next_cursor.token(), "1.1");
        assert!(p2.has_more);
        let p3 = store.change_page(p2.next_cursor, 1);
        assert_eq!(p3.next_cursor.token(), "1");
        assert!(!p3.has_more);
        assert_eq!(p3.changes[0].event_index, 2);

        // An empty page keeps the requested cursor and reports no more work.
        let empty = store.change_page(ChangeCursor::parse("1").unwrap(), 10);
        assert!(empty.changes.is_empty());
        assert!(!empty.has_more);
        assert!(!empty.gap);
        assert_eq!(empty.next_cursor.token(), "1");

        // A later commit is returned from the boundary; its single event
        // normalizes to the new boundary.
        store.commit(&[entity_event("d", 200)], &[]).unwrap();
        let next = store.change_page(ChangeCursor::parse("1").unwrap(), 10);
        assert_eq!(next.changes.len(), 1);
        assert_eq!(next.changes[0].commit_seq, 2);
        assert_eq!(next.next_cursor.token(), "2");
        assert!(!next.has_more);
        assert!(!next.gap);

        // Legacy helper keeps the old `commit_seq > since` view.
        assert_eq!(store.changes_since(0, 10).len(), 4);
        assert_eq!(store.changes_since(1, 10).len(), 1);
        assert!(store.changes_since(2, 10).is_empty());
    }

    #[test]
    fn change_page_reports_ring_overflow_gap() {
        let store = GraphStore::new(4, 2);
        store
            .commit(&[entity_event("a", 100), entity_event("b", 100)], &[])
            .unwrap();
        store.commit(&[entity_event("c", 200)], &[]).unwrap();
        // Ring capacity 2 dropped commit 1's first event; the oldest retained
        // event is (1, 1), so resuming is possible from "1.0".
        let page = store.change_page(ChangeCursor::start(), 10);
        assert!(page.gap, "starting from 0 lost commit 1 event 0");
        assert_eq!(page.changes.len(), 2);
        assert_eq!(
            page.changes
                .iter()
                .map(|event| (event.commit_seq, event.event_index))
                .collect::<Vec<_>>(),
            vec![(1, 1), (2, 0)]
        );
        assert!(!page.has_more);
        assert_eq!(page.next_cursor.token(), "2");
        assert_eq!(page.oldest_cursor.unwrap().token(), "1.0");

        // Resuming at the oldest servable cursor is gap-free.
        let resumed = store.change_page(ChangeCursor::parse("1.0").unwrap(), 10);
        assert!(!resumed.gap);
        assert_eq!(resumed.changes.len(), 2);
        assert_eq!(resumed.oldest_cursor.unwrap().token(), "1.0");

        // A legacy plain cursor after commit 1 only asks for commit 2, which is
        // fully retained even though commit 1 lost an event.
        let after_one = store.change_page(ChangeCursor::parse("1").unwrap(), 10);
        assert!(!after_one.gap);
        assert_eq!(after_one.changes.len(), 1);
        assert_eq!(after_one.changes[0].commit_seq, 2);
        assert_eq!(after_one.next_cursor.token(), "2");

        // One-event page from the start is still a gap; its boundary-normalized
        // cursor ("1") resumes at commit 2 without repeating the event.
        let first = store.change_page(ChangeCursor::start(), 1);
        assert!(first.gap);
        assert_eq!(first.changes.len(), 1);
        assert_eq!(
            (first.changes[0].commit_seq, first.changes[0].event_index),
            (1, 1)
        );
        assert_eq!(first.next_cursor.token(), "1");
        assert!(first.has_more);
        let second = store.change_page(first.next_cursor, 1);
        assert!(!second.gap);
        assert_eq!(second.changes[0].commit_seq, 2);
        assert!(!second.has_more);
    }

    #[test]
    fn change_page_reports_gap_after_ring_reset() {
        // Model a restarted process: committed state exists (commit_seq > 0)
        // but the in-memory ring starts empty.
        let mut inner = GraphInner::new();
        inner.commit_seq = 3;
        let restarted = GraphStore::from_inner(inner, 4, 16, None);

        let fresh = restarted.change_page(ChangeCursor::start(), 10);
        assert!(fresh.gap);
        assert!(fresh.changes.is_empty());
        assert!(fresh.oldest_cursor.is_none());
        assert!(!fresh.has_more);
        assert_eq!(fresh.next_cursor.token(), "0");

        let older = restarted.change_page(ChangeCursor::parse("2").unwrap(), 10);
        assert!(older.gap, "cursor 2 missed commit 3 after the restart");
        assert_eq!(older.next_cursor.token(), "2");

        // The latest boundary is lossless: no commit follows it.
        let latest = restarted.change_page(ChangeCursor::after_commit(3), 10);
        assert!(!latest.gap);
        assert!(latest.changes.is_empty());
        assert_eq!(latest.next_cursor.token(), "3");

        // A fresh graph with no commits has nothing to lose.
        let empty = GraphStore::new(4, 16);
        let page = empty.change_page(ChangeCursor::start(), 10);
        assert!(!page.gap);
        assert!(page.oldest_cursor.is_none());
    }

    #[test]
    fn stats_separate_full_snapshots_patches_and_absent_markers() {
        use crate::graph::snapshot::GraphSnapshot;

        let store = GraphStore::new(2, 16);
        let entity = |key: &str, vt_from: Tick, props: Option<Props>| EntityEvent {
            entity: EntityRef::new("pod", key),
            vt_from,
            vt_to: None,
            props,
            ingest_ts: vt_from,
        };
        let props = |v: &str| {
            let mut p = Props::new();
            p.insert("v".into(), PropValue::Str(v.into()));
            p
        };
        let relation = |vt_from: Tick, props: Option<Props>| RelationEvent {
            src: EntityRef::new("pod", "A"),
            dst: EntityRef::new("pod", "B"),
            rel_type: "calls".into(),
            vt_from,
            vt_to: None,
            props,
            ingest_ts: vt_from,
            auto_create_entities: true,
        };

        // A: anchor, patch, absent marker, anchor. B: one anchor.
        store
            .commit(
                &[
                    entity("A", 100, Some(props("1"))),
                    entity("B", 100, Some(props("1"))),
                ],
                &[],
            )
            .unwrap();
        store
            .commit(&[entity("A", 200, Some(props("2")))], &[])
            .unwrap();
        store.commit(&[entity("A", 300, None)], &[]).unwrap();
        store
            .commit(&[entity("A", 400, Some(props("3")))], &[])
            .unwrap();
        // Relation: anchor then absent marker.
        store
            .commit(&[], &[relation(100, Some(props("r")))])
            .unwrap();
        store.commit(&[], &[relation(200, None)]).unwrap();

        let stats = store.stats();
        assert_eq!(stats.entities, 2);
        assert_eq!(stats.relations, 1);
        assert_eq!(stats.versions, 7);
        assert_eq!(stats.anchors, 4, "A has 2, B has 1, relation has 1");
        assert_eq!(stats.full_snapshots, stats.anchors);
        assert_eq!(stats.delta_versions, 1);
        assert_eq!(stats.absent_markers, 2);
        assert_eq!(
            stats.anchors + stats.delta_versions + stats.absent_markers,
            stats.versions
        );

        // Snapshot round-trip must preserve the per-body counters.
        let snapshot = store.read(GraphSnapshot::capture);
        let restored = GraphStore::from_inner(snapshot.into_inner(2), 2, 16, None);
        let restored_stats = restored.stats();
        assert_eq!(restored_stats.versions, stats.versions);
        assert_eq!(restored_stats.anchors, stats.anchors);
        assert_eq!(restored_stats.full_snapshots, stats.full_snapshots);
        assert_eq!(restored_stats.delta_versions, stats.delta_versions);
        assert_eq!(restored_stats.absent_markers, stats.absent_markers);
        assert_eq!(restored_stats.commit_seq, stats.commit_seq);
    }
}
