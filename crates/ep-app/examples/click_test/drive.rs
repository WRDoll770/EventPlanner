//! Führt Skripte im Fenster der App aus. Auch der Test für Updates nutzt das.

use std::{
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use tauri::WebviewWindow;

const HELPERS: &str = include_str!("helpers.js");

/// Startet das Skript, sobald die Seite steht, und wartet auf sein Ergebnis.
/// `constants` kennt das Skript schon.
pub fn run_script(
    window: &WebviewWindow,
    constants: &str,
    script: &str,
    may_reload: bool,
    limit: Duration,
) -> Result<(), String> {
    let started = Instant::now();
    let mut has_started = false;
    let mut last = String::new();
    while started.elapsed() < limit {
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
pub fn evaluate(window: &WebviewWindow, script: &str) -> Option<String> {
    let (sender, receiver) = mpsc::channel();
    let send = move |answer: String| {
        let _ = sender.send(answer);
    };
    window.eval_with_callback(script, send).ok()?;
    let answer = receiver.recv_timeout(Duration::from_secs(5)).ok()?;
    // Der Text kommt als JSON an, unter macOS mit `\/` statt `/`.
    serde_json::from_str(&answer).ok()
}
