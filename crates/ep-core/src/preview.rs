//! Welche Dateien der Event Planner selbst zeigt, ohne dass man sie herunterlädt.

use crate::FileName;

/// Wofür eine Person den Inhalt einer Datei haben will.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContentPurpose {
    /// In der App ansehen oder anhören.
    Show,
    /// Als Datei speichern.
    Save,
}

/// Wie die App eine Datei zeigt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preview {
    /// Mit der Art des Bildes, zum Beispiel `image/png`.
    Image(&'static str),
    Pdf,
    Text,
}

impl Preview {
    /// So viel vom Anfang einer Datei braucht [`Self::fits`].
    pub const START: usize = 1024;

    /// Größere Dateien zeigt die App nicht. Sie stehen dabei ganz im Speicher.
    pub const fn largest(self) -> u64 {
        match self {
            Self::Image(_) | Self::Pdf => 50_000_000,
            Self::Text => 2_000_000,
        }
    }

    /// `None`, wenn die App Dateien mit dieser Endung nicht zeigt.
    pub fn of(name: &FileName) -> Option<Self> {
        if let Some(media_type) = name.image_type() {
            return Some(Self::Image(media_type));
        }
        Some(match name.extension().as_str() {
            "pdf" => Self::Pdf,
            "txt" | "md" | "csv" | "tsv" | "log" | "json" | "xml" | "yaml" | "yml" | "toml"
            | "ini" | "cfg" | "lua" => Self::Text,
            _ => return None,
        })
    }

    /// Passt der Anfang des Inhalts zur Endung?
    ///
    /// Sonst genügte es, ein Archiv in „Plan.txt“ umzubenennen, um es ohne das
    /// Recht zum Herunterladen zu bekommen.
    pub fn fits(self, start: &[u8]) -> bool {
        match self {
            Self::Image("image/png") => start.starts_with(b"\x89PNG\r\n\x1a\n"),
            Self::Image("image/jpeg") => start.starts_with(b"\xff\xd8\xff"),
            Self::Image("image/gif") => start.starts_with(b"GIF8"),
            Self::Image("image/webp") => {
                start.starts_with(b"RIFF") && start.get(8..12) == Some(b"WEBP")
            }
            Self::Image("image/avif") => start.get(4..8) == Some(b"ftyp"),
            Self::Image("image/bmp") => start.starts_with(b"BM"),
            Self::Image(_) => false,
            // Vor der Kennung darf laut Norm noch etwas anderes stehen.
            Self::Pdf => start.windows(5).any(|part| part == b"%PDF-"),
            // Auch Text in alten Zeichensätzen, zum Beispiel aus Excel. Archive und
            // Programme enthalten gleich am Anfang Steuerzeichen.
            Self::Text => !start.iter().any(|byte| match byte {
                b'\t' | b'\n' | b'\r' | 0x0c => false,
                byte => byte.is_ascii_control(),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn preview(name: &str) -> Option<Preview> {
        Preview::of(&FileName::new(name).unwrap())
    }

    #[test]
    fn only_files_that_run_nothing_are_shown() {
        assert_eq!(preview("Foto.JPG"), Some(Preview::Image("image/jpeg")));
        assert_eq!(preview("Plan.PDF"), Some(Preview::Pdf));
        for name in ["Patch.csv", "Notiz.txt", "Makro.lua", "lies.mich.md"] {
            assert_eq!(preview(name), Some(Preview::Text), "{name}");
        }
        for name in [
            "Logo.svg",
            "Seite.html",
            "Alles.zip",
            "Haus.mvr",
            "txt",
            "Plan.pdf.exe",
        ] {
            assert_eq!(preview(name), None, "{name}");
        }
    }

    #[test]
    fn content_must_fit_the_extension() {
        let zip = b"PK\x03\x04\x14\0\0\0";
        let good: [(&str, &[u8]); 9] = [
            ("a.png", b"\x89PNG\r\n\x1a\n\0\0"),
            ("a.jpg", b"\xff\xd8\xff\xe0\0"),
            ("a.gif", b"GIF89a"),
            ("a.webp", b"RIFF\x01\0\0\0WEBPVP8 "),
            ("a.avif", b"\0\0\0\x20ftypavif"),
            ("a.bmp", b"BM\0\0"),
            ("a.pdf", b"%PDF-1.7\n"),
            ("a.txt", "Bühne\tlinks\r\n".as_bytes()),
            // Windows-1252, wie Excel es schreibt.
            ("a.csv", b"B\xfchne;1\r\n"),
        ];
        for (name, start) in good {
            let preview = preview(name).unwrap();
            assert!(preview.fits(start), "{name}");
            assert!(!preview.fits(zip), "{name}");
        }
        // Eine leere Textdatei gibt es, ein leeres Bild nicht.
        assert!(Preview::Text.fits(b""));
        for name in ["a.png", "a.webp", "a.avif", "a.pdf"] {
            assert!(!preview(name).unwrap().fits(b""), "{name}");
        }
        assert!(Preview::Pdf.fits(b"\n\n%PDF-1.4"));
        assert!(!Preview::Text.fits(b"MZ\x90\0"));
    }
}
