//! Was der Hauptserver bei Plugins annimmt.

use super::*;
use crate::{
    ImageFormat, Plugin, PluginDraft, PluginField, PluginFile, PluginImage, PluginVersion,
    PluginVersionDraft, UnseenDeletion,
};

const OBJECT: ObjectRef = Plugin::object(Id::from_u128(4711));
const WRITE: &[Permission] = &[Permission::WritePlugins];

pub fn set(field: Field, text: &str) -> Action {
    Action::Set {
        field,
        value: Value::Text(text.into()),
    }
}

fn server() -> Server {
    Server {
        content: ContentOrigin::Own,
        is_genuine: true,
        ..Server::default()
    }
}

/// Schickt eine Änderung, die alles in `seen` kannte.
fn send(
    server: &mut Server,
    permissions: &[Permission],
    (id, minute): (u128, u64),
    action: Action,
    seen: &[u128],
) -> Result<(), NotAccepted> {
    let entry = Entry::Change(ChangeContent {
        object: OBJECT,
        action,
        seen: seen.iter().copied().map(Id::from_u128).collect(),
        ..change(id, KIM, NOON + minute * 60_000, "")
    });
    let now = at(NOON + HOUR);
    server.receive(person(KIM, permissions), entry, now)?;
    Ok(())
}

fn image(hash: u8) -> PluginImage {
    PluginImage {
        content: FileContent {
            hash: [hash; 32],
            size: 20,
        },
        format: ImageFormat::Png,
    }
}

fn version(number: &str, hash: u8) -> Action {
    let draft = PluginVersionDraft {
        number: number.into(),
        software: "2.1".into(),
        notes: String::new(),
        files: vec![PluginFile {
            name: FileName::new("a.lua").unwrap(),
            content: image(hash).content,
        }],
    };
    // Die Regeln für vergebene Nummern soll hier der Server prüfen.
    let mut history = History::default();
    for (id, action) in (1..).zip(page()) {
        history.insert(Change {
            content: ChangeContent {
                object: OBJECT,
                action,
                ..change(id, KIM, NOON, "")
            },
            signature: None,
        });
    }
    let details = draft.check().unwrap();
    details.add(&history, OBJECT.object).unwrap()
}

fn page() -> Vec<Action> {
    let page = PluginDraft {
        title: "Farbkreis".into(),
        desk: "grandMA3".into(),
        ..PluginDraft::default()
    };
    page.check().unwrap().create()
}

/// Mit Titel und Pult, Kennungen 1 und 2.
fn with_page() -> Server {
    let mut server = server();
    for (id, action) in (1..).zip(page()) {
        send(&mut server, WRITE, (id, 0), action, &[]).unwrap();
    }
    server
}

fn deletion(number: &str) -> Action {
    let Action::Set { field, .. } = version(number, 1) else {
        unreachable!()
    };
    Action::Set {
        field,
        value: Value::Empty,
    }
}

#[test]
fn only_allowed_values_get_on_the_page() {
    let images = |images: &[PluginImage]| {
        let lines: Vec<_> = images.iter().map(ToString::to_string).collect();
        set(PluginField::Images.to_field(), &lines.join("\n"))
    };
    let huge = PluginImage {
        content: FileContent {
            size: PluginImage::MAX_BYTES + 1,
            ..image(1).content
        },
        ..image(1)
    };
    let many: Vec<_> = (0..=10).map(image).collect();
    let text = |field: PluginField, text: &str| set(field.to_field(), text);
    let empty = |field: PluginField| Action::Set {
        field: field.to_field(),
        value: Value::Empty,
    };
    let seen = |value| Action::Set {
        field: match UnseenDeletion::acknowledge(KIM) {
            Action::Set { field, .. } => field,
            _ => unreachable!(),
        },
        value,
    };
    for (action, is_allowed) in [
        (text(PluginField::Title, "Farbkreis"), true),
        (text(PluginField::Title, " Farbkreis"), false),
        (text(PluginField::Title, ""), false),
        (text(PluginField::Title, &"x".repeat(201)), false),
        (empty(PluginField::Title), false),
        (empty(PluginField::Desk), false),
        (empty(PluginField::Author), true),
        (empty(PluginField::Images), true),
        (text(PluginField::Description, &"ü".repeat(20_000)), true),
        (text(PluginField::Description, &"ü".repeat(20_001)), false),
        (images(&many[..10]), true),
        (images(&many), false),
        (images(&[image(1), image(1)]), false),
        (images(&[huge]), false),
        (text(PluginField::Images, "x"), false),
        (
            text(
                PluginField::Images,
                &image(1).to_string().replace("png", "svg"),
            ),
            false,
        ),
        (set(Field::new("title"), "Farbkreis"), false),
        (
            set(Field::new("file.content"), &image(1).content.to_string()),
            false,
        ),
        (set(Field::new("plugin.version."), "1"), false),
        (seen(Value::Bool(true)), true),
        (seen(Value::Text("x".into())), false),
        (
            Action::Set {
                field: PluginField::Title.to_field(),
                value: Value::Bool(true),
            },
            false,
        ),
    ] {
        let result = send(&mut with_page(), WRITE, (9, 1), action.clone(), &[]);
        let expected = is_allowed
            .then_some(())
            .ok_or(Refusal::InvalidPlugin.into());
        assert_eq!(result, expected, "{action:?}");
    }
}

#[test]
fn a_project_cannot_hide_among_the_plugins() {
    let entry = Entry::Change(ChangeContent {
        object: Plugin::object(OBJECT.project),
        action: page().remove(0),
        ..change(1, KIM, NOON, "")
    });
    let result = server().receive(person(KIM, WRITE), entry, at(NOON));
    assert_eq!(result.unwrap_err(), Refusal::InvalidPlugin.into());
}

#[test]
fn contents_must_be_uploaded_and_images_genuine() {
    let picture = || set(PluginField::Images.to_field(), &image(1).to_string());
    let (missing, invalid) = (Refusal::ContentMissing, Refusal::InvalidPlugin);
    let hidden = in_projects(Some((false, true)), None);
    for (action, content, is_genuine, expected) in [
        (picture(), ContentOrigin::Own, true, None),
        (picture(), ContentOrigin::Own, false, Some(invalid)),
        // Auch hier erfährt niemand etwas über fremde Inhalte.
        (picture(), ContentOrigin::Unknown, false, Some(missing)),
        (picture(), hidden, true, Some(missing)),
        // Was in den Dateien steht, prüft niemand.
        (version("1", 1), ContentOrigin::Own, false, None),
        (
            version("1", 1),
            ContentOrigin::Unknown,
            false,
            Some(missing),
        ),
        (version("1", 1), hidden, false, Some(missing)),
    ] {
        let mut server = with_page();
        server.content = content;
        server.is_genuine = is_genuine;
        let result = send(&mut server, WRITE, (9, 1), action, &[]);
        assert_eq!(result.err(), expected.map(Into::into), "{content:?}");
    }
}

#[test]
fn a_version_needs_a_complete_page_and_valid_details() {
    let invalid = Err(Refusal::InvalidPlugin.into());
    let mut server = server();
    assert_eq!(
        send(&mut server, WRITE, (8, 1), version("1", 1), &[]),
        invalid
    );
    let title = page().remove(0);
    send(&mut server, WRITE, (1, 0), title, &[]).unwrap();
    assert_eq!(
        send(&mut server, WRITE, (8, 1), version("1", 1), &[]),
        invalid
    );

    let Action::Set {
        value: Value::Text(text),
        ..
    } = version("1", 1)
    else {
        unreachable!()
    };
    for (field, text) in [
        ("plugin.version.2", text.clone()),
        ("plugin.version.1", text.replace("a.lua", "../a.lua")),
        ("plugin.version.1", text.replace("2.1", "")),
        ("plugin.version.1", text.replace("\n1\n", "\n2\n")),
    ] {
        let action = set(Field::new(field), &text);
        let result = send(&mut with_page(), WRITE, (9, 1), action, &[]);
        assert_eq!(result, invalid, "{text}");
    }
}

#[test]
fn a_number_stays_taken_whatever_the_timestamp_says() {
    let taken = Err(Refusal::PluginNumberTaken.into());
    let mut server = with_page();
    send(&mut server, WRITE, (3, 10), version("1.0-B", 1), &[]).unwrap();
    // Früher geschrieben, aber später angekommen. Auch dieselben Dateien zählen nicht,
    // sonst stünde jemand anderes als Hochladender da.
    for (id, action) in [
        (4, version("1.0-B", 2)),
        (5, version("1.0-b", 1)),
        (6, version("1.0-B", 1)),
    ] {
        assert_eq!(send(&mut server, WRITE, (id, 5), action, &[]), taken);
    }

    // Auch nach dem Löschen. Zurückholen geht nur unverändert.
    let delete = [Permission::DeletePlugins];
    send(&mut server, &delete, (7, 20), deletion("1.0-B"), &[3]).unwrap();
    for (id, action, seen) in [
        (8, version("1.0-B", 2), &[7][..]),
        (9, version("1.0-B", 1), &[]),
        (10, version("1.0-B", 1), &[3]),
    ] {
        assert_eq!(send(&mut server, WRITE, (id, 30), action, seen), taken);
    }
    send(&mut server, WRITE, (11, 30), version("1.0-B", 1), &[7]).unwrap();
    let view = ConflictView::new(&server.history, &server.decisions, &|_| false);
    let versions = PluginVersion::all(&view, OBJECT.object);
    assert_eq!(versions.len(), 1);
    assert_eq!(versions[0].change, Id::from_u128(3));
    assert!(!versions[0].is_deleted);
}

#[test]
fn deleting_needs_its_own_right() {
    let mut server = with_page();
    send(&mut server, WRITE, (3, 1), version("1", 1), &[]).unwrap();
    let refused = |permission| Err(Refusal::MissingPermission(permission).into());
    let delete = &[Permission::DeletePlugins];
    // Auch wer alles selbst hochgeladen hat, darf es nicht deshalb löschen.
    for action in [deletion("1"), Action::Delete] {
        let result = send(&mut server, WRITE, (4, 2), action, &[3]);
        assert_eq!(result, refused(Permission::DeletePlugins));
    }
    send(&mut server, delete, (5, 2), deletion("1"), &[3]).unwrap();
    send(&mut server, delete, (6, 3), Action::Delete, &[1, 2, 5]).unwrap();
    // Zurückholen darf dagegen, wer schreiben darf.
    for (id, action, seen) in [(7, version("1", 1), 5), (8, Action::Restore, 6)] {
        let result = send(&mut server, delete, (id, 4), action.clone(), &[seen]);
        assert_eq!(result, refused(Permission::WritePlugins));
        send(&mut server, WRITE, (id, 4), action, &[seen]).unwrap();
    }
}

/// Kims Version ist abgelehnt, weil es die Nummer schon gab. Kim löscht sie, ohne es
/// zu wissen.
#[test]
fn deleting_a_refused_version_spares_the_other_one() {
    let mut server = with_page();
    send(&mut server, WRITE, (3, 1), version("1", 1), &[]).unwrap();
    let delete = &[Permission::DeletePlugins];
    let invalid = Err(Refusal::InvalidPlugin.into());
    for (action, seen) in [
        (deletion("1"), &[99][..]),
        (deletion("1"), &[]),
        (deletion("2"), &[3]),
    ] {
        assert_eq!(send(&mut server, delete, (5, 2), action, seen), invalid);
    }
}

/// Der Plugin-Share gehört zu keinem Projekt. Eine Rolle dort öffnet ihn nicht und
/// nimmt auch nichts weg.
#[test]
fn project_roles_do_not_count_for_plugins() {
    let access = |is_owner, entry: Option<PermissionSet>| ProjectAccess { is_owner, entry };
    let all_in_project = access(false, Some(Permission::ALL.into_iter().collect()));
    let nothing = access(false, Some(PermissionSet::EMPTY));
    let denied = |permission| Err(Refusal::MissingPermission(permission).into());
    let (write, delete) = (Permission::WritePlugins, Permission::DeletePlugins);
    for access in [all_in_project, access(true, None), nothing] {
        let mut server = with_page();
        server.access = access;
        let mut send = |permissions: &[Permission], id, action| {
            send(&mut server, permissions, (id, 1), action, &[])
        };
        assert_eq!(send(&[], 8, version("1", 1)), denied(write));
        assert_eq!(send(&[], 8, Action::Delete), denied(delete));
        assert_eq!(send(WRITE, 8, version("1", 1)), Ok(()));
        assert_eq!(send(&[delete], 9, Action::Delete), Ok(()));
    }
}
