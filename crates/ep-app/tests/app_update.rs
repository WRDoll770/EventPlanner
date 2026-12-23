//! Die App holt Pakete für Updates vom Hauptserver. Unterschrift und Installation
//! prüfen der Klicktest und `scripts/test-app-update.sh`.

mod common;

use std::fs;

use common::TestServer;
use ep_app::{AppError, Backend, WebFiles};
use ep_json::ServerRequest;
use ep_sync::app_update::AppPackage;
use serde_json::json;
use tempfile::TempDir;

/// Mehr als ein Netzwerkpaket.
const CONTENT: &[u8] = &[7; 300_000];

async fn signed_in(server: &TestServer, folder: &TempDir) -> Backend {
    let backend = Backend::open(folder.path(), WebFiles::default())
        .await
        .unwrap();
    assert_eq!(backend.offered_update().await.unwrap(), None);
    backend.connect(Some(&server.address)).await.unwrap();
    // Ohne Anmeldung verrät der Server nichts, und die App fragt gar nicht erst.
    assert_eq!(backend.offered_update().await.unwrap(), None);
    let password = "nur für Tests erfunden";
    let setup = json!({ "code": server.code, "name": "Kim", "password": password });
    let login = json!({ "name": "Kim", "password": password });
    for (path, body) in [("api/setup", setup), ("api/session", login)] {
        let request = ServerRequest {
            method: "POST".to_owned(),
            path: path.to_owned(),
            body: Some(body.to_string()),
        };
        let answer = backend.request(request).await.unwrap();
        assert!(matches!(answer.status, 200..=299), "{answer:?}");
    }
    backend
}

#[tokio::test]
async fn package_arrives_complete_or_not_at_all() {
    let packages = TempDir::new().unwrap();
    let description = json!({
        "release": "0.1.0+20",
        "commit": null,
        "packages": { "linux-x86_64": { "file": "app.AppImage", "signature": "x" } },
    });
    fs::write(
        packages.path().join("updates.json"),
        description.to_string(),
    )
    .unwrap();
    let file = packages.path().join("app.AppImage");
    fs::write(&file, CONTENT).unwrap();
    let (data, folder) = (TempDir::new().unwrap(), TempDir::new().unwrap());
    let server = TestServer::start_with_app_updates(data.path(), None, None, packages.path()).await;
    let backend = signed_in(&server, &folder).await;

    let offer = backend.offered_update().await.unwrap().unwrap();
    assert_eq!(offer.release, "0.1.0+20");
    let package = &offer.packages["linux-x86_64"];
    assert_eq!(package.size, CONTENT.len() as u64);
    assert_eq!(backend.download_package(package).await.unwrap(), CONTENT);

    let with = |file: &str, size: u64| AppPackage {
        file: file.to_owned(),
        size,
        ..package.clone()
    };
    let real = CONTENT.len() as u64;
    for wrong in [
        with("app.AppImage", real - 1),
        with("app.AppImage", real + 1),
        with("fehlt", real),
    ] {
        let answer = backend.download_package(&wrong).await;
        assert!(
            matches!(answer, Err(AppError::IncompletePackage)),
            "{wrong:?}: {answer:?}"
        );
    }
    for wrong in [with("../session", real), with("app.AppImage", 300_000_001)] {
        let answer = backend.download_package(&wrong).await;
        assert!(matches!(answer, Err(AppError::NoPlanner)), "{wrong:?}");
    }

    server.stop().await;
    let answer = backend.offered_update().await;
    assert!(matches!(answer, Err(AppError::Http(_))), "{answer:?}");
}

#[tokio::test]
async fn server_without_packages_offers_nothing() {
    let (data, folder) = (TempDir::new().unwrap(), TempDir::new().unwrap());
    let server = TestServer::start(data.path(), None).await;
    let backend = signed_in(&server, &folder).await;
    assert_eq!(backend.offered_update().await.unwrap(), None);
}
