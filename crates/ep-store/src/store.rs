use std::path::Path;

use ep_core::{Change, History};
use futures_util::TryStreamExt;
use sqlx::{
    Row, SqliteConnection, SqlitePool,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqliteSynchronous},
};

use crate::{
    StoreError,
    encoding::{bind_content, id_blob, read_change},
    schema,
};

/// Ob eine Änderung endgültig gesichert ist.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Delivery {
    /// Der Hauptserver hat sie noch nicht bestätigt, sie liegt im Postausgang.
    ///
    /// Das gilt für eigene Änderungen und für alle, die nicht vom Hauptserver
    /// selbst kommen. Eine Bestätigung des temporären Servers ändert daran
    /// nichts, weil er seine Daten noch verlieren kann.
    Pending,
    /// Der Hauptserver hat sie dauerhaft gespeichert.
    ///
    /// Das gilt auch für alles, was der Hauptserver selbst speichert oder
    /// verschickt.
    Confirmed,
}

/// Alle Änderungen dieses Geräts und auf dem Server die Konten, in einer
/// SQLite-Datei.
///
/// Die Datei muss auf einem lokalen Laufwerk liegen. Auf Netzlaufwerken sind
/// die Sperren von SQLite nicht zuverlässig.
#[derive(Clone, Debug)]
pub struct Store {
    pub(crate) pool: SqlitePool,
}

impl Store {
    /// Öffnet die Datenbank und legt sie an, falls es sie noch nicht gibt.
    ///
    /// Eine ältere Datenbank wird dabei auf die aktuelle Version umgebaut.
    pub async fn open(path: impl AsRef<Path>) -> Result<Self, StoreError> {
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            // Im WAL-Modus übersteht nur `Full` auch einen Stromausfall direkt
            // nach dem Speichern.
            .synchronous(SqliteSynchronous::Full)
            // macOS leert den Zwischenspeicher der Festplatte sonst nicht.
            // Andere Systeme ignorieren das.
            .pragma("fullfsync", "ON");
        let pool = SqlitePool::connect_with(options).await?;
        schema::migrate(&pool).await?;
        Ok(Self { pool })
    }

    /// Speichert Änderungen zusammen mit ihrem Platz im Postausgang.
    ///
    /// Es werden alle gespeichert oder, bei einem Fehler oder Absturz, keine.
    /// Nach `Ok` sind sie auf dem Laufwerk gesichert.
    ///
    /// Bekannte Änderungen werden nicht noch einmal angelegt. Mit
    /// [`Delivery::Confirmed`] verlassen sie den Postausgang und kommen auch
    /// durch späteres Speichern nicht wieder hinein. Eine Unterschrift wird wie
    /// in [`History::insert`] ergänzt und muss vorher geprüft sein.
    pub async fn save(&self, changes: &[Change], delivery: Delivery) -> Result<(), StoreError> {
        // Sperrt vor dem Lesen. So kann kein anderer Schreiber dieselbe Änderung
        // zwischen Nachsehen und Speichern anlegen.
        let mut transaction = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        for change in changes {
            save_one(&mut transaction, change, delivery).await?;
        }
        transaction.commit().await?;
        Ok(())
    }

    /// Lädt alle Änderungen. Der Stand ergibt sich aus [`History::state`].
    pub async fn load(&self) -> Result<History, StoreError> {
        sqlx::query("SELECT * FROM changes")
            .fetch_all(&self.pool)
            .await?
            .iter()
            .map(read_change)
            .collect()
    }

    /// Alle Änderungen, die der Hauptserver noch nicht bestätigt hat, in der
    /// Reihenfolge, in der sie hier gespeichert wurden.
    pub async fn outbox(&self) -> Result<Vec<Change>, StoreError> {
        sqlx::query("SELECT * FROM changes WHERE confirmed = 0 ORDER BY number")
            .fetch_all(&self.pool)
            .await?
            .iter()
            .map(read_change)
            .collect()
    }

    /// Prüft, ob die Datenbank antwortet und ihre Tabelle lesbar ist.
    ///
    /// Liest höchstens eine Zeile und ist damit auch bei vielen Änderungen
    /// schnell. Ob noch Platz zum Speichern ist, zeigt sich erst beim Speichern.
    pub async fn check(&self) -> Result<(), StoreError> {
        sqlx::query("SELECT number FROM changes LIMIT 1")
            .fetch_optional(&self.pool)
            .await?;
        Ok(())
    }

    /// Prüft die ganze Datei und liest jede Änderung einmal.
    ///
    /// Das dauert bei vielen Änderungen lange, braucht aber wenig
    /// Arbeitsspeicher. Gedacht ist es für den Test eines Backups.
    pub async fn check_everything(&self) -> Result<(), StoreError> {
        // Liefert „ok“ oder je Zeile einen Fehler. Der erste reicht.
        let detail: String = sqlx::query_scalar("PRAGMA integrity_check(1)")
            .fetch_one(&self.pool)
            .await?;
        if detail != "ok" {
            return Err(StoreError::Corrupt { detail });
        }
        let mut rows = sqlx::query("SELECT * FROM changes").fetch(&self.pool);
        while let Some(row) = rows.try_next().await? {
            read_change(&row)?;
        }
        Ok(())
    }

    /// Wartet auf laufende Zugriffe und schließt die Datenbank.
    ///
    /// Gespeicherte Änderungen sind auch ohne diesen Aufruf sicher.
    pub async fn close(self) {
        self.pool.close().await;
    }
}

async fn save_one(
    connection: &mut SqliteConnection,
    change: &Change,
    delivery: Delivery,
) -> Result<(), StoreError> {
    let is_confirmed = delivery == Delivery::Confirmed;
    let same_id = sqlx::query("SELECT * FROM changes WHERE id = ?")
        .bind(id_blob(change.content.id))
        .fetch_all(&mut *connection)
        .await?;
    for row in &same_id {
        let stored = read_change(row)?;
        if stored.content != change.content {
            continue;
        }
        // Dieselbe Regel wie in `History::insert`.
        let signature = stored.signature.max(change.signature.clone());
        sqlx::query(
            "UPDATE changes SET signature = ?, confirmed = max(confirmed, ?) WHERE number = ?",
        )
        .bind(signature.as_ref().map(|s| s.as_bytes()))
        .bind(is_confirmed)
        .bind(row.try_get::<i64, _>("number")?)
        .execute(connection)
        .await?;
        return Ok(());
    }

    let insert = sqlx::query(
        "INSERT INTO changes
             (id, timestamp, author, project, object, seen, seen_decisions, action, field,
              value, signature, confirmed)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    );
    bind_content(insert, &change.content)
        .bind(change.signature.as_ref().map(|s| s.as_bytes()))
        .bind(is_confirmed)
        .execute(connection)
        .await?;
    Ok(())
}
