//! Spricht mit der Desktop-App (`ep-app`), in deren Fenster die Seite läuft.

use std::{collections::BTreeSet, time::Duration};

use ep_core::{Action, Choice, Decision, FileContent, Id, ObjectRef, Rejected};
use ep_json::{
    Account, Answer, DecideRequest, DecisionEntry, Snapshot, SyncState, WriteRequest, decode,
    decode_decision, encode_decision,
};
pub use ep_json::{
    AvailableUpdate, BridgeState, BrowserWay, CarriedShare, CarriedShares, DeviceDecision,
    HandedFile, HandedFiles, HandedState, LanWebsite, Link, LocalBrowser, LocalDevice,
    LocalDeviceState, OfflineFile, OfflineFiles, OfflineState, Overview, Place, ReceiveAnswer,
    ReceiveRequest, Received, ReceivedAction, ReceivedFile, ReceivedState, ServerAnswer,
    ServerRequest, TempServer, TempServerState,
};
use ep_sync::{
    hidden_bookings_from_json,
    temp_share::{self, ChosenFiles, ShareOverview, millis},
};
use js_sys::{ArrayBuffer, Function, JSON, Object, Promise, Reflect, Uint8Array};
use serde::de::DeserializeOwned;
use serde_json::{Value as Json, json};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;

use crate::{
    StoreError,
    saving::Saving,
    store::{decode_all, local_time},
};

/// Läuft die Seite in der Desktop-App statt im Browser?
pub fn is_desktop_app() -> bool {
    api().is_some()
}

/// Was Tauri der Seite zum Aufrufen der App bereitstellt.
fn api() -> Option<JsValue> {
    let window = web_sys::window()?;
    let tauri = Reflect::get(&window, &"__TAURI__".into()).ok()?;
    let core = Reflect::get(&tauri, &"core".into()).ok()?;
    (!core.is_undefined()).then_some(core)
}

/// Unter dieser Adresse holt sich der Player Ton und Video in Teilen. `None` im
/// Browser und wenn die App sie nicht anbieten kann.
pub fn media_address() -> Option<String> {
    let window = web_sys::window()?;
    Reflect::get(&window, &"EP_MEDIA".into()).ok()?.as_string()
}

/// Wartet, bis sich seit der Übersicht mit der Nummer `seen` etwas geändert hat.
/// Bei 0 kommt die Antwort sofort.
pub async fn overview(seen: u64) -> Result<Overview, StoreError> {
    call("overview", json!({ "seen": seen })).await
}

/// Merkt sich die Adresse eines Servers. `None` heißt: ohne Server arbeiten.
pub async fn connect(address: Option<&str>) -> Result<(), StoreError> {
    call("connect", json!({ "address": address })).await
}

/// Stellt eine Anfrage an den Server.
pub async fn request(request: &ServerRequest) -> Result<ServerAnswer, StoreError> {
    call("request", json!({ "request": request })).await
}

/// Öffnet den Browser des Systems zum Anmelden und wartet, bis die Person fertig
/// ist. `false` heißt, dass der Versuch abgebrochen oder ersetzt wurde.
pub async fn sign_in_with_browser() -> Result<bool, StoreError> {
    call("sign_in_with_browser", json!({})).await
}

/// Zeigt eine Benachrichtigung des Betriebssystems und wartet, bis sie weg ist.
/// `true` heißt, die Person hat sie angeklickt.
pub async fn show_notification(title: &str, text: &str) -> Result<bool, StoreError> {
    call("show_notification", json!({ "title": title, "text": text })).await
}

/// Ein neuerer Stand der App auf dem Server.
pub async fn find_update() -> Result<Option<AvailableUpdate>, StoreError> {
    call("find_update", json!({})).await
}

/// Lädt und installiert das neueste Update. Klappt es, startet die App neu.
pub async fn install_update() -> Result<(), StoreError> {
    call("install_update", json!({})).await
}

/// Schickt rohe Bytes an den Server.
pub async fn send_bytes(path: &str, bytes: &Uint8Array) -> Result<ServerAnswer, StoreError> {
    // Der Körper der Anfrage sind die Bytes, darum steht der Pfad daneben.
    let headers = Object::new();
    Reflect::set(&headers, &"path".into(), &path.into())?;
    let options = Object::new();
    Reflect::set(&options, &"headers".into(), &headers)?;
    read(&invoke("send_bytes", bytes, &options).await?)
}

/// Der Inhalt einer Datei an einer Chat-Nachricht.
pub async fn attachment(message: Id, number: usize) -> Result<ArrayBuffer, StoreError> {
    let arguments = json!({ "message": message.to_string(), "number": number });
    content("attachment", &arguments).await
}

/// Der Inhalt einer Datei aus einem Projekt, auf Wunsch in einer Fassung aus dem
/// Verlauf.
pub async fn file_content(file: ObjectRef, version: Option<Id>) -> Result<ArrayBuffer, StoreError> {
    let arguments = json!({
        "project": file.project.to_string(),
        "entry": file.object.to_string(),
        "version": version.map(|version| version.to_string()),
    });
    content("file_content", &arguments).await
}

/// Ruft eine Funktion der App auf, die rohe Bytes liefert.
async fn content(command: &str, arguments: &Json) -> Result<ArrayBuffer, StoreError> {
    let arguments = JSON::parse(&arguments.to_string())?;
    let content = invoke(command, &arguments, &JsValue::UNDEFINED).await?;
    let unreadable = |_| StoreError::App("Die Datei ist nicht lesbar.".to_owned());
    content.dyn_into().map_err(unreadable)
}

/// Ein Teil eines 3D-Modells, von `start` bis vor `end`. `hash` ist seine Prüfsumme.
pub async fn model_part(
    project: Id,
    hash: &str,
    start: u64,
    end: u64,
) -> Result<ArrayBuffer, StoreError> {
    let arguments = json!({
        "project": project.to_string(),
        "hash": hash,
        "start": start,
        "end": end,
    });
    content("model_part", &arguments).await
}

/// Speichert eine Datei an einer Chat-Nachricht im Ordner für Downloads und liefert
/// ihren Namen dort.
pub async fn save_attachment(message: Id, number: usize, name: &str) -> Result<String, StoreError> {
    let arguments = json!({ "message": message.to_string(), "number": number, "name": name });
    call("save_attachment", arguments).await
}

/// Speichert eine Datei aus einem Projekt im Ordner für Downloads und liefert ihren
/// Namen dort.
pub async fn save_file(
    file: ObjectRef,
    version: Option<Id>,
    name: &str,
) -> Result<String, StoreError> {
    let arguments = json!({
        "project": file.project.to_string(),
        "entry": file.object.to_string(),
        "version": version.map(|version| version.to_string()),
        "name": name,
    });
    call("save_file", arguments).await
}

/// Wartet, bis sich bei den Dateien für die Zeit ohne Verbindung seit der Nummer `seen`
/// etwas geändert hat. Bei 0 kommt die Antwort sofort.
pub async fn offline_files(seen: u64) -> Result<OfflineFiles, StoreError> {
    call("offline_files", json!({ "seen": seen })).await
}

/// Behält eine Datei oder einen Ordner für die Zeit ohne Verbindung oder hört damit auf.
pub async fn keep_offline(object: ObjectRef, keep: bool) -> Result<(), StoreError> {
    let arguments = json!({
        "project": object.project.to_string(),
        "entry": object.object.to_string(),
        "keep": keep,
    });
    call("keep_offline", arguments).await
}

/// Legt ohne Server den Teil einer Datei ab `offset` auf diesem Rechner ab und liefert,
/// wie viele Bytes danach da sind. Dort geht es weiter.
pub async fn add_file_part(
    content: FileContent,
    offset: u64,
    part: &Uint8Array,
) -> Result<u64, StoreError> {
    // Der Körper der Anfrage sind die Bytes, darum steht der Rest daneben.
    let headers = Object::new();
    for (name, value) in [
        ("content", content.to_string()),
        ("offset", offset.to_string()),
    ] {
        Reflect::set(&headers, &name.into(), &value.into())?;
    }
    let options = Object::new();
    Reflect::set(&options, &"headers".into(), &headers)?;
    read(&invoke("add_file_part", part, &options).await?)
}

/// Wartet, bis sich bei den Dateien aus übernommenen Projekten seit der Nummer `seen`
/// etwas geändert hat. Bei 0 kommt die Antwort sofort.
pub async fn handed_files(seen: u64) -> Result<HandedFiles, StoreError> {
    call("handed_files", json!({ "seen": seen })).await
}

/// Lädt eine übernommene Datei noch einmal hoch oder lässt sie nur auf diesem Rechner.
pub async fn decide_handed_file(object: ObjectRef, send: bool) -> Result<(), StoreError> {
    let arguments = json!({
        "project": object.project.to_string(),
        "entry": object.object.to_string(),
        "send": send,
    });
    call("decide_handed_file", arguments).await
}

/// Speichert etwas, das die Oberfläche schon hat, im Ordner für Downloads und liefert
/// den Namen dort.
pub async fn save_bytes(name: &str, bytes: &Uint8Array) -> Result<String, StoreError> {
    let name = js_sys::encode_uri_component(name);
    // Der Körper der Anfrage sind die Bytes, darum steht der Name daneben.
    let headers = Object::new();
    Reflect::set(&headers, &"name".into(), &name)?;
    let options = Object::new();
    Reflect::set(&options, &"headers".into(), &headers)?;
    read(&invoke("save_bytes", bytes, &options).await?)
}

/// Speichert eine Version eines Plugins, sonst wie [`save_file`]. `file` ist die
/// Nummer der Datei ab 0, ohne sie kommen alle als Archiv.
pub async fn save_plugin_version(
    plugin: Id,
    version: Id,
    file: Option<usize>,
    name: &str,
) -> Result<String, StoreError> {
    let arguments = json!({
        "plugin": plugin.to_string(),
        "version": version.to_string(),
        "file": file,
        "name": name,
    });
    call("save_plugin_version", arguments).await
}

/// Ein Bild von der Seite eines Plugins. `image` ist seine Prüfsumme.
pub async fn plugin_image(plugin: Id, image: &str) -> Result<ArrayBuffer, StoreError> {
    let arguments = json!({ "plugin": plugin.to_string(), "image": image });
    let arguments = JSON::parse(&arguments.to_string())?;
    let content = invoke("plugin_image", &arguments, &JsValue::UNDEFINED).await?;
    let unreadable = |_| StoreError::App("Das Bild ist nicht lesbar.".to_owned());
    content.dyn_into().map_err(unreadable)
}

/// Hört auf, auf den Browser zu warten.
pub async fn cancel_browser_login() -> Result<(), StoreError> {
    call("cancel_browser_login", json!({})).await
}

/// Gleicht ab jetzt mit dem Server ab, der gerade antwortet.
pub async fn trust_new_server() -> Result<(), StoreError> {
    call("trust_new_server", json!({})).await
}

/// Was ohne Server auf diesem Rechner liegt, egal wer angemeldet ist.
pub async fn load_local() -> Result<Snapshot, StoreError> {
    snapshot(call("load_local", json!({})).await?)
}

/// Übergibt Projekte dieses Rechners an das angemeldete Konto.
pub async fn hand_over(projects: &BTreeSet<Id>) -> Result<(), StoreError> {
    call("hand_over", json!({ "projects": texts(projects) })).await
}

/// Entscheidet, ob ein Gerät an diesem PC hereindarf. `device` stammt aus
/// [`LocalDevice::id`].
pub async fn decide_device(device: &str, decision: DeviceDecision) -> Result<(), StoreError> {
    let arguments = json!({ "device": device, "decision": decision });
    call("decide_device", arguments).await
}

/// Wie [`decide_device`] für einen Browser. Sperren lässt er sich nicht.
pub async fn decide_browser(browser: &str, decision: DeviceDecision) -> Result<(), StoreError> {
    let arguments = json!({ "browser": browser, "decision": decision });
    call("decide_browser", arguments).await
}

/// Trennt alle Geräte und Browser von diesem PC. Wer wieder herein will, muss neu anfragen.
pub async fn kick_all_devices() -> Result<(), StoreError> {
    call("kick_all_devices", json!({})).await
}

/// Dürfen andere Geräte den Hauptserver über dieses erreichen?
pub async fn allow_bridge(allowed: bool) -> Result<(), StoreError> {
    call("allow_bridge", json!({ "allowed": allowed })).await
}

/// Darf ein anderes Gerät diesen Tempshare über das Internet dieses Rechners anbieten?
pub async fn allow_share(share: &CarriedShare, allowed: bool) -> Result<(), StoreError> {
    let arguments = json!({ "device": share.device, "share": share.id, "allowed": allowed });
    call("allow_share", arguments).await
}

/// Dürfen Browser im selben Netz den Hauptserver über diesen PC erreichen?
pub async fn allow_browser_way(allowed: bool) -> Result<(), StoreError> {
    call("allow_browser_way", json!({ "allowed": allowed })).await
}

/// Fragt den temporären Server noch einmal, etwa nach einer Ablehnung.
pub async fn ask_temp_server() -> Result<(), StoreError> {
    call("ask_temp_server", json!({})).await
}

/// Wartet, bis sich beim Teilen seit der Nummer `seen` etwas geändert hat. Bei 0
/// kommt die Antwort sofort.
pub async fn shares(seen: u64) -> Result<ShareOverview, StoreError> {
    call("shares", json!({ "seen": seen })).await
}

/// Öffnet das Fenster des Systems zum Auswählen von Dateien. `None` heißt
/// abgebrochen.
pub async fn choose_files() -> Result<Option<ChosenFiles>, StoreError> {
    call("choose_files", json!({})).await
}

/// Teilt die Auswahl mit der Kennung aus [`ChosenFiles::id`].
pub async fn share(
    chosen: &str,
    password: Option<&str>,
    duration: Duration,
) -> Result<temp_share::Link, StoreError> {
    let duration_ms = millis(duration);
    let arguments = json!({ "chosen": chosen, "password": password, "durationMs": duration_ms });
    call("share", arguments).await
}

pub async fn extend_share(link: temp_share::Link, duration: Duration) -> Result<(), StoreError> {
    let arguments = json!({ "link": link, "durationMs": millis(duration) });
    call("extend_share", arguments).await
}

/// Bittet die Person an dem Gerät mit Internet, diesen Tempshare darüber anbieten zu dürfen.
pub async fn offer_online(link: temp_share::Link) -> Result<(), StoreError> {
    call("offer_online", json!({ "link": link })).await
}

/// Beendet das Teilen, falls es noch läuft, und nimmt es aus der Liste.
pub async fn end_share(link: temp_share::Link) -> Result<(), StoreError> {
    call("end_share", json!({ "link": link })).await
}

/// Wartet, bis sich beim Empfangen seit der Nummer `seen` etwas geändert hat. Bei 0
/// kommt die Antwort sofort.
pub async fn received(seen: u64) -> Result<Received, StoreError> {
    call("received", json!({ "seen": seen })).await
}

/// Öffnet das Fenster des Systems zum Auswählen eines Ordners. Den neuen Ordner meldet
/// danach [`received`].
pub async fn choose_receive_folder() -> Result<(), StoreError> {
    call("choose_receive_folder", json!({})).await
}

/// Lädt alles, was hinter einem Link steckt.
pub async fn receive(request: &ReceiveRequest) -> Result<ReceiveAnswer, StoreError> {
    call("receive", json!({ "request": request })).await
}

/// `id` stammt aus [`ReceivedFile::id`].
pub async fn act_on_received(id: &str, action: ReceivedAction) -> Result<(), StoreError> {
    call("act_on_received", json!({ "id": id, "action": action })).await
}

/// Antwort auf die Frage, ob die App wirklich zugehen soll.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseAnswer {
    KeepOpen,
    ShareInBackground,
    Quit,
}

pub async fn answer_closing(answer: CloseAnswer) -> Result<(), StoreError> {
    let answer = match answer {
        CloseAnswer::KeepOpen => "keep_open",
        CloseAnswer::ShareInBackground => "share_in_background",
        CloseAnswer::Quit => "quit",
    };
    call("answer_closing", json!({ "answer": answer })).await
}

pub(crate) async fn load(account: Option<Id>) -> Result<Snapshot, StoreError> {
    snapshot(call("load", json!({ "account": text(account) })).await?)
}

pub(crate) async fn write<E>(
    account: Option<Id>,
    mut plan: impl FnMut(&ep_core::History) -> Result<Vec<(ObjectRef, Action)>, E>,
) -> Result<Result<Snapshot, E>, StoreError> {
    save(account, "write", |known| {
        plan(&known.current).map(|actions| to_json(&WriteRequest::new(known, &actions)))
    })
    .await
}

pub(crate) async fn decide(
    account: Option<Id>,
    choices: &[Choice],
) -> Result<Result<Snapshot, Rejected>, StoreError> {
    save(account, "decide", |known| {
        // Zeit und Gerät legt die App fest. Hier geht es nur darum, ob die Fragen
        // noch offen sind.
        let me = known.account.id.unwrap_or(Id::from_u128(0));
        match known.decide(choices, local_time(), me, me) {
            Ok(made) => made.map(|made| to_json(&DecideRequest::new(known, made))),
            // Die App meldet denselben Fehler, denn sie rechnet genauso.
            Err(_) => Ok(to_json(&DecideRequest::new(known, Vec::new()))),
        }
    })
    .await
}

pub(crate) async fn discard_rejected(
    account: Option<Id>,
    decision: &Decision,
) -> Result<Snapshot, StoreError> {
    let decision = encode_decision(&DecisionEntry {
        decision: decision.clone(),
        confirmed: false,
        state: SyncState::default(),
        signature: None,
        may_resolve: false,
        receipt: None,
    });
    let arguments = json!({ "account": text(account), "decision": decision });
    let () = call("discard_rejected", arguments).await?;
    load(account).await
}

pub(crate) async fn discard_refused(account: Option<Id>, changes: &[Id]) -> Result<(), StoreError> {
    let arguments = json!({ "account": text(account), "changes": texts(changes) });
    call("discard_refused", arguments).await
}

/// Schickt, was `plan` aus dem neuesten Stand macht. Kennt die App schon einen
/// neueren, läuft `plan` damit noch einmal.
async fn save<E>(
    account: Option<Id>,
    command: &str,
    mut plan: impl FnMut(&Snapshot) -> Result<Json, E>,
) -> Result<Result<Snapshot, E>, StoreError> {
    let _saving = Saving::begin();
    let mut known = load(account).await?;
    loop {
        let request = match plan(&known) {
            Ok(request) => request,
            Err(error) => return Ok(Err(error)),
        };
        let arguments = json!({ "account": text(account), "request": request });
        let answer: Answer = call(command, arguments).await?;
        let is_done = answer.done;
        known = snapshot(answer)?;
        if is_done {
            return Ok(Ok(known));
        }
    }
}

fn snapshot(answer: Answer) -> Result<Snapshot, StoreError> {
    let changes = decode_all(answer.entries.into_iter().map(Some), decode)?;
    let decisions = decode_all(answer.decisions.into_iter().map(Some), decode_decision)?;
    let id = |text: &str| {
        let damaged = || StoreError::App(format!("Die Kennung „{text}“ ist beschädigt."));
        text.parse().map_err(|_| damaged())
    };
    let names = answer
        .names
        .into_iter()
        .map(|(person, name)| Ok((id(&person)?, name)))
        .collect::<Result<_, StoreError>>()?;
    let absent = answer
        .absent
        .into_iter()
        .map(|(person, absence)| Ok((id(&person)?, absence)))
        .collect::<Result<_, StoreError>>()?;
    let account = Account {
        id: Some(id(&answer.author)?),
        may_resolve: answer.may_resolve,
        resolves_in: answer
            .resolves_in
            .iter()
            .map(|(project, resolves)| Ok((id(project)?, *resolves)))
            .collect::<Result<_, StoreError>>()?,
        names,
        absent,
    };
    let mut snapshot = Snapshot::new(account, changes, decisions);
    snapshot.device = Some(id(&answer.device)?);
    snapshot.hidden_bookings = hidden_bookings_from_json(&answer.hidden_bookings)
        .map_err(|error| StoreError::App(error.to_string()))?;
    Ok(snapshot)
}

fn to_json(request: &impl serde::Serialize) -> Json {
    serde_json::to_value(request).expect("nur Texte und Zahlen, das lässt sich immer schreiben")
}

fn text(account: Option<Id>) -> Option<String> {
    account.map(|id| id.to_string())
}

fn texts<'a>(ids: impl IntoIterator<Item = &'a Id>) -> Vec<String> {
    ids.into_iter().map(Id::to_string).collect()
}

async fn call<T: DeserializeOwned>(command: &str, arguments: Json) -> Result<T, StoreError> {
    let arguments = JSON::parse(&arguments.to_string())?;
    read(&invoke(command, &arguments, &JsValue::UNDEFINED).await?)
}

async fn invoke(
    command: &str,
    arguments: &JsValue,
    options: &JsValue,
) -> Result<JsValue, StoreError> {
    let api = api().ok_or(StoreError::Unavailable)?;
    let invoke: Function = Reflect::get(&api, &"invoke".into())?.unchecked_into();
    let answer: Promise = invoke
        .call3(&api, &command.into(), arguments, options)?
        .unchecked_into();
    JsFuture::from(answer)
        .await
        .map_err(|error| StoreError::App(error.as_string().unwrap_or_else(|| format!("{error:?}"))))
}

fn read<T: DeserializeOwned>(answer: &JsValue) -> Result<T, StoreError> {
    let answer = String::from(JSON::stringify(answer)?);
    serde_json::from_str(&answer).map_err(|error| StoreError::App(error.to_string()))
}
