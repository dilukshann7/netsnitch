//! The icon next to the clock: a small process of its own, so that the window
//! and all it needs to draw does not have to stay in memory.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use netsnitch_protocol::{Request, Response};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForSystem, GetSystemMetricsForDpi,
    SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIIF_LARGE_ICON,
    NIIF_RESPECT_QUIET_TIME, NIIF_USER, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION,
    NIN_BALLOONHIDE, NIN_BALLOONTIMEOUT, NIN_BALLOONUSERCLICK, NIN_SELECT, NOTIFY_ICON_DATA_FLAGS,
    NOTIFY_ICON_MESSAGE, NOTIFYICON_VERSION_4, NOTIFYICONDATAW, NOTIFYICONDATAW_0, QUNS_BUSY,
    QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState,
    Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, HICON, IMAGE_ICON, LR_DEFAULTCOLOR, LoadImageW,
    MF_SEPARATOR, MF_STRING, PostMessageW, RegisterWindowMessageW, SM_CXICON, SM_CXSMICON,
    SetForegroundWindow, SetMenuDefaultItem, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON,
    TrackPopupMenu, WM_APP, WM_CLOSE, WM_CONTEXTMENU, WM_ENDSESSION, WM_MOUSEMOVE, WM_NULL,
};
use windows::core::{HSTRING, PCWSTR, Result, w};

use crate::alerts::Seen;
use crate::data::{self, Data, Link};
use crate::hidden::{self, Hidden, Message, Only, Opens};
use crate::prefs::{Kind, Prefs};
use crate::time::{self, Clock};
use crate::timeframe::Calendar;
use crate::watch::{Note, Watch};
use crate::{format, win};

/// Something about the icon, see `lparam`.
const WM_ICON: u32 = WM_APP + 1;
/// There is news from the service.
const WM_DATA: u32 = WM_APP + 2;
/// Enter or the space bar. Missing from the bindings.
const NIN_KEYSELECT: u32 = NIN_SELECT + 1;

const PAUSE: Duration = Duration::from_secs(3600);
/// Windows shows one at a time and forgets the ones before it.
const NOTE_TIME: Duration = Duration::from_secs(8);

const OPEN: usize = 1;
const QUIET: usize = 2;
const QUIT: usize = 3;

struct Tray {
    demo: bool,
    window: Hidden,
    data: Data,
    watch: Watch,
    small: HICON,
    large: HICON,
    /// False until the taskbar has taken the icon.
    added: bool,
    tip: String,
    tip_at: Option<Instant>,
    hovered: Option<Instant>,
    waiting: VecDeque<Note>,
    shown_at: Option<Instant>,
    /// Where a click on the latest notification leads.
    latest: Opens,
    quiet_until: Option<Instant>,
}

/// Runs until the icon is closed. Returns at once if it is switched off, or
/// there already. The demo makes up its data and changes nothing on this PC.
pub fn run(demo: bool) -> Result<()> {
    if !demo && !Prefs::load().tray {
        return Ok(());
    }
    let Some(_only) = Only::new(if demo { "TrayDemo" } else { "Tray" }) else {
        return Ok(());
    };
    if !demo {
        hidden::start_at_sign_in(true);
    }
    // SAFETY: called before there is any window.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    // The taskbar announces itself by this whenever it starts.
    // SAFETY: the name is a constant.
    let restarted = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
    let window = Hidden::new(if demo {
        w!("NetSnitch.TrayDemo")
    } else {
        hidden::TRAY
    })?;
    let data = Data::spawn(data::source(demo), hidden::waker(&window, WM_DATA));
    let mut tray = Tray {
        small: icon(SM_CXSMICON.0)?,
        large: icon(SM_CXICON.0)?,
        window,
        data,
        demo,
        watch: Watch::new(if demo {
            // One of its apps turned up today, to show what that looks like.
            let day = time::seconds(&Clock::System.now()) - 86_400;
            Seen::since(day)
        } else {
            Seen::load("notified")
        }),
        added: false,
        tip: "NetSnitch".into(),
        tip_at: None,
        hovered: None,
        waiting: VecDeque::new(),
        shown_at: None,
        latest: Opens::default(),
        quiet_until: None,
    };
    tray.add();
    while let Some(message) = tray.window.next() {
        match message.id {
            WM_DATA => {
                if !tray.look() {
                    break;
                }
            }
            WM_ICON => {
                if !tray.touched(&message) {
                    break;
                }
            }
            WM_CLOSE => break,
            WM_ENDSESSION if message.wparam != 0 => break,
            id if id == restarted => {
                tray.added = false;
                tray.add();
            }
            _ => {}
        }
    }
    tray.tell(NIM_DELETE, NOTIFY_ICON_DATA_FLAGS(0), |_| {});
    Ok(())
}

/// The program's own icon, in one of the sizes Windows uses.
fn icon(size: i32) -> Result<HICON> {
    // SAFETY: build.rs puts the icon in as number 1. It is used until the end.
    unsafe {
        let module = windows::Win32::System::LibraryLoader::GetModuleHandleW(None)?;
        let size = GetSystemMetricsForDpi(
            windows::Win32::UI::WindowsAndMessaging::SYSTEM_METRICS_INDEX(size),
            GetDpiForSystem(),
        );
        let name = PCWSTR(std::ptr::without_provenance(1));
        let icon = LoadImageW(
            Some(module.into()),
            name,
            IMAGE_ICON,
            size,
            size,
            LR_DEFAULTCOLOR,
        )?;
        Ok(HICON(icon.0))
    }
}

/// False while a game, a film or a presentation fills the screen. What is sent
/// then never shows up, so it is better kept until later.
fn takes_notifications() -> bool {
    // SAFETY: takes nothing and only returns a number.
    let state = unsafe { SHQueryUserNotificationState() };
    !matches!(
        state,
        Ok(QUNS_BUSY | QUNS_RUNNING_D3D_FULL_SCREEN | QUNS_PRESENTATION_MODE)
    )
}

/// Copies as much of `text` as fits, without splitting a character.
fn fill(field: &mut [u16], text: &str) {
    let mut at = 0;
    for c in text.chars() {
        if at + c.len_utf16() >= field.len() {
            break;
        }
        at += c.encode_utf16(&mut field[at..]).len();
    }
    field[at..].fill(0);
}

impl Tray {
    fn tell(
        &self,
        what: NOTIFY_ICON_MESSAGE,
        flags: NOTIFY_ICON_DATA_FLAGS,
        with: impl FnOnce(&mut NOTIFYICONDATAW),
    ) -> bool {
        let mut icon = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.window.handle(),
            uID: 1,
            uFlags: flags,
            uCallbackMessage: WM_ICON,
            hIcon: self.small,
            hBalloonIcon: self.large,
            Anonymous: NOTIFYICONDATAW_0 {
                uVersion: NOTIFYICON_VERSION_4,
            },
            ..Default::default()
        };
        with(&mut icon);
        // SAFETY: the structure says how large it is and outlives the call.
        unsafe { Shell_NotifyIconW(what, &icon) }.as_bool()
    }

    /// Puts the icon there. Right after signing in the taskbar may not be
    /// ready, so this is tried again with the next news.
    fn add(&mut self) {
        let flags = NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP;
        let tip = self.tip.clone();
        self.added = self.tell(NIM_ADD, flags, |icon| fill(&mut icon.szTip, &tip));
        if self.added {
            self.tell(NIM_SETVERSION, NOTIFY_ICON_DATA_FLAGS(0), |_| {});
        }
    }

    /// Takes in what the service said. False if this person may not use it.
    fn look(&mut self) -> bool {
        self.data.pump();
        if self.data.link == Link::Denied {
            // Somebody else set NetSnitch up. This would be an icon for nothing.
            return false;
        }
        if !self.added {
            self.add();
        }
        let now = Clock::System.now();
        let since = self.data.status.as_ref();
        let cal = Calendar {
            since: since.map_or_else(|| time::seconds(&now), |s| s.recording_since),
            first_weekday: win::first_weekday(),
            now,
        };
        let notes = self.watch.look(&mut self.data, &cal);
        if self
            .quiet_until
            .is_some_and(|until| Instant::now() >= until)
        {
            self.quiet_until = None;
        }
        if !notes.is_empty() && self.quiet_until.is_none() {
            // The window may have changed them since.
            let prefs = Prefs::load();
            let minds = |note: &Note| {
                let app = note.opens.app.filter(|_| note.kind == Kind::Unusual);
                app.is_none_or(|app| prefs.minds(app))
            };
            let wanted = notes
                .into_iter()
                .filter(|note| prefs.wants(note.kind) && minds(note));
            self.waiting.extend(wanted);
        }
        self.show_next();
        self.refresh_tip(&cal);
        self.data.flush();
        true
    }

    fn show_next(&mut self) {
        let busy = self.shown_at.is_some_and(|at| at.elapsed() < NOTE_TIME);
        if busy || !self.added {
            return;
        }
        self.shown_at = None;
        if self.waiting.is_empty() || !takes_notifications() {
            return;
        }
        let Some(note) = self.waiting.pop_front() else {
            return;
        };
        self.shown_at = Some(Instant::now());
        self.latest = note.opens;
        self.tell(NIM_MODIFY, NIF_INFO, |icon| {
            fill(&mut icon.szInfoTitle, &note.title);
            fill(&mut icon.szInfo, &note.text);
            icon.dwInfoFlags = NIIF_USER | NIIF_LARGE_ICON | NIIF_RESPECT_QUIET_TIME;
        });
    }

    /// Every change of the text wakes the taskbar, so it only keeps up while
    /// the pointer is there.
    fn refresh_tip(&mut self, cal: &Calendar) {
        let within = |at: Option<Instant>, seconds| {
            at.is_some_and(|at| at.elapsed() < Duration::from_secs(seconds))
        };
        if within(self.tip_at, 30) && !within(self.hovered, 10) {
            return;
        }
        self.tip_at = Some(Instant::now());
        let tip = self.describe(cal);
        if tip == self.tip {
            return;
        }
        self.tell(NIM_MODIFY, NIF_TIP | NIF_SHOWTIP, |icon| {
            fill(&mut icon.szTip, &tip);
        });
        self.tip = tip;
    }

    fn describe(&mut self, cal: &Calendar) -> String {
        let mut lines = vec!["NetSnitch".to_owned()];
        let recording = self.data.status.as_ref().map(|s| s.capture_error.is_none());
        match (&self.data.link, recording) {
            (Link::Online, Some(true)) => {
                let tick = self.data.ticks.back();
                let (down, up) = tick.map_or((0.0, 0.0), |tick| {
                    format::scaled(tick.total.internet, tick.interval_ms)
                });
                lines.push(format!("↓ {}   ↑ {}", format::rate(down), format::rate(up)));
                let request = Request::Series {
                    edges: time::day_edges(&cal.now, 1),
                    app: None,
                    network: None,
                };
                let today = self.data.get(request, Duration::from_secs(5));
                if let Some(Response::Series(rows)) = today.as_deref() {
                    let used = rows.iter().map(|row| row.internet.total()).sum();
                    lines.push(format!("Today: {}", format::bytes(used)));
                }
            }
            (Link::Connecting, _) | (Link::Online, None) => {}
            (Link::WrongVersion, _) => lines.push("Needs to be updated".into()),
            _ => lines.push("Usage is not being recorded".into()),
        }
        if self.quiet_until.is_some() {
            lines.push("Notifications are paused".into());
        }
        lines.join("\n")
    }

    /// Something happened to the icon. False if it is to go away.
    fn touched(&mut self, message: &Message) -> bool {
        match message.lparam as u32 & 0xffff {
            NIN_SELECT | NIN_KEYSELECT => hidden::open(Opens::default(), self.demo),
            WM_CONTEXTMENU => {
                let at = |shift: u32| i32::from((message.wparam >> shift) as u16 as i16);
                return self.menu(at(0), at(16));
            }
            WM_MOUSEMOVE => self.hovered = Some(Instant::now()),
            NIN_BALLOONUSERCLICK => {
                self.shown_at = None;
                hidden::open(self.latest, self.demo);
            }
            NIN_BALLOONHIDE | NIN_BALLOONTIMEOUT => self.shown_at = None,
            _ => {}
        }
        true
    }

    fn menu(&mut self, x: i32, y: i32) -> bool {
        let quiet = if self.quiet_until.is_some() {
            "Resume notifications"
        } else {
            "Pause notifications for an hour"
        };
        // SAFETY: the menu and all texts live until it is closed again.
        let chosen = unsafe {
            let Ok(menu) = CreatePopupMenu() else {
                return true;
            };
            let _ = AppendMenuW(menu, MF_STRING, OPEN, w!("Open NetSnitch"));
            let _ = SetMenuDefaultItem(menu, OPEN as u32, 0);
            let _ = AppendMenuW(menu, MF_STRING, QUIET, &HSTRING::from(quiet));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(menu, MF_STRING, QUIT, w!("Quit"));
            // Without both of these the menu stays open when clicking elsewhere.
            let window = self.window.handle();
            let _ = SetForegroundWindow(window);
            let flags = TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON;
            let chosen = TrackPopupMenu(menu, flags, x, y, None, window, None);
            let _ = PostMessageW(
                Some(window),
                WM_NULL,
                Default::default(),
                Default::default(),
            );
            let _ = DestroyMenu(menu);
            chosen.0 as usize
        };
        match chosen {
            OPEN => hidden::open(Opens::default(), self.demo),
            QUIET => {
                self.quiet_until = match self.quiet_until {
                    Some(_) => None,
                    None => Some(Instant::now() + PAUSE),
                };
                self.waiting.clear();
                self.tip_at = None;
            }
            QUIT => return false,
            _ => {}
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_texts_are_cut_between_characters() {
        let mut field = [7u16; 6];
        fill(&mut field, "abc");
        assert_eq!(field, [97, 98, 99, 0, 0, 0]);
        fill(&mut field, "abcdefgh");
        assert_eq!(field, [97, 98, 99, 100, 101, 0]);
        // The last one takes two units and only one is left.
        fill(&mut field, "abcd😀");
        assert_eq!(field, [97, 98, 99, 100, 0, 0]);
    }
}
