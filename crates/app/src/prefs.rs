//! What the person chose in the settings. The window writes it, and the tray
//! reads it again whenever it matters.

use std::collections::BTreeSet;
use std::path::PathBuf;

use netsnitch_protocol::AppId;

/// What a notification is about. Each can be switched off.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    NewApp,
    Allowance,
    Vpn,
    Problem,
    Unusual,
}

impl Kind {
    pub const ALL: [Self; 5] = [
        Self::NewApp,
        Self::Unusual,
        Self::Allowance,
        Self::Vpn,
        Self::Problem,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::NewApp => "New apps",
            Self::Unusual => "Unusual usage",
            Self::Allowance => "Data allowances",
            Self::Vpn => "VPN or proxy disconnected",
            Self::Problem => "Recording or blocking problems",
        }
    }

    /// Its name in the file.
    fn key(self) -> &'static str {
        match self {
            Self::NewApp => "new-app",
            Self::Unusual => "unusual",
            Self::Allowance => "allowance",
            Self::Vpn => "vpn",
            Self::Problem => "problem",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prefs {
    /// Whether the tray icon is there, now and after signing in.
    pub tray: bool,
    quiet: BTreeSet<Kind>,
    /// Apps that may use as much as they like.
    muted: BTreeSet<AppId>,
    /// `None` keeps it all in memory, for the demo.
    file: Option<PathBuf>,
}

impl Prefs {
    pub fn load() -> Self {
        let file = folder().map(|folder| folder.join("settings"));
        let text = file.as_ref().and_then(|f| std::fs::read_to_string(f).ok());
        Self {
            file,
            // A copy that was only unpacked does not start itself unasked.
            ..Self::read(&text.unwrap_or_default(), crate::hidden::is_installed())
        }
    }

    pub fn in_memory() -> Self {
        Self::read("", true)
    }

    pub fn wants(&self, kind: Kind) -> bool {
        !self.quiet.contains(&kind)
    }

    pub fn set(&mut self, kind: Kind, on: bool) {
        if on {
            self.quiet.remove(&kind);
        } else {
            self.quiet.insert(kind);
        }
    }

    /// Whether unusual usage of this app is worth telling.
    pub fn minds(&self, app: AppId) -> bool {
        !self.muted.contains(&app)
    }

    pub fn mind(&mut self, app: AppId, on: bool) {
        if on {
            self.muted.remove(&app);
        } else {
            self.muted.insert(app);
        }
    }

    pub fn save(&self) -> std::io::Result<()> {
        let Some(file) = &self.file else {
            return Ok(());
        };
        if let Some(folder) = file.parent() {
            std::fs::create_dir_all(folder)?;
        }
        std::fs::write(file, self.write())
    }

    fn write(&self) -> String {
        let mut out = format!("tray {}\n", if self.tray { "on" } else { "off" });
        for kind in &self.quiet {
            out.push_str(&format!("quiet {}\n", kind.key()));
        }
        for app in &self.muted {
            out.push_str(&format!("mute {app}\n"));
        }
        out
    }

    fn read(text: &str, tray: bool) -> Self {
        let mut prefs = Self {
            tray,
            quiet: BTreeSet::new(),
            muted: BTreeSet::new(),
            file: None,
        };
        for line in text.lines() {
            match line.split_once(' ') {
                Some(("tray", value)) => prefs.tray = value == "on",
                Some(("quiet", key)) => {
                    prefs
                        .quiet
                        .extend(Kind::ALL.into_iter().find(|k| k.key() == key));
                }
                Some(("mute", app)) => prefs.muted.extend(app.parse::<AppId>()),
                _ => {}
            }
        }
        prefs
    }
}

/// Where the window and the tray keep what is only about this person.
pub fn folder() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")?;
    Some(PathBuf::from(base).join("NetSnitch"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choices_survive_the_round_trip() {
        let mut prefs = Prefs::read("", true);
        assert!(prefs.tray && Kind::ALL.into_iter().all(|k| prefs.wants(k)));
        assert!(!Prefs::read("", false).tray);
        prefs.tray = false;
        prefs.set(Kind::NewApp, false);
        prefs.set(Kind::Problem, false);
        prefs.set(Kind::Problem, true);
        prefs.mind(7, false);
        prefs.mind(12, false);
        prefs.mind(12, true);
        let again = Prefs::read(&prefs.write(), true);
        assert_eq!(again, prefs);
        assert!(!again.wants(Kind::NewApp) && again.wants(Kind::Problem));
        assert!(!again.minds(7) && again.minds(12));
        // From a newer version, or damaged.
        let odd = Prefs::read("sound on\n\nquiet\ntray\nmute all", true);
        assert_eq!(odd, Prefs::read("", true));
    }
}
