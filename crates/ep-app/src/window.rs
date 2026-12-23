use std::{collections::BTreeSet, io};

use ep_core::Id;
use ep_json::{Answer, DecideRequest, Overview, ServerAnswer, ServerRequest, WriteRequest};
use ep_version::Release;
use tauri::{AppHandle, Builder, Context, Manager, State, Url, Wry, plugin};
use tokio::sync::OnceCell;

mod update;

use crate::{
    AppError, Backend,
    notification::{self, Notify},
};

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

/// Was das Betriebssystem für die App tut. Der Klicktest ersetzt es.
#[derive(Clone, Copy)]
pub struct System {
    /// Öffnet eine Adresse im normalen Browser.
    pub open_browser: fn(&str) -> io::Result<()>,
    pub notify: Notify,
    pub updates: Updates,
}

/// Woran die App erkennt, ob ein Update echt und neuer ist.
#[derive(Clone, Copy)]
pub struct Updates {
    /// Öffentlicher Schlüssel von `tauri signer generate`. Ohne ihn gibt es keine
    /// Updates.
    pub key: Option<&'static str>,
    /// Der laufende Stand.
    pub current: Option<Release>,
}

impl Updates {
    /// Den Schlüssel nennt `EP_UPDATE_KEY` beim Übersetzen. So kann ihn später
    /// niemand austauschen, auch der Server nicht.
    fn of_this_build() -> Self {
        Self {
            key: option_env!("EP_UPDATE_KEY").filter(|key| !key.is_empty()),
            current: Release::of_this_build(),
        }
    }
}

/// Der Text eines Fehlers geht so an die Person vor dem Bildschirm.
type Reply<T> = Result<T, String>;

#[tauri::command]
async fn load(app: AppHandle, data: State<'_, Data>, account: Option<String>) -> Reply<Answer> {
    let backend = data.backend(&app).await?;
    text(backend.load(read_account(account)?).await)
}

#[tauri::command]
async fn write(
    app: AppHandle,
    data: State<'_, Data>,
    account: Option<String>,
    request: WriteRequest,
) -> Reply<Answer> {
    let backend = data.backend(&app).await?;
    text(backend.write(read_account(account)?, request).await)
}

#[tauri::command]
async fn decide(
    app: AppHandle,
    data: State<'_, Data>,
    account: Option<String>,
    request: DecideRequest,
) -> Reply<Answer> {
    let backend = data.backend(&app).await?;
    text(backend.decide(read_account(account)?, request).await)
}

#[tauri::command]
async fn discard_rejected(
    app: AppHandle,
    data: State<'_, Data>,
    account: Option<String>,
    decision: String,
) -> Reply<()> {
    let backend = data.backend(&app).await?;
    let account = read_account(account)?;
    text(backend.discard_rejected(account, &decision).await)
}

#[tauri::command]
async fn discard_refused(
    app: AppHandle,
    data: State<'_, Data>,
    account: Option<String>,
    changes: Vec<String>,
) -> Reply<()> {
    let backend = data.backend(&app).await?;
    let account = read_account(account)?;
    text(backend.discard_refused(account, &read_ids(&changes)?).await)
}

#[tauri::command]
async fn overview(app: AppHandle, data: State<'_, Data>, seen: u64) -> Reply<Overview> {
    Ok(data.backend(&app).await?.overview(seen).await)
}

#[tauri::command]
async fn connect(app: AppHandle, data: State<'_, Data>, address: Option<String>) -> Reply<()> {
    let backend = data.backend(&app).await?;
    text(backend.connect(address.as_deref()).await)
}

#[tauri::command]
async fn request(
    app: AppHandle,
    data: State<'_, Data>,
    request: ServerRequest,
) -> Reply<ServerAnswer> {
    let backend = data.backend(&app).await?;
    text(backend.request(request).await)
}

/// Wartet, bis sich die Person im Browser angemeldet hat. `false` heißt abgebrochen.
/// Welche Adresse sich öffnet, bestimmt die App und nicht die Oberfläche.
#[tauri::command]
async fn sign_in_with_browser(
    app: AppHandle,
    data: State<'_, Data>,
    system: State<'_, System>,
) -> Reply<bool> {
    let backend = data.backend(&app).await?;
    let is_signed_in = text(backend.sign_in_with_browser(system.open_browser).await)?;
    if is_signed_in && let Some(window) = app.get_webview_window("main") {
        // Holt die App vor den Browser, wo das System es erlaubt.
        let _ = window.set_focus();
    }
    Ok(is_signed_in)
}

#[tauri::command]
async fn cancel_browser_login(app: AppHandle, data: State<'_, Data>) -> Reply<()> {
    data.backend(&app).await?.cancel_browser_login();
    Ok(())
}

#[tauri::command]
async fn trust_new_server(app: AppHandle, data: State<'_, Data>) -> Reply<()> {
    text(data.backend(&app).await?.trust_new_server().await)
}

#[tauri::command]
async fn load_local(app: AppHandle, data: State<'_, Data>) -> Reply<Answer> {
    text(data.backend(&app).await?.load_local().await)
}

#[tauri::command]
async fn hand_over(app: AppHandle, data: State<'_, Data>, projects: Vec<String>) -> Reply<()> {
    let backend = data.backend(&app).await?;
    text(backend.hand_over(&read_ids(&projects)?).await)
}

/// Zeigt eine Benachrichtigung des Betriebssystems. `true` heißt angeklickt.
#[tauri::command]
async fn show_notification(
    app: AppHandle,
    system: State<'_, System>,
    title: String,
    text: String,
) -> Reply<bool> {
    let notify = system.notify;
    notification::show(app, notify, title, text).await
}

fn text<T>(result: Result<T, AppError>) -> Reply<T> {
    result.map_err(|error| error.to_string())
}

fn read_account(account: Option<String>) -> Reply<Option<Id>> {
    account.as_deref().map(read_id).transpose()
}

fn read_ids(ids: &[String]) -> Reply<BTreeSet<Id>> {
    ids.iter().map(|id| read_id(id)).collect()
}

fn read_id(id: &str) -> Reply<Id> {
    text(id.parse().map_err(|_| AppError::InvalidRequest))
}

/// Die App mit allem, was die Oberfläche aufrufen kann.
pub fn app() -> Builder<Wry> {
    app_with(System {
        open_browser: |url| open::that_detached(url),
        notify: notification::show_with_system,
        updates: Updates::of_this_build(),
    })
}

/// Wie [`app`], aber mit einem anderen Betriebssystem. So kommt der Klicktest ohne
/// echten Browser und ohne echte Benachrichtigungen aus.
pub fn app_with(system: System) -> Builder<Wry> {
    let stay = plugin::Builder::<Wry>::new("stay")
        .on_navigation(|_, url| is_own_page(url))
        .build();
    Builder::default()
        .plugin(stay)
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(Data::default())
        .manage(system)
        .invoke_handler(tauri::generate_handler![
            load,
            write,
            decide,
            discard_rejected,
            discard_refused,
            overview,
            connect,
            request,
            sign_in_with_browser,
            cancel_browser_login,
            trust_new_server,
            load_local,
            hand_over,
            show_notification,
            update::find_update,
            update::install_update,
        ])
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
            Some("127.0.0.1") => tauri::is_dev() && url.port() == Some(8081),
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
