use std::collections::{BTreeMap, BTreeSet};

use proptest::prelude::*;

use super::*;
use crate::{Account, Action, Change, Field, History, ObjectRef, PermissionSet, Timestamp, Value};

const LIGHT: Id = Id::from_u128(1);
const PLANS: Id = Id::from_u128(2);
const SOUND: Id = Id::from_u128(3);
const FILE: Id = Id::from_u128(4);
const MISSING: Id = Id::from_u128(99);
const DEVICE: Id = Id::from_u128(0xd);

fn entry(is_folder: bool, parent: Option<Id>, time: u64) -> MergedEntry {
    MergedEntry {
        is_folder,
        parent,
        placed_at: Timestamp::from_parts(WallTime::from_unix_millis(time), 0, DEVICE),
    }
}

fn folder(parent: Option<Id>, time: u64) -> MergedEntry {
    entry(true, parent, time)
}

fn file(parent: Option<Id>, time: u64) -> MergedEntry {
    entry(false, parent, time)
}

fn displaced(id: Id, wanted_parent: Id, reason: DisplacedReason) -> Displaced {
    Displaced {
        id,
        wanted_parent,
        reason,
    }
}

/// Der Weg vom Eintrag nach oben, ohne ihn selbst.
fn path(tree: &FileTree, id: Id) -> Vec<Id> {
    tree.path_up(id).skip(1).map(|(id, _)| id).collect()
}

#[test]
fn valid_tree_stays_as_it_is() {
    let entries = [
        (LIGHT, folder(None, 1)),
        // Der Inhalt darf vor seinem Ordner stehen.
        (PLANS, folder(Some(SOUND), 2)),
        (SOUND, folder(Some(LIGHT), 3)),
        (FILE, file(Some(PLANS), 4)),
    ];
    let (tree, displaced) = FileTree::from_merged(&entries.into());
    assert_eq!(displaced, []);
    assert_eq!(path(&tree, FILE), [PLANS, SOUND, LIGHT]);
}

#[test]
fn two_folders_moved_into_each_other() {
    let entries = [
        (LIGHT, folder(Some(PLANS), 10)),
        (PLANS, folder(Some(LIGHT), 20)),
        (FILE, file(Some(LIGHT), 1)),
    ];
    let (tree, found) = FileTree::from_merged(&entries.into());
    assert_eq!(
        found,
        [displaced(PLANS, LIGHT, DisplacedReason::FoldersInCircle)]
    );
    assert_eq!(path(&tree, FILE), [LIGHT, PLANS]);
    assert_eq!(path(&tree, PLANS), []);
}

#[test]
fn three_folders_in_a_circle() {
    let entries = [
        (LIGHT, folder(Some(PLANS), 10)),
        (PLANS, folder(Some(SOUND), 30)),
        (SOUND, folder(Some(LIGHT), 20)),
    ];
    let (tree, found) = FileTree::from_merged(&entries.into());
    assert_eq!(
        found,
        [displaced(PLANS, SOUND, DisplacedReason::FoldersInCircle)]
    );
    assert_eq!(path(&tree, SOUND), [LIGHT, PLANS]);
}

#[test]
fn folder_nobody_moved_keeps_its_place() {
    // „Ton“ liegt schon immer in „Licht“. Dann kommt „Pläne“ in „Ton“ und
    // gleichzeitig „Licht“ in „Pläne“.
    let entries = [
        (SOUND, folder(Some(LIGHT), 1)),
        (PLANS, folder(Some(SOUND), 10)),
        (LIGHT, folder(Some(PLANS), 20)),
    ];
    let (tree, found) = FileTree::from_merged(&entries.into());
    assert_eq!(
        found,
        [displaced(LIGHT, PLANS, DisplacedReason::FoldersInCircle)]
    );
    assert_eq!(path(&tree, SOUND), [LIGHT]);
}

#[test]
fn folder_inside_itself_moves_to_the_top() {
    let (tree, found) = FileTree::from_merged(&[(LIGHT, folder(Some(LIGHT), 1))].into());
    assert_eq!(
        found,
        [displaced(LIGHT, LIGHT, DisplacedReason::FoldersInCircle)]
    );
    assert_eq!(path(&tree, LIGHT), []);
}

#[test]
fn separate_circles_are_all_resolved() {
    let id = Id::from_u128;
    let entries = [
        (id(1), folder(Some(id(2)), 1)),
        (id(2), folder(Some(id(1)), 2)),
        (id(3), folder(Some(id(4)), 4)),
        (id(4), folder(Some(id(3)), 3)),
    ];
    let (_, found) = FileTree::from_merged(&entries.into());
    let ids: Vec<_> = found.iter().map(|entry| entry.id).collect();
    assert_eq!(ids, [id(2), id(3)]);
}

#[test]
fn content_of_a_missing_folder_waits_at_the_top() {
    let mut entries = BTreeMap::from([
        (LIGHT, folder(Some(MISSING), 1)),
        (FILE, file(Some(LIGHT), 1)),
    ]);
    let (tree, found) = FileTree::from_merged(&entries);
    assert_eq!(
        found,
        [displaced(LIGHT, MISSING, DisplacedReason::ParentMissing)]
    );
    assert_eq!(path(&tree, FILE), [LIGHT]);

    // Der Ordner kommt doch noch an.
    entries.insert(MISSING, folder(None, 0));
    let (tree, found) = FileTree::from_merged(&entries);
    assert_eq!(found, []);
    assert_eq!(path(&tree, FILE), [LIGHT, MISSING]);
}

#[test]
fn nothing_lies_inside_a_file() {
    let entries = [(FILE, file(None, 1)), (LIGHT, folder(Some(FILE), 1))];
    let (tree, found) = FileTree::from_merged(&entries.into());
    assert_eq!(
        found,
        [displaced(LIGHT, FILE, DisplacedReason::ParentIsFile)]
    );
    assert_eq!(path(&tree, LIGHT), []);
}

/// Alle Ordner über dem Eintrag, so wie sie in den Daten stehen. Kommt auch mit
/// Kreisen zurecht.
fn raw_ancestors(entries: &BTreeMap<Id, MergedEntry>, id: Id) -> BTreeSet<Id> {
    let mut found = BTreeSet::new();
    let mut next = entries[&id].parent;
    while let Some(parent) = next
        && let Some(entry) = entries.get(&parent)
        && found.insert(parent)
    {
        next = entry.parent;
    }
    found
}

prop_compose! {
    /// Beliebige, auch unsinnige Stände mit den Kennungen 0 bis 9. Ordner mit
    /// höheren Kennungen fehlen. Gleiche Zeiten kommen vor.
    fn any_entries()(
        list in prop::collection::vec(
            (prop::bool::weighted(0.8), prop::option::weighted(0.9, 0u128..12), 0u64..6),
            0..10,
        ),
    ) -> BTreeMap<Id, MergedEntry> {
        (0..)
            .map(Id::from_u128)
            .zip(list.into_iter().map(|(is_folder, parent, time)| {
                entry(is_folder, parent.map(Id::from_u128), time)
            }))
            .collect()
    }
}

/// Liest die Einträge aus dem Verlauf, so wie es Apps und Server tun.
fn entries_of(history: &History) -> BTreeMap<Id, MergedEntry> {
    let parent_field = Field::new("parent");
    history
        .state()
        .into_iter()
        .filter(|(_, state)| !state.is_deleted())
        .map(|(object, state)| {
            let placed = state.fields[&parent_field].current;
            let parent = match &placed.action {
                Action::Set {
                    value: Value::Id(id),
                    ..
                } => Some(*id),
                _ => None,
            };
            let entry = MergedEntry {
                is_folder: true,
                parent,
                placed_at: placed.timestamp,
            };
            (object.object, entry)
        })
        .collect()
}

proptest! {
    #[test]
    fn every_state_becomes_a_valid_tree(entries in any_entries()) {
        let (tree, displaced) = FileTree::from_merged(&entries);

        prop_assert!(tree.entries.keys().eq(entries.keys()), "Einträge fehlen");
        for (&id, wanted) in &entries {
            // Ein Weg ohne Kreis ist höchstens so lang wie die Liste.
            let length = tree.path_up(id).take(entries.len() + 1).count();
            prop_assert!(length <= entries.len(), "Kreis bei {:?}", id);

            let parent = tree.entries[&id].parent;
            prop_assert!(parent.is_none_or(|parent| entries[&parent].is_folder));
            // Alles liegt am gewünschten Ort oder ist gemeldet.
            let is_displaced = displaced.iter().any(|entry| entry.id == id);
            let expected = if is_displaced { None } else { wanted.parent };
            prop_assert_eq!(parent, expected);
        }
    }

    #[test]
    fn nobody_sees_more_than_before(
        entries in any_entries(),
        shared in 0u128..10,
    ) {
        let shared = Id::from_u128(shared);
        prop_assume!(entries.contains_key(&shared));
        let account = Account::new(Id::from_u128(77), PermissionSet::EMPTY);
        let person = Person::from_keycloak_login(account, None);

        let (mut tree, _) = FileTree::from_merged(&entries);
        tree.share_with(shared, account.id()).unwrap();
        for &id in entries.keys() {
            if tree.check_person(person, id).is_ok() {
                let was_visible = id == shared || raw_ancestors(&entries, id).contains(&shared);
                prop_assert!(was_visible, "{:?} ist neu sichtbar", id);
            }
        }
    }

    #[test]
    fn order_of_arrival_does_not_matter(
        moves in prop::collection::vec((0u128..5, prop::option::of(0u128..6), 0u64..4), 1..20),
        seed in any::<prop::sample::Index>(),
    ) {
        let changes: Vec<Change> = (1000..)
            .zip(moves)
            .map(|(change_id, (object, parent, time))| {
                let object = ObjectRef { project: MISSING, object: Id::from_u128(object) };
                let value = parent.map_or(Value::Empty, |id| Value::Id(Id::from_u128(id)));
                let action = Action::Set { field: Field::new("parent"), value };
                let mut content = History::default()
                    .next_change(
                        Id::from_u128(change_id),
                        WallTime::from_unix_millis(time),
                        DEVICE,
                        DEVICE,
                        object,
                        action,
                    )
                    .unwrap();
                content.seen.clear();
                Change { content, signature: None }
            })
            .collect();
        let mut other_order = changes.clone();
        other_order.rotate_left(seed.index(changes.len()));
        other_order.reverse();

        let tree = |changes: Vec<Change>| {
            FileTree::from_merged(&entries_of(&changes.into_iter().collect()))
        };
        prop_assert_eq!(tree(changes), tree(other_order));
    }
}
