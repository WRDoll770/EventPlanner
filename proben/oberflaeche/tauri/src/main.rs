fn main() {
    tauri::Builder::default()
        .run(tauri::generate_context!())
        .expect("Probe konnte nicht starten");
}
