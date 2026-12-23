//! Schlüssel für die Verschlüsselung zwischen zwei Apps im lokalen Netz.
//!
//! Beide Apps kennen den Link und sonst nichts voneinander. Deshalb berechnen sie aus
//! ihm je ein Schlüsselpaar für Absender und Empfänger. Zeigt die Gegenseite beim
//! Verbinden den richtigen Schlüssel, kennt auch sie den Link.

use std::fmt::Write;

use sha2::{Digest, Sha256};

use super::Link;
use crate::SecretKey;

/// Ein gültiger Name, den es im Internet nie geben kann (RFC 2606).
const DOMAIN: &str = "tempshare.invalid";

/// Alles zum Verschlüsseln für einen [`Link`].
pub struct ShareKeys {
    /// Diesen Namen nennt der Empfänger beim Verbinden im Klartext. Er sagt, um welchen
    /// Link es geht, ohne ihn zu verraten.
    pub name: String,
    pub sender: SecretKey,
    pub recipient: SecretKey,
}

impl ShareKeys {
    pub fn new(link: Link) -> Self {
        let mut name = String::new();
        for byte in &derive(link, "name")[..16] {
            write!(name, "{byte:02x}").expect("Schreiben in einen String gelingt immer");
        }
        Self {
            name: format!("{name}.{DOMAIN}"),
            sender: SecretKey::from_bytes(&derive(link, "sender")),
            recipient: SecretKey::from_bytes(&derive(link, "recipient")),
        }
    }
}

/// Der Link ist zufällig und 128 Bit lang. Eine einfache Prüfsumme genügt deshalb.
fn derive(link: Link, purpose: &str) -> [u8; 32] {
    Sha256::new()
        .chain_update("EventPlanner temp share encryption v1 ")
        .chain_update(link.0.0.as_u128().to_be_bytes())
        .chain_update(purpose)
        .finalize()
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::temp_share::ShareKey;

    #[test]
    fn keys_belong_to_one_link_and_one_side() {
        let link = ShareKey::from_bytes([7; 32]).link();
        let keys = ShareKeys::new(link);
        let same = ShareKeys::new(link);
        assert_eq!(keys.name, same.name);
        assert_eq!(keys.sender.public(), same.sender.public());
        assert_ne!(keys.sender.public(), keys.recipient.public());
        let other = ShareKeys::new(ShareKey::from_bytes([8; 32]).link());
        assert_ne!(keys.name, other.name);
        assert_ne!(keys.sender.public(), other.sender.public());
        assert_ne!(keys.recipient.public(), other.recipient.public());

        // Der Name geht unverschlüsselt durchs Netz.
        let secret = link.path().replace(crate::temp_share::PAGE_PATH, "");
        assert!(!keys.name.contains(&secret));
        // Diese Form darf sich nie ändern, sonst verstehen sich zwei Versionen nicht.
        assert_eq!(
            keys.name,
            "6faeed411e4bad698c7f252240b93a2a.tempshare.invalid"
        );
    }
}
