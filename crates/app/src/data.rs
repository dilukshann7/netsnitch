//! Everything the UI knows, and the worker threads that find it out.
//!
//! Pages ask for data with [`Data::get`] every frame. The answer comes from a
//! cache, and a stale or missing entry is refetched in the background, so the
//! UI thread never waits for the service. Analyses can take seconds and have a
//! thread and a connection of their own, so they never hold up the live graph.

use std::collections::{HashMap, VecDeque};
use std::io;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use jiff::Zoned;
use netsnitch_protocol::{
    Access, ActiveNetwork, AllowanceState, AppGroup, AppGroupId, AppId, AppInfo, Catalog, Client,
    NetworkId, NetworkInfo, NetworkKind, OnceUsed, Request, Response, Rule, RuleKey, Schedule,
    Scope, Scoped, Status, TICK_HISTORY, Target, Tick, Traffic, active_rules, attribute,
};

use crate::demo::Demo;
use crate::policy::{Members, Policy, Verdict, Way, applying};
use crate::schedule::{self, Moment};
use crate::time::Clock;

/// Something that answers requests: the service, or generated demo data.
pub trait Backend: Send {
    fn request(&mut self, request: &Request) -> io::Result<Response>;
}

impl Backend for Client {
    fn request(&mut self, request: &Request) -> io::Result<Response> {
        Client::request(self, request)
    }
}

pub type Connect = Arc<dyn Fn() -> io::Result<Box<dyn Backend>> + Send + Sync>;

/// The service, or something that makes up what it would say.
pub fn source(demo: bool) -> Connect {
    if demo {
        let demo = Demo::new(Clock::System);
        Arc::new(move || Ok(Box::new(demo.clone())))
    } else {
        Arc::new(|| Client::connect().map(|c| Box::new(c) as Box<dyn Backend>))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Link {
    Connecting,
    Online,
    /// Nothing is listening: not installed, or stopped.
    NotRunning,
    Denied,
    WrongVersion,
    Lost(String),
}

impl Link {
    fn from_error(error: &io::Error) -> Self {
        const ERROR_PIPE_BUSY: i32 = 231;
        match error.kind() {
            io::ErrorKind::NotFound => Self::NotRunning,
            io::ErrorKind::PermissionDenied => Self::Denied,
            io::ErrorKind::Unsupported | io::ErrorKind::InvalidData => Self::WrongVersion,
            _ if error.raw_os_error() == Some(ERROR_PIPE_BUSY) => Self::Connecting,
            _ => Self::Lost(error.to_string()),
        }
    }
}

enum Command {
    Fetch(Request),
    /// Anything that changes rules, groups, blocks or allowances.
    Change(Request),
    /// Skip the wait before the next connection attempt.
    Reconnect,
}

enum Event {
    Link(Link),
    Live(Vec<Tick>, Status),
    Catalog(Catalog),
    Fetched(Request, Result<Arc<Response>, String>),
    Changed(Request, Result<Response, String>),
}

struct Entry {
    request: Request,
    value: Option<Arc<Response>>,
    fetched: Option<Instant>,
    used: Instant,
    in_flight: bool,
    /// The frame that last asked for a newer answer than there is.
    wanted: u64,
    /// Why the last attempt brought nothing.
    error: Option<String>,
}

impl Entry {
    fn is_analysis(&self) -> bool {
        matches!(self.request, Request::Analyze { .. })
    }
}

const POLL: Duration = Duration::from_secs(1);
const RETRY: Duration = Duration::from_secs(2);
/// How soon to repeat a question the service refused.
const RETRY_ANSWER: Duration = Duration::from_secs(5);
/// Cached answers nobody asked for in this long are dropped.
const FORGET: Duration = Duration::from_secs(60);

pub struct Data {
    pub link: Link,
    /// False until the first catalog arrives, so pages can tell "empty" from
    /// "not loaded yet".
    pub loaded: bool,
    pub status: Option<Status>,
    pub catalog: Catalog,
    pub ticks: VecDeque<Tick>,
    /// When the newest tick arrived, for scrolling between ticks.
    pub tick_at: Instant,
    /// Changes the service has answered, for the UI to report.
    pub changes: Vec<(Request, Result<Response, String>)>,
    /// Changes still waiting for their answer.
    pending: Vec<Request>,
    /// How each app last reached the internet.
    routes: HashMap<AppId, Scope>,
    members: Members,
    /// The rules that apply at `moment`.
    applying: Vec<(Target, Rule)>,
    moment: Moment,
    /// When the next schedule begins or ends.
    next_turn: Option<Zoned>,
    /// `applying` is from before the newest catalog.
    outdated: bool,
    apps: HashMap<AppId, usize>,
    networks: HashMap<NetworkId, usize>,
    cache: Vec<Entry>,
    /// Counts frames, to tell who is still waiting for an answer.
    frame: u64,
    commands: Sender<Command>,
    questions: Sender<Request>,
    events: Receiver<Event>,
}

fn carriers(catalog: &Catalog) -> Vec<AppId> {
    let carriers = catalog.apps.iter().filter(|a| a.carrier);
    let mut carriers: Vec<_> = carriers.map(|a| a.id).collect();
    carriers.sort_unstable();
    carriers
}

impl Data {
    /// Starts the worker. `wake` is called after every event so the UI redraws.
    pub fn spawn(connect: Connect, wake: impl Fn() + Clone + Send + 'static) -> Self {
        let (commands, inbox) = mpsc::channel();
        let (questions, asked) = mpsc::channel();
        let (outbox, events) = mpsc::channel();
        let analyst = Analyst {
            asked,
            outbox: outbox.clone(),
            wake: wake.clone(),
            connect: connect.clone(),
        };
        std::thread::Builder::new()
            .name("analyses".into())
            .spawn(move || analyst.run())
            .expect("the system can start a thread");
        std::thread::Builder::new()
            .name("service-link".into())
            .spawn(move || {
                Worker {
                    inbox,
                    outbox,
                    wake,
                    last_seq: 0,
                    revision: None,
                }
                .run(connect)
            })
            .expect("the system can start a thread");
        Self::new(commands, questions, events)
    }

    fn new(commands: Sender<Command>, questions: Sender<Request>, events: Receiver<Event>) -> Self {
        Self {
            link: Link::Connecting,
            loaded: false,
            status: None,
            catalog: Catalog::default(),
            ticks: VecDeque::new(),
            tick_at: Instant::now(),
            changes: Vec::new(),
            pending: Vec::new(),
            routes: HashMap::new(),
            members: Members::default(),
            applying: Vec::new(),
            moment: (0, 0),
            next_turn: None,
            outdated: true,
            apps: HashMap::new(),
            networks: HashMap::new(),
            cache: Vec::new(),
            frame: 1,
            commands,
            questions,
            events,
        }
    }

    /// Without any service, for tests that say themselves what it knows.
    #[cfg(test)]
    pub fn unconnected() -> Self {
        let (commands, _) = mpsc::channel();
        let (questions, _) = mpsc::channel();
        let (_, events) = mpsc::channel();
        Self::new(commands, questions, events)
    }

    #[cfg(test)]
    pub fn show(&mut self, link: Link, status: Status, catalog: Catalog) {
        self.apply(Event::Catalog(catalog));
        self.apply(Event::Live(Vec::new(), status));
        self.apply(Event::Link(link));
    }

    /// Answers everything that was asked, in place of the service.
    #[cfg(test)]
    pub fn serve(&mut self, answer: impl Fn(&Request) -> Response) {
        let asked: Vec<_> = self.cache.iter().map(|e| e.request.clone()).collect();
        for request in asked {
            let result = Ok(Arc::new(answer(&request)));
            self.apply(Event::Fetched(request, result));
        }
    }

    /// Applies everything the worker sent since the last frame.
    pub fn pump(&mut self) {
        self.frame += 1;
        while let Ok(event) = self.events.try_recv() {
            self.apply(event);
        }
        self.cache
            .retain(|e| e.in_flight || e.used.elapsed() < FORGET);
    }

    fn apply(&mut self, event: Event) {
        match event {
            Event::Link(link) => {
                if link != Link::Online {
                    // The worker drops queued requests when the link breaks.
                    self.cache.iter_mut().for_each(|e| e.in_flight = false);
                }
                self.link = link;
            }
            Event::Live(ticks, status) => {
                if let (Some(first), Some(last)) = (ticks.first(), self.ticks.back())
                    && first.seq <= last.seq
                {
                    self.ticks.clear(); // the service restarted
                }
                for tick in &ticks {
                    self.learn_routes(&tick.apps, true);
                }
                if !ticks.is_empty() {
                    self.tick_at = Instant::now();
                }
                self.ticks.extend(ticks);
                while self.ticks.len() > TICK_HISTORY {
                    self.ticks.pop_front();
                }
                self.status = Some(status);
            }
            Event::Catalog(catalog) => {
                self.apps = catalog
                    .apps
                    .iter()
                    .enumerate()
                    .map(|(i, a)| (a.id, i))
                    .collect();
                self.networks = catalog
                    .networks
                    .iter()
                    .enumerate()
                    .map(|(i, n)| (n.id, i))
                    .collect();
                let recounted = carriers(&catalog) != carriers(&self.catalog);
                if recounted || catalog.groups != self.catalog.groups {
                    // What was found out about a group was about other apps,
                    // and a new VPN or proxy changes everyone's numbers.
                    let about = |r: &Request| matches!(r, Request::Analyze { filter, .. } if recounted || filter.group.is_some());
                    let stale = self.cache.iter_mut().filter(|e| about(&e.request));
                    stale.for_each(|e| e.fetched = None);
                }
                self.members = Members::of(&catalog);
                self.catalog = catalog;
                self.outdated = true;
                self.loaded = true;
            }
            Event::Fetched(request, result) => {
                if let Ok(Response::Totals(rows)) = result.as_deref() {
                    self.learn_routes(rows, false);
                }
                if let Some(entry) = self.cache.iter_mut().find(|e| e.request == request) {
                    entry.in_flight = false;
                    entry.fetched = Some(Instant::now());
                    match result {
                        Ok(value) => (entry.value, entry.error) = (Some(value), None),
                        Err(error) => entry.error = Some(error),
                    }
                }
            }
            Event::Changed(request, result) => {
                if let Some(i) = self.pending.iter().position(|r| *r == request) {
                    self.pending.remove(i);
                }
                self.changes.push((request, result));
            }
        }
    }

    /// The last known answer, refetched when older than `max_age`.
    pub fn get(&mut self, request: Request, max_age: Duration) -> Option<Arc<Response>> {
        let index = match self.cache.iter().position(|e| e.request == request) {
            Some(index) => index,
            None => {
                self.cache.push(Entry {
                    request,
                    value: None,
                    fetched: None,
                    used: Instant::now(),
                    in_flight: false,
                    wanted: 0,
                    error: None,
                });
                self.cache.len() - 1
            }
        };
        let entry = &mut self.cache[index];
        entry.used = Instant::now();
        let max_age = if entry.error.is_some() {
            max_age.min(RETRY_ANSWER)
        } else {
            max_age
        };
        if entry.fetched.is_none_or(|at| at.elapsed() >= max_age) {
            entry.wanted = self.frame;
        }
        entry.value.clone()
    }

    /// Why a request has no answer, if the service refused it.
    pub fn error(&self, request: &Request) -> Option<&str> {
        let entry = self.cache.iter().find(|e| e.request == *request)?;
        entry.error.as_deref()
    }

    /// Sends what this frame asked for. Of the analyses only one goes out at a
    /// time: by the time it is answered, the person may have moved on, and
    /// what nobody waits for any more is never asked.
    pub fn flush(&mut self) {
        if self.link != Link::Online {
            return;
        }
        let mut analysing = self.cache.iter().any(|e| e.in_flight && e.is_analysis());
        for entry in &mut self.cache {
            if entry.in_flight || entry.wanted != self.frame {
                continue;
            }
            let request = entry.request.clone();
            entry.in_flight = if !entry.is_analysis() {
                self.commands.send(Command::Fetch(request)).is_ok()
            } else if !analysing {
                analysing = true;
                self.questions.send(request).is_ok()
            } else {
                false
            };
        }
    }

    /// Some answer is still on its way.
    pub fn busy(&self) -> bool {
        let waiting = |e: &Entry| e.in_flight || e.wanted == self.frame;
        self.link == Link::Online && self.cache.iter().any(waiting)
    }

    /// Asks for a change. The answer turns up in [`Self::changes`].
    pub fn change(&mut self, request: Request) {
        self.pending.push(request.clone());
        let _ = self.commands.send(Command::Change(request));
    }

    /// Whether a new rule for this target is on its way.
    pub fn is_changing(&self, target: Target) -> bool {
        let about = |r: &Request| matches!(r, Request::SetRule { key, .. } if key.target == target);
        self.pending.iter().any(about)
    }

    /// What the person said about an app being a VPN or proxy, even if that is
    /// still on its way.
    pub fn carrier_choice(&self, app: AppId) -> Option<bool> {
        let about = |r: &Request| match r {
            Request::SetCarrier { app: own, carrier } if *own == app => Some(*carrier),
            _ => None,
        };
        let pending = self.pending.iter().rev().find_map(about);
        pending.unwrap_or_else(|| self.app(app)?.carrier_choice)
    }

    pub fn reconnect(&self) {
        let _ = self.commands.send(Command::Reconnect);
    }

    pub fn app(&self, id: AppId) -> Option<&AppInfo> {
        self.apps.get(&id).map(|i| &self.catalog.apps[*i])
    }

    /// Two programs in different folders can go by the same name.
    pub fn shares_name(&self, app: &AppInfo) -> bool {
        self.catalog
            .apps
            .iter()
            .any(|other| other.id != app.id && other.name == app.name)
    }

    pub fn app_name(&self, id: AppId) -> &str {
        self.app(id).map_or("Unknown app", |a| &a.name)
    }

    pub fn network(&self, id: NetworkId) -> Option<&NetworkInfo> {
        self.networks.get(&id).map(|i| &self.catalog.networks[*i])
    }

    pub fn network_name(&self, id: NetworkId) -> &str {
        self.network(id).map_or("Unknown network", |n| &n.name)
    }

    /// Address details, if the network is connected.
    pub fn active(&self, id: NetworkId) -> Option<&ActiveNetwork> {
        self.catalog.active.iter().find(|a| a.id == id)
    }

    /// The network ordinary traffic leaves through.
    pub fn main_network(&self) -> Option<NetworkId> {
        let main = self.catalog.active.iter().find(|a| a.default_route);
        main.map(|a| a.id)
    }

    pub fn group(&self, id: AppGroupId) -> Option<&AppGroup> {
        self.catalog.groups.iter().find(|g| g.id == id)
    }

    pub fn group_name(&self, id: AppGroupId) -> &str {
        self.group(id).map_or("Unknown group", |g| &g.name)
    }

    /// The groups an app is in.
    pub fn groups_of(&self, app: AppId) -> &[AppGroupId] {
        self.members.groups(app)
    }

    /// Works out which rules apply now. Everything that shows a current state
    /// goes by this, so it comes before drawing.
    pub fn tell_time(&mut self, now: &Zoned) {
        let moment = schedule::moment(now);
        if !self.outdated && moment == self.moment {
            return;
        }
        self.outdated = false;
        self.moment = moment;
        self.applying = applying(&self.catalog.rules, moment);
        let schedules: Vec<_> = self.schedules().collect();
        let on = |(weekday, minute): Moment| {
            let active = schedules.iter().map(move |s| s.is_active(weekday, minute));
            active.collect::<Vec<_>>()
        };
        let before = on(moment);
        let schedules = schedules.iter().copied();
        self.next_turn = schedule::next(schedules, now, |at| on(at) != before);
    }

    fn schedules(&self) -> impl Iterator<Item = Schedule> {
        let rules = self.catalog.rules.iter();
        rules.filter_map(|(key, _)| key.schedule)
    }

    /// How long nothing changes by itself, if a schedule is going to.
    pub fn quiet_for(&self, now: &Zoned) -> Option<Duration> {
        let next = self.next_turn.as_ref()?;
        let rest = next.timestamp().duration_since(now.timestamp());
        // Never a moment early, which would only find that it is not yet time.
        Some(Duration::try_from(rest).unwrap_or_default() + Duration::from_millis(20))
    }

    /// One rule as it was saved, whether or not it applies now.
    pub fn saved(&self, key: RuleKey) -> Rule {
        let mut rules = self.catalog.rules.iter();
        rules
            .find(|(own, _)| *own == key)
            .map_or(Rule::default(), |(_, r)| *r)
    }

    /// A target's rule for all the time.
    pub fn rule(&self, target: Target) -> Rule {
        self.saved(RuleKey {
            target,
            schedule: None,
        })
    }

    /// What applies to a target right now, all of its rules considered.
    pub fn current(&self, target: Target) -> Rule {
        let mut rules = self.applying.iter();
        rules
            .find(|(own, _)| *own == target)
            .map_or(Rule::default(), |(_, r)| *r)
    }

    /// Every rule that applies right now.
    pub fn applying(&self) -> &[(Target, Rule)] {
        &self.applying
    }

    /// A target's rules for certain times.
    pub fn scheduled(&self, target: Target) -> Vec<(Schedule, Rule)> {
        let rules = self.catalog.rules.iter();
        let own = rules.filter(|(key, _)| key.target == target);
        let mut own: Vec<_> = own
            .filter_map(|(k, r)| k.schedule.map(|s| (s, *r)))
            .collect();
        own.sort_by_key(|(schedule, _)| *schedule);
        own
    }

    /// Those of them that apply right now.
    pub fn taking_over(&self, target: Target) -> Vec<(Schedule, Rule)> {
        let (weekday, minute) = self.moment;
        let mut own = self.scheduled(target);
        own.retain(|(schedule, _)| schedule.is_active(weekday, minute));
        own
    }

    /// When schedules first make a target's rule one that is `wanted`.
    pub fn next_time(
        &self,
        target: Target,
        now: &Zoned,
        wanted: impl Fn(Rule) -> bool,
    ) -> Option<Zoned> {
        let rules = self.catalog.rules.iter();
        let own: Vec<_> = rules.filter(|(key, _)| key.target == target).collect();
        let schedules = own.iter().filter_map(|(key, _)| key.schedule);
        schedule::next(schedules, now, |(weekday, minute)| {
            let rules = own.iter().map(|(key, rule)| (key, rule));
            let rules = active_rules(rules, weekday, minute);
            wanted(rules.get(&target).copied().unwrap_or_default())
        })
    }

    pub fn allowances(&self) -> &[AllowanceState] {
        self.status.as_ref().map_or(&[], |s| &s.allowances)
    }

    pub fn allowance(&self, network: Option<NetworkId>) -> Option<&AllowanceState> {
        self.allowances().iter().find(|a| a.network == network)
    }

    pub fn policy(&self) -> Policy<'_> {
        Policy {
            rules: &self.applying,
            members: &self.members,
            allowances: self.allowances(),
            vpn_only: self.catalog.vpn_only,
        }
    }

    pub fn is_vpn(&self, id: NetworkId) -> bool {
        self.network(id).is_some_and(|n| n.kind == NetworkKind::Vpn)
    }

    /// Something holds back the internet of the whole PC right now.
    pub fn blocks_everything(&self) -> bool {
        let spent = self
            .allowance(None)
            .is_some_and(|a| a.is_used_up() && a.allowance.once_used == OnceUsed::Block);
        let blocked = self.current(Target::EVERYTHING).access == Access::Blocked;
        blocked || spent || self.catalog.vpn_only
    }

    /// The connected VPNs and running proxies, by name.
    pub fn vpns(&self) -> Vec<String> {
        let vpn = |a: &ActiveNetwork| {
            self.is_vpn(a.id)
                .then(|| self.network_name(a.id).to_owned())
        };
        let proxies = self.catalog.proxies.iter();
        let proxies = proxies.map(|p| self.app_name(p.app).to_owned());
        self.catalog
            .active
            .iter()
            .filter_map(vpn)
            .chain(proxies)
            .collect()
    }

    /// How an app gets online, as far as it was seen doing so.
    pub fn way(&self, app: AppId) -> Way {
        let scope = self.routes.get(&app).copied().unwrap_or(Scope::Internet);
        let proxies = &self.catalog.proxies;
        let proxy = proxies.iter().find(|p| p.system_proxy).or(proxies.first());
        let proxy = proxy.map(|p| p.app).filter(|p| *p != app);
        let scope = match (scope, proxy) {
            (Scope::Proxied, None) => Scope::Internet,
            (scope, _) => scope,
        };
        let vpn = |a: &&ActiveNetwork| self.is_vpn(a.id);
        let network = match scope {
            Scope::Vpn => self.catalog.active.iter().find(vpn).map(|a| a.id),
            _ => self.main_network(),
        };
        Way {
            app,
            carrier: self
                .app(app)
                .is_some_and(|a| a.carrier && a.can_pass_vpn_only()),
            network,
            scope,
            proxy: proxy.filter(|_| scope == Scope::Proxied),
        }
    }

    pub fn verdict(&self, app: AppId) -> Verdict {
        self.policy().judge(self.way(app))
    }

    /// The same, supposing the app used this network.
    pub fn verdict_on(&self, app: AppId, network: NetworkId) -> Verdict {
        let way = self.way(app);
        let scope = match (self.is_vpn(network), way.scope) {
            (true, _) => Scope::Vpn,
            (false, Scope::Vpn) => Scope::Internet,
            (false, scope) => scope,
        };
        self.policy().judge(Way {
            network: Some(network),
            scope,
            ..way
        })
    }

    /// Notes the route that carried most of an app's traffic.
    fn learn_routes(&mut self, rows: &[(AppId, Scoped)], replace: bool) {
        for (app, bytes) in rows {
            let ways = [
                (bytes.internet, Scope::Internet),
                (bytes.vpn, Scope::Vpn),
                (bytes.proxied, Scope::Proxied),
            ];
            let most = ways.into_iter().max_by_key(|(t, _)| t.total());
            if let Some((_, scope)) = most.filter(|(t, _)| !t.is_zero()) {
                if replace {
                    self.routes.insert(*app, scope);
                } else {
                    self.routes.entry(*app).or_insert(scope);
                }
            }
        }
    }

    /// Splits raw per-app rows so that VPN and proxy bytes count once, biggest
    /// user first.
    pub fn split(&self, rows: &[(AppId, Scoped)]) -> Vec<(AppId, Traffic)> {
        let input: Vec<_> = rows
            .iter()
            .map(|(id, bytes)| (*bytes, self.app(*id).is_some_and(|a| a.carrier)))
            .collect();
        let mut split: Vec<_> = rows
            .iter()
            .map(|(id, _)| *id)
            .zip(attribute(&input))
            .collect();
        split.sort_by_key(|(id, t)| (std::cmp::Reverse(t.total()), *id));
        split
    }

    /// Bytes per second by app over the newest tick.
    pub fn rates(&self) -> Vec<(AppId, f64, f64)> {
        let Some(tick) = self.ticks.back() else {
            return Vec::new();
        };
        self.split(&tick.apps)
            .into_iter()
            .filter(|(_, t)| !t.is_zero())
            .map(|(id, t)| {
                let (down, up) = crate::format::scaled(t, tick.interval_ms);
                (id, down, up)
            })
            .collect()
    }
}

struct Worker<W> {
    inbox: Receiver<Command>,
    outbox: Sender<Event>,
    wake: W,
    last_seq: u64,
    revision: Option<u64>,
}

/// The UI side is gone, so the worker should stop.
struct Closed;

impl<W: Fn()> Worker<W> {
    fn run(mut self, connect: Connect) {
        loop {
            let link = match connect() {
                Ok(backend) => match self.serve(backend) {
                    Ok(error) => Link::from_error(&error),
                    Err(Closed) => return,
                },
                Err(error) => match error.kind() {
                    // A refusal during the handshake means a different build.
                    io::ErrorKind::Other => Link::WrongVersion,
                    _ => Link::from_error(&error),
                },
            };
            if self.send(Event::Link(link)).is_err() || self.pause().is_err() {
                return;
            }
        }
    }

    fn send(&self, event: Event) -> Result<(), Closed> {
        self.outbox.send(event).map_err(|_| Closed)?;
        (self.wake)();
        Ok(())
    }

    /// Waits before reconnecting. Requests made meanwhile are dropped; the
    /// cache asks again once the link is back.
    fn pause(&self) -> Result<(), Closed> {
        let until = Instant::now() + RETRY;
        loop {
            match self
                .inbox
                .recv_timeout(until.saturating_duration_since(Instant::now()))
            {
                Ok(Command::Reconnect) | Err(RecvTimeoutError::Timeout) => return Ok(()),
                Ok(Command::Change(request)) => self.send(Event::Changed(
                    request,
                    Err("the recording service is not running".into()),
                ))?,
                Ok(Command::Fetch(_)) => {}
                Err(RecvTimeoutError::Disconnected) => return Err(Closed),
            }
        }
    }

    /// Runs one connection until it breaks, returning why.
    fn serve(&mut self, mut backend: Box<dyn Backend>) -> Result<io::Error, Closed> {
        self.last_seq = 0;
        self.revision = None;
        if let Some(error) = self.poll(&mut *backend)? {
            return Ok(error);
        }
        self.send(Event::Link(Link::Online))?;
        let mut next = Instant::now() + POLL;
        loop {
            let error = match self
                .inbox
                .recv_timeout(next.saturating_duration_since(Instant::now()))
            {
                Ok(Command::Fetch(request)) => {
                    let (result, error) = answer(&mut *backend, &request);
                    self.send(Event::Fetched(request, result.map(Arc::new)))?;
                    error
                }
                Ok(Command::Change(request)) => {
                    let (result, error) = answer(&mut *backend, &request);
                    self.send(Event::Changed(request, result))?;
                    match error {
                        Some(error) => Some(error),
                        None => self.poll(&mut *backend)?,
                    }
                }
                Ok(Command::Reconnect) => None,
                Err(RecvTimeoutError::Timeout) => {
                    next += POLL;
                    if next < Instant::now() {
                        next = Instant::now() + POLL; // the PC was asleep
                    }
                    self.poll(&mut *backend)?
                }
                Err(RecvTimeoutError::Disconnected) => return Err(Closed),
            };
            if let Some(error) = error {
                return Ok(error);
            }
        }
    }

    /// Fetches new ticks, and the catalog if it changed.
    fn poll(&mut self, backend: &mut dyn Backend) -> Result<Option<io::Error>, Closed> {
        let (ticks, status) = match backend.request(&Request::Live {
            after: self.last_seq,
        }) {
            Ok(Response::Live { ticks, status }) => (ticks, status),
            Ok(_) => return Ok(Some(unexpected())),
            Err(error) => return Ok(Some(error)),
        };
        if self.revision != Some(status.catalog_revision) {
            match backend.request(&Request::Catalog) {
                Ok(Response::Catalog(catalog)) => {
                    self.revision = Some(status.catalog_revision);
                    self.send(Event::Catalog(catalog))?;
                }
                Ok(_) => return Ok(Some(unexpected())),
                Err(error) => return Ok(Some(error)),
            }
        }
        if let Some(last) = ticks.last() {
            self.last_seq = last.seq;
        }
        self.send(Event::Live(ticks, status))?;
        Ok(None)
    }
}

/// Answers analyses one after the other.
struct Analyst<W> {
    asked: Receiver<Request>,
    outbox: Sender<Event>,
    wake: W,
    connect: Connect,
}

impl<W: Fn()> Analyst<W> {
    fn run(self) {
        let mut backend = None;
        while let Ok(request) = self.asked.recv() {
            let result = self.ask(&mut backend, &request).map(Arc::new);
            if self.outbox.send(Event::Fetched(request, result)).is_err() {
                return;
            }
            (self.wake)();
        }
    }

    fn ask(
        &self,
        backend: &mut Option<Box<dyn Backend>>,
        request: &Request,
    ) -> Result<Response, String> {
        if let Some(open) = backend {
            let (result, broken) = answer(&mut **open, request);
            if broken.is_none() {
                return result;
            }
        }
        // None yet, or from before the service restarted.
        *backend = None;
        let open = backend.insert((self.connect)().map_err(|e| e.to_string())?);
        let (result, broken) = answer(&mut **open, request);
        if broken.is_some() {
            *backend = None;
        }
        result
    }
}

fn unexpected() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "unexpected answer from the service",
    )
}

/// Splits a refusal, after which the connection still works, from a failure.
fn answer(
    backend: &mut dyn Backend,
    request: &Request,
) -> (Result<Response, String>, Option<io::Error>) {
    match backend.request(request) {
        Ok(response) => (Ok(response), None),
        Err(error) if error.kind() == io::ErrorKind::Other => (Err(error.to_string()), None),
        Err(error) => (Err(error.to_string()), Some(error)),
    }
}
