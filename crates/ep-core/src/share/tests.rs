use super::*;
use crate::{Account, InitialSetup, PermissionSet};

const LIGHT: Id = Id::from_u128(1);
const PLANS: Id = Id::from_u128(2);
const SOUND: Id = Id::from_u128(3);
const PLAN: Id = Id::from_u128(11);
const NEIGHBOR: Id = Id::from_u128(12);
const OVERVIEW: Id = Id::from_u128(13);
const UNKNOWN: Id = Id::from_u128(99);

const ADMIN: Id = Id::from_u128(100);
const USER: Id = Id::from_u128(101);
const OTHER: Id = Id::from_u128(102);

const LINK: Id = Id::from_u128(200);
const NOW: WallTime = WallTime::from_unix_millis(1_000);

const VISITOR: LinkAccess = LinkAccess {
    now: NOW,
    password: PasswordCheck::Missing,
    signed_in: false,
};

/// ```text
/// LIGHT
///   PLANS
///     PLAN
///     NEIGHBOR
///   OVERVIEW
/// SOUND
/// ```
fn tree() -> FileTree {
    let mut tree = FileTree::default();
    tree.add_folder(LIGHT, None).unwrap();
    tree.add_folder(PLANS, Some(LIGHT)).unwrap();
    tree.add_folder(SOUND, None).unwrap();
    tree.add_file(PLAN, Some(PLANS)).unwrap();
    tree.add_file(NEIGHBOR, Some(PLANS)).unwrap();
    tree.add_file(OVERVIEW, Some(LIGHT)).unwrap();
    tree
}

fn tree_with_link(link: ShareLink) -> FileTree {
    let mut tree = tree();
    tree.add_link(LINK, link).unwrap();
    tree
}

fn person(id: Id, permissions: PermissionSet) -> Person {
    let mut setup = InitialSetup::open();
    setup.complete(ADMIN).unwrap();
    Person::from_local_login(Account::new(id, permissions), &setup)
}

/// Darf lesen, was für die Person freigegeben ist.
fn reader(id: Id) -> Person {
    person(id, PermissionSet::from_iter([Permission::ReadFiles]))
}

fn user() -> Person {
    reader(USER)
}

/// Welche der Einträge aus [`tree`] sind sichtbar?
fn visible(check: impl Fn(Id) -> Result<(), AccessDenied>) -> Vec<Id> {
    [LIGHT, PLANS, SOUND, PLAN, NEIGHBOR, OVERVIEW]
        .into_iter()
        .filter(|id| match check(*id) {
            Ok(()) => true,
            Err(error) => {
                assert_eq!(error, AccessDenied::NotShared);
                false
            }
        })
        .collect()
}

#[test]
fn nothing_is_visible_without_a_share() {
    let tree = tree();
    assert_eq!(visible(|id| tree.check_person(user(), id)), []);
    assert_eq!(visible(|id| tree.check_link(LINK, VISITOR, id)), []);
}

#[test]
fn folder_share_covers_nested_content_only_for_that_person() {
    let mut tree = tree();
    tree.share_with(LIGHT, USER).unwrap();
    assert_eq!(
        visible(|id| tree.check_person(user(), id)),
        [LIGHT, PLANS, PLAN, NEIGHBOR, OVERVIEW]
    );
    assert_eq!(visible(|id| tree.check_person(reader(OTHER), id)), []);
    // Eine Freigabe ersetzt das Recht „Dateien lesen“ nicht.
    let writer = PermissionSet::from_iter([Permission::WriteFiles, Permission::DownloadFiles]);
    let writer = person(USER, writer);
    assert_eq!(visible(|id| tree.check_person(writer, id)), []);
}

#[test]
fn share_of_a_nested_folder_does_not_reach_upwards() {
    let mut tree = tree();
    tree.share_with(PLANS, USER).unwrap();
    assert_eq!(
        visible(|id| tree.check_person(user(), id)),
        [PLANS, PLAN, NEIGHBOR]
    );
}

#[test]
fn folder_share_covers_later_additions() {
    let mut tree = tree_with_link(ShareLink::new(LIGHT, LinkProtection::Open));
    tree.share_with(LIGHT, USER).unwrap();
    let (folder, file) = (Id::from_u128(20), Id::from_u128(21));
    tree.add_folder(folder, Some(PLANS)).unwrap();
    tree.add_file(file, Some(folder)).unwrap();
    assert_eq!(tree.check_person(user(), file), Ok(()));
    assert_eq!(tree.check_link(LINK, VISITOR, file), Ok(()));
}

#[test]
fn moving_a_file_into_and_out_of_a_shared_folder_changes_access() {
    let mut tree = tree_with_link(ShareLink::new(SOUND, LinkProtection::Open));
    tree.share_with(SOUND, USER).unwrap();
    let access = |tree: &FileTree| {
        (
            tree.check_person(user(), PLAN),
            tree.check_link(LINK, VISITOR, PLAN),
        )
    };
    let denied = (Err(AccessDenied::NotShared), Err(AccessDenied::NotShared));

    assert_eq!(access(&tree), denied);
    tree.move_entry(PLAN, Some(SOUND)).unwrap();
    assert_eq!(access(&tree), (Ok(()), Ok(())));
    tree.move_entry(PLAN, None).unwrap();
    assert_eq!(access(&tree), denied);
}

#[test]
fn moving_a_folder_takes_its_content_along() {
    let mut tree = tree();
    tree.share_with(SOUND, USER).unwrap();
    tree.move_entry(PLANS, Some(SOUND)).unwrap();
    assert_eq!(
        visible(|id| tree.check_person(user(), id)),
        [PLANS, SOUND, PLAN, NEIGHBOR]
    );
}

#[test]
fn share_on_the_file_itself_moves_along() {
    let mut tree = tree_with_link(ShareLink::new(PLAN, LinkProtection::Open));
    tree.share_with(PLAN, USER).unwrap();
    tree.move_entry(PLAN, Some(SOUND)).unwrap();
    assert_eq!(visible(|id| tree.check_person(user(), id)), [PLAN]);
    assert_eq!(visible(|id| tree.check_link(LINK, VISITOR, id)), [PLAN]);
}

#[test]
fn stopped_person_share_ends_access() {
    let mut tree = tree();
    tree.share_with(PLAN, USER).unwrap();
    tree.share_with(PLAN, OTHER).unwrap();
    tree.stop_sharing_with(PLAN, USER).unwrap();
    assert_eq!(
        tree.check_person(user(), PLAN),
        Err(AccessDenied::NotShared)
    );
    assert_eq!(tree.check_person(reader(OTHER), PLAN), Ok(()));
}

#[test]
fn share_of_the_folder_above_outlives_the_file_share() {
    let mut tree = tree();
    tree.share_with(PLANS, USER).unwrap();
    tree.share_with(PLAN, USER).unwrap();
    tree.stop_sharing_with(PLAN, USER).unwrap();
    assert_eq!(tree.check_person(user(), PLAN), Ok(()));
    // Von einer Ordnerfreigabe lässt sich keine einzelne Datei ausnehmen.
    assert_eq!(
        tree.stop_sharing_with(PLAN, USER),
        Err(TreeError::UnknownShare)
    );
}

#[test]
fn admins_and_people_with_the_permission_see_every_file() {
    let tree = tree();
    let view_all = [Permission::ReadFiles, Permission::ViewAllFiles]
        .into_iter()
        .collect();
    let all_others = Permission::ALL
        .into_iter()
        .filter(|permission| *permission != Permission::ViewAllFiles)
        .collect();
    for person in [person(ADMIN, PermissionSet::EMPTY), person(USER, view_all)] {
        assert_eq!(visible(|id| tree.check_person(person, id)).len(), 6);
        assert_eq!(
            tree.check_person(person, UNKNOWN),
            Err(AccessDenied::NotShared)
        );
    }
    let person = person(USER, all_others);
    assert_eq!(visible(|id| tree.check_person(person, id)), []);
}

#[test]
fn file_link_reaches_neither_neighbors_nor_the_folder_above() {
    let tree = tree_with_link(ShareLink::new(PLAN, LinkProtection::Open));
    assert_eq!(visible(|id| tree.check_link(LINK, VISITOR, id)), [PLAN]);
}

#[test]
fn link_expires_exactly_at_the_given_time() {
    let tree = tree_with_link(ShareLink::new(PLAN, LinkProtection::Open).expiring_at(NOW));
    let at = |millis| {
        let access = LinkAccess {
            now: WallTime::from_unix_millis(millis),
            ..VISITOR
        };
        tree.check_link(LINK, access, PLAN)
    };
    assert_eq!(at(NOW.as_unix_millis() - 1), Ok(()));
    assert_eq!(at(NOW.as_unix_millis()), Err(AccessDenied::LinkExpired));
    assert_eq!(at(u64::MAX), Err(AccessDenied::LinkExpired));
}

#[test]
fn link_without_expiry_never_expires() {
    let tree = tree_with_link(ShareLink::new(PLAN, LinkProtection::Open));
    let access = LinkAccess {
        now: WallTime::from_unix_millis(u64::MAX),
        ..VISITOR
    };
    assert_eq!(tree.check_link(LINK, access, PLAN), Ok(()));
}

#[test]
fn revoked_link_stays_revoked() {
    let link = ShareLink::new(PLAN, LinkProtection::Open);
    let mut tree = tree_with_link(link);
    let other_link = Id::from_u128(201);
    tree.add_link(other_link, link).unwrap();

    tree.revoke_link(LINK).unwrap();
    let revoked = Err(AccessDenied::LinkRevoked);
    assert_eq!(tree.check_link(LINK, VISITOR, PLAN), revoked);
    assert_eq!(tree.check_link(other_link, VISITOR, PLAN), Ok(()));

    // Weder nochmaliges Zurücknehmen noch neues Anlegen belebt ihn wieder.
    tree.revoke_link(LINK).unwrap();
    assert_eq!(tree.add_link(LINK, link), Err(TreeError::IdInUse));
    assert_eq!(tree.check_link(LINK, VISITOR, PLAN), revoked);
}

#[test]
fn each_protection_checks_exactly_its_own_condition() {
    use PasswordCheck::{Correct, Missing, Wrong};

    for password in [Missing, Wrong, Correct] {
        for signed_in in [false, true] {
            let access = LinkAccess {
                password,
                signed_in,
                ..VISITOR
            };
            let check = |protection| {
                tree_with_link(ShareLink::new(PLANS, protection)).check_link(LINK, access, PLAN)
            };
            assert_eq!(check(LinkProtection::Open), Ok(()));
            assert_eq!(
                check(LinkProtection::Password),
                match password {
                    Missing => Err(AccessDenied::PasswordRequired),
                    Wrong => Err(AccessDenied::WrongPassword),
                    Correct => Ok(()),
                }
            );
            assert_eq!(
                check(LinkProtection::SignIn),
                if signed_in {
                    Ok(())
                } else {
                    Err(AccessDenied::SignInRequired)
                }
            );
        }
    }
}

#[test]
fn locked_link_does_not_reveal_what_is_in_the_folder() {
    for (protection, error) in [
        (LinkProtection::Password, AccessDenied::PasswordRequired),
        (LinkProtection::SignIn, AccessDenied::SignInRequired),
    ] {
        let tree = tree_with_link(ShareLink::new(PLANS, protection));
        for id in [PLAN, SOUND, UNKNOWN] {
            assert_eq!(tree.check_link(LINK, VISITOR, id), Err(error));
        }
    }
}

#[test]
fn folder_cannot_move_into_itself() {
    let mut tree = tree();
    let deep = Id::from_u128(20);
    tree.add_folder(deep, Some(PLANS)).unwrap();
    let before = tree.clone();
    for target in [LIGHT, PLANS, deep] {
        assert_eq!(
            tree.move_entry(LIGHT, Some(target)),
            Err(TreeError::FolderIntoItself)
        );
    }
    assert_eq!(tree, before);
}

#[test]
fn invalid_changes_are_rejected_and_change_nothing() {
    let mut tree = tree();
    let before = tree.clone();
    let new = Id::from_u128(20);
    let unknown_target = ShareLink::new(UNKNOWN, LinkProtection::Open);

    assert_eq!(tree.add_file(PLAN, None), Err(TreeError::IdInUse));
    assert_eq!(tree.add_folder(PLAN, None), Err(TreeError::IdInUse));
    assert_eq!(tree.add_file(new, Some(PLAN)), Err(TreeError::NotAFolder));
    assert_eq!(
        tree.add_file(new, Some(UNKNOWN)),
        Err(TreeError::UnknownEntry)
    );
    assert_eq!(
        tree.move_entry(SOUND, Some(PLAN)),
        Err(TreeError::NotAFolder)
    );
    assert_eq!(
        tree.move_entry(PLAN, Some(UNKNOWN)),
        Err(TreeError::UnknownEntry)
    );
    assert_eq!(tree.move_entry(UNKNOWN, None), Err(TreeError::UnknownEntry));
    assert_eq!(tree.share_with(UNKNOWN, USER), Err(TreeError::UnknownEntry));
    assert_eq!(
        tree.stop_sharing_with(PLAN, USER),
        Err(TreeError::UnknownShare)
    );
    assert_eq!(
        tree.add_link(LINK, unknown_target),
        Err(TreeError::UnknownEntry)
    );
    assert_eq!(tree.revoke_link(LINK), Err(TreeError::UnknownShare));
    assert_eq!(tree, before);
}

/// Spielt von vier Ordnern und einer Datei aus alle Verschiebungen durch, bis
/// keine neue Anordnung mehr entsteht.
#[test]
fn every_arrangement_of_a_small_tree_gives_correct_access() {
    let folders = [1, 2, 3, 4].map(Id::from_u128);
    let file = Id::from_u128(5);
    let entries = [folders[0], folders[1], folders[2], folders[3], file];

    let mut start = FileTree::default();
    for folder in folders {
        start.add_folder(folder, None).unwrap();
    }
    start.add_file(file, None).unwrap();

    let parents = |tree: &FileTree| entries.map(|id| tree.entries[&id].parent);
    let mut seen = BTreeSet::from([parents(&start)]);
    let mut open = vec![start];
    while let Some(tree) = open.pop() {
        for target in entries {
            let content = content_from_above(&tree, target);

            let mut shared = tree.clone();
            shared.share_with(target, USER).unwrap();
            let link = ShareLink::new(target, LinkProtection::Open);
            shared.add_link(LINK, link).unwrap();
            for id in entries {
                let expected = if content.contains(&id) {
                    Ok(())
                } else {
                    Err(AccessDenied::NotShared)
                };
                assert_eq!(shared.check_person(user(), id), expected);
                assert_eq!(shared.check_link(LINK, VISITOR, id), expected);
            }

            for new_parent in iter::once(None).chain(folders.map(Some)) {
                let mut moved = tree.clone();
                let result = moved.move_entry(target, new_parent);
                if new_parent.is_some_and(|parent| content.contains(&parent)) {
                    assert_eq!(result, Err(TreeError::FolderIntoItself));
                } else {
                    assert_eq!(result, Ok(()));
                    if seen.insert(parents(&moved)) {
                        open.push(moved);
                    }
                }
            }
        }
    }
    // Vier Ordner ohne Kreis lassen sich auf 5³ Arten anordnen (Cayley), für
    // die Datei gibt es dann je fünf Plätze.
    assert_eq!(seen.len(), 125 * 5);
}

/// Sucht den Inhalt von oben nach unten, also anders als der geprüfte Code.
fn content_from_above(tree: &FileTree, top: Id) -> BTreeSet<Id> {
    let mut content = BTreeSet::from([top]);
    loop {
        let children: Vec<Id> = tree
            .entries
            .iter()
            .filter(|(id, entry)| {
                !content.contains(*id) && entry.parent.is_some_and(|p| content.contains(&p))
            })
            .map(|(id, _)| *id)
            .collect();
        if children.is_empty() {
            return content;
        }
        content.extend(children);
    }
}

#[test]
fn sharing_needs_both_the_permission_and_access() {
    let editor = |id| {
        let permissions = [Permission::ReadFiles, Permission::WriteFiles];
        person(id, PermissionSet::from_iter(permissions))
    };
    let mut tree = tree();
    tree.share_with(PLANS, USER).unwrap();
    let check = |who, id| tree.check_sharing(who, id);
    let hidden = Err(SharingDenied::NotVisible(AccessDenied::NotShared));

    assert_eq!(check(editor(USER), PLAN), Ok(()));
    assert_eq!(check(editor(USER), LIGHT), hidden);
    assert_eq!(check(editor(OTHER), PLAN), hidden);
    let missing = Denied::MissingPermission(Permission::WriteFiles);
    assert_eq!(check(user(), PLAN), Err(SharingDenied::Denied(missing)));
    // Ohne beides darf die Antwort die Datei nicht verraten.
    assert_eq!(check(person(OTHER, PermissionSet::EMPTY), PLAN), hidden);
    let admin = person(ADMIN, PermissionSet::EMPTY);
    assert_eq!(check(admin, PLAN), Ok(()));
    assert_eq!(check(admin, UNKNOWN), hidden);
}

#[test]
fn downloads_and_links_need_the_right_to_download() {
    use Permission::{DownloadFiles, ReadFiles, ViewAllFiles, WriteFiles};
    let mut tree = tree();
    tree.share_with(PLANS, USER).unwrap();
    let hidden = Err(SharingDenied::NotVisible(AccessDenied::NotShared));
    let missing = |permission| {
        let denied = Denied::MissingPermission(permission);
        Err(SharingDenied::Denied(denied))
    };
    for (permissions, download, link) in [
        (
            &[ReadFiles][..],
            missing(DownloadFiles),
            missing(WriteFiles),
        ),
        (
            &[ReadFiles, WriteFiles],
            missing(DownloadFiles),
            missing(DownloadFiles),
        ),
        (&[ReadFiles, DownloadFiles], Ok(()), missing(WriteFiles)),
        (&[ReadFiles, WriteFiles, DownloadFiles], Ok(()), Ok(())),
        // Wer eine Datei nicht sieht, erfährt auch hier nichts von ihr.
        (&[WriteFiles, DownloadFiles, ViewAllFiles], hidden, hidden),
    ] {
        let person = person(USER, permissions.iter().copied().collect());
        let context = format!("{permissions:?}");
        assert_eq!(tree.check_download(person, PLAN), download, "{context}");
        assert_eq!(tree.check_link_sharing(person, PLAN), link, "{context}");
    }
    let admin = person(ADMIN, PermissionSet::EMPTY);
    assert_eq!(tree.check_link_sharing(admin, OVERVIEW), Ok(()));
}

#[test]
fn showing_a_file_needs_no_permission_to_download() {
    use ContentPurpose::{Save, Show};
    use Permission::{DownloadFiles, ReadFiles};
    let mut tree = tree();
    tree.share_with(PLAN, USER).unwrap();
    let missing = Err(SharingDenied::Denied(Denied::MissingPermission(
        DownloadFiles,
    )));
    let hidden = Err(SharingDenied::NotVisible(AccessDenied::NotShared));
    for (permissions, id, shown, saved) in [
        (&[ReadFiles][..], PLAN, Ok(()), missing),
        (&[ReadFiles, DownloadFiles], PLAN, Ok(()), Ok(())),
        (&[DownloadFiles], PLAN, hidden, hidden),
        (&[ReadFiles, DownloadFiles], SOUND, hidden, hidden),
    ] {
        let person = person(USER, permissions.iter().copied().collect());
        let check = |purpose, can_be_shown| tree.check_content(person, id, purpose, can_be_shown);
        let context = format!("{permissions:?}");
        assert_eq!(check(Show, true), shown, "{context}");
        // Was die App nicht zeigen kann, zählt als Herunterladen.
        assert_eq!(check(Show, false), saved, "{context}");
        assert_eq!(check(Save, true), saved, "{context}");
    }
}

#[test]
fn shares_are_listed_from_the_entry_upwards() {
    let mut tree = tree();
    for (entry, account) in [(LIGHT, USER), (PLAN, OTHER), (PLAN, USER), (SOUND, OTHER)] {
        tree.share_with(entry, account).unwrap();
    }
    let shares = |id| -> Vec<_> {
        let shares = tree.person_shares(id).into_iter();
        shares.map(|share| (share.entry, share.account)).collect()
    };
    assert_eq!(shares(PLAN), [(PLAN, USER), (PLAN, OTHER), (LIGHT, USER)]);
    assert_eq!(shares(NEIGHBOR), [(LIGHT, USER)]);
    assert_eq!(shares(UNKNOWN), []);
}
