use ep_core::{AccountName, Id, WallTime};
use sqlx::{Row, sqlite::SqliteRow};

use crate::{
    Store, StoreError, TokenHash,
    accounts::{LoginSource, millis, read_id, read_name, read_source},
    encoding::id_blob,
};

/// Ein Zugang für eine Kalender-App, ohne das Passwort.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppPassword {
    /// Eindeutig auf dem Server, in Kleinbuchstaben.
    pub user_name: String,
    /// Woran die Person den Zugang erkennt.
    pub label: String,
    pub created_at: WallTime,
}

/// Wem ein App-Passwort oder ein Kalender-Link gehört. Hat bewusst kein `Debug`, wie [`crate::LocalLogin`].
#[derive(Clone, PartialEq, Eq)]
pub struct AppPasswordOwner {
    pub account: Id,
    pub name: AccountName,
    pub source: LoginSource,
    /// Prüfsumme des App-Passworts, beim Link die seines Geheimnisses.
    pub password_hash: TokenHash,
}

/// Findet das Konto hinter einem Zugang zum Kalender. Bei gesperrten und gelöschten
/// Konten so, als gäbe es den Zugang nicht.
///
/// Steht nur einmal da, damit eine Sperre für jede Art von Zugang gilt.
macro_rules! owner_query {
    ($table:literal, $key:literal, $hash:literal) => {
        concat!(
            "SELECT id, name, ",
            $hash,
            " AS password_hash, issuer, access_role, admin_role
             FROM ",
            $table,
            " AS access JOIN accounts ON id = access.account
             LEFT JOIN oidc_logins ON id = oidc_logins.account
             WHERE ",
            $key,
            " = ? AND deleted = 0 AND NOT EXISTS (
                 SELECT 1 FROM local_logins WHERE local_logins.account = id AND blocked = 1
             ) AND (issuer IS NULL OR checked_at > ?)"
        )
    };
}
pub(crate) use owner_query;

impl Store {
    pub async fn create_app_password(
        &self,
        account: Id,
        password: &AppPassword,
        password_hash: &TokenHash,
    ) -> Result<(), StoreError> {
        let mut write = self.write().await?;
        sqlx::query(
            "INSERT INTO app_passwords (user_name, account, label, password_hash, created_at)
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(&password.user_name)
        .bind(id_blob(account))
        .bind(&password.label)
        .bind(password_hash.as_slice())
        .bind(millis(password.created_at))
        .execute(&mut *write)
        .await?;
        write.commit().await?;
        Ok(())
    }

    /// Alle App-Passwörter eines Kontos, das älteste zuerst.
    pub async fn app_passwords(&self, account: Id) -> Result<Vec<AppPassword>, StoreError> {
        sqlx::query(
            "SELECT user_name, label, created_at FROM app_passwords
             WHERE account = ? ORDER BY created_at, user_name",
        )
        .bind(id_blob(account))
        .fetch_all(&mut *self.pool.acquire().await?)
        .await?
        .iter()
        .map(read_app_password)
        .collect()
    }

    /// Widerruft ein App-Passwort. Liefert `false`, wenn dieses Konto keines mit
    /// dem Namen hat.
    pub async fn revoke_app_password(
        &self,
        account: Id,
        user_name: &str,
    ) -> Result<bool, StoreError> {
        let mut write = self.write().await?;
        let deleted = sqlx::query("DELETE FROM app_passwords WHERE account = ? AND user_name = ?")
            .bind(id_blob(account))
            .bind(user_name)
            .execute(&mut *write)
            .await?;
        write.commit().await?;
        Ok(deleted.rows_affected() == 1)
    }

    /// Wem der Zugang gehört. Bei gesperrten und gelöschten Konten so, als gäbe es ihn nicht.
    ///
    /// Das gilt auch für Konten eines OIDC-Anbieters, die er seit `confirmed_after`
    /// nicht bestätigt oder zuletzt abgelehnt hat.
    pub async fn app_password_owner(
        &self,
        user_name: &str,
        confirmed_after: WallTime,
    ) -> Result<Option<AppPasswordOwner>, StoreError> {
        let row = sqlx::query(owner_query!("app_passwords", "user_name", "password_hash"))
            .bind(user_name)
            .bind(millis(confirmed_after))
            .fetch_optional(&mut *self.pool.acquire().await?)
            .await?;
        row.as_ref().map(read_owner).transpose()
    }
}

pub fn read_app_password(row: &SqliteRow) -> Result<AppPassword, StoreError> {
    let created_at: i64 = row.try_get("created_at")?;
    Ok(AppPassword {
        user_name: row.try_get("user_name")?,
        label: row.try_get("label")?,
        created_at: WallTime::from_unix_millis(created_at.unsigned_abs()),
    })
}

/// Braucht `id` und `name` des Kontos, `password_hash` des Zugangs und die Spalten
/// für [`read_source`].
pub fn read_owner(row: &SqliteRow) -> Result<AppPasswordOwner, StoreError> {
    let hash: &[u8] = row.try_get("password_hash")?;
    Ok(AppPasswordOwner {
        account: read_id(row, "id")?,
        name: read_name(row, "name")?,
        source: read_source(row)?,
        password_hash: hash.try_into().map_err(|_| StoreError::DamagedAccount {
            column: "password_hash",
        })?,
    })
}
