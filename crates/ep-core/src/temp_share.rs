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
pub use range::{ByteRange, RangeNotSatisfiable};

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
        Ok(Self {
            expires_at: later(now, duration),
            ended: false,
            needs_password,
            attempts: Attempts::none(now),
        })
    }

    /// Ein Tempshare, dem ein anderer Server schon zugestimmt hat. Er hat dabei auch
    /// das Recht geprüft und sein Ende genannt.
    ///
    /// Damit liefert die Desktop-App im lokalen Netz selbst aus. Was der Server
    /// danach verlängert oder beendet, muss sie übernehmen.
    pub const fn approved(now: WallTime, expires_at: WallTime, needs_password: bool) -> Self {
        Self {
            expires_at,
            ended: false,
            needs_password,
            attempts: Attempts::none(now),
        }
    }

    /// Übernimmt ein neues Ende vom Server, der [`Self::approved`] zugestimmt hat.
    pub const fn set_expiry(&mut self, expires_at: WallTime) -> Result<(), NotExtended> {
        if self.ended {
            return Err(NotExtended::Ended);
        }
        self.expires_at = expires_at;
        Ok(())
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

    /// Verlängert um `duration`, auch wenn die Zeit schon abgelaufen ist. Dann
    /// zählt sie ab jetzt. Link und Passwort bleiben gleich.
    ///
    /// Das geht nur mit dem Recht „Kurz teilen“ oder als Admin und nicht mehr
    /// nach dem Beenden. Dass nur der Absender seinen eigenen Tempshare
    /// verlängert, prüft der Aufrufer.
    pub fn extend(
        &mut self,
        person: Person,
        now: WallTime,
        duration: Duration,
    ) -> Result<(), NotExtended> {
        person
            .check(Permission::ShareTemporarily, Object::TempShare)
            .map_err(NotExtended::Denied)?;
        self.extend_approved(now, duration)
    }

    /// Wie [`Self::extend`], wenn der Aufrufer das Recht schon geprüft hat, etwa am
    /// temporären Server mit dem Ausweis des Geräts.
    pub fn extend_approved(
        &mut self,
        now: WallTime,
        duration: Duration,
    ) -> Result<(), NotExtended> {
        if self.ended {
            return Err(NotExtended::Ended);
        }
        self.expires_at = later(self.expires_at.max(now), duration);
        Ok(())
    }

    /// Auch nötig, sobald der Absender das Recht „Kurz teilen“ verliert.
    ///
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

    /// Darf jemand mit diesem Passwort die Prüfsumme der Datei erfahren?
    ///
    /// Das geht auch noch nach dem Ablauf, denn ein Download darf dann fertig werden
    /// und braucht sie zum Vergleichen. Den Inhalt kann daraus niemand ablesen.
    pub fn check_checksum(&self, password: PasswordCheck) -> Result<(), TempShareDenied> {
        if self.ended {
            return Err(TempShareDenied::Ended);
        }
        self.check_password(password)
    }

    fn check_start(&self, now: WallTime, password: PasswordCheck) -> Result<(), TempShareDenied> {
        self.check_active(now)?;
        self.check_password(password)
    }

    const fn check_password(&self, password: PasswordCheck) -> Result<(), TempShareDenied> {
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

fn later(start: WallTime, duration: Duration) -> WallTime {
    let millis = u64::try_from(duration.as_millis()).unwrap_or(u64::MAX);
    WallTime::from_unix_millis(start.as_unix_millis().saturating_add(millis))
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
            Self::RangeNotSatisfiable => return RangeNotSatisfiable.fmt(f),
        })
    }
}

impl Error for TempShareDenied {}

impl From<RangeNotSatisfiable> for TempShareDenied {
    fn from(_: RangeNotSatisfiable) -> Self {
        Self::RangeNotSatisfiable
    }
}

/// Warum sich ein Tempshare nicht verlängern lässt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotExtended {
    Denied(Denied),
    Ended,
}

impl fmt::Display for NotExtended {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Denied(denied) => denied.fmt(f),
            Self::Ended => {
                f.write_str("Das Teilen wurde beendet und lässt sich nicht mehr verlängern")
            }
        }
    }
}

impl Error for NotExtended {}

#[cfg(test)]
mod tests;

#[cfg(kani)]
mod proofs;
