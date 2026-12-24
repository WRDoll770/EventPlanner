use std::{
    collections::{HashMap, HashSet},
    fmt,
    fs::{self, File, OpenOptions, TryLockError},
    io::{self, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    str::FromStr,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::SystemTime,
};

use ep_core::Id;
use tokio::sync::watch;

use crate::{ContentHash, FileStoreError};

/// Wie viel die Ablage aufnimmt, in Bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileLimits {
    /// Größe einer einzelnen Datei.
    pub max_file: u64,
    /// Alle Inhalte zusammen. Angefangene Übertragungen zählen mit ihrer
    /// vollen angekündigten Größe.
    pub max_total: u64,
}

/// Inhalte von Dateien in einem Ordner auf einem lokalen Laufwerk.
///
/// Jeder Inhalt liegt dort einmal, unter seiner Prüfsumme. Dateinamen von
/// Nutzern kennt die Ablage nicht, sie gehören in die Projektdaten.
///
/// Alle Aufrufe warten auf das Laufwerk. In asynchronem Code gehören sie in
/// `tokio::task::spawn_blocking`.
///
/// Klone benutzen dieselbe Ablage. Ein zweites Programm kann den Ordner erst
/// öffnen, wenn hier alle Klone, [`Upload`], [`StoredFile`], [`Cleanup`] und
/// [`KeepAll`] weg sind.
#[derive(Clone, Debug)]
pub struct FileStore {
    shared: Arc<Shared>,
}

#[derive(Debug)]
struct Shared {
    contents: PathBuf,
    uploads: PathBuf,
    limits: FileLimits,
    state: Mutex<State>,
    /// Ändert sich, sobald ein Inhalt vollständig ist.
    added: watch::Sender<()>,
    /// Hält die Sperre des Ordners. Das Betriebssystem löst sie auch nach
    /// einem Absturz.
    _lock: File,
}

#[derive(Debug, Default)]
struct State {
    /// Belegte und für Übertragungen reservierte Bytes.
    used: u64,
    active_uploads: HashSet<UploadKey>,
    /// Anzahl der [`StoredFile`] je Inhalt.
    held: HashMap<ContentHash, usize>,
    /// Für jedes laufende Aufräumen alles, was seit dessen Beginn irgendwann
    /// gehalten wurde.
    cleanups: HashMap<u64, HashSet<ContentHash>>,
    next_cleanup: u64,
    /// Anzahl der [`KeepAll`]. Solange es eines gibt, wird nichts entfernt.
    keep_all: usize,
}

impl FileStore {
    /// Öffnet die Ablage und legt den Ordner an, falls es ihn noch nicht gibt.
    pub fn open(folder: impl AsRef<Path>, limits: FileLimits) -> Result<Self, FileStoreError> {
        let folder = folder.as_ref();
        let contents = folder.join("contents");
        let uploads = folder.join("uploads");
        fs::create_dir_all(&contents)?;
        fs::create_dir_all(&uploads)?;

        let lock = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(folder.join("lock"))?;
        lock.try_lock().map_err(|error| match error {
            TryLockError::WouldBlock => FileStoreError::AlreadyOpen,
            TryLockError::Error(error) => error.into(),
        })?;

        let mut used: u64 = 0;
        for (_, metadata) in entries::<ContentHash>(&contents)? {
            used = used.saturating_add(metadata.len());
        }
        for (key, _) in entries::<UploadKey>(&uploads)? {
            used = used.saturating_add(key.size);
        }
        let state = State {
            used,
            ..State::default()
        };
        Ok(Self {
            shared: Arc::new(Shared {
                contents,
                uploads,
                limits,
                state: Mutex::new(state),
                added: watch::Sender::new(()),
                _lock: lock,
            }),
        })
    }

    /// Beginnt eine Übertragung oder setzt sie fort. Wo es weitergeht, sagt
    /// [`Upload::received`].
    ///
    /// Zum Fortsetzen müssen alle drei Angaben dieselben sein wie beim Beginn.
    /// `id` wählt der Aufrufer. Er muss dafür sorgen, dass niemand die
    /// Übertragung eines anderen fortsetzt.
    ///
    /// Zwei Übertragungen desselben Inhalts mit verschiedener `id` stören sich
    /// nicht. Am Ende liegt der Inhalt trotzdem nur einmal da.
    pub fn upload(&self, id: Id, hash: ContentHash, size: u64) -> Result<Upload, FileStoreError> {
        let limits = self.shared.limits;
        if size > limits.max_file {
            return Err(FileStoreError::FileTooLarge {
                size,
                limit: limits.max_file,
            });
        }
        let key = UploadKey { id, hash, size };
        let path = self.shared.upload_path(key);

        let mut state = self.shared.state();
        if state.active_uploads.contains(&key) {
            return Err(FileStoreError::UploadBusy);
        }
        let mut options = OpenOptions::new();
        options.read(true).write(true);
        let file = match options.open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let available = limits.max_total.saturating_sub(state.used);
                if size > available {
                    return Err(FileStoreError::LimitReached { size, available });
                }
                let file = options.create_new(true).open(&path)?;
                state.used += size;
                file
            }
            Err(error) => return Err(error.into()),
        };
        // Mehr als angekündigt kann hier nur durch Schäden stehen.
        let received = Some(file.metadata()?.len())
            .filter(|len| *len <= size)
            .unwrap_or(0);
        state.active_uploads.insert(key);
        drop(state);

        Ok(Upload {
            shared: Arc::clone(&self.shared),
            key,
            file,
            received,
        })
    }

    /// Sucht einen vollständig gespeicherten Inhalt.
    ///
    /// Damit lässt sich eine Übertragung sparen. Wer nur die Prüfsumme kennt,
    /// hat aber noch kein Recht auf den Inhalt. Das muss der Aufrufer prüfen,
    /// auch bevor er verrät, ob es den Inhalt gibt.
    pub fn find(&self, hash: ContentHash) -> Result<Option<StoredFile>, FileStoreError> {
        // Gesperrt, damit das Aufräumen nicht dazwischenkommt.
        let mut state = self.shared.state();
        match fs::metadata(self.shared.content_path(hash)) {
            Ok(metadata) => Ok(Some(self.shared.hold(&mut state, hash, metadata.len()))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    /// Alle vollständigen Inhalte mit ihrer Größe, ohne bestimmte Reihenfolge.
    pub fn list(&self) -> Result<Vec<(ContentHash, u64)>, FileStoreError> {
        Ok(entries::<ContentHash>(&self.shared.contents)?
            .into_iter()
            .map(|(hash, metadata)| (hash, metadata.len()))
            .collect())
    }

    /// Meldet sich, sobald ein Inhalt vollständig dazugekommen ist.
    pub fn added(&self) -> watch::Receiver<()> {
        self.shared.added.subscribe()
    }

    /// Beginnt, nicht mehr verwendete Inhalte zu entfernen.
    ///
    /// Die Reihenfolge ist wichtig: erst diesen Aufruf, dann nachsehen, welche
    /// Inhalte verwendet werden, dann [`Cleanup::remove_unused`]. Alles, was in
    /// der Zwischenzeit dazukommt, bleibt so erhalten.
    pub fn start_cleanup(&self) -> Cleanup {
        let mut state = self.shared.state();
        let number = state.next_cleanup;
        state.next_cleanup += 1;
        let held = state.held.keys().copied().collect();
        state.cleanups.insert(number, held);
        Cleanup {
            shared: Arc::clone(&self.shared),
            number,
        }
    }

    /// Verhindert, dass Inhalte entfernt werden, solange das Ergebnis lebt.
    ///
    /// Für ein stimmiges Backup gilt diese Reihenfolge: erst dieser Aufruf,
    /// dann die Datenbank sichern, dann [`KeepAll::contents`]. Jeder Inhalt, den
    /// die gesicherte Datenbank verwendet, ist dann in der Liste.
    pub fn keep_all(&self) -> KeepAll {
        self.shared.state().keep_all += 1;
        KeepAll {
            shared: Arc::clone(&self.shared),
        }
    }

    /// Verwirft Übertragungen, bei denen seit `cutoff` nichts mehr ankam, und
    /// gibt ihren Platz frei. Gerade geöffnete bleiben. Liefert die Anzahl.
    pub fn remove_stale_uploads(&self, cutoff: SystemTime) -> Result<usize, FileStoreError> {
        let mut removed = 0;
        for (key, _) in entries::<UploadKey>(&self.shared.uploads)? {
            let mut state = self.shared.state();
            if state.active_uploads.contains(&key) {
                continue;
            }
            // Erst unter der Sperre nachsehen, die Liste kann veraltet sein.
            let modified = match fs::metadata(self.shared.upload_path(key)) {
                Ok(metadata) => metadata.modified()?,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error.into()),
            };
            if modified < cutoff {
                self.shared.remove_upload(&mut state, key)?;
                removed += 1;
            }
        }
        Ok(removed)
    }

    /// Belegte Bytes, einschließlich des Platzes für laufende Übertragungen.
    pub fn used(&self) -> u64 {
        self.shared.state().used
    }
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    // Pfade entstehen nur in diesen zwei Funktionen und nur aus Zahlen. Text
    // von außen kommt hier nicht an.
    fn content_path(&self, hash: ContentHash) -> PathBuf {
        self.contents.join(hash.to_string())
    }

    fn upload_path(&self, key: UploadKey) -> PathBuf {
        self.uploads.join(key.to_string())
    }

    fn hold(self: &Arc<Self>, state: &mut State, hash: ContentHash, size: u64) -> StoredFile {
        *state.held.entry(hash).or_default() += 1;
        for seen in state.cleanups.values_mut() {
            seen.insert(hash);
        }
        StoredFile {
            shared: Arc::clone(self),
            hash,
            size,
        }
    }

    fn remove_upload(&self, state: &mut State, key: UploadKey) -> io::Result<()> {
        fs::remove_file(self.upload_path(key))?;
        state.used = state.used.saturating_sub(key.size);
        Ok(())
    }
}

/// Eine laufende Übertragung.
///
/// Wird sie nicht beendet, bleibt alles bisher Empfangene liegen und lässt
/// sich mit [`FileStore::upload`] fortsetzen, auch nach einem Neustart.
#[derive(Debug)]
pub struct Upload {
    shared: Arc<Shared>,
    key: UploadKey,
    file: File,
    received: u64,
}

impl Upload {
    /// So viele Bytes vom Anfang der Datei sind schon da.
    pub fn received(&self) -> u64 {
        self.received
    }

    /// Hängt den nächsten Teil an. Nach `Ok` ist er auf dem Laufwerk gesichert.
    ///
    /// `checksum` ist die Prüfsumme dieses Teils, berechnet vom Absender. Nach
    /// einem Fehler gilt der Teil als nicht empfangen und kann noch einmal
    /// gesendet werden.
    pub fn write_part(
        &mut self,
        offset: u64,
        part: &[u8],
        checksum: ContentHash,
    ) -> Result<(), FileStoreError> {
        if offset != self.received {
            return Err(FileStoreError::WrongOffset {
                expected: self.received,
            });
        }
        let size = self.key.size;
        if part.len() as u64 > size - self.received {
            return Err(FileStoreError::TooMuchData { size });
        }
        if ContentHash::of(part) != checksum {
            return Err(FileStoreError::DamagedPart);
        }
        // Ein früherer Versuch kann mitten im Teil gescheitert sein.
        self.file.seek(SeekFrom::Start(self.received))?;
        self.file.write_all(part)?;
        self.file.sync_data()?;
        self.received += part.len() as u64;
        Ok(())
    }

    /// Prüft den ganzen Inhalt und übernimmt ihn in die Ablage.
    ///
    /// Erst wenn die Verwendung gespeichert ist, darf der Aufrufer das
    /// Ergebnis loslassen. Vorher schützt es den Inhalt vor dem Aufräumen.
    pub fn finish(mut self) -> Result<StoredFile, FileStoreError> {
        let UploadKey { hash, size, .. } = self.key;
        if self.received != size {
            return Err(FileStoreError::Incomplete {
                received: self.received,
                size,
            });
        }
        // Gelesen wird vom Laufwerk, damit auch Schäden aus der Zeit vor einem
        // Neustart auffallen.
        self.file.seek(SeekFrom::Start(0))?;
        if ContentHash::of_reader(&self.file)? != hash {
            self.shared
                .remove_upload(&mut self.shared.state(), self.key)?;
            return Err(FileStoreError::DamagedFile);
        }
        self.file.sync_all()?;

        let target = self.shared.content_path(hash);
        let stored = {
            let mut state = self.shared.state();
            let replaced = match fs::metadata(&target) {
                Ok(metadata) => metadata.len(),
                Err(error) if error.kind() == io::ErrorKind::NotFound => 0,
                Err(error) => return Err(error.into()),
            };
            // Ersetzt einen vorhandenen Inhalt in einem Schritt. Wäre der alte
            // auf dem Laufwerk beschädigt, ist er damit repariert.
            fs::rename(self.shared.upload_path(self.key), &target)?;
            state.used = state.used.saturating_sub(replaced);
            self.shared.hold(&mut state, hash, size)
        };
        sync_folder(&self.shared.contents)?;
        self.shared.added.send_replace(());
        Ok(stored)
    }

    /// Bricht endgültig ab und gibt den Platz frei.
    pub fn discard(self) -> Result<(), FileStoreError> {
        self.shared
            .remove_upload(&mut self.shared.state(), self.key)?;
        Ok(())
    }
}

impl Drop for Upload {
    fn drop(&mut self) {
        self.shared.state().active_uploads.remove(&self.key);
    }
}

/// Ein vollständiger Inhalt. Solange dieser Wert lebt, wird er nicht entfernt.
///
/// Wer einen Inhalt neu verwendet, auch einen älteren aus dem Verlauf, muss
/// diesen Wert behalten, bis die Verwendung gespeichert ist.
#[derive(Debug)]
pub struct StoredFile {
    shared: Arc<Shared>,
    hash: ContentHash,
    size: u64,
}

impl StoredFile {
    pub fn hash(&self) -> ContentHash {
        self.hash
    }

    /// Größe in Bytes.
    pub fn size(&self) -> u64 {
        self.size
    }

    /// Wo der Inhalt liegt. Nur zum Lesen, und nur solange dieser Wert lebt.
    pub fn path(&self) -> PathBuf {
        self.shared.content_path(self.hash)
    }

    /// Öffnet den Inhalt zum Lesen.
    pub fn open(&self) -> Result<File, FileStoreError> {
        Ok(File::open(self.shared.content_path(self.hash))?)
    }
}

impl Drop for StoredFile {
    fn drop(&mut self) {
        let mut state = self.shared.state();
        if let Some(count) = state.held.get_mut(&self.hash) {
            *count -= 1;
            if *count == 0 {
                state.held.remove(&self.hash);
            }
        }
    }
}

/// Ein begonnenes Aufräumen, siehe [`FileStore::start_cleanup`].
#[derive(Debug)]
pub struct Cleanup {
    shared: Arc<Shared>,
    number: u64,
}

impl Cleanup {
    /// Nennt alle Inhalte, die [`Self::remove_unused`] jetzt entfernen würde.
    pub fn find_unused(
        &self,
        in_use: &HashSet<ContentHash>,
        cutoff: SystemTime,
    ) -> Result<Vec<ContentHash>, FileStoreError> {
        let stored = entries::<ContentHash>(&self.shared.contents)?;
        let mut unused = Vec::new();
        for (hash, metadata) in stored {
            if !in_use.contains(&hash) && metadata.modified()? < cutoff {
                unused.push(hash);
            }
        }
        let state = self.shared.state();
        unused.retain(|hash| !self.is_protected(&state, hash));
        Ok(unused)
    }

    /// Entfernt alle Inhalte, die nicht in `in_use` stehen, seit Beginn des
    /// Aufräumens nicht gehalten wurden und vor `cutoff` ankamen. Liefert die
    /// entfernten.
    ///
    /// `in_use` muss nach [`FileStore::start_cleanup`] ermittelt sein und alles
    /// enthalten, was noch gebraucht wird, auch ältere Stände im Verlauf.
    pub fn remove_unused(
        self,
        in_use: &HashSet<ContentHash>,
        cutoff: SystemTime,
    ) -> Result<Vec<ContentHash>, FileStoreError> {
        let mut removed = Vec::new();
        for hash in self.find_unused(in_use, cutoff)? {
            // Einzeln gesperrt, damit Übertragungen nicht lange warten.
            let mut state = self.shared.state();
            if self.is_protected(&state, &hash) {
                continue;
            }
            let path = self.shared.content_path(hash);
            let size = match fs::metadata(&path) {
                Ok(metadata) => metadata.len(),
                // Ein anderes Aufräumen war schneller.
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error.into()),
            };
            fs::remove_file(path)?;
            state.used = state.used.saturating_sub(size);
            removed.push(hash);
        }
        Ok(removed)
    }

    fn is_protected(&self, state: &State, hash: &ContentHash) -> bool {
        state.keep_all > 0
            || state
                .cleanups
                .get(&self.number)
                .is_none_or(|seen| seen.contains(hash))
    }
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        self.shared.state().cleanups.remove(&self.number);
    }
}

/// Schützt alle Inhalte vor dem Aufräumen, siehe [`FileStore::keep_all`].
#[derive(Debug)]
pub struct KeepAll {
    shared: Arc<Shared>,
}

impl KeepAll {
    /// Alle vollständigen Inhalte, nach Prüfsumme sortiert.
    pub fn contents(&self) -> Result<Vec<StoredFile>, FileStoreError> {
        let mut stored = entries::<ContentHash>(&self.shared.contents)?;
        stored.sort_unstable_by_key(|(hash, _)| *hash);
        let mut state = self.shared.state();
        Ok(stored
            .into_iter()
            .map(|(hash, metadata)| self.shared.hold(&mut state, hash, metadata.len()))
            .collect())
    }
}

impl Drop for KeepAll {
    fn drop(&mut self) {
        self.shared.state().keep_all -= 1;
    }
}

/// Bestimmt den Namen einer angefangenen Datei. Er enthält alles, was zum
/// Fortsetzen nötig ist.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct UploadKey {
    id: Id,
    hash: ContentHash,
    size: u64,
}

impl fmt::Display for UploadKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}-{}-{}", self.id, self.hash, self.size)
    }
}

impl FromStr for UploadKey {
    type Err = ();

    fn from_str(text: &str) -> Result<Self, ()> {
        let mut parts = text.splitn(3, '-');
        let mut next = || parts.next().ok_or(());
        let key = Self {
            id: next()?.parse().map_err(drop)?,
            hash: next()?.parse().map_err(drop)?,
            size: next()?.parse().map_err(drop)?,
        };
        // Nur die eigene Schreibweise, etwa keine führenden Nullen.
        if key.to_string() == text {
            Ok(key)
        } else {
            Err(())
        }
    }
}

/// Alle Dateien im Ordner, deren Name von der Ablage stammt. Fremde, etwa vom
/// Betriebssystem angelegte, bleiben unbeachtet.
fn entries<T: FromStr>(folder: &Path) -> io::Result<Vec<(T, fs::Metadata)>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let Some(name) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse().ok())
        else {
            continue;
        };
        match entry.metadata() {
            Ok(metadata) if metadata.is_file() => found.push((name, metadata)),
            Ok(_) => {}
            // Inzwischen entfernt.
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(found)
}

/// Sichert, dass eine Umbenennung auch einen Stromausfall übersteht.
#[cfg(unix)]
fn sync_folder(folder: &Path) -> io::Result<()> {
    File::open(folder)?.sync_all()
}

/// Windows bietet das für Ordner nicht an. Geht die Umbenennung bei einem
/// Stromausfall verloren, liegt der Inhalt noch als Übertragung da.
#[cfg(not(unix))]
fn sync_folder(_folder: &Path) -> io::Result<()> {
    Ok(())
}
