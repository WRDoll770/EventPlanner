//! Welche Dateien ein Gerät ohne Hauptserver vom temporären Server haben darf.

use std::collections::{BTreeMap, BTreeSet};

use crate::{
    ContentPurpose, DevicePass, FileContent, FileNode, Id, NodeKind, Person, ProjectFiles,
    PublicKey, WallTime,
};

/// Was eine Person in einem Projekt von den Dateien sieht.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VisibleFiles {
    /// Sieht sie dort alles, auch was später dazukommt?
    pub sees_all: bool,
    /// Jede sichtbare Datei und jeder sichtbare Ordner mit dem Ordner darüber.
    pub entries: BTreeMap<Id, Option<Id>>,
    /// Die geltenden Inhalte, die sie haben darf, und wofür.
    pub contents: BTreeMap<FileContent, ContentPurpose>,
}

impl ProjectFiles {
    /// `None`, wenn die Person dort keine Dateien lesen darf. `can_be_shown` sagt, ob die
    /// App eine Datei mit diesem Inhalt selbst anzeigt, siehe [`crate::Preview`].
    ///
    /// Es gelten dieselben Regeln wie beim Herunterladen vom Hauptserver.
    pub fn visible_to(
        &self,
        person: Person,
        mut can_be_shown: impl FnMut(&FileNode, FileContent) -> bool,
    ) -> Option<VisibleFiles> {
        let reads = |is_shared| person.reads_file(Id::from_u128(0), is_shared);
        if !reads(true) {
            return None;
        }
        let mut visible = VisibleFiles {
            sees_all: reads(false),
            ..VisibleFiles::default()
        };
        for (id, node) in &self.nodes {
            if self.tree.check_person(person, *id).is_err() {
                continue;
            }
            visible.entries.insert(*id, self.tree.parent_of(*id));
            let NodeKind::File(Some(content)) = node.kind else {
                continue;
            };
            let may = |purpose, is_shown| {
                let checked = self.tree.check_content(person, *id, purpose, is_shown);
                checked.is_ok()
            };
            if may(ContentPurpose::Save, false) {
                visible.contents.insert(content, ContentPurpose::Save);
            } else if may(ContentPurpose::Show, can_be_shown(node, content)) {
                visible
                    .contents
                    .entry(content)
                    .or_insert(ContentPurpose::Show);
            }
        }
        Some(visible)
    }

    /// Die geltenden Inhalte aller Dateien.
    pub fn contents(&self) -> impl Iterator<Item = FileContent> {
        self.nodes.values().filter_map(|node| match node.kind {
            NodeKind::File(content) => content,
            NodeKind::Folder => None,
        })
    }
}

/// Der Zugriff, den der Hauptserver einem Gerät für ein Projekt ausstellt. Damit weist es
/// sich am temporären Server aus.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LanAccess {
    pub device: PublicKey,
    pub project: Id,
    pub issued_at: WallTime,
    /// Ab diesem Zeitpunkt gilt er nicht mehr.
    pub valid_until: WallTime,
    pub sees_all: bool,
    pub entries: BTreeMap<Id, Option<Id>>,
    /// Kennungen der Inhalte, unter denen sie auf dem PC liegen.
    pub contents: BTreeSet<Id>,
}

impl LanAccess {
    /// So lange gilt er, wie ein Ausweis.
    pub fn end(issued_at: WallTime) -> WallTime {
        let lifetime = DevicePass::LIFETIME.as_millis() as u64;
        WallTime::from_unix_millis(issued_at.as_unix_millis().saturating_add(lifetime))
    }

    /// Bekommt das Gerät, das den Schlüssel `device` bewiesen hat, diesen Inhalt?
    pub fn allows(&self, device: PublicKey, content: Id, now: WallTime) -> bool {
        self.device == device && now < self.valid_until && self.contents.contains(&content)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Account, Change, FileName, History, InitialSetup, Permission, Timestamp};

    const PROJECT: Id = Id::from_u128(1);
    const FOLDER: Id = Id::from_u128(2);
    const PLAN: Id = Id::from_u128(3);
    const ARCHIVE: Id = Id::from_u128(4);
    const LOOSE: Id = Id::from_u128(5);
    const ALEX: Id = Id::from_u128(0x20);

    fn content(number: u8) -> FileContent {
        FileContent {
            hash: [number; 32],
            size: number.into(),
        }
    }

    /// Ein Ordner mit Plan und Archiv, daneben eine Datei ohne Ordner. Sie hat denselben
    /// Inhalt wie das Archiv, heißt aber wie ein Bild.
    fn files() -> ProjectFiles {
        let name = |text| FileName::new(text).unwrap();
        let entries = [
            (FOLDER, FileNode::create_folder(&name("Pläne"), None)),
            (
                PLAN,
                FileNode::create_file(&name("Plan.pdf"), Some(FOLDER), content(1)),
            ),
            (
                ARCHIVE,
                FileNode::create_file(&name("Alles.zip"), Some(FOLDER), content(2)),
            ),
            (
                LOOSE,
                FileNode::create_file(&name("Foto.png"), None, content(2)),
            ),
        ];
        let mut history = History::default();
        let actions = entries
            .into_iter()
            .flat_map(|(id, actions)| actions.into_iter().map(move |action| (id, action)));
        for (number, (id, action)) in (1..).zip(actions) {
            history.insert(Change {
                content: crate::ChangeContent {
                    timestamp: Timestamp::from_parts(
                        WallTime::from_unix_millis(number),
                        0,
                        Id::from_u128(9),
                    ),
                    id: Id::from_u128(100 + u128::from(number)),
                    author: Id::from_u128(9),
                    object: FileNode::object(PROJECT, id),
                    action,
                    seen: BTreeSet::new(),
                    seen_decisions: BTreeSet::new(),
                },
                signature: None,
            });
        }
        ProjectFiles::from_history(&history, PROJECT)
    }

    fn alex(permissions: &[Permission]) -> Person {
        let account = Account::new(ALEX, permissions.iter().copied().collect());
        Person::from_local_login(account, &InitialSetup::open())
    }

    fn is_pdf(node: &FileNode, _: FileContent) -> bool {
        node.name.ends_with(".pdf")
    }

    #[test]
    fn only_shared_entries_are_listed_with_their_folder() {
        use Permission::{DownloadFiles, ReadFiles, ViewAllFiles};
        let mut files = files();
        let reader = alex(&[ReadFiles, DownloadFiles]);
        let nothing = files.visible_to(reader, is_pdf);
        assert_eq!(nothing, Some(VisibleFiles::default()));
        assert_eq!(files.visible_to(alex(&[DownloadFiles]), is_pdf), None);

        files.add_share(PLAN, ALEX);
        let visible = files.visible_to(reader, is_pdf).unwrap();
        // Der Ordner darüber ist selbst nicht sichtbar.
        assert_eq!(visible.entries, [(PLAN, Some(FOLDER))].into());
        assert_eq!(
            visible.contents,
            [(content(1), ContentPurpose::Save)].into()
        );

        files.add_share(FOLDER, ALEX);
        let visible = files.visible_to(reader, is_pdf).unwrap();
        let expected = [
            (FOLDER, None),
            (PLAN, Some(FOLDER)),
            (ARCHIVE, Some(FOLDER)),
        ];
        assert_eq!(visible.entries, expected.into());
        assert!(!visible.sees_all);

        let all = alex(&[ReadFiles, ViewAllFiles]);
        let visible = files.visible_to(all, is_pdf).unwrap();
        assert!(visible.sees_all);
        assert_eq!(visible.entries.len(), 4);
    }

    #[test]
    fn without_the_right_to_download_only_shown_contents_are_listed() {
        let mut files = files();
        for entry in [PLAN, ARCHIVE] {
            files.add_share(entry, ALEX);
        }
        let reader = alex(&[Permission::ReadFiles]);
        let visible = files.visible_to(reader, is_pdf).unwrap();
        assert_eq!(visible.entries.len(), 2);
        assert_eq!(
            visible.contents,
            [(content(1), ContentPurpose::Show)].into()
        );
        assert_eq!(files.contents().count(), 3);
    }

    #[test]
    fn access_belongs_to_one_device_and_ends() {
        let (own, other) = (PublicKey([1; 32]), PublicKey([2; 32]));
        let start = WallTime::from_unix_millis(1_000);
        let end = LanAccess::end(start);
        assert_eq!(end.as_unix_millis(), 1_000 + 14 * 24 * 60 * 60 * 1_000);
        let access = LanAccess {
            device: own,
            project: PROJECT,
            issued_at: start,
            valid_until: end,
            sees_all: true,
            entries: BTreeMap::new(),
            contents: [Id::from_u128(7)].into(),
        };
        let last = WallTime::from_unix_millis(end.as_unix_millis() - 1);
        assert!(access.allows(own, Id::from_u128(7), last));
        assert!(!access.allows(own, Id::from_u128(7), end));
        assert!(!access.allows(other, Id::from_u128(7), last));
        assert!(!access.allows(own, Id::from_u128(8), last));
    }
}
