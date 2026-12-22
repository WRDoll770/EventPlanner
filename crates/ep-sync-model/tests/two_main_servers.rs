use ep_sync_model::two_main_servers::*;
use stateright::{Checker, HasDiscoveries, Model};

fn model(devices: u8, changes_per_device: u8, variant: Variant) -> TwoServerModel {
    TwoServerModel {
        devices,
        changes_per_device,
        variant,
    }
}

/// Durchsucht alle Zustände. Schlägt fehl, wenn eine Regel verletzt ist oder
/// ein erwartetes Beispiel nicht vorkommt.
fn check_all_states(model: TwoServerModel, expected_states: usize) {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let checker = model.checker().threads(threads).spawn_bfs().join();
    assert!(checker.is_done(), "Die Suche ist nicht vollständig");
    checker.assert_properties();
    // Die Zahl steht in docs/ABGLEICH-MODELL.md. Ändert sie sich, hat sich das
    // Modell geändert und die Dokumentation muss mit.
    assert_eq!(checker.unique_state_count(), expected_states);
}

fn replay(model: &TwoServerModel, actions: &[Action]) -> State {
    actions
        .iter()
        .fold(model.init_states()[0], |state, action| {
            model
                .step(&state, *action)
                .unwrap_or_else(|| panic!("{action:?} ist nicht möglich"))
        })
}

/// Sucht einen Ablauf, in dem die falsche Variante `property` verletzt.
fn assert_found(variant: Variant, property: &'static str) {
    model(1, 1, variant)
        .checker()
        .finish_when(HasDiscoveries::AnyOf([property].into()))
        .spawn_bfs()
        .join()
        .assert_any_discovery(property);
}

fn send(to: Server) -> [Action; 2] {
    [
        Action::Send { to, change: 0 },
        Action::Deliver(Message::FromDevice { to }, 0),
    ]
}

fn transfer(to: Server) -> [Action; 2] {
    [
        Action::Transfer { to, change: 0 },
        Action::Deliver(Message::FromOtherServer { to }, 0),
    ]
}

fn confirm_to_device(term: Term) -> Action {
    Action::Deliver(Message::ConfirmationToDevice(term), 0)
}

#[test]
fn two_devices_and_two_main_servers_lose_nothing() {
    check_all_states(model(2, 1, Variant::Planned), 647_148);
}

#[test]
fn one_device_with_two_changes_loses_nothing() {
    check_all_states(model(1, 2, Variant::Planned), 327_044);
}

#[test]
fn second_server_confirming_finally_is_found() {
    assert_found(Variant::SecondConfirmsFinally, ONE_CONFIRMS_PER_TERM);
}

#[test]
fn old_server_confirming_with_the_new_list_is_found() {
    assert_found(Variant::OldServerKeepsConfirming, ONE_CONFIRMS_PER_TERM);
}

#[test]
fn forgetting_before_the_transfer_is_found() {
    assert_found(Variant::ForgetBeforeTransfer, NEVER_LOST);
}

#[test]
fn not_offering_again_after_a_change_is_found() {
    assert_found(Variant::NoNewOfferAfterChange, CAN_FINISH_VIA_B);
}

#[test]
fn accepting_old_confirmations_is_found() {
    assert_found(Variant::AcceptOldConfirmations, CAN_FINISH_VIA_B);
}

#[test]
fn second_server_confirms_provisionally_while_the_first_is_away() {
    let model = model(1, 1, Variant::Planned);
    let actions = [&[Action::Create(0)][..], &send(Server::B)].concat();
    let state = replay(&model, &actions);

    assert_eq!(model.answer(&state, Server::B), Answer::Provisional);
    assert!(state.server(Server::B).stored.contains(0));
    assert!(state.outbox.contains(0));
    assert!(!state.is_in_transit(Message::ConfirmationToDevice(Term::First), 0));
}

#[test]
fn forwarded_change_is_confirmed_by_the_first_server() {
    let model = model(1, 1, Variant::Planned);
    let actions = [
        &[Action::Create(0)][..],
        &send(Server::B),
        &transfer(Server::A),
        &[
            Action::Deliver(
                Message::ConfirmationToServer {
                    to: Server::B,
                    term: Term::First,
                },
                0,
            ),
            confirm_to_device(Term::First),
        ],
    ]
    .concat();
    let state = replay(&model, &actions);

    assert!(state.outbox.is_empty());
    assert!(state.kept.contains(0));
    assert!(state.server(Server::A).stored.contains(0));
}

#[test]
fn change_survives_losing_the_first_server_right_after_its_confirmation() {
    let model = model(1, 1, Variant::Planned);
    let lost = [
        &[Action::Create(0)][..],
        &send(Server::A),
        &[confirm_to_device(Term::First), Action::LoseServerA],
    ]
    .concat();
    let state = replay(&model, &lost);
    assert!(state.kept.contains(0));
    assert!(!state.server(Server::B).stored.contains(0));
    assert_eq!(model.step(&state, Action::Forget(0)), None);

    let promoted = [
        &lost[..],
        &[Action::PromoteServerB, Action::TellDevice(0)],
        // Die alte Bestätigung kommt noch einmal an und darf nichts bewirken.
        &[confirm_to_device(Term::First)],
    ]
    .concat();
    assert!(replay(&model, &promoted).outbox.contains(0));

    let end = [
        &promoted[..],
        &send(Server::B),
        &[confirm_to_device(Term::Second)],
    ]
    .concat();
    let end = replay(&model, &end);
    assert!(end.outbox.is_empty());
    assert!(end.server(Server::B).stored.contains(0));
}

#[test]
fn returning_old_server_delivers_but_no_longer_confirms() {
    let model = model(1, 1, Variant::Planned);
    // Server A läuft noch, als Server B befördert wird, und bestätigt weiter.
    let actions = [
        &[Action::PromoteServerB, Action::Create(0)][..],
        &send(Server::A),
        &[
            confirm_to_device(Term::First),
            Action::TellServer(Server::A),
        ],
    ]
    .concat();
    let state = replay(&model, &actions);
    assert_eq!(model.answer(&state, Server::A), Answer::Provisional);
    assert_eq!(model.answer(&state, Server::B), Answer::Final(Term::Second));

    let end = replay(&model, &[&actions[..], &transfer(Server::B)].concat());
    assert!(end.server(Server::B).stored.contains(0));
}

#[test]
fn swap_waits_until_the_second_server_has_everything() {
    let model = model(1, 1, Variant::Planned);
    let actions = [&[Action::Create(0)][..], &send(Server::A)].concat();
    let state = replay(&model, &actions);
    assert_eq!(model.step(&state, Action::SwapServers), None);

    let swapped = [&actions[..], &transfer(Server::B), &[Action::SwapServers]].concat();
    let state = replay(&model, &swapped);
    // Bis Server B von der Liste erfährt, bestätigt niemand endgültig.
    assert_eq!(model.answer(&state, Server::A), Answer::Provisional);
    assert_eq!(model.answer(&state, Server::B), Answer::Provisional);

    let state = model
        .step(&state, Action::TellServer(Server::B))
        .expect("Server B erfährt von der Liste");
    assert_eq!(model.answer(&state, Server::B), Answer::Final(Term::Second));
}
