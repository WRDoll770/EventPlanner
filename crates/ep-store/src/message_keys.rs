//! Schlüssel und Umschläge für Direktnachrichten, die ohne Hauptserver über den
//! temporären Server gehen. Den Ablauf beschreibt `docs/TEMPORAERER-SERVER.md`.

use std::time::Duration;

use ep_core::{FileContent, Id, PublicKey, Signature, WallTime};
use sqlx::Row;

use crate::{
    Store, StoreError, TokenHash,
    accounts::{millis, read_id, read_token},
    encoding::id_blob,
    sync::{read_key, to_sql},
};

/// So lange bewahrt der PC Umschläge höchstens auf, wie ein Ausweis gilt.
const KEEP: Duration = Duration::from_secs(14 * 24 * 60 * 60);

/// Womit andere etwas für ein Gerät verschließen, und in welcher Sitzung es das
/// eingetragen hat.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MessageKey {
    pub device: Id,
    pub public_key: PublicKey,
    pub account: Id,
    pub session: TokenHash,
    pub sealing_key: [u8; 32],
}

/// Eine Nachricht oder Löschung, einzeln verschlossen für jedes Gerät.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SealedMessage {
    pub change: Id,
    /// Das Konto, an das sie geht.
    pub to: Id,
    /// Für welches Gerät und mit welchem Inhalt.
    pub parts: Vec<(Id, Vec<u8>)>,
    pub files: Option<SealedFiles>,
}

/// Die verschlüsselten Dateien zu einer Nachricht.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SealedFiles {
    /// Verschlüsselt, so wie sie auf dem PC liegen.
    pub contents: Vec<FileContent>,
    /// Prüfsumme des Eintrags wie in [`crate::WithheldPlace::entry`].
    pub entry: [u8; 32],
}

/// Ein Umschlag für ein Gerät.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Envelope {
    /// In der Reihenfolge, in der sie ankamen.
    pub number: i64,
    pub change: Id,
    pub from_device: Id,
    pub from: Id,
    pub to: Id,
    pub content: Vec<u8>,
}

/// Für den Hauptserver.
impl Store {
    /// So viele Geräte eines Kontos bleiben eingetragen. Ohne Grenze könnte ein einzelnes
    /// Konto die Liste für alle beliebig lang machen.
    pub const MAX_MESSAGE_KEYS: i64 = 32;

    /// Trägt den Schlüssel eines Geräts ein. Eingetragen bleiben die zuletzt gesehenen
    /// Geräte des Kontos. Vorher merkt sich [`Store::remember_app`], dass dieses da war.
    ///
    /// Das geschieht nur etwa stündlich. Sind mehr Geräte in Betrieb, als eingetragen
    /// bleiben, kommt ein verdrängtes deshalb erst danach wieder an die Reihe. Sonst
    /// verdrängten sie sich bei jeder Nachfrage gegenseitig.
    ///
    /// `false`, wenn das Gerät schon zu einem anderen Konto gehört oder die Sitzung
    /// vorbei ist. `true` heißt nicht, dass es eingetragen ist.
    pub async fn remember_message_key(&self, key: &MessageKey) -> Result<bool, StoreError> {
        let select = "SELECT account, token_hash, sealing_key FROM message_keys WHERE device = ?";
        let known = sqlx::query(select)
            .bind(id_blob(key.device))
            .fetch_optional(&mut *self.pool.acquire().await?)
            .await?;
        if let Some(row) = known {
            if read_id(&row, "account")? != key.account {
                return Ok(false);
            }
            // Die App fragt oft nach. Geschrieben wird nur Neues.
            if read_token(&row)? == key.session && read_key(&row, "sealing_key")? == key.sealing_key
            {
                return Ok(true);
            }
        }
        let mut write = self.write().await?;
        let written = sqlx::query(
            "INSERT INTO message_keys (device, public_key, account, token_hash, sealing_key)
             SELECT ?, ?, account, token_hash, ? FROM sessions
             WHERE token_hash = ? AND account = ?
             ON CONFLICT (device) DO UPDATE
             SET token_hash = excluded.token_hash, sealing_key = excluded.sealing_key
             WHERE account = excluded.account",
        )
        .bind(id_blob(key.device))
        .bind(key.public_key.0.as_slice())
        .bind(key.sealing_key.as_slice())
        .bind(key.session.as_slice())
        .bind(id_blob(key.account))
        .execute(&mut *write)
        .await?;
        if written.rows_affected() == 0 {
            return Ok(false);
        }
        // Server 2 bekommt `app_devices` nicht. Was dort fehlt, gilt als am längsten nicht
        // gesehen.
        sqlx::query(
            "DELETE FROM message_keys WHERE account = ?1 AND device NOT IN (
                 SELECT device FROM message_keys LEFT JOIN app_devices ON id = device
                 WHERE message_keys.account = ?1
                 ORDER BY last_seen DESC, device LIMIT ?2
             )",
        )
        .bind(id_blob(key.account))
        .bind(Self::MAX_MESSAGE_KEYS)
        .execute(&mut *write)
        .await?;
        let stays: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM message_keys WHERE device = ?)")
                .bind(id_blob(key.device))
                .fetch_one(&mut *write)
                .await?;
        // Sonst schriebe ein Gerät, das nicht an der Reihe ist, bei jeder Nachfrage.
        if stays {
            write.commit().await?;
        }
        Ok(true)
    }

    /// Alle eingetragenen Schlüssel, deren Sitzung noch gilt.
    pub async fn message_keys(&self, now: WallTime) -> Result<Vec<MessageKey>, StoreError> {
        sqlx::query(
            "SELECT device, public_key, message_keys.account AS account, token_hash, sealing_key
             FROM message_keys JOIN sessions USING (token_hash)
             WHERE expires_at > ?",
        )
        .bind(millis(now))
        .fetch_all(&mut *self.pool.acquire().await?)
        .await?
        .iter()
        .map(|row| {
            Ok(MessageKey {
                device: read_id(row, "device")?,
                public_key: PublicKey(read_key(row, "public_key")?),
                account: read_id(row, "account")?,
                session: read_token(row)?,
                sealing_key: read_key(row, "sealing_key")?,
            })
        })
        .collect()
    }
}

/// Für die Geräte.
impl Store {
    /// Der geheime Schlüssel, mit dem dieses Gerät Umschläge öffnet. Gibt es noch keinen,
    /// wird `new_secret` gespeichert.
    pub async fn own_opening_secret(&self, new_secret: [u8; 32]) -> Result<[u8; 32], StoreError> {
        let select = "SELECT secret FROM message_key";
        // Meistens gibt es ihn schon. Dann muss niemand auf das Schreiben warten.
        if let Some(row) = sqlx::query(select)
            .fetch_optional(&mut *self.pool.acquire().await?)
            .await?
        {
            return read_key(&row, "secret");
        }
        let mut write = self.write().await?;
        sqlx::query("INSERT OR IGNORE INTO message_key (only_row, secret) VALUES (1, ?)")
            .bind(new_secret.as_slice())
            .execute(&mut *write)
            .await?;
        let row = sqlx::query(select).fetch_one(&mut *write).await?;
        let secret = read_key(&row, "secret")?;
        write.commit().await?;
        Ok(secret)
    }

    /// Die gespeicherte Schlüsselliste mit der Unterschrift des Hauptservers. Beides ist
    /// vor jeder Benutzung zu prüfen.
    pub async fn message_key_list(&self) -> Result<Option<(String, Signature)>, StoreError> {
        let row = sqlx::query("SELECT content, signature FROM message_key_list")
            .fetch_optional(&mut *self.pool.acquire().await?)
            .await?;
        row.map(|row| {
            let signature: Vec<u8> = row.try_get("signature")?;
            Ok((row.try_get("content")?, Signature::from_bytes(signature)))
        })
        .transpose()
    }

    pub async fn save_message_key_list(
        &self,
        content: &str,
        signature: &Signature,
    ) -> Result<(), StoreError> {
        let mut write = self.write().await?;
        sqlx::query(
            "INSERT OR REPLACE INTO message_key_list (only_row, content, signature)
             VALUES (1, ?, ?)",
        )
        .bind(content)
        .bind(signature.as_bytes())
        .execute(&mut *write)
        .await?;
        write.commit().await?;
        Ok(())
    }
}

/// Für den PC, der als temporärer Server einspringt.
impl Store {
    /// So viele Umschläge dürfen von einem Gerät warten.
    pub const MAX_ENVELOPES: i64 = 10_000;

    /// Speichert, was ein Gerät verschlossen hat. Liefert je Nachricht, ob alles davon
    /// aufgehoben ist oder schon da war.
    ///
    /// Gerät und Konto des Absenders kommen aus dem geprüften Ausweis.
    pub async fn save_envelopes(
        &self,
        from_device: Id,
        from: Id,
        messages: &[SealedMessage],
        now: WallTime,
    ) -> Result<Vec<bool>, StoreError> {
        let mut write = self.write().await?;
        let mut waiting: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM envelopes WHERE from_device = ? AND content IS NOT NULL",
        )
        .bind(id_blob(from_device))
        .fetch_one(&mut *write)
        .await?;
        let mut results = Vec::with_capacity(messages.len());
        let mut has_new = false;
        for message in messages {
            let count = i64::try_from(message.parts.len()).unwrap_or(i64::MAX);
            if waiting.saturating_add(count) > Self::MAX_ENVELOPES {
                results.push(false);
                continue;
            }
            for (device, content) in &message.parts {
                let written = sqlx::query(
                    "INSERT INTO envelopes
                     (change, from_device, from_account, to_account, device, content, received_at)
                     VALUES (?, ?, ?, ?, ?, ?, ?)
                     ON CONFLICT (change, from_device, device) DO NOTHING",
                )
                .bind(id_blob(message.change))
                .bind(id_blob(from_device))
                .bind(id_blob(from))
                .bind(id_blob(message.to))
                .bind(id_blob(*device))
                .bind(content.as_slice())
                .bind(millis(now))
                .execute(&mut *write)
                .await?;
                if written.rows_affected() > 0 {
                    waiting += 1;
                    has_new = true;
                }
            }
            if let Some(files) = &message.files {
                for content in &files.contents {
                    let written = sqlx::query(
                        "INSERT INTO envelope_contents (change, from_device, hash, size, entry)
                         VALUES (?, ?, ?, ?, ?) ON CONFLICT DO NOTHING",
                    )
                    .bind(id_blob(message.change))
                    .bind(id_blob(from_device))
                    .bind(content.hash.as_slice())
                    .bind(to_sql(content.size))
                    .bind(files.entry.as_slice())
                    .execute(&mut *write)
                    .await?;
                    has_new |= written.rows_affected() > 0;
                }
            }
            results.push(true);
        }
        // Sonst weckt auch eine Wiederholung alle, die auf Neues warten.
        if has_new {
            write.commit().await?;
        }
        Ok(results)
    }

    /// Die nächsten Umschläge für dieses Gerät nach der Nummer `after`.
    pub async fn envelopes_for(
        &self,
        device: Id,
        after: i64,
        limit: u32,
    ) -> Result<Vec<Envelope>, StoreError> {
        sqlx::query(
            "SELECT number, change, from_device, from_account, to_account, content
             FROM envelopes
             WHERE device = ? AND number > ? AND content IS NOT NULL
             ORDER BY number LIMIT ?",
        )
        .bind(id_blob(device))
        .bind(after)
        .bind(limit)
        .fetch_all(&mut *self.pool.acquire().await?)
        .await?
        .iter()
        .map(|row| {
            Ok(Envelope {
                number: row.try_get("number")?,
                change: read_id(row, "change")?,
                from_device: read_id(row, "from_device")?,
                from: read_id(row, "from_account")?,
                to: read_id(row, "to_account")?,
                content: row.try_get("content")?,
            })
        })
        .collect()
    }

    /// Das Gerät hat diese Umschläge. Genannt sind Änderung und absendendes Gerät.
    pub async fn empty_envelopes(
        &self,
        device: Id,
        received: &[(Id, Id)],
    ) -> Result<(), StoreError> {
        let mut write = self.write().await?;
        for (change, from_device) in received {
            sqlx::query(
                "UPDATE envelopes SET content = NULL
                 WHERE device = ? AND change = ? AND from_device = ?",
            )
            .bind(id_blob(device))
            .bind(id_blob(*change))
            .bind(id_blob(*from_device))
            .execute(&mut *write)
            .await?;
        }
        write.commit().await?;
        Ok(())
    }

    /// Löscht, was der PC lange genug aufgehoben hat.
    pub async fn forget_old_envelopes(&self, now: WallTime) -> Result<(), StoreError> {
        let keep = KEEP.as_millis() as u64;
        let oldest = WallTime::from_unix_millis(now.as_unix_millis().saturating_sub(keep));
        let has_old: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM envelopes WHERE received_at <= ?)")
                .bind(millis(oldest))
                .fetch_one(&mut *self.pool.acquire().await?)
                .await?;
        if has_old {
            let mut write = self.write().await?;
            sqlx::query("DELETE FROM envelopes WHERE received_at <= ?")
                .bind(millis(oldest))
                .execute(&mut *write)
                .await?;
            write.commit().await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use ep_core::AccountName;
    use tempfile::TempDir;

    use super::*;
    use crate::LocalLogin;

    const KIM: Id = Id::from_u128(0x10);
    const ALEX: Id = Id::from_u128(0x20);
    const PHONE: Id = Id::from_u128(1);
    const LAPTOP: Id = Id::from_u128(2);

    fn at(millis: u64) -> WallTime {
        WallTime::from_unix_millis(millis)
    }

    async fn store(directory: &TempDir) -> Store {
        Store::open(directory.path().join("test.db")).await.unwrap()
    }

    /// Legt Kim und Alex an und meldet jedes Konto mit seiner Sitzung an.
    async fn sign_in(store: &Store, sessions: &[(Id, TokenHash)]) {
        for (id, name) in [(KIM, "Kim"), (ALEX, "Alex")] {
            let name = AccountName::new(name).unwrap();
            let login = LocalLogin {
                id,
                name: name.clone(),
                password_hash: "Hash".to_owned(),
                is_temporary: false,
            };
            assert!(store.create_local_login(&login).await.unwrap());
            let login = store.local_login(&name).await.unwrap().unwrap();
            for (_, session) in sessions.iter().filter(|(account, _)| *account == id) {
                let started = store.start_session(&login, session, at(0), at(1_000));
                assert!(started.await.unwrap());
            }
        }
    }

    /// Fragt mit dem Gerät `number` nach, wie es der Server tut.
    async fn ask(store: &Store, account: Id, number: u128, now: u64) {
        let device = Id::from_u128(number);
        let public_key = PublicKey([3; 32]);
        let seen = store.remember_app(device, public_key, account, at(now));
        assert!(seen.await.unwrap());
        let key = MessageKey {
            device,
            public_key,
            account,
            session: if account == KIM { [1; 32] } else { [2; 32] },
            sealing_key: [4; 32],
        };
        assert!(store.remember_message_key(&key).await.unwrap());
    }

    async fn listed(store: &Store, account: Id) -> Vec<u128> {
        let keys = store.message_keys(at(0)).await.unwrap();
        let own = keys.iter().filter(|key| key.account == account);
        let mut devices: Vec<_> = own.map(|key| key.device.as_u128()).collect();
        devices.sort_unstable();
        devices
    }

    const HOUR: u64 = 60 * 60 * 1_000;

    #[tokio::test]
    async fn device_not_seen_for_longest_makes_room() {
        let directory = TempDir::new().unwrap();
        let store = store(&directory).await;
        sign_in(&store, &[(KIM, [1; 32]), (ALEX, [2; 32])]).await;
        // Kims Gerät ist älter als alle von Alex.
        ask(&store, KIM, 1_000, 0).await;
        for number in 1..=32 {
            ask(&store, ALEX, number, number as u64).await;
        }
        assert_eq!(listed(&store, ALEX).await, (1..=32).collect::<Vec<_>>());
        // Gerät 1 meldet sich noch einmal. Damit war Gerät 2 am längsten nicht da.
        ask(&store, ALEX, 1, HOUR + 1).await;
        ask(&store, ALEX, 33, HOUR + 2).await;
        let without_2: Vec<_> = (1..=33).filter(|number| *number != 2).collect();
        assert_eq!(listed(&store, ALEX).await, without_2);
        // Meldet sich das verdrängte wieder, muss das nächste weichen.
        ask(&store, ALEX, 2, HOUR + 3).await;
        let without_3: Vec<_> = (1..=33).filter(|number| *number != 3).collect();
        assert_eq!(listed(&store, ALEX).await, without_3);
        assert_eq!(listed(&store, KIM).await, [1_000]);
    }

    #[tokio::test]
    async fn devices_do_not_push_each_other_out_with_every_request() {
        let directory = TempDir::new().unwrap();
        let store = store(&directory).await;
        sign_in(&store, &[(ALEX, [2; 32])]).await;
        let mut before = Vec::new();
        let mut switches = 0;
        // 33 Geräte fragen zwei Stunden lang alle fünf Minuten nach.
        for round in 0..24 {
            for number in 1..=33 {
                ask(&store, ALEX, number, round * HOUR / 12 + number as u64).await;
                let now = listed(&store, ALEX).await;
                if round > 0 && now != before {
                    switches += 1;
                }
                before = now;
            }
        }
        assert_eq!(before.len(), 32);
        // Höchstens ein Wechsel je Gerät und Stunde, nicht 33 in jeder Runde.
        assert!((1..=2 * 33).contains(&switches), "{switches}");
    }

    #[tokio::test]
    async fn keys_without_a_last_visit_make_room_first() {
        let directory = TempDir::new().unwrap();
        let store = store(&directory).await;
        sign_in(&store, &[(ALEX, [2; 32])]).await;
        for number in 1..=32 {
            ask(&store, ALEX, number, number as u64).await;
        }
        // So sieht es auf Server 2 aus, der die Besuche nicht mitbekommt.
        let mut write = store.write().await.unwrap();
        sqlx::query("DELETE FROM app_devices WHERE id = ?")
            .bind(id_blob(Id::from_u128(32)))
            .execute(&mut *write)
            .await
            .unwrap();
        write.commit().await.unwrap();
        ask(&store, ALEX, 33, 33).await;
        let expected: Vec<_> = (1..=33).filter(|number| *number != 32).collect();
        assert_eq!(listed(&store, ALEX).await, expected);
    }

    fn sealed(change: u128, devices: &[Id]) -> SealedMessage {
        SealedMessage {
            change: Id::from_u128(change),
            to: KIM,
            parts: devices.iter().map(|one| (*one, vec![7; 10])).collect(),
            files: None,
        }
    }

    #[tokio::test]
    async fn keys_live_as_long_as_their_session() {
        let directory = TempDir::new().unwrap();
        let store = store(&directory).await;
        let sessions: [TokenHash; 2] = [[1; 32], [2; 32]];
        sign_in(&store, &sessions.map(|session| (ALEX, session))).await;
        let key = |session| MessageKey {
            device: LAPTOP,
            public_key: PublicKey([3; 32]),
            account: ALEX,
            session,
            sealing_key: [4; 32],
        };
        let first = key(sessions[0]);
        assert!(store.remember_message_key(&first).await.unwrap());
        assert!(store.remember_message_key(&first).await.unwrap());
        assert_eq!(
            store.message_keys(at(999)).await.unwrap(),
            std::slice::from_ref(&first)
        );
        assert_eq!(store.message_keys(at(1_000)).await.unwrap(), []);
        // Ein fremdes Konto bekommt das Gerät nicht, eine erfundene Sitzung nichts.
        let stolen = MessageKey {
            account: KIM,
            ..first.clone()
        };
        assert!(!store.remember_message_key(&stolen).await.unwrap());
        let invented = MessageKey {
            device: PHONE,
            ..key([9; 32])
        };
        assert!(!store.remember_message_key(&invented).await.unwrap());

        // Nach einer neuen Anmeldung hängt er an dieser.
        let second = key(sessions[1]);
        assert!(store.remember_message_key(&second).await.unwrap());
        store.end_session(&sessions[0]).await.unwrap();
        assert_eq!(store.message_keys(at(0)).await.unwrap(), [second]);
        store.end_session(&sessions[1]).await.unwrap();
        assert_eq!(store.message_keys(at(0)).await.unwrap(), []);
    }

    #[tokio::test]
    async fn opening_secret_stays_the_same() {
        let directory = TempDir::new().unwrap();
        let store = store(&directory).await;
        assert_eq!(store.own_opening_secret([1; 32]).await.unwrap(), [1; 32]);
        assert_eq!(store.own_opening_secret([2; 32]).await.unwrap(), [1; 32]);
    }

    #[tokio::test]
    async fn envelopes_wait_until_their_device_has_them() {
        let directory = TempDir::new().unwrap();
        let store = store(&directory).await;
        let both = [sealed(1, &[PHONE, LAPTOP]), sealed(2, &[PHONE])];
        let save = async |messages: &[SealedMessage]| {
            let saved = store.save_envelopes(LAPTOP, ALEX, messages, at(5));
            saved.await.unwrap()
        };
        assert_eq!(save(&both).await, [true, true]);
        let waiting = async |after| {
            let found = store.envelopes_for(PHONE, after, 10).await.unwrap();
            let changes = found.iter().map(|one| one.change.as_u128());
            changes.collect::<Vec<_>>()
        };
        assert_eq!(waiting(0).await, [1, 2]);
        let first = store.envelopes_for(PHONE, 0, 1).await.unwrap().remove(0);
        assert_eq!(
            (first.from_device, first.from, first.to),
            (LAPTOP, ALEX, KIM)
        );
        assert_eq!(waiting(first.number).await, [2]);

        store
            .empty_envelopes(PHONE, &[(Id::from_u128(1), LAPTOP)])
            .await
            .unwrap();
        assert_eq!(waiting(0).await, [2]);
        // Noch einmal geschickt kommt er nicht noch einmal an.
        assert_eq!(save(&both).await, [true, true]);
        assert_eq!(waiting(0).await, [2]);
        assert_eq!(store.envelopes_for(LAPTOP, 0, 10).await.unwrap().len(), 1);

        let end = 5 + KEEP.as_millis() as u64;
        store.forget_old_envelopes(at(end - 1)).await.unwrap();
        assert_eq!(waiting(0).await, [2]);
        store.forget_old_envelopes(at(end)).await.unwrap();
        assert_eq!(waiting(0).await, []);
    }

    #[tokio::test]
    async fn one_device_cannot_fill_the_disk() {
        let directory = TempDir::new().unwrap();
        let store = store(&directory).await;
        let many = Store::MAX_ENVELOPES as u128;
        let devices: Vec<_> = (0..many - 1).map(Id::from_u128).collect();
        let messages = [
            sealed(1, &devices),
            sealed(2, &[PHONE, LAPTOP]),
            sealed(3, &[PHONE]),
        ];
        let saved = store.save_envelopes(LAPTOP, ALEX, &messages, at(5)).await;
        assert_eq!(saved.unwrap(), [true, false, true]);
        let of_another = store
            .save_envelopes(PHONE, KIM, &messages[1..], at(5))
            .await;
        assert_eq!(of_another.unwrap(), [true, true]);
    }
}
