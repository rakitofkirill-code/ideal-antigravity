use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, UNIX_EPOCH};

/// Maximum single chunk returned for open-ended Range requests (`bytes=N-`) on large media,
/// keeping WebView2 video/audio seeking instant without buffering whole files in RAM.
pub const MAX_STREAM_CHUNK_BYTES: u64 = 2 * 1024 * 1024; // 2 MiB
/// Maximum non-ranged response body for direct preview loads (images/PDFs up to 100 MiB;
/// larger files must use HTTP Range 206 streaming to keep RAM bounded).
pub const MAX_UNRANGED_BYTES: u64 = 100 * 1024 * 1024; // 100 MiB
/// Default capability token lifetime for `agy-local-preview://` and `agy-media://`.
pub const DEFAULT_TOKEN_TTL: Duration = Duration::from_secs(60 * 60); // 1 hour
/// Antigravity 2.40.0 inline attachment threshold (20 MiB).
pub const LARGE_FILE_THRESHOLD_BYTES: u64 = 20 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamKind {
    /// Clean-room `agy-local-preview://` protocol for QuickLook, >20 MiB in-pane preview & thumbnails
    LocalPreview,
    /// Native `agy-media://` protocol for live wallpapers & built-in music player streaming
    Media,
}

impl StreamKind {
    pub fn scheme(self) -> &'static str {
        match self {
            StreamKind::LocalPreview => "agy-local-preview",
            StreamKind::Media => "agy-media",
        }
    }
}

#[derive(Debug, Clone)]
pub struct TokenGrant {
    pub kind: StreamKind,
    pub canonical_path: PathBuf,
    pub initial_size: u64,
    pub initial_mtime_ms: u64,
    pub mime: String,
    pub created_at: Instant,
    pub ttl: Duration,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MintedStreamUrl {
    pub token: String,
    /// Browser/WebView2-loadable URL (`http://<scheme>.localhost/file/...` on Windows `wry`, `<scheme>://file/...` elsewhere)
    pub url: String,
    /// Canonical custom-scheme URI (`<scheme>://file/...`)
    pub scheme_url: String,
    pub mime: String,
    pub size: u64,
    pub mtime_ms: u64,
    pub etag: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileMetadataProbe {
    pub path: String,
    pub name: String,
    pub extension: String,
    pub size: u64,
    pub mtime_ms: u64,
    pub mime: String,
    pub is_binary: bool,
    pub over_20mb: bool,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub duration_secs: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// Thread-safe capability-token streaming manager for `agy-local-preview://` and `agy-media://`.
pub struct StreamingRegistry {
    grants: RwLock<HashMap<String, TokenGrant>>,
    default_ttl: Duration,
}

impl Default for StreamingRegistry {
    fn default() -> Self {
        Self::new(DEFAULT_TOKEN_TTL)
    }
}

impl StreamingRegistry {
    pub fn new(default_ttl: Duration) -> Self {
        Self {
            grants: RwLock::new(HashMap::new()),
            default_ttl,
        }
    }

    /// Mints a temporary capability token bound to a single canonical local file
    /// and snapshots its `mtime` and `size` for change validation.
    pub fn mint(&self, kind: StreamKind, path: &Path) -> Result<MintedStreamUrl, String> {
        let canonical = path
            .canonicalize()
            .map_err(|e| format!("Cannot resolve local path `{}`: {e}", path.display()))?;
        let meta = std::fs::metadata(&canonical)
            .map_err(|e| format!("Cannot stat `{}`: {e}", canonical.display()))?;
        if !meta.is_file() {
            return Err(format!(
                "Path `{}` is not a regular file",
                canonical.display()
            ));
        }

        let size = meta.len();
        let mtime_ms = metadata_mtime_ms(&meta);
        let mime = guess_mime_from_path(&canonical).to_string();
        let token = generate_random_hex_token(32);

        let grant = TokenGrant {
            kind,
            canonical_path: canonical.clone(),
            initial_size: size,
            initial_mtime_ms: mtime_ms,
            mime: mime.clone(),
            created_at: Instant::now(),
            ttl: self.default_ttl,
        };

        {
            let mut map = self.grants.write();
            // Evict expired tokens opportunistically to keep memory bounded
            if map.len() > 256 {
                map.retain(|_, g| g.created_at.elapsed() < g.ttl);
            }
            map.insert(token.clone(), grant);
        }

        let filename = canonical
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("file");
        let encoded_name =
            percent_encoding::utf8_percent_encode(filename, percent_encoding::NON_ALPHANUMERIC);
        let scheme_url = format!("{}://file/{token}/{encoded_name}", kind.scheme());
        // On Windows WebView2, `wry` 0.47 intercepts `http://<scheme>.localhost/*` and rewrites
        // it to `<scheme>://localhost/*` before invoking the custom protocol handler.
        #[cfg(windows)]
        let url = format!(
            "http://{}.localhost/file/{token}/{encoded_name}",
            kind.scheme()
        );
        #[cfg(not(windows))]
        let url = scheme_url.clone();
        let etag = format_etag(mtime_ms, size);

        Ok(MintedStreamUrl {
            token,
            url,
            scheme_url,
            mime,
            size,
            mtime_ms,
            etag,
        })
    }

    pub fn revoke(&self, token: &str) -> bool {
        self.grants.write().remove(token).is_some()
    }

    pub fn active_count(&self) -> usize {
        self.grants.read().len()
    }

    /// Serves a custom-protocol HTTP request (`GET` or `HEAD`) with:
    /// - strict scheme + capability token lookup (blocks arbitrary path traversal)
    /// - TTL expiration check
    /// - live `mtime` + `size` change validation (`409 Conflict` if file mutated since mint unless `allow_stale=1`)
    /// - full RFC 9110 HTTP Range 206 Partial Content streaming (`bytes=start-end`, `bytes=start-`, `bytes=-suffix`)
    /// - `416 Range Not Satisfiable` on invalid ranges
    pub fn handle_request(
        &self,
        expected_kind: StreamKind,
        uri: &str,
        method: &str,
        range_header: Option<&str>,
    ) -> StreamResponse {
        if method != "GET" && method != "HEAD" && method != "OPTIONS" {
            return plain_error(405, "Method Not Allowed");
        }
        if method == "OPTIONS" {
            return StreamResponse {
                status: 204,
                headers: cors_headers(),
                body: Vec::new(),
            };
        }

        let (token, allow_stale) = match parse_stream_uri(expected_kind, uri) {
            Some(v) => v,
            None => return plain_error(403, "Invalid or unauthorized preview URL"),
        };

        let grant = {
            let map = self.grants.read();
            map.get(&token).cloned()
        };

        let grant = match grant {
            Some(g) if g.kind == expected_kind => g,
            _ => return plain_error(403, "Unknown or revoked stream token"),
        };

        if grant.created_at.elapsed() >= grant.ttl {
            self.grants.write().remove(&token);
            return plain_error(410, "Stream token expired");
        }

        // Re-stat live file to verify existence, size, and mtime consistency
        let meta = match std::fs::metadata(&grant.canonical_path) {
            Ok(m) if m.is_file() => m,
            _ => return plain_error(404, "Local file no longer exists"),
        };

        let live_size = meta.len();
        let live_mtime_ms = metadata_mtime_ms(&meta);

        if !allow_stale
            && (live_size != grant.initial_size || live_mtime_ms != grant.initial_mtime_ms)
        {
            let mut headers = cors_headers();
            headers.push(("Content-Type".into(), "application/json".into()));
            headers.push(("Cache-Control".into(), "no-store".into()));
            headers.push(("X-File-Changed".into(), "1".into()));
            let body = serde_json::json!({
                "error": "file_modified",
                "expectedSize": grant.initial_size,
                "liveSize": live_size,
                "expectedMtimeMs": grant.initial_mtime_ms,
                "liveMtimeMs": live_mtime_ms,
            })
            .to_string()
            .into_bytes();
            return StreamResponse {
                status: 409,
                headers,
                body,
            };
        }

        let etag = format_etag(live_mtime_ms, live_size);

        // Handle empty file gracefully
        if live_size == 0 {
            if range_header.is_some() {
                return range_not_satisfiable(0);
            }
            let mut headers = base_media_headers(&grant.mime, &etag, 0);
            headers.push(("Content-Length".into(), "0".into()));
            return StreamResponse {
                status: 200,
                headers,
                body: Vec::new(),
            };
        }

        // Parse optional Range header
        if let Some(range_raw) = range_header {
            let (start, requested_end) = match parse_byte_range(range_raw, live_size) {
                Some(r) => r,
                None => return range_not_satisfiable(live_size),
            };
            // Cap single response chunk for streaming responsiveness and bounded RAM
            let capped_end = requested_end.min(start.saturating_add(MAX_STREAM_CHUNK_BYTES - 1));
            let end = capped_end.min(live_size - 1);
            let len = (end - start + 1) as usize;

            let body = if method == "HEAD" {
                Vec::new()
            } else {
                match read_file_slice(&grant.canonical_path, start, len) {
                    Ok(buf) => buf,
                    Err(_) => return plain_error(500, "Failed to read file range"),
                }
            };

            let mut headers = base_media_headers(&grant.mime, &etag, live_size);
            headers.push((
                "Content-Range".into(),
                format!("bytes {start}-{end}/{live_size}"),
            ));
            headers.push(("Content-Length".into(), len.to_string()));
            return StreamResponse {
                status: 206,
                headers,
                body,
            };
        }

        // Unranged GET: if file exceeds MAX_UNRANGED_BYTES, return initial 206 slice so
        // media elements automatically switch to ranged streaming instead of blowing RAM,
        // unless HEAD is requested (which returns full metadata).
        if method == "HEAD" {
            let mut headers = base_media_headers(&grant.mime, &etag, live_size);
            headers.push(("Content-Length".into(), live_size.to_string()));
            return StreamResponse {
                status: 200,
                headers,
                body: Vec::new(),
            };
        }

        // Unranged GET above MAX_UNRANGED_BYTES: reject cleanly with 413 + Accept-Ranges: bytes
        // instead of emitting an RFC 9110-invalid 206 Partial Content without a Range header.
        // (`<video>` / `<audio>` always send `Range: bytes=0-` and hit the 2 MiB ranged 206 path above.)
        if live_size > MAX_UNRANGED_BYTES {
            let mut headers = base_media_headers(&grant.mime, &etag, live_size);
            headers.retain(|(k, _)| !k.eq_ignore_ascii_case("content-type"));
            headers.push(("Content-Type".into(), "text/plain; charset=utf-8".into()));
            return StreamResponse {
                status: 413,
                headers,
                body: b"File exceeds unranged limit; use HTTP Range header".to_vec(),
            };
        }

        let body = match read_file_slice(&grant.canonical_path, 0, live_size as usize) {
            Ok(buf) => buf,
            Err(_) => return plain_error(500, "Failed to read local file"),
        };

        let mut headers = base_media_headers(&grant.mime, &etag, live_size);
        headers.push(("Content-Length".into(), body.len().to_string()));
        StreamResponse {
            status: 200,
            headers,
            body,
        }
    }
}

/// Extracts `(token, allow_stale)` from URIs such as:
/// - `agy-local-preview://file/<token>/<name>`
/// - `http://agy-local-preview.localhost/file/<token>/<name>` (WebView2 Windows custom-scheme mapping)
pub fn parse_stream_uri(kind: StreamKind, uri: &str) -> Option<(String, bool)> {
    let parsed = url::Url::parse(uri).ok()?;
    let scheme = parsed.scheme();
    let expected = kind.scheme();

    let host_ok = if scheme == expected {
        true
    } else if scheme == "http" || scheme == "https" {
        parsed
            .host_str()
            .map(|h| h.eq_ignore_ascii_case(&format!("{expected}.localhost")))
            .unwrap_or(false)
    } else {
        false
    };
    if !host_ok {
        return None;
    }

    let segments: Vec<&str> = parsed.path_segments()?.filter(|s| !s.is_empty()).collect();
    // Accept either `scheme://file/<token>/...` or `http://scheme.localhost/file/<token>/...`
    let token = if parsed.host_str() == Some("file") {
        segments.first().copied()?
    } else if segments.first().copied() == Some("file") {
        segments.get(1).copied()?
    } else {
        segments.first().copied()?
    };

    if token.len() < 16 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }

    let allow_stale = parsed
        .query_pairs()
        .any(|(k, v)| k == "allow_stale" && (v == "1" || v == "true"));

    Some((token.to_string(), allow_stale))
}

/// Parses an RFC 9110 single byte-range header: `bytes=start-end`, `bytes=start-`, or `bytes=-suffix`.
pub fn parse_byte_range(header: &str, total_size: u64) -> Option<(u64, u64)> {
    if total_size == 0 {
        return None;
    }
    let trimmed = header.trim();
    let spec = trimmed.strip_prefix("bytes=")?;
    // Reject multi-range requests cleanly by taking only single valid range
    if spec.contains(',') {
        return None;
    }
    let (start_s, end_s) = spec.split_once('-')?;

    if start_s.is_empty() {
        // Suffix range: bytes=-N
        let suffix: u64 = end_s.trim().parse().ok()?;
        if suffix == 0 {
            return None;
        }
        let start = total_size.saturating_sub(suffix);
        return Some((start, total_size - 1));
    }

    let start: u64 = start_s.trim().parse().ok()?;
    if start >= total_size {
        return None;
    }

    let end = if end_s.trim().is_empty() {
        total_size - 1
    } else {
        let parsed_end: u64 = end_s.trim().parse().ok()?;
        if parsed_end < start {
            return None;
        }
        parsed_end.min(total_size - 1)
    };

    Some((start, end))
}

fn read_file_slice(path: &Path, offset: u64, len: usize) -> std::io::Result<Vec<u8>> {
    let mut f = File::open(path)?;
    f.seek(SeekFrom::Start(offset))?;
    let mut buf = vec![0u8; len];
    let mut filled = 0;
    while filled < len {
        let n = f.read(&mut buf[filled..])?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    buf.truncate(filled);
    Ok(buf)
}

fn metadata_mtime_ms(meta: &std::fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn format_etag(mtime_ms: u64, size: u64) -> String {
    format!("\"{mtime_ms:x}-{size:x}\"")
}

fn cors_headers() -> Vec<(String, String)> {
    vec![
        ("Access-Control-Allow-Origin".into(), "*".into()),
        (
            "Access-Control-Allow-Methods".into(),
            "GET, HEAD, OPTIONS".into(),
        ),
        (
            "Access-Control-Allow-Headers".into(),
            "Range, If-None-Match".into(),
        ),
        (
            "Access-Control-Expose-Headers".into(),
            "Content-Range, Accept-Ranges, Content-Length, ETag, X-File-Changed".into(),
        ),
    ]
}

fn base_media_headers(mime: &str, etag: &str, total_size: u64) -> Vec<(String, String)> {
    let mut h = cors_headers();
    h.push(("Content-Type".into(), mime.to_string()));
    h.push(("Accept-Ranges".into(), "bytes".into()));
    h.push(("ETag".into(), etag.to_string()));
    h.push(("Cache-Control".into(), "no-store".into()));
    h.push(("X-Total-Bytes".into(), total_size.to_string()));
    h
}

fn plain_error(status: u16, msg: &str) -> StreamResponse {
    let mut headers = cors_headers();
    headers.push(("Content-Type".into(), "text/plain; charset=utf-8".into()));
    headers.push(("Cache-Control".into(), "no-store".into()));
    StreamResponse {
        status,
        headers,
        body: msg.as_bytes().to_vec(),
    }
}

fn range_not_satisfiable(total_size: u64) -> StreamResponse {
    let mut headers = cors_headers();
    headers.push(("Content-Range".into(), format!("bytes */{total_size}")));
    headers.push(("Content-Type".into(), "text/plain; charset=utf-8".into()));
    StreamResponse {
        status: 416,
        headers,
        body: b"Range Not Satisfiable".to_vec(),
    }
}

pub fn generate_random_hex_token(num_bytes: usize) -> String {
    let mut bytes = vec![0u8; num_bytes];
    fill_random_bytes(&mut bytes);
    hex::encode(bytes)
}

#[cfg(windows)]
pub fn fill_random_bytes(dest: &mut [u8]) {
    use windows::Win32::Security::Cryptography::{
        BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG,
    };
    let status = unsafe { BCryptGenRandom(None, dest, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
    if status.is_err() {
        fallback_entropy(dest);
    }
}

#[cfg(not(windows))]
pub fn fill_random_bytes(dest: &mut [u8]) {
    if let Ok(mut f) = File::open("/dev/urandom") {
        if f.read_exact(dest).is_ok() {
            return;
        }
    }
    fallback_entropy(dest);
}

fn fallback_entropy(dest: &mut [u8]) {
    use sha2::{Digest, Sha256};
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let mut written = 0;
    while written < dest.len() {
        let mut h = Sha256::new();
        h.update(COUNTER.fetch_add(1, Ordering::Relaxed).to_le_bytes());
        h.update(std::process::id().to_le_bytes());
        if let Ok(d) = std::time::SystemTime::now().duration_since(UNIX_EPOCH) {
            h.update(d.as_nanos().to_le_bytes());
        }
        let digest = h.finalize();
        let take = (dest.len() - written).min(digest.len());
        dest[written..written + take].copy_from_slice(&digest[..take]);
        written += take;
    }
}

pub fn guess_mime_from_path(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "svg" => "image/svg+xml",
        "avif" => "image/avif",
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "mkv" => "video/x-matroska",
        "avi" => "video/x-msvideo",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" | "oga" => "audio/ogg",
        "flac" => "audio/flac",
        "m4a" | "aac" => "audio/mp4",
        "opus" => "audio/opus",
        "pdf" => "application/pdf",
        "json" => "application/json; charset=utf-8",
        "js" | "mjs" | "cjs" => "application/javascript; charset=utf-8",
        "ts" | "tsx" | "jsx" => "text/plain; charset=utf-8",
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "md" | "markdown" => "text/markdown; charset=utf-8",
        "txt" | "log" | "rs" | "py" | "go" | "c" | "cpp" | "h" | "hpp" | "java" | "cs" | "toml"
        | "yaml" | "yml" | "xml" | "ini" | "cfg" | "sh" | "ps1" | "bat" | "sql" | "csv" => {
            "text/plain; charset=utf-8"
        }
        "wasm" => "application/wasm",
        "zip" => "application/zip",
        "7z" => "application/x-7z-compressed",
        "rar" => "application/vnd.rar",
        "exe" | "dll" | "bin" | "iso" => "application/octet-stream",
        _ => "application/octet-stream",
    }
}

/// Fast header-only local file probe used for clean-room `@path` chips (>20 MiB / binary / Alt-drop)
/// and hover metadata without loading large files into RAM.
pub fn probe_file_metadata(path: &Path) -> Result<FileMetadataProbe, String> {
    let canonical = path
        .canonicalize()
        .map_err(|e| format!("Cannot resolve `{}`: {e}", path.display()))?;
    let meta = std::fs::metadata(&canonical)
        .map_err(|e| format!("Cannot stat `{}`: {e}", canonical.display()))?;
    if !meta.is_file() {
        return Err(format!("`{}` is not a file", canonical.display()));
    }

    let size = meta.len();
    let mtime_ms = metadata_mtime_ms(&meta);
    let name = canonical
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("file")
        .to_string();
    let extension = canonical
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    let mime = guess_mime_from_path(&canonical).to_string();

    let head = read_file_slice(&canonical, 0, size.min(64 * 1024) as usize).unwrap_or_default();
    let is_binary = detect_is_binary(&head, &mime);
    let (width, height) = probe_image_dimensions(&head).unwrap_or((None, None));
    let duration_secs = probe_media_duration(&canonical, &head, &extension, size);

    // Strip Windows extended-length prefix (`\\?\`) for human-friendly `@path` chips
    let display_path = strip_windows_verbatim_prefix(&canonical);

    Ok(FileMetadataProbe {
        path: display_path,
        name,
        extension,
        size,
        mtime_ms,
        mime,
        is_binary,
        over_20mb: size > LARGE_FILE_THRESHOLD_BYTES,
        width,
        height,
        duration_secs,
    })
}

pub fn strip_windows_verbatim_prefix(path: &Path) -> String {
    let s = path.to_string_lossy().to_string();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        s
    }
}

fn detect_is_binary(sample: &[u8], mime: &str) -> bool {
    if mime.starts_with("text/")
        || mime.starts_with("application/json")
        || mime.starts_with("application/javascript")
        || mime == "image/svg+xml"
    {
        return false;
    }
    if mime.starts_with("image/")
        || mime.starts_with("video/")
        || mime.starts_with("audio/")
        || mime == "application/pdf"
        || mime == "application/zip"
        || mime == "application/wasm"
    {
        return true;
    }
    if sample.is_empty() {
        return false;
    }
    let check = &sample[..sample.len().min(8192)];
    if check.contains(&0) {
        return true;
    }
    // High ratio of non-whitespace control bytes implies binary
    let ctrl = check
        .iter()
        .filter(|&&b| b < 0x09 || (b > 0x0D && b < 0x20))
        .count();
    ctrl * 20 > check.len()
}

fn probe_image_dimensions(head: &[u8]) -> Option<(Option<u32>, Option<u32>)> {
    // PNG: 8-byte signature + IHDR length/type + 4B width + 4B height
    if head.len() >= 24 && &head[0..8] == b"\x89PNG\r\n\x1a\n" && &head[12..16] == b"IHDR" {
        let w = u32::from_be_bytes([head[16], head[17], head[18], head[19]]);
        let h = u32::from_be_bytes([head[20], head[21], head[22], head[23]]);
        return Some((Some(w), Some(h)));
    }
    // GIF87a / GIF89a
    if head.len() >= 10 && (&head[0..6] == b"GIF87a" || &head[0..6] == b"GIF89a") {
        let w = u16::from_le_bytes([head[6], head[7]]) as u32;
        let h = u16::from_le_bytes([head[8], head[9]]) as u32;
        return Some((Some(w), Some(h)));
    }
    // BMP
    if head.len() >= 26 && &head[0..2] == b"BM" {
        let w = i32::from_le_bytes([head[18], head[19], head[20], head[21]]).unsigned_abs();
        let h = i32::from_le_bytes([head[22], head[23], head[24], head[25]]).unsigned_abs();
        return Some((Some(w), Some(h)));
    }
    // WebP (VP8X / VP8 / VP8L)
    if head.len() >= 30 && &head[0..4] == b"RIFF" && &head[8..12] == b"WEBP" {
        if &head[12..16] == b"VP8X" {
            let w = 1 + (head[24] as u32 | ((head[25] as u32) << 8) | ((head[26] as u32) << 16));
            let h = 1 + (head[27] as u32 | ((head[28] as u32) << 8) | ((head[29] as u32) << 16));
            return Some((Some(w), Some(h)));
        }
        if &head[12..16] == b"VP8 " && head.len() >= 30 {
            let w = (u16::from_le_bytes([head[26], head[27]]) & 0x3FFF) as u32;
            let h = (u16::from_le_bytes([head[28], head[29]]) & 0x3FFF) as u32;
            return Some((Some(w), Some(h)));
        }
        if &head[12..16] == b"VP8L" && head.len() >= 25 {
            let bits = u32::from_le_bytes([head[21], head[22], head[23], head[24]]);
            let w = (bits & 0x3FFF) + 1;
            let h = ((bits >> 14) & 0x3FFF) + 1;
            return Some((Some(w), Some(h)));
        }
    }
    // JPEG: scan SOF0/SOF1/SOF2 markers
    if head.len() >= 4 && head[0] == 0xFF && head[1] == 0xD8 {
        let mut i = 2usize;
        while i + 9 < head.len() {
            if head[i] != 0xFF {
                i += 1;
                continue;
            }
            while i < head.len() && head[i] == 0xFF {
                i += 1;
            }
            if i >= head.len() {
                break;
            }
            let marker = head[i];
            i += 1;
            if marker == 0xD9 || marker == 0xDA {
                break;
            }
            if i + 2 > head.len() {
                break;
            }
            let seg_len = u16::from_be_bytes([head[i], head[i + 1]]) as usize;
            if matches!(marker, 0xC0..=0xC2) && i + 7 < head.len() {
                let h = u16::from_be_bytes([head[i + 3], head[i + 4]]) as u32;
                let w = u16::from_be_bytes([head[i + 5], head[i + 6]]) as u32;
                return Some((Some(w), Some(h)));
            }
            if seg_len < 2 {
                break;
            }
            i += seg_len;
        }
    }
    None
}

fn probe_media_duration(path: &Path, head: &[u8], ext: &str, size: u64) -> Option<f64> {
    // WAV: RIFF...WAVE with fmt and data chunks
    if ext == "wav" && head.len() >= 44 && &head[0..4] == b"RIFF" && &head[8..12] == b"WAVE" {
        let mut i = 12usize;
        let mut byte_rate = 0u32;
        let mut data_size = 0u32;
        while i + 8 <= head.len() {
            let id = &head[i..i + 4];
            let chunk_sz = u32::from_le_bytes([head[i + 4], head[i + 5], head[i + 6], head[i + 7]]);
            if id == b"fmt " && i + 20 <= head.len() {
                byte_rate =
                    u32::from_le_bytes([head[i + 16], head[i + 17], head[i + 18], head[i + 19]]);
            } else if id == b"data" {
                data_size = chunk_sz;
                break;
            }
            let step = 8usize.saturating_add(chunk_sz as usize);
            i = i.saturating_add(step + (step % 2));
        }
        if byte_rate > 0 && data_size > 0 {
            return Some(data_size as f64 / byte_rate as f64);
        }
    }

    // MP4 / MOV / M4A / M4V: scan top-level atoms for `moov` -> `mvhd` without reading `mdat`
    if matches!(ext, "mp4" | "m4v" | "m4a" | "mov") {
        if let Some(secs) = probe_mp4_mvhd_duration(path, size) {
            return Some(secs);
        }
    }

    None
}

fn probe_mp4_mvhd_duration(path: &Path, file_size: u64) -> Option<f64> {
    let mut f = File::open(path).ok()?;
    let mut pos = 0u64;
    let mut hdr = [0u8; 16];
    let mut hops = 0u32;

    while pos + 8 <= file_size && hops < 64 {
        hops += 1;
        f.seek(SeekFrom::Start(pos)).ok()?;
        let n = f.read(&mut hdr[..8]).ok()?;
        if n < 8 {
            break;
        }
        let raw_size = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as u64;
        let atom_type = [hdr[4], hdr[5], hdr[6], hdr[7]];
        let (atom_size, header_len) = if raw_size == 1 {
            if f.read(&mut hdr[8..16]).ok()? < 8 {
                break;
            }
            (u64::from_be_bytes(hdr[8..16].try_into().ok()?), 16u64)
        } else if raw_size == 0 {
            (file_size.saturating_sub(pos), 8u64)
        } else {
            (raw_size, 8u64)
        };
        if atom_size < header_len {
            break;
        }
        if &atom_type == b"moov" {
            let moov_end = (pos + atom_size).min(file_size);
            let mut inner = pos + header_len;
            while inner + 8 <= moov_end {
                f.seek(SeekFrom::Start(inner)).ok()?;
                if f.read(&mut hdr[..8]).ok()? < 8 {
                    break;
                }
                let child_sz = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as u64;
                let child_type = [hdr[4], hdr[5], hdr[6], hdr[7]];
                if child_sz < 8 {
                    break;
                }
                if &child_type == b"mvhd" && child_sz >= 28 {
                    let mut mvhd = vec![0u8; (child_sz - 8).min(40) as usize];
                    f.read_exact(&mut mvhd).ok()?;
                    let version = mvhd[0];
                    if version == 0 && mvhd.len() >= 20 {
                        let timescale =
                            u32::from_be_bytes([mvhd[12], mvhd[13], mvhd[14], mvhd[15]]) as f64;
                        let duration =
                            u32::from_be_bytes([mvhd[16], mvhd[17], mvhd[18], mvhd[19]]) as f64;
                        if timescale > 0.0 {
                            return Some(duration / timescale);
                        }
                    } else if version == 1 && mvhd.len() >= 32 {
                        let timescale =
                            u32::from_be_bytes([mvhd[20], mvhd[21], mvhd[22], mvhd[23]]) as f64;
                        let duration = u64::from_be_bytes([
                            mvhd[24], mvhd[25], mvhd[26], mvhd[27], mvhd[28], mvhd[29], mvhd[30],
                            mvhd[31],
                        ]) as f64;
                        if timescale > 0.0 {
                            return Some(duration / timescale);
                        }
                    }
                    return None;
                }
                inner = inner.saturating_add(child_sz);
            }
            return None;
        }
        pos = pos.saturating_add(atom_size);
    }
    None
}
