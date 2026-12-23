//! Nimmt Sprachnachrichten mit dem Mikrofon auf.

use std::{cell::RefCell, rc::Rc};

use ep_core::FileName;
use ep_web_store::{OutgoingFile, is_desktop_app};
use js_sys::{Array, Date, Promise, Reflect};
use leptos::prelude::window;
use wasm_bindgen::{JsCast, JsValue, closure::Closure};
use wasm_bindgen_futures::JsFuture;
use web_sys::{
    Blob, BlobEvent, BlobPropertyBag, DomException, MediaRecorder, MediaRecorderOptions,
    MediaStream, MediaStreamConstraints, MediaStreamTrack,
};

/// Länger wird keine Aufnahme.
pub const LONGEST_SECONDS: u32 = 10 * 60;
/// Für Sprache reicht das gut. Zehn Minuten sind damit etwa 2,4 MB groß.
const BITS_PER_SECOND: u32 = 32_000;
/// Das Beste zuerst: AAC spielt jeder Browser ab, auch auf älteren iPhones.
const FORMATS: [(&str, &str, &str); 3] = [
    ("audio/mp4;codecs=mp4a.40.2", "audio/mp4", "m4a"),
    ("audio/webm;codecs=opus", "audio/webm", "webm"),
    ("audio/ogg;codecs=opus", "audio/ogg", "ogg"),
];

/// Warum keine Aufnahme möglich ist, als ganzer Satz.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MicProblem {
    NeedsHttps,
    Unsupported,
    Denied,
    NoMicrophone,
}

impl MicProblem {
    pub fn text(self) -> &'static str {
        match self {
            Self::NeedsHttps => "Das Mikrofon erlaubt der Browser nur über HTTPS.",
            Self::Unsupported => {
                "Aufnehmen geht hier nicht. Nimm dafür die Website in einem Browser."
            }
            Self::Denied if is_desktop_app() => {
                "Das Mikrofon ist für die App gesperrt. Erlaube es in den Einstellungen des \
                 Systems, oder nimm die Website in einem Browser."
            }
            Self::Denied => {
                "Das Mikrofon ist für den Event Planner gesperrt. Erlaube es in den Einstellungen \
                 des Browsers für diese Seite."
            }
            Self::NoMicrophone => "Hier ist kein Mikrofon zu finden, oder es ist belegt.",
        }
    }
}

/// Eine laufende Aufnahme. Verschwindet sie, ist das Mikrofon aus.
pub struct Recorder {
    recorder: MediaRecorder,
    stream: MediaStream,
    parts: Rc<RefCell<Vec<Blob>>>,
    _on_part: Closure<dyn FnMut(BlobEvent)>,
    started: f64,
    media_type: &'static str,
    extension: &'static str,
}

impl Recorder {
    pub async fn start() -> Result<Self, MicProblem> {
        let unsupported = |_: JsValue| MicProblem::Unsupported;
        let has = |object: &JsValue, name: &str| {
            Reflect::get(object, &name.into()).is_ok_and(|value| !value.is_undefined())
        };
        if !has(&window().navigator(), "mediaDevices") || !has(&window(), "MediaRecorder") {
            let is_open = !is_desktop_app() && !window().is_secure_context();
            return Err(if is_open {
                MicProblem::NeedsHttps
            } else {
                MicProblem::Unsupported
            });
        }
        let format = FORMATS
            .into_iter()
            .find(|(format, ..)| MediaRecorder::is_type_supported(format));
        let (format, media_type, extension) = format.ok_or(MicProblem::Unsupported)?;

        let constraints = MediaStreamConstraints::new();
        constraints.set_audio(&true.into());
        let devices = window().navigator().media_devices().map_err(unsupported)?;
        let stream = devices
            .get_user_media_with_constraints(&constraints)
            .map_err(unsupported)?;
        let stream = JsFuture::from(stream).await.map_err(|error| {
            let error = error.dyn_ref::<DomException>().map(DomException::name);
            match error.as_deref() {
                Some("NotAllowedError" | "SecurityError") => MicProblem::Denied,
                _ => MicProblem::NoMicrophone,
            }
        })?;
        let stream: MediaStream = stream.unchecked_into();
        let options = MediaRecorderOptions::new();
        options.set_mime_type(format);
        options.set_audio_bits_per_second(BITS_PER_SECOND);
        let started =
            MediaRecorder::new_with_media_stream_and_media_recorder_options(&stream, &options)
                .and_then(|recorder| {
                    // In Stücken, damit ein Fehler am Ende nicht alles kostet.
                    recorder.start_with_time_slice(1000).map(|()| recorder)
                });
        let recorder = match started {
            Ok(recorder) => recorder,
            Err(_) => {
                stop(&stream);
                return Err(MicProblem::Unsupported);
            }
        };
        let parts = Rc::new(RefCell::new(Vec::new()));
        let on_part = {
            let parts = Rc::clone(&parts);
            Closure::<dyn FnMut(BlobEvent)>::new(move |event: BlobEvent| {
                if let Some(part) = event.data().filter(|part| part.size() > 0.0) {
                    parts.borrow_mut().push(part);
                }
            })
        };
        recorder.set_ondataavailable(Some(on_part.as_ref().unchecked_ref()));
        Ok(Self {
            recorder,
            stream,
            parts,
            _on_part: on_part,
            started: Date::now(),
            media_type,
            extension,
        })
    }

    /// Wie lange sie schon läuft.
    pub fn millis(&self) -> u32 {
        (Date::now() - self.started).max(0.0) as u32
    }

    /// Beendet die Aufnahme. `None`, wenn nichts zu hören wäre.
    pub async fn finish(self) -> Option<OutgoingFile> {
        let millis = self.millis().max(1);
        let stopped = Promise::new(&mut |resolve, _| self.recorder.set_onstop(Some(&resolve)));
        // Hat jemand das Mikrofon abgezogen, ist die Aufnahme schon zu Ende.
        if self.recorder.stop().is_ok() {
            let _ = JsFuture::from(stopped).await;
        }
        let parts: Array = self.parts.borrow().iter().map(JsValue::from).collect();
        let options = BlobPropertyBag::new();
        options.set_type(self.media_type);
        let data = Blob::new_with_blob_sequence_and_options(&parts, &options).ok()?;
        let name = FileName::new(&format!("Sprachnachricht.{}", self.extension)).ok()?;
        (data.size() > 0.0).then_some(OutgoingFile {
            name,
            voice: Some(millis),
            data,
        })
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.recorder.set_ondataavailable(None);
        stop(&self.stream);
    }
}

/// Schaltet das Mikrofon aus. Danach zeigt auch der Browser keine Aufnahme mehr.
fn stop(stream: &MediaStream) {
    for track in stream.get_tracks().iter() {
        track.unchecked_into::<MediaStreamTrack>().stop();
    }
}
