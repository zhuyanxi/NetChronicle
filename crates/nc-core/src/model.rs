//! Domain model: identifiers, time, symbols and property values.
//!
//! # Why a hand-rolled interner?
//!
//! Kubernetes topology has enormous *cardinality of instances* but tiny
//! cardinality of *vocabulary*: a handful of node kinds (`pod`, `container`,
//! `service`, `node`, `namespace`) and a handful of relation types
//! (`calls`, `resolves_to`, `scheduled_on`, `member_of`). Interning those
//! strings once turns every adjacency entry and every metric key from a
//! `String` comparison into a `u32` comparison, and makes the on-disk format
//! compact without a dictionary pass.

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};

/// Microseconds since the Unix epoch.
///
/// NetChronicle stores **one** time unit everywhere — valid time, transaction
/// time, metric timestamps and WAL timestamps are all `i64` microseconds. This
/// removes an entire class of bugs (mixed seconds/millis) and leaves 292 000
/// years of headroom.
pub type Tick = i64;

/// Microseconds in one millisecond.
pub const MICROS_PER_MILLI: Tick = 1_000;
/// Microseconds in one second.
pub const MICROS_PER_SEC: Tick = 1_000_000;
/// Microseconds in one minute.
pub const MICROS_PER_MIN: Tick = 60 * MICROS_PER_SEC;
/// Microseconds in one hour.
pub const MICROS_PER_HOUR: Tick = 60 * MICROS_PER_MIN;

macro_rules! id_type {
    ($name:ident, $inner:ty, $doc:literal) => {
        #[doc = $doc]
        #[derive(
            Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
        )]
        #[serde(transparent)]
        pub struct $name(pub $inner);

        impl $name {
            /// The numeric representation.
            #[inline]
            pub fn as_u64(self) -> u64 {
                self.0 as u64
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(f, "{}", self.0)
            }
        }

        impl From<u64> for $name {
            #[inline]
            fn from(v: u64) -> Self {
                $name(v as $inner)
            }
        }
    };
}

id_type!(EntityId, u64, "Dense identifier of a vertex.");
id_type!(RelationId, u64, "Dense identifier of an edge.");
id_type!(SeriesId, u64, "Dense identifier of a metric time series.");

/// Interned node kind (`container`, `pod`, `service`, ...).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct KindId(pub u32);

/// Interned edge type (`calls`, `resolves_to`, `scheduled_on`, ...).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RelTypeId(pub u32);

/// Interned metric name (`rps`, `latency_p99`, ...).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct MetricId(pub u32);

impl KindId {
    /// Raw index into the interner.
    #[inline]
    pub fn idx(self) -> usize {
        self.0 as usize
    }
}
impl RelTypeId {
    /// Raw index into the interner.
    #[inline]
    pub fn idx(self) -> usize {
        self.0 as usize
    }
}
impl MetricId {
    /// Raw index into the interner.
    #[inline]
    pub fn idx(self) -> usize {
        self.0 as usize
    }
}

/// External, human supplied identity of a vertex.
///
/// Clients never invent numeric ids: they address vertices by
/// `(kind, key)` — e.g. `("container", "docker://b3f1")` — and the engine
/// allocates the dense [`EntityId`]. That keeps the ingest API idempotent and
/// removes the need for a distributed id generator on the client side.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct EntityRef {
    /// Node kind, e.g. `"container"`.
    pub kind: String,
    /// Stable business key, e.g. `"docker://b3f1"`.
    pub key: String,
}

impl EntityRef {
    /// Builds a reference.
    pub fn new(kind: impl Into<String>, key: impl Into<String>) -> Self {
        EntityRef {
            kind: kind.into(),
            key: key.into(),
        }
    }
}

impl std::fmt::Display for EntityRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}", self.kind, self.key)
    }
}

/// External identity of an edge.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct RelationRef {
    /// Source vertex.
    pub src: EntityRef,
    /// Destination vertex.
    pub dst: EntityRef,
    /// Edge type.
    pub rel_type: String,
}

impl RelationRef {
    /// Builds a reference.
    pub fn new(src: EntityRef, dst: EntityRef, rel_type: impl Into<String>) -> Self {
        RelationRef {
            src,
            dst,
            rel_type: rel_type.into(),
        }
    }
}

/// A property scalar.
///
/// Deliberately small: infrastructure telemetry needs identifiers, labels,
/// booleans and numbers. Absent keys are modelled by the absence of the entry,
/// never by [`PropValue::Null`] — `Null` exists only so a caller can explicitly
/// blank a key out through a patch.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum PropValue {
    /// Explicit null (removes the key when applied as a patch).
    Null,
    /// Boolean.
    Bool(bool),
    /// 64-bit signed integer.
    Int(i64),
    /// 64-bit float.
    Float(f64),
    /// UTF-8 string.
    Str(String),
}

impl PropValue {
    /// True when the value should be treated as absent.
    #[inline]
    pub fn is_null(&self) -> bool {
        matches!(self, PropValue::Null)
    }

    /// Numeric view, if the value is numeric.
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            PropValue::Int(v) => Some(*v as f64),
            PropValue::Float(v) => Some(*v),
            PropValue::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
            _ => None,
        }
    }

    /// String view, if the value is a string.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            PropValue::Str(s) => Some(s),
            _ => None,
        }
    }

    /// A short tag used to keep JSON rendering stable.
    pub fn type_name(&self) -> &'static str {
        match self {
            PropValue::Null => "null",
            PropValue::Bool(_) => "bool",
            PropValue::Int(_) => "int",
            PropValue::Float(_) => "float",
            PropValue::Str(_) => "str",
        }
    }
}

impl From<bool> for PropValue {
    fn from(v: bool) -> Self {
        PropValue::Bool(v)
    }
}
impl From<i64> for PropValue {
    fn from(v: i64) -> Self {
        PropValue::Int(v)
    }
}
impl From<f64> for PropValue {
    fn from(v: f64) -> Self {
        PropValue::Float(v)
    }
}
impl From<&str> for PropValue {
    fn from(v: &str) -> Self {
        PropValue::Str(v.to_string())
    }
}
impl From<String> for PropValue {
    fn from(v: String) -> Self {
        PropValue::Str(v)
    }
}

/// Ordered property map.
///
/// `BTreeMap` rather than `HashMap`: property maps are hashed into the WAL and
/// compared during `DIFF`, so a deterministic iteration order makes both
/// reproducible and keeps snapshots byte-stable across runs.
pub type Props = BTreeMap<String, PropValue>;

/// One incremental property mutation inside a version chain.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum PropOp {
    /// Set or overwrite a key.
    Put(String, PropValue),
    /// Remove a key.
    Del(String),
}

/// Computes the minimal op list that turns `old` into `new`.
///
/// Returns `None` when the maps are identical, which lets the version chain
/// skip writing a no-op version entirely — the single most important
/// optimisation for a 30 s metric cadence where most edges do not change their
/// structural properties at all.
pub fn diff_props(old: &Props, new: &Props) -> Option<Vec<PropOp>> {
    let mut ops = Vec::new();
    for (k, v) in new {
        match old.get(k) {
            Some(prev) if prev == v => {}
            _ => ops.push(PropOp::Put(k.clone(), v.clone())),
        }
    }
    for k in old.keys() {
        if !new.contains_key(k) {
            ops.push(PropOp::Del(k.clone()));
        }
    }
    if ops.is_empty() {
        None
    } else {
        Some(ops)
    }
}

/// Applies a patch to a map in place.
pub fn apply_ops(props: &mut Props, ops: &[PropOp]) {
    for op in ops {
        match op {
            PropOp::Put(k, v) => {
                if v.is_null() {
                    props.remove(k);
                } else {
                    props.insert(k.clone(), v.clone());
                }
            }
            PropOp::Del(k) => {
                props.remove(k);
            }
        }
    }
}

/// True when `t` falls inside `[from, to)`.
#[inline]
pub fn covers(from: Tick, to: Option<Tick>, t: Tick) -> bool {
    t >= from && to.is_none_or(|end| t < end)
}

/// True when `[a_from, a_to)` and `[b_from, b_to)` share at least one instant.
#[inline]
pub fn overlaps(a_from: Tick, a_to: Option<Tick>, b_from: Tick, b_to: Option<Tick>) -> bool {
    let a_end = a_to.unwrap_or(Tick::MAX);
    let b_end = b_to.unwrap_or(Tick::MAX);
    a_from < b_end && b_from < a_end
}

/// Length of `[from, to)` in microseconds, treating `None` as `now`.
#[inline]
pub fn duration_of(from: Tick, to: Option<Tick>, now: Tick) -> Tick {
    to.unwrap_or(now).saturating_sub(from)
}

/// Bidirectional string interner with stable numeric symbols.
#[derive(Debug, Default, Clone)]
pub struct Interner {
    map: HashMap<String, u32>,
    names: Vec<String>,
}

impl Interner {
    /// Empty interner.
    pub fn new() -> Self {
        Interner::default()
    }

    /// Interns a string, returning its stable symbol.
    pub fn intern(&mut self, s: &str) -> u32 {
        if let Some(v) = self.map.get(s) {
            return *v;
        }
        let id = self.names.len() as u32;
        self.names.push(s.to_string());
        self.map.insert(s.to_string(), id);
        id
    }

    /// Resolves a symbol back to its string.
    pub fn resolve(&self, id: u32) -> Option<&str> {
        self.names.get(id as usize).map(|s| s.as_str())
    }

    /// Looks up an existing symbol id without allocating or interning.
    ///
    /// The interner already owns a name→id map; exposing it turns the former
    /// linear `iter().find(...)` scans in entity/relation/metric lookups into
    /// O(1) lookups for real symbol tables. For a tiny table (≤ 8 symbols, the
    /// common bootstrap shape) a bounded linear comparison is faster than the
    /// hash lookup, so that fast path is used instead. Unknown names are never
    /// interned by this method.
    pub fn id_of(&self, name: &str) -> Option<u32> {
        if self.names.len() <= 8 {
            return self.names.iter().position(|n| n == name).map(|i| i as u32);
        }
        self.map.get(name).copied()
    }

    /// Number of interned strings.
    pub fn len(&self) -> usize {
        self.names.len()
    }

    /// True when nothing has been interned.
    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }

    /// Iterates symbols in allocation order.
    pub fn iter(&self) -> impl Iterator<Item = (u32, &str)> {
        self.names
            .iter()
            .enumerate()
            .map(|(i, s)| (i as u32, s.as_str()))
    }

    /// Rebuilds an interner from an existing name list (snapshot recovery).
    pub fn from_names(names: Vec<String>) -> Self {
        let mut map = HashMap::with_capacity(names.len());
        for (i, n) in names.iter().enumerate() {
            map.insert(n.clone(), i as u32);
        }
        Interner { map, names }
    }

    /// Raw name list, used by the snapshot writer.
    pub fn names(&self) -> &[String] {
        &self.names
    }
}

/// Wall clock in microseconds since the Unix epoch.
pub fn now_micros() -> Tick {
    match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => d.as_micros() as i64,
        Err(_) => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn props(pairs: &[(&str, i64)]) -> Props {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), PropValue::Int(*v)))
            .collect()
    }

    #[test]
    fn diff_is_empty_for_equal_maps() {
        let a = props(&[("x", 1), ("y", 2)]);
        assert!(diff_props(&a, &a).is_none());
    }

    #[test]
    fn diff_apply_roundtrip() {
        let old = props(&[("keep", 1), ("change", 2), ("drop", 3)]);
        let mut new = props(&[("keep", 1), ("change", 9)]);
        new.insert("added".into(), PropValue::Str("v".into()));

        let ops = diff_props(&old, &new).expect("must differ");
        let mut rebuilt = old.clone();
        apply_ops(&mut rebuilt, &ops);
        assert_eq!(rebuilt, new);
    }

    #[test]
    fn null_put_removes_key() {
        let mut p = props(&[("a", 1)]);
        apply_ops(&mut p, &[PropOp::Put("a".into(), PropValue::Null)]);
        assert!(p.is_empty());
    }

    #[test]
    fn interval_helpers() {
        assert!(covers(10, Some(20), 10));
        assert!(covers(10, Some(20), 19));
        assert!(!covers(10, Some(20), 20));
        assert!(covers(10, None, 10_000));

        assert!(overlaps(0, Some(10), 9, Some(20)));
        assert!(!overlaps(0, Some(10), 10, Some(20)));
        assert!(overlaps(0, None, 10, Some(20)));
    }

    #[test]
    fn interner_is_stable() {
        let mut i = Interner::new();
        let a = i.intern("calls");
        let b = i.intern("resolves_to");
        let a2 = i.intern("calls");
        assert_eq!(a, a2);
        assert_ne!(a, b);
        assert_eq!(i.resolve(a), Some("calls"));
        assert_eq!(i.resolve(99), None);

        let rebuilt = Interner::from_names(i.names().to_vec());
        assert_eq!(rebuilt.resolve(b), Some("resolves_to"));
    }

    #[test]
    fn micros_constants_are_consistent() {
        assert_eq!(MICROS_PER_HOUR, 3_600_000_000);
        assert_eq!(MICROS_PER_MIN * 60, MICROS_PER_HOUR);
    }
}
