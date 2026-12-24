//! Lädt eine Kopie, bis sie vollständig und geprüft im Ordner liegt.

use std::{fs, io, path::Path};

use ep_core::{FileContent, ObjectRef};
use reqwest::Response;
use tokio::{
    fs::File,
    io::{AsyncSeekExt, AsyncWriteExt, BufWriter, SeekFrom},
    task::spawn_blocking,
};

use super::{Shared, folder::open_part, may_load};
use crate::{AppError, lan_files::LanFiles};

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
    let rest = async |start| {
        let rest = shared.rest_of(file, content, start).await?;
        rest.ok_or(Problem::OtherVersion)
    };
    let show = |loaded| shared.show_loaded(file, loaded);
    if may_load(&shared.status.borrow()) {
        fill(part, content.size, rest, show).await?;
    } else {
        fill_from_lan(&shared.lan_files, file, content, part, show).await?;
    }
    let part = part.to_owned();
    let checking = spawn_blocking(move || is_intact(&part, content));
    if checking.await.map_err(io::Error::other)?? {
        Ok(())
    } else {
        Err(Problem::Damaged)
    }
}

/// Wie [`fill`], vom temporären Server.
async fn fill_from_lan(
    files: &LanFiles,
    file: ObjectRef,
    content: FileContent,
    part: &Path,
    show: impl Fn(u64),
) -> Result<(), Problem> {
    let found = files.find(file).await.ok_or(Problem::Unreachable)?;
    // Was er nicht hat, wartet wie sonst auf den Hauptserver.
    let found = found.map_err(|_| Problem::Unreachable)?;
    if found.content() != content {
        return Err(Problem::OtherVersion);
    }
    found.check_download()?;
    let mut target = File::from_std(open_part(part)?);
    let mut position = target.metadata().await?.len();
    if position > content.size {
        target.set_len(0).await?;
        position = 0;
    }
    show(position);
    target.seek(SeekFrom::Start(position)).await?;
    let mut writer = BufWriter::with_capacity(WRITE_BUFFER, target);
    let reading = async {
        let mut reading = files.open(&found, position..content.size).await?;
        while let Some(piece) = reading.next().await? {
            writer.write_all(&piece).await?;
            position += piece.len() as u64;
            show(position);
        }
        Ok(())
    }
    .await;
    // Auch nach einem Abbruch soll alles liegen bleiben, was schon da war.
    writer.flush().await?;
    match reading {
        Ok(()) => Ok(writer.get_ref().sync_all().await?),
        Err(AppError::Lan(_) | AppError::TempServer(_)) => Err(Problem::Unreachable),
        Err(error) => Err(error.into()),
    }
}

/// Lädt nach `part`, was dort bis `size` noch fehlt. `rest` liefert den Inhalt ab der
/// genannten Stelle und wo er wirklich beginnt, `show` erfährt, wie viel da ist.
///
/// Ob der Inhalt stimmt, prüft das nicht, nur seine Länge.
pub async fn fill(
    part: &Path,
    size: u64,
    rest: impl AsyncFnOnce(u64) -> Result<(u64, Response), Problem>,
    show: impl Fn(u64),
) -> Result<(), Problem> {
    let mut target = File::from_std(open_part(part)?);
    let mut position = target.metadata().await?.len();
    if position > size {
        target.set_len(0).await?;
        position = 0;
    }
    show(position);
    if position < size {
        let (start, mut response) = rest(position).await?;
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
                    if position > size {
                        break Err(Problem::Damaged);
                    }
                    writer.write_all(&bytes).await?;
                    show(position);
                }
                Ok(None) if position == size => break Ok(()),
                // Zu früh zu Ende heißt immer: abgebrochen.
                Ok(None) | Err(_) => break Err(Problem::Unreachable),
            }
        };
        writer.flush().await?;
        result?;
    }
    target.sync_all().await?;
    Ok(())
}

/// Liest die Datei noch einmal ganz von der Festplatte.
fn is_intact(path: &Path, content: FileContent) -> io::Result<bool> {
    let mut hasher = blake3::Hasher::new();
    hasher.update_reader(fs::File::open(path)?)?;
    Ok(hasher.count() == content.size && *hasher.finalize().as_bytes() == content.hash)
}
