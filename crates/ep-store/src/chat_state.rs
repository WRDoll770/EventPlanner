use std::str::FromStr;

use ep_core::{ChatState, Id, WallTime};
use sqlx::{Row, SqliteConnection, sqlite::SqliteRow};

use crate::{Store, StoreError, encoding::id_blob};

impl Store {
    /// Was das Konto gelesen und stummgeschaltet hat.
    pub async fn chat_state(&self, account: Id) -> Result<ChatState, StoreError> {
        let mut transaction = self.pool.begin().await?;
        load(&mut transaction, account).await
    }

    /// Führt den Stand eines Geräts mit dem bisherigen zusammen und liefert das
    /// Ergebnis. Zeiten nach `now` zählen als `now`.
    pub async fn merge_chat_state(
        &self,
        account: Id,
        from_device: &ChatState,
        now: WallTime,
    ) -> Result<ChatState, StoreError> {
        let mut transaction = self.write().await?;
        let before = load(&mut transaction, account).await?;
        let mut state = from_device.clone();
        state.limit_to(now);
        state.merge(&before);
        // Ohne Änderung soll auch Server 2 nichts Neues bekommen.
        if state.muted != before.muted {
            sqlx::query("INSERT OR REPLACE INTO chat_mutes (account, state) VALUES (?, ?)")
                .bind(id_blob(account))
                .bind(state.muted.to_string())
                .execute(&mut *transaction)
                .await?;
        }
        if state.read != before.read {
            sqlx::query("INSERT OR REPLACE INTO chat_reads (account, state) VALUES (?, ?)")
                .bind(id_blob(account))
                .bind(state.read.to_string())
                .execute(&mut *transaction)
                .await?;
        }
        transaction.commit().await?;
        Ok(state)
    }
}

async fn load(connection: &mut SqliteConnection, account: Id) -> Result<ChatState, StoreError> {
    let muted = sqlx::query("SELECT state FROM chat_mutes WHERE account = ?")
        .bind(id_blob(account))
        .fetch_optional(&mut *connection)
        .await?;
    let read = sqlx::query("SELECT state FROM chat_reads WHERE account = ?")
        .bind(id_blob(account))
        .fetch_optional(&mut *connection)
        .await?;
    Ok(ChatState {
        read: read
            .as_ref()
            .map(read_state)
            .transpose()?
            .unwrap_or_default(),
        muted: muted
            .as_ref()
            .map(read_state)
            .transpose()?
            .unwrap_or_default(),
    })
}

pub fn read_state<T: FromStr>(row: &SqliteRow) -> Result<T, StoreError> {
    let text: &str = row.try_get("state")?;
    text.parse()
        .map_err(|_| StoreError::DamagedAccount { column: "state" })
}
