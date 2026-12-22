use std::collections::BTreeMap;

use ep_core::{Action, History, Id, ObjectRef, Value};
use planner_core::{import::Import, model::Fixture};

use crate::{
    field::{FIXTURE_ORIGIN, TYPE_ORIGIN},
    record::{create, from_state, set, value},
};

/// Was beim Übernehmen einer Datei herauskommt.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Merged {
    pub changes: Vec<(ObjectRef, Action)>,
    pub added: usize,
    /// Geräte, die schon da sind. Sie bleiben, wie sie sind.
    pub known: usize,
}

/// Fügt die Geräte einer Datei hinzu, ohne vorhandene Angaben anzufassen.
///
/// Dieselbe Datei darf man zweimal laden: Geräte und Gerätetypen werden an der
/// Kennung aus der Datei wiedererkannt. `new_id` muss jedes Mal eine neue
/// zufällige Kennung liefern.
pub fn merge<E>(
    history: &History,
    project: Id,
    import: &Import,
    mut new_id: impl FnMut() -> Result<Id, E>,
) -> Result<Merged, E> {
    let mut types: BTreeMap<String, Id> = BTreeMap::new();
    let mut fixtures: BTreeMap<String, Vec<Fixture>> = BTreeMap::new();
    for (object, state) in &history.state() {
        if object.project != project || state.is_deleted() {
            continue;
        }
        if let Some(Value::Text(origin)) = value(state, TYPE_ORIGIN) {
            types.insert(origin.clone(), object.object);
        }
        if let Some(Value::Text(origin)) = value(state, FIXTURE_ORIGIN) {
            let known = fixtures.entry(origin.clone()).or_default();
            known.extend(from_state(object.object, state));
        }
    }

    let mut merged = Merged::default();
    let mut add = |object, mut actions: Vec<Action>, field, origin: &str| {
        actions.push(set(field, Value::Text(origin.to_owned())));
        let object = ObjectRef { project, object };
        let actions = actions.into_iter().map(|action| (object, action));
        merged.changes.extend(actions);
    };
    let (mut added, mut known) = (0, 0);
    for fixture in &import.fixtures {
        let is_known = fixtures
            .get(&fixture.id)
            .is_some_and(|known| known.iter().any(|known| is_same(known, fixture)));
        if is_known {
            known += 1;
            continue;
        }
        // Groß- und Kleinschreibung der GDTF-Datei zählt auch beim Lesen nicht.
        let origin = fixture.type_id.to_lowercase();
        let type_id = match types.get(&origin) {
            Some(id) => *id,
            None => {
                let id = new_id()?;
                let found = import.types.iter().find(|one| one.id == fixture.type_id);
                let actions = create(&found.cloned().unwrap_or_default());
                add(id, actions, TYPE_ORIGIN, &origin);
                types.insert(origin, id);
                id
            }
        };
        let new = Fixture {
            type_id: type_id.to_string(),
            ..fixture.clone()
        };
        add(new_id()?, create(&new), FIXTURE_ORIGIN, &fixture.id);
        added += 1;
    }
    (merged.added, merged.known) = (added, known);
    Ok(merged)
}

/// Fehlt in der Datei die Kennung, vergibt der Import eine Nummer. Die kann in
/// einer anderen Datei ein anderes Gerät meinen, darum zählen dann auch Name
/// und Nummer. Lieber eines zu viel als eines, das unbemerkt fehlt.
fn is_same(known: &Fixture, found: &Fixture) -> bool {
    !found.id.starts_with("mvr-") || (known.name == found.name && known.fid == found.fid)
}
