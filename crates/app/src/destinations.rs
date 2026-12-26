//! Reading and naming the addresses and ports that can be blocked.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use netsnitch_protocol::{Destination, Protocol};

/// Understands what someone typed, or says what is wrong with it.
pub fn parse(
    address: &str,
    port: &str,
    protocol: Option<Protocol>,
) -> Result<Destination, &'static str> {
    let mut address = address.trim();
    let mut port = port.trim().to_owned();
    if address.is_empty() && port.is_empty() {
        return Err("Enter an address, a range or a port.");
    }
    // `1.2.3.4:443` and `[::1]:443`, as they are often copied.
    let pasted = address.parse::<SocketAddr>().ok();
    let bare = pasted.map(|p| p.ip().to_string());
    if let (Some(pasted), Some(bare)) = (pasted, &bare)
        && port.is_empty()
    {
        port = pasted.port().to_string();
        address = bare;
    }
    let port = match port.as_str() {
        "" => None,
        text if text.contains('-') || text.contains(',') => {
            return Err("Only one port at a time. Add another entry for each further port.");
        }
        text => match text.parse::<u16>() {
            Ok(port) if port > 0 => Some(port),
            _ => return Err("A port is a number from 1 to 65535."),
        },
    };
    if address.is_empty() {
        return Ok(Destination {
            ip: None,
            prefix: 0,
            protocol,
            port,
        });
    }
    let (ip, prefix) = match address.split_once('/') {
        Some((ip, prefix)) => (ip.trim(), Some(prefix.trim())),
        None => (address, None),
    };
    let Ok(ip) = ip
        .trim_start_matches('[')
        .trim_end_matches(']')
        .parse::<IpAddr>()
    else {
        return Err(not_an_address(address));
    };
    let bits = if ip.is_ipv4() { 32 } else { 128 };
    let prefix = match prefix.map(str::parse::<u8>) {
        None => bits,
        Some(Ok(prefix)) if prefix <= bits => prefix,
        Some(_) if ip.is_ipv4() => return Err("The number after the slash goes from 1 to 32."),
        Some(_) => return Err("The number after the slash goes from 1 to 128."),
    };
    if prefix == 0 {
        return Err(if port.is_some() {
            "Leave the address empty to block a port everywhere."
        } else {
            "That is every address there is. Use \"Block all internet\" for this."
        });
    }
    if ip.is_loopback() {
        return Err("That address is this PC itself. Blocking it would break local programs.");
    }
    if ip.is_unspecified() {
        return Err("That is not an address anything can connect to.");
    }
    Ok(Destination {
        ip: Some(masked(ip, prefix)),
        prefix,
        protocol,
        port,
    })
}

fn not_an_address(text: &str) -> &'static str {
    let numbers = text
        .chars()
        .all(|c| c.is_ascii_digit() || ".:/".contains(c));
    if numbers || text.contains(':') && !text.contains("//") {
        "That is not a complete address. Examples: 203.0.113.7, 203.0.113.0/24 or 2001:db8::1."
    } else {
        "Names cannot be blocked, only addresses. Find a site's addresses on the Connections page."
    }
}

/// Clears the bits that do not matter, as ranges are written.
fn masked(ip: IpAddr, prefix: u8) -> IpAddr {
    match ip {
        IpAddr::V4(ip) => {
            let mask = u32::MAX.checked_shl(32 - u32::from(prefix)).unwrap_or(0);
            Ipv4Addr::from(u32::from(ip) & mask).into()
        }
        IpAddr::V6(ip) => {
            let mask = u128::MAX.checked_shl(128 - u32::from(prefix)).unwrap_or(0);
            Ipv6Addr::from(u128::from(ip) & mask).into()
        }
    }
}

/// One address, whatever port and protocol.
pub fn single(ip: IpAddr) -> Destination {
    Destination {
        ip: Some(ip),
        prefix: if ip.is_ipv4() { 32 } else { 128 },
        protocol: None,
        port: None,
    }
}

pub fn covers(destination: &Destination, ip: IpAddr, port: u16, protocol: Protocol) -> bool {
    let address = destination
        .ip
        .is_none_or(|own| own.is_ipv4() == ip.is_ipv4() && masked(ip, destination.prefix) == own);
    address
        && destination.port.is_none_or(|own| own == port)
        && destination.protocol.is_none_or(|own| own == protocol)
}

/// `203.0.113.0/24`, `203.0.113.7` or `Any address`.
pub fn address(destination: &Destination) -> String {
    let Some(ip) = destination.ip else {
        return "Any address".into();
    };
    if is_single(destination) {
        ip.to_string()
    } else {
        format!("{ip}/{}", destination.prefix)
    }
}

fn is_single(destination: &Destination) -> bool {
    let bits = if destination.ip.is_some_and(|ip| ip.is_ipv4()) {
        32
    } else {
        128
    };
    destination.prefix == bits
}

/// `Any port`, `Port 25` or `TCP port 25`.
pub fn port(destination: &Destination) -> String {
    let protocol = match destination.protocol {
        None => "",
        Some(Protocol::Tcp) => "TCP",
        Some(Protocol::Udp) => "UDP",
    };
    match (destination.port, protocol) {
        (None, "") => "Any port".into(),
        (None, protocol) => format!("Any {protocol} port"),
        (Some(port), "") => format!("Port {port}"),
        (Some(port), protocol) => format!("{protocol} port {port}"),
    }
}

/// What a range includes, for checking it before it is blocked.
pub fn extent(destination: &Destination) -> Option<String> {
    let ip = destination.ip.filter(|_| !is_single(destination))?;
    match ip {
        IpAddr::V4(first) => {
            let count = 1u64 << (32 - destination.prefix);
            let last = Ipv4Addr::from(u32::from(first) | (count - 1) as u32);
            Some(format!("{count} addresses, {first} to {last}"))
        }
        IpAddr::V6(_) => Some(format!(
            "Every address that starts like {ip}, {} bits long",
            destination.prefix
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(address: &str, port: &str) -> Result<String, &'static str> {
        parse(address, port, None).map(|d| format!("{}, {}", self::address(&d), self::port(&d)))
    }

    #[test]
    fn addresses_ranges_and_ports_are_understood() {
        let ok = |address, port| read(address, port).unwrap();
        assert_eq!(ok(" 203.0.113.7 ", ""), "203.0.113.7, Any port");
        assert_eq!(ok("203.0.113.7/24", ""), "203.0.113.0/24, Any port");
        assert_eq!(ok("2001:db8::1", "53"), "2001:db8::1, Port 53");
        assert_eq!(ok("[2001:db8::1]:53", ""), "2001:db8::1, Port 53");
        assert_eq!(ok("2001:db8:1:2::9/32", ""), "2001:db8::/32, Any port");
        assert_eq!(ok("203.0.113.7:443", ""), "203.0.113.7, Port 443");
        assert_eq!(ok("", "25"), "Any address, Port 25");
        let udp = parse("", "443", Some(Protocol::Udp)).unwrap();
        assert_eq!(port(&udp), "UDP port 443");
    }

    #[test]
    fn mistakes_are_explained() {
        let says = |address, port, words: &str| {
            let error = read(address, port).unwrap_err();
            assert!(error.contains(words), "{address:?} {port:?}: {error}");
        };
        says("", "", "Enter an address");
        says("example.com", "", "Names cannot be blocked");
        says("https://example.com/a", "", "Names cannot be blocked");
        says("203.0.113", "", "not a complete address");
        says("203.0.113.300", "", "not a complete address");
        says("2001:db8", "", "not a complete address");
        says("203.0.113.0/33", "", "1 to 32");
        says("2001:db8::/129", "", "1 to 128");
        says("203.0.113.0/x", "", "1 to 32");
        says("", "0", "1 to 65535");
        says("", "70000", "1 to 65535");
        says("", "80-90", "one port at a time".trim_start_matches("one"));
        says("0.0.0.0/0", "", "Block all internet");
        says("::/0", "", "Block all internet");
        says("0.0.0.0/0", "25", "Leave the address empty");
        says("127.0.0.1", "", "this PC itself");
        says("::1", "", "this PC itself");
        says("0.0.0.0", "", "not an address anything can connect to");
    }

    #[test]
    fn ranges_cover_what_they_say() {
        let range = parse("10.1.2.3/8", "", None).unwrap();
        let ip = |text: &str| text.parse::<IpAddr>().unwrap();
        assert!(covers(&range, ip("10.255.0.1"), 80, Protocol::Tcp));
        assert!(!covers(&range, ip("11.0.0.1"), 80, Protocol::Tcp));
        assert!(!covers(&range, ip("2001:db8::1"), 80, Protocol::Tcp));
        let port = parse("", "25", Some(Protocol::Tcp)).unwrap();
        assert!(covers(&port, ip("2001:db8::1"), 25, Protocol::Tcp));
        assert!(!covers(&port, ip("2001:db8::1"), 25, Protocol::Udp));
        let single = single(ip("203.0.113.7"));
        assert!(covers(&single, ip("203.0.113.7"), 1, Protocol::Udp));
        assert!(!covers(&single, ip("203.0.113.8"), 1, Protocol::Udp));
        assert_eq!(
            extent(&range).unwrap(),
            "16777216 addresses, 10.0.0.0 to 10.255.255.255"
        );
        assert_eq!(extent(&single), None);
    }
}
