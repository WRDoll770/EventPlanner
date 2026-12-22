//! Nachrichten beim Beitritt zum temporären Server im lokalen Netz.
//!
//! Sie laufen über eine Verbindung, bei der beide Seiten ihren Schlüssel schon
//! bewiesen haben, siehe `ep-discovery`. Nach [`Answer::Accepted`] gehört die
//! Verbindung dem Abgleich.

use serde::{Deserialize, Serialize};

use crate::{SignedPass, Unreadable, message::to_json};

/// Diese Versionen versteht das Programm, die neueste zuletzt.
pub const VERSIONS: &[u32] = &[1];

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
    },
    /// Das Gerät darf noch einmal anfragen.
    Rejected,
    Blocked,
    /// Das Gerät ist nicht angenommen und hat auch nicht angefragt.
    NotAsked,
    /// Keine gemeinsame Version.
    Version,
    /// Der Ausweis ist ungültig oder stammt von einem anderen Hauptserver.
    BadPass,
    PassExpired,
    /// Von einer neueren Version.
    #[serde(other)]
    Unknown,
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
        };
        let json = r#"{"versions":[1],"pass":{"content":"{}","signature":"abcd"},"ask":true}"#;
        assert_eq!(hello.to_json(), json);
        assert_eq!(Hello::from_json(json.as_bytes()).unwrap(), hello);

        for (answer, json) in [
            (Answer::Waiting, r#"{"answer":"waiting"}"#),
            (
                Answer::Accepted { version: 1 },
                r#"{"answer":"accepted","version":1}"#,
            ),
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
