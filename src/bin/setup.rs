#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use ideal_antigravity::app_paths::AppPaths;
use ideal_antigravity::storage::SettingsStore;
use ideal_antigravity::updater::{
    default_install_dir, ensure_webview2_runtime, extract_update_zip, fetch_latest_release,
    http_download_to_file_sha256, install_from_staged_dir, is_webview2_runtime_installed,
    normalize_update_source, uninstall_installation, InstallOptions, DEFAULT_UPDATE_REPO,
};
use ideal_antigravity::win32_native;
use std::fs;
use std::path::{Path, PathBuf};

fn cli_val(args: &[String], flag: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == flag).map(|w| w[1].clone())
}

fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

fn detect_local_source(exe_dir: &Path) -> Option<PathBuf> {
    if exe_dir.join("IdealAntigravity.exe").is_file() {
        return Some(exe_dir.to_path_buf());
    }
    if let Ok(rd) = fs::read_dir(exe_dir) {
        for entry in rd.flatten() {
            let p = entry.path();
            if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
                let lower = name.to_ascii_lowercase();
                if lower.starts_with("idealantigravity") && lower.ends_with(".zip") {
                    return Some(p);
                }
            }
        }
    }
    None
}

fn detect_initial_repo() -> String {
    if !DEFAULT_UPDATE_REPO.trim().is_empty() {
        return DEFAULT_UPDATE_REPO.trim().to_string();
    }
    if let Ok(paths) = AppPaths::resolve() {
        if paths.settings_path.is_file() {
            let st = SettingsStore::open(paths.settings_path).get();
            if !st.update_repo.trim().is_empty() {
                return st.update_repo.trim().to_string();
            }
        }
    }
    String::new()
}

fn run_install_pipeline<F>(
    local_override: Option<&Path>,
    repo_or_manifest: &str,
    install_dir: &Path,
    create_desktop: bool,
    create_shortcuts: bool,
    register_system: bool,
    mut on_progress: F,
) -> Result<PathBuf, String>
where
    F: FnMut(u8, &str),
{
    let self_exe = std::env::current_exe().ok();
    let self_dir = self_exe
        .as_deref()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));

    let temp_root = std::env::temp_dir().join(format!("ideal-agy-setup-{}", std::process::id()));
    let _ = fs::remove_dir_all(&temp_root);
    fs::create_dir_all(&temp_root).map_err(|e| format!("Cannot create temp dir: {e}"))?;

    let outcome = (|| -> Result<PathBuf, String> {
        if !is_webview2_runtime_installed() {
            on_progress(10, "Проверка и установка WebView2 Runtime...");
            ensure_webview2_runtime(&temp_root, |msg| on_progress(18, msg))?;
        }

        let staged_root: PathBuf;
        let version: String;

        let local_candidate = local_override
            .map(Path::to_path_buf)
            .or_else(|| detect_local_source(&self_dir));

        if let Some(src) = local_candidate {
            if src.is_dir() && src.join("IdealAntigravity.exe").is_file() {
                on_progress(55, "Копирование локальных файлов лаунчера...");
                staged_root = src;
                version = ideal_antigravity::version().to_string();
            } else if src.is_file() {
                on_progress(55, "Распаковка локального архива...");
                staged_root = extract_update_zip(&src, &temp_root.join("extracted"), None)?;
                version = ideal_antigravity::version().to_string();
            } else {
                return Err(format!("Локальный источник не найден: {}", src.display()));
            }
        } else {
            let source = normalize_update_source(repo_or_manifest).ok_or_else(|| {
                "Укажите репозиторий GitHub (owner/repo) или прямую HTTPS-ссылку на latest.json"
                    .to_string()
            })?;
            on_progress(25, "Поиск последнего релиза...");
            let manifest = fetch_latest_release(&source)?;
            version = manifest.version.clone();

            let zip_file = temp_root.join("release.zip");
            on_progress(35, &format!("Скачивание {version}..."));
            let _ = http_download_to_file_sha256(&manifest.download_url, &zip_file, |got, tot| {
                let dl_pct = match tot {
                    Some(t) if t > 0 => ((got * 45) / t).min(45) as u8,
                    _ => 10,
                };
                let mb = (got as f64) / (1024.0 * 1024.0);
                on_progress(
                    35 + dl_pct,
                    &format!("Скачивание {version} ({mb:.1} МБ)..."),
                );
            })?;

            on_progress(84, "Проверка SHA-256 и распаковка...");
            staged_root = extract_update_zip(
                &zip_file,
                &temp_root.join("extracted"),
                manifest.sha256.as_deref(),
            )?;
        }

        on_progress(92, "Установка и регистрация ярлыков...");
        let installed = install_from_staged_dir(
            &staged_root,
            self_exe.as_deref(),
            &InstallOptions {
                install_dir: install_dir.to_path_buf(),
                create_desktop_shortcut: create_desktop,
                create_shortcuts,
                register_system,
                version: version.clone(),
            },
        )?;

        if !repo_or_manifest.trim().is_empty() {
            if let Ok(paths) = AppPaths::resolve() {
                let store = SettingsStore::open(paths.settings_path);
                let _ = store.update_patch(serde_json::json!({
                    "updateRepo": repo_or_manifest.trim(),
                }));
            }
        }

        on_progress(100, "Готово! Ideal Antigravity установлен.");
        Ok(installed)
    })();

    let _ = fs::remove_dir_all(&temp_root);
    outcome
}

#[cfg(windows)]
mod gui {
    use super::*;
    use parking_lot::Mutex;
    use std::sync::Arc;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows::Win32::Graphics::Gdi::{
        BeginPaint, CreateFontW, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint, FillRect,
        FrameRect, InvalidateRect, RoundRect, SelectObject, SetBkColor, SetBkMode, SetTextColor,
        CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DT_CENTER, DT_LEFT,
        DT_SINGLELINE, DT_VCENTER, DT_WORDBREAK, FF_DONTCARE, FW_NORMAL, FW_SEMIBOLD, HBRUSH, HDC,
        HFONT, HGDIOBJ, OUT_DEFAULT_PRECIS, PAINTSTRUCT, TRANSPARENT,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Controls::{DRAWITEMSTRUCT, ODS_DISABLED, ODS_SELECTED};
    use windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect,
        GetMessageW, GetSystemMetrics, GetWindowTextLengthW, GetWindowTextW, LoadCursorW,
        MessageBoxW, PostMessageW, PostQuitMessage, RegisterClassW, SendMessageW, SetWindowTextW,
        ShowWindow, TranslateMessage, BS_OWNERDRAW, CW_USEDEFAULT, ES_AUTOHSCROLL, GWL_USERDATA,
        HMENU, IDC_ARROW, MB_ICONERROR, MB_ICONINFORMATION, MB_OK, MSG, SM_CXSCREEN, SM_CYSCREEN,
        SW_HIDE, SW_SHOW, WM_APP, WM_COMMAND, WM_CREATE, WM_CTLCOLOREDIT, WM_DESTROY, WM_DRAWITEM,
        WM_ERASEBKGND, WM_PAINT, WM_SETFONT, WNDCLASSW, WS_CAPTION, WS_CHILD, WS_CLIPCHILDREN,
        WS_MINIMIZEBOX, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
    };

    const ID_EDIT_REPO: i32 = 101;
    const ID_CHK_DESKTOP: i32 = 102;
    const ID_BTN_PRIMARY: i32 = 103;
    const ID_BTN_SECONDARY: i32 = 104;
    const WM_SETUP_PROGRESS: u32 = WM_APP + 1;
    const WM_SETUP_DONE: u32 = WM_APP + 2;

    const COL_BG: u32 = 0x0014_1414;
    const COL_CARD: u32 = 0x001C_1C1E;
    const COL_BORDER: u32 = 0x002E_2E32;
    const COL_INPUT_BG: u32 = 0x0020_2024;
    const COL_TEXT: u32 = 0x00F2_F2F4;
    const COL_MUTED: u32 = 0x009C_9CA3;
    const COL_ACCENT: u32 = 0x00EC_ECEE;
    const COL_ACCENT_TEXT: u32 = 0x0014_1414;
    const COL_ERR: u32 = 0x0071_71F8;

    #[derive(Clone)]
    struct UiProgress {
        pct: u8,
        status: String,
    }

    struct SetupState {
        install_dir: PathBuf,
        has_local_source: bool,
        repo_input: String,
        create_desktop: bool,
        busy: bool,
        finished_exe: Option<PathBuf>,
        error_msg: Option<String>,
        progress: Arc<Mutex<UiProgress>>,
        hwnd_edit: HWND,
        hwnd_chk: HWND,
        hwnd_primary: HWND,
        hwnd_secondary: HWND,
        brush_bg: HBRUSH,
        brush_input: HBRUSH,
        font_title: HFONT,
        font_body: HFONT,
        font_small: HFONT,
        icons: win32_native::LoadedAppIcons,
    }

    pub fn show_info_box(title: &str, text: &str, is_err: bool) {
        let t_w = win32_native::to_wide_null(title);
        let b_w = win32_native::to_wide_null(text);
        let flags = if is_err {
            MB_OK | MB_ICONERROR
        } else {
            MB_OK | MB_ICONINFORMATION
        };
        unsafe {
            MessageBoxW(
                HWND::default(),
                PCWSTR(b_w.as_ptr()),
                PCWSTR(t_w.as_ptr()),
                flags,
            );
        }
    }

    fn make_font(pt_h: i32, weight: u32) -> HFONT {
        let face = win32_native::to_wide_null("Segoe UI");
        unsafe {
            CreateFontW(
                pt_h,
                0,
                0,
                0,
                weight as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET.0 as u32,
                OUT_DEFAULT_PRECIS.0 as u32,
                CLIP_DEFAULT_PRECIS.0 as u32,
                CLEARTYPE_QUALITY.0 as u32,
                DEFAULT_PITCH.0 as u32 | FF_DONTCARE.0 as u32,
                PCWSTR(face.as_ptr()),
            )
        }
    }

    fn read_edit_text(hwnd: HWND) -> String {
        unsafe {
            let len = GetWindowTextLengthW(hwnd);
            if len <= 0 {
                return String::new();
            }
            let mut buf = vec![0u16; len as usize + 2];
            let copied = GetWindowTextW(hwnd, &mut buf);
            String::from_utf16_lossy(&buf[..copied as usize])
        }
    }

    pub fn run_gui(initial_repo: String) -> i32 {
        let self_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| PathBuf::from("."));
        let has_local = detect_local_source(&self_dir).is_some();
        let install_dir = default_install_dir();
        let already_installed = install_dir.join("IdealAntigravity.exe").is_file();

        let official = ideal_antigravity::app_paths::discover_antigravity_install(None);
        let icons =
            win32_native::LoadedAppIcons::load(official.as_ref().map(|i| i.install_root.as_path()));

        let state = Box::new(SetupState {
            install_dir,
            has_local_source: has_local,
            repo_input: initial_repo,
            create_desktop: true,
            busy: false,
            finished_exe: None,
            error_msg: None,
            progress: Arc::new(Mutex::new(UiProgress {
                pct: 0,
                status: if has_local {
                    if already_installed {
                        "Найден локальный пакет. Готово к обновлению.".into()
                    } else {
                        "Найден локальный пакет. Готово к установке.".into()
                    }
                } else {
                    "Укажите GitHub-репозиторий или манифест обновлений.".into()
                },
            })),
            hwnd_edit: HWND::default(),
            hwnd_chk: HWND::default(),
            hwnd_primary: HWND::default(),
            hwnd_secondary: HWND::default(),
            brush_bg: unsafe { CreateSolidBrush(COLORREF(COL_BG)) },
            brush_input: unsafe { CreateSolidBrush(COLORREF(COL_INPUT_BG)) },
            font_title: make_font(-20, FW_SEMIBOLD.0),
            font_body: make_font(-14, FW_NORMAL.0),
            font_small: make_font(-12, FW_NORMAL.0),
            icons,
        });
        let state_ptr = Box::into_raw(state);

        unsafe extern "system" fn wnd_proc(
            hwnd: HWND,
            msg: u32,
            wparam: WPARAM,
            lparam: LPARAM,
        ) -> LRESULT {
            let st_ptr =
                windows::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(hwnd, GWL_USERDATA)
                    as *mut SetupState;

            match msg {
                WM_CREATE => {
                    let cs = &*(lparam.0
                        as *const windows::Win32::UI::WindowsAndMessaging::CREATESTRUCTW);
                    let ptr = cs.lpCreateParams as *mut SetupState;
                    windows::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(
                        hwnd,
                        GWL_USERDATA,
                        ptr as isize,
                    );
                    let st = &mut *ptr;
                    win32_native::configure_frameless_window_dwm(hwnd.0 as isize, true);
                    st.icons.apply_to_window(hwnd.0 as isize);

                    let hinst = GetModuleHandleW(None).unwrap_or_default();
                    let edit_cls = win32_native::to_wide_null("EDIT");
                    let btn_cls = win32_native::to_wide_null("BUTTON");
                    let repo_w = win32_native::to_wide_null(&st.repo_input);

                    st.hwnd_edit = CreateWindowExW(
                        Default::default(),
                        PCWSTR(edit_cls.as_ptr()),
                        PCWSTR(repo_w.as_ptr()),
                        WS_CHILD
                            | WS_VISIBLE
                            | WS_TABSTOP
                            | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(
                                ES_AUTOHSCROLL as u32,
                            ),
                        28,
                        126,
                        464,
                        28,
                        hwnd,
                        HMENU(ID_EDIT_REPO as isize as *mut core::ffi::c_void),
                        hinst,
                        None,
                    )
                    .unwrap_or_default();
                    let _ = SendMessageW(
                        st.hwnd_edit,
                        WM_SETFONT,
                        WPARAM(st.font_body.0 as usize),
                        LPARAM(1),
                    );
                    if st.has_local_source {
                        let _ = ShowWindow(st.hwnd_edit, SW_HIDE);
                    }

                    st.hwnd_chk = CreateWindowExW(
                        Default::default(),
                        PCWSTR(btn_cls.as_ptr()),
                        PCWSTR(
                            win32_native::to_wide_null("Создать ярлык на рабочем столе").as_ptr(),
                        ),
                        WS_CHILD
                            | WS_VISIBLE
                            | WS_TABSTOP
                            | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(
                                BS_OWNERDRAW as u32,
                            ),
                        24,
                        if st.has_local_source { 126 } else { 166 },
                        320,
                        24,
                        hwnd,
                        HMENU(ID_CHK_DESKTOP as isize as *mut core::ffi::c_void),
                        hinst,
                        None,
                    )
                    .unwrap_or_default();

                    let already = st.install_dir.join("IdealAntigravity.exe").is_file();
                    let primary_lbl = if already {
                        "Обновить"
                    } else {
                        "Установить"
                    };
                    st.hwnd_primary = CreateWindowExW(
                        Default::default(),
                        PCWSTR(btn_cls.as_ptr()),
                        PCWSTR(win32_native::to_wide_null(primary_lbl).as_ptr()),
                        WS_CHILD
                            | WS_VISIBLE
                            | WS_TABSTOP
                            | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(
                                BS_OWNERDRAW as u32,
                            ),
                        342,
                        266,
                        150,
                        36,
                        hwnd,
                        HMENU(ID_BTN_PRIMARY as isize as *mut core::ffi::c_void),
                        hinst,
                        None,
                    )
                    .unwrap_or_default();

                    st.hwnd_secondary = CreateWindowExW(
                        Default::default(),
                        PCWSTR(btn_cls.as_ptr()),
                        PCWSTR(win32_native::to_wide_null("Отмена").as_ptr()),
                        WS_CHILD
                            | WS_VISIBLE
                            | WS_TABSTOP
                            | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(
                                BS_OWNERDRAW as u32,
                            ),
                        226,
                        266,
                        104,
                        36,
                        hwnd,
                        HMENU(ID_BTN_SECONDARY as isize as *mut core::ffi::c_void),
                        hinst,
                        None,
                    )
                    .unwrap_or_default();

                    LRESULT(0)
                }
                WM_ERASEBKGND => {
                    if !st_ptr.is_null() {
                        let st = &*st_ptr;
                        let mut rc = RECT::default();
                        if GetClientRect(hwnd, &mut rc).is_ok() {
                            let _ =
                                FillRect(HDC(wparam.0 as *mut core::ffi::c_void), &rc, st.brush_bg);
                            return LRESULT(1);
                        }
                    }
                    DefWindowProcW(hwnd, msg, wparam, lparam)
                }
                WM_CTLCOLOREDIT => {
                    if !st_ptr.is_null() {
                        let st = &*st_ptr;
                        let hdc = HDC(wparam.0 as *mut core::ffi::c_void);
                        SetTextColor(hdc, COLORREF(COL_TEXT));
                        SetBkColor(hdc, COLORREF(COL_INPUT_BG));
                        return LRESULT(st.brush_input.0 as isize);
                    }
                    DefWindowProcW(hwnd, msg, wparam, lparam)
                }
                WM_DRAWITEM => {
                    if !st_ptr.is_null() && lparam.0 != 0 {
                        let st = &*st_ptr;
                        let dis = &*(lparam.0 as *const DRAWITEMSTRUCT);
                        let id = dis.CtlID as i32;
                        let hdc = dis.hDC;
                        let mut rc = dis.rcItem;
                        SetBkMode(hdc, TRANSPARENT);

                        if id == ID_CHK_DESKTOP {
                            let _ = FillRect(hdc, &rc, st.brush_bg);
                            let box_rc = RECT {
                                left: rc.left + 2,
                                top: rc.top + 4,
                                right: rc.left + 18,
                                bottom: rc.top + 20,
                            };
                            let fill = CreateSolidBrush(COLORREF(if st.create_desktop {
                                COL_ACCENT
                            } else {
                                COL_INPUT_BG
                            }));
                            let border = CreateSolidBrush(COLORREF(COL_BORDER));
                            let _ = FillRect(hdc, &box_rc, fill);
                            let _ = FrameRect(hdc, &box_rc, border);
                            let _ = DeleteObject(fill);
                            let _ = DeleteObject(border);

                            if st.create_desktop {
                                SetTextColor(hdc, COLORREF(COL_ACCENT_TEXT));
                                let _ = SelectObject(hdc, HGDIOBJ(st.font_small.0));
                                let mut chk_w = win32_native::to_wide_null("✓");
                                let mut b = box_rc;
                                DrawTextW(
                                    hdc,
                                    &mut chk_w,
                                    &mut b,
                                    DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                                );
                            }
                            SetTextColor(hdc, COLORREF(COL_TEXT));
                            let _ = SelectObject(hdc, HGDIOBJ(st.font_body.0));
                            let mut txt_w =
                                win32_native::to_wide_null("Создать ярлык на рабочем столе");
                            let mut txt_rc = RECT {
                                left: rc.left + 26,
                                top: rc.top,
                                right: rc.right,
                                bottom: rc.bottom,
                            };
                            DrawTextW(
                                hdc,
                                &mut txt_w,
                                &mut txt_rc,
                                DT_LEFT | DT_VCENTER | DT_SINGLELINE,
                            );
                            return LRESULT(1);
                        }

                        let is_primary = id == ID_BTN_PRIMARY;
                        let is_disabled = (dis.itemState.0 & ODS_DISABLED.0) != 0;
                        let is_pressed = (dis.itemState.0 & ODS_SELECTED.0) != 0;
                        let bg_col = if is_primary {
                            if is_disabled {
                                0x0052_5256
                            } else if is_pressed {
                                0x00D0_D0D4
                            } else {
                                COL_ACCENT
                            }
                        } else if is_pressed {
                            0x002C_2C30
                        } else {
                            0x0023_2326
                        };
                        let fg_col = if is_primary {
                            COL_ACCENT_TEXT
                        } else if is_disabled {
                            COL_MUTED
                        } else {
                            COL_TEXT
                        };
                        let _ = FillRect(hdc, &rc, st.brush_bg);
                        let br = CreateSolidBrush(COLORREF(bg_col));
                        let pen_col = if is_primary { bg_col } else { COL_BORDER };
                        let pen = windows::Win32::Graphics::Gdi::CreatePen(
                            windows::Win32::Graphics::Gdi::PS_SOLID,
                            1,
                            COLORREF(pen_col),
                        );
                        let old_b = SelectObject(hdc, HGDIOBJ(br.0));
                        let old_p = SelectObject(hdc, HGDIOBJ(pen.0));
                        let _ = RoundRect(hdc, rc.left, rc.top, rc.right, rc.bottom, 8, 8);
                        let _ = SelectObject(hdc, old_b);
                        let _ = SelectObject(hdc, old_p);
                        let _ = DeleteObject(br);
                        let _ = DeleteObject(pen);

                        let lbl = read_edit_text(dis.hwndItem);
                        let mut lbl_w = win32_native::to_wide_null(&lbl);
                        SetTextColor(hdc, COLORREF(fg_col));
                        let _ = SelectObject(hdc, HGDIOBJ(st.font_body.0));
                        DrawTextW(
                            hdc,
                            &mut lbl_w,
                            &mut rc,
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                        );
                        return LRESULT(1);
                    }
                    DefWindowProcW(hwnd, msg, wparam, lparam)
                }
                WM_PAINT => {
                    if !st_ptr.is_null() {
                        let st = &*st_ptr;
                        let mut ps = PAINTSTRUCT::default();
                        let hdc = BeginPaint(hwnd, &mut ps);
                        let mut rc = RECT::default();
                        let _ = GetClientRect(hwnd, &mut rc);
                        let _ = FillRect(hdc, &rc, st.brush_bg);
                        SetBkMode(hdc, TRANSPARENT);

                        // Top header
                        SetTextColor(hdc, COLORREF(COL_TEXT));
                        let _ = SelectObject(hdc, HGDIOBJ(st.font_title.0));
                        let mut title_w = win32_native::to_wide_null("Ideal Antigravity");
                        let mut r_title = RECT {
                            left: 26,
                            top: 20,
                            right: 494,
                            bottom: 50,
                        };
                        DrawTextW(hdc, &mut title_w, &mut r_title, DT_LEFT | DT_SINGLELINE);

                        SetTextColor(hdc, COLORREF(COL_MUTED));
                        let _ = SelectObject(hdc, HGDIOBJ(st.font_small.0));
                        let sub = format!(
                            "Установщик и автообновление (v{}) · Папка: {}",
                            ideal_antigravity::version(),
                            st.install_dir.display()
                        );
                        let mut sub_w = win32_native::to_wide_null(&sub);
                        let mut r_sub = RECT {
                            left: 26,
                            top: 50,
                            right: 494,
                            bottom: 84,
                        };
                        DrawTextW(hdc, &mut sub_w, &mut r_sub, DT_LEFT | DT_WORDBREAK);

                        // Source label
                        if !st.has_local_source {
                            SetTextColor(hdc, COLORREF(COL_MUTED));
                            let _ = SelectObject(hdc, HGDIOBJ(st.font_small.0));
                            let mut lbl_w = win32_native::to_wide_null(
                                "GitHub репозиторий (owner/repo) или HTTPS-ссылка на latest.json:",
                            );
                            let mut r_lbl = RECT {
                                left: 28,
                                top: 102,
                                right: 492,
                                bottom: 122,
                            };
                            DrawTextW(hdc, &mut lbl_w, &mut r_lbl, DT_LEFT | DT_SINGLELINE);
                        }

                        // Status & progress bar card
                        let card_rc = RECT {
                            left: 24,
                            top: 202,
                            right: 496,
                            bottom: 252,
                        };
                        let br_card = CreateSolidBrush(COLORREF(COL_CARD));
                        let br_bdr = CreateSolidBrush(COLORREF(COL_BORDER));
                        let _ = FillRect(hdc, &card_rc, br_card);
                        let _ = FrameRect(hdc, &card_rc, br_bdr);
                        let _ = DeleteObject(br_card);
                        let _ = DeleteObject(br_bdr);

                        let snap = st.progress.lock().clone();
                        let status_text = st.error_msg.as_deref().unwrap_or(&snap.status);
                        SetTextColor(
                            hdc,
                            COLORREF(if st.error_msg.is_some() {
                                COL_ERR
                            } else {
                                COL_TEXT
                            }),
                        );
                        let _ = SelectObject(hdc, HGDIOBJ(st.font_small.0));
                        let mut st_w = win32_native::to_wide_null(status_text);
                        let mut r_st = RECT {
                            left: 36,
                            top: 210,
                            right: 484,
                            bottom: 230,
                        };
                        DrawTextW(hdc, &mut st_w, &mut r_st, DT_LEFT | DT_SINGLELINE);

                        // Progress track + fill
                        let track_rc = RECT {
                            left: 36,
                            top: 236,
                            right: 484,
                            bottom: 242,
                        };
                        let br_trk = CreateSolidBrush(COLORREF(0x002C_2C30));
                        let _ = FillRect(hdc, &track_rc, br_trk);
                        let _ = DeleteObject(br_trk);
                        if snap.pct > 0 {
                            let w = ((448u32 * snap.pct as u32) / 100).max(4) as i32;
                            let fill_rc = RECT {
                                left: 36,
                                top: 236,
                                right: 36 + w,
                                bottom: 242,
                            };
                            let br_fill = CreateSolidBrush(COLORREF(COL_ACCENT));
                            let _ = FillRect(hdc, &fill_rc, br_fill);
                            let _ = DeleteObject(br_fill);
                        }

                        let _ = EndPaint(hwnd, &ps);
                        return LRESULT(0);
                    }
                    DefWindowProcW(hwnd, msg, wparam, lparam)
                }
                WM_COMMAND => {
                    if !st_ptr.is_null() {
                        let st = &mut *st_ptr;
                        let ctl_id = (wparam.0 & 0xFFFF) as i32;
                        match ctl_id {
                            ID_CHK_DESKTOP => {
                                if !st.busy {
                                    st.create_desktop = !st.create_desktop;
                                    let _ = InvalidateRect(st.hwnd_chk, None, false);
                                }
                                return LRESULT(0);
                            }
                            ID_BTN_SECONDARY => {
                                let _ = DestroyWindow(hwnd);
                                return LRESULT(0);
                            }
                            ID_BTN_PRIMARY => {
                                if let Some(ref launched) = st.finished_exe {
                                    let _ = std::process::Command::new(launched)
                                        .current_dir(&st.install_dir)
                                        .spawn();
                                    let _ = DestroyWindow(hwnd);
                                    return LRESULT(0);
                                }
                                if st.busy {
                                    return LRESULT(0);
                                }

                                let repo_txt = read_edit_text(st.hwnd_edit);
                                if !st.has_local_source
                                    && normalize_update_source(&repo_txt).is_none()
                                {
                                    st.error_msg = Some(
                                        "Введите GitHub owner/repo или https://.../latest.json"
                                            .into(),
                                    );
                                    let _ = InvalidateRect(hwnd, None, true);
                                    return LRESULT(0);
                                }

                                st.busy = true;
                                st.error_msg = None;
                                st.repo_input = repo_txt.clone();
                                let _ = EnableWindow(st.hwnd_primary, false);
                                let _ = EnableWindow(st.hwnd_edit, false);
                                {
                                    let mut p = st.progress.lock();
                                    p.pct = 5;
                                    p.status = "Подготовка установки...".into();
                                }
                                let _ = InvalidateRect(hwnd, None, false);

                                let hwnd_raw = hwnd.0 as isize;
                                let install_dir = st.install_dir.clone();
                                let create_desktop = st.create_desktop;
                                let prog_arc = Arc::clone(&st.progress);

                                std::thread::spawn(move || {
                                    let target_hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
                                    let res = run_install_pipeline(
                                        None,
                                        &repo_txt,
                                        &install_dir,
                                        create_desktop,
                                        true,
                                        true,
                                        |pct, msg| {
                                            {
                                                let mut g = prog_arc.lock();
                                                g.pct = pct;
                                                g.status = msg.to_string();
                                            }
                                            unsafe {
                                                let _ = PostMessageW(
                                                    target_hwnd,
                                                    WM_SETUP_PROGRESS,
                                                    WPARAM(0),
                                                    LPARAM(0),
                                                );
                                            }
                                        },
                                    );
                                    let boxed_res = Box::into_raw(Box::new(res)) as isize;
                                    unsafe {
                                        let _ = PostMessageW(
                                            target_hwnd,
                                            WM_SETUP_DONE,
                                            WPARAM(0),
                                            LPARAM(boxed_res),
                                        );
                                    }
                                });
                                return LRESULT(0);
                            }
                            _ => {}
                        }
                    }
                    DefWindowProcW(hwnd, msg, wparam, lparam)
                }
                WM_SETUP_PROGRESS => {
                    let _ = InvalidateRect(hwnd, None, false);
                    LRESULT(0)
                }
                WM_SETUP_DONE => {
                    if !st_ptr.is_null() && lparam.0 != 0 {
                        let st = &mut *st_ptr;
                        let res = *Box::from_raw(lparam.0 as *mut Result<PathBuf, String>);
                        st.busy = false;
                        let _ = EnableWindow(st.hwnd_primary, true);
                        let _ = EnableWindow(st.hwnd_edit, true);
                        match res {
                            Ok(exe_path) => {
                                st.finished_exe = Some(exe_path);
                                st.error_msg = None;
                                let _ = SetWindowTextW(
                                    st.hwnd_primary,
                                    PCWSTR(win32_native::to_wide_null("Запустить").as_ptr()),
                                );
                                let _ = SetWindowTextW(
                                    st.hwnd_secondary,
                                    PCWSTR(win32_native::to_wide_null("Закрыть").as_ptr()),
                                );
                            }
                            Err(err) => {
                                st.error_msg = Some(err);
                            }
                        }
                        let _ = InvalidateRect(hwnd, None, true);
                    }
                    LRESULT(0)
                }
                WM_DESTROY => {
                    if !st_ptr.is_null() {
                        let st = Box::from_raw(st_ptr);
                        windows::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(
                            hwnd,
                            GWL_USERDATA,
                            0,
                        );
                        let _ = DeleteObject(st.brush_bg);
                        let _ = DeleteObject(st.brush_input);
                        let _ = DeleteObject(st.font_title);
                        let _ = DeleteObject(st.font_body);
                        let _ = DeleteObject(st.font_small);
                        drop(st);
                    }
                    PostQuitMessage(0);
                    LRESULT(0)
                }
                _ => DefWindowProcW(hwnd, msg, wparam, lparam),
            }
        }

        let cls_w = win32_native::to_wide_null("IdealAntigravitySetupWindow");
        let title_w = win32_native::to_wide_null("Ideal Antigravity — Установка");
        unsafe {
            let hinst = GetModuleHandleW(None).unwrap_or_default();
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wnd_proc),
                hInstance: hinst.into(),
                lpszClassName: PCWSTR(cls_w.as_ptr()),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                ..Default::default()
            };
            RegisterClassW(&wc);

            let win_w = 528;
            let win_h = 348;
            let x = (GetSystemMetrics(SM_CXSCREEN) - win_w) / 2;
            let y = (GetSystemMetrics(SM_CYSCREEN) - win_h) / 2;
            let hwnd = CreateWindowExW(
                Default::default(),
                PCWSTR(cls_w.as_ptr()),
                PCWSTR(title_w.as_ptr()),
                WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN,
                if x > 0 { x } else { CW_USEDEFAULT },
                if y > 0 { y } else { CW_USEDEFAULT },
                win_w,
                win_h,
                None,
                None,
                hinst,
                Some(state_ptr.cast()),
            );
            let Ok(hwnd) = hwnd else {
                drop(Box::from_raw(state_ptr));
                return 1;
            };
            let _ = ShowWindow(hwnd, SW_SHOW);
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        0
    }
}

#[cfg(not(windows))]
mod gui {
    pub fn show_info_box(_title: &str, text: &str, is_err: bool) {
        if is_err {
            eprintln!("{text}");
        } else {
            println!("{text}");
        }
    }
    pub fn run_gui(_initial_repo: String) -> i32 {
        eprintln!("Setup GUI is Windows-only");
        1
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();

    if has_flag(&args, "--version") || has_flag(&args, "-V") {
        println!("Ideal Antigravity Setup {}", ideal_antigravity::version());
        return;
    }

    let silent = has_flag(&args, "--silent");
    let install_dir = cli_val(&args, "--install-dir")
        .map(PathBuf::from)
        .unwrap_or_else(default_install_dir);

    if has_flag(&args, "--uninstall") {
        let touch_system = !has_flag(&args, "--no-system") && !has_flag(&args, "--no-registry");
        match uninstall_installation(&install_dir, touch_system) {
            Ok(()) => {
                if !silent {
                    gui::show_info_box(
                        "Ideal Antigravity",
                        "Ideal Antigravity удалён. Ваши настройки, черновики и профили ~/.gemini сохранены.",
                        false,
                    );
                }
            }
            Err(err) => {
                eprintln!("Uninstall failed: {err}");
                if !silent {
                    gui::show_info_box("Ошибка удаления", &err, true);
                }
                std::process::exit(1);
            }
        }
        return;
    }

    let initial_repo = cli_val(&args, "--manifest")
        .or_else(|| cli_val(&args, "--repo"))
        .unwrap_or_else(detect_initial_repo);

    if silent {
        let local_override = cli_val(&args, "--local-dir").map(PathBuf::from);
        let create_desktop = !has_flag(&args, "--no-desktop");
        let create_shortcuts = !has_flag(&args, "--no-shortcuts");
        let register_system = !has_flag(&args, "--no-registry");
        let launch_after = has_flag(&args, "--launch");

        match run_install_pipeline(
            local_override.as_deref(),
            &initial_repo,
            &install_dir,
            create_desktop,
            create_shortcuts,
            register_system,
            |pct, msg| println!("[{pct}%] {msg}"),
        ) {
            Ok(exe_path) => {
                if launch_after {
                    let _ = std::process::Command::new(&exe_path)
                        .current_dir(&install_dir)
                        .spawn();
                }
            }
            Err(err) => {
                eprintln!("Setup failed: {err}");
                std::process::exit(1);
            }
        }
        return;
    }

    let code = gui::run_gui(initial_repo);
    if code != 0 {
        std::process::exit(code);
    }
}
