//! Neue Dateiinhalte auf diesem Gerät, die der Hauptserver noch nicht hat.

use std::collections::BTreeSet;

use ep_core::FileContent;
use sqlx::SqliteConnection;

use crate::{
    Store, StoreError,
    encoding::StoredRow,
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
