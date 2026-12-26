//! The contract between the NetSnitch UI and the collector service.
//!
//! Frames on the pipe are a little-endian `u32` length followed by that many
//! bytes of postcard. The exchange is strictly request then response, so one
//! blocking connection is enough and nothing is ever pushed.

mod attribution;
mod client;
mod rules;

use std::io::{self, Read, Write};
use std::net::{IpAddr, SocketAddr};

use serde::{Deserialize, Serialize, de::DeserializeOwned};

pub use attribution::{Carriage, attribute};
pub use client::{Client, PIPE_ACCESS};
pub use rules::active_rules;

pub const PIPE_NAME: &str = r"\\.\pipe\netsnitch";
pub const SERVICE_NAME: &str = "NetSnitch";
pub const SERVICE_EXE: &str = "netsnitch-service.exe";
/// Bumped whenever a message changes shape. Mismatched peers refuse to talk.
pub const PROTOCOL_VERSION: u32 = 5;
/// Larger frames are treated as a protocol error, never allocated.
pub const MAX_FRAME: usize = 16 * 1024 * 1024;
/// Finest resolution kept forever. Fifteen minutes divides every real UTC
/// offset (+05:30, +05:45, ...), so local days always land on a boundary.
pub const BUCKET_SECS: i64 = 15 * 60;
/// How many past ticks the service remembers for a client that just connected.
pub const TICK_HISTORY: usize = 120;
/// Addresses, ports and single connections are pruned after this long. Totals
/// per app and network are kept.
pub const DETAIL_RETENTION_SECS: i64 = 90 * 86_400;
/// For this long back, [`Request::Analyze`] can tell minutes apart. Before
/// that it can tell [`BUCKET_SECS`] apart.
pub const MINUTE_RETENTION_SECS: i64 = 48 * 3600;
/// Lowest accepted speed limit. Below this TCP connections stall and drop.
pub const MIN_LIMIT: u64 = 2 * 1024;

/// Most app groups there can be, and most characters in the name of one.
pub const MAX_APP_GROUPS: usize = 100;
pub const MAX_NAME: usize = 60;
/// Most rules there can be.
pub const MAX_RULES: usize = 1000;
/// Most blocked destinations there can be.
pub const MAX_BLOCKS: usize = 500;

/// Row ids in the service's database. Stable across restarts.
pub type AppId = u32;
pub type NetworkId = u32;
pub type AppGroupId = u32;
/// Seconds since the Unix epoch, UTC.
pub type UnixTime = i64;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Traffic {
    pub down: u64,
    pub up: u64,
}

impl Traffic {
    pub const ZERO: Self = Self { down: 0, up: 0 };

    pub fn total(self) -> u64 {
        self.down.saturating_add(self.up)
    }

    pub fn is_zero(self) -> bool {
        self == Self::ZERO
    }
}

impl std::ops::Add for Traffic {
    type Output = Self;
    fn add(self, rhs: Self) -> Self {
        Self {
            down: self.down.saturating_add(rhs.down),
            up: self.up.saturating_add(rhs.up),
        }
    }
}

impl std::ops::AddAssign for Traffic {
    fn add_assign(&mut self, rhs: Self) {
        *self = *self + rhs;
    }
}

impl std::iter::Sum for Traffic {
    fn sum<I: Iterator<Item = Self>>(iter: I) -> Self {
        iter.fold(Self::ZERO, |a, b| a + b)
    }
}

/// Where a packet went. Kept apart so that no total counts bytes twice when a
/// proxy or VPN is running.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Scope {
    /// Public address, not through a VPN adapter. What an ISP bills.
    Internet,
    /// Private, link-local, broadcast or multicast address.
    Lan,
    /// Public address through a VPN adapter. The VPN client sends the same
    /// bytes again as `Internet`.
    Vpn,
    /// Loopback to a proxy such as v2ray, which sends the same bytes again as
    /// `Internet`.
    Proxied,
    /// Any other loopback traffic. Never leaves the PC.
    Local,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Scoped {
    pub internet: Traffic,
    pub lan: Traffic,
    pub vpn: Traffic,
    pub proxied: Traffic,
    pub local: Traffic,
}

impl Scoped {
    pub fn is_zero(&self) -> bool {
        *self == Self::default()
    }

    pub fn get_mut(&mut self, scope: Scope) -> &mut Traffic {
        match scope {
            Scope::Internet => &mut self.internet,
            Scope::Lan => &mut self.lan,
            Scope::Vpn => &mut self.vpn,
            Scope::Proxied => &mut self.proxied,
            Scope::Local => &mut self.local,
        }
    }

    /// What one app exchanged with the internet by any route. Do not sum this
    /// over apps: a VPN client's share repeats the others'. Use [`attribute`]
    /// to split a total, and `internet` of the sum for the total itself.
    pub fn any_route(&self) -> Traffic {
        self.internet + self.vpn + self.proxied
    }
}

impl std::ops::AddAssign for Scoped {
    fn add_assign(&mut self, rhs: Self) {
        self.internet += rhs.internet;
        self.lan += rhs.lan;
        self.vpn += rhs.vpn;
        self.proxied += rhs.proxied;
        self.local += rhs.local;
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppInfo {
    pub id: AppId,
    /// Full Win32 path, or a bare name such as `System` for kernel traffic.
    pub path: String,
    /// File description or, for service hosts, the service's display name.
    pub name: String,
    /// Set when this is one Windows service inside a shared `svchost.exe`.
    pub service: Option<String>,
    pub first_seen: UnixTime,
    /// A VPN client or local proxy: it moves other apps' bytes. This is what
    /// the person chose, or else what the service found out.
    pub carrier: bool,
    /// What the person chose, if they did not leave it to the service.
    pub carrier_choice: Option<bool>,
    /// Whether [`Rule::access`] can be set for it. False for service hosts and
    /// kernel traffic, where going by path would hit unrelated services.
    pub can_block: bool,
}

impl AppInfo {
    /// Whether [`Catalog::vpn_only`] lets it through if it is a carrier. That
    /// goes by path as well, and always lets kernel traffic through.
    pub fn can_pass_vpn_only(&self) -> bool {
        self.can_block || self.path == "System"
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NetworkKind {
    Wifi,
    Ethernet,
    Cellular,
    Vpn,
    /// Hyper-V, WSL, VirtualBox and other host-only adapters.
    Virtual,
    Loopback,
}

/// A network this PC has used: one Windows network profile on one adapter, so
/// home and office Wi-Fi are two networks.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkInfo {
    pub id: NetworkId,
    /// Windows' profile name, normally the SSID on Wi-Fi.
    pub name: String,
    /// Adapter alias such as `Wi-Fi` or `Ethernet 2`.
    pub adapter: String,
    pub kind: NetworkKind,
    pub first_seen: UnixTime,
}

/// Address details of a network that is connected right now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveNetwork {
    pub id: NetworkId,
    /// Hardware or driver description, e.g. `TAP-Windows Adapter V9`.
    pub description: String,
    pub addresses: Vec<IpAddr>,
    pub gateways: Vec<IpAddr>,
    pub dns: Vec<IpAddr>,
    pub link_bps: u64,
    /// Carries the default route, so ordinary traffic leaves through it.
    pub default_route: bool,
}

/// A local proxy that other apps send their traffic through.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyInfo {
    pub app: AppId,
    pub endpoints: Vec<SocketAddr>,
    /// Windows' system proxy setting points at this one.
    pub system_proxy: bool,
}

/// Apps that rules and filters can treat as one. An app can be in several.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppGroup {
    pub id: AppGroupId,
    /// Unique, whatever the case of its letters.
    pub name: String,
    pub members: Vec<AppId>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Subject {
    #[default]
    Everything,
    Group(AppGroupId),
    App(AppId),
}

/// What a rule covers. The default is everything on this PC.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Target {
    pub subject: Subject,
    /// `None` is any network.
    pub network: Option<NetworkId>,
}

impl Target {
    pub const EVERYTHING: Self = Self {
        subject: Subject::Everything,
        network: None,
    };

    pub fn app(app: AppId) -> Self {
        Self {
            subject: Subject::App(app),
            network: None,
        }
    }

    /// How closely this describes some traffic. Of all rules that cover it,
    /// the one with the highest number decides on its [`Access`]. Between
    /// equals, which takes an app in two groups, a block wins.
    pub fn precision(self) -> u8 {
        let subject = match self.subject {
            Subject::Everything => 0,
            Subject::Group(_) => 2,
            Subject::App(_) => 4,
        };
        subject + u8::from(self.network.is_some())
    }

    /// Whether this covers traffic over `network` of an app that is in
    /// `groups`.
    pub fn covers(self, app: AppId, groups: &[AppGroupId], network: Option<NetworkId>) -> bool {
        let subject = match self.subject {
            Subject::Everything => true,
            Subject::Group(group) => groups.contains(&group),
            Subject::App(own) => own == app,
        };
        subject && self.network.is_none_or(|own| Some(own) == network)
    }
}

/// When a rule applies: from `from` to `to` on the chosen days, local time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Schedule {
    /// One bit per day the window begins on. Bit 0 is Monday.
    pub days: u8,
    /// Minutes after midnight, below 1440.
    pub from: u16,
    /// If this is not after `from`, the window ends on the next day. The same
    /// value for both makes it 24 hours long.
    pub to: u16,
}

/// Rules are told apart by this, so one target can have a rule for all the
/// time and others for certain hours.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RuleKey {
    pub target: Target,
    /// `None` is all the time.
    pub schedule: Option<Schedule>,
}

/// May traffic pass? The most precise rule that says so decides: with
/// everything blocked, an allowed app still works.
///
/// A rule for an app or a group is about all of its traffic. For a group it
/// leaves out members that cannot be blocked. One for a network or for
/// everything is about internet traffic only, so that the local network and
/// programs talking to each other on this PC keep working.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Access {
    /// Leaves it to less precise rules, and is allowed if there are none.
    #[default]
    Unset,
    Blocked,
    /// An exception to a less precise block, or on a schedule, to a block of
    /// the same target for all the time. Without one there is nothing for
    /// everything to be an exception to, so that is refused.
    Allowed,
}

/// What to do with the traffic of a [`Target`]. All-default means no rule.
/// [`active_rules`] works out which apply at a given time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    /// Bytes per second of internet traffic, shared by all that the target
    /// covers. Unlike access, limits add to each other: traffic keeps to every
    /// one that covers it.
    pub down_limit: Option<u64>,
    pub up_limit: Option<u64>,
    pub access: Access,
}

impl Rule {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    pub fn has_limit(&self) -> bool {
        self.down_limit.is_some() || self.up_limit.is_some()
    }
}

/// Somewhere no app may connect to or be reached from, whatever its rules.
/// At least one of `ip` and `port` is set.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Destination {
    /// An address, or a range with fewer than all bits of `prefix`.
    pub ip: Option<IpAddr>,
    /// Leading bits that have to match: 32 or 128 for a single address.
    /// Ignored without `ip`.
    pub prefix: u8,
    /// `None` for both.
    pub protocol: Option<Protocol>,
    /// The other side's port.
    pub port: Option<u16>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Block {
    pub destination: Destination,
    /// What the user knew it as, such as the host name it was blocked from.
    pub label: String,
    pub added: UnixTime,
}

/// When an allowance starts over, at midnight local time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Period {
    Day,
    /// 0 is Monday, 6 is Sunday.
    Week {
        starts: u8,
    },
    /// 1 to 31. Shorter months start over on their last day.
    Month {
        day: u8,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Counted {
    Total,
    Download,
    Upload,
}

/// What happens for the rest of the period once an allowance is used up.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OnceUsed {
    /// Only tell.
    Warn,
    /// As a [`Rule`] with these limits on the same target.
    Slow {
        down_limit: Option<u64>,
        up_limit: Option<u64>,
    },
    /// As a [`Rule`] that blocks the same target. Allowed apps still work.
    Block,
}

/// How much internet traffic a network, or the whole PC, may use per period.
/// Counted as it leaves the PC, so VPN and proxy traffic counts once.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Allowance {
    pub bytes: u64,
    pub counted: Counted,
    pub period: Period,
    pub once_used: OnceUsed,
    /// Used in the current period before NetSnitch was counting, or on other
    /// devices. The service drops it when the period ends.
    pub already_used: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AllowanceState {
    /// `None` is the whole PC.
    pub network: Option<NetworkId>,
    pub allowance: Allowance,
    /// So far in this period, `already_used` included.
    pub used: u64,
    pub period_start: UnixTime,
    pub period_end: UnixTime,
}

impl AllowanceState {
    pub fn is_used_up(&self) -> bool {
        self.used >= self.allowance.bytes
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Protocol {
    Tcp,
    Udp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConnectionState {
    Listening,
    Connecting,
    Established,
    Closing,
    /// UDP has no connections, only bound sockets and the peers seen on them.
    Datagram,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Connection {
    pub app: AppId,
    pub pid: u32,
    pub protocol: Protocol,
    pub local: SocketAddr,
    pub remote: Option<SocketAddr>,
    /// Name the PC looked up to get this address, or else the one its owner
    /// registered for it (reverse DNS).
    pub host: Option<String>,
    pub state: ConnectionState,
    pub scope: Scope,
    pub network: Option<NetworkId>,
    /// Since the service first saw this connection.
    pub bytes: Traffic,
    /// Bytes per second over the last tick.
    pub rate: Traffic,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteUsage {
    pub app: AppId,
    pub ip: IpAddr,
    pub host: Option<String>,
    pub scope: Scope,
    pub traffic: Traffic,
    pub last_seen: UnixTime,
}

/// What a connection was for, as far as its port tells.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Service {
    pub protocol: Protocol,
    /// The well-known end: the other side's port, or ours if `incoming`.
    pub port: u16,
    /// The other side connected to this PC.
    pub incoming: bool,
}

/// Which traffic an analysis covers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Reach {
    /// All internet use by any route, each byte once. The other three internet
    /// choices add up to this.
    #[default]
    Internet,
    /// Neither through a VPN nor through a local proxy.
    Direct,
    Vpn,
    Proxied,
    Lan,
}

/// Every part that is set has to match.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Filter {
    pub reach: Reach,
    pub app: Option<AppId>,
    /// Any member of this group.
    pub group: Option<AppGroupId>,
    pub network: Option<NetworkId>,
    /// As found in [`Key::Site`].
    pub site: Option<String>,
    pub ip: Option<IpAddr>,
    pub service: Option<Service>,
}

impl Filter {
    /// Needs the per-address records, which go back [`DETAIL_RETENTION_SECS`].
    pub fn needs_detail(&self) -> bool {
        self.site.is_some() || self.ip.is_some() || self.service.is_some()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Dimension {
    App,
    Site,
    Address,
    Network,
    Service,
    /// Everything together: who, where to, what for and over which network.
    Connection,
}

impl Dimension {
    pub fn needs_detail(self) -> bool {
        !matches!(self, Self::App | Self::Network)
    }
}

/// What a [`Group`] stands for. `None` inside means that it was not recorded.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Key {
    App(AppId),
    /// The registered part of a host name, such as `example.com` for
    /// `cdn.example.com`, or the bare address if it has no name.
    Site(String),
    Address(IpAddr),
    Network(Option<NetworkId>),
    Service(Option<Service>),
    Connection {
        app: AppId,
        ip: IpAddr,
        service: Option<Service>,
        network: Option<NetworkId>,
        scope: Scope,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Group {
    pub key: Key,
    /// For addresses and connections, as in [`RemoteUsage::host`].
    pub host: Option<String>,
    pub total: Traffic,
    /// One entry per interval for the largest groups, empty for the others.
    pub series: Vec<Traffic>,
    /// How many connections were opened. 0 if that was not recorded.
    pub connections: u32,
    /// Earliest and latest traffic inside the timeframe, to the minute for
    /// recent traffic and to [`BUCKET_SECS`] for older.
    pub first_seen: UnixTime,
    pub last_seen: UnixTime,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Analysis {
    /// Largest first, at most as many as asked for.
    pub groups: Vec<Group>,
    /// How many groups there are in all.
    pub group_count: u32,
    /// Everything that matches the filter, per interval. The groups are parts
    /// of this.
    pub total: Vec<Traffic>,
    /// The answer is complete from here on. Later than the timeframe's start
    /// if recording began, or details were pruned, after that.
    pub complete_from: UnixTime,
}

/// Bytes moved during one tick.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tick {
    /// Increases by one per tick; restarts at 1 with the service.
    pub seq: u64,
    pub time: UnixTime,
    /// Measured length. Rates are `bytes * 1000 / interval_ms`.
    pub interval_ms: u32,
    /// Sum over all apps. The machine's real usage is `total.internet`.
    pub total: Scoped,
    /// Only apps that moved bytes.
    pub apps: Vec<(AppId, Scoped)>,
    pub networks: Vec<(NetworkId, Traffic)>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LimiterState {
    /// No limit is set, so the WinDivert driver is not loaded.
    Idle,
    Running,
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    pub service_version: String,
    /// When this database started recording.
    pub recording_since: UnixTime,
    /// Events the kernel dropped since the service started. Non-zero means
    /// the numbers are an undercount.
    pub lost_events: u64,
    pub limiter: LimiterState,
    /// Why blocking does not work, if it does not.
    pub block_error: Option<String>,
    pub allowances: Vec<AllowanceState>,
    /// Why recording does not work, if it does not.
    pub capture_error: Option<String>,
    /// Changes whenever [`Catalog`] would. Refetch the catalog when it does.
    pub catalog_revision: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Catalog {
    pub apps: Vec<AppInfo>,
    pub networks: Vec<NetworkInfo>,
    pub active: Vec<ActiveNetwork>,
    pub proxies: Vec<ProxyInfo>,
    /// All of them, whether or not they apply right now.
    pub rules: Vec<(RuleKey, Rule)>,
    /// By name.
    pub groups: Vec<AppGroup>,
    pub blocks: Vec<Block>,
    /// Internet traffic may only leave through a VPN adapter or a known VPN
    /// client or proxy. Counts as a block on everything, with that exception.
    pub vpn_only: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Request {
    /// Must be the first request on a connection. [`Client`] sends it.
    Hello {
        version: u32,
    },
    /// Ticks after `after`, oldest first, at most [`TICK_HISTORY`]. Pass 0 for
    /// everything remembered.
    Live {
        after: u64,
    },
    Catalog,
    Connections,
    /// Per-app totals over `from..to`, traffic not yet on disk included.
    Totals {
        from: UnixTime,
        to: UnixTime,
        network: Option<NetworkId>,
    },
    NetworkTotals {
        from: UnixTime,
        to: UnixTime,
    },
    /// Traffic between each pair of consecutive edges. `edges` is ascending,
    /// holds 2..=2000 entries and is rounded to [`BUCKET_SECS`]. `None` sums.
    Series {
        edges: Vec<UnixTime>,
        app: Option<AppId>,
        network: Option<NetworkId>,
    },
    /// Addresses contacted, most traffic first.
    Remotes {
        from: UnixTime,
        to: UnixTime,
        app: Option<AppId>,
        limit: u32,
    },
    /// Splits the traffic between the first and the last edge. Unlike the other
    /// requests this leaves nothing to add up or to attribute: a VPN client's
    /// or proxy's share is already reduced to what is its own.
    ///
    /// `edges` is ascending and holds 2..=2000 entries. Minutes can be told
    /// apart if the timeframe starts within [`MINUTE_RETENTION_SECS`]. For an
    /// earlier start, choose edges on [`BUCKET_SECS`]. Others are rounded down,
    /// except for the last one, which is rounded up.
    Analyze {
        edges: Vec<UnixTime>,
        filter: Filter,
        by: Dimension,
        /// How many groups to return, at most 1000.
        limit: u32,
        /// How many of them, from the largest, come with a series.
        series: u32,
    },
    /// Puts `rule` in place of the one with the same key. An empty rule removes
    /// it. `replaces` is removed in the same step, to move a rule to another
    /// target or schedule.
    SetRule {
        key: RuleKey,
        rule: Rule,
        replaces: Option<RuleKey>,
    },
    /// Changes the group, or adds one if `id` is `None`. Answered with
    /// [`Response::Group`].
    SaveGroup {
        id: Option<AppGroupId>,
        name: String,
        members: Vec<AppId>,
    },
    /// Removes the group along with its rules.
    RemoveGroup(AppGroupId),
    /// Adds a block, or updates the label of the one that is there.
    AddBlock {
        destination: Destination,
        label: String,
    },
    RemoveBlock {
        destination: Destination,
    },
    SetVpnOnly(bool),
    /// Says whether an app is a VPN client or local proxy. `None` leaves it to
    /// the service to find out.
    SetCarrier {
        app: AppId,
        carrier: Option<bool>,
    },
    /// `None` for the network means the whole PC, `None` for the allowance
    /// removes it.
    SetAllowance {
        network: Option<NetworkId>,
        allowance: Option<Allowance>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Response {
    Hello {
        version: u32,
    },
    Live {
        ticks: Vec<Tick>,
        status: Status,
    },
    Catalog(Catalog),
    Connections(Vec<Connection>),
    Totals(Vec<(AppId, Scoped)>),
    NetworkTotals(Vec<(NetworkId, Scoped)>),
    /// One entry per interval, so `edges.len() - 1` in total.
    Series(Vec<Scoped>),
    Remotes(Vec<RemoteUsage>),
    Analysis(Analysis),
    /// The id of the group that was saved.
    Group(AppGroupId),
    Done,
    Error(String),
}

/// Writes one length-prefixed message.
pub fn write_frame(out: &mut impl Write, message: &impl Serialize) -> io::Result<()> {
    let mut frame = vec![0; 4];
    frame = postcard::to_extend(message, frame).map_err(io::Error::other)?;
    let len = frame.len() - 4;
    if len > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "message too large",
        ));
    }
    frame[..4].copy_from_slice(&(len as u32).to_le_bytes());
    out.write_all(&frame)
}

/// Reads one length-prefixed message.
pub fn read_frame<T: DeserializeOwned>(input: &mut impl Read) -> io::Result<T> {
    let mut len = [0; 4];
    input.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len) as usize;
    if len > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "message too large",
        ));
    }
    let mut body = vec![0; len];
    input.read_exact(&mut body)?;
    postcard::from_bytes(&body).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_round_trip() {
        let request = Request::Series {
            edges: vec![0, 900, 1800],
            app: Some(7),
            network: None,
        };
        let mut buffer = Vec::new();
        write_frame(&mut buffer, &request).unwrap();
        assert_eq!(
            read_frame::<Request>(&mut buffer.as_slice()).unwrap(),
            request
        );
    }

    #[test]
    fn oversized_frame_is_rejected_without_allocating() {
        let error = read_frame::<Request>(&mut [0xff; 8].as_slice()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }
}
