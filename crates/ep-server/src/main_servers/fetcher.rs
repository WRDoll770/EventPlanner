//! Server 1 holt von Server 2 Dateien, auf die seine Einträge verweisen und die
//! ihm fehlen. Das kommt vor, wenn er ein Backup eingespielt hat.
//!
//! Er fragt jedes Stück einzeln an. So sammelt sich nichts im Arbeitsspeicher,
//! und Änderungen kommen immer dazwischen.

use std::{
    collections::{BTreeSet, VecDeque},
    future::pending,
    time::Duration,
};

use ep_store::{ContentHash, FileStore, FileStoreError, Store, Upload};
use ep_sync::peer::{FileHash, FileInfo, FirstMessage, Part, PeerSender};
use tokio::{
    task::{JoinError, JoinHandle, spawn_blocking},
    time::{Instant, sleep_until},
};
use tracing::{error, info, warn};

use super::{UPLOADS, copier::blocking, link::LinkError};

/// So viele Dateien stehen höchstens in einer Frage.
const ASK_AT_ONCE: usize = 1000;
/// Nach einem Abbruch schreibt oder prüft die alte Verbindung womöglich noch.
const BUSY_PAUSE: Duration = Duration::from_secs(1);
/// Etwa wenn das Laufwerk voll ist.
const ERROR_PAUSE: Duration = Duration::from_secs(60);

pub struct Fetcher {
    store: Store,
    files: FileStore,
    /// Bis zu dieser Änderung sind alle Verweise geprüft.
    seen: i64,
    /// Diese Dateien fehlen hier, und Server 2 hat sie.
    waiting: VecDeque<FileInfo>,
    current: Option<Fetching>,
    /// Vorher beginnt keine Datei.
    not_before: Instant,
    unusable: usize,
}

enum Fetching {
    /// Server 2 schickt gleich das nächste Stück.
    Receiving(FileInfo, Upload),
    /// Alles ist da. Das Prüfen einer großen Datei dauert Minuten.
    Checking(FileInfo, JoinHandle<Result<(), FileStoreError>>),
}

pub enum Step {
    Start,
    Checked(Result<Result<(), FileStoreError>, JoinError>),
}

impl Fetcher {
    pub fn new(store: Store, files: FileStore) -> Self {
        Self {
            store,
            files,
            seen: 0,
            waiting: VecDeque::new(),
            current: None,
            not_before: Instant::now(),
            unusable: 0,
        }
    }

    /// So viele Dateien kommen noch.
    pub fn open(&self) -> usize {
        self.waiting.len() + usize::from(self.current.is_some())
    }

    /// So viele sind auch auf Server 2 nicht mehr brauchbar.
    pub fn unusable(&self) -> usize {
        self.unusable
    }

    /// Fragt nach allem, was seit dem letzten Mal verwendet wird und hier fehlt.
    pub async fn ask(&mut self, sender: &mut PeerSender) -> Result<(), LinkError> {
        let (contents, seen) = self.store.file_contents_after(self.seen).await?;
        self.seen = seen;
        if contents.is_empty() {
            return Ok(());
        }
        let files = self.files.clone();
        let missing = blocking(move || {
            let used: BTreeSet<_> = contents
                .iter()
                .map(|content| ContentHash::from_bytes(content.hash))
                .collect();
            let mut missing = Vec::new();
            for hash in used {
                if files.find(hash)?.is_none() {
                    missing.push(FileHash(hash));
                }
            }
            Ok(missing)
        })
        .await?;
        for hashes in missing.chunks(ASK_AT_ONCE) {
            let hashes = hashes.to_vec();
            sender.send(&FirstMessage::FilesWanted { hashes }).await?;
        }
        Ok(())
    }

    /// Diese der gefragten Dateien hat Server 2.
    pub fn found(&mut self, files: Vec<FileInfo>) {
        self.waiting.extend(files);
    }

    /// Wartet, bis hier ohne Server 2 etwas zu tun ist. Ein Abbruch schadet nicht.
    pub async fn next_step(&mut self) -> Step {
        match &mut self.current {
            Some(Fetching::Checking(_, check)) => Step::Checked(check.await),
            None if !self.waiting.is_empty() => {
                sleep_until(self.not_before).await;
                Step::Start
            }
            _ => pending().await,
        }
    }

    pub async fn take_step(
        &mut self,
        step: Step,
        sender: &mut PeerSender,
    ) -> Result<(), LinkError> {
        match step {
            Step::Start => self.start(sender).await,
            Step::Checked(result) => {
                let Some(Fetching::Checking(info, _)) = self.current.take() else {
                    return Ok(());
                };
                match result.map_err(|_| LinkError::Lost)? {
                    Ok(()) => info!(hash = %info.hash.0, "Eine Datei ist von Server 2 zurück"),
                    Err(FileStoreError::DamagedFile) => self.give_up(info.hash),
                    Err(error) => self.postpone(info, &error),
                }
                Ok(())
            }
        }
    }

    async fn start(&mut self, sender: &mut PeerSender) -> Result<(), LinkError> {
        let Some(info) = self.waiting.pop_front() else {
            return Ok(());
        };
        let files = self.files.clone();
        let upload = blocking(move || {
            // Inzwischen kann sie auch von einem Gerät gekommen sein.
            if files.find(info.hash.0)?.is_some() {
                return Ok(Ok(None));
            }
            Ok(files.upload(UPLOADS, info.hash.0, info.size).map(Some))
        });
        match upload.await? {
            Ok(Some(upload)) => self.go_on(info, upload, sender).await,
            Ok(None) => Ok(()),
            Err(error) => {
                self.postpone(info, &error);
                Ok(())
            }
        }
    }

    /// Fragt nach dem nächsten Stück oder prüft, wenn alles da ist.
    async fn go_on(
        &mut self,
        info: FileInfo,
        upload: Upload,
        sender: &mut PeerSender,
    ) -> Result<(), LinkError> {
        self.current = Some(if upload.received() < info.size {
            let hash = info.hash;
            let offset = upload.received();
            sender
                .send(&FirstMessage::PartWanted { hash, offset })
                .await?;
            Fetching::Receiving(info, upload)
        } else {
            let check = spawn_blocking(move || upload.finish().map(drop));
            Fetching::Checking(info, check)
        });
        Ok(())
    }

    /// Ein Stück ist da.
    pub async fn store_part(
        &mut self,
        part: Part,
        sender: &mut PeerSender,
    ) -> Result<(), LinkError> {
        let Some(Fetching::Receiving(info, mut upload)) = self.current.take() else {
            return Err(LinkError::Protocol);
        };
        // Sonst fragte Server 1 endlos nach derselben Stelle.
        if part.bytes.is_empty() {
            return Err(LinkError::Protocol);
        }
        let written = blocking(move || {
            let written = upload.write_part(upload.received(), &part.bytes, part.checksum);
            Ok(written.map(|()| upload))
        });
        match written.await? {
            Ok(upload) => self.go_on(info, upload, sender).await,
            Err(FileStoreError::TooMuchData { .. } | FileStoreError::DamagedPart) => {
                Err(LinkError::Protocol)
            }
            Err(error) => {
                self.postpone(info, &error);
                Ok(())
            }
        }
    }

    /// Server 2 kann das gefragte Stück nicht liefern.
    pub async fn part_missing(&mut self, hash: FileHash) -> Result<(), LinkError> {
        match self.current.take() {
            Some(Fetching::Receiving(info, upload)) if info.hash == hash => {
                blocking(move || upload.discard()).await?;
                self.give_up(hash);
                Ok(())
            }
            _ => Err(LinkError::Protocol),
        }
    }

    /// Die anderen Dateien sind zuerst dran, danach kommt ein neuer Versuch.
    fn postpone(&mut self, info: FileInfo, error: &FileStoreError) {
        let pause = if matches!(error, FileStoreError::UploadBusy) {
            BUSY_PAUSE
        } else {
            warn!(
                error = error as &dyn std::error::Error,
                hash = %info.hash.0,
                "Eine Datei von Server 2 lässt sich nicht speichern. Server 1 versucht es weiter"
            );
            ERROR_PAUSE
        };
        self.waiting.push_back(info);
        self.not_before = Instant::now() + pause;
    }

    /// Ein neuer Versuch hilft erst nach dem nächsten Verbinden.
    fn give_up(&mut self, hash: FileHash) {
        error!(
            hash = %hash.0,
            "Eine Datei fehlt auf Server 1, und auf Server 2 ist sie beschädigt"
        );
        self.unusable += 1;
    }
}
