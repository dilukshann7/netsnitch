//! Adapters, the networks they are on, open sockets and proxy settings.

use std::collections::{HashMap, HashSet};
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use netsnitch_protocol::{ConnectionState, NetworkKind, Protocol, Scope};
use windows::Win32::Foundation::{
    ERROR_BUFFER_OVERFLOW, ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS, HANDLE,
};
use windows::Win32::NetworkManagement::IpHelper::*;
use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows::Win32::Networking::NetworkListManager::{INetworkListManager, NetworkListManager};
use windows::Win32::Networking::WinSock::{
    AF_INET, AF_INET6, AF_UNSPEC, GetNameInfoW, NI_MAXHOST, NI_NAMEREQD, SOCKADDR_IN, SOCKADDR_IN6,
    SOCKET_ADDRESS, socklen_t,
};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoIncrementMTAUsage};
use windows::Win32::System::Registry::*;
use windows::core::{HSTRING, PWSTR, w};

#[derive(Clone, Debug)]
pub struct Adapter {
    pub guid: String,
    pub alias: String,
    pub description: String,
    pub kind: NetworkKind,
    /// Windows' network profile name; on Wi-Fi normally the SSID.
    pub profile: Option<String>,
    pub addresses: Vec<IpAddr>,
    pub gateways: Vec<IpAddr>,
    pub dns: Vec<IpAddr>,
    pub link_bps: u64,
    pub index: u32,
    pub luid: u64,
    metric: u32,
}

impl Adapter {
    /// Same adapter on a different network is a different network.
    pub fn key(&self) -> String {
        format!(
            "{}|{}",
            self.guid,
            self.profile.as_deref().unwrap_or_default()
        )
    }
}

/// Connected adapters, the one holding the default route first.
pub fn adapters() -> io::Result<Vec<Adapter>> {
    let flags = GAA_FLAG_INCLUDE_GATEWAYS | GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST;
    let mut size = 32 * 1024u32;
    let buffer = loop {
        // u64 elements keep the structures aligned.
        let mut buffer = vec![0u64; size.div_ceil(8) as usize];
        let head = buffer.as_mut_ptr().cast();
        let code =
            unsafe { GetAdaptersAddresses(AF_UNSPEC.0.into(), flags, None, Some(head), &mut size) };
        match code {
            code if code == ERROR_SUCCESS.0 => break buffer,
            code if code == ERROR_BUFFER_OVERFLOW.0 => continue,
            code => return Err(io::Error::from_raw_os_error(code as i32)),
        }
    };
    let profiles = profiles().unwrap_or_default();
    let mut found = Vec::new();
    let mut next = buffer.as_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
    while let Some(adapter) = unsafe { next.as_ref() } {
        next = adapter.Next;
        if adapter.OperStatus != IfOperStatusUp {
            continue;
        }
        let guid = unsafe { adapter.AdapterName.to_string() }
            .unwrap_or_default()
            .to_uppercase();
        let alias = wide(adapter.FriendlyName);
        let description = wide(adapter.Description);
        let metric = adapter.Ipv4Metric.min(adapter.Ipv6Metric);
        found.push(Adapter {
            kind: adapter_kind(adapter.IfType, &alias, &description),
            profile: profiles.get(&guid).cloned(),
            addresses: list(adapter.FirstUnicastAddress, |a| (a.Next, a.Address)),
            gateways: list(adapter.FirstGatewayAddress, |a| (a.Next, a.Address)),
            dns: list(adapter.FirstDnsServerAddress, |a| (a.Next, a.Address)),
            link_bps: match adapter.ReceiveLinkSpeed {
                u64::MAX => 0,
                speed => speed,
            },
            index: match unsafe { adapter.Anonymous1.Anonymous.IfIndex } {
                0 => adapter.Ipv6IfIndex,
                index => index,
            },
            luid: unsafe { adapter.Luid.Value },
            guid,
            alias,
            description,
            metric,
        });
    }
    found.sort_by_key(|a| (a.gateways.is_empty(), a.metric));
    Ok(found)
}

fn list<T>(first: *const T, step: impl Fn(&T) -> (*mut T, SOCKET_ADDRESS)) -> Vec<IpAddr> {
    let mut found = Vec::new();
    let mut next = first;
    while let Some(item) = unsafe { next.as_ref() } {
        let (following, address) = step(item);
        next = following;
        found.extend(ip_of(&address));
    }
    found
}

fn ip_of(address: &SOCKET_ADDRESS) -> Option<IpAddr> {
    let family = unsafe { address.lpSockaddr.as_ref()? }.sa_family;
    if family == AF_INET {
        let v4 = unsafe { &*address.lpSockaddr.cast::<SOCKADDR_IN>() };
        Some(IpAddr::V4(Ipv4Addr::from(
            unsafe { v4.sin_addr.S_un.S_addr }.to_ne_bytes(),
        )))
    } else if family == AF_INET6 {
        let v6 = unsafe { &*address.lpSockaddr.cast::<SOCKADDR_IN6>() };
        Some(IpAddr::V6(Ipv6Addr::from(unsafe { v6.sin6_addr.u.Byte })))
    } else {
        None
    }
}

fn wide(text: PWSTR) -> String {
    if text.is_null() {
        String::new()
    } else {
        unsafe { text.to_string() }.unwrap_or_default()
    }
}

const VPN_WORDS: &[&str] = &[
    "vpn",
    "tap-",
    "wintun",
    "wireguard",
    "tailscale",
    "zerotier",
    "anyconnect",
    "globalprotect",
    "pangp",
    "fortinet",
    "fortissl",
    "warp",
    "mullvad",
    "proton",
    "nordlynx",
    "sing-tun",
    "singbox",
    "sing-box",
    "v2ray",
    "xray",
    "clash",
    "mihomo",
    "tun2socks",
    "hiddify",
    "nekoray",
    "outline",
    "hamachi",
    "softether",
    "juniper",
    "pulse secure",
];
const VIRTUAL_WORDS: &[&str] = &[
    "hyper-v",
    "virtualbox",
    "vmware",
    "wsl",
    "host-only",
    "docker",
    "npcap",
    "vethernet",
];

fn adapter_kind(if_type: u32, alias: &str, description: &str) -> NetworkKind {
    const PPP: u32 = 23;
    const LOOPBACK: u32 = 24;
    const PROP_VIRTUAL: u32 = 53;
    const WIFI: u32 = 71;
    const TUNNEL: u32 = 131;
    let text = format!("{alias} {description}").to_lowercase();
    let mentions = |words: &[&str]| words.iter().any(|word| text.contains(word));
    match if_type {
        LOOPBACK => NetworkKind::Loopback,
        _ if mentions(VIRTUAL_WORDS) => NetworkKind::Virtual,
        PPP | PROP_VIRTUAL | TUNNEL => NetworkKind::Vpn,
        _ if mentions(VPN_WORDS) => NetworkKind::Vpn,
        WIFI => NetworkKind::Wifi,
        243 | 244 => NetworkKind::Cellular,
        _ => NetworkKind::Ethernet,
    }
}

/// Adapter GUID, braced and upper case, to network profile name.
fn profiles() -> windows::core::Result<HashMap<String, String>> {
    // Held for the life of the process. Tying it to a thread would pull COM
    // out from under any other thread still using it.
    static COM: OnceLock<()> = OnceLock::new();
    COM.get_or_init(|| _ = unsafe { CoIncrementMTAUsage() });
    let mut found = HashMap::new();
    let manager: INetworkListManager =
        unsafe { CoCreateInstance(&NetworkListManager, None, CLSCTX_ALL)? };
    let connections = unsafe { manager.GetNetworkConnections()? };
    loop {
        let mut item = [None];
        let mut fetched = 0;
        unsafe { connections.Next(&mut item, Some(&mut fetched))? };
        let (1, Some(connection)) = (fetched, item[0].take()) else {
            break;
        };
        let guid = unsafe { connection.GetAdapterId()? };
        let name = unsafe { connection.GetNetwork()?.GetName()? };
        found.insert(
            format!("{{{guid:?}}}").to_uppercase(),
            String::from_utf16_lossy(&name),
        );
    }
    Ok(found)
}

/// Set whenever an address or adapter comes or goes.
static CHANGED: AtomicBool = AtomicBool::new(false);

/// Starts noticing network changes for [`changed`].
pub fn watch_changes() {
    unsafe extern "system" fn on_change(
        _: *const std::ffi::c_void,
        _: *const MIB_UNICASTIPADDRESS_ROW,
        _: MIB_NOTIFICATION_TYPE,
    ) {
        CHANGED.store(true, Ordering::Release);
    }
    // Runs for the life of the process. If it fails, changes are still found
    // by looking every few seconds.
    let mut handle = HANDLE::default();
    _ = unsafe { NotifyUnicastIpAddressChange(AF_UNSPEC, Some(on_change), None, 0, &mut handle) };
}

/// Whether the network changed since the last call.
pub fn changed() -> bool {
    CHANGED.swap(false, Ordering::AcqRel)
}

/// Which adapter owns each local address.
#[derive(Default)]
pub struct AddressMap {
    owners: HashMap<IpAddr, (u32, NetworkKind)>,
}

impl AddressMap {
    pub fn insert(&mut self, address: IpAddr, network: u32, kind: NetworkKind) {
        self.owners.insert(address, (network, kind));
    }

    pub fn network(&self, address: IpAddr) -> Option<u32> {
        self.owners.get(&address).map(|owner| owner.0)
    }

    pub fn is_local(&self, address: IpAddr) -> bool {
        address.is_loopback() || address.is_unspecified() || self.owners.contains_key(&address)
    }

    /// Neither end is known, so the adapter list is probably out of date.
    pub fn is_stranger(&self, a: IpAddr, b: IpAddr) -> bool {
        !self.is_local(a) && !self.is_local(b) && !is_group(a) && !is_group(b)
    }

    /// Orders an event's two ends as (this PC, the other side).
    pub fn orient(&self, source: SocketAddr, destination: SocketAddr) -> (SocketAddr, SocketAddr) {
        let swap = !self.is_local(source.ip())
            && (self.is_local(destination.ip()) || is_group(destination.ip()));
        if swap {
            (destination, source)
        } else {
            (source, destination)
        }
    }

    pub fn scope(&self, local: IpAddr, remote: IpAddr) -> Scope {
        if self.is_local(remote) {
            Scope::Local
        } else if is_private(remote) || is_group(local) {
            Scope::Lan
        } else if matches!(self.owners.get(&local), Some((_, NetworkKind::Vpn))) {
            Scope::Vpn
        } else {
            Scope::Internet
        }
    }
}

fn is_group(ip: IpAddr) -> bool {
    ip.is_multicast() || ip == IpAddr::V4(Ipv4Addr::BROADCAST)
}

pub fn is_private(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => {
            let [a, b, ..] = ip.octets();
            ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || ip.is_multicast()
                || ip.is_broadcast()
                || ip.is_unspecified()
                || (a == 100 && (64..128).contains(&b))
        }
        IpAddr::V6(ip) => {
            ip.is_loopback()
                || ip.is_unspecified()
                || ip.is_multicast()
                || ip.is_unique_local()
                || ip.is_unicast_link_local()
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Socket {
    pub pid: u32,
    pub protocol: Protocol,
    pub local: SocketAddr,
    pub remote: Option<SocketAddr>,
    pub state: ConnectionState,
}

/// Every TCP and UDP socket on the PC with its owner.
pub fn sockets() -> io::Result<Vec<Socket>> {
    let mut found = Vec::new();
    let v4 = |raw: u32| IpAddr::V4(Ipv4Addr::from(raw.to_ne_bytes()));
    let v6 = |raw: [u8; 16]| IpAddr::V6(Ipv6Addr::from(raw)).to_canonical();
    let port = |raw: u32| u16::from_be(raw as u16);

    let tcp = |family: u32| {
        table(move |data, size| unsafe {
            GetExtendedTcpTable(data, size, false, family, TCP_TABLE_OWNER_PID_ALL, 0)
        })
    };
    let udp = |family: u32| {
        table(move |data, size| unsafe {
            GetExtendedUdpTable(data, size, false, family, UDP_TABLE_OWNER_PID, 0)
        })
    };
    let peer = |state, address| (state != ConnectionState::Listening).then_some(address);

    for row in rows::<MIB_TCPROW_OWNER_PID>(&tcp(AF_INET.0.into())?) {
        let state = tcp_state(row.dwState);
        found.push(Socket {
            pid: row.dwOwningPid,
            protocol: Protocol::Tcp,
            local: SocketAddr::new(v4(row.dwLocalAddr), port(row.dwLocalPort)),
            remote: peer(
                state,
                SocketAddr::new(v4(row.dwRemoteAddr), port(row.dwRemotePort)),
            ),
            state,
        });
    }
    for row in rows::<MIB_TCP6ROW_OWNER_PID>(&tcp(AF_INET6.0.into())?) {
        let state = tcp_state(row.dwState);
        found.push(Socket {
            pid: row.dwOwningPid,
            protocol: Protocol::Tcp,
            local: SocketAddr::new(v6(row.ucLocalAddr), port(row.dwLocalPort)),
            remote: peer(
                state,
                SocketAddr::new(v6(row.ucRemoteAddr), port(row.dwRemotePort)),
            ),
            state,
        });
    }
    let datagram = |pid, local| Socket {
        pid,
        protocol: Protocol::Udp,
        local,
        remote: None,
        state: ConnectionState::Datagram,
    };
    for row in rows::<MIB_UDPROW_OWNER_PID>(&udp(AF_INET.0.into())?) {
        let local = SocketAddr::new(v4(row.dwLocalAddr), port(row.dwLocalPort));
        found.push(datagram(row.dwOwningPid, local));
    }
    for row in rows::<MIB_UDP6ROW_OWNER_PID>(&udp(AF_INET6.0.into())?) {
        let local = SocketAddr::new(v6(row.ucLocalAddr), port(row.dwLocalPort));
        found.push(datagram(row.dwOwningPid, local));
    }
    Ok(found)
}

fn table(fetch: impl Fn(Option<*mut std::ffi::c_void>, &mut u32) -> u32) -> io::Result<Vec<u64>> {
    let mut size = 64 * 1024u32;
    loop {
        let mut buffer = vec![0u64; size.div_ceil(8) as usize];
        match fetch(Some(buffer.as_mut_ptr().cast()), &mut size) {
            code if code == ERROR_SUCCESS.0 => return Ok(buffer),
            // The table can grow between calls, so leave some headroom.
            code if code == ERROR_INSUFFICIENT_BUFFER.0 => size += 4096,
            code => return Err(io::Error::from_raw_os_error(code as i32)),
        }
    }
}

/// The IP helper tables are a `u32` count followed by 4-byte aligned rows.
fn rows<T: Copy>(table: &[u64]) -> Vec<T> {
    const { assert!(align_of::<T>() <= 4) };
    let bytes = size_of_val(table);
    let base = table.as_ptr().cast::<u8>();
    let count = unsafe { base.cast::<u32>().read() } as usize;
    let count = count.min((bytes - 4) / size_of::<T>());
    unsafe { std::slice::from_raw_parts(base.add(4).cast::<T>(), count) }.to_vec()
}

fn tcp_state(raw: u32) -> ConnectionState {
    match raw {
        2 => ConnectionState::Listening,
        3 | 4 => ConnectionState::Connecting,
        5 => ConnectionState::Established,
        _ => ConnectionState::Closing,
    }
}

/// Local ports that signed-in users' Windows proxy settings point at.
pub fn system_proxy_ports() -> HashSet<u16> {
    let mut ports = HashSet::new();
    for index in 0.. {
        let mut name = [0u16; 256];
        let mut length = name.len() as u32;
        let name_out = PWSTR(name.as_mut_ptr());
        let code = unsafe {
            RegEnumKeyExW(
                HKEY_USERS,
                index,
                Some(name_out),
                &mut length,
                None,
                None,
                None,
                None,
            )
        };
        if code != ERROR_SUCCESS {
            break;
        }
        let sid = String::from_utf16_lossy(&name[..length as usize]);
        if !sid.starts_with("S-1-5-21-") || sid.ends_with("_Classes") {
            continue;
        }
        let key = HSTRING::from(format!(
            r"{sid}\Software\Microsoft\Windows\CurrentVersion\Internet Settings"
        ));
        let mut enabled = 0u32;
        let mut size = 4;
        let code = unsafe {
            RegGetValueW(
                HKEY_USERS,
                &key,
                w!("ProxyEnable"),
                RRF_RT_REG_DWORD,
                None,
                Some((&raw mut enabled).cast()),
                Some(&mut size),
            )
        };
        if code != ERROR_SUCCESS || enabled == 0 {
            continue;
        }
        let mut server = [0u16; 1024];
        let mut size = size_of_val(&server) as u32;
        let code = unsafe {
            RegGetValueW(
                HKEY_USERS,
                &key,
                w!("ProxyServer"),
                RRF_RT_REG_SZ,
                None,
                Some(server.as_mut_ptr().cast()),
                Some(&mut size),
            )
        };
        if code == ERROR_SUCCESS {
            let end = server
                .iter()
                .position(|&unit| unit == 0)
                .unwrap_or(server.len());
            ports.extend(loopback_ports(&String::from_utf16_lossy(&server[..end])));
        }
    }
    ports
}

/// Accepts `127.0.0.1:10809` and `http=127.0.0.1:80;socks=localhost:1080`.
fn loopback_ports(setting: &str) -> Vec<u16> {
    setting
        .split(';')
        .filter_map(|entry| {
            let address = entry.rsplit('=').next()?.trim();
            let address = address.rsplit("//").next()?;
            let (host, port) = address.rsplit_once(':')?;
            let host = host.trim_matches(['[', ']']);
            let local = host.eq_ignore_ascii_case("localhost")
                || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback());
            local
                .then(|| port.trim_end_matches('/').parse().ok())
                .flatten()
        })
        .collect()
}

/// The name an address's owner gave it, from the PC's usual DNS server. Slow.
pub fn reverse_lookup(ip: IpAddr) -> Option<String> {
    let mut v4 = SOCKADDR_IN::default();
    let mut v6 = SOCKADDR_IN6::default();
    let address: &[u8] = match ip {
        IpAddr::V4(ip) => {
            v4.sin_family = AF_INET;
            v4.sin_addr.S_un.S_addr = u32::from_ne_bytes(ip.octets());
            unsafe { std::slice::from_raw_parts((&raw const v4).cast(), size_of_val(&v4)) }
        }
        IpAddr::V6(ip) => {
            v6.sin6_family = AF_INET6;
            v6.sin6_addr.u.Byte = ip.octets();
            unsafe { std::slice::from_raw_parts((&raw const v6).cast(), size_of_val(&v6)) }
        }
    };
    let mut name = [0u16; NI_MAXHOST as usize];
    let code = unsafe {
        GetNameInfoW(
            address.as_ptr().cast(),
            socklen_t(address.len() as i32),
            Some(&mut name),
            None,
            NI_NAMEREQD as i32,
        )
    };
    let end = name.iter().position(|&unit| unit == 0)?;
    let name = String::from_utf16_lossy(&name[..end]).to_ascii_lowercase();
    (code == 0 && !name.is_empty()).then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map() -> AddressMap {
        let mut map = AddressMap::default();
        map.insert("192.168.1.10".parse().unwrap(), 1, NetworkKind::Wifi);
        map.insert("10.8.0.2".parse().unwrap(), 2, NetworkKind::Vpn);
        map
    }

    #[test]
    fn scopes() {
        let map = map();
        let scope = |a: &str, b: &str| map.scope(a.parse().unwrap(), b.parse().unwrap());
        assert_eq!(scope("192.168.1.10", "8.8.8.8"), Scope::Internet);
        assert_eq!(scope("10.8.0.2", "8.8.8.8"), Scope::Vpn);
        assert_eq!(scope("192.168.1.10", "192.168.1.1"), Scope::Lan);
        assert_eq!(scope("192.168.1.10", "239.255.255.250"), Scope::Lan);
        assert_eq!(scope("127.0.0.1", "127.0.0.1"), Scope::Local);
        // Talking to our own LAN address never leaves the PC.
        assert_eq!(scope("192.168.1.10", "192.168.1.10"), Scope::Local);
        assert_eq!(scope("192.168.1.10", "100.70.0.1"), Scope::Lan);
        assert_eq!(scope("192.168.1.10", "100.128.0.1"), Scope::Internet);
    }

    #[test]
    fn events_are_oriented_either_way_round() {
        let map = map();
        let (us, them): (SocketAddr, SocketAddr) = (
            "192.168.1.10:5000".parse().unwrap(),
            "8.8.8.8:53".parse().unwrap(),
        );
        assert_eq!(map.orient(us, them), (us, them));
        assert_eq!(map.orient(them, us), (us, them));
    }

    #[test]
    fn adapter_kinds() {
        use NetworkKind::*;
        assert_eq!(adapter_kind(6, "Ethernet 2", "TAP-Windows Adapter V9"), Vpn);
        assert_eq!(adapter_kind(53, "wg0", "WireGuard Tunnel"), Vpn);
        assert_eq!(adapter_kind(71, "Wi-Fi", "Killer(R) Wi-Fi 6 AX1650i"), Wifi);
        assert_eq!(
            adapter_kind(6, "Ethernet", "Killer E2600 Gigabit"),
            Ethernet
        );
        assert_eq!(
            adapter_kind(
                6,
                "vEthernet (WSL (Hyper-V firewall))",
                "Hyper-V Virtual Ethernet Adapter"
            ),
            Virtual
        );
    }

    #[test]
    fn proxy_settings() {
        assert_eq!(loopback_ports("127.0.0.1:10809"), [10809]);
        assert_eq!(
            loopback_ports("http=localhost:80;socks=socks://127.0.0.1:1080"),
            [80, 1080]
        );
        assert!(loopback_ports("proxy.corp.example:8080").is_empty());
    }

    #[test]
    fn connected_networks_have_names() {
        let profiles = profiles().unwrap();
        let adapters = adapters().unwrap();
        assert_eq!(
            adapters.iter().any(|a| a.profile.is_some()),
            !profiles.is_empty()
        );
    }

    #[test]
    fn network_names_can_be_read_while_threads_come_and_go() {
        let until = std::time::Instant::now() + std::time::Duration::from_millis(500);
        let run = move || {
            while std::time::Instant::now() < until {
                profiles().unwrap();
            }
        };
        let steady = std::thread::spawn(run);
        while std::time::Instant::now() < until {
            std::thread::spawn(|| profiles().unwrap()).join().unwrap();
        }
        steady.join().unwrap();
    }

    #[test]
    fn live_tables_can_be_read() {
        assert!(!sockets().unwrap().is_empty());
        assert!(
            adapters()
                .unwrap()
                .iter()
                .any(|a| a.kind == NetworkKind::Loopback)
        );
    }
}
