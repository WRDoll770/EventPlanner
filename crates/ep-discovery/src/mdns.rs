//! Einzige Stelle, die `mdns-sd` kennt. Das Paket nennt sich selbst Beta und
//! soll sich austauschen lassen, darum kommt keiner seiner Typen nach außen.

use std::{
    error::Error,
    fmt,
    net::{Ipv4Addr, SocketAddr},
    time::{Duration, Instant},
};

use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use ep_core::Id;
use mdns_sd::{IfKind, Receiver, ResolvedService, ServiceDaemon, ServiceEvent, ServiceInfo};

const SERVICE_TYPE: &str = "_eventplanner._tcp.local.";
const PROTOCOL_VERSION: &str = "1";
const VERSION_KEY: &str = "v";
const ID_KEY: &str = "id";
/// Mehr Adressen hat kein übliches Gerät. Eine gefälschte Meldung könnte sonst
/// beliebig viele Verbindungsversuche auslösen.
const MAX_ADDRESSES: usize = 8;
const ADDRESS_CHECK_SECONDS: u32 = 2;
const DAEMON_TIMEOUT: Duration = Duration::from_secs(2);

/// Eine Meldung aus dem Netz. Sie ist ungeprüft und kann gefälscht sein.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sighting {
    pub id: Id,
    pub addresses: Vec<SocketAddr>,
}

/// Meldet dieses Gerät im lokalen Netz, bis der Wert verworfen wird.
pub struct Announcer {
    daemon: ServiceDaemon,
    fullname: String,
}

impl Announcer {
    /// Ändern sich die Adressen des Geräts, wird die Meldung selbst erneuert.
    pub fn start(id: Id, port: u16) -> Result<Self, SearchError> {
        let service = service_info(id, port, random_label()?)?;
        let fullname = service.get_fullname().to_owned();
        let daemon = start_daemon()?;
        daemon.register(service)?;
        Ok(Self { daemon, fullname })
    }
}

impl Drop for Announcer {
    fn drop(&mut self) {
        // Abmelden, damit andere nicht bis zum Ablauf der Meldung warten.
        if let Ok(done) = self.daemon.unregister(&self.fullname) {
            let _ = done.recv_timeout(DAEMON_TIMEOUT);
        }
        let _ = self.daemon.shutdown();
    }
}

/// Sucht andere Geräte im lokalen Netz.
pub struct Browser {
    daemon: ServiceDaemon,
    events: Receiver<ServiceEvent>,
}

impl Browser {
    pub fn start() -> Result<Self, SearchError> {
        let daemon = start_daemon()?;
        let events = daemon.browse(SERVICE_TYPE)?;
        Ok(Self { daemon, events })
    }

    /// Fragt neu und liefert auch schon bekannte Meldungen noch einmal.
    pub fn restart(&mut self) -> Result<(), SearchError> {
        self.events = self.daemon.browse(SERVICE_TYPE)?;
        Ok(())
    }

    /// Wartet höchstens `timeout` auf die nächste brauchbare Meldung.
    pub fn next(&self, timeout: Duration) -> Option<Sighting> {
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match self.events.recv_timeout(remaining).ok()? {
                ServiceEvent::ServiceResolved(service) => {
                    if let Some(sighting) = read_sighting(&service) {
                        return Some(sighting);
                    }
                }
                _ => continue,
            }
        }
    }

    /// Erklärt, warum die Suche auf diesem Gerät gar nicht laufen kann.
    ///
    /// `None` heißt nicht, dass das Netz die Suche durchlässt. Eine Sperre im
    /// WLAN oder in der Firewall sieht von hier aus wie ein leeres Netz.
    pub fn local_problem(&self) -> Option<String> {
        let status = self.daemon.status().ok()?;
        let mdns_sd::DaemonStatus::Running(state) = status.recv_timeout(DAEMON_TIMEOUT).ok()?
        else {
            return Some("Die Suche wurde beendet.".into());
        };
        if let Some(error) = state.ipv4_socket().bind_error() {
            return Some(format!("Der Port für die Suche ist gesperrt ({error})."));
        }
        let joined = state
            .enabled_intfs()
            .iter()
            .any(|interface| interface.ipv4().is_some_and(|ipv4| ipv4.is_joined()));
        (!joined).then(|| "Dieses Gerät ist mit keinem Netz verbunden.".into())
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        let _ = self.daemon.shutdown();
    }
}

fn start_daemon() -> Result<ServiceDaemon, SearchError> {
    let daemon = ServiceDaemon::new()?;
    // Der Versuch nutzt nur IPv4, siehe Bericht.
    daemon.disable_interface(IfKind::IPv6)?;
    daemon.set_ip_check_interval(ADDRESS_CHECK_SECONDS)?;
    Ok(daemon)
}

/// Baut die Meldung. Sie enthält nur Kennung, Version, Port und Adressen.
///
/// `label` ist bei jedem Start zufällig. Der Rechnername bleibt draußen, weil
/// er oft einen Personennamen enthält. Die Kennung ist nicht der Name der
/// Meldung, damit eine kopierte Kennung als eigene Meldung erscheint und sich
/// nicht mit der echten vermischt.
fn service_info(id: Id, port: u16, label: String) -> Result<ServiceInfo, SearchError> {
    let id = id.to_string();
    let properties = [(VERSION_KEY, PROTOCOL_VERSION), (ID_KEY, id.as_str())];
    let host = format!("{label}.local.");
    let service = ServiceInfo::new(SERVICE_TYPE, &label, &host, "", port, &properties[..])?;
    Ok(service.enable_addr_auto())
}

fn random_label() -> Result<String, SearchError> {
    let mut bytes = [0; 8];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| SearchError("kein Zufall verfügbar".into()))?;
    Ok(format!("ep-{:016x}", u64::from_be_bytes(bytes)))
}

fn read_sighting(service: &ResolvedService) -> Option<Sighting> {
    if service.get_property_val_str(VERSION_KEY) != Some(PROTOCOL_VERSION) {
        return None;
    }
    let id = service.get_property_val_str(ID_KEY)?.parse().ok()?;
    let port = service.get_port();
    let mut addresses: Vec<Ipv4Addr> = service.get_addresses_v4().into_iter().collect();
    // Feste Reihenfolge. Selbst vergebene Adressen (169.254.x.x) zuletzt.
    addresses.sort_by_key(|address| (address.is_link_local(), *address));
    addresses.truncate(MAX_ADDRESSES);
    if port == 0 || addresses.is_empty() {
        return None;
    }
    Some(Sighting {
        id,
        addresses: addresses
            .into_iter()
            .map(|address| (address, port).into())
            .collect(),
    })
}

/// Die Suche im Netz ließ sich nicht starten.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchError(String);

impl From<mdns_sd::Error> for SearchError {
    fn from(error: mdns_sd::Error) -> Self {
        Self(error.to_string())
    }
}

impl fmt::Display for SearchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Suche im Netz nicht möglich: {}", self.0)
    }
}

impl Error for SearchError {}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: Id = Id::from_u128(0xabc);

    fn received(addresses: &str, port: u16, properties: &[(&str, &str)]) -> ResolvedService {
        ServiceInfo::new(
            SERVICE_TYPE,
            "ep-test",
            "ep-test.local.",
            addresses,
            port,
            properties,
        )
        .unwrap()
        .as_resolved_service()
    }

    fn valid_properties(id: &str) -> [(&str, &str); 2] {
        [("v", "1"), ("id", id)]
    }

    #[test]
    fn announcement_contains_only_technical_data() {
        let label = random_label().unwrap();
        let service = service_info(ID, 4000, label.clone()).unwrap();

        assert_eq!(
            service.get_fullname(),
            format!("{label}._eventplanner._tcp.local.")
        );
        assert_eq!(service.get_hostname(), format!("{label}.local."));
        let mut properties = service
            .as_resolved_service()
            .txt_properties
            .into_property_map_str()
            .into_iter()
            .collect::<Vec<_>>();
        properties.sort();
        assert_eq!(
            properties,
            [
                ("id".to_owned(), ID.to_string()),
                ("v".to_owned(), "1".to_owned())
            ]
        );
    }

    #[test]
    fn label_is_random_and_has_no_name_in_it() {
        let label = random_label().unwrap();
        let digits = label.strip_prefix("ep-").unwrap();
        assert_eq!(digits.len(), 16);
        assert!(digits.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_ne!(label, random_label().unwrap());
    }

    #[test]
    fn reads_addresses_in_a_fixed_order() {
        let id = ID.to_string();
        let service = received(
            "169.254.3.4,192.0.2.9,192.0.2.1",
            4000,
            &valid_properties(&id),
        );
        assert_eq!(
            read_sighting(&service),
            Some(Sighting {
                id: ID,
                addresses: vec![
                    "192.0.2.1:4000".parse().unwrap(),
                    "192.0.2.9:4000".parse().unwrap(),
                    "169.254.3.4:4000".parse().unwrap(),
                ],
            })
        );
    }

    #[test]
    fn limits_the_number_of_addresses() {
        let id = ID.to_string();
        let many = (1..=50)
            .map(|last| format!("192.0.2.{last}"))
            .collect::<Vec<_>>()
            .join(",");
        let sighting = read_sighting(&received(&many, 4000, &valid_properties(&id))).unwrap();
        assert_eq!(sighting.addresses.len(), MAX_ADDRESSES);
    }

    #[test]
    fn ignores_unusable_announcements() {
        let id = ID.to_string();
        let upper_case = id.to_uppercase();
        let address = "192.0.2.1";
        for (case, service) in [
            ("ohne Angaben", received(address, 4000, &[])),
            ("ohne Kennung", received(address, 4000, &[("v", "1")])),
            ("ohne Version", received(address, 4000, &[("id", &id)])),
            (
                "andere Version",
                received(address, 4000, &[("v", "2"), ("id", &id)]),
            ),
            (
                "ungültige Kennung",
                received(address, 4000, &valid_properties(&upper_case)),
            ),
            ("ohne Port", received(address, 0, &valid_properties(&id))),
            ("ohne Adresse", received("", 4000, &valid_properties(&id))),
            (
                "nur IPv6",
                received("2001:db8::1", 4000, &valid_properties(&id)),
            ),
        ] {
            assert_eq!(read_sighting(&service), None, "{case}");
        }
    }
}
