//! Lädt einen Inhalt in Teilen zum Hauptserver hoch. Den Ablauf beschreibt
//! `docs/server.md`.

use std::{
    io::{Read, Seek, SeekFrom},
    sync::Arc,
    time::Duration,
};

use ep_core::FileContent;
use ep_json::ServerAnswer;
use ep_store::{FileStoreError, StoredFile};
use ep_sync::client::Status;
use serde::Deserialize;
use tokio::{sync::watch, task::spawn_blocking, time::sleep};

use crate::{AppError, server::Http};

/// So groß ist ein Teil höchstens, wie auf der Website. nginx nimmt ohne eigene
/// Einstellung nicht mehr an.
const PART: u64 = 1024 * 1024;
const ASK_AGAIN: Duration = Duration::from_secs(1);

/// Der Hauptserver mit der Anmeldung dort.
pub struct MainServer {
    pub http: Http,
    pub session: String,
    pub status: watch::Receiver<Status>,
}

/// Warum es nicht weiterging.
#[derive(Debug, PartialEq, Eq)]
pub enum Problem {
    /// Später noch einmal versuchen.
    Later,
    /// Von selbst wird es nicht besser. Mit Grund.
    Stop(String),
}

impl From<AppError> for Problem {
    fn from(error: AppError) -> Self {
        match error {
            AppError::Http(_)
            | AppError::ServerFailed
            | AppError::NotSignedIn
            | AppError::NoPlanner
            | AppError::WaitsForInternet
            // Beim Neustart gibt der alte Prozess die Ablage gleich frei.
            | AppError::LocalFile(FileStoreError::AlreadyOpen) => Self::Later,
            other => Self::Stop(other.to_string()),
        }
    }
}

/// Was der Server als Nächstes will.
#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum Progress {
    Receiving {
        received: u64,
        max_part: u64,
    },
    /// Er prüft noch oder hat einen anderen Stand. Kurz warten und neu fragen.
    #[serde(alias = "checking")]
    AskAgain,
    Complete,
}

#[derive(Deserialize)]
struct Refusal {
    error: String,
}

/// Bringt `stored` zum Server. `report` erfährt, wie viele Bytes schon da sind.
pub async fn upload(
    server: &MainServer,
    content: FileContent,
    stored: Arc<StoredFile>,
    report: impl Fn(u64),
) -> Result<(), Problem> {
    let MainServer { http, session, .. } = server;
    let address = server.status.borrow().address.clone();
    let mut answer = http.begin_upload(&address, session, content).await?;
    loop {
        answer = match read(&answer)? {
            Progress::Complete => {
                report(content.size);
                return Ok(());
            }
            Progress::AskAgain => {
                sleep(ASK_AGAIN).await;
                http.begin_upload(&address, session, content).await?
            }
            Progress::Receiving { received, max_part } => {
                report(received);
                let end = content.size.min(received + max_part.clamp(1, PART));
                let part = read_part(Arc::clone(&stored), received, end).await?;
                http.send_part(&address, session, content, received, part)
                    .await?
            }
        };
    }
}

/// Auch wenn die Datei auf der Festplatte beschädigt ist, merkt es der Server.
async fn read_part(stored: Arc<StoredFile>, start: u64, end: u64) -> Result<Vec<u8>, AppError> {
    let reading = spawn_blocking(move || {
        let mut file = stored.open()?;
        file.seek(SeekFrom::Start(start))?;
        let mut part = Vec::new();
        file.take(end.saturating_sub(start))
            .read_to_end(&mut part)?;
        Ok::<_, AppError>(part)
    });
    reading.await.map_err(std::io::Error::other)?
}

fn read(answer: &ServerAnswer) -> Result<Progress, Problem> {
    let body = answer.body.as_deref();
    let reason = || {
        let refusal: Refusal = serde_json::from_str(body?).ok()?;
        Some(format!("{}.", refusal.error))
    };
    match answer.status {
        200 => body
            .and_then(|body| serde_json::from_str(body).ok())
            .ok_or(Problem::Later),
        409 => Ok(Progress::AskAgain),
        // Die Verbindung sagt selbst, dass die Anmeldung fehlt.
        401 => Err(Problem::Later),
        // 507 heißt, der Speicher des Servers ist voll. Warten hilft dagegen nicht.
        400..=499 | 507 => Err(reason().map_or(Problem::Later, Problem::Stop)),
        _ => Err(Problem::Later),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(status: u16, body: &str) -> Result<Progress, Problem> {
        read(&ServerAnswer {
            status,
            body: Some(body.to_owned()),
        })
    }

    #[test]
    fn answers_of_the_server_are_understood() {
        let receiving = r#"{"state":"receiving","received":5,"max_part":9}"#;
        let expected = Progress::Receiving {
            received: 5,
            max_part: 9,
        };
        assert_eq!(answer(200, receiving), Ok(expected));
        assert_eq!(
            answer(200, r#"{"state":"complete"}"#),
            Ok(Progress::Complete)
        );
        for (status, body) in [(200, r#"{"state":"checking"}"#), (409, "{}")] {
            assert_eq!(answer(status, body), Ok(Progress::AskAgain));
        }
    }

    #[test]
    fn only_refusals_with_a_reason_need_the_person() {
        let reason = r#"{"error":"Die Datei ist zu groß"}"#;
        for status in [403, 413, 507] {
            let stopped = Problem::Stop("Die Datei ist zu groß.".to_owned());
            assert_eq!(answer(status, reason), Err(stopped));
        }
        for (status, body) in [
            (401, reason),
            (500, reason),
            (503, reason),
            (413, "<html>"),
            (200, "<html>"),
        ] {
            assert_eq!(answer(status, body), Err(Problem::Later), "{status}");
        }
    }
}
