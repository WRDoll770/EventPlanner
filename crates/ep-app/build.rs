fn main() {
    #[cfg(feature = "window")]
    {
        // Nur was hier steht, lässt sich in `capabilities/` freigeben. Ohne diese
        // Liste dürfte die Oberfläche jede Funktion der App aufrufen.
        let commands = tauri_build::AppManifest::new().commands(&["load", "write"]);
        let attributes = tauri_build::Attributes::new().app_manifest(commands);
        tauri_build::try_build(attributes).expect("Die Angaben für Tauri sind ungültig");
    }
}
