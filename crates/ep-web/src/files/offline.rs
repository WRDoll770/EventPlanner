//! „Offline behalten“ in der Desktop-App: Dateien und Ordner, die auch ohne Verbindung
//! aufgehen. Laden, Prüfen und Löschen macht die App. Hier steht, was die Person davon
//! sieht.

use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use ep_core::{FileNode, Id, NodeKind, ObjectRef, Permission, ProjectFiles};
use ep_web_store::app::{self, OfflineFile, OfflineFiles, OfflineState};
use ep_web_store::is_desktop_app;
use leptos::{prelude::*, task::spawn_local};

use super::{FileDialog, read, shown_name};
use crate::{
    browser::sleep,
    dialog::DialogFrame,
    format::{count, file_size},
    rights::may_in,
    session::{Connection, Session, use_session},
    state::{Dialog, app_state},
};

/// Beim Laden käme sonst zu viel auf einmal.
const PAUSE: Duration = Duration::from_millis(200);
/// So lange wartet die Seite, wenn die App gerade nichts sagen kann.
const RETRY: Duration = Duration::from_secs(5);

/// Was die App zuletzt gemeldet hat. Im Browser bleibt das leer.
#[derive(Clone, Copy)]
pub struct OfflineCopies(RwSignal<Reported>);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Reported {
    marked: BTreeSet<ObjectRef>,
    files: BTreeMap<ObjectRef, OfflineFile>,
    used: u64,
}

impl From<OfflineFiles> for Reported {
    fn from(files: OfflineFiles) -> Self {
        let OfflineFiles {
            marked,
            files,
            used,
            ..
        } = files;
        let read = |text: &str| text.parse::<Id>().ok();
        let marked = marked.iter().filter_map(|(project, object)| {
            Some(ObjectRef {
                project: read(project)?,
                object: read(object)?,
            })
        });
        let files = files.into_iter();
        Self {
            marked: marked.collect(),
            files: files
                .filter_map(|file| Some((file.object()?, file)))
                .collect(),
            used,
        }
    }
}

impl OfflineCopies {
    pub fn new() -> Self {
        Self(RwSignal::default())
    }

    /// Hält den Stand aktuell, solange dieses Konto angemeldet ist.
    pub fn watch(self) {
        spawn_local(async move {
            let mut seen = 0;
            loop {
                match app::offline_files(seen).await {
                    Ok(files) => {
                        seen = files.version;
                        self.0.set(files.into());
                        sleep(PAUSE).await;
                    }
                    // Nach einem Wechsel des Servers fängt die App neu an.
                    Err(_) => {
                        seen = 0;
                        sleep(RETRY).await;
                    }
                }
            }
        });
    }

    /// Liegt hier irgendetwas, das beim Abmelden verschwindet?
    pub fn has_any(self) -> bool {
        self.0.with(|reported| reported.used > 0)
    }

    fn is_marked(self, object: ObjectRef) -> bool {
        self.0.with(|reported| reported.marked.contains(&object))
    }

    fn file(self, object: ObjectRef) -> Option<OfflineFile> {
        self.0.with(|reported| reported.files.get(&object).cloned())
    }
}

/// Die Kopie, die gerade anstelle des Servers aufgeht. `None`, solange er erreichbar
/// ist, denn dann kommt alles von dort.
pub fn copy_in_use(object: ObjectRef) -> Memo<Option<OfflineFile>> {
    let (state, session) = (app_state(), use_session());
    Memo::new(move |_| {
        let is_online = session.connection.get() == Connection::Online;
        let copy = state.offline.file(object).filter(|file| file.has_copy);
        copy.filter(|_| !is_online)
    })
}

/// Nur die Desktop-App kann Dateien verlässlich behalten, und nur für ein Konto.
fn is_offered(session: Session) -> bool {
    is_desktop_app() && session.account_id().is_some()
}

/// Wegen welches Ordners darüber bleibt dieser Eintrag ohnehin hier?
fn kept_with(files: &ProjectFiles, marked: impl Fn(ObjectRef) -> bool, id: Id) -> Option<FileNode> {
    let up = std::iter::successors(files.tree.parent_of(id), |id| files.tree.parent_of(*id));
    let mut above = up.filter_map(|id| files.nodes.get(&id));
    above.find(|folder| marked(folder.object)).cloned()
}

/// Alle Dateien in einem Ordner, auch in den Ordnern darin. Bei einer Datei nur sie.
fn files_within(files: &ProjectFiles, top: Id) -> Vec<&FileNode> {
    let nodes = files.nodes.iter();
    nodes
        .filter(|(id, node)| {
            matches!(node.kind, NodeKind::File(_)) && files.tree.is_within(**id, top)
        })
        .map(|(_, node)| node)
        .collect()
}

/// Was die Zeile einer behaltenen Datei dazu sagt.
fn file_text(file: &OfflineFile, can_load: bool) -> String {
    let start = if file.has_copy {
        "Ältere Fassung offline verfügbar"
    } else {
        "Noch nicht offline verfügbar"
    };
    match &file.state {
        OfflineState::Current => "Offline verfügbar".to_owned(),
        OfflineState::Loading(loaded) => {
            let (loaded, size) = (file_size(*loaded), file_size(file.size));
            format!("{start}. Lädt {loaded} von {size}.")
        }
        OfflineState::Failed(reason) => format!("{start}. {reason}"),
        OfflineState::Waiting if can_load => format!("{start}. Wartet."),
        OfflineState::Waiting => {
            format!("{start}. Geht weiter, sobald die Verbindung zum Server steht.")
        }
    }
}

/// Was die Zeile eines Ordners dazu sagt. `inside` sind alle Dateien darin, die offline
/// bleiben sollen, `is_whole` gilt, wenn das auch für neue gilt.
fn folder_text(inside: &[OfflineFile], is_whole: bool) -> Option<String> {
    let current = inside
        .iter()
        .filter(|file| file.state == OfflineState::Current);
    let (current, all) = (current.count(), inside.len());
    Some(match (is_whole, all) {
        (false, 0) => return None,
        (true, 0) => "Offline verfügbar, sobald etwas darin liegt".to_owned(),
        (true, _) if current == all => "Offline verfügbar".to_owned(),
        (false, _) if current == all => {
            format!(
                "{} darin offline verfügbar",
                count(all as i64, "Datei", "Dateien")
            )
        }
        _ => format!("Offline verfügbar: {current} von {all} Dateien"),
    })
}

/// Der Stand unter dem Namen einer Datei oder eines Ordners. Leer, wenn nichts davon
/// hier bleiben soll.
#[component]
pub fn OfflineText(node: FileNode, files: Memo<ProjectFiles>) -> impl IntoView {
    let (state, session) = (app_state(), use_session());
    let object = node.object;
    let is_folder = node.kind == NodeKind::Folder;
    let has_failed = Memo::new(move |_| {
        let file = state.offline.file(object);
        file.is_some_and(|file| matches!(file.state, OfflineState::Failed(_)))
    });
    let text = Memo::new(move |_| {
        if !is_folder {
            let can_load = session.connection.get() == Connection::Online
                || session.loads_from_pc(object.project);
            return state
                .offline
                .file(object)
                .map(|file| file_text(&file, can_load));
        }
        let files = files.read();
        let is_marked = |object| state.offline.is_marked(object);
        let is_whole = is_marked(object) || kept_with(&files, is_marked, object.object).is_some();
        let inside = files_within(&files, object.object).into_iter();
        let inside: Vec<_> = inside
            .filter_map(|node| state.offline.file(node.object))
            .collect();
        folder_text(&inside, is_whole)
    });
    view! { <span class:problem=has_failed>{text}</span> }
}

/// Öffnet das Fenster dazu. Wer nicht herunterladen darf, sieht den Knopf nur, um
/// wieder aufzuhören.
#[component]
pub fn OfflineButton(node: FileNode, name: String) -> impl IntoView {
    let (state, session) = (app_state(), use_session());
    let object = node.object;
    let may_download = may_in(object.project, Permission::DownloadFiles);
    let label = format!("Offline: {name}");
    let is_shown =
        move || is_offered(session) && (may_download.get() || state.offline.is_marked(object));
    view! {
        <Show when=is_shown>
            <button
                type="button"
                class="button"
                aria-label=label.clone()
                on:click={
                    let node = node.clone();
                    move |_| {
                        let dialog = FileDialog::KeepOffline(node.clone());
                        state.dialog.set(Some(Dialog::Files(object.project, dialog)));
                    }
                }
            >
                "Offline"
            </button>
        </Show>
    }
}

/// Was für die ganze Seite gilt.
#[component]
pub fn OfflineSummary(project: Id) -> impl IntoView {
    let (state, session) = (app_state(), use_session());
    let used = Memo::new(move |_| state.offline.0.with(|reported| reported.used));
    let can_open_some = Memo::new(move |_| {
        session.connection.get() != Connection::Online
            && state.offline.0.with(|reported| {
                let mut files = reported.files.iter();
                files.any(|(file, copy)| file.project == project && copy.has_copy)
            })
    });
    view! {
        <Show when=move || { used.get() > 0 }>
            <p class="soft">
                {move || {
                    can_open_some.get().then_some("Was offline verfügbar ist, geht trotzdem auf. ")
                }}
                {move || {
                    format!(
                        "Deine Offline-Dateien aus allen Projekten brauchen auf diesem Rechner {}.",
                        file_size(used.get()),
                    )
                }}
            </p>
        </Show>
    }
}

/// Erklärt das Behalten, bevor die Person es einschaltet, und schaltet es wieder aus.
#[component]
pub fn KeepOfflineDialog(node: FileNode) -> impl IntoView {
    let state = app_state();
    let object = node.object;
    let ObjectRef {
        project,
        object: id,
    } = object;
    let is_folder = node.kind == NodeKind::Folder;
    let files = Memo::new(move |_| read(state, project));
    let is_marked = Memo::new(move |_| state.offline.is_marked(object));
    let above = Memo::new(move |_| {
        kept_with(&files.read(), |object| state.offline.is_marked(object), id)
            .map(|folder| shown_name(&folder))
    });
    let amount = move || {
        let files = files.read();
        let inside = files_within(&files, id);
        let size = inside.iter().map(|node| super::content_size(node)).sum();
        let size = file_size(size);
        if is_folder {
            let number = count(inside.len() as i64, "Datei", "Dateien");
            format!("Ordner, {number}, zusammen {size}")
        } else {
            size
        }
    };
    let is_saving = RwSignal::new(false);
    let problem = RwSignal::new(None::<String>);
    let close = move || state.dialog.set(None);
    let set = move |keep| {
        is_saving.set(true);
        problem.set(None);
        spawn_local(async move {
            match app::keep_offline(object, keep).await {
                Ok(()) => close(),
                Err(error) => {
                    problem.try_set(Some(error.to_string()));
                    is_saving.try_set(false);
                }
            }
        });
    };
    let explanation = move || {
        if let Some(folder) = above.get() {
            let what = if is_folder { "Der Ordner" } else { "Die Datei" };
            return view! {
                <p>
                    {format!(
                        "{what} bleibt offline verfügbar, weil das für den ganzen Ordner \
                         „{folder}“ gilt. Dort kannst du es ändern.",
                    )}
                </p>
            }
            .into_any();
        }
        if is_marked.get() {
            let text = if is_folder {
                "Dieser Ordner bleibt offline verfügbar. Hörst du damit auf, löscht die App die \
                 Kopien sofort von diesem Rechner. Auf dem Server bleibt alles, wie es ist."
            } else {
                "Diese Datei bleibt offline verfügbar. Hörst du damit auf, löscht die App die \
                 Kopie sofort von diesem Rechner. Auf dem Server bleibt alles, wie es ist."
            };
            return view! { <p>{text}</p> }.into_any();
        }
        let (what, caution) = if is_folder {
            (
                "Die App speichert alles aus diesem Ordner auf diesem Rechner. So kannst du es \
                 auch ohne Verbindung öffnen. Was neu dazukommt oder sich ändert, holt sie von \
                 selbst, solange die Verbindung steht.",
                "Verlierst du den Zugriff oder löscht jemand etwas, bleibt es hier lesbar, bis \
                 dieser Rechner das nächste Mal Verbindung zum Server hat. Erst dann löscht die \
                 App die Kopie.",
            )
        } else {
            (
                "Die App speichert diese Datei auf diesem Rechner. So kannst du sie auch ohne \
                 Verbindung öffnen. Ändert sie jemand, holt die App die neue Fassung von selbst, \
                 solange die Verbindung steht.",
                "Verlierst du den Zugriff oder löscht jemand die Datei, bleibt sie hier lesbar, \
                 bis dieser Rechner das nächste Mal Verbindung zum Server hat. Erst dann löscht \
                 die App die Kopie.",
            )
        };
        view! {
            <p>{what}</p>
            <p class="warning">{caution}</p>
            <p class="soft">"Beim Abmelden löscht die App die Kopien ebenfalls."</p>
        }
        .into_any()
    };
    let can_change = move || above.read().is_none();
    view! {
        <DialogFrame title="Offline behalten" on_close=move |()| close()>
            <p class="file-name">
                <b>{shown_name(&node)}</b>
                <br />
                <span class="soft">{amount}</span>
            </p>
            {explanation}
            <p role="alert" class="problem">{problem}</p>
            <div class="actions">
                <button type="button" class="button" on:click=move |_| close()>
                    {move || {
                        if can_change() && !is_marked.get() { "Abbrechen" } else { "Schließen" }
                    }}
                </button>
                <Show when=can_change>
                    <button
                        type="button"
                        class="button"
                        class:primary=move || !is_marked.get()
                        disabled=is_saving
                        on:click=move |_| set(!is_marked.get_untracked())
                    >
                        {move || {
                            if is_marked.get() { "Nicht mehr behalten" } else { "Offline behalten" }
                        }}
                    </button>
                </Show>
            </div>
        </DialogFrame>
    }
}

/// Steht unter dem Inhalt, wenn gerade nicht die geltende Fassung zu sehen ist.
pub const OLDER_VERSION: &str = "Das ist eine ältere Fassung. Die neue kommt, sobald die \
                                 Verbindung zum Server steht.";

/// Zeigt die Kopie einen früheren Stand?
pub fn is_older(copy: Option<&OfflineFile>) -> bool {
    copy.is_some_and(|file| file.state != OfflineState::Current)
}

#[cfg(test)]
mod tests {
    use ep_core::{Change, FileContent, FileName, History, WallTime};

    use super::*;

    const GALA: Id = Id::from_u128(10);
    const LIGHT: Id = Id::from_u128(20);
    const PLANS: Id = Id::from_u128(21);
    const PLAN: Id = Id::from_u128(30);
    const SHOW: Id = Id::from_u128(31);

    /// Licht/Pläne/Plan.pdf und daneben Show.txt.
    fn example() -> ProjectFiles {
        let name = |text| FileName::new(text).unwrap();
        let content = FileContent {
            hash: [1; 32],
            size: 5,
        };
        let all = [
            (LIGHT, FileNode::create_folder(&name("Licht"), None)),
            (PLANS, FileNode::create_folder(&name("Pläne"), Some(LIGHT))),
            (
                PLAN,
                FileNode::create_file(&name("Plan.pdf"), Some(PLANS), content),
            ),
            (
                SHOW,
                FileNode::create_file(&name("Show.txt"), None, content),
            ),
        ];
        let mut history = History::default();
        for (id, actions) in all {
            for action in actions {
                let change = Id::from_u128(100 + history.iter().count() as u128);
                let now = WallTime::from_unix_millis(1);
                let object = FileNode::object(GALA, id);
                let content = history
                    .next_change(change, now, GALA, GALA, object, action)
                    .unwrap();
                history.insert(Change {
                    content,
                    signature: None,
                });
            }
        }
        ProjectFiles::from_history(&history, GALA)
    }

    fn file(has_copy: bool, state: OfflineState) -> OfflineFile {
        OfflineFile {
            project: GALA.to_string(),
            entry: PLAN.to_string(),
            size: 5_000_000,
            has_copy,
            state,
        }
    }

    #[test]
    fn folder_above_keeps_everything_inside() {
        let files = example();
        let by = |marked: Id, id| {
            let is_marked = |object: ObjectRef| object.object == marked;
            kept_with(&files, is_marked, id).map(|folder| folder.name)
        };
        assert_eq!(by(LIGHT, PLAN).as_deref(), Some("Licht"));
        assert_eq!(by(PLANS, PLAN).as_deref(), Some("Pläne"));
        assert_eq!(by(LIGHT, SHOW), None);
        // Der Eintrag selbst zählt nicht, denn dafür gibt es den Knopf.
        assert_eq!(by(LIGHT, LIGHT), None);
        assert_eq!(by(PLAN, PLAN), None);
    }

    #[test]
    fn files_of_a_folder_include_those_in_folders_inside() {
        let files = example();
        let names = |top| -> Vec<&str> {
            let within = files_within(&files, top).into_iter();
            within.map(|node| node.name.as_str()).collect()
        };
        assert_eq!(names(LIGHT), ["Plan.pdf"]);
        assert_eq!(names(SHOW), ["Show.txt"]);
    }

    #[test]
    fn row_never_calls_an_old_or_partial_file_current() {
        let text = |has_copy, state| file_text(&file(has_copy, state), true);
        assert_eq!(text(true, OfflineState::Current), "Offline verfügbar");
        assert_eq!(
            text(false, OfflineState::Loading(1_500_000)),
            "Noch nicht offline verfügbar. Lädt 1,5 MB von 5,0 MB."
        );
        assert_eq!(
            text(true, OfflineState::Failed("Kein Platz.".to_owned())),
            "Ältere Fassung offline verfügbar. Kein Platz."
        );
        let waiting = file(true, OfflineState::Waiting);
        assert!(file_text(&waiting, false).contains("sobald die Verbindung"));
        assert!(!file_text(&waiting, true).contains("Verbindung"));
        assert!(is_older(Some(&waiting)));
        assert!(!is_older(Some(&file(true, OfflineState::Current))));
        assert!(!is_older(None));
    }

    #[test]
    fn folder_counts_only_complete_files() {
        let current = file(true, OfflineState::Current);
        let waiting = file(true, OfflineState::Waiting);
        assert_eq!(folder_text(&[], false), None);
        let text = |inside: &[OfflineFile], is_whole| folder_text(inside, is_whole).unwrap();
        assert!(text(&[], true).contains("sobald etwas darin liegt"));
        let one = [current.clone()];
        assert_eq!(text(&one, true), "Offline verfügbar");
        assert_eq!(text(&one, false), "1 Datei darin offline verfügbar");
        let half = [current, waiting];
        assert_eq!(text(&half, true), "Offline verfügbar: 1 von 2 Dateien");
        assert_eq!(text(&half, false), "Offline verfügbar: 1 von 2 Dateien");
    }
}
