use std::collections::BTreeSet;

use proptest::prelude::*;

use super::*;
use crate::{
    Account, Change, ChangeContent, Decisions, DisplacedReason, InitialSetup, Inventory, Project,
    Scope, Task, WallTime,
};

const PROJECT: Id = Id::from_u128(1);
const LIGHT: Id = Id::from_u128(10);
const PLANS: Id = Id::from_u128(11);
const PLAN: Id = Id::from_u128(20);
const SHOW: Id = Id::from_u128(21);
const NEW: Id = Id::from_u128(22);

const ANNA: Id = Id::from_u128(100);
const BEN: Id = Id::from_u128(200);
/// Hat das Recht „Konflikte entscheiden“.
const CHEF: Id = Id::from_u128(300);

fn may_resolve(change: &ChangeContent) -> bool {
    change.author == CHEF
}

fn name(text: &str) -> FileName {
    FileName::new(text).unwrap()
}

fn content(number: u8) -> FileContent {
    FileContent {
        hash: [number; 32],
        size: u64::from(number) * 1000,
    }
}

fn object(id: Id) -> ObjectRef {
    FileNode::object(PROJECT, id)
}

/// Ein Gerät mit eigenem Verlauf, das genau einer Person gehört.
#[derive(Clone)]
struct Device {
    person: Id,
    history: History,
    decisions: Decisions,
}

impl Device {
    fn new(person: Id) -> Self {
        Self {
            person,
            history: History::default(),
            decisions: Decisions::default(),
        }
    }

    /// Dasselbe Wissen auf dem Gerät einer anderen Person.
    fn copy_for(&self, person: Id) -> Self {
        Self {
            person,
            ..self.clone()
        }
    }

    fn view(&self) -> ConflictView<'_> {
        ConflictView::new(&self.history, &self.decisions, &may_resolve)
    }

    fn files(&self) -> ProjectFiles {
        ProjectFiles::from_history(&self.view().current(), PROJECT)
    }

    fn node(&self, id: Id) -> Option<FileNode> {
        FileNode::find(&self.view().current(), object(id))
    }

    fn write(&mut self, target: ObjectRef, actions: impl IntoIterator<Item = Action>) {
        for action in actions {
            // Je Gerät eigene Kennungen, damit getrennte Verläufe zusammenpassen.
            let count = self.history.iter().count() as u128;
            let id = Id::from_u128(self.person.as_u128() * 10_000 + count);
            let now = WallTime::from_unix_millis(count as u64);
            let content = self
                .view()
                .next_change(id, now, self.person, self.person, target, action)
                .unwrap();
            self.history.insert(Change {
                content,
                signature: None,
            });
        }
    }

    fn add_folder(&mut self, id: Id, title: &str, folder: Option<Id>) {
        self.write(object(id), FileNode::create_folder(&name(title), folder));
    }

    fn add_file(&mut self, id: Id, title: &str, folder: Option<Id>, version: u8) {
        let actions = FileNode::create_file(&name(title), folder, content(version));
        self.write(object(id), actions);
    }

    fn edit(&mut self, id: Id, version: u8) {
        let node = self.node(id).unwrap();
        let actions = node.replace_content(Some(&node), content(version)).unwrap();
        self.write(object(id), actions);
    }

    fn rename(&mut self, id: Id, title: &str) {
        let node = self.node(id).unwrap();
        self.write(object(id), node.rename(Some(&node), &name(title)).unwrap());
    }

    fn move_to(&mut self, id: Id, folder: Option<Id>) {
        let actions = self.files().move_to(id, folder).unwrap();
        self.write(object(id), actions);
    }

    fn delete(&mut self, id: Id) {
        for (target, action) in self.files().delete(id) {
            self.write(target, [action]);
        }
    }

    fn changes(&self) -> Vec<Change> {
        self.history
            .iter()
            .map(|(content, signature)| Change {
                content: content.clone(),
                signature: signature.cloned(),
            })
            .collect()
    }

    /// Bringt beide Geräte auf denselben Verlauf.
    fn sync(&mut self, other: &mut Self) {
        let (mine, theirs) = (self.changes(), other.changes());
        self.history.extend(theirs);
        other.history.extend(mine);
        assert_eq!(self.files(), other.files());
    }

    fn conflicts(&self) -> Vec<(Id, Scope)> {
        self.view()
            .state()
            .values()
            .flat_map(|state| state.conflicts())
            .map(|conflict| (conflict.object.object, conflict.scope.clone()))
            .collect()
    }
}

/// ```text
/// Licht/
///   Pläne/
///     Plan.pdf
///   Show.mvr
/// ```
fn two_devices(first: Id, second: Id) -> (Device, Device) {
    let mut device = Device::new(first);
    device.add_folder(LIGHT, "Licht", None);
    device.add_folder(PLANS, "Pläne", Some(LIGHT));
    device.add_file(PLAN, "Plan.pdf", Some(PLANS), 1);
    device.add_file(SHOW, "Show.mvr", Some(LIGHT), 2);
    let other = device.copy_for(second);
    (device, other)
}

fn content_of(device: &Device, id: Id) -> Option<FileContent> {
    match device.node(id)?.kind {
        NodeKind::File(content) => content,
        NodeKind::Folder => None,
    }
}

fn names(nodes: Vec<&FileNode>) -> Vec<&str> {
    nodes.into_iter().map(|node| node.name.as_str()).collect()
}

// Die Tabelle aus `docs/ARCHITEKTUR.md`, Abschnitt „Konflikte“, „Dateien“

#[test]
fn work_on_different_files_is_all_kept() {
    // Auch mit dem Recht „Konflikte entscheiden“ wird niemand gefragt.
    for other in [BEN, CHEF] {
        let (mut anna, mut other) = two_devices(ANNA, other);
        anna.edit(PLAN, 5);
        anna.add_file(NEW, "Neu.txt", Some(PLANS), 6);
        other.delete(SHOW);
        anna.sync(&mut other);

        assert_eq!(content_of(&anna, PLAN), Some(content(5)));
        assert_eq!(content_of(&anna, NEW), Some(content(6)));
        assert_eq!(anna.node(SHOW), None);
        assert_eq!(anna.conflicts(), []);
    }
}

#[test]
fn new_files_with_the_same_name_both_stay() {
    let (mut anna, mut chef) = two_devices(ANNA, CHEF);
    anna.add_file(NEW, "Neu.txt", Some(PLANS), 5);
    let other = Id::from_u128(23);
    chef.add_file(other, "Neu.txt", Some(PLANS), 6);
    anna.sync(&mut chef);

    let files = anna.files();
    assert_eq!(
        names(files.in_folder(Some(PLANS))),
        ["Neu.txt", "Neu.txt", "Plan.pdf"]
    );
    assert_eq!(content_of(&anna, NEW), Some(content(5)));
    assert_eq!(content_of(&anna, other), Some(content(6)));
    assert_eq!(anna.conflicts(), []);
}

#[test]
fn new_file_survives_deleting_its_folder() {
    let (mut anna, mut ben) = two_devices(ANNA, BEN);
    anna.delete(LIGHT);
    ben.add_file(NEW, "Neu.txt", Some(PLANS), 5);
    anna.sync(&mut ben);

    let files = anna.files();
    assert!(files.nodes.keys().eq([&NEW]));
    assert_eq!(names(files.in_folder(None)), ["Neu.txt"]);
    assert_eq!(content_of(&anna, NEW), Some(content(5)));
    assert_eq!(
        files.displaced,
        [Displaced {
            id: NEW,
            wanted_parent: PLANS,
            reason: DisplacedReason::ParentMissing,
        }]
    );
}

#[test]
fn file_moved_into_a_deleted_folder_survives() {
    let (mut anna, mut ben) = two_devices(ANNA, BEN);
    anna.delete(PLANS);
    ben.move_to(SHOW, Some(PLANS));
    anna.sync(&mut ben);
    assert_eq!(anna.node(PLAN), None);
    assert_eq!(anna.files().tree.parent_of(SHOW), None);
    assert_eq!(content_of(&anna, SHOW), Some(content(2)));
}

#[test]
fn renaming_and_editing_the_same_file_are_both_kept() {
    let (mut anna, mut chef) = two_devices(ANNA, CHEF);
    anna.rename(PLAN, "Plan Halle.pdf");
    chef.edit(PLAN, 5);
    anna.sync(&mut chef);
    assert_eq!(anna.node(PLAN).unwrap().name, "Plan Halle.pdf");
    assert_eq!(content_of(&anna, PLAN), Some(content(5)));
    assert_eq!(anna.conflicts(), []);
}

#[test]
fn same_content_twice_is_no_conflict() {
    let (mut anna, mut chef) = two_devices(ANNA, CHEF);
    anna.edit(PLAN, 5);
    chef.edit(PLAN, 5);
    anna.sync(&mut chef);
    assert_eq!(anna.conflicts(), []);
    assert_eq!(content_of(&anna, PLAN), Some(content(5)));
}

#[test]
fn different_content_newest_wins_without_the_permission() {
    let (mut anna, mut ben) = two_devices(ANNA, BEN);
    anna.edit(PLAN, 5);
    ben.edit(PLAN, 6);
    ben.edit(PLAN, 7);
    anna.sync(&mut ben);
    assert_eq!(anna.conflicts(), []);
    assert_eq!(content_of(&anna, PLAN), Some(content(7)));
}

#[test]
fn different_content_asks_and_the_answer_counts() {
    let (mut anna, mut chef) = two_devices(ANNA, CHEF);
    chef.edit(PLAN, 5);
    anna.edit(PLAN, 6);
    anna.edit(PLAN, 7);
    anna.sync(&mut chef);

    // Bis zur Antwort gilt die Fassung mit dem Recht.
    let scope = Scope::Field(FileField::Content.of_file());
    assert_eq!(chef.conflicts(), [(PLAN, scope)]);
    assert_eq!(content_of(&chef, PLAN), Some(content(5)));

    let choice = {
        let state = chef.view().object(object(PLAN)).unwrap();
        state.conflicts().next().unwrap().keep_person(ANNA).unwrap()
    };
    let decision = chef
        .view()
        .decide(choice, WallTime::from_unix_millis(99), CHEF, CHEF)
        .unwrap();
    let account = crate::Account::new(
        CHEF,
        [crate::Permission::ResolveConflicts].into_iter().collect(),
    );
    let person = crate::Person::from_keycloak_login(account, None);
    let history = chef.history.clone();
    chef.decisions
        .accept(&history, &may_resolve, person, decision)
        .unwrap();
    assert_eq!(chef.conflicts(), []);
    assert_eq!(content_of(&chef, PLAN), Some(content(7)));
}

#[test]
fn deleted_file_stays_deleted_but_keeps_the_later_version() {
    let (mut anna, mut ben) = two_devices(ANNA, BEN);
    anna.delete(PLAN);
    ben.edit(PLAN, 5);
    anna.sync(&mut ben);
    assert_eq!(anna.node(PLAN), None);

    let versions = FileVersion::all(&anna.view(), object(PLAN));
    assert_eq!(versions[0].content, content(5));
    anna.write(object(PLAN), [Action::Restore]);
    assert_eq!(content_of(&anna, PLAN), Some(content(5)));
}

// Fassungen

#[test]
fn every_version_is_listed_with_person_and_time() {
    let (mut anna, mut chef) = two_devices(ANNA, CHEF);
    chef.edit(PLAN, 5);
    anna.edit(PLAN, 6);
    anna.edit(PLAN, 7);
    anna.sync(&mut chef);

    let versions = FileVersion::all(&anna.view(), object(PLAN));
    let mut found: Vec<_> = versions
        .iter()
        .map(|version| (version.author, version.content, version.is_current))
        .collect();
    assert!(versions.is_sorted_by_key(|version| Reverse(version.timestamp)));
    // Es gilt nicht die neueste, sondern vorläufig die mit dem Recht.
    found.sort_by_key(|(_, content, _)| *content);
    assert_eq!(
        found,
        [
            (ANNA, content(1), false),
            (CHEF, content(5), true),
            (ANNA, content(6), false),
            (ANNA, content(7), false),
        ]
    );
    assert_eq!(FileVersion::all(&anna.view(), object(LIGHT)), []);
    assert_eq!(FileVersion::all(&anna.view(), object(NEW)), []);
}

// Ändern

#[test]
fn deleting_a_folder_takes_everything_known_inside() {
    let (anna, _) = two_devices(ANNA, BEN);
    let deleted = |id| -> BTreeSet<Id> {
        let actions = anna.files().delete(id);
        assert!(actions.iter().all(|(_, action)| *action == Action::Delete));
        actions.iter().map(|(target, _)| target.object).collect()
    };
    assert_eq!(deleted(LIGHT), [LIGHT, PLANS, PLAN, SHOW].into());
    assert_eq!(deleted(PLANS), [PLANS, PLAN].into());
    assert_eq!(deleted(SHOW), [SHOW].into());
    assert_eq!(deleted(NEW), BTreeSet::new());
}

#[test]
fn moving_is_checked_against_the_tree() {
    let (mut anna, _) = two_devices(ANNA, BEN);
    let files = anna.files();
    assert_eq!(
        files.move_to(LIGHT, Some(PLANS)),
        Err(TreeError::FolderIntoItself)
    );
    assert_eq!(files.move_to(PLAN, Some(SHOW)), Err(TreeError::NotAFolder));
    assert_eq!(files.move_to(NEW, None), Err(TreeError::UnknownEntry));
    assert_eq!(files.move_to(PLAN, Some(PLANS)), Ok(vec![]));

    anna.move_to(PLANS, None);
    assert_eq!(names(anna.files().in_folder(None)), ["Licht", "Pläne"]);
    assert_eq!(anna.files().tree.parent_of(PLAN), Some(PLANS));
}

#[test]
fn moving_a_displaced_file_to_the_top_makes_it_permanent() {
    let (mut anna, mut ben) = two_devices(ANNA, BEN);
    anna.delete(PLANS);
    ben.add_file(NEW, "Neu.txt", Some(PLANS), 5);
    anna.sync(&mut ben);
    anna.move_to(NEW, None);
    assert_eq!(anna.files().displaced, []);
    anna.write(object(PLANS), [Action::Restore]);
    assert_eq!(anna.files().tree.parent_of(NEW), None);
}

#[test]
fn nothing_newer_is_overwritten_unnoticed() {
    let (mut anna, _) = two_devices(ANNA, BEN);
    let (seen, seen_folder) = (anna.node(PLAN).unwrap(), anna.node(PLANS).unwrap());
    anna.edit(PLAN, 5);
    anna.rename(PLAN, "Halle.pdf");
    anna.rename(PLANS, "Skizzen");
    let now = anna.node(PLAN);
    assert_eq!(
        seen.replace_content(now.as_ref(), content(6)),
        Err(UpdateError::ChangedMeanwhile(vec![FileField::Content]))
    );
    assert_eq!(seen.replace_content(now.as_ref(), content(5)), Ok(vec![]));
    assert_eq!(
        seen.rename(now.as_ref(), &name("Neu.pdf")),
        Err(UpdateError::ChangedMeanwhile(vec![FileField::Name]))
    );
    assert_eq!(
        seen_folder.rename(anna.node(PLANS).as_ref(), &name("Anders")),
        Err(UpdateError::ChangedMeanwhile(vec![FileField::Name]))
    );
    assert_eq!(
        seen.replace_content(None, content(6)),
        Err(UpdateError::Deleted)
    );
    assert_eq!(
        seen.rename(None, &name("Neu.pdf")),
        Err(UpdateError::Deleted)
    );
    // Ein Ordner hat keinen Inhalt.
    assert_eq!(
        seen_folder.replace_content(Some(&seen_folder), content(6)),
        Ok(vec![])
    );
}

// Lesen

#[test]
fn folders_come_first_then_names_in_order() {
    let mut anna = Device::new(ANNA);
    anna.add_file(PLAN, "a.txt", None, 1);
    anna.add_file(SHOW, "B.txt", None, 1);
    anna.add_folder(LIGHT, "Ton", None);
    anna.add_folder(PLANS, "licht", None);
    assert_eq!(
        names(anna.files().in_folder(None)),
        ["licht", "Ton", "a.txt", "B.txt"]
    );
}

#[test]
fn files_do_not_mix_with_other_objects() {
    let (mut anna, _) = two_devices(ANNA, BEN);
    let before = anna.files();
    let task = crate::TaskTitle::new("Strom klären").unwrap().create();
    anna.write(Task::object(PROJECT, NEW), task);
    let elsewhere = FileNode::object(Id::from_u128(2), Id::from_u128(24));
    anna.write(elsewhere, FileNode::create_folder(&name("Fremd"), None));
    assert_eq!(anna.files(), before);

    let current = anna.view().current();
    assert_eq!(Project::all(&current), []);
    assert_eq!(Task::all(&current, PROJECT).len(), 1);
    assert_eq!(Inventory::from_history(&current), Inventory::default());
}

/// Die Angaben eines Eintrags sind einzelne Änderungen und können getrennt
/// ankommen. Nichts davon darf den Eintrag verstecken.
#[test]
fn half_arrived_entries_are_visible() {
    let file = FileNode::create_file(&name("Plan.pdf"), Some(PLANS), content(1));
    let folder = FileNode::create_folder(&name("Pläne"), Some(LIGHT));
    for (action, is_folder) in file
        .into_iter()
        .map(|action| (action, false))
        .chain(folder.into_iter().map(|action| (action, true)))
    {
        let mut anna = Device::new(ANNA);
        anna.write(object(NEW), [action]);
        let node = anna.node(NEW).unwrap();
        assert_eq!(node.kind == NodeKind::Folder, is_folder);
        assert_eq!(anna.files().in_folder(None), [&node]);
    }
}

#[test]
fn content_has_exactly_one_spelling() {
    let text = format!("{} 1000", "01".repeat(32));
    assert_eq!(content(1).to_string(), text);
    assert_eq!(text.parse(), Ok(content(1)));
    let largest = FileContent {
        hash: [0xff; 32],
        size: u64::MAX,
    };
    assert_eq!(largest.to_string().parse(), Ok(largest));

    for wrong in [
        String::new(),
        "01".repeat(32),
        format!("{} ", "01".repeat(32)),
        format!("{} 01000", "01".repeat(32)),
        format!("{} +1000", "01".repeat(32)),
        format!("{}  1000", "01".repeat(32)),
        format!("{} 18446744073709551616", "01".repeat(32)),
        format!("{} 1000", "AB".repeat(32)),
        format!("{} 1000", "+1".repeat(32)),
        format!("{} 1000", "01".repeat(31)),
        format!("{} 1000", "ä".repeat(32)),
    ] {
        assert_eq!(
            wrong.parse::<FileContent>(),
            Err(ParseFileContentError),
            "{wrong}"
        );
    }
}

#[test]
fn damaged_content_does_not_hide_the_file() {
    let (mut anna, _) = two_devices(ANNA, BEN);
    anna.write(
        object(PLAN),
        [set(FILE_CONTENT, Value::Text("kaputt".to_owned()))],
    );
    assert_eq!(anna.node(PLAN).unwrap().kind, NodeKind::File(None));
    // Die alte Fassung ist noch da.
    let versions = FileVersion::all(&anna.view(), object(PLAN));
    assert_eq!(versions.len(), 1);
    assert!(!versions[0].is_current);
}

#[test]
fn names_that_look_like_paths_are_rejected() {
    assert_eq!(name("  Plan 1.pdf ").as_str(), "Plan 1.pdf");
    for allowed in [
        "Größe 🎛️.txt",
        ".gitignore",
        "...",
        "a:b?.txt",
        &"a".repeat(255),
    ] {
        assert_eq!(name(allowed).as_str(), allowed);
    }
    for (text, error) in [
        ("", FileNameError::Missing),
        (" \t\n", FileNameError::Missing),
        (".", FileNameError::Forbidden),
        ("..", FileNameError::Forbidden),
        ("../geheim", FileNameError::Forbidden),
        ("a\\b", FileNameError::Forbidden),
        ("a\0b", FileNameError::Forbidden),
        ("a\nb", FileNameError::Forbidden),
        (&"a".repeat(256), FileNameError::TooLong),
        (&"ä".repeat(128), FileNameError::TooLong),
    ] {
        assert_eq!(FileName::new(text), Err(error), "{text:?}");
    }
}

/// Ein beliebiger Schritt einer Person auf ihrem Gerät. Was gerade nicht geht,
/// entfällt.
fn random_step(device: &mut Device, (kind, id, folder, version): (u8, u128, u128, u8)) {
    let id = Id::from_u128(id);
    let folder = (folder != 0).then(|| Id::from_u128(folder));
    let known = device.history.object_changes(object(id)).next().is_some();
    match (kind, device.node(id)) {
        (0, None) if !known => device.add_folder(id, "Ordner", folder),
        (1, None) if !known => device.add_file(id, "Datei", folder, version),
        (2, Some(node)) if node.kind != NodeKind::Folder => device.edit(id, version),
        (3, Some(_)) => device.rename(id, &format!("Name {version}")),
        (4, Some(_)) => {
            if let Ok(actions) = device.files().move_to(id, folder) {
                device.write(object(id), actions);
            }
        }
        (5, Some(_)) => device.delete(id),
        (6, None) if known => device.write(object(id), [Action::Restore]),
        _ => {}
    }
}

proptest! {
    #[test]
    fn order_and_repetition_do_not_matter(
        shared in prop::collection::vec((0u8..7, 10u128..16, 0u128..16, 1u8..5), 0..12),
        steps in prop::collection::vec(
            (0usize..3, (0u8..7, 10u128..16, 0u128..16, 1u8..5)),
            0..25,
        ),
        order in any::<prop::sample::Index>(),
    ) {
        let mut first = Device::new(ANNA);
        shared.into_iter().for_each(|step| random_step(&mut first, step));
        let mut devices = [first.clone(), first.copy_for(BEN), first.copy_for(CHEF)];
        for (device, step) in steps {
            random_step(&mut devices[device], step);
        }

        let changes: Vec<Change> = devices.iter().flat_map(Device::changes).collect();
        let mut mixed = changes.clone();
        mixed.rotate_left(order.index(changes.len().max(1)));
        mixed.reverse();
        mixed.extend(changes.iter().step_by(2).cloned());

        let receive = |changes: Vec<Change>| Device {
            history: changes.into_iter().collect(),
            ..Device::new(ANNA)
        };
        let (one, other) = (receive(changes), receive(mixed));
        let files = one.files();
        prop_assert_eq!(&files, &other.files());

        // Alles, was nicht gelöscht ist, liegt an genau einer Stelle.
        for (object, state) in one.view().state() {
            prop_assert_eq!(files.nodes.contains_key(&object.object), !state.is_deleted());
        }
        let everywhere = files.nodes.keys().copied().map(Some).chain([None]);
        let mut listed: Vec<Id> = everywhere
            .flat_map(|folder| files.in_folder(folder))
            .map(|node| node.object.object)
            .collect();
        listed.sort();
        prop_assert!(listed.iter().eq(files.nodes.keys()));
    }
}

#[test]
fn shares_reach_into_folders_and_outlive_deletion() {
    let mut device = Device::new(ANNA);
    device.add_folder(LIGHT, "Licht", None);
    device.add_folder(PLANS, "Pläne", Some(LIGHT));
    device.add_file(PLAN, "Plan.pdf", Some(PLANS), 1);
    device.add_file(SHOW, "Show.zip", None, 1);
    let with_share = |device: &Device, id| {
        let mut files = device.files();
        files.add_share(id, BEN);
        files
    };
    let files = with_share(&device, LIGHT);
    for id in [LIGHT, PLANS, PLAN] {
        assert!(files.is_shared_with(id, BEN));
        assert!(!files.is_shared_with(id, ANNA));
    }
    for id in [SHOW, NEW] {
        assert!(!files.is_shared_with(id, BEN));
    }

    // Erst nur die Datei, dann der ganze Ordner.
    for deleted in [PLAN, LIGHT] {
        device.delete(deleted);
        let files = with_share(&device, LIGHT);
        assert!(!files.nodes.contains_key(&deleted));
        for id in [LIGHT, PLANS, PLAN] {
            assert!(files.is_shared_with(id, BEN), "{id}");
        }
        assert!(!files.is_shared_with(SHOW, BEN));
    }
    let files = with_share(&device, PLAN);
    assert!(files.is_shared_with(PLAN, BEN));
    assert!(!files.is_shared_with(PLANS, BEN));
}

/// Gleichzeitiges Verschieben kann Ordner im Kreis ineinander legen.
#[test]
fn deleted_folders_in_a_circle_do_not_block_the_search() {
    let mut device = Device::new(ANNA);
    device.add_folder(LIGHT, "Licht", None);
    device.add_folder(PLANS, "Pläne", None);
    let place = |folder| set(FOLDER_FOLDER, Value::Id(folder));
    device.write(object(LIGHT), [place(PLANS), Action::Delete]);
    device.write(object(PLANS), [place(LIGHT), Action::Delete]);
    let mut files = device.files();
    assert!(!files.is_shared_with(LIGHT, BEN));
    files.add_share(PLANS, BEN);
    assert!(files.is_shared_with(LIGHT, BEN));
}

#[test]
fn only_objects_with_file_fields_are_files() {
    let change = |object, action| ChangeContent {
        timestamp: Timestamp::from_parts(WallTime::from_unix_millis(1), 0, ANNA),
        id: NEW,
        author: ANNA,
        object,
        action,
        seen: BTreeSet::new(),
        seen_decisions: BTreeSet::new(),
    };
    let actions = FileNode::create_file(&name("Plan.pdf"), Some(LIGHT), content(1))
        .into_iter()
        .chain(FileNode::create_folder(&name("Licht"), Some(PLANS)));
    for action in actions {
        assert!(is_file_change(&change(object(PLAN), action.clone())));
        assert!(!is_file_change(&change(object(PROJECT), action)));
    }
    for action in [set("title", Value::Empty), Action::Delete] {
        assert!(!is_file_change(&change(object(PLAN), action)));
    }
}

#[test]
fn only_harmless_images_have_an_image_type() {
    assert_eq!(name("Foto.JPG").image_type(), Some("image/jpeg"));
    for other in ["Logo.svg", "Seite.html", "png", "Foto.png.exe", "Plan.pdf"] {
        assert_eq!(name(other).image_type(), None, "{other}");
    }
}

#[test]
fn versions_can_be_downloaded_like_the_file_even_after_deletion() {
    use Permission::{DownloadFiles, ReadFiles, ViewAllFiles, WriteFiles};
    let account = |id, permissions: &[Permission]| {
        let account = Account::new(id, permissions.iter().copied().collect());
        Person::from_local_login(account, &InitialSetup::open())
    };
    let ben = account(BEN, &[ReadFiles, DownloadFiles]);
    // Sieht die Datei, darf sie aber nicht speichern.
    let only_reads = account(BEN, &[ReadFiles]);
    let hidden = Err(SharingDenied::NotVisible(AccessDenied::NotShared));
    let sees_all = account(NEW, &[ReadFiles, ViewAllFiles, DownloadFiles]);
    // Ohne „Dateien lesen“ hilft alles andere nicht.
    let blind = account(NEW, &[ViewAllFiles, WriteFiles, DownloadFiles]);
    let check = |files: &ProjectFiles, person, id| {
        files.check_versions(person, id, ContentPurpose::Save, true)
    };
    let show = |files: &ProjectFiles, person, id, can_be_shown| {
        files.check_versions(person, id, ContentPurpose::Show, can_be_shown)
    };
    let mut device = Device::new(ANNA);
    device.add_folder(LIGHT, "Licht", None);
    device.add_file(PLAN, "Plan.pdf", Some(LIGHT), 1);
    device.add_file(SHOW, "Show.zip", None, 1);
    for is_deleted in [false, true] {
        if is_deleted {
            device.delete(PLAN);
            device.delete(SHOW);
        }
        let mut files = device.files();
        files.add_share(LIGHT, BEN);
        // Eine Freigabe für etwas, das es nicht gibt, erlaubt nichts.
        files.add_share(NEW, BEN);
        assert_eq!(check(&files, ben, PLAN), Ok(()));
        // Zum Ansehen genügt Lesen, aber nur, wenn die App es kann.
        assert_eq!(show(&files, only_reads, PLAN, true), Ok(()));
        assert!(show(&files, only_reads, PLAN, false).is_err());
        assert_eq!(show(&files, only_reads, SHOW, true), hidden);
        assert_eq!(show(&files, blind, PLAN, true), hidden);
        let denied = check(&files, only_reads, PLAN);
        assert!(
            matches!(denied, Err(SharingDenied::Denied(_))),
            "{denied:?}"
        );
        assert_eq!(check(&files, only_reads, SHOW), hidden);
        for id in [SHOW, NEW] {
            assert_eq!(check(&files, ben, id), hidden);
        }
        for id in [PLAN, SHOW] {
            assert_eq!(check(&files, sees_all, id), Ok(()));
            assert_eq!(check(&files, blind, id), hidden);
            let node = FileNode::find_with_deleted(&device.view().current(), object(id));
            assert!(!node.unwrap().name.is_empty());
            assert_eq!(device.node(id).is_none(), is_deleted);
        }
        assert!(check(&files, sees_all, NEW).is_err());
    }
}

#[test]
fn addition_stands_before_the_ending() {
    for (name, expected) in [
        ("Plan.pdf", "Plan (Kim).pdf"),
        ("a.tar.gz", "a.tar (Kim).gz"),
        ("Notiz", "Notiz (Kim)"),
        (".profil", ".profil (Kim)"),
    ] {
        assert_eq!(FileName::with_addition(name, "Kim"), expected);
    }
}

proptest! {
    #[test]
    fn name_with_addition_is_never_too_long(
        name in "[a-zäß🎭.]{1,300}",
        addition in "[a-zäß🎭]{0,60}",
    ) {
        let long = FileName::with_addition(&name, &addition);
        prop_assert!(long.len() <= FileName::MAX_BYTES);
        let written = format!(" ({addition})");
        prop_assert!(long.contains(&written));
    }
}
