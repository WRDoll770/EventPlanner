//! Nachrichten zwischen den Hauptservern, als JSON über einen WebSocket.

use ep_core::{Id, Signature, SignedServerList, WallTime};
use ep_store::{Cell, ContentHash, InterimAccounts, StartedSession};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::{CodeProof, PeerFault};
use crate::{
    DataState, LastKnown, PublicKey, Receipt, RefusalReceipt, SignedEntry, Unreadable,
    hex::{Hex, IdText},
    message::{to_json, wire},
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
        #[serde(with = "wire::server_lists")]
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
    /// Antwort auf [`SecondMessage::Interim`]. Alles daraus ist gespeichert oder
    /// abgelehnt. Eine Kopie bis zur Bestätigung `newest` und dem Stand `revision`
    /// der Konten enthält es.
    InterimStored { newest: u64, revision: i64 },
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
        #[serde(with = "wire::server_lists")]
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
    /// Was Server 2 angenommen hat, während er für Server 1 eingesprungen ist.
    Interim {
        entries: Vec<InterimEntry>,
        /// Kommt nur, wenn mit `entries` alles Bisherige da ist. Eine Sperre gilt
        /// erst für das, was danach kam.
        #[serde(with = "interim_accounts")]
        accounts: Option<InterimAccounts>,
    },
    /// Alles aus der Zeit vor dieser Verbindung ist zurückgegeben, auch Sperren.
    /// Kommt einmal je Verbindung, ohne Zwischenstand sofort.
    InterimComplete,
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

/// Ein vorläufig bestätigter Eintrag mit dem Schlüssel des Geräts, von dem er
/// stammt. Server 1 kennt es vielleicht noch nicht.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterimEntry {
    pub device: PublicKey,
    pub signed: SignedEntry,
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

#[derive(Serialize, Deserialize)]
struct AccountsText {
    started: Vec<StartedText>,
    extended: Vec<(Hex<[u8; 32]>, u64)>,
    ended: Vec<Hex<[u8; 32]>>,
    blocked: Vec<IdText>,
}

#[derive(Serialize, Deserialize)]
struct StartedText {
    token: Hex<[u8; 32]>,
    account: IdText,
    expires_at: u64,
    password: FileHash,
}

impl From<&InterimAccounts> for AccountsText {
    fn from(accounts: &InterimAccounts) -> Self {
        let started = accounts.started.iter().map(|session| StartedText {
            token: Hex(session.token),
            account: IdText(session.account),
            expires_at: session.expires_at.as_unix_millis(),
            password: FileHash(session.password),
        });
        let extended = accounts.extended.iter();
        Self {
            started: started.collect(),
            extended: extended
                .map(|(token, end)| (Hex(*token), end.as_unix_millis()))
                .collect(),
            ended: accounts.ended.iter().copied().map(Hex).collect(),
            blocked: accounts.blocked.iter().copied().map(IdText).collect(),
        }
    }
}

impl From<AccountsText> for InterimAccounts {
    fn from(text: AccountsText) -> Self {
        let started = text.started.into_iter().map(|session| StartedSession {
            token: session.token.0,
            account: session.account.0,
            expires_at: WallTime::from_unix_millis(session.expires_at),
            password: session.password.0,
        });
        let extended = text.extended.into_iter();
        Self {
            started: started.collect(),
            extended: extended
                .map(|(token, end)| (token.0, WallTime::from_unix_millis(end)))
                .collect(),
            ended: text.ended.into_iter().map(|token| token.0).collect(),
            blocked: text.blocked.into_iter().map(|id| id.0).collect(),
        }
    }
}

mod interim_accounts {
    use super::*;

    pub fn serialize<S: Serializer>(
        accounts: &Option<InterimAccounts>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let text = accounts.as_ref().map(AccountsText::from);
        text.serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<InterimAccounts>, D::Error> {
        Ok(Option::<AccountsText>::deserialize(deserializer)?.map(Into::into))
    }
}

// Diese sehen hier genauso aus wie in den Nachrichten der Geräte.

impl Serialize for SignedEntry {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        wire::SignedEntry::from(self).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for SignedEntry {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        wire::SignedEntry::deserialize(deserializer).map(Into::into)
    }
}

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
    use ep_core::{MainServer, ServerList, Term};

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
    fn interim_accounts_survive_the_line() {
        let accounts = InterimAccounts {
            started: vec![StartedSession {
                token: [1; 32],
                account: Id::from_u128(2),
                expires_at: WallTime::from_unix_millis(3),
                password: ContentHash::from_bytes([4; 32]),
            }],
            extended: vec![([5; 32], WallTime::from_unix_millis(6))],
            ended: vec![[7; 32]],
            blocked: vec![Id::from_u128(8)],
        };
        for accounts in [None, Some(accounts)] {
            let message = SecondMessage::Interim {
                entries: Vec::new(),
                accounts,
            };
            let read = SecondMessage::from_json(&message.to_json());
            assert_eq!(read.unwrap(), message);
        }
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
