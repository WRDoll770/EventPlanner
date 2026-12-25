use sqlx::{AssertSqlSafe, SqliteConnection, SqlitePool};

use crate::StoreError;

/// Umbauten der Datenbank in ihrer Reihenfolge. Nach dem ersten hat sie
/// Version 1, nach dem zweiten Version 2 und so weiter.
///
/// Neue kommen ans Ende. Veröffentlichte dürfen sich nicht mehr ändern, weil
/// vorhandene Datenbanken sie schon hinter sich haben.
const MIGRATIONS: &[&str] = &[
    include_str!("../migrations/0001_changes.sql"),
    include_str!("../migrations/0002_seen_decisions.sql"),
    include_str!("../migrations/0003_accounts.sql"),
    include_str!("../migrations/0004_oidc_logins.sql"),
    include_str!("../migrations/0007_sync.sql"),
    include_str!("../migrations/0005_oidc_checks.sql"),
    include_str!("../migrations/0008_oidc_settings.sql"),
    include_str!("../migrations/0009_app_passwords.sql"),
    include_str!("../migrations/0010_user_management.sql"),
    include_str!("../migrations/0011_second_server.sql"),
    include_str!("../migrations/0013_file_shares.sql"),
    include_str!("../migrations/0014_temporary_passwords.sql"),
    include_str!("../migrations/0015_deleted_accounts.sql"),
    include_str!("../migrations/0016_data_state.sql"),
    include_str!("../migrations/0020_access_role.sql"),
    include_str!("../migrations/0017_withheld.sql"),
    include_str!("../migrations/0019_device_passes.sql"),
    include_str!("../migrations/0021_uploaded_contents.sql"),
    include_str!("../migrations/0018_local_address.sql"),
    include_str!("../migrations/0022_file_links.sql"),
    include_str!("../migrations/0023_refusals.sql"),
    include_str!("../migrations/0025_chat_state.sql"),
    include_str!("../migrations/0024_read_and_write.sql"),
    include_str!("../migrations/0026_push.sql"),
    include_str!("../migrations/0027_calendar_links.sql"),
    include_str!("../migrations/0028_project_access.sql"),
    include_str!("../migrations/0029_project_access_log.sql"),
    include_str!("../migrations/0030_project_rights_add_up.sql"),
    include_str!("../migrations/0031_withheld_entries.sql"),
    include_str!("../migrations/0032_hidden_bookings.sql"),
    include_str!("../migrations/0033_message_keys.sql"),
    include_str!("../migrations/0034_lan_files.sql"),
    include_str!("../migrations/0035_lan_files_report.sql"),
    include_str!("../migrations/0036_new_contents.sql"),
    include_str!("../migrations/0037_collected_changes.sql"),
    include_str!("../migrations/0038_brought_contents.sql"),
    include_str!("../migrations/0039_sealed_contents.sql"),
];

/// Die Version, auf die [`migrate`] die Datenbank bringt.
pub const VERSION: i64 = MIGRATIONS.len() as i64;

/// Bringt die Datenbank auf die neueste Version, ganz oder gar nicht.
pub async fn migrate(pool: &SqlitePool) -> Result<(), StoreError> {
    migrate_with(pool, MIGRATIONS).await
}

/// Ob [`migrate`] die Datenbank umbauen würde.
pub async fn is_outdated(connection: &mut SqliteConnection) -> Result<bool, StoreError> {
    let found: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(connection)
        .await?;
    Ok(usize::try_from(found).is_ok_and(|found| found < MIGRATIONS.len()))
}

async fn migrate_with(pool: &SqlitePool, migrations: &[&'static str]) -> Result<(), StoreError> {
    // Sperrt sofort, damit zwei gleichzeitig gestartete Apps nicht beide umbauen.
    let mut transaction = pool.begin_with("BEGIN IMMEDIATE").await?;
    let found: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&mut *transaction)
        .await?;
    let mut version = 0;
    for migration in migrations {
        version += 1;
        if version > found {
            sqlx::raw_sql(*migration).execute(&mut *transaction).await?;
        }
    }
    if found > version {
        return Err(StoreError::NewerSchema {
            found,
            supported: version,
        });
    }
    if found < version {
        // `PRAGMA` nimmt keine Parameter an. `version` ist nur eine Zahl.
        let set_version = AssertSqlSafe(format!("PRAGMA user_version = {version}"));
        sqlx::raw_sql(set_version)
            .execute(&mut *transaction)
            .await?;
    }
    transaction.commit().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use ep_core::{Id, Permission, ProjectAccess};
    use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

    use super::*;

    const FIRST: &str = "CREATE TABLE a (x INTEGER); INSERT INTO a VALUES (1);";
    const SECOND: &str = "ALTER TABLE a ADD COLUMN y INTEGER; UPDATE a SET y = x + 1;";

    /// Eine Verbindung, weil jede ihre eigene Datenbank im Arbeitsspeicher hat.
    async fn memory() -> SqlitePool {
        SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(SqliteConnectOptions::new().in_memory(true))
            .await
            .unwrap()
    }

    async fn version(pool: &SqlitePool) -> i64 {
        sqlx::query_scalar("PRAGMA user_version")
            .fetch_one(pool)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn update_keeps_existing_data_and_runs_each_step_once() {
        let pool = memory().await;
        migrate_with(&pool, &[FIRST]).await.unwrap();
        assert_eq!(version(&pool).await, 1);

        for _ in 0..2 {
            migrate_with(&pool, &[FIRST, SECOND]).await.unwrap();
            assert_eq!(version(&pool).await, 2);
        }
        let rows: Vec<(i64, i64)> = sqlx::query_as("SELECT x, y FROM a")
            .fetch_all(&pool)
            .await
            .unwrap();
        assert_eq!(rows, [(1, 2)]);
    }

    #[tokio::test]
    async fn changes_from_version_1_stay_readable() {
        let pool = memory().await;
        migrate_with(&pool, &MIGRATIONS[..1]).await.unwrap();
        sqlx::raw_sql(
            "INSERT INTO changes
                 (id, timestamp, author, project, object, action, seen, confirmed)
             VALUES (zeroblob(16), zeroblob(28), zeroblob(16), zeroblob(16),
                     zeroblob(16), 0, zeroblob(16), 0)",
        )
        .execute(&pool)
        .await
        .unwrap();

        migrate(&pool).await.unwrap();
        let row = sqlx::query("SELECT * FROM changes")
            .fetch_one(&pool)
            .await
            .unwrap();
        let content = crate::encoding::read_change(&row).unwrap().content;
        assert_eq!(content.seen.len(), 1);
        assert!(content.seen_decisions.is_empty());
    }

    #[tokio::test]
    async fn existing_accounts_may_do_the_same_as_before() {
        let before = MIGRATIONS
            .iter()
            .position(|migration| migration.contains("Lesen und Schreiben sind jetzt"))
            .unwrap();
        let pool = memory().await;
        migrate_with(&pool, &MIGRATIONS[..before]).await.unwrap();
        // Ein Konto ohne Rechte, eins mit den alten Rechten 1 bis 7 und eins, das
        // gelöscht ist.
        sqlx::raw_sql(
            "INSERT INTO accounts (id, name, deleted) VALUES
                 (x'00000000000000000000000000000001', 'Alex', 0),
                 (x'00000000000000000000000000000002', 'Zoe', 0),
                 (x'00000000000000000000000000000003', 'Ben', 1);
             INSERT INTO permissions (account, permission)
             SELECT x'00000000000000000000000000000002', value FROM json_each('[1,2,3,4,5,6,7]')",
        )
        .execute(&pool)
        .await
        .unwrap();

        migrate(&pool).await.unwrap();
        let rights = async |account: u8| -> Vec<i64> {
            sqlx::query_scalar(
                "SELECT permission FROM permissions WHERE account = ? ORDER BY permission",
            )
            .bind([[0; 15].as_slice(), &[account]].concat())
            .fetch_all(&pool)
            .await
            .unwrap()
        };
        // Lesen und Herunterladen durfte jedes Konto, schreiben nur mit Recht.
        assert_eq!(rights(1).await, [8, 10, 11, 12, 13, 15, 16]);
        assert_eq!(rights(2).await, (1..=16).collect::<Vec<_>>());
        assert_eq!(rights(3).await, []);
    }

    /// Jede Mischung aus allgemeinem Recht, Rolle und eigener Angabe zu einem Recht.
    #[tokio::test]
    async fn entries_in_projects_allow_the_same_as_before() {
        let before = MIGRATIONS
            .iter()
            .position(|migration| migration.contains("gelten jetzt auch in jedem Projekt"))
            .unwrap();
        let pool = memory().await;
        migrate_with(&pool, &MIGRATIONS[..before]).await.unwrap();
        let id = |number: u8| [[0; 15].as_slice(), &[number]].concat();
        let (project, empty, full) = (id(100), id(101), id(102));
        // Projekte lesen gibt es je Projekt, Wiki lesen nur für den ganzen Server.
        let (read, wiki) = (8, 11);
        sqlx::query(
            "INSERT INTO project_roles (id, project, name, name_key)
             VALUES (?2, ?1, 'Ton', 'ton'), (?3, ?1, 'Licht', 'licht')",
        )
        .bind(&project)
        .bind(&empty)
        .bind(&full)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO project_role_permissions (role, permission) VALUES (?, ?)")
            .bind(&full)
            .bind(read)
            .execute(&pool)
            .await
            .unwrap();

        let mut cases = Vec::new();
        for is_general in [false, true] {
            for role in [None, Some(&empty), Some(&full)] {
                for own in [None, Some(true), Some(false)] {
                    let number = cases.len() as u8 + 1;
                    let account = id(number);
                    sqlx::query("INSERT INTO accounts (id, name) VALUES (?, ?)")
                        .bind(&account)
                        .bind(format!("Konto {number}"))
                        .execute(&pool)
                        .await
                        .unwrap();
                    let general = if is_general {
                        &[read, wiki][..]
                    } else {
                        &[wiki]
                    };
                    for permission in general {
                        sqlx::query("INSERT INTO permissions (account, permission) VALUES (?, ?)")
                            .bind(&account)
                            .bind(permission)
                            .execute(&pool)
                            .await
                            .unwrap();
                    }
                    sqlx::query(
                        "INSERT INTO project_members (project, account, role) VALUES (?, ?, ?)",
                    )
                    .bind(&project)
                    .bind(&account)
                    .bind(role)
                    .execute(&pool)
                    .await
                    .unwrap();
                    if let Some(enabled) = own {
                        sqlx::query("INSERT INTO project_member_permissions VALUES (?, ?, ?, ?)")
                            .bind(&project)
                            .bind(&account)
                            .bind(read)
                            .bind(enabled)
                            .execute(&pool)
                            .await
                            .unwrap();
                    }
                    // So galt es bisher: Das allgemeine Recht zählte nicht.
                    let was_allowed = own.unwrap_or(role == Some(&full));
                    cases.push((number, is_general, role.is_some(), own, was_allowed));
                }
            }
        }

        // Eine Änderung am Eintrag einer Person und eine an einer Rolle.
        for account in [Some(id(1)), None] {
            sqlx::query(
                "INSERT INTO project_access_log
                     (project, changed_at, author, account, before_owner, after_owner)
                 VALUES (?, 0, ?, ?, 0, 0)",
            )
            .bind(&project)
            .bind(id(1))
            .bind(account)
            .execute(&pool)
            .await
            .unwrap();
        }

        migrate(&pool).await.unwrap();
        let mut connection = pool.acquire().await.unwrap();
        let accesses = crate::project_access::load_accesses(&mut connection, None);
        let accesses = accesses.await.unwrap();
        let project = Id::from_u128(100);
        let read = Permission::ReadProjects;
        for case in cases {
            let (number, is_general, has_role, _, was_allowed) = case;
            let access = accesses.get(&Id::from_u128(number.into()));
            let access = access.map(|all| all.get(project)).unwrap_or_default();
            let general = is_general.then_some(read).into_iter().collect();
            let is_allowed = access.permissions(general).contains(read);
            assert_eq!(is_allowed, was_allowed, "{case:?}");
            // Was ohne Rolle nur das allgemeine Recht wiederholte, hängt jetzt daran.
            let is_inherited = is_general && !has_role && was_allowed;
            if is_inherited {
                assert_eq!(access, ProjectAccess::GENERAL, "{case:?}");
            }
        }
        // Ein Verbot gibt es nur für Rechte, die ein Projekt überhaupt kennt.
        let wrong: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM project_member_permissions WHERE permission <> 8",
        )
        .fetch_one(&mut *connection)
        .await
        .unwrap();
        assert_eq!(wrong, 0);
        // Alte Zeilen im Protokoll bleiben als solche erkennbar.
        let replaced: Vec<bool> =
            sqlx::query_scalar("SELECT replaced_general FROM project_access_log ORDER BY number")
                .fetch_all(&mut *connection)
                .await
                .unwrap();
        assert_eq!(replaced, [true, false]);
    }

    /// Die Zahlen im SQL sind genau die Rechte, die es je Projekt gibt.
    #[test]
    fn update_covers_every_right_for_projects() {
        let mut codes = Permission::IN_PROJECT.map(crate::encoding::permission_code);
        codes.sort_unstable();
        let codes = codes.map(|code| code.to_string()).join(", ");
        let update = MIGRATIONS
            .iter()
            .find(|migration| migration.contains("gelten jetzt auch in jedem Projekt"));
        assert!(update.unwrap().contains(&format!("IN ({codes})")));
    }

    #[tokio::test]
    async fn failed_update_leaves_the_old_version_untouched() {
        let pool = memory().await;
        migrate_with(&pool, &[FIRST]).await.unwrap();

        let broken = "UPDATE missing SET x = 1";
        let result = migrate_with(&pool, &[FIRST, SECOND, broken]).await;
        assert!(matches!(result, Err(StoreError::Database(_))));

        assert_eq!(version(&pool).await, 1);
        let columns: i64 = sqlx::query_scalar("SELECT count(*) FROM pragma_table_info('a')")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(columns, 1);
    }

    #[tokio::test]
    async fn newer_database_is_refused() {
        let pool = memory().await;
        migrate_with(&pool, &[FIRST, SECOND]).await.unwrap();

        let result = migrate_with(&pool, &[FIRST]).await;
        assert!(matches!(
            result,
            Err(StoreError::NewerSchema {
                found: 2,
                supported: 1
            })
        ));
        assert_eq!(version(&pool).await, 2);
    }
}
