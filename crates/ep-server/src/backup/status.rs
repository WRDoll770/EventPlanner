//! Ob es gute Backups gibt, für den Hinweis an Admins.

use std::{
    error::Error,
    sync::{Mutex, MutexGuard, PoisonError},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use axum::{Json, extract::State, http::Method};
use ep_core::Denied;
use serde::Serialize;

use super::{BackupError, Finished};
use crate::{
    auth::SignedIn,
    error::{ApiError, with_causes},
    server::{AppState, Endpoint},
};

/// Nach dieser Zeit ohne gutes Backup sollen Admins davon erfahren. Ein
/// einzelner verpasster Tag kann auch an einem ausgeschalteten Server liegen.
const OVERDUE_AFTER: Duration = Duration::from_secs(2 * 24 * 60 * 60);

pub fn endpoint() -> Endpoint {
    Endpoint::new(Method::GET, "/api/backups", show)
}

/// Merkt sich, wie die letzten Backups ausgegangen sind. Nach einem Neustart
/// zählt zunächst nur, welche Backups im Ordner liegen.
#[derive(Debug)]
pub struct BackupStatus {
    is_configured: bool,
    started_at: SystemTime,
    outcome: Mutex<Outcome>,
}

#[derive(Clone, Debug, Default)]
struct Outcome {
    last_good: Option<SystemTime>,
    /// Fehlt, sobald danach ein Backup gelungen ist.
    failure: Option<(SystemTime, String)>,
    /// Beschädigte Inhalte der Dateiablage beim letzten guten Backup.
    damaged_files: usize,
}

impl BackupStatus {
    /// Für einen Server, auf dem niemand Backups eingerichtet hat.
    pub fn not_configured() -> Self {
        Self {
            is_configured: false,
            started_at: SystemTime::now(),
            outcome: Mutex::default(),
        }
    }

    pub(super) fn configured() -> Self {
        Self {
            is_configured: true,
            ..Self::not_configured()
        }
    }

    /// `newest` ist das neueste Backup, das gerade im Ordner liegt.
    pub(super) fn found(&self, newest: Option<SystemTime>) {
        self.outcome().last_good = newest;
    }

    pub(super) fn finished(&self, at: SystemTime, result: &Result<Finished, BackupError>) {
        let mut outcome = self.outcome();
        match result {
            Ok(finished) => {
                *outcome = Outcome {
                    last_good: Some(at),
                    failure: None,
                    damaged_files: finished.damaged.len(),
                }
            }
            // Der Server wird beendet, das ist kein Fehler.
            Err(BackupError::Cancelled) => {}
            Err(error) => outcome.failure = Some((at, with_causes(error as &dyn Error))),
        }
    }

    fn outcome(&self) -> MutexGuard<'_, Outcome> {
        self.outcome.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn report(&self, now: SystemTime) -> Report {
        let outcome = self.outcome().clone();
        // Vor dem ersten Backup zählt die Zeit seit dem Start.
        let since = outcome.last_good.unwrap_or(self.started_at);
        let age = now.duration_since(since).unwrap_or_default();
        Report {
            is_configured: self.is_configured,
            last_good_at: outcome.last_good.map(unix_millis),
            is_overdue: self.is_configured && age > OVERDUE_AFTER,
            failure: outcome.failure.map(|(at, reason)| Failure {
                at: unix_millis(at),
                reason,
            }),
            damaged_files: outcome.damaged_files,
        }
    }
}

/// Zeiten in Millisekunden seit 1970.
#[derive(Debug, PartialEq, Eq, Serialize)]
struct Report {
    is_configured: bool,
    last_good_at: Option<u64>,
    is_overdue: bool,
    failure: Option<Failure>,
    damaged_files: usize,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
struct Failure {
    at: u64,
    reason: String,
}

/// Nur für Admins, denn der Grund eines Fehlers kann Ordner des Servers nennen.
async fn show(
    State(state): State<AppState>,
    signed_in: SignedIn,
) -> Result<Json<Report>, ApiError> {
    if !signed_in.person.is_admin() {
        return Err(Denied::NotAdmin.into());
    }
    Ok(Json(state.backups.report(SystemTime::now())))
}

fn unix_millis(time: SystemTime) -> u64 {
    let since_epoch = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    u64::try_from(since_epoch.as_millis()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use ep_store::ContentHash;

    use super::*;

    const HOUR: Duration = Duration::from_secs(60 * 60);

    fn good(damaged: usize) -> Result<Finished, BackupError> {
        Ok(Finished {
            path: PathBuf::new(),
            size: 1,
            damaged: vec![ContentHash::of(b"x"); damaged],
            removed: 0,
        })
    }

    #[test]
    fn a_failure_is_shown_until_the_next_good_backup() {
        let status = BackupStatus::configured();
        let start = status.started_at;
        assert_eq!(status.report(start).failure, None);

        status.finished(start, &good(0));
        let missing = BackupError::FolderMissing("/backups".into());
        status.finished(start + HOUR, &Err(missing));
        let report = status.report(start + HOUR);
        assert_eq!(report.last_good_at, Some(unix_millis(start)));
        let failure = report.failure.unwrap();
        assert_eq!(failure.at, unix_millis(start + HOUR));
        assert_eq!(
            failure.reason,
            "Den Ordner für Backups /backups gibt es nicht"
        );

        // Beim Beenden abgebrochen, der Grund von vorher bleibt.
        status.finished(start + 2 * HOUR, &Err(BackupError::Cancelled));
        assert!(status.report(start + 2 * HOUR).failure.is_some());

        status.finished(start + 3 * HOUR, &good(0));
        assert_eq!(status.report(start + 3 * HOUR).failure, None);
    }

    #[test]
    fn damaged_files_are_counted_until_they_are_repaired() {
        let status = BackupStatus::configured();
        status.finished(status.started_at, &good(2));
        assert_eq!(status.report(status.started_at).damaged_files, 2);
        status.finished(status.started_at, &good(0));
        assert_eq!(status.report(status.started_at).damaged_files, 0);
    }

    #[test]
    fn more_than_two_days_without_a_good_backup_are_too_long() {
        let status = BackupStatus::configured();
        let start = status.started_at;
        assert!(!status.report(start + OVERDUE_AFTER).is_overdue);
        assert!(status.report(start + OVERDUE_AFTER + HOUR).is_overdue);

        status.found(Some(start + HOUR));
        assert!(!status.report(start + OVERDUE_AFTER + HOUR).is_overdue);
        assert!(status.report(start + OVERDUE_AFTER + 2 * HOUR).is_overdue);
        // Der Server war lange aus.
        status.found(Some(start - 3 * OVERDUE_AFTER));
        assert!(status.report(start).is_overdue);
        // Die Uhr ging zurück.
        status.found(Some(start + HOUR));
        assert!(!status.report(start).is_overdue);
    }

    #[test]
    fn without_a_setup_only_that_is_reported() {
        let status = BackupStatus::not_configured();
        let expected = Report {
            is_configured: false,
            last_good_at: None,
            is_overdue: false,
            failure: None,
            damaged_files: 0,
        };
        assert_eq!(
            status.report(status.started_at + 2 * OVERDUE_AFTER),
            expected
        );
    }
}
