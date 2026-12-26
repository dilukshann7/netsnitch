//! What has to be known on every page: that something is cut off or slowed
//! down on purpose, and that something does not work.

use std::collections::HashSet;

use egui::{Align2, Color32, Rect, Ui, pos2, vec2};
use netsnitch_protocol::{
    Access, Allowance, AllowanceState, LimiterState, OnceUsed, Request, Target,
};

use crate::alerts::Mark;
use crate::app::{Action, Page};
use crate::data::Data;
use crate::icons::{self, Icon};
use crate::pages::rules::unblock_everything;
use crate::theme::{self, Face, Weight};
use crate::timeframe::Calendar;
use crate::widgets::{self, Look};
use crate::{allowance, explain, format, gpu, schedule};

pub struct Notice {
    /// Cuts something off right now.
    alarming: bool,
    title: String,
    detail: String,
    /// The one click that ends it.
    action: Option<(&'static str, Action)>,
    /// Set for news that may be put away until the next period.
    hide: Option<Mark>,
}

/// What a click on a notice asked for.
pub enum Clicked {
    Do(Action),
    Hide(Mark),
}

pub const HEIGHT: f32 = 42.0;
/// Bars shown at once. What is left out is a click away.
const MOST: usize = 2;

pub fn collect(data: &Data, cal: &Calendar, hidden: &HashSet<Mark>) -> Vec<Notice> {
    let Some(status) = &data.status else {
        return Vec::new();
    };
    let trouble = |title: &str, detail: &str| Notice {
        alarming: false,
        title: title.into(),
        detail: detail.into(),
        action: None,
        hide: None,
    };
    let mut out = Vec::new();
    let exceptions = match exceptions(data) {
        0 => None,
        n => Some(format::count(n, "exception", "exceptions")),
    };
    if data.current(Target::EVERYTHING).access == Access::Blocked {
        out.push(blocked(data, cal, exceptions.as_deref()));
    }
    if data.catalog.vpn_only && data.vpns().is_empty() {
        out.push(Notice {
            alarming: true,
            title: "No VPN or proxy is connected".into(),
            detail: match &exceptions {
                None => "Only VPN and proxy traffic may pass, so nothing gets online.".into(),
                Some(n) => format!("Only VPN and proxy traffic may pass, and {n}."),
            },
            action: Some((
                "Allow without VPN",
                Action::change(Request::SetVpnOnly(false)),
            )),
            hide: None,
        });
    }
    let concerns = |a: &&AllowanceState| {
        // A network that is away holds nothing back until it returns.
        a.is_used_up() && a.network.is_none_or(|n| data.active(n).is_some())
    };
    let mut spent: Vec<_> = status.allowances.iter().filter(concerns).collect();
    spent.sort_by_key(|a| (a.allowance.once_used != OnceUsed::Block, a.network));
    for state in spent {
        out.extend(
            used_up(data, state, cal).filter(|n| !n.hide.is_some_and(|m| hidden.contains(&m))),
        );
    }
    out.sort_by_key(|n| !n.alarming);

    if let Some(error) = &status.capture_error {
        out.insert(0, trouble("Usage is not being recorded", error));
    }
    if let LimiterState::Failed(error) = &status.limiter {
        out.push(trouble("Speed limits are not working", error));
    }
    if let Some(error) = &status.block_error {
        // Worse than any block that is only announced.
        out.insert(0, trouble("Blocking is not working", error));
    }
    if status.lost_events > 0 {
        let events = format::count(status.lost_events as usize, "event", "events");
        let detail = format!("Windows dropped {events} while the PC was busy");
        out.push(trouble("Usage is slightly undercounted", &detail));
    }
    out
}

/// How many rules let something through that a broader one blocks. One for a
/// network that is away lets nothing through.
pub fn exceptions(data: &Data) -> usize {
    let allowed = data.applying().iter().filter(|(target, rule)| {
        let here = target.network.is_none_or(|n| data.active(n).is_some());
        *target != Target::EVERYTHING && rule.access == Access::Allowed && here
    });
    allowed.count()
}

/// All internet is blocked, until when, and what it takes to end that.
fn blocked(data: &Data, cal: &Calendar, exceptions: Option<&str>) -> Notice {
    let everything = Target::EVERYTHING;
    let end = data.next_time(everything, &cal.now, |rule| rule.access != Access::Blocked);
    let title = match end {
        Some(end) => {
            let end = schedule::point(&end, &cal.now);
            format!("All internet is blocked until {end}")
        }
        None => "All internet is blocked".into(),
    };
    let usual = data.rule(everything).access == Access::Blocked;
    let mut timed = data.taking_over(everything);
    timed.retain(|(_, rule)| rule.access == Access::Blocked);
    let still = match exceptions {
        None => "Only the local network works.".into(),
        Some(n) => format!("Only the local network and {n} still work."),
    };
    let detail = match &timed[..] {
        [] => still,
        [(times, rule)] => {
            let times = schedule::short(*times, cal.first_weekday);
            let times = schedule::lower(&times);
            let also = if usual { "also " } else { "" };
            if rule.has_limit() {
                format!("Unblocking {also}ends the block for {times} for good, not its limits.")
            } else {
                format!("Unblocking {also}deletes the rule for {times}.")
            }
        }
        several => {
            let also = if usual { "also " } else { "" };
            let count = several.len();
            format!("Unblocking {also}ends the blocks of {count} scheduled rules for good.")
        }
    };
    Notice {
        alarming: true,
        title,
        detail,
        action: Some(("Unblock", unblock_everything(data))),
        hide: None,
    }
}

fn used_up(data: &Data, state: &AllowanceState, cal: &Calendar) -> Option<Notice> {
    let holder = explain::holder(data, state.network);
    let again = allowance::starts_over(state.period_end, cal);
    let only_warn = Action::change(Request::SetAllowance {
        network: state.network,
        allowance: Some(Allowance {
            once_used: OnceUsed::Warn,
            ..state.allowance
        }),
    });
    let place = if state.network.is_some() {
        " on it"
    } else {
        ""
    };
    let (alarming, detail, action) = match state.allowance.once_used {
        OnceUsed::Block => (
            true,
            format!("The internet is blocked{place} until it starts over {again}."),
            ("Stop blocking", only_warn),
        ),
        OnceUsed::Slow {
            down_limit,
            up_limit,
        } => {
            let limits = allowance::limits(down_limit, up_limit);
            (
                false,
                format!("Slowed down to {limits} until it starts over {again}."),
                ("Stop slowing down", only_warn),
            )
        }
        OnceUsed::Warn => (
            false,
            format!("It starts over {again}."),
            ("Edit", Action::EditAllowance(state.network)),
        ),
    };
    let hide = state.allowance.once_used == OnceUsed::Warn;
    Some(Notice {
        alarming,
        title: format!("Data allowance used up: {holder}"),
        detail,
        action: Some(action),
        hide: hide.then(|| Mark::new(state, 100)),
    })
}

/// Paints the bars from the top of `area` and returns the space they took.
pub fn show(ui: &mut Ui, area: Rect, notices: Vec<Notice>) -> (f32, Option<Clicked>) {
    let mut clicked = None;
    let mut y = area.top();
    let more = notices.len().saturating_sub(MOST);
    for (i, notice) in notices.into_iter().take(MOST).enumerate() {
        let bar = Rect::from_min_size(pos2(area.left(), y), vec2(area.width(), HEIGHT));
        let more = if i + 1 == MOST { more } else { 0 };
        clicked = clicked.or(paint(ui, bar, notice, more));
        y += HEIGHT + 8.0;
    }
    (y - area.top(), clicked)
}

fn paint(ui: &mut Ui, bar: Rect, notice: Notice, more: usize) -> Option<Clicked> {
    let (fill, border, ink) = if notice.alarming {
        (theme::BAD, Color32::TRANSPARENT, Color32::WHITE)
    } else {
        let border = Color32::from_rgb(0xf0, 0xcf, 0x9c);
        (Color32::from_rgb(0xff, 0xf3, 0xe2), border, theme::WARN)
    };
    gpu::panel(ui.painter(), bar, HEIGHT / 2.0, [fill; 2], border);
    let at = bar.left_center() + vec2(23.0, 0.0);
    let icon = Rect::from_center_size(at, vec2(18.0, 18.0));
    let mark = if notice.alarming {
        Icon::Block
    } else {
        Icon::Warning
    };
    icons::paint(ui.painter(), icon, mark, ink);

    let mut out = None;
    let mut right = bar.right() - 6.0;
    if let Some(mark) = notice.hide {
        let slot = Rect::from_min_size(pos2(right - 30.0, bar.top() + 6.0), vec2(30.0, 30.0));
        let name = "Hide until the next period";
        if widgets::icon_button(ui, slot, Icon::Close, name, Look::Bare).clicked() {
            out = Some(Clicked::Hide(mark));
        }
        right = slot.left() - 4.0;
    }
    if let Some((label, action)) = notice.action {
        let width = widgets::button_width(ui, label, None);
        let slot = Rect::from_min_size(pos2(right - width, bar.top() + 6.0), vec2(width, 30.0));
        if widgets::button(ui, slot, label, None, Look::White, true).clicked() {
            out = Some(Clicked::Do(action));
        }
        right = slot.left() - 8.0;
    }
    if more > 0 {
        let label = format!("{more} more");
        let width = widgets::button_width(ui, &label, None);
        let slot = Rect::from_min_size(pos2(right - width, bar.top() + 6.0), vec2(width, 30.0));
        // Bare text would be dark on red.
        let look = if notice.alarming {
            Look::Outline
        } else {
            Look::Bare
        };
        if widgets::button(ui, slot, &label, None, look, true).clicked() {
            out = Some(Clicked::Do(Action::Go(Page::Rules)));
        }
        right = slot.left() - 8.0;
    }
    let title = Face::new(14.0, Weight::Medium, ink);
    let body = if notice.alarming {
        theme::white(0.92)
    } else {
        theme::INK
    };
    let detail = format!("   {}", format::sentence(&notice.detail));
    let said = format!("{}. {}", notice.title, detail.trim());
    widgets::announce(ui, bar, egui::Role::Alert, &said);
    let runs = [
        (notice.title.as_str(), title),
        (detail.as_str(), theme::SMALL.color(body)),
    ];
    let at = bar.left_center() + vec2(42.0, 0.0);
    let room = right - at.x - 6.0;
    theme::runs(ui.painter(), at, Align2::LEFT_CENTER, &runs, room);
    out
}
