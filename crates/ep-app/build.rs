fn main() {
    #[cfg(feature = "window")]
    {
        // Nur was hier steht, lässt sich in `capabilities/` freigeben. Ohne diese
        // Liste dürfte die Oberfläche jede Funktion der App aufrufen.
        let commands = tauri_build::AppManifest::new().commands(&[
            "load",
            "write",
            "decide",
            "discard_rejected",
            "discard_refused",
            "overview",
            "connect",
            "request",
            "trust_new_server",
            "load_local",
            "hand_over",
            "shares",
            "choose_files",
            "share",
            "extend_share",
            "end_share",
            "answer_closing",
        ]);
        let attributes = tauri_build::Attributes::new().app_manifest(commands);
        tauri_build::try_build(attributes).expect("Die Angaben für Tauri sind ungültig");
    }
}
