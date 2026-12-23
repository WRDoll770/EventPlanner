use reqwest::Url;

/// Länger ist keine echte Adresse.
const MAX_LENGTH: usize = 2048;

/// Google für Chrome und die meisten Browser unter Android.
const HOSTS: &[&str] = &["fcm.googleapis.com"];
/// Mozilla für Firefox, Apple für Safari und Microsoft für Edge.
const DOMAINS: &[&str] = &[
    ".push.services.mozilla.com",
    ".push.apple.com",
    ".notify.windows.com",
];

/// An welche Push-Dienste der Server etwas schickt.
///
/// Die Adresse eines Geräts nennt der Browser. Ohne diese Liste könnte jemand den
/// Server Anfragen an Rechner im eigenen Netz schicken lassen.
#[derive(Clone, Debug, Default)]
pub struct PushServices {
    test_origin: Option<String>,
}

impl PushServices {
    /// Ein nachgebauter Dienst für Tests, nur auf dem eigenen Rechner. `None` bei
    /// jeder anderen Adresse.
    pub fn for_tests(address: &str) -> Option<Self> {
        let url = Url::parse(address).ok()?;
        (url.scheme() == "http" && url.host_str() == Some("127.0.0.1")).then(|| Self {
            test_origin: Some(url.origin().ascii_serialization()),
        })
    }

    /// Die Adresse, wenn sie zu einem dieser Dienste gehört.
    ///
    /// Geprüft wird genau das, was der Server später aufruft, nicht der Text davor.
    pub fn parse(&self, endpoint: &str) -> Option<Url> {
        if endpoint.len() > MAX_LENGTH {
            return None;
        }
        let url = Url::parse(endpoint).ok()?;
        if self.test_origin == Some(url.origin().ascii_serialization()) {
            return Some(url);
        }
        let host = url.host_str()?;
        let is_known = HOSTS.contains(&host) || DOMAINS.iter().any(|domain| host.ends_with(domain));
        let is_plain = url.scheme() == "https"
            && url.port().is_none()
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none();
        (is_known && is_plain).then_some(url)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_push_services_are_accepted() {
        let services = PushServices::default();
        for endpoint in [
            "https://fcm.googleapis.com/fcm/send/abc:def",
            "https://updates.push.services.mozilla.com/wpush/v2/abc",
            "https://web.push.apple.com/abc",
            "https://wns2-par02p.notify.windows.com/w/?token=abc",
        ] {
            assert!(services.parse(endpoint).is_some(), "{endpoint}");
        }
        for endpoint in [
            "",
            "abc",
            "http://fcm.googleapis.com/fcm/send/abc",
            "https://fcm.googleapis.com:8443/fcm/send/abc",
            "https://kim@fcm.googleapis.com/abc",
            "https://googleapis.com/abc",
            "https://storage.googleapis.com/abc",
            "https://evilfcm.googleapis.com/abc",
            "https://fcm.googleapis.com.example.com/abc",
            "https://notify.windows.com.example.com/abc",
            "https://example.com/?.push.apple.com",
            "https://example.com#.push.apple.com",
            "https://example.com/.push.apple.com",
            "https://example.com\\.push.apple.com",
            "https://fcm.googleapis.com@192.168.1.20/abc",
            "https://192.168.1.20/abc",
            "https://127.0.0.1/abc",
            "http://127.0.0.1:8080/abc",
            "https://[::1]/abc",
            "https://localhost/abc",
            "file:///etc/passwd",
        ] {
            assert!(services.parse(endpoint).is_none(), "{endpoint}");
        }
        let long = format!("https://web.push.apple.com/{}", "a".repeat(MAX_LENGTH));
        assert!(services.parse(&long).is_none());
    }

    #[test]
    fn a_service_for_tests_runs_on_this_computer() {
        let services = PushServices::for_tests("http://127.0.0.1:1234").unwrap();
        assert!(services.parse("http://127.0.0.1:1234/abc").is_some());
        assert!(services.parse("http://127.0.0.1:1235/abc").is_none());
        assert!(PushServices::for_tests("http://192.168.1.20:1234").is_none());
        assert!(PushServices::for_tests("https://127.0.0.1").is_none());
    }
}
