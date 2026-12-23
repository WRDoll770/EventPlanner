//! Leitung je Stromkreis. Sie steht als eigenes Feld bei der Zuleitung, denn
//! Stromkreise sind keine eigenen Objekte.

use ep_core::{Action, History, Id, ObjectRef, ObjectState, UpdateError, Value};
use planner_core::model::{Cable, Feed};

use crate::{
    field::CIRCUIT_CABLE_PREFIX,
    find, object,
    record::{cable_value, read_cable, set, value},
};

/// Die Leitung, wie sie gerade gespeichert ist.
///
/// `None`, wenn es den Stromkreis nicht gibt. Ohne Angaben ist die Leitung leer.
pub fn circuit_cable(history: &History, project: Id, circuit: &str) -> Option<Cable> {
    let (feed, name) = place(history, project, circuit)?;
    let state = history.object_state(feed)?;
    Some(read_cable(value(&state, &name)))
}

/// Aktionen, die die Leitung eines Stromkreises ändern.
///
/// `before` ist der Stand, den die Person gesehen hat. Im Fehlerfall steht die
/// jetzige Leitung in [`UpdateError::ChangedMeanwhile`].
pub fn update_circuit_cable(
    history: &History,
    project: Id,
    circuit: &str,
    before: &Cable,
    new: &Cable,
) -> Result<Vec<(ObjectRef, Action)>, UpdateError<Cable>> {
    let (feed, name) = place(history, project, circuit).ok_or(UpdateError::Deleted)?;
    let now = circuit_cable(history, project, circuit).ok_or(UpdateError::Deleted)?;
    let [before, stored, new] = [before, &now, new].map(cable_value);
    if new == before || new == stored {
        return Ok(Vec::new());
    }
    if stored != before {
        return Err(UpdateError::ChangedMeanwhile(vec![now]));
    }
    Ok(vec![(feed, set(&name, new))])
}

/// Zuleitung und Feld zu einem Stromkreis, den es gibt.
fn place(history: &History, project: Id, circuit: &str) -> Option<(ObjectRef, String)> {
    let (feed, rest) = circuit.split_once('/')?;
    let object = object(project, feed)?;
    let circuits = find::<Feed>(history, object)?.circuits(0);
    let exists = circuits.iter().any(|one| one.id == circuit);
    exists.then(|| (object, format!("{CIRCUIT_CABLE_PREFIX}{rest}")))
}

/// Alle eingetragenen Leitungen einer Zuleitung mit der Kennung des Stromkreises.
///
/// Darunter können Stromkreise sein, die es nicht mehr gibt, weil die Zuleitung
/// jetzt weniger hat. Der Rechenkern übergeht sie.
pub(crate) fn circuit_cables(feed: Id, state: &ObjectState<'_>) -> Vec<(String, Cable)> {
    let cable = |name: &str| {
        let rest = name.strip_prefix(CIRCUIT_CABLE_PREFIX)?;
        let stored = value(state, name).filter(|value| **value != Value::Empty)?;
        Some((format!("{feed}/{rest}"), read_cable(Some(stored))))
    };
    state
        .fields
        .keys()
        .filter_map(|field| cable(field.as_str()))
        .collect()
}
