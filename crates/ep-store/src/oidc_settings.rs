use sqlx::{Row, SqliteConnection, sqlite::SqliteRow};

use crate::{Store, StoreError};

/// Einstellungen für die Anmeldung über einen OIDC-Anbieter wie Keycloak.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OidcSettings {
    pub issuer: String,
    pub client_id: String,
    /// Verschlüsselt der Aufrufer. Der Schlüssel gehört nicht in die Datenbank.
    pub encrypted_client_secret: Option<Vec<u8>>,
    /// Ohne Leerzeichen, weil es die Adressen in der Datenbank trennt.
    pub redirect_urls: Vec<String>,
    /// Nur damit oder mit der Adminrolle darf sich jemand anmelden.
    pub access_role: Option<String>,
    pub admin_role: Option<String>,
    pub roles_claim: String,
}

/// Was eine gelungene Probeanmeldung ergeben hat.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OidcTrial {
    /// Der erkannte Name.
    pub name: String,
    pub has_admin_role: bool,
}

/// Alles, was zur Anmeldung über einen OIDC-Anbieter gespeichert ist.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SavedOidcSettings {
    /// Danach richtet sich der Server gerade. Fehlt, wenn die Anmeldung
    /// abgeschaltet oder noch nie eingerichtet ist.
    pub active: Option<OidcSettings>,
    /// Gespeichert, aber noch nicht aktiv, mit dem Ergebnis der Probeanmeldung.
    pub draft: Option<(OidcSettings, Option<OidcTrial>)>,
}

impl Store {
    /// Die gespeicherten Einstellungen. Sind beide leer, wurde noch nie etwas
    /// gespeichert.
    pub async fn oidc_settings(&self) -> Result<SavedOidcSettings, StoreError> {
        let mut saved = SavedOidcSettings::default();
        let rows = sqlx::query("SELECT * FROM oidc_settings")
            .fetch_all(&mut *self.pool.acquire().await?)
            .await?;
        for row in rows {
            let settings = read_settings(&row)?;
            if row.try_get::<&str, _>("state")? == "active" {
                saved.active = Some(settings);
            } else {
                saved.draft = Some((settings, read_trial(&row)?));
            }
        }
        Ok(saved)
    }

    /// Ersetzt alle Einstellungen, ganz oder gar nicht. Mit `end_sessions` enden
    /// zugleich alle Sitzungen, die über einen OIDC-Anbieter begonnen haben.
    pub async fn save_oidc_settings(
        &self,
        saved: &SavedOidcSettings,
        end_sessions: bool,
    ) -> Result<(), StoreError> {
        let mut transaction = self.write().await?;
        sqlx::query("DELETE FROM oidc_settings")
            .execute(&mut *transaction)
            .await?;
        if let Some(settings) = &saved.active {
            insert(&mut transaction, "active", settings, None).await?;
        }
        if let Some((settings, trial)) = &saved.draft {
            insert(&mut transaction, "draft", settings, trial.as_ref()).await?;
        }
        if end_sessions {
            sqlx::query("DELETE FROM sessions WHERE account IN (SELECT account FROM oidc_logins)")
                .execute(&mut *transaction)
                .await?;
        }
        transaction.commit().await?;
        Ok(())
    }
}

async fn insert(
    connection: &mut SqliteConnection,
    state: &str,
    settings: &OidcSettings,
    trial: Option<&OidcTrial>,
) -> Result<(), StoreError> {
    sqlx::query(
        "INSERT INTO oidc_settings (state, issuer, client_id, client_secret, redirect_urls,
                                    access_role, admin_role, roles_claim, trial_name,
                                    trial_has_admin_role)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(state)
    .bind(&settings.issuer)
    .bind(&settings.client_id)
    .bind(&settings.encrypted_client_secret)
    .bind(settings.redirect_urls.join(" "))
    .bind(&settings.access_role)
    .bind(&settings.admin_role)
    .bind(&settings.roles_claim)
    .bind(trial.map(|trial| &trial.name))
    .bind(trial.map(|trial| trial.has_admin_role))
    .execute(connection)
    .await?;
    Ok(())
}

fn read_settings(row: &SqliteRow) -> Result<OidcSettings, StoreError> {
    let redirect_urls: &str = row.try_get("redirect_urls")?;
    Ok(OidcSettings {
        issuer: row.try_get("issuer")?,
        client_id: row.try_get("client_id")?,
        encrypted_client_secret: row.try_get("client_secret")?,
        redirect_urls: redirect_urls.split(' ').map(str::to_owned).collect(),
        access_role: row.try_get("access_role")?,
        admin_role: row.try_get("admin_role")?,
        roles_claim: row.try_get("roles_claim")?,
    })
}

fn read_trial(row: &SqliteRow) -> Result<Option<OidcTrial>, StoreError> {
    let Some(name) = row.try_get("trial_name")? else {
        return Ok(None);
    };
    Ok(Some(OidcTrial {
        name,
        has_admin_role: row.try_get("trial_has_admin_role")?,
    }))
}
