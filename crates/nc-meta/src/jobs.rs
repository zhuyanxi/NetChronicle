//! Lease-based job scheduler backed by SQLite.
//!
//! # The contract
//!
//! A *job* is a named periodic task definition. A *run* is one execution of it.
//! NetChronicle enforces a single writer per data directory at the process
//! level; within that writer the scheduler still uses leases and atomic
//! conditional updates:
//!
//! * the scheduler ownership lease is acquired/renewed with one conditional
//!   UPSERT (no SELECT→UPDATE race);
//! * every claim records a `(worker, attempt)` fencing token and a lease
//!   deadline; the worker runtime renews the lease while the run executes;
//! * completion/failure (`complete_owned`/`fail_owned`) only succeeds for the
//!   current worker + attempt with a live lease, so a stale worker that wakes
//!   after its claim was reclaimed cannot overwrite a newer result;
//! * after a crash the next process to take the data-directory lock can clear
//!   orphaned leases/claims immediately (`recover_after_restart`); the reclaim
//!   still increments `attempt`.
//!
//! ```text
//! pending --claim--> running --complete--> succeeded
//!                       |
//!                       +--lease expired/reap--> pending (attempt+1) or failed
//! ```
//!
//! This is deliberately *not* an in-process timer. The whole point of the
//! requirement "metadata and worker scheduling in sqlite for now" is that the
//! schedule survives a restart and is observable from outside the process, and
//! a `tokio::interval` cannot do either.

use std::sync::Arc;

use nc_core::{NcError, NcResult};
use rusqlite::{params, Connection, OptionalExtension};

use crate::store::{now_millis, MetaStore};

fn map_err(e: rusqlite::Error) -> NcError {
    NcError::Unavailable(format!("sqlite: {e}"))
}

fn map_run(r: &rusqlite::Row<'_>) -> rusqlite::Result<JobRun> {
    Ok(JobRun {
        id: r.get(0)?,
        job_name: r.get(1)?,
        trigger: r.get(2)?,
        status: r.get(3)?,
        attempt: r.get(4)?,
        worker: r.get(5)?,
        lease_until: r.get(6)?,
        queued_at: r.get(7)?,
        started_at: r.get(8)?,
        finished_at: r.get(9)?,
        detail: r.get(10)?,
        error: r.get(11)?,
    })
}

/// A periodic job definition.
#[derive(Debug, Clone)]
pub struct JobDef {
    /// Unique name, also the dispatch key.
    pub name: String,
    /// Worker kind the server maps to a handler.
    pub kind: String,
    /// Period in seconds.
    pub interval_secs: i64,
    /// Whether the scheduler will enqueue it.
    pub enabled: bool,
    /// Next scheduled fire time in epoch milliseconds.
    pub next_run_at: i64,
    /// Last completion time.
    pub last_run_at: Option<i64>,
    /// Last terminal status.
    pub last_status: Option<String>,
    /// Last error message.
    pub last_error: Option<String>,
}

/// One execution of a job.
#[derive(Debug, Clone)]
pub struct JobRun {
    /// Run id.
    pub id: i64,
    /// Job name.
    pub job_name: String,
    /// What triggered it: schedule, manual or startup.
    pub trigger: String,
    /// pending | running | succeeded | failed.
    pub status: String,
    /// Attempt counter (fencing token; increments when an expired run is reclaimed).
    pub attempt: i64,
    /// Worker that owns the lease.
    pub worker: Option<String>,
    /// Epoch milliseconds at which the claim's heartbeat lease expires.
    pub lease_until: Option<i64>,
    /// When it was queued.
    pub queued_at: i64,
    /// When it started.
    pub started_at: Option<i64>,
    /// When it finished.
    pub finished_at: Option<i64>,
    /// Free-form result note.
    pub detail: Option<String>,
    /// Failure message.
    pub error: Option<String>,
}

/// A worker's global ownership of the scheduler loop.
#[derive(Debug, Clone)]
pub struct Lease {
    /// Lease name.
    pub name: String,
    /// Owner identity.
    pub owner: String,
    /// Expiry in epoch milliseconds.
    pub expires_at: i64,
}

/// Scheduler facade over [`MetaStore`].
pub struct Scheduler {
    meta: Arc<MetaStore>,
    clock: Box<dyn Fn() -> i64 + Send + Sync>,
}

impl Scheduler {
    /// Builds a scheduler over an existing metadata store.
    pub fn new(meta: Arc<MetaStore>) -> Self {
        Self::with_clock(meta, now_millis)
    }

    /// Uses a clock returning milliseconds since the Unix epoch for scheduler timestamps.
    pub fn with_clock(
        meta: Arc<MetaStore>,
        clock: impl Fn() -> i64 + Send + Sync + 'static,
    ) -> Self {
        Self {
            meta,
            clock: Box::new(clock),
        }
    }

    /// Registers a job definition, keeping the existing schedule when present.
    pub fn ensure_job(&self, name: &str, kind: &str, interval_secs: i64) -> NcResult<()> {
        let now = (self.clock)();
        self.with_conn(|c| {
            c.execute(
                "INSERT INTO jobs(name, kind, interval_secs, enabled, next_run_at, created_at)
                 VALUES(?1, ?2, ?3, 1, ?4, ?5)
                 ON CONFLICT(name) DO UPDATE SET kind=excluded.kind, interval_secs=excluded.interval_secs",
                params![name, kind, interval_secs, now + interval_secs * 1000, now],
            )
            .map_err(map_err)?;
            Ok(())
        })
    }

    /// Enables or disables a job.
    pub fn set_enabled(&self, name: &str, enabled: bool) -> NcResult<()> {
        self.with_conn(|c| {
            c.execute(
                "UPDATE jobs SET enabled=?2 WHERE name=?1",
                params![name, enabled as i64],
            )
            .map_err(map_err)?;
            Ok(())
        })
    }

    /// Jobs whose next fire time has passed.
    pub fn due_jobs(&self, now_ms: i64) -> NcResult<Vec<JobDef>> {
        self.with_conn(|c| {
            let mut stmt = c
                .prepare(
                    "SELECT name, kind, interval_secs, enabled, next_run_at, last_run_at,
                            last_status, last_error
                     FROM jobs WHERE enabled=1 AND next_run_at <= ?1 ORDER BY next_run_at",
                )
                .map_err(map_err)?;
            let rows = stmt
                .query_map(params![now_ms], |r| {
                    Ok(JobDef {
                        name: r.get(0)?,
                        kind: r.get(1)?,
                        interval_secs: r.get(2)?,
                        enabled: r.get::<_, i64>(3)? != 0,
                        next_run_at: r.get(4)?,
                        last_run_at: r.get(5)?,
                        last_status: r.get(6)?,
                        last_error: r.get(7)?,
                    })
                })
                .map_err(map_err)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(map_err)?;
            Ok(rows)
        })
    }

    /// All job definitions.
    pub fn list_jobs(&self) -> NcResult<Vec<JobDef>> {
        self.with_conn(|c| {
            let mut stmt = c
                .prepare(
                    "SELECT name, kind, interval_secs, enabled, next_run_at, last_run_at,
                            last_status, last_error
                     FROM jobs ORDER BY name",
                )
                .map_err(map_err)?;
            let rows = stmt
                .query_map([], |r| {
                    Ok(JobDef {
                        name: r.get(0)?,
                        kind: r.get(1)?,
                        interval_secs: r.get(2)?,
                        enabled: r.get::<_, i64>(3)? != 0,
                        next_run_at: r.get(4)?,
                        last_run_at: r.get(5)?,
                        last_status: r.get(6)?,
                        last_error: r.get(7)?,
                    })
                })
                .map_err(map_err)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(map_err)?;
            Ok(rows)
        })
    }

    /// Advances a job's next fire time.
    pub fn reschedule(&self, name: &str, next_run_at: i64) -> NcResult<()> {
        self.with_conn(|c| {
            c.execute(
                "UPDATE jobs SET next_run_at=?2 WHERE name=?1",
                params![name, next_run_at],
            )
            .map_err(map_err)?;
            Ok(())
        })
    }

    /// Enqueues a run. Returns the run id.
    pub fn enqueue(&self, name: &str, trigger: &str) -> NcResult<i64> {
        let now = (self.clock)();
        self.with_conn(|c| {
            c.execute(
                "INSERT INTO job_runs(job_name, trigger_kind, status, attempt, queued_at)
                 VALUES(?1, ?2, 'pending', 1, ?3)",
                params![name, trigger, now],
            )
            .map_err(map_err)?;
            Ok(c.last_insert_rowid())
        })
    }

    /// Atomically claims the oldest runnable job run.
    ///
    /// The conditional UPDATE is the entire mutual exclusion mechanism: a second
    /// worker updating the same row after the first has flipped it to
    /// `running` matches zero rows and returns None.
    pub fn claim(&self, worker: &str, lease_ms: i64) -> NcResult<Option<JobRun>> {
        let now = (self.clock)();
        let lease_until = now.saturating_add(lease_ms.max(1));
        self.with_conn(|c| {
            let row = c
                .query_row(
                    "UPDATE job_runs
                        SET status='running',
                            worker=?1,
                            lease_until=?2,
                            started_at=COALESCE(started_at, ?3),
                            attempt=attempt + (CASE WHEN status='running' THEN 1 ELSE 0 END)
                      WHERE id = (
                            SELECT id FROM job_runs
                             WHERE (status='pending' AND queued_at <= ?3)
                                OR (status='running' AND lease_until IS NOT NULL AND lease_until < ?3)
                             ORDER BY id LIMIT 1)
                  RETURNING id, job_name, trigger_kind, status, attempt, worker, lease_until,
                            queued_at, started_at, finished_at, detail, error",
                    params![worker, lease_until, now],
                    map_run,
                )
                .optional()
                .map_err(map_err)?;
            Ok(row)
        })
    }

    /// Atomically claims one specific runnable run by id.
    ///
    /// Used by synchronous manual runs in `--no-workers` mode so the request
    /// executes exactly the run it enqueued, rather than whatever happens to
    /// be oldest in the queue.
    pub fn claim_run(&self, run_id: i64, worker: &str, lease_ms: i64) -> NcResult<Option<JobRun>> {
        let now = (self.clock)();
        let lease_until = now.saturating_add(lease_ms.max(1));
        self.with_conn(|c| {
            let row = c
                .query_row(
                    "UPDATE job_runs
                        SET status='running',
                            worker=?1,
                            lease_until=?2,
                            started_at=COALESCE(started_at, ?3),
                            attempt=attempt + (CASE WHEN status='running' THEN 1 ELSE 0 END)
                      WHERE id=?4
                        AND (status='pending'
                             OR (status='running' AND lease_until IS NOT NULL AND lease_until < ?3))
                  RETURNING id, job_name, trigger_kind, status, attempt, worker, lease_until,
                            queued_at, started_at, finished_at, detail, error",
                    params![worker, lease_until, now, run_id],
                    map_run,
                )
                .optional()
                .map_err(map_err)?;
            Ok(row)
        })
    }

    /// Marks a run as succeeded when `worker` still owns the live lease at
    /// `attempt`; returns `false` when the claim was stolen or expired.
    ///
    /// Production workers and fenced callers use this method so a stale
    /// attempt can never overwrite the result of a newer claim.
    pub fn complete_owned(
        &self,
        run_id: i64,
        worker: &str,
        attempt: i64,
        detail: Option<&str>,
    ) -> NcResult<bool> {
        let now = (self.clock)();
        self.with_conn(|c| {
            let tx = c.transaction().map_err(map_err)?;
            let changed = tx
                .execute(
                    "UPDATE job_runs SET status='succeeded', finished_at=?4, lease_until=NULL,
                        detail=COALESCE(?5, detail)
                     WHERE id=?1 AND status='running' AND worker=?2 AND attempt=?3
                       AND lease_until IS NOT NULL AND lease_until >= ?4",
                    params![run_id, worker, attempt, now, detail],
                )
                .map_err(map_err)?;
            if changed == 0 {
                return Ok(false);
            }
            let job: Option<String> = tx
                .query_row(
                    "SELECT job_name FROM job_runs WHERE id=?1",
                    params![run_id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(map_err)?;
            if let Some(job) = job {
                tx.execute(
                    "UPDATE jobs SET last_run_at=?2, last_status='succeeded', last_error=NULL
                     WHERE name=?1",
                    params![job, now],
                )
                .map_err(map_err)?;
            }
            tx.commit().map_err(map_err)?;
            Ok(true)
        })
    }

    /// Marks a run as failed when `worker` still owns the live lease at
    /// `attempt`; returns `false` when the claim was stolen or expired.
    pub fn fail_owned(
        &self,
        run_id: i64,
        worker: &str,
        attempt: i64,
        error: &str,
    ) -> NcResult<bool> {
        let now = (self.clock)();
        self.with_conn(|c| {
            let tx = c.transaction().map_err(map_err)?;
            let changed = tx
                .execute(
                    "UPDATE job_runs SET status='failed', finished_at=?5, lease_until=NULL,
                        error=?4
                     WHERE id=?1 AND status='running' AND worker=?2 AND attempt=?3
                       AND lease_until IS NOT NULL AND lease_until >= ?5",
                    params![run_id, worker, attempt, error, now],
                )
                .map_err(map_err)?;
            if changed == 0 {
                return Ok(false);
            }
            let job: Option<String> = tx
                .query_row(
                    "SELECT job_name FROM job_runs WHERE id=?1",
                    params![run_id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(map_err)?;
            if let Some(job) = job {
                tx.execute(
                    "UPDATE jobs SET last_run_at=?2, last_status='failed', last_error=?3
                     WHERE name=?1",
                    params![job, now, error],
                )
                .map_err(map_err)?;
            }
            tx.commit().map_err(map_err)?;
            Ok(true)
        })
    }

    /// Extends the lease of a still-current claim; returns `false` when the
    /// lease expired or another worker took the run.
    pub fn renew_run(
        &self,
        run_id: i64,
        worker: &str,
        attempt: i64,
        lease_ms: i64,
    ) -> NcResult<bool> {
        let now = (self.clock)();
        let lease_until = now.saturating_add(lease_ms.max(1));
        self.with_conn(|c| {
            let changed = c
                .execute(
                    "UPDATE job_runs SET lease_until=?4
                     WHERE id=?1 AND status='running' AND worker=?2 AND attempt=?3
                       AND lease_until IS NOT NULL AND lease_until >= ?5",
                    params![run_id, worker, attempt, lease_until, now],
                )
                .map_err(map_err)?;
            Ok(changed == 1)
        })
    }

    /// Compatibility helper for callers that claimed a run once and hold its
    /// original lease (attempt 1). Production workers use [`Self::complete_owned`]
    /// with the claim's worker and attempt token.
    pub fn complete(&self, run_id: i64, detail: Option<&str>) -> NcResult<()> {
        let now = (self.clock)();
        self.with_conn(|c| {
            let tx = c.transaction().map_err(map_err)?;
            let changed = tx
                .execute(
                    "UPDATE job_runs SET status='succeeded', finished_at=?2, lease_until=NULL,
                        detail=COALESCE(?3, detail)
                     WHERE id=?1 AND status='running' AND attempt=1
                       AND lease_until IS NOT NULL AND lease_until >= ?2",
                    params![run_id, now, detail],
                )
                .map_err(map_err)?;
            if changed == 0 {
                return Err(NcError::Unavailable(format!(
                    "job run {run_id} is not owned by an active lease"
                )));
            }
            let job: Option<String> = tx
                .query_row(
                    "SELECT job_name FROM job_runs WHERE id=?1",
                    params![run_id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(map_err)?;
            if let Some(job) = job {
                tx.execute(
                    "UPDATE jobs SET last_run_at=?2, last_status='succeeded', last_error=NULL
                     WHERE name=?1",
                    params![job, now],
                )
                .map_err(map_err)?;
            }
            tx.commit().map_err(map_err)?;
            Ok(())
        })
    }

    /// Compatibility helper for a first-claim failure; production workers use
    /// [`Self::fail_owned`].
    pub fn fail(&self, run_id: i64, error: &str) -> NcResult<()> {
        let now = (self.clock)();
        self.with_conn(|c| {
            let tx = c.transaction().map_err(map_err)?;
            let changed = tx
                .execute(
                    "UPDATE job_runs SET status='failed', finished_at=?3, lease_until=NULL,
                        error=?2
                     WHERE id=?1 AND status='running' AND attempt=1
                       AND lease_until IS NOT NULL AND lease_until >= ?3",
                    params![run_id, error, now],
                )
                .map_err(map_err)?;
            if changed == 0 {
                return Err(NcError::Unavailable(format!(
                    "job run {run_id} is not owned by an active lease"
                )));
            }
            let job: Option<String> = tx
                .query_row(
                    "SELECT job_name FROM job_runs WHERE id=?1",
                    params![run_id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(map_err)?;
            if let Some(job) = job {
                tx.execute(
                    "UPDATE jobs SET last_run_at=?2, last_status='failed', last_error=?3
                     WHERE name=?1",
                    params![job, now, error],
                )
                .map_err(map_err)?;
            }
            tx.commit().map_err(map_err)?;
            Ok(())
        })
    }

    /// Returns runs whose lease expired beyond the attempt budget to a failed
    /// terminal state. Runs that still have attempts left are simply claimable
    /// again by [`Self::claim`].
    pub fn reap_exhausted(&self, now_ms: i64, max_attempts: i64) -> NcResult<usize> {
        self.with_conn(|c| {
            let n = c
                .execute(
                    "UPDATE job_runs SET status='failed', finished_at=?1, lease_until=NULL,
                        error='lease expired after ' || attempt || ' attempts'
                     WHERE status='running' AND lease_until IS NOT NULL AND lease_until < ?1
                       AND attempt >= ?2",
                    params![now_ms, max_attempts],
                )
                .map_err(map_err)?;
            Ok(n)
        })
    }

    /// Recent runs, newest first.
    pub fn recent_runs(&self, limit: usize) -> NcResult<Vec<JobRun>> {
        self.with_conn(|c| {
            let mut stmt = c
                .prepare(
                    "SELECT id, job_name, trigger_kind, status, attempt, worker, lease_until,
                            queued_at, started_at, finished_at, detail, error
                     FROM job_runs ORDER BY id DESC LIMIT ?1",
                )
                .map_err(map_err)?;
            let rows = stmt
                .query_map(params![limit as i64], map_run)
                .map_err(map_err)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(map_err)?;
            Ok(rows)
        })
    }

    /// Tries to take the scheduler ownership lease.
    ///
    /// Only one process runs the timer loop; a second process can still serve
    /// reads and run manual jobs.
    pub fn acquire_lease(&self, name: &str, owner: &str, ttl_ms: i64) -> NcResult<bool> {
        let now = (self.clock)();
        let expires_at = now.saturating_add(ttl_ms.max(1));
        self.with_conn(|c| {
            // Conditional UPSERT: the check and the update happen in one
            // statement, so two workers racing for the same expired/absent
            // lease cannot both see it as free.
            let changed = c
                .execute(
                    "INSERT INTO leases(name, owner, expires_at) VALUES(?1, ?2, ?3)
                     ON CONFLICT(name) DO UPDATE SET owner=excluded.owner,
                        expires_at=excluded.expires_at
                     WHERE leases.owner = excluded.owner OR leases.expires_at < ?4",
                    params![name, owner, expires_at, now],
                )
                .map_err(map_err)?;
            Ok(changed == 1)
        })
    }

    /// Reads the current owner of a lease.
    pub fn lease(&self, name: &str) -> NcResult<Option<Lease>> {
        self.with_conn(|c| {
            let row = c
                .query_row(
                    "SELECT owner, expires_at FROM leases WHERE name=?1",
                    params![name],
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
                )
                .optional()
                .map_err(map_err)?;
            Ok(row.map(|(owner, expires_at)| Lease {
                name: name.to_string(),
                owner,
                expires_at,
            }))
        })
    }

    /// Releases a lease held by this owner.
    pub fn release_lease(&self, name: &str, owner: &str) -> NcResult<()> {
        self.with_conn(|c| {
            c.execute(
                "DELETE FROM leases WHERE name=?1 AND owner=?2",
                params![name, owner],
            )
            .map_err(map_err)?;
            Ok(())
        })
    }

    /// Clears leases and makes in-flight runs immediately claimable after a
    /// crash/restart.
    ///
    /// This is only safe for a caller that holds the exclusive single-writer
    /// data-directory lock: no other process can still own a live claim when
    /// it runs. Expired in-flight rows keep their `attempt`; the next claim
    /// increments it, so any stale worker that somehow survives is fenced out.
    pub fn recover_after_restart(&self, now_ms: i64) -> NcResult<(usize, usize)> {
        self.with_conn(|c| {
            let tx = c.transaction().map_err(map_err)?;
            let leases = tx.execute("DELETE FROM leases", []).map_err(map_err)?;
            let runs = tx
                .execute(
                    "UPDATE job_runs SET lease_until=?1
                     WHERE status='running'
                       AND (lease_until IS NULL OR lease_until >= ?1)",
                    params![now_ms.saturating_sub(1)],
                )
                .map_err(map_err)?;
            tx.commit().map_err(map_err)?;
            Ok((leases, runs))
        })
    }

    fn with_conn<T>(&self, f: impl FnOnce(&mut Connection) -> NcResult<T>) -> NcResult<T> {
        let mut guard = self.meta.conn_guard();
        f(&mut guard)
    }
}
