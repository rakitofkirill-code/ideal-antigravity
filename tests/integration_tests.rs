use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use ideal_antigravity::app_paths::{discover_antigravity_install, is_inside_dir, AppPaths};
use ideal_antigravity::bundle_cache::{
    hook_index_html, hook_large_file_preview_js, hook_subagent_model_resolver_js,
    prepare_isolated_bundle, sha256_file,
};
use ideal_antigravity::chrome_cookies::{
    decrypt_chrome_cookie_value, extract_chrome_cookies_for_site, is_valid_chrome_profile_id,
    list_chrome_cookie_sites, read_sqlite_cookies_table, read_sqlite_cookies_table_with_wal,
    sqlite_wal_checksum,
};
use ideal_antigravity::computer_use::ComputerUseManager;
use ideal_antigravity::host_bridge::{
    decode_chunked_body, parse_plugin_request_uri, HostBridgeServer,
};
use ideal_antigravity::ipc_router::{
    build_host_module_injection_script, compute_relative_display_path, is_hex_color_dark,
    normalize_local_file_path, resolve_lazy_module_source, AppState, IpcEnvelope, WindowAction,
    BRIDGE_PRELOAD_JS,
};
use ideal_antigravity::language_server::{
    extract_open_url, mint_bootstrap_token_loopback, parse_listening_ports, LanguageServerConfig,
    LanguageServerManager,
};
use ideal_antigravity::remote_env::{
    decode_wsl_output, is_channel_allowed_for_remote_window, is_valid_ssh_destination,
    parse_ssh_config, windows_path_to_wsl, wsl_path_to_windows,
};
use ideal_antigravity::script_jail::{ScriptJailManager, ScriptJailPolicy, ScriptJailRequest};
use ideal_antigravity::storage::{
    export_chats_to_zip, format_friendly_model_label, resolve_cascade_models, scan_activity_stats,
    scan_profile_activity, DraftStore, ExportChatBundle, ExportChatMessage, LiveTelemetry,
    NativeStorage, SettingsStore,
};
use ideal_antigravity::streaming::{
    parse_byte_range, probe_file_metadata, StreamKind, StreamingRegistry, MAX_UNRANGED_BYTES,
};
use ideal_antigravity::wcv_browser::{CssBounds, StoredCookie, WcvBrowserManager};
use ideal_antigravity::webview_host::rewrite_custom_scheme_url_for_webview2;
use ideal_antigravity::win32_native::{
    format_protocol_open_command, parse_hotkey_combo, parse_protocol_exe_path,
    select_ico_entry_bytes,
};
use serde_json::{json, Map};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Cursor, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn temp_test_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "ideal_agy_test_{tag}_{}_{}",
        std::process::id(),
        nanos
    ));
    fs::create_dir_all(&dir).expect("create temp test dir");
    dir
}

// =========================================================================
// STAGE 1: Bundle Cache, SHA-256 isolation, LS args/minting, HostBridge
// =========================================================================

#[test]
fn stage1_isolated_bundle_cache_sha256_and_read_only_source() {
    let root = temp_test_dir("bundle_cache");
    let fake_install = root.join("google_install");
    let cache_dir = root.join("isolated_cache");
    fs::create_dir_all(&fake_install).unwrap();

    // Create a synthetic language_server.exe with an embedded web bundle ZIP
    let fake_ls = fake_install.join("language_server.exe");
    let make_fake_binary = |marker: &str| {
        let mut zip_buf = Cursor::new(Vec::<u8>::new());
        {
            let mut zw = zip::ZipWriter::new(&mut zip_buf);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("index.html", opts).unwrap();
            zw.write_all(
                b"<!doctype html><html><head><title>Test</title></head><body></body></html>",
            )
            .unwrap();
            zw.start_file("main.js", opts).unwrap();
            let js = format!(
                "// {marker}\nasync function loadFn(uriObj,fsProv,opt){{try{{if(st&&st.size>lim)return{{type:\"error\",error:`File exceeds the ${{lim/1048576}}MB display limit (${{Math.ceil(st.size/1048576)}}MB), so it can't be opened or downloaded here.`}};}}catch(e){{}}}}\n\
                 function modelFn(stArg,catArg,metaArg=pick(stArg?.trajectorySlice?.generatorMetadatasInSlice),flag=!1){{var f=metaArg?.plannerConfig?.modelName;stArg=metaArg?.metadata?.case===\"chatModel\"?metaArg.metadata.value.model:void 0;var g=metaArg?.plannerConfig?.planModel!==void 0?metaArg.plannerConfig.planModel:stArg;return{{modelName:f,modelLabel:g}}}}"
            );
            zw.write_all(js.as_bytes()).unwrap();
            zw.finish().unwrap();
        }
        let mut bin = b"MZ_FAKE_PE_HEADER_PADDING_0123456789".to_vec();
        bin.extend_from_slice(&zip_buf.into_inner());
        bin.extend_from_slice(b"_TRAILING_SECTIONS_");
        bin
    };

    fs::write(&fake_ls, make_fake_binary("v1")).unwrap();
    let hash_before = sha256_file(&fake_ls).unwrap();

    // First prepare: cache miss
    let prep1 = prepare_isolated_bundle(&fake_ls, &cache_dir).expect("prepare v1");
    assert!(!prep1.cache_hit);
    assert!(!is_inside_dir(&prep1.bundle_dir, &fake_install));
    assert!(prep1.manifest.hooks.index_html_hooked);
    assert!(prep1.manifest.hooks.large_file_preview_hooked);
    assert!(prep1.manifest.hooks.subagent_model_hooked);
    assert_eq!(sha256_file(&fake_ls).unwrap(), hash_before);

    // Second prepare: cache hit
    let prep2 = prepare_isolated_bundle(&fake_ls, &cache_dir).expect("prepare v1 cached");
    assert!(prep2.cache_hit);
    assert_eq!(prep2.bundle_dir, prep1.bundle_dir);

    // Simulate official Antigravity update: new binary SHA-256 triggers fresh isolated cache
    fs::write(&fake_ls, make_fake_binary("v2")).unwrap();
    let prep3 = prepare_isolated_bundle(&fake_ls, &cache_dir).expect("prepare v2");
    assert!(!prep3.cache_hit);
    assert_ne!(prep3.bundle_dir, prep1.bundle_dir);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn stage1_and_stage2_live_installed_antigravity_2_40_structural_hooks() {
    let Some(install) = discover_antigravity_install(None) else {
        // CI runners without Google Antigravity installed skip cleanly
        return;
    };

    assert!(install.language_server_bin.is_file());
    let temp = temp_test_dir("live_ls_bundle");
    let prep = prepare_isolated_bundle(&install.language_server_bin, &temp)
        .expect("extract and hook live Antigravity 2.40.0 web bundle");

    assert!(!is_inside_dir(&prep.bundle_dir, &install.install_root));
    assert!(prep.manifest.entry_count > 100);
    assert!(
        prep.manifest.hooks.index_html_hooked,
        "index.html hook failed on live Antigravity bundle"
    );
    assert!(
        prep.manifest.hooks.large_file_preview_hooked,
        ">20 MiB preview structural hook failed on live Antigravity 2.40.0 main.js"
    );
    assert!(
        prep.manifest.hooks.subagent_model_hooked,
        "subagent model resolver structural hook failed on live Antigravity 2.40.0 main.js"
    );

    let _ = fs::remove_dir_all(&temp);
}

#[test]
fn stage1_language_server_parsers_cli_args_and_loopback_auth_mint() {
    assert_eq!(
        parse_listening_ports("I0412 listening on random port at 51234 for HTTP"),
        (Some(51234), None)
    );
    assert_eq!(
        parse_listening_ports("I0412 listening on random port at 51235 for HTTPS (gRPC)"),
        (None, Some(51235))
    );
    assert_eq!(
        extract_open_url(
            "info ANTIGRAVITY_OPEN_URL: https://accounts.google.com/o/oauth2/auth?x=1"
        ),
        Some("https://accounts.google.com/o/oauth2/auth?x=1".to_string())
    );
    assert_eq!(
        extract_open_url("info ANTIGRAVITY_OPEN_URL: javascript:alert(1)"),
        None
    );

    let root = temp_test_dir("ls_args");
    let paths = AppPaths::from_roots(root.join("data"), root.join(".gemini"));
    let cfg = LanguageServerConfig {
        install: ideal_antigravity::app_paths::AntigravityInstall {
            install_root: root.clone(),
            language_server_bin: root.join("language_server.exe"),
            desktop_helper_bin: None,
            unpacked_node_modules: None,
            ide_version: "2.40.0".into(),
        },
        paths,
        web_bundle_path: Some(root.join("cache")),
        host_bridge_url: Some("http://127.0.0.1:44444".into()),
        host_bridge_token: Some("SUPER_SECRET_BRIDGE_TOKEN".into()),
        wsl_distro: None,
        wsl_binary_path: None,
    };
    let args = LanguageServerManager::build_cli_args(&cfg);
    assert!(args.contains(&"--standalone".to_string()));
    assert!(args.contains(&"--web_bundle_path".to_string()));
    assert!(args.contains(&"--enable_sidecars".to_string()));
    assert!(args.contains(&"--read_host_bridge_token_from_stdin".to_string()));
    // Secrets must NEVER appear in CLI argv
    assert!(!args.iter().any(|a| a.contains("SUPER_SECRET_BRIDGE_TOKEN")));

    // Mock loopback /auth/mint server: returns 503 on attempt 1, 200 + token on attempt 2
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let expected_csrf = "csrf_test_token_123";
    let srv = std::thread::spawn(move || {
        for attempt in 0..2 {
            let (mut s, _) = listener.accept().unwrap();
            let mut buf = [0u8; 2048];
            let n = s.read(&mut buf).unwrap();
            let req = String::from_utf8_lossy(&buf[..n]);
            assert!(req.starts_with("POST /auth/mint HTTP/1.1"));
            assert!(req
                .to_ascii_lowercase()
                .contains("x-codeium-csrf-token: csrf_test_token_123"));
            assert!(!req.to_ascii_lowercase().contains("\r\norigin:"));
            if attempt == 0 {
                s.write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .unwrap();
            } else {
                let body = r#"{"bootstrapToken":"minted_abc_999"}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                s.write_all(resp.as_bytes()).unwrap();
            }
        }
    });

    let tok = mint_bootstrap_token_loopback(port, expected_csrf, Duration::from_secs(5));
    srv.join().unwrap();
    assert_eq!(tok.as_deref(), Some("minted_abc_999"));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn stage1_host_bridge_bearer_auth_and_plugin_proxy() {
    let bridge = HostBridgeServer::start().expect("start HostBridge");
    let url = url::Url::parse(&bridge.url()).unwrap();
    let port = url.port().unwrap();

    // Unauthorized request must fail with 401
    let mut s1 = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    s1.write_all(b"GET /status HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer wrong\r\nConnection: close\r\n\r\n")
        .unwrap();
    let mut r1 = String::new();
    s1.read_to_string(&mut r1).unwrap();
    assert!(r1.starts_with("HTTP/1.1 401"));

    // Authorized request succeeds with 200
    let mut s2 = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    let req2 = format!(
        "GET /status HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {}\r\nConnection: close\r\n\r\n",
        bridge.token()
    );
    s2.write_all(req2.as_bytes()).unwrap();
    let mut r2 = String::new();
    s2.read_to_string(&mut r2).unwrap();
    assert!(r2.starts_with("HTTP/1.1 200"));
    assert!(r2.contains("ideal-antigravity"));

    // Plugin sidecar proxy test
    let sidecar = TcpListener::bind("127.0.0.1:0").unwrap();
    let sidecar_port = sidecar.local_addr().unwrap().port();
    let t = std::thread::spawn(move || {
        let (mut s, _) = sidecar.accept().unwrap();
        let mut b = [0u8; 1024];
        let _ = s.read(&mut b);
        s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 13\r\nConnection: close\r\n\r\n<h1>MCP!</h1>")
            .unwrap();
    });

    let mut auth_map = HashMap::new();
    auth_map.insert(
        format!("http://127.0.0.1:{sidecar_port}"),
        "keenable-ui".to_string(),
    );
    bridge.update_plugin_authorities(auth_map);
    let resp = bridge.proxy_plugin_request("plugin://keenable-ui/index.html", "GET");
    t.join().unwrap();
    assert_eq!(resp.status, 200);
    assert_eq!(resp.body, b"<h1>MCP!</h1>");
}

// =========================================================================
// STAGE 2: Streaming Range 206, Token/mtime validation, Metadata, Hooks
// =========================================================================

#[test]
fn stage2_streaming_range_206_tokens_and_mtime_invalidation() {
    let root = temp_test_dir("streaming");
    let media_file = root.join("sample.mp4");
    let payload: Vec<u8> = (0..1024).map(|i| (i % 251) as u8).collect();
    fs::write(&media_file, &payload).unwrap();

    let reg = StreamingRegistry::new(Duration::from_secs(60));
    let minted = reg.mint(StreamKind::LocalPreview, &media_file).unwrap();
    assert_eq!(MAX_UNRANGED_BYTES, 100 * 1024 * 1024);
    assert!(minted.scheme_url.starts_with("agy-local-preview://file/"));
    #[cfg(windows)]
    assert!(minted
        .url
        .starts_with("http://agy-local-preview.localhost/file/"));
    #[cfg(not(windows))]
    assert_eq!(minted.url, minted.scheme_url);

    // Valid partial range 206 via platform URL, canonical scheme_url, and wry-rewritten localhost form
    let wry_rewritten = format!(
        "agy-local-preview://localhost/file/{}/sample.mp4",
        minted.token
    );
    for req_uri in [&minted.url, &minted.scheme_url, &wry_rewritten] {
        let r1 = reg.handle_request(
            StreamKind::LocalPreview,
            req_uri,
            "GET",
            Some("bytes=100-199"),
        );
        assert_eq!(r1.status, 206);
        assert_eq!(r1.body, &payload[100..200]);
        assert!(r1
            .headers
            .iter()
            .any(|(k, v)| k == "Content-Range" && v == "bytes 100-199/1024"));
    }

    // Suffix range 206 (last 32 bytes)
    let r2 = reg.handle_request(
        StreamKind::LocalPreview,
        &minted.url,
        "GET",
        Some("bytes=-32"),
    );
    assert_eq!(r2.status, 206);
    assert_eq!(r2.body, &payload[992..1024]);

    // Out-of-bounds range -> 416
    let r_oob = reg.handle_request(
        StreamKind::LocalPreview,
        &minted.url,
        "GET",
        Some("bytes=5000-6000"),
    );
    assert_eq!(r_oob.status, 416);

    // Cross-scheme misuse (LocalPreview token accessed via Media scheme in both forms) -> 403
    let bad_scheme_url = minted
        .scheme_url
        .replace("agy-local-preview://", "agy-media://");
    let r_cross = reg.handle_request(StreamKind::Media, &bad_scheme_url, "GET", None);
    assert_eq!(r_cross.status, 403);
    let bad_http_url = minted
        .url
        .replace("agy-local-preview.localhost", "agy-media.localhost");
    let r_cross_http = reg.handle_request(StreamKind::Media, &bad_http_url, "GET", None);
    assert_eq!(r_cross_http.status, 403);

    // Mutating file triggers 409 Conflict unless allow_stale=1
    let mut mutated = payload.clone();
    mutated.extend_from_slice(b"EXTRA_BYTES");
    fs::write(&media_file, &mutated).unwrap();
    let r_conflict = reg.handle_request(StreamKind::LocalPreview, &minted.url, "GET", None);
    assert_eq!(r_conflict.status, 409);

    let r_allow_stale = reg.handle_request(
        StreamKind::LocalPreview,
        &format!("{}?allow_stale=1", minted.url),
        "GET",
        Some("bytes=0-15"),
    );
    assert_eq!(r_allow_stale.status, 206);
    assert_eq!(r_allow_stale.body.len(), 16);

    // Revocation -> 403
    assert!(reg.revoke(&minted.token));
    let r_revoked = reg.handle_request(StreamKind::LocalPreview, &minted.url, "GET", None);
    assert_eq!(r_revoked.status, 403);

    // Expired TTL -> 410 Gone
    let short_reg = StreamingRegistry::new(Duration::from_millis(1));
    let m2 = short_reg.mint(StreamKind::Media, &media_file).unwrap();
    std::thread::sleep(Duration::from_millis(15));
    let r_exp = short_reg.handle_request(StreamKind::Media, &m2.url, "GET", None);
    assert_eq!(r_exp.status, 410);

    // Empty 0-byte file edge case
    let empty_file = root.join("empty.txt");
    fs::write(&empty_file, b"").unwrap();
    let m_empty = reg.mint(StreamKind::LocalPreview, &empty_file).unwrap();
    assert_eq!(
        reg.handle_request(StreamKind::LocalPreview, &m_empty.url, "GET", None)
            .status,
        200
    );
    assert_eq!(
        reg.handle_request(
            StreamKind::LocalPreview,
            &m_empty.url,
            "GET",
            Some("bytes=0-0")
        )
        .status,
        416
    );
    assert_eq!(parse_byte_range("bytes=10-5", 100), None);
    assert_eq!(parse_byte_range("bytes=0-1,2-3", 100), None);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn stage2_metadata_prober_png_wav_mp4_and_binary_detection() {
    let root = temp_test_dir("probe");

    // Minimal valid PNG header (320 x 180)
    let mut png = Vec::new();
    png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    png.extend_from_slice(&13u32.to_be_bytes());
    png.extend_from_slice(b"IHDR");
    png.extend_from_slice(&320u32.to_be_bytes());
    png.extend_from_slice(&180u32.to_be_bytes());
    png.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
    let png_path = root.join("hero.png");
    fs::write(&png_path, &png).unwrap();
    let p_png = probe_file_metadata(&png_path).unwrap();
    assert_eq!(p_png.width, Some(320));
    assert_eq!(p_png.height, Some(180));
    assert!(p_png.is_binary);
    assert_eq!(p_png.mime, "image/png");

    // Minimal WAV header (byteRate = 176400, dataSize = 352800 => 2.0s)
    let mut wav = Vec::new();
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&36u32.to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&2u16.to_le_bytes()); // stereo
    wav.extend_from_slice(&44100u32.to_le_bytes());
    wav.extend_from_slice(&176400u32.to_le_bytes()); // byte rate
    wav.extend_from_slice(&4u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&352800u32.to_le_bytes());
    let wav_path = root.join("clip.wav");
    fs::write(&wav_path, &wav).unwrap();
    let p_wav = probe_file_metadata(&wav_path).unwrap();
    assert!((p_wav.duration_secs.unwrap() - 2.0).abs() < 0.01);

    // Minimal MP4 moov/mvhd v0 (timescale=1000, duration=4500 => 4.5s)
    let mut mvhd_payload = vec![0u8; 24];
    mvhd_payload[12..16].copy_from_slice(&1000u32.to_be_bytes());
    mvhd_payload[16..20].copy_from_slice(&4500u32.to_be_bytes());
    let mvhd_sz = (8 + mvhd_payload.len()) as u32;
    let moov_sz = 8 + mvhd_sz;
    let mut mp4 = Vec::new();
    mp4.extend_from_slice(&moov_sz.to_be_bytes());
    mp4.extend_from_slice(b"moov");
    mp4.extend_from_slice(&mvhd_sz.to_be_bytes());
    mp4.extend_from_slice(b"mvhd");
    mp4.extend_from_slice(&mvhd_payload);
    let mp4_path = root.join("video.mp4");
    fs::write(&mp4_path, &mp4).unwrap();
    let p_mp4 = probe_file_metadata(&mp4_path).unwrap();
    assert!((p_mp4.duration_secs.unwrap() - 4.5).abs() < 0.01);

    // Plain UTF-8 source text
    let rs_path = root.join("hello.rs");
    fs::write(&rs_path, "fn main() { println!(\"hi\"); }\n").unwrap();
    let p_rs = probe_file_metadata(&rs_path).unwrap();
    assert!(!p_rs.is_binary);
    assert!(!p_rs.over_20mb);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn stage2_structural_hooks_are_independent_of_minified_names() {
    let (h_html, ok_h) = hook_index_html("<html><head></head><body></body></html>");
    assert!(ok_h);
    assert!(h_html.contains("ideal-antigravity-host"));

    // Completely different minified identifier names (foo, bar, baz, q9) + `else` branch + nested template
    let renamed_preview = r#"async function Q99(uVar,fsVar,optVar){if(stVar&&stVar.size>limVar)return{type:"error",error:`File exceeds the ${limVar/1048576}MB display limit (${`${Math.ceil(stVar.size/1048576)}MB`})`};else return null;}"#;
    let (out_p, ok_p) = hook_large_file_preview_js(renamed_preview);
    assert!(ok_p);
    assert!(
        out_p.contains("resolveLargeFilePreview?.(uVar,stVar)"),
        "expected optional-chained single-statement preview hook: {out_p}"
    );
    assert!(
        !out_p.contains("};else"),
        "hook must remain single return statement before `else`: {out_p}"
    );

    let renamed_sub = r#"function ZZZ(stX,catY,metaZ=pick(stX?.trajectorySlice?.generatorMetadatasInSlice),flagW=!1){var m=metaZ?.plannerConfig?.modelName;stX=metaZ?.metadata?.case==="chatModel"?metaZ.metadata.value.model:void 0;catY=void 0;var g=metaZ?.plannerConfig?.planModel;return{modelName:m,modelLabel:g}}"#;
    let (out_s, ok_s) = hook_subagent_model_resolver_js(renamed_sub);
    assert!(ok_s);
    assert!(
        out_s.contains("const __idealSt=stX,__idealCat=catY,__idealMeta=metaZ;"),
        "hook must snapshot original params before body reassignment: {out_s}"
    );
    assert!(
        out_s.contains(
            "return((__idealRes)=>globalThis.__IDEAL_AGY_UI__?.annotateSubagentModel?.(__idealRes,__idealSt,__idealCat,__idealMeta)??__idealRes)({modelName:m,modelLabel:g})"
        ),
        "hook must evaluate original return object strictly once: {out_s}"
    );

    // Verify subagent_badges.js keeps clean modelLabel without concatenating ≠/↻ into it
    let badges_js = resolve_lazy_module_source("subagent_badges").unwrap();
    assert!(badges_js.contains("modelLabel: cleanModelLabel"));
    assert!(!badges_js.contains("modelLabel: `${actualLabel"));

    // Verify patched vendor/wry never defines non-configurable `window.ipc` (collides with main.js)
    let wry_mod = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("vendor")
            .join("wry")
            .join("src")
            .join("webview2")
            .join("mod.rs"),
    )
    .expect("vendor/wry/src/webview2/mod.rs must exist");
    assert!(wry_mod.contains("window, '__ideal_wry_ipc'"));
    assert!(!wry_mod.contains("window, 'ipc'"));

    // Verify bridge_preload.js avoids `new Function` (CSP-safe host-side injection),
    // binds `fetch` to `window` (prevents strict-mode Illegal invocation), enables exact
    // native Antigravity customWindowControls, and contains ZERO invented color theme overrides.
    assert!(!BRIDGE_PRELOAD_JS.contains("new Function("));
    assert!(BRIDGE_PRELOAD_JS.contains("window.fetch.bind(window)"));
    assert!(BRIDGE_PRELOAD_JS.contains("customWindowControls: true"));
    assert!(BRIDGE_PRELOAD_JS.contains("window:start-drag"));
    assert!(BRIDGE_PRELOAD_JS.contains("window:start-resize"));
    assert!(BRIDGE_PRELOAD_JS.contains("ideal-agy-titlebar-actions"));
    assert!(BRIDGE_PRELOAD_JS.contains("ideal-agy-studio-trigger"));
    assert!(BRIDGE_PRELOAD_JS.contains("ideal-agy-lang-toggle"));
    assert!(BRIDGE_PRELOAD_JS.contains("toggleLanguage"));
    assert!(!BRIDGE_PRELOAD_JS.contains("THEME_TOKENS"));
    assert!(BRIDGE_PRELOAD_JS.contains("color-mix(in srgb,"));

    // Verify redesigned Studio uses Antigravity neutral graphite palette (zero cyan/navy slop)
    let studio_js = resolve_lazy_module_source("studio_panel").unwrap();
    assert!(studio_js.contains("ideal:get-protocol-status"));
    assert!(studio_js.contains("ideal:set-protocol-handler"));
    assert!(!studio_js.contains("#38bdf8"));
    assert!(!studio_js.contains("#0f1420"));

    // Verify OAuth antigravity:// protocol formatting/parsing & multi-size assets/app.ico parser
    let sample_exe = Path::new(r"C:\Users\Test\IdealAntigravity.exe");
    let cmd = format_protocol_open_command(sample_exe);
    assert_eq!(cmd, r#""C:\Users\Test\IdealAntigravity.exe" "%1""#);
    assert_eq!(
        parse_protocol_exe_path(&cmd),
        Some(sample_exe.to_path_buf())
    );
    assert_eq!(parse_protocol_exe_path(""), None);
    let ico_bytes = fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/app.ico")).unwrap();
    let ico_16 = select_ico_entry_bytes(&ico_bytes, 16).expect("16px icon entry");
    let ico_48 = select_ico_entry_bytes(&ico_bytes, 48).expect("48px icon entry");
    assert!(ico_16.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert!(ico_48.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert!(ideal_antigravity::storage::IdealSettings::default().register_protocol_handler);

    // Verify default language is RU and lazy i18n_ru bundles the full MIT dictionary + dynamic rules
    assert_eq!(
        ideal_antigravity::storage::IdealSettings::default().language,
        "ru"
    );
    let i18n_injected = build_host_module_injection_script(
        "i18n_ru",
        resolve_lazy_module_source("i18n_ru").unwrap(),
    );
    assert!(i18n_injected.contains("__IDEAL_RU_DICT__"));
    assert!(i18n_injected.contains("__IDEAL_RU_DYN__"));
    assert!(i18n_injected.contains("applyDynamicRules"));
    assert!(i18n_injected.len() > 450_000);

    // Unrecognized JS falls back safely without modifying content
    let unknown = "console.log('completely unrelated bundle');";
    let (out_u, ok_u) = hook_subagent_model_resolver_js(unknown);
    assert!(!ok_u);
    assert_eq!(out_u, unknown);
}

// =========================================================================
// STAGE 3: Zero-Overhead Preload, Settings, Storage, Drafts, ZIP, Stats
// =========================================================================

#[test]
fn stage3_lazy_modules_storage_drafts_zip_and_analytics() {
    // Zero-overhead check: startup preload must stay compact (<30 KB, no 4 MB monolith)
    assert!(
        BRIDGE_PRELOAD_JS.len() < 30 * 1024,
        "Preload grew too large: {} bytes",
        BRIDGE_PRELOAD_JS.len()
    );
    for mod_name in [
        "skvoza_files",
        "subagent_badges",
        "profile_analytics",
        "i18n_ru",
        "studio_panel",
        "hud_telemetry",
        "seasonal_fx",
        "launcher_updater",
    ] {
        let src = resolve_lazy_module_source(mod_name).expect("lazy module must exist");
        assert!(
            src.contains("dispose"),
            "module `{mod_name}` must implement clean dispose()"
        );
    }
    assert!(resolve_lazy_module_source("music_player").is_none());
    assert!(!resolve_lazy_module_source("studio_panel")
        .unwrap()
        .contains("Музыкальный плеер"));
    let skvoza_js = resolve_lazy_module_source("skvoza_files").unwrap();
    assert!(skvoza_js.contains("onSubagentMediaClick"));
    assert!(skvoza_js.contains("Открыть в боковой панели"));
    assert!(skvoza_js.contains("'[data-uri]'"));
    assert!(skvoza_js.contains("ideal-file-context-menu"));
    assert!(!skvoza_js.contains("#38bdf8"));
    let sub_js = resolve_lazy_module_source("subagent_badges").unwrap();
    assert!(sub_js.contains("ideal:get-cascade-models"));
    assert!(sub_js.contains("Модель не указана"));
    assert!(resolve_lazy_module_source("nonexistent_module").is_none());

    let root = temp_test_dir("stage3");

    // Settings defaults (all optional heavy features OFF by default!) + clamping + presets
    let settings_store = SettingsStore::open(root.join("settings.json"));
    let def = settings_store.get();
    assert_eq!(def.language, "ru");
    assert_eq!(def.theme, "stock");
    assert_eq!(def.ui_style, "stock");
    assert!(!def.hud_enabled);
    assert_eq!(def.seasonal_fx, "off");

    let i18n_injected = build_host_module_injection_script(
        "i18n_ru",
        resolve_lazy_module_source("i18n_ru").unwrap(),
    );
    assert!(i18n_injected.contains("__IDEAL_RU_DICT__"));
    assert!(i18n_injected.contains("__IDEAL_RU_DYN__"));
    assert!(i18n_injected.len() > 400_000);
    assert!(BRIDGE_PRELOAD_JS.contains("ideal-agy-lang-toggle"));
    assert!(BRIDGE_PRELOAD_JS.contains("toggleLanguage"));

    let updated = settings_store
        .update_patch(json!({
            "theme": "nord",
            "language": "ru",
            "fontSize": 99,
            "wallpaperOpacity": 5.0,
            "seasonalFx": "snow"
        }))
        .unwrap();
    assert_eq!(updated.theme, "nord");
    assert_eq!(updated.language, "ru");
    assert_eq!(updated.font_size, 24);
    assert!((updated.wallpaper_opacity - 0.95).abs() < 0.001);
    let with_preset = settings_store.save_preset("Winter Nord").unwrap();
    assert!(with_preset.presets.contains_key("Winter Nord"));

    // NativeStorage atomic persistence + null delete + size cap
    let ns = NativeStorage::open_with_limit(root.join("storage.json"), 512);
    let mut changes = Map::new();
    changes.insert("k1".into(), json!("v1"));
    changes.insert("k2".into(), json!(42));
    ns.update_items(changes).unwrap();
    assert_eq!(ns.get_items().get("k1"), Some(&json!("v1")));

    let mut del = Map::new();
    del.insert("k1".into(), json!(null));
    ns.update_items(del).unwrap();
    assert!(!ns.get_items().contains_key("k1"));

    let mut huge = Map::new();
    huge.insert("big".into(), json!("x".repeat(2000)));
    assert!(ns.update_items(huge).is_err());

    // Per-chat drafts + version history + restore
    let drafts = DraftStore::new(root.join("drafts"));
    drafts.save("conv-1", "First draft").unwrap();
    drafts.save("conv-1", "Second draft").unwrap();
    let rec = drafts.save("conv-1", "Third draft").unwrap();
    assert_eq!(rec.current_text, "Third draft");
    assert_eq!(rec.history.len(), 2);
    let restored = drafts.restore_version("conv-1", 0).unwrap();
    assert_eq!(restored.current_text, "First draft");
    assert_eq!(drafts.list_all().len(), 1);

    // Pure-Rust ZIP chat export
    let zip_path = root.join("export.zip");
    let export_size = export_chats_to_zip(
        &[ExportChatBundle {
            chat_id: "conv-1".into(),
            title: "Rust Rewrite Session".into(),
            messages: vec![
                ExportChatMessage {
                    role: "user".into(),
                    content: "Hello Rust".into(),
                    timestamp: Some("2026-12-12".into()),
                    model: None,
                },
                ExportChatMessage {
                    role: "assistant".into(),
                    content: "Done!".into(),
                    timestamp: None,
                    model: Some("gemini-3-pro".into()),
                },
            ],
            metadata: json!({"source": "test"}),
        }],
        &zip_path,
    )
    .unwrap();
    assert!(export_size > 100);
    let mut zf = zip::ZipArchive::new(File::open(&zip_path).unwrap()).unwrap();
    assert!(zf.by_name("manifest.json").is_ok());
    assert!(zf.by_name("001-Rust-Rewrite-Session.md").is_ok());
    assert!(zf.by_name("001-Rust-Rewrite-Session.json").is_ok());

    // Activity/sessions/tokens dashboard scanner
    let fake_gemini = root.join(".gemini");
    fs::create_dir_all(fake_gemini.join("config/skills/demo-skill")).unwrap();
    fs::write(
        fake_gemini.join("config/skills/demo-skill/SKILL.md"),
        "# skill",
    )
    .unwrap();
    fs::create_dir_all(fake_gemini.join("antigravity/brain/sess-1")).unwrap();
    fs::write(
        fake_gemini.join("antigravity/brain/sess-1/plan.md"),
        "hello world ".repeat(40),
    )
    .unwrap();
    let stats = scan_activity_stats(
        &fake_gemini,
        &root.join("drafts"),
        &LiveTelemetry {
            live_tps: 84.5,
            live_session_tokens: 1200,
            quota_remaining_pct: Some(78.0),
            last_model: Some("test".into()),
        },
    );
    assert_eq!(stats.installed_skills, 1);
    assert_eq!(stats.brain_sessions, 1);
    assert_eq!(stats.active_drafts, 1);
    assert!(stats.estimated_tokens_total >= 1200);

    // Codex-style profile activity scanner & subagent cascade model resolver
    let logs_dir1 = fake_gemini.join("antigravity/brain/sess-1/.system_generated/logs");
    let logs_dir2 = fake_gemini.join("antigravity/brain/sub-agent-2/.system_generated/logs");
    fs::create_dir_all(&logs_dir1).unwrap();
    fs::create_dir_all(&logs_dir2).unwrap();
    let today_day = (ideal_antigravity::storage::now_millis() / 1000) as i64 / 86_400;
    let d_today = ideal_antigravity::storage::format_civil_from_days(today_day);
    let d_yest = ideal_antigravity::storage::format_civil_from_days(today_day - 1);
    let t1 = format!(
        "{{\"type\":\"PLANNER_RESPONSE\",\"created_at\":\"{d_yest}T10:00:00Z\",\"model\":\"gemini-4-neon-xhigh\",\"input_tokens\":1000,\"cache_read_tokens\":500,\"output_tokens\":250,\"tool_calls\":[{{\"name\":\"read_file\",\"args\":{{\"Path\":\"\\\"C:\\\\\\\\skills\\\\\\\\unslop\\\\\\\\SKILL.md\\\"\"}}}},{{\"name\":\"call_mcp_tool\",\"args\":{{\"ServerName\":\"\\\"keenable\\\"\"}}}}]}}\n\
         {{\"type\":\"PLANNER_RESPONSE\",\"created_at\":\"{d_yest}T10:15:00Z\",\"model\":\"gemini-4-neon-xhigh\",\"input_tokens\":2000,\"cache_read_tokens\":0,\"output_tokens\":500,\"tool_calls\":[]}}\n"
    );
    let t2 = format!(
        "{{\"type\":\"PLANNER_RESPONSE\",\"created_at\":\"{d_today}T12:00:00Z\",\"model\":\"gemini-4-hydrogen-tiered-high\",\"input_tokens\":400,\"cache_read_tokens\":0,\"output_tokens\":100,\"tool_calls\":[]}}\n\
         {{\"type\":\"PLANNER_RESPONSE\",\"created_at\":\"{d_today}T12:05:00Z\",\"model\":\"claude-sonnet-4-high\",\"input_tokens\":600,\"cache_read_tokens\":0,\"output_tokens\":200,\"tool_calls\":[]}}\n"
    );
    fs::write(logs_dir1.join("transcript.jsonl"), t1).unwrap();
    fs::write(logs_dir2.join("transcript.jsonl"), t2).unwrap();

    let prof = scan_profile_activity(&fake_gemini);
    assert_eq!(prof.lifetime_tokens, 5550);
    assert_eq!(prof.peak_tokens, 4250);
    assert_eq!(prof.longest_task_secs, 900);
    assert_eq!(prof.current_streak_days, 2);
    assert_eq!(prof.longest_streak_days, 2);
    assert_eq!(prof.skills_explored, 1);
    assert_eq!(prof.total_skills_used, 1);
    assert_eq!(prof.total_threads, 2);
    assert_eq!(prof.daily_activity.len(), 52 * 7);
    assert_eq!(prof.top_plugins.len(), 1);
    assert_eq!(prof.top_plugins[0].name, "keenable");
    assert_eq!(prof.top_plugins[0].calls, 1);

    let models_map = resolve_cascade_models(
        &fake_gemini,
        &["sub-agent-2".to_string(), "../evil".to_string()],
    );
    assert!(!models_map.contains_key("../evil"));
    let sub_m = models_map
        .get("sub-agent-2")
        .expect("subagent cascade model resolved");
    assert!(sub_m.switched_during_run);
    assert_eq!(sub_m.family, "claude");
    assert_eq!(
        format_friendly_model_label("gemini-4-hydrogen-tiered-high"),
        "Gemini 4 Hydrogen (High)"
    );

    let _ = fs::remove_dir_all(&root);
}

// =========================================================================
// STAGE 4: WCV Browser, Script Jail, Computer Use, WSL/SSH, Chrome Cookies, Safety
// =========================================================================

#[test]
fn stage4_wcv_script_jail_remote_env_and_ipc_security_boundary() {
    // Hotkey parser edge cases
    assert!(parse_hotkey_combo("Alt+Shift+A").is_some());
    assert!(parse_hotkey_combo("Ctrl+F12").is_some());
    assert!(parse_hotkey_combo("A").is_none()); // missing modifier

    // WCV browser manager
    let wcv = WcvBrowserManager::new(PathBuf::from("C:\\Downloads"));
    assert!(WcvBrowserManager::is_valid_partition(
        "persist:hub-browser-main_1"
    ));
    assert!(!WcvBrowserManager::is_valid_partition(
        "persist:evil/../../etc"
    ));
    let acq = wcv.acquire(&json!({"tabKey": "tab1", "url": "https://example.com"}));
    assert_eq!(acq["ok"], json!(true));
    assert_eq!(
        wcv.show(
            "tab1",
            CssBounds {
                x: 0.0,
                y: 0.0,
                width: 800.0,
                height: 600.0
            }
        )["ok"],
        json!(true)
    );
    assert_eq!(
        wcv.navigate("tab1", "javascript:alert(1)")["ok"],
        json!(false)
    );
    assert_eq!(
        wcv.navigate("tab1", "https://rust-lang.org")["ok"],
        json!(true)
    );
    assert_eq!(
        wcv.elevate("tab1", "user-click", true)["zOrder"],
        json!("elevated")
    );
    assert_eq!(wcv.demote("tab1")["zOrder"], json!("demoted"));
    wcv.store_imported_cookies(
        "persist:hub-browser-main_1",
        vec![StoredCookie {
            domain: ".github.com".into(),
            name: "session".into(),
            value: "abc".into(),
            path: "/".into(),
            secure: true,
            http_only: true,
            expires_utc: None,
        }],
    );
    assert_eq!(
        wcv.list_cookie_sites("persist:hub-browser-main_1")[0]["site"],
        json!("github.com")
    );
    assert_eq!(
        wcv.clear_cookies_for_site("persist:hub-browser-main_1", "github.com")["removed"],
        json!(1)
    );
    assert_eq!(wcv.dispose("tab1")["ok"], json!(true));
    assert_eq!(wcv.tab_count(), 0);

    // Script jail policy checks
    let jail = ScriptJailManager::new();
    assert_eq!(jail.warm()["protocol"], json!(2));
    assert_eq!(
        jail.run(ScriptJailRequest {
            jail_id: Some("j1".into()),
            code: "1 + 1".into(),
            timeout_ms: Some(1000),
            args: json!(null),
        })["ok"],
        json!(true)
    );
    jail.set_policy(ScriptJailPolicy {
        max_script_bytes: 8,
        ..Default::default()
    });
    assert_eq!(
        jail.run(ScriptJailRequest {
            jail_id: None,
            code: "console.log('too big')".into(),
            timeout_ms: None,
            args: json!(null),
        })["ok"],
        json!(false)
    );

    // WSL UTF-16LE decoder & SSH config parser
    let utf16_wsl: Vec<u8> = "Ubuntu-24.04\r\nDebian\r\n"
        .encode_utf16()
        .flat_map(|u| u.to_le_bytes())
        .collect();
    assert_eq!(
        decode_wsl_output(&utf16_wsl),
        vec!["Ubuntu-24.04", "Debian"]
    );

    let ssh_cfg = r#"
        Host *
            ServerAliveInterval 60
        Host devbox prod-eu
            HostName 10.0.0.5
            User kirill
            Port 2222
    "#;
    let hosts = parse_ssh_config(ssh_cfg);
    assert_eq!(hosts.len(), 2);
    assert_eq!(hosts[0].alias, "devbox");
    assert_eq!(hosts[0].port, Some(2222));
    assert!(is_valid_ssh_destination("kirill@10.0.0.5"));
    assert!(!is_valid_ssh_destination("-oProxyCommand=calc.exe"));

    // Remote SSH window IPC restriction enforcement
    let root = temp_test_dir("ipc_remote");
    let paths = AppPaths::from_roots(root.join("data"), root.join(".gemini"));
    paths.ensure_dirs().unwrap();
    let bridge = Arc::new(HostBridgeServer::start().unwrap());
    let state = AppState::new(paths, None, bridge);

    assert!(is_channel_allowed_for_remote_window("storage:get-items"));
    assert!(!is_channel_allowed_for_remote_window(
        "import-chrome-cookies-for-site"
    ));

    let allowed = state.handle_ipc(
        IpcEnvelope {
            id: 1,
            channel: "storage:get-items".into(),
            args: vec![],
        },
        true,
    );
    assert!(allowed.error.is_none());

    let blocked = state.handle_ipc(
        IpcEnvelope {
            id: 2,
            channel: "import-chrome-cookies-for-site".into(),
            args: vec![],
        },
        true,
    );
    assert!(blocked.error.is_some());

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn stage4_chrome_cookie_aes256_gcm_and_pure_rust_sqlite_reader() {
    // 1. AES-256-GCM v10 decryption roundtrip
    let key = [0x42u8; 32];
    let nonce_bytes = [0x11u8; 12];
    let cipher = Aes256Gcm::new_from_slice(&key).unwrap();
    let ct = cipher
        .encrypt(
            Nonce::from_slice(&nonce_bytes),
            b"secret_cookie_val".as_ref(),
        )
        .unwrap();
    let mut blob = Vec::new();
    blob.extend_from_slice(b"v10");
    blob.extend_from_slice(&nonce_bytes);
    blob.extend_from_slice(&ct);
    let plain = decrypt_chrome_cookie_value(&blob, Some(&key)).unwrap();
    assert_eq!(plain, "secret_cookie_val");

    // 2. Build a minimal 2-page valid SQLite3 database in pure Rust and verify our B-tree reader
    let db = build_minimal_sqlite_cookies_db(".example.org", "sid", "plain_val_123", &blob);
    let rows = read_sqlite_cookies_table(&db).expect("parse SQLite3 cookies table");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].host_key, ".example.org");
    assert_eq!(rows[0].name, "sid");
    assert_eq!(rows[0].plain_value, "plain_val_123");
    assert_eq!(rows[0].encrypted_value, blob);
    assert!(rows[0].is_secure);
    assert!(rows[0].is_httponly);
}

// =========================================================================
// REGRESSION TESTS: Audit fixes (plugin://, chunked, CUA, EcoQoS, WSL, WAL)
// =========================================================================

#[test]
fn regression_plugin_uri_parsing_chunked_decoding_and_custom_scheme_rewrite() {
    // 1. plugin:// URI parser across all WebView2 / wry rewrite forms
    assert_eq!(
        parse_plugin_request_uri("plugin://keenable-ui/index.html?v=2"),
        Some(("keenable-ui".into(), "/index.html?v=2".into()))
    );
    assert_eq!(
        parse_plugin_request_uri("plugin://localhost/keenable-ui/assets/app.js?x=1"),
        Some(("keenable-ui".into(), "/assets/app.js?x=1".into()))
    );
    assert_eq!(
        parse_plugin_request_uri("http://plugin.localhost/keenable-ui/api/ping"),
        Some(("keenable-ui".into(), "/api/ping".into()))
    );
    assert_eq!(
        parse_plugin_request_uri("http://plugin.keenable-ui/status"),
        Some(("keenable-ui".into(), "/status".into()))
    );
    assert_eq!(parse_plugin_request_uri("plugin://localhost/"), None);
    assert_eq!(parse_plugin_request_uri("https://example.com/foo"), None);

    // 2. Consistent WebView2 custom-scheme rewriting
    assert_eq!(
        rewrite_custom_scheme_url_for_webview2("plugin://keenable-ui/index.html?a=1"),
        "http://plugin.localhost/keenable-ui/index.html?a=1"
    );
    assert_eq!(
        rewrite_custom_scheme_url_for_webview2("plugin://localhost/keenable-ui/index.html"),
        "http://plugin.localhost/keenable-ui/index.html"
    );
    assert_eq!(
        rewrite_custom_scheme_url_for_webview2("agy-local-preview://file/abc123/pic.png"),
        "http://agy-local-preview.localhost/file/abc123/pic.png"
    );
    assert_eq!(
        rewrite_custom_scheme_url_for_webview2("agy-media://localhost/file/abc123/song.mp3"),
        "http://agy-media.localhost/file/abc123/song.mp3"
    );
    assert_eq!(
        rewrite_custom_scheme_url_for_webview2("https://example.com/page"),
        "https://example.com/page"
    );

    // 3. Binary-safe HTTP chunked transfer encoding decoder (including trailers & missing terminator)
    let chunked = b"5;ext=1\r\nHello\r\n7\r\n, \x00Rust\r\n0\r\nX-Trailer: ok\r\n\r\n";
    let decoded = decode_chunked_body(chunked).expect("decode valid chunked body with trailer");
    assert_eq!(decoded, b"Hello, \x00Rust");
    assert!(decode_chunked_body(b"ZZ\r\nbad\r\n").is_err());
    assert!(decode_chunked_body(b"10\r\ntruncated").is_err());
    assert!(
        decode_chunked_body(b"4\r\nTest\r\n0\r\n").is_err(),
        "missing final CRLF after 0-chunk must be rejected per RFC 9112"
    );

    // 4. End-to-end HostBridge proxy: keep-alive chunked response WITHOUT TCP EOF must return
    //    immediately (never stall 10s), AND Referer-based root-relative asset routing must work.
    let bridge = HostBridgeServer::start().expect("start bridge");
    let sidecar = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = sidecar.local_addr().unwrap().port();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let srv = std::thread::spawn(move || {
        // Request 1: chunked keep-alive (socket deliberately held open until proxy returns!)
        let (mut s1, _) = sidecar.accept().unwrap();
        let mut buf = [0u8; 1024];
        let n = s1.read(&mut buf).unwrap();
        let req1 = String::from_utf8_lossy(&buf[..n]);
        assert!(req1.starts_with("GET /ui/view?tab=1 HTTP/1.1"));
        s1.write_all(
            b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nTransfer-Encoding: chunked\r\n\r\n\
              4\r\n<b>O\r\n5\r\nK</b>\r\n0\r\n\r\n",
        )
        .unwrap();
        s1.flush().unwrap();
        let _ = release_rx.recv_timeout(Duration::from_secs(5));
        drop(s1);

        // Request 2: root-relative asset resolved via Referer (`plugin://localhost/assets/app.js`)
        let (mut s2, _) = sidecar.accept().unwrap();
        let n2 = s2.read(&mut buf).unwrap();
        let req2 = String::from_utf8_lossy(&buf[..n2]);
        assert!(req2.starts_with("GET /assets/app.js HTTP/1.1"));
        s2.write_all(
            b"HTTP/1.1 200 OK\r\nContent-Type: application/javascript\r\nContent-Length: 11\r\n\r\nconsole.log",
        )
        .unwrap();
        s2.flush().unwrap();
    });
    let mut auth = HashMap::new();
    auth.insert(format!("http://127.0.0.1:{port}"), "mcp-ui".into());
    bridge.update_plugin_authorities(auth);

    let t0 = std::time::Instant::now();
    let resp = bridge.proxy_plugin_request("plugin://localhost/mcp-ui/ui/view?tab=1", "GET");
    let elapsed = t0.elapsed();
    let _ = release_tx.send(());
    assert!(
        elapsed < Duration::from_secs(2),
        "Keep-alive chunked proxy stalled waiting for EOF: {elapsed:?}"
    );
    assert_eq!(resp.status, 200);
    assert_eq!(resp.body, b"<b>OK</b>");
    assert!(!resp
        .headers
        .iter()
        .any(|(k, _)| k.eq_ignore_ascii_case("transfer-encoding")));
    assert!(resp
        .headers
        .iter()
        .any(|(k, v)| k.eq_ignore_ascii_case("content-length") && v == "9"));

    let resp_ref = bridge.proxy_plugin_request_full(
        "plugin://localhost/assets/app.js",
        "GET",
        &[(
            "Referer".into(),
            "http://plugin.localhost/mcp-ui/ui/view".into(),
        )],
        &[],
    );
    srv.join().unwrap();
    assert_eq!(resp_ref.status, 200);
    assert_eq!(resp_ref.body, b"console.log");

    // 5. Fragmented TCP headers on HostBridge loopback endpoint must still succeed with 200
    let bridge_url = url::Url::parse(&bridge.url()).unwrap();
    let mut frag = std::net::TcpStream::connect(("127.0.0.1", bridge_url.port().unwrap())).unwrap();
    frag.write_all(b"GET /status HTTP/1.1\r\nHost: 127.0.0.1\r\n")
        .unwrap();
    frag.flush().unwrap();
    std::thread::sleep(Duration::from_millis(20));
    frag.write_all(
        format!(
            "Authorization: Bearer {}\r\nConnection: close\r\n\r\n",
            bridge.token()
        )
        .as_bytes(),
    )
    .unwrap();
    let mut frag_resp = String::new();
    frag.read_to_string(&mut frag_resp).unwrap();
    assert!(frag_resp.starts_with("HTTP/1.1 200"));
}

#[test]
fn regression_computer_use_json_lines_daemon_non_blocking() {
    // Missing helper must return cleanly and instantly without hanging
    let missing = ComputerUseManager::new(Some(PathBuf::from("C:\\nonexistent\\agy-helper.exe")));
    let p_miss = missing.probe_permissions();
    assert!(!p_miss.helper_available);
    assert!(!p_miss.checked);

    // Helper binary that exits immediately without emitting `ready` must fail ensure_helper_running
    #[cfg(windows)]
    {
        let fast_exit =
            ComputerUseManager::new(Some(PathBuf::from(r"C:\Windows\System32\where.exe")));
        assert!(
            fast_exit.ensure_helper_running().is_err(),
            "prematurely exiting helper must not be reported ready"
        );
        assert!(!fast_exit.is_helper_running());
    }

    // If Google Antigravity is installed on this host, verify live persistent JSON-lines RPC probe
    // AND confirm teardown ops (`stop_all`, `close_preview`, `stop_agent`) NEVER spawn the daemon.
    if let Some(install) = discover_antigravity_install(None) {
        if let Some(helper_bin) = install.desktop_helper_bin {
            let mgr = ComputerUseManager::new(Some(helper_bin));
            assert!(!mgr.is_helper_running());
            let t_stop = std::time::Instant::now();
            let _ = mgr.stop_all();
            let _ = mgr.close_preview("nonexistent");
            let _ = mgr.stop_agent("actor-1");
            assert!(
                !mgr.is_helper_running(),
                "stop_all/close_preview/stop_agent must NOT spawn helper when idle"
            );
            assert!(t_stop.elapsed() < Duration::from_millis(200));

            let t0 = std::time::Instant::now();
            let perms = mgr.probe_permissions();
            assert!(
                t0.elapsed() < Duration::from_secs(5),
                "probe_permissions must not block/hang"
            );
            assert!(perms.helper_available);
            assert!(
                perms.checked,
                "live agy-desktop-helper.exe serve RPC should return grants"
            );
            assert!(mgr.is_helper_running());
            mgr.shutdown_helper();
            assert!(!mgr.is_helper_running());
        }
    }
}

#[test]
fn regression_eco_qos_hotkeys_presets_paths_titlebar_and_visible_chat_zip() {
    let root = temp_test_dir("reg_ipc");
    let paths = AppPaths::from_roots(root.join("data"), root.join(".gemini"));
    paths.ensure_dirs().unwrap();
    let bridge = Arc::new(HostBridgeServer::start().unwrap());
    let state = AppState::new(paths, None, bridge);
    state.wcv.set_default_download_dir(root.join("downloads"));

    let actions = Arc::new(parking_lot::Mutex::new(Vec::<WindowAction>::new()));
    let actions_c = Arc::clone(&actions);
    state.set_window_action_handler(Arc::new(move |act| {
        actions_c.lock().push(act);
    }));

    // 1. EcoQoS must stay OFF while foreground even when ecoQosEnabled == true
    assert!(!state.should_apply_eco_qos());
    let r_upd = state.handle_ipc(
        IpcEnvelope {
            id: 1,
            channel: "ideal:update-settings".into(),
            args: vec![json!({
                "ecoQosEnabled": true,
                "hotkeyToggle": "Ctrl+Alt+A",
                "hotkeyStudio": "Ctrl+Alt+S",
                "theme": "paper"
            })],
        },
        false,
    );
    assert!(r_upd.error.is_none());
    assert!(
        !state.should_apply_eco_qos(),
        "EcoQoS must NEVER throttle active foreground"
    );

    // Must activate ONLY when hidden/minimized in background
    state.set_background_hidden(true);
    assert!(state.should_apply_eco_qos());
    state.set_background_hidden(false);
    assert!(!state.should_apply_eco_qos());

    // Live hotkey re-registration action must have been dispatched
    {
        let acts = actions.lock();
        assert!(acts.iter().any(|a| matches!(
            a,
            WindowAction::SyncHotkeys { toggle, studio }
                if toggle == "Ctrl+Alt+A" && studio == "Ctrl+Alt+S"
        )));
    }

    // Frameless native Antigravity window controls (drag / resize / toggle-maximize)
    actions.lock().clear();
    let _ = state.handle_ipc(
        IpcEnvelope {
            id: 90,
            channel: "window:start-drag".into(),
            args: vec![],
        },
        false,
    );
    let _ = state.handle_ipc(
        IpcEnvelope {
            id: 91,
            channel: "window:start-resize".into(),
            args: vec![json!("SouthEast")],
        },
        false,
    );
    let _ = state.handle_ipc(
        IpcEnvelope {
            id: 92,
            channel: "window:toggle-maximize".into(),
            args: vec![],
        },
        false,
    );
    {
        let acts = actions.lock();
        assert!(acts.iter().any(|a| matches!(a, WindowAction::StartDrag)));
        assert!(acts
            .iter()
            .any(|a| matches!(a, WindowAction::StartResize(d) if d == "SouthEast")));
        assert!(acts
            .iter()
            .any(|a| matches!(a, WindowAction::ToggleMaximize)));
    }

    // Reject invalid global hotkey combos instead of saving broken strings
    assert!(parse_hotkey_combo("Ctrl+F13").is_some());
    assert!(parse_hotkey_combo("Ctrl+A+B").is_none());
    let r_bad_hk = state.handle_ipc(
        IpcEnvelope {
            id: 100,
            channel: "ideal:update-settings".into(),
            args: vec![json!({ "hotkeyToggle": "NotAValidKey" })],
        },
        false,
    );
    assert!(r_bad_hk.error.is_some());
    assert_eq!(state.settings.get().hotkey_toggle, "Ctrl+Alt+A");

    // 2. Titlebar overlay hex luminance detection (#f7f8fa is light, #0c0e14 is dark)
    assert_eq!(is_hex_color_dark("#f7f8fa"), Some(false));
    assert_eq!(is_hex_color_dark("#0c0e14"), Some(true));
    assert_eq!(is_hex_color_dark("#fff"), Some(false));
    actions.lock().clear();
    let r_tb = state.handle_ipc(
        IpcEnvelope {
            id: 2,
            channel: "window:set-title-bar-overlay".into(),
            args: vec![json!({ "color": "#f7f8fa" })],
        },
        false,
    );
    assert_eq!(r_tb.result.unwrap()["dark"], json!(false));
    assert!(actions
        .lock()
        .iter()
        .any(|a| matches!(a, WindowAction::SetDarkTitlebar(false))));

    // 3. Presets save -> change theme -> apply -> delete via IPC
    let _ = state.handle_ipc(
        IpcEnvelope {
            id: 3,
            channel: "ideal:save-preset".into(),
            args: vec![json!("Paper Light")],
        },
        false,
    );
    let _ = state.handle_ipc(
        IpcEnvelope {
            id: 4,
            channel: "ideal:update-settings".into(),
            args: vec![json!({ "theme": "nord" })],
        },
        false,
    );
    assert_eq!(state.settings.get().theme, "nord");
    let r_apply = state.handle_ipc(
        IpcEnvelope {
            id: 5,
            channel: "ideal:apply-preset".into(),
            args: vec![json!("Paper Light")],
        },
        false,
    );
    assert!(r_apply.error.is_none());
    assert_eq!(state.settings.get().theme, "paper");
    let r_del = state.handle_ipc(
        IpcEnvelope {
            id: 6,
            channel: "ideal:delete-preset".into(),
            args: vec![json!("Paper Light")],
        },
        false,
    );
    assert!(r_del.error.is_none());
    assert!(!state.settings.get().presets.contains_key("Paper Light"));

    // 4. Local file path normalization (`/C:/...`, percent-decoded `file://`, UNC, quoted `@"..."`)
    let norm_slash = normalize_local_file_path("/C:/Users/Kirill/demo.mp4");
    assert_eq!(
        norm_slash.to_string_lossy().replace('\\', "/"),
        "C:/Users/Kirill/demo.mp4"
    );
    let norm_uri = normalize_local_file_path(
        "file:///C%3A/Users/%D0%9A%D0%B8%D1%80%D0%B8%D0%BB%D0%BB/My%20Video.mp4",
    );
    assert_eq!(
        norm_uri.to_string_lossy().replace('\\', "/"),
        "C:/Users/Кирилл/My Video.mp4"
    );
    let norm_localhost = normalize_local_file_path("file://localhost/D:/Work/app.rs");
    assert_eq!(
        norm_localhost.to_string_lossy().replace('\\', "/"),
        "D:/Work/app.rs"
    );
    let norm_unc = normalize_local_file_path("file://filesrv/share/a%20b.pdf");
    assert_eq!(norm_unc.to_string_lossy(), r"\\filesrv\share\a b.pdf");
    let norm_enc_drive = normalize_local_file_path("/C%3A/Users/My%20Doc.txt");
    assert_eq!(
        norm_enc_drive.to_string_lossy().replace('\\', "/"),
        "C:/Users/My Doc.txt"
    );
    let norm_squote = normalize_local_file_path("'C:/My Dir/a.txt'");
    assert_eq!(
        norm_squote.to_string_lossy().replace('\\', "/"),
        "C:/My Dir/a.txt"
    );

    // 5. Accurate workspace relative path computation (case-insensitive Windows, `.`/`..`, sibling `../`, UNC)
    assert_eq!(
        compute_relative_display_path(
            Path::new(r"c:\Work\Repo\src\main.rs"),
            Some(Path::new(r"C:/work/repo"))
        ),
        "src/main.rs"
    );
    assert_eq!(
        compute_relative_display_path(
            Path::new(r"C:\Work\Repo\src\..\README.md"),
            Some(Path::new(r"C:\Work\Repo\."))
        ),
        "README.md"
    );
    assert_eq!(
        compute_relative_display_path(
            Path::new(r"C:\Work\Shared\util.rs"),
            Some(Path::new(r"C:\Work\Repo"))
        ),
        "../Shared/util.rs"
    );
    // Cross-share UNC paths must NOT produce bogus relative traversal across shares
    let cross_unc = compute_relative_display_path(
        Path::new(r"\\srv\shareB\file.rs"),
        Some(Path::new(r"\\srv\shareA\repo")),
    );
    assert!(!cross_unc.starts_with(".."));

    // 6. Visible chat serialization into ZIP export
    let r_zip = state.handle_ipc(
        IpcEnvelope {
            id: 7,
            channel: "ideal:export-current-zip".into(),
            args: vec![json!({
                "chatId": "conv-live-42",
                "title": "Visible Chat Export",
                "url": "http://127.0.0.1:50000/",
                "messages": [
                    { "role": "user", "content": "Explain WebView2 EcoQoS" },
                    { "role": "assistant", "content": "EcoQoS throttles background processes only.", "model": "Gemini 3 Pro" }
                ]
            })],
        },
        false,
    );
    assert!(r_zip.error.is_none());
    let zip_path = PathBuf::from(r_zip.result.unwrap()["path"].as_str().unwrap());
    let mut zf = zip::ZipArchive::new(File::open(&zip_path).unwrap()).unwrap();
    let mut md_text = String::new();
    zf.by_name("001-Visible-Chat-Export.md")
        .unwrap()
        .read_to_string(&mut md_text)
        .unwrap();
    assert!(md_text.contains("Explain WebView2 EcoQoS"));
    assert!(md_text.contains("EcoQoS throttles background processes only."));
    assert!(md_text.contains("Gemini 3 Pro"));

    // 7. CSP-safe host lazy module injection script generator
    let injected_js = build_host_module_injection_script("seasonal_fx", "return { dispose(){} };");
    assert!(injected_js.contains("_registerLoadedModule"));
    assert!(!injected_js.contains("new Function"));

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn regression_wsl_path_translation_chrome_profile_traversal_and_sqlite_wal() {
    // 1. Windows <-> WSL path translation
    assert_eq!(
        windows_path_to_wsl(Path::new(r"C:\Users\Kirill\proj")),
        Some("/mnt/c/Users/Kirill/proj".into())
    );
    assert_eq!(
        windows_path_to_wsl(Path::new(r"\\?\D:\Games\My Mod")),
        Some("/mnt/d/Games/My Mod".into())
    );
    assert_eq!(
        windows_path_to_wsl(Path::new(r"\\wsl.localhost\Ubuntu-24.04\home\dev\app")),
        Some("/home/dev/app".into())
    );
    assert_eq!(
        windows_path_to_wsl(Path::new(r"\\wsl$\Debian\etc\hosts")),
        Some("/etc/hosts".into())
    );
    assert_eq!(
        windows_path_to_wsl(Path::new("/usr/local/bin")),
        Some("/usr/local/bin".into())
    );
    assert_eq!(
        windows_path_to_wsl(Path::new("/C:/Users/Kirill/proj")),
        Some("/mnt/c/Users/Kirill/proj".into())
    );
    assert_eq!(windows_path_to_wsl(Path::new(r"\\wsl.localhost\")), None);
    assert_eq!(windows_path_to_wsl(Path::new("relative\\path")), None);

    assert_eq!(
        wsl_path_to_windows("Ubuntu", "/mnt/c/Users/Kirill"),
        Some(PathBuf::from(r"C:\Users\Kirill"))
    );
    assert_eq!(
        wsl_path_to_windows("Ubuntu", "/home/dev/repo/"),
        Some(PathBuf::from(r"\\wsl.localhost\Ubuntu\home\dev\repo"))
    );

    // WSLENV forwarding must propagate CSRF, auth, and translated CHROME_DEVTOOLS_MCP_JS
    let wslenv = LanguageServerManager::build_wslenv("EXISTING/u", true);
    assert!(wslenv.contains("ANTIGRAVITY_SERVER_CSRF_TOKEN/u"));
    assert!(wslenv.contains("CHROME_DEVTOOLS_MCP_JS/u"));

    // LanguageServerManager translates `--web_bundle_path` when launching inside WSL
    let wsl_cfg = LanguageServerConfig {
        install: ideal_antigravity::app_paths::AntigravityInstall {
            install_root: PathBuf::from(r"C:\Antigravity"),
            language_server_bin: PathBuf::from(r"C:\Antigravity\language_server.exe"),
            desktop_helper_bin: None,
            unpacked_node_modules: None,
            ide_version: "2.40.0".into(),
        },
        paths: AppPaths::from_roots(PathBuf::from(r"C:\Data"), PathBuf::from(r"C:\.gemini")),
        web_bundle_path: Some(PathBuf::from(r"C:\Data\bundle-cache\abc_v2")),
        host_bridge_url: None,
        host_bridge_token: None,
        wsl_distro: Some("Ubuntu-24.04".into()),
        wsl_binary_path: Some("/opt/antigravity/language_server".into()),
    };
    let wsl_args = LanguageServerManager::build_cli_args(&wsl_cfg);
    assert!(wsl_args.contains(&"/mnt/c/Data/bundle-cache/abc_v2".to_string()));

    // 2. Chrome profile ID path traversal protection
    assert!(is_valid_chrome_profile_id("Default"));
    assert!(is_valid_chrome_profile_id("Profile 1"));
    assert!(!is_valid_chrome_profile_id(""));
    assert!(!is_valid_chrome_profile_id(".."));
    assert!(!is_valid_chrome_profile_id("../Default"));
    assert!(!is_valid_chrome_profile_id(r"..\Secret"));
    assert!(!is_valid_chrome_profile_id("Default/Network"));
    assert!(!is_valid_chrome_profile_id(r"C:\Windows\System32"));
    assert!(!is_valid_chrome_profile_id(" Profile 1 "));
    assert!(!is_valid_chrome_profile_id("CON"));
    assert!(!is_valid_chrome_profile_id("NUL"));
    assert!(!is_valid_chrome_profile_id("COM1"));
    assert!(!is_valid_chrome_profile_id("Default."));
    assert!(!is_valid_chrome_profile_id("bad*name"));

    let root = temp_test_dir("chrome_wal");
    assert_eq!(
        list_chrome_cookie_sites("../escape", Some(&root))["status"],
        json!("invalid_profile")
    );
    assert!(extract_chrome_cookies_for_site(r"C:\Windows", "example.org", Some(&root)).is_err());

    // 3. Pure-Rust SQLite WAL journal overlay (committed WAL frame overrides base DB,
    //    uncommitted & stale-salt trailing frames are ignored!)
    let mut base_db = build_minimal_sqlite_cookies_db(".example.org", "sid", "base_old_val", b"");
    base_db[18] = 2; // WAL write version
    base_db[19] = 2; // WAL read version

    let updated_db =
        build_minimal_sqlite_cookies_db(".example.org", "sid", "wal_committed_val", b"");
    let uncommitted_db =
        build_minimal_sqlite_cookies_db(".example.org", "sid", "uncommitted_ignore", b"");
    let stale_db = build_minimal_sqlite_cookies_db(".example.org", "sid", "stale_salt_ignore", b"");

    const PAGE_SIZE: usize = 4096;
    let wal = build_test_sqlite_wal(
        PAGE_SIZE,
        0x1122_3344,
        0x5566_7788,
        &[
            // Committed frame replacing page 2 (db_size = 2)
            (
                2,
                2,
                0x1122_3344,
                0x5566_7788,
                &updated_db[PAGE_SIZE..PAGE_SIZE * 2],
            ),
            // Uncommitted trailing frame (db_size = 0) -> must be ignored
            (
                2,
                0,
                0x1122_3344,
                0x5566_7788,
                &uncommitted_db[PAGE_SIZE..PAGE_SIZE * 2],
            ),
            // Stale salt frame -> must stop scanning and be ignored
            (
                2,
                2,
                0xDEAD_BEEF,
                0x5566_7788,
                &stale_db[PAGE_SIZE..PAGE_SIZE * 2],
            ),
        ],
    );

    let rows_wal = read_sqlite_cookies_table_with_wal(&base_db, Some(&wal))
        .expect("read SQLite cookies with WAL overlay");
    assert_eq!(rows_wal.len(), 1);
    assert_eq!(rows_wal[0].plain_value, "wal_committed_val");

    // Non-WAL DB (db[18..20] == [1, 1]) must ignore leftover WAL frames
    let non_wal_db = build_minimal_sqlite_cookies_db(".example.org", "sid", "non_wal_only", b"");
    let rows_non_wal = read_sqlite_cookies_table_with_wal(&non_wal_db, Some(&wal))
        .expect("read non-WAL DB ignoring leftover WAL");
    assert_eq!(rows_non_wal[0].plain_value, "non_wal_only");

    // End-to-end disk test with sibling `Cookies` + `Cookies-wal`
    let net_dir = root.join("Default").join("Network");
    fs::create_dir_all(&net_dir).unwrap();
    fs::write(net_dir.join("Cookies"), &base_db).unwrap();
    fs::write(net_dir.join("Cookies-wal"), &wal).unwrap();

    let extracted = extract_chrome_cookies_for_site("Default", "example.org", Some(&root))
        .expect("extract cookies with sibling WAL");
    assert_eq!(extracted.len(), 1);
    assert_eq!(extracted[0].value, "wal_committed_val");

    let _ = fs::remove_dir_all(&root);
}

fn build_test_sqlite_wal(
    page_size: usize,
    salt1: u32,
    salt2: u32,
    frames: &[(u32, u32, u32, u32, &[u8])],
) -> Vec<u8> {
    let mut wal = Vec::with_capacity(32 + frames.len() * (24 + page_size));
    // WAL header (little-endian checksums magic 0x377f0682)
    wal.extend_from_slice(&0x377F_0682u32.to_be_bytes());
    wal.extend_from_slice(&3_007_000u32.to_be_bytes());
    wal.extend_from_slice(&(page_size as u32).to_be_bytes());
    wal.extend_from_slice(&1u32.to_be_bytes()); // checkpoint seq
    wal.extend_from_slice(&salt1.to_be_bytes());
    wal.extend_from_slice(&salt2.to_be_bytes());
    let (mut s0, mut s1) = sqlite_wal_checksum(&wal[0..24], false, 0, 0);
    wal.extend_from_slice(&s0.to_be_bytes());
    wal.extend_from_slice(&s1.to_be_bytes());

    for &(page_num, db_size, f_salt1, f_salt2, page_data) in frames {
        let mut fhdr = [0u8; 24];
        fhdr[0..4].copy_from_slice(&page_num.to_be_bytes());
        fhdr[4..8].copy_from_slice(&db_size.to_be_bytes());
        fhdr[8..12].copy_from_slice(&f_salt1.to_be_bytes());
        fhdr[12..16].copy_from_slice(&f_salt2.to_be_bytes());
        let (ns0, ns1) = sqlite_wal_checksum(&fhdr[0..8], false, s0, s1);
        let (ns0, ns1) = sqlite_wal_checksum(page_data, false, ns0, ns1);
        s0 = ns0;
        s1 = ns1;
        fhdr[16..20].copy_from_slice(&s0.to_be_bytes());
        fhdr[20..24].copy_from_slice(&s1.to_be_bytes());
        wal.extend_from_slice(&fhdr);
        wal.extend_from_slice(page_data);
    }
    wal
}

#[test]
fn safety_and_licensing_audit_no_binary_patcher_no_powershell() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    assert!(manifest_dir.join("LICENSE").is_file());
    assert!(manifest_dir.join(".github/workflows/release.yml").is_file());
    assert!(manifest_dir.join("assets/app.ico").is_file());

    // Audit every compiled Rust module declared in src/lib.rs, plus src/main.rs, build.rs, and all assets/js/*.js
    let lib_rs = fs::read_to_string(manifest_dir.join("src/lib.rs")).unwrap();
    let mut files_to_audit: Vec<PathBuf> = vec![
        manifest_dir.join("src/lib.rs"),
        manifest_dir.join("src/main.rs"),
        manifest_dir.join("src/bin/setup.rs"),
        manifest_dir.join("build.rs"),
    ];
    for line in lib_rs.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed
            .strip_prefix("pub mod ")
            .or_else(|| trimmed.strip_prefix("mod "))
        {
            let mod_name = rest.trim_end_matches(';').trim();
            assert_ne!(mod_name, "ag_patcher", "ag_patcher must NEVER be compiled");
            files_to_audit.push(manifest_dir.join("src").join(format!("{mod_name}.rs")));
        }
    }
    for entry in fs::read_dir(manifest_dir.join("assets/js"))
        .unwrap()
        .flatten()
    {
        if entry.path().is_file() {
            files_to_audit.push(entry.path());
        }
    }

    // Strip pure doc-comments (`///` / `//!`) so explanatory safety comments do not false-positive
    let forbidden = ["agpatch", "ag_patcher", "powershell.exe", "winring0"];
    for p in files_to_audit {
        let text = fs::read_to_string(&p).expect("read audited source file");
        let code_only: String = text
            .lines()
            .filter(|l| {
                let t = l.trim_start();
                !t.starts_with("///") && !t.starts_with("//!")
            })
            .collect::<Vec<_>>()
            .join("\n");
        let lower = code_only.to_ascii_lowercase();
        for bad in forbidden {
            assert!(
                !lower.contains(bad),
                "Forbidden token `{bad}` found in compiled source {}",
                p.display()
            );
        }
    }
}

/// Helper: constructs a spec-compliant 2-page (4096B/page) SQLite3 DB with `sqlite_master` + `cookies`.
fn build_minimal_sqlite_cookies_db(host: &str, name: &str, val: &str, enc: &[u8]) -> Vec<u8> {
    const PAGE_SIZE: usize = 4096;
    let mut db = vec![0u8; PAGE_SIZE * 2];

    // SQLite3 header on page 1
    db[0..16].copy_from_slice(b"SQLite format 3\0");
    db[16..18].copy_from_slice(&(PAGE_SIZE as u16).to_be_bytes());
    db[18] = 1;
    db[19] = 1;
    db[21] = 64;
    db[22] = 32;
    db[23] = 32;
    db[28..32].copy_from_slice(&2u32.to_be_bytes()); // 2 pages

    fn encode_varint(mut v: u64, out: &mut Vec<u8>) {
        let mut tmp = [0u8; 9];
        let mut len = 0;
        loop {
            tmp[len] = (v & 0x7F) as u8;
            v >>= 7;
            len += 1;
            if v == 0 {
                break;
            }
        }
        for i in (0..len).rev() {
            let b = if i > 0 { tmp[i] | 0x80 } else { tmp[i] };
            out.push(b);
        }
    }

    fn make_record(cols: &[(&str, &[u8])]) -> Vec<u8> {
        let mut hdr_body = Vec::new();
        let mut data = Vec::new();
        for (kind, bytes) in cols {
            match *kind {
                "text" => {
                    encode_varint((bytes.len() as u64) * 2 + 13, &mut hdr_body);
                    data.extend_from_slice(bytes);
                }
                "blob" => {
                    encode_varint((bytes.len() as u64) * 2 + 12, &mut hdr_body);
                    data.extend_from_slice(bytes);
                }
                "i8" => {
                    encode_varint(1, &mut hdr_body);
                    data.push(bytes[0]);
                }
                "one" => encode_varint(9, &mut hdr_body),
                "zero" => encode_varint(8, &mut hdr_body),
                _ => encode_varint(0, &mut hdr_body),
            }
        }
        let mut hdr_len_buf = Vec::new();
        // Self-size is 1 or 2 bytes
        let total_hdr = hdr_body.len() + if hdr_body.len() + 1 < 128 { 1 } else { 2 };
        encode_varint(total_hdr as u64, &mut hdr_len_buf);
        let mut rec = hdr_len_buf;
        rec.extend_from_slice(&hdr_body);
        rec.extend_from_slice(&data);
        rec
    }

    fn write_leaf_page(page: &mut [u8], hdr_off: usize, rowid: u64, rec: &[u8]) {
        let mut cell = Vec::new();
        encode_varint(rec.len() as u64, &mut cell);
        encode_varint(rowid, &mut cell);
        cell.extend_from_slice(rec);
        let cell_start = page.len() - cell.len();
        page[cell_start..].copy_from_slice(&cell);

        page[hdr_off] = 0x0D; // leaf table page
        page[hdr_off + 3..hdr_off + 5].copy_from_slice(&1u16.to_be_bytes());
        page[hdr_off + 5..hdr_off + 7].copy_from_slice(&(cell_start as u16).to_be_bytes());
        page[hdr_off + 8..hdr_off + 10].copy_from_slice(&(cell_start as u16).to_be_bytes());
    }

    let create_sql = b"CREATE TABLE cookies(creation_utc INTEGER, host_key TEXT, top_frame_site_key TEXT, name TEXT, value TEXT, encrypted_value BLOB, path TEXT, expires_utc INTEGER, is_secure INTEGER, is_httponly INTEGER)";
    let master_rec = make_record(&[
        ("text", b"table"),
        ("text", b"cookies"),
        ("text", b"cookies"),
        ("i8", &[2]),
        ("text", create_sql),
    ]);
    write_leaf_page(&mut db[0..PAGE_SIZE], 100, 1, &master_rec);

    let cookie_rec = make_record(&[
        ("zero", &[]),
        ("text", host.as_bytes()),
        ("text", b""),
        ("text", name.as_bytes()),
        ("text", val.as_bytes()),
        ("blob", enc),
        ("text", b"/"),
        ("i8", &[99]),
        ("one", &[]),
        ("one", &[]),
    ]);
    write_leaf_page(&mut db[PAGE_SIZE..PAGE_SIZE * 2], 0, 1, &cookie_rec);
    db
}

#[test]
fn stage5_updater_semver_manifest_sha256_zip_and_atomic_swap() {
    use ideal_antigravity::updater::{
        apply_staged_update_files, compute_file_sha256, extract_update_zip, is_newer_version,
        normalize_update_source, parse_github_release_api_json, UpdateSource, UpdaterManager,
        UpdaterStatus,
    };
    use std::io::Write;
    use std::net::TcpListener;

    // 1. Semver & update source normalization
    assert!(is_newer_version("0.1.0", "0.2.0"));
    assert!(is_newer_version("0.1.0", "v0.1.1"));
    assert!(is_newer_version("0.2.0-rc.1", "0.2.0"));
    assert!(!is_newer_version("0.2.0", "0.2.0"));
    assert!(!is_newer_version("0.2.0", "0.1.9"));

    assert_eq!(
        normalize_update_source("octocat/ideal-agy"),
        Some(UpdateSource::GitHubRepo {
            owner: "octocat".into(),
            repo: "ideal-agy".into(),
        })
    );
    assert_eq!(
        normalize_update_source("https://github.com/octocat/ideal-agy/"),
        Some(UpdateSource::GitHubRepo {
            owner: "octocat".into(),
            repo: "ideal-agy".into(),
        })
    );
    assert!(normalize_update_source("http://example.com/latest.json").is_none());
    assert!(normalize_update_source("http://127.0.0.1:8080/latest.json").is_some());

    let root = temp_test_dir("stage5_updater");

    // 2. Build a real update ZIP containing a valid MZ executable + WebView2Loader.dll
    let zip_path = root.join("release.zip");
    {
        let f = File::create(&zip_path).unwrap();
        let mut zw = zip::ZipWriter::new(f);
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        zw.start_file("IdealAntigravity.exe", opts).unwrap();
        zw.write_all(b"MZ_FAKE_NEW_EXE_PAYLOAD_V9_9_9").unwrap();
        zw.start_file("WebView2Loader.dll", opts).unwrap();
        zw.write_all(b"MZ_FAKE_LOADER_V9_9_9").unwrap();
        zw.finish().unwrap();
    }
    let zip_bytes = fs::read(&zip_path).unwrap();
    let zip_sha = compute_file_sha256(&zip_path).unwrap();

    // Verify tampered SHA-256 rejection
    let bad_sha_res = extract_update_zip(&zip_path, &root.join("bad_stage"), Some(&"0".repeat(64)));
    assert!(bad_sha_res.is_err());

    // Recreate ZIP since extract_update_zip deletes on mismatch, then test HTTP manifest + download + stage
    fs::write(&zip_path, &zip_bytes).unwrap();

    let gh_sample = serde_json::json!({
        "tag_name": "v1.2.3",
        "body": format!("Fixes & speed\nSHA256: {zip_sha}"),
        "published_at": "2026-12-12T20:00:00Z",
        "assets": [{
            "name": "IdealAntigravity-x86_64-windows-msvc.zip",
            "browser_download_url": "https://github.com/o/r/releases/download/v1.2.3/IdealAntigravity.zip"
        }]
    })
    .to_string();
    let parsed_gh = parse_github_release_api_json(gh_sample.as_bytes()).unwrap();
    assert_eq!(parsed_gh.version, "v1.2.3");
    assert_eq!(parsed_gh.sha256.as_deref(), Some(zip_sha.as_str()));

    // 3. Spin up local HTTP loopback server serving latest.json and /release.zip
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let manifest_json = serde_json::json!({
        "version": "9.9.9",
        "assetName": "IdealAntigravity-x86_64-windows.zip",
        "downloadUrl": format!("http://127.0.0.1:{port}/release.zip"),
        "sha256": zip_sha,
        "notes": "Native bootstrapper & auto-updater test release"
    })
    .to_string();

    let srv_zip = zip_bytes.clone();
    let srv_handle = std::thread::spawn(move || {
        for _ in 0..2 {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let mut req_buf = [0u8; 2048];
            let n = stream.read(&mut req_buf).unwrap_or(0);
            let head = String::from_utf8_lossy(&req_buf[..n]);
            if head.starts_with("GET /latest.json") {
                let hdr = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    manifest_json.len()
                );
                let _ = stream.write_all(hdr.as_bytes());
                let _ = stream.write_all(manifest_json.as_bytes());
            } else {
                let hdr = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/zip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    srv_zip.len()
                );
                let _ = stream.write_all(hdr.as_bytes());
                let _ = stream.write_all(&srv_zip);
            }
            let _ = stream.flush();
        }
    });

    let mgr = UpdaterManager::new(root.join("updates"), String::new());
    let manifest_url = format!("http://127.0.0.1:{port}/latest.json");
    let chk = mgr.check_now(&manifest_url, "", |_| {});
    assert_eq!(chk.status, UpdaterStatus::Available);
    assert_eq!(chk.available_version.as_deref(), Some("9.9.9"));

    let dl = mgr.download_available(|_| {});
    let _ = srv_handle.join();
    assert_eq!(
        dl.status,
        UpdaterStatus::Ready,
        "download error: {:?}",
        dl.error
    );
    let staged_dir = PathBuf::from(dl.staged_dir.as_ref().unwrap());
    assert!(staged_dir.join("IdealAntigravity.exe").is_file());

    // 4. Atomic swap into simulated install dir (creates .old backup + replaces file)
    let install_target = root.join("installed_app");
    fs::create_dir_all(&install_target).unwrap();
    fs::write(
        install_target.join("IdealAntigravity.exe"),
        b"MZ_OLD_V0_1_0",
    )
    .unwrap();
    apply_staged_update_files(&staged_dir, &install_target).unwrap();
    assert_eq!(
        fs::read(install_target.join("IdealAntigravity.exe")).unwrap(),
        b"MZ_FAKE_NEW_EXE_PAYLOAD_V9_9_9"
    );
    assert_eq!(
        fs::read(install_target.join("IdealAntigravity.exe.old")).unwrap(),
        b"MZ_OLD_V0_1_0"
    );

    // 5. Setup bootstrapper binary --version + --silent local install & --uninstall round-trip
    let setup_bin = PathBuf::from(env!("CARGO_BIN_EXE_ideal-antigravity-setup"));
    let ver_out = std::process::Command::new(&setup_bin)
        .arg("--version")
        .output()
        .unwrap();
    assert!(ver_out.status.success());
    assert!(String::from_utf8_lossy(&ver_out.stdout).contains("Ideal Antigravity Setup"));

    let silent_dir = root.join("silent_install");
    let inst_out = std::process::Command::new(&setup_bin)
        .args([
            "--silent",
            "--local-dir",
            &staged_dir.to_string_lossy(),
            "--install-dir",
            &silent_dir.to_string_lossy(),
            "--no-shortcuts",
            "--no-registry",
        ])
        .output()
        .unwrap();
    assert!(
        inst_out.status.success(),
        "setup --silent failed: {}",
        String::from_utf8_lossy(&inst_out.stderr)
    );
    assert!(silent_dir.join("IdealAntigravity.exe").is_file());

    let uninst_out = std::process::Command::new(&setup_bin)
        .args([
            "--uninstall",
            "--silent",
            "--no-system",
            "--install-dir",
            &silent_dir.to_string_lossy(),
        ])
        .output()
        .unwrap();
    assert!(uninst_out.status.success());
    assert!(!silent_dir.exists());

    let _ = fs::remove_dir_all(&root);
}
