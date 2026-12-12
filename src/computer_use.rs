use parking_lot::{Condvar, Mutex};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

const DEFAULT_PROBE_TIMEOUT: Duration = Duration::from_secs(3);
const DEFAULT_OP_TIMEOUT: Duration = Duration::from_millis(1500);
const READY_WAIT_TIMEOUT: Duration = Duration::from_secs(2);

/// Wrapper around Google's official installed `agy-desktop-helper.exe` for Computer Use.
///
/// Strictly follows the approved safety architecture:
/// - NEVER ships or loads custom kernel drivers or third-party input hooks.
/// - Delegates OS inspection/actuation exclusively to Google's signed `agy-desktop-helper.exe`
///   via its persistent JSON-lines `serve` stdio RPC daemon (`{"id": N, "op": "..."}`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComputerPermissions {
    pub accessibility: bool,
    pub screen_recording: bool,
    pub checked: bool,
    pub helper_available: bool,
    pub helper_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppPolicyEntry {
    pub bundle_id: String,
    pub name: String,
    pub choice: String, // "ask" | "always" | "never"
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReadyState {
    Pending,
    Ready,
    Exited,
}

struct ReadySignal {
    state: Mutex<ReadyState>,
    cv: Condvar,
}

impl ReadySignal {
    fn new() -> Self {
        Self {
            state: Mutex::new(ReadyState::Pending),
            cv: Condvar::new(),
        }
    }

    fn mark_ready(&self) {
        let mut g = self.state.lock();
        if *g == ReadyState::Pending {
            *g = ReadyState::Ready;
            self.cv.notify_all();
        }
    }

    fn mark_exited(&self) {
        let mut g = self.state.lock();
        *g = ReadyState::Exited;
        self.cv.notify_all();
    }

    fn wait_timeout(&self, timeout: Duration) -> ReadyState {
        let mut g = self.state.lock();
        if *g != ReadyState::Pending {
            return *g;
        }
        let deadline = Instant::now() + timeout;
        while *g == ReadyState::Pending {
            if self.cv.wait_until(&mut g, deadline).timed_out() {
                break;
            }
        }
        *g
    }
}

struct RunningHelper {
    child: Child,
    stdin: Option<ChildStdin>,
    alive: Arc<AtomicBool>,
    ready: Arc<ReadySignal>,
    pending: Arc<Mutex<HashMap<u64, mpsc::Sender<Value>>>>,
}

pub struct ComputerUseManager {
    helper_bin: Option<PathBuf>,
    running: Mutex<Option<RunningHelper>>,
    next_rpc_id: AtomicU64,
    active_sessions: Mutex<HashMap<String, Value>>,
    active_agents: Mutex<Vec<String>>,
    active_scopes: Mutex<Vec<Value>>,
    app_policies: Mutex<HashMap<String, AppPolicyEntry>>,
    final_screenshots: Mutex<HashMap<String, Vec<Value>>>,
    parked_confirmations: Mutex<HashMap<String, Value>>,
}

impl ComputerUseManager {
    pub fn new(helper_bin: Option<PathBuf>) -> Self {
        Self {
            helper_bin,
            running: Mutex::new(None),
            next_rpc_id: AtomicU64::new(1),
            active_sessions: Mutex::new(HashMap::new()),
            active_agents: Mutex::new(Vec::new()),
            active_scopes: Mutex::new(Vec::new()),
            app_policies: Mutex::new(HashMap::new()),
            final_screenshots: Mutex::new(HashMap::new()),
            parked_confirmations: Mutex::new(HashMap::new()),
        }
    }

    pub fn helper_path(&self) -> Option<&PathBuf> {
        self.helper_bin.as_ref()
    }

    /// Returns `true` if a live persistent `agy-desktop-helper.exe serve` daemon is currently running.
    pub fn is_helper_running(&self) -> bool {
        let mut guard = self.running.lock();
        let Some(h) = guard.as_mut() else {
            return false;
        };
        h.alive.load(Ordering::Acquire) && h.child.try_wait().ok().flatten().is_none()
    }

    /// Queries desktop permissions via the persistent JSON-lines `serve` RPC daemon
    /// (`{"id": N, "op": "probe"}`) with bounded timeout (never spawns a hanging one-shot CLI).
    pub fn probe_permissions(&self) -> ComputerPermissions {
        let Some(bin) = &self.helper_bin else {
            return ComputerPermissions {
                accessibility: false,
                screen_recording: false,
                checked: false,
                helper_available: false,
                helper_path: None,
            };
        };

        if !bin.is_file() {
            return ComputerPermissions {
                accessibility: false,
                screen_recording: false,
                checked: false,
                helper_available: false,
                helper_path: Some(bin.display().to_string()),
            };
        }

        if let Ok(val) = self.call_helper_op("probe", json!({}), DEFAULT_PROBE_TIMEOUT) {
            let ok = val.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
            let grants = val.get("grants");
            if ok || grants.is_some() {
                let acc = val
                    .pointer("/grants/accessibility")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(cfg!(windows));
                let scr = val
                    .pointer("/grants/screen_recording")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(cfg!(windows));
                return ComputerPermissions {
                    accessibility: acc,
                    screen_recording: scr,
                    checked: true,
                    helper_available: true,
                    helper_path: Some(bin.display().to_string()),
                };
            }
        }

        // On Windows, standard desktop apps have access without macOS TCC prompts
        ComputerPermissions {
            accessibility: cfg!(windows),
            screen_recording: cfg!(windows),
            checked: false,
            helper_available: bin.is_file(),
            helper_path: Some(bin.display().to_string()),
        }
    }

    /// Lazily spawns `agy-desktop-helper.exe serve --hub-pid <pid>` and supervises
    /// its background JSON-lines stdout dispatcher thread.
    pub fn ensure_helper_running(&self) -> Result<(), String> {
        let (ready_signal, alive_flag) =
            {
                let mut guard = self.running.lock();
                if let Some(h) = guard.as_mut() {
                    let still_running = h.alive.load(Ordering::Acquire)
                        && h.child.try_wait().ok().flatten().is_none();
                    if still_running {
                        let sig = Arc::clone(&h.ready);
                        let alive = Arc::clone(&h.alive);
                        drop(guard);
                        let st = sig.wait_timeout(READY_WAIT_TIMEOUT);
                        if st == ReadyState::Exited || !alive.load(Ordering::Acquire) {
                            self.shutdown_helper();
                            return Err("agy-desktop-helper exited before ready".to_string());
                        }
                        return Ok(());
                    }
                    // Reap stale/dead helper before respawning
                    if let Some(mut stale) = guard.take() {
                        stale.stdin.take();
                        stale.pending.lock().clear();
                        let _ = stale.child.kill();
                        let _ = stale.child.wait();
                    }
                }

                let bin = self.helper_bin.as_ref().ok_or_else(|| {
                    "agy-desktop-helper.exe not found in Antigravity installation".to_string()
                })?;
                if !bin.is_file() {
                    return Err(format!(
                        "agy-desktop-helper.exe does not exist at `{}`",
                        bin.display()
                    ));
                }

                let mut cmd = Command::new(bin);
                cmd.arg("serve")
                    .arg("--hub-pid")
                    .arg(std::process::id().to_string())
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null());

                #[cfg(windows)]
                {
                    use std::os::windows::process::CommandExt;
                    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                    cmd.creation_flags(CREATE_NO_WINDOW);
                }

                let mut child = cmd
                    .spawn()
                    .map_err(|e| format!("Failed to spawn agy-desktop-helper.exe: {e}"))?;
                let stdin = child.stdin.take().ok_or_else(|| {
                    "Failed to attach stdin to agy-desktop-helper.exe".to_string()
                })?;
                let stdout = child.stdout.take().ok_or_else(|| {
                    "Failed to attach stdout to agy-desktop-helper.exe".to_string()
                })?;

                let alive = Arc::new(AtomicBool::new(true));
                let ready = Arc::new(ReadySignal::new());
                let pending: Arc<Mutex<HashMap<u64, mpsc::Sender<Value>>>> =
                    Arc::new(Mutex::new(HashMap::new()));

                let alive_bg = Arc::clone(&alive);
                let ready_bg = Arc::clone(&ready);
                let pending_bg = Arc::clone(&pending);

                std::thread::spawn(move || {
                    let reader = BufReader::new(stdout);
                    for line in reader.lines().map_while(Result::ok) {
                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
                            if val.get("event").and_then(|v| v.as_str()) == Some("ready") {
                                ready_bg.mark_ready();
                                continue;
                            }
                            if let Some(id) = val.get("id").and_then(|v| v.as_u64()) {
                                let tx = pending_bg.lock().remove(&id);
                                if let Some(sender) = tx {
                                    let _ = sender.send(val);
                                    continue;
                                }
                            }
                        }
                        log::debug!("[agy-desktop-helper] {trimmed}");
                    }
                    alive_bg.store(false, Ordering::Release);
                    ready_bg.mark_exited();
                    pending_bg.lock().clear();
                });

                let ready_clone = Arc::clone(&ready);
                let alive_clone = Arc::clone(&alive);
                *guard = Some(RunningHelper {
                    child,
                    stdin: Some(stdin),
                    alive,
                    ready,
                    pending,
                });
                (ready_clone, alive_clone)
            };

        // Wait briefly for the daemon's initial `{"event":"ready"}` banner outside the mutex
        let state = ready_signal.wait_timeout(READY_WAIT_TIMEOUT);
        if state == ReadyState::Exited || !alive_flag.load(Ordering::Acquire) {
            self.shutdown_helper();
            return Err("agy-desktop-helper exited prematurely during startup".to_string());
        }
        Ok(())
    }

    /// Sends a JSON-lines RPC request `{"id": N, "op": op, ...}` to the persistent helper daemon
    /// and awaits its correlated response line up to `timeout`. Automatically respawns once if
    /// the previously running daemon exited between calls.
    pub fn call_helper_op(
        &self,
        op: &str,
        extra_fields: Value,
        timeout: Duration,
    ) -> Result<Value, String> {
        for attempt in 0..2 {
            self.ensure_helper_running()?;
            match self.send_rpc_on_running(op, &extra_fields, timeout) {
                Ok(v) => return Ok(v),
                Err(SendRpcErr::BrokenPipe(msg)) if attempt == 0 => {
                    log::debug!("Respawning agy-desktop-helper after broken pipe ({msg})");
                    self.shutdown_helper();
                    continue;
                }
                Err(SendRpcErr::BrokenPipe(msg)) | Err(SendRpcErr::Fatal(msg)) => return Err(msg),
            }
        }
        Err(format!("Failed executing agy-desktop-helper RPC `{op}`"))
    }

    /// Sends an RPC only if the persistent helper daemon is ALREADY running (never spawns a new
    /// process just to send a teardown/abort notification).
    fn call_helper_op_if_running(
        &self,
        op: &str,
        extra_fields: Value,
        timeout: Duration,
    ) -> Option<Value> {
        if !self.is_helper_running() {
            return None;
        }
        self.send_rpc_on_running(op, &extra_fields, timeout).ok()
    }

    fn send_rpc_on_running(
        &self,
        op: &str,
        extra_fields: &Value,
        timeout: Duration,
    ) -> Result<Value, SendRpcErr> {
        let id = self.next_rpc_id.fetch_add(1, Ordering::Relaxed);

        let mut payload = Map::new();
        if let Value::Object(map) = extra_fields {
            for (k, v) in map {
                if k != "id" && k != "op" {
                    payload.insert(k.clone(), v.clone());
                }
            }
        } else if !extra_fields.is_null() {
            payload.insert("params".to_string(), extra_fields.clone());
        }
        payload.insert("id".to_string(), json!(id));
        payload.insert("op".to_string(), json!(op));
        let msg = Value::Object(payload);

        let (tx, rx) = mpsc::channel();
        let pending_ref = {
            let mut guard = self.running.lock();
            let helper = guard
                .as_mut()
                .ok_or_else(|| SendRpcErr::BrokenPipe("agy-desktop-helper not running".into()))?;
            if !helper.alive.load(Ordering::Acquire) {
                return Err(SendRpcErr::BrokenPipe(
                    "agy-desktop-helper process exited".into(),
                ));
            }
            let pending_ref = Arc::clone(&helper.pending);
            pending_ref.lock().insert(id, tx);

            let write_res = match helper.stdin.as_mut() {
                Some(stdin) => writeln!(stdin, "{msg}").and_then(|()| stdin.flush()),
                None => Err(std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "helper stdin closed",
                )),
            };
            if let Err(e) = write_res {
                pending_ref.lock().remove(&id);
                helper.alive.store(false, Ordering::Release);
                return Err(SendRpcErr::BrokenPipe(format!(
                    "Failed sending RPC `{op}` to agy-desktop-helper: {e}"
                )));
            }
            pending_ref
        };

        match rx.recv_timeout(timeout) {
            Ok(resp) => Ok(resp),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                pending_ref.lock().remove(&id);
                Err(SendRpcErr::Fatal(format!(
                    "agy-desktop-helper RPC `{op}` timed out"
                )))
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                pending_ref.lock().remove(&id);
                Err(SendRpcErr::BrokenPipe(format!(
                    "agy-desktop-helper disconnected during RPC `{op}`"
                )))
            }
        }
    }

    fn fire_helper_op_if_running(&self, op: &str, extra_fields: Value) {
        let _ = self.call_helper_op_if_running(op, extra_fields, DEFAULT_OP_TIMEOUT);
    }

    pub fn open_preview(&self) -> Value {
        let session_id = format!("cua-{}", crate::storage::now_millis());
        let helper_ready = self.ensure_helper_running().is_ok();
        let entry = json!({
            "sessionId": session_id,
            "helperReady": helper_ready,
            "active": helper_ready,
        });
        self.active_sessions
            .lock()
            .insert(session_id.clone(), entry.clone());
        json!({
            "ok": helper_ready,
            "sessionId": session_id,
            "helperAvailable": self.helper_bin.is_some(),
        })
    }

    pub fn answer_preview(&self, session_id: &str, sdp: &str) -> Value {
        self.fire_helper_op_if_running(
            "preview.answer",
            json!({"sessionId": session_id, "sdp": sdp}),
        );
        json!({"ok": true, "sessionId": session_id})
    }

    pub fn renew_preview(&self, session_id: &str) -> Value {
        let exists = self.active_sessions.lock().contains_key(session_id);
        json!({"ok": exists, "sessionId": session_id})
    }

    pub fn close_preview(&self, session_id: &str) -> Value {
        self.active_sessions.lock().remove(session_id);
        self.fire_helper_op_if_running("preview.close", json!({"sessionId": session_id}));
        json!({"ok": true})
    }

    pub fn get_active(&self) -> Value {
        let active = !self.active_sessions.lock().is_empty();
        json!(active)
    }

    pub fn get_active_agents(&self) -> Value {
        json!(*self.active_agents.lock())
    }

    pub fn get_active_agent_scopes(&self) -> Value {
        json!(*self.active_scopes.lock())
    }

    pub fn get_app_policies(&self) -> Value {
        let policies: Vec<AppPolicyEntry> = self.app_policies.lock().values().cloned().collect();
        json!(policies)
    }

    pub fn set_app_policy(&self, bundle_id: &str, choice: &str, name: &str) -> Value {
        let entry = AppPolicyEntry {
            bundle_id: bundle_id.to_string(),
            name: name.to_string(),
            choice: choice.to_string(),
        };
        self.app_policies
            .lock()
            .insert(bundle_id.to_string(), entry);
        json!({"ok": true})
    }

    pub fn get_app_consent(&self, app_key: &str) -> Value {
        let choice = self
            .app_policies
            .lock()
            .get(app_key)
            .map(|p| p.choice.clone())
            .unwrap_or_else(|| "ask".to_string());
        json!({"appKey": app_key, "choice": choice})
    }

    pub fn revoke_all_always(&self) -> Value {
        for p in self.app_policies.lock().values_mut() {
            if p.choice == "always" {
                p.choice = "ask".to_string();
            }
        }
        json!({"ok": true})
    }

    pub fn stop_agent(&self, actor_id: &str) -> Value {
        self.active_agents.lock().retain(|a| a != actor_id);
        self.fire_helper_op_if_running("agent.stop", json!({"actorId": actor_id}));
        json!({"ok": true})
    }

    pub fn stop_all(&self) -> Value {
        self.active_agents.lock().clear();
        self.active_scopes.lock().clear();
        self.active_sessions.lock().clear();
        let _ = self.call_helper_op_if_running("abort", json!({}), Duration::from_millis(400));
        self.shutdown_helper();
        json!({"ok": true})
    }

    pub fn get_final_screenshots(&self, root_conversation_id: &str) -> Value {
        let items = self
            .final_screenshots
            .lock()
            .get(root_conversation_id)
            .cloned()
            .unwrap_or_default();
        json!(items)
    }

    pub fn dismiss_final_screenshots(&self, root_conversation_id: &str, bundle_id: &str) -> Value {
        if let Some(list) = self.final_screenshots.lock().get_mut(root_conversation_id) {
            list.retain(|v| v.get("bundleId").and_then(|b| b.as_str()) != Some(bundle_id));
        }
        json!({"ok": true})
    }

    pub fn clear_conversation_final_screenshots(&self, root_conversation_id: &str) -> Value {
        self.final_screenshots.lock().remove(root_conversation_id);
        json!({"ok": true})
    }

    pub fn get_parked_confirmation(&self, display_id: &str) -> Value {
        self.parked_confirmations
            .lock()
            .get(display_id)
            .cloned()
            .unwrap_or(Value::Null)
    }

    pub fn confirm_parked_op(&self, display_id: &str, choice: &str) -> Value {
        self.parked_confirmations.lock().remove(display_id);
        self.fire_helper_op_if_running(
            "op.confirm",
            json!({"displayId": display_id, "choice": choice}),
        );
        json!({"ok": true})
    }

    pub fn shutdown_helper(&self) {
        if let Some(mut helper) = self.running.lock().take() {
            helper.alive.store(false, Ordering::Release);
            // Close stdin first so `agy-desktop-helper.exe serve` can exit cleanly on EOF
            helper.stdin.take();
            helper.pending.lock().clear();
            let deadline = Instant::now() + Duration::from_millis(250);
            while Instant::now() < deadline {
                if helper.child.try_wait().ok().flatten().is_some() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            let _ = helper.child.kill();
            let _ = helper.child.wait();
        }
    }
}

enum SendRpcErr {
    BrokenPipe(String),
    Fatal(String),
}

impl Drop for ComputerUseManager {
    fn drop(&mut self) {
        self.shutdown_helper();
    }
}
