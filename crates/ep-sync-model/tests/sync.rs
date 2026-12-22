use std::collections::HashSet;

use ep_sync_model::*;
use stateright::{Checker, HasDiscoveries, Model};

fn model(devices: u8, changes_per_device: u8, variant: Variant, loss: Loss) -> SyncModel {
    SyncModel {
        devices,
        changes_per_device,
        variant,
        loss,
    }
}

/// Durchsucht alle Zustände. Schlägt fehl, wenn eine Regel verletzt ist oder
/// ein erwartetes Beispiel nicht vorkommt.
fn check_all_states(model: SyncModel, expected_states: usize) {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let checker = model.checker().threads(threads).spawn_bfs().join();
    assert!(checker.is_done(), "Die Suche ist nicht vollständig");
    checker.assert_properties();
    // Die Zahl steht in docs/ABGLEICH-MODELL.md. Ändert sie sich, hat sich das
    // Modell geändert und die Dokumentation muss mit.
    assert_eq!(checker.unique_state_count(), expected_states);
}

/// Ein Ablauf, der `property` verletzt. Nicht unbedingt der kürzeste.
fn counterexample(model: SyncModel, property: &'static str) -> Vec<Action> {
    model
        .checker()
        .finish_when(HasDiscoveries::AnyOf([property].into()))
        .spawn_bfs()
        .join()
        .assert_any_discovery(property)
        .into_actions()
}

/// Alle Zustände von Geräten und Servern, ohne Stateright gesucht.
fn reachable_without_messages(model: &SyncModel) -> HashSet<State> {
    let mut open = model.init_states();
    let mut seen: HashSet<State> = open.iter().copied().collect();
    let mut actions = Vec::new();
    while let Some(state) = open.pop() {
        model.actions(&state, &mut actions);
        for action in actions.drain(..) {
            if let Some(next) = model.next_state(&state, action)
                && seen.insert(next)
            {
                open.push(next);
            }
        }
    }
    seen.into_iter().map(State::without_messages).collect()
}

#[test]
fn three_devices_and_two_servers_lose_nothing() {
    check_all_states(
        model(3, 1, Variant::Planned, Loss::NeverDelivered),
        1_317_006,
    );
}

#[test]
fn one_device_with_two_changes_loses_nothing() {
    check_all_states(model(1, 2, Variant::Planned, Loss::NeverDelivered), 15_138);
}

#[test]
fn removing_lost_messages_loses_nothing() {
    check_all_states(model(1, 1, Variant::Planned, Loss::Removed), 3_202);
}

#[test]
fn both_kinds_of_loss_reach_the_same_devices_and_servers() {
    let never_delivered =
        reachable_without_messages(&model(2, 1, Variant::Planned, Loss::NeverDelivered));
    let removed = reachable_without_messages(&model(2, 1, Variant::Planned, Loss::Removed));
    assert!(never_delivered == removed);
}

fn replay(model: &SyncModel, actions: &[Action]) -> State {
    actions
        .iter()
        .fold(model.init_states()[0], |state, action| {
            model.step(&state, *action).expect("Schritt ist möglich")
        })
}

#[test]
fn deleting_after_temporary_confirmation_is_found() {
    let wrong = model(
        3,
        1,
        Variant::DeleteAfterTemporaryConfirmation,
        Loss::NeverDelivered,
    );
    let end = replay(&wrong, &counterexample(wrong.clone(), NEVER_LOST));
    assert!((0..3).any(|change| end.created.contains(change)
        && !end.outbox.contains(change)
        && !end.at_main.contains(change)));
}

#[test]
fn temporary_server_failing_after_its_confirmation_shows_the_difference() {
    let actions = [
        Action::Create(0),
        Action::SendToTemporary(0),
        Action::Deliver(Message::DeviceToTemporary, 0),
        Action::Deliver(Message::ProvisionalConfirmation, 0),
        Action::StopTemporary { data_lost: true },
    ];
    let end_with = |variant| replay(&model(3, 1, variant, Loss::NeverDelivered), &actions);

    let wrong = end_with(Variant::DeleteAfterTemporaryConfirmation);
    assert!(!wrong.outbox.contains(0));
    assert!(!wrong.at_temporary.contains(0));
    assert!(!wrong.at_main.contains(0));

    assert!(end_with(Variant::Planned).outbox.contains(0));
}

#[test]
fn storing_repeated_changes_is_found() {
    let wrong = model(3, 1, Variant::StoreRepeatedChanges, Loss::NeverDelivered);
    let actions = counterexample(wrong, NEVER_DUPLICATED);
    let arrivals = actions
        .iter()
        .filter(|action| {
            matches!(
                action,
                Action::Deliver(Message::DeviceToMain | Message::TemporaryToMain, _)
            )
        })
        .count();
    assert_eq!(arrivals, 2);
}
