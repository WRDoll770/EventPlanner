//! Durchsucht mit Stateright alle Abläufe mit drei Geräten.
//!
//! Das Modell führt unabhängig von `JoinRegistry` Buch, wen der lokale Admin
//! gerade zugelassen hat, und vergleicht. Alle Token bekommen absichtlich
//! dasselbe Geheimnis: Die Regeln müssen auch dann halten. Jedes Gerät darf
//! jedes je ausgestellte Token vorzeigen, also auch alte und fremde.

use ep_core::{Id, JoinRegistry, SessionToken};
use stateright::{Checker, Model, Property};

const DEVICES: [Id; 3] = [Id::from_u128(1), Id::from_u128(2), Id::from_u128(3)];

/// Begrenzt die Suche. Vier Annahmen reichen, damit alle drei Geräte
/// gleichzeitig verbunden sind und eines danach noch einmal beitritt.
const MAX_TOKENS: usize = 4;

struct JoinModel;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct State {
    registry: JoinRegistry,
    issued: Vec<SessionToken>,
    /// Je Gerät das Token aus der letzten Annahme, solange sie gilt.
    approved: [Option<SessionToken>; 3],
    /// Je Gerät, ob die letzte Annahme nur für diesen Ausfall war.
    is_once: [bool; 3],
    /// So viele Token gab es beim letzten „Alle rauswerfen“.
    issued_before_kick: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Action {
    Request(usize),
    Accept(usize),
    AcceptOnce(usize),
    Reject(usize),
    Block(usize),
    Unblock(usize),
    KickAll,
    ForgetOnce,
}

impl State {
    fn gets_data(&self, device: usize, token: &SessionToken) -> bool {
        self.registry.allows_data(DEVICES[device], token)
    }
}

impl Model for JoinModel {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        vec![State {
            registry: JoinRegistry::new(),
            issued: Vec::new(),
            approved: [None; 3],
            is_once: [false; 3],
            issued_before_kick: 0,
        }]
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        for device in 0..DEVICES.len() {
            actions.extend([
                Action::Request(device),
                Action::Reject(device),
                Action::Block(device),
                Action::Unblock(device),
            ]);
            if state.issued.len() < MAX_TOKENS {
                actions.extend([Action::Accept(device), Action::AcceptOnce(device)]);
            }
        }
        actions.extend([Action::KickAll, Action::ForgetOnce]);
    }

    fn next_state(&self, last: &State, action: Action) -> Option<State> {
        let mut state = last.clone();
        match action {
            Action::Request(device) => {
                state.registry.request(DEVICES[device]).ok()?;
            }
            Action::Accept(device) => {
                let token = state.registry.accept(DEVICES[device], 0).ok()?;
                state.issued.push(token);
                state.approved[device] = Some(token);
                state.is_once[device] = false;
            }
            Action::AcceptOnce(device) => {
                let token = state.registry.accept_once(DEVICES[device], 0).ok()?;
                state.issued.push(token);
                state.approved[device] = Some(token);
                state.is_once[device] = true;
            }
            Action::Reject(device) => {
                state.registry.reject(DEVICES[device]).ok()?;
                state.approved[device] = None;
            }
            Action::Block(device) => {
                state.registry.block(DEVICES[device]);
                state.approved[device] = None;
            }
            Action::Unblock(device) => {
                state.registry.unblock(DEVICES[device]).ok()?;
            }
            Action::KickAll => {
                state.registry.kick_all();
                state.approved = [None; 3];
                state.issued_before_kick = state.issued.len();
            }
            Action::ForgetOnce => {
                state.registry.forget_once();
                for (approved, is_once) in state.approved.iter_mut().zip(&mut state.is_once) {
                    if std::mem::take(is_once) {
                        *approved = None;
                    }
                }
            }
        }
        Some(state)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::always("Daten nur mit geltender Annahme", |_, state: &State| {
                (0..DEVICES.len()).all(|device| {
                    state.issued.iter().all(|token| {
                        state.gets_data(device, token) == (state.approved[device] == Some(*token))
                    })
                })
            }),
            Property::always(
                "Rauswerfen gilt für alle alten Token",
                |_, state: &State| {
                    state.issued[..state.issued_before_kick]
                        .iter()
                        .all(|token| {
                            (0..DEVICES.len()).all(|device| !state.gets_data(device, token))
                        })
                },
            ),
            // Gegenproben: Das Modell erreicht die spannenden Fälle wirklich.
            Property::sometimes("Alle drei verbunden", |_, state: &State| {
                state.approved.iter().all(Option::is_some)
            }),
            Property::sometimes("Nach dem Rauswerfen neu verbunden", |_, state: &State| {
                state.issued_before_kick == 3 && state.approved.iter().any(Option::is_some)
            }),
        ]
    }
}

#[test]
fn no_project_data_without_acceptance() {
    let checker = JoinModel.checker().spawn_bfs().join();
    assert!(checker.is_done());
    println!("{} verschiedene Zustände", checker.unique_state_count());
    checker.assert_properties();
}
