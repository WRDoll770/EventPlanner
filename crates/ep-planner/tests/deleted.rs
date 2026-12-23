//! Gelöschte Teile des Plans finden und wiederherstellen.

mod common;

use common::{PROJECT, Store, id, object};
use ep_core::{Action, Change, WallTime};
use ep_planner::{DeletedPart, Part, load, restore};
use planner_core::model::{Feed, Fixture, FixtureType, Line, Node};

const KIND: u128 = 10;
const FEED: u128 = 20;
const SPOT: u128 = 30;
const SECOND: u128 = 31;
const NODE: u128 = 40;
const LINE: u128 = 50;

fn example() -> Store {
    let mut store = Store::default();
    let text = |value: u128| id(value).to_string();
    store.add(
        KIND,
        &FixtureType {
            id: text(KIND),
            name: "Spot".to_owned(),
            ..Default::default()
        },
    );
    store.add(
        FEED,
        &Feed {
            id: text(FEED),
            name: "Bühne".to_owned(),
            amps: 63.0,
            ..Default::default()
        },
    );
    for (at, name) in [(SPOT, "Spot 1"), (SECOND, "")] {
        store.add(
            at,
            &Fixture {
                id: text(at),
                name: name.to_owned(),
                type_id: text(KIND),
                ..Default::default()
            },
        );
    }
    store.add(
        NODE,
        &Node {
            id: text(NODE),
            name: "Links".to_owned(),
            ports: vec![Some(1)],
            ..Default::default()
        },
    );
    store.add(
        LINE,
        &Line {
            id: text(LINE),
            node: text(NODE),
            universe: 1,
            fixtures: vec![text(SPOT)],
            ..Default::default()
        },
    );
    store
}

/// Löscht alles in einem Schritt, so wie beim Speichern mit einer Uhrzeit.
fn delete(store: &mut Store, time: u64, device: u128, objects: &[u128]) {
    for (number, at) in (0u128..).zip(objects) {
        let content = store
            .history
            .next_change(
                id(9_000_000 + u128::from(time) * 100 + device * 10 + number),
                WallTime::from_unix_millis(time),
                id(device),
                id(3),
                object(*at),
                Action::Delete,
            )
            .unwrap();
        store.history.insert(Change {
            content,
            signature: None,
        });
    }
}

fn found(store: &Store, at: u128) -> Option<(Part, Option<String>)> {
    DeletedPart::find(&store.history, object(at)).map(|one| (one.part, one.name))
}

#[test]
fn every_part_is_found_and_comes_back_unchanged() {
    for (at, part, name) in [
        (KIND, Part::FixtureType, Some("Spot")),
        (FEED, Part::Feed, Some("Bühne")),
        (SPOT, Part::Fixture, Some("Spot 1")),
        (SECOND, Part::Fixture, None),
        (NODE, Part::Node, Some("Links")),
        (LINE, Part::Line, Some("Links Ausgang 1")),
    ] {
        let mut store = example();
        let before = load(&store.history, PROJECT);
        assert_eq!(found(&store, at), None, "noch nicht gelöscht");
        assert!(restore(&store.history, object(at)).is_empty());

        delete(&mut store, 5, 2, &[at]);
        assert_eq!(found(&store, at), Some((part, name.map(str::to_owned))));
        let actions = restore(&store.history, object(at));
        assert_eq!(actions, [(object(at), Action::Restore)]);
        store.write(actions);
        assert_eq!(load(&store.history, PROJECT), before);
        assert_eq!(found(&store, at), None);
    }
}

#[test]
fn type_brings_back_only_what_was_deleted_with_it() {
    let mut store = example();
    delete(&mut store, 5, 2, &[SECOND]);
    delete(&mut store, 6, 2, &[KIND, SPOT]);
    // Ohne ihren Typ wären die Geräte nirgends zu sehen.
    assert_eq!(found(&store, SPOT), None);
    assert_eq!(found(&store, SECOND), None);

    let actions = restore(&store.history, object(KIND));
    let expected = [KIND, SPOT].map(|at| (object(at), Action::Restore));
    assert_eq!(actions, expected);
    store.write(actions);
    assert_eq!(found(&store, SPOT), None);
    assert_eq!(found(&store, SECOND), Some((Part::Fixture, None)));
}

#[test]
fn deletion_of_another_device_at_the_same_time_stays() {
    let mut store = example();
    let mut other = example();
    delete(&mut store, 5, 2, &[KIND]);
    delete(&mut other, 5, 4, &[SPOT]);
    for (content, _) in other.history.iter() {
        store.history.insert(Change {
            content: content.clone(),
            signature: None,
        });
    }
    let actions = restore(&store.history, object(KIND));
    assert_eq!(actions, [(object(KIND), Action::Restore)]);
}

#[test]
fn what_is_not_part_of_the_plan_is_left_out() {
    let mut store = example();
    let title = ep_core::TaskTitle::new("Anrufen").unwrap();
    store.write(
        title
            .create()
            .into_iter()
            .map(|action| (object(60), action)),
    );
    delete(&mut store, 5, 2, &[60]);
    assert_eq!(found(&store, 60), None);
    assert_eq!(found(&store, 99), None);
}

#[test]
fn fixture_brings_its_type_back_so_it_can_be_seen() {
    let mut store = example();
    let before = load(&store.history, PROJECT);
    delete(&mut store, 5, 2, &[KIND, SPOT, SECOND]);
    let actions = restore(&store.history, object(SPOT));
    let mut restored: Vec<_> = actions.iter().map(|(object, _)| *object).collect();
    restored.sort();
    assert_eq!(restored, [KIND, SPOT, SECOND].map(object));
    store.write(actions);
    assert_eq!(load(&store.history, PROJECT), before);

    // Auch wenn beides einzeln gelöscht wurde.
    delete(&mut store, 6, 2, &[SPOT]);
    delete(&mut store, 7, 2, &[KIND]);
    let actions = restore(&store.history, object(SPOT));
    let expected = [SPOT, KIND].map(|at| (object(at), Action::Restore));
    assert_eq!(actions, expected);
}
