use std::{fs::OpenOptions, io, path::Path, sync::Arc, time::Duration};

use ep_core::{Change, ChangeContent, History};
use futures_util::TryStreamExt;
use sqlx::{
    ConnectOptions, Connection, Row, SqliteConnection, SqlitePool,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqliteSynchronous},
};
use tokio::sync::{Mutex, watch};

use crate::{
    StoreError,
    encoding::{bind_content, id_blob, read_change},
    schema, server_copy,
    sync::read_written_at,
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
    /// Wer gerade schreiben darf, siehe [`Store::write`].
    pub(crate) writer: Arc<Mutex<()>>,
    /// Ändert sich, sobald etwas gespeichert ist.
    pub(crate) saved: watch::Sender<()>,
}

impl Store {
    /// Öffnet die Datenbank und legt sie an, falls es sie noch nicht gibt.
    ///
    /// Eine ältere Datenbank wird dabei auf die aktuelle Version umgebaut.
    pub async fn open(path: impl AsRef<Path>) -> Result<Self, StoreError> {
        create_private(path.as_ref()).map_err(sqlx::Error::from)?;
        let options = SqliteConnectOptions::new()
            .filename(path)
            .journal_mode(SqliteJournalMode::Wal)
            // So lange wartet das Speichern auf andere Programme. Innerhalb
            // dieses Programms geht es der Reihe nach, siehe `write.rs`.
            .busy_timeout(Duration::from_secs(30))
            // Im WAL-Modus übersteht nur `Full` auch einen Stromausfall direkt
            // nach dem Speichern.
            .synchronous(SqliteSynchronous::Full)
            // macOS leert den Zwischenspeicher der Festplatte sonst nicht.
            // Andere Systeme ignorieren das.
            .pragma("fullfsync", "ON")
            // Überschreibt Gelöschtes. Sonst bliebe zum Beispiel ein Token nach
            // dem Abmelden in der Datei lesbar.
            .pragma("secure_delete", "ON");
        let pool = SqlitePool::connect_with(options).await?;
        schema::migrate(&pool).await?;
        server_copy::count_revisions(&pool).await?;
        Ok(Self {
            pool,
            writer: Arc::default(),
            saved: watch::Sender::new(()),
        })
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
        let mut transaction = self.write().await?;
        for change in changes {
            save_one(&mut transaction, change, delivery).await?;
        }
        transaction.commit().await?;
        Ok(())
    }

    /// Speichert eigene neue Änderungen, die auf dem neuesten Stand beruhen.
    ///
    /// `plan` bekommt diesen Stand und bestimmt daraus die Änderungen. Bis sie
    /// gespeichert sind, kann niemand dazwischenkommen, auch kein anderer
    /// Prozess. Es werden alle gespeichert oder keine. Meldet `plan` einen
    /// Fehler, wird nichts geschrieben. Sie warten danach im Postausgang.
    pub async fn save_planned<E>(
        &self,
        plan: impl FnOnce(&History) -> Result<Vec<Change>, E>,
    ) -> Result<Result<(), E>, StoreError> {
        let mut transaction = self.write().await?;
        let history = load_history(&mut transaction).await?;
        let changes = match plan(&history) {
            Ok(changes) => changes,
            Err(error) => return Ok(Err(error)),
        };
        for change in &changes {
            save_one(&mut transaction, change, Delivery::Pending).await?;
        }
        transaction.commit().await?;
        Ok(Ok(()))
    }

    /// Lädt alle Änderungen außer den abgelehnten. Der Stand ergibt sich aus [`History::state`].
    pub async fn load(&self) -> Result<History, StoreError> {
        load_history(&mut *self.pool.acquire().await?).await
    }

    /// Alle Änderungen, die der Hauptserver noch nicht bestätigt hat, in der
    /// Reihenfolge, in der sie hier gespeichert wurden.
    pub async fn outbox(&self) -> Result<Vec<Change>, StoreError> {
        sqlx::query(
            "SELECT * FROM changes
             WHERE confirmed = 0 AND number NOT IN (SELECT change FROM refused_changes)
             ORDER BY number",
        )
        .fetch_all(&self.pool)
        .await?
        .iter()
        .map(read_change)
        .collect()
    }

    /// Meldet sich nach jedem Speichern über diesen `Store` und seine Klone.
    pub fn saved(&self) -> watch::Receiver<()> {
        self.saved.subscribe()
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
        let options = self.pool.connect_options();
        self.pool.close().await;
        // Nur die letzte Verbindung räumt die Dateien `-wal` und `-shm` weg.
        // Schließen zwei im selben Moment, hält sich keine für die letzte.
        // Diese hier ist allein. Klappt es nicht, bleiben die Dateien liegen,
        // und das nächste Öffnen übernimmt sie.
        if let Ok(mut connection) = options.connect().await {
            let read = sqlx::query("SELECT count(*) FROM sqlite_schema");
            let _ = read.execute(&mut connection).await;
            let _ = connection.close().await;
        }
    }
}

async fn save_one(
    connection: &mut SqliteConnection,
    change: &Change,
    delivery: Delivery,
) -> Result<(), StoreError> {
    let is_confirmed = delivery == Delivery::Confirmed;
    if let Some(stored) = find_change(connection, &change.content).await? {
        // Dieselbe Regel wie in `History::insert`.
        let signature = stored.change.signature.max(change.signature.clone());
        sqlx::query(
            "UPDATE changes SET signature = ?, confirmed = max(confirmed, ?) WHERE number = ?",
        )
        .bind(signature.as_ref().map(|s| s.as_bytes()))
        .bind(is_confirmed)
        .bind(stored.number)
        .execute(&mut *connection)
        .await?;
        if is_confirmed {
            sqlx::query("DELETE FROM refused_changes WHERE change = ?")
                .bind(stored.number)
                .execute(connection)
                .await?;
        }
        return Ok(());
    }
    insert_change(connection, change, is_confirmed).await?;
    Ok(())
}

pub struct StoredChange {
    pub number: i64,
    pub change: Change,
}

/// Sucht eine Änderung. Hat der Hauptserver ihre Zeit berichtigt, findet sie
/// auch, wer noch die alte Fassung hat. Sonst entstünde sie ein zweites Mal.
pub async fn find_change(
    connection: &mut SqliteConnection,
    wanted: &ChangeContent,
) -> Result<Option<StoredChange>, StoreError> {
    let same_id = sqlx::query(
        "SELECT changes.*, written_at
         FROM changes LEFT JOIN all_confirmations ON change = changes.number
         WHERE id = ?",
    )
    .bind(id_blob(wanted.id))
    .fetch_all(connection)
    .await?;
    for row in &same_id {
        let change = read_change(row)?;
        let mut content = change.content.clone();
        let mut is_same = content == *wanted;
        if let Some(written_at) = read_written_at(row, "changes")? {
            content.timestamp = written_at;
            is_same |= content == *wanted;
        }
        if is_same {
            let number = row.try_get("number")?;
            return Ok(Some(StoredChange { number, change }));
        }
    }
    Ok(None)
}

pub async fn load_history(connection: &mut SqliteConnection) -> Result<History, StoreError> {
    sqlx::query("SELECT * FROM changes WHERE number NOT IN (SELECT change FROM refused_changes)")
        .fetch_all(connection)
        .await?
        .iter()
        .map(read_change)
        .collect()
}

/// Legt eine neue Zeile an und liefert ihre Nummer.
pub async fn insert_change(
    connection: &mut SqliteConnection,
    change: &Change,
    is_confirmed: bool,
) -> Result<i64, StoreError> {
    let insert = sqlx::query(
        "INSERT INTO changes
             (id, timestamp, author, project, object, seen, seen_decisions, action, field,
              value, signature, confirmed)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    );
    let result = bind_content(insert, &change.content)
        .bind(change.signature.as_ref().map(|s| s.as_bytes()))
        .bind(is_confirmed)
        .execute(connection)
        .await?;
    Ok(result.last_insert_rowid())
}

/// Legt die Datei so an, dass nur dieses Benutzerkonto sie lesen kann. Sie
/// enthält den geheimen Schlüssel des Geräts. SQLite übernimmt die Rechte für
/// seine Begleitdateien.
fn create_private(path: &Path) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    match options.open(path) {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => Err(error),
        _ => Ok(()),
    }
}
