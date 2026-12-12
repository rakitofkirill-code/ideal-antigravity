use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{Cursor, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// Increment whenever structural hook logic changes so isolated caches rebuild automatically.
pub const HOOK_SCHEMA_VERSION: u32 = 3;

const ZIP_EOCD_SIG: [u8; 4] = [0x50, 0x4B, 0x05, 0x06];
const ZIP_LOCAL_SIG: [u8; 4] = [0x50, 0x4B, 0x03, 0x04];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookReport {
    pub index_html_hooked: bool,
    pub large_file_preview_hooked: bool,
    pub subagent_model_hooked: bool,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BundleCacheManifest {
    pub ls_sha256: String,
    pub hook_schema_version: u32,
    pub entry_count: usize,
    pub hooks: HookReport,
}

#[derive(Debug, Clone)]
pub struct PreparedBundle {
    pub bundle_dir: PathBuf,
    pub manifest: BundleCacheManifest,
    pub cache_hit: bool,
}

/// Computes SHA-256 of any file using streaming 64 KiB reads (low constant RAM).
pub fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut f = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// Prepares an isolated, SHA-256-keyed `--web_bundle_path` cache directory from the
/// official installed `language_server.exe`.
///
/// Guarantees:
/// - Strictly READ-ONLY access to `language_server.exe` (never modifies Google's install folder).
/// - Automatically rebuilds when Google updates Antigravity (SHA-256 changes).
/// - Applies structural clean-room hooks with safe fallback on unrecognized future bundles.
pub fn prepare_isolated_bundle(
    ls_binary: &Path,
    cache_root: &Path,
) -> Result<PreparedBundle, String> {
    let ls_hash = sha256_file(ls_binary)
        .map_err(|e| format!("Failed to hash `{}`: {e}", ls_binary.display()))?;

    let cache_key = format!("{}_v{}", &ls_hash[..16], HOOK_SCHEMA_VERSION);
    let target_dir = cache_root.join(&cache_key);
    let manifest_path = target_dir.join(".ideal_manifest.json");

    if manifest_path.is_file() && target_dir.join("index.html").is_file() {
        if let Ok(raw) = fs::read_to_string(&manifest_path) {
            if let Ok(manifest) = serde_json::from_str::<BundleCacheManifest>(&raw) {
                if manifest.ls_sha256 == ls_hash
                    && manifest.hook_schema_version == HOOK_SCHEMA_VERSION
                {
                    return Ok(PreparedBundle {
                        bundle_dir: target_dir,
                        manifest,
                        cache_hit: true,
                    });
                }
            }
        }
    }

    fs::create_dir_all(cache_root).map_err(|e| {
        format!(
            "Cannot create bundle cache root `{}`: {e}",
            cache_root.display()
        )
    })?;

    let zip_bytes = extract_embedded_web_bundle_zip(ls_binary)?;
    let staging_dir = cache_root.join(format!("{cache_key}.staging.{}", std::process::id()));
    if staging_dir.exists() {
        let _ = fs::remove_dir_all(&staging_dir);
    }
    fs::create_dir_all(&staging_dir)
        .map_err(|e| format!("Cannot create staging dir `{}`: {e}", staging_dir.display()))?;

    let (entry_count, hooks) = unpack_and_hook_zip(&zip_bytes, &staging_dir)?;

    let manifest = BundleCacheManifest {
        ls_sha256: ls_hash,
        hook_schema_version: HOOK_SCHEMA_VERSION,
        entry_count,
        hooks,
    };

    let manifest_json = serde_json::to_string_pretty(&manifest)
        .map_err(|e| format!("Failed to serialize bundle manifest: {e}"))?;
    fs::write(staging_dir.join(".ideal_manifest.json"), manifest_json)
        .map_err(|e| format!("Failed to write bundle manifest: {e}"))?;

    if target_dir.exists() {
        let _ = fs::remove_dir_all(&target_dir);
    }
    let mut finalized = false;
    let mut last_err = None;
    for delay_ms in [0u64, 50, 120, 250] {
        if delay_ms > 0 {
            std::thread::sleep(std::time::Duration::from_millis(delay_ms));
        }
        match fs::rename(&staging_dir, &target_dir) {
            Ok(()) => {
                finalized = true;
                break;
            }
            Err(e) => {
                // Another instance may have finalized the exact same SHA-256 cache concurrently
                if manifest_path.is_file() && target_dir.join("index.html").is_file() {
                    let _ = fs::remove_dir_all(&staging_dir);
                    finalized = true;
                    break;
                }
                last_err = Some(e);
            }
        }
    }
    if !finalized {
        let _ = fs::remove_dir_all(&staging_dir);
        return Err(format!(
            "Failed to finalize bundle cache dir: {}",
            last_err
                .map(|e| e.to_string())
                .unwrap_or_else(|| "unknown error".into())
        ));
    }

    Ok(PreparedBundle {
        bundle_dir: target_dir,
        manifest,
        cache_hit: false,
    })
}

/// Locates and slices the embedded web UI ZIP archive (containing `index.html`) inside
/// `language_server.exe` without writing or modifying the binary.
pub fn extract_embedded_web_bundle_zip(binary_path: &Path) -> Result<Vec<u8>, String> {
    let mut file = File::open(binary_path)
        .map_err(|e| format!("Cannot open `{}`: {e}", binary_path.display()))?;
    let file_len = file
        .metadata()
        .map_err(|e| format!("Cannot stat `{}`: {e}", binary_path.display()))?
        .len();

    // Stream-scan in 4 MiB chunks with 22-byte overlap to locate ZIP EOCD records
    const CHUNK: usize = 4 * 1024 * 1024;
    const OVERLAP: usize = 32;
    let mut buf = vec![0u8; CHUNK + OVERLAP];
    let mut file_offset: u64 = 0;
    let mut carry = 0usize;

    let mut candidates: Vec<(u64, u64)> = Vec::new();

    loop {
        let read_n = file
            .read(&mut buf[carry..carry + CHUNK])
            .map_err(|e| format!("Read error scanning `{}`: {e}", binary_path.display()))?;
        if read_n == 0 {
            break;
        }
        let valid_len = carry + read_n;
        let window = &buf[..valid_len];

        let mut i = 0usize;
        while i + 22 <= valid_len {
            if window[i..i + 4] == ZIP_EOCD_SIG {
                let total_entries = u16::from_le_bytes([window[i + 10], window[i + 11]]);
                let cd_size = u32::from_le_bytes([
                    window[i + 12],
                    window[i + 13],
                    window[i + 14],
                    window[i + 15],
                ]) as u64;
                let cd_offset = u32::from_le_bytes([
                    window[i + 16],
                    window[i + 17],
                    window[i + 18],
                    window[i + 19],
                ]) as u64;
                let comment_len = u16::from_le_bytes([window[i + 20], window[i + 21]]) as u64;

                let eocd_abs = file_offset - carry as u64 + i as u64;
                let zip_end = eocd_abs.saturating_add(22).saturating_add(comment_len);

                if total_entries > 0
                    && total_entries < 10_000
                    && cd_size > 0
                    && cd_size < 100_000_000
                    && zip_end <= file_len
                {
                    if let Some(cd_start) = eocd_abs.checked_sub(cd_size) {
                        if let Some(zip_start) = cd_start.checked_sub(cd_offset) {
                            candidates.push((zip_start, zip_end));
                        }
                    }
                }
                i += 4;
            } else {
                i += 1;
            }
        }

        file_offset += read_n as u64;
        if valid_len >= OVERLAP {
            buf.copy_within(valid_len - OVERLAP..valid_len, 0);
            carry = OVERLAP;
        } else {
            carry = 0;
        }
    }

    // Verify candidates in reverse order (web bundle is near end of binary)
    for (zip_start, zip_end) in candidates.into_iter().rev() {
        let len = (zip_end - zip_start) as usize;
        if !(64..=128 * 1024 * 1024).contains(&len) {
            continue;
        }
        let mut magic = [0u8; 4];
        file.seek(SeekFrom::Start(zip_start))
            .map_err(|e| format!("Seek failed: {e}"))?;
        if file.read_exact(&mut magic).is_err() || magic != ZIP_LOCAL_SIG {
            continue;
        }

        let mut slice = vec![0u8; len];
        file.seek(SeekFrom::Start(zip_start))
            .map_err(|e| format!("Seek failed: {e}"))?;
        if file.read_exact(&mut slice).is_err() {
            continue;
        }

        if let Ok(mut archive) = zip::ZipArchive::new(Cursor::new(&slice)) {
            let has_index = archive.by_name("index.html").is_ok();
            let has_main_js = archive.by_name("main.js").is_ok();
            if has_index && has_main_js {
                return Ok(slice);
            }
        }
    }

    Err(format!(
        "No embedded web bundle ZIP (containing index.html and main.js) found inside `{}`",
        binary_path.display()
    ))
}

fn unpack_and_hook_zip(zip_bytes: &[u8], dest_dir: &Path) -> Result<(usize, HookReport), String> {
    let mut archive = zip::ZipArchive::new(Cursor::new(zip_bytes))
        .map_err(|e| format!("Invalid web bundle ZIP: {e}"))?;

    let mut report = HookReport {
        index_html_hooked: false,
        large_file_preview_hooked: false,
        subagent_model_hooked: false,
        warnings: Vec::new(),
    };

    let count = archive.len();
    for i in 0..count {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| format!("ZIP entry error at index {i}: {e}"))?;
        let Some(rel_path) = entry.enclosed_name() else {
            continue;
        };
        let out_path = dest_dir.join(&rel_path);

        if entry.is_dir() {
            fs::create_dir_all(&out_path)
                .map_err(|e| format!("Cannot create dir `{}`: {e}", out_path.display()))?;
            continue;
        }

        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Cannot create parent `{}`: {e}", parent.display()))?;
        }

        let normalized_name = rel_path.to_string_lossy().replace('\\', "/");
        if normalized_name == "index.html" {
            let mut html = String::new();
            entry
                .read_to_string(&mut html)
                .map_err(|e| format!("Failed to read index.html: {e}"))?;
            let (patched, ok) = hook_index_html(&html);
            report.index_html_hooked = ok;
            if !ok {
                report
                    .warnings
                    .push("index.html structural anchor not found; left unmodified".into());
            }
            fs::write(&out_path, patched)
                .map_err(|e| format!("Failed to write index.html: {e}"))?;
        } else if normalized_name == "main.js" {
            let mut js = String::new();
            entry
                .read_to_string(&mut js)
                .map_err(|e| format!("Failed to read main.js: {e}"))?;

            let (js_after_preview, preview_ok) = hook_large_file_preview_js(&js);
            report.large_file_preview_hooked = preview_ok;
            if !preview_ok {
                report.warnings.push(
                    "main.js >20 MiB preview structural anchor not found; DOM fallback active"
                        .into(),
                );
            }

            let (js_after_subagent, subagent_ok) =
                hook_subagent_model_resolver_js(&js_after_preview);
            report.subagent_model_hooked = subagent_ok;
            if !subagent_ok {
                report.warnings.push(
                    "main.js subagent model resolver structural anchor not found; DOM fallback active"
                        .into(),
                );
            }

            fs::write(&out_path, js_after_subagent)
                .map_err(|e| format!("Failed to write main.js: {e}"))?;
        } else {
            let mut out_file = File::create(&out_path)
                .map_err(|e| format!("Cannot create `{}`: {e}", out_path.display()))?;
            let mut buf = [0u8; 32 * 1024];
            loop {
                let n = entry
                    .read(&mut buf)
                    .map_err(|e| format!("Read error for `{normalized_name}`: {e}"))?;
                if n == 0 {
                    break;
                }
                out_file
                    .write_all(&buf[..n])
                    .map_err(|e| format!("Write error for `{normalized_name}`: {e}"))?;
            }
        }
    }

    Ok((count, report))
}

/// Structural hook on `index.html`: adds a clean host marker meta tag before `</head>`.
pub fn hook_index_html(html: &str) -> (String, bool) {
    if html.contains("ideal-antigravity-host") {
        return (html.to_string(), true);
    }
    let marker = r#"<meta name="ideal-antigravity-host" content="1" />"#;
    if let Some(pos) = html.find("</head>") {
        let mut out = String::with_capacity(html.len() + marker.len() + 2);
        out.push_str(&html[..pos]);
        out.push_str(marker);
        out.push('\n');
        out.push_str(&html[pos..]);
        (out, true)
    } else {
        (html.to_string(), false)
    }
}

/// Clean-room structural hook for in-pane preview of files >20 MiB (Antigravity 2.40.0+).
///
/// Matches purely on stable diagnostic literal `MB display limit (` and structural JS tokens
/// (`async function <fn>(<uri>,<fs>,<opts>)` and `if(<stat>&&<stat>.size><limit>)return{type:"error",...}`)
/// — ZERO hardcoded minified variable names!
pub fn hook_large_file_preview_js(js: &str) -> (String, bool) {
    if js.contains("__IDEAL_AGY_UI__?.resolveLargeFilePreview") {
        return (js.to_string(), true);
    }

    const ANCHOR: &str = "MB display limit (";
    let Some(anchor_pos) = js.find(ANCHOR) else {
        return (js.to_string(), false);
    };

    // Walk backward within a tight 600-byte window to find the enclosing `if(` guard
    let search_start = anchor_pos.saturating_sub(600);
    let prefix = &js[search_start..anchor_pos];

    // Find `return{type:"error",error:` right before the diagnostic literal
    let Some(ret_rel) = prefix.rfind("return{type:\"error\",error:") else {
        return (js.to_string(), false);
    };
    let ret_abs = search_start + ret_rel;

    // Find the `if(` right before `return{type:"error",error:`
    let before_ret = &js[search_start..ret_abs];
    let Some(if_rel) = before_ret.rfind("if(") else {
        return (js.to_string(), false);
    };
    let if_abs = search_start + if_rel;
    let cond = &js[if_abs + 3..ret_abs];
    // Extract stat variable name from `<stat>&&<stat>.size><limit>)`
    let Some(and_pos) = cond.find("&&") else {
        return (js.to_string(), false);
    };
    let stat_var = cond[..and_pos].trim();
    if !is_js_ident(stat_var) {
        return (js.to_string(), false);
    }

    // Walk backward up to 1200 bytes to find `async function <name>(<uriVar>,`
    let fn_search_start = if_abs.saturating_sub(1200);
    let before_if = &js[fn_search_start..if_abs];
    let Some(fn_rel) = before_if.rfind("async function ") else {
        return (js.to_string(), false);
    };
    let fn_sig = &before_if[fn_rel + "async function ".len()..];
    let Some(open_paren) = fn_sig.find('(') else {
        return (js.to_string(), false);
    };
    let Some(close_paren) = fn_sig[open_paren + 1..].find(')') else {
        return (js.to_string(), false);
    };
    let params = &fn_sig[open_paren + 1..open_paren + 1 + close_paren];
    let uri_var = params.split(',').next().unwrap_or("").trim();
    if !is_js_ident(uri_var) {
        return (js.to_string(), false);
    }

    // Find the closing `}` of `return{type:"error",error:`...`}`
    let after_ret = &js[ret_abs..];
    let Some(end_brace_rel) = find_matching_return_object_end(after_ret) else {
        return (js.to_string(), false);
    };
    let ret_end_abs = ret_abs + end_brace_rel;
    let orig_obj = &js[ret_abs + "return".len()..ret_end_abs];

    // Keep this as a single `return(...)` statement (syntax-safe even when followed by `else`)
    // delegating to our streaming `agy-local-preview://` resolver with exact original fallback.
    let replacement = format!(
        "return((await globalThis.__IDEAL_AGY_UI__?.resolveLargeFilePreview?.({uri_var},{stat_var}))??{orig_obj})"
    );

    let mut out = String::with_capacity(js.len() + replacement.len());
    out.push_str(&js[..ret_abs]);
    out.push_str(&replacement);
    out.push_str(&js[ret_end_abs..]);
    (out, true)
}

/// Clean-room structural hook for real subagent model badges (`≠` / `↻`, Antigravity 2.40.0+).
///
/// Matches purely on stable protobuf property paths (`generatorMetadatasInSlice`,
/// `metadata?.case==="chatModel"`, `plannerConfig?.planModel`, `return{modelName:`)
/// — ZERO hardcoded minified variable names!
pub fn hook_subagent_model_resolver_js(js: &str) -> (String, bool) {
    if js.contains("__IDEAL_AGY_UI__?.annotateSubagentModel") {
        return (js.to_string(), true);
    }

    const PROP_CHAT: &str = "?.metadata?.case===\"chatModel\"";
    let mut search_from = 0usize;

    while let Some(rel) = js[search_from..].find(PROP_CHAT) {
        let pos = search_from + rel;
        search_from = pos + PROP_CHAT.len();

        let fn_start_search = pos.saturating_sub(400);
        let head = &js[fn_start_search..pos];
        if !head.contains("generatorMetadatasInSlice") {
            continue;
        }
        let Some(fn_rel) = head.rfind("function ") else {
            continue;
        };
        let fn_abs = fn_start_search + fn_rel;

        // Parse parameter list of `function <name>(p0,p1,p2=...,p3=...)`
        let sig_slice = &js[fn_abs + "function ".len()..pos];
        let Some(lparen) = sig_slice.find('(') else {
            continue;
        };
        let Some(rparen_rel) = find_balanced_paren(&sig_slice[lparen..]) else {
            continue;
        };
        let params_raw = &sig_slice[lparen + 1..lparen + rparen_rel];
        let param_names = extract_top_level_param_names(params_raw);
        if param_names.len() < 3 {
            continue;
        }
        let state_param = &param_names[0];
        let models_param = &param_names[1];
        let meta_param = &param_names[2];
        if !is_js_ident(state_param) || !is_js_ident(models_param) || !is_js_ident(meta_param) {
            continue;
        }

        // Find the function body opening `{` immediately following `)` so we can snapshot
        // the original state, catalog, and metadata parameters BEFORE the minified body
        // reassigns or shadows parameter variables (e.g. `a = ...; b = ...;`).
        let after_rparen_abs = fn_abs + "function ".len() + lparen + rparen_rel + 1;
        let ws_len = js[after_rparen_abs..]
            .bytes()
            .take_while(|b| b.is_ascii_whitespace())
            .count();
        let body_open_abs = after_rparen_abs + ws_len;
        if js.as_bytes().get(body_open_abs) != Some(&b'{') {
            continue;
        }

        // Look ahead up to 1000 bytes for `plannerConfig?.planModel` and `return{modelName:`
        let tail_end = (pos + 1000).min(js.len());
        let tail = &js[pos..tail_end];
        if !tail.contains("plannerConfig?.planModel") {
            continue;
        }
        let Some(ret_rel) = tail.find("return{modelName:") else {
            continue;
        };
        let ret_abs = pos + ret_rel;
        if body_open_abs + 1 > ret_abs {
            continue;
        }
        let obj_start = ret_abs + "return".len();
        let Some(obj_len) = find_balanced_braces(&js[obj_start..]) else {
            continue;
        };
        let obj_end = obj_start + obj_len;
        let orig_obj = &js[obj_start..obj_end];

        let prelude = format!(
            "const __idealSt={state_param},__idealCat={models_param},__idealMeta={meta_param};"
        );
        // Single `return(...)` statement + single evaluation of `{orig_obj}` even when
        // `annotateSubagentModel` returns nullish or is unloaded.
        let wrapped = format!(
            "return((__idealRes)=>globalThis.__IDEAL_AGY_UI__?.annotateSubagentModel?.(__idealRes,__idealSt,__idealCat,__idealMeta)??__idealRes)({orig_obj})"
        );

        let mut out = String::with_capacity(js.len() + prelude.len() + wrapped.len());
        out.push_str(&js[..body_open_abs + 1]);
        out.push_str(&prelude);
        out.push_str(&js[body_open_abs + 1..ret_abs]);
        out.push_str(&wrapped);
        out.push_str(&js[obj_end..]);
        return (out, true);
    }

    (js.to_string(), false)
}

fn is_js_ident(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_' || first == '$') {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}

fn find_balanced_paren(s: &str) -> Option<usize> {
    let mut depth = 0i32;
    for (i, ch) in s.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

fn find_balanced_braces(s: &str) -> Option<usize> {
    let mut depth = 0i32;
    let mut in_single = false;
    let mut in_double = false;
    let mut in_template = false;
    let mut escaped = false;
    // Tracks active `${ ... }` brace depths inside template literals so nested quotes/templates stay balanced
    let mut template_expr_depths: Vec<i32> = Vec::new();

    let mut chars = s.char_indices().peekable();
    while let Some((i, ch)) = chars.next() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' && (in_single || in_double || in_template) {
            escaped = true;
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            continue;
        }
        if in_double {
            if ch == '"' {
                in_double = false;
            }
            continue;
        }
        if in_template {
            if ch == '`' {
                in_template = false;
            } else if ch == '$' && chars.peek().map(|&(_, next)| next) == Some('{') {
                chars.next();
                depth += 1;
                template_expr_depths.push(depth);
                in_template = false;
            }
            continue;
        }
        match ch {
            '\'' => in_single = true,
            '"' => in_double = true,
            '`' => in_template = true,
            '{' => depth += 1,
            '}' => {
                if template_expr_depths.last().copied() == Some(depth) {
                    template_expr_depths.pop();
                    depth -= 1;
                    in_template = true;
                    continue;
                }
                depth -= 1;
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            _ => {}
        }
    }
    None
}

fn find_matching_return_object_end(after_ret: &str) -> Option<usize> {
    if !after_ret.starts_with("return{") {
        return None;
    }
    let obj = &after_ret["return".len()..];
    let len = find_balanced_braces(obj)?;
    Some("return".len() + len)
}

fn extract_top_level_param_names(params: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start = 0usize;
    for (i, ch) in params.char_indices() {
        match ch {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            ',' if depth == 0 => {
                let seg = params[start..i].trim();
                let name = seg.split('=').next().unwrap_or("").trim();
                out.push(name.to_string());
                start = i + 1;
            }
            _ => {}
        }
    }
    let tail = params[start..].trim();
    if !tail.is_empty() {
        let name = tail.split('=').next().unwrap_or("").trim();
        out.push(name.to_string());
    }
    out
}
