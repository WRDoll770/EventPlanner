//! Verbindung zum Viewer in `model-viewer/`. Den Plan in 3D zeigt `dmx/space.rs`.

use ep_web_store::Start;
use js_sys::{ArrayBuffer, Function, Object, Promise, Reflect};
use leptos::prelude::*;
use wasm_bindgen::{JsCast, JsValue, closure::Closure};
use wasm_bindgen_futures::JsFuture;
use web_sys::{HtmlElement, HtmlMetaElement, HtmlScriptElement};

/// So heißt der Viewer im Fenster, siehe `model-viewer/build.mjs`.
const GLOBAL: &str = "modelViewer";

/// Ein geöffneter Viewer. Er belegt viel Speicher, bis man ihn schließt.
pub struct Viewer {
    dispose: Function,
    _on_start: Closure<dyn FnMut(JsValue)>,
}

impl Viewer {
    /// Zeigt das Modell in `host`. `on_start` bekommt jeden neuen Startpunkt.
    pub async fn open(
        host: &HtmlElement,
        data: &ArrayBuffer,
        start: Option<&Start>,
        mut on_start: impl FnMut(Start) + 'static,
    ) -> Result<Self, JsValue> {
        let mount: Function = Reflect::get(&library().await?, &"mountViewer".into())?.dyn_into()?;
        let on_start = Closure::<dyn FnMut(JsValue)>::new(move |value: JsValue| {
            if let Some(start) = read_start(&value) {
                on_start(start);
            }
        });
        let options = Object::new();
        Reflect::set(&options, &"data".into(), data)?;
        Reflect::set(&options, &"onStart".into(), on_start.as_ref())?;
        if let Some(start) = start {
            Reflect::set(&options, &"start".into(), &write_start(start)?)?;
        }
        let dispose = mount.call2(&JsValue::UNDEFINED, host, &options)?;
        Ok(Self {
            dispose: dispose.dyn_into()?,
            _on_start: on_start,
        })
    }
}

impl Drop for Viewer {
    fn drop(&mut self) {
        // Beim Schließen lässt sich nichts mehr retten. Den Fehler zeigt die Konsole.
        if let Err(error) = self.dispose.call0(&JsValue::UNDEFINED) {
            leptos::logging::error!("{error:?}");
        }
    }
}

/// Lädt den Viewer beim ersten Mal. Die meisten Besuche brauchen ihn nicht.
pub async fn library() -> Result<JsValue, JsValue> {
    let window = window();
    let loaded = Reflect::get(&window, &GLOBAL.into())?;
    if !loaded.is_undefined() {
        return Ok(loaded);
    }
    let address = document()
        .query_selector("meta[name=model-viewer]")?
        .ok_or("Der Name des Viewers fehlt in index.html")?
        .unchecked_into::<HtmlMetaElement>()
        .content();
    let script: HtmlScriptElement = document().create_element("script")?.unchecked_into();
    script.set_src(&address);
    let done = Promise::new(&mut |resolve, reject| {
        script.set_onload(Some(&resolve));
        script.set_onerror(Some(&reject));
    });
    document()
        .head()
        .ok_or("Die Seite hat keinen Kopf")?
        .append_child(&script)?;
    let result = JsFuture::from(done).await;
    script.remove();
    result?;
    Reflect::get(&window, &GLOBAL.into())
}

fn read_start(value: &JsValue) -> Option<Start> {
    let get = |name: &str| Reflect::get(value, &name.into()).ok();
    let number = |name| get(name)?.as_f64().filter(|number| number.is_finite());
    Some(Start {
        x: number("x")?,
        y: number("y")?,
        z: number("z")?,
        yaw: number("yaw")?,
        pitch: number("pitch")?,
        mode: get("mode")?.as_string()?,
    })
}

fn write_start(start: &Start) -> Result<JsValue, JsValue> {
    let object = Object::new();
    for (name, value) in [
        ("x", start.x),
        ("y", start.y),
        ("z", start.z),
        ("yaw", start.yaw),
        ("pitch", start.pitch),
    ] {
        Reflect::set(&object, &name.into(), &value.into())?;
    }
    Reflect::set(&object, &"mode".into(), &start.mode.as_str().into())?;
    Ok(object.into())
}
