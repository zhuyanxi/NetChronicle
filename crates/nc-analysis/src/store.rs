//! Immutable on-disk store for sealed runs and reports.
//!
//! Layout: `<root>/<workspace>/<app>/{runs/<run_id>/r<revision>,reports/<id>}/`.
//! An artefact directory is staged, fsynced and renamed into place; renaming
//! onto an existing artefact fails, so a revision is never overwritten.

use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Serialize;

use crate::digest;
use crate::error::{AnalysisError, AnalysisResult};
use crate::model::{valid_id, Run};
use crate::report::{render_markdown, Report};

const DIGEST_FILE: &str = "sha256";
const RUN_FILE: &str = "run.json";
const REPORT_FILE: &str = "report.json";
const MARKDOWN_FILE: &str = "report.md";

#[derive(Debug, Clone)]
pub struct Store {
    root: PathBuf,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SealedRun {
    pub digest: String,
    pub run: Run,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StoredReport {
    pub digest: String,
    pub report: Report,
    /// The exact bytes behind `digest`.
    pub json: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SealOutcome {
    Sealed,
    /// The identical content was already there.
    Unchanged,
}

fn canonical<T: Serialize>(value: &T) -> AnalysisResult<Vec<u8>> {
    serde_json::to_vec(value).map_err(|err| AnalysisError::invalid(err.to_string()))
}

fn sync_dir(path: &Path) -> AnalysisResult<()> {
    #[cfg(unix)]
    fs::File::open(path)
        .and_then(|dir| dir.sync_all())
        .map_err(|err| AnalysisError::io(path, err))?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

impl Store {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Store { root: root.into() }
    }

    fn app_dir(&self, workspace: &str, app: &str) -> AnalysisResult<PathBuf> {
        for id in [workspace, app] {
            if !valid_id(id) {
                return Err(AnalysisError::invalid(format!("invalid identifier {id:?}")));
            }
        }
        Ok(self.root.join(workspace).join(app))
    }

    fn run_dir(
        &self,
        workspace: &str,
        app: &str,
        run_id: &str,
        revision: u32,
    ) -> AnalysisResult<PathBuf> {
        if !valid_id(run_id) {
            return Err(AnalysisError::invalid(format!("invalid run id {run_id:?}")));
        }
        Ok(self
            .app_dir(workspace, app)?
            .join("runs")
            .join(run_id)
            .join(format!("r{revision}")))
    }

    /// Seals a run; the same content is idempotent, different content conflicts.
    pub fn seal(&self, run: &Run) -> AnalysisResult<(String, SealOutcome)> {
        let problems = run.problems();
        if !problems.is_empty() {
            return Err(AnalysisError::Invalid(problems));
        }
        let header = &run.header;
        let dir = self.run_dir(
            &header.workspace,
            &header.app,
            &header.run_id,
            header.revision,
        )?;
        let bytes = canonical(run)?;
        let digest = digest(&bytes);
        let outcome = self.publish(&dir, &digest, &[(RUN_FILE, &bytes)])?;
        Ok((digest, outcome))
    }

    pub fn load_run(
        &self,
        workspace: &str,
        app: &str,
        run_id: &str,
        revision: u32,
    ) -> AnalysisResult<SealedRun> {
        let dir = self.run_dir(workspace, app, run_id, revision)?;
        let (digest, bytes) = read_verified(&dir, RUN_FILE)?;
        let run: Run = serde_json::from_slice(&bytes)
            .map_err(|err| AnalysisError::corrupt(&dir, err.to_string()))?;
        let header = &run.header;
        // A case-insensitive file system can resolve a different identifier.
        if (header.workspace.as_str(), header.app.as_str()) != (workspace, app)
            || header.run_id != run_id
            || header.revision != revision
        {
            return Err(AnalysisError::NotFound(format!("run {run_id}@{revision}")));
        }
        match run.problems() {
            problems if problems.is_empty() => Ok(SealedRun { digest, run }),
            problems => Err(AnalysisError::corrupt(&dir, problems.join("; "))),
        }
    }

    /// Newest sealed revision of a run.
    pub fn latest_revision(&self, workspace: &str, app: &str, run_id: &str) -> AnalysisResult<u32> {
        self.list_runs(workspace, app)?
            .into_iter()
            .filter(|(id, _)| id == run_id)
            .map(|(_, revision)| revision)
            .max()
            .ok_or_else(|| AnalysisError::NotFound(format!("run {run_id}")))
    }

    /// Sealed `(run_id, revision)` pairs in stable order.
    pub fn list_runs(&self, workspace: &str, app: &str) -> AnalysisResult<Vec<(String, u32)>> {
        let runs = self.app_dir(workspace, app)?.join("runs");
        let mut out = Vec::new();
        for run_id in subdirectories(&runs)? {
            for name in subdirectories(&runs.join(&run_id))? {
                if let Some(revision) = name.strip_prefix('r').and_then(|n| n.parse().ok()) {
                    out.push((run_id.clone(), revision));
                }
            }
        }
        out.sort();
        Ok(out)
    }

    pub fn save_report(&self, report: &Report) -> AnalysisResult<(String, SealOutcome)> {
        let dir = self
            .app_dir(&report.workspace, &report.app)?
            .join("reports")
            .join(&report.report_id);
        let bytes = canonical(report)?;
        let digest = digest(&bytes);
        let markdown = render_markdown(report, &digest);
        let outcome = self.publish(
            &dir,
            &digest,
            &[(REPORT_FILE, &bytes), (MARKDOWN_FILE, markdown.as_bytes())],
        )?;
        Ok((digest, outcome))
    }

    pub fn load_report(
        &self,
        workspace: &str,
        app: &str,
        report_id: &str,
    ) -> AnalysisResult<StoredReport> {
        if !valid_id(report_id) {
            return Err(AnalysisError::invalid(format!(
                "invalid report id {report_id:?}"
            )));
        }
        let dir = self
            .app_dir(workspace, app)?
            .join("reports")
            .join(report_id);
        let (digest, json) = read_verified(&dir, REPORT_FILE)?;
        let report: Report = serde_json::from_slice(&json)
            .map_err(|err| AnalysisError::corrupt(&dir, err.to_string()))?;
        // A case-insensitive file system can resolve a different identifier.
        if (report.workspace.as_str(), report.app.as_str()) != (workspace, app)
            || report.report_id != report_id
        {
            return Err(AnalysisError::NotFound(format!("report {report_id}")));
        }
        Ok(StoredReport {
            digest,
            report,
            json,
        })
    }

    /// `(workspace, app)` pairs in stable order.
    pub fn list_apps(&self) -> AnalysisResult<Vec<(String, String)>> {
        let mut out = Vec::new();
        for workspace in subdirectories(&self.root)? {
            for app in subdirectories(&self.root.join(&workspace))? {
                out.push((workspace.clone(), app));
            }
        }
        Ok(out)
    }

    pub fn list_reports(&self, workspace: &str, app: &str) -> AnalysisResult<Vec<String>> {
        subdirectories(&self.app_dir(workspace, app)?.join("reports"))
    }

    /// Deletes a run revision and every report derived from it.
    pub fn delete_run(
        &self,
        workspace: &str,
        app: &str,
        run_id: &str,
        revision: u32,
    ) -> AnalysisResult<usize> {
        let dir = self.run_dir(workspace, app, run_id, revision)?;
        let digest = self.load_run(workspace, app, run_id, revision)?.digest;
        let reports = self.app_dir(workspace, app)?.join("reports");
        let mut removed = 0;
        for id in self.list_reports(workspace, app)? {
            let report = self.load_report(workspace, app, &id)?.report;
            if [&report.baseline.digest, &report.candidate.digest].contains(&&digest) {
                self.discard(&reports.join(&id))?;
                removed += 1;
            }
        }
        self.discard(&dir)?;
        Ok(removed)
    }

    fn staging_path(&self) -> AnalysisResult<PathBuf> {
        static SEQUENCE: AtomicU64 = AtomicU64::new(0);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        // The leading dot keeps it outside the space of valid identifiers.
        let staging = self.root.join(".staging");
        fs::create_dir_all(&staging).map_err(|err| AnalysisError::io(&staging, err))?;
        Ok(staging.join(format!(
            "{}-{nanos}-{}",
            std::process::id(),
            SEQUENCE.fetch_add(1, Ordering::Relaxed)
        )))
    }

    fn publish(
        &self,
        target: &Path,
        digest: &str,
        files: &[(&str, &[u8])],
    ) -> AnalysisResult<SealOutcome> {
        if target.exists() {
            return existing(target, digest);
        }
        let staged = self.staging_path()?;
        let result = self.publish_staged(&staged, target, digest, files);
        if staged.exists() {
            let _ = fs::remove_dir_all(&staged);
        }
        result
    }

    fn publish_staged(
        &self,
        staged: &Path,
        target: &Path,
        digest: &str,
        files: &[(&str, &[u8])],
    ) -> AnalysisResult<SealOutcome> {
        fs::create_dir(staged).map_err(|err| AnalysisError::io(staged, err))?;
        for (name, bytes) in files.iter().chain(&[(DIGEST_FILE, digest.as_bytes())]) {
            let path = staged.join(name);
            fs::File::create_new(&path)
                .and_then(|mut file| {
                    file.write_all(bytes)?;
                    file.sync_all()
                })
                .map_err(|err| AnalysisError::io(&path, err))?;
        }
        sync_dir(staged)?;
        let parent = target.parent().unwrap_or(&self.root);
        fs::create_dir_all(parent).map_err(|err| AnalysisError::io(parent, err))?;
        match fs::rename(staged, target) {
            Ok(()) => {
                for dir in parent.ancestors().take_while(|d| d.starts_with(&self.root)) {
                    sync_dir(dir)?;
                }
                Ok(SealOutcome::Sealed)
            }
            // A concurrent writer won the race.
            Err(_) if target.exists() => existing(target, digest),
            Err(err) => Err(AnalysisError::io(target, err)),
        }
    }

    /// Hides the artefact atomically before removing its files.
    fn discard(&self, dir: &Path) -> AnalysisResult<()> {
        let staged = self.staging_path()?;
        fs::rename(dir, &staged).map_err(|err| AnalysisError::io(dir, err))?;
        if let Some(parent) = dir.parent() {
            sync_dir(parent)?;
        }
        fs::remove_dir_all(&staged).map_err(|err| AnalysisError::io(&staged, err))
    }
}

fn existing(target: &Path, digest: &str) -> AnalysisResult<SealOutcome> {
    if read(&target.join(DIGEST_FILE))? == digest.as_bytes() {
        Ok(SealOutcome::Unchanged)
    } else {
        Err(AnalysisError::Conflict(format!(
            "{} already holds different content; seal a new revision",
            target.display()
        )))
    }
}

fn read(path: &Path) -> AnalysisResult<Vec<u8>> {
    fs::read(path).map_err(|err| match err.kind() {
        ErrorKind::NotFound => AnalysisError::NotFound(path.display().to_string()),
        _ => AnalysisError::io(path, err),
    })
}

fn read_verified(dir: &Path, file: &str) -> AnalysisResult<(String, Vec<u8>)> {
    let bytes = read(&dir.join(file))?;
    let digest = digest(&bytes);
    if read(&dir.join(DIGEST_FILE))? != digest.as_bytes() {
        return Err(AnalysisError::corrupt(dir, "digest mismatch"));
    }
    Ok((digest, bytes))
}

fn subdirectories(dir: &Path) -> AnalysisResult<Vec<String>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(AnalysisError::io(dir, err)),
    };
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|err| AnalysisError::io(dir, err))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if entry.path().is_dir() && valid_id(&name) {
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}
