//! Tempshare aus der Desktop-App: hält die Verbindung zum Server und liest die
//! verlangten Teile direkt von der Festplatte.

use std::{
    collections::{HashMap, HashSet},
    error::Error,
    fmt,
    fs::{File, Metadata},
    io::{self, Read, Seek, SeekFrom},
    path::PathBuf,
    pin::pin,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use ep_core::{Download, FileStamp, Id, WallTime};
use futures_util::{Sink, SinkExt, StreamExt, stream::SplitStream};
use tokio::{
    sync::{Semaphore, mpsc, watch},
    task::{JoinHandle, JoinSet},
    time::{Instant, sleep, timeout, timeout_at},
};
use tokio_tungstenite::tungstenite::{self, Message};

use super::{
    BadAddress, DIRECT_EVERY, MIN_PAUSE, Problem,
    address::Address,
    connection::{SETUP_TIMEOUT, SILENCE_TIMEOUT, Socket, connect_over, is_answering, now},
    random_bytes,
    way::{Direct, OnlineWay, Way},
};
use crate::{
    Fault, Retry,
    temp_share::{
        Approved, CHECKSUM_BLOCK, ChosenFiles, DeviceMessage, DirectAccess, Link, OfferedFile,
        PATH, PartHeader, ReadProblem, ServerMessage, Share, ShareKey, ShareOverview,
        TempServerAccess, Ways, millis,
    },
};

mod temp_server;

pub use temp_server::TempServerShares;

/// Der Server wartet 60 Sekunden auf ein verschwundenes Gerät. So lange nach
/// einem Abbruch versucht es die App in kurzen Abständen.
const HURRY: Duration = Duration::from_secs(90);
const LONGEST_HURRIED_PAUSE: Duration = Duration::from_secs(5);
/// So viele Stücke liest die App gleichzeitig. Zusammen mit [`READY_PARTS`]
/// begrenzt das den Arbeitsspeicher.
const READS_AT_ONCE: usize = 4;
/// So viele gelesene Stücke warten höchstens auf das Netz.
const READY_PARTS: usize = 2;

/// Alles, was diese App für ein Konto teilt. Es endet, wenn dieser Wert
/// verschwindet.
///
/// Gelesen werden nur Dateien aus [`Self::choose`]. Wo sie liegen, verlässt
/// diesen Wert nie.
pub struct ShareClient {
    shared: Arc<Shared>,
    address: watch::Sender<Address>,
    nudges: mpsc::UnboundedSender<Nudge>,
    task: JoinHandle<()>,
}

struct Shared {
    /// Über diese Adresse erreicht die App den Server.
    server: Mutex<String>,
    overview: watch::Sender<ShareOverview>,
    files: Mutex<Files>,
    /// Vorhanden, solange es einen temporären Server gibt. Dorthin geht, was die
    /// Person verlängert.
    temp_server: Mutex<Option<mpsc::UnboundedSender<Extension>>>,
    /// Vorhanden, solange sich Dateien über ein anderes Gerät online anbieten lassen.
    online: watch::Sender<Option<OnlineWay>>,
}

struct Extension {
    link: Link,
    duration: Duration,
}

#[derive(Default)]
struct Files {
    /// Die letzte Auswahl. Sie bleibt stehen, falls der Server ablehnt.
    chosen: Option<(String, Vec<LocalFile>)>,
    shared: HashMap<Link, Vec<LocalFile>>,
}

#[derive(Clone)]
struct LocalFile {
    path: PathBuf,
    /// Stand bei der Auswahl.
    offered: OfferedFile,
}

/// Etwas Neues für die laufende Verbindung.
enum Nudge {
    /// Geht ohne Verbindung verloren, die nächste beginnt mit dem ganzen Stand.
    Send(DeviceMessage),
    /// Die Person hat etwas beendet.
    Ended,
    /// Das Netz ist vielleicht zurück.
    Wake,
}

impl ShareClient {
    /// Verbindet sich erst, wenn es etwas zu teilen gibt. `session` ist das
    /// Cookie der Anmeldung in der Form `name=wert`.
    pub fn start(address: &str, session: String) -> Result<Self, BadAddress> {
        Self::start_over(address, session, Arc::new(Direct))
    }

    /// Wie [`Self::start`], auf dem Weg `way`. Er geht immer vor.
    pub fn start_over(
        address: &str,
        session: String,
        way: Arc<dyn Way>,
    ) -> Result<Self, BadAddress> {
        let server = Mutex::new(address.to_owned());
        let address = watch::Sender::new(Address::with_path(address, PATH)?);
        let shared = Arc::new(Shared {
            server,
            overview: watch::Sender::new(ShareOverview {
                version: 1,
                ..ShareOverview::default()
            }),
            files: Mutex::default(),
            temp_server: Mutex::default(),
            online: watch::Sender::new(None),
        });
        let (nudges, receiver) = mpsc::unbounded_channel();
        let runner = Runner {
            shared: Arc::clone(&shared),
            address: address.subscribe(),
            online: shared.online.subscribe(),
            session,
            way,
            nudges: receiver,
        };
        Ok(Self {
            shared,
            address,
            nudges,
            task: tokio::spawn(runner.run()),
        })
    }

    /// Teilt ab jetzt über diesen Hauptserver. Ist es ein anderer als bisher, brechen
    /// laufende Downloads ab. Die Links gelten dort weiter, nur unter seiner Adresse.
    pub fn use_server(&self, address: &str) -> Result<(), BadAddress> {
        let new = Address::with_path(address, PATH)?;
        let is_new = *self.address.borrow() != new;
        if is_new {
            address.clone_into(&mut self.shared.server());
            // Die lokale Adresse des anderen Servers kommt mit der neuen Verbindung.
            self.shared.update(|overview| overview.local_address = None);
            self.address.send_replace(new);
        }
        Ok(())
    }

    pub fn overview(&self) -> watch::Receiver<ShareOverview> {
        self.shared.overview.subscribe()
    }

    /// Damit bietet die App dieselben Dateien im lokalen Netz selbst an.
    pub fn direct(&self) -> DirectShares {
        DirectShares(Arc::clone(&self.shared))
    }

    /// Damit teilt die App dieselben Dateien auch über den temporären Server.
    pub fn at_temp_server(&self) -> TempServerShares {
        TempServerShares {
            shared: Arc::clone(&self.shared),
            nudges: self.nudges.clone(),
        }
    }

    /// Merkt sich, was die Person ausgewählt hat. Es ersetzt die vorige Auswahl.
    pub async fn choose(&self, paths: Vec<PathBuf>) -> Result<ChosenFiles, ShareError> {
        let look = move || -> Result<Vec<_>, _> { paths.into_iter().map(LocalFile::new).collect() };
        let looking = tokio::task::spawn_blocking(look).await;
        let files = looking.map_err(|_| ShareError::ChooseAgain)??;
        let id = Id::from_u128(u128::from_ne_bytes(random_bytes())).to_string();
        let offered = offered(&files);
        self.shared.files().chosen = Some((id.clone(), files));
        Ok(ChosenFiles { id, files: offered })
    }

    /// Teilt die Auswahl mit der Kennung aus [`ChosenFiles::id`]. Ob der Server
    /// zustimmt, steht danach in [`Self::overview`].
    pub fn share(
        &self,
        chosen: &str,
        password: Option<String>,
        duration: Duration,
    ) -> Result<Link, ShareError> {
        let key = ShareKey::from_bytes(random_bytes());
        let link = key.link();
        let offered = {
            let mut files = self.shared.files();
            let local = match &files.chosen {
                Some((id, local)) if id == chosen => local.clone(),
                _ => return Err(ShareError::ChooseAgain),
            };
            let offered = offered(&local);
            files.shared.insert(link, local);
            offered
        };
        let share = Share::new(key, offered, password, duration);
        self.shared.update(|overview| overview.shares.add(share));
        let offer = self.shared.overview.borrow().shares.offer(link, now());
        if let Some(offer) = offer {
            self.nudge(Nudge::Send(offer));
        }
        Ok(link)
    }

    pub fn extend(&self, link: Link, duration: Duration) {
        if let Some(temp_server) = &*self.shared.temp_server() {
            let _ = temp_server.send(Extension { link, duration });
        }
        let duration_ms = millis(duration);
        self.nudge(Nudge::Send(DeviceMessage::Extend { link, duration_ms }));
    }

    /// Bittet die Person an dem Gerät mit Internet, diesen Tempshare online anbieten zu
    /// dürfen. Ihre Antwort steht danach in [`Share::online`].
    pub fn ask_online(&self, link: Link) {
        let id = Id::from_u128(u128::from_ne_bytes(random_bytes()));
        self.shared
            .update(|overview| overview.shares.ask_online(link, id));
    }

    /// Beendet das Teilen, falls es noch läuft, und nimmt es aus der Liste.
    pub fn remove(&self, link: Link) {
        self.shared.files().shared.remove(&link);
        self.shared.update(|overview| overview.shares.remove(link));
        self.nudge(Nudge::Ended);
    }

    /// Ist die Verbindung weg, versucht es die App gleich noch einmal.
    pub fn wake(&self) {
        self.nudge(Nudge::Wake);
    }

    /// Lädt gerade jemand?
    pub fn is_loading(&self) -> bool {
        self.shared.overview.borrow().shares.is_loading()
    }

    /// Ginge beim Beenden der App etwas verloren?
    pub fn is_busy(&self) -> bool {
        self.shared.overview.borrow().shares.is_busy(now())
    }

    /// Lässt die Oberfläche fragen, ob die App wirklich zugehen soll, oder nimmt
    /// die Frage zurück. Liefert, ob die Frage schon da war.
    pub fn ask_to_close(&self, asks: bool) -> bool {
        let mut did_ask = false;
        self.shared.update(|overview| {
            did_ask = std::mem::replace(&mut overview.asks_to_close, asks);
        });
        did_ask
    }

    fn nudge(&self, nudge: Nudge) {
        // Der Empfänger lebt so lange wie dieser Wert.
        let _ = self.nudges.send(nudge);
    }
}

impl Drop for ShareClient {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Shared {
    fn files(&self) -> MutexGuard<'_, Files> {
        self.files.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn temp_server(&self) -> MutexGuard<'_, Option<mpsc::UnboundedSender<Extension>>> {
        let sender = self.temp_server.lock();
        sender.unwrap_or_else(PoisonError::into_inner)
    }

    fn server(&self) -> MutexGuard<'_, String> {
        self.server.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn update(&self, change: impl FnOnce(&mut ShareOverview)) {
        self.overview.send_modify(|overview| {
            change(overview);
            overview.version += 1;
        });
    }

    fn needs_server(&self) -> bool {
        self.overview.borrow().shares.needs_server()
    }

    fn file(&self, link: Link, number: usize) -> Option<LocalFile> {
        self.files().shared.get(&link)?.get(number).cloned()
    }

    async fn read(
        &self,
        link: Link,
        file: usize,
        start: u64,
        length: u64,
    ) -> Result<(FileStamp, Vec<u8>), ReadProblem> {
        self.look_into(link, file, move |source| source.read(start, length))
            .await
    }

    async fn checksum(
        &self,
        link: Link,
        file: usize,
        start: u64,
        length: u64,
    ) -> Result<(FileStamp, Vec<u8>), ReadProblem> {
        self.look_into(link, file, move |source| source.checksum(start, length))
            .await
    }

    async fn look_into(
        &self,
        link: Link,
        file: usize,
        look: impl FnOnce(&LocalFile) -> Result<(FileStamp, Vec<u8>), ReadProblem> + Send + 'static,
    ) -> Result<(FileStamp, Vec<u8>), ReadProblem> {
        let result = match self.file(link, file) {
            Some(source) => {
                let looking = tokio::task::spawn_blocking(move || look(&source)).await;
                looking.unwrap_or(Err(ReadProblem::Unreadable))
            }
            None => Err(ReadProblem::Unreadable),
        };
        if result.is_err() {
            // Wer erst laden will, taucht beim Absender sonst gar nicht auf.
            self.update(|overview| overview.shares.unreadable(link, file));
        }
        result
    }
}

/// Der Blick auf alles Geteilte für den direkten Zugang im lokalen Netz.
#[derive(Clone)]
pub struct DirectShares(Arc<Shared>);

impl DirectShares {
    pub fn overview(&self) -> watch::Receiver<ShareOverview> {
        self.0.overview.subscribe()
    }

    pub fn approved(&self) -> Vec<Approved> {
        let is_temp_server = self.is_temp_server();
        self.0.overview.borrow().shares.approved(is_temp_server)
    }

    /// Ist dieser Rechner gerade der temporäre Server?
    fn is_temp_server(&self) -> bool {
        self.0.overview.borrow().temp_server == Some(TempServerAccess::Here)
    }

    /// Muss dieser Rechner die Dateien im lokalen Netz selbst weiterreichen? Das gilt,
    /// wenn es dort keinen Server gibt oder wenn er selbst der temporäre ist.
    pub fn are_needed(&self) -> bool {
        if self.is_temp_server() {
            return true;
        }
        let entered = self.0.overview.borrow().local_address.clone();
        Ways::new(&self.0.server(), entered).need_direct()
    }

    /// Liest einen Teil einer geteilten Datei, siehe [`ServerMessage::Read`].
    pub async fn read(
        &self,
        link: Link,
        file: usize,
        start: u64,
        length: u64,
    ) -> Result<(FileStamp, Vec<u8>), ReadProblem> {
        self.0.read(link, file, start, length).await
    }

    /// Berechnet eine Prüfsumme, siehe [`ServerMessage::Checksum`].
    pub async fn checksum(
        &self,
        link: Link,
        file: usize,
        start: u64,
        length: u64,
    ) -> Result<(FileStamp, Vec<u8>), ReadProblem> {
        self.0.checksum(link, file, start, length).await
    }

    /// Zeigt der Person einen direkten Download.
    pub fn show_download(&self, message: &ServerMessage) {
        self.0
            .update(|overview| overview.shares.apply_direct(message));
    }

    /// Zeigt der Person, ob und wie andere diesen Rechner erreichen.
    pub fn show_access(&self, access: Option<DirectAccess>) {
        if self.0.overview.borrow().direct != access {
            self.0.update(|overview| overview.direct = access);
        }
    }

    /// Alle direkten Downloads sind abgebrochen.
    pub fn closed(&self) {
        self.0.update(|overview| {
            overview.direct = None;
            overview.shares.direct_closed();
        });
    }
}

fn offered(files: &[LocalFile]) -> Vec<OfferedFile> {
    files.iter().map(|file| file.offered.clone()).collect()
}

/// Warum sich eine Auswahl nicht teilen lässt.
#[derive(Debug)]
pub enum ShareError {
    /// Zum Beispiel ein Ordner.
    NotAFile {
        name: String,
    },
    Unreadable {
        name: String,
        error: io::Error,
    },
    /// Diese Auswahl gibt es nicht mehr.
    ChooseAgain,
}

impl fmt::Display for ShareError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAFile { name } => write!(
                f,
                "„{name}“ ist keine einzelne Datei. Ordner lassen sich nicht teilen"
            ),
            Self::Unreadable { name, error } => {
                write!(f, "„{name}“ lässt sich nicht lesen: {error}")
            }
            Self::ChooseAgain => f.write_str("Bitte wähl die Dateien noch einmal aus"),
        }
    }
}

impl Error for ShareError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Unreadable { error, .. } => Some(error),
            Self::NotAFile { .. } | Self::ChooseAgain => None,
        }
    }
}

impl LocalFile {
    fn new(path: PathBuf) -> Result<Self, ShareError> {
        let name = path
            .file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy()
            .into_owned();
        let unreadable = |error| ShareError::Unreadable {
            name: name.clone(),
            error,
        };
        // Erst nachsehen, denn manche Dinge blockieren schon beim Öffnen.
        if !path.metadata().map_err(unreadable)?.is_file() {
            return Err(ShareError::NotAFile { name });
        }
        let metadata = File::open(&path).and_then(|file| file.metadata());
        let stamp = stamp(&metadata.map_err(unreadable)?);
        let offered = OfferedFile {
            name,
            size: stamp.size,
            modified_at: stamp.modified_at.as_unix_millis(),
        };
        Ok(Self { path, offered })
    }

    fn read(&self, start: u64, length: u64) -> Result<(FileStamp, Vec<u8>), ReadProblem> {
        if length > Download::MAX_CHUNK {
            return Err(ReadProblem::Unreadable);
        }
        self.unchanged_part(start, length, |part| {
            let mut content = Vec::with_capacity(length as usize);
            let read = part.read_to_end(&mut content)?;
            Ok((read as u64, content))
        })
    }

    fn checksum(&self, start: u64, length: u64) -> Result<(FileStamp, Vec<u8>), ReadProblem> {
        if length > CHECKSUM_BLOCK {
            return Err(ReadProblem::Unreadable);
        }
        self.unchanged_part(start, length, |part| {
            let mut hasher = blake3::Hasher::new();
            hasher.update_reader(part)?;
            Ok((hasher.count(), hasher.finalize().as_bytes().to_vec()))
        })
    }

    /// Liest einen Teil der Datei, aber nur in dem Stand, den die Person ausgewählt
    /// hat. So mischen sich nie alte und neue Teile. `take` liefert auch, wie viele
    /// Bytes es gelesen hat.
    ///
    /// Die Datei wird jedes Mal neu geöffnet. Viele Programme ersetzen beim Speichern
    /// die ganze Datei, und das fiele sonst nicht auf.
    fn unchanged_part(
        &self,
        start: u64,
        length: u64,
        take: impl FnOnce(&mut io::Take<&mut File>) -> io::Result<(u64, Vec<u8>)>,
    ) -> Result<(FileStamp, Vec<u8>), ReadProblem> {
        let expected = self.offered.stamp();
        let read = || {
            let mut file = File::open(&self.path)?;
            let before = stamp(&file.metadata()?);
            file.seek(SeekFrom::Start(start))?;
            // Der `&mut` lässt die Datei offen, damit beide Zeiten von ihr stammen.
            let (read, result) = take(&mut (&mut file).take(length))?;
            let after = stamp(&file.metadata()?);
            io::Result::Ok((before, after, read, result))
        };
        let (before, after, read, result) = read().map_err(|_| ReadProblem::Unreadable)?;
        if before != expected || after != expected || read != length {
            return Err(ReadProblem::FileChanged);
        }
        Ok((after, result))
    }
}

fn stamp(metadata: &Metadata) -> FileStamp {
    let modified = metadata.modified().unwrap_or(UNIX_EPOCH);
    FileStamp {
        size: metadata.len(),
        modified_at: wall_time(modified),
    }
}

fn wall_time(time: SystemTime) -> WallTime {
    let since_epoch = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    WallTime::from_unix_millis(millis(since_epoch))
}

enum End {
    /// Es wird nichts mehr geteilt.
    NothingToDo,
    Problem(Problem),
}

struct Runner {
    shared: Arc<Shared>,
    address: watch::Receiver<Address>,
    online: watch::Receiver<Option<OnlineWay>>,
    session: String,
    way: Arc<dyn Way>,
    nudges: mpsc::UnboundedReceiver<Nudge>,
}

/// Der Weg einer Verbindung zum Hauptserver.
enum Route {
    Direct,
    /// Über ein anderes Gerät. Dort hat die Person nur diese Tempshares erlaubt.
    Detour(HashSet<Link>),
}

impl Runner {
    async fn run(mut self) {
        let mut retry = Retry::default();
        let mut last_connected = Instant::now();
        loop {
            while !self.shared.needs_server() {
                if self.nudges.recv().await.is_none() {
                    return;
                }
                last_connected = Instant::now();
                retry.reset();
            }
            let end = match self.connect(&mut retry).await {
                Ok(end) => end,
                Err(problem) => End::Problem(problem),
            };
            if self.shared.overview.borrow().is_connected {
                last_connected = Instant::now();
            }
            let is_done = matches!(end, End::NothingToDo);
            self.disconnected(end);
            if is_done {
                continue;
            }
            let mut pause = retry.next_pause(u32::from_ne_bytes(random_bytes()));
            if last_connected.elapsed() < HURRY {
                pause = pause.min(LONGEST_HURRIED_PAUSE);
            }
            tokio::select! {
                () = sleep(pause) => {}
                _ = self.nudges.recv() => sleep(MIN_PAUSE).await,
                Ok(()) = self.address.changed() => {}
                // Vielleicht geht es jetzt über ein anderes Gerät.
                Ok(()) = self.online.changed() => {}
            }
        }
    }

    fn disconnected(&self, end: End) {
        self.shared.update(|overview| {
            overview.is_connected = false;
            overview.is_detour = false;
            overview.is_broken = !matches!(end, End::NothingToDo);
            overview.problem = None;
            if let End::Problem(Problem::NotSignedIn | Problem::Fault(Fault::NotSignedIn)) = end {
                overview.shares.signed_out();
                return;
            }
            overview.shares.disconnected();
            // Kein Netz zu haben, braucht keine Erklärung.
            if let End::Problem(problem @ (Problem::Fault(_) | Problem::Protocol(_))) = end {
                overview.problem = Some(format!("{problem}."));
            }
        });
    }

    /// Verbindet und bedient den Server, bis die Verbindung endet.
    async fn connect(&mut self, retry: &mut Retry) -> Result<End, Problem> {
        let address = self.address.borrow_and_update().clone();
        let (socket, mut route) = self.open(&address).await?;
        let is_detour = matches!(route, Route::Detour(_));
        let (sink, mut stream) = socket.split();
        let (messages, waiting_messages) = mpsc::unbounded_channel();
        let (parts, waiting_parts) = mpsc::channel(READY_PARTS);
        let mut answers = Answers {
            shared: Arc::clone(&self.shared),
            peer: Peer::MainServer { is_detour },
            messages,
            parts,
            permits: Arc::new(Semaphore::new(READS_AT_ONCE)),
            running: JoinSet::new(),
        };
        // Alles, was bis hierher wartet, steckt schon in der Begrüßung.
        while self.nudges.try_recv().is_ok() {}
        self.shared.update(|overview| {
            let shares = &mut overview.shares;
            let greeting = match &route {
                Route::Direct => shares.greeting(now()),
                Route::Detour(allowed) => {
                    let mut messages = shares.take_ends();
                    let offers = allowed.iter().filter_map(|link| shares.offer(*link, now()));
                    messages.extend(offers);
                    messages
                }
            };
            for message in greeting {
                answers.send(&message);
            }
            overview.is_connected = true;
            overview.is_detour = is_detour;
            overview.is_broken = false;
            overview.problem = None;
        });
        // Senden und Empfangen laufen unabhängig, sonst könnten sich App und
        // Server bei vollen Puffern gegenseitig sperren.
        let mut sending = pin!(send_all(sink, waiting_messages, waiting_parts));
        let way = Arc::clone(&self.way);
        let end = tokio::select! {
            end = self.serve(&mut stream, &mut answers, &mut route, retry) => end?,
            () = &mut sending => return Err(Problem::Lost),
            // Ab jetzt ohne das andere Gerät. Der Server wartet mit laufenden Downloads.
            () = until_answering(&*way, &address), if is_detour => return Err(Problem::Lost),
        };
        // Der Server soll noch erfahren, was die Person beendet hat. Legte die App
        // zuerst auf, während noch etwas zu ihr unterwegs ist, verwürfe Windows das
        // beim Server unter Umständen.
        drop(answers);
        let hang_up = async {
            tokio::join!(sending, async {
                while let Some(Ok(_)) = stream.next().await {}
            })
        };
        let _ = timeout(SETUP_TIMEOUT, hang_up).await;
        Ok(end)
    }

    /// Verbindet möglichst direkt. Den Umweg über ein anderes Gerät gibt es nur
    /// verschlüsselt, und nur für das, was die Person dort erlaubt hat.
    async fn open(&mut self, address: &Address) -> Result<(Socket, Route), Problem> {
        let open = async |way: &dyn Way| {
            timeout(SETUP_TIMEOUT, connect_over(way, address, &self.session))
                .await
                .map_err(|_| Problem::Lost)?
        };
        let problem = match open(&*self.way).await {
            Ok(socket) => return Ok((socket, Route::Direct)),
            Err(problem) => problem,
        };
        let online = self.online.borrow_and_update().clone();
        let detour = online.filter(|_| address.is_encrypted());
        let allowed: HashSet<_> = {
            let overview = self.shared.overview.borrow();
            overview.shares.allowed_online().into_iter().collect()
        };
        match detour {
            Some(OnlineWay { way, .. })
                if !allowed.is_empty()
                    && matches!(problem, Problem::Unreachable(_) | Problem::Lost) =>
            {
                Ok((open(&*way).await?, Route::Detour(allowed)))
            }
            _ => Err(problem),
        }
    }

    async fn serve(
        &mut self,
        stream: &mut SplitStream<Socket>,
        answers: &mut Answers,
        route: &mut Route,
        retry: &mut Retry,
    ) -> Result<End, Problem> {
        let mut deadline = Instant::now() + SILENCE_TIMEOUT;
        while self.shared.needs_server() {
            tokio::select! {
                next = timeout_at(deadline, stream.next()) => {
                    match next.map_err(|_| Problem::Lost)? {
                        Some(Ok(Message::Text(text))) => {
                            let message = ServerMessage::from_json(&text)
                                .map_err(|_| Problem::Protocol("unlesbare Nachricht"))?;
                            if let ServerMessage::Fault { fault } = message {
                                return Err(Problem::Fault(fault));
                            }
                            retry.reset();
                            answers.handle(&message);
                        }
                        Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                        _ => return Err(Problem::Lost),
                    }
                    // Auch jedes Lebenszeichen beginnt die Frist von vorn.
                    deadline = Instant::now() + SILENCE_TIMEOUT;
                }
                nudge = self.nudges.recv() => match nudge.ok_or(Problem::Lost)? {
                    Nudge::Send(message) => {
                        let may_send = matches!(route, Route::Direct)
                            || self.shared.overview.borrow().shares.may_take_detour(&message);
                        if may_send {
                            answers.send(&message);
                        }
                    }
                    Nudge::Ended => self.shared.update(|overview| {
                        for message in overview.shares.take_ends() {
                            answers.send(&message);
                        }
                    }),
                    Nudge::Wake => {}
                },
                Ok(()) = self.address.changed() => {
                    retry.reset();
                    // Damit der nächste Versuch nicht wartet.
                    self.address.mark_changed();
                    return Err(Problem::Lost);
                }
                Ok(()) = self.online.changed() => {
                    if let Route::Detour(offered) = route
                        && !self.offer_allowed(offered, answers)
                    {
                        retry.reset();
                        return Err(Problem::Lost);
                    }
                }
            }
        }
        Ok(End::NothingToDo)
    }
}

impl Runner {
    /// Bietet an, was die Person am anderen Gerät inzwischen erlaubt hat. Liefert `false`,
    /// wenn sie etwas nicht mehr erlaubt. Dann muss die Verbindung neu beginnen, denn der
    /// Server darf danach nicht mehr fragen.
    fn offer_allowed(&self, offered: &mut HashSet<Link>, answers: &Answers) -> bool {
        let overview = self.shared.overview.borrow();
        let allowed = overview.shares.allowed_online();
        let is_running = |link: &&Link| {
            let share = overview.shares.get(**link);
            share.is_some_and(|share| !share.is_over())
        };
        if offered
            .iter()
            .filter(is_running)
            .any(|link| !allowed.contains(link))
        {
            return false;
        }
        for link in allowed {
            if offered.insert(link)
                && let Some(offer) = overview.shares.offer(link, now())
            {
                answers.send(&offer);
            }
        }
        true
    }
}

/// Wartet, bis der Hauptserver auf diesem Weg antwortet.
async fn until_answering(way: &dyn Way, address: &Address) {
    loop {
        sleep(DIRECT_EVERY).await;
        if is_answering(way, address).await {
            return;
        }
    }
}

#[derive(Clone, Copy)]
enum Peer {
    /// Seine Adresse im lokalen Netz gilt nicht hier, wenn er nur über ein anderes Gerät zu
    /// erreichen ist.
    MainServer {
        is_detour: bool,
    },
    TempServer,
}

/// Beantwortet die Fragen des Servers auf einer Verbindung.
struct Answers {
    shared: Arc<Shared>,
    peer: Peer,
    messages: mpsc::UnboundedSender<Message>,
    parts: mpsc::Sender<Message>,
    permits: Arc<Semaphore>,
    /// Endet mit der Verbindung. Auf einer neuen fragt der Server noch einmal.
    running: JoinSet<()>,
}

impl Answers {
    fn send(&self, message: &DeviceMessage) {
        // Ist die Verbindung schon weg, zählt der Stand bei der nächsten.
        let _ = self.messages.send(Message::text(message.to_json()));
    }

    fn handle(&mut self, message: &ServerMessage) {
        if let ServerMessage::LocalAddress { address } = message {
            let address = address.clone();
            self.shared.update(|overview| match self.peer {
                Peer::MainServer { is_detour: true } => {}
                Peer::MainServer { .. } => overview.local_address = address,
                Peer::TempServer => {
                    overview.temp_server = Some(TempServerAccess::Connected { address });
                }
            });
            return;
        }
        let (ServerMessage::Read {
            request,
            link,
            file,
            start,
            length,
        }
        | ServerMessage::Checksum {
            request,
            link,
            file,
            start,
            length,
        }) = *message
        else {
            self.shared.update(|overview| match self.peer {
                Peer::MainServer { .. } => overview.shares.apply(message, now()),
                Peer::TempServer => overview.shares.apply_temp_server(message, now()),
            });
            return;
        };
        let wants_content = matches!(message, ServerMessage::Read { .. });
        while self.running.try_join_next().is_some() {}
        let shared = Arc::clone(&self.shared);
        let (messages, parts) = (self.messages.clone(), self.parts.clone());
        let permits = Arc::clone(&self.permits);
        self.running.spawn(async move {
            // Die Frage nach Größe und Zeit wartet nicht auf Stücke, die noch in
            // der Leitung stecken.
            let _permit = match length {
                0 => None,
                _ => permits.acquire_owned().await.ok(),
            };
            let result = if wants_content {
                shared.read(link, file, start, length).await
            } else {
                shared.checksum(link, file, start, length).await
            };
            match result {
                Ok((stamp, content)) => {
                    let header = PartHeader {
                        request,
                        file: stamp,
                    };
                    let part = Message::binary(header.frame(&content));
                    let _ = if length > 0 && wants_content {
                        parts.send(part).await.is_ok()
                    } else {
                        messages.send(part).is_ok()
                    };
                }
                Err(problem) => {
                    let failed = DeviceMessage::Failed { request, problem };
                    let _ = messages.send(Message::text(failed.to_json()));
                }
            }
        });
    }
}

/// Sendet, bis die Verbindung weg ist oder nichts mehr kommen kann. Nachrichten
/// gehen vor.
async fn send_all(
    mut sink: impl Sink<Message, Error = tungstenite::Error> + Unpin,
    mut messages: mpsc::UnboundedReceiver<Message>,
    mut parts: mpsc::Receiver<Message>,
) {
    loop {
        let message = tokio::select! {
            biased;
            Some(message) = messages.recv() => message,
            Some(part) = parts.recv() => part,
            else => break,
        };
        if sink.send(message).await.is_err() {
            return;
        }
    }
    let _ = sink.close().await;
}

#[cfg(test)]
mod tests {
    use std::{fs, path::Path};

    use tempfile::TempDir;
    use tokio::{io::AsyncReadExt, net::TcpListener};
    use tokio_tungstenite::accept_async;

    use super::*;

    fn chosen(folder: &TempDir, content: &str) -> LocalFile {
        let path = folder.path().join("Plan ä.pdf");
        fs::write(&path, content).unwrap();
        LocalFile::new(path).unwrap()
    }

    fn set_time(path: &Path, millis: u64) {
        let file = File::options().write(true).open(path).unwrap();
        let time = UNIX_EPOCH + Duration::from_millis(millis);
        file.set_modified(time).unwrap();
    }

    #[test]
    fn parts_come_from_the_chosen_file() {
        let folder = TempDir::new().unwrap();
        let file = chosen(&folder, "0123456789");
        assert_eq!(file.offered.name, "Plan ä.pdf");
        assert_eq!(file.offered.size, 10);
        let (stamp, content) = file.read(3, 4).unwrap();
        assert_eq!(stamp, file.offered.stamp());
        assert_eq!(content, b"3456");
        assert_eq!(file.read(0, 0).unwrap().1, b"");
        assert_eq!(file.read(10, 0).unwrap().1, b"");

        let empty = folder.path().join("leer");
        fs::write(&empty, "").unwrap();
        let empty = LocalFile::new(empty).unwrap();
        assert_eq!(empty.read(0, 0).unwrap().1, b"");
    }

    #[test]
    fn a_changed_file_is_never_read_on() {
        let folder = TempDir::new().unwrap();
        let path = folder.path().join("Plan ä.pdf");
        let changes: [&dyn Fn(); 3] = [
            // Gleich groß, nur später gespeichert.
            &|| set_time(&path, 5_000),
            &|| {
                fs::write(&path, "012").unwrap();
                set_time(&path, 1_000);
            },
            // So speichern viele Programme.
            &|| {
                let new = folder.path().join("neu");
                fs::write(&new, "abcdefghij").unwrap();
                fs::rename(&new, &path).unwrap();
            },
        ];
        for change in changes {
            fs::write(&path, "0123456789").unwrap();
            set_time(&path, 1_000);
            let file = LocalFile::new(path.clone()).unwrap();
            assert!(file.read(0, 5).is_ok());
            change();
            for length in [0, 3] {
                assert_eq!(file.read(0, length), Err(ReadProblem::FileChanged));
            }
            assert_eq!(file.checksum(0, 3), Err(ReadProblem::FileChanged));
        }
        let file = LocalFile::new(path.clone()).unwrap();
        fs::remove_file(&path).unwrap();
        assert_eq!(file.read(0, 0), Err(ReadProblem::Unreadable));
    }

    #[test]
    fn the_server_gets_no_more_than_a_chunk_and_nothing_past_the_end() {
        let folder = TempDir::new().unwrap();
        let file = chosen(&folder, "0123456789");
        let too_much = Download::MAX_CHUNK + 1;
        assert_eq!(file.read(0, too_much), Err(ReadProblem::Unreadable));
        assert_eq!(file.read(0, u64::MAX), Err(ReadProblem::Unreadable));
        assert_eq!(file.read(8, 3), Err(ReadProblem::FileChanged));
        assert!(file.read(u64::MAX, 1).is_err());
    }

    #[test]
    fn checksums_belong_to_exactly_one_part() {
        let folder = TempDir::new().unwrap();
        let file = chosen(&folder, "0123456789");
        let (stamp, checksum) = file.checksum(2, 3).unwrap();
        assert_eq!(stamp, file.offered.stamp());
        assert_eq!(checksum, blake3::hash(b"234").as_bytes());
        assert_eq!(file.checksum(8, 3), Err(ReadProblem::FileChanged));
        let too_much = CHECKSUM_BLOCK + 1;
        assert_eq!(file.checksum(0, too_much), Err(ReadProblem::Unreadable));
    }

    #[tokio::test]
    async fn the_app_hangs_up_only_after_the_server() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let folder = TempDir::new().unwrap();
        let path = chosen(&folder, "x").path;
        let client = ShareClient::start(&address, "a=b".to_owned()).unwrap();
        let chosen = client.choose(vec![path]).await.unwrap();
        let hour = Duration::from_secs(3600);
        let link = client.share(&chosen.id, None, hour).unwrap();
        let (stream, _) = listener.accept().await.unwrap();
        let mut server = accept_async(stream).await.unwrap();
        assert!(matches!(server.next().await, Some(Ok(Message::Text(_)))));

        client.remove(link);
        let end = DeviceMessage::End { link }.to_json();
        loop {
            match server.next().await.unwrap().unwrap() {
                // Die Anmeldung kann doppelt kommen.
                Message::Text(text) if *text == *end => break,
                Message::Text(_) => {}
                other => panic!("{other:?}"),
            }
        }
        // Noch liest der Server. Legte die App jetzt auf, während etwas zu ihr
        // unterwegs ist, verwürfe Windows auch das Ende des Teilens.
        let hung_up = timeout(Duration::from_millis(300), async {
            let mut bytes = [0; 64];
            while server.get_mut().read(&mut bytes).await.unwrap() > 0 {}
        });
        assert!(hung_up.await.is_err());
    }

    #[tokio::test]
    async fn shares_move_to_the_other_server() {
        let servers = [
            TcpListener::bind("127.0.0.1:0").await.unwrap(),
            TcpListener::bind("127.0.0.1:0").await.unwrap(),
        ];
        let address = |server: &TcpListener| format!("http://{}", server.local_addr().unwrap());
        let folder = TempDir::new().unwrap();
        let path = chosen(&folder, "x").path;
        let client = ShareClient::start(&address(&servers[0]), "a=b".to_owned()).unwrap();
        let chosen = client.choose(vec![path]).await.unwrap();
        let hour = Duration::from_secs(3600);
        client.share(&chosen.id, None, hour).unwrap();
        let offer = async |server: &TcpListener| {
            let (stream, _) = server.accept().await.unwrap();
            let mut socket = accept_async(stream).await.unwrap();
            let Some(Ok(Message::Text(text))) = socket.next().await else {
                panic!("kein Angebot");
            };
            let offer: serde_json::Value = serde_json::from_str(&text).unwrap();
            assert!(offer["key"].is_string(), "{text}");
            (socket, offer["key"].clone())
        };
        let (mut first, key) = offer(&servers[0]).await;
        // Derselbe noch einmal ändert nichts.
        client.use_server(&address(&servers[0])).unwrap();
        client.use_server(&address(&servers[1])).unwrap();
        let (_second, same_key) = timeout(Duration::from_secs(5), offer(&servers[1]))
            .await
            .unwrap();
        // Am Schlüssel hängt der Link.
        assert_eq!(same_key, key);
        while let Some(Ok(_)) = first.next().await {}
        assert!(client.use_server("nichts").is_err());
        assert!(client.is_busy());
    }

    #[tokio::test]
    async fn direct_access_follows_the_current_server() {
        let client = ShareClient::start("https://192.168.0.5", "a=b".to_owned()).unwrap();
        let direct = client.direct();
        let mut overview = direct.overview();
        assert!(!direct.are_needed());
        overview.borrow_and_update();
        client.use_server("https://zwei.example.com").unwrap();
        // Wer den Zugang öffnet, erfährt davon.
        assert!(overview.has_changed().unwrap());
        assert!(direct.are_needed());

        let entered = Some("https://lan.example.com".to_owned());
        client.shared.update(|now| now.local_address = entered);
        assert!(!direct.are_needed());
        client.use_server("https://zwei.example.com").unwrap();
        assert!(!direct.are_needed());
        // Diese Adresse gehört nur zum bisherigen Server.
        client.use_server("https://eins.example.com").unwrap();
        assert!(direct.are_needed());
    }

    #[tokio::test]
    async fn only_the_latest_choice_can_be_shared() {
        let folder = TempDir::new().unwrap();
        let path = chosen(&folder, "x").path;
        let client = ShareClient::start("http://127.0.0.1:9", "a=b".to_owned()).unwrap();
        let hour = Duration::from_secs(3600);
        let share = |id: &str| client.share(id, None, hour);
        assert!(matches!(share(""), Err(ShareError::ChooseAgain)));

        let missing = client.choose(vec![folder.path().join("fehlt")]).await;
        assert!(matches!(missing, Err(ShareError::Unreadable { name, .. }) if name == "fehlt"));
        let directory = client.choose(vec![folder.path().to_owned()]).await;
        assert!(matches!(directory, Err(ShareError::NotAFile { .. })));

        let Ok(first) = client.choose(vec![path.clone()]).await else {
            panic!("die Datei gibt es");
        };
        let shown = serde_json::to_string(&first).unwrap();
        assert!(!shown.contains(folder.path().to_str().unwrap()), "{shown}");
        let Ok(second) = client.choose(vec![path]).await else {
            panic!("die Datei gibt es");
        };
        assert!(matches!(share(&first.id), Err(ShareError::ChooseAgain)));
        // Lehnt der Server ab, geht es mit derselben Auswahl noch einmal.
        let link = share(&second.id).unwrap();
        assert!(share(&second.id).unwrap() != link);
        assert!(client.shared.file(link, 0).is_some());
        assert!(client.shared.file(link, 1).is_none());
        assert!(client.is_busy());
        client.remove(link);
        assert!(client.shared.file(link, 0).is_none());
    }
}
