//! Prüft eine ganze Datenbank, zum Beispiel aus einem Backup.

use ep_core::{Mutes, ReadMarks, WallTime};
use futures_util::TryStreamExt;
use sqlx::Row;

use crate::{
    Store, StoreError,
    accounts::{read_id, read_login},
    app_passwords::{read_app_password, read_owner},
    chat_state::read_state,
    encoding::{read_change, read_decision},
    file_links::read_link,
    refusals,
    sync::read_key,
    uploaded_contents::read_upload,
};

/// So viele Bestätigungen liest die Prüfung auf einmal.
const PAGE: u32 = 1000;

impl Store {
    /// Prüft die ganze Datei und liest alles einmal so, wie der Server es tut.
    ///
    /// Das dauert bei vielen Änderungen lange, braucht aber wenig
    /// Arbeitsspeicher. Gedacht ist es für den Test eines Backups.
    ///
    /// Nicht gelesen werden Tabellen, die der Server nach dem Einspielen nicht
    /// braucht: Sitzungen, weil man sich neu anmelden kann, Schlüssel der
    /// Geräte, weil er sie nur sammelt, die Browser für den Push-Dienst,
    /// weil man sie wieder einschalten kann, die Liste der Apps und ihre Schlüssel für
    /// Direktnachrichten, weil sie sich wieder melden, und was es nur auf Geräten gibt.
    pub async fn check_everything(&self) -> Result<(), StoreError> {
        self.check_file().await?;
        self.check_entries().await?;
        self.check_accounts().await?;

        self.oidc_settings().await?;
        self.local_address().await?;
        self.server_lists().await?;
        self.copy_revision().await?;
        self.data_state().await?;
        self.temp_server(WallTime::from_unix_millis(0)).await?;
        self.known_lan_secret().await?;
        if let Some(row) = sqlx::query("SELECT secret FROM own_key")
            .fetch_optional(&mut *self.pool.acquire().await?)
            .await?
        {
            read_key(&row, "secret")?;
        }
        Ok(())
    }

    async fn check_file(&self) -> Result<(), StoreError> {
        // Liefert „ok“ oder je Zeile einen Fehler. Der erste reicht.
        let detail: String = sqlx::query_scalar("PRAGMA integrity_check(1)")
            .fetch_one(&mut *self.pool.acquire().await?)
            .await?;
        if detail != "ok" {
            return Err(StoreError::Corrupt { detail });
        }
        // Verweise prüft `integrity_check` nicht. Fehlt zum Beispiel das Konto
        // des lokalen Admins, wäre die Einrichtung geschlossen, aber niemand Admin.
        if let Some(row) = sqlx::query("PRAGMA foreign_key_check")
            .fetch_optional(&mut *self.pool.acquire().await?)
            .await?
        {
            let (table, parent): (&str, &str) = (row.try_get("table")?, row.try_get("parent")?);
            return Err(StoreError::Corrupt {
                detail: format!("In {table} fehlt ein Eintrag aus {parent}"),
            });
        }
        Ok(())
    }

    async fn check_entries(&self) -> Result<(), StoreError> {
        let mut connection = self.pool.acquire().await?;
        let mut rows = sqlx::query("SELECT * FROM changes").fetch(&mut *connection);
        while let Some(row) = rows.try_next().await? {
            read_change(&row)?;
        }
        drop(rows);
        let mut rows = sqlx::query("SELECT * FROM decisions").fetch(&mut *connection);
        while let Some(row) = rows.try_next().await? {
            read_decision(&row)?;
        }
        drop(rows);
        drop(connection);
        let mut last = 0;
        while let Some(confirmation) = self.confirmations_after(last, PAGE).await?.last() {
            last = confirmation.place.number;
        }
        // Meistens leer. Nur Server 2 braucht sie, bis Server 1 alles zurückhat.
        self.former_confirmations(u32::MAX).await?;
        Ok(())
    }

    async fn check_accounts(&self) -> Result<(), StoreError> {
        // Auch Rechte und Anmeldungen über einen OIDC-Anbieter.
        self.accounts().await?;
        // Auch gelöschte Konten, denn ihre Namen stehen im Verlauf.
        self.account_names().await?;
        self.initial_setup().await?;
        self.permission_changes(None, u32::MAX).await?;
        self.check_project_access().await?;
        self.check_project_access_log().await?;

        let logins = sqlx::query(
            "SELECT id, name, name_key, password_hash, temporary
             FROM local_logins JOIN accounts ON id = account",
        )
        .fetch_all(&mut *self.pool.acquire().await?)
        .await?;
        for row in &logins {
            // Der Server sucht Konten über `name_key`.
            if read_login(row)?.name.key() != row.try_get::<&str, _>("name_key")? {
                return Err(StoreError::DamagedAccount { column: "name_key" });
            }
        }

        let app_passwords = sqlx::query(
            "SELECT user_name, label, created_at, password_hash, id, name,
                    issuer, access_role, admin_role
             FROM app_passwords JOIN accounts ON id = app_passwords.account
             LEFT JOIN oidc_logins ON id = oidc_logins.account",
        )
        .fetch_all(&mut *self.pool.acquire().await?)
        .await?;
        for row in &app_passwords {
            read_app_password(row)?;
            read_owner(row)?;
        }

        let calendar_links = sqlx::query(
            "SELECT token_hash AS password_hash, id, name, issuer, access_role, admin_role
             FROM calendar_links JOIN accounts ON id = calendar_links.account
             LEFT JOIN oidc_logins ON id = oidc_logins.account",
        )
        .fetch_all(&mut *self.pool.acquire().await?)
        .await?;
        for row in &calendar_links {
            read_owner(row)?;
        }

        let shares = sqlx::query("SELECT project, entry, account FROM file_shares")
            .fetch_all(&mut *self.pool.acquire().await?)
            .await?;
        for row in &shares {
            for column in ["project", "entry", "account"] {
                read_id(row, column)?;
            }
        }

        let links = sqlx::query("SELECT * FROM file_links")
            .fetch_all(&mut *self.pool.acquire().await?)
            .await?;
        for row in &links {
            read_link(row)?;
        }

        let uploads = sqlx::query("SELECT * FROM uploaded_contents")
            .fetch_all(&mut *self.pool.acquire().await?)
            .await?;
        for row in &uploads {
            read_upload(row)?;
        }

        let refusals = sqlx::query("SELECT * FROM refusals")
            .fetch_all(&mut *self.pool.acquire().await?)
            .await?;
        for row in &refusals {
            refusals::read_row(row)?;
        }

        for row in &sqlx::query("SELECT state FROM chat_mutes")
            .fetch_all(&mut *self.pool.acquire().await?)
            .await?
        {
            read_state::<Mutes>(row)?;
        }
        for row in &sqlx::query("SELECT state FROM chat_reads")
            .fetch_all(&mut *self.pool.acquire().await?)
            .await?
        {
            read_state::<ReadMarks>(row)?;
        }
        Ok(())
    }
}
