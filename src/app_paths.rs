use std::env;
use std::path::{Path, PathBuf};

/// Discovered paths for an existing official Antigravity installation (strictly read-only).
#[derive(Debug, Clone)]
pub struct AntigravityInstall {
    pub install_root: PathBuf,
    pub language_server_bin: PathBuf,
    pub desktop_helper_bin: Option<PathBuf>,
    pub unpacked_node_modules: Option<PathBuf>,
    pub ide_version: String,
}

/// Application data directories owned exclusively by Ideal Antigravity
/// (never writes inside Google's Antigravity installation folder).
#[derive(Debug, Clone)]
pub struct AppPaths {
    /// `%LOCALAPPDATA%\IdealAntigravity`
    pub data_root: PathBuf,
    /// Isolated extracted/hooked web bundle cache keyed by SHA-256 of `language_server.exe`
    pub bundle_cache_dir: PathBuf,
    /// Dedicated WebView2 user-data directory (separate from Electron)
    pub webview2_data_dir: PathBuf,
    /// Persistent host `nativeStorage` JSON store (Antigravity 2.40.0 compatible)
    pub native_storage_path: PathBuf,
    /// Ideal Antigravity customization & feature settings (`settings.json`)
    pub settings_path: PathBuf,
    /// Per-chat auto-drafts and version history directory
    pub drafts_dir: PathBuf,
    /// Logs directory (`language_server.log`, `ideal-host.log`)
    pub logs_dir: PathBuf,
    /// Staged self-update downloads & extracted releases directory
    pub updates_dir: PathBuf,
    /// Official `~/.gemini` directory (shared untouched with Google's Antigravity)
    pub gemini_dir: PathBuf,
    /// Official `~/.gemini/antigravity` app data directory
    pub gemini_antigravity_dir: PathBuf,
}

impl AppPaths {
    pub fn resolve() -> Result<Self, String> {
        let home =
            user_home_dir().ok_or_else(|| "Cannot determine user home directory".to_string())?;
        let local_app_data = env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("AppData").join("Local"));
        let data_root = env::var_os("IDEAL_AGY_DATA_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| local_app_data.join("IdealAntigravity"));

        Ok(Self::from_roots(data_root, home.join(".gemini")))
    }

    pub fn from_roots(data_root: PathBuf, gemini_dir: PathBuf) -> Self {
        Self {
            bundle_cache_dir: data_root.join("bundle-cache"),
            webview2_data_dir: data_root.join("webview2-data"),
            native_storage_path: data_root.join("storage.json"),
            settings_path: data_root.join("settings.json"),
            drafts_dir: data_root.join("drafts"),
            logs_dir: data_root.join("logs"),
            updates_dir: data_root.join("updates"),
            gemini_antigravity_dir: gemini_dir.join("antigravity"),
            data_root,
            gemini_dir,
        }
    }

    pub fn ensure_dirs(&self) -> std::io::Result<()> {
        for dir in [
            &self.data_root,
            &self.bundle_cache_dir,
            &self.webview2_data_dir,
            &self.drafts_dir,
            &self.logs_dir,
            &self.updates_dir,
        ] {
            std::fs::create_dir_all(dir)?;
        }
        Ok(())
    }

    pub fn ls_log_path(&self) -> PathBuf {
        self.logs_dir.join("language_server.log")
    }

    pub fn host_log_path(&self) -> PathBuf {
        self.logs_dir.join("ideal-host.log")
    }
}

pub fn user_home_dir() -> Option<PathBuf> {
    env::var_os("USERPROFILE")
        .or_else(|| env::var_os("HOME"))
        .map(PathBuf::from)
}

/// Auto-discovers the official Google Antigravity `language_server.exe` without
/// modifying any file in the installation directory.
pub fn discover_antigravity_install(
    explicit_ls_override: Option<&Path>,
) -> Option<AntigravityInstall> {
    let mut candidates: Vec<PathBuf> = Vec::new();

    if let Some(p) = explicit_ls_override {
        candidates.push(p.to_path_buf());
    }
    if let Some(p) = env::var_os("IDEAL_AGY_LS_BIN") {
        candidates.push(PathBuf::from(p));
    }
    if let Some(p) = env::var_os("CODEIUM_LANGUAGE_SERVER_BIN") {
        candidates.push(PathBuf::from(p));
    }

    // Standard Windows per-user and machine installation paths
    if let Some(local) = env::var_os("LOCALAPPDATA").map(PathBuf::from) {
        candidates.push(
            local
                .join("Programs")
                .join("antigravity")
                .join("resources")
                .join("bin")
                .join("language_server.exe"),
        );
        candidates.push(
            local
                .join("Programs")
                .join("Antigravity")
                .join("resources")
                .join("bin")
                .join("language_server.exe"),
        );
        candidates.push(
            local
                .join("antigravity")
                .join("resources")
                .join("bin")
                .join("language_server.exe"),
        );
    }

    for env_key in ["ProgramFiles", "ProgramFiles(x86)"] {
        if let Some(pf) = env::var_os(env_key).map(PathBuf::from) {
            candidates.push(
                pf.join("Antigravity")
                    .join("resources")
                    .join("bin")
                    .join("language_server.exe"),
            );
            candidates.push(
                pf.join("antigravity")
                    .join("resources")
                    .join("bin")
                    .join("language_server.exe"),
            );
        }
    }

    // Alongside our own executable (portable layout if placed next to resources/bin)
    if let Ok(exe) = env::current_exe() {
        if let Some(parent) = exe.parent() {
            candidates.push(
                parent
                    .join("resources")
                    .join("bin")
                    .join("language_server.exe"),
            );
        }
    }

    for candidate in candidates {
        if candidate.is_file() {
            return Some(build_install_descriptor(candidate));
        }
    }

    None
}

pub fn build_install_descriptor(ls_bin: PathBuf) -> AntigravityInstall {
    let bin_dir = ls_bin.parent().map(Path::to_path_buf).unwrap_or_default();
    let resources_dir = bin_dir.parent().map(Path::to_path_buf).unwrap_or_default();
    let install_root = resources_dir
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| bin_dir.clone());

    let helper_candidate = bin_dir.join("agy-desktop-helper.exe");
    let desktop_helper_bin = helper_candidate.is_file().then_some(helper_candidate);

    let unpacked_nm = resources_dir.join("app.asar.unpacked").join("node_modules");
    let unpacked_node_modules = unpacked_nm.is_dir().then_some(unpacked_nm);

    // Best-effort read of app.asar package.json version (read-only), defaulting to 2.40.0
    let ide_version = read_asar_app_version(&resources_dir.join("app.asar"))
        .unwrap_or_else(|| "2.40.0".to_string());

    AntigravityInstall {
        install_root,
        language_server_bin: ls_bin,
        desktop_helper_bin,
        unpacked_node_modules,
        ide_version,
    }
}

/// Strictly read-only inspection of `package.json` inside `app.asar` to discover
/// the installed Antigravity version string (e.g. `2.40.0`).
pub fn read_asar_app_version(asar_path: &Path) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};

    let mut file = std::fs::File::open(asar_path).ok()?;
    let mut prefix = [0u8; 16];
    file.read_exact(&mut prefix).ok()?;
    let json_len = u32::from_le_bytes([prefix[12], prefix[13], prefix[14], prefix[15]]) as usize;
    if json_len == 0 || json_len > 32 * 1024 * 1024 {
        return None;
    }

    let mut header_bytes = vec![0u8; json_len];
    file.read_exact(&mut header_bytes).ok()?;
    let header: serde_json::Value = serde_json::from_slice(&header_bytes).ok()?;
    let pkg = header.get("files")?.get("package.json")?;
    let offset: u64 = pkg.get("offset")?.as_str()?.parse().ok()?;
    let size = pkg.get("size")?.as_u64()? as usize;
    if size == 0 || size > 1024 * 1024 {
        return None;
    }

    let aligned_header = json_len.div_ceil(4) * 4;
    let base_offset = 16u64 + aligned_header as u64;
    file.seek(SeekFrom::Start(base_offset + offset)).ok()?;
    let mut pkg_bytes = vec![0u8; size];
    file.read_exact(&mut pkg_bytes).ok()?;
    let pkg_json: serde_json::Value = serde_json::from_slice(&pkg_bytes).ok()?;
    pkg_json
        .get("version")
        .and_then(|v| v.as_str())
        .map(ToOwned::to_owned)
}

/// Returns true if the given path resides inside the official Antigravity install root.
/// Used by tests and safety assertions to guarantee we NEVER write inside Google's install dir.
pub fn is_inside_dir(candidate: &Path, root: &Path) -> bool {
    let norm_c = candidate
        .canonicalize()
        .unwrap_or_else(|_| candidate.to_path_buf());
    let norm_r = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    norm_c.starts_with(&norm_r)
}
