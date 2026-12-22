//! Der Befehl `ep-server reset-admin-password`.

use std::{
    error::Error,
    io::{self, IsTerminal},
};

use ep_core::AccountName;
use ep_store::{Store, needs_migration};

use crate::{Config, auth::Password, data_dir::DATABASE};

const NOT_SET_UP: &str = "Der Server ist noch nicht eingerichtet, es gibt keinen lokalen Admin";
const OUTDATED: &str = "Die Datenbank stammt von einer älteren Version. Starte zuerst den Server, \
                        er macht ein Backup und stellt sie um";

/// Fragt nach einem neuen Passwort für den vorhandenen lokalen Admin und meldet
/// alle seine Geräte ab. Einen neuen Admin legt das nie an.
///
/// Der Server darf dabei weiterlaufen. Wer den Befehl ausführen kann, hat auch
/// Zugriff auf die Datenbank. Deshalb fragt er nicht nach dem alten Passwort.
pub async fn reset_admin_password(config: &Config) -> Result<(), Box<dyn Error>> {
    // `Store::open` legte sonst eine leere Datenbank an.
    let database = config.data_dir.join(DATABASE);
    if !database.is_file() {
        return Err(NOT_SET_UP.into());
    }
    // `Store::open` baute sie sonst um, ohne dass es vorher ein Backup gibt.
    if needs_migration(&database).await? {
        return Err(OUTDATED.into());
    }
    let store = Store::open(database).await?;
    let admin = store.local_admin().await?.ok_or(NOT_SET_UP)?;

    let password = Password::from(read_password(&admin.name)?);
    if !password.has_valid_length() {
        return Err("Das Passwort muss 12 bis 256 Zeichen lang sein".into());
    }
    // Wer den Befehl ausführt, ist der Admin selbst.
    let is_temporary = false;
    if !store
        .reset_password(admin.id, &password.hash()?, is_temporary)
        .await?
    {
        return Err(NOT_SET_UP.into());
    }
    store.close().await;
    println!(
        "Das Passwort von „{}“ ist geändert. Alle Geräte dieses Kontos sind abgemeldet.",
        admin.name.as_str()
    );
    Ok(())
}

/// Im Terminal bleibt die Eingabe unsichtbar und wird wiederholt, weil niemand
/// einen Tippfehler sähe. Sonst zählt die erste Zeile der Eingabe.
fn read_password(name: &AccountName) -> Result<String, Box<dyn Error>> {
    if !io::stdin().is_terminal() {
        let mut line = String::new();
        io::stdin().read_line(&mut line)?;
        let line = line.strip_suffix('\n').unwrap_or(&line);
        return Ok(line.strip_suffix('\r').unwrap_or(line).to_owned());
    }
    let prompt = format!("Neues Passwort für „{}“: ", name.as_str());
    let password = rpassword::prompt_password(prompt)?;
    if rpassword::prompt_password("Noch einmal: ")? != password {
        return Err("Die beiden Eingaben sind verschieden. Es wurde nichts geändert".into());
    }
    Ok(password)
}
