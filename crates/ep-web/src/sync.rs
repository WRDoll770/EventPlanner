//! Gleicht die Einträge dieses Browsers mit dem Hauptserver ab. Den Ablauf
//! beschreibt `docs/ABGLEICH.md`.

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    convert::Infallible,
    time::Duration,
};

use ep_core::{
    Change, ClockOffset, Connection as Role, Entry, HiddenBooking, Id, Permission, Refusal,
};
use ep_sync::{
    BadSignature, ClientMessage, DataState, Distrust, EntryDigest, Fault, Handshake, Hello,
    KnownServers, Proof, PublicKey, Receipt, RefusalReceipt, Retry, SUPPORTED_VERSIONS, SecretKey,
    ServerChoice, ServerMessage, SignedEntry, Standing, Withheld, limits,
};
use ep_web_store::{StoreError, SyncError, WebStore, local_time, random_bytes};
use futures_channel::mpsc::{UnboundedReceiver, UnboundedSender};
use futures_util::{
    FutureExt, StreamExt,
    future::{Either, select, select_all},
};
use leptos::{ev, prelude::*, task::spawn_local};

use crate::{
    api::{self, ApiError, People},
    browser::sleep,
    servers,
    session::{Connection, Session},
    socket::{Socket, SocketEvent},
    state::AppState,
};

/// So lange darf jeder Schritt beim Verbinden dauern.
const SETUP_TIMEOUT: Duration = Duration::from_secs(10);
/// So oft fragt die Seite, ob der Server noch da ist. Die Lebenszeichen auf der
/// Verbindung selbst zeigt der Browser ihr nicht.
const CHECK_EVERY: Duration = Duration::from_secs(30);
/// Beim Verbinden fragt der Server bei Keycloak nach, ob sich Rollen geändert haben.
/// Das Ergebnis holt die Seite kurz danach.
const FIRST_CHECK: Duration = Duration::from_secs(3);
/// Kommt so lange nichts Neues, ist das Nachholen fertig.
const QUIET: Duration = Duration::from_secs(1);
/// Nach so vielen Änderungen fragt die Seite höchstens in einer Nachricht.
const ASK_AT_ONCE: usize = 10_000;
/// So lange wartet die Seite mindestens zwischen zwei Versuchen.
const MIN_PAUSE: Duration = Duration::from_millis(500);

/// Stößt den laufenden Abgleich an.
#[derive(Clone, Debug)]
pub struct SyncHandle(UnboundedSender<Nudge>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Nudge {
    /// Es liegt Neues im Postausgang.
    Outbox,
    /// Das Netz oder die Anmeldung kann sich geändert haben.
    Network,
}

impl SyncHandle {
    /// Es liegt Neues im Postausgang.
    pub fn wake(&self) {
        let _ = self.0.unbounded_send(Nudge::Outbox);
    }
}

/// Beginnt den Abgleich. Er läuft, solange die Seite offen ist.
pub fn start(state: AppState, session: Session, store: WebStore) -> SyncHandle {
    let (sender, nudges) = futures_channel::mpsc::unbounded();
    let nudge = {
        let sender = sender.clone();
        move || {
            let _ = sender.unbounded_send(Nudge::Network);
        }
    };
    let _ = window_event_listener(ev::online, {
        let nudge = nudge.clone();
        move |_| nudge()
    });
    let _ = window_event_listener(ev::offline, {
        let nudge = nudge.clone();
        move |_| nudge()
    });
    let _ = window_event_listener(ev::focus, move |_| nudge());
    let runner = Runner {
        state,
        session,
        store,
        nudges,
        people: BTreeSet::new(),
    };
    spawn_local(runner.run());
    SyncHandle(sender)
}

/// Warum eine Verbindung nicht zustande kam oder endete.
#[derive(Debug)]
enum Problem {
    Unreachable,
    NotSignedIn,
    /// Unter der Adresse antwortet ein anderer Server als bisher.
    OtherServer,
    /// Der Server hat eine ältere Rolle als die, die dieser Browser kennt.
    OutdatedServer,
    /// Der Server hält sich nicht an das Protokoll.
    Protocol,
    BadSignature,
    Fault(Fault),
    Storage(StoreError),
}

impl From<StoreError> for Problem {
    fn from(error: StoreError) -> Self {
        Self::Storage(error)
    }
}

impl From<SyncError> for Problem {
    fn from(error: SyncError) -> Self {
        match error {
            SyncError::Store(error) => Self::Storage(error),
            // Beim nächsten Verbinden kommt das Fehlende.
            SyncError::Gap => Self::Unreachable,
        }
    }
}

impl From<BadSignature> for Problem {
    fn from(_: BadSignature) -> Self {
        Self::BadSignature
    }
}

impl From<Distrust> for Problem {
    fn from(distrust: Distrust) -> Self {
        match distrust {
            Distrust::OtherServer => Self::OtherServer,
            Distrust::Outdated => Self::OutdatedServer,
            Distrust::BadSignature => Self::BadSignature,
            Distrust::WrongRole => Self::Protocol,
        }
    }
}

impl From<ApiError> for Problem {
    fn from(error: ApiError) -> Self {
        match error {
            ApiError::NotSignedIn => Self::NotSignedIn,
            _ => Self::Unreachable,
        }
    }
}

impl Problem {
    fn connection(&self) -> Connection {
        match self {
            Self::Unreachable => Connection::Offline,
            Self::NotSignedIn | Self::Fault(Fault::NotSignedIn) => Connection::Expired,
            Self::OtherServer => Connection::OtherServer,
            _ => Connection::Failing,
        }
    }

    /// Was die Person wissen muss. Kein Netz zu haben, ist kein Fehler.
    fn text(&self) -> Option<String> {
        let reason = match self {
            Self::Unreachable
            | Self::NotSignedIn
            | Self::OtherServer
            | Self::Fault(Fault::NotSignedIn) => return None,
            Self::OutdatedServer => "Dieser Server ist nicht mehr der Hauptserver, oder er \
                                     hat ein altes Backup eingespielt. Bitte frag einen Admin."
                .to_owned(),
            Self::Protocol => "Der Server antwortet unerwartet.".to_owned(),
            Self::BadSignature => format!("{BadSignature}."),
            Self::Fault(fault) => format!("{fault}."),
            Self::Storage(error) => error.to_string(),
        };
        Some(reason)
    }
}

/// Warum eine Verbindung vorbei ist.
enum End {
    Problem(Problem),
    /// Die Seite nimmt ab jetzt den anderen Hauptserver.
    Switch,
}

struct Runner {
    state: AppState,
    session: Session,
    store: WebStore,
    nudges: UnboundedReceiver<Nudge>,
    /// Nach den Namen dieser Personen hat die Seite den Server schon gefragt.
    people: BTreeSet<Id>,
}

impl Runner {
    async fn run(mut self) {
        let mut retry = Retry::default();
        // Lässt sich der Speicher nicht lesen, zeigt das gleich der erste Versuch.
        let known = self.store.identity().await;
        let known = known.map(|identity| identity.known).unwrap_or_default();
        let mut choice = servers::choice(known.list());
        self.show_servers(&known);
        loop {
            let problem = match self.connect_and_sync(&mut choice, &mut retry).await {
                End::Problem(problem) => problem,
                End::Switch => {
                    self.disconnected(Connection::Connecting, None);
                    continue;
                }
            };
            let is_second = choice.current() == Role::Second;
            if is_second && matches!(problem, Problem::OtherServer) {
                // Mit Server 1 geht es weiter wie bisher.
                self.disconnected(Connection::Offline, None);
            } else {
                self.disconnected(problem.connection(), problem.text());
            }
            servers::ask_other(self.session, &mut choice, false).await;
            if choice.choose(servers::now()) {
                retry.reset();
                continue;
            }
            let random = random_bytes().map_or(0, u32::from_ne_bytes);
            let pause = retry.next_pause(random);
            // Nach der Wartezeit soll der Wechsel nicht noch auf die Pause warten.
            let until_switch = choice.until_switch(servers::now());
            let pause = sleep(until_switch.map_or(pause, |time| time.min(pause)));
            if let Either::Right((nudge, _)) = select(Box::pin(pause), self.nudges.next()).await {
                if nudge.is_none() {
                    return;
                }
                // Schnelles Tippen soll keine Flut von Versuchen auslösen.
                sleep(MIN_PAUSE).await;
            }
        }
    }

    fn disconnected(&self, connection: Connection, problem: Option<String>) {
        self.session.connection.set(connection);
        self.session.problem.set(problem);
        self.session.is_provisional.set(false);
        // Ein einspringender Server kann seine Daten verlieren. Nach dem nächsten
        // Verbinden sagt er neu, was er hat.
        self.session.on_second.set(BTreeSet::new());
    }

    fn show_servers(&self, known: &KnownServers) {
        let addresses = known.list().map(servers::addresses).unwrap_or_default();
        let is_pair = addresses.len() > 1;
        self.session
            .servers
            .set(if is_pair { addresses } else { Vec::new() });
    }

    /// Verbindet und gleicht ab. Kehrt erst zurück, wenn die Verbindung vorbei ist.
    async fn connect_and_sync(&mut self, choice: &mut ServerChoice, retry: &mut Retry) -> End {
        let address = choice.addresses().first().cloned();
        let address = address.unwrap_or_else(servers::own);
        servers::use_server(&address);
        self.session.server.set(address.clone());
        let tried = servers::now();
        let connection = match self.open().await {
            Ok(connection) => connection,
            Err(problem) => {
                // Weist Server 2 die Seite ab, kann Server 1 sie trotzdem kennen.
                let is_second = choice.current() == Role::Second;
                if is_second || matches!(problem, Problem::Unreachable) {
                    choice.observe(choice.current(), false, tried);
                }
                return End::Problem(problem);
            }
        };
        servers::connected(choice, connection.known_servers.list(), &address);
        self.show_servers(&connection.known_servers);
        let is_provisional = connection.standing == Standing::Provisional;
        self.session.is_provisional.set(is_provisional);
        self.session.connection.set(Connection::Online);
        self.session.problem.set(None);
        let session = self.session;
        let syncing = Box::pin(connection.run(self));
        let watching = Box::pin(servers::watch(session, choice));
        let Err(problem) = match select(syncing, watching).await {
            Either::Left((result, _)) => result,
            Either::Right(_) => return End::Switch,
        };
        // Lehnt der Server diesen Browser jedes Mal ab, werden die Pausen trotz
        // gelungener Verbindung länger.
        if matches!(problem, Problem::Unreachable) {
            retry.reset();
        }
        End::Problem(problem)
    }

    /// Fragt nach der Anmeldung. Beim WebSocket verrät der Browser nicht, warum
    /// der Server ablehnt. Dabei kommen auch Rechte und Namen auf den neuesten Stand.
    async fn check_session(&mut self) -> Result<(), Problem> {
        let info = api::session().await?;
        // Das eigene Passwort setzt die Person auf der Seite nach der Anmeldung.
        if info.needs_new_password || Some(info.account.id) != self.session.account_id() {
            // In einem anderen Tab hat sich jemand anderes angemeldet.
            return Err(Problem::NotSignedIn);
        }
        self.session.update(&info);
        let is_admin = info.is_admin;
        let may_resolve = is_admin || info.permissions.contains(Permission::ResolveConflicts);
        let resolves_in = info.projects.resolving(is_admin);
        let People { names, absent } = api::people().await?;
        self.people.extend(names.keys());
        let has_changed = self
            .store
            .save_people(may_resolve, &resolves_in, &names, &absent);
        if has_changed.await? {
            self.state.reload().await;
        }
        // Daran soll der Abgleich nicht scheitern. Dann bleibt der letzte Stand.
        if is_admin && let Ok(report) = api::backups::report().await {
            self.session.backups.set(Some(report));
        }
        Ok(())
    }

    async fn open(&mut self) -> Result<LiveConnection, Problem> {
        self.check_session().await?;
        let mut socket = Socket::open("api/sync").ok_or(Problem::Unreachable)?;
        let identity = self.store.identity().await?;
        let nonce = random_bytes()?;
        within(SETUP_TIMEOUT, async {
            match socket.next().await {
                SocketEvent::Open => Ok(()),
                _ => Err(Problem::Unreachable),
            }
        })
        .await?;
        socket.send(
            &ClientMessage::Hello(Hello {
                versions: SUPPORTED_VERSIONS.to_vec(),
                device: identity.key.public(),
                nonce,
            })
            .to_json(),
        );
        let ServerMessage::Welcome(welcome) = within(SETUP_TIMEOUT, receive(&mut socket)).await?
        else {
            return Err(Problem::Protocol);
        };
        let received_at = local_time();
        if !SUPPORTED_VERSIONS.contains(&welcome.version) {
            return Err(Problem::Fault(Fault::Version));
        }
        let handshake = Handshake {
            offered: SUPPORTED_VERSIONS.to_vec(),
            version: welcome.version,
            device: identity.key.public(),
            device_nonce: nonce,
            server: welcome.server,
            server_nonce: welcome.nonce,
            standing: welcome.standing,
            term: welcome.term,
            time: welcome.time,
            account: welcome.account,
        };
        handshake.verify_server(&welcome.signature)?;
        if Some(welcome.account) != self.session.account_id() {
            return Err(Problem::NotSignedIn);
        }
        identity.known.check(&welcome)?;

        socket.send(
            &ClientMessage::Proof(Proof {
                signature: handshake.sign_as_device(&identity.key),
                last: identity.last.clone(),
                data_state: identity.data_state,
                withheld: Some(identity.withheld.iter().copied().collect()),
                understands_lists: true,
                understands_hidden_bookings: true,
            })
            .to_json(),
        );
        let ServerMessage::Ready {
            resumed,
            data_state,
            lists,
            remembers_refusals,
        } = within(SETUP_TIMEOUT, receive(&mut socket)).await?
        else {
            return Err(Problem::Protocol);
        };
        let known_servers = identity.known.accept(&welcome, lists)?;
        if known_servers != identity.known {
            let store = &self.store;
            store
                .save_known_servers(&identity.known, &known_servers)
                .await?;
        }
        let id = data_state.map(|state| state.id);
        let mut known = identity.last.as_ref().map_or(0, |last| last.place.number);
        if !resumed {
            self.store.start_over(&identity, id).await?;
            known = 0;
        } else if let Some(id) = id
            && identity.data_state != Some(id)
        {
            self.store.follow_data_state(id).await?;
        }
        self.store
            .set_clock(ClockOffset::from_server_reply(welcome.time, received_at));
        Ok(LiveConnection {
            socket,
            key: identity.key,
            server: welcome.server,
            standing: welcome.standing,
            known_servers,
            known,
            to_return: data_state,
            may_ask: remembers_refusals,
            asked: HashSet::new(),
            in_flight: HashMap::new(),
            provisional: HashSet::new(),
            hidden_bookings: Vec::new(),
            has_news: !resumed,
            authors: BTreeSet::new(),
            catch_up: Some(CatchUp::default()),
        })
    }
}

/// Eine Verbindung, auf der sich beide Seiten ausgewiesen haben.
struct LiveConnection {
    socket: Socket,
    key: SecretKey,
    server: PublicKey,
    standing: Standing,
    known_servers: KnownServers,
    /// Nummer des letzten Platzes, den diese Verbindung kennt.
    known: u64,
    /// Steht da, bis der Server alles zurückhat, was er seit dem Einspielen eines
    /// Backups nicht mehr kennt. Fehlt bei älteren Servern.
    to_return: Option<DataState>,
    /// Beantwortet der Server Fragen nach fremden Änderungen, und steht die Frage
    /// noch aus?
    may_ask: bool,
    /// Fremde unbestätigte Änderungen, nach denen die Seite gefragt hat.
    asked: HashSet<EntryDigest>,
    /// Gesendet, aber noch ohne Antwort.
    in_flight: HashMap<EntryDigest, Entry>,
    /// Vorläufig bestätigt. Das gilt nur bis zum nächsten Verbinden, weil ein
    /// einspringender Server seine Daten verlieren kann.
    provisional: HashSet<EntryDigest>,
    /// Material in verborgenen Projekten, zu dem noch weitere Nachrichten folgen.
    hidden_bookings: Vec<HiddenBooking>,
    /// Gibt es Gespeichertes, das die Seite noch nicht zeigt?
    has_news: bool,
    /// Von diesen Personen kam etwas an, seit die Seite zuletzt neu gezeichnet hat.
    authors: BTreeSet<Id>,
    /// Fehlt, sobald nach dem Verbinden alles nachgeholt ist.
    catch_up: Option<CatchUp>,
}

#[derive(Clone, Copy, Debug, Default)]
struct CatchUp {
    has_moved: bool,
    has_refused: bool,
}

impl CatchUp {
    /// Hat der Abgleich nichts bewegt, braucht es auch keine Nachricht.
    fn text(self) -> Option<&'static str> {
        match self {
            Self {
                has_refused: true, ..
            } => Some("Abgleich fertig. Etwas wurde abgelehnt, der Grund steht oben."),
            Self {
                has_moved: true, ..
            } => Some("Abgleich fertig."),
            _ => None,
        }
    }
}

/// Worauf eine offene Verbindung wartet.
enum Next {
    Event(SocketEvent),
    Nudge(Option<Nudge>),
    Check,
    Quiet,
}

impl LiveConnection {
    async fn run(mut self, runner: &mut Runner) -> Result<Infallible, Problem> {
        let mut next_check = Box::pin(sleep(FIRST_CHECK));
        self.push(runner).await?;
        loop {
            if self.has_news && self.socket.is_idle() {
                self.has_news = false;
                runner.state.reload().await;
                self.ask_for_names(runner).await?;
            }
            let next = [
                self.socket.next().map(Next::Event).boxed_local(),
                runner.nudges.next().map(Next::Nudge).boxed_local(),
                (&mut next_check).map(|()| Next::Check).boxed_local(),
                quiet(self.catch_up.is_some())
                    .map(|()| Next::Quiet)
                    .boxed_local(),
            ];
            let (next, ..) = select_all(next).await;
            match next {
                Next::Event(event) => self.handle(event, runner).await?,
                Next::Nudge(Some(Nudge::Outbox)) => self.push(runner).await?,
                Next::Nudge(Some(Nudge::Network)) => runner.check_session().await?,
                Next::Nudge(None) => return Err(Problem::Unreachable),
                Next::Check => {
                    next_check = Box::pin(sleep(CHECK_EVERY));
                    runner.check_session().await?;
                }
                Next::Quiet => self.finish_catch_up(runner),
            }
        }
    }

    /// Holt die Namen gleich, wenn jemand mit einem neuen Konto etwas einträgt.
    ///
    /// Kennt auch der Server die Person nicht, fragt die Seite ihretwegen nicht
    /// noch einmal.
    async fn ask_for_names(&mut self, runner: &mut Runner) -> Result<(), Problem> {
        let authors = std::mem::take(&mut self.authors);
        if !authors.is_subset(&runner.people) {
            runner.check_session().await?;
            runner.people.extend(authors);
        }
        Ok(())
    }

    fn finish_catch_up(&mut self, runner: &Runner) {
        if !self.in_flight.is_empty() {
            return;
        }
        if let Some(text) = self.catch_up.take().and_then(CatchUp::text) {
            runner.state.notify_afterwards(text);
        }
    }

    /// Sendet die nächste Gruppe aus dem Postausgang, sobald auf die vorige alle
    /// Antworten da sind.
    async fn push(&mut self, runner: &Runner) -> Result<(), Problem> {
        if !self.in_flight.is_empty() {
            return Ok(());
        }
        // Neues kann auf dem aufbauen, was dem Server fehlt.
        if let Some(state) = self.to_return {
            if self.known < state.newest || self.return_former(runner).await? {
                return Ok(());
            }
            self.to_return = None;
        }
        let mut batch = Vec::new();
        let mut size = 0;
        let mut too_large = Vec::new();
        for entry in runner.store.outgoing(self.key.public().id()).await? {
            let digest = EntryDigest::of(&entry);
            if self.provisional.contains(&digest) {
                continue;
            }
            let signed = SignedEntry::new(entry, &self.key);
            let entry_size = signed.json_size();
            if entry_size > limits::ENTRY {
                // Der Server nähme die Nachricht nie an, und alles dahinter
                // bliebe für immer liegen.
                too_large.push((signed.entry, Refusal::TooLarge));
                continue;
            }
            size += entry_size;
            self.in_flight.insert(digest, signed.entry.clone());
            batch.push(signed);
            if size >= limits::BATCH {
                break;
            }
        }
        if !too_large.is_empty() {
            self.refuse(&too_large, runner).await?;
        }
        if !batch.is_empty() {
            self.socket.send(&ClientMessage::Push(batch).to_json());
        } else if self.may_ask {
            self.ask_refused(runner).await?;
        }
        Ok(())
    }

    /// Fragt einmal je Verbindung, welche fremden Änderungen Server 1 abgelehnt hat.
    ///
    /// Sie kamen von Server 2. Sonst erführe das nur ihr eigenes Gerät. Der Server
    /// antwortet auch später noch, sobald er entschieden hat.
    async fn ask_refused(&mut self, runner: &Runner) -> Result<(), Problem> {
        self.may_ask = false;
        let device = self.key.public().id();
        let mut entries = runner.store.foreign_unconfirmed(device).await?;
        // Nach dem Rest fragt die Seite beim nächsten Verbinden.
        entries.truncate(limits::ASKED);
        for entries in entries.chunks(ASK_AT_ONCE) {
            let question = ClientMessage::AskRefused(entries.to_vec());
            self.socket.send(&question.to_json());
        }
        self.asked = entries.into_iter().collect();
        Ok(())
    }

    /// Bringt dem Server die nächste Gruppe zurück, die ihm fehlt. Liefert, ob es
    /// noch eine gab.
    async fn return_former(&mut self, runner: &Runner) -> Result<bool, Problem> {
        let mut batch = Vec::new();
        let mut foreign = Vec::new();
        let mut size = 0;
        for confirmation in runner.store.former_confirmations().await? {
            let receipt = Receipt {
                standing: Standing::Final,
                confirmation,
            };
            let term = receipt.confirmation.place.term;
            let signer = self.known_servers.signer(term, self.server);
            if receipt.verify(signer).is_err() {
                // Die Person hat inzwischen einem anderen Server zugestimmt.
                foreign.push(receipt.confirmation);
                continue;
            }
            size += receipt.json_size();
            let original = receipt.confirmation.accepted.original();
            self.in_flight.insert(EntryDigest::of(&original), original);
            batch.push(receipt);
            if size >= limits::BATCH {
                break;
            }
        }
        if !foreign.is_empty() {
            runner.store.drop_former(&foreign).await?;
            self.has_news = true;
        }
        if batch.is_empty() {
            return Ok(false);
        }
        self.socket.send(&ClientMessage::Return(batch).to_json());
        Ok(true)
    }

    async fn handle(&mut self, event: SocketEvent, runner: &Runner) -> Result<(), Problem> {
        let was_waiting = !self.in_flight.is_empty();
        match read(event)? {
            ServerMessage::Confirmed(receipts) => self.confirmed(receipts, runner).await?,
            ServerMessage::Withheld(places) => self.withheld(places, runner).await?,
            ServerMessage::Refused(refusals) => self.refused(refusals, runner).await?,
            ServerMessage::HiddenBookings { bookings, has_more } => {
                self.hidden_bookings.extend(bookings);
                if !has_more {
                    let all = std::mem::take(&mut self.hidden_bookings);
                    self.has_news |= runner.store.save_hidden_bookings(&all).await?;
                }
            }
            ServerMessage::Welcome(_) | ServerMessage::Ready { .. } => {
                return Err(Problem::Protocol);
            }
            ServerMessage::Fault(fault) => return Err(Problem::Fault(fault)),
        }
        if was_waiting || self.to_return.is_some() {
            self.push(runner).await?;
        }
        Ok(())
    }

    async fn confirmed(&mut self, receipts: Vec<Receipt>, runner: &Runner) -> Result<(), Problem> {
        let own_device = self.key.public().id();
        let mut confirmations = Vec::with_capacity(receipts.len());
        let mut on_second = Vec::new();
        let mut foreign = Vec::new();
        for receipt in receipts {
            let term = receipt.confirmation.place.term;
            receipt.verify(match receipt.standing {
                // Springt Server 2 nur ein, gibt er weiter, was Server 1 früher
                // unterschrieben hat.
                Standing::Final => self.known_servers.signer(term, self.server),
                Standing::Provisional => self.server,
            })?;
            let original = receipt.confirmation.accepted.original();
            self.authors.insert(original.author());
            let digest = EntryDigest::of(&original);
            self.in_flight.remove(&digest);
            match receipt.standing {
                Standing::Final => {
                    let number = receipt.confirmation.place.number;
                    if number > self.known + 1 {
                        return Err(Problem::Protocol);
                    }
                    self.known = self.known.max(number);
                    confirmations.push(receipt.confirmation);
                }
                // Eigenes bleibt im Postausgang, bis Hauptserver 1 zustimmt.
                Standing::Provisional => {
                    self.provisional.insert(digest);
                    on_second.push(original.key());
                    // Welche Entscheidung die erste war, weiß nur Server 1.
                    if original.timestamp().device() != own_device
                        && let Entry::Change(content) = original
                    {
                        let signature = Some(receipt.confirmation.device_signature);
                        foreign.push(Change { content, signature });
                    }
                }
            }
        }
        if !confirmations.is_empty() {
            runner.store.confirm(&confirmations).await?;
        }
        if !foreign.is_empty() {
            runner.store.save_provisional(foreign).await?;
        }
        if !on_second.is_empty() {
            let known = runner.session.on_second;
            known.update(|known| known.extend(on_second));
        }
        self.has_news = true;
        if let Some(catch_up) = &mut self.catch_up {
            catch_up.has_moved = true;
        }
        Ok(())
    }

    /// Löscht, was die Person nicht mehr sehen darf, und merkt sich die Plätze.
    async fn withheld(&mut self, places: Vec<Withheld>, runner: &Runner) -> Result<(), Problem> {
        let mut was_in_flight = false;
        for withheld in &places {
            withheld.verify(self.server)?;
            let number = withheld.place.number;
            if number > self.known + 1 {
                return Err(Problem::Protocol);
            }
            self.known = self.known.max(number);
            was_in_flight |= self.in_flight.remove(&withheld.entry).is_some();
        }
        runner.store.withhold(&places, was_in_flight).await?;
        self.has_news = true;
        Ok(())
    }

    async fn refused(
        &mut self,
        refusals: Vec<RefusalReceipt>,
        runner: &Runner,
    ) -> Result<(), Problem> {
        let mut refused = Vec::new();
        let mut foreign = HashSet::new();
        for refusal in refusals {
            refusal.verify(self.server)?;
            // Nur was wirklich unterwegs ist, darf den Postausgang verlassen.
            let Some(entry) = self.in_flight.remove(&refusal.entry) else {
                if refusal.standing == Standing::Final && self.asked.remove(&refusal.entry) {
                    foreign.insert(refusal.entry);
                    continue;
                }
                return Err(Problem::Protocol);
            };
            match refusal.standing {
                Standing::Final => refused.push((entry, refusal.refusal)),
                Standing::Provisional => {
                    self.provisional.insert(refusal.entry);
                }
            }
        }
        if !foreign.is_empty() {
            let device = self.key.public().id();
            runner
                .store
                .remove_refused_foreign(device, &foreign)
                .await?;
            self.has_news = true;
        }
        if refused.is_empty() {
            return Ok(());
        }
        self.refuse(&refused, runner).await
    }

    async fn refuse(
        &mut self,
        refused: &[(Entry, Refusal)],
        runner: &Runner,
    ) -> Result<(), Problem> {
        runner.store.refuse(refused).await?;
        self.has_news = true;
        if let Some(catch_up) = &mut self.catch_up {
            catch_up.has_refused = true;
        }
        Ok(())
    }
}

/// Meldet sich nach einer ruhigen Sekunde, sofern jemand darauf wartet.
async fn quiet(is_wanted: bool) {
    if is_wanted {
        sleep(QUIET).await;
    } else {
        std::future::pending().await
    }
}

async fn receive(socket: &mut Socket) -> Result<ServerMessage, Problem> {
    match read(socket.next().await)? {
        ServerMessage::Fault(fault) => Err(Problem::Fault(fault)),
        message => Ok(message),
    }
}

fn read(event: SocketEvent) -> Result<ServerMessage, Problem> {
    match event {
        SocketEvent::Text(text) => ServerMessage::from_json(&text).map_err(|_| Problem::Protocol),
        SocketEvent::Open | SocketEvent::Unexpected => Err(Problem::Protocol),
        SocketEvent::Closed => Err(Problem::Unreachable),
    }
}

async fn within<T>(
    limit: Duration,
    work: impl Future<Output = Result<T, Problem>>,
) -> Result<T, Problem> {
    match select(Box::pin(work), Box::pin(sleep(limit))).await {
        Either::Left((result, _)) => result,
        Either::Right(_) => Err(Problem::Unreachable),
    }
}
