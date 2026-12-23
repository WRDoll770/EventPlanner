use std::error::Error;

use ep_store::{Store, needs_migration};

use crate::DataDir;

/// Ob vor dem Öffnen der Datenbank ein Backup nötig ist.
///
/// Das ist so, wenn zuletzt eine andere Version des Servers lief oder diese hier
/// die Datenbank umbauen würde. Danach käme die alte Version womöglich nicht
/// mehr mit den Daten zurecht.
pub async fn backup_is_needed(data: &DataDir, version: &str) -> Result<bool, Box<dyn Error>> {
    if !data.database().exists() {
        return Ok(false);
    }
    if data.last_version()?.as_deref() != Some(version) {
        return Ok(true);
    }
    Ok(needs_migration(&data.database()).await?)
}

/// Öffnet die Datenbank und merkt sich, welche Version sie benutzt.
pub async fn open_database(data: &DataDir, version: &str) -> Result<Store, Box<dyn Error>> {
    let store = Store::open(data.database()).await?;
    if data.last_version()?.as_deref() != Some(version) {
        data.set_last_version(version)?;
    }
    Ok(store)
}
