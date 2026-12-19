//! Shared helpers for the crash/recovery and HTTP regression integration tests.
#![allow(dead_code)]

use std::fs::File;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use nc_server::api::router;
use nc_server::config::ServerConfig;
use nc_server::state::AppState;
use serde_json::Value;
use tempfile::TempDir;
use tower::ServiceExt;

/// Serializes tests that spawn a `netchronicle serve` child process. The helper
/// selects a free TCP port and then starts the child, which is inherently a
/// check-then-use window; letting two such tests overlap can make one child
/// fail to bind (or talk to the wrong server). Hold this guard for the whole
/// test so only one real-server test runs at a time within this binary.
pub fn serialize_server_processes() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// In-process HTTP harness backed by the real router and a temporary data dir.
pub struct AppHarness {
    _tmp: TempDir,
    state: Arc<AppState>,
    app: Router,
}

impl AppHarness {
    /// Creates a harness with background workers disabled.
    pub fn new() -> Self {
        let tmp = tempfile::tempdir().expect("create temp dir");
        let cfg = ServerConfig {
            data_dir: tmp.path().join("data"),
            workers: false,
            ..ServerConfig::default()
        };
        let state = AppState::open(cfg).expect("open app state");
        let app = router(Arc::clone(&state));
        AppHarness {
            _tmp: tmp,
            state,
            app,
        }
    }

    /// Access to application state for direct engine assertions.
    pub fn state(&self) -> &Arc<AppState> {
        &self.state
    }

    /// Sends a GET request through the router.
    pub async fn get(&self, path: &str) -> (StatusCode, Value) {
        let req = Request::builder()
            .method("GET")
            .uri(path)
            .body(Body::empty())
            .unwrap();
        self.call(req).await
    }

    /// Sends a JSON POST request through the router.
    pub async fn post_json(&self, path: &str, body: Value) -> (StatusCode, Value) {
        let req = Request::builder()
            .method("POST")
            .uri(path)
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        self.call(req).await
    }

    async fn call(&self, req: Request<Body>) -> (StatusCode, Value) {
        let resp = self
            .app
            .clone()
            .oneshot(req)
            .await
            .expect("router request failed");
        let status = resp.status();
        let bytes = resp
            .into_body()
            .collect()
            .await
            .expect("read response body")
            .to_bytes();
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap_or(Value::Null)
        };
        (status, value)
    }
}

impl Default for AppHarness {
    fn default() -> Self {
        Self::new()
    }
}

/// Real server child process used for crash/shutdown tests.
pub struct ServerProcess {
    child: Child,
    addr: SocketAddr,
    log_path: PathBuf,
}

impl ServerProcess {
    /// Spawns `netchronicle serve` on a free loopback port and waits for health.
    pub fn start(data_dir: &Path, no_workers: bool) -> Result<Self, String> {
        let port = free_port()?;
        let addr = SocketAddr::from(([127, 0, 0, 1], port));
        let log_dir = data_dir.parent().unwrap_or_else(|| Path::new("."));
        std::fs::create_dir_all(log_dir)
            .map_err(|e| format!("create log dir {}: {e}", log_dir.display()))?;
        let log_path = log_dir.join(format!("netchronicle-{port}.log"));
        let stdout =
            File::create(&log_path).map_err(|e| format!("create {}: {e}", log_path.display()))?;
        let stderr = stdout
            .try_clone()
            .map_err(|e| format!("clone {}: {e}", log_path.display()))?;

        let mut command = Command::new(env!("CARGO_BIN_EXE_netchronicle"));
        command
            .arg("serve")
            .arg("--data-dir")
            .arg(data_dir)
            .arg("--bind")
            .arg(addr.to_string());
        command.env("NC_WORKERS", if no_workers { "false" } else { "true" });
        if no_workers {
            command.arg("--no-workers");
        }
        command
            .stdin(Stdio::null())
            .stdout(Stdio::from(stdout))
            .stderr(Stdio::from(stderr));
        let child = command
            .spawn()
            .map_err(|e| format!("spawn netchronicle: {e}"))?;
        let mut server = ServerProcess {
            child,
            addr,
            log_path,
        };
        if let Err(err) = server.wait_healthy(Duration::from_secs(10)) {
            let log = server.log_contents();
            server.kill_hard();
            return Err(format!("{err}\n--- server log ---\n{log}"));
        }
        Ok(server)
    }

    /// Address the server is listening on.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// OS process id of the running server.
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    /// Contents of the captured server log.
    pub fn log_contents(&self) -> String {
        std::fs::read_to_string(&self.log_path).unwrap_or_default()
    }

    /// Sends SIGKILL (on Unix) / forcibly terminates the child.
    pub fn kill_hard(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    /// Sends SIGTERM (Unix) and waits for a graceful exit.
    pub fn terminate_gracefully(&mut self, timeout: Duration) -> Result<ExitStatus, String> {
        #[cfg(unix)]
        {
            let status = Command::new("kill")
                .arg("-TERM")
                .arg(self.child.id().to_string())
                .status()
                .map_err(|e| format!("invoke kill -TERM: {e}"))?;
            if !status.success() {
                return Err(format!("kill -TERM failed with {status}"));
            }
        }
        #[cfg(not(unix))]
        {
            self.child
                .kill()
                .map_err(|e| format!("terminate child: {e}"))?;
        }
        self.wait_for_exit(timeout)
    }

    fn wait_for_exit(&mut self, timeout: Duration) -> Result<ExitStatus, String> {
        let deadline = Instant::now() + timeout;
        loop {
            match self.child.try_wait() {
                Ok(Some(status)) => return Ok(status),
                Ok(None) if Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(20));
                }
                Ok(None) => {
                    self.kill_hard();
                    return Err(format!("server did not exit within {timeout:?}"));
                }
                Err(e) => return Err(format!("wait for server: {e}")),
            }
        }
    }

    fn wait_healthy(&mut self, timeout: Duration) -> Result<(), String> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = self
                .child
                .try_wait()
                .map_err(|e| format!("poll server: {e}"))?
            {
                return Err(format!("server exited before becoming healthy ({status})"));
            }
            if let Ok((200, _)) = http_get(self.addr, "/v1/health") {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(format!("server did not become healthy within {timeout:?}"));
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for ServerProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Sends a GET request to a listening server and parses the JSON body.
pub fn http_get(addr: SocketAddr, path: &str) -> Result<(u16, Value), String> {
    http_request(addr, "GET", path, None)
}

/// Sends a JSON POST request to a listening server and parses the JSON body.
pub fn http_post_json(addr: SocketAddr, path: &str, body: &Value) -> Result<(u16, Value), String> {
    let bytes = serde_json::to_vec(body).map_err(|e| format!("encode request body: {e}"))?;
    http_request(addr, "POST", path, Some(&bytes))
}

fn free_port() -> Result<u16, String> {
    let listener =
        TcpListener::bind(("127.0.0.1", 0)).map_err(|e| format!("bind ephemeral port: {e}"))?;
    let addr = listener
        .local_addr()
        .map_err(|e| format!("read ephemeral address: {e}"))?;
    Ok(addr.port())
}

fn http_request(
    addr: SocketAddr,
    method: &str,
    path: &str,
    body: Option<&[u8]>,
) -> Result<(u16, Value), String> {
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(2))
        .map_err(|e| format!("connect {addr}: {e}"))?;
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .map_err(|e| format!("set read timeout: {e}"))?;
    stream
        .set_write_timeout(Some(Duration::from_secs(10)))
        .map_err(|e| format!("set write timeout: {e}"))?;

    let mut request = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nAccept: application/json\r\n"
    );
    if let Some(body) = body {
        request.push_str("Content-Type: application/json\r\n");
        request.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    request.push_str("\r\n");
    stream
        .write_all(request.as_bytes())
        .map_err(|e| format!("write request: {e}"))?;
    if let Some(body) = body {
        stream
            .write_all(body)
            .map_err(|e| format!("write request body: {e}"))?;
    }
    stream.flush().map_err(|e| format!("flush request: {e}"))?;

    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .map_err(|e| format!("read response: {e}"))?;
    let split = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or_else(|| "response has no header terminator".to_string())?;
    let head = String::from_utf8_lossy(&raw[..split]);
    let mut lines = head.split("\r\n");
    let status_line = lines
        .next()
        .ok_or_else(|| "empty status line".to_string())?;
    let status = status_line
        .split_whitespace()
        .nth(1)
        .ok_or_else(|| format!("malformed status line: {status_line}"))?
        .parse::<u16>()
        .map_err(|e| format!("parse status code: {e}"))?;

    let mut chunked = false;
    let mut content_length = None;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            let name = name.trim().to_ascii_lowercase();
            let value = value.trim();
            if name == "transfer-encoding" && value.to_ascii_lowercase().contains("chunked") {
                chunked = true;
            } else if name == "content-length" {
                content_length = value.parse::<usize>().ok();
            }
        }
    }

    let body = &raw[split + 4..];
    let body = if chunked {
        decode_chunked(body)?
    } else if let Some(len) = content_length {
        body.get(..len)
            .ok_or_else(|| format!("response shorter than content-length {len}"))?
            .to_vec()
    } else {
        body.to_vec()
    };
    let value = if body.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&body).map_err(|e| {
            format!(
                "parse JSON response (status {status}): {e}: {}",
                String::from_utf8_lossy(&body)
            )
        })?
    };
    Ok((status, value))
}

fn decode_chunked(mut data: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    loop {
        let line_end = data
            .windows(2)
            .position(|window| window == b"\r\n")
            .ok_or_else(|| "truncated chunk header".to_string())?;
        let line = std::str::from_utf8(&data[..line_end])
            .map_err(|e| format!("invalid chunk header: {e}"))?;
        let size_text = line.split(';').next().unwrap_or(line).trim();
        let size = usize::from_str_radix(size_text, 16)
            .map_err(|e| format!("invalid chunk size {size_text:?}: {e}"))?;
        data = &data[line_end + 2..];
        if size == 0 {
            return Ok(out);
        }
        let chunk = data
            .get(..size)
            .ok_or_else(|| "truncated chunk body".to_string())?;
        out.extend_from_slice(chunk);
        data = data
            .get(size + 2..)
            .ok_or_else(|| "truncated chunk terminator".to_string())?;
    }
}
