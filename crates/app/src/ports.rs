//! What ports are normally used for.

use netsnitch_protocol::{Protocol, Service};

/// The everyday name of a service, if its port has one.
pub fn usual_name(service: Service) -> Option<&'static str> {
    use Protocol::{Tcp, Udp};
    Some(match (service.protocol, service.port) {
        (Tcp, 20 | 21) => "FTP",
        (Tcp, 22) => "SSH",
        (Tcp, 23) => "Telnet",
        (Tcp, 25 | 465 | 587) => "Sending mail",
        (Tcp | Udp, 53) => "DNS",
        (Tcp, 853) => "Encrypted DNS",
        (Udp, 67 | 68 | 546 | 547) => "DHCP",
        (Tcp, 80 | 8080) => "HTTP",
        (Tcp, 110 | 995) => "Mail (POP)",
        (Tcp, 143 | 993) => "Mail (IMAP)",
        (Udp, 123) => "Clock sync (NTP)",
        (Tcp, 135) => "Windows RPC",
        (Udp, 137 | 138) | (Tcp, 139) => "NetBIOS",
        (Tcp, 443 | 8443) => "HTTPS",
        (Udp, 443) => "HTTPS (QUIC)",
        (Tcp, 445) => "File sharing",
        (Udp, 500 | 4500) => "IPsec VPN",
        (Tcp | Udp, 1194) => "OpenVPN",
        (Udp, 1701) => "L2TP VPN",
        (Udp, 1900) => "Device discovery (SSDP)",
        (Tcp, 3306) => "MySQL",
        (Tcp | Udp, 3389) => "Remote desktop",
        (Tcp | Udp, 3478..=3481 | 5349) => "Calls (STUN)",
        (Tcp, 5222 | 5223 | 5228) => "Push messages",
        (Udp, 5353) => "Device discovery (mDNS)",
        (Udp, 5355) => "Name lookup (LLMNR)",
        (Tcp, 5432) => "PostgreSQL",
        (Tcp, 6379) => "Redis",
        (Tcp | Udp, 6881..=6889) => "BitTorrent",
        (Tcp | Udp, 7680) => "Windows update sharing",
        (Tcp | Udp, 27015..=27050) => "Steam",
        (Udp, 51820) => "WireGuard",
        _ => return None,
    })
}

/// `HTTPS`, or `TCP 9001` for a port without a usual name.
pub fn title(service: Service) -> String {
    usual_name(service).map_or_else(|| number(service), str::to_owned)
}

/// `TCP 443`.
pub fn number(service: Service) -> String {
    let protocol = match service.protocol {
        Protocol::Tcp => "TCP",
        Protocol::Udp => "UDP",
    };
    format!("{protocol} {}", service.port)
}

pub fn direction(service: Service) -> &'static str {
    if service.incoming {
        "incoming"
    } else {
        "outgoing"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_and_unknown_ports() {
        let title = |protocol, port| {
            title(Service {
                protocol,
                port,
                incoming: false,
            })
        };
        assert_eq!(title(Protocol::Tcp, 443), "HTTPS");
        assert_eq!(title(Protocol::Udp, 443), "HTTPS (QUIC)");
        assert_eq!(title(Protocol::Udp, 53), "DNS");
        assert_eq!(title(Protocol::Tcp, 22), "SSH");
        assert_eq!(title(Protocol::Udp, 22), "UDP 22");
        assert_eq!(title(Protocol::Tcp, 9001), "TCP 9001");
    }
}
