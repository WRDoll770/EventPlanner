use crate::{Store, StoreError};

impl Store {
    /// Die Adresse dieses Servers im lokalen Netz, falls eine eingetragen ist.
    pub async fn local_address(&self) -> Result<Option<String>, StoreError> {
        Ok(sqlx::query_scalar("SELECT address FROM local_address")
            .fetch_optional(&mut *self.pool.acquire().await?)
            .await?)
    }

    /// Ersetzt die Adresse. `None` entfernt sie. Prüfen muss sie der Aufrufer.
    pub async fn set_local_address(&self, address: Option<&str>) -> Result<(), StoreError> {
        let mut transaction = self.write().await?;
        match address {
            Some(address) => sqlx::query(
                "INSERT INTO local_address (only_row, address) VALUES (1, ?)
                 ON CONFLICT (only_row) DO UPDATE SET address = excluded.address",
            )
            .bind(address),
            None => sqlx::query("DELETE FROM local_address"),
        }
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(())
    }
}
