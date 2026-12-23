//! Aus welchem Stand ein Programm gebaut ist.
//!
//! Den Commit nennt die Umgebungsvariable `EP_COMMIT` beim Übersetzen. Ohne sie
//! läuft der Bau trotzdem durch, und der Commit gilt als unbekannt.

mod release;

use std::fmt;

pub use release::{InvalidRelease, Release};

/// Die Versionsnummer von App, Website und Server.
pub const NUMBER: &str = env!("CARGO_PKG_VERSION");

/// So viele Zeichen zeigt auch GitHub. `scripts/name-packages.sh` kürzt genauso.
const SHORT: usize = 7;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    pub number: String,
    /// Der kurze Git-Commit. `None`, wenn er beim Bauen nicht bekannt war.
    pub commit: Option<String>,
}

impl Version {
    /// Der Stand, aus dem dieses Programm gebaut ist.
    pub fn of_this_build() -> Self {
        Self {
            number: NUMBER.to_owned(),
            commit: option_env!("EP_COMMIT")
                .and_then(short_commit)
                .map(str::to_owned),
        }
    }
}

/// Zum Beispiel `0.1.0 (1a2b3c4)`.
impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.commit {
            Some(commit) => write!(f, "{} ({commit})", self.number),
            None => write!(f, "{} (Commit unbekannt)", self.number),
        }
    }
}

/// Alles, was kein Commit ist, etwa ein leerer Text oder der Name eines Branches,
/// zählt als unbekannt.
fn short_commit(commit: &str) -> Option<&str> {
    let commit = commit.trim();
    let is_commit = commit.bytes().all(|byte| byte.is_ascii_hexdigit());
    commit.get(..SHORT).filter(|_| is_commit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commits_are_shortened() {
        let long = "1a2b3c4d5e6f708192a3b4c5d6e7f8091a2b3c4d";
        for commit in [long, "1a2b3c4", "1a2b3c4d\n"] {
            assert_eq!(short_commit(commit), Some("1a2b3c4"), "{commit}");
        }
    }

    #[test]
    fn anything_else_is_unknown() {
        for commit in [
            "",
            " ",
            "1a2b3c",
            "main",
            "claude/branch",
            "1a2b3c4-dirty",
            "äöüäöü",
        ] {
            assert_eq!(short_commit(commit), None, "{commit}");
        }
    }

    #[test]
    fn unknown_commit_is_said_openly() {
        let mut version = Version {
            number: "0.1.0".to_owned(),
            commit: Some("1a2b3c4".to_owned()),
        };
        assert_eq!(version.to_string(), "0.1.0 (1a2b3c4)");
        version.commit = None;
        assert_eq!(version.to_string(), "0.1.0 (Commit unbekannt)");
    }

    #[test]
    fn this_build_names_the_commit_it_was_given() {
        let version = Version::of_this_build();
        assert_eq!(version.number, NUMBER);
        assert_eq!(
            version.commit.as_deref(),
            option_env!("EP_COMMIT").and_then(short_commit)
        );
    }
}
