//! Zeigt zwei Bilder oder PDF nebeneinander, mit gemeinsamem Ausschnitt.

use std::sync::Arc;

use ep_compare::{FileKind, Text};
use ep_core::{FileName, Preview};
use js_sys::Uint8Array;
use leptos::{ev, html, prelude::*};
use wasm_bindgen::JsCast;
use web_sys::HtmlElement;

use super::contents::Sides;
use crate::{
    browser::{ObjectUrl, blob},
    file_view::{Pdf, ZoomButtons, zoom_width},
    format::count,
};

/// Mehr Bildpunkte legen den Browser auf einem Handy lahm. Eine kleine Datei kann
/// trotzdem so viele haben.
const MAX_PIXELS: f64 = 100_000_000.0;

/// Ein Bild oder PDF, das die Seite anzeigen soll.
#[derive(Debug)]
pub enum Picture {
    Image(ObjectUrl),
    /// Der Inhalt steckt in der Adresse. Eine Adresse dieser Website bekäme beim
    /// Öffnen in einem neuen Tab ihre Rechte, und ein Skript darin auch.
    Svg(String),
    Pdf(Vec<u8>),
}

impl Picture {
    /// `None`, wenn weder Name noch Inhalt nach einem Bild oder PDF aussehen.
    pub fn read(name: &str, content: &[u8]) -> Option<Self> {
        let name = FileName::new(name).ok();
        let preview = name.as_ref().and_then(Preview::of);
        let kind = FileKind::of(content);
        if kind == FileKind::Pdf || preview == Some(Preview::Pdf) {
            return Some(Self::Pdf(content.to_vec()));
        }
        if name.is_some_and(|name| name.extension() == "svg") {
            let text = Text::read(content).ok()?;
            return Some(Self::Svg(svg_address(text.as_str())));
        }
        let media_type = match preview {
            Some(Preview::Image(media_type)) => media_type,
            // Ohne bekannte Endung sieht der Browser selbst nach.
            _ if kind == FileKind::Image => "",
            _ => return None,
        };
        let data = blob(&Uint8Array::from(content).buffer(), media_type).ok()?;
        ObjectUrl::of(&data).ok().map(Self::Image)
    }
}

fn svg_address(text: &str) -> String {
    let text = String::from(js_sys::encode_uri_component(text));
    format!("data:image/svg+xml;charset=utf-8,{text}")
}

/// Welche Stelle eines Inhalts in einem Rahmen zu sehen ist, unabhängig von seiner
/// Größe.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Place {
    page: usize,
    /// Wie weit unten auf der Seite, von 0 bis 1.
    down: f64,
    /// Wie weit rechts, von 0 bis 1.
    across: f64,
}

/// Oben und unten einer Seite, gemessen vom Anfang des Inhalts.
type Span = (f64, f64);

/// Die Seite an einer Stelle und wie weit unten sie darauf liegt.
fn find_page(spans: &[Span], at: f64) -> Option<(usize, f64)> {
    let page = spans.iter().position(|(_, bottom)| *bottom > at);
    let page = page.unwrap_or(spans.len().checked_sub(1)?);
    let (top, bottom) = spans[page];
    let height = (bottom - top).max(1.0);
    Some((page, ((at - top) / height).clamp(0.0, 1.0)))
}

/// Das Gegenteil von [`find_page`]. Hat dieser Inhalt weniger Seiten, ist es das Ende
/// der letzten.
fn find_height(spans: &[Span], page: usize, down: f64) -> Option<f64> {
    let (top, bottom) = match spans.get(page) {
        Some(span) => *span,
        None => return spans.last().map(|(_, bottom)| *bottom),
    };
    Some(top + down * (bottom - top))
}

/// Der Rahmen einer Seite des Vergleichs.
#[derive(Clone, Copy)]
struct Frame {
    node: NodeRef<html::Div>,
    /// Wohin die Seite zuletzt selbst gescrollt hat. Das Ereignis dazu kommt später.
    expected: StoredValue<Option<(i32, i32)>>,
    /// Wo die Maus den Inhalt festhält.
    grip: StoredValue<Option<(i32, i32)>>,
    is_broken: RwSignal<bool>,
    pages: RwSignal<usize>,
}

impl Frame {
    fn new() -> Self {
        Self {
            node: NodeRef::new(),
            expected: StoredValue::new(None),
            grip: StoredValue::new(None),
            is_broken: RwSignal::new(false),
            pages: RwSignal::new(0),
        }
    }

    fn element(self) -> Option<HtmlElement> {
        self.node.try_get_untracked().flatten().map(Into::into)
    }

    /// Ein Bild ist eine einzige Seite.
    fn spans(self) -> Vec<Span> {
        let Some(frame) = self.element() else {
            return Vec::new();
        };
        let Ok(found) = frame.query_selector_all(".sheet, img:not([hidden])") else {
            return Vec::new();
        };
        let start = frame.get_bounding_client_rect().top() - f64::from(frame.scroll_top());
        (0..found.length())
            .filter_map(|at| found.get(at)?.dyn_into::<web_sys::Element>().ok())
            .map(|page| page.get_bounding_client_rect())
            .map(|page| (page.top() - start, page.bottom() - start))
            .collect()
    }

    /// `focus` ist der Punkt im Rahmen, um den es geht: 0 die Ecke oben links, 0,5 die
    /// Mitte.
    fn place(self, focus: f64) -> Option<Place> {
        let frame = self.element()?;
        let at = f64::from(frame.scroll_top()) + focus * f64::from(frame.client_height());
        let (page, down) = find_page(&self.spans(), at)?;
        let left = f64::from(frame.scroll_left()) + focus * f64::from(frame.client_width());
        let across = left / f64::from(frame.scroll_width().max(1));
        Some(Place { page, down, across })
    }

    fn show(self, place: Place, focus: f64) {
        let Some(frame) = self.element() else { return };
        let Some(at) = find_height(&self.spans(), place.page, place.down) else {
            return;
        };
        let top = at - focus * f64::from(frame.client_height());
        let left = place.across * f64::from(frame.scroll_width())
            - focus * f64::from(frame.client_width());
        let before = (frame.scroll_left(), frame.scroll_top());
        frame.set_scroll_left(left.round() as i32);
        frame.set_scroll_top(top.round() as i32);
        let after = (frame.scroll_left(), frame.scroll_top());
        // Ohne Bewegung kommt auch kein Ereignis.
        if after != before {
            self.expected.set_value(Some(after));
        }
    }

    /// Hat die Person gescrollt und nicht die Seite selbst?
    fn is_moved_by_person(self) -> bool {
        let position = self
            .element()
            .map(|frame| (frame.scroll_left(), frame.scroll_top()));
        self.expected.try_update_value(Option::take).flatten() != position
    }

    fn drag(self, event: &ev::PointerEvent) {
        let (Some(frame), Some((x, y))) = (self.element(), self.grip.get_value()) else {
            return;
        };
        frame.set_scroll_left(frame.scroll_left() + x - event.client_x());
        frame.set_scroll_top(frame.scroll_top() + y - event.client_y());
        self.grip
            .set_value(Some((event.client_x(), event.client_y())));
    }
}

/// Eine Seite fehlt, wenn es die Datei dort nicht gibt.
#[component]
pub fn PictureView(pictures: [Option<Arc<Picture>>; 2], sides: Arc<Sides>) -> impl IntoView {
    let present: Vec<_> = (pictures
        .into_iter()
        .zip(["Links", "Rechts"])
        .zip(&sides.labels))
    .filter_map(|((picture, side), label)| {
        Some((picture?, format!("{side}: {label}"), Frame::new()))
    })
    .collect();
    let has_pdf = (present.iter()).any(|(picture, ..)| matches!(**picture, Picture::Pdf(_)));
    let frames = StoredValue::new(present.iter().map(|(.., frame)| *frame).collect::<Vec<_>>());
    let zoom = RwSignal::new(0_usize);
    let page = RwSignal::new(0_usize);
    let on_scroll = Callback::new(move |at: usize| {
        let frames = frames.get_value();
        if !frames[at].is_moved_by_person() {
            return;
        }
        let Some(place) = frames[at].place(0.0) else {
            return;
        };
        page.set(place.page);
        for (other, frame) in frames.iter().enumerate() {
            if other != at {
                frame.show(place, 0.0);
            }
        }
    });
    let set_zoom = move |step| {
        let frames = frames.get_value();
        let places: Vec<_> = frames.iter().map(|frame| frame.place(0.5)).collect();
        zoom.set(step);
        // Erst danach hat der Inhalt seine neue Größe.
        request_animation_frame(move || {
            for (frame, place) in frames.iter().zip(places) {
                if let Some(place) = place {
                    frame.show(place, 0.5);
                }
            }
        });
    };
    let pages = move || {
        let frames = frames.get_value().into_iter();
        let pages = frames.filter(|frame| !frame.is_broken.get());
        pages.map(|frame| frame.pages.get()).max().unwrap_or(0)
    };
    let is_last_page = move || page.get() + 1 >= pages();
    let set_page = move |number: usize| {
        let number = number.min(untrack(pages).saturating_sub(1));
        page.set(number);
        for frame in frames.get_value() {
            let across = frame.place(0.0).map_or(0.0, |place| place.across);
            // Fehlt die Seite dort, steht der Anfang der letzten da.
            let last = frame.pages.get_untracked().saturating_sub(1);
            let page = number.min(last);
            frame.show(
                Place {
                    page,
                    down: 0.0,
                    across,
                },
                0.0,
            );
        }
    };
    let is_empty = move || (frames.get_value().iter()).all(|frame| frame.is_broken.get());
    let shown = present
        .into_iter()
        .enumerate()
        .map(|(at, (picture, label, frame))| {
            view! { <Side picture label frame zoom on_scroll=move |()| on_scroll.run(at) /> }
        })
        .collect_view();
    view! {
        <div class="media">
            <Show when=move || !is_empty()>
                <div class="picture-controls">
                    <ZoomButtons zoom on_change=set_zoom />
                    <Show when=move || has_pdf && (pages() > 1)>
                        <div class="picture-page" role="group" aria-label="Seite wählen">
                            <button
                                type="button"
                                class="button"
                                disabled=move || page.get() == 0
                                on:click=move |_| set_page(page.get_untracked().saturating_sub(1))
                            >
                                "Vorige"
                            </button>
                            <label>
                                "Seite"
                                <input
                                    type="number"
                                    min="1"
                                    max=move || pages().to_string()
                                    prop:value=move || (page.get() + 1).to_string()
                                    on:change=move |event| {
                                        let number = event_target_value(&event).parse::<usize>();
                                        let number = number.unwrap_or(page.get_untracked() + 1);
                                        // Auch eine ungültige Zahl verschwindet so wieder.
                                        page.notify();
                                        set_page(number.saturating_sub(1));
                                    }
                                />
                                {move || format!("von {}", pages())}
                            </label>
                            <button
                                type="button"
                                class="button"
                                disabled=is_last_page
                                on:click=move |_| set_page(page.get_untracked() + 1)
                            >
                                "Nächste"
                            </button>
                        </div>
                    </Show>
                </div>
            </Show>
            <div class="media-sides">{shown}</div>
        </div>
    }
}

#[component]
fn Side(
    picture: Arc<Picture>,
    label: String,
    frame: Frame,
    zoom: RwSignal<usize>,
    #[prop(into)] on_scroll: Callback<()>,
) -> impl IntoView {
    let problem = RwSignal::new(None::<String>);
    let on_problem = move |text: &str| {
        problem.set(Some(text.to_owned()));
        frame.is_broken.set(true);
    };
    let note = RwSignal::new(String::new());
    let is_pdf = matches!(*picture, Picture::Pdf(_));
    let content = {
        let (picture, label) = (picture.clone(), label.clone());
        move || {
            match &*picture {
            Picture::Image(url) => {
                view! { <Image address=url.as_str().to_owned() label=label.clone() zoom note on_problem /> }
                    .into_any()
            }
            Picture::Svg(address) => {
                view! { <Image address=address.clone() label=label.clone() zoom note on_problem /> }
                    .into_any()
            }
            Picture::Pdf(content) => {
                let on_ready = move |()| {
                    let pages = frame.spans().len();
                    frame.pages.set(pages);
                    note.set(count(pages as i64, "Seite", "Seiten"));
                };
                // Die Anzeige behält die Bytes für sich, darum jedes Mal eine Kopie.
                let data = Uint8Array::from(&content[..]).buffer();
                view! { <Pdf data on_ready on_problem=move |text| on_problem(text) /> }.into_any()
            }
        }
        }
    };
    let grab = move |event: ev::PointerEvent| {
        // Finger schieben den Inhalt schon von selbst.
        if event.pointer_type() != "mouse" || event.button() != 0 {
            return;
        }
        let Some(element) = frame.element() else {
            return;
        };
        // Rechts und unten liegen die Rollbalken.
        let rect = element.get_bounding_client_rect();
        let is_inside = event.client_x() - (rect.left() as i32) < element.client_width()
            && event.client_y() - (rect.top() as i32) < element.client_height();
        if is_inside && element.set_pointer_capture(event.pointer_id()).is_ok() {
            frame
                .grip
                .set_value(Some((event.client_x(), event.client_y())));
        }
    };
    let release = move |_| frame.grip.set_value(None);
    let region = label.clone();
    view! {
        <figure>
            <figcaption>{label}</figcaption>
            {move || match problem.get() {
                Some(text) => {
                    let what = if is_pdf { "dieses PDF" } else { "dieses Bild" };
                    view! {
                        <p role="alert" class="problem">
                            {format!("{text} Lade {what} herunter, um es zu prüfen.")}
                        </p>
                    }
                        .into_any()
                }
                None => {
                    view! {
                        <div
                            node_ref=frame.node
                            class="shown-file"
                            tabindex="0"
                            role="region"
                            aria-label=region.clone()
                            on:scroll=move |_| on_scroll.run(())
                            on:pointerdown=grab
                            on:pointermove=move |event| frame.drag(&event)
                            on:pointerup=release
                            on:pointercancel=release
                        >
                            <div style:width=move || zoom_width(zoom.get())>{content()}</div>
                        </div>
                        <span class="soft">{note}</span>
                    }
                        .into_any()
                }
            }}
        </figure>
    }
}

#[component]
fn Image(
    address: String,
    label: String,
    zoom: RwSignal<usize>,
    /// Bekommt die Größe des Bildes.
    note: RwSignal<String>,
    #[prop(into)] on_problem: Callback<&'static str>,
) -> impl IntoView {
    let image = NodeRef::<html::Img>::new();
    // Zu große Bilder darf der Browser gar nicht erst zeichnen.
    let is_checked = RwSignal::new(false);
    let check = move |_| {
        let Some(image) = image.get_untracked() else {
            return;
        };
        let (width, height) = (image.natural_width(), image.natural_height());
        if f64::from(width) * f64::from(height) > MAX_PIXELS {
            on_problem.run("Das Bild hat zu viele Bildpunkte, um es hier zu zeigen.");
            return;
        }
        // Manche SVG nennen keine Größe.
        if width > 0 && height > 0 {
            note.set(format!("{width} × {height} Bildpunkte"));
        }
        is_checked.set(true);
    };
    view! {
        <img
            node_ref=image
            class:fitted=move || zoom.get() == 0
            src=address
            alt=label
            draggable="false"
            hidden=move || !is_checked.get()
            on:load=check
            on:error=move |_| {
                on_problem
                    .run("Das lässt sich hier nicht zeigen. Entweder ist die Datei beschädigt, oder dein Browser kennt das Format nicht.")
            }
        />
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_carry_over_to_pages_of_another_size() {
        let small = [(0.0, 100.0), (110.0, 210.0), (220.0, 320.0)];
        let large = [(0.0, 400.0), (410.0, 810.0)];
        for (at, page, down, there) in [
            (0.0, 0, 0.0, 0.0),
            (50.0, 0, 0.5, 200.0),
            // Zwischen zwei Seiten zählt der Anfang der nächsten.
            (105.0, 1, 0.0, 410.0),
            (160.0, 1, 0.5, 610.0),
            // Diese Seite gibt es drüben nicht.
            (220.0, 2, 0.0, 810.0),
            (999.0, 2, 1.0, 810.0),
        ] {
            assert_eq!(find_page(&small, at), Some((page, down)), "{at}");
            assert_eq!(find_height(&large, page, down), Some(there), "{at}");
        }
        assert_eq!(find_page(&[], 5.0), None);
        assert_eq!(find_height(&[], 0, 0.0), None);
    }
}
