use std::sync::Arc;

use ep_core::{
    ImageFormat, Permission, Plugin, PluginDetails, PluginDraft, PluginError, PluginField,
    PluginImage, UpdateError,
};
use ep_web_store::new_id;
use leptos::{ev, prelude::*, task::spawn_local};

use crate::{
    browser::{ObjectUrl, go_to},
    dialog::DialogFrame,
    files::Picker,
    form::{Field, changed_text, described, focus},
    format::count,
    plugin_list::Picture,
    rights::may,
    route::Route,
    session::{Session, use_session},
    state::{AppState, app_state, on},
    transfer::{self, PluginFileError},
};

/// Ein Bild, das noch auf diesem Gerät liegt.
#[derive(Clone)]
struct NewImage {
    image: PluginImage,
    data: web_sys::File,
    preview: Option<Arc<ObjectUrl>>,
}

/// Legt ein Plugin an oder bearbeitet die Seite von `plugin`.
#[component]
pub fn PluginDialog(plugin: Option<Plugin>) -> impl IntoView {
    let state = app_state();
    let session = use_session();
    let is_new = plugin.is_none();
    let own_id = plugin.as_ref().map(|plugin| plugin.id);
    let form = Form::new(plugin.as_ref());
    // Der Stand, den die Person gesehen hat.
    let seen = RwSignal::new(plugin);
    let new_images = StoredValue::new_local(Vec::<NewImage>::new());
    let image_problem = RwSignal::new(None::<String>);
    let errors = RwSignal::new(Vec::<PluginError>::new());
    let problem = RwSignal::new(None::<String>);
    let saving = RwSignal::new(false);
    let may_read = may(Permission::ReadPlugins);
    let close = move || state.dialog.set(None);

    let is_dirty = move |()| {
        let original = seen
            .get_untracked()
            .as_ref()
            .map_or_else(PluginDraft::default, PluginDraft::from);
        form.draft() != original
    };

    let add_images = move |chosen: Vec<web_sys::File>| {
        image_problem.set(None);
        spawn_local(async move {
            for data in chosen {
                match read_image(data).await {
                    Ok(new) => {
                        let Some(mut images) = form.images.try_get_untracked() else {
                            return;
                        };
                        if images.contains(&new.image) {
                            let error = PluginError::ImageTwice.to_string();
                            image_problem.try_set(Some(error));
                            continue;
                        }
                        images.push(new.image);
                        new_images.try_update_value(|all| all.push(new));
                        form.images.try_set(images);
                    }
                    Err(text) => {
                        image_problem.try_set(Some(text));
                    }
                }
            }
        });
    };

    let on_submit = move |event: ev::SubmitEvent| {
        event.prevent_default();
        problem.set(None);
        image_problem.set(None);
        let details = match form.draft().check() {
            Ok(details) => details,
            Err(found) => {
                let first = found.first().copied();
                errors.set(found);
                if let Some(id) = first.and_then(|error| input_id(field_of(error))) {
                    focus(id);
                }
                return;
            }
        };
        errors.set(Vec::new());
        if saving.get_untracked() {
            return;
        }
        // Was beim Server schon ist, braucht keine Verbindung.
        let images = form.images.get_untracked();
        let known = seen.with_untracked(|seen| {
            let images = seen.as_ref().map(|plugin| plugin.images.clone());
            images.unwrap_or_default()
        });
        let to_send: Vec<NewImage> = new_images.with_value(|all| {
            let is_wanted =
                |new: &&NewImage| images.contains(&new.image) && !known.contains(&new.image);
            all.iter().filter(is_wanted).cloned().collect()
        });
        if !to_send.is_empty() && !untrack(|| takes_images(session)) {
            problem.set(Some(NEEDS_SERVER.to_owned()));
            return;
        }
        saving.set(true);
        spawn_local(async move {
            let result = match send_images(session, &to_send).await {
                Ok(()) if saving.try_get_untracked().is_none() => return,
                Ok(()) => {
                    save(
                        state,
                        seen.get_untracked(),
                        details,
                        may_read.get_untracked(),
                    )
                    .await
                }
                Err(text) => Err(Problem::Text(format!("Nicht gespeichert. {text}"))),
            };
            match result {
                Ok(()) => close(),
                Err(Problem::Text(text)) => {
                    problem.try_set(Some(text));
                }
                Err(Problem::Changed(now, fields)) => {
                    if let Some(before) = seen.get_untracked() {
                        let mut draft = form.draft();
                        draft.rebase(&before, &now);
                        form.fill(&draft);
                    }
                    problem.set(Some(changed_text(
                        fields.iter().map(|field| shown_value(&now, *field)),
                    )));
                    seen.set(Some(*now));
                }
            }
            saving.try_set(false);
        });
    };

    let error_for = move |field: PluginField| {
        Signal::derive(move || {
            let errors = errors.read();
            let error = errors.iter().find(|error| field_of(**error) == field);
            error.map(PluginError::to_string)
        })
    };
    let title_error = error_for(PluginField::Title);
    let desk_error = error_for(PluginField::Desk);
    let author_error = error_for(PluginField::Author);
    let description_error = error_for(PluginField::Description);
    let images_error = error_for(PluginField::Images);

    let image_row = move |(index, image): (usize, PluginImage)| {
        let name = format!("Bild {}", index + 1);
        let preview = new_images.with_value(|all| {
            let new = all.iter().find(|new| new.image == image);
            new.and_then(|new| new.preview.clone())
        });
        let picture = match (preview, own_id) {
            (Some(preview), _) => {
                view! { <img src=preview.as_str().to_owned() alt=name.clone() /> }.into_any()
            }
            (None, Some(plugin)) => view! { <Picture plugin image alt=name.clone() /> }.into_any(),
            (None, None) => ().into_any(),
        };
        view! {
            <li>
                <div class="plugin-picture">{picture}</div>
                {if index == 0 {
                    view! { <p class="soft">"Steht in der Übersicht"</p> }.into_any()
                } else {
                    view! {
                        <button
                            type="button"
                            class="button small"
                            aria-label=format!("{name} nach vorn")
                            on:click=move |_| form.images.update(|images| {
                                let image = images.remove(index);
                                images.insert(0, image);
                            })
                        >
                            "Nach vorn"
                        </button>
                    }
                        .into_any()
                }}
                <button
                    type="button"
                    class="button small"
                    aria-label=format!("{name} entfernen")
                    on:click=move |_| form.images.update(|images| {
                        images.remove(index);
                    })
                >
                    "Entfernen"
                </button>
            </li>
        }
    };

    view! {
        <DialogFrame
            title=if is_new { "Neues Plugin" } else { "Plugin bearbeiten" }
            is_dirty
            on_close=move |()| close()
        >
            <form novalidate on:submit=on_submit>
                <Field id=TITLE label="Titel" error=title_error>
                    <input id=TITLE autocomplete="off" bind:value=form.title {..described(TITLE, title_error)} />
                </Field>
                <div class="pair">
                    <Field id=DESK label="Pult" error=desk_error>
                        <input
                            id=DESK
                            list=KNOWN_DESKS
                            placeholder="Zum Beispiel grandMA3"
                            autocomplete="off"
                            bind:value=form.desk
                            {..described(DESK, desk_error)}
                        />
                        // Der Browser filtert die Vorschläge beim Tippen selbst.
                        <datalist id=KNOWN_DESKS>
                            {move || {
                                desks(state)
                                    .into_iter()
                                    .map(|desk| view! { <option value=desk></option> })
                                    .collect_view()
                            }}
                        </datalist>
                    </Field>
                    <Field id=AUTHOR label="Autor, wenn bekannt" error=author_error>
                        <input id=AUTHOR autocomplete="off" bind:value=form.author {..described(AUTHOR, author_error)} />
                    </Field>
                </div>
                <Field id=DESCRIPTION label="Beschreibung" error=description_error>
                    <textarea id=DESCRIPTION rows="4" bind:value=form.description {..described(DESCRIPTION, description_error)}></textarea>
                </Field>
                <fieldset class="plugin-images">
                    <legend>"Bilder"</legend>
                    <ul>
                        {move || {
                            form.images.get().into_iter().enumerate().map(image_row).collect_view()
                        }}
                    </ul>
                    <p class="soft">
                        {move || {
                            if takes_images(session) {
                                "PNG, JPEG oder WebP, bis 5 MB je Bild. Ohne geht es auch."
                            } else {
                                "Bilder hinzufügen geht nur mit Verbindung zum Server."
                            }
                        }}
                    </p>
                    <Picker
                        label="Bilder hinzufügen"
                        accept="image/png,image/jpeg,image/webp"
                        is_quiet=true
                        is_disabled=Signal::derive(move || !takes_images(session))
                        on_files=add_images
                    />
                    <p role="alert" class="problem">
                        {move || image_problem.get().or_else(|| images_error.get())}
                    </p>
                </fieldset>
                {is_new
                    .then(|| {
                        view! {
                            <p class="soft">"Die Dateien lädst du danach auf der Seite des Plugins hoch."</p>
                        }
                    })}
                <p role="alert" class="problem">{problem}</p>
                <div class="actions">
                    <button type="button" class="button" on:click=move |_| close()>"Abbrechen"</button>
                    <button type="submit" class="button primary" disabled=saving>
                        {move || match (saving.get(), is_new) {
                            (true, _) => "Speichert …",
                            (false, true) => "Anlegen",
                            (false, false) => "Speichern",
                        }}
                    </button>
                </div>
            </form>
        </DialogFrame>
    }
}

const NEEDS_SERVER: &str = "Neue Bilder lassen sich nur mit Verbindung zum Server speichern. \
                            Entferne sie oder versuch es später noch einmal.";

const TITLE: &str = "plugin-title";
const DESK: &str = "plugin-desk";
const KNOWN_DESKS: &str = "plugin-known-desks";
const AUTHOR: &str = "plugin-author";
const DESCRIPTION: &str = "plugin-description";

/// Bei Bildern gibt es kein Eingabefeld für den Tastaturfokus.
fn input_id(field: PluginField) -> Option<&'static str> {
    match field {
        PluginField::Title => Some(TITLE),
        PluginField::Desk => Some(DESK),
        PluginField::Author => Some(AUTHOR),
        PluginField::Description => Some(DESCRIPTION),
        PluginField::Images => None,
    }
}

fn field_of(error: PluginError) -> PluginField {
    match error {
        PluginError::TitleMissing => PluginField::Title,
        PluginError::DeskMissing => PluginField::Desk,
        PluginError::TooLong { field, .. } => field,
        PluginError::TooManyImages | PluginError::ImageTooLarge | PluginError::ImageTwice => {
            PluginField::Images
        }
    }
}

fn shown_value(now: &Plugin, field: PluginField) -> (&'static str, String) {
    match field {
        PluginField::Title => ("Titel", now.title.clone()),
        PluginField::Desk => ("Pult", now.desk.clone()),
        PluginField::Author => ("Autor", now.author.clone()),
        PluginField::Description => ("Beschreibung", now.description.clone()),
        PluginField::Images => {
            let images = count(now.images.len() as i64, "Bild", "Bilder");
            ("Bilder", images)
        }
    }
}

/// Alle Pulte, für die es schon Plugins gibt, damit jedes überall gleich heißt.
fn desks(state: AppState) -> Vec<String> {
    let plugins = state.plugins.read();
    let mut desks: Vec<_> = plugins.iter().map(|one| one.plugin.desk.clone()).collect();
    desks.sort_by_cached_key(|desk| desk.to_lowercase());
    desks.dedup();
    desks
}

/// Prüft ein ausgewähltes Bild, bevor etwas zum Server geht.
async fn read_image(data: web_sys::File) -> Result<NewImage, String> {
    let name = data.name();
    let unreadable = |_| format!("„{name}“ lässt sich nicht lesen.");
    let size = data.size() as u64;
    let start = transfer::read(&data, 0, size.min(ImageFormat::START as u64)).await;
    let Some(format) = ImageFormat::of(&start.map_err(unreadable)?) else {
        return Err(format!(
            "„{name}“ ist kein Bild im Format PNG, JPEG oder WebP."
        ));
    };
    if size > PluginImage::MAX_BYTES {
        return Err(format!("„{name}“: {}", PluginError::ImageTooLarge));
    }
    let content = transfer::content_of(&data).await.map_err(unreadable)?;
    Ok(NewImage {
        image: PluginImage { content, format },
        preview: ObjectUrl::of(&data).ok().map(Arc::new),
        data,
    })
}

/// Nimmt der Hauptserver oder der temporäre Server gerade Bilder an?
fn takes_images(session: Session) -> bool {
    session.can_upload() || session.sends_plugins_to_pc()
}

async fn send_images(session: Session, images: &[NewImage]) -> Result<(), String> {
    for NewImage { image, data, .. } in images {
        let sent = transfer::send_for_plugin(session, data, image.content, |_| ()).await;
        sent.map_err(|error| match error {
            PluginFileError::Unreadable => {
                "Ein Bild lässt sich nicht mehr lesen. Bitte wähl es neu aus.".to_owned()
            }
            PluginFileError::Other(reason) => reason,
        })?;
    }
    Ok(())
}

/// Die Eingaben.
#[derive(Clone, Copy)]
struct Form {
    title: RwSignal<String>,
    desk: RwSignal<String>,
    author: RwSignal<String>,
    description: RwSignal<String>,
    images: RwSignal<Vec<PluginImage>>,
}

impl Form {
    fn new(plugin: Option<&Plugin>) -> Self {
        let form = Self {
            title: RwSignal::default(),
            desk: RwSignal::default(),
            author: RwSignal::default(),
            description: RwSignal::default(),
            images: RwSignal::default(),
        };
        if let Some(plugin) = plugin {
            form.fill(&plugin.into());
        }
        form
    }

    fn fill(self, draft: &PluginDraft) {
        self.title.set(draft.title.clone());
        self.desk.set(draft.desk.clone());
        self.author.set(draft.author.clone());
        self.description.set(draft.description.clone());
        self.images.set(draft.images.clone());
    }

    fn draft(self) -> PluginDraft {
        PluginDraft {
            title: self.title.get_untracked(),
            desk: self.desk.get_untracked(),
            author: self.author.get_untracked(),
            description: self.description.get_untracked(),
            images: self.images.get_untracked(),
        }
    }
}

enum Problem {
    Text(String),
    /// Der jetzige Stand und die Angaben, die sich überschneiden.
    Changed(Box<Plugin>, Vec<PluginField>),
}

async fn save(
    state: AppState,
    seen: Option<Plugin>,
    details: PluginDetails,
    // Sieht die Person danach, was sie angelegt hat?
    may_read: bool,
) -> Result<(), Problem> {
    let not_saved =
        |error: &dyn std::fmt::Display| Problem::Text(format!("Nicht gespeichert. {error}"));
    let id = match &seen {
        Some(plugin) => plugin.id,
        None => new_id().map_err(|error| not_saved(&error))?,
    };
    let object = Plugin::object(id);
    let result = state
        .write(|history| match &seen {
            None => Ok(on(object, details.create())),
            Some(before) => {
                let now = Plugin::find(history, id).map(Box::new);
                details
                    .update(before, now.as_deref())
                    .map(|actions| on(object, actions))
                    .map_err(|error| (error, now))
            }
        })
        .await
        .map_err(|error| not_saved(&error))?;
    match result {
        Ok(()) if seen.is_none() && may_read => {
            state.notify("Plugin angelegt.");
            go_to(Route::Plugin(id));
            Ok(())
        }
        Ok(()) if seen.is_none() => {
            state.notify(format!(
                "Das Plugin ist angelegt. Ansehen kannst du es ohne das Recht „{}“ nicht.",
                Permission::ReadPlugins
            ));
            Ok(())
        }
        Ok(()) => {
            state.notify("Plugin gespeichert.");
            Ok(())
        }
        Err((UpdateError::ChangedMeanwhile(fields), Some(now))) => {
            Err(Problem::Changed(now, fields))
        }
        Err(_) => Err(Problem::Text(
            "Nicht gespeichert. Das Plugin wurde inzwischen gelöscht.".to_owned(),
        )),
    }
}
