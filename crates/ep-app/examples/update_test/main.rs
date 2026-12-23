//! Startet eine alte, wirklich installierte App und wartet, bis sie sich von einem
//! Server auf diesem Rechner aktualisiert hat. Aufruf über
//! `scripts/test-app-update.sh`.

#[path = "../../tests/common/mod.rs"]
mod common;
mod plan;

use std::{
    env, fs,
    path::PathBuf,
    process::{Command, ExitCode},
    thread,
    time::{Duration, Instant},
};

use common::TestServer;
use ep_sync::app_update::AppUpdate;
use plan::Plan;
use tempfile::TempDir;
use tokio::runtime::Runtime;

/// Länger, als die App selbst auf jeden der beiden Teile wartet.
const LIMIT: Duration = Duration::from_secs(12 * 60);

fn main() -> ExitCode {
    let mut arguments = env::args_os().skip(1).map(PathBuf::from);
    let mut next = || arguments.next().expect("Aufruf: update_test APP PAKETE");
    let (app, packages) = (next(), next());
    let description = fs::read(packages.join("updates.json")).expect("updates.json");
    let update: AppUpdate = serde_json::from_slice(&description).expect("Beschreibung");

    let folder = TempDir::new().expect("Ordner für den Server");
    let runtime = Runtime::new().expect("Laufzeit");
    let server = TestServer::start_with_app_updates(folder.path(), None, None, &packages);
    let server = runtime.block_on(server);
    let plan = Plan {
        server: server.address.clone(),
        code: server.code.clone(),
        target: update.release,
    };
    if plan::folder().exists() {
        fs::remove_dir_all(plan::folder()).expect("altes Ergebnis löschen");
    }
    fs::create_dir(plan::folder()).expect("Ordner für das Ergebnis");
    let plan = serde_json::to_string(&plan).expect("Plan");
    fs::write(plan::plan_file(), plan).expect("Plan schreiben");

    let mut old = Command::new(app).spawn().expect("Start der alten App");
    let started = Instant::now();
    let result = loop {
        thread::sleep(Duration::from_millis(500));
        // Zwischen Anlegen und Schreiben ist die Datei kurz leer.
        let result = fs::read_to_string(plan::result_file()).unwrap_or_default();
        if !result.is_empty() {
            break result;
        }
        if started.elapsed() > LIMIT {
            break "Die App hat sich nicht gemeldet.".to_owned();
        }
    };
    // Die neue App ist ein eigenes Programm, die alte ist jetzt am Ende.
    let _ = old.kill();
    let _ = old.wait();
    println!("{result}");
    if result == plan::SUCCESS {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
