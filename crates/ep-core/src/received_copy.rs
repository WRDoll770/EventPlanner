//! Regeln für empfangene Dateien, die nur vorübergehend bleiben sollen.
//!
//! Die Desktop-App löscht nur ihre eigene Kopie und nur, was noch so aussieht, wie
//! sie es gespeichert hat. Nachsehen und Löschen gehören nicht hierher.

use crate::WallTime;

/// Was die App an der Stelle findet, an der sie die Kopie gespeichert hat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FoundCopy {
    /// Der Inhalt ist noch genau der empfangene.
    Unchanged,
    /// Dort liegt etwas anderes, zum Beispiel eine bearbeitete Fassung.
    Changed,
    /// Der Ordner ist da, die Datei nicht. Jemand hat sie gelöscht oder verschoben.
    Gone,
    /// Gerade lässt sich nichts sagen, etwa weil das Laufwerk fehlt.
    Unknown,
}

/// Was die App mit einer Kopie tut.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CopyStep {
    Delete,
    /// Die Person fragen. Ohne ihre Antwort bleibt die Datei.
    Ask,
    /// Die Datei gehört nicht mehr der App, sie merkt sich nichts mehr dazu.
    Forget,
    /// Später noch einmal nachsehen.
    TryLater,
}

/// Ist die Zeit einer Kopie um? `delete_at` fehlt, wenn sie bleiben soll.
///
/// Es zählt die Uhr und nicht, wie lange die App lief. So wird auch fällig, was
/// ablief, während sie aus war.
pub fn is_due(delete_at: Option<WallTime>, now: WallTime) -> bool {
    delete_at.is_some_and(|delete_at| now >= delete_at)
}

/// Der nächste Schritt für eine Kopie, deren Zeit um ist oder die die Person jetzt
/// löschen will.
///
/// `may_delete_changed` nur nach einer ausdrücklichen Antwort der Person.
pub const fn step_when_due(found: FoundCopy, may_delete_changed: bool) -> CopyStep {
    match found {
        FoundCopy::Unchanged => CopyStep::Delete,
        FoundCopy::Changed if may_delete_changed => CopyStep::Delete,
        FoundCopy::Changed => CopyStep::Ask,
        FoundCopy::Gone => CopyStep::Forget,
        FoundCopy::Unknown => CopyStep::TryLater,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_is_due_from_its_time_on() {
        let at = WallTime::from_unix_millis;
        assert!(!is_due(Some(at(10)), at(9)));
        assert!(is_due(Some(at(10)), at(10)));
        // Die App war lange aus.
        assert!(is_due(Some(at(10)), at(u64::MAX)));
        assert!(!is_due(None, at(u64::MAX)));
    }

    #[test]
    fn only_the_own_unchanged_copy_goes_without_a_question() {
        use FoundCopy::{Changed, Gone, Unchanged, Unknown};

        for (found, may_delete_changed, step) in [
            (Unchanged, false, CopyStep::Delete),
            (Unchanged, true, CopyStep::Delete),
            (Changed, false, CopyStep::Ask),
            (Changed, true, CopyStep::Delete),
            (Gone, false, CopyStep::Forget),
            (Gone, true, CopyStep::Forget),
            (Unknown, false, CopyStep::TryLater),
            (Unknown, true, CopyStep::TryLater),
        ] {
            assert_eq!(step_when_due(found, may_delete_changed), step, "{found:?}");
        }
    }
}
