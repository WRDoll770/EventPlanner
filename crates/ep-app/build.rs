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
            "send_bytes",
            "attachment",
            "model_part",
            "save_attachment",
            "file_content",
            "save_file",
            "save_bytes",
            "offline_files",
            "keep_offline",
            "add_file_part",
            "handed_files",
            "decide_handed_file",
            "save_plugin_version",
            "plugin_image",
            "sign_in_with_browser",
            "cancel_browser_login",
            "trust_new_server",
            "load_local",
            "hand_over",
            "decide_device",
            "decide_browser",
            "kick_all_devices",
            "allow_bridge",
            "allow_share",
            "allow_browser_way",
            "ask_temp_server",
            "shares",
            "choose_files",
            "share",
            "extend_share",
            "offer_online",
            "end_share",
            "received",
            "choose_receive_folder",
            "receive",
            "act_on_received",
            "answer_closing",
            "show_notification",
            "find_update",
            "install_update",
        ]);
        let attributes = tauri_build::Attributes::new().app_manifest(commands);
        tauri_build::try_build(attributes).expect("Die Angaben für Tauri sind ungültig");
    }
}
