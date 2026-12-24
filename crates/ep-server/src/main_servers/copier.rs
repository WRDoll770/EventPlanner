//! Server 1 hält die Kopie auf Server 2 aktuell.
//!
//! Das läuft neben allem anderen. Ist Server 2 nicht da, merkt davon niemand
//! etwas, und nach dem nächsten Verbinden kommt nur, was fehlt.

use std::{
    collections::{HashSet, VecDeque},
    fs::File,
    future::ready,
    io::{Read, Seek, SeekFrom},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use ep_core::{Accepted, MainServer, NotAccepted, Place, Role, Signature, Term};
use ep_store::{ContentHash, FileStore, FileStoreError, InterimAccounts, Store, TableCopy};
use ep_sync::{
    DataState, Receipt, RefusalReceipt, Retry, SecretKey, Standing,
    client::device_key,
    limits,
    peer::{
        FileHash, FileInfo, FirstMessage, Hex, InterimEntry, PART, Part, PeerSender, Row,
        SecondFrame, SecondMessage,
    },
};
use tokio::{
    sync::{Notify, mpsc, watch},
    time::{MissedTickBehavior, interval, sleep},
};
use tracing::{debug, error, info, warn};

use super::{
    fetcher::Fetcher,
    final_term_for,
    interim::take_back,
    link::{Expected, Greeted, LinkError, greet, receive_frame},
    pairing::exchange_lists,
    seal::seal,
};
use crate::{
    auth::{OidcSettings, owns_new_projects, people, random_bytes},
    sync::{is_known_state, own_data_state, verify_former},
};

const PING_EVERY: Duration = Duration::from_secs(20);
/// So viele Bestätigungen lädt der Server höchstens auf einmal.
const LOAD_AT_ONCE: u32 = 100;
/// So viele Dateien stehen höchstens in einer Nachricht.
const FILES_AT_ONCE: usize = 1000;

/// Wie es um die Kopie auf Server 2 steht.
#[derive(Clone, Debug, Default)]
pub struct CopyStatus {
    pub link: Link,
    /// Bis zu dieser Nummer hat Server 2 alles gespeichert. `None`, solange er
    /// sich seit dem Start nicht gemeldet hat.
    pub stored: Option<u64>,
    /// Dieser Stand der Konten und Rechte liegt auf Server 2.
    pub rows: Option<i64>,
    pub files: FileStatus,
}

#[derive(Clone, Debug, Default)]
pub enum Link {
    #[default]
    Connecting,
    Online,
    /// Mit dem Grund. Der nächste Versuch kommt von selbst.
    Offline(String),
}

#[derive(Clone, Copy, Debug, Default)]
pub struct FileStatus {
    /// Weiß Server 1 von jeder Datei, ob Server 2 sie hat?
    pub are_compared: bool,
    pub missing: usize,
    /// So viele davon passen schon auf Server 1 nicht zu ihrer Prüfsumme.
    pub damaged: usize,
    /// So viele holt sich Server 1 gerade von Server 2.
    pub returning: usize,
    /// So viele fehlen Server 1 und sind auch auf Server 2 nicht brauchbar.
    pub unusable: usize,
}

/// Überträgt alles an Server 2, sobald es einen gibt.
pub struct Copier {
    store: Store,
    pub files: FileStore,
    pub(super) oidc: Arc<OidcSettings>,
    wake: Notify,
    status: watch::Sender<CopyStatus>,
    /// Ändert sich, sobald Server 2 etwas zurückgebracht hat.
    returned: watch::Sender<()>,
    /// Ändert sich mit der eigenen Rolle oder der Serverliste.
    roles: watch::Sender<()>,
    /// Hat der andere Hauptserver seit dem Start schon einmal seine Serverliste genannt
    /// und alles zurückgegeben, was er beim Einspringen angenommen hat?
    contacted: watch::Sender<bool>,
    /// Soll Server 2 seine Serverliste noch einmal mit Server 1 abgleichen?
    must_announce: AtomicBool,
}

impl Copier {
    pub fn new(store: Store, files: FileStore, oidc: Arc<OidcSettings>) -> Arc<Self> {
        Arc::new(Self {
            store,
            files,
            oidc,
            wake: Notify::new(),
            status: watch::Sender::default(),
            returned: watch::Sender::default(),
            roles: watch::Sender::default(),
            contacted: watch::Sender::default(),
            must_announce: AtomicBool::new(false),
        })
    }

    /// Meldet sich, wenn es durch Server 2 neue Bestätigungen gibt.
    pub fn returned(&self) -> watch::Receiver<()> {
        self.returned.subscribe()
    }

    pub(super) fn roles(&self) -> watch::Receiver<()> {
        self.roles.subscribe()
    }

    /// Muss nach jeder neuen Serverliste kommen.
    pub(super) fn roles_changed(&self) {
        self.roles.send_replace(());
        self.wake();
    }

    /// Gleicht als Server 2 die Serverliste noch einmal ab. Während Server 1 nicht
    /// erreichbar war, kann ihn ein Admin dort getrennt haben.
    pub(super) fn announce_again(&self) {
        self.must_announce.store(true, Ordering::Relaxed);
        self.wake();
    }

    /// Wartet, bis die Serverlisten beider Hauptserver einmal verglichen sind und
    /// dieser Server alles aus der Zeit seines Ausfalls hat.
    pub(super) async fn first_contact(&self) {
        // Scheitert nur, wenn es diesen Wert nicht mehr gibt.
        let _ = self
            .contacted
            .subscribe()
            .wait_for(|is_done| *is_done)
            .await;
    }

    /// Hat Server 2 auch alle Dateien, und holt Server 1 keine mehr von ihm?
    pub(super) fn is_complete(&self) -> bool {
        let CopyStatus { link, files, .. } = self.status();
        matches!(link, Link::Online)
            && files.are_compared
            && files.missing == 0
            && files.returning == 0
    }

    /// Wartet, bis Server 2 alles bis zu dieser Nummer und diesen Stand der Konten
    /// gespeichert hat.
    pub(super) async fn stored(&self, number: u64, rows: i64) {
        let has_all = |status: &CopyStatus| {
            matches!(status.link, Link::Online)
                && status.stored >= Some(number)
                && status.rows == Some(rows)
        };
        let _ = self.status.subscribe().wait_for(has_all).await;
    }

    pub(super) fn status(&self) -> CopyStatus {
        self.status.borrow().clone()
    }

    /// Versucht sofort zu verbinden, statt die nächste Pause abzuwarten.
    pub(super) fn wake(&self) {
        self.wake.notify_one();
    }

    /// Läuft, solange der Server läuft.
    pub async fn run(&self) {
        tokio::select! {
            () = self.run_forever() => {}
            () = self.store.closed() => {}
        }
    }

    async fn run_forever(&self) {
        let mut roles = self.roles();
        let mut retry = Retry::default();
        let mut last_problem = None;
        // Diese Liste kennt Server 1 sicher.
        let mut announced = None;
        loop {
            roles.mark_unchanged();
            if self.must_announce.swap(false, Ordering::Relaxed) {
                announced = None;
            }
            let is_done = |target: &Target| target.is_announcement && announced == target.term;
            let problem = match self.target_uninterrupted().await {
                Ok(Some(target)) if !is_done(&target) => {
                    let result = tokio::select! {
                        result = self.connect(&target, &mut retry) => result,
                        _ = roles.changed() => {
                            self.status.send_replace(CopyStatus::default());
                            retry.reset();
                            continue;
                        }
                    };
                    match result {
                        Ok(()) => {
                            if target.is_announcement {
                                announced = target.term;
                            }
                            self.status.send_replace(CopyStatus::default());
                            retry.reset();
                            continue;
                        }
                        Err(problem) if target.is_announcement => {
                            debug!(
                                "Server 1 kennt die Serverliste vielleicht noch nicht: {problem}"
                            );
                            self.pause(&mut retry).await;
                            continue;
                        }
                        Err(problem) => problem,
                    }
                }
                Ok(_) => {
                    self.wake.notified().await;
                    continue;
                }
                Err(problem) => problem,
            };
            let text = problem.to_string();
            // Ein ausgeschalteter Server 2 soll nicht das Protokoll füllen.
            if last_problem.as_ref() == Some(&text) {
                debug!("Server 2 ist weiter getrennt: {text}");
            } else {
                warn!(
                    error = &problem as &dyn std::error::Error,
                    "Server 2 ist getrennt. Server 1 versucht es weiter"
                );
            }
            last_problem = Some(text.clone());
            self.set_link(Link::Offline(text));
            self.pause(&mut retry).await;
        }
    }

    async fn pause(&self, retry: &mut Retry) {
        tokio::select! {
            () = sleep(retry.next_pause(u32::from_ne_bytes(random_bytes()))) => {}
            () = self.wake.notified() => {}
        }
    }

    /// Fragt die Datenbank auch dann zu Ende, wenn der Server währenddessen
    /// endet. Sonst bliebe eine halb geöffnete Verbindung übrig, und SQLite
    /// räumte sein Journal nicht weg.
    async fn target_uninterrupted(&self) -> Result<Option<Target>, LinkError> {
        let store = self.store.clone();
        let question = tokio::spawn(async move { target(&store).await });
        // Scheitert nur, wenn der Server gerade endet.
        question.await.unwrap_or(Err(LinkError::Lost))
    }

    /// Als Server 1 überträgt er, bis die Verbindung endet, und liefert den Grund.
    /// Als Server 2 gleicht er nur die Serverlisten ab.
    async fn connect(&self, target: &Target, retry: &mut Retry) -> Result<(), LinkError> {
        let Target { key, other, .. } = target;
        let mut greeted = greet(&other.address, key, Expected::Key(other.key)).await?;
        let exchanged = exchange_lists(&self.store, key, &mut greeted).await;
        if matches!(exchanged, Err(LinkError::Replaced)) {
            self.contacted.send_replace(true);
            self.roles_changed();
            return Ok(());
        }
        exchanged?;
        if target.is_announcement {
            self.contacted.send_replace(true);
            return Ok(());
        }
        let problem = self.transfer(key, greeted).await;
        // Meldet Server 2 jedes Mal denselben Fehler, werden die Pausen länger.
        if matches!(problem, LinkError::Lost) {
            retry.reset();
        }
        Err(problem)
    }

    async fn transfer(&self, key: &SecretKey, greeted: Greeted) -> LinkError {
        let Greeted {
            mut sender,
            mut receiver,
            last,
            data_state,
            sealing_key,
            ..
        } = greeted;
        let prepare = async {
            let resumed = is_known_state(&self.store, last.as_ref(), data_state).await?;
            let data_state = DataState {
                id: own_data_state(&self.store).await?,
                newest: self.store.last_number().await?,
            };
            sender
                .send(&FirstMessage::Begin {
                    resumed,
                    data_state,
                })
                .await?;
            Ok(last.filter(|_| resumed).map_or(0, |last| last.place.number))
        };
        let sent = match prepare.await {
            Ok(sent) => sent,
            Err(problem) => return problem,
        };
        info!("Server 2 ist verbunden");
        self.status.send_replace(CopyStatus {
            link: Link::Online,
            stored: Some(sent),
            ..CopyStatus::default()
        });

        // Ohne Grenze, damit sich beide Seiten nicht gegenseitig blockieren.
        // Mehr als eine Antwort je gesendeter Nachricht kommt nicht.
        let (answers, incoming) = mpsc::unbounded_channel();
        let receiving = async {
            loop {
                match receive_frame(&mut receiver).await {
                    // Scheitert nur, wenn das Senden schon beendet ist.
                    Ok(message) => drop(answers.send(message)),
                    Err(problem) => return problem,
                }
            }
        };
        let mut transfer = Transfer {
            copier: self,
            key,
            sealing_key,
            sender,
            sent,
            rows: None,
            offered: HashSet::new(),
            open_offers: 0,
            waiting: VecDeque::new(),
            current: None,
            fetcher: Fetcher::new(self.store.clone(), self.files.clone()),
        };
        tokio::select! {
            problem = receiving => problem,
            problem = transfer.run(incoming) => problem,
        }
    }

    fn set_link(&self, link: Link) {
        self.status.send_modify(|status| status.link = link);
    }
}

/// Mit wem sich dieser Server verbindet.
struct Target {
    key: SecretKey,
    other: MainServer,
    term: Option<Term>,
    /// Dieser Server ist Server 2 und teilt Server 1 nur seine Serverliste mit. Nach
    /// einem Tausch weiß der sonst nichts von seiner neuen Rolle.
    is_announcement: bool,
}

async fn target(store: &Store) -> Result<Option<Target>, LinkError> {
    let Some(list) = store.server_list().await? else {
        return Ok(None);
    };
    let key = device_key(store).await?;
    let Some(role) = list.role_of(key.public().into()) else {
        return Ok(None);
    };
    let is_announcement = role == Role::Second;
    let other = if is_announcement {
        Some(list.first())
    } else {
        list.second()
    };
    Ok(other.map(|other| Target {
        key,
        other: other.clone(),
        term: Some(list.term()),
        is_announcement,
    }))
}

/// Eine Verbindung, über die gerade Daten laufen.
struct Transfer<'a> {
    copier: &'a Copier,
    key: &'a SecretKey,
    sealing_key: String,
    sender: PeerSender,
    /// Bis zu dieser Nummer sind alle Bestätigungen verschickt.
    sent: u64,
    /// Dieser Stand der Konten und Rechte ist verschickt.
    rows: Option<i64>,
    /// Nach diesen Dateien hat Server 1 schon gefragt.
    offered: HashSet<ContentHash>,
    /// So viele dieser Fragen sind noch offen.
    open_offers: usize,
    /// Diese Dateien fehlen Server 2 noch.
    waiting: VecDeque<FileInfo>,
    current: Option<Sending>,
    /// Holt, was Server 1 selbst fehlt.
    fetcher: Fetcher,
}

/// Wie weit die Datei ist, die gerade übertragen wird.
enum Sending {
    /// Server 2 sagt gleich, ab wo sie ihm fehlt.
    Announced(FileInfo),
    Reading {
        info: FileInfo,
        file: File,
        left: u64,
    },
    /// Alles ist verschickt, Server 2 prüft noch.
    Checking(FileInfo),
}

impl Sending {
    fn hash(&self) -> FileHash {
        match self {
            Self::Announced(info) | Self::Reading { info, .. } | Self::Checking(info) => info.hash,
        }
    }
}

impl Transfer<'_> {
    async fn run(&mut self, mut incoming: mpsc::UnboundedReceiver<SecondFrame>) -> LinkError {
        match self.run_until_end(&mut incoming).await {
            Ok(never) => match never {},
            Err(problem) => problem,
        }
    }

    /// Änderungen gehen immer vor. Von einer Datei kommt dazwischen höchstens ein
    /// Stück, auch eine große hält deshalb nichts auf.
    async fn run_until_end(
        &mut self,
        incoming: &mut mpsc::UnboundedReceiver<SecondFrame>,
    ) -> Result<std::convert::Infallible, LinkError> {
        let mut saved = self.copier.store.saved();
        let mut added = self.copier.files.added();
        let mut ping = interval(PING_EVERY);
        ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut has_changes = true;
        let mut has_files = true;
        loop {
            if has_changes {
                self.send_rows().await?;
                has_changes = self.send_confirmations().await?;
                if !has_changes {
                    self.fetcher.ask(&mut self.sender).await?;
                }
            }
            if has_files {
                self.offer_files().await?;
                has_files = false;
            }
            self.start_next_file().await?;
            let is_reading = matches!(self.current, Some(Sending::Reading { .. }));
            tokio::select! {
                biased;
                message = incoming.recv() => {
                    match message.ok_or(LinkError::Lost)? {
                        SecondFrame::Message(message) => self.handle(*message).await?,
                        SecondFrame::Part(part) => {
                            self.fetcher.store_part(part, &mut self.sender).await?;
                        }
                    }
                    self.show_fetched();
                }
                _ = ping.tick() => self.sender.ping().await?,
                step = self.fetcher.next_step() => {
                    self.fetcher.take_step(step, &mut self.sender).await?;
                    self.show_fetched();
                }
                changed = added.changed() => {
                    changed.map_err(|_| LinkError::Lost)?;
                    has_files = true;
                }
                changed = saved.changed() => {
                    changed.map_err(|_| LinkError::Lost)?;
                    has_changes = true;
                }
                () = ready(()), if has_changes || is_reading => {
                    if !has_changes {
                        self.send_part().await?;
                    }
                }
            }
        }
    }

    /// Schickt Konten, Rechte und Einstellungen ganz, wenn sich dort etwas geändert hat.
    async fn send_rows(&mut self) -> Result<(), LinkError> {
        let store = &self.copier.store;
        if self.rows == Some(store.copy_revision().await?) {
            return Ok(());
        }
        let copy = store.server_copy().await?;
        for TableCopy { table, rows } in copy.tables {
            let mut batch = Vec::new();
            let mut size = 0;
            for row in rows.into_iter().map(Row) {
                size += row.json_size();
                batch.push(row);
                if size >= limits::BATCH {
                    self.send_batch(&table, std::mem::take(&mut batch)).await?;
                    size = 0;
                }
            }
            // Auch eine leere Tabelle muss Server 2 leeren.
            self.send_batch(&table, batch).await?;
        }
        let revision = copy.revision;
        // Erst nach den Zeilen lesen: Der Schlüssel entsteht immer vor ihnen.
        let oidc_key = self.sealed_oidc_key()?;
        self.sender
            .send(&FirstMessage::RowsComplete { revision, oidc_key })
            .await?;
        self.rows = Some(revision);
        Ok(())
    }

    fn sealed_oidc_key(&self) -> Result<Option<Hex<Vec<u8>>>, LinkError> {
        let key = self.copier.oidc.key_for_copy().unwrap_or_else(|error| {
            // Alles andere soll trotzdem ankommen.
            error!(
                error = &error as &dyn std::error::Error,
                "Server 2 bekommt den Schlüssel zum Client-Secret nicht, er ist nicht lesbar"
            );
            None
        });
        let Some(key) = key else {
            return Ok(None);
        };
        let sealed = seal(&self.sealing_key, &key).ok_or(LinkError::Protocol)?;
        Ok(Some(Hex(sealed)))
    }

    async fn send_batch(&mut self, table: &str, rows: Vec<Row>) -> Result<(), LinkError> {
        let table = table.to_owned();
        Ok(self
            .sender
            .send(&FirstMessage::Rows { table, rows })
            .await?)
    }

    /// Schickt die nächsten Bestätigungen. Liefert, ob es noch mehr gibt.
    async fn send_confirmations(&mut self) -> Result<bool, LinkError> {
        let store = &self.copier.store;
        let confirmations = store.confirmations_after(self.sent, LOAD_AT_ONCE).await?;
        let mut receipts = Vec::new();
        let mut size = 0;
        for confirmation in confirmations {
            let number = confirmation.place.number;
            let receipt = Receipt {
                standing: Standing::Final,
                confirmation,
            };
            size += receipt.json_size();
            receipts.push(receipt);
            self.sent = number;
            if size >= limits::BATCH {
                break;
            }
        }
        if receipts.is_empty() {
            return Ok(false);
        }
        self.sender
            .send(&FirstMessage::Confirmed { receipts })
            .await?;
        Ok(true)
    }

    /// Fragt, welche der neuen Dateien Server 2 fehlen.
    async fn offer_files(&mut self) -> Result<(), LinkError> {
        let files = self.copier.files.clone();
        let mut found = blocking(move || files.list()).await?;
        found.retain(|(hash, _)| self.offered.insert(*hash));
        for batch in found.chunks(FILES_AT_ONCE) {
            let files = batch
                .iter()
                .map(|(hash, size)| FileInfo {
                    hash: FileHash(*hash),
                    size: *size,
                })
                .collect();
            self.sender.send(&FirstMessage::Files { files }).await?;
            self.open_offers += 1;
        }
        self.set_files(|_| {});
        Ok(())
    }

    async fn start_next_file(&mut self) -> Result<(), LinkError> {
        if self.current.is_none()
            && let Some(file) = self.waiting.pop_front()
        {
            self.sender.send(&FirstMessage::FileStart { file }).await?;
            self.current = Some(Sending::Announced(file));
        }
        Ok(())
    }

    async fn handle(&mut self, message: SecondMessage) -> Result<(), LinkError> {
        let status = &self.copier.status;
        match message {
            SecondMessage::Stored { number } => {
                status.send_modify(|status| status.stored = Some(number));
            }
            SecondMessage::Returned { receipts } => self.readmit(receipts).await?,
            SecondMessage::Interim { entries, accounts } => {
                self.take_interim(&entries, accounts.as_ref()).await?;
            }
            SecondMessage::InterimComplete => {
                self.copier.contacted.send_replace(true);
            }
            SecondMessage::RowsStored { revision } => {
                status.send_modify(|status| status.rows = Some(revision));
            }
            SecondMessage::FilesMissing { files } => {
                self.open_offers = self.open_offers.checked_sub(1).ok_or(LinkError::Protocol)?;
                self.set_files(|status| status.missing += files.len());
                self.waiting.extend(files);
            }
            SecondMessage::FileFrom { offset } => {
                let Some(Sending::Announced(info)) = self.current else {
                    return Err(LinkError::Protocol);
                };
                let left = info.size.checked_sub(offset).ok_or(LinkError::Protocol)?;
                self.current = self.open(info, offset).await?.map(|file| Sending::Reading {
                    info,
                    file,
                    left,
                });
                if self.current.is_none() {
                    // Server 1 braucht sie nicht mehr.
                    self.set_files(|status| status.missing -= 1);
                }
            }
            SecondMessage::FileStored { hash } => {
                self.finish(hash)?;
                self.set_files(|status| status.missing -= 1);
            }
            SecondMessage::FileDamaged { hash } => {
                self.finish(hash)?;
                self.report_damage(hash);
            }
            SecondMessage::FilesFound { files } => self.fetcher.found(files),
            SecondMessage::PartMissing { hash } => self.fetcher.part_missing(hash).await?,
            _ => return Err(LinkError::Protocol),
        }
        Ok(())
    }

    /// Nimmt wieder auf, was Server 1 seit dem Einspielen eines Backups fehlt. Die
    /// neuen Bestätigungen gehen wie alle anderen an Server 2 und die Geräte.
    async fn readmit(&mut self, receipts: Vec<Receipt>) -> Result<(), LinkError> {
        let Copier { store, oidc, .. } = self.copier;
        let former = verify_former(store, self.key, receipts).await?;
        // Wer nicht mehr Server 1 ist, darf nichts endgültig bestätigen.
        let term = final_term_for(store, self.key).await?;
        let term = term.ok_or(LinkError::Lost)?;
        let people = people(store, oidc).await?;
        let owns = |author| owns_new_projects(&people, author);
        let sign = |accepted: &Accepted, signature: &Signature, place: Place| {
            Receipt::sign(self.key, Standing::Final, accepted, signature, place)
        };
        let outcomes = store.readmit(&former, term, &owns, &sign).await?;
        self.copier.returned.send_replace(());
        let refusals = former
            .iter()
            .zip(outcomes)
            .filter_map(|(former, outcome)| match outcome {
                Err(NotAccepted::Refused(refusal)) => {
                    let entry = former.accepted.original();
                    let standing = Standing::Final;
                    Some(RefusalReceipt::new(self.key, standing, &entry, refusal))
                }
                _ => None,
            })
            .collect();
        let newest = store.last_number().await?;
        info!(count = former.len(), "Server 2 hat Einträge zurückgebracht");
        self.sender
            .send(&FirstMessage::ReturnsChecked { refusals, newest })
            .await?;
        Ok(())
    }

    /// Übernimmt, was Server 2 angenommen hat, solange dieser Server weg war.
    async fn take_interim(
        &mut self,
        entries: &[InterimEntry],
        accounts: Option<&InterimAccounts>,
    ) -> Result<(), LinkError> {
        let Copier {
            store, files, oidc, ..
        } = self.copier;
        // Wer nicht mehr Server 1 ist, darf nichts endgültig bestätigen.
        let term = final_term_for(store, self.key).await?;
        let term = term.ok_or(LinkError::Lost)?;
        let (newest, revision) =
            take_back(store, files, oidc, self.key, term, entries, accounts).await?;
        self.copier.returned.send_replace(());
        let answer = FirstMessage::InterimStored { newest, revision };
        self.sender.send(&answer).await?;
        Ok(())
    }

    async fn open(&self, info: FileInfo, offset: u64) -> Result<Option<File>, LinkError> {
        let files = self.copier.files.clone();
        blocking(move || {
            let Some(stored) = files.find(info.hash.0)? else {
                return Ok(None);
            };
            let mut file = stored.open()?;
            file.seek(SeekFrom::Start(offset))?;
            Ok(Some(file))
        })
        .await
    }

    async fn send_part(&mut self) -> Result<(), LinkError> {
        let Some(Sending::Reading {
            info,
            mut file,
            left,
        }) = self.current.take()
        else {
            return Ok(());
        };
        let (file, bytes) = blocking(move || {
            let mut bytes = Vec::new();
            file.by_ref()
                .take(left.min(PART as u64))
                .read_to_end(&mut bytes)?;
            Ok((file, bytes))
        })
        .await?;
        if bytes.is_empty() {
            // Die Datei ist kürzer geworden, seit Server 1 sie angeboten hat.
            self.report_damage(info.hash);
            return Ok(());
        }
        let left = left - bytes.len() as u64;
        self.sender.send_part(&Part::new(bytes)).await?;
        self.current = Some(if left == 0 {
            Sending::Checking(info)
        } else {
            Sending::Reading { info, file, left }
        });
        Ok(())
    }

    fn finish(&mut self, hash: FileHash) -> Result<(), LinkError> {
        match self.current.take() {
            Some(sending) if sending.hash() == hash => Ok(()),
            _ => Err(LinkError::Protocol),
        }
    }

    /// Ein neuer Versuch hilft erst nach dem nächsten Verbinden. Sonst ginge
    /// dieselbe beschädigte Datei endlos über die Leitung.
    fn report_damage(&self, hash: FileHash) {
        error!(hash = %hash.0, "Eine Datei auf Server 1 passt nicht zu ihrer Prüfsumme");
        self.set_files(|status| status.damaged += 1);
    }

    fn show_fetched(&self) {
        let (returning, unusable) = (self.fetcher.open(), self.fetcher.unusable());
        self.copier.status.send_if_modified(|status| {
            let files = &mut status.files;
            let is_new = (files.returning, files.unusable) != (returning, unusable);
            (files.returning, files.unusable) = (returning, unusable);
            is_new
        });
    }

    fn set_files(&self, change: impl FnOnce(&mut FileStatus)) {
        self.copier.status.send_modify(|status| {
            status.files.are_compared = self.open_offers == 0;
            change(&mut status.files);
        });
    }
}

/// Führt etwas aus, das auf das Laufwerk wartet.
pub async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, FileStoreError> + Send + 'static,
) -> Result<T, LinkError> {
    match tokio::task::spawn_blocking(work).await {
        Ok(result) => Ok(result?),
        // Die Arbeit ist abgestürzt oder der Server wird beendet.
        Err(_) => Err(LinkError::Lost),
    }
}
