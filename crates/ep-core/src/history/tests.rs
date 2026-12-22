use proptest::{collection::vec, prelude::*, sample::subsequence};

use super::*;
use crate::Value;

const DEVICE_A: Id = Id::from_u128(0xa);
const DEVICE_B: Id = Id::from_u128(0xb);
const AUTHOR: Id = Id::from_u128(0xc);
const CASE: ObjectRef = ObjectRef {
    project: Id::from_u128(1),
    object: Id::from_u128(2),
};
const NOON: u64 = 1_800_000_000_000;
const HOUR: u64 = 3_600_000;

fn id(value: u128) -> Id {
    Id::from_u128(value)
}

fn ids(values: &[u128]) -> BTreeSet<Id> {
    values.iter().copied().map(id).collect()
}

fn set(field: &str, value: &str) -> Action {
    Action::Set {
        field: Field::new(field),
        value: Value::Text(value.into()),
    }
}

fn unsigned(content: ChangeContent) -> Change {
    Change {
        content,
        signature: None,
    }
}

/// Schreibt eine Änderung auf einem Gerät und nimmt sie dort auf.
fn write(history: &mut History, change_id: u128, millis: u64, device: Id, action: Action) {
    let now = WallTime::from_unix_millis(millis);
    let content = history
        .next_change(id(change_id), now, device, AUTHOR, CASE, action)
        .unwrap();
    assert!(history.insert(unsigned(content)));
}

fn receive(to: &mut History, from: &History) {
    to.extend(from.iter().map(|(content, signature)| Change {
        content: content.clone(),
        signature: signature.cloned(),
    }));
}

fn exchange(a: &mut History, b: &mut History) {
    receive(a, b);
    receive(b, a);
    assert_eq!(a, b);
}

fn without(history: &History, removed: u128) -> History {
    let mut rest = History::default();
    rest.extend(
        history
            .iter()
            .filter(|(content, _)| content.id != id(removed))
            .map(|(content, _)| unsigned(content.clone())),
    );
    rest
}

/// Kennung der geltenden und der gleichzeitigen Änderungen an einem Feld.
fn field_ids(history: &History, field: &str) -> (Id, Vec<Id>) {
    let state = history.object_state(CASE).unwrap();
    let field_state = &state.fields[&Field::new(field)];
    (
        field_state.current.id,
        field_state.concurrent.iter().map(|c| c.id).collect(),
    )
}

#[test]
fn empty_history_has_no_state() {
    let history = History::default();
    assert!(history.state().is_empty());
    assert_eq!(history.object_state(CASE), None);
    assert_eq!(history.latest_timestamp(), None);
    assert_eq!(history.field_changes(CASE, &Field::new("title")).count(), 0);
}

#[test]
fn edits_of_different_fields_are_both_kept() {
    let (mut a, mut b) = (History::default(), History::default());
    write(&mut a, 1, NOON, DEVICE_A, set("title", "Case 1"));
    write(&mut b, 2, NOON + 1, DEVICE_B, set("location", "Regal 4"));
    exchange(&mut a, &mut b);

    assert_eq!(field_ids(&a, "title"), (id(1), vec![]));
    assert_eq!(field_ids(&a, "location"), (id(2), vec![]));
}

#[test]
fn newer_of_two_independent_edits_wins_and_the_other_stays_available() {
    let (mut a, mut b) = (History::default(), History::default());
    write(&mut a, 1, NOON + 1, DEVICE_A, set("title", "neu"));
    write(&mut b, 2, NOON, DEVICE_B, set("title", "alt"));
    exchange(&mut a, &mut b);

    assert_eq!(field_ids(&a, "title"), (id(1), vec![id(2)]));
    let title = Field::new("title");
    let actions: Vec<_> = a.field_changes(CASE, &title).map(|c| &c.action).collect();
    assert_eq!(actions, [&set("title", "neu"), &set("title", "alt")]);
}

#[test]
fn edit_after_a_known_one_is_no_conflict_even_if_the_clock_is_behind() {
    let (mut a, mut b) = (History::default(), History::default());
    write(&mut a, 1, NOON, DEVICE_A, set("title", "erst"));
    receive(&mut b, &a);
    write(&mut b, 2, NOON - HOUR, DEVICE_B, set("title", "dann"));
    exchange(&mut a, &mut b);

    assert_eq!(field_ids(&a, "title"), (id(2), vec![]));
}

#[test]
fn edit_after_a_conflict_settles_it() {
    let (mut a, mut b) = (History::default(), History::default());
    write(&mut a, 1, NOON, DEVICE_A, set("title", "eins"));
    write(&mut b, 2, NOON, DEVICE_B, set("title", "zwei"));
    exchange(&mut a, &mut b);
    write(&mut a, 3, NOON + 1, DEVICE_A, set("title", "drei"));

    assert_eq!(field_ids(&a, "title"), (id(3), vec![]));
    assert_eq!(a.field_changes(CASE, &Field::new("title")).count(), 3);
}

#[test]
fn old_device_does_not_bring_back_a_deleted_object() {
    let (mut a, mut b) = (History::default(), History::default());
    write(&mut a, 1, NOON, DEVICE_A, set("title", "Case 1"));
    receive(&mut b, &a);
    write(&mut a, 2, NOON + 1, DEVICE_A, Action::Delete);
    // Gerät B weiß nichts von der Löschung und ändert später noch etwas.
    write(&mut b, 3, NOON + HOUR, DEVICE_B, set("title", "Case 2"));
    exchange(&mut a, &mut b);

    let state = a.object_state(CASE).unwrap();
    assert!(state.is_deleted());
    assert_eq!(state.deleted_by.unwrap().id, id(2));
    assert_eq!(state.fields[&Field::new("title")].current.id, id(3));
}

fn is_deleted(history: &History) -> bool {
    history.object_state(CASE).unwrap().is_deleted()
}

fn seen_by(history: &History, change_id: u128) -> BTreeSet<Id> {
    let mut changes = history.iter().map(|(content, _)| content);
    let change = changes.find(|content| content.id == id(change_id));
    change.unwrap().seen.clone()
}

#[test]
fn restored_object_has_the_newest_value_of_every_field() {
    let (mut a, mut b) = (History::default(), History::default());
    write(&mut a, 1, NOON, DEVICE_A, set("title", "Case 1"));
    write(&mut a, 2, NOON, DEVICE_A, set("location", "Regal 4"));
    receive(&mut b, &a);
    write(&mut a, 3, NOON + 1, DEVICE_A, Action::Delete);
    // Gerät B weiß weder von der Löschung noch vom Wiederherstellen.
    write(&mut b, 4, NOON + HOUR, DEVICE_B, set("title", "Case 2"));
    write(&mut a, 5, NOON + 2, DEVICE_A, Action::Restore);
    assert!(!is_deleted(&a));
    assert_eq!(field_ids(&a, "title"), (id(1), vec![]));

    exchange(&mut a, &mut b);
    assert!(!is_deleted(&a));
    assert_eq!(field_ids(&a, "title"), (id(4), vec![]));
    assert_eq!(field_ids(&a, "location"), (id(2), vec![]));
}

/// Beide kannten denselben Stand: Das Objekt war gelöscht. Einer stellt es
/// wieder her, der andere stellt es auch wieder her und löscht es erneut. Diese
/// zweite Löschung kannte das erste Wiederherstellen nicht und umgekehrt.
#[test]
fn deletion_unknown_to_the_restore_applies_whichever_is_newer() {
    for (restored_at, deleted_at) in [(NOON, NOON + HOUR), (NOON + HOUR, NOON)] {
        let (mut a, mut b) = (History::default(), History::default());
        write(&mut a, 1, NOON - HOUR, DEVICE_A, Action::Delete);
        receive(&mut b, &a);
        write(&mut a, 2, restored_at, DEVICE_A, Action::Restore);
        write(&mut b, 3, deleted_at, DEVICE_B, Action::Restore);
        write(&mut b, 4, deleted_at, DEVICE_B, Action::Delete);
        exchange(&mut a, &mut b);

        let deleted_by = a.object_state(CASE).unwrap().deleted_by;
        assert_eq!(deleted_by.unwrap().id, id(4));

        // Jetzt ist sie bekannt und lässt sich aufheben.
        write(&mut a, 5, NOON, DEVICE_A, Action::Restore);
        exchange(&mut a, &mut b);
        assert!(!is_deleted(&b));
    }
}

#[test]
fn restore_undoes_all_known_deletions() {
    let (mut a, mut b) = (History::default(), History::default());
    write(&mut a, 1, NOON, DEVICE_A, Action::Delete);
    write(&mut b, 2, NOON, DEVICE_B, Action::Delete);
    exchange(&mut a, &mut b);
    write(&mut a, 3, NOON, DEVICE_A, Action::Restore);

    assert_eq!(seen_by(&a, 3), ids(&[1, 2]));
    assert!(!is_deleted(&a));
}

#[test]
fn restored_object_can_be_deleted_again() {
    let mut a = History::default();
    write(&mut a, 1, NOON, DEVICE_A, set("title", "Case 1"));
    write(&mut a, 2, NOON, DEVICE_A, Action::Delete);
    write(&mut a, 3, NOON, DEVICE_A, Action::Restore);
    write(&mut a, 4, NOON, DEVICE_A, Action::Delete);

    assert!(is_deleted(&a));
    // Die erste Löschung kannte schon das Wiederherstellen.
    assert_eq!(seen_by(&a, 4), ids(&[1, 3]));
}

/// Kommt eine Löschung verspätet an, die über eine andere schon bekannt war,
/// verschwindet das Objekt nicht wieder.
#[test]
fn restore_also_covers_deletions_known_only_through_another_change() {
    let mut a = History::default();
    write(&mut a, 1, NOON, DEVICE_A, Action::Delete);
    write(&mut a, 2, NOON, DEVICE_A, Action::Delete);
    let mut b = without(&a, 1);
    write(&mut b, 3, NOON, DEVICE_B, Action::Restore);
    assert_eq!(seen_by(&b, 3), ids(&[2]));

    exchange(&mut a, &mut b);
    assert!(!is_deleted(&b));
}

#[test]
fn restore_reports_a_deletion_that_has_not_arrived() {
    let mut a = History::default();
    write(&mut a, 1, NOON, DEVICE_A, set("title", "Case 1"));
    write(&mut a, 2, NOON, DEVICE_A, Action::Delete);
    write(&mut a, 3, NOON, DEVICE_A, Action::Restore);
    let incomplete = without(&a, 2);

    let state = incomplete.object_state(CASE).unwrap();
    assert!(!state.is_deleted());
    assert_eq!(state.missing, ids(&[2]));
}

#[test]
fn restore_without_a_deletion_changes_nothing() {
    let mut a = History::default();
    write(&mut a, 1, NOON, DEVICE_A, set("title", "Case 1"));
    write(&mut a, 2, NOON, DEVICE_A, Action::Restore);

    assert_eq!(seen_by(&a, 2), ids(&[1]));
    assert!(!is_deleted(&a));
    assert_eq!(field_ids(&a, "title"), (id(1), vec![]));
}

/// Eine gefälschte Wiederherstellung kann keine Löschung vorab aufheben.
#[test]
fn restore_cannot_undo_a_newer_deletion() {
    let mut a = History::default();
    write(&mut a, 1, NOON, DEVICE_A, Action::Restore);
    let mut forged = a.iter().next().unwrap().0.clone();
    forged.id = id(2);
    forged.seen = ids(&[3]);
    a.insert(unsigned(forged));
    write(&mut a, 3, NOON + 1, DEVICE_A, Action::Delete);

    assert!(is_deleted(&a));
}

#[test]
fn deletion_knows_the_visible_changes_of_all_fields() {
    let mut a = History::default();
    write(&mut a, 1, NOON, DEVICE_A, set("title", "alt"));
    write(&mut a, 2, NOON, DEVICE_A, set("title", "neu"));
    write(&mut a, 3, NOON, DEVICE_A, set("location", "Regal 4"));
    write(&mut a, 4, NOON, DEVICE_A, Action::Delete);

    let state = a.object_state(CASE).unwrap();
    // Die erste Änderung kannte schon die zweite.
    assert_eq!(state.deleted_by.unwrap().seen, ids(&[2, 3]));
}

#[test]
fn missing_predecessor_is_reported_and_the_newest_value_applies() {
    let mut a = History::default();
    for change_id in 1..=3 {
        write(&mut a, change_id, NOON, DEVICE_A, set("title", "x"));
    }
    let mut incomplete = without(&a, 2);

    // Ohne die mittlere Änderung ist nicht erkennbar, dass 3 auch 1 kannte.
    assert_eq!(field_ids(&incomplete, "title"), (id(3), vec![id(1)]));
    let missing = incomplete.object_state(CASE).unwrap().missing;
    assert_eq!(missing, ids(&[2]));

    receive(&mut incomplete, &a);
    assert_eq!(field_ids(&incomplete, "title"), (id(3), vec![]));
    assert!(incomplete.object_state(CASE).unwrap().missing.is_empty());
}

#[test]
fn changes_that_claim_to_know_each_other_still_give_a_value() {
    let change = |change_id, millis, seen| {
        unsigned(ChangeContent {
            timestamp: Timestamp::from_parts(WallTime::from_unix_millis(millis), 0, DEVICE_A),
            id: id(change_id),
            author: AUTHOR,
            object: CASE,
            action: set("title", "x"),
            seen: ids(seen),
            seen_decisions: BTreeSet::new(),
        })
    };
    let history: History = [change(1, NOON, &[1, 2]), change(2, NOON + 1, &[1, 2])]
        .into_iter()
        .collect();
    assert_eq!(field_ids(&history, "title"), (id(2), vec![]));
}

#[test]
fn reused_id_loses_no_change() {
    let (mut a, mut b) = (History::default(), History::default());
    write(&mut a, 1, NOON, DEVICE_A, set("title", "eins"));
    write(&mut b, 1, NOON, DEVICE_A, set("title", "zwei"));
    exchange(&mut a, &mut b);

    assert_eq!(a.iter().count(), 2);
    assert_eq!(field_ids(&a, "title"), (id(1), vec![id(1)]));
}

#[test]
fn signature_is_added_once_and_never_removed() {
    let mut history = History::default();
    write(&mut history, 1, NOON, DEVICE_A, set("title", "x"));
    let content = history.iter().next().unwrap().0.clone();
    let signature = Signature::from_bytes([1, 2, 3]);
    let signed = Change {
        content: content.clone(),
        signature: Some(signature.clone()),
    };

    assert!(history.insert(signed.clone()));
    assert!(!history.insert(signed));
    assert!(!history.insert(unsigned(content.clone())));
    let stored: Vec<_> = history.iter().collect();
    assert_eq!(stored, [(&content, Some(&signature))]);
}

#[test]
fn next_change_reports_exhausted_timestamps() {
    let mut history = History::default();
    write(&mut history, 1, u64::MAX, DEVICE_A, set("title", "x"));
    let (last, _) = history.iter().next().unwrap();
    let mut largest = last.clone();
    largest.timestamp = Timestamp::from_parts(last.timestamp.time(), u32::MAX, DEVICE_A);
    history.insert(unsigned(largest));

    let now = WallTime::from_unix_millis(NOON);
    let result = history.next_change(id(2), now, DEVICE_A, AUTHOR, CASE, Action::Delete);
    assert_eq!(result, Err(TimestampsExhausted));
}

/// Beliebige, auch widersprüchliche Änderungen. Die Werte sind klein, damit
/// gleiche Zeiten, doppelte Kennungen und Verweise im Kreis oft vorkommen.
fn any_change() -> impl Strategy<Value = Change> {
    let action = prop_oneof![
        5 => (0..3u8, 0..3i64).prop_map(|(field, value)| Action::Set {
            field: Field::new(format!("field{field}")),
            value: Value::Integer(value),
        }),
        1 => Just(Action::Delete),
        1 => Just(Action::Restore),
    ];
    (
        (0..6u64, 0..2u32, 0..3u128),
        0..12u128,
        0..2u128,
        action,
        prop::collection::btree_set((0..12u128).prop_map(id), 0..4),
        prop::option::of(0..3u8),
    )
        .prop_map(
            |((millis, counter, device), change_id, object, action, seen, signature)| Change {
                content: ChangeContent {
                    timestamp: Timestamp::from_parts(
                        WallTime::from_unix_millis(millis),
                        counter,
                        id(device),
                    ),
                    id: id(change_id),
                    author: AUTHOR,
                    object: ObjectRef {
                        project: id(0),
                        object: id(object),
                    },
                    action,
                    seen,
                    seen_decisions: BTreeSet::new(),
                },
                signature: signature.map(|byte| Signature::from_bytes([byte])),
            },
        )
}

/// Dieselben Änderungen zweimal: einmal wie erzeugt und einmal gemischt, wobei
/// einige mehrfach zugestellt werden.
fn delivered_twice() -> impl Strategy<Value = (Vec<Change>, Vec<Change>)> {
    vec(any_change(), 0..25)
        .prop_flat_map(|changes| {
            let count = changes.len();
            (Just(changes.clone()), subsequence(changes, 0..=count))
        })
        .prop_flat_map(|(changes, repeated)| {
            let delivery = [changes.clone(), repeated].concat();
            (Just(changes), Just(delivery).prop_shuffle())
        })
}

const DEVICES: usize = 3;

#[derive(Clone, Debug)]
enum Step {
    Set { field: usize },
    Delete,
    Restore,
    Receive { from: usize },
}

/// Gerät, seine gerade angezeigte Uhrzeit und was es tut.
fn any_steps() -> impl Strategy<Value = Vec<(usize, u64, Step)>> {
    let step = prop_oneof![
        6 => (0..2usize).prop_map(|field| Step::Set { field }),
        1 => Just(Step::Delete),
        1 => Just(Step::Restore),
        4 => (0..DEVICES).prop_map(|from| Step::Receive { from }),
    ];
    vec((0..DEVICES, 0..10u64, step), 0..40)
}

const FIELDS: [&str; 2] = ["title", "location"];

/// Spielt die Schritte durch. Zu jeder Änderung steht dabei, was das Gerät beim
/// Schreiben wirklich alles kannte, unabhängig von `seen`.
fn simulate(steps: Vec<(usize, u64, Step)>) -> (Vec<History>, BTreeMap<Id, BTreeSet<Id>>) {
    let mut devices = vec![History::default(); DEVICES];
    let mut known = BTreeMap::new();
    for (number, (device, millis, step)) in steps.into_iter().enumerate() {
        let action = match step {
            Step::Receive { from } => {
                let source = devices[from].clone();
                receive(&mut devices[device], &source);
                continue;
            }
            Step::Set { field } => set(FIELDS[field], &number.to_string()),
            Step::Delete => Action::Delete,
            Step::Restore => Action::Restore,
        };
        let before = devices[device].iter().map(|(c, _)| c.id).collect();
        known.insert(id(number as u128), before);
        write(
            &mut devices[device],
            number as u128,
            millis,
            id(device as u128),
            action,
        );
    }
    (devices, known)
}

proptest! {
    #[test]
    fn order_and_repetition_do_not_matter((changes, delivery) in delivered_twice()) {
        let a: History = changes.into_iter().collect();
        let b: History = delivery.into_iter().collect();
        prop_assert_eq!(a.state(), b.state());
        prop_assert_eq!(a, b);
    }

    #[test]
    fn every_change_stays_available(changes in vec(any_change(), 0..25)) {
        let history: History = changes.iter().cloned().collect();
        for change in &changes {
            prop_assert!(history.iter().any(|(content, _)| *content == change.content));
        }
    }

    /// Gilt auch bei fehlenden Vorgängern, die hier fast immer vorkommen.
    #[test]
    fn newest_value_applies_and_only_a_restore_brings_back(changes in vec(any_change(), 0..25)) {
        let history: History = changes.iter().cloned().collect();
        for (object, state) in history.state() {
            let of_object = || changes.iter().map(|c| &c.content).filter(|c| c.object == object);
            let has = |action| of_object().any(|c| c.action == action);
            // Ohne Wiederherstellen kommt Gelöschtes nie zurück.
            if !has(Action::Restore) {
                prop_assert_eq!(state.is_deleted(), has(Action::Delete));
            }
            prop_assert!(!state.is_deleted() || has(Action::Delete));
            for change in of_object() {
                if let Action::Set { field, .. } = &change.action {
                    prop_assert!(state.fields[field].current >= change);
                }
            }
            let present: BTreeSet<Id> = of_object().map(|c| c.id).collect();
            let named: BTreeSet<Id> = of_object().flat_map(|c| c.seen.clone()).collect();
            prop_assert_eq!(state.missing, &named - &present);
        }
    }

    /// Die Liste der gleichzeitigen Änderungen enthält genau die, von denen
    /// kein späterer Schreiber desselben Feldes wusste. Gelöscht ist das
    /// Objekt genau dann, wenn eine Löschung keinem Wiederherstellen bekannt war.
    #[test]
    fn devices_agree_and_report_exactly_the_real_conflicts(steps in any_steps()) {
        let (devices, known) = simulate(steps);
        let mut merged = History::default();
        for device in &devices {
            receive(&mut merged, device);
        }
        for mut device in devices {
            let others = merged.clone();
            receive(&mut device, &others);
            prop_assert_eq!(&device, &merged);
        }

        let Some(state) = merged.object_state(CASE) else { return Ok(()); };
        prop_assert!(state.missing.is_empty());

        let with = |action| {
            let changes = merged.iter().map(|(content, _)| content);
            changes.filter(move |c| c.action == action).collect::<Vec<_>>()
        };
        let restores = with(Action::Restore);
        let newest_unknown = with(Action::Delete)
            .into_iter()
            .rfind(|deletion| !restores.iter().any(|r| known[&r.id].contains(&deletion.id)));
        prop_assert_eq!(state.deleted_by, newest_unknown);

        for (field, field_state) in &state.fields {
            let all: Vec<Id> = merged.field_changes(CASE, field).map(|c| c.id).collect();
            let unknown: Vec<Id> = all
                .iter()
                .copied()
                .filter(|a| !all.iter().any(|b| known[b].contains(a)))
                .collect();
            let mut reported = vec![field_state.current.id];
            reported.extend(field_state.concurrent.iter().map(|c| c.id));
            prop_assert_eq!(reported, unknown);
        }
    }
}
