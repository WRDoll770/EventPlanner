//! Gelöschte Dateien und Ordner. Was zusammen gelöscht wurde, gehört zusammen.

use std::collections::BTreeMap;

use crate::{
    Action, ChangeContent, FileNode, History, Id, NodeKind, ObjectRef, ObjectState, WallTime,
};

/// Alle gelöschten Dateien und Ordner.
pub(crate) struct DeletedFiles(BTreeMap<ObjectRef, Entry>);

struct Entry {
    node: FileNode,
    deletion: (Id, WallTime),
}

/// Was in einem Schritt gelöscht wurde, hat dasselbe Gerät und dieselbe Uhrzeit.
fn moment(deletion: &ChangeContent) -> (Id, WallTime) {
    (deletion.device(), deletion.timestamp.time())
}

impl DeletedFiles {
    pub fn new(states: &BTreeMap<ObjectRef, ObjectState<'_>>) -> Self {
        let entries = states.iter().filter_map(|(object, state)| {
            let deletion = moment(state.deleted_by?);
            let (node, _) = FileNode::from_state(*object, state)?;
            Some((*object, Entry { node, deletion }))
        });
        Self(entries.collect())
    }

    pub fn node(&self, object: ObjectRef) -> Option<&FileNode> {
        self.0.get(&object).map(|entry| &entry.node)
    }

    /// Jeder oberste Eintrag mit allem, was mit ihm zurückkommt, auch ihm selbst.
    pub fn groups(&self) -> BTreeMap<ObjectRef, Vec<ObjectRef>> {
        let mut groups: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for object in self.0.keys() {
            if let Some(top) = self.top(*object) {
                groups.entry(top).or_default().push(*object);
            }
        }
        groups
    }

    /// Der Ordner, in dem der Eintrag lag, falls auch er gelöscht ist.
    pub fn folder(&self, object: ObjectRef) -> Option<ObjectRef> {
        let folder = FileNode::object(object.project, self.node(object)?.folder?);
        (self.node(folder)?.kind == NodeKind::Folder).then_some(folder)
    }

    /// Der Eintrag selbst und alle Ordner darüber, die mit ihm gelöscht wurden.
    ///
    /// Verschieben zwei Personen gleichzeitig zwei Ordner ineinander, enthält
    /// jeder den anderen. Der Weg endet deshalb, sobald er sich wiederholt.
    fn path(&self, object: ObjectRef) -> Vec<ObjectRef> {
        let mut path = Vec::new();
        let mut next = self.0.contains_key(&object).then_some(object);
        while let Some(object) = next
            && !path.contains(&object)
        {
            path.push(object);
            next = self
                .folder(object)
                .filter(|folder| self.0[folder].deletion == self.0[&object].deletion);
        }
        path
    }

    /// Der oberste Ordner, mit dem der Eintrag zurückkommt, sonst er selbst.
    fn top(&self, object: ObjectRef) -> Option<ObjectRef> {
        let path = self.path(object);
        let last = *path.last()?;
        // Im Kreis gibt es keinen obersten. Dann gilt für alle derselbe.
        let circle = self.path(last);
        let is_circle = self.folder(*circle.last()?) == Some(last)
            && self.0[circle.last()?].deletion == self.0[&last].deletion;
        if is_circle {
            circle.into_iter().min()
        } else {
            Some(last)
        }
    }

    /// Alles, was mit dem Eintrag zurückkommt, auch er selbst.
    fn together(&self, object: ObjectRef) -> Vec<ObjectRef> {
        let all = self.0.keys().copied();
        all.filter(|one| self.path(*one).contains(&object))
            .collect()
    }
}

impl History {
    /// Ist der Ordner gelöscht, in dem die Datei oder der Ordner liegt oder vor
    /// dem Löschen lag? Bei allem anderen `false`.
    pub fn is_folder_deleted(&self, object: ObjectRef) -> bool {
        let read = |object| {
            let state = self.object_state(object)?;
            let (node, _) = FileNode::from_state(object, &state)?;
            Some((node, state.is_deleted()))
        };
        read(object)
            .and_then(|(node, _)| read(FileNode::object(object.project, node.folder?)))
            .is_some_and(|(folder, is_deleted)| folder.kind == NodeKind::Folder && is_deleted)
    }

    /// Aktionen, die ein Objekt wiederherstellen, bei einem Ordner mit allem, was
    /// zusammen mit ihm gelöscht wurde. Einzeln vorher Gelöschtes bleibt gelöscht,
    /// und was schon wieder da ist, bleibt, wie es ist.
    ///
    /// Gibt es den Ordner darüber nicht mehr, erscheint der Eintrag auf der
    /// obersten Ebene. Kommt der Ordner später zurück, liegt er wieder darin.
    pub fn restore_with_contents(&self, object: ObjectRef) -> Vec<(ObjectRef, Action)> {
        let mut objects = DeletedFiles::new(&self.state()).together(object);
        if objects.is_empty() {
            objects.push(object);
        }
        objects
            .into_iter()
            .flat_map(|object| {
                let actions = self.restore(object);
                actions.into_iter().map(move |action| (object, action))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Change, DeletedContent, DeletedObject, Field, FileContent, FileName, Project, ProjectFiles,
        Value,
    };

    const GALA: Id = Id::from_u128(10);
    const DEVICE: Id = Id::from_u128(100);
    const OTHER_DEVICE: Id = Id::from_u128(101);
    const LIGHT: Id = Id::from_u128(20);
    const PLANS: Id = Id::from_u128(21);
    const RIG: Id = Id::from_u128(30);
    const NOTES: Id = Id::from_u128(31);
    const CONTENT: FileContent = FileContent {
        hash: [1; 32],
        size: 5,
    };

    fn object(id: Id) -> ObjectRef {
        FileNode::object(GALA, id)
    }

    fn write(history: &mut History, time: u64, actions: Vec<(ObjectRef, Action)>) {
        write_on(history, DEVICE, time, actions);
    }

    fn write_on(history: &mut History, device: Id, time: u64, actions: Vec<(ObjectRef, Action)>) {
        for (object, action) in actions {
            let id = Id::from_u128(device.as_u128() * 1_000 + history.iter().count() as u128);
            let now = WallTime::from_unix_millis(time);
            let content = history
                .next_change(id, now, device, device, object, action)
                .unwrap();
            history.insert(Change {
                content,
                signature: None,
            });
        }
    }

    fn all(id: Id, actions: Vec<Action>) -> Vec<(ObjectRef, Action)> {
        let object = object(id);
        actions.into_iter().map(|action| (object, action)).collect()
    }

    fn name(text: &str) -> FileName {
        FileName::new(text).unwrap()
    }

    /// Licht mit einer Datei und dem Ordner Pläne, darin noch eine Datei.
    fn example() -> History {
        let mut history = History::default();
        let title = Action::Set {
            field: Field::new("name"),
            value: Value::Text("Gala".to_owned()),
        };
        write(&mut history, 1, vec![(Project::object(GALA), title)]);
        for (id, actions) in [
            (LIGHT, FileNode::create_folder(&name("Licht"), None)),
            (PLANS, FileNode::create_folder(&name("Pläne"), Some(LIGHT))),
            (
                RIG,
                FileNode::create_file(&name("Rigg"), Some(PLANS), CONTENT),
            ),
            (
                NOTES,
                FileNode::create_file(&name("Notiz"), Some(LIGHT), CONTENT),
            ),
        ] {
            write(&mut history, 1, all(id, actions));
        }
        history
    }

    fn delete(history: &mut History, time: u64, id: Id) {
        let actions = files(history).delete(id);
        write(history, time, actions);
    }

    fn files(history: &History) -> ProjectFiles {
        ProjectFiles::from_history(history, GALA)
    }

    /// Kennung, Zahl der Einträge darin und ob der Ordner darüber gelöscht ist.
    fn shown(history: &History) -> Vec<(Id, usize, bool)> {
        let deleted = DeletedObject::all(history).into_iter();
        deleted
            .map(|deleted| match deleted.content {
                DeletedContent::File {
                    node,
                    inside,
                    in_deleted_folder,
                } => (node.object.object, inside, in_deleted_folder),
                other => panic!("{other:?}"),
            })
            .collect()
    }

    fn restore(history: &mut History, time: u64, id: Id) {
        let actions = history.restore_with_contents(object(id));
        write(history, time, actions);
    }

    #[test]
    fn folder_comes_back_with_everything_deleted_together() {
        let before = example();
        let mut history = before.clone();
        delete(&mut history, 5, LIGHT);
        assert_eq!(shown(&history), [(LIGHT, 3, false)]);
        restore(&mut history, 6, LIGHT);
        assert_eq!(files(&history), files(&before));
        assert_eq!(shown(&history), []);
        // Jemand hat schon wiederhergestellt.
        assert_eq!(history.restore_with_contents(object(LIGHT)), []);
    }

    #[test]
    fn what_was_deleted_before_stays_deleted() {
        let mut history = example();
        delete(&mut history, 4, RIG);
        delete(&mut history, 5, LIGHT);
        assert_eq!(shown(&history), [(LIGHT, 2, false), (RIG, 0, true)]);
        restore(&mut history, 6, LIGHT);
        assert_eq!(shown(&history), [(RIG, 0, false)]);
        restore(&mut history, 7, RIG);
        assert_eq!(files(&history), files(&example()));
    }

    #[test]
    fn without_its_folder_a_file_waits_on_the_top_level() {
        let mut history = example();
        delete(&mut history, 4, RIG);
        delete(&mut history, 5, LIGHT);
        restore(&mut history, 6, RIG);
        assert_eq!(files(&history).tree.parent_of(RIG), None);
        assert!(files(&history).nodes.contains_key(&RIG));
        // Mit dem Ordner kommt sie wieder an ihren Platz.
        restore(&mut history, 7, LIGHT);
        assert_eq!(files(&history).tree.parent_of(RIG), Some(PLANS));
        assert_eq!(shown(&history), []);
    }

    #[test]
    fn contents_already_back_are_left_alone() {
        let mut history = example();
        delete(&mut history, 5, LIGHT);
        // Ein anderes Gerät kannte nur diese Datei.
        write_on(
            &mut history,
            OTHER_DEVICE,
            6,
            all(NOTES, vec![Action::Restore]),
        );
        assert_eq!(shown(&history), [(LIGHT, 2, false)]);
        let restored = history.restore_with_contents(object(LIGHT));
        assert!(restored.iter().all(|(one, _)| *one != object(NOTES)));
        assert_eq!(restored.len(), 3);
    }

    #[test]
    fn same_time_on_another_device_is_another_deletion() {
        let mut history = example();
        write_on(
            &mut history,
            OTHER_DEVICE,
            5,
            all(NOTES, vec![Action::Delete]),
        );
        delete(&mut history, 5, LIGHT);
        let mut found = shown(&history);
        found.sort_unstable();
        assert_eq!(found, [(LIGHT, 2, false), (NOTES, 0, true)]);
    }

    #[test]
    fn change_to_a_file_inside_is_reported_at_the_folder() {
        let mut history = example();
        let mut other = history.clone();
        delete(&mut history, 5, LIGHT);
        assert!(!DeletedObject::all(&history)[0].changed_since);
        let rename = Action::Set {
            field: crate::FileField::Name.of_file(),
            value: Value::Text("Rigg neu".to_owned()),
        };
        write_on(&mut other, OTHER_DEVICE, 4, all(RIG, vec![rename]));
        for (content, _) in other.iter() {
            history.insert(Change {
                content: content.clone(),
                signature: None,
            });
        }
        assert!(DeletedObject::all(&history)[0].changed_since);
        restore(&mut history, 6, LIGHT);
        assert_eq!(files(&history).nodes[&RIG].name, "Rigg neu");
    }

    /// Entsteht, wenn zwei Personen gleichzeitig verschieben.
    #[test]
    fn folders_inside_each_other_stay_reachable() {
        let mut history = example();
        let into = Action::Set {
            field: crate::FileField::Folder.of_folder().unwrap(),
            value: Value::Id(PLANS),
        };
        write(&mut history, 2, all(LIGHT, vec![into]));
        let actions = [LIGHT, PLANS, RIG, NOTES].map(|id| (object(id), Action::Delete));
        write(&mut history, 5, actions.to_vec());
        assert_eq!(shown(&history), [(LIGHT, 3, false)]);
        assert_eq!(history.restore_with_contents(object(LIGHT)).len(), 4);
    }

    #[test]
    fn other_objects_come_back_alone_and_files_wait_for_their_project() {
        let mut history = example();
        delete(&mut history, 5, LIGHT);
        let project = Project::object(GALA);
        write(&mut history, 6, vec![(project, Action::Delete)]);
        let deleted = DeletedObject::all(&history);
        assert_eq!(deleted.len(), 1);
        assert_eq!(deleted[0].object(), project);
        let restored = history.restore_with_contents(project);
        assert_eq!(restored, [(project, Action::Restore)]);
        write(&mut history, 7, restored);
        assert_eq!(shown(&history), [(LIGHT, 3, false)]);
    }

    #[test]
    fn a_deleted_folder_is_noticed() {
        let mut history = example();
        let is_deleted = |history: &History| {
            [LIGHT, PLANS, RIG, NOTES].map(|id| history.is_folder_deleted(object(id)))
        };
        assert_eq!(is_deleted(&history), [false; 4]);
        delete(&mut history, 5, RIG);
        assert_eq!(is_deleted(&history), [false; 4]);
        delete(&mut history, 6, PLANS);
        assert_eq!(is_deleted(&history), [false, false, true, false]);
        assert!(!history.is_folder_deleted(Project::object(GALA)));
        assert!(!history.is_folder_deleted(object(Id::from_u128(99))));
    }
}
