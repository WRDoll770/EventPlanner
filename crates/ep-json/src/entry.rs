//! Übersetzt Änderungen und Entscheidungen in Text und zurück.
//!
//! Die Namen hier stehen in vorhandenen Datenbanken. Wer sie ändert, muss alte
//! Einträge weiter lesen können.

use ep_core::{
    Action, Change, ChangeContent, Choice, Decision, Field, Id, ObjectRef, Permission, Place,
    Refusal, Scope, Signature, Term, Timestamp, Value, WallTime,
};
use serde::{Deserialize, Serialize};

/// Eine Änderung mit ihrem Platz im Postausgang.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub change: Change,
    /// Hat der Hauptserver sie dauerhaft gespeichert? Sonst liegt sie im
    /// Postausgang.
    pub confirmed: bool,
    /// Durfte die Person beim Schreiben Konflikte entscheiden? Das legt der
    /// Hauptserver beim Bestätigen fest.
    pub may_resolve: bool,
    pub state: SyncState,
    /// Fehlt bei allem, was gespeichert wurde, bevor es dieses Feld gab.
    pub receipt: Option<ServerReceipt>,
}

/// Womit der Hauptserver einen Eintrag bestätigt hat.
///
/// Zusammen mit dem Eintrag ergibt das die vollständige Bestätigung. Fehlt der
/// Eintrag dem Server nach dem Einspielen eines Backups, nimmt er ihn nur damit
/// wieder auf.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerReceipt {
    pub place: Place,
    pub signature: Signature,
    /// Steht da, solange offen ist, ob der Server den Eintrag noch kennt. Die
    /// Zahl zählt, wie oft der Abgleich schon von vorn begonnen hat.
    pub returning: Option<u32>,
}

/// Was der Abgleich zu einem eigenen Eintrag festgehalten hat.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SyncState {
    /// Der Zeitstempel, den das Gerät vergeben hatte, falls der Hauptserver ihn
    /// ersetzt hat.
    pub written_at: Option<Timestamp>,
    /// Endgültig abgelehnt. Der Eintrag bleibt, bis die Person ihn löscht.
    pub refusal: Option<Refusal>,
}

/// Eine Entscheidung mit ihrem Platz im Postausgang.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecisionEntry {
    pub decision: Decision,
    pub confirmed: bool,
    pub state: SyncState,
    /// Unterschrift des Geräts. Sie steht hier erst nach dem Bestätigen.
    pub signature: Option<Signature>,
    /// Durfte die Person beim Bestätigen Konflikte entscheiden?
    pub may_resolve: bool,
    /// Wie bei [`Entry::receipt`].
    pub receipt: Option<ServerReceipt>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredEntry {
    id: String,
    time: u64,
    counter: u32,
    device: String,
    author: String,
    project: String,
    object: String,
    action: StoredAction,
    seen: Vec<String>,
    /// Fehlt in älteren Einträgen und wird leer nicht geschrieben.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    seen_decisions: Vec<String>,
    signature: Option<Vec<u8>>,
    confirmed: bool,
    /// Fehlt in älteren Einträgen und steht nur da, wenn es stimmt.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    may_resolve: bool,
    #[serde(flatten)]
    state: StoredState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    receipt: Option<StoredReceipt>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredReceipt {
    promotions: u32,
    revision: u32,
    number: u64,
    signature: Vec<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    returning: Option<u32>,
}

impl From<&ServerReceipt> for StoredReceipt {
    fn from(receipt: &ServerReceipt) -> Self {
        Self {
            promotions: receipt.place.term.promotions,
            revision: receipt.place.term.revision,
            number: receipt.place.number,
            signature: receipt.signature.as_bytes().to_vec(),
            returning: receipt.returning,
        }
    }
}

impl From<StoredReceipt> for ServerReceipt {
    fn from(stored: StoredReceipt) -> Self {
        Self {
            place: Place {
                term: Term {
                    promotions: stored.promotions,
                    revision: stored.revision,
                },
                number: stored.number,
            },
            signature: Signature::from_bytes(stored.signature),
            returning: stored.returning,
        }
    }
}

/// Fehlt in den meisten Einträgen.
#[derive(Serialize, Deserialize)]
struct StoredState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    written_at: Option<StoredTimestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    refused: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredTimestamp {
    time: u64,
    counter: u32,
    device: String,
}

const REFUSALS: [(Refusal, &str); 34] = [
    (
        Refusal::MissingPermission(Permission::EditProjects),
        "needs_edit_projects",
    ),
    (
        Refusal::MissingPermission(Permission::ViewAllFiles),
        "needs_view_all_files",
    ),
    (
        Refusal::MissingPermission(Permission::EditMaterial),
        "needs_edit_material",
    ),
    (
        Refusal::MissingPermission(Permission::ResolveConflicts),
        "needs_resolve_conflicts",
    ),
    (
        Refusal::MissingPermission(Permission::ShareTemporarily),
        "needs_share_temporarily",
    ),
    (
        Refusal::MissingPermission(Permission::EditWiki),
        "needs_edit_wiki",
    ),
    (
        Refusal::MissingPermission(Permission::WriteChat),
        "needs_write_chat",
    ),
    (
        Refusal::MissingPermission(Permission::ReadProjects),
        "needs_read_projects",
    ),
    (
        Refusal::MissingPermission(Permission::WriteFiles),
        "needs_write_files",
    ),
    (
        Refusal::MissingPermission(Permission::ReadMaterial),
        "needs_read_material",
    ),
    (
        Refusal::MissingPermission(Permission::ReadWiki),
        "needs_read_wiki",
    ),
    (
        Refusal::MissingPermission(Permission::ReadChat),
        "needs_read_chat",
    ),
    (
        Refusal::MissingPermission(Permission::ReadDirect),
        "needs_read_direct",
    ),
    (
        Refusal::MissingPermission(Permission::WriteDirect),
        "needs_write_direct",
    ),
    (
        Refusal::MissingPermission(Permission::ReadFiles),
        "needs_read_files",
    ),
    (
        Refusal::MissingPermission(Permission::DownloadFiles),
        "needs_download_files",
    ),
    (
        Refusal::MissingPermission(Permission::ReadGdtf),
        "needs_read_gdtf",
    ),
    (
        Refusal::MissingPermission(Permission::WriteGdtf),
        "needs_write_gdtf",
    ),
    (
        Refusal::MissingPermission(Permission::DeleteGdtf),
        "needs_delete_gdtf",
    ),
    (
        Refusal::MissingPermission(Permission::ReadPlugins),
        "needs_read_plugins",
    ),
    (
        Refusal::MissingPermission(Permission::WritePlugins),
        "needs_write_plugins",
    ),
    (
        Refusal::MissingPermission(Permission::DeletePlugins),
        "needs_delete_plugins",
    ),
    (Refusal::DuplicateId, "duplicate_id"),
    (Refusal::AlreadyDecided, "already_decided"),
    (Refusal::Outdated, "outdated"),
    (Refusal::TooLarge, "too_large"),
    (Refusal::FileNotShared, "file_not_shared"),
    (Refusal::InvalidMessage, "invalid_message"),
    (Refusal::RecipientDeleted, "recipient_deleted"),
    (Refusal::ForeignMessage, "foreign_message"),
    (Refusal::ContentMissing, "content_missing"),
    (Refusal::InvalidGdtf, "invalid_gdtf"),
    (Refusal::InvalidPlugin, "invalid_plugin"),
    (Refusal::PluginNumberTaken, "plugin_number_taken"),
];

impl From<SyncState> for StoredState {
    fn from(state: SyncState) -> Self {
        let name = |refusal| {
            let known = REFUSALS.iter().find(|(known, _)| *known == refusal);
            known.expect("jede Ablehnung hat einen Namen").1.to_owned()
        };
        Self {
            written_at: state.written_at.map(|timestamp| StoredTimestamp {
                time: timestamp.time().as_unix_millis(),
                counter: timestamp.counter(),
                device: timestamp.device().to_string(),
            }),
            refused: state.refusal.map(name),
        }
    }
}

impl StoredState {
    fn read(self) -> Option<SyncState> {
        let refusal = |name: String| {
            let known = REFUSALS.iter().find(|(_, known)| *known == name)?;
            Some(known.0)
        };
        Some(SyncState {
            written_at: match self.written_at {
                None => None,
                Some(stored) => Some(Timestamp::from_parts(
                    WallTime::from_unix_millis(stored.time),
                    stored.counter,
                    stored.device.parse().ok()?,
                )),
            },
            refusal: match self.refused {
                None => None,
                Some(name) => Some(refusal(name)?),
            },
        })
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredDecision {
    time: u64,
    counter: u32,
    device: String,
    author: String,
    project: String,
    object: String,
    conflict: String,
    /// `null`: Es geht darum, ob das Objekt gelöscht ist.
    field: Option<String>,
    contenders: Vec<String>,
    keep: String,
    confirmed: bool,
    #[serde(flatten)]
    state: StoredState,
    // Diese drei fehlen in älteren Einträgen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    signature: Option<Vec<u8>>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    may_resolve: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    receipt: Option<StoredReceipt>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum StoredAction {
    Set { field: String, value: StoredValue },
    Delete,
    Restore,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StoredValue {
    Empty,
    Bool(bool),
    Integer(i64),
    Text(String),
    Id(String),
}

impl From<&Action> for StoredAction {
    fn from(action: &Action) -> Self {
        match action {
            Action::Delete => Self::Delete,
            Action::Restore => Self::Restore,
            Action::Set { field, value } => Self::Set {
                field: field.as_str().to_owned(),
                value: match value {
                    Value::Empty => StoredValue::Empty,
                    Value::Bool(value) => StoredValue::Bool(*value),
                    Value::Integer(value) => StoredValue::Integer(*value),
                    Value::Text(value) => StoredValue::Text(value.clone()),
                    Value::Id(value) => StoredValue::Id(value.to_string()),
                },
            },
        }
    }
}

impl StoredAction {
    /// `None`, wenn eine Kennung darin ungültig ist.
    pub fn into_action(self) -> Option<Action> {
        Some(match self {
            Self::Delete => Action::Delete,
            Self::Restore => Action::Restore,
            Self::Set { field, value } => Action::Set {
                field: Field::new(field),
                value: match value {
                    StoredValue::Empty => Value::Empty,
                    StoredValue::Bool(value) => Value::Bool(value),
                    StoredValue::Integer(value) => Value::Integer(value),
                    StoredValue::Text(value) => Value::Text(value),
                    StoredValue::Id(value) => Value::Id(value.parse().ok()?),
                },
            },
        })
    }
}

pub fn encode(entry: &Entry) -> String {
    let content = &entry.change.content;
    let stored = StoredEntry {
        id: content.id.to_string(),
        time: content.timestamp.time().as_unix_millis(),
        counter: content.timestamp.counter(),
        device: content.device().to_string(),
        author: content.author.to_string(),
        project: content.object.project.to_string(),
        object: content.object.object.to_string(),
        action: StoredAction::from(&content.action),
        seen: content.seen.iter().map(Id::to_string).collect(),
        seen_decisions: content.seen_decisions.iter().map(Id::to_string).collect(),
        signature: entry
            .change
            .signature
            .as_ref()
            .map(|signature| signature.as_bytes().to_vec()),
        confirmed: entry.confirmed,
        may_resolve: entry.may_resolve,
        state: entry.state.into(),
        receipt: entry.receipt.as_ref().map(StoredReceipt::from),
    };
    serde_json::to_string(&stored).expect("nur Texte und Zahlen, das lässt sich immer schreiben")
}

/// `None`, wenn der Text nicht von [`encode`] stammt.
pub fn decode(text: &str) -> Option<Entry> {
    let stored: StoredEntry = serde_json::from_str(text).ok()?;
    let id = |text: &str| text.parse::<Id>().ok();
    Some(Entry {
        change: Change {
            content: ChangeContent {
                timestamp: Timestamp::from_parts(
                    WallTime::from_unix_millis(stored.time),
                    stored.counter,
                    id(&stored.device)?,
                ),
                id: id(&stored.id)?,
                author: id(&stored.author)?,
                object: ObjectRef {
                    project: id(&stored.project)?,
                    object: id(&stored.object)?,
                },
                action: stored.action.into_action()?,
                seen: stored
                    .seen
                    .iter()
                    .map(|text| id(text))
                    .collect::<Option<_>>()?,
                seen_decisions: stored
                    .seen_decisions
                    .iter()
                    .map(|text| id(text))
                    .collect::<Option<_>>()?,
            },
            signature: stored.signature.map(Signature::from_bytes),
        },
        confirmed: stored.confirmed,
        may_resolve: stored.may_resolve,
        state: stored.state.read()?,
        receipt: stored.receipt.map(ServerReceipt::from),
    })
}

pub fn encode_decision(entry: &DecisionEntry) -> String {
    let Decision {
        timestamp,
        author,
        choice,
    } = &entry.decision;
    let stored = StoredDecision {
        time: timestamp.time().as_unix_millis(),
        counter: timestamp.counter(),
        device: timestamp.device().to_string(),
        author: author.to_string(),
        project: choice.object.project.to_string(),
        object: choice.object.object.to_string(),
        conflict: choice.conflict.to_string(),
        field: match &choice.scope {
            Scope::Field(field) => Some(field.as_str().to_owned()),
            Scope::Deletion => None,
        },
        contenders: choice.contenders.iter().map(Id::to_string).collect(),
        keep: choice.keep.to_string(),
        confirmed: entry.confirmed,
        state: entry.state.into(),
        signature: entry
            .signature
            .as_ref()
            .map(|signature| signature.as_bytes().to_vec()),
        may_resolve: entry.may_resolve,
        receipt: entry.receipt.as_ref().map(StoredReceipt::from),
    };
    serde_json::to_string(&stored).expect("nur Texte und Zahlen, das lässt sich immer schreiben")
}

/// `None`, wenn der Text nicht von [`encode_decision`] stammt.
pub fn decode_decision(text: &str) -> Option<DecisionEntry> {
    let stored: StoredDecision = serde_json::from_str(text).ok()?;
    let id = |text: &str| text.parse::<Id>().ok();
    Some(DecisionEntry {
        decision: Decision {
            timestamp: Timestamp::from_parts(
                WallTime::from_unix_millis(stored.time),
                stored.counter,
                id(&stored.device)?,
            ),
            author: id(&stored.author)?,
            choice: Choice {
                conflict: id(&stored.conflict)?,
                object: ObjectRef {
                    project: id(&stored.project)?,
                    object: id(&stored.object)?,
                },
                scope: stored
                    .field
                    .map_or(Scope::Deletion, |field| Scope::Field(Field::new(field))),
                contenders: stored
                    .contenders
                    .iter()
                    .map(|text| id(text))
                    .collect::<Option<_>>()?,
                keep: id(&stored.keep)?,
            },
        },
        confirmed: stored.confirmed,
        state: stored.state.read()?,
        signature: stored.signature.map(Signature::from_bytes),
        may_resolve: stored.may_resolve,
        receipt: stored.receipt.map(ServerReceipt::from),
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use proptest::{collection, option, prelude::*};

    use super::*;

    fn any_timestamp() -> impl Strategy<Value = Timestamp> {
        (any::<u64>(), any::<u32>(), any_id()).prop_map(|(time, counter, device)| {
            Timestamp::from_parts(WallTime::from_unix_millis(time), counter, device)
        })
    }

    fn any_state() -> impl Strategy<Value = SyncState> {
        let refusal = proptest::sample::select(REFUSALS.map(|(refusal, _)| refusal).to_vec());
        (option::of(any_timestamp()), option::of(refusal)).prop_map(|(written_at, refusal)| {
            SyncState {
                written_at,
                refusal,
            }
        })
    }

    fn any_signature() -> impl Strategy<Value = Signature> {
        collection::vec(any::<u8>(), 0..4).prop_map(Signature::from_bytes)
    }

    prop_compose! {
        fn any_receipt()(
            (promotions, revision, number) in any::<(u32, u32, u64)>(),
            signature in any_signature(),
            returning in option::of(any::<u32>()),
        ) -> ServerReceipt {
            let term = Term { promotions, revision };
            ServerReceipt { place: Place { term, number }, signature, returning }
        }
    }

    pub fn any_id() -> impl Strategy<Value = Id> {
        any::<u128>().prop_map(Id::from_u128)
    }

    fn any_value() -> impl Strategy<Value = Value> {
        prop_oneof![
            Just(Value::Empty),
            any::<bool>().prop_map(Value::Bool),
            any::<i64>().prop_map(Value::Integer),
            any::<String>().prop_map(Value::Text),
            any_id().prop_map(Value::Id),
        ]
    }

    pub fn any_action() -> impl Strategy<Value = Action> {
        prop_oneof![
            Just(Action::Delete),
            Just(Action::Restore),
            (any::<String>(), any_value()).prop_map(|(field, value)| Action::Set {
                field: Field::new(field),
                value,
            }),
        ]
    }

    prop_compose! {
        fn any_entry()(
            timestamp in any_timestamp(),
            state in any_state(),
            (id, author, project, object) in (any_id(), any_id(), any_id(), any_id()),
            action in any_action(),
            seen in collection::btree_set(any_id(), 0..4),
            seen_decisions in collection::btree_set(any_id(), 0..4),
            signature in option::of(any_signature()),
            (confirmed, may_resolve) in any::<(bool, bool)>(),
            receipt in option::of(any_receipt()),
        ) -> Entry {
            Entry {
                change: Change {
                    content: ChangeContent {
                        timestamp,
                        id,
                        author,
                        object: ObjectRef { project, object },
                        action,
                        seen,
                        seen_decisions,
                    },
                    signature,
                },
                confirmed,
                may_resolve,
                state,
                receipt,
            }
        }
    }

    prop_compose! {
        fn any_decision()(
            timestamp in any_timestamp(),
            state in any_state(),
            (author, project, object) in (any_id(), any_id(), any_id()),
            (conflict, keep) in (any_id(), any_id()),
            field in option::of(any::<String>()),
            contenders in collection::btree_set(any_id(), 0..4),
            signature in option::of(any_signature()),
            (confirmed, may_resolve) in any::<(bool, bool)>(),
            receipt in option::of(any_receipt()),
        ) -> DecisionEntry {
            DecisionEntry {
                decision: Decision {
                    timestamp,
                    author,
                    choice: Choice {
                        conflict,
                        object: ObjectRef { project, object },
                        scope: field.map_or(Scope::Deletion, |f| Scope::Field(Field::new(f))),
                        contenders,
                        keep,
                    },
                },
                confirmed,
                state,
                signature,
                may_resolve,
                receipt,
            }
        }
    }

    proptest! {
        #[test]
        fn decisions_survive_round_trip(entry in any_decision()) {
            prop_assert_eq!(decode_decision(&encode_decision(&entry)), Some(entry));
        }

        #[test]
        fn entries_survive_round_trip(entry in any_entry()) {
            prop_assert_eq!(decode(&encode(&entry)), Some(entry));
        }
    }

    const EXAMPLE: &str = concat!(
        r#"{"id":"00000000000000000000000000000001","time":1800000000000,"counter":2,"#,
        r#""device":"00000000000000000000000000000003","#,
        r#""author":"00000000000000000000000000000004","#,
        r#""project":"00000000000000000000000000000005","#,
        r#""object":"00000000000000000000000000000005","#,
        r#""action":{"set":{"field":"name","value":{"text":"Gala"}}},"#,
        r#""seen":["00000000000000000000000000000006"],"signature":null,"confirmed":false}"#
    );

    /// Schlägt dieser Test fehl, lassen sich vorhandene Datenbanken nicht mehr
    /// lesen.
    #[test]
    fn stored_form_stays_the_same() {
        let entry = decode(EXAMPLE).unwrap();
        assert_eq!(entry.change.content.timestamp.counter(), 2);
        assert!(!entry.confirmed);
        assert_eq!(encode(&entry), EXAMPLE);
    }

    /// Auch diese Form steht in vorhandenen Datenbanken.
    #[test]
    fn stored_form_of_decisions_stays_the_same() {
        const DECISION: &str = concat!(
            r#"{"time":1800000000000,"counter":2,"#,
            r#""device":"00000000000000000000000000000003","#,
            r#""author":"00000000000000000000000000000004","#,
            r#""project":"00000000000000000000000000000005","#,
            r#""object":"00000000000000000000000000000005","#,
            r#""conflict":"00000000000000000000000000000006","field":"name","#,
            r#""contenders":["00000000000000000000000000000007"],"#,
            r#""keep":"00000000000000000000000000000007","confirmed":true}"#
        );
        let entry = decode_decision(DECISION).unwrap();
        assert_eq!(encode_decision(&entry), DECISION);
        assert_eq!(decode_decision(&DECISION.replace("0007", "007")), None);
        assert_eq!(decode_decision(EXAMPLE), None);
    }

    /// Damit steht jeder Eintrag im Browser, den der Hauptserver bestätigt hat.
    #[test]
    fn stored_form_of_receipts_stays_the_same() {
        let confirmed = EXAMPLE.replace(
            r#""confirmed":false}"#,
            concat!(
                r#""confirmed":true,"receipt":{"promotions":1,"revision":2,"number":3,"#,
                r#""signature":[4,5],"returning":6}}"#
            ),
        );
        let entry = decode(&confirmed).unwrap();
        let receipt = entry.receipt.as_ref().unwrap();
        assert_eq!(receipt.place.number, 3);
        assert_eq!(receipt.returning, Some(6));
        assert_eq!(encode(&entry), confirmed);
    }

    #[test]
    fn damaged_entries_are_noticed() {
        for damaged in [
            String::new(),
            "{}".to_owned(),
            EXAMPLE[..EXAMPLE.len() - 1].to_owned(),
            EXAMPLE.replace("0006", "006"),
            EXAMPLE.replace("confirmed", "bestätigt"),
            EXAMPLE.replace("\"text\"", "\"unknown\""),
            EXAMPLE.replace("\"counter\":2", "\"counter\":-2"),
        ] {
            assert_eq!(decode(&damaged), None, "{damaged}");
        }
    }
}
