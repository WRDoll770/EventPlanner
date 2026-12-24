//! Die Form der Nachrichten in JSON, getrennt von den Typen in `ep-core`.

use std::collections::BTreeSet;

use ep_core::{
    Accepted, Action, ChangeContent, Choice, Confirmation, Day, Decision, Entry, Field,
    HiddenBooking, Id, MainServer, ObjectRef, Period, Permission, Place, Refusal,
    ReversedPeriodError, Scope, ServerList, SignedServerList, Term, Timestamp, Value, WallTime,
};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error};

use crate::{
    EntryDigest, PublicKey,
    hex::{Hex, IdText},
    message::Fault,
};

type Bytes32 = Hex<[u8; 32]>;
type SignatureText = Hex<Vec<u8>>;

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMessage {
    Hello {
        versions: Vec<u32>,
        device: KeyText,
        nonce: Bytes32,
    },
    Proof {
        signature: SignatureText,
        last: Option<LastKnown>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        data_state: Option<IdText>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        withheld: Option<Vec<u64>>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        understands_lists: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        understands_hidden_bookings: bool,
    },
    Push {
        entries: Vec<SignedEntry>,
    },
    Return {
        receipts: Vec<Receipt>,
    },
    AskRefused {
        entries: Vec<Bytes32>,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[expect(
    clippy::large_enum_variant,
    reason = "lebt nur kurz und liegt nie in Listen"
)]
pub enum ServerMessage {
    Welcome {
        version: u32,
        server: KeyText,
        nonce: Bytes32,
        standing: Standing,
        term: TermText,
        time: u64,
        account: IdText,
        signature: SignatureText,
    },
    Ready {
        resumed: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        data_state: Option<DataStateText>,
        #[serde(default, skip_serializing_if = "Vec::is_empty", with = "server_lists")]
        lists: Vec<SignedServerList>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        remembers_refusals: bool,
    },
    Confirmed {
        receipts: Vec<Receipt>,
    },
    Withheld {
        places: Vec<Withheld>,
    },
    Refused {
        refusals: Vec<RefusalReceipt>,
    },
    HiddenBookings {
        bookings: Vec<BookingText>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        has_more: bool,
    },
    Fault {
        reason: Fault,
    },
}

#[derive(Serialize, Deserialize)]
pub struct BookingText {
    material: IdText,
    /// Erster und letzter Tag, in Tagen seit dem 1.1.1970.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    period: Option<PeriodText>,
    quantity: u32,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(try_from = "(i32, i32)", into = "(i32, i32)")]
struct PeriodText(Period);

impl TryFrom<(i32, i32)> for PeriodText {
    type Error = ReversedPeriodError;

    fn try_from((first, last): (i32, i32)) -> Result<Self, Self::Error> {
        let day = Day::from_days_since_1970;
        Period::new(day(first), day(last)).map(Self)
    }
}

impl From<PeriodText> for (i32, i32) {
    fn from(PeriodText(period): PeriodText) -> Self {
        let (first, last) = (period.first(), period.last());
        (first.days_since_1970(), last.days_since_1970())
    }
}

impl From<&HiddenBooking> for BookingText {
    fn from(booking: &HiddenBooking) -> Self {
        // Kommt eine Angabe dazu, darf sie nicht unbemerkt bei Leuten ankommen, die
        // das Projekt nicht sehen dürfen.
        let HiddenBooking {
            material,
            period,
            quantity,
        } = *booking;
        Self {
            material: IdText(material),
            period: period.map(PeriodText),
            quantity,
        }
    }
}

impl From<BookingText> for HiddenBooking {
    fn from(text: BookingText) -> Self {
        Self {
            material: text.material.0,
            period: text.period.map(|period| period.0),
            quantity: text.quantity,
        }
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(try_from = "Bytes32", into = "Bytes32")]
pub struct KeyText(PublicKey);

impl TryFrom<Bytes32> for KeyText {
    type Error = &'static str;

    fn try_from(bytes: Bytes32) -> Result<Self, Self::Error> {
        PublicKey::from_bytes(&bytes.0)
            .map(Self)
            .ok_or("kein gültiger Schlüssel")
    }
}

impl From<PublicKey> for KeyText {
    fn from(key: PublicKey) -> Self {
        Self(key)
    }
}

impl From<KeyText> for PublicKey {
    fn from(text: KeyText) -> Self {
        text.0
    }
}

impl From<KeyText> for Bytes32 {
    fn from(key: KeyText) -> Self {
        Self(key.0.to_bytes())
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct TermText {
    promotions: u32,
    revision: u32,
}

impl From<Term> for TermText {
    fn from(term: Term) -> Self {
        Self {
            promotions: term.promotions,
            revision: term.revision,
        }
    }
}

impl From<TermText> for Term {
    fn from(text: TermText) -> Self {
        Self {
            promotions: text.promotions,
            revision: text.revision,
        }
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct DataStateText {
    id: IdText,
    newest: u64,
}

impl From<super::DataState> for DataStateText {
    fn from(state: super::DataState) -> Self {
        Self {
            id: IdText(state.id),
            newest: state.newest,
        }
    }
}

impl From<DataStateText> for super::DataState {
    fn from(text: DataStateText) -> Self {
        Self {
            id: text.id.0,
            newest: text.newest,
        }
    }
}

#[derive(Serialize, Deserialize)]
pub struct LastKnown {
    term: TermText,
    number: u64,
    signature: SignatureText,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Standing {
    Final,
    Provisional,
}

#[derive(Serialize, Deserialize)]
pub struct SignedEntry {
    entry: EntryText,
    signature: SignatureText,
}

#[derive(Serialize, Deserialize)]
pub struct Receipt {
    standing: Standing,
    term: TermText,
    number: u64,
    written_at: TimestampText,
    may_resolve: bool,
    entry: EntryText,
    device_signature: SignatureText,
    signature: SignatureText,
}

#[derive(Serialize, Deserialize)]
pub struct Withheld {
    term: TermText,
    number: u64,
    confirmation: SignatureText,
    entry: Bytes32,
    signature: SignatureText,
}

#[derive(Serialize, Deserialize)]
pub struct RefusalReceipt {
    standing: Standing,
    entry: Bytes32,
    reason: Reason,
    signature: SignatureText,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(try_from = "String", into = "&'static str")]
struct Reason(Refusal);

const REFUSALS: [Refusal; 34] = [
    Refusal::MissingPermission(Permission::EditProjects),
    Refusal::MissingPermission(Permission::ViewAllFiles),
    Refusal::MissingPermission(Permission::EditMaterial),
    Refusal::MissingPermission(Permission::ResolveConflicts),
    Refusal::MissingPermission(Permission::ShareTemporarily),
    Refusal::MissingPermission(Permission::EditWiki),
    Refusal::MissingPermission(Permission::WriteChat),
    Refusal::MissingPermission(Permission::ReadProjects),
    Refusal::MissingPermission(Permission::WriteFiles),
    Refusal::MissingPermission(Permission::ReadMaterial),
    Refusal::MissingPermission(Permission::ReadWiki),
    Refusal::MissingPermission(Permission::ReadChat),
    Refusal::MissingPermission(Permission::ReadDirect),
    Refusal::MissingPermission(Permission::WriteDirect),
    Refusal::MissingPermission(Permission::ReadFiles),
    Refusal::MissingPermission(Permission::DownloadFiles),
    Refusal::MissingPermission(Permission::ReadGdtf),
    Refusal::MissingPermission(Permission::WriteGdtf),
    Refusal::MissingPermission(Permission::DeleteGdtf),
    Refusal::MissingPermission(Permission::ReadPlugins),
    Refusal::MissingPermission(Permission::WritePlugins),
    Refusal::MissingPermission(Permission::DeletePlugins),
    Refusal::DuplicateId,
    Refusal::AlreadyDecided,
    Refusal::Outdated,
    Refusal::TooLarge,
    Refusal::FileNotShared,
    Refusal::InvalidMessage,
    Refusal::RecipientDeleted,
    Refusal::ForeignMessage,
    Refusal::ContentMissing,
    Refusal::InvalidGdtf,
    Refusal::InvalidPlugin,
    Refusal::PluginNumberTaken,
];

pub fn refusal_name(refusal: Refusal) -> &'static str {
    match refusal {
        Refusal::MissingPermission(permission) => match permission {
            Permission::EditProjects => "needs_edit_projects",
            Permission::ViewAllFiles => "needs_view_all_files",
            Permission::EditMaterial => "needs_edit_material",
            Permission::ResolveConflicts => "needs_resolve_conflicts",
            Permission::ShareTemporarily => "needs_share_temporarily",
            Permission::EditWiki => "needs_edit_wiki",
            Permission::WriteChat => "needs_write_chat",
            Permission::ReadProjects => "needs_read_projects",
            Permission::WriteFiles => "needs_write_files",
            Permission::ReadMaterial => "needs_read_material",
            Permission::ReadWiki => "needs_read_wiki",
            Permission::ReadChat => "needs_read_chat",
            Permission::ReadDirect => "needs_read_direct",
            Permission::WriteDirect => "needs_write_direct",
            Permission::ReadFiles => "needs_read_files",
            Permission::DownloadFiles => "needs_download_files",
            Permission::ReadGdtf => "needs_read_gdtf",
            Permission::WriteGdtf => "needs_write_gdtf",
            Permission::DeleteGdtf => "needs_delete_gdtf",
            Permission::ReadPlugins => "needs_read_plugins",
            Permission::WritePlugins => "needs_write_plugins",
            Permission::DeletePlugins => "needs_delete_plugins",
        },
        Refusal::DuplicateId => "duplicate_id",
        Refusal::AlreadyDecided => "already_decided",
        Refusal::Outdated => "outdated",
        Refusal::TooLarge => "too_large",
        Refusal::FileNotShared => "file_not_shared",
        Refusal::InvalidMessage => "invalid_message",
        Refusal::RecipientDeleted => "recipient_deleted",
        Refusal::ForeignMessage => "foreign_message",
        Refusal::ContentMissing => "content_missing",
        Refusal::InvalidGdtf => "invalid_gdtf",
        Refusal::InvalidPlugin => "invalid_plugin",
        Refusal::PluginNumberTaken => "plugin_number_taken",
    }
}

impl TryFrom<String> for Reason {
    type Error = &'static str;

    fn try_from(name: String) -> Result<Self, Self::Error> {
        REFUSALS
            .into_iter()
            .find(|refusal| refusal_name(*refusal) == name)
            .map(Self)
            .ok_or("unbekannter Grund")
    }
}

impl From<Reason> for &'static str {
    fn from(reason: Reason) -> Self {
        refusal_name(reason.0)
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
struct TimestampText {
    time: u64,
    counter: u32,
    device: IdText,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum EntryText {
    Change {
        timestamp: TimestampText,
        id: IdText,
        author: IdText,
        project: IdText,
        object: IdText,
        action: ActionText,
        seen: BTreeSet<IdText>,
        seen_decisions: BTreeSet<IdText>,
    },
    Decision {
        timestamp: TimestampText,
        author: IdText,
        project: IdText,
        object: IdText,
        conflict: IdText,
        /// Fehlt, wenn es darum geht, ob das Objekt gelöscht ist.
        field: Option<String>,
        contenders: BTreeSet<IdText>,
        keep: IdText,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ActionText {
    Set { field: String, value: ValueText },
    Delete,
    Restore,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ValueText {
    Empty,
    Bool(bool),
    Integer(i64),
    Text(String),
    Id(IdText),
}

fn to_texts(ids: &BTreeSet<Id>) -> BTreeSet<IdText> {
    ids.iter().copied().map(IdText).collect()
}

fn to_ids(texts: BTreeSet<IdText>) -> BTreeSet<Id> {
    texts.into_iter().map(|text| text.0).collect()
}

impl From<Timestamp> for TimestampText {
    fn from(timestamp: Timestamp) -> Self {
        Self {
            time: timestamp.time().as_unix_millis(),
            counter: timestamp.counter(),
            device: IdText(timestamp.device()),
        }
    }
}

impl From<TimestampText> for Timestamp {
    fn from(text: TimestampText) -> Self {
        let time = WallTime::from_unix_millis(text.time);
        Self::from_parts(time, text.counter, text.device.0)
    }
}

impl From<&Entry> for EntryText {
    fn from(entry: &Entry) -> Self {
        let object = entry.object();
        match entry {
            Entry::Change(change) => Self::Change {
                timestamp: change.timestamp.into(),
                id: IdText(change.id),
                author: IdText(change.author),
                project: IdText(object.project),
                object: IdText(object.object),
                action: match &change.action {
                    Action::Delete => ActionText::Delete,
                    Action::Restore => ActionText::Restore,
                    Action::Set { field, value } => ActionText::Set {
                        field: field.as_str().to_owned(),
                        value: match value {
                            Value::Empty => ValueText::Empty,
                            Value::Bool(value) => ValueText::Bool(*value),
                            Value::Integer(value) => ValueText::Integer(*value),
                            Value::Text(value) => ValueText::Text(value.clone()),
                            Value::Id(value) => ValueText::Id(IdText(*value)),
                        },
                    },
                },
                seen: to_texts(&change.seen),
                seen_decisions: to_texts(&change.seen_decisions),
            },
            Entry::Decision(decision) => Self::Decision {
                timestamp: decision.timestamp.into(),
                author: IdText(decision.author),
                project: IdText(object.project),
                object: IdText(object.object),
                conflict: IdText(decision.choice.conflict),
                field: match &decision.choice.scope {
                    Scope::Field(field) => Some(field.as_str().to_owned()),
                    Scope::Deletion => None,
                },
                contenders: to_texts(&decision.choice.contenders),
                keep: IdText(decision.choice.keep),
            },
        }
    }
}

impl From<EntryText> for Entry {
    fn from(text: EntryText) -> Self {
        match text {
            EntryText::Change {
                timestamp,
                id,
                author,
                project,
                object,
                action,
                seen,
                seen_decisions,
            } => Self::Change(ChangeContent {
                timestamp: timestamp.into(),
                id: id.0,
                author: author.0,
                object: ObjectRef {
                    project: project.0,
                    object: object.0,
                },
                action: match action {
                    ActionText::Delete => Action::Delete,
                    ActionText::Restore => Action::Restore,
                    ActionText::Set { field, value } => Action::Set {
                        field: Field::new(field),
                        value: match value {
                            ValueText::Empty => Value::Empty,
                            ValueText::Bool(value) => Value::Bool(value),
                            ValueText::Integer(value) => Value::Integer(value),
                            ValueText::Text(value) => Value::Text(value),
                            ValueText::Id(value) => Value::Id(value.0),
                        },
                    },
                },
                seen: to_ids(seen),
                seen_decisions: to_ids(seen_decisions),
            }),
            EntryText::Decision {
                timestamp,
                author,
                project,
                object,
                conflict,
                field,
                contenders,
                keep,
            } => Self::Decision(Decision {
                timestamp: timestamp.into(),
                author: author.0,
                choice: Choice {
                    conflict: conflict.0,
                    object: ObjectRef {
                        project: project.0,
                        object: object.0,
                    },
                    scope: field.map_or(Scope::Deletion, |field| Scope::Field(Field::new(field))),
                    contenders: to_ids(contenders),
                    keep: keep.0,
                },
            }),
        }
    }
}

impl From<crate::Standing> for Standing {
    fn from(standing: crate::Standing) -> Self {
        match standing {
            crate::Standing::Final => Self::Final,
            crate::Standing::Provisional => Self::Provisional,
        }
    }
}

impl From<Standing> for crate::Standing {
    fn from(standing: Standing) -> Self {
        match standing {
            Standing::Final => Self::Final,
            Standing::Provisional => Self::Provisional,
        }
    }
}

impl From<&crate::SignedEntry> for SignedEntry {
    fn from(signed: &crate::SignedEntry) -> Self {
        Self {
            entry: (&signed.entry).into(),
            signature: (&signed.signature).into(),
        }
    }
}

impl From<SignedEntry> for crate::SignedEntry {
    fn from(signed: SignedEntry) -> Self {
        Self {
            entry: signed.entry.into(),
            signature: signed.signature.into(),
        }
    }
}

impl From<&crate::Receipt> for Receipt {
    fn from(receipt: &crate::Receipt) -> Self {
        let confirmation = &receipt.confirmation;
        Self {
            standing: receipt.standing.into(),
            term: confirmation.place.term.into(),
            number: confirmation.place.number,
            written_at: confirmation.accepted.written_at.into(),
            may_resolve: confirmation.accepted.may_resolve,
            entry: (&confirmation.accepted.entry).into(),
            device_signature: (&confirmation.device_signature).into(),
            signature: (&confirmation.server_signature).into(),
        }
    }
}

impl From<Receipt> for crate::Receipt {
    fn from(receipt: Receipt) -> Self {
        Self {
            standing: receipt.standing.into(),
            confirmation: Confirmation {
                accepted: Accepted {
                    entry: receipt.entry.into(),
                    written_at: receipt.written_at.into(),
                    may_resolve: receipt.may_resolve,
                },
                device_signature: receipt.device_signature.into(),
                place: Place {
                    term: receipt.term.into(),
                    number: receipt.number,
                },
                server_signature: receipt.signature.into(),
            },
        }
    }
}

impl From<&crate::Withheld> for Withheld {
    fn from(withheld: &crate::Withheld) -> Self {
        Self {
            term: withheld.place.term.into(),
            number: withheld.place.number,
            confirmation: (&withheld.confirmation).into(),
            entry: Hex(withheld.entry.0),
            signature: (&withheld.signature).into(),
        }
    }
}

impl From<Withheld> for crate::Withheld {
    fn from(withheld: Withheld) -> Self {
        Self {
            place: Place {
                term: withheld.term.into(),
                number: withheld.number,
            },
            confirmation: withheld.confirmation.into(),
            entry: EntryDigest(withheld.entry.0),
            signature: withheld.signature.into(),
        }
    }
}

impl From<&crate::RefusalReceipt> for RefusalReceipt {
    fn from(receipt: &crate::RefusalReceipt) -> Self {
        Self {
            standing: receipt.standing.into(),
            entry: Hex(receipt.entry.0),
            reason: Reason(receipt.refusal),
            signature: (&receipt.signature).into(),
        }
    }
}

impl From<RefusalReceipt> for crate::RefusalReceipt {
    fn from(receipt: RefusalReceipt) -> Self {
        Self {
            standing: receipt.standing.into(),
            entry: EntryDigest(receipt.entry.0),
            refusal: receipt.reason.0,
            signature: receipt.signature.into(),
        }
    }
}

impl From<&super::LastKnown> for LastKnown {
    fn from(last: &super::LastKnown) -> Self {
        Self {
            term: last.place.term.into(),
            number: last.place.number,
            signature: (&last.signature).into(),
        }
    }
}

impl From<LastKnown> for super::LastKnown {
    fn from(last: LastKnown) -> Self {
        Self {
            place: Place {
                term: last.term.into(),
                number: last.number,
            },
            signature: last.signature.into(),
        }
    }
}

impl From<&super::ClientMessage> for ClientMessage {
    fn from(message: &super::ClientMessage) -> Self {
        match message {
            super::ClientMessage::Hello(hello) => Self::Hello {
                versions: hello.versions.clone(),
                device: KeyText(hello.device),
                nonce: Hex(hello.nonce),
            },
            super::ClientMessage::Proof(proof) => Self::Proof {
                signature: (&proof.signature).into(),
                last: proof.last.as_ref().map(Into::into),
                data_state: proof.data_state.map(IdText),
                withheld: proof.withheld.clone(),
                understands_lists: proof.understands_lists,
                understands_hidden_bookings: proof.understands_hidden_bookings,
            },
            super::ClientMessage::Push(entries) => Self::Push {
                entries: entries.iter().map(Into::into).collect(),
            },
            super::ClientMessage::Return(receipts) => Self::Return {
                receipts: receipts.iter().map(Into::into).collect(),
            },
            super::ClientMessage::AskRefused(entries) => Self::AskRefused {
                entries: entries.iter().map(|entry| Hex(entry.0)).collect(),
            },
        }
    }
}

impl From<ClientMessage> for super::ClientMessage {
    fn from(message: ClientMessage) -> Self {
        match message {
            ClientMessage::Hello {
                versions,
                device,
                nonce,
            } => Self::Hello(super::Hello {
                versions,
                device: device.0,
                nonce: nonce.0,
            }),
            ClientMessage::Proof {
                signature,
                last,
                data_state,
                withheld,
                understands_lists,
                understands_hidden_bookings,
            } => Self::Proof(super::Proof {
                signature: signature.into(),
                last: last.map(Into::into),
                data_state: data_state.map(|id| id.0),
                withheld,
                understands_lists,
                understands_hidden_bookings,
            }),
            ClientMessage::Push { entries } => {
                Self::Push(entries.into_iter().map(Into::into).collect())
            }
            ClientMessage::Return { receipts } => {
                Self::Return(receipts.into_iter().map(Into::into).collect())
            }
            ClientMessage::AskRefused { entries } => {
                Self::AskRefused(entries.into_iter().map(|e| EntryDigest(e.0)).collect())
            }
        }
    }
}

impl From<&super::ServerMessage> for ServerMessage {
    fn from(message: &super::ServerMessage) -> Self {
        match message {
            super::ServerMessage::Welcome(welcome) => Self::Welcome {
                version: welcome.version,
                server: KeyText(welcome.server),
                nonce: Hex(welcome.nonce),
                standing: welcome.standing.into(),
                term: welcome.term.into(),
                time: welcome.time.as_unix_millis(),
                account: IdText(welcome.account),
                signature: (&welcome.signature).into(),
            },
            super::ServerMessage::Ready {
                resumed,
                data_state,
                lists,
                remembers_refusals,
            } => Self::Ready {
                resumed: *resumed,
                data_state: data_state.map(Into::into),
                lists: lists.clone(),
                remembers_refusals: *remembers_refusals,
            },
            super::ServerMessage::Confirmed(receipts) => Self::Confirmed {
                receipts: receipts.iter().map(Into::into).collect(),
            },
            super::ServerMessage::Withheld(places) => Self::Withheld {
                places: places.iter().map(Into::into).collect(),
            },
            super::ServerMessage::Refused(refusals) => Self::Refused {
                refusals: refusals.iter().map(Into::into).collect(),
            },
            super::ServerMessage::HiddenBookings { bookings, has_more } => Self::HiddenBookings {
                bookings: bookings.iter().map(Into::into).collect(),
                has_more: *has_more,
            },
            super::ServerMessage::Fault(fault) => Self::Fault { reason: *fault },
        }
    }
}

impl From<ServerMessage> for super::ServerMessage {
    fn from(message: ServerMessage) -> Self {
        match message {
            ServerMessage::Welcome {
                version,
                server,
                nonce,
                standing,
                term,
                time,
                account,
                signature,
            } => Self::Welcome(super::Welcome {
                version,
                server: server.0,
                nonce: nonce.0,
                standing: standing.into(),
                term: term.into(),
                time: WallTime::from_unix_millis(time),
                account: account.0,
                signature: signature.into(),
            }),
            ServerMessage::Ready {
                resumed,
                data_state,
                lists,
                remembers_refusals,
            } => Self::Ready {
                resumed,
                data_state: data_state.map(Into::into),
                lists,
                remembers_refusals,
            },
            ServerMessage::Confirmed { receipts } => {
                Self::Confirmed(receipts.into_iter().map(Into::into).collect())
            }
            ServerMessage::Withheld { places } => {
                Self::Withheld(places.into_iter().map(Into::into).collect())
            }
            ServerMessage::Refused { refusals } => {
                Self::Refused(refusals.into_iter().map(Into::into).collect())
            }
            ServerMessage::HiddenBookings { bookings, has_more } => Self::HiddenBookings {
                bookings: bookings.into_iter().map(Into::into).collect(),
                has_more,
            },
            ServerMessage::Fault { reason } => Self::Fault(reason),
        }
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

pub mod server_lists {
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
            .map(|text| text.try_into().map_err(Error::custom))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_refusal_has_its_own_name() {
        for refusal in REFUSALS {
            let read = Reason::try_from(refusal_name(refusal).to_owned());
            assert_eq!(read, Ok(Reason(refusal)));
        }
    }
}
