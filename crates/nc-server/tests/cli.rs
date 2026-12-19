//! End-to-end tests for the `netchronicle` binary.
//!
//! They cover the NC-017 CLI contract: flag > env > default precedence, loud
//! failures for invalid `NC_*` values, the read-only `info` default and the
//! `demo` fresh-directory guard / `--windows` bounds. Every child process runs
//! with a cleared environment plus explicit `NC_*` overrides, so ambient
//! configuration cannot influence the assertions.

use std::path::Path;
use std::process::{Command, Output};
use std::time::SystemTime;

use serde_json::Value;
use tempfile::TempDir;

/// Runs the compiled binary with a cleared environment plus `env` overrides.
///
/// A few non-`NC_*` system variables are preserved so the child behaves the
/// same on every platform; no ambient `NC_*` variable can leak in.
fn run(args: &[&str], env: &[(&str, &str)]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_netchronicle"));
    command.env_clear();
    for key in ["PATH", "HOME", "TMPDIR", "TEMP", "TMP", "SYSTEMROOT"] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    for (key, value) in env {
        command.env(key, value);
    }
    command.args(args);
    command.output().expect("run netchronicle binary")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn assert_success(output: &Output) {
    assert!(
        output.status.success(),
        "command failed with {:?}\nstdout:\n{}\nstderr:\n{}",
        output.status.code(),
        stdout(output),
        stderr(output)
    );
}

fn assert_failure(output: &Output) {
    assert!(
        !output.status.success(),
        "command unexpectedly succeeded\nstdout:\n{}\nstderr:\n{}",
        stdout(output),
        stderr(output)
    );
}

/// Runs `info ...`, asserts success and parses the JSON printed on stdout.
fn info_json(args: &[&str], env: &[(&str, &str)]) -> (Output, Value) {
    let output = run(args, env);
    assert_success(&output);
    let payload: Value = serde_json::from_str(&stdout(&output))
        .unwrap_or_else(|err| panic!("invalid JSON ({err}):\n{}", stdout(&output)));
    (output, payload)
}

/// Lists `(name, len, mtime)` for every entry in `dir` to prove that a
/// read-only command did not create or modify anything.
fn snapshot_dir(dir: &Path) -> Vec<(String, u64, SystemTime)> {
    let mut entries: Vec<(String, u64, SystemTime)> = std::fs::read_dir(dir)
        .unwrap_or_else(|err| panic!("read {}: {err}", dir.display()))
        .map(|entry| {
            let entry = entry.expect("directory entry");
            let metadata = entry.metadata().expect("entry metadata");
            (
                entry.file_name().to_string_lossy().into_owned(),
                metadata.len(),
                metadata.modified().expect("entry mtime"),
            )
        })
        .collect();
    entries.sort();
    entries
}

#[test]
fn info_on_missing_dir_is_read_only_and_reports_full_default_config() {
    let tmp = TempDir::new().expect("tempdir");
    let data_dir = tmp.path().join("data-missing");
    let data_dir_arg = data_dir.to_str().expect("utf-8 temp path");

    let (_, payload) = info_json(&["info", "--data-dir", data_dir_arg], &[]);

    assert!(
        !data_dir.exists(),
        "info must not create the data directory"
    );
    assert_eq!(payload["read_only"], true);
    assert!(
        payload["stats"].is_null(),
        "stats must be null without --create"
    );
    assert_eq!(payload["data_dir"]["path"].as_str(), Some(data_dir_arg));
    assert_eq!(payload["data_dir"]["exists"], false);
    assert_eq!(payload["data_dir"]["initialized"], false);

    let config = &payload["config"];
    assert_eq!(config["data_dir"].as_str(), Some(data_dir_arg));
    assert_eq!(config["bind"], "127.0.0.1:8080");
    assert_eq!(config["anchor_stride"], 8);
    assert_eq!(config["wal_sync"], "deferred");
    assert_eq!(config["change_ring"], 65536);
    assert_eq!(config["compress_metrics"], true);
    assert_eq!(config["workers"], true);
    assert_eq!(config["worker_concurrency"], 2);
    assert_eq!(config["max_body_bytes"], 32 * 1024 * 1024);
    assert_eq!(config["default_limit"], 1000);
    assert_eq!(config["metrics_flush_secs"], 10);
    assert_eq!(config["checkpoint_secs"], 60);
    assert_eq!(config["catalog_persist_secs"], 30);
    assert_eq!(config["retention_secs"], 300);
    assert_eq!(config["retention_days"], 7);
    assert_eq!(config["lease_ms"], 15000);
    assert_eq!(config["auth_enabled"], false);
    assert_eq!(config["cors_origins"], serde_json::json!([]));
    assert_eq!(config["request_timeout_ms"], 30000);
    assert_eq!(config["rate_limit_rps"], 0);
    assert_eq!(config["rate_limit_burst"], 0);
    assert_eq!(config["max_in_flight"], 0);
    assert!(
        config.get("api_token").is_none(),
        "the token is never exposed in config JSON: {config}"
    );
    assert_eq!(
        config.as_object().expect("config object").len(),
        22,
        "config JSON must expose every ServerConfig field: {config}"
    );
}

#[test]
fn info_reflects_environment_overrides_for_every_field() {
    let tmp = TempDir::new().expect("tempdir");
    let data_dir = tmp.path().join("env-data");
    let data_dir_arg = data_dir.to_str().expect("utf-8 temp path");
    let env = [
        ("NC_DATA_DIR", data_dir_arg),
        ("NC_BIND", "127.0.0.1:19090"),
        ("NC_ANCHOR_STRIDE", "16"),
        ("NC_WAL_SYNC", "always"),
        ("NC_CHANGE_RING", "128"),
        ("NC_COMPRESS_METRICS", "no"),
        ("NC_WORKERS", "off"),
        ("NC_WORKER_CONCURRENCY", "3"),
        ("NC_MAX_BODY_BYTES", "4096"),
        ("NC_DEFAULT_LIMIT", "50"),
        ("NC_METRICS_FLUSH_SECS", "11"),
        ("NC_CHECKPOINT_SECS", "61"),
        ("NC_CATALOG_PERSIST_SECS", "31"),
        ("NC_RETENTION_SECS", "301"),
        ("NC_RETENTION_DAYS", "0"),
        ("NC_LEASE_MS", "2000"),
        ("NC_API_TOKEN", "cli-secret-token"),
        (
            "NC_CORS_ORIGINS",
            "https://console.example/, http://localhost:5173",
        ),
        ("NC_REQUEST_TIMEOUT_MS", "1234"),
        ("NC_RATE_LIMIT_RPS", "25"),
        ("NC_RATE_LIMIT_BURST", "50"),
        ("NC_MAX_IN_FLIGHT", "7"),
    ];

    // No --data-dir flag: the data directory comes from NC_DATA_DIR.
    let (_, payload) = info_json(&["info"], &env);

    assert!(
        !data_dir.exists(),
        "info must not create the data directory"
    );
    assert_eq!(payload["data_dir"]["exists"], false);
    assert_eq!(payload["data_dir"]["initialized"], false);

    let config = &payload["config"];
    assert_eq!(config["data_dir"].as_str(), Some(data_dir_arg));
    assert_eq!(config["bind"], "127.0.0.1:19090");
    assert_eq!(config["anchor_stride"], 16);
    assert_eq!(config["wal_sync"], "always");
    assert_eq!(config["change_ring"], 128);
    assert_eq!(config["compress_metrics"], false);
    assert_eq!(config["workers"], false);
    assert_eq!(config["worker_concurrency"], 3);
    assert_eq!(config["max_body_bytes"], 4096);
    assert_eq!(config["default_limit"], 50);
    assert_eq!(config["metrics_flush_secs"], 11);
    assert_eq!(config["checkpoint_secs"], 61);
    assert_eq!(config["catalog_persist_secs"], 31);
    assert_eq!(config["retention_secs"], 301);
    assert_eq!(config["retention_days"], 0);
    assert_eq!(config["lease_ms"], 2000);
    assert_eq!(config["auth_enabled"], true);
    assert_eq!(
        config["cors_origins"],
        serde_json::json!(["https://console.example", "http://localhost:5173"])
    );
    assert_eq!(config["request_timeout_ms"], 1234);
    assert_eq!(config["rate_limit_rps"], 25);
    assert_eq!(config["rate_limit_burst"], 50);
    assert_eq!(config["max_in_flight"], 7);
    assert!(
        !payload.to_string().contains("cli-secret-token"),
        "the API token must never appear in `info` output: {payload}"
    );
    assert!(config.get("api_token").is_none());
}

#[test]
fn anchor_stride_env_applies_and_the_flag_overrides_it() {
    let tmp = TempDir::new().expect("tempdir");
    let data_dir = tmp.path().join("stride-data");
    let data_dir_arg = data_dir.to_str().expect("utf-8 temp path");

    // NC_ANCHOR_STRIDE=16 must really reach the resolved configuration.
    let (_, payload) = info_json(
        &["info", "--data-dir", data_dir_arg],
        &[("NC_ANCHOR_STRIDE", "16")],
    );
    assert_eq!(payload["config"]["anchor_stride"], 16);

    // --anchor-stride 32 must beat the environment value.
    let (_, payload) = info_json(
        &["info", "--data-dir", data_dir_arg, "--anchor-stride", "32"],
        &[("NC_ANCHOR_STRIDE", "16")],
    );
    assert_eq!(payload["config"]["anchor_stride"], 32);

    assert!(!data_dir.exists(), "info remains read-only");
}

#[test]
fn config_flags_override_the_environment_for_every_cli_knob() {
    let tmp = TempDir::new().expect("tempdir");
    let env_dir = tmp.path().join("env-data");
    let flag_dir = tmp.path().join("flag-data");
    let env_dir_arg = env_dir.to_str().expect("utf-8 temp path");
    let flag_dir_arg = flag_dir.to_str().expect("utf-8 temp path");
    let env = [
        ("NC_DATA_DIR", env_dir_arg),
        ("NC_BIND", "127.0.0.1:1111"),
        ("NC_ANCHOR_STRIDE", "16"),
        ("NC_WAL_SYNC", "deferred"),
        ("NC_WORKERS", "true"),
    ];

    let (_, payload) = info_json(
        &[
            "info",
            "--data-dir",
            flag_dir_arg,
            "--bind",
            "127.0.0.1:2222",
            "--anchor-stride",
            "32",
            "--sync-wal",
            "--no-workers",
        ],
        &env,
    );

    let config = &payload["config"];
    assert_eq!(config["data_dir"].as_str(), Some(flag_dir_arg));
    assert_eq!(config["bind"], "127.0.0.1:2222");
    assert_eq!(config["anchor_stride"], 32);
    assert_eq!(config["wal_sync"], "always");
    assert_eq!(config["workers"], false);

    assert!(
        !env_dir.exists(),
        "the overridden NC_DATA_DIR must not be touched"
    );
    assert!(
        !flag_dir.exists(),
        "info must not create the flag data directory"
    );
}

#[test]
fn invalid_environment_values_fail_loudly() {
    let tmp = TempDir::new().expect("tempdir");
    let data_dir = tmp.path().join("invalid-env-data");
    let data_dir_arg = data_dir.to_str().expect("utf-8 temp path");

    let cases = [
        ("NC_ANCHOR_STRIDE", "0", "1..=1024"),
        ("NC_ANCHOR_STRIDE", "not-a-number", "1..=1024"),
        ("NC_ANCHOR_STRIDE", "1025", "1..=1024"),
        ("NC_WORKERS", "maybe", "boolean"),
        ("NC_WAL_SYNC", "bogus", "always"),
        ("NC_WORKER_CONCURRENCY", "0", "1..=1024"),
        ("NC_LEASE_MS", "49", "50..=3600000"),
        ("NC_REQUEST_TIMEOUT_MS", "3600001", "0..=3600000"),
        ("NC_RATE_LIMIT_RPS", "100001", "0..=100000"),
        ("NC_RATE_LIMIT_BURST", "1000001", "0..=1000000"),
        ("NC_MAX_IN_FLIGHT", "100001", "0..=100000"),
        ("NC_CORS_ORIGINS", "https://console.example/path", "origin"),
    ];

    for (key, value, needle) in cases {
        let output = run(&["info", "--data-dir", data_dir_arg], &[(key, value)]);
        assert_failure(&output);
        let err = stderr(&output);
        assert!(
            err.contains(key),
            "stderr for {key}={value} should name the variable:\n{err}"
        );
        assert!(
            err.contains(value),
            "stderr for {key}={value} should include the offending value:\n{err}"
        );
        assert!(
            err.contains(needle),
            "stderr for {key}={value} should explain the expectation ({needle}):\n{err}"
        );
        assert!(
            !data_dir.exists(),
            "invalid configuration must fail before creating the data directory"
        );
    }
}

#[test]
fn invalid_api_token_is_rejected_without_echoing_the_secret() {
    let tmp = TempDir::new().expect("tempdir");
    let data_dir = tmp.path().join("token-data");
    let data_dir_arg = data_dir.to_str().expect("utf-8 temp path");
    let secret = "super-secret value";

    let output = run(
        &["info", "--data-dir", data_dir_arg],
        &[("NC_API_TOKEN", secret)],
    );
    assert_failure(&output);
    let err = stderr(&output);
    assert!(err.contains("NC_API_TOKEN"), "{err}");
    assert!(err.contains("<redacted>"), "{err}");
    assert!(
        !err.contains("super-secret"),
        "the token must not be echoed in an error message:\n{err}"
    );
    assert!(
        !data_dir.exists(),
        "invalid config must fail before touching the dir"
    );

    // Whitespace-only tokens mean "authentication disabled".
    let (_, payload) = info_json(
        &["info", "--data-dir", data_dir_arg],
        &[("NC_API_TOKEN", "   ")],
    );
    assert_eq!(payload["config"]["auth_enabled"], false);
    assert!(payload["config"].get("api_token").is_none());
}

#[test]
fn info_create_explicitly_initializes_and_prints_stats() {
    let tmp = TempDir::new().expect("tempdir");
    let data_dir = tmp.path().join("created-data");
    let data_dir_arg = data_dir.to_str().expect("utf-8 temp path");

    let (_, payload) = info_json(&["info", "--data-dir", data_dir_arg, "--create"], &[]);

    assert!(
        data_dir.is_dir(),
        "--create should create the data directory"
    );
    assert!(
        data_dir.join("meta.db").is_file(),
        "--create should open meta.db"
    );
    assert!(
        !data_dir.join("data.lock").exists(),
        "the lock is released on exit"
    );
    assert_eq!(payload["read_only"], false);
    assert_eq!(payload["data_dir"]["exists"], true);
    assert_eq!(payload["data_dir"]["initialized"], true);
    let stats = payload["stats"].as_object().expect("stats object");
    for key in [
        "entities",
        "relations",
        "versions",
        "commit_seq",
        "series",
        "segments",
        "points_ingested_since_start",
    ] {
        assert!(stats.contains_key(key), "stats missing {key}: {stats:?}");
    }
    assert_eq!(payload["stats"]["entities"], 0);
    assert_eq!(payload["stats"]["versions"], 0);

    // Default `info` on the now-initialized directory is still read-only:
    // it reports the state, prints no stats and leaves every file untouched.
    let before = snapshot_dir(&data_dir);
    let (_, payload) = info_json(&["info", "--data-dir", data_dir_arg], &[]);
    assert_eq!(payload["read_only"], true);
    assert!(payload["stats"].is_null());
    assert_eq!(payload["data_dir"]["exists"], true);
    assert_eq!(payload["data_dir"]["initialized"], true);
    assert_eq!(payload["config"]["anchor_stride"], 8);
    let after = snapshot_dir(&data_dir);
    assert_eq!(
        before, after,
        "read-only info on an initialized directory must not write files (job rows, locks or WAL)"
    );
    assert!(!data_dir.join("data.lock").exists());
}

#[test]
fn info_leaves_an_existing_empty_directory_empty() {
    let tmp = TempDir::new().expect("tempdir");
    let data_dir = tmp.path().join("empty-data");
    std::fs::create_dir(&data_dir).expect("create empty data dir");
    assert_eq!(std::fs::read_dir(&data_dir).unwrap().count(), 0);

    let (_, payload) = info_json(
        &[
            "info",
            "--data-dir",
            data_dir.to_str().expect("utf-8 temp path"),
        ],
        &[],
    );

    assert_eq!(payload["read_only"], true);
    assert!(payload["stats"].is_null());
    assert_eq!(payload["data_dir"]["exists"], true);
    assert_eq!(payload["data_dir"]["initialized"], false);
    assert_eq!(
        std::fs::read_dir(&data_dir).unwrap().count(),
        0,
        "read-only info must not create any file in an existing empty data directory"
    );
}

#[test]
fn demo_requires_a_fresh_directory_unless_forced() {
    let tmp = TempDir::new().expect("tempdir");
    let data_dir = tmp.path().join("demo-data");
    let data_dir_arg = data_dir.to_str().expect("utf-8 temp path");

    let first = run(&["demo", "--windows", "2", "--data-dir", data_dir_arg], &[]);
    assert_success(&first);
    let transcript = stdout(&first);
    assert!(
        transcript.contains("AS OF +5min"),
        "transcript:\n{transcript}"
    );
    assert!(
        transcript.contains("TRAVERSE api-1"),
        "transcript:\n{transcript}"
    );
    assert!(transcript.contains("storage:"), "transcript:\n{transcript}");
    assert!(data_dir.is_dir(), "demo should create the data directory");

    // A second run against the populated directory is rejected by default.
    let before = snapshot_dir(&data_dir);
    let second = run(&["demo", "--windows", "2", "--data-dir", data_dir_arg], &[]);
    assert_failure(&second);
    let err = stderr(&second).to_lowercase();
    assert!(err.contains("not empty"), "stderr:\n{err}");
    assert!(err.contains("--force"), "stderr:\n{err}");
    assert_eq!(
        before,
        snapshot_dir(&data_dir),
        "a rejected demo run must not modify the data directory"
    );

    // --force is the explicit opt-in to append (the seed is not idempotent).
    let forced = run(
        &[
            "demo",
            "--windows",
            "2",
            "--data-dir",
            data_dir_arg,
            "--force",
        ],
        &[],
    );
    assert_success(&forced);
    let transcript = stdout(&forced);
    assert!(
        transcript.contains("AS OF +5min"),
        "transcript:\n{transcript}"
    );
    assert!(transcript.contains("storage:"), "transcript:\n{transcript}");
}

#[test]
fn demo_accepts_an_existing_empty_directory() {
    let tmp = TempDir::new().expect("tempdir");
    let data_dir = tmp.path().join("empty-demo-data");
    std::fs::create_dir(&data_dir).expect("create empty data dir");
    assert_eq!(std::fs::read_dir(&data_dir).unwrap().count(), 0);

    let output = run(
        &[
            "demo",
            "--windows",
            "1",
            "--data-dir",
            data_dir.to_str().expect("utf-8 temp path"),
        ],
        &[],
    );

    assert_success(&output);
    assert!(
        stdout(&output).contains("storage:"),
        "transcript:\n{}",
        stdout(&output)
    );
    assert!(data_dir.join("meta.db").is_file());
}

#[test]
fn demo_windows_are_bounded() {
    let tmp = TempDir::new().expect("tempdir");

    for windows in ["0", "1001"] {
        let data_dir = tmp.path().join(format!("windows-{windows}"));
        let data_dir_arg = data_dir.to_str().expect("utf-8 temp path");
        let output = run(
            &["demo", "--windows", windows, "--data-dir", data_dir_arg],
            &[],
        );
        assert_failure(&output);
        let err = stderr(&output);
        assert!(
            err.contains("--windows"),
            "stderr for --windows {windows} should name the flag:\n{err}"
        );
        assert!(
            err.contains("1..=1000"),
            "stderr for --windows {windows} should name the range:\n{err}"
        );
        assert!(
            !data_dir.exists(),
            "--windows {windows} must be rejected before any data-directory side effect"
        );
    }

    // The lower bound is accepted.
    let data_dir = tmp.path().join("windows-1");
    let output = run(
        &[
            "demo",
            "--windows",
            "1",
            "--data-dir",
            data_dir.to_str().expect("utf-8 temp path"),
        ],
        &[],
    );
    assert_success(&output);
    assert!(stdout(&output).contains("storage:"));
}

#[test]
fn invalid_nc_log_warns_but_does_not_abort() {
    let tmp = TempDir::new().expect("tempdir");
    let data_dir = tmp.path().join("log-data");

    let output = run(
        &[
            "info",
            "--data-dir",
            data_dir.to_str().expect("utf-8 temp path"),
        ],
        &[("NC_LOG", "bogus=notalevel")],
    );

    assert_success(&output);
    let err = stderr(&output);
    assert!(err.contains("warning"), "stderr:\n{err}");
    assert!(err.contains("NC_LOG"), "stderr:\n{err}");
    assert!(err.contains("info"), "stderr:\n{err}");
    let payload: Value =
        serde_json::from_str(&stdout(&output)).expect("stdout should still be valid JSON");
    assert_eq!(payload["read_only"], true);
    assert!(!data_dir.exists(), "info remains read-only");
}

#[test]
fn help_documents_side_effects_and_limits() {
    let serve_help = run(&["serve", "--help"], &[]);
    assert_success(&serve_help);
    let text = stdout(&serve_help);
    for flag in [
        "--data-dir",
        "--bind",
        "--anchor-stride",
        "--sync-wal",
        "--no-workers",
    ] {
        assert!(
            text.contains(flag),
            "serve --help should mention {flag}:\n{text}"
        );
    }

    let info_help = run(&["info", "--help"], &[]);
    assert_success(&info_help);
    let text = stdout(&info_help);
    assert!(text.contains("--create"), "info --help:\n{text}");
    assert!(text.contains("read-only"), "info --help:\n{text}");
    assert!(
        text.contains("job rows") || text.contains("SQLite"),
        "info --help should document the --create side effect:\n{text}"
    );

    let demo_help = run(&["demo", "--help"], &[]);
    assert_success(&demo_help);
    let text = stdout(&demo_help);
    assert!(text.contains("--force"), "demo --help:\n{text}");
    assert!(text.contains("--windows"), "demo --help:\n{text}");
    assert!(
        text.contains("1..=1000"),
        "demo --help should document the limit:\n{text}"
    );
    assert!(
        text.contains("non-empty") && text.contains("idempotent"),
        "demo --help should document fresh-vs-reuse behavior:\n{text}"
    );
}
