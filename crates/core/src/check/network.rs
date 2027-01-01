//! Network: ip, ethtool and iw.

use super::report::{margin, moving, Report, EXACT, MIB};
use super::tools::{self, fields, number};
use crate::Snapshot;

pub(super) fn compare(r: &mut Report, snap: &Snapshot) {
    let Some(n) = &snap.network else { return };
    const S: &str = "Network";
    for (index, iface) in n.interfaces.iter().enumerate() {
        // The report is made to be posted: no name a person gave.
        let name = crate::dump::interface_name(&iface.name, index);
        if name != iface.name {
            r.private.push((iface.name.clone(), name.clone()));
        }
        let ip = r.tool("ip", &["-s", "link", "show", "dev", &iface.name]);
        let (mac, rx, tx) = match &ip {
            Ok(t) => tools::parse_ip_link(t),
            Err(_) => (None, None, None),
        };
        let has = |v: Option<u64>| {
            ip.as_ref()
                .map(|_| v.map(|v| v as f64))
                .map_err(Clone::clone)
        };
        if let Some(shown) = &iface.mac {
            r.word(
                S,
                format!("{name} hardware address"),
                Some(shown),
                ip.as_ref().map(|_| mac.clone()).map_err(Clone::clone),
                "ip link",
            );
            r.hide_values(maker_only);
        }
        // Read a moment later: a little more traffic.
        let slack = |rate: Option<u64>| moving(MIB.max(rate.unwrap_or(0) as f64 * 5.0), 0.0);
        r.number(
            S,
            format!("{name} received"),
            "B",
            Some(iface.rx_total as f64),
            has(rx),
            "ip -s link",
            slack(iface.rx_bps),
        );
        r.number(
            S,
            format!("{name} sent"),
            "B",
            Some(iface.tx_total as f64),
            has(tx),
            "ip -s link",
            slack(iface.tx_bps),
        );
        if let Some(mbps) = iface.link_mbps {
            let ethtool = r
                .tool("ethtool", &[&iface.name])
                .map(|t| fields(&t).get("Speed").and_then(|v| number(v)));
            r.number(
                S,
                format!("{name} link speed"),
                "Mb/s",
                Some(f64::from(mbps)),
                ethtool,
                "ethtool",
                EXACT,
            );
        }
        if let Some(wifi) = &iface.wifi {
            let iw = r
                .tool("iw", &["dev", &iface.name, "link"])
                .map(|t| fields(&t));
            let get = |k: &str| iw.as_ref().map(|f| f.get(k).cloned()).map_err(Clone::clone);
            r.text(
                S,
                format!("{name} network"),
                wifi.ssid.as_deref(),
                get("SSID"),
                "iw link",
            );
            r.hide_values(|_| String::from("(left out)"));
            // TuxVitals shows the signal averaged over the last frames, as
            // `iw station dump` does under "signal avg"; `iw link`'s is the
            // last frame's alone.
            let avg = r
                .tool("iw", &["dev", &iface.name, "station", "dump"])
                .map(|t| {
                    let f = fields(&t);
                    f.get("signal avg")
                        .or_else(|| f.get("signal"))
                        .and_then(|v| number(v))
                });
            r.number(
                S,
                format!("{name} signal (average)"),
                "dBm",
                wifi.signal_dbm.map(f64::from),
                avg,
                "iw station dump",
                moving(4.0, 0.0),
            );
            r.number(
                S,
                format!("{name} frequency"),
                "MHz",
                wifi.freq_mhz.map(f64::from),
                get("freq").map(|v| v.and_then(|v| number(&v))),
                "iw link",
                margin(1.0, 0.0),
            );
            r.number(
                S,
                format!("{name} send rate"),
                "Mb/s",
                wifi.tx_mbps.map(f64::from),
                get("tx bitrate").map(|v| v.and_then(|v| number(&v))),
                "iw link",
                moving(1.0, 0.3),
            );
        }
    }
}

/// `a4:5e:60:12:34:56` → `a4:5e:60:…`: who made the card, not which it is.
fn maker_only(mac: &str) -> String {
    let maker: Vec<&str> = mac.split(':').take(3).collect();
    format!("{}:…", maker.join(":"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::network::{Addresses, InterfaceKind, NetInterface, NetworkSample, WifiLink};

    #[test]
    fn no_address_and_no_name_is_printed() {
        let mut snap = Snapshot::new();
        snap.network = Some(NetworkSample {
            interfaces: vec![NetInterface {
                name: "wg-acme".into(),
                kind: InterfaceKind::Vpn,
                mac: Some("a4:5e:60:12:34:56".into()),
                wifi: Some(WifiLink {
                    ssid: Some("Zara at home".into()),
                    ..WifiLink::default()
                }),
                connected: true,
                link_mbps: None,
                signal: None,
                rx_bps: None,
                tx_bps: None,
                rx_total: 1,
                tx_total: 1,
                addresses: Addresses::default(),
            }],
        });
        let mut r = Report::default();
        compare(&mut r, &snap);
        let text = super::super::render(&r.checks);
        for private in ["12:34:56", "Zara", "acme"] {
            assert!(!text.contains(private), "{private} in {text}");
        }
        assert!(text.contains("a4:5e:60:…"));
    }
}
