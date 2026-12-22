//! Nachrichten zwischen den Hauptservern, als JSON über einen WebSocket.

use ep_core::{Id, MainServer, ServerList, Signature, SignedServerList};
use ep_store::{Cell, ContentHash};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error as _};

use super::{CodeProof, PeerFault};
use crate::{
    DataState, LastKnown, PublicKey, Receipt, RefusalReceipt, Unreadable,
    hex::{Hex, IdText},
    message::{
        to_json,
        wire::{self, TermText},
    },
};

/// Von Server 1 an Server 2.
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FirstMessage {
    /// Ihre Form bleibt in allen Versionen gleich.
    Hello {
        versions: Vec<u32>,
        schema: i64,
        server: PublicKey,
        nonce: Hex<[u8; 32]>,
    },
    /// Beweist, wer Server 1 ist. Mit `code` will er Server 2 erst verbinden.
    Proof {
        #[serde(with = "signature")]
        signature: Signature,
        code: Option<CodeProof>,
    },
    /// Serverlisten, die Server 2 noch fehlen.
    Lists {
        #[serde(with = "server_lists")]
        lists: Vec<SignedServerList>,
    },
    /// Ab hier kommen Daten. Ist `resumed` falsch, kennt Server 1 den Stand von
    /// Server 2 nicht, und die Bestätigungen beginnen von vorn.
    Begin {
        resumed: bool,
        data_state: DataState,
    },
    /// Ein Teil der Konten, Rechte und Ähnlichem.
    Rows { table: String, rows: Vec<Row> },
    /// Alle Zeilen sind da. Erst jetzt gelten sie, und zwar alle zusammen.
    RowsComplete {
        revision: i64,
        /// Der Schlüssel zum Client-Secret in den Zeilen, verschlüsselt für den
        /// `sealing_key` aus [`SecondMessage::Welcome`]. Fehlt, wenn Server 1
        /// keinen hat.
        oidc_key: Option<Hex<Vec<u8>>>,
    },
    /// Bestätigte Einträge in ihrer Reihenfolge.
    Confirmed { receipts: Vec<Receipt> },
    /// Antwort auf [`SecondMessage::Returned`]. Was hier nicht steht, hat Server 1
    /// wieder und bestätigt es bis zur Nummer `newest`.
    ReturnsChecked {
        refusals: Vec<RefusalReceipt>,
        newest: u64,
    },
    /// Diese Dateien hat Server 1.
    Files { files: Vec<FileInfo> },
    /// Als Nächstes kommt diese Datei.
    FileStart { file: FileInfo },
    /// Auf diese Inhalte verweisen Einträge, aber Server 1 hat sie nicht.
    FilesWanted { hashes: Vec<FileHash> },
    /// Server 1 braucht das Stück ab dieser Stelle. Es kommt als [`super::Part`]
    /// oder gar nicht, dann mit [`SecondMessage::PartMissing`].
    PartWanted { hash: FileHash, offset: u64 },
}

/// Von Server 2 an Server 1.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SecondMessage {
    Welcome {
        version: u32,
        server: PublicKey,
        nonce: Hex<[u8; 32]>,
        sealing_key: String,
        #[serde(with = "signature")]
        signature: Signature,
    },
    /// Server 1 ist erkannt. `code` beweist beim ersten Verbinden, dass hier
    /// wirklich der Server antwortet, in dessen Protokoll der Code steht.
    Ready {
        code: Option<CodeProof>,
        #[serde(with = "server_lists")]
        lists: Vec<SignedServerList>,
        last: Option<LastKnown>,
        /// Zu welchem Stand von Server 1 `last` gehört.
        #[serde(with = "optional_id")]
        data_state: Option<Id>,
    },
    ListsStored,
    /// Frühere Bestätigungen für Einträge, die Server 1 seit dem Einspielen eines
    /// Backups nicht mehr kennt.
    Returned {
        receipts: Vec<Receipt>,
    },
    /// Alles bis zu dieser Nummer ist dauerhaft gespeichert.
    Stored {
        number: u64,
    },
    RowsStored {
        revision: i64,
    },
    /// Diese der angebotenen Dateien fehlen.
    FilesMissing {
        files: Vec<FileInfo>,
    },
    /// So viele Bytes der begonnenen Datei sind schon da.
    FileFrom {
        offset: u64,
    },
    FileStored {
        hash: FileHash,
    },
    /// Die Datei passt nicht zu ihrer Prüfsumme.
    FileDamaged {
        hash: FileHash,
    },
    /// Diese der gefragten Dateien hat Server 2.
    FilesFound {
        files: Vec<FileInfo>,
    },
    /// Das gefragte Stück gibt es nicht oder es ist nicht lesbar.
    PartMissing {
        hash: FileHash,
    },
    /// Letzte Nachricht vor dem Trennen.
    Fault {
        reason: PeerFault,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileInfo {
    pub hash: FileHash,
    pub size: u64,
}

/// Prüfsumme eines Inhalts, in JSON als Text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct FileHash(pub ContentHash);

impl TryFrom<String> for FileHash {
    type Error = ep_store::ParseContentHashError;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        text.parse().map(Self)
    }
}

impl From<FileHash> for String {
    fn from(hash: FileHash) -> Self {
        hash.0.to_string()
    }
}

/// Eine Zeile aus einer Tabelle.
#[derive(Clone, PartialEq, Eq)]
pub struct Row(pub Vec<Cell>);

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum CellText {
    Null,
    Integer(i64),
    Text(String),
    Blob(Hex<Vec<u8>>),
}

impl Serialize for Row {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.0.iter().map(|cell| match cell {
            Cell::Null => CellText::Null,
            Cell::Integer(value) => CellText::Integer(*value),
            Cell::Text(value) => CellText::Text(value.clone()),
            Cell::Blob(value) => CellText::Blob(Hex(value.clone())),
        }))
    }
}

impl<'de> Deserialize<'de> for Row {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let cells = Vec::<CellText>::deserialize(deserializer)?;
        Ok(Self(
            cells
                .into_iter()
                .map(|cell| match cell {
                    CellText::Null => Cell::Null,
                    CellText::Integer(value) => Cell::Integer(value),
                    CellText::Text(value) => Cell::Text(value),
                    CellText::Blob(value) => Cell::Blob(value.0),
                })
                .collect(),
        ))
    }
}

impl Row {
    /// Größe in einer Nachricht, zum Vergleich mit [`crate::limits`].
    pub fn json_size(&self) -> usize {
        to_json(self).len()
    }
}

#[derive(Serialize, Deserialize)]
struct ServerText {
    key: Hex<[u8; 32]>,
    address: String,
}

impl From<&MainServer> for ServerText {
    fn from(server: &MainServer) -> Self {
        Self {
            key: Hex(server.key.0),
            address: server.address.clone(),
        }
    }
}

impl From<ServerText> for MainServer {
    fn from(text: ServerText) -> Self {
        Self {
            key: ep_core::PublicKey(text.key.0),
            address: text.address,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct ListText {
    term: TermText,
    first: ServerText,
    second: Option<ServerText>,
    signer: Hex<[u8; 32]>,
    signature: Hex<Vec<u8>>,
}

impl From<&SignedServerList> for ListText {
    fn from(signed: &SignedServerList) -> Self {
        Self {
            term: signed.list.term().into(),
            first: signed.list.first().into(),
            second: signed.list.second().map(Into::into),
            signer: Hex(signed.signer.0),
            signature: (&signed.signature).into(),
        }
    }
}

impl TryFrom<ListText> for SignedServerList {
    type Error = ep_core::RoleChangeError;

    fn try_from(text: ListText) -> Result<Self, Self::Error> {
        let second = text.second.map(Into::into);
        Ok(Self {
            list: ServerList::from_parts(text.term.into(), text.first.into(), second)?,
            signer: ep_core::PublicKey(text.signer.0),
            signature: text.signature.into(),
        })
    }
}

mod server_lists {
    use super::*;

    pub fn serialize<S: Serializer>(
        lists: &[SignedServerList],
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(lists.iter().map(ListText::from))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Vec<SignedServerList>, D::Error> {
        Vec::<ListText>::deserialize(deserializer)?
            .into_iter()
            .map(|text| text.try_into().map_err(D::Error::custom))
            .collect()
    }
}

mod signature {
    use super::*;

    pub fn serialize<S: Serializer>(value: &Signature, serializer: S) -> Result<S::Ok, S::Error> {
        Hex::from(value).serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Signature, D::Error> {
        Hex::<Vec<u8>>::deserialize(deserializer).map(Into::into)
    }
}

mod optional_id {
    use super::*;

    pub fn serialize<S: Serializer>(id: &Option<Id>, serializer: S) -> Result<S::Ok, S::Error> {
        id.map(IdText).serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Id>, D::Error> {
        Ok(Option::<IdText>::deserialize(deserializer)?.map(|id| id.0))
    }
}

// Diese sehen hier genauso aus wie in den Nachrichten der Geräte.

impl Serialize for DataState {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        wire::DataStateText::from(*self).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for DataState {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        wire::DataStateText::deserialize(deserializer).map(Into::into)
    }
}

impl Serialize for RefusalReceipt {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        wire::RefusalReceipt::from(self).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for RefusalReceipt {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        wire::RefusalReceipt::deserialize(deserializer).map(Into::into)
    }
}

impl Serialize for PublicKey {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        wire::KeyText::from(*self).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for PublicKey {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        wire::KeyText::deserialize(deserializer).map(Into::into)
    }
}

impl Serialize for LastKnown {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        wire::LastKnown::from(self).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for LastKnown {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        wire::LastKnown::deserialize(deserializer).map(Into::into)
    }
}

impl Serialize for Receipt {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        wire::Receipt::from(self).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Receipt {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        wire::Receipt::deserialize(deserializer).map(Into::into)
    }
}

impl FirstMessage {
    pub fn to_json(&self) -> String {
        to_json(self)
    }

    pub fn from_json(text: &str) -> Result<Self, Unreadable> {
        serde_json::from_str(text).map_err(Unreadable)
    }
}

impl SecondMessage {
    pub fn to_json(&self) -> String {
        to_json(self)
    }

    pub fn from_json(text: &str) -> Result<Self, Unreadable> {
        serde_json::from_str(text).map_err(Unreadable)
    }
}

#[cfg(test)]
mod tests {
    use ep_core::Term;

    use super::*;
    use crate::SecretKey;

    /// Beide Server können verschieden alt sein. Ändert sich diese Form, braucht
    /// das Protokoll eine neue Version.
    #[test]
    fn version_1_keeps_its_form() {
        let key = SecretKey::from_bytes(&[1; 32]);
        let hex = |byte: &str, count| byte.repeat(count);
        let public = "8a88e3dd7409f195fd52db2d3cba5d72ca6709bf1d94121bf3748801b40f6f5c";
        let hello = FirstMessage::Hello {
            versions: vec![1],
            schema: 5,
            server: key.public(),
            nonce: Hex([2; 32]),
        };
        assert_eq!(
            hello.to_json(),
            format!(
                r#"{{"type":"hello","versions":[1],"schema":5,"server":"{public}","nonce":"{}"}}"#,
                hex("02", 32)
            )
        );
        let rows = FirstMessage::Rows {
            table: "accounts".to_owned(),
            rows: vec![Row(vec![
                Cell::Null,
                Cell::Integer(i64::MIN),
                Cell::Text("Kim".to_owned()),
                Cell::Blob(vec![0, 255]),
            ])],
        };
        let text = concat!(
            r#"{"type":"rows","table":"accounts","rows":"#,
            r#"[["null",{"integer":-9223372036854775808},{"text":"Kim"},{"blob":"00ff"}]]}"#
        );
        assert_eq!(rows.to_json(), text);
        let Ok(FirstMessage::Rows { rows: read, .. }) = FirstMessage::from_json(text) else {
            panic!("nicht lesbar");
        };
        assert!(matches!(rows, FirstMessage::Rows { rows, .. } if rows == read));
    }

    #[test]
    fn questions_for_files_keep_their_form() {
        let hash = FileHash(ContentHash::from_bytes([10; 32]));
        let digits = "0a".repeat(32);
        for (message, expected) in [
            (
                FirstMessage::FilesWanted { hashes: vec![hash] },
                format!(r#"{{"type":"files_wanted","hashes":["{digits}"]}}"#),
            ),
            (
                FirstMessage::PartWanted { hash, offset: 7 },
                format!(r#"{{"type":"part_wanted","hash":"{digits}","offset":7}}"#),
            ),
        ] {
            assert_eq!(message.to_json(), expected);
            let read = FirstMessage::from_json(&expected).ok().unwrap();
            assert_eq!(read.to_json(), expected);
        }
    }

    #[test]
    fn answers_survive_the_line() {
        let key = SecretKey::from_bytes(&[1; 32]);
        let server = |byte: u8| MainServer {
            key: ep_core::PublicKey([byte; 32]),
            address: format!("https://s{byte}.example.com"),
        };
        let list = ServerList::from_parts(Term::default(), server(1), Some(server(2))).unwrap();
        let file = FileInfo {
            hash: FileHash(ContentHash::of(b"Rider")),
            size: 5,
        };
        for message in [
            SecondMessage::Ready {
                code: None,
                lists: vec![key.sign_list(list)],
                last: Some(LastKnown {
                    place: ep_core::Place {
                        term: Term::default(),
                        number: 7,
                    },
                    signature: Signature::from_bytes([3; 64]),
                }),
                data_state: Some(Id::from_u128(8)),
            },
            SecondMessage::FilesMissing { files: vec![file] },
            SecondMessage::FileStored { hash: file.hash },
            SecondMessage::FilesFound { files: vec![file] },
            SecondMessage::PartMissing { hash: file.hash },
            SecondMessage::Fault {
                reason: PeerFault::Version,
            },
        ] {
            let read = SecondMessage::from_json(&message.to_json());
            assert_eq!(read.unwrap(), message);
        }
        // Einen Grund aus einer neueren Version versteht auch diese.
        let newer = SecondMessage::from_json(r#"{"type":"fault","reason":"morgen"}"#);
        let reason = PeerFault::Unknown;
        assert_eq!(newer.unwrap(), SecondMessage::Fault { reason });
    }
}
