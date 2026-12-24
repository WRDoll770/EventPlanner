//! Pläne speichern, lesen, zusammenführen und verteilen.

mod common;

use common::{PROJECT, Store, id, object};
use ep_core::{Action, Field, ObjectRef, Project, UpdateError, Value};
use ep_planner::{
    Merged, Record, add_from_gdtf, checked_circuits, circuit_cable, circuit_label, create, field,
    find, known_type, load, natural_key, new_fixtures, rebase, suggest, update,
    update_circuit_cable,
};
use planner_core::{
    import::Import,
    model::{Cable, Feed, Fixture, FixtureType, Patch, Settings, Trade},
    power,
    voltage_drop::DropStatus,
};
use proptest::{collection, option, prelude::*};

fn kind(at: u128, name: &str, watts: Option<f64>) -> FixtureType {
    FixtureType {
        id: id(at).to_string(),
        name: name.to_owned(),
        watts,
        ..Default::default()
    }
}

fn feed(at: u128, name: &str) -> Feed {
    Feed {
        id: id(at).to_string(),
        name: name.to_owned(),
        amps: 63.0,
        phases: 3,
        circuits_per_phase: 4,
        ..Default::default()
    }
}

/// Zwei Typen, der zweite ohne Leistung, und eine Zuleitung.
fn example() -> Store {
    let mut store = Store::default();
    let spot = kind(10, "Spot", Some(1000.0));
    store.add(10, &spot);
    store.add(11, &kind(11, "Rätsel", None));
    store.add(20, &feed(20, "Bühne"));
    for (at, name, type_id) in [(30, "Spot 1", 10), (31, "Spot 2", 10), (32, "Rätsel 1", 11)] {
        store.add(
            at,
            &Fixture {
                id: id(at).to_string(),
                name: name.to_owned(),
                type_id: id(type_id).to_string(),
                ..Default::default()
            },
        );
    }
    store
}

fn milli(max: u32) -> impl Strategy<Value = f64> {
    (0..max).prop_map(|number| f64::from(number) / 1000.0)
}

prop_compose! {
    fn any_type()(
        name in ".{0,8}", mode in ".{0,8}", watts_source in ".{0,8}",
        trade in prop_oneof![Just(Trade::Light), Just(Trade::Sound), Just(Trade::Video), Just(Trade::Other)],
        watts in option::of(milli(u32::MAX)), cos_phi in option::of(milli(1001)),
        three_phase: bool, channels in collection::vec(any::<u32>(), 0..4),
    ) -> FixtureType {
        FixtureType { id: id(5).to_string(), name, mode, trade, watts, cos_phi, three_phase, channels, watts_source }
    }
}

prop_compose! {
    fn any_fixture()(
        name in ".{0,8}", fid in ".{0,8}",
        x in -9_000_000..9_000_000, y in -9_000_000..9_000_000, z in -9_000_000..9_000_000,
        patch in collection::vec(option::of((any::<u32>(), any::<u32>())), 0..4),
        circuit in option::of(("[0-9a-f]{32}/L[1-3]/[1-9]", any::<bool>())),
        shared_address: bool,
    ) -> Fixture {
        let metres = |mm: i32| f64::from(mm) / 1000.0;
        Fixture {
            id: id(5).to_string(), name, fid, type_id: id(6).to_string(),
            x: metres(x), y: metres(y), z: metres(z),
            patch: patch.into_iter()
                .map(|patch| patch.map(|(universe, address)| Patch { universe, address }))
                .collect(),
            circuit_locked: circuit.as_ref().is_some_and(|one| one.1),
            circuit: circuit.map(|one| one.0),
            shared_address,
        }
    }
}

prop_compose! {
    fn any_cable()(
        length_m in option::of(milli(10_000_001)), area_mm2 in option::of(milli(1_000_001)),
    ) -> Cable {
        Cable { length_m, area_mm2 }
    }
}

prop_compose! {
    fn any_feed()(
        name in ".{0,8}", amps in milli(1_000_000), three_phase: bool, fuse in option::of(milli(1_000_000)),
        circuits_per_phase: u32, circuit_amps in milli(1_000_000),
        three_phase_outlets: u32, three_phase_amps in milli(1_000_000), cable in any_cable(),
    ) -> Feed {
        Feed {
            id: id(5).to_string(), name, amps, phases: if three_phase { 3 } else { 1 }, fuse,
            circuits_per_phase, circuit_amps, three_phase_outlets, three_phase_amps, cable,
            ..Default::default()
        }
    }
}

fn survives<R: Record + PartialEq + std::fmt::Debug>(record: &R) {
    let mut store = Store::default();
    store.add(5, record);
    assert_eq!(find::<R>(&store.history, object(5)).as_ref(), Some(record));
}

proptest! {
    #[test]
    fn everything_comes_back_as_it_was_stored(
        kind in any_type(), fixture in any_fixture(), feed in any_feed(),
    ) {
        survives(&kind);
        survives(&fixture);
        survives(&feed);
    }

    /// Ändern zwei Personen etwas, geht bei keinem Feld die eigene Eingabe
    /// verloren, und fremde Änderungen an anderen Feldern bleiben.
    #[test]
    fn rebase_keeps_both_sides(before in any_feed(), now in any_feed(), mine in any_feed()) {
        let merged = rebase(id(5), &before, &now, &mine).unwrap();
        let sides = before.values().into_iter().zip(now.values()).zip(mine.values());
        for (((before, now), mine), merged) in sides.zip(merged.values()) {
            prop_assert_eq!(merged, if mine == before { now } else { mine });
        }
    }
}

/// Schlägt dieser Test fehl, lassen sich vorhandene Pläne nicht mehr lesen.
#[test]
fn stored_form_stays_the_same() {
    let fixture = Fixture {
        id: id(5).to_string(),
        name: "Bar 1".to_owned(),
        fid: "101".to_owned(),
        type_id: id(6).to_string(),
        x: 1.5,
        y: -2.0,
        z: 6.0,
        patch: vec![
            Some(Patch {
                universe: 2,
                address: 17,
            }),
            None,
        ],
        circuit: Some("a/L1/2".to_owned()),
        circuit_locked: true,
        shared_address: false,
    };
    let text = |text: &str| Value::Text(text.to_owned());
    assert_eq!(
        fixture.values(),
        [
            ("fixture.type", Value::Id(id(6))),
            ("fixture.name", text("Bar 1")),
            ("fixture.number", text("101")),
            ("fixture.position_mm", text("1500/-2000/6000")),
            ("fixture.patch", text("2.17,-")),
            ("fixture.shared_address", Value::Bool(false)),
            ("fixture.circuit", text("hand a/L1/2")),
        ]
    );
    let kind = FixtureType {
        trade: Trade::Sound,
        watts: Some(120.5),
        watts_source: "manuell".to_owned(),
        channels: vec![2, 9],
        ..kind(5, "Box", None)
    };
    assert_eq!(
        kind.values(),
        [
            ("fixture_type.trade", text("sound")),
            ("fixture_type.name", text("Box")),
            ("fixture_type.mode", Value::Empty),
            ("fixture_type.milliwatts", Value::Integer(120_500)),
            ("fixture_type.watts_source", text("manuell")),
            ("fixture_type.cos_phi_thousandths", Value::Empty),
            ("fixture_type.three_phase", Value::Bool(false)),
            ("fixture_type.channels", text("2,9")),
        ]
    );
    assert_eq!(
        feed(5, "Bühne").values(),
        [
            ("feed.name", text("Bühne")),
            ("feed.milliamps", Value::Integer(63_000)),
            ("feed.three_phase", Value::Bool(true)),
            ("feed.fuse_milliamps", Value::Empty),
            ("feed.circuits_per_phase", Value::Integer(4)),
            ("feed.circuit_milliamps", Value::Integer(16_000)),
            ("feed.three_phase_outlets", Value::Integer(0)),
            ("feed.three_phase_milliamps", Value::Integer(16_000)),
            ("feed.cable", Value::Empty),
        ]
    );
    let with_cable = |length_m, area_mm2| {
        let cable = Cable { length_m, area_mm2 };
        let feed = Feed {
            cable,
            ..feed(5, "Bühne")
        };
        feed.values().pop().unwrap().1
    };
    assert_eq!(with_cable(Some(25.0), Some(2.5)), text("25000/2500"));
    assert_eq!(with_cable(Some(0.0), None), text("0/-"));
    assert_eq!(with_cable(None, Some(1.5)), text("-/1500"));
    let names: Vec<_> = Settings::default().values().into_iter().collect();
    assert_eq!(
        names,
        [
            ("power.millivolts", Value::Integer(230_000)),
            ("power.cos_phi_thousandths", Value::Integer(900)),
            ("power.reserve_thousandths", Value::Integer(200)),
            ("power.simultaneity_thousandths", Value::Integer(1000)),
            ("power.max_imbalance_thousandths", Value::Integer(250)),
            ("power.max_per_circuit", Value::Integer(0)),
            ("power.max_voltage_drop_milli_percent", Value::Integer(4000)),
            ("dmx.max_per_line", Value::Integer(24)),
            ("dmx.max_line_mm", Value::Integer(300_000)),
            ("dmx.slack_mm", Value::Integer(1000)),
        ]
    );
}

#[test]
fn missing_watts_stay_missing_and_are_reported() {
    let store = example();
    let plan = load(&store.history, PROJECT);
    assert_eq!(
        plan.types
            .iter()
            .find(|one| one.name == "Rätsel")
            .unwrap()
            .watts,
        None
    );
    let report = power::evaluate(&plan);
    assert_eq!(report.missing_watts, [id(32).to_string()]);
    assert_eq!(report.total_watts, 2000.0);
}

#[test]
fn plan_contains_only_its_own_project_without_deleted_things() {
    let mut store = example();
    let elsewhere = ObjectRef {
        project: id(99),
        object: id(40),
    };
    let actions = create(&feed(40, "Woanders"));
    store.write(actions.into_iter().map(|action| (elsewhere, action)));
    store.write([(object(31), Action::Delete)]);
    let name = Field::new("name");
    let value = Value::Text("Gala".to_owned());
    store.write([(Project::object(PROJECT), Action::Set { field: name, value })]);

    let plan = load(&store.history, PROJECT);
    let names: Vec<_> = plan.fixtures.iter().map(|one| one.name.as_str()).collect();
    assert_eq!(names, ["Rätsel 1", "Spot 1"]);
    assert_eq!(plan.feeds.len(), 1);
    assert_eq!(plan.types.len(), 2);
}

#[test]
fn settings_live_on_the_project_and_start_with_the_defaults() {
    let mut store = example();
    let before = load(&store.history, PROJECT).settings;
    assert_eq!(before, Settings::default());
    let new = Settings {
        reserve: 0.1,
        ..before.clone()
    };
    let actions = update(&before, Some(&before), &new).unwrap();
    assert_eq!(actions.len(), 1);
    let project = Project::object(PROJECT);
    store.write(actions.into_iter().map(|action| (project, action)));
    assert_eq!(load(&store.history, PROJECT).settings, new);
}

#[test]
fn only_overlapping_edits_need_a_decision() {
    let before = feed(20, "Bühne");
    let renamed = feed(20, "Bühne links");
    let weaker = Feed {
        amps: 32.0,
        ..before.clone()
    };
    let actions = update(&before, Some(&renamed), &weaker).unwrap();
    assert_eq!(
        actions,
        [Action::Set {
            field: Field::new(field::FEED_MILLIAMPS),
            value: Value::Integer(32_000),
        }]
    );
    let other = feed(20, "Bühne rechts");
    assert_eq!(
        update(&before, Some(&renamed), &other),
        Err(UpdateError::ChangedMeanwhile(vec![field::FEED_NAME]))
    );
    assert_eq!(update(&before, None, &other), Err(UpdateError::Deleted));
}

#[test]
fn suggestion_keeps_what_was_chosen_by_hand() {
    let mut store = example();
    let plan = load(&store.history, PROJECT);
    let before = plan
        .fixtures
        .iter()
        .find(|one| one.name == "Spot 1")
        .unwrap();
    let circuit = format!("{}/L3/4", id(20));
    let chosen = Fixture {
        circuit: Some(circuit.clone()),
        circuit_locked: true,
        ..before.clone()
    };
    let actions = update(before, Some(before), &chosen).unwrap();
    store.write(actions.into_iter().map(|action| (object(30), action)));

    let (changes, outcome) = suggest(PROJECT, &load(&store.history, PROJECT));
    assert!(outcome.unplaced.is_empty());
    // Nur das freie Gerät mit Leistung bekommt einen Platz.
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].0, object(31));
    store.write(changes);

    let plan = load(&store.history, PROJECT);
    let place = |name: &str| {
        let fixture = plan.fixtures.iter().find(|one| one.name == name).unwrap();
        circuit_label(&plan, fixture.circuit.as_ref()?)
    };
    assert_eq!(place("Spot 1").as_deref(), Some("Bühne L3.4"));
    assert!(place("Spot 2").is_some());
    assert_eq!(place("Rätsel 1"), None);
    // Ein zweiter Lauf ändert nichts mehr.
    assert_eq!(suggest(PROJECT, &plan).0, []);
}

#[test]
fn fixtures_of_a_deleted_feed_have_no_circuit() {
    let mut store = example();
    store.write(suggest(PROJECT, &load(&store.history, PROJECT)).0);
    store.write([(object(20), Action::Delete)]);
    let plan = load(&store.history, PROJECT);
    assert_eq!(power::evaluate(&plan).unassigned.len(), 2);
    let circuit = plan.fixtures[1].circuit.as_ref().unwrap();
    assert_eq!(circuit_label(&plan, circuit), None);
}

fn counts(merged: Merged) -> (usize, usize) {
    (merged.added, merged.known)
}

fn imported(fixtures: &[(&str, &str)]) -> Import {
    Import {
        types: vec![FixtureType {
            id: "Acme@Spot.gdtf|Mode 1".to_owned(),
            ..kind(0, "Acme Spot", None)
        }],
        fixtures: fixtures
            .iter()
            .map(|(origin, name)| Fixture {
                id: (*origin).to_owned(),
                name: (*name).to_owned(),
                type_id: "Acme@Spot.gdtf|Mode 1".to_owned(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    }
}

#[test]
fn loading_a_file_twice_adds_nothing_and_keeps_edits() {
    let mut store = Store::default();
    let import = imported(&[("aaaa", "Spot 1"), ("bbbb", "Spot 2")]);
    assert_eq!(counts(store.import(&import)), (2, 0));
    let plan = load(&store.history, PROJECT);
    let before = plan.types[0].clone();
    let with_watts = FixtureType {
        watts: Some(300.0),
        ..before.clone()
    };
    let kind = ep_planner::object(PROJECT, &before.id).unwrap();
    let actions = update(&before, Some(&before), &with_watts).unwrap();
    store.write(actions.into_iter().map(|action| (kind, action)));

    let mut import = imported(&[
        ("aaaa", "Umbenannt"),
        ("bbbb", "Spot 2"),
        ("cccc", "Spot 3"),
    ]);
    // Andere Schreibweise, dieselbe Datei.
    for fixture in &mut import.fixtures {
        fixture.type_id = "acme@spot.gdtf|Mode 1".to_owned();
    }
    assert_eq!(counts(store.import(&import)), (1, 2));
    let plan = load(&store.history, PROJECT);
    assert_eq!(plan.types, [with_watts]);
    let names: Vec<_> = plan.fixtures.iter().map(|one| one.name.as_str()).collect();
    assert_eq!(names, ["Spot 1", "Spot 2", "Spot 3"]);
}

#[test]
fn generated_file_ids_do_not_hide_other_devices() {
    let mut store = Store::default();
    assert_eq!(
        counts(store.import(&imported(&[("mvr-0", "Spot 1")]))),
        (1, 0)
    );
    assert_eq!(
        counts(store.import(&imported(&[("mvr-0", "Wash 1")]))),
        (1, 0)
    );
    assert_eq!(
        counts(store.import(&imported(&[("mvr-0", "Spot 1")]))),
        (0, 1)
    );
}

#[test]
fn deleted_devices_can_be_loaded_again() {
    let mut store = Store::default();
    let import = imported(&[("aaaa", "Spot 1")]);
    store.import(&import);
    let plan = load(&store.history, PROJECT);
    let gone = ep_planner::object(PROJECT, &plan.fixtures[0].id).unwrap();
    store.write([(gone, Action::Delete)]);
    assert_eq!(counts(store.import(&import)), (1, 0));
    assert_eq!(load(&store.history, PROJECT).fixtures.len(), 1);
}

#[test]
fn new_fixtures_continue_the_numbers() {
    let store = example();
    let plan = load(&store.history, PROJECT);
    let spot = plan.types.iter().find(|one| one.name == "Spot").unwrap();
    let new = new_fixtures(&plan, spot, [id(50), id(51)]);
    let names: Vec<_> = new.iter().map(|(_, one)| one.name.as_str()).collect();
    assert_eq!(names, ["Spot 3", "Spot 4"]);
    assert!(new.iter().all(|(_, one)| one.type_id == spot.id));
    // In der Draufsicht liegt keines auf einem anderen.
    let places: Vec<_> = new.iter().map(|(_, one)| (one.x, one.y)).collect();
    assert_eq!(places, [(0.0, -1.0), (1.0, -1.0)]);
}

#[test]
fn numbers_in_names_sort_by_value() {
    let mut names = ["Spot 10", "spot 2", "Spot 1b", "Spot", "7", "Spot 1"];
    names.sort_by_key(|name| natural_key(name));
    assert_eq!(
        names,
        ["7", "Spot", "Spot 1", "Spot 1b", "spot 2", "Spot 10"]
    );
}

fn cable(length_m: f64, area_mm2: f64) -> Cable {
    Cable {
        length_m: Some(length_m),
        area_mm2: Some(area_mm2),
    }
}

/// Die Kennung eines Stromkreises der Zuleitung aus [`example`].
fn circuit(rest: &str) -> String {
    format!("{}/{rest}", id(20))
}

impl Store {
    fn set_cable(&mut self, circuit: &str, new: &Cable) {
        let before = circuit_cable(&self.history, PROJECT, circuit).unwrap();
        let changes = update_circuit_cable(&self.history, PROJECT, circuit, &before, new);
        self.write(changes.unwrap());
    }

    fn attach(&mut self, fixture: u128, circuit: &str) {
        let before = find::<Fixture>(&self.history, object(fixture)).unwrap();
        let new = Fixture {
            circuit: Some(circuit.to_owned()),
            ..before.clone()
        };
        let actions = update(&before, Some(&before), &new).unwrap();
        self.write(actions.into_iter().map(|action| (object(fixture), action)));
    }
}

#[test]
fn circuit_cables_are_stored_and_removed_one_by_one() {
    let mut store = example();
    let (first, outlet) = (circuit("L1/2"), circuit("L3/4"));
    store.set_cable(&first, &cable(25.0, 2.5));
    store.set_cable(&outlet, &cable(5.0, 1.5));
    let state = store.history.object_state(object(20)).unwrap();
    // Schlägt das fehl, lassen sich vorhandene Pläne nicht mehr lesen.
    let name = Field::new("feed.circuit_cable.L1/2");
    let Action::Set { value, .. } = &state.fields[&name].current.action else {
        panic!("gelöscht");
    };
    assert_eq!(*value, Value::Text("25000/2500".to_owned()));

    let cables = load(&store.history, PROJECT).circuit_cables;
    assert_eq!(cables.len(), 2);
    assert_eq!(cables[&first], cable(25.0, 2.5));
    store.set_cable(&first, &Cable::default());
    let cables = load(&store.history, PROJECT).circuit_cables;
    assert_eq!(cables.into_keys().collect::<Vec<_>>(), [outlet]);
    store.write([(object(20), Action::Delete)]);
    assert!(load(&store.history, PROJECT).circuit_cables.is_empty());
}

#[test]
fn cable_needs_an_existing_circuit() {
    let store = example();
    let missing = format!("{}/L1/1", id(77));
    for wrong in [
        circuit("L1/5"),
        circuit("3P/1"),
        circuit(""),
        missing,
        "L1".to_owned(),
    ] {
        assert_eq!(circuit_cable(&store.history, PROJECT, &wrong), None);
        let (before, new) = (Cable::default(), cable(1.0, 1.5));
        let result = update_circuit_cable(&store.history, PROJECT, &wrong, &before, &new);
        assert_eq!(result, Err(UpdateError::Deleted), "{wrong}");
    }
}

#[test]
fn cable_changed_meanwhile_is_not_overwritten() {
    let mut store = example();
    let at = circuit("L1/1");
    let seen = Cable::default();
    let theirs = cable(80.0, 1.5);
    store.set_cable(&at, &theirs);
    let edit = |new: &Cable| update_circuit_cable(&store.history, PROJECT, &at, &seen, new);
    assert_eq!(
        edit(&cable(10.0, 2.5)),
        Err(UpdateError::ChangedMeanwhile(vec![theirs.clone()]))
    );
    // Nichts geändert oder dasselbe eingetragen ist kein Widerspruch.
    assert_eq!(edit(&seen), Ok(vec![]));
    assert_eq!(edit(&theirs), Ok(vec![]));
}

#[test]
fn stored_cables_lead_to_a_result_only_when_nothing_is_missing() {
    let mut store = example();
    let at = circuit("L1/1");
    store.attach(30, &at);
    let result = |store: &Store| {
        let plan = load(&store.history, PROJECT);
        let report = power::evaluate(&plan);
        let load = report.circuits.iter().find(|one| one.id == at).unwrap();
        let checked = checked_circuits(&plan, &report);
        (load.voltage_drop.status, checked)
    };
    assert_eq!(result(&store), (DropStatus::NotChecked, (0, 1)));
    store.set_cable(&at, &cable(10.0, 2.5));
    // Die Zuleitung fehlt noch.
    assert_eq!(result(&store), (DropStatus::NotChecked, (0, 1)));

    let before = find::<Feed>(&store.history, object(20)).unwrap();
    let new = Feed {
        cable: cable(20.0, 16.0),
        ..before.clone()
    };
    let actions = update(&before, Some(&before), &new).unwrap();
    assert_eq!(actions.len(), 1);
    store.write(actions.into_iter().map(|action| (object(20), action)));
    assert_eq!(result(&store), (DropStatus::Ok, (1, 1)));

    // 2 · 200 m · 1000 W ÷ (56 · 1,5 mm² · 230 V · 230 V) = 9 %
    store.set_cable(&at, &cable(200.0, 1.5));
    assert_eq!(result(&store), (DropStatus::TooHigh, (1, 1)));

    // Ein Gerät ohne bekannte Leistung zählt als belegter, offener Stromkreis.
    store.attach(32, &circuit("L2/1"));
    assert_eq!(result(&store).1, (1, 2));
}

proptest! {
    #[test]
    fn limit_for_the_voltage_drop_is_stored_exactly(milli_percent in 100..=10_000_i32) {
        let settings = Settings {
            max_voltage_drop: f64::from(milli_percent) / 1000.0 / 100.0,
            ..Default::default()
        };
        survives(&settings);
    }
}

fn gdtf_kind(watts: Option<f64>, channels: &[u32]) -> FixtureType {
    FixtureType {
        id: "Beispiel|Strahler|Basic".to_owned(),
        name: "Beispiel Strahler".to_owned(),
        mode: "Basic".to_owned(),
        watts,
        channels: channels.to_vec(),
        ..Default::default()
    }
}

/// Legt Geräte an und liefert, wie viele Typen das Projekt danach hat.
fn add_gdtf(store: &mut Store, kind: &FixtureType, start: u128, amount: u128) -> usize {
    let ids = (1..=amount).map(|number| id(start + number));
    let changes = add_from_gdtf(&store.history, PROJECT, kind, id(start), ids);
    store.write(changes);
    load(&store.history, PROJECT).types.len()
}

#[test]
fn devices_from_gdtf_get_channels_and_power() {
    let mut store = Store::default();
    let new = FixtureType {
        cos_phi: Some(0.95),
        watts_source: "gdtf".to_owned(),
        ..gdtf_kind(Some(450.0), &[16, 1])
    };
    assert_eq!(add_gdtf(&mut store, &new, 100, 3), 1);
    let plan = load(&store.history, PROJECT);
    let expected = FixtureType {
        id: id(100).to_string(),
        ..new
    };
    assert_eq!(plan.types, [expected]);
    let names: Vec<_> = plan.fixtures.iter().map(|one| one.name.as_str()).collect();
    let numbered = [1, 2, 3].map(|number| format!("Beispiel Strahler {number}"));
    assert_eq!(names, numbered);
    for fixture in &plan.fixtures {
        assert_eq!(fixture.type_id, id(100).to_string());
        assert_eq!(fixture.patch, [None, None]);
    }
}

#[test]
fn same_gdtf_file_again_adds_to_the_same_type_and_keeps_edits() {
    let mut store = Store::default();
    add_gdtf(&mut store, &gdtf_kind(Some(450.0), &[16]), 100, 1);
    let before: FixtureType = find(&store.history, object(100)).unwrap();
    let edited = FixtureType {
        name: "Mein Strahler".to_owned(),
        watts: Some(500.0),
        ..before.clone()
    };
    let actions = update(&before, Some(&before), &edited).unwrap();
    store.write(actions.into_iter().map(|action| (object(100), action)));

    assert_eq!(
        add_gdtf(&mut store, &gdtf_kind(Some(450.0), &[16]), 200, 2),
        1
    );
    let plan = load(&store.history, PROJECT);
    assert_eq!(plan.types, [edited]);
    assert_eq!(plan.fixtures.len(), 3);
    assert!(
        plan.fixtures
            .iter()
            .any(|one| one.name == "Mein Strahler 2")
    );
}

#[test]
fn type_is_reused_only_when_nothing_from_the_file_gets_lost() {
    // Derselbe Name aus einer MVR-Datei, ohne eigene Angabe zur Herkunft.
    let mut store = Store::default();
    store.add(10, &gdtf_kind(Some(450.0), &[16]));
    let known = |store: &Store, kind: &FixtureType| {
        known_type(&store.history, PROJECT, kind).map(|known| known.id)
    };
    let same = gdtf_kind(Some(300.0), &[16]);
    assert_eq!(known(&store, &same), Some(id(10).to_string()));
    // Andere Kanäle, etwa aus einer neuen Fassung, oder ein anderer Modus.
    assert_eq!(known(&store, &gdtf_kind(Some(450.0), &[17])), None);
    let other_mode = FixtureType {
        id: "Beispiel|Strahler|Extended".to_owned(),
        mode: "Extended".to_owned(),
        ..same.clone()
    };
    assert_eq!(known(&store, &other_mode), None);
    // Gelöschte Typen und andere Projekte zählen nicht.
    assert_eq!(known_type(&store.history, id(2), &same), None);
    store.write([(object(10), Action::Delete)]);
    assert_eq!(known(&store, &same), None);

    // Kennt nur die Datei die Leistung, entsteht ein neuer Typ mit ihr.
    let mut store = Store::default();
    store.add(10, &gdtf_kind(None, &[16]));
    assert_eq!(
        known(&store, &gdtf_kind(None, &[16])),
        Some(id(10).to_string())
    );
    assert_eq!(add_gdtf(&mut store, &same, 100, 1), 2);
    // Beim nächsten Mal gewinnt der Typ mit Leistung.
    assert_eq!(known(&store, &same), Some(id(100).to_string()));
}
