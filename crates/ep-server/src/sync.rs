//! Abgleich mit den Geräten über einen WebSocket. Den Ablauf beschreibt
//! `docs/ABGLEICH.md`.

use std::{
    collections::{BTreeSet, HashSet},
    convert::Infallible,
    time::Duration,
};

use axum::{
    extract::{
        State, WebSocketUpgrade,
        ws::{Message, WebSocket, rejection::WebSocketUpgradeRejection},
    },
    http::Method,
    response::Response,
};
use ep_core::{
    Accepted, Confirmation, Entry, HiddenBooking, Id, Known, NotAccepted, Person, Place, Refusal,
    Signature, Term, judge,
};
use ep_store::{FileAccess, Store, StoreError};
use ep_sync::{
    ClientMessage, DataState, EntryDigest, Fault, Handshake, Hello, LastKnown, PublicKey, Receipt,
    RefusalReceipt, SUPPORTED_VERSIONS, SecretKey, ServerMessage, SignedEntry, Standing, Welcome,
    Withheld, choose_version, limits,
};
use futures_util::{
    SinkExt, StreamExt,
    stream::{SplitSink, SplitStream},
};
use tokio::{
    sync::{Mutex, OnceCell, mpsc, watch},
    time::{MissedTickBehavior, interval, timeout},
};
use tracing::{debug, error};

use crate::{
    auth::{SignedIn, now, owns_new_projects, people, random_bytes},
    error::ApiError,
    files::{genuine_files, is_genuine},
    main_servers::final_term,
    push::{Push, new_messages},
    server::{AppState, Endpoint},
};

/// So lange darf jeder Schritt beim Verbinden dauern.
const SETUP_TIMEOUT: Duration = Duration::from_secs(10);
/// So oft bekommt jedes Gerät ein Lebenszeichen und muss darauf antworten.
const PING_EVERY: Duration = Duration::from_secs(20);
const SILENCE_TIMEOUT: Duration = Duration::from_secs(50);
/// So lange wartet der Server am Ende darauf, dass auch das Gerät auflegt.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(3);
const SEND_TIMEOUT: Duration = Duration::from_secs(60);
/// So viele Bestätigungen lädt der Server höchstens auf einmal.
const LOAD_AT_ONCE: u32 = 100;

pub fn endpoint() -> Endpoint {
    Endpoint::new(Method::GET, "/api/sync", connect)
}

/// Was alle Verbindungen gemeinsam haben.
pub struct SyncState {
    key: OnceCell<SecretKey>,
    /// Ändert sich, sobald es neue Bestätigungen gibt.
    news: watch::Sender<()>,
    /// Ändert sich, sobald Sitzungen vorzeitig enden.
    sign_ins: watch::Sender<()>,
    /// Ändert sich, sobald alle Geräte neu verbinden müssen.
    disconnect: watch::Sender<()>,
    /// Wer was sehen darf, damit nicht jede Verbindung sie selbst liest.
    file_access: Mutex<Option<FileAccess>>,
}

impl SyncState {
    pub fn new() -> Self {
        Self {
            key: OnceCell::new(),
            news: watch::Sender::new(()),
            sign_ins: watch::Sender::new(()),
            disconnect: watch::Sender::new(()),
            file_access: Mutex::default(),
        }
    }

    /// Nach jeder Änderung an Freigaben aufrufen, sobald sie gespeichert ist.
    /// Alle Geräte bekommen dann, was sie jetzt sehen dürfen, und löschen, was
    /// nicht mehr.
    pub async fn shares_changed(&self) {
        *self.file_access.lock().await = None;
        self.news.send_replace(());
    }

    pub async fn file_access(&self, store: &Store) -> Result<FileAccess, StoreError> {
        // Bleibt gesperrt, bis alles gelesen ist. Sonst könnte ein älterer Stand
        // eine Änderung an den Freigaben überdauern.
        let mut known = self.file_access.lock().await;
        let access = store.file_access(known.as_ref()).await?;
        *known = Some(access.clone());
        Ok(access)
    }

    /// Trennt alle Geräte. Nötig, wenn ab jetzt ein anderer Server antwortet oder
    /// dieser in einer anderen Rolle.
    pub fn disconnect(&self) {
        self.disconnect.send_replace(());
    }

    pub fn disconnected(&self) -> watch::Receiver<()> {
        self.disconnect.subscribe()
    }

    /// Trennt alle Geräte, deren Sitzung nicht mehr gilt, ohne auf das nächste
    /// Lebenszeichen zu warten.
    pub fn recheck_sign_ins(&self) {
        self.sign_ins.send_replace(());
    }
}

/// Der Schlüssel des Servers. Er entsteht beim ersten Verbinden und liegt danach
/// in der Datenbank, damit ihn auch ein Backup enthält.
pub async fn server_key(state: &AppState) -> Result<&SecretKey, StoreError> {
    let create = async || {
        let secret = state.store.own_secret(random_bytes()).await?;
        Ok(SecretKey::from_bytes(&secret))
    };
    state.sync.key.get_or_try_init(create).await
}

/// Die Kennung für den Stand dieses Servers, siehe [`DataState`].
pub async fn own_data_state(store: &Store) -> Result<Id, StoreError> {
    match store.data_state().await? {
        Some(id) => Ok(id),
        None => store.own_data_state(new_id()).await,
    }
}

pub fn new_id() -> Id {
    Id::from_u128(u128::from_be_bytes(random_bytes()))
}

/// Kennt der Server den Stand, den die andere Seite nennt?
///
/// `data_state` allein genügt nicht: Wer die Datenbank von Hand ersetzt, ändert
/// die Kennung nicht. Dann hilft noch die Unterschrift.
pub async fn is_known_state(
    store: &Store,
    last: Option<&LastKnown>,
    data_state: Option<Id>,
) -> Result<bool, StoreError> {
    let Some(last) = last else { return Ok(true) };
    let own = own_data_state(store).await?;
    Ok(data_state.is_none_or(|id| id == own)
        && store.has_confirmation(last.place, &last.signature).await?)
}

/// Prüft, dass ein Server aus den eigenen Serverlisten jede dieser Bestätigungen
/// endgültig unterschrieben hat.
pub async fn verify_former(
    store: &Store,
    key: &SecretKey,
    receipts: Vec<Receipt>,
) -> Result<Vec<Confirmation>, FormerError> {
    let lists = store.server_lists().await?;
    receipts
        .into_iter()
        .map(|receipt| {
            let term = receipt.confirmation.place.term;
            let first = lists.iter().find(|signed| signed.list.term() == term);
            // Die Liste von damals kann mit dem Backup verschwunden sein.
            let signer = match first {
                Some(signed) => PublicKey::from_bytes(&signed.list.first().key.0),
                None => Some(key.public()),
            };
            let is_genuine = receipt.standing == Standing::Final
                && signer.is_some_and(|signer| receipt.verify(signer).is_ok());
            is_genuine
                .then_some(receipt.confirmation)
                .ok_or(FormerError::NotGenuine)
        })
        .collect()
}

/// Warum [`verify_former`] nichts annimmt.
#[derive(Debug)]
pub enum FormerError {
    NotGenuine,
    Store(StoreError),
}

impl From<StoreError> for FormerError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

/// Fragt nach dem Öffnen, ob Konto und Rollen noch gelten, und trennt sonst gleich.
/// Neue Rechte liest die Seite kurz nach dem Verbinden.
async fn check_login(state: AppState, account: Id) {
    match state.auth.check_opened(account).await {
        Ok(false) => {}
        Ok(true) => state.sync.recheck_sign_ins(),
        Err(error) => error!(
            error = &error as &dyn std::error::Error,
            "Die Nachfrage beim Anmeldedienst ist fehlgeschlagen"
        ),
    }
}

async fn connect(
    State(state): State<AppState>,
    signed_in: SignedIn,
    upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Result<Response, ApiError> {
    let upgrade = upgrade.map_err(|_| ApiError::NeedsWebSocket)?;
    // App und Website verbinden sich beim Öffnen. Darauf wartet hier niemand, denn
    // der Anmeldedienst kann langsam oder ausgefallen sein.
    tokio::spawn(check_login(state.clone(), signed_in.person.account().id()));
    // Schon hier, damit kein Wechsel während des Verbindens unbemerkt bleibt.
    let disconnected = state.sync.disconnected();
    Ok(upgrade
        .max_message_size(limits::MESSAGE)
        .max_frame_size(limits::MESSAGE)
        .on_upgrade(async move |mut socket| {
            let accepted = timeout(SETUP_TIMEOUT, shake_hands(&state, &signed_in, &mut socket))
                .await
                .unwrap_or(Err(End::Gone));
            let session = match accepted {
                Ok(device) => Session {
                    state: &state,
                    signed_in,
                    device,
                    disconnected,
                },
                Err(End::Gone) => return,
                Err(End::Fault(fault)) => {
                    let _ = send(&mut socket, &ServerMessage::Fault(fault)).await;
                    let _ = timeout(CLOSE_TIMEOUT, async {
                        let _ = socket.close().await;
                        drain(&mut socket).await;
                    })
                    .await;
                    return;
                }
            };
            session.run(socket).await;
        }))
}

/// Warum eine Verbindung endet.
#[derive(Debug)]
enum End {
    /// Das Gerät ist weg oder antwortet nicht mehr.
    Gone,
    /// Das Gerät erfährt noch den Grund.
    Fault(Fault),
}

impl From<Fault> for End {
    fn from(fault: Fault) -> Self {
        Self::Fault(fault)
    }
}

impl From<StoreError> for End {
    fn from(error: StoreError) -> Self {
        // Ein anderer Server ist inzwischen zuständig. Das Gerät verbindet sich neu.
        if matches!(error, StoreError::RolesChanged) {
            return Self::Gone;
        }
        // Die Ursache steht nur im Protokoll.
        error!(error = &error as &dyn std::error::Error, "Abgleich");
        Self::Fault(Fault::Internal)
    }
}

impl From<ApiError> for End {
    fn from(error: ApiError) -> Self {
        Self::Fault(match error {
            ApiError::NotSignedIn | ApiError::NewPasswordNeeded => Fault::NotSignedIn,
            _ => Fault::Internal,
        })
    }
}

/// Die Nummer der geltenden Serverliste. Ohne Rolle als Server 1 darf keine
/// endgültige Bestätigung entstehen, auch nicht auf einer schon offenen Verbindung.
async fn term(state: &AppState) -> Result<Term, End> {
    match standing(state) {
        Standing::Final => final_term(state).await?.ok_or(End::Gone),
        Standing::Provisional => {
            let list = state.store.server_list().await?;
            Ok(list.ok_or(Fault::Internal)?.term())
        }
    }
}

/// So bestätigt dieser Server Neues.
fn standing(state: &AppState) -> Standing {
    match state.provisional_after {
        None => Standing::Final,
        Some(_) => Standing::Provisional,
    }
}

/// Einigt sich mit dem Gerät und prüft, dass es seinen Schlüssel hat.
///
/// Liefert das Gerät mit dem, was es schon kennt.
async fn shake_hands(
    state: &AppState,
    signed_in: &SignedIn,
    socket: &mut WebSocket,
) -> Result<Device, End> {
    let ClientMessage::Hello(hello) = receive(socket).await? else {
        return Err(Fault::BadMessage.into());
    };
    let Hello {
        versions,
        device,
        nonce,
    } = hello;
    let version = choose_version(SUPPORTED_VERSIONS, &versions).ok_or(Fault::Version)?;
    let key = server_key(state).await?;
    let handshake = Handshake {
        offered: versions,
        version,
        device,
        device_nonce: nonce,
        server: key.public(),
        server_nonce: random_bytes(),
        standing: standing(state),
        term: term(state).await?,
        time: now(),
        account: signed_in.person.account().id(),
    };
    let welcome = ServerMessage::Welcome(Welcome {
        version,
        server: handshake.server,
        nonce: handshake.server_nonce,
        standing: handshake.standing,
        term: handshake.term,
        time: handshake.time,
        account: handshake.account,
        signature: handshake.sign_as_server(key),
    });
    send(socket, &welcome).await?;

    let ClientMessage::Proof(proof) = receive(socket).await? else {
        return Err(Fault::BadMessage.into());
    };
    handshake
        .verify_device(&proof.signature)
        .map_err(|_| Fault::BadSignature)?;
    let store = &state.store;
    store
        .remember_device(device.id(), &device.to_bytes())
        .await?;
    let lists = store.server_lists().await?;
    let own = ep_core::PublicKey::from(key.public());
    // Ein älteres Gerät kann nur prüfen, was dieser Server unterschrieben hat.
    if !proof.understands_lists && lists.iter().any(|signed| signed.list.first().key != own) {
        return Err(Fault::Version.into());
    }
    let is_known = is_known_state(store, proof.last.as_ref(), proof.data_state).await?;
    let ready = ServerMessage::Ready {
        // Wer nur einspringt, dem kann etwas fehlen, das Server 1 schon bestätigt
        // hat. Deshalb beginnt mit ihm niemand von vorn.
        resumed: is_known || state.provisional_after.is_some(),
        data_state: match state.provisional_after {
            None => Some(DataState {
                id: own_data_state(store).await?,
                newest: store.last_number().await?,
            }),
            Some(_) => None,
        },
        lists: if proof.understands_lists {
            lists
        } else {
            Vec::new()
        },
        remembers_refusals: state.provisional_after.is_none(),
    };
    send(socket, &ready).await?;
    let last = proof.last.map(|last| last.place.number);
    let sent = match state.provisional_after {
        None if is_known => last.unwrap_or(0),
        None => 0,
        // Endgültiges bekommt nur, wer dieselbe Reihenfolge kennt. Vorläufiges
        // bekommt jeder ganz, denn das merkt sich kein Gerät.
        Some(start) if is_known => last.unwrap_or(0).min(start),
        Some(start) => start,
    };
    Ok(Device {
        key: device,
        sent,
        is_known,
        understands_withheld: proof.withheld.is_some(),
        understands_hidden_bookings: proof.understands_hidden_bookings,
        withheld: proof
            .withheld
            .into_iter()
            .flatten()
            .filter(|number| *number <= sent)
            .collect(),
    })
}

/// Ein Gerät, das sich ausgewiesen hat, und sein Stand beim Verbinden.
struct Device {
    key: PublicKey,
    /// Bis zu dieser Nummer hat es zu jedem Platz einen Eintrag oder [`Withheld`].
    sent: u64,
    /// Hat es dieselbe Reihenfolge? Nur dann bedeutet eine Nummer für beide dasselbe.
    is_known: bool,
    /// Ältere Geräte verstehen [`Withheld`] und die Ablehnungen von Dateien
    /// nicht.
    understands_withheld: bool,
    /// Ältere Geräte verstehen [`ServerMessage::HiddenBookings`] nicht.
    understands_hidden_bookings: bool,
    /// Plätze, zu denen es nur [`Withheld`] hat.
    withheld: BTreeSet<u64>,
}

/// Was die Seite, die empfängt, an die Seite gibt, die sendet.
enum Answer {
    /// Danach endet die Verbindung.
    Fault(Fault),
    Refused(Vec<RefusalReceipt>),
    /// Das Gerät fragt mit einem Eintrag nach, den der Server schon bestätigt
    /// hat. Was es davon erfährt, entscheidet sich erst beim Senden.
    Confirmed(Vec<u64>),
    /// Das Gerät will wissen, ob diese fremden Änderungen abgelehnt sind.
    Asked(Vec<EntryDigest>),
}

/// Eine Verbindung, auf der sich beide Seiten ausgewiesen haben.
struct Session<'a> {
    state: &'a AppState,
    signed_in: SignedIn,
    device: Device,
    disconnected: watch::Receiver<()>,
}

impl Session<'_> {
    async fn run(self, socket: WebSocket) {
        let mut disconnected = self.disconnected.clone();
        let (sink, mut stream) = socket.split();
        // Senden und Empfangen laufen unabhängig, sonst könnten sich Gerät und
        // Server bei vollen Puffern gegenseitig sperren.
        let (answers, waiting) = mpsc::channel(1);
        let receiving = async {
            let Err(end) = self.receive_all(&mut stream, &answers).await;
            match end {
                // Die Seite, die sendet, beendet danach die Verbindung.
                End::Fault(fault) => {
                    let _ = answers.send(Answer::Fault(fault)).await;
                }
                End::Gone if answers.is_closed() => {}
                End::Gone => return,
            }
            drain(&mut stream).await;
        };
        let sending = async {
            self.send_all(sink, waiting).await;
            tokio::time::sleep(CLOSE_TIMEOUT).await;
        };
        tokio::select! {
            () = receiving => {}
            () = sending => {}
            () = self.state.store.closed() => {}
            _ = disconnected.changed() => {}
        }
        debug!("Ein Gerät ist getrennt");
    }

    async fn receive_all(
        &self,
        stream: &mut SplitStream<WebSocket>,
        answers: &mpsc::Sender<Answer>,
    ) -> Result<Infallible, End> {
        loop {
            let given = match receive(stream).await? {
                ClientMessage::Push(entries) => self.accept(entries).await?,
                ClientMessage::Return(receipts) => self.readmit(receipts).await?,
                ClientMessage::AskRefused(entries) => {
                    // Wer nur einspringt, lehnt nichts endgültig ab.
                    if self.state.provisional_after.is_some() {
                        return Err(Fault::BadMessage.into());
                    }
                    vec![Answer::Asked(entries)]
                }
                _ => return Err(Fault::BadMessage.into()),
            };
            for answer in given {
                answers.send(answer).await.map_err(|_| End::Gone)?;
            }
        }
    }

    /// Prüft und speichert, was das Gerät schickt.
    ///
    /// Neues bestätigt nicht diese Antwort, sondern [`Session::send_all`] in der
    /// allgemeinen Reihenfolge. Hier stehen nur Ablehnungen und Plätze, die das
    /// Gerät schon einmal bekommen haben könnte.
    async fn accept(&self, entries: Vec<SignedEntry>) -> Result<Vec<Answer>, End> {
        let device = self.device.key.id();
        for signed in &entries {
            if signed.entry.timestamp().device() != device {
                return Err(Fault::WrongSender.into());
            }
            signed
                .verify(self.device.key)
                .map_err(|_| Fault::BadSignature)?;
            if signed.json_size() > limits::ENTRY {
                return Err(Fault::BadMessage.into());
            }
        }
        // Vorher, denn das kann Sekunden dauern.
        let all: Vec<_> = entries.iter().map(|signed| &signed.entry).collect();
        let files = &self.state.copier.files;
        let genuine = genuine_files(&self.state.store, files, &all).await?;
        // Gibt dieser Server gerade ab, muss vorher feststehen, was er noch angenommen
        // hat.
        let _inside = self.state.gate.enter().await.ok_or(End::Gone)?;
        // Rechte und Anmeldung können sich seit dem Verbinden geändert haben.
        let person = self.signed_in.reload(self.state).await?.person;
        let key = server_key(self.state).await?;
        let judge = |entry: Entry, known: Known<'_>| {
            let is_genuine = is_genuine(&genuine, &entry);
            judge(
                person,
                entry,
                now(),
                Known {
                    is_genuine,
                    ..known
                },
            )
        };
        let standing = standing(self.state);
        let owns = |_| person.owns_new_projects();
        let sign = |accepted: &Accepted, device_signature: &Signature, place: Place| {
            Receipt::sign(key, standing, accepted, device_signature, place)
        };
        let signed: Vec<_> = entries
            .into_iter()
            .map(|signed| (signed.entry, signed.signature))
            .collect();
        let store = &self.state.store;
        let newest = store.last_number().await?;
        let outcomes = store
            .accept(&signed, term(self.state).await?, &judge, &owns, &sign)
            .await?;
        let news = new_messages(outcomes.iter().flatten(), newest);
        Push::announce(self.state, news);
        if standing == Standing::Final {
            let refusals: Vec<_> = signed
                .iter()
                .zip(&outcomes)
                .filter_map(|((entry, _), outcome)| match (entry, outcome) {
                    // Entscheidungen bekommen andere erst, wenn sie bestätigt sind.
                    (Entry::Change(_), Err(NotAccepted::Refused(refusal))) => {
                        Some((EntryDigest::of(entry).to_bytes(), *refusal))
                    }
                    _ => None,
                })
                .collect();
            if !refusals.is_empty() {
                // Bricht es davor ab, schickt das Gerät den Eintrag noch einmal.
                self.state.store.remember_refusals(&refusals).await?;
            }
        }
        let entries = signed.into_iter().map(|(entry, _)| entry);
        self.answers(key, entries, outcomes)
    }

    /// Nimmt wieder auf, was diesem Server seit dem Einspielen eines Backups
    /// fehlt.
    ///
    /// Anders als bei [`Session::accept`] darf es von jedem Gerät und jeder
    /// Person stammen. Dass sie es schreiben durfte, hat der Server damals
    /// geprüft und unterschrieben.
    async fn readmit(&self, receipts: Vec<Receipt>) -> Result<Vec<Answer>, End> {
        if self.state.provisional_after.is_some() {
            return Err(Fault::BadMessage.into());
        }
        let _inside = self.state.gate.enter().await.ok_or(End::Gone)?;
        self.signed_in.reload(self.state).await?;
        let key = server_key(self.state).await?;
        let store = &self.state.store;
        let former = verify_former(store, key, receipts)
            .await
            .map_err(|error| match error {
                FormerError::NotGenuine => Fault::BadSignature.into(),
                FormerError::Store(error) => End::from(error),
            })?;
        let sign = |accepted: &Accepted, device_signature: &Signature, place: Place| {
            Receipt::sign(key, Standing::Final, accepted, device_signature, place)
        };
        let people = people(store, &self.state.auth.oidc).await?;
        let owns = |author| owns_new_projects(&people, author);
        let outcomes = store.readmit(&former, term(self.state).await?, &owns, &sign);
        let outcomes = outcomes.await?;
        let entries = former.iter().map(|former| former.accepted.original());
        self.answers(key, entries, outcomes)
    }

    /// Meldet Neues an alle Verbindungen und liefert, was nur dieses Gerät
    /// erfahren muss.
    fn answers(
        &self,
        key: &SecretKey,
        entries: impl Iterator<Item = Entry>,
        outcomes: Vec<Result<Confirmation, NotAccepted>>,
    ) -> Result<Vec<Answer>, End> {
        self.state.sync.news.send_replace(());

        let mut confirmed = Vec::new();
        let mut refusals = Vec::new();
        for (entry, outcome) in entries.zip(outcomes) {
            match outcome {
                Ok(confirmation) => confirmed.push(confirmation.place.number),
                Err(NotAccepted::Refused(Refusal::FileNotShared | Refusal::ContentMissing))
                    if !self.device.understands_withheld =>
                {
                    return Err(Fault::Version.into());
                }
                Err(NotAccepted::Refused(refusal)) => {
                    refusals.push(RefusalReceipt::new(
                        key,
                        standing(self.state),
                        &entry,
                        refusal,
                    ));
                }
                Err(NotAccepted::WrongAuthor) => return Err(Fault::WrongSender.into()),
                Err(error @ NotAccepted::TimestampsExhausted) => {
                    error!(error = &error as &dyn std::error::Error, "Abgleich");
                    return Err(Fault::Internal.into());
                }
            }
        }
        let mut answers = Vec::new();
        if !confirmed.is_empty() {
            answers.push(Answer::Confirmed(confirmed));
        }
        if !refusals.is_empty() {
            answers.push(Answer::Refused(refusals));
        }
        Ok(answers)
    }

    /// Sendet alles Bestätigte der Reihe nach, dazu Antworten und Lebenszeichen.
    async fn send_all(
        &self,
        mut sink: SplitSink<WebSocket, Message>,
        mut answers: mpsc::Receiver<Answer>,
    ) {
        let result = self.send_until_end(&mut sink, &mut answers).await;
        let Err(end) = result;
        if let End::Fault(fault) = end {
            let _ = send(&mut sink, &ServerMessage::Fault(fault)).await;
        }
        let _ = timeout(SETUP_TIMEOUT, sink.close()).await;
    }

    async fn send_until_end(
        &self,
        sink: &mut SplitSink<WebSocket, Message>,
        answers: &mut mpsc::Receiver<Answer>,
    ) -> Result<Infallible, End> {
        let mut news = self.state.sync.news.subscribe();
        let mut returned = self.state.copier.returned();
        let mut sign_ins = self.state.sync.sign_ins.subscribe();
        let mut ping = interval(PING_EVERY);
        ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut person = self.signed_in.person;
        let mut progress = Progress {
            sent: self.device.sent,
            withheld: self.device.withheld.clone(),
            checked: None,
            hidden_bookings: None,
            asked: HashSet::new(),
            last_refusal: self.state.store.last_refusal().await?,
        };
        loop {
            self.catch_up(sink, person, &mut progress).await?;
            self.send_new_refusals(sink, &mut progress).await?;
            tokio::select! {
                changed = news.changed() => changed.map_err(|_| End::Gone)?,
                changed = returned.changed() => {
                    changed.map_err(|_| End::Gone)?;
                    // Server 2 kann dabei auch eine Sperre gebracht haben.
                    person = self.signed_in.reload(self.state).await?.person;
                }
                changed = sign_ins.changed() => {
                    changed.map_err(|_| End::Gone)?;
                    person = self.signed_in.reload(self.state).await?.person;
                }
                answer = answers.recv() => match answer.ok_or(End::Gone)? {
                    Answer::Fault(fault) => return Err(fault.into()),
                    Answer::Refused(refusals) => {
                        send(sink, &ServerMessage::Refused(refusals)).await?;
                    }
                    Answer::Confirmed(numbers) => {
                        // Alles andere kommt ohnehin der Reihe nach.
                        let is_again = |number: &u64| {
                            let is_known = *number <= self.device.sent
                                || progress.withheld.contains(number);
                            *number <= progress.sent && is_known
                        };
                        let numbers = numbers.into_iter().filter(is_again).collect();
                        self.send_places(sink, numbers, &progress.withheld).await?;
                    }
                    Answer::Asked(entries) => {
                        self.answer_asked(sink, entries, &mut progress).await?;
                    }
                },
                _ = ping.tick() => {
                    // Wer abgemeldet wurde, bekommt auch nichts Neues mehr.
                    person = self.signed_in.reload(self.state).await?.person;
                    send_raw(sink, Message::Ping(Vec::new().into())).await?;
                }
            }
        }
    }

    /// Nennt die Ablehnungen, die es schon gibt, und merkt sich den Rest für
    /// [`Session::send_new_refusals`].
    async fn answer_asked(
        &self,
        sink: &mut SplitSink<WebSocket, Message>,
        entries: Vec<EntryDigest>,
        progress: &mut Progress,
    ) -> Result<(), End> {
        let mut refused = Vec::new();
        for entry in entries {
            match self.state.store.refusal_of(entry.to_bytes()).await? {
                Some(refusal) => refused.push((entry, refusal)),
                None => {
                    progress.asked.insert(entry);
                }
            }
        }
        if progress.asked.len() > limits::ASKED {
            return Err(Fault::BadMessage.into());
        }
        self.send_refusals(sink, refused).await
    }

    /// Sagt dem Gerät, wenn der Server inzwischen etwas abgelehnt hat, wonach es
    /// gefragt hatte.
    async fn send_new_refusals(
        &self,
        sink: &mut SplitSink<WebSocket, Message>,
        progress: &mut Progress,
    ) -> Result<(), End> {
        let store = &self.state.store;
        let (new, last) = store.refusals_after(progress.last_refusal).await?;
        progress.last_refusal = last;
        let mut refused = Vec::new();
        for (entry, refusal) in new {
            let entry = EntryDigest::from_bytes(entry);
            if progress.asked.remove(&entry) {
                refused.push((entry, refusal));
            }
        }
        self.send_refusals(sink, refused).await
    }

    async fn send_refusals(
        &self,
        sink: &mut SplitSink<WebSocket, Message>,
        refused: Vec<(EntryDigest, Refusal)>,
    ) -> Result<(), End> {
        let key = server_key(self.state).await?;
        for refused in refused.chunks(LOAD_AT_ONCE as usize) {
            let receipts = refused.iter().map(|(entry, refusal)| {
                RefusalReceipt::of_digest(key, Standing::Final, *entry, *refusal)
            });
            send(sink, &ServerMessage::Refused(receipts.collect())).await?;
        }
        Ok(())
    }

    /// Bringt das Gerät auf den Stand, den die Person jetzt sehen darf.
    async fn catch_up(
        &self,
        sink: &mut SplitSink<WebSocket, Message>,
        person: Person,
        progress: &mut Progress,
    ) -> Result<(), End> {
        let store = &self.state.store;
        let access = self.state.sync.file_access(store).await?;
        let is_checked = progress.checked.as_ref().is_some_and(|(before, checked)| {
            *checked == person && before.hides_the_same(&access, person)
        });
        if !is_checked {
            let hidden = access.hidden_from(person);
            if !hidden.is_empty() && !self.device.understands_withheld {
                return Err(Fault::Version.into());
            }
            // Was das Gerät noch nicht hat, kommt unten der Reihe nach. Hat es eine
            // andere Reihenfolge, klärt das erst Server 1.
            let known_hidden: BTreeSet<u64> = hidden
                .range(..=progress.sent)
                .copied()
                .filter(|_| self.device.is_known || self.state.provisional_after.is_none())
                .collect();
            let changed: Vec<u64> = known_hidden
                .symmetric_difference(&progress.withheld)
                .copied()
                .collect();
            // Verschwindet ein Projekt, soll sein Material keinen Moment lang frei
            // aussehen, auch wenn die Verbindung gleich danach abreißt.
            if changed.iter().any(|number| hidden.contains(number)) {
                self.send_hidden_bookings(sink, &access, person, progress)
                    .await?;
            }
            progress.withheld = hidden;
            self.send_places(sink, changed, &progress.withheld).await?;
            progress.checked = Some((access.clone(), person));
        }
        // Zu neueren Bestätigungen fehlt noch, wer sie sehen darf. Dafür gibt es
        // eine neue Meldung.
        while progress.sent < access.newest() {
            let mut confirmations = store
                .confirmations_after(progress.sent, LOAD_AT_ONCE)
                .await?;
            confirmations.retain(|confirmation| confirmation.place.number <= access.newest());
            let Some(last) = confirmations.last() else {
                break;
            };
            let sent = last.place.number;
            self.send_all_of(sink, confirmations, &progress.withheld)
                .await?;
            progress.sent = sent;
        }
        // Kommt ein Projekt dazu, zählt es so lieber kurz doppelt als gar nicht.
        self.send_hidden_bookings(sink, &access, person, progress)
            .await
    }

    /// Sagt dem Gerät, welches Material verborgene Projekte brauchen, wenn es das
    /// auf dieser Verbindung noch nicht weiß.
    async fn send_hidden_bookings(
        &self,
        sink: &mut SplitSink<WebSocket, Message>,
        access: &FileAccess,
        person: Person,
        progress: &mut Progress,
    ) -> Result<(), End> {
        if !self.device.understands_hidden_bookings {
            return Ok(());
        }
        let all = access.hidden_bookings(person);
        if progress.hidden_bookings.as_ref() == Some(&all) {
            return Ok(());
        }
        let mut rest = all.as_slice();
        loop {
            let (now, later) = rest.split_at(rest.len().min(limits::HIDDEN_BOOKINGS));
            rest = later;
            let message = ServerMessage::HiddenBookings {
                bookings: now.to_vec(),
                has_more: !later.is_empty(),
            };
            send(sink, &message).await?;
            if later.is_empty() {
                break;
            }
        }
        progress.hidden_bookings = Some(all);
        Ok(())
    }

    async fn send_places(
        &self,
        sink: &mut SplitSink<WebSocket, Message>,
        numbers: Vec<u64>,
        withheld: &BTreeSet<u64>,
    ) -> Result<(), End> {
        for numbers in numbers.chunks(LOAD_AT_ONCE as usize) {
            let numbers = numbers.iter().copied();
            let confirmations = self.state.store.confirmations_at(numbers).await?;
            self.send_all_of(sink, confirmations, withheld).await?;
        }
        Ok(())
    }

    /// Sendet diese Bestätigungen in ihrer Reihenfolge. Von allen in `withheld`
    /// erfährt das Gerät nur den Platz.
    async fn send_all_of(
        &self,
        sink: &mut SplitSink<WebSocket, Message>,
        confirmations: Vec<Confirmation>,
        withheld: &BTreeSet<u64>,
    ) -> Result<(), End> {
        let key = server_key(self.state).await?;
        let mut receipts = Vec::new();
        let mut size = 0;
        let mut places = Vec::new();
        for confirmation in confirmations {
            let number = confirmation.place.number;
            let is_provisional = self
                .state
                .provisional_after
                .is_some_and(|start| number > start);
            let author = confirmation.accepted.entry.timestamp().device();
            if is_provisional && author == self.device.key.id() {
                // Auf seine eigenen Einträge wartet das Gerät.
            } else if is_provisional && withheld.contains(&number) {
                // Der Platz ist auch nur vorläufig. Davon erfährt es nichts.
                continue;
            } else if withheld.contains(&number) {
                send_receipts(sink, &mut receipts).await?;
                size = 0;
                places.push(Withheld::new(key, &confirmation));
                continue;
            }
            send_withheld(sink, &mut places).await?;
            let receipt = Receipt {
                standing: if is_provisional {
                    Standing::Provisional
                } else {
                    Standing::Final
                },
                confirmation,
            };
            size += receipt.json_size();
            receipts.push(receipt);
            if size >= limits::BATCH {
                send_receipts(sink, &mut receipts).await?;
                size = 0;
            }
        }
        send_receipts(sink, &mut receipts).await?;
        send_withheld(sink, &mut places).await
    }
}

/// Was das Gerät auf dieser Verbindung schon hat.
struct Progress {
    /// Bis zu dieser Nummer hat es zu jedem Platz einen Eintrag oder [`Withheld`].
    sent: u64,
    /// Plätze, deren Inhalt es nicht hat oder nicht bekommen darf.
    withheld: BTreeSet<u64>,
    /// Wofür `withheld` berechnet ist.
    checked: Option<(FileAccess, Person)>,
    /// Was das Gerät über Material in verborgenen Projekten zuletzt bekam.
    hidden_bookings: Option<Vec<HiddenBooking>>,
    /// Fremde Änderungen, nach denen es gefragt hat und über die der Server noch
    /// nichts weiß.
    asked: HashSet<EntryDigest>,
    /// Alle Ablehnungen bis zu dieser Nummer sind mit `asked` verglichen.
    last_refusal: i64,
}

async fn send_receipts(
    sink: &mut SplitSink<WebSocket, Message>,
    receipts: &mut Vec<Receipt>,
) -> Result<(), End> {
    if receipts.is_empty() {
        return Ok(());
    }
    let message = ServerMessage::Confirmed(std::mem::take(receipts));
    send(sink, &message).await
}

async fn send_withheld(
    sink: &mut SplitSink<WebSocket, Message>,
    places: &mut Vec<Withheld>,
) -> Result<(), End> {
    if places.is_empty() {
        return Ok(());
    }
    let message = ServerMessage::Withheld(std::mem::take(places));
    send(sink, &message).await
}

/// Liest bis zum Ende, ohne etwas davon zu beachten.
///
/// Legt der Server auf, solange noch etwas vom Gerät ankommt, verwirft dessen
/// System unter Umständen auch die letzte Nachricht mit dem Grund.
async fn drain(stream: &mut (impl StreamExt<Item = Result<Message, axum::Error>> + Unpin)) {
    while let Some(Ok(_)) = stream.next().await {}
}

async fn send(
    sink: &mut (impl SinkExt<Message> + Unpin),
    message: &ServerMessage,
) -> Result<(), End> {
    send_raw(sink, Message::text(message.to_json())).await
}

async fn send_raw(sink: &mut (impl SinkExt<Message> + Unpin), message: Message) -> Result<(), End> {
    timeout(SEND_TIMEOUT, sink.send(message))
        .await
        .map_err(|_| End::Gone)?
        .map_err(|_| End::Gone)
}

/// Wartet auf die nächste Nachricht. Auch jedes Lebenszeichen beginnt die Frist
/// von vorn.
async fn receive(
    stream: &mut (impl StreamExt<Item = Result<Message, axum::Error>> + Unpin),
) -> Result<ClientMessage, End> {
    loop {
        let next = timeout(SILENCE_TIMEOUT, stream.next())
            .await
            .map_err(|_| End::Gone)?;
        match next {
            Some(Ok(Message::Text(text))) => {
                return ClientMessage::from_json(&text).map_err(|_| Fault::BadMessage.into());
            }
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
            Some(Ok(Message::Binary(_))) => return Err(Fault::BadMessage.into()),
            Some(Ok(Message::Close(_)) | Err(_)) | None => return Err(End::Gone),
        }
    }
}
