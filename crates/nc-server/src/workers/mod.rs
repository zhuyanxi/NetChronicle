//! The background worker runtime.
//!
//! # Why a scheduler loop instead of timers
//!
//! Each periodic task is a row in the sqlite jobs table and each execution is a
//! row in job_runs. The loop here is a thin driver over that state machine:
//!
//! 1. whoever holds the scheduler lease enqueues jobs whose next fire time has
//!    passed and advances their schedule;
//! 2. **every** process may claim a runnable row - the claim is a conditional
//!    UPDATE, so exactly one wins;
//! 3. a claimed run executes on the blocking pool with a lease that expires, so
//!    a panic or a kill leaves the run reclaimable instead of stuck forever.
//!
//! The practical consequence: restarting the server does not lose the schedule,
//! and an operator can see exactly what ran, when, and why it failed.

use std::sync::Arc;

use nc_meta::store::now_millis;
use nc_meta::JobRun;
use tokio::sync::Semaphore;

use crate::state::AppState;

/// Milliseconds between scheduler ticks.
const TICK_MS: u64 = 1_000;
/// Lease held on the scheduler loop.
const SCHEDULER_LEASE: &str = "scheduler";
/// Attempts before a run with an expired lease is failed for good.
const MAX_ATTEMPTS: i64 = 3;

/// Starts the worker runtime as a detached task.
pub fn spawn(state: Arc<AppState>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let permits = state.config.worker_concurrency.max(1);
        let sem = Arc::new(Semaphore::new(permits));
        let worker = state.worker_id.clone();
        let lease_ms = state.config.lease_ms;

        tracing::info!(%worker, permits, "worker runtime started");

        loop {
            let now = now_millis();

            let is_owner = state
                .scheduler
                .acquire_lease(SCHEDULER_LEASE, &worker, lease_ms)
                .unwrap_or(false);

            if is_owner {
                match state.scheduler.due_jobs(now) {
                    Ok(due) => {
                        for job in due {
                            if let Err(e) = state.scheduler.enqueue(&job.name, "schedule") {
                                tracing::warn!(job = %job.name, error = %e, "enqueue failed");
                            }
                            let next = now + job.interval_secs * 1000;
                            let _ = state.scheduler.reschedule(&job.name, next);
                        }
                    }
                    Err(e) => tracing::warn!(error = %e, "could not read due jobs"),
                }
            }

            if let Err(e) = state.scheduler.reap_exhausted(now, MAX_ATTEMPTS) {
                tracing::warn!(error = %e, "reaper failed");
            }

            loop {
                let permit = match sem.clone().try_acquire_owned() {
                    Ok(p) => p,
                    Err(_) => break,
                };
                let claimed = match state.scheduler.claim(&worker, lease_ms) {
                    Ok(Some(run)) => run,
                    Ok(None) => break,
                    Err(e) => {
                        tracing::warn!(error = %e, "claim failed");
                        break;
                    }
                };
                let st = state.clone();
                tokio::spawn(async move {
                    execute(st, claimed).await;
                    drop(permit);
                });
            }

            tokio::time::sleep(std::time::Duration::from_millis(TICK_MS)).await;
        }
    })
}

async fn execute(state: Arc<AppState>, run: JobRun) {
    let started = std::time::Instant::now();
    let jobs = match state.scheduler.list_jobs() {
        Ok(j) => j,
        Err(e) => {
            let _ = state
                .scheduler
                .fail(run.id, &format!("catalog unavailable: {e}"));
            return;
        }
    };
    let kind = jobs
        .iter()
        .find(|j| j.name == run.job_name)
        .map(|j| j.kind.clone())
        .unwrap_or_else(|| run.job_name.clone());

    let st = state.clone();
    let job_name = run.job_name.clone();
    let outcome = tokio::task::spawn_blocking(move || run_job(&st, &kind)).await;

    let elapsed = started.elapsed().as_millis() as u64;
    match outcome {
        Ok(Ok(detail)) => {
            tracing::debug!(job = %job_name, elapsed_ms = elapsed, detail = %detail, "job finished");
            let _ = state.scheduler.complete(run.id, Some(&detail));
        }
        Ok(Err(e)) => {
            tracing::warn!(job = %job_name, elapsed_ms = elapsed, error = %e, "job failed");
            let _ = state.scheduler.fail(run.id, &e);
        }
        Err(e) => {
            let msg = format!("job panicked: {e}");
            tracing::error!(job = %job_name, msg = %msg);
            let _ = state.scheduler.fail(run.id, &msg);
        }
    }
}

fn run_job(state: &AppState, kind: &str) -> Result<String, String> {
    match kind {
        "metrics_flush" => {
            let meta = state.db.flush_metrics().map_err(|e| e.to_string())?;
            Ok(match meta {
                Some(m) => format!(
                    "sealed segment {} with {} series ({} bytes)",
                    m.id,
                    m.series.len(),
                    m.bytes
                ),
                None => "nothing buffered".to_string(),
            })
        }
        "graph_checkpoint" => {
            match state
                .db
                .checkpoint_graph_report()
                .map_err(|e| e.to_string())?
            {
                Some(report) => {
                    state.db.sync_wal().map_err(|e| e.to_string())?;
                    if report.wal_truncated {
                        Ok(format!(
                            "snapshot {} bytes at commit_seq {}",
                            report.bytes, report.commit_seq
                        ))
                    } else {
                        Ok(format!(
                            "snapshot {} bytes at commit_seq {} (WAL retained for newer commits)",
                            report.bytes, report.commit_seq
                        ))
                    }
                }
                None => Ok("nothing to checkpoint".to_string()),
            }
        }
        "catalog_persist" => {
            state
                .db
                .persist_metric_catalog()
                .map_err(|e| e.to_string())?;
            let (e, r) = state
                .db
                .mirror_registry(500_000)
                .map_err(|e| e.to_string())?;
            Ok(format!(
                "catalog persisted; mirrored {e} entities and {r} relations"
            ))
        }
        "retention_gc" => {
            let days = state.config.retention_days;
            if days <= 0 {
                return Ok("retention disabled".to_string());
            }
            let window_micros = state.config.retention_window().as_micros() as i64;
            let cutoff = now_millis() * 1000 - window_micros;
            let (removed, bytes) = state.db.gc_metrics(cutoff).map_err(|e| e.to_string())?;
            Ok(format!(
                "removed {removed} segments ({bytes} bytes) older than {days}d"
            ))
        }
        other => Err(format!("no handler for job kind '{other}'")),
    }
}
