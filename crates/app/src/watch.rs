//! What is worth a notification while nobody looks at the window. The tray
//! feeds this everything it hears from the service, once a second.

use std::collections::HashMap;

use netsnitch_protocol::{AllowanceState, AppId, AppInfo, LimiterState, OnceUsed, UnixTime};

use crate::alerts::Seen;
use crate::app::Page;
use crate::data::{Data, Link};
use crate::hidden::Opens;
use crate::prefs::Kind;
use crate::timeframe::Calendar;
use crate::{allowance, explain, format};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Note {
    pub kind: Kind,
    pub title: String,
    pub text: String,
    /// What a click on it shows.
    pub opens: Opens,
}

/// A VPN that reconnects at once is not news. This also gathers the programs
/// one VPN consists of.
const VPN_PATIENCE: i64 = 5;
/// The service restarts itself a few seconds after a crash.
const SERVICE_PATIENCE: i64 = 30;
const PATIENCE: i64 = 10;
/// Trouble that comes and goes is told once in this long.
const REPEAT: i64 = 3600;
/// Apps that turn up shortly after one another share a notification.
const APPS_TOGETHER: i64 = 60;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Trouble {
    Service,
    Recording,
    Blocking,
    Limits,
}

pub struct Watch {
    /// What was told before, also in earlier runs.
    seen: Seen,
    fresh: Vec<AppId>,
    apps_told: UnixTime,
    /// `None` until the first look, which finds nothing to be new or gone.
    vpns: Option<Vec<String>>,
    gone: Vec<String>,
    gone_since: UnixTime,
    troubles: HashMap<Trouble, UnixTime>,
    troubles_told: HashMap<Trouble, UnixTime>,
    /// The service has answered at least once.
    met: bool,
}

impl Watch {
    pub fn new(seen: Seen) -> Self {
        Self {
            seen,
            fresh: Vec::new(),
            apps_told: 0,
            vpns: None,
            gone: Vec::new(),
            gone_since: 0,
            troubles: HashMap::new(),
            troubles_told: HashMap::new(),
            met: false,
        }
    }

    /// Everything that became news since the last call.
    pub fn look(&mut self, data: &Data, cal: &Calendar) -> Vec<Note> {
        let now = crate::time::seconds(&cal.now);
        let mut notes = self.trouble(data, now);
        if data.link == Link::Online && data.loaded {
            notes.extend(self.vpn(data, now));
            notes.extend(self.allowances(data, cal));
            notes.extend(self.apps(data, now));
        }
        notes
    }

    fn apps(&mut self, data: &Data, now: UnixTime) -> Option<Note> {
        let newest = data.catalog.apps.iter().map(|a| a.first_seen).max()?;
        let told = self.seen.apps;
        if told == 0 {
            // The first run. Everything before it is old news.
            self.seen.apps = newest.max(now);
            self.seen.save();
        } else if newest > told {
            let since = data.status.as_ref().map_or(0, |s| s.recording_since);
            // Everything is new on the first day, which says nothing.
            let new = |a: &&AppInfo| a.first_seen > told && a.first_seen > since + 3600;
            self.fresh
                .extend(data.catalog.apps.iter().filter(new).map(|a| a.id));
            self.seen.apps = newest;
            self.seen.save();
        }
        // Not longer than that if the clock was set back.
        if self.fresh.is_empty() || (0..APPS_TOGETHER).contains(&(now - self.apps_told)) {
            return None;
        }
        self.apps_told = now;
        let fresh = std::mem::take(&mut self.fresh);
        let names: Vec<_> = fresh.iter().map(|id| data.app_name(*id)).collect();
        let (title, text, opens) = match fresh[..] {
            [app] => {
                let path = data.app(app).map_or("", |a| &a.path);
                let title = format!("New app online: {}", names[0]);
                let text = format!("{path} used the network for the first time.");
                (title, text, Opens::app(app))
            }
            _ => {
                let title = format!("{} new apps online", fresh.len());
                let text = format!("{} used the network for the first time.", list(&names));
                (title, text, Opens::page(Page::Apps))
            }
        };
        Some(Note {
            kind: Kind::NewApp,
            title,
            text,
            opens,
        })
    }

    fn allowances(&mut self, data: &Data, cal: &Calendar) -> Vec<Note> {
        let news = self.seen.news(data.allowances());
        if news.is_empty() {
            return Vec::new();
        }
        self.seen.save();
        news.iter()
            .map(|(state, percent)| Note {
                kind: Kind::Allowance,
                title: if *percent == 100 {
                    "Data allowance used up".into()
                } else {
                    "Data allowance nearly used up".into()
                },
                text: allowance_text(data, state, cal),
                opens: Opens::page(Page::Rules),
            })
            .collect()
    }

    fn vpn(&mut self, data: &Data, now: UnixTime) -> Option<Note> {
        let current = data.vpns();
        for name in self.vpns.iter().flatten() {
            if !current.contains(name) && !self.gone.contains(name) {
                self.gone.push(name.clone());
                self.gone_since = now;
            }
        }
        self.gone.retain(|name| !current.contains(name));
        let settled = !(0..VPN_PATIENCE).contains(&(now - self.gone_since));
        let note = (!self.gone.is_empty() && settled).then(|| {
            let gone = std::mem::take(&mut self.gone);
            let next = if !current.is_empty() {
                format!("{} is still connected.", list(&current))
            } else if data.catalog.vpn_only {
                "Nothing gets online until a VPN or proxy is connected again.".into()
            } else {
                "Apps now go online without it.".into()
            };
            Note {
                kind: Kind::Vpn,
                title: "VPN or proxy disconnected".into(),
                text: format!("Not connected any more: {}. {next}", list(&gone)),
                opens: Opens::page(Page::Networks),
            }
        });
        self.vpns = Some(current);
        note
    }

    fn trouble(&mut self, data: &Data, now: UnixTime) -> Vec<Note> {
        let mut found: Vec<(Trouble, &str, String)> = Vec::new();
        match (&data.link, &data.status) {
            (Link::Online, Some(status)) => {
                self.met = true;
                if let Some(error) = &status.capture_error {
                    let title = "Usage is not being recorded";
                    found.push((Trouble::Recording, title, error.clone()));
                }
                if let Some(error) = &status.block_error {
                    found.push((Trouble::Blocking, "Blocking is not working", error.clone()));
                }
                if let LimiterState::Failed(error) = &status.limiter {
                    let title = "Speed limits are not working";
                    found.push((Trouble::Limits, title, error.clone()));
                }
            }
            // Before it ever answered, there may be nothing set up yet.
            (Link::NotRunning | Link::Lost(_), _) if self.met => {
                let title = "Usage is not being recorded";
                let text = "NetSnitch's recording service has stopped.";
                found.push((Trouble::Service, title, text.into()));
            }
            // Nothing is known at the moment, so nothing changes.
            _ => return Vec::new(),
        }
        self.troubles
            .retain(|trouble, _| found.iter().any(|(t, ..)| t == trouble));
        let mut notes = Vec::new();
        for (trouble, title, text) in found {
            let since = *self.troubles.entry(trouble).or_insert(now);
            let patience = match trouble {
                Trouble::Service => SERVICE_PATIENCE,
                _ => PATIENCE,
            };
            let told = self.troubles_told.get(&trouble);
            // Still the same as when it was told, or back within the hour.
            let old = told.is_some_and(|told| *told >= since || now - told < REPEAT);
            if now - since < patience || old {
                continue;
            }
            self.troubles_told.insert(trouble, now);
            notes.push(Note {
                kind: Kind::Problem,
                title: title.into(),
                text: format::sentence(&text),
                opens: Opens::page(Page::Overview),
            });
        }
        notes
    }
}

/// How much is left, or what happens now that nothing is.
fn allowance_text(data: &Data, state: &AllowanceState, cal: &Calendar) -> String {
    let holder = explain::holder(data, state.network);
    let whole = format::bytes(state.allowance.bytes);
    let again = allowance::starts_over(state.period_end, cal);
    if !state.is_used_up() {
        let left = state.allowance.bytes.saturating_sub(state.used);
        let left = format::bytes(left);
        return format!("{holder} has {left} of {whole} left. It starts over {again}.");
    }
    let what = match state.allowance.once_used {
        OnceUsed::Warn => return format!("{holder} used all {whole}. It starts over {again}."),
        OnceUsed::Block => "The internet is blocked".into(),
        OnceUsed::Slow {
            down_limit,
            up_limit,
        } => format!("Slowed down to {}", allowance::limits(down_limit, up_limit)),
    };
    format!("{holder} used all {whole}. {what} until it starts over {again}.")
}

/// `A`, `A and B`, or `A, B and 3 more`.
fn list(names: &[impl AsRef<str>]) -> String {
    let names: Vec<_> = names.iter().map(AsRef::as_ref).collect();
    match names[..] {
        [] => String::new(),
        [one] => one.to_owned(),
        [one, two] => format!("{one} and {two}"),
        [one, two, three] => format!("{one}, {two} and {three}"),
        [one, two, ..] => format!("{one}, {two} and {} more", names.len() - 2),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::Demo;
    use crate::time::Clock;
    use netsnitch_protocol::{Allowance, Catalog, Counted, Period, Request, Response, Status};

    const START: UnixTime = 1_766_740_000;

    /// What the service says, to be changed between two looks.
    struct Stage {
        data: Data,
        status: Status,
        catalog: Catalog,
        now: UnixTime,
        watch: Watch,
    }

    impl Stage {
        fn new() -> Self {
            let clock = Clock::Fixed("2026-12-26T14:42:10[Asia/Colombo]".parse().unwrap());
            let mut demo = Demo::new(clock);
            let mut ask = |request| crate::data::Backend::request(&mut demo, &request).unwrap();
            let Response::Live { mut status, .. } = ask(Request::Live { after: 0 }) else {
                panic!("not what was asked for");
            };
            let Response::Catalog(mut catalog) = ask(Request::Catalog) else {
                panic!("not what was asked for");
            };
            status.allowances.clear();
            status.recording_since = START - 90 * 86_400;
            for app in &mut catalog.apps {
                app.first_seen = START - 86_400;
            }
            Self {
                data: Data::unconnected(),
                status,
                catalog,
                now: START,
                watch: Watch::new(Seen::default()),
            }
        }

        /// The titles of what is told `seconds` later.
        fn after(&mut self, seconds: i64) -> Vec<String> {
            self.notes(seconds).into_iter().map(|n| n.title).collect()
        }

        fn notes(&mut self, seconds: i64) -> Vec<Note> {
            self.now += seconds;
            self.data
                .show(Link::Online, self.status.clone(), self.catalog.clone());
            self.look()
        }

        fn look(&mut self) -> Vec<Note> {
            let zone = jiff::tz::TimeZone::UTC;
            let cal = Calendar {
                now: crate::time::local(self.now, &zone),
                first_weekday: jiff::civil::Weekday::Monday,
                since: self.status.recording_since,
            };
            self.watch.look(&self.data, &cal)
        }

        fn add_app(&mut self, id: AppId, name: &str) {
            let mut app = self.catalog.apps[2].clone();
            (app.id, app.name, app.first_seen) = (id, name.into(), self.now);
            app.path = format!(r"C:\{name}.exe");
            self.catalog.apps.push(app);
        }
    }

    #[test]
    fn only_apps_that_turn_up_later_are_new() {
        let mut stage = Stage::new();
        assert_eq!(stage.after(0), [""; 0]);
        stage.now += 100;
        stage.add_app(50, "Game");
        let notes = stage.notes(1);
        assert_eq!(notes[0].title, "New app online: Game");
        assert_eq!(notes[0].opens, Opens::app(50));
        assert!(notes[0].text.starts_with(r"C:\Game.exe "));
        // Those right after it wait for each other.
        for (id, name) in [(51, "A"), (52, "B")] {
            stage.add_app(id, name);
            assert_eq!(stage.after(20), [""; 0]);
        }
        let notes = stage.notes(20);
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].title, "2 new apps online");
        assert_eq!(
            notes[0].text,
            "A and B used the network for the first time."
        );
        assert_eq!(stage.after(500), [""; 0]);
        // Known from an earlier run.
        let seen = std::mem::take(&mut stage.watch.seen);
        stage.watch = Watch::new(seen);
        assert_eq!(stage.after(1), [""; 0]);
        stage.add_app(53, "C");
        assert_eq!(stage.after(1), ["New app online: C"]);
    }

    #[test]
    fn nothing_is_new_in_the_first_hour() {
        let mut stage = Stage::new();
        stage.status.recording_since = START;
        stage.after(0);
        stage.now += 600;
        stage.add_app(50, "Browser");
        assert_eq!(stage.after(1), [""; 0]);
        stage.now += 3600;
        stage.add_app(51, "Game");
        assert_eq!(stage.after(1), ["New app online: Game"]);
    }

    #[test]
    fn a_vpn_that_stays_away_is_missed() {
        let mut stage = Stage::new();
        let whole = stage.catalog.clone();
        assert_eq!(stage.after(0), [""; 0]);
        // Only for a moment.
        stage.catalog.active.retain(|n| n.id != 2);
        assert_eq!(stage.after(1), [""; 0]);
        stage.catalog = whole.clone();
        assert_eq!(stage.after(3), [""; 0]);
        assert_eq!(stage.after(60), [""; 0]);
        // Its parts end one after the other.
        stage.catalog.proxies.clear();
        assert_eq!(stage.after(1), [""; 0]);
        stage.catalog.active.retain(|n| n.id != 2);
        assert_eq!(stage.after(4), [""; 0]);
        assert_eq!(stage.after(4), [""; 0]);
        let notes = stage.notes(1);
        assert_eq!(notes.len(), 1);
        let expected =
            "Not connected any more: v2ray and Office VPN. Apps now go online without it.";
        assert_eq!(notes[0].text, expected);
        assert_eq!(stage.after(60), [""; 0], "once is enough");

        stage.catalog = whole;
        stage.after(1);
        stage.catalog.vpn_only = true;
        stage.catalog.proxies.clear();
        stage.after(1);
        let notes = stage.notes(10);
        assert!(notes[0].text.ends_with("Office VPN is still connected."));
        stage.catalog.active.retain(|n| n.id != 2);
        stage.after(1);
        assert!(stage.notes(10)[0].text.contains("Nothing gets online"));
    }

    #[test]
    fn allowances_say_what_happens_next() {
        let mut stage = Stage::new();
        stage.after(0);
        let mut state = AllowanceState {
            network: None,
            allowance: Allowance {
                bytes: 10 << 30,
                counted: Counted::Total,
                period: Period::Month { day: 1 },
                once_used: OnceUsed::Block,
                already_used: 0,
            },
            used: 9 << 30,
            period_start: START - 10 * 86_400,
            period_end: START + 5 * 86_400,
        };
        stage.status.allowances = vec![state];
        let notes = stage.notes(1);
        assert_eq!(notes[0].title, "Data allowance nearly used up");
        let expected =
            "The whole PC has 1.00 GB of 10.0 GB left. It starts over in 5 days, on Dec 31.";
        assert_eq!(notes[0].text, expected);
        assert_eq!(stage.after(1), [""; 0]);
        state.used = 10 << 30;
        stage.status.allowances = vec![state];
        let notes = stage.notes(1);
        assert_eq!(notes[0].title, "Data allowance used up");
        assert!(notes[0].text.contains("The internet is blocked until"));
    }

    #[test]
    fn trouble_is_told_once_it_lasts() {
        let mut stage = Stage::new();
        stage.after(0);
        stage.status.capture_error = Some("could not record: access denied".into());
        assert_eq!(stage.after(1), [""; 0]);
        assert_eq!(stage.after(9), [""; 0]);
        assert_eq!(stage.after(1), ["Usage is not being recorded"]);
        assert_eq!(stage.after(7200), [""; 0], "it is still the same");
        stage.status.capture_error = None;
        stage.after(1);
        stage.status.capture_error = Some("again".into());
        assert_eq!(stage.after(1), [""; 0]);
        assert_eq!(stage.after(60), ["Usage is not being recorded"]);
        // Coming and going, it is not worth repeating.
        stage.status.capture_error = None;
        stage.after(1);
        stage.status.capture_error = Some("again".into());
        stage.after(1);
        assert_eq!(stage.after(60), [""; 0]);
        assert_eq!(stage.after(3600), ["Usage is not being recorded"]);
    }

    #[test]
    fn a_service_that_stops_is_missed_but_not_one_that_never_ran() {
        let mut stage = Stage::new();
        stage.data.link = Link::NotRunning;
        stage.look();
        stage.now += 600;
        assert_eq!(stage.look(), []);
        stage.after(1);
        stage.data.link = Link::Lost("gone".into());
        assert_eq!(stage.look(), []);
        // Each attempt to reconnect is in between.
        stage.now += 20;
        stage.data.link = Link::Connecting;
        assert_eq!(stage.look(), []);
        stage.now += 10;
        stage.data.link = Link::NotRunning;
        let notes = stage.look();
        assert_eq!(notes.len(), 1);
        assert!(notes[0].text.contains("has stopped"));
        assert_eq!(notes[0].kind, Kind::Problem);
    }
}
