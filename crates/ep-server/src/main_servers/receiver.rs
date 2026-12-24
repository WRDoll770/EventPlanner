//! Server 2 nimmt die Kopie von Server 1 entgegen.

use std::{
    collections::HashMap,
    convert::Infallible,
    io::{Read, Seek, SeekFrom},
    sync::Arc,
    time::Duration,
};

use axum::{
    extract::{
        State, WebSocketUpgrade,
        ws::{Message, WebSocket, rejection::WebSocketUpgradeRejection},
    },
    response::Response,
};
use ep_core::{Entry, Role, ServerList, SignedServerList};
use ep_store::{ContentHash, FileStore, FileStoreError, Store, StoreError, TableCopy, Upload};
use ep_sync::{
    DataState, EntryDigest, LastKnown, PublicKey, Receipt, RefusalReceipt, SecretKey, Standing,
    accept_lists, choose_version, limits,
    peer::{
        CodeProof, FileHash, FileInfo, FirstMessage, Hex, PART, Part, PeerFault, PeerHandshake,
        Row, SUPPORTED_VERSIONS, SecondMessage, Side,
    },
};
use futures_util::{
    SinkExt, StreamExt,
    stream::{SplitSink, SplitStream},
};
use tokio::{
    sync::{Mutex, MutexGuard, mpsc, watch},
    task::JoinHandle,
    time::{MissedTickBehavior, interval, sleep, timeout},
};
use tracing::{debug, error, info, warn};

use super::{UPLOADS, deputy::Deputy, interim::Interim, seal::Opener};
use crate::{
    auth::{CopyError, random_bytes},
    error::ApiError,
    server::AppState,
    sync::server_key,
};

const SETUP_TIMEOUT: Duration = Duration::from_secs(30);
const PING_EVERY: Duration = Duration::from_secs(20);
const SILENCE_TIMEOUT: Duration = Duration::from_secs(50);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(3);
const SEND_TIMEOUT: Duration = Duration::from_secs(60);
const LOOK_FOR_SIGN_INS_EVERY: Duration = Duration::from_secs(1);
/// So viele frühere Bestätigungen lädt der Server höchstens auf einmal.
const RETURN_AT_ONCE: u32 = 100;

/// Sorgt dafür, dass immer nur die neueste Verbindung von Server 1 schreibt.
///
/// Sonst könnten Reste einer abgebrochenen einen neueren Stand überschreiben.
pub struct Receiving {
    newest: watch::Sender<u64>,
    writing: Mutex<()>,
    /// Hat, wer gerade Dateien speichert. Eine neue Verbindung wartet darauf,
    /// bis von der vorigen alles auf dem Laufwerk liegt.
    storing_files: Mutex<()>,
    /// Der Zwischenstand, solange dieser Server für Server 1 einspringt.
    pub(super) interim: watch::Sender<Option<Arc<Interim>>>,
    /// Überträgt Server 1 gerade?
    pub(super) is_connected: watch::Sender<bool>,
    /// Diesen Stand der Konten hat Server 1 auf der laufenden Verbindung geschickt.
    pub(super) rows: watch::Sender<i64>,
}

impl Receiving {
    pub fn new() -> Self {
        Self {
            newest: watch::Sender::new(0),
            writing: Mutex::default(),
            storing_files: Mutex::default(),
            interim: watch::Sender::default(),
            is_connected: watch::Sender::default(),
            rows: watch::Sender::default(),
        }
    }

    /// Beendet alle älteren Verbindungen.
    fn begin(&self) -> u64 {
        let mut number = 0;
        self.newest.send_modify(|newest| {
            *newest += 1;
            number = *newest;
        });
        self.is_connected.send_replace(false);
        self.rows.send_replace(0);
        number
    }

    /// Beendet alle Verbindungen. Solange der Wert lebt, speichert auch keine neue
    /// etwas.
    pub(super) async fn stop(&self) -> MutexGuard<'_, ()> {
        self.begin();
        self.writing.lock().await
    }
}

pub async fn connect(
    State(state): State<AppState>,
    upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Result<Response, ApiError> {
    let upgrade = upgrade.map_err(|_| ApiError::NeedsWebSocket)?;
    Ok(upgrade
        .max_message_size(limits::MESSAGE)
        .max_frame_size(limits::MESSAGE)
        .on_upgrade(async move |mut socket| {
            let end = match timeout(SETUP_TIMEOUT, shake_hands(&state, &mut socket)).await {
                Ok(Ok(Some(session))) => {
                    let (mut sink, mut stream) = socket.split();
                    let end = session.run(&mut sink, &mut stream).await;
                    say_goodbye(&mut sink, &mut stream, &end).await;
                    // War es nur, um die neue Serverliste zu bringen, ist das hier jetzt
                    // Server 1 und überträgt ab sofort selbst.
                    state.copier.wake();
                    return;
                }
                Ok(Ok(None)) => End::Gone,
                Ok(Err(end)) => end,
                Err(_) => End::Gone,
            };
            let (mut sink, mut stream) = socket.split();
            say_goodbye(&mut sink, &mut stream, &end).await;
        }))
}

/// Warum eine Verbindung endet.
#[derive(Debug)]
enum End {
    Gone,
    /// Server 1 erfährt noch den Grund.
    Fault(PeerFault),
}

impl From<PeerFault> for End {
    fn from(fault: PeerFault) -> Self {
        Self::Fault(fault)
    }
}

impl From<StoreError> for End {
    fn from(error: StoreError) -> Self {
        error!(
            error = &error as &dyn std::error::Error,
            "Kopie von Server 1"
        );
        Self::Fault(PeerFault::Internal)
    }
}

impl From<CopyError> for End {
    fn from(error: CopyError) -> Self {
        match error {
            CopyError::Store(error) => error.into(),
            CopyError::Key(error) => {
                error!(
                    error = &error as &dyn std::error::Error,
                    "Der Schlüssel zum Client-Secret lässt sich nicht speichern"
                );
                Self::Fault(PeerFault::Internal)
            }
        }
    }
}

impl From<FileStoreError> for End {
    fn from(error: FileStoreError) -> Self {
        error!(
            error = &error as &dyn std::error::Error,
            "Dateien von Server 1"
        );
        Self::Fault(PeerFault::Internal)
    }
}

/// Prüft, wer sich verbindet. `None`, wenn die Verbindung damit fertig ist, weil
/// sie nur zum Verbinden der Server da war.
async fn shake_hands<'a>(
    state: &'a AppState,
    socket: &mut WebSocket,
) -> Result<Option<Session<'a>>, End> {
    let FirstMessage::Hello {
        versions,
        schema,
        server: first,
        nonce,
    } = receive_message(socket).await?
    else {
        return Err(PeerFault::BadMessage.into());
    };
    let version = choose_version(SUPPORTED_VERSIONS, &versions).ok_or(PeerFault::Version)?;
    if schema != Store::SCHEMA_VERSION {
        return Err(PeerFault::Version.into());
    }
    let key = server_key(state).await?;
    let opener = Opener::generate();
    let handshake = PeerHandshake {
        offered: versions,
        version,
        schema,
        first,
        first_nonce: nonce.0,
        second: key.public(),
        second_nonce: random_bytes(),
        sealing_key: opener.sealing_key(),
    };
    let welcome = SecondMessage::Welcome {
        version,
        server: handshake.second,
        nonce: Hex(handshake.second_nonce),
        sealing_key: handshake.sealing_key.clone(),
        signature: handshake.sign(Side::Second, key),
    };
    send(socket, &welcome).await?;
    let FirstMessage::Proof { signature, code } = receive_message(socket).await? else {
        return Err(PeerFault::BadMessage.into());
    };
    handshake
        .verify(Side::First, &signature)
        .map_err(|_| PeerFault::BadSignature)?;
    if let Some(code) = code {
        become_second(state, key, &handshake, &code, socket).await?;
        return Ok(None);
    }

    // Auch Server 2 darf sich melden, denn vielleicht ist er inzwischen Server 1.
    let lists = state.store.server_lists().await?;
    let knows = |signed: &SignedServerList| knows_both(&signed.list, first, key.public());
    if !lists.last().is_some_and(knows) {
        if lists.iter().any(knows) {
            // Ein Admin hat einen von beiden getrennt. Mehr als die Listen, die das
            // belegen, bekommt der andere nicht.
            let ready = SecondMessage::Ready {
                code: None,
                lists,
                last: None,
                data_state: None,
            };
            send(socket, &ready).await?;
            return Err(PeerFault::UnknownServer.into());
        }
        warn!("Ein fremder Server wollte sich verbinden und wurde abgelehnt");
        return Err(PeerFault::UnknownServer.into());
    }
    let (interim_stored, interim_answers) = mpsc::channel(1);
    let mut session = Session {
        state,
        number: state.receiving.begin(),
        first,
        own: key.public(),
        opener,
        lists: Vec::new(),
        last: None,
        newest: 0,
        returned: None,
        stage: watch::Sender::new(Stage::Connecting),
        interim_stored,
        interim_answers: Some(interim_answers),
    };
    let turn = session.turn().await?;
    let lists = state.store.server_lists().await?;
    let last = state
        .store
        .last_confirmation()
        .await?
        .map(|last| LastKnown {
            place: last.place,
            signature: last.server_signature,
        });
    let data_state = state.store.data_state().await?;
    drop(turn);
    let ready = SecondMessage::Ready {
        code: None,
        lists: lists.clone(),
        last: last.clone(),
        data_state,
    };
    send(socket, &ready).await?;
    session.lists = lists;
    session.last = last;
    Ok(Some(session))
}

fn knows_both(list: &ServerList, one: PublicKey, other: PublicKey) -> bool {
    list.role_of(one.into()).is_some() && list.role_of(other.into()).is_some()
}

/// Ordnet diesen neuen Server dem anderen unter.
async fn become_second(
    state: &AppState,
    key: &SecretKey,
    handshake: &PeerHandshake,
    proof: &CodeProof,
    socket: &mut WebSocket,
) -> Result<(), End> {
    // Vor dem Code prüfen: Nach der Einrichtung gibt es keinen gültigen mehr.
    // Verbindlich ist die zweite Prüfung beim Speichern.
    if state.store.initial_setup().await?.local_admin().is_some() {
        return Err(PeerFault::AlreadySetUp.into());
    }
    let secret = state.joining.secret();
    let codes = [
        Some(state.auth.setup_code().as_bytes()),
        // Damit weist sich nur der Server aus, den dieser hier selbst gefragt hat.
        secret.as_ref().map(<[u8; 32]>::as_slice),
    ];
    let is_known = |code: &&[u8]| handshake.verify_code(Side::First, code, proof);
    let code = codes.into_iter().flatten().find(is_known);
    let code = code.ok_or(PeerFault::WrongCode)?;
    let ready = SecondMessage::Ready {
        code: Some(handshake.prove_code(Side::Second, code)),
        lists: Vec::new(),
        last: None,
        data_state: None,
    };
    send(socket, &ready).await?;
    let FirstMessage::Lists { lists } = receive_message(socket).await? else {
        return Err(PeerFault::BadMessage.into());
    };
    let newest = accept_lists(None, &lists).map_err(|_| PeerFault::BadSignature)?;
    let newest = newest.ok_or(PeerFault::BadMessage)?;
    if newest.first().key != handshake.first.into()
        || newest.role_of(key.public().into()) != Some(Role::Second)
    {
        return Err(PeerFault::UnknownServer.into());
    }
    if !state.store.become_second(&lists).await? {
        return Err(PeerFault::AlreadySetUp.into());
    }
    state.copier.roles_changed();
    info!("Dieser Server ist jetzt Server 2. Eine eigene Einrichtung gibt es nicht mehr");
    send(socket, &SecondMessage::ListsStored).await
}

/// Eine Verbindung, auf der sich Server 1 ausgewiesen hat.
struct Session<'a> {
    state: &'a AppState,
    number: u64,
    first: PublicKey,
    own: PublicKey,
    /// Öffnet, was Server 1 für diese Verbindung verschlüsselt hat.
    opener: Opener,
    /// Alle bekannten Serverlisten. Sie sagen, wer eine ältere Bestätigung
    /// unterschrieben haben muss.
    lists: Vec<SignedServerList>,
    last: Option<LastKnown>,
    /// Bis zu dieser Nummer kommt sicher noch etwas von Server 1. Vorher steht
    /// nicht fest, was ihm fehlt.
    newest: u64,
    /// An Server 1 zurückgeschickt, aber noch ohne Antwort.
    returned: Option<HashMap<EntryDigest, Entry>>,
    stage: watch::Sender<Stage>,
    /// Reicht seine Antworten auf den Zwischenstand weiter.
    interim_stored: mpsc::Sender<(u64, i64)>,
    interim_answers: Option<mpsc::Receiver<(u64, i64)>>,
}

/// Wie weit eine Verbindung ist.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Stage {
    /// Server 1 erwartet nur Antworten zu den Serverlisten.
    Connecting,
    /// Server 1 überträgt.
    Transferring,
    /// Hier ist alles von Server 1 und bei ihm alles Frühere angekommen. Erst jetzt
    /// bekommt er den Zwischenstand, denn der baut darauf auf.
    CaughtUp,
}

/// Was an Server 1 geht.
enum Answer {
    Message(Box<SecondMessage>),
    Part(Part),
}

impl From<SecondMessage> for Answer {
    fn from(message: SecondMessage) -> Self {
        Self::Message(Box::new(message))
    }
}

/// Was zu einer Datei ankommt.
enum FileJob {
    Start(FileInfo),
    Part(Part),
}

impl Session<'_> {
    /// Wartet, bis keine ältere Verbindung mehr schreibt.
    async fn turn(&self) -> Result<MutexGuard<'_, ()>, End> {
        let guard = self.state.receiving.writing.lock().await;
        if *self.state.receiving.newest.borrow() == self.number {
            Ok(guard)
        } else {
            Err(End::Gone)
        }
    }

    async fn run(
        mut self,
        sink: &mut SplitSink<WebSocket, Message>,
        stream: &mut SplitStream<WebSocket>,
    ) -> End {
        let receiving = Arc::clone(&self.state.receiving);
        let number = self.number;
        let store = self.state.store.clone();
        let (answers, waiting) = mpsc::channel(16);
        // Dateien bekommen eine eigene Aufgabe. Das Prüfen einer großen dauert
        // Minuten, und Änderungen sollen trotzdem sofort ankommen.
        let (jobs, file_jobs) = mpsc::channel(4);
        let mut storing = spawn_storing(
            Arc::clone(&receiving),
            self.state.copier.files.clone(),
            file_jobs,
            answers.clone(),
            {
                let store = store.clone();
                async move { store.closed().await }
            },
        );
        let mut newest = receiving.newest.subscribe();
        let returning = return_interim(
            Arc::clone(&self.state.deputy),
            Arc::clone(&receiving),
            self.stage.subscribe(),
            self.interim_answers
                .take()
                .expect("eine Sitzung läuft nur einmal"),
            answers.clone(),
        );
        let result = tokio::select! {
            result = self.receive_all(stream, &answers, jobs) => result,
            // Ein Fehler hier heißt, dass die Aufgabe abgestürzt ist.
            result = &mut storing => result.unwrap_or(Err(PeerFault::Internal.into())),
            result = send_all(sink, waiting) => result,
            result = returning => result,
            _ = newest.wait_for(|newest| *newest != number) => Err(End::Gone),
            () = store.closed() => Err(End::Gone),
        };
        receiving.newest.send_if_modified(|newest| {
            if *newest == number {
                receiving.is_connected.send_replace(false);
                receiving.rows.send_replace(0);
            }
            false
        });
        debug!("Server 1 ist getrennt");
        let Err(end) = result;
        end
    }

    async fn receive_all(
        &mut self,
        stream: &mut SplitStream<WebSocket>,
        answers: &mpsc::Sender<Answer>,
        jobs: mpsc::Sender<FileJob>,
    ) -> Result<Infallible, End> {
        let answer = async |message: SecondMessage| {
            answers.send(message.into()).await.map_err(|_| End::Gone)
        };
        let mut tables: Vec<TableCopy> = Vec::new();
        // Vor `Begin` steht nicht fest, ab wo es weitergeht.
        let mut known = None;
        loop {
            let message = match receive(stream).await? {
                Frame::Message(message) => *message,
                Frame::Part(part) => {
                    jobs.send(FileJob::Part(part))
                        .await
                        .map_err(|_| End::Gone)?;
                    continue;
                }
            };
            match (message, &mut known) {
                (FirstMessage::Lists { lists }, None) => {
                    self.add_lists(lists).await?;
                    answer(SecondMessage::ListsStored).await?;
                }
                (
                    FirstMessage::Begin {
                        resumed,
                        data_state,
                    },
                    None,
                ) => {
                    let start = self.begin(resumed, data_state).await?;
                    known = Some(start);
                    self.stage.send_replace(Stage::Transferring);
                    self.return_former(start, answers).await?;
                }
                (FirstMessage::Rows { table, rows }, Some(_)) => {
                    let rows = rows.into_iter().map(|Row(cells)| cells);
                    match tables.last_mut() {
                        Some(last) if last.table == table => last.rows.extend(rows),
                        _ => tables.push(TableCopy {
                            table,
                            rows: rows.collect(),
                        }),
                    }
                }
                (FirstMessage::RowsComplete { revision, oidc_key }, Some(_)) => {
                    let oidc_key = self.open_key(oidc_key)?;
                    let turn = self.turn().await?;
                    let tables = std::mem::take(&mut tables);
                    let oidc = &self.state.copier.oidc;
                    oidc.replace_with_copy(&tables, oidc_key.as_ref()).await?;
                    self.state.sync.shares_changed().await;
                    self.state.receiving.rows.send_replace(revision);
                    drop(turn);
                    answer(SecondMessage::RowsStored { revision }).await?;
                }
                (FirstMessage::Confirmed { receipts }, Some(known)) => {
                    *known = self.confirmed(receipts, *known).await?;
                    answer(SecondMessage::Stored { number: *known }).await?;
                    self.return_former(*known, answers).await?;
                }
                (FirstMessage::ReturnsChecked { refusals, newest }, Some(known)) => {
                    self.returns_checked(refusals, newest).await?;
                    self.return_former(*known, answers).await?;
                }
                (FirstMessage::InterimStored { newest, revision }, Some(_)) => {
                    // Mehr als eine offene Gruppe gibt es nie.
                    let stored = self.interim_stored.try_send((newest, revision));
                    stored.map_err(|_| PeerFault::BadMessage)?;
                }
                (FirstMessage::Files { files }, Some(_)) => {
                    let files = self.missing(files).await?;
                    answer(SecondMessage::FilesMissing { files }).await?;
                }
                (FirstMessage::FileStart { file }, Some(_)) => {
                    let start = jobs.send(FileJob::Start(file)).await;
                    start.map_err(|_| End::Gone)?;
                }
                (FirstMessage::FilesWanted { hashes }, Some(_)) => {
                    let files = self.present(hashes).await?;
                    answer(SecondMessage::FilesFound { files }).await?;
                }
                (FirstMessage::PartWanted { hash, offset }, Some(_)) => {
                    let part = self.part(hash, offset).await?;
                    let part =
                        part.map_or(SecondMessage::PartMissing { hash }.into(), Answer::Part);
                    answers.send(part).await.map_err(|_| End::Gone)?;
                }
                _ => return Err(PeerFault::BadMessage.into()),
            }
        }
    }

    fn open_key(&self, sealed: Option<Hex<Vec<u8>>>) -> Result<Option<[u8; 32]>, End> {
        let Some(Hex(sealed)) = sealed else {
            return Ok(None);
        };
        let key = self.opener.open(&sealed).ok_or(PeerFault::BadMessage)?;
        let key = key.try_into().map_err(|_| PeerFault::BadMessage)?;
        Ok(Some(key))
    }

    async fn add_lists(&mut self, new: Vec<SignedServerList>) -> Result<(), End> {
        let current = self.lists.last().map(|signed| &signed.list);
        let newest = accept_lists(current, &new).map_err(|error| {
            warn!(
                error = &error as &dyn std::error::Error,
                "Server 1 schickt eine Serverliste, die nicht passt"
            );
            PeerFault::BadSignature
        })?;
        let newest = newest.ok_or(PeerFault::BadMessage)?;
        // Dieser Server darf darin fehlen: Dann hat ihn ein Admin getrennt.
        if newest.role_of(self.first.into()).is_none() {
            return Err(PeerFault::UnknownServer.into());
        }
        let term = current.map(|list| list.term());
        let turn = self.turn().await?;
        let store = &self.state.store;
        // Dieser Server fragt auch selbst bei Server 1 nach und war vielleicht schneller.
        // Dann hat er schon, was er hier bekommt.
        if !store.add_server_lists(term, &new).await?
            && store.server_list().await?.as_ref() != Some(&newest)
        {
            return Err(End::Gone);
        }
        drop(turn);
        self.lists.extend(new);
        self.state.copier.roles_changed();
        Ok(())
    }

    /// Liefert die Nummer, nach der es weitergeht.
    async fn begin(&mut self, resumed: bool, data_state: DataState) -> Result<u64, End> {
        // Nur Server 1 darf übertragen, und nur an Server 2.
        let list = self.lists.last().map(|signed| &signed.list);
        let may_transfer = list.is_some_and(|list| {
            list.role_of(self.first.into()) == Some(Role::First)
                && list.role_of(self.own.into()) == Some(Role::Second)
        });
        if !may_transfer {
            return Err(PeerFault::UnknownServer.into());
        }
        self.newest = data_state.newest;
        let store = &self.state.store;
        let _turn = self.turn().await?;
        self.state.receiving.is_connected.send_replace(true);
        info!("Server 1 ist verbunden");
        if resumed {
            if store.data_state().await? != Some(data_state.id) {
                store.follow_data_state(data_state.id).await?;
            }
            return Ok(self.last.as_ref().map_or(0, |last| last.place.number));
        }
        // Server 1 hat ein Backup eingespielt. Was er nicht mehr kennt, bekommt er
        // von hier zurück.
        warn!("Server 1 kennt den Stand dieser Kopie nicht. Sie beginnt von vorn");
        store.start_over(Some(data_state.id)).await?;
        Ok(0)
    }

    /// Schickt Server 1 die nächsten Einträge, die ihm seit dem Einspielen eines
    /// Backups fehlen, sobald hier alles von ihm angekommen ist.
    async fn return_former(
        &mut self,
        known: u64,
        answers: &mpsc::Sender<Answer>,
    ) -> Result<(), End> {
        if self.returned.is_some() || known < self.newest {
            return Ok(());
        }
        let former = self.state.store.former_confirmations(RETURN_AT_ONCE);
        let mut returned = HashMap::new();
        let mut receipts = Vec::new();
        let mut size = 0;
        for confirmation in former.await? {
            let original = confirmation.accepted.original();
            let receipt = Receipt {
                standing: Standing::Final,
                confirmation,
            };
            size += receipt.json_size();
            returned.insert(EntryDigest::of(&original), original);
            receipts.push(receipt);
            if size >= limits::BATCH {
                break;
            }
        }
        if receipts.is_empty() {
            self.stage.send_replace(Stage::CaughtUp);
            return Ok(());
        }
        self.returned = Some(returned);
        let message = SecondMessage::Returned { receipts };
        answers.send(message.into()).await.map_err(|_| End::Gone)
    }

    async fn returns_checked(
        &mut self,
        refusals: Vec<RefusalReceipt>,
        newest: u64,
    ) -> Result<(), End> {
        let returned = self.returned.take().ok_or(PeerFault::BadMessage)?;
        self.newest = newest;
        let _turn = self.turn().await?;
        for refusal in refusals {
            refusal
                .verify(self.first)
                .map_err(|_| PeerFault::BadSignature)?;
            let entry = returned.get(&refusal.entry).ok_or(PeerFault::BadMessage)?;
            let store = &self.state.store;
            store.refuse(entry, refusal.refusal).await?;
        }
        Ok(())
    }

    /// Prüft und speichert Bestätigungen und liefert die Nummer der letzten.
    async fn confirmed(&self, receipts: Vec<Receipt>, mut known: u64) -> Result<u64, End> {
        let mut confirmations = Vec::with_capacity(receipts.len());
        for receipt in receipts {
            let place = receipt.confirmation.place;
            let signer = self
                .lists
                .iter()
                .find(|signed| signed.list.term() == place.term)
                .and_then(|signed| PublicKey::from_bytes(&signed.list.first().key.0))
                .ok_or(PeerFault::BadMessage)?;
            receipt
                .verify(signer)
                .map_err(|_| PeerFault::BadSignature)?;
            // Eine Lücke fiele später niemandem mehr auf.
            if receipt.standing != Standing::Final || place.number != known + 1 {
                return Err(PeerFault::BadMessage.into());
            }
            known = place.number;
            confirmations.push(receipt.confirmation);
        }
        let _turn = self.turn().await?;
        self.state.store.confirm(&confirmations).await?;
        Ok(known)
    }

    /// Welche dieser Inhalte gibt es hier?
    async fn present(&self, wanted: Vec<FileHash>) -> Result<Vec<FileInfo>, End> {
        let files = self.state.copier.files.clone();
        blocking(move || {
            let mut present = Vec::new();
            for hash in wanted {
                if let Some(stored) = files.find(hash.0)? {
                    let size = stored.size();
                    present.push(FileInfo { hash, size });
                }
            }
            Ok(present)
        })
        .await
    }

    async fn part(&self, hash: FileHash, offset: u64) -> Result<Option<Part>, End> {
        let files = self.state.copier.files.clone();
        let read = blocking(move || Ok(read_part(&files, hash.0, offset)));
        // Eine unlesbare Datei darf die Kopie nicht aufhalten.
        Ok(read.await?.unwrap_or_else(|error| {
            error!(
                error = &error as &dyn std::error::Error,
                hash = %hash.0,
                "Eine Datei für Server 1 ist nicht lesbar"
            );
            None
        }))
    }

    async fn missing(&self, offered: Vec<FileInfo>) -> Result<Vec<FileInfo>, End> {
        let files = self.state.copier.files.clone();
        blocking(move || {
            let mut missing = Vec::new();
            for file in offered {
                if files.find(file.hash.0)?.is_none() {
                    missing.push(file);
                }
            }
            Ok(missing)
        })
        .await
    }
}

/// Liest ein Stück. `None`, wenn es den Inhalt nicht gibt oder er dort endet.
fn read_part(
    files: &FileStore,
    hash: ContentHash,
    offset: u64,
) -> Result<Option<Part>, FileStoreError> {
    let Some(stored) = files.find(hash)? else {
        return Ok(None);
    };
    let mut file = stored.open()?;
    file.seek(SeekFrom::Start(offset))?;
    let mut bytes = Vec::new();
    file.take(PART as u64).read_to_end(&mut bytes)?;
    Ok((!bytes.is_empty()).then(|| Part::new(bytes)))
}

/// Bringt Server 1, was dieser Server beim Einspringen angenommen hat, und danach
/// laufend alles Neue.
async fn return_interim(
    deputy: Arc<Deputy>,
    receiving: Arc<Receiving>,
    mut stage: watch::Receiver<Stage>,
    mut stored: mpsc::Receiver<(u64, i64)>,
    answers: mpsc::Sender<Answer>,
) -> Result<Infallible, End> {
    let transferring = stage.wait_for(|stage| *stage >= Stage::Transferring);
    transferring.await.map_err(|_| End::Gone)?;
    deputy.decided().await;
    let mut current = receiving.interim.subscribe();
    let complete = async || {
        let message = SecondMessage::InterimComplete;
        answers.send(message.into()).await.map_err(|_| End::Gone)
    };
    let mut is_complete = current.borrow().is_none();
    if is_complete {
        // Darauf wartet Server 1 nach einem Neustart. Eine große Kopie soll ihn nicht
        // aufhalten.
        complete().await?;
    }
    let caught_up = stage.wait_for(|stage| *stage == Stage::CaughtUp);
    caught_up.await.map_err(|_| End::Gone)?;
    loop {
        let interim = current.borrow_and_update().clone();
        let Some(interim) = interim else {
            if !is_complete {
                complete().await?;
                is_complete = true;
            }
            current.changed().await.map_err(|_| End::Gone)?;
            continue;
        };
        interim.restart();
        let mut saved = interim.state.store.saved();
        while !current.has_changed().map_err(|_| End::Gone)? {
            saved.mark_unchanged();
            let batch = match interim.next().await {
                Ok(Some(batch)) => batch,
                Ok(None) => {
                    if !is_complete {
                        complete().await?;
                        is_complete = true;
                    }
                    tokio::select! {
                        // Endet mit dem Zwischenstand.
                        Ok(()) = saved.changed() => {}
                        _ = current.changed() => break,
                        // Neue Sitzungen und Sperren meldet niemand.
                        () = sleep(LOOK_FOR_SIGN_INS_EVERY) => {}
                    }
                    continue;
                }
                // Er ist gerade geschlossen worden.
                Err(_) if current.has_changed().unwrap_or(true) => break,
                Err(error) => return Err(error.into()),
            };
            let end = batch.end();
            let accounts = batch.accounts.clone();
            let message = SecondMessage::Interim {
                entries: batch.entries,
                accounts: batch.accounts,
            };
            let sent = answers.send(message.into()).await;
            sent.map_err(|_| End::Gone)?;
            let position = stored.recv().await.ok_or(End::Gone)?;
            interim.stored(end, accounts, position);
        }
    }
}

/// Speichert Dateien in einer Aufgabe, die die Verbindung überlebt. Sonst ginge
/// bei jedem Abbruch verloren, was schon da ist und nur noch auf das Laufwerk
/// wartet, und Server 1 müsste es noch einmal schicken.
fn spawn_storing(
    receiving: Arc<Receiving>,
    files: FileStore,
    jobs: mpsc::Receiver<FileJob>,
    answers: mpsc::Sender<Answer>,
    closed: impl Future<Output = ()> + Send + 'static,
) -> JoinHandle<Result<Infallible, End>> {
    tokio::spawn(async move {
        tokio::select! {
            result = store_files(&receiving, files, jobs, answers) => result,
            () = closed => Err(End::Gone),
        }
    })
}

/// Speichert Dateien eine nach der anderen. Endet die Verbindung, kommt noch
/// alles an die Reihe, was schon in `jobs` steht.
async fn store_files(
    receiving: &Receiving,
    files: FileStore,
    mut jobs: mpsc::Receiver<FileJob>,
    answers: mpsc::Sender<Answer>,
) -> Result<Infallible, End> {
    let _turn = receiving.storing_files.lock().await;
    let answer =
        async |message: SecondMessage| answers.send(message.into()).await.map_err(|_| End::Gone);
    let mut current: Option<(FileInfo, Upload)> = None;
    loop {
        let (file, upload) = match jobs.recv().await.ok_or(End::Gone)? {
            FileJob::Start(file) => {
                // Eine abgebrochene bleibt liegen und lässt sich fortsetzen.
                drop(current.take());
                let files = files.clone();
                let upload = blocking(move || {
                    // Die vorige Verbindung kann sie eben erst fertig haben.
                    if files.find(file.hash.0)?.is_some() {
                        return Ok(None);
                    }
                    files.upload(UPLOADS, file.hash.0, file.size).map(Some)
                });
                let Some(upload) = upload.await? else {
                    answer(SecondMessage::FileStored { hash: file.hash }).await?;
                    continue;
                };
                if upload.received() < file.size {
                    let offset = upload.received();
                    answer(SecondMessage::FileFrom { offset }).await?;
                }
                (file, upload)
            }
            FileJob::Part(part) => {
                let (file, mut upload) = current.take().ok_or(PeerFault::BadMessage)?;
                let upload = blocking(move || {
                    upload.write_part(upload.received(), &part.bytes, part.checksum)?;
                    Ok(upload)
                })
                .await?;
                (file, upload)
            }
        };
        if upload.received() < file.size {
            current = Some((file, upload));
            continue;
        }
        let hash = file.hash;
        let finished = blocking(move || match upload.finish() {
            Ok(_) => Ok(true),
            Err(FileStoreError::DamagedFile) => Ok(false),
            Err(error) => Err(error),
        });
        answer(if finished.await? {
            SecondMessage::FileStored { hash }
        } else {
            SecondMessage::FileDamaged { hash }
        })
        .await?;
    }
}

async fn send_all(
    sink: &mut SplitSink<WebSocket, Message>,
    mut answers: mpsc::Receiver<Answer>,
) -> Result<Infallible, End> {
    let mut ping = interval(PING_EVERY);
    ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            answer = answers.recv() => match answer.ok_or(End::Gone)? {
                Answer::Message(message) => send(sink, &message).await?,
                Answer::Part(part) => {
                    send_raw(sink, Message::Binary(part.encode().into())).await?;
                }
            },
            _ = ping.tick() => send_raw(sink, Message::Ping(Vec::new().into())).await?,
        }
    }
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, FileStoreError> + Send + 'static,
) -> Result<T, End> {
    match tokio::task::spawn_blocking(work).await {
        Ok(result) => Ok(result?),
        // Die Arbeit ist abgestürzt oder der Server wird beendet.
        Err(_) => Err(PeerFault::Internal.into()),
    }
}

/// Nennt den Grund und legt auf. Danach liest der Server noch kurz weiter, sonst
/// verwirft das andere System unter Umständen die letzte Nachricht.
async fn say_goodbye(
    sink: &mut SplitSink<WebSocket, Message>,
    stream: &mut SplitStream<WebSocket>,
    end: &End,
) {
    if let End::Fault(reason) = end {
        let _ = send(sink, &SecondMessage::Fault { reason: *reason }).await;
    }
    let _ = timeout(CLOSE_TIMEOUT, async {
        let _ = sink.close().await;
        while let Some(Ok(_)) = stream.next().await {}
    })
    .await;
}

async fn send(
    sink: &mut (impl SinkExt<Message> + Unpin),
    message: &SecondMessage,
) -> Result<(), End> {
    send_raw(sink, Message::text(message.to_json())).await
}

async fn send_raw(sink: &mut (impl SinkExt<Message> + Unpin), message: Message) -> Result<(), End> {
    timeout(SEND_TIMEOUT, sink.send(message))
        .await
        .map_err(|_| End::Gone)?
        .map_err(|_| End::Gone)
}

enum Frame {
    Message(Box<FirstMessage>),
    Part(Part),
}

async fn receive_message(socket: &mut WebSocket) -> Result<FirstMessage, End> {
    match receive(socket).await? {
        Frame::Message(message) => Ok(*message),
        Frame::Part(_) => Err(PeerFault::BadMessage.into()),
    }
}

/// Wartet auf die nächste Nachricht. Auch jedes Lebenszeichen beginnt die Frist
/// von vorn.
async fn receive(
    stream: &mut (impl StreamExt<Item = Result<Message, axum::Error>> + Unpin),
) -> Result<Frame, End> {
    loop {
        let next = timeout(SILENCE_TIMEOUT, stream.next())
            .await
            .map_err(|_| End::Gone)?;
        match next {
            Some(Ok(Message::Text(text))) => {
                return FirstMessage::from_json(&text)
                    .map(|message| Frame::Message(Box::new(message)))
                    .map_err(|_| PeerFault::BadMessage.into());
            }
            Some(Ok(Message::Binary(frame))) => {
                return Part::decode(&frame)
                    .map(Frame::Part)
                    .ok_or(PeerFault::BadMessage.into());
            }
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
            Some(Ok(Message::Close(_)) | Err(_)) | None => return Err(End::Gone),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::future::pending;

    use ep_store::{ContentHash, FileLimits};
    use ep_sync::peer::FileHash;
    use tempfile::TempDir;

    use super::*;

    const PIECE: usize = 1000;

    /// Server 2 ohne Netz. Jede Verbindung ist ein Paar aus Kanälen.
    struct Second {
        receiving: Arc<Receiving>,
        files: FileStore,
        _directory: TempDir,
    }

    struct Connection {
        jobs: mpsc::Sender<FileJob>,
        answers: mpsc::Receiver<Answer>,
    }

    impl Second {
        fn new() -> Self {
            let directory = TempDir::new().unwrap();
            let limits = FileLimits {
                max_file: u64::MAX,
                max_total: u64::MAX,
            };
            Self {
                receiving: Arc::new(Receiving::new()),
                files: FileStore::open(directory.path(), limits).unwrap(),
                _directory: directory,
            }
        }

        fn connect(&self) -> Connection {
            let (jobs, file_jobs) = mpsc::channel(4);
            let (answers, waiting) = mpsc::channel(16);
            let (receiving, files) = (Arc::clone(&self.receiving), self.files.clone());
            drop(spawn_storing(
                receiving,
                files,
                file_jobs,
                answers,
                pending(),
            ));
            Connection {
                jobs,
                answers: waiting,
            }
        }
    }

    impl Connection {
        async fn start(&mut self, content: &[u8]) -> SecondMessage {
            let file = FileInfo {
                hash: FileHash(ContentHash::of(content)),
                size: content.len() as u64,
            };
            self.jobs.send(FileJob::Start(file)).await.ok().unwrap();
            self.answer().await
        }

        async fn answer(&mut self) -> SecondMessage {
            let answer = timeout(Duration::from_secs(30), self.answers.recv());
            match answer.await.unwrap().unwrap() {
                Answer::Message(message) => *message,
                Answer::Part(_) => panic!("Danach hat niemand gefragt"),
            }
        }

        /// Alles davon passt in die Warteschlange. Gespeichert ist danach noch
        /// nichts, weil die Tests nur einen Thread haben.
        fn send(&self, content: &[u8]) {
            for piece in content.chunks(PIECE) {
                let part = FileJob::Part(Part::new(piece.to_vec()));
                self.jobs.try_send(part).ok().unwrap();
            }
        }
    }

    #[tokio::test]
    async fn parts_that_arrived_before_the_cut_are_not_sent_again() {
        let second = Second::new();
        let content = [7; 6 * PIECE];
        let mut connection = second.connect();
        let answer = connection.start(&content).await;
        assert!(matches!(answer, SecondMessage::FileFrom { offset: 0 }));
        connection.send(&content[..4 * PIECE]);
        drop(connection);

        let mut connection = second.connect();
        let answer = connection.start(&content).await;
        assert!(
            matches!(answer, SecondMessage::FileFrom { offset: 4000 }),
            "{answer:?}"
        );
        connection.send(&content[4 * PIECE..]);
        let answer = connection.answer().await;
        assert!(matches!(answer, SecondMessage::FileStored { .. }));
    }

    #[tokio::test]
    async fn file_completed_after_the_cut_is_not_sent_again() {
        let second = Second::new();
        let content = [7; 3 * PIECE];
        let mut connection = second.connect();
        connection.start(&content).await;
        connection.send(&content);
        drop(connection);

        let answer = second.connect().start(&content).await;
        assert!(
            matches!(answer, SecondMessage::FileStored { .. }),
            "{answer:?}"
        );
    }
}
