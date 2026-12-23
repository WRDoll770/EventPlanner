//! Lädt eine Datei, bis sie fertig und geprüft im Ordner liegt.

use std::{
    io::{self, SeekFrom},
    path::Path,
    pin::pin,
    sync::Arc,
    time::Duration,
};

use ep_json::ReceivedState;
use ep_sync::Retry;
use tokio::{
    fs::{self, File, OpenOptions},
    io::{AsyncSeekExt, AsyncWriteExt, BufWriter},
    sync::Notify,
    task::spawn_blocking,
    time::{Instant, sleep},
};

use super::{
    Shared,
    record::{Phase, Record},
    source::{Problem, Rest, Sender, Source},
};
use crate::{
    AppError,
    download::{mark_as_foreign, numbered},
    workspace::local_time,
};

/// Ein Gerät darf kurz weg sein, und ein Absender kann verlängern. Danach fragt die
/// App nicht mehr von selbst.
const KEEP_ASKING: Duration = Duration::from_secs(10 * 60);
const WRITE_BUFFER: usize = 1024 * 1024;

/// Die Datei steht nicht mehr in der Liste.
struct Removed;

enum Trouble {
    Removed,
    Problem(Problem),
}

impl From<Removed> for Trouble {
    fn from(_: Removed) -> Self {
        Self::Removed
    }
}

impl From<Problem> for Trouble {
    fn from(problem: Problem) -> Self {
        Self::Problem(problem)
    }
}

impl From<io::Error> for Trouble {
    fn from(error: io::Error) -> Self {
        Self::Problem(error.into())
    }
}

impl From<AppError> for Trouble {
    fn from(error: AppError) -> Self {
        Self::Problem(match error {
            AppError::Folder(error) => error.into(),
            other => io::Error::other(other).into(),
        })
    }
}

/// Versucht es, bis die Datei fertig ist. Endet, wenn sie nicht mehr in der Liste
/// steht.
pub async fn run(shared: Arc<Shared>, id: String, wake: Arc<Notify>) {
    let file = Loading { shared, id };
    let mut retry = Retry::default();
    let mut not_valid_since = None::<Instant>;
    let mut was_damaged = false;
    loop {
        file.show(ReceivedState::Waiting);
        let loaded_before = file.loaded();
        let attempt = async {
            let place = file.shared.places.acquire().await;
            let _place = place.map_err(|_| Removed)?;
            file.attempt().await
        };
        let problem = match attempt.await {
            Ok(()) | Err(Trouble::Removed) => return,
            Err(Trouble::Problem(problem)) => problem,
        };
        if file.loaded() > loaded_before {
            retry.reset();
            not_valid_since = None;
        }
        let mut pause = retry.next_pause(random());
        let goes_on = match &problem {
            Problem::Unreachable => true,
            Problem::Busy(wait) => {
                pause = pause.max(*wait);
                true
            }
            Problem::NotValid => {
                not_valid_since.get_or_insert_with(Instant::now).elapsed() < KEEP_ASKING
            }
            Problem::FileChanged => {
                was_damaged = false;
                true
            }
            Problem::Damaged => !std::mem::replace(&mut was_damaged, true),
            _ => false,
        };
        let text = problem.to_string();
        if goes_on {
            file.show(ReceivedState::Interrupted(text));
            tokio::select! {
                () = sleep(pause) => {}
                () = wake.notified() => {}
            }
        } else {
            file.show(ReceivedState::Stopped(text));
            wake.notified().await;
            not_valid_since = None;
            was_damaged = false;
            retry.reset();
        }
    }
}

fn random() -> u32 {
    // Ohne Zufall fragen nur mehrere Empfänger im selben Takt.
    getrandom::u32().unwrap_or_default()
}

struct Loading {
    shared: Arc<Shared>,
    id: String,
}

/// Was sich während eines Versuchs nicht ändert.
struct Plan {
    record: Record,
    source: Source,
    number: usize,
    tag: Option<String>,
    final_name: Option<String>,
}

impl Loading {
    fn show(&self, state: ReceivedState) {
        self.shared.show(&self.id, state);
    }

    fn loaded(&self) -> u64 {
        let state = self.shared.state();
        state.live.get(&self.id).map_or(0, |live| live.loaded)
    }

    fn plan(&self) -> Result<Plan, Removed> {
        let state = self.shared.state();
        let record = state.record(&self.id).ok_or(Removed)?.clone();
        let Phase::Loading {
            source,
            number,
            tag,
            final_name,
        } = record.phase.clone()
        else {
            return Err(Removed);
        };
        Ok(Plan {
            record,
            source,
            number,
            tag,
            final_name,
        })
    }

    /// Ändert den Eintrag und speichert ihn.
    fn change(&self, change: impl FnOnce(&mut Record)) -> Result<(), Trouble> {
        self.shared.change(|state| {
            if let Some(record) = state.record_mut(&self.id) {
                change(record);
            }
        })?;
        Ok(())
    }

    async fn attempt(&self) -> Result<(), Trouble> {
        let Plan {
            record,
            source,
            number,
            tag,
            final_name,
        } = self.plan()?;
        let part = record.part();
        if let Some(name) = final_name
            && self.was_published(&record, &name).await?
        {
            return self.done(&record, name).await;
        }
        let mut file = open(&part).await?;
        let mut position = file.metadata().await?.len();
        if tag.is_none() || position > record.size {
            position = cut(&mut file, 0).await?;
        }
        self.shared.show_loaded(&self.id, position);
        let sender = source.connect().await?;
        if tag.is_none() || position < record.size {
            let rest = sender.load(number, position, tag.as_deref()).await?;
            self.accept(&rest, tag.as_deref())?;
            position = cut(&mut file, rest.start).await?;
            self.shared.show_loaded(&self.id, position);
            self.show(ReceivedState::Loading);
            let mut loading = pin!(self.write(&mut file, rest));
            let mut checksums = pin!(self.fetch_checksums(&sender, number));
            // Die Prüfsummen kommen nebenher. Bis die Datei da ist, sind sie es
            // meistens auch, selbst wenn der Link inzwischen abläuft.
            let mut fetched = None;
            let written = loop {
                tokio::select! {
                    written = &mut loading => break written,
                    result = &mut checksums, if fetched.is_none() => fetched = Some(result),
                }
            };
            written?;
            self.show(ReceivedState::Checking);
            match fetched {
                Some(result) => result?,
                None => checksums.await?,
            }
        } else {
            self.show(ReceivedState::Checking);
            self.fetch_checksums(&sender, number).await?;
        }
        file.sync_all().await?;
        self.compare(&mut file).await?;
        drop(file);
        self.publish().await
    }

    /// Merkt sich, zu welchem Stand der Datei gehört, was jetzt kommt.
    fn accept(&self, rest: &Rest, known: Option<&str>) -> Result<(), Trouble> {
        if known == Some(rest.tag.as_str()) {
            return Ok(());
        }
        // Mitten in einer Datei darf sich ihr Stand nicht ändern.
        if rest.start > 0 {
            self.forget_version()?;
            return Err(Problem::FileChanged.into());
        }
        self.change(|record| {
            record.size = rest.size;
            record.checksums.clear();
            if let Phase::Loading { tag, .. } = &mut record.phase {
                *tag = Some(rest.tag.clone());
            }
        })
    }

    /// Danach beginnt der nächste Versuch von vorn.
    fn forget_version(&self) -> Result<(), Trouble> {
        self.change(|record| {
            record.checksums.clear();
            if let Phase::Loading { tag, .. } = &mut record.phase {
                *tag = None;
            }
        })
    }

    async fn write(&self, file: &mut File, rest: Rest) -> Result<(), Trouble> {
        let Rest {
            start,
            size,
            mut response,
            ..
        } = rest;
        let mut position = start;
        let mut writer = BufWriter::with_capacity(WRITE_BUFFER, file);
        let result = loop {
            match response.chunk().await {
                Ok(Some(content)) => {
                    position += content.len() as u64;
                    if position > size {
                        break Err(Problem::Unexpected);
                    }
                    writer.write_all(&content).await?;
                    self.shared.show_loaded(&self.id, position);
                }
                Ok(None) if position == size => break Ok(()),
                // Zu früh zu Ende heißt immer: abgebrochen.
                Ok(None) | Err(_) => break Err(Problem::Unreachable),
            }
        };
        // Auch nach einem Abbruch bleibt, was schon da ist.
        writer.flush().await?;
        Ok(result?)
    }

    async fn fetch_checksums(&self, sender: &Sender, number: usize) -> Result<(), Trouble> {
        loop {
            let Plan { record, tag, .. } = self.plan()?;
            let Some((start, length)) = record.missing_checksum() else {
                return Ok(());
            };
            let (current, checksum) = sender.checksum(number, start, length).await?;
            if tag != Some(current) {
                self.forget_version()?;
                return Err(Problem::FileChanged.into());
            }
            self.change(|record| record.checksums.push(checksum))?;
        }
    }

    /// Vergleicht die ganze Datei auf der Festplatte mit dem Original. Ab der ersten
    /// falschen Stelle lädt der nächste Versuch neu.
    async fn compare(&self, file: &mut File) -> Result<(), Trouble> {
        let Plan { record, .. } = self.plan()?;
        let comparing = spawn_blocking(move || record.first_difference(&record.part()));
        let difference = comparing.await.map_err(io::Error::other)??;
        match difference {
            None => Ok(()),
            Some(position) => {
                let position = cut(file, position).await?;
                self.shared.show_loaded(&self.id, position);
                Err(Problem::Damaged.into())
            }
        }
    }

    /// Gibt der fertigen Datei ihren Namen, ohne je eine andere zu ersetzen.
    async fn publish(&self) -> Result<(), Trouble> {
        let Plan { record, .. } = self.plan()?;
        for name in numbered(&record.name) {
            let target = record.folder.join(&name);
            if fs::symlink_metadata(&target).await.is_ok() {
                continue;
            }
            self.change(|record| {
                if let Phase::Loading { final_name, .. } = &mut record.phase {
                    *final_name = Some(name.clone());
                }
            })?;
            match rename_to_new(&record.part(), &target).await {
                Ok(()) => return self.done(&record, name).await,
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error.into()),
            }
        }
        Err(io::Error::from(io::ErrorKind::AlreadyExists).into())
    }

    /// Endete die App genau beim Umbenennen, liegt die Datei vielleicht schon richtig.
    async fn was_published(&self, record: &Record, name: &str) -> Result<bool, Trouble> {
        let (target, record) = (record.folder.join(name), record.clone());
        let looking = spawn_blocking(move || {
            let is_same = record.missing_checksum().is_none()
                && matches!(record.first_difference(&target), Ok(None));
            if is_same {
                let _ = std::fs::remove_file(record.part());
            }
            is_same
        });
        Ok(looking.await.map_err(io::Error::other)?)
    }

    async fn done(&self, record: &Record, name: String) -> Result<(), Trouble> {
        mark_as_foreign(&record.folder, &name).await;
        self.shared.change(|state| {
            let now = local_time().as_unix_millis();
            if let Some(record) = state.record_mut(&self.id) {
                record.name = name;
                let delete_at = record.keep_ms.map(|keep| now.saturating_add(keep));
                record.phase = Phase::Done { delete_at };
                let size = record.size;
                state.show(&self.id, ReceivedState::Done);
                if let Some(live) = state.live.get_mut(&self.id) {
                    live.loaded = size;
                }
            }
        })?;
        self.shared.due_changed.notify_one();
        Ok(())
    }
}

/// Öffnet, was schon da ist, oder legt es an.
async fn open(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(false);
    options.open(path).await
}

/// Verwirft alles ab `position`. Dort geht das Schreiben weiter.
async fn cut(file: &mut File, position: u64) -> io::Result<u64> {
    if file.metadata().await?.len() != position {
        file.set_len(position).await?;
    }
    file.seek(SeekFrom::Start(position)).await
}

/// Benennt um, aber nie über eine vorhandene Datei. `rename` allein ersetzte sie.
async fn rename_to_new(from: &Path, to: &Path) -> io::Result<()> {
    match fs::hard_link(from, to).await {
        // Mit dem zweiten Namen ist alles getan. Bleibt der erste liegen, stört er nur.
        Ok(()) => {
            let _ = fs::remove_file(from).await;
            Ok(())
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Err(error),
        // USB-Sticks kennen meistens keine zweiten Namen.
        Err(_) => match fs::symlink_metadata(to).await {
            Ok(_) => Err(io::ErrorKind::AlreadyExists.into()),
            Err(_) => fs::rename(from, to).await,
        },
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    #[tokio::test]
    async fn renaming_never_replaces_a_file() {
        let folder = TempDir::new().unwrap();
        let (from, to) = (folder.path().join("a"), folder.path().join("b"));
        std::fs::write(&from, "neu").unwrap();
        std::fs::write(&to, "alt").unwrap();
        let error = rename_to_new(&from, &to).await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&to).unwrap(), b"alt");
        std::fs::remove_file(&to).unwrap();
        rename_to_new(&from, &to).await.unwrap();
        assert_eq!(std::fs::read(&to).unwrap(), b"neu");
        assert!(!from.exists());
    }
}
