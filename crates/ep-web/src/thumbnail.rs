//! Kleine Vorschaubilder in der Dateiliste.
//!
//! Der Browser verkleinert die Bilder selbst und behält nur das Ergebnis. Der Server
//! müsste sonst fremde Bilder entpacken.

use std::{collections::HashMap, sync::Arc, time::Duration};

use ep_core::{FileContent, FileNode, NodeKind, ObjectRef, Preview};
use ep_web_store::is_desktop_app;
use js_sys::ArrayBuffer;
use leptos::{html, prelude::*, task::spawn_local};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{CanvasRenderingContext2d, HtmlCanvasElement, HtmlVideoElement, ImageBitmap};

use crate::{
    api::files::{file_content, thumbnail_media_url},
    attachment_view::{LARGEST_PREVIEW, seen},
    browser::{blob, sleep},
    file_view::{open_view, preview},
    files::{can_be_opened, copy_in_use, is_at_pc, is_older},
    session::{Connection, use_session},
    state::app_state,
};

/// Breite und Höhe in Bildpunkten, genug für scharfe Bildschirme.
const SIZE: f64 = 144.0;

/// So oft und in diesem Abstand sieht die Liste nach, ob ein Video schon ein Bild hat.
/// Solange lädt der Browser weiter, `WebKitGTK` in der Desktop-App rund 40 MB in jeder
/// Sekunde. Deshalb ist der Abstand kurz.
const FRAME_TRIES: usize = 200;
const FRAME_PAUSE: Duration = Duration::from_millis(25);

/// Was schon verkleinert ist, solange die Dateiseite offen ist. Die Liste entsteht bei
/// jeder Änderung neu und lüde sonst alles noch einmal.
#[derive(Clone, Copy)]
pub struct Thumbnails(StoredValue<HashMap<[u8; 32], Thumbnail>>);

/// `None`, wenn sich der Inhalt nicht zeigen lässt.
type Thumbnail = Option<Arc<str>>;

impl Thumbnails {
    /// Gilt für alle Zeilen in derselben Ansicht.
    pub fn provide() {
        provide_context(Self(StoredValue::new(HashMap::new())));
    }

    fn get(self, content: FileContent) -> Option<Thumbnail> {
        self.0
            .try_with_value(|known| known.get(&content.hash).cloned())
            .flatten()
    }

    fn keep(self, content: FileContent, thumbnail: Thumbnail) {
        self.0.try_update_value(|known| {
            known.insert(content.hash, thumbnail);
        });
    }
}

/// Links neben jeder Datei: ein kleines Bild oder die Endung. Ein Klick darauf öffnet
/// die Ansicht. Vorleseprogramme und Tastatur nutzen dafür den Knopf „Ansehen“.
#[component]
pub fn FileThumbnail(node: FileNode) -> impl IntoView {
    let state = app_state();
    let session = use_session();
    let thumbnails = expect_context::<Thumbnails>();
    let frame = NodeRef::<html::Div>::new();
    let is_visible = seen(frame);
    let is_ready = can_be_opened(&node);
    let is_at_pc = is_at_pc(node.object);
    let copy = copy_in_use(node.object);
    let found = preview(&node);
    let name = node.name.rsplit_once('.');
    let ending = name
        .map(|(_, ending)| ending.to_uppercase())
        .filter(|ending| ending.chars().count() <= 5)
        .unwrap_or_default();
    let object = node.object;
    let picture = RwSignal::new(None::<Arc<str>>);
    let shows_video = RwSignal::new(false);
    let kind = node.kind;
    if let NodeKind::File(Some(content)) = kind {
        let is_loading = StoredValue::new(false);
        Effect::new(move |_| {
            let is_ready = is_ready.get() && is_visible.get();
            if let Some(known) = thumbnails.get(content) {
                picture.set(known);
                return;
            }
            // Über das Gerät einer anderen Person kostet jedes Bild deren Datenvolumen.
            // Der temporäre Server steht im selben Netz und kostet nichts, ebenso eine Kopie
            // auf diesem Rechner. Die muss aber die geltende Fassung sein.
            let copy = copy.get();
            let is_free = session.connection.get() == Connection::Online
                || is_at_pc.get()
                || (copy.is_some() && !is_older(copy.as_ref()));
            if !is_ready || !is_free || is_loading.get_value() {
                return;
            }
            match found {
                Some(Preview::Image(media_type)) if content.size <= LARGEST_PREVIEW => {
                    is_loading.set_value(true);
                    spawn_local(async move {
                        // Nach einem Fehler der Verbindung geht es später noch einmal.
                        if let Ok(data) = file_content(object, None).await {
                            let small = shrink_image(&data, media_type).await.ok();
                            thumbnails.keep(content, small.clone());
                            picture.try_set(small);
                        }
                        is_loading.try_set_value(false);
                    });
                }
                Some(Preview::Video(_)) => shows_video.set(true),
                _ => {}
            }
        });
    }
    let on_frame = move |small: Arc<str>| {
        if let NodeKind::File(Some(content)) = kind {
            thumbnails.keep(content, Some(small.clone()));
        }
        picture.set(Some(small));
    };
    let on_broken = move |()| shows_video.set(false);
    let content = move || {
        if let Some(picture) = picture.get() {
            return view! { <img src=picture.to_string() alt="" /> }.into_any();
        }
        if shows_video.get() {
            return view! { <VideoFrame object on_frame on_broken /> }.into_any();
        }
        view! { <span>{ending.clone()}</span> }.into_any()
    };
    view! {
        <div
            class="thumbnail"
            class:opens=move || found.is_some() && is_ready.get()
            aria-hidden="true"
            node_ref=frame
            on:click=move |_| {
                if found.is_some() && is_ready.get_untracked() {
                    open_view(state, node.clone());
                }
            }
        >
            {content}
        </div>
    }
}

/// Das erste Bild eines Videos. Der Browser lädt dafür nur den Anfang.
#[component]
fn VideoFrame(
    object: ObjectRef,
    #[prop(into)] on_frame: Callback<Arc<str>>,
    #[prop(into)] on_broken: Callback<()>,
) -> impl IntoView {
    let video = NodeRef::<html::Video>::new();
    // Manche Browser melden das Video als geladen, kurz bevor es ein Bild gibt. Gelingt
    // es gar nicht, etwa weil das Video vom anderen Hauptserver kommt, bleibt einfach
    // das Video selbst stehen.
    let keep_frame = move |_| {
        spawn_local(async move {
            for _ in 0..FRAME_TRIES {
                // Ist die Zeile weg, gibt es auch das Video nicht mehr.
                let Some(video) = video.try_get_untracked().flatten() else {
                    return;
                };
                if let Ok(small) = first_frame(&video) {
                    // Sonst lädt der Browser im Hintergrund weiter, auch ohne die Zeile.
                    let _ = video.remove_attribute("src");
                    video.load();
                    on_frame.try_run(small);
                    return;
                }
                sleep(FRAME_PAUSE).await;
            }
        });
    };
    // In der Desktop-App kommt das Video von einer anderen Adresse. Ohne diese Angabe
    // gibt der Browser davon kein Bild heraus. Auf der Website fehlte damit die Anmeldung
    // beim anderen Hauptserver.
    let crossorigin = is_desktop_app().then_some("anonymous");
    // Ohne den Zeitpunkt bleibt das Bild auf dem iPhone leer.
    view! {
        <video
            node_ref=video
            crossorigin=crossorigin
            muted
            playsinline
            preload="metadata"
            tabindex="-1"
            src=format!("{}#t=0.1", thumbnail_media_url(object))
            on:loadeddata=keep_frame
            on:error=move |_| on_broken.run(())
        ></video>
    }
}

fn first_frame(video: &HtmlVideoElement) -> Result<Arc<str>, JsValue> {
    let (width, height) = (video.video_width(), video.video_height());
    shrink(width, height, |context, [x, y, width, height]| {
        context.draw_image_with_html_video_element_and_dw_and_dh(video, x, y, width, height)?;
        // Ohne Bild bleibt die Fläche durchsichtig, einen Fehler gibt es nicht.
        let middle = context.get_image_data(SIZE / 2.0, SIZE / 2.0, 1.0, 1.0)?;
        match middle.data().get(3) {
            Some(255) => Ok(()),
            _ => Err("Das Video hat noch kein Bild".into()),
        }
    })
}

async fn shrink_image(data: &ArrayBuffer, media_type: &str) -> Result<Arc<str>, JsValue> {
    let decoding = window().create_image_bitmap_with_blob(&blob(data, media_type)?)?;
    let image: ImageBitmap = JsFuture::from(decoding).await?.unchecked_into();
    let small = shrink(
        image.width(),
        image.height(),
        |context, [x, y, width, height]| {
            context.draw_image_with_image_bitmap_and_dw_and_dh(&image, x, y, width, height)
        },
    );
    // Gibt den Speicher für das große Bild sofort frei.
    image.close();
    small
}

/// Zeichnet einen quadratischen Ausschnitt aus der Mitte und liefert ihn als Adresse.
fn shrink(
    width: u32,
    height: u32,
    draw: impl FnOnce(&CanvasRenderingContext2d, [f64; 4]) -> Result<(), JsValue>,
) -> Result<Arc<str>, JsValue> {
    let place = cover(width, height).ok_or("Das Bild ist leer")?;
    let canvas: HtmlCanvasElement = document().create_element("canvas")?.unchecked_into();
    canvas.set_width(SIZE as u32);
    canvas.set_height(SIZE as u32);
    let context = canvas.get_context("2d")?.ok_or("Keine Zeichenfläche")?;
    let context: CanvasRenderingContext2d = context.unchecked_into();
    draw(&context, place)?;
    // JPEG kennt nichts Durchsichtiges und würde daraus Schwarz machen.
    context.set_global_composite_operation("destination-over")?;
    context.set_fill_style_str("#fff");
    context.fill_rect(0.0, 0.0, SIZE, SIZE);
    canvas.to_data_url_with_type("image/jpeg").map(Arc::from)
}

/// Links, oben, Breite und Höhe, damit das Bild die Fläche ganz füllt und dabei seine
/// Form behält.
fn cover(width: u32, height: u32) -> Option<[f64; 4]> {
    if width == 0 || height == 0 {
        return None;
    }
    let (width, height) = (f64::from(width), f64::from(height));
    let scale = (SIZE / width).max(SIZE / height);
    let (width, height) = (width * scale, height * scale);
    Some([(SIZE - width) / 2.0, (SIZE - height) / 2.0, width, height])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_fill_the_square_and_keep_their_shape() {
        assert_eq!(cover(300, 300), Some([0.0, 0.0, SIZE, SIZE]));
        assert_eq!(cover(600, 300), Some([-SIZE / 2.0, 0.0, 2.0 * SIZE, SIZE]));
        assert_eq!(cover(10, 30), Some([0.0, -SIZE, SIZE, 3.0 * SIZE]));
        for (width, height) in [(0, 0), (0, 5), (5, 0)] {
            assert_eq!(cover(width, height), None);
        }
    }
}
