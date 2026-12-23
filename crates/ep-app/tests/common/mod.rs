//! Ein echter Hauptserver auf diesem Rechner.

#![allow(
    dead_code,
    unused_imports,
    reason = "Tests und Klicktest brauchen Verschiedenes"
)]

mod provider;

use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use ep_server::{AppUpdates, Copier, OidcSettings, SetupCode, backup::BackupStatus, router, serve};
use ep_store::{FileLimits, FileStore, Store};
use tokio::{net::TcpListener, runtime::Runtime};

pub use provider::{browse, start_provider};

pub struct TestServer {
    /// Zum Beispiel `http://127.0.0.1:12345`.
    pub address: String,
    /// Einmalcode für die Einrichtung.
    pub code: String,
    /// Eigene Laufzeit, damit beim Beenden auch offene Verbindungen abreißen,
    /// so wie bei einem echten Programm.
    runtime: Option<Runtime>,
}

impl TestServer {
    /// Startet mit den Daten aus `folder`. Neue Daten sind noch nicht
    /// eingerichtet. Ohne `address` sucht das System einen freien Anschluss.
    pub async fn start(folder: &Path, address: Option<&str>) -> Self {
        Self::launch(folder, address, None, None).await
    }

    /// Startet mit der Anmeldung über den Anbieter unter `issuer`.
    pub async fn start_with_provider(folder: &Path, issuer: String) -> Self {
        Self::launch(folder, None, Some(issuer), None).await
    }

    /// Startet mit den Paketen der App aus `app_dir`.
    pub async fn start_with_app_updates(
        folder: &Path,
        address: Option<&str>,
        issuer: Option<String>,
        app_dir: &Path,
    ) -> Self {
        Self::launch(folder, address, issuer, Some(app_dir.to_owned())).await
    }

    async fn launch(
        folder: &Path,
        address: Option<&str>,
        issuer: Option<String>,
        app_dir: Option<PathBuf>,
    ) -> Self {
        let runtime = Runtime::new().unwrap();
        let address = address.map_or("127.0.0.1:0", |address| {
            address.trim_start_matches("http://")
        });
        let running = runtime.spawn(run(folder.to_owned(), address.to_owned(), issuer, app_dir));
        let (address, code) = running.await.unwrap();
        Self {
            address,
            code,
            runtime: Some(runtime),
        }
    }

    /// Reißt alle Verbindungen ab und liefert die Adresse für einen Neustart.
    pub async fn stop(mut self) -> String {
        let runtime = self.runtime.take().unwrap();
        let stopping = move || runtime.shutdown_timeout(Duration::from_secs(10));
        tokio::task::spawn_blocking(stopping).await.unwrap();
        std::mem::take(&mut self.address)
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

async fn run(
    folder: PathBuf,
    address: String,
    issuer: Option<String>,
    app_dir: Option<PathBuf>,
) -> (String, String) {
    let listener = TcpListener::bind(address).await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let store = Store::open(folder.join("server.db")).await.unwrap();
    let limits = FileLimits {
        max_file: u64::MAX,
        max_total: u64::MAX,
    };
    let files = FileStore::open(folder.join("files"), limits).unwrap();
    let login = issuer.map(|issuer| provider::login_config(issuer, &address));
    let oidc = OidcSettings::open(store.clone(), &folder, login)
        .await
        .unwrap();
    let copier = Copier::new(store.clone(), files, Arc::clone(&oidc));
    let setup_code = SetupCode::generate();
    let code = setup_code.to_readable();
    let router = router(
        store,
        setup_code,
        oidc,
        Arc::clone(&copier),
        BackupStatus::not_configured().into(),
        ep_server::PushServices::default(),
    );
    let router = match app_dir {
        Some(folder) => {
            let updates = AppUpdates::open(&folder).unwrap().unwrap();
            updates.serve_with(router)
        }
        None => router,
    };
    tokio::spawn(async move { copier.run().await });
    let forever = std::future::pending();
    tokio::spawn(serve(listener, router, forever, Duration::ZERO));
    (address, code)
}
