//! Rules for certain times, with a clock that the tests move.

use jiff::Zoned;
use netsnitch_protocol::Schedule;

use super::rules::{blocked, demo, open};
use super::*;

const WEEKDAYS: u8 = 0b001_1111;
const EVERY_DAY: u8 = Schedule::EVERY_DAY;

fn times(days: u8, from: u16, to: u16) -> Schedule {
    Schedule {
        days,
        from: from / 100 * 60 + from % 100,
        to: to / 100 * 60 + to % 100,
    }
}

fn during(target: Target, schedule: Schedule) -> RuleKey {
    RuleKey {
        target,
        schedule: Some(schedule),
    }
}

fn allowed() -> Rule {
    Rule {
        access: Access::Allowed,
        ..Rule::default()
    }
}

fn down(megabytes: u64) -> Rule {
    Rule {
        down_limit: Some(megabytes << 20),
        ..Rule::default()
    }
}

type Hand = Arc<Mutex<Zoned>>;

fn moment(text: &str) -> Zoned {
    format!("2026-12-{text}[Asia/Colombo]").parse().unwrap()
}

/// A window whose clock stands still until it is moved. December 26, 2026 is
/// a Saturday.
fn open_at(now: &str, page: Page, rules: Vec<(RuleKey, Rule)>) -> (Robot, Saved, Hand) {
    let hand = Arc::new(Mutex::new(moment(now)));
    let clock = Clock::Hand(hand.clone());
    let mut demo = Demo::new(clock.clone());
    demo.rules = rules;
    let (mut robot, saved) = Robot::with_clock(demo, clock, false);
    robot.app.page = page;
    robot.settle();
    (robot, saved, hand)
}

impl Robot {
    /// Only time passes: no clicks, and no more frames than a wake-up takes.
    fn at_time(&mut self, hand: &Hand, now: &str) {
        *hand.lock().unwrap() = moment(now);
        for _ in 0..3 {
            self.frame(Vec::new());
        }
    }

    fn notice(&self) -> Option<String> {
        self.labels("All internet is blocked").into_iter().next()
    }
}

#[test]
fn a_rule_gets_days_and_times() {
    let (mut robot, saved) = open(Page::Rules, demo());
    robot.click("Add rule");
    robot.settle();
    robot.click("Rule app");
    robot.fill("Search for an app", "spot");
    robot.click("Choose Spotify");
    robot.settle();
    robot.click_in_dialog("Block");
    robot.click("At certain times");
    robot.settle();
    // From the weekdays it starts with to Monday, Wednesday and Friday.
    robot.click("Tuesday");
    robot.click("Thursday");
    robot.fill("Start time", "22:00");
    robot.fill("End time", "6");
    robot.click("Save");
    let key = during(Target::app(4), times(0b001_0101, 2200, 600));
    let expected = changes::set_rule(key, blocked());
    assert_eq!(robot.wait_for(&saved, 1), expected);
    let row = "Rule for Spotify, Mon, Wed and Fri 22:00–06:00: blocked. Starts Mon 22:00";
    robot.scroll_to(row);
}

#[test]
fn impossible_times_are_refused_and_presets_set_the_days() {
    let (mut robot, saved) = open(Page::Rules, demo());
    robot.scroll_to("Edit rule for Steam");
    robot.click("Edit rule for Steam");
    robot.settle();
    robot.click("At certain times");
    robot.settle();
    assert!(robot.enabled("Save"));
    for day in ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday"] {
        robot.click(day);
    }
    assert!(!robot.enabled("Save"), "it needs a day");
    robot.click("Weekend");
    assert!(robot.enabled("Save"));
    for wrong in ["", "25:00", "noon"] {
        robot.fill("Start time", wrong);
        assert!(!robot.enabled("Save"), "{wrong:?} was accepted");
    }
    robot.fill("Start time", "00:00");
    robot.fill("End time", "24:00");
    robot.click("Save");
    let Request::SetRule { key, replaces, .. } = robot.wait_for(&saved, 1) else {
        panic!("something else was changed");
    };
    assert_eq!(key.schedule, Some(times(0b110_0000, 0, 0)));
    assert_eq!(replaces, Some(always(Target::app(STEAM))), "it moved");
}

#[test]
fn days_begin_with_the_first_of_the_week() {
    let (mut robot, _) = open(Page::Rules, demo());
    for (first, last, start) in [
        ("Monday", "Sunday", Weekday::Monday),
        ("Sunday", "Saturday", Weekday::Sunday),
        ("Saturday", "Friday", Weekday::Saturday),
    ] {
        robot.app.first_weekday = start;
        robot.app.dialog = Some(crate::pages::dialogs::Dialog::add_times(Target::EVERYTHING));
        robot.settle();
        let left = |r: &Robot, day| r.center(day).x;
        assert!(left(&robot, first) < left(&robot, "Wednesday"));
        assert!(left(&robot, last) > left(&robot, "Wednesday"));
    }
}

#[test]
fn moving_a_rule_replaces_it_and_can_be_undone() {
    let steam = Target::app(STEAM);
    let old = during(steam, times(EVERY_DAY, 900, 1700));
    let (mut robot, saved, _) = open_at("26T14:42", Page::Rules, vec![(old, down(1))]);
    robot.click("Edit rule for Steam, every day 09:00–17:00");
    robot.settle();
    robot.fill("End time", "18:30");
    robot.click("Save");
    let new = during(steam, times(EVERY_DAY, 900, 1830));
    let moved = |key, replaces| Request::SetRule {
        key,
        rule: down(1),
        replaces: Some(replaces),
    };
    assert_eq!(robot.wait_for(&saved, 1), moved(new, old));
    assert_eq!(robot.app.data().catalog.rules, [(new, down(1))]);
    robot.click("Undo");
    assert_eq!(robot.wait_for(&saved, 2), moved(old, new));
    assert_eq!(robot.app.data().catalog.rules, [(old, down(1))]);
}

#[test]
fn moving_a_rule_onto_another_warns_first() {
    let steam = Target::app(STEAM);
    let (day, night) = (times(EVERY_DAY, 900, 1700), times(EVERY_DAY, 2200, 600));
    let rules = vec![
        (during(steam, day), down(1)),
        (during(steam, night), down(5)),
    ];
    let (mut robot, saved, _) = open_at("26T14:42", Page::Rules, rules.clone());
    robot.click("Edit rule for Steam, every day 09:00–17:00");
    robot.settle();
    robot.fill("Start time", "22:00");
    assert!(robot.find("Replace").is_none());
    robot.fill("End time", "06:00");
    let warning = "There already is a rule for Steam, every day 22:00–06:00 (limited to ↓ 5 MB/s). This replaces it.";
    assert!(robot.find(warning).is_some(), "{:?}", robot.labels("There"));
    robot.click("Replace");
    robot.wait_for(&saved, 1);
    let after = &robot.app.data().catalog.rules;
    assert_eq!(after[..], [(during(steam, night), down(1))]);
    // Both come back.
    robot.click("Undo");
    robot.wait_for(&saved, 3);
    let mut after = robot.app.data().catalog.rules.clone();
    after.sort_by_key(|(key, _)| key.schedule);
    let mut before = rules;
    before.sort_by_key(|(key, _)| key.schedule);
    assert_eq!(after, before);
}

#[test]
fn a_night_across_the_end_of_the_week_blocks_on_time() {
    let sunday_night = during(Target::EVERYTHING, times(1 << 6, 2200, 600));
    let rules = vec![(sunday_night, blocked())];
    let (mut robot, _, hand) = open_at("27T21:59:50", Page::Rules, rules);
    for _ in 0..120 {
        robot.frame(Vec::new());
    }
    assert_eq!(robot.notice(), None);
    // It sleeps until then, and not a moment longer.
    let rest = robot.rest;
    assert!(
        rest > Duration::from_secs(9) && rest < Duration::from_secs(11),
        "{rest:?}"
    );
    robot.at_time(&hand, "27T22:00:00");
    let told = robot.notice().expect("it is blocked now");
    assert!(
        told.starts_with("All internet is blocked until Mon 06:00."),
        "{told}"
    );
    robot.at_time(&hand, "28T05:59:59");
    let told = robot.notice().expect("it is still blocked");
    assert!(
        told.starts_with("All internet is blocked until 06:00."),
        "{told}"
    );
    robot.at_time(&hand, "28T06:00:00");
    assert_eq!(robot.notice(), None);
}

#[test]
fn a_schedule_causes_no_polling() {
    let night = during(Target::app(STEAM), times(EVERY_DAY, 2200, 600));
    let pages = [
        Page::Overview,
        Page::Apps,
        Page::Connections,
        Page::Networks,
        Page::Rules,
        Page::Analytics,
    ];
    let (mut robot, _, _) = open_at("26T14:42", Page::Rules, vec![(night, blocked())]);
    for _ in 0..400 {
        robot.frame(Vec::new());
    }
    let hours = robot.rest.as_secs_f64() / 3600.0;
    assert!((7.29..7.31).contains(&hours), "wakes after {hours} hours");
    for page in pages {
        robot.app.page = page;
        robot.settle();
        std::thread::sleep(Duration::from_millis(1100)); // the live line comes to rest
        for _ in 0..120 {
            robot.frame(Vec::new());
        }
        assert!(robot.rest >= Duration::from_millis(500), "{page:?}");
    }
}

#[test]
fn a_takeover_shows_on_both_rules_while_it_lasts() {
    let steam = Target::app(STEAM);
    let evening = during(steam, times(EVERY_DAY, 1700, 2100));
    let usual = Rule {
        up_limit: Some(1 << 20),
        ..down(1)
    };
    let rules = vec![(always(steam), usual), (evening, down(5))];
    let (mut robot, _, hand) = open_at("26T16:59", Page::Rules, rules);
    let rows = |r: &Robot| {
        let mut rows = r.labels("Rule for Steam");
        rows.sort();
        rows
    };
    let limits = "limited to ↓ 1 MB/s ↑ 1 MB/s";
    let quiet = [
        "Rule for Steam, every day 17:00–21:00: limited to ↓ 5 MB/s. Starts 17:00".to_owned(),
        format!("Rule for Steam: {limits}"),
    ];
    assert_eq!(rows(&robot), quiet);
    assert_eq!(robot.app.data().current(steam), usual);
    robot.at_time(&hand, "26T17:00");
    let taken = [
        "Rule for Steam, every day 17:00–21:00: limited to ↓ 5 MB/s. Active until 21:00, takes over"
            .to_owned(),
        format!("Rule for Steam: {limits}. Partly on hold until 21:00"),
    ];
    assert_eq!(rows(&robot), taken);
    let now = Rule {
        up_limit: Some(1 << 20),
        ..down(5)
    };
    assert_eq!(robot.app.data().current(steam), now);

    // The app's page edits the usual rule and says what holds instead.
    robot.app.page = Page::Apps;
    robot.app.apps.open(STEAM);
    robot.settle();
    let told =
        "Until 21:00, the rule for every day 17:00–21:00 takes over: limited to ↓ 5 MB/s ↑ 1 MB/s.";
    assert!(robot.find(told).is_some(), "{:?}", robot.labels("Until"));
    assert!(
        robot
            .find("Open rule for Steam, every day 17:00–21:00")
            .is_some()
    );
    robot.at_time(&hand, "26T21:00");
    assert!(robot.find(told).is_none());
}

#[test]
fn unblocking_ends_a_scheduled_block_for_good() {
    let office = during(Target::EVERYTHING, times(EVERY_DAY, 900, 1700));
    let (mut robot, saved, hand) = open_at("26T14:42", Page::Apps, vec![(office, blocked())]);
    let told = robot.notice().unwrap();
    assert_eq!(
        told,
        "All internet is blocked until 17:00. Unblocking deletes the rule for every day 09:00–17:00."
    );
    robot.click("Unblock");
    let expected = changes::set_rule(office, Rule::default());
    assert_eq!(robot.wait_for(&saved, 1), expected);
    assert_eq!(robot.notice(), None);
    assert!(robot.app.data().catalog.rules.is_empty());
    robot.click("Undo");
    assert_eq!(
        robot.wait_for(&saved, 2),
        changes::set_rule(office, blocked())
    );
    assert!(robot.notice().is_some());
    robot.at_time(&hand, "26T17:00");
    assert_eq!(robot.notice(), None);
}

#[test]
fn unblocking_ends_every_block_there_is() {
    let everything = Target::EVERYTHING;
    let slow = Rule {
        access: Access::Blocked,
        ..down(1)
    };
    let office = during(everything, times(EVERY_DAY, 900, 1700));
    let rules = vec![(always(everything), slow), (office, blocked())];
    let (mut robot, saved, _) = open_at("26T14:42", Page::Overview, rules.clone());
    robot.click("Unblock");
    robot.wait_for(&saved, 2);
    assert_eq!(robot.notice(), None);
    let left = &robot.app.data().catalog.rules;
    assert_eq!(left[..], [(always(everything), down(1))], "the limit stays");
    assert!(robot.find("The internet works again").is_some());
    robot.click("Undo");
    robot.wait_for(&saved, 4);
    assert!(robot.notice().is_some());
    let mut after = robot.app.data().catalog.rules.clone();
    after.sort_by_key(|(key, _)| key.schedule);
    assert_eq!(after, rules);
}

#[test]
fn hours_off_suspend_a_block_on_everything() {
    let everything = Target::EVERYTHING;
    let evening = during(everything, times(EVERY_DAY, 1700, 2100));
    let rules = vec![(always(everything), blocked()), (evening, allowed())];
    let (mut robot, _, hand) = open_at("26T14:42", Page::Rules, rules);
    let told = robot.notice().unwrap();
    assert!(
        told.starts_with("All internet is blocked until 17:00."),
        "{told}"
    );
    robot.at_time(&hand, "26T17:00");
    assert_eq!(robot.notice(), None);
    assert!(!robot.app.data().blocks_everything());
    let told =
        "Until 21:00, the rule for every day 17:00–21:00 takes over: the internet is allowed.";
    assert!(robot.find(told).is_some());
    let switch = robot.find("Block all internet").unwrap();
    assert_eq!(
        switch.toggled(),
        Some(accesskit::Toggled::True),
        "it is on otherwise"
    );
    robot.at_time(&hand, "26T21:00");
    let told = robot.notice().unwrap();
    assert!(
        told.starts_with("All internet is blocked until Sun 17:00."),
        "{told}"
    );
}

#[test]
fn the_whole_pc_can_only_be_allowed_at_certain_times() {
    let (mut robot, saved) = open(Page::Rules, demo());
    robot.click("Add rule for certain times");
    robot.settle();
    robot.click("Allow");
    robot.click("All the time");
    robot.settle();
    assert!(robot.find("Allow").is_none());
    assert!(!robot.enabled("Save"), "there is nothing left to save");
    robot.click("At certain times");
    robot.settle();
    robot.click("Allow");
    robot.fill("Start time", "17:00");
    robot.fill("End time", "21:00");
    robot.click("Save");
    let key = during(Target::EVERYTHING, times(WEEKDAYS, 1700, 2100));
    assert_eq!(robot.wait_for(&saved, 1), changes::set_rule(key, allowed()));
}

#[test]
fn what_is_blocked_changes_with_the_time() {
    let office = Schedule {
        days: EVERY_DAY,
        ..times(0, 900, 1700)
    };
    let steam = during(Target::app(STEAM), office);
    let home = during(target(None, Some(1)), office);
    let limit = down(2);
    let (mut robot, _, hand) = open_at(
        "26T16:59:59",
        Page::Apps,
        vec![(steam, blocked()), (home, limit)],
    );
    robot.app.apps.open(STEAM);
    robot.settle();
    let told = "Until 17:00, the rule for every day 09:00–17:00 applies: blocked.";
    assert!(robot.find(told).is_some());
    assert!(
        robot.find("Allow anyway").is_none(),
        "its own rule blocks it"
    );
    let data = robot.app.data();
    assert!(data.verdict(STEAM).blocked.is_some());
    assert_eq!(data.verdict(4).limits.len(), 1);
    robot.app.apps.open(4);
    robot.settle();
    let told = "Limited to ↓ 2 MB/s until 17:00: a limit shared by Home-5G.";
    assert!(robot.find(told).is_some());
    robot.app.page = Page::Networks;
    robot.settle();
    robot.scroll_to("Open rule for Home-5G, every day 09:00–17:00");
    robot.at_time(&hand, "26T17:00");
    let data = robot.app.data();
    assert!(data.verdict(STEAM).blocked.is_none());
    assert!(data.verdict(4).limits.is_empty());
}

#[test]
fn a_long_rule_dialog_scrolls_between_title_and_buttons() {
    use crate::pages::dialogs::Dialog;
    let (mut robot, _) = open(Page::Rules, demo());
    robot.size = crate::app::MIN_SIZE;
    let updates_at_work = Target {
        subject: Subject::Group(2),
        network: Some(3),
    };
    let rule = Rule {
        down_limit: Some(1 << 20),
        up_limit: Some(1 << 20),
        access: Access::Blocked,
    };
    let key = during(updates_at_work, times(0b101_0101, 2200, 600));
    let mut dialog = Dialog::edit_rule(key, rule);
    dialog.error = Some("the driver could not be loaded because it is blocked".into());
    robot.app.dialog = Some(dialog);
    robot.settle();
    let (top, bottom) = (robot.center("Close dialog").y, robot.center("Save").y);
    assert!(top > 25.0, "the top is cut off: {top}");
    assert!(bottom < robot.size.y - 25.0, "the end is cut off: {bottom}");
    // What does not fit can be reached.
    let note = robot.labels("Its 3 apps share the limit.").remove(0);
    let before = robot.center(&note).y;
    let wheel = Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0.0, -400.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
        modifiers: Modifiers::NONE,
    };
    robot.frame(vec![Event::PointerMoved(egui::pos2(520.0, 300.0)), wheel]);
    robot.settle();
    let after = robot.center(&note).y;
    assert!(after < before, "it scrolled from {before} to {after}");
    assert!(after < bottom, "it is above the buttons");
}
