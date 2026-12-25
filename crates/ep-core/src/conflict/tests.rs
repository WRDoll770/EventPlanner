use proptest::{collection::vec, prelude::*};

use super::*;
use crate::{Account, Change, Denied, InitialSetup, Permission, PermissionSet, Person, Value};

mod unseen_deletion;

const ADMIN: Id = Id::from_u128(0x10);
const OTHER_ADMIN: Id = Id::from_u128(0x11);
const USER: Id = Id::from_u128(0x20);
const OTHER_USER: Id = Id::from_u128(0x21);
const CASE: ObjectRef = ObjectRef {
    project: Id::from_u128(1),
    object: Id::from_u128(2),
};
const NOON: u64 = 1_800_000_000_000;

fn id(value: u128) -> Id {
    Id::from_u128(value)
}

fn may_resolve_id(person: Id) -> bool {
    [ADMIN, OTHER_ADMIN].contains(&person)
}

fn may_resolve(change: &ChangeContent) -> bool {
    may_resolve_id(change.author)
}

fn person(person_id: Id) -> Person {
    let permissions: PermissionSet = may_resolve_id(person_id)
        .then_some(Permission::ResolveConflicts)
        .into_iter()
        .collect();
    Person::from_local_login(Account::new(person_id, permissions), &InitialSetup::open())
}

fn title(value: &str) -> Action {
    set("title", value)
}

fn set(field: &str, value: &str) -> Action {
    Action::Set {
        field: Field::new(field),
        value: Value::Text(value.into()),
    }
}

/// Ein Gerät mit einer Person. Es dient hier auch als Hauptserver.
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

    fn view(&self) -> ConflictView<'_> {
        ConflictView::new(&self.history, &self.decisions, &may_resolve)
    }

    fn case(&self) -> ResolvedObject<'_> {
        self.view().object(CASE).unwrap()
    }

    fn write(&mut self, change_id: u128, millis: u64, action: Action) {
        let now = WallTime::from_unix_millis(NOON + millis);
        let content = self
            .view()
            .next_change(id(change_id), now, self.person, self.person, CASE, action)
            .unwrap();
        self.history.insert(Change {
            content,
            signature: None,
        });
    }

    fn send(&self, to: &mut Self) {
        to.history
            .extend(self.history.iter().map(|(content, _)| Change {
                content: content.clone(),
                signature: None,
            }));
    }

    /// Gleicht mit dem Hauptserver ab. Entscheidungen kommen nur von dort.
    fn sync(&mut self, server: &mut Self) {
        self.send(server);
        server.send(self);
        self.decisions = server.decisions.clone();
    }

    fn decide(&self, answer: &Answer) -> Vec<Decision> {
        let now = WallTime::from_unix_millis(NOON);
        self.case()
            .answer(answer, self.person)
            .unwrap()
            .into_iter()
            .map(|choice| {
                self.view()
                    .decide(choice, now, self.person, self.person)
                    .unwrap()
            })
            .collect()
    }

    fn decide_one(&self, answer: &Answer) -> Decision {
        let mut decisions = self.decide(answer);
        assert_eq!(decisions.len(), 1);
        decisions.remove(0)
    }

    fn accept(&mut self, decision: &Decision) -> Result<(), Rejected> {
        self.decisions.accept(
            &self.history,
            &may_resolve,
            person(decision.author),
            decision.clone(),
        )
    }

    /// Geltende Änderung am Titel und die Änderungen, die zur Wahl stehen.
    fn title(&self) -> (Id, Vec<Id>) {
        let state = self.case();
        let field = &state.fields[&Field::new("title")];
        (
            field.current.id,
            field.conflict.as_ref().map(ids_of).unwrap_or_default(),
        )
    }

    fn deletion(&self) -> (bool, Vec<Id>) {
        let state = self.case();
        (
            state.is_deleted(),
            state
                .deletion_conflict
                .as_ref()
                .map(ids_of)
                .unwrap_or_default(),
        )
    }
}

fn ids_of(conflict: &Conflict<'_>) -> Vec<Id> {
    conflict.contenders.iter().map(|c| c.change.id).collect()
}

/// Alle schreiben ohne Verbindung und gleichen danach ab. Die Kennungen sind
/// 1, 2, 3 in der Reihenfolge der Liste, jede Änderung ist neuer als die davor.
fn offline(edits: &[(Id, Action)]) -> (Device, Vec<Device>) {
    let mut server = Device::new(id(0));
    let mut devices = Vec::new();
    for (number, (person, action)) in edits.iter().enumerate() {
        let mut device = Device::new(*person);
        device.write(number as u128 + 1, number as u64, action.clone());
        devices.push(device);
    }
    for _ in 0..2 {
        for device in &mut devices {
            device.sync(&mut server);
        }
    }
    (server, devices)
}

#[test]
fn between_users_the_newest_value_applies_without_a_question() {
    let (server, _) = offline(&[(USER, title("a")), (OTHER_USER, title("b"))]);
    assert_eq!(server.title(), (id(2), vec![]));
    assert_eq!(server.case().conflicts().count(), 0);
}

#[test]
fn admin_is_asked_and_their_value_applies_until_then() {
    // Der Stand des Nutzers ist neuer.
    let (server, devices) = offline(&[(ADMIN, title("admin")), (USER, title("nutzer"))]);
    assert_eq!(server.title(), (id(1), vec![id(2), id(1)]));

    let state = server.case();
    let conflict = state.conflicts().next().unwrap();
    assert_eq!(conflict.provisional().person, ADMIN);
    for device in &devices {
        assert_eq!(device.case(), state);
    }
}

#[test]
fn newest_value_of_the_admin_applies_provisionally() {
    let mut server = Device::new(id(0));
    let (mut a, mut b, mut user) = (Device::new(ADMIN), Device::new(ADMIN), Device::new(USER));
    a.write(1, 0, title("alt"));
    b.write(2, 1, title("neu"));
    user.write(3, 2, title("nutzer"));
    for device in [&mut a, &mut b, &mut user] {
        device.sync(&mut server);
    }
    assert_eq!(server.title(), (id(2), vec![id(3), id(2), id(1)]));
}

#[test]
fn nobody_is_asked_about_their_own_or_equal_values() {
    let (server, _) = offline(&[(ADMIN, title("a")), (ADMIN, title("b"))]);
    assert_eq!(server.title(), (id(2), vec![]));
    let (server, _) = offline(&[(ADMIN, title("gleich")), (USER, title("gleich"))]);
    assert_eq!(server.title(), (id(2), vec![]));
}

#[test]
fn known_change_and_other_field_are_no_conflict() {
    let (mut server, _) = offline(&[(ADMIN, title("a")), (USER, set("location", "Regal 4"))]);
    assert_eq!(server.case().conflicts().count(), 0);

    let mut user = Device::new(USER);
    user.sync(&mut server);
    user.write(3, 3, title("bewusst geändert"));
    user.sync(&mut server);
    assert_eq!(server.title(), (id(3), vec![]));
}

#[test]
fn answers_choose_the_expected_value_and_the_other_stays_available() {
    let edits = [(ADMIN, title("admin")), (USER, title("nutzer"))];
    let conflict = offline(&edits).0.case().conflicts().next().unwrap().id;
    for (answer, kept) in [
        (Answer::KeepMine, 1),
        (Answer::KeepUser(USER), 2),
        (Answer::KeepSpecific([(conflict, id(2))].into()), 2),
    ] {
        let (mut server, mut devices) = offline(&edits);
        let decision = devices[0].decide_one(&answer);
        assert_eq!(server.accept(&decision), Ok(()));
        for device in &mut devices {
            device.sync(&mut server);
            assert_eq!(device.title(), (id(kept), vec![]));
            let field = Field::new("title");
            assert_eq!(device.history.field_changes(CASE, &field).count(), 2);
        }
    }
}

#[test]
fn keep_specific_mixes_fields_and_leaves_the_rest_open() {
    let mut server = Device::new(id(0));
    let (mut admin, mut user) = (Device::new(ADMIN), Device::new(USER));
    for (number, field) in ["title", "location", "notes"].into_iter().enumerate() {
        admin.write(number as u128 + 1, 0, set(field, "admin"));
        user.write(number as u128 + 11, 0, set(field, "nutzer"));
    }
    user.sync(&mut server);
    admin.sync(&mut server);

    let conflict_of = |field: &str| {
        let state = admin.case();
        state.fields[&Field::new(field)]
            .conflict
            .as_ref()
            .unwrap()
            .id
    };
    let chosen = [
        (conflict_of("title"), id(1)),
        (conflict_of("location"), id(12)),
    ];
    for decision in admin.decide(&Answer::KeepSpecific(chosen.into())) {
        assert_eq!(server.accept(&decision), Ok(()));
    }
    let state = server.case();
    assert_eq!(state.fields[&Field::new("title")].current.id, id(1));
    assert_eq!(state.fields[&Field::new("location")].current.id, id(12));
    let open: Vec<_> = state.conflicts().map(|c| c.scope.clone()).collect();
    assert_eq!(open, [Scope::Field(Field::new("notes"))]);
}

#[test]
fn answer_must_match_the_conflict() {
    let (server, _) = offline(&[(ADMIN, title("a")), (USER, title("b"))]);
    let state = server.case();
    let conflict = state.conflicts().next().unwrap().id;
    for answer in [
        Answer::KeepMine,
        Answer::KeepUser(OTHER_USER),
        Answer::KeepSpecific([(conflict, id(9))].into()),
        Answer::KeepSpecific([(id(9), id(1))].into()),
        Answer::KeepSpecific(BTreeMap::new()),
    ] {
        assert_eq!(state.answer(&answer, OTHER_ADMIN), Err(NotInConflict));
    }
}

#[test]
fn first_of_two_admins_decides_and_the_second_learns_who_it_was() {
    let (mut server, devices) = offline(&[(ADMIN, title("a")), (OTHER_ADMIN, title("b"))]);
    assert_eq!(server.title(), (id(2), vec![id(2), id(1)]));

    let first = devices[0].decide_one(&Answer::KeepMine);
    let second = devices[1].decide_one(&Answer::KeepMine);
    assert_eq!(first.choice.conflict, second.choice.conflict);

    assert_eq!(server.accept(&first), Ok(()));
    let rejected = server.accept(&second).unwrap_err();
    assert_eq!(rejected, Rejected::AlreadyDecided(Box::new(first.clone())));
    assert!(rejected.to_string().contains(&ADMIN.to_string()));
    assert_eq!(server.title(), (id(1), vec![]));
    // Noch einmal gesendet, weil die Bestätigung verloren ging.
    assert_eq!(server.accept(&first), Ok(()));
    assert_eq!(server.decisions.iter().count(), 1);
}

#[test]
fn three_people_get_one_question() {
    let (mut server, devices) = offline(&[
        (ADMIN, title("a")),
        (USER, title("b")),
        (OTHER_USER, title("c")),
    ]);
    assert_eq!(server.title(), (id(1), vec![id(3), id(2), id(1)]));
    let decision = devices[0].decide_one(&Answer::KeepUser(USER));
    assert_eq!(server.accept(&decision), Ok(()));
    assert_eq!(server.title(), (id(2), vec![]));
}

#[test]
fn unknown_old_value_after_the_decision_is_a_new_question() {
    let mut late = Device::new(OTHER_USER);
    late.write(9, 0, title("alt"));
    for kept in [ADMIN, USER] {
        let (mut server, mut devices) = offline(&[(ADMIN, title("a")), (USER, title("b"))]);
        let decision = devices[0].decide_one(&Answer::KeepUser(kept));
        assert_eq!(server.accept(&decision), Ok(()));
        let kept = decision.choice.keep;

        late.clone().sync(&mut server);
        let (current, open) = server.title();
        assert_eq!(current, kept);
        assert_eq!(BTreeSet::from_iter(open), BTreeSet::from([kept, id(9)]));
        assert_ne!(
            server.case().conflicts().next().unwrap().id,
            decision.choice.conflict
        );

        devices[0].sync(&mut server);
        let again = devices[0].decide_one(&Answer::KeepUser(OTHER_USER));
        assert_eq!(server.accept(&again), Ok(()));
        assert_eq!(server.title(), (id(9), vec![]));
    }
}

#[test]
fn answer_to_an_outdated_question_names_the_earlier_decision() {
    let (mut server, devices) = offline(&[(ADMIN, title("a")), (USER, title("b"))]);
    let stale = devices[0].decide_one(&Answer::KeepUser(USER));

    // Vorher kommt noch ein Stand dazu. Die alte Frage gibt es so nicht mehr.
    let mut other = Device::new(OTHER_ADMIN);
    other.write(3, 0, title("c"));
    other.sync(&mut server);
    assert_eq!(server.accept(&stale), Err(Rejected::Outdated));

    let decision = other.decide_one(&Answer::KeepMine);
    assert_eq!(server.accept(&decision), Ok(()));
    assert_eq!(
        server.accept(&stale),
        Err(Rejected::AlreadyDecided(Box::new(decision)))
    );
}

#[test]
fn only_the_person_with_the_permission_can_decide() {
    let (mut server, devices) = offline(&[(ADMIN, title("a")), (USER, title("b"))]);
    let by_user = devices[1].decide_one(&Answer::KeepMine);
    assert_eq!(
        server.accept(&by_user),
        Err(Rejected::Denied(Denied::MissingPermission(
            Permission::ResolveConflicts
        )))
    );

    let mut forged = by_user;
    forged.author = ADMIN;
    let result =
        server
            .decisions
            .accept(&server.history, &may_resolve, person(USER), forged.clone());
    assert_eq!(result, Err(Rejected::WrongAuthor));

    // Die Kennung stimmt, die Liste der Stände aber nicht.
    forged.choice.contenders.insert(id(7));
    assert_eq!(server.accept(&forged), Err(Rejected::Outdated));
    assert_eq!(server.decisions, Decisions::default());
}

#[test]
fn user_cannot_settle_an_open_question_by_editing() {
    let (mut server, _) = offline(&[(ADMIN, title("a")), (USER, title("b"))]);
    let mut other = Device::new(OTHER_USER);
    other.sync(&mut server);
    other.write(3, 9, title("c"));
    other.sync(&mut server);
    assert_eq!(server.title(), (id(1), vec![id(3), id(1)]));

    // Auch Löschen beantwortet die Frage nicht.
    other.write(4, 9, Action::Delete);
    other.sync(&mut server);
    assert_eq!(server.deletion(), (false, vec![id(4), id(1)]));
}

#[test]
fn later_decision_does_not_hide_that_a_user_saw_an_open_question() {
    let mut server = Device::new(id(0));
    let mut chooser = Device::new(OTHER_ADMIN);
    chooser.write(1, 0, title("a"));
    chooser.sync(&mut server);
    let mut admin = Device::new(ADMIN);
    admin.write(2, 1, title("b"));
    admin.sync(&mut server);
    let mut user = Device::new(USER);
    user.sync(&mut server);
    assert_eq!(user.title().1, [id(2), id(1)]);
    user.write(3, 2, title("c"));

    // Danach wählt die Person hinter Stand 1 den Stand 2. Hinter beiden steht
    // jetzt dieselbe Person.
    chooser.write(4, 0, title("d"));
    chooser.sync(&mut server);
    let decision = chooser.decide_one(&Answer::KeepUser(ADMIN));
    assert_eq!(server.accept(&decision), Ok(()));

    user.sync(&mut server);
    assert_eq!(server.title(), (id(2), vec![id(3), id(2)]));
}

#[test]
fn choosing_a_value_does_not_answer_whether_the_object_is_deleted() {
    let (mut server, devices) = offline(&[
        (OTHER_ADMIN, Action::Delete),
        (OTHER_ADMIN, title("a")),
        (ADMIN, title("b")),
    ]);
    let state = devices[0].case();
    let in_title = state.fields[&Field::new("title")].conflict.as_ref();
    let chosen = [(in_title.unwrap().id, id(3))];
    let decision = devices[0].decide_one(&Answer::KeepSpecific(chosen.into()));
    assert_eq!(server.accept(&decision), Ok(()));

    // Löschung und gewählter Titel stammen jetzt beide von derselben Person.
    assert_eq!(server.title(), (id(3), vec![]));
    assert_eq!(server.deletion().1, [id(3), id(1)]);
}

#[test]
fn admin_settles_a_question_by_writing_a_new_value() {
    let (mut server, mut devices) = offline(&[(ADMIN, title("a")), (USER, title("b"))]);
    devices[0].write(3, 9, title("c"));
    devices[0].sync(&mut server);
    assert_eq!(server.title(), (id(3), vec![]));
}

#[test]
fn edit_that_knows_the_decision_replaces_it() {
    let (mut server, mut devices) = offline(&[(ADMIN, title("a")), (USER, title("b"))]);
    server
        .accept(&devices[0].decide_one(&Answer::KeepMine))
        .unwrap();
    devices[1].sync(&mut server);
    devices[1].write(3, 9, title("c"));
    devices[1].sync(&mut server);
    assert_eq!(server.title(), (id(3), vec![]));
}

#[test]
fn edit_that_missed_the_decision_does_not_replace_it() {
    let (mut server, devices) = offline(&[(ADMIN, title("a")), (USER, title("b"))]);
    let mut other = Device::new(OTHER_ADMIN);
    other.sync(&mut server);
    server
        .accept(&devices[0].decide_one(&Answer::KeepUser(USER)))
        .unwrap();
    other.write(3, 9, title("c"));
    other.send(&mut server);
    // Hinter dem gewählten Stand steht jetzt, wer ihn gewählt hat.
    assert_eq!(server.title().1, [id(3), id(2)]);
    let state = server.case();
    let kept = state.conflicts().next().unwrap().contenders[1];
    assert_eq!((kept.person, kept.may_resolve), (ADMIN, true));
}

#[test]
fn deleting_against_editing_asks_the_admin_on_either_side() {
    let edits = [
        // Beide sehen das Objekt, dann löscht der eine und ändert der andere.
        (ADMIN, USER, true),
        (USER, ADMIN, false),
    ];
    for (deletes, edits, deleted_meanwhile) in edits {
        for keep_deletion in [true, false] {
            let mut server = Device::new(id(0));
            let (mut a, mut b) = (Device::new(deletes), Device::new(edits));
            a.write(1, 0, title("Case 1"));
            a.sync(&mut server);
            b.sync(&mut server);
            a.write(2, 1, Action::Delete);
            b.write(3, 2, title("Case 2"));
            a.sync(&mut server);
            b.sync(&mut server);
            assert_eq!(server.deletion(), (deleted_meanwhile, vec![id(3), id(2)]));

            let mut admin = Device::new(ADMIN);
            admin.sync(&mut server);
            let kept = if keep_deletion { deletes } else { edits };
            let decision = admin.decide_one(&Answer::KeepUser(kept));
            assert_eq!(server.accept(&decision), Ok(()));
            assert_eq!(server.deletion(), (keep_deletion, vec![]));
            // Die Änderung bleibt in beiden Fällen sichtbar.
            assert_eq!(server.title(), (id(3), vec![]));
        }
    }
}

#[test]
fn between_users_deleted_stays_deleted() {
    let (server, _) = offline(&[(USER, Action::Delete), (OTHER_USER, title("b"))]);
    assert_eq!(server.deletion(), (true, vec![]));
}

#[test]
fn deleting_a_known_object_is_no_question() {
    let (mut server, _) = offline(&[(ADMIN, title("a")), (ADMIN, set("location", "b"))]);
    let mut user = Device::new(USER);
    user.sync(&mut server);
    user.write(3, 3, Action::Delete);
    user.sync(&mut server);
    assert_eq!(server.deletion(), (true, vec![]));
}

#[test]
fn kept_object_can_be_deleted_again_and_a_missed_decision_is_asked() {
    for knows_decision in [true, false] {
        let (mut server, devices) = offline(&[(USER, Action::Delete), (ADMIN, title("a"))]);
        let mut other = Device::new(OTHER_USER);
        other.sync(&mut server);
        server
            .accept(&devices[1].decide_one(&Answer::KeepMine))
            .unwrap();
        if knows_decision {
            other.sync(&mut server);
        }
        other.write(3, 9, Action::Delete);
        other.send(&mut server);
        let question = if knows_decision {
            vec![]
        } else {
            vec![id(3), id(2)]
        };
        assert_eq!(server.deletion(), (knows_decision, question));
    }
}

/// Eine Person löscht, danach stellt eine andere das Objekt wieder her.
#[test]
fn anyone_can_restore_a_known_deletion_and_delete_again() {
    for (deletes, restores) in [(ADMIN, USER), (USER, ADMIN), (USER, OTHER_USER)] {
        let mut server = Device::new(id(0));
        let (mut a, mut b) = (Device::new(deletes), Device::new(restores));
        a.write(1, 0, title("Case 1"));
        a.write(2, 1, Action::Delete);
        a.sync(&mut server);
        b.sync(&mut server);
        b.write(3, 2, Action::Restore);
        b.sync(&mut server);
        assert_eq!(server.deletion(), (false, vec![]));
        assert_eq!(server.title(), (id(1), vec![]));

        a.sync(&mut server);
        a.write(4, 3, Action::Delete);
        a.sync(&mut server);
        assert_eq!(server.deletion(), (true, vec![]));
    }
}

#[test]
fn restoring_against_an_unknown_deletion_asks_the_admin() {
    let mut server = Device::new(id(0));
    let (mut admin, mut user) = (Device::new(ADMIN), Device::new(USER));
    admin.write(1, 0, Action::Delete);
    user.write(2, 1, Action::Delete);
    admin.write(3, 2, Action::Restore);
    admin.sync(&mut server);
    user.sync(&mut server);
    assert_eq!(server.deletion(), (false, vec![id(3), id(2)]));

    admin.sync(&mut server);
    for (answer, deleted) in [(Answer::KeepMine, false), (Answer::KeepUser(USER), true)] {
        let mut server = server.clone();
        assert_eq!(server.accept(&admin.decide_one(&answer)), Ok(()));
        assert_eq!(server.deletion(), (deleted, vec![]));
    }
}

#[test]
fn user_cannot_settle_an_open_question_by_restoring() {
    let (mut server, _) = offline(&[(ADMIN, Action::Delete), (USER, title("a"))]);
    // Auch ein zweites Mal hilft nicht.
    for change_id in [3, 4] {
        let mut other = Device::new(OTHER_USER);
        other.sync(&mut server);
        other.write(change_id, 9, Action::Restore);
        other.sync(&mut server);
        let (deleted, open) = server.deletion();
        assert!(deleted);
        assert!(open.contains(&id(change_id)) && open.contains(&id(1)));
    }

    let mut admin = Device::new(OTHER_ADMIN);
    admin.sync(&mut server);
    admin.write(5, 9, Action::Restore);
    admin.sync(&mut server);
    assert_eq!(server.deletion(), (false, vec![]));
}

#[test]
fn restoring_after_a_decision_to_delete_asks_only_if_it_was_missed() {
    for knows_decision in [true, false] {
        let (mut server, devices) = offline(&[(ADMIN, Action::Delete), (USER, title("a"))]);
        let mut other = Device::new(OTHER_USER);
        other.sync(&mut server);
        server
            .accept(&devices[0].decide_one(&Answer::KeepMine))
            .unwrap();
        if knows_decision {
            other.sync(&mut server);
        }
        other.write(3, 9, Action::Restore);
        other.send(&mut server);
        let question = if knows_decision {
            vec![]
        } else {
            vec![id(3), id(1)]
        };
        assert_eq!(server.deletion(), (!knows_decision, question));
    }
}

/// Die Entscheidung ist angenommen, aber noch nicht zurück beim Gerät.
#[test]
fn restoring_after_an_own_decision_that_is_not_confirmed_yet_is_asked() {
    let (mut server, mut devices) = offline(&[(ADMIN, Action::Delete), (USER, title("a"))]);
    let decision = devices[0].decide_one(&Answer::KeepMine);
    server.accept(&decision).unwrap();
    devices[0].write(3, 9, Action::Restore);
    devices[0].send(&mut server);
    assert_eq!(server.deletion().1, [id(3), id(1)]);
}

#[test]
fn chosen_deletion_is_not_undone_through_a_later_one() {
    let mut server = Device::new(id(0));
    let (mut admin, mut other) = (Device::new(ADMIN), Device::new(OTHER_ADMIN));
    admin.write(1, 0, Action::Delete);
    other.write(2, 1, title("neu"));
    admin.sync(&mut server);
    other.sync(&mut server);
    admin.write(3, 0, Action::Delete);
    admin.sync(&mut server);

    // Gewählt wird die ältere Löschung, davon weiß noch kein Gerät.
    let conflict = admin.case().deletion_conflict.unwrap().id;
    let choice = Answer::KeepSpecific([(conflict, id(1))].into());
    let decision = admin.decide_one(&choice);
    assert_eq!(server.accept(&decision), Ok(()));

    // Das zweite Wiederherstellen kennt die ältere nur noch über die neuere.
    other.write(4, 2, Action::Restore);
    other.send(&mut admin);
    admin.write(5, 3, Action::Restore);
    admin.sync(&mut server);
    let state = server.case();
    assert_eq!(state.deletions, [id(1)]);
    assert!(state.deletion_conflict.is_some());
}

#[test]
fn chosen_value_stays_even_if_a_rejected_one_was_written_during_the_question() {
    let (mut server, mut devices) = offline(&[(ADMIN, title("a")), (OTHER_ADMIN, title("b"))]);
    let mut user = Device::new(USER);
    // Der eine Admin wählt „a“, der andere schreibt davon nichts ahnend weiter.
    let decision = devices[1].decide_one(&Answer::KeepUser(ADMIN));
    assert_eq!(server.accept(&decision), Ok(()));
    devices[0].write(3, 8, title("c"));
    devices[0].send(&mut server);
    user.sync(&mut server);
    assert!(!user.title().1.is_empty());
    user.write(4, 9, title("d"));
    devices[0].write(5, 9, title("e"));
    user.sync(&mut server);
    devices[0].sync(&mut server);

    let conflict = devices[0].case().fields[&Field::new("title")]
        .conflict
        .as_ref()
        .unwrap()
        .id;
    let choice = Answer::KeepSpecific([(conflict, id(1))].into());
    let decision = devices[0].decide_one(&choice);
    assert_eq!(server.accept(&decision), Ok(()));
    assert_eq!(server.title(), (id(1), vec![]));
}

#[test]
fn open_question_about_a_field_does_not_prevent_restoring() {
    let (mut server, _) = offline(&[(ADMIN, title("a")), (USER, title("b"))]);
    let mut admin = Device::new(OTHER_ADMIN);
    admin.sync(&mut server);
    admin.write(3, 3, Action::Delete);
    admin.sync(&mut server);
    let mut user = Device::new(OTHER_USER);
    user.sync(&mut server);
    user.write(4, 4, Action::Restore);
    user.sync(&mut server);
    assert_eq!(server.deletion(), (false, vec![]));
    // Die Frage zum Feld ist damit wieder offen.
    assert_eq!(server.title().1, [id(2), id(1)]);
}

#[test]
fn deleting_ends_open_questions_about_fields() {
    let (mut server, _) = offline(&[(ADMIN, title("a")), (USER, title("b"))]);
    let mut other = Device::new(OTHER_ADMIN);
    other.sync(&mut server);
    other.write(3, 3, Action::Delete);
    other.sync(&mut server);
    assert_eq!(server.deletion(), (true, vec![]));
    assert_eq!(server.case().conflicts().count(), 0);
}

#[test]
fn rejected_value_does_not_question_a_later_deletion() {
    let (mut server, devices) = offline(&[(ADMIN, title("a")), (USER, title("b"))]);
    let decision = devices[0].decide_one(&Answer::KeepMine);
    server.accept(&decision).unwrap();
    let mut other = Device::new(OTHER_ADMIN);
    other.sync(&mut server);
    other.write(3, 3, Action::Delete);
    other.sync(&mut server);
    assert_eq!(server.deletion(), (true, vec![]));
}

#[test]
fn rejected_edit_is_not_offered_again_after_a_late_one() {
    let (mut server, devices) = offline(&[(ADMIN, Action::Delete), (USER, title("a"))]);
    let decision = devices[0].decide_one(&Answer::KeepMine);
    server.accept(&decision).unwrap();
    let mut late = Device::new(OTHER_USER);
    late.write(3, 0, title("b"));
    late.sync(&mut server);
    let open = BTreeSet::from_iter(server.deletion().1);
    assert_eq!(open, BTreeSet::from([id(1), id(3)]));
}

#[test]
fn known_decision_counts_even_if_a_rejected_value_was_built_upon() {
    let (mut server, devices) = offline(&[(ADMIN, title("a")), (USER, title("b"))]);
    let mut late = Device::new(OTHER_USER);
    devices[1].send(&mut late);
    late.history = late
        .history
        .iter()
        .filter(|(change, _)| change.id == id(2))
        .map(|(change, _)| Change {
            content: change.clone(),
            signature: None,
        })
        .collect();
    late.write(3, 3, title("c"));

    let decision = devices[0].decide_one(&Answer::KeepMine);
    server.accept(&decision).unwrap();
    late.sync(&mut server);
    assert_eq!(server.title(), (id(1), vec![id(3), id(1)]));

    let mut admin = Device::new(OTHER_ADMIN);
    admin.sync(&mut server);
    admin.write(4, 4, title("d"));
    admin.sync(&mut server);
    assert_eq!(server.title(), (id(4), vec![]));
}

#[test]
fn chosen_value_is_as_new_as_the_decision() {
    let (mut server, devices) = offline(&[(ADMIN, title("a")), (USER, title("b"))]);
    // Zweites Gerät derselben Person, geschrieben vor der Entscheidung.
    let mut second = Device::new(ADMIN);
    second.write(3, 0, title("c"));
    let decision = devices[0].decide_one(&Answer::KeepMine);
    assert!(second.history.latest_timestamp() < Some(decision.timestamp));
    server.accept(&decision).unwrap();
    second.sync(&mut server);
    // Nach der Uhrzeit der Änderung allein wäre Stand 3 der neuere.
    assert_eq!(server.title(), (id(1), vec![]));
}

/// Eine Änderung, wie sie nur mit falschen Daten entsteht.
fn forged(change_id: u128, millis: u64, author: Id, action: Action, seen: &[u128]) -> Change {
    Change {
        content: ChangeContent {
            timestamp: Timestamp::from_parts(WallTime::from_unix_millis(millis), 0, author),
            id: id(change_id),
            author,
            object: CASE,
            action,
            seen: seen.iter().copied().map(id).collect(),
            seen_decisions: BTreeSet::new(),
        },
        signature: None,
    }
}

#[test]
fn deletion_cannot_claim_to_know_a_newer_edit() {
    let mut server = Device::new(id(0));
    server.history.extend([
        forged(1, 0, USER, Action::Delete, &[2]),
        forged(2, 1, ADMIN, title("a"), &[]),
    ]);
    assert_eq!(server.deletion(), (false, vec![id(2), id(1)]));
}

#[test]
fn question_with_a_reused_id_is_asked_only_once() {
    let mut server = Device::new(id(0));
    server.history.extend([
        forged(1, 0, ADMIN, title("a"), &[]),
        forged(1, 1, USER, title("b"), &[]),
    ]);
    server.person = ADMIN;
    let decision = server.decide_one(&Answer::KeepMine);
    assert_eq!(server.accept(&decision), Ok(()));
    assert_eq!(server.case().conflicts().count(), 0);
}

#[test]
fn conflict_id_is_stable_and_depends_on_every_part() {
    let field = |name: &str| Scope::Field(Field::new(name));
    let ids = |values: &[u128]| values.iter().copied().map(id).collect::<BTreeSet<_>>();
    let base = conflict_id(CASE, &field("title"), &ids(&[1, 2]));
    // Ändert sich dieser Wert, passen gespeicherte Entscheidungen nicht mehr.
    assert_eq!(base.to_string(), "d5587ad5d160a893fa0c5fbef3534851");

    let other = |project, object| ObjectRef {
        project: id(project),
        object: id(object),
    };
    let all = BTreeSet::from([
        base,
        conflict_id(other(2, 1), &field("title"), &ids(&[1, 2])),
        conflict_id(other(1, 3), &field("title"), &ids(&[1, 2])),
        conflict_id(CASE, &field("titles"), &ids(&[1, 2])),
        conflict_id(CASE, &Scope::Deletion, &ids(&[1, 2])),
        conflict_id(CASE, &field("title"), &ids(&[1, 3])),
        conflict_id(CASE, &field("title"), &ids(&[1, 2, 3])),
    ]);
    assert_eq!(all.len(), 7);
}

/// Der Stand eines Geräts mit eigenen Entscheidungen im Postausgang.
fn with_pending(
    device: &Device,
    pending: &[Decision],
    unconfirmed: &[u128],
) -> (Device, Vec<(Decision, Rejected)>) {
    let unconfirmed = unconfirmed.iter().copied().map(id).collect();
    let (decisions, rejected) =
        device
            .decisions
            .with_pending(&device.history, &may_resolve, pending, &unconfirmed);
    let shown = Device {
        decisions,
        ..device.clone()
    };
    (shown, rejected)
}

#[test]
fn own_decision_applies_before_the_server_confirms_it() {
    let (mut server, devices) = offline(&[(ADMIN, title("admin")), (USER, title("nutzer"))]);
    let decision = devices[0].decide_one(&Answer::KeepUser(USER));
    let pending = [decision.clone()];
    let (mut shown, rejected) = with_pending(&devices[0], &pending, &[]);
    assert_eq!((shown.title(), rejected), ((id(2), vec![]), vec![]));

    // Wer danach weiterschreibt, stellt die eigene Entscheidung nicht in Frage.
    shown.write(3, 5, title("danach"));
    shown.decisions = Decisions::default();
    let (shown, rejected) = with_pending(&shown, &pending, &[3]);
    assert_eq!((shown.title(), rejected), ((id(3), vec![]), vec![]));

    // Nach der Bestätigung darf sie noch im Postausgang liegen.
    assert_eq!(server.accept(&decision), Ok(()));
    let (shown, rejected) = with_pending(&server, &pending, &[]);
    assert_eq!((shown.title(), rejected), ((id(2), vec![]), vec![]));
}

#[test]
fn own_decision_that_came_too_late_is_reported() {
    let (mut server, devices) = offline(&[(ADMIN, title("a")), (OTHER_ADMIN, title("b"))]);
    let first = devices[0].decide_one(&Answer::KeepMine);
    let second = devices[1].decide_one(&Answer::KeepMine);

    let mut asked_again = devices[1].clone();
    let mut late = Device::new(USER);
    late.write(3, 9, title("c"));
    late.send(&mut asked_again);
    let (shown, rejected) = with_pending(&asked_again, std::slice::from_ref(&second), &[]);
    assert_eq!(rejected, [(second.clone(), Rejected::Outdated)]);
    assert_eq!(shown.title().1, [id(3), id(2), id(1)]);

    assert_eq!(server.accept(&first), Ok(()));
    let (shown, rejected) = with_pending(&server, std::slice::from_ref(&second), &[]);
    let reason = Rejected::AlreadyDecided(Box::new(first));
    assert_eq!(rejected, [(second, reason)]);
    assert_eq!(shown.title(), (id(1), vec![]));
}

/// Eine Admin wählt „löschen“ und stellt wieder her, bevor sie ihre bestätigte
/// Entscheidung kennt. Die Löschung bleibt, und es ist offen, was gilt.
#[test]
fn nobody_without_the_right_skips_an_ineffective_restore() {
    for action in [Action::Restore, Action::Delete] {
        let (mut server, devices) = offline(&[(ADMIN, title("a")), (OTHER_ADMIN, Action::Delete)]);
        let mut admin = devices[1].clone();
        let decision = admin.decide_one(&Answer::KeepMine);
        assert_eq!(server.accept(&decision), Ok(()));
        admin.write(3, 9, Action::Restore);
        admin.send(&mut server);
        assert_eq!(server.deletion().1, [id(3), id(2)]);

        let mut user = Device::new(USER);
        user.sync(&mut server);
        user.write(4, 10, action);
        user.sync(&mut server);
        let open = server.deletion().1;
        assert!(open.contains(&id(3)) && open.contains(&id(2)), "{open:?}");
    }
}

/// Wer löscht und alles kennt, wird nicht nach einem alten Wiederherstellen
/// gefragt, dessen spätere Löschung schon abgewählt wurde.
#[test]
fn restoring_before_a_rejected_deletion_is_not_asked_about_again() {
    let mut server = Device::new(id(0));
    let (mut admin, mut other) = (Device::new(ADMIN), Device::new(OTHER_ADMIN));
    admin.write(1, 0, title("a"));
    other.write(2, 1, Action::Restore);
    other.write(3, 2, Action::Delete);
    other.sync(&mut server);
    admin.sync(&mut server);
    let decision = admin.decide_one(&Answer::KeepMine);
    assert_eq!(decision.choice.contenders, BTreeSet::from([id(1), id(3)]));
    assert_eq!(server.accept(&decision), Ok(()));

    let mut user = Device::new(USER);
    user.sync(&mut server);
    user.write(4, 9, Action::Delete);
    user.sync(&mut server);
    assert_eq!(server.deletion(), (true, vec![]));

    // Die Admin ändert noch etwas, ohne davon zu wissen. Zur Wahl stehen nur
    // ihre Änderung und die neue Löschung.
    admin.decisions = server.decisions.clone();
    admin.write(5, 10, title("b"));
    admin.sync(&mut server);
    assert_eq!(server.deletion(), (false, vec![id(5), id(4)]));
}

#[test]
fn state_lists_all_objects_and_unknown_ones_are_none() {
    let (server, _) = offline(&[(ADMIN, title("a")), (USER, title("b"))]);
    let state = server.view().state();
    assert_eq!(state.keys().collect::<Vec<_>>(), [&CASE]);
    assert_eq!(state[&CASE], server.case());
    assert_eq!(Device::new(USER).view().object(CASE), None);
}

const PEOPLE: [Id; 4] = [ADMIN, OTHER_ADMIN, USER, OTHER_USER];
const FIELDS: [&str; 2] = ["title", "location"];

#[derive(Clone, Debug)]
enum Step {
    Set {
        field: usize,
    },
    Delete,
    Restore,
    Sync,
    /// Änderungen direkt an ein anderes Gerät geben, ohne den Hauptserver.
    Send {
        to: usize,
    },
    /// Eine Frage beantworten, die das Gerät gerade sieht.
    Decide {
        conflict: usize,
        keep: usize,
    },
}

fn any_steps() -> impl Strategy<Value = Vec<(usize, u64, Step)>> {
    let step = prop_oneof![
        6 => (0..FIELDS.len()).prop_map(|field| Step::Set { field }),
        1 => Just(Step::Delete),
        1 => Just(Step::Restore),
        5 => Just(Step::Sync),
        2 => (0..PEOPLE.len()).prop_map(|to| Step::Send { to }),
        4 => (0..4usize, 0..4usize).prop_map(|(conflict, keep)| Step::Decide { conflict, keep }),
    ];
    vec((0..PEOPLE.len(), 0..10u64, step), 0..50)
}

/// Was beim Schreiben einer Änderung wirklich bekannt und zu sehen war,
/// unabhängig von dem, was in der Änderung steht.
struct Written {
    changes: BTreeSet<Id>,
    decisions: BTreeSet<Id>,
    /// Stände von Personen mit dem Recht, über die gerade gefragt wurde.
    asked_about: BTreeSet<Id>,
}

struct Run {
    server: Device,
    devices: Vec<Device>,
    written: BTreeMap<Id, Written>,
}

fn simulate(steps: Vec<(usize, u64, Step)>) -> Run {
    let mut run = Run {
        server: Device::new(id(0)),
        devices: PEOPLE.map(Device::new).into(),
        written: BTreeMap::new(),
    };
    for (number, (index, millis, step)) in steps.into_iter().enumerate() {
        let number = number as u128 + 1;
        let action = match step {
            Step::Set { field } => set(FIELDS[field], &number.to_string()),
            Step::Delete => Action::Delete,
            Step::Restore => Action::Restore,
            Step::Sync => {
                run.devices[index].sync(&mut run.server);
                continue;
            }
            Step::Send { to } => {
                let device = run.devices[index].clone();
                device.send(&mut run.devices[to]);
                continue;
            }
            Step::Decide { conflict, keep } => {
                if let Some(decision) = pick(&run.devices[index], conflict, keep) {
                    // Abgelehnt werden darf hier alles, nur nicht unbemerkt gelten.
                    let before = run.server.decisions.clone();
                    if run.server.accept(&decision).is_err() {
                        assert_eq!(run.server.decisions, before);
                    }
                }
                continue;
            }
        };
        let device = &mut run.devices[index];
        let mut asked_about = BTreeSet::new();
        if let Some(state) = device.view().object(CASE) {
            for conflict in state.conflicts() {
                let applies = match (&conflict.scope, &action) {
                    (Scope::Field(open), Action::Set { field, .. }) => open == field,
                    (Scope::Deletion, Action::Set { .. }) => false,
                    (Scope::Field(_), Action::Restore) => false,
                    (_, Action::Delete) | (Scope::Deletion, Action::Restore) => true,
                };
                let entitled = conflict.contenders.iter().filter(|c| c.may_resolve);
                asked_about.extend(entitled.filter(|_| applies).map(|c| c.change.id));
            }
        }
        let written = Written {
            changes: device.history.iter().map(|(c, _)| c.id).collect(),
            decisions: device.decisions.iter().map(|d| d.choice.conflict).collect(),
            asked_about,
        };
        run.written.insert(id(number), written);
        device.write(number, millis, action);
    }
    for _ in 0..2 {
        for device in &mut run.devices {
            device.sync(&mut run.server);
        }
    }
    run
}

fn pick(device: &Device, conflict: usize, keep: usize) -> Option<Decision> {
    let state = device.view().object(CASE)?;
    let conflicts: Vec<_> = state.conflicts().collect();
    let conflict = conflicts.get(conflict % conflicts.len().max(1))?;
    let kept = &conflict.contenders[keep % conflict.contenders.len()];
    let choice = conflict.keep_change(kept.change.id).unwrap();
    let now = WallTime::from_unix_millis(NOON);
    let view = device.view();
    Some(
        view.decide(choice, now, device.person, device.person)
            .unwrap(),
    )
}

impl Run {
    /// Durfte `newer` den Stand `older` ersetzen?
    fn may_replace(&self, newer: &ChangeContent, older: Id) -> bool {
        let written = &self.written[&newer.id];
        let missed_decision = self.server.decisions.iter().any(|decision| {
            let choice = &decision.choice;
            let knew_conflict = choice
                .contenders
                .iter()
                .any(|c| *c != older && written.changes.contains(c));
            let matters = choice.scope != Scope::Deletion;
            matters
                && choice.keep == older
                && knew_conflict
                && !written.decisions.contains(&choice.conflict)
        });
        written.changes.contains(&older)
            && (may_resolve(newer) || !written.asked_about.contains(&older))
            && !missed_decision
    }

    fn lost_by_decision(&self, change: Id, deletion: bool) -> bool {
        self.server.decisions.iter().any(|decision| {
            let choice = &decision.choice;
            (choice.scope == Scope::Deletion) == deletion
                && choice.contenders.contains(&change)
                && choice.keep != change
        })
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1500))]

    #[test]
    fn all_devices_see_the_same_state_and_questions(steps in any_steps()) {
        let run = simulate(steps);
        for device in &run.devices {
            prop_assert_eq!(device.view().state(), run.server.view().state());
        }
    }

    /// Ein Stand verschwindet nur, wenn ihn jemand bewusst ersetzt oder in
    /// einem Konflikt abgewählt hat, und nur, wenn die Person das durfte.
    #[test]
    fn no_value_is_replaced_unnoticed(steps in any_steps()) {
        let run = simulate(steps);
        let Some(state) = run.server.view().object(CASE) else { return Ok(()); };
        prop_assert!(state.missing.is_empty());
        for (field, field_state) in &state.fields {
            for change in run.server.history.field_changes(CASE, field) {
                let explained = field_state.heads.contains(&change.id)
                    || run.lost_by_decision(change.id, false)
                    || run.server.history.field_changes(CASE, field)
                        .any(|newer| run.may_replace(newer, change.id));
                prop_assert!(explained, "{:?}", change.id);
            }
            // Bleiben zwei Stände übrig, über die jemand entscheiden muss,
            // wird auch gefragt.
            let heads = run.server.history.field_changes(CASE, field)
                .filter(|c| field_state.heads.contains(&c.id));
            let authors: BTreeSet<Id> = heads.map(|c| c.author).collect();
            let undecided = run.server.decisions.iter().next().is_none();
            let is_final = state.is_deleted() && state.deletion_conflict.is_none();
            if undecided && !is_final {
                let expected = authors.len() > 1 && authors.iter().any(|a| may_resolve_id(*a));
                prop_assert_eq!(field_state.conflict.is_some(), expected);
            }
        }
    }

    /// Ändert jemand mit dem Recht etwas, verschwindet es nicht ungefragt durch
    /// eine Löschung, die davon nichts wusste.
    #[test]
    fn no_entitled_edit_is_deleted_unnoticed(steps in any_steps()) {
        let run = simulate(steps);
        let Some(state) = run.server.view().object(CASE) else { return Ok(()); };
        if !state.is_deleted() || state.deletion_conflict.is_some() { return Ok(()); }
        let changes: Vec<_> = run.server.history.iter().map(|(c, _)| c).collect();
        let deletions: Vec<_> = changes.iter()
            .filter(|c| state.deletions.contains(&c.id)).collect();
        for edit in changes.iter().filter(|c| !is_delete(c) && may_resolve(c)) {
            let explained = run.lost_by_decision(edit.id, false)
                || run.lost_by_decision(edit.id, true)
                || deletions.iter().any(|d| run.written[&d.id].changes.contains(&edit.id))
                || deletions.iter().all(|d| {
                    d.author == edit.author || run.written[&edit.id].changes.contains(&d.id)
                });
            prop_assert!(explained, "{:?}", edit.id);
        }
    }

    /// Eine Löschung hört nur auf zu gelten, wenn sie jemand bewusst aufhebt
    /// oder in einem Konflikt abwählt, und nur, wenn die Person das durfte.
    #[test]
    fn no_deletion_is_undone_unnoticed(steps in any_steps()) {
        let run = simulate(steps);
        let Some(state) = run.server.view().object(CASE) else { return Ok(()); };
        let changes: Vec<_> = run.server.history.iter().map(|(c, _)| c).collect();
        for deletion in changes.iter().filter(|c| is_delete(c)) {
            let explained = state.deletions.contains(&deletion.id)
                || run.lost_by_decision(deletion.id, true)
                || changes.iter().filter(|c| is_restore(c)).any(|restore| {
                    let written = &run.written[&restore.id];
                    let missed_decision = run.server.decisions.iter().any(|d| {
                        d.choice.keep == deletion.id
                            && !written.decisions.contains(&d.choice.conflict)
                            && changes.iter().any(|c| {
                                !is_delete(c)
                                    && d.choice.contenders.contains(&c.id)
                                    && written.changes.contains(&c.id)
                            })
                    });
                    written.changes.contains(&deletion.id)
                        && (may_resolve(restore) || !written.asked_about.contains(&deletion.id))
                        && !missed_decision
                });
            prop_assert!(explained, "{:?}", deletion.id);
        }
    }

    /// Sieht die Person keine offene Frage und gibt es keine Entscheidung,
    /// hebt ein Wiederherstellen alles auf, was sie als gelöscht sah.
    #[test]
    fn restore_undoes_everything_seen_if_nothing_is_open(steps in any_steps()) {
        let steps = steps.into_iter().filter(|(_, _, step)| !matches!(step, Step::Decide { .. }));
        let run = simulate(steps.collect());
        let Some(state) = run.server.view().object(CASE) else { return Ok(()); };
        for (restore, _) in run.server.history.iter().filter(|(c, _)| is_restore(c)) {
            let written = &run.written[&restore.id];
            if may_resolve(restore) || written.asked_about.is_empty() {
                prop_assert!(state.deletions.iter().all(|d| !written.changes.contains(d)));
            }
        }
    }

    /// Ein Wiederherstellen wirkt auf alles, was die Person sah, oder es bleibt
    /// eine Frage.
    #[test]
    fn no_restore_is_ignored_unnoticed(steps in any_steps()) {
        let run = simulate(steps);
        let Some(state) = run.server.view().object(CASE) else { return Ok(()); };
        if state.deletion_conflict.is_some() { return Ok(()); }
        for (restore, _) in run.server.history.iter().filter(|(c, _)| is_restore(c)) {
            for deletion in &state.deletions {
                let explained = !run.written[&restore.id].changes.contains(deletion)
                    || run.lost_by_decision(restore.id, true)
                    || run.server.history.iter().any(|(c, _)| {
                        is_delete(c) && run.written[&c.id].changes.contains(&restore.id)
                    });
                prop_assert!(explained, "{:?} {:?}", restore.id, deletion);
            }
        }
    }

    /// Ohne Personen mit dem Recht gilt genau die einfache Regel aus `History`.
    #[test]
    fn without_entitled_people_the_history_decides(steps in any_steps()) {
        let steps = steps.into_iter().map(|(device, millis, step)| (2 + device % 2, millis, step));
        let run = simulate(steps.collect());
        let Some(state) = run.server.view().object(CASE) else { return Ok(()); };
        let simple = run.server.history.object_state(CASE).unwrap();
        prop_assert_eq!(state.conflicts().count(), 0);
        prop_assert_eq!(state.deleted_by, simple.deleted_by);
        for (field, field_state) in &state.fields {
            prop_assert_eq!(field_state.current, simple.fields[field].current);
        }
    }

    /// Nach einer Antwort je Frage ist irgendwann alles geklärt.
    #[test]
    fn answering_every_question_ends(steps in any_steps(), keep in 0..4usize) {
        let mut run = simulate(steps);
        let mut admin = Device::new(ADMIN);
        let mut open = usize::MAX;
        loop {
            admin.sync(&mut run.server);
            let Some(decision) = pick(&admin, 0, keep) else { break };
            let now_open = admin.case().conflicts().count();
            prop_assert!(now_open <= open);
            open = now_open;
            prop_assert_eq!(run.server.accept(&decision), Ok(()));
            prop_assert!(run.server.decisions.iter().count() < 200);
        }
    }

    /// Auch mit widersprüchlichen Daten gilt immer ein bekannter Stand, und die
    /// Reihenfolge der Ankunft ist egal.
    #[test]
    fn broken_data_still_gives_a_value(
        changes in vec(any_change(), 1..15),
        decisions in vec(any_decision(), 0..6),
    ) {
        let build = |changes: &mut dyn Iterator<Item = &Change>| {
            let mut device = Device::new(id(0));
            device.history.extend(changes.cloned());
            for decision in &decisions {
                device.decisions.insert_confirmed(decision.clone());
            }
            device
        };
        let device = build(&mut changes.iter());
        let reversed = build(&mut changes.iter().rev());
        let state = device.view().state();
        prop_assert_eq!(&state, &reversed.view().state());
        for change in changes.iter().map(|c| &c.content) {
            if let Action::Set { field, .. } = &change.action {
                let current = state[&CASE].fields[field].current;
                prop_assert_eq!(field_of(current), Some(field));
            }
        }

        // Wer nur `current` liest, sieht denselben Stand.
        let current = device.view().current();
        let read = current.object_state(CASE).unwrap_or_default();
        prop_assert_eq!(read.is_deleted(), state[&CASE].is_deleted());
        prop_assert_eq!(read.fields.len(), state[&CASE].fields.len());
        for (field, field_state) in &state[&CASE].fields {
            prop_assert_eq!(read.fields[field].current, field_state.current);
        }
    }
}

fn any_change() -> impl Strategy<Value = Change> {
    let action = prop_oneof![
        3 => (0..2usize, 0..3u8).prop_map(|(field, value)| set(FIELDS[field], &value.to_string())),
        1 => Just(Action::Delete),
        1 => Just(Action::Restore),
    ];
    let some_ids = || prop::collection::btree_set((0..8u128).prop_map(id), 0..4);
    (0..6u64, 0..8u128, 0..PEOPLE.len(), action, some_ids()).prop_map(
        |(millis, change_id, author, action, seen)| Change {
            content: ChangeContent {
                timestamp: Timestamp::from_parts(WallTime::from_unix_millis(millis), 0, id(0)),
                id: id(change_id),
                author: PEOPLE[author],
                object: CASE,
                action,
                seen,
                seen_decisions: BTreeSet::new(),
            },
            signature: None,
        },
    )
}

fn any_decision() -> impl Strategy<Value = Decision> {
    let contenders = prop::collection::btree_set((0..8u128).prop_map(id), 1..4);
    (0..9u64, 0..3usize, contenders, 0..8u128, 0..5u128).prop_map(
        |(millis, scope, contenders, keep, conflict)| Decision {
            timestamp: Timestamp::from_parts(WallTime::from_unix_millis(millis), 0, id(0)),
            author: ADMIN,
            choice: Choice {
                conflict: id(conflict),
                object: CASE,
                scope: FIELDS
                    .get(scope)
                    .map_or(Scope::Deletion, |field| Scope::Field(Field::new(*field))),
                contenders,
                keep: id(keep),
            },
        },
    )
}
