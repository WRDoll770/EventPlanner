use super::*;
use crate::{
    Account, Action, Answer, Attachment, Change, ChatTarget, Choice, ConflictView, Field, FileName,
    FileNode, InitialSetup, ModelField, PermissionSet, Project, Scope, Value,
};

mod file_conflicts;
mod plugins;

const KIM: Id = Id::from_u128(0x10);
const ALEX: Id = Id::from_u128(0x20);
const DEVICE: Id = Id::from_u128(0xa);
const CASE: ObjectRef = ObjectRef {
    project: Id::from_u128(10),
    object: Id::from_u128(2),
};
const NOON: u64 = 1_800_000_000_000;
const HOUR: u64 = 3_600_000;

fn at(millis: u64) -> WallTime {
    WallTime::from_unix_millis(millis)
}

fn person(id: Id, permissions: &[Permission]) -> Person {
    let permissions: PermissionSet = permissions.iter().copied().collect();
    Person::from_local_login(Account::new(id, permissions), &InitialSetup::open())
}

/// Der gespeicherte Stand des Hauptservers.
#[derive(Default)]
struct Server {
    is_shared: bool,
    is_recipient_deleted: bool,
    content: ContentOrigin,
    is_genuine: bool,
    history: History,
    decisions: Decisions,
    may_resolve: BTreeSet<Id>,
    access: ProjectAccess,
    latest: Option<Timestamp>,
}

impl Server {
    fn receive(
        &mut self,
        person: Person,
        entry: Entry,
        now: WallTime,
    ) -> Result<Accepted, NotAccepted> {
        let known = Known {
            is_shared: self.is_shared,
            is_recipient_deleted: self.is_recipient_deleted,
            contents: std::slice::from_ref(&self.content),
            is_genuine: self.is_genuine,
            history: &self.history,
            decisions: &self.decisions,
            may_resolve: &self.may_resolve,
            access: self.access,
            latest: self.latest,
        };
        let accepted = judge(person, entry, now, known)?;
        self.latest = self.latest.max(Some(accepted.entry.timestamp()));
        match accepted.entry.clone() {
            Entry::Change(content) => {
                if accepted.may_resolve {
                    self.may_resolve.insert(content.id);
                }
                self.history.insert(Change {
                    content,
                    signature: None,
                });
            }
            Entry::Decision(decision) => self.decisions.insert_confirmed(decision),
        }
        Ok(accepted)
    }
}

fn change(id: u128, author: Id, millis: u64, value: &str) -> ChangeContent {
    ChangeContent {
        timestamp: Timestamp::from_parts(at(millis), 0, DEVICE),
        id: Id::from_u128(id),
        author,
        object: CASE,
        action: Action::Set {
            field: Field::new("title"),
            value: Value::Text(value.into()),
        },
        seen: BTreeSet::new(),
        seen_decisions: BTreeSet::new(),
    }
}

#[test]
fn change_needs_the_permission_to_edit_projects() {
    let entry = Entry::Change(change(1, ALEX, NOON, "Kiste"));
    let others = [
        Permission::ViewAllFiles,
        Permission::EditMaterial,
        Permission::ResolveConflicts,
    ];
    let refusal = Refusal::MissingPermission(Permission::EditProjects);
    assert_eq!(
        Server::default().receive(person(ALEX, &others), entry.clone(), at(NOON)),
        Err(refusal.into())
    );
    assert_eq!(
        refusal.to_string(),
        "Dafür fehlt das Recht „Projekte schreiben“"
    );

    let alex = person(ALEX, &[Permission::EditProjects]);
    let accepted = Server::default().receive(alex, entry.clone(), at(NOON));
    let expected = Accepted {
        written_at: entry.timestamp(),
        entry,
        may_resolve: false,
    };
    assert_eq!(accepted, Ok(expected));
}

#[test]
fn every_area_has_its_own_permission_to_write() {
    let material = Entry::Change(ChangeContent {
        object: crate::StockItem::object(Id::from_u128(2)),
        ..change(1, ALEX, NOON, "Kabel")
    });
    let page = Entry::Change(ChangeContent {
        object: crate::WikiPage::object(Id::from_u128(2)),
        ..change(1, ALEX, NOON, "Hazer")
    });
    let greeting = crate::ChatTarget::Project(Id::from_u128(10));
    let message = Entry::Change(ChangeContent {
        object: crate::ChatMessage::object(Id::from_u128(3)),
        action: crate::ChatMessage::create(greeting, "Hallo", &[]).unwrap(),
        ..change(1, ALEX, NOON, "")
    });
    let to_kim = crate::ChatTarget::Person(KIM);
    let direct = Entry::Change(ChangeContent {
        object: crate::ChatMessage::object(Id::from_u128(3)),
        action: crate::ChatMessage::create(to_kim, "Hallo", &[]).unwrap(),
        ..change(1, ALEX, NOON, "")
    });
    let folder = Entry::Change(ChangeContent {
        action: FileNode::create_folder(&FileName::new("Licht").unwrap(), None).remove(0),
        ..change(1, ALEX, NOON, "")
    });
    let project = Entry::Change(change(1, ALEX, NOON, "Kiste"));
    let plugin = Entry::Change(ChangeContent {
        object: crate::Plugin::object(Id::from_u128(4711)),
        action: plugins::set(crate::PluginField::Title.to_field(), "Farbkreis"),
        ..change(1, ALEX, NOON, "")
    });
    for (entry, needed) in [
        (plugin, Permission::WritePlugins),
        (gdtf_file(1, ALEX), Permission::WriteGdtf),
        (message, Permission::WriteChat),
        (direct, Permission::WriteDirect),
        (folder, Permission::WriteFiles),
        (material, Permission::EditMaterial),
        (page, Permission::EditWiki),
        (project, Permission::EditProjects),
    ] {
        for permission in Permission::ALL {
            let alex = person(ALEX, &[permission]);
            let mut server = Server {
                content: ContentOrigin::Own,
                is_genuine: true,
                ..Server::default()
            };
            let result = server.receive(alex, entry.clone(), at(NOON));
            if permission == needed {
                assert!(result.is_ok(), "{permission:?}");
            } else {
                assert_eq!(result, Err(Refusal::MissingPermission(needed).into()));
            }
        }
    }
}

/// Für eine Löschung zählt, was für eine Nachricht es war.
#[test]
fn deleting_a_message_needs_the_right_for_its_chat() {
    for (target, needed) in [
        (crate::ChatTarget::Project(KIM), Permission::WriteChat),
        (crate::ChatTarget::Person(KIM), Permission::WriteDirect),
    ] {
        let mut server = Server::default();
        let object = crate::ChatMessage::object(Id::from_u128(3));
        let write = ChangeContent {
            object,
            action: crate::ChatMessage::create(target, "Hallo", &[]).unwrap(),
            ..change(1, ALEX, NOON, "")
        };
        let everything = person(ALEX, &Permission::ALL);
        server
            .receive(everything, Entry::Change(write), at(NOON))
            .unwrap();
        let delete = Entry::Change(ChangeContent {
            object,
            action: Action::Delete,
            ..change(2, ALEX, NOON + 1, "")
        });
        let others: Vec<_> = Permission::ALL
            .into_iter()
            .filter(|other| *other != needed)
            .collect();
        assert_eq!(
            server.receive(person(ALEX, &others), delete.clone(), at(NOON + 1)),
            Err(Refusal::MissingPermission(needed).into())
        );
        let accepted = server.receive(person(ALEX, &[needed]), delete, at(NOON + 1));
        assert!(accepted.is_ok());
    }
}

#[test]
fn messages_to_deleted_accounts_are_refused() {
    let alex = person(ALEX, &[Permission::WriteChat, Permission::WriteDirect]);
    let write = |target| {
        Entry::Change(ChangeContent {
            object: crate::ChatMessage::object(Id::from_u128(3)),
            action: crate::ChatMessage::create(target, "Hallo", &[]).unwrap(),
            ..change(1, ALEX, NOON, "")
        })
    };
    let to_kim = write(crate::ChatTarget::Person(KIM));
    let to_all = write(crate::ChatTarget::Project(Id::from_u128(10)));
    let send = |entry: &Entry, is_recipient_deleted| {
        let mut server = Server {
            is_recipient_deleted,
            ..Server::default()
        };
        server.receive(alex, entry.clone(), at(NOON)).map(drop)
    };
    assert_eq!(send(&to_kim, false), Ok(()));
    assert_eq!(send(&to_kim, true), Err(Refusal::RecipientDeleted.into()));
    assert_eq!(send(&to_all, true), Ok(()));
}

#[test]
fn author_must_be_the_signed_in_person() {
    // Auch dann, wenn die angemeldete Person alles darf.
    let kim = person(KIM, &Permission::ALL);
    let entry = Entry::Change(change(1, ALEX, NOON, "Kiste"));
    assert_eq!(
        Server::default().receive(kim, entry, at(NOON)),
        Err(NotAccepted::WrongAuthor)
    );
}

#[test]
fn server_decides_who_may_resolve_conflicts() {
    let kim = person(KIM, &Permission::ALL);
    let entry = Entry::Change(change(1, KIM, NOON, "Kiste"));
    let accepted = Server::default().receive(kim, entry, at(NOON)).unwrap();
    assert!(accepted.may_resolve);
}

#[test]
fn time_from_the_future_is_corrected_and_the_original_stays_known() {
    let alex = person(ALEX, &[Permission::EditProjects]);
    let mut server = Server::default();
    let first = Entry::Change(change(1, ALEX, NOON + HOUR, "falsche Uhr"));
    let accepted = server.receive(alex, first.clone(), at(NOON)).unwrap();
    assert_eq!(accepted.entry.timestamp().time(), at(NOON));
    assert_eq!(accepted.original(), first);

    // Die zweite kennt die erste noch mit der falschen Zeit und bleibt neuer.
    let mut second = change(2, ALEX, NOON + HOUR + 1, "auch falsch");
    second.seen.insert(Id::from_u128(1));
    let second = server.receive(alex, Entry::Change(second), at(NOON));
    assert!(second.unwrap().entry.timestamp() > accepted.entry.timestamp());
    let state = server.history.object_state(CASE).unwrap();
    let title = &state.fields[&Field::new("title")];
    assert_eq!(title.current.id, Id::from_u128(2));
    assert!(title.concurrent.is_empty());

    // Wer danach mit richtiger Uhr schreibt, gewinnt sofort.
    let third = Entry::Change(change(3, ALEX, NOON + 1, "richtig"));
    server.receive(alex, third, at(NOON + 1)).unwrap();
    let state = server.history.object_state(CASE).unwrap();
    let title = &state.fields[&Field::new("title")];
    assert_eq!(title.current.id, Id::from_u128(3));
}

#[test]
fn only_the_first_decision_counts() {
    let everything = [
        Permission::ReadProjects,
        Permission::EditProjects,
        Permission::ResolveConflicts,
    ];
    let kim = person(KIM, &everything);
    let alex = person(ALEX, &everything);
    let mut server = Server::default();
    for (id, person, author) in [(1, kim, KIM), (2, alex, ALEX)] {
        let entry = Entry::Change(change(
            id,
            author,
            NOON + id as u64,
            "x".repeat(id as usize).as_str(),
        ));
        server.receive(person, entry, at(NOON + HOUR)).unwrap();
    }

    let decide = |server: &Server, author: Id| {
        let may_resolve = |change: &ChangeContent| server.may_resolve.contains(&change.id);
        let view = ConflictView::new(&server.history, &server.decisions, &may_resolve);
        let state = view.object(CASE).unwrap();
        let choice = state.answer(&Answer::KeepMine, author).unwrap().remove(0);
        let decision = view.decide(choice, at(NOON + 3 * HOUR), DEVICE, author);
        Entry::Decision(decision.unwrap())
    };
    let (by_kim, by_alex) = (decide(&server, KIM), decide(&server, ALEX));

    let without = person(KIM, &[Permission::EditProjects]);
    assert_eq!(
        server.receive(without, by_kim.clone(), at(NOON + HOUR)),
        Err(Refusal::MissingPermission(Permission::ResolveConflicts).into())
    );
    // Wer nicht lesen darf, was zur Wahl steht, entscheidet auch nicht.
    let blind = person(
        KIM,
        &[Permission::EditProjects, Permission::ResolveConflicts],
    );
    assert_eq!(
        server.receive(blind, by_kim.clone(), at(NOON + HOUR)),
        Err(Refusal::MissingPermission(Permission::ReadProjects).into())
    );
    // Auch bei Entscheidungen gilt keine Zeit aus der Zukunft.
    let accepted = server.receive(kim, by_kim, at(NOON + HOUR)).unwrap();
    assert_eq!(accepted.entry.timestamp().time(), at(NOON + HOUR));
    assert_eq!(
        server.receive(alex, by_alex, at(NOON + HOUR)),
        Err(Refusal::AlreadyDecided.into())
    );
}

/// Der Hauptserver vergisst durch ein Backup alles und bekommt es zurück.
#[test]
fn returned_decision_counts_unless_someone_answered_again() {
    let everything = [
        Permission::ReadProjects,
        Permission::EditProjects,
        Permission::ResolveConflicts,
    ];
    let (kim, alex) = (person(KIM, &everything), person(ALEX, &everything));
    let changes = |server: &mut Server, changes: &[(u128, Person)]| {
        for (id, person) in changes {
            let author = person.account().id();
            let entry = change(*id, author, NOON + *id as u64, &id.to_string());
            let entry = Entry::Change(entry);
            server.receive(*person, entry, at(NOON + HOUR)).unwrap();
        }
    };
    let decide = |server: &Server, author: Id| {
        let may_resolve = |change: &ChangeContent| server.may_resolve.contains(&change.id);
        let view = ConflictView::new(&server.history, &server.decisions, &may_resolve);
        let state = view.object(CASE).unwrap();
        let choice = state.answer(&Answer::KeepMine, author).unwrap().remove(0);
        let decision = view.decide(choice, at(NOON + HOUR), DEVICE, author);
        Entry::Decision(decision.unwrap())
    };
    let readmit_to = |server: &Server, accepted: &Accepted| {
        let known = Known {
            is_shared: server.is_shared,
            is_recipient_deleted: server.is_recipient_deleted,
            contents: std::slice::from_ref(&server.content),
            is_genuine: false,
            history: &server.history,
            decisions: &server.decisions,
            may_resolve: &server.may_resolve,
            access: server.access,
            latest: server.latest,
        };
        readmit(accepted.clone(), known)
    };
    let mut before = Server::default();
    changes(&mut before, &[(1, kim), (2, alex)]);
    let decision = decide(&before, KIM);
    let decided = before.receive(kim, decision, at(NOON + 2 * HOUR)).unwrap();

    // Inzwischen steht noch etwas zur Wahl. Eine neue Entscheidung wäre veraltet,
    // die schon getroffene gilt trotzdem.
    let mut after = Server::default();
    changes(&mut after, &[(1, kim), (2, alex), (3, alex)]);
    assert_eq!(
        after.receive(kim, decided.original(), at(NOON + 2 * HOUR)),
        Err(Refusal::Outdated.into())
    );
    assert_eq!(readmit_to(&after, &decided), Ok(decided.clone()));

    let again = decide(&after, ALEX);
    after.receive(alex, again, at(NOON + 2 * HOUR)).unwrap();
    assert_eq!(
        readmit_to(&after, &decided),
        Err(Refusal::AlreadyDecided.into())
    );
}

#[test]
fn decision_about_something_unknown_is_outdated() {
    let decision = Decision {
        timestamp: Timestamp::from_parts(at(NOON), 0, DEVICE),
        author: KIM,
        choice: crate::Choice {
            conflict: Id::from_u128(9),
            object: CASE,
            scope: crate::Scope::Deletion,
            contenders: [Id::from_u128(1), Id::from_u128(2)].into(),
            keep: Id::from_u128(1),
        },
    };
    let kim = person(KIM, &Permission::ALL);
    assert_eq!(
        Server::default().receive(kim, Entry::Decision(decision), at(NOON)),
        Err(Refusal::Outdated.into())
    );
}

/// Die Regel gilt für jeden Eintrag zu einer Datei, die es schon gibt.
#[test]
fn existing_files_need_access() {
    let editor = person(
        KIM,
        &[
            Permission::ReadFiles,
            Permission::WriteFiles,
            Permission::ResolveConflicts,
        ],
    );
    // Ohne „Dateien lesen“ hilft auch eine Freigabe nicht.
    let blind = person(KIM, &[Permission::WriteFiles, Permission::ViewAllFiles]);
    let sees_all = person(
        KIM,
        &[
            Permission::ReadFiles,
            Permission::WriteFiles,
            Permission::ViewAllFiles,
        ],
    );
    let set = |id, field: &str| {
        let mut content = change(id, KIM, NOON, "Plan.pdf");
        content.action = Action::Set {
            field: Field::new(field),
            value: Value::Text("Plan.pdf".into()),
        };
        content
    };
    let mut delete = change(3, KIM, NOON, "");
    delete.action = Action::Delete;
    let decision = Decision {
        timestamp: Timestamp::from_parts(at(NOON), 0, DEVICE),
        author: KIM,
        choice: Choice {
            conflict: Id::from_u128(1),
            object: CASE,
            scope: Scope::Deletion,
            contenders: BTreeSet::new(),
            keep: Id::from_u128(1),
        },
    };
    for field in ["file.name", "folder.name"] {
        let mut server = Server::default();
        // Anlegen darf jeder, der Dateien schreiben darf.
        server
            .receive(editor, Entry::Change(set(1, field)), at(NOON))
            .unwrap();
        // Auch ein Feld, das nicht zu Dateien gehört, ändert die Datei.
        for entry in [
            Entry::Change(set(2, field)),
            Entry::Change(set(2, "title")),
            Entry::Change(delete.clone()),
            Entry::Decision(decision.clone()),
        ] {
            let refused = server.receive(editor, entry, at(NOON));
            assert_eq!(refused, Err(Refusal::FileNotShared.into()));
        }
        let accepted = server.receive(sees_all, Entry::Change(set(4, field)), at(NOON));
        assert!(accepted.is_ok());
        server.is_shared = true;
        let refused = server.receive(blind, Entry::Change(set(5, field)), at(NOON));
        assert_eq!(refused, Err(Refusal::FileNotShared.into()));
        for entry in [Entry::Change(set(5, field)), Entry::Change(delete.clone())] {
            assert!(server.receive(editor, entry, at(NOON)).is_ok());
        }
    }
}

/// Sonst verschwände eine Aufgabe bei allen, die sie bisher sehen.
#[test]
fn nothing_else_turns_into_a_file() {
    let kim = person(KIM, &Permission::ALL);
    let mut server = Server {
        is_shared: true,
        ..Server::default()
    };
    let task = change(1, KIM, NOON, "Aufgabe");
    server.receive(kim, Entry::Change(task), at(NOON)).unwrap();
    let mut hide = change(2, KIM, NOON, "");
    hide.action = Action::Set {
        field: Field::new("file.name"),
        value: Value::Empty,
    };
    let refused = server.receive(kim, Entry::Change(hide), at(NOON));
    assert_eq!(refused, Err(Refusal::DuplicateId.into()));
}

/// Ohne Leserecht verschwindet die Datei schon nach der ersten Änderung. Sie muss
/// trotzdem ihren Namen und ihren Ordner bekommen.
#[test]
fn who_only_writes_can_finish_a_new_file() {
    let writer = |id| person(id, &[Permission::WriteFiles]);
    let name = |text| FileName::new(text).unwrap();
    let content = FileContent {
        hash: [7; 32],
        size: 3,
    };
    let actions = FileNode::create_file(&name("Plan.pdf"), Some(ALEX), content);
    let entry = |id, author, action: &Action| {
        Entry::Change(ChangeContent {
            action: action.clone(),
            ..change(id, author, NOON, "")
        })
    };
    let mut server = Server {
        content: ContentOrigin::Own,
        ..Server::default()
    };
    let hidden = Err(Refusal::FileNotShared.into());
    let [first, rest @ ..] = &actions[..] else {
        panic!("{actions:?}");
    };
    server
        .receive(writer(KIM), entry(1, KIM, first), at(NOON))
        .unwrap();
    for (id, action) in (2..).zip(rest) {
        // Jemand anderes darf die Datei nicht fertig machen.
        let foreign = server.receive(writer(ALEX), entry(20 + id, ALEX, action), at(NOON));
        assert_eq!(foreign, hidden);
        server
            .receive(writer(KIM), entry(id, KIM, action), at(NOON))
            .unwrap();
    }
    // Fertig: Danach lässt sich nichts mehr ändern.
    for (id, action) in (10..).zip(actions.iter().chain([&Action::Delete])) {
        let again = server.receive(writer(KIM), entry(id, KIM, action), at(NOON));
        assert_eq!(again, hidden);
    }
}

/// Alles im Projekt ist verboten.
const NOTHING: ProjectAccess = ProjectAccess::exactly(PermissionSet::EMPTY);

/// Eine Datei in einem anderen Projekt als [`CASE`].
fn elsewhere(access: ProjectAccess, is_shared: bool) -> FilePlace {
    FilePlace {
        project: Id::from_u128(77),
        access,
        is_shared,
    }
}

/// Ein Inhalt, der als nicht freigegebene Datei oder als Modell in anderen Projekten
/// liegt, mit dem, was dort für die Person gilt.
fn in_projects(files: &[ProjectAccess], models: &[ProjectAccess]) -> ContentOrigin {
    ContentOrigin::InProjects {
        files: files
            .iter()
            .map(|access| elsewhere(*access, false))
            .collect(),
        models: models.to_vec(),
    }
}

#[test]
fn file_content_must_be_uploaded_or_already_visible() {
    let editor = person(KIM, &[Permission::ReadFiles, Permission::WriteFiles]);
    let sees_all = person(
        KIM,
        &[
            Permission::ReadFiles,
            Permission::WriteFiles,
            Permission::ViewAllFiles,
            Permission::DownloadFiles,
        ],
    );
    let name = FileName::new("Plan.pdf").unwrap();
    let content = FileContent {
        hash: [7; 32],
        size: 3,
    };
    let mut set_content = change(1, KIM, NOON, "");
    set_content.action = FileNode::create_file(&name, None, content).remove(0);
    assert_eq!(FileContent::of_change(&set_content), Some(content));

    let missing = Err(Refusal::ContentMissing.into());
    let hidden = |access| in_projects(&[access], &[]);
    let model = |access| in_projects(&[], &[access]);
    let general = ProjectAccess::GENERAL;
    let grants = |permission| ProjectAccess {
        granted: [permission].into_iter().collect(),
        ..general
    };
    let views_and_downloads = ProjectAccess {
        granted: [Permission::ViewAllFiles, Permission::DownloadFiles]
            .into_iter()
            .collect(),
        ..general
    };
    let reads_projects = person(KIM, &[Permission::WriteFiles, Permission::ReadProjects]);
    for (origin, person, allowed) in [
        (ContentOrigin::Unknown, editor, false),
        (ContentOrigin::Unknown, sees_all, false),
        (hidden(general), editor, false),
        (hidden(general), sees_all, true),
        // Im Projekt des Inhalts ist es verboten, die allgemeinen Rechte helfen nicht.
        (hidden(NOTHING), sees_all, false),
        (hidden(ProjectAccess::OWNER), editor, true),
        // Ein Recht von hier und eins von dort ergeben zusammen beide.
        (hidden(views_and_downloads), editor, true),
        // Nur ansehen genügt in einem anderen Projekt nicht.
        (hidden(grants(Permission::ViewAllFiles)), editor, false),
        (hidden(views_and_downloads), reads_projects, false),
        // Ein Modell sieht, wer das Projekt lesen darf, in dem es liegt.
        (model(general), sees_all, false),
        (model(general), reads_projects, true),
        (model(NOTHING), reads_projects, false),
        (model(grants(Permission::ReadProjects)), sees_all, true),
        // Liegt er in mehreren Projekten, genügt eins davon.
        (in_projects(&[NOTHING, general], &[]), sees_all, true),
        (
            in_projects(&[ProjectAccess::OWNER], &[NOTHING]),
            editor,
            true,
        ),
        (ContentOrigin::Own, editor, true),
    ] {
        // Für eine neue Datei und für eine neue Fassung gilt dasselbe.
        for is_new in [true, false] {
            let mut server = Server {
                is_shared: true,
                ..Server::default()
            };
            if !is_new {
                let mut rename = change(2, KIM, NOON, "");
                rename.action = FileNode::create_file(&name, None, content).remove(1);
                let renamed = server.receive(person, Entry::Change(rename), at(NOON));
                assert!(renamed.is_ok(), "ein Name braucht keinen Inhalt");
            }
            server.content = origin.clone();
            let result = server.receive(person, Entry::Change(set_content.clone()), at(NOON));
            if allowed {
                assert!(result.is_ok(), "{origin:?}");
            } else {
                assert_eq!(result, missing, "{origin:?}");
            }
        }
    }
}

const SPOT: FileContent = FileContent {
    hash: [7; 32],
    size: 3,
};

/// Bringt eine Datei in die GDTF-Ablage.
fn gdtf_file(id: u128, author: Id) -> Entry {
    let details = crate::GdtfDetails::new("", "Beispiel", "Spot 1", "", []).unwrap();
    Entry::Change(ChangeContent {
        object: crate::GdtfFile::object(SPOT),
        action: crate::GdtfFile::add(&History::default(), SPOT, &details).remove(0),
        ..change(id, author, NOON, "")
    })
}

#[test]
fn gdtf_file_must_be_uploaded_and_genuine() {
    let kim = person(KIM, &[Permission::WriteGdtf]);
    // Wer nur die Prüfsumme kennt, erfährt nicht, ob die Angaben stimmen.
    let hidden = in_projects(&[ProjectAccess::GENERAL], &[]);
    for (content, is_genuine, expected) in [
        (ContentOrigin::Own, true, None),
        (ContentOrigin::Own, false, Some(Refusal::InvalidGdtf)),
        (hidden.clone(), true, Some(Refusal::ContentMissing)),
        (hidden, false, Some(Refusal::ContentMissing)),
        (ContentOrigin::Unknown, true, Some(Refusal::ContentMissing)),
        (ContentOrigin::Unknown, false, Some(Refusal::ContentMissing)),
    ] {
        let mut server = Server {
            content: content.clone(),
            is_genuine,
            ..Server::default()
        };
        let result = server.receive(kim, gdtf_file(1, KIM), at(NOON));
        assert_eq!(result.err(), expected.map(Into::into), "{content:?}");
    }
}

#[test]
fn gdtf_library_takes_nothing_but_files() {
    let kim = person(KIM, &Permission::ALL);
    let Entry::Change(file) = gdtf_file(1, KIM) else {
        unreachable!()
    };
    let text = |text: &str| Action::Set {
        field: crate::GdtfFile::field(),
        value: Value::Text(text.into()),
    };
    let other_field = Action::Set {
        field: Field::new("title"),
        value: Value::Text("Spot".into()),
    };
    let empty = Action::Set {
        field: crate::GdtfFile::field(),
        value: Value::Empty,
    };
    let wrong_id = crate::GdtfFile::object_with_id(Id::from_u128(9));
    for (object, action) in [
        (wrong_id, file.action.clone()),
        (file.object, text("Spot")),
        (file.object, other_field),
        (file.object, empty),
    ] {
        let mut server = Server {
            content: ContentOrigin::Own,
            is_genuine: true,
            ..Server::default()
        };
        let entry = Entry::Change(ChangeContent {
            object,
            action,
            ..file.clone()
        });
        let result = server.receive(kim, entry.clone(), at(NOON));
        assert_eq!(result, Err(Refusal::InvalidGdtf.into()), "{entry:?}");
    }
}

#[test]
fn deleting_a_gdtf_file_needs_its_own_right() {
    let mut server = Server {
        content: ContentOrigin::Own,
        is_genuine: true,
        ..Server::default()
    };
    let kim = person(KIM, &[Permission::WriteGdtf]);
    assert!(server.receive(kim, gdtf_file(1, KIM), at(NOON)).is_ok());
    server.is_genuine = false;
    server.content = ContentOrigin::Unknown;
    let entry = |id, action| {
        Entry::Change(ChangeContent {
            object: crate::GdtfFile::object(SPOT),
            action,
            ..change(id, KIM, NOON + 1, "")
        })
    };
    // Auch wer sie selbst hochgeladen hat, darf sie nicht deshalb löschen.
    let refusal = Refusal::MissingPermission(Permission::DeleteGdtf);
    let result = server.receive(kim, entry(2, Action::Delete), at(NOON + 1));
    assert_eq!(result, Err(refusal.into()));
    let deleter = person(KIM, &[Permission::DeleteGdtf]);
    let result = server.receive(deleter, entry(2, Action::Delete), at(NOON + 1));
    assert!(result.is_ok());

    let refusal = Refusal::MissingPermission(Permission::WriteGdtf);
    let result = server.receive(deleter, entry(3, Action::Restore), at(NOON + 1));
    assert_eq!(result, Err(refusal.into()));
    let result = server.receive(kim, entry(3, Action::Restore), at(NOON + 1));
    assert!(result.is_ok());
}

/// Zwei Leute zugleich: Eine lädt hoch, was die andere gerade löscht.
#[test]
fn uploader_may_confirm_an_unseen_deletion_of_a_gdtf_file() {
    let mut server = Server::default();
    let confirm = |id, person| {
        Entry::Change(ChangeContent {
            object: crate::GdtfFile::object(SPOT),
            action: crate::UnseenDeletion::acknowledge(person),
            ..change(id, person, NOON, "")
        })
    };
    let alex = person(ALEX, &[Permission::WriteGdtf]);
    assert!(server.receive(alex, confirm(1, ALEX), at(NOON)).is_ok());
    let reader = person(KIM, &[Permission::ReadGdtf]);
    assert_eq!(
        server.receive(reader, confirm(2, KIM), at(NOON)),
        Err(Refusal::MissingPermission(Permission::WriteGdtf).into())
    );
}

/// Die Ablage gehört zu keinem Projekt. Eine Rolle dort öffnet sie nicht und nimmt
/// auch nichts weg.
#[test]
fn project_roles_do_not_count_in_the_gdtf_library() {
    let all_in_project = ProjectAccess::exactly(Permission::ALL.into_iter().collect());
    let owner = ProjectAccess::OWNER;
    let nothing = ProjectAccess::exactly(PermissionSet::EMPTY);
    let writer = person(KIM, &[Permission::WriteGdtf]);
    let denied = Refusal::MissingPermission(Permission::WriteGdtf);
    for (person, access, expected) in [
        (person(KIM, &[]), all_in_project, Err(denied.into())),
        (person(KIM, &[]), owner, Err(denied.into())),
        (writer, nothing, Ok(())),
    ] {
        let mut server = Server {
            content: ContentOrigin::Own,
            is_genuine: true,
            access,
            ..Server::default()
        };
        let result = server.receive(person, gdtf_file(1, KIM), at(NOON));
        assert_eq!(result.map(drop), expected, "{access:?}");
    }
}

/// Allgemeine Rechte gelten auch im Projekt, solange sie dort nicht verboten sind.
/// Das gilt auch für das Recht zum Entscheiden.
#[test]
fn project_adds_to_general_rights_and_bans_win() {
    let edit = Permission::EditProjects;
    let set = |permissions: &[Permission]| permissions.iter().copied().collect();
    let access = |granted: &[Permission], revoked: &[Permission]| ProjectAccess {
        is_owner: false,
        granted: set(granted),
        revoked: set(revoked),
    };
    let all = person(KIM, &Permission::ALL);
    let none = person(KIM, &[]);
    let denied = Err(Refusal::MissingPermission(edit).into());
    for (person, access, expected) in [
        (none, ProjectAccess::OWNER, Ok(true)),
        (none, access(&[edit], &[]), Ok(false)),
        (all, access(&[edit], &[]), Ok(true)),
        (all, access(&[], &[Permission::ResolveConflicts]), Ok(false)),
        (all, ProjectAccess::GENERAL, Ok(true)),
        (all, access(&[], &[edit]), denied),
        (none, access(&[Permission::ReadProjects], &[]), denied),
        (none, ProjectAccess::GENERAL, denied),
    ] {
        let mut server = Server {
            access,
            ..Server::default()
        };
        let change = Entry::Change(change(1, KIM, NOON, "Ablauf"));
        let result = server.receive(person, change, at(NOON));
        assert_eq!(result.map(|accepted| accepted.may_resolve), expected);
    }
}

/// Mit einem Inhalt aus einem anderen Projekt helfen die Rechte im eigenen nicht.
#[test]
fn owners_get_no_hidden_content_from_other_projects() {
    let name = FileName::new("Plan.pdf").unwrap();
    let content = FileContent {
        hash: [7; 32],
        size: 3,
    };
    let mut change = change(1, KIM, NOON, "");
    change.action = FileNode::create_file(&name, None, content).remove(0);
    let mut server = Server {
        access: ProjectAccess::OWNER,
        content: in_projects(&[ProjectAccess::GENERAL], &[]),
        ..Server::default()
    };
    let result = server.receive(person(KIM, &[]), Entry::Change(change), at(NOON));
    assert_eq!(result, Err(Refusal::ContentMissing.into()));
}

#[test]
fn entries_know_their_project() {
    let history = History::default();
    let project = |entry: &Entry| entry.project(&history);
    assert_eq!(
        project(&Entry::Change(change(1, KIM, NOON, "x"))),
        Some(CASE.project)
    );
    for area in [STOCK, WIKI, crate::gdtf::GDTF, crate::plugin::PLUGINS] {
        let mut other = change(1, KIM, NOON, "x");
        other.object.project = area;
        assert_eq!(project(&Entry::Change(other)), None);
    }

    let gala = Id::from_u128(77);
    for (target, expected) in [
        (ChatTarget::Project(gala), Some(gala)),
        (ChatTarget::Person(ALEX), None),
    ] {
        let mut message = change(5, KIM, NOON, "");
        message.object = ChatMessage::object(Id::from_u128(6));
        message.action = ChatMessage::create(target, "Hallo", &[]).unwrap();
        assert_eq!(project(&Entry::Change(message.clone())), expected);

        // Beim Löschen steht das Ziel nur im Verlauf.
        let mut delete = change(7, KIM, NOON, "");
        delete.object = message.object;
        delete.action = Action::Delete;
        let delete = Entry::Change(delete);
        assert_eq!(project(&delete), None);
        let mut known = History::default();
        known.insert(Change {
            content: message,
            signature: None,
        });
        assert_eq!(delete.project(&known), expected);
    }
}

/// Admins sehen jede Datei. Zum Modell wird davon aber nur, was für sie freigegeben ist.
#[test]
fn admins_see_every_content_but_open_only_models() {
    let mut setup = InitialSetup::open();
    setup.complete(KIM).unwrap();
    let admin = Person::from_local_login(Account::new(KIM, PermissionSet::EMPTY), &setup);
    let hidden = in_projects(&[NOTHING], &[]);
    assert!(hidden.allows(admin, CASE));
    assert!(!hidden.is_open_to(admin));
    assert!(in_projects(&[], &[NOTHING]).is_open_to(admin));
}

/// Wer eine Datei nur ansehen darf, bekommt sie auch über ein anderes Projekt, eine
/// Nachricht oder ein Modell nicht zum Speichern.
#[test]
fn seeing_a_file_is_not_enough_to_take_it_elsewhere() {
    let general = ProjectAccess::GENERAL;
    let read = Permission::ReadFiles;
    let download = Permission::DownloadFiles;
    let here = |access| FilePlace {
        project: CASE.project,
        ..elsewhere(access, true)
    };
    // Danach: im Projekt der neuen Datei verwenden, anderswo weitergeben.
    for (place, permissions, for_file, is_open) in [
        (elsewhere(general, true), &[read, download][..], true, true),
        (elsewhere(general, true), &[read], false, false),
        (elsewhere(general, true), &[download], false, false),
        (elsewhere(general, true), &[], false, false),
        (elsewhere(general, false), &[read, download], false, false),
        // Allgemein erlaubt, dort aber verboten, und umgekehrt.
        (elsewhere(NOTHING, true), &[read, download], false, false),
        (elsewhere(ProjectAccess::OWNER, true), &[], true, true),
        // Beim Kopieren im selben Projekt gewinnt niemand etwas.
        (here(general), &[read], true, false),
        (here(general), &[read, download], true, true),
        (here(general), &[download], false, false),
    ] {
        let person = person(KIM, permissions);
        let origin = ContentOrigin::InProjects {
            files: vec![place],
            models: Vec::new(),
        };
        let case = format!("{place:?} {permissions:?}");
        assert_eq!(origin.allows(person, CASE), for_file, "{case}");
        assert_eq!(origin.is_open_to(person), is_open, "{case}");
    }
}

/// Das Modell sehen alle, die das Projekt lesen dürfen. Mit einer fremden Prüfsumme
/// käme sonst jeder an eine Datei, die nicht für ihn freigegeben ist.
#[test]
fn model_needs_content_of_ones_own() {
    let content = FileContent {
        hash: [7; 32],
        size: 3,
    };
    let mut set_model = change(1, KIM, NOON, "");
    set_model.object = Project::object(CASE.project);
    set_model.action = Action::Set {
        field: ModelField::Model.to_field(),
        value: Value::Text(format!("{content} Halle.glb")),
    };
    let sees_all = person(KIM, &[Permission::EditProjects, Permission::ViewAllFiles]);
    let reads_projects = person(KIM, &[Permission::EditProjects, Permission::ReadProjects]);
    let missing = Err(Refusal::ContentMissing.into());
    let forbidden = Refusal::MissingPermission(Permission::EditProjects);
    for (origin, person, expected) in [
        (ContentOrigin::Unknown, sees_all, missing),
        (in_projects(&[ProjectAccess::OWNER], &[]), sees_all, missing),
        (ContentOrigin::Own, sees_all, Ok(())),
        // Ein anderes Modell geht nur, wenn man es sehen darf.
        (
            in_projects(&[], &[ProjectAccess::GENERAL]),
            sees_all,
            missing,
        ),
        (
            in_projects(&[], &[ProjectAccess::GENERAL]),
            reads_projects,
            Ok(()),
        ),
        // Dort gilt ein Eintrag, also helfen die allgemeinen Rechte nicht.
        (in_projects(&[], &[NOTHING]), reads_projects, missing),
        (in_projects(&[], &[ProjectAccess::OWNER]), sees_all, Ok(())),
        (ContentOrigin::Own, person(KIM, &[]), Err(forbidden.into())),
    ] {
        let mut server = Server {
            content: origin.clone(),
            ..Server::default()
        };
        let result = server.receive(person, Entry::Change(set_model.clone()), at(NOON));
        assert_eq!(result.map(drop), expected, "{origin:?}");
    }
}

/// Bei mehreren Anhängen zählt jeder für sich, egal in welcher Reihenfolge.
#[test]
fn every_attachment_must_be_open() {
    let gala = Id::from_u128(77);
    let attachment = Attachment {
        name: FileName::new("Halle.glb").unwrap(),
        content: FileContent {
            hash: [7; 32],
            size: 3,
        },
        voice: None,
    };
    let mut message = change(5, KIM, NOON, "");
    message.object = ChatMessage::object(Id::from_u128(6));
    let target = ChatTarget::Project(gala);
    message.action = ChatMessage::create(target, "", &[attachment.clone(), attachment]).unwrap();
    let writer = person(KIM, &[Permission::WriteChat]);
    let open = in_projects(&[], &[ProjectAccess::OWNER]);
    let hidden = in_projects(&[], &[NOTHING]);
    for (contents, is_sent) in [
        (&[open.clone(), ContentOrigin::Own][..], true),
        (&[open.clone(), hidden.clone()], false),
        (&[hidden, open], false),
        (&[ContentOrigin::Unknown, ContentOrigin::Own], false),
        (&[], false),
    ] {
        let known = Known {
            is_shared: false,
            is_recipient_deleted: false,
            contents,
            is_genuine: false,
            history: &History::default(),
            decisions: &Decisions::default(),
            may_resolve: &BTreeSet::new(),
            access: ProjectAccess::GENERAL,
            latest: None,
        };
        let result = judge(writer, Entry::Change(message.clone()), at(NOON), known);
        let expected = is_sent.then_some(()).ok_or(Refusal::ContentMissing.into());
        assert_eq!(result.map(drop), expected, "{contents:?}");
    }
}
