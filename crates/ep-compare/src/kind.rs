//! Die Art einer Datei, erkannt am Inhalt.

use crate::Encoding;

/// Was man mit dem Inhalt einer Datei zeigen kann. Der Dateiname spielt keine
/// Rolle, denn er kann falsch sein.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileKind {
    /// Auch XML, JSON, HTML und SVG.
    Text(Encoding),
    /// Ob der Browser das Format kennt, zeigt sich erst beim Laden.
    Image,
    Pdf,
    /// Auch MVR, GDTF und Office-Dateien.
    Zip,
    Other,
}

impl FileKind {
    /// `content` ist der ganze Inhalt. Bei einem abgeschnittenen Anfang
    /// könnte eine Binärdatei wie Text aussehen.
    pub fn of(content: &[u8]) -> Self {
        if is_image(content) {
            Self::Image
        } else if content.starts_with(b"%PDF-") {
            Self::Pdf
        } else if is_zip(content) {
            Self::Zip
        } else if let Some(encoding) = Encoding::of(content) {
            Self::Text(encoding)
        } else {
            Self::Other
        }
    }
}

fn is_image(content: &[u8]) -> bool {
    const STARTS: [&[u8]; 6] = [
        b"\x89PNG\r\n\x1a\n",
        b"\xff\xd8\xff",
        b"GIF87a",
        b"GIF89a",
        b"II*\0",
        b"MM\0*",
    ];
    let has = |start: usize, bytes: &[u8]| {
        content
            .get(start..)
            .is_some_and(|rest| rest.starts_with(bytes))
    };
    STARTS.iter().any(|start| has(0, start))
        || (has(0, b"RIFF") && has(8, b"WEBP"))
        // „BM“ allein ist auch ein Textanfang. Die vier Nullen sind im Format
        // vorgeschrieben.
        || (has(0, b"BM") && has(6, &[0; 4]))
        // Dieselbe Hülle wie bei MP4, erst die Marke danach macht es zum Bild.
        || (has(4, b"ftyp")
            && [b"avif", b"avis", b"heic", b"heix", b"mif1"]
                .iter()
                .any(|brand| has(8, *brand)))
}

/// Der erste Eintrag, das Ende eines leeren Archivs oder der Anfang eines
/// geteilten.
fn is_zip(content: &[u8]) -> bool {
    [b"PK\x03\x04", b"PK\x05\x06", b"PK\x07\x08"]
        .iter()
        .any(|start| content.starts_with(*start))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_formats_are_found_by_content() {
        for (content, kind) in [
            (b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".as_slice(), FileKind::Image),
            (b"\xff\xd8\xff\xe0\0\x10JFIF\0", FileKind::Image),
            (b"GIF89a\x01\0\x01\0", FileKind::Image),
            (b"GIF87a\x01\0\x01\0", FileKind::Image),
            (b"II*\0\x08\0\0\0", FileKind::Image),
            (b"MM\0*\0\0\0\x08", FileKind::Image),
            (b"RIFF\x24\0\0\0WEBPVP8 ", FileKind::Image),
            (b"BM\x46\0\0\0\0\0\0\0\x36\0\0\0", FileKind::Image),
            (b"\0\0\0\x20ftypavif\0\0\0\0", FileKind::Image),
            (b"\0\0\0\x18ftypheic\0\0\0\0", FileKind::Image),
            (b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n", FileKind::Pdf),
            (b"PK\x03\x04\x14\0", FileKind::Zip),
            (b"PK\x05\x06\0\0\0\0", FileKind::Zip),
            // Ton und Film haben keine eigene Art.
            (b"RIFF\x24\0\0\0WAVEfmt ", FileKind::Other),
            (b"\0\0\0\x20ftypisom\0\0\x02\0", FileKind::Other),
            (b"\x7fELF\x02\x01\x01\0", FileKind::Other),
            (b"\0", FileKind::Other),
        ] {
            assert_eq!(FileKind::of(content), kind, "{content:?}");
        }
    }

    #[test]
    fn text_is_text_even_if_it_starts_like_something_else() {
        for text in [
            "",
            "BMW\n",
            "BM",
            "PK Nummer 7",
            "RIFF und WEBP",
            "<svg xmlns=\"http://www.w3.org/2000/svg\"><script>alert(1)</script></svg>",
            "<!DOCTYPE html><title>x</title>",
        ] {
            let kind = FileKind::Text(Encoding::Utf8);
            assert_eq!(FileKind::of(text.as_bytes()), kind, "{text}");
        }
    }
}
