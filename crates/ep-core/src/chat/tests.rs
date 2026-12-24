use std::collections::BTreeSet;

use proptest::prelude::*;

use super::*;
use crate::{
    Account, Change, DeletedObject, Denied, FileContent, FileName, InitialSetup, WallTime,
};

pub const KIM: Id = Id::from_u128(0x10);
pub const ALEX: Id = Id::from_u128(0x20);
pub const ZOE: Id = Id::from_u128(0x30);
pub const GALA: ChatTarget = ChatTarget::Project(Id::from_u128(0x99));
const MESSAGE_ID: Id = Id::from_u128(7);

pub fn at(millis: u64, device: Id) -> Timestamp {
    Timestamp::from_parts(WallTime::from_unix_millis(millis), 0, device)
}

/// Eine Änderung an [`MESSAGE_ID`]. Das Gerät heißt wie die Person.
fn change(id: u128, author: Id, action: Action) -> ChangeContent {
    ChangeContent {
        timestamp: at(id as u64, author),
        id: Id::from_u128(id),
        author,
        object: ChatMessage::object(MESSAGE_ID),
        action,
        seen: BTreeSet::new(),
        seen_decisions: BTreeSet::new(),
    }
}

fn written(content: &str) -> Action {
    Action::Set {
        field: ChatMessage::field(),
        value: Value::Text(content.to_owned()),
    }
}

fn history(changes: impl IntoIterator<Item = ChangeContent>) -> History {
    let mut history = History::default();
    for content in changes {
        history.insert(Change {
            content,
            signature: None,
        });
    }
    history
}

pub fn message(target: ChatTarget, author: Id, sent: Timestamp) -> ChatMessage {
    ChatMessage {
        id: MESSAGE_ID,
        target,
        author,
        sent,
        text: "Hallo".to_owned(),
        attachments: Vec::new(),
    }
}

#[test]
fn messages_come_back_as_written() {
    for target in [GALA, ChatTarget::Person(ALEX)] {
        let action = ChatMessage::create(target, "  Hallo\n\nBis gleich \n", &[]).unwrap();
        let found = ChatMessage::from_change(&change(1, KIM, action)).unwrap();
        let expected = ChatMessage {
            text: "Hallo\n\nBis gleich".to_owned(),
            ..message(target, KIM, at(1, KIM))
        };
        assert_eq!(found, expected);
    }
}

fn attachments() -> Vec<Attachment> {
    let content = |number: u8| FileContent {
        hash: [number; 32],
        size: number.into(),
    };
    vec![
        Attachment {
            name: FileName::new("Plan  Bühne 2.pdf").unwrap(),
            content: content(1),
            voice: None,
        },
        Attachment {
            name: FileName::new("Sprachnachricht.webm").unwrap(),
            content: content(2),
            voice: Some(4200),
        },
    ]
}

#[test]
fn attachments_come_back_as_written() {
    for text in ["", "Hier\nfile x"] {
        let action = ChatMessage::create(GALA, text, &attachments()).unwrap();
        let found = ChatMessage::from_change(&change(1, KIM, action)).unwrap();
        assert_eq!(found.attachments, attachments());
        assert_eq!((found.target, found.text.as_str()), (GALA, text));
    }
    let many = vec![attachments()[0].clone(); ChatMessage::MAX_ATTACHMENTS + 1];
    assert!(ChatMessage::create(GALA, "", &many[1..]).is_ok());
    assert_eq!(
        ChatMessage::create(GALA, "", &many),
        Err(ChatError::TooManyAttachments)
    );
}

#[test]
fn damaged_attachments_make_the_message_invalid() {
    let file = attachments()[0].to_string();
    let head = format!("project {ALEX}");
    let is_valid =
        |content: String| ChatMessage::from_change(&change(1, KIM, written(&content))).is_some();
    assert!(is_valid(format!("{head} 1\n{file}\n")));
    for bad in [
        format!("{head} 0\nHallo"),
        format!("{head} 01\n{file}\n"),
        format!("{head} 11\n{file}\n"),
        format!("{head} 1 \n{file}\n"),
        format!("{head} 1\n{file}"),
        format!("{head} 2\n{file}\n"),
        format!("{head} 1\n{file} \n"),
        format!("{head} 1\n{}\n", file.replace("Plan", "../Plan")),
        format!("{head} 1\n{}\n", file.replace("file", "voice")),
        format!("{head} 1\n{}\n", file.replace("file", "link")),
    ] {
        assert!(!is_valid(bad.clone()), "{bad}");
    }
}

#[test]
fn text_must_not_be_empty_or_too_long() {
    let longest = "ä".repeat(ChatMessage::MAX_LENGTH);
    assert!(ChatMessage::create(GALA, &longest, &[]).is_ok());
    assert_eq!(
        ChatMessage::create(GALA, &format!("{longest}x"), &[]),
        Err(ChatError::TooLong)
    );
    assert_eq!(
        ChatMessage::create(GALA, " \n\t", &[]),
        Err(ChatError::Empty)
    );
}

#[test]
fn a_direct_message_is_only_for_two() {
    let direct = message(ChatTarget::Person(ALEX), KIM, at(1, KIM));
    assert_eq!(direct.only_for(), Some([KIM, ALEX]));
    assert_eq!(direct.chat_for(KIM), ChatTarget::Person(ALEX));
    assert_eq!(direct.chat_for(ALEX), ChatTarget::Person(KIM));
    let open = message(GALA, KIM, at(1, KIM));
    assert_eq!(open.only_for(), None);
    assert_eq!(open.chat_for(ALEX), GALA);
}

#[test]
fn server_accepts_only_whole_messages() {
    let nothing = History::default();
    let to_alex = ChatMessage::create(ChatTarget::Person(ALEX), "Hallo", &[]).unwrap();
    let good = change(1, KIM, to_alex.clone());
    assert_eq!(check_chat_change(&nothing, &good, false, false), Ok(()));

    let other_field = Action::Set {
        field: Field::new("title"),
        value: Value::Text(format!("project {ALEX}\nHallo")),
    };
    let long = "x".repeat(ChatMessage::MAX_LENGTH + 1);
    let bad = [
        // An sich selbst.
        change(1, ALEX, to_alex.clone()),
        change(1, KIM, other_field),
        change(1, KIM, written(&format!("project {ALEX}"))),
        change(1, KIM, written(&format!("project {ALEX}\n "))),
        change(1, KIM, written(&format!("project {ALEX}\n{long}"))),
        change(1, KIM, written(&format!("team {ALEX}\nHallo"))),
        change(1, KIM, written("person 7\nHallo")),
        change(1, KIM, Action::Delete),
        change(1, KIM, Action::Restore),
        // Sonst sähe es im Verlauf wie ein Projekt aus.
        ChangeContent {
            object: ChatMessage::object(CHAT),
            ..good
        },
    ];
    for change in bad {
        let refused = check_chat_change(&nothing, &change, true, false);
        assert_eq!(refused, Err(Refusal::InvalidMessage), "{change:?}");
    }
}

#[test]
fn messages_never_change_and_only_some_delete_them() {
    let check = |target, author, action: Action, is_admin| {
        let sent = change(1, KIM, ChatMessage::create(target, "Hallo", &[]).unwrap());
        // Löschen geht auch, wenn es die andere Person nicht mehr gibt.
        let [gone, there] = [true, false].map(|is_deleted| {
            let next = change(2, author, action.clone());
            check_chat_change(&history([sent.clone()]), &next, is_admin, is_deleted)
        });
        assert_eq!(gone, there);
        there
    };
    let direct = ChatTarget::Person(ALEX);
    for (target, author, is_admin, expected) in [
        (GALA, KIM, false, Ok(())),
        (GALA, ALEX, false, Err(Refusal::ForeignMessage)),
        (GALA, ZOE, true, Ok(())),
        (direct, KIM, false, Ok(())),
        (direct, ALEX, true, Err(Refusal::ForeignMessage)),
        (direct, ZOE, true, Err(Refusal::ForeignMessage)),
    ] {
        assert_eq!(check(target, author, Action::Delete, is_admin), expected);
        let edit = ChatMessage::create(target, "Anders", &[]).unwrap();
        for action in [edit, Action::Restore] {
            let refused = check(target, author, action, is_admin);
            assert_eq!(refused, Err(Refusal::InvalidMessage));
        }
    }
}

#[test]
fn deleted_messages_are_gone_for_good() {
    let sent = change(1, KIM, ChatMessage::create(GALA, "Hallo", &[]).unwrap());
    let mut history = history([sent]);
    assert_eq!(ChatMessage::all(&history).len(), 1);
    history.insert(Change {
        content: change(2, KIM, Action::Delete),
        signature: None,
    });
    // Zweimal löschen, etwa auf zwei Geräten, stört nicht.
    let again = change(3, KIM, Action::Delete);
    assert_eq!(check_chat_change(&history, &again, false, false), Ok(()));
    assert_eq!(ChatMessage::all(&history), []);
    assert_eq!(ChatMessage::find(&history, MESSAGE_ID), None);
    assert_eq!(DeletedObject::all(&history), []);
}

fn with(id: Id, permissions: &[Permission]) -> Person {
    let account = Account::new(id, permissions.iter().copied().collect());
    Person::from_local_login(account, &InitialSetup::open())
}

#[test]
fn seeing_an_attachment_is_not_saving_it() {
    use ContentPurpose::{Save, Show};
    for (target, read, other) in [
        (GALA, Permission::ReadChat, Permission::ReadDirect),
        (
            ChatTarget::Person(ALEX),
            Permission::ReadDirect,
            Permission::ReadChat,
        ),
    ] {
        let message = message(target, KIM, at(1, KIM));
        let check = |permissions: &[Permission], purpose, can_be_shown| {
            message.check_attachment(with(ALEX, permissions), purpose, can_be_shown)
        };
        let denied = Err(SharingDenied::Denied(Denied::MissingPermission(
            Permission::DownloadFiles,
        )));
        assert_eq!(check(&[read], Show, true), Ok(()));
        assert_eq!(check(&[read], Show, false), denied);
        for can_be_shown in [true, false] {
            assert_eq!(check(&[read], Save, can_be_shown), denied);
            for purpose in [Show, Save] {
                let both = [read, Permission::DownloadFiles];
                assert_eq!(check(&both, purpose, can_be_shown), Ok(()));
            }
        }
        // Ohne Leserecht in genau diesem Bereich gibt es die Nachricht nicht.
        for permissions in [&[][..], &[other, Permission::DownloadFiles]] {
            let hidden = Err(SharingDenied::NotVisible(AccessDenied::NotShared));
            assert_eq!(check(permissions, Show, true), hidden);
        }
    }
    // Fremde Direktnachrichten sieht auch ein Admin nicht.
    let mut setup = InitialSetup::open();
    setup.complete(ZOE).unwrap();
    let admin = Person::from_local_login(Account::new(ZOE, [].into_iter().collect()), &setup);
    assert!(message(GALA, KIM, at(1, KIM)).is_readable_by(admin));
    assert!(!message(ChatTarget::Person(ALEX), KIM, at(1, KIM)).is_readable_by(admin));
}

proptest! {
    /// Fremder Text wird nie zu einem anderen Ziel, egal was darin steht.
    #[test]
    fn text_never_changes_the_target(text in "[a-z0-9 \n]{1,80}") {
        let direct = ChatTarget::Person(ALEX);
        if let Ok(action) = ChatMessage::create(direct, &format!("project {KIM}\n{text}"), &[]) {
            let found = ChatMessage::from_change(&change(1, KIM, action)).unwrap();
            prop_assert_eq!(found.target, direct);
        }
    }
}

#[test]
fn direct_messages_are_recognized_even_when_deleted() {
    let create = |target| ChatMessage::create(target, "Hallo", &[]).unwrap();
    let to_alex = change(1, KIM, create(ChatTarget::Person(ALEX)));
    let nothing = history([]);
    let expected = message(ChatTarget::Person(ALEX), KIM, at(1, KIM));
    let found = direct_message_of(&nothing, &to_alex);
    assert_eq!(found.as_ref(), Some(&expected));
    let to_all = change(1, KIM, create(GALA));
    assert_eq!(direct_message_of(&nothing, &to_all), None);

    // Eine Löschung verrät allein nicht, wohin die Nachricht ging.
    let deletion = change(2, KIM, Action::Delete);
    assert_eq!(direct_message_of(&nothing, &deletion), None);
    let known = history([to_alex]);
    assert_eq!(direct_message_of(&known, &deletion), Some(expected));
    let known = history([to_all]);
    assert_eq!(direct_message_of(&known, &deletion), None);
    // Unter derselben Kennung steht schon etwas anderes.
    let other = change(3, KIM, create(ChatTarget::Person(ALEX)));
    assert_eq!(direct_message_of(&known, &other), None);
}

#[test]
fn only_real_direct_messages_for_this_person_are_accepted() {
    let nothing = history([]);
    let text = |target| ChatMessage::create(target, "Hallo", &[]).unwrap();
    let good = change(1, KIM, text(ChatTarget::Person(ALEX)));
    let accepts = |change: &ChangeContent, me, author, to| {
        accepts_direct_message(&nothing, change, me, author, to)
    };
    assert!(accepts(&good, ALEX, KIM, ALEX));
    // Auf dem zweiten Gerät des Verfassers.
    assert!(accepts(&good, KIM, KIM, ALEX));
    assert!(!accepts(&good, ZOE, KIM, ALEX));
    // Das Gerät gehört jemand anderem, oder der Umschlag ging woanders hin.
    assert!(!accepts(&good, ALEX, ZOE, ALEX));
    assert!(!accepts(&good, ZOE, KIM, ZOE));
    // Nichts anderes kommt in einem Umschlag an.
    assert!(!accepts(&change(1, KIM, text(GALA)), ALEX, KIM, ALEX));
    assert!(!accepts(&change(1, KIM, Action::Delete), ALEX, KIM, ALEX));
    let project = ChangeContent {
        object: crate::Project::object(Id::from_u128(5)),
        ..good.clone()
    };
    assert!(!accepts(&project, ALEX, KIM, ALEX));

    let known = history([good.clone()]);
    let accepts =
        |change: &ChangeContent, author| accepts_direct_message(&known, change, ALEX, author, ALEX);
    assert!(accepts(&good, KIM), "noch einmal dieselbe");
    assert!(accepts(&change(2, KIM, Action::Delete), KIM));
    assert!(!accepts(&change(2, ZOE, Action::Delete), ZOE));
    let again = change(2, KIM, text(ChatTarget::Person(ALEX)));
    assert!(!accepts(&again, KIM), "zwei Nachrichten mit einer Kennung");
}
