//! Die Seite eines Plugins mit Bildern und allen Versionen.

use ep_core::{Action, Area, Id, Permission, Plugin, PluginField, PluginImage, PluginVersion};
use leptos::{prelude::*, task::spawn_local};

use crate::{
    dialog::DialogFrame,
    field_history::{FieldTools, has_history},
    files::{Download, DownloadHint, DownloadSource, can_load_plugin},
    format::{count, file_size},
    labels::{person_name, time_text},
    plugin_list::{Picture, PluginEntry},
    rights::{RightsHint, may},
    route::Route,
    session::{Connection, Session, use_session},
    state::{Deletion, Dialog, app_state},
};

/// Was gilt, solange neue Dateien über den temporären Server gehen.
const OVER_PC: &str = "Der Hauptserver ist gerade nicht erreichbar. Neue Versionen und Bilder \
                       gehen trotzdem über den temporären Server. Ältere gibt es erst wieder, \
                       wenn der Hauptserver zurück ist.";

/// Warum sich gerade keine neue Version hinzufügen lässt.
pub fn upload_obstacle(session: Session) -> Option<&'static str> {
    if session.sends_plugins_to_pc() {
        None
    } else {
        obstacle(session.connection.get(), session.is_provisional.get())
    }
}

/// Warum Hochladen, Herunterladen und Bilder gerade nicht gehen.
fn obstacle(connection: Connection, is_provisional: bool) -> Option<&'static str> {
    match connection {
        Connection::Online if is_provisional => {
            Some("Hochladen geht erst wieder, wenn Server 1 zurück ist. Alles andere geht weiter.")
        }
        Connection::Online => None,
        Connection::NoServer => Some(
            "Plugin-Dateien und Bilder liegen auf dem Server, und hier gibt es keinen. Melde \
             dich dafür an.",
        ),
        Connection::Connecting => Some(
            "Die Verbindung zum Server wird gerade aufgebaut. Danach gehen Hoch- und \
             Herunterladen.",
        ),
        Connection::Offline => Some(
            "Du bist offline. Hochladen, Herunterladen und Bilder gehen erst wieder mit \
             Verbindung zum Server. Die Angaben kannst du weiter ändern.",
        ),
        Connection::Expired => Some("Zum Hoch- und Herunterladen musst du dich neu anmelden."),
        Connection::OtherServer | Connection::Failing => Some(
            "Hoch- und Herunterladen gehen gerade nicht, weil der Abgleich mit dem Server \
             gestört ist. Oben steht, woran es liegt.",
        ),
    }
}

#[component]
pub fn PluginPage(id: Id) -> impl IntoView {
    let state = app_state();
    let entry = Memo::new(move |_| -> Option<PluginEntry> {
        let plugins = state.plugins.read();
        plugins.iter().find(|entry| entry.plugin.id == id).cloned()
    });
    // Getrennt, damit eine neue Version nicht auch die Bilder neu lädt.
    let plugin = Memo::new(move |_| entry.read().as_ref().map(|entry| entry.plugin.clone()));
    let versions = Memo::new(move |_| {
        let entry = entry.read();
        entry
            .as_ref()
            .map_or_else(Vec::new, |entry| entry.versions.clone())
    });
    let is_there = Memo::new(move |_| plugin.read().is_some());
    view! {
        <a class="back" href=Route::Plugins.to_string()>"Alle Plugins"</a>
        {move || plugin.get().map(|plugin| view! { <Details plugin versions /> })}
        <Show
            when=move || is_there.get()
            fallback=|| {
                document().set_title("Plugin nicht gefunden, Event Planner");
                view! {
                    <h1>"Dieses Plugin gibt es hier nicht"</h1>
                    <p>"Es wurde gelöscht oder in einem anderen Browser angelegt."</p>
                    <RightsHint area=Area::Plugins />
                }
            }
        >
            <Versions plugin versions />
        </Show>
    }
}

#[component]
fn Details(plugin: Plugin, versions: Memo<Vec<PluginVersion>>) -> impl IntoView {
    let state = app_state();
    let id = plugin.id;
    document().set_title(&format!("{}, Plugins, Event Planner", plugin.title));
    let (for_edit, for_delete) = (plugin.clone(), plugin.clone());
    let may_write = may(Permission::WritePlugins);
    let may_delete = may(Permission::DeletePlugins);
    let object = Plugin::object(id);
    let tools = move |field: PluginField| {
        view! { <dd class="field-tools"><FieldTools object field=field.to_field() /></dd> }
    };
    let title = plugin.title.clone();
    // Auch geleerte Angaben bleiben stehen, sonst käme niemand an ihren Verlauf.
    let fact = |label: &'static str, text: &str, field: PluginField| {
        let is_shown = !text.is_empty() && field != PluginField::Title;
        (is_shown || has_history(state, object, &field.to_field())).then(|| {
            let text = if text.is_empty() { "Leer" } else { text }.to_owned();
            view! { <div><dt>{label}</dt><dd class="note-text">{text}</dd>{tools(field)}</div> }
        })
    };
    let count_of_images = plugin.images.len();
    let image_text = match count_of_images {
        0 => String::new(),
        images => count(images as i64, "Bild", "Bilder"),
    };
    let images = plugin
        .images
        .iter()
        .enumerate()
        .map(|(index, image)| {
            let name = format!("Bild {} von {count_of_images}", index + 1);
            view! { <li><LargePicture plugin=id image=*image name /></li> }
        })
        .collect_view();
    view! {
        <div class="head">
            <h1>{title}</h1>
            <Show when=move || may_write.get()>
                <button class="button" on:click={
                    let plugin = for_edit.clone();
                    move |_| state.dialog.set(Some(Dialog::EditPlugin(plugin.clone())))
                }>"Bearbeiten"</button>
            </Show>
            <Show when=move || may_delete.get()>
                <button class="button danger" on:click={
                    let plugin = for_delete.clone();
                    move |_| {
                        let versions = versions.read_untracked();
                        let there = versions.iter().filter(|version| !version.is_deleted);
                        let deletion = Deletion::Plugin(plugin.clone(), there.count());
                        state.dialog.set(Some(Dialog::Delete(deletion)));
                    }
                }>"Löschen"</button>
            </Show>
        </div>
        <RightsHint area=Area::Plugins />
        {if count_of_images == 0 {
            view! { <p class="plugin-picture alone soft">"Kein Bild"</p> }.into_any()
        } else {
            view! { <ul class="plugin-gallery" aria-label="Bilder">{images}</ul> }.into_any()
        }}
        <dl class="facts">
            {fact("Titel", &plugin.title, PluginField::Title)}
            {fact("Pult", &plugin.desk, PluginField::Desk)}
            {fact("Beschreibung", &plugin.description, PluginField::Description)}
            {fact("Autor", &plugin.author, PluginField::Author)}
            {has_history(state, object, &PluginField::Images.to_field())
                .then(|| fact("Bilder", &image_text, PluginField::Images))}
        </dl>
    }
}

/// Ein Bild, das sich groß öffnen lässt.
#[component]
fn LargePicture(plugin: Id, image: PluginImage, name: String) -> impl IntoView {
    let is_open = RwSignal::new(false);
    let label = format!("{name} groß zeigen");
    let name = StoredValue::new(name);
    view! {
        <button
            type="button"
            class="plugin-picture"
            aria-label=label
            on:click=move |_| is_open.set(true)
        >
            <Picture plugin image alt=String::new() />
        </button>
        <Show when=move || is_open.get()>
            <DialogFrame title="Bild" on_close=move |()| is_open.set(false)>
                <div class="plugin-large"><Picture plugin image alt=name.get_value() /></div>
                <div class="actions">
                    <button type="button" class="button primary" on:click=move |_| is_open.set(false)>
                        "Schließen"
                    </button>
                </div>
            </DialogFrame>
        </Show>
    }
}

#[component]
fn Versions(plugin: Memo<Option<Plugin>>, versions: Memo<Vec<PluginVersion>>) -> impl IntoView {
    let state = app_state();
    let session = use_session();
    let may_write = may(Permission::WritePlugins);
    let may_download = may(Permission::DownloadFiles);
    let with_deleted = move |is_deleted: bool| {
        let versions = versions.get().into_iter();
        versions.filter(move |version| version.is_deleted == is_deleted)
    };
    let shown = Memo::new(move |_| with_deleted(false).collect::<Vec<_>>());
    let deleted = Memo::new(move |_| with_deleted(true).collect::<Vec<_>>());
    let newest = Memo::new(move |_| {
        let shown = shown.read();
        // Bei nur einer sagt der Hinweis nichts.
        shown
            .get(1)
            .and(shown.first())
            .map(|version| version.change)
    });
    let add = move |_| {
        if let Some(plugin) = plugin.get_untracked() {
            state.dialog.set(Some(Dialog::AddPluginVersion(plugin)));
        }
    };
    view! {
        <section>
            <div class="head">
                <h2>"Versionen"</h2>
                <Show when=move || may_write.get()>
                    <button
                        class="button primary"
                        disabled=move || upload_obstacle(session).is_some()
                        on:click=add
                    >
                        "Version hochladen"
                    </button>
                </Show>
            </div>
            <DownloadHint project=None read=Permission::ReadPlugins />
            <p role="status" class="soft">
                {move || {
                    if session.sends_plugins_to_pc() {
                        Some(OVER_PC)
                    } else {
                        upload_obstacle(session)
                    }
                }}
            </p>
            <Show
                when=move || !shown.read().is_empty()
                fallback=|| view! { <p class="soft">"Noch keine Version."</p> }
            >
                <Show when=move || may_download.get()>
                    <p class="unchecked">
                        "Das Plugin stammt von einem Nutzer und wurde nicht geprüft. Verwende es nur, wenn du der Quelle vertraust."
                    </p>
                </Show>
                <ul class="rows" aria-label="Versionen">
                    // Bleibt eine Version gleich, bleibt auch offen, was dort aufgeklappt ist.
                    <For
                        each=move || shown.get()
                        key=|version| version.change
                        let:version
                    >
                        <VersionRow plugin version newest />
                    </For>
                </ul>
            </Show>
            <Show when=move || !deleted.read().is_empty() && may_write.get()>
                <details>
                    <summary>
                        {move || {
                            count(
                                deleted.read().len() as i64,
                                "gelöschte Version",
                                "gelöschte Versionen",
                            )
                        }}
                    </summary>
                    <ul class="rows" aria-label="Gelöschte Versionen">
                        <For each=move || deleted.get() key=|version| version.change let:version>
                            <DeletedVersion plugin version />
                        </For>
                    </ul>
                </details>
            </Show>
        </section>
    }
}

#[component]
fn VersionRow(
    plugin: Memo<Option<Plugin>>,
    version: PluginVersion,
    /// Die neueste, wenn es noch ältere gibt.
    newest: Memo<Option<Id>>,
) -> impl IntoView {
    let state = app_state();
    let session = use_session();
    // Steht fest, solange es die Zeile gibt.
    let Some(page) = plugin.get_untracked() else {
        return ().into_any();
    };
    let (id, change) = (page.id, version.change);
    let details = version.details.clone();
    let number = details.number().as_str().to_owned();
    let (uploaded_by, added) = (version.uploaded_by, time_text(version.added.time()));
    let added = move || {
        format!(
            "{added}, {}",
            person_name(&state.account.read(), uploaded_by)
        )
    };
    let software = details.software().to_owned();
    let software = move || {
        let desk = plugin.read().as_ref().map(|plugin| plugin.desk.clone());
        format!("Für {}, Software: {software}", desk.unwrap_or_default())
    };
    let is_ready = can_load_plugin(id, version.field());
    let is_online = Memo::new(move |_| session.connection.get() == Connection::Online);
    let (may_delete, may_download) = (
        may(Permission::DeletePlugins),
        may(Permission::DownloadFiles),
    );
    let files = details.files();
    // Eine einzelne Datei braucht kein Archiv.
    let (file, download_name) = match files {
        [only] => (Some(0), only.name.clone()),
        _ => (None, page.archive_name(&details)),
    };
    let source = |file| DownloadSource::PluginVersion {
        plugin: id,
        version: change,
        file,
    };
    let size = file_size(details.size());
    let contents = if let [only] = files {
        view! { <p class="soft">{format!("{}, {size}", only.name.as_str())}</p> }.into_any()
    } else {
        let row = |(index, file): (usize, &ep_core::PluginFile)| {
            let name = file.name.as_str().to_owned();
            view! {
                <li class="row entry">
                    <span class="row-text">
                        <b>{name.clone()}</b>
                        <span>{file_size(file.content.size)}</span>
                    </span>
                    <span class="row-actions">
                        <Download
                            source=source(Some(index))
                            label=format!("{name}, Version {number}")
                            name=name.clone()
                            is_ready
                        />
                    </span>
                </li>
            }
        };
        let rows = files.iter().enumerate().map(row).collect_view();
        let count = count(files.len() as i64, "Datei", "Dateien");
        view! {
            <details>
                <summary>{format!("{count}, {size}")}</summary>
                <ul class="rows" aria-label=format!("Dateien der Version {number}")>{rows}</ul>
            </details>
        }
        .into_any()
    };
    let notes = details.notes().to_owned();
    view! {
        <li class="plugin-version">
            <div class="row entry">
                <div class="row-text">
                    <b>{format!("Version {number}")}</b>
                    <span>{software}</span>
                    <span>{added}</span>
                    <Show when=move || newest.get() == Some(change)>
                        <span class="badge calm">"Neueste Version"</span>
                    </Show>
                    <Show when=move || is_online.get() && may_download.get() && !is_ready.get()>
                        <span>"Herunterladen geht, sobald der Server die Version geprüft hat."</span>
                    </Show>
                </div>
                <div class="row-actions">
                    <Download
                        source=source(file)
                        label=format!("Version {number}")
                        name=download_name.as_str().to_owned()
                        is_ready
                    />
                    <Show when=move || may_delete.get()>
                        <button
                            type="button"
                            class="button"
                            aria-label=format!("Löschen: Version {number}")
                            on:click={
                                let version = version.clone();
                                move |_| {
                                    if let Some(plugin) = plugin.get_untracked() {
                                        let deletion = Deletion::PluginVersion(plugin, version.clone());
                                        state.dialog.set(Some(Dialog::Delete(deletion)));
                                    }
                                }
                            }
                        >
                            "Löschen"
                        </button>
                    </Show>
                </div>
            </div>
            {if notes.is_empty() {
                view! { <p class="soft">"Ohne Beschreibung der Änderungen"</p> }.into_any()
            } else {
                view! { <p class="note-text">{notes}</p> }.into_any()
            }}
            {contents}
        </li>
    }
    .into_any()
}

#[component]
fn DeletedVersion(plugin: Memo<Option<Plugin>>, version: PluginVersion) -> impl IntoView {
    let state = app_state();
    let number = version.details.number().as_str().to_owned();
    let is_saving = RwSignal::new(false);
    let label = format!("Wiederherstellen: Version {number}");
    let title = format!("Version {number}");
    let restore = move |_| {
        let Some(id) = plugin.get_untracked().map(|plugin| plugin.id) else {
            return;
        };
        let version = version.clone();
        is_saving.set(true);
        spawn_local(async move {
            let result = state
                .write(|current| {
                    // Vielleicht war jemand schneller.
                    let restores = (!version.exists(current, id)).then(|| version.restore());
                    let changes = restores.map(|action| (Plugin::object(id), action));
                    Ok::<Vec<(_, Action)>, ()>(changes.into_iter().collect())
                })
                .await;
            is_saving.try_set(false);
            match result {
                Ok(_) => {
                    let number = version.details.number().as_str();
                    state.notify(format!("Version {number} ist wiederhergestellt."));
                }
                Err(error) => {
                    let text = format!("Nicht wiederhergestellt. {error}");
                    state.alert.set(Some(text));
                }
            }
        });
    };
    view! {
        <li class="row deleted">
            <span class="row-text"><b>{title}</b></span>
            <button type="button" class="button" aria-label=label disabled=is_saving on:click=restore>
                "Wiederherstellen"
            </button>
        </li>
    }
}
