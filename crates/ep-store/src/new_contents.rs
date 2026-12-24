//! Neue Dateiinhalte auf diesem Gerät, die der Hauptserver noch nicht hat.

use std::collections::BTreeSet;

use ep_core::{FileContent, Id};
use sqlx::SqliteConnection;

use crate::{
    Store, StoreError,
    accounts::read_id,
    encoding::{StoredRow, id_blob},
    sync::{from_sql, to_sql},
};

impl Store {
    /// Der Hauptserver braucht diesen Inhalt noch. Das muss hier stehen, bevor die Datei in
    /// den Verlauf kommt.
    pub async fn add_new_content(&self, content: FileContent) -> Result<(), StoreError> {
        let mut transaction = self.write().await?;
        sqlx::query("INSERT INTO new_contents (hash, size) VALUES (?, ?) ON CONFLICT DO NOTHING")
            .bind(content.hash.as_slice())
            .bind(to_sql(content.size))
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Ab jetzt gehen die Einträge zu diesem Inhalt an den Hauptserver.
    pub async fn remove_new_content(&self, content: FileContent) -> Result<(), StoreError> {
        let mut transaction = self.write().await?;
        sqlx::query("DELETE FROM new_contents WHERE hash = ? AND size = ?")
            .bind(content.hash.as_slice())
            .bind(to_sql(content.size))
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Dieses Konto hat den Inhalt wirklich und darf ihn am temporären Server verwenden.
    pub async fn remember_brought(
        &self,
        account: Id,
        content: FileContent,
    ) -> Result<(), StoreError> {
        let mut transaction = self.write().await?;
        sqlx::query(
            "INSERT INTO brought_contents (account, hash, size) VALUES (?, ?, ?)
             ON CONFLICT DO NOTHING",
        )
        .bind(id_blob(account))
        .bind(content.hash.as_slice())
        .bind(to_sql(content.size))
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Alle Konten, für die [`Store::remember_brought`] das festgehalten hat.
    pub async fn brought_by(&self, content: FileContent) -> Result<BTreeSet<Id>, StoreError> {
        let rows = sqlx::query("SELECT account FROM brought_contents WHERE hash = ? AND size = ?")
            .bind(content.hash.as_slice())
            .bind(to_sql(content.size))
            .fetch_all(&mut *self.pool.acquire().await?)
            .await?;
        rows.iter().map(|row| read_id(row, "account")).collect()
    }

    /// Dieses Gerät nimmt gleich als temporärer Server auch an, was seine Person nicht sehen
    /// darf. Das muss hier stehen, bevor die erste Änderung kommt.
    pub async fn start_collecting(&self) -> Result<(), StoreError> {
        let mut transaction = self.write().await?;
        sqlx::query("INSERT INTO collected_changes (only_row) VALUES (1) ON CONFLICT DO NOTHING")
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Vergisst [`Store::start_collecting`], wenn alles Unbestätigte von `author` ist. Sonst
    /// ändert sich nichts.
    pub async fn finish_collecting(&self, author: Id) -> Result<(), StoreError> {
        let mut transaction = self.write().await?;
        sqlx::query(
            "DELETE FROM collected_changes WHERE NOT EXISTS \
             (SELECT 1 FROM changes WHERE confirmed = 0 AND author <> ?)",
        )
        .bind(id_blob(author))
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Kann hier Unbestätigtes liegen, das nur für andere bestimmt ist?
    pub async fn has_collected(&self) -> Result<bool, StoreError> {
        let has_row = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM collected_changes)");
        Ok(has_row.fetch_one(&mut *self.pool.acquire().await?).await?)
    }

    pub async fn new_contents(&self) -> Result<BTreeSet<FileContent>, StoreError> {
        load_new_contents(&mut *self.pool.acquire().await?).await
    }
}

pub async fn load_new_contents(
    connection: &mut SqliteConnection,
) -> Result<BTreeSet<FileContent>, StoreError> {
    let rows = sqlx::query("SELECT rowid AS number, * FROM new_contents")
        .fetch_all(connection)
        .await?;
    rows.iter()
        .map(|row| {
            let row = StoredRow::new(row, "new_contents")?;
            Ok(FileContent {
                hash: row.parse("hash", |bytes: &[u8]| bytes.try_into().ok())?,
                size: from_sql(row.get("size")?),
            })
        })
        .collect()
}
