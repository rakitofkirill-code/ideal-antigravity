use crate::app_paths::{AntigravityInstall, AppPaths};
use crate::streaming::generate_random_hex_token;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const LS_API_SERVER_URL: &str = "https://generativelanguage.googleapis.com";
pub const LS_CLOUD_CODE_ENDPOINT: &str = "https://daily-cloudcode-pa.googleapis.com";
pub const LS_RESTART_EXIT_CODE: i32 = 42;
pub const LS_STARTUP_TIMEOUT: Duration = Duration::from_secs(60);
pub const MINT_MAX_WAIT: Duration = Duration::from_secs(30);
pub const MINT_RETRY_DELAY: Duration = Duration::from_millis(150);

#[derive(Debug, Clone)]
pub struct LanguageServerConfig {
    pub install: AntigravityInstall,
    pub paths: AppPaths,
    pub web_bundle_path: Option<PathBuf>,
    pub host_bridge_url: Option<String>,
    pub host_bridge_token: Option<String>,
    pub wsl_distro: Option<String>,
    pub wsl_binary_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LanguageServerStatus {
    pub running: bool,
    pub pid: Option<u32>,
    pub http_port: u16,
    pub https_port: u16,
    pub ide_version: String,
    pub web_bundle_path: Option<String>,
    pub wsl_distro: Option<String>,
    pub last_error: Option<String>,
}

/// Manages the lifecycle of Google's official, unmodified `language_server.exe`.
///
/// Strictly enforces:
/// - Never patches, writes, or modifies `language_server.exe` or its directory.
/// - Passes CSRF and HostBridge secrets via env / stdin rather than argv.
/// - Mints authenticated `#t=<bootstrapToken>` URLs via loopback `POST /auth/mint`.
pub struct LanguageServerManager {
    csrf_token: String,
    http_port: AtomicU16,
    https_port: AtomicU16,
    intentional_stop: AtomicBool,
    child: Mutex<Option<Child>>,
    stdin_keepalive: Mutex<Option<ChildStdin>>,
    last_error: Mutex<Option<String>>,
    last_config: Mutex<Option<LanguageServerConfig>>,
    recent_logs: Mutex<Vec<String>>,
}

impl Default for LanguageServerManager {
    fn default() -> Self {
        Self::new()
    }
}

impl LanguageServerManager {
    pub fn new() -> Self {
        Self {
            csrf_token: generate_random_hex_token(32),
            http_port: AtomicU16::new(0),
            https_port: AtomicU16::new(0),
            intentional_stop: AtomicBool::new(false),
            child: Mutex::new(None),
            stdin_keepalive: Mutex::new(None),
            last_error: Mutex::new(None),
            last_config: Mutex::new(None),
            recent_logs: Mutex::new(Vec::new()),
        }
    }

    pub fn csrf_token(&self) -> &str {
        &self.csrf_token
    }

    pub fn http_port(&self) -> u16 {
        self.http_port.load(Ordering::Acquire)
    }

    pub fn https_port(&self) -> u16 {
        self.https_port.load(Ordering::Acquire)
    }

    pub fn base_url(&self) -> Option<String> {
        let port = self.http_port();
        (port > 0).then(|| format!("http://127.0.0.1:{port}"))
    }

    pub fn status(&self) -> LanguageServerStatus {
        let guard = self.child.lock();
        let pid = guard.as_ref().map(|c| c.id());
        let cfg = self.last_config.lock().clone();
        LanguageServerStatus {
            running: pid.is_some() && self.http_port() > 0,
            pid,
            http_port: self.http_port(),
            https_port: self.https_port(),
            ide_version: cfg
                .as_ref()
                .map(|c| c.install.ide_version.clone())
                .unwrap_or_else(|| "2.40.0".to_string()),
            web_bundle_path: cfg
                .as_ref()
                .and_then(|c| c.web_bundle_path.as_ref())
                .map(|p| p.display().to_string()),
            wsl_distro: cfg.and_then(|c| c.wsl_distro),
            last_error: self.last_error.lock().clone(),
        }
    }

    pub fn recent_logs(&self) -> String {
        self.recent_logs.lock().join("\n")
    }

    /// Builds exact Antigravity 2.40.0+ CLI arguments for `language_server.exe`.
    pub fn build_cli_args(cfg: &LanguageServerConfig) -> Vec<String> {
        let mut args = vec![
            "--standalone".to_string(),
            "--override_ide_name".to_string(),
            "antigravity".to_string(),
            "--subclient_type".to_string(),
            "hub".to_string(),
            "--override_ide_version".to_string(),
            cfg.install.ide_version.clone(),
            "--override_user_agent_name".to_string(),
            "antigravity".to_string(),
            "--https_server_port".to_string(),
            "0".to_string(),
            "--http_server_port".to_string(),
            "0".to_string(),
            "--app_data_dir".to_string(),
            "antigravity".to_string(),
            "--api_server_url".to_string(),
            LS_API_SERVER_URL.to_string(),
            "--cloud_code_endpoint".to_string(),
            LS_CLOUD_CODE_ENDPOINT.to_string(),
            "--enable_sidecars".to_string(),
        ];

        if let Some(bundle_dir) = &cfg.web_bundle_path {
            let bundle_arg = if cfg.wsl_distro.is_some() {
                crate::remote_env::windows_path_to_wsl(bundle_dir)
                    .unwrap_or_else(|| bundle_dir.to_string_lossy().to_string())
            } else {
                bundle_dir.to_string_lossy().to_string()
            };
            args.push("--web_bundle_path".to_string());
            args.push(bundle_arg);
        }

        if cfg.host_bridge_url.is_some() && cfg.host_bridge_token.is_some() {
            if let Some(url) = &cfg.host_bridge_url {
                args.push(format!("--host_bridge_url={url}"));
                args.push("--read_host_bridge_token_from_stdin".to_string());
            }
        }

        if cfg.wsl_distro.is_some() {
            args.push("--exit_on_stdin_close".to_string());
        }

        args
    }

    /// Builds the `WSLENV` forwarding string so CSRF, auth, and translated MCP env vars
    /// actually propagate from Windows into the WSL Linux `language_server` process.
    pub fn build_wslenv(existing: &str, has_mcp_js: bool) -> String {
        let mut entries = vec![
            "ANTIGRAVITY_SERVER_CSRF_TOKEN/u",
            "AGY_REQUIRE_AUTHENTICATED_UI_BOOTSTRAP/u",
            "CHROME_DEVTOOLS_MCP_NO_CONFIG_DISCOVERY/u",
            "CHROME_DEVTOOLS_MCP_NO_USAGE_STATISTICS/u",
            "CHROME_DEVTOOLS_MCP_NO_UPDATE_CHECKS/u",
        ];
        if has_mcp_js {
            entries.push("CHROME_DEVTOOLS_MCP_JS/u");
        }
        let extra = entries.join(":");
        if existing.trim().is_empty() {
            extra
        } else {
            format!("{existing}:{extra}")
        }
    }

    /// Spawns `language_server.exe` (local or WSL), waits for its HTTP & HTTPS ports,
    /// and returns `(http_port, https_port)`.
    pub fn start(
        self: &Arc<Self>,
        cfg: LanguageServerConfig,
        on_open_url: Option<Arc<dyn Fn(String) + Send + Sync>>,
    ) -> Result<(u16, u16), String> {
        self.intentional_stop.store(false, Ordering::Release);
        *self.last_config.lock() = Some(cfg.clone());
        *self.last_error.lock() = None;

        let args = Self::build_cli_args(&cfg);
        let mut env_vars: HashMap<String, String> = HashMap::new();
        env_vars.insert(
            "ANTIGRAVITY_SERVER_CSRF_TOKEN".to_string(),
            self.csrf_token.clone(),
        );
        env_vars.insert(
            "AGY_REQUIRE_AUTHENTICATED_UI_BOOTSTRAP".to_string(),
            "1".to_string(),
        );
        env_vars.insert(
            "CHROME_DEVTOOLS_MCP_NO_CONFIG_DISCOVERY".to_string(),
            "1".to_string(),
        );
        env_vars.insert(
            "CHROME_DEVTOOLS_MCP_NO_USAGE_STATISTICS".to_string(),
            "1".to_string(),
        );
        env_vars.insert(
            "CHROME_DEVTOOLS_MCP_NO_UPDATE_CHECKS".to_string(),
            "1".to_string(),
        );

        if let Some(nm) = &cfg.install.unpacked_node_modules {
            let mcp_js = nm
                .join("chrome-devtools-mcp")
                .join("build")
                .join("src")
                .join("bin")
                .join("chrome-devtools-mcp.js");
            if mcp_js.is_file() {
                let mcp_val = if cfg.wsl_distro.is_some() {
                    crate::remote_env::windows_path_to_wsl(&mcp_js)
                        .unwrap_or_else(|| mcp_js.to_string_lossy().to_string())
                } else {
                    mcp_js.to_string_lossy().to_string()
                };
                env_vars.insert("CHROME_DEVTOOLS_MCP_JS".to_string(), mcp_val);
            }
        }

        let mut cmd = if let (Some(distro), Some(wsl_bin)) = (&cfg.wsl_distro, &cfg.wsl_binary_path)
        {
            let mut c = Command::new("wsl.exe");
            c.arg("-d")
                .arg(distro)
                .arg("--")
                .arg("env")
                .arg("ANTIGRAVITY_VSCODE_HOST=1")
                .arg(wsl_bin)
                .args(&args);
            // Forward CSRF/auth/MCP env vars into WSL via WSLENV
            let existing_wslenv = std::env::var("WSLENV").unwrap_or_default();
            let combined = Self::build_wslenv(
                &existing_wslenv,
                env_vars.contains_key("CHROME_DEVTOOLS_MCP_JS"),
            );
            c.env("WSLENV", combined);
            c
        } else {
            let mut c = Command::new(&cfg.install.language_server_bin);
            c.args(&args);
            c
        };

        for (k, v) in &env_vars {
            cmd.env(k, v);
        }

        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd.spawn().map_err(|e| {
            let msg = format!(
                "Failed to spawn `{}`: {e}",
                cfg.install.language_server_bin.display()
            );
            *self.last_error.lock() = Some(msg.clone());
            msg
        })?;

        // Deliver host bridge token via stdin and close stdin in local desktop mode
        // (matching Antigravity 2.40.0's `languageServer.js` contract).
        // In WSL mode, store the stdin handle on `self.stdin_keepalive` so it stays open
        // while running and closes cleanly when `stop()` is invoked (zero handle leak).
        if let Some(mut stdin) = child.stdin.take() {
            if let Some(token) = &cfg.host_bridge_token {
                if cfg.wsl_distro.is_some() {
                    let _ = writeln!(stdin, "{token}");
                    let _ = stdin.flush();
                    *self.stdin_keepalive.lock() = Some(stdin);
                } else {
                    let _ = write!(stdin, "{token}\n\n");
                    drop(stdin);
                }
            } else if cfg.wsl_distro.is_none() {
                drop(stdin);
            } else {
                *self.stdin_keepalive.lock() = Some(stdin);
            }
        }

        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        *self.child.lock() = Some(child);

        let log_file = File::create(cfg.paths.ls_log_path())
            .ok()
            .map(|f| Arc::new(Mutex::new(f)));

        let (tx, rx) = std::sync::mpsc::channel::<(Option<u16>, Option<u16>)>();

        if let Some(out) = stdout {
            spawn_log_reader(
                Arc::clone(self),
                Box::new(out),
                log_file.clone(),
                tx.clone(),
                on_open_url.clone(),
            );
        }
        if let Some(err) = stderr {
            spawn_log_reader(Arc::clone(self), Box::new(err), log_file, tx, on_open_url);
        }

        let deadline = Instant::now() + LS_STARTUP_TIMEOUT;
        let mut found_http: Option<u16> = None;
        let mut found_https: Option<u16> = None;

        while Instant::now() < deadline {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match rx.recv_timeout(remaining.min(Duration::from_millis(250))) {
                Ok((h, hs)) => {
                    if let Some(p) = h {
                        found_http = Some(p);
                        self.http_port.store(p, Ordering::Release);
                    }
                    if let Some(p) = hs {
                        found_https = Some(p);
                        self.https_port.store(p, Ordering::Release);
                    }
                    if let (Some(hp), Some(hsp)) = (found_http, found_https) {
                        return Ok((hp, hsp));
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    // Check if child already exited prematurely
                    if let Some(child_ref) = self.child.lock().as_mut() {
                        if let Ok(Some(status)) = child_ref.try_wait() {
                            let msg = format!(
                                "language_server exited prematurely during startup (status={status})"
                            );
                            *self.last_error.lock() = Some(msg.clone());
                            return Err(msg);
                        }
                    }
                    // If HTTP port arrived and HTTPS didn't within 3s, still allow HTTP boot
                    if let Some(hp) = found_http {
                        if found_https.is_none()
                            && deadline.saturating_duration_since(Instant::now())
                                < LS_STARTUP_TIMEOUT - Duration::from_secs(5)
                        {
                            return Ok((hp, 0));
                        }
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }

        if let Some(hp) = found_http {
            return Ok((hp, found_https.unwrap_or(0)));
        }

        let msg = "Timed out waiting for language_server.exe to report HTTP/HTTPS listening ports"
            .to_string();
        *self.last_error.lock() = Some(msg.clone());
        Err(msg)
    }

    /// Mints a single-use 60s-TTL UI bootstrap token via `POST http://127.0.0.1:<port>/auth/mint`
    /// with `x-codeium-csrf-token` and NO `Origin` header (Antigravity 2.40.0 contract).
    pub fn mint_bootstrap_token_with_retry(&self) -> Option<String> {
        let port = self.http_port();
        if port == 0 {
            return None;
        }
        mint_bootstrap_token_loopback(port, &self.csrf_token, MINT_MAX_WAIT)
    }

    /// Builds the full authenticated startup URL `http://127.0.0.1:<port>/#t=<token>` (or plain URL fallback).
    pub fn build_authenticated_ui_url(&self, host_theme: &str) -> Option<String> {
        let port = self.http_port();
        if port == 0 {
            return None;
        }
        let base = format!("http://127.0.0.1:{port}/?hostTheme={host_theme}");
        match self.mint_bootstrap_token_with_retry() {
            Some(token) => Some(format!("{base}#t={token}")),
            None => Some(base),
        }
    }

    /// Gracefully terminates the `language_server.exe` process tree on shutdown.
    pub fn stop(&self) {
        self.intentional_stop.store(true, Ordering::Release);
        self.http_port.store(0, Ordering::Release);
        self.https_port.store(0, Ordering::Release);
        // Drop WSL stdin keepalive first so `--exit_on_stdin_close` can exit cleanly
        self.stdin_keepalive.lock().take();

        let mut guard = self.child.lock();
        if let Some(mut child) = guard.take() {
            let pid = child.id();
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                let _ = Command::new("taskkill")
                    .args(["/PID", &pid.to_string(), "/T", "/F"])
                    .creation_flags(CREATE_NO_WINDOW)
                    .output();
            }
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for LanguageServerManager {
    fn drop(&mut self) {
        self.stop();
    }
}

fn spawn_log_reader(
    mgr: Arc<LanguageServerManager>,
    reader: Box<dyn Read + Send>,
    log_file: Option<Arc<Mutex<File>>>,
    tx: std::sync::mpsc::Sender<(Option<u16>, Option<u16>)>,
    on_open_url: Option<Arc<dyn Fn(String) + Send + Sync>>,
) {
    std::thread::spawn(move || {
        let buf = BufReader::new(reader);
        for line in buf.lines().map_while(Result::ok) {
            if let Some(lf) = &log_file {
                let mut f = lf.lock();
                let _ = writeln!(f, "{line}");
            }
            {
                let mut logs = mgr.recent_logs.lock();
                if logs.len() >= 500 {
                    logs.drain(0..100);
                }
                logs.push(line.clone());
            }

            let (http_p, https_p) = parse_listening_ports(&line);
            if http_p.is_some() || https_p.is_some() {
                let _ = tx.send((http_p, https_p));
            }

            if let Some(url) = extract_open_url(&line) {
                if let Some(cb) = &on_open_url {
                    cb(url);
                }
            }
        }
    });
}

/// Parses `language_server` listening port lines:
/// - `listening on random port at 54321 for HTTP`
/// - `listening on random port at 54322 for HTTPS (gRPC)`
pub fn parse_listening_ports(line: &str) -> (Option<u16>, Option<u16>) {
    let lower = line.to_ascii_lowercase();
    let Some(idx) = lower.find("listening on ") else {
        return (None, None);
    };
    let rest = &lower[idx..];
    let Some(at_idx) = rest.find(" port at ") else {
        return (None, None);
    };
    let after_at = &rest[at_idx + " port at ".len()..];
    let port_str: String = after_at
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    let Ok(port) = port_str.parse::<u16>() else {
        return (None, None);
    };
    let after_port = after_at[port_str.len()..].trim_start();
    if after_port.starts_with("for https") {
        (None, Some(port))
    } else if after_port.starts_with("for http") {
        (Some(port), None)
    } else {
        (None, None)
    }
}

/// Extracts validated `http(s)://` URL from `ANTIGRAVITY_OPEN_URL: <url>` log lines.
pub fn extract_open_url(line: &str) -> Option<String> {
    let idx = line.find("ANTIGRAVITY_OPEN_URL:")?;
    let raw = line[idx + "ANTIGRAVITY_OPEN_URL:".len()..].trim();
    let candidate = raw.split_whitespace().next()?;
    let parsed = url::Url::parse(candidate).ok()?;
    if parsed.scheme() == "http" || parsed.scheme() == "https" {
        Some(parsed.to_string())
    } else {
        None
    }
}

/// Pure-Rust loopback HTTP/1.1 client for `POST /auth/mint` (omits `Origin` header by design).
pub fn mint_bootstrap_token_loopback(
    port: u16,
    csrf_token: &str,
    max_wait: Duration,
) -> Option<String> {
    let deadline = Instant::now() + max_wait;
    let addr: SocketAddr = ([127, 0, 0, 1], port).into();

    loop {
        match mint_bootstrap_attempt(addr, port, csrf_token) {
            MintOutcome::Ok(token) => return Some(token),
            MintOutcome::DefinitiveFailure => return None,
            MintOutcome::RetryableFailure => {
                if Instant::now() >= deadline {
                    return None;
                }
                std::thread::sleep(MINT_RETRY_DELAY);
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum MintOutcome {
    Ok(String),
    RetryableFailure,
    DefinitiveFailure,
}

fn mint_bootstrap_attempt(addr: SocketAddr, port: u16, csrf_token: &str) -> MintOutcome {
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_secs(2)) else {
        return MintOutcome::RetryableFailure;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));

    let req = format!(
        "POST /auth/mint HTTP/1.1\r\n\
         Host: 127.0.0.1:{port}\r\n\
         Content-Type: application/json\r\n\
         Content-Length: 2\r\n\
         x-codeium-csrf-token: {csrf_token}\r\n\
         Connection: close\r\n\
         \r\n\
         {{}}"
    );
    if stream.write_all(req.as_bytes()).is_err() {
        return MintOutcome::RetryableFailure;
    }

    let mut raw = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                if raw.len() + n > 16 * 1024 {
                    return MintOutcome::DefinitiveFailure;
                }
                raw.extend_from_slice(&chunk[..n]);
            }
            Err(_) => return MintOutcome::RetryableFailure,
        }
    }

    let text = String::from_utf8_lossy(&raw);
    let Some((head, body)) = text.split_once("\r\n\r\n") else {
        return MintOutcome::RetryableFailure;
    };
    let status: u16 = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);

    if matches!(status, 502..=504) {
        return MintOutcome::RetryableFailure;
    }
    if status != 200 {
        return MintOutcome::DefinitiveFailure;
    }

    // Handle optional chunked transfer-encoding cleanly
    let clean_body = if head
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked")
    {
        decode_http_chunked(body)
    } else {
        body.trim().to_string()
    };

    if let Ok(val) = serde_json::from_str::<serde_json::Value>(&clean_body) {
        if let Some(tok) = val.get("bootstrapToken").and_then(|v| v.as_str()) {
            if !tok.is_empty() {
                return MintOutcome::Ok(tok.to_string());
            }
        }
    }
    MintOutcome::DefinitiveFailure
}

fn decode_http_chunked(input: &str) -> String {
    let mut out = String::new();
    let mut rest = input;
    while let Some((len_hex, after_len)) = rest.split_once("\r\n") {
        let Ok(len) = usize::from_str_radix(len_hex.trim(), 16) else {
            break;
        };
        if len == 0 || after_len.len() < len {
            break;
        }
        out.push_str(&after_len[..len]);
        rest = after_len[len..].trim_start_matches("\r\n");
    }
    out
}
