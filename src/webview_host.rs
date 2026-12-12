use crate::bundle_cache::prepare_isolated_bundle;
use crate::ipc_router::{
    build_host_module_injection_script, resolve_lazy_module_source, AppState, IpcEnvelope,
    IpcReply, WindowAction, BRIDGE_PRELOAD_JS,
};
use crate::language_server::LanguageServerConfig;
use crate::streaming::{StreamKind, StreamResponse};
use crate::wcv_browser::WcvHostCommand;
use crate::win32_native;
use parking_lot::Mutex;
use serde_json::json;
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::{mpsc, Arc};
use std::time::Duration;
use tao::dpi::{LogicalPosition, LogicalSize};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::window::{ResizeDirection, WindowBuilder};
use wry::http::Response as HttpResponse;
use wry::{PageLoadEvent, Rect, WebContext, WebView, WebViewBuilder};

#[cfg(windows)]
use tao::platform::windows::WindowExtWindows;
#[cfg(windows)]
use wry::{WebViewBuilderExtWindows, WebViewExtWindows};

pub const MAIN_WINDOW_TITLE: &str = "Antigravity";
#[cfg(windows)]
const WEBVIEW2_BROWSER_ARGS: &str = concat!(
    "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection,Translate,OptimizationHints,MediaRouter,DialMediaRouteProvider,LiveCaption,BackForwardCache,SpareRendererForSitePerProcess ",
    "--disable-background-networking ",
    "--disable-component-update ",
    "--disable-domain-reliability ",
    "--disable-sync ",
    "--no-first-run ",
    "--no-default-browser-check ",
    "--media-cache-size=16777216"
);

#[derive(Debug)]
enum UserEvent {
    RevealInitialWindow,
    NavigateMain(String),
    BootError(String),
    IpcMessage(String),
    IpcReply(IpcReply),
    WindowAction(WindowAction),
    ToggleWindowVisibility,
    ShowWindow,
    OpenStudio,
    ShowTrayMenu,
    NotificationClicked,
    DeepLink(String),
}

const ANTI_FLASH_INIT_JS: &str = r##"(() => {
  const root = document.documentElement;
  if (!root) return;
  root.style.backgroundColor = '#131313';
  root.style.colorScheme = 'dark';
  const style = document.createElement('style');
  style.id = 'ideal-agy-antiflash';
  style.textContent = 'html,body{background-color:#131313}';
  (document.head || root).appendChild(style);
  let cleared = false;
  const cleanup = () => {
    if (cleared) return;
    cleared = true;
    style.remove();
    root.style.removeProperty('background-color');
    root.style.removeProperty('color-scheme');
  };
  const rootReady = () => {
    const appRoot = document.getElementById('root');
    return !!(appRoot && appRoot.childElementCount > 0);
  };
  if (rootReady()) {
    cleanup();
    return;
  }
  const obs = new MutationObserver(() => {
    if (rootReady()) {
      obs.disconnect();
      cleanup();
    }
  });
  obs.observe(root, { childList: true, subtree: true });
  setTimeout(() => {
    obs.disconnect();
    cleanup();
  }, 5000);
})();"##;

const SPLASH_HTML: &str = r##"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8" />
<style>
  html, body {
    margin: 0; height: 100%; background: #131313; color: #e5e5e5;
    font-family: "Segoe UI", system-ui, -apple-system, sans-serif;
    display: flex; align-items: center; justify-content: center;
    user-select: none; overflow: hidden;
  }
  .wrap {
    display: flex; flex-direction: column; align-items: center; gap: 16px;
    max-width: 440px; text-align: center;
  }
  .mark {
    width: 42px; height: 42px; opacity: 0.72;
  }
  .ring {
    width: 20px; height: 20px; border-radius: 50%;
    border: 1.5px solid rgba(255,255,255,0.12); border-top-color: rgba(255,255,255,0.68);
    animation: spin 0.8s linear infinite;
  }
  @keyframes spin { to { transform: rotate(360deg); } }
  #status { margin: 0; font-size: 12px; color: rgba(255,255,255,0.48); display: none; }
  #err { color: #f87171; font-size: 12px; display: none; word-break: break-word; }
</style>
</head>
<body>
  <div class="wrap">
    <svg class="mark" viewBox="0 0 64 64" fill="none" aria-hidden="true">
      <path d="M12 52C20 44 25 14 32 14C39 14 44 44 52 52C46 52 40 43 32 43C24 43 18 52 12 52Z" fill="#d4d4d4"/>
    </svg>
    <div class="ring" id="spin"></div>
    <p id="status"></p>
    <div id="err"></div>
  </div>
</body>
</html>"##;

fn parse_resize_direction(s: &str) -> Option<ResizeDirection> {
    match s {
        "North" => Some(ResizeDirection::North),
        "South" => Some(ResizeDirection::South),
        "East" => Some(ResizeDirection::East),
        "West" => Some(ResizeDirection::West),
        "NorthEast" => Some(ResizeDirection::NorthEast),
        "NorthWest" => Some(ResizeDirection::NorthWest),
        "SouthEast" => Some(ResizeDirection::SouthEast),
        "SouthWest" => Some(ResizeDirection::SouthWest),
        _ => None,
    }
}

/// Rewrites custom-scheme URLs (`plugin://`, `agy-local-preview://`, `agy-media://`) into
/// Windows WebView2 / `wry` 0.47 interceptable `http://<scheme>.localhost/...` URLs consistently
/// without duplicating `localhost` when already rewritten.
pub fn rewrite_custom_scheme_url_for_webview2(uri: &str) -> String {
    let Ok(parsed) = url::Url::parse(uri) else {
        return uri.to_string();
    };
    let scheme = parsed.scheme();
    if !matches!(scheme, "plugin" | "agy-local-preview" | "agy-media") {
        return uri.to_string();
    }

    let host = parsed.host_str().unwrap_or_default();
    let path = parsed.path();
    let suffix = match parsed.query() {
        Some(q) => format!("?{q}"),
        None => String::new(),
    };

    if host.is_empty() || host.eq_ignore_ascii_case("localhost") {
        let norm_path = if path.starts_with('/') {
            path.to_string()
        } else {
            format!("/{path}")
        };
        format!("http://{scheme}.localhost{norm_path}{suffix}")
    } else {
        let norm_path = if path.is_empty() {
            "/".to_string()
        } else if path.starts_with('/') {
            path.to_string()
        } else {
            format!("/{path}")
        };
        format!("http://{scheme}.localhost/{host}{norm_path}{suffix}")
    }
}

fn normalize_url_for_platform(uri: &str) -> String {
    #[cfg(windows)]
    {
        rewrite_custom_scheme_url_for_webview2(uri)
    }
    #[cfg(not(windows))]
    {
        uri.to_string()
    }
}

fn is_blocking_dialog_channel(channel: &str) -> bool {
    matches!(
        channel,
        "dialog:open-workspace"
            | "dialog:open-workspaces"
            | "dialog:select-download-dir"
            | "ideal:pick-media-file"
            | "ideal:pick-folder"
            | "ssh:choose-config-file"
    )
}

/// Bounded worker pool for asynchronous custom-protocol streaming & sidecar proxy requests,
/// preventing unbounded OS thread creation under burst Range 206 / thumbnail traffic.
#[derive(Clone)]
struct ProtocolWorkerPool {
    tx: mpsc::Sender<Box<dyn FnOnce() + Send>>,
}

impl ProtocolWorkerPool {
    fn start(workers: usize) -> Self {
        let (tx, rx) = mpsc::channel::<Box<dyn FnOnce() + Send>>();
        let shared_rx = Arc::new(Mutex::new(rx));
        for _ in 0..workers.max(1) {
            let rx_c = Arc::clone(&shared_rx);
            std::thread::spawn(move || loop {
                let job = {
                    let guard = rx_c.lock();
                    guard.recv()
                };
                match job {
                    Ok(task) => task(),
                    Err(_) => break,
                }
            });
        }
        Self { tx }
    }

    fn spawn(&self, job: impl FnOnce() + Send + 'static) {
        let _ = self.tx.send(Box::new(job));
    }
}

/// Bounded worker thread pool for executing IPC channels asynchronously off the GUI thread.
struct IpcWorkerPool {
    tx: mpsc::Sender<IpcEnvelope>,
}

impl IpcWorkerPool {
    fn start(workers: usize, state: Arc<AppState>, proxy: EventLoopProxy<UserEvent>) -> Self {
        let (tx, rx) = mpsc::channel::<IpcEnvelope>();
        let shared_rx = Arc::new(Mutex::new(rx));
        for _ in 0..workers.max(1) {
            let rx_c = Arc::clone(&shared_rx);
            let state_c = Arc::clone(&state);
            let proxy_c = proxy.clone();
            std::thread::spawn(move || loop {
                let env = {
                    let guard = rx_c.lock();
                    guard.recv()
                };
                match env {
                    Ok(req) => {
                        let reply = state_c.handle_ipc(req, false);
                        let _ = proxy_c.send_event(UserEvent::IpcReply(reply));
                    }
                    Err(_) => break,
                }
            });
        }
        Self { tx }
    }

    fn submit(&self, env: IpcEnvelope) {
        let _ = self.tx.send(env);
    }
}

/// Launches the native Rust + WebView2 host window, starts official `language_server.exe`
/// in parallel with instant splash rendering, attaches custom streaming protocols, tray,
/// global hotkeys, and EcoQoS memory management.
pub fn run_desktop_host(state: Arc<AppState>) -> Result<(), String> {
    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy: EventLoopProxy<UserEvent> = event_loop.create_proxy();

    let window = WindowBuilder::new()
        .with_title(MAIN_WINDOW_TITLE)
        .with_decorations(false)
        .with_inner_size(LogicalSize::new(1360.0, 860.0))
        .with_min_inner_size(LogicalSize::new(820.0, 560.0))
        .with_visible(false)
        .build(&event_loop)
        .map_err(|e| format!("Failed to create main window: {e}"))?;

    #[cfg(windows)]
    let hwnd_raw: isize = window.hwnd();
    #[cfg(not(windows))]
    let hwnd_raw: isize = 0;

    state.hwnd_raw.store(hwnd_raw, Ordering::Release);
    let initial_settings = state.settings.get();
    win32_native::configure_frameless_window_dwm(hwnd_raw, true);
    let app_icons = win32_native::LoadedAppIcons::load(
        state.install.as_ref().map(|i| i.install_root.as_path()),
    );
    app_icons.apply_to_window(hwnd_raw);
    win32_native::add_tray_icon(hwnd_raw, "Antigravity", app_icons.tray_hicon_raw());

    // Keep foreground responsive at boot; EcoQoS activates strictly when minimized/hidden
    state.set_background_hidden(false);
    win32_native::register_global_hotkey(
        hwnd_raw,
        win32_native::HOTKEY_ID_TOGGLE,
        &initial_settings.hotkey_toggle,
    );
    win32_native::register_global_hotkey(
        hwnd_raw,
        win32_native::HOTKEY_ID_STUDIO,
        &initial_settings.hotkey_studio,
    );

    let hook_proxy = proxy.clone();
    win32_native::install_window_message_hook(hwnd_raw, move |sig| {
        let ev = match sig {
            win32_native::NativeWindowSignal::ToggleVisibility => UserEvent::ToggleWindowVisibility,
            win32_native::NativeWindowSignal::ShowWindow => UserEvent::ShowWindow,
            win32_native::NativeWindowSignal::OpenStudio => UserEvent::OpenStudio,
            win32_native::NativeWindowSignal::TrayContextMenu => UserEvent::ShowTrayMenu,
            win32_native::NativeWindowSignal::NotificationClicked => UserEvent::NotificationClicked,
            win32_native::NativeWindowSignal::DeepLink(url) => UserEvent::DeepLink(url),
        };
        let _ = hook_proxy.send_event(ev);
    });

    // Connect IPC router window-action callback to tao event loop
    let action_proxy = proxy.clone();
    state.set_window_action_handler(Arc::new(move |act| {
        let _ = action_proxy.send_event(UserEvent::WindowAction(act));
    }));

    let mut web_context = WebContext::new(Some(state.paths.webview2_data_dir.clone()));

    let preview_registry = Arc::clone(&state.streaming);
    let media_registry = Arc::clone(&state.streaming);
    let plugin_bridge = Arc::clone(&state.host_bridge);
    let ipc_proxy = proxy.clone();
    let proto_pool = ProtocolWorkerPool::start(6);
    let proto_pool_preview = proto_pool.clone();
    let proto_pool_media = proto_pool.clone();
    let proto_pool_plugin = proto_pool;

    let reveal_proxy = proxy.clone();
    let mut builder = WebViewBuilder::with_web_context(&mut web_context)
        .with_background_color((19, 19, 19, 255))
        .with_html(SPLASH_HTML)
        .with_devtools(true)
        .with_initialization_script(ANTI_FLASH_INIT_JS)
        .with_initialization_script(BRIDGE_PRELOAD_JS)
        .with_on_page_load_handler(move |ev, _url| {
            if matches!(ev, PageLoadEvent::Finished) {
                let _ = reveal_proxy.send_event(UserEvent::RevealInitialWindow);
            }
        })
        .with_ipc_handler(move |req| {
            let _ = ipc_proxy.send_event(UserEvent::IpcMessage(req.body().to_string()));
        })
        .with_asynchronous_custom_protocol(
            "agy-local-preview".into(),
            move |_wv_id, req, responder| {
                let reg = Arc::clone(&preview_registry);
                let uri = req.uri().to_string();
                let method = req.method().as_str().to_string();
                let range = req
                    .headers()
                    .get("range")
                    .and_then(|v| v.to_str().ok())
                    .map(ToOwned::to_owned);
                proto_pool_preview.spawn(move || {
                    let resp = reg.handle_request(
                        StreamKind::LocalPreview,
                        &uri,
                        &method,
                        range.as_deref(),
                    );
                    responder.respond(to_wry_response(resp));
                });
            },
        )
        .with_asynchronous_custom_protocol("agy-media".into(), move |_wv_id, req, responder| {
            let reg = Arc::clone(&media_registry);
            let uri = req.uri().to_string();
            let method = req.method().as_str().to_string();
            let range = req
                .headers()
                .get("range")
                .and_then(|v| v.to_str().ok())
                .map(ToOwned::to_owned);
            proto_pool_media.spawn(move || {
                let resp = reg.handle_request(StreamKind::Media, &uri, &method, range.as_deref());
                responder.respond(to_wry_response(resp));
            });
        })
        .with_asynchronous_custom_protocol("plugin".into(), move |_wv_id, req, responder| {
            let bridge = Arc::clone(&plugin_bridge);
            let uri = req.uri().to_string();
            let method = req.method().as_str().to_string();
            let headers: Vec<(String, String)> = req
                .headers()
                .iter()
                .filter_map(|(k, v)| {
                    v.to_str()
                        .ok()
                        .map(|val| (k.as_str().to_string(), val.to_string()))
                })
                .collect();
            let body = req.into_body();
            proto_pool_plugin.spawn(move || {
                let resp = bridge.proxy_plugin_request_full(&uri, &method, &headers, &body);
                responder.respond(to_wry_response(resp));
            });
        });

    #[cfg(windows)]
    {
        let extra_args = match std::env::var("IDEAL_AGY_DEBUG_PORT")
            .ok()
            .and_then(|s| s.trim().parse::<u16>().ok())
        {
            Some(port) if port > 0 => {
                format!("{WEBVIEW2_BROWSER_ARGS} --remote-debugging-port={port}")
            }
            _ => WEBVIEW2_BROWSER_ARGS.to_string(),
        };
        builder = builder
            .with_additional_browser_args(&extra_args)
            .with_browser_accelerator_keys(true);
    }

    let main_webview = builder
        .build(&window)
        .map_err(|e| format!("Failed to initialize WebView2: {e}"))?;

    // Fallback reveal timer in case initial PageLoadEvent::Finished is delayed
    let fallback_reveal_proxy = proxy.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(350));
        let _ = fallback_reveal_proxy.send_event(UserEvent::RevealInitialWindow);
    });

    // Attach WebView2 AdditionalObjects (ICoreWebView2File) Drop OS Path Resolver without blocking DOM drop
    #[cfg(windows)]
    {
        if let Ok(core_wv) = unsafe { main_webview.controller().CoreWebView2() } {
            win32_native::attach_webview2_file_drop_resolver(&core_wv);
        }
    }

    // Background IPC worker pool so heavy I/O, SQLite, WSL, ZIP, and RPC calls never freeze the GUI thread
    let ipc_pool = IpcWorkerPool::start(4, Arc::clone(&state), proxy.clone());

    // Spawn parallel background backend boot (isolated bundle cache + official language_server.exe)
    let boot_state = Arc::clone(&state);
    let boot_proxy = proxy.clone();
    std::thread::spawn(move || match boot_language_server_background(&boot_state) {
        Ok(url) => {
            let _ = boot_proxy.send_event(UserEvent::NavigateMain(url));
            // Pre-warm Codex-style profile activity cache off-thread so Settings -> Account renders instantaneously
            let warm_state = Arc::clone(&boot_state);
            std::thread::spawn(move || {
                let report = crate::storage::scan_profile_activity(&warm_state.paths.gemini_dir);
                *warm_state.profile_activity_cache.lock() = Some(report);
            });
            // Silent background launcher update check when autoCheckUpdates is enabled
            let upd_state = Arc::clone(&boot_state);
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs(6));
                let s = upd_state.settings.get();
                if !s.auto_check_updates || s.update_repo.trim().is_empty() {
                    return;
                }
                let snap =
                    upd_state
                        .updater
                        .check_now(&s.update_repo, &s.skipped_update_version, |_| {});
                if snap.status == crate::updater::UpdaterStatus::Available {
                    if s.auto_download_updates {
                        let dl = upd_state.updater.download_available(|_| {});
                        upd_state.emit_updater_state(&dl);
                    } else {
                        upd_state.emit_updater_state(&snap);
                    }
                }
            });
        }
        Err(err) => {
            log::error!("Backend startup error: {err}");
            let _ = boot_proxy.send_event(UserEvent::BootError(err));
        }
    });

    // Child embedded Agent Browser (`wcv:*`) WebView2 map sharing `web_context`
    let mut child_webviews: HashMap<String, WebView> = HashMap::new();
    let mut is_hidden_in_tray = false;
    let mut main_ui_navigated = false;
    let mut initial_window_revealed = false;
    let _keep_icons_alive = app_icons;

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        let _ = &_keep_icons_alive;

        match event {
            Event::UserEvent(user_ev) => match user_ev {
                UserEvent::RevealInitialWindow => {
                    if !initial_window_revealed && !is_hidden_in_tray {
                        initial_window_revealed = true;
                        window.set_visible(true);
                        window.set_focus();
                    }
                }
                UserEvent::NavigateMain(url) => {
                    main_ui_navigated = true;
                    let target = normalize_url_for_platform(&url);
                    let _ = main_webview.load_url(&target);
                }
                UserEvent::BootError(err) => {
                    initial_window_revealed = true;
                    if !is_hidden_in_tray {
                        window.set_visible(true);
                    }
                    let msg_json =
                        serde_json::to_string(&err).unwrap_or_else(|_| "\"Startup failed\"".into());
                    let js = format!(
                        "(() => {{ const s = document.getElementById('spin'); if (s) s.style.display='none'; const st = document.getElementById('status'); if (st) {{ st.style.display='block'; st.textContent='Could not start Antigravity backend:'; }} const e = document.getElementById('err'); if (e) {{ e.style.display='block'; e.textContent={msg_json}; }} }})();"
                    );
                    let _ = main_webview.evaluate_script(&js);
                }
                UserEvent::IpcMessage(raw) => {
                    let Ok(env) = serde_json::from_str::<IpcEnvelope>(&raw) else {
                        return;
                    };
                    if env.channel == "ideal:load-module" {
                        // Inject lazy modules via host-side script evaluation (bypasses page CSP; zero `new Function`)
                        let mod_name = env
                            .args
                            .first()
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        if let Some(source) = resolve_lazy_module_source(&mod_name) {
                            let script = build_host_module_injection_script(&mod_name, source);
                            let reply_id = env.id;
                            let reply_proxy = proxy.clone();
                            let name_for_reply = mod_name.clone();
                            if let Err(err) = main_webview.evaluate_script_with_callback(
                                &script,
                                move |_| {
                                    let _ = reply_proxy.send_event(UserEvent::IpcReply(IpcReply {
                                        r#type: "rpc_response",
                                        id: reply_id,
                                        result: Some(json!({
                                            "name": name_for_reply,
                                            "injected": true,
                                        })),
                                        error: None,
                                    }));
                                },
                            ) {
                                deliver_ipc_reply(
                                    &main_webview,
                                    &IpcReply {
                                        r#type: "rpc_response",
                                        id: reply_id,
                                        result: None,
                                        error: Some(format!(
                                            "Host lazy module injection failed: {err}"
                                        )),
                                    },
                                );
                            }
                        } else {
                            deliver_ipc_reply(
                                &main_webview,
                                &IpcReply {
                                    r#type: "rpc_response",
                                    id: env.id,
                                    result: None,
                                    error: Some(format!("Unknown lazy module `{mod_name}`")),
                                },
                            );
                        }
                    } else if env.channel == "window:show-context-menu" {
                        // Win32 TrackPopupMenuEx must run on the thread owning HWND
                        let reply = state.handle_ipc(env, false);
                        deliver_ipc_reply(&main_webview, &reply);
                    } else if is_blocking_dialog_channel(&env.channel) {
                        // Modal file/folder pickers get a dedicated thread so worker pool never stalls
                        let state_c = Arc::clone(&state);
                        let proxy_c = proxy.clone();
                        std::thread::spawn(move || {
                            let reply = state_c.handle_ipc(env, false);
                            let _ = proxy_c.send_event(UserEvent::IpcReply(reply));
                        });
                    } else {
                        // All other IPC channels execute asynchronously off the GUI thread
                        ipc_pool.submit(env);
                    }
                }
                UserEvent::IpcReply(reply) => {
                    deliver_ipc_reply(&main_webview, &reply);
                }
                UserEvent::ToggleWindowVisibility => {
                    if is_hidden_in_tray {
                        restore_from_tray(&window, &main_webview, &state);
                        is_hidden_in_tray = false;
                    } else {
                        minimize_to_tray(&window, &main_webview, &state);
                        is_hidden_in_tray = true;
                    }
                }
                UserEvent::ShowWindow => {
                    initial_window_revealed = true;
                    if is_hidden_in_tray {
                        restore_from_tray(&window, &main_webview, &state);
                        is_hidden_in_tray = false;
                    } else {
                        leave_background_power_mode(&main_webview, &state);
                        window.set_visible(true);
                        window.set_minimized(false);
                        window.set_focus();
                    }
                    win32_native::bring_window_to_front(hwnd_raw);
                }
                UserEvent::DeepLink(url) => {
                    initial_window_revealed = true;
                    if is_hidden_in_tray {
                        restore_from_tray(&window, &main_webview, &state);
                        is_hidden_in_tray = false;
                    } else {
                        leave_background_power_mode(&main_webview, &state);
                        window.set_visible(true);
                        window.set_minimized(false);
                        window.set_focus();
                    }
                    win32_native::bring_window_to_front(hwnd_raw);
                    if main_ui_navigated {
                        deliver_host_event(&main_webview, "deep-link", json!(url));
                    } else {
                        *state.stored_deep_link.lock() = Some(url);
                    }
                }
                UserEvent::ShowTrayMenu => {
                    let cur_settings = state.settings.get();
                    let is_ru = cur_settings.language == "ru";
                    let studio_hk = if cur_settings.hotkey_studio.trim().is_empty() {
                        String::new()
                    } else {
                        format!(" ({})", cur_settings.hotkey_studio.trim())
                    };
                    let items = vec![
                        win32_native::NativeMenuItem {
                            id: "toggle".into(),
                            label: if is_hidden_in_tray {
                                if is_ru {
                                    "Показать Antigravity".into()
                                } else {
                                    "Show Antigravity".into()
                                }
                            } else if is_ru {
                                "Свернуть в трей".into()
                            } else {
                                "Minimize to Tray".into()
                            },
                            r#type: "normal".into(),
                            enabled: true,
                            checked: false,
                            submenu: Vec::new(),
                        },
                        win32_native::NativeMenuItem {
                            id: "lang".into(),
                            label: if is_ru {
                                "Язык: Русский → English".into()
                            } else {
                                "Language: English → Русский".into()
                            },
                            r#type: "normal".into(),
                            enabled: true,
                            checked: false,
                            submenu: Vec::new(),
                        },
                        win32_native::NativeMenuItem {
                            id: "studio".into(),
                            label: if is_ru {
                                format!("Открыть Studio{studio_hk}")
                            } else {
                                format!("Open Studio{studio_hk}")
                            },
                            r#type: "normal".into(),
                            enabled: true,
                            checked: false,
                            submenu: Vec::new(),
                        },
                        win32_native::NativeMenuItem {
                            id: "trim".into(),
                            label: if is_ru {
                                "Очистить ОЗУ (EcoQoS)".into()
                            } else {
                                "Trim RAM (EcoQoS)".into()
                            },
                            r#type: "normal".into(),
                            enabled: true,
                            checked: false,
                            submenu: Vec::new(),
                        },
                        win32_native::NativeMenuItem {
                            id: "sep".into(),
                            label: String::new(),
                            r#type: "separator".into(),
                            enabled: true,
                            checked: false,
                            submenu: Vec::new(),
                        },
                        win32_native::NativeMenuItem {
                            id: "quit".into(),
                            label: if is_ru {
                                "Выйти".into()
                            } else {
                                "Quit Ideal Antigravity".into()
                            },
                            r#type: "normal".into(),
                            enabled: true,
                            checked: false,
                            submenu: Vec::new(),
                        },
                    ];
                    if let Some(choice) = win32_native::show_native_context_menu(hwnd_raw, &items) {
                        match choice.as_str() {
                            "toggle" => {
                                if is_hidden_in_tray {
                                    restore_from_tray(&window, &main_webview, &state);
                                    is_hidden_in_tray = false;
                                } else {
                                    minimize_to_tray(&window, &main_webview, &state);
                                    is_hidden_in_tray = true;
                                }
                            }
                            "lang" => {
                                let next_lang = if is_ru { "en" } else { "ru" };
                                if let Ok(updated) = state
                                    .settings
                                    .update_patch(json!({ "language": next_lang }))
                                {
                                    deliver_host_event(
                                        &main_webview,
                                        "ideal:settings-pushed",
                                        serde_json::to_value(updated).unwrap_or(json!({})),
                                    );
                                }
                            }
                            "studio" => {
                                if is_hidden_in_tray {
                                    restore_from_tray(&window, &main_webview, &state);
                                    is_hidden_in_tray = false;
                                }
                                deliver_host_event(&main_webview, "ideal:open-studio", json!({}));
                            }
                            "trim" => {
                                // Only switch WebView2 memory target to Low when minimized/hidden;
                                // never permanently throttle an active foreground renderer.
                                #[cfg(windows)]
                                {
                                    if (is_hidden_in_tray || state.is_background_hidden())
                                        && state.settings.get().eco_qos_enabled
                                    {
                                        if let Ok(core_wv) =
                                            unsafe { main_webview.controller().CoreWebView2() }
                                        {
                                            win32_native::set_webview2_memory_low(&core_wv, true);
                                        }
                                    }
                                }
                                win32_native::trim_working_set();
                            }
                            "quit" => {
                                window.set_visible(false);
                                child_webviews.clear();
                                shutdown_clean(&state, hwnd_raw);
                                *control_flow = ControlFlow::Exit;
                            }
                            _ => {}
                        }
                    }
                }
                UserEvent::NotificationClicked => {
                    if is_hidden_in_tray {
                        restore_from_tray(&window, &main_webview, &state);
                        is_hidden_in_tray = false;
                    }
                    window.set_focus();
                    deliver_host_event(&main_webview, "notification:clicked", json!({}));
                }
                UserEvent::OpenStudio => {
                    if is_hidden_in_tray {
                        restore_from_tray(&window, &main_webview, &state);
                        is_hidden_in_tray = false;
                    }
                    deliver_host_event(&main_webview, "ideal:open-studio", json!({}));
                }
                UserEvent::WindowAction(act) => match act {
                    WindowAction::Minimize => {
                        if state.settings.get().minimize_to_tray {
                            minimize_to_tray(&window, &main_webview, &state);
                            is_hidden_in_tray = true;
                        } else {
                            window.set_minimized(true);
                            enter_background_power_mode(&main_webview, &state);
                        }
                    }
                    WindowAction::Maximize => {
                        window.set_maximized(true);
                        deliver_host_event(&main_webview, "window:maximized-changed", json!(true));
                    }
                    WindowAction::Unmaximize => {
                        window.set_maximized(false);
                        deliver_host_event(&main_webview, "window:maximized-changed", json!(false));
                    }
                    WindowAction::ToggleMaximize => {
                        let next = !window.is_maximized();
                        window.set_maximized(next);
                        *state.is_maximized.lock() = next;
                        deliver_host_event(&main_webview, "window:maximized-changed", json!(next));
                    }
                    WindowAction::StartDrag => {
                        let _ = window.drag_window();
                    }
                    WindowAction::StartResize(dir) => {
                        if let Some(d) = parse_resize_direction(&dir) {
                            let _ = window.drag_resize_window(d);
                        }
                    }
                    WindowAction::Close => {
                        window.set_visible(false);
                        child_webviews.clear();
                        shutdown_clean(&state, hwnd_raw);
                        *control_flow = ControlFlow::Exit;
                    }
                    WindowAction::ToggleDevTools => {
                        if main_webview.is_devtools_open() {
                            main_webview.close_devtools();
                        } else {
                            main_webview.open_devtools();
                        }
                    }
                    WindowAction::SetZoom(z) => {
                        let _ = main_webview.zoom(z);
                    }
                    WindowAction::SetDarkTitlebar(dark) => {
                        win32_native::set_dark_titlebar(hwnd_raw, dark);
                    }
                    WindowAction::SyncHotkeys { toggle, studio } => {
                        win32_native::register_global_hotkey(
                            hwnd_raw,
                            win32_native::HOTKEY_ID_TOGGLE,
                            &toggle,
                        );
                        win32_native::register_global_hotkey(
                            hwnd_raw,
                            win32_native::HOTKEY_ID_STUDIO,
                            &studio,
                        );
                    }
                    WindowAction::SyncEcoQos => {
                        let low = state.should_apply_eco_qos();
                        #[cfg(windows)]
                        {
                            if let Ok(core_wv) =
                                unsafe { main_webview.controller().CoreWebView2() }
                            {
                                win32_native::set_webview2_memory_low(&core_wv, low);
                            }
                        }
                    }
                    WindowAction::TrimMemory => {
                        // Never lock an active foreground WebView2 into Low memory mode
                        #[cfg(windows)]
                        {
                            if state.should_apply_eco_qos() {
                                if let Ok(core_wv) =
                                    unsafe { main_webview.controller().CoreWebView2() }
                                {
                                    win32_native::set_webview2_memory_low(&core_wv, true);
                                }
                            }
                        }
                        win32_native::trim_working_set();
                    }
                    WindowAction::Relaunch => {
                        if let Ok(exe) = std::env::current_exe() {
                            let _ = std::process::Command::new(exe).spawn();
                        }
                        shutdown_clean(&state, hwnd_raw);
                        *control_flow = ControlFlow::Exit;
                    }
                    WindowAction::EmitEvent { channel, payload } => {
                        deliver_host_event(&main_webview, &channel, payload);
                    }
                    WindowAction::SyncWcvCommands => {
                        sync_wcv_child_views(&window, &mut web_context, &state, &mut child_webviews);
                    }
                },
            },
            Event::WindowEvent {
                event: WindowEvent::Resized(_) | WindowEvent::Focused(_),
                ..
            } => {
                let maximized = window.is_maximized();
                let changed_max = {
                    let mut m = state.is_maximized.lock();
                    if *m != maximized {
                        *m = maximized;
                        true
                    } else {
                        false
                    }
                };
                if changed_max {
                    deliver_host_event(&main_webview, "window:maximized-changed", json!(maximized));
                }
                if !is_hidden_in_tray {
                    let minimized = window.is_minimized();
                    if minimized && !state.is_background_hidden() {
                        enter_background_power_mode(&main_webview, &state);
                    } else if !minimized && state.is_background_hidden() {
                        leave_background_power_mode(&main_webview, &state);
                    }
                }
            }
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                window.set_visible(false);
                child_webviews.clear();
                shutdown_clean(&state, hwnd_raw);
                *control_flow = ControlFlow::Exit;
            }
            Event::LoopDestroyed => {
                shutdown_clean(&state, hwnd_raw);
            }
            _ => {}
        }
    });
}

fn deliver_ipc_json(webview: &WebView, json_payload: &str) {
    #[cfg(windows)]
    {
        if let Ok(core_wv) = unsafe { webview.controller().CoreWebView2() } {
            if win32_native::post_web_message_json(&core_wv, json_payload) {
                return;
            }
        }
    }
    let script = format!("window.__IDEAL_IPC_RECV__?.({json_payload});");
    let _ = webview.evaluate_script(&script);
}

fn deliver_ipc_reply(webview: &WebView, reply: &IpcReply) {
    if let Ok(payload) = serde_json::to_string(reply) {
        deliver_ipc_json(webview, &payload);
    }
}

fn deliver_host_event(webview: &WebView, channel: &str, payload: serde_json::Value) {
    let msg = json!({ "type": "event", "channel": channel, "payload": payload });
    deliver_ipc_json(webview, &msg.to_string());
}

fn boot_language_server_background(state: &Arc<AppState>) -> Result<String, String> {
    let install = state.install.clone().ok_or_else(|| {
        "Official Google Antigravity installation (language_server.exe) not found. Install Antigravity or set IDEAL_AGY_LS_BIN."
            .to_string()
    })?;

    // Prepare isolated SHA-256-keyed --web_bundle_path cache (strictly read-only on language_server.exe!)
    let web_bundle_path = match prepare_isolated_bundle(
        &install.language_server_bin,
        &state.paths.bundle_cache_dir,
    ) {
        Ok(prep) => {
            log::info!(
                "Isolated web bundle ready (cache_hit={}, entries={}, hooks={:?})",
                prep.cache_hit,
                prep.manifest.entry_count,
                prep.manifest.hooks
            );
            Some(prep.bundle_dir)
        }
        Err(err) => {
            log::warn!(
                "Bundle cache skipped ({err}); launching language_server with its built-in web UI"
            );
            None
        }
    };

    let cfg = LanguageServerConfig {
        install,
        paths: state.paths.clone(),
        web_bundle_path,
        host_bridge_url: Some(state.host_bridge.url()),
        host_bridge_token: Some(state.host_bridge.token().to_string()),
        wsl_distro: None,
        wsl_binary_path: None,
    };

    let on_open_url = Arc::new(|url: String| {
        win32_native::shell_open_path_or_url(&url);
    });

    state.ls_manager.start(cfg, Some(on_open_url))?;
    state
        .ls_manager
        .build_authenticated_ui_url("dark")
        .ok_or_else(|| "Failed to build authenticated Language Server URL".to_string())
}

fn enter_background_power_mode(webview: &WebView, state: &AppState) {
    state.set_background_hidden(true);
    if state.should_apply_eco_qos() {
        #[cfg(windows)]
        {
            if let Ok(core_wv) = unsafe { webview.controller().CoreWebView2() } {
                win32_native::set_webview2_memory_low(&core_wv, true);
            }
        }
        win32_native::trim_working_set();
    }
}

fn leave_background_power_mode(webview: &WebView, state: &AppState) {
    state.set_background_hidden(false);
    #[cfg(windows)]
    {
        if let Ok(core_wv) = unsafe { webview.controller().CoreWebView2() } {
            win32_native::set_webview2_memory_low(&core_wv, false);
        }
    }
}

fn minimize_to_tray(window: &tao::window::Window, webview: &WebView, state: &AppState) {
    window.set_visible(false);
    enter_background_power_mode(webview, state);
}

fn restore_from_tray(window: &tao::window::Window, webview: &WebView, state: &AppState) {
    leave_background_power_mode(webview, state);
    window.set_visible(true);
    window.set_minimized(false);
    window.set_focus();
}

fn shutdown_clean(state: &AppState, hwnd_raw: isize) {
    win32_native::unregister_global_hotkey(hwnd_raw, win32_native::HOTKEY_ID_TOGGLE);
    win32_native::unregister_global_hotkey(hwnd_raw, win32_native::HOTKEY_ID_STUDIO);
    win32_native::remove_tray_icon(hwnd_raw);
    state.computer_use.shutdown_helper();
    state.ls_manager.stop();
}

/// Applies queued embedded Agent Browser (`wcv:*`) child WebView2 commands inside the main HWND,
/// sharing the single `WebContext` (and identical WebView2 environment args) so child tabs never
/// spawn redundant browser environments.
fn sync_wcv_child_views(
    window: &tao::window::Window,
    web_context: &mut WebContext,
    state: &AppState,
    views: &mut HashMap<String, WebView>,
) {
    for cmd in state.wcv.drain_host_commands() {
        match cmd {
            WcvHostCommand::Acquire { tab_key, url } => {
                if views.contains_key(&tab_key) {
                    continue;
                }
                let target_url = normalize_url_for_platform(&url);
                let mut child_builder = WebViewBuilder::with_web_context(web_context)
                    .with_url(&target_url)
                    .with_bounds(Rect {
                        position: LogicalPosition::new(0.0, 0.0).into(),
                        size: LogicalSize::new(1.0, 1.0).into(),
                    })
                    .with_visible(false);
                #[cfg(windows)]
                {
                    child_builder = child_builder
                        .with_additional_browser_args(WEBVIEW2_BROWSER_ARGS)
                        .with_browser_accelerator_keys(true);
                }
                if let Ok(wv) = child_builder.build_as_child(window) {
                    views.insert(tab_key, wv);
                }
            }
            WcvHostCommand::Show { tab_key, bounds } => {
                if let Some(wv) = views.get(&tab_key) {
                    let _ = wv.set_bounds(Rect {
                        position: LogicalPosition::new(bounds.x, bounds.y).into(),
                        size: LogicalSize::new(bounds.width.max(1.0), bounds.height.max(1.0))
                            .into(),
                    });
                    let _ = wv.set_visible(true);
                }
            }
            WcvHostCommand::Hide { tab_key } => {
                if let Some(wv) = views.get(&tab_key) {
                    let _ = wv.set_visible(false);
                }
            }
            WcvHostCommand::SetBounds { tab_key, bounds } => {
                if let Some(wv) = views.get(&tab_key) {
                    let _ = wv.set_bounds(Rect {
                        position: LogicalPosition::new(bounds.x, bounds.y).into(),
                        size: LogicalSize::new(bounds.width.max(1.0), bounds.height.max(1.0))
                            .into(),
                    });
                }
            }
            WcvHostCommand::Navigate { tab_key, url } => {
                if let Some(wv) = views.get(&tab_key) {
                    let target_url = normalize_url_for_platform(&url);
                    let _ = wv.load_url(&target_url);
                }
            }
            WcvHostCommand::Control { tab_key, action } => {
                if let Some(wv) = views.get(&tab_key) {
                    match action.as_str() {
                        "back" => {
                            let _ = wv.evaluate_script("history.back()");
                        }
                        "forward" => {
                            let _ = wv.evaluate_script("history.forward()");
                        }
                        "reload" => {
                            let _ = wv.evaluate_script("location.reload()");
                        }
                        "stop" => {
                            let _ = wv.evaluate_script("window.stop()");
                        }
                        _ => {}
                    }
                }
            }
            WcvHostCommand::Elevate { tab_key, focus } => {
                if let Some(wv) = views.get(&tab_key) {
                    let _ = wv.set_visible(true);
                    if focus {
                        let _ = wv.focus();
                    }
                }
            }
            WcvHostCommand::Demote { tab_key } => {
                if let Some(wv) = views.get(&tab_key) {
                    let _ = wv.set_visible(false);
                }
            }
            WcvHostCommand::EvalJs { tab_key, script } => {
                if let Some(wv) = views.get(&tab_key) {
                    let _ = wv.evaluate_script(&script);
                }
            }
            WcvHostCommand::Dispose { tab_key } => {
                views.remove(&tab_key);
            }
        }
    }
}

fn to_wry_response(resp: StreamResponse) -> HttpResponse<std::borrow::Cow<'static, [u8]>> {
    let mut builder = HttpResponse::builder().status(resp.status);
    for (k, v) in resp.headers {
        builder = builder.header(k, v);
    }
    builder
        .body(std::borrow::Cow::Owned(resp.body))
        .unwrap_or_else(|_| {
            HttpResponse::builder()
                .status(500)
                .body(std::borrow::Cow::Borrowed(&b"Internal stream error"[..]))
                .expect("static 500 response")
        })
}
