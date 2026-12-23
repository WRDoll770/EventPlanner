//! Verbindungen zur Datenbank, die beim Schließen alle bekannt sind.

use std::{panic::resume_unwind, sync::Arc};

use sqlx::{
    SqlSafeStr, Sqlite, SqlitePool, SqliteTransaction,
    pool::{CloseEvent, PoolConnection},
    sqlite::SqliteConnectOptions,
};

/// Wie [`SqlitePool`], nur geht beim Abbrechen keine Verbindung verloren.
///
/// `sqlx` öffnet jede Verbindung in einem eigenen Thread. Gibt der Aufrufer dabei
/// auf, zählt der `SqlitePool` sie nicht mehr mit, obwohl der Thread noch an der
/// Datenbank arbeitet. [`close`](Self::close) wartet dann nicht auf ihn, und die
/// Dateien `-wal` und `-shm` bleiben liegen.
///
/// Deshalb läuft das Öffnen hier immer zu Ende. Will danach niemand mehr die
/// Verbindung, geht sie an den Pool zurück. Ein `SqlitePool` darf aus diesem Grund
/// nicht nach außen, auch nicht für einzelne Abfragen.
#[derive(Clone, Debug)]
pub struct Pool(SqlitePool);

impl Pool {
    pub fn new(pool: SqlitePool) -> Self {
        Self(pool)
    }

    pub async fn acquire(&self) -> Result<PoolConnection<Sqlite>, sqlx::Error> {
        match tokio::spawn(self.0.acquire()).await {
            Ok(result) => result,
            Err(error) => match error.try_into_panic() {
                Ok(panic) => resume_unwind(panic),
                // Niemand bricht die Aufgabe ab. Nur das Programm endet gerade.
                Err(_) => Err(sqlx::Error::PoolClosed),
            },
        }
    }

    pub async fn begin(&self) -> Result<SqliteTransaction<'static>, sqlx::Error> {
        SqliteTransaction::begin(self.acquire().await?, None).await
    }

    /// Beginnt so, dass sofort niemand sonst schreiben darf.
    pub async fn begin_immediate(&self) -> Result<SqliteTransaction<'static>, sqlx::Error> {
        SqliteTransaction::begin(
            self.acquire().await?,
            Some("BEGIN IMMEDIATE".into_sql_str()),
        )
        .await
    }

    /// Wartet auf alle Verbindungen, auch auf solche, die sich gerade erst öffnen.
    pub async fn close(&self) {
        self.0.close().await;
    }

    pub fn close_event(&self) -> CloseEvent {
        self.0.close_event()
    }

    pub fn connect_options(&self) -> Arc<SqliteConnectOptions> {
        self.0.connect_options()
    }
}

#[cfg(test)]
mod tests {
    use std::{
        future::{Future, poll_fn},
        pin::pin,
        task::Poll,
    };

    use sqlx::sqlite::{SqliteJournalMode, SqlitePoolOptions};
    use tempfile::TempDir;

    use super::*;

    /// Beim Beenden des Servers brechen Aufgaben mitten im Öffnen ab.
    #[tokio::test]
    async fn connection_still_counts_when_nobody_waits_for_it_anymore() {
        let directory = TempDir::new().unwrap();
        let path = directory.path().join("test.db");
        let options = SqliteConnectOptions::new()
            .filename(&path)
            .journal_mode(SqliteJournalMode::Wal)
            .create_if_missing(true);
        let pool = Pool::new(SqlitePoolOptions::new().connect_lazy_with(options));
        {
            let mut opening = pin!(pool.acquire());
            // Fragt so oft nach, bis das Öffnen begonnen hat.
            while pool.0.size() == 0 {
                let state = poll_fn(|context| Poll::Ready(opening.as_mut().poll(context))).await;
                assert!(state.is_pending());
                tokio::task::yield_now().await;
            }
        }
        assert_eq!(pool.0.size(), 1);
        pool.close().await;
        // Gibt es die Datei, war das Öffnen fertig. Fehlt das Journal, ist sie
        // wieder geschlossen.
        assert!(path.exists());
        assert!(!directory.path().join("test.db-wal").exists());
    }
}
