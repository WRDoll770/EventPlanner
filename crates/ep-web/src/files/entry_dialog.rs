//! Ordner anlegen, Dateien und Ordner umbenennen und verschieben.

use ep_core::{
    Action, FileName, FileNode, History, Id, NodeKind, ObjectRef, Project, ProjectFiles,
};
use ep_web_store::new_id;
use leptos::{ev, prelude::*, task::spawn_local};

use super::{access_dialog::MoveHint, path_to, read, shown_name};
use crate::{
    dialog::DialogFrame,
    form::{Field, described, focus},
    state::{Deletion, Dialog, app_state, on},
};

const NAME: &str = "entry-name";
const FOLDER: &str = "entry-folder";
const TOP: &str = "Oberste Ebene";

#[component]
pub fn FolderDialog(project: Id, folder: Option<Id>) -> impl IntoView {
    let state = app_state();
    let text = RwSignal::new(String::new());
    let error = RwSignal::new(None::<String>);
    let saving = RwSignal::new(false);
    let close = move || state.dialog.set(None);
    let on_submit = move |event: ev::SubmitEvent| {
        event.prevent_default();
        if saving.get_untracked() {
            return;
        }
        let Some(name) = check_name(text, error) else {
            return;
        };
        saving.set(true);
        spawn_local(async move {
            let result = match new_id() {
                Err(error) => Err(error),
                Ok(id) => {
                    state
                        .write(|history| {
                            if Project::find(history, project).is_none() {
                                return Err("Das Projekt wurde inzwischen gelöscht.");
                            }
                            let actions = FileNode::create_folder(&name, folder);
                            Ok(on(FileNode::object(project, id), actions))
                        })
                        .await
                }
            };
            saving.set(false);
            match result {
                Ok(Ok(())) => {
                    close();
                    state.notify("Ordner angelegt.");
                }
                Ok(Err(text)) => error.set(Some(text.to_owned())),
                Err(problem) => error.set(Some(format!("Nicht gespeichert. {problem}"))),
            }
        });
    };
    let is_dirty = move |()| !text.read_untracked().is_empty();
    view! {
        <DialogFrame title="Neuer Ordner" is_dirty on_close=move |()| close()>
            <form novalidate on:submit=on_submit>
                <Field id=NAME label="Name" error=error>
                    <input id=NAME bind:value=text autocomplete="off" {..described(NAME, error.into())} />
                </Field>
                <div class="actions">
                    <button type="button" class="button" on:click=move |_| close()>"Abbrechen"</button>
                    <button type="submit" class="button primary" disabled=saving>"Anlegen"</button>
                </div>
            </form>
        </DialogFrame>
    }
}

fn check_name(text: RwSignal<String>, error: RwSignal<Option<String>>) -> Option<FileName> {
    match FileName::new(&text.read_untracked()) {
        Ok(name) => {
            error.set(None);
            Some(name)
        }
        Err(problem) => {
            error.set(Some(problem.to_string()));
            focus(NAME);
            None
        }
    }
}

#[component]
pub fn EntryDialog(node: FileNode) -> impl IntoView {
    let state = app_state();
    let project = node.object.project;
    let id = node.object.object;
    let is_folder = node.kind == NodeKind::Folder;
    let files = read_untracked(project);
    let place = files.tree.parent_of(id);
    let targets = targets(&files, id);
    let text = RwSignal::new(node.name.clone());
    let folder = RwSignal::new(place);
    // Der Stand, den die Person gesehen hat.
    let seen = StoredValue::new((node.clone(), place));
    let error = RwSignal::new(None::<String>);
    let problem = RwSignal::new(None::<String>);
    let saving = RwSignal::new(false);
    let close = move || state.dialog.set(None);
    let is_dirty = move |()| {
        seen.with_value(|(node, place)| {
            text.read_untracked().trim() != node.name || folder.get_untracked() != *place
        })
    };
    let on_submit = move |event: ev::SubmitEvent| {
        event.prevent_default();
        if saving.get_untracked() {
            return;
        }
        let Some(name) = check_name(text, error) else {
            return;
        };
        saving.set(true);
        problem.set(None);
        let wanted = folder.get_untracked();
        spawn_local(async move {
            let (node, place) = seen.get_value();
            let result = state
                .write(|history| change(history, &node, place, &name, wanted))
                .await;
            saving.set(false);
            match result {
                Ok(Ok(())) => {
                    close();
                    state.notify("Gespeichert.");
                }
                Ok(Err(text)) => problem.set(Some(text)),
                Err(error) => problem.set(Some(format!("Nicht gespeichert. {error}"))),
            }
        });
    };
    let options = std::iter::once((None, TOP.to_owned()))
        .chain(targets.into_iter().map(|(id, path)| (Some(id), path)))
        .map(|(id, path)| {
            let value = id.map_or(String::new(), |id| id.to_string());
            view! { <option value=value selected=id == place>{path}</option> }
        })
        .collect_view();
    let title = if is_folder {
        "Ordner bearbeiten"
    } else {
        "Datei bearbeiten"
    };
    view! {
        <DialogFrame title is_dirty on_close=move |()| close()>
            <form novalidate on:submit=on_submit>
                <Field id=NAME label="Name" error=error>
                    <input id=NAME bind:value=text autocomplete="off" {..described(NAME, error.into())} />
                </Field>
                <Field id=FOLDER label="Liegt in" error=Signal::stored(None::<String>)>
                    <select id=FOLDER on:change=move |event| {
                        folder.set(event_target_value(&event).parse().ok());
                    }>{options}</select>
                </Field>
                <MoveHint entry=node.object place wanted=folder />
                <p role="alert" class="problem">{problem}</p>
                <div class="actions">
                    <button type="button" class="button danger" on:click=move |_| {
                        let files = read_untracked(project);
                        let deletion = Deletion::of_file(&files, node.clone());
                        state.dialog.set(Some(Dialog::Delete(deletion)));
                    }>"Löschen"</button>
                    <button type="button" class="button" on:click=move |_| close()>"Abbrechen"</button>
                    <button type="submit" class="button primary" disabled=saving>"Speichern"</button>
                </div>
            </form>
        </DialogFrame>
    }
}

fn read_untracked(project: Id) -> ProjectFiles {
    let state = app_state();
    untrack(|| read(state, project))
}

/// Alle Ordner, in die der Eintrag passt, mit ihrem Weg wie „Licht / Pläne“.
fn targets(files: &ProjectFiles, id: Id) -> Vec<(Id, String)> {
    let mut targets: Vec<(Id, String)> = files
        .nodes
        .iter()
        .filter(|(folder, node)| {
            node.kind == NodeKind::Folder && !files.tree.is_within(**folder, id)
        })
        .map(|(folder, _)| {
            let names: Vec<_> = path_to(files, *folder)
                .into_iter()
                .map(shown_name)
                .collect();
            (*folder, names.join(" / "))
        })
        .collect();
    targets.sort_by_cached_key(|(id, path)| (path.to_lowercase(), *id));
    targets
}

/// Aktionen zum Umbenennen und Verschieben. `seen` und `place` sind der Stand, den
/// die Person gesehen hat. Hat jemand anderes dieselbe Angabe geändert, wird nichts
/// überschrieben.
fn change(
    history: &History,
    seen: &FileNode,
    place: Option<Id>,
    name: &FileName,
    folder: Option<Id>,
) -> Result<Vec<(ObjectRef, Action)>, String> {
    const CHANGED: &str = "Jemand anderes hat das inzwischen geändert. Schließ das Fenster und \
                           sieh es dir noch einmal an.";
    let ObjectRef {
        project,
        object: id,
    } = seen.object;
    let files = ProjectFiles::from_history(history, project);
    let now = files.nodes.get(&id);
    if now.is_none() || Project::find(history, project).is_none() {
        return Err("Das wurde inzwischen gelöscht.".to_owned());
    }
    let mut actions = seen.rename(now, name).map_err(|_| CHANGED.to_owned())?;
    let now = files.tree.parent_of(id);
    if folder != place && folder != now {
        if now != place {
            return Err(CHANGED.to_owned());
        }
        let moved = files.move_to(id, folder);
        actions.extend(moved.map_err(|error| format!("Nicht gespeichert. {error}."))?);
    }
    Ok(on(seen.object, actions))
}

#[cfg(test)]
mod tests {
    use ep_core::{Change, Field, FileContent, Value, WallTime};

    use super::*;

    const GALA: Id = Id::from_u128(10);
    const LIGHT: Id = Id::from_u128(20);
    const PLANS: Id = Id::from_u128(21);
    const SOUND: Id = Id::from_u128(22);
    const FILE: Id = Id::from_u128(30);

    fn name(text: &str) -> FileName {
        FileName::new(text).unwrap()
    }

    fn write(history: &mut History, id: Id, actions: Vec<Action>) {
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

    /// Licht mit dem Ordner Pläne und einer Datei darin, dazu Ton.
    fn example() -> History {
        let mut history = History::default();
        let title = Action::Set {
            field: Field::new("name"),
            value: Value::Text("Gala".to_owned()),
        };
        write(&mut history, GALA, vec![title]);
        write(
            &mut history,
            LIGHT,
            FileNode::create_folder(&name("Licht"), None),
        );
        write(
            &mut history,
            PLANS,
            FileNode::create_folder(&name("Pläne"), Some(LIGHT)),
        );
        write(
            &mut history,
            SOUND,
            FileNode::create_folder(&name("Ton"), None),
        );
        let content = FileContent {
            hash: [1; 32],
            size: 5,
        };
        write(
            &mut history,
            FILE,
            FileNode::create_file(&name("Plan.pdf"), Some(PLANS), content),
        );
        history
    }

    fn node(history: &History, id: Id) -> FileNode {
        FileNode::find(history, FileNode::object(GALA, id)).unwrap()
    }

    fn apply(history: &mut History, changes: Vec<(ObjectRef, Action)>) {
        for (object, action) in changes {
            write(history, object.object, vec![action]);
        }
    }

    #[test]
    fn folder_never_offers_itself_or_what_is_inside() {
        let files = ProjectFiles::from_history(&example(), GALA);
        let paths = |id| -> Vec<String> {
            let targets = targets(&files, id);
            targets.into_iter().map(|(_, path)| path).collect()
        };
        assert_eq!(paths(FILE), ["Licht", "Licht / Pläne", "Ton"]);
        assert_eq!(paths(LIGHT), ["Ton"]);
        assert_eq!(paths(PLANS), ["Licht", "Ton"]);
    }

    #[test]
    fn name_and_place_change_together() {
        let mut history = example();
        let seen = node(&history, FILE);
        let same = change(&history, &seen, Some(PLANS), &name("Plan.pdf"), Some(PLANS));
        assert_eq!(same, Ok(Vec::new()));

        let changes = change(&history, &seen, Some(PLANS), &name("Neu.pdf"), None).unwrap();
        assert_eq!(changes.len(), 2);
        apply(&mut history, changes);
        let now = node(&history, FILE);
        assert_eq!((now.name.as_str(), now.folder), ("Neu.pdf", None));
    }

    #[test]
    fn changes_of_others_are_not_overwritten() {
        let mut history = example();
        let seen = node(&history, FILE);
        let moved = change(&history, &seen, Some(PLANS), &name("Plan.pdf"), Some(SOUND));
        apply(&mut history, moved.unwrap());
        // Dieselbe Angabe: fragen. Eine andere: beides gilt.
        assert!(change(&history, &seen, Some(PLANS), &name("Plan.pdf"), None).is_err());
        let renamed = change(&history, &seen, Some(PLANS), &name("Neu.pdf"), Some(PLANS));
        apply(&mut history, renamed.unwrap());
        let now = node(&history, FILE);
        assert_eq!((now.name.as_str(), now.folder), ("Neu.pdf", Some(SOUND)));
        assert!(
            change(
                &history,
                &seen,
                Some(PLANS),
                &name("Anders.pdf"),
                Some(PLANS)
            )
            .is_err()
        );
    }

    #[test]
    fn impossible_or_deleted_targets_are_refused() {
        let mut history = example();
        let light = node(&history, LIGHT);
        assert!(change(&history, &light, None, &name("Licht"), Some(PLANS)).is_err());
        let file = node(&history, FILE);
        write(&mut history, SOUND, vec![Action::Delete]);
        let into_deleted = change(&history, &file, Some(PLANS), &name("Plan.pdf"), Some(SOUND));
        assert!(into_deleted.is_err());
        write(&mut history, FILE, vec![Action::Delete]);
        assert!(change(&history, &file, Some(PLANS), &name("Plan.pdf"), None).is_err());
    }
}
