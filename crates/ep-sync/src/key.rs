use std::{error::Error, fmt};

use ed25519_dalek::{Signer, SigningKey, VerifyingKey};
use ep_core::{Id, Signature};
use sha2::{Digest, Sha256};

/// Was in jedem Ed25519-Schlüssel im Format SubjectPublicKeyInfo vorn steht.
const SPKI_PREFIX: [u8; 12] = [
    0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
];

/// Was in jedem geheimen Ed25519-Schlüssel im Format PKCS #8 vorn steht (RFC 8410).
const PKCS8_PREFIX: [u8; 16] = [
    0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20,
];

/// Geheimer Schlüssel eines Geräts oder Servers (Ed25519).
///
/// Wird beim Aufräumen aus dem Speicher gelöscht.
#[derive(Clone)]
pub struct SecretKey(SigningKey);

impl SecretKey {
    /// `secret` muss aus sicherem Zufall stammen.
    pub fn from_bytes(secret: &[u8; 32]) -> Self {
        Self(SigningKey::from_bytes(secret))
    }

    pub fn public(&self) -> PublicKey {
        PublicKey(self.0.verifying_key())
    }

    /// Derselbe Schlüssel im Format PKCS #8, für TLS. Das Ergebnis ist geheim.
    pub fn to_pkcs8(&self) -> Vec<u8> {
        [&PKCS8_PREFIX[..], self.0.as_bytes()].concat()
    }

    /// `message` muss mit seinem Zweck beginnen. Sonst ließe sich eine
    /// Unterschrift an anderer Stelle wiederverwenden.
    pub(crate) fn sign(&self, message: &[u8]) -> Signature {
        Signature::from_bytes(self.0.sign(message).to_bytes())
    }
}

/// Zeigt nur die Kennung, damit der Schlüssel nie in einem Protokoll landet.
impl fmt::Debug for SecretKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SecretKey")
            .field("id", &self.public().id())
            .finish_non_exhaustive()
    }
}

/// Öffentlicher Schlüssel eines Geräts oder Servers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PublicKey(VerifyingKey);

impl PublicKey {
    /// Lehnt schwache Schlüssel ab, mit denen eine Unterschrift zu mehreren
    /// Nachrichten passen kann.
    pub fn from_bytes(bytes: &[u8; 32]) -> Option<Self> {
        VerifyingKey::from_bytes(bytes)
            .ok()
            .filter(|key| !key.is_weak())
            .map(Self)
    }

    /// Liest den Schlüssel im Format SubjectPublicKeyInfo, wie ihn TLS überträgt.
    pub fn from_spki(spki: &[u8]) -> Option<Self> {
        Self::from_bytes(spki.strip_prefix(&SPKI_PREFIX)?.try_into().ok()?)
    }

    pub fn to_bytes(self) -> [u8; 32] {
        self.0.to_bytes()
    }

    /// Die feste Kennung zu diesem Schlüssel, berechnet wie in `ep-discovery`.
    pub fn id(self) -> Id {
        let mut hasher = Sha256::new();
        hasher.update(SPKI_PREFIX);
        hasher.update(self.0.as_bytes());
        let hash: [u8; 32] = hasher.finalize().into();
        let mut start = [0; 16];
        start.copy_from_slice(&hash[..16]);
        Id::from_u128(u128::from_be_bytes(start))
    }

    pub(crate) fn verify(self, message: &[u8], signature: &Signature) -> Result<(), BadSignature> {
        let signature =
            ed25519_dalek::Signature::from_slice(signature.as_bytes()).map_err(|_| BadSignature)?;
        self.0
            .verify_strict(message, &signature)
            .map_err(|_| BadSignature)
    }
}

/// Die Unterschrift passt nicht zu Inhalt und Schlüssel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BadSignature;

impl fmt::Display for BadSignature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Eine Unterschrift ist ungültig")
    }
}

impl Error for BadSignature {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signature_fits_only_its_message_and_key() {
        let key = SecretKey::from_bytes(&[1; 32]);
        let signature = key.sign(b"eins");
        assert_eq!(key.public().verify(b"eins", &signature), Ok(()));
        assert_eq!(key.public().verify(b"zwei", &signature), Err(BadSignature));
        let other = SecretKey::from_bytes(&[2; 32]).public();
        assert_eq!(other.verify(b"eins", &signature), Err(BadSignature));
        for broken in [&[][..], &signature.as_bytes()[1..]] {
            let broken = Signature::from_bytes(broken);
            assert_eq!(key.public().verify(b"eins", &broken), Err(BadSignature));
        }
    }

    #[test]
    fn matches_the_published_test_vector() {
        // RFC 8032, Abschnitt 7.1, Test 1 (leere Nachricht).
        let secret = [
            0x9d, 0x61, 0xb1, 0x9d, 0xef, 0xfd, 0x5a, 0x60, 0xba, 0x84, 0x4a, 0xf4, 0x92, 0xec,
            0x2c, 0xc4, 0x44, 0x49, 0xc5, 0x69, 0x7b, 0x32, 0x69, 0x19, 0x70, 0x3b, 0xac, 0x03,
            0x1c, 0xae, 0x7f, 0x60,
        ];
        let key = SecretKey::from_bytes(&secret);
        assert_eq!(key.public().to_bytes()[..4], [0xd7, 0x5a, 0x98, 0x01]);
        assert_eq!(key.sign(b"").as_bytes()[..4], [0xe5, 0x56, 0x43, 0x00]);
    }

    #[test]
    fn id_is_calculated_like_in_ep_discovery() {
        // Mit `openssl pkey -pubout -outform DER` und SHA-256 nachgerechnet.
        let id = SecretKey::from_bytes(&[1; 32]).public().id();
        assert_eq!(id.to_string(), "fd110d301d2f077de1414b8f99f441b1");
    }

    #[test]
    fn weak_and_damaged_keys_are_refused() {
        // Das neutrale Element der Kurve.
        let mut weak = [0; 32];
        weak[0] = 1;
        assert_eq!(PublicKey::from_bytes(&weak), None);
        let not_a_point = [2; 32];
        assert_eq!(PublicKey::from_bytes(&not_a_point), None);
    }

    #[test]
    fn reads_only_ed25519_keys_from_spki() {
        let key = SecretKey::from_bytes(&[1; 32]).public();
        let spki = [&SPKI_PREFIX[..], &key.to_bytes()].concat();
        assert_eq!(PublicKey::from_spki(&spki), Some(key));

        let mut other_kind = spki.clone();
        // OID von X25519 statt Ed25519.
        other_kind[8] = 0x6e;
        let too_long = [&spki[..], &[0]].concat();
        for broken in [&[][..], &spki[1..], &spki[..43], &too_long, &other_kind] {
            assert_eq!(PublicKey::from_spki(broken), None);
        }
    }

    #[test]
    fn debug_output_hides_the_secret() {
        let key = SecretKey::from_bytes(&[7; 32]);
        let text = format!("{key:?}");
        assert_eq!(
            text,
            format!("SecretKey {{ id: {:?}, .. }}", key.public().id())
        );
    }
}
