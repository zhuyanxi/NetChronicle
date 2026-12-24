//! `netchronicle analyze`: offline sealing, comparison and report export.

use std::path::{Path, PathBuf};

use anyhow::Context;
use clap::{Args, Subcommand, ValueEnum};
use nc_analysis::model::{valid_id, Run};
use nc_analysis::report::{build, render_markdown};
use nc_analysis::rules::Rules;
use nc_analysis::store::{SealOutcome, SealedRun, Store};
use nc_analysis::{import, normalize};
use nc_server::state::ANALYSIS_DIR;

#[derive(Args, Debug)]
pub struct AnalyzeArgs {
    /// Analysis store directory (default: `analysis` inside the data directory).
    #[arg(long, global = true, value_name = "PATH")]
    store: Option<PathBuf>,
    #[command(subcommand)]
    command: AnalyzeCommand,
}

#[derive(Args, Debug)]
struct Scope {
    #[arg(long)]
    workspace: String,
    #[arg(long)]
    app: String,
}

#[derive(Subcommand, Debug)]
enum AnalyzeCommand {
    /// Import a k6 summary plus Prometheus service-graph exports, then seal.
    Import {
        #[arg(long, value_name = "FILE")]
        manifest: PathBuf,
        /// JSON written by `k6 run --summary-export` or `handleSummary`.
        #[arg(long, value_name = "FILE")]
        k6: PathBuf,
        /// `query_range` response with raw counters; repeat for more files.
        #[arg(long, value_name = "FILE", required = true)]
        prometheus: Vec<PathBuf>,
    },
    /// Seal a `netchronicle.run-input/v1` file produced by another tool.
    Seal {
        #[arg(long, value_name = "FILE")]
        input: PathBuf,
    },
    /// List sealed runs and reports.
    List {
        #[command(flatten)]
        scope: Scope,
    },
    /// Compare two sealed runs, store the report and print it.
    Compare {
        #[command(flatten)]
        scope: Scope,
        /// Run id, optionally with a revision such as `load-42@2`.
        #[arg(long, value_name = "RUN[@REV]")]
        baseline: RunRef,
        #[arg(long, value_name = "RUN[@REV]")]
        candidate: RunRef,
        /// `netchronicle.rules/v1` file; built-in defaults otherwise.
        #[arg(long, value_name = "FILE")]
        rules: Option<PathBuf>,
        #[arg(long, value_enum, default_value_t = Format::Markdown)]
        format: Format,
        /// Write to a file instead of stdout.
        #[arg(long, value_name = "FILE")]
        output: Option<PathBuf>,
    },
    /// Print the built-in rules as a starting point for `--rules`.
    Rules,
    /// Delete one run revision and every report derived from it.
    Delete {
        #[command(flatten)]
        scope: Scope,
        /// The revision is mandatory, e.g. `load-42@1`.
        #[arg(long, value_name = "RUN@REV")]
        run: RunRef,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum Format {
    Markdown,
    Json,
}

#[derive(Debug, Clone)]
struct RunRef {
    id: String,
    revision: Option<u32>,
}

impl std::str::FromStr for RunRef {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, String> {
        let (id, revision) = match raw.split_once('@') {
            None => (raw, None),
            Some((id, revision)) => {
                let revision = revision.parse().ok().filter(|revision| *revision > 0);
                (id, Some(revision.ok_or("revision must be 1 or greater")?))
            }
        };
        if !valid_id(id) {
            return Err(format!("invalid run id {id:?}"));
        }
        Ok(RunRef {
            id: id.into(),
            revision,
        })
    }
}

fn read(path: &Path) -> anyhow::Result<Vec<u8>> {
    std::fs::read(path).with_context(|| format!("reading {}", path.display()))
}

fn load(store: &Store, scope: &Scope, run: &RunRef) -> anyhow::Result<SealedRun> {
    let revision = match run.revision {
        Some(revision) => revision,
        None => store.latest_revision(&scope.workspace, &scope.app, &run.id)?,
    };
    Ok(store.load_run(&scope.workspace, &scope.app, &run.id, revision)?)
}

fn seal(store: &Store, run: &Run) -> anyhow::Result<()> {
    let (digest, outcome) = store.seal(run)?;
    let header = &run.header;
    let payload = serde_json::json!({
        "workspace": header.workspace,
        "app": header.app,
        "run_id": header.run_id,
        "revision": header.revision,
        "digest": digest,
        "already_sealed": outcome == SealOutcome::Unchanged,
        "services": run.services.len(),
        "edges": run.edges.len(),
        "metrics": run.metrics.len(),
        "coverage": header.coverage,
        "diagnostics": run.diagnostics,
    });
    println!("{}", serde_json::to_string_pretty(&payload)?);
    Ok(())
}

pub fn run(args: AnalyzeArgs, data_dir: &Path) -> anyhow::Result<()> {
    let store = Store::new(args.store.unwrap_or_else(|| data_dir.join(ANALYSIS_DIR)));
    match args.command {
        AnalyzeCommand::Import {
            manifest,
            k6,
            prometheus,
        } => {
            let exports = prometheus
                .iter()
                .map(|path| read(path))
                .collect::<anyhow::Result<Vec<_>>>()?;
            let input = import::import(&read(&manifest)?, &read(&k6)?, &exports)?;
            seal(&store, &normalize::normalize(input)?)
        }
        AnalyzeCommand::Seal { input } => {
            let parsed = serde_json::from_slice(&read(&input)?)
                .with_context(|| format!("parsing {}", input.display()))?;
            seal(&store, &normalize::normalize(parsed)?)
        }
        AnalyzeCommand::List { scope } => {
            let runs: Vec<String> = store
                .list_runs(&scope.workspace, &scope.app)?
                .into_iter()
                .map(|(id, revision)| format!("{id}@{revision}"))
                .collect();
            let reports = store.list_reports(&scope.workspace, &scope.app)?;
            let payload = serde_json::json!({ "runs": runs, "reports": reports });
            println!("{}", serde_json::to_string_pretty(&payload)?);
            Ok(())
        }
        AnalyzeCommand::Compare {
            scope,
            baseline,
            candidate,
            rules,
            format,
            output,
        } => {
            let rules: Rules = match rules {
                Some(path) => serde_json::from_slice(&read(&path)?)
                    .with_context(|| format!("parsing {}", path.display()))?,
                None => Rules::default(),
            };
            let report = build(
                &load(&store, &scope, &baseline)?,
                &load(&store, &scope, &candidate)?,
                &rules,
            )?;
            let (digest, _) = store.save_report(&report)?;
            let text = match format {
                Format::Markdown => render_markdown(&report, &digest),
                Format::Json => serde_json::to_string_pretty(&report)? + "\n",
            };
            match output {
                Some(path) => std::fs::write(&path, text)
                    .with_context(|| format!("writing {}", path.display()))?,
                None => print!("{text}"),
            }
            eprintln!("report {} ({digest})", report.report_id);
            Ok(())
        }
        AnalyzeCommand::Rules => {
            println!("{}", serde_json::to_string_pretty(&Rules::default())?);
            Ok(())
        }
        AnalyzeCommand::Delete { scope, run } => {
            let revision = run
                .revision
                .context("name the revision to delete, e.g. load-42@1")?;
            let reports = store.delete_run(&scope.workspace, &scope.app, &run.id, revision)?;
            println!("deleted {}@{revision} and {reports} report(s)", run.id);
            Ok(())
        }
    }
}
