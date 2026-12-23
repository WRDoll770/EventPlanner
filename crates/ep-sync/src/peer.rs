//! Protokoll zwischen den beiden Hauptservern.
//!
//! Server 1 baut die Verbindung auf und schickt alles, Server 2 speichert es und
//! meldet, was angekommen ist. Nach einem Wechsel der Rollen kann auch Server 2 sich
//! melden, aber nur, um die Serverlisten auszutauschen. Den Ablauf beschreibt `docs/ZWEITER-SERVER.md`.

mod connection;
mod message;

pub use crate::hex::Hex;
pub use connection::{
    ConnectError, Lost, PeerReceiver, PeerSender, SecondFrame, connect, normalize_address,
};
pub use message::{FileHash, FileInfo, FirstMessage, InterimEntry, Row, SecondMessage};

use std::{error::Error, fmt};

use ep_core::Signature;
use ep_store::ContentHash;
use serde::{Deserialize, Serialize};

use crate::{
    BadSignature, PublicKey, SecretKey,
    encoding::{Encoder, Purpose},
};

/// Unter diesem Pfad nimmt Server 2 die Verbindung an.
pub const PATH: &str = "/api/peer";
/// Versionen dieses Protokolls, die das Programm versteht, die neueste zuletzt.
pub const SUPPORTED_VERSIONS: &[u32] = &[4];
/// So groß ist ein Stück einer Datei höchstens.
pub const PART: usize = 256 * 1024;

/// Alles, worauf sich beide Server beim Verbinden einigen.
///
/// Beide unterschreiben es. Die zufälligen Werte verhindern, dass sich eine alte
/// Unterschrift noch einmal verwenden lässt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerHandshake {
    pub offered: Vec<u32>,
    pub version: u32,
    /// Aufbau der Datenbank. Er muss auf beiden Servern gleich sein.
    pub schema: i64,
    pub first: PublicKey,
    pub first_nonce: [u8; 32],
    pub second: PublicKey,
    pub second_nonce: [u8; 32],
    /// Damit verschlüsselt Server 1, was auch ein Proxy vor Server 2 nicht lesen
    /// darf. Server 2 erzeugt ihn für jede Verbindung neu.
    pub sealing_key: String,
}

/// Welche Seite etwas unterschreibt. So lässt sich nichts zurückspiegeln.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    First,
    Second,
}

impl PeerHandshake {
    pub fn sign(&self, side: Side, key: &SecretKey) -> Signature {
        key.sign(&self.bytes(side))
    }

    /// Prüft die Unterschrift des Servers auf dieser Seite.
    pub fn verify(&self, side: Side, signature: &Signature) -> Result<(), BadSignature> {
        let key = match side {
            Side::First => self.first,
            Side::Second => self.second,
        };
        key.verify(&self.bytes(side), signature)
    }

    /// Beweist, dass diese Seite den Einmalcode kennt, ohne ihn zu verraten.
    ///
    /// Weil beide Schlüssel darin stecken, kann sich auch niemand dazwischen
    /// setzen. Der Code hat genug Zufall, um sich nicht erraten zu lassen.
    pub fn prove_code(&self, side: Side, code: &[u8]) -> CodeProof {
        let key = blake3::derive_key(
            "EventPlanner 2026-12-22 connect second main server v1",
            code,
        );
        let hash = blake3::keyed_hash(&key, &self.bytes(side));
        CodeProof(Hex(*hash.as_bytes()))
    }

    pub fn verify_code(&self, side: Side, code: &[u8], proof: &CodeProof) -> bool {
        // Dieser Vergleich dauert immer gleich lang.
        blake3::Hash::from_bytes(self.prove_code(side, code).0.0)
            == blake3::Hash::from_bytes(proof.0.0)
    }

    fn bytes(&self, side: Side) -> Vec<u8> {
        let purpose = match side {
            Side::First => Purpose::FirstServerHandshake,
            Side::Second => Purpose::SecondServerHandshake,
        };
        let start = Encoder::new(purpose).number(self.offered.len() as u64);
        self.offered
            .iter()
            .fold(start, |encoder, version| encoder.number((*version).into()))
            .number(self.version.into())
            .number(self.schema.cast_unsigned())
            .bytes(&self.first.to_bytes())
            .bytes(&self.first_nonce)
            .bytes(&self.second.to_bytes())
            .bytes(&self.second_nonce)
            .bytes(self.sealing_key.as_bytes())
            .finish()
    }
}

/// Siehe [`PeerHandshake::prove_code`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CodeProof(Hex<[u8; 32]>);

/// Ein Stück einer Datei. Es geht als Bytes über die Leitung, nicht als JSON.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part {
    pub checksum: ContentHash,
    pub bytes: Vec<u8>,
}

impl Part {
    pub fn new(bytes: Vec<u8>) -> Self {
        Self {
            checksum: ContentHash::of(&bytes),
            bytes,
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        [self.checksum.as_bytes(), &self.bytes[..]].concat()
    }

    pub fn decode(frame: &[u8]) -> Option<Self> {
        let (checksum, bytes) = frame.split_first_chunk()?;
        Some(Self {
            checksum: ContentHash::from_bytes(*checksum),
            bytes: bytes.to_vec(),
        })
    }
}

/// Warum Server 2 die Verbindung beendet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PeerFault {
    /// Kein gemeinsames Protokoll oder ein anderer Aufbau der Datenbank.
    Version,
    WrongCode,
    /// Der Server hat schon einen eigenen Admin.
    AlreadySetUp,
    /// Dieser Server gehört nicht zu dem, der sich gemeldet hat.
    UnknownServer,
    BadSignature,
    BadMessage,
    /// Fehler auf Server 2, zum Beispiel ein voller Speicher.
    Internal,
    /// Von einer neueren Version.
    #[serde(other)]
    Unknown,
}

impl fmt::Display for PeerFault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Version => {
                "Auf beiden Servern muss dieselbe Version laufen. Bitte beide aktualisieren"
            }
            Self::WrongCode => {
                "Der Einmalcode stimmt nicht. Er steht im Protokoll des zweiten Servers"
            }
            Self::AlreadySetUp => {
                "Der andere Server ist schon eingerichtet. Verbinden geht nur mit einem \
                 neuen, leeren Server"
            }
            Self::UnknownServer => "Der andere Server gehört nicht zu diesem",
            Self::BadSignature => "Der andere Server lehnt eine Unterschrift ab",
            Self::BadMessage => "Der andere Server versteht eine Nachricht nicht",
            Self::Internal => "Auf dem anderen Server ist ein Fehler aufgetreten",
            Self::Unknown => "Der andere Server hat die Verbindung beendet",
        })
    }
}

impl Error for PeerFault {}

#[cfg(test)]
mod tests {
    use super::*;

    fn handshake() -> PeerHandshake {
        PeerHandshake {
            offered: vec![1],
            version: 1,
            schema: 5,
            first: SecretKey::from_bytes(&[1; 32]).public(),
            first_nonce: [3; 32],
            second: SecretKey::from_bytes(&[2; 32]).public(),
            second_nonce: [4; 32],
            sealing_key: "eins".to_owned(),
        }
    }

    /// Dieselbe Verbindung mit je einer geänderten Angabe.
    fn others() -> Vec<PeerHandshake> {
        let other_key = SecretKey::from_bytes(&[9; 32]).public();
        let change = |edit: &dyn Fn(&mut PeerHandshake)| {
            let mut changed = handshake();
            edit(&mut changed);
            changed
        };
        vec![
            change(&|h| h.offered = vec![1, 2]),
            change(&|h| h.version = 2),
            change(&|h| h.schema = 6),
            change(&|h| h.first = other_key),
            change(&|h| h.first_nonce = [5; 32]),
            change(&|h| h.second = other_key),
            change(&|h| h.second_nonce = [5; 32]),
            change(&|h| h.sealing_key = "zwei".to_owned()),
        ]
    }

    #[test]
    fn signature_covers_every_detail_and_the_side() {
        let shaken = handshake();
        let signature = shaken.sign(Side::First, &SecretKey::from_bytes(&[1; 32]));
        assert_eq!(shaken.verify(Side::First, &signature), Ok(()));
        assert_eq!(shaken.verify(Side::Second, &signature), Err(BadSignature));
        for other in others() {
            assert_eq!(other.verify(Side::First, &signature), Err(BadSignature));
        }
    }

    #[test]
    fn code_proof_fits_only_this_connection_side_and_code() {
        let shaken = handshake();
        let proof = shaken.prove_code(Side::First, b"ABC");
        assert!(shaken.verify_code(Side::First, b"ABC", &proof));
        assert!(!shaken.verify_code(Side::Second, b"ABC", &proof));
        assert!(!shaken.verify_code(Side::First, b"ABD", &proof));
        for other in others() {
            assert!(!other.verify_code(Side::First, b"ABC", &proof));
        }
    }

    #[test]
    fn part_survives_the_line() {
        for bytes in [vec![], vec![7; 100]] {
            let part = Part::new(bytes);
            assert_eq!(Part::decode(&part.encode()), Some(part));
        }
        assert_eq!(Part::decode(&[0; 31]), None);
    }
}
