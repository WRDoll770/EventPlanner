//! Modell des Abgleichs zwischen Geräten, temporärem Server und Hauptserver.
//!
//! Stateright durchsucht damit alle erreichbaren Zustände. Was das Ergebnis
//! aussagt und wo seine Grenzen liegen, steht in `docs/ABGLEICH-MODELL.md`.
//!
//! Dieses Paket ist kein Teil der App. Es beschreibt den Ablauf, an den sich
//! der echte Abgleich halten muss.

use stateright::{Model, Property};

pub mod two_main_servers;

/// Name der Eigenschaft: im Postausgang oder am Hauptserver.
pub const NEVER_LOST: &str = "Jede Änderung liegt im Postausgang oder am Hauptserver";
/// Name der Eigenschaft: keine doppelten Einträge am Hauptserver.
pub const NEVER_DUPLICATED: &str = "Der Hauptserver speichert jede Änderung höchstens einmal";
/// Name der Eigenschaft: Ohne weitere Störung geht es direkt zu Ende.
pub const CAN_FINISH_DIRECTLY: &str = "Der Abgleich kann direkt zu Ende gehen";
/// Name der Eigenschaft: Ohne weitere Störung geht es über den temporären Server zu Ende.
pub const CAN_FINISH_VIA_TEMPORARY: &str =
    "Der Abgleich kann über den temporären Server zu Ende gehen";
/// Name des Beispiels: Die Störung, um die es geht, kommt im Modell vor.
pub const TEMPORARY_LOSES_ONLY_SERVER_COPY: &str =
    "Der temporäre Server verliert eine vorläufig bestätigte Änderung";
/// Name des Beispiels: Alle Änderungen kommen an.
pub const EVERYTHING_SYNCED: &str = "Alles ist am Hauptserver und jeder Postausgang leer";

/// Der geplante Ablauf oder eine absichtlich falsche Variante.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Variant {
    /// Erst die Bestätigung des Hauptservers leert den Postausgang.
    Planned,
    /// Falsch: Schon die Bestätigung des temporären Servers leert den Postausgang.
    DeleteAfterTemporaryConfirmation,
    /// Falsch: Der Hauptserver erkennt schon gespeicherte Änderungen nicht wieder.
    StoreRepeatedChanges,
}

/// Wie das Modell verlorene Nachrichten darstellt.
///
/// Beides erreicht dieselben Zustände von Geräten und Servern. Ein Test prüft
/// das für zwei Geräte.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Loss {
    /// Eine verlorene Nachricht kommt nie an, bleibt aber im Zustand stehen.
    /// Das spart sehr viele Zustände.
    NeverDelivered,
    /// Zusätzlich verschwindet sie mit `Action::Lose` aus dem Zustand.
    Removed,
}

/// Größe und Variante des Modells.
#[derive(Clone, Debug)]
pub struct SyncModel {
    pub devices: u8,
    pub changes_per_device: u8,
    pub variant: Variant,
    pub loss: Loss,
}

/// Nummer einer Änderung. Sie gehört dem Gerät `change / changes_per_device`.
pub type Change = u8;

/// Menge von Änderungen, als Bits gespeichert, damit Zustände klein bleiben.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ChangeSet(u8);

impl ChangeSet {
    pub fn contains(self, change: Change) -> bool {
        self.0 & (1 << change) != 0
    }

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    fn insert(&mut self, change: Change) {
        self.0 |= 1 << change;
    }

    fn remove(&mut self, change: Change) {
        self.0 &= !(1 << change);
    }

    fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    fn without(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }
}

/// Art einer Nachricht. Jede Nachricht betrifft genau eine Änderung.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Message {
    DeviceToTemporary,
    DeviceToMain,
    TemporaryToMain,
    /// Der temporäre Server hat die Änderung, der Hauptserver vielleicht nicht.
    ProvisionalConfirmation,
    MainConfirmationToDevice,
    MainConfirmationToTemporary,
    /// Der temporäre Server reicht die Bestätigung des Hauptservers weiter.
    RelayedMainConfirmation,
}

impl Message {
    const ALL: [Self; 7] = [
        Self::DeviceToTemporary,
        Self::DeviceToMain,
        Self::TemporaryToMain,
        Self::ProvisionalConfirmation,
        Self::MainConfirmationToDevice,
        Self::MainConfirmationToTemporary,
        Self::RelayedMainConfirmation,
    ];

    fn is_for_temporary(self) -> bool {
        matches!(
            self,
            Self::DeviceToTemporary | Self::MainConfirmationToTemporary
        )
    }
}

/// Zustand aller Beteiligten und der Nachrichten im Netz.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct State {
    /// Vom Nutzer gemacht und auf dem Gerät gespeichert.
    pub created: ChangeSet,
    /// Postausgänge aller Geräte. Sie überstehen einen Neustart.
    pub outbox: ChangeSet,
    /// Vorläufig bestätigt. Das merkt sich ein Gerät nur bis zum Neustart.
    pub provisional: ChangeSet,
    pub temporary_running: bool,
    /// Am temporären Server gespeichert.
    pub at_temporary: ChangeSet,
    /// Der temporäre Server kennt die Bestätigung des Hauptservers.
    pub confirmed_at_temporary: ChangeSet,
    /// Am Hauptserver dauerhaft gespeichert.
    pub at_main: ChangeSet,
    /// Am Hauptserver mehr als einmal gespeichert. Das wäre ein Fehler.
    pub duplicated_at_main: ChangeSet,
    /// Nachrichten unterwegs, je Art eine Menge.
    network: [ChangeSet; Message::ALL.len()],
}

impl State {
    pub fn is_in_transit(&self, message: Message, change: Change) -> bool {
        self.network[message as usize].contains(change)
    }

    /// Nur Geräte und Server, ohne die Nachrichten unterwegs.
    pub fn without_messages(self) -> Self {
        Self {
            network: Default::default(),
            ..self
        }
    }

    fn send(&mut self, message: Message, change: Change) {
        self.network[message as usize].insert(change);
    }
}

/// Ein Schritt im Modell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Ein Nutzer ändert etwas. Das Gerät speichert es sofort im Postausgang.
    Create(Change),
    /// Senden, auch wiederholt.
    SendToTemporary(Change),
    SendToMain(Change),
    ForwardToMain(Change),
    /// Die Nachricht kommt an, bleibt aber im Netz. Sie kann also noch einmal
    /// ankommen, auch sehr viel später.
    Deliver(Message, Change),
    /// Die Nachricht verschwindet aus dem Netz.
    Lose(Message, Change),
    /// Das Gerät startet neu und behält nur, was dauerhaft gespeichert ist.
    RestartDevice(u8),
    /// Der temporäre Server fällt aus und behält seine Daten oder verliert alle.
    StopTemporary {
        data_lost: bool,
    },
    StartTemporary,
}

impl SyncModel {
    fn changes(&self) -> std::ops::Range<Change> {
        0..self.devices * self.changes_per_device
    }

    fn all_changes(&self) -> ChangeSet {
        let mut all = ChangeSet::default();
        self.changes().for_each(|change| all.insert(change));
        all
    }

    fn changes_of(&self, device: u8) -> std::ops::Range<Change> {
        device * self.changes_per_device..(device + 1) * self.changes_per_device
    }

    fn is_finished(&self, state: &State) -> bool {
        state.created == self.all_changes()
            && state.outbox.is_empty()
            && state.at_main == state.created
    }

    /// Reaktion des Empfängers auf eine Nachricht.
    fn receive(&self, state: &mut State, message: Message, change: Change) {
        match message {
            Message::DeviceToTemporary => {
                state.at_temporary.insert(change);
                let answer = if state.confirmed_at_temporary.contains(change) {
                    Message::RelayedMainConfirmation
                } else {
                    Message::ProvisionalConfirmation
                };
                state.send(answer, change);
            }
            Message::DeviceToMain => {
                self.store_at_main(state, change);
                state.send(Message::MainConfirmationToDevice, change);
            }
            Message::TemporaryToMain => {
                self.store_at_main(state, change);
                state.send(Message::MainConfirmationToTemporary, change);
            }
            Message::ProvisionalConfirmation => {
                if self.variant == Variant::DeleteAfterTemporaryConfirmation {
                    state.outbox.remove(change);
                } else if state.outbox.contains(change) {
                    state.provisional.insert(change);
                }
            }
            Message::MainConfirmationToDevice | Message::RelayedMainConfirmation => {
                state.outbox.remove(change);
                state.provisional.remove(change);
            }
            Message::MainConfirmationToTemporary => {
                state.confirmed_at_temporary.insert(change);
                state.send(Message::RelayedMainConfirmation, change);
            }
        }
    }

    fn store_at_main(&self, state: &mut State, change: Change) {
        if state.at_main.contains(change) && self.variant == Variant::StoreRepeatedChanges {
            state.duplicated_at_main.insert(change);
        }
        state.at_main.insert(change);
    }

    /// Führt einen Schritt aus oder liefert `None`, wenn er nicht möglich ist.
    pub fn step(&self, state: &State, action: Action) -> Option<State> {
        let possible = match action {
            Action::Create(change) => !state.created.contains(change),
            Action::SendToTemporary(change) => {
                state.outbox.contains(change) && !state.provisional.contains(change)
            }
            Action::SendToMain(change) => state.outbox.contains(change),
            Action::ForwardToMain(change) => {
                state.temporary_running
                    && state.at_temporary.contains(change)
                    && !state.confirmed_at_temporary.contains(change)
            }
            Action::Deliver(message, change) => {
                state.is_in_transit(message, change)
                    && (state.temporary_running || !message.is_for_temporary())
            }
            Action::Lose(message, change) => state.is_in_transit(message, change),
            Action::RestartDevice(_) => true,
            Action::StopTemporary { .. } => state.temporary_running,
            Action::StartTemporary => !state.temporary_running,
        };
        if !possible {
            return None;
        }

        let mut next = *state;
        match action {
            Action::Create(change) => {
                next.created.insert(change);
                next.outbox.insert(change);
            }
            Action::SendToTemporary(change) => next.send(Message::DeviceToTemporary, change),
            Action::SendToMain(change) => next.send(Message::DeviceToMain, change),
            Action::ForwardToMain(change) => next.send(Message::TemporaryToMain, change),
            Action::Deliver(message, change) => self.receive(&mut next, message, change),
            Action::Lose(message, change) => next.network[message as usize].remove(change),
            Action::RestartDevice(device) => self
                .changes_of(device)
                .for_each(|change| next.provisional.remove(change)),
            Action::StopTemporary { data_lost } => {
                next.temporary_running = false;
                if data_lost {
                    next.at_temporary = ChangeSet::default();
                    next.confirmed_at_temporary = ChangeSet::default();
                }
            }
            Action::StartTemporary => next.temporary_running = true,
        }
        Some(next)
    }

    /// Spielt von `state` aus einen Ablauf ohne weitere Störung durch und sagt,
    /// ob danach alles am Hauptserver liegt und die Postausgänge leer sind.
    ///
    /// Alte Nachrichten gehen dabei verloren, helfen also nicht mit. Alle
    /// Geräte verbinden sich neu und vergessen vorläufige Bestätigungen.
    fn can_finish(&self, state: &State, via_temporary: bool) -> bool {
        let mut state = state.without_messages();
        let mut run = |action| {
            if let Some(next) = self.step(&state, action) {
                state = next;
            }
        };
        run(Action::StartTemporary);
        (0..self.devices).for_each(|device| run(Action::RestartDevice(device)));
        for change in self.changes() {
            run(Action::Create(change));
            if via_temporary {
                run(Action::SendToTemporary(change));
                run(Action::Deliver(Message::DeviceToTemporary, change));
                run(Action::ForwardToMain(change));
                run(Action::Deliver(Message::TemporaryToMain, change));
                run(Action::Deliver(
                    Message::MainConfirmationToTemporary,
                    change,
                ));
                run(Action::Deliver(Message::RelayedMainConfirmation, change));
            } else {
                run(Action::SendToMain(change));
                run(Action::Deliver(Message::DeviceToMain, change));
                run(Action::Deliver(Message::MainConfirmationToDevice, change));
            }
        }
        self.is_finished(&state)
    }
}

impl Model for SyncModel {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        assert!(
            u32::from(self.devices) * u32::from(self.changes_per_device) <= u8::BITS,
            "ChangeSet fasst höchstens 8 Änderungen"
        );
        vec![State {
            created: ChangeSet::default(),
            outbox: ChangeSet::default(),
            provisional: ChangeSet::default(),
            temporary_running: true,
            at_temporary: ChangeSet::default(),
            confirmed_at_temporary: ChangeSet::default(),
            at_main: ChangeSet::default(),
            duplicated_at_main: ChangeSet::default(),
            network: Default::default(),
        }]
    }

    fn actions(&self, _state: &State, actions: &mut Vec<Action>) {
        // `step` weist unmögliche Schritte ab, darum reicht hier die volle Liste.
        for change in self.changes() {
            actions.extend([
                Action::Create(change),
                Action::SendToTemporary(change),
                Action::SendToMain(change),
                Action::ForwardToMain(change),
            ]);
            for message in Message::ALL {
                actions.push(Action::Deliver(message, change));
                if self.loss == Loss::Removed {
                    actions.push(Action::Lose(message, change));
                }
            }
        }
        actions.extend((0..self.devices).map(Action::RestartDevice));
        actions.extend([
            Action::StopTemporary { data_lost: false },
            Action::StopTemporary { data_lost: true },
            Action::StartTemporary,
        ]);
    }

    fn next_state(&self, state: &State, action: Action) -> Option<State> {
        self.step(state, action)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::always(NEVER_LOST, |_, state: &State| {
                state
                    .created
                    .without(state.outbox.union(state.at_main))
                    .is_empty()
            }),
            Property::always(NEVER_DUPLICATED, |_, state: &State| {
                state.duplicated_at_main.is_empty()
            }),
            Property::always(CAN_FINISH_DIRECTLY, |model: &Self, state: &State| {
                model.can_finish(state, false)
            }),
            Property::always(CAN_FINISH_VIA_TEMPORARY, |model: &Self, state: &State| {
                model.can_finish(state, true)
            }),
            Property::sometimes(TEMPORARY_LOSES_ONLY_SERVER_COPY, |_, state: &State| {
                !state
                    .provisional
                    .without(state.at_temporary.union(state.at_main))
                    .is_empty()
            }),
            Property::sometimes(EVERYTHING_SYNCED, |model: &Self, state: &State| {
                model.is_finished(state)
            }),
        ]
    }
}
