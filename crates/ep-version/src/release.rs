use std::{error::Error, fmt, str::FromStr};

use crate::NUMBER;

/// Ein Stand der App, den ein Update anbietet, zum Beispiel `0.1.0+1766448000`.
///
/// Zuerst zählt die Versionsnummer, danach der Zeitpunkt des Commits. So ist auch
/// ohne neue Nummer klar, welcher von zwei Ständen neuer ist.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Release {
    number: [u64; 3],
    /// Sekunden seit 1970.
    commit_time: u64,
}

impl Release {
    /// Der Stand dieses Programms. `None`, wenn der Zeitpunkt des Commits beim
    /// Bauen nicht bekannt war, etwa beim Entwickeln. Dann gibt es keine Updates,
    /// weil sich nicht sagen lässt, was neuer ist.
    ///
    /// Den Zeitpunkt nennt die Umgebungsvariable `EP_COMMIT_TIME` beim Übersetzen.
    pub fn of_this_build() -> Option<Self> {
        let time = option_env!("EP_COMMIT_TIME")?.trim();
        format!("{NUMBER}+{time}").parse().ok()
    }
}

impl fmt::Display for Release {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [major, minor, patch] = self.number;
        write!(f, "{major}.{minor}.{patch}+{}", self.commit_time)
    }
}

impl FromStr for Release {
    type Err = InvalidRelease;

    fn from_str(text: &str) -> Result<Self, InvalidRelease> {
        let (number, commit_time) = text.split_once('+').ok_or(InvalidRelease)?;
        let mut parts = number.split('.').map(whole_number);
        let mut next = || parts.next().flatten().ok_or(InvalidRelease);
        let number = [next()?, next()?, next()?];
        if parts.next().is_some() {
            return Err(InvalidRelease);
        }
        let commit_time = whole_number(commit_time).ok_or(InvalidRelease)?;
        Ok(Self {
            number,
            commit_time,
        })
    }
}

/// Jede Zahl hat genau eine Schreibweise. `parse` nähme auch `+1` und `01`.
fn whole_number(text: &str) -> Option<u64> {
    let number: u64 = text.parse().ok()?;
    (number.to_string() == text).then_some(number)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidRelease;

impl fmt::Display for InvalidRelease {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Diese Angabe ist kein Stand der App")
    }
}

impl Error for InvalidRelease {}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(text: &str) -> Release {
        text.parse().unwrap()
    }

    #[test]
    fn newer_number_wins_before_newer_commit() {
        let ordered = ["0.1.0+5", "0.1.0+20", "0.1.9+1", "0.1.10+0", "1.0.0+0"];
        for pair in ordered.windows(2) {
            assert!(release(pair[0]) < release(pair[1]), "{pair:?}");
        }
        for text in ordered {
            assert_eq!(release(text).to_string(), text);
        }
    }

    #[test]
    fn only_one_spelling_is_accepted() {
        for text in [
            "",
            "0.1.0",
            "0.1.0+",
            "0.1+5",
            "0.1.0.0+5",
            "v0.1.0+5",
            "0.1.0+05",
            "0.1.0++5",
            "0.1.0+5 ",
            "0.1.0-rc+5",
            "0.1.0+99999999999999999999",
        ] {
            assert_eq!(text.parse::<Release>(), Err(InvalidRelease), "{text}");
        }
    }

    #[test]
    fn this_build_is_known_only_with_the_time_of_its_commit() {
        let is_known = option_env!("EP_COMMIT_TIME").is_some_and(|time| !time.is_empty());
        assert_eq!(Release::of_this_build().is_some(), is_known);
    }
}
