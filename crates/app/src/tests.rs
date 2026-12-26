//! Drives the whole UI without a window: finds controls by their accessible
//! name, clicks and types, and checks what reaches the service.

use std::io;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui::accesskit;
use egui::{Event, Modifiers, PointerButton, Pos2, Rect, vec2};
use jiff::civil::Weekday;
use netsnitch_protocol::{
    Access, AppId, NetworkId, Request, Response, Rule, RuleKey, Subject, Target,
};

use crate::app::{App, Page};
use crate::changes;
use crate::data::{Backend, Connect, Data, Link};
use crate::demo::{Demo, Empty};
use crate::time::Clock;

const STEAM: AppId = 5;
const WINDOWS_UPDATE: AppId = 9;
const PRINTER: AppId = 13;

mod carriers;
mod groups;
mod settings;
mod times;

type Saved = Arc<Mutex<Vec<Request>>>;

fn is_change(request: &Request) -> bool {
    matches!(
        request,
        Request::SetRule { .. }
            | Request::AddBlock { .. }
            | Request::RemoveBlock { .. }
            | Request::SetVpnOnly(_)
            | Request::SetCarrier { .. }
            | Request::SetAllowance { .. }
            | Request::SaveGroup { .. }
            | Request::RemoveGroup(_)
    )
}

fn set_rule(app: Option<AppId>, network: Option<NetworkId>, rule: Rule) -> Request {
    changes::set_rule(always(target(app, network)), rule)
}

fn target(app: Option<AppId>, network: Option<NetworkId>) -> Target {
    Target {
        subject: app.map_or(Subject::Everything, Subject::App),
        network,
    }
}

/// The rule for all the time.
fn always(target: Target) -> RuleKey {
    RuleKey {
        target,
        schedule: None,
    }
}

/// Demo data that remembers the changes it was told to make.
struct Recorder {
    demo: Demo,
    saved: Saved,
    refuse: bool,
}

impl Backend for Recorder {
    fn request(&mut self, request: &Request) -> io::Result<Response> {
        if is_change(request) {
            if self.refuse {
                return Err(io::Error::other("the driver is blocked"));
            }
            self.saved.lock().unwrap().push(request.clone());
        }
        self.demo.request(request)
    }
}

struct Robot {
    ctx: egui::Context,
    app: App,
    time: f64,
    nodes: Vec<(accesskit::NodeId, accesskit::Node)>,
    /// How long the last frame said the window may sleep.
    rest: Duration,
    size: egui::Vec2,
}

fn clock() -> Clock {
    Clock::Fixed("2026-12-26T14:42:10[Asia/Colombo]".parse().unwrap())
}

impl Robot {
    fn new(connect: Connect) -> Self {
        Self::at(connect, clock())
    }

    fn at(connect: Connect, clock: Clock) -> Self {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let data = Data::spawn(connect, || {});
        let mut app = App::new(&ctx, data, clock, true);
        // Not whatever this PC is set to.
        app.first_weekday = Weekday::Monday;
        Self {
            ctx,
            app,
            time: 0.0,
            nodes: Vec::new(),
            rest: Duration::ZERO,
            size: vec2(1280.0, 800.0),
        }
    }

    fn with_demo(refuse: bool) -> (Self, Saved) {
        Self::with(Demo::new(clock()), refuse)
    }

    fn with(demo: Demo, refuse: bool) -> (Self, Saved) {
        Self::with_clock(demo, clock(), refuse)
    }

    fn with_clock(demo: Demo, clock: Clock, refuse: bool) -> (Self, Saved) {
        let saved = Saved::default();
        let record = saved.clone();
        let connect = move || {
            Ok(Box::new(Recorder {
                demo: demo.clone(),
                saved: record.clone(),
                refuse,
            }) as Box<dyn Backend>)
        };
        (Self::at(Arc::new(connect), clock), saved)
    }

    fn frame(&mut self, events: Vec<Event>) {
        self.time += 1.0 / 60.0;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
            time: Some(self.time),
            focused: true,
            events,
            ..Default::default()
        };
        let mut output = self.ctx.run_ui(input, |ui| self.app.show(ui));
        output.textures_delta.clear();
        self.rest = output.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        if let Some(update) = output.platform_output.accesskit_update.take() {
            self.nodes = update.nodes;
        }
    }

    /// Runs frames until `done`, or fails after a few seconds.
    fn until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        let start = Instant::now();
        loop {
            self.frame(Vec::new());
            if done(self) {
                return;
            }
            assert!(
                start.elapsed() < Duration::from_secs(6),
                "timed out waiting for {what}"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn settle(&mut self) {
        self.until("the page to load", |r| r.app.settled());
        for _ in 0..40 {
            self.frame(Vec::new());
        }
    }

    fn find(&self, name: &str) -> Option<&accesskit::Node> {
        let named = |n: &accesskit::Node| n.label() == Some(name);
        self.nodes
            .iter()
            .map(|(_, n)| n)
            .find(|n| named(n) && n.bounds().is_some())
    }

    fn center(&self, name: &str) -> Pos2 {
        let bounds = self
            .find(name)
            .unwrap_or_else(|| panic!("no control named {name:?}"))
            .bounds();
        let b = bounds.unwrap();
        egui::pos2(((b.x0 + b.x1) / 2.0) as f32, ((b.y0 + b.y1) / 2.0) as f32)
    }

    fn click(&mut self, name: &str) {
        let at = self.center(name);
        self.click_at(at);
    }

    fn click_at(&mut self, at: Pos2) {
        let button = |pressed| Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        self.frame(vec![Event::PointerMoved(at)]);
        self.frame(vec![button(true)]);
        self.frame(vec![button(false)]);
        for _ in 0..12 {
            self.frame(Vec::new());
        }
    }

    /// Replaces the text of the field left of a unit menu.
    fn retype(&mut self, unit_menu: &str, text: &str) {
        let at = self.center(unit_menu) - vec2(85.0, 0.0);
        self.click_at(at);
        let key = |key, modifiers| Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };
        self.frame(vec![key(egui::Key::A, Modifiers::COMMAND)]);
        self.frame(vec![Event::Text(text.into())]);
        self.frame(Vec::new());
    }

    fn enabled(&self, name: &str) -> bool {
        self.find(name).is_some_and(|n| !n.is_disabled())
    }
}

#[test]
fn navigation_reaches_every_page() {
    let (mut robot, _) = Robot::with_demo(false);
    robot.settle();
    for (name, page) in [
        ("Apps", Page::Apps),
        ("Connections", Page::Connections),
        ("Networks", Page::Networks),
        ("Rules", Page::Rules),
        ("Analytics", Page::Analytics),
        ("Overview", Page::Overview),
        ("All apps", Page::Apps),
        ("Overview", Page::Overview),
        ("View all", Page::Connections),
        ("Overview", Page::Overview),
        ("Open Analytics", Page::Analytics),
    ] {
        robot.click(name);
        assert_eq!(robot.app.page, page, "after clicking {name}");
        robot.settle();
    }
}

#[test]
fn a_limit_is_saved_in_bytes_per_second() {
    let (mut robot, saved) = Robot::with_demo(false);
    robot.app.page = Page::Apps;
    robot.app.apps.open(STEAM);
    robot.settle();
    assert!(robot.find("Save limits").is_none(), "nothing to save yet");
    robot.retype("Limit download unit", "250");
    robot.click("Save limits");
    robot.until("the rule to be saved", |_| {
        !saved.lock().unwrap().is_empty()
    });
    let expected = Rule {
        down_limit: Some(250 * 1024),
        up_limit: Some(128 * 1024),
        access: Access::Unset,
    };
    let expected = set_rule(Some(STEAM), None, expected);
    assert_eq!(saved.lock().unwrap()[..], [expected]);
    robot.until("the editor to show it as saved", |r| {
        r.find("Save limits").is_none()
    });
}

#[test]
fn an_impossible_limit_cannot_be_saved() {
    let (mut robot, saved) = Robot::with_demo(false);
    robot.app.page = Page::Apps;
    robot.app.apps.open(STEAM);
    robot.settle();
    for text in ["1", "fast", "0", "-5"] {
        robot.retype("Limit download unit", text);
        assert!(!robot.enabled("Save limits"), "{text:?} was accepted");
        robot.click("Save limits");
    }
    robot.click("Cancel");
    robot.settle();
    assert!(robot.find("Save limits").is_none());
    assert!(saved.lock().unwrap().is_empty());
}

#[test]
fn turning_both_limits_off_removes_the_rule() {
    let (mut robot, saved) = Robot::with_demo(false);
    robot.app.page = Page::Apps;
    robot.app.apps.open(STEAM);
    robot.settle();
    robot.click("Limit download");
    robot.click("Limit upload");
    robot.click("Save limits");
    robot.until("the rule to be saved", |_| {
        !saved.lock().unwrap().is_empty()
    });
    let removed = set_rule(Some(STEAM), None, Rule::default());
    assert_eq!(saved.lock().unwrap()[0], removed);
}

#[test]
fn blocking_applies_at_once_and_keeps_limits() {
    let (mut robot, saved) = Robot::with_demo(false);
    robot.app.page = Page::Apps;
    robot.app.apps.open(STEAM);
    robot.settle();
    robot.click("Block network access");
    robot.until("the block", |_| !saved.lock().unwrap().is_empty());
    let Request::SetRule { key, rule, .. } = saved.lock().unwrap()[0].clone() else {
        panic!("something else was changed");
    };
    assert_eq!(key, always(Target::app(STEAM)));
    assert!(rule.access == Access::Blocked && rule.has_limit());

    robot.app.apps.open(PRINTER);
    robot.settle();
    robot.click("Block network access");
    robot.until("the unblock", |_| saved.lock().unwrap().len() == 2);
    let unblocked = set_rule(Some(PRINTER), None, Rule::default());
    assert_eq!(saved.lock().unwrap()[1], unblocked);
}

#[test]
fn a_shared_service_host_cannot_be_blocked() {
    let (mut robot, saved) = Robot::with_demo(false);
    robot.app.page = Page::Apps;
    robot.app.apps.open(WINDOWS_UPDATE);
    robot.settle();
    assert!(!robot.enabled("Block network access"));
    robot.click("Block network access");
    robot.settle();
    assert!(saved.lock().unwrap().is_empty());
}

#[test]
fn a_refused_rule_leaves_the_connection_alone() {
    let (mut robot, _) = Robot::with_demo(true);
    robot.app.page = Page::Apps;
    robot.app.apps.open(STEAM);
    robot.settle();
    robot.retype("Limit download unit", "250");
    robot.click("Save limits");
    robot.until("the button to come back", |r| r.enabled("Save limits"));
    assert_eq!(robot.app.link(), &Link::Online);
}

#[test]
fn menus_change_what_is_shown() {
    let (mut robot, _) = Robot::with_demo(false);
    robot.app.page = Page::Connections;
    robot.settle();
    let rows = |r: &Robot| {
        r.nodes
            .iter()
            .filter(|(_, n)| n.label().is_some_and(|l| l.starts_with("Open ")))
            .count()
    };
    let all = rows(&robot);
    robot.click("Show");
    robot.click("Listening ports");
    robot.settle();
    let listening = rows(&robot);
    assert!((1..all).contains(&listening), "{listening} of {all}");
}

#[test]
fn a_missing_service_leads_to_setup_and_heals() {
    let tries = Arc::new(AtomicU32::new(0));
    let count = tries.clone();
    let mut robot = Robot::new(Arc::new(move || {
        if count.fetch_add(1, Ordering::Relaxed) == 0 {
            return Err(io::Error::from(io::ErrorKind::NotFound));
        }
        Ok(Box::new(Demo::new(clock())) as Box<dyn Backend>)
    }));
    robot.until("the welcome screen", |r| r.app.link() == &Link::NotRunning);
    robot.frame(Vec::new());
    assert!(robot.enabled("Start recording"));
    assert!(robot.find("Overview").is_none());
    robot.until("the reconnect", |r| r.app.link() == &Link::Online);
    robot.settle();
    assert!(robot.find("Overview").is_some());
}

/// Works for a while, then the service goes away.
struct Dying(Demo, u32);

impl Backend for Dying {
    fn request(&mut self, request: &Request) -> io::Result<Response> {
        self.1 += 1;
        if self.1 > 6 {
            return Err(io::Error::from(io::ErrorKind::BrokenPipe));
        }
        self.0.request(request)
    }
}

#[test]
fn a_lost_service_is_reported_and_found_again() {
    let mut robot = Robot::new(Arc::new(|| {
        Ok(Box::new(Dying(Demo::new(clock()), 0)) as Box<dyn Backend>)
    }));
    robot.until("the first connection", |r| r.app.link() == &Link::Online);
    robot.until("the loss", |r| matches!(r.app.link(), Link::Lost(_)));
    robot.frame(Vec::new());
    robot.click("Try now");
    robot.until("the reconnect", |r| r.app.link() == &Link::Online);
}

#[test]
fn a_first_day_without_data_works_on_every_page() {
    let mut robot = Robot::new(Arc::new(
        || Ok(Box::new(Empty(clock())) as Box<dyn Backend>),
    ));
    for page in [
        Page::Overview,
        Page::Apps,
        Page::Connections,
        Page::Networks,
        Page::Rules,
        Page::Analytics,
    ] {
        robot.app.page = page;
        robot.settle();
    }
    assert!(!robot.enabled("Export CSV"));
}

/// Windows can force a window below its minimum size.
#[test]
fn no_size_is_too_small() {
    let (mut robot, _) = Robot::with_demo(false);
    robot.app.apps.open(STEAM);
    for page in [
        Page::Overview,
        Page::Apps,
        Page::Connections,
        Page::Networks,
        Page::Rules,
        Page::Analytics,
    ] {
        robot.app.page = page;
        robot.size = vec2(1280.0, 800.0);
        robot.settle();
        for size in [
            vec2(700.0, 420.0),
            vec2(400.0, 300.0),
            vec2(160.0, 90.0),
            vec2(1.0, 1.0),
        ] {
            robot.size = size;
            for x in 0..4 {
                let at = egui::pos2(size.x * x as f32 / 4.0, size.y * 0.6);
                robot.frame(vec![Event::PointerMoved(at)]);
            }
        }
    }
}

/// Frames cost battery, so a page where nothing moves must not ask for any.
#[test]
fn resting_pages_ask_for_no_frames() {
    let (mut robot, _) = Robot::with_demo(false);
    for page in [
        Page::Overview,
        Page::Apps,
        Page::Connections,
        Page::Networks,
        Page::Rules,
        Page::Analytics,
    ] {
        robot.app.page = page;
        robot.settle();
        std::thread::sleep(Duration::from_millis(1100)); // the live line comes to rest
        for _ in 0..120 {
            robot.frame(Vec::new());
        }
        let causes = robot.ctx.repaint_causes();
        assert!(
            robot.rest >= Duration::from_millis(500),
            "{page:?} asks again after {:?}: {causes:?}",
            robot.rest
        );
    }
}

/// Answers every analysis with as many groups as the service ever returns.
struct Crowd(Demo);

impl Backend for Crowd {
    fn request(&mut self, request: &Request) -> io::Result<Response> {
        let mut answer = self.0.request(request)?;
        if let (Response::Analysis(analysis), Request::Analyze { limit, by, .. }) =
            (&mut answer, request)
            && *by == netsnitch_protocol::Dimension::Address
            && let Some(last) = analysis.groups.last().cloned()
        {
            for i in analysis.groups.len() as u32..*limit {
                let mut group = last.clone();
                group.key = netsnitch_protocol::Key::Address(std::net::Ipv4Addr::from(i).into());
                group.host = Some(format!("host-{i}.example.com"));
                analysis.groups.push(group);
            }
            analysis.group_count = 12_340;
        }
        Ok(answer)
    }
}

/// Prints what one frame costs the CPU. Run it optimised:
/// `cargo test --config profile.dev.package.netsnitch.opt-level=3 frame_cost -- --ignored --nocapture`
#[test]
#[ignore = "a measurement, not a check"]
fn frame_cost() {
    let mut robot = Robot::new(Arc::new(|| {
        Ok(Box::new(Crowd(Demo::new(clock()))) as Box<dyn Backend>)
    }));
    robot.app.analytics.timeframe = crate::timeframe::Timeframe::Week;
    robot.app.analytics.tab = netsnitch_protocol::Dimension::Address;
    for page in [
        Page::Overview,
        Page::Apps,
        Page::Connections,
        Page::Networks,
        Page::Rules,
        Page::Analytics,
    ] {
        robot.app.page = page;
        robot.settle();
        const FRAMES: u32 = 300;
        let (mut layout, mut tessellate, mut callbacks, mut vertices) =
            (Duration::ZERO, Duration::ZERO, 0, 0);
        for _ in 0..FRAMES {
            robot.time += 1.0 / 144.0;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280.0, 800.0))),
                time: Some(robot.time),
                focused: true,
                ..Default::default()
            };
            let start = Instant::now();
            let mut output = robot.ctx.run_ui(input, |ui| robot.app.show(ui));
            layout += start.elapsed();
            output.textures_delta.clear();
            let start = Instant::now();
            let jobs = robot.ctx.tessellate(output.shapes, output.pixels_per_point);
            tessellate += start.elapsed();
            callbacks = 0;
            vertices = 0;
            for job in &jobs {
                match &job.primitive {
                    egui::epaint::Primitive::Mesh(mesh) => vertices += mesh.vertices.len(),
                    egui::epaint::Primitive::Callback(_) => callbacks += 1,
                    egui::epaint::Primitive::Clear(_) => {}
                }
            }
        }
        println!(
            "{page:?}: layout {:.2} ms, tessellate {:.2} ms, {callbacks} shader shapes, {vertices} vertices",
            layout.as_secs_f64() * 1000.0 / f64::from(FRAMES),
            tessellate.as_secs_f64() * 1000.0 / f64::from(FRAMES),
        );
    }
}

/// Prints how many frames each page asks for in a second of live data at
/// 144 Hz, and who asked. Run it like [`frame_cost`].
#[test]
#[ignore = "a measurement, not a check"]
fn frames_per_second() {
    let mut robot = Robot::new(Arc::new(|| {
        Ok(Box::new(Demo::new(Clock::System)) as Box<dyn Backend>)
    }));
    robot.app.use_system_clock();
    for page in [
        Page::Overview,
        Page::Networks,
        Page::Connections,
        Page::Analytics,
    ] {
        robot.app.page = page;
        robot.settle();
        let mut causes = std::collections::BTreeMap::<String, u32>::new();
        let (start, mut frames) = (Instant::now(), 0);
        let began = robot.time;
        while start.elapsed() < Duration::from_secs(3) {
            robot.time = began + start.elapsed().as_secs_f64();
            robot.frame(Vec::new());
            frames += 1;
            if robot.rest < Duration::from_millis(5) {
                for cause in robot.ctx.repaint_causes() {
                    *causes.entry(cause.to_string()).or_default() += 1;
                }
            }
            std::thread::sleep(
                robot
                    .rest
                    .clamp(Duration::from_millis(6), Duration::from_millis(100)),
            );
        }
        println!("{page:?}: {:.0} frames a second", f64::from(frames) / 3.0);
        let mut causes: Vec<_> = causes.into_iter().collect();
        causes.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
        for (cause, count) in causes.into_iter().take(6) {
            println!("    {count} {cause}");
        }
    }
}

mod analytics {
    //! The Analytics page, driven like a person would.

    use super::*;
    use crate::timeframe::Timeframe;
    use egui::pos2;
    use netsnitch_protocol::{Dimension, Filter, Reach};

    const CHROME: AppId = 3;

    type Asked = Arc<Mutex<Vec<(Vec<i64>, Filter, Dimension)>>>;

    /// Demo data that remembers what it was asked to analyze.
    struct Listener(Demo, Asked);

    impl Backend for Listener {
        fn request(&mut self, request: &Request) -> io::Result<Response> {
            if let Request::Analyze {
                edges, filter, by, ..
            } = request
            {
                let question = (edges.clone(), filter.clone(), *by);
                self.1.lock().unwrap().push(question);
            }
            self.0.request(request)
        }
    }

    fn open() -> (Robot, Asked) {
        let asked = Asked::default();
        let record = asked.clone();
        let demo = Demo::new(clock());
        let mut robot = Robot::new(Arc::new(move || {
            Ok(Box::new(Listener(demo.clone(), record.clone())) as Box<dyn Backend>)
        }));
        robot.app.page = Page::Analytics;
        robot.settle();
        (robot, asked)
    }

    fn at(text: &str) -> i64 {
        crate::time::seconds(&format!("{text}[Asia/Colombo]").parse().unwrap())
    }

    /// Answers about the past are kept for a while, but not past this.
    #[test]
    fn a_newly_marked_proxy_is_worked_into_the_past() {
        let (mut robot, asked) = open();
        let past = Timeframe::Fixed {
            from: at("2026-12-10T00:00:00"),
            to: at("2026-12-12T00:00:00"),
        };
        robot.app.analytics.open(past, Filter::default());
        robot.settle();
        let visit_apps = |robot: &mut Robot, mark: bool| {
            asked.lock().unwrap().clear();
            robot.app.page = Page::Apps;
            robot.app.apps.open(CHROME);
            robot.settle();
            if mark {
                robot.scroll_to("Automatic");
                robot.click("Yes");
                robot.settle();
            }
            robot.app.page = Page::Analytics;
            robot.settle();
            asked.lock().unwrap().len()
        };
        assert_eq!(visit_apps(&mut robot, false), 0, "it is still known");
        assert!(visit_apps(&mut robot, true) > 0);
    }

    impl Robot {
        pub(super) fn labels(&self, start: &str) -> Vec<String> {
            let labels = self.nodes.iter().filter_map(|(_, n)| n.label());
            labels
                .filter(|l| l.starts_with(start))
                .map(str::to_owned)
                .collect()
        }

        fn chart(&self) -> Rect {
            let b = self.find("Usage over time").unwrap().bounds().unwrap();
            Rect::from_min_max(
                pos2(b.x0 as f32, b.y0 as f32),
                pos2(b.x1 as f32, b.y1 as f32),
            )
        }

        fn drag(&mut self, from: Pos2, to: Pos2) {
            let button = |pos, pressed| Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            self.frame(vec![Event::PointerMoved(from)]);
            self.frame(vec![button(from, true)]);
            for i in 1..=6 {
                let at = from + (to - from) * (i as f32 / 6.0);
                self.frame(vec![Event::PointerMoved(at)]);
            }
            self.frame(vec![button(to, false)]);
            self.settle();
        }

        /// Where `share` of the way through the chart is.
        fn on_chart(&self, share: f32) -> Pos2 {
            let chart = self.chart();
            pos2(chart.left() + chart.width() * share, chart.center().y)
        }
    }

    #[test]
    fn dragging_zooms_and_one_button_leads_back() {
        let (mut robot, _) = open();
        // Today in half hours: from inside 06:00 to inside 11:30.
        let (a, b) = (robot.on_chart(6.1 / 24.0), robot.on_chart(11.9 / 24.0));
        robot.drag(a, b);
        let zoomed = Timeframe::Fixed {
            from: at("2026-12-26T06:00"),
            to: at("2026-12-26T12:00"),
        };
        assert_eq!(robot.app.analytics.timeframe, zoomed);
        let (a, b) = (robot.on_chart(0.02), robot.on_chart(0.45));
        robot.drag(b, a);
        assert_ne!(
            robot.app.analytics.timeframe, zoomed,
            "backwards works as well"
        );
        assert!(robot.find("Back to Dec 26, 06:00 – 12:00").is_some());
        robot.click("Back to Dec 26, 06:00 – 12:00");
        robot.settle();
        assert_eq!(robot.app.analytics.timeframe, zoomed);
        robot.click("Back to today");
        robot.settle();
        assert_eq!(robot.app.analytics.timeframe, Timeframe::Today);
        assert!(robot.labels("Back to").is_empty());
    }

    #[test]
    fn clicking_a_bar_narrows_the_table_to_it() {
        let (mut robot, asked) = open();
        let bar = (at("2026-12-26T09:30"), at("2026-12-26T10:00"));
        let place = robot.on_chart(9.75 / 24.0);
        robot.click_at(place);
        robot.settle();
        assert_eq!(robot.app.analytics.chosen, Some(bar));
        assert!(
            asked
                .lock()
                .unwrap()
                .iter()
                .any(|(e, ..)| *e == [bar.0, bar.1])
        );
        robot.click("Remove Dec 26, 09:30 – 10:00");
        assert_eq!(robot.app.analytics.chosen, None);
        robot.click_at(place);
        robot.click_at(place);
        assert_eq!(
            robot.app.analytics.chosen, None,
            "a second click takes it back"
        );
    }

    #[test]
    fn filters_combine_and_survive_tabs_and_timeframes() {
        let (mut robot, asked) = open();
        robot.click("Filter by Steam");
        robot.click("Websites");
        robot.settle();
        assert_eq!(
            robot.labels("Filter by").len(),
            2,
            "Steam talks to two sites"
        );
        robot.click("Filter by steamcontent.com");
        robot.click("Ports");
        robot.settle();
        robot.click("Filter by HTTPS");
        robot.click("Earlier");
        robot.settle();
        let wanted = &robot.app.analytics.filter;
        assert_eq!(wanted.app, Some(STEAM));
        assert_eq!(wanted.site.as_deref(), Some("steamcontent.com"));
        assert_eq!(wanted.service.map(|s| s.port), Some(443));
        assert_eq!(robot.app.analytics.timeframe, Timeframe::Yesterday);
        let (edges, filter, _) = asked.lock().unwrap().last().unwrap().clone();
        assert_eq!(filter, *wanted);
        assert!(edges[0] <= at("2026-12-25T00:00"));

        robot.click("Remove steamcontent.com");
        assert_eq!(robot.app.analytics.filter.site, None);
        assert_eq!(robot.app.analytics.filter.app, Some(STEAM));
        robot.settle();
        robot.click("Clear all");
        assert_eq!(robot.app.analytics.filter, Filter::default());
    }

    #[test]
    fn a_connection_sets_every_filter_it_can() {
        let (mut robot, _) = open();
        robot.app.analytics.tab = Dimension::Connection;
        robot.app.analytics.search = "audio-fa".into();
        robot.settle();
        robot.click("Filter by Spotify to audio-fa.scdn.co");
        robot.settle();
        let filter = &robot.app.analytics.filter;
        assert_eq!(filter.app, Some(4));
        assert!(filter.ip.is_some() && filter.service.is_some() && filter.network.is_some());
        assert_eq!(robot.labels("Filter by").len(), 1);
    }

    #[test]
    fn the_table_scrolls_under_its_header() {
        let (mut robot, _) = open();
        let before = robot.labels("Filter by");
        let first = "Filter by Google Chrome".to_owned();
        assert!(before.contains(&first));
        assert!(before.len() < 8, "only visible rows are drawn");
        let over = pos2(640.0, 700.0);
        for _ in 0..4 {
            let wheel = Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0.0, -200.0),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Wheel,
                modifiers: Modifiers::NONE,
            };
            robot.frame(vec![Event::PointerMoved(over), wheel]);
        }
        robot.settle();
        let after = robot.labels("Filter by");
        assert!(!after.contains(&first), "{after:?}");
        // Head and tabs are still there, and work.
        robot.click("Sort by App");
        robot.settle();
        assert_ne!(robot.labels("Filter by"), after);
        robot.click("Ports");
        robot.settle();
        assert_eq!(robot.app.analytics.tab, Dimension::Service);
    }

    /// Refuses every question about yesterday.
    struct Picky(Demo);

    impl Backend for Picky {
        fn request(&mut self, request: &Request) -> io::Result<Response> {
            match request {
                Request::Analyze { edges, .. } if edges[0] < at("2026-12-26T00:00") => {
                    Err(io::Error::other("the database is busy"))
                }
                _ => self.0.request(request),
            }
        }
    }

    #[test]
    fn a_refused_question_keeps_the_page_usable() {
        let demo = Demo::new(clock());
        let mut robot = Robot::new(Arc::new(move || {
            Ok(Box::new(Picky(demo.clone())) as Box<dyn Backend>)
        }));
        robot.app.page = Page::Analytics;
        robot.settle();
        let rows = robot.labels("Filter by");
        robot.click("Earlier");
        robot.settle();
        assert_eq!(robot.labels("Filter by"), rows, "the last answer stays");
        assert_eq!(robot.app.link(), &Link::Online);
        for _ in 0..60 {
            robot.frame(Vec::new());
        }
        assert!(robot.rest >= Duration::from_millis(200), "no busy loop");
        robot.click("Later");
        robot.settle();
        assert_eq!(robot.app.analytics.timeframe, Timeframe::Today);
    }

    #[test]
    fn the_spreadsheet_says_what_it_covers() {
        let (mut robot, _) = open();
        let (from, to) = (at("2026-12-24T00:00"), at("2026-12-26T00:00"));
        let filter = Filter {
            app: Some(STEAM),
            ..Filter::default()
        };
        let span = Timeframe::Fixed { from, to };
        robot.app.analytics.open(span, filter);
        robot.app.analytics.tab = Dimension::Address;
        robot.settle();
        robot.click("Export CSV");
        let (name, rows) = robot.app.exported.take().unwrap();
        assert_eq!(name, "netsnitch-addresses-2026-12-24.csv");
        let cell = |label: &str| {
            let row = rows
                .iter()
                .find(|r| r.cells.first().is_some_and(|c| c == label));
            row.map(|r| r.cells[1].clone()).unwrap_or_default()
        };
        assert_eq!(cell("Timeframe"), "Dec 24 – 25");
        assert_eq!(cell("From"), "2026-12-24 00:00:00");
        assert_eq!(cell("To"), "2026-12-26 00:00:00");
        assert_eq!(cell("Filters"), "Steam");
        assert_eq!(cell("Change compared with"), "Dec 22 – 23");
        let head = rows
            .iter()
            .position(|r| r.cells.first().is_some_and(|c| c == "Host"));
        let table = &rows[head.unwrap()..];
        assert_eq!(table.len(), 4, "a head and three addresses");
        assert!(table.iter().all(|r| r.cells.len() == table[0].cells.len()));
        let total = table[0]
            .cells
            .iter()
            .position(|c| c == "Total (bytes)")
            .unwrap();
        let sum: u64 = table[1..]
            .iter()
            .map(|r| r.cells[total].parse::<u64>().unwrap())
            .sum();
        assert!(sum > 1 << 20);
    }

    #[test]
    fn searching_narrows_only_the_list() {
        let (mut robot, asked) = open();
        asked.lock().unwrap().clear();
        robot.app.analytics.search = "STEAM".into();
        robot.settle();
        assert_eq!(robot.labels("Filter by"), ["Filter by Steam"]);
        assert!(asked.lock().unwrap().is_empty());
    }

    #[test]
    fn the_route_and_timeframe_menus_reach_the_service() {
        let (mut robot, asked) = open();
        robot.click("Route");
        robot.click("Through a VPN");
        robot.settle();
        assert_eq!(robot.app.analytics.filter.reach, Reach::Vpn);
        assert_eq!(robot.labels("Filter by"), ["Filter by Microsoft Teams"]);
        robot.click("Timeframe");
        robot.click("Last 30 days");
        robot.settle();
        assert_eq!(robot.app.analytics.timeframe, Timeframe::Month);
        let days = asked.lock().unwrap().iter().any(|(edges, filter, _)| {
            edges.len() == 31 && filter.reach == Reach::Vpn && edges[30] == at("2026-12-27T00:00")
        });
        assert!(days);
    }

    #[test]
    fn a_custom_span_comes_from_the_calendar() {
        let (mut robot, _) = open();
        robot.click("Timeframe");
        robot.click("December 14, 2026");
        robot.click("December 16, 2026");
        robot.click("Show");
        robot.settle();
        let expected = Timeframe::Fixed {
            from: at("2026-12-14T00:00"),
            to: at("2026-12-17T00:00"),
        };
        assert_eq!(robot.app.analytics.timeframe, expected);
        assert!(!robot.app.analytics.picker.open);
        robot.click("Later");
        robot.settle();
        let next = Timeframe::Fixed {
            from: at("2026-12-17T00:00"),
            to: at("2026-12-20T00:00"),
        };
        assert_eq!(robot.app.analytics.timeframe, next);
    }

    #[test]
    fn what_has_ended_is_never_asked_again() {
        let (mut robot, asked) = open();
        robot
            .app
            .analytics
            .open(Timeframe::Yesterday, Filter::default());
        robot.settle();
        asked.lock().unwrap().clear();
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(5600) {
            robot.frame(Vec::new());
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(asked.lock().unwrap().len(), 0);
        // Today still runs, so it is asked for again.
        robot
            .app
            .analytics
            .open(Timeframe::Today, Filter::default());
        robot.settle();
        asked.lock().unwrap().clear();
        robot.until("a refresh", |_| !asked.lock().unwrap().is_empty());
    }

    /// Takes its time, like the service with millions of rows.
    struct Slow(Listener);

    impl Backend for Slow {
        fn request(&mut self, request: &Request) -> io::Result<Response> {
            if matches!(request, Request::Analyze { .. }) {
                std::thread::sleep(Duration::from_millis(250));
            }
            self.0.request(request)
        }
    }

    #[test]
    fn skipped_timeframes_are_not_asked_and_nothing_goes_blank() {
        let asked = Asked::default();
        let record = asked.clone();
        let demo = Demo::new(clock());
        let mut robot = Robot::new(Arc::new(move || {
            let inner = Listener(demo.clone(), record.clone());
            Ok(Box::new(Slow(inner)) as Box<dyn Backend>)
        }));
        robot.app.page = Page::Analytics;
        robot.settle();
        asked.lock().unwrap().clear();
        for _ in 0..8 {
            robot.click("Earlier");
            assert!(!robot.labels("Filter by").is_empty(), "the old rows stay");
        }
        robot.settle();
        let last = at("2026-12-18T00:00");
        let asked = asked.lock().unwrap();
        let days: std::collections::HashSet<_> = asked
            .iter()
            .filter(|(e, ..)| e.len() > 2)
            .map(|(e, ..)| e[0])
            .collect();
        assert!(days.contains(&last));
        assert!(days.len() < 6, "asked about {} of 8 days", days.len());
    }

    #[test]
    fn a_long_analysis_does_not_hold_up_the_live_graph() {
        /// Analyses never finish within this test.
        struct Stuck(Demo);
        impl Backend for Stuck {
            fn request(&mut self, request: &Request) -> io::Result<Response> {
                if matches!(request, Request::Analyze { .. }) {
                    std::thread::sleep(Duration::from_secs(30));
                }
                self.0.request(request)
            }
        }
        let mut robot = Robot::new(Arc::new(|| {
            Ok(Box::new(Stuck(Demo::new(Clock::System))) as Box<dyn Backend>)
        }));
        robot.app.use_system_clock();
        robot.app.page = Page::Analytics;
        robot.until("the first connection", |r| r.app.link() == &Link::Online);
        let first = robot.app.newest_tick();
        robot.until("two more ticks", |r| r.app.newest_tick() >= first + 2);
    }

    #[test]
    fn other_pages_lead_here_with_their_question() {
        let (mut robot, _) = open();
        robot.app.page = Page::Apps;
        robot.app.apps.open(CHROME);
        robot.settle();
        robot.click("See in Analytics");
        assert_eq!(robot.app.page, Page::Analytics);
        assert_eq!(robot.app.analytics.filter.app, Some(CHROME));
        let (from, to) = (at("2026-12-13T00:00"), at("2026-12-27T00:00"));
        assert_eq!(robot.app.analytics.timeframe, Timeframe::Fixed { from, to });

        robot.app.page = Page::Networks;
        robot.settle();
        robot.click("Open in Analytics");
        assert_eq!(robot.app.page, Page::Analytics);
        assert_eq!(robot.app.analytics.filter.network, Some(1));
        assert_eq!(robot.app.analytics.filter.app, None);
        assert_eq!(robot.app.analytics.timeframe, Timeframe::Today);
        assert_eq!(Page::named("history"), Some(Page::Analytics));
        assert_eq!(Page::named("analytics"), Some(Page::Analytics));
    }

    #[test]
    fn every_tab_and_timeframe_settles_and_rests() {
        let (mut robot, _) = open();
        for (timeframe, _) in Timeframe::PRESETS {
            robot.app.analytics.open(timeframe, Filter::default());
            for by in [
                Dimension::App,
                Dimension::Site,
                Dimension::Address,
                Dimension::Network,
                Dimension::Service,
                Dimension::Connection,
            ] {
                robot.app.analytics.tab = by;
                robot.settle();
                assert!(
                    !robot.labels("Filter by").is_empty(),
                    "{timeframe:?} {by:?}"
                );
            }
        }
        for _ in 0..90 {
            robot.frame(Vec::new());
        }
        assert!(
            robot.rest >= Duration::from_millis(500),
            "asks again after {:?}",
            robot.rest
        );
    }

    #[test]
    fn unrecorded_groups_cannot_be_filtered_by() {
        let demo = Demo::just_updated(clock());
        let mut robot = Robot::new(Arc::new(move || {
            Ok(Box::new(demo.clone()) as Box<dyn Backend>)
        }));
        robot.app.page = Page::Analytics;
        robot.app.analytics.tab = Dimension::Service;
        robot.settle();
        assert!(!robot.enabled("Filter by Not recorded"));
        robot.click("Filter by Not recorded");
        assert_eq!(robot.app.analytics.filter, Filter::default());
    }
}

mod rules {
    //! Rules, blocks, allowances and the Networks page, driven like a person
    //! would.

    use super::*;
    use crate::destinations;
    use crate::pages::networks::Pick;
    use netsnitch_protocol::{Allowance, Counted, Destination, OnceUsed, Period, Protocol};

    const CHROME: AppId = 3;
    const HOME: NetworkId = 1;
    const OFFICE: NetworkId = 3;

    pub(super) fn blocked() -> Rule {
        Rule {
            access: Access::Blocked,
            ..Rule::default()
        }
    }

    pub(super) fn open(page: Page, demo: Demo) -> (Robot, Saved) {
        let (mut robot, saved) = Robot::with(demo, false);
        robot.app.page = page;
        robot.settle();
        (robot, saved)
    }

    pub(super) fn demo() -> Demo {
        Demo::new(clock())
    }

    impl Robot {
        /// Types into a field, replacing what is there.
        pub(super) fn fill(&mut self, field: &str, text: &str) {
            let id = self.center(field);
            self.click_at(id);
            let select = Event::Key {
                key: egui::Key::A,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::COMMAND,
            };
            self.frame(vec![select]);
            let input = if text.is_empty() {
                Event::Key {
                    key: egui::Key::Backspace,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }
            } else {
                Event::Text(text.into())
            };
            self.frame(vec![input]);
            for _ in 0..3 {
                self.frame(Vec::new());
            }
        }

        pub(super) fn wait_for(&mut self, saved: &Saved, count: usize) -> Request {
            self.until("the change", |_| saved.lock().unwrap().len() >= count);
            self.settle();
            saved.lock().unwrap()[count - 1].clone()
        }
    }

    #[test]
    fn everything_is_blocked_and_unblocked_with_one_click_each() {
        let (mut robot, saved) = open(Page::Rules, demo());
        assert!(robot.find("Unblock").is_none());
        robot.click("Block all internet");
        assert_eq!(robot.wait_for(&saved, 1), set_rule(None, None, blocked()));
        // The way out is on every page.
        for page in [
            Page::Overview,
            Page::Apps,
            Page::Connections,
            Page::Networks,
            Page::Rules,
            Page::Analytics,
        ] {
            robot.app.page = page;
            robot.settle();
            assert!(robot.enabled("Unblock"), "{page:?}");
        }
        robot.click("Unblock");
        let undone = robot.wait_for(&saved, 2);
        assert_eq!(undone, set_rule(None, None, Rule::default()));
        assert!(robot.find("Unblock").is_none());
    }

    #[test]
    fn a_change_can_be_undone_from_its_message() {
        let (mut robot, saved) = open(Page::Rules, demo());
        robot.scroll_to("Remove rule for Steam");
        robot.click("Remove rule for Steam");
        let removed = set_rule(Some(STEAM), None, Rule::default());
        assert_eq!(robot.wait_for(&saved, 1), removed);
        assert!(robot.find("Remove rule for Steam").is_none());
        robot.click("Undo");
        let limits = Rule {
            down_limit: Some(512 * 1024),
            up_limit: Some(128 * 1024),
            access: Access::Unset,
        };
        assert_eq!(
            robot.wait_for(&saved, 2),
            set_rule(Some(STEAM), None, limits)
        );
        assert!(robot.find("Remove rule for Steam").is_some());
    }

    #[test]
    fn an_app_gets_an_exception_when_something_broader_blocks_it() {
        let mut demo = demo();
        demo.rules.push((always(Target::EVERYTHING), blocked()));
        let (mut robot, saved) = open(Page::Apps, demo);
        robot.app.apps.open(STEAM);
        robot.settle();
        robot.click("Allow anyway");
        let Request::SetRule { key, rule, .. } = robot.wait_for(&saved, 1) else {
            panic!("something else was changed");
        };
        assert_eq!(key, always(Target::app(STEAM)));
        assert_eq!(rule.access, Access::Allowed);
        assert!(rule.has_limit(), "its limits stay");
        robot.click("Allow anyway");
        robot.wait_for(&saved, 2);
        // Chrome goes through v2ray, so allowing only Chrome would not help.
        robot.app.apps.open(CHROME);
        robot.settle();
        assert!(robot.find("Allow anyway").is_none());
    }

    #[test]
    fn without_a_broader_block_there_is_nothing_to_allow() {
        let (mut robot, _) = open(Page::Apps, demo());
        robot.app.apps.open(STEAM);
        robot.settle();
        assert!(robot.find("Allow anyway").is_none());
    }

    #[test]
    fn an_app_can_be_blocked_on_one_network_only() {
        let (mut robot, saved) = open(Page::Apps, demo());
        robot.app.apps.open(STEAM);
        robot.settle();
        robot.click("Applies on");
        robot.click("Office");
        robot.settle();
        robot.click("Block network access");
        let expected = set_rule(Some(STEAM), Some(OFFICE), blocked());
        assert_eq!(robot.wait_for(&saved, 1), expected);
        // Another app starts over with "Any network".
        robot.app.apps.open(PRINTER);
        robot.settle();
        robot.click("Block network access");
        let expected = set_rule(Some(PRINTER), None, Rule::default());
        assert_eq!(robot.wait_for(&saved, 2), expected);
    }

    #[test]
    fn a_rule_is_added_with_app_and_network() {
        let (mut robot, saved) = open(Page::Rules, demo());
        robot.click("Add rule");
        robot.settle();
        assert!(!robot.enabled("Save"), "nothing chosen yet");
        robot.click("Rule app");
        robot.fill("Search for an app", "spot");
        robot.click("Choose Spotify");
        robot.settle();
        robot.click("Rule network");
        robot.click("Home-5G");
        robot.settle();
        assert!(!robot.enabled("Save"), "an empty rule is none");
        robot.click("Limit download");
        robot.fill("Limit download speed", "2");
        robot.click("Save");
        let rule = Rule {
            down_limit: Some(2 << 20),
            ..Rule::default()
        };
        assert_eq!(
            robot.wait_for(&saved, 1),
            set_rule(Some(4), Some(HOME), rule)
        );
        assert!(robot.app.dialog.is_none(), "it closes once saved");
        assert!(robot.find("Edit rule for Spotify on Home-5G").is_some());
    }

    #[test]
    fn a_refused_change_keeps_the_dialog_open() {
        let (mut robot, _) = Robot::with(demo(), true);
        robot.app.page = Page::Rules;
        robot.settle();
        robot.click("Add rule");
        robot.settle();
        robot.click("Rule network");
        robot.click("Office");
        robot.click("Block");
        robot.click("Save");
        robot.until("the refusal", |r| {
            r.app.dialog.as_ref().is_some_and(|d| d.error.is_some())
        });
        robot.settle();
        assert!(robot.enabled("Save"), "it can be tried again");
        robot.click("Cancel");
        assert!(robot.app.dialog.is_none());
    }

    #[test]
    fn access_is_changed_in_the_list() {
        let (mut robot, saved) = open(Page::Rules, demo());
        robot.scroll_to("Internet access of Steam");
        robot.click("Internet access of Steam");
        robot.click("Blocked");
        let Request::SetRule { key, rule, .. } = robot.wait_for(&saved, 1) else {
            panic!("something else was changed");
        };
        assert_eq!(key, always(Target::app(STEAM)));
        assert!(rule.access == Access::Blocked && rule.has_limit());
    }

    #[test]
    fn vpn_only_warns_before_it_cuts_everything_off() {
        let (mut robot, saved) = open(Page::Rules, demo());
        robot.click("Only through a VPN or proxy");
        assert_eq!(robot.wait_for(&saved, 1), Request::SetVpnOnly(true));
        assert!(
            robot.find("Allow without VPN").is_none(),
            "v2ray is running"
        );

        let mut alone = demo();
        (alone.vpn_up, alone.proxy_up) = (false, false);
        let (mut robot, saved) = open(Page::Rules, alone);
        robot.click("Only through a VPN or proxy");
        robot.settle();
        assert!(saved.lock().unwrap().is_empty(), "it asks first");
        robot.click("Leave it off");
        robot.settle();
        assert!(robot.find("Turn on anyway").is_none());
        robot.click("Only through a VPN or proxy");
        robot.click("Turn on anyway");
        assert_eq!(robot.wait_for(&saved, 1), Request::SetVpnOnly(true));
        robot.app.page = Page::Overview;
        robot.settle();
        robot.click("Allow without VPN");
        assert_eq!(robot.wait_for(&saved, 2), Request::SetVpnOnly(false));
    }

    fn monthly(gigabytes: u64, once_used: OnceUsed) -> Allowance {
        Allowance {
            bytes: gigabytes << 30,
            counted: Counted::Total,
            period: Period::Month { day: 1 },
            once_used,
            already_used: 0,
        }
    }

    #[test]
    fn an_allowance_is_put_together_in_its_dialog() {
        let mut demo = demo();
        demo.allowances.clear();
        let (mut robot, saved) = open(Page::Rules, demo);
        robot.click("Add");
        robot.settle();
        robot.click("Allowance for");
        robot.click("Home-5G");
        robot.settle();
        robot.fill("Amount", "0");
        assert!(!robot.enabled("Save"), "nothing is no allowance");
        robot.fill("Amount", "2,5");
        robot.click("Download");
        robot.click("Weekly");
        robot.settle();
        robot.click("Start weekday");
        robot.click("Thursday");
        robot.settle();
        robot.fill("Already used", "1");
        robot.click("Slow down");
        robot.settle();
        robot.fill("Download at most speed", "300");
        robot.click("Download at most unit");
        robot.click("KB/s");
        robot.click("Save");
        let expected = Request::SetAllowance {
            network: Some(HOME),
            allowance: Some(Allowance {
                bytes: 5 << 29,
                counted: Counted::Download,
                period: Period::Week { starts: 3 },
                once_used: OnceUsed::Slow {
                    down_limit: Some(300 * 1024),
                    up_limit: None,
                },
                already_used: 1 << 30,
            }),
        };
        assert_eq!(robot.wait_for(&saved, 1), expected);
        assert!(robot.app.dialog.is_none());
        robot.click("Edit data allowance for Home-5G");
        robot.settle();
        robot.click("Remove");
        let removed = Request::SetAllowance {
            network: Some(HOME),
            allowance: None,
        };
        assert_eq!(robot.wait_for(&saved, 2), removed);
    }

    #[test]
    fn a_used_up_allowance_is_announced_and_can_be_lifted() {
        let mut demo = demo();
        demo.allowances = vec![(Some(HOME), monthly(50, OnceUsed::Block))];
        let (mut robot, saved) = open(Page::Overview, demo.clone());
        assert!(robot.enabled("Stop blocking"));
        robot.click("News");
        robot.settle();
        robot.click("News");
        robot.click("Stop blocking");
        let expected = Request::SetAllowance {
            network: Some(HOME),
            allowance: Some(monthly(50, OnceUsed::Warn)),
        };
        assert_eq!(robot.wait_for(&saved, 1), expected);
        // Only a warning now, which can be put away.
        robot.click("Hide until the next period");
        robot.settle();
        assert!(robot.find("Hide until the next period").is_none());
        assert!(robot.find("Stop blocking").is_none());

        // On a network that is away it holds nothing back, so no alarm.
        demo.allowances = vec![(Some(OFFICE), monthly(1, OnceUsed::Block))];
        let (robot, _) = open(Page::Overview, demo);
        assert!(robot.find("Stop blocking").is_none());
    }

    #[test]
    fn addresses_are_blocked_next_to_where_they_are_listed() {
        for page in [Page::Connections, Page::Networks, Page::Analytics] {
            let (mut robot, saved) = open(page, demo());
            if page == Page::Analytics {
                robot.app.analytics.tab = netsnitch_protocol::Dimension::Address;
                robot.settle();
            }
            // Found by its name, wherever the page has scrolled to.
            let steam = "155.133.234.5";
            let block = format!("Block {steam}");
            if page == Page::Networks {
                robot.scroll_to(&block);
            }
            if page == Page::Connections {
                robot.app.connections.search = "steam".into();
                robot.settle();
            }
            robot.click(&block);
            let destination = destinations::single(steam.parse().unwrap());
            let expected = Request::AddBlock {
                destination,
                label: "cache1-sin1.steamcontent.com".into(),
            };
            assert_eq!(robot.wait_for(&saved, 1), expected, "{page:?}");
            robot.click("Undo");
            let undone = Request::RemoveBlock { destination };
            assert_eq!(robot.wait_for(&saved, 2), undone, "{page:?}");
        }
    }

    impl Robot {
        /// Turns the wheel over the right half of the page until a control is
        /// drawn well inside it.
        pub(super) fn scroll_to(&mut self, name: &str) {
            let over = egui::pos2(900.0, 600.0);
            for _ in 0..40 {
                if self.find(name).is_some() && self.center(name).y < 740.0 {
                    return self.settle();
                }
                let wheel = Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(0.0, -120.0),
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Wheel,
                    modifiers: Modifiers::NONE,
                };
                self.frame(vec![Event::PointerMoved(over), wheel]);
                for _ in 0..12 {
                    self.frame(Vec::new());
                }
            }
            panic!("{name:?} never came into view");
        }
    }

    #[test]
    fn typed_blocks_are_checked_before_they_are_sent() {
        let (mut robot, saved) = open(Page::Rules, demo());
        robot.scroll_to("Unblock ads.example.net");
        robot.click_last("Add");
        robot.settle();
        for wrong in [
            "example.com",
            "0.0.0.0/0",
            "::/0",
            "203.0.113.0/40",
            "127.0.0.1",
        ] {
            robot.fill("Address or range", wrong);
            assert!(!robot.enabled("Block"), "{wrong} was accepted");
        }
        robot.fill("Address or range", "203.0.113.9/24");
        robot.fill("Port", "443");
        robot.click("UDP");
        robot.fill("Name", "Test range");
        robot.click("Block");
        let expected = Request::AddBlock {
            destination: Destination {
                ip: Some("203.0.113.0".parse().unwrap()),
                prefix: 24,
                protocol: Some(Protocol::Udp),
                port: Some(443),
            },
            label: "Test range".into(),
        };
        assert_eq!(robot.wait_for(&saved, 1), expected);
    }

    impl Robot {
        /// Clicks a control of the dialog, not one of the same name behind it.
        pub(super) fn click_in_dialog(&mut self, name: &str) {
            let dialog = 392.0..888.0;
            let named = self.nodes.iter().filter(|(_, n)| n.label() == Some(name));
            let mut bounds = named.filter_map(|(_, n)| n.bounds());
            let own = bounds.find(|b| dialog.contains(&b.x0) && dialog.contains(&b.x1));
            let b = own.unwrap_or_else(|| panic!("no {name:?} in the dialog"));
            let center = egui::pos2(((b.x0 + b.x1) / 2.0) as f32, ((b.y0 + b.y1) / 2.0) as f32);
            self.click_at(center);
        }

        /// Clicks the lowest of several controls with the same name.
        pub(super) fn click_last(&mut self, name: &str) {
            let named = self.nodes.iter().filter(|(_, n)| n.label() == Some(name));
            let bounds = named.filter_map(|(_, n)| n.bounds());
            let lowest = bounds.max_by(|a, b| a.y0.total_cmp(&b.y0)).unwrap();
            let center = egui::pos2(
                ((lowest.x0 + lowest.x1) / 2.0) as f32,
                ((lowest.y0 + lowest.y1) / 2.0) as f32,
            );
            self.click_at(center);
        }
    }

    #[test]
    fn networks_open_on_the_main_connection_and_show_what_is_picked() {
        let (mut robot, saved) = open(Page::Networks, demo());
        assert_eq!(robot.app.networks.picked, None);
        assert!(
            robot
                .find("Limit or block Google Chrome on Home-5G")
                .is_some()
        );
        robot.click("Show Office VPN");
        robot.settle();
        assert_eq!(robot.app.networks.picked, Some(Pick::Network(2)));
        assert!(
            robot
                .find("Limit or block Microsoft Teams on Office VPN")
                .is_some()
        );
        robot.click("Show v2ray");
        robot.settle();
        assert!(robot.find("Limit or block Google Chrome").is_some());
        // A network that is away can still be given rules.
        robot.click("Show Office");
        robot.settle();
        robot.scroll_to("Block internet on this network");
        robot.click("Block internet on this network");
        let expected = set_rule(None, Some(OFFICE), blocked());
        assert_eq!(robot.wait_for(&saved, 1), expected);
        assert!(
            robot.find("Unblock").is_none(),
            "nothing is blocked right now"
        );
        robot.app.networks.picked = Some(Pick::Network(99));
        robot.settle();
        assert!(
            robot
                .find("Limit or block Google Chrome on Home-5G")
                .is_some()
        );
    }

    #[test]
    fn an_app_is_limited_from_a_network() {
        let (mut robot, saved) = open(Page::Networks, demo());
        robot.click("Limit or block Google Chrome on Home-5G");
        robot.settle();
        robot.click_in_dialog("Limit upload");
        robot.click("Save");
        let rule = Rule {
            up_limit: Some(1 << 20),
            ..Rule::default()
        };
        let expected = set_rule(Some(CHROME), Some(HOME), rule);
        assert_eq!(robot.wait_for(&saved, 1), expected);
    }

    #[test]
    fn rules_for_networks_that_are_gone_can_be_removed() {
        let mut demo = demo();
        let target = target(Some(STEAM), Some(77));
        demo.rules.push((always(target), blocked()));
        let (mut robot, saved) = open(Page::Rules, demo);
        robot.scroll_to("Remove rule for Steam on Unknown network");
        robot.click("Remove rule for Steam on Unknown network");
        let expected = set_rule(Some(STEAM), Some(77), Rule::default());
        assert_eq!(robot.wait_for(&saved, 1), expected);
    }
    #[test]
    fn allowances_running_low_are_told_and_listed() {
        // The demo has used 306 GB on this network this month.
        for (gigabytes, message, entry) in [
            (
                370,
                Some("Data allowance nearly used up"),
                "Home-5G: 82% used",
            ),
            (300, Some("Data allowance used up"), "Home-5G: used up"),
            (600, None, ""),
        ] {
            let mut demo = demo();
            demo.allowances = vec![(Some(HOME), monthly(gigabytes, OnceUsed::Warn))];
            let (mut robot, _) = open(Page::Apps, demo);
            // A toast; the section of the same name has a row with a longer one.
            let labels = robot.labels("Data allowance ");
            let told = labels.first();
            match message {
                Some(text) => assert!(told.is_some_and(|l| l.starts_with(text)), "{told:?}"),
                None => assert_eq!(told, None),
            }
            robot.click("News");
            robot.settle();
            if message.is_some() {
                robot.click(entry);
                robot.settle();
                assert_eq!(robot.app.page, Page::Rules);
            } else {
                assert!(robot.labels("Home-5G: ").is_empty());
            }
        }
    }

    #[test]
    fn the_longest_dialog_fits_the_smallest_window() {
        use crate::pages::dialogs::Dialog;
        let (mut robot, _) = open(Page::Rules, demo());
        robot.size = crate::app::MIN_SIZE;
        let allowance = Allowance {
            period: Period::Month { day: 31 },
            ..monthly(
                100,
                OnceUsed::Slow {
                    down_limit: Some(1 << 20),
                    up_limit: Some(1 << 20),
                },
            )
        };
        let mut dialog = Dialog::allowance(Some(HOME), Some(allowance), 0);
        dialog.error = Some("the driver could not be loaded because it is blocked".into());
        robot.app.dialog = Some(dialog);
        robot.settle();
        let (top, bottom) = (robot.center("Close dialog").y, robot.center("Save").y);
        assert!(top > 25.0, "the top is cut off: {top}");
        assert!(bottom < robot.size.y - 25.0, "the end is cut off: {bottom}");
        assert!(bottom - top > 400.0, "all of it is there");
    }
}
