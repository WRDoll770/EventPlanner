use std::{error::Error, fmt, sync::Arc};

use aws_lc_rs::{digest, rand::SystemRandom, signature::Ed25519KeyPair};
use ep_core::Id;
use ep_sync::SecretKey;
use rustls::{
    crypto::aws_lc_rs::sign::any_eddsa_type,
    pki_types::PrivatePkcs8KeyDer,
    sign::{CertifiedKey, SigningKey},
};

/// Schlüsselpaar eines Geräts mit der daraus berechneten Kennung.
#[derive(Clone)]
pub struct Identity {
    id: Id,
    certified_key: Arc<CertifiedKey>,
}

impl Identity {
    /// Erzeugt ein neues Schlüsselpaar im Format PKCS #8. Das Ergebnis ist geheim.
    pub fn generate_pkcs8() -> Result<Vec<u8>, IdentityError> {
        Ed25519KeyPair::generate_pkcs8(&SystemRandom::new())
            .map(|document| document.as_ref().to_vec())
            .map_err(|_| IdentityError)
    }

    pub fn from_pkcs8(pkcs8: &[u8]) -> Result<Self, IdentityError> {
        let key = any_eddsa_type(&PrivatePkcs8KeyDer::from(pkcs8)).map_err(|_| IdentityError)?;
        Self::from_signing_key(key)
    }

    /// Der Geräteschlüssel aus dem Abgleich. Die Kennung bleibt dieselbe.
    pub fn from_secret_key(key: &SecretKey) -> Result<Self, IdentityError> {
        Self::from_pkcs8(&key.to_pkcs8())
    }

    pub(crate) fn from_signing_key(key: Arc<dyn SigningKey>) -> Result<Self, IdentityError> {
        let public_key = key.public_key().ok_or(IdentityError)?.into_owned();
        Ok(Self {
            id: id_of_public_key(&public_key),
            certified_key: Arc::new(CertifiedKey::new(
                vec![public_key.as_ref().to_vec().into()],
                key,
            )),
        })
    }

    /// Die feste Kennung. Sie gehört untrennbar zum Schlüssel.
    pub fn id(&self) -> Id {
        self.id
    }

    pub(crate) fn certified_key(&self) -> Arc<CertifiedKey> {
        Arc::clone(&self.certified_key)
    }
}

/// Zeigt nur die Kennung, damit der Schlüssel nie in einem Protokoll landet.
impl fmt::Debug for Identity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Identity")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

/// Kennung zu einem öffentlichen Schlüssel (SubjectPublicKeyInfo): die ersten
/// 128 Bit seiner SHA-256-Prüfsumme.
pub(crate) fn id_of_public_key(public_key: &[u8]) -> Id {
    let hash = digest::digest(&digest::SHA256, public_key);
    let mut start = [0; 16];
    start.copy_from_slice(&hash.as_ref()[..16]);
    Id::from_u128(u128::from_be_bytes(start))
}

/// Der Schlüssel ließ sich nicht erzeugen oder nicht lesen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IdentityError;

impl fmt::Display for IdentityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Der Geräteschlüssel ist ungültig oder ließ sich nicht erzeugen")
    }
}

impl Error for IdentityError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_key_always_gives_the_same_id() {
        let pkcs8 = Identity::generate_pkcs8().unwrap();
        let first = Identity::from_pkcs8(&pkcs8).unwrap();
        let second = Identity::from_pkcs8(&pkcs8).unwrap();
        assert_eq!(first.id(), second.id());
    }

    #[test]
    fn different_keys_give_different_ids() {
        let new = || Identity::from_pkcs8(&Identity::generate_pkcs8().unwrap()).unwrap();
        assert_ne!(new().id(), new().id());
    }

    #[test]
    fn key_from_the_sync_keeps_its_id() {
        let key = SecretKey::from_bytes(&[1; 32]);
        let identity = Identity::from_secret_key(&key).unwrap();
        assert_eq!(identity.id(), key.public().id());
    }

    #[test]
    fn id_calculation_does_not_change() {
        // SHA-256 von „abc“ aus FIPS 180. Eine andere Berechnung würde alle
        // gespeicherten Kennungen ungültig machen.
        assert_eq!(
            id_of_public_key(b"abc").to_string(),
            "ba7816bf8f01cfea414140de5dae2223"
        );
    }

    #[test]
    fn rejects_damaged_key() {
        let mut pkcs8 = Identity::generate_pkcs8().unwrap();
        pkcs8.truncate(20);
        assert_eq!(Identity::from_pkcs8(&pkcs8).unwrap_err(), IdentityError);
        assert_eq!(Identity::from_pkcs8(&[]).unwrap_err(), IdentityError);
    }

    #[test]
    fn debug_output_shows_only_the_id() {
        let identity = Identity::from_pkcs8(&Identity::generate_pkcs8().unwrap()).unwrap();
        assert_eq!(
            format!("{identity:?}"),
            format!("Identity {{ id: {:?}, .. }}", identity.id())
        );
    }
}
