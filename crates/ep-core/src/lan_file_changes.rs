//! Wer am temporären Server eine Änderung an einer Datei oder einem Ordner bekommt.
//!
//! Der Hauptserver fehlt gerade, und mit ihm der ganze Verlauf. Der PC kennt nur die Listen
//! aus [`LanAccess`] und was seitdem über ihn lief. Im Zweifel bekommt ein Gerät etwas erst
//! wieder vom Hauptserver.

use std::collections::{BTreeMap, BTreeSet};

use crate::{
    Action, ChangeContent, ChatMessage, FileContent, FileField, GdtfFile, Id, LanAccess, ObjectRef,
    Value, WallTime,
    plugin::{creates_plugin, is_about_version},
    plugin_contents,
};

/// Was seit dem Ausfall mit Dateien und Ordnern geschah. Die Reihenfolge ist egal.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LanFileChanges {
    changed: BTreeMap<ObjectRef, Changed>,
    /// Was es schon vor dem Ausfall gab. Das kann niemand neu anlegen.
    known: BTreeSet<ObjectRef>,
}

/// Was seit dem Ausfall mit einem Eintrag geschah.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Changed {
    /// Wer ihn angelegt hat. Leer, wenn es ihn vorher schon gab. Mehrere sind es nur, wenn
    /// jemand schummelt.
    creators: BTreeSet<Id>,
    /// Wer ihn in welchen Ordner gelegt hat. Ohne Ordner liegt er ganz oben.
    moves: BTreeSet<(Id, Option<Id>)>,
    /// Dazu, wer ihn eingetragen hat.
    contents: BTreeMap<FileContent, BTreeSet<Author>>,
}

/// Wer eine Änderung an welchem Gerät gemacht hat.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Author {
    pub account: Id,
    pub device: Id,
}

/// Die Person an einem Gerät und was sie laut Hauptserver sieht.
#[derive(Clone, Copy, Debug)]
pub struct LanViewer<'a> {
    pub account: Id,
    /// Ohne Liste sieht sie nichts, auch nicht das Eigene. Dann fehlt ihr „Dateien lesen“.
    pub access: &'a LanAccess,
}

impl LanFileChanges {
    /// Diesen Eintrag gab es schon vor dem Ausfall.
    ///
    /// Sonst könnte jemand, der seinen Zugriff verloren hat, sich als Verfasser ausgeben und
    /// bekäme die Änderungen der anderen daran.
    pub fn add_known(&mut self, object: ObjectRef) {
        self.known.insert(object);
    }

    /// `change` gehört zu einer Datei oder einem Ordner, siehe [`crate::is_file_change`],
    /// oder löscht so etwas oder stellt es wieder her.
    pub fn add(&mut self, change: &ChangeContent) {
        let changed = self.changed.entry(change.object).or_default();
        let Action::Set { field, value } = &change.action else {
            return;
        };
        let is = |wanted: FileField| {
            *field == wanted.of_file() || wanted.of_folder().is_some_and(|folder| *field == folder)
        };
        if creates_file(change) {
            changed.creators.insert(change.author);
        } else if is(FileField::Folder) {
            // Unlesbares zählt wie ganz oben. Dann sieht es nur, wer es geschrieben hat.
            let folder = match value {
                Value::Id(folder) => Some(*folder),
                _ => None,
            };
            changed.moves.insert((change.author, folder));
        } else if is(FileField::Content)
            && let Some(content) = FileContent::read(value)
        {
            changed.contents.entry(content).or_default().insert(Author {
                account: change.author,
                device: change.timestamp.device(),
            });
        }
    }

    /// Bekommt die Person, was seit dem Ausfall mit diesem Eintrag geschah?
    ///
    /// Sie muss dafür jeden Ordner sehen, in den ihn seitdem jemand gelegt hat, und ebenso
    /// alle Ordner darüber.
    pub fn sees(&self, viewer: LanViewer<'_>, object: ObjectRef, now: WallTime) -> bool {
        let LanViewer { account, access } = viewer;
        if object.project != access.project || now >= access.valid_until {
            return false;
        }
        if access.sees_all {
            return true;
        }
        let unchanged = Changed::default();
        let mut seen = BTreeSet::new();
        let mut needed = vec![object.object];
        while let Some(id) = needed.pop() {
            if !seen.insert(id) {
                continue;
            }
            let entry = ObjectRef {
                project: object.project,
                object: id,
            };
            let changed = self.changed.get(&entry).unwrap_or(&unchanged);
            if let Some(above) = access.entries.get(&id) {
                // Fehlt der Ordner darüber in der Liste, ist der Eintrag selbst freigegeben.
                needed.extend(above.filter(|above| access.entries.contains_key(above)));
            } else {
                let is_own = changed.creators.contains(&account);
                let is_placed = changed.moves.iter().any(|(_, folder)| folder.is_some());
                let is_new = !changed.creators.is_empty() && !self.known.contains(&entry);
                if !is_new || !(is_own || is_placed) {
                    return false;
                }
            }
            for (author, folder) in &changed.moves {
                match folder {
                    // Wer verschiebt, weiß, wohin.
                    _ if *author == account => {}
                    Some(folder) => needed.push(*folder),
                    None => return false,
                }
            }
        }
        true
    }

    /// Darf der PC diese Änderung von ihrem Verfasser annehmen, soweit es um das Sehen
    /// geht? `self` enthält sie schon.
    pub fn accepts(&self, author: LanViewer<'_>, change: &ChangeContent, now: WallTime) -> bool {
        let folder = match &change.action {
            Action::Set { field, value } => match value {
                Value::Id(folder)
                    if *field == FileField::Folder.of_file()
                        || Some(field) == FileField::Folder.of_folder().as_ref() =>
                {
                    Some(*folder)
                }
                _ => None,
            },
            Action::Delete | Action::Restore => None,
        };
        let sees = |object| {
            let project = change.object.project;
            self.sees(author, ObjectRef { project, object }, now)
        };
        sees(change.object.object) && folder.is_none_or(sees)
    }

    /// Hat der Eintrag seit dem Ausfall diesen Inhalt bekommen?
    pub fn has_content(&self, object: ObjectRef, content: FileContent) -> bool {
        self.changed
            .get(&object)
            .is_some_and(|changed| changed.contents.contains_key(&content))
    }

    /// Durfte jemand dem Eintrag diesen Inhalt geben? Sonst bekäme jeder, der eine
    /// Prüfsumme kennt, mit einer eigenen neuen Datei Zugriff auf den Inhalt einer fremden.
    ///
    /// `brought` sind alle Konten, die den Inhalt selbst zum PC gebracht haben. Wer das
    /// nicht hat, muss ihn in einer Datei desselben Projekts sehen, der ihn einer von ihnen
    /// gegeben hat. Ob das Gerät von `author` einen Eintrag sieht, sagt `sees`.
    pub fn may_use_content(
        &self,
        object: ObjectRef,
        content: FileContent,
        brought: &BTreeSet<Id>,
        sees: impl Fn(Author, ObjectRef) -> bool,
    ) -> bool {
        let authors = |changed: &Changed| changed.contents.get(&content).cloned();
        let has_brought = |author: &Author| brought.contains(&author.account);
        let Some(users) = self.changed.get(&object).and_then(authors) else {
            return false;
        };
        let sources = || {
            let files = self.changed.iter();
            files.filter(|(file, changed)| {
                file.project == object.project
                    && authors(changed).is_some_and(|authors| authors.iter().any(has_brought))
            })
        };
        users
            .iter()
            .any(|user| has_brought(user) || sources().any(|(file, _)| sees(*user, *file)))
    }

    /// Alle Inhalte, die seit dem Ausfall dazukamen.
    pub fn contents(&self) -> impl Iterator<Item = (ObjectRef, FileContent)> {
        self.changed.iter().flat_map(|(object, changed)| {
            let contents = changed.contents.keys();
            contents.map(|content| (*object, *content))
        })
    }
}

/// Die Inhalte, die mit dieser Änderung in eine Datei eines Projekts, an eine Nachricht, in
/// die GDTF-Ablage oder zu einem Plugin kommen.
///
/// Solange kein Hauptserver da ist, bringt sie das Gerät selbst zum temporären Server.
pub fn contents_to_bring(change: &ChangeContent) -> Vec<FileContent> {
    let message = ChatMessage::from_change(change).into_iter();
    let attached = message.flat_map(|message| message.attachments);
    let attached = attached.map(|attachment| attachment.content);
    let of_file = FileContent::of_change(change).into_iter();
    let of_gdtf = GdtfFile::from_change(change).map(|file| file.content);
    of_file
        .chain(attached)
        .chain(of_gdtf)
        .chain(plugin_contents(change))
        .collect()
}

/// Dateien, Nachrichten und Plugins, zu denen es unter `changes` einen Inhalt aus `missing` gibt.
///
/// Solange der Empfänger ihn nicht hat, wartet alles, was zu ihnen gehört. Der Hauptserver
/// lehnte einen Eintrag ohne Inhalt endgültig ab.
pub fn objects_missing_content<'a>(
    changes: impl IntoIterator<Item = &'a ChangeContent>,
    missing: &BTreeSet<FileContent>,
) -> BTreeSet<ObjectRef> {
    let changes = changes.into_iter();
    changes
        .filter(|change| {
            let contents = contents_to_bring(change);
            contents.iter().any(|content| missing.contains(content))
        })
        .map(|change| change.object)
        .collect()
}

/// Nachrichten, die laut `changes` jemand gelöscht hat. Sie kommen nicht zurück, und ihre
/// Dateien braucht am temporären Server niemand mehr.
pub fn deleted_messages<'a>(
    changes: impl IntoIterator<Item = &'a ChangeContent>,
) -> BTreeSet<ObjectRef> {
    let changes = changes.into_iter();
    changes
        .filter(|change| ChatMessage::is_message(change.object) && change.action == Action::Delete)
        .map(|change| change.object)
        .collect()
}

/// Dateien, Ordner, Nachrichten und Plugins, die laut `unconfirmed` auf einem anderen Gerät
/// als `device` entstanden sind und die der Hauptserver noch nicht kennt.
///
/// Was hier danach mit ihnen geschah, wartet auf sie. Käme eine Löschung vor der Datei an,
/// wüsste der Hauptserver nicht, was sie löscht, und eine neue Fassung hielte er für eine
/// neue Datei. Dann lehnte er womöglich die Datei selbst ab. Eine Version zu einem Plugin,
/// das er noch nicht kennt, lehnt er immer ab.
pub fn created_elsewhere<'a>(
    unconfirmed: impl IntoIterator<Item = &'a ChangeContent>,
    device: Id,
) -> BTreeSet<ObjectRef> {
    let creations = unconfirmed
        .into_iter()
        .filter(|change| creates_object(change));
    let (own, others): (Vec<_>, Vec<_>) =
        creations.partition(|change| change.timestamp.device() == device);
    let own: BTreeSet<_> = own.into_iter().map(|change| change.object).collect();
    let others = others.into_iter().map(|change| change.object);
    others.filter(|object| !own.contains(object)).collect()
}

/// Änderungen von `device` an Versionen von Plugins, die auf einer Änderung von einem anderen
/// Gerät aufbauen, die der Hauptserver laut `unconfirmed` noch nicht kennt.
///
/// Löschen und zurückholen lässt er nur Versionen, die er schon hat. Alles andere am Plugin
/// muss darauf nicht warten.
pub fn waiting_for_versions<'a>(
    unconfirmed: impl IntoIterator<Item = &'a ChangeContent>,
    device: Id,
) -> BTreeSet<Id> {
    let unconfirmed = unconfirmed.into_iter();
    let mut changes: Vec<_> = unconfirmed.filter(|one| is_about_version(one)).collect();
    changes.sort_by_key(|change| change.timestamp);
    let mut unknown = BTreeSet::new();
    let mut waiting = BTreeSet::new();
    for change in changes {
        let is_own = change.timestamp.device() == device;
        if !is_own {
            unknown.insert(change.id);
        } else if !change.seen.is_disjoint(&unknown) {
            unknown.insert(change.id);
            waiting.insert(change.id);
        }
    }
    waiting
}

fn creates_object(change: &ChangeContent) -> bool {
    creates_file(change)
        || creates_plugin(change)
        || ChatMessage::from_change(change).is_some()
        || GdtfFile::from_change(change).is_some()
}

/// Bekommt damit eine neue Datei oder ein neuer Ordner seinen Namen?
fn creates_file(change: &ChangeContent) -> bool {
    let Action::Set { field, .. } = &change.action else {
        return false;
    };
    let name = FileField::Name;
    let is_name = *field == name.of_file() || Some(field) == name.of_folder().as_ref();
    is_name && change.seen.is_empty()
}

#[cfg(test)]
mod tests {
    use proptest::{collection::vec, prelude::*};

    use super::*;
    use crate::{
        Attachment, ChatTarget, Field, FileName, FileNode, GdtfDetails, History, Plugin,
        PluginField, PluginNumber, PublicKey, Timestamp,
    };

    const PROJECT: Id = Id::from_u128(1);
    const KIM: Id = Id::from_u128(0x20);
    const ALEX: Id = Id::from_u128(0x21);
    const ZOE: Id = Id::from_u128(0x22);
    /// Darin liegt [`PLAN`]. Diesen Ordner sieht Alex.
    const SHARED: Id = Id::from_u128(2);
    const PLAN: Id = Id::from_u128(3);
    /// Diesen Ordner kennt Alex nicht.
    const SECRET: Id = Id::from_u128(4);
    /// Liegt in [`SECRET`], ist für Alex aber selbst freigegeben.
    const LOOSE: Id = Id::from_u128(5);
    const OTHER: Id = Id::from_u128(6);
    const NEW: Id = Id::from_u128(9);
    const START: WallTime = WallTime::from_unix_millis(1_000);

    fn list(entries: &[(Id, Option<Id>)]) -> LanAccess {
        LanAccess {
            device: PublicKey([1; 32]),
            project: PROJECT,
            issued_at: START,
            valid_until: LanAccess::end(START),
            sees_all: false,
            entries: entries.iter().copied().collect(),
            contents: BTreeSet::new(),
        }
    }

    fn of_alex() -> LanAccess {
        list(&[
            (SHARED, None),
            (PLAN, Some(SHARED)),
            (LOOSE, Some(SECRET)),
            (OTHER, None),
        ])
    }

    fn change(author: Id, object: Id, action: Action, seen: &[u128]) -> ChangeContent {
        ChangeContent {
            id: Id::from_u128(100),
            timestamp: Timestamp::from_parts(START, 0, author),
            author,
            object: FileNode::object(PROJECT, object),
            seen: seen.iter().copied().map(Id::from_u128).collect(),
            seen_decisions: BTreeSet::new(),
            action,
        }
    }

    fn content(number: u8) -> FileContent {
        FileContent {
            hash: [number; 32],
            size: number.into(),
        }
    }

    fn create(author: Id, object: Id, folder: Option<Id>) -> Vec<ChangeContent> {
        let name = FileName::new("Neu.pdf").unwrap();
        let actions = FileNode::create_file(&name, folder, content(1));
        let actions = actions.into_iter();
        actions
            .map(|action| change(author, object, action, &[]))
            .collect()
    }

    fn place(author: Id, object: Id, folder: Option<Id>) -> ChangeContent {
        let action = Action::Set {
            field: FileField::Folder.of_folder().unwrap(),
            value: folder.map_or(Value::Empty, Value::Id),
        };
        change(author, object, action, &[7])
    }

    fn all(changes: &[ChangeContent]) -> LanFileChanges {
        let mut all = LanFileChanges::default();
        changes.iter().for_each(|change| all.add(change));
        all
    }

    /// Sieht `account` mit dieser Liste den Eintrag nach diesen Änderungen?
    fn sees(changes: &[ChangeContent], account: Id, access: &LanAccess, object: Id) -> bool {
        let viewer = LanViewer { account, access };
        all(changes).sees(viewer, FileNode::object(PROJECT, object), START)
    }

    #[test]
    fn new_entries_go_to_who_sees_their_folder() {
        let (alex, zoe) = (of_alex(), list(&[]));
        let in_shared = create(KIM, NEW, Some(SHARED));
        assert!(sees(&in_shared, ALEX, &alex, NEW));
        assert!(!sees(&in_shared, ZOE, &zoe, NEW));
        // Auch das Eigene, zum Beispiel an einem zweiten Gerät.
        assert!(sees(&in_shared, KIM, &list(&[]), NEW));
        assert!(!sees(&create(KIM, NEW, Some(SECRET)), ALEX, &alex, NEW));

        let on_top = create(KIM, NEW, None);
        assert!(!sees(&on_top, ALEX, &alex, NEW));
        assert!(sees(&on_top, KIM, &list(&[]), NEW));
        let mut admin = list(&[]);
        admin.sees_all = true;
        assert!(sees(&on_top, ZOE, &admin, NEW));

        // Ein neuer Ordner in einem neuen Ordner.
        let nested = [in_shared, create(KIM, SECRET, Some(NEW))].concat();
        assert!(sees(&nested, ALEX, &alex, SECRET));
        assert!(!sees(&nested, ZOE, &zoe, SECRET));
    }

    #[test]
    fn moving_away_hides_everything_inside() {
        let alex = of_alex();
        for (author, folder, is_visible) in [
            (KIM, Some(SECRET), false),
            (KIM, None, false),
            (KIM, Some(OTHER), true),
            // Alex weiß dann selbst, wohin.
            (ALEX, None, true),
        ] {
            let moved = [place(author, SHARED, folder)];
            for entry in [SHARED, PLAN] {
                let result = sees(&moved, ALEX, &alex, entry);
                assert_eq!(result, is_visible, "{author:?} {folder:?} {entry:?}");
            }
            let with_new = [&moved[..], &create(KIM, NEW, Some(SHARED))].concat();
            assert_eq!(sees(&with_new, ALEX, &alex, NEW), is_visible);
            // Ein anderer Ordner hat damit nichts zu tun.
            assert!(sees(&moved, ALEX, &alex, OTHER));
        }
        // Der Ordner darüber war nie sichtbar, also ändert sein Umzug nichts.
        assert!(sees(&[place(KIM, SECRET, None)], ALEX, &alex, LOOSE));
        // Ein zweiter Umzug macht den ersten nicht ungeschehen.
        let back = [
            place(KIM, PLAN, Some(SECRET)),
            place(KIM, PLAN, Some(SHARED)),
        ];
        assert!(!sees(&back, ALEX, &alex, PLAN));
        // Zwei Ordner, die ineinander liegen sollen.
        let circle = [
            place(KIM, SHARED, Some(OTHER)),
            place(ZOE, OTHER, Some(SHARED)),
        ];
        assert!(sees(&circle, ALEX, &alex, PLAN));
    }

    #[test]
    fn list_counts_only_in_its_project_and_until_it_ends() {
        let access = of_alex();
        let viewer = LanViewer {
            account: ALEX,
            access: &access,
        };
        let changes = LanFileChanges::default();
        let plan = FileNode::object(PROJECT, PLAN);
        assert!(changes.sees(viewer, plan, START));
        assert!(!changes.sees(viewer, plan, access.valid_until));
        let elsewhere = FileNode::object(Id::from_u128(77), PLAN);
        assert!(!changes.sees(viewer, elsewhere, START));
    }

    #[test]
    fn only_visible_entries_and_folders_can_be_changed() {
        let access = of_alex();
        let alex = LanViewer {
            account: ALEX,
            access: &access,
        };
        let is_accepted = |change: ChangeContent| {
            let changes = all(std::slice::from_ref(&change));
            changes.accepts(alex, &change, START)
        };
        let delete = |object| change(ALEX, object, Action::Delete, &[7]);
        assert!(is_accepted(delete(PLAN)) && !is_accepted(delete(SECRET)));
        assert!(is_accepted(place(ALEX, PLAN, Some(OTHER))));
        assert!(is_accepted(place(ALEX, PLAN, None)));
        assert!(!is_accepted(place(ALEX, PLAN, Some(SECRET))));

        for (folder, is_allowed) in [(None, true), (Some(SHARED), true), (Some(SECRET), false)] {
            let new = create(ALEX, NEW, folder);
            let changes = all(&new);
            let accepted = |change| changes.accepts(alex, change, START);
            assert_eq!(new.iter().all(accepted), is_allowed, "{folder:?}");
        }
        // Wer etwas Unbekanntes ändert, hat es nicht angelegt.
        let content = Action::Set {
            field: FileField::Content.of_file(),
            value: Value::Text(content(2).to_string()),
        };
        assert!(!is_accepted(change(ALEX, NEW, content, &[7])));
    }

    #[test]
    fn nobody_can_claim_an_existing_entry() {
        let access = of_alex();
        let alex = LanViewer {
            account: ALEX,
            access: &access,
        };
        let claim = create(ALEX, SECRET, Some(SHARED));
        let mut changes = all(&claim);
        let secret = FileNode::object(PROJECT, SECRET);
        assert!(changes.sees(alex, secret, START));
        changes.add_known(secret);
        assert!(!changes.sees(alex, secret, START));
        assert!(!changes.accepts(alex, &claim[0], START));
    }

    #[test]
    fn everything_about_a_file_waits_for_its_content() {
        let rename = place(KIM, PLAN, None);
        let changes = [create(KIM, NEW, None), vec![rename]].concat();
        let waiting = |missing: &[FileContent]| {
            let missing = missing.iter().copied().collect();
            objects_missing_content(&changes, &missing)
        };
        assert_eq!(
            waiting(&[content(1)]),
            [FileNode::object(PROJECT, NEW)].into()
        );
        assert_eq!(waiting(&[content(2)]), [].into());
    }

    #[test]
    fn a_message_waits_for_all_its_files() {
        let attachment = |number| Attachment {
            name: FileName::new("Bild.png").unwrap(),
            content: content(number),
            voice: None,
        };
        let target = ChatTarget::Project(PROJECT);
        let files = [attachment(1), attachment(2)];
        let message = ChatMessage::object(NEW);
        let write = ChangeContent {
            object: message,
            ..change(
                KIM,
                NEW,
                ChatMessage::create(target, "", &files).unwrap(),
                &[],
            )
        };
        let delete = ChangeContent {
            action: Action::Delete,
            ..write.clone()
        };
        assert_eq!(contents_to_bring(&write), [content(1), content(2)]);
        for (missing, waiting) in [(1, true), (2, true), (3, false)] {
            let missing = [content(missing)].into();
            let found = objects_missing_content([&write, &delete], &missing);
            assert_eq!(found, waiting.then_some(message).into_iter().collect());
        }
        // Eine gelöschte Datei lässt sich wiederherstellen, eine Nachricht nicht.
        let of_file = change(KIM, PLAN, Action::Delete, &[]);
        assert_eq!(deleted_messages([&write]), [].into());
        assert_eq!(
            deleted_messages([&write, &delete, &of_file]),
            [message].into()
        );
        // Auch die Löschung durch jemand anderen kommt erst nach der Nachricht an.
        let (writer, other) = (KIM, ALEX);
        assert_eq!(created_elsewhere([&write, &delete], writer), [].into());
        assert_eq!(
            created_elsewhere([&write, &delete], other),
            [message].into()
        );
    }

    fn in_plugin(
        author: Id,
        number: u128,
        field: Field,
        text: &str,
        seen: &[u128],
    ) -> ChangeContent {
        let value = match text {
            "" => Value::Empty,
            text => Value::Text(text.to_owned()),
        };
        ChangeContent {
            timestamp: Timestamp::from_parts(
                WallTime::from_unix_millis(u64::try_from(number).unwrap()),
                0,
                author,
            ),
            id: Id::from_u128(number),
            author,
            object: Plugin::object(NEW),
            action: Action::Set { field, value },
            seen: seen.iter().copied().map(Id::from_u128).collect(),
            seen_decisions: [].into(),
        }
    }

    #[test]
    fn libraries_bring_all_their_contents_and_wait_for_new_plugins() {
        let details = GdtfDetails::new("", "Firma", "Lampe", "", []).unwrap();
        let mut add = GdtfFile::add(&History::default(), content(1), &details);
        let gdtf = ChangeContent {
            object: GdtfFile::object(content(1)),
            ..change(KIM, NEW, add.remove(0), &[])
        };
        assert_eq!(contents_to_bring(&gdtf), [content(1)]);
        assert_eq!(created_elsewhere([&gdtf], KIM), [].into());
        assert_eq!(created_elsewhere([&gdtf], ALEX), [gdtf.object].into());

        let title = in_plugin(KIM, 1, PluginField::Title.to_field(), "Farben", &[]);
        let images = format!("{} png", content(2));
        let images = in_plugin(KIM, 2, PluginField::Images.to_field(), &images, &[]);
        assert_eq!(contents_to_bring(&images), [content(2)]);
        let plugin = title.object;
        let missing = [content(2)].into();
        assert_eq!(
            objects_missing_content([&title, &images], &missing),
            [plugin].into()
        );
        assert_eq!(created_elsewhere([&title], ALEX), [plugin].into());
        assert_eq!(created_elsewhere([&title], KIM), [].into());
        // Das Plugin gab es schon. Niemand muss auf ein Bild oder einen neuen Titel warten.
        let renamed = in_plugin(KIM, 3, PluginField::Title.to_field(), "Licht", &[9]);
        assert_eq!(created_elsewhere([&renamed, &images], ALEX), [].into());
    }

    #[test]
    fn only_changes_that_build_on_a_foreign_version_wait_for_it() {
        let number = |text| PluginNumber::new(text).unwrap().field();
        let added = in_plugin(KIM, 1, number("1.0"), "1.0", &[]);
        let deleted = in_plugin(ALEX, 2, number("1.0"), "", &[1]);
        let restored = in_plugin(ALEX, 3, number("1.0"), "1.0", &[2]);
        let own = in_plugin(ALEX, 4, number("1.1"), "1.1", &[]);
        let own_deleted = in_plugin(ALEX, 5, number("1.1"), "", &[4]);
        let title = in_plugin(ALEX, 6, PluginField::Title.to_field(), "Licht", &[1]);
        let all = [&title, &own_deleted, &own, &restored, &deleted, &added];
        let ids = |ids: &[u128]| ids.iter().copied().map(Id::from_u128).collect();
        assert_eq!(waiting_for_versions(all, ALEX), ids(&[2, 3]));
        // Sobald der Hauptserver die Version hat, geht es weiter.
        assert_eq!(waiting_for_versions(all[..5].to_vec(), ALEX), ids(&[]));
        assert_eq!(waiting_for_versions(all, KIM), ids(&[]));
    }

    #[test]
    fn contents_belong_to_their_file() {
        let changes = all(&create(KIM, NEW, None));
        let new = FileNode::object(PROJECT, NEW);
        assert!(changes.has_content(new, content(1)));
        assert!(!changes.has_content(new, content(2)));
        assert!(!changes.has_content(FileNode::object(PROJECT, PLAN), content(1)));
        assert_eq!(changes.contents().collect::<Vec<_>>(), [(new, content(1))]);
    }

    #[test]
    fn knowing_a_hash_is_not_enough_to_use_a_content() {
        let file = |object| FileNode::object(PROJECT, Id::from_u128(object));
        let (original, copy) = (file(50), file(51));
        let elsewhere = FileNode::object(Id::from_u128(9), copy.object);
        let name = FileName::new("Kopie.pdf").unwrap();
        let mut changes = LanFileChanges::default();
        for (author, object) in [(KIM, original), (ALEX, copy), (ALEX, elsewhere)] {
            for action in FileNode::create_file(&name, None, content(1)) {
                changes.add(&ChangeContent {
                    object,
                    ..change(author, object.object, action, &[])
                });
            }
        }
        let may_use = |object, brought: &[Id], seen: &[ObjectRef]| {
            let brought = brought.iter().copied().collect();
            changes.may_use_content(object, content(1), &brought, |author, file| {
                assert_eq!(author.account, ALEX);
                seen.contains(&file)
            })
        };
        assert!(may_use(original, &[KIM], &[]));
        for object in [copy, elsewhere] {
            assert!(may_use(object, &[KIM, ALEX], &[]));
            assert!(!may_use(object, &[KIM], &[]));
            // Die eigene Datei zu sehen hilft nicht.
            assert!(!may_use(object, &[KIM], &[copy, elsewhere]));
        }
        assert!(may_use(copy, &[KIM], &[original]));
        // In einem anderen Projekt gelten vielleicht andere Rechte.
        assert!(!may_use(elsewhere, &[KIM], &[original]));
        assert!(!may_use(copy, &[], &[original, copy]));
        assert!(!changes.may_use_content(copy, content(2), &[ALEX].into(), |_, _| true));
    }

    fn id() -> impl Strategy<Value = Id> {
        (2..8_u128).prop_map(Id::from_u128)
    }

    /// Umzüge und neue Einträge von Kim und Zoe.
    fn some_change() -> impl Strategy<Value = Vec<ChangeContent>> {
        let author = prop_oneof![Just(KIM), Just(ZOE)];
        (author, id(), proptest::option::of(id()), any::<bool>()).prop_map(
            |(author, object, folder, is_new)| {
                if is_new {
                    create(author, object, folder)
                } else {
                    vec![place(author, object, folder)]
                }
            },
        )
    }

    proptest! {
        /// Was eine Person sieht, steht in ihrer Liste oder ist neu, und sie sieht auch jeden
        /// Ordner, in den andere es gelegt haben.
        #[test]
        fn visible_entries_lie_only_in_visible_folders(
            entries in vec((id(), proptest::option::of(id())), 0..6),
            changes in vec(some_change(), 0..8),
        ) {
            let access = list(&entries);
            let changes = changes.concat();
            for entry in (2..8).map(Id::from_u128) {
                if !sees(&changes, ALEX, &access, entry) {
                    continue;
                }
                let of_entry = || changes.iter().filter(|one| one.object.object == entry);
                prop_assert!(
                    access.entries.contains_key(&entry)
                        || of_entry().any(|one| one.seen.is_empty())
                );
                for one in of_entry() {
                    match &one.action {
                        Action::Set { value: Value::Id(folder), .. } => {
                            prop_assert!(sees(&changes, ALEX, &access, *folder));
                        }
                        Action::Set { value: Value::Empty, .. } => prop_assert!(false),
                        _ => {}
                    }
                }
            }
        }

        /// Die Reihenfolge, in der Änderungen ankommen, ist egal.
        #[test]
        fn order_does_not_matter(changes in vec(some_change(), 0..8)) {
            let forward = changes.concat();
            let mut backward = forward.clone();
            backward.reverse();
            prop_assert_eq!(all(&forward), all(&backward));
        }
    }
}
