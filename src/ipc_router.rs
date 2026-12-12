use crate::app_paths::{AntigravityInstall, AppPaths};
use crate::chrome_cookies;
use crate::computer_use::ComputerUseManager;
use crate::host_bridge::HostBridgeServer;
use crate::language_server::LanguageServerManager;
use crate::remote_env::{is_channel_allowed_for_remote_window, RemoteEnvManager};
use crate::script_jail::{ScriptJailManager, ScriptJailRequest};
use crate::storage::{
    export_chats_to_zip, resolve_cascade_models, scan_activity_stats, scan_profile_activity,
    DraftStore, ExportChatBundle, ExportChatMessage, NativeStorage, ProfileActivityReport,
    SettingsStore, TelemetryState,
};
use crate::streaming::{probe_file_metadata, StreamKind, StreamingRegistry};
use crate::updater::{UpdaterManager, UpdaterStateSnapshot, UpdaterStatus};
use crate::wcv_browser::{CssBounds, WcvBrowserManager};
use crate::win32_native::{self, NativeMenuItem};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::Arc;

/// Tiny boot preload script (~11 KB); all optional modules stay unloaded (0 MB) until requested.
pub const BRIDGE_PRELOAD_JS: &str = include_str!("../assets/js/bridge_preload.js");

/// Returns the source of a lazy-loaded frontend module on demand (`ideal:load-module`).
pub fn resolve_lazy_module_source(name: &str) -> Option<&'static str> {
    match name {
        "skvoza_files" => Some(include_str!("../assets/js/skvoza_files.js")),
        "subagent_badges" => Some(include_str!("../assets/js/subagent_badges.js")),
        "profile_analytics" => Some(include_str!("../assets/js/profile_analytics.js")),
        "i18n_ru" => Some(include_str!("../assets/js/i18n_ru.js")),
        "studio_panel" => Some(include_str!("../assets/js/studio_panel.js")),
        "hud_telemetry" => Some(include_str!("../assets/js/hud_telemetry.js")),
        "seasonal_fx" => Some(include_str!("../assets/js/seasonal_fx.js")),
        "launcher_updater" => Some(include_str!("../assets/js/launcher_updater.js")),
        _ => None,
    }
}

/// MIT-licensed Russian localization tables (loaded lazily ONLY when `language == "ru"`).
const I18N_RU_DICT_JSON: &str = include_str!("../assets/i18n/dictionary-ru.json");
const I18N_RU_DYNAMIC_RULES_JS: &str = include_str!("../assets/i18n/dynamic-rules-ru.js");

/// Builds a host-evaluated wrapper IIFE for injecting a lazy JS module into WebView2
/// without using `new Function` or `eval` (100% immune to page Content-Security-Policy).
pub fn build_host_module_injection_script(name: &str, source: &str) -> String {
    let name_json = serde_json::to_string(name).unwrap_or_else(|_| "\"\"".to_string());
    let prelude = if name == "i18n_ru" {
        format!(
            "const __IDEAL_RU_DICT__ = {I18N_RU_DICT_JSON};\n\
             const __IDEAL_RU_DYN__ = (() => {{\n\
             const module = {{ exports: {{}} }};\n\
             const exports = module.exports;\n\
             {I18N_RU_DYNAMIC_RULES_JS}\n\
             return module.exports;\n\
             }})();\n"
        )
    } else {
        String::new()
    };
    format!(
        "(() => {{\n\
         const __r = window.__IDEAL_AGY_UI__;\n\
         if (!__r) return;\n\
         try {{\n\
           const __api = ((registry) => {{\n\
{prelude}{source}\n\
           }})(__r) || {{}};\n\
           __r._registerLoadedModule?.({name_json}, __api, null);\n\
         }} catch (__err) {{\n\
           __r._registerLoadedModule?.({name_json}, null, String(__err));\n\
         }}\n\
         }})();"
    )
}

/// Window actions requested by renderer IPC and executed on the GUI event loop thread.
#[derive(Debug, Clone)]
pub enum WindowAction {
    Minimize,
    Maximize,
    Unmaximize,
    ToggleMaximize,
    StartDrag,
    StartResize(String),
    Close,
    ToggleDevTools,
    SetZoom(f64),
    SetDarkTitlebar(bool),
    SyncHotkeys { toggle: String, studio: String },
    SyncEcoQos,
    Relaunch,
    TrimMemory,
    EmitEvent { channel: String, payload: Value },
    SyncWcvCommands,
}

#[derive(Debug, Clone, Deserialize)]
pub struct IpcEnvelope {
    pub id: u64,
    pub channel: String,
    #[serde(default)]
    pub args: Vec<Value>,
}

#[derive(Debug, Clone, Serialize)]
pub struct IpcReply {
    pub r#type: &'static str,
    pub id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

pub type WindowActionCallback = Arc<dyn Fn(WindowAction) + Send + Sync>;

pub struct AppState {
    pub paths: AppPaths,
    pub install: Option<AntigravityInstall>,
    pub ls_manager: Arc<LanguageServerManager>,
    pub host_bridge: Arc<HostBridgeServer>,
    pub streaming: Arc<StreamingRegistry>,
    pub native_storage: Arc<NativeStorage>,
    pub settings: Arc<SettingsStore>,
    pub drafts: Arc<DraftStore>,
    pub telemetry: Arc<TelemetryState>,
    pub wcv: Arc<WcvBrowserManager>,
    pub script_jail: Arc<ScriptJailManager>,
    pub computer_use: Arc<ComputerUseManager>,
    pub remote_env: Arc<RemoteEnvManager>,
    pub updater: Arc<UpdaterManager>,
    pub hwnd_raw: AtomicIsize,
    pub is_background_hidden: AtomicBool,
    pub stored_deep_link: Mutex<Option<String>>,
    pub is_maximized: Mutex<bool>,
    pub active_workspace_root: Mutex<Option<PathBuf>>,
    pub profile_activity_cache: Mutex<Option<ProfileActivityReport>>,
    pub window_action_tx: Mutex<Option<WindowActionCallback>>,
}

impl AppState {
    pub fn new(
        paths: AppPaths,
        install: Option<AntigravityInstall>,
        host_bridge: Arc<HostBridgeServer>,
    ) -> Self {
        let download_dir = crate::app_paths::user_home_dir()
            .map(|h| h.join("Downloads"))
            .unwrap_or_else(|| paths.data_root.join("downloads"));
        let helper_bin = install.as_ref().and_then(|i| i.desktop_helper_bin.clone());

        let settings = Arc::new(SettingsStore::open(paths.settings_path.clone()));
        let updater = Arc::new(UpdaterManager::new(
            paths.updates_dir.clone(),
            settings.get().update_repo.clone(),
        ));

        Self {
            native_storage: Arc::new(NativeStorage::open(paths.native_storage_path.clone())),
            settings,
            drafts: Arc::new(DraftStore::new(paths.drafts_dir.clone())),
            telemetry: Arc::new(TelemetryState::default()),
            wcv: Arc::new(WcvBrowserManager::new(download_dir)),
            script_jail: Arc::new(ScriptJailManager::new()),
            computer_use: Arc::new(ComputerUseManager::new(helper_bin)),
            remote_env: Arc::new(RemoteEnvManager::new()),
            ls_manager: Arc::new(LanguageServerManager::new()),
            host_bridge,
            streaming: Arc::new(StreamingRegistry::default()),
            updater,
            paths,
            install,
            hwnd_raw: AtomicIsize::new(0),
            is_background_hidden: AtomicBool::new(false),
            stored_deep_link: Mutex::new(None),
            is_maximized: Mutex::new(false),
            active_workspace_root: Mutex::new(None),
            profile_activity_cache: Mutex::new(None),
            window_action_tx: Mutex::new(None),
        }
    }

    pub fn set_window_action_handler(&self, handler: Arc<dyn Fn(WindowAction) + Send + Sync>) {
        *self.window_action_tx.lock() = Some(handler);
    }

    pub fn dispatch_window_action(&self, action: WindowAction) {
        if let Some(cb) = self.window_action_tx.lock().as_ref() {
            cb(action);
        }
    }

    pub fn set_background_hidden(&self, hidden: bool) {
        self.is_background_hidden.store(hidden, Ordering::Release);
        self.apply_eco_qos_policy();
    }

    pub fn is_background_hidden(&self) -> bool {
        self.is_background_hidden.load(Ordering::Acquire)
    }

    /// Computes whether EcoQoS execution throttling should currently be active.
    /// EcoQoS is strictly reserved for minimized/hidden background states so active
    /// foreground sessions are NEVER CPU-throttled.
    pub fn should_apply_eco_qos(&self) -> bool {
        self.is_background_hidden() && self.settings.get().eco_qos_enabled
    }

    pub fn apply_eco_qos_policy(&self) -> bool {
        win32_native::set_eco_qos(self.should_apply_eco_qos())
    }

    pub fn emit_updater_state(&self, st: &UpdaterStateSnapshot) {
        self.dispatch_window_action(WindowAction::EmitEvent {
            channel: "ideal:updater-state".to_string(),
            payload: serde_json::to_value(st).unwrap_or(Value::Null),
        });
    }

    /// Handles a single JSON-RPC IPC invocation from WebView2.
    /// When `is_remote_window == true`, strictly enforces Antigravity 2.40.0's `REMOTE_ALLOWED_IPC_CHANNELS`.
    pub fn handle_ipc(&self, req: IpcEnvelope, is_remote_window: bool) -> IpcReply {
        if is_remote_window && !is_channel_allowed_for_remote_window(&req.channel) {
            return IpcReply {
                r#type: "rpc_response",
                id: req.id,
                result: None,
                error: Some(format!(
                    "Channel `{}` is blocked in remote SSH window",
                    req.channel
                )),
            };
        }

        match self.dispatch_channel(&req.channel, &req.args) {
            Ok(val) => IpcReply {
                r#type: "rpc_response",
                id: req.id,
                result: Some(val),
                error: None,
            },
            Err(err) => IpcReply {
                r#type: "rpc_response",
                id: req.id,
                result: None,
                error: Some(err),
            },
        }
    }

    fn dispatch_channel(&self, channel: &str, args: &[Value]) -> Result<Value, String> {
        let hwnd = self.hwnd_raw.load(Ordering::Acquire);

        match channel {
            // --- Ideal Antigravity Native Extension & Lazy Customization Channels ---
            "ideal:load-module" => {
                let name = arg_str(args, 0).ok_or("Missing module name")?;
                let source = resolve_lazy_module_source(name)
                    .ok_or_else(|| format!("Unknown lazy module `{name}`"))?;
                Ok(json!({ "name": name, "source": source }))
            }
            "ideal:get-settings" => {
                Ok(serde_json::to_value(self.settings.get()).unwrap_or(Value::Null))
            }
            "ideal:update-settings" => {
                let prev = self.settings.get();
                let patch = args.first().cloned().unwrap_or(json!({}));
                if let Some(obj) = patch.as_object() {
                    for field in ["hotkeyToggle", "hotkeyStudio"] {
                        if let Some(val) = obj.get(field).and_then(|v| v.as_str()) {
                            let trimmed = val.trim();
                            if !trimmed.is_empty()
                                && win32_native::parse_hotkey_combo(trimmed).is_none()
                            {
                                return Err(format!(
                                    "Invalid global hotkey `{trimmed}` (example: Alt+Shift+A)"
                                ));
                            }
                        }
                    }
                }
                let updated = self.settings.update_patch(patch)?;
                // Never throttle active foreground window; only enable EcoQoS if currently hidden/minimized
                self.apply_eco_qos_policy();
                if updated.eco_qos_enabled != prev.eco_qos_enabled {
                    self.dispatch_window_action(WindowAction::SyncEcoQos);
                }
                if updated.hotkey_toggle != prev.hotkey_toggle
                    || updated.hotkey_studio != prev.hotkey_studio
                {
                    self.dispatch_window_action(WindowAction::SyncHotkeys {
                        toggle: updated.hotkey_toggle.clone(),
                        studio: updated.hotkey_studio.clone(),
                    });
                }
                Ok(serde_json::to_value(updated).unwrap_or(Value::Null))
            }
            "ideal:save-preset" => {
                let name = arg_str(args, 0).ok_or("Missing preset name")?;
                let updated = self.settings.save_preset(name)?;
                Ok(serde_json::to_value(updated).unwrap_or(Value::Null))
            }
            "ideal:apply-preset" => {
                let name = arg_str(args, 0).ok_or("Missing preset name")?;
                let updated = self.settings.apply_preset(name)?;
                Ok(serde_json::to_value(updated).unwrap_or(Value::Null))
            }
            "ideal:delete-preset" => {
                let name = arg_str(args, 0).ok_or("Missing preset name")?;
                let updated = self.settings.delete_preset(name)?;
                Ok(serde_json::to_value(updated).unwrap_or(Value::Null))
            }
            "ideal:list-fonts" => Ok(json!(win32_native::list_system_fonts())),
            "ideal:pick-media-file" => {
                let picked = win32_native::pick_paths_dialog(false, false);
                Ok(picked
                    .first()
                    .map(|p| json!(p.to_string_lossy()))
                    .unwrap_or(Value::Null))
            }
            "ideal:pick-folder" => {
                let picked = win32_native::pick_paths_dialog(true, false);
                Ok(picked
                    .first()
                    .map(|p| json!(p.to_string_lossy()))
                    .unwrap_or(Value::Null))
            }
            "ideal:set-active-workspace" => {
                let raw = arg_str(args, 0).unwrap_or("").trim();
                if raw.is_empty() {
                    *self.active_workspace_root.lock() = None;
                    return Ok(json!({ "ok": true, "workspace": Value::Null }));
                }
                let norm = normalize_local_file_path(raw);
                *self.active_workspace_root.lock() = Some(norm.clone());
                Ok(json!({ "ok": true, "workspace": norm.to_string_lossy() }))
            }
            "ideal:mint-preview" => {
                let path = normalize_local_file_path(arg_str(args, 0).ok_or("Missing file path")?);
                let minted = self.streaming.mint(StreamKind::LocalPreview, &path)?;
                Ok(serde_json::to_value(minted).unwrap_or(Value::Null))
            }
            "ideal:mint-media" => {
                let path = normalize_local_file_path(arg_str(args, 0).ok_or("Missing media path")?);
                let minted = self.streaming.mint(StreamKind::Media, &path)?;
                Ok(serde_json::to_value(minted).unwrap_or(Value::Null))
            }
            "ideal:revoke-stream" => {
                let tok = arg_str(args, 0).unwrap_or("");
                Ok(json!({ "revoked": self.streaming.revoke(tok) }))
            }
            "ideal:probe-file" => {
                let path = normalize_local_file_path(arg_str(args, 0).ok_or("Missing file path")?);
                let probe = probe_file_metadata(&path)?;
                Ok(serde_json::to_value(probe).unwrap_or(Value::Null))
            }
            "ideal:open-local-file" => {
                let path = normalize_local_file_path(arg_str(args, 0).ok_or("Missing file path")?);
                Ok(json!({ "ok": win32_native::shell_open_path_or_url(&path.to_string_lossy()) }))
            }
            "ideal:copy-text" => {
                let txt = arg_str(args, 0).unwrap_or("");
                Ok(json!({ "ok": win32_native::copy_text_to_clipboard(txt) }))
            }
            "ideal:copy-relative-path" => {
                let raw = arg_str(args, 0).ok_or("Missing file path")?;
                let target = normalize_local_file_path(raw);
                let explicit_root = arg_str(args, 1)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(normalize_local_file_path);
                let stored_root = self.active_workspace_root.lock().clone();
                let workspace = explicit_root.as_deref().or(stored_root.as_deref());
                let rel = compute_relative_display_path(&target, workspace);
                Ok(json!({ "ok": win32_native::copy_text_to_clipboard(&rel), "path": rel }))
            }
            "ideal:get-host-memory" => {
                Ok(serde_json::to_value(win32_native::query_process_memory())
                    .unwrap_or(Value::Null))
            }
            "ideal:trim-memory" => {
                self.dispatch_window_action(WindowAction::TrimMemory);
                Ok(json!({ "ok": win32_native::trim_working_set() }))
            }
            "ideal:get-stats" => {
                let live = self.telemetry.snapshot();
                let stats =
                    scan_activity_stats(&self.paths.gemini_dir, &self.paths.drafts_dir, &live);
                Ok(serde_json::to_value(stats).unwrap_or(Value::Null))
            }
            "ideal:get-profile-activity" => {
                let force = args.first().and_then(|v| v.as_bool()).unwrap_or(false);
                let now = crate::storage::now_millis();
                if !force {
                    if let Some(cached) = self.profile_activity_cache.lock().as_ref() {
                        if now.saturating_sub(cached.generated_at_ms) < 30_000 {
                            return Ok(serde_json::to_value(cached).unwrap_or(Value::Null));
                        }
                    }
                }
                let report = scan_profile_activity(&self.paths.gemini_dir);
                *self.profile_activity_cache.lock() = Some(report.clone());
                Ok(serde_json::to_value(report).unwrap_or(Value::Null))
            }
            "ideal:get-cascade-models" => {
                let ids: Vec<String> = args
                    .first()
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                            .collect()
                    })
                    .unwrap_or_default();
                let map = resolve_cascade_models(&self.paths.gemini_dir, &ids);
                Ok(serde_json::to_value(map).unwrap_or(json!({})))
            }
            "ideal:record-telemetry" => {
                let obj = args.first().cloned().unwrap_or(json!({}));
                let tps = obj.get("tps").and_then(|v| v.as_f64());
                let delta = obj.get("deltaTokens").and_then(|v| v.as_u64()).unwrap_or(0);
                let quota = obj
                    .get("quotaPct")
                    .and_then(|v| v.as_f64())
                    .map(|f| f as f32);
                let model = obj
                    .get("model")
                    .and_then(|v| v.as_str())
                    .map(ToOwned::to_owned);
                self.telemetry.record(tps, delta, quota, model);
                Ok(json!({ "ok": true }))
            }
            "ideal:save-draft" => {
                let cid = arg_str(args, 0).unwrap_or("default");
                let text = arg_str(args, 1).unwrap_or("");
                let rec = self.drafts.save(cid, text)?;
                Ok(serde_json::to_value(rec).unwrap_or(Value::Null))
            }
            "ideal:get-draft" => {
                let cid = arg_str(args, 0).unwrap_or("default");
                Ok(self
                    .drafts
                    .get(cid)
                    .and_then(|r| serde_json::to_value(r).ok())
                    .unwrap_or(Value::Null))
            }
            "ideal:list-drafts" => {
                Ok(serde_json::to_value(self.drafts.list_all()).unwrap_or(json!([])))
            }
            "ideal:restore-draft" => {
                let cid = arg_str(args, 0).ok_or("Missing chatId")?;
                let idx = args.get(1).and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                let rec = self.drafts.restore_version(cid, idx)?;
                Ok(serde_json::to_value(rec).unwrap_or(Value::Null))
            }
            "ideal:delete-draft" => {
                let cid = arg_str(args, 0).ok_or("Missing chatId")?;
                Ok(json!({ "ok": self.drafts.delete(cid) }))
            }
            "ideal:export-current-zip" => {
                let payload = args.first().cloned().unwrap_or(json!({}));
                let title = payload
                    .get("title")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("Antigravity Export")
                    .to_string();
                let chat_id = payload
                    .get("chatId")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("current-chat")
                    .to_string();
                let mut bundles = Vec::new();

                // 1. Serialize visible chat messages passed from the renderer first
                let visible_messages: Vec<ExportChatMessage> = payload
                    .get("messages")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|item| {
                                let content = item
                                    .get("content")
                                    .and_then(|c| c.as_str())
                                    .unwrap_or("")
                                    .trim()
                                    .to_string();
                                if content.is_empty() {
                                    return None;
                                }
                                let role = item
                                    .get("role")
                                    .and_then(|r| r.as_str())
                                    .unwrap_or("message")
                                    .to_string();
                                let timestamp = item
                                    .get("timestamp")
                                    .and_then(|t| t.as_str())
                                    .map(ToOwned::to_owned);
                                let model = item
                                    .get("model")
                                    .and_then(|m| m.as_str())
                                    .map(ToOwned::to_owned);
                                Some(ExportChatMessage {
                                    role,
                                    content,
                                    timestamp,
                                    model,
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default();

                if !visible_messages.is_empty() {
                    bundles.push(ExportChatBundle {
                        chat_id,
                        title: title.clone(),
                        messages: visible_messages,
                        metadata: json!({
                            "source": "visible-chat",
                            "url": payload.get("url").cloned().unwrap_or(Value::Null),
                            "exportedAtMs": crate::storage::now_millis(),
                        }),
                    });
                }

                // 2. Append saved per-chat drafts with revision history
                for draft in self.drafts.list_all() {
                    let mut messages = vec![ExportChatMessage {
                        role: "draft-current".to_string(),
                        content: draft.current_text,
                        timestamp: Some(draft.updated_at_ms.to_string()),
                        model: None,
                    }];
                    for h in draft.history {
                        messages.push(ExportChatMessage {
                            role: "draft-revision".to_string(),
                            content: h.text,
                            timestamp: Some(h.timestamp_ms.to_string()),
                            model: None,
                        });
                    }
                    bundles.push(ExportChatBundle {
                        chat_id: draft.chat_id.clone(),
                        title: format!("Draft {}", draft.chat_id),
                        messages,
                        metadata: json!({ "source": "drafts" }),
                    });
                }

                if bundles.is_empty() {
                    bundles.push(ExportChatBundle {
                        chat_id: "session".to_string(),
                        title,
                        messages: vec![ExportChatMessage {
                            role: "system".to_string(),
                            content: format!(
                                "Exported from Ideal Antigravity {} (no visible chat messages detected)",
                                env!("CARGO_PKG_VERSION")
                            ),
                            timestamp: Some(crate::storage::now_millis().to_string()),
                            model: None,
                        }],
                        metadata: payload,
                    });
                }
                let out_zip = self.wcv.default_download_dir().join(format!(
                    "antigravity-export-{}.zip",
                    crate::storage::now_millis()
                ));
                let bytes = export_chats_to_zip(&bundles, &out_zip)?;
                Ok(json!({
                    "ok": true,
                    "path": out_zip.display().to_string(),
                    "bytes": bytes,
                    "bundleCount": bundles.len(),
                }))
            }
            "ideal:get-protocol-status" => {
                let current_exe = std::env::current_exe().ok();
                let current_cmd = win32_native::read_antigravity_protocol_command();
                let registered_to_self = current_exe
                    .as_deref()
                    .map(win32_native::is_antigravity_protocol_pointing_to)
                    .unwrap_or(false);
                let official_exe = win32_native::resolve_official_antigravity_exe(
                    self.install.as_ref().map(|i| i.install_root.as_path()),
                );
                Ok(json!({
                    "registeredToSelf": registered_to_self,
                    "currentCommand": current_cmd,
                    "currentExe": current_exe.map(|p| p.to_string_lossy().to_string()),
                    "officialExe": official_exe.map(|p| p.to_string_lossy().to_string()),
                    "settingEnabled": self.settings.get().register_protocol_handler,
                }))
            }
            "ideal:set-protocol-handler" => {
                let target = arg_str(args, 0).unwrap_or("self");
                if target == "official" {
                    let root = self
                        .install
                        .as_ref()
                        .map(|i| i.install_root.as_path())
                        .ok_or("Official Antigravity installation not found")?;
                    win32_native::restore_official_antigravity_protocol_handler(root)?;
                    let _ = self
                        .settings
                        .update_patch(json!({ "registerProtocolHandler": false }));
                } else {
                    let exe = std::env::current_exe()
                        .map_err(|e| format!("Cannot resolve current executable path: {e}"))?;
                    let official_ico = win32_native::resolve_official_icon_path(
                        self.install.as_ref().map(|i| i.install_root.as_path()),
                    );
                    win32_native::register_antigravity_protocol_handler(
                        &exe,
                        official_ico.as_deref(),
                    )?;
                    let _ = self
                        .settings
                        .update_patch(json!({ "registerProtocolHandler": true }));
                }
                let current_exe = std::env::current_exe().ok();
                let registered_to_self = current_exe
                    .as_deref()
                    .map(win32_native::is_antigravity_protocol_pointing_to)
                    .unwrap_or(false);
                Ok(json!({
                    "ok": true,
                    "registeredToSelf": registered_to_self,
                    "currentCommand": win32_native::read_antigravity_protocol_command(),
                    "settingEnabled": self.settings.get().register_protocol_handler,
                }))
            }
            "ideal:updater-get-state" => {
                Ok(serde_json::to_value(self.updater.snapshot()).unwrap_or(Value::Null))
            }
            "ideal:updater-check" => {
                let s = self.settings.get();
                let repo_override = arg_str(args, 0)
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| s.update_repo.clone());
                let snap =
                    self.updater
                        .check_now(&repo_override, &s.skipped_update_version, |st| {
                            self.emit_updater_state(st)
                        });
                if snap.status == UpdaterStatus::Available && s.auto_download_updates {
                    let final_snap = self
                        .updater
                        .download_available(|st| self.emit_updater_state(st));
                    return Ok(serde_json::to_value(final_snap).unwrap_or(Value::Null));
                }
                Ok(serde_json::to_value(snap).unwrap_or(Value::Null))
            }
            "ideal:updater-download" => {
                let snap = self
                    .updater
                    .download_available(|st| self.emit_updater_state(st));
                Ok(serde_json::to_value(snap).unwrap_or(Value::Null))
            }
            "ideal:updater-install" => {
                let cur_exe = std::env::current_exe()
                    .map_err(|e| format!("Cannot resolve current executable path: {e}"))?;
                let target_dir = cur_exe
                    .parent()
                    .ok_or("Cannot resolve installation folder for update")?;
                self.updater.launch_staged_install(target_dir)?;
                self.dispatch_window_action(WindowAction::Close);
                Ok(json!({ "ok": true }))
            }
            "ideal:updater-skip" => {
                let ver = arg_str(args, 0).unwrap_or("").trim().to_string();
                let _ = self
                    .settings
                    .update_patch(json!({ "skippedUpdateVersion": ver }));
                let snap = self.updater.snapshot();
                Ok(serde_json::to_value(snap).unwrap_or(Value::Null))
            }

            // --- Official Antigravity 2.40.0 Core Host Channels ---
            "storage:get-items" => Ok(Value::Object(self.native_storage.get_items())),
            "storage:update-items" => {
                let changes: Map<String, Value> = args
                    .first()
                    .and_then(|v| v.as_object().cloned())
                    .unwrap_or_default();
                let applied = self.native_storage.update_items(changes)?;
                self.dispatch_window_action(WindowAction::EmitEvent {
                    channel: "storage:changed".to_string(),
                    payload: Value::Object(applied.clone()),
                });
                Ok(Value::Object(applied))
            }
            "notification:send" => {
                let opts = args.first().cloned().unwrap_or(json!({}));
                let title = opts
                    .get("title")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Antigravity");
                let body = opts.get("body").and_then(|v| v.as_str()).unwrap_or("");
                let ok = win32_native::send_native_notification(hwnd, title, body);
                Ok(json!({ "ok": ok }))
            }
            "notification:open-system-preferences" => {
                let ok = win32_native::shell_open_path_or_url("ms-settings:notifications");
                Ok(json!({ "ok": ok }))
            }
            "agent:update-active-count" => {
                let count = args.first().and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                self.host_bridge.set_active_agent_count(count);
                Ok(json!({ "ok": true, "count": count }))
            }
            "extensions:send-authorities" => {
                let mut map = HashMap::new();
                if let Some(obj) = args.first().and_then(|v| v.as_object()) {
                    for (k, v) in obj {
                        if let Some(s) = v.as_str() {
                            map.insert(k.clone(), s.to_string());
                        }
                    }
                }
                self.host_bridge.update_plugin_authorities(map);
                Ok(json!({ "ok": true }))
            }
            "dialog:open-workspace" => {
                let picked = win32_native::pick_paths_dialog(true, false);
                if let Some(first) = picked.first() {
                    *self.active_workspace_root.lock() = Some(first.clone());
                    return Ok(json!(first.to_string_lossy()));
                }
                Ok(Value::Null)
            }
            "dialog:open-workspaces" => {
                let picked = win32_native::pick_paths_dialog(true, true);
                if let Some(first) = picked.first() {
                    *self.active_workspace_root.lock() = Some(first.clone());
                }
                let list: Vec<String> = picked
                    .into_iter()
                    .map(|p| p.to_string_lossy().to_string())
                    .collect();
                Ok(json!(list))
            }
            "dialog:get-default-download-dir" => {
                Ok(json!(self.wcv.default_download_dir().to_string_lossy()))
            }
            "dialog:select-download-dir" => {
                let picked = win32_native::pick_paths_dialog(true, false);
                if let Some(dir) = picked.first() {
                    self.wcv.set_default_download_dir(dir.clone());
                    return Ok(json!(dir.to_string_lossy()));
                }
                Ok(Value::Null)
            }
            "shell:open-external" => {
                let url = arg_str(args, 0).ok_or("Missing URL")?;
                let parsed = url::Url::parse(url).map_err(|_| "Invalid external URL")?;
                if !matches!(parsed.scheme(), "http" | "https" | "mailto") {
                    return Err(format!(
                        "Disallowed external URL scheme `{}`",
                        parsed.scheme()
                    ));
                }
                Ok(json!({ "ok": win32_native::shell_open_path_or_url(url) }))
            }
            "shell:reveal-in-file-picker" => {
                let path = normalize_local_file_path(arg_str(args, 0).ok_or("Missing file path")?);
                Ok(json!({ "ok": win32_native::reveal_in_explorer(&path) }))
            }
            "window:minimize" => {
                self.dispatch_window_action(WindowAction::Minimize);
                Ok(json!({ "ok": true }))
            }
            "window:maximize" => {
                *self.is_maximized.lock() = true;
                self.dispatch_window_action(WindowAction::Maximize);
                Ok(json!({ "ok": true }))
            }
            "window:unmaximize" => {
                *self.is_maximized.lock() = false;
                self.dispatch_window_action(WindowAction::Unmaximize);
                Ok(json!({ "ok": true }))
            }
            "window:toggle-maximize" => {
                self.dispatch_window_action(WindowAction::ToggleMaximize);
                Ok(json!({ "ok": true }))
            }
            "window:start-drag" => {
                self.dispatch_window_action(WindowAction::StartDrag);
                Ok(json!({ "ok": true }))
            }
            "window:start-resize" => {
                let dir = arg_str(args, 0).unwrap_or("").to_string();
                if !dir.is_empty() {
                    self.dispatch_window_action(WindowAction::StartResize(dir));
                }
                Ok(json!({ "ok": true }))
            }
            "window:is-maximized" => Ok(json!(*self.is_maximized.lock())),
            "window:close" => {
                self.dispatch_window_action(WindowAction::Close);
                Ok(json!({ "ok": true }))
            }
            "window:toggle-devtools" => {
                self.dispatch_window_action(WindowAction::ToggleDevTools);
                Ok(json!({ "ok": true }))
            }
            "window:set-title-bar-overlay" => {
                let opts = args.first();
                let dark = opts
                    .and_then(|v| v.get("isDark").and_then(|b| b.as_bool()))
                    .or_else(|| {
                        opts.and_then(|v| v.get("color"))
                            .and_then(|v| v.as_str())
                            .and_then(is_hex_color_dark)
                    })
                    .unwrap_or(true);
                self.dispatch_window_action(WindowAction::SetDarkTitlebar(dark));
                Ok(json!({ "ok": true, "dark": dark }))
            }
            "window:zoom-in" | "window:zoom-out" | "window:reset-zoom" => {
                let factor = args.first().and_then(|v| v.as_f64()).unwrap_or(1.0);
                self.dispatch_window_action(WindowAction::SetZoom(factor));
                Ok(json!({ "zoom": factor }))
            }
            "window:show-context-menu" => {
                let items: Vec<NativeMenuItem> = args
                    .first()
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or_default();
                let picked = win32_native::show_native_context_menu(hwnd, &items);
                Ok(picked.map(Value::String).unwrap_or(Value::Null))
            }
            "window:close-context-menu" => Ok(json!({ "ok": true })),
            "app:relaunch" => {
                self.dispatch_window_action(WindowAction::Relaunch);
                Ok(json!({ "ok": true }))
            }
            "logs:electron" => Ok(json!(self.ls_manager.recent_logs())),
            "deep-link:get-stored" => {
                let link = self.stored_deep_link.lock().take();
                Ok(link.map(Value::String).unwrap_or(Value::Null))
            }
            "ide:is-installed" => Ok(json!(self.install.is_some())),
            "updater:get-state" => Ok(json!({ "status": "idle", "managedExternally": true })),
            "updater:check-for-updates" | "updater:apply" | "updater:quit-and-install" => {
                Ok(json!({ "ok": true, "status": "idle" }))
            }
            "mic:get-access-status" => Ok(json!("granted")),
            "mic:request-access" => Ok(json!(true)),
            "mic:open-system-preferences" => {
                let ok = win32_native::shell_open_path_or_url("ms-settings:privacy-microphone");
                Ok(json!({ "ok": ok }))
            }

            // --- Stage 4: WSL & SSH Remote ---
            "wsl:get-state" => {
                Ok(serde_json::to_value(self.remote_env.get_wsl_state()).unwrap_or(Value::Null))
            }
            "wsl:connect" => {
                let distro = arg_str(args, 0).ok_or("Missing WSL distro")?;
                let st = self.remote_env.connect_wsl(distro)?;
                Ok(serde_json::to_value(st).unwrap_or(Value::Null))
            }
            "ssh:get-state" => {
                Ok(serde_json::to_value(self.remote_env.get_ssh_state()).unwrap_or(Value::Null))
            }
            "ssh:list-hosts" => {
                Ok(serde_json::to_value(self.remote_env.list_ssh_hosts()).unwrap_or(json!([])))
            }
            "ssh:connect" => {
                let dest = arg_str(args, 0).ok_or("Missing SSH destination")?;
                let st = self.remote_env.connect_ssh(dest)?;
                Ok(serde_json::to_value(st).unwrap_or(Value::Null))
            }
            "ssh:choose-config-file" => {
                let picked = win32_native::pick_paths_dialog(false, false);
                if let Some(p) = picked.first() {
                    let st = self.remote_env.set_ssh_config_file(p.clone());
                    return Ok(serde_json::to_value(st).unwrap_or(Value::Null));
                }
                Ok(serde_json::to_value(self.remote_env.get_ssh_state()).unwrap_or(Value::Null))
            }
            "ssh:forget-recent-host" => {
                let host = arg_str(args, 0).unwrap_or("");
                Ok(
                    serde_json::to_value(self.remote_env.forget_recent_ssh_host(host))
                        .unwrap_or(Value::Null),
                )
            }
            "ssh:stop-server" => {
                Ok(serde_json::to_value(self.remote_env.stop_ssh_server()).unwrap_or(Value::Null))
            }
            "ssh:take-intent" => Ok(self.remote_env.take_ssh_intent()),
            "ssh:open-local-window" => Ok(json!({ "ok": true })),

            // --- Stage 4: Chrome Cookie Import ---
            "list-chrome-profiles" => Ok(json!(chrome_cookies::list_chrome_profiles(None))),
            "list-chrome-cookie-sites" => {
                let pid = arg_str(args, 0).unwrap_or("Default");
                Ok(chrome_cookies::list_chrome_cookie_sites(pid, None))
            }
            "import-chrome-cookies-for-site" => {
                let partition = arg_str(args, 0).unwrap_or("persist:hub-browser-default");
                if !WcvBrowserManager::is_valid_partition(partition) {
                    return Err(format!("Invalid browser partition `{partition}`"));
                }
                let profile_id = arg_str(args, 1).unwrap_or("Default");
                let site = arg_str(args, 2).ok_or("Missing target site")?;
                let cookies =
                    chrome_cookies::extract_chrome_cookies_for_site(profile_id, site, None)?;
                let imported = self.wcv.store_imported_cookies(partition, cookies);
                Ok(json!({ "ok": true, "importedCount": imported, "site": site }))
            }

            // --- Stage 4: Embedded Agent Browser (wcv:* & webview:*) ---
            "wcv:acquire" => {
                let res = self.wcv.acquire(args.first().unwrap_or(&Value::Null));
                self.dispatch_window_action(WindowAction::SyncWcvCommands);
                Ok(res)
            }
            "wcv:show" => {
                let key = arg_str(args, 0).unwrap_or("default");
                let bounds: CssBounds = args
                    .get(1)
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or_default();
                let res = self.wcv.show(key, bounds);
                self.dispatch_window_action(WindowAction::SyncWcvCommands);
                Ok(res)
            }
            "wcv:hide" => {
                let res = self.wcv.hide(arg_str(args, 0).unwrap_or("default"));
                self.dispatch_window_action(WindowAction::SyncWcvCommands);
                Ok(res)
            }
            "wcv:set-bounds-sync" => {
                let key = arg_str(args, 0).unwrap_or("default");
                let bounds: CssBounds = args
                    .get(1)
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or_default();
                let res = self.wcv.set_bounds(key, bounds);
                self.dispatch_window_action(WindowAction::SyncWcvCommands);
                Ok(res)
            }
            "wcv:navigate" => {
                let key = arg_str(args, 0).unwrap_or("default");
                let url = arg_str(args, 1).unwrap_or("about:blank");
                let res = self.wcv.navigate(key, url);
                self.dispatch_window_action(WindowAction::SyncWcvCommands);
                Ok(res)
            }
            "wcv:control" => {
                let key = arg_str(args, 0).unwrap_or("default");
                let action = arg_str(args, 1).unwrap_or("reload");
                let res = self.wcv.control(key, action);
                self.dispatch_window_action(WindowAction::SyncWcvCommands);
                Ok(res)
            }
            "wcv:elevate" => {
                let key = arg_str(args, 0).unwrap_or("default");
                let reason = arg_str(args, 1).unwrap_or("");
                let focus = args.get(2).and_then(|v| v.as_bool()).unwrap_or(false);
                let res = self.wcv.elevate(key, reason, focus);
                self.dispatch_window_action(WindowAction::SyncWcvCommands);
                Ok(res)
            }
            "wcv:demote" => {
                let res = self.wcv.demote(arg_str(args, 0).unwrap_or("default"));
                self.dispatch_window_action(WindowAction::SyncWcvCommands);
                Ok(res)
            }
            "wcv:dispose" => {
                let res = self.wcv.dispose(arg_str(args, 0).unwrap_or("default"));
                self.dispatch_window_action(WindowAction::SyncWcvCommands);
                Ok(res)
            }
            "wcv:set-theme-color" => Ok(self
                .wcv
                .set_theme_color(arg_str(args, 0).unwrap_or("#0c0e14"))),
            "wcv:set-pinned" => Ok(self.wcv.set_pinned(
                arg_str(args, 0).unwrap_or("default"),
                args.get(1).and_then(|v| v.as_bool()).unwrap_or(false),
            )),
            "wcv:set-agent-controlling" => Ok(self.wcv.set_agent_controlling(
                arg_str(args, 0).unwrap_or("default"),
                args.get(1).and_then(|v| v.as_bool()).unwrap_or(false),
            )),
            "wcv:set-overlay-active" => Ok(self.wcv.set_overlay_active(
                arg_str(args, 0).unwrap_or("default"),
                args.get(1).and_then(|v| v.as_bool()).unwrap_or(false),
            )),
            "wcv:set-drag-over" => Ok(self.wcv.set_drag_over(
                arg_str(args, 0).unwrap_or("default"),
                args.get(1).and_then(|v| v.as_bool()).unwrap_or(false),
            )),
            "wcv:set-portal-overlay-open" => Ok(self
                .wcv
                .set_portal_overlay_open(args.first().and_then(|v| v.as_bool()).unwrap_or(false))),
            "wcv:set-viewport-size" => {
                let key = arg_str(args, 0).unwrap_or("default");
                let w = args
                    .get(1)
                    .and_then(|v| v.get("width"))
                    .and_then(|v| v.as_u64())
                    .map(|n| n as u32);
                let h = args
                    .get(1)
                    .and_then(|v| v.get("height"))
                    .and_then(|v| v.as_u64())
                    .map(|n| n as u32);
                Ok(self.wcv.set_viewport_size(key, w, h))
            }
            "wcv:push-cursor-state" => Ok(self.wcv.push_cursor_state(
                arg_str(args, 0).unwrap_or("default"),
                args.get(1).cloned().unwrap_or(Value::Null),
            )),
            "wcv:find"
            | "wcv:stop-find"
            | "wcv:focus-hub"
            | "wcv:send-mouse"
            | "wcv:send-key"
            | "wcv:insert-text"
            | "wcv:capture-page"
            | "wcv:remote-control-command-ack"
            | "wcv:reclaim-remote-control" => Ok(json!({ "ok": true })),

            // --- WebView Security, Downloads, Dialogs, File Chooser & WebMCP ---
            "webview:set-dialog-policy" => Ok(self
                .wcv
                .set_dialog_policy(arg_u32(args, 0), arg_str(args, 1).unwrap_or("prompt"))),
            "webview:set-file-chooser-policy" => Ok(self
                .wcv
                .set_file_chooser_policy(arg_u32(args, 0), arg_str(args, 1).unwrap_or("prompt"))),
            "webview:allow-certificate" => Ok(self
                .wcv
                .allow_certificate(arg_u32(args, 0), arg_str(args, 1).unwrap_or(""))),
            "webview:set-download-dir" => Ok(self
                .wcv
                .set_download_dir(arg_u32(args, 0), arg_str(args, 1).unwrap_or(""))),
            "webview:get-network-requests" => Ok(self.wcv.get_network_requests(arg_u32(args, 0))),
            "webview:clear-network-requests" => {
                Ok(self.wcv.clear_network_requests(arg_u32(args, 0)))
            }
            "webview:list-cookie-sites" => {
                Ok(self.wcv.list_cookie_sites(arg_str(args, 0).unwrap_or("")))
            }
            "webview:clear-cookies-for-site" => Ok(self.wcv.clear_cookies_for_site(
                arg_str(args, 0).unwrap_or(""),
                arg_str(args, 1).unwrap_or(""),
            )),
            "webview:clear-all-data" => Ok(self
                .wcv
                .clear_all_partition_data(arg_str(args, 0).unwrap_or(""))),
            "webview:resolve-download" => Ok(self.wcv.resolve_download(
                arg_str(args, 0).unwrap_or(""),
                args.get(1).and_then(|v| v.as_bool()).unwrap_or(false),
            )),
            "webview:cancel-download" => {
                Ok(self.wcv.cancel_download(arg_str(args, 0).unwrap_or("")))
            }
            "webview:open-download" => {
                let id = arg_str(args, 0).unwrap_or("");
                if let Some(p) = self.wcv.get_download_path(id) {
                    return Ok(
                        json!({ "ok": win32_native::shell_open_path_or_url(&p.to_string_lossy()) }),
                    );
                }
                Ok(json!({ "ok": false }))
            }
            "webview:show-download-in-folder" => {
                let id = arg_str(args, 0).unwrap_or("");
                if let Some(p) = self.wcv.get_download_path(id) {
                    return Ok(json!({ "ok": win32_native::reveal_in_explorer(&p) }));
                }
                Ok(json!({ "ok": false }))
            }
            "webview:webmcp-set-enabled" => Ok(self
                .wcv
                .set_webmcp_enabled(args.first().and_then(|v| v.as_bool()).unwrap_or(false))),
            "webview:webmcp-list-tools" => Ok(json!([])),
            "webview:get-memory-usage" => {
                let mem = win32_native::query_process_memory();
                Ok(json!({ "hostWorkingSetMb": mem.working_set_mb, "views": {} }))
            }
            "webview:list-frames" => Ok(json!([])),
            "webview:clear-site-data"
            | "webview:device-chooser-response"
            | "webview:device-chooser-subscriber-state"
            | "webview:execute-js-isolated-world"
            | "webview:execute-js-frame-isolated-world"
            | "webview:set-agent-controlled"
            | "webview:download-image"
            | "webview:handle-javascript-dialog"
            | "webview:prompt-response"
            | "webview:prompt-subscriber-state"
            | "webview:handle-file-chooser"
            | "webview:set-input-files"
            | "webview:resolve-upload-files"
            | "webview:webmcp-call-tool"
            | "webview:webmcp-cancel-tool-call" => Ok(json!({ "ok": true })),

            // --- Stage 4: Script Jail (Protocol v2) ---
            "script-jail:warm" => Ok(self.script_jail.warm()),
            "script-jail:run" => {
                let req: ScriptJailRequest = args
                    .first()
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or(ScriptJailRequest {
                        jail_id: None,
                        code: String::new(),
                        timeout_ms: None,
                        args: Value::Null,
                    });
                Ok(self.script_jail.run(req))
            }
            "script-jail:abort" => Ok(self.script_jail.abort(arg_str(args, 0).unwrap_or(""))),

            // --- Stage 4: Computer Use (Official Google agy-desktop-helper.exe wrapper) ---
            "computer-permissions:get" => {
                Ok(serde_json::to_value(self.computer_use.probe_permissions())
                    .unwrap_or(Value::Null))
            }
            "computer-permissions:open-settings" => {
                let ok = win32_native::shell_open_path_or_url("ms-settings:privacy");
                Ok(json!({ "ok": ok }))
            }
            "computer-permissions:close-guide" | "computer-permissions:sync-attention" => {
                Ok(json!({ "ok": true }))
            }
            "computer-permissions:relaunch" => {
                self.dispatch_window_action(WindowAction::Relaunch);
                Ok(json!({ "ok": true }))
            }
            "computer-permissions:get-app-policies" => Ok(self.computer_use.get_app_policies()),
            "computer-permissions:set-app-policy" => Ok(self.computer_use.set_app_policy(
                arg_str(args, 0).unwrap_or(""),
                arg_str(args, 1).unwrap_or("ask"),
                arg_str(args, 2).unwrap_or(""),
            )),
            "computer-permissions:get-app-consent" => Ok(self
                .computer_use
                .get_app_consent(arg_str(args, 0).unwrap_or(""))),
            "computer-permissions:revoke-all-always" => Ok(self.computer_use.revoke_all_always()),
            "computer-permissions:get-parked-confirmation" => Ok(self
                .computer_use
                .get_parked_confirmation(arg_str(args, 0).unwrap_or(""))),
            "computer-permissions:confirm-parked-op" => Ok(self.computer_use.confirm_parked_op(
                arg_str(args, 0).unwrap_or(""),
                arg_str(args, 1).unwrap_or("deny"),
            )),
            "computer-preview:open" => Ok(self.computer_use.open_preview()),
            "computer-preview:answer" => Ok(self.computer_use.answer_preview(
                arg_str(args, 0).unwrap_or(""),
                arg_str(args, 1).unwrap_or(""),
            )),
            "computer-preview:renew" => Ok(self
                .computer_use
                .renew_preview(arg_str(args, 0).unwrap_or(""))),
            "computer-preview:close" => Ok(self
                .computer_use
                .close_preview(arg_str(args, 0).unwrap_or(""))),
            "computer-preview:get-active" => Ok(self.computer_use.get_active()),
            "computer-preview:get-active-agents" => Ok(self.computer_use.get_active_agents()),
            "computer-preview:get-active-agent-scopes" => {
                Ok(self.computer_use.get_active_agent_scopes())
            }
            "computer-preview:stop-agent" => {
                Ok(self.computer_use.stop_agent(arg_str(args, 0).unwrap_or("")))
            }
            "computer-preview:stop-all" => Ok(self.computer_use.stop_all()),
            "computer-preview:get-final-screenshots" => Ok(self
                .computer_use
                .get_final_screenshots(arg_str(args, 0).unwrap_or(""))),
            "computer-preview:dismiss-final-screenshots" => {
                Ok(self.computer_use.dismiss_final_screenshots(
                    arg_str(args, 0).unwrap_or(""),
                    arg_str(args, 1).unwrap_or(""),
                ))
            }
            "computer-preview:clear-conversation-final-screenshots" => Ok(self
                .computer_use
                .clear_conversation_final_screenshots(arg_str(args, 0).unwrap_or(""))),
            "computer-preview:open-finished-app" => Ok(json!({ "ok": true })),
            "actuator:unary" | "actuator:stream-start" | "actuator:stream-cancel" => {
                Ok(json!({ "ok": true }))
            }

            _ => Err(format!("Unhandled IPC channel `{channel}`")),
        }
    }
}

fn arg_str(args: &[Value], idx: usize) -> Option<&str> {
    args.get(idx).and_then(|v| v.as_str())
}

fn arg_u32(args: &[Value], idx: usize) -> u32 {
    args.get(idx).and_then(|v| v.as_u64()).unwrap_or(0) as u32
}

/// Determines if a `#RGB` or `#RRGGBB` CSS color is perceptually dark (luminance < 128).
pub fn is_hex_color_dark(color: &str) -> Option<bool> {
    let hex = color.trim().strip_prefix('#')?;
    let (r, g, b) = if hex.len() == 3 {
        let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
        let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
        let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
        (r, g, b)
    } else if hex.len() >= 6 {
        let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
        let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
        let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
        (r, g, b)
    } else {
        return None;
    };
    let luma = (299u32 * r as u32 + 587u32 * g as u32 + 114u32 * b as u32) / 1000;
    Some(luma < 128)
}

/// Normalizes local file paths from `file://` URIs, percent-encoded strings, leading-slash
/// VS Code/WebView URIs (`/C:/...`), optional `@` chip prefixes, and surrounding quotes.
pub fn normalize_local_file_path(raw: &str) -> PathBuf {
    let mut s = raw.trim().to_string();
    if let Some(rest) = s.strip_prefix('@') {
        s = rest.trim().to_string();
    }
    if s.len() >= 2
        && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')))
    {
        s = s[1..s.len() - 1].trim().to_string();
    }

    if s.len() >= 7 && s[..7].eq_ignore_ascii_case("file://") {
        if let Ok(parsed) = url::Url::parse(&s) {
            let host = parsed.host_str().unwrap_or("");
            let decoded_path = percent_encoding::percent_decode_str(parsed.path())
                .decode_utf8_lossy()
                .into_owned();
            if !host.is_empty() && !host.eq_ignore_ascii_case("localhost") {
                // UNC path: `file://server/share/file` -> `\\server\share\file`
                let unc_tail = decoded_path.replace('/', r"\");
                return PathBuf::from(format!(r"\\{host}{unc_tail}"));
            }
            s = decoded_path;
        } else {
            let without_scheme = &s[7..];
            let without_host = without_scheme
                .strip_prefix("localhost/")
                .map(|r| format!("/{r}"))
                .unwrap_or_else(|| without_scheme.to_string());
            s = percent_encoding::percent_decode_str(&without_host)
                .decode_utf8_lossy()
                .into_owned();
        }
    } else if s.len() >= 5
        && (s.as_bytes()[0] == b'/' || s.as_bytes()[0] == b'\\')
        && s.as_bytes()[1].is_ascii_alphabetic()
        && s[2..5].eq_ignore_ascii_case("%3a")
    {
        s = percent_encoding::percent_decode_str(&s)
            .decode_utf8_lossy()
            .into_owned();
    }

    // Strip leading slash before Windows drive letter (`/C:/Users/...` or `/c:\...`)
    let bytes = s.as_bytes();
    if bytes.len() >= 3
        && (bytes[0] == b'/' || bytes[0] == b'\\')
        && bytes[1].is_ascii_alphabetic()
        && bytes[2] == b':'
    {
        s = s[1..].to_string();
    }

    // Strip Windows extended-length verbatim prefixes if present
    if let Some(unc) = s.strip_prefix(r"\\?\UNC\") {
        s = format!(r"\\{unc}");
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        s = rest.to_string();
    }

    #[cfg(windows)]
    {
        let b = s.as_bytes();
        if (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':') || s.starts_with(r"\\") {
            s = s.replace('/', r"\");
        }
    }

    PathBuf::from(s)
}

pub fn compute_relative_display_path(target: &Path, workspace_root: Option<&Path>) -> String {
    let norm_target = normalize_local_file_path(&target.to_string_lossy());
    if let Some(root) = workspace_root {
        let norm_root = normalize_local_file_path(&root.to_string_lossy());
        if let (Ok(ct), Ok(cr)) = (norm_target.canonicalize(), norm_root.canonicalize()) {
            if let Ok(rel) = ct.strip_prefix(&cr) {
                let s = rel.to_string_lossy().replace('\\', "/");
                return if s.is_empty() { ".".to_string() } else { s };
            }
        }
        // Lexical case-insensitive relative calculation (collapses `.`/`..`, handles
        // non-existent paths, Windows drive casing, sibling `../`, and UNC share boundaries).
        if let Some(rel) = compute_lexical_relative(&norm_target, &norm_root) {
            return rel;
        }
    }
    norm_target.to_string_lossy().replace('\\', "/")
}

fn normalize_lexical_segments(path_str: &str, is_unc: bool) -> Vec<String> {
    let mut stack: Vec<String> = Vec::new();
    let min_depth = if is_unc { 2 } else { 1 };
    for seg in path_str.split('/').filter(|s| !s.is_empty()) {
        if seg == "." {
            continue;
        }
        if seg == ".." {
            if stack.len() > min_depth {
                stack.pop();
            }
            continue;
        }
        stack.push(seg.to_string());
    }
    stack
}

fn compute_lexical_relative(target: &Path, root: &Path) -> Option<String> {
    let t_str = target.to_string_lossy().replace('\\', "/");
    let r_str = root.to_string_lossy().replace('\\', "/");
    let t_is_unc = t_str.starts_with("//");
    let r_is_unc = r_str.starts_with("//");
    if t_is_unc != r_is_unc {
        return None;
    }

    let t_parts = normalize_lexical_segments(&t_str, t_is_unc);
    let r_parts = normalize_lexical_segments(&r_str, r_is_unc);
    if t_parts.is_empty() || r_parts.is_empty() {
        return None;
    }

    if t_is_unc {
        // UNC paths must share identical \\server\share before computing relative segments
        if t_parts.len() < 2
            || r_parts.len() < 2
            || !t_parts[0].eq_ignore_ascii_case(&r_parts[0])
            || !t_parts[1].eq_ignore_ascii_case(&r_parts[1])
        {
            return None;
        }
    }

    // Require matching Windows drive prefix (case-insensitive) when drive-qualified
    let t_is_drive = !t_is_unc && t_parts[0].len() == 2 && t_parts[0].ends_with(':');
    let r_is_drive = !r_is_unc && r_parts[0].len() == 2 && r_parts[0].ends_with(':');
    if t_is_drive != r_is_drive {
        return None;
    }
    if t_is_drive && !t_parts[0].eq_ignore_ascii_case(&r_parts[0]) {
        return None;
    }

    let mut common = 0usize;
    while common < t_parts.len() && common < r_parts.len() {
        let same = if cfg!(windows) || t_is_drive || t_is_unc {
            t_parts[common].eq_ignore_ascii_case(&r_parts[common])
        } else {
            t_parts[common] == r_parts[common]
        };
        if !same {
            break;
        }
        common += 1;
    }
    let min_common = if t_is_unc { 2 } else { 1 };
    if common < min_common {
        return None;
    }

    let mut out: Vec<&str> = vec![".."; r_parts.len() - common];
    for seg in &t_parts[common..] {
        out.push(seg.as_str());
    }
    if out.is_empty() {
        Some(".".to_string())
    } else {
        Some(out.join("/"))
    }
}
