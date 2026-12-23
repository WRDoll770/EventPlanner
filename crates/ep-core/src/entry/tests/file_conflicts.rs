//! Wer über Konflikte an Dateien entscheidet: nur, wer das Recht dazu hat und die
//! Datei sehen darf.

use super::*;

const BEN: Id = Id::from_u128(0x30);
const PLAN: ObjectRef = CASE;
const LIST: ObjectRef = ObjectRef {
    object: Id::from_u128(3),
    ..CASE
};
const EDITOR: &[Permission] = &[Permission::ReadFiles, Permission::WriteFiles];
const RESOLVER: &[Permission] = &[
    Permission::ReadFiles,
    Permission::WriteFiles,
    Permission::ResolveConflicts,
];

fn admin(id: Id) -> Person {
    let mut setup = InitialSetup::open();
    setup.complete(id).unwrap();
    Person::from_local_login(Account::new(id, PermissionSet::EMPTY), &setup)
}

/// Der Hauptserver und die Freigaben seiner Dateien.
#[derive(Default)]
struct Files {
    server: Server,
    shares: BTreeSet<(ObjectRef, Id)>,
    /// Zählt Kennung und Zeit der Änderungen.
    last: u64,
}

impl Files {
    fn receive(&mut self, person: Person, entry: Entry) -> Result<Accepted, NotAccepted> {
        let access = (entry.object(), person.account().id());
        self.server.is_shared = self.shares.contains(&access);
        self.server.content = ContentOrigin::Own;
        self.server.receive(person, entry, at(NOON + HOUR))
    }

    /// Schreibt, ohne von anderen Änderungen als `seen` zu wissen.
    fn write(
        &mut self,
        person: Person,
        file: ObjectRef,
        action: Action,
        seen: &[Id],
    ) -> Result<Accepted, NotAccepted> {
        self.last += 1;
        let author = person.account().id();
        let entry = ChangeContent {
            object: file,
            action,
            seen: seen.iter().copied().collect(),
            ..change(self.last.into(), author, NOON + self.last, "")
        };
        self.receive(person, Entry::Change(entry))
    }

    /// Beide kennen dieselbe Datei und schreiben dann gleichzeitig, zuerst `older`.
    fn write_at_once(&mut self, file: ObjectRef, older: (Person, Action), newer: (Person, Action)) {
        let people = [older.0, newer.0].map(|person| (file, person.account().id()));
        self.shares.extend(people);
        self.write(older.0, file, version(0), &[]).unwrap();
        let first = Id::from_u128(self.last.into());
        for (person, action) in [older, newer] {
            self.write(person, file, action, &[first]).unwrap();
        }
    }

    fn with_view<T>(&self, read: impl FnOnce(ConflictView<'_>) -> T) -> T {
        let server = &self.server;
        let may_resolve = |change: &ChangeContent| server.may_resolve.contains(&change.id);
        read(ConflictView::new(
            &server.history,
            &server.decisions,
            &may_resolve,
        ))
    }

    fn is_open(&self, file: ObjectRef) -> bool {
        self.with_view(|view| view.object(file).unwrap().conflicts().next().is_some())
    }

    /// Die geltende Fassung.
    fn content(&self, file: ObjectRef) -> FileContent {
        self.with_view(|view| {
            let state = view.object(file).unwrap();
            let field = &state.fields[&Field::new("file.content")];
            FileContent::of_change(field.current).unwrap()
        })
    }

    fn is_deleted(&self, file: ObjectRef) -> bool {
        let state = self.server.history.object_state(file).unwrap();
        state.is_deleted()
    }

    /// `person` entscheidet sich für die Fassung von Ben.
    fn decide(&mut self, person: Person, file: ObjectRef) -> Result<Accepted, NotAccepted> {
        let author = person.account().id();
        let decision = self.with_view(|view| {
            let state = view.object(file).unwrap();
            let choice = state.conflicts().next().unwrap().keep_person(BEN).unwrap();
            view.decide(choice, at(NOON + HOUR), DEVICE, author)
                .unwrap()
        });
        self.receive(person, Entry::Decision(decision))
    }
}

fn numbered(number: u8) -> FileContent {
    FileContent {
        hash: [number; 32],
        size: 1,
    }
}

fn version(number: u8) -> Action {
    let name = FileName::new("Plan.pdf").unwrap();
    FileNode::create_file(&name, None, numbered(number)).remove(0)
}

#[test]
fn deciding_needs_the_permission_and_access() {
    let no_access = Err(Refusal::FileNotShared.into());
    let no_permission = Err(Refusal::MissingPermission(Permission::ResolveConflicts).into());
    // Wer nicht lesen darf, sieht die Datei auch mit Freigabe nicht.
    let writes_only = &[Permission::WriteFiles, Permission::ResolveConflicts];
    let sees_all = &[
        Permission::ResolveConflicts,
        Permission::ReadFiles,
        Permission::ViewAllFiles,
    ];
    for (decider, is_shared, expected) in [
        (person(KIM, RESOLVER), false, no_access),
        (person(KIM, RESOLVER), true, Ok(())),
        (person(KIM, sees_all), false, Ok(())),
        (person(KIM, EDITOR), true, no_permission),
        (person(KIM, writes_only), true, no_access),
        (admin(KIM), false, Ok(())),
    ] {
        let mut files = Files::default();
        files.write_at_once(
            PLAN,
            (person(BEN, EDITOR), version(1)),
            (person(ALEX, RESOLVER), version(2)),
        );
        if is_shared {
            files.shares.insert((PLAN, KIM));
        }
        let decided = files.decide(decider, PLAN).map(drop);
        assert_eq!(decided, expected, "{decider:?}, freigegeben: {is_shared}");
        // Nach einem Nein bleibt die Frage für andere offen.
        assert_eq!(files.is_open(PLAN), expected.is_err());
        let current = if expected.is_ok() { 1 } else { 2 };
        assert_eq!(files.content(PLAN), numbered(current));
    }
}

/// Ein Abgleich bringt zwei Fragen, jede Person beantwortet nur ihre.
#[test]
fn two_people_each_decide_about_their_own_file() {
    let (kim, alex) = (person(KIM, RESOLVER), person(ALEX, RESOLVER));
    let mut files = Files::default();
    for (file, resolver) in [(PLAN, kim), (LIST, alex)] {
        files.write_at_once(
            file,
            (person(BEN, EDITOR), version(1)),
            (resolver, version(2)),
        );
    }

    for (other, file) in [(alex, PLAN), (kim, LIST)] {
        let refused = files.decide(other, file);
        assert_eq!(refused, Err(Refusal::FileNotShared.into()));
    }
    assert!(files.is_open(PLAN) && files.is_open(LIST));

    files.decide(kim, PLAN).unwrap();
    assert!(!files.is_open(PLAN) && files.is_open(LIST));
    assert_eq!(files.content(PLAN), numbered(1));
    assert_eq!(files.content(LIST), numbered(2));
    files.decide(alex, LIST).unwrap();
    assert!(!files.is_open(LIST));
    assert_eq!(files.content(LIST), numbered(1));
}

#[test]
fn newest_version_counts_if_nobody_involved_may_decide() {
    let (ben, alex) = (person(BEN, EDITOR), person(ALEX, EDITOR));
    let mut files = Files::default();
    files.write_at_once(PLAN, (ben, version(1)), (alex, version(2)));
    assert!(!files.is_open(PLAN));
    assert_eq!(files.content(PLAN), numbered(2));

    // Gelöschtes bleibt gelöscht, auch wenn die neue Fassung jünger ist.
    files.write_at_once(LIST, (ben, Action::Delete), (alex, version(2)));
    assert!(!files.is_open(LIST));
    assert!(files.is_deleted(LIST));
}

/// Das Recht allein macht niemanden zum Beteiligten: Die Änderung kommt gar nicht
/// erst dazu, und es entsteht keine Frage.
#[test]
fn permission_without_access_raises_no_question() {
    let (ben, alex) = (person(BEN, EDITOR), person(ALEX, EDITOR));
    let mut files = Files::default();
    files.write_at_once(PLAN, (ben, version(1)), (alex, version(2)));
    let first = Id::from_u128(1);
    for action in [version(3), Action::Delete] {
        let refused = files.write(person(KIM, RESOLVER), PLAN, action, &[first]);
        assert_eq!(refused, Err(Refusal::FileNotShared.into()));
    }
    assert!(!files.is_open(PLAN));
    assert_eq!(files.content(PLAN), numbered(2));
    assert!(!files.is_deleted(PLAN));

    // Mit Freigabe entsteht dieselbe Frage sofort.
    files.shares.insert((PLAN, KIM));
    let accepted = files.write(person(KIM, RESOLVER), PLAN, version(3), &[first]);
    assert!(accepted.unwrap().may_resolve);
    assert!(files.is_open(PLAN));
}
