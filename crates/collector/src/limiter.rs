//! Speed limits. While any are set, the WinDivert driver hands us packets,
//! and those of limited apps are held back until their app's turn comes. TCP
//! senders notice the delay and slow down by themselves.
//!
//! TCP uploads need another way in. Windows passes them down in blocks larger
//! than a packet, which WinDivert skips. What it does see is the other side's
//! acknowledgements, and a sender only gets to send as much as is
//! acknowledged. So those are released at the pace of the limit instead, with
//! their window reduced to keep little in flight. See [`Uploads`].
//!
//! Everything here fails open: closing the handle, crashing included, puts
//! traffic back on its normal path.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::ffi::{CString, c_char, c_void};
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use netsnitch_protocol::{AppGroupId, AppId, NetworkId, Protocol, Rule, Subject, Target};
use windows::Win32::Foundation::{HANDLE, HMODULE, INVALID_HANDLE_VALUE};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_WITH_ALTERED_SEARCH_PATH, LoadLibraryExW,
};
use windows::core::{HSTRING, PCSTR, s};

use crate::net::{self, is_private};
use crate::process::Processes;

/// What to limit, replaced as a whole when it changes.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Plan {
    /// Only targets with a limit.
    pub limits: HashMap<Target, Limits>,
    /// The apps they are about, members of groups included, by
    /// [`crate::process::Identity::key`].
    pub apps: HashMap<String, AppId>,
    /// The groups with a limit that each of these apps is in.
    pub groups: HashMap<AppId, Vec<AppGroupId>>,
    /// Network and whether it is a VPN, by adapter index.
    pub interfaces: HashMap<u32, (Option<NetworkId>, bool)>,
    /// The one local proxies send over.
    pub main_network: Option<NetworkId>,
    /// Loopback ports of local proxies. Loopback traffic is only limited
    /// towards these, because it is internet traffic in disguise.
    pub proxy_ports: HashSet<u16>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct Limits {
    down: Option<u64>,
    up: Option<u64>,
}

impl From<&Rule> for Limits {
    fn from(rule: &Rule) -> Self {
        Self {
            down: rule.down_limit,
            up: rule.up_limit,
        }
    }
}

impl Limits {
    fn rate(&self, direction: Direction) -> Option<u64> {
        match direction {
            Direction::Down => self.down,
            Direction::Up => self.up,
        }
    }
}

impl Plan {
    /// Every limit that some traffic has to keep to. A VPN's or proxy's
    /// traffic leaves the PC a second time, and only then counts towards the
    /// limits of the real network and of everything together.
    fn covering(&self, app: Option<AppId>, path: Route, found: &mut Vec<(Target, Limits)>) {
        found.clear();
        let network = match path {
            Route::Adapter(index) => self
                .interfaces
                .get(&index)
                .copied()
                .unwrap_or((None, false)),
            Route::Proxy => (self.main_network, true),
        };
        let (network, inner) = network;
        let mut look = |target: Target| {
            if let Some(limits) = self.limits.get(&target) {
                found.push((target, *limits));
            }
        };
        let mut look_for = |subject: Subject| {
            look(Target {
                subject,
                network: None,
            });
            if network.is_some() {
                look(Target { subject, network });
            }
        };
        if let Some(app) = app {
            look_for(Subject::App(app));
            for group in self.groups.get(&app).into_iter().flatten() {
                look_for(Subject::Group(*group));
            }
        }
        if network.is_some() && path != Route::Proxy {
            look(Target {
                subject: Subject::Everything,
                network,
            });
        }
        if !inner {
            look(Target::EVERYTHING);
        }
    }
}

/// How traffic leaves an app.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Route {
    /// Index of the network adapter.
    Adapter(u32),
    /// Over loopback, to a program that sends it on.
    Proxy,
}

pub struct Limiter {
    shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
    proxy_ports: HashSet<u16>,
}

struct Shared {
    api: Api,
    packets: Handle,
    plan: RwLock<Arc<Plan>>,
    queue: Mutex<Queue>,
    wake: Condvar,
    stopping: AtomicBool,
    failed: AtomicBool,
}

impl Limiter {
    /// Loads the driver and starts limiting. `folder` holds WinDivert.
    pub fn start(folder: &Path, plan: Plan) -> io::Result<Self> {
        let api = Api::load(&folder.join("WinDivert.dll"))?;
        let proxy_ports = plan.proxy_ports.clone();
        let packets = api.open(&packet_filter(&proxy_ports))?;
        for (parameter, value) in [(PARAM_QUEUE_LENGTH, 16384), (PARAM_QUEUE_SIZE, 32 << 20)] {
            unsafe { (api.set_param)(packets.0, parameter, value) };
        }
        let shared = Arc::new(Shared {
            api,
            packets,
            plan: RwLock::new(Arc::new(plan)),
            queue: Mutex::default(),
            wake: Condvar::new(),
            stopping: AtomicBool::new(false),
            failed: AtomicBool::new(false),
        });
        let mut limiter = Self {
            shared,
            threads: Vec::new(),
            proxy_ports,
        };
        limiter.spawn("limiter-receive", Shared::receive)?;
        limiter.spawn("limiter-release", Shared::release)?;
        Ok(limiter)
    }

    fn spawn(&mut self, name: &str, run: fn(&Shared)) -> io::Result<()> {
        let shared = self.shared.clone();
        let thread = std::thread::Builder::new()
            .name(name.into())
            .spawn(move || run(&shared))?;
        self.threads.push(thread);
        Ok(())
    }

    /// False means the packet filter no longer fits and a restart is needed.
    pub fn update(&self, plan: &Plan) -> bool {
        if plan.proxy_ports != self.proxy_ports {
            return false;
        }
        let same = **self.shared.plan.read().unwrap() == *plan;
        if !same {
            *self.shared.plan.write().unwrap() = Arc::new(plan.clone());
        }
        true
    }

    pub fn failed(&self) -> bool {
        self.shared.failed.load(Ordering::Acquire)
    }
}

impl Drop for Limiter {
    fn drop(&mut self) {
        let shared = &self.shared;
        shared.stopping.store(true, Ordering::Release);
        unsafe { (shared.api.shutdown)(shared.packets.0, SHUTDOWN_RECV) };
        // Taking the lock makes sure the other thread is waiting, not about to.
        drop(shared.queue.lock().unwrap());
        shared.wake.notify_all();
        for thread in self.threads.drain(..) {
            _ = thread.join();
        }
        unsafe { (shared.api.close)(shared.packets.0) };
    }
}

/// Which limited app each local port belongs to. Used only by the thread that
/// receives packets, so it never waits for the rest of the service.
#[derive(Default)]
struct Owners {
    processes: Processes,
    /// Ports of other apps are listed too, as `None`.
    ports: HashMap<(Protocol, u16), Option<AppId>>,
    plan: Arc<Plan>,
    read_at: Option<Instant>,
}

impl Owners {
    const MAX_AGE: Duration = Duration::from_secs(1);

    /// Called for each batch of packets. True about once a second.
    fn prepare(&mut self, plan: &Arc<Plan>) -> bool {
        let changed = !Arc::ptr_eq(&self.plan, plan);
        if changed {
            self.plan = plan.clone();
        }
        let outdated = changed || self.read_at.is_none_or(|at| at.elapsed() > Self::MAX_AGE);
        if outdated {
            self.read();
        }
        outdated
    }

    /// A new connection's first packet already finds its socket in the table,
    /// so looking on demand leaves no gap in which it could run free.
    fn find(&mut self, protocol: Protocol, port: u16) -> Option<AppId> {
        if let Some(owner) = self.ports.get(&(protocol, port)) {
            return *owner;
        }
        self.read();
        *self.ports.entry((protocol, port)).or_default()
    }

    fn read(&mut self) {
        self.read_at = Some(Instant::now());
        self.processes.sweep();
        let Ok(sockets) = net::sockets() else { return };
        self.ports.clear();
        let mut owners: HashMap<u32, Option<AppId>> = HashMap::new();
        // Closed connections keep their port for a while under process id 0.
        for socket in sockets.iter().filter(|socket| socket.pid != 0) {
            let owner = *owners.entry(socket.pid).or_insert_with(|| {
                self.plan
                    .apps
                    .get(&self.processes.identify(socket.pid).key)
                    .copied()
            });
            let entry = self
                .ports
                .entry((socket.protocol, socket.local.port()))
                .or_default();
            *entry = entry.or(owner);
        }
    }
}

impl Shared {
    fn receive(&self) {
        const BATCH: usize = 64;
        let mut buffer = vec![0u8; 1 << 20];
        let mut addresses = vec![Address::default(); BATCH];
        let mut through = Vec::with_capacity(buffer.len());
        let mut through_addresses = Vec::with_capacity(BATCH);
        let mut owners = Owners::default();
        let mut uploads = Uploads::default();
        let mut limits = Vec::new();
        let started = Instant::now();
        self.queue.lock().unwrap().epoch = Some(started);
        loop {
            let mut received = 0;
            let mut address_bytes = size_of_val(addresses.as_slice()) as u32;
            let ok = unsafe {
                (self.api.recv)(
                    self.packets.0,
                    buffer.as_mut_ptr().cast(),
                    buffer.len() as u32,
                    &mut received,
                    0,
                    addresses.as_mut_ptr(),
                    &mut address_bytes,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 {
                const INSUFFICIENT_BUFFER: i32 = 122;
                if self.stopping.load(Ordering::Acquire) {
                    return;
                }
                if io::Error::last_os_error().raw_os_error() == Some(INSUFFICIENT_BUFFER) {
                    continue;
                }
                self.failed.store(true, Ordering::Release);
                self.wake.notify_all();
                return;
            }
            through.clear();
            through_addresses.clear();
            let mut rest = &buffer[..received as usize];
            let mut held = false;
            {
                let plan = self.plan.read().unwrap().clone();
                if owners.prepare(&plan) {
                    uploads.sweep(started.elapsed().as_nanos() as u64);
                }
                let batch = &addresses[..address_bytes as usize / size_of::<Address>()];
                for (index, address) in batch.iter().enumerate() {
                    let Some(packet) = Packet::parse(rest) else {
                        // Not ours to judge, so let all of it through.
                        through.extend_from_slice(rest);
                        through_addresses.extend_from_slice(&batch[index..]);
                        break;
                    };
                    let (bytes, following) = rest.split_at(packet.length);
                    rest = following;
                    let way = packet.way(&plan, address.outbound(), address.loopback());
                    if let Some((port, _)) = way {
                        let app = match plan.apps.is_empty() {
                            true => None,
                            false => owners.find(packet.protocol, port),
                        };
                        let route = match address.loopback() {
                            true => Route::Proxy,
                            false => Route::Adapter(address.adapter()),
                        };
                        plan.covering(app, route, &mut limits);
                    }
                    let (Some((_, direction)), false) = (way, limits.is_empty()) else {
                        through.extend_from_slice(bytes);
                        through_addresses.push(*address);
                        limits.clear();
                        continue;
                    };
                    let now = started.elapsed().as_nanos() as u64;
                    let mut bytes: Box<[u8]> = bytes.into();
                    let mut address = *address;
                    let mut queue = self.queue.lock().unwrap();
                    let Some(mut due) = queue.book(&limits, direction, now, bytes.len()) else {
                        continue;
                    };
                    let acknowledges = direction == Direction::Down
                        && packet.protocol == Protocol::Tcp
                        && !address.loopback();
                    if acknowledges && limits.iter().any(|(_, limits)| limits.up.is_some()) {
                        let lanes = &mut queue.lanes;
                        let paced = uploads.pace(&packet, &mut bytes, lanes, &limits, now);
                        due = due.max(paced.due);
                        if paced.rewritten {
                            self.api.fix_checksums(&mut bytes, &mut address);
                        }
                    }
                    queue.hold(due, bytes, address);
                    held = true;
                }
            }
            if held {
                self.wake.notify_one();
            }
            self.send(&through, &through_addresses);
        }
    }

    fn send(&self, packets: &[u8], addresses: &[Address]) {
        if addresses.is_empty() {
            return;
        }
        // A failure means the packet is lost, which the network allows for.
        unsafe {
            (self.api.send)(
                self.packets.0,
                packets.as_ptr().cast(),
                packets.len() as u32,
                std::ptr::null_mut(),
                0,
                addresses.as_ptr(),
                size_of_val(addresses) as u32,
                std::ptr::null_mut(),
            )
        };
    }

    /// Sends held packets when their time comes.
    fn release(&self) {
        let mut queue = self.queue.lock().unwrap();
        loop {
            if self.stopping.load(Ordering::Acquire) || self.failed.load(Ordering::Acquire) {
                return;
            }
            let now = queue
                .epoch
                .map_or(0, |epoch| epoch.elapsed().as_nanos() as u64);
            let (due, wait) = queue.due(now);
            if due.is_empty() {
                queue = match wait {
                    Some(wait) => self.wake.wait_timeout(queue, wait).unwrap().0,
                    None => self.wake.wait(queue).unwrap(),
                };
                continue;
            }
            drop(queue);
            for packet in &due {
                self.send(&packet.bytes, std::slice::from_ref(&packet.address));
            }
            queue = self.queue.lock().unwrap();
        }
    }
}

/// Takes TCP and UDP, leaving out LAN-to-LAN IPv4 (file copies run at full
/// speed without a detour) and loopback that is not to or from a proxy.
fn packet_filter(proxy_ports: &HashSet<u16>) -> String {
    let mut ports: Vec<_> = proxy_ports.iter().collect();
    ports.sort();
    // The filter language allows a limited number of terms.
    let proxies: String = ports
        .iter()
        .take(16)
        .map(|port| {
            format!(
                " or tcp.SrcPort == {port} or tcp.DstPort == {port} \
                 or udp.SrcPort == {port} or udp.DstPort == {port}"
            )
        })
        .collect();
    // The language cannot negate a group, so this spells out "not both ends in
    // the same private range".
    let beyond_lan: Vec<String> = [
        ("10.0.0.0", "10.255.255.255"),
        ("172.16.0.0", "172.31.255.255"),
        ("192.168.0.0", "192.168.255.255"),
    ]
    .iter()
    .map(|(low, high)| {
        format!(
            "(ip.SrcAddr < {low} or ip.SrcAddr > {high} \
             or ip.DstAddr < {low} or ip.DstAddr > {high})"
        )
    })
    .collect();
    format!(
        "!impostor and (tcp or udp) and (loopback? (false{proxies}): \
         (ipv6 or ({})))",
        beyond_lan.join(" and ")
    )
}

/// One limit in one direction.
type Lane = (Target, Direction);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Direction {
    Down,
    Up,
}

struct Packet {
    length: usize,
    /// Where the TCP or UDP header starts, unless this is a later fragment.
    transport: Option<usize>,
    source: (IpAddr, u16),
    destination: (IpAddr, u16),
    protocol: Protocol,
}

impl Packet {
    /// Reads the first packet of a batch. Its own header gives the length.
    fn parse(data: &[u8]) -> Option<Self> {
        let short = |at: usize| Some(u16::from_be_bytes(*data.get(at..)?.first_chunk()?));
        let (length, protocol, transport, source, destination);
        match data.first()? >> 4 {
            4 => {
                length = usize::from(short(2)?);
                protocol = *data.get(9)?;
                // Only the first fragment has ports.
                let first = short(6)? & 0x1fff == 0;
                transport = first.then_some(usize::from(data[0] & 0xf) * 4);
                source = Ipv4Addr::from(*data.get(12..)?.first_chunk::<4>()?).into();
                destination = Ipv4Addr::from(*data.get(16..)?.first_chunk::<4>()?).into();
            }
            6 => {
                // Zero marks an oversized packet whose length is elsewhere.
                length = match short(4)? {
                    0 => return None,
                    payload => 40 + usize::from(payload),
                };
                source = Ipv6Addr::from(*data.get(8..)?.first_chunk::<16>()?).into();
                destination = Ipv6Addr::from(*data.get(24..)?.first_chunk::<16>()?).into();
                let (mut next, mut at) = (*data.get(6)?, 40);
                // Hop-by-hop, routing and destination options come first.
                while matches!(next, 0 | 43 | 60) && at + 1 < length {
                    let size = (usize::from(*data.get(at + 1)?) + 1) * 8;
                    next = *data.get(at)?;
                    at += size;
                }
                protocol = next;
                transport = Some(at);
            }
            _ => return None,
        }
        if length == 0 || length > data.len() {
            return None;
        }
        let port = |offset: usize| transport.and_then(|at| short(at + offset)).unwrap_or(0);
        Some(Self {
            length,
            transport,
            source: (source, port(0)),
            destination: (destination, port(2)),
            protocol: if protocol == 17 {
                Protocol::Udp
            } else {
                Protocol::Tcp
            },
        })
    }

    /// This PC's port and the direction, if the packet is internet traffic
    /// that limits can act on.
    fn way(&self, plan: &Plan, outbound: bool, loopback: bool) -> Option<(u16, Direction)> {
        let (source, destination) = (self.source.1, self.destination.1);
        if loopback {
            // Seen once, always as outbound. The proxy's end tells which way.
            return if plan.proxy_ports.contains(&destination) {
                Some((source, Direction::Up))
            } else if plan.proxy_ports.contains(&source) {
                Some((destination, Direction::Down))
            } else {
                None
            };
        }
        if outbound {
            let ours = !is_private(self.destination.0) && self.protocol != Protocol::Tcp;
            ours.then_some((source, Direction::Up))
        } else {
            (!is_private(self.source.0)).then_some((destination, Direction::Down))
        }
    }
}

/// TCP connections with an upload limit.
#[derive(Default)]
struct Uploads {
    connections: HashMap<(u16, IpAddr, u16), Upload>,
    /// How many connections under a limit were uploading lately.
    busy: HashMap<Target, u64>,
}

#[derive(Default)]
struct Upload {
    /// The upload limits it keeps to.
    targets: Vec<Target>,
    /// Highest byte acknowledged so far.
    acknowledged: Option<u32>,
    /// The other side's window scale, if its first packet was seen.
    scale: Option<u8>,
    /// Release time of the previous packet, which none may overtake: a later
    /// one repeats the acknowledgement that is being held.
    last_due: u64,
    last_progress: u64,
    last_seen: u64,
}

struct Paced {
    due: u64,
    /// The window was changed, so the checksum no longer fits.
    rewritten: bool,
}

impl Uploads {
    /// Decides when an incoming packet may acknowledge what it acknowledges.
    fn pace(
        &mut self,
        packet: &Packet,
        bytes: &mut [u8],
        lanes: &mut HashMap<Lane, u64>,
        limits: &[(Target, Limits)],
        now: u64,
    ) -> Paced {
        let untouched = Paced {
            due: now,
            rewritten: false,
        };
        let Some(tcp) = packet.transport.and_then(|at| bytes.get_mut(at..)) else {
            return untouched;
        };
        if tcp.len() < 20 {
            return untouched;
        }
        let limits = limits
            .iter()
            .filter_map(|(target, limits)| Some((*target, limits.up?)));
        // Keep about a quarter of a second in flight, split between the
        // connections, but never less than two packets or TCP stalls.
        let share = |target| self.busy.get(&target).copied().unwrap_or(1).max(1);
        let in_flight = limits
            .clone()
            .map(|(target, rate)| rate / 4 / share(target))
            .min();
        let in_flight = in_flight.unwrap_or(u64::MAX).max(2 * 1460);

        let key = (packet.destination.1, packet.source.0, packet.source.1);
        let connection = self.connections.entry(key).or_default();
        const SYN: u8 = 0x02;
        const ACK: u8 = 0x10;
        let flags = tcp[13];
        if flags & SYN != 0 {
            *connection = Upload {
                scale: Some(window_scale(tcp)),
                ..Default::default()
            };
        }
        connection.last_seen = now;
        if !connection
            .targets
            .iter()
            .copied()
            .eq(limits.clone().map(|limit| limit.0))
        {
            connection.targets = limits.clone().map(|limit| limit.0).collect();
        }
        let mut due = now;
        if flags & ACK != 0 {
            let number = u32::from_be_bytes(*tcp[8..].first_chunk().unwrap());
            // Wraps around at 4 GB; anything "behind" is old or a duplicate.
            let progress = number.wrapping_sub(connection.acknowledged.unwrap_or(number));
            if progress < 1 << 31 {
                connection.acknowledged = Some(number);
                if progress > 0 {
                    connection.last_progress = now;
                    for (target, rate) in limits {
                        let lane = lanes.entry((target, Direction::Up)).or_default();
                        *lane =
                            (*lane).max(now.saturating_sub(CREDIT)) + cost(progress.into(), rate);
                        due = due.max(*lane);
                    }
                }
            }
        }
        connection.last_due = connection.last_due.max(due);

        let window = u16::from_be_bytes([tcp[14], tcp[15]]);
        // The first packet's own window is never scaled.
        let scale = if flags & SYN != 0 {
            Some(0)
        } else {
            connection.scale
        };
        let reduced = scale.map(|scale| (in_flight >> scale).clamp(1, 65_535) as u16);
        let rewritten = reduced.is_some_and(|reduced| reduced < window);
        if let (Some(reduced), true) = (reduced, rewritten) {
            tcp[14..16].copy_from_slice(&reduced.to_be_bytes());
        }
        Paced {
            due: connection.last_due,
            rewritten,
        }
    }

    fn sweep(&mut self, now: u64) {
        self.connections
            .retain(|_, c| now.saturating_sub(c.last_seen) < 600 * SECOND);
        self.busy.clear();
        for connection in self.connections.values() {
            if connection.last_progress > 0
                && now.saturating_sub(connection.last_progress) < 2 * SECOND
            {
                for target in &connection.targets {
                    *self.busy.entry(*target).or_default() += 1;
                }
            }
        }
    }
}

/// Reads the window scale option of a SYN. Without one there is no scaling.
fn window_scale(tcp: &[u8]) -> u8 {
    let end = (usize::from(tcp[12] >> 4) * 4).min(tcp.len());
    let mut options = tcp.get(20..end).unwrap_or_default();
    loop {
        options = match options {
            [3, 3, scale, ..] => return (*scale).min(14),
            [1, rest @ ..] => rest,
            [kind, length, ..] if *kind != 0 && *length >= 2 => {
                options.get(usize::from(*length)..).unwrap_or_default()
            }
            _ => return 0,
        };
    }
}

struct Held {
    due: u64,
    order: u64,
    bytes: Box<[u8]>,
    address: Address,
}

impl PartialEq for Held {
    fn eq(&self, other: &Self) -> bool {
        (self.due, self.order) == (other.due, other.order)
    }
}
impl Eq for Held {}
impl PartialOrd for Held {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Held {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (self.due, self.order).cmp(&(other.due, other.order))
    }
}

#[derive(Default)]
struct Queue {
    /// Zero point of the nanosecond clock used below.
    epoch: Option<Instant>,
    /// When each lane is next free.
    lanes: HashMap<Lane, u64>,
    held: BinaryHeap<Reverse<Held>>,
    order: u64,
}

impl Queue {
    /// When a packet may go that keeps to all of `limits`. `None` means that
    /// one of them is too far behind and the packet is to be dropped, which
    /// tells a sender to slow down.
    fn book(
        &mut self,
        limits: &[(Target, Limits)],
        direction: Direction,
        now: u64,
        length: usize,
    ) -> Option<u64> {
        let rates = limits
            .iter()
            .filter_map(|(target, limits)| Some(((*target, direction), limits.rate(direction)?)));
        // Look before booking, or a dropped packet would use up the others.
        let backlog = |lane| {
            self.lanes
                .get(&lane)
                .copied()
                .unwrap_or(0)
                .saturating_sub(now)
        };
        if rates
            .clone()
            .any(|(lane, rate)| backlog(lane) > patience(rate, direction))
        {
            return None;
        }
        let mut due = now;
        for (lane, rate) in rates {
            due = due.max(schedule(
                self.lanes.entry(lane).or_default(),
                now,
                rate,
                length,
            ));
        }
        Some(due)
    }

    fn hold(&mut self, due: u64, bytes: Box<[u8]>, address: Address) {
        self.order += 1;
        self.held.push(Reverse(Held {
            due,
            order: self.order,
            bytes,
            address,
        }));
    }

    /// Packets to send now, or else how long to wait for the next one.
    fn due(&mut self, now: u64) -> (Vec<Held>, Option<Duration>) {
        let mut due = Vec::new();
        while let Some(Reverse(first)) = self.held.peek() {
            if first.due > now {
                let wait = Duration::from_nanos(first.due - now);
                return (due, Some(wait));
            }
            due.extend(self.held.pop().map(|held| held.0));
        }
        (due, None)
    }
}

const SECOND: u64 = 1_000_000_000;
/// What an idle lane saves up, enough to ride out timer jitter.
const CREDIT: u64 = SECOND / 20;

/// Nanoseconds that `bytes` take at `rate` bytes per second.
fn cost(bytes: u64, rate: u64) -> u64 {
    (bytes * SECOND).div_ceil(rate.max(1))
}

/// How far behind a lane may get before packets are dropped.
fn patience(rate: u64, way: Direction) -> u64 {
    // Programs on this PC hand over up to 64 KB at a time. A sender far away
    // needs the shorter leash.
    match way {
        Direction::Down => (SECOND / 2).max(cost(8 * 1500, rate)),
        Direction::Up => SECOND.max(cost(2 * 65_535, rate)),
    }
}

/// Books `length` bytes and returns when they may go.
fn schedule(next: &mut u64, now: u64, rate: u64, length: usize) -> u64 {
    let due = (*next).max(now);
    *next = (*next).max(now.saturating_sub(CREDIT)) + cost(length as u64, rate);
    due
}

const LAYER_NETWORK: i32 = 0;
const PARAM_QUEUE_LENGTH: i32 = 0;
const PARAM_QUEUE_SIZE: i32 = 2;
const SHUTDOWN_RECV: i32 = 1;

struct Handle(HANDLE);
unsafe impl Send for Handle {}
unsafe impl Sync for Handle {}

/// `WINDIVERT_ADDRESS`.
#[repr(C, align(8))]
#[derive(Clone, Copy)]
struct Address {
    timestamp: i64,
    flags: u32,
    reserved: u32,
    data: [u8; 64],
}
const _: () = assert!(size_of::<Address>() == 80);

impl Default for Address {
    fn default() -> Self {
        Self {
            timestamp: 0,
            flags: 0,
            reserved: 0,
            data: [0; 64],
        }
    }
}

impl Address {
    // After the 8-bit layer and event: sniffed, outbound, loopback, ...
    fn outbound(&self) -> bool {
        self.flags & (1 << 17) != 0
    }

    fn loopback(&self) -> bool {
        self.flags & (1 << 18) != 0
    }

    /// Index of the adapter a packet came in or goes out through.
    fn adapter(&self) -> u32 {
        u32::from_le_bytes(*self.data.first_chunk().unwrap())
    }
}

type Open = unsafe extern "C" fn(*const c_char, i32, i16, u64) -> HANDLE;
type Recv = unsafe extern "C" fn(
    HANDLE,
    *mut c_void,
    u32,
    *mut u32,
    u64,
    *mut Address,
    *mut u32,
    *mut c_void,
) -> i32;
type Send_ = unsafe extern "C" fn(
    HANDLE,
    *const c_void,
    u32,
    *mut u32,
    u64,
    *const Address,
    u32,
    *mut c_void,
) -> i32;
type Shutdown = unsafe extern "C" fn(HANDLE, i32) -> i32;
type Close = unsafe extern "C" fn(HANDLE) -> i32;
type SetParam = unsafe extern "C" fn(HANDLE, i32, u64) -> i32;
type CalcChecksums = unsafe extern "C" fn(*mut c_void, u32, *mut Address, u64) -> i32;

/// WinDivert.dll, loaded on demand so that recording never depends on it.
struct Api {
    open: Open,
    recv: Recv,
    send: Send_,
    shutdown: Shutdown,
    close: Close,
    set_param: SetParam,
    calc_checksums: CalcChecksums,
}

impl Api {
    fn load(dll: &Path) -> io::Result<Self> {
        let path = HSTRING::from(dll);
        // Never unloaded, so the function pointers stay valid.
        let module = unsafe { LoadLibraryExW(&path, None, LOAD_WITH_ALTERED_SEARCH_PATH) }
            .map_err(|e| io::Error::other(format!("could not load WinDivert.dll: {e}")))?;
        unsafe {
            Ok(Self {
                open: std::mem::transmute::<*mut c_void, Open>(symbol(
                    module,
                    s!("WinDivertOpen"),
                )?),
                recv: std::mem::transmute::<*mut c_void, Recv>(symbol(
                    module,
                    s!("WinDivertRecvEx"),
                )?),
                send: std::mem::transmute::<*mut c_void, Send_>(symbol(
                    module,
                    s!("WinDivertSendEx"),
                )?),
                shutdown: std::mem::transmute::<*mut c_void, Shutdown>(symbol(
                    module,
                    s!("WinDivertShutdown"),
                )?),
                close: std::mem::transmute::<*mut c_void, Close>(symbol(
                    module,
                    s!("WinDivertClose"),
                )?),
                set_param: std::mem::transmute::<*mut c_void, SetParam>(symbol(
                    module,
                    s!("WinDivertSetParam"),
                )?),
                calc_checksums: std::mem::transmute::<*mut c_void, CalcChecksums>(symbol(
                    module,
                    s!("WinDivertHelperCalcChecksums"),
                )?),
            })
        }
    }

    fn fix_checksums(&self, packet: &mut [u8], address: &mut Address) {
        let length = packet.len() as u32;
        unsafe { (self.calc_checksums)(packet.as_mut_ptr().cast(), length, address, 0) };
    }

    fn open(&self, filter: &str) -> io::Result<Handle> {
        let filter = CString::new(filter).unwrap();
        let handle = unsafe { (self.open)(filter.as_ptr(), LAYER_NETWORK, 0, 0) };
        if handle != INVALID_HANDLE_VALUE {
            return Ok(Handle(handle));
        }
        let error = io::Error::last_os_error();
        Err(match error.raw_os_error() {
            Some(2) => {
                io::Error::other("WinDivert64.sys is missing, antivirus may have removed it")
            }
            Some(5) => io::Error::other("the WinDivert driver needs administrator rights"),
            Some(577) => io::Error::other("Windows rejected the WinDivert driver's signature"),
            Some(1275) => io::Error::other(
                "the WinDivert driver is blocked by Windows security settings or other software",
            ),
            _ => error,
        })
    }
}

fn symbol(module: HMODULE, name: PCSTR) -> io::Result<*mut c_void> {
    unsafe { GetProcAddress(module, name) }
        .map(|f| f as *mut c_void)
        .ok_or_else(|| io::Error::other("WinDivert.dll is not the expected version"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(from: [u8; 4], to: [u8; 4], ports: (u16, u16), size: u16) -> Vec<u8> {
        let mut data = vec![0u8; size.into()];
        data[0] = 0x45;
        data[2..4].copy_from_slice(&size.to_be_bytes());
        data[9] = 6;
        data[12..16].copy_from_slice(&from);
        data[16..20].copy_from_slice(&to);
        data[20..22].copy_from_slice(&ports.0.to_be_bytes());
        data[22..24].copy_from_slice(&ports.1.to_be_bytes());
        data
    }

    const APP: Target = Target {
        subject: Subject::App(7),
        network: None,
    };

    fn limits(down: u64, up: u64) -> Limits {
        Limits {
            down: Some(down),
            up: Some(up),
        }
    }

    /// Wi-Fi is adapter 3 and network 1, the VPN adapter 4 and network 2.
    fn plan() -> Plan {
        let network = |id| Target {
            subject: Subject::Everything,
            network: Some(id),
        };
        Plan {
            limits: [
                (Target::EVERYTHING, limits(9000, 900)),
                (network(1), limits(8000, 800)),
                (network(2), limits(7000, 700)),
                (APP, limits(1000, 500)),
                (
                    Target {
                        network: Some(1),
                        ..APP
                    },
                    limits(600, 60),
                ),
                (
                    Target {
                        subject: Subject::Group(3),
                        network: None,
                    },
                    limits(2000, 200),
                ),
            ]
            .into(),
            apps: HashMap::new(),
            // Apps 7 and 9 share a limit.
            groups: [(7, vec![3]), (9, vec![3])].into(),
            interfaces: [
                (3, (Some(1), false)),
                (4, (Some(2), true)),
                (5, (None, false)),
            ]
            .into(),
            main_network: Some(1),
            proxy_ports: [10808].into(),
        }
    }

    #[test]
    fn traffic_keeps_to_every_limit_that_covers_it_once() {
        let plan = plan();
        let downs = |app, route| {
            let mut found = Vec::new();
            plan.covering(app, route, &mut found);
            let mut rates: Vec<u64> = found.iter().map(|limit| limit.1.down.unwrap()).collect();
            rates.sort();
            rates
        };
        assert_eq!(
            downs(Some(7), Route::Adapter(3)),
            [600, 1000, 2000, 8000, 9000]
        );
        assert_eq!(downs(Some(8), Route::Adapter(3)), [8000, 9000]);
        assert_eq!(downs(Some(9), Route::Adapter(3)), [2000, 8000, 9000]);
        assert_eq!(downs(None, Route::Adapter(5)), [9000]);
        // The VPN client sends it again over Wi-Fi, and that is what counts.
        assert_eq!(downs(Some(7), Route::Adapter(4)), [1000, 2000, 7000]);
        assert_eq!(downs(Some(7), Route::Proxy), [600, 1000, 2000]);
        assert_eq!(downs(Some(8), Route::Proxy), [0u64; 0]);
    }

    const ME: [u8; 4] = [192, 168, 1, 10];
    const WEB: [u8; 4] = [93, 184, 216, 34];
    const LOOP: [u8; 4] = [127, 0, 0, 1];

    #[test]
    fn tells_which_way_packets_go() {
        let plan = plan();
        let way = |from, to, ports, outbound, loopback| {
            let data = packet(from, to, ports, 60);
            Packet::parse(&data).unwrap().way(&plan, outbound, loopback)
        };
        use Direction::*;
        assert_eq!(way(WEB, ME, (443, 5000), false, false), Some((5000, Down)));
        // TCP uploads are limited through what comes back.
        assert_eq!(way(ME, WEB, (5000, 443), true, false), None);
        // The LAN is not limited.
        assert_eq!(way([192, 168, 1, 1], ME, (445, 5000), false, false), None);
        // Loopback only counts towards the proxy.
        assert_eq!(way(LOOP, LOOP, (5000, 10808), true, true), Some((5000, Up)));
        assert_eq!(
            way(LOOP, LOOP, (10808, 5000), true, true),
            Some((5000, Down))
        );
        assert_eq!(way(LOOP, LOOP, (5000, 3000), true, true), None);

        let mut udp = packet(ME, WEB, (5000, 443), 60);
        udp[9] = 17;
        assert_eq!(
            Packet::parse(&udp).unwrap().way(&plan, true, false),
            Some((5000, Up))
        );
    }

    /// An incoming TCP packet with a window scale option of 7 on SYNs.
    fn reply(flags: u8, acknowledge: u32, window: u16) -> Vec<u8> {
        let mut data = packet(WEB, ME, (443, 5000), 44);
        data[28..32].copy_from_slice(&acknowledge.to_be_bytes());
        data[32] = 0x60;
        data[33] = flags;
        data[34..36].copy_from_slice(&window.to_be_bytes());
        data[40..44].copy_from_slice(&[1, 3, 3, 7]);
        data
    }

    #[test]
    fn uploads_follow_the_acknowledgements() {
        // A sender on a fast line that sends whatever the window allows and is
        // acknowledged 20 ms later.
        for rate in [10_000u64, 100_000, 5_000_000] {
            // A looser limit on everything must not get in the way.
            let both = [
                (APP, limits(1, rate)),
                (Target::EVERYTHING, limits(1, rate * 2)),
            ];
            let (mut uploads, mut lanes) = (Uploads::default(), HashMap::new());
            let mut arrive = |now, flags, number, window| {
                let mut data = reply(flags, number, window);
                let packet = Packet::parse(&data).unwrap();
                let paced = uploads.pace(&packet, &mut data, &mut lanes, &both, now);
                (
                    paced.due,
                    u64::from(u16::from_be_bytes([data[34], data[35]])),
                )
            };
            let first = u32::MAX - 20_000; // wraps around on the way
            let (_, window) = arrive(SECOND, 0x12, first, 65_535);
            let (mut now, mut window, mut sent) = (SECOND, window, 0u64);
            while now < 21 * SECOND {
                sent += window;
                let number = first.wrapping_add(sent as u32);
                let (due, raw) = arrive(now + SECOND / 50, 0x10, number, 60_000);
                assert!(due >= now, "acknowledgements stay in order");
                (now, window) = (due, raw << 7);
            }
            let got = sent / 20;
            assert!(
                got.abs_diff(rate) * 100 / rate <= 8,
                "{rate} B/s gave {got}"
            );
        }
    }

    #[test]
    fn a_held_acknowledgement_is_not_overtaken() {
        let (mut uploads, mut lanes) = (Uploads::default(), HashMap::new());
        let mut arrive = |now, number| {
            let mut data = reply(0x10, number, 500);
            let packet = Packet::parse(&data).unwrap();
            let limit = [(APP, limits(1, 10_000))];
            uploads
                .pace(&packet, &mut data, &mut lanes, &limit, now)
                .due
        };
        assert_eq!(arrive(SECOND, 1000), SECOND);
        let held = arrive(SECOND, 11_000);
        assert!(held > SECOND + SECOND / 2);
        assert_eq!(arrive(SECOND + 1, 11_000), held);
        assert_eq!(arrive(SECOND + 2, 5_000), held);
    }

    #[test]
    fn reads_the_window_scale() {
        assert_eq!(window_scale(&reply(2, 0, 0)[20..]), 7);
        let mut without = reply(2, 0, 0);
        without[40..44].copy_from_slice(&[2, 4, 5, 0xb4]);
        assert_eq!(window_scale(&without[20..]), 0);
        without[40..44].copy_from_slice(&[9, 0, 0, 0]);
        assert_eq!(window_scale(&without[20..]), 0);
    }

    #[test]
    fn splits_a_batch_by_header_length() {
        let mut batch = packet(ME, WEB, (1, 2), 60);
        batch.extend(packet(WEB, ME, (3, 4), 1500));
        let first = Packet::parse(&batch).unwrap();
        assert_eq!((first.length, first.source.1), (60, 1));
        let second = Packet::parse(&batch[60..]).unwrap();
        assert_eq!((second.length, second.destination.1), (1500, 4));
        assert!(Packet::parse(&batch[..30]).is_none());
        assert!(Packet::parse(&[]).is_none());
    }

    #[test]
    fn parses_ipv6_with_an_extension_header() {
        let mut data = vec![0u8; 40 + 8 + 20];
        data[0] = 0x60;
        data[4..6].copy_from_slice(&28u16.to_be_bytes());
        data[6] = 0;
        data[40] = 17;
        data[48..50].copy_from_slice(&53u16.to_be_bytes());
        let packet = Packet::parse(&data).unwrap();
        assert_eq!(
            (packet.length, packet.protocol, packet.source.1),
            (68, Protocol::Udp, 53)
        );
    }

    /// Asks WinDivert's own compiler, which works without the driver.
    #[test]
    fn filters_compile() {
        type Compile = unsafe extern "C" fn(
            *const c_char,
            i32,
            *mut c_char,
            u32,
            *mut *const c_char,
            *mut u32,
        ) -> i32;
        let dll =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../vendor/windivert/WinDivert.dll");
        let dll = HSTRING::from(
            dll.canonicalize()
                .unwrap()
                .to_str()
                .unwrap()
                .trim_start_matches(r"\\?\"),
        );
        let module = unsafe { LoadLibraryExW(&dll, None, LOAD_WITH_ALTERED_SEARCH_PATH) }.unwrap();
        let compile = symbol(module, s!("WinDivertHelperCompileFilter")).unwrap();
        let compile = unsafe { std::mem::transmute::<*mut c_void, Compile>(compile) };
        let check = |filter: &str| {
            let text = CString::new(filter).unwrap();
            let mut object = vec![0 as c_char; 64 * 1024];
            let (mut error, mut at) = (std::ptr::null(), 0);
            let size = object.len() as u32;
            let ok = unsafe {
                compile(
                    text.as_ptr(),
                    LAYER_NETWORK,
                    object.as_mut_ptr(),
                    size,
                    &mut error,
                    &mut at,
                )
            };
            let reason = || unsafe { std::ffi::CStr::from_ptr(error) }.to_string_lossy();
            assert!(ok != 0, "{} at {at} in {filter}", reason());
        };
        check(&packet_filter(&HashSet::new()));
        check(&packet_filter(&(1..=40).collect()));
    }

    #[test]
    fn a_new_socket_is_found_at_once() {
        let me = Processes::default().identify(std::process::id()).key;
        let plan = Arc::new(Plan {
            apps: [(me, 7)].into(),
            ..Default::default()
        });
        let mut owners = Owners::default();
        owners.prepare(&plan);
        let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = socket.local_addr().unwrap().port();
        assert_eq!(owners.find(Protocol::Udp, port), Some(7));
        assert_eq!(owners.find(Protocol::Udp, 0), None);
    }

    /// Offers far more than the limit and counts what gets through.
    fn delivered(limits: &[(Target, Limits)], size: usize, way: Direction) -> u64 {
        let (mut queue, mut sent) = (Queue::default(), 0);
        for step in 0..10_000 {
            let now = SECOND + step * SECOND / 1000;
            if let Some(due) = queue.book(limits, way, now, size)
                && due < 11 * SECOND
            {
                sent += size as u64;
            }
        }
        sent / 10
    }

    #[test]
    fn long_run_rate_matches_the_limit() {
        for (rate, size, way) in [
            (100_000, 1500, Direction::Down),
            (1_000_000, 1500, Direction::Down),
            (50_000, 1500, Direction::Up),
            (1_000_000, 65_000, Direction::Up),
        ] {
            let got = delivered(&[(APP, limits(rate, rate))], size, way);
            assert!(
                got.abs_diff(rate) * 100 / rate <= 8,
                "{rate} B/s gave {got}"
            );
        }
    }

    #[test]
    fn the_lowest_of_several_limits_holds() {
        let stack = |a, b| [(APP, limits(a, a)), (Target::EVERYTHING, limits(b, b))];
        for limits in [stack(100_000, 900_000), stack(900_000, 100_000)] {
            let got = delivered(&limits, 1500, Direction::Down);
            assert!(got.abs_diff(100_000) < 8_000, "{got}");
        }
    }

    #[test]
    fn slow_limits_still_let_packets_through() {
        let slow = [(APP, limits(2048, 2048))];
        assert!(delivered(&slow, 1500, Direction::Down) > 1500);
        assert!(delivered(&slow, 65_000, Direction::Up) > 1500);
    }

    #[test]
    fn an_idle_lane_answers_at_once() {
        let mut next = 0;
        assert_eq!(schedule(&mut next, SECOND, 10_000, 100), SECOND);
    }

    #[test]
    fn packets_leave_in_order() {
        let mut queue = Queue::default();
        let limit = [(APP, limits(1000, 1000))];
        for i in 0..5u8 {
            let due = queue.book(&limit, Direction::Down, 0, 100).unwrap();
            queue.hold(due, [i; 100].into(), Address::default());
        }
        let (due, wait) = queue.due(SECOND / 5);
        assert_eq!(
            due.iter().map(|held| held.bytes[0]).collect::<Vec<_>>(),
            [0, 1, 2]
        );
        assert!(wait.is_some());
    }
}
