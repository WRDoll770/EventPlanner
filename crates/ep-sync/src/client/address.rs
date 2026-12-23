use std::{error::Error, fmt, net::IpAddr};

use tokio_tungstenite::tungstenite::http::Uri;

/// Geprüfte Adresse des Abgleichs auf einem Server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Address(Uri);

impl Address {
    /// Macht aus `https://planer.example.com` die Adresse des Abgleichs.
    pub fn parse(text: &str) -> Result<Self, BadAddress> {
        Self::with_path(text, "/api/sync")
    }

    /// Wie [`Address::parse`], aber für einen anderen WebSocket des Servers.
    pub fn with_path(text: &str, path: &'static str) -> Result<Self, BadAddress> {
        let uri: Uri = text.trim().parse().map_err(|_| BadAddress)?;
        let authority = uri.authority().ok_or(BadAddress)?;
        // Name und Passwort in der Adresse landeten leicht in Protokollen.
        let is_plain =
            !authority.as_str().contains('@') && uri.path() == "/" && uri.query().is_none();
        let scheme = match uri.scheme_str() {
            Some("https") => "wss",
            Some("http") if is_own_computer(authority.host()) => "ws",
            _ => return Err(BadAddress),
        };
        if !is_plain {
            return Err(BadAddress);
        }
        Uri::builder()
            .scheme(scheme)
            .authority(authority.as_str())
            .path_and_query(path)
            .build()
            .map(Self)
            .map_err(|_| BadAddress)
    }

    pub fn uri(&self) -> &Uri {
        &self.0
    }

    pub fn is_encrypted(&self) -> bool {
        self.0.scheme_str() == Some("wss")
    }

    /// Die Adresse des Servers ohne Pfad, wie [`normalize_address`] sie liefert.
    pub fn server(&self) -> String {
        let scheme = if self.is_encrypted() { "https" } else { "http" };
        let authority = self
            .0
            .authority()
            .map_or("", |authority| authority.as_str());
        format!("{scheme}://{authority}")
    }

    /// Zum Beispiel `planer.example.com:443`.
    pub fn host_and_port(&self) -> String {
        let usual = if self.is_encrypted() { 443 } else { 80 };
        let port = self.0.port_u16().unwrap_or(usual);
        format!("{}:{port}", self.0.host().unwrap_or_default())
    }
}

/// Prüft die Adresse eines Servers und bringt sie auf eine einheitliche Form
/// ohne Schrägstrich am Ende.
///
/// Es gelten dieselben Regeln wie für [`super::Settings::addresses`].
pub fn normalize_address(text: &str) -> Result<String, BadAddress> {
    Ok(Address::parse(text)?.server())
}

fn is_own_computer(host: &str) -> bool {
    let ip = host.trim_start_matches('[').trim_end_matches(']');
    host.eq_ignore_ascii_case("localhost") || ip.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// Die Adresse des Servers ist nicht nutzbar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BadAddress;

impl fmt::Display for BadAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(
            "Die Adresse des Servers muss mit https:// beginnen, \
             zum Beispiel https://planer.example.com",
        )
    }
}

impl Error for BadAddress {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_get_one_form() {
        for text in [
            "https://planer.example.com",
            " https://planer.example.com/ ",
        ] {
            let address = normalize_address(text).unwrap();
            assert_eq!(address, "https://planer.example.com");
        }
        let local = normalize_address("http://127.0.0.1:8080/").unwrap();
        assert_eq!(local, "http://127.0.0.1:8080");
        assert_eq!(normalize_address("http://192.0.2.1"), Err(BadAddress));
    }

    #[test]
    fn port_is_added_when_it_is_missing() {
        for (text, expected) in [
            ("https://planer.example.com", "planer.example.com:443"),
            ("https://planer.example.com:8443", "planer.example.com:8443"),
            ("http://localhost", "localhost:80"),
            ("http://[::1]:8080", "[::1]:8080"),
        ] {
            assert_eq!(Address::parse(text).unwrap().host_and_port(), expected);
        }
    }

    #[test]
    fn only_encrypted_or_local_addresses_are_used() {
        for (text, expected) in [
            (
                "https://planer.example.com",
                "wss://planer.example.com/api/sync",
            ),
            (
                " https://planer.example.com:8443/ ",
                "wss://planer.example.com:8443/api/sync",
            ),
            ("http://127.0.0.1:8080", "ws://127.0.0.1:8080/api/sync"),
            ("http://localhost:8080", "ws://localhost:8080/api/sync"),
            ("http://[::1]:8080", "ws://[::1]:8080/api/sync"),
        ] {
            assert_eq!(Address::parse(text).unwrap().uri().to_string(), expected);
        }
        for text in [
            "",
            "planer.example.com",
            "http://planer.example.com",
            "http://localhost.example.com",
            "http://192.0.2.1",
            "ftp://localhost",
            "https://kim:geheim@planer.example.com",
            "https://planer.example.com/anders",
            "https://planer.example.com/?a=b",
        ] {
            assert_eq!(Address::parse(text), Err(BadAddress), "{text}");
        }
    }
}
