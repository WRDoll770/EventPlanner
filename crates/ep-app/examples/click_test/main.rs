//! Klicktest für die fertige App, mit echtem Fenster auf jedem System.
//!
//! Er legt ohne Server ein Projekt an, schließt die App, startet sie neu und
//! sucht das Projekt. Dort legt er eine Datei ab und öffnet sie nach einem Neustart.
//! Danach verbindet er die App mit einem Server auf diesem
//! Rechner, übergibt das Projekt mit der Datei, sieht ein PDF an, auch ohne Server, spielt eine große Tonaufnahme ab,
//! zeigt in der Dateiliste ein Bild aus einem Video, teilt eine Datei auch mit
//! geschlossenem Fenster, empfängt sie selbst wieder,
//! meldet sich ab und über einen nachgebauten Anmeldedienst wieder an. Den Browser
//! ersetzt er dabei. Gefälschte und ältere Updates muss sie ablehnen. Außerdem prüft
//! er, dass die Oberfläche sonst nichts darf. Aufruf siehe `README.md`. Die Daten
//! liegen in einem eigenen Ordner, die der echten App bleiben unberührt.

#[path = "../../tests/common/mod.rs"]
mod common;
mod drive;

use std::{
    env, fs, io,
    path::{Path, PathBuf},
    process::{self, Command, ExitCode},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

use common::{TestServer, browse, start_provider};
use drive::{evaluate, run_script};
use ep_app::{System, Updates};
use ep_sync::app_update::{AppPackage, AppUpdate};
use ep_version::Version;
use tauri::{AppHandle, Context, Manager, WebviewWindow};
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
/// Ordner, der die Downloads der Person ersetzt.
const DOWNLOADS: &str = "KLICKTEST_DOWNLOADS";
/// Diese Datei wählt der Test an Stelle der Person aus.
const FILE: &str = "KLICKTEST_DATEI";
/// Und diesen Ordner für das, was die App empfängt.
const FOLDER: &str = "KLICKTEST_ORDNER";
const CONTENT: &str = "Nur für den Klicktest erfunden.";
/// Hier und bei [`CRASH`] geht es nach dem Skript in Rust weiter.
const SHARE: &str = "teilen";
const CRASH: &str = "nach einem Absturz weiterarbeiten";
/// Dabei läuft der Server nicht.
const OFFLINE: &str = "Datei ohne Server ansehen";
const THUMBNAIL: &str = "Bild aus einem Video zeigen";
/// Mehr darf die App für dieses Bild nicht laden, die Hälfte des Videos.
const MOST_FOR_THUMBNAIL: u64 = 60 * 1024 * 1024;
const LIMIT: Duration = Duration::from_secs(60);
const FORGED_UPDATE: &str = "verändertes Update ablehnen";
const RELABELED_UPDATE: &str = "altes Update mit neuer Nummer ablehnen";
const OLD_UPDATE: &str = "älteres Update nicht anbieten";
/// Lädt sich die Seite zwischendurch neu, geht es mit dem nächsten Skript weiter.
const STEPS: &[(&str, &[&str])] = &[
    ("anlegen", &[include_str!("create.js")]),
    ("wiederfinden", &[include_str!("find.js")]),
    (
        "Datei ganz ohne Server hinzufügen",
        &[include_str!("add_local_file.js")],
    ),
    (
        "Datei ganz ohne Server wiederfinden",
        &[include_str!("open_local_file.js")],
    ),
    (CRASH, &[include_str!("before_crash.js")]),
    ("verbinden", &[include_str!("connect.js")]),
    ("Dateien im Chat", &[include_str!("chat.js")]),
    ("3D-Modell vom Server", &[include_str!("model.js")]),
    ("Datei ansehen", &[include_str!("view_file.js")]),
    ("Datei offline behalten", &[include_str!("keep_offline.js")]),
    (OFFLINE, &[include_str!("view_offline.js")]),
    ("Ton in Teilen abspielen", &[include_str!("media.js")]),
    (THUMBNAIL, &[include_str!("thumbnail.js")]),
    (SHARE, &[include_str!("share.js")]),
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

/// Meldet sich die Person im Browser an? Das Skript sagt es über eine Benachrichtigung.
static USES_BROWSER: AtomicBool = AtomicBool::new(false);

fn main() -> ExitCode {
    let Some(step) = env::args().nth(1) else {
        return run_all();
    };
    if step == CLEAR {
        clear();
    }
    let scripts = STEPS.iter().find(|(name, _)| *name == step);
    let (name, scripts) = scripts.expect("diesen Schritt gibt es nicht");
    run_app(name, scripts)
}

/// Jeder Schritt läuft in einem eigenen Prozess, wie nach echtem Beenden.
fn run_all() -> ExitCode {
    let program = env::current_exe().expect("eigener Pfad");
    // Der Server läuft hier weiter, während die App neu startet.
    let folder = TempDir::new().expect("Ordner für den Server");
    let downloads = TempDir::new().expect("Ordner für Downloads");
    let received = TempDir::new().expect("Ordner für Empfangenes");
    let runtime = Runtime::new().expect("Laufzeit");
    let issuer = runtime.block_on(start_provider());
    let first = TestServer::start_with_provider(folder.path(), None, issuer.clone());
    let mut server = Some(runtime.block_on(first));
    let (address, code) = server
        .as_ref()
        .map(|server| (server.address.clone(), server.code.clone()))
        .expect("Server");
    let file = folder.path().join("Lageplan.txt");
    fs::write(&file, CONTENT).expect("Datei zum Teilen");
    let names = STEPS.iter().map(|(name, _)| *name);
    for name in [CLEAR].into_iter().chain(names) {
        let packages = TempDir::new().expect("Ordner für Pakete");
        let update = offered_update(name);
        if let Some((release, content)) = update {
            offer(packages.path(), release, content);
        }
        if (update.is_some() || name == OFFLINE)
            && let Some(server) = server.take()
        {
            runtime.block_on(server.stop());
        }
        if name != OFFLINE && server.is_none() {
            let (folder, address, issuer) = (folder.path(), Some(&*address), issuer.clone());
            server = Some(runtime.block_on(async {
                if update.is_some() {
                    let (issuer, packages) = (Some(issuer), packages.path());
                    TestServer::start_with_app_updates(folder, address, issuer, packages).await
                } else {
                    TestServer::start_with_provider(folder, address, issuer).await
                }
            }));
        }
        let current = if name == OLD_UPDATE {
            "0.1.0+21"
        } else {
            "0.1.0+10"
        };
        let file_bytes = || {
            let server = server.as_ref();
            server.map_or(0, |server| server.file_bytes.load(Ordering::Relaxed))
        };
        let before = file_bytes();
        let status = Command::new(&program)
            .arg(name)
            .env(SERVER, &address)
            .env(CODE, &code)
            .env(RELEASE, current)
            .env(DOWNLOADS, downloads.path())
            .env(FILE, &file)
            .env(FOLDER, received.path())
            .status()
            .expect("Start");
        if !status.success() {
            eprintln!("„{name}“ ist gescheitert: {status}");
            return ExitCode::FAILURE;
        }
        if name == THUMBNAIL {
            let loaded = file_bytes() - before;
            println!("Für das Bild geladen: {loaded} Bytes");
            assert!(loaded > 0, "Das Bild kommt nicht vom Server");
            assert!(loaded <= MOST_FOR_THUMBNAIL, "{loaded} Bytes geladen");
        }
        println!("„{name}“ hat geklappt.");
    }
    let kept = fs::read_to_string(received.path().join("Lageplan.txt")).expect("empfangene Datei");
    assert_eq!(kept, CONTENT);
    let count = fs::read_dir(received.path()).expect("Ordner").count();
    assert_eq!(count, 1, "etwas blieb liegen oder wurde nicht gelöscht");
    let plan: Vec<u8> = (0..1_500_000).map(|index| (index % 251) as u8).collect();
    for name in ["Plan_ Licht.pdf", "Plan_ Licht (2).pdf"] {
        let saved = fs::read(downloads.path().join(name)).expect("heruntergeladene Datei");
        assert!(saved == plan, "{name} ist beschädigt");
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

fn run_app(step: &'static str, scripts: &'static [&'static str]) -> ExitCode {
    let system = System {
        open_browser,
        downloads: |_| Ok(env::var_os(DOWNLOADS).expect("Ordner für Downloads").into()),
        notify: |_, title, text| {
            if title == "Browser benutzen" {
                USES_BROWSER.store(true, Ordering::SeqCst);
            }
            Ok(title == "angeklickt" && text == "<b>Text</b>")
        },
        choose_files: |_| Some(vec![PathBuf::from(env::var_os(FILE)?)]),
        choose_folder: |_| Some(PathBuf::from(env::var_os(FOLDER)?)),
        updates: Updates {
            key: Some(UPDATE_KEY.trim()),
            current: env::var(RELEASE).ok().and_then(|text| text.parse().ok()),
        },
    };
    ep_app::app_with(system)
        .setup(move |app| {
            let window = app.get_webview_window("main").expect("Fenster");
            let app = app.handle().clone();
            check_website(&app);
            let work = move |window: &WebviewWindow| {
                drive(window, scripts)?;
                match step {
                    SHARE => {
                        run_next(window, include_str!("receive.js"))?;
                        close_while_sharing(window)
                    }
                    // Nur dort weiß der Test, welcher Prozess das Fenster zeichnet.
                    CRASH if cfg!(target_os = "linux") => {
                        crash_display()?;
                        run_script(
                            window,
                            &constants(),
                            include_str!("after_crash.js"),
                            false,
                            LIMIT,
                        )
                    }
                    _ => Ok(()),
                }
            };
            thread::spawn(move || match work(&window) {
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

/// Beendet den Prozess wie bei einem Absturz, der das Fenster zeichnet. Er gehört direkt dieser App.
fn crash_display() -> Result<(), String> {
    let own = process::id().to_string();
    let processes = fs::read_dir("/proc").map_err(|error| error.to_string())?;
    let display = processes.flatten().find_map(|entry| {
        // Zum Beispiel `42 (WebKitWebProces) S 7 …`, die 7 ist der Prozess darüber.
        let stat = fs::read_to_string(entry.path().join("stat")).ok()?;
        let (id, rest) = stat.split_once(" (WebKitWebProces) ")?;
        (rest.split(' ').nth(1) == Some(&*own)).then(|| id.to_owned())
    });
    let display = display.ok_or("Kein Prozess von WebKit gefunden")?;
    // `SEGV` finge WebKit ab, denn damit bemerkt es Fehler in WebAssembly.
    let killed = Command::new("kill").args(["-KILL", &display]).status();
    match killed {
        Ok(status) if status.success() => Ok(()),
        other => Err(format!("Prozess {display} läuft weiter: {other:?}")),
    }
}

/// Als temporärer Server gibt die App ihre Oberfläche an Browser weiter.
fn check_website(app: &AppHandle) {
    let website = ep_app::website(app);
    let text = |path: &str| {
        let file = website.find(path).expect("Datei der Website");
        (
            String::from_utf8_lossy(&file.content).into_owned(),
            file.media_type,
        )
    };
    let (page, kind) = text("index.html");
    // Dort trägt der temporäre Server ein, dass die Seite von ihm kommt.
    assert!(
        page.contains("<head>") && kind.starts_with("text/html"),
        "{kind}: {page}"
    );
    // Ohne den richtigen Typ startet der Browser das Programm nicht.
    for (end, kind) in [(".js", "javascript"), ("_bg.wasm", "application/wasm")] {
        let mut parts = page.split(['"', '\'']);
        let path = parts.find(|part| part.contains("ep-web") && part.ends_with(end));
        let path = path.expect("Programm in der Startseite");
        let found = text(path.trim_start_matches(['.', '/'])).1;
        assert!(found.contains(kind), "{path}: {found}");
    }
}

/// Schließt das Fenster wie die Person, lässt im Hintergrund weiter teilen und
/// lädt dann von außen.
fn close_while_sharing(window: &WebviewWindow) -> Result<(), String> {
    let text = |error: tauri::Error| error.to_string();
    let link = evaluate(
        window,
        "document.querySelector('.copy-rows dd code').textContent",
    )
    .ok_or("Kein Link")?;
    window.close().map_err(text)?;
    run_next(window, include_str!("close.js"))?;
    // Unter Linux wird das Fenster nur klein.
    let started = Instant::now();
    while !cfg!(target_os = "linux") && window.is_visible().map_err(text)? {
        if started.elapsed() > LIMIT {
            return Err("Das Fenster ist noch zu sehen".to_owned());
        }
        thread::sleep(Duration::from_millis(100));
    }
    let address = format!("{link}/0");
    let loading = async {
        let response = reqwest::get(&address).await?;
        Ok((response.status(), response.text().await?))
    };
    let runtime = Runtime::new().expect("Laufzeit");
    let (status, content) = runtime
        .block_on(loading)
        .map_err(|error: reqwest::Error| error.to_string())?;
    if !status.is_success() || content != CONTENT {
        return Err(format!("{address} liefert {status}: „{content}“"));
    }
    window.show().map_err(text)?;
    run_next(window, include_str!("end_share.js"))
}

/// Startet ein weiteres Skript auf derselben Seite.
fn run_next(window: &WebviewWindow, script: &str) -> Result<(), String> {
    let forget = window.eval("delete window.result");
    forget.map_err(|error| error.to_string())?;
    run_script(window, &constants(), script, false, LIMIT)
}

/// Meldet sich anstelle der Person an, sobald [`USES_BROWSER`] gilt. Vorher tut sie
/// nichts, damit das Skript abbrechen kann. Die Aufrufe zu zählen, ginge nicht: Bei
/// einem schnellen Abbruch öffnet die App den Browser gar nicht erst.
fn open_browser(url: &str) -> io::Result<()> {
    if USES_BROWSER.load(Ordering::SeqCst) {
        let url = url.to_owned();
        thread::spawn(move || Runtime::new().expect("Laufzeit").block_on(browse(&url)));
    }
    Ok(())
}

fn drive(window: &WebviewWindow, scripts: &[&str]) -> Result<(), String> {
    let (last, others) = scripts.split_last().expect("jeder Schritt hat ein Skript");
    let constants = constants();
    for script in others {
        run_script(window, &constants, script, true, LIMIT)?;
    }
    run_script(window, &constants, last, false, LIMIT)
}

/// Was die Skripte schon kennen.
fn constants() -> String {
    let value = |name| env::var(name).unwrap_or_default();
    format!(
        "const SERVER = {:?}, CODE = {:?}, VERSION = {:?};",
        value(SERVER),
        value(CODE),
        Version::of_this_build().to_string()
    )
}
