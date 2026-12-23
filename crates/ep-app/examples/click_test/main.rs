//! Klicktest für die fertige App, mit echtem Fenster auf jedem System.
//!
//! Er legt ohne Server ein Projekt an, schließt die App, startet sie neu und
//! sucht das Projekt. Danach verbindet er sie mit einem Server auf diesem
//! Rechner, übergibt das Projekt, sieht ein PDF an, teilt eine Datei auch mit
//! geschlossenem Fenster, empfängt sie selbst wieder,
//! meldet sich ab und über einen nachgebauten Anmeldedienst wieder an. Den Browser
//! ersetzt er dabei. Außerdem prüft er, dass die Oberfläche sonst nichts darf.
//! Aufruf siehe `README.md`. Die Daten liegen in einem eigenen Ordner, die der echten
//! App bleiben unberührt.

#[path = "../../tests/common/mod.rs"]
mod common;

use std::{
    env, fs, io,
    path::PathBuf,
    process::{self, Command, ExitCode},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

use common::{TestServer, browse, start_provider};
use ep_app::System;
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
/// Ordner, der die Downloads der Person ersetzt.
const DOWNLOADS: &str = "KLICKTEST_DOWNLOADS";
/// Diese Datei wählt der Test an Stelle der Person aus.
const FILE: &str = "KLICKTEST_DATEI";
/// Und diesen Ordner für das, was die App empfängt.
const FOLDER: &str = "KLICKTEST_ORDNER";
const CONTENT: &str = "Nur für den Klicktest erfunden.";
/// Hier geht es nach dem Skript in Rust weiter.
const SHARE: &str = "teilen";
const LIMIT: Duration = Duration::from_secs(60);
const HELPERS: &str = include_str!("helpers.js");
/// Lädt sich die Seite zwischendurch neu, geht es mit dem nächsten Skript weiter.
const STEPS: [(&str, &[&str]); 8] = [
    ("anlegen", &[include_str!("create.js")]),
    ("wiederfinden", &[include_str!("find.js")]),
    ("verbinden", &[include_str!("connect.js")]),
    ("Dateien im Chat", &[include_str!("chat.js")]),
    ("Datei ansehen", &[include_str!("view_file.js")]),
    (SHARE, &[include_str!("share.js")]),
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
    let (name, scripts) = scripts.expect("diesen Schritt gibt es nicht");
    run_app(scripts, *name == SHARE)
}

/// Jeder Schritt läuft in einem eigenen Prozess, wie nach echtem Beenden.
fn run_all() -> ExitCode {
    let program = env::current_exe().expect("eigener Pfad");
    // Der Server läuft hier weiter, während die App neu startet.
    let folder = TempDir::new().expect("Ordner für den Server");
    let downloads = TempDir::new().expect("Ordner für Downloads");
    let received = TempDir::new().expect("Ordner für Empfangenes");
    let runtime = Runtime::new().expect("Laufzeit");
    let server = runtime.block_on(async {
        TestServer::start_with_provider(folder.path(), start_provider().await).await
    });
    let file = folder.path().join("Lageplan.txt");
    fs::write(&file, CONTENT).expect("Datei zum Teilen");
    let names = STEPS.map(|(name, _)| name);
    for name in [CLEAR].into_iter().chain(names) {
        let status = Command::new(&program)
            .arg(name)
            .env(SERVER, &server.address)
            .env(CODE, &server.code)
            .env(DOWNLOADS, downloads.path())
            .env(FILE, &file)
            .env(FOLDER, received.path())
            .status()
            .expect("Start");
        if !status.success() {
            eprintln!("„{name}“ ist gescheitert: {status}");
            return ExitCode::FAILURE;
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

fn run_app(scripts: &'static [&'static str], shares: bool) -> ExitCode {
    let system = System {
        open_browser,
        downloads: |_| Ok(env::var_os(DOWNLOADS).expect("Ordner für Downloads").into()),
        notify: |_, title, text| Ok(title == "angeklickt" && text == "<b>Text</b>"),
        choose_files: |_| Some(vec![PathBuf::from(env::var_os(FILE)?)]),
        choose_folder: |_| Some(PathBuf::from(env::var_os(FOLDER)?)),
    };
    ep_app::app_with(system)
        .setup(move |app| {
            let window = app.get_webview_window("main").expect("Fenster");
            let app = app.handle().clone();
            check_website(&app);
            let work = move |window: &WebviewWindow| {
                drive(window, scripts)?;
                if shares {
                    run_next(window, include_str!("receive.js"))?;
                    close_while_sharing(window)
                } else {
                    Ok(())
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
    run_script(window, script, false)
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
    for script in others {
        run_script(window, script, true)?;
    }
    run_script(window, last, false)
}

/// Startet das Skript, sobald die Seite steht, und wartet auf sein Ergebnis.
fn run_script(window: &WebviewWindow, script: &str, may_reload: bool) -> Result<(), String> {
    let value = |name| env::var(name).unwrap_or_default();
    let constants = format!(
        "const SERVER = {:?}, CODE = {:?}, VERSION = {:?};",
        value(SERVER),
        value(CODE),
        Version::of_this_build().to_string()
    );
    let started = Instant::now();
    let mut has_started = false;
    let mut last = String::new();
    while started.elapsed() < LIMIT {
        thread::sleep(Duration::from_millis(200));
        if !has_started {
            has_started = evaluate(
                window,
                "String(!!document.querySelector('h1') && window.result === undefined)",
            )
            .is_some_and(|answer| answer.contains("true"));
            if has_started {
                let start = format!(
                    "window.result = 'läuft';
                     (async () => {{ {constants}\n{HELPERS}\n{script} }})().then(
                         () => {{ window.result = 'fertig'; }},
                         (error) => {{ window.result = 'Fehler: ' + error; }});"
                );
                window.eval(start).map_err(|error| error.to_string())?;
            }
            continue;
        }
        last = evaluate(window, "String(window.result)").unwrap_or_default();
        // Beim Neuladen verschwindet das Ergebnis des Skripts.
        let has_reloaded = last.contains("undefined");
        if last.contains("fertig") || has_reloaded && may_reload {
            return Ok(());
        }
        if last.contains("Fehler") {
            return Err(last);
        }
    }
    let page = evaluate(window, "document.body.innerText").unwrap_or_default();
    Err(format!("Zeit abgelaufen, Stand: „{last}“, Seite: {page}"))
}

/// Das Skript muss einen Text liefern.
fn evaluate(window: &WebviewWindow, script: &str) -> Option<String> {
    let (sender, receiver) = mpsc::channel();
    let send = move |answer: String| {
        let _ = sender.send(answer);
    };
    window.eval_with_callback(script, send).ok()?;
    let answer = receiver.recv_timeout(Duration::from_secs(5)).ok()?;
    // Der Text kommt als JSON an, unter macOS mit `\/` statt `/`.
    serde_json::from_str(&answer).ok()
}
