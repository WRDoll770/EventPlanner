use argon2::{
    Argon2,
    password_hash::{Error, PasswordHasher, PasswordVerifier, phc::PasswordHash},
};
use serde::Deserialize;

const MIN_CHARS: usize = 12;
/// Kürzer als bei Konten, weil zusätzlich der Link geheim ist.
const MIN_LINK_CHARS: usize = 8;
const MAX_CHARS: usize = 256;

/// Ein Passwort im Klartext.
///
/// Hat bewusst weder `Debug` noch `Display`, damit es in keinem Protokoll landet.
#[derive(PartialEq, Eq, Deserialize)]
#[serde(transparent)]
pub struct Password(String);

impl From<String> for Password {
    fn from(text: String) -> Self {
        Self(text)
    }
}

impl Password {
    /// Gilt nur für neue Passwörter. Beim Anmelden zählt allein der Vergleich.
    pub fn has_valid_length(&self) -> bool {
        (MIN_CHARS..=MAX_CHARS).contains(&self.0.chars().count())
    }

    /// Dasselbe für das Passwort eines Links zu Dateien.
    pub fn has_valid_link_length(&self) -> bool {
        (MIN_LINK_CHARS..=MAX_CHARS).contains(&self.0.chars().count())
    }

    /// Rechnet absichtlich lange und gehört deshalb nicht in eine async-Funktion.
    pub fn hash(&self) -> Result<String, Error> {
        // Argon2id mit 19 MiB und zwei Durchläufen, wie von OWASP empfohlen.
        let hash: PasswordHash = Argon2::default().hash_password(self.0.as_bytes())?;
        Ok(hash.to_string())
    }

    /// Rechnet absichtlich lange, siehe [`Self::hash`].
    pub fn matches(&self, hash: &str) -> Result<bool, Error> {
        let hash = PasswordHash::new(hash)?;
        match Argon2::default().verify_password(self.0.as_bytes(), &hash) {
            Ok(()) => Ok(true),
            Err(Error::PasswordInvalid) => Ok(false),
            Err(error) => Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn password(text: &str) -> Password {
        Password(text.to_owned())
    }

    #[test]
    fn only_the_same_password_matches() {
        let hash = password("Lampenfieber 7").hash().unwrap();
        assert!(
            hash.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"),
            "{hash}"
        );
        assert!(!hash.contains("Lampenfieber"));
        assert!(password("Lampenfieber 7").matches(&hash).unwrap());
        assert!(!password("lampenfieber 7").matches(&hash).unwrap());
        assert!(!password("").matches(&hash).unwrap());
        // Gleiche Passwörter sind in der Datenbank nicht als gleich erkennbar.
        assert_ne!(password("Lampenfieber 7").hash().unwrap(), hash);
    }

    #[test]
    fn damaged_hash_is_an_error_and_not_a_wrong_password() {
        assert!(password("Lampenfieber 7").matches("kaputt").is_err());
    }

    #[test]
    fn length_is_counted_in_characters() {
        for (count, valid) in [(11, false), (12, true), (256, true), (257, false)] {
            assert_eq!(password(&"ä".repeat(count)).has_valid_length(), valid);
        }
    }
}
