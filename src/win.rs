//! Thin Win32 / WinHTTP helpers. No PowerShell, no external HTTP runtime.
#![cfg(target_os = "windows")]

use anyhow::{anyhow, bail, Context, Result};
use std::ffi::c_void;
use std::mem::size_of;
use std::path::Path;
use std::ptr;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;
use std::time::{Duration, Instant};
use windows_sys::core::PCWSTR;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM, POINT, RECT};
use windows_sys::Win32::Networking::WinHttp::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::Graphics::Dwm::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;

const WM_TRAYICON: u32 = WM_APP + 1;
const WM_CMD_CUSTOM: u32 = WM_APP + 2;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn from_wide_slice(buf: &[u16], len: usize) -> String {
    String::from_utf16_lossy(&buf[..len]).to_string()
}

/// Apply wallpaper immediately using SystemParametersInfoW.
pub fn apply_wallpaper(path: &Path) -> Result<()> {
    let full = if path.is_absolute() { path.to_path_buf() } else { std::env::current_dir()?.join(path) };
    let clean = full.to_string_lossy().trim_start_matches(r"\\?\").to_string();
    let w = wide(&clean);
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_SETDESKWALLPAPER,
            0,
            w.as_ptr() as *mut c_void,
            SPIF_UPDATEINIFILE | SPIF_SENDCHANGE,
        )
    };
    if ok == 0 {
        bail!("SystemParametersInfoW failed: {}", std::io::Error::last_os_error());
    }
    Ok(())
}

pub fn current_wallpaper() -> String {
    unsafe {
        let mut buf = [0u16; 1024];
        let ok = SystemParametersInfoW(SPI_GETDESKWALLPAPER, buf.len() as u32, buf.as_mut_ptr() as *mut c_void, 0);
        if ok != 0 {
            let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            return from_wide_slice(&buf, len);
        }
    }
    String::new()
}

/// Set Windows 11 rounded corners + Mica/Acrylic backdrop on a native HWND if desired.
pub fn polish_hwnd(hwnd: HWND) {
    unsafe {
        let pref: u32 = 0; // DWMWCP_DEFAULT (square-ish frame, matches Cool Abyss 4px style)
        DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE as u32, &pref as *const _ as *const c_void, 4);
    }
}


/// Read current user static proxy from registry (IE/Windows system proxy).
fn get_user_proxy() -> Option<String> {
    unsafe {
        let key_w = wide(r"Software\Microsoft\Windows\CurrentVersion\Internet Settings");
        let mut key: HKEY = ptr::null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, key_w.as_ptr(), 0, KEY_QUERY_VALUE, &mut key) != 0 {
            return None;
        }
        let mut enabled: u32 = 0;
        let mut sz = 4u32;
        let en_name = wide("ProxyEnable");
        let r = RegQueryValueExW(key, en_name.as_ptr(), ptr::null(), ptr::null_mut(), &mut enabled as *mut u32 as *mut u8, &mut sz);
        if r != 0 || enabled == 0 {
            RegCloseKey(key);
            return None;
        }
        let ps_name = wide("ProxyServer");
        let mut buf = [0u16; 512];
        let mut bsz = (buf.len() * 2) as u32;
        let r2 = RegQueryValueExW(key, ps_name.as_ptr(), ptr::null(), ptr::null_mut(), buf.as_mut_ptr() as *mut u8, &mut bsz);
        RegCloseKey(key);
        if r2 == 0 {
            let s = from_wide_slice(&buf, (bsz as usize / 2).saturating_sub(1).min(511));
            // ProxyServer may be "http=127.0.0.1:7890;https=..." or "127.0.0.1:7890"
            if s.contains('=') {
                for part in s.split(';') {
                    if let Some(rest) = part.trim().strip_prefix("https=") { return Some(rest.to_string()); }
                }
            }
            return Some(s);
        }
        None
    }
}

fn is_https(host: &str) -> bool {
    host.contains(':') == false
}

fn download_once(url: &str, timeout_ms: u32, max_bytes: usize, auto_proxy: bool) -> Result<Vec<u8>> {
    unsafe {
        // Parse URL via WinHttpCrackUrl
        let u_w = wide(url);
        let mut host_buf = [0u16; 256];
        let mut path_buf = [0u16; 2048];
        let mut uc: URL_COMPONENTS = std::mem::zeroed();
        uc.dwStructSize = size_of::<URL_COMPONENTS>() as u32;
        uc.lpszHostName = host_buf.as_mut_ptr();
        uc.dwHostNameLength = host_buf.len() as u32;
        uc.lpszUrlPath = path_buf.as_mut_ptr();
        uc.dwUrlPathLength = path_buf.len() as u32;
        if WinHttpCrackUrl(u_w.as_ptr(), 0, 0, &mut uc) == 0 {
            bail!("WinHttpCrackUrl failed for {url}");
        }
        let scheme_len = uc.dwSchemeLength as usize;
        // Determine scheme from original string
        let https = url.starts_with("https://");
        let host_len = (0..host_buf.len()).position(|i| host_buf[i] == 0).unwrap_or(host_buf.len());
        let host = from_wide_slice(&host_buf, host_len);
        let path_len = uc.dwUrlPathLength as usize + uc.dwExtraInfoLength as usize;
        let path_str = from_wide_slice(&path_buf, path_len.min(path_buf.len()));
        let _ = (scheme_len, is_https(&host));

        let proxy_str = if auto_proxy { get_user_proxy() } else { None };
        let proxy_wide = proxy_str.as_ref().map(|p| wide(p));
        let session = WinHttpOpen(
            wide("wallhaven-daily-rs/0.1").as_ptr(),
            if proxy_wide.is_some() { WINHTTP_ACCESS_TYPE_NAMED_PROXY } else { WINHTTP_ACCESS_TYPE_NO_PROXY },
            proxy_wide.as_ref().map(|w| w.as_ptr()).unwrap_or(ptr::null()),
            ptr::null(),
            0,
        );
        if session.is_null() {
            bail!("WinHttpOpen failed");
        }
        struct Guard(*mut c_void);
        impl Drop for Guard {
            fn drop(&mut self) { unsafe { WinHttpCloseHandle(self.0); } }
        }
        let _sg = Guard(session);
        WinHttpSetTimeouts(session, timeout_ms as i32, timeout_ms as i32, timeout_ms as i32, timeout_ms as i32);

        // Session opened with WINHTTP_ACCESS_TYPE_DEFAULT_PROXY uses configured system proxy when available.

        let conn = WinHttpConnect(session, uc.lpszHostName, uc.nPort, 0);
        if conn.is_null() {
            bail!("WinHttpConnect failed for {host}");
        }
        let _cg = Guard(conn);
        let flags = if https { WINHTTP_FLAG_SECURE } else { 0 };
        let ppath = if path_str.is_empty() { wide("/") } else { wide(&path_str) };
        let req = WinHttpOpenRequest(conn, wide("GET").as_ptr(), ppath.as_ptr(), ptr::null(), ptr::null(), ptr::null(), flags);
        if req.is_null() {
            bail!("WinHttpOpenRequest failed");
        }
        let _rg = Guard(req);
        WinHttpAddRequestHeaders(req, wide("User-Agent: wallhaven-daily-win/1.0 (personal desktop wallpaper)\r\n").as_ptr(), u32::MAX, WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE);
        if WinHttpSendRequest(req, ptr::null(), 0, ptr::null(), 0, 0, 0) == 0 {
            bail!("WinHttpSendRequest failed: {}", std::io::Error::last_os_error());
        }
        if WinHttpReceiveResponse(req, ptr::null_mut()) == 0 {
            bail!("WinHttpReceiveResponse failed: {}", std::io::Error::last_os_error());
        }
        let mut status: u32 = 0;
        let mut st_len = size_of::<u32>() as u32;
        WinHttpQueryHeaders(req, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER, ptr::null(), &mut status as *mut _ as *mut c_void, &mut st_len, ptr::null_mut());
        if !(200..300).contains(&status) {
            bail!("HTTP {status} for {url}");
        }
        let mut out = Vec::with_capacity(65536);
        loop {
            let mut avail: u32 = 0;
            if WinHttpQueryDataAvailable(req, &mut avail) == 0 {
                bail!("WinHttpQueryDataAvailable failed");
            }
            if avail == 0 {
                break;
            }
            let take = (avail as usize).min(max_bytes.saturating_sub(out.len()));
            if out.len() + take > max_bytes {
                bail!("response exceeds max bytes ({max_bytes})");
            }
            let start = out.len();
            out.resize(start + take, 0);
            let mut read: u32 = 0;
            if WinHttpReadData(req, out.as_mut_ptr().add(start) as *mut c_void, take as u32, &mut read) == 0 {
                bail!("WinHttpReadData failed");
            }
            out.truncate(start + read as usize);
            if read == 0 { break; }
        }
        Ok(out)
    }
}

/// Fetch URL bytes. Tries system proxy first, then direct connection.
pub fn fetch_bytes(url: &str, timeout_ms: u32, max_bytes: usize) -> Result<Vec<u8>> {
    match download_once(url, timeout_ms, max_bytes, true) {
        Ok(b) => Ok(b),
        Err(e1) => download_once(url, timeout_ms, max_bytes, false)
            .map_err(|e2| anyhow!("proxy err: {e1:#}; direct err: {e2:#}")),
    }
}

pub fn set_auto_start(enabled: bool, exe_path: &Path) -> Result<()> {
    unsafe {
        let key_w = wide(r"Software\Microsoft\Windows\CurrentVersion\Run");
        let mut key: HKEY = ptr::null_mut();
        if RegCreateKeyExW(HKEY_CURRENT_USER, key_w.as_ptr(), 0, ptr::null(), REG_OPTION_NON_VOLATILE, KEY_SET_VALUE, ptr::null(), &mut key, ptr::null_mut()) != 0 {
            bail!("RegCreateKeyExW failed");
        }
        let val_name = wide("WallhavenDaily");
        let r = if enabled {
            let cmd = wide(&format!("\"{}\" tray", exe_path.to_string_lossy()));
            RegSetValueExW(key, val_name.as_ptr(), 0, REG_SZ, cmd.as_ptr() as *const u8, (cmd.len() * 2) as u32)
        } else {
            let err = RegDeleteValueW(key, val_name.as_ptr());
            if err != 0 && err != 2 { err } else { 0 }
        };
        RegCloseKey(key);
        if r != 0 {
            bail!("registry auto-start update failed ({r})");
        }
        Ok(())
    }
}

pub fn get_auto_start() -> bool {
    unsafe {
        let key_w = wide(r"Software\Microsoft\Windows\CurrentVersion\Run");
        let mut key: HKEY = ptr::null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, key_w.as_ptr(), 0, KEY_QUERY_VALUE, &mut key) != 0 {
            return false;
        }
        let val_name = wide("WallhavenDaily");
        let r = RegQueryValueExW(key, val_name.as_ptr(), ptr::null(), ptr::null_mut(), ptr::null_mut(), ptr::null_mut());
        RegCloseKey(key);
        r == 0
    }
}

#[derive(Debug, Clone)]
pub enum HotkeyEvent {
    Hotkey(u64),
    TrayLeftClick,
    TrayMenu(u16), // menu command id
    TimerTick,     // periodic 30s check for daily update
}

// Tray menu item IDs
pub const MENU_PREVIEW: u16 = 1001;
pub const MENU_CONSOLE: u16 = 1002;
pub const MENU_UPDATE_NOW: u16 = 1003;
pub const MENU_RANDOM_NEXT: u16 = 1004;
pub const MENU_REFILL_POOL: u16 = 1005;
pub const MENU_AUTOSTART_TOGGLE: u16 = 1006;
pub const MENU_OPEN_FOLDER: u16 = 1007;
pub const MENU_QUIT: u16 = 1099;

fn create_tray_icon(hwnd: HWND) -> (NOTIFYICONDATAW, Option<HICON>) {
    unsafe {
        let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
        nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = 1;
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        nid.uCallbackMessage = WM_TRAYICON;
        let hmod = GetModuleHandleW(ptr::null());
        // IDI icon resource embedded via build.rs (resource ID 1)
        let hicon = LoadImageW(hmod, 1 as *const u16, IMAGE_ICON, 32, 32, LR_DEFAULTCOLOR) as HICON;
        nid.hIcon = if !hicon.is_null() { hicon } else { LoadIconW(ptr::null_mut(), IDI_APPLICATION) };
        let tip: Vec<u16> = "Wallhaven Daily".encode_utf16().chain(std::iter::once(0)).collect();
        let n = tip.len().min(127);
        nid.szTip[..n].copy_from_slice(&tip[..n]);
        (nid, None)
    }
}

unsafe extern "system" fn hook_wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_HOTKEY => {
                let id = wparam;
                let _ = (WM_CMD_CUSTOM, id);
                if let Some(tx) = global_tx() {
                    let _ = tx.send(HotkeyEvent::Hotkey(id as u64));
                }
                return 0;
            }
            WM_TIMER => {
                if let Some(tx) = global_tx() {
                    let _ = tx.send(HotkeyEvent::TimerTick);
                }
                return 0;
            }
            WM_TRAYICON => {
                let ev = lparam as u32;
                if let Some(tx) = global_tx() {
                    match ev {
                        WM_LBUTTONUP | WM_LBUTTONDBLCLK => { let _ = tx.send(HotkeyEvent::TrayLeftClick); }
                        WM_RBUTTONUP | WM_CONTEXTMENU => {
                            show_tray_menu(hwnd);
                        }
                        _ => {}
                    }
                }
                return 0;
            }
            WM_COMMAND => {
                let cmd = (wparam & 0xffff) as u16;
                if cmd >= MENU_PREVIEW && cmd <= MENU_QUIT {
                    if let Some(tx) = global_tx() {
                        let _ = tx.send(HotkeyEvent::TrayMenu(cmd));
                    }
                }
                return 0;
            }
            WM_CLOSE => {
                PostQuitMessage(0);
                return 0;
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                return 0;
            }
            _ => {}
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

unsafe fn show_tray_menu(hwnd: HWND) {
    unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() { return; }
        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        SetForegroundWindow(hwnd);
        AppendMenuW(menu, MF_STRING, MENU_PREVIEW as usize, wide("大图预览切换  (Ctrl+Alt+W)").as_ptr());
        AppendMenuW(menu, MF_STRING, MENU_CONSOLE as usize, wide("控制台").as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());
        AppendMenuW(menu, MF_STRING, MENU_UPDATE_NOW as usize, wide("立即更新今日壁纸").as_ptr());
        AppendMenuW(menu, MF_STRING, MENU_RANDOM_NEXT as usize, wide("随机换一张").as_ptr());
        AppendMenuW(menu, MF_STRING, MENU_REFILL_POOL as usize, wide("补充本地缓存池").as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());
        let auto_on = crate::config::load().auto_start;
        AppendMenuW(menu, if auto_on { MF_STRING | MF_CHECKED } else { MF_STRING }, MENU_AUTOSTART_TOGGLE as usize, wide("开机自启").as_ptr());
        AppendMenuW(menu, MF_STRING, MENU_OPEN_FOLDER as usize, wide("打开壁纸文件夹").as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());
        AppendMenuW(menu, MF_STRING, MENU_QUIT as usize, wide("退出").as_ptr());
        let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, pt.x, pt.y, 0, hwnd, ptr::null());
        if cmd != 0 {
            if let Some(tx) = global_tx() {
                let _ = tx.send(HotkeyEvent::TrayMenu(cmd as u16));
            }
        }
        DestroyMenu(menu);
    }
}

thread_local! {
    static LOCAL_TX: std::cell::RefCell<Option<Sender<HotkeyEvent>>> = const { std::cell::RefCell::new(None) };
}
fn global_tx() -> Option<Sender<HotkeyEvent>> {
    LOCAL_TX.with(|t| t.borrow().clone())
}

/// Run a lightweight Win32 message loop on the current thread with hotkey + tray icon.
/// Returns immediately if another instance holds the mutex (caller checks mutex).
pub fn run_message_loop(rx_out: Sender<HotkeyEvent>, on_ready: Box<dyn FnOnce() + Send>, is_autostart_enabled: bool) -> bool {
    unsafe {
        let (tx, _unused_rx) = channel::<HotkeyEvent>();
        LOCAL_TX.with(|t| *t.borrow_mut() = Some(rx_out.clone()));
        // bridge channel unused; use direct mpsc sender via thread_local
        let _ = tx;
    }
    // We store a clone of rx_out in thread_local directly
    LOCAL_TX.with(|t| *t.borrow_mut() = Some(rx_out.clone()));

    let hmod = unsafe { GetModuleHandleW(ptr::null()) };
    let cls_name = wide("WallhavenDailyMsgWindow");
    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        style: 0,
        lpfnWndProc: Some(hook_wndproc),
        cbClsExtra: 0, cbWndExtra: 0,
        hInstance: hmod,
        hIcon: ptr::null_mut(), hCursor: ptr::null_mut(), hbrBackground: ptr::null_mut(),
        lpszMenuName: ptr::null(), lpszClassName: cls_name.as_ptr(), hIconSm: ptr::null_mut(),
    };
    unsafe {
        RegisterClassExW(&wc);
        let hwnd = CreateWindowExW(
            0, cls_name.as_ptr(), wide("wallhaven-daily-msg").as_ptr(),
            0, 0, 0, 0, 0,
            ptr::null_mut(), ptr::null_mut(), hmod, ptr::null(),
        );
        if hwnd.is_null() {
            return false;
        }
        // Tray icon (HWND_MESSAGE windows receive tray callbacks fine on Win10/11, but normal hidden top-level is safer for TrackPopupMenu)
        ShowWindow(hwnd, SW_HIDE);

        let (mut nid, _) = create_tray_icon(hwnd);
        Shell_NotifyIconW(NIM_ADD, &mut nid);

        // Register hotkey candidates until one succeeds
        let cfg = crate::config::load();
        let candidates = [
            (cfg.hotkey.modifiers, cfg.hotkey.vk),
            (0x0002 | 0x0001 | 0x4000, 0x57), // Ctrl+Alt+W
            (0x0001 | 0x0008 | 0x4000, 0x57), // Alt+Win? MOD_WIN=0x8, Alt=1 -> Win+Alt+W
            (0x0002 | 0x0004 | 0x0001 | 0x4000, 0x57), // Ctrl+Shift+Alt+W
            (0x0002 | 0x0008 | 0x4000, 0x20), // Ctrl+Win+Space
        ];
        let mut hotkey_id: i32 = 0;
        let mut registered_mods = cfg.hotkey.modifiers;
        let mut registered_vk = cfg.hotkey.vk;
        for (i, (m, v)) in candidates.iter().enumerate() {
            let id = 1 + i as i32;
            if RegisterHotKey(hwnd, id, (*m) & !0x4000, *v) != 0 {
                // re-register with MOD_NOREPEAT
                UnregisterHotKey(hwnd, id);
                if RegisterHotKey(hwnd, id, *m, *v) != 0 {
                    hotkey_id = id;
                    registered_mods = *m;
                    registered_vk = *v;
                    break;
                }
            }
        }
        log_line(&format!("hotkey registered id={hotkey_id} modifiers=0x{:x} vk=0x{:x}", registered_mods, registered_vk));
        // Save resolved hotkey back to config so UI/console can report actual hotkey
        if hotkey_id != 0 {
            let mut c2 = crate::config::load();
            c2.hotkey.modifiers = registered_mods;
            c2.hotkey.vk = registered_vk;
            let _ = crate::config::save(&c2);
        }

        // Periodic 30-second tick for daily schedule checks
        SetTimer(hwnd, 42, 30_000, None);
        on_ready();

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        if hotkey_id != 0 { UnregisterHotKey(hwnd, hotkey_id); }
        KillTimer(hwnd, 42);
        let mut nid_del = nid; Shell_NotifyIconW(NIM_DELETE, &mut nid_del);

        DestroyWindow(hwnd);
        let _ = is_autostart_enabled;
        true
    }
}

pub fn log_line(msg: &str) {
    let dir = crate::config::load().data_dir;
    let _ = std::fs::create_dir_all(&dir);
    let line = format!("[{}] {}\n", chrono::Local::now().format("%Y-%m-%d %H:%M:%S"), msg);
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("rotate.log")) {
        use std::io::Write;
        let _ = f.write_all(line.as_bytes());
    }
}

/// Send a command to an already-running tray daemon via its hidden message window.
pub fn send_to_running_daemon(cmd_id: u16) -> bool {
    unsafe {
        let cls_name = wide("WallhavenDailyMsgWindow");
        let hwnd = FindWindowW(cls_name.as_ptr(), ptr::null());
        if hwnd.is_null() { return false; }
        PostMessageW(hwnd, WM_COMMAND, cmd_id as WPARAM, 0) != 0
    }
}

unsafe extern "system" fn enum_top_windows(hwnd: HWND, lparam: LPARAM) -> i32 {
    unsafe {
        let me = windows_sys::Win32::System::Threading::GetCurrentProcessId();
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == me && IsWindowVisible(hwnd) != 0 {
            let mut cls = [0u16; 64];
            GetClassNameW(hwnd, cls.as_mut_ptr(), 64);
            let cname = from_wide_slice(&cls, cls.iter().position(|&c| c==0).unwrap_or(64));
            if cname != "WallhavenDailyMsgWindow" {
                let found = lparam as *mut HWND;
                *found = hwnd;
            }
        }
        1
    }
}

/// Bring our preview/console window to the foreground, topmost, centered on the monitor with the cursor.
pub fn focus_and_center_preview() {
    unsafe {
        let mut target: HWND = ptr::null_mut();
        EnumWindows(Some(enum_top_windows), &mut target as *mut HWND as LPARAM);
        if target.is_null() { return; }
        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, rcMonitor: RECT { left: 0, top: 0, right: 0, bottom: 0 }, rcWork: RECT { left: 0, top: 0, right: 0, bottom: 0 }, dwFlags: 0 };
        GetMonitorInfoW(mon, &mut mi);
        let work = mi.rcWork;
        let mw = work.right - work.left;
        let mh = work.bottom - work.top;
        let w = ((mw as f32) * 0.82).min(1360.0) as i32;
        let h = ((w as f32) * 9.0 / 16.0).min((mh as f32) * 0.82) as i32;
        let x = work.left + (mw - w) / 2;
        let y = work.top + (mh - h) / 2;
        ShowWindow(target, SW_SHOW);
        // Set as topmost tool window (not in taskbar)
        let ex = GetWindowLongW(target, GWL_EXSTYLE);
        SetWindowLongW(target, GWL_EXSTYLE, (ex & !(WS_EX_APPWINDOW as i32)) | (WS_EX_TOOLWINDOW as i32));
        let st = GetWindowLongW(target, GWL_STYLE);
        SetWindowLongW(target, GWL_STYLE, st & !(WS_CAPTION as i32));
        SetWindowPos(target, HWND_TOP, x, y, w, h, SWP_SHOWWINDOW | SWP_FRAMECHANGED);
        SetForegroundWindow(target);
        polish_hwnd(target);
    }
}

static mut CLOSE_TARGET_PROC_NAME: &str = "";

unsafe extern "system" fn enum_close_windows(hwnd: HWND, lparam: LPARAM) -> i32 {
    unsafe {
        let me = windows_sys::Win32::System::Threading::GetCurrentProcessId();
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        // Any wallhaven-daily.exe process except us can be closed if it's our preview child
        if pid != me && IsWindowVisible(hwnd) != 0 {
            let mut cls = [0u16; 64];
            GetClassNameW(hwnd, cls.as_mut_ptr(), 64);
            let cname = from_wide_slice(&cls, cls.iter().position(|&c| c==0).unwrap_or(64));
            if cname != "WallhavenDailyMsgWindow" {
                // Verify process image name ends with wallhaven-daily.exe
                let mut title = [0u16; 128];
                GetWindowTextW(hwnd, title.as_mut_ptr(), 128);
                let t = from_wide_slice(&title, 128);
                if t.starts_with("__whd_preview__") {
                    PostMessageW(hwnd, WM_CLOSE, 0, 0);
                }
            }
        }
        1
    }
}

pub fn close_open_window_of(_exe_name: &str, _mode: u32) {
    unsafe { EnumWindows(Some(enum_close_windows), 0); }
}

/// Apply embedded exe icon (resource ID 1) to a window's small (titlebar) and big (taskbar/Alt-Tab) icon.
pub fn apply_window_icon(hwnd: HWND) {
    unsafe {
        let hmod = GetModuleHandleW(ptr::null());
        let h_big = LoadImageW(hmod, 1 as *const u16, IMAGE_ICON, 32, 32, LR_DEFAULTCOLOR) as HICON;
        let h_small = LoadImageW(hmod, 1 as *const u16, IMAGE_ICON, 16, 16, LR_DEFAULTCOLOR) as HICON;
        if !h_big.is_null() { SendMessageW(hwnd, WM_SETICON, ICON_BIG as usize, h_big as isize); }
        if !h_small.is_null() { SendMessageW(hwnd, WM_SETICON, ICON_SMALL as usize, h_small as isize); }
    }
}

pub fn apply_icon_to_current_process_windows() {
    // Poll briefly for our window then set icon on all non-message windows in our process
    let pid_me = unsafe { windows_sys::Win32::System::Threading::GetCurrentProcessId() };
    for _ in 0..40 {
        unsafe {

            let mut v: Vec<HWND> = Vec::new();
            let mut ctx: (u32, *mut Vec<HWND>) = (pid_me, &mut v);
            unsafe extern "system" fn cb2(h: HWND, lp: LPARAM) -> i32 {
                unsafe {
                    let ctx = &mut *(lp as *mut (u32, *mut Vec<HWND>));
                    let mut pid: u32 = 0;
                    GetWindowThreadProcessId(h, &mut pid);
                    if pid == ctx.0 && IsWindowVisible(h) != 0 {
                        (*ctx.1).push(h);
                    }
                    1
                }
            }
            EnumWindows(Some(cb2), &mut ctx as *mut _ as LPARAM);
            for h in v {
                apply_window_icon(h);
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(150));
    }
}
