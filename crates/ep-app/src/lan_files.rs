//! Dateien der Projekte vom temporären Server, solange kein Hauptserver da ist.
//!
//! Vorher holt sich jede App vom Hauptserver ihre Dateilisten mit den Schlüsseln. Auch am
//! festgelegten PC selbst geht eine Datei nur damit auf. Den Ablauf beschreibt
//! `docs/TEMPORAERER-SERVER.md`.

use std::{
    collections::BTreeMap,
    fs,
    io::SeekFrom,
    net::SocketAddr,
    ops::Range,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use ep_core::{FileContent, FileNode, Id, LanAccess, NodeKind, ObjectRef, Permission, WallTime};
use ep_discovery::{PcStream, join_for_files};
use ep_json::ServerRequest;
use ep_store::Store;
use ep_sync::{
    ContentKey, FileListRequest, NewFileList, ProjectFileList, PublicKey, SecretKey, SignedPass,
    client::Status,
    lan_transfer::{self, Contents, LoadError, Pieces},
};
use tokio::{fs::File, io::AsyncSeekExt, sync::watch};

use crate::{
    AppError, lan_stock::StockFolder, offline_files::private_folder, pass::device_proof,
    saved::write_private, server::Http, temp_server::corrected_time,
};

const PREFIX: &str = "dateilisten-";

/// Was ein Konto über Dateien am temporären Server weiß, und der Weg dorthin.
pub struct LanFiles {
    store: Store,
    account: Id,
    folder: PathBuf,
    lists: Mutex<BTreeMap<Id, Arc<NewFileList>>>,
    source: watch::Sender<Option<Source>>,
    main_server: watch::Receiver<Status>,
    /// Die letzte Verbindung zum PC. Ein Player fragt oft nacheinander.
    unused: Mutex<Option<Box<PcStream>>>,
}

/// Woher die Inhalte gerade kommen.
#[derive(Clone)]
pub enum Source {
    /// Dieser Rechner ist der temporäre Server.
    Here(StockFolder),
    Pc(Arc<PcDoor>),
}

/// Womit sich dieses Gerät am PC ausweist.
pub struct PcDoor {
    pub address: SocketAddr,
    pub key: SecretKey,
    pub pass: SignedPass,
    pub servers: Vec<PublicKey>,
}

/// Eine Datei, die laut Liste gerade vom temporären Server kommen kann.
pub struct LanFile {
    pub name: String,
    list: Arc<NewFileList>,
    key: ContentKey,
}

impl LanFile {
    pub const fn content(&self) -> FileContent {
        self.key.content
    }

    /// Fehlt der Person „Dateien herunterladen“, darf die App sie nur zeigen.
    pub const fn check_download(&self) -> Result<(), AppError> {
        if self.key.show_only {
            return Err(AppError::MissingPermission(Permission::DownloadFiles));
        }
        Ok(())
    }
}

impl LanFiles {
    /// Macht mit den Listen weiter, die in `data` liegen.
    pub fn load(
        data: &Path,
        store: Store,
        account: Id,
        main_server: watch::Receiver<Status>,
    ) -> Self {
        let folder = data.join(format!("{PREFIX}{account}"));
        let entries = fs::read_dir(&folder).into_iter().flatten().flatten();
        let lists = entries.filter_map(|entry| {
            // Unlesbares holt die App beim nächsten Mal neu.
            let text = fs::read_to_string(entry.path()).ok()?;
            let list: NewFileList = serde_json::from_str(&text).ok()?;
            Some((list.known.project(), Arc::new(list)))
        });
        Self {
            store,
            account,
            lists: Mutex::new(lists.collect()),
            folder,
            source: watch::Sender::new(None),
            main_server,
            unused: Mutex::default(),
        }
    }

    /// Holt neue Listen vom Hauptserver und löscht, was nicht mehr gilt.
    pub async fn refresh(&self, http: &Http, address: &str, session: &str) -> Result<(), AppError> {
        let Some(proof) = device_proof(&self.store, self.account).await? else {
            return Ok(());
        };
        let known = {
            let lists = self.lists();
            lists.values().map(|list| list.known.clone()).collect()
        };
        let request = FileListRequest { proof, known };
        let request = ServerRequest {
            method: "POST".to_owned(),
            path: "api/lan-files/access".to_owned(),
            body: Some(serde_json::to_string(&request).expect("nur Texte, das geht immer")),
        };
        // Ältere Server kennen die Adresse noch nicht. Dann bleibt es ohne Listen.
        let new: Vec<ProjectFileList> = http.ask(address, Some(session), request).await?;
        self.replace(new)
    }

    fn replace(&self, new: Vec<ProjectFileList>) -> Result<(), AppError> {
        let mut lists = self.lists();
        let mut old = std::mem::take(&mut *lists);
        let mut result = Ok(());
        for ProjectFileList { list, .. } in &new {
            let Some(list) = list else { continue };
            // Klappt es nicht, gilt die Liste bis zum Ende der App. Danach fragt sie neu.
            result = result.and(self.save(list));
        }
        for answer in new {
            let project = answer.project();
            let known = old.remove(&project);
            if let Some(list) = answer.list.map(Arc::new).or(known) {
                lists.insert(project, list);
            }
        }
        for project in old.into_keys() {
            let _ = fs::remove_file(self.file(project));
        }
        result
    }

    fn save(&self, list: &NewFileList) -> Result<(), AppError> {
        private_folder(self.folder.clone())?;
        let text = serde_json::to_string(list).expect("nur Texte, das geht immer");
        write_private(&self.file(list.known.project()), &text)
    }

    fn file(&self, project: Id) -> PathBuf {
        self.folder.join(format!("{project}.json"))
    }

    fn lists(&self) -> MutexGuard<'_, BTreeMap<Id, Arc<NewFileList>>> {
        self.lists.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn unused(&self) -> MutexGuard<'_, Option<Box<PcStream>>> {
        self.unused.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Ab jetzt kommen Dateien von dort. `None`, sobald der temporäre Server weg ist.
    pub fn set_source(&self, source: Option<Source>) {
        self.unused().take();
        self.source.send_replace(source);
    }

    /// Meldet, wenn der temporäre Server kommt oder geht.
    pub fn source_changes(&self) -> watch::Receiver<Option<Source>> {
        self.source.subscribe()
    }

    pub fn is_available(&self) -> bool {
        self.source.borrow().is_some()
    }

    /// Projekte, aus denen diese Person jetzt Dateien vom temporären Server bekommt.
    pub fn projects(&self) -> Vec<Id> {
        if !self.is_available() {
            return Vec::new();
        }
        let now = self.now();
        let lists = self.lists();
        let valid = lists.iter().filter(|(_, list)| is_valid(list, now));
        valid.map(|(project, _)| *project).collect()
    }

    /// Die geltende Fassung, wenn sie gerade vom temporären Server kommen kann. `Err`
    /// sagt, warum nicht. `None`, wenn er mit dem Projekt nichts zu tun hat.
    pub async fn find(&self, file: ObjectRef) -> Option<Result<LanFile, AppError>> {
        let list = self.is_available().then(|| self.list(file.project))??;
        let history = self.store.history_of(&[file].into()).await;
        let node = match history {
            Ok(history) => FileNode::find(&history, file),
            Err(error) => return Some(Err(error.into())),
        };
        let Some((name, content)) = node.and_then(|node| match node.kind {
            NodeKind::File(content) => Some((node.name, content?)),
            NodeKind::Folder => None,
        }) else {
            return Some(Err(AppError::NoAttachment));
        };
        let key = list.keys.iter().find(|key| key.content == content).cloned();
        Some(match key {
            Some(key) => Ok(LanFile { name, list, key }),
            None => Err(AppError::Lan(LoadError::NotAllowed)),
        })
    }

    fn list(&self, project: Id) -> Option<Arc<NewFileList>> {
        let list = self.lists().get(&project).cloned()?;
        is_valid(&list, self.now()).then_some(list)
    }

    fn now(&self) -> WallTime {
        corrected_time(&self.main_server)
    }

    /// Beginnt, die Bytes aus `range` zu lesen.
    pub async fn open<'a>(
        &'a self,
        file: &'a LanFile,
        range: Range<u64>,
    ) -> Result<Reading<'a>, AppError> {
        let source = self.source.borrow().clone();
        let pieces = match source.ok_or(LoadError::NotHere)? {
            Source::Here(folder) => {
                let start = lan_transfer::sealed_start(&file.key, &range)?;
                let (mut sealed, _) = folder.open(file.key.id).await.ok_or(LoadError::NotHere)?;
                sealed.seek(SeekFrom::Start(start)).await?;
                Sealed::Here(Pieces::new(sealed, &file.key, range)?)
            }
            Source::Pc(door) => {
                let stream = self.ask(&door, file, &range).await?;
                Sealed::Pc(Pieces::new(stream, &file.key, range)?)
            }
        };
        Ok(Reading {
            files: self,
            file,
            pieces: Some(pieces),
            check: None,
        })
    }

    /// Beginnt, die ganze Datei zu lesen. Stimmt am Ende ihre Prüfsumme nicht, meldet das
    /// das letzte [`Reading::next`]. Vorher darf niemand den Inhalt benutzen.
    pub async fn open_whole<'a>(&'a self, file: &'a LanFile) -> Result<Reading<'a>, AppError> {
        let FileContent { hash, size } = file.content();
        let mut reading = self.open(file, 0..size).await?;
        reading.check = Some((Box::default(), hash));
        Ok(reading)
    }

    async fn ask(
        &self,
        door: &PcDoor,
        file: &LanFile,
        range: &Range<u64>,
    ) -> Result<Box<PcStream>, AppError> {
        let unused = self.unused().take();
        if let Some(mut stream) = unused {
            match lan_transfer::ask(&mut stream, &file.list, &file.key, range).await {
                Ok(()) => return Ok(stream),
                // Der PC trennt nach einer Weile. Dann hilft eine neue Verbindung.
                Err(LoadError::Lost(_)) => {}
                Err(error) => return Err(error.into()),
            }
        }
        let mut stream = self.join(door).await?;
        lan_transfer::ask(&mut stream, &file.list, &file.key, range).await?;
        Ok(stream)
    }

    async fn join(&self, door: &PcDoor) -> Result<Box<PcStream>, AppError> {
        let PcDoor {
            address,
            key,
            pass,
            servers,
        } = door;
        let joined = join_for_files(*address, key, pass, servers, self.now()).await;
        Ok(Box::new(joined.map_err(AppError::TempServer)?))
    }

    /// Damit der PC den Inhalt neu holt, sobald der Hauptserver wieder da ist.
    async fn report_damage(&self, file: &LanFile) -> Result<(), AppError> {
        let source = self.source.borrow().clone();
        match source.ok_or(LoadError::NotHere)? {
            Source::Here(folder) => folder.suspect(file.key.id),
            Source::Pc(door) => {
                let mut stream = self.join(&door).await?;
                lan_transfer::report_damage(&mut stream, &file.list, &file.key).await?;
            }
        }
        Ok(())
    }
}

/// Eine Datei, die gerade ankommt.
pub struct Reading<'a> {
    files: &'a LanFiles,
    file: &'a LanFile,
    /// `None`, sobald alles da ist.
    pieces: Option<Sealed>,
    /// Was bisher ankam und die Prüfsumme, die am Ende stimmen muss.
    check: Option<(Box<blake3::Hasher>, [u8; 32])>,
}

enum Sealed {
    Here(Pieces<File>),
    Pc(Pieces<Box<PcStream>>),
}

impl Reading<'_> {
    /// Das nächste Stück, höchstens 64 KiB. `None`, wenn alles da ist.
    pub async fn next(&mut self) -> Result<Option<Vec<u8>>, AppError> {
        let result = self.read_next().await;
        if matches!(result, Err(AppError::Lan(LoadError::Damaged))) {
            // Klappt die Meldung nicht, kommt sie beim nächsten Versuch wieder.
            let _ = self.files.report_damage(self.file).await;
        }
        result
    }

    async fn read_next(&mut self) -> Result<Option<Vec<u8>>, AppError> {
        let next = match &mut self.pieces {
            Some(Sealed::Here(pieces)) => pieces.next().await?,
            Some(Sealed::Pc(pieces)) => pieces.next().await?,
            None => None,
        };
        if let Some(piece) = next {
            if let Some((hasher, _)) = &mut self.check {
                hasher.update(&piece);
            }
            return Ok(Some(piece));
        }
        if let Some(Sealed::Pc(pieces)) = self.pieces.take() {
            *self.files.unused() = Some(pieces.into_inner());
        }
        match self.check.take() {
            Some((hasher, hash)) if *hasher.finalize().as_bytes() != hash => {
                Err(LoadError::Damaged.into())
            }
            _ => Ok(None),
        }
    }

    /// Alles auf einmal.
    pub async fn read_all(mut self) -> Result<Vec<u8>, AppError> {
        let mut content = Vec::new();
        while let Some(piece) = self.next().await? {
            content.extend(piece);
        }
        Ok(content)
    }
}

/// Wie beim PC. Eine abgelaufene Liste öffnet auch an ihm selbst nichts mehr.
fn is_valid(list: &NewFileList, now: WallTime) -> bool {
    now < LanAccess::end(WallTime::from_unix_millis(list.known.issued_at()))
}

/// Löscht die Listen aller Konten außer `signed_in`. Klappt es nicht ganz, holt die App
/// es beim nächsten Start nach.
pub fn delete_lists_except(data: &Path, signed_in: Option<Id>) {
    let own = signed_in.map(|account| format!("{PREFIX}{account}"));
    for entry in fs::read_dir(data).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let name = name.to_str().unwrap_or_default();
        if name.starts_with(PREFIX) && Some(name) != own.as_deref() {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use ep_core::LanAccess;
    use tempfile::TempDir;

    use super::*;
    use crate::lan_stock::tests::offline;

    const KIM: Id = Id::from_u128(7);

    fn list(project: u128, issued_at: u64) -> NewFileList {
        let server = SecretKey::from_bytes(&[1; 32]);
        let issued_at = WallTime::from_unix_millis(issued_at);
        let access = LanAccess {
            device: SecretKey::from_bytes(&[2; 32]).public().into(),
            project: Id::from_u128(project),
            issued_at,
            valid_until: LanAccess::end(issued_at),
            sees_all: true,
            entries: BTreeMap::new(),
            contents: BTreeSet::new(),
        };
        NewFileList::issue(access, Vec::new(), &server, None).unwrap()
    }

    /// Der Hauptserver schickt eine Liste nur, wenn sie neu ist. Ein Projekt, das er gar
    /// nicht mehr nennt, darf die Person nicht mehr sehen.
    #[tokio::test]
    async fn lists_follow_the_main_server_and_survive_a_restart() {
        let data = TempDir::new().unwrap();
        let store = Store::open(data.path().join("test.db")).await.unwrap();
        let (_sender, status) = offline();
        let load = || LanFiles::load(data.path(), store.clone(), KIM, status.clone());
        let known = |files: &LanFiles| -> Vec<_> {
            let lists = files.lists();
            let lists = lists.iter();
            lists
                .map(|(project, list)| (project.as_u128(), list.known.issued_at()))
                .collect()
        };
        let answer = |project, issued_at: Option<u64>| {
            let list = issued_at.map(|issued_at| list(project, issued_at));
            ProjectFileList::new(Id::from_u128(project), list)
        };
        let files = load();
        let first = [1, 2, 3].map(|project| answer(project, Some(5)));
        files.replace(first.into()).unwrap();
        assert_eq!(known(&files), [(1, 5), (2, 5), (3, 5)]);
        files
            .replace(vec![answer(1, None), answer(2, Some(6))])
            .unwrap();
        for files in [files, load()] {
            assert_eq!(known(&files), [(1, 5), (2, 6)]);
            // Ohne temporären Server hilft keine Liste, und abgelaufen hilft sie auch nicht.
            assert!(files.projects().is_empty());
            files.set_source(Some(Source::Here(StockFolder::of(data.path(), KIM))));
            assert!(files.projects().is_empty());
        }
        delete_lists_except(data.path(), Some(KIM));
        assert_eq!(known(&load()).len(), 2);
        delete_lists_except(data.path(), None);
        assert!(known(&load()).is_empty());
    }
}
