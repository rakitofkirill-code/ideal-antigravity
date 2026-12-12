<div align="center">
  <img src="docs/images/banner-hero.png" alt="Ideal Antigravity — Native Rust + WebView2 Host" width="100%" />

  <br /><br />

  **[Русский](README.md)** · **English** · **[Download Latest Release](https://github.com/rakitofkirill-code/ideal-antigravity/releases/latest)**

  <br />

  [![Build & Release](https://img.shields.io/github/actions/workflow/status/rakitofkirill-code/ideal-antigravity/release.yml?branch=main&style=flat-square&color=27272a&label=CI%20%2F%20Release)](https://github.com/rakitofkirill-code/ideal-antigravity/actions)
  [![Latest Release](https://img.shields.io/github/v/release/rakitofkirill-code/ideal-antigravity?style=flat-square&color=27272a&label=Release)](https://github.com/rakitofkirill-code/ideal-antigravity/releases/latest)
  [![License: MIT](https://img.shields.io/badge/License-MIT-27272a?style=flat-square)](LICENSE)
  [![Platform](https://img.shields.io/badge/Windows-10%20%2F%2011%20x64-27272a?style=flat-square)](#download--install)
</div>

---

**Ideal Antigravity** is a fast, lightweight native Windows desktop host built with **Rust + system WebView2** for official **Google Antigravity 2.40.0+**.

It replaces the Electron Main/Node layer (~247 MB binary) with a tiny native Rust host (~2.53 MiB) while preserving **100% compatibility** with your Google account, skills, plugins (`plugin://`), hooks, MCP servers, MCP App Views, Agent Browser, WSL/SSH, and official `language_server.exe` (strictly read-only, never modified).

---

## Key Capabilities

- **Native Rust Host + System WebView2:**
  - Startup anti-flash pipeline (DWM dark frame + `WM_ERASEBKGND` `#131313` + pre-paint reveal) with zero white flash.
  - Background-only Windows 11 **EcoQoS** (`ProcessPowerThrottling`), `MemoryUsageTargetLevel::Low`, and working-set trim when hidden in tray (active foreground window is never throttled).
  - Window close (`×`) and `Alt+F4` terminate cleanly together with `language_server.exe`.
- **Clean-Room Local File & Subagent UX (Antigravity `2.40.0+`):**
  - Sleek dark icon right-click context menu on every file pill (`[data-uri]`, `.inline-pill`, attachments, changed files): *Open in default app*, *Show in Explorer*, *Copy path*, *Copy relative path*, *Open in side panel*, *QuickLook preview*, *Mention in chat*.
  - `>20 MiB` / binary / `Alt`-drop `@path` chips + HTTP Range 206 streaming (`agy-local-preview://`) for 1 GB+ media without bloating RAM.
  - Subagent-tab image clicks open in a **QuickLook gallery lightbox** (zoom-to-cursor, pan, `← / →`, `Esc` returns cleanly without losing the subagent tab).
  - Actual executed subagent model badges (`≠` / `↻` / `Model not specified`) in subagent cards and tab headers.
- **Codex-Style Profile & Token Activity Dashboard (`Settings → Account`):**
  - Pure-Rust transcript scanner (`~224 ms` for 250+ sessions) rendering a 52-week heatmap (`Daily / Weekly / Cumulative`), lifetime & peak tokens, streaks, skills used, and top plugins.
- **Ideal Studio (`Alt+Shift+S`) & Live RU/EN Switch:**
  - Toggle Russian/English UI (4,150+ strings) without reloading via header button; 0 MB / 0% CPU when disabled.
  - Streamed wallpapers (`agy-media://`), system fonts (`EnumFontFamiliesExW`), presets, auto-saved per-chat drafts with revision restore, and ZIP export.
- **Native Bootstrapper (`IdealAntigravity-Setup.exe`) & GitHub Auto-Updater:**
  - Self-contained ~904 KiB Win32 installer checks/installs WebView2 Runtime, pulls latest releases over WinHTTP HTTPS, verifies SHA-256, creates COM `IShellLinkW` shortcuts, and registers `antigravity://` OAuth callbacks.
  - In-app top-right update banner + Studio updater panel with background checking, optional auto-download, and atomic `--apply-update` binary swap with `.old` rollback.

---

## Download & Install

1. Download **`IdealAntigravity-Setup.exe`** (or portable **`IdealAntigravity-x86_64-windows-msvc.zip`**) from **[Releases](https://github.com/rakitofkirill-code/ideal-antigravity/releases/latest)**.
2. Run `IdealAntigravity-Setup.exe` and click **Install** (supports `--silent`, `--local-dir`, `--uninstall`).
3. Ensure official [Google Antigravity](https://antigravity.google/) is installed so `language_server.exe` is auto-discovered read-only.

---

## Build from Source

Compiles on both **`x86_64-pc-windows-msvc`** and **`x86_64-pc-windows-gnu`** with zero C compiler dependencies:

```powershell
# MSVC
$env:IDEAL_AGY_UPDATE_REPO = "rakitofkirill-code/ideal-antigravity"
cargo test --all-targets
cargo build --release

# GNU (handles non-ASCII Windows paths automatically)
powershell -ExecutionPolicy Bypass -File .\scripts\build-gnu.ps1 -Action all
```

---

## License & Security

- **Zero binary patching:** never modifies `language_server.exe` or Google's install folder. Web bundle hooks run strictly in an isolated SHA-256 cache under `%LOCALAPPDATA%\IdealAntigravity\bundle-cache`.
- Licensed under the **[MIT License](LICENSE)**. Third-party attributions are in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
