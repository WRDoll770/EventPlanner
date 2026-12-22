//! Klicktest für die fertige App, mit echtem Fenster auf jedem System.
//!
//! Er legt ein Projekt an, schließt die App, startet sie neu und sucht das
//! Projekt. Außerdem prüft er, dass die Oberfläche sonst nichts darf. Aufruf
//! siehe `README.md`. Die Daten liegen in einem eigenen Ordner, die der echten
//! App bleiben unberührt.

use std::{
    env, fs,
    process::{self, Command, ExitCode},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use tauri::{Context, Manager, WebviewWindow};

const IDENTIFIER: &str = "io.github.wrdoll770.eventplanner.klicktest";
/// Löscht die Daten des vorigen Klicktests.
const CLEAR: &str = "leeren";
const LIMIT: Duration = Duration::from_secs(60);
const HELPERS: &str = include_str!("helpers.js");
const STEPS: [(&str, &str); 2] = [
    ("anlegen", include_str!("create.js")),
    ("wiederfinden", include_str!("find.js")),
];

fn main() -> ExitCode {
    let Some(step) = env::args().nth(1) else {
        return run_all();
    };
    if step == CLEAR {
        clear();
    }
    let script = STEPS.iter().find(|(name, _)| *name == step);
    run_app(script.expect("diesen Schritt gibt es nicht").1)
}

/// Jeder Schritt läuft in einem eigenen Prozess, wie nach echtem Beenden.
fn run_all() -> ExitCode {
    let program = env::current_exe().expect("eigener Pfad");
    let names = STEPS.map(|(name, _)| name);
    for name in [CLEAR].into_iter().chain(names) {
        let status = Command::new(&program).arg(name).status().expect("Start");
        if !status.success() {
            eprintln!("„{name}“ ist gescheitert: {status}");
            return ExitCode::FAILURE;
        }
        println!("„{name}“ hat geklappt.");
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

fn run_app(script: &'static str) -> ExitCode {
    ep_app::app()
        .setup(move |app| {
            let window = app.get_webview_window("main").expect("Fenster");
            let app = app.handle().clone();
            thread::spawn(move || match drive(&window, script) {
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

/// Startet das Skript, sobald die Seite steht, und wartet auf sein Ergebnis.
fn drive(window: &WebviewWindow, script: &str) -> Result<(), String> {
    let started = Instant::now();
    let mut has_started = false;
    let mut last = String::new();
    while started.elapsed() < LIMIT {
        thread::sleep(Duration::from_millis(200));
        if !has_started {
            has_started = evaluate(window, "String(!!document.querySelector('h1'))")
                .is_some_and(|answer| answer.contains("true"));
            if has_started {
                let start = format!(
                    "window.result = 'läuft';
                     (async () => {{ {HELPERS}\n{script} }})().then(
                         () => {{ window.result = 'fertig'; }},
                         (error) => {{ window.result = 'Fehler: ' + error; }});"
                );
                window.eval(start).map_err(|error| error.to_string())?;
            }
            continue;
        }
        last = evaluate(window, "String(window.result)").unwrap_or_default();
        if last.contains("fertig") {
            return Ok(());
        }
        if last.contains("Fehler") {
            return Err(last);
        }
    }
    let page = evaluate(window, "document.body.innerText").unwrap_or_default();
    Err(format!("Zeit abgelaufen, Stand: „{last}“, Seite: {page}"))
}

fn evaluate(window: &WebviewWindow, script: &str) -> Option<String> {
    let (sender, receiver) = mpsc::channel();
    let send = move |answer| {
        let _ = sender.send(answer);
    };
    window.eval_with_callback(script, send).ok()?;
    receiver.recv_timeout(Duration::from_secs(5)).ok()
}
