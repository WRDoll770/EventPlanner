//! Verschließt eine Direktnachricht für genau ein Gerät. Der temporäre Server gibt die
//! Umschläge weiter, ohne sie öffnen zu können.
//!
//! Benutzt wird nur der fertige Aufruf von HPKE (RFC 9180) für einzelne Nachrichten. Wer
//! der Absender ist, beweist die Unterschrift im Eintrag.

use std::fmt;

use ep_core::{FileContent, Id};
use ep_store::{Store, StoreError};
use hpke::{
    Deserializable, Kem, OpModeR, OpModeS, Serializable, aead::ChaCha20Poly1305, kdf::HkdfSha256,
    kem::X25519HkdfSha256, single_shot_open, single_shot_seal,
};

use serde::{Deserialize, Serialize};

use super::random_bytes;
use crate::{
    SealingKey, SignedEntry,
    encoding::{Encoder, Purpose},
    hex::Hex,
    message::{to_json, wire},
};

type Private = <X25519HkdfSha256 as Kem>::PrivateKey;
type Public = <X25519HkdfSha256 as Kem>::PublicKey;
type Encapsulated = <X25519HkdfSha256 as Kem>::EncappedKey;

const INFO: &[u8] = b"EventPlanner direct message v1";
const ENCAPSULATED: usize = 32;
/// Was die Verschlüsselung selbst anhängt.
const TAG: usize = 16;
/// Vor dem Eintrag und vor den Schlüsseln der Dateien steht, wie lang sie sind.
const LENGTH: usize = 4;
/// Auf diese Größe wird mindestens aufgefüllt.
const SMALLEST: usize = 1024;
/// Größer ist kein Umschlag.
pub const LARGEST: usize = 64 * 1024;

/// Was außen auf einem Umschlag steht. Ändert jemand etwas davon, lässt er sich nicht
/// mehr öffnen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Address {
    pub change: Id,
    pub from_device: Id,
    pub from: Id,
    /// Das Konto, an das die Nachricht geht.
    pub to: Id,
    /// Das Gerät, das ihn öffnen kann. Es gehört `to` oder `from`.
    pub device: Id,
}

impl Address {
    fn bytes(&self) -> Vec<u8> {
        let Self {
            change,
            from_device,
            from,
            to,
            device,
        } = *self;
        [change, from_device, from, to, device]
            .into_iter()
            .fold(Encoder::new(Purpose::Envelope), Encoder::id)
            .finish()
    }
}

/// Was in einem Umschlag steckt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Letter {
    pub entry: SignedEntry,
    /// Zu den Dateien der Nachricht, die der PC hat. Ältere Apps übergehen das.
    pub files: Vec<FileKey>,
}

/// Damit lässt sich eine verschlüsselte Datei vom PC öffnen.
///
/// Der Schlüssel ist zufällig und gilt nur für diese eine Datei an dieser einen Nachricht.
/// Das braucht [`crate::lan_cipher::FileCipher`].
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "FileKeyText", into = "FileKeyText")]
pub struct FileKey {
    pub content: FileContent,
    pub secret: [u8; 32],
    pub sealed: FileContent,
}

impl fmt::Debug for FileKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FileKey").finish_non_exhaustive()
    }
}

#[derive(Serialize, Deserialize)]
struct FileKeyText {
    hash: Hex<[u8; 32]>,
    size: u64,
    key: Hex<[u8; 32]>,
    sealed_hash: Hex<[u8; 32]>,
    sealed_size: u64,
}

impl From<FileKey> for FileKeyText {
    fn from(key: FileKey) -> Self {
        Self {
            hash: Hex(key.content.hash),
            size: key.content.size,
            key: Hex(key.secret),
            sealed_hash: Hex(key.sealed.hash),
            sealed_size: key.sealed.size,
        }
    }
}

impl From<FileKeyText> for FileKey {
    fn from(text: FileKeyText) -> Self {
        Self {
            content: FileContent {
                hash: text.hash.0,
                size: text.size,
            },
            secret: text.key.0,
            sealed: FileContent {
                hash: text.sealed_hash.0,
                size: text.sealed_size,
            },
        }
    }
}

/// Der geheime Schlüssel, mit dem dieses Gerät Umschläge öffnet.
pub struct OpeningKey(Private);

impl OpeningKey {
    /// `secret` muss aus sicherem Zufall stammen.
    fn from_bytes(secret: &[u8; 32]) -> Self {
        Self(Private::from_bytes(secret).expect("32 Bytes sind immer ein Schlüssel"))
    }

    pub fn public(&self) -> SealingKey {
        let public = X25519HkdfSha256::sk_to_pk(&self.0).to_bytes();
        SealingKey(public.as_slice().try_into().expect("er hat 32 Bytes"))
    }

    /// `None`, wenn er nicht für dieses Gerät ist oder jemand etwas geändert hat.
    pub fn open(&self, address: &Address, envelope: &[u8]) -> Option<Letter> {
        if envelope.len() > LARGEST {
            return None;
        }
        let (encapsulated, sealed) = envelope.split_at_checked(ENCAPSULATED)?;
        let encapsulated = Encapsulated::from_bytes(encapsulated).ok()?;
        let content = single_shot_open::<ChaCha20Poly1305, HkdfSha256, X25519HkdfSha256>(
            &OpModeR::Base,
            &self.0,
            &encapsulated,
            INFO,
            sealed,
            &address.bytes(),
        );
        let content = content.ok()?;
        let (text, rest) = split_part(&content)?;
        let entry: wire::SignedEntry = serde_json::from_slice(text).ok()?;
        // Von einer älteren App folgen nur Nullen.
        let files = match split_part(rest) {
            Some((text, _)) if !text.is_empty() => serde_json::from_slice(text).ok()?,
            _ => Vec::new(),
        };
        Some(Letter {
            entry: entry.into(),
            files,
        })
    }
}

/// Der eigene Schlüssel zum Öffnen. Beim ersten Aufruf entsteht er.
pub async fn opening_key(store: &Store) -> Result<OpeningKey, StoreError> {
    let secret = store.own_opening_secret(random_bytes()).await?;
    Ok(OpeningKey::from_bytes(&secret))
}

fn split_part(content: &[u8]) -> Option<(&[u8], &[u8])> {
    let (length, rest) = content.split_first_chunk::<LENGTH>()?;
    rest.split_at_checked(usize::try_from(u32::from_be_bytes(*length)).ok()?)
}

fn add_part(content: &mut Vec<u8>, text: &str) -> Option<()> {
    content.extend(u32::try_from(text.len()).ok()?.to_be_bytes());
    content.extend(text.as_bytes());
    Some(())
}

/// `None`, wenn der Eintrag zu groß ist oder der Schlüssel nichts taugt.
pub fn seal(letter: &Letter, address: &Address, key: SealingKey) -> Option<Vec<u8>> {
    let public = Public::from_bytes(&key.0).ok()?;
    let mut content = Vec::new();
    add_part(
        &mut content,
        &to_json(&wire::SignedEntry::from(&letter.entry)),
    )?;
    if !letter.files.is_empty() {
        add_part(&mut content, &to_json(&letter.files))?;
    }
    // Die Länge verriete sonst, wie viel jemand schreibt und ob es eine Löschung ist.
    let padded = content.len().max(SMALLEST).next_power_of_two();
    let room = LARGEST - ENCAPSULATED - TAG;
    if content.len() > room {
        return None;
    }
    content.resize(padded.min(room), 0);
    let (encapsulated, sealed) =
        single_shot_seal::<ChaCha20Poly1305, HkdfSha256, X25519HkdfSha256>(
            &OpModeS::Base,
            &public,
            INFO,
            &content,
            &address.bytes(),
        )
        .ok()?;
    Some([encapsulated.to_bytes().as_slice(), &sealed].concat())
}

#[cfg(test)]
mod tests {
    use ep_core::{
        Action, Attachment, ChangeContent, ChatMessage, ChatTarget, Entry, FileName, Timestamp,
        WallTime,
    };

    use super::*;
    use crate::SecretKey;

    const ADDRESS: Address = Address {
        change: Id::from_u128(1),
        from_device: Id::from_u128(2),
        from: Id::from_u128(3),
        to: Id::from_u128(4),
        device: Id::from_u128(5),
    };

    fn signed(action: Action) -> Letter {
        let device = SecretKey::from_bytes(&[2; 32]);
        let change = ChangeContent {
            timestamp: Timestamp::from_parts(
                WallTime::from_unix_millis(1),
                0,
                device.public().id(),
            ),
            id: ADDRESS.change,
            author: ADDRESS.from,
            object: ChatMessage::object(Id::from_u128(9)),
            action,
            seen: [].into(),
            seen_decisions: [].into(),
        };
        Letter {
            entry: SignedEntry::new(Entry::Change(change), &device),
            files: Vec::new(),
        }
    }

    fn message(text: &str) -> Letter {
        signed(ChatMessage::create(ChatTarget::Person(ADDRESS.to), text, &[]).unwrap())
    }

    #[test]
    fn only_the_right_device_opens_an_unchanged_envelope() {
        let own = OpeningKey::from_bytes(&[1; 32]);
        let entry = message("Hallo");
        let envelope = seal(&entry, &ADDRESS, own.public()).unwrap();
        assert_eq!(own.open(&ADDRESS, &envelope), Some(entry.clone()));
        let other = OpeningKey::from_bytes(&[2; 32]);
        assert_eq!(other.open(&ADDRESS, &envelope), None);

        let wrong = Id::from_u128(77);
        for address in [
            Address {
                change: wrong,
                ..ADDRESS
            },
            Address {
                from_device: wrong,
                ..ADDRESS
            },
            Address {
                from: wrong,
                ..ADDRESS
            },
            Address {
                to: wrong,
                ..ADDRESS
            },
            Address {
                device: wrong,
                ..ADDRESS
            },
        ] {
            assert_eq!(own.open(&address, &envelope), None);
        }
        for place in 0..envelope.len() {
            let mut changed = envelope.clone();
            changed[place] ^= 1;
            assert_eq!(own.open(&ADDRESS, &changed), None, "{place}");
        }
        for length in 0..envelope.len() {
            assert_eq!(own.open(&ADDRESS, &envelope[..length]), None);
        }
        // Derselbe Inhalt sieht jedes Mal anders aus.
        assert_ne!(seal(&entry, &ADDRESS, own.public()), Some(envelope));
    }

    #[test]
    fn length_says_little_and_the_text_is_not_readable() {
        let key = OpeningKey::from_bytes(&[1; 32]).public();
        let sealed = |entry: &Letter| seal(entry, &ADDRESS, key).unwrap();
        let short = sealed(&message("Ja"));
        assert_eq!(short.len(), sealed(&signed(Action::Delete)).len());
        assert_eq!(short.len(), sealed(&message("Nein, lieber morgen")).len());
        let text = "GEHEIMER-TEXT";
        let envelope = sealed(&message(text));
        let found = envelope
            .windows(text.len())
            .any(|part| part == text.as_bytes());
        assert!(!found);
    }

    #[test]
    fn longest_message_fits_and_bad_keys_do_not_seal() {
        let own = OpeningKey::from_bytes(&[1; 32]);
        // Steuerzeichen brauchen in JSON am meisten Platz.
        for text in ["🎚", "a\u{1}"] {
            let text = text.repeat(ChatMessage::MAX_LENGTH / text.chars().count());
            let entry = message(&text);
            let envelope = seal(&entry, &ADDRESS, own.public()).unwrap();
            assert!(envelope.len() <= LARGEST);
            assert_eq!(own.open(&ADDRESS, &envelope), Some(entry));
        }
        assert_eq!(seal(&message("Ja"), &ADDRESS, SealingKey([0; 32])), None);
    }

    #[test]
    fn keys_of_all_files_fit_and_come_back() {
        let own = OpeningKey::from_bytes(&[1; 32]);
        let content = |number: u8| FileContent {
            hash: [number; 32],
            size: u64::MAX,
        };
        let name = FileName::new(&"\"".repeat(FileName::MAX_BYTES)).unwrap();
        let attachments: Vec<_> = (0..ChatMessage::MAX_ATTACHMENTS as u8)
            .map(|number| Attachment {
                name: name.clone(),
                content: content(number),
                voice: Some(u32::MAX),
            })
            .collect();
        let text = "a\u{1}".repeat(ChatMessage::MAX_LENGTH / 2);
        let target = ChatTarget::Person(ADDRESS.to);
        let mut letter = signed(ChatMessage::create(target, &text, &attachments).unwrap());
        letter.files = attachments
            .iter()
            .map(|attachment| FileKey {
                content: attachment.content,
                secret: [7; 32],
                sealed: content(9),
            })
            .collect();
        let envelope = seal(&letter, &ADDRESS, own.public()).unwrap();
        assert_eq!(own.open(&ADDRESS, &envelope), Some(letter));
    }

    /// Der erste Testwert für dieses Verfahren aus RFC 9180, Anhang A.2.1.
    #[test]
    fn library_matches_the_standard() {
        let bytes = |text: &str| -> Vec<u8> {
            let digits = text.as_bytes().chunks(2);
            digits
                .map(|two| u8::from_str_radix(std::str::from_utf8(two).unwrap(), 16).unwrap())
                .collect()
        };
        let secret = bytes("8057991eef8f1f1af18f4a9491d16a1ce333f695d4db8e38da75975c4478e0fb");
        let own = Private::from_bytes(&secret).unwrap();
        let encapsulated = Encapsulated::from_bytes(&bytes(
            "1afa08d3dec047a643885163f1180476fa7ddb54c6a8029ea33f95796bf2ac4a",
        ))
        .unwrap();
        let opened = single_shot_open::<ChaCha20Poly1305, HkdfSha256, X25519HkdfSha256>(
            &OpModeR::Base,
            &own,
            &encapsulated,
            &bytes("4f6465206f6e2061204772656369616e2055726e"),
            &bytes(concat!(
                "1c5250d8034ec2b784ba2cfd69dbdb8af406cfe3ff938e131f0def8c8b60b4db",
                "21993c62ce81883d2dd1b51a28"
            )),
            &bytes("436f756e742d30"),
        );
        assert_eq!(opened.unwrap(), b"Beauty is truth, truth beauty");
    }
}
