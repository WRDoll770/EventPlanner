use std::path::Path;

use sqlx::{Connection, SqliteConnection, sqlite::SqliteConnectOptions};

use crate::{StoreError, schema};

/// Schreibt eine Kopie der Datenbank nach `target`.
///
/// Die Kopie zeigt genau einen Zeitpunkt, auch wenn währenddessen gespeichert
/// wird. `target` darf es noch nicht geben. Bei einem Fehler kann dort ein
/// unvollständiger Rest liegen.
///
/// Anders als [`crate::Store::open`] baut dieser Aufruf eine ältere Datenbank
/// nicht um. So lässt sie sich vorher sichern.
pub async fn snapshot(database: &Path, target: &Path) -> Result<(), StoreError> {
    let mut connection = connect(database).await?;
    // SQLite nähme auch eine leere Datei an und schriebe hinein.
    if target.exists() {
        return Err(sqlx::Error::Io(std::io::ErrorKind::AlreadyExists.into()).into());
    }
    let target = target
        .to_str()
        .ok_or_else(|| sqlx::Error::Configuration("Der Pfad enthält ungültige Zeichen".into()))?;
    sqlx::query("VACUUM INTO ?")
        .bind(target)
        .execute(&mut connection)
        .await?;
    connection.close().await?;
    Ok(())
}

/// Ob [`crate::Store::open`] diese Datenbank auf eine neue Version umbauen würde.
pub async fn needs_migration(database: &Path) -> Result<bool, StoreError> {
    let mut connection = connect(database).await?;
    let outdated = schema::is_outdated(&mut connection).await?;
    connection.close().await?;
    Ok(outdated)
}

/// Legt eine fehlende Datenbank nicht an.
async fn connect(database: &Path) -> Result<SqliteConnection, StoreError> {
    let options = SqliteConnectOptions::new().filename(database);
    Ok(SqliteConnection::connect_with(&options).await?)
}
