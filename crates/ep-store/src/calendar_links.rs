//! Persönliche Links zum Abonnieren des Kalenders, auf dem Hauptserver.

use ep_core::{Id, WallTime};

use crate::{
    AppPasswordOwner, Store, StoreError, TokenHash,
    accounts::millis,
    app_passwords::{owner_query, read_owner},
    encoding::id_blob,
};

impl Store {
    /// Legt den Link eines Kontos an. Einen vorhandenen ersetzt er, der gilt dann
    /// nicht mehr.
    pub async fn set_calendar_link(
        &self,
        account: Id,
        token: &TokenHash,
        created_at: WallTime,
    ) -> Result<(), StoreError> {
        let mut write = self.write().await?;
        sqlx::query(
            "INSERT INTO calendar_links (account, token_hash, created_at) VALUES (?, ?, ?)
             ON CONFLICT (account) DO UPDATE
             SET token_hash = excluded.token_hash, created_at = excluded.created_at",
        )
        .bind(id_blob(account))
        .bind(token.as_slice())
        .bind(millis(created_at))
        .execute(&mut *write)
        .await?;
        write.commit().await?;
        Ok(())
    }

    /// Seit wann es den Link des Kontos gibt. `None`, wenn es keinen hat.
    pub async fn calendar_link(&self, account: Id) -> Result<Option<WallTime>, StoreError> {
        let created_at: Option<i64> =
            sqlx::query_scalar("SELECT created_at FROM calendar_links WHERE account = ?")
                .bind(id_blob(account))
                .fetch_optional(&mut *self.pool.acquire().await?)
                .await?;
        Ok(created_at.map(|millis| WallTime::from_unix_millis(millis.unsigned_abs())))
    }

    /// Schaltet den Link des Kontos ab, falls es einen hat.
    pub async fn remove_calendar_link(&self, account: Id) -> Result<(), StoreError> {
        let mut write = self.write().await?;
        sqlx::query("DELETE FROM calendar_links WHERE account = ?")
            .bind(id_blob(account))
            .execute(&mut *write)
            .await?;
        write.commit().await?;
        Ok(())
    }

    /// Wem der Link gehört. Es gelten dieselben Regeln wie bei
    /// [`Store::app_password_owner`].
    pub async fn calendar_link_owner(
        &self,
        token: &TokenHash,
        confirmed_after: WallTime,
    ) -> Result<Option<AppPasswordOwner>, StoreError> {
        let row = sqlx::query(owner_query!("calendar_links", "token_hash", "token_hash"))
            .bind(token.as_slice())
            .bind(millis(confirmed_after))
            .fetch_optional(&mut *self.pool.acquire().await?)
            .await?;
        row.as_ref().map(read_owner).transpose()
    }
}
