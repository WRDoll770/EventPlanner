//! Wie sich Apps im lokalen Netz finden.

use std::{
    collections::BTreeSet,
    net::{IpAddr, Ipv4Addr, SocketAddr},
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

    /// Unter welchen Adressen andere im Netz diesen Rechner erreichen.
    fn own_addresses(&self) -> Vec<Ipv4Addr>;

    /// Wie dieser Rechner selbst zum Hauptserver kommt.
    fn way(&self) -> Arc<dyn Way> {
        Arc::new(Direct)
    }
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

    fn own_addresses(&self) -> Vec<Ipv4Addr> {
        let interfaces = if_addrs::get_if_addrs().unwrap_or_default().into_iter();
        let addresses = interfaces
            .filter(if_addrs::Interface::is_oper_up)
            .filter_map(|interface| match interface.ip() {
                IpAddr::V4(address) => Some(address),
                IpAddr::V6(_) => None,
            });
        reachable(addresses)
    }
}

/// Ohne Adressen, die nur auf diesem Rechner gelten. Selbst vergebene (169.254)
/// zählen nur, wenn es keine andere gibt.
fn reachable(addresses: impl Iterator<Item = Ipv4Addr>) -> Vec<Ipv4Addr> {
    let known: BTreeSet<_> = addresses.filter(|one| !one.is_loopback()).collect();
    let (fallback, normal): (Vec<_>, Vec<_>) = known.into_iter().partition(Ipv4Addr::is_link_local);
    if normal.is_empty() { fallback } else { normal }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_addresses_are_useful_to_others() {
        let own = |texts: &[&str]| {
            let addresses = texts.iter().map(|text| text.parse().unwrap());
            let found = reachable(addresses).into_iter();
            found.map(|address| address.to_string()).collect::<Vec<_>>()
        };
        let normal = [
            "192.168.1.7",
            "169.254.3.4",
            "127.0.0.1",
            "10.0.0.2",
            "10.0.0.2",
        ];
        assert_eq!(own(&normal), ["10.0.0.2", "192.168.1.7"]);
        assert_eq!(own(&["127.0.0.1", "169.254.3.4"]), ["169.254.3.4"]);
        assert!(own(&["127.0.0.1"]).is_empty());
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
