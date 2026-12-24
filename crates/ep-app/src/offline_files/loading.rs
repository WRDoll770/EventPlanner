//! Lädt eine Kopie, bis sie vollständig und geprüft im Ordner liegt.

use std::{fs, io, path::Path};

use ep_core::{FileContent, ObjectRef};
use tokio::{
    fs::File,
    io::{AsyncSeekExt, AsyncWriteExt, BufWriter, SeekFrom},
    task::spawn_blocking,
};

use super::{Shared, folder::open_part};
use crate::AppError;

const WRITE_BUFFER: usize = 1024 * 1024;

/// Warum eine Kopie noch nicht fertig ist.
#[derive(Debug)]
pub enum Problem {
    /// Die Verbindung fehlt oder brach ab.
    Unreachable,
    /// Beim Server gilt gerade eine andere Fassung. Der Abgleich bringt sie gleich.
    OtherVersion,
    NoSpace,
    /// Es kam etwas anderes an, als der Verlauf nennt.
    Damaged,
    Storage(io::Error),
    Refused(AppError),
}

impl From<io::Error> for Problem {
    fn from(error: io::Error) -> Self {
        use io::ErrorKind::{FileTooLarge, QuotaExceeded, StorageFull};

        match error.kind() {
            StorageFull | QuotaExceeded | FileTooLarge => Self::NoSpace,
            _ => Self::Storage(error),
        }
    }
}

impl From<AppError> for Problem {
    fn from(error: AppError) -> Self {
        match error {
            AppError::Http(_) => Self::Unreachable,
            AppError::Folder(error) => error.into(),
            other => Self::Refused(other),
        }
    }
}

impl Problem {
    /// Ist es beim nächsten Versuch gleich wieder so, wenn niemand etwas tut?
    pub const fn lasts(&self) -> bool {
        matches!(self, Self::NoSpace | Self::Storage(_) | Self::Refused(_))
    }

    /// Was die Person dazu wissen muss. `None`, wenn es von selbst weitergeht.
    pub fn text(&self) -> Option<String> {
        Some(match self {
            Self::Unreachable | Self::OtherVersion => return None,
            Self::NoSpace => "Auf diesem Rechner ist zu wenig Platz.".to_owned(),
            Self::Damaged => "Die Datei kam beschädigt an.".to_owned(),
            Self::Storage(error) => format!("Die Datei lässt sich nicht speichern: {error}"),
            Self::Refused(error) => error.to_string(),
        })
    }
}

/// Lädt den Inhalt `content` der Datei `file`. Was von einem früheren Versuch da ist,
/// muss nicht noch einmal kommen.
///
/// Bricht es ab, bleibt der Anfang für den nächsten Versuch liegen, aber nie unter dem
/// Namen einer fertigen Kopie.
pub async fn load(shared: &Shared, file: ObjectRef, content: FileContent) -> Result<(), Problem> {
    if shared.folder.has(content) {
        return Ok(());
    }
    let part = shared.folder.part(content);
    let result = load_part(shared, file, content, &part).await;
    // Ein halber Rest macht den Platz nur noch enger.
    if matches!(result, Err(Problem::NoSpace | Problem::Damaged)) {
        let _ = fs::remove_file(&part);
        shared.show_loaded(file, 0);
    }
    result?;
    fs::rename(&part, shared.folder.copy(content))?;
    Ok(())
}

async fn load_part(
    shared: &Shared,
    file: ObjectRef,
    content: FileContent,
    part: &Path,
) -> Result<(), Problem> {
    let mut target = File::from_std(open_part(part)?);
    let mut position = target.metadata().await?.len();
    if position > content.size {
        target.set_len(0).await?;
        position = 0;
    }
    shared.show_loaded(file, position);
    if position < content.size {
        let rest = shared.rest_of(file, content, position).await?;
        let (start, mut response) = rest.ok_or(Problem::OtherVersion)?;
        if start != position {
            target.set_len(start).await?;
            position = start;
        }
        target.seek(SeekFrom::Start(position)).await?;
        let mut writer = BufWriter::with_capacity(WRITE_BUFFER, &mut target);
        let result = loop {
            match response.chunk().await {
                Ok(Some(bytes)) => {
                    position += bytes.len() as u64;
                    if position > content.size {
                        break Err(Problem::Damaged);
                    }
                    writer.write_all(&bytes).await?;
                    shared.show_loaded(file, position);
                }
                Ok(None) if position == content.size => break Ok(()),
                // Zu früh zu Ende heißt immer: abgebrochen.
                Ok(None) | Err(_) => break Err(Problem::Unreachable),
            }
        };
        writer.flush().await?;
        result?;
    }
    target.sync_all().await?;
    drop(target);
    let part = part.to_owned();
    let checking = spawn_blocking(move || is_intact(&part, content));
    if checking.await.map_err(io::Error::other)?? {
        Ok(())
    } else {
        Err(Problem::Damaged)
    }
}

/// Liest die Datei noch einmal ganz von der Festplatte.
fn is_intact(path: &Path, content: FileContent) -> io::Result<bool> {
    let mut hasher = blake3::Hasher::new();
    hasher.update_reader(fs::File::open(path)?)?;
    Ok(hasher.count() == content.size && *hasher.finalize().as_bytes() == content.hash)
}
