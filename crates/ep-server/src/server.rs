use std::{io, sync::Arc, time::Duration};

use axum::{
    Router,
    extract::{Request, State},
    handler::Handler,
    http::{
        HeaderValue, Method, StatusCode,
        header::{CACHE_CONTROL, UPGRADE},
    },
    middleware::{Next, from_fn, from_fn_with_state},
    response::{IntoResponse, Response},
    routing::{MethodFilter, MethodRouter, any, on},
};
use ep_store::Store;
use tokio::{net::TcpListener, sync::oneshot, time::timeout};
use tracing::{error, info, warn};

use crate::{
    app_updates,
    auth::{self, Auth, OidcSettings, SetupCode},
    backup::{self, BackupStatus},
    caldav,
    error::ApiError,
    files::{self, Uploads},
    main_servers::{self, Copier, Receiving, only_on_first},
    sync::{self, SyncState},
    temp_server,
    temp_share::{self, Relay},
    version,
};

/// So lange darf die Datenbank für die Statusabfrage brauchen.
const DATABASE_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Clone)]
pub struct AppState {
    pub store: Store,
    pub auth: Arc<Auth>,
    pub sync: Arc<SyncState>,
    pub copier: Arc<Copier>,
    pub receiving: Arc<Receiving>,
    pub backups: Arc<BackupStatus>,
    pub uploads: Arc<Uploads>,
    pub temp_shares: Arc<Relay>,
}

/// Eine Adresse des Servers mit der Funktion, die sie beantwortet.
pub struct Endpoint {
    pub path: &'static str,
    handler: MethodRouter<AppState>,
}

impl Endpoint {
    pub fn new<T: 'static>(
        method: Method,
        path: &'static str,
        handler: impl Handler<T, AppState>,
    ) -> Self {
        let filter = MethodFilter::try_from(method).expect("die Methode ist bekannt");
        Self {
            path,
            handler: on(filter, handler),
        }
    }

    /// Eine Adresse, die auch Methoden wie `PROPFIND` selbst unterscheidet.
    pub fn any<T: 'static>(path: &'static str, handler: impl Handler<T, AppState>) -> Self {
        Self {
            path,
            handler: any(handler),
        }
    }
}

/// Alle Adressen des Servers. Neue gehören hierher, dann prüft der Test
/// `no_endpoint_makes_an_admin` sie automatisch mit.
pub fn endpoints() -> Vec<Endpoint> {
    let mut endpoints = vec![Endpoint::new(Method::GET, "/health", health)];
    endpoints.extend(auth::endpoints());
    endpoints.push(sync::endpoint());
    endpoints.extend(caldav::endpoints());
    endpoints.extend(main_servers::endpoints());
    endpoints.extend(files::endpoints());
    endpoints.extend(temp_server::endpoints());
    endpoints.push(backup::endpoint());
    endpoints.extend(backup::drive_endpoints());
    endpoints.push(version::endpoint());
    endpoints.extend(app_updates::endpoints());
    endpoints.extend(temp_share::endpoints());
    endpoints
}

/// Beantwortet alle Anfragen. Der Einmalcode gilt nur, solange der Server noch
/// nicht eingerichtet ist.
///
/// Damit Server 2 seine Kopie bekommt, muss daneben [`Copier::run`] laufen.
pub fn router(
    store: Store,
    setup_code: SetupCode,
    oidc: Arc<OidcSettings>,
    copier: Arc<Copier>,
    backups: Arc<BackupStatus>,
) -> Router {
    let state = AppState {
        store,
        auth: Arc::new(Auth::new(setup_code, oidc)),
        sync: Arc::new(SyncState::new()),
        copier,
        receiving: Arc::new(Receiving::new()),
        backups,
        uploads: Arc::default(),
        temp_shares: Arc::default(),
    };
    endpoints()
        .into_iter()
        .fold(Router::new(), |router, endpoint| {
            router.route(endpoint.path, endpoint.handler)
        })
        .layer(from_fn_with_state(state.clone(), only_on_first))
        .layer(from_fn(protect))
        .with_state(state)
}

/// Lehnt Änderungen ab, die eine fremde Website im Browser der angemeldeten
/// Person auslöst, und hält Antworten aus Zwischenspeichern heraus.
async fn protect(request: Request, next: Next) -> Response {
    // Diese Angabe setzt der Browser selbst, eine Website kann sie nicht
    // fälschen. Programme ohne Browser schicken sie nicht mit.
    let is_foreign = request
        .headers()
        .get("sec-fetch-site")
        .is_some_and(|site| site != "same-origin" && site != "none");
    // Ein WebSocket beginnt mit GET, kann danach aber alles ändern.
    let can_change = !request.method().is_safe() || request.headers().contains_key(UPGRADE);
    let mut response = if is_foreign && can_change {
        ApiError::ForeignSite.into_response()
    } else {
        next.run(request).await
    };
    response
        .headers_mut()
        .entry(CACHE_CONTROL)
        .or_insert(HeaderValue::from_static("no-store"));
    response
}

/// Ist ohne Anmeldung erreichbar. Einzelheiten stehen deshalb nur im Protokoll.
async fn health(State(state): State<AppState>) -> (StatusCode, &'static str) {
    match timeout(DATABASE_TIMEOUT, state.store.check()).await {
        Ok(Ok(())) => return (StatusCode::OK, "bereit\n"),
        Ok(Err(error)) => error!(error = &error as &dyn std::error::Error, "Statusabfrage"),
        Err(_) => error!("Statusabfrage: Die Datenbank antwortet nicht"),
    }
    (StatusCode::SERVICE_UNAVAILABLE, "nicht bereit\n")
}

/// Beantwortet Anfragen, bis `shutdown` fertig ist.
///
/// Danach nimmt der Server keine neuen Anfragen an. Laufende bekommen noch
/// `grace` Zeit, dann bricht er sie ab.
pub async fn serve(
    listener: TcpListener,
    router: Router,
    shutdown: impl Future<Output = ()> + Send + 'static,
    grace: Duration,
) -> io::Result<()> {
    let (stopping, stopped) = oneshot::channel();
    let server = axum::serve(listener, router).with_graceful_shutdown(async move {
        shutdown.await;
        info!("Der Server wird beendet");
        // Scheitert nur, wenn `serve` schon fertig ist.
        let _ = stopping.send(());
    });
    let deadline = async {
        if stopped.await.is_err() {
            // Ohne Signal gibt es keine Frist.
            std::future::pending::<()>().await;
        }
        tokio::time::sleep(grace).await;
    };
    tokio::select! {
        result = server.into_future() => result,
        () = deadline => {
            warn!("Nicht alle Anfragen wurden rechtzeitig fertig");
            Ok(())
        }
    }
}
