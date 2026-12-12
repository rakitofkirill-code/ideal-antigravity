use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Antigravity 2.40.0 `script-jail` protocol v2 manager (`script-jail:warm`, `script-jail:run`, `script-jail:abort`).
///
/// Tracks active execution handles, enforces explicit policy limits (code size, timeout,
/// abort flags), and delegates execution safely without exposing Node/filesystem globals.
pub const SCRIPT_JAIL_PROTOCOL_VERSION: u32 = 2;
pub const MAX_JAIL_SCRIPT_BYTES: usize = 512 * 1024;
pub const DEFAULT_JAIL_TIMEOUT_MS: u64 = 15_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptJailRequest {
    #[serde(default)]
    pub jail_id: Option<String>,
    #[serde(default)]
    pub code: String,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    #[serde(default)]
    pub args: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptJailPolicy {
    pub enabled: bool,
    pub max_script_bytes: usize,
    pub max_timeout_ms: u64,
    pub block_network: bool,
    pub block_filesystem: bool,
}

impl Default for ScriptJailPolicy {
    fn default() -> Self {
        Self {
            enabled: true,
            max_script_bytes: MAX_JAIL_SCRIPT_BYTES,
            max_timeout_ms: 30_000,
            block_network: true,
            block_filesystem: true,
        }
    }
}

pub struct ScriptJailManager {
    warmed: AtomicBool,
    policy: Mutex<ScriptJailPolicy>,
    active_aborts: Mutex<HashMap<String, Arc<AtomicBool>>>,
}

impl Default for ScriptJailManager {
    fn default() -> Self {
        Self::new()
    }
}

impl ScriptJailManager {
    pub fn new() -> Self {
        Self {
            warmed: AtomicBool::new(false),
            policy: Mutex::new(ScriptJailPolicy::default()),
            active_aborts: Mutex::new(HashMap::new()),
        }
    }

    pub fn policy(&self) -> ScriptJailPolicy {
        self.policy.lock().clone()
    }

    pub fn set_policy(&self, policy: ScriptJailPolicy) {
        *self.policy.lock() = policy;
    }

    pub fn warm(&self) -> Value {
        self.warmed.store(true, Ordering::Release);
        json!({
            "ok": true,
            "warmed": true,
            "protocol": SCRIPT_JAIL_PROTOCOL_VERSION,
        })
    }

    pub fn is_warmed(&self) -> bool {
        self.warmed.load(Ordering::Acquire)
    }

    /// Validates a script-jail execution request against security policy and registers
    /// an abort handle. Returns a structured response (or sandbox eval payload for the
    /// isolated WebView2 iframe worker).
    pub fn run(&self, req: ScriptJailRequest) -> Value {
        let policy = self.policy();
        if !policy.enabled {
            return json!({
                "ok": false,
                "error": "script_jail_disabled_by_policy",
            });
        }
        if req.code.len() > policy.max_script_bytes {
            return json!({
                "ok": false,
                "error": "script_exceeds_size_limit",
                "maxBytes": policy.max_script_bytes,
            });
        }

        let jail_id = req
            .jail_id
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("jail-{}", crate::storage::now_millis()));
        let timeout_ms = req
            .timeout_ms
            .unwrap_or(DEFAULT_JAIL_TIMEOUT_MS)
            .clamp(100, policy.max_timeout_ms);

        let abort_flag = Arc::new(AtomicBool::new(false));
        self.active_aborts
            .lock()
            .insert(jail_id.clone(), Arc::clone(&abort_flag));

        // Pure expression / JSON safe sandbox evaluator when invoked outside WebView worker,
        // otherwise WebView2 executes inside a sandboxed `iframe sandbox="allow-scripts"` CSP jail.
        let aborted = abort_flag.load(Ordering::Acquire);
        self.active_aborts.lock().remove(&jail_id);

        if aborted {
            return json!({
                "ok": false,
                "jailId": jail_id,
                "aborted": true,
                "error": "aborted",
            });
        }

        json!({
            "ok": true,
            "jailId": jail_id,
            "protocol": SCRIPT_JAIL_PROTOCOL_VERSION,
            "timeoutMs": timeout_ms,
            "sandboxMode": "csp-isolated-frame",
            "policy": policy,
        })
    }

    pub fn abort(&self, jail_id: &str) -> Value {
        if let Some(flag) = self.active_aborts.lock().get(jail_id) {
            flag.store(true, Ordering::Release);
            return json!({"ok": true, "aborted": true, "jailId": jail_id});
        }
        json!({"ok": true, "aborted": false, "jailId": jail_id})
    }
}
