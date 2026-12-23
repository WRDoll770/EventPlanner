//! Wie sich Apps im lokalen Netz finden.

use std::{
    collections::BTreeMap,
    net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket},
    sync::Arc,
    time::{Duration, Instant},
};

use ep_core::Id;
use ep_discovery::{Announcer, Browser, SearchError};
use ep_sync::client::{Direct, Way};

/// So lange sammelt die Suche Meldungen. Danach steht fest, wer sich meldet, auch
/// wenn jemand eine Kennung kopiert.
const SEARCH_TIME: Duration = Duration::from_secs(3);
/// Mehr Adressen probiert ein Gerät nicht. Gefälschte Meldungen könnten es sonst
/// beliebig lange beschäftigen.
const MAX_ADDRESSES: usize = 16;

/// Das lokale Netz. Alle Funktionen dürfen den Thread anhalten.
pub trait LocalNetwork: Send + Sync {
    /// Meldet dieses Gerät, bis der gelieferte Wert verschwindet.
    fn announce(&self, device: Id, port: u16) -> Result<Box<dyn Send>, SearchError>;

    /// Unter welchen Adressen sich `device` meldet. Ungeprüft, denn jeder kann eine
    /// Meldung fälschen.
    fn find(&self, device: Id) -> Result<Vec<SocketAddr>, SearchError>;

    /// Worüber andere im Netz diesen Rechner erreichen. Der vermutlich passende
    /// Anschluss steht vorn.
    fn own_networks(&self) -> Vec<OwnNetwork>;

    /// Wie dieser Rechner selbst zum Hauptserver kommt.
    fn way(&self) -> Arc<dyn Way> {
        Arc::new(Direct)
    }
}

/// Ein Netzwerkanschluss dieses Rechners.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnNetwork {
    /// So nennt ihn das System, etwa „WLAN“ oder `en0`.
    pub name: String,
    pub address: Ipv4Addr,
}

/// Das echte Netz.
#[derive(Clone, Copy, Debug)]
pub struct Mdns;

impl LocalNetwork for Mdns {
    fn announce(&self, device: Id, port: u16) -> Result<Box<dyn Send>, SearchError> {
        Ok(Box::new(Announcer::start(device, port)?))
    }

    fn find(&self, device: Id) -> Result<Vec<SocketAddr>, SearchError> {
        let browser = Browser::start()?;
        let end = Instant::now() + SEARCH_TIME;
        let mut addresses = Vec::new();
        while let Some(sighting) = browser.next(end.saturating_duration_since(Instant::now())) {
            if sighting.id != device {
                continue;
            }
            for address in sighting.addresses {
                if !addresses.contains(&address) && addresses.len() < MAX_ADDRESSES {
                    addresses.push(address);
                }
            }
        }
        Ok(addresses)
    }

    fn own_networks(&self) -> Vec<OwnNetwork> {
        let interfaces = if_addrs::get_if_addrs().unwrap_or_default().into_iter();
        let networks = interfaces
            .filter(if_addrs::Interface::is_oper_up)
            .filter_map(|interface| match interface.ip() {
                IpAddr::V4(address) => Some(OwnNetwork {
                    name: interface.name,
                    address,
                }),
                IpAddr::V6(_) => None,
            });
        reachable(networks, usual_address())
    }
}

/// Die eigene Adresse auf dem üblichen Weg nach draußen. Ohne Internet ist es der
/// Weg zum Router. Dabei geht nichts ins Netz, bei UDP merkt sich das System nur das
/// Ziel. Die Zieladresse ist für Beispiele reserviert.
fn usual_address() -> Option<Ipv4Addr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    match socket.local_addr().ok()?.ip() {
        IpAddr::V4(address) => Some(address),
        IpAddr::V6(_) => None,
    }
}

/// Ohne Adressen, die nur auf diesem Rechner gelten. Selbst vergebene (169.254)
/// zählen nur, wenn es keine andere gibt.
///
/// Vorn steht der Anschluss, über den auch das Internet läuft, denn meist sind die
/// anderen im selben WLAN. VPN und virtuelle Netze stehen hinten, auch wenn gerade
/// alles darüber läuft.
fn reachable(
    networks: impl Iterator<Item = OwnNetwork>,
    usual: Option<Ipv4Addr>,
) -> Vec<OwnNetwork> {
    let known: BTreeMap<_, _> = networks
        .filter(|one| !one.address.is_loopback())
        .map(|one| (one.address, one))
        .collect();
    let (fallback, normal): (Vec<_>, Vec<_>) = known
        .into_values()
        .partition(|one| one.address.is_link_local());
    let mut found = if normal.is_empty() { fallback } else { normal };
    found.sort_by_key(|one| {
        let is_usual = usual == Some(one.address);
        (is_virtual(&one.name), !is_usual, !one.address.is_private())
    });
    found
}

/// Nur eine Vermutung nach dem Namen. Sie bestimmt bloß die Reihenfolge.
fn is_virtual(name: &str) -> bool {
    let name = name.to_lowercase();
    let starts = [
        "br-", "bridge", "docker", "ppp", "tap", "tun", "utun", "veth", "virbr", "vmnet", "wg",
        "zt",
    ];
    let contains = [
        "hyper-v",
        "tailscale",
        "vethernet",
        "virtual",
        "vmware",
        "vpn",
        "wireguard",
        "wsl",
        "zerotier",
    ];
    starts.iter().any(|start| name.starts_with(start))
        || contains.iter().any(|part| name.contains(part))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_addresses_are_useful_to_others() {
        let own = |networks: &[(&str, &str)], usual: Option<&str>| {
            let networks = networks.iter().map(|(name, address)| OwnNetwork {
                name: (*name).to_owned(),
                address: address.parse().unwrap(),
            });
            let found = reachable(networks, usual.map(|usual| usual.parse().unwrap()));
            let found = found.into_iter().map(|own| own.address.to_string());
            found.collect::<Vec<_>>()
        };
        let normal = [
            ("en7", "192.168.1.7"),
            ("en5", "169.254.3.4"),
            ("lo0", "127.0.0.1"),
            ("en0", "10.0.0.2"),
            ("en0", "10.0.0.2"),
        ];
        assert_eq!(own(&normal, None), ["10.0.0.2", "192.168.1.7"]);
        assert_eq!(
            own(&normal, Some("192.168.1.7")),
            ["192.168.1.7", "10.0.0.2"]
        );
        let only_own = [("lo0", "127.0.0.1"), ("en5", "169.254.3.4")];
        assert_eq!(own(&only_own, None), ["169.254.3.4"]);
        assert!(own(&only_own[..1], None).is_empty());
        // Ein VPN steht hinten, auch wenn gerade alles darüber läuft.
        let with_vpn = [
            ("vEthernet (WSL)", "172.20.0.1"),
            ("Firmen-VPN", "10.8.0.3"),
            ("WLAN", "192.168.1.7"),
        ];
        assert_eq!(
            own(&with_vpn, Some("10.8.0.3")),
            ["192.168.1.7", "10.8.0.3", "172.20.0.1"]
        );
    }

    #[test]
    #[ignore = "braucht ein Netz mit Multicast"]
    fn finds_an_announced_device_and_nobody_else() {
        let id = Id::from_u128(7);
        let _announced = Mdns.announce(id, 4000).unwrap();
        let found = Mdns.find(id).unwrap();
        assert!(!found.is_empty());
        assert!(found.iter().all(|address| address.port() == 4000));
        assert_eq!(Mdns.find(Id::from_u128(8)).unwrap(), []);
    }
}
