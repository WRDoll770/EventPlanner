//! Modell für zwei Hauptserver: weiterleiten, einspringen, befördern, zurückkehren.
//!
//! Der temporäre Server und wiederholtes Speichern stehen im Modell eine Ebene
//! höher. Hier geht es nur darum, was der zweite Hauptserver dazu bringt.
//!
//! Server A ist zuerst Server 1. Mit der zweiten Serverliste wird es Server B.
//! Gestörte Leitungen brauchen keinen eigenen Zustand: Jede Nachricht kann
//! beliebig lange ausbleiben. Damit ist jede Trennung zwischen zwei Beteiligten
//! enthalten, auch wenn nur einer von beiden die Störung bemerkt.

use stateright::{Model, Property};

use crate::{Change, ChangeSet};

/// Name der Eigenschaft: auf einem Gerät oder am gültigen Server 1.
///
/// Ist Server 1 für immer verloren und noch niemand befördert, zählt Server 2.
/// Nur er kann dann Server 1 werden.
pub const NEVER_LOST: &str = "Jede Änderung liegt auf ihrem Gerät oder am gültigen Server 1";
/// Name der Eigenschaft: keine zwei Wahrheiten.
pub const ONE_CONFIRMS_PER_TERM: &str = "Je Serverliste bestätigt nur ein Server endgültig";
/// Name der Eigenschaft: Alles kommt an, auch wenn Geräte nur Server A erreichen.
pub const CAN_FINISH_VIA_A: &str = "Der Abgleich kann über Server A zu Ende gehen";
/// Name der Eigenschaft: Alles kommt an, auch wenn Geräte nur Server B erreichen.
pub const CAN_FINISH_VIA_B: &str = "Der Abgleich kann über Server B zu Ende gehen";
/// Name des Beispiels: Server 1 geht direkt nach einer Bestätigung verloren.
pub const LOST_AFTER_CONFIRMATION: &str =
    "Server 1 geht mit einer bestätigten Änderung verloren, die Server 2 fehlt";
/// Name des Beispiels: Der alte Server 1 hat noch etwas, das dem neuen fehlt.
pub const OLD_SERVER_HAS_MORE: &str =
    "Der alte Server 1 hat eine bestätigte Änderung, die dem neuen fehlt";
/// Name des Beispiels: Kein Gerät hat die Änderungen noch.
pub const ONLY_ON_SERVERS: &str = "Alle Änderungen liegen nur noch auf den Servern";
/// Name des Beispiels: Nach dem Wechsel stimmen beide Server überein.
pub const SYNCED_AFTER_CHANGE: &str = "Nach dem Wechsel ist alles auf beiden Servern";

pub const MAX_DEVICES: usize = 3;

/// Der geplante Ablauf oder eine absichtlich falsche Variante.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Variant {
    Planned,
    /// Falsch: Server 2 bestätigt endgültig, wenn er einspringt.
    SecondConfirmsFinally,
    /// Falsch: Der alte Server 1 bestätigt weiter, obwohl er die neue Liste kennt.
    OldServerKeepsConfirming,
    /// Falsch: Geräte vergessen Bestätigtes, das erst auf einem Server liegt.
    ForgetBeforeTransfer,
    /// Falsch: Geräte bieten Bestätigtes nach einem Wechsel nicht erneut an.
    NoNewOfferAfterChange,
    /// Falsch: Geräte nehmen Bestätigungen aus einer älteren Serverliste an.
    AcceptOldConfirmations,
}

/// Größe und Variante des Modells.
#[derive(Clone, Debug)]
pub struct TwoServerModel {
    pub devices: u8,
    pub changes_per_device: u8,
    pub variant: Variant,
}

/// Nummer der Serverliste. Das Modell kennt einen einzigen Wechsel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Term {
    /// Server A ist Server 1.
    First,
    /// Server B ist Server 1.
    Second,
}

impl Term {
    pub fn main_server(self) -> Server {
        match self {
            Self::First => Server::A,
            Self::Second => Server::B,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Server {
    A,
    B,
}

impl Server {
    pub fn other(self) -> Self {
        match self {
            Self::A => Self::B,
            Self::B => Self::A,
        }
    }
}

/// Antwort eines Servers auf eine Änderung.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Final(Term),
    /// Ändert am Gerät nichts und ist darum keine eigene Nachricht.
    Provisional,
}

/// Art einer Nachricht. Jede Nachricht betrifft genau eine Änderung.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Message {
    FromDevice {
        to: Server,
    },
    /// Weiterleiten, laufend kopieren und Fehlendes nachliefern.
    FromOtherServer {
        to: Server,
    },
    /// Endgültige Bestätigung an das Gerät, direkt oder weitergereicht.
    ConfirmationToDevice(Term),
    /// Endgültige Bestätigung an den Server, der weitergeleitet hat.
    ConfirmationToServer {
        to: Server,
        term: Term,
    },
}

impl Message {
    const ALL: [Self; 10] = [
        Self::FromDevice { to: Server::A },
        Self::FromDevice { to: Server::B },
        Self::FromOtherServer { to: Server::A },
        Self::FromOtherServer { to: Server::B },
        Self::ConfirmationToDevice(Term::First),
        Self::ConfirmationToDevice(Term::Second),
        Self::ConfirmationToServer {
            to: Server::A,
            term: Term::First,
        },
        Self::ConfirmationToServer {
            to: Server::A,
            term: Term::Second,
        },
        Self::ConfirmationToServer {
            to: Server::B,
            term: Term::First,
        },
        Self::ConfirmationToServer {
            to: Server::B,
            term: Term::Second,
        },
    ];

    /// Stelle in `ALL`.
    fn index(self) -> usize {
        match self {
            Self::FromDevice { to } => to as usize,
            Self::FromOtherServer { to } => 2 + to as usize,
            Self::ConfirmationToDevice(term) => 4 + term as usize,
            Self::ConfirmationToServer { to, term } => 6 + 2 * to as usize + term as usize,
        }
    }

    fn receiving_server(self) -> Option<Server> {
        match self {
            Self::FromDevice { to }
            | Self::FromOtherServer { to }
            | Self::ConfirmationToServer { to, .. } => Some(to),
            Self::ConfirmationToDevice(_) => None,
        }
    }
}

/// Was ein Server dauerhaft gespeichert hat.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ServerState {
    /// Neueste Serverliste, die er kennt.
    pub term: Term,
    pub stored: ChangeSet,
}

/// Zustand aller Beteiligten und der Nachrichten im Netz.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct State {
    /// Vom Nutzer gemacht und auf dem Gerät gespeichert.
    pub created: ChangeSet,
    /// Postausgänge aller Geräte.
    pub outbox: ChangeSet,
    /// Endgültig bestätigt und zur Sicherheit noch auf dem Gerät.
    pub kept: ChangeSet,
    /// Neueste Serverliste, die jedes Gerät kennt.
    pub device_terms: [Term; MAX_DEVICES],
    servers: [ServerState; 2],
    /// Server A ist samt Daten und Schlüssel verloren.
    pub a_lost: bool,
    /// Wer mit welcher Liste je endgültig bestätigt hat, nur für die Prüfung.
    confirmed_by: [[bool; 2]; 2],
    /// Nachrichten unterwegs, je Art eine Menge.
    network: [ChangeSet; Message::ALL.len()],
}

impl State {
    pub fn server(&self, server: Server) -> &ServerState {
        &self.servers[server as usize]
    }

    pub fn is_in_transit(&self, message: Message, change: Change) -> bool {
        self.network[message.index()].contains(change)
    }

    /// Der gültige Server 1. Ist er verloren, der einzige mögliche Nachfolger.
    pub fn valid_main_server(&self) -> Server {
        if self.a_lost {
            Server::B
        } else {
            self.newest_term().main_server()
        }
    }

    fn newest_term(&self) -> Term {
        self.servers[0].term.max(self.servers[1].term)
    }

    fn is_available(&self, server: Server) -> bool {
        server == Server::B || !self.a_lost
    }

    fn send(&mut self, message: Message, change: Change) {
        self.network[message.index()].insert(change);
    }
}

/// Ein Schritt im Modell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Ein Nutzer ändert etwas. Das Gerät speichert es sofort im Postausgang.
    Create(Change),
    /// Ein Gerät sendet, auch wiederholt.
    Send { to: Server, change: Change },
    /// Ein Server sendet dem anderen, was er hat, auch wiederholt.
    Transfer { to: Server, change: Change },
    /// Die Nachricht kommt an, bleibt aber im Netz. Sie kann also noch einmal
    /// ankommen, auch sehr viel später.
    Deliver(Message, Change),
    /// Ein Gerät löscht seine Kopie einer endgültig bestätigten Änderung.
    Forget(Change),
    /// Server A ist mit allen Daten für immer verloren.
    LoseServerA,
    /// Ein Admin macht Server B zu Server 1. Das Modell erlaubt das jederzeit,
    /// also auch, wenn Server A nur nicht erreichbar ist.
    PromoteServerB,
    /// Geplanter Tausch: Server A gibt ab, nachdem Server B alles hat.
    SwapServers,
    /// Statt des verlorenen Servers A kommt ein leerer als Server 2 dazu.
    ReplaceServerA,
    /// Ein Server erfährt von der neuen Serverliste, egal von wem.
    TellServer(Server),
    /// Ein Gerät erfährt von der neuen Serverliste.
    TellDevice(u8),
}

impl TwoServerModel {
    fn changes(&self) -> std::ops::Range<Change> {
        0..self.devices * self.changes_per_device
    }

    fn all_changes(&self) -> ChangeSet {
        let mut all = ChangeSet::default();
        self.changes().for_each(|change| all.insert(change));
        all
    }

    fn is_finished(&self, state: &State) -> bool {
        state.created == self.all_changes()
            && state.outbox.is_empty()
            && !state.a_lost
            && state
                .servers
                .iter()
                .all(|server| server.stored == state.created)
    }

    /// Wie ein Server eine gespeicherte Änderung beantwortet.
    pub fn answer(&self, state: &State, server: Server) -> Answer {
        let term = state.server(server).term;
        let is_main = term.main_server() == server;
        let wrongly_final = match self.variant {
            Variant::SecondConfirmsFinally => server == Server::B,
            Variant::OldServerKeepsConfirming => server == Server::A,
            _ => false,
        };
        if is_main || wrongly_final {
            Answer::Final(term)
        } else {
            Answer::Provisional
        }
    }

    /// Der Server speichert die Änderung und bestätigt sie, wenn er das darf.
    fn store(
        &self,
        state: &mut State,
        server: Server,
        change: Change,
        confirmation: impl Fn(Term) -> Message,
    ) {
        state.servers[server as usize].stored.insert(change);
        if let Answer::Final(term) = self.answer(state, server) {
            state.confirmed_by[term as usize][server as usize] = true;
            state.send(confirmation(term), change);
        }
    }

    /// Das Gerät übernimmt die neue Serverliste. Der neue Server 1 hat
    /// vielleicht nicht alles, darum bietet es Bestätigtes erneut an.
    fn tell_device(&self, state: &mut State, device: u8) {
        state.device_terms[usize::from(device)] = Term::Second;
        if self.variant == Variant::NoNewOfferAfterChange {
            return;
        }
        for change in device * self.changes_per_device..(device + 1) * self.changes_per_device {
            if state.kept.contains(change) {
                state.kept.remove(change);
                state.outbox.insert(change);
            }
        }
    }

    /// Reaktion des Empfängers auf eine Nachricht.
    fn receive(&self, state: &mut State, message: Message, change: Change) {
        match message {
            Message::FromDevice { to } => {
                self.store(state, to, change, Message::ConfirmationToDevice);
            }
            Message::FromOtherServer { to } => {
                self.store(state, to, change, |term| Message::ConfirmationToServer {
                    to: to.other(),
                    term,
                });
            }
            Message::ConfirmationToServer { term, .. } => {
                state.send(Message::ConfirmationToDevice(term), change);
            }
            Message::ConfirmationToDevice(term) => {
                let device = change / self.changes_per_device;
                let known = state.device_terms[usize::from(device)];
                if term < known && self.variant != Variant::AcceptOldConfirmations {
                    return;
                }
                if term > known {
                    self.tell_device(state, device);
                }
                if state.outbox.contains(change) {
                    state.outbox.remove(change);
                    state.kept.insert(change);
                }
            }
        }
    }

    /// Führt einen Schritt aus oder liefert `None`, wenn er nicht möglich ist.
    pub fn step(&self, state: &State, action: Action) -> Option<State> {
        let [a, b] = state.servers;
        let possible = match action {
            Action::Create(change) => !state.created.contains(change),
            Action::Send { change, .. } => state.outbox.contains(change),
            Action::Transfer { to, change } => state.server(to.other()).stored.contains(change),
            Action::Deliver(message, change) => {
                state.is_in_transit(message, change)
                    && message
                        .receiving_server()
                        .is_none_or(|server| state.is_available(server))
            }
            Action::Forget(change) => {
                state.kept.contains(change)
                    && (self.variant == Variant::ForgetBeforeTransfer
                        || (a.stored.contains(change) && b.stored.contains(change)))
            }
            Action::LoseServerA => !state.a_lost,
            Action::PromoteServerB => b.term == Term::First,
            Action::SwapServers => {
                !state.a_lost && a.term == Term::First && a.stored.without(b.stored).is_empty()
            }
            Action::ReplaceServerA => state.a_lost && b.term == Term::Second,
            Action::TellServer(server) => {
                state.is_available(server)
                    && state.server(server).term == Term::First
                    && state.newest_term() == Term::Second
            }
            Action::TellDevice(device) => {
                state.device_terms[usize::from(device)] == Term::First
                    && state.newest_term() == Term::Second
            }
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
            Action::Send { to, change } => next.send(Message::FromDevice { to }, change),
            Action::Transfer { to, change } => next.send(Message::FromOtherServer { to }, change),
            Action::Deliver(message, change) => self.receive(&mut next, message, change),
            Action::Forget(change) => next.kept.remove(change),
            Action::LoseServerA => {
                next.a_lost = true;
                next.servers[Server::A as usize].stored = ChangeSet::default();
            }
            Action::PromoteServerB => next.servers[Server::B as usize].term = Term::Second,
            Action::SwapServers => next.servers[Server::A as usize].term = Term::Second,
            Action::ReplaceServerA => {
                next.a_lost = false;
                next.servers[Server::A as usize].term = Term::Second;
            }
            Action::TellServer(server) => next.servers[server as usize].term = Term::Second,
            Action::TellDevice(device) => self.tell_device(&mut next, device),
        }
        Some(next)
    }

    /// Spielt von `state` aus einen Ablauf ohne weitere Störung durch, in dem
    /// Geräte nur `server` erreichen. Sagt, ob danach alles auf beiden Servern
    /// liegt und die Postausgänge leer sind.
    ///
    /// Alte Nachrichten gehen dabei verloren, helfen also nicht mit.
    fn can_finish(&self, state: &State, server: Server) -> bool {
        let mut state = State {
            network: Default::default(),
            ..*state
        };
        // Befördert wird hier nur, wenn Server 1 wirklich verloren ist.
        let must_promote = state.a_lost;
        let mut run = |action| {
            if let Some(next) = self.step(&state, action) {
                state = next;
            }
        };
        let other = server.other();
        if must_promote {
            run(Action::PromoteServerB);
        }
        run(Action::ReplaceServerA);
        run(Action::TellServer(Server::A));
        run(Action::TellServer(Server::B));
        (0..self.devices).for_each(|device| run(Action::TellDevice(device)));
        for change in self.changes() {
            run(Action::Create(change));
            run(Action::Send { to: server, change });
            run(Action::Deliver(Message::FromDevice { to: server }, change));
            for to in [other, server] {
                run(Action::Transfer { to, change });
                run(Action::Deliver(Message::FromOtherServer { to }, change));
            }
            for term in [Term::First, Term::Second] {
                let relayed = Message::ConfirmationToServer { to: server, term };
                run(Action::Deliver(relayed, change));
                run(Action::Deliver(Message::ConfirmationToDevice(term), change));
            }
        }
        self.is_finished(&state)
    }
}

impl Model for TwoServerModel {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        assert!(
            usize::from(self.devices) <= MAX_DEVICES,
            "Höchstens {MAX_DEVICES} Geräte"
        );
        assert!(
            u32::from(self.devices) * u32::from(self.changes_per_device) <= u8::BITS,
            "ChangeSet fasst höchstens 8 Änderungen"
        );
        let server = ServerState {
            term: Term::First,
            stored: ChangeSet::default(),
        };
        vec![State {
            created: ChangeSet::default(),
            outbox: ChangeSet::default(),
            kept: ChangeSet::default(),
            device_terms: [Term::First; MAX_DEVICES],
            servers: [server; 2],
            a_lost: false,
            confirmed_by: Default::default(),
            network: Default::default(),
        }]
    }

    fn actions(&self, _state: &State, actions: &mut Vec<Action>) {
        // `step` weist unmögliche Schritte ab, darum reicht hier die volle Liste.
        for change in self.changes() {
            actions.extend([Action::Create(change), Action::Forget(change)]);
            for to in [Server::A, Server::B] {
                actions.extend([Action::Send { to, change }, Action::Transfer { to, change }]);
            }
            actions.extend(Message::ALL.map(|message| Action::Deliver(message, change)));
        }
        actions.extend((0..self.devices).map(Action::TellDevice));
        actions.extend([
            Action::LoseServerA,
            Action::PromoteServerB,
            Action::SwapServers,
            Action::ReplaceServerA,
            Action::TellServer(Server::A),
            Action::TellServer(Server::B),
        ]);
    }

    fn next_state(&self, state: &State, action: Action) -> Option<State> {
        self.step(state, action)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::always(NEVER_LOST, |_, state: &State| {
                let safe = state
                    .outbox
                    .union(state.kept)
                    .union(state.server(state.valid_main_server()).stored);
                state.created.without(safe).is_empty()
            }),
            Property::always(ONE_CONFIRMS_PER_TERM, |_, state: &State| {
                state.confirmed_by.iter().all(|by| *by != [true, true])
            }),
            Property::always(CAN_FINISH_VIA_A, |model: &Self, state: &State| {
                model.can_finish(state, Server::A)
            }),
            Property::always(CAN_FINISH_VIA_B, |model: &Self, state: &State| {
                model.can_finish(state, Server::B)
            }),
            Property::sometimes(LOST_AFTER_CONFIRMATION, |_, state: &State| {
                state.a_lost
                    && !state
                        .kept
                        .without(state.server(Server::B).stored)
                        .is_empty()
            }),
            Property::sometimes(OLD_SERVER_HAS_MORE, |model: &Self, state: &State| {
                let [a, b] = state.servers;
                let missing = state.kept.without(b.stored);
                b.term == Term::Second
                    && model
                        .changes()
                        .any(|change| missing.contains(change) && a.stored.contains(change))
            }),
            Property::sometimes(ONLY_ON_SERVERS, |model: &Self, state: &State| {
                model.is_finished(state) && state.kept.is_empty()
            }),
            Property::sometimes(SYNCED_AFTER_CHANGE, |model: &Self, state: &State| {
                model.is_finished(state)
                    && state
                        .servers
                        .iter()
                        .all(|server| server.term == Term::Second)
            }),
        ]
    }
}
