//! Dateien vom temporären Server laden, auf einer eigenen Verbindung mit
//! [`Purpose::Files`](crate::join::Purpose::Files).
//!
//! Das Gerät fragt nach einem Stück eines Inhalts. Kennt der PC seine Dateiliste noch
//! nicht, zeigt es sie ihm und fragt noch einmal. Danach kommen die Bytes ohne weitere
//! Hülle, so verschlüsselt, wie sie auf dem PC liegen. Den Ablauf beschreibt
//! `docs/TEMPORAERER-SERVER.md`.
//!
//! Neue Inhalte, die der Hauptserver noch nicht hat, bringt das Gerät selbst zum PC. Dort
//! liegen sie offen, denn einen Schlüssel für alle könnte nur der Hauptserver verteilen.
//! Wer sie bekommt, sagt [`Contents::open_new`].
//!
//! Dateien aus Direktnachrichten verschlüsselt vorher das Gerät des Verfassers. Den Schlüssel
//! bekommen die anderen Geräte in den Umschlägen, nie der PC.

use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
    fmt, io,
    ops::{Range, RangeInclusive},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use ep_core::{
    ChatMessage, DevicePass, FileContent, GdtfFile, Id, LanAccess, LanPlace, ObjectRef, Plugin,
    WallTime,
};
use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncSeek, AsyncSeekExt, AsyncWrite, AsyncWriteExt, SeekFrom},
    sync::watch,
    time::timeout,
};

use crate::{
    ContentKey, NewFileList, PublicKey, SignedLanAccess, frame,
    hex::{Hex, IdText},
    lan::EnvelopeId,
    lan_cipher::FileCipher,
    message::to_json,
};

/// Ein Teil einer Dateiliste bleibt weit darunter.
const MAX_MESSAGE: usize = 4 * 1024 * 1024;
/// So viel Text hebt der PC für eine Verbindung höchstens auf, bis die Liste vollständig
/// ist. Das reicht für über eine Million Dateien.
const MAX_LIST: usize = 256 * 1024 * 1024;
/// So lange darf die andere Seite für die nächsten Bytes brauchen.
const PATIENCE: Duration = Duration::from_secs(30);
/// So lange hält der PC eine Verbindung offen, auf der niemand etwas will.
const IDLE: Duration = Duration::from_secs(60);
const CHUNK: usize = 64 * 1024;
/// So viel von einem neuen Inhalt speichert der PC auf einmal.
const NEW_PART: u64 = 1024 * 1024;

/// Was das Gerät schickt.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Question {
    /// Ein Teil der Dateiliste. Darauf antwortet der PC nicht.
    List { part: SignedLanAccess },
    /// Die Bytes von `start` bis vor `end`, gezählt im verschlüsselten Inhalt.
    Load {
        project: IdText,
        /// Von wann die Liste des Geräts ist.
        issued_at: u64,
        content: IdText,
        start: u64,
        end: u64,
    },
    /// Der Inhalt passt nicht zu dem, was der Hauptserver verschlüsselt hat. Der PC kann
    /// das selbst nicht merken, denn ihm fehlt der Schlüssel.
    Damaged {
        project: IdText,
        issued_at: u64,
        content: IdText,
    },
    /// Wie `Load`, für einen Inhalt, den der Hauptserver noch nicht hat. Gezählt wird im
    /// offenen Inhalt.
    LoadNew {
        project: IdText,
        issued_at: u64,
        file: IdText,
        hash: Hex<[u8; 32]>,
        size: u64,
        start: u64,
        end: u64,
    },
    /// Das Gerät hat einen neuen Inhalt für dieses Projekt. Sagt der PC, was ihm fehlt,
    /// folgen genau diese Bytes und darauf noch eine Antwort.
    Offer {
        project: IdText,
        hash: Hex<[u8; 32]>,
        size: u64,
    },
    /// Wie `LoadNew`, für eine Datei an einer Nachricht im Chat eines Projekts. Listen gibt
    /// es dafür nicht. Erst ab [`crate::join::CHAT_FILES_VERSION`].
    LoadAttachment {
        message: IdText,
        hash: Hex<[u8; 32]>,
        size: u64,
        start: u64,
        end: u64,
    },
    /// Wie `Offer`, für den Chat dieses Projekts. Erst ab
    /// [`crate::join::CHAT_FILES_VERSION`].
    OfferAttachment {
        project: IdText,
        hash: Hex<[u8; 32]>,
        size: u64,
    },
    /// Wie `LoadNew`, für eine verschlüsselte Datei zu einem Umschlag dieses Geräts. Gezählt
    /// wird im verschlüsselten Inhalt. Erst ab [`crate::join::DIRECT_FILES_VERSION`].
    LoadSealed {
        envelope: EnvelopeId,
        hash: Hex<[u8; 32]>,
        size: u64,
        start: u64,
        end: u64,
    },
    /// Wie `Offer`, für eine verschlüsselte Datei. Zu welcher Nachricht sie gehört, steht
    /// erst in deren Umschlägen. Erst ab [`crate::join::DIRECT_FILES_VERSION`].
    OfferSealed { hash: Hex<[u8; 32]>, size: u64 },
    /// Wie `LoadNew`, für eine GDTF-Datei oder eine Datei oder ein Bild eines Plugins. Listen
    /// gibt es dafür nicht. Erst ab [`crate::join::LIBRARIES_VERSION`].
    LoadFromLibrary {
        library: Library,
        /// Kennung der GDTF-Datei oder des Plugins.
        entry: IdText,
        hash: Hex<[u8; 32]>,
        size: u64,
        start: u64,
        end: u64,
    },
    /// Wie `Offer`, für die GDTF-Ablage oder ein Plugin. Erst ab
    /// [`crate::join::LIBRARIES_VERSION`].
    OfferToLibrary {
        library: Library,
        hash: Hex<[u8; 32]>,
        size: u64,
    },
}

/// Ablagen, die zu keinem Projekt gehören.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Library {
    Gdtf,
    Plugins,
}

impl Library {
    const fn place(self) -> LanPlace {
        match self {
            Self::Gdtf => LanPlace::Gdtf,
            Self::Plugins => LanPlace::Plugins,
        }
    }

    const fn object(self, id: Id) -> ObjectRef {
        match self {
            Self::Gdtf => GdtfFile::object_with_id(id),
            Self::Plugins => Plugin::object(id),
        }
    }
}

/// Wohin ein neuer Inhalt soll.
#[derive(Clone, Copy)]
enum Goal {
    Place(LanPlace),
    DirectMessages,
}

impl Question {
    /// Wohin ein neuer Inhalt soll, wenn das Gerät einen anbietet.
    const fn offer(&self) -> Option<(Goal, FileContent)> {
        match self {
            Self::Offer {
                project,
                hash,
                size,
            } => Some((
                Goal::Place(LanPlace::Files(project.0)),
                content(hash, *size),
            )),
            Self::OfferAttachment {
                project,
                hash,
                size,
            } => Some((Goal::Place(LanPlace::Chat(project.0)), content(hash, *size))),
            Self::OfferSealed { hash, size } => Some((Goal::DirectMessages, content(hash, *size))),
            Self::OfferToLibrary {
                library,
                hash,
                size,
            } => Some((Goal::Place(library.place()), content(hash, *size))),
            _ => None,
        }
    }
}

const fn content(hash: &Hex<[u8; 32]>, size: u64) -> FileContent {
    FileContent { hash: hash.0, size }
}

/// Was der PC auf alles außer [`Question::List`] antwortet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "answer", rename_all = "snake_case")]
enum Reply {
    /// Danach folgen genau die gewünschten Bytes.
    Found,
    /// Er kennt die Liste noch nicht oder nur eine ältere.
    ListMissing,
    NotAllowed,
    /// Der PC hat den Inhalt nicht oder noch nicht ganz.
    NotHere,
    /// Er holt den Inhalt neu, sobald der Hauptserver wieder da ist. Nach
    /// [`Question::Offer`]: Der neue Inhalt ist ganz da und geprüft.
    Noted,
    /// Ab hier fehlt der neue Inhalt noch.
    Missing {
        start: u64,
    },
    /// Die Festplatte des PCs ist zu voll.
    NoSpace,
    /// Von einer neueren Version.
    #[serde(other)]
    Unknown,
}

/// Die Inhalte auf dem PC.
pub trait Contents {
    type File: AsyncRead + AsyncSeek + Unpin + Send;

    /// Öffnet einen vollständigen verschlüsselten Inhalt und nennt seine Länge.
    fn open(&self, id: Id) -> impl Future<Output = Option<(Self::File, u64)>> + Send;

    /// Ein Gerät hält den Inhalt für beschädigt. Er bleibt, bis es ihn neu gibt, denn das
    /// Gerät kann sich irren.
    fn suspect(&self, id: Id);

    /// Öffnet einen neuen Inhalt von `file` für das Gerät mit diesem Ausweis. `file` ist
    /// eine Datei, eine Nachricht im Chat, eine GDTF-Datei oder ein Plugin. Bei einer Datei
    /// eines Projekts kennt der PC die Liste des Geräts schon.
    fn open_new(
        &self,
        pass: &DevicePass,
        file: ObjectRef,
        content: FileContent,
    ) -> impl Future<Output = Result<Self::File, NoNewContent>> + Send;

    /// Öffnet eine verschlüsselte Datei zu diesem Umschlag für das Gerät mit diesem Ausweis.
    fn open_sealed(
        &self,
        pass: &DevicePass,
        envelope: EnvelopeId,
        sealed: FileContent,
    ) -> impl Future<Output = Result<Self::File, NoNewContent>> + Send;

    /// Nimmt den Teil ab `start` auf und liefert, wie viele Bytes danach da sind. Sind es
    /// alle, ist der Inhalt geprüft. Mit einem leeren Teil lässt sich nachfragen.
    ///
    /// Gezählt wird nur, was `account` selbst gebracht hat. Sonst verriete die Antwort, dass
    /// der Inhalt schon da ist, und niemand müsste zeigen, dass er ihn wirklich hat.
    fn add_new(
        &self,
        account: Id,
        content: FileContent,
        start: u64,
        part: Vec<u8>,
    ) -> impl Future<Output = Result<u64, NotKept>> + Send;
}

/// Warum der PC einen neuen Inhalt nicht herausgibt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoNewContent {
    NotAllowed,
    NotHere,
}

/// Warum der PC einen neuen Inhalt nicht behält.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotKept {
    NoSpace,
    /// Die Prüfsumme passt nicht, oder das Speichern klappt nicht.
    Failed,
}

/// Was der PC über die Geräte weiß, die Dateien von ihm laden.
///
/// Die Listen gelten für alle Verbindungen eines Geräts, solange der PC einspringt.
pub struct Shelf {
    servers: Vec<PublicKey>,
    projects: BTreeSet<Id>,
    now: Arc<dyn Fn() -> WallTime + Send + Sync>,
    /// Die neueste Liste je Gerät und Projekt.
    lists: Mutex<Lists>,
    /// Meldet jede neue Liste.
    news: watch::Sender<()>,
}

impl fmt::Debug for Shelf {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Shelf").finish_non_exhaustive()
    }
}

/// Nach dem Schlüssel des Geräts und dem Projekt.
type Lists = BTreeMap<([u8; 32], Id), Arc<LanAccess>>;

impl Shelf {
    /// `projects` sind die Projekte, für die der PC festgelegt ist.
    pub fn new(
        servers: Vec<PublicKey>,
        projects: BTreeSet<Id>,
        now: Arc<dyn Fn() -> WallTime + Send + Sync>,
    ) -> Self {
        Self {
            servers,
            projects,
            now,
            lists: Mutex::default(),
            news: watch::Sender::default(),
        }
    }

    /// Beantwortet Fragen, bis das Gerät geht. `pass` hat es beim Beitritt gezeigt und
    /// seinen Schlüssel bewiesen.
    pub async fn serve(
        &self,
        mut stream: impl AsyncRead + AsyncWrite + Unpin,
        pass: &DevicePass,
        contents: &impl Contents,
    ) -> io::Result<()> {
        let mut parts = Vec::new();
        let mut size = 0;
        loop {
            let question = timeout(IDLE, frame::read(&mut stream, MAX_MESSAGE)).await??;
            size += question.len();
            let question = serde_json::from_slice(&question).map_err(io::Error::other)?;
            if let Question::List { part } = question {
                if size > MAX_LIST {
                    return Err(too_much());
                }
                parts.push(part);
                continue;
            }
            size = 0;
            if !parts.is_empty() {
                self.learn(&std::mem::take(&mut parts), pass.device);
            }
            if let Some((goal, content)) = question.offer() {
                let reply = if self.takes(pass, goal) {
                    receive_new(&mut stream, contents, pass.account, content).await?
                } else {
                    Reply::NotAllowed
                };
                write(&mut stream, &reply).await?;
                continue;
            }
            match self.answer(question, pass, contents).await {
                Ok((mut file, place)) => {
                    write(&mut stream, &Reply::Found).await?;
                    file.seek(SeekFrom::Start(place.start)).await?;
                    send(&mut stream, file.take(place.end - place.start)).await?;
                }
                Err(reply) => write(&mut stream, &reply).await?,
            }
        }
    }

    fn takes(&self, pass: &DevicePass, goal: Goal) -> bool {
        let Goal::Place(place) = goal else {
            return pass.writes_direct_messages();
        };
        let is_shared = match place {
            LanPlace::Files(project) | LanPlace::Chat(project) => self.projects.contains(&project),
            LanPlace::Gdtf | LanPlace::Plugins => !self.projects.is_empty(),
            LanPlace::Project(_) | LanPlace::Material | LanPlace::Wiki => false,
        };
        is_shared && pass.brings_contents(place)
    }

    /// Liefert die Datei und welche Bytes davon das Gerät will, sonst die Antwort.
    async fn answer<C: Contents>(
        &self,
        question: Question,
        pass: &DevicePass,
        contents: &C,
    ) -> Result<(C::File, Range<u64>), Reply> {
        let access = |project: IdText, issued_at| {
            let access = self.access(pass.device, project.0, issued_at);
            access.ok_or(Reply::ListMissing)
        };
        let may_have = |access: Arc<LanAccess>, content| {
            let is_allowed = access.allows(pass.device, content, (self.now)());
            is_allowed.then_some(()).ok_or(Reply::NotAllowed)
        };
        let fits = |place: &Range<u64>, length| place.start <= place.end && place.end <= length;
        let refused = |reason| match reason {
            NoNewContent::NotAllowed => Reply::NotAllowed,
            NoNewContent::NotHere => Reply::NotHere,
        };
        let open_new = async |file, content: FileContent, place: Range<u64>| {
            if !fits(&place, content.size) {
                return Err(Reply::NotHere);
            }
            let file = contents.open_new(pass, file, content).await;
            Ok((file.map_err(refused)?, place))
        };
        match question {
            Question::Load {
                project,
                issued_at,
                content,
                start,
                end,
            } => {
                may_have(access(project, issued_at)?, content.0)?;
                let place = start..end;
                let file = contents.open(content.0).await;
                let file = file.filter(|(_, length)| fits(&place, *length));
                let (file, _) = file.ok_or(Reply::NotHere)?;
                Ok((file, place))
            }
            Question::Damaged {
                project,
                issued_at,
                content,
            } => {
                may_have(access(project, issued_at)?, content.0)?;
                contents.suspect(content.0);
                Err(Reply::Noted)
            }
            Question::LoadNew {
                project,
                issued_at,
                file,
                hash,
                size,
                start,
                end,
            } => {
                access(project, issued_at)?;
                let object = ObjectRef {
                    project: project.0,
                    object: file.0,
                };
                open_new(object, content(&hash, size), start..end).await
            }
            Question::LoadAttachment {
                message,
                hash,
                size,
                start,
                end,
            } => {
                let message = ChatMessage::object(message.0);
                open_new(message, content(&hash, size), start..end).await
            }
            Question::LoadSealed {
                envelope,
                hash,
                size,
                start,
                end,
            } => {
                let place = start..end;
                if !fits(&place, size) {
                    return Err(Reply::NotHere);
                }
                let sealed = content(&hash, size);
                let file = contents.open_sealed(pass, envelope, sealed).await;
                Ok((file.map_err(refused)?, place))
            }
            Question::LoadFromLibrary {
                library,
                entry,
                hash,
                size,
                start,
                end,
            } => {
                let object = library.object(entry.0);
                open_new(object, content(&hash, size), start..end).await
            }
            // Das ist oben schon erledigt.
            Question::List { .. }
            | Question::Offer { .. }
            | Question::OfferAttachment { .. }
            | Question::OfferSealed { .. }
            | Question::OfferToLibrary { .. } => Err(Reply::Unknown),
        }
    }

    /// Merkt sich die Liste, wenn sie vollständig ist, von einem Hauptserver stammt und
    /// zu diesem Gerät gehört. Eine neuere ersetzt sie nie.
    pub fn learn(&self, parts: &[SignedLanAccess], device: ep_core::PublicKey) {
        let Ok(access) = SignedLanAccess::open_all(parts, &self.servers) else {
            return;
        };
        if access.device != device || !self.projects.contains(&access.project) {
            return;
        }
        let place = (device.0, access.project);
        let is_newer = |known: &Arc<LanAccess>| known.issued_at < access.issued_at;
        {
            let mut lists = self.lists();
            if !lists.get(&place).is_none_or(is_newer) {
                return;
            }
            lists.insert(place, Arc::new(access));
        }
        self.news.send_replace(());
    }

    fn lists(&self) -> MutexGuard<'_, Lists> {
        self.lists.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Meldet jede Liste, die der PC neu kennt.
    pub fn news(&self) -> watch::Receiver<()> {
        self.news.subscribe()
    }

    pub fn now(&self) -> WallTime {
        (self.now)()
    }

    /// Die neueste Liste des Geräts. Ob sie noch gilt, prüft der Aufrufer.
    pub fn list_of(&self, device: ep_core::PublicKey, project: Id) -> Option<Arc<LanAccess>> {
        self.lists().get(&(device.0, project)).cloned()
    }

    /// Wie [`Self::list_of`], mit der Kennung des Geräts.
    pub fn list_of_id(&self, device: Id, project: Id) -> Option<Arc<LanAccess>> {
        let lists = self.lists();
        let mut lists = lists.iter();
        let found = lists.find(|((key, listed), _)| {
            *listed == project && PublicKey::from_bytes(key).is_some_and(|key| key.id() == device)
        });
        found.map(|(_, access)| Arc::clone(access))
    }

    /// Steht das in irgendeiner Liste? Dann kennt es der Hauptserver als Datei oder Ordner,
    /// auch wenn die Person am PC es nicht sehen darf.
    pub fn is_file(&self, object: ObjectRef) -> bool {
        self.lists().iter().any(|((_, project), access)| {
            *project == object.project && access.entries.contains_key(&object.object)
        })
    }

    /// Die Liste des Geräts, wenn sie mindestens so neu ist wie seine eigene.
    fn access(
        &self,
        device: ep_core::PublicKey,
        project: Id,
        issued_at: u64,
    ) -> Option<Arc<LanAccess>> {
        let known = self.list_of(device, project)?;
        (known.issued_at.as_unix_millis() >= issued_at).then_some(known)
    }
}

/// Nimmt den Rest eines neuen Inhalts an, solange der PC ihn braucht.
async fn receive_new(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    contents: &impl Contents,
    account: Id,
    content: FileContent,
) -> io::Result<Reply> {
    let refused = |reason| match reason {
        NotKept::NoSpace => Reply::NoSpace,
        NotKept::Failed => Reply::NotHere,
    };
    let mut start = match contents.add_new(account, content, 0, Vec::new()).await {
        Ok(start) => start,
        Err(reason) => return Ok(refused(reason)),
    };
    if start < content.size {
        write(stream, &Reply::Missing { start }).await?;
    }
    while start < content.size {
        let length = NEW_PART.min(content.size - start);
        let mut part = vec![0; usize::try_from(length).map_err(io::Error::other)?];
        // Die Frist gilt für jedes Stück, nicht für alles zusammen.
        for piece in part.chunks_mut(CHUNK) {
            timeout(PATIENCE, stream.read_exact(piece)).await??;
        }
        let end = start + length;
        start = match contents.add_new(account, content, start, part).await {
            Ok(received) if received == end => received,
            // Zwei Geräte einer Person bringen denselben Inhalt. Eins davon kommt gleich wieder.
            Ok(_) => return Err(io::Error::other("Inhalt kommt schon von woanders")),
            // Der Rest der Bytes ist noch unterwegs. Danach verstünde niemand mehr etwas.
            Err(_) if end < content.size => {
                return Err(io::Error::other("Inhalt nicht gespeichert"));
            }
            Err(reason) => return Ok(refused(reason)),
        };
    }
    Ok(Reply::Noted)
}

async fn send(
    stream: &mut (impl AsyncWrite + Unpin),
    mut file: impl AsyncRead + Unpin,
) -> io::Result<()> {
    let mut chunk = vec![0; CHUNK];
    loop {
        let length = file.read(&mut chunk).await?;
        if length == 0 {
            break;
        }
        timeout(PATIENCE, stream.write_all(&chunk[..length])).await??;
    }
    timeout(PATIENCE, stream.flush()).await?
}

fn too_much() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "Dateiliste zu lang")
}

/// Warum ein Inhalt nicht vom temporären Server kommt.
#[derive(Debug)]
pub enum LoadError {
    /// Die Verbindung brach ab, oder der PC antwortet Unverständliches.
    Lost(io::Error),
    /// Laut Liste darf das Gerät ihn nicht haben.
    NotAllowed,
    /// Der PC hat ihn nicht oder noch nicht ganz.
    NotHere,
    /// Es kam etwas anderes an, als der Hauptserver verschlüsselt hat.
    Damaged,
    /// Auf dem PC ist kein Platz für einen neuen Inhalt.
    NoSpace,
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Lost(_) => "Die Verbindung zum temporären Server ist abgebrochen",
            Self::NotAllowed => {
                "Der temporäre Server darf dir diese Datei nicht geben. Sie wartet auf den \
                 Hauptserver"
            }
            Self::NotHere => {
                "Der temporäre Server hat diese Datei nicht. Sie wartet auf den Hauptserver"
            }
            Self::Damaged => "Die Datei kam vom temporären Server beschädigt an",
            Self::NoSpace => "Auf dem temporären Server ist nicht genug Platz",
        })
    }
}

impl Error for LoadError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Lost(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for LoadError {
    fn from(error: io::Error) -> Self {
        Self::Lost(error)
    }
}

/// Fragt den PC nach den Stücken, in denen `plain` liegt, und zeigt ihm wenn nötig die
/// Liste. Danach liefert `stream` genau diese Stücke, siehe [`Pieces`].
pub async fn ask(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    list: &NewFileList,
    key: &ContentKey,
    plain: &Range<u64>,
) -> Result<(), LoadError> {
    let cipher = cipher(key)?;
    let pieces = pieces(&cipher, plain);
    let load = Question::Load {
        project: IdText(list.known.project()),
        issued_at: list.known.issued_at(),
        content: IdText(key.id),
        start: cipher.sealed(*pieces.start()).start,
        end: cipher.sealed(*pieces.end()).end,
    };
    match question(stream, Some(list), &load).await? {
        Reply::Found => Ok(()),
        _ => Err(unexpected()),
    }
}

/// Wie [`ask`], für einen Inhalt, den der Hauptserver noch nicht hat. Danach liefert
/// `stream` genau die Bytes aus `range`.
pub async fn ask_new(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    list: &NewFileList,
    file: ObjectRef,
    content: FileContent,
    range: &Range<u64>,
) -> Result<(), LoadError> {
    let load = Question::LoadNew {
        project: IdText(list.known.project()),
        issued_at: list.known.issued_at(),
        file: IdText(file.object),
        hash: Hex(content.hash),
        size: content.size,
        start: range.start,
        end: range.end,
    };
    match question(stream, Some(list), &load).await? {
        Reply::Found => Ok(()),
        _ => Err(unexpected()),
    }
}

/// Wie [`ask_new`], für eine Datei an der Nachricht `message`.
pub async fn ask_attachment(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    message: Id,
    content: FileContent,
    range: &Range<u64>,
) -> Result<(), LoadError> {
    let load = Question::LoadAttachment {
        message: IdText(message),
        hash: Hex(content.hash),
        size: content.size,
        start: range.start,
        end: range.end,
    };
    match question(stream, None, &load).await? {
        Reply::Found => Ok(()),
        _ => Err(unexpected()),
    }
}

/// Wie [`ask_new`], für eine Datei aus der GDTF-Ablage oder von einem Plugin.
pub async fn ask_library(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    object: ObjectRef,
    content: FileContent,
    range: &Range<u64>,
) -> Result<(), LoadError> {
    let library = match LanPlace::library_of(object) {
        Some(LanPlace::Gdtf) => Library::Gdtf,
        Some(LanPlace::Plugins) => Library::Plugins,
        _ => return Err(LoadError::NotAllowed),
    };
    let load = Question::LoadFromLibrary {
        library,
        entry: IdText(object.object),
        hash: Hex(content.hash),
        size: content.size,
        start: range.start,
        end: range.end,
    };
    match question(stream, None, &load).await? {
        Reply::Found => Ok(()),
        _ => Err(unexpected()),
    }
}

/// Fragt nach den Stücken von `sealed`, in denen `plain` liegt. Danach liefert `stream` genau
/// diese Stücke, siehe [`Pieces`].
pub async fn ask_sealed(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    envelope: EnvelopeId,
    sealed: FileContent,
    key: &ContentKey,
    plain: &Range<u64>,
) -> Result<(), LoadError> {
    let cipher = cipher(key)?;
    let pieces = pieces(&cipher, plain);
    let load = Question::LoadSealed {
        envelope,
        hash: Hex(sealed.hash),
        size: sealed.size,
        start: cipher.sealed(*pieces.start()).start,
        end: cipher.sealed(*pieces.end()).end,
    };
    match question(stream, None, &load).await? {
        Reply::Found => Ok(()),
        _ => Err(unexpected()),
    }
}

/// Bringt dem PC eine verschlüsselte Datei. `open` liefert sie ab der genannten Stelle.
/// Danach hat er sie ganz.
pub async fn give_sealed<R: AsyncRead + Unpin>(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    sealed: FileContent,
    open: impl AsyncFnOnce(u64) -> Result<Sealing<R>, LoadError>,
) -> Result<(), LoadError> {
    let offer = Question::OfferSealed {
        hash: Hex(sealed.hash),
        size: sealed.size,
    };
    write(stream, &offer).await?;
    let mut reply = read_reply(stream).await?;
    if let Reply::Missing { start } = reply
        && start < sealed.size
    {
        let mut sealing = open(start).await?;
        while let Some(piece) = sealing.next().await? {
            timeout(PATIENCE, stream.write_all(&piece))
                .await
                .map_err(io::Error::from)??;
        }
        let flushed = timeout(PATIENCE, stream.flush()).await;
        flushed.map_err(io::Error::from)??;
        reply = read_reply(stream).await?;
    }
    taken(reply)
}

/// Hat der PC den angebotenen Inhalt jetzt ganz?
fn taken(reply: Reply) -> Result<(), LoadError> {
    match reply {
        Reply::Noted => Ok(()),
        Reply::NotAllowed => Err(LoadError::NotAllowed),
        Reply::NotHere => Err(LoadError::Damaged),
        Reply::NoSpace => Err(LoadError::NoSpace),
        _ => Err(unexpected()),
    }
}

/// Verschlüsselt eine Datei Stück für Stück.
///
/// Mit demselben Schlüssel kommt immer dasselbe heraus. Darum geht es nach einem Abbruch
/// mittendrin weiter.
pub struct Sealing<R> {
    file: R,
    cipher: FileCipher,
    number: u32,
    /// So viel vom ersten Stück ist schon beim PC.
    skip: usize,
}

impl<R: AsyncRead + AsyncSeek + Unpin> Sealing<R> {
    /// Beginnt bei `start`, gezählt im verschlüsselten Inhalt.
    pub async fn new(mut file: R, key: &ContentKey, start: u64) -> Result<Self, LoadError> {
        let cipher = cipher(key)?;
        let number = cipher.piece_at(start);
        file.seek(SeekFrom::Start(cipher.plain(number).start))
            .await?;
        let skip = start.saturating_sub(cipher.sealed(number).start);
        Ok(Self {
            file,
            cipher,
            number,
            skip: usize::try_from(skip).unwrap_or(usize::MAX),
        })
    }
}

impl<R: AsyncRead + Unpin> Sealing<R> {
    /// Das nächste Stück. `None`, wenn alles da ist.
    pub async fn next(&mut self) -> Result<Option<Vec<u8>>, LoadError> {
        if self.number == self.cipher.pieces() {
            return Ok(None);
        }
        let plain = self.cipher.plain(self.number);
        let length = usize::try_from(plain.end - plain.start).unwrap_or_default();
        let mut piece = vec![0; length];
        self.file.read_exact(&mut piece).await?;
        let sealed = self.cipher.seal(self.number, &mut piece);
        sealed.map_err(|_| LoadError::Damaged)?;
        piece.drain(..std::mem::take(&mut self.skip).min(piece.len()));
        self.number += 1;
        Ok(Some(piece))
    }
}

/// Bringt dem PC einen neuen Inhalt für die Dateien oder den Chat eines Projekts, die
/// GDTF-Ablage oder ein Plugin. `open` liefert ihn ab der genannten Stelle. Danach hat ihn
/// der PC ganz.
pub async fn give<R: AsyncRead + Unpin>(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    place: LanPlace,
    content: FileContent,
    open: impl AsyncFnOnce(u64) -> io::Result<R>,
) -> Result<(), LoadError> {
    let (hash, size) = (Hex(content.hash), content.size);
    let to_library = |library| Question::OfferToLibrary {
        library,
        hash: Hex(content.hash),
        size,
    };
    let offer = match place {
        LanPlace::Gdtf => to_library(Library::Gdtf),
        LanPlace::Plugins => to_library(Library::Plugins),
        LanPlace::Files(project) => Question::Offer {
            project: IdText(project),
            hash,
            size,
        },
        LanPlace::Chat(project) => Question::OfferAttachment {
            project: IdText(project),
            hash,
            size,
        },
        LanPlace::Project(_) | LanPlace::Material | LanPlace::Wiki => {
            return Err(LoadError::NotAllowed);
        }
    };
    write(stream, &offer).await?;
    let mut reply = read_reply(stream).await?;
    if let Reply::Missing { start } = reply
        && start < content.size
    {
        let rest = content.size - start;
        send(stream, open(start).await?.take(rest)).await?;
        reply = read_reply(stream).await?;
    }
    taken(reply)
}

/// Sagt dem PC, dass sein Inhalt zu `key` beschädigt ist.
pub async fn report_damage(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    list: &NewFileList,
    key: &ContentKey,
) -> Result<(), LoadError> {
    let damaged = Question::Damaged {
        project: IdText(list.known.project()),
        issued_at: list.known.issued_at(),
        content: IdText(key.id),
    };
    match question(stream, Some(list), &damaged).await? {
        Reply::Noted => Ok(()),
        _ => Err(unexpected()),
    }
}

/// Liefert nur [`Reply::Found`] oder [`Reply::Noted`].
async fn question(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    list: Option<&NewFileList>,
    question: &Question,
) -> Result<Reply, LoadError> {
    let mut has_shown = false;
    loop {
        write(stream, question).await?;
        match (read_reply(stream).await?, list) {
            (reply @ (Reply::Found | Reply::Noted), _) => return Ok(reply),
            (Reply::ListMissing, Some(list)) if !has_shown => {
                has_shown = true;
                for part in &list.access {
                    write(stream, &Question::List { part: part.clone() }).await?;
                }
            }
            (Reply::ListMissing | Reply::NotAllowed, _) => return Err(LoadError::NotAllowed),
            (Reply::NotHere, _) => return Err(LoadError::NotHere),
            (Reply::Missing { .. } | Reply::NoSpace | Reply::Unknown, _) => {
                return Err(unexpected());
            }
        }
    }
}

async fn read_reply(stream: &mut (impl AsyncRead + Unpin)) -> Result<Reply, LoadError> {
    let reply = timeout(PATIENCE, frame::read(stream, MAX_MESSAGE)).await;
    let reply = reply.map_err(io::Error::from)??;
    Ok(serde_json::from_slice(&reply).map_err(io::Error::other)?)
}

fn unexpected() -> LoadError {
    io::Error::other("unerwartete Antwort").into()
}

async fn write(stream: &mut (impl AsyncWrite + Unpin), message: &impl Serialize) -> io::Result<()> {
    let text = to_json(message);
    timeout(PATIENCE, frame::write(stream, &text, MAX_MESSAGE)).await?
}

/// Öffnet die Stücke, in denen `plain` liegt, und liefert genau `plain`.
///
/// Verändertes fällt auf, solange den Schlüssel nur der Hauptserver und ehrliche Geräte
/// haben. Wer den ganzen Inhalt lädt, muss deshalb noch die Prüfsumme vergleichen.
pub struct Pieces<R> {
    sealed: R,
    cipher: FileCipher,
    numbers: RangeInclusive<u32>,
    plain: Range<u64>,
}

impl<R: AsyncRead + Unpin> Pieces<R> {
    /// `sealed` steht schon am Anfang des ersten Stücks.
    pub fn new(sealed: R, key: &ContentKey, plain: Range<u64>) -> Result<Self, LoadError> {
        let cipher = cipher(key)?;
        Ok(Self {
            sealed,
            numbers: pieces(&cipher, &plain),
            cipher,
            plain,
        })
    }

    /// `None`, wenn alles da ist.
    pub async fn next(&mut self) -> Result<Option<Vec<u8>>, LoadError> {
        let Some(number) = self.numbers.next() else {
            return Ok(None);
        };
        let place = self.cipher.sealed(number);
        // Ein Stück ist höchstens 64 KiB und ein paar Bytes lang.
        let mut piece = vec![0; usize::try_from(place.end - place.start).unwrap_or_default()];
        let reading = timeout(PATIENCE, self.sealed.read_exact(&mut piece));
        reading.await.map_err(io::Error::from)??;
        let opened = self.cipher.open(number, &mut piece);
        opened.map_err(|_| LoadError::Damaged)?;
        let place = self.cipher.plain(number);
        let within = |at: u64| {
            let at = at.clamp(place.start, place.end) - place.start;
            usize::try_from(at).unwrap_or(piece.len())
        };
        let (start, end) = (within(self.plain.start), within(self.plain.end));
        piece.truncate(end);
        piece.drain(..start);
        Ok(Some(piece))
    }

    /// Die Verbindung für die nächste Frage, wenn alles da ist.
    pub fn into_inner(self) -> R {
        self.sealed
    }
}

/// Wo die Stücke für `plain` im verschlüsselten Inhalt beginnen.
pub fn sealed_start(key: &ContentKey, plain: &Range<u64>) -> Result<u64, LoadError> {
    let cipher = cipher(key)?;
    Ok(cipher.sealed(*pieces(&cipher, plain).start()).start)
}

fn cipher(key: &ContentKey) -> Result<FileCipher, LoadError> {
    FileCipher::new(&key.key, key.content.size).ok_or(LoadError::Damaged)
}

/// Immer mindestens eins, auch bei einer leeren Datei.
fn pieces(cipher: &FileCipher, plain: &Range<u64>) -> RangeInclusive<u32> {
    let last = plain.end.saturating_sub(1).max(plain.start);
    cipher.piece_of(plain.start)..=cipher.piece_of(last)
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use ep_core::{AccountName, Permission};
    use tokio::io::duplex;

    use super::*;
    use crate::{
        SecretKey,
        lan_cipher::{PIECE, sealed_size},
    };

    const GALA: Id = Id::from_u128(10);
    const PLAN: Id = Id::from_u128(20);
    const ARCHIVE: Id = Id::from_u128(21);
    const FOLDER: Id = Id::from_u128(22);
    const NOW: u64 = 1_000_000;
    const ENVELOPE: EnvelopeId = EnvelopeId {
        change: Id::from_u128(30),
        from_device: Id::from_u128(31),
    };
    /// Größeres passt nicht auf den PC.
    const ROOM: u64 = 3 * NEW_PART;

    fn secret(number: u8) -> SecretKey {
        SecretKey::from_bytes(&[number; 32])
    }

    fn file(size: u64) -> Vec<u8> {
        (0..size).map(|place| (place % 251) as u8).collect()
    }

    fn key(id: Id, size: u64) -> ContentKey {
        ContentKey {
            id,
            content: FileContent {
                hash: [1; 32],
                size,
            },
            key: [7; 32],
            show_only: false,
        }
    }

    fn list(device: u8, server: u8, project: Id, issued_at: u64, ids: &[Id]) -> NewFileList {
        let issued_at = WallTime::from_unix_millis(issued_at);
        let access = LanAccess {
            device: secret(device).public().into(),
            project,
            issued_at,
            valid_until: LanAccess::end(issued_at),
            sees_all: false,
            entries: BTreeMap::new(),
            contents: BTreeSet::new(),
        };
        let keys = ids.iter().map(|id| key(*id, 5)).collect();
        NewFileList::issue(access, keys, &secret(server), None).unwrap()
    }

    fn sealed(key: &ContentKey, bytes: &[u8]) -> Vec<u8> {
        let cipher = cipher(key).unwrap();
        let mut sealed = Vec::new();
        for number in 0..cipher.pieces() {
            let place = cipher.plain(number);
            let mut piece = bytes[place.start as usize..place.end as usize].to_vec();
            cipher.seal(number, &mut piece).unwrap();
            sealed.extend(piece);
        }
        sealed
    }

    fn shelf(now: u64) -> Shelf {
        let now = move || WallTime::from_unix_millis(now);
        Shelf::new(vec![secret(1).public()], [GALA].into(), Arc::new(now))
    }

    struct OnlyPlan {
        stored: Vec<u8>,
        suspected: Mutex<Vec<Id>>,
        new: Mutex<BTreeMap<[u8; 32], Vec<u8>>>,
    }

    impl OnlyPlan {
        fn new(stored: &[u8]) -> Self {
            Self {
                stored: stored.to_vec(),
                suspected: Mutex::default(),
                new: Mutex::default(),
            }
        }
    }

    fn pass(device: u8) -> DevicePass {
        DevicePass {
            device: secret(device).public().into(),
            account: Id::from_u128(7),
            name: AccountName::new("Alex").unwrap(),
            is_admin: false,
            permissions: [
                Permission::ReadFiles,
                Permission::WriteFiles,
                Permission::WriteChat,
                Permission::WriteDirect,
                Permission::WriteGdtf,
                Permission::WritePlugins,
            ]
            .into_iter()
            .collect(),
            in_projects: BTreeMap::new(),
            downloads_everywhere: false,
            issued_at: WallTime::from_unix_millis(NOW),
            valid_until: WallTime::from_unix_millis(u64::MAX),
            temp_server: None,
        }
    }

    impl Contents for OnlyPlan {
        type File = Cursor<Vec<u8>>;

        async fn open(&self, id: Id) -> Option<(Self::File, u64)> {
            let length = self.stored.len() as u64;
            (id == PLAN).then(|| (Cursor::new(self.stored.clone()), length))
        }

        fn suspect(&self, id: Id) {
            self.suspected.lock().unwrap().push(id);
        }

        /// Die neue Datei gehört in [`FOLDER`], und der ist für alle da.
        async fn open_new(
            &self,
            _: &DevicePass,
            file: ObjectRef,
            content: FileContent,
        ) -> Result<Self::File, NoNewContent> {
            if file.object != FOLDER {
                return Err(NoNewContent::NotAllowed);
            }
            let new = self.new.lock().unwrap();
            let bytes = new.get(&content.hash).ok_or(NoNewContent::NotHere)?;
            Ok(Cursor::new(bytes.clone()))
        }

        /// Zu einem Umschlag gehört hier alles, was jemand für Alex' Gerät gebracht hat.
        async fn open_sealed(
            &self,
            pass: &DevicePass,
            envelope: EnvelopeId,
            sealed: FileContent,
        ) -> Result<Self::File, NoNewContent> {
            if envelope != ENVELOPE || pass.device != secret(2).public().into() {
                return Err(NoNewContent::NotAllowed);
            }
            let new = self.new.lock().unwrap();
            let bytes = new.get(&sealed.hash).ok_or(NoNewContent::NotHere)?;
            Ok(Cursor::new(bytes.clone()))
        }

        async fn add_new(
            &self,
            _: Id,
            content: FileContent,
            start: u64,
            part: Vec<u8>,
        ) -> Result<u64, NotKept> {
            if content.size > ROOM {
                return Err(NotKept::NoSpace);
            }
            let mut new = self.new.lock().unwrap();
            let bytes = new.entry(content.hash).or_default();
            assert!(part.is_empty() || bytes.len() as u64 == start);
            bytes.extend(part);
            let is_whole = bytes.len() as u64 == content.size;
            if is_whole && *blake3::hash(bytes).as_bytes() != content.hash {
                return Err(NotKept::Failed);
            }
            Ok(bytes.len() as u64)
        }
    }

    /// Lädt als Gerät `device` von einem PC, der nur den Plan hat.
    async fn load(
        shelf: &Shelf,
        device: u8,
        list: &NewFileList,
        key: &ContentKey,
        stored: &[u8],
        plain: Range<u64>,
    ) -> Result<Vec<u8>, LoadError> {
        let (mut guest, pc) = duplex(1024);
        let contents = OnlyPlan::new(stored);
        let pass = pass(device);
        let serving = shelf.serve(pc, &pass, &contents);
        let loading = async {
            let mut loaded = Vec::new();
            // Zweimal auf derselben Verbindung.
            for _ in 0..2 {
                loaded.clear();
                ask(&mut guest, list, key, &plain).await?;
                let mut pieces = Pieces::new(&mut guest, key, plain.clone())?;
                while let Some(piece) = pieces.next().await? {
                    loaded.extend(piece);
                }
            }
            Ok(loaded)
        };
        tokio::select! {
            ended = serving => panic!("{ended:?}"),
            result = loading => result,
        }
    }

    #[tokio::test]
    async fn any_part_of_a_file_arrives_unchanged() {
        let list = list(2, 1, GALA, NOW, &[PLAN]);
        let shelf = shelf(NOW);
        for size in [0, 5, PIECE, 3 * PIECE + 9] {
            let (bytes, key) = (file(size), key(PLAN, size));
            let stored = sealed(&key, &bytes);
            for plain in [
                0..size,
                0..size.min(1),
                size / 2..size,
                size.min(PIECE - 1)..size.min(PIECE + 1),
            ] {
                let loaded = load(&shelf, 2, &list, &key, &stored, plain.clone()).await;
                let wanted = &bytes[plain.start as usize..plain.end as usize];
                assert!(loaded.unwrap() == wanted, "{size} Bytes, {plain:?}");
            }
        }
    }

    #[tokio::test]
    async fn only_a_genuine_own_and_valid_list_opens_the_shelf() {
        let key = key(PLAN, 5);
        let stored = sealed(&key, b"Plan!");
        let try_load = async |shelf: &Shelf, device, list: &NewFileList| {
            load(shelf, device, list, &key, &stored, 0..5).await
        };
        let good = list(2, 1, GALA, NOW, &[PLAN]);
        let new = shelf(NOW);
        assert_eq!(try_load(&new, 2, &good).await.unwrap(), b"Plan!");
        // Die Liste eines anderen Geräts hilft niemandem.
        let refused = |result| matches!(result, Err(LoadError::NotAllowed));
        assert!(refused(try_load(&new, 3, &good).await));
        for wrong in [
            list(2, 9, GALA, NOW + 1, &[PLAN]),
            list(2, 1, Id::from_u128(11), NOW, &[PLAN]),
            list(2, 1, GALA, NOW + 1, &[ARCHIVE]),
        ] {
            assert!(refused(try_load(&new, 2, &wrong).await));
        }
        // Eine neuere Liste ohne den Plan gilt weiter, auch wenn das Gerät eine alte zeigt.
        assert!(refused(try_load(&new, 2, &good).await));
        let end = LanAccess::end(WallTime::from_unix_millis(NOW));
        let late = shelf(end.as_unix_millis());
        assert!(refused(try_load(&late, 2, &good).await));
    }

    #[tokio::test]
    async fn missing_and_changed_contents_are_noticed() {
        let list = list(2, 1, GALA, NOW, &[PLAN, ARCHIVE]);
        let shelf = shelf(NOW);
        let (plan, archive) = (key(PLAN, 5), key(ARCHIVE, 5));
        let mut stored = sealed(&plan, b"Plan!");
        let missing = load(&shelf, 2, &list, &archive, &stored, 0..5).await;
        assert!(matches!(missing, Err(LoadError::NotHere)));
        let short = load(&shelf, 2, &list, &plan, &stored[1..], 0..5).await;
        assert!(matches!(short, Err(LoadError::NotHere)));
        stored[0] ^= 1;
        let changed = load(&shelf, 2, &list, &plan, &stored, 0..5).await;
        assert!(matches!(changed, Err(LoadError::Damaged)));
    }

    #[tokio::test]
    async fn only_who_may_load_a_content_can_report_it() {
        let list = list(2, 1, GALA, NOW, &[PLAN]);
        let shelf = shelf(NOW);
        let contents = OnlyPlan::new(b"");
        let (mut guest, pc) = duplex(1024);
        let pass = pass(2);
        let serving = shelf.serve(pc, &pass, &contents);
        let reporting = async {
            let refused = report_damage(&mut guest, &list, &key(ARCHIVE, 5)).await;
            assert!(matches!(refused, Err(LoadError::NotAllowed)));
            report_damage(&mut guest, &list, &key(PLAN, 5))
                .await
                .unwrap();
        };
        tokio::select! {
            ended = serving => panic!("{ended:?}"),
            () = reporting => {}
        }
        assert_eq!(*contents.suspected.lock().unwrap(), [PLAN]);
    }

    fn content_of(bytes: &[u8]) -> FileContent {
        FileContent {
            hash: *blake3::hash(bytes).as_bytes(),
            size: bytes.len() as u64,
        }
    }

    /// Bringt `bytes` als `content` zum PC und lädt danach einen Teil davon wieder.
    async fn give_and_load(
        pass: &DevicePass,
        contents: &OnlyPlan,
        place: LanPlace,
        content: FileContent,
        bytes: &[u8],
        file: Id,
    ) -> Result<Vec<u8>, LoadError> {
        let list = list(2, 1, GALA, NOW, &[]);
        let shelf = shelf(NOW);
        let (mut guest, pc) = duplex(1024);
        let serving = shelf.serve(pc, pass, contents);
        let using = async {
            let rest = async |start: u64| Ok(Cursor::new(bytes[start as usize..].to_vec()));
            give(&mut guest, place, content, rest).await?;
            // Beim zweiten Mal braucht der PC nichts mehr.
            let nothing = async |_| -> io::Result<Cursor<Vec<u8>>> { panic!("schon da") };
            give(&mut guest, place, content, nothing).await?;
            let range = content.size / 2..content.size;
            let mut part = vec![0; (range.end - range.start) as usize];
            for _ in 0..2 {
                if let LanPlace::Files(project) = place {
                    let file = ObjectRef {
                        project,
                        object: file,
                    };
                    ask_new(&mut guest, &list, file, content, &range).await?;
                } else if place == LanPlace::Gdtf {
                    let file = GdtfFile::object_with_id(file);
                    ask_library(&mut guest, file, content, &range).await?;
                } else if place == LanPlace::Plugins {
                    ask_library(&mut guest, Plugin::object(file), content, &range).await?;
                } else {
                    ask_attachment(&mut guest, file, content, &range).await?;
                }
                guest.read_exact(&mut part).await?;
            }
            Ok(part)
        };
        tokio::select! {
            ended = serving => panic!("{ended:?}"),
            result = using => result,
        }
    }

    #[tokio::test]
    async fn new_contents_reach_the_pc_and_others() {
        let places = [
            LanPlace::Files(GALA),
            LanPlace::Chat(GALA),
            LanPlace::Gdtf,
            LanPlace::Plugins,
        ];
        let sizes = [0, 5, NEW_PART, 2 * NEW_PART + 9];
        for (place, size) in places.into_iter().flat_map(|p| sizes.map(|size| (p, size))) {
            let bytes = file(size);
            let (content, contents) = (content_of(&bytes), OnlyPlan::new(b""));
            // Beim ersten Versuch kam nur ein Teil an.
            let first = bytes[..bytes.len() / 3].to_vec();
            contents.new.lock().unwrap().insert(content.hash, first);
            let loaded = give_and_load(&pass(2), &contents, place, content, &bytes, FOLDER).await;
            assert!(loaded.unwrap() == bytes[bytes.len() / 2..], "{size}");
        }
    }

    #[tokio::test]
    async fn pc_refuses_what_it_may_not_or_cannot_keep() {
        let bytes = file(9);
        let content = content_of(&bytes);
        let try_it = async |pass: DevicePass, place, content, file| {
            let contents = OnlyPlan::new(b"");
            give_and_load(&pass, &contents, place, content, &bytes, file).await
        };
        let (files, chat) = (LanPlace::Files(GALA), LanPlace::Chat(GALA));
        let with = |permission| {
            let mut pass = pass(2);
            pass.permissions = [permission].into_iter().collect();
            pass
        };
        assert!(try_it(pass(2), files, content, FOLDER).await.is_ok());
        // Ob das Gerät die Nachricht lesen darf, prüft erst das Laden.
        let writer = with(Permission::WriteChat);
        assert!(try_it(writer, chat, content, FOLDER).await.is_ok());
        let other = Id::from_u128(11);
        for (pass, place, file) in [
            (with(Permission::ReadFiles), files, FOLDER),
            (pass(2), LanPlace::Files(other), FOLDER),
            (pass(2), files, PLAN),
            (with(Permission::ReadChat), chat, FOLDER),
            (with(Permission::WriteFiles), chat, FOLDER),
            (pass(2), LanPlace::Chat(other), FOLDER),
            (pass(2), chat, PLAN),
            (pass(2), LanPlace::Project(GALA), FOLDER),
            (with(Permission::ReadGdtf), LanPlace::Gdtf, FOLDER),
            (with(Permission::WritePlugins), LanPlace::Gdtf, FOLDER),
            (pass(2), LanPlace::Gdtf, PLAN),
            (with(Permission::ReadPlugins), LanPlace::Plugins, FOLDER),
            (with(Permission::WriteGdtf), LanPlace::Plugins, FOLDER),
            (pass(2), LanPlace::Plugins, PLAN),
        ] {
            let result = try_it(pass, place, content, file).await;
            assert!(matches!(result, Err(LoadError::NotAllowed)), "{result:?}");
        }
        // Die Ablagen gehören zu keinem Projekt. Stellt der PC gar nichts bereit, fehlen sie.
        let now = || WallTime::from_unix_millis(NOW);
        let empty = Shelf::new(vec![secret(1).public()], [].into(), Arc::new(now));
        for place in [LanPlace::Gdtf, LanPlace::Plugins] {
            let (mut guest, pc) = duplex(1024);
            let (pass, contents) = (pass(2), OnlyPlan::new(b""));
            let rest = async |_| -> io::Result<Cursor<Vec<u8>>> { panic!("nicht erlaubt") };
            tokio::select! {
                ended = empty.serve(pc, &pass, &contents) => panic!("{ended:?}"),
                result = give(&mut guest, place, content, rest) => {
                    assert!(matches!(result, Err(LoadError::NotAllowed)), "{result:?}");
                }
            }
        }
        let wrong = FileContent {
            hash: [1; 32],
            ..content
        };
        let result = try_it(pass(2), files, wrong, FOLDER).await;
        assert!(matches!(result, Err(LoadError::Damaged)), "{result:?}");
        let large = FileContent {
            size: ROOM + 1,
            ..content
        };
        let result = try_it(pass(2), files, large, FOLDER).await;
        assert!(matches!(result, Err(LoadError::NoSpace)), "{result:?}");
    }

    #[tokio::test]
    async fn sealed_files_reach_the_pc_and_open_only_with_the_key() {
        for size in [0, 5, PIECE, 2 * PIECE + 9] {
            let bytes = file(size);
            let key = direct_key(&bytes);
            let mut all = Vec::new();
            let mut sealing = Sealing::new(Cursor::new(&bytes), &key, 0).await.unwrap();
            while let Some(piece) = sealing.next().await.unwrap() {
                all.extend(piece);
            }
            let sealed = content_of(&all);
            assert_eq!(Some(sealed.size), sealed_size(size));
            // Mal kam vorher nichts an, mal ein Teil mitten in einem Stück, mal fast alles.
            for arrived in [0, all.len() / 3, all.len() - 1] {
                let contents = OnlyPlan::new(b"");
                let first = all[..arrived].to_vec();
                contents.new.lock().unwrap().insert(sealed.hash, first);
                let loaded = give_and_load_sealed(&pass(2), &contents, sealed, &key, &bytes).await;
                assert!(loaded.unwrap() == bytes[bytes.len() / 2..], "{size}");
                assert!(contents.new.lock().unwrap()[&sealed.hash] == all);
            }
        }
    }

    #[tokio::test]
    async fn sealed_files_need_the_right_to_write_and_an_own_envelope() {
        let bytes = file(9);
        let key = direct_key(&bytes);
        let mut sealing = Sealing::new(Cursor::new(&bytes), &key, 0).await.unwrap();
        let all = sealing.next().await.unwrap().unwrap();
        let try_it = async |pass: DevicePass| {
            let contents = OnlyPlan::new(b"");
            let result =
                give_and_load_sealed(&pass, &contents, content_of(&all), &key, &bytes).await;
            let came = !contents.new.lock().unwrap().is_empty();
            (matches!(result, Err(LoadError::NotAllowed)), came)
        };
        let mut reader = pass(2);
        reader.permissions = [Permission::ReadDirect].into_iter().collect();
        assert_eq!(try_it(reader).await, (true, false));
        // Bringen darf es jedes Gerät, holen nur eines mit Umschlag.
        assert_eq!(try_it(pass(3)).await, (true, true));
    }

    fn direct_key(bytes: &[u8]) -> ContentKey {
        ContentKey {
            id: Id::from_u128(30),
            content: content_of(bytes),
            key: [7; 32],
            show_only: false,
        }
    }

    async fn give_and_load_sealed(
        pass: &DevicePass,
        contents: &OnlyPlan,
        sealed: FileContent,
        key: &ContentKey,
        bytes: &[u8],
    ) -> Result<Vec<u8>, LoadError> {
        let shelf = shelf(NOW);
        let (mut guest, pc) = duplex(1024);
        let serving = shelf.serve(pc, pass, contents);
        let using = async {
            let sealing = async |start| Sealing::new(Cursor::new(bytes), key, start).await;
            give_sealed(&mut guest, sealed, sealing).await?;
            let nothing = async |_| -> Result<Sealing<Cursor<&[u8]>>, _> { panic!("schon da") };
            give_sealed(&mut guest, sealed, nothing).await?;
            let plain = key.content.size / 2..key.content.size;
            let mut part = Vec::new();
            for _ in 0..2 {
                ask_sealed(&mut guest, ENVELOPE, sealed, key, &plain).await?;
                let mut pieces = Pieces::new(&mut guest, key, plain.clone())?;
                part.clear();
                while let Some(piece) = pieces.next().await? {
                    part.extend(piece);
                }
            }
            Ok(part)
        };
        tokio::select! {
            ended = serving => panic!("{ended:?}"),
            result = using => result,
        }
    }

    #[test]
    fn form_of_the_messages_does_not_change() {
        let load = Question::Load {
            project: IdText(Id::from_u128(10)),
            issued_at: 5,
            content: IdText(Id::from_u128(11)),
            start: 0,
            end: 21,
        };
        let json = r#"{"type":"load","project":"0000000000000000000000000000000a","issued_at":5,"content":"0000000000000000000000000000000b","start":0,"end":21}"#;
        assert_eq!(to_json(&load), json);
        assert_eq!(serde_json::from_str::<Question>(json).unwrap(), load);
        let damaged = Question::Damaged {
            project: IdText(Id::from_u128(10)),
            issued_at: 5,
            content: IdText(Id::from_u128(11)),
        };
        let json = r#"{"type":"damaged","project":"0000000000000000000000000000000a","issued_at":5,"content":"0000000000000000000000000000000b"}"#;
        assert_eq!(to_json(&damaged), json);
        let part = SignedLanAccess {
            content: "{}".to_owned(),
            signature: ep_core::Signature::from_bytes([0xab]),
        };
        let json = r#"{"type":"list","part":{"content":"{}","signature":"ab"}}"#;
        assert_eq!(to_json(&Question::List { part }), json);
        let zeros = "00".repeat(32);
        let id = "0000000000000000000000000000000a";
        let load = Question::LoadNew {
            project: IdText(Id::from_u128(10)),
            issued_at: 5,
            file: IdText(Id::from_u128(10)),
            hash: Hex([0; 32]),
            size: 9,
            start: 1,
            end: 9,
        };
        let json = format!(
            r#"{{"type":"load_new","project":"{id}","issued_at":5,"file":"{id}","hash":"{zeros}","size":9,"start":1,"end":9}}"#
        );
        assert_eq!(to_json(&load), json);
        assert_eq!(serde_json::from_str::<Question>(&json).unwrap(), load);
        let offer = Question::Offer {
            project: IdText(Id::from_u128(10)),
            hash: Hex([0; 32]),
            size: 9,
        };
        let json = format!(r#"{{"type":"offer","project":"{id}","hash":"{zeros}","size":9}}"#);
        assert_eq!(to_json(&offer), json);
        let load = Question::LoadAttachment {
            message: IdText(Id::from_u128(10)),
            hash: Hex([0; 32]),
            size: 9,
            start: 1,
            end: 9,
        };
        let json = format!(
            r#"{{"type":"load_attachment","message":"{id}","hash":"{zeros}","size":9,"start":1,"end":9}}"#
        );
        assert_eq!(to_json(&load), json);
        let offer = Question::OfferAttachment {
            project: IdText(Id::from_u128(10)),
            hash: Hex([0; 32]),
            size: 9,
        };
        let json =
            format!(r#"{{"type":"offer_attachment","project":"{id}","hash":"{zeros}","size":9}}"#);
        assert_eq!(to_json(&offer), json);
        let load = Question::LoadSealed {
            envelope: EnvelopeId {
                change: Id::from_u128(10),
                from_device: Id::from_u128(10),
            },
            hash: Hex([0; 32]),
            size: 25,
            start: 1,
            end: 9,
        };
        let json = format!(
            r#"{{"type":"load_sealed","envelope":{{"change":"{id}","from_device":"{id}"}},"hash":"{zeros}","size":25,"start":1,"end":9}}"#
        );
        assert_eq!(to_json(&load), json);
        assert_eq!(serde_json::from_str::<Question>(&json).unwrap(), load);
        let offer = Question::OfferSealed {
            hash: Hex([0; 32]),
            size: 25,
        };
        let json = format!(r#"{{"type":"offer_sealed","hash":"{zeros}","size":25}}"#);
        assert_eq!(to_json(&offer), json);
        for (reply, json) in [
            (
                Reply::Missing { start: 5 },
                r#"{"answer":"missing","start":5}"#,
            ),
            (Reply::NoSpace, r#"{"answer":"no_space"}"#),
            (Reply::Found, r#"{"answer":"found"}"#),
            (Reply::ListMissing, r#"{"answer":"list_missing"}"#),
            (Reply::NotAllowed, r#"{"answer":"not_allowed"}"#),
            (Reply::NotHere, r#"{"answer":"not_here"}"#),
            (Reply::Noted, r#"{"answer":"noted"}"#),
        ] {
            assert_eq!(to_json(&reply), json);
        }
        let newer = serde_json::from_str::<Reply>(r#"{"answer":"later"}"#).unwrap();
        assert_eq!(newer, Reply::Unknown);
    }
}
