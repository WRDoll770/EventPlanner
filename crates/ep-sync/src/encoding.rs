//! Eindeutige Bytes zum Unterschreiben.
//!
//! JSON taugt dafür nicht, weil derselbe Inhalt verschieden aussehen kann. Hier
//! hat jeder Inhalt genau eine Form und jede Form genau einen Inhalt: Zahlen
//! haben eine feste Länge, vor allem anderen steht seine Länge.
//!
//! Unterschriften werden dauerhaft gespeichert. Jede Änderung an dieser Form
//! braucht deshalb einen neuen Zweck in [`Purpose`].

use std::collections::BTreeSet;

use ep_core::{
    Action, ChangeContent, Decision, Entry, Id, ObjectRef, Scope, Signature, Term, Timestamp, Value,
};

/// Wofür eine Unterschrift gilt. Der Text steht vor jedem Inhalt.
#[derive(Clone, Copy)]
pub enum Purpose {
    Entry,
    Confirmation,
    Refusal,
    Withheld,
    ServerHandshake,
    DeviceHandshake,
    DevicePass,
    DevicePassRequest,
    DeviceCard,
    MessageKeyRequest,
    MessageKeyList,
    LanFilesProof,
    LanAccess,
    /// Was außen auf einem Umschlag steht, siehe `client/envelope.rs`.
    #[cfg(feature = "client")]
    Envelope,
    #[cfg(feature = "peer")]
    FirstServerHandshake,
    #[cfg(feature = "peer")]
    SecondServerHandshake,
}

impl Purpose {
    const fn text(self) -> &'static str {
        match self {
            Self::Entry => "EventPlanner entry v1",
            Self::Confirmation => "EventPlanner confirmation v1",
            Self::Refusal => "EventPlanner refusal v1",
            Self::Withheld => "EventPlanner withheld v1",
            Self::ServerHandshake => "EventPlanner server handshake v1",
            Self::DeviceHandshake => "EventPlanner device handshake v1",
            Self::DevicePass => "EventPlanner device pass v1",
            Self::DevicePassRequest => "EventPlanner device pass request v1",
            Self::DeviceCard => "EventPlanner device card v1",
            Self::MessageKeyRequest => "EventPlanner message key request v1",
            Self::MessageKeyList => "EventPlanner message key list v1",
            Self::LanFilesProof => "EventPlanner lan files proof v1",
            Self::LanAccess => "EventPlanner lan access v1",
            #[cfg(feature = "client")]
            Self::Envelope => "EventPlanner envelope v1",
            #[cfg(feature = "peer")]
            Self::FirstServerHandshake => "EventPlanner first server handshake v1",
            #[cfg(feature = "peer")]
            Self::SecondServerHandshake => "EventPlanner second server handshake v1",
        }
    }
}

pub struct Encoder(Vec<u8>);

impl Encoder {
    pub fn new(purpose: Purpose) -> Self {
        Self(Vec::new()).bytes(purpose.text().as_bytes())
    }

    pub fn finish(self) -> Vec<u8> {
        self.0
    }

    pub fn byte(mut self, value: u8) -> Self {
        self.0.push(value);
        self
    }

    pub fn number(mut self, value: u64) -> Self {
        self.0.extend(value.to_be_bytes());
        self
    }

    pub fn bytes(self, value: &[u8]) -> Self {
        let mut this = self.number(value.len() as u64);
        this.0.extend(value);
        this
    }

    pub fn id(mut self, id: Id) -> Self {
        self.0.extend(id.as_u128().to_be_bytes());
        self
    }

    fn ids(self, ids: &BTreeSet<Id>) -> Self {
        ids.iter()
            .fold(self.number(ids.len() as u64), |this, id| this.id(*id))
    }

    pub fn signature(self, signature: &Signature) -> Self {
        self.bytes(signature.as_bytes())
    }

    pub fn term(self, term: Term) -> Self {
        self.number(term.promotions.into())
            .number(term.revision.into())
    }

    pub fn timestamp(self, timestamp: Timestamp) -> Self {
        self.number(timestamp.time().as_unix_millis())
            .number(timestamp.counter().into())
            .id(timestamp.device())
    }

    fn object(self, object: ObjectRef) -> Self {
        self.id(object.project).id(object.object)
    }

    pub fn entry(self, entry: &Entry) -> Self {
        match entry {
            Entry::Change(change) => self.byte(0).change(change),
            Entry::Decision(decision) => self.byte(1).decision(decision),
        }
    }

    // Beide zerlegen vollständig. Ein neues Feld fällt so beim Übersetzen auf.

    fn change(self, change: &ChangeContent) -> Self {
        let ChangeContent {
            timestamp,
            id,
            author,
            object,
            action,
            seen,
            seen_decisions,
        } = change;
        let this = self
            .timestamp(*timestamp)
            .id(*id)
            .id(*author)
            .object(*object)
            .ids(seen)
            .ids(seen_decisions);
        match action {
            Action::Delete => this.byte(0),
            Action::Restore => this.byte(2),
            Action::Set { field, value } => {
                this.byte(1).bytes(field.as_str().as_bytes()).value(value)
            }
        }
    }

    fn value(self, value: &Value) -> Self {
        match value {
            Value::Empty => self.byte(0),
            Value::Bool(value) => self.byte(1).byte((*value).into()),
            Value::Integer(value) => self.byte(2).number(value.cast_unsigned()),
            Value::Text(value) => self.byte(3).bytes(value.as_bytes()),
            Value::Id(value) => self.byte(4).id(*value),
        }
    }

    fn decision(self, decision: &Decision) -> Self {
        let Decision {
            timestamp,
            author,
            choice,
        } = decision;
        let this = self
            .timestamp(*timestamp)
            .id(*author)
            .id(choice.conflict)
            .object(choice.object)
            .ids(&choice.contenders)
            .id(choice.keep);
        match &choice.scope {
            Scope::Deletion => this.byte(0),
            Scope::Field(field) => this.byte(1).bytes(field.as_str().as_bytes()),
        }
    }
}
