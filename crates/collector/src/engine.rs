//! Turns captured events into per-app usage once a second, answers the UI's
//! questions and applies its rules.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use jiff::Zoned;
use netsnitch_protocol::*;

use crate::analysis::{self, Query};
use crate::blocker::Blocker;
use crate::etw::{Batch, Capture};
use crate::limiter::{Limiter, Limits, Plan};
use crate::net::{self, AddressMap, Socket};
use crate::policy::{self, Gate, Interface, Program};
use crate::process::{self, Identity, Processes};
use crate::store::{Detail, DetailKey, Pending, Store, bucket_of};

const TICK: Duration = Duration::from_secs(1);
/// Adapters, proxy settings and lost events are looked at every few ticks.
const SLOW_TICKS: u64 = 5;
const FLUSH_TICKS: u64 = 10;
/// Pause before trying a driver again that did not load.
const LIMITER_RETRY: Duration = Duration::from_secs(30);
const PRUNE_TICKS: u64 = 6 * 3600;
const COMPACT_TICKS: u64 = 1800;
/// UDP peers are listed as connections for this many ticks after going quiet.
const UDP_PEER_TICKS: u64 = 20;
/// Reverse lookups waiting at most. More are simply asked for later.
const MAX_LOOKUPS: usize = 64;

pub struct Engine {
    state: Mutex<State>,
    /// Always locked before `state`, never while holding it: starting and
    /// stopping the limiter takes a moment.
    enforcer: Mutex<Enforcer>,
    /// A connection of its own, so that a long analysis does not hold up the
    /// recording.
    reader: Mutex<rusqlite::Connection>,
    /// Where WinDivert.dll and its driver are.
    folder: PathBuf,
}

#[derive(Default)]
struct Enforcer {
    limiter: Option<Limiter>,
    /// When and why the limiter last failed to start.
    failure: Option<(Instant, String)>,
    blocker: Option<Blocker>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct FlowKey {
    pid: u32,
    protocol: Protocol,
    local: SocketAddr,
    remote: SocketAddr,
}

#[derive(Default)]
struct Flow {
    bytes: Traffic,
    rate: Traffic,
    last_tick: u64,
}

struct State {
    store: Store,
    pending: Pending,
    processes: Processes,
    /// By identity key.
    apps: HashMap<String, AppInfo>,
    networks: HashMap<String, NetworkInfo>,
    /// All of them, whether or not they apply right now.
    rules: HashMap<RuleKey, Rule>,
    /// By name.
    groups: Vec<AppGroup>,
    blocks: Vec<Block>,
    vpn_only: bool,
    allowances: Vec<AllowanceState>,
    interfaces: Vec<Interface>,
    addresses: AddressMap,
    active: Vec<ActiveNetwork>,
    /// Adapters whose network Windows has not named yet, and since when.
    unnamed: HashMap<String, Instant>,
    sockets: Vec<Socket>,
    system_proxy_ports: HashSet<u16>,
    carrier_pids: HashSet<u32>,
    proxy_ports: HashSet<u16>,
    proxies: Vec<ProxyInfo>,
    flows: HashMap<FlowKey, Flow>,
    /// Hands addresses without a name to the reverse lookup thread.
    unnamed_hosts: Option<SyncSender<IpAddr>>,
    /// Addresses that have a name or were asked about already.
    asked_hosts: HashSet<IpAddr>,
    ticks: VecDeque<Tick>,
    seq: u64,
    revision: u64,
    lost_events: u64,
    limiter: LimiterState,
    block_error: Option<String>,
    capture_error: Option<String>,
    store_error: Option<String>,
}

impl Engine {
    pub fn new(database: &Path, folder: PathBuf) -> io::Result<Arc<Self>> {
        let store = Store::open(database, now()).map_err(io::Error::other)?;
        let state = State::new(store).map_err(io::Error::other)?;
        let reader = rusqlite::Connection::open(database).map_err(io::Error::other)?;
        reader
            .pragma_update(None, "query_only", true)
            .map_err(io::Error::other)?;
        Ok(Arc::new(Self {
            state: Mutex::new(state),
            enforcer: Mutex::default(),
            reader: Mutex::new(reader),
            folder,
        }))
    }

    /// Records until `stop` receives something or its sender is gone.
    pub fn run(self: &Arc<Self>, session: &str, stop: &Receiver<()>) {
        self.state.lock().unwrap().refresh_networks();
        self.enforce();
        self.name_hosts();
        net::watch_changes();
        let mut capture: Option<Capture> = None;
        let mut retry_at = Instant::now();
        let mut last = Instant::now();
        let mut next = last + TICK;
        loop {
            if capture.as_ref().is_none_or(Capture::ended) && Instant::now() >= retry_at {
                drop(capture.take());
                let started = Capture::start(session);
                let problem = started
                    .as_ref()
                    .err()
                    .map(|e| format!("could not record: {e}"));
                capture = started.ok();
                self.state.lock().unwrap().capture_error = problem;
                retry_at = Instant::now() + Duration::from_secs(5);
                last = Instant::now();
                next = last + TICK;
            }
            let wait = next.saturating_duration_since(Instant::now());
            if stop.recv_timeout(wait) != Err(RecvTimeoutError::Timeout) {
                break;
            }
            // After sleep or a long stall, carry on from now.
            next = (next + TICK).max(Instant::now());
            let Some(capture) = &capture else { continue };
            capture.flush();
            std::thread::sleep(Duration::from_millis(40));
            let batch = capture.take();
            let interval = last.elapsed();
            last = Instant::now();
            {
                let mut state = self.state.lock().unwrap();
                state.tick(batch, interval);
                if state.seq.is_multiple_of(SLOW_TICKS) {
                    state.lost_events = capture.lost_events();
                }
            }
            self.enforce();
        }
        drop(capture);
        *self.enforcer.lock().unwrap() = Enforcer::default();
        self.state.lock().unwrap().flush();
    }

    /// Browsers do their own DNS, so many addresses arrive without a name.
    /// Asks for those one at a time in the background.
    fn name_hosts(self: &Arc<Self>) {
        let (sender, addresses) = mpsc::sync_channel::<IpAddr>(MAX_LOOKUPS);
        let engine = Arc::downgrade(self);
        let run = move || {
            for ip in addresses {
                let name = net::reverse_lookup(ip);
                let Some(engine) = engine.upgrade() else {
                    return;
                };
                if let Some(name) = name {
                    engine
                        .state
                        .lock()
                        .unwrap()
                        .pending
                        .guesses
                        .insert(ip, (name, now()));
                }
            }
        };
        let thread = std::thread::Builder::new()
            .name("host-names".into())
            .spawn(run);
        self.state.lock().unwrap().unnamed_hosts = thread.ok().map(|_| sender);
    }

    pub fn answer(self: &Arc<Self>, request: Request) -> Response {
        let changed = {
            let mut state = self.state.lock().unwrap();
            match &request {
                Request::SetRule {
                    key,
                    rule,
                    replaces,
                } => Some(
                    state
                        .set_rule(*key, *rule, *replaces)
                        .map(|()| Response::Done),
                ),
                Request::SaveGroup { id, name, members } => {
                    Some(state.save_group(*id, name, members).map(Response::Group))
                }
                Request::RemoveGroup(id) => Some(state.remove_group(*id).map(|()| Response::Done)),
                Request::AddBlock { destination, label } => Some(
                    state
                        .add_block(*destination, label)
                        .map(|()| Response::Done),
                ),
                Request::RemoveBlock { destination } => {
                    Some(state.remove_block(*destination).map(|()| Response::Done))
                }
                Request::SetVpnOnly(on) => Some(state.set_vpn_only(*on).map(|()| Response::Done)),
                Request::SetCarrier { app, carrier } => {
                    Some(state.set_carrier(*app, *carrier).map(|()| Response::Done))
                }
                Request::SetAllowance { network, allowance } => Some(
                    state
                        .set_allowance(*network, *allowance)
                        .map(|()| Response::Done),
                ),
                _ => None,
            }
        };
        if let Some(changed) = changed {
            let answer = match changed {
                Ok(answer) => answer,
                Err(problem) => return Response::Error(problem),
            };
            // Whoever changed a rule wants to know now whether it works.
            self.enforcer.lock().unwrap().failure = None;
            self.enforce();
            return answer;
        }
        if let Request::Analyze {
            edges,
            filter,
            by,
            limit,
            series,
        } = request
        {
            return self.analyze(&edges, &filter, by, limit, series);
        }
        self.state
            .lock()
            .unwrap()
            .answer(request)
            .unwrap_or_else(Response::Error)
    }

    fn analyze(
        &self,
        edges: &[UnixTime],
        filter: &Filter,
        by: Dimension,
        limit: u32,
        series: u32,
    ) -> Response {
        if !(2..=2000).contains(&edges.len()) || !edges.is_sorted() {
            return Response::Error("an analysis needs 2 to 2000 ascending edges".into());
        }
        let (carriers, members, recording_since) = {
            let mut state = self.state.lock().unwrap();
            state.flush();
            let members = match filter.group.map(|id| state.group(id)).transpose() {
                Ok(group) => group.map(|group| group.members.clone()),
                Err(problem) => return Response::Error(problem),
            };
            let carriers = state.apps.values().filter(|app| app.carrier);
            let carriers = carriers.map(|app| app.id).collect();
            (carriers, members, state.store.recording_since)
        };
        let query = Query {
            edges,
            filter,
            by,
            limit: limit.min(1000) as usize,
            series: series as usize,
            members: members.as_deref(),
            carriers: &carriers,
            recording_since,
            now: now(),
        };
        match analysis::analyze(&self.reader.lock().unwrap(), &query) {
            Ok(found) => Response::Analysis(found),
            Err(error) => Response::Error(error.to_string()),
        }
    }

    /// Brings the limiter and the filters in line with the rules.
    fn enforce(self: &Arc<Self>) {
        let mut enforcer = self.enforcer.lock().unwrap();
        let (plan, gates) = {
            let state = self.state.lock().unwrap();
            state.enforcement(&Zoned::now())
        };

        let working = |limiter: &Limiter| !limiter.failed() && limiter.update(&plan);
        let limiter = if plan.limits.is_empty() {
            enforcer.limiter = None;
            enforcer.failure = None;
            LimiterState::Idle
        } else if enforcer.limiter.as_ref().is_some_and(working) {
            LimiterState::Running
        } else if let Some((at, reason)) = &enforcer.failure
            && at.elapsed() < LIMITER_RETRY
        {
            LimiterState::Failed(reason.clone())
        } else {
            enforcer.limiter = None;
            let started = Limiter::start(&self.folder, plan);
            enforcer.failure = started
                .as_ref()
                .err()
                .map(|e| (Instant::now(), e.to_string()));
            enforcer.limiter = started.ok();
            match &enforcer.failure {
                None => LimiterState::Running,
                Some((_, reason)) => LimiterState::Failed(reason.clone()),
            }
        };

        let mut block_error = None;
        if gates.is_empty() {
            enforcer.blocker = None;
        } else {
            if enforcer.blocker.is_none() {
                match Blocker::open() {
                    Ok(blocker) => enforcer.blocker = Some(blocker),
                    Err(error) => block_error = Some(error.to_string()),
                }
            }
            if let Some(blocker) = &mut enforcer.blocker {
                block_error = blocker.apply(&gates).err().map(|e| e.to_string());
            }
        }

        let mut state = self.state.lock().unwrap();
        state.limiter = limiter;
        state.block_error = block_error;
    }
}

impl State {
    fn new(mut store: Store) -> rusqlite::Result<Self> {
        store.compact(now())?;
        store.prune(now())?;
        let allowances = store.allowances()?;
        let mut apps: HashMap<String, AppInfo> = store.apps()?.into_iter().collect();
        // Seen by a version that did not know them for a VPN or proxy yet.
        for (key, app) in &mut apps {
            if !app.carrier && process::is_known_carrier(&app.path) {
                let service = app.service.as_deref();
                *app = store.save_app(key, &app.path, &app.name, service, true, now())?;
            }
        }
        let mut state = Self {
            apps,
            networks: store.networks()?.into_iter().collect(),
            rules: store.rules()?,
            groups: store.groups()?,
            blocks: store.blocks()?,
            vpn_only: store.vpn_only()?,
            allowances: Vec::new(),
            interfaces: Vec::new(),
            store,
            pending: Pending::default(),
            processes: Processes::default(),
            addresses: AddressMap::default(),
            active: Vec::new(),
            unnamed: HashMap::new(),
            sockets: Vec::new(),
            system_proxy_ports: HashSet::new(),
            carrier_pids: HashSet::new(),
            proxy_ports: HashSet::new(),
            proxies: Vec::new(),
            flows: HashMap::new(),
            unnamed_hosts: None,
            asked_hosts: HashSet::new(),
            ticks: VecDeque::new(),
            seq: 0,
            revision: 1,
            lost_events: 0,
            limiter: LimiterState::Idle,
            block_error: None,
            capture_error: None,
            store_error: None,
        };
        for (network, allowance, from) in allowances {
            state.start_allowance(network, allowance, from);
        }
        Ok(state)
    }

    fn tick(&mut self, batch: Batch, interval: Duration) {
        self.seq += 1;
        let time = now();
        let bucket = bucket_of(time);
        let interval_ms = (interval.as_millis() as u64).max(1);

        for (pid, image) in &batch.started {
            self.processes.started(*pid, image);
        }
        for (ip, name) in batch.lookups {
            self.pending.hosts.insert(ip, (name, time));
        }
        let stranger = |flow: &crate::etw::RawFlow| (flow.source.ip(), flow.destination.ip());
        let outdated = batch
            .flows
            .keys()
            .map(stranger)
            .any(|(a, b)| self.addresses.is_stranger(a, b));
        let slow = self.seq % SLOW_TICKS == 1;
        if slow || outdated || net::changed() {
            self.refresh_networks();
        }
        if slow {
            self.system_proxy_ports = net::system_proxy_ports();
        }
        if let Ok(sockets) = net::sockets() {
            self.sockets = sockets;
        }
        self.refresh_proxies();

        let mut tick = Tick {
            seq: self.seq,
            time,
            interval_ms: interval_ms as u32,
            ..Default::default()
        };
        let main_network = self.main_network();
        let mut internet: HashMap<NetworkId, Traffic> = HashMap::new();
        let listening: HashSet<(u32, u16)> = self
            .sockets
            .iter()
            .filter(|socket| socket.state == ConnectionState::Listening)
            .map(|socket| (socket.pid, socket.local.port()))
            .collect();
        let mut apps: HashMap<AppId, Scoped> = HashMap::new();
        let mut networks: HashMap<NetworkId, Traffic> = HashMap::new();
        for (raw, bytes) in batch.flows {
            if bytes.is_zero() {
                continue;
            }
            let (local, remote) = self.addresses.orient(raw.source, raw.destination);
            let scope = self.scope(raw.pid, local, remote);
            let identity = self.processes.identify(raw.pid);
            let Some(app) = self.app_id(&identity) else {
                continue;
            };
            let network = match scope {
                // Loopback has no network. The proxy passes it on over this one.
                Scope::Proxied => main_network,
                _ => self.addresses.network(local.ip()).filter(|&id| id != 0),
            };

            let key = FlowKey {
                pid: raw.pid,
                protocol: raw.protocol,
                local,
                remote,
            };
            let new = !self.flows.contains_key(&key);
            let flow = self.flows.entry(key).or_default();
            flow.bytes += bytes;
            flow.last_tick = self.seq;
            flow.rate = Traffic {
                down: bytes.down * 1000 / interval_ms,
                up: bytes.up * 1000 / interval_ms,
            };

            *apps.entry(app).or_default().get_mut(scope) += bytes;
            *tick.total.get_mut(scope) += bytes;
            *self
                .pending
                .usage
                .entry((bucket, app, network.unwrap_or(0), scope))
                .or_default() += bytes;
            if let (Scope::Internet, Some(network)) = (scope, network) {
                *internet.entry(network).or_default() += bytes;
            }
            if scope != Scope::Local {
                if matches!(scope, Scope::Internet | Scope::Vpn) {
                    self.want_name(remote.ip());
                }
                let key = DetailKey {
                    minute: time - time.rem_euclid(60),
                    app,
                    network: network.unwrap_or(0),
                    scope,
                    ip: remote.ip(),
                    service: service_of(raw.protocol, local, remote, |port| {
                        listening.contains(&(raw.pid, port))
                    }),
                };
                let entry = self.pending.detail.entry(key).or_insert(Detail {
                    bytes: Traffic::ZERO,
                    connections: 0,
                    first_seen: time,
                    last_seen: time,
                });
                entry.bytes += bytes;
                entry.connections += u32::from(new);
                entry.last_seen = time;
                if let (Some(network), true) = (network, scope != Scope::Proxied) {
                    *networks.entry(network).or_default() += bytes;
                }
            }
        }
        self.use_allowances(time, tick.total.internet, &internet);
        tick.apps = apps.into_iter().collect();
        tick.networks = networks.into_iter().collect();
        self.ticks.push_back(tick);
        while self.ticks.len() > TICK_HISTORY {
            self.ticks.pop_front();
        }

        self.forget_old_flows();
        self.processes.sweep();
        if self.seq.is_multiple_of(FLUSH_TICKS) {
            self.flush();
        }
        if self.seq.is_multiple_of(COMPACT_TICKS) {
            _ = self.store.compact(time);
        }
        if self.seq.is_multiple_of(PRUNE_TICKS) {
            _ = self.store.prune(time);
        }
    }

    fn want_name(&mut self, ip: IpAddr) {
        if self.asked_hosts.contains(&ip) {
            return;
        }
        let Some(unnamed) = &self.unnamed_hosts else {
            return;
        };
        let known = self.pending.hosts.contains_key(&ip)
            || self.store.host(ip).is_ok_and(|name| name.is_some());
        if known || unnamed.try_send(ip).is_ok() {
            // Bounded, and starting over now and then retries failures.
            if self.asked_hosts.len() >= 20_000 {
                self.asked_hosts.clear();
            }
            self.asked_hosts.insert(ip);
        }
    }

    fn scope(&self, pid: u32, local: SocketAddr, remote: SocketAddr) -> Scope {
        let scope = self.addresses.scope(local.ip(), remote.ip());
        let to_proxy = scope == Scope::Local
            && self.proxy_ports.contains(&remote.port())
            && !self.carrier_pids.contains(&pid);
        if to_proxy { Scope::Proxied } else { scope }
    }

    fn flush(&mut self) {
        let result = self.store.flush(&mut self.pending);
        self.store_error = result.err().map(|e| format!("could not save usage: {e}"));
    }

    fn forget_old_flows(&mut self) {
        if !self.seq.is_multiple_of(30) {
            return;
        }
        let open: HashSet<_> = self
            .sockets
            .iter()
            .filter_map(|s| Some((s.protocol, s.local, s.remote?)))
            .collect();
        let seq = self.seq;
        self.flows.retain(|key, flow| {
            flow.last_tick + UDP_PEER_TICKS >= seq
                || open.contains(&(key.protocol, key.local, key.remote))
        });
    }

    fn refresh_networks(&mut self) {
        let Ok(adapters) = net::adapters() else {
            return;
        };
        let mut addresses = AddressMap::default();
        let mut active = Vec::new();
        let mut interfaces = Vec::new();
        let mut default_route = true;
        for adapter in adapters {
            let is_default = !adapter.gateways.is_empty() && std::mem::take(&mut default_route);
            let id = self.network_id(&adapter).unwrap_or(0);
            interfaces.push(Interface {
                index: adapter.index,
                luid: adapter.luid,
                network: (id != 0).then_some(id),
                vpn: adapter.kind == NetworkKind::Vpn,
            });
            for address in &adapter.addresses {
                addresses.insert(*address, id, adapter.kind);
            }
            if id != 0 {
                active.push(ActiveNetwork {
                    id,
                    description: adapter.description,
                    addresses: adapter.addresses,
                    gateways: adapter.gateways,
                    dns: adapter.dns,
                    link_bps: adapter.link_bps,
                    default_route: is_default,
                });
            }
        }
        self.addresses = addresses;
        self.interfaces = interfaces;
        if self.active != active {
            self.active = active;
            self.revision += 1;
        }
    }

    fn network_id(&mut self, adapter: &net::Adapter) -> Option<NetworkId> {
        if adapter.kind == NetworkKind::Loopback {
            return None;
        }
        // Right after connecting Windows has no name for the network yet. Wait
        // for it a little rather than recording a network that does not exist.
        let real = matches!(
            adapter.kind,
            NetworkKind::Wifi | NetworkKind::Ethernet | NetworkKind::Cellular
        );
        if real && adapter.profile.is_none() {
            let since = *self
                .unnamed
                .entry(adapter.guid.clone())
                .or_insert_with(Instant::now);
            if since.elapsed() < Duration::from_secs(30) {
                return None;
            }
        } else {
            self.unnamed.remove(&adapter.guid);
        }
        let key = adapter.key();
        let name = adapter.profile.as_ref().unwrap_or(&adapter.alias);
        if let Some(known) = self.networks.get(&key)
            && (&known.name, &known.adapter, known.kind) == (name, &adapter.alias, adapter.kind)
        {
            return Some(known.id);
        }
        let saved = self
            .store
            .save_network(&key, name, &adapter.alias, adapter.kind, now())
            .ok()?;
        self.revision += 1;
        let id = saved.id;
        self.networks.insert(key, saved);
        Some(id)
    }

    /// Finds the local proxies and the ports other apps reach them on.
    fn refresh_proxies(&mut self) {
        let mut carrier_pids = HashSet::new();
        let mut ports = HashSet::new();
        let mut found: Vec<ProxyInfo> = Vec::new();
        let sockets = std::mem::take(&mut self.sockets);
        for socket in &sockets {
            let listening = socket.state == ConnectionState::Listening
                && (socket.local.ip().is_loopback() || socket.local.ip().is_unspecified());
            let system_proxy = listening && self.system_proxy_ports.contains(&socket.local.port());
            let identity = self.processes.identify(socket.pid);
            let looks_like_one = system_proxy || process::is_known_carrier(&identity.path);
            let known = self.apps.get(&identity.key);
            let choice = known.and_then(|app| app.carrier_choice);
            if !choice.unwrap_or(looks_like_one) {
                continue;
            }
            carrier_pids.insert(socket.pid);
            if !listening {
                continue;
            }
            // SOCKS over UDP uses the same number, so the port says enough.
            ports.insert(socket.local.port());
            let Some(app) = self.carrier_app(&identity, looks_like_one) else {
                continue;
            };
            match found.iter_mut().find(|proxy| proxy.app == app) {
                Some(proxy) => {
                    proxy.endpoints.push(socket.local);
                    proxy.system_proxy |= system_proxy;
                }
                None => {
                    found.push(ProxyInfo {
                        app,
                        endpoints: vec![socket.local],
                        system_proxy,
                    });
                }
            }
        }
        self.sockets = sockets;
        for proxy in &mut found {
            proxy.endpoints.sort();
            proxy.endpoints.dedup();
        }
        found.sort_by_key(|proxy| proxy.app);
        self.carrier_pids = carrier_pids;
        self.proxy_ports = ports;
        if self.proxies != found {
            self.proxies = found;
            self.revision += 1;
        }
    }

    fn app_id(&mut self, identity: &Identity) -> Option<AppId> {
        if let Some(app) = self.apps.get(&identity.key)
            && app.path == identity.path
        {
            return Some(app.id);
        }
        self.save_app(identity, process::is_known_carrier(&identity.path))
    }

    /// Same, for a proxy. `found` is whether it was recognised as one, rather
    /// than only marked by the person.
    fn carrier_app(&mut self, identity: &Identity, found: bool) -> Option<AppId> {
        match self.apps.get(&identity.key) {
            Some(app) if app.carrier && app.path == identity.path => Some(app.id),
            _ => self.save_app(identity, found),
        }
    }

    fn save_app(&mut self, identity: &Identity, found_carrier: bool) -> Option<AppId> {
        let name = process::display_name(identity);
        let service = identity.service.as_ref().map(|s| s.names.as_str());
        let app = self
            .store
            .save_app(
                &identity.key,
                &identity.path,
                &name,
                service,
                found_carrier,
                now(),
            )
            .ok()?;
        self.revision += 1;
        let id = app.id;
        self.apps.insert(identity.key.clone(), app);
        Some(id)
    }

    /// What the limiter and the filtering platform are to do at `now`.
    fn enforcement(&self, now: &Zoned) -> (Plan, Vec<Gate>) {
        let weekday = now.weekday().to_monday_zero_offset() as u8;
        let minute = now.hour() as u16 * 60 + now.minute() as u16;
        let rules = active_rules(&self.rules, weekday, minute);
        let rules = policy::effective(&rules, &self.allowances);
        let programs: Vec<Program> = self
            .apps
            .values()
            .filter(|app| app.can_block)
            .map(|app| Program {
                id: app.id,
                path: &app.path,
                carrier: app.carrier,
            })
            .collect();
        let blocks: Vec<Destination> = self.blocks.iter().map(|block| block.destination).collect();
        let gates = policy::gates(
            &rules,
            &self.groups,
            self.vpn_only,
            &blocks,
            &programs,
            &self.interfaces,
        );

        let limits: HashMap<Target, Limits> = rules
            .iter()
            .filter(|(_, rule)| rule.has_limit())
            .map(|(target, rule)| (*target, rule.into()))
            .collect();
        if limits.is_empty() {
            return (Plan::default(), gates);
        }
        let mut limited: HashSet<AppId> = HashSet::new();
        let mut groups: HashMap<AppId, Vec<AppGroupId>> = HashMap::new();
        for group in &self.groups {
            let subject = Subject::Group(group.id);
            if limits.keys().any(|target| target.subject == subject) {
                for app in &group.members {
                    limited.insert(*app);
                    groups.entry(*app).or_default().push(group.id);
                }
            }
        }
        for target in limits.keys() {
            if let Subject::App(app) = target.subject {
                limited.insert(app);
            }
        }
        let plan = Plan {
            limits,
            apps: self
                .apps
                .iter()
                .filter(|(_, app)| limited.contains(&app.id))
                .map(|(key, app)| (key.clone(), app.id))
                .collect(),
            groups,
            interfaces: self
                .interfaces
                .iter()
                .map(|i| (i.index, (i.network, i.vpn)))
                .collect(),
            main_network: self.main_network(),
            proxy_ports: self.proxy_ports.clone(),
        };
        (plan, gates)
    }

    /// The network that ordinary traffic leaves through.
    fn main_network(&self) -> Option<NetworkId> {
        self.active
            .iter()
            .find(|network| network.default_route)
            .map(|network| network.id)
    }

    fn set_rule(
        &mut self,
        key: RuleKey,
        rule: Rule,
        replaces: Option<RuleKey>,
    ) -> Result<(), String> {
        let RuleKey { target, schedule } = key;
        // Whatever it is about may be gone. Its rules can still be removed.
        if !rule.is_empty() {
            match target.subject {
                Subject::Everything => {}
                Subject::Group(id) => _ = self.group(id)?,
                Subject::App(id) => {
                    let app = self.apps.values().find(|app| app.id == id);
                    let app = app.ok_or("no such app")?;
                    if rule.access != Access::Unset && !app.can_block {
                        return Err(format!("{} cannot be blocked on its own", app.name));
                    }
                }
            }
            self.known_network(target.network)?;
            if schedule.is_some_and(|schedule| !schedule.is_valid()) {
                return Err("choose at least one day and times between 00:00 and 23:59".into());
            }
            if key.target == Target::EVERYTHING
                && schedule.is_none()
                && rule.access == Access::Allowed
            {
                return Err("there is nothing broader that this could be an exception to".into());
            }
            check_limits(rule.down_limit, rule.up_limit)?;
            if self.rules.len() >= MAX_RULES && !self.rules.contains_key(&key) {
                return Err(format!("there can be at most {MAX_RULES} rules"));
            }
        }
        self.store
            .save_rule(key, rule, replaces)
            .map_err(|e| e.to_string())?;
        for old in replaces.into_iter().chain([key]) {
            self.rules.remove(&old);
        }
        if !rule.is_empty() {
            self.rules.insert(key, rule);
        }
        self.revision += 1;
        Ok(())
    }

    fn group(&self, id: AppGroupId) -> Result<&AppGroup, String> {
        let group = self.groups.iter().find(|group| group.id == id);
        group.ok_or_else(|| "no such app group".into())
    }

    fn save_group(
        &mut self,
        id: Option<AppGroupId>,
        name: &str,
        members: &[AppId],
    ) -> Result<AppGroupId, String> {
        if let Some(id) = id {
            self.group(id)?;
        } else if self.groups.len() >= MAX_APP_GROUPS {
            return Err(format!("there can be at most {MAX_APP_GROUPS} app groups"));
        }
        let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
        if name.is_empty() {
            return Err("give the group a name".into());
        }
        if name.chars().count() > MAX_NAME {
            return Err(format!("a name can have at most {MAX_NAME} characters"));
        }
        let same = |group: &&AppGroup| group.name.to_lowercase() == name.to_lowercase();
        if self
            .groups
            .iter()
            .filter(|g| Some(g.id) != id)
            .any(|g| same(&g))
        {
            return Err(format!("there already is a group called {name}"));
        }
        let known: HashSet<AppId> = self.apps.values().map(|app| app.id).collect();
        if members.iter().any(|app| !known.contains(app)) {
            return Err("no such app".into());
        }
        let id = self
            .store
            .save_group(id, &name, members)
            .map_err(|e| e.to_string())?;
        self.reload_groups()?;
        Ok(id)
    }

    fn remove_group(&mut self, id: AppGroupId) -> Result<(), String> {
        self.store.remove_group(id).map_err(|e| e.to_string())?;
        self.rules
            .retain(|key, _| key.target.subject != Subject::Group(id));
        self.reload_groups()
    }

    fn reload_groups(&mut self) -> Result<(), String> {
        self.groups = self.store.groups().map_err(|e| e.to_string())?;
        self.revision += 1;
        Ok(())
    }

    fn known_network(&self, network: Option<NetworkId>) -> Result<(), String> {
        let known = network.is_none_or(|id| self.networks.values().any(|network| network.id == id));
        if known {
            Ok(())
        } else {
            Err("no such network".into())
        }
    }

    fn add_block(&mut self, destination: Destination, label: &str) -> Result<(), String> {
        let destination = policy::clean_destination(destination)?;
        let label: String = label.trim().chars().take(200).collect();
        let known = self
            .blocks
            .iter()
            .position(|block| block.destination == destination);
        if known.is_none() && self.blocks.len() >= MAX_BLOCKS {
            return Err(format!(
                "there can be at most {MAX_BLOCKS} blocked addresses and ports"
            ));
        }
        let added = known.map_or_else(now, |at| self.blocks[at].added);
        let block = Block {
            destination,
            label,
            added,
        };
        self.store.save_block(&block).map_err(|e| e.to_string())?;
        match known {
            Some(at) => self.blocks[at] = block,
            None => self.blocks.push(block),
        }
        self.revision += 1;
        Ok(())
    }

    fn remove_block(&mut self, destination: Destination) -> Result<(), String> {
        let destination = policy::clean_destination(destination)?;
        self.store
            .remove_block(&destination)
            .map_err(|e| e.to_string())?;
        self.blocks.retain(|block| block.destination != destination);
        self.revision += 1;
        Ok(())
    }

    fn set_vpn_only(&mut self, on: bool) -> Result<(), String> {
        self.store.save_vpn_only(on).map_err(|e| e.to_string())?;
        self.vpn_only = on;
        self.revision += 1;
        Ok(())
    }

    fn set_carrier(&mut self, app: AppId, choice: Option<bool>) -> Result<(), String> {
        let app = self.apps.values_mut().find(|known| known.id == app);
        let app = app.ok_or("no such app")?;
        app.carrier = self
            .store
            .save_carrier_choice(app.id, choice, process::is_known_carrier(&app.path))
            .map_err(|e| e.to_string())?;
        app.carrier_choice = choice;
        self.revision += 1;
        // Whoever goes through it is told apart by its ports from here on.
        self.refresh_proxies();
        Ok(())
    }

    fn set_allowance(
        &mut self,
        network: Option<NetworkId>,
        allowance: Option<Allowance>,
    ) -> Result<(), String> {
        self.known_network(network)?;
        if let Some(allowance) = &allowance {
            if allowance.bytes == 0 {
                return Err("an allowance has to be more than nothing".into());
            }
            if let OnceUsed::Slow {
                down_limit,
                up_limit,
            } = allowance.once_used
            {
                if down_limit.is_none() && up_limit.is_none() {
                    return Err("choose a speed to slow down to".into());
                }
                check_limits(down_limit, up_limit)?;
            }
        }
        self.allowances.retain(|state| state.network != network);
        let start = match allowance {
            Some(allowance) => {
                let from = policy::period_around(allowance.period, &Zoned::now());
                let start = from.map_err(|e| e.to_string())?.0;
                self.start_allowance(network, allowance, start);
                start
            }
            None => 0,
        };
        self.store
            .save_allowance(network, allowance.as_ref(), start)
            .map_err(|e| e.to_string())
    }

    /// Begins counting for the current period. `already_used` only applies if
    /// it is the one that starts at `already_used_from`.
    fn start_allowance(
        &mut self,
        network: Option<NetworkId>,
        mut allowance: Allowance,
        already_used_from: UnixTime,
    ) {
        let Ok((start, end)) = policy::period_around(allowance.period, &Zoned::now()) else {
            return;
        };
        if start != already_used_from {
            allowance.already_used = 0;
        }
        self.flush();
        let counted = self
            .store
            .internet_since(start, network)
            .unwrap_or_default();
        self.allowances.push(AllowanceState {
            network,
            allowance,
            used: allowance
                .already_used
                .saturating_add(count(allowance.counted, counted)),
            period_start: start,
            period_end: end,
        });
        self.allowances.sort_by_key(|state| state.network);
    }

    /// Adds a tick's internet traffic, and starts over when a period ends.
    fn use_allowances(&mut self, time: UnixTime, total: Traffic, by: &HashMap<NetworkId, Traffic>) {
        for state in &mut self.allowances {
            let bytes = match state.network {
                None => total,
                Some(network) => by.get(&network).copied().unwrap_or_default(),
            };
            state.used = state
                .used
                .saturating_add(count(state.allowance.counted, bytes));
        }
        // Before the start too, in case the clock was set back.
        let over = |state: &AllowanceState| !(state.period_start..state.period_end).contains(&time);
        let over: Vec<_> = self
            .allowances
            .extract_if(.., |state| over(state))
            .collect();
        for state in over {
            self.start_allowance(state.network, state.allowance, state.period_start);
        }
    }

    fn answer(&mut self, request: Request) -> Result<Response, String> {
        let failed = |e: rusqlite::Error| e.to_string();
        Ok(match request {
            Request::Hello { .. } => Response::Hello {
                version: PROTOCOL_VERSION,
            },
            Request::Analyze { .. }
            | Request::SetRule { .. }
            | Request::SaveGroup { .. }
            | Request::RemoveGroup(_)
            | Request::AddBlock { .. }
            | Request::RemoveBlock { .. }
            | Request::SetVpnOnly(_)
            | Request::SetCarrier { .. }
            | Request::SetAllowance { .. } => {
                unreachable!("handled by Engine::answer")
            }
            Request::Live { after } => Response::Live {
                ticks: self
                    .ticks
                    .iter()
                    .filter(|tick| tick.seq > after)
                    .cloned()
                    .collect(),
                status: self.status(),
            },
            Request::Catalog => Response::Catalog(self.catalog()),
            Request::Connections => Response::Connections(self.connections()),
            Request::Totals { from, to, network } => {
                self.flush();
                let from = bucket_of(from);
                Response::Totals(self.store.totals(from, to, network).map_err(failed)?)
            }
            Request::NetworkTotals { from, to } => {
                self.flush();
                let from = bucket_of(from);
                Response::NetworkTotals(self.store.network_totals(from, to).map_err(failed)?)
            }
            Request::Series {
                edges,
                app,
                network,
            } => {
                if !(2..=2000).contains(&edges.len()) || !edges.is_sorted() {
                    return Err("a series needs 2 to 2000 ascending edges".into());
                }
                self.flush();
                let edges: Vec<_> = edges.into_iter().map(bucket_of).collect();
                Response::Series(self.store.series(&edges, app, network).map_err(failed)?)
            }
            Request::Remotes {
                from,
                to,
                app,
                limit,
            } => {
                self.flush();
                let limit = limit.min(5000);
                let from = bucket_of(from);
                Response::Remotes(self.store.remotes(from, to, app, limit).map_err(failed)?)
            }
        })
    }

    fn status(&self) -> Status {
        Status {
            service_version: env!("CARGO_PKG_VERSION").into(),
            recording_since: self.store.recording_since,
            lost_events: self.lost_events,
            limiter: self.limiter.clone(),
            block_error: self.block_error.clone(),
            allowances: self.allowances.clone(),
            capture_error: self
                .capture_error
                .clone()
                .or_else(|| self.store_error.clone()),
            catalog_revision: self.revision,
        }
    }

    fn catalog(&self) -> Catalog {
        let mut apps: Vec<_> = self.apps.values().cloned().collect();
        apps.sort_by_key(|app| app.id);
        let mut networks: Vec<_> = self.networks.values().cloned().collect();
        networks.sort_by_key(|network| network.id);
        let mut rules: Vec<_> = self.rules.iter().map(|(app, rule)| (*app, *rule)).collect();
        rules.sort_by_key(|(key, _)| {
            let id = match key.target.subject {
                Subject::Everything => 0,
                Subject::Group(id) | Subject::App(id) => id,
            };
            let target = key.target;
            (target.precision(), id, target.network, key.schedule)
        });
        Catalog {
            apps,
            networks,
            active: self.active.clone(),
            proxies: self.proxies.clone(),
            rules,
            groups: self.groups.clone(),
            blocks: self.blocks.clone(),
            vpn_only: self.vpn_only,
        }
    }

    fn connections(&mut self) -> Vec<Connection> {
        // UDP peers are only known from their traffic.
        let peers: Vec<FlowKey> = self
            .flows
            .iter()
            .filter(|(key, flow)| {
                key.protocol == Protocol::Udp && flow.last_tick + UDP_PEER_TICKS >= self.seq
            })
            .map(|(key, _)| *key)
            .collect();
        let talking: HashSet<_> = peers
            .iter()
            .map(|key| (key.pid, key.local.port()))
            .collect();

        let mut found = Vec::new();
        // Process id 0 stands for connections that are already over.
        for socket in net::sockets()
            .unwrap_or_default()
            .into_iter()
            .filter(|s| s.pid != 0)
        {
            // A UDP socket is listed through its peers if it has any.
            let datagram = socket.state == ConnectionState::Datagram;
            if datagram && talking.contains(&(socket.pid, socket.local.port())) {
                continue;
            }
            found.extend(self.connection(
                socket.pid,
                socket.protocol,
                socket.local,
                socket.remote,
                socket.state,
            ));
        }
        for key in peers {
            found.extend(self.connection(
                key.pid,
                key.protocol,
                key.local,
                Some(key.remote),
                ConnectionState::Datagram,
            ));
        }
        found
    }

    fn connection(
        &mut self,
        pid: u32,
        protocol: Protocol,
        local: SocketAddr,
        remote: Option<SocketAddr>,
        state: ConnectionState,
    ) -> Option<Connection> {
        let identity = self.processes.identify(pid);
        // Merely listening does not make a program an app that went online, so
        // it is only listed if it is one already.
        let app = match remote {
            Some(_) => self.app_id(&identity)?,
            None => self.apps.get(&identity.key)?.id,
        };
        let mut connection = Connection {
            app,
            pid,
            protocol,
            local,
            remote,
            host: None,
            state,
            scope: Scope::Local,
            network: self.addresses.network(local.ip()).filter(|&id| id != 0),
            bytes: Traffic::ZERO,
            rate: Traffic::ZERO,
        };
        if let Some(remote) = remote {
            connection.scope = self.scope(pid, local, remote);
            let ip = remote.ip();
            connection.host = match self.pending.hosts.get(&ip) {
                Some((name, _)) => Some(name.clone()),
                None => self
                    .store
                    .host(ip)
                    .ok()
                    .flatten()
                    .or_else(|| self.pending.guesses.get(&ip).map(|(name, _)| name.clone())),
            };
            if let Some(flow) = self.flows.get(&FlowKey {
                pid,
                protocol,
                local,
                remote,
            }) {
                connection.bytes = flow.bytes;
                if flow.last_tick == self.seq {
                    connection.rate = flow.rate;
                }
            }
        }
        Some(connection)
    }
}

fn count(counted: Counted, bytes: Traffic) -> u64 {
    match counted {
        Counted::Total => bytes.total(),
        Counted::Download => bytes.down,
        Counted::Upload => bytes.up,
    }
}

fn check_limits(down: Option<u64>, up: Option<u64>) -> Result<(), String> {
    if [down, up].iter().flatten().any(|&limit| limit < MIN_LIMIT) {
        return Err(format!("limits start at {} KB/s", MIN_LIMIT / 1024));
    }
    Ok(())
}

/// Finds the end of a connection whose port says what it is for.
fn service_of(
    protocol: Protocol,
    local: SocketAddr,
    remote: SocketAddr,
    is_listening: impl Fn(u16) -> bool,
) -> Service {
    // UDP has no listeners. There, only a fixed port talking to one that was
    // handed out for the occasion looks like a server.
    const HANDED_OUT: u16 = 49_152;
    let incoming = match protocol {
        Protocol::Tcp => is_listening(local.port()),
        Protocol::Udp => local.port() < HANDED_OUT && remote.port() >= HANDED_OUT,
    };
    Service {
        protocol,
        port: if incoming {
            local.port()
        } else {
            remote.port()
        },
        incoming,
    }
}

pub fn now() -> UnixTime {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(name: &str) -> State {
        let file = std::env::temp_dir().join(format!("netsnitch-{name}-{}.db", std::process::id()));
        _ = std::fs::remove_file(&file);
        State::new(Store::open(&file, now()).unwrap()).unwrap()
    }

    #[test]
    fn loopback_to_a_proxy_counts_as_proxied_only_for_other_apps() {
        let mut state = state("scope");
        state.proxy_ports = [10808].into();
        state.carrier_pids = [50].into();
        let browser: SocketAddr = "127.0.0.1:5000".parse().unwrap();
        let proxy: SocketAddr = "127.0.0.1:10808".parse().unwrap();
        assert_eq!(state.scope(40, browser, proxy), Scope::Proxied);
        assert_eq!(state.scope(50, proxy, browser), Scope::Local);
        assert_eq!(
            state.scope(40, browser, "127.0.0.1:3000".parse().unwrap()),
            Scope::Local
        );
    }

    #[test]
    fn a_vpn_program_seen_before_it_was_known_becomes_a_carrier() {
        let file = std::env::temp_dir().join(format!("netsnitch-known-{}.db", std::process::id()));
        _ = std::fs::remove_file(&file);
        let store = Store::open(&file, now()).unwrap();
        let save = |path| store.save_app(path, path, "x", None, false, 5).unwrap();
        let (tunnel, game) = (save(r"C:\badvpn-tun2socks.exe"), save(r"C:\game.exe"));
        drop(store);
        // Saved for good, not only for this run.
        for _ in 0..2 {
            let state = State::new(Store::open(&file, now()).unwrap()).unwrap();
            let expected = AppInfo {
                carrier: true,
                ..tunnel.clone()
            };
            assert_eq!(state.apps[&tunnel.path], expected);
            assert_eq!(state.apps[&game.path], game);
            let saved: HashMap<_, _> = state.store.apps().unwrap().into_iter().collect();
            assert_eq!(saved, state.apps);
        }
    }

    #[test]
    fn a_program_can_be_marked_as_a_proxy() {
        // This program listens, as a proxy with an unknown name would.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let proxy = listener.local_addr().unwrap();
        let mut state = state("marked");
        state.sockets = net::sockets().unwrap();
        let pid = std::process::id();
        let me = state.processes.identify(pid);
        let me = state.app_id(&me).unwrap();
        let browser: SocketAddr = "127.0.0.1:5000".parse().unwrap();
        let carrier = |state: &State| {
            let app = state.apps.values().find(|app| app.id == me).unwrap();
            let listed = state.proxies.iter().any(|p| p.app == me);
            // Another program's traffic to it, and its own.
            let scopes = [4, pid].map(|pid| state.scope(pid, browser, proxy));
            (app.carrier, listed, scopes)
        };
        let ordinary = (false, false, [Scope::Local; 2]);
        state.refresh_proxies();
        assert_eq!(carrier(&state), ordinary);

        let revision = state.revision;
        state.set_carrier(me, Some(true)).unwrap();
        let marked = (true, true, [Scope::Proxied, Scope::Local]);
        assert_eq!(carrier(&state), marked);
        assert!(state.revision > revision, "the window has to hear of it");
        let let_through = |state: &State| {
            let gates = state.enforcement(&Zoned::now()).1;
            let path = &state.apps.values().find(|app| app.id == me).unwrap().path;
            gates.iter().any(|g| g.open && g.app.as_ref() == Some(path))
        };
        state.set_vpn_only(true).unwrap();
        assert!(let_through(&state));

        // Even if Windows' proxy setting points at it.
        state.system_proxy_ports = [proxy.port()].into();
        state.set_carrier(me, Some(false)).unwrap();
        assert_eq!(carrier(&state), ordinary);
        assert!(!let_through(&state));
        state.set_carrier(me, None).unwrap();
        assert_eq!(carrier(&state), marked, "it is found out again");
        assert!(state.set_carrier(999, None).is_err());
    }

    #[test]
    fn services() {
        let service = |protocol, local: u16, remote: u16, listening: u16| {
            let end = |port| SocketAddr::from(([10, 0, 0, 1], port));
            let found = service_of(protocol, end(local), end(remote), |port| port == listening);
            (found.port, found.incoming)
        };
        assert_eq!(service(Protocol::Tcp, 50_000, 443, 0), (443, false));
        assert_eq!(service(Protocol::Tcp, 22, 50_000, 22), (22, true));
        assert_eq!(service(Protocol::Udp, 50_000, 443, 0), (443, false));
        assert_eq!(service(Protocol::Udp, 27_015, 60_000, 0), (27_015, true));
        // Both fixed, as with mDNS: nobody is the server.
        assert_eq!(service(Protocol::Udp, 5353, 5353, 0), (5353, false));
    }

    fn always(target: Target) -> RuleKey {
        RuleKey {
            target,
            schedule: None,
        }
    }

    fn block() -> Rule {
        Rule {
            access: Access::Blocked,
            ..Default::default()
        }
    }

    fn limit(down: u64) -> Rule {
        Rule {
            down_limit: Some(down),
            ..Default::default()
        }
    }

    #[test]
    fn rules_are_checked() {
        let mut state = state("rules");
        let now = Zoned::now();
        let system = state.processes.identify(4);
        let system = state.app_id(&system).unwrap();
        let me = state.processes.identify(std::process::id());
        let me = state.app_id(&me).unwrap();
        let only = |app| always(Target::app(app));
        let everything = always(Target::EVERYTHING);
        let allow = Rule {
            access: Access::Allowed,
            ..Default::default()
        };
        let elsewhere = always(Target {
            subject: Subject::Everything,
            network: Some(99),
        });
        let no_group = always(Target {
            subject: Subject::Group(99),
            network: None,
        });
        let never = RuleKey {
            schedule: Some(Schedule {
                days: 0,
                from: 0,
                to: 0,
            }),
            ..everything
        };
        for (key, rule) in [
            (only(system), block()),
            (only(999), block()),
            (elsewhere, block()),
            (no_group, block()),
            (never, block()),
            (everything, allow),
            (only(me), limit(MIN_LIMIT - 1)),
        ] {
            assert!(state.set_rule(key, rule, None).is_err(), "{key:?}");
        }
        // Removing one is fine even if what it was about is gone.
        state.set_rule(only(999), Rule::default(), None).unwrap();
        assert!(
            state.enforcement(&now).0.limits.is_empty() && state.enforcement(&now).1.is_empty()
        );

        // Kernel traffic can be limited, though not blocked.
        state.set_rule(only(system), limit(50_000), None).unwrap();
        state.set_rule(everything, limit(90_000), None).unwrap();
        let (plan, gates) = state.enforcement(&now);
        assert_eq!((plan.limits.len(), plan.apps.len(), gates.len()), (2, 1, 0));
        state
            .set_rule(only(me), block(), Some(only(system)))
            .unwrap();
        assert_eq!(state.rules.len(), 2);
        assert!(!state.enforcement(&now).1.is_empty());
        for key in [only(me), everything] {
            state.set_rule(key, Rule::default(), None).unwrap();
        }
        assert!(state.enforcement(&now).1.is_empty());
        state.set_vpn_only(true).unwrap();
        assert!(!state.enforcement(&now).1.is_empty());
    }

    #[test]
    fn schedules_come_and_go_by_themselves() {
        let mut state = state("schedule");
        let everything = always(Target::EVERYTHING);
        let evening = RuleKey {
            schedule: Some(Schedule {
                days: Schedule::EVERY_DAY,
                from: 17 * 60,
                to: 21 * 60,
            }),
            ..everything
        };
        let allow = Rule {
            access: Access::Allowed,
            ..Default::default()
        };
        state.set_rule(everything, block(), None).unwrap();
        state.set_rule(evening, allow, None).unwrap();
        let blocked = |time: &str| {
            let now = format!("2026-12-26T{time}[Asia/Colombo]");
            !state.enforcement(&now.parse().unwrap()).1.is_empty()
        };
        assert!(blocked("16:59") && !blocked("17:00") && !blocked("20:59") && blocked("21:00"));
    }

    #[test]
    fn groups_share_limits_and_are_checked() {
        let mut state = state("groups");
        let now = Zoned::now();
        let me = state.processes.identify(std::process::id());
        let me = state.app_id(&me).unwrap();
        let system = state.processes.identify(4);
        let system = state.app_id(&system).unwrap();
        assert!(state.save_group(None, "  ", &[]).is_err());
        assert!(state.save_group(None, "Games", &[999]).is_err());
        assert!(state.save_group(Some(5), "Games", &[]).is_err());
        assert!(
            state
                .save_group(None, &"x".repeat(MAX_NAME + 1), &[])
                .is_err()
        );
        let id = state
            .save_group(None, " My  Games ", &[me, system])
            .unwrap();
        assert_eq!(state.group(id).unwrap().name, "My Games");
        assert!(state.save_group(None, "my games", &[]).is_err());
        state
            .save_group(Some(id), "MY GAMES", &[me, system])
            .unwrap();

        let key = always(Target {
            subject: Subject::Group(id),
            network: None,
        });
        state.set_rule(key, limit(50_000), None).unwrap();
        let (plan, _) = state.enforcement(&now);
        assert_eq!((plan.limits.len(), plan.apps.len()), (1, 2));
        assert_eq!(plan.groups[&me], [id]);
        // Leaving the group ends the limit for that app at once.
        state.save_group(Some(id), "Games", &[system]).unwrap();
        assert!(!state.enforcement(&now).0.groups.contains_key(&me));
        state.remove_group(id).unwrap();
        assert!(state.rules.is_empty() && state.enforcement(&now).0.limits.is_empty());
    }

    #[test]
    fn an_allowance_blocks_once_it_is_used_up() {
        let mut state = state("allowance");
        let used = |state: &State| state.allowances[0].used;
        let earlier = Traffic { down: 300, up: 100 };
        let bucket = bucket_of(now());
        state
            .pending
            .usage
            .insert((bucket, 1, 1, Scope::Internet), earlier);
        state
            .pending
            .usage
            .insert((bucket, 1, 1, Scope::Proxied), earlier);
        let allowance = Allowance {
            bytes: 1000,
            counted: Counted::Download,
            period: Period::Month { day: 1 },
            once_used: OnceUsed::Block,
            already_used: 200,
        };
        state.set_allowance(None, Some(allowance)).unwrap();
        // What was used before counts, once, and only as asked for.
        assert_eq!(used(&state), 500);
        assert!(state.enforcement(&Zoned::now()).1.is_empty());
        let more = Traffic {
            down: 500,
            up: 9000,
        };
        state.use_allowances(now(), more, &HashMap::new());
        assert_eq!(used(&state), 1000);
        assert!(!state.enforcement(&Zoned::now()).1.is_empty());

        // A new period starts from what is in the database for it.
        state.allowances[0].period_start -= 86_400 * 40;
        state.allowances[0].period_end = now() - 1;
        state.use_allowances(now(), Traffic::ZERO, &HashMap::new());
        assert_eq!(used(&state), 300);
        assert!(state.enforcement(&Zoned::now()).1.is_empty());
        state.set_allowance(None, None).unwrap();
        assert!(state.allowances.is_empty());
    }
}
