//! Die App im Test für Updates. Sie bedient sich selbst: Der alte Stand gibt etwas
//! ein und klickt auf „Update“, der neue sieht nach, ob noch alles da ist.

#[path = "../click_test/drive.rs"]
mod drive;
#[path = "plan.rs"]
mod plan;

use std::{fs, process, thread, time::Duration};

use ep_version::Release;
use tauri::{Manager, WebviewWindow};

use plan::Plan;

/// Eigene Daten, damit die der echten App unberührt bleiben.
const IDENTIFIER: &str = "io.github.wrdoll770.eventplanner.updatetest";
const LIMIT: Duration = Duration::from_secs(5 * 60);

pub fn run() {
    let mut context = ep_app::context();
    context.config_mut().identifier = IDENTIFIER.to_owned();
    ep_app::app()
        .setup(|app| {
            let window = app.get_webview_window("main").expect("Fenster");
            thread::spawn(move || {
                let result = match test(&window) {
                    Ok(()) => plan::SUCCESS.to_owned(),
                    Err(problem) => problem,
                };
                fs::write(plan::result_file(), result).expect("Ergebnis schreiben");
                process::exit(0);
            });
            Ok(())
        })
        .run(context)
        .expect("Start der App");
}

fn test(window: &WebviewWindow) -> Result<(), String> {
    let plan = fs::read(plan::plan_file()).map_err(|error| error.to_string())?;
    let plan: Plan = serde_json::from_slice(&plan).map_err(|error| error.to_string())?;
    let current = Release::of_this_build().map(|release| release.to_string());
    let script = if current.as_ref() == Some(&plan.target) {
        include_str!("after.js")
    } else {
        include_str!("before.js")
    };
    let constants = format!("const SERVER = {:?}, CODE = {:?};", plan.server, plan.code);
    drive::run_script(window, &constants, script, false, LIMIT)
        .map_err(|problem| format!("{current:?}: {problem}"))
}
