//! App groups, driven like a person would.

use netsnitch_protocol::{AppGroupId, Dimension, Filter, Schedule};

use super::rules::{blocked, demo, open};
use super::*;

const GAMES: AppGroupId = 1;
const UPDATES: AppGroupId = 2;
const SPOTIFY: AppId = 4;
const DISCORD: AppId = 8;
const DELIVERY: AppId = 10;

fn group(id: AppGroupId) -> Target {
    Target {
        subject: Subject::Group(id),
        network: None,
    }
}

fn save(id: Option<AppGroupId>, name: &str, members: &[AppId]) -> Request {
    Request::SaveGroup {
        id,
        name: name.into(),
        members: members.to_vec(),
    }
}

/// The names of all groups and their members, as the window knows them.
fn groups(robot: &Robot) -> Vec<(String, Vec<AppId>)> {
    let groups = robot.app.data().catalog.groups.iter();
    groups
        .map(|g| (g.name.clone(), g.members.clone()))
        .collect()
}

#[test]
fn a_group_is_put_together_and_changed() {
    let (mut robot, saved) = open(Page::Rules, demo());
    robot.click("New group");
    robot.settle();
    robot.click("Member Google Chrome");
    assert!(!robot.enabled("Save"), "it has no name");
    robot.fill("Group name", "  gAMES ");
    assert!(!robot.enabled("Save"), "that name is taken");
    robot.fill("Group name", &"x".repeat(61));
    assert!(!robot.enabled("Save"), "that name is too long");
    robot.fill("Group name", " Music  and web ");
    robot.fill("Search members", "spot");
    assert!(robot.find("Member Google Chrome").is_none());
    robot.click("Member Spotify");
    assert!(robot.enabled("Save"));
    robot.click("Save");
    let expected = save(None, "Music and web", &[3, SPOTIFY]);
    assert_eq!(robot.wait_for(&saved, 1), expected);
    assert!(robot.app.dialog.is_none(), "it closes once saved");
    assert!(robot.find("Group Music and web created").is_some());

    robot.scroll_to("Edit group Music and web");
    robot.click("Edit group Music and web");
    robot.settle();
    assert!(!robot.enabled("Save"), "nothing changed yet");
    robot.click("Member Google Chrome");
    robot.fill("Group name", "Music");
    robot.click("Save");
    let expected = save(Some(3), "Music", &[SPOTIFY]);
    assert_eq!(robot.wait_for(&saved, 2), expected);
    robot.click_last("Undo");
    let expected = save(Some(3), "Music and web", &[3, SPOTIFY]);
    assert_eq!(robot.wait_for(&saved, 3), expected);
}

#[test]
fn a_new_group_can_be_undone() {
    let (mut robot, saved) = open(Page::Rules, demo());
    robot.click("New group");
    robot.settle();
    robot.click("Member Google Chrome");
    robot.fill("Group name", "Web");
    robot.click("Save");
    robot.wait_for(&saved, 1);
    robot.click("Undo");
    // The id is one that only the service knew.
    assert_eq!(robot.wait_for(&saved, 2), Request::RemoveGroup(3));
    assert_eq!(groups(&robot).len(), 2);
}

#[test]
fn a_deleted_group_comes_back_with_its_rules() {
    let mut demo = demo();
    let limit = Rule {
        down_limit: Some(1 << 20),
        ..Rule::default()
    };
    let at_home = Target {
        network: Some(1),
        ..group(GAMES)
    };
    demo.rules.push((always(at_home), limit));
    let (mut robot, saved) = open(Page::Rules, demo);
    let before = groups(&robot);
    robot.scroll_to("Delete group Games");
    robot.click("Delete group Games");
    robot.settle();
    assert!(saved.lock().unwrap().is_empty(), "it asks first");
    robot.click("Delete");
    assert_eq!(robot.wait_for(&saved, 1), Request::RemoveGroup(GAMES));
    assert!(robot.find("Group Games and its 2 rules deleted").is_some());
    let about_games = |robot: &Robot, id| {
        let rules = robot.app.data().catalog.rules.iter();
        let own = rules.filter(|(k, _)| k.target.subject == Subject::Group(id));
        let mut own: Vec<_> = own
            .map(|(k, r)| (k.target.network, k.schedule, *r))
            .collect();
        own.sort_by_key(|(network, ..)| *network);
        own
    };
    assert!(about_games(&robot, GAMES).is_empty());

    robot.click("Undo");
    robot.wait_for(&saved, 4);
    assert!(robot.find("Group Games is back with its 2 rules").is_some());
    let sent = saved.lock().unwrap().clone();
    assert_eq!(sent[1], save(None, "Games", &[STEAM, DISCORD]));
    assert_eq!(groups(&robot), before);
    // Under its new id, not the one it had.
    assert!(about_games(&robot, GAMES).is_empty());
    let office_hours = Schedule {
        days: 0b001_1111,
        from: 9 * 60,
        to: 17 * 60,
    };
    let expected = [
        (None, Some(office_hours), blocked()),
        (Some(1), None, limit),
    ];
    assert_eq!(about_games(&robot, 3), expected);
    robot.click("Undo");
    assert_eq!(robot.wait_for(&saved, 5), Request::RemoveGroup(3));
}

#[test]
fn a_group_without_rules_is_deleted_at_once() {
    let mut demo = demo();
    demo.rules.clear();
    let (mut robot, saved) = open(Page::Rules, demo);
    robot.scroll_to("Delete group Updates");
    robot.click("Delete group Updates");
    assert_eq!(robot.wait_for(&saved, 1), Request::RemoveGroup(UPDATES));
    assert!(robot.find("Group Updates deleted").is_some());
    robot.click("Undo");
    let back = save(None, "Updates", &[WINDOWS_UPDATE, DELIVERY, PRINTER]);
    assert_eq!(robot.wait_for(&saved, 2), back);
}

#[test]
fn a_restore_that_is_refused_midway_says_so() {
    /// Takes groups but no rules.
    struct NoRules(Demo);
    impl Backend for NoRules {
        fn request(&mut self, request: &Request) -> io::Result<Response> {
            if matches!(request, Request::SetRule { .. }) {
                return Err(io::Error::other("the disk is full"));
            }
            self.0.request(request)
        }
    }
    let demo = demo();
    let connect = move || Ok(Box::new(NoRules(demo.clone())) as Box<dyn Backend>);
    let mut robot = Robot::new(Arc::new(connect));
    robot.app.page = Page::Rules;
    robot.settle();
    robot.scroll_to("Delete group Games");
    robot.click("Delete group Games");
    robot.settle();
    robot.click("Delete");
    robot.settle();
    robot.click("Undo");
    let text = "Not all of it was saved: the disk is full";
    robot.until("the refusal", |r| r.find(text).is_some());
    assert!(robot.find("Edit group Games").is_some(), "that much worked");
}

#[test]
fn a_rule_for_a_group_reaches_its_apps() {
    let (mut robot, saved) = open(Page::Rules, demo());
    robot.click("Add rule");
    robot.settle();
    robot.click("Rule app");
    robot.fill("Search for an app", "games");
    robot.click("Choose group Games");
    robot.settle();
    robot.click("Block");
    robot.click("Save");
    let expected = changes::set_rule(always(group(GAMES)), blocked());
    assert_eq!(robot.wait_for(&saved, 1), expected);

    robot.app.page = Page::Apps;
    robot.app.apps.open(STEAM);
    robot.settle();
    assert!(robot.find("Blocked: rule for the group Games.").is_some());
    let verdict = |robot: &Robot, app| robot.app.data().verdict(app).blocked.is_some();
    assert!(verdict(&robot, STEAM) && verdict(&robot, DISCORD));
    assert!(!verdict(&robot, SPOTIFY));
    // An app is more precise than its group.
    robot.click("Allow anyway");
    let Request::SetRule { key, rule, .. } = robot.wait_for(&saved, 2) else {
        panic!("something else was changed");
    };
    assert_eq!(key, always(Target::app(STEAM)));
    assert_eq!(rule.access, Access::Allowed);
    assert!(!verdict(&robot, STEAM) && verdict(&robot, DISCORD));
    let told = robot.labels("Still gets through");
    assert_eq!(
        told,
        ["Still gets through, although the group Games is blocked."]
    );
}

#[test]
fn members_that_cannot_be_blocked_are_left_out() {
    let mut demo = demo();
    demo.rules.clear();
    let (mut robot, saved) = open(Page::Rules, demo);
    robot.scroll_to("Limit or block Updates");
    robot.click("Limit or block Updates");
    robot.settle();
    robot.click("Block");
    let left_out = "Windows Update and 1 more cannot be blocked and are left out.";
    assert!(robot.find(left_out).is_some());
    robot.click("Limit download");
    let both = format!("Its 3 apps share the limit. {left_out}");
    assert!(robot.find(&both).is_some());
    robot.click("Save");
    robot.wait_for(&saved, 1);
    let verdict = |app| robot.app.data().verdict(app);
    assert!(verdict(PRINTER).blocked.is_some());
    assert!(verdict(WINDOWS_UPDATE).blocked.is_none());
    assert_eq!(verdict(WINDOWS_UPDATE).limits.len(), 1, "limits still hold");
}

#[test]
fn of_overlapping_groups_the_block_wins() {
    let mut demo = demo();
    demo.rules.clear();
    let friends = demo.add_group("Friends", &[STEAM, SPOTIFY]);
    let allowed = Rule {
        access: Access::Allowed,
        ..Rule::default()
    };
    demo.rules.push((always(group(friends)), allowed));
    demo.rules.push((always(group(GAMES)), blocked()));
    demo.rules.push((always(Target::EVERYTHING), blocked()));
    let (mut robot, _) = open(Page::Apps, demo);
    robot.app.apps.open(STEAM);
    robot.settle();
    assert!(robot.find("Blocked: rule for the group Games.").is_some());
    robot.app.apps.open(SPOTIFY);
    robot.settle();
    assert_eq!(robot.app.data().verdict(SPOTIFY).blocked, None);
}

#[test]
fn an_app_joins_and_leaves_groups_from_its_details() {
    let (mut robot, saved) = open(Page::Apps, demo());
    robot.app.apps.open(STEAM);
    robot.settle();
    robot.scroll_to("Remove Steam from Games");
    robot.click("Add to a group");
    assert!(robot.find("Games").is_none(), "it is in that one already");
    robot.click("Updates");
    let all = [STEAM, WINDOWS_UPDATE, DELIVERY, PRINTER];
    assert_eq!(
        robot.wait_for(&saved, 1),
        save(Some(UPDATES), "Updates", &all)
    );
    assert!(robot.find("Steam is now in Updates").is_some());
    robot.click("Remove Steam from Games");
    let expected = save(Some(GAMES), "Games", &[DISCORD]);
    assert_eq!(robot.wait_for(&saved, 2), expected);
    assert!(robot.find("Steam is no longer in Games").is_some());
    robot.click_last("Undo");
    let expected = save(Some(GAMES), "Games", &[STEAM, DISCORD]);
    assert_eq!(robot.wait_for(&saved, 3), expected);
    // A new group starts with this app in it.
    robot.click("Add to a group");
    robot.click("New group…");
    robot.settle();
    robot.fill("Group name", "Just this");
    robot.click("Save");
    assert_eq!(robot.wait_for(&saved, 4), save(None, "Just this", &[STEAM]));
}

#[test]
fn analytics_can_be_about_a_group() {
    let (mut robot, _) = open(Page::Rules, demo());
    robot.scroll_to("See Updates in Analytics");
    robot.click("See Updates in Analytics");
    robot.settle();
    assert_eq!(robot.app.page, Page::Analytics);
    let only_updates = Filter {
        group: Some(UPDATES),
        ..Filter::default()
    };
    assert_eq!(robot.app.analytics.filter, only_updates);
    assert_eq!(robot.app.analytics.tab, Dimension::App);
    let listed = robot.labels("Filter by ");
    assert!(listed.iter().any(|l| l.contains("Windows Update")));
    assert!(!listed.iter().any(|l| l.contains("Chrome")), "{listed:?}");
    robot.click("Remove Group Updates");
    assert_eq!(robot.app.analytics.filter, Filter::default());

    robot.settle();
    robot.click("Route");
    robot.click("Group: Games");
    robot.settle();
    assert_eq!(robot.app.analytics.filter.group, Some(GAMES));
    // It may be deleted while something is filtered by it.
    robot.app.page = Page::Rules;
    robot.settle();
    robot.scroll_to("Delete group Games");
    robot.click("Delete group Games");
    robot.settle();
    robot.click("Delete");
    robot.settle();
    robot.app.page = Page::Analytics;
    robot.settle();
    assert_eq!(robot.app.analytics.filter, Filter::default());
}

#[test]
fn a_changed_group_is_looked_up_again() {
    let (mut robot, saved) = open(Page::Analytics, demo());
    robot.app.analytics.filter.group = Some(GAMES);
    robot.settle();
    let steam = |r: &Robot| r.labels("Filter by ").iter().any(|l| l.contains("Steam"));
    assert!(steam(&robot));
    robot.app.page = Page::Apps;
    robot.app.apps.open(STEAM);
    robot.settle();
    robot.scroll_to("Remove Steam from Games");
    robot.click("Remove Steam from Games");
    robot.wait_for(&saved, 1);
    robot.app.page = Page::Analytics;
    robot.settle();
    assert!(!steam(&robot), "the old answer is still shown");
}
