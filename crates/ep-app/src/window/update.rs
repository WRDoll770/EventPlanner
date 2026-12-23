//! Sucht Updates der App und installiert sie auf Wunsch.
//!
//! Das Paket muss für den angebotenen Stand unterschrieben sein. Der Server kann
//! deshalb weder ein eigenes Paket unterschieben noch ein altes als neu ausgeben.

use ep_json::AvailableUpdate;
use ep_sync::app_update::{AppPackage, AppUpdate};
use ep_version::Release;
use serde_json::json;
use tauri::{AppHandle, State, Url, async_runtime::spawn_blocking};
use tauri_plugin_updater::{Error, Update, UpdaterExt};

use super::{Data, Reply, System, Updates, text};
use crate::Backend;

/// Das Plugin verlangt eine Adresse, fragt hier aber nie selbst.
const UNUSED_ADDRESS: &str = "https://localhost/";

/// Ein neuerer Stand auf dem Server. `None`, wenn es keinen gibt.
#[tauri::command]
pub async fn find_update(
    app: AppHandle,
    data: State<'_, Data>,
    system: State<'_, System>,
) -> Reply<Option<AvailableUpdate>> {
    let backend = data.backend(&app).await?;
    let found = find(&app, backend, system.updates).await?;
    Ok(found.map(|found| AvailableUpdate {
        release: found.offer.release,
        commit: found.offer.commit,
    }))
}

/// Lädt das neueste Paket, prüft es, installiert es und startet die App neu.
#[tauri::command]
pub async fn install_update(
    app: AppHandle,
    data: State<'_, Data>,
    system: State<'_, System>,
) -> Reply<()> {
    let backend = data.backend(&app).await?;
    text(backend.check_may_restart().await)?;
    let found = find(&app, backend, system.updates).await?;
    let found = found.ok_or("Der Server bietet kein neueres Update mehr an.")?;
    let content = text(backend.download_package(&found.package).await)?;
    // Der Download kann lange dauern.
    text(backend.check_may_restart().await)?;
    // Prüft zuerst die Unterschrift. Unter Windows endet die App schon hier, und das
    // Installationsprogramm startet sie neu.
    let installing = spawn_blocking(move || found.update.install(content)).await;
    installing
        .map_err(|error| error.to_string())?
        .map_err(|error| explain(&error))?;
    app.request_restart();
    Ok(())
}

struct Found {
    offer: AppUpdate,
    package: AppPackage,
    update: Update,
}

async fn find(app: &AppHandle, backend: &Backend, updates: Updates) -> Reply<Option<Found>> {
    let (Some(key), Some(current)) = (updates.key, updates.current) else {
        return Ok(None);
    };
    let Some(offer) = text(backend.offered_update().await)? else {
        return Ok(None);
    };
    match select(app, &offer, key, current) {
        Ok(Some((update, package))) => Ok(Some(Found {
            offer,
            package,
            update,
        })),
        // Für dieses System oder diese Art der Installation gibt es kein Paket.
        Ok(None) | Err(Error::TargetNotFound(_) | Error::TargetsNotFound(_)) => Ok(None),
        Err(error) => Err(explain(&error)),
    }
}

/// Wählt das Paket, das zu dieser Installation passt, wenn es neuer ist.
fn select(
    app: &AppHandle,
    offer: &AppUpdate,
    key: &str,
    current: Release,
) -> Result<Option<(Update, AppPackage)>, Error> {
    let unused = Url::parse(UNUSED_ADDRESS)?;
    let platforms = offer.packages.iter().map(|(target, package)| {
        // Am Namen ist das gewählte Paket unten wiederzuerkennen.
        let mut url = unused.clone();
        url.set_path(target);
        let platform = json!({ "url": url, "signature": package.signature });
        (target.clone(), platform)
    });
    let description = json!({
        "version": offer.release,
        "platforms": platforms.collect::<serde_json::Map<_, _>>(),
    });
    let update = app
        .updater_builder()
        .pubkey(key)
        .endpoints(vec![unused.clone()])?
        .version_comparator(move |_, offered| {
            let offered = offered.version.to_string().parse::<Release>();
            offered.is_ok_and(|offered| offered > current)
        })
        .build()?
        .restore_update(description)?;
    Ok(update.and_then(|update| {
        let target = update.download_url.path().trim_start_matches('/');
        let package = offer.packages.get(target)?.clone();
        Some((update, package))
    }))
}

fn explain(error: &Error) -> String {
    match error {
        Error::Minisign(_)
        | Error::Base64(_)
        | Error::SignatureUtf8(_)
        | Error::MissingSignedVersion
        | Error::SignedVersionMismatch { .. } => {
            "Das Update ist nicht richtig unterschrieben und wurde nicht installiert. Sag der \
             Person Bescheid, die den Server betreut."
                .to_owned()
        }
        _ => format!("Das Update ließ sich nicht installieren: {error}"),
    }
}
