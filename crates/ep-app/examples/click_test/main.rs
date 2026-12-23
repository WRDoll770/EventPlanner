//! Klicktest für die fertige App, mit echtem Fenster auf jedem System.
//!
//! Er legt ohne Server ein Projekt an, schließt die App, startet sie neu und
//! sucht das Projekt. Danach verbindet er sie mit einem Server auf diesem
//! Rechner, übergibt das Projekt, meldet sich ab und über einen nachgebauten
//! Anmeldedienst wieder an. Den Browser ersetzt er dabei. Gefälschte und ältere
//! Updates muss sie ablehnen. Außerdem prüft er, dass die Oberfläche sonst nichts
//! darf. Aufruf siehe `README.md`. Die Daten liegen in einem eigenen Ordner, die der
//! echten App bleiben unberührt.

#[path = "../../tests/common/mod.rs"]
mod common;
mod drive;

use std::{
    env, fs, io,
    path::Path,
    process::{self, Command, ExitCode},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::Duration,
};

use common::{TestServer, browse, start_provider};
use drive::run_script;
use ep_app::{System, Updates};
use ep_sync::app_update::{AppPackage, AppUpdate};
use ep_version::Version;
use tauri::{Context, Manager, WebviewWindow};
use tempfile::TempDir;
use tokio::runtime::Runtime;

const IDENTIFIER: &str = "io.github.wrdoll770.eventplanner.klicktest";
/// Löscht die Daten des vorigen Klicktests.
const CLEAR: &str = "leeren";
/// Adresse und Einmalcode des Servers für die einzelnen Schritte.
const SERVER: &str = "KLICKTEST_SERVER";
const CODE: &str = "KLICKTEST_CODE";
/// Der Stand, für den sich die App hält.
const RELEASE: &str = "KLICKTEST_STAND";
/// Den privaten Schlüssel dazu gibt es nicht mehr.
const UPDATE_KEY: &str = include_str!("update.key.pub");
/// `tauri signer sign --app-version 0.1.0+20` für eine Datei mit [`PACKAGE`].
const SIGNATURE: &str = include_str!("update.sig");
const PACKAGE: &str = "Paket";
const LIMIT: Duration = Duration::from_secs(60);
const FORGED_UPDATE: &str = "verändertes Update ablehnen";
const RELABELED_UPDATE: &str = "altes Update mit neuer Nummer ablehnen";
const OLD_UPDATE: &str = "älteres Update nicht anbieten";
/// Lädt sich die Seite zwischendurch neu, geht es mit dem nächsten Skript weiter.
const STEPS: [(&str, &[&str]); 8] = [
    ("anlegen", &[include_str!("create.js")]),
    ("wiederfinden", &[include_str!("find.js")]),
    ("verbinden", &[include_str!("connect.js")]),
    (FORGED_UPDATE, &[include_str!("bad_update.js")]),
    (RELABELED_UPDATE, &[include_str!("bad_update.js")]),
    (OLD_UPDATE, &[include_str!("no_update.js")]),
    (
        "im Browser anmelden",
        &[
            include_str!("sign_out.js"),
            include_str!("browser_login.js"),
        ],
    ),
    (
        "abmelden",
        &[include_str!("sign_out.js"), include_str!("signed_out.js")],
    ),
];

fn main() -> ExitCode {
    let Some(step) = env::args().nth(1) else {
        return run_all();
    };
    if step == CLEAR {
        clear();
    }
    let scripts = STEPS.iter().find(|(name, _)| *name == step);
    run_app(scripts.expect("diesen Schritt gibt es nicht").1)
}

/// Jeder Schritt läuft in einem eigenen Prozess, wie nach echtem Beenden.
fn run_all() -> ExitCode {
    let program = env::current_exe().expect("eigener Pfad");
    // Der Server läuft hier weiter, während die App neu startet.
    let folder = TempDir::new().expect("Ordner für den Server");
    let runtime = Runtime::new().expect("Laufzeit");
    let issuer = runtime.block_on(start_provider());
    let mut server = runtime.block_on(TestServer::start_with_provider(
        folder.path(),
        issuer.clone(),
    ));
    let code = server.code.clone();
    let names = STEPS.map(|(name, _)| name);
    for name in [CLEAR].into_iter().chain(names) {
        let packages = TempDir::new().expect("Ordner für Pakete");
        if let Some((release, content)) = offered_update(name) {
            offer(packages.path(), release, content);
            server = runtime.block_on(async {
                let address = server.stop().await;
                let (folder, issuer) = (folder.path(), Some(issuer.clone()));
                let packages = packages.path();
                TestServer::start_with_app_updates(folder, Some(&address), issuer, packages).await
            });
        }
        let current = if name == OLD_UPDATE {
            "0.1.0+21"
        } else {
            "0.1.0+10"
        };
        let status = Command::new(&program)
            .arg(name)
            .env(SERVER, &server.address)
            .env(CODE, &code)
            .env(RELEASE, current)
            .status()
            .expect("Start");
        if !status.success() {
            eprintln!("„{name}“ ist gescheitert: {status}");
            return ExitCode::FAILURE;
        }
        println!("„{name}“ hat geklappt.");
    }
    ExitCode::SUCCESS
}

/// Der angebotene Stand und der Inhalt des Pakets. Unterschrieben ist [`PACKAGE`] für
/// `0.1.0+20`.
fn offered_update(step: &str) -> Option<(&'static str, &'static str)> {
    match step {
        FORGED_UPDATE => Some(("0.1.0+20", "Fälschung")),
        RELABELED_UPDATE => Some(("0.1.0+30", PACKAGE)),
        OLD_UPDATE => Some(("0.1.0+20", PACKAGE)),
        _ => None,
    }
}

/// Legt für jedes System dasselbe Paket in `folder`.
fn offer(folder: &Path, release: &str, content: &str) {
    let targets = [
        "linux-x86_64",
        "linux-aarch64",
        "darwin-x86_64",
        "darwin-aarch64",
        "windows-x86_64",
    ];
    let package = AppPackage {
        file: "paket".to_owned(),
        size: 0,
        signature: SIGNATURE.trim().to_owned(),
    };
    let update = AppUpdate {
        release: release.to_owned(),
        commit: Some("5d6e7f8".to_owned()),
        packages: targets
            .map(|target| (target.to_owned(), package.clone()))
            .into(),
    };
    let description = serde_json::to_string(&update).expect("Beschreibung");
    fs::write(folder.join("updates.json"), description).expect("Beschreibung schreiben");
    fs::write(folder.join(&package.file), content).expect("Paket schreiben");
}

fn context() -> Context {
    let mut context = ep_app::context();
    context.config_mut().identifier = IDENTIFIER.to_owned();
    context
}

/// Öffnet kein Fenster. Unter Windows ließe sich der Ordner sonst nicht löschen.
fn clear() -> ! {
    let mut context = context();
    context.config_mut().app.windows.clear();
    let app = ep_app::app().build(context).expect("Start ohne Fenster");
    let folder = app.path().app_local_data_dir().expect("Datenordner");
    if folder.exists() {
        fs::remove_dir_all(folder).expect("alte Daten löschen");
    }
    process::exit(0)
}

fn run_app(scripts: &'static [&'static str]) -> ExitCode {
    let system = System {
        open_browser,
        notify: |_, title, text| Ok(title == "angeklickt" && text == "<b>Text</b>"),
        updates: Updates {
            key: Some(UPDATE_KEY.trim()),
            current: env::var(RELEASE).ok().and_then(|text| text.parse().ok()),
        },
    };
    ep_app::app_with(system)
        .setup(move |app| {
            let window = app.get_webview_window("main").expect("Fenster");
            let app = app.handle().clone();
            thread::spawn(move || match drive(&window, scripts) {
                // So wie die Person es tut. Damit endet auch die App.
                Ok(()) => window.close().expect("Schließen"),
                Err(problem) => {
                    eprintln!("{problem}");
                    app.exit(1);
                }
            });
            Ok(())
        })
        .run(context())
        .expect("Start der App");
    ExitCode::SUCCESS
}

/// Meldet sich anstelle der Person an. Beim ersten Mal tut sie nichts, damit das
/// Skript abbrechen kann.
fn open_browser(url: &str) -> io::Result<()> {
    static IS_SECOND: AtomicBool = AtomicBool::new(false);
    if IS_SECOND.swap(true, Ordering::Relaxed) {
        let url = url.to_owned();
        thread::spawn(move || Runtime::new().expect("Laufzeit").block_on(browse(&url)));
    }
    Ok(())
}

fn drive(window: &WebviewWindow, scripts: &[&str]) -> Result<(), String> {
    let (last, others) = scripts.split_last().expect("jeder Schritt hat ein Skript");
    let value = |name| env::var(name).unwrap_or_default();
    let constants = format!(
        "const SERVER = {:?}, CODE = {:?}, VERSION = {:?};",
        value(SERVER),
        value(CODE),
        Version::of_this_build().to_string()
    );
    for script in others {
        run_script(window, &constants, script, true, LIMIT)?;
    }
    run_script(window, &constants, last, false, LIMIT)
}
