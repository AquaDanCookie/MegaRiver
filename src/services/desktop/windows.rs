//! Tray icon, notifications and the single instance through the Windows shell. The icon
//! needs a window that receives messages, so a hidden one lives on its own thread.

use super::{profile_id, DesktopRequests};
use crate::platform::wide;
use crate::services::{log::Area, Core};
use std::collections::VecDeque;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use windows_sys::core::w;
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HWND, LPARAM, LRESULT, WPARAM,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::{
    CreateEventW, SetEvent, WaitForSingleObject, INFINITE,
};
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIIF_LARGE_ICON,
    NIIF_USER, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION, NIN_BALLOONUSERCLICK, NIN_SELECT,
    NOTIFYICONDATAW, NOTIFYICON_VERSION_4,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

/// Browsers and what makes them open a private window. Edge comes with Windows.
pub const BROWSERS: [(&str, &str); 6] = [
    ("firefox", "-private-window"),
    ("librewolf", "-private-window"),
    ("brave", "--incognito"),
    ("chrome", "--incognito"),
    ("vivaldi", "--incognito"),
    ("msedge", "--inprivate"),
];

/// Sent by the shell when something happens to the icon.
const FROM_ICON: u32 = WM_APP + 1;
/// Sent by `sync_later` after `STATE` changed.
const STATE_CHANGED: u32 = WM_APP + 2;
const NIN_KEYSELECT: u32 = NIN_SELECT + 1;
const MENU_SHOW: usize = 1;
const MENU_QUIT: usize = 2;
/// How long the icon stays for a notification when the tray icon is turned off.
const NOTICE_MILLIS: u32 = 15_000;

struct State {
    wanted: bool,
    tip: String,
    notices: VecDeque<(String, String)>,
    /// A notification is showing and needs the icon to stay.
    noticing: bool,
}

static STATE: Mutex<State> = Mutex::new(State {
    wanted: false,
    tip: String::new(),
    notices: VecDeque::new(),
    noticing: false,
});
/// The hidden window, or 0 before it exists.
static WINDOW: AtomicIsize = AtomicIsize::new(0);
static ADDED: AtomicBool = AtomicBool::new(false);
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);
static APP: OnceLock<(Arc<DesktopRequests>, Arc<Core>)> = OnceLock::new();

/// Shows a desktop notification.
pub fn notify(_core: Arc<Core>, title: &str, body: String) {
    if cfg!(test) {
        return;
    }
    let mut state = STATE.lock().unwrap();
    state.notices.push_back((title.to_string(), body));
    drop(state);
    sync_later();
}

fn sync_later() {
    let window = WINDOW.load(Ordering::Acquire) as HWND;
    if !window.is_null() {
        // SAFETY: posting to a window that is gone only fails.
        unsafe { PostMessageW(window, STATE_CHANGED, 0, 0) };
    }
}

/// Copies text into a fixed field, cut to fit and ending in a zero.
fn put(field: &mut [u16], text: &str) {
    field.fill(0);
    let room = field.len() - 1;
    let mut at = 0;
    for c in text.chars() {
        let mut units = [0; 2];
        let units = c.encode_utf16(&mut units);
        if at + units.len() > room {
            break;
        }
        field[at..at + units.len()].copy_from_slice(units);
        at += units.len();
    }
}

fn icon(width: SYSTEM_METRICS_INDEX, height: SYSTEM_METRICS_INDEX) -> HICON {
    // SAFETY: plain calls. Icon 1 is the program's own, set in build.rs. Shared icons are
    // never freed.
    unsafe {
        let own = LoadImageW(
            GetModuleHandleW(null()),
            std::ptr::without_provenance(1),
            IMAGE_ICON,
            GetSystemMetrics(width),
            GetSystemMetrics(height),
            LR_SHARED,
        );
        if own.is_null() {
            LoadIconW(null_mut(), IDI_APPLICATION)
        } else {
            own
        }
    }
}

fn icon_data(window: HWND) -> NOTIFYICONDATAW {
    // SAFETY: all zeros is a valid value for this structure.
    let mut data: NOTIFYICONDATAW = unsafe { zeroed() };
    data.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    data.hWnd = window;
    data.uID = 1;
    data
}

fn send(action: u32, data: &NOTIFYICONDATAW) -> bool {
    // SAFETY: the structure is complete and carries its own size.
    unsafe { Shell_NotifyIconW(action, data) != 0 }
}

/// Brings the icon and its notifications in line with `STATE`. Runs on the icon's thread.
fn sync(window: HWND) {
    let mut state = STATE.lock().unwrap();
    let notices = std::mem::take(&mut state.notices);
    state.noticing |= !notices.is_empty();
    let (wanted, tip) = (state.wanted || state.noticing, state.tip.clone());
    drop(state);

    let mut data = icon_data(window);
    if !wanted {
        if ADDED.swap(false, Ordering::Relaxed) {
            send(NIM_DELETE, &data);
        }
        return;
    }
    data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP;
    data.uCallbackMessage = FROM_ICON;
    data.hIcon = icon(SM_CXSMICON, SM_CYSMICON);
    put(&mut data.szTip, &format!("MegaRiver\n{tip}"));
    if ADDED.load(Ordering::Relaxed) {
        send(NIM_MODIFY, &data);
    } else if send(NIM_ADD, &data) {
        data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        send(NIM_SETVERSION, &data);
        ADDED.store(true, Ordering::Relaxed);
    }
    for (title, body) in notices {
        let mut data = icon_data(window);
        data.uFlags = NIF_INFO;
        data.dwInfoFlags = NIIF_USER | NIIF_LARGE_ICON;
        data.hBalloonIcon = icon(SM_CXICON, SM_CYICON);
        put(&mut data.szInfoTitle, &title);
        put(&mut data.szInfo, &body);
        if !send(NIM_MODIFY, &data) {
            if let Some((_, core)) = APP.get() {
                core.add_log(Area::App, "Windows did not accept a notification");
            }
        }
        // SAFETY: the window belongs to this thread.
        unsafe { SetTimer(window, 1, NOTICE_MILLIS, None) };
    }
}

fn ask(flag: impl Fn(&DesktopRequests) -> &AtomicBool) {
    if let Some((requests, core)) = APP.get() {
        flag(requests).store(true, Ordering::Relaxed);
        core.repaint();
    }
}

fn show_menu(window: HWND, x: i32, y: i32) {
    // SAFETY: the menu is created, used and destroyed here, on the window's thread.
    let choice = unsafe {
        let menu = CreatePopupMenu();
        AppendMenuW(menu, MF_STRING, MENU_SHOW, w!("Show MegaRiver"));
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        AppendMenuW(menu, MF_STRING, MENU_QUIT, w!("Quit"));
        SetMenuDefaultItem(menu, MENU_SHOW as u32, 0);
        // Without this the menu stays open when something else is clicked.
        SetForegroundWindow(window);
        let flags = TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON;
        let choice = TrackPopupMenu(menu, flags, x, y, 0, window, null());
        PostMessageW(window, WM_NULL, 0, 0);
        DestroyMenu(menu);
        choice
    };
    match choice as usize {
        MENU_SHOW => ask(|r| &r.show),
        MENU_QUIT => ask(|r| &r.quit),
        _ => {}
    }
}

unsafe extern "system" fn on_message(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        FROM_ICON => match lparam as u32 & 0xFFFF {
            NIN_SELECT | NIN_KEYSELECT | NIN_BALLOONUSERCLICK => ask(|r| &r.show),
            // The position is signed: screens can lie left of or above the main one.
            WM_CONTEXTMENU => show_menu(
                window,
                i32::from(wparam as u16 as i16),
                i32::from((wparam >> 16) as u16 as i16),
            ),
            _ => {}
        },
        STATE_CHANGED => sync(window),
        WM_TIMER => {
            // SAFETY: the timer was set for this window.
            unsafe { KillTimer(window, 1) };
            STATE.lock().unwrap().noticing = false;
            sync(window);
        }
        // Explorer restarted and forgot the icon.
        m if m != 0 && m == TASKBAR_CREATED.load(Ordering::Relaxed) => {
            ADDED.store(false, Ordering::Relaxed);
            sync(window);
        }
        // SAFETY: passes the message on unchanged.
        _ => return unsafe { DefWindowProcW(window, message, wparam, lparam) },
    }
    0
}

fn run_icon_window() {
    // SAFETY: the window and its messages stay on this thread, and the class name and
    // procedure live as long as the program.
    unsafe {
        let class = w!("MegaRiverTray");
        let created = RegisterWindowMessageW(w!("TaskbarCreated"));
        TASKBAR_CREATED.store(created, Ordering::Relaxed);
        let mut info: WNDCLASSW = zeroed();
        info.lpfnWndProc = Some(on_message);
        info.hInstance = GetModuleHandleW(null());
        info.lpszClassName = class;
        RegisterClassW(&info);
        // Not a message-only window: those don't hear about a new taskbar.
        let window = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class,
            class,
            WS_POPUP,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            info.hInstance,
            null(),
        );
        if window.is_null() {
            return;
        }
        WINDOW.store(window as isize, Ordering::Release);
        sync(window);
        let mut message = zeroed();
        while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

impl Core {
    /// Keeps the tray icon in step with the settings and the current speeds.
    pub async fn run_tray(
        self: Arc<Self>,
        requests: Arc<DesktopRequests>,
        visible: Arc<AtomicBool>,
    ) {
        if APP.set((requests, Arc::clone(&self))).is_err() {
            return;
        }
        std::thread::spawn(run_icon_window);
        loop {
            let wanted = self.cfg().desktop.tray_icon;
            let tip = self.tray_summary();
            let changed = {
                let mut state = STATE.lock().unwrap();
                let changed = state.wanted != wanted || state.tip != tip;
                (state.wanted, state.tip) = (wanted, tip);
                changed
            };
            let added = ADDED.load(Ordering::Relaxed);
            if changed || wanted != added {
                sync_later();
            }
            visible.store(wanted && added, Ordering::Relaxed);
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    }
}

/// A named event that exists for as long as MegaRiver runs. Setting it raises the window.
pub struct Launches(isize);

static RUNNING: AtomicIsize = AtomicIsize::new(0);
static STOPPING: AtomicBool = AtomicBool::new(false);

/// Claims this profile for the current process. If MegaRiver already runs, its window is
/// raised instead and `None` comes back.
pub fn claim_instance() -> Option<Option<Launches>> {
    let name = wide(format!("Local\\MegaRiver-{:x}", profile_id()));
    // SAFETY: the name ends in a zero, and the handle is closed or handed on once.
    unsafe {
        let event = CreateEventW(null(), 0, 0, name.as_ptr());
        let taken = GetLastError() == ERROR_ALREADY_EXISTS;
        if event.is_null() {
            return Some(None);
        }
        if taken {
            // Windows only lets the program the user just started pass on the focus.
            AllowSetForegroundWindow(ASFW_ANY);
            SetEvent(event);
            CloseHandle(event);
            return None;
        }
        RUNNING.store(event as isize, Ordering::Relaxed);
        Some(Some(Launches(event as isize)))
    }
}

pub fn listen_for_launches(launches: Launches, requests: Arc<DesktopRequests>, core: Arc<Core>) {
    std::thread::spawn(move || loop {
        // SAFETY: only this thread closes the handle, right before it ends.
        unsafe {
            if WaitForSingleObject(launches.0 as _, INFINITE) != 0
                || STOPPING.load(Ordering::Acquire)
            {
                RUNNING.store(0, Ordering::Relaxed);
                CloseHandle(launches.0 as _);
                return;
            }
        }
        requests.show.store(true, Ordering::Relaxed);
        core.repaint();
    });
}

pub fn release_instance() {
    let window = WINDOW.load(Ordering::Acquire) as HWND;
    if !window.is_null() && ADDED.swap(false, Ordering::Relaxed) {
        // Otherwise the icon stays until the pointer passes over it.
        send(NIM_DELETE, &icon_data(window));
    }
    STOPPING.store(true, Ordering::Release);
    let event = RUNNING.load(Ordering::Relaxed);
    if event != 0 {
        // SAFETY: the listening thread closes the handle only after this wakes it.
        unsafe { SetEvent(event as _) };
    }
}

/// Handles window messages while no window is open. The closed window only leaves the
/// screen once this runs, and Windows considers a thread that never does it frozen.
pub fn handle_messages() {
    // SAFETY: only passes this thread's own messages to its windows.
    unsafe {
        let mut message = zeroed();
        // Limited, because a window that keeps asking to be drawn never runs out.
        for _ in 0..100 {
            if PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) == 0 {
                return;
            }
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

/// Tells the user why MegaRiver could not open its window. There is no terminal to print to.
pub fn show_fatal(text: &str) {
    let text = wide(text);
    // SAFETY: both texts end in a zero.
    unsafe {
        MessageBoxW(
            null_mut(),
            text.as_ptr(),
            w!("MegaRiver"),
            MB_OK | MB_ICONERROR,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_text_is_cut_between_characters() {
        let mut field = [7u16; 6];
        put(&mut field, "abc");
        assert_eq!(field, [97, 98, 99, 0, 0, 0]);
        put(&mut field, "abcd\u{1F600}");
        assert_eq!(field, [97, 98, 99, 100, 0, 0]);
    }

    #[tokio::test]
    async fn a_second_launch_raises_the_first() {
        let core = Core::for_tests("http://127.0.0.1:1").await;
        let requests = Arc::new(DesktopRequests::default());
        let first = claim_instance().expect("free").expect("an event");
        listen_for_launches(first, Arc::clone(&requests), core);
        assert!(claim_instance().is_none());
        for _ in 0..200 {
            if requests.show.load(Ordering::Relaxed) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(requests.show.load(Ordering::Relaxed));
        release_instance();
        for _ in 0..200 {
            if RUNNING.load(Ordering::Relaxed) == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(claim_instance().is_some(), "free again");
    }
}
