use std::{error::Error, fmt};

/// Name, mit dem sich jemand bei einem lokalen Konto anmeldet.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct AccountName(String);

impl AccountName {
    pub const MAX_CHARS: usize = 64;

    /// Leerzeichen am Rand fallen weg, weil man sie beim Tippen nicht sieht.
    pub fn new(text: &str) -> Result<Self, InvalidAccountName> {
        let text = text.trim();
        let is_valid = !text.is_empty()
            && text.chars().count() <= Self::MAX_CHARS
            && !text.chars().any(char::is_control);
        if is_valid {
            Ok(Self(text.to_owned()))
        } else {
            Err(InvalidAccountName)
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Form zum Vergleichen. „Kim“ und „kim“ sind dasselbe Konto.
    pub fn key(&self) -> String {
        self.0.to_lowercase()
    }
}

/// Der Name ist leer, zu lang oder enthält Steuerzeichen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidAccountName;

impl fmt::Display for InvalidAccountName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Der Name muss 1 bis {} Zeichen lang sein und darf keine Zeilenumbrüche enthalten",
            AccountName::MAX_CHARS
        )
    }
}

impl Error for InvalidAccountName {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_names_up_to_the_limit() {
        let longest = "ä".repeat(AccountName::MAX_CHARS);
        for name in ["k", "Kim Beispiel", &longest] {
            assert_eq!(AccountName::new(name).unwrap().as_str(), name);
        }
        assert_eq!(AccountName::new("  Kim\n").unwrap().as_str(), "Kim");
    }

    #[test]
    fn rejects_empty_too_long_and_control_characters() {
        let too_long = "a".repeat(AccountName::MAX_CHARS + 1);
        for name in ["", "  ", &too_long, "Kim\nBeispiel", "Kim\0"] {
            assert_eq!(AccountName::new(name), Err(InvalidAccountName), "{name:?}");
        }
    }

    #[test]
    fn upper_and_lower_case_are_the_same_account() {
        let key = |name| AccountName::new(name).unwrap().key();
        assert_eq!(key("Jörg"), key("JÖRG"));
        assert_ne!(key("Jörg"), key("Jorg"));
    }
}
