//! Gelöschte Teile des Plans, die sich wiederherstellen lassen.

use ep_core::{Action, ChangeContent, History, Id, ObjectRef, ObjectState, Value};

use crate::{Part, field::FIXTURE_TYPE, record::value};

/// Was ein gelöschtes Objekt aus dem Plan war.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeletedPart {
    pub part: Part,
    /// `None`, wenn es keinen Namen hatte.
    pub name: Option<String>,
}

impl DeletedPart {
    /// `None`, wenn das Objekt nicht gelöscht ist, nicht zum Plan gehört oder
    /// allein nirgends zu sehen wäre: Ein Gerät braucht seinen Gerätetyp.
    pub fn find(history: &History, object: ObjectRef) -> Option<Self> {
        let state = history.object_state(object)?;
        let part = Part::of(history, object)?;
        let type_is_missing = || {
            fixture_type(object, &state)
                .and_then(|kind| history.object_state(kind))
                .is_none_or(|kind| kind.is_deleted())
        };
        if !state.is_deleted() || (part == Part::Fixture && type_is_missing()) {
            return None;
        }
        Some(Self {
            part,
            name: part.name(history, object),
        })
    }
}

/// Aktionen, die etwas wiederherstellen. Mit einem Gerätetyp kommen die Geräte
/// zurück, die beim selben Löschen verschwunden sind.
pub fn restore(history: &History, object: ObjectRef) -> Vec<(ObjectRef, Action)> {
    let deletion = history
        .object_state(object)
        .and_then(|state| state.deleted_by.map(together));
    let Some(deletion) = deletion else {
        return Vec::new();
    };
    let states = history.state();
    let fixtures = states.iter().filter(|(one, state)| {
        fixture_type(**one, state) == Some(object)
            && state.deleted_by.map(together) == Some(deletion)
    });
    std::iter::once(object)
        .chain(fixtures.map(|(fixture, _)| *fixture))
        .flat_map(|object| {
            let actions = history.restore(object);
            actions.into_iter().map(move |action| (object, action))
        })
        .collect()
}

/// Was zusammen gespeichert wird, hat dasselbe Gerät und dieselbe Uhrzeit.
fn together(deletion: &ChangeContent) -> (Id, ep_core::WallTime) {
    (deletion.device(), deletion.timestamp.time())
}

fn fixture_type(fixture: ObjectRef, state: &ObjectState<'_>) -> Option<ObjectRef> {
    let Some(Value::Id(kind)) = value(state, FIXTURE_TYPE) else {
        return None;
    };
    Some(ObjectRef {
        object: *kind,
        ..fixture
    })
}
