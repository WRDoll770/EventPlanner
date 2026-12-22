//! Teile, Angaben und Werte des Plans in lesbarer Form.

mod common;

use common::{PROJECT, Store, id, object};
use ep_core::{Action, Field, History, Project, Value};
use ep_planner::{Part, Record, create, field, field_label, value_text};
use planner_core::import::Import;
use planner_core::model::{Cable, Feed, Fixture, FixtureType, Line, Node, Patch, Settings, Trade};

const FEED: u128 = 10;
const KIND: u128 = 11;
const SPOT: u128 = 12;
const WASH: u128 = 13;
const NODE: u128 = 14;
const LINE: u128 = 15;
const LOOSE_LINE: u128 = 16;

fn feed() -> Feed {
    Feed {
        name: "Bühne".to_owned(),
        amps: 63.0,
        phases: 3,
        fuse: Some(32.0),
        cable: Cable {
            length_m: Some(25.0),
            area_mm2: Some(2.5),
        },
        ..Default::default()
    }
}

fn kind() -> FixtureType {
    FixtureType {
        name: "Spot".to_owned(),
        mode: "16 Bit".to_owned(),
        trade: Trade::Light,
        watts: Some(574.5),
        cos_phi: Some(0.95),
        channels: vec![24, 1],
        ..Default::default()
    }
}

fn spot() -> Fixture {
    Fixture {
        type_id: id(KIND).to_string(),
        name: "Spot 1".to_owned(),
        fid: "101".to_owned(),
        x: 2.5,
        y: -4.0,
        patch: vec![
            Some(Patch {
                universe: 2,
                address: 101,
            }),
            None,
        ],
        circuit: Some(format!("{}/L1/2", id(FEED))),
        circuit_locked: true,
        ..Default::default()
    }
}

fn node() -> Node {
    Node {
        name: "Dimmerland".to_owned(),
        ports: vec![Some(2), None],
        ..Default::default()
    }
}

fn line() -> Line {
    Line {
        node: id(NODE).to_string(),
        port: 1,
        universe: 2,
        fixtures: vec![id(SPOT).to_string(), id(WASH).to_string()],
        ..Default::default()
    }
}

fn plan() -> Store {
    let mut store = Store::default();
    store.add(FEED, &feed());
    store.add(KIND, &kind());
    store.add(SPOT, &spot());
    let wash = Fixture {
        name: "Wash 1".to_owned(),
        type_id: id(KIND).to_string(),
        ..Default::default()
    };
    store.add(WASH, &wash);
    store.add(NODE, &node());
    store.add(LINE, &line());
    let loose = Line {
        universe: 3,
        ..Default::default()
    };
    store.add(LOOSE_LINE, &loose);
    store
}

/// Alle Werte eines Objekts, wie sie zu lesen sind.
fn texts<R: Record>(history: &History, record: &R) -> Vec<(&'static str, String)> {
    let values = record.values().into_iter();
    values
        .filter_map(|(name, value)| Some((name, value_text(history, PROJECT, name, &value)?)))
        .collect()
}

#[test]
fn parts_have_names_even_when_deleted() {
    let mut store = plan();
    let expected = [
        (FEED, Part::Feed, "Bühne"),
        (KIND, Part::FixtureType, "Spot, 16 Bit"),
        (SPOT, Part::Fixture, "Spot 1 (101)"),
        (WASH, Part::Fixture, "Wash 1"),
        (NODE, Part::Node, "Dimmerland"),
        (LINE, Part::Line, "Dimmerland Ausgang 2"),
        (LOOSE_LINE, Part::Line, "ohne Node, Universum 3"),
    ];
    let check = |history: &History| {
        for (at, part, name) in expected {
            assert_eq!(Part::of(history, object(at)), Some(part));
            assert_eq!(part.name(history, object(at)).as_deref(), Some(name));
        }
    };
    check(&store.history);
    store.write(expected.map(|(at, ..)| (object(at), Action::Delete)));
    check(&store.history);
}

#[test]
fn other_objects_are_no_part() {
    let mut store = Store::default();
    let title = Action::Set {
        field: Field::new("task.title"),
        value: Value::Text("Rider lesen".to_owned()),
    };
    store.write([(object(1), title)]);
    for at in [1, 2] {
        assert_eq!(Part::of(&store.history, object(at)), None);
    }
}

#[test]
fn values_have_units_and_names_instead_of_ids() {
    let history = plan().history;
    let line = Line {
        locked: true,
        ..line()
    };
    let expected: [(Vec<_>, &[(&str, &str)]); 5] = [
        (
            texts(&history, &feed()),
            &[
                (field::FEED_MILLIAMPS, "63 A"),
                (field::FEED_FUSE, "32 A"),
                (field::FEED_CIRCUIT_MILLIAMPS, "16 A"),
                (field::FEED_OUTLET_MILLIAMPS, "16 A"),
                (field::FEED_CABLE, "25 m, 2,5 mm²"),
            ],
        ),
        (
            texts(&history, &kind()),
            &[
                (field::TYPE_TRADE, "Licht"),
                (field::TYPE_MILLIWATTS, "574,5 W"),
                (field::TYPE_COS_PHI, "0,95"),
                (field::TYPE_CHANNELS, "24 + 1"),
            ],
        ),
        (
            texts(&history, &spot()),
            &[
                (field::FIXTURE_TYPE, "Spot, 16 Bit"),
                (field::FIXTURE_POSITION, "Quer 2,5 m, Tiefe -4 m, Höhe 0 m"),
                (field::FIXTURE_PATCH, "2.101, Keine Adresse"),
                (field::FIXTURE_CIRCUIT, "Bühne L1.2 (von Hand)"),
            ],
        ),
        (
            texts(&history, &node()),
            &[
                (field::NODE_OUTPUTS, "1: Universum 2, 2: frei"),
                (field::NODE_POSITION, "Quer 0 m, Tiefe 0 m, Höhe 0 m"),
            ],
        ),
        (
            texts(&history, &line),
            &[
                (field::LINE_FIXTURES, "Spot 1 (101), Wash 1 (von Hand)"),
                (field::LINE_OUTPUT, "Dimmerland Ausgang 2"),
            ],
        ),
    ];
    for (texts, expected) in expected {
        let texts: Vec<_> = texts.iter().map(|(name, text)| (*name, &**text)).collect();
        assert_eq!(texts, expected);
    }
}

#[test]
fn settings_are_readable() {
    let settings = Settings {
        voltage: 230.0,
        cos_phi: 0.9,
        reserve: 0.2,
        simultaneity: 1.0,
        max_imbalance: 0.125,
        max_per_circuit: 0,
        max_voltage_drop: 0.0325,
        max_line_m: 300.0,
        slack_m: 1.5,
        ..Default::default()
    };
    let texts = texts(&History::default(), &settings);
    let texts: Vec<_> = texts.iter().map(|(_, text)| text.as_str()).collect();
    let expected = [
        "230 V",
        "0,9",
        "20 %",
        "100 %",
        "12,5 %",
        "Unbegrenzt",
        "3,25 %",
        "300 m",
        "1,5 m",
    ];
    assert_eq!(texts, expected);
}

/// Aus einer neueren Version oder beschädigt: nie eine Kennung zeigen, wo ein
/// Name hingehört, und nicht abstürzen.
#[test]
fn unknown_references_and_broken_values_stay_readable() {
    let history = History::default();
    let text =
        |name: &str, text: &str| value_text(&history, PROJECT, name, &Value::Text(text.to_owned()));
    let missing = id(99);
    for (name, value, expected) in [
        (
            field::LINE_OUTPUT,
            format!("{missing}/1"),
            "Node ohne Namen Ausgang 1",
        ),
        (
            field::LINE_FIXTURES,
            format!("auto {missing}"),
            "Gerät ohne Namen",
        ),
        (
            field::LINE_FIXTURES,
            "hand ".to_owned(),
            "Keine Geräte (von Hand)",
        ),
        (
            field::FIXTURE_CIRCUIT,
            format!("auto {missing}/3P/1"),
            "Zuleitung ohne Namen Drehstrom 1",
        ),
        (field::FIXTURE_PATCH, "x".to_owned(), "Keine Adresse"),
        (field::NODE_OUTPUTS, String::new(), "Keine Ausgänge"),
        (field::FEED_CABLE, "x".to_owned(), "Unbekannt"),
        ("feed.circuit_cable.L1/2", "-/1500".to_owned(), "1,5 mm²"),
    ] {
        assert_eq!(text(name, &value).as_deref(), Some(expected));
    }
    let kind = value_text(&history, PROJECT, field::FIXTURE_TYPE, &Value::Id(missing));
    assert_eq!(kind.as_deref(), Some("Gerätetyp ohne Namen"));
    assert_eq!(text("neu.feld", "Wert"), None);
    assert_eq!(text(field::FEED_NAME, "1/2"), None);
}

#[test]
fn every_field_has_a_label() {
    for name in field::ALL {
        assert!(field_label(name).is_some(), "{name}");
    }
    assert_eq!(
        field_label("feed.circuit_cable.L1/2").unwrap(),
        "Leitung L1.2"
    );
    assert_eq!(
        field_label("feed.circuit_cable.3P/1").unwrap(),
        "Leitung Drehstrom 1"
    );
    assert_eq!(field_label("neu.feld"), None);
}

/// Schützt [`field::ALL`] vor Lücken: Auch was der Import und die Annahmen
/// schreiben, steht darin.
#[test]
fn all_written_fields_are_known() {
    let mut store = plan();
    let import = Import {
        types: vec![kind()],
        fixtures: vec![spot()],
        nodes: vec![node()],
        ..Default::default()
    };
    store.import(&import);
    let settings = create(&Settings::default());
    let project = Project::object(PROJECT);
    store.write(settings.into_iter().map(|action| (project, action)));
    for (object, state) in store.history.state() {
        for name in state.fields.keys() {
            assert!(field::ALL.contains(&name.as_str()), "{object:?} {name:?}");
        }
    }
}
