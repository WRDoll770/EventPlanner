//! Spielt zwei Fassungen von Ton oder Video gemeinsam ab.

use std::sync::Arc;

use ep_core::{Id, ObjectRef};
use js_sys::Uint8Array;
use leptos::{html, prelude::*, task::spawn_local};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{DomException, HtmlMediaElement};

use super::contents::Sides;
use crate::{
    api::files::file_media_url,
    browser::{ObjectUrl, blob},
    files::obstacle,
    media::duration,
    session::{Connection, use_session},
};

/// So viele Sekunden dürfen die Seiten auseinanderlaufen. Weniger fällt beim
/// Umschalten nicht auf.
const TOLERANCE: f64 = 0.2;

/// Eine Ton- oder Videodatei, die der Browser abspielen soll.
#[derive(Debug)]
pub struct Media {
    source: Source,
    is_audio: bool,
}

#[derive(Debug)]
enum Source {
    /// Der Browser holt sich die Teile, die er gerade braucht.
    Server {
        file: ObjectRef,
        version: Id,
    },
    Memory(ObjectUrl),
}

impl Media {
    pub fn on_server(file: ObjectRef, version: Id, media_type: &str) -> Self {
        Self::new(Source::Server { file, version }, media_type)
    }

    pub fn in_memory(content: &[u8], media_type: &str) -> Result<Self, JsValue> {
        let content = blob(&Uint8Array::from(content).buffer(), media_type)?;
        Ok(Self::new(
            Source::Memory(ObjectUrl::of(&content)?),
            media_type,
        ))
    }

    fn new(source: Source, media_type: &str) -> Self {
        Self {
            source,
            is_audio: media_type.starts_with("audio/"),
        }
    }

    /// Wechselt der Hauptserver, ist es danach eine andere.
    fn address(&self) -> String {
        match &self.source {
            Source::Server { file, version } => file_media_url(*file, Some(*version)),
            Source::Memory(url) => url.as_str().to_owned(),
        }
    }
}

/// Eine Seite des Vergleichs.
#[derive(Clone, Copy)]
struct Player {
    audio: NodeRef<html::Audio>,
    video: NodeRef<html::Video>,
    /// In Sekunden. Manche Aufnahmen nennen keine.
    duration: RwSignal<Option<f64>>,
    position: RwSignal<f64>,
    is_broken: RwSignal<bool>,
}

impl Player {
    fn new() -> Self {
        Self {
            audio: NodeRef::new(),
            video: NodeRef::new(),
            duration: RwSignal::new(None),
            position: RwSignal::new(0.0),
            is_broken: RwSignal::new(false),
        }
    }

    fn element(self) -> Option<HtmlMediaElement> {
        let audio = self.audio.try_get_untracked().flatten();
        let video = || self.video.try_get_untracked().flatten().map(Into::into);
        audio.map(Into::into).or_else(video)
    }

    /// Fehlt, wenn sich diese Seite nicht abspielen lässt.
    fn working(self) -> Option<HtmlMediaElement> {
        self.element().filter(|_| !self.is_broken.get_untracked())
    }

    fn end(self) -> f64 {
        self.duration.get_untracked().unwrap_or(f64::INFINITY)
    }
}

/// Beide Seiten, bedient wie eine.
#[derive(Clone, Copy)]
struct Players {
    sides: StoredValue<Vec<Player>>,
    is_playing: RwSignal<bool>,
    /// Die Seite, deren Ton zu hören sein soll.
    sound: RwSignal<usize>,
}

impl Players {
    fn all(self) -> Vec<Player> {
        self.sides.get_value()
    }

    /// Welche Seite wirklich zu hören ist. Lässt sich die gewählte nicht abspielen,
    /// ist es die andere.
    fn audible(self) -> usize {
        let (chosen, sides) = (self.sound.get(), self.all());
        let works = |at: usize| sides.get(at).is_some_and(|side| !side.is_broken.get());
        if works(chosen) || !works(1 - chosen) {
            chosen
        } else {
            1 - chosen
        }
    }

    /// Die längere Seite bestimmt, wie lange es dauert.
    fn total(self) -> Option<f64> {
        let sides = self.all().into_iter();
        let durations =
            sides.filter_map(|side| side.duration.get().filter(|_| !side.is_broken.get()));
        durations.reduce(f64::max)
    }

    fn position(self) -> f64 {
        let sides = self.all().into_iter().filter(|side| !side.is_broken.get());
        sides.map(|side| side.position.get()).fold(0.0, f64::max)
    }

    fn play(self) {
        let is_over = untrack(|| self.total().is_some_and(|total| self.position() >= total));
        self.is_playing.set(true);
        self.seek(if is_over {
            0.0
        } else {
            untrack(|| self.position())
        });
    }

    fn pause(self) {
        self.is_playing.set(false);
        for media in self.all().into_iter().filter_map(Player::element) {
            let _ = media.pause();
        }
    }

    /// Springt auf beiden Seiten an dieselbe Stelle. Die kürzere bleibt an ihrem Ende
    /// stehen.
    fn seek(self, seconds: f64) {
        for side in self.all() {
            let Some(media) = side.working() else {
                continue;
            };
            let target = seconds.min(side.end());
            if (media.current_time() - target).abs() > f64::EPSILON {
                media.set_current_time(target);
            }
            side.position.set(target);
            // Am Ende finge sie sonst wieder von vorn an.
            if self.is_playing.get_untracked() && target < side.end() {
                self.start(&media);
            }
        }
    }

    fn start(self, media: &HtmlMediaElement) {
        let Ok(started) = media.play() else {
            return self.pause();
        };
        spawn_local(async move {
            let Err(error) = JsFuture::from(started).await else {
                return;
            };
            // Alles andere meldet `on:error`, oder jemand hat schon wieder angehalten.
            let is_forbidden = (error.dyn_ref::<DomException>())
                .is_some_and(|error| error.name() == "NotAllowedError");
            if is_forbidden && self.is_playing.try_get_untracked() == Some(true) {
                self.pause();
            }
        });
    }

    fn on_time(self, at: usize) {
        let sides = self.all();
        let Some(media) = sides[at].element() else {
            return;
        };
        let now = media.current_time();
        sides[at].position.set(now);
        if !self.is_playing.get_untracked() || untrack(|| self.audible()) != at {
            return;
        }
        // Die stumme Seite folgt der hörbaren, das stört weniger als ein Sprung im Ton.
        for (other, side) in sides.iter().enumerate() {
            if let Some(other) = side.working().filter(|_| other != at) {
                let distance = (other.current_time() - now).abs();
                if distance > TOLERANCE && now < side.end() && !other.paused() && !other.seeking() {
                    other.set_current_time(now);
                }
            }
        }
    }

    /// Auch Kopfhörer, Tastatur oder das Handy selbst können anhalten.
    fn on_pause(self, at: usize) {
        let media = self.all()[at].working();
        let is_stopped = media.is_some_and(|media| media.paused() && !media.ended());
        if is_stopped && self.is_playing.get_untracked() {
            self.pause();
        }
    }

    /// Schluss ist erst, wenn auch die längere Seite zu Ende ist.
    fn stop_if_over(self) {
        let mut working = self.all().into_iter().filter_map(Player::working);
        if working.all(|media| media.ended()) {
            self.is_playing.set(false);
        }
    }
}

/// Eine Seite fehlt, wenn es die Datei dort nicht gibt.
#[component]
pub fn MediaView(media: [Option<Arc<Media>>; 2], sides: Arc<Sides>) -> impl IntoView {
    let has_both = media.iter().all(Option::is_some);
    let present: Vec<_> = (media
        .into_iter()
        .zip(["Links", "Rechts"])
        .zip(&sides.labels))
    .filter_map(|((media, side), label)| Some((media?, format!("{side}: {label}"))))
    .collect();
    let players = Players {
        sides: StoredValue::new(present.iter().map(|_| Player::new()).collect()),
        is_playing: RwSignal::new(false),
        sound: RwSignal::new(0),
    };
    let audible = Memo::new(move |_| players.audible());
    on_cleanup(move || {
        for media in players.all().into_iter().filter_map(Player::element) {
            let _ = media.pause();
            // Erst ohne Adresse hört der Browser auf zu laden.
            let _ = media.remove_attribute("src");
            media.load();
        }
    });
    let shown = present
        .into_iter()
        .enumerate()
        .map(|(at, (media, label))| view! { <Side players at media label audible /> })
        .collect_view();
    let time = move || {
        let position = clock(players.position());
        match players.total() {
            Some(total) => format!("{position} von {}", clock(total)),
            None => position,
        }
    };
    let is_silent = move || players.all().iter().all(|side| side.is_broken.get());
    let has_broken = move || players.all().iter().any(|side| side.is_broken.get());
    let choice = move |at: usize, label: &'static str| {
        view! {
            <label>
                <input
                    type="radio"
                    name="media-sound"
                    prop:checked=move || audible.get() == at
                    on:change=move |_| players.sound.set(at)
                />
                {label}
            </label>
        }
    };
    view! {
        <div class="media">
            <div class="media-sides">{shown}</div>
            <div class="media-controls" hidden=is_silent>
                <button
                    type="button"
                    class="button primary"
                    on:click=move |_| {
                        if players.is_playing.get_untracked() { players.pause() } else { players.play() }
                    }
                >
                    {move || if players.is_playing.get() { "Anhalten" } else { "Abspielen" }}
                </button>
                <input
                    type="range"
                    aria-label="Stelle"
                    aria-valuetext=time
                    min="0"
                    step="any"
                    max=move || players.total().unwrap_or_default().to_string()
                    prop:value=move || players.position().to_string()
                    disabled=move || players.total().is_none()
                    on:input=move |event| {
                        if let Ok(seconds) = event_target_value(&event).parse() {
                            players.seek(seconds);
                        }
                    }
                />
                <output>{time}</output>
            </div>
            {has_both
                .then(|| {
                    view! {
                        <fieldset class="media-sound" hidden=has_broken>
                            <legend>"Ton"</legend>
                            {choice(0, "Links")}
                            {choice(1, "Rechts")}
                        </fieldset>
                    }
                })}
        </div>
    }
}

#[component]
fn Side(
    players: Players,
    at: usize,
    media: Arc<Media>,
    label: String,
    audible: Memo<usize>,
) -> impl IntoView {
    let session = use_session();
    let player = players.all()[at];
    let on_length = move |_| {
        let length = player.element().map(|media| media.duration());
        // Eine Aufnahme ohne Angabe gilt als unendlich lang.
        let length = length.filter(|length| length.is_finite());
        player.duration.set(length);
    };
    let on_broken = move |_| {
        player.is_broken.set(true);
        players.stop_if_over();
    };
    let is_muted = move || audible.get() != at;
    let (is_audio, address) = (media.is_audio, media.address());
    let element = if is_audio {
        view! {
            <audio
                node_ref=player.audio
                src=address
                preload="metadata"
                aria-label=label.clone()
                prop:muted=is_muted
                on:durationchange=on_length
                on:timeupdate=move |_| players.on_time(at)
                on:pause=move |_| players.on_pause(at)
                on:ended=move |_| players.stop_if_over()
                on:error=on_broken
            ></audio>
        }
        .into_any()
    } else {
        view! {
            <video
                node_ref=player.video
                src=address
                preload="metadata"
                playsinline
                aria-label=label.clone()
                hidden=player.is_broken
                prop:muted=is_muted
                on:durationchange=on_length
                on:timeupdate=move |_| players.on_time(at)
                on:pause=move |_| players.on_pause(at)
                on:ended=move |_| players.stop_if_over()
                on:error=on_broken
            ></video>
        }
        .into_any()
    };
    let is_on_server = matches!(media.source, Source::Server { .. });
    let retry = move |_| {
        players.pause();
        player.is_broken.set(false);
        player.position.set(0.0);
        if let Some(element) = player.element() {
            element.set_src(&media.address());
            element.load();
        }
    };
    let problem = move || {
        let connection = session.connection.get();
        if is_on_server && connection != Connection::Online {
            let why = obstacle(connection, false).unwrap_or_default();
            return format!("Der Inhalt ist hier nicht gespeichert. {why}");
        }
        let cause = if is_on_server {
            "Entweder kam die Datei nicht an, sie ist beschädigt, oder dein Browser kennt das \
             Format nicht."
        } else {
            "Entweder ist die Datei beschädigt, oder dein Browser kennt das Format nicht."
        };
        format!("Das lässt sich hier nicht abspielen. {cause} Du kannst sie herunterladen.")
    };
    let length = move || match player.duration.get() {
        Some(length) => format!("Dauer {}", clock(length)),
        None => "Dauer unbekannt".to_owned(),
    };
    view! {
        <figure>
            <figcaption>{label}</figcaption>
            {element}
            {move || {
                let retry = retry.clone();
                if player.is_broken.get() {
                    view! {
                        <p role="alert" class="problem">{problem}</p>
                        {is_on_server
                            .then(|| {
                                view! {
                                    <button type="button" class="button" on:click=retry>
                                        "Noch einmal versuchen"
                                    </button>
                                }
                            })}
                    }
                        .into_any()
                } else {
                    view! { <span class="soft">{length}</span> }.into_any()
                }
            }}
        </figure>
    }
}

/// Zum Beispiel „1:05“.
fn clock(seconds: f64) -> String {
    duration((seconds.round() * 1000.0) as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_rounded_to_whole_seconds() {
        for (seconds, text) in [
            (0.0, "0:00"),
            (0.4, "0:00"),
            (3.98, "0:04"),
            (4.02, "0:04"),
            (65.0, "1:05"),
        ] {
            assert_eq!(clock(seconds), text);
        }
    }
}
