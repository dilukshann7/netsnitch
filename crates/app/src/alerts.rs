//! What the bell or the tray has already told: apps seen online for the first
//! time, and allowances that ran low or out. Remembered between runs.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use netsnitch_protocol::{AllowanceState, AppId, NetworkId, UnixTime};

use crate::pages::allowances::CLOSE;

/// One allowance reaching one level in one period. A changed amount counts as
/// a new allowance, so raising it brings the warnings back.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Mark {
    network: Option<NetworkId>,
    period_start: UnixTime,
    bytes: u64,
    pub percent: u8,
}

impl Mark {
    pub fn new(state: &AllowanceState, percent: u8) -> Self {
        Self {
            network: state.network,
            period_start: state.period_start,
            bytes: state.allowance.bytes,
            percent,
        }
    }

    /// The highest level an allowance has reached, if any.
    pub fn reached(state: &AllowanceState) -> Option<Self> {
        if state.is_used_up() {
            return Some(Self::new(state, 100));
        }
        let share = state.used as f64 / state.allowance.bytes.max(1) as f64;
        (share >= CLOSE).then(|| Self::new(state, 80))
    }
}

#[derive(Debug, Default, PartialEq)]
pub struct Seen {
    /// Apps first seen after this are new.
    pub apps: UnixTime,
    pub told: HashSet<Mark>,
    pub read: HashSet<Mark>,
    pub hidden: HashSet<Mark>,
    /// When an app was last said to use unusually much.
    pub unusual: HashMap<AppId, UnixTime>,
    /// `None` keeps it all in memory, for the demo.
    file: Option<PathBuf>,
}

impl Seen {
    /// The window and the tray each have a file of their own.
    pub fn load(name: &str) -> Self {
        let Some(folder) = crate::prefs::folder() else {
            return Self::default();
        };
        let file = folder.join(name);
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        Self {
            file: Some(file),
            ..Self::read(&text)
        }
    }

    /// Knows the apps up to a moment, and is not remembered. For the demo.
    pub fn since(apps: UnixTime) -> Self {
        Self {
            apps,
            ..Self::default()
        }
    }

    /// Allowances that reached a level nobody was told about yet. Reaching the
    /// top also settles the level below it.
    pub fn news(&mut self, states: &[AllowanceState]) -> Vec<(AllowanceState, u8)> {
        let mut out = Vec::new();
        for state in states {
            let Some(mark) = Mark::reached(state) else {
                continue;
            };
            if self.told.insert(mark) {
                self.told.insert(Mark::new(state, 80));
                out.push((*state, mark.percent));
            }
        }
        out
    }

    /// Losing this only repeats a message, so failures are ignored.
    pub fn save(&self) {
        let Some(file) = &self.file else { return };
        let _ = file.parent().map(std::fs::create_dir_all);
        let _ = std::fs::write(file, self.write());
    }

    fn write(&self) -> String {
        // A plain number on the first line is all that older versions know.
        let mut out = format!("{}\n", self.apps);
        for (name, marks) in [
            ("told", &self.told),
            ("read", &self.read),
            ("hidden", &self.hidden),
        ] {
            let newest = marks.iter().map(|m| m.period_start).max().unwrap_or(0);
            // Periods last a month at most; older marks have done their job.
            let recent = marks
                .iter()
                .filter(|m| m.period_start > newest - 90 * 86_400);
            for m in recent {
                let network = m.network.map_or("pc".into(), |n| n.to_string());
                let line = format!(
                    "{name} {network} {} {} {}\n",
                    m.period_start, m.bytes, m.percent
                );
                out.push_str(&line);
            }
        }
        for (app, time) in &self.unusual {
            out.push_str(&format!("unusual {app} {time}\n"));
        }
        out
    }

    fn read(text: &str) -> Self {
        let mut lines = text.lines();
        let first = lines.next().and_then(|l| l.trim().parse().ok());
        let mut seen = Self {
            apps: first.unwrap_or(0),
            ..Self::default()
        };
        for line in lines {
            let parts: Vec<_> = line.split(' ').collect();
            if let ["unusual", app, time] = parts[..]
                && let (Ok(app), Ok(time)) = (app.parse(), time.parse())
            {
                seen.unusual.insert(app, time);
            }
            let [name, network, start, bytes, percent] = parts[..] else {
                continue;
            };
            let (Ok(period_start), Ok(bytes), Ok(percent)) =
                (start.parse(), bytes.parse(), percent.parse())
            else {
                continue;
            };
            let mark = Mark {
                network: network.parse().ok(),
                period_start,
                bytes,
                percent,
            };
            match name {
                "told" => seen.told.insert(mark),
                "read" => seen.read.insert(mark),
                "hidden" => seen.hidden.insert(mark),
                _ => false,
            };
        }
        seen
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use netsnitch_protocol::{Allowance, Counted, OnceUsed, Period};

    fn state(used: u64, bytes: u64, period_start: UnixTime) -> AllowanceState {
        AllowanceState {
            network: Some(1),
            allowance: Allowance {
                bytes,
                counted: Counted::Total,
                period: Period::Day,
                once_used: OnceUsed::Warn,
                already_used: 0,
            },
            used,
            period_start,
            period_end: period_start + 86_400,
        }
    }

    #[test]
    fn each_level_is_told_once_per_period() {
        let mut seen = Seen::default();
        let mut told = |used, bytes, start| {
            let news = seen.news(&[state(used, bytes, start)]);
            news.into_iter().map(|(_, level)| level).collect::<Vec<_>>()
        };
        assert_eq!(told(79, 100, 0), []);
        assert_eq!(told(80, 100, 0), [80]);
        assert_eq!(told(95, 100, 0), []);
        assert_eq!(told(100, 100, 0), [100]);
        assert_eq!(told(120, 100, 0), []);
        assert_eq!(told(130, 150, 0), [80], "raised");
        assert_eq!(told(100, 100, 86_400), [100], "straight past 80");
        assert_eq!(told(90, 100, 86_400), []);
    }

    #[test]
    fn it_is_remembered_between_runs() {
        let mut seen = Seen {
            apps: 1_766_000_000,
            ..Seen::default()
        };
        seen.news(&[state(100, 100, 86_400)]);
        seen.read.insert(Mark::new(&state(0, 50, 0), 80));
        seen.hidden.insert(Mark {
            network: None,
            ..Mark::new(&state(0, 50, 0), 100)
        });
        seen.unusual = [(3, 1_766_000_100), (9, 5)].into();
        assert_eq!(Seen::read(&seen.write()), seen);
        // What versions before this one left behind.
        assert_eq!(Seen::read("1766000000").apps, 1_766_000_000);
        assert_eq!(Seen::read("junk\nmore junk"), Seen::default());
    }
}
