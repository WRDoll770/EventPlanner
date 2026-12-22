//! Format eines Backups: ein `tar`-Archiv, verschlüsselt mit `age`.
//!
//! Der letzte Eintrag nennt die Prüfsummen aller anderen. Beide Formate sind
//! verbreitet, deshalb lässt sich ein Backup auch ohne dieses Programm öffnen.

use std::{
    collections::BTreeMap,
    io::{self, Read, Write},
    iter,
    path::Path,
};

use age::{DecryptError, Decryptor, Encryptor, stream::StreamWriter};
use ep_store::{ContentHash, HashingReader};
use tokio_util::sync::CancellationToken;

use super::{BackupError, BackupKey, error::Cancelled};

/// Im Format von `b3sum`.
pub const CHECKSUMS: &str = "event-planner-checksums.b3";

/// Schreibt ein Backup. Ohne [`Self::finish`] ist es unvollständig, und
/// [`read`] lehnt es ab.
pub struct ArchiveWriter<W: Write> {
    tar: tar::Builder<StreamWriter<io::BufWriter<W>>>,
    checksums: String,
    cancel: CancellationToken,
}

impl<W: Write> ArchiveWriter<W> {
    pub fn new(output: W, key: &BackupKey, cancel: CancellationToken) -> io::Result<Self> {
        let recipient = key.0.to_public();
        let output = Encryptor::with_recipients(iter::once(&recipient as &dyn age::Recipient))
            .map_err(io::Error::other)?
            // Ohne Puffer verschwiege `age` bei den ersten Bytes, dass das
            // Laufwerk voll ist.
            .wrap_output(io::BufWriter::new(output))?;
        Ok(Self {
            tar: tar::Builder::new(output),
            checksums: String::new(),
            cancel,
        })
    }

    /// Fügt eine Datei hinzu und liefert die Prüfsumme der gelesenen Bytes.
    ///
    /// `name` muss [`is_portable`] erfüllen und darf nur einmal vorkommen.
    pub fn add(
        &mut self,
        name: &str,
        mode: u32,
        size: u64,
        content: impl Read,
    ) -> io::Result<ContentHash> {
        let hash = self.append(name, mode, size, content)?;
        self.checksums.push_str(&format!("{hash}  {name}\n"));
        Ok(hash)
    }

    fn append(
        &mut self,
        name: &str,
        mode: u32,
        size: u64,
        content: impl Read,
    ) -> io::Result<ContentHash> {
        let mut header = tar::Header::new_gnu();
        header.set_size(size);
        header.set_mode(mode);
        let mut content = HashingReader::new(Cancellable {
            inner: content.take(size),
            cancel: &self.cancel,
        });
        self.tar.append_data(&mut header, name, &mut content)?;
        if content.len() != size {
            // Das Archiv nennt jetzt die falsche Größe und ist unbrauchbar.
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                format!("{name} wurde während des Backups kürzer"),
            ));
        }
        Ok(content.hash())
    }

    pub fn finish(mut self) -> io::Result<W> {
        let checksums = std::mem::take(&mut self.checksums);
        self.append(
            CHECKSUMS,
            0o600,
            checksums.len() as u64,
            checksums.as_bytes(),
        )?;
        into_output(self.tar)
    }
}

fn into_output<W: Write>(tar: tar::Builder<StreamWriter<io::BufWriter<W>>>) -> io::Result<W> {
    let output = tar.into_inner()?.finish()?;
    output.into_inner().map_err(|error| error.into_error())
}

/// Eine Datei aus einem Backup.
#[derive(Debug)]
pub struct Entry {
    /// Erfüllt [`is_portable`].
    pub name: String,
    pub mode: u32,
}

/// Liest ein Backup bis zum Ende und prüft dabei alles.
///
/// `receive` bekommt jede Datei mit ihrem Inhalt und darf ihn ungelesen lassen.
/// Erst nach `Ok` steht fest, dass alles Empfangene stimmt und vollständig ist.
/// `path` steht nur in Fehlermeldungen.
pub fn read(
    input: impl Read,
    path: &Path,
    key: &BackupKey,
    cancel: &CancellationToken,
    mut receive: impl FnMut(&Entry, &mut dyn Read) -> Result<(), BackupError>,
) -> Result<(), BackupError> {
    let failed = |error| read_error(path, error);
    let input = Cancellable {
        inner: input,
        cancel,
    };
    let mut content = Decryptor::new_buffered(io::BufReader::new(input))
        .and_then(|decryptor| decryptor.decrypt(iter::once(&key.0 as &dyn age::Identity)))
        .map_err(|error| match error {
            DecryptError::NoMatchingKeys => BackupError::WrongKey,
            DecryptError::Io(error) => failed(error),
            error => BackupError::Damaged(error.to_string()),
        })?;

    let mut found = BTreeMap::new();
    let mut expected = None;
    let mut archive = tar::Archive::new(&mut content);
    for entry in archive.entries().map_err(failed)? {
        let mut entry = entry.map_err(failed)?;
        let name = String::from_utf8_lossy(&entry.path_bytes()).into_owned();
        if !entry.header().entry_type().is_file() || !is_portable(&name) || expected.is_some() {
            return Err(BackupError::Damaged(format!("unerwarteter Eintrag {name}")));
        }
        if name == CHECKSUMS {
            let mut text = String::new();
            entry.read_to_string(&mut text).map_err(failed)?;
            expected = Some(text);
            continue;
        }
        let mode = entry.header().mode().map_err(failed)?;
        let mut reader = HashingReader::new(entry);
        let entry = Entry { name, mode };
        receive(&entry, &mut reader)?;
        io::copy(&mut reader, &mut io::sink()).map_err(failed)?;
        if found.insert(entry.name.clone(), reader.hash()).is_some() {
            return Err(BackupError::Damaged(format!("{} ist doppelt", entry.name)));
        }
    }
    // Erst am Ende zeigt die Verschlüsselung, ob etwas abgeschnitten ist.
    io::copy(&mut content, &mut io::sink()).map_err(failed)?;

    let Some(expected) = expected else {
        return Err(BackupError::Damaged("Die Prüfsummen fehlen".into()));
    };
    let mut lines = expected.lines();
    for line in &mut lines {
        let (hash, name) = line.split_once("  ").unwrap_or_default();
        let matches = found
            .remove(name)
            .is_some_and(|found| hash.parse() == Ok(found));
        if !matches {
            return Err(BackupError::Damaged(format!("{name} stimmt nicht")));
        }
    }
    match found.keys().next() {
        Some(name) => Err(BackupError::Damaged(format!("{name} hat keine Prüfsumme"))),
        None => Ok(()),
    }
}

/// Fehler des Laufwerks haben eine Nummer des Betriebssystems. Alles andere
/// melden Entschlüsselung und `tar`, wenn der Inhalt nicht stimmt.
pub(super) fn read_error(path: &Path, error: io::Error) -> BackupError {
    match BackupError::io(path, error) {
        BackupError::Io { error, .. } if error.raw_os_error().is_none() => {
            BackupError::Damaged(error.to_string())
        }
        error => error,
    }
}

/// Ob `name` ein relativer Pfad ist, der auf jedem System gleich gilt und nicht
/// aus seinem Ordner herausführt.
pub fn is_portable(name: &str) -> bool {
    !name.contains(['\\', ':'])
        && !name.contains(char::is_control)
        && name
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

struct Cancellable<'a, R> {
    inner: R,
    cancel: &'a CancellationToken,
}

impl<R: Read> Read for Cancellable<'_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.cancel.is_cancelled() {
            // Nicht `Interrupted`, das würde als „noch einmal versuchen“ gelten.
            return Err(io::Error::other(Cancelled));
        }
        self.inner.read(buffer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Files = Vec<(String, u32, Vec<u8>)>;

    fn key() -> BackupKey {
        BackupKey::generate()
    }

    fn write(key: &BackupKey, files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut writer = ArchiveWriter::new(Vec::new(), key, CancellationToken::new()).unwrap();
        for (name, content) in files {
            let size = content.len() as u64;
            let hash = writer.add(name, 0o600, size, *content).unwrap();
            assert_eq!(hash, ContentHash::of(content));
        }
        writer.finish().unwrap()
    }

    fn read_all(bytes: &[u8], key: &BackupKey) -> Result<Files, BackupError> {
        let mut files = Vec::new();
        let cancel = CancellationToken::new();
        read(bytes, Path::new("test"), key, &cancel, |entry, content| {
            let mut bytes = Vec::new();
            content
                .read_to_end(&mut bytes)
                .map_err(|error| read_error(Path::new("test"), error))?;
            files.push((entry.name.clone(), entry.mode, bytes));
            Ok(())
        })?;
        Ok(files)
    }

    /// Ein echtes `tar`-Archiv, aber mit beliebigen Einträgen.
    fn craft(key: &BackupKey, build: impl FnOnce(&mut ArchiveWriter<Vec<u8>>)) -> Vec<u8> {
        let mut writer = ArchiveWriter::new(Vec::new(), key, CancellationToken::new()).unwrap();
        build(&mut writer);
        into_output(writer.tar).unwrap()
    }

    #[test]
    fn round_trip_keeps_names_contents_and_modes() {
        let key = key();
        let long_name = format!("ordner/{}", "ä".repeat(120));
        let large = vec![7; 200_000];
        let files: &[(&str, &[u8])] = &[("leer", b""), (&long_name, &large), ("a/b/c", b"x")];
        let bytes = write(&key, files);

        let expected: Files = files
            .iter()
            .map(|(name, content)| ((*name).to_owned(), 0o600, content.to_vec()))
            .collect();
        assert_eq!(read_all(&bytes, &key).unwrap(), expected);
        assert!(!bytes.windows(5).any(|part| part == b"a/b/c"));
    }

    #[test]
    fn another_key_is_reported_as_such() {
        let bytes = write(&key(), &[("a", b"x")]);
        assert!(matches!(
            read_all(&bytes, &key()),
            Err(BackupError::WrongKey)
        ));
    }

    #[test]
    fn every_cut_and_every_changed_byte_is_noticed() {
        let key = key();
        // Mehrere Blöcke der Verschlüsselung zu je 64 KiB.
        let bytes = write(&key, &[("a", &[1; 150_000]), ("b", b"x")]);
        let step = 997;
        // Auch genau an den Grenzen der Blöcke.
        let block = 64 * 1024 + 16;
        let cuts = (0..bytes.len()).step_by(step).chain([
            bytes.len() - 1,
            bytes.len() - bytes.len() % block,
            bytes.len() - 16,
        ]);
        for cut in cuts {
            let result = read_all(&bytes[..cut], &key);
            assert!(
                matches!(result, Err(BackupError::Damaged(_))),
                "{cut}: {result:?}"
            );
        }
        for position in (0..bytes.len()).step_by(step).chain([bytes.len() - 1]) {
            let mut changed = bytes.clone();
            changed[position] ^= 1;
            let result = read_all(&changed, &key);
            assert!(
                matches!(result, Err(BackupError::Damaged(_) | BackupError::WrongKey)),
                "{position}: {result:?}"
            );
        }
        let mut longer = bytes.clone();
        longer.push(0);
        assert!(read_all(&longer, &key).is_err());
        assert!(matches!(
            read_all(b"kein Backup", &key),
            Err(BackupError::Damaged(_))
        ));
    }

    #[test]
    fn missing_or_wrong_checksums_are_noticed() {
        let key = key();
        let without = craft(&key, |writer| {
            writer.add("a", 0o600, 1, &b"x"[..]).unwrap();
        });
        let with = |checksums: String| {
            craft(&key, |writer| {
                writer.add("a", 0o600, 1, &b"x"[..]).unwrap();
                let size = checksums.len() as u64;
                let content = checksums.as_bytes();
                writer.append(CHECKSUMS, 0o600, size, content).unwrap();
            })
        };
        let right = format!("{}  a\n", ContentHash::of(b"x"));
        assert!(read_all(&with(right.clone()), &key).is_ok());
        for bytes in [
            without,
            with(String::new()),
            with("a\n".into()),
            with(format!("{}  a\n", ContentHash::of(b"y"))),
            with(format!("{right}{}  b\n", ContentHash::of(b"x"))),
            with(format!("{right}{right}")),
        ] {
            assert!(matches!(
                read_all(&bytes, &key),
                Err(BackupError::Damaged(_))
            ));
        }
    }

    #[test]
    fn dangerous_entries_are_refused() {
        let key = key();
        let duplicate = craft(&key, |writer| {
            for _ in 0..2 {
                writer.add("a", 0o600, 1, &b"x"[..]).unwrap();
            }
        });
        let link = craft(&key, |writer| {
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Symlink);
            header.set_size(0);
            writer
                .tar
                .append_link(&mut header, "a", "/etc/passwd")
                .unwrap();
        });
        let outside = craft(&key, |writer| {
            let mut header = tar::Header::new_gnu();
            // `tar` selbst schreibt solche Namen nicht.
            header.as_old_mut().name[..4].copy_from_slice(b"../a");
            header.set_size(0);
            header.set_cksum();
            writer.tar.append(&header, io::empty()).unwrap();
        });
        for bytes in [duplicate, link, outside] {
            assert!(matches!(
                read_all(&bytes, &key),
                Err(BackupError::Damaged(_))
            ));
        }
    }

    #[test]
    fn only_portable_names_are_allowed() {
        for name in ["a", "a/b.c", "schlüssel/server key"] {
            assert!(is_portable(name), "{name}");
        }
        for name in [
            "", "/a", "a/", "a//b", ".", "../a", "a/../b", "C:/a", "a\\b", "a\nb",
        ] {
            assert!(!is_portable(name), "{name}");
        }
    }

    #[test]
    fn a_file_that_shrinks_is_an_error() {
        let mut writer = ArchiveWriter::new(Vec::new(), &key(), CancellationToken::new()).unwrap();
        let error = writer.add("a", 0o600, 2, &b"x"[..]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
        // Wächst sie, zählt die Größe vom Anfang.
        let mut writer = ArchiveWriter::new(Vec::new(), &key(), CancellationToken::new()).unwrap();
        let hash = writer.add("a", 0o600, 1, &b"xy"[..]).unwrap();
        assert_eq!(hash, ContentHash::of(b"x"));
    }

    #[test]
    fn cancelling_stops_reading_and_writing() {
        let key = key();
        let bytes = write(&key, &[("a", b"x")]);
        let cancel = CancellationToken::new();
        cancel.cancel();
        let result = read(
            bytes.as_slice(),
            Path::new("test"),
            &key,
            &cancel,
            |_, _| Ok(()),
        );
        assert!(matches!(result, Err(BackupError::Cancelled)), "{result:?}");

        let mut writer = ArchiveWriter::new(Vec::new(), &key, cancel).unwrap();
        let error = writer.add("a", 0o600, 1, &b"x"[..]).unwrap_err();
        let error = BackupError::io(Path::new("test"), error);
        assert!(matches!(error, BackupError::Cancelled));
    }
}
