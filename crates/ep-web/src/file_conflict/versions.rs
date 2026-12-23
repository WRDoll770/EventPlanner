//! Bereitet die Fassungen auf, die bei einem Dateikonflikt zur Wahl stehen.

use ep_core::{
    Action, Choice, FileContent, FileField, FileName, FileNode, History, Id, ObjectRef, Scope,
    WallTime,
};
use ep_web_store::Snapshot;

use crate::labels::{object_kind, object_name, person_name};

/// Eine Fassung, die zur Wahl steht.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    /// Die Änderung, aus der sie stammt.
    pub change: Id,
    pub content: FileContent,
    /// Wer sie hochgeladen hat und wann.
    pub person: String,
    pub time: WallTime,
    /// Wer sie in einem früheren Konflikt gewählt hat, falls das jemand anderes war.
    pub chosen_by: Option<String>,
    /// Gilt sie bis zur Antwort?
    pub is_provisional: bool,
    /// Die Antwort „diese behalten“. Fehlt, wenn es nur darum geht, ob die Datei
    /// gelöscht bleibt.
    pub choice: Option<Choice>,
    /// Der Name der Person, so wie er in Dateinamen steht.
    author: String,
}

impl Version {
    /// Person und Zeitpunkt für einen Dateinamen, zum Beispiel
    /// „Kim, 2026-12-22 15.03.09“.
    pub fn addition(&self, written: impl Fn(WallTime) -> String) -> String {
        // Die Person kann beliebig heißen.
        let author = self.author.replace(['/', '\\'], "_");
        format!("{author}, {}", written(self.time))
    }
}

/// Eine offene Frage zum Inhalt einer Datei.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileConflict {
    pub file: ObjectRef,
    pub name: String,
    /// Zum Beispiel „Datei in Gala“.
    pub kind: String,
    /// Die älteste zuerst.
    pub versions: Vec<Version>,
    /// Es fehlen noch Änderungen, vielleicht klärt sich die Frage von selbst.
    pub is_incomplete: bool,
    /// Weitere offene Fragen zu dieser Datei, zum Beispiel zum Namen.
    pub other_questions: usize,
}

impl FileConflict {
    /// `None`, wenn über den Inhalt gerade niemand entscheiden muss.
    pub fn find(snapshot: &Snapshot, file: ObjectRef) -> Option<Self> {
        snapshot.view(|view| {
            let state = view.object(file)?;
            let of = |scope: &Scope| state.conflicts().find(|conflict| conflict.scope == *scope);
            let about_content = of(&Scope::Field(FileField::Content.of_file()));
            let conflict = about_content.or_else(|| of(&Scope::Deletion))?;
            let provisional = conflict.provisional().change;
            let mut versions: Vec<Version> = conflict
                .contenders
                .iter()
                .filter_map(|contender| {
                    let change = contender.change;
                    let is_other = contender.person != change.author;
                    let names = &snapshot.account.names;
                    Some(Version {
                        change: change.id,
                        content: content_of(&change.action)?,
                        person: person_name(&snapshot.account, change.author),
                        time: change.timestamp.time(),
                        chosen_by: is_other
                            .then(|| person_name(&snapshot.account, contender.person)),
                        is_provisional: change == provisional,
                        choice: about_content.and_then(|it| it.keep_change(change.id)),
                        author: names
                            .get(&change.author)
                            .cloned()
                            .unwrap_or_else(|| "Unbekannt".to_owned()),
                    })
                })
                .collect();
            versions.sort_by_key(|version| (version.time, version.change));
            (!versions.is_empty()).then(|| Self {
                file,
                name: object_name(&snapshot.current, file),
                kind: object_kind(&snapshot.current, file),
                versions,
                is_incomplete: !state.missing.is_empty(),
                other_questions: state.conflicts().count() - 1,
            })
        })
    }

    /// Unter diesem Namen landet eine Fassung bei den Downloads. `written` macht aus
    /// dem Zeitpunkt Text, der in Dateinamen erlaubt ist.
    pub fn download_name(&self, version: &Version, written: impl Fn(WallTime) -> String) -> String {
        FileName::with_addition(&self.name, &version.addition(written))
    }

    /// Was „Beide behalten“ bewirkt. `None`, wenn das hier nicht geht.
    pub fn keep_all(&self, written: impl Fn(WallTime) -> String) -> Option<KeepAll> {
        let kept = self.versions.iter().find(|one| one.is_provisional)?;
        let mut contents = vec![kept.content];
        let mut copies = Vec::new();
        for version in &self.versions {
            if !contents.contains(&version.content) {
                contents.push(version.content);
                let name = FileName::new(&self.download_name(version, &written)).ok()?;
                copies.push((name, version.content));
            }
        }
        Some(KeepAll {
            choice: kept.choice.clone()?,
            person: kept.person.clone(),
            copies,
        })
    }
}

/// Eine Fassung bleibt die Datei, jede andere wird eine eigene.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeepAll {
    /// Die vorläufig geltende bleibt, denn auf sie zeigen Freigaben und Links.
    pub choice: Choice,
    /// Von wem sie ist.
    pub person: String,
    pub copies: Vec<(FileName, FileContent)>,
}

impl KeepAll {
    /// Legt die eigenen Dateien neben der alten an. `ids` sind neue Kennungen, je
    /// Datei eine.
    pub fn create_copies(
        &self,
        history: &History,
        file: ObjectRef,
        ids: &[Id],
    ) -> Vec<(ObjectRef, Action)> {
        let folder = FileNode::find(history, file).and_then(|node| node.folder);
        self.copies
            .iter()
            .zip(ids)
            .flat_map(|((name, content), id)| {
                let copy = FileNode::object(file.project, *id);
                FileNode::create_file(name, folder, *content)
                    .into_iter()
                    .map(move |action| (copy, action))
            })
            .collect()
    }
}

fn content_of(action: &Action) -> Option<FileContent> {
    match action {
        Action::Set { field, value } if *field == FileField::Content.of_file() => {
            FileContent::read(value)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use ep_core::{Change, NodeKind};
    use ep_json::{Entry, SyncState};
    use ep_web_store::Account;

    use super::*;

    const GALA: Id = Id::from_u128(10);
    const KIM: Id = Id::from_u128(1);
    const ALEX: Id = Id::from_u128(2);
    const ROBIN: Id = Id::from_u128(3);
    const LIGHT: Id = Id::from_u128(20);

    fn file() -> ObjectRef {
        FileNode::object(GALA, Id::from_u128(21))
    }

    fn content(number: u8) -> FileContent {
        FileContent {
            hash: [number; 32],
            size: number.into(),
        }
    }

    fn written(time: WallTime) -> String {
        format!("um {}", time.as_unix_millis())
    }

    /// Kim darf Konflikte entscheiden. Alle kennen die erste Fassung, danach
    /// schreibt jede Person ohne Verbindung.
    fn snapshot(offline: &[(Id, Action)]) -> Snapshot {
        let mut known = History::default();
        let mut entries = Vec::new();
        let mut write = |history: &History, author, object, action| {
            let number = entries.len() as u64 + 1;
            let id = Id::from_u128(number.into());
            let now = WallTime::from_unix_millis(number);
            let content = history
                .next_change(id, now, author, author, object, action)
                .unwrap();
            let change = Change {
                content,
                signature: None,
            };
            entries.push(Entry {
                change: change.clone(),
                confirmed: true,
                may_resolve: author == KIM,
                state: SyncState::default(),
                receipt: None,
            });
            change
        };
        let name = |text| FileName::new(text).unwrap();
        let folder = FileNode::object(GALA, LIGHT);
        for action in FileNode::create_folder(&name("Licht"), None) {
            let change = write(&known, KIM, folder, action);
            known.insert(change);
        }
        for action in FileNode::create_file(&name("Plan.pdf"), Some(LIGHT), content(1)) {
            let change = write(&known, KIM, file(), action);
            known.insert(change);
        }
        for (author, action) in offline {
            write(&known, *author, file(), action.clone());
        }
        let names = [(KIM, "Kim"), (ALEX, "Alex/B")].map(|(id, name)| (id, name.to_owned()));
        let account = Account {
            id: Some(KIM),
            names: names.into(),
            ..Account::default()
        };
        Snapshot::new(account, entries, [])
    }

    fn upload(number: u8) -> Action {
        let known = snapshot(&[]).current;
        let node = FileNode::find(&known, file()).unwrap();
        let mut actions = node.replace_content(Some(&node), content(number)).unwrap();
        assert_eq!(actions.len(), 1);
        actions.remove(0)
    }

    #[test]
    fn both_versions_are_listed_with_the_oldest_first() {
        let snapshot = snapshot(&[(KIM, upload(2)), (ALEX, upload(3))]);
        let conflict = FileConflict::find(&snapshot, file()).unwrap();
        assert_eq!(
            (conflict.name.as_str(), conflict.other_questions),
            ("Plan.pdf", 0)
        );
        let shown: Vec<_> = (conflict.versions.iter())
            .map(|one| (one.person.as_str(), one.content, one.is_provisional))
            .collect();
        // Vorläufig gilt die Fassung der Person mit dem Recht, obwohl sie älter ist.
        let expected = [("Du", content(2), true), ("Alex/B", content(3), false)];
        assert_eq!(shown, expected);
        for version in &conflict.versions {
            assert_eq!(version.choice.as_ref().unwrap().keep, version.change);
        }
        let name = conflict.download_name(&conflict.versions[1], written);
        assert_eq!(name, "Plan (Alex_B, um 6).pdf");
    }

    #[test]
    fn keeping_all_turns_every_other_content_into_its_own_file() {
        let edits = [
            (ALEX, upload(3)),
            (KIM, upload(2)),
            // Derselbe Inhalt wie bei Alex braucht keine dritte Datei.
            (ROBIN, upload(3)),
            (ROBIN, upload(4)),
        ];
        let snapshot = snapshot(&edits);
        let conflict = FileConflict::find(&snapshot, file()).unwrap();
        let all = conflict.keep_all(written).unwrap();
        assert_eq!(all.person, "Du");
        let kept = &conflict.versions[1];
        assert_eq!((all.choice.keep, kept.content), (kept.change, content(2)));

        let ids = [30, 31].map(Id::from_u128);
        let mut history = snapshot.current.clone();
        for (number, (object, action)) in (0u64..).zip(all.create_copies(&history, file(), &ids)) {
            let id = Id::from_u128(u128::from(number) + 100);
            let now = WallTime::from_unix_millis(number + 100);
            let content = history
                .next_change(id, now, KIM, KIM, object, action)
                .unwrap();
            history.insert(Change {
                content,
                signature: None,
            });
        }
        let copies = ids.map(|id| FileNode::find(&history, FileNode::object(GALA, id)).unwrap());
        let names = copies.each_ref().map(|copy| copy.name.as_str());
        assert_eq!(
            names,
            ["Plan (Alex_B, um 5).pdf", "Plan (Unbekannt, um 8).pdf"]
        );
        for (copy, number) in copies.iter().zip([3, 4]) {
            assert_eq!(copy.folder, Some(LIGHT));
            assert_eq!(copy.kind, NodeKind::File(Some(content(number))));
        }
    }

    #[test]
    fn a_deleted_file_shows_the_version_that_was_not_known() {
        let snapshot = snapshot(&[(KIM, Action::Delete), (ALEX, upload(3))]);
        let conflict = FileConflict::find(&snapshot, file()).unwrap();
        assert_eq!(conflict.versions.len(), 1);
        assert_eq!(conflict.versions[0].content, content(3));
        assert_eq!(conflict.versions[0].choice, None);
        assert_eq!(conflict.keep_all(written), None);
    }

    #[test]
    fn without_a_question_about_the_content_there_is_nothing_to_show() {
        let rename = |name: &str| Action::Set {
            field: FileField::Name.of_file(),
            value: ep_core::Value::Text(name.to_owned()),
        };
        for edits in [
            vec![],
            vec![(KIM, upload(2))],
            vec![(ALEX, upload(2)), (ROBIN, upload(3))],
            vec![(KIM, rename("a")), (ALEX, rename("b"))],
            vec![(KIM, Action::Delete), (ALEX, rename("b"))],
        ] {
            assert_eq!(
                FileConflict::find(&snapshot(&edits), file()),
                None,
                "{edits:?}"
            );
        }
    }
}
