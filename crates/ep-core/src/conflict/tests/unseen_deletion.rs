use super::*;
use crate::{
    FileContent, FileName, FileNode, GdtfDetails, GdtfFile, Plugin, Project, StockItem, StockUnit,
    UnitDraft,
};

/// Wer die Löschung gerade gemeldet bekommt und welche.
fn told(device: &Device) -> Vec<(Id, Id)> {
    PEOPLE
        .into_iter()
        .flat_map(|person| {
            let unseen = device.view().unseen_deletions(person);
            unseen.into_iter().map(move |one| (person, one.deletion.id))
        })
        .collect()
}

/// Beide kennen den Titel. Danach löscht `deleter`, und `editor` ändert ihn
/// später, ohne davon zu wissen.
fn deleted_while_editing(deleter: Id, editor: Id) -> (Device, Device, Device) {
    let mut server = Device::new(id(0));
    let (mut first, mut second) = (Device::new(deleter), Device::new(editor));
    first.write(1, 0, title("alt"));
    first.sync(&mut server);
    second.sync(&mut server);
    first.write(2, 1, Action::Delete);
    second.write(3, 2, title("neu"));
    first.sync(&mut server);
    second.sync(&mut server);
    first.sync(&mut server);
    (server, first, second)
}

fn acknowledge(device: &mut Device, change_id: u128) {
    let action = UnseenDeletion::acknowledge(device.person);
    device.write(change_id, 50, action);
}

#[test]
fn only_the_person_who_did_not_know_is_told_on_each_device() {
    let (mut server, first, second) = deleted_while_editing(USER, OTHER_USER);
    let mut phone = Device::new(OTHER_USER);
    phone.sync(&mut server);
    for device in [&server, &first, &second, &phone] {
        assert!(device.case().is_deleted());
        assert_eq!(told(device), [(OTHER_USER, id(2))]);
    }
}

#[test]
fn an_older_edit_that_arrives_later_counts_too() {
    let mut server = Device::new(id(0));
    let (mut first, mut second) = (Device::new(USER), Device::new(OTHER_USER));
    first.write(1, 0, title("alt"));
    first.sync(&mut server);
    second.sync(&mut server);
    second.write(2, 1, title("neu"));
    first.write(3, 2, Action::Delete);
    first.sync(&mut server);
    second.sync(&mut server);
    assert_eq!(told(&server), [(OTHER_USER, id(3))]);
}

#[test]
fn nobody_is_told_if_one_knew_of_the_other() {
    // Die Löschung kannte die Änderung.
    let mut server = Device::new(id(0));
    let (mut first, mut second) = (Device::new(USER), Device::new(OTHER_USER));
    second.write(1, 0, title("neu"));
    second.sync(&mut server);
    first.sync(&mut server);
    first.write(2, 1, Action::Delete);
    first.sync(&mut server);
    assert_eq!(told(&server), []);

    // Die Änderung kannte die Löschung.
    second.sync(&mut server);
    second.write(3, 2, title("trotzdem"));
    second.sync(&mut server);
    assert_eq!(told(&server), []);
}

#[test]
fn nobody_is_told_about_their_own_deletion() {
    let (server, ..) = deleted_while_editing(USER, USER);
    assert!(server.case().is_deleted());
    assert_eq!(told(&server), []);
}

#[test]
fn acknowledging_ends_it_everywhere_and_keeps_it_deleted() {
    let (mut server, mut first, mut second) = deleted_while_editing(USER, OTHER_USER);
    let mut phone = Device::new(OTHER_USER);
    phone.sync(&mut server);
    // Auf beiden Geräten bestätigt, bevor sie voneinander wissen.
    acknowledge(&mut second, 4);
    assert_eq!(told(&second), []);
    acknowledge(&mut phone, 5);
    for device in [&mut second, &mut phone, &mut first] {
        device.sync(&mut server);
    }
    second.sync(&mut server);
    for device in [&server, &first, &second, &phone] {
        assert!(device.case().is_deleted());
        assert_eq!(device.case().conflicts().count(), 0);
        assert_eq!(told(device), []);
    }
}

#[test]
fn acknowledging_counts_only_for_the_own_person() {
    let mut server = Device::new(id(0));
    let mut devices = [USER, OTHER_USER, id(0x22)].map(Device::new);
    devices[0].write(1, 0, title("alt"));
    for device in &mut devices {
        device.sync(&mut server);
    }
    devices[0].write(2, 1, Action::Delete);
    devices[1].write(3, 2, title("eins"));
    devices[2].write(4, 3, title("zwei"));
    for _ in 0..2 {
        for device in &mut devices {
            device.sync(&mut server);
        }
    }
    acknowledge(&mut devices[1], 5);
    devices[1].sync(&mut server);
    let is_told = |person| !server.view().unseen_deletions(person).is_empty();
    assert_eq!(
        [USER, OTHER_USER, id(0x22)].map(is_told),
        [false, false, true]
    );
}

#[test]
fn restoring_brings_the_newest_value_back_and_ends_it() {
    let (mut server, mut first, _) = deleted_while_editing(USER, OTHER_USER);
    first.write(4, 3, Action::Restore);
    first.sync(&mut server);
    assert!(!server.case().is_deleted());
    assert_eq!(server.title(), (id(3), vec![]));
    assert_eq!(told(&server), []);

    // Löscht es danach jemand, der alles kennt, bleibt es dabei.
    first.write(5, 4, Action::Delete);
    first.sync(&mut server);
    assert!(server.case().is_deleted());
    assert_eq!(told(&server), []);
}

#[test]
fn a_new_unknown_deletion_is_told_again_after_restoring() {
    let (mut server, mut first, mut second) = deleted_while_editing(USER, OTHER_USER);
    acknowledge(&mut second, 4);
    second.sync(&mut server);
    second.write(5, 60, Action::Restore);
    second.sync(&mut server);
    first.sync(&mut server);
    first.write(6, 61, Action::Delete);
    second.write(7, 62, title("noch einmal"));
    first.sync(&mut server);
    second.sync(&mut server);
    assert_eq!(told(&server), [(OTHER_USER, id(6))]);
}

#[test]
fn with_an_entitled_person_there_is_a_question_instead() {
    for (deleter, editor) in [(ADMIN, USER), (USER, ADMIN)] {
        let (mut server, first, second) = deleted_while_editing(deleter, editor);
        assert_eq!(server.deletion().1.len(), 2);
        assert_eq!(told(&server), []);

        // Auch nach der Antwort kommt nichts mehr.
        let admin = if deleter == ADMIN { first } else { second };
        let decision = admin.decide_one(&Answer::KeepUser(deleter));
        assert_eq!(server.accept(&decision), Ok(()));
        assert!(server.case().is_deleted());
        assert_eq!(told(&server), []);
    }
}

#[test]
fn only_what_has_a_place_is_told() {
    let write = |device: &mut Device, object: ObjectRef, action: Action| {
        let number =
            u128::from(device.person == USER) * 1000 + device.history.iter().count() as u128;
        let now = WallTime::from_unix_millis(NOON + number as u64);
        let person = device.person;
        let content = device
            .view()
            .next_change(id(number + 1), now, person, person, object, action)
            .unwrap();
        device.history.insert(Change {
            content,
            signature: None,
        });
    };
    let project = Project::object(id(50));
    let file = FileNode::object(id(50), id(51));
    let lamp = StockItem::object(id(52));
    let unit = StockUnit::object(id(53));
    let content = FileContent {
        hash: [1; 32],
        size: 5,
    };
    let draft = UnitDraft {
        serial_number: "BEISPIEL-1".to_owned(),
        ..UnitDraft::default()
    };

    let (mut first, mut second) = (Device::new(USER), Device::new(OTHER_USER));
    write(&mut first, project, set("name", "Gala"));
    let name = FileName::new("Plan.pdf").unwrap();
    for action in FileNode::create_file(&name, None, content) {
        write(&mut first, file, action);
    }
    write(&mut first, lamp, title("Lampe"));
    let details = GdtfDetails::new("", "Beispiel", "Spot 1", "", []).unwrap();
    let spot = GdtfFile::object(content);
    for action in draft.check().unwrap().create(id(52)) {
        write(&mut first, unit, action);
    }
    first.send(&mut second);
    write(&mut second, file, set("file.name", "Plan 2.pdf"));
    write(&mut second, unit, set("unit.note", "wackelt"));
    write(&mut first, file, Action::Delete);
    write(&mut first, unit, Action::Delete);
    second.send(&mut first);

    let objects = |device: &Device| {
        let unseen = device.view().unseen_deletions(OTHER_USER);
        unseen
            .iter()
            .map(|one| one.deletion.object)
            .collect::<Vec<_>>()
    };
    // Das zuletzt Gelöschte zuerst.
    assert_eq!(objects(&first), [unit, file]);
    write(&mut first, lamp, Action::Delete);
    assert_eq!(objects(&first), [file]);
    write(&mut first, project, Action::Delete);
    assert_eq!(objects(&first), []);
    write(&mut first, project, Action::Restore);
    assert_eq!(objects(&first), [file]);

    // Beide laden dieselbe Datei in die GDTF-Ablage, die zu keinem Projekt gehört.
    for device in [&mut first, &mut second] {
        for action in GdtfFile::add(&device.history, content, &details) {
            write(device, spot, action);
        }
    }
    write(&mut first, spot, Action::Delete);
    second.send(&mut first);
    assert_eq!(objects(&first), [spot, file]);

    // Auch Plugins gehören zu keinem Projekt.
    let plugin = Plugin::object(id(60));
    let desk = |desk: &str| Action::Set {
        field: crate::PluginField::Desk.to_field(),
        value: Value::Text(desk.to_owned()),
    };
    write(&mut first, plugin, desk("grandMA2"));
    first.send(&mut second);
    write(&mut second, plugin, desk("grandMA3"));
    write(&mut first, plugin, Action::Delete);
    second.send(&mut first);
    assert_eq!(objects(&first), [plugin, spot, file]);
}

#[test]
fn acknowledgements_are_recognizable() {
    let Action::Set { field, .. } = UnseenDeletion::acknowledge(USER) else {
        panic!("kein Feld");
    };
    assert!(UnseenDeletion::is_acknowledgement(&field));
    assert!(!UnseenDeletion::is_acknowledgement(&Field::new("title")));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1500))]

    /// Verglichen mit dem, was die Geräte beim Schreiben wirklich kannten.
    #[test]
    fn exactly_those_are_told_whose_edit_was_unknown(steps in any_steps()) {
        let steps = steps.into_iter().filter(|(_, _, step)| !matches!(step, Step::Decide { .. }));
        let run = simulate(steps.collect());
        let Some(state) = run.server.view().object(CASE) else { return Ok(()); };
        let changes: Vec<_> = run.server.history.iter().map(|(c, _)| c).collect();
        let knew = |change: &ChangeContent, other: &Id| run.written[&change.id].changes.contains(other);
        let deletions: Vec<_> = changes.iter().filter(|c| state.deletions.contains(&c.id)).collect();
        for person in PEOPLE {
            let own = || changes.iter().filter(|c| c.author == person);
            let expected = state.is_deleted()
                && state.deletion_conflict.is_none()
                && deletions.iter().all(|d| d.author != person)
                && own().all(|c| deletions.iter().all(|d| !knew(c, &d.id)))
                && own().any(|c| !is_delete(c) && deletions.iter().all(|d| !knew(d, &c.id)));
            let unseen = run.server.view().unseen_deletions(person);
            prop_assert_eq!(!unseen.is_empty(), expected, "{:?}", person);
        }
    }

    /// Bestätigen beendet den Hinweis, ändert sonst nichts und stellt keine Frage.
    #[test]
    fn acknowledging_changes_nothing_else(steps in any_steps()) {
        let mut run = simulate(steps);
        for index in 0..PEOPLE.len() {
            let person = PEOPLE[index];
            if run.devices[index].view().unseen_deletions(person).is_empty() { continue; }
            let before = run.devices[index].clone();
            acknowledge(&mut run.devices[index], 1000 + index as u128);
            let after = &run.devices[index];
            prop_assert!(after.view().unseen_deletions(person).is_empty());
            prop_assert_eq!(after.case().deleted_by, before.case().deleted_by);
            prop_assert_eq!(after.case().conflicts().count(), before.case().conflicts().count());
            for other in PEOPLE.into_iter().filter(|other| *other != person) {
                prop_assert_eq!(
                    after.view().unseen_deletions(other),
                    before.view().unseen_deletions(other)
                );
            }
        }
    }
}
