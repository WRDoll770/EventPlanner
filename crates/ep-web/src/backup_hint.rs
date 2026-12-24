//! Sagt Admins, wenn es keine guten Backups des Servers gibt.

use ep_core::WallTime;
use leptos::prelude::*;

use crate::{
    api::backups::{BackupFailure, BackupReport},
    browser::local_time,
    format::count,
    route::Route,
    session::{Session, use_session},
};

pub const INSTRUCTIONS: &str = "https://github.com/WRDoll770/EventPlanner/blob/main/docs/backup.md";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Problem {
    NotConfigured,
    Failed,
    Overdue,
    DamagedFiles,
    /// Auf dem Server ist alles gut, nur in Google Drive fehlt das neueste.
    NotInDrive,
}

impl Problem {
    /// Was am dringendsten ist. `None`, wenn alles in Ordnung ist.
    fn of(report: &BackupReport) -> Option<Self> {
        if !report.is_configured {
            Some(Self::NotConfigured)
        } else if report.damaged_files > 0 {
            Some(Self::DamagedFiles)
        } else if report.is_overdue {
            Some(Self::Overdue)
        } else if report.failure.is_some() {
            Some(Self::Failed)
        } else if report.drive_failure.is_some() {
            Some(Self::NotInDrive)
        } else {
            None
        }
    }

    const fn title(self) -> &'static str {
        match self {
            Self::NotConfigured => "Es gibt keine Backups. Was tun?",
            Self::Failed => "Das letzte Backup ist gescheitert. Warum?",
            Self::Overdue => "Seit über zwei Tagen gibt es kein neues Backup. Warum?",
            Self::NotInDrive => "Das neueste Backup fehlt in Google Drive. Warum?",
            Self::DamagedFiles => "Auf dem Server sind Dateien beschädigt. Was tun?",
        }
    }
}

/// Nur Admins erfahren etwas über Backups.
fn shown_report(session: Session) -> Option<BackupReport> {
    session.backups.get().filter(|_| session.is_admin.get())
}

/// Gibt es ein Problem?
pub fn is_needed() -> Memo<bool> {
    let session = use_session();
    Memo::new(move |_| shown_report(session).is_some_and(|report| Problem::of(&report).is_some()))
}

#[component]
pub fn BackupHint() -> impl IntoView {
    let session = use_session();
    // Eigener Zwischenwert, damit der Hinweis nicht bei jeder Abfrage zuklappt.
    let report = Memo::new(move |_| shown_report(session));
    move || {
        let report = report.get()?;
        let problem = Problem::of(&report)?;
        Some(view! {
            <details class="warning">
                <summary>{problem.title()}</summary>
                {(problem == Problem::NotConfigured)
                    .then(|| {
                        view! {
                            <p>
                                "Geht der Server kaputt, sind alle Daten weg. Wer den Server "
                                "betreibt, kann Backups in wenigen Minuten einrichten."
                            </p>
                            <p>
                                <a class="button" href=Route::Backups.to_string()>
                                    "Zu den Backups"
                                </a>
                            </p>
                        }
                    })}
                {(report.damaged_files > 0)
                    .then(|| {
                        let files = count(report.damaged_files, "Datei ist", "Dateien sind");
                        view! {
                            <p>
                                {files}
                                " auf dem Server beschädigt. Prüft seine Festplatte. Der gute "
                                "Stand liegt vielleicht noch in einem älteren Backup, deshalb "
                                "löscht der Server gerade keine."
                            </p>
                        }
                    })}
                {report.failure.map(|failure| view! { <Failed failure /> })}
                {report
                    .is_configured
                    .then(|| {
                        let text = match report.last_good_at.and_then(local_time) {
                            Some(time) => format!("Letztes gutes Backup: {time}."),
                            None => "Es gibt noch kein gutes Backup.".to_owned(),
                        };
                        view! { <p>{text}</p> }
                    })}
                {report
                    .drive_failure
                    .filter(|_| problem == Problem::NotInDrive)
                    .map(|failure| {
                        view! {
                            <Failed failure />
                            <p>
                                <a class="button" href=Route::Backups.to_string()>
                                    "Zu den Backups"
                                </a>
                            </p>
                        }
                    })}
                <a class="button" href=INSTRUCTIONS target="_blank" rel="noopener noreferrer">
                    "Anleitung zu Backups öffnen"
                </a>
            </details>
        })
    }
}

#[component]
fn Failed(failure: BackupFailure) -> impl IntoView {
    let BackupFailure { at, reason } = failure;
    let time = move |at: WallTime| local_time(at).map(|time| format!(" ({time})"));
    view! {
        <p>
            {format!("Grund: {}", reason.trim_end_matches('.'))} {time(at)}
            ". Der Server versucht es nach einer Stunde noch einmal."
        </p>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_most_urgent_problem_is_the_title() {
        let good = BackupReport {
            is_configured: true,
            last_good_at: Some(WallTime::from_unix_millis(1)),
            is_overdue: false,
            failure: None,
            damaged_files: 0,
            drive_failure: None,
        };
        assert_eq!(Problem::of(&good), None);
        let missing = BackupReport {
            is_configured: false,
            last_good_at: None,
            ..good.clone()
        };
        assert_eq!(Problem::of(&missing), Some(Problem::NotConfigured));
        let failure = Some(BackupFailure {
            at: WallTime::from_unix_millis(2),
            reason: "Kein Platz".to_owned(),
        });
        let not_in_drive = BackupReport {
            drive_failure: failure.clone(),
            ..good
        };
        assert_eq!(Problem::of(&not_in_drive), Some(Problem::NotInDrive));
        let failed = BackupReport {
            failure,
            ..not_in_drive
        };
        assert_eq!(Problem::of(&failed), Some(Problem::Failed));
        let overdue = BackupReport {
            is_overdue: true,
            ..failed
        };
        assert_eq!(Problem::of(&overdue), Some(Problem::Overdue));
        let damaged = BackupReport {
            damaged_files: 1,
            ..overdue
        };
        assert_eq!(Problem::of(&damaged), Some(Problem::DamagedFiles));
    }
}
