//! Invisible windows, by which NetSnitch's processes find and talk to each
//! other: the tray icon, and the one window there is.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;
use std::process::Command;

use netsnitch_protocol::AppId;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND, LPARAM, LRESULT, WPARAM,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RegDeleteKeyValueW, RegSetKeyValueW,
};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, CreateWindowExW, DefWindowProcW, DispatchMessageW, FindWindowW,
    GetMessageW, GetWindowThreadProcessId, IsIconic, MSG, PostMessageW, RegisterClassW, SW_RESTORE,
    SetForegroundWindow, ShowWindow, TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP,
    WM_CLOSE, WM_ENDSESSION, WM_NULL, WNDCLASSW,
};
use windows::core::{HSTRING, PCWSTR, Result, w};

use crate::app::Page;

pub const TRAY: PCWSTR = w!("NetSnitch.Tray");
const WINDOW: PCWSTR = w!("NetSnitch.Window");
/// Asks the window to come forward and show something.
const WM_OPEN: u32 = WM_APP + 1;

/// Where to go in the window. Nothing in particular leaves it as it is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Opens {
    pub page: Option<Page>,
    pub app: Option<AppId>,
}

impl Opens {
    pub fn page(page: Page) -> Self {
        Self {
            page: Some(page),
            app: None,
        }
    }

    pub fn app(app: AppId) -> Self {
        Self {
            page: Some(Page::Apps),
            app: Some(app),
        }
    }

    fn pack(self) -> (WPARAM, LPARAM) {
        let page = self.page.map_or(0, |page| page as usize + 1);
        (WPARAM(page), LPARAM(self.app.unwrap_or(0) as isize))
    }

    /// Any program can send these, so nothing about them is certain.
    fn unpack(page: usize, app: isize) -> Self {
        Self {
            page: page.checked_sub(1).and_then(Page::at),
            app: AppId::try_from(app).ok().filter(|app| *app != 0),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Message {
    pub id: u32,
    pub wparam: usize,
    pub lparam: isize,
}

thread_local! {
    static INBOX: RefCell<VecDeque<Message>> = const { RefCell::new(VecDeque::new()) };
}

/// An invisible window of this thread.
pub struct Hidden(HWND);

impl Hidden {
    pub fn new(class: PCWSTR) -> Result<Self> {
        // SAFETY: the class name is a constant and the procedure never unwinds
        // into Windows. The window lives as long as its thread.
        unsafe {
            let module = GetModuleHandleW(None)?;
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(collect),
                hInstance: module.into(),
                lpszClassName: class,
                ..Default::default()
            });
            // An ordinary window rather than a message-only one: those are not
            // told when the taskbar restarts or the person signs out.
            let window = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class,
                w!("NetSnitch"),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                None,
                None,
                Some(module.into()),
                None,
            )?;
            Ok(Self(window))
        }
    }

    pub fn handle(&self) -> HWND {
        self.0
    }

    /// Waits for the next message that means something to us. Handling them
    /// out here, and not while Windows is calling, means that a menu that is
    /// open cannot get in the way.
    pub fn next(&self) -> Option<Message> {
        loop {
            if let Some(message) = INBOX.with_borrow_mut(VecDeque::pop_front) {
                return Some(message);
            }
            let mut message = MSG::default();
            // SAFETY: `message` outlives the calls.
            unsafe {
                if GetMessageW(&mut message, None, 0, 0).0 <= 0 {
                    return None;
                }
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }
}

unsafe extern "system" fn collect(
    window: HWND,
    id: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // Those above WM_APP include the ones registered by name.
    if matches!(id, WM_CLOSE | WM_ENDSESSION) || id >= WM_APP {
        let message = Message {
            id,
            wparam: wparam.0,
            lparam: lparam.0,
        };
        INBOX.with_borrow_mut(|inbox| inbox.push_back(message));
        // Messages that are sent, not posted, do not end the wait for one.
        post(window, WM_NULL, WPARAM(0), LPARAM(0));
        return LRESULT(0);
    }
    // SAFETY: passes on exactly what Windows handed over.
    unsafe { DefWindowProcW(window, id, wparam, lparam) }
}

fn post(window: HWND, id: u32, wparam: WPARAM, lparam: LPARAM) -> bool {
    // SAFETY: posting to a window that is gone only fails.
    unsafe { PostMessageW(Some(window), id, wparam, lparam) }.is_ok()
}

/// Something that wakes this window from any thread.
pub fn waker(window: &Hidden, id: u32) -> impl Fn() + Clone + Send + 'static {
    let window = window.0.0 as isize;
    move || {
        post(HWND(window as *mut _), id, WPARAM(0), LPARAM(0));
    }
}

fn find(class: PCWSTR) -> Option<HWND> {
    // SAFETY: the class name is a constant.
    unsafe { FindWindowW(class, None) }.ok()
}

/// Held by the only process of its kind, until it ends.
pub struct Only(HANDLE);

impl Only {
    /// `None` if there is another one already.
    pub fn new(name: &str) -> Option<Self> {
        let name = HSTRING::from(format!("Local\\NetSnitch.{name}"));
        // SAFETY: the name outlives the call, and the handle is closed once.
        unsafe {
            let mutex = CreateMutexW(None, false, &name).ok()?;
            let only = Self(mutex);
            (GetLastError() != ERROR_ALREADY_EXISTS).then_some(only)
        }
    }
}

impl Drop for Only {
    fn drop(&mut self) {
        // SAFETY: nobody else has this handle.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Brings the window that is already open to the front. False if there is none.
pub fn hand_over(opens: Opens) -> bool {
    let Some(window) = find(WINDOW) else {
        return false;
    };
    let mut process = 0;
    // SAFETY: `process` outlives the call. Whoever was clicked may pass on the
    // right to come to the front; without it the taskbar button only blinks.
    unsafe {
        GetWindowThreadProcessId(window, Some(&mut process));
        let _ = AllowSetForegroundWindow(process);
    }
    let (wparam, lparam) = opens.pack();
    post(window, WM_OPEN, wparam, lparam)
}

/// Opens the window, or brings it to the front. The demo has its own.
pub fn open(opens: Opens, demo: bool) {
    if !demo && hand_over(opens) {
        return;
    }
    let mut arguments = Vec::new();
    if demo {
        arguments.push("--demo".to_owned());
    }
    if let Some(page) = opens.page {
        arguments.extend(["--page".to_owned(), page.name().to_owned()]);
    }
    if let Some(app) = opens.app {
        arguments.extend(["--app".to_owned(), app.to_string()]);
    }
    start(&arguments);
}

/// Listens for [`hand_over`] on behalf of the window `main`.
pub fn listen(main: isize, opened: impl Fn(Opens) + Send + 'static) {
    let run = move || {
        let Ok(window) = Hidden::new(WINDOW) else {
            return;
        };
        while let Some(message) = window.next() {
            if message.id != WM_OPEN {
                continue;
            }
            let main = HWND(main as *mut _);
            // SAFETY: a window that is gone only makes these fail.
            unsafe {
                if IsIconic(main).as_bool() {
                    let _ = ShowWindow(main, SW_RESTORE);
                }
                let _ = SetForegroundWindow(main);
            }
            opened(Opens::unpack(message.wparam, message.lparam));
        }
    };
    let _ = std::thread::Builder::new()
        .name("window-link".into())
        .spawn(run);
}

/// Starts this program once more.
fn start(arguments: &[String]) {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let mut command = Command::new(&exe);
    if let Some(folder) = exe.parent() {
        // Whatever folder this was started from should not stay in use.
        command.current_dir(folder);
    }
    let _ = command.args(arguments).spawn();
}

pub fn start_tray() {
    start(&["--tray".to_owned()]);
}

pub fn is_tray_running() -> bool {
    find(TRAY).is_some()
}

/// Ends the tray icon, for good if it is also switched off in the settings.
pub fn stop_tray() {
    if let Some(window) = find(TRAY) {
        post(window, WM_CLOSE, WPARAM(0), LPARAM(0));
    }
}

/// Whether this is the copy that the installer put in place.
pub fn is_installed() -> bool {
    let folder = std::env::current_exe().ok();
    let folder = folder.and_then(|exe| exe.parent().map(PathBuf::from));
    let programs = std::env::var_os("ProgramFiles").map(PathBuf::from);
    match (folder, programs) {
        (Some(folder), Some(programs)) => folder
            .as_os_str()
            .eq_ignore_ascii_case(programs.join("NetSnitch")),
        _ => false,
    }
}

const RUN: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const RUN_NAME: PCWSTR = w!("NetSnitch");

/// Has Windows start the tray icon when this person signs in, or not any more.
/// Task Manager can still switch it off, which this leaves alone.
pub fn start_at_sign_in(on: bool) {
    if !on {
        // SAFETY: both names are constants. If it is not there, that is fine.
        let _ = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, RUN_NAME) };
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let mut command: Vec<u16> = "\"".encode_utf16().collect();
    command.extend(exe.as_os_str().encode_wide());
    command.extend("\" --tray\0".encode_utf16());
    // SAFETY: the value is as long as said, with the zero at its end.
    let _ = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            RUN,
            RUN_NAME,
            REG_SZ.0,
            Some(command.as_ptr().cast()),
            size_of_val(&command[..]) as u32,
        )
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_to_open_survives_the_message() {
        for opens in [
            Opens::default(),
            Opens::page(Page::Overview),
            Opens::page(Page::Analytics),
            Opens::app(7),
            Opens::app(AppId::MAX),
        ] {
            let (page, app) = opens.pack();
            assert_eq!(Opens::unpack(page.0, app.0), opens);
        }
        assert_eq!(Opens::unpack(99, -5), Opens::default());
    }

    #[test]
    fn a_window_gets_what_is_posted_and_sent() {
        let window = Hidden::new(w!("NetSnitch.Test")).unwrap();
        assert!(find(w!("NetSnitch.Test")).is_some());
        let wake = waker(&window, WM_APP + 9);
        std::thread::spawn(wake).join().unwrap();
        assert_eq!(window.next().unwrap().id, WM_APP + 9);
        // SAFETY: the window belongs to this thread.
        unsafe {
            windows::Win32::UI::WindowsAndMessaging::SendMessageW(
                window.handle(),
                WM_CLOSE,
                None,
                None,
            )
        };
        assert_eq!(window.next().unwrap().id, WM_CLOSE);
    }

    #[test]
    fn there_is_only_one_of_each() {
        let name = format!("Test.{}", std::process::id());
        let first = Only::new(&name);
        assert!(first.is_some() && Only::new(&name).is_none());
        drop(first);
        assert!(Only::new(&name).is_some());
    }
}
