//! Schlüssel, mit denen Geräte Direktnachrichten füreinander verschließen, und die
//! unterschriebene Liste, mit der sie der Hauptserver verteilt. Den Ablauf beschreibt
//! `docs/TEMPORAERER-SERVER.md`.

use std::{collections::BTreeSet, error::Error, fmt, time::Duration};

use ep_core::{Id, Signature, WallTime};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    BadSignature, PublicKey, SecretKey,
    device_pass::signature_text,
    encoding::{Encoder, Purpose},
    hex::{Hex, IdText},
    message::to_json,
};

/// Der öffentliche Schlüssel, mit dem andere etwas für dieses Gerät verschließen.
///
/// Ob er taugt, zeigt sich erst beim Verschließen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SealingKey(pub [u8; 32]);

/// Das einzige Verfahren bisher: HPKE mit X25519, HKDF-SHA256 und ChaCha20-Poly1305.
const SCHEME: u32 = 1;

/// Damit trägt ein Gerät seinen Schlüssel ein und fragt nach der Liste.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeyRequest {
    device: Hex<[u8; 32]>,
    key: Hex<[u8; 32]>,
    #[serde(with = "signature_text")]
    signature: Signature,
    /// Die Liste, die es schon hat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub known: Option<KnownList>,
}

/// Welche Liste ein Gerät hat. Gelogen schadet nur ihm selbst.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnownList {
    digest: Hex<[u8; 32]>,
    issued_at: u64,
}

impl KeyRequest {
    /// `server` ist der Hauptserver, dem das Gerät vertraut.
    pub fn new(
        device: &SecretKey,
        key: SealingKey,
        server: PublicKey,
        account: Id,
        known: Option<KnownList>,
    ) -> Self {
        Self {
            device: Hex(device.public().to_bytes()),
            key: Hex(key.0),
            signature: device.sign(&request_bytes(server, account, key)),
            known,
        }
    }

    /// Liefert beide Schlüssel, wenn das Gerät seinen eigenen wirklich hat und genau
    /// diesen zum Verschließen bei diesem Server für dieses Konto eintragen will.
    pub fn verify(
        &self,
        server: PublicKey,
        account: Id,
    ) -> Result<(PublicKey, SealingKey), BadSignature> {
        let device = PublicKey::from_bytes(&self.device.0).ok_or(BadSignature)?;
        let key = SealingKey(self.key.0);
        device.verify(&request_bytes(server, account, key), &self.signature)?;
        Ok((device, key))
    }
}

fn request_bytes(server: PublicKey, account: Id, key: SealingKey) -> Vec<u8> {
    Encoder::new(Purpose::MessageKeyRequest)
        .bytes(&server.to_bytes())
        .id(account)
        .bytes(&key.0)
        .finish()
}

/// Ein Gerät, das Direktnachrichten schreiben oder lesen darf.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ListedDevice {
    pub key: PublicKey,
    pub account: Id,
    /// Fehlt, wenn die Person sie nicht lesen darf oder das Gerät ein neueres Verfahren
    /// benutzt.
    pub sealing: Option<SealingKey>,
}

/// Alle Geräte, zwischen denen Direktnachrichten ohne Hauptserver gehen können.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyList {
    pub issued_at: WallTime,
    /// Ab diesem Zeitpunkt gilt sie nicht mehr.
    pub valid_until: WallTime,
    pub devices: Vec<ListedDevice>,
}

impl KeyList {
    /// Wie beim Ausweis (Entscheidung E3).
    const LIFETIME: Duration = ep_core::DevicePass::LIFETIME;
    /// Ist sonst alles gleich, lohnt sich eine neue Liste erst nach dieser Zeit.
    const RENEW_AFTER: Duration = Duration::from_secs(60 * 60);

    pub fn issue(mut devices: Vec<ListedDevice>, now: WallTime) -> Self {
        // Sonst hätte dieselbe Liste verschiedene Prüfsummen.
        devices.sort_unstable_by_key(|device| device.key.to_bytes());
        let end = now
            .as_unix_millis()
            .saturating_add(Self::LIFETIME.as_millis() as u64);
        Self {
            issued_at: now,
            valid_until: WallTime::from_unix_millis(end),
            devices,
        }
    }

    /// Womit das Gerät sagt, dass es diese Liste schon hat.
    pub fn known(&self) -> KnownList {
        KnownList {
            digest: Hex(self.digest()),
            issued_at: self.issued_at.as_unix_millis(),
        }
    }

    /// Braucht ein Gerät mit der Liste `known` diese neue?
    pub fn replaces(&self, known: &KnownList) -> bool {
        let age = self.issued_at.as_unix_millis().abs_diff(known.issued_at);
        known.digest.0 != self.digest() || u128::from(age) >= Self::RENEW_AFTER.as_millis()
    }

    pub fn is_valid(&self, now: WallTime) -> bool {
        now < self.valid_until
    }

    /// Das Gerät mit dieser Kennung.
    pub fn device(&self, id: Id) -> Option<&ListedDevice> {
        self.devices.iter().find(|device| device.key.id() == id)
    }

    /// Alle Konten, für die sich etwas verschließen lässt.
    pub fn readers(&self) -> BTreeSet<Id> {
        let with_key = self.devices.iter().filter(|one| one.sealing.is_some());
        with_key.map(|device| device.account).collect()
    }

    fn digest(&self) -> [u8; 32] {
        let devices: Vec<_> = self.devices.iter().map(DeviceText::from).collect();
        Sha256::digest(to_json(&devices)).into()
    }
}

/// Die Liste, wie sie das Gerät speichert. Unterschrieben ist genau der Text, wie beim
/// [`SignedPass`](crate::SignedPass).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedKeyList {
    pub content: String,
    #[serde(with = "signature_text")]
    pub signature: Signature,
}

#[derive(Serialize, Deserialize)]
struct ListText {
    issued_at: u64,
    valid_until: u64,
    devices: Vec<DeviceText>,
}

#[derive(Serialize, Deserialize)]
struct DeviceText {
    device: Hex<[u8; 32]>,
    account: IdText,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sealing: Option<SealingText>,
}

#[derive(Serialize, Deserialize)]
struct SealingText {
    scheme: u32,
    key: Hex<Vec<u8>>,
}

impl From<&ListedDevice> for DeviceText {
    fn from(listed: &ListedDevice) -> Self {
        Self {
            device: Hex(listed.key.to_bytes()),
            account: IdText(listed.account),
            sealing: listed.sealing.map(|key| SealingText {
                scheme: SCHEME,
                key: Hex(key.0.to_vec()),
            }),
        }
    }
}

impl DeviceText {
    fn into_listed(self) -> Option<ListedDevice> {
        let sealing = self.sealing.filter(|sealing| sealing.scheme == SCHEME);
        Some(ListedDevice {
            key: PublicKey::from_bytes(&self.device.0)?,
            account: self.account.0,
            sealing: sealing
                .and_then(|sealing| sealing.key.0.try_into().ok())
                .map(SealingKey),
        })
    }
}

impl SignedKeyList {
    pub fn sign(list: &KeyList, server: &SecretKey) -> Self {
        let content = to_json(&ListText {
            issued_at: list.issued_at.as_unix_millis(),
            valid_until: list.valid_until.as_unix_millis(),
            devices: list.devices.iter().map(DeviceText::from).collect(),
        });
        Self {
            signature: server.sign(&list_bytes(&content)),
            content,
        }
    }

    /// Prüft, ob einer der `servers` unterschrieben hat, und liest erst danach den
    /// Inhalt. Ob sie noch gilt, sagt [`KeyList::is_valid`].
    pub fn open_from(&self, servers: &[PublicKey]) -> Result<KeyList, KeyListError> {
        let bytes = list_bytes(&self.content);
        let is_genuine = servers
            .iter()
            .any(|server| server.verify(&bytes, &self.signature).is_ok());
        if !is_genuine {
            return Err(KeyListError::Signature);
        }
        let list: ListText =
            serde_json::from_str(&self.content).map_err(|_| KeyListError::Unreadable)?;
        let devices = list.devices.into_iter().map(DeviceText::into_listed);
        Ok(KeyList {
            issued_at: WallTime::from_unix_millis(list.issued_at),
            valid_until: WallTime::from_unix_millis(list.valid_until),
            devices: devices
                .collect::<Option<_>>()
                .ok_or(KeyListError::Unreadable)?,
        })
    }
}

fn list_bytes(content: &str) -> Vec<u8> {
    Encoder::new(Purpose::MessageKeyList)
        .bytes(content.as_bytes())
        .finish()
}

/// Warum eine Schlüsselliste nichts wert ist.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyListError {
    Signature,
    Unreadable,
}

impl fmt::Display for KeyListError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Signature => "Die Schlüsselliste stammt nicht vom Hauptserver",
            Self::Unreadable => "Die Schlüsselliste ist nicht lesbar",
        })
    }
}

impl Error for KeyListError {}

#[cfg(test)]
mod tests {
    use super::*;

    const KIM: Id = Id::from_u128(0x10);
    const ALEX: Id = Id::from_u128(0x20);
    const KEY: SealingKey = SealingKey([7; 32]);

    fn secret(number: u8) -> SecretKey {
        SecretKey::from_bytes(&[number; 32])
    }

    fn at(millis: u64) -> WallTime {
        WallTime::from_unix_millis(millis)
    }

    fn listed(number: u8, account: Id, sealing: Option<SealingKey>) -> ListedDevice {
        ListedDevice {
            key: secret(number).public(),
            account,
            sealing,
        }
    }

    #[test]
    fn request_binds_both_keys_server_and_account() {
        let server = secret(1).public();
        let request = KeyRequest::new(&secret(2), KEY, server, ALEX, None);
        assert_eq!(request.verify(server, ALEX), Ok((secret(2).public(), KEY)));
        assert_eq!(request.verify(secret(9).public(), ALEX), Err(BadSignature));
        assert_eq!(request.verify(server, KIM), Err(BadSignature));
        // Weder ein fremdes Gerät noch ein anderer Schlüssel lässt sich einsetzen.
        let other_device = KeyRequest {
            device: Hex(secret(3).public().to_bytes()),
            ..request.clone()
        };
        let other_key = KeyRequest {
            key: Hex([8; 32]),
            ..request
        };
        for forged in [other_device, other_key] {
            assert_eq!(forged.verify(server, ALEX), Err(BadSignature));
        }
    }

    #[test]
    fn list_survives_signing_and_only_real_servers_count() {
        let list = KeyList::issue(
            vec![listed(3, KIM, None), listed(2, ALEX, Some(KEY))],
            at(1_000),
        );
        let signed = SignedKeyList::sign(&list, &secret(1));
        let servers = [secret(8).public(), secret(1).public()];
        assert_eq!(signed.open_from(&servers), Ok(list.clone()));
        let foreign = [secret(8).public()];
        assert_eq!(signed.open_from(&foreign), Err(KeyListError::Signature));
        let changed = SignedKeyList {
            content: signed.content.replace(&"07".repeat(32), &"08".repeat(32)),
            ..signed.clone()
        };
        assert_ne!(changed, signed);
        assert_eq!(changed.open_from(&servers), Err(KeyListError::Signature));

        assert_eq!(list.readers(), [ALEX].into());
        let kims = list.device(secret(3).public().id()).unwrap();
        assert_eq!((kims.account, kims.sealing), (KIM, None));
        assert_eq!(list.device(secret(4).public().id()), None);
        let lifetime = 14 * 24 * 60 * 60 * 1000;
        assert!(list.is_valid(at(1_000 + lifetime - 1)));
        assert!(!list.is_valid(at(1_000 + lifetime)));
    }

    #[test]
    fn unknown_scheme_counts_as_a_missing_key() {
        let list = KeyList::issue(vec![listed(2, ALEX, Some(KEY))], at(0));
        let content = SignedKeyList::sign(&list, &secret(1)).content;
        let newer = content.replace(r#""scheme":1,"key":"07"#, r#""scheme":2,"key":"0707"#);
        assert_ne!(newer, content);
        let signed = SignedKeyList {
            signature: secret(1).sign(&list_bytes(&newer)),
            content: newer,
        };
        let opened = signed.open_from(&[secret(1).public()]).unwrap();
        assert_eq!(opened.devices, [listed(2, ALEX, None)]);
    }

    #[test]
    fn same_list_is_only_sent_again_after_an_hour() {
        let devices = [listed(2, ALEX, Some(KEY)), listed(3, KIM, Some(KEY))];
        let known = KeyList::issue(devices.to_vec(), at(0)).known();
        let hour = 60 * 60 * 1000;
        let reversed: Vec<_> = devices.into_iter().rev().collect();
        assert!(!KeyList::issue(reversed.clone(), at(hour - 1)).replaces(&known));
        assert!(KeyList::issue(reversed, at(hour)).replaces(&known));
        assert!(KeyList::issue(vec![devices[0]], at(1)).replaces(&known));
        let without_key = vec![devices[0], listed(3, KIM, None)];
        assert!(KeyList::issue(without_key, at(1)).replaces(&known));
    }
}
