//! Woher hat eine Person den Inhalt einer Datei, und welche Inhalte braucht der
//! Server noch?

use std::collections::HashSet;

use ep_core::{ContentOrigin, FileContent, Id, ObjectRef, WallTime};
use sqlx::{Row, SqliteConnection, sqlite::SqliteRow};

use crate::{
    ContentHash, Store, StoreError,
    accounts::read_id,
    encoding::id_blob,
    file_access::is_shared_with,
    sync::{from_sql, read_key, to_sql},
};

impl Store {
    /// Merkt sich, dass das Konto diesen Inhalt selbst hochgeladen hat.
    ///
    /// Der Inhalt muss vollständig in der Dateiablage liegen, und der Aufrufer
    /// muss ihn dort bis nach diesem Aufruf festhalten.
    pub async fn remember_upload(
        &self,
        account: Id,
        content: FileContent,
        now: WallTime,
    ) -> Result<(), StoreError> {
        let mut transaction = self.write().await?;
        sqlx::query(
            "INSERT INTO uploaded_contents (account, hash, size, uploaded_at)
             VALUES (?, ?, ?, ?)
             ON CONFLICT DO UPDATE SET uploaded_at = excluded.uploaded_at",
        )
        .bind(id_blob(account))
        .bind(content.hash.as_slice())
        .bind(to_sql(content.size))
        .bind(to_sql(now.as_unix_millis()))
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Woher das Konto den Inhalt hat, wenn es ihn jetzt verwenden will.
    pub async fn content_origin(
        &self,
        account: Id,
        content: FileContent,
    ) -> Result<ContentOrigin, StoreError> {
        content_origin(&mut *self.pool.begin().await?, account, content).await
    }

    /// Alle Inhalte, die nicht entfernt werden dürfen: jede Fassung jeder Datei
    /// im Verlauf und alles, was seit `cutoff` jemand hochgeladen hat.
    ///
    /// Was vorher hochgeladen und nie verwendet wurde, lässt sich danach auch
    /// nicht mehr verwenden. Wer etwas anderes als Dateien von Projekten in die
    /// Ablage legt, muss es hier ergänzen.
    pub async fn needed_contents(
        &self,
        cutoff: WallTime,
    ) -> Result<HashSet<ContentHash>, StoreError> {
        // Sperrt vor dem Lesen. Sonst käme eine Datei dazwischen, deren Inhalt
        // gerade noch als hochgeladen galt.
        let mut transaction = self.write().await?;
        sqlx::query("DELETE FROM uploaded_contents WHERE uploaded_at < ?")
            .bind(to_sql(cutoff.as_unix_millis()))
            .execute(&mut *transaction)
            .await?;
        let used: Vec<String> = sqlx::query_scalar(
            "SELECT DISTINCT value FROM changes
             WHERE field = 'file.content' AND typeof(value) = 'text'",
        )
        .fetch_all(&mut *transaction)
        .await?;
        let uploaded = sqlx::query("SELECT * FROM uploaded_contents")
            .fetch_all(&mut *transaction)
            .await?;
        transaction.commit().await?;

        let used = used
            .iter()
            .filter_map(|text| text.parse::<FileContent>().ok());
        let mut needed: HashSet<_> = used
            .map(|content| ContentHash::from_bytes(content.hash))
            .collect();
        for row in &uploaded {
            needed.insert(ContentHash::from_bytes(read_upload(row)?.1.hash));
        }
        Ok(needed)
    }
}

/// Liest eine Zeile aus `uploaded_contents`: das Konto und den Inhalt.
pub(crate) fn read_upload(row: &SqliteRow) -> Result<(Id, FileContent), StoreError> {
    let content = FileContent {
        hash: read_key(row, "hash")?,
        size: from_sql(row.try_get("size")?),
    };
    Ok((read_id(row, "account")?, content))
}

pub(crate) async fn content_origin(
    connection: &mut SqliteConnection,
    account: Id,
    content: FileContent,
) -> Result<ContentOrigin, StoreError> {
    let is_uploaded: bool = sqlx::query_scalar(
        "SELECT EXISTS (
             SELECT 1 FROM uploaded_contents WHERE account = ? AND hash = ? AND size = ?)",
    )
    .bind(id_blob(account))
    .bind(content.hash.as_slice())
    .bind(to_sql(content.size))
    .fetch_one(&mut *connection)
    .await?;
    if is_uploaded {
        return Ok(ContentOrigin::Own);
    }
    let files = sqlx::query(
        "SELECT DISTINCT project, object FROM changes
         WHERE field = 'file.content' AND value = ? AND confirmed = 1",
    )
    .bind(content.to_string())
    .fetch_all(&mut *connection)
    .await?;
    for row in &files {
        let file = ObjectRef {
            project: read_id(row, "project")?,
            object: read_id(row, "object")?,
        };
        if is_shared_with(connection, file, account).await? {
            return Ok(ContentOrigin::Own);
        }
    }
    Ok(if files.is_empty() {
        ContentOrigin::Unknown
    } else {
        ContentOrigin::HiddenFile
    })
}
