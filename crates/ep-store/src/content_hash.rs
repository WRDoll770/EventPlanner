use std::{
    error::Error,
    fmt,
    io::{self, Read},
    str::FromStr,
};

/// Prüfsumme eines Inhalts (BLAKE3). Gleiche Inhalte haben dieselbe.
///
/// Als Text hat jede Prüfsumme genau eine Schreibweise: 64 kleine
/// Hexadezimalziffern.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ContentHash([u8; blake3::OUT_LEN]);

impl ContentHash {
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    pub fn of(bytes: &[u8]) -> Self {
        Self(*blake3::hash(bytes).as_bytes())
    }

    /// Liest bis zum Ende und behält dabei immer nur ein kleines Stück im
    /// Arbeitsspeicher.
    pub fn of_reader(reader: impl Read) -> io::Result<Self> {
        let mut hasher = blake3::Hasher::new();
        hasher.update_reader(reader)?;
        Ok(Self(*hasher.finalize().as_bytes()))
    }
}

impl fmt::Display for ContentHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

impl FromStr for ContentHash {
    type Err = ParseContentHashError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        // `from_hex` nimmt auch Großbuchstaben an.
        if text.bytes().any(|b| b.is_ascii_uppercase()) {
            return Err(ParseContentHashError);
        }
        blake3::Hash::from_hex(text)
            .map(|hash| Self(*hash.as_bytes()))
            .map_err(|_| ParseContentHashError)
    }
}

/// Der Text ist keine gültige Prüfsumme.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParseContentHashError;

impl fmt::Display for ParseContentHashError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Prüfsumme muss aus genau 64 kleinen Hexadezimalziffern bestehen"
        )
    }
}

impl Error for ParseContentHashError {}

#[cfg(test)]
mod tests {
    use super::*;

    /// Prüfsumme des leeren Inhalts aus den offiziellen BLAKE3-Testdaten.
    const EMPTY: &str = "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262";

    #[test]
    fn matches_the_published_value_and_survives_round_trip() {
        assert_eq!(ContentHash::of(b"").to_string(), EMPTY);
        assert_eq!(EMPTY.parse(), Ok(ContentHash::of(b"")));
    }

    #[test]
    fn reader_and_slice_agree() {
        let bytes = vec![7; 1_000_003];
        assert_eq!(
            ContentHash::of_reader(bytes.as_slice()).unwrap(),
            ContentHash::of(&bytes)
        );
    }

    #[test]
    fn rejects_every_other_spelling() {
        let path = format!("../{}", &EMPTY[3..]);
        let multi_byte = format!("ä{}", &EMPTY[2..]);
        for text in [
            "",
            &EMPTY[1..],
            &format!("{EMPTY}0"),
            &EMPTY.to_uppercase(),
            &path,
            &multi_byte,
        ] {
            assert_eq!(
                text.parse::<ContentHash>(),
                Err(ParseContentHashError),
                "{text:?}"
            );
        }
    }
}
