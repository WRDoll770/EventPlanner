use std::collections::{BTreeMap, BTreeSet};

use ep_core::{Action, History, Id, ObjectRef, Project};
use planner_core::{
    model::{self, Fixture},
    power::{self, PowerOutcome, PowerReport},
    voltage_drop::DropStatus,
};

use crate::{
    cable::circuit_cables,
    find, object,
    record::{from_state, update},
};

/// Liest den Plan eines Projekts, alles nach Namen sortiert.
///
/// Nodes und DMX-Linien speichert dieses Paket noch nicht.
pub fn load(history: &History, project: Id) -> model::Project {
    let mut plan = model::Project {
        settings: find(history, Project::object(project)).unwrap_or_default(),
        ..Default::default()
    };
    for (object, state) in &history.state() {
        if object.project != project {
            continue;
        }
        let id = object.object;
        if let Some(feed) = from_state(id, state) {
            plan.feeds.push(feed);
            plan.circuit_cables.extend(circuit_cables(id, state));
        }
        plan.types.extend(from_state(id, state));
        plan.fixtures.extend(from_state(id, state));
    }
    // Bei gleichem Namen entscheidet die Kennung, damit die Reihenfolge feststeht.
    plan.feeds
        .sort_by_cached_key(|feed| (natural_key(&feed.name), feed.id.clone()));
    plan.types
        .sort_by_cached_key(|one| (natural_key(&one.name), one.mode.clone(), one.id.clone()));
    plan.fixtures.sort_by_cached_key(|fixture| {
        (
            natural_key(&fixture.name),
            natural_key(&fixture.fid),
            fixture.id.clone(),
        )
    });
    plan
}

/// Zum Sortieren so, wie Menschen es erwarten: „Spot 2“ vor „Spot 10“.
pub fn natural_key(text: &str) -> Vec<(String, u64)> {
    let mut parts = vec![(String::new(), 0_u64)];
    let mut in_number = false;
    for char in text.trim().to_lowercase().chars() {
        let digit = char.to_digit(10);
        if in_number && digit.is_none() {
            parts.push((String::new(), 0));
        }
        in_number = digit.is_some();
        if let Some(last) = parts.last_mut() {
            match digit {
                Some(digit) => last.1 = last.1.saturating_mul(10).saturating_add(digit.into()),
                None => last.0.push(char),
            }
        }
    }
    parts
}

/// Zum Beispiel „Bühne L1.2“ oder „Bühne Drehstrom 1“. `None`, wenn es den
/// Stromkreis nicht mehr gibt.
pub fn circuit_label(plan: &model::Project, circuit: &str) -> Option<String> {
    plan.feeds.iter().enumerate().find_map(|(index, feed)| {
        let circuits = feed.circuits(index);
        let circuit = circuits.iter().find(|one| one.id == circuit)?;
        Some(match circuit.phase {
            Some(phase) => format!("{} L{}.{}", feed.name, phase + 1, circuit.number),
            None => format!("{} Drehstrom {}", feed.name, circuit.number),
        })
    })
}

/// Bei wie vielen Stromkreisen der Spannungsfall ein Ergebnis hat, und wie viele
/// Stromkreise mit Geräten es gibt. Auch Geräte ohne bekannte Leistung zählen.
pub fn checked_circuits(plan: &model::Project, report: &PowerReport) -> (usize, usize) {
    let used: BTreeSet<&str> = plan
        .fixtures
        .iter()
        .filter_map(|fixture| fixture.circuit.as_deref())
        .collect();
    let used = report
        .circuits
        .iter()
        .filter(|one| used.contains(one.id.as_str()));
    let is_checked = |one: &&_| {
        let one: &power::CircuitLoad = one;
        one.voltage_drop.status != DropStatus::NotChecked
    };
    (used.clone().filter(is_checked).count(), used.count())
}

/// Neue Geräte eines Typs mit fortlaufenden Namen, eines je Kennung.
pub fn new_fixtures(
    plan: &model::Project,
    kind: &model::FixtureType,
    ids: impl IntoIterator<Item = Id>,
) -> Vec<(Id, Fixture)> {
    let prefix = format!("{} ", kind.name);
    let last = plan
        .fixtures
        .iter()
        .filter_map(|fixture| fixture.name.strip_prefix(&prefix)?.parse::<u32>().ok())
        .max()
        .unwrap_or(0);
    ids.into_iter()
        .zip(1..)
        .map(|(id, number)| {
            let fixture = Fixture {
                id: id.to_string(),
                name: format!("{prefix}{}", last.saturating_add(number)),
                type_id: kind.id.clone(),
                patch: vec![None; kind.channels.len()],
                ..Default::default()
            };
            (id, fixture)
        })
        .collect()
}

/// Verteilt alle Geräte, die niemand von Hand zugeordnet hat.
///
/// Liefert nur, was sich dadurch ändert.
pub fn suggest(project: Id, plan: &model::Project) -> (Vec<(ObjectRef, Action)>, PowerOutcome) {
    let mut suggested = plan.clone();
    let outcome = power::suggest(&mut suggested);
    let before: BTreeMap<&str, &Fixture> = plan
        .fixtures
        .iter()
        .map(|fixture| (fixture.id.as_str(), fixture))
        .collect();
    let mut changes = Vec::new();
    for fixture in &suggested.fixtures {
        let known = before.get(fixture.id.as_str()).copied();
        if let (Some(object), Some(known)) = (object(project, &fixture.id), known) {
            // Mit demselben Stand davor und jetzt gibt es keinen Widerspruch.
            let actions = update(known, Some(known), fixture).unwrap_or_default();
            changes.extend(actions.into_iter().map(|action| (object, action)));
        }
    }
    (changes, outcome)
}
