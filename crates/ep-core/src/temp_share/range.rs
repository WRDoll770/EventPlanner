use std::{error::Error, fmt};

/// Ein Bereich, der sicher innerhalb der Datei liegt. `end` gehört nicht mehr dazu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ByteRange {
    pub(super) start: u64,
    pub(super) end: u64,
    is_partial: bool,
}

impl ByteRange {
    pub const fn start(self) -> u64 {
        self.start
    }

    pub const fn end(self) -> u64 {
        self.end
    }

    /// Wurde ein Teil verlangt? Dann lautet die Antwort `206` statt `200`.
    pub const fn is_partial(self) -> bool {
        self.is_partial
    }

    /// Liest die Kopfzeile `Range` nach RFC 9110, Abschnitt 14.
    ///
    /// Ungültige Angaben und mehrere Bereiche auf einmal darf ein Server
    /// übergehen. Dann gilt die ganze Datei.
    pub fn from_header(header: Option<&str>, size: u64) -> Result<Self, RangeNotSatisfiable> {
        let whole = Self {
            start: 0,
            end: size,
            is_partial: false,
        };
        let Some((first, last)) = header.and_then(single_range) else {
            return Ok(whole);
        };
        let (start, end) = match (position(first), position(last)) {
            (Some(first), None) if last.is_empty() => (first, size),
            (Some(first), Some(last)) if first <= last => (first, last.saturating_add(1).min(size)),
            // `-500` meint die letzten 500 Bytes.
            (None, Some(0)) if first.is_empty() => {
                return Err(RangeNotSatisfiable);
            }
            // Für einen leeren Teil gibt es keine Antwort, nur für die leere Datei.
            (None, Some(_)) if first.is_empty() && size == 0 => return Ok(whole),
            (None, Some(length)) if first.is_empty() => (size.saturating_sub(length), size),
            _ => return Ok(whole),
        };
        if start >= size {
            return Err(RangeNotSatisfiable);
        }
        Ok(Self {
            start,
            end,
            is_partial: true,
        })
    }
}

/// Der verlangte Bereich liegt außerhalb der Datei.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RangeNotSatisfiable;

impl fmt::Display for RangeNotSatisfiable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Diesen Teil der Datei gibt es nicht")
    }
}

impl Error for RangeNotSatisfiable {}

fn single_range(header: &str) -> Option<(&str, &str)> {
    let (unit, range) = header.split_once('=')?;
    if !unit.trim().eq_ignore_ascii_case("bytes") {
        return None;
    }
    range.trim().split_once('-')
}

/// Zahlen über `u64` liegen hinter jeder Datei, darum genügt der größte Wert.
fn position(text: &str) -> Option<u64> {
    let is_number = !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    is_number.then(|| text.parse().unwrap_or(u64::MAX))
}

#[cfg(kani)]
impl ByteRange {
    pub(super) fn any() -> Self {
        let range = Self {
            start: kani::any(),
            end: kani::any(),
            is_partial: kani::any(),
        };
        kani::assume(range.start <= range.end);
        range
    }
}
