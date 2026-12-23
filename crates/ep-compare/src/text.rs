//! Liest den Inhalt einer Datei als Text.

use std::{error::Error, fmt};

use crate::FileKind;

/// Wie der Text in der Datei gespeichert ist.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Encoding {
    Utf8,
    /// UTF-8 mit Kennzeichen am Anfang, wie es manche Windows-Programme
    /// schreiben.
    Utf8Bom,
    Utf16Le,
    Utf16Be,
    Windows1252,
}

impl Encoding {
    /// `None`, wenn der Inhalt kein Text ist.
    ///
    /// Im Zweifel ist es kein Text: Eine Binärdatei als Zeichensalat zu zeigen
    /// hilft niemandem.
    pub(crate) fn of(content: &[u8]) -> Option<Self> {
        if let Some(rest) = content.strip_prefix(UTF8_BOM) {
            return is_utf8_text(rest).then_some(Self::Utf8Bom);
        }
        for (bom, encoding) in [(UTF16_LE_BOM, Self::Utf16Le), (UTF16_BE_BOM, Self::Utf16Be)] {
            if let Some(rest) = content.strip_prefix(bom) {
                return is_utf16_text(rest, encoding).then_some(encoding);
            }
        }
        if content.contains(&0) {
            // Ohne Kennzeichen verrät sich UTF-16 dadurch, dass bei
            // lateinischer Schrift fast jedes zweite Byte null ist.
            return [Self::Utf16Le, Self::Utf16Be].into_iter().find(|encoding| {
                let latin = utf16_units(content, *encoding)
                    .filter(|unit| *unit < 0x100)
                    .count();
                latin * 4 >= content.len() && is_utf16_text(content, *encoding)
            });
        }
        if std::str::from_utf8(content).is_ok() {
            return is_utf8_text(content).then_some(Self::Utf8);
        }
        is_windows_1252_text(content).then_some(Self::Windows1252)
    }

    /// Nur für Inhalte, bei denen [`Encoding::of`] diese Kodierung ergab.
    fn decode(self, content: &[u8]) -> String {
        match self {
            Self::Utf8 => String::from_utf8_lossy(content).into_owned(),
            Self::Utf8Bom => {
                let rest = content.strip_prefix(UTF8_BOM).unwrap_or(content);
                String::from_utf8_lossy(rest).into_owned()
            }
            Self::Utf16Le | Self::Utf16Be => {
                let bom = if self == Self::Utf16Le {
                    UTF16_LE_BOM
                } else {
                    UTF16_BE_BOM
                };
                let rest = content.strip_prefix(bom).unwrap_or(content);
                char::decode_utf16(utf16_units(rest, self))
                    .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
                    .collect()
            }
            Self::Windows1252 => content.iter().map(|byte| windows_1252(*byte)).collect(),
        }
    }
}

const UTF8_BOM: &[u8] = b"\xef\xbb\xbf";
const UTF16_LE_BOM: &[u8] = b"\xff\xfe";
const UTF16_BE_BOM: &[u8] = b"\xfe\xff";

/// Steuerzeichen, die in Texten nicht vorkommen, in Binärdateien fast immer.
fn is_binary(c: char) -> bool {
    (c < ' ' && !matches!(c, '\t' | '\n' | '\r' | '\x0c')) || c == '\x7f'
}

fn is_utf8_text(content: &[u8]) -> bool {
    std::str::from_utf8(content).is_ok_and(|text| !text.contains(is_binary))
}

fn is_utf16_text(content: &[u8], encoding: Encoding) -> bool {
    content.len().is_multiple_of(2)
        && char::decode_utf16(utf16_units(content, encoding))
            .all(|c| c.is_ok_and(|c| !is_binary(c)))
}

fn utf16_units(content: &[u8], encoding: Encoding) -> impl Iterator<Item = u16> {
    content.as_chunks().0.iter().map(move |pair| {
        if encoding == Encoding::Utf16Be {
            u16::from_be_bytes(*pair)
        } else {
            u16::from_le_bytes(*pair)
        }
    })
}

/// Fast jede Bytefolge wäre gültig. Deshalb darf höchstens die Hälfte aus
/// Sonderzeichen bestehen.
fn is_windows_1252_text(content: &[u8]) -> bool {
    let special = content.iter().filter(|byte| !byte.is_ascii()).count();
    special * 2 <= content.len()
        && content.iter().all(|byte| {
            let c = windows_1252(*byte);
            c != char::REPLACEMENT_CHARACTER && !is_binary(c)
        })
}

/// Nicht belegte Werte ergeben das Ersatzzeichen.
fn windows_1252(byte: u8) -> char {
    /// Nur dieser Bereich weicht von Unicode ab.
    const FROM_0X80: [char; 32] = [
        '€', '\u{fffd}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{fffd}', 'Ž',
        '\u{fffd}', '\u{fffd}', '‘', '’', '“', '”', '•', '–', '—', '\u{2dc}', '™', 'š', '›', 'œ',
        '\u{fffd}', 'ž', 'Ÿ',
    ];
    match byte {
        0x80..=0x9f => FROM_0X80[usize::from(byte - 0x80)],
        _ => char::from(byte),
    }
}

/// Ein gelesener Text, klein genug zum Vergleichen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Text {
    content: String,
    encoding: Encoding,
}

impl Text {
    /// Größe der Datei in Bytes.
    pub const MAX_BYTES: usize = 10 * 1024 * 1024;
    pub const MAX_LINES: usize = 200_000;
    /// Länge einer Zeile in Bytes, gerechnet in UTF-8.
    pub const MAX_LINE_BYTES: usize = 100_000;

    /// Liest den ganzen Inhalt einer Datei.
    pub fn read(content: &[u8]) -> Result<Self, TextError> {
        let FileKind::Text(encoding) = FileKind::of(content) else {
            return Err(TextError::NotText);
        };
        if content.len() > Self::MAX_BYTES {
            return Err(TextError::TooLarge);
        }
        let text = Self {
            content: encoding.decode(content),
            encoding,
        };
        for line in text.lines() {
            if line.number > Self::MAX_LINES {
                return Err(TextError::TooManyLines);
            }
            if line.text.len() > Self::MAX_LINE_BYTES {
                return Err(TextError::LineTooLong { line: line.number });
            }
        }
        Ok(text)
    }

    /// Steht für eine Datei, die es auf einer Seite nicht gibt.
    pub const fn empty(encoding: Encoding) -> Self {
        Self {
            content: String::new(),
            encoding,
        }
    }

    /// Der Text ohne Kennzeichen der Kodierung, mit den Zeilenenden der Datei.
    pub fn as_str(&self) -> &str {
        &self.content
    }

    pub const fn encoding(&self) -> Encoding {
        self.encoding
    }

    /// Alle Zeilen. Nach dem letzten Zeilenende folgt keine leere Zeile mehr.
    pub fn lines(&self) -> impl Iterator<Item = Line<'_>> {
        let mut rest = self.content.as_str();
        (1..).map_while(move |number| {
            if rest.is_empty() {
                return None;
            }
            let end = rest.find(['\n', '\r']).unwrap_or(rest.len());
            let (text, tail) = rest.split_at(end);
            let ending = [LineEnding::CrLf, LineEnding::Lf, LineEnding::Cr]
                .into_iter()
                .find(|ending| tail.starts_with(ending.as_str()))
                .unwrap_or(LineEnding::None);
            rest = &tail[ending.as_str().len()..];
            Some(Line {
                number,
                text,
                ending,
            })
        })
    }
}

/// Eine Zeile einer Datei.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Line<'a> {
    /// Gezählt ab 1.
    pub number: usize,
    /// Ohne Zeilenende.
    pub text: &'a str,
    pub ending: LineEnding,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineEnding {
    /// Linux und macOS
    Lf,
    /// Windows
    CrLf,
    /// Sehr alte Mac-Programme
    Cr,
    /// Nur bei der letzten Zeile möglich.
    None,
}

impl LineEnding {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Lf => "\n",
            Self::CrLf => "\r\n",
            Self::Cr => "\r",
            Self::None => "",
        }
    }
}

/// Warum sich eine Datei nicht als Text vergleichen lässt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextError {
    NotText,
    TooLarge,
    TooManyLines,
    LineTooLong { line: usize },
}

impl fmt::Display for TextError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotText => f.write_str("Diese Datei ist kein Text."),
            Self::TooLarge => write!(
                f,
                "Die Datei ist zu groß für den Vergleich. Möglich sind bis zu {} MB.",
                Text::MAX_BYTES / (1024 * 1024)
            ),
            Self::TooManyLines => write!(
                f,
                "Die Datei hat zu viele Zeilen für den Vergleich. Möglich sind bis zu {}.",
                Text::MAX_LINES
            ),
            Self::LineTooLong { line } => {
                write!(f, "Zeile {line} ist zu lang für den Vergleich.")
            }
        }
    }
}

impl Error for TextError {}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn utf16(text: &str, to_bytes: fn(u16) -> [u8; 2]) -> Vec<u8> {
        text.encode_utf16().flat_map(to_bytes).collect()
    }

    fn read(content: &[u8]) -> (String, Encoding) {
        let text = Text::read(content).unwrap();
        (text.as_str().to_owned(), text.encoding())
    }

    #[test]
    fn every_encoding_gives_the_same_text() {
        let text = "Größe: 5 €\r\nBühne\n";
        let owned = |encoding| (text.to_owned(), encoding);
        assert_eq!(read(text.as_bytes()), owned(Encoding::Utf8));
        let with_bom = [UTF8_BOM, text.as_bytes()].concat();
        assert_eq!(read(&with_bom), owned(Encoding::Utf8Bom));
        let windows = b"Gr\xf6\xdfe: 5 \x80\r\nB\xfchne\n";
        assert_eq!(read(windows), owned(Encoding::Windows1252));

        let little = utf16(text, u16::to_le_bytes);
        let big = utf16(text, u16::to_be_bytes);
        assert_eq!(read(&little), owned(Encoding::Utf16Le));
        assert_eq!(read(&big), owned(Encoding::Utf16Be));
        let little = [UTF16_LE_BOM, &little].concat();
        let big = [UTF16_BE_BOM, &big].concat();
        assert_eq!(read(&little), owned(Encoding::Utf16Le));
        assert_eq!(read(&big), owned(Encoding::Utf16Be));
    }

    #[test]
    fn windows_1252_matches_unicode_outside_the_special_range() {
        assert_eq!(windows_1252(b'A'), 'A');
        assert_eq!(windows_1252(0x80), '€');
        assert_eq!(windows_1252(0x96), '–');
        assert_eq!(windows_1252(0x9f), 'Ÿ');
        assert_eq!(windows_1252(0xa0), '\u{a0}');
        assert_eq!(windows_1252(0xff), 'ÿ');
        let unused = (0..=255).filter(|b| windows_1252(*b) == '\u{fffd}');
        assert!(unused.eq([0x81, 0x8d, 0x8f, 0x90, 0x9d]));
    }

    #[test]
    fn binary_content_is_not_text() {
        for content in [
            b"abc\0def".as_slice(),
            b"Text mit \x01 Steuerzeichen",
            b"\x1b[31mrot",
            b"\xef\xbb\xbfabc\x02",
            // UTF-32 beginnt wie UTF-16.
            b"\xff\xfe\0\0a\0\0\0",
            // Halbes Zeichen am Ende, halbes Ersatzpaar
            b"\xff\xfea\0b",
            b"\xff\xfe\x00\xd8",
            // Gültiges Windows-1252, aber fast nur Sonderzeichen
            b"\xe4\xf6\xfc\xdf\xc4a",
            // Nicht belegt in Windows-1252
            b"abcdef\x81",
            b"\x89PNG\r\n\x1a\n",
        ] {
            assert_eq!(Text::read(content), Err(TextError::NotText), "{content:?}");
        }
    }

    /// Entitäten werden nicht aufgelöst, sonst könnte eine kleine Datei den
    /// ganzen Speicher füllen oder fremde Adressen laden.
    #[test]
    fn xml_with_entities_stays_plain_text() {
        let xml = concat!(
            "<!DOCTYPE a [<!ENTITY b \"&c;&c;\"><!ENTITY c SYSTEM \"file:///etc/passwd\">]>\n",
            "<a>&b;&amp;&#65;</a>\n",
        );
        assert_eq!(read(xml.as_bytes()), (xml.to_owned(), Encoding::Utf8));
    }

    #[test]
    fn all_line_endings_are_understood() {
        let text = Text::read(b"a\nb\r\nc\r\r\n\nd").unwrap();
        let lines: Vec<_> = text
            .lines()
            .map(|line| (line.number, line.text, line.ending))
            .collect();
        assert_eq!(
            lines,
            [
                (1, "a", LineEnding::Lf),
                (2, "b", LineEnding::CrLf),
                (3, "c", LineEnding::Cr),
                (4, "", LineEnding::CrLf),
                (5, "", LineEnding::Lf),
                (6, "d", LineEnding::None),
            ]
        );
        assert_eq!(Text::read(b"").unwrap().lines().count(), 0);
        assert_eq!(Text::read(b"\n").unwrap().lines().count(), 1);
    }

    #[test]
    fn limits_are_exact_and_explained() {
        let line = |length| [vec![b'a'; length], b"\n".to_vec()].concat();
        assert!(Text::read(&line(Text::MAX_LINE_BYTES)).is_ok());
        let long = [b"kurz\n".to_vec(), line(Text::MAX_LINE_BYTES + 1)].concat();
        let error = Text::read(&long).unwrap_err();
        assert_eq!(error, TextError::LineTooLong { line: 2 });
        assert_eq!(error.to_string(), "Zeile 2 ist zu lang für den Vergleich.");

        assert!(Text::read(&vec![b'\n'; Text::MAX_LINES]).is_ok());
        let error = Text::read(&vec![b'\n'; Text::MAX_LINES + 1]).unwrap_err();
        assert_eq!(error, TextError::TooManyLines);

        let mut large = line(99).repeat(Text::MAX_BYTES / 100 + 1);
        large.truncate(Text::MAX_BYTES);
        assert!(Text::read(&large).is_ok());
        large.push(b'a');
        let error = Text::read(&large).unwrap_err();
        assert_eq!(error, TextError::TooLarge);
        assert_eq!(
            error.to_string(),
            "Die Datei ist zu groß für den Vergleich. Möglich sind bis zu 10 MB."
        );
    }

    proptest! {
        #[test]
        fn any_content_is_read_without_panic(
            content in prop::collection::vec(any::<u8>(), 0..200),
        ) {
            if let Ok(text) = Text::read(&content) {
                prop_assert!(!text.as_str().contains(is_binary));
                let unreadable = text.as_str().contains(char::REPLACEMENT_CHARACTER);
                prop_assert!(!unreadable || text.encoding() != Encoding::Windows1252);
            }
        }

        #[test]
        fn lines_add_up_to_the_text(content in "[a\u{e4}\n\r]{0,30}") {
            let text = Text::read(content.as_bytes()).unwrap();
            let joined: String = text
                .lines()
                .flat_map(|line| [line.text, line.ending.as_str()])
                .collect();
            prop_assert_eq!(&joined, &content);
            prop_assert_eq!(text.as_str(), content);
        }

        /// Was der Dateiname behauptet, ist egal: Bytes, wie sie in gepackten
        /// Dateien stehen, sind nie Text.
        #[test]
        fn random_bytes_are_not_text(content in prop::collection::vec(any::<u8>(), 400..500)) {
            prop_assert_eq!(Encoding::of(&content), None);
        }
    }
}
