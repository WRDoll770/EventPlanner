//! Führt Skripte im Fenster der App aus. Auch der Test für Updates nutzt das.

use std::{
    env, fs, io,
    path::Path,
    process::Command,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use tauri::WebviewWindow;

const HELPERS: &str = include_str!("helpers.js");
/// Nach einem Ablauf kommt hierhin ein Bild vom Bildschirm, nur unter Linux.
const PICTURE: &str = "KLICKTEST_BILD";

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
                     (async () => {{
                         {constants}\n{HELPERS}\n{script}
                         check(`Die Oberfläche ist abgestürzt: ${{crashes}}`, crashes.length === 0);
                     }})().then(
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
    Err(format!(
        "Zeit abgelaufen, Stand: „{last}“, Seite: {page}\n{}",
        diagnosis(window, has_started)
    ))
}

/// Sagt nach einem Ablauf, ob die Seite, der Prozess dahinter oder der Test hängt.
fn diagnosis(window: &WebviewWindow, has_started: bool) -> String {
    let script = if has_started { "ja" } else { "nein" };
    let page = evaluate(window, "`${document.readyState}, ${location.href}`");
    let page = page.unwrap_or_else(|| "antwortet nicht auf Skripte".to_owned());
    let address = window
        .url()
        .map_or_else(|e| e.to_string(), |url| url.into());
    let mut lines = vec![
        format!("Skript gestartet: {script}"),
        format!("Seite: {page}"),
        format!("Adresse laut Fenster: {address}"),
    ];
    if cfg!(target_os = "linux") {
        let found = webkit_processes().unwrap_or_else(|error| vec![error.to_string()]);
        if found.is_empty() {
            lines.push("Kein Prozess von WebKit läuft".to_owned());
        }
        lines.extend(found);
        lines.extend(env::var_os(PICTURE).map(|path| take_picture(Path::new(&path))));
    }
    lines.join("\n")
}

/// Alle Prozesse von WebKit mit ihrem Zustand, auch die einer anderen App.
fn webkit_processes() -> io::Result<Vec<String>> {
    let mut found = Vec::new();
    for entry in fs::read_dir("/proc")? {
        // Ein Prozess kann inzwischen weg sein.
        let Ok(stat) = fs::read_to_string(entry?.path().join("stat")) else {
            continue;
        };
        found.extend(webkit_process(&stat));
    }
    Ok(found)
}

/// `stat` ist zum Beispiel `42 (WebKitWebProces) S 1 …`. Der Name ist dort gekürzt.
fn webkit_process(stat: &str) -> Option<String> {
    let (id, rest) = stat.split_once(" (")?;
    let (name, rest) = rest.rsplit_once(") ")?;
    if !name.starts_with("WebKit") {
        return None;
    }
    let state = match rest.chars().next()? {
        'R' => "rechnet",
        'S' | 'I' => "wartet",
        'D' => "wartet auf ein Gerät",
        'T' | 't' => "angehalten",
        'Z' | 'X' => "beendet",
        _ => "unbekannt",
    };
    Some(format!("{name} (Prozess {id}): {state}"))
}

fn take_picture(path: &Path) -> String {
    let status = Command::new("import")
        .args(["-window", "root"])
        .arg(path)
        .status();
    match status {
        Ok(status) if status.success() => format!("Bild vom Bildschirm: {}", path.display()),
        Ok(status) => format!("Kein Bild vom Bildschirm: {status}"),
        Err(error) => format!("Kein Bild vom Bildschirm: {error}"),
    }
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
