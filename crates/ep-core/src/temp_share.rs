//! Regeln für den Tempshare: Dateien kurz weitergeben, ohne sie zu speichern.
//!
//! Der Server legt für jeden Tempshare einen [`TempShare`] an und für jeden
//! Abruf einen [`Download`]. Der sagt, welches Stück das Originalgerät als
//! Nächstes schicken soll. Übertragen und Speichern gehören nicht hierher.

use std::{error::Error, fmt, time::Duration};

use crate::{
    Denied, MustWait, Object, PasswordCheck, Permission, Person, WallTime, login_throttle::Attempts,
};

mod download;
mod range;

pub use download::{Chunk, Download, DownloadStopped, FileStamp, NextStep};
pub use range::ByteRange;

/// Eine laufende oder beendete Weitergabe.
///
/// Sie steht nur im Arbeitsspeicher. Nach einem Neustart des Servers meldet das
/// Originalgerät sie mit der restlichen Zeit neu an.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TempShare {
    expires_at: WallTime,
    ended: bool,
    needs_password: bool,
    attempts: Attempts,
}

impl TempShare {
    /// So lange gilt ein Tempshare, wenn niemand etwas anderes einstellt.
    pub const DEFAULT_DURATION: Duration = Duration::from_secs(60 * 60);

    /// Das geht nur mit dem Recht „Kurz teilen“ oder als Admin.
    pub fn new(
        person: Person,
        now: WallTime,
        duration: Duration,
        needs_password: bool,
    ) -> Result<Self, Denied> {
        person.check(Permission::ShareTemporarily, Object::TempShare)?;
        let millis = u64::try_from(duration.as_millis()).unwrap_or(u64::MAX);
        Ok(Self {
            expires_at: WallTime::from_unix_millis(now.as_unix_millis().saturating_add(millis)),
            ended: false,
            needs_password,
            attempts: Attempts::none(now),
        })
    }

    pub const fn expires_at(&self) -> WallTime {
        self.expires_at
    }

    pub const fn needs_password(&self) -> bool {
        self.needs_password
    }

    pub fn state(&self, now: WallTime) -> TempShareState {
        if self.ended {
            TempShareState::Ended
        } else if now >= self.expires_at {
            TempShareState::Expired
        } else {
            TempShareState::Active
        }
    }

    /// Bricht auch laufende Downloads ab und lässt sich nicht zurücknehmen.
    pub const fn end(&mut self) {
        self.ended = true;
    }

    /// Vor jeder Passwortprüfung aufrufen.
    ///
    /// Der Versuch zählt sofort als gescheitert, bis [`Self::password_correct`]
    /// folgt. Gezählt wird für alle Empfänger zusammen, denn ohne Konto lassen
    /// sie sich nicht sicher unterscheiden.
    pub fn begin_password_attempt(&mut self, now: WallTime) -> Result<(), TempShareDenied> {
        self.check_active(now)?;
        self.attempts.begin(now).map_err(TempShareDenied::MustWait)
    }

    /// Das Passwort war richtig, frühere Fehlversuche zählen nicht mehr.
    pub const fn password_correct(&mut self, now: WallTime) {
        self.attempts = Attempts::none(now);
    }

    /// Beginnt einen Download. Jede Anfrage zählt als neuer Download, auch wenn
    /// sie einen abgebrochenen fortsetzt.
    ///
    /// `range` ist der Wert der Kopfzeile `Range`. Hat sich die Datei seit dem
    /// abgebrochenen Download geändert, muss der Aufrufer ihn weglassen.
    pub fn start_download(
        &self,
        now: WallTime,
        password: PasswordCheck,
        file: FileStamp,
        range: Option<&str>,
    ) -> Result<Download, TempShareDenied> {
        self.check_start(now, password)?;
        let range = ByteRange::from_header(range, file.size)?;
        Ok(Download::new(file, range))
    }

    fn check_start(&self, now: WallTime, password: PasswordCheck) -> Result<(), TempShareDenied> {
        self.check_active(now)?;
        match password {
            _ if !self.needs_password => Ok(()),
            PasswordCheck::Correct => Ok(()),
            PasswordCheck::Wrong => Err(TempShareDenied::WrongPassword),
            PasswordCheck::Missing => Err(TempShareDenied::PasswordRequired),
        }
    }

    fn check_active(&self, now: WallTime) -> Result<(), TempShareDenied> {
        match self.state(now) {
            TempShareState::Active => Ok(()),
            TempShareState::Expired => Err(TempShareDenied::Expired),
            TempShareState::Ended => Err(TempShareDenied::Ended),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TempShareState {
    Active,
    /// Es beginnt kein neuer Download, laufende dürfen fertig werden.
    Expired,
    /// Von Hand beendet. Auch laufende Downloads brechen ab.
    Ended,
}

/// Warum ein Download nicht beginnt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TempShareDenied {
    Expired,
    Ended,
    PasswordRequired,
    WrongPassword,
    MustWait(MustWait),
    /// Der verlangte Bereich liegt außerhalb der Datei.
    RangeNotSatisfiable,
}

impl fmt::Display for TempShareDenied {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Expired => "Dieser Link ist abgelaufen",
            Self::Ended => "Das Teilen wurde beendet",
            Self::PasswordRequired => "Für diesen Link brauchst du ein Passwort",
            Self::WrongPassword => "Das Passwort ist falsch",
            Self::MustWait(wait) => return wait.fmt(f),
            Self::RangeNotSatisfiable => "Diesen Teil der Datei gibt es nicht",
        })
    }
}

impl Error for TempShareDenied {}

#[cfg(test)]
mod tests;

#[cfg(kani)]
mod proofs;
