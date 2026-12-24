//! Inhalte der Dateien aus Projekten, die ohne Server entstanden sind.
//!
//! Sie liegen in derselben Art Ablage wie beim Hauptserver, benannt nach ihrer
//! Prüfsumme. Welche Datei welchen Inhalt hat, steht nur im Verlauf.

use std::{
    collections::HashSet,
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, SystemTime},
};

use ep_core::{FileContent, Id};
use ep_store::{ContentHash, FileLimits, FileStore, FileStoreError, StoredFile};
use tokio::task::spawn_blocking;

use crate::AppError;

const FOLDER: &str = "dateien-ohne-server";
/// Auf dem eigenen Rechner lädt immer nur eine Oberfläche etwas hinein.
const OWN: Id = Id::from_u128(0);
/// Wie viel passt, entscheidet nur die Festplatte.
const LIMITS: FileLimits = FileLimits {
    max_file: u64::MAX,
    max_total: u64::MAX,
};
/// So lange bleibt ein Inhalt, zu dem es keine Datei gibt. Vielleicht trägt die
/// Oberfläche ihn gerade erst ein.
const KEEP: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Clone, Debug)]
pub struct LocalFiles {
    folder: PathBuf,
    /// Erst beim ersten Zugriff offen. Wer nie Dateien ohne Server hat, bekommt auch
    /// keinen Ordner dafür.
    store: Arc<Mutex<Option<FileStore>>>,
}

impl LocalFiles {
    pub fn new(data: &Path) -> Self {
        Self::in_folder(data.join(FOLDER))
    }

    /// Eine eigene Ablage in diesem Ordner.
    pub fn in_folder(folder: PathBuf) -> Self {
        Self {
            folder,
            store: Arc::default(),
        }
    }

    fn open(&self) -> Result<FileStore, AppError> {
        let mut store = self.store.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(store) = &*store {
            return Ok(store.clone());
        }
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.create(&self.folder)?;
        let new = FileStore::open(&self.folder, LIMITS)?;
        // Was die App beim letzten Mal nicht zu Ende gespeichert hat, wählt die Person
        // neu aus.
        new.remove_stale_uploads(SystemTime::now())?;
        *store = Some(new.clone());
        Ok(new)
    }

    /// Führt `work` aus, ohne andere Aufgaben aufzuhalten.
    async fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce(&FileStore) -> Result<T, AppError> + Send + 'static,
    ) -> Result<T, AppError> {
        let files = self.clone();
        let running = spawn_blocking(move || work(&files.open()?));
        running.await.map_err(io::Error::other)?
    }

    /// Nimmt den Teil ab `offset` auf und liefert, wie viele Bytes danach da sind. Weicht
    /// das vom Ende des Teils ab, geht es dort weiter. Sind es alle, ist der Inhalt geprüft
    /// und gespeichert.
    pub async fn add(
        &self,
        content: FileContent,
        offset: u64,
        part: Vec<u8>,
    ) -> Result<u64, AppError> {
        if self.find(content).await?.is_some() {
            return Ok(content.size);
        }
        self.add_from(OWN, content, offset, part).await
    }

    /// Wie [`Self::add`], aber `sender` muss alles selbst bringen, auch wenn der Inhalt schon
    /// hier liegt.
    pub async fn add_from(
        &self,
        sender: Id,
        content: FileContent,
        offset: u64,
        part: Vec<u8>,
    ) -> Result<u64, AppError> {
        self.run(move |store| {
            let hash = ContentHash::from_bytes(content.hash);
            let mut upload = store.upload(sender, hash, content.size)?;
            if offset == upload.received()
                && let Err(error) = upload.write_part(offset, &part, ContentHash::of(&part))
            {
                // Ein halber Rest macht den Platz nur noch enger.
                if matches!(error, FileStoreError::DiskFull(_)) {
                    upload.discard()?;
                }
                return Err(error.into());
            }
            let received = upload.received();
            if received == content.size {
                upload.finish()?;
            }
            Ok(received)
        })
        .await
    }

    /// `None`, wenn der Inhalt nicht hier liegt.
    pub async fn find(&self, content: FileContent) -> Result<Option<StoredFile>, AppError> {
        if !self.folder.exists() {
            return Ok(None);
        }
        let hash = ContentHash::from_bytes(content.hash);
        self.run(move |store| Ok(store.find(hash)?)).await
    }

    /// Beginnt das Aufräumen. Erst danach darf der Aufrufer ermitteln, was bleiben muss.
    /// `None`, wenn es nichts aufzuräumen gibt.
    pub async fn start_cleanup(&self) -> Result<Option<Cleanup>, AppError> {
        if !self.folder.exists() {
            return Ok(None);
        }
        self.run(|store| {
            Ok(Some(Cleanup {
                handed: store.start_cleanup(),
                unknown: store.start_cleanup(),
            }))
        })
        .await
    }
}

pub struct Cleanup {
    handed: ep_store::Cleanup,
    unknown: ep_store::Cleanup,
}

impl Cleanup {
    /// Löscht sofort alles außer `needed`.
    pub async fn keep_only(
        self,
        needed: impl IntoIterator<Item = FileContent>,
    ) -> Result<(), AppError> {
        let needed = needed.into_iter();
        let needed = needed
            .map(|content| ContentHash::from_bytes(content.hash))
            .collect();
        let work = move || self.handed.remove_unused(&needed, SystemTime::now() + KEEP);
        spawn_blocking(work).await.map_err(io::Error::other)??;
        Ok(())
    }

    /// Löscht alles außer `needed`. Was in keiner Datei steht, also auch nicht in `known`,
    /// bleibt noch eine Weile.
    pub async fn finish(
        self,
        needed: impl IntoIterator<Item = FileContent>,
        known: impl IntoIterator<Item = FileContent>,
    ) -> Result<(), AppError> {
        let hashes = |contents: &mut dyn Iterator<Item = FileContent>| -> HashSet<ContentHash> {
            contents.map(|c| ContentHash::from_bytes(c.hash)).collect()
        };
        let needed = hashes(&mut needed.into_iter());
        let known = hashes(&mut known.into_iter());
        let work = move || {
            let now = SystemTime::now();
            let later = now + KEEP;
            let mut keep = needed.clone();
            // Alles, was niemand kennt.
            let unused = self.handed.find_unused(&needed, later)?;
            keep.extend(unused.into_iter().filter(|hash| !known.contains(hash)));
            self.handed.remove_unused(&keep, later)?;
            let earlier = now.checked_sub(KEEP).unwrap_or(SystemTime::UNIX_EPOCH);
            self.unknown.remove_unused(&needed, earlier)?;
            Ok::<_, FileStoreError>(())
        };
        spawn_blocking(work).await.map_err(io::Error::other)??;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    fn content(bytes: &[u8]) -> FileContent {
        FileContent {
            hash: *blake3::hash(bytes).as_bytes(),
            size: bytes.len() as u64,
        }
    }

    async fn read(files: &LocalFiles, bytes: &[u8]) -> Option<Vec<u8>> {
        let found = files.find(content(bytes)).await.unwrap()?;
        Some(fs::read(found.path()).unwrap())
    }

    #[tokio::test]
    async fn parts_become_a_file_only_when_all_are_there() {
        let data = TempDir::new().unwrap();
        let files = LocalFiles::new(data.path());
        assert_eq!(read(&files, b"abcdef").await, None);
        assert!(!data.path().join(FOLDER).exists());

        let whole = content(b"abcdef");
        let add = |offset, part: &[u8]| files.add(whole, offset, part.to_vec());
        assert_eq!(add(0, b"abcd").await.unwrap(), 4);
        assert_eq!(read(&files, b"abcdef").await, None);
        // Ein doppelter Teil sagt nur, wo es weitergeht.
        assert_eq!(add(0, b"abcd").await.unwrap(), 4);
        assert_eq!(add(4, b"ef").await.unwrap(), 6);
        assert_eq!(read(&files, b"abcdef").await.unwrap(), b"abcdef");
        // Zweimal dasselbe braucht den Platz nur einmal.
        assert_eq!(add(0, b"abcd").await.unwrap(), 6);

        assert_eq!(files.add(content(b""), 0, Vec::new()).await.unwrap(), 0);
        assert_eq!(read(&files, b"").await.unwrap(), b"");

        let damaged = files.add(content(b"xyz"), 0, b"xyy".to_vec()).await;
        assert!(damaged.is_err());
        assert_eq!(read(&files, b"xyz").await, None);
    }

    #[tokio::test]
    async fn cleaning_leaves_new_contents_alone() {
        let data = TempDir::new().unwrap();
        let files = LocalFiles::new(data.path());
        for bytes in [&b"a"[..], b"b", b"c"] {
            files.add(content(bytes), 0, bytes.to_vec()).await.unwrap();
        }
        let cleanup = files.start_cleanup().await.unwrap().unwrap();
        let (a, b) = (content(b"a"), content(b"b"));
        cleanup.finish([a], [a, b]).await.unwrap();
        assert!(read(&files, b"a").await.is_some());
        assert!(read(&files, b"b").await.is_none());
        // Den Eintrag dazu speichert die Oberfläche vielleicht gerade.
        assert!(read(&files, b"c").await.is_some());
    }

    /// `/dev/full` ist eine Festplatte ohne freien Platz.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn full_disk_is_explained_and_leaves_nothing() {
        let data = TempDir::new().unwrap();
        let files = LocalFiles::new(data.path());
        files.add(content(b"a"), 0, b"a".to_vec()).await.unwrap();
        let new = content(b"new");
        let hash = ContentHash::from_bytes(new.hash);
        let uploads = data.path().join(FOLDER).join("uploads");
        let unfinished = uploads.join(format!("{OWN}-{hash}-3"));
        std::os::unix::fs::symlink("/dev/full", unfinished).unwrap();
        let error = files.add(new, 0, b"new".to_vec()).await.unwrap_err();
        assert!(error.to_string().contains("zu wenig Platz"), "{error}");
        assert_eq!(fs::read_dir(uploads).unwrap().count(), 0);
        // Mit Platz klappt derselbe Versuch.
        assert_eq!(files.add(new, 0, b"new".to_vec()).await.unwrap(), 3);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn only_the_owner_can_read_the_files() {
        use std::os::unix::fs::PermissionsExt;

        let data = TempDir::new().unwrap();
        let files = LocalFiles::new(data.path());
        files.add(content(b"a"), 0, b"a".to_vec()).await.unwrap();
        let folder = fs::metadata(data.path().join(FOLDER)).unwrap();
        assert_eq!(folder.permissions().mode() & 0o777, 0o700);
    }
}
