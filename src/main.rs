#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use ideal_antigravity::app_paths::{discover_antigravity_install, AppPaths};
use ideal_antigravity::host_bridge::HostBridgeServer;
use ideal_antigravity::ipc_router::AppState;
use ideal_antigravity::webview_host::{run_desktop_host, MAIN_WINDOW_TITLE};
use ideal_antigravity::win32_native::SingleInstanceGuard;
use std::path::PathBuf;
use std::sync::Arc;

fn main() {
    let args: Vec<String> = std::env::args().collect();

    // Support lightweight CLI diagnostics without opening a GUI window
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("Ideal Antigravity {}", ideal_antigravity::version());
        return;
    }

    // Handle self-update helper mode before acquiring SingleInstanceGuard
    if let Some(code) = ideal_antigravity::updater::run_apply_update_cli(&args) {
        std::process::exit(code);
    }
    ideal_antigravity::updater::cleanup_after_update(&args);

    let ls_override = args
        .windows(2)
        .find(|w| w[0] == "--ls-bin")
        .map(|w| PathBuf::from(&w[1]));

    let deep_link_arg = args
        .iter()
        .skip(1)
        .find(|a| a.starts_with("antigravity://"))
        .cloned();

    // Enforce single-instance on desktop startup; if already running, forward any
    // `antigravity://` OAuth deep link via WM_COPYDATA and restore the active window.
    let _instance_guard = match SingleInstanceGuard::acquire(
        "Local\\IdealAntigravitySingleInstanceMutex",
        MAIN_WINDOW_TITLE,
        deep_link_arg.as_deref(),
    ) {
        Ok(g) => g,
        Err(msg) => {
            eprintln!("{msg}");
            return;
        }
    };

    let paths = match AppPaths::resolve() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("Fatal: {e}");
            std::process::exit(1);
        }
    };
    if let Err(e) = paths.ensure_dirs() {
        eprintln!("Fatal: cannot create app data directories: {e}");
        std::process::exit(1);
    }

    let install = discover_antigravity_install(ls_override.as_deref());

    let host_bridge = match HostBridgeServer::start() {
        Ok(b) => Arc::new(b),
        Err(e) => {
            eprintln!("Fatal: cannot start HostBridge server: {e}");
            std::process::exit(1);
        }
    };

    let state = Arc::new(AppState::new(paths, install, host_bridge));
    if let Some(link) = deep_link_arg {
        *state.stored_deep_link.lock() = Some(link);
    }

    // Register per-user `antigravity://` URI handler so Google OAuth browser callbacks
    // (`antigravity://oauth-success`) return directly to this window instead of stock Electron.
    if state.settings.get().register_protocol_handler {
        if let Ok(exe) = std::env::current_exe() {
            let official_ico = ideal_antigravity::win32_native::resolve_official_icon_path(
                state.install.as_ref().map(|i| i.install_root.as_path()),
            );
            if let Err(err) = ideal_antigravity::win32_native::register_antigravity_protocol_handler(
                &exe,
                official_ico.as_deref(),
            ) {
                log::warn!("Could not register antigravity:// protocol handler: {err}");
            }
        }
    }

    if let Err(err) = run_desktop_host(state) {
        eprintln!("Ideal Antigravity host error: {err}");
        std::process::exit(1);
    }
}
