use ep_json::{Answer, WriteRequest};
use tauri::{AppHandle, Builder, Context, Manager, State, Url, Wry, plugin};
use tokio::sync::OnceCell;

use crate::Backend;

/// Öffnet die Daten beim ersten Zugriff. Klappt das nicht, zeigt die Oberfläche
/// den Grund, und der nächste Zugriff versucht es noch einmal.
#[derive(Default)]
struct Data(OnceCell<Backend>);

impl Data {
    async fn backend(&self, app: &AppHandle) -> Result<&Backend, String> {
        self.0
            .get_or_try_init(|| async {
                // Nicht der Ordner, den Windows in Firmennetzen auf einen Server
                // kopiert. Dort wäre die Datenbank nicht sicher.
                let folder = app
                    .path()
                    .app_local_data_dir()
                    .map_err(|error| error.to_string())?;
                Backend::open(&folder)
                    .await
                    .map_err(|error| error.to_string())
            })
            .await
    }
}

#[tauri::command]
async fn load(app: AppHandle, data: State<'_, Data>) -> Result<Answer, String> {
    let backend = data.backend(&app).await?;
    backend.load().await.map_err(|error| error.to_string())
}

#[tauri::command]
async fn write(
    app: AppHandle,
    data: State<'_, Data>,
    request: WriteRequest,
) -> Result<Answer, String> {
    let backend = data.backend(&app).await?;
    backend
        .write(request)
        .await
        .map_err(|error| error.to_string())
}

/// Die App mit allem, was die Oberfläche aufrufen kann.
pub fn app() -> Builder<Wry> {
    let stay = plugin::Builder::<Wry>::new("stay")
        .on_navigation(|_, url| is_own_page(url))
        .build();
    Builder::default()
        .plugin(stay)
        .manage(Data::default())
        .invoke_handler(tauri::generate_handler![load, write])
}

/// Angaben aus `tauri.conf.json`, die Rechte der Oberfläche und die Website.
pub fn context() -> Context {
    tauri::generate_context!()
}

/// Das Fenster zeigt nur die eigene Oberfläche, nie eine fremde Website.
fn is_own_page(url: &Url) -> bool {
    match url.scheme() {
        "tauri" => true,
        // So heißt dieselbe Seite unter Windows.
        "http" | "https" => match url.host_str() {
            Some("tauri.localhost") => true,
            // `trunk serve` beim Entwickeln.
            Some("127.0.0.1") => tauri::is_dev() && url.port() == Some(8080),
            _ => false,
        },
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_never_shows_foreign_pages() {
        for own in [
            "tauri://localhost/",
            "tauri://localhost/#/material",
            "http://tauri.localhost/",
        ] {
            assert!(is_own_page(&own.parse().unwrap()), "{own}");
        }
        for foreign in [
            "https://example.com/",
            "http://tauri.localhost.example.com/",
            "http://127.0.0.1:9000/",
            "file:///etc/passwd",
            "data:text/html,x",
        ] {
            assert!(!is_own_page(&foreign.parse().unwrap()), "{foreign}");
        }
    }
}
