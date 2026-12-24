//! Kennungen und Bytes als Hexadezimaltext in JSON.

use std::fmt::Write;

use ep_core::{Id, Signature};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error};

/// Bytes in kleinen Hexadezimalziffern.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hex<T>(pub T);

impl<T: AsRef<[u8]>> Hex<T> {
    pub fn to_text(&self) -> String {
        let bytes = self.0.as_ref();
        let mut text = String::with_capacity(bytes.len() * 2);
        for byte in bytes {
            write!(text, "{byte:02x}").expect("Schreiben in einen String gelingt immer");
        }
        text
    }
}

impl<T: AsRef<[u8]>> Serialize for Hex<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_text())
    }
}

impl<'de, T: TryFrom<Vec<u8>>> Deserialize<'de> for Hex<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        let value = parse(&text).and_then(|bytes| T::try_from(bytes).ok());
        value
            .map(Self)
            .ok_or_else(|| D::Error::custom("kein passender Hexadezimaltext"))
    }
}

fn parse(text: &str) -> Option<Vec<u8>> {
    let digit = |byte: u8| match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    };
    let (pairs, rest) = text.as_bytes().as_chunks();
    if !rest.is_empty() {
        return None;
    }
    pairs
        .iter()
        .map(|[high, low]| Some(digit(*high)? << 4 | digit(*low)?))
        .collect()
}

impl From<&Signature> for Hex<Vec<u8>> {
    fn from(signature: &Signature) -> Self {
        Self(signature.as_bytes().to_vec())
    }
}

impl From<Hex<Vec<u8>>> for Signature {
    fn from(bytes: Hex<Vec<u8>>) -> Self {
        Self::from_bytes(bytes.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct IdText(pub Id);

impl Serialize for IdText {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for IdText {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map(Self).map_err(D::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_spelling_is_accepted() {
        let read = |text: &str| serde_json::from_str::<Hex<Vec<u8>>>(&format!("{text:?}"));
        assert_eq!(read("00ff7a").unwrap(), Hex(vec![0, 0xff, 0x7a]));
        for wrong in ["0", "0G", "FF", "ä", " 00", "+1"] {
            assert!(read(wrong).is_err(), "{wrong}");
        }
        assert!(serde_json::from_str::<Hex<[u8; 2]>>("\"00\"").is_err());
        assert_eq!(serde_json::to_string(&Hex([1, 0xab])).unwrap(), "\"01ab\"");
    }
}
