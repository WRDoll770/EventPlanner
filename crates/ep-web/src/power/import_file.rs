use js_sys::Uint8Array;
use leptos::{ev, prelude::*, task::spawn_local};
use wasm_bindgen_futures::JsFuture;

/// Was in der gewählten Datei steht.
pub struct ChosenFile<T: Send + Sync + 'static> {
    /// `None`, solange keine lesbare Datei gewählt ist.
    pub content: RwSignal<Option<T>>,
    pub error: RwSignal<Option<String>>,
    pub busy: RwSignal<bool>,
}

impl<T: Send + Sync + 'static> Clone for ChosenFile<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T: Send + Sync + 'static> Copy for ChosenFile<T> {}

impl<T: Send + Sync + 'static> Default for ChosenFile<T> {
    fn default() -> Self {
        Self {
            content: RwSignal::new(None),
            error: RwSignal::new(None),
            busy: RwSignal::new(false),
        }
    }
}

impl<T: Send + Sync + 'static> ChosenFile<T> {
    /// Liest die Datei, die im Eingabefeld von `event` gewählt wurde.
    pub fn load(
        self,
        event: &ev::Event,
        max_megabytes: u32,
        parse: impl FnOnce(&[u8]) -> Result<T, String> + 'static,
    ) {
        let input: web_sys::HtmlInputElement = event_target(event);
        self.content.set(None);
        self.error.set(None);
        let file = input.files().and_then(|files| files.get(0));
        self.busy.set(file.is_some());
        let Some(file) = file else {
            return;
        };
        spawn_local(async move {
            let result = read(&file, max_megabytes).await;
            let result = result.and_then(|bytes| parse(&bytes));
            // Inzwischen kann eine andere Datei gewählt sein.
            let chosen = input.files().and_then(|files| files.get(0));
            if chosen.as_ref() != Some(&file) {
                return;
            }
            self.busy.set(false);
            match result {
                Ok(content) => self.content.set(Some(content)),
                Err(text) => self.error.set(Some(text)),
            }
        });
    }
}

async fn read(file: &web_sys::File, max_megabytes: u32) -> Result<Vec<u8>, String> {
    if file.size() > f64::from(max_megabytes) * 1024.0 * 1024.0 {
        return Err(format!("Die Datei ist größer als {max_megabytes} MB."));
    }
    let buffer = JsFuture::from(file.array_buffer())
        .await
        .map_err(|_| "Die Datei ließ sich nicht öffnen.".to_owned())?;
    Ok(Uint8Array::new(&buffer).to_vec())
}
