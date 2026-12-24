//! Kennungen und Schlüssel der Dateiinhalte für den temporären Server. Den Ablauf
//! beschreibt `docs/TEMPORAERER-SERVER.md`.

use std::fmt;

use ep_core::{FileContent, Id};

use crate::{Store, StoreError, sync::read_key};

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
}
