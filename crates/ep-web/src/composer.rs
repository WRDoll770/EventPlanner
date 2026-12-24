//! Das Eingabefeld im Chat: Text, Dateien und Sprachnachrichten.

use std::{convert::Infallible, ops::Range, time::Duration};

use ep_core::{Attachment, ChatError, ChatMessage, ChatTarget, FileContent, FileName};
use ep_web_store::{OutgoingFile, OutgoingMessage, StoreError, new_id};
use leptos::{ev, html, prelude::*, task::spawn_local};
use web_sys::FileList;

use crate::{
    attachment_view::LocalFile,
    browser::has_touch_keyboard,
    emoji::EMOJIS,
    media::duration,
    recorder::{LONGEST_SECONDS, Recorder},
    state::{AppState, app_state, on},
    text_format::{Edited, Format, insert},
};

/// So oft sieht die Seite nach, wie lange eine Aufnahme schon läuft.
const TICK: Duration = Duration::from_millis(200);

/// Dateien, die mit der nächsten Nachricht weggehen.
#[derive(Clone, Copy)]
pub struct Picked {
    state: AppState,
    chat: ChatTarget,
    problem: RwSignal<Option<String>>,
}

impl Picked {
    /// Beginnt mit dem, was in diesem Chat noch nicht abgeschickt war.
    pub fn new(state: AppState, chat: ChatTarget) -> Self {
        Self {
            state,
            chat,
            problem: RwSignal::new(None),
        }
    }

    pub fn add(self, list: &FileList) {
        self.problem.set(None);
        for index in 0..list.length() {
            let Some(file) = list.get(index) else {
                continue;
            };
            match FileName::new(&file.name()) {
                Ok(name) => self.add_one(OutgoingFile {
                    name,
                    voice: None,
                    data: file.into(),
                }),
                Err(error) => self
                    .problem
                    .set(Some(format!("„{}“ geht nicht. {error}", file.name()))),
            }
        }
    }

    fn files(self) -> Vec<OutgoingFile> {
        self.state.chat.draft_files(self.chat)
    }

    fn change(self, change: impl FnOnce(&mut Vec<OutgoingFile>)) {
        self.state.chat.change_draft_files(self.chat, change);
    }

    fn add_one(self, file: OutgoingFile) {
        if untrack(|| self.files()).len() < ChatMessage::MAX_ATTACHMENTS {
            self.change(|files| files.push(file));
        } else {
            self.problem
                .set(Some(ChatError::TooManyAttachments.to_string()));
        }
    }
}

#[component]
pub fn Composer(chat: ChatTarget, picked: Picked) -> impl IntoView {
    let state = app_state();
    let text = RwSignal::new(state.chat.draft(chat));
    let problem = picked.problem;
    let is_sending = RwSignal::new(false);
    let recording = Recording::new(picked);
    let editor = Editor {
        area: NodeRef::new(),
        text,
    };
    let shows_formats = RwSignal::new(!has_touch_keyboard());
    let shows_emojis = RwSignal::new(false);
    on_cleanup(move || {
        if let Some(text) = text.try_get_untracked() {
            state.chat.keep_draft(chat, text);
        }
    });
    let send = move || {
        if is_sending.get_untracked() {
            return;
        }
        is_sending.set(true);
        problem.set(None);
        spawn_local(async move {
            // Wer während der Aufnahme sendet, meint sie mit.
            recording.finish().await;
            let Some(written) = text.try_get_untracked() else {
                return;
            };
            let attached = untrack(|| picked.files());
            let result = submit(state, chat, &written, &attached).await;
            is_sending.try_set(false);
            match result {
                // Was inzwischen dazukam, ist eine neue Nachricht.
                Ok(()) => {
                    text.try_update(|text| {
                        if *text == written {
                            text.clear();
                        }
                    });
                    picked.change(|files| files.retain(|file| !attached.contains(file)));
                }
                Err(error) => {
                    problem.try_set(Some(error));
                }
            }
        });
    };
    let on_key = move |event: ev::KeyboardEvent| {
        let format = match event.key().to_lowercase().as_str() {
            "b" => Some(Format::Bold),
            "i" => Some(Format::Italic),
            _ => None,
        };
        let is_command = (event.ctrl_key() || event.meta_key()) && !event.alt_key();
        if let Some(format) = format.filter(|_| is_command) {
            event.prevent_default();
            editor.edit(|text, selection| format.apply(text, selection));
            return;
        }
        // Am Handy fehlt die Umschalttaste für eine neue Zeile.
        let is_plain = !event.shift_key() && !event.is_composing();
        if event.key() == "Enter" && is_plain && !has_touch_keyboard() {
            event.prevent_default();
            send();
        }
    };
    let on_paste = move |event: ev::ClipboardEvent| {
        let Some(data) = event.clipboard_data() else {
            return;
        };
        // Office legt zum Text auch ein Bild davon ab. Gemeint ist dann der Text.
        let has_text = data
            .get_data("text/plain")
            .is_ok_and(|text| !text.is_empty());
        if let Some(files) = data.files().filter(|files| files.length() > 0 && !has_text) {
            event.prevent_default();
            picked.add(&files);
        }
    };
    let on_submit = move |event: ev::SubmitEvent| {
        event.prevent_default();
        send();
    };
    let list = move || {
        let files = picked.files().into_iter().enumerate();
        let rows: Vec<_> = files
            .map(|(index, file)| {
                let label = format!("Entfernen: {}", file.name.as_str());
                let remove = move |_| {
                    picked.change(|files| {
                        files.remove(index);
                    });
                };
                view! {
                    <li>
                        <LocalFile file />
                        <button type="button" class="button small" aria-label=label on:click=remove>
                            "Entfernen"
                        </button>
                    </li>
                }
            })
            .collect();
        (!rows.is_empty()).then(|| view! { <ul class="picked" aria-label="Angehängt">{rows}</ul> })
    };
    view! {
        <form class="composer" novalidate on:submit=on_submit>
            {list}
            <div class="composer-box">
                <textarea
                    aria-label="Nachricht"
                    node_ref=editor.area
                    placeholder="Nachricht"
                    rows="1"
                    bind:value=text
                    on:keydown=on_key
                    on:paste=on_paste
                ></textarea>
                <div class="composer-bar">
                    <Show when=move || shows_formats.get()>
                        <FormatButtons editor />
                    </Show>
                    <button
                        type="button"
                        class="icon-button"
                        aria-label="Formatierung"
                        title="Formatierung"
                        aria-expanded=move || shows_formats.get().to_string()
                        on:click=move |_| shows_formats.update(|shown| *shown = !*shown)
                    >
                        "Aa"
                    </button>
                    <PickButton picked />
                    <button
                        type="button"
                        class="icon-button"
                        aria-label="Emojis"
                        title="Emojis"
                        aria-expanded=move || shows_emojis.get().to_string()
                        on:click=move |_| shows_emojis.update(|shown| *shown = !*shown)
                    >
                        <Icon paths=[
                            "M12 3.5 A8.5 8.5 0 1 1 12 20.5 A8.5 8.5 0 1 1 12 3.5 Z",
                            "M8 14 A4.6 4.6 0 0 0 16 14",
                            "M9 9.5 V9.6",
                            "M15 9.5 V9.6",
                        ] />
                    </button>
                    <Show when=move || shows_emojis.get()>
                        <EmojiList editor />
                    </Show>
                    <RecordButton recording />
                    <button
                        type="submit"
                        class="icon-button send"
                        aria-label="Senden"
                        title="Senden"
                        disabled=is_sending
                    >
                        <Icon paths=["M4 4 L21 12 L4 20 L7 12 Z", "M7 12 H13"] />
                    </button>
                </div>
            </div>
            <RecordingRow recording />
            <p role="alert" class="problem">{problem}</p>
        </form>
    }
}

/// Speichert die Nachricht. Mit Dateien geht sie erst weg, wenn diese beim Server
/// sind.
async fn submit(
    state: AppState,
    chat: ChatTarget,
    text: &str,
    files: &[OutgoingFile],
) -> Result<(), String> {
    let not_sent = |error: StoreError| format!("Nicht gesendet. {error}");
    // Die Prüfsummen fehlen noch, alles andere lässt sich schon prüfen.
    let attachments: Vec<_> = files
        .iter()
        .map(|file| Attachment {
            name: file.name.clone(),
            content: FileContent {
                hash: [0; 32],
                size: file.data.size() as u64,
            },
            voice: file.voice,
        })
        .collect();
    let action =
        ChatMessage::create(chat, text, &attachments).map_err(|error| error.to_string())?;
    let id = new_id().map_err(not_sent)?;
    if files.is_empty() {
        let object = ChatMessage::object(id);
        let plan = |_: &_| Ok::<_, Infallible>(on(object, vec![action.clone()]));
        let Ok(()) = state.write(plan).await.map_err(not_sent)?;
    } else {
        let message = OutgoingMessage {
            id,
            target: chat,
            text: text.trim().to_owned(),
            files: files.to_vec(),
            is_entered: false,
        };
        state.outgoing.add(&message).await.map_err(not_sent)?;
        state.request_protection();
    }
    Ok(())
}

/// Das Textfeld und was darin steht.
#[derive(Clone, Copy)]
struct Editor {
    area: NodeRef<html::Textarea>,
    text: RwSignal<String>,
}

impl Editor {
    /// Ändert den Text rund um die Markierung. Danach lässt sich gleich weitertippen.
    fn edit(self, change: impl FnOnce(&str, Range<u32>) -> Edited) {
        let Some(area) = self.area.get_untracked() else {
            return;
        };
        let place = |place: Result<Option<u32>, _>| place.ok().flatten().unwrap_or(u32::MAX);
        let selection = place(area.selection_start())..place(area.selection_end());
        let Edited { text, selection } = change(&area.value(), selection);
        // Erst der Text, sonst springt die Schreibmarke ans Ende.
        area.set_value(&text);
        self.text.set(text);
        let _ = area.focus();
        let _ = area.set_selection_range(selection.start, selection.end);
    }
}

#[component]
fn FormatButtons(editor: Editor) -> impl IntoView {
    let button = move |format: Format, name: &'static str, icon: AnyView| {
        view! {
            <button
                type="button"
                class="icon-button"
                aria-label=name
                title=name
                on:click=move |_| editor.edit(|text, selection| format.apply(text, selection))
            >
                {icon}
            </button>
        }
    };
    view! {
        <div class="formats" role="group" aria-label="Text formatieren">
            {button(Format::Bold, "Fett", view! { <b>"B"</b> }.into_any())}
            {button(Format::Italic, "Kursiv", view! { <i>"I"</i> }.into_any())}
            {button(Format::Strikethrough, "Durchgestrichen", view! { <s>"S"</s> }.into_any())}
            {button(Format::Heading, "Überschrift", "H".into_any())}
            {button(
                Format::Link,
                "Link",
                view! {
                    <Icon paths=[
                        "M10 14 A4 4 0 0 0 15.7 14 L19 10.7 A4 4 0 0 0 13.3 5 L12 6.3",
                        "M14 10 A4 4 0 0 0 8.3 10 L5 13.3 A4 4 0 0 0 10.7 19 L12 17.7",
                    ] />
                }
                    .into_any(),
            )}
            {button(
                Format::Code,
                "Code",
                view! { <Icon paths=["M8.5 7 L3.5 12 L8.5 17", "M15.5 7 L20.5 12 L15.5 17"] /> }.into_any(),
            )}
            {button(
                Format::Quote,
                "Zitat",
                view! { <Icon paths=["M5 5 V19", "M10 8 H20", "M10 12 H20", "M10 16 H16"] /> }.into_any(),
            )}
            {button(
                Format::Bullets,
                "Liste",
                view! {
                    <Icon paths=["M9 6 H20", "M9 12 H20", "M9 18 H20", "M4.5 6 V6.1", "M4.5 12 V12.1", "M4.5 18 V18.1"] />
                }
                    .into_any(),
            )}
            {button(
                Format::Numbers,
                "Nummerierte Liste",
                view! {
                    <Icon paths=[
                        "M10 6 H20",
                        "M10 12 H20",
                        "M10 18 H20",
                        "M4 4.5 L5.5 3.8 V8.5",
                        "M3.8 15.8 A1.4 1.4 0 0 1 6.4 16.6 L3.8 20 H6.6",
                    ] />
                }
                    .into_any(),
            )}
        </div>
    }
}

#[component]
fn EmojiList(editor: Editor) -> impl IntoView {
    let groups: Vec<_> = EMOJIS
        .iter()
        .map(|(title, emojis)| {
            let buttons: Vec<_> = emojis
                .iter()
                .map(|(emoji, name)| {
                    let add =
                        move |_| editor.edit(|text, selection| insert(text, selection, emoji));
                    view! {
                        <button type="button" aria-label=*name title=*name on:click=add>
                            {*emoji}
                        </button>
                    }
                })
                .collect();
            view! {
                <div role="group" aria-label=*title>
                    <p class="soft">{*title}</p>
                    {buttons}
                </div>
            }
        })
        .collect();
    view! { <div class="emojis">{groups}</div> }
}

/// Ein Symbol aus Linien. Was es bedeutet, sagt der Knopf drum herum.
#[component]
fn Icon<const N: usize>(paths: [&'static str; N]) -> impl IntoView {
    let paths = paths.map(|path| view! { <path d=path /> });
    view! {
        <svg class="icon" viewBox="0 0 24 24" aria-hidden="true">{paths.into_iter().collect::<Vec<_>>()}</svg>
    }
}

/// Die Büroklammer. Am Rechner öffnet sie gleich die Dateiauswahl, am Handy lässt
/// sie zuerst zwischen Kamera, Fotos und Dateien wählen.
#[component]
fn PickButton(picked: Picked) -> impl IntoView {
    let is_open = RwSignal::new(false);
    let [camera, photos, files] = std::array::from_fn(|_| NodeRef::<html::Input>::new());
    let is_touch = has_touch_keyboard();
    let pick = move |input: NodeRef<html::Input>| {
        is_open.set(false);
        if let Some(input) = input.get_untracked() {
            input.click();
        }
    };
    let on_click = move |_| {
        if is_touch {
            is_open.update(|is_open| *is_open = !*is_open);
        } else {
            pick(files);
        }
    };
    let expanded = move || is_touch.then(|| is_open.get().to_string());
    view! {
        <button
            type="button"
            class="icon-button"
            aria-label="Datei anhängen"
            title="Datei anhängen"
            aria-expanded=expanded
            on:click=on_click
        >
            <Icon paths=["M20 11 L11.5 19.5 A5 5 0 0 1 4.5 12.5 L13 4 A3.4 3.4 0 0 1 17.8 8.8 L9.6 17 A1.7 1.7 0 0 1 7.2 14.6 L14.5 7.3"] />
        </button>
        <Show when=move || is_open.get()>
            <div class="pick-menu">
                <button type="button" class="button" on:click=move |_| pick(camera)>"Foto aufnehmen"</button>
                <button type="button" class="button" on:click=move |_| pick(photos)>"Foto auswählen"</button>
                <button type="button" class="button" on:click=move |_| pick(files)>"Datei auswählen"</button>
            </div>
        </Show>
        {is_touch
            .then(|| {
                view! {
                    <FileInput picked input=camera is_photo=true is_camera=true />
                    <FileInput picked input=photos is_photo=true />
                }
            })}
        <FileInput picked input=files />
    }
}

#[component]
fn FileInput(
    picked: Picked,
    input: NodeRef<html::Input>,
    #[prop(optional)] is_photo: bool,
    /// Öffnet gleich die Kamera.
    #[prop(optional)]
    is_camera: bool,
) -> impl IntoView {
    let on_change = move |_| {
        if let Some(input) = input.get_untracked() {
            if let Some(files) = input.files() {
                picked.add(&files);
            }
            // Sonst meldet der Browser dieselbe Datei kein zweites Mal.
            input.set_value("");
        }
    };
    view! {
        <input
            type="file"
            hidden
            node_ref=input
            multiple=!is_camera
            accept=is_photo.then_some("image/*")
            capture=is_camera.then_some("environment")
            on:change=on_change
        />
    }
}

/// Eine Aufnahme mit dem Mikrofon.
#[derive(Clone, Copy)]
struct Recording {
    recorder: StoredValue<Option<Recorder>, LocalStorage>,
    /// Wie viele Sekunden sie schon läuft.
    seconds: RwSignal<Option<u32>>,
    is_starting: RwSignal<bool>,
    picked: Picked,
}

impl Recording {
    fn new(picked: Picked) -> Self {
        let recorder = StoredValue::new_local(None::<Recorder>);
        // Wer den Chat verlässt, findet die Aufnahme beim nächsten Mal dort wieder.
        on_cleanup(move || {
            if let Some(running) = recorder.try_update_value(Option::take).flatten() {
                spawn_local(async move {
                    if let Some(file) = running.finish().await {
                        picked.change(|files| files.push(file));
                    }
                });
            }
        });
        let recording = Self {
            recorder,
            seconds: RwSignal::new(None),
            is_starting: RwSignal::new(false),
            picked,
        };
        let timer = set_interval_with_handle(move || recording.tick(), TICK);
        on_cleanup(move || {
            if let Ok(timer) = timer {
                timer.clear();
            }
        });
        recording
    }

    fn tick(self) {
        let millis = self
            .recorder
            .try_with_value(|recorder| recorder.as_ref().map(Recorder::millis));
        let Some(Some(millis)) = millis else {
            return;
        };
        let seconds = millis / 1000;
        if self.seconds.get_untracked() != Some(seconds) {
            self.seconds.set(Some(seconds));
        }
        if seconds >= LONGEST_SECONDS {
            spawn_local(self.finish());
        }
    }

    fn start(self) {
        if self.is_starting.get_untracked() {
            return;
        }
        self.is_starting.set(true);
        self.picked.problem.set(None);
        spawn_local(async move {
            let started = Recorder::start().await;
            // Ist der Chat inzwischen zu, geht das Mikrofon hier gleich wieder aus.
            if self.is_starting.try_set(false).is_some() {
                return;
            }
            match started {
                Ok(recorder) => {
                    self.recorder.set_value(Some(recorder));
                    self.seconds.set(Some(0));
                }
                Err(problem) => self.picked.problem.set(Some(problem.text().to_owned())),
            }
        });
    }

    fn cancel(self) {
        self.recorder.set_value(None);
        self.seconds.set(None);
    }

    /// Hängt die Aufnahme an, falls eine läuft.
    async fn finish(self) {
        let Some(recorder) = self.recorder.try_update_value(Option::take).flatten() else {
            return;
        };
        self.seconds.set(None);
        match recorder.finish().await {
            // Auch wenn es damit zu viele werden: Neu aufnehmen kann man sie nicht. Das
            // Senden sagt dann, dass etwas wegmuss.
            Some(file) => self.picked.change(|files| files.push(file)),
            None => {
                // Der Chat kann inzwischen zu sein.
                let problem = "Die Aufnahme ist leer.".to_owned();
                self.picked.problem.try_set(Some(problem));
            }
        }
    }
}

/// Das Mikrofon.
#[component]
fn RecordButton(recording: Recording) -> impl IntoView {
    let is_running = Memo::new(move |_| recording.seconds.get().is_some());
    view! {
        <button
            type="button"
            class="icon-button"
            aria-label="Sprachnachricht aufnehmen"
            title="Sprachnachricht aufnehmen"
            disabled=move || recording.is_starting.get() || is_running.get()
            on:click=move |_| recording.start()
        >
            <Icon paths=[
                "M12 3 A3 3 0 0 1 15 6 V11 A3 3 0 0 1 9 11 V6 A3 3 0 0 1 12 3 Z",
                "M5.5 11 A6.5 6.5 0 0 0 18.5 11",
                "M12 17.5 V21",
            ] />
        </button>
    }
}

/// Nur zu sehen, solange eine Aufnahme läuft.
#[component]
fn RecordingRow(recording: Recording) -> impl IntoView {
    let is_running = Memo::new(move |_| recording.seconds.get().is_some());
    let time = move || duration(recording.seconds.get().unwrap_or_default() * 1000);
    view! {
        <Show when=move || is_running.get()>
            <div class="recording">
                <p><b role="status">"Aufnahme läuft"</b> " " {time}</p>
                <button type="button" class="button" on:click=move |_| spawn_local(recording.finish())>
                    "Aufnahme beenden"
                </button>
                <button type="button" class="button" on:click=move |_| recording.cancel()>"Abbrechen"</button>
            </div>
        </Show>
    }
}
