use ep_core::{Action, History, Id, ObjectRef, Value};
use planner_core::model::FixtureType;

use crate::{
    field::TYPE_ORIGIN,
    load, new_fixtures,
    record::{create, from_state, set, value},
};

/// Der Gerätetyp im Projekt, zu dem Geräte aus einer GDTF-Datei dazukommen.
///
/// Er stammt aus derselben Datei oder heißt samt Modus genauso, etwa aus einer
/// MVR-Datei. Seine Kanäle müssen zur Datei passen. Kennt nur die Datei die
/// Leistung, zählt er nicht, denn sonst ginge ihre Angabe verloren.
pub fn known_type(history: &History, project: Id, kind: &FixtureType) -> Option<FixtureType> {
    let origin = origin(kind);
    let mut known: Vec<(bool, FixtureType)> = history
        .state()
        .iter()
        .filter(|(object, _)| object.project == project)
        .filter_map(|(object, state)| {
            let known: FixtureType = from_state(object.object, state)?;
            let is_same_origin =
                matches!(value(state, TYPE_ORIGIN), Some(Value::Text(text)) if *text == origin);
            let is_same_name = known.name == kind.name && known.mode == kind.mode;
            let fits =
                known.channels == kind.channels && (known.watts.is_some() || kind.watts.is_none());
            (fits && (is_same_origin || is_same_name)).then_some((is_same_origin, known))
        })
        .collect();
    // Bei mehreren gewinnt der aus derselben Datei, danach entscheidet die Kennung.
    known.sort_by(|(a_same, a), (b_same, b)| b_same.cmp(a_same).then_with(|| a.id.cmp(&b.id)));
    known.into_iter().next().map(|(_, known)| known)
}

/// Legt für jede Kennung in `ids` ein Gerät an, aus einem Modus einer GDTF-Datei.
///
/// Gibt es den Gerätetyp schon, siehe [`known_type`], bleibt er, wie er ist.
/// Sonst entsteht er mit der Kennung `type_id`.
pub fn add_from_gdtf(
    history: &History,
    project: Id,
    kind: &FixtureType,
    type_id: Id,
    ids: impl IntoIterator<Item = Id>,
) -> Vec<(ObjectRef, Action)> {
    let mut changes = Vec::new();
    let kind = known_type(history, project, kind).unwrap_or_else(|| {
        let mut actions = create(kind);
        actions.push(set(TYPE_ORIGIN, Value::Text(origin(kind))));
        let object = ObjectRef {
            project,
            object: type_id,
        };
        changes.extend(actions.into_iter().map(|action| (object, action)));
        FixtureType {
            id: type_id.to_string(),
            ..kind.clone()
        }
    });
    for (id, fixture) in new_fixtures(&load(history, project), &kind, ids) {
        let object = ObjectRef {
            project,
            object: id,
        };
        changes.extend(create(&fixture).into_iter().map(|action| (object, action)));
    }
    changes
}

/// Wie beim Übernehmen einer MVR-Datei zählt Groß- und Kleinschreibung nicht.
fn origin(kind: &FixtureType) -> String {
    kind.id.to_lowercase()
}
