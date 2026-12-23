use std::collections::BTreeSet;

use proptest::prelude::*;

use super::*;
use crate::{Account, Change, DeletedObject, Denied, FileContent, FileName, InitialSetup};

const KIM: Id = Id::from_u128(0x10);
const ALEX: Id = Id::from_u128(0x20);
const ZOE: Id = Id::from_u128(0x30);
const GALA: ChatTarget = ChatTarget::Project(Id::from_u128(0x99));
const MESSAGE_ID: Id = Id::from_u128(7);

fn at(millis: u64, device: Id) -> Timestamp {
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

fn message(target: ChatTarget, author: Id, sent: Timestamp) -> ChatMessage {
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

#[test]
fn late_messages_are_still_unread() {
    let mut marks = ReadMarks::new(WallTime::from_unix_millis(10));
    let old = message(GALA, KIM, at(10, KIM));
    let new = message(GALA, KIM, at(50, KIM));
    // Alex schrieb ohne Netz, die Nachricht kam erst nach der von Kim an.
    let late = message(GALA, ALEX, at(40, ALEX));
    assert!(!marks.is_unread(&old, ZOE));
    assert!(marks.mark(&new, ZOE));
    assert!(!marks.mark(&new, ZOE));
    assert!(!marks.is_unread(&new, ZOE));
    assert!(marks.is_unread(&late, ZOE));
    // Eigene Nachrichten sind nie ungelesen.
    assert!(!marks.is_unread(&late, ALEX));
    // Andere Chats bleiben ungelesen.
    let direct = message(ChatTarget::Person(ZOE), KIM, at(45, KIM));
    assert!(marks.is_unread(&direct, ZOE));
}

fn any_message() -> impl Strategy<Value = ChatMessage> {
    let author = prop::sample::select(vec![KIM, ALEX]);
    let target = prop::sample::select(vec![GALA, ChatTarget::Person(ZOE)]);
    (author, target, 0..100u64)
        .prop_map(|(author, target, time)| message(target, author, at(time, author)))
}

fn with(id: Id, permissions: &[Permission]) -> Person {
    let account = Account::new(id, permissions.iter().copied().collect());
    Person::from_local_login(account, &InitialSetup::open())
}

#[test]
fn seeing_an_attachment_is_not_saving_it() {
    use AttachmentPurpose::{Save, Show};
    let [plan, voice] = attachments().try_into().unwrap();
    let mut picture = plan.clone();
    picture.name = FileName::new("Foto.jpg").unwrap();
    for (target, read, other) in [
        (GALA, Permission::ReadChat, Permission::ReadDirect),
        (
            ChatTarget::Person(ALEX),
            Permission::ReadDirect,
            Permission::ReadChat,
        ),
    ] {
        let message = message(target, KIM, at(1, KIM));
        let check = |permissions: &[Permission], attachment, purpose| {
            message.check_attachment(with(ALEX, permissions), attachment, purpose)
        };
        let denied = Err(SharingDenied::Denied(Denied::MissingPermission(
            Permission::DownloadFiles,
        )));
        for shown in [&picture, &voice] {
            assert_eq!(check(&[read], shown, Show), Ok(()));
            assert_eq!(check(&[read], shown, Save), denied);
        }
        assert_eq!(check(&[read], &plan, Show), denied);
        assert_eq!(
            check(&[read, Permission::DownloadFiles], &plan, Save),
            Ok(())
        );
        // Ohne Leserecht in genau diesem Bereich gibt es die Nachricht nicht.
        for permissions in [&[][..], &[other, Permission::DownloadFiles]] {
            let hidden = Err(SharingDenied::NotVisible(AccessDenied::NotShared));
            assert_eq!(check(permissions, &picture, Show), hidden);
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
    /// Zwei Tabs merken sich zusammen genau das, was in einem von beiden
    /// gelesen wurde, egal in welcher Reihenfolge.
    #[test]
    fn tabs_agree_on_what_was_read(
        first in prop::collection::vec(any_message(), 0..12),
        second in prop::collection::vec(any_message(), 0..12),
        asked in any_message(),
    ) {
        let read = |messages: &[ChatMessage]| {
            let mut marks = ReadMarks::new(WallTime::from_unix_millis(5));
            for message in messages {
                marks.mark(message, ZOE);
            }
            marks
        };
        let (a, b) = (read(&first), read(&second));
        let (mut ab, mut ba) = (a.clone(), b.clone());
        ab.merge(&b);
        ba.merge(&a);
        prop_assert_eq!(&ab, &ba);
        prop_assert_eq!(
            ab.is_unread(&asked, ZOE),
            a.is_unread(&asked, ZOE) && b.is_unread(&asked, ZOE)
        );
    }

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
