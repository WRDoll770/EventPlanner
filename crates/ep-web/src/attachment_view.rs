//! Zeigt Dateien an Nachrichten: Bilder als Vorschau, Videos und Aufnahmen zum
//! Abspielen, PDF und Texte zum Ansehen, alles andere zum Herunterladen.

use std::sync::Arc;

use ep_core::{Attachment, ChatTarget, FileName, Id, Permission, Preview};
use ep_web_store::{OutgoingFile, app, is_desktop_app};
use js_sys::Array;
use leptos::{html, prelude::*, task::spawn_local};
use wasm_bindgen::{JsCast, closure::Closure};
use web_sys::{IntersectionObserver, IntersectionObserverEntry};

use crate::{
    api::{
        ApiError,
        files::{attachment, attachment_media_url, attachment_url},
    },
    browser::{ObjectUrl, blob},
    dialog::DialogFrame,
    file_view::{ContentView, Source},
    format::megabytes,
    media::{audio_type, duration},
    outgoing::project_of,
    rights::may_at,
    session::{Connection, use_session},
    state::app_state,
};

/// Größere Bilder lädt die Seite nicht von selbst.
pub const LARGEST_PREVIEW: u64 = 15_000_000;
const UNREADABLE: &str = "Das lässt sich hier nicht anzeigen. Lade es herunter.";

type Url = Option<Arc<ObjectUrl>>;

/// Für den Knopf zum Herunterladen, der an vielen Stellen steckt.
#[derive(Clone, Copy)]
struct MayDownload(Memo<bool>);

/// Kommt die Datei gerade vom temporären Server oder aus der App selbst? Dann braucht sie
/// keine Verbindung zum Hauptserver.
#[derive(Clone, Copy)]
struct IsNear(Memo<bool>);

/// Eine Datei, die schon beim Server ist.
#[component]
pub fn AttachmentView(
    message: Id,
    /// In Projekten gelten eigene Rechte.
    target: ChatTarget,
    number: usize,
    attachment: Attachment,
    /// Kennt der Server die Nachricht noch nicht, liefert er auch die Datei nicht.
    #[prop(into)]
    is_waiting: Signal<bool>,
) -> impl IntoView {
    let may_download = may_at(project_of(target), Permission::DownloadFiles);
    provide_context(MayDownload(may_download));
    let (state, session) = (app_state(), use_session());
    let is_near = Memo::new(move |_| {
        // Aus Direktnachrichten gibt der PC Dateien nur zum Herunterladen, denn er kann nicht
        // hineinsehen.
        let is_at_pc = || {
            session.has_chat_files_at_pc(target)
                && (matches!(target, ChatTarget::Project(_)) || may_download.get())
        };
        // Älteres hat der temporäre Server nicht.
        is_waiting.get() && (state.outgoing.is_entered(message) || is_at_pc())
    });
    provide_context(IsNear(is_near));
    let is_waiting = Signal::derive(move || is_waiting.get() && !is_near.get());
    let Attachment {
        name,
        content,
        voice,
    } = attachment;
    let size = content.size;
    let is_small = size <= LARGEST_PREVIEW;
    if let Some(millis) = voice {
        view! { <Voice message number name size millis is_waiting /> }.into_any()
    } else if let Some(media_type) = name.image_type().filter(|_| is_small) {
        view! { <Picture message number name size media_type is_waiting /> }.into_any()
    } else if let Some(preview @ (Preview::Video(_) | Preview::Audio(_))) =
        Preview::of(&name).filter(|_| content.size > 0)
    {
        let is_video = matches!(preview, Preview::Video(_));
        view! { <Media message number name size is_video is_waiting /> }.into_any()
    } else {
        let shown_size = megabytes(size as f64);
        let preview = Preview::of(&name);
        let view_button = preview
            .filter(|preview| matches!(preview, Preview::Pdf | Preview::Text))
            .map(|preview| {
                let name = name.clone();
                view! { <View message number name preview size is_waiting /> }
            });
        view! {
            <div class="file">
                <p><b>{name.as_str().to_owned()}</b><br /><span class="soft">{shown_size}</span></p>
                {view_button}
                <Download message number name size is_waiting />
            </div>
        }
        .into_any()
    }
}

/// Öffnet ein PDF oder einen Text im selben Fenster wie Dateien aus einem Projekt.
#[component]
fn View(
    message: Id,
    number: usize,
    name: FileName,
    preview: Preview,
    size: u64,
    is_waiting: Signal<bool>,
) -> impl IntoView {
    let session = use_session();
    let MayDownload(may_download) = expect_context();
    let is_open = RwSignal::new(false);
    let IsNear(is_near) = expect_context();
    let is_ready = Memo::new(move |_| is_near.get() || session.can_load(size));
    let name = StoredValue::new(name);
    let shown_name = move || name.with_value(|name| name.as_str().to_owned());
    let button = move || {
        if is_waiting.get() {
            None
        } else if is_ready.get() {
            Some(
                view! {
                    <button
                        type="button"
                        class="button"
                        aria-label=format!("Ansehen: {}", shown_name())
                        on:click=move |_| is_open.set(true)
                    >
                        "Ansehen"
                    </button>
                }
                .into_any(),
            )
        } else {
            let text = "Ansehen geht nur mit Verbindung zum Server.";
            Some(view! { <p class="soft">{text}</p> }.into_any())
        }
    };
    view! {
        {button}
        <Show when=move || is_open.get()>
            <ContentView
                source=Source::Attachment { message, number }
                name=shown_name()
                preview=Some(preview)
                size
                is_ready
                may_download
                on_close=move |()| is_open.set(false)
            >
                <Download message number name=name.get_value() size is_waiting />
            </ContentView>
        </Show>
    }
}

#[component]
fn Picture(
    message: Id,
    number: usize,
    name: FileName,
    size: u64,
    media_type: &'static str,
    is_waiting: Signal<bool>,
) -> impl IntoView {
    let session = use_session();
    let frame = NodeRef::<html::Div>::new();
    let is_visible = seen(frame);
    let url = RwSignal::new(None as Url);
    let problem = RwSignal::new(None::<String>);
    let is_loading = StoredValue::new(false);
    // Über das Gerät einer anderen Person kostet jedes Bild deren Datenvolumen. Darum
    // lädt es dann erst nach einem Klick.
    let is_wanted = RwSignal::new(false);
    let IsNear(is_near) = expect_context();
    let needs_click = Memo::new(move |_| {
        !is_near.get()
            && session.connection.get() != Connection::Online
            && session.can_load(size)
            && !is_waiting.get()
            && !is_wanted.get()
    });
    // Erst wenn man es sehen kann. Kommt die Verbindung wieder, geht es weiter.
    Effect::new(move |_| {
        let can_load = is_visible.get()
            && (is_near.get() || session.can_load(size))
            && !needs_click.get()
            && !is_waiting.get();
        if !can_load || is_loading.get_value() || url.with_untracked(Option::is_some) {
            return;
        }
        is_loading.set_value(true);
        problem.set(None);
        spawn_local(async move {
            match load(message, number, media_type).await {
                Ok(loaded) => {
                    url.try_set(Some(loaded));
                }
                Err(error) => {
                    problem.try_set(Some(error.text()));
                }
            }
            is_loading.try_set_value(false);
        });
    });
    let state_text = move || match (problem.get(), session.connection.get()) {
        (Some(problem), _) => problem,
        (None, Connection::Online | Connection::Connecting) => "Bild lädt …".to_owned(),
        _ if is_near.get() || session.can_load(size) => "Bild lädt …".to_owned(),
        _ => "Dieses Bild ist nur mit Verbindung zum Server zu sehen.".to_owned(),
    };
    let open_name = name.clone();
    view! {
        <div class="picture" node_ref=frame>
            {move || match url.get() {
                Some(shown) => {
                    let name = open_name.clone();
                    let on_broken = move |()| {
                        url.set(None);
                        problem.set(Some(UNREADABLE.to_owned()));
                    };
                    let download_name = open_name.clone();
                    view! {
                        <OpenPicture name url=shown on_broken>
                            <Download message number name=download_name.clone() size is_waiting />
                        </OpenPicture>
                    }
                        .into_any()
                }
                None if needs_click.get() => {
                    let label = format!("Bild laden: {}", open_name.as_str());
                    view! {
                        <button
                            type="button"
                            class="button"
                            aria-label=label
                            on:click=move |_| is_wanted.set(true)
                        >
                            {format!("Bild laden, {}", megabytes(size as f64))}
                        </button>
                    }
                        .into_any()
                }
                None => view! { <p class="soft">{state_text}</p> }.into_any(),
            }}
        </div>
        {move || {
            let name = name.clone();
            problem.read().is_some().then(|| view! { <Download message number name size is_waiting /> })
        }}
    }
}

/// Eine kleine Vorschau, die sich groß öffnen lässt.
#[component]
fn OpenPicture(
    name: FileName,
    url: Arc<ObjectUrl>,
    #[prop(into)] on_broken: Callback<()>,
    children: ChildrenFn,
) -> impl IntoView {
    let is_open = RwSignal::new(false);
    let name = name.as_str().to_owned();
    // Hält auch die Adresse gültig, solange die Vorschau da ist.
    let shown = StoredValue::new((url, name.clone()));
    let address = move || shown.with_value(|(url, _)| url.as_str().to_owned());
    let shown_name = move || shown.with_value(|(_, name)| name.clone());
    let children = StoredValue::new(children);
    view! {
        <button type="button" aria-label=format!("Bild {name} groß zeigen") on:click=move |_| is_open.set(true)>
            <img src=address() alt="" on:error=move |_| on_broken.run(()) />
        </button>
        <Show when=move || is_open.get()>
            <DialogFrame title="Bild" on_close=move |()| is_open.set(false)>
                <img class="large-picture" src=address() alt=shown_name() />
                <p class="soft">{shown_name()}</p>
                <div class="actions">
                    {children.with_value(|children| children())}
                    <button type="button" class="button primary" on:click=move |_| is_open.set(false)>
                        "Schließen"
                    </button>
                </div>
            </DialogFrame>
        </Show>
    }
}

/// Ein Video oder eine Tonaufnahme. Der Browser holt sich davon nur die Teile, die er
/// braucht.
#[component]
fn Media(
    message: Id,
    number: usize,
    name: FileName,
    size: u64,
    is_video: bool,
    is_waiting: Signal<bool>,
) -> impl IntoView {
    let session = use_session();
    let frame = NodeRef::<html::Div>::new();
    let is_visible = seen(frame);
    let address = RwSignal::new(None::<String>);
    let problem = RwSignal::new(None::<String>);
    // Wie bei Bildern: über das Gerät einer anderen Person erst nach einem Klick.
    let is_wanted = RwSignal::new(false);
    let IsNear(is_near) = expect_context();
    let needs_click = Memo::new(move |_| {
        !is_near.get()
            && session.connection.get() != Connection::Online
            && session.can_load(size)
            && !is_waiting.get()
            && !is_wanted.get()
    });
    // Fällt die Verbindung kurz aus, läuft weiter, was schon da ist.
    Effect::new(move |_| {
        let can_load = is_visible.get()
            && (is_near.get() || session.can_load(size))
            && !needs_click.get()
            && !is_waiting.get();
        if can_load && address.with_untracked(Option::is_none) {
            problem.set(None);
            address.set(Some(attachment_media_url(message, number)));
        }
    });
    let on_broken = move |()| {
        // Ohne Verbindung sagt das nichts über die Datei.
        let is_reachable =
            is_near.get_untracked() || session.connection.get_untracked() == Connection::Online;
        let text = if is_reachable {
            UNREADABLE
        } else {
            "Zum Abspielen fehlt die Verbindung zum Server."
        };
        problem.set(Some(text.to_owned()));
        address.set(None);
        // Sonst lüde es über ein anderes Gerät gleich von selbst neu.
        is_wanted.set(false);
    };
    let label = name.as_str().to_owned();
    let shown_name = label.clone();
    let player = move || {
        let label = label.clone();
        if let Some(address) = address.get() {
            return Some(view! { <MediaPlayer address label is_video on_broken /> }.into_any());
        }
        needs_click.get().then(|| {
            view! {
                <button
                    type="button"
                    class="button"
                    aria-label=format!("Abspielen: {label}")
                    on:click=move |_| is_wanted.set(true)
                >
                    "Abspielen"
                </button>
            }
            .into_any()
        })
    };
    view! {
        <div class="file" node_ref=frame>
            {player}
            <p><b>{shown_name}</b><br /><span class="soft">{megabytes(size as f64)}</span></p>
            <Download message number name size is_waiting />
            {move || problem.get().map(|text| view! { <p role="alert" class="problem">{text}</p> })}
        </div>
    }
}

#[component]
pub fn MediaPlayer(
    address: String,
    label: String,
    is_video: bool,
    #[prop(into)] on_broken: Callback<()>,
) -> impl IntoView {
    if is_video {
        // Ohne den Zeitpunkt bleibt das Bild auf dem iPhone bis zum Abspielen leer.
        view! {
            <video
                class="video"
                controls
                playsinline
                preload="metadata"
                src=format!("{address}#t=0.1")
                aria-label=label
                on:error=move |_| on_broken.run(())
            ></video>
        }
        .into_any()
    } else {
        view! {
            <audio
                controls
                preload="none"
                src=address
                aria-label=label
                on:error=move |_| on_broken.run(())
            ></audio>
        }
        .into_any()
    }
}

#[component]
fn Voice(
    message: Id,
    number: usize,
    name: FileName,
    size: u64,
    millis: u32,
    is_waiting: Signal<bool>,
) -> impl IntoView {
    let url = RwSignal::new(None as Url);
    let problem = RwSignal::new(None::<String>);
    let is_loading = RwSignal::new(false);
    let media_type = audio_type(&name);
    let play = move |_| {
        is_loading.set(true);
        problem.set(None);
        spawn_local(async move {
            match load(message, number, media_type).await {
                Ok(loaded) => {
                    url.try_set(Some(loaded));
                }
                Err(error) => {
                    problem.try_set(Some(error.text()));
                }
            }
            is_loading.try_set(false);
        });
    };
    let is_broken = RwSignal::new(false);
    let on_broken = move |()| {
        problem.set(Some(UNREADABLE.to_owned()));
        is_broken.set(true);
    };
    view! {
        <div class="voice">
            {move || match url.get().filter(|_| !is_broken.get()) {
                Some(url) => view! { <Player url plays=true on_broken /> }.into_any(),
                None => {
                    view! {
                        <button
                            type="button"
                            class="button"
                            disabled=move || is_loading.get() || is_waiting.get()
                            on:click=play
                        >
                            {format!("Sprachnachricht anhören, {}", duration(millis))}
                        </button>
                    }
                        .into_any()
                }
            }}
            <p role="alert" class="problem">{problem}</p>
            {move || {
                let name = name.clone();
                is_broken.get().then(|| view! { <Download message number name size is_waiting /> })
            }}
        </div>
    }
}

#[component]
fn Player(
    url: Arc<ObjectUrl>,
    /// Fängt es gleich an?
    plays: bool,
    #[prop(into)] on_broken: Callback<()>,
) -> impl IntoView {
    let address = url.as_str().to_owned();
    // Die Adresse gilt nur, solange es den Wert gibt.
    let _url = StoredValue::new(url);
    view! {
        <audio
            controls
            autoplay=plays
            src=address
            aria-label="Sprachnachricht"
            on:error=move |_| on_broken.run(())
        ></audio>
    }
}

/// Holt den Inhalt und zeigt ihn dem Browser als `media_type`, nie als das, was der
/// Absender behauptet.
async fn load(message: Id, number: usize, media_type: &str) -> Result<Arc<ObjectUrl>, ApiError> {
    let content = attachment(message, number).await?;
    let unreadable = |_| ApiError::Refused(UNREADABLE.to_owned());
    let content = blob(&content, media_type).map_err(unreadable)?;
    ObjectUrl::of(&content).map(Arc::new).map_err(unreadable)
}

#[component]
fn Download(
    message: Id,
    number: usize,
    name: FileName,
    size: u64,
    is_waiting: Signal<bool>,
) -> impl IntoView {
    let state = app_state();
    let session = use_session();
    let MayDownload(may_download) = expect_context();
    let IsNear(is_near) = expect_context();
    let label = format!("Herunterladen: {}", name.as_str());
    let is_saving = RwSignal::new(false);
    let save = {
        let name = name.clone();
        move |_| {
            let name = name.clone();
            is_saving.set(true);
            spawn_local(async move {
                match app::save_attachment(message, number, name.as_str()).await {
                    Ok(saved) => {
                        state.notify(format!("„{saved}“ liegt jetzt bei deinen Downloads."))
                    }
                    Err(error) => state.alert.set(Some(error.to_string())),
                }
                is_saving.try_set(false);
            });
        }
    };
    move || {
        if is_waiting.get() {
            None
        } else if !may_download.get() {
            Some(
                view! {
                    <p class="soft">"Zum Herunterladen fehlt dir das Recht „Dateien herunterladen“."</p>
                }
                    .into_any(),
            )
        } else if !is_near.get() && !session.can_load(size) {
            let reason = session
                .too_large(size)
                .unwrap_or_else(|| "Herunterladen geht nur mit Verbindung zum Server.".to_owned());
            Some(view! { <p class="soft">{reason}</p> }.into_any())
        } else if is_desktop_app() {
            let (label, save) = (label.clone(), save.clone());
            Some(
                view! {
                    <button type="button" class="button" aria-label=label disabled=is_saving on:click=save>
                        {move || if is_saving.get() { "Lädt …" } else { "Herunterladen" }}
                    </button>
                }
                    .into_any(),
            )
        } else {
            let address = attachment_url(message, number);
            let (label, name) = (label.clone(), name.as_str().to_owned());
            Some(
                view! {
                    <a class="button" aria-label=label href=address download=name>"Herunterladen"</a>
                }
                    .into_any(),
            )
        }
    }
}

/// Eine Datei, die noch auf diesem Gerät liegt.
#[component]
pub fn LocalFile(file: OutgoingFile) -> impl IntoView {
    let name = file.name.as_str().to_owned();
    let size = megabytes(file.data.size());
    let is_broken = RwSignal::new(false);
    let on_broken = move |()| is_broken.set(true);
    let url = ObjectUrl::of(&file.data).ok().map(Arc::new);
    let text = file.voice.map_or(size, duration);
    let preview = match url {
        Some(url) if file.voice.is_some() => {
            view! { <Player url plays=false on_broken /> }.into_any()
        }
        Some(url) if file.name.image_type().is_some() => {
            let (address, _url) = (url.as_str().to_owned(), StoredValue::new(url));
            view! {
                <Show when=move || !is_broken.get()>
                    <img class="small-picture" src=address.clone() alt="" on:error=move |_| on_broken(()) />
                </Show>
            }
            .into_any()
        }
        Some(url) => match Preview::of(&file.name) {
            Some(preview @ (Preview::Video(_) | Preview::Audio(_))) => {
                let (address, _url) = (url.as_str().to_owned(), StoredValue::new(url));
                let (label, is_video) = (name.clone(), matches!(preview, Preview::Video(_)));
                view! {
                    <Show when=move || !is_broken.get()>
                        <MediaPlayer
                            address=address.clone()
                            label=label.clone()
                            is_video
                            on_broken
                        />
                    </Show>
                }
                .into_any()
            }
            _ => ().into_any(),
        },
        None => ().into_any(),
    };
    view! {
        <div class="file">
            {preview}
            <p><b>{name}</b><br /><span class="soft">{text}</span></p>
        </div>
    }
}

/// Wird wahr, sobald das Element zum ersten Mal zu sehen ist.
pub fn seen(element: NodeRef<html::Div>) -> RwSignal<bool> {
    struct Watch {
        observer: IntersectionObserver,
        _on_change: Closure<dyn FnMut(Array)>,
    }
    impl Drop for Watch {
        fn drop(&mut self) {
            self.observer.disconnect();
        }
    }
    let is_seen = RwSignal::new(false);
    let watch = StoredValue::new_local(None::<Watch>);
    Effect::new(move |_| {
        let Some(element) = element.get() else { return };
        let on_change = Closure::<dyn FnMut(Array)>::new(move |entries: Array| {
            let is_visible = entries.iter().any(|entry| {
                entry
                    .unchecked_into::<IntersectionObserverEntry>()
                    .is_intersecting()
            });
            if is_visible {
                is_seen.try_set(true);
            }
        });
        // Gelingt laut Standard immer. Sonst lädt das Bild eben sofort.
        match IntersectionObserver::new(on_change.as_ref().unchecked_ref()) {
            Ok(observer) => {
                observer.observe(&element);
                watch.set_value(Some(Watch {
                    observer,
                    _on_change: on_change,
                }));
            }
            Err(_) => is_seen.set(true),
        }
    });
    is_seen
}
