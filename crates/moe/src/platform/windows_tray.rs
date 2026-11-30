//! Win32 system tray icon, native popup menu, and balloon toast notifications.
//!
//! Runs a dedicated message-loop thread with a hidden window so `Shell_NotifyIconW`
//! and `TrackPopupMenu` never interfere with GPUI's window loop. Every Win32 API call
//! is isolated in small helper functions below.

use std::collections::VecDeque;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::sync::{Mutex, OnceLock};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_MODIFY, NIN_BALLOONUSERCLICK,
    NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DispatchMessageW,
    GetCursorPos, GetMessageW, HMENU, IDI_APPLICATION, IDOK, LoadIconW, MB_ICONWARNING, MB_OKCANCEL,
    MF_GRAYED, MF_SEPARATOR, MF_STRING, MSG, MessageBoxW, PostMessageW, RegisterClassW,
    SetForegroundWindow, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu,
    TranslateMessage, WM_APP, WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP, WNDCLASSW, WS_OVERLAPPED,
};

const TRAY_ID: u32 = 1;
const WM_TRAY_CALLBACK: u32 = WM_APP + 1;
const WM_TRAY_UPDATE_TIP: u32 = WM_APP + 2;
const WM_TRAY_SHOW_BALLOON: u32 = WM_APP + 3;

#[derive(Clone, Debug, PartialEq)]
pub enum MenuItem {
    Header(String),
    Separator,
    Item(String, isize),
}

static STARTED: OnceLock<()> = OnceLock::new();
static TRAY_HWND: Mutex<usize> = Mutex::new(0);
static MENU_ITEMS: Mutex<Vec<MenuItem>> = Mutex::new(Vec::new());
static PENDING_TIP: Mutex<Option<String>> = Mutex::new(None);
static PENDING_BALLOONS: Mutex<VecDeque<(String, String, String)>> = Mutex::new(VecDeque::new());
static MENU_CLICKS: Mutex<Vec<isize>> = Mutex::new(Vec::new());
static BALLOON_CLICKS: Mutex<Vec<String>> = Mutex::new(Vec::new());
static LAST_BALLOON_ID: Mutex<Option<String>> = Mutex::new(None);

fn to_wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

fn copy_utf16_buf<const N: usize>(dest: &mut [u16; N], text: &str) {
    dest.fill(0);
    for (dst, code) in dest.iter_mut().take(N.saturating_sub(1)).zip(text.encode_utf16()) {
        *dst = code;
    }
}

/// Starts the background Win32 tray thread once.
pub fn start() {
    STARTED.get_or_init(|| {
        let _ = std::thread::Builder::new().name("moe-win-tray".into()).spawn(run_loop);
    });
}

/// Updates the tray tooltip and cached popup menu items.
pub fn update(tooltip: &str, items: Vec<MenuItem>) {
    *MENU_ITEMS.lock().unwrap() = items;
    *PENDING_TIP.lock().unwrap() = Some(tooltip.to_string());
    post_tray_message(WM_TRAY_UPDATE_TIP);
}

/// Drains pending menu item clicks (tags) since the last poll.
pub fn take_clicks() -> Vec<isize> {
    std::mem::take(&mut *MENU_CLICKS.lock().unwrap())
}

/// Queues a Windows notification balloon/toast attached to the tray icon.
pub fn show_balloon(title: &str, body: &str, target_id: &str) {
    PENDING_BALLOONS
        .lock()
        .unwrap()
        .push_back((title.to_string(), body.to_string(), target_id.to_string()));
    post_tray_message(WM_TRAY_SHOW_BALLOON);
}

/// Drains notification target IDs clicked by the user since the last poll.
pub fn take_notification_clicks() -> Vec<String> {
    std::mem::take(&mut *BALLOON_CLICKS.lock().unwrap())
}

/// Displays a modal OK/Cancel confirmation dialog and returns `true` when OK is pressed.
#[allow(unsafe_code)]
pub fn confirm_dialog(title: &str, body: &str) -> bool {
    let title_w = to_wide_null(title);
    let body_w = to_wide_null(body);
    // SAFETY: `body_w` and `title_w` are valid NUL-terminated UTF-16 buffers for the call duration.
    unsafe { MessageBoxW(std::ptr::null_mut(), body_w.as_ptr(), title_w.as_ptr(), MB_OKCANCEL | MB_ICONWARNING) == IDOK }
}

#[allow(unsafe_code)]
fn post_tray_message(msg: u32) {
    let hwnd = *TRAY_HWND.lock().unwrap();
    if hwnd == 0 {
        return;
    }
    // SAFETY: `hwnd` was created by the tray thread and remains valid while `TRAY_HWND` is non-zero.
    unsafe {
        let _ = PostMessageW(hwnd as HWND, msg, 0, 0);
    }
}

#[allow(unsafe_code)]
fn run_loop() {
    let class_name = to_wide_null("MoeTrayWindowClass");
    let title = to_wide_null("Moe Tray");
    // SAFETY: null module handle returns the current executable's `HINSTANCE`.
    let hinstance = unsafe { GetModuleHandleW(std::ptr::null()) };
    let wc = WNDCLASSW {
        style: 0,
        lpfnWndProc: Some(wnd_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinstance,
        hIcon: std::ptr::null_mut(),
        hCursor: std::ptr::null_mut(),
        hbrBackground: std::ptr::null_mut(),
        lpszMenuName: std::ptr::null(),
        lpszClassName: class_name.as_ptr(),
    };
    // SAFETY: `wc` is fully initialized and `class_name` stays alive across registration.
    unsafe { RegisterClassW(&raw const wc) };
    // SAFETY: creates a hidden top-level helper window owned by this thread's message loop.
    let hwnd = unsafe {
        CreateWindowExW(0, class_name.as_ptr(), title.as_ptr(), WS_OVERLAPPED, 0, 0, 0, 0, std::ptr::null_mut(), std::ptr::null_mut(), hinstance, std::ptr::null())
    };
    if hwnd.is_null() {
        tracing::warn!("CreateWindowExW for Windows tray failed");
        return;
    }
    *TRAY_HWND.lock().unwrap() = hwnd as usize;
    add_tray_icon(hwnd);
    if PENDING_TIP.lock().unwrap().is_some() {
        apply_pending_tip(hwnd);
    }
    if !PENDING_BALLOONS.lock().unwrap().is_empty() {
        apply_pending_balloon(hwnd);
    }

    // SAFETY: `msg` is stack-allocated and owned by this thread's Win32 message loop.
    let mut msg: MSG = unsafe { std::mem::zeroed() };
    // SAFETY: `GetMessageW` pumps messages for `hwnd` until `WM_QUIT` or error.
    while unsafe { GetMessageW(&raw mut msg, std::ptr::null_mut(), 0, 0) } > 0 {
        // SAFETY: `msg` was populated by `GetMessageW`.
        unsafe {
            let _ = TranslateMessage(&raw const msg);
            DispatchMessageW(&raw const msg);
        }
    }
    *TRAY_HWND.lock().unwrap() = 0;
}

#[allow(unsafe_code)]
fn base_nid(hwnd: HWND) -> NOTIFYICONDATAW {
    // SAFETY: `NOTIFYICONDATAW` is a plain C struct where zero-initialization is valid.
    let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    nid.cbSize = u32::try_from(std::mem::size_of::<NOTIFYICONDATAW>()).unwrap_or(0);
    nid.hWnd = hwnd;
    nid.uID = TRAY_ID;
    nid
}

#[allow(unsafe_code)]
fn add_tray_icon(hwnd: HWND) {
    let mut nid = base_nid(hwnd);
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    nid.uCallbackMessage = WM_TRAY_CALLBACK;
    // SAFETY: passing null `HINSTANCE` with system `IDI_APPLICATION` loads the standard icon.
    nid.hIcon = unsafe { LoadIconW(std::ptr::null_mut(), IDI_APPLICATION) };
    copy_utf16_buf(&mut nid.szTip, "Moe");
    // SAFETY: `nid` has valid `cbSize`, `hWnd`, and initialized buffers.
    unsafe {
        let _ = Shell_NotifyIconW(NIM_ADD, &raw const nid);
    }
}

#[allow(unsafe_code)]
fn apply_pending_tip(hwnd: HWND) {
    let Some(tip) = PENDING_TIP.lock().unwrap().take() else { return };
    let mut nid = base_nid(hwnd);
    nid.uFlags = NIF_TIP;
    copy_utf16_buf(&mut nid.szTip, &tip);
    // SAFETY: `nid` has valid `cbSize` and `szTip` is NUL-terminated.
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &raw const nid);
    }
}

#[allow(unsafe_code)]
fn apply_pending_balloon(hwnd: HWND) {
    let Some((title, body, target_id)) = PENDING_BALLOONS.lock().unwrap().pop_front() else { return };
    *LAST_BALLOON_ID.lock().unwrap() = Some(target_id);
    let mut nid = base_nid(hwnd);
    nid.uFlags = NIF_INFO;
    nid.dwInfoFlags = NIIF_INFO;
    copy_utf16_buf(&mut nid.szInfoTitle, &title);
    copy_utf16_buf(&mut nid.szInfo, if body.is_empty() { &title } else { &body });
    // SAFETY: `nid` has valid `cbSize` and NUL-terminated `szInfoTitle`/`szInfo` buffers.
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &raw const nid);
    }
}

#[allow(unsafe_code)]
fn show_popup_menu(hwnd: HWND) {
    let items = MENU_ITEMS.lock().unwrap().clone();
    // SAFETY: creates a transient Win32 popup menu destroyed before returning.
    let menu: HMENU = unsafe { CreatePopupMenu() };
    if menu.is_null() {
        return;
    }
    for item in items {
        match item {
            MenuItem::Separator => {
                // SAFETY: `menu` is a valid `HMENU`.
                unsafe {
                    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
                }
            }
            MenuItem::Header(text) => {
                let w = to_wide_null(&text);
                // SAFETY: `menu` is valid and `w` is NUL-terminated.
                unsafe {
                    let _ = AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, w.as_ptr());
                }
            }
            MenuItem::Item(text, tag) => {
                let w = to_wide_null(&text);
                let cmd_id = usize::try_from(tag + 1).unwrap_or(0);
                // SAFETY: `menu` is valid and `w` is NUL-terminated.
                unsafe {
                    let _ = AppendMenuW(menu, MF_STRING, cmd_id, w.as_ptr());
                }
            }
        }
    }
    // SAFETY: `pt` is stack-allocated for `GetCursorPos`.
    let mut pt: POINT = unsafe { std::mem::zeroed() };
    // SAFETY: `GetCursorPos`, `SetForegroundWindow`, `TrackPopupMenu`, `PostMessageW`, and `DestroyMenu` operate on valid `pt`, `hwnd`, and `menu`.
    unsafe {
        let _ = GetCursorPos(&raw mut pt);
        let _ = SetForegroundWindow(hwnd);
        let chosen = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON, pt.x, pt.y, 0, hwnd, std::ptr::null());
        let _ = PostMessageW(hwnd, WM_NULL, 0, 0);
        let _ = DestroyMenu(menu);
        if chosen > 0 {
            MENU_CLICKS.lock().unwrap().push((chosen - 1) as isize);
        }
    }
}

#[allow(unsafe_code)]
unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_TRAY_CALLBACK => {
            match lparam as u32 {
                WM_RBUTTONUP | WM_LBUTTONUP => show_popup_menu(hwnd),
                NIN_BALLOONUSERCLICK => {
                    if let Some(id) = LAST_BALLOON_ID.lock().unwrap().take() {
                        BALLOON_CLICKS.lock().unwrap().push(id);
                    }
                }
                _ => {}
            }
            0
        }
        WM_TRAY_UPDATE_TIP => {
            apply_pending_tip(hwnd);
            0
        }
        WM_TRAY_SHOW_BALLOON => {
            apply_pending_balloon(hwnd);
            0
        }
        // SAFETY: delegates unhandled window messages to the default Win32 procedure.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
