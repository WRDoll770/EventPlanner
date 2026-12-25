//! Die Kopie von Konten, Rechten und allem anderen, was Server 2 außer
//! Änderungen und Dateien braucht.
//!
//! Diese Tabellen sind klein. Server 1 schickt sie deshalb immer ganz, und
//! Server 2 ersetzt seine in einem Schritt. So kann keine Zeile vergessen werden.

use sqlx::{
    AssertSqlSafe, Column, Row, Sqlite, SqliteConnection, SqlitePool, TypeInfo, ValueRef,
    query::Query,
    sqlite::{SqliteArguments, SqliteRow},
};

use crate::{Store, StoreError, schema};

/// Was Server 2 ganz übernimmt. Eine Tabelle steht hinter allen, auf die sie
/// verweist.
///
/// Jede neue Tabelle gehört entweder hierher oder in [`NOT_COPIED`]. Ein Test
/// prüft das.
const COPIED: &[&str] = &[
    "accounts",
    "local_logins",
    "oidc_logins",
    "initial_setup",
    "sessions",
    "permissions",
    "permission_log",
    "project_owners",
    "project_roles",
    "project_role_permissions",
    "project_members",
    "project_member_permissions",
    "project_access_log",
    "app_passwords",
    "calendar_links",
    "devices",
    "file_shares",
    "file_links",
    // Ohne sie räumte Server 2 Inhalte weg, die gleich jemand verwendet.
    "uploaded_contents",
    // Das Client-Secret darin ist verschlüsselt. Den Schlüssel dazu überträgt der
    // Server selbst, er steht nicht in der Datenbank.
    "oidc_settings",
    "temp_server",
    "temp_server_projects",
    // Wird er Server 1, fragen die Geräte ihn danach.
    "refusals",
    "chat_mutes",
    // Mit dem Schlüssel für den Push-Dienst. Sonst könnte Server 2 niemanden wecken.
    "push_settings",
    "push_subscriptions",
    // Ohne sie wäre seine erste Schlüsselliste fast leer.
    "message_keys",
    // Ohne ihn hätten alle Dateien auf Server 2 andere Kennungen und Schlüssel.
    "lan_files_secret",
];

/// Was Server 2 nicht als Tabelle übernimmt, mit dem Grund.
#[cfg(test)]
const NOT_COPIED: &[&str] = &[
    // Kommen einzeln und unterschrieben als Bestätigungen.
    "changes",
    "decisions",
    "confirmations",
    // Steht beim Verbinden in den Nachrichten.
    "data_state",
    // Schickt umgekehrt Server 2 an Server 1.
    "former_confirmations",
    // Kommen einzeln und unterschrieben als Serverlisten.
    "server_lists",
    // Gibt es nur auf Geräten.
    "refused_changes",
    "refused_decisions",
    "withheld_confirmations",
    "hidden_bookings",
    "new_contents",
    "collected_changes",
    "brought_contents",
    "main_server",
    // Server 2 steht meist in einem anderen Netz.
    "local_address",
    "device_pass",
    "message_key",
    "message_key_list",
    "envelopes",
    "envelope_contents",
    "sealed_contents",
    // Bringt jedes Gerät beim nächsten Abgleich selbst wieder mit. Es ändert sich so
    // oft, dass Server 1 sonst ständig alle Tabellen schicken müsste.
    "chat_reads",
    // Jede App meldet sich bei einem neuen Server 1 selbst wieder.
    "app_devices",
    // Der PC meldet es bei jeder Nachfrage neu.
    "lan_files_report",
    // Jeder Server hat seinen eigenen Schlüssel.
    "own_key",
    "copy_revision",
];

/// Ein Wert aus der Datenbank.
#[derive(Clone, PartialEq, Eq)]
pub enum Cell {
    Null,
    Integer(i64),
    Text(String),
    Blob(Vec<u8>),
}

/// Alle Zeilen einer Tabelle, jede in der Reihenfolge ihrer Spalten.
///
/// Hat bewusst kein `Debug`, weil Passwort-Hashes darin stehen.
#[derive(Clone, PartialEq, Eq)]
pub struct TableCopy {
    pub table: String,
    pub rows: Vec<Vec<Cell>>,
}

/// Ein Stand aller übernommenen Tabellen.
#[derive(Clone, PartialEq, Eq)]
pub struct ServerCopy {
    /// Steigt mit jeder Änderung.
    pub revision: i64,
    pub tables: Vec<TableCopy>,
}

impl Store {
    /// Der Aufbau dieser Datenbank. Nur bei gleichem Aufbau passt eine
    /// [`ServerCopy`].
    pub const SCHEMA_VERSION: i64 = schema::VERSION;

    pub async fn copy_revision(&self) -> Result<i64, StoreError> {
        read_revision(&mut *self.pool.acquire().await?).await
    }

    /// Liest alles, was Server 2 übernehmen muss, in einem Zug.
    pub async fn server_copy(&self) -> Result<ServerCopy, StoreError> {
        let mut transaction = self.pool.begin().await?;
        let revision = read_revision(&mut transaction).await?;
        let mut tables = Vec::with_capacity(COPIED.len());
        for table in COPIED {
            let sql = AssertSqlSafe(format!("SELECT * FROM {table}"));
            let rows = sqlx::query(sql).fetch_all(&mut *transaction).await?;
            tables.push(TableCopy {
                table: (*table).to_owned(),
                rows: rows.iter().map(read_row).collect::<Result<_, _>>()?,
            });
        }
        Ok(ServerCopy { revision, tables })
    }

    /// Ersetzt die eigenen Konten, Rechte und alles Übrige durch die von
    /// Server 1, ganz oder gar nicht.
    ///
    /// Der Absender muss vorher geprüft sein.
    pub async fn replace_with_copy(&self, tables: &[TableCopy]) -> Result<(), StoreError> {
        if !tables
            .iter()
            .map(|copy| copy.table.as_str())
            .eq(COPIED.iter().copied())
        {
            return Err(StoreError::UnusableCopy);
        }
        let mut transaction = self.write().await?;
        for table in COPIED.iter().rev() {
            let sql = AssertSqlSafe(format!("DELETE FROM {table}"));
            sqlx::query(sql).execute(&mut *transaction).await?;
        }
        for TableCopy { table, rows } in tables {
            let columns: i64 = sqlx::query_scalar("SELECT count(*) FROM pragma_table_info(?)")
                .bind(table)
                .fetch_one(&mut *transaction)
                .await?;
            let places = vec!["?"; columns as usize].join(", ");
            // `table` steht in `COPIED`, das ist oben geprüft.
            let sql = format!("INSERT INTO {table} VALUES ({places})");
            for row in rows {
                if row.len() as i64 != columns {
                    return Err(StoreError::UnusableCopy);
                }
                let insert = sqlx::query(AssertSqlSafe(sql.clone()));
                row.iter()
                    .fold(insert, bind_cell)
                    .execute(&mut *transaction)
                    .await?;
            }
        }
        transaction.commit().await?;
        Ok(())
    }
}

/// Zählt ab jetzt jede Änderung an den übernommenen Tabellen.
///
/// Das macht die Datenbank selbst. So muss niemand daran denken, der später
/// etwas an Konten oder Rechten speichert.
pub async fn count_revisions(pool: &SqlitePool) -> Result<(), StoreError> {
    let mut transaction = pool.begin_with("BEGIN IMMEDIATE").await?;
    for table in COPIED {
        for event in ["INSERT", "UPDATE", "DELETE"] {
            let sql = AssertSqlSafe(format!(
                "CREATE TRIGGER IF NOT EXISTS copy_{table}_{event} AFTER {event} ON {table}
                 BEGIN UPDATE copy_revision SET revision = revision + 1; END"
            ));
            sqlx::raw_sql(sql).execute(&mut *transaction).await?;
        }
    }
    transaction.commit().await?;
    Ok(())
}

pub async fn read_revision(connection: &mut SqliteConnection) -> Result<i64, StoreError> {
    Ok(sqlx::query_scalar("SELECT revision FROM copy_revision")
        .fetch_one(connection)
        .await?)
}

fn read_row(row: &SqliteRow) -> Result<Vec<Cell>, StoreError> {
    (0..row.len())
        .map(|index| {
            let value = row.try_get_raw(index)?;
            if value.is_null() {
                return Ok(Cell::Null);
            }
            let kind = value.type_info();
            Ok(match kind.name() {
                "INTEGER" => Cell::Integer(row.try_get(index)?),
                "TEXT" => Cell::Text(row.try_get(index)?),
                "BLOB" => Cell::Blob(row.try_get(index)?),
                other => {
                    let column = row.column(index).name();
                    let text = format!("{column} hat den unerwarteten Typ {other}");
                    return Err(sqlx::Error::Decode(text.into()).into());
                }
            })
        })
        .collect()
}

fn bind_cell<'q>(
    query: Query<'q, Sqlite, SqliteArguments>,
    cell: &'q Cell,
) -> Query<'q, Sqlite, SqliteArguments> {
    match cell {
        Cell::Null => query.bind(None::<i64>),
        Cell::Integer(value) => query.bind(*value),
        Cell::Text(value) => query.bind(value),
        Cell::Blob(value) => query.bind(value.as_slice()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Schlägt bei jeder neuen Tabelle an. Dann muss jemand entscheiden, ob
    /// Server 2 sie braucht.
    #[tokio::test]
    async fn every_table_is_either_copied_or_listed_as_not_copied() {
        let directory = tempfile::TempDir::new().unwrap();
        let store = Store::open(directory.path().join("test.db")).await.unwrap();
        let mut found: Vec<String> = sqlx::query_scalar(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
        )
        .fetch_all(&mut *store.pool.acquire().await.unwrap())
        .await
        .unwrap();
        found.sort_unstable();
        let mut known = [COPIED, NOT_COPIED].concat();
        known.sort_unstable();
        assert_eq!(found, known, "Bitte in COPIED oder NOT_COPIED eintragen");
    }
}
