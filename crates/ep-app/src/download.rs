//! Speichert Dateien vom Server im Ordner für Downloads.

use std::{io, path::Path};

use reqwest::Response;
use tokio::{
    fs::{self, File, OpenOptions},
    io::AsyncWriteExt,
};

use crate::{AppError, lan_files::Reading};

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
    async fn existing_files_stay() {
        let folder = tempfile::tempdir().unwrap();
        for name in ["Plan.pdf", "Plan (2).pdf", "Plan (3).pdf"] {
            let (_, created) = create(folder.path(), "Plan.pdf").await.unwrap();
            assert_eq!(created, name);
        }
    }
}
