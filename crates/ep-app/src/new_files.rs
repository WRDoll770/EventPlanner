//! Neue Dateien aus der Zeit, in der nur der temporäre Server da ist.
//!
//! Ihre Einträge stehen sofort im Verlauf und gehen an den PC. Der Hauptserver bekommt sie
//! erst, wenn er den Inhalt hat, und den bringt ihm nur das Gerät, an dem jemand die Datei
//! hinzugefügt hat. Auf dem festgelegten PC liegen hier auch die Inhalte der anderen. Den
//! Ablauf beschreibt `docs/TEMPORAERER-SERVER.md`.

use std::{
    collections::BTreeSet,
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use ep_core::{
    Attachment, Change, ChatMessage, ChatTarget, DevicePass, FileContent, FileName, FileNode,
    GdtfFile, Id, ImageFormat, LanPlace, LibraryContent, NodeKind, ObjectRef, Preview, WallTime,
    contents_to_bring, deleted_messages,
};
use ep_store::{FileStoreError, SealedContent, Store, StoredFile};
use ep_sync::{
    ContentKey, PublicKey, Retry,
    client::{Status, direct::Direct, lan::Lan},
    lan::EnvelopeId,
    lan_transfer::{Contents, LoadError, NoNewContent, NotKept, Sealing},
};
use tokio::{
    fs::File,
    sync::{Mutex, watch},
    task::{JoinHandle, spawn_blocking},
    time::{Instant, sleep},
};

use crate::{
    AppError,
    handed_files::{
        may_upload,
        upload::{MainServer, Problem, upload},
        wait_until,
    },
    lan_stock::StockFolder,
    local_files::LocalFiles,
    offline_files::Copy,
    temp_server::corrected_time,
    workspace::{account_database, open_store},
};

const PREFIX: &str = "neue-dateien-";
/// So lange behält der PC höchstens, was andere ihm gebracht haben.
const KEEP_FOREIGN: Duration = DevicePass::LIFETIME;
/// Auch ohne neue Änderungen läuft irgendwann etwas ab.
const LOOK_AGAIN: Duration = Duration::from_secs(60 * 60);
const TRY_AGAIN: Duration = Duration::from_secs(10);
/// So viel schreibt der PC auf einmal, wenn er Eigenes verschlüsselt.
const PART: usize = 1024 * 1024;

/// Die neuen Inhalte eines Kontos auf diesem Rechner.
pub struct NewFiles {
    store: Store,
    /// Dieses Gerät und das Konto.
    device: Id,
    account: Id,
    files: LocalFiles,
    folder: PathBuf,
    disk_reserve: u64,
    /// Das Aufräumen soll keinen Inhalt sehen, von dem noch nicht dasteht, dass er bleiben
    /// muss. An der Nachricht eines anderen kennt es ihn vielleicht schon.
    cleaning: Mutex<()>,
}

/// Was in keiner Änderung mehr vorkommt, ist überflüssig.
#[derive(Default)]
struct Cleaned {
    /// Was danach noch da sein darf oder noch da ist.
    kept: Option<BTreeSet<FileContent>>,
    at: Option<Instant>,
    /// Las gerade jemand etwas Überflüssiges? Dann liegt es noch da.
    has_leftovers: bool,
}

impl NewFiles {
    pub fn new(data: &Path, store: Store, device: Id, account: Id, disk_reserve: u64) -> Self {
        let folder = data.join(format!("{PREFIX}{account}"));
        Self {
            store,
            device,
            account,
            files: LocalFiles::in_folder(folder.clone()),
            folder,
            disk_reserve,
            cleaning: Mutex::default(),
        }
    }

    /// Nimmt einen Teil einer eigenen Datei auf, siehe [`LocalFiles::add`]. Ist sie ganz
    /// da, darf ihr Eintrag in den Verlauf.
    pub async fn add_own(
        &self,
        content: FileContent,
        start: u64,
        part: Vec<u8>,
    ) -> Result<u64, AppError> {
        let _not_cleaning = self.cleaning.lock().await;
        let received = self.files.add(content, start, part).await?;
        if received == content.size {
            self.store.remember_brought(self.account, content).await?;
            self.store.add_new_content(content).await?;
        }
        Ok(received)
    }

    /// Nimmt am PC einen Teil von `account` auf. Liegt der Inhalt schon von jemand anderem
    /// hier, muss es ihn trotzdem ganz bringen. Die Prüfsumme allein kennt auch, wer ihn
    /// nicht haben darf.
    async fn add_foreign(
        &self,
        account: Id,
        content: FileContent,
        start: u64,
        part: Vec<u8>,
    ) -> Result<u64, NotKept> {
        let has_brought = self.store.brought_by(content).await;
        let has_brought = has_brought.map_err(|_| NotKept::Failed)?.contains(&account);
        if has_brought
            && self
                .find(content)
                .await
                .map_err(|_| NotKept::Failed)?
                .is_some()
        {
            return Ok(content.size);
        }
        // Der Ordner entsteht erst mit der ersten Datei. Sein Nachbar liegt genauso.
        let free = self.folder.parent().map(fs4::available_space);
        let free = free.and_then(Result::ok).unwrap_or(0);
        if free.saturating_sub(content.size - start.min(content.size)) < self.disk_reserve {
            return Err(NotKept::NoSpace);
        }
        let added = self.files.add_from(account, content, start, part).await;
        let received = added.map_err(|error| match error {
            AppError::LocalFile(FileStoreError::DiskFull(_)) => NotKept::NoSpace,
            _ => NotKept::Failed,
        })?;
        if received == content.size {
            let remembered = self.store.remember_brought(account, content).await;
            remembered.map_err(|_| NotKept::Failed)?;
        }
        Ok(received)
    }

    pub async fn find(&self, content: FileContent) -> Result<Option<StoredFile>, AppError> {
        self.files.find(content).await
    }

    /// Eine Datei, die an diesem Gerät hinzukam und die der Hauptserver noch nicht hat.
    pub async fn own_copy(&self, file: ObjectRef) -> Result<Option<Copy>, AppError> {
        let new = self.store.new_contents().await?;
        if new.is_empty() {
            return Ok(None);
        }
        let history = self.store.history_of(&[file].into()).await?;
        let Some(node) = FileNode::find(&history, file) else {
            return Ok(None);
        };
        let NodeKind::File(Some(content)) = node.kind else {
            return Ok(None);
        };
        if !new.contains(&content) {
            return Ok(None);
        }
        let stored = self.find(content).await?;
        Ok(stored.map(|stored| Copy {
            path: stored.path(),
            name: node.name,
            content,
        }))
    }

    /// Eine Datei an einer Nachricht, die von diesem Gerät kommt und die der Hauptserver noch
    /// nicht hat.
    pub async fn own_attachment(
        &self,
        message: Id,
        number: usize,
    ) -> Result<Option<Copy>, AppError> {
        let new = self.store.new_contents().await?;
        if new.is_empty() {
            return Ok(None);
        }
        let Some((_, Attachment { name, content, .. })) =
            find_attachment(&self.store, message, number).await?
        else {
            return Ok(None);
        };
        if !new.contains(&content) {
            return Ok(None);
        }
        let stored = self.find(content).await?;
        Ok(stored.map(|stored| Copy {
            path: stored.path(),
            name: name.as_str().to_owned(),
            content,
        }))
    }

    /// Eine Datei oder ein Bild, das diese Person selbst zur GDTF-Ablage oder zu einem Plugin
    /// hinzugefügt hat, solange es noch hier liegt.
    pub async fn own_content(&self, content: FileContent) -> Result<Option<StoredFile>, AppError> {
        let brought = self.store.brought_by(content).await?;
        if !brought.contains(&self.account) {
            return Ok(None);
        }
        self.find(content).await
    }

    /// Wie [`Self::own_copy`], für eine Datei der GDTF-Ablage.
    pub async fn own_gdtf(&self, file: ObjectRef) -> Result<Option<Copy>, AppError> {
        let history = self.store.history_of(&[file].into()).await?;
        let Some(GdtfFile {
            content, details, ..
        }) = GdtfFile::find(&history, file.object)
        else {
            return Ok(None);
        };
        let stored = self.own_content(content).await?;
        Ok(stored.map(|stored| Copy {
            path: stored.path(),
            name: details.title(),
            content,
        }))
    }

    /// Eigene Inhalte für die Dateien und Chats dieser Projekte, die GDTF-Ablage und die
    /// Plugins, die der Hauptserver noch nicht bestätigt hat. Was zu einer gelöschten
    /// Nachricht gehört, braucht dort niemand.
    pub async fn own_contents(
        &self,
        projects: &BTreeSet<Id>,
    ) -> Result<Vec<(LanPlace, FileContent)>, AppError> {
        let outbox = self.store.outbox().await?;
        let deleted = deleted_messages(outbox.iter().map(|change| &change.content));
        let own = outbox.iter().filter(|change| self.is_own(change));
        let own = own.filter(|change| !deleted.contains(&change.content.object));
        let contents = own.filter_map(
            |Change {
                 content: change, ..
             }| {
                let place = if ChatMessage::is_message(change.object) {
                    LanPlace::Chat(ChatMessage::from_change(change)?.project()?)
                } else if let Some(library) = LanPlace::library_of(change.object) {
                    library
                } else {
                    LanPlace::Files(change.object.project)
                };
                Some((place, contents_to_bring(change)))
            },
        );
        let contents = contents.flat_map(|(place, contents)| {
            let contents = contents.into_iter();
            contents.map(move |content| (place, content))
        });
        let is_shared = |place| match place {
            LanPlace::Files(project) | LanPlace::Chat(project) => projects.contains(&project),
            LanPlace::Gdtf | LanPlace::Plugins => !projects.is_empty(),
            LanPlace::Project(_) | LanPlace::Material | LanPlace::Wiki => false,
        };
        Ok(contents.filter(|(place, _)| is_shared(*place)).collect())
    }

    /// Wie [`Self::own_contents`], für Direktnachrichten. Der PC bekommt davon nur die
    /// verschlüsselte Fassung.
    pub async fn own_sealed(&self, direct: &Direct) -> Result<Vec<SealedContent>, AppError> {
        let new = self.store.new_contents().await?;
        if new.is_empty() {
            return Ok(Vec::new());
        }
        let list = direct.key_list(&self.store).await;
        let Some(list) = list.map_err(std::io::Error::other)? else {
            return Ok(Vec::new());
        };
        let readers = list.readers();
        let outbox = self.store.outbox().await?;
        let deleted = deleted_messages(outbox.iter().map(|change| &change.content));
        let own = outbox.iter().filter(|change| self.is_own(change));
        let own = own.filter(|change| !deleted.contains(&change.content.object));
        let mut all = Vec::new();
        for change in own {
            let Some(message) = ChatMessage::from_change(&change.content) else {
                continue;
            };
            if !matches!(message.target, ChatTarget::Person(to) if readers.contains(&to)) {
                continue;
            }
            let attachments = message.attachments.iter();
            let mut missing: BTreeSet<_> = attachments
                .map(|attachment| attachment.content)
                .filter(|content| new.contains(content))
                .collect();
            if missing.is_empty() {
                continue;
            }
            for known in self.store.sealed_contents(message.id).await? {
                if missing.remove(&known.content) {
                    all.push(known);
                }
            }
            for content in missing {
                let Some(stored) = self.find(content).await? else {
                    continue;
                };
                let mut secret = [0; 32];
                getrandom::fill(&mut secret).map_err(std::io::Error::other)?;
                let one = SealedContent {
                    message: message.id,
                    change: change.content.id,
                    from_device: self.device,
                    content,
                    secret,
                    sealed: sealed_form(&stored, &content_key(message.id, content, secret)).await?,
                };
                self.store
                    .save_sealed_contents(std::slice::from_ref(&one))
                    .await?;
                all.push(one);
            }
        }
        Ok(all)
    }

    /// Eine eigene Datei, verschlüsselt ab `start`. `None`, wenn der Hauptserver sie schon hat.
    pub async fn seal(
        &self,
        one: &SealedContent,
        start: u64,
    ) -> Result<Option<Sealing<File>>, AppError> {
        let Some(stored) = self.find(one.content).await? else {
            return Ok(None);
        };
        let key = content_key(one.message, one.content, one.secret);
        let file = File::open(stored.path()).await?;
        Ok(Some(Sealing::new(file, &key, start).await?))
    }

    /// Am PC: legt eine eigene Datei verschlüsselt für die anderen bereit. `false`, wenn der
    /// Hauptserver sie schon hat.
    pub async fn offer_sealed(&self, one: &SealedContent) -> Result<bool, AppError> {
        let add = async |start, part| {
            let added = self.add_foreign(self.account, one.sealed, start, part);
            added.await.map_err(|problem| match problem {
                NotKept::NoSpace => LoadError::NoSpace,
                NotKept::Failed => LoadError::Damaged,
            })
        };
        let mut start = add(0, Vec::new()).await?;
        if start == one.sealed.size {
            return Ok(true);
        }
        let Some(mut sealing) = self.seal(one, start).await? else {
            return Ok(false);
        };
        let mut part = Vec::new();
        loop {
            let piece = sealing.next().await?;
            let is_last = piece.is_none();
            part.extend(piece.unwrap_or_default());
            if is_last || part.len() >= PART {
                let end = start + part.len() as u64;
                start = add(start, std::mem::take(&mut part)).await?;
                if start != end {
                    // Etwas anderes schrieb gleichzeitig daran.
                    return Err(LoadError::Damaged.into());
                }
            }
            if is_last {
                return Ok(start == one.sealed.size);
            }
        }
    }

    fn is_own(&self, change: &Change) -> bool {
        change.content.author == self.account && change.content.timestamp.device() == self.device
    }

    /// Bringt eigene Inhalte zum Hauptserver, sobald er da ist, und räumt auf, bis jemand
    /// die Aufgabe abbricht. `is_pc` sagt, ob dieser Rechner der festgelegte PC ist.
    pub fn start(
        self: Arc<Self>,
        server: MainServer,
        is_pc: impl Fn() -> bool + Send + 'static,
    ) -> JoinHandle<()> {
        tokio::spawn(async move {
            // Bis zu ihrem Eintrag kam es nicht. Die Oberfläche fängt damit neu an.
            let _ = self.forget_unused().await;
            self.run(&server, is_pc).await;
        })
    }

    async fn forget_unused(&self) -> Result<(), AppError> {
        let outbox = self.store.outbox().await?;
        let named = outbox.iter();
        let named: BTreeSet<_> = named
            .flat_map(|change| contents_to_bring(&change.content))
            .collect();
        for content in self.store.new_contents().await?.difference(&named) {
            self.store.remove_new_content(*content).await?;
        }
        Ok(())
    }

    async fn run(&self, server: &MainServer, is_pc: impl Fn() -> bool) {
        let mut saved = self.store.saved();
        let mut status = server.status.clone();
        let mut has_ended = false;
        let mut cleaned = Cleaned::default();
        let mut retry = Retry::default();
        let mut not_before = None;
        loop {
            saved.borrow_and_update();
            let is_ready = may_upload(&status.borrow_and_update());
            if !is_ready {
                // Steht die Verbindung wieder, lohnt sich ein neuer Versuch sofort.
                (retry, not_before) = (Retry::default(), None);
            }
            // Klappt es nicht, kommt es beim nächsten Mal dran.
            let cleaning = self.clean(&mut cleaned, is_pc(), &server.status).await;
            let clean_again = if cleaning.is_err() || cleaned.has_leftovers {
                TRY_AGAIN
            } else {
                LOOK_AGAIN
            };
            let Ok(next) = self.next_upload().await else {
                sleep(TRY_AGAIN).await;
                continue;
            };
            let pause = not_before.filter(|at| *at > Instant::now());
            if let Some(content) = next.filter(|_| is_ready && pause.is_none()) {
                let result = tokio::select! {
                    result = self.send(server, content) => result,
                    () = until_offline(server.status.clone()) => Ok(()),
                };
                match result {
                    Ok(()) => (retry, not_before) = (Retry::default(), None),
                    Err(_) => {
                        // Zufall, damit nicht alle Geräte im selben Moment fragen.
                        let random = getrandom::u32().unwrap_or_default();
                        not_before = Some(Instant::now() + retry.next_pause(random));
                    }
                }
                continue;
            }
            let wake = pause.filter(|_| next.is_some());
            tokio::select! {
                changed = saved.changed() => if changed.is_err() {
                    return;
                },
                changed = status.changed(), if !has_ended => has_ended = changed.is_err(),
                () = wait_until(wake) => {}
                () = sleep(clean_again) => {}
            }
        }
    }

    /// Der nächste Inhalt, auf den ein Eintrag wartet.
    async fn next_upload(&self) -> Result<Option<FileContent>, AppError> {
        let new = self.store.new_contents().await?;
        if new.is_empty() {
            return Ok(None);
        }
        let outbox = self.store.outbox().await?;
        let mut contents = outbox
            .iter()
            .filter(|change| self.is_own(change))
            .flat_map(|change| contents_to_bring(&change.content));
        Ok(contents.find(|content| new.contains(content)))
    }

    /// Danach geht der Eintrag an den Hauptserver. Will er den Inhalt nicht haben, lehnt er
    /// auch den Eintrag ab. So erfahren es alle, und bei der Person bleibt die Datei mit
    /// dem Grund stehen.
    async fn send(&self, server: &MainServer, content: FileContent) -> Result<(), Problem> {
        let sent = match self.find(content).await? {
            Some(stored) => upload(server, content, Arc::new(stored), |_| {}).await,
            None => Ok(()),
        };
        if matches!(sent, Err(Problem::Later)) {
            return sent;
        }
        let removed = self.store.remove_new_content(content).await;
        Ok(removed.map_err(AppError::Store)?)
    }

    /// Löscht, was der Hauptserver entschieden hat oder was zu alt ist.
    async fn clean(
        &self,
        last: &mut Cleaned,
        is_pc: bool,
        status: &watch::Receiver<Status>,
    ) -> Result<(), AppError> {
        self.store.forget_decided_sealed_contents().await?;
        let _cleaning = self.cleaning.lock().await;
        // Die Reihenfolge ist wichtig, siehe `LocalFiles::start_cleanup`.
        let Some(cleanup) = self.files.start_cleanup().await? else {
            return Ok(());
        };
        let now = corrected_time(status).as_unix_millis();
        let is_fresh = |time: WallTime| {
            let age = now.saturating_sub(time.as_unix_millis());
            u128::from(age) < KEEP_FOREIGN.as_millis()
        };
        let outbox = self.store.outbox().await?;
        let mut needed = self.store.new_contents().await?;
        let deleted = deleted_messages(outbox.iter().map(|change| &change.content));
        let is_needed = |change: &&Change| {
            let content = &change.content;
            let is_kept_for_all = || {
                is_pc && is_fresh(content.timestamp.time()) && !deleted.contains(&content.object)
            };
            self.is_own(change) || is_kept_for_all()
        };
        let kept = outbox.iter().filter(is_needed);
        needed.extend(kept.flat_map(|change| contents_to_bring(&change.content)));
        let sealed = self.store.envelope_contents().await?;
        let kept = sealed.iter().filter(|(_, is_needed)| is_pc && *is_needed);
        needed.extend(kept.map(|(content, _)| *content));
        let is_recent = last.at.is_some_and(|at| at.elapsed() < LOOK_AGAIN);
        if is_recent && last.kept.as_ref() == Some(&needed) {
            return Ok(());
        }
        let before = last.kept.clone().unwrap_or_default();
        let named = outbox.iter();
        let named = named.flat_map(|change| contents_to_bring(&change.content));
        let sealed = sealed.into_iter().map(|(content, _)| content);
        let known: BTreeSet<_> = named.chain(before).chain(sealed).collect();
        cleanup.finish(needed.clone(), known.clone()).await?;
        let mut leftovers = BTreeSet::new();
        for content in known.difference(&needed) {
            if self.find(*content).await?.is_some() {
                leftovers.insert(*content);
            }
        }
        self.store.forget_unneeded_envelope_contents().await?;
        *last = Cleaned {
            has_leftovers: !leftovers.is_empty(),
            // Vielleicht nennt sie beim nächsten Mal keine Änderung mehr.
            kept: Some(needed.into_iter().chain(leftovers).collect()),
            at: Some(Instant::now()),
        };
        Ok(())
    }
}

pub fn content_key(message: Id, content: FileContent, key: [u8; 32]) -> ContentKey {
    ContentKey {
        id: message,
        content,
        key,
        show_only: false,
    }
}

/// Unter welcher Prüfsumme und mit welcher Größe die verschlüsselte Datei beim PC liegt.
async fn sealed_form(stored: &StoredFile, key: &ContentKey) -> Result<FileContent, AppError> {
    let mut sealing = Sealing::new(File::open(stored.path()).await?, key, 0).await?;
    let (mut hasher, mut size) = (blake3::Hasher::new(), 0);
    while let Some(piece) = sealing.next().await? {
        hasher.update(&piece);
        size += piece.len() as u64;
    }
    Ok(FileContent {
        hash: *hasher.finalize().as_bytes(),
        size,
    })
}

/// Löscht, was andere dem PC gebracht haben, außer beim angemeldeten Konto. Eigenes der
/// anderen Konten wartet weiter auf den Hauptserver, bis sie sich wieder anmelden.
pub async fn delete_foreign_except(data: &Path, signed_in: Option<Id>) {
    for entry in fs::read_dir(data).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let account = name.to_str().and_then(|name| name.strip_prefix(PREFIX));
        let account = account.and_then(|account| account.parse().ok());
        if let Some(account) = account.filter(|account| Some(*account) != signed_in) {
            // Klappt es nicht, holt es der nächste Start nach.
            let _ = delete_foreign(data, entry.path(), account).await;
        }
    }
}

async fn delete_foreign(data: &Path, folder: PathBuf, account: Id) -> Result<(), AppError> {
    let store = open_store(data, &account_database(account)).await?;
    let Some(cleanup) = LocalFiles::in_folder(folder).start_cleanup().await? else {
        return Ok(());
    };
    cleanup.keep_only(store.new_contents().await?).await
}

/// Die Datei mit dieser Nummer an der Nachricht. Dazu, wo die Nachricht steht: `None` bei
/// Direktnachrichten.
pub async fn find_attachment(
    store: &Store,
    message: Id,
    number: usize,
) -> Result<Option<(Option<Id>, Attachment)>, AppError> {
    let object = ChatMessage::object(message);
    let history = store.history_of(&[object].into()).await?;
    Ok(ChatMessage::find(&history, message).and_then(|message| {
        let attachment = message.attachments.get(number)?.clone();
        Some((message.project(), attachment))
    }))
}

async fn until_offline(mut status: watch::Receiver<Status>) {
    if status.wait_for(|status| !may_upload(status)).await.is_err() {
        std::future::pending().await
    }
}

/// Alles, was andere Geräte vom festgelegten PC laden.
pub struct PcContents {
    pub stock: StockFolder,
    pub new: Arc<NewFiles>,
    pub lan: Lan,
}

impl PcContents {
    /// Der Inhalt, wenn ihn das Gerät mit diesem Ausweis haben darf. `object` ist eine Datei,
    /// eine Nachricht im Chat, eine GDTF-Datei oder ein Plugin.
    pub async fn find_new(
        &self,
        pass: &DevicePass,
        object: ObjectRef,
        content: FileContent,
    ) -> Result<StoredFile, NoNewContent> {
        if let Some(library) = LanPlace::library_of(object) {
            return self.find_in_library(pass, library, object, content).await;
        }
        // Was sich nicht prüfen lässt, gibt der PC nicht heraus.
        let visible = self.find_visible(pass, object, content).await;
        let visible = visible.ok().flatten().ok_or(NoNewContent::NotAllowed)?;
        let stored = self.new.find(content).await.ok().flatten();
        let stored = Arc::new(stored.ok_or(NoNewContent::NotHere)?);
        let is_allowed = pass.downloads_files(visible.project)
            || is_shown(visible.name, &stored).await.unwrap_or(false);
        if !is_allowed {
            return Err(NoNewContent::NotAllowed);
        }
        Arc::into_inner(stored).ok_or(NoNewContent::NotHere)
    }

    async fn find_in_library(
        &self,
        pass: &DevicePass,
        library: LanPlace,
        object: ObjectRef,
        content: FileContent,
    ) -> Result<StoredFile, NoNewContent> {
        if !pass.reads(library) {
            return Err(NoNewContent::NotAllowed);
        }
        let shown = self.lan.shown_in_library(pass, object, content).await;
        let shown = shown.map_err(|_| NoNewContent::NotAllowed)?;
        if shown == LibraryContent::default() {
            // Meistens gab es ihn schon vor dem Ausfall.
            return Err(NoNewContent::NotHere);
        }
        let stored = self.new.find(content).await.ok().flatten();
        let stored = Arc::new(stored.ok_or(NoNewContent::NotHere)?);
        let is_allowed = shown.is_file && pass.downloads_from_libraries()
            || match shown.image {
                Some(format) => {
                    let start = read_start(&stored, ImageFormat::START).await;
                    start.is_ok_and(|start| ImageFormat::of(&start) == Some(format))
                }
                None => false,
            };
        if !is_allowed {
            return Err(NoNewContent::NotAllowed);
        }
        Arc::into_inner(stored).ok_or(NoNewContent::NotHere)
    }

    /// `None`, wenn das Gerät mit diesem Ausweis davon nichts sehen darf.
    async fn find_visible(
        &self,
        pass: &DevicePass,
        object: ObjectRef,
        content: FileContent,
    ) -> Result<Option<Visible>, AppError> {
        if ChatMessage::is_message(object) {
            let found = self.lan.shown_attachment(pass, object, content).await?;
            return Ok(found.map(|(project, attachment)| Visible {
                project,
                name: Some(attachment.name),
            }));
        }
        if !self.lan.shows_new_content(pass, object, content).await? {
            return Ok(None);
        }
        let history = self.lan.store.history_of(&[object].into()).await?;
        let name = FileNode::find_with_deleted(&history, object).map(|node| node.name);
        Ok(Some(Visible {
            project: object.project,
            name: name.and_then(|name| FileName::new(&name).ok()),
        }))
    }
}

/// Eine Datei am temporären Server, die jemand sehen darf.
struct Visible {
    project: Id,
    /// So heißt sie auf diesem PC. `None`, wenn er ihren Namen nicht kennt.
    name: Option<FileName>,
}

/// Zeigt der Event Planner die Datei selbst an?
async fn is_shown(name: Option<FileName>, stored: &Arc<StoredFile>) -> Result<bool, AppError> {
    let Some(preview) = name.as_ref().and_then(Preview::of) else {
        return Ok(false);
    };
    Ok(preview.fits(&read_start(stored, Preview::START).await?))
}

/// Höchstens die ersten `length` Bytes.
async fn read_start(stored: &Arc<StoredFile>, length: usize) -> Result<Vec<u8>, AppError> {
    let stored = Arc::clone(stored);
    let reading = spawn_blocking(move || {
        let mut start = Vec::with_capacity(length);
        let content = stored.open()?;
        content.take(length as u64).read_to_end(&mut start)?;
        Ok::<_, AppError>(start)
    });
    reading.await.map_err(std::io::Error::other)?
}

impl Contents for PcContents {
    type File = File;

    async fn open(&self, id: Id) -> Option<(File, u64)> {
        self.stock.open(id).await
    }

    fn suspect(&self, id: Id) {
        self.stock.suspect(id);
    }

    async fn open_new(
        &self,
        pass: &DevicePass,
        file: ObjectRef,
        content: FileContent,
    ) -> Result<File, NoNewContent> {
        let stored = self.find_new(pass, file, content).await?;
        let file = File::open(stored.path()).await;
        file.map_err(|_| NoNewContent::NotHere)
    }

    async fn open_sealed(
        &self,
        pass: &DevicePass,
        envelope: EnvelopeId,
        sealed: FileContent,
    ) -> Result<File, NoNewContent> {
        let EnvelopeId {
            change,
            from_device,
        } = envelope;
        let device = PublicKey::from_bytes(&pass.device.0).ok_or(NoNewContent::NotAllowed)?;
        let store = &self.lan.store;
        let is_for_it = store.is_content_for(device.id(), change, from_device, sealed);
        // Was sich nicht prüfen lässt, gibt der PC nicht heraus.
        if !pass.loads_direct_files() || !is_for_it.await.unwrap_or(false) {
            return Err(NoNewContent::NotAllowed);
        }
        let stored = self.new.find(sealed).await.ok().flatten();
        let file = File::open(stored.ok_or(NoNewContent::NotHere)?.path()).await;
        file.map_err(|_| NoNewContent::NotHere)
    }

    async fn add_new(
        &self,
        account: Id,
        content: FileContent,
        start: u64,
        part: Vec<u8>,
    ) -> Result<u64, NotKept> {
        self.new.add_foreign(account, content, start, part).await
    }
}

#[cfg(test)]
mod tests {
    use ep_core::Timestamp;
    use tempfile::TempDir;

    use super::*;
    use crate::lan_stock::tests::offline;

    const DEVICE: Id = Id::from_u128(1);
    const KIM: Id = Id::from_u128(7);
    const ZOE: Id = Id::from_u128(8);

    fn content(bytes: &[u8]) -> FileContent {
        FileContent {
            hash: *blake3::hash(bytes).as_bytes(),
            size: bytes.len() as u64,
        }
    }

    async fn open(data: &TempDir, disk_reserve: u64) -> NewFiles {
        let store = open_store(data.path(), &account_database(KIM)).await;
        NewFiles::new(data.path(), store.unwrap(), DEVICE, KIM, disk_reserve)
    }

    /// Was die Oberfläche einträgt, wenn Kim diese Datei hinzufügt.
    fn new_file(bytes: &[u8]) -> (ObjectRef, Vec<Change>) {
        let file = FileNode::object(Id::from_u128(3), Id::from_u128(4));
        let name = FileName::new("Plan.txt").unwrap();
        let actions = FileNode::create_file(&name, None, content(bytes));
        let changes = (0..).zip(actions).map(|(number, action)| Change {
            content: ep_core::ChangeContent {
                timestamp: Timestamp::from_parts(WallTime::from_unix_millis(5), number, DEVICE),
                id: Id::from_u128(100 + u128::from(number)),
                author: KIM,
                object: file,
                action,
                seen: BTreeSet::new(),
                seen_decisions: BTreeSet::new(),
            },
            signature: None,
        });
        (file, changes.collect())
    }

    /// Was nur hier liegt und auf den Hauptserver wartet, geht beim Abmelden nicht verloren.
    #[tokio::test]
    async fn own_contents_survive_signing_out_but_foreign_ones_do_not() {
        let data = TempDir::new().unwrap();
        let (own, foreign) = (content(b"Eigenes"), content(b"Fremdes"));
        let files = open(&data, 0).await;
        files.add_own(own, 0, b"Eigenes".to_vec()).await.unwrap();
        let added = files
            .add_foreign(ZOE, foreign, 0, b"Fremdes".to_vec())
            .await;
        assert_eq!(added, Ok(foreign.size));
        drop(files);
        delete_foreign_except(data.path(), Some(KIM)).await;
        let files = open(&data, 0).await;
        assert!(files.find(foreign).await.unwrap().is_some());
        drop(files);
        delete_foreign_except(data.path(), None).await;
        let files = open(&data, 0).await;
        assert!(files.find(own).await.unwrap().is_some());
        assert!(files.find(foreign).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn full_disk_takes_nothing_from_others() {
        let data = TempDir::new().unwrap();
        let files = open(&data, u64::MAX).await;
        let added = files
            .add_foreign(ZOE, content(b"Neu"), 0, b"Neu".to_vec())
            .await;
        assert_eq!(added, Err(NotKept::NoSpace));
    }

    /// Die Prüfsumme kennt auch, wer den Inhalt nicht haben darf.
    #[tokio::test]
    async fn everyone_has_to_bring_the_whole_content() {
        const MAX: Id = Id::from_u128(9);
        let data = TempDir::new().unwrap();
        let new = content(b"Neu");
        let files = open(&data, 0).await;
        let add = async |files: &NewFiles, account, start, part: &[u8]| {
            files.add_foreign(account, new, start, part.to_vec()).await
        };
        assert_eq!(add(&files, ZOE, 0, b"Neu").await, Ok(3));
        assert_eq!(add(&files, MAX, 0, b"").await, Ok(0));
        assert_eq!(add(&files, MAX, 0, b"Neo").await, Err(NotKept::Failed));
        let brought = async |files: &NewFiles| files.store.brought_by(new).await.unwrap();
        assert_eq!(brought(&files).await, [ZOE].into());

        // Nach einer Unterbrechung geht es weiter, nach einem Neustart von vorn.
        assert_eq!(add(&files, MAX, 0, b"N").await, Ok(1));
        assert_eq!(add(&files, MAX, 0, b"").await, Ok(1));
        drop(files);
        let files = open(&data, 0).await;
        assert_eq!(add(&files, ZOE, 0, b"").await, Ok(3));
        assert_eq!(add(&files, MAX, 0, b"").await, Ok(0));
        assert_eq!(add(&files, MAX, 0, b"Neu").await, Ok(3));
        assert_eq!(brought(&files).await, [ZOE, MAX].into());

        files.add_own(new, 0, b"Neu".to_vec()).await.unwrap();
        assert_eq!(brought(&files).await, [ZOE, MAX, KIM].into());
    }

    /// Ohne ihren Eintrag weiß niemand mehr, wohin eine Datei sollte.
    #[tokio::test]
    async fn contents_without_an_entry_are_forgotten_at_the_next_start() {
        let data = TempDir::new().unwrap();
        let files = open(&data, 0).await;
        for bytes in [&b"Eingetragen"[..], b"Vergessen"] {
            files
                .add_own(content(bytes), 0, bytes.to_vec())
                .await
                .unwrap();
        }
        let (file, changes) = new_file(b"Eingetragen");
        let saving = files.store.save(&changes, ep_store::Delivery::Pending);
        saving.await.unwrap();
        files.forget_unused().await.unwrap();
        let waiting = files.store.new_contents().await.unwrap();
        assert_eq!(waiting, [content(b"Eingetragen")].into());
        let copy = files.own_copy(file).await.unwrap().unwrap();
        assert_eq!((copy.name.as_str(), copy.content.size), ("Plan.txt", 11));
    }

    /// Sonst bliebe eine Kopie liegen, die gerade jemand las, als der Hauptserver sie bekam.
    #[tokio::test]
    async fn contents_in_use_are_cleaned_up_later() {
        let data = TempDir::new().unwrap();
        let files = open(&data, 0).await;
        let new = content(b"Neu");
        files.add_own(new, 0, b"Neu".to_vec()).await.unwrap();
        let (_, changes) = new_file(b"Neu");
        let save = async |delivery| files.store.save(&changes, delivery).await.unwrap();
        save(ep_store::Delivery::Pending).await;
        let (_sender, status) = offline();
        let mut cleaned = Cleaned::default();
        files.clean(&mut cleaned, false, &status).await.unwrap();
        assert!(!cleaned.has_leftovers);

        let reading = files.find(new).await.unwrap().unwrap();
        files.store.remove_new_content(new).await.unwrap();
        save(ep_store::Delivery::Confirmed).await;
        for _ in 0..2 {
            files.clean(&mut cleaned, false, &status).await.unwrap();
            assert!(cleaned.has_leftovers);
        }
        drop(reading);
        files.clean(&mut cleaned, false, &status).await.unwrap();
        assert!(!cleaned.has_leftovers);
        assert!(files.find(new).await.unwrap().is_none());
    }
}
