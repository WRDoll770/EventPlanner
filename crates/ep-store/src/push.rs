use ep_core::WallTime;
use sqlx::Row;

use crate::{
    Store, StoreError, TokenHash,
    accounts::{millis, read_token},
};

/// Wie es mit Benachrichtigungen bei geschlossener Website für eine Anmeldung steht.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PushState {
    /// Lässt der Server sie überhaupt zu?
    pub allowed: bool,
    /// Die eingetragene Adresse beim Push-Dienst.
    pub endpoint: Option<String>,
}

impl Store {
    pub async fn push_state(&self, session: &TokenHash) -> Result<PushState, StoreError> {
        let row = sqlx::query(
            "SELECT COALESCE((SELECT allowed FROM push_settings), 1) AS allowed,
                    (SELECT endpoint FROM push_subscriptions WHERE token_hash = ?) AS endpoint",
        )
        .bind(session.as_slice())
        .fetch_one(&mut *self.pool.acquire().await?)
        .await?;
        Ok(PushState {
            allowed: row.try_get("allowed")?,
            endpoint: row.try_get("endpoint")?,
        })
    }

    /// Der geheime Schlüssel, mit dem sich der Server beim Push-Dienst ausweist.
    pub async fn push_secret(&self) -> Result<Option<Vec<u8>>, StoreError> {
        Ok(sqlx::query_scalar("SELECT secret FROM push_settings")
            .fetch_optional(&mut *self.pool.acquire().await?)
            .await?
            .flatten())
    }

    /// Speichert den Schlüssel, falls es noch keinen gibt, und liefert den, der gilt.
    pub async fn own_push_secret(&self, new: &[u8]) -> Result<Vec<u8>, StoreError> {
        let mut transaction = self.write().await?;
        sqlx::query(
            "INSERT INTO push_settings (only_row, secret) VALUES (1, ?)
             ON CONFLICT DO UPDATE SET secret = excluded.secret WHERE secret IS NULL",
        )
        .bind(new)
        .execute(&mut *transaction)
        .await?;
        let secret = sqlx::query_scalar("SELECT secret FROM push_settings")
            .fetch_one(&mut *transaction)
            .await?;
        transaction.commit().await?;
        Ok(secret)
    }

    /// Trägt den Browser dieser Anmeldung ein. Prüfen muss die Adresse der Aufrufer.
    ///
    /// `false`, wenn ein Admin es abgeschaltet hat oder die Anmeldung nicht mehr
    /// besteht.
    pub async fn subscribe_to_push(
        &self,
        session: &TokenHash,
        endpoint: &str,
    ) -> Result<bool, StoreError> {
        let mut transaction = self.write().await?;
        // Meldet sich im selben Browser jemand anderes an, gilt nur noch das.
        sqlx::query("DELETE FROM push_subscriptions WHERE token_hash = ? OR endpoint = ?")
            .bind(session.as_slice())
            .bind(endpoint)
            .execute(&mut *transaction)
            .await?;
        let inserted = sqlx::query(
            "INSERT INTO push_subscriptions (token_hash, endpoint)
             SELECT token_hash, ? FROM sessions
             WHERE token_hash = ? AND COALESCE((SELECT allowed FROM push_settings), 1)",
        )
        .bind(endpoint)
        .bind(session.as_slice())
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(inserted.rows_affected() > 0)
    }

    pub async fn unsubscribe_from_push(&self, session: &TokenHash) -> Result<(), StoreError> {
        let mut transaction = self.write().await?;
        sqlx::query("DELETE FROM push_subscriptions WHERE token_hash = ?")
            .bind(session.as_slice())
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Entfernt eine Adresse, die der Push-Dienst nicht mehr kennt.
    pub async fn forget_push_endpoint(&self, endpoint: &str) -> Result<(), StoreError> {
        let mut transaction = self.write().await?;
        sqlx::query("DELETE FROM push_subscriptions WHERE endpoint = ?")
            .bind(endpoint)
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Beim Abschalten verschwinden alle Adressen. Wer es später wieder will, muss es
    /// selbst neu einschalten.
    pub async fn allow_push(&self, allowed: bool) -> Result<(), StoreError> {
        let mut transaction = self.write().await?;
        sqlx::query(
            "INSERT INTO push_settings (only_row, allowed) VALUES (1, ?)
             ON CONFLICT DO UPDATE SET allowed = excluded.allowed",
        )
        .bind(allowed)
        .execute(&mut *transaction)
        .await?;
        if !allowed {
            sqlx::query("DELETE FROM push_subscriptions")
                .execute(&mut *transaction)
                .await?;
        }
        transaction.commit().await?;
        Ok(())
    }

    /// Alle eingetragenen Browser, deren Anmeldung noch gilt, mit ihrer Adresse.
    pub async fn push_subscriptions(
        &self,
        now: WallTime,
    ) -> Result<Vec<(TokenHash, String)>, StoreError> {
        sqlx::query(
            "SELECT token_hash, endpoint
             FROM push_subscriptions JOIN sessions USING (token_hash)
             WHERE expires_at > ? AND COALESCE((SELECT allowed FROM push_settings), 1)",
        )
        .bind(millis(now))
        .fetch_all(&mut *self.pool.acquire().await?)
        .await?
        .iter()
        .map(|row| Ok((read_token(row)?, row.try_get("endpoint")?)))
        .collect()
    }
}
