//! DMX-Kabel: vorschlagen, umhängen und als Änderungen speichern.

use std::{collections::BTreeSet, fmt};

use ep_core::{Action, Id, ObjectRef};
use planner_core::{
    dmx::{self, universes_of},
    model::{Fixture, Line, Node, Project},
};

use crate::{
    object,
    plan::fixture_changes,
    record::{create, update},
};

/// Woher das Kabel zu einem Gerät kommt.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Place {
    /// Von einem freien Ausgang, dort beginnt eine neue Linie.
    Output { node: String, port: usize },
    /// Am Anfang dieser vorhandenen Linie.
    Start(String),
    /// Direkt hinter diesem Gerät.
    Behind(String),
}

/// Warum ein Kabel so nicht geht.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CableError {
    /// Gerät, Node oder Linie gibt es nicht mehr.
    Gone,
    NeedsFixture,
    /// Das Gerät hat noch keine Adresse, also ist das Universum unbekannt.
    NoAddress(String),
    /// Das Gerät hat keine Adresse in diesem Universum.
    WrongUniverse(String, u32),
    /// Das Gerät, von dem das Kabel kommen soll, hängt selbst an nichts.
    SourceUnwired(String),
    /// Am Node ist nichts frei, das zu diesem Universum passt.
    NoFreeOutput(String, u32),
    OutputTaken,
    AlreadyThere,
}

impl std::error::Error for CableError {}

impl fmt::Display for CableError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Gone => f.write_str("Das gibt es inzwischen nicht mehr."),
            Self::NeedsFixture => {
                f.write_str("Ein Kabel verbindet einen Node mit einem Gerät oder zwei Geräte.")
            }
            Self::NoAddress(name) => write!(
                f,
                "{name} hat noch keine Adresse. Trag sie ein oder berechne einen Vorschlag."
            ),
            Self::WrongUniverse(name, universe) => write!(
                f,
                "{name} hat keine Adresse in Universum {universe}. Ändere zuerst die Adresse."
            ),
            Self::SourceUnwired(name) => write!(
                f,
                "{name} hängt noch an keinem Node. Zieh zuerst ein Kabel vom Node dorthin."
            ),
            Self::NoFreeOutput(name, universe) => {
                write!(
                    f,
                    "{name} hat keinen freien Ausgang für Universum {universe}."
                )
            }
            Self::OutputTaken => f.write_str("Dieser Ausgang ist inzwischen belegt."),
            Self::AlreadyThere => f.write_str("Dieses Kabel gibt es schon."),
        }
    }
}

fn fixture<'a>(plan: &'a Project, id: &str) -> Option<&'a Fixture> {
    plan.fixtures.iter().find(|one| one.id == id)
}

fn node<'a>(plan: &'a Project, id: &str) -> Option<&'a Node> {
    plan.nodes.iter().find(|one| one.id == id)
}

fn universes(plan: &Project, fixture: &Fixture) -> BTreeSet<u32> {
    let kind = plan.types.iter().find(|kind| kind.id == fixture.type_id);
    kind.map(|kind| universes_of(fixture, kind))
        .unwrap_or_default()
}

/// Das Gerät davor. Gelöschte Geräte zählen nicht.
fn before<'a>(plan: &Project, line: &'a Line, id: &str) -> Option<&'a str> {
    let end = line.fixtures.iter().position(|one| one == id)?;
    let mut earlier = line.fixtures[..end].iter().rev();
    let known = earlier.find(|one| fixture(plan, one).is_some())?;
    Some(known)
}

/// Zum Beispiel „Dimmerland Ausgang 2“.
pub fn output_label(plan: &Project, id: &str, port: usize) -> String {
    match node(plan, id) {
        Some(node) => format!("{} Ausgang {}", node.name, port + 1),
        None => "Linie ohne Node".to_owned(),
    }
}

/// Woran das Gerät in diesem Universum hängt.
pub fn place_of(plan: &Project, id: &str, universe: u32) -> Option<Place> {
    let line = plan
        .lines
        .iter()
        .find(|line| line.universe == universe && line.fixtures.iter().any(|one| one == id))?;
    Some(match before(plan, line, id) {
        Some(before) => Place::Behind(before.to_owned()),
        None => Place::Start(line.id.clone()),
    })
}

/// Alle Stellen, an die das Gerät in diesem Universum passt, mit Text dazu.
pub fn places(plan: &Project, id: &str, universe: u32) -> Vec<(Place, String)> {
    let mut places = Vec::new();
    for line in plan.lines.iter().filter(|line| line.universe == universe) {
        let output = output_label(plan, &line.node, line.port);
        places.push((
            Place::Start(line.id.clone()),
            format!("Am Anfang, {output}"),
        ));
        for other in line.fixtures.iter().filter(|other| *other != id) {
            if let Some(other) = fixture(plan, other) {
                let text = format!("Hinter {}, {output}", numbered(other));
                places.push((Place::Behind(other.id.clone()), text));
            }
        }
    }
    for node in &plan.nodes {
        for port in free_outputs(plan, node, universe) {
            let place = Place::Output {
                node: node.id.clone(),
                port,
            };
            places.push((place, format!("{} Ausgang {}, frei", node.name, port + 1)));
        }
    }
    places
}

fn numbered(fixture: &Fixture) -> String {
    if fixture.fid.is_empty() {
        fixture.name.clone()
    } else {
        format!("{} ({})", fixture.name, fixture.fid)
    }
}

/// Freie Ausgänge, zuerst die fest auf dieses Universum eingestellten.
fn free_outputs(plan: &Project, node: &Node, universe: u32) -> Vec<usize> {
    let is_free = |port: usize| {
        let mut lines = plan.lines.iter();
        !lines.any(|line| line.node == node.id && line.port == port)
    };
    let with = |wanted: Option<u32>| {
        let ports = node.ports.iter().enumerate();
        ports.filter(move |(port, set)| **set == wanted && is_free(*port))
    };
    let ports = with(Some(universe)).chain(with(None));
    ports.map(|(port, _)| port).collect()
}

/// Hängt ein Gerät an eine andere Stelle und liefert alle Linien danach.
///
/// Es zieht allein um. Was vorher davor und dahinter hing, wird miteinander
/// verbunden, sodass sonst kein Gerät sein Signal verliert. Ohne `place` hängt
/// das Gerät danach an nichts. Der nächste Vorschlag lässt die neue Linie stehen.
pub fn connect(
    plan: &Project,
    id: &str,
    universe: u32,
    place: Option<&Place>,
) -> Result<Vec<Line>, CableError> {
    let moved = fixture(plan, id).ok_or(CableError::Gone)?;
    let addressed = universes(plan, moved);
    if place.is_some() && !addressed.is_empty() && !addressed.contains(&universe) {
        return Err(CableError::WrongUniverse(moved.name.clone(), universe));
    }
    let mut lines = plan.lines.clone();
    let target = match place {
        None => None,
        Some(Place::Output { node: at, port }) => {
            let at = node(plan, at).ok_or(CableError::Gone)?;
            if !free_outputs(plan, at, universe).contains(port) {
                return Err(CableError::OutputTaken);
            }
            lines.push(Line {
                node: at.id.clone(),
                port: *port,
                universe,
                ..Default::default()
            });
            Some((lines.len() - 1, None))
        }
        Some(Place::Start(line)) => {
            let is_line = |one: &Line| one.id == *line && one.universe == universe;
            let index = lines.iter().position(is_line).ok_or(CableError::Gone)?;
            Some((index, None))
        }
        Some(Place::Behind(other)) if other == id => return Err(CableError::AlreadyThere),
        Some(Place::Behind(other)) => {
            let source = fixture(plan, other).ok_or(CableError::Gone)?;
            let is_line = |one: &Line| one.universe == universe && one.fixtures.contains(other);
            let index = lines.iter().position(is_line);
            let index = index.ok_or_else(|| CableError::SourceUnwired(source.name.clone()))?;
            Some((index, Some(other)))
        }
    };

    let mut left = BTreeSet::new();
    for (index, line) in lines.iter_mut().enumerate() {
        // Ohne Adresse gehört das Gerät zu keinem Universum, dann zählt nur das neue Kabel.
        if line.universe == universe || addressed.is_empty() {
            let count = line.fixtures.len();
            line.fixtures.retain(|one| one != id);
            if line.fixtures.len() < count {
                left.insert(index);
            }
        }
    }
    if let Some((index, behind)) = target {
        let line = &mut lines[index];
        let position = line.fixtures.iter().position(|one| Some(one) == behind);
        let position = position.map_or(0, |position| position + 1);
        line.fixtures.insert(position, id.to_owned());
        line.locked = true;
    }
    // Eine Linie, an der nichts mehr hängt, macht nur den Ausgang unbrauchbar.
    let mut index = 0;
    lines.retain(|line| {
        let is_empty = !line.fixtures.iter().any(|one| fixture(plan, one).is_some());
        index += 1;
        !(is_empty && left.contains(&(index - 1)))
    });
    Ok(lines)
}

/// Was passiert, wenn jemand in der Draufsicht ein Kabel zieht.
///
/// Beide Enden sind Kennungen von Geräten oder Nodes. Bei Geräten kommt das
/// zweite direkt hinter das erste.
pub fn draw_cable(plan: &Project, from: &str, to: &str) -> Result<Vec<Line>, CableError> {
    // Vom Gerät zum Node ist dasselbe Kabel wie umgekehrt.
    let (from, to) = if node(plan, to).is_some() {
        (to, from)
    } else {
        (from, to)
    };
    if from == to || node(plan, to).is_some() {
        return Err(CableError::NeedsFixture);
    }
    let target = fixture(plan, to).ok_or(CableError::Gone)?;
    let wanted = universes(plan, target);
    let Some(from_node) = node(plan, from) else {
        let source = fixture(plan, from).ok_or(CableError::Gone)?;
        let lines = plan
            .lines
            .iter()
            .filter(|line| line.fixtures.iter().any(|one| one == from));
        let sources: Vec<u32> = lines.map(|line| line.universe).collect();
        let first = *sources
            .first()
            .ok_or_else(|| CableError::SourceUnwired(source.name.clone()))?;
        let fitting: Vec<u32> = sources
            .into_iter()
            .filter(|universe| wanted.is_empty() || wanted.contains(universe))
            .collect();
        if fitting.is_empty() {
            return Err(CableError::WrongUniverse(target.name.clone(), first));
        }
        let place = Place::Behind(from.to_owned());
        let universe = fitting
            .into_iter()
            .find(|universe| place_of(plan, to, *universe).as_ref() != Some(&place))
            .ok_or(CableError::AlreadyThere)?;
        return connect(plan, to, universe, Some(&place));
    };

    let first = *wanted
        .first()
        .ok_or_else(|| CableError::NoAddress(target.name.clone()))?;
    let own = |universe: u32| {
        let mut lines = plan.lines.iter();
        lines.find(|line| line.node == from && line.universe == universe)
    };
    let is_there = |universe: &u32| match place_of(plan, to, *universe) {
        Some(Place::Start(line)) => {
            let mut lines = plan.lines.iter();
            lines.any(|one| one.id == line && one.node == from)
        }
        _ => false,
    };
    let open: Vec<u32> = wanted.into_iter().filter(|one| !is_there(one)).collect();
    if open.is_empty() {
        return Err(CableError::AlreadyThere);
    }
    for universe in open {
        let port = free_outputs(plan, from_node, universe).first().copied();
        let place = match (port, own(universe)) {
            (Some(port), _) => Place::Output {
                node: from.to_owned(),
                port,
            },
            (None, Some(line)) => Place::Start(line.id.clone()),
            (None, None) => continue,
        };
        return connect(plan, to, universe, Some(&place));
    }
    Err(CableError::NoFreeOutput(from_node.name.clone(), first))
}

/// Was sich an den Linien ändert. Linien mit unbekannter Kennung sind neu.
pub fn line_changes<E>(
    project: Id,
    before: &[Line],
    after: &[Line],
    mut new_id: impl FnMut() -> Result<Id, E>,
) -> Result<Vec<(ObjectRef, Action)>, E> {
    let mut changes = Vec::new();
    for line in before {
        if !after.iter().any(|one| one.id == line.id) {
            changes.extend(object(project, &line.id).map(|object| (object, Action::Delete)));
        }
    }
    for line in after {
        let known = before.iter().find(|one| one.id == line.id);
        let known = known.and_then(|known| Some((object(project, &line.id)?, known)));
        let (object, actions) = match known {
            // Mit demselben Stand davor und jetzt gibt es keinen Widerspruch.
            Some((object, known)) => (object, update(known, Some(known), line).unwrap_or_default()),
            None => (
                ObjectRef {
                    project,
                    object: new_id()?,
                },
                create(line),
            ),
        };
        changes.extend(actions.into_iter().map(|action| (object, action)));
    }
    Ok(changes)
}

/// Ein Vorschlag für Adressen und Linien.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Suggested {
    pub changes: Vec<(ObjectRef, Action)>,
    /// So viele Geräte haben danach keinen freien Ausgang gefunden.
    pub without_output: usize,
}

/// Vergibt fehlende Adressen und verkabelt alles, was niemand von Hand verkabelt hat.
///
/// Vorhandene Adressen bleiben. Liefert nur, was sich dadurch ändert.
pub fn suggest_dmx<E>(
    project: Id,
    plan: &Project,
    new_id: impl FnMut() -> Result<Id, E>,
) -> Result<Suggested, E> {
    let mut suggested = plan.clone();
    dmx::autopatch(&mut suggested);
    let outcome = dmx::suggest(&mut suggested);
    // Der Rechenkern vergibt eigene Kennungen. Eine Linie am selben Ausgang
    // bleibt dieselbe, sonst wüchse der Verlauf mit jedem Vorschlag.
    for line in suggested.lines.iter_mut().filter(|line| !line.locked) {
        let same = plan
            .lines
            .iter()
            .find(|one| !one.locked && one.node == line.node && one.port == line.port);
        line.id = same.map(|same| same.id.clone()).unwrap_or_default();
    }
    let mut changes = fixture_changes(project, plan, &suggested);
    changes.extend(line_changes(
        project,
        &plan.lines,
        &suggested.lines,
        new_id,
    )?);
    Ok(Suggested {
        changes,
        without_output: outcome.no_port.iter().map(|(_, count)| count).sum(),
    })
}
