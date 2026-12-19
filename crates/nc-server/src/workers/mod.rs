//! The background worker runtime.
//!
//! NetChronicle enforces a single writer per data directory: the process that
//! holds the directory lock owns the scheduler. Within that process the
//! runtime:
//!
//! 1. acquires/renews the scheduler lease on every tick, enqueues due jobs and
//!    advances their schedules;
//! 2. claims runnable rows with an atomic conditional UPDATE, recording a
//!    `(worker, attempt)` fencing token plus a lease deadline;
//! 3. renews the lease of each in-flight run on a heartbeat so long flushes,
//!    checkpoints and catalog rewrites are never re-claimed;
//! 4. fences completion/failure on the original worker, attempt and a live
//!    lease, so a stalled worker that wakes after its claim was stolen cannot
//!    overwrite the newer result;
//! 5. on shutdown, stops claiming, drains in-flight runs, and only then lets
//!    the process perform its final flush/checkpoint and release the lease.
//!
//! With `--no-workers` no periodic runtime is started; background jobs do not
//! fire, and manual runs are executed synchronously by the HTTP handler.

use std::sync::Arc;
use std::time::Duration;

use nc_meta::store::now_millis;
use nc_meta::JobRun;
use tokio::sync::Semaphore;
use tokio::task::{JoinHandle, JoinSet};

use crate::state::AppState;

/// Milliseconds between scheduler ticks.
const TICK_MS: u64 = 1_000;
/// Lease held on the scheduler loop.
const SCHEDULER_LEASE: &str = "scheduler";
/// Attempts before a run with an expired lease is failed for good.
const MAX_ATTEMPTS: i64 = 3;
/// Minimum worker lease so heartbeat scheduling stays meaningful.
const MIN_WORKER_LEASE_MS: i64 = 50;
/// Longest heartbeat interval; a 15s lease renews every 5s.
const MAX_HEARTBEAT_MS: i64 = 5_000;

/// Starts the worker runtime as a detached task.
///
/// Call [`AppState::request_shutdown`] and await the returned handle to stop
/// claiming and drain in-flight jobs.
pub fn spawn(state: Arc<AppState>) -> JoinHandle<()> {
    tokio::spawn(async move {
        let permits = state.config.worker_concurrency.max(1);
        let sem = Arc::new(Semaphore::new(permits));
        let worker = state.worker_id.clone();
        let lease_ms = state.config.lease_ms.max(MIN_WORKER_LEASE_MS);
        let mut shutdown = state.subscribe_shutdown();
        let mut in_flight: JoinSet<()> = JoinSet::new();

        tracing::info!(%worker, permits, lease_ms, "worker runtime started");

        loop {
            while let Some(result) = in_flight.try_join_next() {
                if let Err(err) = result {
                    tracing::error!(error = %err, "worker task join error");
                }
            }
            if *shutdown.borrow() {
                break;
            }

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

            // Only the scheduler owner executes jobs. With the single-writer
            // data-directory lock there is normally exactly one owner; a
            // demoted/stale runtime simply waits until the next tick.
            if is_owner {
                loop {
                    if *shutdown.borrow() {
                        break;
                    }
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
                    in_flight.spawn(async move {
                        execute(st, claimed).await;
                        drop(permit);
                    });
                }
            }

            tokio::select! {
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() {
                        break;
                    }
                }
                _ = tokio::time::sleep(Duration::from_millis(TICK_MS)) => {}
            }
        }

        tracing::info!(
            in_flight = in_flight.len(),
            "worker runtime draining in-flight jobs"
        );
        while let Some(result) = in_flight.join_next().await {
            if let Err(err) = result {
                tracing::error!(error = %err, "worker task join error during shutdown");
            }
        }
        tracing::info!(%worker, "worker runtime stopped");
    })
}

async fn execute(state: Arc<AppState>, run: JobRun) {
    let worker = run
        .worker
        .clone()
        .unwrap_or_else(|| state.worker_id.clone());
    let lease_ms = state.config.lease_ms.max(MIN_WORKER_LEASE_MS);
    let heartbeat = spawn_heartbeat(state.clone(), run.id, worker.clone(), run.attempt, lease_ms);
    let started = std::time::Instant::now();

    let jobs = match state.scheduler.list_jobs() {
        Ok(j) => j,
        Err(e) => {
            heartbeat.abort();
            let _ = heartbeat.await;
            let error = format!("catalog unavailable: {e}");
            record_failure(&state, &run, &worker, &error);
            state
                .observe
                .record_job(&run.job_name, "failed", started.elapsed());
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
    let outcome = tokio::task::spawn_blocking(move || run_job_sync(&st, &kind)).await;

    // Stop renewing before committing the terminal state: completion is
    // fenced on the lease still being valid at this instant.
    heartbeat.abort();
    let _ = heartbeat.await;

    let elapsed = started.elapsed().as_millis() as u64;
    let duration = Duration::from_millis(elapsed);
    match outcome {
        Ok(Ok(detail)) => {
            tracing::debug!(job = %job_name, elapsed_ms = elapsed, detail = %detail, "job finished");
            match state
                .scheduler
                .complete_owned(run.id, &worker, run.attempt, Some(&detail))
            {
                Ok(true) => state.observe.record_job(&job_name, "succeeded", duration),
                Ok(false) => {
                    tracing::warn!(
                        run = run.id,
                        attempt = run.attempt,
                        "job finished after its lease was lost; result discarded"
                    );
                    state.observe.record_job(&job_name, "failed", duration);
                }
                Err(e) => {
                    tracing::warn!(run = run.id, error = %e, "could not record job success");
                    state.observe.record_job(&job_name, "failed", duration);
                }
            }
        }
        Ok(Err(e)) => {
            tracing::warn!(job = %job_name, elapsed_ms = elapsed, error = %e, "job failed");
            record_failure(&state, &run, &worker, &e);
            state.observe.record_job(&job_name, "failed", duration);
        }
        Err(e) => {
            let msg = format!("job panicked: {e}");
            tracing::error!(job = %job_name, msg = %msg);
            record_failure(&state, &run, &worker, &msg);
            state.observe.record_job(&job_name, "failed", duration);
        }
    }
}

fn record_failure(state: &AppState, run: &JobRun, worker: &str, error: &str) {
    match state
        .scheduler
        .fail_owned(run.id, worker, run.attempt, error)
    {
        Ok(true) => {}
        Ok(false) => tracing::warn!(
            run = run.id,
            attempt = run.attempt,
            "job failure arrived after its lease was lost; result discarded"
        ),
        Err(e) => tracing::warn!(run = run.id, error = %e, "could not record job failure"),
    }
}

fn spawn_heartbeat(
    state: Arc<AppState>,
    run_id: i64,
    worker: String,
    attempt: i64,
    lease_ms: i64,
) -> JoinHandle<()> {
    let interval = Duration::from_millis(((lease_ms / 3).clamp(10, MAX_HEARTBEAT_MS)) as u64);
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(interval).await;
            match state
                .scheduler
                .renew_run(run_id, &worker, attempt, lease_ms)
            {
                Ok(true) => {}
                Ok(false) => {
                    tracing::warn!(
                        run = run_id,
                        attempt,
                        worker = %worker,
                        "job lease renewal rejected; stopping heartbeat"
                    );
                    break;
                }
                Err(err) => {
                    tracing::warn!(
                        run = run_id,
                        error = %err,
                        "job lease renewal failed; will retry"
                    );
                }
            }
        }
    })
}

/// Runs one job kind synchronously.
///
/// Shared by the worker runtime and by `--no-workers` synchronous manual
/// runs. It performs the work only; claiming, leasing and recording the
/// terminal run state belong to the caller.
pub(crate) fn run_job_sync(state: &AppState, kind: &str) -> Result<String, String> {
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
            let compacted = state.db.compact_metrics().map_err(|err| err.to_string())?;
            Ok(format!(
                "catalog persisted; mirrored {e} entities and {r} relations; compacted {compacted} segments"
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
