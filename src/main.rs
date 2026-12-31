#![windows_subsystem = "windows"]

mod bluetooth;
mod config;
mod hid;
mod history;
mod keychron;
mod model;
mod render;
mod startup;

use std::collections::{HashMap, HashSet};
use std::env;
use std::mem::{size_of, zeroed};
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::{
    atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering},
    Arc, Mutex, OnceLock,
};

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HWND, LPARAM, LRESULT, POINT, RECT, SIZE,
    WPARAM,
};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, EndPaint, GetDC,
    InvalidateRect, ReleaseDC, ScreenToClient, SelectObject, SetDIBitsToDevice, AC_SRC_ALPHA,
    AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, PAINTSTRUCT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, REG_DWORD,
};
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::Shell::{
    SHQueryUserNotificationState, ShellExecuteW, Shell_NotifyIconW, NIF_ICON, NIF_INFO,
    NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu,
    DestroyWindow, DispatchMessageW, FindWindowExW, FindWindowW, GetClassNameW, GetClientRect,
    GetCursorPos, GetForegroundWindow, GetMessageW, GetWindowLongPtrW, GetWindowRect,
    IsWindowVisible, KillTimer, LoadIconW, ModifyMenuW, PostMessageW, PostQuitMessage,
    RegisterClassExW, RegisterDeviceNotificationW, RegisterWindowMessageW, SendMessageW,
    SetForegroundWindow, SetParent, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    TrackPopupMenu, TranslateMessage, UnregisterDeviceNotification, UpdateLayeredWindow,
    DEVICE_NOTIFY_ALL_INTERFACE_CLASSES, DEVICE_NOTIFY_WINDOW_HANDLE,
    DEV_BROADCAST_DEVICEINTERFACE_W, GWL_EXSTYLE, GWL_STYLE, HICON, HMENU, HWND_TOP, MF_BYCOMMAND,
    MF_CHECKED, MF_GRAYED, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MSG, SWP_FRAMECHANGED,
    SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_HIDE, SW_SHOW, TPM_BOTTOMALIGN, TPM_LEFTALIGN, ULW_ALPHA,
    WM_APP, WM_COMMAND, WM_CONTEXTMENU, WM_DESTROY, WM_DEVICECHANGE, WM_DISPLAYCHANGE,
    WM_KEYDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WM_POWERBROADCAST, WM_RBUTTONUP,
    WM_SETTINGCHANGE, WM_SIZE, WM_TIMER, WM_USER, WNDCLASSEXW, WS_CAPTION, WS_CHILD,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_OVERLAPPEDWINDOW,
    WS_POPUP, WS_SYSMENU, WS_VISIBLE,
};

use hid::to_wide_null;
use history::{
    clear_history, history_buttons, history_csv_path, refresh_backup_state, render_history_window,
    restore_history_backup, HistoryAction,
};
use keychron::Worker;
use model::Snapshot;
use render::{render_taskbar_strip, SlotHitbox};

const WM_TRAY_CALLBACK: u32 = WM_USER + 1;
const WM_DATA_UPDATED: u32 = WM_APP + 1;
const WM_UPDATE_CHECK_DONE: u32 = WM_APP + 2;

const TIMER_POLL_ID: usize = 1;
const TIMER_DEBOUNCE_ID: usize = 2;
const TIMER_LAYOUT_ID: usize = 3;
const TIMER_FOLLOWUP_ID: usize = 4;
const POLL_INTERVAL_MS: u32 = 10_000;
const DEBOUNCE_MS: u32 = 350;
const FOLLOWUP_MS: u32 = 1_600;
const LAYOUT_CHECK_MS: u32 = 500;
const DBT_DEVTYP_DEVICEINTERFACE: u32 = 0x0000_0005;

const ICON_ID_BACKUP: u32 = 1;

const CMD_REFRESH: usize = 1001;
const CMD_HISTORY: usize = 1002;
const CMD_LAUNCHER: usize = 1003;
const CMD_AUTOSTART: usize = 1004;
const CMD_TOGGLE_BAR: usize = 1005;
const CMD_EXIT: usize = 1006;
const CMD_CHECK_UPDATE: usize = 1007;

const RELEASES_LATEST_URL: &str = "https://github.com/DrDoooooom/key_bat/releases/latest";
const RELEASES_API_URL: &str = "https://api.github.com/repos/DrDoooooom/key_bat/releases/latest";

const CMD_INFO_MOUSE: usize = 9001;
const CMD_INFO_KB: usize = 9002;
const VK_ESCAPE: usize = 0x1B;

const LAUNCHER_FALLBACK_URL: &str = "https://launcher.keychron.com/";

// Tooltip Win32 constants
const TTM_ADDTOOLW: u32 = WM_USER + 50;
const TTM_UPDATETIPTEXTW: u32 = WM_USER + 57;
const TTM_SETMAXTIPWIDTH: u32 = WM_USER + 24;
const TTF_IDISHWND: u32 = 0x0001;
const TTF_SUBCLASS: u32 = 0x0010;
const TTS_ALWAYSTIP: u32 = 0x01;
const TTS_NOPREFIX: u32 = 0x02;

#[repr(C)]
struct ToolInfoW {
    cb_size: u32,
    u_flags: u32,
    hwnd: HWND,
    u_id: usize,
    rect: RECT,
    hinst: isize,
    lpsz_text: *mut u16,
    lparam: LPARAM,
    lp_reserved: *mut std::ffi::c_void,
}

/// UI-thread state kept under short-scoped mutex locks.
/// RULE: Never hold APP's mutex across any Win32 call that may dispatch messages to wnd_proc.
struct AppState {
    snapshot: Arc<Mutex<Snapshot>>,
    worker: Worker,
    msg_hwnd: usize,
    widget_hwnd: usize,
    tray_parent: usize,
    tooltip_hwnd: usize,
    backup_icon: usize,
    last_backup_tip: String,
    slots: Vec<SlotHitbox>,
    hovered_slot: Option<usize>,
    bar_enabled: bool,
    bar_visible: bool,
    last_w: i32,
    last_h: i32,
    last_x: i32,
    last_y: i32,
    low_warned: HashSet<String>,
    latest_update: Option<String>,
}

static TASKBAR_CREATED_MSG: AtomicU32 = AtomicU32::new(0);
static DARK_THEME: AtomicBool = AtomicBool::new(true);
static UPDATE_CHECKING: AtomicBool = AtomicBool::new(false);
static PENDING_UPDATE_RESULT: OnceLock<Mutex<Option<Result<Option<String>, String>>>> = OnceLock::new();
static HISTORY_HWND: AtomicUsize = AtomicUsize::new(0);
static HISTORY_RANGE_SECS: AtomicU64 = AtomicU64::new(86_400);
static HISTORY_HOVER: AtomicU32 = AtomicU32::new(0);
static HISTORY_HOVER_SAMPLE: AtomicU32 = AtomicU32::new(u32::MAX);
static HISTORY_CACHE: OnceLock<Mutex<Option<(u64, u64, Vec<history::HistoryEntry>, HashMap<String, u64>)>>> = OnceLock::new();

fn history_cache_get(range_secs: u64) -> (Vec<history::HistoryEntry>, HashMap<String, u64>, u64) {
    let m = HISTORY_CACHE.get_or_init(|| Mutex::new(None));
    let mut guard = m.lock().unwrap();
    if let Some((cached_range, cached_now, ref entries, ref full_map)) = *guard {
        if cached_range == range_secs {
            return (entries.clone(), full_map.clone(), cached_now);
        }
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let entries = history::load_history(range_secs);
    let full_map = history::load_last_full_map();
    *guard = Some((range_secs, now, entries.clone(), full_map.clone()));
    (entries, full_map, now)
}

fn history_cache_clear() {
    if let Some(m) = HISTORY_CACHE.get() {
        *m.lock().unwrap() = None;
    }
    HISTORY_HOVER_SAMPLE.store(u32::MAX, Ordering::Relaxed);
}

fn encode_sample(s: Option<(usize, usize)>) -> u32 {
    match s {
        Some((d, i)) => ((d.min(0xFFFF) as u32) << 16) | (i.min(0xFFFF) as u32),
        None => u32::MAX,
    }
}

fn decode_sample(code: u32) -> Option<(usize, usize)> {
    if code == u32::MAX {
        None
    } else {
        Some(((code >> 16) as usize, (code & 0xFFFF) as usize))
    }
}
static OPEN_MENU: AtomicUsize = AtomicUsize::new(0);
static APP: OnceLock<Mutex<AppState>> = OnceLock::new();

fn read_dark_taskbar_reg() -> bool {
    let key_w = to_wide_null(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
    let val_w = to_wide_null("SystemUsesLightTheme");
    let mut hkey: HKEY = null_mut();
    if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, key_w.as_ptr(), 0, KEY_READ, &mut hkey) } != 0 {
        return true;
    }
    let mut val = 0u32;
    let mut len = 4u32;
    let mut ty = 0u32;
    let ok = unsafe {
        RegQueryValueExW(
            hkey,
            val_w.as_ptr(),
            null(),
            &mut ty,
            &mut val as *mut u32 as *mut u8,
            &mut len,
        ) == 0
            && ty == REG_DWORD
    };
    unsafe { RegCloseKey(hkey) };
    if ok { val == 0 } else { true }
}

fn is_dark_taskbar() -> bool {
    DARK_THEME.load(Ordering::Relaxed)
}

fn copy_tip(dst: &mut [u16], text: &str) {
    let mut i = 0;
    for u in text.encode_utf16() {
        if i + 1 >= dst.len() {
            break;
        }
        dst[i] = u;
        i += 1;
    }
    dst[i] = 0;
}

fn update_backup_tray(hwnd: HWND, hicon: HICON, tip: &str, is_new: bool) {
    let mut nid: NOTIFYICONDATAW = unsafe { zeroed() };
    nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = ICON_ID_BACKUP;
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    nid.uCallbackMessage = WM_TRAY_CALLBACK;
    nid.hIcon = hicon;
    copy_tip(&mut nid.szTip, tip);
    unsafe { Shell_NotifyIconW(if is_new { NIM_ADD } else { NIM_MODIFY }, &nid) };
}

fn delete_backup_tray(hwnd: HWND) {
    let mut nid: NOTIFYICONDATAW = unsafe { zeroed() };
    nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = ICON_ID_BACKUP;
    unsafe { Shell_NotifyIconW(NIM_DELETE, &nid) };
}

fn send_balloon(hwnd: HWND, title: &str, body: &str) {
    let mut nid: NOTIFYICONDATAW = unsafe { zeroed() };
    nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = ICON_ID_BACKUP;
    nid.uFlags = NIF_INFO;
    nid.dwInfoFlags = NIIF_INFO;
    copy_tip(&mut nid.szInfoTitle, title);
    copy_tip(&mut nid.szInfo, body);
    unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid) };
}

fn is_fullscreen_or_presentation() -> bool {
    let mut state = 0i32;
    if unsafe { SHQueryUserNotificationState(&mut state) } == 0 {
        return state == 3 /* QUNS_RUNNING_D3D_FULL_SCREEN */
            || state == 4 /* QUNS_PRESENTATION_MODE */;
    }
    false
}

fn check_low_battery_alerts(hwnd: HWND) {
    let Some(threshold) = config::low_battery_warn() else {
        return;
    };
    let Some(app_lock) = APP.get() else { return };
    let silent = is_fullscreen_or_presentation();
    let mut to_alert: Vec<(String, String)> = Vec::new();
    {
        let mut app = app_lock.lock().unwrap();
        let snap = app.snapshot.lock().unwrap().clone();
        let mut check_dev = |key: &str, label: &str, pct: Option<u8>, powered: bool, extra: &str| {
            let Some(p) = pct else { return };
            if powered || p >= threshold.saturating_add(5) {
                app.low_warned.remove(key);
            } else if p <= threshold && !silent && app.low_warned.insert(key.to_string()) {
                to_alert.push((
                    format!("{label} Low Battery"),
                    format!("{p}% remaining{extra}"),
                ));
            }
        };
        if snap.keyboard.connected && !snap.keyboard.unpatched_hid {
            check_dev(
                "kb",
                "Keychron K8 Max",
                snap.keyboard.battery,
                snap.keyboard.charging.is_powered(),
                &format!(" ({})", snap.keyboard.transport.label()),
            );
        }
        if snap.mouse.connected {
            check_dev(
                "mouse",
                "Keychron G6 HE",
                snap.mouse.battery,
                snap.mouse.charging.is_powered(),
                &format!(" ({})", snap.mouse.transport.label()),
            );
        }
        for bt in &snap.bt_others {
            check_dev(&bt.key, &bt.name, bt.battery, false, " (Bluetooth)");
        }
    }
    for (title, body) in to_alert {
        send_balloon(hwnd, &title, &body);
    }
}

fn parse_semver(s: &str) -> Option<(u32, u32, u32)> {
    let clean = s.trim().trim_start_matches(['v', 'V']);
    let mut parts = clean.split('.');
    let maj = parts.next()?.parse::<u32>().ok()?;
    let min = parts.next()?.parse::<u32>().ok()?;
    let pat = parts
        .next()
        .and_then(|p| p.split('-').next())
        .and_then(|p| p.parse::<u32>().ok())
        .unwrap_or(0);
    Some((maj, min, pat))
}

fn extract_tag_name(json: &str) -> Option<String> {
    let key = "\"tag_name\"";
    let start = json.find(key)? + key.len();
    let after_colon = json[start..].trim_start().strip_prefix(':')?.trim_start();
    let after_quote = after_colon.strip_prefix('"')?;
    let end = after_quote.find('"')?;
    Some(after_quote[..end].to_string())
}

fn start_update_check(hwnd: HWND) {
    if UPDATE_CHECKING.swap(true, Ordering::SeqCst) {
        return;
    }
    let hwnd_raw = hwnd as usize;
    std::thread::spawn(move || {
        use std::process::Command;
        let out = Command::new(r"C:\Windows\System32\curl.exe")
            .args([
                "-fsSL",
                "--max-time",
                "8",
                "-H",
                "User-Agent: key_bat",
                RELEASES_API_URL,
            ])
            .output();
        let res = match out {
            Ok(o) if o.status.success() => {
                let body = String::from_utf8_lossy(&o.stdout);
                if let Some(tag) = extract_tag_name(&body) {
                    let cur = parse_semver(env!("CARGO_PKG_VERSION"));
                    let remote = parse_semver(&tag);
                    if let (Some(c), Some(r)) = (cur, remote) {
                        if r > c {
                            Ok(Some(tag))
                        } else {
                            Ok(None)
                        }
                    } else {
                        Err("Could not parse release version".to_string())
                    }
                } else {
                    Err("Release tag missing in response".to_string())
                }
            }
            Ok(_) => Err("Could not reach GitHub Releases".to_string()),
            Err(_) => Err("curl.exe unavailable".to_string()),
        };
        let slot = PENDING_UPDATE_RESULT.get_or_init(|| Mutex::new(None));
        *slot.lock().unwrap() = Some(res);
        UPDATE_CHECKING.store(false, Ordering::SeqCst);
        unsafe { PostMessageW(hwnd_raw as HWND, WM_UPDATE_CHECK_DONE, 0, 0) };
    });
}

fn open_releases_page() {
    let op = to_wide_null("open");
    let url = to_wide_null(RELEASES_LATEST_URL);
    unsafe {
        ShellExecuteW(null_mut(), op.as_ptr(), url.as_ptr(), null(), null(), 1);
    }
}

fn summary_tooltip(snap: &Snapshot) -> String {
    let m = if !snap.mouse.connected {
        "G6: Off".into()
    } else if snap.mouse.charging == model::ChargingState::Charging {
        let prof = snap.mouse.profile.map(|p| format!(" {}", p.name())).unwrap_or_default();
        format!("G6: CHG{prof}")
    } else if snap.mouse.charging == model::ChargingState::Full {
        let prof = snap.mouse.profile.map(|p| format!(" {}", p.name())).unwrap_or_default();
        format!("G6: FULL{prof}")
    } else {
        let prof = snap.mouse.profile.map(|p| format!(" {}", p.name())).unwrap_or_default();
        format!("G6: {}%{prof}", snap.mouse.battery.unwrap_or(0))
    };
    let k = if !snap.keyboard.connected {
        "K8: Off".into()
    } else if snap.keyboard.charging == model::ChargingState::Charging {
        "K8: CHG".into()
    } else if snap.keyboard.charging == model::ChargingState::Full {
        "K8: FULL".into()
    } else {
        format!("K8: {}%", snap.keyboard.battery.unwrap_or(0))
    };
    format!("KeyBat · {k} · {m}")
}

fn is_shell_flyout(hwnd: HWND) -> bool {
    let mut cls = [0u16; 128];
    let len = unsafe { GetClassNameW(hwnd, cls.as_mut_ptr(), cls.len() as i32) };
    if len <= 0 {
        return false;
    }
    let name = String::from_utf16_lossy(&cls[..len as usize]);
    matches!(
        name.as_str(),
        "Shell_TrayWnd"
            | "Shell_SecondaryTrayWnd"
            | "Windows.UI.Core.CoreWindow"
            | "XamlExplorerHostIslandWindow"
            | "TopLevelWindowForOverflowXamlIsland"
            | "ControlCenterWindow"
            | "NotifyIconOverflowWindow"
    )
}

fn taskbar_should_hide(tray_hwnd: HWND, tray_rect: &RECT) -> bool {
    if unsafe { IsWindowVisible(tray_hwnd) } == 0 {
        return true;
    }
    // Only hide for real fullscreen games / presentations — NEVER on Start Menu / QUNS_BUSY!
    let mut state = 0i32;
    if unsafe { SHQueryUserNotificationState(&mut state) } == 0 {
        if state == 3 /* QUNS_RUNNING_D3D_FULL_SCREEN */
            || state == 4
        /* QUNS_PRESENTATION_MODE */
        {
            return true;
        }
    }
    let fg = unsafe { GetForegroundWindow() };
    if !fg.is_null() && fg != tray_hwnd && !is_shell_flyout(fg) {
        let mut fg_rect: RECT = unsafe { zeroed() };
        if unsafe { GetWindowRect(fg, &mut fg_rect) } != 0
            && fg_rect.left <= tray_rect.left
            && fg_rect.right >= tray_rect.right
            && fg_rect.top <= tray_rect.top
            && fg_rect.bottom >= tray_rect.bottom
        {
            return true;
        }
    }
    false
}

/// Permanently parents the layered widget inside `Shell_TrayWnd` as a WS_CHILD
/// so clicking Start, clock, `^`, or apps on the taskbar NEVER hides it behind the taskbar.
fn ensure_parented_to_taskbar(widget_hwnd: HWND, tray_hwnd: HWND, cur_parent: usize) -> bool {
    if cur_parent == tray_hwnd as usize {
        return false;
    }
    unsafe {
        let style = GetWindowLongPtrW(widget_hwnd, GWL_STYLE);
        let new_style = (style & !(WS_POPUP as isize)) | (WS_CHILD as isize);
        SetWindowLongPtrW(widget_hwnd, GWL_STYLE, new_style);

        let ex = GetWindowLongPtrW(widget_hwnd, GWL_EXSTYLE);
        let new_ex = ex | (WS_EX_LAYERED as isize);
        SetWindowLongPtrW(widget_hwnd, GWL_EXSTYLE, new_ex);

        SetParent(widget_hwnd, tray_hwnd);
        SetWindowPos(
            widget_hwnd,
            HWND_TOP,
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOACTIVATE,
        );
    }
    true
}

fn apply_layered_pixmap(hwnd: HWND, x: i32, y: i32, pm: &tiny_skia::Pixmap) {
    let w = pm.width() as i32;
    let h = pm.height() as i32;
    let mut bmi: BITMAPINFO = unsafe { zeroed() };
    bmi.bmiHeader = BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: w,
        biHeight: -h,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB,
        ..unsafe { zeroed() }
    };

    let screen_dc = unsafe { GetDC(null_mut()) };
    let mem_dc = unsafe { CreateCompatibleDC(screen_dc) };
    let mut bits_ptr: *mut std::ffi::c_void = null_mut();
    let hbm =
        unsafe { CreateDIBSection(screen_dc, &bmi, DIB_RGB_COLORS, &mut bits_ptr, null_mut(), 0) };

    if !bits_ptr.is_null() && !hbm.is_null() {
        let src = pm.data();
        let dst = unsafe { std::slice::from_raw_parts_mut(bits_ptr as *mut u8, (w * h * 4) as usize) };
        for i in (0..dst.len()).step_by(4) {
            dst[i] = src[i + 2];
            dst[i + 1] = src[i + 1];
            dst[i + 2] = src[i];
            dst[i + 3] = src[i + 3];
        }
        let old_bm = unsafe { SelectObject(mem_dc, hbm) };
        let pt_dst = POINT { x, y };
        let sz = SIZE { cx: w, cy: h };
        let pt_src = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        unsafe {
            UpdateLayeredWindow(
                hwnd,
                screen_dc,
                &pt_dst,
                &sz,
                mem_dc,
                &pt_src,
                0,
                &blend,
                ULW_ALPHA,
            );
            SelectObject(mem_dc, old_bm);
        }
    }

    unsafe {
        if !hbm.is_null() {
            DeleteObject(hbm);
        }
        DeleteDC(mem_dc);
        ReleaseDC(null_mut(), screen_dc);
    }
}

fn find_dock_client_pos(tray_hwnd: HWND, tray_rect: &RECT, widget_w: i32, taskbar_h: i32) -> (i32, i32) {
    let notify_cls = to_wide_null("TrayNotifyWnd");
    let notify_hwnd = unsafe { FindWindowExW(tray_hwnd, null_mut(), notify_cls.as_ptr(), null()) };
    let right_anchor = if !notify_hwnd.is_null() {
        let mut nr: RECT = unsafe { zeroed() };
        if unsafe { GetWindowRect(notify_hwnd, &mut nr) } != 0 {
            nr.left
        } else {
            tray_rect.right - 180
        }
    } else {
        tray_rect.right - 180
    };

    let mut pt = POINT {
        x: right_anchor - widget_w - 6,
        y: tray_rect.top + ((tray_rect.bottom - tray_rect.top) - taskbar_h) / 2,
    };
    unsafe { ScreenToClient(tray_hwnd, &mut pt) };
    (pt.x, pt.y)
}

fn refresh_widget(redraw: bool) {
    let Some(app_lock) = APP.get() else { return };

    let (widget_hwnd, cur_parent, bar_enabled, bar_visible, last_w, last_h, last_x, last_y, snap) = {
        let app = app_lock.lock().unwrap();
        let snap = app.snapshot.lock().unwrap().clone();
        (
            app.widget_hwnd as HWND,
            app.tray_parent,
            app.bar_enabled,
            app.bar_visible,
            app.last_w,
            app.last_h,
            app.last_x,
            app.last_y,
            snap,
        )
    };
    if widget_hwnd.is_null() {
        return;
    }

    let hide_now = |was_visible: bool| {
        if was_visible {
            unsafe { ShowWindow(widget_hwnd, SW_HIDE) };
            let mut app = app_lock.lock().unwrap();
            app.bar_visible = false;
        }
    };

    if !bar_enabled || (!snap.keyboard.connected && !snap.mouse.connected && snap.bt_others.is_empty()) {
        hide_now(bar_visible);
        return;
    }

    let tray_cls = to_wide_null("Shell_TrayWnd");
    let tray_hwnd = unsafe { FindWindowW(tray_cls.as_ptr(), null()) };
    if tray_hwnd.is_null() {
        hide_now(bar_visible);
        return;
    }
    let mut tray_rect: RECT = unsafe { zeroed() };
    if unsafe { GetWindowRect(tray_hwnd, &mut tray_rect) } == 0 {
        return;
    }
    let taskbar_h = (tray_rect.bottom - tray_rect.top).max(36);

    if taskbar_should_hide(tray_hwnd, &tray_rect) {
        hide_now(bar_visible);
        return;
    }

    let reparented = ensure_parented_to_taskbar(widget_hwnd, tray_hwnd, cur_parent);
    if reparented {
        let mut app = app_lock.lock().unwrap();
        app.tray_parent = tray_hwnd as usize;
    }

    if redraw || reparented || last_h != taskbar_h || last_w == 0 {
        let dark = is_dark_taskbar();
        let rendered = render_taskbar_strip(&snap, taskbar_h as u32, dark);
        let w = rendered.pixmap.width() as i32;
        let h = rendered.pixmap.height() as i32;
        let (x, y) = find_dock_client_pos(tray_hwnd, &tray_rect, w, h);
        {
            let mut app = app_lock.lock().unwrap();
            app.slots = rendered.slots;
            app.last_w = w;
            app.last_h = h;
            app.last_x = x;
            app.last_y = y;
            app.bar_visible = true;
        }
        apply_layered_pixmap(widget_hwnd, x, y, &rendered.pixmap);
        unsafe {
            SetWindowPos(
                widget_hwnd,
                HWND_TOP,
                x,
                y,
                w,
                h,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
    } else {
        let (x, y) = find_dock_client_pos(tray_hwnd, &tray_rect, last_w, last_h);
        if x != last_x || y != last_y || !bar_visible {
            {
                let mut app = app_lock.lock().unwrap();
                app.last_x = x;
                app.last_y = y;
                app.bar_visible = true;
            }
            unsafe {
                SetWindowPos(
                    widget_hwnd,
                    HWND_TOP,
                    x,
                    y,
                    last_w,
                    last_h,
                    SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
            }
        }
    }
}

fn sync_backup_icon(hwnd: HWND, force_add: bool) {
    let Some(app_lock) = APP.get() else { return };
    let (snap, old_icon, last_tip) = {
        let app = app_lock.lock().unwrap();
        let snap = app.snapshot.lock().unwrap().clone();
        (snap, app.backup_icon, app.last_backup_tip.clone())
    };
    let tip = summary_tooltip(&snap);
    if !force_add && old_icon != 0 && tip == last_tip {
        return;
    }

    // Use crisp embedded app icon resource (no redundant pixelated mouse bitmap or per-poll alloc!).
    let hicon = if old_icon != 0 {
        old_icon as HICON
    } else {
        let hinst = unsafe { GetModuleHandleW(null()) };
        unsafe { LoadIconW(hinst, 1usize as *const u16) }
    };
    let is_new = force_add || old_icon == 0;
    update_backup_tray(hwnd, hicon, &tip, is_new);

    let mut app = app_lock.lock().unwrap();
    app.backup_icon = hicon as usize;
    app.last_backup_tip = tip;
}

fn format_menu_mouse(snap: &Snapshot) -> String {
    if !snap.mouse.connected {
        return "G6 HE — Offline".to_string();
    }
    let prof = snap
        .mouse
        .profile
        .map(|p| format!(" · {}", p.name()))
        .unwrap_or_default();
    let status = match snap.mouse.charging {
        model::ChargingState::Charging => "Charging".to_string(),
        model::ChargingState::Full => "Full".to_string(),
        model::ChargingState::NotCharging => snap
            .mouse
            .battery
            .map(|p| format!("{p}%"))
            .unwrap_or_else(|| "--".into()),
    };
    format!("G6 HE ({}) — {status}{prof}", snap.mouse.transport.label())
}

fn format_menu_kb(snap: &Snapshot) -> String {
    if !snap.keyboard.connected {
        return "K8 Max — Offline".to_string();
    }
    let mv = snap
        .keyboard
        .voltage_mv
        .map(|v| format!(" · {v} mV"))
        .unwrap_or_default();
    let status = match snap.keyboard.charging {
        model::ChargingState::Charging => "Charging".to_string(),
        model::ChargingState::Full => "Full".to_string(),
        model::ChargingState::NotCharging => snap
            .keyboard
            .battery
            .map(|p| format!("{p}%"))
            .unwrap_or_else(|| "--".into()),
    };
    format!("K8 Max ({}) — {status}{mv}", snap.keyboard.transport.label())
}

fn refresh_open_menu_text() {
    let menu = OPEN_MENU.load(Ordering::SeqCst) as HMENU;
    if menu.is_null() {
        return;
    }
    let Some(app_lock) = APP.get() else { return };
    let snap = {
        let app = app_lock.lock().unwrap();
        let s = app.snapshot.lock().unwrap().clone();
        s
    };
    let m_w = to_wide_null(&format_menu_mouse(&snap));
    let k_w = to_wide_null(&format_menu_kb(&snap));
    unsafe {
        ModifyMenuW(
            menu,
            CMD_INFO_MOUSE as u32,
            MF_BYCOMMAND | MF_STRING | MF_GRAYED,
            CMD_INFO_MOUSE,
            m_w.as_ptr(),
        );
        ModifyMenuW(
            menu,
            CMD_INFO_KB as u32,
            MF_BYCOMMAND | MF_STRING | MF_GRAYED,
            CMD_INFO_KB,
            k_w.as_ptr(),
        );
    }
}

fn set_tooltip_text(tooltip_hwnd: HWND, owner_hwnd: HWND, text: &str) {
    if tooltip_hwnd.is_null() {
        return;
    }
    let mut w = to_wide_null(text);
    let ti = ToolInfoW {
        cb_size: size_of::<ToolInfoW>() as u32,
        u_flags: TTF_IDISHWND | TTF_SUBCLASS,
        hwnd: owner_hwnd,
        u_id: owner_hwnd as usize,
        rect: RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        },
        hinst: 0,
        lpsz_text: w.as_mut_ptr(),
        lparam: 0,
        lp_reserved: null_mut(),
    };
    unsafe {
        SendMessageW(
            tooltip_hwnd,
            TTM_UPDATETIPTEXTW,
            0,
            &ti as *const ToolInfoW as LPARAM,
        );
    }
}

fn find_launcher_shortcut_in(dir: &Path, depth: u8) -> Option<std::path::PathBuf> {
    if depth == 0 {
        return None;
    }
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_dir() {
            if let Some(found) = find_launcher_shortcut_in(&path, depth - 1) {
                return Some(found);
            }
        } else if ft.is_file() {
            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                let lower = name.to_ascii_lowercase();
                if lower.ends_with(".lnk") && lower.contains("keychron") && lower.contains("launcher") {
                    return Some(path);
                }
            }
        }
    }
    None
}

fn find_launcher_shortcut() -> Option<std::path::PathBuf> {
    for env_key in ["APPDATA", "ProgramData"] {
        if let Some(base) = env::var_os(env_key) {
            let start_menu = std::path::PathBuf::from(base)
                .join("Microsoft")
                .join("Windows")
                .join("Start Menu")
                .join("Programs");
            if let Some(found) = find_launcher_shortcut_in(&start_menu, 3) {
                return Some(found);
            }
        }
    }
    None
}

fn open_launcher() {
    let op = to_wide_null("open");
    let target = config::launcher_override()
        .map(str::to_string)
        .or_else(|| find_launcher_shortcut().map(|p| p.to_string_lossy().into_owned()))
        .unwrap_or_else(|| LAUNCHER_FALLBACK_URL.to_string());
    let w = to_wide_null(&target);
    unsafe {
        ShellExecuteW(null_mut(), op.as_ptr(), w.as_ptr(), null(), null(), 1);
    }
}

fn open_history_csv() {
    if let Some(p) = history_csv_path() {
        if p.exists() {
            let op = to_wide_null("open");
            let file_w = to_wide_null(&p.to_string_lossy());
            unsafe {
                ShellExecuteW(null_mut(), op.as_ptr(), file_w.as_ptr(), null(), null(), 1);
            }
        }
    }
}

fn hover_to_code(h: Option<HistoryAction>) -> u32 {
    match h {
        None => 0,
        Some(HistoryAction::Range24h) => 1,
        Some(HistoryAction::Range7d) => 2,
        Some(HistoryAction::Range30d) => 3,
        Some(HistoryAction::OpenCsv) => 4,
        Some(HistoryAction::ClearHistory) => 5,
        Some(HistoryAction::UndoClear) => 6,
    }
}

fn code_to_hover(code: u32) -> Option<HistoryAction> {
    match code {
        1 => Some(HistoryAction::Range24h),
        2 => Some(HistoryAction::Range7d),
        3 => Some(HistoryAction::Range30d),
        4 => Some(HistoryAction::OpenCsv),
        5 => Some(HistoryAction::ClearHistory),
        6 => Some(HistoryAction::UndoClear),
        _ => None,
    }
}

fn hit_history_btn(hwnd: HWND, lparam: LPARAM) -> Option<HistoryAction> {
    let mut rc: RECT = unsafe { zeroed() };
    unsafe { GetClientRect(hwnd, &mut rc) };
    let w = (rc.right - rc.left).max(360) as u32;
    let h = (rc.bottom - rc.top).max(260) as u32;
    let x = (lparam & 0xFFFF) as i16 as f32;
    let y = ((lparam >> 16) & 0xFFFF) as i16 as f32;
    history_buttons(w, h)
        .into_iter()
        .find(|b| x >= b.x && x <= b.x + b.w && y >= b.y && y <= b.y + b.h)
        .map(|b| b.action)
}

unsafe extern "system" fn history_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_SIZE => {
            InvalidateRect(hwnd, null(), 0);
            0
        }
        WM_KEYDOWN => {
            if wparam == VK_ESCAPE {
                DestroyWindow(hwnd);
            }
            0
        }
        WM_MOUSEMOVE => {
            let mut rc: RECT = zeroed();
            GetClientRect(hwnd, &mut rc);
            let w = (rc.right - rc.left).max(360) as u32;
            let h = (rc.bottom - rc.top).max(260) as u32;
            let mx = (lparam & 0xFFFF) as i16 as f32;
            let my = ((lparam >> 16) & 0xFFFF) as i16 as f32;

            let hit = hit_history_btn(hwnd, lparam);
            let btn_code = hover_to_code(hit);
            let btn_changed = HISTORY_HOVER.swap(btn_code, Ordering::Relaxed) != btn_code;

            let range = HISTORY_RANGE_SECS.load(Ordering::Relaxed);
            let sample_hit = if hit.is_some() {
                None
            } else {
                let (entries, _full_map, now) = history_cache_get(range);
                history::hit_history_sample(w, h, range, &entries, now, mx, my)
            };
            let sample_code = encode_sample(sample_hit);
            let sample_changed =
                HISTORY_HOVER_SAMPLE.swap(sample_code, Ordering::Relaxed) != sample_code;

            if btn_changed || sample_changed {
                InvalidateRect(hwnd, null(), 0);
            }
            0
        }
        WM_LBUTTONUP => {
            if let Some(action) = hit_history_btn(hwnd, lparam) {
                match action {
                    HistoryAction::Range24h => {
                        HISTORY_RANGE_SECS.store(86_400, Ordering::Relaxed);
                        history_cache_clear();
                        InvalidateRect(hwnd, null(), 0);
                    }
                    HistoryAction::Range7d => {
                        HISTORY_RANGE_SECS.store(7 * 86_400, Ordering::Relaxed);
                        history_cache_clear();
                        InvalidateRect(hwnd, null(), 0);
                    }
                    HistoryAction::Range30d => {
                        HISTORY_RANGE_SECS.store(30 * 86_400, Ordering::Relaxed);
                        history_cache_clear();
                        InvalidateRect(hwnd, null(), 0);
                    }
                    HistoryAction::OpenCsv => open_history_csv(),
                    HistoryAction::ClearHistory => {
                        clear_history();
                        history_cache_clear();
                        InvalidateRect(hwnd, null(), 0);
                    }
                    HistoryAction::UndoClear => {
                        restore_history_backup();
                        history_cache_clear();
                        InvalidateRect(hwnd, null(), 0);
                    }
                }
            }
            0
        }
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc: RECT = zeroed();
            GetClientRect(hwnd, &mut rc);
            let w = (rc.right - rc.left).max(360) as u32;
            let h = (rc.bottom - rc.top).max(260) as u32;
            let hover = code_to_hover(HISTORY_HOVER.load(Ordering::Relaxed));
            let hover_sample = decode_sample(HISTORY_HOVER_SAMPLE.load(Ordering::Relaxed));
            let range = HISTORY_RANGE_SECS.load(Ordering::Relaxed);
            let (entries, full_map, now) = history_cache_get(range);
            let pm = render_history_window(
                w,
                h,
                range,
                is_dark_taskbar(),
                hover,
                hover_sample,
                entries,
                &full_map,
                now,
            );

            let src = pm.data();
            let mut bgra = vec![0u8; src.len()];
            for i in (0..src.len()).step_by(4) {
                bgra[i] = src[i + 2];
                bgra[i + 1] = src[i + 1];
                bgra[i + 2] = src[i];
                bgra[i + 3] = 255;
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w as i32,
                    biHeight: -(h as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    ..zeroed()
                },
                ..zeroed()
            };
            SetDIBitsToDevice(
                hdc,
                0,
                0,
                w,
                h,
                0,
                0,
                0,
                h,
                bgra.as_ptr() as *const _,
                &bmi,
                DIB_RGB_COLORS,
            );
            EndPaint(hwnd, &ps);
            0
        }
        WM_DESTROY => {
            HISTORY_HWND.store(0, Ordering::SeqCst);
            HISTORY_HOVER.store(0, Ordering::Relaxed);
            history_cache_clear();
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn show_history_window() {
    refresh_backup_state();
    let existing = HISTORY_HWND.load(Ordering::SeqCst) as HWND;
    if !existing.is_null() {
        unsafe {
            ShowWindow(existing, SW_SHOW);
            SetForegroundWindow(existing);
            InvalidateRect(existing, null(), 0);
        }
        return;
    }

    let hinst = unsafe { GetModuleHandleW(null()) };
    let cls_w = to_wide_null("KeyBatHistoryWnd");
    let app_icon = unsafe { LoadIconW(hinst, 1usize as *const u16) };
    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(history_wnd_proc),
        hInstance: hinst,
        hIcon: app_icon,
        hIconSm: app_icon,
        lpszClassName: cls_w.as_ptr(),
        ..unsafe { zeroed() }
    };
    unsafe { RegisterClassExW(&wc) };

    let title_w = to_wide_null("KeyBat — Battery History");
    let w = 740;
    let h = 480;
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            cls_w.as_ptr(),
            title_w.as_ptr(),
            (WS_OVERLAPPEDWINDOW & !0x0004_0000) | WS_CAPTION | WS_SYSMENU | WS_VISIBLE,
            220,
            150,
            w,
            h,
            null_mut(),
            null_mut(),
            hinst,
            null(),
        )
    };
    if hwnd.is_null() {
        return;
    }
    HISTORY_HWND.store(hwnd as usize, Ordering::SeqCst);
    unsafe {
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
    }
}

fn show_context_menu(hwnd: HWND) {
    let Some(app_lock) = APP.get() else { return };
    let (snap, bar_enabled, latest_update) = {
        let app = app_lock.lock().unwrap();
        let snap = app.snapshot.lock().unwrap().clone();
        (snap, app.bar_enabled, app.latest_update.clone())
    };

    let hmenu = unsafe { CreatePopupMenu() };
    if hmenu.is_null() {
        return;
    }

    let append_info = |id: usize, text: String| {
        let w = to_wide_null(&text);
        unsafe { AppendMenuW(hmenu, MF_STRING | MF_GRAYED, id, w.as_ptr()) };
    };

    append_info(CMD_INFO_MOUSE, format_menu_mouse(&snap));
    append_info(CMD_INFO_KB, format_menu_kb(&snap));

    for bt in &snap.bt_others {
        let pct = bt
            .battery
            .map(|p| format!("{p}%"))
            .unwrap_or_else(|| "Connected".into());
        append_info(0, format!("{} — {pct}", bt.name));
    }

    unsafe { AppendMenuW(hmenu, MF_SEPARATOR, 0, null()) };

    let refresh_w = to_wide_null("Refresh Now");
    unsafe { AppendMenuW(hmenu, MF_STRING, CMD_REFRESH, refresh_w.as_ptr()) };

    let hist_w = to_wide_null("Battery History...");
    unsafe { AppendMenuW(hmenu, MF_STRING, CMD_HISTORY, hist_w.as_ptr()) };

    let launcher_w = to_wide_null("Open Keychron Launcher");
    unsafe { AppendMenuW(hmenu, MF_STRING, CMD_LAUNCHER, launcher_w.as_ptr()) };

    let upd_label = match latest_update {
        Some(ref tag) => format!("Update Available: {tag}"),
        None => "Check for Updates".to_string(),
    };
    let upd_w = to_wide_null(&upd_label);
    unsafe { AppendMenuW(hmenu, MF_STRING, CMD_CHECK_UPDATE, upd_w.as_ptr()) };

    let bar_flag = if bar_enabled {
        MF_STRING | MF_CHECKED
    } else {
        MF_STRING | MF_UNCHECKED
    };
    let bar_w = to_wide_null("Show Taskbar Widget");
    unsafe { AppendMenuW(hmenu, bar_flag, CMD_TOGGLE_BAR, bar_w.as_ptr()) };

    let auto_flag = if startup::is_autostart_enabled() {
        MF_STRING | MF_CHECKED
    } else {
        MF_STRING | MF_UNCHECKED
    };
    let auto_w = to_wide_null("Start with Windows");
    unsafe { AppendMenuW(hmenu, auto_flag, CMD_AUTOSTART, auto_w.as_ptr()) };

    unsafe { AppendMenuW(hmenu, MF_SEPARATOR, 0, null()) };
    let exit_w = to_wide_null("Exit");
    unsafe { AppendMenuW(hmenu, MF_STRING, CMD_EXIT, exit_w.as_ptr()) };

    OPEN_MENU.store(hmenu as usize, Ordering::SeqCst);
    let mut pt: POINT = unsafe { zeroed() };
    unsafe {
        GetCursorPos(&mut pt);
        // Always anchor the bottom of the popup strictly ABOVE the taskbar so Exit is never clipped!
        let tray_cls = to_wide_null("Shell_TrayWnd");
        let tray_hwnd = FindWindowW(tray_cls.as_ptr(), null());
        let anchor_y = if !tray_hwnd.is_null() {
            let mut tr: RECT = zeroed();
            if GetWindowRect(tray_hwnd, &mut tr) != 0 && pt.y >= tr.top {
                tr.top - 4
            } else {
                pt.y
            }
        } else {
            pt.y
        };
        SetForegroundWindow(hwnd);
        TrackPopupMenu(
            hmenu,
            TPM_LEFTALIGN | TPM_BOTTOMALIGN,
            pt.x,
            anchor_y,
            0,
            hwnd,
            null(),
        );
        OPEN_MENU.store(0, Ordering::SeqCst);
        PostMessageW(hwnd, 0, 0, 0);
        DestroyMenu(hmenu);
    }
}

fn cleanup_tray(hwnd: HWND) {
    let Some(app_lock) = APP.get() else { return };
    let prev = {
        let mut app = app_lock.lock().unwrap();
        let p = app.backup_icon;
        app.backup_icon = 0;
        p
    };
    delete_backup_tray(hwnd);
    if prev != 0 {
        unsafe { DestroyIcon(prev as HICON) };
    }
}

unsafe extern "system" fn widget_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_MOUSEMOVE => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            if let Some(app_lock) = APP.get() {
                let (tt, w_hwnd, maybe_tip) = {
                    let mut app = app_lock.lock().unwrap();
                    let hit = app.slots.iter().position(|s| x >= s.x0 && x < s.x1);
                    if hit != app.hovered_slot {
                        app.hovered_slot = hit;
                        let tip = hit.map(|i| app.slots[i].tooltip.clone());
                        (app.tooltip_hwnd as HWND, app.widget_hwnd as HWND, tip)
                    } else {
                        (null_mut(), null_mut(), None)
                    }
                };
                if let Some(tip) = maybe_tip {
                    set_tooltip_text(tt, w_hwnd, &tip);
                }
            }
            0
        }
        WM_RBUTTONUP | WM_LBUTTONUP | WM_CONTEXTMENU => {
            if let Some(app_lock) = APP.get() {
                let msg_hwnd = app_lock.lock().unwrap().msg_hwnd as HWND;
                show_context_menu(msg_hwnd);
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let tc = TASKBAR_CREATED_MSG.load(Ordering::Relaxed);
    if tc != 0 && msg == tc {
        if let Some(app_lock) = APP.get() {
            app_lock.lock().unwrap().tray_parent = 0;
        }
        sync_backup_icon(hwnd, true);
        refresh_widget(true);
        return 0;
    }

    match msg {
        WM_DATA_UPDATED => {
            sync_backup_icon(hwnd, false);
            check_low_battery_alerts(hwnd);
            refresh_widget(true);
            refresh_open_menu_text();
            let hh = HISTORY_HWND.load(Ordering::SeqCst) as HWND;
            if !hh.is_null() {
                history_cache_clear();
                InvalidateRect(hh, null(), 0);
            }
            0
        }
        WM_UPDATE_CHECK_DONE => {
            let outcome = PENDING_UPDATE_RESULT
                .get()
                .and_then(|m| m.lock().unwrap().take());
            match outcome {
                Some(Ok(Some(tag))) => {
                    if let Some(app_lock) = APP.get() {
                        app_lock.lock().unwrap().latest_update = Some(tag.clone());
                    }
                    send_balloon(
                        hwnd,
                        &format!("KeyBat Update Available: {tag}"),
                        "Open the tray menu and click Update Available to download.",
                    );
                }
                Some(Ok(None)) => {
                    send_balloon(
                        hwnd,
                        "KeyBat is Up to Date",
                        &format!("Running latest release v{}.", env!("CARGO_PKG_VERSION")),
                    );
                }
                Some(Err(err)) => {
                    send_balloon(hwnd, "Update Check Failed", &err);
                }
                None => {}
            }
            0
        }
        WM_TIMER => {
            if wparam == TIMER_POLL_ID {
                if let Some(app_lock) = APP.get() {
                    app_lock.lock().unwrap().worker.trigger_poll(false);
                }
            } else if wparam == TIMER_DEBOUNCE_ID {
                KillTimer(hwnd, TIMER_DEBOUNCE_ID);
                if let Some(app_lock) = APP.get() {
                    app_lock.lock().unwrap().worker.trigger_poll(true);
                }
                // Classic BT HFP publishes battery/connection ~1s after initial arrival.
                SetTimer(hwnd, TIMER_FOLLOWUP_ID, FOLLOWUP_MS, None);
            } else if wparam == TIMER_FOLLOWUP_ID {
                KillTimer(hwnd, TIMER_FOLLOWUP_ID);
                if let Some(app_lock) = APP.get() {
                    app_lock.lock().unwrap().worker.trigger_poll(true);
                }
            } else if wparam == TIMER_LAYOUT_ID {
                refresh_widget(false);
            }
            0
        }
        WM_DEVICECHANGE | WM_POWERBROADCAST => {
            SetTimer(hwnd, TIMER_DEBOUNCE_ID, DEBOUNCE_MS, None);
            0
        }
        WM_DISPLAYCHANGE | WM_SETTINGCHANGE => {
            DARK_THEME.store(read_dark_taskbar_reg(), Ordering::Relaxed);
            refresh_widget(true);
            0
        }
        WM_TRAY_CALLBACK => {
            let ev = lparam as u32;
            if ev == WM_RBUTTONUP || ev == WM_LBUTTONUP || ev == WM_CONTEXTMENU {
                show_context_menu(hwnd);
            }
            0
        }
        WM_COMMAND => {
            match wparam & 0xFFFF {
                CMD_REFRESH => {
                    if let Some(app_lock) = APP.get() {
                        app_lock.lock().unwrap().worker.trigger_poll(true);
                    }
                    refresh_widget(true);
                }
                CMD_HISTORY => show_history_window(),
                CMD_LAUNCHER => open_launcher(),
                CMD_CHECK_UPDATE => {
                    let has_update = APP
                        .get()
                        .and_then(|l| l.lock().unwrap().latest_update.clone());
                    if has_update.is_some() {
                        open_releases_page();
                    } else {
                        start_update_check(hwnd);
                    }
                }
                CMD_TOGGLE_BAR => {
                    if let Some(app_lock) = APP.get() {
                        let mut app = app_lock.lock().unwrap();
                        app.bar_enabled = !app.bar_enabled;
                    }
                    refresh_widget(true);
                }
                CMD_AUTOSTART => {
                    let next = !startup::is_autostart_enabled();
                    let _ = startup::set_autostart(next);
                }
                CMD_EXIT => {
                    cleanup_tray(hwnd);
                    PostQuitMessage(0);
                }
                _ => {}
            }
            0
        }
        WM_DESTROY => {
            cleanup_tray(hwnd);
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn dump_live_snapshot(out_path: &str) {
    let snap = Arc::new(Mutex::new(Snapshot::default()));
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let done_c = Arc::clone(&done);
    let _worker = Worker::start(Arc::clone(&snap), move || {
        done_c.store(true, Ordering::SeqCst);
    });
    for _ in 0..50 {
        if done.load(Ordering::SeqCst) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let s = snap.lock().unwrap().clone();
    let _ = std::fs::write(out_path, format!("{s:#?}"));
}

fn run_bench(out_path: &str) {
    use std::time::Instant;
    let t0 = Instant::now();
    let hid = hid::enumerate_hid_by_vid(0x3434);
    let t_hid = t0.elapsed();

    let t1 = Instant::now();
    let bt = bluetooth::scan_connected_bt_devices();
    let t_bt = t1.elapsed();

    let t2 = Instant::now();
    let snap = Snapshot {
        keyboard: model::KeyboardState { connected: true, transport: model::Transport::Wireless24g, battery: Some(91), voltage_mv: Some(4034), charging: model::ChargingState::NotCharging, unpatched_hid: false },
        mouse: model::MouseState { connected: true, transport: model::Transport::Wireless24g, battery: Some(93), charging: model::ChargingState::NotCharging, profile: Some(model::MouseProfile::Ddm) },
        bt_others: vec![],
    };
    let _ = render_taskbar_strip(&snap, 60, true);
    let t_render_cold = t2.elapsed();

    let t3 = Instant::now();
    for _ in 0..50 {
        let _ = render_taskbar_strip(&snap, 60, true);
    }
    let t_render_warm = t3.elapsed() / 50;

    let csv_info = match history_csv_path() {
        Some(p) => match std::fs::metadata(&p) {
            Ok(m) => {
                let lines = std::fs::read_to_string(&p).map(|s| s.lines().count()).unwrap_or(0);
                format!("{} B ({lines} lines)", m.len())
            }
            Err(_) => "missing".into(),
        },
        None => "no path".into(),
    };

    let report = format!(
        "hid_enum_us={}\nhid_count={}\nbt_scan_us={}\nbt_connected={}\nrender_cold_us={}\nrender_warm_avg_us={}\nhistory_csv={}\n",
        t_hid.as_micros(),
        hid.len(),
        t_bt.as_micros(),
        bt.len(),
        t_render_cold.as_micros(),
        t_render_warm.as_micros(),
        csv_info,
    );
    let _ = std::fs::write(out_path, report);
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--bench") {
        if let Some(p) = args.get(1) {
            run_bench(p);
        }
        return;
    }
    if args.first().map(String::as_str) == Some("--dump") {
        if let Some(p) = args.get(1) {
            dump_live_snapshot(p);
        }
        return;
    }
    if args.first().map(String::as_str) == Some("--preview-all") {
        if let Some(p) = args.get(1) {
            let demo = Snapshot {
                keyboard: model::KeyboardState {
                    connected: true,
                    transport: model::Transport::Wireless24g,
                    battery: Some(94),
                    voltage_mv: Some(4057),
                    charging: model::ChargingState::NotCharging,
                    unpatched_hid: false,
                },
                mouse: model::MouseState {
                    connected: true,
                    transport: model::Transport::Wireless24g,
                    battery: Some(93),
                    charging: model::ChargingState::NotCharging,
                    profile: Some(model::MouseProfile::Melee),
                },
                bt_others: vec![
                    model::BtDeviceState {
                        key: "buds".into(),
                        name: "OnePlus Buds Pro 3".into(),
                        battery: Some(100),
                        glyph: model::DeviceGlyph::Earbuds,
                    },
                    model::BtDeviceState {
                        key: "hp".into(),
                        name: "Sony WH-CH520".into(),
                        battery: Some(80),
                        glyph: model::DeviceGlyph::Headphones,
                    },
                ],
            };
            let demo_chg = Snapshot {
                keyboard: model::KeyboardState {
                    connected: true,
                    transport: model::Transport::Usb,
                    battery: Some(100),
                    voltage_mv: Some(4130),
                    charging: model::ChargingState::Charging,
                    unpatched_hid: false,
                },
                mouse: model::MouseState {
                    connected: true,
                    transport: model::Transport::Usb,
                    battery: Some(93),
                    charging: model::ChargingState::Full,
                    profile: Some(model::MouseProfile::Ddm),
                },
                bt_others: vec![],
            };
            let r1 = render_taskbar_strip(&demo, 60, true);
            let r2 = render_taskbar_strip(&demo_chg, 60, true);
            let mut sheet = tiny_skia::Pixmap::new(r1.pixmap.width() + 24, 148).unwrap();
            sheet.fill(tiny_skia::Color::from_rgba8(0x1C, 0x1F, 0x26, 255));
            sheet.draw_pixmap(12, 8, r1.pixmap.as_ref(), &tiny_skia::PixmapPaint::default(), tiny_skia::Transform::identity(), None);
            sheet.draw_pixmap(12, 76, r2.pixmap.as_ref(), &tiny_skia::PixmapPaint::default(), tiny_skia::Transform::identity(), None);
            let _ = sheet.save_png(p);
        }
        return;
    }
    if args.first().map(String::as_str) == Some("--gen-ico") {
        if let Some(p) = args.get(1) {
            render::save_app_ico(p);
        }
        return;
    }
    if args.first().map(String::as_str) == Some("--gen-ico-png") {
        if let Some(p) = args.get(1) {
            let _ = render::render_app_icon(256).save_png(p);
        }
        return;
    }
    if args.first().map(String::as_str) == Some("--preview-history")
        || args.first().map(String::as_str) == Some("--preview-history-light")
    {
        let dark = args.first().map(String::as_str) == Some("--preview-history");
        if let Some(p) = args.get(1) {
            let now = 1_798_554_000u64;
            let entries = vec![
                // Earlier session before a ~14h shutdown gap
                history::HistoryEntry { ts: now - 76_000, device: "K8 Max".into(), transport: "2.4 GHz".into(), pct: 100, charging: 2, mv: Some(4150), profile: "".into() },
                history::HistoryEntry { ts: now - 72_400, device: "K8 Max".into(), transport: "2.4 GHz".into(), pct: 97, charging: 0, mv: Some(4080), profile: "".into() },
                history::HistoryEntry { ts: now - 68_800, device: "K8 Max".into(), transport: "Bluetooth".into(), pct: 96, charging: 0, mv: None, profile: "".into() },
                history::HistoryEntry { ts: now - 65_200, device: "K8 Max".into(), transport: "Bluetooth".into(), pct: 95, charging: 0, mv: None, profile: "".into() },
                // Active session after shutdown gap
                history::HistoryEntry { ts: now - 10_800, device: "K8 Max".into(), transport: "USB".into(), pct: 95, charging: 1, mv: Some(4130), profile: "".into() },
                history::HistoryEntry { ts: now - 7_200, device: "K8 Max".into(), transport: "2.4 GHz".into(), pct: 99, charging: 0, mv: Some(4100), profile: "".into() },
                history::HistoryEntry { ts: now - 3_600, device: "K8 Max".into(), transport: "2.4 GHz".into(), pct: 97, charging: 0, mv: Some(4075), profile: "".into() },
                history::HistoryEntry { ts: now, device: "K8 Max".into(), transport: "2.4 GHz".into(), pct: 95, charging: 0, mv: Some(4057), profile: "".into() },
                // G6 HE with multi-profile segments + gap
                history::HistoryEntry { ts: now - 76_000, device: "G6 HE".into(), transport: "2.4 GHz".into(), pct: 100, charging: 2, mv: None, profile: config::profile_name(0) },
                history::HistoryEntry { ts: now - 72_400, device: "G6 HE".into(), transport: "2.4 GHz".into(), pct: 96, charging: 0, mv: None, profile: config::profile_name(2) },
                history::HistoryEntry { ts: now - 68_800, device: "G6 HE".into(), transport: "2.4 GHz".into(), pct: 90, charging: 0, mv: None, profile: config::profile_name(1) },
                history::HistoryEntry { ts: now - 65_200, device: "G6 HE".into(), transport: "2.4 GHz".into(), pct: 86, charging: 0, mv: None, profile: config::profile_name(3) },
                history::HistoryEntry { ts: now - 10_800, device: "G6 HE".into(), transport: "Bluetooth".into(), pct: 86, charging: 0, mv: None, profile: config::profile_name(0) },
                history::HistoryEntry { ts: now - 7_200, device: "G6 HE".into(), transport: "Bluetooth".into(), pct: 84, charging: 0, mv: None, profile: config::profile_name(0) },
                history::HistoryEntry { ts: now - 3_600, device: "G6 HE".into(), transport: "2.4 GHz".into(), pct: 82, charging: 0, mv: None, profile: config::profile_name(1) },
                history::HistoryEntry { ts: now, device: "G6 HE".into(), transport: "2.4 GHz".into(), pct: 79, charging: 0, mv: None, profile: config::profile_name(0) },
                // BT headphones active session
                history::HistoryEntry { ts: now - 10_800, device: "Sony WH-CH520".into(), transport: "Bluetooth".into(), pct: 85, charging: 0, mv: None, profile: "".into() },
                history::HistoryEntry { ts: now - 7_200, device: "Sony WH-CH520".into(), transport: "Bluetooth".into(), pct: 83, charging: 0, mv: None, profile: "".into() },
                history::HistoryEntry { ts: now - 3_600, device: "Sony WH-CH520".into(), transport: "Bluetooth".into(), pct: 82, charging: 0, mv: None, profile: "".into() },
                history::HistoryEntry { ts: now, device: "Sony WH-CH520".into(), transport: "Bluetooth".into(), pct: 80, charging: 0, mv: None, profile: "".into() },
            ];
            let mut full_map = HashMap::new();
            full_map.insert("K8 Max".to_string(), now - 76_000);
            full_map.insert("G6 HE".to_string(), now - 76_000);
            let pm = history::render_history_with_hover(740, 480, 86_400, dark, Some(HistoryAction::OpenCsv), Some((1, 6)), entries, &full_map, now);
            let _ = pm.save_png(p);
        }
        return;
    }

    let _ = history::refresh_backup_state();

    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };

    let mutex_name = to_wide_null("Local\\KeyBatMonitorSingleton");
    let mutex = unsafe { CreateMutexW(null(), 0, mutex_name.as_ptr()) };
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        if !mutex.is_null() {
            unsafe { CloseHandle(mutex) };
        }
        return;
    }

    let tc_name = to_wide_null("TaskbarCreated");
    let tc_msg = unsafe { RegisterWindowMessageW(tc_name.as_ptr()) };
    TASKBAR_CREATED_MSG.store(tc_msg, Ordering::Relaxed);

    let hinst = unsafe { GetModuleHandleW(null()) };

    // 1. Top-level invisible message window — NEVER parented to Shell_TrayWnd so it ALWAYS receives
    //    WM_DEVICECHANGE (USB + Bluetooth), WM_POWERBROADCAST, WM_SETTINGCHANGE, and TaskbarCreated!
    let msg_class = to_wide_null("KeyBatMsgWnd");
    let msg_wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(wnd_proc),
        hInstance: hinst,
        lpszClassName: msg_class.as_ptr(),
        ..unsafe { zeroed() }
    };
    unsafe { RegisterClassExW(&msg_wc) };

    let title = to_wide_null("KeyBatMonitor");
    let msg_hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            msg_class.as_ptr(),
            title.as_ptr(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            hinst,
            null(),
        )
    };
    if msg_hwnd.is_null() {
        return;
    }
    DARK_THEME.store(read_dark_taskbar_reg(), Ordering::Relaxed);

    // Register for ALL device interface arrivals/removals (USB HID + Bluetooth Classic/LE!).
    let mut dbi: DEV_BROADCAST_DEVICEINTERFACE_W = unsafe { zeroed() };
    dbi.dbcc_size = size_of::<DEV_BROADCAST_DEVICEINTERFACE_W>() as u32;
    dbi.dbcc_devicetype = DBT_DEVTYP_DEVICEINTERFACE;
    let dev_notify = unsafe {
        RegisterDeviceNotificationW(
            msg_hwnd,
            &dbi as *const _ as *const _,
            DEVICE_NOTIFY_WINDOW_HANDLE | DEVICE_NOTIFY_ALL_INTERFACE_CLASSES,
        )
    };

    // 2. Separate layered taskbar widget window (gets SetParent'd inside Shell_TrayWnd).
    let widget_class = to_wide_null("KeyBatTaskbarWidgetWnd");
    let widget_wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(widget_wnd_proc),
        hInstance: hinst,
        lpszClassName: widget_class.as_ptr(),
        ..unsafe { zeroed() }
    };
    unsafe { RegisterClassExW(&widget_wc) };

    let widget_hwnd = unsafe {
        CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            widget_class.as_ptr(),
            title.as_ptr(),
            WS_POPUP,
            0,
            0,
            1,
            1,
            null_mut(),
            null_mut(),
            hinst,
            null(),
        )
    };
    if widget_hwnd.is_null() {
        return;
    }

    let tt_cls = to_wide_null("tooltips_class32");
    let tooltip_hwnd = unsafe {
        CreateWindowExW(
            0,
            tt_cls.as_ptr(),
            null(),
            WS_POPUP | TTS_ALWAYSTIP | TTS_NOPREFIX,
            0,
            0,
            0,
            0,
            widget_hwnd,
            null_mut(),
            hinst,
            null(),
        )
    };
    if !tooltip_hwnd.is_null() {
        let mut init_tip = to_wide_null("KeyBat Monitor");
        let ti = ToolInfoW {
            cb_size: size_of::<ToolInfoW>() as u32,
            u_flags: TTF_IDISHWND | TTF_SUBCLASS,
            hwnd: widget_hwnd,
            u_id: widget_hwnd as usize,
            rect: RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            },
            hinst: 0,
            lpsz_text: init_tip.as_mut_ptr(),
            lparam: 0,
            lp_reserved: null_mut(),
        };
        unsafe {
            SendMessageW(
                tooltip_hwnd,
                TTM_ADDTOOLW,
                0,
                &ti as *const ToolInfoW as LPARAM,
            );
            SendMessageW(tooltip_hwnd, TTM_SETMAXTIPWIDTH, 0, 320);
        }
    }

    let msg_hwnd_raw = msg_hwnd as usize;
    let snapshot = Arc::new(Mutex::new(Snapshot::default()));
    let worker = Worker::start(Arc::clone(&snapshot), move || {
        unsafe { PostMessageW(msg_hwnd_raw as HWND, WM_DATA_UPDATED, 0, 0) };
    });

    let _ = APP.set(Mutex::new(AppState {
        snapshot,
        worker,
        msg_hwnd: msg_hwnd as usize,
        widget_hwnd: widget_hwnd as usize,
        tray_parent: 0,
        tooltip_hwnd: tooltip_hwnd as usize,
        backup_icon: 0,
        last_backup_tip: String::new(),
        slots: Vec::new(),
        hovered_slot: None,
        bar_enabled: true,
        bar_visible: false,
        last_w: 0,
        last_h: 0,
        last_x: 0,
        last_y: 0,
        low_warned: HashSet::new(),
        latest_update: None,
    }));

    sync_backup_icon(msg_hwnd, true);
    refresh_widget(true);

    unsafe {
        SetTimer(msg_hwnd, TIMER_POLL_ID, POLL_INTERVAL_MS, None);
        SetTimer(msg_hwnd, TIMER_LAYOUT_ID, LAYOUT_CHECK_MS, None);
    }

    let mut msg: MSG = unsafe { zeroed() };
    while unsafe { GetMessageW(&mut msg, null_mut(), 0, 0) } > 0 {
        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    if !dev_notify.is_null() {
        unsafe { UnregisterDeviceNotification(dev_notify) };
    }
    if !mutex.is_null() {
        unsafe { CloseHandle(mutex) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_semver_and_github_release_tag() {
        assert_eq!(parse_semver("0.2.0"), Some((0, 2, 0)));
        assert_eq!(parse_semver("v1.10.3"), Some((1, 10, 3)));
        assert_eq!(parse_semver("v0.2.1-beta.1"), Some((0, 2, 1)));
        assert!(parse_semver("v0.2.1") > parse_semver("v0.2.0"));
        assert_eq!(parse_semver("invalid"), None);

        let sample = r#"{"url":"https://api.github.com/...","tag_name": "v0.2.1","draft":false}"#;
        assert_eq!(extract_tag_name(sample).as_deref(), Some("v0.2.1"));
        assert_eq!(extract_tag_name(r#"{"name":"no tag"}"#), None);
    }
}
