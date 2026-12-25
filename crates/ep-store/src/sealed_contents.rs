//! Verschlüsselte Dateien aus Direktnachrichten, solange nur der temporäre Server da ist.
//! Den Ablauf beschreibt `docs/TEMPORAERER-SERVER.md`.

use ep_core::{FileContent, Id};
use sqlx::{Row, SqliteConnection, sqlite::SqliteRow};

use crate::{
    Store, StoreError,
    accounts::read_id,
    encoding::id_blob,
    sync::{from_sql, read_key, to_sql},
};

/// Womit sich eine Datei an einer Direktnachricht öffnen lässt.
#[derive(Clone, PartialEq, Eq)]
pub struct SealedContent {
    pub message: Id,
    /// Mit dieser Änderung entstand die Nachricht.
    pub change: Id,
    pub from_device: Id,
    pub content: FileContent,
    pub secret: [u8; 32],
    /// So liegt sie auf dem PC.
    pub sealed: FileContent,
}

/// Für Verfasser und Empfänger.
impl Store {
    /// Gibt es zu einer Datei schon einen Schlüssel, bleibt er.
    pub async fn save_sealed_contents(&self, new: &[SealedContent]) -> Result<(), StoreError> {
        let mut write = self.write().await?;
        if insert_sealed_contents(&mut write, new).await? {
            write.commit().await?;
        }
        Ok(())
    }

    /// Alles, was dieses Gerät zu den Dateien dieser Nachricht weiß.
    pub async fn sealed_contents(&self, message: Id) -> Result<Vec<SealedContent>, StoreError> {
        sqlx::query("SELECT * FROM sealed_contents WHERE message = ?")
            .bind(id_blob(message))
            .fetch_all(&mut *self.pool.acquire().await?)
            .await?
            .iter()
            .map(|row| {
                Ok(SealedContent {
                    message: read_id(row, "message")?,
                    change: read_id(row, "change")?,
                    from_device: read_id(row, "from_device")?,
                    content: read_content(row, "hash", "size")?,
                    secret: read_key(row, "secret")?,
                    sealed: read_content(row, "sealed_hash", "sealed_size")?,
                })
            })
            .collect()
    }

    /// Vergisst Schlüssel, sobald der Hauptserver über die Nachricht entschieden hat. Danach
    /// kommt ihre Datei von ihm.
    pub async fn forget_decided_sealed_contents(&self) -> Result<(), StoreError> {
        const DECIDED: &str = "change NOT IN (
            SELECT id FROM changes
            WHERE confirmed = 0 AND number NOT IN (SELECT change FROM refused_changes)
        )";
        self.delete_if_any("sealed_contents", DECIDED).await
    }

    async fn delete_if_any(
        &self,
        table: &'static str,
        condition: &'static str,
    ) -> Result<(), StoreError> {
        let exists = format!("SELECT EXISTS (SELECT 1 FROM {table} WHERE {condition})");
        let has_any: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(exists))
            .fetch_one(&mut *self.pool.acquire().await?)
            .await?;
        // Sonst weckt jedes Aufräumen alle, die auf Neues warten.
        if has_any {
            let mut write = self.write().await?;
            let delete = format!("DELETE FROM {table} WHERE {condition}");
            sqlx::query(sqlx::AssertSqlSafe(delete))
                .execute(&mut *write)
                .await?;
            write.commit().await?;
        }
        Ok(())
    }
}

/// Ein Inhalt bleibt, solange es seine Umschläge noch gibt und der Hauptserver die Nachricht
/// nicht hat. Ist die Person am PC nicht beteiligt, sagt ihm das nur die Prüfsumme.
const UNNEEDED: &str = "
    NOT EXISTS (
        SELECT 1 FROM envelopes
        WHERE envelopes.change = envelope_contents.change
        AND envelopes.from_device = envelope_contents.from_device
    )
    OR entry IN (SELECT entry FROM withheld_confirmations WHERE entry IS NOT NULL)
    OR change IN (SELECT id FROM changes WHERE confirmed = 1)";

/// Für den PC, der als temporärer Server einspringt.
impl Store {
    /// Alle verschlüsselten Inhalte zu Umschlägen. Dabei steht, ob sie noch jemand braucht.
    pub async fn envelope_contents(&self) -> Result<Vec<(FileContent, bool)>, StoreError> {
        let select = format!("SELECT hash, size, {UNNEEDED} AS is_unneeded FROM envelope_contents");
        sqlx::query(sqlx::AssertSqlSafe(select))
            .fetch_all(&mut *self.pool.acquire().await?)
            .await?
            .iter()
            .map(|row| {
                let is_unneeded: bool = row.try_get("is_unneeded")?;
                Ok((read_content(row, "hash", "size")?, !is_unneeded))
            })
            .collect()
    }

    /// Vergisst, was laut [`Store::envelope_contents`] niemand mehr braucht.
    pub async fn forget_unneeded_envelope_contents(&self) -> Result<(), StoreError> {
        self.delete_if_any("envelope_contents", UNNEEDED).await
    }

    /// Gehört dieser verschlüsselte Inhalt zu einem Umschlag für `device`, und hat ihn das
    /// Konto des Absenders selbst gebracht?
    pub async fn is_content_for(
        &self,
        device: Id,
        change: Id,
        from_device: Id,
        sealed: FileContent,
    ) -> Result<bool, StoreError> {
        let found = sqlx::query_scalar(
            "SELECT EXISTS (
                 SELECT 1 FROM envelopes
                 JOIN envelope_contents USING (change, from_device)
                 JOIN brought_contents ON account = from_account
                     AND brought_contents.hash = envelope_contents.hash
                     AND brought_contents.size = envelope_contents.size
                 WHERE device = ? AND change = ? AND from_device = ?
                 AND envelope_contents.hash = ? AND envelope_contents.size = ?
             )",
        )
        .bind(id_blob(device))
        .bind(id_blob(change))
        .bind(id_blob(from_device))
        .bind(sealed.hash.as_slice())
        .bind(to_sql(sealed.size));
        Ok(found.fetch_one(&mut *self.pool.acquire().await?).await?)
    }
}

/// Liefert, ob etwas Neues dabei war.
pub async fn insert_sealed_contents(
    connection: &mut SqliteConnection,
    new: &[SealedContent],
) -> Result<bool, StoreError> {
    let mut has_new = false;
    for one in new {
        let written = sqlx::query(
            "INSERT INTO sealed_contents
             (message, hash, size, change, from_device, secret, sealed_hash, sealed_size)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?) ON CONFLICT DO NOTHING",
        )
        .bind(id_blob(one.message))
        .bind(one.content.hash.as_slice())
        .bind(to_sql(one.content.size))
        .bind(id_blob(one.change))
        .bind(id_blob(one.from_device))
        .bind(one.secret.as_slice())
        .bind(one.sealed.hash.as_slice())
        .bind(to_sql(one.sealed.size))
        .execute(&mut *connection)
        .await?;
        has_new |= written.rows_affected() > 0;
    }
    Ok(has_new)
}

fn read_content(
    row: &SqliteRow,
    hash: &'static str,
    size: &'static str,
) -> Result<FileContent, StoreError> {
    Ok(FileContent {
        hash: read_key(row, hash)?,
        size: from_sql(row.try_get(size)?),
    })
}

#[cfg(test)]
mod tests {
    use ep_core::{Change, ChangeContent, ChatMessage, ChatTarget, Timestamp, WallTime};
    use tempfile::TempDir;

    use super::*;
    use crate::{Delivery, SealedFiles, SealedMessage};

    const KIM: Id = Id::from_u128(0x10);
    const ALEX: Id = Id::from_u128(0x20);
    const LAPTOP: Id = Id::from_u128(1);
    const PHONE: Id = Id::from_u128(2);
    const START: WallTime = WallTime::from_unix_millis(1_000);

    fn content(number: u8) -> FileContent {
        FileContent {
            hash: [number; 32],
            size: number.into(),
        }
    }

    async fn store(directory: &TempDir) -> Store {
        Store::open(directory.path().join("test.db")).await.unwrap()
    }

    /// Kims Laptop schickt etwas mit `file` an Alex' Handy.
    async fn seal(store: &Store, change: u128, file: FileContent) {
        let message = SealedMessage {
            change: Id::from_u128(change),
            to: ALEX,
            parts: vec![(PHONE, vec![9])],
            files: Some(SealedFiles {
                contents: vec![file],
                entry: [change as u8; 32],
            }),
        };
        let saved = store.save_envelopes(LAPTOP, KIM, &[message], START).await;
        assert_eq!(saved.unwrap(), [true]);
    }

    fn message(change: u128) -> Change {
        let action = ChatMessage::create(ChatTarget::Person(ALEX), "Hallo", &[]).unwrap();
        Change {
            content: ChangeContent {
                timestamp: Timestamp::from_parts(START, 0, LAPTOP),
                id: Id::from_u128(change),
                author: KIM,
                object: ChatMessage::object(Id::from_u128(100 + change)),
                action,
                seen: [].into(),
                seen_decisions: [].into(),
            },
            signature: None,
        }
    }

    #[tokio::test]
    async fn only_devices_with_an_envelope_get_what_the_sender_brought() {
        let directory = TempDir::new().unwrap();
        let store = store(&directory).await;
        let (file, other) = (content(5), content(6));
        seal(&store, 1, file).await;
        seal(&store, 2, other).await;
        let is_for = async |device, change, from_device, file| {
            let change = Id::from_u128(change);
            let found = store.is_content_for(device, change, from_device, file);
            found.await.unwrap()
        };
        assert!(!is_for(PHONE, 1, LAPTOP, file).await, "noch nicht da");
        store.remember_brought(ALEX, file).await.unwrap();
        assert!(!is_for(PHONE, 1, LAPTOP, file).await, "von jemand anderem");
        store.remember_brought(KIM, file).await.unwrap();
        assert!(is_for(PHONE, 1, LAPTOP, file).await);
        assert!(!is_for(LAPTOP, 1, LAPTOP, file).await);
        assert!(!is_for(PHONE, 1, PHONE, file).await);
        assert!(!is_for(PHONE, 2, LAPTOP, file).await);
        assert!(!is_for(PHONE, 1, LAPTOP, other).await);
        // Den Umschlag hat das Gerät längst, die Datei holt es erst danach.
        let received = [(Id::from_u128(1), LAPTOP)];
        store.empty_envelopes(PHONE, &received).await.unwrap();
        assert!(is_for(PHONE, 1, LAPTOP, file).await);
    }

    #[tokio::test]
    async fn contents_go_with_their_envelopes_or_once_the_main_server_has_them() {
        let directory = TempDir::new().unwrap();
        let store = store(&directory).await;
        for number in 1..=3 {
            seal(&store, number, content(number as u8)).await;
        }
        let needed = async || {
            store.forget_unneeded_envelope_contents().await.unwrap();
            let contents = store.envelope_contents().await.unwrap();
            assert!(contents.iter().all(|(_, is_needed)| *is_needed));
            contents.len()
        };
        assert_eq!(needed().await, 3);
        // Von der ersten erfährt der PC nur die Prüfsumme, die zweite kennt seine Person.
        let mut write = store.write().await.unwrap();
        sqlx::query(
            "INSERT INTO withheld_confirmations (number, promotions, revision, signature, entry)
             VALUES (1, 0, 0, x'00', ?)",
        )
        .bind([1_u8; 32].as_slice())
        .execute(&mut *write)
        .await
        .unwrap();
        write.commit().await.unwrap();
        let contents = store.envelope_contents().await.unwrap();
        assert!(contents.contains(&(content(1), false)));
        assert_eq!(needed().await, 2);
        let known = [message(2)];
        store.save(&known, Delivery::Confirmed).await.unwrap();
        assert_eq!(needed().await, 1);
        let later = WallTime::from_unix_millis(u64::MAX / 2);
        store.forget_old_envelopes(later).await.unwrap();
        assert_eq!(needed().await, 0);
    }

    #[tokio::test]
    async fn keys_stay_until_the_main_server_has_decided() {
        let directory = TempDir::new().unwrap();
        let store = store(&directory).await;
        let key = |secret| SealedContent {
            message: Id::from_u128(101),
            change: Id::from_u128(1),
            from_device: LAPTOP,
            content: content(5),
            secret: [secret; 32],
            sealed: content(6),
        };
        store.save(&[message(1)], Delivery::Pending).await.unwrap();
        store.save_sealed_contents(&[key(1)]).await.unwrap();
        store.save_sealed_contents(&[key(2)]).await.unwrap();
        store.forget_decided_sealed_contents().await.unwrap();
        let known = store.sealed_contents(Id::from_u128(101)).await.unwrap();
        assert!(known == [key(1)]);
        let mut write = store.write().await.unwrap();
        let confirm = sqlx::query("UPDATE changes SET confirmed = 1");
        confirm.execute(&mut *write).await.unwrap();
        write.commit().await.unwrap();
        store.forget_decided_sealed_contents().await.unwrap();
        let known = store.sealed_contents(Id::from_u128(101)).await.unwrap();
        assert!(known.is_empty());
    }
}
