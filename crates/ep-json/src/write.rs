//! Was die Oberfläche der Desktop-App schickt und was sie zurückbekommt.

use ep_core::{Action, History, Id, ObjectRef};
use serde::{Deserialize, Serialize};

use crate::entry::StoredAction;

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
    pub fn new(seen: &History, actions: &[(ObjectRef, Action)]) -> Self {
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
    pub fn has_seen(&self, history: &History) -> bool {
        self.seen == fingerprint(history).to_string()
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

/// Antwort der App.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Answer {
    /// Gilt die Bitte als erfüllt? `false` heißt: Die Oberfläche kannte nicht
    /// den neuesten Stand. Es wurde nichts gespeichert.
    pub done: bool,
    /// Alle gespeicherten Änderungen, jede wie von [`crate::encode`].
    pub entries: Vec<String>,
    /// Kennung dieses Rechners.
    pub device: String,
    /// Wer hier Änderungen schreibt.
    pub author: String,
}

/// Unterscheidet Stände mit verschiedenen Änderungen.
///
/// Kennungen sind zufällig, darum hat praktisch jede Auswahl von Änderungen
/// ihren eigenen Wert. Die Reihenfolge spielt keine Rolle.
fn fingerprint(history: &History) -> Id {
    let ids = history.iter().map(|(change, _)| change.id.as_u128());
    Id::from_u128(ids.fold(0, |all, id| all ^ id))
}

#[cfg(test)]
mod tests {
    use ep_core::{Change, WallTime};
    use proptest::{collection::vec, prelude::*};

    use super::*;
    use crate::entry::tests::{any_action, any_id};

    const OBJECT: ObjectRef = ObjectRef {
        project: Id::from_u128(1),
        object: Id::from_u128(1),
    };

    fn history(ids: &[u128]) -> History {
        let mut history = History::default();
        for id in ids {
            let content = history
                .next_change(
                    Id::from_u128(*id),
                    WallTime::from_unix_millis(1),
                    Id::from_u128(2),
                    Id::from_u128(3),
                    OBJECT,
                    Action::Delete,
                )
                .unwrap();
            history.insert(Change {
                content,
                signature: None,
            });
        }
        history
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
            let request = WriteRequest::new(&History::default(), &actions);
            let text = serde_json::to_string(&request).unwrap();
            let received: WriteRequest = serde_json::from_str(&text).unwrap();
            prop_assert_eq!(received.into_actions(), Some(actions));
        }
    }

    #[test]
    fn only_the_same_changes_count_as_seen() {
        let request = WriteRequest::new(&history(&[10, 11]), &[]);
        assert!(request.has_seen(&history(&[10, 11])));
        assert!(request.has_seen(&history(&[11, 10])));
        for other in [&[][..], &[10], &[10, 12], &[10, 11, 12]] {
            assert!(!request.has_seen(&history(other)), "{other:?}");
        }
    }

    #[test]
    fn invalid_ids_are_noticed() {
        let mut request = WriteRequest::new(&History::default(), &[(OBJECT, Action::Delete)]);
        request.actions[0].object = "1".to_owned();
        assert_eq!(request.into_actions(), None);
    }
}
