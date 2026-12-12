use crate::streaming::{generate_random_hex_token, StreamResponse};
use parking_lot::RwLock;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

const MAX_PLUGIN_HEADER_BYTES: usize = 64 * 1024;
const MAX_PLUGIN_BODY_BYTES: usize = 64 * 1024 * 1024;

/// Manages `plugin://` sidecar UI authority mappings sent via `extensions:send-authorities`
/// and runs the loopback-only `HostBridgeService` HTTP server used by `language_server.exe`.
pub struct HostBridgeServer {
    token: String,
    port: u16,
    stop: Arc<AtomicBool>,
    plugin_authorities: Arc<RwLock<HashMap<String, String>>>,
    active_agent_count: Arc<RwLock<u32>>,
}

impl HostBridgeServer {
    pub fn start() -> Result<Self, String> {
        let listener = TcpListener::bind("127.0.0.1:0")
            .map_err(|e| format!("Failed to bind HostBridge loopback listener: {e}"))?;
        let port = listener
            .local_addr()
            .map_err(|e| format!("Cannot read HostBridge local_addr: {e}"))?
            .port();
        listener
            .set_nonblocking(true)
            .map_err(|e| format!("Cannot configure nonblocking HostBridge socket: {e}"))?;

        let token = generate_random_hex_token(32);
        let stop = Arc::new(AtomicBool::new(false));
        let plugin_authorities = Arc::new(RwLock::new(HashMap::new()));
        let active_agent_count = Arc::new(RwLock::new(0u32));

        let stop_bg = Arc::clone(&stop);
        let token_bg = token.clone();
        let active_bg = Arc::clone(&active_agent_count);

        std::thread::spawn(move || {
            while !stop_bg.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((stream, peer)) => {
                        let expected_tok = token_bg.clone();
                        let active = Arc::clone(&active_bg);
                        std::thread::spawn(move || {
                            handle_host_bridge_conn(stream, peer, &expected_tok, &active);
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(25));
                    }
                    Err(_) => break,
                }
            }
        });

        Ok(Self {
            token,
            port,
            stop,
            plugin_authorities,
            active_agent_count,
        })
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    pub fn set_active_agent_count(&self, count: u32) {
        *self.active_agent_count.write() = count;
    }

    /// Updates the `plugin://<authority>` -> `http://127.0.0.1:<sidecarPort>` mapping
    /// sent by Antigravity 2.40.0's `window.extensions.sendAuthorities(map)`.
    pub fn update_plugin_authorities(&self, map: HashMap<String, String>) {
        let mut guard = self.plugin_authorities.write();
        guard.clear();
        for (k, v) in map {
            // Normalize both authority -> origin and origin -> authority mappings cleanly
            if let Ok(parsed) = url::Url::parse(&k) {
                if parsed.scheme() == "http" || parsed.scheme() == "https" {
                    // Input was { "http://127.0.0.1:PORT": "authority-id" }
                    guard.insert(v.to_ascii_lowercase(), k.trim_end_matches('/').to_string());
                    continue;
                }
            }
            if let Ok(parsed) = url::Url::parse(&v) {
                if parsed.scheme() == "http" || parsed.scheme() == "https" {
                    // Input was { "authority-id": "http://127.0.0.1:PORT" }
                    guard.insert(k.to_ascii_lowercase(), v.trim_end_matches('/').to_string());
                }
            }
        }
    }

    pub fn resolve_plugin_origin(&self, authority: &str) -> Option<String> {
        self.plugin_authorities
            .read()
            .get(&authority.to_ascii_lowercase())
            .cloned()
    }

    /// Proxies a `plugin://<authority>/<path>?<query>` (or Windows WebView2 rewritten
    /// `plugin://localhost/<authority>/...` / `http://plugin.localhost/<authority>/...`)
    /// custom protocol request strictly to the registered local sidecar HTTP server.
    pub fn proxy_plugin_request(&self, uri: &str, method: &str) -> StreamResponse {
        self.proxy_plugin_request_full(uri, method, &[], &[])
    }

    /// Full HTTP proxy variant forwarding optional request headers and body to the local sidecar.
    pub fn proxy_plugin_request_full(
        &self,
        uri: &str,
        method: &str,
        req_headers: &[(String, String)],
        req_body: &[u8],
    ) -> StreamResponse {
        let method_upper = method.to_ascii_uppercase();
        if !matches!(
            method_upper.as_str(),
            "GET" | "HEAD" | "POST" | "PUT" | "DELETE" | "PATCH" | "OPTIONS"
        ) {
            return simple_resp(405, "text/plain", b"Method Not Allowed");
        }
        if method_upper == "OPTIONS" {
            return StreamResponse {
                status: 204,
                headers: vec![
                    ("Access-Control-Allow-Origin".into(), "*".into()),
                    (
                        "Access-Control-Allow-Methods".into(),
                        "GET, HEAD, POST, PUT, DELETE, PATCH, OPTIONS".into(),
                    ),
                    (
                        "Access-Control-Allow-Headers".into(),
                        "Content-Type, Authorization, Accept, Range".into(),
                    ),
                ],
                body: Vec::new(),
            };
        }

        let Some((parsed_authority, parsed_path_and_query)) = parse_plugin_request_uri(uri) else {
            return simple_resp(400, "text/plain", b"Invalid plugin:// URI");
        };

        // Resolve authority directly, or fall back to Referer authority for root-relative
        // subresources (`/assets/...`, `/api/...`) requested inside Windows WebView2
        // `http://plugin.localhost/<authority>/...` sidecar iframes.
        let (origin, path_and_query) = if let Some(orig) =
            self.resolve_plugin_origin(&parsed_authority)
        {
            (orig, parsed_path_and_query)
        } else if let Some((ref_orig, full_pq)) =
            self.resolve_referer_fallback(&parsed_authority, &parsed_path_and_query, req_headers)
        {
            (ref_orig, full_pq)
        } else {
            return simple_resp(404, "text/plain", b"Unknown plugin authority");
        };

        let Ok(target_url) = url::Url::parse(&format!("{origin}{path_and_query}")) else {
            return simple_resp(502, "text/plain", b"Invalid sidecar origin");
        };
        let host = target_url.host_str().unwrap_or("127.0.0.1");
        if host != "127.0.0.1" && !host.eq_ignore_ascii_case("localhost") {
            return simple_resp(403, "text/plain", b"Non-loopback plugin origin blocked");
        }
        let port = target_url.port_or_known_default().unwrap_or(80);
        let addr: SocketAddr = ([127, 0, 0, 1], port).into();

        let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_secs(3)) else {
            return simple_resp(502, "text/plain", b"Plugin sidecar unreachable");
        };
        let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

        let req_path = if let Some(q) = target_url.query() {
            format!("{}?{q}", target_url.path())
        } else {
            target_url.path().to_string()
        };
        let mut req_head = format!(
            "{method_upper} {req_path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n"
        );
        for (k, v) in req_headers {
            if k.contains('\r') || k.contains('\n') || v.contains('\r') || v.contains('\n') {
                continue;
            }
            let lower_k = k.to_ascii_lowercase();
            if matches!(
                lower_k.as_str(),
                "content-type"
                    | "accept"
                    | "authorization"
                    | "cookie"
                    | "range"
                    | "if-none-match"
                    | "if-modified-since"
            ) || lower_k.starts_with("x-")
            {
                req_head.push_str(&format!("{k}: {v}\r\n"));
            }
        }
        if !req_body.is_empty() || matches!(method_upper.as_str(), "POST" | "PUT" | "PATCH") {
            req_head.push_str(&format!("Content-Length: {}\r\n", req_body.len()));
        }
        req_head.push_str("\r\n");

        if stream.write_all(req_head.as_bytes()).is_err()
            || (!req_body.is_empty() && stream.write_all(req_body).is_err())
        {
            return simple_resp(502, "text/plain", b"Failed writing to plugin sidecar");
        }

        let framed = match read_http_response_framed(&mut stream, &method_upper) {
            Ok(f) => f,
            Err(msg) => return simple_resp(502, "text/plain", msg.as_bytes()),
        };

        let mut headers = framed.headers;
        let has_cors = headers
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("access-control-allow-origin"));
        if !has_cors {
            headers.push(("Access-Control-Allow-Origin".into(), "*".into()));
        }
        StreamResponse {
            status: framed.status,
            headers,
            body: framed.body,
        }
    }

    fn resolve_referer_fallback(
        &self,
        first_seg: &str,
        rest_pq: &str,
        req_headers: &[(String, String)],
    ) -> Option<(String, String)> {
        let referer = req_headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("referer"))
            .map(|(_, v)| v.as_str())?;
        let (ref_auth, _) = parse_plugin_request_uri(referer)?;
        let origin = self.resolve_plugin_origin(&ref_auth)?;
        let full_pq = if rest_pq == "/" {
            format!("/{first_seg}")
        } else {
            format!("/{first_seg}{rest_pq}")
        };
        Some((origin, full_pq))
    }
}

/// Parses a `plugin://` custom-protocol URI (including Windows WebView2 `wry` rewritten forms)
/// into `(authority, path_and_query)`.
///
/// Supported forms:
/// - `plugin://<authority>/<path>?<query>`
/// - `plugin://localhost/<authority>/<path>?<query>` (wry rewrite of `http://plugin.localhost/...`)
/// - `http(s)://plugin.localhost/<authority>/<path>?<query>`
/// - `http(s)://plugin.<authority>/<path>?<query>`
pub fn parse_plugin_request_uri(uri: &str) -> Option<(String, String)> {
    let parsed = url::Url::parse(uri).ok()?;
    let scheme = parsed.scheme();

    let extract_from_path = |u: &url::Url| -> Option<(String, String)> {
        let raw_path = u.path().trim_start_matches('/');
        if raw_path.is_empty() {
            return None;
        }
        let (auth, rest) = match raw_path.split_once('/') {
            Some((a, r)) => (a, format!("/{r}")),
            None => (raw_path, "/".to_string()),
        };
        if auth.is_empty() {
            return None;
        }
        let mut pq = rest;
        if let Some(q) = u.query() {
            pq.push('?');
            pq.push_str(q);
        }
        Some((auth.to_string(), pq))
    };

    let (authority, path_and_query) = if scheme == "plugin" {
        let host = parsed.host_str().unwrap_or_default();
        if host.is_empty() {
            return None;
        }
        if host.eq_ignore_ascii_case("localhost") {
            extract_from_path(&parsed)?
        } else {
            let mut pq = if parsed.path().is_empty() {
                "/".to_string()
            } else {
                parsed.path().to_string()
            };
            if let Some(q) = parsed.query() {
                pq.push('?');
                pq.push_str(q);
            }
            (host.to_string(), pq)
        }
    } else if scheme == "http" || scheme == "https" {
        let host = parsed.host_str().unwrap_or_default();
        let lower_host = host.to_ascii_lowercase();
        if lower_host == "plugin.localhost" {
            extract_from_path(&parsed)?
        } else {
            let auth = lower_host.strip_prefix("plugin.")?;
            if auth.is_empty() {
                return None;
            }
            let mut pq = if parsed.path().is_empty() {
                "/".to_string()
            } else {
                parsed.path().to_string()
            };
            if let Some(q) = parsed.query() {
                pq.push('?');
                pq.push_str(q);
            }
            (auth.to_string(), pq)
        }
    } else {
        return None;
    };

    if authority.is_empty()
        || authority.contains('\r')
        || authority.contains('\n')
        || path_and_query.contains('\r')
        || path_and_query.contains('\n')
    {
        return None;
    }

    Some((authority, path_and_query))
}

struct FramedHttpResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

/// Incrementally reads an HTTP/1.1 response from a loopback sidecar without stalling on
/// keep-alive connections that ignore `Connection: close`.
fn read_http_response_framed(
    stream: &mut TcpStream,
    method_upper: &str,
) -> Result<FramedHttpResponse, String> {
    let mut buf = Vec::with_capacity(4096);
    let mut chunk = [0u8; 8192];

    let (status, mut headers, is_chunked, content_length, body_start) = loop {
        // Skip any 1xx interim header blocks cleanly
        let header_end = loop {
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos;
            }
            if buf.len() >= MAX_PLUGIN_HEADER_BYTES {
                return Err("Sidecar response headers too large".to_string());
            }
            let n = stream
                .read(&mut chunk)
                .map_err(|_| "Failed reading sidecar response headers".to_string())?;
            if n == 0 {
                return Err("Malformed sidecar response".to_string());
            }
            buf.extend_from_slice(&chunk[..n]);
        };

        let head = String::from_utf8_lossy(&buf[..header_end]);
        let mut status = 200u16;
        let mut headers = Vec::new();
        let mut is_chunked = false;
        let mut content_length: Option<usize> = None;

        for (i, line) in head.lines().enumerate() {
            if i == 0 {
                if let Some(code) = line.split_whitespace().nth(1).and_then(|s| s.parse().ok()) {
                    status = code;
                }
            } else if let Some((k, v)) = line.split_once(':') {
                let key = k.trim();
                let val = v.trim();
                if key.eq_ignore_ascii_case("transfer-encoding") {
                    if val
                        .split(',')
                        .any(|t| t.trim().eq_ignore_ascii_case("chunked"))
                    {
                        is_chunked = true;
                    }
                    continue;
                }
                if key.eq_ignore_ascii_case("connection")
                    || key.eq_ignore_ascii_case("keep-alive")
                    || key.eq_ignore_ascii_case("proxy-connection")
                {
                    continue;
                }
                if key.eq_ignore_ascii_case("content-length") {
                    if let Ok(len) = val.parse::<usize>() {
                        content_length = Some(len);
                    }
                }
                headers.push((key.to_string(), val.to_string()));
            }
        }

        if (100..200).contains(&status) && status != 101 {
            buf.drain(..header_end + 4);
            continue;
        }
        break (status, headers, is_chunked, content_length, header_end + 4);
    };

    let mut raw_body = buf.split_off(body_start);

    if method_upper == "HEAD" || matches!(status, 204 | 304) || (100..200).contains(&status) {
        return Ok(FramedHttpResponse {
            status,
            headers,
            body: Vec::new(),
        });
    }

    if is_chunked {
        loop {
            match decode_chunked_body_step(&raw_body) {
                Ok(ChunkedParse::Complete(decoded)) => {
                    headers.retain(|(k, _)| !k.eq_ignore_ascii_case("content-length"));
                    headers.push(("Content-Length".into(), decoded.len().to_string()));
                    return Ok(FramedHttpResponse {
                        status,
                        headers,
                        body: decoded,
                    });
                }
                Ok(ChunkedParse::Incomplete) => {
                    if raw_body.len() >= MAX_PLUGIN_BODY_BYTES {
                        return Err("Chunked sidecar response too large".to_string());
                    }
                    let n = stream
                        .read(&mut chunk)
                        .map_err(|_| "Timeout reading chunked sidecar response".to_string())?;
                    if n == 0 {
                        return Err("Truncated chunked sidecar response".to_string());
                    }
                    raw_body.extend_from_slice(&chunk[..n]);
                }
                Err(_) => return Err("Invalid chunked sidecar response".to_string()),
            }
        }
    }

    if let Some(expected_len) = content_length {
        if expected_len > MAX_PLUGIN_BODY_BYTES {
            return Err("Sidecar response body too large".to_string());
        }
        while raw_body.len() < expected_len {
            let n = stream
                .read(&mut chunk)
                .map_err(|_| "Timeout reading sidecar response body".to_string())?;
            if n == 0 {
                return Err("Truncated sidecar response body".to_string());
            }
            raw_body.extend_from_slice(&chunk[..n]);
        }
        raw_body.truncate(expected_len);
        return Ok(FramedHttpResponse {
            status,
            headers,
            body: raw_body,
        });
    }

    // Close-delimited fallback with bounded cap
    loop {
        if raw_body.len() >= MAX_PLUGIN_BODY_BYTES {
            return Err("Sidecar response body too large".to_string());
        }
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => raw_body.extend_from_slice(&chunk[..n]),
            Err(_) => break,
        }
    }

    Ok(FramedHttpResponse {
        status,
        headers,
        body: raw_body,
    })
}

enum ChunkedParse {
    Complete(Vec<u8>),
    Incomplete,
}

fn decode_chunked_body_step(raw: &[u8]) -> Result<ChunkedParse, String> {
    let mut out = Vec::new();
    let mut pos = 0usize;

    loop {
        let Some(line_end_rel) = raw[pos..].windows(2).position(|w| w == b"\r\n") else {
            return Ok(ChunkedParse::Incomplete);
        };
        let line_bytes = &raw[pos..pos + line_end_rel];
        pos += line_end_rel + 2;

        let line_str = std::str::from_utf8(line_bytes)
            .map_err(|_| "Non-UTF8 chunk size header".to_string())?;
        // Strip optional chunk extensions (`<hex>;ext=val`)
        let size_hex = line_str.split(';').next().unwrap_or("").trim();
        if size_hex.is_empty() {
            return Err("Empty chunk size".to_string());
        }
        let chunk_size = usize::from_str_radix(size_hex, 16)
            .map_err(|_| format!("Invalid hex chunk size `{size_hex}`"))?;

        if chunk_size == 0 {
            // Consume optional trailer header lines until the final empty CRLF line per RFC 9112 §7.1
            loop {
                let Some(tr_rel) = raw[pos..].windows(2).position(|w| w == b"\r\n") else {
                    return Ok(ChunkedParse::Incomplete);
                };
                if tr_rel == 0 {
                    return Ok(ChunkedParse::Complete(out));
                }
                pos += tr_rel + 2;
            }
        }

        let data_end = pos
            .checked_add(chunk_size)
            .ok_or_else(|| "Chunk size overflow".to_string())?;
        let chunk_end = data_end
            .checked_add(2)
            .ok_or_else(|| "Chunk size overflow".to_string())?;
        if chunk_end > raw.len() {
            return Ok(ChunkedParse::Incomplete);
        }
        if &raw[data_end..chunk_end] != b"\r\n" {
            return Err("Missing CRLF after chunk payload".to_string());
        }
        out.extend_from_slice(&raw[pos..data_end]);
        pos = chunk_end;
    }
}

/// Binary-safe RFC 9112 HTTP/1.1 `Transfer-Encoding: chunked` body decoder.
pub fn decode_chunked_body(raw: &[u8]) -> Result<Vec<u8>, String> {
    match decode_chunked_body_step(raw)? {
        ChunkedParse::Complete(out) => Ok(out),
        ChunkedParse::Incomplete => Err("Truncated chunked payload or missing terminator".into()),
    }
}

impl Drop for HostBridgeServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

fn handle_host_bridge_conn(
    mut stream: TcpStream,
    peer: SocketAddr,
    expected_token: &str,
    active_agents: &Arc<RwLock<u32>>,
) {
    if !peer.ip().is_loopback() {
        write_json_http(&mut stream, 403, &json!({"error": "forbidden"}));
        return;
    }

    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let mut buf = Vec::with_capacity(2048);
    let mut chunk = [0u8; 2048];
    let split_pos = loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
        if buf.len() >= 32 * 1024 {
            write_json_http(&mut stream, 400, &json!({"error": "bad_request"}));
            return;
        }
        match stream.read(&mut chunk) {
            Ok(0) => {
                write_json_http(&mut stream, 400, &json!({"error": "bad_request"}));
                return;
            }
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(_) => return,
        }
    };
    let head = String::from_utf8_lossy(&buf[..split_pos]);

    let mut auth_header = None;
    let mut req_path = "/";
    for (idx, line) in head.lines().enumerate() {
        if idx == 0 {
            req_path = line.split_whitespace().nth(1).unwrap_or("/");
        } else if let Some((k, v)) = line.split_once(':') {
            if k.eq_ignore_ascii_case("authorization") {
                auth_header = Some(v.trim());
            }
        }
    }

    let provided = auth_header
        .and_then(|h| {
            h.strip_prefix("Bearer ")
                .or_else(|| h.strip_prefix("bearer "))
        })
        .map(str::trim)
        .unwrap_or("");

    if !constant_time_eq(provided.as_bytes(), expected_token.as_bytes()) {
        write_json_http(&mut stream, 401, &json!({"error": "unauthorized"}));
        return;
    }

    let resp_body = if req_path.contains("Status") || req_path.contains("status") {
        json!({
            "ready": true,
            "host": "ideal-antigravity",
            "version": env!("CARGO_PKG_VERSION"),
            "activeAgents": *active_agents.read(),
        })
    } else {
        json!({ "ok": true })
    };
    write_json_http(&mut stream, 200, &resp_body);
}

pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn write_json_http(stream: &mut TcpStream, status: u16, body: &Value) {
    let payload = body.to_string();
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        _ => "Error",
    };
    let resp = format!(
        "HTTP/1.1 {status} {reason}\r\n\
         Content-Type: application/json\r\n\
         Content-Length: {}\r\n\
         Cache-Control: no-store\r\n\
         Connection: close\r\n\
         \r\n\
         {payload}",
        payload.len()
    );
    let _ = stream.write_all(resp.as_bytes());
    let _ = stream.flush();
    let _ = stream.shutdown(std::net::Shutdown::Write);
}

fn simple_resp(status: u16, ct: &str, body: &[u8]) -> StreamResponse {
    StreamResponse {
        status,
        headers: vec![
            ("Content-Type".into(), ct.into()),
            ("Cache-Control".into(), "no-store".into()),
            ("Access-Control-Allow-Origin".into(), "*".into()),
        ],
        body: body.to_vec(),
    }
}
