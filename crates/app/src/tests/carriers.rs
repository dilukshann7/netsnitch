//! Marking an app as a VPN or proxy by hand.

use super::rules::{demo, open};
use super::*;
use crate::policy::Cause;

const V2RAY: AppId = 1;
const NODE: AppId = 12;

fn mark(app: AppId, carrier: Option<bool>) -> Request {
    Request::SetCarrier { app, carrier }
}

fn is_carrier(robot: &Robot, app: AppId) -> bool {
    robot.app.data().app(app).unwrap().carrier
}

fn show(robot: &mut Robot, app: AppId) {
    robot.app.apps.open(app);
    robot.settle();
    robot.scroll_to("Automatic");
}

#[test]
fn an_app_is_marked_as_a_proxy_and_back() {
    let (mut robot, saved) = open(Page::Apps, demo());
    show(&mut robot, NODE);
    robot.click("Automatic");
    robot.settle();
    assert!(saved.lock().unwrap().is_empty(), "that is what it was");
    robot.click("Yes");
    assert_eq!(robot.wait_for(&saved, 1), mark(NODE, Some(true)));
    assert!(is_carrier(&robot, NODE));
    let told = "Node.js JavaScript Runtime counts as a VPN or proxy now";
    assert!(robot.find(told).is_some());
    robot.click("Undo");
    assert_eq!(robot.wait_for(&saved, 2), mark(NODE, None));
    assert!(!is_carrier(&robot, NODE));
}

#[test]
fn a_recognised_proxy_can_be_called_an_ordinary_app() {
    let (mut robot, saved) = open(Page::Apps, demo());
    show(&mut robot, V2RAY);
    assert!(is_carrier(&robot, V2RAY));
    robot.click("No");
    assert_eq!(robot.wait_for(&saved, 1), mark(V2RAY, Some(false)));
    assert!(!is_carrier(&robot, V2RAY));
    robot.scroll_to("Automatic");
    robot.click("Automatic");
    assert_eq!(robot.wait_for(&saved, 2), mark(V2RAY, None));
    assert!(is_carrier(&robot, V2RAY));
}

#[test]
fn vpn_only_lets_marked_programs_through_but_no_services() {
    let mut demo = demo();
    demo.vpn_only = true;
    let (mut robot, saved) = open(Page::Apps, demo);
    let blocked = |robot: &Robot, app| robot.app.data().verdict(app).blocked;
    for (count, app, expected) in [(1, STEAM, None), (2, WINDOWS_UPDATE, Some(Cause::VpnOnly))] {
        assert_eq!(blocked(&robot, app), Some(Cause::VpnOnly));
        show(&mut robot, app);
        robot.click("Yes");
        assert_eq!(robot.wait_for(&saved, count), mark(app, Some(true)));
        assert_eq!(blocked(&robot, app), expected);
    }
}
