//! Übergibt ausgewählte Projekte, die ohne Server entstanden sind, an ein Konto.

use std::collections::{BTreeMap, BTreeSet};

use crate::{
    Action, ChangeContent, FileContent, History, Id, ObjectRef, Project, StockItem, StockUnit,
    Timestamp, Value,
};

/// Alle Änderungen der `projects` und des Materials, das sie brauchen, so als
/// hätte `author` sie auf `device` geschrieben.
///
/// Der Server nimmt nur Einträge der angemeldeten Person und des Geräts an, das
/// sie sendet. Kennungen, Uhrzeiten und was jede Änderung kannte, bleiben
/// gleich. Darum bleibt der ganze Verlauf erhalten, und wer dasselbe zweimal
/// übergibt, erkennt es an den Kennungen wieder.
///
/// Sortiert ist das Ergebnis von alt nach neu.
pub fn hand_over(
    history: &History,
    projects: &BTreeSet<Id>,
    device: Id,
    author: Id,
) -> Vec<ChangeContent> {
    let stock = needed_stock(history, projects);
    let mut changes: Vec<_> = history
        .iter()
        .map(|(change, _)| change)
        .filter(|change| {
            projects.contains(&change.object.project) || stock.contains(&change.object)
        })
        .map(|change| ChangeContent {
            timestamp: Timestamp::from_parts(
                change.timestamp.time(),
                change.timestamp.counter(),
                device,
            ),
            author,
            ..change.clone()
        })
        .collect();
    changes.sort();
    changes
}

/// Was gleich ins Konto kann und welche Dateien erst ihren Inhalt brauchen.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Separated {
    pub at_once: Vec<ChangeContent>,
    /// Alle Änderungen dieser Dateien. Der Server nimmt sie erst, wenn er die Inhalte
    /// hat.
    pub files: BTreeMap<ObjectRef, Vec<ChangeContent>>,
}

/// Trennt aus [`hand_over`] die Dateien ab, die noch hochladen müssen.
///
/// Dazu gehören auch neue Angaben zu Dateien, die schon warten (`waiting`). Sonst stünde
/// im Konto eine Datei ohne Inhalt.
pub fn separate_files(changes: Vec<ChangeContent>, waiting: &BTreeSet<ObjectRef>) -> Separated {
    let has_content = |change: &&ChangeContent| FileContent::of_change(change).is_some();
    let mut files = waiting.clone();
    files.extend(changes.iter().filter(has_content).map(|c| c.object));
    let mut separated = Separated::default();
    for change in changes {
        if files.contains(&change.object) {
            let of_file = separated.files.entry(change.object).or_default();
            of_file.push(change);
        } else {
            separated.at_once.push(change);
        }
    }
    separated
}

/// Alle Inhalte von Dateien, die auf dem Rechner bleiben müssen.
///
/// `handed` sind Änderungen, die der Server eines Kontos bestätigt hat. Deren Inhalt darf
/// weg, sobald auch das Projekt hier gelöscht ist. Arbeitet die Person hier weiter damit,
/// bleibt er. Alles andere bleibt immer, denn Gelöschtes lässt sich wiederherstellen.
pub fn contents_to_keep(history: &History, handed: &BTreeSet<Id>) -> BTreeSet<FileContent> {
    let mut is_live = BTreeMap::new();
    let contents = history.iter().filter_map(|(change, _)| {
        let content = FileContent::of_change(change)?;
        let project = change.object.project;
        let is_needed = !handed.contains(&change.id)
            || *is_live
                .entry(project)
                .or_insert_with(|| Project::find(history, project).is_some());
        is_needed.then_some(content)
    });
    contents.collect()
}

/// Das Material auf den Packlisten und alle Geräte, die dazu erfasst sind.
fn needed_stock(history: &History, projects: &BTreeSet<Id>) -> BTreeSet<ObjectRef> {
    let mut references: BTreeMap<ObjectRef, BTreeSet<ObjectRef>> = BTreeMap::new();
    for (change, _) in history.iter() {
        if let Action::Set {
            value: Value::Id(id),
            ..
        } = &change.action
        {
            let targets = references.entry(change.object).or_default();
            targets.insert(StockItem::object(*id));
        }
    }
    let is_stock = |object: &ObjectRef| *object == StockItem::object(object.object);
    let known: BTreeSet<_> = history.objects().filter(is_stock).collect();
    let mut needed: BTreeSet<_> = references
        .iter()
        .filter(|(object, _)| projects.contains(&object.project))
        .flat_map(|(_, targets)| targets)
        .filter(|target| known.contains(target))
        .copied()
        .collect();
    // Ohne seine Geräte wäre vom Material auf dem Server weniger bekannt als hier.
    let units = history.state();
    needed.extend(
        references
            .iter()
            .filter(|(object, targets)| {
                is_stock(object)
                    && units.get(object).is_some_and(StockUnit::is_unit)
                    && !targets.is_disjoint(&needed)
            })
            .map(|(object, _)| *object)
            .collect::<Vec<_>>(),
    );
    needed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Change, Field, FileName, FileNode, PackingEntry, WallTime};

    const OLD_DEVICE: Id = Id::from_u128(1);
    const NOBODY: Id = Id::from_u128(2);
    const DEVICE: Id = Id::from_u128(3);
    const KIM: Id = Id::from_u128(4);

    const GALA: Id = Id::from_u128(10);
    const FAIR: Id = Id::from_u128(11);
    const LAMP: Id = Id::from_u128(20);
    const CABLE: Id = Id::from_u128(21);
    const LAMP_UNIT: Id = Id::from_u128(22);
    const CABLE_UNIT: Id = Id::from_u128(23);

    #[derive(Default)]
    struct Local {
        history: History,
        ids: u128,
    }

    impl Local {
        fn write(&mut self, object: ObjectRef, action: Action) {
            self.ids += 1;
            let content = self
                .history
                .next_change(
                    Id::from_u128(1000 + self.ids),
                    WallTime::from_unix_millis(5),
                    OLD_DEVICE,
                    NOBODY,
                    object,
                    action,
                )
                .unwrap();
            self.history.insert(Change {
                content,
                signature: None,
            });
        }

        fn set(&mut self, object: ObjectRef, field: &str, value: Value) {
            let field = Field::new(field);
            self.write(object, Action::Set { field, value });
        }

        fn plan(&mut self, project: Id, material: Id) {
            let entry = Id::from_u128(500 + self.ids);
            for (object, action) in PackingEntry::plan(&self.history, project, material, 2, entry) {
                self.write(object, action);
            }
        }
    }

    fn text(text: &str) -> Value {
        Value::Text(text.to_owned())
    }

    fn example() -> History {
        let mut local = Local::default();
        for (id, title) in [(LAMP, "Lampe"), (CABLE, "Kabel")] {
            local.set(StockItem::object(id), "title", text(title));
        }
        for (unit, material) in [(LAMP_UNIT, LAMP), (CABLE_UNIT, CABLE)] {
            local.set(
                StockItem::object(unit),
                "unit.material",
                Value::Id(material),
            );
        }
        for (id, name, material) in [(GALA, "Gala", LAMP), (FAIR, "Messe", CABLE)] {
            local.set(Project::object(id), "name", text("alt"));
            local.set(Project::object(id), "name", text(name));
            local.plan(id, material);
        }
        local.history
    }

    fn collect(changes: Vec<ChangeContent>) -> History {
        let unsigned = |content| Change {
            content,
            signature: None,
        };
        changes.into_iter().map(unsigned).collect()
    }

    #[test]
    fn chosen_project_takes_its_material_along_and_nothing_else() {
        let handed = collect(hand_over(&example(), &[GALA].into(), DEVICE, KIM));
        let stock = |id| StockItem::object(id);
        let objects: BTreeSet<_> = handed.objects().collect();
        assert!(objects.contains(&stock(LAMP)) && objects.contains(&stock(LAMP_UNIT)));
        assert!(!objects.contains(&stock(CABLE)) && !objects.contains(&stock(CABLE_UNIT)));
        assert!(objects.iter().all(|object| object.project != FAIR));
        assert_eq!(Project::all(&handed).len(), 1);
    }

    #[test]
    fn everything_belongs_to_the_account_and_the_history_stays() {
        let before = example();
        let handed = hand_over(&before, &[GALA, FAIR].into(), DEVICE, KIM);
        assert_eq!(handed.len(), before.iter().count());
        for change in &handed {
            assert_eq!((change.author, change.device()), (KIM, DEVICE));
            let (old, _) = before.iter().find(|(old, _)| old.id == change.id).unwrap();
            assert_eq!((&old.seen, &old.action), (&change.seen, &change.action));
            assert_eq!(old.timestamp.time(), change.timestamp.time());
        }
        assert!(handed.is_sorted_by_key(|change| change.timestamp));
        let after = collect(handed);
        assert_eq!(Project::all(&after), Project::all(&before));
        assert_eq!(StockItem::all(&after), StockItem::all(&before));
    }

    #[test]
    fn nothing_chosen_means_nothing_handed_over() {
        assert_eq!(hand_over(&example(), &BTreeSet::new(), DEVICE, KIM), []);
    }

    const PLAN: Id = Id::from_u128(30);
    const SHOW: Id = Id::from_u128(31);
    const LIGHT: Id = Id::from_u128(32);

    fn content(number: u8) -> FileContent {
        FileContent {
            hash: [number; 32],
            size: 5,
        }
    }

    /// Gala mit einem Ordner und dem Plan in zwei Fassungen, die Messe mit der Show.
    fn with_files() -> Local {
        let mut local = Local::default();
        let name = |text| FileName::new(text).unwrap();
        for (id, title) in [(GALA, "Gala"), (FAIR, "Messe")] {
            local.set(Project::object(id), "name", text(title));
        }
        let folder = FileNode::create_folder(&name("Licht"), None);
        let plan = FileNode::create_file(&name("Plan.pdf"), Some(LIGHT), content(1));
        let show = FileNode::create_file(&name("Show.txt"), None, content(2));
        for (project, id, actions) in [
            (GALA, LIGHT, folder),
            (GALA, PLAN, plan),
            (FAIR, SHOW, show),
        ] {
            for action in actions {
                local.write(FileNode::object(project, id), action);
            }
        }
        let plan = FileNode::object(GALA, PLAN);
        let seen = FileNode::find(&local.history, plan).unwrap();
        for action in seen.replace_content(Some(&seen), content(3)).unwrap() {
            local.write(plan, action);
        }
        local
    }

    #[test]
    fn files_wait_with_everything_about_them_and_folders_do_not() {
        let mut local = with_files();
        let plan = FileNode::object(GALA, PLAN);
        let changes = hand_over(&local.history, &[GALA].into(), DEVICE, KIM);
        let separated = separate_files(changes, &BTreeSet::new());
        let at_once = separated.at_once.iter().map(|change| change.object);
        let expected = [Project::object(GALA), FileNode::object(GALA, LIGHT)];
        assert_eq!(at_once.collect::<BTreeSet<_>>(), expected.into());
        assert_eq!(separated.files.keys().collect::<Vec<_>>(), [&plan]);
        // Zwei Fassungen, Name und Ordner.
        assert_eq!(separated.files[&plan].len(), 4);

        // Ein neuer Name geht nur dann allein, wenn der Inhalt nicht mehr wartet.
        local.set(plan, "file.name", text("Neu.pdf"));
        let changes = hand_over(&local.history, &[GALA].into(), DEVICE, KIM);
        let rename = vec![changes.last().unwrap().clone()];
        let alone = separate_files(rename.clone(), &BTreeSet::new());
        assert_eq!((alone.at_once.len(), alone.files.len()), (1, 0));
        let waiting = separate_files(rename, &[plan].into());
        assert_eq!((waiting.at_once.len(), waiting.files.len()), (0, 1));
    }

    #[test]
    fn contents_go_only_when_the_server_has_them_and_the_project_is_gone() {
        let mut local = with_files();
        let of_gala = local.history.iter().map(|(change, _)| change);
        let of_gala = of_gala.filter(|change| change.object.project == GALA);
        let handed: BTreeSet<Id> = of_gala.map(|change| change.id).collect();
        let all = BTreeSet::from([content(1), content(2), content(3)]);
        let keep = |local: &Local, handed| contents_to_keep(&local.history, handed);
        assert_eq!(keep(&local, &handed), all);
        for project in [GALA, FAIR] {
            local.write(Project::object(project), Action::Delete);
        }
        // Die Messe ist nur gelöscht und kann wiederkommen.
        assert_eq!(keep(&local, &handed), [content(2)].into());
        let nothing = BTreeSet::new();
        assert_eq!(keep(&local, &nothing), all);
        // Dieselbe Datei noch einmal in einem anderen Projekt hält den Inhalt fest.
        let name = FileName::new("Kopie.pdf").unwrap();
        for action in FileNode::create_file(&name, None, content(1)) {
            local.write(FileNode::object(FAIR, LAMP), action);
        }
        assert_eq!(keep(&local, &handed), [content(1), content(2)].into());
        local.write(Project::object(GALA), Action::Restore);
        assert_eq!(keep(&local, &handed), all);
    }
}
