use crate::wcv_browser::StoredCookie;
use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChromeProfileInfo {
    pub id: String,
    pub name: String,
    pub path: String,
    pub has_cookies_db: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChromeCookieSiteSummary {
    pub site: String,
    pub cookie_count: usize,
}

/// Returns the standard Windows Google Chrome `User Data` directory if present.
pub fn default_chrome_user_data_dir() -> Option<PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from)?;
    let chrome = local.join("Google").join("Chrome").join("User Data");
    chrome.is_dir().then_some(chrome)
}

/// Lists available Chrome profiles from `Local State` + filesystem directories.
pub fn list_chrome_profiles(user_data_dir: Option<&Path>) -> Vec<ChromeProfileInfo> {
    let owned;
    let root = match user_data_dir {
        Some(p) => p,
        None => {
            let Some(p) = default_chrome_user_data_dir() else {
                return Vec::new();
            };
            owned = p;
            &owned
        }
    };

    let mut names_map: HashMap<String, String> = HashMap::new();
    if let Ok(raw) = fs::read_to_string(root.join("Local State")) {
        if let Ok(val) = serde_json::from_str::<Value>(&raw) {
            if let Some(cache) = val
                .pointer("/profile/info_cache")
                .and_then(|v| v.as_object())
            {
                for (dir_name, info) in cache {
                    let display = info
                        .get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or(dir_name)
                        .to_string();
                    names_map.insert(dir_name.clone(), display);
                }
            }
        }
    }

    let mut profiles = Vec::new();
    let Ok(rd) = fs::read_dir(root) else {
        return profiles;
    };

    for entry in rd.flatten() {
        let p = entry.path();
        if !p.is_dir() {
            continue;
        }
        let id = entry.file_name().to_string_lossy().to_string();
        if id != "Default" && !id.starts_with("Profile ") {
            continue;
        }
        let db = locate_profile_cookies_db(&p);
        let name = names_map.get(&id).cloned().unwrap_or_else(|| id.clone());
        profiles.push(ChromeProfileInfo {
            id,
            name,
            path: p.display().to_string(),
            has_cookies_db: db.is_some(),
        });
    }

    profiles.sort_by(|a, b| a.id.cmp(&b.id));
    profiles
}

pub fn locate_profile_cookies_db(profile_dir: &Path) -> Option<PathBuf> {
    let modern = profile_dir.join("Network").join("Cookies");
    if modern.is_file() {
        return Some(modern);
    }
    let legacy = profile_dir.join("Cookies");
    if legacy.is_file() {
        return Some(legacy);
    }
    None
}

/// Validates that a Chrome profile directory name cannot escape `User Data` via path traversal,
/// drive-letter replacement, reserved Windows device names, or path separators.
pub fn is_valid_chrome_profile_id(profile_id: &str) -> bool {
    if profile_id.is_empty() || profile_id.len() > 64 {
        return false;
    }
    if profile_id != profile_id.trim() || profile_id.ends_with('.') {
        return false;
    }
    if profile_id == "."
        || profile_id == ".."
        || profile_id.contains("..")
        || profile_id.chars().any(|c| {
            c.is_control() || matches!(c, '/' | '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*')
        })
    {
        return false;
    }
    // Block Windows reserved DOS device names (e.g. CON, NUL, AUX, PRN, COM1..9, LPT1..9)
    let stem_upper = profile_id
        .split('.')
        .next()
        .unwrap_or("")
        .to_ascii_uppercase();
    if matches!(
        stem_upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    ) {
        return false;
    }
    let mut comps = Path::new(profile_id).components();
    matches!(
        (comps.next(), comps.next()),
        (Some(std::path::Component::Normal(_)), None)
    )
}

fn resolve_safe_profile_dir(root: &Path, profile_id: &str) -> Result<PathBuf, String> {
    if !is_valid_chrome_profile_id(profile_id) {
        return Err(format!("Invalid Chrome profile identifier `{profile_id}`"));
    }
    let candidate = root.join(profile_id);
    // If both exist on disk, verify canonical containment to prevent junction/symlink escapes
    if let (Ok(canon_root), Ok(canon_cand)) = (root.canonicalize(), candidate.canonicalize()) {
        if !canon_cand.starts_with(&canon_root) {
            return Err(format!(
                "Chrome profile `{profile_id}` escapes User Data directory"
            ));
        }
    }
    Ok(candidate)
}

/// Reads sibling `<db>-wal` bytes if present. Distinguishes "no/empty WAL" (`Ok(None)`)
/// from "WAL exists on disk but is locked/unreadable" (`Err(...)`) so callers never silently
/// serve stale un-checkpointed cookie pages.
fn read_sibling_wal_bytes(db_path: &Path) -> Result<Option<Vec<u8>>, String> {
    let mut wal_os = db_path.as_os_str().to_os_string();
    wal_os.push("-wal");
    let wal_path = PathBuf::from(wal_os);
    if !wal_path.is_file() {
        return Ok(None);
    }
    let bytes = fs::read(&wal_path)
        .map_err(|e| format!("Cannot read sibling WAL file `{}`: {e}", wal_path.display()))?;
    if bytes.is_empty() {
        Ok(None)
    } else {
        Ok(Some(bytes))
    }
}

/// Lists cookie domains and counts for a given Chrome profile ID (read-only, WAL-aware).
pub fn list_chrome_cookie_sites(profile_id: &str, user_data_dir: Option<&Path>) -> Value {
    let owned;
    let root = match user_data_dir {
        Some(p) => p,
        None => {
            let Some(p) = default_chrome_user_data_dir() else {
                return json!({"status": "ok", "sites": []});
            };
            owned = p;
            &owned
        }
    };

    let Ok(profile_dir) = resolve_safe_profile_dir(root, profile_id) else {
        return json!({"status": "invalid_profile", "sites": []});
    };

    let Some(db_path) = locate_profile_cookies_db(&profile_dir) else {
        return json!({"status": "ok", "sites": []});
    };

    // Chrome may hold an exclusive lock on Network\Cookies or Cookies-wal under App-Bound Encryption
    let bytes = match fs::read(&db_path) {
        Ok(b) => b,
        Err(_) => {
            return json!({"status": "remote_debugging_required", "sites": []});
        }
    };
    let wal_bytes = if is_sqlite_wal_mode(&bytes) {
        match read_sibling_wal_bytes(&db_path) {
            Ok(w) => w,
            Err(_) => return json!({"status": "remote_debugging_required", "sites": []}),
        }
    } else {
        None
    };

    let rows = match read_sqlite_cookies_table_with_wal(&bytes, wal_bytes.as_deref()) {
        Ok(r) => r,
        Err(_) => return json!({"status": "ok", "sites": []}),
    };

    let mut counts: HashMap<String, usize> = HashMap::new();
    for row in rows {
        let domain = row.host_key.trim_start_matches('.').to_ascii_lowercase();
        if !domain.is_empty() {
            *counts.entry(domain).or_insert(0) += 1;
        }
    }

    let mut sites: Vec<ChromeCookieSiteSummary> = counts
        .into_iter()
        .map(|(site, cookie_count)| ChromeCookieSiteSummary { site, cookie_count })
        .collect();
    sites.sort_by(|a, b| {
        b.cookie_count
            .cmp(&a.cookie_count)
            .then(a.site.cmp(&b.site))
    });

    json!({
        "status": "ok",
        "sites": sites,
    })
}

/// Imports decrypted cookies for `target_site` from a Chrome profile using Windows DPAPI + AES-256-GCM.
pub fn extract_chrome_cookies_for_site(
    profile_id: &str,
    target_site: &str,
    user_data_dir: Option<&Path>,
) -> Result<Vec<StoredCookie>, String> {
    let owned;
    let root = match user_data_dir {
        Some(p) => p,
        None => {
            owned = default_chrome_user_data_dir()
                .ok_or_else(|| "Chrome User Data directory not found".to_string())?;
            &owned
        }
    };

    let profile_dir = resolve_safe_profile_dir(root, profile_id)?;
    let db_path = locate_profile_cookies_db(&profile_dir)
        .ok_or_else(|| format!("Cookies DB not found for profile `{profile_id}`"))?;
    let db_bytes = fs::read(&db_path)
        .map_err(|e| format!("Cannot read Chrome Cookies DB (browser may lock file): {e}"))?;
    let wal_bytes = if is_sqlite_wal_mode(&db_bytes) {
        read_sibling_wal_bytes(&db_path)?
    } else {
        None
    };

    let master_key = load_chrome_master_key(&root.join("Local State")).ok();
    let rows = read_sqlite_cookies_table_with_wal(&db_bytes, wal_bytes.as_deref())?;

    let norm_target = target_site.trim_start_matches('.').to_ascii_lowercase();
    let mut imported = Vec::new();

    for row in rows {
        let norm_host = row.host_key.trim_start_matches('.').to_ascii_lowercase();
        let matches = norm_host == norm_target
            || norm_host.ends_with(&format!(".{norm_target}"))
            || norm_target.ends_with(&format!(".{norm_host}"));
        if !matches {
            continue;
        }

        let value = if !row.plain_value.is_empty() {
            row.plain_value
        } else if !row.encrypted_value.is_empty() {
            match decrypt_chrome_cookie_value(&row.encrypted_value, master_key.as_deref()) {
                Ok(v) => v,
                Err(_) => continue,
            }
        } else {
            String::new()
        };

        imported.push(StoredCookie {
            domain: row.host_key,
            name: row.name,
            value,
            path: if row.path.is_empty() {
                "/".to_string()
            } else {
                row.path
            },
            secure: row.is_secure,
            http_only: row.is_httponly,
            expires_utc: (row.expires_utc > 0).then_some(row.expires_utc),
        });
    }

    Ok(imported)
}

/// Reads and DPAPI-unprotects Chrome's `os_crypt.encrypted_key` from `Local State`.
pub fn load_chrome_master_key(local_state_path: &Path) -> Result<Vec<u8>, String> {
    let raw = fs::read_to_string(local_state_path)
        .map_err(|e| format!("Cannot read Chrome Local State: {e}"))?;
    let val: Value =
        serde_json::from_str(&raw).map_err(|e| format!("Invalid Chrome Local State JSON: {e}"))?;
    let b64 = val
        .pointer("/os_crypt/encrypted_key")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "Missing os_crypt.encrypted_key in Local State".to_string())?;
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(b64)
        .map_err(|e| format!("Invalid base64 encrypted_key: {e}"))?;
    let dpapi_blob = decoded
        .strip_prefix(b"DPAPI")
        .ok_or_else(|| "encrypted_key does not start with DPAPI prefix".to_string())?;
    dpapi_unprotect(dpapi_blob)
}

/// Decrypts a Chrome cookie payload (`v10`/`v11` AES-256-GCM or legacy Windows DPAPI).
pub fn decrypt_chrome_cookie_value(
    encrypted: &[u8],
    aes_key: Option<&[u8]>,
) -> Result<String, String> {
    if encrypted.len() > 15 && (&encrypted[0..3] == b"v10" || &encrypted[0..3] == b"v11") {
        let key = aes_key.ok_or_else(|| "Missing Chrome AES-256-GCM master key".to_string())?;
        if key.len() != 32 {
            return Err("Invalid AES-256 key length".to_string());
        }
        let cipher =
            Aes256Gcm::new_from_slice(key).map_err(|e| format!("AES-GCM key init failed: {e}"))?;
        let nonce = Nonce::from_slice(&encrypted[3..15]);
        let plaintext = cipher
            .decrypt(nonce, &encrypted[15..])
            .map_err(|_| "AES-GCM cookie decryption failed".to_string())?;
        // Chromium v130+ prepends a 32-byte SHA-256 domain hash before the cookie value in some DB versions
        let slice = if plaintext.len() > 32
            && !plaintext[..32]
                .iter()
                .all(|b| b.is_ascii_graphic() || *b == b' ')
            && std::str::from_utf8(&plaintext[32..]).is_ok()
        {
            &plaintext[32..]
        } else {
            &plaintext[..]
        };
        return String::from_utf8(slice.to_vec())
            .map_err(|_| "Decrypted cookie value is not valid UTF-8".to_string());
    }

    // Legacy DPAPI fallback
    let plain = dpapi_unprotect(encrypted)?;
    String::from_utf8(plain).map_err(|_| "DPAPI decrypted cookie is not UTF-8".to_string())
}

#[cfg(windows)]
pub fn dpapi_unprotect(blob: &[u8]) -> Result<Vec<u8>, String> {
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Cryptography::{CryptUnprotectData, CRYPT_INTEGER_BLOB};

    if blob.is_empty() {
        return Ok(Vec::new());
    }
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: blob.len() as u32,
        pbData: blob.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB::default();
    let res = unsafe { CryptUnprotectData(&in_blob, None, None, None, None, 0, &mut out_blob) };
    if res.is_err() {
        return Err("Windows DPAPI CryptUnprotectData failed".to_string());
    }
    let out = unsafe {
        let slice = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize);
        let vec = slice.to_vec();
        let _ = LocalFree(HLOCAL(out_blob.pbData as *mut core::ffi::c_void));
        vec
    };
    Ok(out)
}

#[cfg(not(windows))]
pub fn dpapi_unprotect(_blob: &[u8]) -> Result<Vec<u8>, String> {
    Err("DPAPI is only available on Windows".to_string())
}

// ---------------------------------------------------------------------------
// Pure-Rust SQLite3 B-tree Reader (zero C/libsqlite3-sys dependency!)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct RawChromeCookieRow {
    pub host_key: String,
    pub name: String,
    pub plain_value: String,
    pub encrypted_value: Vec<u8>,
    pub path: String,
    pub is_secure: bool,
    pub is_httponly: bool,
    pub expires_utc: i64,
}

#[derive(Debug, Clone)]
enum SqliteValue {
    Null,
    Int(i64),
    Float,
    Blob(Vec<u8>),
    Text(String),
}

impl SqliteValue {
    fn as_str(&self) -> Option<&str> {
        match self {
            SqliteValue::Text(s) => Some(s.as_str()),
            _ => None,
        }
    }
    fn as_i64(&self) -> Option<i64> {
        match self {
            SqliteValue::Int(i) => Some(*i),
            _ => None,
        }
    }
    fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            SqliteValue::Blob(b) => Some(b.as_slice()),
            SqliteValue::Text(s) => Some(s.as_bytes()),
            _ => None,
        }
    }
}

/// Returns `true` if the SQLite3 database header indicates WAL journal mode (`write/read version == 2`).
pub fn is_sqlite_wal_mode(db: &[u8]) -> bool {
    db.len() >= 100 && &db[0..16] == b"SQLite format 3\0" && (db[18] == 2 || db[19] == 2)
}

/// Pure-Rust SQLite3 WAL cumulative checksum (exact SQLite3 file-format specification).
pub fn sqlite_wal_checksum(data: &[u8], big_endian: bool, mut s0: u32, mut s1: u32) -> (u32, u32) {
    for chunk in data.as_chunks::<8>().0 {
        let x0 = if big_endian {
            u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]])
        } else {
            u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]])
        };
        let x1 = if big_endian {
            u32::from_be_bytes([chunk[4], chunk[5], chunk[6], chunk[7]])
        } else {
            u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]])
        };
        s0 = s0.wrapping_add(x0).wrapping_add(s1);
        s1 = s1.wrapping_add(x1).wrapping_add(s0);
    }
    (s0, s1)
}

/// Applies committed frames from a SQLite3 `-wal` journal onto a copy of the main database buffer.
/// Stops cleanly at the first frame with mismatched salts or checksum (per SQLite WAL recovery rules)
/// and ignores any trailing uncommitted transaction frames.
pub fn apply_sqlite_wal(db: &[u8], wal: &[u8]) -> Result<Vec<u8>, String> {
    if db.len() < 100 || &db[0..16] != b"SQLite format 3\0" {
        return Err("Not a valid SQLite3 database header".to_string());
    }
    let raw_page_size = u16::from_be_bytes([db[16], db[17]]) as usize;
    let db_page_size = if raw_page_size == 1 {
        65536
    } else {
        raw_page_size
    };
    if db_page_size < 512 || !db_page_size.is_power_of_two() {
        return Err(format!("Unsupported SQLite page size: {db_page_size}"));
    }

    // Per SQLite3 specification, a `-wal` file only applies when the main DB is in WAL mode
    if !is_sqlite_wal_mode(db) {
        return Ok(db.to_vec());
    }

    // WAL header is 32 bytes; if smaller, no valid WAL frames exist
    if wal.len() < 32 {
        return Ok(db.to_vec());
    }

    let magic = u32::from_be_bytes([wal[0], wal[1], wal[2], wal[3]]);
    let big_endian = match magic {
        0x377F_0682 => false,
        0x377F_0683 => true,
        _ => return Ok(db.to_vec()),
    };

    let format_ver = u32::from_be_bytes([wal[4], wal[5], wal[6], wal[7]]);
    let wal_page_size = u32::from_be_bytes([wal[8], wal[9], wal[10], wal[11]]) as usize;
    if format_ver != 3_007_000 || wal_page_size != db_page_size {
        return Ok(db.to_vec());
    }

    let hdr_salt1 = u32::from_be_bytes([wal[16], wal[17], wal[18], wal[19]]);
    let hdr_salt2 = u32::from_be_bytes([wal[20], wal[21], wal[22], wal[23]]);
    let expected_c0 = u32::from_be_bytes([wal[24], wal[25], wal[26], wal[27]]);
    let expected_c1 = u32::from_be_bytes([wal[28], wal[29], wal[30], wal[31]]);
    let (mut s0, mut s1) = sqlite_wal_checksum(&wal[0..24], big_endian, 0, 0);
    if s0 != expected_c0 || s1 != expected_c1 {
        return Ok(db.to_vec());
    }

    let frame_size = 24 + db_page_size;
    let mut merged = db.to_vec();
    let mut pending_tx: Vec<(u32, &[u8])> = Vec::new();
    let mut offset = 32usize;
    const MAX_MERGED_DB_BYTES: usize = 256 * 1024 * 1024;

    while offset + frame_size <= wal.len() {
        let fhdr = &wal[offset..offset + 24];
        let fdata = &wal[offset + 24..offset + frame_size];
        offset += frame_size;

        let page_num = u32::from_be_bytes([fhdr[0], fhdr[1], fhdr[2], fhdr[3]]);
        let db_size_after_commit = u32::from_be_bytes([fhdr[4], fhdr[5], fhdr[6], fhdr[7]]);
        let f_salt1 = u32::from_be_bytes([fhdr[8], fhdr[9], fhdr[10], fhdr[11]]);
        let f_salt2 = u32::from_be_bytes([fhdr[12], fhdr[13], fhdr[14], fhdr[15]]);
        let f_c0 = u32::from_be_bytes([fhdr[16], fhdr[17], fhdr[18], fhdr[19]]);
        let f_c1 = u32::from_be_bytes([fhdr[20], fhdr[21], fhdr[22], fhdr[23]]);

        // Salt mismatch or zero page number marks the end of active WAL frames
        if page_num == 0 || f_salt1 != hdr_salt1 || f_salt2 != hdr_salt2 {
            break;
        }

        let (next_s0, next_s1) = sqlite_wal_checksum(&fhdr[0..8], big_endian, s0, s1);
        let (next_s0, next_s1) = sqlite_wal_checksum(fdata, big_endian, next_s0, next_s1);
        if next_s0 != f_c0 || next_s1 != f_c1 {
            break;
        }
        s0 = next_s0;
        s1 = next_s1;

        pending_tx.push((page_num, fdata));

        // Commit frame (`db_size_after_commit > 0`): materialize buffered transaction pages
        if db_size_after_commit > 0 {
            let new_db_bytes = (db_size_after_commit as usize).saturating_mul(db_page_size);
            if new_db_bytes > MAX_MERGED_DB_BYTES {
                break;
            }
            if merged.len() < new_db_bytes {
                merged.resize(new_db_bytes, 0);
            }
            for (pg, slice) in pending_tx.drain(..) {
                let start = (pg as usize - 1).saturating_mul(db_page_size);
                let end = start.saturating_add(db_page_size);
                if end <= merged.len() {
                    merged[start..end].copy_from_slice(slice);
                }
            }
            if merged.len() > new_db_bytes {
                merged.truncate(new_db_bytes);
            }
        }
    }

    Ok(merged)
}

/// Reads the `cookies` table directly from a SQLite3 database file byte buffer without C bindings.
pub fn read_sqlite_cookies_table(db: &[u8]) -> Result<Vec<RawChromeCookieRow>, String> {
    read_sqlite_cookies_table_with_wal(db, None)
}

/// Reads the `cookies` table from a SQLite3 database buffer, overlaying any committed WAL frames
/// from a sibling `-wal` journal when present.
pub fn read_sqlite_cookies_table_with_wal(
    db: &[u8],
    wal: Option<&[u8]>,
) -> Result<Vec<RawChromeCookieRow>, String> {
    let owned_merged;
    let effective_db = if let Some(wal_bytes) = wal {
        if !wal_bytes.is_empty() {
            owned_merged = apply_sqlite_wal(db, wal_bytes)?;
            owned_merged.as_slice()
        } else {
            db
        }
    } else {
        db
    };
    read_sqlite_cookies_table_raw(effective_db)
}

fn read_sqlite_cookies_table_raw(db: &[u8]) -> Result<Vec<RawChromeCookieRow>, String> {
    if db.len() < 100 || &db[0..16] != b"SQLite format 3\0" {
        return Err("Not a valid SQLite3 database header".to_string());
    }
    let raw_page_size = u16::from_be_bytes([db[16], db[17]]) as usize;
    let page_size = if raw_page_size == 1 {
        65536
    } else {
        raw_page_size
    };
    if page_size < 512 || !page_size.is_power_of_two() || db.len() < page_size {
        return Err(format!("Unsupported SQLite page size: {page_size}"));
    }
    let reserved_bytes = db[20] as usize;
    let usable_size = page_size.saturating_sub(reserved_bytes);
    if usable_size < 480 {
        return Err(format!("Invalid SQLite usable page size: {usable_size}"));
    }

    // 1. Read sqlite_master (root page 1) to locate `cookies` root page and SQL column schema
    let master_rows = read_table_btree(db, page_size, usable_size, 1, 0)?;
    let mut cookies_root: Option<u32> = None;
    let mut cookies_sql = String::new();
    for row in master_rows {
        let obj_type = row.first().and_then(SqliteValue::as_str).unwrap_or("");
        let tbl_name = row.get(2).and_then(SqliteValue::as_str).unwrap_or("");
        if obj_type == "table" && tbl_name.eq_ignore_ascii_case("cookies") {
            cookies_root = row.get(3).and_then(SqliteValue::as_i64).map(|n| n as u32);
            cookies_sql = row
                .get(4)
                .and_then(SqliteValue::as_str)
                .unwrap_or("")
                .to_string();
            break;
        }
    }

    let root_page = cookies_root.ok_or_else(|| "SQLite DB has no `cookies` table".to_string())?;
    let col_map = parse_create_table_columns(&cookies_sql);
    let idx_host = col_map.get("host_key").copied().unwrap_or(1);
    let idx_name = col_map.get("name").copied().unwrap_or(3);
    let idx_value = col_map.get("value").copied().unwrap_or(4);
    let idx_enc = col_map.get("encrypted_value").copied().unwrap_or(5);
    let idx_path = col_map.get("path").copied().unwrap_or(6);
    let idx_exp = col_map.get("expires_utc").copied().unwrap_or(7);
    let idx_sec = col_map.get("is_secure").copied().unwrap_or(8);
    let idx_http = col_map.get("is_httponly").copied().unwrap_or(9);

    let data_rows = read_table_btree(db, page_size, usable_size, root_page, 0)?;
    let mut out = Vec::with_capacity(data_rows.len());
    for row in data_rows {
        let host_key = row
            .get(idx_host)
            .and_then(SqliteValue::as_str)
            .unwrap_or("")
            .to_string();
        let name = row
            .get(idx_name)
            .and_then(SqliteValue::as_str)
            .unwrap_or("")
            .to_string();
        if host_key.is_empty() || name.is_empty() {
            continue;
        }
        let plain_value = row
            .get(idx_value)
            .and_then(SqliteValue::as_str)
            .unwrap_or("")
            .to_string();
        let encrypted_value = row
            .get(idx_enc)
            .and_then(SqliteValue::as_bytes)
            .unwrap_or(&[])
            .to_vec();
        let path = row
            .get(idx_path)
            .and_then(SqliteValue::as_str)
            .unwrap_or("/")
            .to_string();
        let expires_utc = row.get(idx_exp).and_then(SqliteValue::as_i64).unwrap_or(0);
        let is_secure = row.get(idx_sec).and_then(SqliteValue::as_i64).unwrap_or(0) != 0;
        let is_httponly = row.get(idx_http).and_then(SqliteValue::as_i64).unwrap_or(0) != 0;

        out.push(RawChromeCookieRow {
            host_key,
            name,
            plain_value,
            encrypted_value,
            path,
            is_secure,
            is_httponly,
            expires_utc,
        });
    }
    Ok(out)
}

fn parse_create_table_columns(sql: &str) -> HashMap<String, usize> {
    let mut map = HashMap::new();
    let Some(open) = sql.find('(') else {
        return map;
    };
    let Some(close) = sql.rfind(')') else {
        return map;
    };
    if close <= open {
        return map;
    }
    let inner = &sql[open + 1..close];
    let mut col_idx = 0usize;
    let mut depth = 0i32;
    let mut start = 0usize;
    let mut in_single = false;
    let mut in_double = false;
    let mut in_line_comment = false;

    let mut push_col = |segment: &str| {
        // Strip leading `-- ...` SQL comments cleanly
        let cleaned_lines: Vec<&str> = segment
            .lines()
            .map(|l| l.split("--").next().unwrap_or("").trim())
            .filter(|l| !l.is_empty())
            .collect();
        let cleaned = cleaned_lines.join(" ");
        let trimmed = cleaned.trim();
        let upper = trimmed.to_ascii_uppercase();
        if trimmed.is_empty()
            || upper.starts_with("PRIMARY KEY")
            || upper.starts_with("UNIQUE")
            || upper.starts_with("FOREIGN KEY")
            || upper.starts_with("CONSTRAINT")
            || upper.starts_with("CHECK")
        {
            return;
        }
        let first_tok = trimmed
            .split_whitespace()
            .next()
            .unwrap_or("")
            .trim_matches(|c| matches!(c, '"' | '`' | '[' | ']'))
            .to_ascii_lowercase();
        if !first_tok.is_empty() {
            map.insert(first_tok, col_idx);
            col_idx += 1;
        }
    };

    let mut chars = inner.char_indices().peekable();
    while let Some((i, ch)) = chars.next() {
        if in_line_comment {
            if ch == '\n' {
                in_line_comment = false;
            }
            continue;
        }
        if in_single {
            if ch == '\'' {
                if chars.peek().map(|&(_, n)| n) == Some('\'') {
                    chars.next();
                } else {
                    in_single = false;
                }
            }
            continue;
        }
        if in_double {
            if ch == '"' {
                if chars.peek().map(|&(_, n)| n) == Some('"') {
                    chars.next();
                } else {
                    in_double = false;
                }
            }
            continue;
        }
        match ch {
            '-' if chars.peek().map(|&(_, n)| n) == Some('-') => {
                chars.next();
                in_line_comment = true;
            }
            '\'' => in_single = true,
            '"' => in_double = true,
            '(' => depth += 1,
            ')' => depth -= 1,
            ',' if depth == 0 => {
                push_col(&inner[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    push_col(&inner[start..]);
    map
}

fn read_table_btree(
    db: &[u8],
    page_size: usize,
    usable_size: usize,
    page_num: u32,
    depth: u8,
) -> Result<Vec<Vec<SqliteValue>>, String> {
    if page_num == 0 || depth > 24 {
        return Ok(Vec::new());
    }
    let page_offset = (page_num as usize - 1).saturating_mul(page_size);
    if page_offset + page_size > db.len() {
        return Ok(Vec::new());
    }
    let page = &db[page_offset..page_offset + usable_size];
    let hdr_off = if page_num == 1 { 100 } else { 0 };
    if hdr_off + 8 > page.len() {
        return Ok(Vec::new());
    }

    let page_type = page[hdr_off];
    let cell_count = u16::from_be_bytes([page[hdr_off + 3], page[hdr_off + 4]]) as usize;

    match page_type {
        0x0D => {
            // Table B-tree leaf page
            let ptr_array_start = hdr_off + 8;
            let mut rows = Vec::with_capacity(cell_count);
            for c in 0..cell_count {
                let p_off = ptr_array_start + c * 2;
                if p_off + 2 > page.len() {
                    break;
                }
                let cell_off = u16::from_be_bytes([page[p_off], page[p_off + 1]]) as usize;
                if cell_off >= page.len() {
                    continue;
                }
                if let Some(record) =
                    parse_table_leaf_cell(db, page_size, usable_size, page, cell_off)
                {
                    rows.push(record);
                }
            }
            Ok(rows)
        }
        0x05 => {
            // Table B-tree interior page
            if hdr_off + 12 > page.len() {
                return Ok(Vec::new());
            }
            let right_child = u32::from_be_bytes([
                page[hdr_off + 8],
                page[hdr_off + 9],
                page[hdr_off + 10],
                page[hdr_off + 11],
            ]);
            let ptr_array_start = hdr_off + 12;
            let mut rows = Vec::new();
            for c in 0..cell_count {
                let p_off = ptr_array_start + c * 2;
                if p_off + 2 > page.len() {
                    break;
                }
                let cell_off = u16::from_be_bytes([page[p_off], page[p_off + 1]]) as usize;
                if cell_off + 4 > page.len() {
                    continue;
                }
                let left_child = u32::from_be_bytes([
                    page[cell_off],
                    page[cell_off + 1],
                    page[cell_off + 2],
                    page[cell_off + 3],
                ]);
                rows.extend(read_table_btree(
                    db,
                    page_size,
                    usable_size,
                    left_child,
                    depth + 1,
                )?);
            }
            rows.extend(read_table_btree(
                db,
                page_size,
                usable_size,
                right_child,
                depth + 1,
            )?);
            Ok(rows)
        }
        _ => Ok(Vec::new()),
    }
}

fn parse_table_leaf_cell(
    db: &[u8],
    page_size: usize,
    usable_size: usize,
    page: &[u8],
    cell_off: usize,
) -> Option<Vec<SqliteValue>> {
    let (payload_len_u64, n1) = read_varint(&page[cell_off..])?;
    let payload_len = payload_len_u64 as usize;
    let (_, n2) = read_varint(&page[cell_off + n1..])?;
    let payload_start = cell_off + n1 + n2;
    if payload_start > page.len() {
        return None;
    }

    let max_local = usable_size.saturating_sub(35);
    let payload = if payload_len <= max_local && payload_start + payload_len <= page.len() {
        page[payload_start..payload_start + payload_len].to_vec()
    } else {
        // Reassemble overflow pages using SQLite3 usable page size `U = page_size - reserved_bytes`
        let min_local = ((usable_size - 12) * 32 / 255).saturating_sub(23);
        let k = min_local + ((payload_len.saturating_sub(min_local)) % (usable_size - 4));
        let local_len = if k <= max_local { k } else { min_local };
        if payload_start + local_len + 4 > page.len() {
            return None;
        }
        let mut buf = Vec::with_capacity(payload_len);
        buf.extend_from_slice(&page[payload_start..payload_start + local_len]);
        let mut next_overflow = u32::from_be_bytes([
            page[payload_start + local_len],
            page[payload_start + local_len + 1],
            page[payload_start + local_len + 2],
            page[payload_start + local_len + 3],
        ]);
        let mut guard_pages = 0usize;
        while next_overflow != 0 && buf.len() < payload_len && guard_pages < 64 {
            guard_pages += 1;
            let ov_off = (next_overflow as usize - 1).saturating_mul(page_size);
            if ov_off + usable_size > db.len() {
                break;
            }
            let ov_page = &db[ov_off..ov_off + usable_size];
            next_overflow = u32::from_be_bytes([ov_page[0], ov_page[1], ov_page[2], ov_page[3]]);
            let take = (payload_len - buf.len()).min(usable_size - 4);
            buf.extend_from_slice(&ov_page[4..4 + take]);
        }
        buf
    };

    parse_sqlite_record(&payload)
}

fn parse_sqlite_record(payload: &[u8]) -> Option<Vec<SqliteValue>> {
    let (hdr_len_u64, first_n) = read_varint(payload)?;
    let hdr_len = hdr_len_u64 as usize;
    if hdr_len > payload.len() || hdr_len < first_n {
        return None;
    }

    let mut serial_types = Vec::new();
    let mut pos = first_n;
    while pos < hdr_len {
        let (st, n) = read_varint(&payload[pos..hdr_len])?;
        serial_types.push(st);
        pos += n;
    }

    let mut values = Vec::with_capacity(serial_types.len());
    let mut data_pos = hdr_len;
    for st in serial_types {
        let val = match st {
            0 => SqliteValue::Null,
            1 => {
                let b = *payload.get(data_pos)?;
                data_pos += 1;
                SqliteValue::Int(b as i8 as i64)
            }
            2 => {
                let s = payload.get(data_pos..data_pos + 2)?;
                data_pos += 2;
                SqliteValue::Int(i16::from_be_bytes([s[0], s[1]]) as i64)
            }
            3 => {
                let s = payload.get(data_pos..data_pos + 3)?;
                data_pos += 3;
                let sign = if s[0] & 0x80 != 0 { 0xFF } else { 0x00 };
                SqliteValue::Int(i32::from_be_bytes([sign, s[0], s[1], s[2]]) as i64)
            }
            4 => {
                let s = payload.get(data_pos..data_pos + 4)?;
                data_pos += 4;
                SqliteValue::Int(i32::from_be_bytes([s[0], s[1], s[2], s[3]]) as i64)
            }
            5 => {
                let s = payload.get(data_pos..data_pos + 6)?;
                data_pos += 6;
                let sign = if s[0] & 0x80 != 0 { 0xFF } else { 0x00 };
                SqliteValue::Int(i64::from_be_bytes([
                    sign, sign, s[0], s[1], s[2], s[3], s[4], s[5],
                ]))
            }
            6 => {
                let s = payload.get(data_pos..data_pos + 8)?;
                data_pos += 8;
                SqliteValue::Int(i64::from_be_bytes(s.try_into().ok()?))
            }
            7 => {
                let _s = payload.get(data_pos..data_pos + 8)?;
                data_pos += 8;
                SqliteValue::Float
            }
            8 => SqliteValue::Int(0),
            9 => SqliteValue::Int(1),
            n if n >= 12 && n % 2 == 0 => {
                let len = ((n - 12) / 2) as usize;
                let s = payload.get(data_pos..data_pos + len)?;
                data_pos += len;
                SqliteValue::Blob(s.to_vec())
            }
            n if n >= 13 && n % 2 == 1 => {
                let len = ((n - 13) / 2) as usize;
                let s = payload.get(data_pos..data_pos + len)?;
                data_pos += len;
                SqliteValue::Text(String::from_utf8_lossy(s).to_string())
            }
            _ => SqliteValue::Null,
        };
        values.push(val);
    }

    Some(values)
}

fn read_varint(buf: &[u8]) -> Option<(u64, usize)> {
    let mut val = 0u64;
    for (i, &b) in buf.iter().take(9).enumerate() {
        if i == 8 {
            val = (val << 8) | (b as u64);
            return Some((val, 9));
        }
        val = (val << 7) | ((b & 0x7F) as u64);
        if b & 0x80 == 0 {
            return Some((val, i + 1));
        }
    }
    None
}
