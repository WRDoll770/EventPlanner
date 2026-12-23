//! Was der Hauptserver abgelehnt hat, damit es auch auf den Geräten anderer
//! verschwindet.

use ep_core::{ChangeContent, Refusal};
use sqlx::{SqliteConnection, sqlite::SqliteRow};

use crate::{
    Store, StoreError,
    encoding::refusal_code,
    store::find_change,
    sync::{read_key, read_refusal},
};

/// So viele Ablehnungen merkt sich der Server, die ältesten fallen weg. Sonst
/// könnte jemand ohne Rechte die Datenbank mit Einträgen füllen.
const KEPT: i64 = 10_000;

/// Prüfsumme eines Eintrags.
type Digest = [u8; 32];

/// Für den Hauptserver.
impl Store {
    /// Merkt sich Ablehnungen, bevor das Gerät davon erfährt.
    ///
    /// Bestätigt der Server denselben Eintrag später doch, schadet die Zeile nicht:
    /// Geräte entfernen damit nur, was nicht bestätigt ist.
    pub async fn remember_refusals(
        &self,
        refusals: &[(Digest, Refusal)],
    ) -> Result<(), StoreError> {
        let mut transaction = self.write().await?;
        for (entry, refusal) in refusals {
            sqlx::query("INSERT OR IGNORE INTO refusals (entry, reason) VALUES (?, ?)")
                .bind(entry.as_slice())
                .bind(refusal_code(*refusal))
                .execute(&mut *transaction)
                .await?;
        }
        sqlx::query("DELETE FROM refusals WHERE number <= (SELECT max(number) FROM refusals) - ?")
            .bind(KEPT)
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Hat der Server diesen Eintrag abgelehnt?
    pub async fn refusal_of(&self, entry: Digest) -> Result<Option<Refusal>, StoreError> {
        let row = sqlx::query("SELECT * FROM refusals WHERE entry = ?")
            .bind(entry.as_slice())
            .fetch_optional(&mut *self.pool.acquire().await?)
            .await?;
        Ok(row
            .as_ref()
            .map(read_row)
            .transpose()?
            .map(|(_, refusal)| refusal))
    }

    /// Nummer der letzten Ablehnung, ohne eine 0.
    pub async fn last_refusal(&self) -> Result<i64, StoreError> {
        last_refusal(&mut *self.pool.acquire().await?).await
    }

    /// Alle Ablehnungen nach `number` und die Nummer, mit der es beim nächsten Mal
    /// weitergeht.
    pub async fn refusals_after(
        &self,
        number: i64,
    ) -> Result<(Vec<(Digest, Refusal)>, i64), StoreError> {
        let mut transaction = self.pool.begin().await?;
        let rows = sqlx::query("SELECT * FROM refusals WHERE number > ? ORDER BY number")
            .bind(number)
            .fetch_all(&mut *transaction)
            .await?;
        let last = last_refusal(&mut transaction).await?;
        Ok((rows.iter().map(read_row).collect::<Result<_, _>>()?, last))
    }
}

/// Für die Geräte.
impl Store {
    /// Löscht die Änderung eines anderen Geräts, die der Hauptserver abgelehnt
    /// hat. Bestätigtes bleibt.
    ///
    /// Nur für fremde Änderungen. Eigene behält [`Store::refuse`] mit dem Grund,
    /// damit die Person davon erfährt.
    pub async fn remove_refused_foreign(&self, change: &ChangeContent) -> Result<(), StoreError> {
        let mut transaction = self.write().await?;
        if let Some(stored) = find_change(&mut transaction, change).await? {
            sqlx::query("DELETE FROM changes WHERE number = ? AND confirmed = 0")
                .bind(stored.number)
                .execute(&mut *transaction)
                .await?;
        }
        transaction.commit().await?;
        Ok(())
    }
}

async fn last_refusal(connection: &mut SqliteConnection) -> Result<i64, StoreError> {
    let last: Option<i64> = sqlx::query_scalar("SELECT max(number) FROM refusals")
        .fetch_one(connection)
        .await?;
    Ok(last.unwrap_or(0))
}

pub(crate) fn read_row(row: &SqliteRow) -> Result<(Digest, Refusal), StoreError> {
    Ok((read_key(row, "entry")?, read_refusal(row, "refusals")?))
}
