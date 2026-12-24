use ep_core::{
    Accepted, Action, ChangeContent, Choice, Confirmation, Day, Decision, Entry, Field, MainServer,
    ObjectRef, Period, Permission, Scope, ServerList, Term, Timestamp, Value,
};
use proptest::{collection::btree_set, prelude::*};

use super::*;
use crate::{EntryDigest, SecretKey};

const TERM: Term = Term {
    promotions: 1,
    revision: 2,
};

fn any_id() -> impl Strategy<Value = Id> + Clone {
    any::<u128>().prop_map(Id::from_u128)
}

fn any_timestamp() -> impl Strategy<Value = Timestamp> + Clone {
    (any::<u64>(), any::<u32>(), any_id()).prop_map(|(millis, counter, device)| {
        Timestamp::from_parts(WallTime::from_unix_millis(millis), counter, device)
    })
}

pub fn any_entry() -> impl Strategy<Value = Entry> {
    let value = prop_oneof![
        Just(Value::Empty),
        any::<bool>().prop_map(Value::Bool),
        any::<i64>().prop_map(Value::Integer),
        any::<String>().prop_map(Value::Text),
        any_id().prop_map(Value::Id),
    ];
    let action = prop_oneof![
        (any::<String>(), value).prop_map(|(field, value)| Action::Set {
            field: Field::new(field),
            value
        }),
        Just(Action::Delete),
        Just(Action::Restore),
    ];
    let object = (any_id(), any_id()).prop_map(|(project, object)| ObjectRef { project, object });
    let ids = btree_set(any_id(), 0..4);
    let scope = prop_oneof![
        any::<String>().prop_map(|field| Scope::Field(Field::new(field))),
        Just(Scope::Deletion),
    ];
    let head = (any_timestamp(), any_id(), object, any_id());
    prop_oneof![
        (head.clone(), action, ids.clone(), ids.clone()).prop_map(
            |((timestamp, author, object, id), action, seen, seen_decisions)| {
                Entry::Change(ChangeContent {
                    timestamp,
                    id,
                    author,
                    object,
                    action,
                    seen,
                    seen_decisions,
                })
            }
        ),
        (head, scope, ids, any_id()).prop_map(
            |((timestamp, author, object, conflict), scope, contenders, keep)| {
                Entry::Decision(Decision {
                    timestamp,
                    author,
                    choice: Choice {
                        conflict,
                        object,
                        scope,
                        contenders,
                        keep,
                    },
                })
            }
        ),
    ]
}

fn server_round_trip(message: &ServerMessage) {
    let read = ServerMessage::from_json(&message.to_json()).unwrap();
    assert_eq!(read, *message);
}

fn client_round_trip(message: &ClientMessage) {
    let read = ClientMessage::from_json(&message.to_json()).unwrap();
    assert_eq!(read, *message);
}

proptest! {
    /// Nach der Übertragung passt auch jede Unterschrift noch.
    #[test]
    fn entries_survive_the_transfer(entry in any_entry(), written_at in any_timestamp(),
                                    (promotions, revision) in any::<(u32, u32)>(),
                                    number in any::<u64>(),
                                    may_resolve in any::<bool>()) {
        let (device, server) = (SecretKey::from_bytes(&[1; 32]), SecretKey::from_bytes(&[2; 32]));
        let signed = SignedEntry::new(entry.clone(), &device);
        let message = ClientMessage::Push(vec![signed.clone()]);
        let ClientMessage::Push(read) = ClientMessage::from_json(&message.to_json()).unwrap()
        else { unreachable!() };
        prop_assert_eq!(&read[0], &signed);
        prop_assert!(read[0].verify(device.public()).is_ok());

        let accepted = Accepted { entry, written_at, may_resolve };
        let place = Place { term: Term { promotions, revision }, number };
        let standing = Standing::Final;
        let server_signature =
            Receipt::sign(&server, standing, &accepted, &signed.signature, place);
        let receipt = Receipt {
            standing,
            confirmation: Confirmation {
                accepted,
                device_signature: signed.signature,
                place,
                server_signature,
            },
        };
        let message = ServerMessage::Confirmed(vec![receipt.clone()]);
        let ServerMessage::Confirmed(read) = ServerMessage::from_json(&message.to_json()).unwrap()
        else { unreachable!() };
        prop_assert_eq!(&read[0], &receipt);
        prop_assert!(read[0].verify(server.public()).is_ok());
        client_round_trip(&ClientMessage::Return(vec![receipt]));
    }
}

#[test]
fn all_other_messages_survive_the_transfer() {
    let key = SecretKey::from_bytes(&[1; 32]);
    let signature = key.sign(b"x");
    client_round_trip(&ClientMessage::Hello(Hello {
        versions: vec![1, 2],
        device: key.public(),
        nonce: [3; 32],
    }));
    let place = Place {
        term: TERM,
        number: 7,
    };
    for last in [
        None,
        Some(LastKnown {
            place,
            signature: signature.clone(),
        }),
    ] {
        client_round_trip(&ClientMessage::Proof(Proof {
            signature: signature.clone(),
            data_state: last.as_ref().map(|_| Id::from_u128(9)),
            withheld: last.as_ref().map(|_| vec![2, 7]),
            understands_lists: last.is_some(),
            understands_hidden_bookings: last.is_some(),
            last,
        }));
    }
    client_round_trip(&ClientMessage::AskRefused(vec![EntryDigest([8; 32])]));
    server_round_trip(&ServerMessage::Welcome(Welcome {
        version: 1,
        server: key.public(),
        nonce: [4; 32],
        standing: Standing::Provisional,
        term: TERM,
        time: WallTime::from_unix_millis(6),
        account: Id::from_u128(7),
        signature: signature.clone(),
    }));
    let state = DataState {
        id: Id::from_u128(9),
        newest: u64::MAX,
    };
    for data_state in [None, Some(state)] {
        server_round_trip(&ServerMessage::Ready {
            resumed: true,
            data_state,
            lists: data_state.map(|_| server_lists()).unwrap_or_default(),
            remembers_refusals: data_state.is_some(),
        });
    }
    server_round_trip(&ServerMessage::Refused(vec![RefusalReceipt {
        standing: Standing::Final,
        entry: EntryDigest([8; 32]),
        refusal: Refusal::MissingPermission(Permission::EditProjects),
        signature,
    }]));
    server_round_trip(&ServerMessage::Withheld(vec![Withheld {
        place,
        confirmation: Signature::from_bytes([1]),
        entry: EntryDigest([8; 32]),
        signature: Signature::from_bytes([2]),
    }]));
    let day = Day::from_days_since_1970;
    for (period, has_more) in [
        (None, false),
        (Period::new(day(-3), day(20_000)).ok(), true),
    ] {
        server_round_trip(&ServerMessage::HiddenBookings {
            bookings: vec![booking(period)],
            has_more,
        });
    }
    for fault in [Fault::Version, Fault::WrongSender] {
        server_round_trip(&ServerMessage::Fault(fault));
    }
}

/// Diese Texte schreiben und lesen ausgelieferte Programme. Schlägt der Test
/// fehl, braucht das Protokoll eine neue Version.
#[test]
fn format_of_version_1_does_not_change() {
    let device = Id::from_u128(0xa);
    let change = Entry::Change(ChangeContent {
        timestamp: Timestamp::from_parts(WallTime::from_unix_millis(5), 6, device),
        id: Id::from_u128(1),
        author: Id::from_u128(2),
        object: ObjectRef {
            project: Id::from_u128(3),
            object: Id::from_u128(4),
        },
        action: Action::Set {
            field: Field::new("title"),
            value: Value::Text("Kiste".into()),
        },
        seen: [Id::from_u128(7)].into(),
        seen_decisions: [].into(),
    });
    let push = ClientMessage::Push(vec![SignedEntry {
        entry: change.clone(),
        signature: Signature::from_bytes([0xab]),
    }]);
    let id = |digit: &str| format!("{digit:0>32}");
    let expected = format!(
        concat!(
            r#"{{"type":"push","entries":[{{"entry":{{"change":{{"#,
            r#""timestamp":{{"time":5,"counter":6,"device":"{}"}},"#,
            r#""id":"{}","author":"{}","project":"{}","object":"{}","#,
            r#""action":{{"set":{{"field":"title","value":{{"text":"Kiste"}}}}}},"#,
            r#""seen":["{}"],"seen_decisions":[]}}}},"signature":"ab"}}]}}"#
        ),
        id("a"),
        id("1"),
        id("2"),
        id("3"),
        id("4"),
        id("7"),
    );
    assert_eq!(push.to_json(), expected);
    // Auch die unterschriebenen Bytes müssen gleich bleiben.
    let digest = EntryDigest::of(&change);
    let text = serde_json::to_string(&crate::hex::Hex(digest.0)).unwrap();
    assert_eq!(
        text,
        "\"9952a60cecefdefe1935736a177fef71bf0df64ce4a06d3437b6f3c85cf64cc0\""
    );
}

fn booking(period: Option<Period>) -> HiddenBooking {
    HiddenBooking {
        material: Id::from_u128(0xc),
        period,
        quantity: 8,
    }
}

/// Mehr als Material, Menge und Zeitraum darf niemand erfahren, dem das Leserecht
/// für das Projekt fehlt.
#[test]
fn hidden_bookings_say_nothing_else() {
    let day = Day::from_days_since_1970;
    let period = Period::new(day(5), day(7)).ok();
    let message = ServerMessage::HiddenBookings {
        bookings: vec![booking(period), booking(None)],
        has_more: false,
    };
    let material = format!("{:0>32}", "c");
    let bookings = format!(
        r#"[{{"material":"{material}","period":[5,7],"quantity":8}},{{"material":"{material}","quantity":8}}]"#
    );
    let expected = format!(r#"{{"type":"hidden_bookings","bookings":{bookings}}}"#);
    assert_eq!(message.to_json(), expected);

    let texts = [booking(period), booking(None)];
    assert_eq!(hidden_bookings_to_json(&texts), bookings);
    assert_eq!(hidden_bookings_from_json(&bookings).unwrap(), texts);
    // Ein Zeitraum, der vor seinem Anfang endet, ist unlesbar.
    let reversed = bookings.replace("[5,7]", "[7,5]");
    assert!(hidden_bookings_from_json(&reversed).is_err());
}

#[test]
fn newest_common_version_is_chosen() {
    for (ours, theirs, expected) in [
        (&[1][..], &[1][..], Some(1)),
        // Eine Seite ist schon neuer und kennt die vorherige noch.
        (&[1, 2], &[1], Some(1)),
        (&[1], &[1, 2], Some(1)),
        (&[2, 3], &[3, 2], Some(3)),
        (&[2, 3], &[1], None),
        (&[1], &[], None),
    ] {
        assert_eq!(choose_version(ours, theirs), expected);
    }
}

#[test]
fn unknown_details_are_ignored_but_wrong_ones_are_not() {
    let ready = r#"{"type":"ready","resumed":true,"neu":[1]}"#;
    let read = ServerMessage::from_json(ready).unwrap();
    let expected = ServerMessage::Ready {
        resumed: true,
        data_state: None,
        lists: Vec::new(),
        remembers_refusals: false,
    };
    assert_eq!(read, expected);
    // Ohne Kennung sieht die Nachricht aus wie früher.
    assert_eq!(expected.to_json(), r#"{"type":"ready","resumed":true}"#);
    // Ein Gerät, das Platzhalter noch nicht kennt, nennt auch keine.
    let proof = r#"{"type":"proof","signature":"ab","last":null}"#;
    let ClientMessage::Proof(read) = ClientMessage::from_json(proof).unwrap() else {
        unreachable!()
    };
    assert_eq!(read.withheld, None);
    assert!(!read.understands_lists);
    assert!(!read.understands_hidden_bookings);
    assert_eq!(ClientMessage::Proof(read).to_json(), proof);
    let fault = ServerMessage::from_json(r#"{"type":"fault","reason":"aus der Zukunft"}"#);
    assert_eq!(fault.unwrap(), ServerMessage::Fault(Fault::Unknown));
    for wrong in ["", "{}", r#"{"type":"ready"}"#, r#"{"type":"neu"}"#] {
        assert!(ServerMessage::from_json(wrong).is_err(), "{wrong}");
    }
}

fn server_lists() -> Vec<SignedServerList> {
    let server = |number: u8| MainServer {
        key: SecretKey::from_bytes(&[number; 32]).public().into(),
        address: format!("https://s{number}.example.com"),
    };
    [None, Some(server(2))]
        .into_iter()
        .map(|second| {
            let list = ServerList::from_parts(TERM, server(1), second).unwrap();
            SecretKey::from_bytes(&[1; 32]).sign_list(list)
        })
        .collect()
}
