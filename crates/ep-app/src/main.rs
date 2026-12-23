// Ohne das öffnet Windows neben der App ein leeres Konsolenfenster.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(feature = "update-test")]
#[path = "../examples/update_test/app.rs"]
mod update_test;

#[cfg(feature = "update-test")]
fn main() {
    update_test::run();
}

#[cfg(all(feature = "window", not(feature = "update-test")))]
fn main() {
    ep_app::app()
        .run(ep_app::context())
        .expect("Die App konnte nicht starten");
}

// Mit `required-features` bräche `cargo kani --workspace` ab, weil Kani jedes
// Programm einzeln baut.
#[cfg(not(feature = "window"))]
fn main() -> std::process::ExitCode {
    eprintln!("Diese App wurde ohne Fenster gebaut. Bitte mit --features window bauen.");
    std::process::ExitCode::FAILURE
}
