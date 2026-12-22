use std::{error::Error, fmt};

use super::{ByteRange, TempShare};
use crate::WallTime;

/// Größe und Änderungszeit einer Datei. Weicht eins davon ab, gilt sie als geändert.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileStamp {
    pub size: u64,
    pub modified_at: WallTime,
}

/// Ein Stück einer Datei, das der Server beim Originalgerät anfordert.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chunk {
    pub start: u64,
    pub length: u64,
}

/// Ein Download, der schon begonnen hat.
///
/// Ein Stück durchläuft drei Schritte: [`Self::next_step`] fordert es an,
/// [`Self::received`] prüft es, und [`Self::forwarded`] meldet, dass der
/// Empfänger es hat. Die Reihenfolge der Stücke bleibt dabei immer gleich.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Download {
    file: FileStamp,
    range: ByteRange,
    // Bis hierhin ist jeder Schritt erledigt. Es gilt immer
    // `forwarded <= received <= requested <= range.end`, und jeder Wert liegt
    // an der Grenze eines Stücks.
    requested: u64,
    received: u64,
    forwarded: u64,
    stopped: Option<DownloadStopped>,
}

impl Download {
    pub const MAX_CHUNK: u64 = 1024 * 1024;
    /// So viel darf höchstens angefordert und noch nicht beim Empfänger sein.
    pub const MAX_PENDING: u64 = 4 * Self::MAX_CHUNK;

    pub(super) const fn new(file: FileStamp, range: ByteRange) -> Self {
        Self {
            file,
            range,
            requested: range.start,
            received: range.start,
            forwarded: range.start,
            stopped: None,
        }
    }

    pub const fn range(&self) -> ByteRange {
        self.range
    }

    /// Was ist jetzt zu tun? Der Ablauf des Tempshares spielt keine Rolle mehr,
    /// das Beenden schon.
    ///
    /// `share` muss der Tempshare sein, mit dem der Download begonnen hat.
    pub fn next_step(&mut self, share: &TempShare) -> NextStep {
        if let Err(reason) = self.check_running(share) {
            return NextStep::Stop(reason);
        }
        if self.forwarded == self.range.end {
            return NextStep::Finished;
        }
        let chunk = self.chunk_at(self.requested);
        let pending = self.requested - self.forwarded;
        if chunk.length == 0 || pending + chunk.length > Self::MAX_PENDING {
            return NextStep::Wait;
        }
        self.requested += chunk.length;
        NextStep::Request(chunk)
    }

    /// Prüft ein Stück vom Originalgerät, bevor es weitergeht. `file` ist der
    /// Stand der Datei direkt nach dem Lesen.
    ///
    /// Bei einem Fehler darf der Server das Stück nicht weiterreichen, und der
    /// Download bleibt abgebrochen.
    pub fn received(
        &mut self,
        share: &TempShare,
        chunk: Chunk,
        file: FileStamp,
    ) -> Result<(), DownloadStopped> {
        self.check_running(share)?;
        if file != self.file {
            return Err(self.stop(DownloadStopped::FileChanged));
        }
        if self.received == self.requested || chunk != self.chunk_at(self.received) {
            return Err(self.stop(DownloadStopped::UnexpectedChunk));
        }
        self.received += chunk.length;
        Ok(())
    }

    /// Der Empfänger hat das älteste geprüfte Stück abgenommen. Damit ist Platz
    /// für ein weiteres.
    pub fn forwarded(&mut self, chunk: Chunk) -> Result<(), DownloadStopped> {
        if let Some(reason) = self.stopped {
            return Err(reason);
        }
        if self.forwarded == self.received || chunk != self.chunk_at(self.forwarded) {
            return Err(self.stop(DownloadStopped::UnexpectedChunk));
        }
        self.forwarded += chunk.length;
        Ok(())
    }

    fn check_running(&mut self, share: &TempShare) -> Result<(), DownloadStopped> {
        if let Some(reason) = self.stopped {
            return Err(reason);
        }
        // Ist alles angekommen, gibt es nichts mehr abzubrechen.
        if share.ended && self.forwarded < self.range.end {
            return Err(self.stop(DownloadStopped::ShareEnded));
        }
        Ok(())
    }

    fn stop(&mut self, reason: DownloadStopped) -> DownloadStopped {
        self.stopped = Some(reason);
        reason
    }

    /// Alle Stücke sind gleich groß, nur das letzte darf kleiner sein.
    fn chunk_at(&self, start: u64) -> Chunk {
        Chunk {
            start,
            length: (self.range.end - start).min(Self::MAX_CHUNK),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NextStep {
    /// Dieses Stück beim Originalgerät anfordern und danach wieder fragen.
    Request(Chunk),
    /// Erst muss der Empfänger ein Stück abnehmen.
    Wait,
    /// Der Empfänger hat den ganzen Bereich.
    Finished,
    /// Die Verbindung zum Empfänger abbrechen. Der Download darf nicht wie
    /// fertig aussehen.
    Stop(DownloadStopped),
}

/// Warum ein Download mittendrin abbricht.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DownloadStopped {
    ShareEnded,
    FileChanged,
    /// Das Stück wurde nicht verlangt, ist zu kurz oder kam in falscher Reihenfolge.
    UnexpectedChunk,
}

impl fmt::Display for DownloadStopped {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::ShareEnded => "Das Teilen wurde beendet",
            Self::FileChanged => "Die Datei wurde während des Downloads geändert",
            Self::UnexpectedChunk => "Bei der Übertragung ist ein Fehler aufgetreten",
        })
    }
}

impl Error for DownloadStopped {}

#[cfg(kani)]
impl Download {
    /// Jeder Stand, den die Zähler erlauben.
    pub(super) fn any() -> Self {
        let range = ByteRange::any();
        let stopped = match kani::any::<u8>() {
            0 => Some(DownloadStopped::ShareEnded),
            1 => Some(DownloadStopped::FileChanged),
            2 => Some(DownloadStopped::UnexpectedChunk),
            _ => None,
        };
        let download = Self {
            file: FileStamp {
                size: kani::any(),
                modified_at: WallTime::from_unix_millis(kani::any()),
            },
            range,
            requested: kani::any(),
            received: kani::any(),
            forwarded: kani::any(),
            stopped,
        };
        kani::assume(download.is_consistent());
        download
    }

    pub(super) fn is_consistent(&self) -> bool {
        self.range.start <= self.forwarded
            && self.forwarded <= self.received
            && self.received <= self.requested
            && self.requested <= self.range.end
            && self.requested - self.forwarded <= Self::MAX_PENDING
            && self.is_chunk_border(self.forwarded)
            && self.is_chunk_border(self.received)
            && self.is_chunk_border(self.requested)
    }

    fn is_chunk_border(&self, position: u64) -> bool {
        position == self.range.end || (position - self.range.start).is_multiple_of(Self::MAX_CHUNK)
    }
}
