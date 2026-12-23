//! Legt Backups in Google Drive ab, siehe `docs/backup.md`.
//!
//! Hoch geht nur, was schon verschlüsselt auf dem Server liegt. Google
//! bekommt nichts Lesbares zu sehen.

mod api;
mod error;
mod fetch;
mod google;
mod plan;
mod saved;
#[cfg(test)]
mod tests;

use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use sha2::{Digest, Sha256};
use tokio::{sync::Notify, time::sleep};
use tracing::{error, info, warn};

use super::{
    BackupError, blocking, list, schedule,
    status::{Failure, OVERDUE_AFTER, OnlyCopy, unix_millis},
};
use crate::{auth::hex, config::BackupConfig, error::with_causes};
use google::{Access, Client, Google, RemoteFile, Sent};
use plan::{Plan, surplus};
use saved::{Connection, LastUpload, Saved};

pub(crate) use api::{CALLBACK_PATH, endpoints};
pub use error::DriveError;
pub use fetch::{Download, RemoteBackup, download, list as list_remote};
pub use google::GoogleApi;
pub use saved::is_paused;
pub(super) use saved::pause_restored;

/// Pause nach einem Fehler.
const RETRY_AFTER: Duration = Duration::from_secs(60 * 60);
/// So oft setzt der Server eine Übertragung fort, die nicht vorankommt.
const MAX_ATTEMPTS: u32 = 6;

/// Die Verbindung zu Google Drive.
pub struct Drive {
    path: PathBuf,
    backup: BackupConfig,
    /// Hier liegen die Backups auf dem Server.
    folder: PathBuf,
    google: Google,
    state: Mutex<State>,
    wake: Notify,
}

#[derive(Default)]
struct State {
    saved: Saved,
    /// `state` des zuletzt begonnenen Verbindens.
    started: Option<String>,
    /// Jemand will nicht bis zur geplanten Zeit warten.
    is_asked: bool,
    /// Entsteht gerade ein Backup nur für Google Drive?
    is_creating: bool,
    progress: Option<Progress>,
    failure: Option<Failure>,
    /// Nach einem Fehler geht es erst dann weiter.
    wait_until: Option<Instant>,
}

#[derive(Clone, Copy)]
struct Progress {
    sent: u64,
    total: u64,
}

/// Was ohne eigenen Ordner für Backups als Nächstes zu tun ist.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Ein neues Backup erstellen und hochladen.
    Create,
    /// Das wartende hochladen.
    Upload,
}

/// Damit arbeitet ein laufender Upload.
struct Session {
    client: Client,
    connection: Connection,
    access: Access,
}

impl Drive {
    /// Unbrauchbare Einstellungen verhindern den Start nicht. Sonst könnte sie auch
    /// niemand auf der Website reparieren.
    pub fn open(data_dir: &Path, backup: BackupConfig, folder: PathBuf, google: GoogleApi) -> Self {
        let path = saved::path(data_dir);
        let saved = saved::load(&path).unwrap_or_else(|error| {
            error!(
                error = &error as &dyn std::error::Error,
                "Die Einstellungen zu Google Drive sind nicht lesbar. Bitte verbinde neu"
            );
            None
        });
        Self {
            path,
            backup,
            folder,
            google: Google::new(google),
            state: Mutex::new(State {
                saved: saved.unwrap_or_default(),
                ..State::default()
            }),
            wake: Notify::new(),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Speichert und übernimmt erst danach. Bei einem Fehler bleibt alles, wie es
    /// ist.
    fn change<E: From<BackupError>>(
        &self,
        change: impl FnOnce(&mut Saved) -> Result<(), E>,
    ) -> Result<(), E> {
        let mut state = self.state();
        let mut saved = state.saved.clone();
        change(&mut saved)?;
        saved::save(&self.path, &saved).map_err(|error| BackupError::io(&self.path, error))?;
        state.saved = saved;
        Ok(())
    }

    /// Lädt so bald wie möglich hoch.
    fn ask(&self) {
        let mut state = self.state();
        state.is_asked = true;
        state.failure = None;
        state.wait_until = None;
        drop(state);
        self.wake();
    }

    pub fn wake(&self) {
        self.wake.notify_one();
    }

    pub async fn woken(&self) {
        self.wake.notified().await;
    }

    pub fn failure(&self) -> Option<Failure> {
        self.state().failure.clone()
    }

    pub fn wants_upload(&self, now: SystemTime) -> bool {
        let state = self.state();
        let saved = &state.saved;
        if !state.is_active() {
            return false;
        }
        let is_waiting = state.is_waiting();
        let last = saved.last_upload.as_ref().map(LastUpload::time);
        state.is_asked || (!is_waiting && saved.plan.is_due(last, now))
    }

    /// Was zu tun ist, wenn Backups nur in Google Drive bleiben. `waiting` ist das
    /// neueste, das noch auf dem Server liegt.
    pub fn next_step(&self, waiting: Option<SystemTime>, now: SystemTime) -> Option<Step> {
        let state = self.state();
        if !state.is_active() {
            return None;
        }
        // Wer nicht warten will, meint den Stand von jetzt.
        if state.is_asked {
            return Some(Step::Create);
        }
        if state.is_waiting() {
            return None;
        }
        let plan = &state.saved.plan;
        if waiting.is_some() {
            // Von einem gescheiterten Versuch oder von vor einem Update. Ist
            // inzwischen das nächste fällig, ist es überholt.
            let is_outdated = plan.is_due(waiting, now);
            return Some(if is_outdated {
                Step::Create
            } else {
                Step::Upload
            });
        }
        let last = state.saved.last_upload.as_ref().map(LastUpload::time);
        plan.is_due(last, now).then_some(Step::Create)
    }

    pub fn begin_creating(&self) {
        let mut state = self.state();
        state.is_asked = false;
        state.is_creating = true;
    }

    pub fn end_creating(&self, error: Option<&BackupError>) {
        let mut state = self.state();
        state.is_creating = false;
        if let Some(error) = error
            && !matches!(error, BackupError::Cancelled)
        {
            error!(
                error = error as &dyn std::error::Error,
                "Das Backup ist fehlgeschlagen. Der nächste Versuch folgt in einer Stunde"
            );
            state.fail(error);
        }
    }

    /// Wie es um die Backups steht, wenn sie nur in Google Drive bleiben. `None`,
    /// wenn sie auf dem Server liegen.
    pub(super) fn only_copy(&self, now: SystemTime, started_at: SystemTime) -> Option<OnlyCopy> {
        if !self.backup.is_drive_only() {
            return None;
        }
        let state = self.state();
        let saved = &state.saved;
        let last_good = saved.last_upload.as_ref().map(LastUpload::time);
        // Gleich nach dem Verbinden ist das erste noch unterwegs. Was dabei
        // schiefgeht, steht in `failure`.
        let since = last_good.or(saved.is_paused.then_some(started_at));
        // Gemessen am Zeitplan, denn er kann auch nur einen Tag je Woche vorsehen.
        let is_overdue = now.checked_sub(OVERDUE_AFTER).is_some_and(|limit| {
            since.is_some_and(|since| since < limit && saved.plan.is_due(Some(since), limit))
        });
        Some(OnlyCopy {
            is_connected: saved.connection.is_some(),
            last_good,
            is_overdue,
        })
    }

    /// Bringt das neueste Backup nach Drive und gibt seinen Namen zurück. Wie es ausgeht, zeigt die Website.
    ///
    /// Mit `may_remove` verschwinden dort überzählige.
    pub async fn upload(&self, now: SystemTime, may_remove: bool) -> Option<String> {
        self.state().is_asked = false;
        let result = self.try_upload(now, may_remove).await;
        let mut state = self.state();
        state.progress = None;
        match result {
            Ok(name) => {
                info!("Das Backup {name} liegt in Google Drive");
                state.failure = None;
                state.wait_until = None;
                Some(name)
            }
            Err(DriveError::Stopped) => None,
            Err(error) => {
                error!(
                    error = &error as &dyn std::error::Error,
                    "Das Backup ist nicht in Google Drive angekommen. Der nächste Versuch \
                     folgt in einer Stunde"
                );
                state.fail(&error);
                None
            }
        }
    }

    async fn try_upload(&self, now: SystemTime, may_remove: bool) -> Result<String, DriveError> {
        let (client, connection, plan) = {
            let Saved {
                client,
                connection,
                plan,
                ..
            } = self.state().saved.clone();
            let (client, connection) = client.zip(connection).ok_or(DriveError::Stopped)?;
            (client, connection, plan)
        };
        let path = self.newest(now).await?.ok_or(DriveError::NoBackup)?;
        let name = schedule::file_name(path.0);
        let backup = open_backup(path.1).await?;

        let access = self
            .google
            .access(&client, &connection.refresh_token)
            .await?;
        let mut session = Session {
            client,
            connection,
            access,
        };
        let folder = self.folder(&session).await?;
        let mut files = self.google.files(&session.access, &folder).await?;
        // Zuerst aufräumen: Bei vollem Drive hülfe es sonst nichts, weniger Backups
        // einzustellen.
        if may_remove {
            self.remove_surplus(&session, &mut files, plan.keep).await?;
        }
        let is_there = |file: &RemoteFile| file.name == name && file.has_size(backup.size);
        if !files.iter().any(is_there) {
            let file = self.send(&mut session, &folder, &name, &backup).await?;
            self.renew(&mut session).await?;
            if !file.matches(backup.size, &backup.sha256) {
                self.google.delete(&session.access, &file.id).await?;
                return Err(DriveError::Damaged);
            }
            files.push(file);
        }
        self.change(|saved| {
            saved.last_upload = Some(LastUpload {
                at: now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs(),
                name: name.clone(),
                size: backup.size,
            });
            check_current(saved, &session)
        })?;
        // Das neue ist sicher angekommen. Ein altes zu viel macht nichts.
        if may_remove && let Err(error) = self.remove_surplus(&session, &mut files, plan.keep).await
        {
            warn!(
                error = &error as &dyn std::error::Error,
                "Alte Backups in Google Drive ließen sich nicht löschen"
            );
        }
        Ok(name)
    }

    /// Das neueste Backup auf dem Server. Zeiten aus der Zukunft zählen nicht.
    async fn newest(&self, now: SystemTime) -> Result<Option<(SystemTime, PathBuf)>, BackupError> {
        let folder = self.folder.clone();
        let backups = blocking(move || list(&folder)).await?;
        Ok(backups.into_iter().rfind(|(time, _)| *time <= now))
    }

    /// Der Ordner in Drive. Hat ihn jemand gelöscht, entsteht ein neuer.
    async fn folder(&self, session: &Session) -> Result<String, DriveError> {
        let known = self.state().saved.folder.clone();
        if let Some(folder) = known
            && self.google.has_folder(&session.access, &folder).await?
        {
            return Ok(folder);
        }
        let folder = self.google.create_folder(&session.access).await?;
        self.change(|saved| {
            saved.folder = Some(folder.clone());
            check_current(saved, session)
        })?;
        Ok(folder)
    }

    async fn remove_surplus(
        &self,
        session: &Session,
        files: &mut Vec<RemoteFile>,
        keep: usize,
    ) -> Result<(), DriveError> {
        let gone: Vec<_> = surplus(files, |file| &file.name, keep)
            .map(|file| file.id.clone())
            .collect();
        for id in gone {
            check_current(&self.state().saved, session)?;
            self.google.delete(&session.access, &id).await?;
            files.retain(|file| file.id != id);
        }
        Ok(())
    }

    /// Überträgt die Datei in Teilen. Bricht die Verbindung ab, geht es dort weiter,
    /// wo Google aufgehört hat.
    async fn send(
        &self,
        session: &mut Session,
        folder: &str,
        name: &str,
        backup: &OpenBackup,
    ) -> Result<RemoteFile, DriveError> {
        let total = backup.size;
        self.show_progress(0, total);
        let upload = self
            .google
            .begin_upload(&session.access, folder, name, total)
            .await?;
        let mut arrived = 0;
        let mut attempts = 0;
        let mut must_ask = false;
        loop {
            check_current(&self.state().saved, session)?;
            // Ein leerer Teil fragt, was angekommen ist.
            let part = if must_ask {
                Vec::new()
            } else {
                backup.part(arrived, self.google.api.part_size).await?
            };
            let result = match self.renew(session).await {
                Ok(()) => {
                    let access = &session.access;
                    self.google
                        .send_part(access, &upload, arrived, part, total)
                        .await
                }
                Err(error) => Err(error),
            };
            let error = match result {
                Ok(Sent::Complete(file)) => return Ok(file),
                Ok(Sent::UpTo(now)) if now >= total => {
                    let answer = "Die Übertragung endet nicht".to_owned();
                    return Err(DriveError::Unexpected(answer));
                }
                Ok(Sent::UpTo(now)) => {
                    let has_moved = now > arrived;
                    let was_question = must_ask;
                    arrived = now;
                    must_ask = false;
                    self.show_progress(arrived, total);
                    if has_moved {
                        attempts = 0;
                        continue;
                    }
                    if was_question {
                        continue;
                    }
                    DriveError::Unexpected("Die Übertragung kommt nicht voran".to_owned())
                }
                Err(error) if error.is_temporary() => {
                    if matches!(error, DriveError::TokenExpired) {
                        session.access = self.new_access(session).await?;
                    }
                    must_ask = true;
                    error
                }
                Err(error) => return Err(error),
            };
            attempts += 1;
            if attempts >= MAX_ATTEMPTS {
                return Err(error);
            }
            warn!(
                error = &error as &dyn std::error::Error,
                "Die Übertragung zu Google Drive stockt und wird fortgesetzt"
            );
            sleep(self.google.api.retry_pause * 2_u32.pow(attempts - 1)).await;
        }
    }

    fn show_progress(&self, sent: u64, total: u64) {
        self.state().progress = Some(Progress { sent, total });
    }

    /// Große Backups brauchen länger, als ein Zugriffstoken gilt.
    async fn renew(&self, session: &mut Session) -> Result<(), DriveError> {
        if !session.access.is_fresh() {
            session.access = self.new_access(session).await?;
        }
        Ok(())
    }

    async fn new_access(&self, session: &Session) -> Result<Access, DriveError> {
        let token = &session.connection.refresh_token;
        self.google.access(&session.client, token).await
    }
}

impl State {
    /// Ist Google Drive verbunden und nicht angehalten?
    fn is_active(&self) -> bool {
        self.saved.connection.is_some() && !self.saved.is_paused
    }

    /// Läuft noch die Pause nach einem Fehler?
    fn is_waiting(&self) -> bool {
        self.wait_until.is_some_and(|until| Instant::now() < until)
    }

    fn fail(&mut self, error: &dyn std::error::Error) {
        self.failure = Some(Failure {
            at: unix_millis(SystemTime::now()),
            reason: with_causes(error),
        });
        self.wait_until = Some(Instant::now() + RETRY_AFTER);
    }
}

/// Hat inzwischen niemand getrennt, neu verbunden oder angehalten?
fn check_current(saved: &Saved, session: &Session) -> Result<(), DriveError> {
    if saved.is_paused || saved.connection.as_ref() != Some(&session.connection) {
        return Err(DriveError::Stopped);
    }
    Ok(())
}

/// Ein Backup, das hochgeht. Es bleibt lesbar, auch wenn der Server es inzwischen
/// als abgelaufen löscht.
struct OpenBackup {
    path: PathBuf,
    file: File,
    size: u64,
    sha256: String,
}

async fn open_backup(path: PathBuf) -> Result<OpenBackup, BackupError> {
    blocking(move || {
        let failed = |error| BackupError::io(&path, error);
        let mut file = File::open(&path).map_err(failed)?;
        let mut sum = Sha256::new();
        let mut buffer = vec![0; 64 * 1024];
        let mut size = 0;
        loop {
            let count = file.read(&mut buffer).map_err(failed)?;
            if count == 0 {
                break;
            }
            sum.update(&buffer[..count]);
            size += count as u64;
        }
        Ok(OpenBackup {
            sha256: hex(&sum.finalize()),
            path,
            file,
            size,
        })
    })
    .await
}

impl OpenBackup {
    async fn part(&self, start: u64, length: u64) -> Result<Vec<u8>, BackupError> {
        let path = self.path.clone();
        let file = self.file.try_clone();
        let length = length.min(self.size.saturating_sub(start));
        blocking(move || {
            let failed = |error| BackupError::io(&path, error);
            let mut file = file.map_err(failed)?;
            file.seek(SeekFrom::Start(start)).map_err(failed)?;
            let mut part = vec![0; usize::try_from(length).unwrap_or(usize::MAX)];
            file.read_exact(&mut part).map_err(failed)?;
            Ok(part)
        })
        .await
    }
}
