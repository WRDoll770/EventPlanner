//! Nodes und DMX-Linien speichern, vorschlagen und umhängen.

mod common;

use common::{PROJECT, Store, id, object};
use ep_core::{Action, Value};
use ep_planner::{
    CableError, LimitsDraft, NodeDraft, PatchDraft, Place, Record, TypeDraft, connect, draw_cable,
    field, find, line_changes, load, place_of, places, suggest_dmx, update,
};
use planner_core::{
    dmx::evaluate,
    import::Import,
    model::{Fixture, FixtureType, Line, Node, Patch, Project, Settings},
};
use proptest::{collection, option, prelude::*};

const NODE: u128 = 20;

fn name(value: u128) -> String {
    id(value).to_string()
}

fn at(universe: u32, address: u32) -> Option<Patch> {
    Some(Patch { universe, address })
}

fn fixture(value: u128, patch: Option<Patch>) -> Fixture {
    Fixture {
        id: name(value),
        name: format!("Spot {value}"),
        type_id: name(10),
        x: value as f64,
        patch: vec![patch],
        ..Default::default()
    }
}

fn node(value: u128, ports: Vec<Option<u32>>) -> Node {
    Node {
        id: name(value),
        name: format!("Node {value}"),
        ports,
        ..Default::default()
    }
}

fn line(value: u128, port: usize, universe: u32, fixtures: &[u128]) -> Line {
    Line {
        id: name(value),
        node: name(NODE),
        port,
        universe,
        fixtures: fixtures.iter().map(|one| name(*one)).collect(),
        locked: false,
    }
}

/// Geräte 1 bis 4 in Universum 1, Gerät 5 in 2 und Gerät 6 ohne Adresse.
fn example() -> Project {
    let mut fixtures: Vec<_> = (1..=4)
        .map(|value| fixture(value, at(1, value as u32 * 16)))
        .collect();
    fixtures.extend([fixture(5, at(2, 1)), fixture(6, None)]);
    Project {
        types: vec![FixtureType {
            id: name(10),
            name: "Spot".to_owned(),
            channels: vec![16],
            ..Default::default()
        }],
        fixtures,
        nodes: vec![node(NODE, vec![None, None, Some(2)])],
        lines: vec![line(30, 0, 1, &[1, 2, 3])],
        ..Default::default()
    }
}

fn stored(plan: &Project) -> Store {
    let mut store = Store::default();
    let key = |id: &str| id.parse::<ep_core::Id>().unwrap();
    for one in &plan.types {
        store.add(key(&one.id).as_u128(), one);
    }
    for one in &plan.fixtures {
        store.add(key(&one.id).as_u128(), one);
    }
    for one in &plan.nodes {
        store.add(key(&one.id).as_u128(), one);
    }
    for one in &plan.lines {
        store.add(key(&one.id).as_u128(), one);
    }
    store
}

fn order(lines: &[Line], port: usize) -> Vec<String> {
    let line = lines.iter().find(|line| line.port == port);
    line.map(|line| line.fixtures.clone()).unwrap_or_default()
}

fn names(values: &[u128]) -> Vec<String> {
    values.iter().map(|value| name(*value)).collect()
}

/// Kennungen, die sonst nirgends vorkommen.
fn new_ids() -> impl FnMut() -> Result<ep_core::Id, ()> {
    let mut next = 9_000_000;
    move || {
        next += 1;
        Ok(id(next))
    }
}

/// Schlägt dieser Test fehl, lassen sich vorhandene Pläne nicht mehr lesen.
#[test]
fn stored_form_stays_the_same() {
    let text = |text: &str| Value::Text(text.to_owned());
    let node = Node {
        x: 1.5,
        y: -2.0,
        ..node(NODE, vec![Some(3), None])
    };
    assert_eq!(
        node.values(),
        [
            ("node.outputs", text("3,-")),
            ("node.name", text("Node 20")),
            ("node.position_mm", text("1500/-2000/0")),
        ]
    );
    let line = Line {
        locked: true,
        ..line(30, 1, 7, &[1, 2])
    };
    assert_eq!(
        line.values(),
        [
            (
                "dmx_line.fixtures",
                text(&format!("hand {},{}", name(1), name(2)))
            ),
            ("dmx_line.output", text(&format!("{}/2", name(NODE)))),
            ("dmx_line.universe", Value::Integer(7)),
        ]
    );
}

prop_compose! {
    fn any_node()(
        name in ".{0,8}", x in -9_000_000..9_000_000, y in -9_000_000..9_000_000,
        ports in collection::vec(option::of(any::<u32>()), 0..5),
    ) -> Node {
        let metres = |mm: i32| f64::from(mm) / 1000.0;
        Node { id: id(5).to_string(), name, x: metres(x), y: metres(y), z: 0.0, ports }
    }
}

prop_compose! {
    fn any_line()(
        output in option::of((any::<u128>(), 0_usize..1000)), universe: u32, locked: bool,
        fixtures in collection::vec(any::<u128>(), 0..5),
    ) -> Line {
        let (node, port) = output.map_or_else(Default::default, |(node, port)| (name(node), port));
        Line { id: id(5).to_string(), node, port, universe, locked, fixtures: names(&fixtures) }
    }
}

fn survives<R: Record + PartialEq + std::fmt::Debug>(record: &R) {
    let mut store = Store::default();
    store.add(5, record);
    assert_eq!(find::<R>(&store.history, object(5)).as_ref(), Some(record));
}

proptest! {
    #[test]
    fn everything_comes_back_as_it_was_stored(node in any_node(), line in any_line()) {
        survives(&node);
        survives(&line);
    }

    /// Umhängen darf nur das eine Gerät bewegen, sonst fehlt jemandem das Signal.
    #[test]
    fn connecting_moves_one_device_and_loses_none(
        lines in collection::vec(0_usize..3, 8), moved in 0_u128..8, choice: prop::sample::Index,
    ) {
        let mut plan = Project {
            fixtures: (0..8).map(|value| fixture(value, at(1, value as u32 * 16 + 1))).collect(),
            nodes: vec![node(NODE, vec![None; 4])],
            ..example()
        };
        plan.lines = (0..3)
            .map(|port| {
                let own = (0..8).filter(|value| lines[*value as usize] == port);
                line(30 + port as u128, port, 1, &own.collect::<Vec<_>>())
            })
            .filter(|line| !line.fixtures.is_empty())
            .collect();
        let options = places(&plan, &name(moved), 1);
        let (place, _) = choice.get(&options);
        let after = connect(&plan, &name(moved), 1, Some(place)).unwrap();

        let mut wired: Vec<_> = after.iter().flat_map(|line| line.fixtures.clone()).collect();
        wired.sort();
        prop_assert_eq!(wired, names(&[0, 1, 2, 3, 4, 5, 6, 7]));
        prop_assert!(after.iter().all(|line| !line.fixtures.is_empty()));
        for line in &plan.lines {
            let rest: Vec<_> = line.fixtures.iter().filter(|one| **one != name(moved)).collect();
            let now = after.iter().find(|one| one.id == line.id);
            let now: Vec<_> = now
                .iter()
                .flat_map(|line| &line.fixtures)
                .filter(|one| **one != name(moved))
                .collect();
            prop_assert_eq!(now, rest);
        }
        if let Place::Behind(other) = place {
            let plan = Project { lines: after, ..plan };
            let expected = Some(Place::Behind(other.clone()));
            prop_assert_eq!(place_of(&plan, &name(moved), 1), expected);
        }
    }
}

#[test]
fn suggestion_fills_gaps_and_is_stable() {
    let mut plan = example();
    plan.lines.clear();
    let mut store = stored(&plan);
    let suggested = suggest_dmx(PROJECT, &load(&store.history, PROJECT), new_ids()).unwrap();
    assert_eq!(suggested.without_output, 0);
    store.write(suggested.changes);
    let plan = load(&store.history, PROJECT);
    let report = evaluate(&plan);
    assert_eq!(report.issues, []);
    // Vorhandene Adressen bleiben, nur die fehlende kommt dazu.
    assert_eq!(plan.fixtures[0].patch, [at(1, 16)]);
    assert!(plan.fixtures[5].patch[0].is_some());
    let again = suggest_dmx(PROJECT, &plan, new_ids()).unwrap();
    assert_eq!(again.changes, []);
}

#[test]
fn suggestion_keeps_cables_drawn_by_hand_and_reuses_lines() {
    let mut store = stored(&example());
    let mut new_id = new_ids();
    let plan = load(&store.history, PROJECT);
    // Gerät 2 kommt von Hand an einen eigenen Ausgang.
    let place = Place::Output {
        node: name(NODE),
        port: 1,
    };
    let lines = connect(&plan, &name(2), 1, Some(&place)).unwrap();
    store.write(line_changes(PROJECT, &plan.lines, &lines, &mut new_id).unwrap());
    let plan = load(&store.history, PROJECT);
    let suggested = suggest_dmx(PROJECT, &plan, &mut new_id).unwrap();
    store.write(suggested.changes);
    let after = load(&store.history, PROJECT);
    assert_eq!(order(&after.lines, 1), names(&[2]));
    assert!(!order(&after.lines, 0).contains(&name(2)));
    let first = after.lines.iter().find(|line| line.port == 0).unwrap();
    assert_eq!(first.id, name(30));
}

#[test]
fn suggestion_reports_devices_without_an_output() {
    let mut plan = example();
    plan.lines.clear();
    plan.nodes[0].ports = vec![Some(2)];
    let suggested = suggest_dmx(PROJECT, &plan, new_ids()).unwrap();
    // Gerät 6 bekommt seine Adresse in Universum 1.
    assert_eq!(suggested.without_output, 5);
}

#[test]
fn drawing_from_a_device_puts_the_other_right_behind_it() {
    let plan = example();
    let lines = draw_cable(&plan, &name(1), &name(3)).unwrap();
    assert_eq!(order(&lines, 0), names(&[1, 3, 2]));
    assert!(lines[0].locked);
    let lines = draw_cable(&plan, &name(2), &name(4)).unwrap();
    assert_eq!(order(&lines, 0), names(&[1, 2, 4, 3]));
    // Ohne Adresse zählt das Kabel, die Adresse kommt danach.
    let lines = draw_cable(&plan, &name(3), &name(6)).unwrap();
    assert_eq!(order(&lines, 0), names(&[1, 2, 3, 6]));
}

#[test]
fn drawing_from_a_node_takes_a_free_output_that_fits() {
    let mut plan = example();
    let lines = draw_cable(&plan, &name(NODE), &name(5)).unwrap();
    // Ausgang 3 ist fest auf Universum 2 eingestellt.
    assert_eq!(order(&lines, 2), names(&[5]));
    // In beide Richtungen dasselbe.
    assert_eq!(
        draw_cable(&plan, &name(5), &name(NODE)).unwrap()[1].port,
        lines[1].port
    );
    let lines = draw_cable(&plan, &name(NODE), &name(2)).unwrap();
    assert_eq!(order(&lines, 0), names(&[1, 3]));
    assert_eq!(order(&lines, 1), names(&[2]));
    // Ist nichts mehr frei, kommt es an den Anfang der vorhandenen Linie.
    plan.nodes[0].ports = vec![None];
    let lines = draw_cable(&plan, &name(NODE), &name(3)).unwrap();
    assert_eq!(order(&lines, 0), names(&[3, 1, 2]));
}

#[test]
fn impossible_cables_say_why() {
    let plan = example();
    let draw = |from, to| draw_cable(&plan, &name(from), &name(to)).unwrap_err();
    let spot = |value: u128| format!("Spot {value}");
    assert_eq!(draw(4, 1), CableError::SourceUnwired(spot(4)));
    assert_eq!(draw(1, 5), CableError::WrongUniverse(spot(5), 1));
    assert_eq!(draw(NODE, 6), CableError::NoAddress(spot(6)));
    assert_eq!(draw(1, 2), CableError::AlreadyThere);
    assert_eq!(draw(NODE, 1), CableError::AlreadyThere);
    assert_eq!(draw(NODE, NODE), CableError::NeedsFixture);
    assert_eq!(draw(1, 1), CableError::NeedsFixture);
    assert_eq!(draw(1, 99), CableError::Gone);
    let mut full = example();
    full.nodes[0].ports = vec![None];
    assert_eq!(
        draw_cable(&full, &name(NODE), &name(5)),
        Err(CableError::NoFreeOutput("Node 20".to_owned(), 2))
    );
    let taken = Place::Output {
        node: name(NODE),
        port: 0,
    };
    let taken = connect(&plan, &name(4), 1, Some(&taken));
    assert_eq!(taken, Err(CableError::OutputTaken));
}

#[test]
fn unplugging_the_last_device_frees_the_output() {
    let mut plan = example();
    plan.lines[0].fixtures = names(&[1]);
    assert_eq!(connect(&plan, &name(1), 1, None).unwrap(), []);
    // Ein gelöschtes Gerät hält die Linie nicht am Leben.
    plan.lines[0].fixtures = names(&[1, 99]);
    assert_eq!(connect(&plan, &name(1), 1, None).unwrap(), []);
}

#[test]
fn deleted_devices_leave_no_gap() {
    let mut store = stored(&example());
    store.write([(object(2), Action::Delete)]);
    let plan = load(&store.history, PROJECT);
    let behind = |value| Some(Place::Behind(name(value)));
    assert_eq!(place_of(&plan, &name(3), 1), behind(1));
    assert_eq!(evaluate(&plan).lines[0].segments.len(), 2);
    // Die Linie selbst bleibt gleich, sonst gälte sie als inzwischen geändert.
    let line = plan.lines[0].clone();
    let now = find::<Line>(&store.history, object(30));
    assert_eq!(update(&line, now.as_ref(), &line).unwrap(), []);
}

fn file() -> Import {
    let plan = example();
    Import {
        types: plan.types,
        fixtures: plan.fixtures,
        nodes: vec![Node {
            id: "cccc".to_owned(),
            ..node(NODE, vec![None, None])
        }],
        lines: vec![
            Line {
                node: "cccc".to_owned(),
                locked: true,
                ..line(1, 1, 1, &[1, 2, 3])
            },
            Line {
                node: String::new(),
                locked: true,
                ..line(2, 0, 2, &[5])
            },
        ],
        ..Default::default()
    }
}

#[test]
fn cables_from_a_file_arrive_once() {
    let mut store = Store::default();
    let merged = store.import(&file());
    assert_eq!((merged.added, merged.lines, merged.known_lines), (6, 2, 0));
    let plan = load(&store.history, PROJECT);
    assert_eq!(plan.nodes.len(), 1);
    let line = plan.lines.iter().find(|line| line.universe == 1).unwrap();
    assert_eq!((line.port, line.locked), (1, true));
    assert_eq!(line.node, plan.nodes[0].id);
    let wired: Vec<_> = line
        .fixtures
        .iter()
        .map(|id| &plan.fixtures.iter().find(|one| one.id == *id).unwrap().name)
        .collect();
    assert_eq!(wired, ["Spot 1", "Spot 2", "Spot 3"]);
    // Die Linie ohne Node wird gemeldet und geht nicht verloren.
    let issues = evaluate(&plan).issues;
    assert!(issues.iter().any(|issue| issue.code == "line_no_node"));

    let again = store.import(&file());
    assert_eq!(again.changes, []);
    assert_eq!((again.known, again.known_lines), (6, 2));
}

/// So kommen Kabel in Pläne, die ohne sie geladen wurden.
#[test]
fn cables_can_be_added_to_known_devices() {
    let mut store = Store::default();
    let without = Import {
        nodes: Vec::new(),
        lines: Vec::new(),
        ..file()
    };
    store.import(&without);
    let merged = store.import(&file());
    assert_eq!((merged.added, merged.known, merged.lines), (0, 6, 2));
    assert_eq!(load(&store.history, PROJECT).lines.len(), 2);
}

#[test]
fn addresses_are_checked_against_the_channels() {
    let plan = example();
    let (fixture, kind) = (&plan.fixtures[0], &plan.types[0]);
    let draft = PatchDraft::new(fixture, kind);
    assert_eq!(draft.addresses, ["1.16"]);
    assert_eq!(draft.check(fixture, kind).unwrap(), *fixture);
    let check = |text: &str| {
        let draft = PatchDraft {
            addresses: vec![text.to_owned()],
            ..draft.clone()
        };
        draft.check(fixture, kind).map(|new| new.patch[0])
    };
    assert_eq!(check(" 2.497 "), Ok(at(2, 497)));
    assert_eq!(check("513"), Ok(at(2, 1)));
    assert_eq!(check(""), Ok(None));
    for wrong in ["2.498", "0.1", "1.0", "1.513", "64000.1", "x", "1.2.3"] {
        let error = check(wrong).unwrap_err();
        assert_eq!(error[0].0, field::FIXTURE_PATCH, "{wrong}");
    }
}

#[test]
fn unusable_address_from_a_file_does_not_block_other_edits() {
    let plan = example();
    let broken = fixture(1, at(1, 510));
    let mut draft = PatchDraft::new(&broken, &plan.types[0]);
    draft.position[1] = "−2,5".to_owned();
    let new = draft.check(&broken, &plan.types[0]).unwrap();
    assert_eq!((new.y, &new.patch), (-2.5, &broken.patch));
}

#[test]
fn positions_accept_minus_and_refuse_points() {
    let mut draft = NodeDraft {
        name: "Node".to_owned(),
        position: ["-4".to_owned(), String::new(), "2,5".to_owned()],
        outputs: vec![String::new(), "7".to_owned()],
    };
    let node = draft.check().unwrap();
    assert_eq!((node.x, node.y, node.z), (-4.0, 0.0, 2.5));
    assert_eq!(node.ports, [None, Some(7)]);
    for wrong in ["1.5", "--1", "1e3", "10001", "-"] {
        draft.position[0] = wrong.to_owned();
        assert_eq!(draft.check().unwrap_err()[0].0, "x", "{wrong}");
    }
    draft.position[0].clear();
    draft.outputs = vec!["64000".to_owned()];
    assert_eq!(draft.check().unwrap_err()[0].0, field::NODE_OUTPUTS);
    draft.outputs.clear();
    assert_eq!(draft.check().unwrap_err()[0].0, field::NODE_OUTPUTS);
}

#[test]
fn limits_of_a_line() {
    let before = Settings::default();
    let mut draft = LimitsDraft::from(&before);
    assert_eq!(draft.check(&before).unwrap(), before);
    draft.max_per_line = "33".to_owned();
    assert_eq!(draft.check(&before).unwrap_err()[0].0, field::MAX_PER_LINE);
    draft.max_per_line = "0".to_owned();
    assert_eq!(draft.check(&before).unwrap_err()[0].0, field::MAX_PER_LINE);
    draft.max_per_line = "10".to_owned();
    draft.max_line_m = "80,5".to_owned();
    let new = draft.check(&before).unwrap();
    assert_eq!((new.max_per_line, new.max_line_m), (10, 80.5));
}

#[test]
fn channels_of_a_type() {
    let base = FixtureType::default();
    let check = |text: &str| {
        let draft = TypeDraft {
            name: "Spot".to_owned(),
            channels: text.to_owned(),
            ..Default::default()
        };
        draft.check(&base).map(|kind| kind.channels)
    };
    assert_eq!(check("").unwrap(), []);
    assert_eq!(check("16").unwrap(), [16]);
    assert_eq!(check(" 16 + 4 ").unwrap(), [16, 4]);
    for wrong in ["0", "513", "16+", "-1", "x"] {
        assert_eq!(check(wrong).unwrap_err()[0].0, field::TYPE_CHANNELS);
    }
    // Was aus einer Datei kam, bleibt, solange es niemand ändert.
    let odd = FixtureType {
        name: "Spot".to_owned(),
        channels: vec![16, 0],
        ..Default::default()
    };
    assert_eq!(TypeDraft::from(&odd).check(&odd).unwrap(), odd);
}
