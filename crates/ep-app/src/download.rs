//! Speichert Dateien vom Server im Ordner für Downloads.

use std::{
    io::{self, Write},
    path::{Path, PathBuf},
};

use reqwest::Response;
use tokio::{
    fs::{self, File, OpenOptions},
    io::{AsyncReadExt, AsyncWriteExt},
};
use zip::{CompressionMethod, ZipWriter, result::ZipError, write::SimpleFileOptions};

use crate::{
    AppError,
    lan_files::{LanFile, LanFiles, Reading},
};

const PIECE: usize = 64 * 1024;
/// So viele Dateien mit demselben Namen dürfen nebeneinander liegen.
const MOST_COPIES: usize = 1000;
/// Kaum ein Dateisystem erlaubt längere Namen. Platz für „ (999)“ bleibt.
const LONGEST_NAME: usize = 240;

/// Speichert den Inhalt unter `name` oder, wenn es ihn schon gibt, mit einer Nummer.
/// Bricht das Laden ab, bleibt nichts Halbes liegen.
pub async fn save(mut response: Response, folder: &Path, name: &str) -> Result<String, AppError> {
    let mut target = Target::create(folder, name).await?;
    let result = async {
        while let Some(part) = response.chunk().await.map_err(AppError::Http)? {
            target.write(&part).await?;
        }
        Ok(())
    }
    .await;
    target.finish(result).await
}

/// Wie [`save`], für eine Datei vom temporären Server.
pub async fn save_reading(
    mut reading: Reading<'_>,
    folder: &Path,
    name: &str,
) -> Result<String, AppError> {
    let mut target = Target::create(folder, name).await?;
    let result = async {
        while let Some(piece) = reading.next().await? {
            target.write(&piece).await?;
        }
        Ok(())
    }
    .await;
    target.finish(result).await
}

/// Wie [`save`], für eine Datei, die schon auf diesem Rechner liegt.
pub async fn save_copy(from: &Path, folder: &Path, name: &str) -> Result<String, AppError> {
    let mut source = File::open(from).await.map_err(AppError::Download)?;
    let mut target = Target::create(folder, name).await?;
    let copying = tokio::io::copy(&mut source, &mut target.file).await;
    target
        .finish(copying.map(drop).map_err(AppError::Download))
        .await
}

/// Wie [`save`], für einen Inhalt, der schon da ist.
pub async fn save_bytes(content: &[u8], folder: &Path, name: &str) -> Result<String, AppError> {
    let mut target = Target::create(folder, name).await?;
    let result = target.write(content).await;
    target.finish(result).await
}

/// Eine Datei für ein Archiv.
pub enum Packed<'a> {
    /// Sie liegt schon auf diesem Rechner.
    Here(PathBuf),
    /// Sie kommt vom temporären Server.
    Coming(&'a LanFiles, LanFile),
}

/// Wie [`save`], für mehrere Dateien in einem ZIP-Archiv, so wie es sonst der Hauptserver
/// packt.
pub async fn save_archive(
    files: Vec<(String, Packed<'_>)>,
    folder: &Path,
    name: &str,
) -> Result<String, AppError> {
    let Target { file, folder, name } = Target::create(folder, name).await?;
    let mut archive = ZipWriter::new(file.into_std().await);
    let result = pack(&mut archive, files).await;
    let closed = archive.finish().map_err(broken);
    let (file, result) = match closed {
        Ok(file) => (File::from_std(file), result),
        Err(error) => {
            let file = File::open(folder.join(&name)).await;
            (file.map_err(AppError::Download)?, result.and(Err(error)))
        }
    };
    Target { file, folder, name }.finish(result).await
}

async fn pack(
    archive: &mut ZipWriter<std::fs::File>,
    files: Vec<(String, Packed<'_>)>,
) -> Result<(), AppError> {
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    for (name, content) in files {
        archive.start_file(name, options).map_err(broken)?;
        match content {
            Packed::Here(path) => {
                let mut file = File::open(path).await.map_err(AppError::Download)?;
                let mut piece = vec![0; PIECE];
                loop {
                    let length = file.read(&mut piece).await.map_err(AppError::Download)?;
                    if length == 0 {
                        break;
                    }
                    let written = archive.write_all(&piece[..length]);
                    written.map_err(AppError::Download)?;
                }
            }
            Packed::Coming(files, file) => {
                let mut reading = files.open_whole(&file).await?;
                while let Some(piece) = reading.next().await? {
                    archive.write_all(&piece).map_err(AppError::Download)?;
                }
            }
        }
    }
    Ok(())
}

fn broken(error: ZipError) -> AppError {
    AppError::Download(error.into())
}

/// Eine neue Datei, die gerade geschrieben wird.
struct Target<'a> {
    file: File,
    folder: &'a Path,
    name: String,
}

impl<'a> Target<'a> {
    async fn create(folder: &'a Path, name: &str) -> Result<Self, AppError> {
        fs::create_dir_all(folder)
            .await
            .map_err(AppError::Download)?;
        let (file, name) = create(folder, &safe_name(name))
            .await
            .map_err(AppError::Download)?;
        Ok(Self { file, folder, name })
    }

    async fn write(&mut self, part: &[u8]) -> Result<(), AppError> {
        self.file.write_all(part).await.map_err(AppError::Download)
    }

    /// `result` sagt, ob alles geschrieben ist. Liefert den Namen der Datei.
    async fn finish(self, mut result: Result<(), AppError>) -> Result<String, AppError> {
        let Self { file, folder, name } = self;
        if result.is_ok() {
            result = file.sync_all().await.map_err(AppError::Download);
        }
        drop(file);
        if let Err(error) = result {
            let _ = fs::remove_file(folder.join(&name)).await;
            return Err(error);
        }
        mark_as_foreign(folder, &name).await;
        Ok(name)
    }
}

/// So wie ein Browser: Windows warnt dann, bevor es ein Programm startet. Auf einem
/// Laufwerk, das den Vermerk nicht kennt, fehlt er.
pub async fn mark_as_foreign(folder: &Path, name: &str) {
    if cfg!(windows) {
        let mark = folder.join(format!("{name}:Zone.Identifier"));
        let _ = fs::write(mark, "[ZoneTransfer]\r\nZoneId=3\r\n").await;
    }
}

/// `name` und danach dieselben mit Nummer, für den Fall, dass es sie schon gibt.
pub fn numbered(name: &str) -> impl Iterator<Item = String> {
    let (stem, extension) = split(name);
    (1..=MOST_COPIES).map(move |number| match number {
        1 => name.to_owned(),
        _ => format!("{stem} ({number}){extension}"),
    })
}

/// Legt die erste freie Datei an, ohne je eine vorhandene zu öffnen.
async fn create(folder: &Path, name: &str) -> io::Result<(File, String)> {
    for name in numbered(name) {
        let mut options = OpenOptions::new();
        match options
            .write(true)
            .create_new(true)
            .open(folder.join(&name))
            .await
        {
            Ok(file) => return Ok((file, name)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

/// Name und Endung mit Punkt.
fn split(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(dot) if dot > 0 => name.split_at(dot),
        _ => (name, ""),
    }
}

/// Ein Name, den jedes Betriebssystem speichern kann und der nie ein Pfad ist.
pub fn safe_name(name: &str) -> String {
    let name: String = name
        .chars()
        .map(|character| match character {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            character if character.is_control() || is_invisible(character) => '_',
            character => character,
        })
        .collect();
    // Windows verschluckt Punkte und Leerzeichen am Ende, und vorn versteckt ein
    // Punkt die Datei.
    let name = name
        .trim()
        .trim_end_matches(['.', ' '])
        .trim_start_matches('.');
    let (stem, extension) = split(name);
    let mut end = LONGEST_NAME.saturating_sub(extension.len()).min(stem.len());
    while !stem.is_char_boundary(end) {
        end -= 1;
    }
    let is_reserved = {
        let first = stem.split('.').next().unwrap_or_default().trim_end();
        let first = first.to_ascii_uppercase();
        let is_numbered = |word: &str| {
            let number = first.strip_prefix(word);
            number.is_some_and(|number| number.len() == 1 && number.as_bytes()[0].is_ascii_digit())
        };
        matches!(first.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || is_numbered("COM")
            || is_numbered("LPT")
    };
    match (&stem[..end], is_reserved) {
        ("", _) => "Datei".to_owned(),
        (stem, true) => format!("_{stem}{extension}"),
        (stem, false) => format!("{stem}{extension}"),
    }
}

/// Zeichen, die die Schreibrichtung umkehren. Damit sähe `exe.` wie `.exe` aus und
/// ein Programm wie ein Bild.
fn is_invisible(character: char) -> bool {
    matches!(character, '\u{200E}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_fit_every_system_and_are_never_paths() {
        for (name, safe) in [
            ("Plan.pdf", "Plan.pdf"),
            ("Licht: Bühne?.pdf", "Licht_ Bühne_.pdf"),
            ("../../.bashrc", "_.._.bashrc"),
            ("C:\\Windows\\x.dll", "C__Windows_x.dll"),
            (".profile", "profile"),
            ("Ende. . ", "Ende"),
            ("con.txt", "_con.txt"),
            ("COM1", "_COM1"),
            ("Companion.txt", "Companion.txt"),
            ("..", "Datei"),
            ("Foto\u{202E}gnp.exe", "Foto_gnp.exe"),
        ] {
            assert_eq!(safe_name(name), safe, "{name}");
        }
        let long = safe_name(&format!("{}.pdf", "ä".repeat(300)));
        assert!(long.len() <= LONGEST_NAME && long.ends_with("ä.pdf"));
        // Auch eine riesige Endung ergibt einen Namen.
        assert!(!safe_name(&format!("a.{}", "b".repeat(300))).is_empty());
    }

    #[tokio::test]
    async fn bytes_are_saved_and_nothing_is_left_after_a_failure() {
        let folder = tempfile::tempdir().unwrap();
        let name = save_bytes(b"abc", folder.path(), "a/b.txt").await.unwrap();
        assert_eq!(name, "a_b.txt");
        assert_eq!(std::fs::read(folder.path().join(name)).unwrap(), b"abc");

        let mut target = Target::create(folder.path(), "c.txt").await.unwrap();
        target.write(b"Anfang").await.unwrap();
        let failed = target.finish(Err(AppError::InvalidRequest)).await;
        failed.unwrap_err();
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 1);
    }

    #[tokio::test]
    async fn an_archive_holds_all_files_and_leaves_nothing_after_a_failure() {
        let folder = tempfile::tempdir().unwrap();
        let sources = tempfile::tempdir().unwrap();
        let large = [&b"Anfang"[..], &vec![7; 2 * PIECE]].concat();
        let mut files = Vec::new();
        for (name, bytes) in [("a.lua", &large[..]), ("b.xml", b"")] {
            let path = sources.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            files.push((name.to_owned(), Packed::Here(path)));
        }
        let name = save_archive(files, folder.path(), "Farben 1.0.zip").await;
        let archive = std::fs::File::open(folder.path().join(name.unwrap())).unwrap();
        let mut archive = zip::ZipArchive::new(archive).unwrap();
        assert_eq!(archive.len(), 2);
        let mut found = Vec::new();
        std::io::copy(&mut archive.by_name("a.lua").unwrap(), &mut found).unwrap();
        assert!(found == large);
        assert_eq!(archive.by_name("b.xml").unwrap().size(), 0);

        let there = sources.path().join("a.lua");
        let missing = sources.path().join("fehlt.lua");
        let files = [("a.lua", there), ("fehlt.lua", missing)];
        let files = files.map(|(name, path)| (name.to_owned(), Packed::Here(path)));
        let failed = save_archive(files.into(), folder.path(), "Kaputt.zip").await;
        failed.unwrap_err();
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 1);
    }

    #[tokio::test]
    async fn existing_files_stay() {
        let folder = tempfile::tempdir().unwrap();
        for name in ["Plan.pdf", "Plan (2).pdf", "Plan (3).pdf"] {
            let (_, created) = create(folder.path(), "Plan.pdf").await.unwrap();
            assert_eq!(created, name);
        }
    }
}
