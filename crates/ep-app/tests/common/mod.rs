//! Ein echter Hauptserver auf diesem Rechner.

#![allow(
    dead_code,
    unused_imports,
    reason = "Tests und Klicktest brauchen Verschiedenes"
)]

mod provider;

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use axum::{
    extract::Request,
    http::header::CONTENT_LENGTH,
    middleware::{Next, from_fn},
};
use ep_server::{AppUpdates, Copier, OidcSettings, SetupCode, backup::BackupStatus, router, serve};
use ep_store::{FileLimits, FileStore, Store};
use tokio::{net::TcpListener, runtime::Runtime};

pub use provider::{browse, browse_through, start_provider, start_provider_behind};

pub struct TestServer {
    /// Zum Beispiel `http://127.0.0.1:12345`.
    pub address: String,
    /// Einmalcode für die Einrichtung.
    pub code: String,
    /// So viele Bytes aus Dateien in Projekten haben die Geräte bisher verlangt.
    pub file_bytes: Arc<AtomicU64>,
    /// Eigene Laufzeit, damit beim Beenden auch offene Verbindungen abreißen,
    /// so wie bei einem echten Programm.
    runtime: Option<Runtime>,
}

impl TestServer {
    /// Startet mit den Daten aus `folder`. Neue Daten sind noch nicht
    /// eingerichtet. Ohne `address` sucht das System einen freien Anschluss.
    pub async fn start(folder: &Path, address: Option<&str>) -> Self {
        Self::launch(folder, address, None, None, None, u64::MAX).await
    }

    /// Startet mit einer Grenze für die Größe einer Datei.
    pub async fn start_with_limit(folder: &Path, address: &str, max_file: u64) -> Self {
        Self::launch(folder, Some(address), None, None, None, max_file).await
    }

    /// Startet mit der Anmeldung über den Anbieter unter `issuer`.
    pub async fn start_with_provider(folder: &Path, address: Option<&str>, issuer: String) -> Self {
        Self::launch(folder, address, Some(issuer), None, None, u64::MAX).await
    }

    /// Wie [`Self::start_with_provider`], aber Browser erreichen den Server unter
    /// `public`.
    pub async fn start_with_provider_behind(
        folder: &Path,
        address: &str,
        issuer: String,
        public: String,
    ) -> Self {
        Self::launch(
            folder,
            Some(address),
            Some(issuer),
            None,
            Some(public),
            u64::MAX,
        )
        .await
    }

    /// Startet mit den Paketen der App aus `app_dir`.
    pub async fn start_with_app_updates(
        folder: &Path,
        address: Option<&str>,
        issuer: Option<String>,
        app_dir: &Path,
    ) -> Self {
        Self::launch(
            folder,
            address,
            issuer,
            Some(app_dir.to_owned()),
            None,
            u64::MAX,
        )
        .await
    }

    async fn launch(
        folder: &Path,
        address: Option<&str>,
        issuer: Option<String>,
        app_dir: Option<PathBuf>,
        public: Option<String>,
        max_file: u64,
    ) -> Self {
        let runtime = Runtime::new().unwrap();
        let address = address.map_or("127.0.0.1:0", |address| {
            address.trim_start_matches("http://")
        });
        let file_bytes = Arc::new(AtomicU64::new(0));
        let running = runtime.spawn(run(
            folder.to_owned(),
            address.to_owned(),
            issuer,
            app_dir,
            public,
            max_file,
            Arc::clone(&file_bytes),
        ));
        let (address, code) = running.await.unwrap();
        Self {
            address,
            code,
            file_bytes,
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
    public: Option<String>,
    max_file: u64,
    file_bytes: Arc<AtomicU64>,
) -> (String, String) {
    let listener = TcpListener::bind(address).await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let store = Store::open(folder.join("server.db")).await.unwrap();
    let limits = FileLimits {
        max_file,
        max_total: u64::MAX,
    };
    let files = FileStore::open(folder.join("files"), limits).unwrap();
    let public = public.as_ref().unwrap_or(&address);
    let login = issuer.map(|issuer| provider::login_config(issuer, public));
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
    let router = router.layer(from_fn(move |request: Request, next: Next| {
        let file_bytes = Arc::clone(&file_bytes);
        async move {
            let is_file = request.uri().path() == "/api/files/content";
            let response = next.run(request).await;
            let length = response.headers().get(CONTENT_LENGTH);
            let length = length.and_then(|length| length.to_str().ok()?.parse().ok());
            if is_file {
                file_bytes.fetch_add(length.unwrap_or(1 << 40), Ordering::Relaxed);
            }
            response
        }
    }));
    tokio::spawn(async move { copier.run().await });
    let forever = std::future::pending();
    tokio::spawn(serve(listener, router, forever, Duration::ZERO));
    (address, code)
}
