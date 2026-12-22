//! Lässt immer nur einen schreiben, in der Reihenfolge der Anfragen.

use std::ops::{Deref, DerefMut};

use sqlx::{Sqlite, SqliteConnection, Transaction};
use tokio::sync::{OwnedMutexGuard, watch};

use crate::Store;

/// Eine Transaktion, die schreiben darf. Ohne [`Write::commit`] gilt nichts
/// davon.
pub struct Write {
    transaction: Transaction<'static, Sqlite>,
    _turn: OwnedMutexGuard<()>,
    saved: watch::Sender<()>,
}

impl Store {
    /// Wartet, bis diese Anfrage an der Reihe ist, und beginnt zu schreiben.
    ///
    /// SQLite sperrt zwar selbst, lässt Wartende aber nicht der Reihe nach dran.
    /// Bei viel Andrang liefe für einen die Wartezeit ab und er bekäme einen
    /// Fehler. Sie gilt so nur noch gegenüber anderen Programmen.
    ///
    /// Gesperrt wird vor dem Lesen. Was die Transaktion liest, kann deshalb
    /// niemand ändern, bevor sie fertig ist.
    pub(crate) async fn write(&self) -> Result<Write, sqlx::Error> {
        let turn = self.writer.clone().lock_owned().await;
        Ok(Write {
            transaction: self.pool.begin_with("BEGIN IMMEDIATE").await?,
            _turn: turn,
            saved: self.saved.clone(),
        })
    }
}

impl Write {
    pub async fn commit(self) -> Result<(), sqlx::Error> {
        self.transaction.commit().await?;
        self.saved.send_replace(());
        Ok(())
    }
}

impl Deref for Write {
    type Target = SqliteConnection;

    fn deref(&self) -> &SqliteConnection {
        &self.transaction
    }
}

impl DerefMut for Write {
    fn deref_mut(&mut self) -> &mut SqliteConnection {
        &mut self.transaction
    }
}
