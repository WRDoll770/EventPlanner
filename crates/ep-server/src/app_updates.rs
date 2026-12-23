//! Liefert die Pakete der Desktop-App aus, damit sie sich von diesem Server
//! aktualisieren kann. Den Ablauf beschreibt `docs/APP-UPDATES.md`.
//!
//! Der Server prüft die Unterschriften nicht und kann selbst keine erstellen. Das
//! Prüfen ist Sache der App.

use std::{
    error::Error,
    fmt, fs, io,
    path::{Path, PathBuf},
    sync::Arc,
};

use axum::{
    Extension, Json, Router,
    extract::{Path as UrlPath, Request},
    http::{Method, StatusCode},
    response::{IntoResponse, Response},
};
use ep_share_relay::attachment;
use ep_sync::app_update::{AppUpdate, PATH, is_plain_file_name};
use ep_version::Release;
use tower_http::services::ServeFile;

use crate::{auth::SignedIn, error::ApiError, server::Endpoint};

const DESCRIPTION: &str = "updates.json";

/// Ein Ordner mit fertigen Paketen und ihrer Beschreibung.
#[derive(Debug)]
pub struct AppUpdates {
    folder: PathBuf,
    update: AppUpdate,
}

impl AppUpdates {
    /// `None`, wenn in dem Ordner keine Beschreibung liegt. Dann bietet der Server
    /// keine Updates an.
    pub fn open(folder: &Path) -> Result<Option<Self>, AppUpdatesError> {
        let text = match fs::read_to_string(folder.join(DESCRIPTION)) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(AppUpdatesError::Read(DESCRIPTION.to_owned(), error)),
        };
        let mut update: AppUpdate =
            serde_json::from_str(&text).map_err(AppUpdatesError::Unreadable)?;
        if update.release.parse::<Release>().is_err() {
            return Err(AppUpdatesError::Release(update.release));
        }
        for package in update.packages.values_mut() {
            if !is_plain_file_name(&package.file) {
                return Err(AppUpdatesError::FileName(package.file.clone()));
            }
            // Fällt so beim Start auf und nicht erst beim ersten Update.
            package.size = fs::metadata(folder.join(&package.file))
                .map_err(|error| AppUpdatesError::Read(package.file.clone(), error))?
                .len();
        }
        Ok(Some(Self {
            folder: folder.to_owned(),
            update,
        }))
    }

    /// Der Stand, auf den Apps mit diesen Paketen kommen.
    pub fn release(&self) -> &str {
        &self.update.release
    }

    /// Bietet die Pakete unter den Adressen von `router` an.
    pub fn serve_with(self, router: Router) -> Router {
        router.layer(Extension(Arc::new(self)))
    }
}

pub fn endpoints() -> [Endpoint; 2] {
    [
        Endpoint::new(Method::GET, PATH, describe),
        Endpoint::new(Method::GET, "/api/app-update/{file}", download),
    ]
}

type Offered = Option<Extension<Arc<AppUpdates>>>;

/// Nur für Angemeldete, wie die Version des Servers.
async fn describe(_: SignedIn, updates: Offered) -> Response {
    match updates {
        Some(Extension(updates)) => Json(&updates.update).into_response(),
        None => StatusCode::NO_CONTENT.into_response(),
    }
}

/// Liefert nur Dateien, die in der Beschreibung stehen.
async fn download(
    _: SignedIn,
    updates: Offered,
    UrlPath(file): UrlPath<String>,
    request: Request,
) -> Result<Response, ApiError> {
    let Some(Extension(updates)) = updates else {
        return Err(ApiError::UnknownFile);
    };
    let mut packages = updates.update.packages.values();
    let package = packages
        .find(|package| package.file == file)
        .ok_or(ApiError::UnknownFile)?;
    let served = ServeFile::new(updates.folder.join(&package.file))
        .try_call(request)
        .await
        .map_err(|error| ApiError::internal(&error))?;
    let mut response = served.into_response();
    response
        .headers_mut()
        .extend(attachment::headers(&package.file));
    Ok(response)
}

/// Warum sich die Pakete nicht anbieten lassen.
#[derive(Debug)]
pub enum AppUpdatesError {
    Read(String, io::Error),
    Unreadable(serde_json::Error),
    Release(String),
    FileName(String),
}

impl fmt::Display for AppUpdatesError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read(file, _) => write!(f, "{file} lässt sich nicht lesen"),
            Self::Unreadable(_) => write!(f, "{DESCRIPTION} ist beschädigt"),
            Self::Release(release) => {
                write!(f, "In {DESCRIPTION} steht kein gültiger Stand: {release}")
            }
            Self::FileName(file) => {
                write!(
                    f,
                    "In {DESCRIPTION} steht ein unerlaubter Dateiname: {file}"
                )
            }
        }
    }
}

impl Error for AppUpdatesError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Read(_, error) => Some(error),
            Self::Unreadable(error) => Some(error),
            Self::Release(_) | Self::FileName(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use tempfile::TempDir;

    use super::*;

    fn folder(description: &str) -> TempDir {
        let folder = TempDir::new().unwrap();
        fs::write(folder.path().join(DESCRIPTION), description).unwrap();
        fs::write(folder.path().join("app.exe"), "12345").unwrap();
        folder
    }

    fn description(release: &str, file: &str) -> String {
        let package = json!({ "file": file, "signature": "x" });
        json!({
            "release": release,
            "commit": "1a2b3c4",
            "packages": { "windows-x86_64-nsis": package },
        })
        .to_string()
    }

    #[test]
    fn folder_without_description_offers_nothing() {
        assert!(
            AppUpdates::open(TempDir::new().unwrap().path())
                .unwrap()
                .is_none()
        );
        assert!(
            AppUpdates::open(Path::new("/gibt/es/nicht"))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn size_comes_from_the_file() {
        let folder = folder(&description("0.1.0+5", "app.exe"));
        let updates = AppUpdates::open(folder.path()).unwrap().unwrap();
        assert_eq!(updates.release(), "0.1.0+5");
        assert_eq!(updates.update.packages["windows-x86_64-nsis"].size, 5);
    }

    #[test]
    fn unusable_descriptions_are_reported() {
        let problem = |text: &str| {
            let folder = folder(text);
            AppUpdates::open(folder.path()).unwrap_err().to_string()
        };
        assert!(problem("{").contains("beschädigt"));
        assert!(problem(&description("0.1.0", "app.exe")).contains("kein gültiger Stand"));
        assert!(problem(&description("0.1.0+5", "../app.exe")).contains("Dateiname"));
        assert!(problem(&description("0.1.0+5", "fehlt.exe")).contains("fehlt.exe"));
    }
}
