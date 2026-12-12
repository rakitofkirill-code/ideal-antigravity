use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CssBounds {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WcvTabState {
    pub tab_key: String,
    pub web_contents_id: u32,
    pub partition: String,
    pub url: String,
    pub title: String,
    pub visible: bool,
    pub pinned: bool,
    pub elevated: bool,
    pub elevation_reason: Option<String>,
    pub agent_controlling: bool,
    pub overlay_active: bool,
    pub drag_over: bool,
    pub bounds: CssBounds,
    pub viewport_width: Option<u32>,
    pub viewport_height: Option<u32>,
    pub dialog_policy: String, // "prompt" | "auto_accept" | "auto_dismiss"
    pub file_chooser_policy: String, // "prompt" | "block" | "allow_list"
    pub download_dir: Option<String>,
    pub security_state: SecurityState,
    pub allowed_cert_origins: HashSet<String>,
    pub network_requests: Vec<NetworkRequestEntry>,
    pub cursor_state: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecurityState {
    pub level: String, // "secure" | "neutral" | "insecure" | "warning"
    pub cert_error: Option<String>,
    pub url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkRequestEntry {
    pub id: String,
    pub url: String,
    pub method: String,
    pub status: u16,
    pub resource_type: String,
    pub timestamp_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadEntry {
    pub download_id: String,
    pub web_contents_id: u32,
    pub url: String,
    pub save_path: PathBuf,
    pub total_bytes: u64,
    pub received_bytes: u64,
    pub state: String, // "pending_approval" | "in_progress" | "completed" | "cancelled"
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredCookie {
    pub domain: String,
    pub name: String,
    pub value: String,
    pub path: String,
    pub secure: bool,
    pub http_only: bool,
    pub expires_utc: Option<i64>,
}

/// Commands queued for execution on native child WebView2 controllers by `webview_host`.
#[derive(Debug, Clone)]
pub enum WcvHostCommand {
    Acquire { tab_key: String, url: String },
    Show { tab_key: String, bounds: CssBounds },
    Hide { tab_key: String },
    SetBounds { tab_key: String, bounds: CssBounds },
    Navigate { tab_key: String, url: String },
    Control { tab_key: String, action: String },
    Elevate { tab_key: String, focus: bool },
    Demote { tab_key: String },
    EvalJs { tab_key: String, script: String },
    Dispose { tab_key: String },
}

/// Manages Antigravity 2.40.0's embedded Agent Browser (`wcv:*`) tabs, z-order state,
/// security policies, downloads, dialogs, file chooser policies, WebMCP state, and
/// partition cookie stores.
pub struct WcvBrowserManager {
    next_wc_id: RwLock<u32>,
    tabs: RwLock<HashMap<String, WcvTabState>>,
    wc_to_key: RwLock<HashMap<u32, String>>,
    downloads: RwLock<HashMap<String, DownloadEntry>>,
    partition_cookies: RwLock<HashMap<String, Vec<StoredCookie>>>,
    portal_overlay_open: RwLock<bool>,
    theme_color: RwLock<String>,
    webmcp_enabled: RwLock<bool>,
    default_download_dir: RwLock<PathBuf>,
    pending_host_cmds: RwLock<Vec<WcvHostCommand>>,
}

impl WcvBrowserManager {
    pub fn new(default_download_dir: PathBuf) -> Self {
        Self {
            next_wc_id: RwLock::new(100),
            tabs: RwLock::new(HashMap::new()),
            wc_to_key: RwLock::new(HashMap::new()),
            downloads: RwLock::new(HashMap::new()),
            partition_cookies: RwLock::new(HashMap::new()),
            portal_overlay_open: RwLock::new(false),
            theme_color: RwLock::new("#0f111a".to_string()),
            webmcp_enabled: RwLock::new(false),
            default_download_dir: RwLock::new(default_download_dir),
            pending_host_cmds: RwLock::new(Vec::new()),
        }
    }

    pub fn drain_host_commands(&self) -> Vec<WcvHostCommand> {
        std::mem::take(&mut *self.pending_host_cmds.write())
    }

    fn push_cmd(&self, cmd: WcvHostCommand) {
        self.pending_host_cmds.write().push(cmd);
    }

    pub fn default_download_dir(&self) -> PathBuf {
        self.default_download_dir.read().clone()
    }

    pub fn set_default_download_dir(&self, dir: PathBuf) {
        *self.default_download_dir.write() = dir;
    }

    pub fn acquire(&self, req: &Value) -> Value {
        let tab_key = req
            .get("tabKey")
            .or_else(|| req.get("key"))
            .and_then(|v| v.as_str())
            .unwrap_or("default")
            .to_string();
        let partition = req
            .get("partition")
            .and_then(|v| v.as_str())
            .unwrap_or("persist:hub-browser-default")
            .to_string();
        let initial_url = req
            .get("url")
            .and_then(|v| v.as_str())
            .unwrap_or("about:blank")
            .to_string();

        let mut tabs = self.tabs.write();
        if let Some(existing) = tabs.get(&tab_key) {
            return json!({
                "ok": true,
                "tabKey": existing.tab_key,
                "webContentsId": existing.web_contents_id,
                "partition": existing.partition,
                "url": existing.url,
            });
        }

        let wc_id = {
            let mut n = self.next_wc_id.write();
            let id = *n;
            *n += 1;
            id
        };

        let sec_level = classify_url_security(&initial_url).to_string();
        let state = WcvTabState {
            tab_key: tab_key.clone(),
            web_contents_id: wc_id,
            partition: partition.clone(),
            url: initial_url.clone(),
            title: String::new(),
            visible: false,
            pinned: false,
            elevated: false,
            elevation_reason: None,
            agent_controlling: false,
            overlay_active: false,
            drag_over: false,
            bounds: CssBounds::default(),
            viewport_width: None,
            viewport_height: None,
            dialog_policy: "prompt".to_string(),
            file_chooser_policy: "prompt".to_string(),
            download_dir: None,
            security_state: SecurityState {
                level: sec_level,
                cert_error: None,
                url: initial_url.clone(),
            },
            allowed_cert_origins: HashSet::new(),
            network_requests: Vec::new(),
            cursor_state: json!({"active": false}),
        };

        tabs.insert(tab_key.clone(), state);
        self.wc_to_key.write().insert(wc_id, tab_key.clone());
        self.push_cmd(WcvHostCommand::Acquire {
            tab_key: tab_key.clone(),
            url: initial_url.clone(),
        });

        json!({
            "ok": true,
            "tabKey": tab_key,
            "webContentsId": wc_id,
            "partition": partition,
            "url": initial_url,
        })
    }

    pub fn show(&self, tab_key: &str, bounds: CssBounds) -> Value {
        if let Some(tab) = self.tabs.write().get_mut(tab_key) {
            tab.visible = true;
            tab.bounds = bounds.clone();
            self.push_cmd(WcvHostCommand::Show {
                tab_key: tab_key.to_string(),
                bounds,
            });
            return json!({"ok": true});
        }
        json!({"ok": false, "error": "tab_not_found"})
    }

    pub fn hide(&self, tab_key: &str) -> Value {
        if let Some(tab) = self.tabs.write().get_mut(tab_key) {
            tab.visible = false;
            self.push_cmd(WcvHostCommand::Hide {
                tab_key: tab_key.to_string(),
            });
            return json!({"ok": true});
        }
        json!({"ok": false})
    }

    pub fn set_bounds(&self, tab_key: &str, bounds: CssBounds) -> Value {
        if let Some(tab) = self.tabs.write().get_mut(tab_key) {
            tab.bounds = bounds.clone();
            self.push_cmd(WcvHostCommand::SetBounds {
                tab_key: tab_key.to_string(),
                bounds,
            });
            return json!({"ok": true});
        }
        json!({"ok": false})
    }

    pub fn navigate(&self, tab_key: &str, url: &str) -> Value {
        if !is_safe_browser_url(url) {
            return json!({"ok": false, "error": "blocked_url_scheme"});
        }
        if let Some(tab) = self.tabs.write().get_mut(tab_key) {
            tab.url = url.to_string();
            tab.security_state = SecurityState {
                level: classify_url_security(url).to_string(),
                cert_error: None,
                url: url.to_string(),
            };
            self.push_cmd(WcvHostCommand::Navigate {
                tab_key: tab_key.to_string(),
                url: url.to_string(),
            });
            return json!({"ok": true, "url": url});
        }
        json!({"ok": false, "error": "tab_not_found"})
    }

    pub fn control(&self, tab_key: &str, action: &str) -> Value {
        if self.tabs.read().contains_key(tab_key) {
            self.push_cmd(WcvHostCommand::Control {
                tab_key: tab_key.to_string(),
                action: action.to_string(),
            });
            return json!({"ok": true});
        }
        json!({"ok": false})
    }

    pub fn elevate(&self, tab_key: &str, reason: &str, focus: bool) -> Value {
        if let Some(tab) = self.tabs.write().get_mut(tab_key) {
            tab.elevated = true;
            tab.elevation_reason = Some(reason.to_string());
            self.push_cmd(WcvHostCommand::Elevate {
                tab_key: tab_key.to_string(),
                focus,
            });
            return json!({"ok": true, "zOrder": "elevated"});
        }
        json!({"ok": false})
    }

    pub fn demote(&self, tab_key: &str) -> Value {
        if let Some(tab) = self.tabs.write().get_mut(tab_key) {
            tab.elevated = false;
            tab.elevation_reason = None;
            self.push_cmd(WcvHostCommand::Demote {
                tab_key: tab_key.to_string(),
            });
            return json!({"ok": true, "zOrder": "demoted"});
        }
        json!({"ok": false})
    }

    pub fn set_pinned(&self, tab_key: &str, pinned: bool) -> Value {
        if let Some(tab) = self.tabs.write().get_mut(tab_key) {
            tab.pinned = pinned;
            return json!({"ok": true});
        }
        json!({"ok": false})
    }

    pub fn set_agent_controlling(&self, tab_key: &str, active: bool) -> Value {
        if let Some(tab) = self.tabs.write().get_mut(tab_key) {
            tab.agent_controlling = active;
            return json!({"ok": true});
        }
        json!({"ok": false})
    }

    pub fn set_overlay_active(&self, tab_key: &str, active: bool) -> Value {
        if let Some(tab) = self.tabs.write().get_mut(tab_key) {
            tab.overlay_active = active;
            return json!({"ok": true});
        }
        json!({"ok": false})
    }

    pub fn set_drag_over(&self, tab_key: &str, active: bool) -> Value {
        if let Some(tab) = self.tabs.write().get_mut(tab_key) {
            tab.drag_over = active;
            return json!({"ok": true});
        }
        json!({"ok": false})
    }

    pub fn set_portal_overlay_open(&self, open: bool) -> Value {
        *self.portal_overlay_open.write() = open;
        json!({"ok": true})
    }

    pub fn set_theme_color(&self, color: &str) -> Value {
        *self.theme_color.write() = color.to_string();
        json!({"ok": true})
    }

    pub fn set_viewport_size(
        &self,
        tab_key: &str,
        width: Option<u32>,
        height: Option<u32>,
    ) -> Value {
        if let Some(tab) = self.tabs.write().get_mut(tab_key) {
            tab.viewport_width = width;
            tab.viewport_height = height;
            return json!({"ok": true});
        }
        json!({"ok": false})
    }

    pub fn push_cursor_state(&self, tab_key: &str, state: Value) -> Value {
        if let Some(tab) = self.tabs.write().get_mut(tab_key) {
            tab.cursor_state = state;
            return json!({"ok": true});
        }
        json!({"ok": false})
    }

    pub fn dispose(&self, tab_key: &str) -> Value {
        if let Some(removed) = self.tabs.write().remove(tab_key) {
            self.wc_to_key.write().remove(&removed.web_contents_id);
            self.push_cmd(WcvHostCommand::Dispose {
                tab_key: tab_key.to_string(),
            });
            return json!({"ok": true});
        }
        json!({"ok": false})
    }

    pub fn tab_count(&self) -> usize {
        self.tabs.read().len()
    }

    pub fn get_tab(&self, tab_key: &str) -> Option<WcvTabState> {
        self.tabs.read().get(tab_key).cloned()
    }

    fn key_by_wc_id(&self, wc_id: u32) -> Option<String> {
        self.wc_to_key.read().get(&wc_id).cloned()
    }

    pub fn set_dialog_policy(&self, wc_id: u32, policy: &str) -> Value {
        if let Some(key) = self.key_by_wc_id(wc_id) {
            if let Some(tab) = self.tabs.write().get_mut(&key) {
                tab.dialog_policy = policy.to_string();
                return json!({"ok": true});
            }
        }
        json!({"ok": true})
    }

    pub fn set_file_chooser_policy(&self, wc_id: u32, policy: &str) -> Value {
        if let Some(key) = self.key_by_wc_id(wc_id) {
            if let Some(tab) = self.tabs.write().get_mut(&key) {
                tab.file_chooser_policy = policy.to_string();
                return json!({"ok": true});
            }
        }
        json!({"ok": true})
    }

    pub fn allow_certificate(&self, wc_id: u32, url: &str) -> Value {
        if let Ok(parsed) = url::Url::parse(url) {
            let origin = parsed.origin().ascii_serialization();
            if let Some(key) = self.key_by_wc_id(wc_id) {
                if let Some(tab) = self.tabs.write().get_mut(&key) {
                    tab.allowed_cert_origins.insert(origin);
                    tab.security_state.cert_error = None;
                }
            }
        }
        json!({"ok": true})
    }

    pub fn set_download_dir(&self, wc_id: u32, dir: &str) -> Value {
        if let Some(key) = self.key_by_wc_id(wc_id) {
            if let Some(tab) = self.tabs.write().get_mut(&key) {
                tab.download_dir = Some(dir.to_string());
            }
        }
        json!({"ok": true})
    }

    pub fn get_network_requests(&self, wc_id: u32) -> Value {
        if let Some(key) = self.key_by_wc_id(wc_id) {
            if let Some(tab) = self.tabs.read().get(&key) {
                return json!(tab.network_requests);
            }
        }
        json!([])
    }

    pub fn clear_network_requests(&self, wc_id: u32) -> Value {
        if let Some(key) = self.key_by_wc_id(wc_id) {
            if let Some(tab) = self.tabs.write().get_mut(&key) {
                tab.network_requests.clear();
            }
        }
        json!({"ok": true})
    }

    pub fn set_webmcp_enabled(&self, enabled: bool) -> Value {
        *self.webmcp_enabled.write() = enabled;
        json!({"ok": true, "enabled": enabled})
    }

    pub fn is_webmcp_enabled(&self) -> bool {
        *self.webmcp_enabled.read()
    }

    /// Validates that a persistent browser partition matches Antigravity 2.40.0's `VALID_PARTITION_RE`.
    pub fn is_valid_partition(partition: &str) -> bool {
        if let Some(rest) = partition.strip_prefix("persist:hub-browser-") {
            !rest.is_empty()
                && rest
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        } else {
            false
        }
    }

    pub fn store_imported_cookies(&self, partition: &str, cookies: Vec<StoredCookie>) -> usize {
        let count = cookies.len();
        let mut map = self.partition_cookies.write();
        let entry = map.entry(partition.to_string()).or_default();
        for c in cookies {
            if let Some(existing) = entry
                .iter_mut()
                .find(|e| e.domain == c.domain && e.name == c.name && e.path == c.path)
            {
                *existing = c;
            } else {
                entry.push(c);
            }
        }
        count
    }

    pub fn list_cookie_sites(&self, partition: &str) -> Value {
        let map = self.partition_cookies.read();
        let mut counts: HashMap<String, usize> = HashMap::new();
        if let Some(list) = map.get(partition) {
            for c in list {
                let site = c.domain.trim_start_matches('.').to_ascii_lowercase();
                *counts.entry(site).or_insert(0) += 1;
            }
        }
        let mut sites: Vec<Value> = counts
            .into_iter()
            .map(|(site, count)| json!({"site": site, "cookieCount": count}))
            .collect();
        sites.sort_by(|a, b| {
            a["site"]
                .as_str()
                .unwrap_or("")
                .cmp(b["site"].as_str().unwrap_or(""))
        });
        json!(sites)
    }

    pub fn clear_cookies_for_site(&self, partition: &str, site: &str) -> Value {
        let norm = site.trim_start_matches('.').to_ascii_lowercase();
        let mut removed = 0usize;
        if let Some(list) = self.partition_cookies.write().get_mut(partition) {
            let before = list.len();
            list.retain(|c| {
                let d = c.domain.trim_start_matches('.').to_ascii_lowercase();
                !(d == norm || d.ends_with(&format!(".{norm}")))
            });
            removed = before - list.len();
        }
        json!({"ok": true, "removed": removed})
    }

    pub fn clear_all_partition_data(&self, partition: &str) -> Value {
        self.partition_cookies.write().remove(partition);
        json!({"ok": true})
    }

    pub fn register_download(&self, entry: DownloadEntry) {
        self.downloads
            .write()
            .insert(entry.download_id.clone(), entry);
    }

    pub fn resolve_download(&self, download_id: &str, approve: bool) -> Value {
        if let Some(dl) = self.downloads.write().get_mut(download_id) {
            dl.state = if approve {
                "in_progress".to_string()
            } else {
                "cancelled".to_string()
            };
            return json!({"ok": true, "state": dl.state});
        }
        json!({"ok": false})
    }

    pub fn cancel_download(&self, download_id: &str) -> Value {
        self.resolve_download(download_id, false)
    }

    pub fn get_download_path(&self, download_id: &str) -> Option<PathBuf> {
        self.downloads
            .read()
            .get(download_id)
            .map(|d| d.save_path.clone())
    }
}

pub fn is_safe_browser_url(raw: &str) -> bool {
    if raw == "about:blank" {
        return true;
    }
    let Ok(parsed) = url::Url::parse(raw) else {
        return false;
    };
    matches!(parsed.scheme(), "http" | "https" | "about")
}

fn classify_url_security(raw: &str) -> &'static str {
    if let Ok(parsed) = url::Url::parse(raw) {
        match parsed.scheme() {
            "https" => "secure",
            "http" => {
                if matches!(parsed.host_str(), Some("127.0.0.1" | "localhost" | "::1")) {
                    "neutral"
                } else {
                    "insecure"
                }
            }
            _ => "neutral",
        }
    } else {
        "neutral"
    }
}
