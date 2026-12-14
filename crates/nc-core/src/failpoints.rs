//! Deterministic fault injection for crash and concurrency tests.
//!
//! This module is compiled only when the `test-failpoints` Cargo feature is
//! enabled. Production builds contain none of this code: every hook call site
//! is behind `#[cfg(feature = "test-failpoints")]`.
//!
//! A failpoint is identified by a `'static` name (see [`names`]). By default a
//! failpoint is not armed and [`hit`] is a no-op. Tests arm one-shot actions:
//!
//! * [`fail`] / [`fail_with`] make the next hit return an error;
//! * [`pause`] makes the next hit block until the returned [`PauseHandle`] is
//!   released, which lets a test interleave another operation deterministically.
//!
//! Tests that share a process must call [`session`] at the start of the test.
//! The returned guard serializes failpoint tests in that test binary and clears
//! all armed actions on entry and exit.

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

/// Names of failpoints wired into engine and catalog hooks.
pub mod names {
    /// Before a WAL frame is written.
    pub const WAL_APPEND_BEFORE: &str = "wal.append.before";
    /// After a WAL frame has been written (and synced when configured).
    pub const WAL_APPEND_AFTER: &str = "wal.append.after";
    /// Before the WAL is truncated to its header.
    pub const WAL_TRUNCATE_BEFORE: &str = "wal.truncate.before";
    /// After the WAL has been truncated to its header.
    pub const WAL_TRUNCATE_AFTER: &str = "wal.truncate.after";
    /// Before the commit log is detached from the graph store.
    pub const WAL_DETACH_BEFORE: &str = "wal.detach.before";
    /// After the commit log is detached from the graph store.
    pub const WAL_DETACH_AFTER: &str = "wal.detach.after";
    /// Before the commit log is re-attached to the graph store.
    pub const WAL_ATTACH_BEFORE: &str = "wal.attach.before";
    /// After the commit log is re-attached to the graph store.
    pub const WAL_ATTACH_AFTER: &str = "wal.attach.after";
    /// Before a graph snapshot is written.
    pub const SNAPSHOT_SAVE_BEFORE: &str = "snapshot.save.before";
    /// After a graph snapshot has been written and renamed into place.
    pub const SNAPSHOT_SAVE_AFTER: &str = "snapshot.save.after";
    /// Before a metric segment file is written.
    pub const SEGMENT_WRITE_BEFORE: &str = "segment.write.before";
    /// After a metric segment file has been written and renamed into place.
    pub const SEGMENT_WRITE_AFTER: &str = "segment.write.after";
    /// At the start of a metric flush.
    pub const METRICS_FLUSH_BEFORE: &str = "metrics.flush.before";
    /// After buffers have been taken, right before the segment file is written.
    pub const METRICS_FLUSH_BEFORE_WRITE: &str = "metrics.flush.before_write";
    /// After a flushed segment has been published in memory.
    pub const METRICS_FLUSH_AFTER: &str = "metrics.flush.after";
    /// Before a GC candidate segment file is deleted.
    pub const METRICS_GC_REMOVE_BEFORE: &str = "metrics.gc.remove.before";
    /// After a GC candidate segment file is deleted.
    pub const METRICS_GC_REMOVE_AFTER: &str = "metrics.gc.remove.after";
    /// Before an id high-water mark is reserved in SQLite.
    pub const META_RESERVE_ID_BEFORE: &str = "meta.reserve_id.before";
    /// Before a segment catalog row is written in SQLite.
    pub const META_SAVE_SEGMENT_BEFORE: &str = "meta.save_segment.before";
    /// Before series catalog rows are written in SQLite.
    pub const META_SAVE_SERIES_BEFORE: &str = "meta.save_series.before";
    /// Before metric symbols are written in SQLite.
    pub const META_SAVE_SYMBOLS_BEFORE: &str = "meta.save_symbols.before";
    /// Before entity identity rows are written in SQLite.
    pub const META_SAVE_ENTITIES_BEFORE: &str = "meta.save_entities.before";
    /// Before relation identity rows are written in SQLite.
    pub const META_SAVE_RELATIONS_BEFORE: &str = "meta.save_relations.before";
    /// Before a segment catalog row is deleted in SQLite.
    pub const META_DELETE_SEGMENT_BEFORE: &str = "meta.delete_segment.before";
}

struct PauseState {
    reached: Mutex<bool>,
    reached_cv: Condvar,
    released: Mutex<bool>,
    released_cv: Condvar,
}

impl PauseState {
    fn new() -> Self {
        PauseState {
            reached: Mutex::new(false),
            reached_cv: Condvar::new(),
            released: Mutex::new(false),
            released_cv: Condvar::new(),
        }
    }

    fn hit(&self) {
        {
            let mut reached = self.reached.lock().unwrap_or_else(|e| e.into_inner());
            *reached = true;
            self.reached_cv.notify_all();
        }
        let mut released = self.released.lock().unwrap_or_else(|e| e.into_inner());
        while !*released {
            released = self
                .released_cv
                .wait(released)
                .unwrap_or_else(|e| e.into_inner());
        }
    }

    fn release(&self) {
        let mut released = self.released.lock().unwrap_or_else(|e| e.into_inner());
        *released = true;
        self.released_cv.notify_all();
    }
}

/// Handle to a paused failpoint.
///
/// The hitting thread blocks in [`hit`] until [`release`](PauseHandle::release)
/// is called or this handle is dropped. Tests should keep the handle alive
/// until they have observed the pause with [`wait_reached`](PauseHandle::wait_reached).
pub struct PauseHandle {
    state: Arc<PauseState>,
}

impl PauseHandle {
    /// Waits until the failpoint has been reached, or the timeout expires.
    ///
    /// Returns `true` when the hitting thread reached the failpoint.
    pub fn wait_reached(&self, timeout: Duration) -> bool {
        let reached = self.state.reached.lock().unwrap_or_else(|e| e.into_inner());
        let (reached, _) = self
            .state
            .reached_cv
            .wait_timeout_while(reached, timeout, |done| !*done)
            .unwrap_or_else(|e| e.into_inner());
        *reached
    }

    /// Releases the paused thread.
    pub fn release(&self) {
        self.state.release();
    }
}

impl Drop for PauseHandle {
    fn drop(&mut self) {
        self.state.release();
    }
}

enum Action {
    Fail(String),
    Pause(Arc<PauseState>),
}

fn registry() -> &'static Mutex<HashMap<&'static str, Action>> {
    static REGISTRY: OnceLock<Mutex<HashMap<&'static str, Action>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Arms a one-shot failpoint that makes the next hit return an error.
pub fn fail(name: &'static str) {
    fail_with(name, format!("injected failure at {name}"));
}

/// Arms a one-shot failpoint with a custom error message.
pub fn fail_with(name: &'static str, message: impl Into<String>) {
    registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(name, Action::Fail(message.into()));
}

/// Arms a one-shot failpoint that blocks the hitting thread until released.
pub fn pause(name: &'static str) -> PauseHandle {
    let state = Arc::new(PauseState::new());
    registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(name, Action::Pause(Arc::clone(&state)));
    PauseHandle { state }
}

/// Removes all armed failpoints.
pub fn clear() {
    registry().lock().unwrap_or_else(|e| e.into_inner()).clear();
}

/// True when a failpoint with this name is currently armed.
pub fn is_armed(name: &'static str) -> bool {
    registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(name)
}

/// Executes and removes the armed action for `name`, if any.
///
/// A `Fail` action returns the configured error message; a `Pause` action
/// blocks until its handle is released and then returns `Ok(())`. Call sites
/// translate the error message into their subsystem error type.
pub fn hit(name: &'static str) -> Result<(), String> {
    let action = registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(name);
    match action {
        None => Ok(()),
        Some(Action::Fail(message)) => Err(message),
        Some(Action::Pause(state)) => {
            state.hit();
            Ok(())
        }
    }
}

static SESSION_LOCK: Mutex<()> = Mutex::new(());

/// Serializes failpoint-using tests inside one test binary.
///
/// The guard clears all armed failpoints when created and when dropped, so a
/// failing test cannot leak an armed action into the next test.
pub struct Session {
    _guard: MutexGuard<'static, ()>,
}

/// Enters a serialized failpoint test session.
pub fn session() -> Session {
    let guard = SESSION_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    clear();
    Session { _guard: guard }
}

impl Drop for Session {
    fn drop(&mut self) {
        clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    #[test]
    fn fail_is_one_shot() {
        let _session = session();
        fail_with("unit.fail", "boom");
        assert!(is_armed("unit.fail"));
        assert_eq!(hit("unit.fail"), Err("boom".to_string()));
        assert!(!is_armed("unit.fail"));
        assert_eq!(hit("unit.fail"), Ok(()));
    }

    #[test]
    fn pause_blocks_until_released() {
        let _session = session();
        let handle = pause("unit.pause");
        let worker = thread::spawn(|| hit("unit.pause"));
        assert!(handle.wait_reached(Duration::from_secs(5)));
        handle.release();
        assert_eq!(worker.join().unwrap(), Ok(()));
    }

    #[test]
    fn session_clears_armed_failpoints() {
        {
            let _session = session();
            fail("unit.leaked");
            assert!(is_armed("unit.leaked"));
        }
        let _session = session();
        assert!(!is_armed("unit.leaked"));
    }
}
