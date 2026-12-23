//! Womit sich der Server beim Push-Dienst ausweist (VAPID, RFC 8292).

use std::{collections::BTreeMap, error::Error, fmt};

use aws_lc_rs::{
    rand::SystemRandom,
    signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ep_core::WallTime;
use serde_json::json;

/// So lange gilt ein Ausweis. Erlaubt sind höchstens 24 Stunden.
const VALID_MILLIS: u64 = 12 * 60 * 60 * 1000;
/// Danach entsteht ein neuer. Apple verlangt, dass das höchstens stündlich geschieht.
const RENEW_MILLIS: u64 = 6 * 60 * 60 * 1000;
/// An wen sich ein Push-Dienst bei Problemen wenden kann. Verrät nichts über den, der
/// den Server betreibt.
const CONTACT: &str = "https://github.com/WRDoll770/EventPlanner";

/// Hat bewusst kein `Debug`, damit der Schlüssel in keinem Protokoll landet.
pub struct PushKey {
    secret: Vec<u8>,
    pair: EcdsaKeyPair,
    /// Die Ausweise je Dienst und wann sie entstanden sind.
    passes: BTreeMap<String, (WallTime, String)>,
}

impl PushKey {
    pub fn generate() -> Result<Vec<u8>, Unusable> {
        let secret =
            EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new());
        Ok(secret.map_err(|_| Unusable)?.as_ref().to_vec())
    }

    pub fn read(secret: Vec<u8>) -> Result<Self, Unusable> {
        let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &secret);
        Ok(Self {
            pair: pair.map_err(|_| Unusable)?,
            secret,
            passes: BTreeMap::new(),
        })
    }

    pub fn is_from(&self, secret: &[u8]) -> bool {
        self.secret == secret
    }

    /// In der Form, die der Browser beim Einschalten braucht.
    pub fn public(&self) -> String {
        URL_SAFE_NO_PAD.encode(self.pair.public_key())
    }

    /// Die Kopfzeile für einen Dienst, zum Beispiel `https://web.push.apple.com`.
    pub fn authorization(&mut self, service: &str, now: WallTime) -> Result<String, Unusable> {
        let now_millis = now.as_unix_millis();
        let is_fresh = |(created, _): &&(WallTime, String)| {
            let created = created.as_unix_millis();
            (created..created + RENEW_MILLIS).contains(&now_millis)
        };
        if let Some((_, header)) = self.passes.get(service).filter(is_fresh) {
            return Ok(header.clone());
        }
        let claims = json!({
            "aud": service,
            "exp": (now_millis + VALID_MILLIS) / 1000,
            "sub": CONTACT,
        });
        let head = URL_SAFE_NO_PAD.encode(r#"{"typ":"JWT","alg":"ES256"}"#);
        let text = format!("{head}.{}", URL_SAFE_NO_PAD.encode(claims.to_string()));
        let signature = self.pair.sign(&SystemRandom::new(), text.as_bytes());
        let signature = URL_SAFE_NO_PAD.encode(signature.map_err(|_| Unusable)?);
        let header = format!("vapid t={text}.{signature}, k={}", self.public());
        self.passes
            .insert(service.to_owned(), (now, header.clone()));
        Ok(header)
    }
}

/// Der gespeicherte Schlüssel fehlt oder ist beschädigt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unusable;

impl fmt::Display for Unusable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Der Schlüssel für den Push-Dienst ist nicht brauchbar")
    }
}

impl Error for Unusable {}

#[cfg(test)]
mod tests {
    use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED, UnparsedPublicKey};
    use serde_json::Value;

    use super::*;

    const SERVICE: &str = "https://web.push.apple.com";

    fn at(hours: u64) -> WallTime {
        WallTime::from_unix_millis(hours * 60 * 60 * 1000)
    }

    #[test]
    fn a_service_can_check_the_pass() {
        let mut key = PushKey::read(PushKey::generate().unwrap()).unwrap();
        let header = key.authorization(SERVICE, at(100)).unwrap();
        let (token, public) = header
            .strip_prefix("vapid t=")
            .and_then(|rest| rest.split_once(", k="))
            .unwrap();
        assert_eq!(public, key.public());
        let public = URL_SAFE_NO_PAD.decode(public).unwrap();
        assert_eq!((public.len(), public[0]), (65, 4));

        let (text, signature) = token.rsplit_once('.').unwrap();
        let signature = URL_SAFE_NO_PAD.decode(signature).unwrap();
        UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, public)
            .verify(text.as_bytes(), &signature)
            .unwrap();
        let claims = text.split_once('.').unwrap().1;
        let claims: Value =
            serde_json::from_slice(&URL_SAFE_NO_PAD.decode(claims).unwrap()).unwrap();
        let expected = json!({ "aud": SERVICE, "exp": 112 * 60 * 60, "sub": CONTACT });
        assert_eq!(claims, expected);
    }

    #[test]
    fn passes_are_renewed_in_time_but_not_too_often() {
        let mut key = PushKey::read(PushKey::generate().unwrap()).unwrap();
        let first = key.authorization(SERVICE, at(100)).unwrap();
        assert_eq!(key.authorization(SERVICE, at(105)).unwrap(), first);
        assert_ne!(key.authorization("https://other", at(105)).unwrap(), first);
        assert_ne!(key.authorization(SERVICE, at(106)).unwrap(), first);
        // Eine zurückgestellte Uhr.
        assert_ne!(key.authorization(SERVICE, at(50)).unwrap(), first);
    }

    #[test]
    fn damaged_keys_are_refused() {
        assert_eq!(PushKey::read(vec![1; 32]).err(), Some(Unusable));
    }
}
