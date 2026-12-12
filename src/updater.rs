use crate::storage::now_millis;
use crate::win32_native;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Default GitHub repository baked at compile time when building via CI (`owner/repo`).
/// Falls back to the upstream GitHub repository when `IDEAL_AGY_UPDATE_REPO` is not overridden.
pub const DEFAULT_UPDATE_REPO: &str = match option_env!("IDEAL_AGY_UPDATE_REPO") {
    Some(s) => s,
    None => "rakitofkirill-code/ideal-antigravity",
};

const WEBVIEW2_BOOTSTRAPPER_URL: &str = "https://go.microsoft.com/fwlink/p/?LinkId=2124703";
const MAX_MANIFEST_BYTES: usize = 2 * 1024 * 1024;
const MAX_REDIRECTS: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateSource {
    GitHubRepo { owner: String, repo: String },
    DirectManifestUrl(String),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseManifest {
    pub version: String,
    pub download_url: String,
    #[serde(default)]
    pub sha256: Option<String>,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub published_at: String,
    #[serde(default)]
    pub asset_name: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UpdaterStatus {
    Idle,
    Checking,
    Available,
    UpToDate,
    Downloading,
    Ready,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdaterStateSnapshot {
    pub current_version: String,
    pub status: UpdaterStatus,
    pub repo: String,
    pub available_version: Option<String>,
    pub release_notes: String,
    pub published_at: String,
    pub asset_name: String,
    pub download_url: String,
    pub expected_sha256: Option<String>,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub download_pct: u8,
    pub staged_dir: Option<String>,
    pub error: Option<String>,
    pub last_checked_ms: u64,
}

impl Default for UpdaterStateSnapshot {
    fn default() -> Self {
        Self {
            current_version: crate::version().to_string(),
            status: UpdaterStatus::Idle,
            repo: DEFAULT_UPDATE_REPO.to_string(),
            available_version: None,
            release_notes: String::new(),
            published_at: String::new(),
            asset_name: String::new(),
            download_url: String::new(),
            expected_sha256: None,
            downloaded_bytes: 0,
            total_bytes: None,
            download_pct: 0,
            staged_dir: None,
            error: None,
            last_checked_ms: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    /// `true` for final release, `false` for `-rc.1` / `-beta` so `0.2.0 > 0.2.0-rc.1`.
    pub is_stable: bool,
    pub pre_release: String,
}

pub fn parse_semver(raw: &str) -> Option<SemVer> {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    if trimmed.is_empty() {
        return None;
    }
    let no_build = trimmed.split('+').next().unwrap_or(trimmed);
    let (core, pre) = match no_build.split_once('-') {
        Some((c, p)) => (c, Some(p.trim().to_ascii_lowercase())),
        None => (no_build, None),
    };
    let mut parts = core.split('.');
    let major: u64 = parts.next()?.parse().ok()?;
    let minor: u64 = parts.next().unwrap_or("0").parse().ok()?;
    let patch: u64 = parts.next().unwrap_or("0").parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some(SemVer {
        major,
        minor,
        patch,
        is_stable: pre.is_none(),
        pre_release: pre.unwrap_or_default(),
    })
}

pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    match (parse_semver(current), parse_semver(candidate)) {
        (Some(cur), Some(cand)) => cand > cur,
        _ => false,
    }
}

fn is_valid_gh_slug(seg: &str) -> bool {
    !seg.is_empty()
        && seg.len() <= 100
        && seg
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn is_allowed_update_url(u: &url::Url) -> bool {
    if u.scheme().eq_ignore_ascii_case("https") {
        return u.host_str().is_some();
    }
    if u.scheme().eq_ignore_ascii_case("http") {
        if let Some(h) = u.host_str() {
            return h == "127.0.0.1" || h.eq_ignore_ascii_case("localhost") || h == "::1";
        }
    }
    false
}

/// Normalizes `owner/repo`, `https://github.com/owner/repo`, or a direct `https://.../latest.json`
/// manifest URL (plus loopback `http://127.0.0.1:...` for local testing).
pub fn normalize_update_source(raw: &str) -> Option<UpdateSource> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(parsed) = url::Url::parse(trimmed) {
        if !is_allowed_update_url(&parsed) {
            return None;
        }
        if parsed
            .host_str()
            .map(|h| h.eq_ignore_ascii_case("github.com"))
            .unwrap_or(false)
        {
            let segs: Vec<&str> = parsed
                .path_segments()
                .map(|s| s.filter(|p| !p.is_empty()).collect())
                .unwrap_or_default();
            if segs.len() == 2 && is_valid_gh_slug(segs[0]) && is_valid_gh_slug(segs[1]) {
                return Some(UpdateSource::GitHubRepo {
                    owner: segs[0].to_string(),
                    repo: segs[1].trim_end_matches(".git").to_string(),
                });
            }
        }
        return Some(UpdateSource::DirectManifestUrl(parsed.to_string()));
    }
    let (owner, repo) = trimmed.split_once('/')?;
    let owner = owner.trim();
    let repo = repo.trim().trim_end_matches(".git");
    if owner.contains('/') || !is_valid_gh_slug(owner) || !is_valid_gh_slug(repo) {
        return None;
    }
    Some(UpdateSource::GitHubRepo {
        owner: owner.to_string(),
        repo: repo.to_string(),
    })
}

fn parse_sha256_hex_opt(raw: Option<&str>) -> Option<String> {
    let s = raw?.trim().to_ascii_lowercase();
    if s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(s)
    } else {
        None
    }
}

fn extract_sha256_from_release_body(body: &str) -> Option<String> {
    for line in body.lines() {
        let lower = line.to_ascii_lowercase();
        if lower.contains("sha256") {
            for tok in lower.split(|c: char| !c.is_ascii_hexdigit()) {
                if tok.len() == 64 {
                    return Some(tok.to_string());
                }
            }
        }
    }
    None
}

/// Parses either a custom `latest.json` manifest or a GitHub Releases API JSON response.
pub fn parse_github_release_api_json(raw: &[u8]) -> Result<ReleaseManifest, String> {
    let val: Value =
        serde_json::from_slice(raw).map_err(|e| format!("Invalid release JSON: {e}"))?;

    // Check custom latest.json format first
    if let (Some(ver), Some(dl)) = (
        val.get("version").and_then(|v| v.as_str()),
        val.get("downloadUrl")
            .or_else(|| val.get("download_url"))
            .and_then(|v| v.as_str()),
    ) {
        let parsed_dl = url::Url::parse(dl)
            .map_err(|_| "Invalid downloadUrl in release manifest".to_string())?;
        if !is_allowed_update_url(&parsed_dl) {
            return Err("Blocked insecure non-HTTPS downloadUrl in manifest".to_string());
        }
        return Ok(ReleaseManifest {
            version: ver.trim().to_string(),
            download_url: parsed_dl.to_string(),
            sha256: parse_sha256_hex_opt(val.get("sha256").and_then(|v| v.as_str())),
            notes: val
                .get("notes")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            published_at: val
                .get("publishedAt")
                .or_else(|| val.get("published_at"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            asset_name: val
                .get("assetName")
                .or_else(|| val.get("asset_name"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
        });
    }

    // Standard GitHub Releases API response
    let tag = val
        .get("tag_name")
        .and_then(|v| v.as_str())
        .or_else(|| val.get("name").and_then(|v| v.as_str()))
        .ok_or("Release JSON missing tag_name/version")?;
    let body = val.get("body").and_then(|v| v.as_str()).unwrap_or("");
    let published_at = val
        .get("published_at")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let assets = val
        .get("assets")
        .and_then(|v| v.as_array())
        .ok_or("GitHub release has no downloadable assets")?;

    let mut chosen: Option<(&str, &str)> = None;
    for asset in assets {
        let name = asset.get("name").and_then(|v| v.as_str()).unwrap_or("");
        let dl = asset
            .get("browser_download_url")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if !name.to_ascii_lowercase().ends_with(".zip") || dl.is_empty() {
            continue;
        }
        let lower = name.to_ascii_lowercase();
        if lower.contains("ideal") && lower.contains("win") {
            chosen = Some((name, dl));
            break;
        }
        if chosen.is_none() {
            chosen = Some((name, dl));
        }
    }
    let (asset_name, download_url) =
        chosen.ok_or("No Windows ZIP asset found in latest release")?;
    let parsed_dl = url::Url::parse(download_url).map_err(|_| "Invalid GitHub asset URL")?;
    if !is_allowed_update_url(&parsed_dl) {
        return Err("Blocked insecure release asset URL".to_string());
    }

    Ok(ReleaseManifest {
        version: tag.trim().to_string(),
        download_url: parsed_dl.to_string(),
        sha256: extract_sha256_from_release_body(body),
        notes: body.to_string(),
        published_at,
        asset_name: asset_name.to_string(),
    })
}

pub fn fetch_latest_release(source: &UpdateSource) -> Result<ReleaseManifest, String> {
    match source {
        UpdateSource::DirectManifestUrl(url) => {
            let bytes = http_get_bytes(url, MAX_MANIFEST_BYTES)?;
            parse_github_release_api_json(&bytes)
        }
        UpdateSource::GitHubRepo { owner, repo } => {
            let manifest_url =
                format!("https://github.com/{owner}/{repo}/releases/latest/download/latest.json");
            if let Ok(bytes) = http_get_bytes(&manifest_url, MAX_MANIFEST_BYTES) {
                if let Ok(manifest) = parse_github_release_api_json(&bytes) {
                    return Ok(manifest);
                }
            }
            let api_url = format!("https://api.github.com/repos/{owner}/{repo}/releases/latest");
            let bytes = http_get_bytes(&api_url, MAX_MANIFEST_BYTES)?;
            parse_github_release_api_json(&bytes)
        }
    }
}

/// Validates SHA-256 (if provided) and unpacks an update ZIP safely into `staging_dir`.
/// Rejects path-traversal ZIP entries and verifies `IdealAntigravity.exe` has a PE `MZ` header.
pub fn extract_update_zip(
    zip_path: &Path,
    staging_dir: &Path,
    expected_sha256: Option<&str>,
) -> Result<PathBuf, String> {
    let actual_sha = compute_file_sha256(zip_path)?;
    if let Some(exp) = parse_sha256_hex_opt(expected_sha256) {
        if actual_sha != exp {
            let _ = fs::remove_file(zip_path);
            return Err(format!(
                "SHA-256 verification failed (expected {exp}, got {actual_sha})"
            ));
        }
    }

    if staging_dir.exists() {
        let _ = fs::remove_dir_all(staging_dir);
    }
    fs::create_dir_all(staging_dir).map_err(|e| format!("Cannot create staging directory: {e}"))?;

    let f = File::open(zip_path).map_err(|e| format!("Cannot open downloaded ZIP: {e}"))?;
    let mut archive =
        zip::ZipArchive::new(f).map_err(|e| format!("Corrupted update archive: {e}"))?;

    for idx in 0..archive.len() {
        let mut entry = archive
            .by_index(idx)
            .map_err(|e| format!("Failed reading archive entry: {e}"))?;
        let Some(rel_path) = entry.enclosed_name() else {
            return Err("Blocked unsafe path traversal entry in update ZIP".to_string());
        };
        let dest = staging_dir.join(&rel_path);
        if entry.is_dir() {
            fs::create_dir_all(&dest)
                .map_err(|e| format!("Failed creating extracted directory: {e}"))?;
            continue;
        }
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Failed creating parent directory: {e}"))?;
        }
        let mut out = File::create(&dest)
            .map_err(|e| format!("Failed creating extracted file {}: {e}", dest.display()))?;
        std::io::copy(&mut entry, &mut out)
            .map_err(|e| format!("Failed unpacking {}: {e}", dest.display()))?;
        out.sync_all()
            .map_err(|e| format!("Failed syncing {}: {e}", dest.display()))?;
    }

    let exe = find_extracted_exe_root(staging_dir)?;
    let mut magic = [0u8; 2];
    File::open(&exe)
        .and_then(|mut file| file.read_exact(&mut magic))
        .map_err(|e| format!("Cannot verify extracted IdealAntigravity.exe: {e}"))?;
    if &magic != b"MZ" {
        return Err("Extracted IdealAntigravity.exe is not a valid Windows executable".to_string());
    }
    Ok(exe.parent().unwrap_or(staging_dir).to_path_buf())
}

/// Supports archives both with files at root and nested inside a single top folder (e.g. `dist/`).
pub fn find_extracted_exe_root(root: &Path) -> Result<PathBuf, String> {
    let direct = root.join("IdealAntigravity.exe");
    if direct.is_file() {
        return Ok(direct);
    }
    if let Ok(rd) = fs::read_dir(root) {
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_dir() {
                let nested = p.join("IdealAntigravity.exe");
                if nested.is_file() {
                    return Ok(nested);
                }
            }
        }
    }
    Err("Update archive does not contain IdealAntigravity.exe".to_string())
}

pub fn compute_file_sha256(path: &Path) -> Result<String, String> {
    let mut file = File::open(path).map_err(|e| format!("Failed opening file for hash: {e}"))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("Failed reading file for hash: {e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// Atomically swaps staged update files into `target_dir`, creating `.old` backups and rolling
/// back cleanly if any file replacement fails.
pub fn apply_staged_update_files(staging_dir: &Path, target_dir: &Path) -> Result<(), String> {
    let exe_dir = find_extracted_exe_root(staging_dir)?
        .parent()
        .unwrap_or(staging_dir)
        .to_path_buf();
    fs::create_dir_all(target_dir).map_err(|e| format!("Cannot create target directory: {e}"))?;

    let mut backups: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut created: Vec<PathBuf> = Vec::new();

    if let Err(err) = copy_dir_with_rollback(&exe_dir, target_dir, &mut backups, &mut created) {
        for p in created {
            let _ = fs::remove_file(p);
        }
        for (bak, orig) in backups.into_iter().rev() {
            let _ = fs::remove_file(&orig);
            let _ = fs::rename(&bak, &orig);
        }
        return Err(err);
    }
    Ok(())
}

fn copy_dir_with_rollback(
    src_dir: &Path,
    dst_dir: &Path,
    backups: &mut Vec<(PathBuf, PathBuf)>,
    created: &mut Vec<PathBuf>,
) -> Result<(), String> {
    fs::create_dir_all(dst_dir).map_err(|e| format!("mkdir {}: {e}", dst_dir.display()))?;
    for entry in fs::read_dir(src_dir).map_err(|e| format!("readdir: {e}"))? {
        let entry = entry.map_err(|e| format!("dir entry: {e}"))?;
        let src = entry.path();
        let dst = dst_dir.join(entry.file_name());
        if src.is_dir() {
            copy_dir_with_rollback(&src, &dst, backups, created)?;
            continue;
        }
        if dst.exists() {
            let bak = dst.with_extension(format!(
                "{}.old",
                dst.extension().and_then(|s| s.to_str()).unwrap_or("bin")
            ));
            let _ = fs::remove_file(&bak);
            rename_with_retry(&dst, &bak)?;
            backups.push((bak, dst.clone()));
        } else {
            created.push(dst.clone());
        }
        fs::copy(&src, &dst)
            .map_err(|e| format!("Failed copying {} -> {}: {e}", src.display(), dst.display()))?;
    }
    Ok(())
}

fn rename_with_retry(src: &Path, dst: &Path) -> Result<(), String> {
    for attempt in 0..15 {
        match fs::rename(src, dst) {
            Ok(()) => return Ok(()),
            Err(err) if attempt < 14 => {
                log::warn!("Update swap retry ({attempt}): {err}");
                std::thread::sleep(Duration::from_millis(200));
            }
            Err(err) => {
                return Err(format!(
                    "Cannot replace locked file {}: {err}",
                    src.display()
                ));
            }
        }
    }
    Ok(())
}

fn cli_flag_value(args: &[String], flag: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == flag).map(|w| w[1].clone())
}

/// Runs in-place self-update helper mode before `SingleInstanceGuard` when invoked as
/// `IdealAntigravity.exe --apply-update --pid <pid> --target-dir <dir> --staging-dir <dir>`.
pub fn run_apply_update_cli(args: &[String]) -> Option<i32> {
    if !args.iter().any(|a| a == "--apply-update") {
        return None;
    }
    let pid: u32 = cli_flag_value(args, "--pid")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let Some(target_dir) = cli_flag_value(args, "--target-dir").map(PathBuf::from) else {
        return Some(1);
    };
    let Some(staging_dir) = cli_flag_value(args, "--staging-dir").map(PathBuf::from) else {
        return Some(1);
    };

    if pid > 0 {
        wait_for_pid_exit(pid, 15_000);
    }
    std::thread::sleep(Duration::from_millis(250));

    if let Err(err) = apply_staged_update_files(&staging_dir, &target_dir) {
        eprintln!("Failed applying update: {err}");
        return Some(1);
    }

    let launched_exe = target_dir.join("IdealAntigravity.exe");
    let _ = std::process::Command::new(&launched_exe)
        .arg("--cleanup-update")
        .arg(&staging_dir)
        .current_dir(&target_dir)
        .spawn();
    Some(0)
}

/// Non-exiting cleanup pass after restarting into the updated binary.
pub fn cleanup_after_update(args: &[String]) {
    if let Some(staging) = cli_flag_value(args, "--cleanup-update").map(PathBuf::from) {
        let _ = fs::remove_dir_all(&staging);
        if let Some(parent) = staging.parent() {
            if let Ok(rd) = fs::read_dir(parent) {
                for entry in rd.flatten() {
                    let p = entry.path();
                    if p.extension()
                        .and_then(|e| e.to_str())
                        .map(|e| e.eq_ignore_ascii_case("zip"))
                        .unwrap_or(false)
                    {
                        let _ = fs::remove_file(p);
                    }
                }
            }
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            if let Ok(rd) = fs::read_dir(dir) {
                for entry in rd.flatten() {
                    let p = entry.path();
                    if p.extension()
                        .and_then(|e| e.to_str())
                        .map(|e| e.eq_ignore_ascii_case("old"))
                        .unwrap_or(false)
                    {
                        let _ = fs::remove_file(p);
                    }
                }
            }
        }
    }
}

/// Coordinates host-side checking, downloading, staging, and spawning `--apply-update`.
pub struct UpdaterManager {
    updates_dir: PathBuf,
    state: Mutex<UpdaterStateSnapshot>,
}

impl UpdaterManager {
    pub fn new(updates_dir: PathBuf, initial_repo: String) -> Self {
        let mut snap = UpdaterStateSnapshot::default();
        if !initial_repo.trim().is_empty() {
            snap.repo = initial_repo.trim().to_string();
        }
        Self {
            updates_dir,
            state: Mutex::new(snap),
        }
    }

    pub fn snapshot(&self) -> UpdaterStateSnapshot {
        self.state.lock().clone()
    }

    pub fn set_repo(&self, repo: &str) {
        self.state.lock().repo = repo.trim().to_string();
    }

    pub fn check_now<F>(
        &self,
        repo_raw: &str,
        skipped_version: &str,
        emit: F,
    ) -> UpdaterStateSnapshot
    where
        F: Fn(&UpdaterStateSnapshot),
    {
        let repo_clean = repo_raw.trim().to_string();
        let Some(source) = normalize_update_source(&repo_clean) else {
            let mut st = self.state.lock();
            st.repo = repo_clean;
            st.status = UpdaterStatus::Error;
            st.error = Some(
                "Укажите репозиторий GitHub (owner/repo) или прямую HTTPS-ссылку на latest.json"
                    .to_string(),
            );
            st.last_checked_ms = now_millis();
            let snap = st.clone();
            drop(st);
            emit(&snap);
            return snap;
        };

        {
            let mut st = self.state.lock();
            st.repo = repo_clean;
            st.status = UpdaterStatus::Checking;
            st.error = None;
            emit(&st);
        }

        let res = fetch_latest_release(&source);
        let mut st = self.state.lock();
        st.last_checked_ms = now_millis();
        match res {
            Ok(manifest) => {
                if is_newer_version(&st.current_version, &manifest.version) {
                    st.available_version = Some(manifest.version.clone());
                    st.release_notes = manifest.notes;
                    st.published_at = manifest.published_at;
                    st.asset_name = manifest.asset_name;
                    st.download_url = manifest.download_url;
                    st.expected_sha256 = manifest.sha256;
                    st.downloaded_bytes = 0;
                    st.total_bytes = None;
                    st.download_pct = 0;
                    st.staged_dir = None;
                    st.error = None;
                    st.status = if !skipped_version.is_empty()
                        && skipped_version.trim_start_matches(['v', 'V'])
                            == manifest.version.trim_start_matches(['v', 'V'])
                    {
                        UpdaterStatus::Idle
                    } else {
                        UpdaterStatus::Available
                    };
                } else {
                    st.available_version = None;
                    st.release_notes.clear();
                    st.download_url.clear();
                    st.expected_sha256 = None;
                    st.staged_dir = None;
                    st.error = None;
                    st.status = UpdaterStatus::UpToDate;
                }
            }
            Err(err) => {
                st.status = UpdaterStatus::Error;
                st.error = Some(err);
            }
        }
        let snap = st.clone();
        drop(st);
        emit(&snap);
        snap
    }

    pub fn download_available<F>(&self, emit: F) -> UpdaterStateSnapshot
    where
        F: Fn(&UpdaterStateSnapshot),
    {
        let (dl_url, ver, expected_sha) = {
            let mut st = self.state.lock();
            if st.download_url.is_empty() {
                st.status = UpdaterStatus::Error;
                st.error = Some("No update URL available to download".to_string());
                let snap = st.clone();
                drop(st);
                emit(&snap);
                return snap;
            }
            st.status = UpdaterStatus::Downloading;
            st.downloaded_bytes = 0;
            st.total_bytes = None;
            st.download_pct = 0;
            st.error = None;
            emit(&st);
            (
                st.download_url.clone(),
                st.available_version
                    .clone()
                    .unwrap_or_else(|| "next".to_string()),
                st.expected_sha256.clone(),
            )
        };

        let _ = fs::create_dir_all(&self.updates_dir);
        let safe_ver: String = ver
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '.' || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let zip_path = self.updates_dir.join(format!("update-{safe_ver}.zip"));
        let staging_dir = self.updates_dir.join(format!("staged-{safe_ver}"));

        let mut last_pct_emitted = 255u8;
        let dl_res = http_download_to_file_sha256(&dl_url, &zip_path, |got, total_opt| {
            let pct = match total_opt {
                Some(tot) if tot > 0 => ((got * 100) / tot).min(99) as u8,
                _ => 0,
            };
            if pct != last_pct_emitted {
                last_pct_emitted = pct;
                let mut st = self.state.lock();
                st.downloaded_bytes = got;
                st.total_bytes = total_opt;
                st.download_pct = pct;
                emit(&st);
            }
        });

        let outcome = match dl_res {
            Ok(_sha) => extract_update_zip(&zip_path, &staging_dir, expected_sha.as_deref()),
            Err(err) => Err(err),
        };
        let _ = fs::remove_file(&zip_path);

        let mut st = self.state.lock();
        match outcome {
            Ok(root_dir) => {
                st.status = UpdaterStatus::Ready;
                st.download_pct = 100;
                st.staged_dir = Some(root_dir.to_string_lossy().to_string());
                st.error = None;
            }
            Err(err) => {
                let _ = fs::remove_dir_all(&staging_dir);
                st.status = UpdaterStatus::Error;
                st.staged_dir = None;
                st.error = Some(err);
            }
        }
        let snap = st.clone();
        drop(st);
        emit(&snap);
        snap
    }

    pub fn launch_staged_install(&self, target_dir: &Path) -> Result<(), String> {
        let staging_str = self
            .state
            .lock()
            .staged_dir
            .clone()
            .ok_or("No staged update ready to install")?;
        let staging_dir = PathBuf::from(&staging_str);
        let staged_exe = find_extracted_exe_root(&staging_dir)?;

        let helper_exe = self.updates_dir.join("IdealAntigravity-Updater.exe");
        fs::create_dir_all(&self.updates_dir)
            .map_err(|e| format!("Cannot prepare updates directory: {e}"))?;
        fs::copy(&staged_exe, &helper_exe)
            .map_err(|e| format!("Cannot copy updater helper: {e}"))?;

        std::process::Command::new(&helper_exe)
            .arg("--apply-update")
            .arg("--pid")
            .arg(std::process::id().to_string())
            .arg("--target-dir")
            .arg(target_dir)
            .arg("--staging-dir")
            .arg(&staging_dir)
            .current_dir(&self.updates_dir)
            .spawn()
            .map_err(|e| format!("Failed starting updater helper: {e}"))?;
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct InstallOptions {
    pub install_dir: PathBuf,
    pub create_desktop_shortcut: bool,
    pub create_shortcuts: bool,
    pub register_system: bool,
    pub version: String,
}

pub fn default_install_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(|| crate::app_paths::user_home_dir().map(|h| h.join("AppData").join("Local")))
        .unwrap_or_else(|| PathBuf::from("."))
        .join("IdealAntigravity")
        .join("app")
}

/// Installs Ideal Antigravity from a staged/portable directory (containing `IdealAntigravity.exe`
/// and optional `WebView2Loader.dll` / docs) into `opts.install_dir`, creates Windows shortcuts and
/// registers `antigravity://` + Uninstall metadata when enabled.
pub fn install_from_staged_dir(
    source_dir: &Path,
    setup_exe_path: Option<&Path>,
    opts: &InstallOptions,
) -> Result<PathBuf, String> {
    let exe_src = source_dir.join("IdealAntigravity.exe");
    if !exe_src.is_file() {
        return Err(format!(
            "IdealAntigravity.exe missing in {}",
            source_dir.display()
        ));
    }

    close_running_ideal_antigravity_if_in_dir(&opts.install_dir);
    fs::create_dir_all(&opts.install_dir)
        .map_err(|e| format!("Cannot create {}: {e}", opts.install_dir.display()))?;

    let installed_exe = opts.install_dir.join("IdealAntigravity.exe");
    fs::copy(&exe_src, &installed_exe)
        .map_err(|e| format!("Failed copying IdealAntigravity.exe: {e}"))?;

    for opt_name in [
        "WebView2Loader.dll",
        "LICENSE",
        "README.md",
        "THIRD_PARTY_NOTICES.md",
        "Launch-IdealAntigravity.cmd",
    ] {
        let candidate = source_dir.join(opt_name);
        if candidate.is_file() {
            let dst = opts.install_dir.join(opt_name);
            let _ = fs::copy(&candidate, &dst);
        }
    }

    let setup_copy = if let Some(setup_src) = setup_exe_path.filter(|p| p.is_file()) {
        let dst = opts.install_dir.join("IdealAntigravity-Setup.exe");
        if setup_src != dst {
            let _ = fs::copy(setup_src, &dst);
        }
        Some(dst)
    } else {
        None
    };

    if opts.register_system || opts.create_shortcuts {
        let official_install = crate::app_paths::discover_antigravity_install(None);
        let official_ico = win32_native::resolve_official_icon_path(
            official_install.as_ref().map(|i| i.install_root.as_path()),
        );
        let icon_spec = official_ico
            .as_ref()
            .map(|p| format!("{},0", p.display()))
            .unwrap_or_else(|| format!("{},0", installed_exe.display()));

        if opts.register_system {
            win32_native::register_antigravity_protocol_handler(
                &installed_exe,
                official_ico.as_deref(),
            )?;
            if let Some(ref uninstall_exe) = setup_copy {
                register_windows_uninstall_entry(
                    &opts.install_dir,
                    uninstall_exe,
                    official_ico.as_deref().unwrap_or(&installed_exe),
                    &opts.version,
                )?;
            }
        }

        if opts.create_shortcuts {
            if let Some(start_menu) = windows_start_menu_programs_dir() {
                let _ = fs::create_dir_all(&start_menu);
                let _ = create_windows_shortcut(
                    &start_menu.join("Ideal Antigravity.lnk"),
                    &installed_exe,
                    &opts.install_dir,
                    &icon_spec,
                    "Ideal Antigravity — Native Rust + WebView2 Host",
                );
            }
            if opts.create_desktop_shortcut {
                if let Some(desktop) = windows_desktop_dir() {
                    let _ = create_windows_shortcut(
                        &desktop.join("Ideal Antigravity.lnk"),
                        &installed_exe,
                        &opts.install_dir,
                        &icon_spec,
                        "Ideal Antigravity — Native Rust + WebView2 Host",
                    );
                }
            }
        }
    }

    Ok(installed_exe)
}

/// Uninstalls Ideal Antigravity from `install_dir` (preserving `%LOCALAPPDATA%\IdealAntigravity`
/// settings/drafts and `~/.gemini`), restoring official `antigravity://` handler if installed.
pub fn uninstall_installation(install_dir: &Path, touch_system: bool) -> Result<(), String> {
    close_running_ideal_antigravity_if_in_dir(install_dir);

    if touch_system {
        if let Some(start_menu) = windows_start_menu_programs_dir() {
            let _ = fs::remove_file(start_menu.join("Ideal Antigravity.lnk"));
        }
        if let Some(desktop) = windows_desktop_dir() {
            let _ = fs::remove_file(desktop.join("Ideal Antigravity.lnk"));
        }
        if let Some(install) = crate::app_paths::discover_antigravity_install(None) {
            let _ =
                win32_native::restore_official_antigravity_protocol_handler(&install.install_root);
        }
        remove_windows_uninstall_entry();
    }

    if install_dir.exists() {
        // Leave IdealAntigravity-Setup.exe behind on best-effort if currently running from it; remove everything else
        if let Ok(rd) = fs::read_dir(install_dir) {
            for entry in rd.flatten() {
                let p = entry.path();
                if p.is_dir() {
                    let _ = fs::remove_dir_all(&p);
                } else {
                    let _ = fs::remove_file(&p);
                }
            }
        }
        let _ = fs::remove_dir(install_dir);
    }
    Ok(())
}

// ============================================================================
// Platform Implementations (Pure Win32 WinHTTP / COM IShellLinkW / Registry)
// ============================================================================

#[cfg(windows)]
mod platform {
    use super::*;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows::core::{Interface, HRESULT, PCWSTR, PWSTR};
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::Networking::WinHttp::{
        WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryHeaders,
        WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetOption,
        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_DISABLE_REDIRECTS, WINHTTP_FLAG_SECURE,
        WINHTTP_OPTION_DISABLE_FEATURE, WINHTTP_QUERY_CONTENT_LENGTH, WINHTTP_QUERY_FLAG_NUMBER,
        WINHTTP_QUERY_LOCATION, WINHTTP_QUERY_STATUS_CODE,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, IPersistFile, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegOpenKeyExW, RegQueryValueExW,
        RegSetValueExW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WRITE,
        REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ, REG_VALUE_TYPE,
    };
    use windows::Win32::System::Threading::{
        OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
    };
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowW, GetWindowThreadProcessId, PostMessageW, WM_CLOSE,
    };

    const WEBVIEW2_CLIENT_GUID: &str = "{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}";

    struct HttpHandle(*mut core::ffi::c_void);
    impl Drop for HttpHandle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let _ = WinHttpCloseHandle(self.0);
                }
            }
        }
    }

    pub fn http_get_bytes(url_str: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        perform_http_get(url_str, |_total, chunk| {
            if out.len() + chunk.len() > max_bytes {
                return Err("HTTP response exceeded allowed size limit".to_string());
            }
            out.extend_from_slice(chunk);
            Ok(())
        })?;
        Ok(out)
    }

    pub fn http_download_to_file_sha256<F>(
        url_str: &str,
        dest_path: &Path,
        mut on_progress: F,
    ) -> Result<String, String>
    where
        F: FnMut(u64, Option<u64>),
    {
        if let Some(parent) = dest_path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("mkdir failed: {e}"))?;
        }
        let tmp = dest_path.with_extension("part");
        let mut file =
            File::create(&tmp).map_err(|e| format!("Cannot create {}: {e}", tmp.display()))?;
        let mut hasher = Sha256::new();
        let mut downloaded = 0u64;

        let res = perform_http_get(url_str, |total, chunk| {
            if chunk.is_empty() {
                on_progress(downloaded, total);
                return Ok(());
            }
            file.write_all(chunk)
                .map_err(|e| format!("Disk write error: {e}"))?;
            hasher.update(chunk);
            downloaded += chunk.len() as u64;
            on_progress(downloaded, total);
            Ok(())
        });
        if let Err(err) = res {
            drop(file);
            let _ = fs::remove_file(&tmp);
            return Err(err);
        }
        file.sync_all()
            .map_err(|e| format!("Disk sync error: {e}"))?;
        drop(file);
        let _ = fs::remove_file(dest_path);
        fs::rename(&tmp, dest_path).map_err(|e| format!("Cannot finalize download: {e}"))?;
        Ok(hex::encode(hasher.finalize()))
    }

    fn perform_http_get<F>(start_url: &str, mut on_data: F) -> Result<(), String>
    where
        F: FnMut(Option<u64>, &[u8]) -> Result<(), String>,
    {
        let mut current = start_url.to_string();
        let ua_w = win32_native::to_wide_null(&format!(
            "IdealAntigravity/{} (+https://github.com)",
            crate::version()
        ));
        let session = HttpHandle(unsafe {
            WinHttpOpen(
                PCWSTR(ua_w.as_ptr()),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            )
        });
        if session.0.is_null() {
            return Err("WinHttpOpen failed".to_string());
        }

        for _hop in 0..MAX_REDIRECTS {
            let parsed = url::Url::parse(&current).map_err(|e| format!("Invalid URL: {e}"))?;
            if !is_allowed_update_url(&parsed) {
                return Err(format!("Blocked non-HTTPS URL `{current}`"));
            }
            let is_https = parsed.scheme().eq_ignore_ascii_case("https");
            let host = parsed.host_str().ok_or("URL missing host")?.to_string();
            let port = parsed
                .port_or_known_default()
                .unwrap_or(if is_https { 443 } else { 80 });
            let path_query = match parsed.query() {
                Some(q) => format!("{}?{q}", parsed.path()),
                None => parsed.path().to_string(),
            };
            let path_query = if path_query.is_empty() {
                "/".to_string()
            } else {
                path_query
            };

            let host_w = win32_native::to_wide_null(&host);
            let conn =
                HttpHandle(unsafe { WinHttpConnect(session.0, PCWSTR(host_w.as_ptr()), port, 0) });
            if conn.0.is_null() {
                return Err(format!("WinHttpConnect failed for {host}"));
            }

            let method_w = win32_native::to_wide_null("GET");
            let path_w = win32_native::to_wide_null(&path_query);
            let flags = if is_https {
                WINHTTP_FLAG_SECURE
            } else {
                Default::default()
            };
            let req = HttpHandle(unsafe {
                WinHttpOpenRequest(
                    conn.0,
                    PCWSTR(method_w.as_ptr()),
                    PCWSTR(path_w.as_ptr()),
                    PCWSTR::null(),
                    PCWSTR::null(),
                    std::ptr::null(),
                    flags,
                )
            });
            if req.0.is_null() {
                return Err("WinHttpOpenRequest failed".to_string());
            }

            // Disable automatic WinHTTP redirects so we inspect and validate every hop ourselves
            unsafe {
                let disable = WINHTTP_DISABLE_REDIRECTS;
                let _ = WinHttpSetOption(
                    Some(req.0),
                    WINHTTP_OPTION_DISABLE_FEATURE,
                    Some(std::slice::from_raw_parts(
                        (&disable as *const u32).cast::<u8>(),
                        std::mem::size_of::<u32>(),
                    )),
                );
            }

            let extra_headers = if host.eq_ignore_ascii_case("api.github.com") {
                "Accept: application/vnd.github+json\r\nX-GitHub-Api-Version: 2022-11-28\r\n"
            } else {
                "Accept: */*\r\n"
            };
            let hdrs_w: Vec<u16> = OsStr::new(extra_headers).encode_wide().collect();

            unsafe {
                WinHttpSendRequest(req.0, Some(&hdrs_w), None, 0, 0, 0)
                    .map_err(|e| format!("Network request failed ({host}): {e}"))?;
                WinHttpReceiveResponse(req.0, std::ptr::null_mut())
                    .map_err(|e| format!("Network response failed ({host}): {e}"))?;
            }

            let mut status: u32 = 0;
            let mut status_len = std::mem::size_of::<u32>() as u32;
            unsafe {
                WinHttpQueryHeaders(
                    req.0,
                    WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                    PCWSTR::null(),
                    Some((&mut status as *mut u32).cast()),
                    &mut status_len,
                    std::ptr::null_mut(),
                )
                .map_err(|e| format!("HTTP status query failed: {e}"))?;
            }

            if matches!(status, 301 | 302 | 303 | 307 | 308) {
                let loc = query_winhttp_string_header(req.0, WINHTTP_QUERY_LOCATION)
                    .ok_or("Redirect missing Location header")?;
                let next_url = parsed
                    .join(&loc)
                    .map_err(|_| "Invalid redirect Location URL".to_string())?;
                current = next_url.to_string();
                continue;
            }

            if !(200..300).contains(&status) {
                return Err(format!("HTTP error {status} from {host}"));
            }

            let mut content_len: u32 = 0;
            let mut len_sz = std::mem::size_of::<u32>() as u32;
            let total_opt = unsafe {
                WinHttpQueryHeaders(
                    req.0,
                    WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER,
                    PCWSTR::null(),
                    Some((&mut content_len as *mut u32).cast()),
                    &mut len_sz,
                    std::ptr::null_mut(),
                )
                .ok()
                .filter(|_| content_len > 0)
                .map(|_| content_len as u64)
            };
            on_data(total_opt, &[])?;

            let mut buf = [0u8; 65536];
            loop {
                let mut read = 0u32;
                unsafe {
                    WinHttpReadData(req.0, buf.as_mut_ptr().cast(), buf.len() as u32, &mut read)
                        .map_err(|e| format!("HTTP read error: {e}"))?;
                }
                if read == 0 {
                    break;
                }
                on_data(total_opt, &buf[..read as usize])?;
            }
            return Ok(());
        }

        Err("Too many HTTP redirects".to_string())
    }

    fn query_winhttp_string_header(req: *mut core::ffi::c_void, query: u32) -> Option<String> {
        let mut bytes_len = 0u32;
        unsafe {
            let _ = WinHttpQueryHeaders(
                req,
                query,
                PCWSTR::null(),
                None,
                &mut bytes_len,
                std::ptr::null_mut(),
            );
            if bytes_len == 0 || bytes_len > 32_768 {
                return None;
            }
            let mut wbuf = vec![0u16; (bytes_len as usize / 2) + 2];
            WinHttpQueryHeaders(
                req,
                query,
                PCWSTR::null(),
                Some(wbuf.as_mut_ptr().cast()),
                &mut bytes_len,
                std::ptr::null_mut(),
            )
            .ok()?;
            let actual_units = (bytes_len as usize / 2).min(wbuf.len());
            let slice = &wbuf[..actual_units];
            let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
            Some(String::from_utf16_lossy(&slice[..end]))
        }
    }

    pub fn wait_for_pid_exit(pid: u32, timeout_ms: u32) {
        unsafe {
            if let Ok(handle) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
                let _ = WaitForSingleObject(handle, timeout_ms);
                let _ = windows::Win32::Foundation::CloseHandle(handle);
            }
        }
    }

    pub fn close_running_ideal_antigravity_if_in_dir(target_dir: &Path) {
        let _ = target_dir;
        let title_w = win32_native::to_wide_null(crate::webview_host::MAIN_WINDOW_TITLE);
        unsafe {
            if let Ok(hwnd) = FindWindowW(PCWSTR::null(), PCWSTR(title_w.as_ptr())) {
                if !hwnd.0.is_null() {
                    let mut pid = 0u32;
                    let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
                    let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
                    if pid != 0 && pid != std::process::id() {
                        wait_for_pid_exit(pid, 4000);
                    }
                }
            }
        }
    }

    pub fn is_webview2_runtime_installed() -> bool {
        let subkeys = [
            format!(r"SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{WEBVIEW2_CLIENT_GUID}"),
            format!(r"SOFTWARE\Microsoft\EdgeUpdate\Clients\{WEBVIEW2_CLIENT_GUID}"),
        ];
        for hive in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER] {
            for sk in &subkeys {
                if let Some(pv) = read_reg_string(hive, sk, "pv") {
                    let t = pv.trim();
                    if !t.is_empty() && t != "0.0.0.0" {
                        return true;
                    }
                }
            }
        }
        false
    }

    fn read_reg_string(root: HKEY, subkey: &str, name: &str) -> Option<String> {
        let sk_w = win32_native::to_wide_null(subkey);
        let val_w = win32_native::to_wide_null(name);
        unsafe {
            let mut key = HKEY::default();
            if RegOpenKeyExW(root, PCWSTR(sk_w.as_ptr()), 0, KEY_READ, &mut key).is_err() {
                return None;
            }
            let mut kind = REG_VALUE_TYPE::default();
            let mut sz = 0u32;
            let ok = RegQueryValueExW(
                key,
                PCWSTR(val_w.as_ptr()),
                None,
                Some(&mut kind),
                None,
                Some(&mut sz),
            )
            .is_ok();
            let out = if ok && (2..=4096).contains(&sz) {
                let mut buf = vec![0u16; (sz as usize / 2) + 1];
                if RegQueryValueExW(
                    key,
                    PCWSTR(val_w.as_ptr()),
                    None,
                    Some(&mut kind),
                    Some(buf.as_mut_ptr().cast()),
                    Some(&mut sz),
                )
                .is_ok()
                {
                    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                    Some(String::from_utf16_lossy(&buf[..end]))
                } else {
                    None
                }
            } else {
                None
            };
            let _ = RegCloseKey(key);
            out
        }
    }

    pub fn ensure_webview2_runtime<F>(temp_dir: &Path, mut on_status: F) -> Result<(), String>
    where
        F: FnMut(&str),
    {
        if is_webview2_runtime_installed() {
            return Ok(());
        }
        on_status("Скачивание Microsoft WebView2 Runtime...");
        let bootstrapper = temp_dir.join("MicrosoftEdgeWebview2Setup.exe");
        http_download_to_file_sha256(WEBVIEW2_BOOTSTRAPPER_URL, &bootstrapper, |_, _| {})?;
        on_status("Установка Microsoft WebView2 Runtime...");
        let status = std::process::Command::new(&bootstrapper)
            .args(["/silent", "/install"])
            .status()
            .map_err(|e| format!("Failed running WebView2 installer: {e}"))?;
        let _ = fs::remove_file(&bootstrapper);
        if !status.success() && !is_webview2_runtime_installed() {
            return Err(format!("WebView2 installer exited with {status}"));
        }
        Ok(())
    }

    pub fn create_windows_shortcut(
        lnk_path: &Path,
        target_exe: &Path,
        working_dir: &Path,
        icon_location: &str,
        description: &str,
    ) -> Result<(), String> {
        let target_w = win32_native::to_wide_null(&target_exe.to_string_lossy());
        let wd_w = win32_native::to_wide_null(&working_dir.to_string_lossy());
        let desc_w = win32_native::to_wide_null(description);
        let lnk_w = win32_native::to_wide_null(&lnk_path.to_string_lossy());

        let (ico_path, ico_idx) = match icon_location.rsplit_once(',') {
            Some((p, i)) => (p.to_string(), i.trim().parse::<i32>().unwrap_or(0)),
            None => (icon_location.to_string(), 0),
        };
        let ico_w = win32_native::to_wide_null(&ico_path);

        unsafe {
            let hr: HRESULT = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let did_init = hr.is_ok();
            let res: Result<(), String> = (|| {
                let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)
                    .map_err(|e| format!("CoCreateInstance ShellLink failed: {e}"))?;
                link.SetPath(PCWSTR(target_w.as_ptr()))
                    .map_err(|e| format!("SetPath failed: {e}"))?;
                link.SetWorkingDirectory(PCWSTR(wd_w.as_ptr()))
                    .map_err(|e| format!("SetWorkingDirectory failed: {e}"))?;
                link.SetDescription(PCWSTR(desc_w.as_ptr()))
                    .map_err(|e| format!("SetDescription failed: {e}"))?;
                if !ico_path.is_empty() {
                    let _ = link.SetIconLocation(PCWSTR(ico_w.as_ptr()), ico_idx);
                }
                let persist: IPersistFile = link
                    .cast()
                    .map_err(|e| format!("Query IPersistFile failed: {e}"))?;
                persist
                    .Save(PCWSTR(lnk_w.as_ptr()), true)
                    .map_err(|e| format!("IPersistFile::Save failed: {e}"))?;
                Ok(())
            })();
            if did_init {
                CoUninitialize();
            }
            res
        }
    }

    pub fn windows_start_menu_programs_dir() -> Option<PathBuf> {
        std::env::var_os("APPDATA").map(PathBuf::from).map(|p| {
            p.join("Microsoft")
                .join("Windows")
                .join("Start Menu")
                .join("Programs")
        })
    }

    pub fn windows_desktop_dir() -> Option<PathBuf> {
        crate::app_paths::user_home_dir().map(|h| h.join("Desktop"))
    }

    pub fn register_windows_uninstall_entry(
        install_dir: &Path,
        setup_exe: &Path,
        display_icon: &Path,
        version: &str,
    ) -> Result<(), String> {
        const KEY_PATH: &str =
            r"Software\Microsoft\Windows\CurrentVersion\Uninstall\IdealAntigravity";
        let uninstall_cmd = format!(
            "\"{}\" --uninstall --install-dir \"{}\"",
            setup_exe.display(),
            install_dir.display()
        );
        let key_w = win32_native::to_wide_null(KEY_PATH);
        unsafe {
            let mut hkey = HKEY::default();
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(key_w.as_ptr()),
                0,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_WRITE,
                None,
                &mut hkey,
                None,
            )
            .ok()
            .map_err(|e| format!("RegCreateKeyExW Uninstall failed: {e}"))?;

            let set_str = |name: &str, val: &str| {
                let n = win32_native::to_wide_null(name);
                let v = win32_native::to_wide_null(val);
                let bytes = std::slice::from_raw_parts(
                    v.as_ptr() as *const u8,
                    v.len() * std::mem::size_of::<u16>(),
                );
                let _ = RegSetValueExW(hkey, PCWSTR(n.as_ptr()), 0, REG_SZ, Some(bytes));
            };
            set_str("DisplayName", "Ideal Antigravity");
            set_str("Publisher", "Ideal Antigravity (MIT)");
            set_str("DisplayVersion", version);
            set_str("InstallLocation", &install_dir.to_string_lossy());
            set_str("DisplayIcon", &display_icon.to_string_lossy());
            set_str("UninstallString", &uninstall_cmd);
            set_str("QuietUninstallString", &format!("{uninstall_cmd} --silent"));
            let one: u32 = 1;
            let nr = win32_native::to_wide_null("NoRepair");
            let nm = win32_native::to_wide_null("NoModify");
            let dw_bytes = std::slice::from_raw_parts(
                (&one as *const u32).cast::<u8>(),
                std::mem::size_of::<u32>(),
            );
            let _ = RegSetValueExW(hkey, PCWSTR(nr.as_ptr()), 0, REG_DWORD, Some(dw_bytes));
            let _ = RegSetValueExW(hkey, PCWSTR(nm.as_ptr()), 0, REG_DWORD, Some(dw_bytes));
            let _ = RegCloseKey(hkey);
        }
        let _ = PWSTR::null();
        Ok(())
    }

    pub fn remove_windows_uninstall_entry() {
        let key_w = win32_native::to_wide_null(
            r"Software\Microsoft\Windows\CurrentVersion\Uninstall\IdealAntigravity",
        );
        unsafe {
            let _ = RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(key_w.as_ptr()));
        }
    }
}

#[cfg(not(windows))]
mod platform {
    use super::*;
    pub fn http_get_bytes(_url_str: &str, _max_bytes: usize) -> Result<Vec<u8>, String> {
        Err("WinHTTP is only available on Windows".to_string())
    }
    pub fn http_download_to_file_sha256<F>(
        _url_str: &str,
        _dest_path: &Path,
        _on_progress: F,
    ) -> Result<String, String>
    where
        F: FnMut(u64, Option<u64>),
    {
        Err("WinHTTP is only available on Windows".to_string())
    }
    pub fn wait_for_pid_exit(_pid: u32, _timeout_ms: u32) {}
    pub fn close_running_ideal_antigravity_if_in_dir(_target_dir: &Path) {}
    pub fn is_webview2_runtime_installed() -> bool {
        true
    }
    pub fn ensure_webview2_runtime<F>(_temp_dir: &Path, _on_status: F) -> Result<(), String>
    where
        F: FnMut(&str),
    {
        Ok(())
    }
    pub fn create_windows_shortcut(
        _lnk_path: &Path,
        _target_exe: &Path,
        _working_dir: &Path,
        _icon_location: &str,
        _description: &str,
    ) -> Result<(), String> {
        Ok(())
    }
    pub fn windows_start_menu_programs_dir() -> Option<PathBuf> {
        None
    }
    pub fn windows_desktop_dir() -> Option<PathBuf> {
        None
    }
    pub fn register_windows_uninstall_entry(
        _install_dir: &Path,
        _setup_exe: &Path,
        _display_icon: &Path,
        _version: &str,
    ) -> Result<(), String> {
        Ok(())
    }
    pub fn remove_windows_uninstall_entry() {}
}

pub use platform::*;
