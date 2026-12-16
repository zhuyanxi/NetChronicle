//! Exclusive process lock for a data directory.
//!
//! NetChronicle is single-writer: a server owns the whole data directory
//! (`meta.db`, WAL, snapshots, metric segments and jobs) for its lifetime.
//! Two writers sharing one directory can corrupt the WAL or overwrite each
//! other's segments, so every opener takes a [`DataDirLock`] first.
//!
//! The lock is a `data.lock` file created with `create_new` (atomic on local
//! filesystems) containing the owner's PID, role and a unique token. A graceful
//! shutdown removes the file; after a crash the PID is no longer alive and the
//! next opener reclaims the stale file. A tiny `data.lock.reclaim` guard
//! serialises stale-lock recovery so two simultaneous restarts cannot both
//! believe they won.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::error::{NcError, NcResult};

const LOCK_FILE: &str = "data.lock";
const RECLAIM_FILE: &str = "data.lock.reclaim";
const MAX_ATTEMPTS: usize = 100;
const RETRY_DELAY: Duration = Duration::from_millis(20);

static TOKEN_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Serialize, Deserialize)]
struct LockRecord {
    pid: u32,
    role: String,
    created_at_ms: i64,
    token: String,
}

enum ReadLockError {
    NotFound,
    Malformed,
    Io(NcError),
}

enum Reclaim {
    Removed,
    Active(LockRecord),
}

/// RAII guard for the exclusive single-writer lock on a data directory.
///
/// Dropping the guard removes the lock file if it still belongs to this
/// process. A server crash leaves the file behind; the next opener checks the
/// recorded PID and reclaims it once that process is gone.
#[derive(Debug)]
pub struct DataDirLock {
    path: PathBuf,
    token: String,
}

impl DataDirLock {
    /// Acquires the exclusive write lock for `dir`.
    ///
    /// `role` is recorded in the lock file for diagnostics (for example
    /// `"server"` or `"engine"`). Returns an error naming the owning PID when
    /// another live process already holds the directory.
    pub fn acquire(dir: impl AsRef<Path>, role: &str) -> NcResult<Self> {
        let dir = dir.as_ref();
        fs::create_dir_all(dir).map_err(|e| NcError::io(dir.display().to_string(), e))?;
        let path = dir.join(LOCK_FILE);

        for attempt in 0..MAX_ATTEMPTS {
            match create_lock(&path, role)? {
                Some(token) => return Ok(DataDirLock { path, token }),
                None => match read_record(&path) {
                    Ok(record) => {
                        if pid_is_alive(record.pid) {
                            return Err(locked_error(dir, &path, &record));
                        }
                        match reclaim_stale(dir, &path)? {
                            Reclaim::Removed => continue,
                            Reclaim::Active(record) => {
                                return Err(locked_error(dir, &path, &record));
                            }
                        }
                    }
                    Err(ReadLockError::NotFound) => continue,
                    Err(ReadLockError::Malformed) => {
                        // A live owner writes the record immediately after
                        // create_new; give it a few retries before treating an
                        // unreadable file as a crash residue.
                        if attempt < 10 {
                            std::thread::sleep(RETRY_DELAY);
                            continue;
                        }
                        match reclaim_stale(dir, &path)? {
                            Reclaim::Removed => continue,
                            Reclaim::Active(record) => {
                                return Err(locked_error(dir, &path, &record));
                            }
                        }
                    }
                    Err(ReadLockError::Io(err)) => return Err(err),
                },
            }
        }
        Err(NcError::Unavailable(format!(
            "could not acquire data directory lock {}; another process may be starting or reclaiming the lock",
            path.display()
        )))
    }

    /// Path of the lock file held by this guard.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for DataDirLock {
    fn drop(&mut self) {
        if let Ok(record) = read_record(&self.path) {
            if record.token == self.token {
                let _ = fs::remove_file(&self.path);
            }
        }
    }
}

fn create_lock(path: &Path, role: &str) -> NcResult<Option<String>> {
    let token = format!(
        "{}-{}-{}",
        std::process::id(),
        now_ms(),
        TOKEN_SEQ.fetch_add(1, Ordering::Relaxed)
    );
    let record = LockRecord {
        pid: std::process::id(),
        role: role.to_string(),
        created_at_ms: now_ms(),
        token: token.clone(),
    };
    let bytes = serde_json::to_vec(&record)
        .map_err(|err| NcError::Unavailable(format!("encoding data lock: {err}")))?;
    match OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(mut file) => {
            if let Err(err) = file.write_all(&bytes).and_then(|_| file.sync_all()) {
                let _ = fs::remove_file(path);
                return Err(NcError::io(path.display().to_string(), err));
            }
            Ok(Some(token))
        }
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => Ok(None),
        Err(err) => Err(NcError::io(path.display().to_string(), err)),
    }
}

fn read_record(path: &Path) -> Result<LockRecord, ReadLockError> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(ReadLockError::NotFound)
        }
        Err(err) => {
            return Err(ReadLockError::Io(NcError::io(
                path.display().to_string(),
                err,
            )))
        }
    };
    let record: LockRecord =
        serde_json::from_slice(&bytes).map_err(|_| ReadLockError::Malformed)?;
    if record.pid == 0 || record.token.is_empty() {
        return Err(ReadLockError::Malformed);
    }
    Ok(record)
}

fn reclaim_stale(dir: &Path, lock_path: &Path) -> NcResult<Reclaim> {
    let guard_path = dir.join(RECLAIM_FILE);
    for _ in 0..MAX_ATTEMPTS {
        match create_lock(&guard_path, "reclaim")? {
            Some(_token) => {
                let outcome = (|| -> NcResult<Reclaim> {
                    match read_record(lock_path) {
                        Ok(record) if pid_is_alive(record.pid) => Ok(Reclaim::Active(record)),
                        Ok(_) => {
                            remove_lock_file(lock_path)?;
                            Ok(Reclaim::Removed)
                        }
                        Err(ReadLockError::NotFound) => Ok(Reclaim::Removed),
                        Err(ReadLockError::Malformed) => {
                            remove_lock_file(lock_path)?;
                            Ok(Reclaim::Removed)
                        }
                        Err(ReadLockError::Io(err)) => Err(err),
                    }
                })();
                let _ = fs::remove_file(&guard_path);
                return outcome;
            }
            None => match read_record(&guard_path) {
                Ok(record) if !pid_is_alive(record.pid) => {
                    let _ = fs::remove_file(&guard_path);
                }
                Err(ReadLockError::Malformed) => {
                    if file_age(&guard_path)
                        .map(|age| age > Duration::from_secs(1))
                        .unwrap_or(false)
                    {
                        let _ = fs::remove_file(&guard_path);
                    }
                }
                Err(ReadLockError::NotFound) => {}
                _ => std::thread::sleep(RETRY_DELAY),
            },
        }
    }
    Err(NcError::Unavailable(format!(
        "timed out reclaiming stale data directory lock {}",
        lock_path.display()
    )))
}

fn remove_lock_file(path: &Path) -> NcResult<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(NcError::io(path.display().to_string(), err)),
    }
}

fn locked_error(dir: &Path, path: &Path, record: &LockRecord) -> NcError {
    NcError::Unavailable(format!(
        "data directory {} is locked by process {} ({}), started at {} ms; NetChronicle enforces single-writer access per data directory (lock file {})",
        dir.display(),
        record.pid,
        record.role,
        record.created_at_ms,
        path.display()
    ))
}

fn file_age(path: &Path) -> Option<Duration> {
    let modified = fs::metadata(path).ok()?.modified().ok()?;
    SystemTime::now().duration_since(modified).ok()
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(unix)]
fn pid_is_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    #[cfg(target_os = "linux")]
    if Path::new("/proc").is_dir() {
        return Path::new(&format!("/proc/{pid}")).exists();
    }
    match std::process::Command::new("kill")
        .arg("-0")
        .arg(pid.to_string())
        .output()
    {
        Ok(output) if output.status.success() => true,
        Ok(output) => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            stderr.contains("Operation not permitted") || stderr.contains("not permitted")
        }
        // Without a way to probe the PID we must be conservative: refusing a
        // second opener is safer than double-writing the directory.
        Err(_) => true,
    }
}

#[cfg(not(unix))]
fn pid_is_alive(_pid: u32) -> bool {
    // Portable process probing is not available in std. Treat an existing
    // lock as held; operators can remove a stale data.lock after a crash.
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_is_exclusive_and_released_on_drop() {
        let tmp = tempfile::tempdir().unwrap();
        let first = DataDirLock::acquire(tmp.path(), "test").unwrap();
        let err = DataDirLock::acquire(tmp.path(), "test").unwrap_err();
        let text = err.to_string();
        assert!(text.contains("locked by process"), "{text}");
        assert!(text.contains("single-writer"), "{text}");
        assert!(text.contains(&std::process::id().to_string()), "{text}");
        assert!(first.path().is_file());

        drop(first);
        assert!(!tmp.path().join(LOCK_FILE).exists());
        let _second = DataDirLock::acquire(tmp.path(), "test").unwrap();
    }

    #[test]
    fn stale_lock_is_reclaimed() {
        let tmp = tempfile::tempdir().unwrap();
        let record = LockRecord {
            pid: 999_999,
            role: "dead".to_string(),
            created_at_ms: 1,
            token: "stale".to_string(),
        };
        fs::write(
            tmp.path().join(LOCK_FILE),
            serde_json::to_vec(&record).unwrap(),
        )
        .unwrap();

        let lock = DataDirLock::acquire(tmp.path(), "test").unwrap();
        let bytes = fs::read(lock.path()).unwrap();
        let current: LockRecord = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(current.pid, std::process::id());
        assert_eq!(current.role, "test");
    }

    #[test]
    fn malformed_lock_is_reclaimed_after_retries() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join(LOCK_FILE), b"not-json").unwrap();
        let lock = DataDirLock::acquire(tmp.path(), "test").unwrap();
        assert!(lock.path().is_file());
    }
}
