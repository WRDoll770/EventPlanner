//! Was die Nutzerverwaltung braucht: alle Konten, ihre Rechte, Sperren und das
//! Protokoll der Rechteänderungen.

use std::collections::HashMap;

use ep_core::{Account, AccountName, Denied, Id, Permission, PermissionSet, Person, WallTime};
use sqlx::{Row, SqliteConnection, sqlite::SqliteRow};

use crate::{
    LoginSource, Store, StoreError,
    accounts::{millis, read_account, read_id, read_name, read_source},
    encoding::{id_blob, parse_permission, permission_code},
};

/// Ein Konto, wie es die Nutzerverwaltung zeigt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountOverview {
    pub account: Account,
    pub name: AccountName,
    pub source: LoginSource,
    pub is_blocked: bool,
}

/// Was alle über ein Konto wissen dürfen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NamedAccount {
    pub id: Id,
    pub name: AccountName,
    pub is_blocked: bool,
    pub is_deleted: bool,
}

/// Eine Zeile im Protokoll der Rechteänderungen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PermissionChange {
    /// Fortlaufend, die neueste hat die höchste.
    pub number: i64,
    pub at: WallTime,
    pub author: (Id, AccountName),
    pub account: (Id, AccountName),
    pub permission: Permission,
    pub enabled: bool,
}

impl Store {
    /// Alle Konten außer den gelöschten, nach Namen sortiert.
    pub async fn accounts(&self) -> Result<Vec<AccountOverview>, StoreError> {
        // Eine Transaktion, damit Konten und Rechte vom selben Stand sind.
        let mut transaction = self.pool.begin().await?;
        let mut permissions: HashMap<Id, Vec<Permission>> = HashMap::new();
        for row in sqlx::query("SELECT account, permission FROM permissions")
            .fetch_all(&mut *transaction)
            .await?
        {
            permissions
                .entry(read_id(&row, "account")?)
                .or_default()
                .push(read_permission(&row)?);
        }
        let mut accounts = sqlx::query(
            "SELECT id, name, issuer, access_role, admin_role, coalesce(blocked, 0) AS is_blocked
             FROM accounts
             LEFT JOIN local_logins ON local_logins.account = id
             LEFT JOIN oidc_logins ON oidc_logins.account = id
             WHERE deleted = 0",
        )
        .fetch_all(&mut *transaction)
        .await?
        .iter()
        .map(|row| {
            let id = read_id(row, "id")?;
            let permissions: PermissionSet = permissions
                .remove(&id)
                .unwrap_or_default()
                .into_iter()
                .collect();
            Ok(AccountOverview {
                account: Account::new(id, permissions),
                name: read_name(row, "name")?,
                source: read_source(row)?,
                is_blocked: row.try_get("is_blocked")?,
            })
        })
        .collect::<Result<Vec<_>, StoreError>>()?;
        accounts.sort_by_cached_key(|overview| (overview.name.key(), overview.account.id()));
        Ok(accounts)
    }

    /// Ein Konto mit seinen Rechten.
    pub async fn account(&self, id: Id) -> Result<Account, StoreError> {
        read_account(&mut *self.pool.acquire().await?, id).await
    }

    /// Alle Konten, nach Namen sortiert. Auch gelöschte sind dabei, weil ihre
    /// Einträge bleiben.
    pub async fn account_names(&self) -> Result<Vec<NamedAccount>, StoreError> {
        let mut accounts = sqlx::query(
            "SELECT id, name, deleted, coalesce(blocked, 0) AS is_blocked
             FROM accounts LEFT JOIN local_logins ON account = id",
        )
        .fetch_all(&mut *self.pool.acquire().await?)
        .await?
        .iter()
        .map(|row| {
            Ok(NamedAccount {
                id: read_id(row, "id")?,
                name: read_name(row, "name")?,
                is_blocked: row.try_get("is_blocked")?,
                is_deleted: row.try_get("deleted")?,
            })
        })
        .collect::<Result<Vec<_>, StoreError>>()?;
        accounts.sort_by_cached_key(|account| (account.name.key(), account.id));
        Ok(accounts)
    }

    /// Schaltet ein einzelnes Recht und schreibt das ins Protokoll.
    ///
    /// Ob `author` das darf, entscheidet [`Person::change_permission`]. Liefert
    /// `false`, wenn es das Konto nicht gibt. Ist das Recht schon so geschaltet,
    /// kommt nichts ins Protokoll.
    pub async fn change_permission(
        &self,
        author: Person,
        target: Id,
        permission: Permission,
        enabled: bool,
        now: WallTime,
    ) -> Result<Result<bool, Denied>, StoreError> {
        // Sperrt vor dem Lesen. Sonst könnte die Änderung eines anderen Admins
        // dazwischenkommen und still verloren gehen.
        let mut transaction = self.write().await?;
        let before = read_account(&mut transaction, target).await?;
        let after = match author.change_permission(before, permission, enabled) {
            Ok(after) => after,
            Err(denied) => return Ok(Err(denied)),
        };
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM accounts WHERE id = ? AND deleted = 0)",
        )
        .bind(id_blob(target))
        .fetch_one(&mut *transaction)
        .await?;
        if !exists {
            return Ok(Ok(false));
        }
        if after == before {
            return Ok(Ok(true));
        }
        save_permissions(&mut transaction, after).await?;
        sqlx::query(
            "INSERT INTO permission_log (changed_at, author, account, permission, enabled)
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(millis(now))
        .bind(id_blob(author.account().id()))
        .bind(id_blob(target))
        .bind(permission_code(permission))
        .bind(enabled)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(Ok(true))
    }

    /// Die neuesten Rechteänderungen vor der Nummer `before`, die neueste zuerst.
    /// Ohne `before` beginnt es bei der letzten.
    pub async fn permission_changes(
        &self,
        before: Option<i64>,
        limit: u32,
    ) -> Result<Vec<PermissionChange>, StoreError> {
        sqlx::query(
            "SELECT number, changed_at, permission, enabled,
                    author, authors.name AS author_name,
                    account, targets.name AS account_name
             FROM permission_log
             JOIN accounts AS authors ON authors.id = author
             JOIN accounts AS targets ON targets.id = account
             WHERE number < ?
             ORDER BY number DESC LIMIT ?",
        )
        .bind(before.unwrap_or(i64::MAX))
        .bind(limit)
        .fetch_all(&mut *self.pool.acquire().await?)
        .await?
        .iter()
        .map(|row| {
            let changed_at: i64 = row.try_get("changed_at")?;
            Ok(PermissionChange {
                number: row.try_get("number")?,
                at: WallTime::from_unix_millis(changed_at.try_into().unwrap_or(0)),
                author: (read_id(row, "author")?, read_name(row, "author_name")?),
                account: (read_id(row, "account")?, read_name(row, "account_name")?),
                permission: read_permission(row)?,
                enabled: row.try_get("enabled")?,
            })
        })
        .collect()
    }

    /// Sperrt oder entsperrt ein lokales Konto. Eine Sperre beendet sofort alle
    /// Sitzungen, das Entsperren stellt sie nicht wieder her.
    ///
    /// Ob das erlaubt ist, prüft vorher [`Person::check_blocking`]. Liefert
    /// `false`, wenn es kein lokales Konto mit dieser Kennung gibt.
    pub async fn set_blocked(&self, account: Id, blocked: bool) -> Result<bool, StoreError> {
        let mut transaction = self.write().await?;
        let updated = sqlx::query("UPDATE local_logins SET blocked = ? WHERE account = ?")
            .bind(blocked)
            .bind(id_blob(account))
            .execute(&mut *transaction)
            .await?;
        if updated.rows_affected() == 0 {
            return Ok(false);
        }
        if blocked {
            sqlx::query("DELETE FROM sessions WHERE account = ?")
                .bind(id_blob(account))
                .execute(&mut *transaction)
                .await?;
        }
        transaction.commit().await?;
        Ok(true)
    }

    /// Löscht ein Konto mit Anmeldung, Sitzungen, Rechten, Dateifreigaben,
    /// Einträgen in Projekten,
    /// App-Passwörtern und den Angaben zu gelesenen und stummen Chats.
    /// Kennung und Name bleiben, denn beides steht im Verlauf und im Protokoll.
    ///
    /// Ob das erlaubt ist, prüft vorher [`Person::check_deletion`]. Liefert
    /// `false`, wenn es kein Konto mit dieser Kennung gibt.
    pub async fn delete_account(&self, account: Id) -> Result<bool, StoreError> {
        let mut transaction = self.write().await?;
        let updated = sqlx::query("UPDATE accounts SET deleted = 1 WHERE id = ? AND deleted = 0")
            .bind(id_blob(account))
            .execute(&mut *transaction)
            .await?;
        if updated.rows_affected() == 0 {
            return Ok(false);
        }
        for delete in [
            "DELETE FROM sessions WHERE account = ?",
            "DELETE FROM app_passwords WHERE account = ?",
            "DELETE FROM calendar_links WHERE account = ?",
            "DELETE FROM permissions WHERE account = ?",
            "DELETE FROM project_owners WHERE account = ?",
            // Die einzelnen Rechte dazu löscht die Datenbank mit.
            "DELETE FROM project_members WHERE account = ?",
            "DELETE FROM file_shares WHERE account = ?",
            "DELETE FROM uploaded_contents WHERE account = ?",
            "DELETE FROM oidc_logins WHERE account = ?",
            "DELETE FROM chat_mutes WHERE account = ?",
            "DELETE FROM chat_reads WHERE account = ?",
            // Beim lokalen Admin scheitert das, weil die Einrichtung darauf verweist.
            "DELETE FROM local_logins WHERE account = ?",
        ] {
            sqlx::query(delete)
                .bind(id_blob(account))
                .execute(&mut *transaction)
                .await?;
        }
        transaction.commit().await?;
        Ok(true)
    }

    pub async fn is_blocked(&self, account: Id) -> Result<bool, StoreError> {
        let blocked: Option<bool> =
            sqlx::query_scalar("SELECT blocked FROM local_logins WHERE account = ?")
                .bind(id_blob(account))
                .fetch_optional(&mut *self.pool.acquire().await?)
                .await?;
        Ok(blocked.unwrap_or(false))
    }
}

async fn save_permissions(
    connection: &mut SqliteConnection,
    account: Account,
) -> Result<(), StoreError> {
    sqlx::query("DELETE FROM permissions WHERE account = ?")
        .bind(id_blob(account.id()))
        .execute(&mut *connection)
        .await?;
    for permission in account.permissions().iter() {
        sqlx::query("INSERT INTO permissions (account, permission) VALUES (?, ?)")
            .bind(id_blob(account.id()))
            .bind(permission_code(permission))
            .execute(&mut *connection)
            .await?;
    }
    Ok(())
}

pub(crate) fn read_permission(row: &SqliteRow) -> Result<Permission, StoreError> {
    parse_permission(row.try_get("permission")?).ok_or(StoreError::DamagedAccount {
        column: "permission",
    })
}

/// Gab es das Konto, und ist es jetzt gelöscht?
pub(crate) async fn is_deleted(
    connection: &mut SqliteConnection,
    account: Id,
) -> Result<bool, StoreError> {
    let is_deleted =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM accounts WHERE id = ? AND deleted = 1)")
            .bind(id_blob(account))
            .fetch_one(connection)
            .await?;
    Ok(is_deleted)
}
