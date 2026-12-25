//! Dateien und Ordner eines Projekts.

mod access_dialog;
mod entry_dialog;
mod handed;
mod offline;
mod uploads;

use ep_core::{
    Area, Field, FileContent, FileField, FileNode, GdtfFile, History, Id, NodeKind, ObjectRef,
    Permission, Plugin, ProjectFiles,
};
use ep_web_store::{StoreError, app, is_desktop_app};
use leptos::{ev, html, prelude::*, task::spawn_local};

pub use access_dialog::AccessDialog;
pub use entry_dialog::{EntryDialog, FolderDialog};
pub use handed::{HandedList, HandedUploads};
pub use offline::{KeepOfflineDialog, OLDER_VERSION, OfflineCopies, copy_in_use, is_older};
use offline::{OfflineButton, OfflineSummary, OfflineText};
use uploads::{Goal, Status, Upload};
pub use uploads::{Uploads, done_word};

use crate::{
    api::files::{file_url, plugin_version_url},
    browser::here,
    file_view::{ViewButton, can_be_shown},
    format::{count, file_size},
    labels::{person_name, time_text},
    rights::{RightsHint, may_at, may_in},
    route::Route,
    session::{Connection, Session, use_session},
    state::{AppState, Data, Dialog, app_state},
    thumbnail::{FileThumbnail, Thumbnails},
};

/// Fenster dieser Seite.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileDialog {
    CreateFolder(Option<Id>),
    /// Umbenennen, verschieben oder löschen.
    Edit(FileNode),
    /// Den Inhalt zeigen.
    View(FileNode),
    /// Freigaben für Personen und Links nach außen.
    Access(FileNode),
    /// Für die Zeit ohne Verbindung auf diesem Rechner behalten.
    KeepOffline(FileNode),
}

/// Der Name zum Anzeigen. Er fehlt nur, solange erst ein Teil angekommen ist.
pub fn shown_name(node: &FileNode) -> String {
    if node.name.is_empty() {
        "Ohne Namen".to_owned()
    } else {
        node.name.clone()
    }
}

/// Alle Ordner vom obersten bis zu `folder`.
fn path_to(files: &ProjectFiles, folder: Id) -> Vec<&FileNode> {
    let up = std::iter::successors(Some(folder), |id| files.tree.parent_of(*id));
    let mut path: Vec<&FileNode> = up.filter_map(|id| files.nodes.get(&id)).collect();
    path.reverse();
    path
}

/// Warum das Hoch- und Herunterladen gerade nicht geht.
pub fn obstacle(connection: Connection, is_provisional: bool) -> Option<&'static str> {
    match connection {
        Connection::Online if is_provisional => Some(
            "Hochladen geht erst wieder, wenn Server 1 zurück ist. Herunterladen, ordnen und \
             umbenennen kannst du weiter.",
        ),
        Connection::Online => None,
        Connection::NoServer => Some(
            "Dateien liegen auf dem Server, und hier gibt es keinen. Ordner kannst du trotzdem \
             schon anlegen.",
        ),
        Connection::Connecting => Some(
            "Die Verbindung zum Server wird gerade aufgebaut. Danach gehen Ansehen, \
             Hoch- und Herunterladen.",
        ),
        Connection::Offline => Some(
            "Du bist offline. Ansehen, Hoch- und Herunterladen gehen erst wieder mit Verbindung zum \
             Server. Ordnen und umbenennen kannst du weiter.",
        ),
        Connection::Expired => {
            Some("Zum Ansehen, Hoch- und Herunterladen musst du dich neu anmelden.")
        }
        Connection::OtherServer | Connection::Failing => Some(
            "Ansehen, Hoch- und Herunterladen gehen gerade nicht, weil der Abgleich mit dem Server \
             gestört ist. Oben steht, woran es liegt.",
        ),
    }
}

/// Was gilt, solange Dateien vom temporären Server kommen.
const FROM_PC: &str = "Der Hauptserver ist gerade nicht erreichbar. Ansehen und Herunterladen \
                       gehen trotzdem, die Dateien kommen vom temporären Server.";
/// Ebenso, wenn auch neue und geänderte Dateien über ihn gehen.
const OVER_PC: &str = "Der Hauptserver ist gerade nicht erreichbar. Hinzufügen, Ansehen und \
                       Herunterladen gehen trotzdem über den temporären Server. Der Hauptserver \
                       bekommt Neues von diesem Rechner, sobald er zurück ist.";

/// Lassen sich gerade Dateien hinzufügen? Ohne Verbindung warten sie auf dem Gerät. Ganz
/// ohne Server geht es nur in der Desktop-App, denn ein Browser kann sie nicht verlässlich
/// behalten.
fn can_add(session: Session) -> bool {
    session.connection.get() != Connection::NoServer || session.keeps_files()
}

/// Was beim Hoch- und Herunterladen gerade zu beachten ist. `obstacle` sagt, warum es
/// gar nicht geht.
pub fn transfer_hint(
    session: Session,
    obstacle: fn(Connection, bool) -> Option<&'static str>,
) -> Option<String> {
    session.limit_hint().or_else(|| {
        let provisional = session.is_provisional.get();
        obstacle(session.connection.get(), provisional).map(str::to_owned)
    })
}

#[component]
pub fn FilesPage(project: Id, folder: Option<Id>) -> impl IntoView {
    let state = app_state();
    let session = use_session();
    let files = Memo::new(move |_| read(state, project));
    Thumbnails::provide();
    provide_context(VersionChoice {
        input: NodeRef::new(),
        node: StoredValue::new(None),
    });
    let (may_read, may_write) = (
        may_in(project, Permission::ReadFiles),
        may_in(project, Permission::WriteFiles),
    );
    let exists = Memo::new(move |_| {
        folder.is_none_or(|id| {
            let files = files.read();
            let node = files.nodes.get(&id);
            node.is_some_and(|node| node.kind == NodeKind::Folder)
        })
    });
    let add = move |chosen: Vec<web_sys::File>| {
        let files = files.read_untracked();
        state
            .uploads
            .add(state, session, &files, project, folder, chosen);
    };
    // Das Konto und damit auch das wechselt nur durch Neuladen.
    let keeps_files = untrack(|| session.keeps_files());
    let (add_label, empty_text) = if keeps_files {
        (
            "Dateien hinzufügen",
            "Füg Dateien hinzu oder leg einen Ordner an, zum Beispiel für Licht oder Ton.",
        )
    } else {
        (
            "Dateien hochladen",
            "Lade Dateien hoch oder leg einen Ordner an, zum Beispiel für Licht oder Ton.",
        )
    };
    let on_drop = move |event: ev::DragEvent| {
        let Some(list) = event.data_transfer().and_then(|data| data.files()) else {
            return;
        };
        if list.length() > 0 {
            event.prevent_default();
            if untrack(|| can_add(session) && may_write.get()) {
                add(to_vec(&list));
            }
        }
    };
    let entries = Memo::new(move |_| -> Vec<FileNode> {
        let files = files.read();
        files.in_folder(folder).into_iter().cloned().collect()
    });
    let is_empty = Memo::new(move |_| entries.read().is_empty());
    view! {
        <section
            aria-label="Dateien"
            // Ohne das öffnete der Browser die Datei anstelle der Seite.
            on:dragover=|event| event.prevent_default()
            on:drop=on_drop
        >
            <VersionInput />
            <Show when=move || exists.get() fallback=move || view! { <MissingFolder project /> }>
                <div class="head">
                    {move || view! { <Path project files=files.get() folder /> }}
                    <Show when=move || may_write.get()>
                        <Picker
                            label=add_label
                            is_disabled=Signal::derive(move || !can_add(session))
                            on_files=add
                        />
                        <button
                            type="button"
                            class="button"
                            on:click=move |_| {
                                let dialog = FileDialog::CreateFolder(folder);
                                state.dialog.set(Some(Dialog::Files(project, dialog)));
                            }
                        >
                            "Neuer Ordner"
                        </button>
                    </Show>
                </div>
                <RightsHint area=Area::Files project />
                <DownloadHint project=Some(project) read=Permission::ReadFiles />
                <p role="status" class="soft">
                    {move || {
                        if keeps_files {
                            Some("Deine Dateien liegen nur auf diesem Rechner.".to_owned())
                        } else if session.sends_to_pc(project, 0) {
                            Some(OVER_PC.to_owned())
                        } else if session.loads_from_pc(project) {
                            Some(FROM_PC.to_owned())
                        } else {
                            transfer_hint(session, obstacle)
                        }
                    }}
                    {move || {
                        (!keeps_files && may_write.get() && can_add(session) && !session.can_send(0)
                            && !session.sends_to_pc(project, 0))
                            .then_some(
                                " Neue Dateien kannst du schon hinzufügen. Sie warten auf diesem Gerät und gehen dann von selbst hoch.",
                            )
                    }}
                </p>
                <OfflineSummary project />
                <UploadList project=Some(project) files />
                <HandedList project=Some(project) />
                <Show
                    when=move || !is_empty.get()
                    fallback=move || {
                        // Ohne das Recht zu lesen steht das schon oben.
                        view! {
                            <Show when=move || may_read.get()>
                                <div class="empty">
                                    <h2>"Hier liegt noch nichts"</h2>
                                    <Show when=move || may_write.get()>
                                        <p>{empty_text}</p>
                                    </Show>
                                </div>
                            </Show>
                        }
                    }
                >
                    <ul class="rows">
                        // Nur geänderte Zeilen entstehen neu. Sonst verlören bei jeder
                        // Änderung alle Knöpfe den Tastaturfokus.
                        <For each=move || entries.get() key=FileNode::clone let:node>
                            {match node.kind {
                                NodeKind::Folder => view! { <FolderRow node files /> }.into_any(),
                                NodeKind::File(content) => {
                                    view! { <FileRow node content files /> }.into_any()
                                }
                            }}
                        </For>
                    </ul>
                </Show>
            </Show>
        </section>
    }
}

fn read(state: AppState, project: Id) -> ProjectFiles {
    state.data.with(|data| match data {
        Data::Ready(snapshot) => ProjectFiles::from_history(&snapshot.current, project),
        _ => ProjectFiles::from_history(&History::default(), project),
    })
}

/// Erklärt, warum der Knopf zum Herunterladen fehlt.
#[component]
pub fn DownloadHint(
    /// `None` steht für die GDTF-Ablage und Plugins.
    project: Option<Id>,
    /// Das Recht, die Dateien hier zu sehen.
    read: Permission,
) -> impl IntoView {
    let may_read = may_at(project, read);
    let may_download = may_at(project, Permission::DownloadFiles);
    view! {
        <Show when=move || may_read.get() && !may_download.get()>
            <p class="rights-hint">
                "Zum Herunterladen fehlt dir das Recht „Dateien herunterladen“."
            </p>
        </Show>
    }
}

#[component]
fn MissingFolder(project: Id) -> impl IntoView {
    view! {
        <div class="empty">
            <h2>"Diesen Ordner gibt es nicht mehr"</h2>
            <p><a href=Route::Files(project, None).to_string()>"Zu allen Dateien"</a></p>
        </div>
    }
}

/// Wo man gerade ist. Jeder Ordner darüber ist ein Link.
#[component]
fn Path(project: Id, files: ProjectFiles, folder: Option<Id>) -> impl IntoView {
    let Some(folder) = folder else {
        return view! { <h2>"Dateien"</h2> }.into_any();
    };
    let mut path = path_to(&files, folder);
    let name = path.pop().map(shown_name).unwrap_or_default();
    let above = path
        .into_iter()
        .map(|node| {
            let route = Route::Files(project, Some(node.object.object));
            view! { <li><a href=route.to_string()>{shown_name(node)}</a></li> }
        })
        .collect_view();
    view! {
        <div class="place">
            <nav aria-label="Ordner darüber">
                <ol class="path">
                    <li><a href=Route::Files(project, None).to_string()>"Dateien"</a></li>
                    {above}
                </ol>
            </nav>
            <h2>{name}</h2>
        </div>
    }
    .into_any()
}

#[component]
fn FolderRow(node: FileNode, files: Memo<ProjectFiles>) -> impl IntoView {
    let route = Route::Files(node.object.project, Some(node.object.object));
    let folder = Some(node.object.object);
    let details = move || match files.read().in_folder(folder).len() {
        0 => "Ordner, leer".to_owned(),
        inside => format!("Ordner, {}", count(inside as i64, "Eintrag", "Einträge")),
    };
    let name = shown_name(&node);
    view! {
        <li class="row entry">
            <div class="thumbnail" aria-hidden="true">
                <svg viewBox="0 0 24 24">
                    <path d="M3 6.5A1.5 1.5 0 0 1 4.5 5h4.6l2 2.2h8.4A1.5 1.5 0 0 1 21 8.7v8.8a1.5 1.5 0 0 1-1.5 1.5h-15A1.5 1.5 0 0 1 3 17.5z" />
                </svg>
            </div>
            <a class="row-text" href=route.to_string()>
                <b>{name.clone()}</b>
                <span>{details}</span>
                <OfflineText node=node.clone() files />
            </a>
            <div class="row-actions">
                <OfflineButton node=node.clone() name=name.clone() />
                <AccessButton node=node.clone() name=name.clone() />
                <EditButton node name />
            </div>
        </li>
    }
}

/// Lässt sich die geltende Fassung gerade laden? Kennt der Server sie noch nicht, lieferte
/// er die alte oder gar keine.
pub fn is_at_server(node: &FileNode) -> Memo<bool> {
    let size = content_size(node);
    is_content_at_server(node.object, FileField::Content.of_file(), size)
}

/// Lässt sich die Datei gerade öffnen, vom Server, vom temporären Server oder aus einer
/// Kopie auf diesem Rechner?
pub fn can_be_opened(node: &FileNode) -> Memo<bool> {
    let is_at_server = is_at_server(node);
    let is_at_pc = is_at_pc(node.object);
    let copy = copy_in_use(node.object);
    let session = use_session();
    Memo::new(move |_| {
        session.keeps_files() || is_at_server.get() || is_at_pc.get() || copy.read().is_some()
    })
}

/// Kommt die geltende Fassung gerade vom temporären Server? Neues hat er erst mit einer App,
/// die auch das weitergibt.
pub fn is_at_pc(file: ObjectRef) -> Memo<bool> {
    let session = use_session();
    let is_waiting = is_field_waiting(file, FileField::Content.of_file());
    Memo::new(move |_| {
        session.loads_from_pc(file.project)
            && (!is_waiting.get() || session.loads_new_from_pc(file.project))
    })
}

/// Lässt sich eine Datei aus der GDTF-Ablage gerade laden, vom Server oder als neue vom
/// temporären Server?
pub fn can_load_gdtf(content: FileContent) -> Memo<bool> {
    let (object, field) = (GdtfFile::object(content), GdtfFile::field());
    let is_at_server = is_content_at_server(object, field.clone(), content.size);
    let is_at_pc = is_new_in_library(object, field);
    Memo::new(move |_| is_at_server.get() || is_at_pc.get())
}

/// Ebenso für Dateien oder Bilder von Plugins, die in diesem Feld stehen.
pub fn can_load_plugin(plugin: Id, field: Field) -> Memo<bool> {
    let object = Plugin::object(plugin);
    let is_at_server = is_field_at_server(object, field.clone());
    let is_at_pc = is_new_in_library(object, field);
    Memo::new(move |_| is_at_server.get() || is_at_pc.get())
}

/// Kam dieses Feld einer GDTF-Datei oder eines Plugins seit dem Ausfall dazu? Älteres hat
/// der temporäre Server nicht.
fn is_new_in_library(object: ObjectRef, field: Field) -> Memo<bool> {
    let session = use_session();
    let is_waiting = is_field_waiting(object, field);
    Memo::new(move |_| {
        session.has_libraries_at_pc()
            && session.connection.get() != Connection::Online
            && is_waiting.get()
    })
}

/// Ebenso für eine Datei dieser Größe, deren Prüfsumme in diesem Feld steht.
pub fn is_content_at_server(object: ObjectRef, field: Field, size: u64) -> Memo<bool> {
    let session = use_session();
    let is_waiting = is_field_waiting(object, field);
    Memo::new(move |_| session.can_load(size) && !is_waiting.get())
}

fn content_size(node: &FileNode) -> u64 {
    match node.kind {
        NodeKind::File(Some(content)) => content.size,
        _ => 0,
    }
}

/// Kennt der Server die Datei oder den Ordner? Den Namen bekommt beides beim Anlegen.
fn is_known_to_server(node: &FileNode) -> Memo<bool> {
    let field = match node.kind {
        NodeKind::Folder => FileField::Name.of_folder(),
        NodeKind::File(_) => None,
    };
    is_field_at_server(node.object, field.unwrap_or(FileField::Name.of_file()))
}

/// Ist der Server ohne Umweg erreichbar und kennt er den geltenden Wert dieses Feldes?
pub fn is_field_at_server(object: ObjectRef, field: Field) -> Memo<bool> {
    let session = use_session();
    let is_waiting = is_field_waiting(object, field);
    Memo::new(move |_| session.connection.get() == Connection::Online && !is_waiting.get())
}

/// Fehlt die letzte Änderung daran noch beim Server?
fn is_field_waiting(object: ObjectRef, field: Field) -> Memo<bool> {
    let state = app_state();
    let session = use_session();
    Memo::new(move |_| {
        session.on_second.with(|on_second| {
            state.data.with(|data| {
                matches!(data, Data::Ready(snapshot)
                    if snapshot.is_field_waiting(object, &field, on_second))
            })
        })
    })
}

#[component]
fn FileRow(
    node: FileNode,
    content: Option<FileContent>,
    files: Memo<ProjectFiles>,
) -> impl IntoView {
    let state = app_state();
    let session = use_session();
    let object = node.object;
    let size = content.map_or("Größe unbekannt".to_owned(), |content| {
        file_size(content.size)
    });
    let changed = move || {
        let account = state.account.read();
        state.data.with(|data| {
            let Data::Ready(snapshot) = data else {
                return None;
            };
            let object = snapshot.current.object_state(object)?;
            let change = object.fields.get(&FileField::Content.of_file())?.current;
            let time = time_text(change.timestamp.time());
            // Ohne Server gibt es keine Namen.
            let person = person_name(&account, change.author);
            Some(format!("{time}, {person}"))
        })
    };
    let is_ready = can_be_opened(&node);
    let bytes = content_size(&node);
    let can_be_shown = can_be_shown(&node);
    let (may_write, may_download) = (
        may_in(object.project, Permission::WriteFiles),
        may_in(object.project, Permission::DownloadFiles),
    );
    let name = shown_name(&node);
    let version_name = format!("Neue Fassung: {name}");
    let choice = expect_context::<VersionChoice>();
    let for_version = StoredValue::new(node.clone());
    view! {
        <li class="row entry">
            <FileThumbnail node=node.clone() />
            <div class="row-text">
                <b>{name.clone()}</b>
                <span>{size}</span>
                <span>{changed}</span>
                <OfflineText node=node.clone() files />
                {move || {
                    if is_ready.get() {
                        return None;
                    }
                    if let Some(reason) = session.too_large(bytes) {
                        return Some(view! { <span>{reason}</span> }.into_any());
                    }
                    let what = match (can_be_shown, may_download.get()) {
                        _ if !session.can_load(bytes) => return None,
                        (true, true) => "Ansehen und Herunterladen geht",
                        (true, false) => "Ansehen geht",
                        (false, true) => "Herunterladen geht",
                        (false, false) => return None,
                    };
                    Some(
                        view! { <span>{what} ", sobald diese Fassung beim Server ist."</span> }
                            .into_any(),
                    )
                }}
            </div>
            <div class="row-actions">
                <ViewButton node=node.clone() name=name.clone() is_ready />
                <Download
                    source=DownloadSource::File(object, None)
                    name=name.clone()
                    label=name.clone()
                    is_ready
                />
                <OfflineButton node=node.clone() name=name.clone() />
                <Show when=move || may_write.get()>
                    <button
                        type="button"
                        class="button"
                        aria-label=version_name.clone()
                        disabled=move || !can_add(session)
                        on:click=move |_| choice.open(for_version.get_value())
                    >
                        "Neue Fassung"
                    </button>
                </Show>
                <AccessButton node=node.clone() name=name.clone() />
                <EditButton node name />
            </div>
        </li>
    }
}

/// Ohne Server gibt es niemanden, für den man freigeben könnte.
#[component]
fn AccessButton(node: FileNode, name: String) -> impl IntoView {
    let state = app_state();
    let session = use_session();
    let label = format!("Zugriff: {name}");
    view! {
        <Show when=move || session.connection.get() != Connection::NoServer>
            <button
                type="button"
                class="button"
                aria-label=label.clone()
                on:click={
                    let node = node.clone();
                    move |_| {
                        let dialog = FileDialog::Access(node.clone());
                        state.dialog.set(Some(Dialog::Files(node.object.project, dialog)));
                    }
                }
            >
                "Zugriff"
            </button>
        </Show>
    }
}

#[component]
fn EditButton(node: FileNode, name: String) -> impl IntoView {
    let state = app_state();
    let may_write = may_in(node.object.project, Permission::WriteFiles);
    let label = format!("Bearbeiten: {name}");
    view! {
        <Show when=move || may_write.get()>
            <button
                type="button"
                class="button"
                aria-label=label.clone()
                on:click={
                    let node = node.clone();
                    move |_| {
                        let dialog = FileDialog::Edit(node.clone());
                        state.dialog.set(Some(Dialog::Files(node.object.project, dialog)));
                    }
                }
            >
                "Bearbeiten"
            </button>
        </Show>
    }
}

/// Was es herunterzuladen gibt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DownloadSource {
    /// Eine Datei aus einem Projekt oder der GDTF-Ablage. Ohne Fassung ist es die, die
    /// gerade gilt.
    File(ObjectRef, Option<Id>),
    /// Eine Version eines Plugins, mit der Nummer einer Datei ab 0 nur diese.
    PluginVersion {
        plugin: Id,
        version: Id,
        file: Option<usize>,
    },
}

impl DownloadSource {
    /// `None`, wo die allgemeinen Rechte gelten.
    fn project(self) -> Option<Id> {
        match self {
            Self::File(file, _) => (!GdtfFile::is_in_library(file)).then_some(file.project),
            Self::PluginVersion { .. } => None,
        }
    }

    fn url(self) -> String {
        match self {
            Self::File(file, version) => file_url(file, version),
            Self::PluginVersion {
                plugin,
                version,
                file,
            } => plugin_version_url(plugin, version, file),
        }
    }

    /// Nur in der Desktop-App.
    async fn save(self, name: &str) -> Result<String, StoreError> {
        match self {
            Self::File(file, version) => app::save_file(file, version, name).await,
            Self::PluginVersion {
                plugin,
                version,
                file,
            } => app::save_plugin_version(plugin, version, file, name).await,
        }
    }
}

#[component]
pub fn Download(
    source: DownloadSource,
    /// Unter diesem Namen landet sie bei den Downloads.
    name: String,
    /// Was ein Vorleseprogramm dazu sagt.
    label: String,
    #[prop(into)] is_ready: Signal<bool>,
) -> impl IntoView {
    let state = app_state();
    let label = format!("Herunterladen: {label}");
    let may_download = may_at(source.project(), Permission::DownloadFiles);
    let is_saving = RwSignal::new(false);
    let save = {
        let name = name.clone();
        move |_| {
            let name = name.clone();
            is_saving.set(true);
            spawn_local(async move {
                match source.save(&name).await {
                    Ok(saved) => {
                        state.notify(format!("„{saved}“ liegt jetzt bei deinen Downloads."));
                    }
                    Err(error) => state.alert.set(Some(error.to_string())),
                }
                is_saving.try_set(false);
            });
        }
    };
    move || {
        let (label, name) = (label.clone(), name.clone());
        if !may_download.get() {
            ().into_any()
        } else if is_ready.get() && !is_desktop_app() {
            view! {
                <a class="button" aria-label=label href=source.url() download=name>
                    "Herunterladen"
                </a>
            }
            .into_any()
        } else {
            view! {
                <button
                    type="button"
                    class="button"
                    aria-label=label
                    disabled=move || !is_ready.get() || is_saving.get()
                    on:click=save.clone()
                >
                    {move || if is_saving.get() { "Lädt …" } else { "Herunterladen" }}
                </button>
            }
            .into_any()
        }
    }
}

/// Die Auswahl einer neuen Fassung.
///
/// Sie gehört der Seite und nicht der Zeile. Ändert jemand die Datei, während die
/// Auswahl offen ist, entsteht die Zeile neu, und die gewählte Datei ginge mit der
/// alten verloren.
#[derive(Clone, Copy)]
struct VersionChoice {
    input: NodeRef<html::Input>,
    /// Die Datei, so wie die Person sie beim Öffnen gesehen hat.
    node: StoredValue<Option<FileNode>>,
}

impl VersionChoice {
    fn open(self, node: FileNode) {
        self.node.set_value(Some(node));
        if let Some(input) = self.input.get_untracked() {
            input.click();
        }
    }
}

#[component]
fn VersionInput() -> impl IntoView {
    let state = app_state();
    let session = use_session();
    let VersionChoice { input, node } = expect_context();
    let on_change = move |_| {
        let chosen = input
            .get_untracked()
            .and_then(|input| take_files(&input).pop());
        if let (Some(data), Some(node)) = (chosen, node.get_value()) {
            state.uploads.add_version(state, session, node, data);
        }
    };
    view! { <input node_ref=input type="file" hidden aria-label="Neue Fassung" on:change=on_change /> }
}

/// Ein Knopf, der Dateien auswählen lässt.
#[component]
pub fn Picker(
    #[prop(default = "Dateien hochladen")] label: &'static str,
    /// Welche Dateien der Browser vorschlägt. Verlassen kann man sich darauf nicht.
    #[prop(optional)]
    accept: Option<&'static str>,
    /// Gibt es daneben etwas Wichtigeres?
    #[prop(optional)]
    is_quiet: bool,
    #[prop(into)] is_disabled: Signal<bool>,
    #[prop(into)] on_files: Callback<Vec<web_sys::File>>,
) -> impl IntoView {
    let input = NodeRef::<html::Input>::new();
    let open = move |_| {
        if let Some(input) = input.get_untracked() {
            input.click();
        }
    };
    let on_change = move |_| {
        let Some(input) = input.get_untracked() else {
            return;
        };
        let chosen = take_files(&input);
        if !chosen.is_empty() {
            on_files.run(chosen);
        }
    };
    let class = if is_quiet { "button" } else { "button primary" };
    view! {
        <button type="button" class=class disabled=is_disabled on:click=open>
            {label}
        </button>
        <input
            node_ref=input
            type="file"
            hidden
            aria-label=label
            multiple
            accept=accept
            on:change=on_change
        />
    }
}

fn take_files(input: &web_sys::HtmlInputElement) -> Vec<web_sys::File> {
    let chosen = input.files().map(|list| to_vec(&list)).unwrap_or_default();
    // Sonst meldet der Browser dieselbe Datei beim nächsten Mal nicht.
    input.set_value("");
    chosen
}

fn to_vec(list: &web_sys::FileList) -> Vec<web_sys::File> {
    (0..list.length())
        .filter_map(|index| list.item(index))
        .collect()
}

/// Was in diesem Projekt oder in der GDTF-Ablage gerade hochlädt oder auf eine Antwort
/// wartet.
#[component]
pub fn UploadList(
    /// `None` steht für die Ablage.
    project: Option<Id>,
    files: Memo<ProjectFiles>,
) -> impl IntoView {
    let state = app_state();
    let own = move || -> Vec<Upload> {
        let all = state.uploads.all.read();
        let own = all
            .iter()
            .filter(|upload| upload.project == project && !upload.is_entered());
        own.cloned().collect()
    };
    view! { <Rows own=Signal::derive_local(own) files /> }
}

/// Wartende Dateien für Projekte, die es hier nicht mehr gibt. Ohne sie käme niemand
/// mehr an diese Dateien.
#[component]
pub fn LostUploads() -> impl IntoView {
    let state = app_state();
    let own = move || -> Vec<Upload> {
        if !state.data.with(|data| matches!(data, Data::Ready(_))) {
            return Vec::new();
        }
        let (all, projects) = (state.uploads.all.read(), state.projects.read());
        let is_lost = |upload: &&Upload| {
            let id = upload.project;
            !upload.is_entered()
                && id.is_some_and(|id| projects.iter().all(|project| project.id != id))
        };
        all.iter().filter(is_lost).cloned().collect()
    };
    let no_files = Memo::new(|_| ProjectFiles::from_history(&History::default(), Id::from_u128(0)));
    view! { <Rows own=Signal::derive_local(own) files=no_files /> }
}

#[component]
fn Rows(own: Signal<Vec<Upload>, LocalStorage>, files: Memo<ProjectFiles>) -> impl IntoView {
    let session = use_session();
    // Nichts davon geht gerade zum Hauptserver.
    let keeps_all = Memo::new(move |_| {
        let own = own.read();
        let mut own = own.iter();
        session.keeps_files() || own.all(|upload| session.keeps_file(upload.project, upload.size))
    });
    let title = move || {
        if keeps_all.get() {
            "Hinzufügen"
        } else {
            "Hochladen"
        }
    };
    let hint = move || {
        let own = own.read();
        if keeps_all.get() {
            "Lass die App offen, bis alles auf diesem Rechner gespeichert ist.".to_owned()
        } else if own.iter().all(Upload::is_saved) {
            format!(
                "Diese Dateien liegen {}, auch wenn du die Seite schließt. Hochgeladen wird, \
                 solange sie offen ist und die Verbindung steht.",
                here()
            )
        } else {
            "Lass die Seite offen, bis alles hochgeladen ist. Bricht es ab, wähl dieselbe Datei \
             einfach noch einmal aus. Dann geht es dort weiter, wo es aufgehört hat."
                .to_owned()
        }
    };
    view! {
        <Show when=move || !own.read().is_empty()>
            <h3 id="uploads">{title}</h3>
            <ul class="uploads" aria-labelledby="uploads">
                <For each=move || own.get() key=|upload| upload.id let:upload>
                    <UploadRow upload files />
                </For>
            </ul>
            <p class="hint">{hint}</p>
        </Show>
    }
}

/// Eine Antwort, die zu einem Zustand passt.
#[derive(Clone)]
struct Answer {
    label: &'static str,
    goal: Goal,
}

#[component]
fn UploadRow(upload: Upload, files: Memo<ProjectFiles>) -> impl IntoView {
    let state = app_state();
    let session = use_session();
    let name = upload.name.as_str().to_owned();
    let (project, size) = (upload.project, upload.size);
    let is_kept = Memo::new(move |_| session.keeps_file(project, size));
    let id = upload.id;
    let status = RwSignal::from(upload.status.clone());
    let target = {
        let goal = upload.goal.clone();
        let name = name.clone();
        move || match goal.get() {
            Goal::New(None) | Goal::Gdtf => None,
            Goal::New(Some(folder)) => {
                let files = files.read();
                files
                    .nodes
                    .get(&folder)
                    .map(|node| format!("In den Ordner „{}“", shown_name(node)))
            }
            Goal::Version(node) if node.name == name => Some("Neue Fassung".to_owned()),
            Goal::Version(node) => Some(format!("Neue Fassung von „{}“", shown_name(&node))),
        }
    };
    let text = {
        let name = name.clone();
        move || match status.get() {
            Status::Saving => format!("Wird {} gespeichert …", here()),
            Status::NameTaken(_) => format!("Hier gibt es schon eine Datei „{name}“."),
            Status::Waiting if is_kept.get() => "Wartet".to_owned(),
            Status::Waiting if session.is_provisional.get() => {
                "Geht weiter, sobald Server 1 zurück ist.".to_owned()
            }
            Status::Waiting if !session.can_load(size) => {
                session.too_large(size).unwrap_or_else(|| {
                    "Geht weiter, sobald die Verbindung zum Server steht.".to_owned()
                })
            }
            Status::Waiting => "Wartet".to_owned(),
            Status::Running(None) => "Wird vorbereitet …".to_owned(),
            Status::Running(Some(sent)) => {
                format!("{} von {}", file_size(sent), file_size(size))
            }
            Status::Paused => "Angehalten".to_owned(),
            Status::Changed(_) if is_kept.get() => {
                "Inzwischen gibt es schon eine neuere Fassung.".to_owned()
            }
            Status::Changed(_) => {
                "Inzwischen hat jemand anderes eine neue Fassung hochgeladen.".to_owned()
            }
            Status::Gone => "Die Datei wurde inzwischen gelöscht.".to_owned(),
            Status::Failed(reason) | Status::Invalid(reason) => {
                format!("Nicht {}. {reason}", done_word(is_kept.get()))
            }
            Status::AlreadyThere(title) => {
                format!("Diese Datei gibt es schon in der Ablage, bei „{title}“.")
            }
            Status::Entered(_) => "Hochgeladen".to_owned(),
        }
    };
    let is_problem = move || {
        !matches!(
            *status.read(),
            Status::Saving
                | Status::Waiting
                | Status::Running(_)
                | Status::Paused
                | Status::AlreadyThere(_)
                | Status::Entered(_)
        )
    };
    let progress = move || match *status.read() {
        Status::Running(Some(sent)) => Some(sent as f64 / (size as f64).max(1.0)),
        _ => None,
    };
    // Nur die Art, sonst entstünden die Knöpfe bei jedem Fortschritt neu.
    let answers = {
        let goal = upload.goal.clone();
        let choice = Memo::new(move |_| match status.get() {
            Status::Running(_) => Status::Running(None),
            other => other,
        });
        move || {
            let as_new = |node: Option<&FileNode>| {
                let folder = match (goal.get_untracked(), node) {
                    (Goal::New(folder), _) => folder,
                    (Goal::Gdtf, _) => None,
                    (Goal::Version(seen), node) => node.map_or(seen.folder, |node| node.folder),
                };
                Goal::New(folder)
            };
            let answer = |label, goal| Answer { label, goal };
            match choice.get() {
                Status::NameTaken(node) => vec![
                    answer("Als neue Fassung", Goal::Version(*node)),
                    answer("Beide behalten", as_new(None)),
                ],
                Status::Changed(node) => vec![
                    answer(
                        "Trotzdem als neueste Fassung",
                        Goal::Version((*node).clone()),
                    ),
                    answer("Als eigene Datei", as_new(Some(&node))),
                ],
                Status::Gone => vec![answer("Als neue Datei", as_new(None))],
                Status::Failed(_) => vec![answer("Noch einmal", goal.get_untracked())],
                Status::Paused => vec![answer("Fortsetzen", goal.get_untracked())],
                Status::Saving
                | Status::Waiting
                | Status::Running(_)
                | Status::Invalid(_)
                | Status::AlreadyThere(_)
                | Status::Entered(_) => Vec::new(),
            }
        }
    };
    let can_pause =
        Memo::new(move |_| matches!(*status.read(), Status::Waiting | Status::Running(_)));
    let upload = StoredValue::new_local(upload);
    let answer_buttons = {
        let name = name.clone();
        move || {
            answers()
                .into_iter()
                .map(|Answer { label, goal }| {
                    let resume = move |_| {
                        let upload = upload.get_value();
                        state.uploads.resume(state, session, upload, goal.clone());
                    };
                    view! {
                        <button
                            type="button"
                            class="button"
                            aria-label=format!("{label}: {name}")
                            on:click=resume
                        >
                            {label}
                        </button>
                    }
                })
                .collect_view()
        }
    };
    let pause_label = format!("Anhalten: {name}");
    // Hier gibt es nichts mehr abzubrechen.
    let is_over =
        Memo::new(move |_| matches!(*status.read(), Status::Invalid(_) | Status::AlreadyThere(_)));
    let remove = move || {
        if is_over.get() {
            "Schließen"
        } else {
            "Abbrechen"
        }
    };
    let remove_label = {
        let name = name.clone();
        move || format!("{}: {name}", remove())
    };
    view! {
        <li>
            <div class="row-text">
                <b>{name.clone()}</b>
                <span>{target}</span>
                <span class:problem=is_problem role="status">{text}</span>
                {move || progress().map(|share| view! {
                    <progress max="1" prop:value=share aria-label=format!("Hochladen: {name}")></progress>
                })}
            </div>
            <div class="row-actions">
                {answer_buttons}
                {move || can_pause.get().then(|| view! {
                    <button
                        type="button"
                        class="button"
                        aria-label=pause_label.clone()
                        on:click=move |_| state.uploads.pause(state, upload.get_value())
                    >
                        "Anhalten"
                    </button>
                })}
                <button
                    type="button"
                    class="button"
                    aria-label=remove_label
                    on:click=move |_| state.uploads.remove(state, id)
                >
                    {remove}
                </button>
            </div>
        </li>
    }
}
