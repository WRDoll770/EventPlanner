use std::collections::{BTreeMap, BTreeSet};

use ep_core::{Action, History, Id, ObjectRef, Value};
use planner_core::{
    import::Import,
    model::{Fixture, Line, Node},
};

use crate::{
    field::{FIXTURE_ORIGIN, NODE_ORIGIN, TYPE_ORIGIN},
    load,
    record::{create, from_state, set, value},
};

/// Was beim Übernehmen einer Datei herauskommt.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Merged {
    pub changes: Vec<(ObjectRef, Action)>,
    pub added: usize,
    /// Geräte, die schon da sind. Sie bleiben, wie sie sind.
    pub known: usize,
    /// Neue DMX-Linien.
    pub lines: usize,
    /// Linien, die fehlen, weil mindestens ein Gerät darin schon verkabelt ist.
    pub known_lines: usize,
}

/// Fügt die Geräte und DMX-Kabel einer Datei hinzu, ohne vorhandene Angaben anzufassen.
///
/// Dieselbe Datei darf man zweimal laden: Geräte, Gerätetypen und Nodes werden
/// an der Kennung aus der Datei wiedererkannt. Eine Linie kommt nur dazu, wenn
/// noch keines ihrer Geräte im selben Universum verkabelt ist. `new_id` muss jedes Mal eine neue
/// zufällige Kennung liefern.
pub fn merge<E>(
    history: &History,
    project: Id,
    import: &Import,
    mut new_id: impl FnMut() -> Result<Id, E>,
) -> Result<Merged, E> {
    let mut types: BTreeMap<String, Id> = BTreeMap::new();
    let mut fixtures: BTreeMap<String, Vec<Fixture>> = BTreeMap::new();
    let mut nodes: BTreeMap<String, Vec<Node>> = BTreeMap::new();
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
        if let Some(Value::Text(origin)) = value(state, NODE_ORIGIN) {
            let known = nodes.entry(origin.clone()).or_default();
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
    // Kennung in der Datei zu Kennung im Projekt.
    let mut placed: BTreeMap<&str, String> = BTreeMap::new();
    for fixture in &import.fixtures {
        let same = fixtures
            .get(&fixture.id)
            .and_then(|known| known.iter().find(|known| is_same(known, fixture)));
        if let Some(same) = same {
            placed.insert(&fixture.id, same.id.clone());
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
        let id = new_id()?;
        add(id, create(&new), FIXTURE_ORIGIN, &fixture.id);
        placed.insert(&fixture.id, id.to_string());
        added += 1;
    }

    let plan = load(history, project);
    let wired: BTreeSet<(&str, u32)> = plan
        .lines
        .iter()
        .flat_map(|line| {
            line.fixtures
                .iter()
                .map(|one| (one.as_str(), line.universe))
        })
        .collect();
    let used: BTreeSet<(&str, usize)> = plan
        .lines
        .iter()
        .map(|line| (line.node.as_str(), line.port))
        .collect();
    // Je Node aus der Datei die Kennung im Projekt und die Zahl der Ausgänge.
    let mut own_nodes: BTreeMap<&str, (String, usize)> = BTreeMap::new();
    let (mut new_lines, mut known_lines) = (Vec::new(), 0);
    for line in &import.lines {
        let ids = line.fixtures.iter();
        let ids: Vec<String> = ids
            .filter_map(|id| placed.get(id.as_str()).cloned())
            .collect();
        if ids.iter().any(|id| wired.contains(&(id, line.universe))) {
            known_lines += 1;
            continue;
        }
        if let Some(node) = import.nodes.iter().find(|node| node.id == line.node)
            && !own_nodes.contains_key(node.id.as_str())
        {
            let mut same = nodes.get(&node.id).into_iter().flatten();
            let own = match same.find(|known| is_same_node(known, node)) {
                Some(known) => (known.id.clone(), known.ports.len()),
                None => {
                    let id = new_id()?;
                    add(id, create(node), NODE_ORIGIN, &node.id);
                    (id.to_string(), node.ports.len())
                }
            };
            own_nodes.insert(&node.id, own);
        }
        // Ist der Ausgang inzwischen anders belegt, bleibt der Node offen.
        // Dann meldet der Plan die Linie, statt dass sie fehlt.
        let node = own_nodes
            .get(line.node.as_str())
            .filter(|(id, ports)| line.port < *ports && !used.contains(&(id, line.port)));
        let (node, port) = node.map_or_else(Default::default, |(id, _)| (id.clone(), line.port));
        new_lines.push(Line {
            node,
            port,
            fixtures: ids,
            ..line.clone()
        });
    }
    (merged.added, merged.known) = (added, known);
    (merged.lines, merged.known_lines) = (new_lines.len(), known_lines);
    for line in new_lines {
        let object = ObjectRef {
            project,
            object: new_id()?,
        };
        let actions = create(&line).into_iter();
        merged
            .changes
            .extend(actions.map(|action| (object, action)));
    }
    Ok(merged)
}

/// Fehlt in der Datei die Kennung, vergibt der Import eine Nummer. Die kann in
/// einer anderen Datei ein anderes Gerät meinen, darum zählen dann auch Name
/// und Nummer. Lieber eines zu viel als eines, das unbemerkt fehlt.
fn is_same(known: &Fixture, found: &Fixture) -> bool {
    !found.id.starts_with("mvr-") || (known.name == found.name && known.fid == found.fid)
}

/// Wie [`is_same`], für Nodes ohne eigene Kennung in der Datei.
fn is_same_node(known: &Node, found: &Node) -> bool {
    !found.id.starts_with("mvr-node-") || known.name == found.name
}
