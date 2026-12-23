//! Gelöschtes, das sich wiederherstellen lässt.

use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
};

use crate::{
    Action, ChangeContent, ChatMessage, FileNode, GdtfFile, History, Id, ObjectRef, ObjectState,
    PackingEntry, Plugin, Project, StockItem, StockUnit, Task, WikiPage,
    deleted_files::DeletedFiles,
};

/// Ein gelöschtes Objekt mit den Angaben, die es nach dem Wiederherstellen hat.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeletedObject {
    pub content: DeletedContent,
    /// Die Löschung, die gerade gilt.
    pub deletion: ChangeContent,
    /// Zeigt eine Angabe einen Wert, den man beim Löschen nicht kannte?
    pub changed_since: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeletedContent {
    Project(Project),
    Stock(StockItem),
    Unit(StockUnit),
    Packing(PackingEntry),
    WikiPage(WikiPage),
    /// Eine Datei der GDTF-Ablage.
    Gdtf(GdtfFile),
    /// Ein Plugin mit allen Versionen. Einzeln gelöschte stehen nur auf seiner Seite.
    Plugin(Plugin),
    /// Eine eigene Aufgabe aus der Checkliste des Projekts `project`.
    Task {
        project: Id,
        task: Task,
    },
    /// Eine Datei, oder ein Ordner mit allem, was zusammen mit ihm gelöscht wurde.
    File {
        node: FileNode,
        /// Wie viel mit einem Ordner zurückkommt.
        inside: usize,
        /// Ist der Ordner darüber auch gelöscht? Dann liegt der Eintrag vorerst
        /// auf der obersten Ebene.
        in_deleted_folder: bool,
    },
    /// Etwas in einem Projekt, das nur ein anderes Paket kennt, zum Beispiel ein
    /// Teil des Stromplans.
    Other,
}

impl DeletedObject {
    /// Alles Gelöschte, das zuletzt Gelöschte zuerst.
    ///
    /// Einträge gelöschter Projekte und Geräte gelöschten Materials fehlen,
    /// denn allein wiederhergestellt wären sie nirgends zu sehen. Sie stehen
    /// hier, sobald das Projekt oder Material wieder da ist. Auch der Inhalt eines
    /// Ordners fehlt, soweit er mit ihm zurückkommt.
    pub fn all(history: &History) -> Vec<Self> {
        let states = history.state();
        let exists = |object| states.get(&object).is_some_and(|state| !state.is_deleted());
        let files = DeletedFiles::new(&states);
        let groups = files.groups();
        let mut deleted: Vec<Self> = states
            .iter()
            .filter_map(|(object, state)| match files.node(*object) {
                Some(node) => {
                    let together = groups.get(object)?;
                    Self::from_file(node, together, &files, &states)
                }
                None => Self::from_state(history, *object, state),
            })
            .filter(|deleted| match &deleted.content {
                DeletedContent::Project(_)
                | DeletedContent::Stock(_)
                | DeletedContent::WikiPage(_)
                | DeletedContent::Gdtf(_)
                | DeletedContent::Plugin(_) => true,
                DeletedContent::Unit(unit) => exists(StockItem::object(unit.material)),
                DeletedContent::Packing(entry) => exists(Project::object(entry.object.project)),
                DeletedContent::Task { .. }
                | DeletedContent::File { .. }
                | DeletedContent::Other => exists(Project::object(deleted.object().project)),
            })
            .collect();
        deleted.sort_by_key(|one| Reverse((one.deletion.timestamp, one.deletion.id)));
        deleted
    }

    pub const fn object(&self) -> ObjectRef {
        self.deletion.object
    }

    /// `together` ist alles, was mit dem Eintrag zurückkommt, auch er selbst.
    fn from_file(
        node: &FileNode,
        together: &[ObjectRef],
        files: &DeletedFiles,
        states: &BTreeMap<ObjectRef, ObjectState<'_>>,
    ) -> Option<Self> {
        let object = node.object;
        let is_changed = |object: &ObjectRef| {
            let state = &states[object];
            (state.deleted_by).is_some_and(|deletion| is_changed_since(&deletion.seen, state))
        };
        Some(Self {
            content: DeletedContent::File {
                node: node.clone(),
                inside: together.len() - 1,
                in_deleted_folder: (files.folder(object))
                    .is_some_and(|folder| !together.contains(&folder)),
            },
            changed_since: together.iter().any(is_changed),
            deletion: states[&object].deleted_by?.clone(),
        })
    }

    /// `None`, wenn es nicht gelöscht ist, als Einzelgerät kein Material hat oder in
    /// der GDTF-Ablage keine gültige Datei ist.
    fn from_state(history: &History, object: ObjectRef, state: &ObjectState<'_>) -> Option<Self> {
        let deletion = state.deleted_by?;
        // Gelöschte Nachrichten im Chat bleiben gelöscht.
        if object == ChatMessage::object(object.object) {
            return None;
        }
        let content = if object == Project::object(object.project) {
            DeletedContent::Project(Project::read(object.project, state))
        } else if object == WikiPage::object(object.object) {
            DeletedContent::WikiPage(WikiPage::read(object.object, state))
        } else if GdtfFile::is_in_library(object) {
            DeletedContent::Gdtf(GdtfFile::created(history, object)?)
        } else if object == Plugin::object(object.object) {
            DeletedContent::Plugin(Plugin::read(object.object, state))
        } else if object != StockItem::object(object.object) {
            if let Some(entry) = PackingEntry::read(object, state) {
                DeletedContent::Packing(entry)
            } else if let Some(task) = Task::read(object.object, state) {
                let project = object.project;
                DeletedContent::Task { project, task }
            } else {
                DeletedContent::Other
            }
        } else if StockUnit::is_unit(state) {
            DeletedContent::Unit(StockUnit::read(object.object, state)?)
        } else {
            DeletedContent::Stock(StockItem::read(object.object, state))
        };
        Some(Self {
            content,
            changed_since: is_changed_since(&deletion.seen, state),
            deletion: deletion.clone(),
        })
    }
}

impl History {
    /// Aktionen, die ein Objekt wiederherstellen. Keine, wenn es schon wieder
    /// da ist, etwa weil es jemand anderes zurückgeholt hat.
    pub fn restore(&self, object: ObjectRef) -> Vec<Action> {
        let is_deleted = self
            .object_state(object)
            .is_some_and(|state| state.is_deleted());
        if is_deleted {
            vec![Action::Restore]
        } else {
            Vec::new()
        }
    }
}

/// Eine Löschung kennt den Wert jeder Angabe, der beim Löschen zu sehen war.
/// Die Uhrzeit hilft hier nicht: Eine ältere Änderung kann später eintreffen.
fn is_changed_since(seen: &BTreeSet<Id>, state: &ObjectState<'_>) -> bool {
    let mut fields = state.fields.values();
    fields.any(|field| !seen.contains(&field.current.id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Change, Field, ProjectDraft, StockDraft, UnitDraft, Value, WallTime, WikiDraft};

    const PROJECT: Id = Id::from_u128(5);
    const LAMP: Id = Id::from_u128(10);
    const UNIT: Id = Id::from_u128(20);
    const ENTRY: Id = Id::from_u128(30);
    const PAGE: Id = Id::from_u128(40);
    const DEVICE: Id = Id::from_u128(100);
    const OTHER_DEVICE: Id = Id::from_u128(101);

    fn write(history: &mut History, device: Id, time: u64, object: ObjectRef, action: Action) {
        // Je Gerät eigene Kennungen, damit getrennte Verläufe zusammenpassen.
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

    fn on(history: &mut History, object: ObjectRef, actions: Vec<Action>) {
        for action in actions {
            write(history, DEVICE, 1, object, action);
        }
    }

    fn receive(to: &mut History, from: &History) {
        for (content, _) in from.iter() {
            to.insert(Change {
                content: content.clone(),
                signature: None,
            });
        }
    }

    fn entry() -> ObjectRef {
        ObjectRef {
            project: PROJECT,
            object: ENTRY,
        }
    }

    /// Ein Projekt mit einer Lampe auf der Packliste und einem einzelnen Gerät.
    fn fixture() -> History {
        let mut history = History::default();
        let day = crate::Day::from_days_since_1970;
        let project = ProjectDraft {
            name: "Gala".to_owned(),
            location: "Stadthalle".to_owned(),
            first: Some(day(1)),
            last: Some(day(2)),
            note: "Strom ab 8 Uhr".to_owned(),
        };
        let lamp = StockDraft {
            title: "Lampe".to_owned(),
            quantity: Some(10),
            ..StockDraft::default()
        };
        let unit = UnitDraft {
            serial_number: "BEISPIEL-1".to_owned(),
            ..UnitDraft::default()
        };
        on(
            &mut history,
            Project::object(PROJECT),
            project.check().unwrap().create(),
        );
        on(
            &mut history,
            StockItem::object(LAMP),
            lamp.check().unwrap().create(),
        );
        on(
            &mut history,
            StockUnit::object(UNIT),
            unit.check().unwrap().create(LAMP),
        );
        let page = WikiDraft {
            title: "Hazer".to_owned(),
            text: "Erst lüften".to_owned(),
        };
        let actions = page.check().unwrap().create();
        on(&mut history, WikiPage::object(PAGE), actions);
        for (object, action) in PackingEntry::plan(&history, PROJECT, LAMP, 4, ENTRY) {
            write(&mut history, DEVICE, 1, object, action);
        }
        history
    }

    fn objects(history: &History) -> Vec<ObjectRef> {
        DeletedObject::all(history)
            .iter()
            .map(DeletedObject::object)
            .collect()
    }

    #[test]
    fn every_kind_comes_back_with_all_details() {
        let before = fixture();
        assert_eq!(objects(&before), []);
        let project = Project::find(&before, PROJECT).unwrap();
        let lamp = StockItem::find(&before, LAMP).unwrap();
        let unit = StockUnit::find(&before, UNIT).unwrap();
        let packing = PackingEntry::find(&before, entry()).unwrap();
        let page = WikiPage::find(&before, PAGE).unwrap();
        for (object, content) in [
            (Project::object(PROJECT), DeletedContent::Project(project)),
            (StockItem::object(LAMP), DeletedContent::Stock(lamp)),
            (StockUnit::object(UNIT), DeletedContent::Unit(unit)),
            (entry(), DeletedContent::Packing(packing)),
            (WikiPage::object(PAGE), DeletedContent::WikiPage(page)),
        ] {
            let mut history = before.clone();
            write(&mut history, DEVICE, 5, object, Action::Delete);
            let deleted = DeletedObject::all(&history);
            assert_eq!(deleted.len(), 1);
            assert_eq!(deleted[0].content, content);
            assert_eq!(deleted[0].object(), object);
            assert_eq!(deleted[0].deletion.author, DEVICE);
            assert!(!deleted[0].changed_since);

            let actions = history.restore(object);
            on(&mut history, object, actions);
            assert_eq!(objects(&history), []);
            assert_eq!(Project::all(&history), Project::all(&before));
            assert_eq!(
                crate::Inventory::from_history(&history),
                crate::Inventory::from_history(&before)
            );
        }
    }

    #[test]
    fn gdtf_files_come_back_with_their_details() {
        let content = crate::FileContent {
            hash: [7; 32],
            size: 3,
        };
        let details = crate::GdtfDetails::new("", "Beispiel", "Spot 1", "Neu", []).unwrap();
        let object = GdtfFile::object(content);
        let mut history = History::default();
        let actions = GdtfFile::add(&history, content, &details);
        on(&mut history, object, actions);
        let file = GdtfFile::find(&history, object.object).unwrap();
        on(&mut history, object, vec![Action::Delete]);
        let deleted = DeletedObject::all(&history);
        assert_eq!(deleted.len(), 1);
        assert_eq!(deleted[0].content, DeletedContent::Gdtf(file.clone()));
        let actions = history.restore(object);
        on(&mut history, object, actions);
        assert_eq!(objects(&history), []);
        assert_eq!(GdtfFile::find(&history, object.object), Some(file));
    }

    #[test]
    fn plugins_come_back_with_page_and_versions() {
        let id = Id::from_u128(60);
        let object = Plugin::object(id);
        let mut history = History::default();
        let page = crate::PluginDraft {
            title: "Farbkreis".to_owned(),
            desk: "grandMA3".to_owned(),
            ..crate::PluginDraft::default()
        };
        on(&mut history, object, page.check().unwrap().create());
        let version = crate::PluginVersionDraft {
            number: "1.0".to_owned(),
            software: "2.1".to_owned(),
            notes: String::new(),
            files: vec![crate::PluginFile {
                name: crate::FileName::new("Farbkreis.lua").unwrap(),
                content: crate::FileContent {
                    hash: [7; 32],
                    size: 3,
                },
            }],
        };
        let version = version.check().unwrap().add(&history, id).unwrap();
        on(&mut history, object, vec![version]);
        let plugin = Plugin::find(&history, id).unwrap();
        on(&mut history, object, vec![Action::Delete]);
        let deleted = DeletedObject::all(&history);
        assert_eq!(deleted.len(), 1);
        assert_eq!(deleted[0].content, DeletedContent::Plugin(plugin.clone()));
        let actions = history.restore(object);
        on(&mut history, object, actions);
        assert_eq!(objects(&history), []);
        assert_eq!(Plugin::find(&history, id), Some(plugin));
        let decisions = crate::Decisions::default();
        let view = crate::ConflictView::new(&history, &decisions, &|_| false);
        let versions = crate::PluginVersion::all(&view, id);
        assert!(matches!(&versions[..], [only] if !only.is_deleted));
    }

    #[test]
    fn tasks_come_back_and_unknown_things_are_left_to_others() {
        let mut history = fixture();
        let own = |id| Task::object(PROJECT, Id::from_u128(id));
        let set = |field: &str, value| Action::Set {
            field: Field::new(field),
            value,
        };
        let title = Value::Text("Hotel".to_owned());
        on(&mut history, own(50), vec![set("task.title", title)]);
        let done = set("task.done", Value::Bool(true));
        on(&mut history, own(50), vec![done, Action::Delete]);
        let task = Task {
            id: Id::from_u128(50),
            title: "Hotel".to_owned(),
            done: true,
        };
        let deleted = DeletedObject::all(&history);
        let project = PROJECT;
        let expected = DeletedContent::Task { project, task };
        assert_eq!(deleted[0].content, expected);

        let feed = set("feed.milliamps", Value::Integer(1));
        on(&mut history, own(51), vec![feed, Action::Delete]);
        let deleted = DeletedObject::all(&history);
        assert_eq!(deleted.len(), 2);
        assert_eq!(deleted[0].content, DeletedContent::Other);

        on(&mut history, Project::object(PROJECT), vec![Action::Delete]);
        assert_eq!(objects(&history), [Project::object(PROJECT)]);
    }

    #[test]
    fn last_deleted_comes_first() {
        let mut history = fixture();
        write(&mut history, DEVICE, 5, entry(), Action::Delete);
        write(
            &mut history,
            DEVICE,
            6,
            StockUnit::object(UNIT),
            Action::Delete,
        );
        assert_eq!(objects(&history), [StockUnit::object(UNIT), entry()]);
    }

    #[test]
    fn parts_wait_until_their_project_or_material_is_back() {
        for (parent, part) in [
            (Project::object(PROJECT), entry()),
            (StockItem::object(LAMP), StockUnit::object(UNIT)),
        ] {
            let mut history = fixture();
            on(&mut history, part, vec![Action::Delete]);
            on(&mut history, parent, vec![Action::Delete]);
            assert_eq!(objects(&history), [parent]);
            on(&mut history, parent, vec![Action::Restore]);
            assert_eq!(objects(&history), [part]);
        }
    }

    /// Die Änderung ist mal älter und mal neuer als die Löschung.
    #[test]
    fn change_unknown_to_the_deletion_is_reported_and_kept() {
        for changed_at in [3, 9] {
            let mut history = fixture();
            let mut other = history.clone();
            let project = Project::object(PROJECT);
            write(&mut history, DEVICE, 6, project, Action::Delete);
            let rename = Action::Set {
                field: Field::new("name"),
                value: Value::Text("Gala Nord".to_owned()),
            };
            write(&mut other, OTHER_DEVICE, changed_at, project, rename);
            assert!(!DeletedObject::all(&history)[0].changed_since);

            receive(&mut history, &other);
            let deleted = DeletedObject::all(&history);
            assert!(deleted[0].changed_since, "{changed_at}");
            on(&mut history, project, vec![Action::Restore]);
            assert_eq!(Project::find(&history, PROJECT).unwrap().name, "Gala Nord");

            // Wer jetzt löscht, kennt die Änderung.
            on(&mut history, project, vec![Action::Delete]);
            assert!(!DeletedObject::all(&history)[0].changed_since);
        }
    }

    #[test]
    fn restoring_twice_writes_nothing() {
        let mut history = fixture();
        let project = Project::object(PROJECT);
        assert_eq!(history.restore(project), []);
        assert_eq!(history.restore(Project::object(Id::from_u128(9))), []);
        on(&mut history, project, vec![Action::Delete]);
        assert_eq!(history.restore(project), [Action::Restore]);
        on(&mut history, project, vec![Action::Restore]);
        assert_eq!(history.restore(project), []);
    }

    /// Kam bisher nur die Löschung an, ist unklar, was ein Eintrag war.
    #[test]
    fn deletion_without_any_details() {
        let mut history = History::default();
        on(&mut history, entry(), vec![Action::Delete]);
        on(&mut history, Project::object(PROJECT), vec![Action::Delete]);
        assert_eq!(objects(&history), [Project::object(PROJECT)]);
    }
}
