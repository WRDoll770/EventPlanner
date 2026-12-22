// Ohne das öffnet Windows neben der App ein leeres Konsolenfenster.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    ep_app::app()
        .run(ep_app::context())
        .expect("Die App konnte nicht starten");
}
