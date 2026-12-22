//! Meldungen der Planer in der Checkliste.

use std::collections::{BTreeMap, BTreeSet};

use ep_core::{Id, OpenPoint, Planner, PlannerPoint, ProjectFacts};
use ep_planner::checklist_points;
use planner_core::model::{
    Cable, Feed, Fixture, FixtureType, Line, Node, Patch, Project, Settings, Trade,
};
use proptest::{collection::vec, prelude::*};

/// Regel und eine Änderung, die ihre Ursache ändert.
type CauseChange = (&'static str, fn(&mut Project));

const PROJECT: Id = Id::from_u128(1);

fn kind(id: &str, watts: Option<f64>, trade: Trade) -> FixtureType {
    FixtureType {
        id: id.to_owned(),
        name: id.to_owned(),
        watts,
        trade,
        cos_phi: Some(1.0),
        ..Default::default()
    }
}

fn fixture(id: &str, type_id: &str, circuit: &str) -> Fixture {
    Fixture {
        id: id.to_owned(),
        name: id.to_owned(),
        type_id: type_id.to_owned(),
        circuit: Some(circuit.to_owned()),
        ..Default::default()
    }
}

/// Eine Zuleitung mit 16 A, geplant bis 12,8 A, und ein Gerät mit 3000 W, also 13 A.
fn in_reserve() -> Project {
    Project {
        feeds: vec![Feed {
            id: "feed".to_owned(),
            name: "Bühne".to_owned(),
            ..Default::default()
        }],
        types: vec![kind("spot", Some(3000.0), Trade::Light)],
        fixtures: vec![fixture("one", "spot", "feed/L1/1")],
        ..Default::default()
    }
}

fn with_facts<T>(
    points: &[PlannerPoint],
    confirmed: &BTreeSet<Id>,
    read: impl FnOnce(ProjectFacts<'_>) -> T,
) -> T {
    read(ProjectFacts {
        project: PROJECT,
        location: Some("Halle 1"),
        periods: &BTreeMap::new(),
        materials: &[],
        bookings: &[],
        packing_list: &[],
        objects: &BTreeMap::new(),
        tasks: &[],
        planner_points: points,
        confirmed,
    })
}

/// Bestätigt alles, was sich bestätigen lässt.
fn confirm_all(plan: &Project) -> BTreeSet<Id> {
    let points = checklist_points(plan);
    with_facts(&points, &BTreeSet::new(), |facts| {
        let points = points.iter().cloned().map(OpenPoint::Planner);
        points
            .filter_map(|point| facts.confirmation(&point))
            .collect()
    })
}

/// Regeln der offenen Punkte beider Planer.
fn open_rules(plan: &Project, confirmed: &BTreeSet<Id>) -> Vec<String> {
    let points = checklist_points(plan);
    let open = with_facts(&points, confirmed, |facts| facts.checklist().open);
    let rules = open.into_iter().filter_map(|point| match point {
        OpenPoint::Planner(point) => Some(point.rule),
        _ => None,
    });
    rules.collect()
}

#[test]
fn overload_cannot_be_confirmed_and_disappears_when_fixed() {
    let mut plan = in_reserve();
    plan.types[0].watts = Some(4000.0);
    let rules = ["circuit_overload", "feed_overload"];
    assert_eq!(open_rules(&plan, &BTreeSet::new()), rules);
    assert_eq!(confirm_all(&plan), BTreeSet::new());

    plan.types[0].watts = Some(2000.0);
    assert_eq!(open_rules(&plan, &BTreeSet::new()), [""; 0]);
}

#[test]
fn missing_watts_cannot_be_confirmed() {
    let mut plan = in_reserve();
    plan.types[0].watts = None;
    assert_eq!(open_rules(&plan, &confirm_all(&plan)), ["missing_watts"]);
}

#[test]
fn errors_come_before_what_can_be_confirmed() {
    let mut plan = in_reserve();
    plan.types.push(kind("unknown", None, Trade::Light));
    plan.fixtures.push(fixture("two", "unknown", "feed/L1/1"));
    let rules = ["missing_watts", "circuit_reserve", "feed_reserve"];
    assert_eq!(open_rules(&plan, &BTreeSet::new()), rules);
}

#[test]
fn confirmation_holds_only_for_the_same_values() {
    let plan = in_reserve();
    let confirmed = confirm_all(&plan);
    let rules = ["circuit_reserve", "feed_reserve"];
    assert_eq!(open_rules(&plan, &BTreeSet::new()), rules);
    assert_eq!(open_rules(&plan, &confirmed), [""; 0]);

    // Ein anderer Name ändert den Text, aber nicht die Ursache.
    let mut renamed = plan.clone();
    renamed.feeds[0].name = "Saal".to_owned();
    renamed.fixtures[0].name = "Spot links".to_owned();
    assert_eq!(open_rules(&renamed, &confirmed), [""; 0]);

    let mut more_load = plan.clone();
    more_load.types[0].watts = Some(3001.0);
    assert_eq!(open_rules(&more_load, &confirmed), rules);
    let mut other_limit = plan.clone();
    other_limit.settings.reserve = 0.21;
    assert_eq!(open_rules(&other_limit, &confirmed), rules);
    // Aus der Warnung wird ein Fehler: Die alte Bestätigung hilft nicht.
    let mut overloaded = plan;
    overloaded.types[0].watts = Some(4000.0);
    let rules = ["circuit_overload", "feed_overload"];
    assert_eq!(open_rules(&overloaded, &confirmed), rules);
}

#[test]
fn each_phase_is_confirmed_on_its_own() {
    let mut plan = in_reserve();
    plan.feeds[0].phases = 3;
    for (id, circuit) in [("two", "feed/L2/1"), ("three", "feed/L3/1")] {
        plan.fixtures.push(fixture(id, "spot", circuit));
    }
    assert_eq!(checklist_points(&plan).len(), 6);
    assert_eq!(confirm_all(&plan).len(), 6);
}

/// Ein Plan, in dem jede Regel meldet, die sich bestätigen lässt.
fn every_warning() -> Project {
    let mut plan = in_reserve();
    plan.settings = Settings {
        max_per_circuit: 1,
        max_per_line: 1,
        max_line_m: 5.0,
        max_voltage_drop: 0.01,
        ..Default::default()
    };
    let cable = Cable {
        length_m: Some(50.0),
        area_mm2: Some(1.5),
    };
    plan.feeds[0].phases = 3;
    plan.feeds[0].cable = cable.clone();
    plan.circuit_cables.insert("feed/L1/1".to_owned(), cable);
    plan.types[0].watts = Some(1450.0);
    plan.types[0].watts_source = "gdtf-lampe".to_owned();
    plan.types[0].channels = vec![10];
    plan.types.push(kind("box", Some(100.0), Trade::Sound));
    plan.fixtures.push(fixture("two", "spot", "feed/L1/1"));
    plan.fixtures.push(fixture("box", "box", "feed/L1/1"));
    for one in &mut plan.fixtures[..2] {
        one.patch = vec![Some(Patch {
            universe: 1,
            address: 1,
        })];
        one.x = 10.0;
    }
    plan.nodes = vec![Node {
        id: "node".to_owned(),
        ports: vec![None],
        ..Default::default()
    }];
    plan.lines = vec![Line {
        id: "line".to_owned(),
        node: "node".to_owned(),
        universe: 1,
        fixtures: vec!["one".to_owned(), "two".to_owned()],
        ..Default::default()
    }];
    plan
}

/// Nach jeder Änderung gilt die Regel weiter, aber mit anderer Ursache.
#[test]
fn every_warning_reopens_when_its_cause_changes() {
    let plan = every_warning();
    let confirmed = confirm_all(&plan);
    assert_eq!(open_rules(&plan, &confirmed), [""; 0]);

    let changes: [CauseChange; 14] = [
        ("circuit_count", |plan| {
            plan.fixtures[2].circuit = Some("feed/L2/1".to_owned());
        }),
        ("circuit_count", |plan| plan.settings.max_per_circuit = 2),
        ("circuit_reserve", |plan| plan.types[1].watts = Some(101.0)),
        ("feed_reserve", |plan| plan.types[1].watts = Some(101.0)),
        ("imbalance", |plan| plan.settings.max_imbalance = 0.3),
        ("lamp_only", |plan| plan.types[0].watts = Some(1451.0)),
        ("line_length", |plan| plan.fixtures[1].x = 11.0),
        ("line_length", |plan| plan.settings.max_line_m = 6.0),
        ("line_planned", |plan| {
            let mut third = plan.fixtures[1].clone();
            third.id = "third".to_owned();
            plan.lines[0].fixtures.push(third.id.clone());
            plan.fixtures.push(third);
        }),
        ("same_address", |plan| {
            for one in &mut plan.fixtures[..2] {
                one.patch[0].as_mut().unwrap().address = 2;
            }
        }),
        ("sound_shared_circuit", |plan| {
            plan.types.push(kind("wall", Some(1.0), Trade::Video));
            plan.fixtures.push(fixture("wall", "wall", "feed/L1/1"));
        }),
        ("sound_shared_feed", |plan| {
            plan.fixtures[2].circuit = Some("feed/L2/1".to_owned());
        }),
        ("voltage_drop", |plan| {
            plan.circuit_cables.get_mut("feed/L1/1").unwrap().length_m = Some(51.0);
        }),
        ("voltage_drop", |plan| {
            plan.settings.max_voltage_drop = 0.011
        }),
    ];
    let all: BTreeSet<_> = open_rules(&plan, &BTreeSet::new()).into_iter().collect();
    let tested: BTreeSet<_> = changes.iter().map(|(rule, _)| rule.to_string()).collect();
    assert_eq!(all, tested);
    for (rule, change) in changes {
        let mut changed = plan.clone();
        change(&mut changed);
        let open = open_rules(&changed, &confirmed);
        assert!(open.contains(&rule.to_owned()), "{rule}: {open:?}");
    }
}

#[test]
fn points_name_the_planner_that_can_fix_them() {
    let mut plan = in_reserve();
    plan.types[0].channels = vec![10];
    plan.nodes = vec![Node::default()];
    let planners: BTreeSet<(Planner, String)> = checklist_points(&plan)
        .into_iter()
        .map(|point| (point.planner, point.rule))
        .collect();
    let expected = [
        (Planner::Power, "circuit_reserve"),
        (Planner::Power, "feed_reserve"),
        (Planner::Dmx, "unpatched"),
    ];
    let expected = expected.map(|(planner, rule)| (planner, rule.to_owned()));
    assert_eq!(planners, BTreeSet::from(expected));
}

#[test]
fn gaps_of_an_unused_planner_do_not_appear() {
    let mut plan = in_reserve();
    let feeds = std::mem::take(&mut plan.feeds);
    plan.types[0].channels = vec![10];
    plan.types.push(kind("unknown", None, Trade::Light));
    let mut patched = fixture("two", "spot", "");
    patched.patch = vec![Some(Patch {
        universe: 1,
        address: 1,
    })];
    plan.fixtures.push(patched);
    plan.fixtures.push(fixture("three", "unknown", ""));
    let none = BTreeSet::new();
    assert_eq!(open_rules(&plan, &none), [""; 0]);

    let mut with_node = plan.clone();
    with_node.nodes = vec![Node::default()];
    assert_eq!(open_rules(&with_node, &none), ["unpatched", "unwired"]);
    let mut with_feed = plan.clone();
    with_feed.feeds = feeds;
    let rules = [
        "missing_watts",
        "unassigned",
        "circuit_reserve",
        "feed_reserve",
    ];
    assert_eq!(open_rules(&with_feed, &none), rules);

    // Zwei Geräte auf überschneidenden Adressen sind auch ohne Node ein Fehler.
    plan.fixtures[0].patch = vec![Some(Patch {
        universe: 1,
        address: 5,
    })];
    assert_eq!(open_rules(&plan, &none), ["overlap"]);
}

prop_compose! {
    /// Wenige Kreise und Adressen, damit vieles zusammentrifft.
    fn any_plan()(
        types in vec((prop::option::of(0u32..3000), 0usize..4, any::<bool>()), 1..4),
        fixtures in vec((0usize..4, 0u32..4, 1u32..3, prop::option::of(1u32..3)), 0..12),
        max in 0u32..4,
    ) -> Project {
        let trades = [Trade::Light, Trade::Sound, Trade::Video, Trade::Other];
        let mut plan = in_reserve();
        plan.settings.max_per_circuit = max;
        plan.feeds[0].phases = 3;
        plan.feeds[0].circuits_per_phase = 2;
        plan.types = types
            .into_iter()
            .enumerate()
            .map(|(index, (watts, trade, is_lamp))| FixtureType {
                channels: vec![8],
                watts_source: if is_lamp { "gdtf-lampe" } else { "" }.to_owned(),
                ..kind(&index.to_string(), watts.map(f64::from), trades[trade])
            })
            .collect();
        plan.fixtures = fixtures
            .into_iter()
            .enumerate()
            .map(|(index, (kind, phase, number, address))| Fixture {
                patch: vec![address.map(|address| Patch { universe: 1, address })],
                ..fixture(&index.to_string(), &kind.to_string(), &format!("feed/L{phase}/{number}"))
            })
            .collect();
        plan
    }
}

proptest! {
    /// Zwei verschiedene Meldungen teilen sich nie eine Bestätigung, sonst
    /// verschwände eine davon ungesehen.
    #[test]
    fn different_points_never_share_a_confirmation(plan in any_plan()) {
        let points: BTreeSet<_> = checklist_points(&plan).into_iter().collect();
        let confirmable = points.iter().filter(|point| point.confirmable).count();
        prop_assert_eq!(confirm_all(&plan).len(), confirmable);
        prop_assert!(points.iter().all(|point| point.confirmable != point.cause.is_empty()));
    }

    #[test]
    fn order_of_fixtures_does_not_matter(plan in any_plan()) {
        let mut reversed = plan.clone();
        reversed.fixtures.reverse();
        prop_assert_eq!(confirm_all(&plan), confirm_all(&reversed));
    }
}
