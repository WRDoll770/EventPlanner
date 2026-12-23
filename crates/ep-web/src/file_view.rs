//! Zeigt Bilder, PDF und Texte aus einem Projekt oder dem Chat, ohne sie
//! herunterzuladen.

use std::sync::Arc;

use ep_core::{FileName, FileNode, Id, NodeKind, ObjectRef, Permission, Preview};
use ep_web_store::is_desktop_app;
use js_sys::{ArrayBuffer, Uint8Array};
use leptos::{html, prelude::*, task::spawn_local};

use crate::{
    api::{
        ApiError,
        files::{attachment, attachment_media_url, file_content, file_media_url},
    },
    attachment_view::MediaPlayer,
    browser::{ObjectUrl, blob},
    dialog::DialogFrame,
    files::{Download, FileDialog, is_at_server, shown_name},
    pdf_viewer::{PdfViewer, needs_password},
    rights::may_in,
    state::{AppState, Dialog, app_state},
};

const UNREADABLE: &str = "Diese Datei lässt sich hier nicht anzeigen.";
/// Vergrößerungen in Prozent der Fensterbreite.
const ZOOMS: [u32; 6] = [100, 150, 200, 300, 400, 600];

/// Öffnet die Ansicht. Fehlt bei allem, was der Event Planner nicht selbst zeigt.
#[component]
pub fn ViewButton(node: FileNode, name: String, is_ready: Memo<bool>) -> impl IntoView {
    let state = app_state();
    can_be_shown(&node).then(|| {
        view! {
            <button
                type="button"
                class="button"
                aria-label=format!("Ansehen: {name}")
                disabled=move || !is_ready.get()
                on:click=move |_| open_view(state, node.clone())
            >
                "Ansehen"
            </button>
        }
    })
}

pub fn open_view(state: AppState, node: FileNode) {
    let project = node.object.project;
    let dialog = Dialog::Files(project, FileDialog::View(node));
    state.dialog.set(Some(dialog));
}

/// Zeigt der Event Planner Dateien dieser Art selbst?
pub fn can_be_shown(node: &FileNode) -> bool {
    matches!(node.kind, NodeKind::File(Some(_))) && preview(node).is_some()
}

pub fn preview(node: &FileNode) -> Option<Preview> {
    Preview::of(&FileName::new(&node.name).ok()?)
}

/// Was gerade zu sehen ist.
#[derive(Clone)]
enum Shown {
    Loading,
    Image(Arc<ObjectUrl>),
    Media {
        address: String,
        is_video: bool,
        /// In der Desktop-App liegt der ganze Inhalt im Speicher. Die Adresse gilt nur,
        /// solange es den Wert gibt.
        _content: Option<Arc<ObjectUrl>>,
    },
    Pdf(ArrayBuffer),
    Text(String),
    Problem(String),
}

impl Shown {
    fn unreadable() -> Self {
        Self::Problem(UNREADABLE.to_owned())
    }

    /// Bilder bekommen den Typ, den die Endung verspricht. So kann keine Datei als
    /// Seite laufen.
    fn new(preview: Preview, content: ArrayBuffer) -> Self {
        let url = |media_type| {
            let data = blob(&content, media_type)?;
            ObjectUrl::of(&data).map(Arc::new)
        };
        match preview {
            Preview::Image(media_type) => {
                url(media_type).map_or_else(|_| Self::unreadable(), Self::Image)
            }
            Preview::Video(media_type) | Preview::Audio(media_type) => {
                let is_video = matches!(preview, Preview::Video(_));
                url(media_type).map_or_else(
                    |_| Self::unreadable(),
                    |url| Self::Media {
                        address: url.as_str().to_owned(),
                        is_video,
                        _content: Some(url),
                    },
                )
            }
            Preview::Pdf => Self::Pdf(content),
            Preview::Text => Self::Text(decode(&Uint8Array::new(&content).to_vec())),
        }
    }
}

/// Texte aus Windows-Programmen sind oft noch nicht in UTF-8.
fn decode(bytes: &[u8]) -> String {
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_owned(),
        Err(_) => web_sys::TextDecoder::new_with_label("windows-1252")
            .and_then(|decoder| decoder.decode_with_u8_array(bytes))
            .unwrap_or_else(|_| String::from_utf8_lossy(bytes).into_owned()),
    }
}

/// Woher der Inhalt kommt.
#[derive(Clone, Copy)]
pub enum Source {
    /// Aus einem Projekt.
    File(ObjectRef),
    /// Aus dem Chat, mit der Nummer an der Nachricht.
    Attachment { message: Id, number: usize },
}

impl Source {
    fn media_url(self) -> String {
        match self {
            Self::File(file) => file_media_url(file, None),
            Self::Attachment { message, number } => attachment_media_url(message, number),
        }
    }

    async fn load(self) -> Result<ArrayBuffer, ApiError> {
        match self {
            Self::File(file) => file_content(file, None).await,
            Self::Attachment { message, number } => attachment(message, number).await,
        }
    }
}

/// Zeigt eine Datei aus einem Projekt.
#[component]
pub fn FileView(node: FileNode) -> impl IntoView {
    let state = app_state();
    let file = node.object;
    let is_ready = is_at_server(file);
    let may_download = may_in(file.project, Permission::DownloadFiles);
    let name = shown_name(&node);
    let size = match node.kind {
        NodeKind::File(Some(content)) => content.size,
        _ => 0,
    };
    let preview = preview(&node);
    let close = move |()| state.dialog.set(None);
    view! {
        <ContentView source=Source::File(file) name=name.clone() preview size is_ready may_download on_close=close>
            <Download file version=None label=name.clone() name=name.clone() is_ready />
        </ContentView>
    }
}

/// Das Fenster mit dem Inhalt.
#[component]
pub fn ContentView(
    source: Source,
    name: String,
    /// `None`, wenn der Event Planner so etwas nicht zeigt.
    preview: Option<Preview>,
    size: u64,
    /// Lässt sich der Inhalt gerade vom Server holen?
    #[prop(into)]
    is_ready: Signal<bool>,
    /// Im Projekt der Datei oder Nachricht.
    may_download: Memo<bool>,
    #[prop(into)] on_close: Callback<()>,
    /// Der Knopf zum Herunterladen. Er fehlt ohne das Recht dazu.
    children: ChildrenFn,
) -> impl IntoView {
    let zoom = RwSignal::new(0_usize);
    let shown = RwSignal::new_local(Shown::Loading);
    match preview {
        // Der Browser holt sich nur die Teile, die er braucht, darum ist die Größe egal.
        Some(preview @ (Preview::Video(_) | Preview::Audio(_))) if !is_desktop_app() => {
            shown.set(Shown::Media {
                address: source.media_url(),
                is_video: matches!(preview, Preview::Video(_)),
                _content: None,
            });
        }
        Some(preview) if size <= preview.largest() => spawn_local(async move {
            let result = match source.load().await {
                Ok(content) => Shown::new(preview, content),
                Err(error) => Shown::Problem(error.text()),
            };
            shown.try_set(result);
        }),
        Some(_) => shown.set(Shown::Problem(
            "Diese Datei ist zu groß, um sie hier zu zeigen.".to_owned(),
        )),
        None => shown.set(Shown::unreadable()),
    }
    let on_problem = move |text: &str| {
        shown.try_set(Shown::Problem(text.to_owned()));
    };
    let can_zoom = move || shown.with(|shown| matches!(shown, Shown::Image(_) | Shown::Pdf(_)));
    let shown_name = name.clone();
    let content = move || match shown.get() {
        Shown::Loading => view! { <p role="status">"Lädt …"</p> }.into_any(),
        Shown::Problem(text) => view! { <p role="alert" class="problem">{text}</p> }.into_any(),
        Shown::Text(text) if text.trim().is_empty() => {
            view! { <p>"In dieser Datei steht nichts."</p> }.into_any()
        }
        Shown::Text(text) => {
            let label = shown_name.clone();
            view! { <pre class="shown-file" tabindex="0" role="region" aria-label=label>{text}</pre> }
                .into_any()
        }
        Shown::Image(url) => {
            let (address, label) = (url.as_str().to_owned(), shown_name.clone());
            // Die Adresse gilt nur, solange es den Wert gibt.
            let _url = StoredValue::new(url);
            view! {
                <Zoomed zoom label=label.clone()>
                    <img
                        class:fitted=move || zoom.get() == 0
                        src=address
                        alt=label
                        on:error=move |_| on_problem(UNREADABLE)
                    />
                </Zoomed>
            }
            .into_any()
        }
        Shown::Media {
            address, is_video, ..
        } => {
            let label = shown_name.clone();
            // Ohne Verbindung sagt das nichts über die Datei.
            let on_broken = move |()| {
                on_problem(if is_ready.get_untracked() {
                    UNREADABLE
                } else {
                    "Zum Abspielen fehlt die Verbindung zum Server."
                });
            };
            view! { <MediaPlayer address label is_video plays=false on_broken /> }.into_any()
        }
        Shown::Pdf(data) => {
            let label = shown_name.clone();
            view! {
                <Zoomed zoom label><Pdf data on_problem=move |text| on_problem(text) /></Zoomed>
            }
            .into_any()
        }
    };
    let children = StoredValue::new(children);
    view! {
        <DialogFrame title="Datei ansehen" on_close>
            <div class="view-head">
                <p><b>{name}</b></p>
                <Show when=can_zoom>
                    <ZoomButtons zoom on_change=move |step| zoom.set(step) />
                </Show>
            </div>
            {content}
            <Show when=move || !may_download.get()>
                <p class="soft">
                    "Zum Herunterladen fehlt dir das Recht „Dateien herunterladen“."
                </p>
            </Show>
            <div class="actions">
                <Show when=move || may_download.get()>
                    {children.with_value(|children| children())}
                </Show>
                <button type="button" class="button primary" on:click=move |_| on_close.run(())>
                    "Schließen"
                </button>
            </div>
        </DialogFrame>
    }
}

/// Schaltet die Größe um. `zoom` zählt die Stufen, die erste zeigt alles.
#[component]
pub fn ZoomButtons(
    #[prop(into)] zoom: Signal<usize>,
    #[prop(into)] on_change: Callback<usize>,
) -> impl IntoView {
    view! {
        <div class="zoom" role="group" aria-label="Größe">
            <button
                type="button"
                class="button"
                disabled=move || zoom.get() == 0
                on:click=move |_| on_change.run(zoom.get_untracked().saturating_sub(1))
            >
                "Kleiner"
            </button>
            <span role="status">{move || format!("{} %", ZOOMS[zoom.get()])}</span>
            <button
                type="button"
                class="button"
                disabled=move || zoom.get() + 1 == ZOOMS.len()
                on:click=move |_| on_change.run((zoom.get_untracked() + 1).min(ZOOMS.len() - 1))
            >
                "Größer"
            </button>
        </div>
    }
}

/// Wie breit der Inhalt in einer Stufe ist, zum Beispiel „150%“.
pub fn zoom_width(zoom: usize) -> String {
    format!("{}%", ZOOMS[zoom])
}

/// Ein Ausschnitt, in dem sich ein vergrößerter Inhalt verschieben lässt.
#[component]
fn Zoomed(zoom: RwSignal<usize>, label: String, children: Children) -> impl IntoView {
    view! {
        <div class="shown-file" tabindex="0" role="region" aria-label=label>
            <div style:width=move || zoom_width(zoom.get())>{children()}</div>
        </div>
    }
}

/// Zeichnet die Seiten eines PDF untereinander.
#[component]
pub fn Pdf(
    data: ArrayBuffer,
    /// Alle Seiten stehen da, aber noch leer.
    #[prop(optional, into)]
    on_ready: Option<Callback<()>>,
    #[prop(into)] on_problem: Callback<&'static str>,
) -> impl IntoView {
    let host = NodeRef::<html::Div>::new();
    let viewer = StoredValue::new_local(None::<PdfViewer>);
    let is_ready = RwSignal::new(false);
    Effect::new(move |_| {
        let Some(host) = host.get() else { return };
        let data = data.clone();
        spawn_local(async move {
            match PdfViewer::open(&host, &data).await {
                // Ist das Fenster schon zu, schließt sich das PDF hier gleich wieder.
                Ok(opened) => {
                    viewer.try_set_value(Some(opened));
                    if is_ready.try_set(true).is_none()
                        && let Some(on_ready) = on_ready
                    {
                        on_ready.run(());
                    }
                }
                Err(error) => {
                    leptos::logging::warn!("{error:?}");
                    let text = if needs_password(&error) {
                        "Dieses PDF ist mit einem Passwort geschützt und lässt sich hier nicht anzeigen."
                    } else {
                        UNREADABLE
                    };
                    on_problem.try_run(text);
                }
            }
        });
    });
    view! {
        <Show when=move || !is_ready.get()>
            <p role="status">"Lädt …"</p>
        </Show>
        <div node_ref=host></div>
    }
}
