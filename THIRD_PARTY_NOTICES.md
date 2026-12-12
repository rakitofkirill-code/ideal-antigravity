# Third-Party Notices

This project includes third-party open-source components under permissive licenses compatible with MIT:

## 1. Russian Localization Dictionary & Dynamic Rules (`assets/i18n/`)
- **Source:** [Ivan0967pro/Rudex](https://github.com/Ivan0967pro/Rudex) (`dictionary-ru.json`, `dynamic-rules-ru.js`)
- **Copyright:** Copyright (c) 2026 Ivan0967pro
- **License:** MIT License

## 2. Vendored `wry` 0.47.2 (`vendor/wry/`)
- **Source:** [tauri-apps/wry](https://github.com/tauri-apps/wry)
- **Modification:** Renamed WebView2 injected global `window.ipc` to `window.__ideal_wry_ipc` in `vendor/wry/src/webview2/mod.rs` to prevent a top-level identifier collision with Antigravity `2.40.0`'s `main.js`.
- **License:** Apache-2.0 OR MIT
