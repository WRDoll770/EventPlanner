//! Entscheidet, was dieser Server gerade mit Anfragen macht: selbst antworten, an
//! Server 1 weiterleiten oder für ihn einspringen.
//!
//! Alles, was die Rolle ändert, läuft hier nacheinander in einer einzigen Aufgabe.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use axum::{
    Router,
    extract::{Request, State},
    middleware::Next,
    response::{IntoResponse, Response},
};
use ep_core::{Person, Role, RoleChangeError, ServerList, SignedServerList, SwitchTimes, Term};
use ep_store::{Store, StoreError};
use ep_sync::peer;
use hyper::upgrade::OnUpgrade;
use tokio::{
    sync::{mpsc, oneshot, watch},
    time::{MissedTickBehavior, interval, sleep, timeout},
};
use tower::ServiceExt;
use tracing::{error, info, warn};

use super::{
    PROMOTE, SWAP,
    forward::{FORWARDED_HOST, Forwarder},
    gate::Gate,
    interim::{Interim, TakeError, take_back},
};
use crate::{
    auth::{Auth, SetupCode},
    caldav,
    error::ApiError,
    server::{AppState, router_while_standing_in},
    sync::{SyncState, server_key},
    temp_share,
};

/// So oft fragt Server 2, ob Server 1 noch da ist.
const PROBE_EVERY: Duration = Duration::from_secs(1);
/// So lange wartet eine Anfrage höchstens, bis feststeht, wer antwortet.
const DECISION_TIMEOUT: Duration = Duration::from_secs(15);
/// So lange wartet ein Wechsel auf laufende Anfragen und auf die Kopie.
const CHANGE_TIMEOUT: Duration = Duration::from_secs(10);
/// So lange fragt ein neu gestarteter Server 1 zuerst Server 2, ob er inzwischen
/// abgelöst ist und was in der Zwischenzeit dazukam.
const FIRST_CONTACT_TIMEOUT: Duration = Duration::from_secs(10);

/// Was mit Anfragen geschieht.
#[derive(Clone)]
enum Mode {
    /// Steht noch nicht fest oder ändert sich gerade.
    Changing,
    /// Dieser Server ist Server 1 oder der einzige.
    Local,
    /// Mit der Adresse von Server 1.
    Forward(String),
    /// Beantwortet alles aus dem Zwischenstand.
    StandingIn(Router),
    /// Ein Admin hat diesen Server getrennt. Mit der Adresse von Server 1.
    Removed(String),
}

enum Command {
    Swap,
    Promote,
}

/// Ein Admin will die Rollen ändern.
struct Order {
    command: Command,
    actor: Person,
    answer: oneshot::Sender<Result<(), ApiError>>,
}

pub struct Deputy {
    mode: watch::Sender<Mode>,
    orders: mpsc::Sender<Order>,
    forwarder: Forwarder,
}

impl Deputy {
    /// Danach muss [`Worker::run`] laufen.
    pub fn new() -> (Arc<Self>, Orders) {
        let (orders, incoming) = mpsc::channel(1);
        let deputy = Self {
            mode: watch::Sender::new(Mode::Changing),
            orders,
            forwarder: Forwarder::new(),
        };
        (Arc::new(deputy), Orders(incoming))
    }

    /// Geplanter Tausch der Rollen, auf Server 1.
    pub async fn swap(&self, actor: Person) -> Result<(), ApiError> {
        self.order(Command::Swap, actor).await
    }

    /// Macht Server 2 zu Server 1, weil dieser verloren ist.
    pub async fn promote(&self, actor: Person) -> Result<(), ApiError> {
        self.order(Command::Promote, actor).await
    }

    /// Für Anfragen an den anderen Hauptserver. Folgt keiner Weiterleitung.
    pub fn http(&self) -> &reqwest::Client {
        self.forwarder.http()
    }

    async fn order(&self, command: Command, actor: Person) -> Result<(), ApiError> {
        let (answer, answered) = oneshot::channel();
        let order = Order {
            command,
            actor,
            answer,
        };
        let sent = self.orders.send(order).await;
        sent.map_err(|_| ApiError::ServerChanging)?;
        answered.await.map_err(|_| ApiError::ServerChanging)?
    }

    /// Wartet, bis feststeht, ob dieser Server einspringt. Nach einem Neustart öffnet
    /// er einen Zwischenstand erst wieder.
    pub(super) async fn decided(&self) {
        self.mode().await;
    }

    async fn mode(&self) -> Mode {
        let mut mode = self.mode.subscribe();
        let is_decided = |mode: &Mode| !matches!(mode, Mode::Changing);
        match timeout(DECISION_TIMEOUT, mode.wait_for(is_decided)).await {
            Ok(Ok(mode)) => mode.clone(),
            _ => Mode::Changing,
        }
    }
}

/// Was die Aufgabe hinter [`Deputy`] entgegennimmt.
pub struct Orders(mpsc::Receiver<Order>);

/// Führt jede Anfrage dorthin, wo sie gerade beantwortet wird.
pub async fn distribute(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let path = request.uri().path();
    // Das gilt immer für diesen Server selbst.
    if ["/health", peer::PATH].contains(&path) {
        return next.run(request).await;
    }
    let answer = match state.deputy.mode().await {
        Mode::Changing => Err(ApiError::ServerChanging),
        Mode::Local => return through_gate(State(state), request, next).await,
        Mode::StandingIn(router) => {
            let answer = router.oneshot(without_route(request)).await;
            Ok(answer.into_response())
        }
        Mode::Removed(first) => Err(ApiError::NoMainServer(first)),
        // Ob Server 1 wirklich weg ist, prüft dieser Server selbst.
        Mode::Forward(_) if path == PROMOTE => return next.run(request).await,
        // Danach sähe Server 1 nur noch den verschlüsselten Weg von hier zu ihm.
        Mode::Forward(_) if caldav::needs_https(&request) => return next.run(request).await,
        // Beide halten den anderen für Server 1. Das gibt es nur kurz nach einem
        // Wechsel.
        Mode::Forward(_) if request.headers().contains_key(FORWARDED_HOST) => {
            Err(ApiError::ServerChanging)
        }
        Mode::Forward(first) => {
            let stop = state.sync.disconnected();
            state.deputy.forwarder.forward(&first, request, stop).await
        }
    };
    answer.unwrap_or_else(IntoResponse::into_response)
}

/// Vergisst, unter welcher Adresse die Anfrage schon zugeordnet ist. Sonst kämen
/// Angaben wie `{link}` beim zweiten Router doppelt an, und er antwortete mit 500.
fn without_route(mut request: Request) -> Request {
    let extensions = request.extensions_mut();
    // Ohne das gäbe es keinen WebSocket.
    let upgrade = extensions.remove::<OnUpgrade>();
    extensions.clear();
    if let Some(upgrade) = upgrade {
        extensions.insert(upgrade);
    }
    request
}

/// Meldet jede Anfrage am Tor an, bis sie beantwortet ist.
pub async fn through_gate(State(state): State<AppState>, request: Request, next: Next) -> Response {
    // Diese beiden schließen das Tor selbst und warteten sonst auf sich.
    if [SWAP, PROMOTE].contains(&request.uri().path()) {
        return next.run(request).await;
    }
    match state.gate.enter().await {
        Some(_inside) => next.run(request).await,
        None => ApiError::ServerChanging.into_response(),
    }
}

/// Startet die Aufgabe. Sie endet mit der Datenbank.
pub fn spawn(state: AppState, orders: Orders) {
    let worker = Worker {
        state,
        orders: orders.0,
        has_led: false,
    };
    tokio::spawn(worker.run());
}

struct Worker {
    /// Die normale Datenbank mit allem, was dazugehört.
    state: AppState,
    orders: mpsc::Receiver<Order>,
    /// War dieser Server seit dem Start schon einmal Server 1?
    has_led: bool,
}

impl Worker {
    async fn run(mut self) {
        let store = self.state.store.clone();
        tokio::select! {
            () = self.run_forever() => {}
            () = store.closed() => {}
        }
        // Beide halten sonst sich selbst am Leben.
        self.set_mode(Mode::Changing);
        let interim = self.state.receiving.interim.send_replace(None);
        if let Some(interim) = interim {
            interim.state.store.clone().close().await;
        }
    }

    async fn run_forever(&mut self) {
        loop {
            // Beendet auch jede weitergeleitete Verbindung.
            self.state.sync.disconnect();
            if let Err(problem) = self.serve_role().await {
                error!(
                    error = &problem as &dyn std::error::Error,
                    "Der Wechsel zwischen den Hauptservern ist gestört"
                );
                self.set_mode(Mode::Changing);
                sleep(PROBE_EVERY).await;
            }
        }
    }

    /// Verhält sich nach der geltenden Serverliste, bis eine neue kommt.
    async fn serve_role(&mut self) -> Result<(), StoreError> {
        let roles = self.state.copier.roles();
        let own = server_key(&self.state).await?.public();
        let list = self.state.store.server_list().await?;
        match (list.as_ref().map(|list| list.role_of(own.into())), list) {
            (Some(Some(Role::Second)), Some(list)) => self.follow(&list, roles).await,
            (Some(None), Some(list)) => {
                self.retire(&list, roles).await;
                Ok(())
            }
            (_, list) => self.lead(list.as_ref(), roles).await,
        }
    }

    /// Als getrennter Server. Er nimmt nichts mehr an und springt auch nicht ein.
    /// Seine Daten bleiben liegen, bis sie jemand löscht.
    async fn retire(&mut self, list: &ServerList, mut roles: watch::Receiver<()>) {
        if let Some(interim) = self.state.receiving.interim.send_replace(None) {
            interim.state.sync.disconnect();
        }
        self.set_mode(Mode::Removed(list.first().address.clone()));
        loop {
            tokio::select! {
                _ = roles.changed() => return,
                Some(order) = self.orders.recv() => {
                    let _ = order.answer.send(Err(ApiError::ServerChanging));
                }
            }
        }
    }

    fn set_mode(&self, mode: Mode) {
        self.state.deputy.mode.send_replace(mode);
    }

    fn interim(&self) -> Option<Arc<Interim>> {
        self.state.receiving.interim.borrow().clone()
    }

    /// Als Server 1 oder als einziger.
    async fn lead(
        &mut self,
        list: Option<&ServerList>,
        mut roles: watch::Receiver<()>,
    ) -> Result<(), StoreError> {
        // Nach einer Beförderung, auch wenn der Server mittendrin abstürzte.
        if let Some(interim) = self.leftover_interim().await? {
            self.set_mode(Mode::Changing);
            self.keep_interim(&interim).await?;
        } else if !self.has_led && list.is_some_and(|list| list.second().is_some()) {
            // Wer lange aus war, könnte inzwischen abgelöst sein und bestätigte
            // sonst noch etwas. Auch wen Server 2 gesperrt hat, muss er vor der
            // ersten Antwort wissen.
            let contact = self.state.copier.first_contact();
            tokio::select! {
                _ = timeout(FIRST_CONTACT_TIMEOUT, contact) => {}
                _ = roles.changed() => return Ok(()),
            }
        }
        self.has_led = true;
        self.state.gate.reopen().await;
        self.set_mode(Mode::Local);
        let mut returned = self.state.copier.returned();
        loop {
            tokio::select! {
                _ = roles.changed() => return Ok(()),
                // Dabei kann auch jemand gesperrt worden sein.
                _ = returned.changed() => temp_share::recheck(&self.state).await,
                Some(order) = self.orders.recv() => {
                    let result = match order.command {
                        Command::Swap => self.swap(order.actor).await,
                        Command::Promote => Err(RoleChangeError::WrongServer(Role::Second).into()),
                    };
                    let _ = order.answer.send(result);
                }
            }
        }
    }

    /// Als Server 2.
    async fn follow(
        &mut self,
        list: &ServerList,
        mut roles: watch::Receiver<()>,
    ) -> Result<(), StoreError> {
        let first = &list.first().address;
        // Nach einem Neustart geht das Einspringen weiter.
        match self.leftover_interim().await? {
            Some(interim) => {
                interim.state.gate.reopen().await;
                self.set_mode(Mode::StandingIn(interim.router.clone()));
            }
            None => self.set_mode(Mode::Forward(first.clone())),
        }
        let mut reached = Instant::now();
        let mut was_reached = true;
        let mut probes = interval(PROBE_EVERY);
        probes.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = roles.changed() => return Ok(()),
                Some(order) = self.orders.recv() => {
                    let result = match order.command {
                        Command::Swap => Err(RoleChangeError::WrongServer(Role::First).into()),
                        Command::Promote => self.promote(list, order.actor).await,
                    };
                    let _ = order.answer.send(result);
                }
                _ = probes.tick() => {
                    let is_reached = self.state.deputy.forwarder.reaches(first).await;
                    if is_reached && !was_reached {
                        self.state.copier.announce_again();
                    }
                    was_reached = is_reached;
                    if is_reached {
                        reached = Instant::now();
                        self.hand_back(first).await?;
                    } else if self.interim().is_none()
                        && reached.elapsed() >= SwitchTimes::default().to_other
                    {
                        self.stand_in().await?;
                    }
                }
            }
        }
    }

    /// Springt ein, wenn die erste Kopie schon da ist.
    async fn stand_in(&self) -> Result<(), StoreError> {
        let store = &self.state.store;
        if store.initial_setup().await?.local_admin().is_none() {
            return Ok(());
        }
        let interim = store.begin_interim().await?;
        let interim = self.open(interim).await?;
        self.set_mode(Mode::StandingIn(interim.router.clone()));
        self.state.sync.disconnect();
        warn!("Server 1 ist nicht erreichbar. Dieser Server springt für ihn ein");
        Ok(())
    }

    /// Der laufende Zwischenstand oder der von vor dem letzten Neustart.
    async fn leftover_interim(&self) -> Result<Option<Arc<Interim>>, StoreError> {
        if let Some(interim) = self.interim() {
            return Ok(Some(interim));
        }
        match self.state.store.open_interim().await? {
            Some(store) => self.open(store).await.map(Some),
            None => Ok(None),
        }
    }

    async fn open(&self, store: Store) -> Result<Arc<Interim>, StoreError> {
        let start = store.interim_start().await?;
        let start = start.ok_or(StoreError::UnusableCopy)?;
        let oidc = self.state.copier.oidc.for_interim(store.clone()).await?;
        let state = AppState {
            // Zum Einrichten gibt es hier keine Adresse, der Code gilt nirgends.
            auth: Arc::new(Auth::new(SetupCode::generate(), oidc)),
            sync: Arc::new(SyncState::new()),
            // Hier zählen die Bestätigungen anders.
            lan_files: Arc::default(),
            temp_shares: Arc::default(),
            push: Arc::new(self.state.push.fresh()),
            gate: Arc::new(Gate::open()),
            provisional_after: Some(start),
            store,
            ..self.state.clone()
        };
        let router = router_while_standing_in(state.clone());
        let interim = Arc::new(Interim::new(state, router, start));
        let shared = &self.state.receiving.interim;
        shared.send_replace(Some(Arc::clone(&interim)));
        Ok(interim)
    }

    /// Gibt die Geräte zurück, sobald Server 1 alles aus dem Zwischenstand hat.
    async fn hand_back(&self, first: &str) -> Result<(), StoreError> {
        let Some(interim) = self.interim() else {
            return Ok(());
        };
        if !self.is_returned(&interim).await? || !interim.state.gate.close(CHANGE_TIMEOUT).await {
            return Ok(());
        }
        interim.state.sync.disconnect();
        // Bis das Tor zu war, kann noch etwas dazugekommen sein.
        let rest = async {
            while !self.is_returned(&interim).await? {
                sleep(Duration::from_millis(50)).await;
            }
            Ok::<_, StoreError>(())
        };
        let Ok(result) = timeout(CHANGE_TIMEOUT, rest).await else {
            interim.state.gate.reopen().await;
            return Ok(());
        };
        result?;
        self.set_mode(Mode::Forward(first.to_owned()));
        self.drop_interim(&interim).await?;
        info!("Server 1 ist wieder da und hat alles. Dieser Server leitet wieder weiter");
        Ok(())
    }

    async fn is_returned(&self, interim: &Interim) -> Result<bool, StoreError> {
        let rows = *self.state.receiving.rows.borrow();
        interim.is_returned(&self.state.store, rows).await
    }

    async fn drop_interim(&self, interim: &Interim) -> Result<(), StoreError> {
        interim.state.sync.disconnect();
        self.state.receiving.interim.send_replace(None);
        interim.state.store.clone().close().await;
        self.state.store.delete_interim()
    }

    /// Übernimmt nach der Beförderung alles Vorläufige endgültig.
    async fn keep_interim(&self, interim: &Interim) -> Result<(), StoreError> {
        // Nach einem Absturz ist das Tor wieder offen.
        while !interim.state.gate.close(CHANGE_TIMEOUT).await {}
        let store = &self.state.store;
        let (files, oidc) = (&self.state.copier.files, &self.state.copier.oidc);
        let key = server_key(&self.state).await?;
        let list = store.server_list().await?;
        let term = list.ok_or(StoreError::RolesChanged)?.term();
        interim.restart();
        while let Some(batch) = interim.next().await? {
            let end = batch.end();
            let accounts = batch.accounts;
            let taken = take_back(
                store,
                files,
                oidc,
                key,
                term,
                &batch.entries,
                accounts.as_ref(),
            );
            let position = taken.await.map_err(|error| match error {
                TakeError::Store(error) => error,
                // Beim Annehmen war sie gültig.
                TakeError::BadSignature => StoreError::UnusableCopy,
            })?;
            interim.stored(end, accounts, position);
        }
        self.drop_interim(interim).await
    }

    async fn swap(&self, actor: Person) -> Result<(), ApiError> {
        let store = &self.state.store;
        let key = server_key(&self.state).await?;
        let list = store.server_list().await?;
        let list = list.ok_or(RoleChangeError::NoSecondServer)?;
        // Prüft auch alles andere, bevor jemand warten muss.
        let new = list.swap(actor, key.public().into(), self.state.copier.is_complete())?;
        let new = key.sign_list(new);
        let is_changed = self.state.gate.close(CHANGE_TIMEOUT).await
            && self
                .hand_over(list.term(), &new)
                .await
                .unwrap_or_else(|error| {
                    error!(
                        error = &error as &dyn std::error::Error,
                        "Die Rollen lassen sich nicht tauschen"
                    );
                    false
                });
        if !is_changed {
            self.state.gate.reopen().await;
            return Err(RoleChangeError::NotSynced.into());
        }
        info!("Die Rollen sind getauscht. Dieser Server ist jetzt Server 2");
        self.state.copier.roles_changed();
        Ok(())
    }

    /// Wartet, bis Server 2 auch das Letzte hat, und übergibt ihm die Rolle.
    async fn hand_over(&self, known: Term, new: &SignedServerList) -> Result<bool, StoreError> {
        let store = &self.state.store;
        let (stored, rows) = store.copy_position().await?;
        let has_all = self.state.copier.stored(stored, rows);
        let is_stored = timeout(CHANGE_TIMEOUT, has_all).await.is_ok();
        Ok(is_stored
            && self.state.copier.is_complete()
            && store.hand_over(known, stored, rows, new).await?)
    }

    async fn promote(&self, list: &ServerList, actor: Person) -> Result<(), ApiError> {
        let key = server_key(&self.state).await?;
        let first_reachable = *self.state.receiving.is_connected.borrow()
            || self
                .state
                .deputy
                .forwarder
                .reaches(&list.first().address)
                .await;
        let new = list.promote_second(actor, key.public().into(), first_reachable)?;
        if let Some(interim) = self.interim() {
            if !interim.state.gate.close(CHANGE_TIMEOUT).await {
                return Err(ApiError::Busy);
            }
            interim.state.sync.disconnect();
        }
        self.set_mode(Mode::Changing);
        // Ab jetzt darf auch der alte Server 1 hier nichts mehr eintragen.
        let _stopped = self.state.receiving.stop().await;
        let store = &self.state.store;
        let term = Some(list.term());
        let is_added = store.add_server_lists(term, &[key.sign_list(new)]).await;
        // Auch wenn es nicht geklappt hat: Dann springt dieser Server weiter ein.
        self.state.copier.roles_changed();
        if !is_added? {
            return Err(ApiError::ServerChanging);
        }
        info!("Dieser Server ist jetzt Server 1, auf Wunsch eines Admins");
        Ok(())
    }
}
