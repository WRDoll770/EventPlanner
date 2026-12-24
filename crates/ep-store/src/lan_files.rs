//! Kennungen und Schlüssel der Dateiinhalte für den temporären Server. Den Ablauf
//! beschreibt `docs/TEMPORAERER-SERVER.md`.

use std::{fmt, time::Duration};

use ep_core::{FileContent, Id, WallTime};
use sqlx::Row;

use crate::{
    Store, StoreError,
    accounts::read_id,
    encoding::id_blob,
    sync::{from_sql, read_key, to_sql},
};

/// Ändert sich am Bericht nichts, genügt sein Zeitpunkt auf so viel genau.
const REPORT_EVERY: Duration = Duration::from_secs(60);

/// Was ein PC an Dateien bereithält, wie er es selbst gemeldet hat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LanFilesReport {
    pub device: Id,
    pub files: u64,
    pub size: u64,
    pub missing_files: u64,
    pub missing_size: u64,
    pub is_disk_full: bool,
    pub reported_at: WallTime,
}

/// Daraus entstehen Kennung und Schlüssel jedes Inhalts.
///
/// So braucht der Server keine Liste, die er bei jeder Änderung nachführt, und auf beiden
/// Hauptservern kommt dasselbe heraus. Ohne diesen Wert sagt eine Kennung nichts über den
/// Inhalt, auch nicht, wenn man ihn kennt.
#[derive(Clone, PartialEq, Eq)]
pub struct LanSecret([u8; 32]);

impl fmt::Debug for LanSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("LanSecret(…)")
    }
}

impl LanSecret {
    /// Unter dieser Kennung kennt der PC den Inhalt.
    pub fn id(&self, content: FileContent) -> Id {
        let derived = self.derive(b"id", content);
        let (start, _) = derived.split_first_chunk().expect("es sind 32 Bytes");
        Id::from_u128(u128::from_be_bytes(*start))
    }

    /// Damit ist genau dieser Inhalt verschlüsselt und sonst nichts.
    pub fn key(&self, content: FileContent) -> [u8; 32] {
        self.derive(b"key", content)
    }

    fn derive(&self, purpose: &[u8], content: FileContent) -> [u8; 32] {
        let mut hasher = blake3::Hasher::new_keyed(&self.0);
        // Die festen Längen dahinter trennen beide Zwecke eindeutig.
        hasher.update(&content.hash);
        hasher.update(&content.size.to_be_bytes());
        hasher.update(purpose);
        hasher.finalize().into()
    }
}

impl Store {
    /// `None`, solange noch keiner entstanden ist.
    pub async fn known_lan_secret(&self) -> Result<Option<LanSecret>, StoreError> {
        let row = sqlx::query("SELECT secret FROM lan_files_secret")
            .fetch_optional(&mut *self.pool.acquire().await?)
            .await?;
        row.map(|row| Ok(LanSecret(read_key(&row, "secret")?)))
            .transpose()
    }

    /// Gibt es noch keinen, wird `new_secret` gespeichert. Rufen mehrere das
    /// gleichzeitig auf, bekommen alle denselben.
    pub async fn lan_secret(&self, new_secret: [u8; 32]) -> Result<LanSecret, StoreError> {
        if let Some(known) = self.known_lan_secret().await? {
            return Ok(known);
        }
        let mut write = self.write().await?;
        sqlx::query("INSERT OR IGNORE INTO lan_files_secret (only_row, secret) VALUES (1, ?)")
            .bind(new_secret.as_slice())
            .execute(&mut *write)
            .await?;
        let row = sqlx::query("SELECT secret FROM lan_files_secret")
            .fetch_one(&mut *write)
            .await?;
        let secret = read_key(&row, "secret")?;
        write.commit().await?;
        Ok(LanSecret(secret))
    }

    /// Der letzte Bericht. Er kann von einem PC stammen, der nicht mehr festgelegt ist.
    pub async fn lan_files_report(&self) -> Result<Option<LanFilesReport>, StoreError> {
        let row = sqlx::query("SELECT * FROM lan_files_report")
            .fetch_optional(&mut *self.pool.acquire().await?)
            .await?;
        row.map(|row| {
            let number = |column| row.try_get(column).map(from_sql);
            Ok(LanFilesReport {
                device: read_id(&row, "device")?,
                files: number("files")?,
                size: number("size")?,
                missing_files: number("missing_files")?,
                missing_size: number("missing_size")?,
                is_disk_full: row.try_get("is_disk_full")?,
                reported_at: WallTime::from_unix_millis(number("reported_at")?),
            })
        })
        .transpose()
    }

    /// Ersetzt den letzten Bericht.
    pub async fn save_lan_files_report(&self, new: &LanFilesReport) -> Result<(), StoreError> {
        let is_known = self.lan_files_report().await?.is_some_and(|known| {
            let passed = new.reported_at.as_unix_millis();
            let passed = passed.abs_diff(known.reported_at.as_unix_millis());
            let reported_at = new.reported_at;
            LanFilesReport {
                reported_at,
                ..known
            } == *new
                && u128::from(passed) < REPORT_EVERY.as_millis()
        });
        if is_known {
            return Ok(());
        }
        let mut write = self.write().await?;
        sqlx::query(
            "INSERT OR REPLACE INTO lan_files_report
                 (only_row, device, files, size, missing_files, missing_size, is_disk_full,
                  reported_at)
             VALUES (1, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(id_blob(new.device))
        .bind(to_sql(new.files))
        .bind(to_sql(new.size))
        .bind(to_sql(new.missing_files))
        .bind(to_sql(new.missing_size))
        .bind(new.is_disk_full)
        .bind(to_sql(new.reported_at.as_unix_millis()))
        .execute(&mut *write)
        .await?;
        write.commit().await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use tempfile::TempDir;

    use super::*;

    #[test]
    fn every_content_gets_its_own_id_and_key() {
        let mut ids = BTreeSet::new();
        let mut keys = BTreeSet::new();
        for secret in [[1; 32], [2; 32]].map(LanSecret) {
            for (hash, size) in [([3; 32], 7), ([4; 32], 7), ([3; 32], 8)] {
                let content = FileContent { hash, size };
                assert_eq!(secret.key(content), secret.key(content));
                ids.insert(secret.id(content));
                keys.insert(secret.key(content));
                let id = secret.id(content).as_u128().to_be_bytes();
                assert!(!secret.key(content).starts_with(&id));
            }
        }
        assert_eq!((ids.len(), keys.len()), (6, 6));
    }

    #[tokio::test]
    async fn secret_stays_the_same_and_is_never_shown() {
        let directory = TempDir::new().unwrap();
        let store = Store::open(directory.path().join("test.db")).await.unwrap();
        assert_eq!(store.known_lan_secret().await.unwrap(), None);
        let first = store.lan_secret([1; 32]).await.unwrap();
        assert_eq!(store.lan_secret([2; 32]).await.unwrap(), first);
        assert_eq!(store.known_lan_secret().await.unwrap(), Some(first.clone()));
        assert_eq!(format!("{first:?}"), "LanSecret(…)");
    }

    #[tokio::test]
    async fn newest_report_replaces_the_one_before() {
        let directory = TempDir::new().unwrap();
        let store = Store::open(directory.path().join("test.db")).await.unwrap();
        assert_eq!(store.lan_files_report().await.unwrap(), None);
        let report = |files, seconds: u64| LanFilesReport {
            device: Id::from_u128(5),
            files,
            size: 12,
            missing_files: 1,
            missing_size: u64::MAX,
            is_disk_full: true,
            reported_at: WallTime::from_unix_millis(seconds * 1000),
        };
        // Ohne Neues schreibt der Server nicht jedes Mal.
        for (new, expected) in [
            (report(3, 0), report(3, 0)),
            (report(3, 59), report(3, 0)),
            (report(4, 59), report(4, 59)),
            (report(4, 119), report(4, 119)),
        ] {
            store.save_lan_files_report(&new).await.unwrap();
            assert_eq!(store.lan_files_report().await.unwrap(), Some(expected));
        }
    }
}
