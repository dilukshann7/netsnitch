//! The settings menu, and being told from outside what to show.

use std::sync::mpsc;

use super::*;
use crate::hidden::Opens;
use crate::prefs::Kind;

#[test]
fn notifications_are_chosen_one_by_one() {
    let (mut robot, _) = Robot::with_demo(false);
    robot.settle();
    robot.click("Settings");
    robot.click("New apps");
    assert!(!robot.app.prefs.wants(Kind::NewApp));
    assert!(robot.app.prefs.wants(Kind::Allowance));
    robot.click("New apps");
    assert!(robot.app.prefs.wants(Kind::NewApp));

    // It is the icon that sends them.
    robot.click("Show the NetSnitch icon");
    assert!(!robot.app.prefs.tray && !robot.enabled("New apps"));
    robot.click("New apps");
    robot.click("Show the NetSnitch icon");
    assert!(robot.app.prefs.tray && robot.app.prefs.wants(Kind::NewApp));
    assert!(robot.enabled("New apps"));
}

#[test]
fn the_window_shows_what_it_is_asked_for() {
    let (mut robot, _) = Robot::with_demo(false);
    let (ask, opened) = mpsc::channel();
    robot.app.opened = Some(opened);
    robot.settle();
    robot.app.page = Page::Rules;
    ask.send(Opens::default()).unwrap();
    robot.settle();
    assert_eq!(robot.app.page, Page::Rules, "it only comes to the front");
    ask.send(Opens::page(Page::Networks)).unwrap();
    ask.send(Opens::app(STEAM)).unwrap();
    robot.settle();
    assert_eq!(robot.app.page, Page::Apps);
    assert!(robot.find("Close details").is_some());
    // Gone since, or made up by another program.
    ask.send(Opens::app(4000)).unwrap();
    robot.settle();
    assert_eq!(robot.app.page, Page::Apps);
}
