use std::{env, error::Error, io, net::SocketAddr, process::ExitCode, time::Duration};

use ep_server::{
    Config, SetupCode, Website, listen_address, query_health, reset_admin_password, router, serve,
};
use ep_store::Store;
use tokio::{net::TcpListener, time::timeout};
use tracing::{info, warn};

/// Docker bricht 10 Sekunden nach dem Stoppsignal hart ab. Beides zusammen muss
/// darunter bleiben.
const REQUEST_GRACE: Duration = Duration::from_secs(6);
const DATABASE_GRACE: Duration = Duration::from_secs(2);

const USAGE: &str = "Aufruf:
  ep-server                        startet den Server
  ep-server health                 prüft, ob der Server auf diesem Rechner bereit ist
  ep-server reset-admin-password   setzt das Passwort des lokalen Admins neu

Die Einstellungen stehen in docs/server.md.";

#[tokio::main]
async fn main() -> ExitCode {
    let arguments: Vec<_> = env::args_os().skip(1).collect();
    let result = match arguments.as_slice() {
        [] => run().await,
        [command] if command == "health" => health().await,
        [command] if command == "reset-admin-password" => reset().await,
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Fehler: {}", with_causes(error.as_ref()));
            ExitCode::FAILURE
        }
    }
}

fn variable(name: &str) -> Option<String> {
    // Ungültiges Unicode wird so zu einem Wert, den die Prüfung ablehnt.
    env::var_os(name).map(|value| value.to_string_lossy().into_owned())
}

async fn health() -> Result<(), Box<dyn Error>> {
    query_health(listen_address(variable)?).await?;
    Ok(())
}

async fn reset() -> Result<(), Box<dyn Error>> {
    reset_admin_password(&Config::read(variable)?).await
}

async fn run() -> Result<(), Box<dyn Error>> {
    // Zuerst, damit auch ein Signal während des Starts sauber beendet.
    let shutdown = stop_signal()?;
    let config = Config::read(variable)?;
    tracing_subscriber::fmt()
        .with_max_level(config.log)
        .with_ansi(false)
        .init();

    // Nicht selbst anlegen: Bei einem Tippfehler begänne sonst unbemerkt ein
    // leerer Server.
    if !config.data_dir.is_dir() {
        let path = config.data_dir.display();
        return Err(format!("Das Datenverzeichnis {path} gibt es nicht").into());
    }
    let website = match &config.web_dir {
        None => None,
        Some(directory) => Some(Website::open(directory).ok_or_else(|| {
            let path = directory.display();
            format!("Im Ordner {path} liegt keine fertig gebaute Website")
        })?),
    };
    let store = Store::open(config.database()).await?;
    let listener = bind(config.listen).await?;
    info!(
        version = env!("CARGO_PKG_VERSION"),
        "Der Server läuft auf http://{}",
        listener.local_addr()?
    );

    let setup_code = SetupCode::generate();
    if store.initial_setup().await?.local_admin().is_none() {
        // Ohne diesen Code geht es nicht weiter. Deshalb erscheint er auch, wenn
        // `EP_LOG` nur Fehler zeigt.
        println!(
            "Der Server ist noch nicht eingerichtet. Einmalcode für die Einrichtung: {}",
            setup_code.to_readable()
        );
    }
    let router = router(store.clone(), setup_code, config.oidc);
    let router = match website {
        Some(website) => website.serve_with(router),
        None => router,
    };
    serve(listener, router, shutdown, REQUEST_GRACE).await?;
    if timeout(DATABASE_GRACE, store.close()).await.is_err() {
        warn!("Die Datenbank war noch beschäftigt. Gespeichertes ist trotzdem sicher");
    }
    info!("Der Server ist beendet");
    Ok(())
}

async fn bind(address: SocketAddr) -> Result<TcpListener, Box<dyn Error>> {
    TcpListener::bind(address)
        .await
        .map_err(|error| format!("Die Adresse {address} ist nicht nutzbar: {error}").into())
}

/// Wartet auf Strg+C oder das Stoppsignal von Docker.
///
/// Auf beides wird ab dem Aufruf geachtet, nicht erst ab dem Warten.
#[cfg(unix)]
fn stop_signal() -> io::Result<impl Future<Output = ()> + Send + 'static> {
    use tokio::signal::unix::{SignalKind, signal};

    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    Ok(async move {
        tokio::select! {
            _ = terminate.recv() => {}
            _ = interrupt.recv() => {}
        }
    })
}

#[cfg(windows)]
fn stop_signal() -> io::Result<impl Future<Output = ()> + Send + 'static> {
    let mut interrupt = tokio::signal::windows::ctrl_c()?;
    Ok(async move {
        interrupt.recv().await;
    })
}

fn with_causes(error: &dyn Error) -> String {
    let mut text = error.to_string();
    let mut cause = error.source();
    while let Some(error) = cause {
        text.push_str(": ");
        text.push_str(&error.to_string());
        cause = error.source();
    }
    text
}
