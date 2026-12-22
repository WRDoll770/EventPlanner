use std::{fmt, str::FromStr};

use age::{pq, secrecy::ExposeSecret};

/// Schlüssel, der Backups ver- und entschlüsselt.
///
/// Das Format stammt vom Programm `age`. Damit lässt sich ein Backup auch ohne
/// den Event Planner öffnen.
#[derive(Clone)]
pub struct BackupKey(pub(super) pq::Identity);

impl BackupKey {
    pub fn generate() -> Self {
        Self(pq::Identity::generate())
    }

    /// Der Schlüssel als Text. Er darf in kein Protokoll.
    pub fn expose(&self) -> String {
        self.0.to_string().expose_secret().to_owned()
    }
}

impl FromStr for BackupKey {
    type Err = InvalidBackupKey;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        text.trim().parse().map(Self).map_err(|_| InvalidBackupKey)
    }
}

/// Zeigt den Schlüssel nicht, damit er nicht versehentlich im Protokoll landet.
impl fmt::Debug for BackupKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("BackupKey(…)")
    }
}

impl PartialEq for BackupKey {
    fn eq(&self, other: &Self) -> bool {
        self.0.to_public() == other.0.to_public()
    }
}

impl Eq for BackupKey {}

/// Der Text ist kein Schlüssel. Der Text selbst fehlt hier absichtlich.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidBackupKey;
