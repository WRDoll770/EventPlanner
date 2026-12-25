use ep_core::{
    AddVersionError, FileContent, FileName, Id, Plugin, PluginFile, PluginNumber,
    PluginVersionDetails, PluginVersionDraft, PluginVersionError,
};
use futures_util::future::{AbortHandle, abortable};
use leptos::{ev, prelude::*, task::spawn_local};

use crate::{
    dialog::DialogFrame,
    files::{Picker, done_word},
    form::{Field, described, focus},
    format::{count, file_size},
    plugin_page::upload_obstacle,
    session::{Session, use_session},
    state::{AppState, app_state, on},
    transfer::{self, PluginFileError},
};

/// Eine ausgewählte Datei.
#[derive(Clone)]
struct Chosen {
    name: FileName,
    data: web_sys::File,
}

/// Lädt eine neue Version von `plugin` hoch.
#[component]
pub fn PluginVersionDialog(plugin: Plugin) -> impl IntoView {
    let state = app_state();
    let session = use_session();
    let id = plugin.id;
    let (number, software, notes) = (
        RwSignal::new(String::new()),
        RwSignal::new(String::new()),
        RwSignal::new(String::new()),
    );
    let files = RwSignal::new_local(Vec::<Chosen>::new());
    let errors = RwSignal::new(Vec::<PluginVersionError>::new());
    let number_taken = RwSignal::new(false);
    let skipped = RwSignal::new(None::<String>);
    let problem = RwSignal::new(None::<String>);
    let sent = RwSignal::new(None::<u64>);
    let upload = StoredValue::new(None::<AbortHandle>);
    let close = move || state.dialog.set(None);
    on_cleanup(move || {
        if let Some(upload) = upload.try_get_value().flatten() {
            upload.abort();
        }
    });

    let is_dirty = move |()| {
        let texts = [number, software, notes];
        texts.iter().any(|text| !text.read_untracked().is_empty())
            || !files.read_untracked().is_empty()
    };
    let is_sending = Memo::new(move |_| sent.read().is_some());
    let size = move || -> u64 {
        files
            .read()
            .iter()
            .map(|file| file.data.size() as u64)
            .sum()
    };
    // Vor dem Hochladen genügen Namen und Größen, die Prüfsummen kommen danach.
    let draft = move |contents: Option<Vec<FileContent>>| PluginVersionDraft {
        number: number.get_untracked(),
        software: software.get_untracked(),
        notes: notes.get_untracked(),
        files: files
            .read_untracked()
            .iter()
            .enumerate()
            .map(|(index, file)| PluginFile {
                name: file.name.clone(),
                content: contents.as_ref().map_or(
                    FileContent {
                        hash: [0; 32],
                        size: file.data.size() as u64,
                    },
                    |contents| contents[index],
                ),
            })
            .collect(),
    };

    let add_files = move |chosen: Vec<web_sys::File>| {
        skipped.set(None);
        for data in chosen {
            match FileName::new(&data.name()) {
                Ok(name) => files.update(|files| files.push(Chosen { name, data })),
                Err(error) => skipped.set(Some(format!("„{}“ fehlt. {error}", data.name()))),
            }
        }
        // Was an den Dateien nicht stimmt, soll gleich dastehen.
        let found = draft(None).check().err().unwrap_or_default();
        errors.set(
            found
                .into_iter()
                .filter(|error| input_id(error).is_none())
                .collect(),
        );
    };

    let on_submit = move |event: ev::SubmitEvent| {
        event.prevent_default();
        if is_sending.get_untracked() {
            return;
        }
        problem.set(None);
        skipped.set(None);
        number_taken.set(false);
        let checked = draft(None).check();
        errors.set(checked.as_ref().err().cloned().unwrap_or_default());
        match checked {
            Err(found) => {
                if let Some(id) = found.first().and_then(input_id) {
                    focus(id);
                }
                return;
            }
            Ok(details) if is_taken(state, id, details.number()) => {
                number_taken.set(true);
                focus(NUMBER);
                return;
            }
            Ok(_) => {}
        }
        if let Some(text) = untrack(|| upload_obstacle(session)) {
            problem.set(Some(text.to_owned()));
            return;
        }
        sent.set(Some(0));
        let data = files
            .read_untracked()
            .iter()
            .map(|file| file.data.clone())
            .collect();
        let (work, handle) = abortable(send(session, data, move |bytes| {
            sent.try_set(Some(bytes));
        }));
        upload.set_value(Some(handle));
        spawn_local(async move {
            // Wer das Fenster schließt, bricht ab.
            let Ok(result) = work.await else { return };
            let result = match result {
                Ok(contents) => match draft(Some(contents)).check() {
                    Ok(details) => {
                        let is_kept = untrack(|| session.sends_plugins_to_pc());
                        add(state, id, details, is_kept).await
                    }
                    Err(found) => {
                        let first = found.first().map(PluginVersionError::to_string);
                        Err(first.unwrap_or_default())
                    }
                },
                Err(text) => Err(text),
            };
            match result {
                Ok(()) => close(),
                Err(text) => {
                    problem.try_set(Some(format!("Nicht hochgeladen. {text}")));
                    sent.try_set(None);
                }
            }
        });
    };

    let error_for = move |input: Option<&'static str>| {
        Signal::derive(move || {
            let errors = errors.read();
            let error = errors.iter().find(|error| input_id(error) == input);
            error.map(PluginVersionError::to_string)
        })
    };
    let invalid_number = error_for(Some(NUMBER));
    let number_error = Signal::derive(move || {
        let taken = number_taken
            .get()
            .then(|| AddVersionError::NumberTaken.to_string());
        taken.or_else(|| invalid_number.get())
    });
    let software_error = error_for(Some(SOFTWARE));
    let notes_error = error_for(Some(NOTES));
    let file_errors = move || {
        let errors = errors.read();
        let own = errors.iter().filter(|error| input_id(error).is_none());
        let texts = own.map(PluginVersionError::to_string).chain(skipped.get());
        texts
            .map(|text| view! { <p class="problem">{text}</p> })
            .collect_view()
    };

    let file_row = move |(index, file): (usize, Chosen)| {
        let name = file.name.as_str().to_owned();
        let size = file_size(file.data.size() as u64);
        let remove = move |_| {
            files.update(|files| {
                files.remove(index);
            });
            let found = draft(None).check().err().unwrap_or_default();
            // Dass jetzt keine mehr da ist, sieht man auch so.
            let is_shown = |error: &PluginVersionError| {
                input_id(error).is_none() && *error != PluginVersionError::NoFiles
            };
            errors.set(found.into_iter().filter(is_shown).collect());
        };
        view! {
            <li class="row">
                <span class="row-text"><b>{name.clone()}</b><span>{size}</span></span>
                <button
                    type="button"
                    class="button"
                    aria-label=format!("Entfernen: {name}")
                    disabled=is_sending
                    on:click=remove
                >
                    "Entfernen"
                </button>
            </li>
        }
    };

    view! {
        <DialogFrame title="Version hochladen" is_dirty on_close=move |()| close()>
            <form novalidate on:submit=on_submit>
                <p class="soft">{format!("Für „{}“", plugin.title)}</p>
                <div class="pair">
                    <Field id=NUMBER label="Versionsnummer" error=number_error>
                        <input
                            readonly=is_sending
                            id=NUMBER
                            placeholder="Zum Beispiel 1.2.0"
                            autocomplete="off"
                            {..described(NUMBER, number_error)}
                            bind:value=number
                        />
                    </Field>
                    <Field id=SOFTWARE label="Passende Software des Pults" error=software_error>
                        <input
                            readonly=is_sending
                            id=SOFTWARE
                            placeholder="Zum Beispiel 2.1 oder neuer"
                            autocomplete="off"
                            {..described(SOFTWARE, software_error)}
                            bind:value=software
                        />
                    </Field>
                </div>
                <Field id=NOTES label="Was ist neu?" error=notes_error>
                    <textarea
                        readonly=is_sending
                        id=NOTES
                        rows="3"
                        {..described(NOTES, notes_error)}
                        bind:value=notes
                    ></textarea>
                </Field>
                <fieldset class="plugin-files">
                    <legend>"Dateien"</legend>
                    <Show when=move || !files.read().is_empty()>
                        <ul class="rows" aria-label="Ausgewählte Dateien">
                            {move || {
                                files.get().into_iter().enumerate().map(file_row).collect_view()
                            }}
                        </ul>
                    </Show>
                    <Picker
                        label="Dateien auswählen"
                        is_quiet=true
                        is_disabled=is_sending
                        on_files=add_files
                    />
                    <div role="alert">{file_errors}</div>
                </fieldset>
                <p class="soft">"Hochgeladene Versionen lassen sich nicht mehr ändern."</p>
                {move || {
                    is_sending
                        .get()
                        .then(|| {
                            let done = move || sent.get().unwrap_or_default();
                            view! {
                                <div class="progress">
                                    <progress
                                        max="1"
                                        prop:value=move || done() as f64 / (size() as f64).max(1.0)
                                        aria-label="Hochladen"
                                    ></progress>
                                    <p class="soft">
                                        {move || {
                                            upload_obstacle(session)
                                                .map_or_else(
                                                    || {
                                                        let (done, all) = (file_size(done()), file_size(size()));
                                                        format!("{done} von {all}")
                                                    },
                                                    |_| {
                                                        "Unterbrochen. Sobald der Server wieder da ist, geht es hier weiter."
                                                            .to_owned()
                                                    },
                                                )
                                        }}
                                    </p>
                                </div>
                            }
                        })
                }}
                <p role="alert" class="problem">{problem}</p>
                <div class="actions">
                    <button type="button" class="button" on:click=move |_| close()>"Abbrechen"</button>
                    <button type="submit" class="button primary" disabled=is_sending>
                        {move || {
                            let files = files.read().len() as i64;
                            match (is_sending.get(), files) {
                                (true, _) => "Lädt hoch …".to_owned(),
                                (false, 0) => "Hochladen".to_owned(),
                                (false, _) => format!("{} hochladen", count(files, "Datei", "Dateien")),
                            }
                        }}
                    </button>
                </div>
            </form>
        </DialogFrame>
    }
}

const NUMBER: &str = "plugin-version-number";
const SOFTWARE: &str = "plugin-version-software";
const NOTES: &str = "plugin-version-notes";

/// `None`, wenn es an den Dateien liegt.
fn input_id(error: &PluginVersionError) -> Option<&'static str> {
    type E = PluginVersionError;
    match error {
        E::InvalidNumber => Some(NUMBER),
        E::SoftwareMissing | E::SoftwareTooLong => Some(SOFTWARE),
        E::NotesTooLong => Some(NOTES),
        E::NoFiles | E::TooManyFiles | E::TooLarge | E::NameNotAllowed(_) | E::NameTwice(_) => None,
    }
}

/// Gab es die Nummer schon, auch bei einer gelöschten Version? Groß- und
/// Kleinschreibung zählt nicht.
fn is_taken(state: AppState, plugin: Id, number: &PluginNumber) -> bool {
    let plugins = state.plugins.read_untracked();
    let entry = plugins.iter().find(|entry| entry.plugin.id == plugin);
    entry.is_some_and(|entry| {
        let mut versions = entry.versions.iter();
        versions.any(|version| {
            let known = version.details.number().as_str();
            known.eq_ignore_ascii_case(number.as_str())
        })
    })
}

/// Bringt alle Dateien zum Server oder zur App und liefert ihre Inhalte. `report` erfährt, wie viele
/// Bytes insgesamt da sind.
async fn send(
    session: Session,
    files: Vec<web_sys::File>,
    report: impl Fn(u64),
) -> Result<Vec<FileContent>, String> {
    let text = |error| match error {
        PluginFileError::Unreadable => {
            "Eine Datei lässt sich nicht mehr lesen. Bitte wähl sie neu aus.".to_owned()
        }
        PluginFileError::Other(reason) => reason,
    };
    let mut contents = Vec::new();
    let mut before = 0;
    for data in files {
        let content = transfer::content_of(&data).await;
        let content = content.map_err(|error| text(error.into()))?;
        let sent = transfer::send_for_plugin(session, &data, content, |bytes| {
            report(before + bytes);
        });
        sent.await.map_err(text)?;
        before += content.size;
        contents.push(content);
    }
    Ok(contents)
}

/// `is_kept` heißt, dass die Dateien bei der App liegen und nicht beim Hauptserver.
async fn add(
    state: AppState,
    plugin: Id,
    details: PluginVersionDetails,
    is_kept: bool,
) -> Result<(), String> {
    // Während des Hochladens kann eine Version dazugekommen sein.
    if is_taken(state, plugin, details.number()) {
        return Err(AddVersionError::NumberTaken.to_string());
    }
    let result = state
        .write(|current| {
            let action = details.add(current, plugin)?;
            Ok::<_, AddVersionError>(on(Plugin::object(plugin), vec![action]))
        })
        .await;
    match result {
        Ok(Ok(())) => {
            let number = details.number().as_str();
            state.notify(format!("Version {number} ist {}.", done_word(is_kept)));
            Ok(())
        }
        Ok(Err(error)) => Err(error.to_string()),
        Err(error) => Err(error.to_string()),
    }
}
