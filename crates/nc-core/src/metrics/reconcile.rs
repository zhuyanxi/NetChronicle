//! Startup reconciliation between metric segment files, their recovery
//! sidecars and the SQLite catalog.
//!
//! Segments are written before their catalog rows, and a durable sidecar next
//! to each in-flight segment carries the owner/metric mapping. A crash can
//! therefore leave:
//!
//! * a valid file with no segment row (imported from the catalog mapping or,
//!   if the metadata write failed too, rebuilt from the sidecar);
//! * a corrupt/unmappable file (quarantined and surfaced as a health issue);
//! * a catalog row whose file is gone (removed and surfaced as a health issue);
//! * an orphan sidecar whose file was never published (removed and surfaced).
//!
//! Nothing is silently ignored: every repair or quarantine is counted in
//! [`MetricRecovery`], logged, and exposed through `/v1/health`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::db::{Catalog, MetricRecovery, SegmentRow, SeriesRow};
use crate::error::{NcError, NcResult};
use crate::metrics::segment::{self, SegmentInfo, SegmentMeta};
use crate::metrics::sidecar::{self, SidecarFile};

/// Reconciled state handed back to `Database::open`.
pub(crate) struct ReconciledMetrics {
    pub symbols: Vec<String>,
    pub series: Vec<SeriesRow>,
    pub segments: Vec<(SegmentMeta, SegmentInfo)>,
    pub next_segment_min: u64,
    pub report: MetricRecovery,
}

struct ReconcileState<'a> {
    data_dir: &'a Path,
    catalog: &'a dyn Catalog,
    series_by_id: HashMap<u64, SeriesRow>,
    catalog_segments: HashMap<u64, SegmentRow>,
    sidecars: HashMap<u64, PathBuf>,
    retain_sidecars: bool,
    processed_paths: HashSet<PathBuf>,
    seen_segment_ids: HashSet<u64>,
    valid: Vec<(SegmentMeta, SegmentInfo)>,
    report: MetricRecovery,
    issues: Vec<String>,
    max_seen: u64,
}

impl ReconcileState<'_> {
    fn handle_file(&mut self, path: &Path, expected_id: Option<u64>) -> NcResult<()> {
        let key = path_key(path);
        if !self.processed_paths.insert(key) {
            return Ok(());
        }
        self.report.scanned_files += 1;
        if let Some(id) = expected_id {
            self.max_seen = self.max_seen.max(id);
        }

        let info = match segment::inspect(path) {
            Ok(info) => info,
            Err(err) => {
                self.issues.push(format!(
                    "segment file {} is corrupt or unreadable: {err}",
                    path.display()
                ));
                if let Some(id) = expected_id {
                    if self.catalog_segments.contains_key(&id) {
                        self.drop_catalog_row(id, true);
                    }
                    self.discard_sidecar(id);
                }
                self.quarantine(path);
                return Ok(());
            }
        };
        self.max_seen = self.max_seen.max(info.id);

        if let Some(expected) = expected_id {
            if expected != info.id {
                self.issues.push(format!(
                    "segment file {} header id {} does not match expected segment id {expected}",
                    path.display(),
                    info.id
                ));
                if self.catalog_segments.contains_key(&expected) {
                    self.drop_catalog_row(expected, true);
                }
                self.discard_sidecar(expected);
                self.quarantine(path);
                return Ok(());
            }
        }

        if self.seen_segment_ids.contains(&info.id) {
            self.issues.push(format!(
                "duplicate segment id {} in files: {}",
                info.id,
                path.display()
            ));
            if self.catalog_segments.contains_key(&info.id) {
                self.drop_catalog_row(info.id, true);
            }
            self.discard_sidecar(info.id);
            self.quarantine(path);
            return Ok(());
        }

        let mut mapping_error: Option<String> = None;
        for block in &info.series {
            match self.series_by_id.get(&block.series_id) {
                Some(row) if row.metric == block.metric_id => {}
                Some(row) => {
                    mapping_error = Some(format!(
                        "segment {} series {} metric mismatch: file has {}, catalog has {}",
                        info.id, block.series_id, block.metric_id, row.metric
                    ));
                    break;
                }
                None => {
                    mapping_error = Some(format!(
                        "segment {} references unknown series {} (missing from metric catalog)",
                        info.id, block.series_id
                    ));
                    break;
                }
            }
        }
        if let Some(err) = mapping_error {
            self.issues.push(err);
            if self.catalog_segments.contains_key(&info.id) {
                self.drop_catalog_row(info.id, true);
            }
            self.discard_sidecar(info.id);
            self.quarantine(path);
            return Ok(());
        }

        let mut series_ids: Vec<u64> = info.series.iter().map(|b| b.series_id).collect();
        series_ids.sort_unstable();
        let rel_path = relative_path(self.data_dir, path);
        let file_row = SegmentRow {
            id: info.id,
            path: rel_path,
            start: info.start,
            end: info.end,
            bytes: info.bytes,
            series: series_ids.clone(),
        };
        let meta = SegmentMeta {
            id: info.id,
            path: path.to_path_buf(),
            start: info.start,
            end: info.end,
            series: series_ids.clone(),
            bytes: info.bytes,
        };

        if let Some(row) = self.catalog_segments.remove(&info.id) {
            let mut row_series = row.series.clone();
            row_series.sort_unstable();
            let matches = row.path == file_row.path
                && row.start == file_row.start
                && row.end == file_row.end
                && row.bytes == file_row.bytes
                && row_series == series_ids;
            if !matches {
                match self.catalog.save_segment(&file_row) {
                    Ok(()) => self.report.repaired_segment_rows += 1,
                    Err(err) => self.issues.push(format!(
                        "segment {} catalog metadata repair failed: {err}",
                        info.id
                    )),
                }
            }
        } else {
            // Valid orphan: symbols/series rows are present (or were rebuilt
            // from the sidecar above), so the file can be imported.
            match self.catalog.save_segment(&file_row) {
                Ok(()) => self.report.imported_orphans += 1,
                Err(err) => self.issues.push(format!(
                    "orphan segment {} could not be added to the catalog: {err}",
                    info.id
                )),
            }
        }

        self.consume_sidecar(info.id);
        self.seen_segment_ids.insert(info.id);
        self.valid.push((meta, info));
        Ok(())
    }

    fn consume_sidecar(&mut self, id: u64) {
        if let Some(path) = self.sidecars.remove(&id) {
            if !self.retain_sidecars {
                sidecar::remove(&path);
                self.report.sidecars_recovered += 1;
            }
        }
    }

    fn discard_sidecar(&mut self, id: u64) {
        if let Some(path) = self.sidecars.remove(&id) {
            sidecar::remove(&path);
        }
    }

    fn drop_catalog_row(&mut self, id: u64, corrupt: bool) {
        self.catalog_segments.remove(&id);
        if corrupt {
            self.report.removed_corrupt_rows += 1;
        } else {
            self.report.removed_missing_rows += 1;
        }
        if let Err(err) = self.catalog.delete_segment(id) {
            self.issues.push(format!(
                "could not delete dangling catalog row for segment {id}: {err}"
            ));
        }
    }

    fn quarantine(&mut self, path: &Path) {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("segment");
        let mut target = path.with_file_name(format!("{name}.corrupt"));
        let mut suffix = 1u32;
        while target.exists() {
            target = path.with_file_name(format!("{name}.corrupt.{suffix}"));
            suffix += 1;
        }
        match std::fs::rename(path, &target) {
            Ok(()) => {
                self.report.quarantined_files += 1;
                self.issues.push(format!(
                    "quarantined segment file {} -> {}",
                    path.display(),
                    target.display()
                ));
            }
            Err(err) => self.issues.push(format!(
                "failed to quarantine segment file {}: {err}",
                path.display()
            )),
        }
    }
}

/// Reconciles the catalog and the metrics directory when a catalog is present.
pub(crate) fn reconcile(
    data_dir: &Path,
    metrics_dir: &Path,
    catalog: &dyn Catalog,
    symbols: Vec<String>,
    series_rows: Vec<SeriesRow>,
    segment_rows: Vec<SegmentRow>,
) -> NcResult<ReconciledMetrics> {
    let mut issues: Vec<String> = Vec::new();
    let mut report = MetricRecovery {
        catalog_segments: segment_rows.len(),
        ..Default::default()
    };

    // 1. Scan the metrics directory: remove stale temp files, classify
    //    segment files and sidecars.
    std::fs::create_dir_all(metrics_dir)
        .map_err(|e| NcError::io(metrics_dir.display().to_string(), e))?;
    let mut names: Vec<(String, PathBuf)> = Vec::new();
    for entry in std::fs::read_dir(metrics_dir)
        .map_err(|e| NcError::io(metrics_dir.display().to_string(), e))?
    {
        let entry = entry.map_err(|e| NcError::io(metrics_dir.display().to_string(), e))?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        names.push((entry.file_name().to_string_lossy().to_string(), path));
    }
    names.sort_by(|a, b| a.0.cmp(&b.0));

    let mut disk: Vec<(Option<u64>, PathBuf)> = Vec::new();
    let mut sidecar_paths: HashMap<u64, PathBuf> = HashMap::new();
    let mut max_sidecar_id = 0u64;
    for (name, path) in names {
        if name.ends_with(".tmp") {
            match std::fs::remove_file(&path) {
                Ok(()) => report.stale_temps_removed += 1,
                Err(err) => issues.push(format!(
                    "could not remove stale temp file {}: {err}",
                    path.display()
                )),
            }
            continue;
        }
        if let Some(id) = sidecar::parse_sidecar_id(&name) {
            max_sidecar_id = max_sidecar_id.max(id);
            sidecar_paths.insert(id, path);
            continue;
        }
        if name.ends_with(".ncm") {
            // A canonical filename gives the expected id even if the header is
            // corrupt; for any other *.ncm name, recover the id from a valid
            // header so foreign/renamed segments are reconciled instead of
            // silently ignored.
            let expected = parse_segment_filename(&name)
                .or_else(|| segment::inspect(&path).ok().map(|i| i.id));
            disk.push((expected, path));
        }
    }
    disk.sort_by(|(a_id, a_path), (b_id, b_path)| {
        let a_canonical = a_path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(parse_segment_filename)
            .is_some();
        let b_canonical = b_path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(parse_segment_filename)
            .is_some();
        a_id.unwrap_or(u64::MAX)
            .cmp(&b_id.unwrap_or(u64::MAX))
            .then_with(|| b_canonical.cmp(&a_canonical))
            .then_with(|| a_path.cmp(b_path))
    });
    let disk_ids: HashSet<u64> = disk.iter().filter_map(|(id, _)| *id).collect();

    // 2. Load sidecars for existing segment files. Orphan/unreadable sidecars
    //    are removed and reported; valid ones feed the metadata rebuild.
    let mut sidecar_data: BTreeMap<u64, SidecarFile> = BTreeMap::new();
    let mut sidecar_ids: Vec<u64> = sidecar_paths.keys().copied().collect();
    sidecar_ids.sort_unstable();
    for id in sidecar_ids {
        let path = match sidecar_paths.get(&id) {
            Some(path) => path.clone(),
            None => continue,
        };
        if !disk_ids.contains(&id) {
            sidecar::remove(&path);
            sidecar_paths.remove(&id);
            report.orphan_sidecars_removed += 1;
            issues.push(format!(
                "orphan metric sidecar {} had no segment file; an interrupted flush may have lost buffered points",
                path.display()
            ));
            continue;
        }
        match sidecar::load(&path) {
            Ok(data) if data.segment_id == id => {
                sidecar_data.insert(id, data);
            }
            Ok(data) => {
                issues.push(format!(
                    "metric sidecar {} carries segment id {} but filename implies {id}",
                    path.display(),
                    data.segment_id
                ));
                sidecar::remove(&path);
                sidecar_paths.remove(&id);
            }
            Err(err) => {
                issues.push(format!(
                    "metric sidecar {} is unreadable: {err}",
                    path.display()
                ));
                sidecar::remove(&path);
                sidecar_paths.remove(&id);
            }
        }
    }

    // 3. Merge sidecar symbol tables into the catalog symbols before series
    //    validation, so a metadata write that failed before symbols were saved
    //    can still be rebuilt.
    let mut symbols = symbols;
    let mut symbols_changed = false;
    for (id, data) in &sidecar_data {
        for (idx, name) in data.symbols.iter().enumerate() {
            if let Some(existing) = symbols.get(idx) {
                if existing != name {
                    issues.push(format!(
                        "metric sidecar for segment {id} symbol {idx} '{}' conflicts with catalog '{}'",
                        name, existing
                    ));
                }
            } else {
                symbols.push(name.clone());
                symbols_changed = true;
            }
        }
    }

    // 4. Validate catalog series rows against the merged symbols.
    let mut series_by_id: HashMap<u64, SeriesRow> = HashMap::new();
    let mut owner_metric: HashMap<(crate::metrics::store::Owner, u32), u64> = HashMap::new();
    let mut valid_series: Vec<SeriesRow> = Vec::new();
    for row in series_rows {
        if row.metric as usize >= symbols.len() {
            issues.push(format!(
                "series {} references unknown metric symbol {}",
                row.id, row.metric
            ));
            continue;
        }
        if let Some(prev) = series_by_id.get(&row.id) {
            if prev.owner != row.owner || prev.metric != row.metric {
                issues.push(format!("series {} has conflicting catalog rows", row.id));
            }
            continue;
        }
        let identity = (row.owner, row.metric);
        if let Some(prev) = owner_metric.get(&identity) {
            if *prev != row.id {
                issues.push(format!(
                    "series identity {:?}/{} maps to both {} and {}",
                    row.owner, row.metric, prev, row.id
                ));
                continue;
            }
        }
        owner_metric.insert(identity, row.id);
        series_by_id.insert(row.id, row.clone());
        valid_series.push(row);
    }

    // 5. Add series mappings that only exist in sidecars.
    let mut recovered_series_rows = 0usize;
    for (id, data) in &sidecar_data {
        for ser in &data.series {
            let Some(symbol) = symbols.get(ser.metric_id as usize) else {
                issues.push(format!(
                    "metric sidecar for segment {id} series {} references unknown metric symbol {}",
                    ser.id, ser.metric_id
                ));
                continue;
            };
            if symbol != &ser.metric {
                issues.push(format!(
                    "metric sidecar for segment {id} series {} metric '{}' disagrees with symbol '{}'",
                    ser.id, ser.metric, symbol
                ));
                continue;
            }
            let Some(owner) = ser.owner() else {
                issues.push(format!(
                    "metric sidecar for segment {id} series {} has invalid owner kind '{}'",
                    ser.id, ser.owner_kind
                ));
                continue;
            };
            if let Some(existing) = series_by_id.get(&ser.id) {
                if existing.owner != owner || existing.metric != ser.metric_id {
                    issues.push(format!(
                        "metric sidecar for segment {id} series {} conflicts with the catalog mapping",
                        ser.id
                    ));
                }
                continue;
            }
            let identity = (owner, ser.metric_id);
            if let Some(prev) = owner_metric.get(&identity) {
                if *prev != ser.id {
                    issues.push(format!(
                        "metric sidecar for segment {id} series {} conflicts with series {} for the same owner/metric",
                        ser.id, prev
                    ));
                    continue;
                }
            }
            let row = SeriesRow {
                id: ser.id,
                owner,
                metric: ser.metric_id,
            };
            owner_metric.insert(identity, ser.id);
            series_by_id.insert(ser.id, row.clone());
            valid_series.push(row);
            recovered_series_rows += 1;
        }
    }

    // 6. Persist rebuilt metadata. On failure keep sidecars in place so the
    //    next startup can retry, and keep health degraded in this process.
    let mut metadata_persist_failed = false;
    if symbols_changed {
        if let Err(err) = catalog.save_symbols(&symbols) {
            issues.push(format!("could not persist recovered metric symbols: {err}"));
            metadata_persist_failed = true;
        }
    }
    if recovered_series_rows > 0 {
        if let Err(err) = catalog.save_series(&valid_series) {
            issues.push(format!(
                "could not persist recovered metric series rows: {err}"
            ));
            metadata_persist_failed = true;
        }
    }

    // 7. Index catalog segment rows.
    let mut catalog_segments: HashMap<u64, SegmentRow> = HashMap::new();
    for row in segment_rows {
        if catalog_segments.insert(row.id, row.clone()).is_some() {
            issues.push(format!(
                "duplicate catalog segment row for segment {}",
                row.id
            ));
        }
    }

    let max_observed_id = catalog_segments
        .keys()
        .copied()
        .max()
        .unwrap_or(0)
        .max(max_sidecar_id);
    let mut state = ReconcileState {
        data_dir,
        catalog,
        series_by_id,
        catalog_segments,
        sidecars: sidecar_paths,
        retain_sidecars: metadata_persist_failed,
        processed_paths: HashSet::new(),
        seen_segment_ids: HashSet::new(),
        valid: Vec::new(),
        report,
        issues,
        max_seen: max_observed_id,
    };

    for (expected, path) in &disk {
        state.handle_file(path, *expected)?;
    }

    // 8. Rows whose file was not seen in the directory scan (for example a
    //    non-`.ncm` path) are checked once; any row still left has a missing
    //    file and is removed explicitly.
    let fallback: Vec<(u64, PathBuf)> = state
        .catalog_segments
        .iter()
        .filter_map(|(id, row)| {
            let path = data_dir.join(&row.path);
            let key = path_key(&path);
            if path.is_file() && !state.processed_paths.contains(&key) {
                Some((*id, path))
            } else {
                None
            }
        })
        .collect();
    for (id, path) in fallback {
        state.handle_file(&path, Some(id))?;
    }

    let missing: Vec<u64> = state.catalog_segments.keys().copied().collect();
    for id in missing {
        state
            .issues
            .push(format!("catalog segment {id} has no segment file"));
        state.drop_catalog_row(id, false);
    }

    // 9. Remove any sidecars that were not consumed for a valid segment (or
    //    keep them when metadata persistence failed so the next startup can
    //    retry).
    if !state.retain_sidecars {
        let leftovers: Vec<(u64, PathBuf)> = state.sidecars.drain().collect();
        for (_, path) in leftovers {
            sidecar::remove(&path);
            state.report.orphan_sidecars_removed += 1;
            state.issues.push(format!(
                "metric sidecar {} was not consumed during reconciliation",
                path.display()
            ));
        }
    }

    state.report.valid_segments = state.valid.len();
    state.report.issues = state.issues;
    let next_segment_min = state.max_seen.saturating_add(1).max(1);
    Ok(ReconciledMetrics {
        symbols,
        series: valid_series,
        segments: state.valid,
        next_segment_min,
        report: state.report,
    })
}

/// Scans the metrics directory when no catalog is configured.
///
/// Segment files cannot be mapped to owners without the series catalog, so
/// they are left untouched and reported as issues instead of being silently
/// dropped or guessed. Stale temp files and orphan sidecars are cleaned up and
/// the id allocator is advanced past any observed segment id.
pub(crate) fn reconcile_without_catalog(metrics_dir: &Path) -> NcResult<(MetricRecovery, u64)> {
    let mut report = MetricRecovery::default();
    let mut issues = Vec::new();
    let mut max_id = 0u64;
    let mut segment_ids: HashSet<u64> = HashSet::new();
    let mut sidecar_paths: Vec<(u64, PathBuf)> = Vec::new();
    std::fs::create_dir_all(metrics_dir)
        .map_err(|e| NcError::io(metrics_dir.display().to_string(), e))?;
    for entry in std::fs::read_dir(metrics_dir)
        .map_err(|e| NcError::io(metrics_dir.display().to_string(), e))?
    {
        let entry = entry.map_err(|e| NcError::io(metrics_dir.display().to_string(), e))?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if name.ends_with(".tmp") {
            match std::fs::remove_file(&path) {
                Ok(()) => report.stale_temps_removed += 1,
                Err(err) => issues.push(format!(
                    "could not remove stale temp file {}: {err}",
                    path.display()
                )),
            }
            continue;
        }
        if let Some(id) = sidecar::parse_sidecar_id(&name) {
            max_id = max_id.max(id);
            sidecar_paths.push((id, path));
            continue;
        }
        if name.ends_with(".ncm") {
            report.scanned_files += 1;
            if let Some(id) =
                parse_segment_filename(&name).or_else(|| segment::inspect(&path).ok().map(|i| i.id))
            {
                max_id = max_id.max(id);
                segment_ids.insert(id);
            }
            issues.push(format!(
                "segment file {} exists but no metric catalog is configured; it cannot be mapped to series owners",
                path.display()
            ));
        }
    }
    for (id, path) in sidecar_paths {
        if !segment_ids.contains(&id) {
            sidecar::remove(&path);
            report.orphan_sidecars_removed += 1;
            issues.push(format!(
                "orphan metric sidecar {} had no segment file while no metric catalog is configured",
                path.display()
            ));
        }
    }
    report.issues = issues;
    Ok((report, max_id.saturating_add(1).max(1)))
}

fn parse_segment_filename(name: &str) -> Option<u64> {
    let middle = name.strip_prefix("seg-")?.strip_suffix(".ncm")?;
    if middle.is_empty() || !middle.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    middle.parse().ok()
}

fn path_key(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn relative_path(data_dir: &Path, path: &Path) -> String {
    path.strip_prefix(data_dir)
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|_| path.to_string_lossy().replace('\\', "/"))
}
