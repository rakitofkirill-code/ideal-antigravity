use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const RENAME_RETRY_DELAYS_MS: [u64; 4] = [50, 100, 150, 200];
const DEFAULT_STORAGE_MAX_BYTES: usize = 32 * 1024 * 1024;
const MAX_DRAFT_HISTORY_PER_CHAT: usize = 30;
static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Atomic write with Windows antivirus/indexer EPERM/EACCES/EBUSY retry semantics
/// matching Antigravity 2.40.0's `StorageManager`.
///
/// Uses `MoveFileExW(MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)` on Windows
/// so the existing target file is NEVER deleted before replacement succeeds.
pub fn atomic_write_bytes(path: &Path, data: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!(
        "tmp.{}.{}.{}",
        std::process::id(),
        now_millis(),
        seq
    ));
    {
        let mut f = File::create(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
    }

    for (attempt, delay) in RENAME_RETRY_DELAYS_MS.iter().enumerate() {
        match replace_file_atomic(&tmp, path) {
            Ok(()) => return Ok(()),
            Err(err) if attempt + 1 < RENAME_RETRY_DELAYS_MS.len() => {
                log::warn!("atomic replace retry ({attempt}): {err}");
                std::thread::sleep(Duration::from_millis(*delay));
            }
            Err(err) => {
                let _ = fs::remove_file(&tmp);
                return Err(err);
            }
        }
    }
    Ok(())
}

#[cfg(windows)]
fn replace_file_atomic(src: &Path, dst: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{
        MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
    };

    let src_w: Vec<u16> = src
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let dst_w: Vec<u16> = dst
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        MoveFileExW(
            PCWSTR(src_w.as_ptr()),
            PCWSTR(dst_w.as_ptr()),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
        .map_err(|e| std::io::Error::other(e.to_string()))
    }
}

#[cfg(not(windows))]
fn replace_file_atomic(src: &Path, dst: &Path) -> std::io::Result<()> {
    fs::rename(src, dst)
}

pub fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Persistent Antigravity 2.40.0 `nativeStorage` key-value store.
pub struct NativeStorage {
    path: PathBuf,
    max_bytes: usize,
    items: RwLock<Map<String, Value>>,
}

impl NativeStorage {
    pub fn open(path: PathBuf) -> Self {
        Self::open_with_limit(path, DEFAULT_STORAGE_MAX_BYTES)
    }

    pub fn open_with_limit(path: PathBuf, max_bytes: usize) -> Self {
        let loaded = fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default();

        Self {
            path,
            max_bytes,
            items: RwLock::new(loaded),
        }
    }

    pub fn get_items(&self) -> Map<String, Value> {
        self.items.read().clone()
    }

    /// Applies key-value updates (`Value::Null` deletes the key).
    /// Returns the map of applied changes for broadcasting `storage:changed`.
    pub fn update_items(&self, changes: Map<String, Value>) -> Result<Map<String, Value>, String> {
        let mut guard = self.items.write();
        let mut next = guard.clone();
        let mut applied = Map::new();

        for (k, v) in changes {
            if v.is_null() {
                next.remove(&k);
            } else {
                next.insert(k.clone(), v.clone());
            }
            applied.insert(k, v);
        }

        let serialized = serde_json::to_vec_pretty(&Value::Object(next.clone()))
            .map_err(|e| format!("Storage serialize failed: {e}"))?;
        if serialized.len() > self.max_bytes {
            return Err("Storage is full".to_string());
        }

        atomic_write_bytes(&self.path, &serialized)
            .map_err(|e| format!("Storage persist failed: {e}"))?;
        *guard = next;
        Ok(applied)
    }
}

/// Complete Ideal Antigravity customization & optimization settings (native Rust source of truth).
/// Every optional UI module defaults to `false` so cold boot & idle RAM remain minimal.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct IdealSettings {
    pub theme: String,
    pub ui_style: String,
    pub accent_color: String,
    pub font_family: String,
    pub font_size: u8,
    pub custom_css: String,
    pub wallpaper_path: String,
    pub wallpaper_opacity: f32,
    pub wallpaper_blur: u8,
    pub language: String,
    pub hud_enabled: bool,
    pub seasonal_fx: String, // "off" | "snow" | "aurora" | "embers"
    pub skvoza_files_enabled: bool,
    pub large_file_preview_enabled: bool,
    pub subagent_badges_enabled: bool,
    pub minimize_to_tray: bool,
    pub eco_qos_enabled: bool,
    pub register_protocol_handler: bool,
    pub hotkey_toggle: String,
    pub hotkey_studio: String,
    pub update_repo: String,
    pub auto_check_updates: bool,
    pub auto_download_updates: bool,
    pub skipped_update_version: String,
    pub presets: HashMap<String, ThemePreset>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThemePreset {
    pub name: String,
    pub theme: String,
    pub ui_style: String,
    pub accent_color: String,
    pub font_family: String,
    pub wallpaper_path: String,
    pub wallpaper_opacity: f32,
    pub wallpaper_blur: u8,
}

impl Default for IdealSettings {
    fn default() -> Self {
        Self {
            theme: "stock".to_string(),
            ui_style: "stock".to_string(),
            accent_color: String::new(),
            font_family: String::new(),
            font_size: 0,
            custom_css: String::new(),
            wallpaper_path: String::new(),
            wallpaper_opacity: 0.22,
            wallpaper_blur: 6,
            language: "ru".to_string(),
            hud_enabled: false,
            seasonal_fx: "off".to_string(),
            skvoza_files_enabled: true,
            large_file_preview_enabled: true,
            subagent_badges_enabled: true,
            minimize_to_tray: false,
            eco_qos_enabled: true,
            register_protocol_handler: true,
            hotkey_toggle: "Alt+Shift+A".to_string(),
            hotkey_studio: "Alt+Shift+S".to_string(),
            update_repo: crate::updater::DEFAULT_UPDATE_REPO.to_string(),
            auto_check_updates: true,
            auto_download_updates: false,
            skipped_update_version: String::new(),
            presets: HashMap::new(),
        }
    }
}

pub struct SettingsStore {
    path: PathBuf,
    state: RwLock<IdealSettings>,
}

impl SettingsStore {
    pub fn open(path: PathBuf) -> Self {
        let mut loaded = fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<IdealSettings>(&s).ok())
            .unwrap_or_default();
        // Migrate any legacy invented themes so official Antigravity styling is preserved by default
        if matches!(
            loaded.theme.as_str(),
            "obsidian" | "slate" | "midnight" | "nord" | "paper" | ""
        ) {
            loaded.theme = "stock".to_string();
        }
        if loaded.ui_style == "clean" || loaded.ui_style.is_empty() {
            loaded.ui_style = "stock".to_string();
        }
        Self {
            path,
            state: RwLock::new(loaded),
        }
    }

    pub fn get(&self) -> IdealSettings {
        self.state.read().clone()
    }

    pub fn update_patch(&self, patch: Value) -> Result<IdealSettings, String> {
        let mut current = serde_json::to_value(self.state.read().clone())
            .map_err(|e| format!("Settings encode error: {e}"))?;
        if let (Some(dst), Some(src)) = (current.as_object_mut(), patch.as_object()) {
            for (k, v) in src {
                dst.insert(k.clone(), v.clone());
            }
        }
        let mut updated: IdealSettings =
            serde_json::from_value(current).map_err(|e| format!("Invalid settings patch: {e}"))?;
        // Clamp numeric bounds safely (0 = preserve native Antigravity font size untouched)
        if updated.font_size > 0 {
            updated.font_size = updated.font_size.clamp(11, 24);
        }
        updated.wallpaper_opacity = updated.wallpaper_opacity.clamp(0.0, 0.95);
        updated.wallpaper_blur = updated.wallpaper_blur.min(40);
        if updated.language != "ru" && updated.language != "en" {
            updated.language = "en".to_string();
        }
        if !matches!(
            updated.seasonal_fx.as_str(),
            "off" | "snow" | "aurora" | "embers"
        ) {
            updated.seasonal_fx = "off".to_string();
        }

        let bytes = serde_json::to_vec_pretty(&updated)
            .map_err(|e| format!("Settings serialize error: {e}"))?;
        atomic_write_bytes(&self.path, &bytes).map_err(|e| format!("Settings write error: {e}"))?;
        *self.state.write() = updated.clone();
        Ok(updated)
    }

    pub fn save_preset(&self, name: &str) -> Result<IdealSettings, String> {
        let clean = name.trim();
        if clean.is_empty() {
            return Err("Preset name cannot be empty".to_string());
        }
        let mut guard = self.state.write();
        let preset = ThemePreset {
            name: clean.to_string(),
            theme: guard.theme.clone(),
            ui_style: guard.ui_style.clone(),
            accent_color: guard.accent_color.clone(),
            font_family: guard.font_family.clone(),
            wallpaper_path: guard.wallpaper_path.clone(),
            wallpaper_opacity: guard.wallpaper_opacity,
            wallpaper_blur: guard.wallpaper_blur,
        };
        guard.presets.insert(clean.to_string(), preset);
        let bytes = serde_json::to_vec_pretty(&*guard)
            .map_err(|e| format!("Preset serialize error: {e}"))?;
        atomic_write_bytes(&self.path, &bytes).map_err(|e| format!("Preset write error: {e}"))?;
        Ok(guard.clone())
    }

    pub fn apply_preset(&self, name: &str) -> Result<IdealSettings, String> {
        let mut guard = self.state.write();
        let Some(preset) = guard.presets.get(name).cloned() else {
            return Err(format!("Preset `{name}` not found"));
        };
        guard.theme = preset.theme;
        guard.ui_style = preset.ui_style;
        guard.accent_color = preset.accent_color;
        guard.font_family = preset.font_family;
        guard.wallpaper_path = preset.wallpaper_path;
        guard.wallpaper_opacity = preset.wallpaper_opacity.clamp(0.0, 0.95);
        guard.wallpaper_blur = preset.wallpaper_blur.min(40);
        let bytes = serde_json::to_vec_pretty(&*guard)
            .map_err(|e| format!("Preset serialize error: {e}"))?;
        atomic_write_bytes(&self.path, &bytes).map_err(|e| format!("Preset write error: {e}"))?;
        Ok(guard.clone())
    }

    pub fn delete_preset(&self, name: &str) -> Result<IdealSettings, String> {
        let mut guard = self.state.write();
        guard.presets.remove(name);
        let bytes = serde_json::to_vec_pretty(&*guard)
            .map_err(|e| format!("Preset serialize error: {e}"))?;
        atomic_write_bytes(&self.path, &bytes).map_err(|e| format!("Preset write error: {e}"))?;
        Ok(guard.clone())
    }
}

/// Per-chat auto-saved draft with version history.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftVersion {
    pub timestamp_ms: u64,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatDraftRecord {
    pub chat_id: String,
    pub current_text: String,
    pub updated_at_ms: u64,
    pub history: Vec<DraftVersion>,
}

pub struct DraftStore {
    dir: PathBuf,
}

impl DraftStore {
    pub fn new(dir: PathBuf) -> Self {
        let _ = fs::create_dir_all(&dir);
        Self { dir }
    }

    fn record_path(&self, chat_id: &str) -> PathBuf {
        let safe_id: String = chat_id
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .take(80)
            .collect();
        let file = if safe_id.is_empty() {
            "default.json".to_string()
        } else {
            format!("{safe_id}.json")
        };
        self.dir.join(file)
    }

    pub fn get(&self, chat_id: &str) -> Option<ChatDraftRecord> {
        let raw = fs::read_to_string(self.record_path(chat_id)).ok()?;
        serde_json::from_str(&raw).ok()
    }

    pub fn save(&self, chat_id: &str, text: &str) -> Result<ChatDraftRecord, String> {
        let now = now_millis();
        let mut record = self.get(chat_id).unwrap_or(ChatDraftRecord {
            chat_id: chat_id.to_string(),
            current_text: String::new(),
            updated_at_ms: now,
            history: Vec::new(),
        });

        if record.current_text == text {
            return Ok(record);
        }

        if !record.current_text.trim().is_empty() {
            record.history.push(DraftVersion {
                timestamp_ms: record.updated_at_ms,
                text: record.current_text.clone(),
            });
            if record.history.len() > MAX_DRAFT_HISTORY_PER_CHAT {
                let drop_n = record.history.len() - MAX_DRAFT_HISTORY_PER_CHAT;
                record.history.drain(0..drop_n);
            }
        }

        record.current_text = text.to_string();
        record.updated_at_ms = now;

        let bytes = serde_json::to_vec_pretty(&record)
            .map_err(|e| format!("Draft serialize error: {e}"))?;
        atomic_write_bytes(&self.record_path(chat_id), &bytes)
            .map_err(|e| format!("Draft write error: {e}"))?;
        Ok(record)
    }

    pub fn restore_version(&self, chat_id: &str, index: usize) -> Result<ChatDraftRecord, String> {
        let record = self
            .get(chat_id)
            .ok_or_else(|| format!("No draft found for `{chat_id}`"))?;
        let version = record
            .history
            .get(index)
            .ok_or_else(|| format!("Draft history index {index} out of bounds"))?;
        let restored_text = version.text.clone();
        self.save(chat_id, &restored_text)
    }

    pub fn list_all(&self) -> Vec<ChatDraftRecord> {
        let mut out = Vec::new();
        if let Ok(rd) = fs::read_dir(&self.dir) {
            for entry in rd.flatten() {
                if entry.path().extension().and_then(|s| s.to_str()) == Some("json") {
                    if let Ok(raw) = fs::read_to_string(entry.path()) {
                        if let Ok(rec) = serde_json::from_str::<ChatDraftRecord>(&raw) {
                            out.push(rec);
                        }
                    }
                }
            }
        }
        out.sort_by_key(|a| std::cmp::Reverse(a.updated_at_ms));
        out
    }

    pub fn delete(&self, chat_id: &str) -> bool {
        fs::remove_file(self.record_path(chat_id)).is_ok()
    }
}

/// Exportable chat message payload for ZIP export.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportChatMessage {
    pub role: String,
    pub content: String,
    #[serde(default)]
    pub timestamp: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportChatBundle {
    pub chat_id: String,
    pub title: String,
    pub messages: Vec<ExportChatMessage>,
    #[serde(default)]
    pub metadata: Value,
}

/// Pure-Rust DEFLATE ZIP chat exporter (markdown + raw JSON + manifest).
pub fn export_chats_to_zip(chats: &[ExportChatBundle], output_zip: &Path) -> Result<u64, String> {
    if chats.is_empty() {
        return Err("Cannot export empty chat list".to_string());
    }
    if let Some(parent) = output_zip.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Cannot create export dir `{}`: {e}", parent.display()))?;
    }

    let file = File::create(output_zip)
        .map_err(|e| format!("Cannot create ZIP `{}`: {e}", output_zip.display()))?;
    let mut writer = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .unix_permissions(0o644);

    let mut manifest_entries = Vec::new();

    for (idx, chat) in chats.iter().enumerate() {
        let slug = sanitize_zip_slug(&chat.title, idx + 1);
        let md_name = format!("{slug}.md");
        let json_name = format!("{slug}.json");

        let mut md = String::new();
        md.push_str(&format!("# {}\n\n", chat.title));
        md.push_str(&format!("- Chat ID: `{}`\n", chat.chat_id));
        md.push_str(&format!("- Messages: {}\n\n---\n\n", chat.messages.len()));
        for msg in &chat.messages {
            let model_tag = msg
                .model
                .as_deref()
                .map(|m| format!(" (`{m}`)"))
                .unwrap_or_default();
            let ts_tag = msg
                .timestamp
                .as_deref()
                .map(|t| format!(" — {t}"))
                .unwrap_or_default();
            md.push_str(&format!("## {}{}{}\n\n", msg.role, model_tag, ts_tag));
            md.push_str(&msg.content);
            md.push_str("\n\n");
        }

        writer
            .start_file(&md_name, options)
            .map_err(|e| format!("ZIP start_file `{md_name}` failed: {e}"))?;
        writer
            .write_all(md.as_bytes())
            .map_err(|e| format!("ZIP write `{md_name}` failed: {e}"))?;

        let raw_json = serde_json::to_vec_pretty(chat)
            .map_err(|e| format!("Serialize chat JSON failed: {e}"))?;
        writer
            .start_file(&json_name, options)
            .map_err(|e| format!("ZIP start_file `{json_name}` failed: {e}"))?;
        writer
            .write_all(&raw_json)
            .map_err(|e| format!("ZIP write `{json_name}` failed: {e}"))?;

        manifest_entries.push(serde_json::json!({
            "chatId": chat.chat_id,
            "title": chat.title,
            "markdown": md_name,
            "json": json_name,
            "messageCount": chat.messages.len(),
        }));
    }

    let manifest = serde_json::json!({
        "exporter": "Ideal Antigravity",
        "version": env!("CARGO_PKG_VERSION"),
        "exportedAtMs": now_millis(),
        "chatCount": chats.len(),
        "chats": manifest_entries,
    });
    writer
        .start_file("manifest.json", options)
        .map_err(|e| format!("ZIP manifest start failed: {e}"))?;
    writer
        .write_all(
            serde_json::to_string_pretty(&manifest)
                .unwrap_or_default()
                .as_bytes(),
        )
        .map_err(|e| format!("ZIP manifest write failed: {e}"))?;

    writer
        .finish()
        .map_err(|e| format!("ZIP finalize failed: {e}"))?;

    let size = fs::metadata(output_zip).map(|m| m.len()).unwrap_or(0);
    Ok(size)
}

fn sanitize_zip_slug(title: &str, idx: usize) -> String {
    let cleaned: String = title
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else if c.is_whitespace() {
                '-'
            } else {
                '_'
            }
        })
        .take(48)
        .collect();
    let trimmed = cleaned.trim_matches(|c| c == '-' || c == '_');
    if trimmed.is_empty() {
        format!("chat-{idx:03}")
    } else {
        format!("{idx:03}-{trimmed}")
    }
}

/// Activity / sessions / tokens analytics snapshot derived from `~/.gemini/antigravity`
/// plus live session telemetry.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ActivityStats {
    pub brain_sessions: usize,
    pub total_artifacts: usize,
    pub total_artifact_bytes: u64,
    pub installed_skills: usize,
    pub active_drafts: usize,
    pub estimated_tokens_total: u64,
    pub live_tps: f64,
    pub live_session_tokens: u64,
    pub quota_remaining_pct: Option<f32>,
    pub recent_sessions: Vec<SessionSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSummary {
    pub id: String,
    pub artifact_count: usize,
    pub bytes: u64,
    pub modified_ms: u64,
}

/// Thread-safe live telemetry tracker (TPS, tokens, quota) merged with disk stats.
#[derive(Default)]
pub struct TelemetryState {
    inner: RwLock<LiveTelemetry>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveTelemetry {
    pub live_tps: f64,
    pub live_session_tokens: u64,
    pub quota_remaining_pct: Option<f32>,
    pub last_model: Option<String>,
}

impl TelemetryState {
    pub fn record(
        &self,
        tps: Option<f64>,
        delta_tokens: u64,
        quota_pct: Option<f32>,
        model: Option<String>,
    ) {
        let mut g = self.inner.write();
        if let Some(t) = tps {
            if t.is_finite() && t >= 0.0 {
                g.live_tps = t;
            }
        }
        g.live_session_tokens = g.live_session_tokens.saturating_add(delta_tokens);
        if let Some(q) = quota_pct {
            g.quota_remaining_pct = Some(q.clamp(0.0, 100.0));
        }
        if let Some(m) = model {
            g.last_model = Some(m);
        }
    }

    pub fn snapshot(&self) -> LiveTelemetry {
        self.inner.read().clone()
    }
}

/// Scans `~/.gemini/` read-only to produce the Activity/Sessions/Tokens Dashboard snapshot.
pub fn scan_activity_stats(
    gemini_dir: &Path,
    drafts_dir: &Path,
    live: &LiveTelemetry,
) -> ActivityStats {
    let mut stats = ActivityStats {
        live_tps: live.live_tps,
        live_session_tokens: live.live_session_tokens,
        quota_remaining_pct: live.quota_remaining_pct,
        ..Default::default()
    };

    // Count installed skills under ~/.gemini/config/skills
    let skills_dir = gemini_dir.join("config").join("skills");
    if let Ok(rd) = fs::read_dir(&skills_dir) {
        stats.installed_skills = rd
            .flatten()
            .filter(|e| e.path().is_dir() && e.path().join("SKILL.md").is_file())
            .count();
    }

    // Count active drafts
    if let Ok(rd) = fs::read_dir(drafts_dir) {
        stats.active_drafts = rd
            .flatten()
            .filter(|e| e.path().extension().and_then(|s| s.to_str()) == Some("json"))
            .count();
    }

    // Scan ~/.gemini/antigravity/brain sessions (bounded depth to stay instant)
    let brain_dir = gemini_dir.join("antigravity").join("brain");
    if let Ok(rd) = fs::read_dir(&brain_dir) {
        let mut sessions = Vec::new();
        for entry in rd.flatten() {
            let p = entry.path();
            if !p.is_dir() {
                continue;
            }
            let id = entry.file_name().to_string_lossy().to_string();
            let mut art_count = 0usize;
            let mut bytes = 0u64;
            let mut latest_ms = 0u64;
            if let Ok(inner) = fs::read_dir(&p) {
                for f in inner.flatten() {
                    if let Ok(meta) = f.metadata() {
                        if meta.is_file() {
                            art_count += 1;
                            bytes = bytes.saturating_add(meta.len());
                            let m = meta
                                .modified()
                                .ok()
                                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                                .map(|d| d.as_millis() as u64)
                                .unwrap_or(0);
                            if m > latest_ms {
                                latest_ms = m;
                            }
                        }
                    }
                }
            }
            stats.brain_sessions += 1;
            stats.total_artifacts += art_count;
            stats.total_artifact_bytes = stats.total_artifact_bytes.saturating_add(bytes);
            sessions.push(SessionSummary {
                id,
                artifact_count: art_count,
                bytes,
                modified_ms: latest_ms,
            });
        }
        sessions.sort_by_key(|a| std::cmp::Reverse(a.modified_ms));
        sessions.truncate(12);
        stats.recent_sessions = sessions;
    }

    // Conservative UTF-8 text artifact token estimate (~4 bytes/token) + live session tokens
    stats.estimated_tokens_total =
        (stats.total_artifact_bytes / 4).saturating_add(live.live_session_tokens);

    stats
}

// =========================================================================
// Codex-Style Profile Activity & Subagent Cascade Model Scanner (Real Data)
// =========================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyTokenBucket {
    pub date: String, // YYYY-MM-DD
    pub tokens: u64,
    pub threads: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginUsageItem {
    pub name: String,
    pub calls: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ProfileActivityReport {
    pub lifetime_tokens: u64,
    pub peak_tokens: u64,
    pub longest_task_secs: u64,
    pub current_streak_days: u32,
    pub longest_streak_days: u32,
    pub fast_mode_pct: f32,
    pub most_used_reasoning: String,
    pub most_used_reasoning_pct: f32,
    pub skills_explored: usize,
    pub total_skills_used: u64,
    pub total_threads: usize,
    pub daily_activity: Vec<DailyTokenBucket>,
    pub top_plugins: Vec<PluginUsageItem>,
    pub generated_at_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CascadeModelInfo {
    pub cascade_id: String,
    pub actual_model_raw: String,
    pub actual_label: String,
    pub family: String,
    pub executed_labels: Vec<String>,
    pub switched_during_run: bool,
}

/// Converts a raw model identifier like `gemini-4-hydrogen-tiered-high` into a clean display label.
pub fn format_friendly_model_label(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let lower = trimmed.to_ascii_lowercase();
    let mut parts: Vec<&str> = lower
        .split(['-', '_'])
        .filter(|s| !s.is_empty() && *s != "tiered" && *s != "preview")
        .collect();
    let effort = match parts.last().copied() {
        Some("xhigh") => {
            parts.pop();
            Some("Extra High")
        }
        Some("high") => {
            parts.pop();
            Some("High")
        }
        Some("medium") | Some("med") => {
            parts.pop();
            Some("Medium")
        }
        Some("low") => {
            parts.pop();
            Some("Low")
        }
        _ => None,
    };
    let base = parts
        .into_iter()
        .map(|tok| {
            if tok == "gpt" {
                "GPT".to_string()
            } else if tok.chars().all(|c| c.is_ascii_digit() || c == '.') {
                tok.to_string()
            } else {
                let mut ch = tok.chars();
                match ch.next() {
                    Some(first) => format!("{}{}", first.to_ascii_uppercase(), ch.as_str()),
                    None => String::new(),
                }
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    match effort {
        Some(e) if !base.is_empty() => format!("{base} ({e})"),
        _ if !base.is_empty() => base,
        _ => trimmed.to_string(),
    }
}

/// Extracts coarse model family (e.g. `gemini-4-hydrogen`, `claude`, `gpt`) for `≠` comparison.
pub fn extract_model_family(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.contains("claude") {
        return "claude".to_string();
    }
    if lower.contains("gpt") || lower.starts_with("o1") || lower.starts_with("o3") {
        return "gpt".to_string();
    }
    if lower.contains("hydrogen") {
        return "gemini-hydrogen".to_string();
    }
    if lower.contains("neon") {
        return "gemini-neon".to_string();
    }
    if lower.contains("carbon") {
        return "gemini-carbon".to_string();
    }
    if lower.contains("flash") {
        return "gemini-flash".to_string();
    }
    if lower.contains("gemini") {
        return "gemini".to_string();
    }
    lower
        .split(['-', '_', ' '])
        .take(2)
        .collect::<Vec<_>>()
        .join("-")
}

/// Parses an ISO-8601 timestamp (`YYYY-MM-DDTHH:MM:SS...`) into `(days_since_unix_epoch, unix_secs)`.
pub fn parse_iso8601_day_and_secs(ts: &str) -> Option<(i64, i64)> {
    let b = ts.as_bytes();
    if b.len() < 19 || b[4] != b'-' || b[7] != b'-' || (b[10] != b'T' && b[10] != b' ') {
        return None;
    }
    let y: i64 = ts.get(0..4)?.parse().ok()?;
    let m: i64 = ts.get(5..7)?.parse().ok()?;
    let d: i64 = ts.get(8..10)?.parse().ok()?;
    let hh: i64 = ts.get(11..13)?.parse().ok()?;
    let mm: i64 = ts.get(14..16)?.parse().ok()?;
    let ss: i64 = ts.get(17..19)?.parse().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) || hh > 23 || mm > 59 || ss > 59 {
        return None;
    }
    let days = days_from_civil(y, m, d);
    Some((days, days * 86_400 + hh * 3600 + mm * 60 + ss))
}

/// Howard Hinnant's civil-to-days algorithm (days since 1970-01-01).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = y - if m <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Converts days since 1970-01-01 back into `"YYYY-MM-DD"`.
pub fn format_civil_from_days(z: i64) -> String {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let y = y + if m <= 2 { 1 } else { 0 };
    format!("{y:04}-{m:02}-{d:02}")
}

fn classify_reasoning_tier(model: &str) -> &'static str {
    let lower = model.to_ascii_lowercase();
    if lower.contains("xhigh") || lower.contains("extra-high") || lower.contains("extra_high") {
        "Extra High"
    } else if lower.contains("high") {
        "High"
    } else if lower.contains("medium") || lower.contains("-med") {
        "Medium"
    } else if lower.contains("low") || lower.contains("fast") || lower.contains("flash-lite") {
        "Low"
    } else {
        "Standard"
    }
}

fn is_fast_model(model: &str) -> bool {
    let lower = model.to_ascii_lowercase();
    lower.contains("flash")
        || lower.contains("lite")
        || lower.contains("fast")
        || lower.ends_with("-low")
        || lower.contains("_low")
}

fn extract_skill_name_from_path(path_str: &str) -> Option<String> {
    let cleaned = path_str.trim().trim_matches('"').trim_matches('\'');
    let norm = cleaned.replace('\\', "/");
    let lower = norm.to_ascii_lowercase();
    if !lower.ends_with("/skill.md") && lower != "skill.md" {
        return None;
    }
    let parts: Vec<&str> = norm.split('/').filter(|s| !s.is_empty()).collect();
    if parts.len() >= 2 {
        Some(parts[parts.len() - 2].to_string())
    } else {
        None
    }
}

#[derive(Deserialize)]
struct TranscriptPlannerLine<'a> {
    #[serde(borrow, default)]
    r#type: &'a str,
    #[serde(borrow, default)]
    created_at: Option<&'a str>,
    #[serde(borrow, default)]
    model: Option<&'a str>,
    #[serde(default)]
    input_tokens: u64,
    #[serde(default)]
    cache_read_tokens: u64,
    #[serde(default)]
    output_tokens: u64,
    #[serde(default)]
    tool_calls: Vec<TranscriptToolCall>,
}

#[derive(Deserialize)]
struct TranscriptToolCall {
    #[serde(default)]
    name: String,
    #[serde(default)]
    args: Option<TranscriptToolArgs>,
}

#[derive(Deserialize)]
struct TranscriptToolArgs {
    #[serde(rename = "Path", default)]
    path: Option<String>,
    #[serde(rename = "ServerName", default)]
    server_name: Option<String>,
}

/// Scans `~/.gemini/antigravity/brain/*/.system_generated/logs/transcript.jsonl` read-only
/// to produce real Codex-style profile metrics, 365-day heatmap, reasoning breakdown, skills, and plugins.
pub fn scan_profile_activity(gemini_dir: &Path) -> ProfileActivityReport {
    use std::collections::{BTreeMap, BTreeSet};
    use std::io::{BufRead, BufReader};

    let now_ms = now_millis();
    let today_day = (now_ms / 1000) as i64 / 86_400;

    let mut report = ProfileActivityReport {
        generated_at_ms: now_ms,
        ..Default::default()
    };

    let ag_dir = gemini_dir.join("antigravity");
    let brain_dir = ag_dir.join("brain");
    let convs_dir = ag_dir.join("conversations");

    // Deduplicate total threads across `brain/` dirs and `conversations/*.db`
    let mut thread_ids: BTreeSet<String> = BTreeSet::new();
    let mut transcript_paths: Vec<PathBuf> = Vec::new();

    if let Ok(rd) = fs::read_dir(&brain_dir) {
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_dir() {
                let id = entry.file_name().to_string_lossy().to_string();
                thread_ids.insert(id);
                let tp = p
                    .join(".system_generated")
                    .join("logs")
                    .join("transcript.jsonl");
                if tp.is_file() {
                    transcript_paths.push(tp);
                }
            }
        }
    }
    if let Ok(rd) = fs::read_dir(&convs_dir) {
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_file() {
                if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                    thread_ids.insert(stem.to_string());
                }
            }
        }
    }
    report.total_threads = thread_ids.len();

    let mut daily_tokens: BTreeMap<i64, u64> = BTreeMap::new();
    let mut daily_threads: BTreeMap<i64, u32> = BTreeMap::new();
    let mut active_days: BTreeSet<i64> = BTreeSet::new();
    let mut reasoning_counts: HashMap<&'static str, u64> = HashMap::new();
    let mut plugin_counts: HashMap<String, u64> = HashMap::new();
    let mut skills_set: BTreeSet<String> = BTreeSet::new();
    let mut total_planner_calls: u64 = 0;
    let mut fast_mode_calls: u64 = 0;

    for tp in &transcript_paths {
        let Ok(file) = File::open(tp) else {
            continue;
        };
        let reader = BufReader::with_capacity(64 * 1024, file);
        let mut thread_tokens: u64 = 0;
        let mut thread_active_secs: u64 = 0;
        let mut prev_ts: Option<i64> = None;
        let mut thread_days: BTreeSet<i64> = BTreeSet::new();

        for line in reader.lines().map_while(Result::ok) {
            if !line.contains("\"PLANNER_RESPONSE\"") {
                continue;
            }
            let Ok(obj) = serde_json::from_str::<TranscriptPlannerLine>(&line) else {
                continue;
            };
            if obj.r#type != "PLANNER_RESPONSE" {
                continue;
            }

            let step_tokens = obj
                .input_tokens
                .saturating_add(obj.cache_read_tokens)
                .saturating_add(obj.output_tokens);
            thread_tokens = thread_tokens.saturating_add(step_tokens);
            report.lifetime_tokens = report.lifetime_tokens.saturating_add(step_tokens);

            if let Some(created) = obj.created_at {
                if let Some((day, secs)) = parse_iso8601_day_and_secs(created) {
                    *daily_tokens.entry(day).or_insert(0) += step_tokens;
                    thread_days.insert(day);
                    active_days.insert(day);
                    if let Some(p) = prev_ts {
                        let delta = secs - p;
                        if delta > 0 && delta <= 45 * 60 {
                            thread_active_secs = thread_active_secs.saturating_add(delta as u64);
                        }
                    }
                    prev_ts = Some(secs);
                }
            }

            if let Some(model) = obj.model {
                if !model.is_empty() {
                    total_planner_calls += 1;
                    if is_fast_model(model) {
                        fast_mode_calls += 1;
                    }
                    *reasoning_counts
                        .entry(classify_reasoning_tier(model))
                        .or_insert(0) += 1;
                }
            }

            for tc in &obj.tool_calls {
                if tc.name == "read_file" {
                    if let Some(path_str) = tc.args.as_ref().and_then(|a| a.path.as_deref()) {
                        if let Some(skill) = extract_skill_name_from_path(path_str) {
                            skills_set.insert(skill);
                            report.total_skills_used += 1;
                        }
                    }
                } else if tc.name == "call_mcp_tool" {
                    if let Some(srv) = tc.args.as_ref().and_then(|a| a.server_name.as_deref()) {
                        let clean_srv = srv.trim().trim_matches('"').trim_matches('\'');
                        if !clean_srv.is_empty() {
                            *plugin_counts.entry(clean_srv.to_string()).or_insert(0) += 1;
                        }
                    }
                }
            }
        }

        for d in thread_days {
            *daily_threads.entry(d).or_insert(0) += 1;
        }
        if thread_tokens > report.peak_tokens {
            report.peak_tokens = thread_tokens;
        }
        if thread_active_secs > report.longest_task_secs {
            report.longest_task_secs = thread_active_secs;
        }
    }

    report.skills_explored = skills_set.len();
    if total_planner_calls > 0 {
        report.fast_mode_pct =
            ((fast_mode_calls as f64 / total_planner_calls as f64) * 1000.0).round() as f32 / 10.0;
        if let Some((&tier, &cnt)) = reasoning_counts.iter().max_by_key(|(_, &c)| c) {
            report.most_used_reasoning = tier.to_string();
            report.most_used_reasoning_pct =
                ((cnt as f64 / total_planner_calls as f64) * 1000.0).round() as f32 / 10.0;
        }
    }

    // Compute longest streak and current streak (active today or yesterday continues streak)
    let mut longest_streak = 0u32;
    let mut run = 0u32;
    let mut prev_day: Option<i64> = None;
    for &d in &active_days {
        if prev_day == Some(d - 1) {
            run += 1;
        } else {
            run = 1;
        }
        if run > longest_streak {
            longest_streak = run;
        }
        prev_day = Some(d);
    }
    report.longest_streak_days = longest_streak;

    let mut cur_streak = 0u32;
    let mut probe_day = if active_days.contains(&today_day) {
        today_day
    } else if active_days.contains(&(today_day - 1)) {
        today_day - 1
    } else {
        i64::MIN
    };
    if probe_day != i64::MIN {
        while active_days.contains(&probe_day) {
            cur_streak += 1;
            probe_day -= 1;
        }
    }
    report.current_streak_days = cur_streak;

    // Emit 364-day (52 full weeks) chronological matrix ending on `today_day`
    const MATRIX_DAYS: i64 = 52 * 7;
    let start_day = today_day - MATRIX_DAYS + 1;
    let mut buckets = Vec::with_capacity(MATRIX_DAYS as usize);
    for d in start_day..=today_day {
        buckets.push(DailyTokenBucket {
            date: format_civil_from_days(d),
            tokens: daily_tokens.get(&d).copied().unwrap_or(0),
            threads: daily_threads.get(&d).copied().unwrap_or(0),
        });
    }
    report.daily_activity = buckets;

    let mut plugins: Vec<PluginUsageItem> = plugin_counts
        .into_iter()
        .map(|(name, calls)| PluginUsageItem { name, calls })
        .collect();
    plugins.sort_by(|a, b| b.calls.cmp(&a.calls).then_with(|| a.name.cmp(&b.name)));
    plugins.truncate(5);
    report.top_plugins = plugins;

    report
}

/// Resolves real executed model metadata for specific subagent / conversation `cascadeId`s
/// directly from their local `~/.gemini/antigravity/brain/<id>/.system_generated/logs/transcript.jsonl`.
pub fn resolve_cascade_models(
    gemini_dir: &Path,
    cascade_ids: &[String],
) -> HashMap<String, CascadeModelInfo> {
    use std::io::{BufRead, BufReader};

    let mut out = HashMap::new();
    let brain_dir = gemini_dir.join("antigravity").join("brain");

    for raw_id in cascade_ids.iter().take(48) {
        let id = raw_id.trim();
        if id.is_empty()
            || id.len() > 80
            || !id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            continue;
        }
        let tp = brain_dir
            .join(id)
            .join(".system_generated")
            .join("logs")
            .join("transcript.jsonl");
        let Ok(file) = File::open(&tp) else {
            continue;
        };
        let reader = BufReader::with_capacity(32 * 1024, file);
        let mut executed_raw: Vec<String> = Vec::new();
        let mut last_raw = String::new();

        for line in reader.lines().map_while(Result::ok) {
            if !line.contains("\"PLANNER_RESPONSE\"") || !line.contains("\"model\"") {
                continue;
            }
            if let Ok(obj) = serde_json::from_str::<Value>(&line) {
                if obj.get("type").and_then(|v| v.as_str()) == Some("PLANNER_RESPONSE") {
                    if let Some(m) = obj.get("model").and_then(|v| v.as_str()) {
                        let m = m.trim();
                        if !m.is_empty() {
                            last_raw = m.to_string();
                            if !executed_raw.iter().any(|x| x == m) {
                                executed_raw.push(m.to_string());
                            }
                        }
                    }
                }
            }
        }

        if !last_raw.is_empty() {
            let executed_labels: Vec<String> = executed_raw
                .iter()
                .map(|m| format_friendly_model_label(m))
                .collect();
            out.insert(
                id.to_string(),
                CascadeModelInfo {
                    cascade_id: id.to_string(),
                    actual_label: format_friendly_model_label(&last_raw),
                    family: extract_model_family(&last_raw),
                    actual_model_raw: last_raw,
                    switched_during_run: executed_raw.len() > 1,
                    executed_labels,
                },
            );
        }
    }
    out
}
