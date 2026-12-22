//! Pläne speichern, lesen, zusammenführen und verteilen.

use ep_core::{
    Action, Change, Field, History, Id, ObjectRef, Project, UpdateError, Value, WallTime,
};
use ep_planner::{
    Record, circuit_label, create, field, find, load, merge, natural_key, new_fixtures, rebase,
    suggest, update,
};
use planner_core::{
    import::Import,
    model::{Feed, Fixture, FixtureType, Patch, Settings, Trade},
    power,
};
use proptest::{collection, option, prelude::*};

const PROJECT: Id = Id::from_u128(1);

fn id(value: u128) -> Id {
    Id::from_u128(value)
}

fn object(value: u128) -> ObjectRef {
    ObjectRef {
        project: PROJECT,
        object: id(value),
    }
}

#[derive(Default)]
struct Store {
    history: History,
    next: u128,
}

impl Store {
    fn new_id(&mut self) -> Id {
        self.next += 1;
        id(1_000_000 + self.next)
    }

    fn write(&mut self, changes: impl IntoIterator<Item = (ObjectRef, Action)>) {
        for (object, action) in changes {
            let new = self.new_id();
            let now = WallTime::from_unix_millis(1);
            let content = self
                .history
                .next_change(new, now, id(2), id(3), object, action)
                .unwrap();
            self.history.insert(Change {
                content,
                signature: None,
            });
        }
    }

    fn add<R: Record>(&mut self, at: u128, record: &R) {
        self.write(
            create(record)
                .into_iter()
                .map(|action| (object(at), action)),
        );
    }

    fn import(&mut self, import: &Import) -> (usize, usize) {
        let mut next = self.next + 5_000_000;
        let merged = merge(&self.history, PROJECT, import, || {
            next += 1;
            Ok::<_, ()>(id(next))
        })
        .unwrap();
        self.next += 10_000;
        self.write(merged.changes);
        (merged.added, merged.known)
    }
}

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
    fn any_feed()(
        name in ".{0,8}", amps in milli(1_000_000), three_phase: bool, fuse in option::of(milli(1_000_000)),
        circuits_per_phase: u32, circuit_amps in milli(1_000_000),
        three_phase_outlets: u32, three_phase_amps in milli(1_000_000),
    ) -> Feed {
        Feed {
            id: id(5).to_string(), name, amps, phases: if three_phase { 3 } else { 1 }, fuse,
            circuits_per_phase, circuit_amps, three_phase_outlets, three_phase_amps,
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
        ]
    );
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
    assert_eq!(store.import(&import), (2, 0));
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
    assert_eq!(store.import(&import), (1, 2));
    let plan = load(&store.history, PROJECT);
    assert_eq!(plan.types, [with_watts]);
    let names: Vec<_> = plan.fixtures.iter().map(|one| one.name.as_str()).collect();
    assert_eq!(names, ["Spot 1", "Spot 2", "Spot 3"]);
}

#[test]
fn generated_file_ids_do_not_hide_other_devices() {
    let mut store = Store::default();
    assert_eq!(store.import(&imported(&[("mvr-0", "Spot 1")])), (1, 0));
    assert_eq!(store.import(&imported(&[("mvr-0", "Wash 1")])), (1, 0));
    assert_eq!(store.import(&imported(&[("mvr-0", "Spot 1")])), (0, 1));
}

#[test]
fn deleted_devices_can_be_loaded_again() {
    let mut store = Store::default();
    let import = imported(&[("aaaa", "Spot 1")]);
    store.import(&import);
    let plan = load(&store.history, PROJECT);
    let gone = ep_planner::object(PROJECT, &plan.fixtures[0].id).unwrap();
    store.write([(gone, Action::Delete)]);
    assert_eq!(store.import(&import), (1, 0));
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
