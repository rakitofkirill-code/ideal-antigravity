pub mod app_paths;
pub mod bundle_cache;
pub mod chrome_cookies;
pub mod computer_use;
pub mod host_bridge;
pub mod ipc_router;
pub mod language_server;
pub mod remote_env;
pub mod script_jail;
pub mod storage;
pub mod streaming;
pub mod updater;
pub mod wcv_browser;
pub mod webview_host;
pub mod win32_native;

pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}
