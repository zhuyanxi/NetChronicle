//! Append-only bitemporal version chains with anchor + delta compression.
//!
//! # Representation
//!
//! A chain is a `Vec<Version>` sorted by `(vt_from, commit_seq)`. Every version
//! carries the valid-time instant at which the fact became true and the
//! transaction sequence at which it was recorded. Nothing is ever rewritten:
//! the *end* of a version is derived on read as
//!
//! ```text
//! end(i, tx) = min( explicit_vt_to(i),
//!                   vt_from(next version j > i with commit_seq(j) <= tx) )
//! ```
//!
//! That single rule is what makes the engine genuinely bitemporal *without* an
//! undo log:
//!
//! * a backfill inserted in the middle of the chain automatically truncates
//!   the version it lands inside, for readers at `tx >= commit(backfill)`;
//! * a reader at an *older* `tx` cannot see the backfill, so the older version
//!   still looks open-ended, which is historically correct;
//! * `DIFF` never has to reason about tombstones.
//!
//! # Anchor + delta
//!
//! Storing a full property map per version is fine for structure changes but
//! wasteful for the common case where a single attribute moved. Versions are
//! therefore encoded as either a [`VersionBody::Anchor`] (full snapshot) or a
//! [`VersionBody::Patch`] (ops against the previous version). Every
//! `anchor_stride` versions an anchor is emitted, bounding reconstruction cost
//! to O(stride). This mirrors the anchor/delta strategy used by AeonG and
//! AletheiaDB, but because our chains are per-entity rather than per-database
//! the stride can stay small (8 by default) and reconstruction is a handful of
//! map operations instead of a page read.

use crate::error::{NcError, NcResult};
use crate::model::{apply_ops, diff_props, PropOp, Props, Tick};

/// Default number of delta versions between two anchors.
pub const DEFAULT_ANCHOR_STRIDE: u32 = 8;

/// How a version materialises its properties.
#[derive(Debug, Clone, PartialEq)]
pub enum VersionBody {
    /// Full property snapshot.
    Anchor(Props),
    /// Incremental change against the previous version.
    Patch(Vec<PropOp>),
    /// The entity/relation stopped existing at `vt_from`.
    Absent,
}

impl VersionBody {
    /// True when the version represents a disappearance.
    #[inline]
    pub fn is_absent(&self) -> bool {
        matches!(self, VersionBody::Absent)
    }

    /// True when reconstructing this version requires no earlier version.
    ///
    /// An [`VersionBody::Absent`] marker is also an anchor boundary: it carries
    /// the empty state and reconstruction stops there. Callers that count
    /// *full snapshots* must use [`Self::is_full_snapshot`] instead, because an
    /// absence marker is not a snapshot of any properties.
    #[inline]
    pub fn is_anchor(&self) -> bool {
        !matches!(self, VersionBody::Patch(_))
    }

    /// True only for a full property snapshot ([`VersionBody::Anchor`]).
    ///
    /// Disappearance markers (`Absent`) are anchor boundaries for
    /// reconstruction but are **not** full snapshots and must not be counted
    /// as such in statistics.
    #[inline]
    pub fn is_full_snapshot(&self) -> bool {
        matches!(self, VersionBody::Anchor(_))
    }

    /// True for an incremental property patch ([`VersionBody::Patch`]).
    #[inline]
    pub fn is_patch(&self) -> bool {
        matches!(self, VersionBody::Patch(_))
    }
}

/// One immutable version inside a chain.
#[derive(Debug, Clone, PartialEq)]
pub struct Version {
    /// Valid time at which this version becomes true.
    pub vt_from: Tick,
    /// Caller supplied end of validity, if any.
    pub vt_to_explicit: Option<Tick>,
    /// Transaction sequence that recorded this version.
    pub commit_seq: u64,
    /// Wall clock of the recording.
    pub ingest_ts: Tick,
    /// Index of the anchor this version reconstructs from (itself for anchors).
    pub anchor_idx: u32,
    /// Encoded payload.
    pub body: VersionBody,
}

impl Version {
    /// Builds a version with an explicit payload.
    pub fn new(
        vt_from: Tick,
        vt_to_explicit: Option<Tick>,
        commit_seq: u64,
        ingest_ts: Tick,
        body: VersionBody,
    ) -> Self {
        Version {
            vt_from,
            vt_to_explicit,
            commit_seq,
            ingest_ts,
            anchor_idx: 0,
            body,
        }
    }
}

/// A resolved read against a chain.
#[derive(Debug, Clone)]
pub struct VersionView {
    /// Index inside the chain.
    pub index: usize,
    /// Start of the resolved valid interval.
    pub vt_from: Tick,
    /// End of the resolved valid interval (as believed at the queried tx time).
    pub vt_to: Option<Tick>,
    /// Commit sequence that recorded the version.
    pub commit_seq: u64,
    /// Wall clock of the recording.
    pub ingest_ts: Tick,
    /// False when the version is a disappearance marker.
    pub present: bool,
    /// Materialised properties (empty when `present == false`).
    pub props: Props,
}

/// Append-only, anchor+delta compressed version chain.
#[derive(Debug, Clone)]
pub struct VersionChain {
    versions: Vec<Version>,
    anchor_stride: u32,
}

impl VersionChain {
    /// Creates an empty chain.
    pub fn new(anchor_stride: u32) -> Self {
        VersionChain {
            versions: Vec::new(),
            anchor_stride: anchor_stride.max(1),
        }
    }

    /// Number of versions.
    #[inline]
    pub fn len(&self) -> usize {
        self.versions.len()
    }

    /// True when the chain has no versions.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.versions.is_empty()
    }

    /// Direct access to the backing versions.
    #[inline]
    pub fn versions(&self) -> &[Version] {
        &self.versions
    }

    /// Anchor stride used by this chain.
    #[inline]
    pub fn anchor_stride(&self) -> u32 {
        self.anchor_stride
    }

    /// Earliest `vt_from` recorded.
    pub fn first_ts(&self) -> Option<Tick> {
        self.versions.first().map(|v| v.vt_from)
    }

    /// Latest `vt_from` recorded.
    pub fn last_ts(&self) -> Option<Tick> {
        self.versions.last().map(|v| v.vt_from)
    }

    /// Highest commit sequence recorded.
    pub fn last_commit(&self) -> u64 {
        self.versions.last().map(|v| v.commit_seq).unwrap_or(0)
    }

    /// Number of true full-snapshot versions (used by the compression report
    /// in `/v1/stats`).
    ///
    /// Disappearance markers are anchor boundaries for reconstruction
    /// ([`VersionBody::is_anchor`]) but are not counted here; see [`Self::absent_count`].
    pub fn anchor_count(&self) -> usize {
        self.versions
            .iter()
            .filter(|v| v.body.is_full_snapshot())
            .count()
    }

    /// Number of incremental patch versions.
    pub fn delta_count(&self) -> usize {
        self.versions.iter().filter(|v| v.body.is_patch()).count()
    }

    /// Number of explicit disappearance markers.
    pub fn absent_count(&self) -> usize {
        self.versions.iter().filter(|v| v.body.is_absent()).count()
    }

    /// Reconstructs the materialised state of version `idx`.
    ///
    /// Returns `None` when the version marks the object as absent.
    pub fn state_at(&self, idx: usize) -> Option<Props> {
        let v = self.versions.get(idx)?;
        if v.body.is_absent() {
            return None;
        }
        let anchor = v.anchor_idx as usize;
        let mut props = match &self.versions[anchor].body {
            VersionBody::Anchor(p) => p.clone(),
            VersionBody::Absent => Props::new(),
            // Invariant: an anchor_idx never points at a patch. Guard anyway so
            // a corrupt chain degrades to an empty state instead of panicking.
            VersionBody::Patch(_) => Props::new(),
        };
        for version in &self.versions[(anchor + 1)..=idx] {
            match &version.body {
                VersionBody::Patch(ops) => apply_ops(&mut props, ops),
                VersionBody::Anchor(p) => props = p.clone(),
                VersionBody::Absent => props.clear(),
            }
        }
        Some(props)
    }

    /// Index of the first version after `idx` visible at `tx`.
    fn next_committed(&self, idx: usize, tx: u64) -> Option<usize> {
        self.versions
            .iter()
            .enumerate()
            .skip(idx + 1)
            .find(|(_, v)| v.commit_seq <= tx)
            .map(|(i, _)| i)
    }

    /// Derives the effective end of version `idx` as believed at `tx`.
    pub fn effective_end(&self, idx: usize, tx: u64) -> Option<Tick> {
        let explicit = self.versions[idx].vt_to_explicit;
        match self.next_committed(idx, tx) {
            Some(next) => {
                let boundary = self.versions[next].vt_from;
                Some(match explicit {
                    Some(e) => e.min(boundary),
                    None => boundary,
                })
            }
            None => explicit,
        }
    }

    /// Resolves the state of this chain at valid time `vt`, as believed at
    /// transaction time `tx` (`None` = latest belief).
    pub fn as_of(&self, vt: Tick, tx: Option<u64>) -> Option<VersionView> {
        let tx = tx.unwrap_or(u64::MAX);
        let upper = self.versions.partition_point(|v| v.vt_from <= vt);
        if upper == 0 {
            return None;
        }
        let mut idx = None;
        for i in (0..upper).rev() {
            if self.versions[i].commit_seq <= tx {
                idx = Some(i);
                break;
            }
        }
        let idx = idx?;
        let end = self.effective_end(idx, tx);
        if let Some(e) = end {
            if e <= vt {
                return None;
            }
        }
        let v = &self.versions[idx];
        // A disappearance marker means the object did not exist at vt, so the
        // point read has no answer. Use intervals_in to observe gaps.
        if v.body.is_absent() {
            return None;
        }
        Some(VersionView {
            index: idx,
            vt_from: v.vt_from,
            vt_to: end,
            commit_seq: v.commit_seq,
            ingest_ts: v.ingest_ts,
            present: true,
            props: self.state_at(idx).unwrap_or_default(),
        })
    }

    /// Every positive-length resolved interval of this chain at `tx`, in
    /// valid-time order.
    ///
    /// Disappearance markers are included (`present == false`). Zero-length
    /// intervals are not observable and are omitted: a same-`vt_from`
    /// correction overwrites its predecessor at the same valid instant (the
    /// predecessor's derived end equals its start), and an explicit
    /// `valid_to == valid_from` is empty by definition. At an older `tx` that
    /// hides the later correction, the predecessor is positive-length again
    /// and is returned.
    fn resolved_intervals(&self, tx: Option<u64>) -> Vec<VersionView> {
        let tx = tx.unwrap_or(u64::MAX);
        let mut out = Vec::new();
        for i in 0..self.versions.len() {
            if self.versions[i].commit_seq > tx {
                continue;
            }
            let end = self.effective_end(i, tx);
            let start = self.versions[i].vt_from;
            if end.is_some_and(|e| e <= start) {
                continue;
            }
            let v = &self.versions[i];
            out.push(VersionView {
                index: i,
                vt_from: start,
                vt_to: end,
                commit_seq: v.commit_seq,
                ingest_ts: v.ingest_ts,
                present: !v.body.is_absent(),
                props: if v.body.is_absent() {
                    Props::new()
                } else {
                    self.state_at(i).unwrap_or_default()
                },
            });
        }
        out
    }

    /// Every positive-length resolved interval of this chain that overlaps
    /// `[from, to)`, ordered by valid time.
    ///
    /// Overlap is half-open: an interval ending exactly at `from` or starting
    /// exactly at `to` does not overlap. Zero-length versions (same-`vt_from`
    /// corrections, explicit empty intervals) are omitted. A disappearance
    /// marker yields a view with `present == false` so callers can report that
    /// the entity was absent during this window rather than silently omitting
    /// it.
    pub fn intervals_in(&self, from: Tick, to: Tick, tx: Option<u64>) -> Vec<VersionView> {
        self.resolved_intervals(tx)
            .into_iter()
            .filter(|v| v.vt_from < to && v.vt_to.is_none_or(|e| e > from))
            .collect()
    }

    /// Every positive-length present interval of this chain at `tx`, ordered by
    /// valid time. Disappearance markers and zero-length versions are omitted.
    ///
    /// Used to derive effective edge intervals for DURING: the union of these
    /// intervals is the set of valid times at which the entity exists.
    pub fn present_intervals(&self, tx: Option<u64>) -> Vec<VersionView> {
        self.resolved_intervals(tx)
            .into_iter()
            .filter(|v| v.present)
            .collect()
    }

    /// Cheap span check used to skip chains that cannot intersect a window.
    pub fn intersects(&self, from: Tick, to: Tick) -> bool {
        let Some(first) = self.first_ts() else {
            return false;
        };
        let last_end = self.versions.last().and_then(|v| v.vt_to_explicit);
        first < to && last_end.is_none_or(|e| e > from)
    }

    /// Inserts a new version, keeping the chain sorted and re-anchoring the
    /// tail when the insert lands in the middle.
    ///
    /// `props` is `None` for an absence marker.
    pub fn insert(
        &mut self,
        vt_from: Tick,
        vt_to_explicit: Option<Tick>,
        commit_seq: u64,
        ingest_ts: Tick,
        props: Option<Props>,
    ) -> NcResult<usize> {
        if let Some(to) = vt_to_explicit {
            if to < vt_from {
                return Err(NcError::Invalid(format!(
                    "vt_to {to} precedes vt_from {vt_from}"
                )));
            }
        }

        // Insertion point: after every version with an equal-or-earlier start.
        let pos = self
            .versions
            .partition_point(|v| (v.vt_from, v.commit_seq) <= (vt_from, commit_seq));

        if pos == self.versions.len() {
            self.append_tail(vt_from, vt_to_explicit, commit_seq, ingest_ts, props);
            return Ok(pos);
        }

        // Middle insert: capture the materialised target of every version from
        // the insertion point onward, before the chain shifts, then re-encode
        // the whole tail.
        let targets: Vec<Option<Props>> = (pos..self.versions.len())
            .map(|i| self.state_at(i))
            .collect();

        self.versions.insert(
            pos,
            Version {
                vt_from,
                vt_to_explicit,
                commit_seq,
                ingest_ts,
                anchor_idx: pos as u32,
                body: VersionBody::Absent,
            },
        );
        self.rebuild_tail(pos, props, targets);
        Ok(pos)
    }

    fn append_tail(
        &mut self,
        vt_from: Tick,
        vt_to_explicit: Option<Tick>,
        commit_seq: u64,
        ingest_ts: Tick,
        props: Option<Props>,
    ) {
        let idx = self.versions.len();
        let (body, anchor_idx) = match props {
            None => (VersionBody::Absent, idx as u32),
            Some(p) => {
                let need_anchor = match self.versions.last() {
                    None => true,
                    Some(last) => {
                        let since = idx as u32 - last.anchor_idx;
                        last.body.is_absent() || since >= self.anchor_stride
                    }
                };
                if need_anchor {
                    (VersionBody::Anchor(p), idx as u32)
                } else {
                    let prev = self.state_at(idx - 1).unwrap_or_default();
                    // A no-op diff still produces a version: it is a valid-time
                    // marker for a structure-neutral observation (the metric-only
                    // case), and recording it costs one empty op list.
                    let ops = diff_props(&prev, &p).unwrap_or_default();
                    (VersionBody::Patch(ops), self.versions[idx - 1].anchor_idx)
                }
            }
        };
        self.versions.push(Version {
            vt_from,
            vt_to_explicit,
            commit_seq,
            ingest_ts,
            anchor_idx,
            body,
        });
    }

    /// Re-encodes every version from the insertion point onward.
    ///
    /// `new_target` is the materialised state of the version just inserted;
    /// `targets` holds the pre-insertion materialised state of the versions
    /// that used to follow it.
    fn rebuild_tail(&mut self, pos: usize, new_target: Option<Props>, targets: Vec<Option<Props>>) {
        let base_anchor = if pos == 0 {
            0
        } else {
            self.versions[pos - 1].anchor_idx as usize
        };

        let mut current = new_target;
        {
            let v = &mut self.versions[pos];
            match &current {
                None => {
                    v.body = VersionBody::Absent;
                    v.anchor_idx = pos as u32;
                }
                Some(p) => {
                    v.body = VersionBody::Anchor(p.clone());
                    v.anchor_idx = pos as u32;
                }
            }
        }
        let mut anchors_since = if current.is_none() {
            0
        } else {
            self.anchor_stride.saturating_sub(1)
        };

        for (offset, old_view) in targets.into_iter().enumerate() {
            let i = pos + 1 + offset;
            if i >= self.versions.len() {
                break;
            }
            match old_view {
                None => {
                    self.versions[i].body = VersionBody::Absent;
                    self.versions[i].anchor_idx = i as u32;
                    current = None;
                    anchors_since = 0;
                }
                Some(p) => {
                    anchors_since += 1;
                    let need_anchor = current.is_none() || anchors_since > self.anchor_stride;
                    if need_anchor {
                        self.versions[i].body = VersionBody::Anchor(p.clone());
                        self.versions[i].anchor_idx = i as u32;
                        anchors_since = 0;
                    } else {
                        let prev = current.as_ref().cloned().unwrap_or_default();
                        let ops = diff_props(&prev, &p).unwrap_or_default();
                        self.versions[i].body = VersionBody::Patch(ops);
                        self.versions[i].anchor_idx = base_anchor as u32;
                    }
                    current = Some(p);
                }
            }
        }
    }

    /// Rebuilds a chain from recovered versions.
    pub fn restore(versions: Vec<Version>, anchor_stride: u32) -> Self {
        let mut chain = VersionChain {
            versions,
            anchor_stride: anchor_stride.max(1),
        };
        chain.repair_indices();
        chain
    }

    /// Recomputes anchor links so a hand-built chain is still readable.
    fn repair_indices(&mut self) {
        let mut last_anchor = 0usize;
        for i in 0..self.versions.len() {
            if self.versions[i].body.is_anchor() {
                last_anchor = i;
                self.versions[i].anchor_idx = i as u32;
            } else if i > 0 {
                let prev = self.versions[i - 1].anchor_idx as usize;
                self.versions[i].anchor_idx = if prev >= i {
                    last_anchor as u32
                } else {
                    prev as u32
                };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::PropValue;

    fn p(pairs: &[(&str, &str)]) -> Props {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), PropValue::Str(v.to_string())))
            .collect()
    }

    fn s(v: &str) -> PropValue {
        PropValue::Str(v.to_string())
    }

    #[test]
    fn append_and_as_of() {
        let mut c = VersionChain::new(4);
        c.insert(100, None, 1, 100, Some(p(&[("state", "a")])))
            .unwrap();
        c.insert(200, None, 2, 200, Some(p(&[("state", "b")])))
            .unwrap();
        c.insert(300, None, 3, 300, Some(p(&[("state", "c")])))
            .unwrap();

        assert_eq!(c.as_of(100, None).unwrap().props["state"], s("a"));
        assert_eq!(c.as_of(199, None).unwrap().props["state"], s("a"));
        assert_eq!(c.as_of(200, None).unwrap().props["state"], s("b"));
        assert_eq!(c.as_of(299, None).unwrap().props["state"], s("b"));
        assert_eq!(c.as_of(9999, None).unwrap().props["state"], s("c"));
        assert!(c.as_of(99, None).is_none());
    }

    #[test]
    fn transaction_time_hides_later_versions() {
        let mut c = VersionChain::new(4);
        c.insert(100, None, 1, 100, Some(p(&[("v", "1")]))).unwrap();
        c.insert(200, None, 2, 200, Some(p(&[("v", "2")]))).unwrap();

        let v = c.as_of(9999, Some(1)).unwrap();
        assert_eq!(v.props["v"], s("1"));
        assert_eq!(v.vt_to, None);

        let v1 = c.as_of(150, Some(2)).unwrap();
        assert_eq!(v1.vt_to, Some(200));
    }

    #[test]
    fn absence_marker_closes_interval() {
        let mut c = VersionChain::new(4);
        c.insert(100, None, 1, 100, Some(p(&[("v", "1")]))).unwrap();
        c.insert(200, None, 2, 200, None).unwrap();

        assert!(c.as_of(150, None).is_some());
        assert!(c.as_of(250, None).is_none());
    }

    #[test]
    fn recreate_after_absence() {
        let mut c = VersionChain::new(4);
        c.insert(100, None, 1, 100, Some(p(&[("gen", "1")])))
            .unwrap();
        c.insert(200, None, 2, 200, None).unwrap();
        c.insert(300, None, 3, 300, Some(p(&[("gen", "2")])))
            .unwrap();

        assert_eq!(c.as_of(150, None).unwrap().props["gen"], s("1"));
        assert!(c.as_of(250, None).is_none());
        assert_eq!(c.as_of(350, None).unwrap().props["gen"], s("2"));
    }

    #[test]
    fn middle_insert_truncates_earlier_version() {
        let mut c = VersionChain::new(4);
        c.insert(100, None, 1, 100, Some(p(&[("v", "a")]))).unwrap();
        c.insert(300, None, 3, 300, Some(p(&[("v", "c")]))).unwrap();
        c.insert(200, None, 4, 200, Some(p(&[("v", "b")]))).unwrap();

        assert_eq!(c.as_of(150, None).unwrap().props["v"], s("a"));
        assert_eq!(c.as_of(250, None).unwrap().props["v"], s("b"));
        assert_eq!(c.as_of(350, None).unwrap().props["v"], s("c"));
        assert_eq!(c.as_of(250, Some(3)).unwrap().props["v"], s("a"));
    }

    #[test]
    fn anchors_bounded_reconstruction() {
        let mut c = VersionChain::new(3);
        for i in 0..12 {
            let n = i.to_string();
            c.insert(100 * i, None, i as u64 + 1, 100 * i, Some(p(&[("n", &n)])))
                .unwrap();
        }
        assert_eq!(c.anchor_count(), 4, "12 versions with stride 3");
        assert_eq!(c.delta_count(), 8);
        assert_eq!(c.as_of(1100, None).unwrap().props["n"], s("11"));
    }

    #[test]
    fn anchors_exclude_absence_markers_and_reconstruction_still_works() {
        let mut c = VersionChain::new(2);
        // anchor, patch, absent marker, anchor, patch
        c.insert(100, None, 1, 100, Some(p(&[("gen", "1")])))
            .unwrap();
        c.insert(200, None, 2, 200, Some(p(&[("gen", "1"), ("v", "2")])))
            .unwrap();
        c.insert(300, None, 3, 300, None).unwrap();
        c.insert(400, None, 4, 400, Some(p(&[("gen", "2")])))
            .unwrap();
        c.insert(500, None, 5, 500, Some(p(&[("gen", "2"), ("v", "3")])))
            .unwrap();

        assert_eq!(c.len(), 5);
        assert_eq!(c.anchor_count(), 2, "only Anchor bodies are full snapshots");
        assert_eq!(c.delta_count(), 2, "only Patch bodies are deltas");
        assert_eq!(c.absent_count(), 1);

        // The absence marker still terminates reconstruction at an empty state.
        assert!(c.versions()[2].body.is_absent());
        assert!(c.versions()[2].body.is_anchor());
        assert!(!c.versions()[2].body.is_full_snapshot());
        assert_eq!(c.as_of(250, None).unwrap().props["gen"], s("1"));
        assert!(c.as_of(350, None).is_none());
        assert_eq!(c.as_of(450, None).unwrap().props["gen"], s("2"));
        assert_eq!(c.as_of(550, None).unwrap().props["v"], s("3"));

        let restored = VersionChain::restore(c.versions().to_vec(), 2);
        assert_eq!(restored.anchor_count(), 2);
        assert_eq!(restored.delta_count(), 2);
        assert_eq!(restored.absent_count(), 1);
        assert_eq!(restored.as_of(550, None).unwrap().props["v"], s("3"));
    }

    #[test]
    fn intervals_in_reports_window_overlap() {
        let mut c = VersionChain::new(4);
        c.insert(100, None, 1, 100, Some(p(&[("v", "a")]))).unwrap();
        c.insert(200, None, 2, 200, Some(p(&[("v", "b")]))).unwrap();
        c.insert(300, None, 3, 300, Some(p(&[("v", "c")]))).unwrap();

        let views = c.intervals_in(150, 350, None);
        assert_eq!(views.len(), 3);
        assert_eq!(views[0].vt_to, Some(200));
        assert_eq!(views[2].vt_to, None);
    }

    #[test]
    fn same_vt_from_correction_skips_zero_length_predecessor() {
        let mut c = VersionChain::new(4);
        c.insert(100, None, 1, 100, Some(p(&[("v", "old")])))
            .unwrap();
        c.insert(100, None, 2, 100, Some(p(&[("v", "new")])))
            .unwrap();
        c.insert(200, None, 3, 200, Some(p(&[("v", "later")])))
            .unwrap();

        let views = c.intervals_in(0, 300, None);
        assert_eq!(views.len(), 2, "zero-length predecessor must be skipped");
        assert_eq!((views[0].vt_from, views[0].vt_to), (100, Some(200)));
        assert_eq!(views[0].props["v"], s("new"));
        assert_eq!((views[1].vt_from, views[1].vt_to), (200, None));
        assert_eq!(views[1].props["v"], s("later"));

        // Before the correction was committed, the older version is the
        // positive-length truth and the correction is invisible.
        let old = c.intervals_in(0, 300, Some(1));
        assert_eq!(old.len(), 1);
        assert_eq!(old[0].props["v"], s("old"));
        assert_eq!(old[0].vt_to, None);
        assert_eq!(c.as_of(150, Some(1)).unwrap().props["v"], s("old"));
        assert_eq!(c.as_of(150, None).unwrap().props["v"], s("new"));

        let present = c.present_intervals(None);
        assert_eq!(present.len(), 2);
        assert!(present
            .iter()
            .all(|v| v.present && v.vt_to.is_none_or(|e| e > v.vt_from)));
    }

    #[test]
    fn explicit_zero_length_interval_is_not_observable() {
        let mut c = VersionChain::new(4);
        c.insert(100, Some(200), 1, 100, Some(p(&[("v", "a")])))
            .unwrap();
        c.insert(200, Some(200), 2, 200, Some(p(&[("v", "empty")])))
            .unwrap();

        assert!(c.intervals_in(200, 300, None).is_empty());
        assert!(c.as_of(200, None).is_none());
        let views = c.intervals_in(0, 300, None);
        assert_eq!(views.len(), 1);
        assert_eq!(views[0].props["v"], s("a"));
        assert_eq!(views[0].vt_to, Some(200));
        assert!(c.present_intervals(None).iter().all(|v| v.vt_from < 200));
    }

    #[test]
    fn intervals_in_uses_half_open_window_boundaries() {
        let mut c = VersionChain::new(4);
        c.insert(100, None, 1, 100, Some(p(&[("v", "a")]))).unwrap();
        c.insert(200, None, 2, 200, Some(p(&[("v", "b")]))).unwrap();
        c.insert(300, Some(400), 3, 300, Some(p(&[("v", "c")])))
            .unwrap();

        assert!(c.intervals_in(0, 100, None).is_empty());
        assert_eq!(c.intervals_in(100, 200, None)[0].props["v"], s("a"));
        assert_eq!(c.intervals_in(200, 300, None)[0].props["v"], s("b"));
        assert_eq!(c.intervals_in(300, 400, None)[0].props["v"], s("c"));
        assert!(c.intervals_in(400, 500, None).is_empty());
        assert!(c.intervals_in(100, 101, None).len() == 1);
        assert_eq!(c.intervals_in(150, 200, None).len(), 1);
        assert_eq!(c.intervals_in(150, 250, None).len(), 2);
    }

    #[test]
    fn explicit_end_is_honoured() {
        let mut c = VersionChain::new(4);
        c.insert(100, Some(150), 1, 100, Some(p(&[("v", "a")])))
            .unwrap();
        assert!(c.as_of(149, None).is_some());
        assert!(c.as_of(150, None).is_none());
    }

    #[test]
    fn invalid_interval_rejected() {
        let mut c = VersionChain::new(4);
        assert!(c
            .insert(200, Some(100), 1, 200, Some(p(&[("v", "a")])))
            .is_err());
    }

    #[test]
    fn no_op_version_is_still_recorded() {
        let mut c = VersionChain::new(4);
        c.insert(100, None, 1, 100, Some(p(&[("v", "a")]))).unwrap();
        c.insert(200, None, 2, 200, Some(p(&[("v", "a")]))).unwrap();
        assert_eq!(c.len(), 2);
        match &c.versions()[1].body {
            VersionBody::Patch(ops) => assert!(ops.is_empty()),
            other => panic!("expected empty patch, got {other:?}"),
        }
    }

    #[test]
    fn restore_repairs_anchor_links() {
        let mut c = VersionChain::new(4);
        for i in 0..6 {
            let n = i.to_string();
            c.insert(100 * i, None, i as u64 + 1, 100 * i, Some(p(&[("n", &n)])))
                .unwrap();
        }
        let versions = c.versions().to_vec();
        let restored = VersionChain::restore(versions, 4);
        assert_eq!(restored.as_of(500, None).unwrap().props["n"], s("5"));
        assert_eq!(restored.len(), 6);
    }
}
