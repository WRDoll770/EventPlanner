use std::{io, time::Duration};

use axum::{Router, extract::State, http::StatusCode, routing::get};
use ep_store::Store;
use tokio::{net::TcpListener, sync::oneshot, time::timeout};
use tracing::{error, info, warn};

/// So lange darf die Datenbank für die Statusabfrage brauchen.
const DATABASE_TIMEOUT: Duration = Duration::from_secs(3);

/// Alle Adressen des Servers.
pub fn router(store: Store) -> Router {
    Router::new()
        .route("/health", get(health))
        .with_state(store)
}

/// Ist ohne Anmeldung erreichbar. Einzelheiten stehen deshalb nur im Protokoll.
async fn health(State(store): State<Store>) -> (StatusCode, &'static str) {
    match timeout(DATABASE_TIMEOUT, store.check()).await {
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
