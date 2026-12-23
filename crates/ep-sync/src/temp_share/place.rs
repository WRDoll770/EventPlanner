//! Von wo aus ein Link erreichbar ist.

use std::net::IpAddr;

/// Wo die Adresse gilt, über die die Seite geöffnet ist.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    ThisDevice,
    LocalNetwork,
    Internet,
}

impl Place {
    /// Für die Adresse des Servers, zum Beispiel `https://planer.example.com`.
    /// Dazu, ob unterwegs jemand mitlesen kann.
    pub fn of_server(address: &str) -> (Self, bool) {
        let (protocol, rest) = address.split_once("//").unwrap_or(("", address));
        let place = Self::of(without_port(rest));
        (place, place.is_readable_by_others(protocol))
    }

    /// `host` ist der Servername aus der Adresse, IPv6 in eckigen Klammern.
    fn of(host: &str) -> Self {
        let host = host.trim_end_matches('.').to_lowercase();
        let address = host.trim_start_matches('[').trim_end_matches(']');
        if let Ok(address) = address.parse::<IpAddr>() {
            return Self::of_address(address.to_canonical());
        }
        let is_below = |zone: &str| {
            host.strip_suffix(zone)
                .is_some_and(|rest| rest.ends_with('.'))
        };
        if host == "localhost" || is_below("localhost") {
            Self::ThisDevice
        } else if !host.contains('.')
            || ["local", "lan", "internal", "home.arpa"]
                .into_iter()
                .any(is_below)
        {
            Self::LocalNetwork
        } else {
            Self::Internet
        }
    }

    fn of_address(address: IpAddr) -> Self {
        let is_local = match address {
            IpAddr::V4(address) => address.is_private() || address.is_link_local(),
            IpAddr::V6(address) => address.is_unique_local() || address.is_unicast_link_local(),
        };
        if address.is_loopback() {
            Self::ThisDevice
        } else if is_local {
            Self::LocalNetwork
        } else {
            Self::Internet
        }
    }

    /// Kann unterwegs jemand mitlesen?
    fn is_readable_by_others(self, protocol: &str) -> bool {
        self != Self::ThisDevice && protocol != "https:"
    }
}

/// Bei IPv6 stehen auch in der Adresse selbst Doppelpunkte, dann aber in Klammern.
fn without_port(host: &str) -> &str {
    match host.rsplit_once(':') {
        Some((name, port)) if !port.ends_with(']') => name,
        _ => host,
    }
}

/// Die Adressen des Servers für beide Codes. `None`, wo gerade keiner geht.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ways {
    pub local: Option<String>,
    pub internet: Option<String>,
}

impl Ways {
    /// `server` ist die Adresse, über die dieses Gerät den Server erreicht.
    /// `entered` hat ein Admin für das lokale Netz eingetragen und geht deshalb
    /// dort immer vor.
    pub fn new(server: &str, entered: Option<String>) -> Self {
        let (place, _) = Place::of_server(server);
        // Auch hinter einem Namen wie im Internet kann die lokale Adresse stecken.
        let is_internet = place == Place::Internet && entered.as_deref() != Some(server);
        let server = server.to_owned();
        if is_internet {
            Self {
                local: entered,
                internet: Some(server),
            }
        } else {
            Self {
                local: Some(entered.unwrap_or(server)),
                internet: None,
            }
        }
    }

    /// Muss dieses Gerät die Dateien im lokalen Netz selbst anbieten?
    ///
    /// Das gilt auch für einen Server, dessen Adresse nur auf diesem Gerät stimmt.
    /// Andere im Netz erreichen ihn darüber nicht.
    pub fn need_direct(&self) -> bool {
        let local = self.local.as_deref();
        local.is_none_or(|local| Place::of_server(local).0 == Place::ThisDevice)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_address_of_the_server_decides() {
        for (address, place, is_readable) in [
            ("https://planer.example.com", Place::Internet, false),
            ("https://planer.example.com:8443", Place::Internet, false),
            ("http://192.168.0.5:8080", Place::LocalNetwork, true),
            ("https://192.168.0.5", Place::LocalNetwork, false),
            ("http://127.0.0.1:8080", Place::ThisDevice, false),
            ("http://[::1]:8080", Place::ThisDevice, false),
            ("http://[::1]", Place::ThisDevice, false),
            ("https://[fd00::1]", Place::LocalNetwork, false),
        ] {
            assert_eq!(Place::of_server(address), (place, is_readable), "{address}");
        }
    }

    #[test]
    fn addresses_are_told_apart() {
        for (host, expected) in [
            ("localhost", Place::ThisDevice),
            ("app.localhost", Place::ThisDevice),
            ("127.0.0.1", Place::ThisDevice),
            ("[::1]", Place::ThisDevice),
            ("192.168.1.20", Place::LocalNetwork),
            ("10.0.0.5", Place::LocalNetwork),
            ("172.31.0.1", Place::LocalNetwork),
            ("169.254.7.7", Place::LocalNetwork),
            ("[fd00::1]", Place::LocalNetwork),
            ("[fe80::1]", Place::LocalNetwork),
            ("[::ffff:192.168.1.20]", Place::LocalNetwork),
            ("planer", Place::LocalNetwork),
            ("Planer.local.", Place::LocalNetwork),
            ("planer.home.arpa", Place::LocalNetwork),
            ("planer.example.com", Place::Internet),
            ("notlocal.example", Place::Internet),
            ("mylocalhost.example", Place::Internet),
            ("172.32.0.1", Place::Internet),
            ("203.0.113.9", Place::Internet),
            ("[2001:db8::1]", Place::Internet),
        ] {
            assert_eq!(Place::of(host), expected, "{host}");
        }
    }

    #[test]
    fn entered_address_only_changes_the_local_code() {
        let ways = |server, entered: Option<&str>| {
            let ways = Ways::new(server, entered.map(str::to_owned));
            (ways.local, ways.internet)
        };
        let some = |text: &str| Some(text.to_owned());
        let (plan, lan) = ("https://plan.example.com", "https://lan.example.com");
        assert_eq!(ways(plan, None), (None, some(plan)));
        assert_eq!(ways(plan, Some(lan)), (some(lan), some(plan)));
        // Die Seite selbst ist über die lokale Adresse geöffnet.
        assert_eq!(ways(lan, Some(lan)), (some(lan), None));
        for own in ["http://192.168.0.5:8080", "http://localhost:8080"] {
            assert_eq!(ways(own, None), (some(own), None));
            assert_eq!(ways(own, Some(lan)), (some(lan), None));
        }
    }

    #[test]
    fn the_device_steps_in_only_without_a_server_in_the_network() {
        let lan = Some("https://lan.example.com");
        for (server, entered, expected) in [
            ("https://plan.example.com", None, true),
            ("https://plan.example.com", lan, false),
            ("http://192.168.0.5:8080", None, false),
            ("http://localhost:8080", None, true),
            ("http://localhost:8080", lan, false),
        ] {
            let ways = Ways::new(server, entered.map(str::to_owned));
            assert_eq!(ways.need_direct(), expected, "{server} {entered:?}");
        }
    }

    #[test]
    fn only_https_keeps_others_out() {
        assert!(Place::LocalNetwork.is_readable_by_others("http:"));
        assert!(Place::Internet.is_readable_by_others("http:"));
        assert!(!Place::LocalNetwork.is_readable_by_others("https:"));
        // Diese Übertragung verlässt das Gerät nicht.
        assert!(!Place::ThisDevice.is_readable_by_others("http:"));
    }
}
