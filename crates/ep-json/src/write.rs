//! Was die Oberfläche der Desktop-App schickt und was sie zurückbekommt.

use std::collections::BTreeMap;

use ep_core::{Action, Choice, Decision, Id, ObjectRef};
use serde::{Deserialize, Serialize};

use crate::{
    Absence, DecisionEntry, Snapshot, SyncState, decode_decision, encode_decision,
    entry::StoredAction,
};

/// Bitte der Oberfläche, etwas zu speichern.
///
/// Zeit, Gerät und Verfasser legt die App fest, nicht die Oberfläche.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WriteRequest {
    /// Welchen Stand die Oberfläche kannte, siehe [`fingerprint`].
    seen: String,
    actions: Vec<StoredWrite>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredWrite {
    project: String,
    object: String,
    action: StoredAction,
}

impl WriteRequest {
    /// `seen` ist der Stand, aus dem `actions` entstanden sind.
    pub fn new(seen: &Snapshot, actions: &[(ObjectRef, Action)]) -> Self {
        Self {
            seen: fingerprint(seen).to_string(),
            actions: actions
                .iter()
                .map(|(object, action)| StoredWrite {
                    project: object.project.to_string(),
                    object: object.object.to_string(),
                    action: action.into(),
                })
                .collect(),
        }
    }

    /// Kannte die Oberfläche genau diesen Stand?
    pub fn has_seen(&self, state: &Snapshot) -> bool {
        self.seen == fingerprint(state).to_string()
    }

    /// `None`, wenn eine Kennung darin ungültig ist.
    pub fn into_actions(self) -> Option<Vec<(ObjectRef, Action)>> {
        self.actions
            .into_iter()
            .map(|write| {
                let object = ObjectRef {
                    project: write.project.parse().ok()?,
                    object: write.object.parse().ok()?,
                };
                Some((object, write.action.into_action()?))
            })
            .collect()
    }
}

/// Bitte der Oberfläche, Antworten auf Konflikte zu speichern.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DecideRequest {
    /// Wie bei [`WriteRequest`].
    seen: String,
    /// Jede wie von [`encode_decision`]. Die App übernimmt nur die Auswahl.
    decisions: Vec<String>,
}

impl DecideRequest {
    pub fn new(seen: &Snapshot, decisions: Vec<Decision>) -> Self {
        Self {
            seen: fingerprint(seen).to_string(),
            decisions: decisions
                .into_iter()
                .map(|decision| {
                    encode_decision(&DecisionEntry {
                        decision,
                        confirmed: false,
                        state: SyncState::default(),
                        signature: None,
                        may_resolve: false,
                        receipt: None,
                    })
                })
                .collect(),
        }
    }

    /// Kannte die Oberfläche genau diesen Stand?
    pub fn has_seen(&self, state: &Snapshot) -> bool {
        self.seen == fingerprint(state).to_string()
    }

    /// `None`, wenn eine Entscheidung darin ungültig ist.
    pub fn into_choices(self) -> Option<Vec<Choice>> {
        let choice = |text: &String| Some(decode_decision(text)?.decision.choice);
        self.decisions.iter().map(choice).collect()
    }
}

/// Antwort der App.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Answer {
    /// Gilt die Bitte als erfüllt? `false` heißt: Die Oberfläche kannte nicht
    /// den neuesten Stand. Es wurde nichts gespeichert.
    pub done: bool,
    /// Alle gespeicherten Änderungen, jede wie von [`crate::encode`].
    pub entries: Vec<String>,
    /// Alle gespeicherten Entscheidungen, jede wie von [`encode_decision`].
    pub decisions: Vec<String>,
    /// Kennung dieses Rechners.
    pub device: String,
    /// Wer hier Änderungen schreibt.
    pub author: String,
    /// Darf diese Person Konflikte entscheiden, soweit die App weiß?
    pub may_resolve: bool,
    /// Projekte, in denen für dieses Recht etwas anderes gilt.
    pub resolves_in: BTreeMap<String, bool>,
    /// Bekannte Namen, die Kennung der Person ist der Schlüssel.
    pub names: BTreeMap<String, String>,
    /// Wer gesperrt oder gelöscht ist, mit demselben Schlüssel.
    pub absent: BTreeMap<String, Absence>,
    /// Material in verborgenen Projekten, geschrieben von
    /// `ep_sync::hidden_bookings_to_json`.
    pub hidden_bookings: String,
}

/// Unterscheidet Stände, in denen Verschiedenes gelten kann.
///
/// Kennungen sind zufällig, darum hat praktisch jede Auswahl von Änderungen und
/// Entscheidungen ihren eigenen Wert. Die Reihenfolge spielt keine Rolle.
fn fingerprint(state: &Snapshot) -> Id {
    let changes = state.history.iter().map(|(change, _)| {
        // Ob jemand entscheiden durfte, erfährt das Gerät manchmal erst später.
        let id = change.id.as_u128();
        id.rotate_left(u32::from(state.could_resolve(change)))
    });
    let decisions = state.decisions.iter().map(|decision| {
        let kept = decision.choice.keep.as_u128().rotate_left(2);
        kept ^ decision.choice.conflict.as_u128().rotate_left(3)
    });
    Id::from_u128(changes.chain(decisions).fold(0, |all, id| all ^ id))
}

#[cfg(test)]
mod tests {
    use ep_core::{Change, ChangeContent, Scope, Timestamp, WallTime};
    use proptest::{collection::vec, prelude::*};

    use super::*;
    use crate::{
        Account, Entry,
        entry::tests::{any_action, any_id},
    };

    const OBJECT: ObjectRef = ObjectRef {
        project: Id::from_u128(1),
        object: Id::from_u128(1),
    };

    fn stamp() -> Timestamp {
        Timestamp::from_parts(WallTime::from_unix_millis(1), 0, Id::from_u128(2))
    }

    fn entry(id: u128, may_resolve: bool) -> Entry {
        Entry {
            change: Change {
                content: ChangeContent {
                    timestamp: stamp(),
                    id: Id::from_u128(id),
                    author: Id::from_u128(3),
                    object: OBJECT,
                    action: Action::Delete,
                    seen: [].into(),
                    seen_decisions: [].into(),
                },
                signature: None,
            },
            confirmed: true,
            may_resolve,
            state: SyncState::default(),
            receipt: None,
        }
    }

    fn state(ids: &[u128]) -> Snapshot {
        let entries = ids.iter().map(|id| entry(*id, false));
        Snapshot::new(Account::default(), entries, [])
    }

    fn decision(keep: u128) -> Decision {
        Decision {
            timestamp: stamp(),
            author: Id::from_u128(3),
            choice: Choice {
                conflict: Id::from_u128(9),
                object: OBJECT,
                scope: Scope::Deletion,
                contenders: [Id::from_u128(10), Id::from_u128(11)].into(),
                keep: Id::from_u128(keep),
            },
        }
    }

    fn decided(keep: u128) -> Snapshot {
        let decision = DecisionEntry {
            decision: decision(keep),
            confirmed: true,
            state: SyncState::default(),
            signature: None,
            may_resolve: false,
            receipt: None,
        };
        let entries = [entry(10, false), entry(11, false)];
        Snapshot::new(Account::default(), entries, [decision])
    }

    proptest! {
        #[test]
        fn requests_survive_round_trip(
            actions in vec(((any_id(), any_id()), any_action()), 0..4),
        ) {
            let actions: Vec<_> = actions
                .into_iter()
                .map(|((project, object), action)| (ObjectRef { project, object }, action))
                .collect();
            let request = WriteRequest::new(&Snapshot::default(), &actions);
            let text = serde_json::to_string(&request).unwrap();
            let received: WriteRequest = serde_json::from_str(&text).unwrap();
            prop_assert_eq!(received.into_actions(), Some(actions));
        }
    }

    #[test]
    fn choices_survive_round_trip() {
        let request = DecideRequest::new(&state(&[10]), vec![decision(10), decision(11)]);
        let text = serde_json::to_string(&request).unwrap();
        let received: DecideRequest = serde_json::from_str(&text).unwrap();
        assert!(received.has_seen(&state(&[10])) && !received.has_seen(&state(&[11])));
        let choices = [decision(10).choice, decision(11).choice];
        assert_eq!(received.into_choices().unwrap(), choices);
    }

    #[test]
    fn only_the_same_state_counts_as_seen() {
        let request = WriteRequest::new(&state(&[10, 11]), &[]);
        assert!(request.has_seen(&state(&[10, 11])));
        assert!(request.has_seen(&state(&[11, 10])));
        for other in [&[][..], &[10], &[10, 12], &[10, 11, 12]] {
            assert!(!request.has_seen(&state(other)), "{other:?}");
        }
        let entries = [entry(10, true), entry(11, false)];
        let known_right = Snapshot::new(Account::default(), entries, []);
        assert!(!request.has_seen(&known_right));
        assert!(!request.has_seen(&decided(10)));
        assert!(!WriteRequest::new(&decided(10), &[]).has_seen(&decided(11)));
    }

    #[test]
    fn invalid_ids_are_noticed() {
        let mut request = WriteRequest::new(&Snapshot::default(), &[(OBJECT, Action::Delete)]);
        request.actions[0].object = "1".to_owned();
        assert_eq!(request.into_actions(), None);
    }
}
