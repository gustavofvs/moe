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
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NIN_BALLOONUSERCLICK, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, GetCursorPos, GetMessageW, HICON, HMENU, IDI_APPLICATION, IDOK, IMAGE_ICON,
    LR_DEFAULTSIZE, LR_SHARED, LoadIconW, LoadImageW, MB_ICONWARNING, MB_OKCANCEL, MF_GRAYED,
    MF_SEPARATOR, MF_STRING, MSG, MessageBoxW, PostMessageW, PostQuitMessage, RegisterClassW,
    SendMessageW, SetForegroundWindow, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON,
    TrackPopupMenu, TranslateMessage, WM_APP, WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP, WNDCLASSW,
    WS_OVERLAPPED,
};

const TRAY_ID: u32 = 1;
const WM_TRAY_CALLBACK: u32 = WM_APP + 1;
const WM_TRAY_UPDATE_TIP: u32 = WM_APP + 2;
const WM_TRAY_SHOW_BALLOON: u32 = WM_APP + 3;
const WM_TRAY_SHUTDOWN: u32 = WM_APP + 4;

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

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Starts the background Win32 tray thread once.
pub fn start() {
    STARTED.get_or_init(|| {
        let _ = std::thread::Builder::new().name("moe-win-tray".into()).spawn(run_loop);
    });
}

/// Removes the tray icon and stops the tray message-loop thread synchronously.
#[allow(unsafe_code)]
pub fn shutdown() {
    let hwnd = std::mem::replace(&mut *lock(&TRAY_HWND), 0);
    if hwnd == 0 {
        return;
    }
    // SAFETY: `hwnd` was created by the tray thread and remains valid until `WM_TRAY_SHUTDOWN` destroys it.
    unsafe {
        let _ = SendMessageW(hwnd as HWND, WM_TRAY_SHUTDOWN, 0, 0);
    }
}

/// Updates the tray tooltip and cached popup menu items.
pub fn update(tooltip: &str, items: Vec<MenuItem>) {
    *lock(&MENU_ITEMS) = items;
    *lock(&PENDING_TIP) = Some(tooltip.to_string());
    post_tray_message(WM_TRAY_UPDATE_TIP);
}

/// Drains pending menu item clicks (tags) since the last poll.
pub fn take_clicks() -> Vec<isize> {
    std::mem::take(&mut *lock(&MENU_CLICKS))
}

/// Queues a Windows notification balloon/toast attached to the tray icon.
pub fn show_balloon(title: &str, body: &str, target_id: &str) {
    lock(&PENDING_BALLOONS).push_back((title.to_string(), body.to_string(), target_id.to_string()));
    post_tray_message(WM_TRAY_SHOW_BALLOON);
}

/// Drains notification target IDs clicked by the user since the last poll.
pub fn take_notification_clicks() -> Vec<String> {
    std::mem::take(&mut *lock(&BALLOON_CLICKS))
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
    let hwnd = *lock(&TRAY_HWND);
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
    *lock(&TRAY_HWND) = hwnd as usize;
    add_tray_icon(hwnd);
    if lock(&PENDING_TIP).is_some() {
        apply_pending_tip(hwnd);
    }
    while !lock(&PENDING_BALLOONS).is_empty() {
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
    *lock(&TRAY_HWND) = 0;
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
    // SAFETY: null module handle returns the current executable's `HINSTANCE`.
    let hinstance = unsafe { GetModuleHandleW(std::ptr::null()) };
    // SAFETY: resource ID `1` is an integer Win32 MAKEINTRESOURCE identifier linked via `build.rs`.
    let app_icon = unsafe { LoadImageW(hinstance, std::ptr::without_provenance::<u16>(1), IMAGE_ICON, 0, 0, LR_DEFAULTSIZE | LR_SHARED) };
    nid.hIcon = if app_icon.is_null() {
        // SAFETY: passing null `HINSTANCE` with system `IDI_APPLICATION` loads the fallback system icon.
        unsafe { LoadIconW(std::ptr::null_mut(), IDI_APPLICATION) }
    } else {
        app_icon as HICON
    };
    copy_utf16_buf(&mut nid.szTip, "Moe");
    // SAFETY: `nid` has valid `cbSize`, `hWnd`, and initialized buffers.
    unsafe {
        let _ = Shell_NotifyIconW(NIM_ADD, &raw const nid);
    }
}

#[allow(unsafe_code)]
fn remove_tray_icon(hwnd: HWND) {
    let nid = base_nid(hwnd);
    // SAFETY: `nid` identifies the tray icon `(hwnd, TRAY_ID)` registered by `add_tray_icon`.
    unsafe {
        let _ = Shell_NotifyIconW(NIM_DELETE, &raw const nid);
    }
}

#[allow(unsafe_code)]
fn apply_pending_tip(hwnd: HWND) {
    let Some(tip) = lock(&PENDING_TIP).take() else { return };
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
    let Some((title, body, target_id)) = lock(&PENDING_BALLOONS).pop_front() else { return };
    *lock(&LAST_BALLOON_ID) = Some(target_id);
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
    let items = lock(&MENU_ITEMS).clone();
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
            lock(&MENU_CLICKS).push((chosen - 1) as isize);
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
                    if let Some(id) = lock(&LAST_BALLOON_ID).take() {
                        lock(&BALLOON_CLICKS).push(id);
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
        WM_TRAY_SHUTDOWN => {
            remove_tray_icon(hwnd);
            // SAFETY: `hwnd` is this thread's tray helper window; destroy it and exit the message loop.
            unsafe {
                let _ = DestroyWindow(hwnd);
                PostQuitMessage(0);
            }
            0
        }
        // SAFETY: delegates unhandled window messages to the default Win32 procedure.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
