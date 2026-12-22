//! Verschlüsselt Geheimnisse zusätzlich auf dem Weg zu Server 2.
//!
//! HTTPS endet am Proxy vor Server 2. Was hier verschlüsselt ist, kann auch der
//! nicht lesen. Das Format ist `age`, wie bei den Backups.

use age::pq::{Identity, Recipient};

/// Der geheime Teil auf Server 2. Er gilt nur für eine Verbindung und liegt nur
/// im Arbeitsspeicher. Eine Aufzeichnung lässt sich später nicht mehr öffnen.
///
/// Hat bewusst kein `Debug`.
pub struct Opener(Identity);

impl Opener {
    pub fn generate() -> Self {
        Self(Identity::generate())
    }

    /// Damit verschlüsselt Server 1.
    pub fn sealing_key(&self) -> String {
        self.0.to_public().to_string()
    }

    /// `None`, wenn es nicht für diese Verbindung verschlüsselt ist.
    pub fn open(&self, sealed: &[u8]) -> Option<Vec<u8>> {
        age::decrypt(&self.0, sealed).ok()
    }
}

/// `None`, wenn `sealing_key` kein Schlüssel ist.
pub fn seal(sealing_key: &str, secret: &[u8]) -> Option<Vec<u8>> {
    let recipient: Recipient = sealing_key.parse().ok()?;
    age::encrypt(&recipient, secret).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_same_connection_opens_it() {
        let opener = Opener::generate();
        let sealed = seal(&opener.sealing_key(), b"geheim").unwrap();
        assert!(!sealed.windows(6).any(|part| part == b"geheim"));
        assert_eq!(opener.open(&sealed).unwrap(), b"geheim");

        assert_eq!(Opener::generate().open(&sealed), None);
        let mut damaged = sealed.clone();
        *damaged.last_mut().unwrap() ^= 1;
        assert_eq!(opener.open(&damaged), None);
        assert_eq!(opener.open(b""), None);
        assert_eq!(seal("kein Schlüssel", b"geheim"), None);
    }
}
