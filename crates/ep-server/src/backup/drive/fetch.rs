//! Holt Backups aus Google Drive, um sie einzuspielen. Der Server läuft dabei
//! nicht.

use std::{
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
    time::SystemTime,
};

use tokio::time::sleep;
use tracing::warn;

use super::{
    Access, Connection, DriveError, Google, GoogleApi, MAX_ATTEMPTS, RemoteFile, Sha256, hex,
    saved::{self, Saved},
};
use crate::{
    backup::{BackupError, blocking, create_file, schedule},
    data_dir::DataDir,
};
use sha2::Digest;

/// Ein Backup in Google Drive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteBackup {
    pub time: SystemTime,
    pub name: String,
    /// In Bytes.
    pub size: u64,
}

/// Ein heruntergeladenes Backup und der Zugang, mit dem das gelang.
pub struct Download {
    pub path: PathBuf,
    saved: Saved,
}

struct Reader {
    google: Google,
    saved: Saved,
    access: Access,
}

impl Reader {
    /// `None`, wenn Google Drive nicht verbunden ist.
    async fn open(data_dir: &Path, google: GoogleApi) -> Result<Option<Self>, DriveError> {
        let path = saved::path(data_dir);
        let saved = saved::load(&path).map_err(|error| BackupError::io(&path, error))?;
        let Some(saved) = saved else {
            return Ok(None);
        };
        let google = Google::new(google);
        let Some(access) = access(&google, &saved).await? else {
            return Ok(None);
        };
        Ok(Some(Self {
            google,
            saved,
            access,
        }))
    }

    /// Alle Backups, die ältesten zuerst.
    async fn backups(&self) -> Result<Vec<(RemoteBackup, RemoteFile)>, DriveError> {
        let files = self.google.all_files(&self.access).await?;
        let mut backups: Vec<_> = files
            .into_iter()
            .filter_map(|file| {
                let backup = RemoteBackup {
                    time: schedule::parse_file_name(&file.name)?,
                    name: file.name.clone(),
                    size: file.size()?,
                };
                Some((backup, file))
            })
            .collect();
        backups.sort_by_key(|(backup, _)| backup.time);
        Ok(backups)
    }

    async fn part(&mut self, id: &str, start: u64, length: u64) -> Result<Vec<u8>, DriveError> {
        let mut attempts = 0;
        loop {
            // Große Backups brauchen länger, als ein Zugriffstoken gilt.
            if !self.access.is_fresh() {
                self.renew().await?;
            }
            let result = self.google.read_part(&self.access, id, start, length).await;
            let error = match result {
                Err(error) if error.is_temporary() => error,
                result => return result,
            };
            attempts += 1;
            if attempts >= MAX_ATTEMPTS {
                return Err(error);
            }
            warn!(
                error = &error as &dyn std::error::Error,
                "Das Herunterladen stockt und wird fortgesetzt"
            );
            sleep(self.google.api.retry_pause * 2_u32.pow(attempts - 1)).await;
            if matches!(error, DriveError::TokenExpired) {
                self.renew().await?;
            }
        }
    }

    async fn renew(&mut self) -> Result<(), DriveError> {
        let access = access(&self.google, &self.saved).await?;
        self.access = access.ok_or(DriveError::NotConnected)?;
        Ok(())
    }
}

async fn access(google: &Google, saved: &Saved) -> Result<Option<Access>, DriveError> {
    let (Some(client), Some(Connection { refresh_token, .. })) = (&saved.client, &saved.connection)
    else {
        return Ok(None);
    };
    google.access(client, refresh_token).await.map(Some)
}

/// Alle Backups in Google Drive, die ältesten zuerst. `None`, wenn es nicht
/// verbunden ist.
pub async fn list(
    data_dir: &Path,
    google: GoogleApi,
) -> Result<Option<Vec<RemoteBackup>>, DriveError> {
    let Some(reader) = Reader::open(data_dir, google).await? else {
        return Ok(None);
    };
    let backups = reader.backups().await?;
    Ok(Some(
        backups.into_iter().map(|(backup, _)| backup).collect(),
    ))
}

/// Lädt ein Backup ins Datenverzeichnis und vergleicht seine Prüfsumme.
pub async fn download(
    data: &DataDir,
    name: &str,
    google: GoogleApi,
) -> Result<Download, DriveError> {
    let reader = Reader::open(data.path(), google).await?;
    let mut reader = reader.ok_or(DriveError::NotConnected)?;
    let backups = reader.backups().await?;
    let found = backups.into_iter().find(|(backup, _)| backup.name == name);
    let (RemoteBackup { size, .. }, remote) = found.ok_or(DriveError::UnknownBackup)?;

    let path = data.restore_download();
    let mut file = blocking({
        let path = path.clone();
        move || {
            // Vielleicht ein Rest von einem abgebrochenen Versuch.
            let _ = fs::remove_file(&path);
            create_file(&path, 0o600).map_err(|error| BackupError::io(&path, error))
        }
    })
    .await?;
    let download = Download {
        path,
        saved: reader.saved.clone(),
    };
    let mut sum = Sha256::new();
    let mut arrived = 0;
    while arrived < size {
        let length = reader.google.api.part_size.min(size - arrived);
        let part = reader.part(&remote.id, arrived, length).await?;
        sum.update(&part);
        file = write(file, download.path.clone(), part).await?;
        arrived += length;
    }
    if !remote.matches(size, &hex(&sum.finalize())) {
        return Err(DriveError::Damaged);
    }
    Ok(download)
}

async fn write(mut file: File, path: PathBuf, part: Vec<u8>) -> Result<File, BackupError> {
    blocking(move || {
        file.write_all(&part)
            .map_err(|error| BackupError::io(&path, error))?;
        Ok(file)
    })
    .await
}

impl Download {
    /// Behält nach dem Einspielen den Zugang, mit dem das Herunterladen gelang. Der
    /// aus dem Backup ist vielleicht schon widerrufen.
    pub fn keep_connection(&self, data_dir: &Path) -> Result<(), BackupError> {
        let path = saved::path(data_dir);
        let failed = |error| BackupError::io(&path, error);
        let restored = saved::load(&path).map_err(failed)?.unwrap_or_default();
        let saved = Saved {
            client: self.saved.client.clone(),
            connection: self.saved.connection.clone(),
            is_paused: true,
            is_restored: true,
            ..restored
        };
        saved::save(&path, &saved).map_err(failed)
    }
}
