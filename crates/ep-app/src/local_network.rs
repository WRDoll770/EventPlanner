//! Wie sich Apps im lokalen Netz finden.

use std::{
    net::SocketAddr,
    time::{Duration, Instant},
};

use ep_core::Id;
use ep_discovery::{Announcer, Browser, SearchError};

/// So lange sammelt die Suche Meldungen. Danach steht fest, wer sich meldet, auch
/// wenn jemand eine Kennung kopiert.
const SEARCH_TIME: Duration = Duration::from_secs(3);
/// Mehr Adressen probiert ein Gerät nicht. Gefälschte Meldungen könnten es sonst
/// beliebig lange beschäftigen.
const MAX_ADDRESSES: usize = 16;

/// Das lokale Netz. Beide Funktionen dürfen den Thread anhalten.
pub trait LocalNetwork: Send + Sync {
    /// Meldet dieses Gerät, bis der gelieferte Wert verschwindet.
    fn announce(&self, device: Id, port: u16) -> Result<Box<dyn Send>, SearchError>;

    /// Unter welchen Adressen sich `device` meldet. Ungeprüft, denn jeder kann eine
    /// Meldung fälschen.
    fn find(&self, device: Id) -> Result<Vec<SocketAddr>, SearchError>;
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
}

#[cfg(test)]
mod tests {
    use super::*;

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
