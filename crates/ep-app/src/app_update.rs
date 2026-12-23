//! Holt neue Pakete der App vom Hauptserver. Prüfen und installieren ist Sache von
//! `window::update`. Den Ablauf beschreibt `docs/APP-UPDATES.md`.

use ep_sync::app_update::{AppPackage, AppUpdate, PATH, is_plain_file_name};

use crate::{AppError, Backend, saved::Saved, temp_server::TempServerStatus};

/// Mehr lädt die App nicht in den Speicher. Pakete haben um die 100 MB.
const LARGEST_PACKAGE: u64 = 1_000_000_000;

impl Backend {
    /// Die Pakete, die der Server gerade anbietet. `None`, wenn es keine gibt oder
    /// niemand angemeldet ist.
    ///
    /// Ob sie neuer sind und echt, ist damit noch nicht gesagt.
    pub async fn offered_update(&self) -> Result<Option<AppUpdate>, AppError> {
        let Some((server, session)) = self.signed_in_server().await else {
            return Ok(None);
        };
        self.0.http.find(&server, &session, PATH).await
    }

    /// Lädt ein Paket aus [`Self::offered_update`].
    pub async fn download_package(&self, package: &AppPackage) -> Result<Vec<u8>, AppError> {
        if !is_plain_file_name(&package.file) || package.size > LARGEST_PACKAGE {
            return Err(AppError::NoPlanner);
        }
        let (server, session) = self.signed_in_server().await.ok_or(AppError::NotSignedIn)?;
        let path = format!("{PATH}/{}", package.file);
        let http = &self.0.http;
        http.download(&server, &session, &path, package.size).await
    }

    /// Ein Neustart risse andere heraus, die über diesen PC arbeiten oder von ihm
    /// laden.
    pub async fn check_may_restart(&self) -> Result<(), AppError> {
        if self.is_sharing().await {
            return Err(AppError::RestartWhileSharing);
        }
        match self.temp_server().await {
            Some(overview) if overview.status == TempServerStatus::Hosting => {
                Err(AppError::RestartWhileHosting)
            }
            _ => Ok(()),
        }
    }

    async fn signed_in_server(&self) -> Option<(String, String)> {
        match &self.0.current.read().await.saved {
            Saved::Server {
                address,
                login: Some(login),
            } => Some((address.clone(), login.session.clone())),
            _ => None,
        }
    }
}
