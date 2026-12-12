use crate::app_paths::user_home_dir;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Exact IPC channel allowlist permitted for SSH remote windows (Antigravity 2.40.0 parity).
pub const REMOTE_ALLOWED_IPC_CHANNELS: &[&str] = &[
    "notification:send",
    "notification:open-system-preferences",
    "storage:get-items",
    "storage:update-items",
    "agent:update-active-count",
    "window:set-title-bar-overlay",
    "window:minimize",
    "window:maximize",
    "window:unmaximize",
    "window:is-maximized",
    "window:close",
    "window:toggle-devtools",
    "window:show-context-menu",
    "window:close-context-menu",
    "window:zoom-in",
    "window:zoom-out",
    "window:reset-zoom",
    "shell:open-external",
    "app:relaunch",
    "extensions:send-authorities",
    "mic:get-access-status",
    "mic:open-system-preferences",
    "ssh:get-state",
    "ssh:open-local-window",
    "ssh:stop-server",
    "ssh:take-intent",
];

pub fn is_channel_allowed_for_remote_window(channel: &str) -> bool {
    REMOTE_ALLOWED_IPC_CHANNELS.contains(&channel)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WslState {
    pub available: bool,
    pub distros: Vec<String>,
    pub active_distro: Option<String>,
    pub status: String, // "idle" | "connecting" | "connected" | "error"
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SshHostEntry {
    pub alias: String,
    pub host_name: Option<String>,
    pub user: Option<String>,
    pub port: Option<u16>,
    pub identity_file: Option<String>,
    pub proxy_jump: Option<String>,
    pub source: String, // "config" | "recent"
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SshState {
    pub status: String, // "disconnected" | "connecting" | "connected" | "error"
    pub destination: Option<String>,
    pub config_path: Option<String>,
    pub recent_hosts: Vec<String>,
    pub pending_intent: Option<Value>,
    pub error: Option<String>,
}

/// Manages WSL and SSH Remote environments for Antigravity 2.40.0 parity.
pub struct RemoteEnvManager {
    wsl_state: RwLock<WslState>,
    ssh_state: RwLock<SshState>,
}

impl Default for RemoteEnvManager {
    fn default() -> Self {
        Self::new()
    }
}

impl RemoteEnvManager {
    pub fn new() -> Self {
        let default_ssh_cfg = user_home_dir().map(|h| h.join(".ssh").join("config"));
        Self {
            wsl_state: RwLock::new(WslState {
                available: false,
                distros: Vec::new(),
                active_distro: None,
                status: "idle".to_string(),
                error: None,
            }),
            ssh_state: RwLock::new(SshState {
                status: "disconnected".to_string(),
                destination: None,
                config_path: default_ssh_cfg.map(|p| p.display().to_string()),
                recent_hosts: Vec::new(),
                pending_intent: None,
                error: None,
            }),
        }
    }

    /// Refreshes and returns live WSL availability and installed Linux distributions.
    pub fn get_wsl_state(&self) -> WslState {
        let distros = discover_wsl_distros();
        let mut g = self.wsl_state.write();
        g.available = !distros.is_empty();
        g.distros = distros;
        g.clone()
    }

    /// Validates target WSL distro and marks connection request state.
    pub fn connect_wsl(&self, distro: &str) -> Result<WslState, String> {
        let clean = distro.trim();
        if clean.is_empty() {
            return Err("WSL distro name cannot be empty".to_string());
        }
        let distros = discover_wsl_distros();
        if !distros.iter().any(|d| d.eq_ignore_ascii_case(clean)) {
            return Err(format!("WSL distro `{clean}` not found"));
        }
        let mut g = self.wsl_state.write();
        g.available = true;
        g.distros = distros;
        g.active_distro = Some(clean.to_string());
        g.status = "connected".to_string();
        g.error = None;
        Ok(g.clone())
    }

    pub fn get_ssh_state(&self) -> SshState {
        self.ssh_state.read().clone()
    }

    pub fn set_ssh_config_file(&self, path: PathBuf) -> SshState {
        let mut g = self.ssh_state.write();
        g.config_path = Some(path.display().to_string());
        g.clone()
    }

    pub fn list_ssh_hosts(&self) -> Vec<SshHostEntry> {
        let g = self.ssh_state.read();
        let mut entries = Vec::new();
        let mut seen = HashSet::new();

        if let Some(cfg_path) = &g.config_path {
            if let Ok(content) = fs::read_to_string(cfg_path) {
                for entry in parse_ssh_config(&content) {
                    if seen.insert(entry.alias.clone()) {
                        entries.push(entry);
                    }
                }
            }
        }

        for recent in &g.recent_hosts {
            if seen.insert(recent.clone()) {
                entries.push(SshHostEntry {
                    alias: recent.clone(),
                    host_name: Some(recent.clone()),
                    user: None,
                    port: None,
                    identity_file: None,
                    proxy_jump: None,
                    source: "recent".to_string(),
                });
            }
        }
        entries
    }

    pub fn connect_ssh(&self, destination: &str) -> Result<SshState, String> {
        let clean = destination.trim();
        if !is_valid_ssh_destination(clean) {
            return Err(format!("Invalid SSH destination `{clean}`"));
        }
        let mut g = self.ssh_state.write();
        g.destination = Some(clean.to_string());
        g.status = "connecting".to_string();
        g.error = None;
        if !g.recent_hosts.iter().any(|h| h == clean) {
            g.recent_hosts.insert(0, clean.to_string());
            g.recent_hosts.truncate(20);
        }
        Ok(g.clone())
    }

    pub fn forget_recent_ssh_host(&self, host: &str) -> SshState {
        let mut g = self.ssh_state.write();
        g.recent_hosts.retain(|h| h != host);
        g.clone()
    }

    pub fn stop_ssh_server(&self) -> SshState {
        let mut g = self.ssh_state.write();
        g.status = "disconnected".to_string();
        g.destination = None;
        g.clone()
    }

    pub fn take_ssh_intent(&self) -> Value {
        self.ssh_state
            .write()
            .pending_intent
            .take()
            .unwrap_or(Value::Null)
    }

    pub fn set_ssh_intent(&self, intent: Value) {
        self.ssh_state.write().pending_intent = Some(intent);
    }

    pub fn ssh_summary_json(&self) -> Value {
        json!({
            "state": self.get_ssh_state(),
            "hosts": self.list_ssh_hosts(),
        })
    }
}

/// Discovers installed WSL distros via `wsl.exe --list --quiet`, decoding UTF-16LE cleanly.
pub fn discover_wsl_distros() -> Vec<String> {
    if !cfg!(windows) {
        return Vec::new();
    }
    let mut cmd = Command::new("wsl.exe");
    cmd.args(["--list", "--quiet"]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let Ok(out) = cmd.output() else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    decode_wsl_output(&out.stdout)
}

/// Decodes Windows `wsl.exe` output (which is UTF-16LE by default, or UTF-8 when `WSL_UTF8=1`).
pub fn decode_wsl_output(bytes: &[u8]) -> Vec<String> {
    let text = if bytes.len() >= 2 && bytes[1] == 0 {
        let u16s: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&u16s)
    } else {
        String::from_utf8_lossy(bytes).to_string()
    };

    text.lines()
        .map(|l| l.trim().trim_start_matches('\u{feff}').to_string())
        .filter(|l| !l.is_empty())
        .collect()
}

/// Parses OpenSSH `~/.ssh/config` into structured `Host` entries (skipping wildcard `*` blocks).
pub fn parse_ssh_config(content: &str) -> Vec<SshHostEntry> {
    let mut result = Vec::new();
    let mut current: Vec<SshHostEntry> = Vec::new();

    for raw_line in content.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let mut parts = line.splitn(2, |c: char| c.is_whitespace() || c == '=');
        let key = parts.next().unwrap_or("").trim().to_ascii_lowercase();
        let val = parts
            .next()
            .unwrap_or("")
            .trim()
            .trim_start_matches('=')
            .trim();
        if val.is_empty() {
            continue;
        }

        if key == "host" {
            result.append(&mut current);
            for alias in val.split_whitespace() {
                if alias.contains('*') || alias.contains('?') || alias.starts_with('!') {
                    continue;
                }
                current.push(SshHostEntry {
                    alias: alias.to_string(),
                    host_name: None,
                    user: None,
                    port: None,
                    identity_file: None,
                    proxy_jump: None,
                    source: "config".to_string(),
                });
            }
        } else {
            for entry in &mut current {
                match key.as_str() {
                    "hostname" => entry.host_name = Some(val.to_string()),
                    "user" => entry.user = Some(val.to_string()),
                    "port" => entry.port = val.parse::<u16>().ok(),
                    "identityfile" => entry.identity_file = Some(val.to_string()),
                    "proxyjump" => entry.proxy_jump = Some(val.to_string()),
                    _ => {}
                }
            }
        }
    }
    result.extend(current);
    result
}

/// Validates SSH destination string against command-injection/option-injection (`-o...`).
pub fn is_valid_ssh_destination(dest: &str) -> bool {
    if dest.is_empty() || dest.starts_with('-') || dest.len() > 256 {
        return false;
    }
    dest.chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '@' | ':' | '[' | ']'))
}

/// Helper for checking if a custom SSH config file exists on disk.
pub fn ssh_config_exists(path: &Path) -> bool {
    path.is_file()
}

/// Translates a Windows local/UNC/WSL path into its Linux path inside WSL:
/// - `C:\Users\Kirill\proj` or `\\?\C:\Users\Kirill\proj` -> `/mnt/c/Users/Kirill/proj`
/// - `\\wsl.localhost\Ubuntu\home\dev` or `\\wsl$\Ubuntu\home\dev` -> `/home/dev`
/// - `/already/posix` -> `/already/posix`
pub fn windows_path_to_wsl(path: &Path) -> Option<String> {
    let raw = path.to_string_lossy().trim().to_string();
    if raw.is_empty() {
        return None;
    }

    // Handle leading-slash Windows drive URI paths (`/C:/Users/...`) before POSIX passthrough
    let raw_bytes = raw.as_bytes();
    let raw = if raw_bytes.len() >= 3
        && (raw_bytes[0] == b'/' || raw_bytes[0] == b'\\')
        && raw_bytes[1].is_ascii_alphabetic()
        && raw_bytes[2] == b':'
    {
        raw[1..].to_string()
    } else {
        raw
    };

    // Already a Linux/POSIX absolute path
    if raw.starts_with('/') && !raw.starts_with("//") {
        return Some(raw);
    }

    // Normalize extended-length verbatim prefixes (`\\?\UNC\...` and `\\?\C:\...`)
    let stripped = if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        raw
    };

    // Handle WSL UNC shares (`\\wsl.localhost\<distro>\...` or `\\wsl$\<distro>\...`)
    let lower = stripped.to_ascii_lowercase();
    for prefix in [
        r"\\wsl.localhost\",
        r"\\wsl$\",
        "//wsl.localhost/",
        "//wsl$/",
    ] {
        if lower.starts_with(prefix) {
            let after_prefix = &stripped[prefix.len()..];
            let norm = after_prefix.replace('\\', "/");
            let (distro_seg, rest) = match norm.split_once('/') {
                Some((d, tail)) => (d.trim(), tail.trim_start_matches('/')),
                None => (norm.trim(), ""),
            };
            if distro_seg.is_empty() {
                return None;
            }
            let trimmed = rest.trim_end_matches('/');
            return Some(if trimmed.is_empty() {
                "/".to_string()
            } else {
                format!("/{trimmed}")
            });
        }
    }

    // Handle Windows drive paths (`C:\...`, `C:/...`, or `C:`)
    let bytes = stripped.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        let drive = (bytes[0] as char).to_ascii_lowercase();
        let tail = stripped[2..].replace('\\', "/");
        let clean_tail = tail.trim_matches('/');
        return Some(if clean_tail.is_empty() {
            format!("/mnt/{drive}")
        } else {
            format!("/mnt/{drive}/{clean_tail}")
        });
    }

    None
}

/// Translates a WSL Linux absolute path back to a Windows path for a given distro:
/// - `/mnt/c/Users/Kirill` -> `C:\Users\Kirill`
/// - `/home/dev/proj` -> `\\wsl.localhost\<distro>\home\dev\proj`
pub fn wsl_path_to_windows(distro: &str, linux_path: &str) -> Option<PathBuf> {
    let p = linux_path.trim();
    if !p.starts_with('/') {
        return None;
    }
    if let Some(after_mnt) = p.strip_prefix("/mnt/") {
        let mut chars = after_mnt.chars();
        if let Some(drive) = chars.next() {
            if drive.is_ascii_alphabetic() {
                let rest = chars.as_str();
                if rest.is_empty() || rest.starts_with('/') {
                    let win_drive = drive.to_ascii_uppercase();
                    let tail = rest.trim_start_matches('/').replace('/', r"\");
                    return Some(PathBuf::from(if tail.is_empty() {
                        format!("{win_drive}:\\")
                    } else {
                        format!("{win_drive}:\\{tail}")
                    }));
                }
            }
        }
    }
    let clean_distro = distro.trim();
    if clean_distro.is_empty()
        || clean_distro.contains('/')
        || clean_distro.contains('\\')
        || clean_distro.contains("..")
    {
        return None;
    }
    let tail = p.trim_matches('/').replace('/', r"\");
    Some(PathBuf::from(if tail.is_empty() {
        format!(r"\\wsl.localhost\{clean_distro}")
    } else {
        format!(r"\\wsl.localhost\{clean_distro}\{tail}")
    }))
}
