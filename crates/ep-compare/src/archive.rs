//! Öffnet ZIP-Archive im Arbeitsspeicher und vergleicht ihren Inhalt.
//!
//! Auch MVR- und GDTF-Dateien sind ZIP-Archive. Geschrieben wird nie etwas.
//! Pfade aus einem Archiv sind nur Text zum Anzeigen, deshalb richten `..`,
//! absolute Pfade und Verknüpfungen keinen Schaden an.

use std::{
    borrow::Cow,
    collections::BTreeMap,
    error::Error,
    fmt,
    io::{self, Cursor, Read},
    pin::pin,
    task::{Context, Poll, Waker},
};

// `ZipIterable` gilt bei `zip` noch als unfertig und kann sich mit jeder Version
// ändern. Das fiele beim Übersetzen auf, nicht erst beim Benutzen.
use zip::{
    CompressionMethod,
    read::{Config, OwnedZipFileEntry, ZipFile, ZipReadOptions},
    result::ZipError,
    unstable::read::ZipIterable,
};

/// Grenzen gegen Archive, die beim Entpacken riesig werden. Gezählt wird, was
/// wirklich herauskommt, nicht was das Archiv behauptet.
#[derive(Clone, Copy, Debug)]
struct Limits {
    entries: usize,
    entry_bytes: u64,
    /// Alles, was ein Vergleich aus beiden Archiven zusammen entpackt.
    total_bytes: u64,
    /// So oft lässt sich ein Archiv in einem Archiv öffnen.
    depth: usize,
}

const MEGABYTE: u64 = 1024 * 1024;
/// So viele Bytes werden zwischen zwei Pausen entpackt.
const STEP: usize = 64 * 1024;

const LIMITS: Limits = Limits {
    entries: 10_000,
    entry_bytes: 100 * MEGABYTE,
    total_bytes: 500 * MEGABYTE,
    depth: 2,
};

/// Ein geöffnetes Archiv. Entpackt wird erst beim Lesen eines Eintrags.
#[derive(Debug)]
pub struct Archive<'a> {
    content: Cow<'a, [u8]>,
    entries: Vec<ArchiveEntry>,
    limits: Limits,
    depth: usize,
}

/// Ein Eintrag in einem Archiv.
#[derive(Debug)]
pub struct ArchiveEntry {
    /// Nur zum Anzeigen. Kann alles enthalten und mehrfach vorkommen.
    pub path: String,
    pub kind: EntryKind,
    /// Größe in Bytes, wie das Archiv sie angibt. Sie kann falsch sein.
    pub claimed_size: u64,
    /// Der wievielte Eintrag im Archiv, ab 0.
    pub index: usize,
    source: OwnedZipFileEntry,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
    File,
    Folder,
    /// Der Inhalt ist das Ziel. Verfolgt wird es nie.
    Link,
}

impl<'a> Archive<'a> {
    /// Liest das Verzeichnis eines Archivs. `content` ist der ganze Inhalt
    /// der Datei.
    pub fn open(content: impl Into<Cow<'a, [u8]>>) -> Result<Self, ArchiveError> {
        Self::open_with(content.into(), LIMITS, 0)
    }

    fn open_with(
        content: Cow<'a, [u8]>,
        limits: Limits,
        depth: usize,
    ) -> Result<Self, ArchiveError> {
        // Anders als `ZipArchive` behält `ZipIterable` Einträge mit gleichem
        // Namen und nennt die Anzahl, bevor es sie alle liest.
        let mut archive = ZipIterable::try_new(Cursor::new(&*content), Config::default())
            .map_err(|_| ArchiveError::Damaged)?;
        if archive.len() > limits.entries {
            return Err(ArchiveError::TooManyEntries);
        }
        let mut entries = Vec::new();
        let mut packed_bytes = 0u64;
        for entry in archive.files().map_err(|_| ArchiveError::Damaged)? {
            let entry = entry.map_err(|_| ArchiveError::Damaged)?;
            if entry.encrypted() {
                return Err(ArchiveError::Encrypted);
            }
            packed_bytes = packed_bytes.saturating_add(entry.compressed_size());
            entries.push(ArchiveEntry {
                path: match entry.name() {
                    Ok(name) => name.into_owned(),
                    Err(_) => String::from_utf8_lossy(entry.name_raw()).into_owned(),
                },
                kind: if entry.is_dir() {
                    EntryKind::Folder
                } else if entry.is_symlink() {
                    EntryKind::Link
                } else {
                    EntryKind::File
                },
                claimed_size: entry.size(),
                index: entries.len(),
                source: entry.into(),
            });
        }
        // Mehr geht nur, wenn sich Einträge dieselben Daten teilen. So sind
        // Archive gebaut, die aus wenigen Bytes riesige Mengen machen.
        if packed_bytes > content.len() as u64 {
            return Err(ArchiveError::Damaged);
        }
        Ok(Self {
            content,
            entries,
            limits,
            depth,
        })
    }

    /// Alle Einträge in der Reihenfolge des Archivs.
    pub fn entries(&self) -> &[ArchiveEntry] {
        &self.entries
    }

    /// Entpackt einen Eintrag in den Arbeitsspeicher, zum Beispiel für
    /// [`crate::FileKind::of`] oder [`crate::Text::read`].
    pub fn read(&self, entry: &ArchiveEntry) -> Result<Vec<u8>, ArchiveError> {
        at_once(self.read_in_steps(entry, async || ()))
    }

    /// Wie [`Self::read`], ruft aber nach jedem Stück `pause` auf. So bleibt eine
    /// Oberfläche bedienbar, die nur einen Thread hat. Abbrechen heißt, die
    /// Future fallen zu lassen.
    pub async fn read_in_steps(
        &self,
        entry: &ArchiveEntry,
        mut pause: impl AsyncFnMut(),
    ) -> Result<Vec<u8>, ArchiveError> {
        let mut source = Cursor::new(&*self.content);
        let mut file = entry.unpack(&mut source)?;
        let mut buffer = vec![0; STEP];
        let mut content = Vec::new();
        loop {
            let part = fill(&mut file, &mut buffer).map_err(|_| entry.damaged())?;
            if part.is_empty() {
                return Ok(content);
            }
            if (content.len() + part.len()) as u64 > self.limits.entry_bytes {
                return Err(entry.too_large(self.limits));
            }
            content.extend_from_slice(part);
            pause().await;
        }
    }

    /// Entpackt alles einmal, ohne es zu behalten, und findet so jede
    /// beschädigte oder zu große Datei darin.
    pub fn check(&self) -> Result<(), ArchiveError> {
        let mut reader = Cursor::new(&*self.content);
        let mut buffer = vec![0; 64 * 1024];
        let mut left = self.limits.total_bytes;
        for entry in &self.entries {
            let mut file = entry.unpack(&mut reader)?;
            let mut entry_left = self.limits.entry_bytes;
            loop {
                let part = fill(&mut file, &mut buffer).map_err(|_| entry.damaged())?;
                if part.is_empty() {
                    break;
                }
                let size = part.len() as u64;
                entry_left = entry_left
                    .checked_sub(size)
                    .ok_or_else(|| entry.too_large(self.limits))?;
                left = left.checked_sub(size).ok_or(ArchiveError::TooLarge {
                    limit: self.limits.total_bytes,
                })?;
            }
        }
        Ok(())
    }

    /// Öffnet ein Archiv, das in diesem Archiv liegt.
    pub fn open_inner(&self, entry: &ArchiveEntry) -> Result<Archive<'static>, ArchiveError> {
        self.check_depth()?;
        self.open_unpacked(self.read(entry)?)
    }

    /// Öffnet ein Archiv aus diesem Archiv, das schon entpackt ist.
    pub fn open_unpacked(&self, content: Vec<u8>) -> Result<Archive<'static>, ArchiveError> {
        self.check_depth()?;
        Archive::open_with(content.into(), self.limits, self.depth + 1)
    }

    fn check_depth(&self) -> Result<(), ArchiveError> {
        if self.depth >= self.limits.depth {
            return Err(ArchiveError::TooDeep);
        }
        Ok(())
    }

    /// Vergleicht zwei Archive, sortiert nach Pfad.
    ///
    /// Geänderte Zeitstempel, eine andere Reihenfolge oder stärkere
    /// Komprimierung zählen nicht als Änderung. Kommt ein Pfad mehrfach vor,
    /// gehört der erste zum ersten, der zweite zum zweiten und so weiter.
    pub fn compare<'e>(
        &'e self,
        new: &'e Archive<'_>,
    ) -> Result<Vec<EntryChange<'e>>, ArchiveError> {
        at_once(self.compare_in_steps(new, async || ()))
    }

    /// Wie [`Self::compare`], mit Pausen wie bei [`Self::read_in_steps`].
    pub async fn compare_in_steps<'e>(
        &'e self,
        new: &'e Archive<'_>,
        mut pause: impl AsyncFnMut(),
    ) -> Result<Vec<EntryChange<'e>>, ArchiveError> {
        let mut pairs: BTreeMap<_, Pair<'e>> = BTreeMap::new();
        for (key, entry) in numbered(&self.entries) {
            pairs.entry(key).or_default().0 = Some(entry);
        }
        for (key, entry) in numbered(&new.entries) {
            pairs.entry(key).or_default().1 = Some(entry);
        }
        let mut left = self.limits.total_bytes;
        let mut changes = Vec::with_capacity(pairs.len());
        for pair in pairs.into_values() {
            changes.push(match pair {
                (Some(old), Some(entry)) => {
                    pause().await;
                    let is_same = old.kind == entry.kind
                        && self
                            .same_content(old, new, entry, &mut left, &mut pause)
                            .await?;
                    if is_same {
                        EntryChange::Same { old, new: entry }
                    } else {
                        EntryChange::Changed { old, new: entry }
                    }
                }
                (Some(old), None) => EntryChange::Removed(old),
                (None, Some(entry)) => EntryChange::Added(entry),
                (None, None) => continue,
            });
        }
        Ok(changes)
    }

    /// `left` sind die Bytes, die der ganze Vergleich noch entpacken darf.
    async fn same_content(
        &self,
        old: &ArchiveEntry,
        new_archive: &Archive<'_>,
        new: &ArchiveEntry,
        left: &mut u64,
        pause: &mut impl AsyncFnMut(),
    ) -> Result<bool, ArchiveError> {
        let (mut old_source, mut new_source) = (
            Cursor::new(&*self.content),
            Cursor::new(&*new_archive.content),
        );
        let mut old_file = old.unpack(&mut old_source)?;
        let mut new_file = new.unpack(&mut new_source)?;
        // Meist ist fast alles unverändert. Gleiche gepackte Daten müssen
        // nicht entpackt werden.
        let old_packed = packed(&self.content, &old_file).ok_or_else(|| old.damaged())?;
        let new_packed = packed(&new_archive.content, &new_file).ok_or_else(|| new.damaged())?;
        if old_file.compression() == new_file.compression() && old_packed == new_packed {
            return Ok(true);
        }

        // Prüfsummen und Größen im Archiv können gelogen sein, deshalb zählt
        // nur der Inhalt. Verglichen wird stückweise, das spart Speicher.
        let mut buffers = [vec![0; STEP], vec![0; STEP]];
        let [old_buffer, new_buffer] = &mut buffers;
        let mut entry_left = self.limits.entry_bytes;
        loop {
            let old_part = fill(&mut old_file, old_buffer).map_err(|_| old.damaged())?;
            let new_part = fill(&mut new_file, new_buffer).map_err(|_| new.damaged())?;
            if old_part != new_part {
                return Ok(false);
            }
            if old_part.is_empty() {
                return Ok(true);
            }
            let size = old_part.len() as u64;
            entry_left = entry_left
                .checked_sub(size)
                .ok_or_else(|| old.too_large(self.limits))?;
            *left = left.checked_sub(2 * size).ok_or(ArchiveError::TooLarge {
                limit: self.limits.total_bytes,
            })?;
            pause().await;
        }
    }
}

/// Führt etwas ohne Pausen am Stück aus.
fn at_once<T>(work: impl Future<Output = T>) -> T {
    let mut work = pin!(work);
    let mut context = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(result) = work.as_mut().poll(&mut context) {
            return result;
        }
    }
}

impl ArchiveEntry {
    fn unpack<'r, 'c>(
        &'r self,
        source: &'r mut Cursor<&'c [u8]>,
    ) -> Result<ZipFile<'r, Cursor<&'c [u8]>>, ArchiveError> {
        let method = self.source.compression();
        if !matches!(
            method,
            CompressionMethod::Stored | CompressionMethod::Deflated
        ) {
            return Err(ArchiveError::EntryUnsupported {
                path: self.path.clone(),
            });
        }
        self.source
            .as_ref()
            .with_reader(source, ZipReadOptions::new())
            .map_err(|error: ZipError| match error {
                ZipError::UnsupportedArchive(_) => ArchiveError::EntryUnsupported {
                    path: self.path.clone(),
                },
                _ => self.damaged(),
            })
    }

    fn damaged(&self) -> ArchiveError {
        ArchiveError::EntryDamaged {
            path: self.path.clone(),
        }
    }

    fn too_large(&self, limits: Limits) -> ArchiveError {
        ArchiveError::EntryTooLarge {
            path: self.path.clone(),
            limit: limits.entry_bytes,
        }
    }
}

/// Ein Eintrag aus dem alten und einer aus dem neuen Archiv.
type Pair<'e> = (Option<&'e ArchiveEntry>, Option<&'e ArchiveEntry>);

/// Dazu kommt, der wievielte Eintrag mit diesem Pfad es ist.
fn numbered(entries: &[ArchiveEntry]) -> impl Iterator<Item = ((&str, usize), &ArchiveEntry)> {
    let mut seen: BTreeMap<&str, usize> = BTreeMap::new();
    entries.iter().map(move |entry| {
        let count = seen.entry(&entry.path).or_default();
        *count += 1;
        ((entry.path.as_str(), *count), entry)
    })
}

/// Die gepackten Daten eines Eintrags. `None`, wenn sie über das Ende
/// hinausgehen.
fn packed<'c, R: Read>(content: &'c [u8], file: &ZipFile<'_, R>) -> Option<&'c [u8]> {
    let start = usize::try_from(file.data_start()?).ok()?;
    let size = usize::try_from(file.compressed_size()).ok()?;
    content.get(start..start.checked_add(size)?)
}

/// Liest, bis der Puffer voll oder der Inhalt zu Ende ist.
fn fill<'b>(reader: &mut impl Read, buffer: &'b mut [u8]) -> io::Result<&'b [u8]> {
    let mut length = 0;
    while length < buffer.len() {
        match reader.read(&mut buffer[length..]) {
            Ok(0) => break,
            Ok(count) => length += count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(&buffer[..length])
}

/// Was mit einem Pfad zwischen zwei Archiven passiert ist.
#[derive(Clone, Copy, Debug)]
pub enum EntryChange<'e> {
    Same {
        old: &'e ArchiveEntry,
        new: &'e ArchiveEntry,
    },
    Changed {
        old: &'e ArchiveEntry,
        new: &'e ArchiveEntry,
    },
    Removed(&'e ArchiveEntry),
    Added(&'e ArchiveEntry),
}

/// Warum sich ein Archiv nicht öffnen oder vergleichen lässt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ArchiveError {
    /// Auch, wenn die Datei gar kein Archiv ist.
    Damaged,
    Encrypted,
    TooManyEntries,
    /// Zusammen wäre zu viel zu entpacken.
    TooLarge {
        /// in Bytes
        limit: u64,
    },
    TooDeep,
    EntryDamaged {
        path: String,
    },
    EntryTooLarge {
        path: String,
        /// in Bytes
        limit: u64,
    },
    /// Die Komprimierung ist unbekannt.
    EntryUnsupported {
        path: String,
    },
}

impl fmt::Display for ArchiveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Damaged => f.write_str("Das Archiv ist beschädigt oder kein ZIP-Archiv."),
            Self::Encrypted => f.write_str("Das Archiv ist mit einem Passwort geschützt."),
            Self::TooManyEntries => write!(
                f,
                "Das Archiv enthält zu viele Dateien. Möglich sind bis zu {}.",
                LIMITS.entries
            ),
            Self::TooLarge { limit } => write!(
                f,
                "Entpackt ist das zusammen zu groß. Möglich sind bis zu {} MB.",
                limit / MEGABYTE
            ),
            Self::TooDeep => {
                f.write_str("So tief verschachtelte Archive lassen sich nicht öffnen.")
            }
            Self::EntryDamaged { path } => write!(f, "„{path}“ im Archiv ist beschädigt."),
            Self::EntryTooLarge { path, limit } => write!(
                f,
                "„{path}“ im Archiv ist zu groß. Möglich sind bis zu {} MB.",
                limit / MEGABYTE
            ),
            Self::EntryUnsupported { path } => write!(
                f,
                "„{path}“ im Archiv ist auf eine Art gepackt, die Event Planner nicht lesen kann."
            ),
        }
    }
}

impl Error for ArchiveError {}

#[cfg(test)]
mod tests;
