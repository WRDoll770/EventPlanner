use std::{collections::BTreeSet, io, path::PathBuf, time::Duration};

use ep_core::{FileContent, Id, ObjectRef};
use ep_json::{
    Answer, DecideRequest, DeviceDecision, HandedFiles, OfflineFiles, Overview, ReceiveAnswer,
    ReceiveRequest, Received, ReceivedAction, ServerAnswer, ServerRequest, WriteRequest,
};
use ep_sync::temp_share::{ChosenFiles, Link, ShareOverview};
use ep_version::Release;
use percent_encoding::percent_decode;
use tauri::{
    AppHandle, Builder, Context, Manager, State, Url, WebviewWindow, WindowEvent, Wry,
    ipc::{self, InvokeBody},
    plugin,
};
use tauri_plugin_dialog::DialogExt;
use tokio::sync::OnceCell;

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod crash;
mod update;

use crate::{
    AppError, Backend, WebFile, WebFiles,
    background::{self, Background, CloseAnswer},
    notification::{self, Notify},
};

/// Name des einzigen Fensters.
pub const MAIN: &str = "main";

/// Öffnet die Daten beim ersten Zugriff. Klappt das nicht, zeigt die Oberfläche
/// den Grund, und der nächste Zugriff versucht es noch einmal.
#[derive(Default)]
pub struct Data(OnceCell<Backend>);

impl Data {
    /// `None`, solange die Oberfläche noch nichts gefragt hat.
    pub fn opened(&self) -> Option<&Backend> {
        self.0.get()
    }

    async fn backend(&self, app: &AppHandle) -> Result<&Backend, String> {
        self.0
            .get_or_try_init(|| async {
                // Nicht der Ordner, den Windows in Firmennetzen auf einen Server
                // kopiert. Dort wäre die Datenbank nicht sicher.
                let folder = app
                    .path()
                    .app_local_data_dir()
                    .map_err(|error| error.to_string())?;
                Backend::open(&folder, website(app))
                    .await
                    .map_err(|error| error.to_string())
            })
            .await
    }
}

/// Dieselbe Oberfläche wie im Fenster, für Browser im lokalen Netz.
pub fn website(app: &AppHandle) -> WebFiles {
    let files = app.asset_resolver();
    WebFiles::new(move |path| {
        let file = files.get(path.to_owned())?;
        Some(WebFile {
            content: file.bytes,
            media_type: file.mime_type,
        })
    })
}

/// Was das Betriebssystem für die App tut. Der Klicktest ersetzt es.
#[derive(Clone, Copy)]
pub struct System {
    /// Öffnet eine Adresse im normalen Browser.
    pub open_browser: fn(&str) -> io::Result<()>,
    pub notify: Notify,
    /// Der Ordner für Downloads.
    pub downloads: fn(&AppHandle) -> tauri::Result<PathBuf>,
    /// Lässt die Person Dateien aussuchen und wartet darauf. `None` heißt
    /// abgebrochen.
    pub choose_files: fn(&WebviewWindow) -> Option<Vec<PathBuf>>,
    /// Lässt die Person einen Ordner aussuchen und wartet darauf. `None` heißt
    /// abgebrochen.
    pub choose_folder: fn(&WebviewWindow) -> Option<PathBuf>,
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

/// Schickt einen Teil einer Datei an den Server. Der Körper sind die Bytes, der Pfad
/// steht daneben. Als JSON wäre jeder Teil ein Vielfaches so groß.
#[tauri::command]
async fn send_bytes(
    app: AppHandle,
    data: State<'_, Data>,
    request: ipc::Request<'_>,
) -> Reply<ServerAnswer> {
    let path = request.headers().get("path");
    let path = path.and_then(|path| path.to_str().ok().map(str::to_owned));
    let (Some(path), Some(bytes)) = (path, read_bytes(request.body())) else {
        return text(Err(AppError::InvalidRequest));
    };
    let backend = data.backend(&app).await?;
    text(backend.send_bytes(&path, bytes).await)
}

/// Wo das System keine rohen Bytes durchlässt, macht Tauri daraus eine Liste von
/// Zahlen.
fn read_bytes(body: &InvokeBody) -> Option<Vec<u8>> {
    match body {
        InvokeBody::Raw(bytes) => Some(bytes.clone()),
        InvokeBody::Json(list) => {
            let bytes = list.as_array()?.iter();
            bytes.map(|byte| byte.as_u64()?.try_into().ok()).collect()
        }
    }
}

/// Der Inhalt einer Datei an einer Chat-Nachricht.
#[tauri::command]
async fn attachment(
    app: AppHandle,
    data: State<'_, Data>,
    message: String,
    number: usize,
) -> Reply<ipc::Response> {
    let backend = data.backend(&app).await?;
    let content = text(backend.attachment(read_id(&message)?, number).await)?;
    Ok(ipc::Response::new(content))
}

/// Ein Teil eines 3D-Modells, von `start` bis vor `end`.
#[tauri::command]
async fn model_part(
    app: AppHandle,
    data: State<'_, Data>,
    project: String,
    hash: String,
    start: u64,
    end: u64,
) -> Reply<ipc::Response> {
    let backend = data.backend(&app).await?;
    let project = read_id(&project)?;
    let content = text(backend.model_part(project, &hash, start..end).await)?;
    Ok(ipc::Response::new(content))
}

/// Speichert eine Datei an einer Chat-Nachricht. In welchem Ordner, bestimmt die App
/// und nicht die Oberfläche.
#[tauri::command]
async fn save_attachment(
    app: AppHandle,
    data: State<'_, Data>,
    system: State<'_, System>,
    message: String,
    number: usize,
    name: String,
) -> Reply<String> {
    let folder = (system.downloads)(&app).map_err(|error| error.to_string())?;
    let backend = data.backend(&app).await?;
    let message = read_id(&message)?;
    text(
        backend
            .save_attachment(message, number, &folder, &name)
            .await,
    )
}

/// Der Inhalt einer Datei aus einem Projekt, um sie zu zeigen.
#[tauri::command]
async fn file_content(
    app: AppHandle,
    data: State<'_, Data>,
    project: String,
    entry: String,
    version: Option<String>,
) -> Reply<ipc::Response> {
    let backend = data.backend(&app).await?;
    let file = ObjectRef {
        project: read_id(&project)?,
        object: read_id(&entry)?,
    };
    let version = version.as_deref().map(read_id).transpose()?;
    let content = text(backend.file_content(file, version).await)?;
    Ok(ipc::Response::new(content))
}

/// Speichert eine Datei aus einem Projekt, sonst wie [`save_attachment`].
#[tauri::command]
async fn save_file(
    app: AppHandle,
    data: State<'_, Data>,
    system: State<'_, System>,
    project: String,
    entry: String,
    version: Option<String>,
    name: String,
) -> Reply<String> {
    let folder = (system.downloads)(&app).map_err(|error| error.to_string())?;
    let backend = data.backend(&app).await?;
    let file = ObjectRef {
        project: read_id(&project)?,
        object: read_id(&entry)?,
    };
    let version = version.as_deref().map(read_id).transpose()?;
    text(backend.save_file(file, version, &folder, &name).await)
}

/// Speichert etwas, das die Oberfläche schon hat, zum Beispiel eine Datei aus einem
/// Archiv. Sonst wie [`save_attachment`].
#[tauri::command]
async fn save_bytes(
    app: AppHandle,
    data: State<'_, Data>,
    system: State<'_, System>,
    request: ipc::Request<'_>,
) -> Reply<String> {
    let name = request.headers().get("name").and_then(|name| {
        let name = percent_decode(name.as_bytes()).decode_utf8().ok()?;
        Some(name.into_owned())
    });
    let (Some(name), Some(bytes)) = (name, read_bytes(request.body())) else {
        return text(Err(AppError::InvalidRequest));
    };
    let folder = (system.downloads)(&app).map_err(|error| error.to_string())?;
    let backend = data.backend(&app).await?;
    text(backend.save_bytes(&bytes, &folder, &name).await)
}

/// Wartet, bis sich bei den Dateien für die Zeit ohne Verbindung etwas geändert hat.
#[tauri::command]
async fn offline_files(app: AppHandle, data: State<'_, Data>, seen: u64) -> Reply<OfflineFiles> {
    text(data.backend(&app).await?.offline_files(seen).await)
}

/// Behält eine Datei oder einen Ordner für die Zeit ohne Verbindung oder hört damit auf.
#[tauri::command]
async fn keep_offline(
    app: AppHandle,
    data: State<'_, Data>,
    project: String,
    entry: String,
    keep: bool,
) -> Reply<()> {
    let backend = data.backend(&app).await?;
    let object = ObjectRef {
        project: read_id(&project)?,
        object: read_id(&entry)?,
    };
    text(backend.keep_offline(object, keep).await)
}

/// Nimmt ohne Server einen Teil einer Datei auf und liefert, wie viele Bytes danach da
/// sind. Der Körper sind die Bytes, Inhalt und Stelle stehen daneben.
#[tauri::command]
async fn add_file_part(
    app: AppHandle,
    data: State<'_, Data>,
    request: ipc::Request<'_>,
) -> Reply<u64> {
    let header = |name| request.headers().get(name)?.to_str().ok();
    let content = header("content").and_then(|text| text.parse::<FileContent>().ok());
    let offset = header("offset").and_then(|text| text.parse().ok());
    let (Some(content), Some(offset), Some(part)) = (content, offset, read_bytes(request.body()))
    else {
        return text(Err(AppError::InvalidRequest));
    };
    let backend = data.backend(&app).await?;
    text(backend.add_file_part(content, offset, part).await)
}

/// Wartet, bis sich bei den Dateien aus übernommenen Projekten etwas geändert hat.
#[tauri::command]
async fn handed_files(app: AppHandle, data: State<'_, Data>, seen: u64) -> Reply<HandedFiles> {
    text(data.backend(&app).await?.handed_files(seen).await)
}

/// Lädt eine übernommene Datei noch einmal hoch oder übernimmt sie doch nicht.
#[tauri::command]
async fn decide_handed_file(
    app: AppHandle,
    data: State<'_, Data>,
    project: String,
    entry: String,
    send: bool,
) -> Reply<()> {
    let backend = data.backend(&app).await?;
    let file = ObjectRef {
        project: read_id(&project)?,
        object: read_id(&entry)?,
    };
    text(if send {
        backend.send_handed_file(file).await
    } else {
        backend.keep_handed_file(file).await
    })
}

/// Speichert eine Version eines Plugins, sonst wie [`save_attachment`]. Ohne `file`
/// alle Dateien als Archiv.
#[tauri::command]
async fn save_plugin_version(
    app: AppHandle,
    data: State<'_, Data>,
    system: State<'_, System>,
    plugin: String,
    version: String,
    file: Option<usize>,
    name: String,
) -> Reply<String> {
    let folder = (system.downloads)(&app).map_err(|error| error.to_string())?;
    let backend = data.backend(&app).await?;
    let (plugin, version) = (read_id(&plugin)?, read_id(&version)?);
    text(
        backend
            .save_plugin_version(plugin, version, file, &folder, &name)
            .await,
    )
}

/// Ein Bild von der Seite eines Plugins. `image` ist seine Prüfsumme.
#[tauri::command]
async fn plugin_image(
    app: AppHandle,
    data: State<'_, Data>,
    plugin: String,
    image: String,
) -> Reply<ipc::Response> {
    let backend = data.backend(&app).await?;
    let Ok(image) = image.parse() else {
        return text(Err(AppError::InvalidRequest));
    };
    let content = text(backend.plugin_image(read_id(&plugin)?, image).await)?;
    Ok(ipc::Response::new(content))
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

/// Entscheidet, ob ein Gerät an diesem PC hereindarf.
#[tauri::command]
async fn decide_device(
    app: AppHandle,
    data: State<'_, Data>,
    device: String,
    decision: DeviceDecision,
) -> Reply<()> {
    let backend = data.backend(&app).await?;
    text(backend.decide_device(read_id(&device)?, decision).await)
}

#[tauri::command]
async fn decide_browser(
    app: AppHandle,
    data: State<'_, Data>,
    browser: String,
    decision: DeviceDecision,
) -> Reply<()> {
    let backend = data.backend(&app).await?;
    text(backend.decide_browser(read_id(&browser)?, decision).await)
}

#[tauri::command]
async fn kick_all_devices(app: AppHandle, data: State<'_, Data>) -> Reply<()> {
    text(data.backend(&app).await?.kick_all_devices().await)
}

/// Dürfen andere Geräte den Hauptserver über diesen Rechner erreichen?
#[tauri::command]
async fn allow_bridge(app: AppHandle, data: State<'_, Data>, allowed: bool) -> Reply<()> {
    text(data.backend(&app).await?.allow_bridge(allowed).await)
}

/// Darf ein anderes Gerät diesen Tempshare über das Internet dieses Rechners anbieten?
#[tauri::command]
async fn allow_share(
    app: AppHandle,
    data: State<'_, Data>,
    device: String,
    share: String,
    allowed: bool,
) -> Reply<()> {
    let backend = data.backend(&app).await?;
    let (device, share) = (read_id(&device)?, read_id(&share)?);
    text(backend.allow_share(device, share, allowed).await)
}

/// Dürfen Browser im selben Netz den Hauptserver über diesen PC erreichen?
#[tauri::command]
async fn allow_browser_way(app: AppHandle, data: State<'_, Data>, allowed: bool) -> Reply<()> {
    text(data.backend(&app).await?.allow_browser_way(allowed).await)
}

/// Fragt den temporären Server noch einmal.
#[tauri::command]
async fn ask_temp_server(app: AppHandle, data: State<'_, Data>) -> Reply<()> {
    text(data.backend(&app).await?.ask_temp_server().await)
}

/// Wartet, bis sich beim Teilen etwas geändert hat.
#[tauri::command]
async fn shares(app: AppHandle, data: State<'_, Data>, seen: u64) -> Reply<ShareOverview> {
    text(data.backend(&app).await?.shares(seen).await)
}

/// Öffnet das Fenster des Systems zum Auswählen von Dateien. `None` heißt
/// abgebrochen. Wo die Dateien liegen, erfährt die Oberfläche nicht, und sie kann
/// der App auch keinen Ort nennen.
#[tauri::command]
async fn choose_files(
    app: AppHandle,
    window: WebviewWindow,
    data: State<'_, Data>,
    system: State<'_, System>,
) -> Reply<Option<ChosenFiles>> {
    let choose = system.choose_files;
    let choosing = tauri::async_runtime::spawn_blocking(move || choose(&window));
    match choosing.await.map_err(|error| error.to_string())? {
        Some(paths) => text(data.backend(&app).await?.choose_files(paths).await).map(Some),
        None => Ok(None),
    }
}

#[tauri::command]
async fn share(
    app: AppHandle,
    data: State<'_, Data>,
    chosen: String,
    password: Option<String>,
    duration_ms: u64,
) -> Reply<Link> {
    let backend = data.backend(&app).await?;
    let duration = Duration::from_millis(duration_ms);
    text(backend.share(&chosen, password, duration).await)
}

#[tauri::command]
async fn extend_share(
    app: AppHandle,
    data: State<'_, Data>,
    link: Link,
    duration_ms: u64,
) -> Reply<()> {
    let backend = data.backend(&app).await?;
    let duration = Duration::from_millis(duration_ms);
    text(backend.extend_share(link, duration).await)
}

/// Bittet darum, einen Tempshare über ein anderes Gerät online anbieten zu dürfen.
#[tauri::command]
async fn offer_online(app: AppHandle, data: State<'_, Data>, link: Link) -> Reply<()> {
    text(data.backend(&app).await?.offer_online(link).await)
}

#[tauri::command]
async fn end_share(app: AppHandle, data: State<'_, Data>, link: Link) -> Reply<()> {
    text(data.backend(&app).await?.end_share(link).await)
}

/// Wartet, bis sich beim Empfangen etwas geändert hat.
#[tauri::command]
async fn received(
    app: AppHandle,
    data: State<'_, Data>,
    system: State<'_, System>,
    seen: u64,
) -> Reply<Received> {
    let downloads = (system.downloads)(&app).map_err(|error| error.to_string())?;
    Ok(data.backend(&app).await?.received(seen, &downloads).await)
}

/// Öffnet das Fenster des Systems zum Auswählen eines Ordners. Selbst einen nennen
/// kann die Oberfläche nicht.
#[tauri::command]
async fn choose_receive_folder(
    app: AppHandle,
    window: WebviewWindow,
    data: State<'_, Data>,
    system: State<'_, System>,
) -> Reply<()> {
    let choose = system.choose_folder;
    let choosing = tauri::async_runtime::spawn_blocking(move || choose(&window));
    match choosing.await.map_err(|error| error.to_string())? {
        Some(folder) => text(data.backend(&app).await?.receive_into(folder)),
        None => Ok(()),
    }
}

#[tauri::command]
async fn receive(
    app: AppHandle,
    data: State<'_, Data>,
    system: State<'_, System>,
    request: ReceiveRequest,
) -> Reply<ReceiveAnswer> {
    let downloads = (system.downloads)(&app).map_err(|error| error.to_string())?;
    let backend = data.backend(&app).await?;
    text(backend.receive(request, &downloads).await)
}

#[tauri::command]
async fn act_on_received(
    app: AppHandle,
    data: State<'_, Data>,
    id: String,
    action: ReceivedAction,
) -> Reply<()> {
    text(data.backend(&app).await?.act_on_received(&id, action).await)
}

/// Was die Person geantwortet hat, als die App vor dem Schließen gefragt hat.
#[tauri::command]
async fn answer_closing(app: AppHandle, answer: CloseAnswer) -> Reply<()> {
    background::answer(&app, answer).await;
    Ok(())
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
        downloads: |app| app.path().download_dir(),
        choose_files: |window| {
            let dialog = window.dialog().file().set_title("Dateien zum Teilen");
            let chosen = dialog.set_parent(window).blocking_pick_files()?;
            // Auf diesen Systemen sind es immer normale Pfade.
            let paths = chosen.into_iter().filter_map(|file| file.into_path().ok());
            Some(paths.collect())
        },
        choose_folder: |window| {
            let dialog = window
                .dialog()
                .file()
                .set_title("Ordner für empfangene Dateien");
            let chosen = dialog.set_parent(window).blocking_pick_folder()?;
            chosen.into_path().ok()
        },
        updates: Updates::of_this_build(),
    })
}

/// Wie [`app`], aber mit einem anderen Betriebssystem. So kommt der Klicktest ohne
/// echten Browser, ohne echte Benachrichtigungen und ohne das Fenster des Systems
/// zum Auswählen aus.
pub fn app_with(system: System) -> Builder<Wry> {
    let stay = plugin::Builder::<Wry>::new("stay")
        .on_navigation(|_, url| is_own_page(url))
        .setup(|app, _| {
            background::watch(app.clone());
            Ok(())
        })
        .on_webview_ready(|_webview| {
            #[cfg(target_os = "linux")]
            crash::watch(&_webview);
        })
        .on_event(|_app, _event| {
            // Ein Klick auf das Symbol im Dock.
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Reopen { .. } = _event {
                background::show(_app);
            }
        })
        .build();
    let builder = with_media(Builder::default());
    #[cfg(target_os = "macos")]
    let builder = {
        let crashes = std::sync::Mutex::new(crash::Crashes::default());
        builder
            .menu(background::menu)
            .on_web_content_process_terminate(move |webview| {
                let mut crashes = crashes
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                crash::recover(webview, &mut crashes);
            })
    };
    builder
        // Zuerst, damit ein zweiter Start nichts anderes öffnet. Er holt nur das
        // Fenster zurück.
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            background::show(app);
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(stay)
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(Data::default())
        .manage(Background::default())
        .manage(system)
        .on_menu_event(|app, event| background::menu_clicked(app, &event))
        .on_window_event(|window, event| match event {
            WindowEvent::CloseRequested { api, .. } => {
                background::close_requested(window.app_handle(), api);
            }
            WindowEvent::Focused(true) => background::is_back(window.app_handle()),
            _ => {}
        })
        .invoke_handler(tauri::generate_handler![
            load,
            write,
            decide,
            discard_rejected,
            discard_refused,
            overview,
            connect,
            request,
            send_bytes,
            attachment,
            model_part,
            save_attachment,
            file_content,
            save_file,
            save_bytes,
            offline_files,
            keep_offline,
            add_file_part,
            handed_files,
            decide_handed_file,
            save_plugin_version,
            plugin_image,
            sign_in_with_browser,
            cancel_browser_login,
            trust_new_server,
            load_local,
            hand_over,
            decide_device,
            decide_browser,
            kick_all_devices,
            allow_bridge,
            allow_share,
            allow_browser_way,
            ask_temp_server,
            shares,
            choose_files,
            share,
            extend_share,
            offer_online,
            end_share,
            received,
            choose_receive_folder,
            receive,
            act_on_received,
            answer_closing,
            show_notification,
            update::find_update,
            update::install_update,
        ])
}

/// Nennt der Oberfläche die Adresse für Ton und Video, siehe [`crate::media_piece`].
fn media_plugin(address: &str) -> plugin::Builder<Wry> {
    plugin::Builder::new("media").js_init_script(format!("window.EP_MEDIA = {address:?};"))
}

#[cfg(not(target_os = "linux"))]
fn with_media(builder: Builder<Wry>) -> Builder<Wry> {
    let address = if cfg!(windows) {
        "http://media.localhost/"
    } else {
        "media://localhost/"
    };
    builder
        .plugin(media_plugin(address).build())
        .register_asynchronous_uri_scheme_protocol("media", |context, request, responder| {
            let app = context.app_handle().clone();
            tauri::async_runtime::spawn(async move {
                let address = request.uri().path_and_query();
                let address = address.map_or("", |address| address.as_str());
                let data = app.state::<Data>();
                let answer = crate::media_piece(data.opened(), address, request.headers()).await;
                responder.respond(answer);
            });
        })
}

/// `WebKitGTK` spielt nur ab, was über HTTP kommt.
#[cfg(target_os = "linux")]
fn with_media(builder: Builder<Wry>) -> Builder<Wry> {
    // Ohne freien Anschluss geht alles außer Ton und Video, und der Player sagt das.
    let Ok(server) = crate::MediaServer::bind() else {
        return builder;
    };
    let plugin = media_plugin(&server.address()).setup(|app, _| {
        let app = app.clone();
        let backend = move || app.state::<Data>().opened().cloned();
        tauri::async_runtime::spawn(server.run(backend));
        Ok(())
    });
    builder.plugin(plugin.build())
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
