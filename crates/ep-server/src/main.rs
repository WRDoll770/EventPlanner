use std::{
    env,
    error::Error,
    ffi::OsStr,
    io,
    net::SocketAddr,
    path::Path,
    process::ExitCode,
    sync::Arc,
    time::{Duration, SystemTime},
};

use ep_server::{
    BACKUP_DIR, BACKUP_KEY, BackupConfig, Config, Copier, DataDir, OidcSettings, SetupCode,
    Website, backup,
    backup::{BackupKey, BackupStatus, Backups, GoogleApi},
    backup_is_needed, listen_address, open_database, query_health, reset_admin_password, router,
    serve, watch_oidc_logins, with_causes,
};
use ep_store::{FileLimits, FileStore};
use ep_sync::client::device_key;
use ep_version::Version;
use tokio::{net::TcpListener, time::timeout};
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

/// Docker bricht 10 Sekunden nach dem Stoppsignal hart ab. Beides zusammen muss
/// darunter bleiben.
const REQUEST_GRACE: Duration = Duration::from_secs(6);
const DATABASE_GRACE: Duration = Duration::from_secs(1);
const BACKUP_GRACE: Duration = Duration::from_secs(1);

/// Noch nimmt der Server keine Dateien an. Die echten Grenzen legt fest, wer
/// das Hochladen baut.
const FILE_LIMITS: FileLimits = FileLimits {
    max_file: u64::MAX,
    max_total: u64::MAX,
};

/// Ein nachgebautes Google auf dem eigenen Rechner, nur für die Klicktests.
const GOOGLE_TEST_ADDRESS: &str = "EP_GOOGLE_TEST_ADDRESS";

/// Entscheidet auch, ob vor dem Start ein Backup nötig ist. Deshalb ohne Commit:
/// Sonst entstünde bei jedem neuen Stand eines, auch wenn sich an den Daten nichts
/// ändert. Ändert ein Stand die Datenbank, entsteht es ohnehin.
const VERSION: &str = ep_version::NUMBER;

const USAGE: &str = "Aufruf:
  ep-server                 startet den Server
  ep-server health          prüft, ob der Server auf diesem Rechner bereit ist
  ep-server backup-key      erzeugt einen neuen Schlüssel für Backups
  ep-server restore         zeigt alle vorhandenen Backups
  ep-server restore DATEI   ersetzt alle Daten durch die aus dem Backup
  ep-server reset-admin-password
                            setzt das Passwort des lokalen Admins neu

Die Einstellungen stehen in docs/server.md, alles zu Backups in docs/backup.md.";

#[tokio::main]
async fn main() -> ExitCode {
    let arguments: Vec<_> = env::args_os().skip(1).collect();
    let result = match arguments.as_slice() {
        [] => run().await,
        [command] if command == "health" => health().await,
        [command] if command == "reset-admin-password" => reset().await,
        [command] if command == "backup-key" => {
            println!("{}", BackupKey::generate().expose());
            Ok(())
        }
        [command] if command == "restore" => list_backups(),
        [command, file] if command == "restore" => restore(file).await,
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

    let website = match &config.web_dir {
        None => None,
        Some(directory) => Some(Website::open(directory).ok_or_else(|| {
            let path = directory.display();
            format!("Im Ordner {path} liegt keine fertig gebaute Website")
        })?),
    };
    let data = Arc::new(DataDir::lock(&config.data_dir)?);
    data.check_complete()?;
    let files = FileStore::open(data.files(), FILE_LIMITS)?;
    let cancel = CancellationToken::new();
    let google = match variable(GOOGLE_TEST_ADDRESS) {
        None => GoogleApi::default(),
        Some(address) => GoogleApi::for_tests(&address).ok_or(format!(
            "{GOOGLE_TEST_ADDRESS} geht nur mit http://127.0.0.1"
        ))?,
    };
    let backups = config.backup.map(|backup| {
        let data = Arc::clone(&data);
        Backups::with_google(backup, data, files.clone(), cancel.clone(), google)
    });

    let mut shutdown = Box::pin(shutdown);
    if let Some(backups) = &backups
        && backup_is_needed(&data, VERSION).await?
    {
        info!("Vor dem Update entsteht ein Backup. Der Server startet danach");
        tokio::select! {
            result = backups.run(SystemTime::now()) => result
                .map_err(|error| {
                    let error = with_causes(&error);
                    format!("Ohne Backup vor dem Update startet der Server nicht: {error}")
                })?
                .log(),
            () = &mut shutdown => {
                cancel.cancel();
                return Ok(());
            }
        }
    }
    let store = open_database(&data, VERSION).await?;
    // Entstünde der Schlüssel erst beim ersten Verbinden, könnte er im ersten
    // Backup fehlen. Nach dem Einspielen hielten die Geräte den Server dann für
    // einen fremden.
    device_key(&store).await?;
    let listener = bind(config.listen).await?;
    let build = Version::of_this_build();
    info!(
        version = build.number,
        commit = build.commit.as_deref().unwrap_or("unbekannt"),
        "Der Server läuft auf http://{}",
        listener.local_addr()?
    );

    let setup_code = SetupCode::generate();
    if store.initial_setup().await?.local_admin().is_none() {
        // Ohne diesen Code geht es nicht weiter. Deshalb erscheint er auch, wenn
        // `EP_LOG` nur Fehler zeigt.
        println!(
            "Der Server ist noch nicht eingerichtet. Einmalcode für die Einrichtung oder zum \
             Verbinden als zweiter Hauptserver: {}",
            setup_code.to_readable()
        );
    }
    if backups.is_none() {
        warn!("Es gibt keine Backups, weil {BACKUP_KEY} fehlt. Siehe docs/backup.md");
    }
    let backup_status = match &backups {
        Some(backups) => backups.status(),
        None => Arc::new(BackupStatus::not_configured()),
    };
    let backup_task = tokio::spawn(async move {
        if let Some(backups) = backups {
            tokio::join!(backups.run_daily(), backups.upload_to_drive());
        }
    });
    let oidc = OidcSettings::open(store.clone(), &config.data_dir, config.oidc).await?;
    let watch = tokio::spawn(watch_oidc_logins(oidc.clone()));
    let copier = Copier::new(store.clone(), files, Arc::clone(&oidc));
    let router = router(
        store.clone(),
        setup_code,
        oidc,
        Arc::clone(&copier),
        backup_status,
    );
    let copying = tokio::spawn(async move { copier.run().await });
    let shutdown = async move {
        shutdown.await;
        // Ein laufendes Backup soll das Beenden nicht aufhalten.
        cancel.cancel();
    };
    let router = match website {
        Some(website) => website.serve_with(router),
        None => router,
    };
    serve(listener, router, shutdown, REQUEST_GRACE).await?;
    watch.abort();
    // Server 2 holt den Rest nach dem nächsten Start.
    copying.abort();
    if timeout(BACKUP_GRACE, backup_task).await.is_err() {
        warn!("Ein Backup war noch nicht abgebrochen. Den Rest entfernt das nächste");
    }
    if timeout(DATABASE_GRACE, store.close()).await.is_err() {
        warn!("Die Datenbank war noch beschäftigt. Gespeichertes ist trotzdem sicher");
    }
    info!("Der Server ist beendet");
    Ok(())
}

fn list_backups() -> Result<(), Box<dyn Error>> {
    let folder = variable(BACKUP_DIR).ok_or(format!("Die Umgebungsvariable {BACKUP_DIR} fehlt"))?;
    let backups = backup::list(Path::new(&folder))?;
    if backups.is_empty() {
        println!("In {folder} liegt noch kein Backup.");
    }
    for (_, path) in backups {
        println!("{}", path.display());
    }
    Ok(())
}

async fn restore(file: &OsStr) -> Result<(), Box<dyn Error>> {
    let config = Config::read(variable)?;
    let Some(BackupConfig { key, .. }) = config.backup else {
        return Err(format!("Die Umgebungsvariable {BACKUP_KEY} fehlt").into());
    };
    let data = DataDir::lock(config.data_dir)?;
    println!("Das Backup wird geprüft und eingelesen. Das kann dauern.");
    let restored = backup::restore(&data, Path::new(file), &key, SystemTime::now()).await?;
    println!("Fertig: {} Dateien sind wiederhergestellt.", restored.files);
    if let Some(replaced) = restored.replaced {
        println!("Die bisherigen Daten liegen in {}.", replaced.display());
    }
    if backup::drive_is_paused(data.path()) {
        println!(
            "Das Hochladen zu Google Drive ist angehalten. Soll dieser Server wieder \
             hochladen, setz es auf der Website unter „Backups“ fort."
        );
    }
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
