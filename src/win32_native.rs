use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NativeWindowSignal {
    ToggleVisibility,
    ShowWindow,
    OpenStudio,
    TrayContextMenu,
    NotificationClicked,
    DeepLink(String),
}

/// Formats the Windows HKCU `shell\open\command` string for `antigravity://` protocol handling.
pub fn format_protocol_open_command(exe_path: &Path) -> String {
    format!("\"{}\" \"%1\"", exe_path.to_string_lossy())
}

/// Extracts the executable path from a Windows `shell\open\command` string like `"C:\Path\App.exe" "%1"`.
pub fn parse_protocol_exe_path(command: &str) -> Option<PathBuf> {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix('"') {
        let end = rest.find('"')?;
        let exe = rest[..end].trim();
        return (!exe.is_empty()).then(|| PathBuf::from(exe));
    }
    let first = trimmed.split_whitespace().next()?;
    (!first.is_empty()).then(|| PathBuf::from(first))
}

/// Resolves Google's installed official Antigravity `icon.ico` strictly read-only if present.
pub fn resolve_official_icon_path(install_root: Option<&Path>) -> Option<PathBuf> {
    let root = install_root?;
    let candidates = [
        root.join("resources")
            .join("app.asar.unpacked")
            .join("icon.ico"),
        root.join("resources").join("icon.ico"),
        root.join("icon.ico"),
    ];
    candidates.into_iter().find(|p| p.is_file())
}

/// Resolves Google's installed official `Antigravity.exe` path if present.
pub fn resolve_official_antigravity_exe(install_root: Option<&Path>) -> Option<PathBuf> {
    let root = install_root?;
    let exe = root.join("Antigravity.exe");
    exe.is_file().then_some(exe)
}

/// Pure-Rust ICO directory parser selecting the best matching entry for `desired_size` (e.g. 16 or 48).
/// Returns the raw resource slice (PNG or DIB) suitable for Win32 `CreateIconFromResourceEx`.
pub fn select_ico_entry_bytes(ico_bytes: &[u8], desired_size: u32) -> Option<&[u8]> {
    if ico_bytes.len() < 6 {
        return None;
    }
    let reserved = u16::from_le_bytes([ico_bytes[0], ico_bytes[1]]);
    let ico_type = u16::from_le_bytes([ico_bytes[2], ico_bytes[3]]);
    let count = u16::from_le_bytes([ico_bytes[4], ico_bytes[5]]) as usize;
    if reserved != 0 || ico_type != 1 || count == 0 || ico_bytes.len() < 6 + count * 16 {
        return None;
    }

    let mut best: Option<(u32, &[u8])> = None;
    for i in 0..count {
        let off = 6 + i * 16;
        let w = match ico_bytes[off] {
            0 => 256u32,
            v => v as u32,
        };
        let bytes_in_res = u32::from_le_bytes([
            ico_bytes[off + 8],
            ico_bytes[off + 9],
            ico_bytes[off + 10],
            ico_bytes[off + 11],
        ]) as usize;
        let img_offset = u32::from_le_bytes([
            ico_bytes[off + 12],
            ico_bytes[off + 13],
            ico_bytes[off + 14],
            ico_bytes[off + 15],
        ]) as usize;
        if bytes_in_res == 0 || img_offset.checked_add(bytes_in_res)? > ico_bytes.len() {
            continue;
        }
        let slice = &ico_bytes[img_offset..img_offset + bytes_in_res];
        let diff = w.abs_diff(desired_size);
        let replace = match best {
            None => true,
            Some((best_diff, _)) => diff < best_diff,
        };
        if replace {
            best = Some((diff, slice));
        }
    }
    best.map(|(_, s)| s)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessMemoryInfo {
    pub working_set_mb: f64,
    pub private_usage_mb: f64,
    pub peak_working_set_mb: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeMenuItem {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub r#type: String, // "normal" | "separator"
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub checked: bool,
    #[serde(default)]
    pub submenu: Vec<NativeMenuItem>,
}

fn default_true() -> bool {
    true
}

/// Parses a human-readable hotkey combo like `Alt+Shift+A` or `Ctrl+Alt+Space`
/// into `(win32_mod_flags, virtual_key_code)`.
pub fn parse_hotkey_combo(combo: &str) -> Option<(u32, u32)> {
    const MOD_ALT: u32 = 0x0001;
    const MOD_CONTROL: u32 = 0x0002;
    const MOD_SHIFT: u32 = 0x0004;
    const MOD_WIN: u32 = 0x0008;
    const MOD_NOREPEAT: u32 = 0x4000;

    let mut mods = MOD_NOREPEAT;
    let mut vk: Option<u32> = None;

    for raw in combo.split('+') {
        let tok = raw.trim().to_ascii_uppercase();
        if tok.is_empty() {
            continue;
        }
        match tok.as_str() {
            "ALT" => mods |= MOD_ALT,
            "CTRL" | "CONTROL" => mods |= MOD_CONTROL,
            "SHIFT" => mods |= MOD_SHIFT,
            "WIN" | "SUPER" | "META" => mods |= MOD_WIN,
            "SPACE" => {
                if vk.replace(0x20).is_some() {
                    return None;
                }
            }
            "TAB" => {
                if vk.replace(0x09).is_some() {
                    return None;
                }
            }
            "ENTER" | "RETURN" => {
                if vk.replace(0x0D).is_some() {
                    return None;
                }
            }
            "ESC" | "ESCAPE" => {
                if vk.replace(0x1B).is_some() {
                    return None;
                }
            }
            s if s.len() == 1 => {
                let b = s.as_bytes()[0];
                if !b.is_ascii_alphanumeric() || vk.replace(b as u32).is_some() {
                    return None;
                }
            }
            s if s.starts_with('F') => {
                let Ok(n) = s[1..].parse::<u32>() else {
                    return None;
                };
                if !(1..=24).contains(&n) || vk.replace(0x6F + n).is_some() {
                    return None;
                }
            }
            _ => return None,
        }
    }

    let key = vk?;
    if mods == MOD_NOREPEAT {
        return None;
    }
    Some((mods, key))
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::sync::OnceLock;
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::Foundation::{
        CloseHandle, GetLastError, GlobalFree, COLORREF, ERROR_ALREADY_EXISTS, HANDLE, HWND,
        LPARAM, LRESULT, POINT, RECT, WPARAM,
    };
    use windows::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR,
        DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
    };
    use windows::Win32::Graphics::Gdi::{
        CreateSolidBrush, EnumFontFamiliesExW, FillRect, GetDC, ReleaseDC, DEFAULT_CHARSET, HBRUSH,
        HDC, LOGFONTW, TEXTMETRICW,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
        COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData, COPYDATASTRUCT,
    };
    use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
    use windows::Win32::System::ProcessStatus::{
        K32EmptyWorkingSet, K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
        HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ, REG_VALUE_TYPE,
    };
    use windows::Win32::System::Threading::{
        CreateMutexW, GetCurrentProcess, ProcessPowerThrottling, SetProcessInformation,
        SetProcessWorkingSetSize, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_STATE,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS,
    };
    use windows::Win32::UI::Shell::{
        DefSubclassProc, FileOpenDialog, IFileOpenDialog, IShellItem, IShellItemArray,
        RemoveWindowSubclass, SetWindowSubclass, ShellExecuteW, Shell_NotifyIconW,
        FOS_ALLOWMULTISELECT, FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, NIF_ICON, NIF_INFO,
        NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
        SIGDN_FILESYSPATH,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        AllowSetForegroundWindow, AppendMenuW, CreateIconFromResourceEx, CreatePopupMenu,
        DestroyIcon, DestroyMenu, FindWindowW, GetClientRect, GetCursorPos, LoadIconW, LoadImageW,
        SendMessageW, SetClassLongPtrW, SetForegroundWindow, ShowWindow, TrackPopupMenuEx,
        ASFW_ANY, GCLP_HBRBACKGROUND, HICON, ICON_BIG, ICON_SMALL, IDI_APPLICATION, IMAGE_ICON,
        LR_DEFAULTCOLOR, LR_LOADFROMFILE, MF_CHECKED, MF_GRAYED, MF_POPUP, MF_SEPARATOR, MF_STRING,
        SW_RESTORE, SW_SHOW, TPM_LEFTALIGN, TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_COPYDATA,
        WM_ERASEBKGND, WM_HOTKEY, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_NCDESTROY, WM_RBUTTONUP,
        WM_SETICON, WM_USER,
    };

    pub const WM_TRAY_CALLBACK: u32 = WM_USER + 0x101;
    pub const TRAY_ICON_UID: u32 = 1;
    pub const HOTKEY_ID_TOGGLE: i32 = 1001;
    pub const HOTKEY_ID_STUDIO: i32 = 1002;
    const NIN_BALLOONUSERCLICK: u32 = WM_USER + 5;
    const SUBCLASS_ID: usize = 0x4944_4541; // 'IDEA'
    const COPYDATA_DEEP_LINK_MAGIC: usize = 0x4944_454C; // 'IDEL'
    const COPYDATA_SHOW_WINDOW_MAGIC: usize = 0x4944_5357; // 'IDSW'
    const EMBEDDED_FALLBACK_ICO: &[u8] = include_bytes!("../assets/app.ico");

    type SignalCallback = Box<dyn Fn(NativeWindowSignal) + Send + Sync>;

    /// RAII container holding native Win32 `HICON` handles for Window (`ICON_BIG`/`ICON_SMALL`)
    /// and System Tray (`NOTIFYICONDATAW.hIcon`). Destroyed cleanly on shutdown.
    pub struct LoadedAppIcons {
        big: HICON,
        small: HICON,
        tray: HICON,
    }

    impl LoadedAppIcons {
        /// Loads Google's installed official `icon.ico` (strictly read-only!) when available,
        /// falling back cleanly to our embedded MIT `assets/app.ico`.
        pub fn load(official_install_root: Option<&Path>) -> Self {
            let official_ico = resolve_official_icon_path(official_install_root);
            let load_from_path = |path: &Path, px: i32| -> Option<HICON> {
                let w = to_wide_null(&path.to_string_lossy());
                let h = unsafe {
                    LoadImageW(
                        None,
                        PCWSTR(w.as_ptr()),
                        IMAGE_ICON,
                        px,
                        px,
                        LR_LOADFROMFILE,
                    )
                }
                .ok()?;
                (!h.0.is_null()).then_some(HICON(h.0))
            };
            let load_from_embedded = |px: u32| -> Option<HICON> {
                let bytes = select_ico_entry_bytes(EMBEDDED_FALLBACK_ICO, px)?;
                let h = unsafe {
                    CreateIconFromResourceEx(
                        bytes,
                        true,
                        0x0003_0000,
                        px as i32,
                        px as i32,
                        LR_DEFAULTCOLOR,
                    )
                }
                .ok()?;
                (!h.0.is_null()).then_some(h)
            };

            let big = official_ico
                .as_deref()
                .and_then(|p| load_from_path(p, 48).or_else(|| load_from_path(p, 32)))
                .or_else(|| load_from_embedded(48))
                .or_else(|| load_from_embedded(32))
                .unwrap_or_default();
            let small = official_ico
                .as_deref()
                .and_then(|p| load_from_path(p, 16))
                .or_else(|| load_from_embedded(16))
                .unwrap_or_default();
            let tray = official_ico
                .as_deref()
                .and_then(|p| load_from_path(p, 16))
                .or_else(|| load_from_embedded(16))
                .unwrap_or_default();

            Self { big, small, tray }
        }

        pub fn apply_to_window(&self, hwnd_raw: isize) {
            let hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
            unsafe {
                if !self.big.0.is_null() {
                    let _ = SendMessageW(
                        hwnd,
                        WM_SETICON,
                        WPARAM(ICON_BIG as usize),
                        LPARAM(self.big.0 as isize),
                    );
                }
                if !self.small.0.is_null() {
                    let _ = SendMessageW(
                        hwnd,
                        WM_SETICON,
                        WPARAM(ICON_SMALL as usize),
                        LPARAM(self.small.0 as isize),
                    );
                }
            }
        }

        pub fn tray_hicon_raw(&self) -> Option<isize> {
            (!self.tray.0.is_null()).then_some(self.tray.0 as isize)
        }
    }

    impl Drop for LoadedAppIcons {
        fn drop(&mut self) {
            unsafe {
                if !self.big.0.is_null() {
                    let _ = DestroyIcon(self.big);
                }
                if !self.small.0.is_null() {
                    let _ = DestroyIcon(self.small);
                }
                if !self.tray.0.is_null() {
                    let _ = DestroyIcon(self.tray);
                }
            }
        }
    }

    /// Installs a Win32 window subclass on the host HWND to handle `WM_HOTKEY`,
    /// `WM_COPYDATA` (OAuth deep-link handoff), and `WM_TRAY_CALLBACK`.
    pub fn install_window_message_hook(
        hwnd_raw: isize,
        on_signal: impl Fn(NativeWindowSignal) + Send + Sync + 'static,
    ) -> bool {
        unsafe extern "system" fn subclass_proc(
            hwnd: HWND,
            msg: u32,
            wparam: WPARAM,
            lparam: LPARAM,
            uid: usize,
            ref_data: usize,
        ) -> LRESULT {
            if msg == WM_ERASEBKGND {
                let mut rc = RECT::default();
                if GetClientRect(hwnd, &mut rc).is_ok() {
                    let hdc = HDC(wparam.0 as *mut core::ffi::c_void);
                    let _ = FillRect(hdc, &rc, dark_bg_brush());
                    return LRESULT(1);
                }
            }
            if ref_data != 0 {
                let cb = &*(ref_data as *const SignalCallback);
                if msg == WM_COPYDATA && lparam.0 != 0 {
                    let cds = &*(lparam.0 as *const COPYDATASTRUCT);
                    if cds.dwData == COPYDATA_DEEP_LINK_MAGIC
                        && cds.cbData > 0
                        && cds.cbData <= 16_384
                        && !cds.lpData.is_null()
                    {
                        let bytes = std::slice::from_raw_parts(
                            cds.lpData as *const u8,
                            cds.cbData as usize,
                        );
                        if let Ok(url) = std::str::from_utf8(bytes) {
                            let trimmed = url.trim();
                            if trimmed.starts_with("antigravity://") {
                                cb(NativeWindowSignal::DeepLink(trimmed.to_string()));
                                return LRESULT(1);
                            }
                        }
                    } else if cds.dwData == COPYDATA_SHOW_WINDOW_MAGIC {
                        cb(NativeWindowSignal::ShowWindow);
                        return LRESULT(1);
                    }
                } else if msg == WM_HOTKEY {
                    match wparam.0 as i32 {
                        HOTKEY_ID_TOGGLE => cb(NativeWindowSignal::ToggleVisibility),
                        HOTKEY_ID_STUDIO => cb(NativeWindowSignal::OpenStudio),
                        _ => {}
                    }
                } else if msg == WM_TRAY_CALLBACK {
                    let ev = (lparam.0 & 0xFFFF) as u32;
                    match ev {
                        WM_LBUTTONUP | WM_LBUTTONDBLCLK => cb(NativeWindowSignal::ToggleVisibility),
                        WM_RBUTTONUP => cb(NativeWindowSignal::TrayContextMenu),
                        NIN_BALLOONUSERCLICK => cb(NativeWindowSignal::NotificationClicked),
                        _ => {}
                    }
                } else if msg == WM_NCDESTROY {
                    let _ = RemoveWindowSubclass(hwnd, Some(subclass_proc), uid);
                    drop(Box::from_raw(ref_data as *mut SignalCallback));
                }
            }
            DefSubclassProc(hwnd, msg, wparam, lparam)
        }

        let hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
        let boxed: Box<SignalCallback> = Box::new(Box::new(on_signal));
        let ptr = Box::into_raw(boxed) as usize;
        let ok =
            unsafe { SetWindowSubclass(hwnd, Some(subclass_proc), SUBCLASS_ID, ptr).as_bool() };
        if !ok {
            unsafe {
                drop(Box::from_raw(ptr as *mut SignalCallback));
            }
        }
        ok
    }

    pub fn bring_window_to_front(hwnd_raw: isize) {
        let hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
        unsafe {
            let _ = ShowWindow(hwnd, SW_RESTORE);
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
        }
    }

    pub fn to_wide_null(s: &str) -> Vec<u16> {
        OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    /// Single-instance named mutex guard; if another instance exists, forwards any
    /// `antigravity://` OAuth deep link via `WM_COPYDATA` and restores its window.
    pub struct SingleInstanceGuard {
        handle: HANDLE,
    }

    impl SingleInstanceGuard {
        pub fn acquire(
            name: &str,
            existing_window_title: &str,
            deep_link: Option<&str>,
        ) -> Result<Self, String> {
            let wide = to_wide_null(name);
            let handle = unsafe { CreateMutexW(None, false, PCWSTR(wide.as_ptr())) }
                .map_err(|e| format!("CreateMutexW failed: {e}"))?;
            if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
                let title_w = to_wide_null(existing_window_title);
                unsafe {
                    let _ = AllowSetForegroundWindow(ASFW_ANY);
                    if let Ok(hwnd) = FindWindowW(None, PCWSTR(title_w.as_ptr())) {
                        if !hwnd.0.is_null() {
                            if let Some(url) = deep_link {
                                let bytes = url.as_bytes();
                                let cds = COPYDATASTRUCT {
                                    dwData: COPYDATA_DEEP_LINK_MAGIC,
                                    cbData: bytes.len() as u32,
                                    lpData: bytes.as_ptr() as *mut core::ffi::c_void,
                                };
                                let _ = SendMessageW(
                                    hwnd,
                                    WM_COPYDATA,
                                    WPARAM(0),
                                    LPARAM(&cds as *const COPYDATASTRUCT as isize),
                                );
                            } else {
                                let cds = COPYDATASTRUCT {
                                    dwData: COPYDATA_SHOW_WINDOW_MAGIC,
                                    cbData: 0,
                                    lpData: std::ptr::null_mut(),
                                };
                                let _ = SendMessageW(
                                    hwnd,
                                    WM_COPYDATA,
                                    WPARAM(0),
                                    LPARAM(&cds as *const COPYDATASTRUCT as isize),
                                );
                            }
                            let _ = ShowWindow(hwnd, SW_RESTORE);
                            let _ = ShowWindow(hwnd, SW_SHOW);
                            let _ = SetForegroundWindow(hwnd);
                        }
                    }
                    let _ = CloseHandle(handle);
                }
                return Err("Another Ideal Antigravity instance is already running".to_string());
            }
            Ok(Self { handle })
        }
    }

    /// Reads the current per-user `HKCU\Software\Classes\antigravity\shell\open\command` handler.
    pub fn read_antigravity_protocol_command() -> Option<String> {
        let subkey = to_wide_null(r"Software\Classes\antigravity\shell\open\command");
        let mut hkey = HKEY::default();
        unsafe {
            if RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey.as_ptr()),
                0,
                KEY_READ,
                &mut hkey,
            )
            .is_err()
            {
                return None;
            }
            let mut value_type = REG_VALUE_TYPE(0);
            let mut byte_len: u32 = 0;
            let query_len = RegQueryValueExW(
                hkey,
                PCWSTR::null(),
                None,
                Some(&mut value_type),
                None,
                Some(&mut byte_len),
            );
            if query_len.is_err() || byte_len == 0 {
                let _ = RegCloseKey(hkey);
                return None;
            }
            let mut buf = vec![0u16; (byte_len as usize).div_ceil(2)];
            let query_val = RegQueryValueExW(
                hkey,
                PCWSTR::null(),
                None,
                Some(&mut value_type),
                Some(buf.as_mut_ptr() as *mut u8),
                Some(&mut byte_len),
            );
            let _ = RegCloseKey(hkey);
            if query_val.is_err() {
                return None;
            }
            let nul_pos = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            Some(String::from_utf16_lossy(&buf[..nul_pos]))
        }
    }

    /// Returns true if `HKCU\Software\Classes\antigravity` currently dispatches to `exe_path`.
    pub fn is_antigravity_protocol_pointing_to(exe_path: &Path) -> bool {
        let Some(cmd) = read_antigravity_protocol_command() else {
            return false;
        };
        let Some(reg_exe) = parse_protocol_exe_path(&cmd) else {
            return false;
        };
        if let (Ok(a), Ok(b)) = (reg_exe.canonicalize(), exe_path.canonicalize()) {
            return a == b;
        }
        reg_exe
            .to_string_lossy()
            .eq_ignore_ascii_case(&exe_path.to_string_lossy())
    }

    fn write_hkcu_reg_sz(
        subkey_path: &str,
        value_name: Option<&str>,
        data: &str,
    ) -> Result<(), String> {
        let subkey_w = to_wide_null(subkey_path);
        let name_w = value_name.map(to_wide_null);
        let data_w = to_wide_null(data);
        let data_bytes = unsafe {
            std::slice::from_raw_parts(
                data_w.as_ptr() as *const u8,
                data_w.len() * std::mem::size_of::<u16>(),
            )
        };
        let mut hkey = HKEY::default();
        unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey_w.as_ptr()),
                0,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_WRITE,
                None,
                &mut hkey,
                None,
            )
            .ok()
            .map_err(|e| format!("RegCreateKeyExW({subkey_path}) failed: {e}"))?;

            let name_ptr = name_w
                .as_ref()
                .map(|v| PCWSTR(v.as_ptr()))
                .unwrap_or(PCWSTR::null());
            let set_res = RegSetValueExW(hkey, name_ptr, 0, REG_SZ, Some(data_bytes))
                .ok()
                .map_err(|e| format!("RegSetValueExW({subkey_path}) failed: {e}"));
            let _ = RegCloseKey(hkey);
            set_res
        }
    }

    /// Registers `antigravity://` in per-user `HKCU\Software\Classes\antigravity` (zero admin required)
    /// so browser OAuth callbacks (`antigravity://oauth-success`) return directly to `exe_path`.
    pub fn register_antigravity_protocol_handler(
        exe_path: &Path,
        icon_path: Option<&Path>,
    ) -> Result<(), String> {
        write_hkcu_reg_sz(
            r"Software\Classes\antigravity",
            None,
            "URL:Antigravity Protocol",
        )?;
        write_hkcu_reg_sz(r"Software\Classes\antigravity", Some("URL Protocol"), "")?;
        let icon_spec = match icon_path {
            Some(ico) if ico.is_file() => format!("\"{}\",0", ico.to_string_lossy()),
            _ => format!("\"{}\",0", exe_path.to_string_lossy()),
        };
        write_hkcu_reg_sz(
            r"Software\Classes\antigravity\DefaultIcon",
            None,
            &icon_spec,
        )?;
        let open_cmd = format_protocol_open_command(exe_path);
        write_hkcu_reg_sz(
            r"Software\Classes\antigravity\shell\open\command",
            None,
            &open_cmd,
        )
    }

    /// Restores `HKCU\Software\Classes\antigravity` back to Google's installed official `Antigravity.exe`.
    pub fn restore_official_antigravity_protocol_handler(
        official_install_root: &Path,
    ) -> Result<(), String> {
        let official_exe = resolve_official_antigravity_exe(Some(official_install_root))
            .ok_or_else(|| "Official Antigravity.exe not found".to_string())?;
        let icon = resolve_official_icon_path(Some(official_install_root));
        register_antigravity_protocol_handler(&official_exe, icon.as_deref())
    }

    impl Drop for SingleInstanceGuard {
        fn drop(&mut self) {
            if !self.handle.0.is_null() {
                unsafe {
                    let _ = CloseHandle(self.handle);
                }
            }
        }
    }

    /// Enables or disables Windows 11 EcoQoS (`PROCESS_POWER_THROTTLING_EXECUTION_SPEED`).
    pub fn set_eco_qos(enabled: bool) -> bool {
        let state = PROCESS_POWER_THROTTLING_STATE {
            Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
            StateMask: if enabled {
                PROCESS_POWER_THROTTLING_EXECUTION_SPEED
            } else {
                0
            },
        };
        unsafe {
            SetProcessInformation(
                GetCurrentProcess(),
                ProcessPowerThrottling,
                (&state as *const PROCESS_POWER_THROTTLING_STATE).cast(),
                std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
            )
            .is_ok()
        }
    }

    /// Aggressively trims the Rust host process working set (called when minimizing to tray).
    pub fn trim_working_set() -> bool {
        unsafe {
            let proc = GetCurrentProcess();
            let _ = SetProcessWorkingSetSize(proc, usize::MAX, usize::MAX);
            K32EmptyWorkingSet(proc).as_bool()
        }
    }

    /// Queries real Windows process memory telemetry (`WorkingSet` & `PrivateUsage`) in MiB.
    pub fn query_process_memory() -> ProcessMemoryInfo {
        let mut pmc = PROCESS_MEMORY_COUNTERS_EX {
            cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
            ..Default::default()
        };
        let ok = unsafe {
            K32GetProcessMemoryInfo(
                GetCurrentProcess(),
                (&mut pmc as *mut PROCESS_MEMORY_COUNTERS_EX).cast(),
                pmc.cb,
            )
            .as_bool()
        };
        if !ok {
            return ProcessMemoryInfo::default();
        }
        const MIB: f64 = 1024.0 * 1024.0;
        ProcessMemoryInfo {
            working_set_mb: (pmc.WorkingSetSize as f64 / MIB * 100.0).round() / 100.0,
            private_usage_mb: (pmc.PrivateUsage as f64 / MIB * 100.0).round() / 100.0,
            peak_working_set_mb: (pmc.PeakWorkingSetSize as f64 / MIB * 100.0).round() / 100.0,
        }
    }

    fn dark_bg_brush() -> HBRUSH {
        static BRUSH: OnceLock<isize> = OnceLock::new();
        let raw =
            *BRUSH.get_or_init(|| unsafe { CreateSolidBrush(COLORREF(0x0013_1313)).0 as isize });
        HBRUSH(raw as *mut core::ffi::c_void)
    }

    /// Applies Windows 10/11 dark immersive titlebar attribute via DWM.
    pub fn set_dark_titlebar(hwnd_raw: isize, dark: bool) {
        let hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
        let val: i32 = if dark { 1 } else { 0 };
        unsafe {
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                (&val as *const i32).cast(),
                std::mem::size_of::<i32>() as u32,
            );
        }
    }

    /// Configures a frameless Windows 11 window with rounded DWM corners, dark class brush,
    /// and dark-mode chrome so Antigravity renders cleanly without any startup white flash.
    pub fn configure_frameless_window_dwm(hwnd_raw: isize, dark: bool) {
        set_dark_titlebar(hwnd_raw, dark);
        let hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
        let corner_pref: u32 = DWMWCP_ROUND.0 as u32;
        unsafe {
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                (&corner_pref as *const u32).cast(),
                std::mem::size_of::<u32>() as u32,
            );
            if dark {
                let caption_color: u32 = 0x0013_1313;
                let border_color: u32 = 0x0026_2626;
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_CAPTION_COLOR,
                    (&caption_color as *const u32).cast(),
                    std::mem::size_of::<u32>() as u32,
                );
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_BORDER_COLOR,
                    (&border_color as *const u32).cast(),
                    std::mem::size_of::<u32>() as u32,
                );
            }
            SetClassLongPtrW(hwnd, GCLP_HBRBACKGROUND, dark_bg_brush().0 as isize);
        }
    }

    /// Adds a native Win32 system tray icon attached to the host window HWND (zero child processes).
    pub fn add_tray_icon(hwnd_raw: isize, tooltip: &str, tray_hicon: Option<isize>) -> bool {
        let hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_ICON_UID,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: WM_TRAY_CALLBACK,
            ..Default::default()
        };
        if let Some(raw_icon) = tray_hicon.filter(|&h| h != 0) {
            nid.hIcon = HICON(raw_icon as *mut core::ffi::c_void);
        } else if let Ok(icon) = unsafe { LoadIconW(None, IDI_APPLICATION) } {
            nid.hIcon = icon;
        }
        copy_wide_into(&mut nid.szTip, tooltip);
        unsafe { Shell_NotifyIconW(NIM_ADD, &nid).as_bool() }
    }

    pub fn remove_tray_icon(hwnd_raw: isize) {
        let hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
        let nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_ICON_UID,
            ..Default::default()
        };
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
        }
    }

    /// Sends an instant native Win32 Shell notification via `Shell_NotifyIconW(NIF_INFO)`.
    /// Strictly ZERO `powershell.exe` processes are ever spawned.
    pub fn send_native_notification(hwnd_raw: isize, title: &str, body: &str) -> bool {
        let hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_ICON_UID,
            uFlags: NIF_INFO,
            dwInfoFlags: NIIF_INFO,
            ..Default::default()
        };
        copy_wide_into(&mut nid.szInfoTitle, title);
        copy_wide_into(&mut nid.szInfo, body);
        unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid).as_bool() }
    }

    fn copy_wide_into(dst: &mut [u16], text: &str) {
        if dst.is_empty() {
            return;
        }
        let encoded: Vec<u16> = OsStr::new(text).encode_wide().collect();
        let n = encoded.len().min(dst.len() - 1);
        dst[..n].copy_from_slice(&encoded[..n]);
        dst[n] = 0;
    }

    pub fn register_global_hotkey(hwnd_raw: isize, id: i32, combo: &str) -> bool {
        let hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
        if combo.trim().is_empty() {
            unsafe {
                let _ = UnregisterHotKey(hwnd, id);
            }
            return true;
        }
        let Some((mods, vk)) = parse_hotkey_combo(combo) else {
            return false;
        };
        unsafe {
            let _ = UnregisterHotKey(hwnd, id);
            RegisterHotKey(hwnd, id, HOT_KEY_MODIFIERS(mods), vk).is_ok()
        }
    }

    pub fn unregister_global_hotkey(hwnd_raw: isize, id: i32) {
        let hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
        unsafe {
            let _ = UnregisterHotKey(hwnd, id);
        }
    }

    /// Shows a native Win32 popup context menu at the cursor position and returns the clicked item ID.
    pub fn show_native_context_menu(hwnd_raw: isize, items: &[NativeMenuItem]) -> Option<String> {
        let hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
        let mut id_map: Vec<String> = Vec::new();

        unsafe fn build_menu(
            items: &[NativeMenuItem],
            id_map: &mut Vec<String>,
        ) -> Option<windows::Win32::UI::WindowsAndMessaging::HMENU> {
            let menu = CreatePopupMenu().ok()?;
            for item in items {
                if item.r#type == "separator" {
                    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
                    continue;
                }
                let label_w = to_wide_null(&item.label);
                if !item.submenu.is_empty() {
                    if let Some(sub) = build_menu(&item.submenu, id_map) {
                        let _ =
                            AppendMenuW(menu, MF_POPUP, sub.0 as usize, PCWSTR(label_w.as_ptr()));
                    }
                    continue;
                }
                id_map.push(item.id.clone());
                let cmd_id = id_map.len();
                let mut flags = MF_STRING;
                if !item.enabled {
                    flags |= MF_GRAYED;
                }
                if item.checked {
                    flags |= MF_CHECKED;
                }
                let _ = AppendMenuW(menu, flags, cmd_id, PCWSTR(label_w.as_ptr()));
            }
            Some(menu)
        }

        unsafe {
            let menu = build_menu(items, &mut id_map)?;
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let _ = SetForegroundWindow(hwnd);
            let picked = TrackPopupMenuEx(
                menu,
                (TPM_LEFTALIGN | TPM_RIGHTBUTTON | TPM_RETURNCMD).0,
                pt.x,
                pt.y,
                hwnd,
                None,
            );
            let _ = DestroyMenu(menu);
            if picked.0 > 0 {
                id_map.get((picked.0 as usize).saturating_sub(1)).cloned()
            } else {
                None
            }
        }
    }

    /// Opens native Windows `IFileOpenDialog` for picking one or multiple folders or files.
    pub fn pick_paths_dialog(folders_only: bool, multi_select: bool) -> Vec<PathBuf> {
        let mut result = Vec::new();
        unsafe {
            let com_hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let should_uninit = com_hr.is_ok();
            let dialog_res: Result<IFileOpenDialog, _> =
                CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL);
            if let Ok(dialog) = dialog_res {
                if let Ok(mut opts) = dialog.GetOptions() {
                    opts |= FOS_FORCEFILESYSTEM;
                    if folders_only {
                        opts |= FOS_PICKFOLDERS;
                    }
                    if multi_select {
                        opts |= FOS_ALLOWMULTISELECT;
                    }
                    let _ = dialog.SetOptions(opts);
                }

                if dialog.Show(HWND::default()).is_ok() {
                    if multi_select {
                        if let Ok(items) = dialog.GetResults() {
                            collect_shell_items(&items, &mut result);
                        }
                    } else if let Ok(item) = dialog.GetResult() {
                        if let Some(p) = shell_item_to_path(&item) {
                            result.push(p);
                        }
                    }
                }
            }
            if should_uninit {
                CoUninitialize();
            }
        }
        result
    }

    unsafe fn collect_shell_items(array: &IShellItemArray, out: &mut Vec<PathBuf>) {
        if let Ok(count) = array.GetCount() {
            for i in 0..count {
                if let Ok(item) = array.GetItemAt(i) {
                    if let Some(p) = shell_item_to_path(&item) {
                        out.push(p);
                    }
                }
            }
        }
    }

    unsafe fn shell_item_to_path(item: &IShellItem) -> Option<PathBuf> {
        let ptr: PWSTR = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = ptr.to_string().ok();
        CoTaskMemFree(Some(ptr.0.cast()));
        s.map(PathBuf::from)
    }

    /// Enumerates installed Windows system font families cleanly via GDI `EnumFontFamiliesExW`.
    pub fn list_system_fonts() -> Vec<String> {
        unsafe extern "system" fn enum_proc(
            lpelfe: *const LOGFONTW,
            _lpntme: *const TEXTMETRICW,
            _font_type: u32,
            lparam: LPARAM,
        ) -> i32 {
            if lpelfe.is_null() || lparam.0 == 0 {
                return 1;
            }
            let set = &mut *(lparam.0 as *mut BTreeSet<String>);
            let face = &(*lpelfe).lfFaceName;
            let end = face.iter().position(|&c| c == 0).unwrap_or(face.len());
            let name = String::from_utf16_lossy(&face[..end]);
            if !name.is_empty() && !name.starts_with('@') {
                set.insert(name);
            }
            1
        }

        let mut fonts = BTreeSet::<String>::new();
        unsafe {
            let hdc = GetDC(HWND::default());
            if !hdc.is_invalid() {
                let lf = LOGFONTW {
                    lfCharSet: DEFAULT_CHARSET,
                    ..Default::default()
                };
                EnumFontFamiliesExW(
                    hdc,
                    &lf,
                    Some(enum_proc),
                    LPARAM((&mut fonts as *mut BTreeSet<String>) as isize),
                    0,
                );
                let _ = ReleaseDC(HWND::default(), hdc);
            }
        }
        fonts.into_iter().collect()
    }

    /// Opens an external URL or local file via native Win32 `ShellExecuteW`.
    pub fn shell_open_path_or_url(target: &str) -> bool {
        let verb = to_wide_null("open");
        let file = to_wide_null(target);
        let hinst = unsafe {
            ShellExecuteW(
                HWND::default(),
                PCWSTR(verb.as_ptr()),
                PCWSTR(file.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                SW_SHOW,
            )
        };
        (hinst.0 as isize) > 32
    }

    /// Reveals a local file inside Windows Explorer (`explorer.exe /select,"<path>"`).
    pub fn reveal_in_explorer(path: &Path) -> bool {
        let mut normalized = path.to_string_lossy().replace('/', r"\");
        if let Some(unc) = normalized.strip_prefix(r"\\?\UNC\") {
            normalized = format!(r"\\{unc}");
        } else if let Some(rest) = normalized.strip_prefix(r"\\?\") {
            normalized = rest.to_string();
        }
        normalized = normalized.replace('"', "");
        let arg = format!("/select,\"{normalized}\"");
        let verb = to_wide_null("open");
        let exe = to_wide_null("explorer.exe");
        let params = to_wide_null(&arg);
        let hinst = unsafe {
            ShellExecuteW(
                HWND::default(),
                PCWSTR(verb.as_ptr()),
                PCWSTR(exe.as_ptr()),
                PCWSTR(params.as_ptr()),
                PCWSTR::null(),
                SW_SHOW,
            )
        };
        (hinst.0 as isize) > 32
    }

    /// Copies UTF-16 text directly to the Windows clipboard via Win32 API.
    pub fn copy_text_to_clipboard(text: &str) -> bool {
        const CF_UNICODETEXT: u32 = 13;
        let wide = to_wide_null(text);
        let byte_len = wide.len() * std::mem::size_of::<u16>();

        unsafe {
            if OpenClipboard(HWND::default()).is_err() {
                return false;
            }
            let _ = EmptyClipboard();
            let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, byte_len) else {
                let _ = CloseClipboard();
                return false;
            };
            let ptr = GlobalLock(hmem) as *mut u16;
            if ptr.is_null() {
                let _ = GlobalFree(hmem);
                let _ = CloseClipboard();
                return false;
            }
            std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
            let _ = GlobalUnlock(hmem);
            let ok = SetClipboardData(CF_UNICODETEXT, HANDLE(hmem.0)).is_ok();
            if !ok {
                let _ = GlobalFree(hmem);
            }
            let _ = CloseClipboard();
            ok
        }
    }

    /// Delivers a JSON message to WebView2's `window.chrome.webview` message channel
    /// without invoking script evaluation (faster and 100% CSP-safe).
    pub fn post_web_message_json(
        webview: &webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2,
        json_payload: &str,
    ) -> bool {
        let wide = to_wide_null(json_payload);
        unsafe { webview.PostWebMessageAsJson(PCWSTR(wide.as_ptr())).is_ok() }
    }

    /// Switches WebView2 renderer process memory target level (`Low` when minimized to tray,
    /// `Normal` when restored) via `ICoreWebView2_19::SetMemoryUsageTargetLevel`.
    pub fn set_webview2_memory_low(
        webview: &webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2,
        low: bool,
    ) -> bool {
        use webview2_com::Microsoft::Web::WebView2::Win32::{
            ICoreWebView2_19, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW,
            COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL,
        };
        use windows_core::Interface;

        let Ok(wv19) = webview.cast::<ICoreWebView2_19>() else {
            return false;
        };
        let level = if low {
            COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW
        } else {
            COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL
        };
        unsafe { wv19.SetMemoryUsageTargetLevel(level).is_ok() }
    }

    /// Attaches a native WebView2 `AdditionalObjects` (`ICoreWebView2File`) listener so
    /// files dropped from Windows Explorer resolve to their real OS file paths cleanly
    /// WITHOUT blocking standard DOM `drop` events.
    pub fn attach_webview2_file_drop_resolver(
        webview: &webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2,
    ) -> bool {
        use webview2_com::Microsoft::Web::WebView2::Win32::{
            ICoreWebView2, ICoreWebView2File, ICoreWebView2WebMessageReceivedEventArgs,
            ICoreWebView2WebMessageReceivedEventArgs2,
        };
        use webview2_com::WebMessageReceivedEventHandler;
        use windows::Win32::System::WinRT::EventRegistrationToken;
        use windows_core::Interface;

        let mut token = EventRegistrationToken::default();
        let handler = WebMessageReceivedEventHandler::create(Box::new(
            move |sender: Option<ICoreWebView2>,
                  args: Option<ICoreWebView2WebMessageReceivedEventArgs>| {
                let (Some(wv), Some(args)) = (sender, args) else {
                    return Ok(());
                };
                let Ok(args2) = args.cast::<ICoreWebView2WebMessageReceivedEventArgs2>() else {
                    return Ok(());
                };

                // Check if message is a drop-path resolution envelope
                let mut msg_ptr = PWSTR::null();
                if unsafe { args.WebMessageAsJson(&mut msg_ptr) }.is_err() || msg_ptr.is_null() {
                    return Ok(());
                }
                let raw_json = unsafe {
                    let s = msg_ptr.to_string().unwrap_or_default();
                    CoTaskMemFree(Some(msg_ptr.0.cast()));
                    s
                };
                let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&raw_json) else {
                    return Ok(());
                };
                let Some(req_id) = parsed.get("__agyResolveFiles").and_then(|v| v.as_str()) else {
                    return Ok(());
                };

                let mut resolved_paths: Vec<String> = Vec::new();
                if let Ok(list) = unsafe { args2.AdditionalObjects() } {
                    let mut count = 0u32;
                    if unsafe { list.Count(&mut count) }.is_ok() {
                        for i in 0..count {
                            if let Ok(obj) = unsafe { list.GetValueAtIndex(i) } {
                                if let Ok(file_obj) = obj.cast::<ICoreWebView2File>() {
                                    let mut path_ptr = PWSTR::null();
                                    if unsafe { file_obj.Path(&mut path_ptr) }.is_ok()
                                        && !path_ptr.is_null()
                                    {
                                        let p = unsafe {
                                            let s = path_ptr.to_string().unwrap_or_default();
                                            CoTaskMemFree(Some(path_ptr.0.cast()));
                                            s
                                        };
                                        if !p.is_empty() {
                                            resolved_paths.push(p);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }

                let reply = serde_json::json!({
                    "__agyResolvedFiles": req_id,
                    "paths": resolved_paths,
                })
                .to_string();
                let reply_w = to_wide_null(&reply);
                unsafe {
                    let _ = wv.PostWebMessageAsJson(PCWSTR(reply_w.as_ptr()));
                }
                Ok(())
            },
        ));

        unsafe { webview.add_WebMessageReceived(&handler, &mut token).is_ok() }
    }
}

#[cfg(windows)]
pub use imp::*;

#[cfg(not(windows))]
mod stub {
    use super::*;
    pub const WM_TRAY_CALLBACK: u32 = 0x0501;
    pub const HOTKEY_ID_TOGGLE: i32 = 1001;
    pub const HOTKEY_ID_STUDIO: i32 = 1002;

    pub struct LoadedAppIcons;
    impl LoadedAppIcons {
        pub fn load(_official_install_root: Option<&Path>) -> Self {
            Self
        }
        pub fn apply_to_window(&self, _hwnd_raw: isize) {}
        pub fn tray_hicon_raw(&self) -> Option<isize> {
            None
        }
    }

    pub struct SingleInstanceGuard;
    impl SingleInstanceGuard {
        pub fn acquire(
            _name: &str,
            _title: &str,
            _deep_link: Option<&str>,
        ) -> Result<Self, String> {
            Ok(Self)
        }
    }
    pub fn bring_window_to_front(_hwnd_raw: isize) {}
    pub fn read_antigravity_protocol_command() -> Option<String> {
        None
    }
    pub fn is_antigravity_protocol_pointing_to(_exe_path: &Path) -> bool {
        false
    }
    pub fn register_antigravity_protocol_handler(
        _exe_path: &Path,
        _icon_path: Option<&Path>,
    ) -> Result<(), String> {
        Ok(())
    }
    pub fn restore_official_antigravity_protocol_handler(
        _official_install_root: &Path,
    ) -> Result<(), String> {
        Ok(())
    }
    pub fn set_eco_qos(_enabled: bool) -> bool {
        false
    }
    pub fn trim_working_set() -> bool {
        false
    }
    pub fn query_process_memory() -> ProcessMemoryInfo {
        ProcessMemoryInfo::default()
    }
    pub fn set_dark_titlebar(_hwnd_raw: isize, _dark: bool) {}
    pub fn configure_frameless_window_dwm(_hwnd_raw: isize, _dark: bool) {}
    pub fn add_tray_icon(_hwnd_raw: isize, _tooltip: &str, _tray_hicon: Option<isize>) -> bool {
        false
    }
    pub fn remove_tray_icon(_hwnd_raw: isize) {}
    pub fn send_native_notification(_hwnd_raw: isize, _title: &str, _body: &str) -> bool {
        false
    }
    pub fn register_global_hotkey(_hwnd_raw: isize, _id: i32, _combo: &str) -> bool {
        false
    }
    pub fn unregister_global_hotkey(_hwnd_raw: isize, _id: i32) {}
    pub fn show_native_context_menu(_hwnd_raw: isize, _items: &[NativeMenuItem]) -> Option<String> {
        None
    }
    pub fn pick_paths_dialog(_folders_only: bool, _multi_select: bool) -> Vec<PathBuf> {
        Vec::new()
    }
    pub fn list_system_fonts() -> Vec<String> {
        vec!["Inter".into(), "Segoe UI".into(), "Consolas".into()]
    }
    pub fn shell_open_path_or_url(_target: &str) -> bool {
        false
    }
    pub fn reveal_in_explorer(_path: &Path) -> bool {
        false
    }
    pub fn copy_text_to_clipboard(_text: &str) -> bool {
        false
    }
    pub fn install_window_message_hook(
        _hwnd_raw: isize,
        _on_signal: impl Fn(NativeWindowSignal) + Send + Sync + 'static,
    ) -> bool {
        false
    }
}

#[cfg(not(windows))]
pub use stub::*;
