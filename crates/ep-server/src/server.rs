use std::{io, sync::Arc, time::Duration};

use axum::{
    Router,
    extract::{Request, State},
    handler::Handler,
    http::{
        HeaderValue, Method, StatusCode,
        header::{CACHE_CONTROL, UPGRADE},
    },
    middleware::{Next, from_fn_with_state},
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
    caldav, chat_state,
    error::ApiError,
    files::{self, LanFiles, Uploads},
    main_servers::{
        self, Copier, Deputy, Gate, Joining, ListedWebsite, Receiving, Requests, answer_preflight,
        distribute, is_preflight, through_gate,
    },
    message_keys, project_access,
    push::{self, Push, PushServices},
    sync::{self, SyncState},
    temp_server,
    temp_share::{self, TempShares},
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
    pub lan_files: Arc<LanFiles>,
    pub temp_shares: Arc<TempShares>,
    pub push: Arc<Push>,
    pub deputy: Arc<Deputy>,
    /// Neue Server, die hier Server 2 werden möchten.
    pub requests: Arc<Requests>,
    /// Bei welchem Server dieser hier selbst angefragt hat.
    pub joining: Arc<Joining>,
    /// Wer etwas speichern will, muss hier hindurch.
    pub gate: Arc<Gate>,
    /// Springt dieser Server gerade ein? Dann gehört dieser Zustand zum
    /// Zwischenstand, und alles nach dieser Nummer ist nur vorläufig bestätigt.
    pub provisional_after: Option<u64>,
}

/// Eine Adresse des Servers mit der Funktion, die sie beantwortet.
pub struct Endpoint {
    pub path: &'static str,
    handler: MethodRouter<AppState>,
    /// Die Antwort darauf, solange Server 2 einspringt. Fehlt, wenn die Adresse dann
    /// normal weitergeht.
    refusal: Option<MethodRouter<AppState>>,
}

impl Endpoint {
    /// Lesen geht immer, auch wenn Server 2 einspringt. Alles andere lehnt er dann ab,
    /// außer es ist mit [`Endpoint::also_while_standing_in`] ausdrücklich erlaubt.
    pub fn new<T: 'static>(
        method: Method,
        path: &'static str,
        handler: impl Handler<T, AppState>,
    ) -> Self {
        let is_safe = method.is_safe();
        let filter = MethodFilter::try_from(method).expect("die Methode ist bekannt");
        Self {
            path,
            handler: on(filter, handler),
            refusal: (!is_safe).then(|| on(filter, needs_first_server)),
        }
    }

    /// Geht auch, solange Server 2 einspringt.
    ///
    /// Nur für das, was entweder nichts speichert oder nach der Rückkehr an Server 1
    /// geht, siehe [`ep_store::InterimAccounts`]. Alles andere ginge verloren.
    pub fn also_while_standing_in(self) -> Self {
        Self {
            refusal: None,
            ..self
        }
    }

    /// Lehnt auch das Lesen ab, solange Server 2 einspringt.
    pub fn only_on_first(self) -> Self {
        Self {
            refusal: Some(any(needs_first_server)),
            ..self
        }
    }

    /// Eine Adresse, die auch Methoden wie `PROPFIND` selbst unterscheidet. Sie darf
    /// nichts speichern.
    pub fn any<T: 'static>(path: &'static str, handler: impl Handler<T, AppState>) -> Self {
        Self {
            path,
            handler: any(handler),
            refusal: None,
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
    endpoints.push(message_keys::endpoint());
    endpoints.extend(project_access::endpoints());
    endpoints.push(backup::endpoint());
    endpoints.extend(backup::drive_endpoints());
    endpoints.push(version::endpoint());
    endpoints.extend(app_updates::endpoints());
    endpoints.push(chat_state::endpoint());
    endpoints.extend(push::endpoints());
    endpoints.extend(temp_share::endpoints());
    endpoints
}

/// Beantwortet alle Anfragen. Der Einmalcode gilt nur, solange der Server noch
/// nicht eingerichtet ist.
///
/// Damit Server 2 seine Kopie bekommt, muss daneben [`Copier::run`] laufen. Braucht
/// eine laufende Umgebung von Tokio, bis die Datenbank geschlossen ist.
pub fn router(
    store: Store,
    setup_code: SetupCode,
    oidc: Arc<OidcSettings>,
    copier: Arc<Copier>,
    backups: Arc<BackupStatus>,
    push_services: PushServices,
) -> Router {
    let (deputy, orders) = Deputy::new();
    let state = AppState {
        store,
        auth: Arc::new(Auth::new(setup_code, oidc)),
        sync: Arc::new(SyncState::new()),
        copier,
        receiving: Arc::new(Receiving::new()),
        backups,
        uploads: Arc::default(),
        lan_files: Arc::default(),
        temp_shares: Arc::default(),
        push: Arc::new(Push::new(push_services)),
        deputy,
        requests: Arc::default(),
        joining: Arc::default(),
        gate: Arc::new(Gate::open()),
        provisional_after: None,
    };
    main_servers::spawn(state.clone(), orders);
    routes(|endpoint| endpoint.handler)
        .layer(from_fn_with_state(state.clone(), distribute))
        .layer(from_fn_with_state(state.clone(), protect))
        .with_state(state)
}

/// Beantwortet alle Anfragen aus dem Zwischenstand, solange Server 2 einspringt.
pub fn router_while_standing_in(state: AppState) -> Router {
    routes(|endpoint| endpoint.refusal.unwrap_or(endpoint.handler))
        .layer(from_fn_with_state(state.clone(), through_gate))
        .with_state(state)
}

fn routes(handler: impl Fn(Endpoint) -> MethodRouter<AppState>) -> Router<AppState> {
    endpoints()
        .into_iter()
        .fold(Router::new(), |router, endpoint| {
            router.route(endpoint.path, handler(endpoint))
        })
}

async fn needs_first_server() -> ApiError {
    ApiError::NeedsFirstServer
}

/// Lehnt Änderungen ab, die eine fremde Website im Browser der angemeldeten
/// Person auslöst, und hält Antworten aus Zwischenspeichern heraus.
///
/// Die Website des anderen Hauptservers ist nicht fremd, siehe [`ListedWebsite`].
async fn protect(State(state): State<AppState>, request: Request, next: Next) -> Response {
    // Diese Angabe setzt der Browser selbst, eine Website kann sie nicht
    // fälschen. Programme ohne Browser schicken sie nicht mit.
    let is_foreign = request
        .headers()
        .get("sec-fetch-site")
        .is_some_and(|site| site != "same-origin" && site != "none");
    // Ein WebSocket beginnt mit GET, kann danach aber alles ändern.
    let can_change = !request.method().is_safe() || request.headers().contains_key(UPGRADE);
    let origin = ListedWebsite::origin(&request);
    let website = match ListedWebsite::find(&state.store, origin).await {
        Ok(website) => website,
        Err(error) => return ApiError::from(error).into_response(),
    };
    let mut response = if website.is_some() && is_preflight(&request) {
        answer_preflight()
    } else if is_foreign && can_change && website.is_none() {
        ApiError::ForeignSite.into_response()
    } else {
        next.run(request).await
    };
    if let Some(website) = website {
        website.allow(response.headers_mut());
    }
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
