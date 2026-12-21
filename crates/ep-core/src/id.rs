use std::{error::Error, fmt, str::FromStr};

/// Anzahl der Hexadezimalziffern in der Textform.
const TEXT_LEN: usize = 32;

/// Eindeutige Kennung, zum Beispiel für ein Gerät, ein Projekt oder eine Änderung.
///
/// Der Wert kommt von außen, weil dieses Paket keinen Zufall erzeugt. Als Text
/// hat jede Kennung genau eine Schreibweise: 32 kleine Hexadezimalziffern.
/// Text und Zahl sortieren dadurch gleich.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(kani, derive(kani::Arbitrary))]
pub struct Id(u128);

impl Id {
    pub const fn from_u128(value: u128) -> Self {
        Self(value)
    }

    pub const fn as_u128(self) -> u128 {
        self.0
    }
}

impl fmt::Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:0width$x}", self.0, width = TEXT_LEN)
    }
}

impl FromStr for Id {
    type Err = ParseIdError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        // Eigene Prüfung, weil `from_str_radix` auch „+“ und Großbuchstaben annimmt.
        let is_canonical =
            text.len() == TEXT_LEN && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        if !is_canonical {
            return Err(ParseIdError);
        }
        u128::from_str_radix(text, 16)
            .map(Self)
            .map_err(|_| ParseIdError)
    }
}

/// Der Text ist keine gültige Kennung.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParseIdError;

impl fmt::Display for ParseIdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Kennung muss aus genau {TEXT_LEN} kleinen Hexadezimalziffern bestehen"
        )
    }
}

impl Error for ParseIdError {}

#[cfg(test)]
mod tests {
    use super::*;

    const EXAMPLE: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn text_form_survives_round_trip() {
        for value in [0, 1, 0xabc, u128::MAX - 1, u128::MAX] {
            let id = Id::from_u128(value);
            let text = id.to_string();
            assert_eq!(text.len(), TEXT_LEN);
            assert_eq!(text.parse(), Ok(id));
        }
        assert_eq!(EXAMPLE.parse::<Id>().unwrap().to_string(), EXAMPLE);
    }

    #[test]
    fn text_sorts_like_the_value() {
        let small = Id::from_u128(0x9);
        let large = Id::from_u128(0x10);
        assert!(small < large);
        assert!(small.to_string() < large.to_string());
    }

    #[test]
    fn rejects_every_other_spelling() {
        let too_short = &EXAMPLE[1..];
        let too_long = format!("0{EXAMPLE}");
        let upper_case = EXAMPLE.to_uppercase();
        let plus_sign = format!("+{too_short}");
        let not_hex = format!("g{too_short}");
        // Zwei Bytes, damit die Gesamtlänge in Bytes stimmt.
        let multi_byte = format!("ä{}", &EXAMPLE[2..]);

        for text in [
            "",
            too_short,
            &too_long,
            &upper_case,
            &plus_sign,
            &not_hex,
            &multi_byte,
        ] {
            assert_eq!(text.parse::<Id>(), Err(ParseIdError), "{text:?}");
        }
    }
}
