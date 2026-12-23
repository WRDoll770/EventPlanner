//! Die Serverlisten. Hauptserver und Geräte speichern sie gleich.

use ep_core::{MainServer, PublicKey, ServerList, Signature, SignedServerList, Term};
use sqlx::{Row, SqliteConnection, sqlite::SqliteRow};

use crate::{
    Store, StoreError,
    accounts::read_setup,
    server_copy::read_revision,
    sync::{last_number, read_key},
};

impl Store {
    /// Die geltende Serverliste. `None`, solange dieser Server keinen zweiten
    /// Hauptserver kennt.
    pub async fn server_list(&self) -> Result<Option<ServerList>, StoreError> {
        let row = sqlx::query(
            "SELECT * FROM server_lists ORDER BY promotions DESC, revision DESC LIMIT 1",
        )
        .fetch_optional(&mut *self.pool.acquire().await?)
        .await?;
        row.map(|row| Ok(read_list(&row)?.list)).transpose()
    }

    /// Alle Serverlisten, die älteste zuerst.
    pub async fn server_lists(&self) -> Result<Vec<SignedServerList>, StoreError> {
        sqlx::query("SELECT * FROM server_lists ORDER BY promotions, revision")
            .fetch_all(&mut *self.pool.acquire().await?)
            .await?
            .iter()
            .map(read_list)
            .collect()
    }

    /// Fügt neuere Listen hinzu. Die Unterschriften müssen geprüft sein.
    ///
    /// `known` ist die Nummer, auf der die neuen Listen aufbauen. Gilt
    /// inzwischen eine andere, passiert nichts und es kommt `false`.
    pub async fn add_server_lists(
        &self,
        known: Option<Term>,
        lists: &[SignedServerList],
    ) -> Result<bool, StoreError> {
        let mut transaction = self.write().await?;
        if newest_term(&mut transaction).await? != known {
            return Ok(false);
        }
        insert_lists(&mut transaction, lists).await?;
        transaction.commit().await?;
        Ok(true)
    }

    /// Übergibt die Rolle von Server 1 mit der Liste `new`, die auf `known`
    /// aufbaut.
    ///
    /// Server 2 muss alles haben: die Bestätigungen bis `stored` und die Konten mit
    /// dem Stand `rows`. Ist hier etwas dazugekommen, passiert nichts und es kommt
    /// `false`. Nach dem Wechsel nimmt [`Store::accept`] mit der alten Nummer
    /// nichts mehr an. Dazwischen kann nichts verloren gehen.
    pub async fn hand_over(
        &self,
        known: Term,
        stored: u64,
        rows: i64,
        new: &SignedServerList,
    ) -> Result<bool, StoreError> {
        let mut transaction = self.write().await?;
        if newest_term(&mut transaction).await? != Some(known)
            || last_number(&mut transaction).await? != stored
            || read_revision(&mut transaction).await? != rows
        {
            return Ok(false);
        }
        insert_lists(&mut transaction, std::slice::from_ref(new)).await?;
        transaction.commit().await?;
        Ok(true)
    }

    /// Macht diesen Server zu Server 2 mit den Listen von Server 1.
    ///
    /// Geht nur, solange es hier noch keinen Admin gibt, sonst kommt `false`.
    /// Bis dahin darf ein neuer Versuch die Listen eines abgebrochenen ersetzen.
    /// Danach ist die eigene Einrichtung geschlossen.
    pub async fn become_second(&self, lists: &[SignedServerList]) -> Result<bool, StoreError> {
        let mut transaction = self.write().await?;
        if read_setup(&mut transaction).await?.local_admin().is_some() {
            return Ok(false);
        }
        sqlx::query("DELETE FROM server_lists")
            .execute(&mut *transaction)
            .await?;
        insert_lists(&mut transaction, lists).await?;
        transaction.commit().await?;
        Ok(true)
    }
}

/// Die Nummer der geltenden Serverliste.
pub async fn newest_term(connection: &mut SqliteConnection) -> Result<Option<Term>, StoreError> {
    let row = sqlx::query(
        "SELECT promotions, revision FROM server_lists
         ORDER BY promotions DESC, revision DESC LIMIT 1",
    )
    .fetch_optional(connection)
    .await?;
    row.map(|row| {
        Ok(Term {
            promotions: row.try_get("promotions")?,
            revision: row.try_get("revision")?,
        })
    })
    .transpose()
}

/// Gehört dieser Server schon zu einem anderen?
pub async fn has_server_list(connection: &mut SqliteConnection) -> Result<bool, StoreError> {
    Ok(
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM server_lists)")
            .fetch_one(connection)
            .await?,
    )
}

async fn insert_lists(
    connection: &mut SqliteConnection,
    lists: &[SignedServerList],
) -> Result<(), StoreError> {
    for signed in lists {
        let list = &signed.list;
        let second = list.second();
        sqlx::query(
            "INSERT INTO server_lists
                 (promotions, revision, first_key, first_address, second_key, second_address,
                  signer, signature)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(list.term().promotions)
        .bind(list.term().revision)
        .bind(list.first().key.0.as_slice())
        .bind(&list.first().address)
        .bind(second.map(|server| server.key.0.as_slice()))
        .bind(second.map(|server| server.address.as_str()))
        .bind(signed.signer.0.as_slice())
        .bind(signed.signature.as_bytes())
        .execute(&mut *connection)
        .await?;
    }
    Ok(())
}

fn read_list(row: &SqliteRow) -> Result<SignedServerList, StoreError> {
    let key = |column| Ok::<_, StoreError>(PublicKey(read_key(row, column)?));
    let second = match row.try_get::<Option<String>, _>("second_address")? {
        Some(address) => Some(MainServer {
            key: key("second_key")?,
            address,
        }),
        None => None,
    };
    let term = Term {
        promotions: row.try_get("promotions")?,
        revision: row.try_get("revision")?,
    };
    let first = MainServer {
        key: key("first_key")?,
        address: row.try_get("first_address")?,
    };
    Ok(SignedServerList {
        list: ServerList::from_parts(term, first, second).map_err(|_| StoreError::DamagedKey {
            column: "second_key",
        })?,
        signer: key("signer")?,
        signature: Signature::from_bytes(row.try_get::<Vec<u8>, _>("signature")?),
    })
}
