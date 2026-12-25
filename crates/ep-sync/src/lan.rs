//! Nachrichten zwischen Gerät und temporärem Server nach dem Beitritt.
//!
//! Beide Seiten kennen sich schon, siehe [`crate::join`]. Der PC bestätigt nur
//! vorläufig: Eigene Änderungen bleiben auf jedem Gerät im Postausgang, bis der
//! Hauptserver sie bestätigt.

use ep_core::{FileContent, Id};
use serde::{Deserialize, Serialize};

use crate::{
    Receipt, SignedEntry, SignedLanAccess, Unreadable,
    hex::IdText,
    join::TunnelId,
    message::{to_json, wire},
};

/// Was das Gerät schickt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GuestMessage {
    /// Nummer der letzten Bestätigung des Hauptservers, die das Gerät kennt. Kommt
    /// genau einmal, als Erstes.
    Known(u64),
    /// Eigene Änderungen aus dem Postausgang.
    Own(Vec<SignedEntry>),
    /// Endgültige Bestätigungen, die dem PC fehlen, auch zu Einträgen anderer. Er
    /// prüft daran die Unterschrift des Hauptservers.
    Confirmed(Vec<Receipt>),
    /// Erst, wenn der PC selbst eine [`PcMessage::Bridge`] geschickt hat.
    Bridge(BridgeReport),
    /// Eigene Direktnachrichten, verschlossen. Wie alles zu Umschlägen erst ab
    /// [`crate::join::DIRECT_MESSAGES_VERSION`].
    Sealed(Vec<Sealed>),
    /// Ein Teil der eigenen Dateiliste für ein Projekt. Mit `is_last` ist sie vollständig.
    /// Ohne sie bekommt das Gerät keine Änderungen an Dateien, und der PC nimmt keine von
    /// ihm an. Erst ab [`crate::join::FILE_CHANGES_VERSION`].
    FileList {
        part: SignedLanAccess,
        is_last: bool,
    },
    /// Diese Umschläge sind angekommen.
    Received(Vec<EnvelopeId>),
    /// Lebenszeichen.
    Ping,
}

/// Eine Direktnachricht oder ihre Löschung. Welches von beidem, sieht der PC nicht.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sealed {
    #[serde(with = "id_text")]
    pub change: Id,
    /// Das Konto, an das sie geht.
    #[serde(with = "id_text")]
    pub to: Id,
    pub parts: Vec<SealedPart>,
    /// Was der PC zu verschlüsselten Dateien der Nachricht wissen muss. Erst ab
    /// [`crate::join::DIRECT_FILES_VERSION`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files: Option<SealedFiles>,
}

/// Die verschlüsselten Dateien zu einer Nachricht. Vorher muss sie das Gerät zum PC gebracht
/// haben, siehe [`crate::lan_transfer`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SealedFiles {
    #[serde(with = "contents_text")]
    pub contents: Vec<FileContent>,
    /// [`EntryDigest`](crate::EntryDigest) des Eintrags. Denselben nennt der Hauptserver dem
    /// PC, sobald er die Nachricht hat. Dann kann der PC die Dateien löschen.
    #[serde(with = "bytes_text")]
    pub entry: [u8; 32],
}

/// Der Umschlag für ein Gerät.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SealedPart {
    #[serde(with = "id_text")]
    pub device: Id,
    #[serde(with = "bytes_text")]
    pub content: Vec<u8>,
}

/// Ein Umschlag auf dem Weg zu seinem Gerät. Den Absender hat der PC eingetragen.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Envelope {
    pub id: EnvelopeId,
    #[serde(with = "id_text")]
    pub from: Id,
    #[serde(with = "id_text")]
    pub to: Id,
    #[serde(with = "bytes_text")]
    pub content: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvelopeId {
    #[serde(with = "id_text")]
    pub change: Id,
    #[serde(with = "id_text")]
    pub from_device: Id,
}

mod bytes_text {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use crate::hex::Hex;

    pub fn serialize<S: Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        Hex(bytes).serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>, T>(source: D) -> Result<T, D::Error>
    where
        Hex<T>: Deserialize<'de>,
    {
        Hex::<T>::deserialize(source).map(|bytes| bytes.0)
    }
}

mod contents_text {
    use ep_core::FileContent;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use crate::hex::Hex;

    #[derive(Serialize, Deserialize)]
    struct Text {
        hash: Hex<[u8; 32]>,
        size: u64,
    }

    pub fn serialize<S: Serializer>(all: &[FileContent], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(all.iter().map(|one| Text {
            hash: Hex(one.hash),
            size: one.size,
        }))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(source: D) -> Result<Vec<FileContent>, D::Error> {
        let all = Vec::<Text>::deserialize(source)?.into_iter();
        let all = all.map(|one| FileContent {
            hash: one.hash.0,
            size: one.size,
        });
        Ok(all.collect())
    }
}

/// Was ein Gerät dem PC über die Brücke meldet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BridgeReport {
    /// Erreicht das Gerät selbst einen Hauptserver, und erlaubt die Person dort das
    /// Weiterleiten?
    Ready(bool),
    /// Unter der bestellten Adresse antwortet niemand, oder sie gehört keinem
    /// Hauptserver.
    Failed(TunnelId),
    /// Alle Tempshares, die das Gerät über die Brücke online anbieten möchte. Ersetzt die
    /// vorige Liste. Erst, wenn der PC [`BridgeOrder::Online`] geschickt hat.
    Wishes(Vec<Wish>),
    /// Alle Antworten der Person an der Brücke auf [`BridgeOrder::Wishes`].
    Answers(Vec<WishAnswer>),
}

/// Ein Tempshare, der über die Brücke online gehen soll. Namen und Link der Dateien
/// gehen die Brücke nichts an.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Wish {
    #[serde(with = "id_text")]
    pub id: Id,
    pub files: u32,
    /// Alle Dateien zusammen, in Bytes.
    pub size: u64,
}

/// Von welchem Gerät ein Wunsch kommt. Das weiß der PC aus dem geprüften Ausweis.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WishOf {
    #[serde(with = "id_text")]
    pub device: Id,
    /// Name der Person.
    pub name: String,
    pub wish: Wish,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WishAnswer {
    #[serde(with = "id_text")]
    pub id: Id,
    pub allowed: bool,
}

mod id_text {
    use ep_core::Id;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use crate::hex::IdText;

    pub fn serialize<S: Serializer>(id: &Id, serializer: S) -> Result<S::Ok, S::Error> {
        IdText(*id).serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Id, D::Error> {
        IdText::deserialize(deserializer).map(|text| text.0)
    }
}

/// Was der PC einem Gerät über die Brücke sagt. Nur an Geräte ab Version 2, siehe
/// [`crate::join::VERSIONS`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BridgeOrder {
    /// Wem das Gerät gehört, das gerade weiterleitet. `None`, wenn es keins gibt.
    Through(Option<String>),
    /// Verbinde dich mit diesem Hauptserver und melde dich dann mit
    /// [`Purpose::Carry`](crate::join::Purpose::Carry).
    Open { tunnel: TunnelId, server: String },
    /// Ab Version 3, auch gleich nach dem Beitritt. Wem das Gerät gehört, über das
    /// Tempshares online gehen können, und was die Person dort zu den eigenen Wünschen
    /// gesagt hat. Was fehlt, ist noch nicht entschieden.
    Online {
        through: Option<String>,
        answers: Vec<WishAnswer>,
    },
    /// Alle Wünsche, über die die Person an diesem Gerät entscheidet. Leer, sobald es
    /// nicht mehr die Brücke dafür ist. Erst ab Version 3.
    Wishes(Vec<WishOf>),
    /// Wie [`Self::Open`], für die Tempshares von `device`. Erst ab Version 3.
    OpenToShare {
        tunnel: TunnelId,
        server: String,
        #[serde(with = "id_text")]
        device: Id,
    },
    /// Leitet gerade ein anderes Gerät auch kleine Dateien weiter? Erst ab Version 4.
    SmallFiles(bool),
    /// Wie [`Self::Open`], für kleine Dateien. Sie warten, solange der Abgleich etwas zu
    /// sagen hat. Erst ab Version 4.
    OpenForFiles { tunnel: TunnelId, server: String },
}

/// Was der temporäre Server schickt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PcMessage {
    /// Wie [`GuestMessage::Known`].
    Known(u64),
    /// Änderungen, die dem Gerät fehlen können. Geprüft hat sie der PC.
    Changes(Vec<SignedEntry>),
    /// Antwort auf [`GuestMessage::Own`] und [`GuestMessage::Sealed`], mit den Kennungen
    /// der Änderungen.
    Answers(Vec<(Id, Taken)>),
    Envelopes(Vec<Envelope>),
    Bridge(BridgeOrder),
    Ping,
}

/// Was der PC mit einer Änderung getan hat. Endgültig ist nichts davon.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Taken {
    /// Dauerhaft gespeichert. Die anderen bekommen sie.
    Saved,
    /// Laut Ausweis fehlt der Person dafür das Recht.
    MissingPermission,
    /// Das Projekt gibt es hier nicht, es geht um eine offene Direktnachricht oder um eine
    /// Datei, die das Gerät laut seiner Liste nicht sieht, oder es warten schon zu viele
    /// Umschläge.
    NotShared,
    /// Im Chat lässt sich nur Neues schreiben oder etwas Eigenes löschen.
    NotAllowed,
    /// Unter dieser Kennung ist schon etwas anderes gespeichert.
    DuplicateId,
    /// Von einer neueren Version.
    #[serde(other)]
    Unknown,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum GuestText {
    Known {
        number: u64,
    },
    Own {
        entries: Vec<wire::SignedEntry>,
    },
    Confirmed {
        receipts: Vec<wire::Receipt>,
    },
    Bridge {
        report: BridgeReport,
    },
    Sealed {
        messages: Vec<Sealed>,
    },
    FileList {
        part: SignedLanAccess,
        is_last: bool,
    },
    Received {
        envelopes: Vec<EnvelopeId>,
    },
    Ping,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum PcText {
    Known { number: u64 },
    Changes { entries: Vec<wire::SignedEntry> },
    Answers { answers: Vec<AnswerText> },
    Envelopes { envelopes: Vec<Envelope> },
    Bridge { order: BridgeOrder },
    Ping,
}

#[derive(Serialize, Deserialize)]
struct AnswerText {
    change: IdText,
    result: Taken,
}

impl GuestMessage {
    pub fn to_json(&self) -> String {
        to_json(&match self {
            Self::Known(number) => GuestText::Known { number: *number },
            Self::Own(entries) => GuestText::Own {
                entries: entries.iter().map(Into::into).collect(),
            },
            Self::Confirmed(receipts) => GuestText::Confirmed {
                receipts: receipts.iter().map(Into::into).collect(),
            },
            Self::Bridge(report) => GuestText::Bridge {
                report: report.clone(),
            },
            Self::Sealed(messages) => GuestText::Sealed {
                messages: messages.clone(),
            },
            Self::FileList { part, is_last } => GuestText::FileList {
                part: part.clone(),
                is_last: *is_last,
            },
            Self::Received(envelopes) => GuestText::Received {
                envelopes: envelopes.clone(),
            },
            Self::Ping => GuestText::Ping,
        })
    }

    pub fn from_json(text: &[u8]) -> Result<Self, Unreadable> {
        Ok(match serde_json::from_slice(text).map_err(Unreadable)? {
            GuestText::Known { number } => Self::Known(number),
            GuestText::Own { entries } => Self::Own(entries.into_iter().map(Into::into).collect()),
            GuestText::Confirmed { receipts } => {
                Self::Confirmed(receipts.into_iter().map(Into::into).collect())
            }
            GuestText::Bridge { report } => Self::Bridge(report),
            GuestText::Sealed { messages } => Self::Sealed(messages),
            GuestText::FileList { part, is_last } => Self::FileList { part, is_last },
            GuestText::Received { envelopes } => Self::Received(envelopes),
            GuestText::Ping => Self::Ping,
        })
    }
}

impl PcMessage {
    pub fn to_json(&self) -> String {
        to_json(&match self {
            Self::Known(number) => PcText::Known { number: *number },
            Self::Changes(entries) => PcText::Changes {
                entries: entries.iter().map(Into::into).collect(),
            },
            Self::Answers(answers) => PcText::Answers {
                answers: answers
                    .iter()
                    .map(|(change, result)| AnswerText {
                        change: IdText(*change),
                        result: *result,
                    })
                    .collect(),
            },
            Self::Bridge(order) => PcText::Bridge {
                order: order.clone(),
            },
            Self::Envelopes(envelopes) => PcText::Envelopes {
                envelopes: envelopes.clone(),
            },
            Self::Ping => PcText::Ping,
        })
    }

    pub fn from_json(text: &[u8]) -> Result<Self, Unreadable> {
        Ok(match serde_json::from_slice(text).map_err(Unreadable)? {
            PcText::Known { number } => Self::Known(number),
            PcText::Changes { entries } => {
                Self::Changes(entries.into_iter().map(Into::into).collect())
            }
            PcText::Answers { answers } => Self::Answers(
                answers
                    .into_iter()
                    .map(|answer| (answer.change.0, answer.result))
                    .collect(),
            ),
            PcText::Bridge { order } => Self::Bridge(order),
            PcText::Envelopes { envelopes } => Self::Envelopes(envelopes),
            PcText::Ping => Self::Ping,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn form_of_the_messages_does_not_change() {
        let id = "0000000000000000000000000000000a";
        let wish = Wish {
            id: Id::from_u128(10),
            files: 2,
            size: 5_000_000_000,
        };
        let wish_json = format!(r#"{{"id":"{id}","files":2,"size":5000000000}}"#);
        let allowed = WishAnswer {
            id: Id::from_u128(10),
            allowed: true,
        };
        let allowed_json = format!(r#"{{"id":"{id}","allowed":true}}"#);
        let sealed = |files| {
            GuestMessage::Sealed(vec![Sealed {
                change: Id::from_u128(10),
                to: Id::from_u128(10),
                parts: Vec::new(),
                files,
            }])
        };
        for (message, json) in [
            (
                GuestMessage::Known(7),
                r#"{"type":"known","number":7}"#.to_owned(),
            ),
            (
                GuestMessage::Own(vec![]),
                r#"{"type":"own","entries":[]}"#.to_owned(),
            ),
            (
                GuestMessage::Confirmed(vec![]),
                r#"{"type":"confirmed","receipts":[]}"#.to_owned(),
            ),
            (
                GuestMessage::Bridge(BridgeReport::Ready(true)),
                r#"{"type":"bridge","report":{"ready":true}}"#.to_owned(),
            ),
            (
                GuestMessage::Bridge(BridgeReport::Failed(TunnelId::new(Id::from_u128(10)))),
                format!(r#"{{"type":"bridge","report":{{"failed":"{id}"}}}}"#),
            ),
            (
                GuestMessage::Bridge(BridgeReport::Wishes(vec![wish])),
                format!(r#"{{"type":"bridge","report":{{"wishes":[{wish_json}]}}}}"#),
            ),
            (
                GuestMessage::Bridge(BridgeReport::Answers(vec![allowed])),
                format!(r#"{{"type":"bridge","report":{{"answers":[{allowed_json}]}}}}"#),
            ),
            (
                GuestMessage::FileList {
                    part: SignedLanAccess {
                        content: "{}".to_owned(),
                        signature: ep_core::Signature::from_bytes([0xab]),
                    },
                    is_last: true,
                },
                r#"{"type":"file_list","part":{"content":"{}","signature":"ab"},"is_last":true}"#
                    .to_owned(),
            ),
            (
                sealed(None),
                format!(
                    r#"{{"type":"sealed","messages":[{{"change":"{id}","to":"{id}","parts":[]}}]}}"#
                ),
            ),
            (
                sealed(Some(SealedFiles {
                    contents: vec![FileContent {
                        hash: [0xab; 32],
                        size: 21,
                    }],
                    entry: [0xcd; 32],
                })),
                format!(
                    r#"{{"type":"sealed","messages":[{{"change":"{id}","to":"{id}","parts":[],"files":{{"contents":[{{"hash":"{}","size":21}}],"entry":"{}"}}}}]}}"#,
                    "ab".repeat(32),
                    "cd".repeat(32),
                ),
            ),
            (GuestMessage::Ping, r#"{"type":"ping"}"#.to_owned()),
        ] {
            assert_eq!(message.to_json(), json);
            assert_eq!(GuestMessage::from_json(json.as_bytes()).unwrap(), message);
        }
        let answer = |result| PcMessage::Answers(vec![(Id::from_u128(10), result)]);
        let answer_json = |result| {
            format!(r#"{{"type":"answers","answers":[{{"change":"{id}","result":"{result}"}}]}}"#)
        };
        for (message, json) in [
            (
                PcMessage::Known(7),
                r#"{"type":"known","number":7}"#.to_owned(),
            ),
            (
                PcMessage::Changes(vec![]),
                r#"{"type":"changes","entries":[]}"#.to_owned(),
            ),
            (answer(Taken::Saved), answer_json("saved")),
            (
                answer(Taken::MissingPermission),
                answer_json("missing_permission"),
            ),
            (answer(Taken::NotShared), answer_json("not_shared")),
            (answer(Taken::NotAllowed), answer_json("not_allowed")),
            (answer(Taken::DuplicateId), answer_json("duplicate_id")),
            (
                PcMessage::Bridge(BridgeOrder::Through(Some("Alex".to_owned()))),
                r#"{"type":"bridge","order":{"through":"Alex"}}"#.to_owned(),
            ),
            (
                PcMessage::Bridge(BridgeOrder::Open {
                    tunnel: TunnelId::new(Id::from_u128(10)),
                    server: "https://planer.example.com".to_owned(),
                }),
                format!(
                    r#"{{"type":"bridge","order":{{"open":{{"tunnel":"{id}","server":"https://planer.example.com"}}}}}}"#
                ),
            ),
            (
                PcMessage::Bridge(BridgeOrder::Online {
                    through: Some("Alex".to_owned()),
                    answers: vec![allowed],
                }),
                format!(
                    r#"{{"type":"bridge","order":{{"online":{{"through":"Alex","answers":[{allowed_json}]}}}}}}"#
                ),
            ),
            (
                PcMessage::Bridge(BridgeOrder::Wishes(vec![WishOf {
                    device: Id::from_u128(10),
                    name: "Zoe".to_owned(),
                    wish,
                }])),
                format!(
                    r#"{{"type":"bridge","order":{{"wishes":[{{"device":"{id}","name":"Zoe","wish":{wish_json}}}]}}}}"#
                ),
            ),
            (
                PcMessage::Bridge(BridgeOrder::OpenToShare {
                    tunnel: TunnelId::new(Id::from_u128(10)),
                    server: "https://planer.example.com".to_owned(),
                    device: Id::from_u128(10),
                }),
                format!(
                    r#"{{"type":"bridge","order":{{"open_to_share":{{"tunnel":"{id}","server":"https://planer.example.com","device":"{id}"}}}}}}"#
                ),
            ),
            (
                PcMessage::Bridge(BridgeOrder::SmallFiles(true)),
                r#"{"type":"bridge","order":{"small_files":true}}"#.to_owned(),
            ),
            (
                PcMessage::Bridge(BridgeOrder::OpenForFiles {
                    tunnel: TunnelId::new(Id::from_u128(10)),
                    server: "https://planer.example.com".to_owned(),
                }),
                format!(
                    r#"{{"type":"bridge","order":{{"open_for_files":{{"tunnel":"{id}","server":"https://planer.example.com"}}}}}}"#
                ),
            ),
            (PcMessage::Ping, r#"{"type":"ping"}"#.to_owned()),
        ] {
            assert_eq!(message.to_json(), json);
            assert_eq!(PcMessage::from_json(json.as_bytes()).unwrap(), message);
        }
        let newer = answer_json("come_back_later");
        let newer = PcMessage::from_json(newer.as_bytes()).unwrap();
        assert_eq!(newer, answer(Taken::Unknown));
    }
}
