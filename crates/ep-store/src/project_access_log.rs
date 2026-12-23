//! Das Protokoll zu [`project_access`](crate::project_access): wer wann den Zugriff auf
//! ein Projekt geändert hat.
//!
//! Ein Eintrag entsteht aus dem Vergleich von vorher und nachher. So kommt jede
//! Änderung genau einmal hinein und nichts, das nichts bewirkt.

use ep_core::{AccountName, Id, PermissionSet, Person, RoleName, WallTime};
use sqlx::{Row, SqliteConnection, sqlite::SqliteRow};

use crate::{
    Store, StoreError,
    accounts::{millis, read_id, read_name},
    encoding::{id_blob, parse_permissions, permissions_code},
    project_access::{ProjectAccessError, check_manager, load_overview, read_role_name},
};

/// Eine Zeile im Protokoll eines Projekts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccessChange {
    /// Steigt über alle Projekte hinweg, die neueste hat die höchste.
    pub number: i64,
    pub at: WallTime,
    pub author: LoggedPerson,
    pub what: ChangedAccess,
}

/// Der Name bleibt, wenn das Konto gelöscht wird, kann danach aber neu vergeben sein.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoggedPerson {
    pub id: Id,
    pub name: AccountName,
    pub is_deleted: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChangedAccess {
    /// `None`, solange es die Rolle noch nicht oder nicht mehr gibt.
    Role {
        before: Option<LoggedRole>,
        after: Option<LoggedRole>,
    },
    Member {
        person: LoggedPerson,
        before: LoggedMember,
        after: LoggedMember,
        /// Damals ersetzte ein Eintrag noch die allgemeinen Rechte. Jetzt kommt er zu
        /// ihnen dazu.
        replaced_general: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoggedRole {
    pub name: RoleName,
    pub permissions: PermissionSet,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LoggedMember {
    pub is_owner: bool,
    /// Fehlt, solange nur die allgemeinen Rechte gelten.
    pub entry: Option<LoggedEntry>,
}

/// Wie [`ProjectEntry`](ep_core::ProjectEntry), aber mit dem damaligen Namen der Rolle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoggedEntry {
    pub role: Option<RoleName>,
    pub granted: PermissionSet,
    pub revoked: PermissionSet,
}

/// Worum es bei einer Änderung geht.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Subject {
    Role(Id),
    Member(Id),
}

/// Der Stand einer Rolle oder Person, so wie er in einer Zeile steht.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct State {
    is_owner: bool,
    role: Option<RoleName>,
    granted: Option<PermissionSet>,
    revoked: Option<PermissionSet>,
}

impl State {
    pub(crate) async fn load(
        connection: &mut SqliteConnection,
        project: Id,
        subject: Subject,
    ) -> Result<Self, StoreError> {
        let overview = load_overview(connection, project).await?;
        let role = |id| overview.roles.iter().find(|role| role.id == id);
        Ok(match subject {
            Subject::Role(id) => role(id).map_or_else(Self::default, |role| Self {
                role: Some(role.name.clone()),
                granted: Some(role.permissions),
                ..Self::default()
            }),
            Subject::Member(account) => {
                let member = overview.members.get(&account).copied().unwrap_or_default();
                let exceptions = member.entry.map(|entry| entry.exceptions);
                let held = member.entry.and_then(|entry| entry.role).and_then(role);
                Self {
                    is_owner: member.is_owner,
                    role: held.map(|role| role.name.clone()),
                    granted: exceptions.map(|exceptions| exceptions.granted()),
                    revoked: exceptions.map(|exceptions| exceptions.revoked()),
                }
            }
        })
    }

    fn read(
        row: &SqliteRow,
        [owner, role, granted, revoked]: [&'static str; 4],
    ) -> Result<Self, StoreError> {
        let permissions = |column| {
            let code: Option<i64> = row.try_get(column)?;
            code.map(|code| parse_permissions(code).ok_or(damaged(column)))
                .transpose()
        };
        let name: Option<&str> = row.try_get(role)?;
        Ok(Self {
            is_owner: row.try_get(owner)?,
            role: name.map(read_role_name).transpose()?,
            granted: permissions(granted)?,
            revoked: permissions(revoked)?,
        })
    }

    fn into_role(self) -> Option<LoggedRole> {
        Some(LoggedRole {
            name: self.role?,
            permissions: self.granted?,
        })
    }

    fn into_member(self) -> LoggedMember {
        let role = self.role;
        LoggedMember {
            is_owner: self.is_owner,
            entry: self.granted.map(|granted| LoggedEntry {
                role,
                granted,
                revoked: self.revoked.unwrap_or_default(),
            }),
        }
    }
}

const fn damaged(column: &'static str) -> StoreError {
    StoreError::DamagedAccount { column }
}

/// Vergleicht mit dem Stand `before` und schreibt einen Eintrag, falls sich etwas
/// geändert hat. Gehört in dieselbe Transaktion wie die Änderung.
pub(crate) async fn log_change(
    connection: &mut SqliteConnection,
    author: Id,
    project: Id,
    subject: Subject,
    before: &State,
    now: WallTime,
) -> Result<(), StoreError> {
    let after = State::load(connection, project, subject).await?;
    if after == *before {
        return Ok(());
    }
    let account = match subject {
        Subject::Role(_) => None,
        Subject::Member(account) => Some(id_blob(account)),
    };
    let mut insert = sqlx::query(
        "INSERT INTO project_access_log (
             project, changed_at, author, account,
             before_owner, before_role, before_granted, before_revoked,
             after_owner, after_role, after_granted, after_revoked)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(id_blob(project))
    .bind(millis(now))
    .bind(id_blob(author))
    .bind(account);
    for state in [before, &after] {
        insert = insert
            .bind(state.is_owner)
            .bind(state.role.as_ref().map(RoleName::as_str))
            .bind(state.granted.map(permissions_code))
            .bind(state.revoked.map(permissions_code));
    }
    insert.execute(connection).await?;
    Ok(())
}

impl Store {
    /// Die neuesten Änderungen am Zugriff auf das Projekt vor der Nummer `before`, die
    /// neueste zuerst. Ohne `before` beginnt es bei der letzten.
    ///
    /// Das sehen nur, wer den Zugriff auch verwalten darf.
    pub async fn project_access_changes(
        &self,
        person: Person,
        project: Id,
        before: Option<i64>,
        limit: u32,
    ) -> Result<Result<Vec<AccessChange>, ProjectAccessError>, StoreError> {
        let mut transaction = self.pool.begin().await?;
        let allowed = check_manager(&mut transaction, person, project).await?;
        if let Err(error) = allowed {
            return Ok(Err(error));
        }
        load_changes(&mut transaction, project, before, limit)
            .await
            .map(Ok)
    }

    /// Liest alles einmal, für die Prüfung einer Datenbank aus einem Backup.
    pub(crate) async fn check_project_access_log(&self) -> Result<(), StoreError> {
        let mut transaction = self.pool.begin().await?;
        let projects = sqlx::query("SELECT DISTINCT project FROM project_access_log")
            .fetch_all(&mut *transaction)
            .await?;
        for row in &projects {
            let project = read_id(row, "project")?;
            load_changes(&mut transaction, project, None, u32::MAX).await?;
        }
        Ok(())
    }
}

async fn load_changes(
    connection: &mut SqliteConnection,
    project: Id,
    before: Option<i64>,
    limit: u32,
) -> Result<Vec<AccessChange>, StoreError> {
    sqlx::query(
        "SELECT log.*,
                authors.name AS author_name, authors.deleted AS author_deleted,
                people.name AS account_name, people.deleted AS account_deleted
         FROM project_access_log AS log
         JOIN accounts AS authors ON authors.id = author
         LEFT JOIN accounts AS people ON people.id = account
         WHERE project = ? AND number < ?
         ORDER BY number DESC LIMIT ?",
    )
    .bind(id_blob(project))
    .bind(before.unwrap_or(i64::MAX))
    .bind(limit)
    .fetch_all(connection)
    .await?
    .iter()
    .map(read_change)
    .collect()
}

fn read_change(row: &SqliteRow) -> Result<AccessChange, StoreError> {
    let before = State::read(
        row,
        [
            "before_owner",
            "before_role",
            "before_granted",
            "before_revoked",
        ],
    )?;
    let after = State::read(
        row,
        [
            "after_owner",
            "after_role",
            "after_granted",
            "after_revoked",
        ],
    )?;
    let account: Option<&[u8]> = row.try_get("account")?;
    let what = match account {
        None => ChangedAccess::Role {
            before: before.into_role(),
            after: after.into_role(),
        },
        Some(_) => ChangedAccess::Member {
            person: LoggedPerson {
                id: read_id(row, "account")?,
                name: read_name(row, "account_name")?,
                is_deleted: row.try_get("account_deleted")?,
            },
            before: before.into_member(),
            after: after.into_member(),
            replaced_general: row.try_get("replaced_general")?,
        },
    };
    let changed_at: i64 = row.try_get("changed_at")?;
    Ok(AccessChange {
        number: row.try_get("number")?,
        at: WallTime::from_unix_millis(changed_at.try_into().unwrap_or(0)),
        author: LoggedPerson {
            id: read_id(row, "author")?,
            name: read_name(row, "author_name")?,
            is_deleted: row.try_get("author_deleted")?,
        },
        what,
    })
}
