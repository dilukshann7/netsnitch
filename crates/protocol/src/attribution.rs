use crate::{Scoped, Traffic};

/// How much VPN clients and proxies moved in some stretch of time, and how much
/// of that other apps had handed them.
///
/// With v2ray running, a browser's download shows up once between the browser
/// and v2ray (`proxied`) and again between v2ray and the internet
/// (`internet`). The browser keeps its bytes, and every carrier is left with
/// only what it moved beyond what other apps handed it: protocol overhead and
/// traffic of its own.
#[derive(Clone, Copy, Debug, Default)]
pub struct Carriage {
    moved: Traffic,
    carried: Traffic,
}

impl Carriage {
    /// Takes in one app's traffic.
    pub fn add(&mut self, bytes: &Scoped, carrier: bool) {
        if carrier {
            self.moved += bytes.internet + bytes.vpn;
        } else {
            self.carried += bytes.vpn + bytes.proxied;
        }
    }

    /// The part of a carrier's `internet` or `vpn` bytes that is its own.
    pub fn own(&self, bytes: Traffic) -> Traffic {
        Traffic {
            down: leftover(bytes.down, self.moved.down, self.carried.down),
            up: leftover(bytes.up, self.moved.up, self.carried.up),
        }
    }
}

/// Splits internet usage between apps without counting carried bytes twice.
///
/// `rows` holds each app's traffic and whether it is a carrier. The result is
/// in the same order.
pub fn attribute(rows: &[(Scoped, bool)]) -> Vec<Traffic> {
    let mut carriage = Carriage::default();
    for (bytes, carrier) in rows {
        carriage.add(bytes, *carrier);
    }
    rows.iter()
        .map(|(bytes, carrier)| match carrier {
            true => carriage.own(bytes.internet + bytes.vpn),
            false => bytes.any_route(),
        })
        .collect()
}

/// `own` minus its proportional part of `carried`.
fn leftover(own: u64, moved: u64, carried: u64) -> u64 {
    if carried >= moved {
        return 0;
    }
    let part = u128::from(own) * u128::from(carried) / u128::from(moved);
    own - part as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn traffic(down: u64, up: u64) -> Traffic {
        Traffic { down, up }
    }

    #[test]
    fn without_a_carrier_apps_keep_their_bytes() {
        let a = Scoped {
            internet: traffic(10, 1),
            lan: traffic(99, 99),
            ..Default::default()
        };
        assert_eq!(attribute(&[(a, false)]), [traffic(10, 1)]);
    }

    #[test]
    fn proxied_bytes_are_counted_once() {
        let browser = Scoped {
            proxied: traffic(1000, 100),
            ..Default::default()
        };
        let proxy = Scoped {
            internet: traffic(1050, 120),
            local: traffic(100, 1000),
            ..Default::default()
        };
        let direct = Scoped {
            internet: traffic(500, 50),
            ..Default::default()
        };
        let split = attribute(&[(browser, false), (proxy, true), (direct, false)]);
        assert_eq!(
            split,
            [traffic(1000, 100), traffic(50, 20), traffic(500, 50)]
        );
        let machine = proxy.internet + direct.internet;
        assert_eq!(split.into_iter().sum::<Traffic>(), machine);
    }

    #[test]
    fn a_vpn_in_front_of_a_proxy_counts_once() {
        let app = Scoped {
            vpn: traffic(1000, 100),
            ..Default::default()
        };
        let tunnel = Scoped {
            proxied: traffic(1010, 110),
            ..Default::default()
        };
        let proxy = Scoped {
            internet: traffic(1050, 120),
            ..Default::default()
        };
        let split = attribute(&[(app, false), (tunnel, true), (proxy, true)]);
        assert_eq!(split, [traffic(1000, 100), Traffic::ZERO, traffic(50, 20)]);
    }

    #[test]
    fn two_carriers_share_the_deduction() {
        let app = Scoped {
            vpn: traffic(900, 0),
            ..Default::default()
        };
        let one = Scoped {
            internet: traffic(600, 0),
            ..Default::default()
        };
        let two = Scoped {
            internet: traffic(300, 0),
            ..Default::default()
        };
        let split = attribute(&[(app, false), (one, true), (two, true)]);
        assert_eq!(split, [traffic(900, 0), traffic(0, 0), traffic(0, 0)]);
    }

    #[test]
    fn a_carrier_never_goes_negative() {
        let app = Scoped {
            proxied: traffic(100, 0),
            ..Default::default()
        };
        let proxy = Scoped {
            internet: traffic(40, 0),
            ..Default::default()
        };
        assert_eq!(attribute(&[(app, false), (proxy, true)])[1], Traffic::ZERO);
    }
}
