//! Nachrichten beim Beitritt zum temporären Server im lokalen Netz.
//!
//! Sie laufen über eine Verbindung, bei der beide Seiten ihren Schlüssel schon
//! bewiesen haben, siehe `ep-discovery`. Nach [`Answer::Accepted`] gehört die
//! Verbindung dem Abgleich oder dem Teilen, siehe [`Purpose`].

use ep_core::Id;
use serde::{Deserialize, Serialize};

use crate::{SignedPass, Unreadable, hex::IdText, message::to_json};

/// Diese Versionen versteht das Programm, die neueste zuletzt.
///
/// - 2: [`Purpose`] und die Nachrichten zur Brücke in [`crate::lan`]
/// - 3: Tempshares über die Brücke
/// - 4: kleine Dateien über die Brücke
/// - 5: Chat der Projekte. Ältere übergehen die Nachrichten daraus, darum schadet es
///   nicht, sie ihnen trotzdem zu schicken.
/// - 6: Material und Wiki. Auch das übergehen ältere.
/// - 7: verschlossene Direktnachrichten. Die Nachrichten dazu gehen nur an Gegenüber, die
///   sie kennen.
/// - 8: Dateien der Projekte, siehe [`Purpose::Files`]
/// - 9: neue und geänderte Dateien. Die Nachrichten dazu gehen nur an Gegenüber, die sie
///   kennen.
/// - 10: Dateien und Sprachnachrichten im Chat der Projekte
/// - 11: Dateien und Sprachnachrichten in Direktnachrichten, verschlüsselt
/// - 12: GDTF-Ablage und Plugins mit ihren neuen Dateien. Ältere übergehen die Änderungen
///   daran.
pub const VERSIONS: &[u32] = &[
    1,
    2,
    3,
    4,
    CHAT_VERSION,
    MATERIAL_AND_WIKI_VERSION,
    DIRECT_MESSAGES_VERSION,
    FILES_VERSION,
    FILE_CHANGES_VERSION,
    CHAT_FILES_VERSION,
    DIRECT_FILES_VERSION,
    LIBRARIES_VERSION,
];
/// Ab dieser Version gibt der PC auch den Chat der Projekte weiter.
pub const CHAT_VERSION: u32 = 5;
/// Ab dieser Version gibt der PC auch Material und Wiki weiter.
pub const MATERIAL_AND_WIKI_VERSION: u32 = 6;
/// Ab dieser Version gibt der PC auch verschlossene Direktnachrichten weiter.
pub const DIRECT_MESSAGES_VERSION: u32 = 7;
/// Ab dieser Version gibt der PC auch die Dateien der Projekte heraus.
pub const FILES_VERSION: u32 = 8;
/// Ab dieser Version nimmt der PC auch neue Dateien und Änderungen an Dateien an.
pub const FILE_CHANGES_VERSION: u32 = 9;
/// Ab dieser Version nimmt der PC auch Dateien und Sprachnachrichten im Chat der Projekte an.
pub const CHAT_FILES_VERSION: u32 = 10;
/// Ab dieser Version nimmt der PC auch verschlüsselte Dateien zu Direktnachrichten an.
pub const DIRECT_FILES_VERSION: u32 = 11;
/// Ab dieser Version gibt der PC auch GDTF-Ablage und Plugins weiter und nimmt neue Dateien
/// dafür an.
pub const LIBRARIES_VERSION: u32 = 12;
/// Ein älterer PC hielte eine Verbindung zum Teilen für einen Abgleich. Deshalb nennt
/// das Gerät dafür nur diese Versionen.
pub const SHARE_VERSIONS: &[u32] = &[
    2,
    3,
    4,
    CHAT_VERSION,
    MATERIAL_AND_WIKI_VERSION,
    DIRECT_MESSAGES_VERSION,
    FILES_VERSION,
    FILE_CHANGES_VERSION,
    CHAT_FILES_VERSION,
    DIRECT_FILES_VERSION,
    LIBRARIES_VERSION,
];

/// So groß darf eine Nachricht höchstens sein. Der Ausweis nennt alle Projekte des
/// temporären Servers, davon passen einige Tausend hinein.
pub const MAX_MESSAGE: usize = 256 * 1024;

/// Erste und einzige Nachricht des Geräts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    pub versions: Vec<u32>,
    pub pass: SignedPass,
    /// Möchte die Person beitreten? Sonst kommt das Gerät nur herein, wenn es schon
    /// angenommen ist oder seine Anfrage noch offen ist.
    pub ask: bool,
    /// Ältere Programme kennen nur den Abgleich und lassen das weg. Für die Brücke
    /// ist eine Verbindung nur, wenn der PC schon Nachrichten dazu geschickt hat.
    #[serde(default, skip_serializing_if = "Purpose::is_sync")]
    pub purpose: Purpose,
}

/// Wofür die Verbindung nach der Annahme da ist.
///
/// Dateien laufen getrennt vom Abgleich, sonst hielten sie ihn auf. Bei
/// [`Purpose::Reach`], [`Purpose::ReachToShare`], [`Purpose::ReachForFiles`] und
/// [`Purpose::Carry`] laufen nur noch Bytes durch. Der PC gibt sie unverändert weiter.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Purpose {
    /// Abgleich mit dem PC.
    #[default]
    Sync,
    /// Wie [`Purpose::Sync`], von einem Gerät, das selbst einen Hauptserver erreicht und
    /// andere darüber weiterleiten möchte.
    Help,
    /// Danach folgt ein WebSocket mit den Nachrichten aus [`crate::temp_share`].
    TempShare,
    /// Das Gerät lädt Dateien der Projekte, siehe `lan_transfer`. Erst ab
    /// [`FILES_VERSION`].
    Files,
    /// Das Gerät möchte über eine Brücke zu dem Hauptserver mit dieser Adresse.
    Reach(String),
    /// Ebenso, aber für Tempshares. Die Person an der Brücke hat zugestimmt, und der
    /// Abgleich geht dort vor. Erst ab Version 3.
    ReachToShare(String),
    /// Ebenso, aber für kleine Dateien. Nur, solange der PC das mit
    /// [`BridgeOrder::SmallFiles`](crate::lan::BridgeOrder::SmallFiles) anbietet.
    ReachForFiles(String),
    /// Das Gerät ist die Brücke und hat die bestellte Verbindung geöffnet.
    Carry(TunnelId),
    /// Von einer neueren Version.
    #[serde(other)]
    Unknown,
}

impl Purpose {
    fn is_sync(&self) -> bool {
        *self == Self::Sync
    }
}

/// Kennung einer Verbindung über die Brücke. Der PC würfelt sie aus.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TunnelId(IdText);

impl TunnelId {
    pub const fn new(id: Id) -> Self {
        Self(IdText(id))
    }
}

/// Was der temporäre Server antwortet. Auf [`Answer::Waiting`] folgen weitere, nach
/// allen anderen ist der Beitritt entschieden.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "answer")]
pub enum Answer {
    /// Der lokale Admin hat noch nicht entschieden. Kommt immer wieder, damit beide
    /// Seiten eine abgerissene Verbindung bemerken.
    Waiting,
    Accepted {
        version: u32,
        /// Der PC erreicht selbst einen Hauptserver und reicht nur dorthin weiter. Er
        /// ist also gerade kein temporärer Server.
        #[serde(default, skip_serializing_if = "is_false")]
        is_gateway: bool,
    },
    /// Das Gerät darf noch einmal anfragen.
    Rejected,
    Blocked,
    /// Das Gerät ist nicht angenommen und hat auch nicht angefragt.
    NotAsked,
    /// Der PC erreicht selbst einen Hauptserver. Dafür braucht er das Gerät nicht.
    NotNeeded,
    /// Keine gemeinsame Version.
    Version,
    /// Der Ausweis ist ungültig oder stammt von einem anderen Hauptserver.
    BadPass,
    PassExpired,
    /// Von einer neueren Version.
    #[serde(other)]
    Unknown,
}

fn is_false(value: &bool) -> bool {
    !value
}

impl Hello {
    pub fn to_json(&self) -> String {
        to_json(self)
    }

    pub fn from_json(text: &[u8]) -> Result<Self, Unreadable> {
        serde_json::from_slice(text).map_err(Unreadable)
    }
}

impl Answer {
    pub fn to_json(self) -> String {
        to_json(&self)
    }

    pub fn from_json(text: &[u8]) -> Result<Self, Unreadable> {
        serde_json::from_slice(text).map_err(Unreadable)
    }
}

#[cfg(test)]
mod tests {
    use ep_core::Signature;

    use super::*;

    #[test]
    fn form_of_the_messages_does_not_change() {
        let hello = Hello {
            versions: vec![1],
            pass: SignedPass {
                content: "{}".to_owned(),
                signature: Signature::from_bytes([0xab, 0xcd]),
            },
            ask: true,
            purpose: Purpose::Sync,
        };
        let json = r#"{"versions":[1],"pass":{"content":"{}","signature":"abcd"},"ask":true}"#;
        assert_eq!(hello.to_json(), json);
        assert_eq!(Hello::from_json(json.as_bytes()).unwrap(), hello);
        let hello = Hello {
            purpose: Purpose::TempShare,
            ..hello
        };
        let json = json.replace("true}", r#"true,"purpose":"temp_share"}"#);
        assert_eq!(hello.to_json(), json);
        assert_eq!(Hello::from_json(json.as_bytes()).unwrap(), hello);
        let newer = json.replace("temp_share", "video");
        let newer = Hello::from_json(newer.as_bytes()).unwrap();
        assert_eq!(newer.purpose, Purpose::Unknown);

        let tunnel = TunnelId::new(Id::from_u128(10));
        let server = "https://planer.example.com".to_owned();
        for (purpose, json) in [
            (Purpose::Help, r#""help""#),
            (Purpose::Files, r#""files""#),
            (
                Purpose::Reach(server.clone()),
                r#"{"reach":"https://planer.example.com"}"#,
            ),
            (
                Purpose::ReachToShare(server.clone()),
                r#"{"reach_to_share":"https://planer.example.com"}"#,
            ),
            (
                Purpose::ReachForFiles(server),
                r#"{"reach_for_files":"https://planer.example.com"}"#,
            ),
            (
                Purpose::Carry(tunnel),
                r#"{"carry":"0000000000000000000000000000000a"}"#,
            ),
        ] {
            let hello = Hello {
                purpose,
                ..hello.clone()
            };
            let text = hello.to_json();
            assert!(text.ends_with(&format!(r#""ask":true,"purpose":{json}}}"#)));
            assert_eq!(Hello::from_json(text.as_bytes()).unwrap(), hello);
        }

        for (answer, json) in [
            (Answer::Waiting, r#"{"answer":"waiting"}"#),
            (
                Answer::Accepted {
                    version: 1,
                    is_gateway: false,
                },
                r#"{"answer":"accepted","version":1}"#,
            ),
            (
                Answer::Accepted {
                    version: 2,
                    is_gateway: true,
                },
                r#"{"answer":"accepted","version":2,"is_gateway":true}"#,
            ),
            (Answer::NotNeeded, r#"{"answer":"not_needed"}"#),
            (Answer::Rejected, r#"{"answer":"rejected"}"#),
            (Answer::Blocked, r#"{"answer":"blocked"}"#),
            (Answer::NotAsked, r#"{"answer":"not_asked"}"#),
            (Answer::Version, r#"{"answer":"version"}"#),
            (Answer::BadPass, r#"{"answer":"bad_pass"}"#),
            (Answer::PassExpired, r#"{"answer":"pass_expired"}"#),
        ] {
            assert_eq!(answer.to_json(), json);
            assert_eq!(Answer::from_json(json.as_bytes()).unwrap(), answer);
        }
    }

    #[test]
    fn answers_of_a_newer_version_are_unknown() {
        let newer = br#"{"answer":"come_back_later","minutes":5}"#;
        assert_eq!(Answer::from_json(newer).unwrap(), Answer::Unknown);
        assert!(Answer::from_json(b"[]").is_err());
    }
}
