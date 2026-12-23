//! Prüft mit echtem Server und echten Geräten, dass Nachrichten ankommen und
//! Direktnachrichten nur bei den beiden, für die sie sind.

mod common;

use common::{ALEX, Device, KIM, Server, case, eventually, http};
use ep_core::{
    Action, ChatMessage, ChatTarget, Entry, Id, Mutes, Permission, ReadMarks, Refusal, WallTime,
};
use serde_json::{Value, json};

const GALA: ChatTarget = ChatTarget::Project(Id::from_u128(10));
/// Eine dritte Person, die hier kein Gerät hat.
const ZOE: Id = Id::from_u128(0x30);
const RIGHTS: &[Permission] = &[
    Permission::ReadChat,
    Permission::WriteChat,
    Permission::ReadDirect,
    Permission::WriteDirect,
    Permission::ReadProjects,
    Permission::EditProjects,
];

/// Die Kennung 2 selbst steht für den Chat.
fn message_id(number: u128) -> Id {
    Id::from_u128(0x500 + number)
}

async fn say(device: &Device, id: u128, target: ChatTarget, text: &str) -> Entry {
    let object = ChatMessage::object(message_id(id));
    let action = ChatMessage::create(target, text, &[]).unwrap();
    device.change(object, action).await
}

async fn delete(device: &Device, id: u128) -> Entry {
    let object = ChatMessage::object(message_id(id));
    device.change(object, Action::Delete).await
}

async fn texts(device: &Device) -> Vec<String> {
    let messages = ChatMessage::all(&device.store.load().await.unwrap());
    let mut texts: Vec<_> = messages.into_iter().map(|message| message.text).collect();
    texts.sort();
    texts
}

/// Wartet, bis jedes Gerät alles kennt und genau diese Nachrichten zeigt. Auch
/// im Verlauf darf sonst nichts aus dem Chat stehen.
async fn settle(server: &Server, devices: &[(&Device, &[&str])]) {
    eventually("jedes Gerät hat genau seine Nachrichten", async || {
        let newest = server.store.last_number().await.unwrap();
        for (device, _) in devices {
            let last = device.store.last_place().await.unwrap();
            let is_complete = device.waiting().await.is_empty()
                && last.map_or(0, |last| last.place.number) == newest;
            if !is_complete {
                return None;
            }
        }
        for (device, expected) in devices {
            assert_eq!(texts(device).await, *expected);
            let history = device.store.load().await.unwrap();
            for (change, _) in history.iter() {
                let message = ChatMessage::from_change(change);
                let only_for = message.and_then(|message| message.only_for());
                assert!(only_for.is_none_or(|people| people.contains(&device.person)));
            }
        }
        Some(())
    })
    .await;
}

#[tokio::test]
async fn direct_messages_reach_only_the_two() {
    let mut server = Server::start(RIGHTS).await;
    let mut kim = Device::new(&server, KIM).await;
    let mut alex = Device::new(&server, ALEX).await;
    kim.connect(&server.address()).await;
    alex.connect(&server.address()).await;

    say(&kim, 1, GALA, "an alle").await;
    say(&kim, 2, ChatTarget::Person(ALEX), "an Alex").await;
    say(&kim, 3, ChatTarget::Person(ZOE), "Kim an Zoe").await;
    // Kim ist Admin und erfährt trotzdem nichts davon.
    say(&alex, 4, ChatTarget::Person(ZOE), "Alex an Zoe").await;
    let for_kim: &[&str] = &["Kim an Zoe", "an Alex", "an alle"];
    let for_alex: &[&str] = &["Alex an Zoe", "an Alex", "an alle"];
    settle(&server, &[(&kim, for_kim), (&alex, for_alex)]).await;
    assert_eq!(kim.store.withheld().await.unwrap().len(), 1);
    assert_eq!(alex.store.withheld().await.unwrap().len(), 1);

    // Auch die Löschung sehen nur die beiden.
    delete(&kim, 2).await;
    delete(&kim, 3).await;
    settle(
        &server,
        &[(&kim, &["an alle"]), (&alex, &["Alex an Zoe", "an alle"])],
    )
    .await;
    assert_eq!(alex.store.withheld().await.unwrap().len(), 2);

    // Ein neues Gerät holt alles von vorn, ein Neustart ändert nichts.
    server.stop().await;
    server.restart().await;
    let mut new = Device::new(&server, ALEX).await;
    new.connect(&server.address()).await;
    settle(&server, &[(&new, &["Alex an Zoe", "an alle"])]).await;
    assert_eq!(new.store.withheld().await.unwrap().len(), 2);
}

#[tokio::test]
async fn messages_written_offline_arrive_later() {
    let server = Server::start(RIGHTS).await;
    let mut kim = Device::new(&server, KIM).await;
    let mut alex = Device::new(&server, ALEX).await;
    alex.connect(&server.address()).await;
    say(&kim, 1, GALA, "ohne Netz").await;
    say(&alex, 2, GALA, "mit Netz").await;
    assert_eq!(texts(&kim).await, ["ohne Netz"]);
    kim.connect(&server.address()).await;
    let both: &[&str] = &["mit Netz", "ohne Netz"];
    settle(&server, &[(&kim, both), (&alex, both)]).await;
}

/// Sonst läge die Nachricht für immer ungelesen auf dem Server.
#[tokio::test]
async fn messages_to_an_account_deleted_meanwhile_come_back() {
    let server = Server::start(RIGHTS).await;
    let mut kim = Device::new(&server, KIM).await;
    let to_alex = ChatTarget::Person(ALEX);
    kim.connect(&server.address()).await;
    say(&kim, 1, to_alex, "noch da").await;
    settle(&server, &[(&kim, &["noch da"])]).await;
    kim.disconnect();

    let late = say(&kim, 2, to_alex, "zu spät").await;
    say(&kim, 3, GALA, "an alle").await;
    assert!(
        server
            .store
            .delete_account(KIM, ALEX, WallTime::from_unix_millis(1))
            .await
            .unwrap()
    );
    kim.connect(&server.address()).await;
    eventually("nur die eine Nachricht ist abgelehnt", async || {
        let refused = kim.store.refused().await.unwrap();
        (refused == [(late.clone(), Refusal::RecipientDeleted)]).then_some(())
    })
    .await;
    settle(&server, &[(&kim, &["an alle", "noch da"])]).await;

    // Was früher ankam, lässt sich weiter löschen.
    delete(&kim, 1).await;
    settle(&server, &[(&kim, &["an alle"])]).await;
}

/// Nach dem Entsperren liest Alex, was in der Zwischenzeit ankam.
#[tokio::test]
async fn messages_to_blocked_accounts_wait_for_them() {
    let server = Server::start(RIGHTS).await;
    let mut kim = Device::new(&server, KIM).await;
    assert!(server.store.set_blocked(ALEX, true).await.unwrap());
    kim.connect(&server.address()).await;
    say(&kim, 1, ChatTarget::Person(ALEX), "bis später").await;
    settle(&server, &[(&kim, &["bis später"])]).await;

    assert!(server.store.set_blocked(ALEX, false).await.unwrap());
    let mut alex = Device::new(&server, ALEX).await;
    alex.connect(&server.address()).await;
    settle(&server, &[(&alex, &["bis später"])]).await;
}

#[tokio::test]
async fn server_refuses_what_the_rules_forbid() {
    let server = Server::start(&[Permission::ReadProjects, Permission::EditProjects]).await;
    let mut kim = Device::new(&server, KIM).await;
    let mut alex = Device::new(&server, ALEX).await;
    kim.connect(&server.address()).await;
    alex.connect(&server.address()).await;
    let refused = async |device: &Device, entry: &Entry| {
        eventually("die Ablehnung ist da", async || {
            let refused = device.store.refused().await.unwrap();
            let mut refused = refused.into_iter();
            refused.find_map(|(other, refusal)| (other == *entry).then_some(refusal))
        })
        .await
    };
    let missing = say(&alex, 1, GALA, "ohne Recht").await;
    let needed = Refusal::MissingPermission(Permission::WriteChat);
    assert_eq!(refused(&alex, &missing).await, needed);

    server.allow(RIGHTS).await;
    say(&kim, 2, GALA, "von Kim").await;
    settle(&server, &[(&kim, &["von Kim"]), (&alex, &["von Kim"])]).await;
    let foreign = delete(&alex, 2).await;
    assert_eq!(refused(&alex, &foreign).await, Refusal::ForeignMessage);
    let object = ChatMessage::object(message_id(2));
    let changed = ChatMessage::create(GALA, "geändert", &[]).unwrap();
    let changed = kim.change(object, changed).await;
    assert_eq!(refused(&kim, &changed).await, Refusal::InvalidMessage);

    // Kim ist Admin und darf in Projekten aufräumen.
    say(&alex, 3, GALA, "von Alex").await;
    kim.write(case(1), "title", "Aufgabe").await;
    let both: &[&str] = &["von Alex", "von Kim"];
    settle(&server, &[(&kim, both), (&alex, both)]).await;
    delete(&kim, 3).await;
    settle(&server, &[(&kim, &["von Kim"]), (&alex, &["von Kim"])]).await;
}

/// Wartet, bis das Gerät genau diese Nachrichten zeigt.
async fn shows(device: &Device, expected: &[&str]) {
    eventually("das Gerät zeigt die richtigen Nachrichten", async || {
        (device.waiting().await.is_empty() && texts(device).await == expected).then_some(())
    })
    .await;
}

#[tokio::test]
async fn reading_and_writing_the_chat_are_separate_rights() {
    let server = Server::start(&[Permission::WriteChat]).await;
    let mut kim = Device::new(&server, KIM).await;
    let mut alex = Device::new(&server, ALEX).await;
    kim.connect(&server.address()).await;
    alex.connect(&server.address()).await;

    // Wer nur schreibt, sieht nichts, auch nicht das Eigene.
    say(&kim, 1, GALA, "von Kim").await;
    say(&alex, 2, GALA, "blind").await;
    shows(&kim, &["blind", "von Kim"]).await;
    shows(&alex, &[]).await;

    // Mit dem Leserecht kommt alles, das Schreiben geht dann nicht mehr. Was der
    // Server ablehnt, bleibt auf dem Gerät.
    server.allow(&[Permission::ReadChat]).await;
    shows(&alex, &["blind", "von Kim"]).await;
    let refused = say(&alex, 3, GALA, "abgelehnt").await;
    eventually("der Server lehnt ab", async || {
        let refusals = alex.store.refused().await.unwrap();
        (refusals
            == [(
                refused.clone(),
                Refusal::MissingPermission(Permission::WriteChat),
            )])
        .then_some(())
    })
    .await;
    shows(&alex, &["blind", "von Kim"]).await;
    shows(&kim, &["blind", "von Kim"]).await;

    // Der Projekt-Chat sagt nichts über Direktnachrichten und umgekehrt.
    say(&kim, 4, ChatTarget::Person(ALEX), "nur für Alex").await;
    shows(&kim, &["blind", "nur für Alex", "von Kim"]).await;
    server.allow(&[Permission::ReadDirect]).await;
    shows(&alex, &["nur für Alex"]).await;
    server.allow(&[]).await;
    shows(&alex, &[]).await;
    assert_eq!(alex.store.refused().await.unwrap().len(), 1);
}

async fn exchange(server: &Server, cookie: &str, body: Value) -> (u16, Value) {
    let path = "/api/chat/state";
    let answer = http(server.socket_address(), "PUT", path, cookie, &body).await;
    (answer.status, answer.body)
}

/// Das Handy liest den Chat des Projekts, der Rechner die Direktnachricht. Danach
/// wissen beide beides, und Kim erfährt nichts davon.
#[tokio::test]
async fn what_someone_read_reaches_only_their_own_devices() {
    let server = Server::start(RIGHTS).await;
    let (phone, laptop) = (server.cookie(ALEX).await, server.cookie(ALEX).await);
    let kim = server.cookie(KIM).await;
    let news = |target, millis| ChatMessage {
        id: message_id(1),
        target,
        author: KIM,
        sent: ep_core::Timestamp::from_parts(WallTime::from_unix_millis(millis), 0, KIM),
        text: "Hallo".to_owned(),
        attachments: Vec::new(),
    };
    let messages = [news(GALA, 50), news(ChatTarget::Person(ALEX), 60)];
    let start = ReadMarks::new(WallTime::from_unix_millis(10));
    let mut mutes = Mutes::default();
    mutes.set(GALA, true, WallTime::from_unix_millis(70));

    // Beide lesen, bevor sie wieder Netz haben.
    let mut bodies = Vec::new();
    for message in &messages {
        let mut marks = start.clone();
        assert!(marks.mark(message, ALEX));
        bodies.push(json!({ "state": { "read": marks.to_string(), "muted": "" } }));
    }
    bodies[0]["state"]["muted"] = mutes.to_string().into();
    let (status, first) = exchange(&server, &phone, bodies[0].clone()).await;
    assert_eq!(status, 200);
    let (_, on_laptop) = exchange(&server, &laptop, bodies[1].clone()).await;
    let known = first["version"].clone();
    let (_, on_phone) = exchange(&server, &phone, json!({ "known": known })).await;
    assert_eq!(on_phone, on_laptop);
    let text = |part: &str| on_phone["state"][part].as_str().unwrap().to_owned();
    let marks: ReadMarks = text("read").parse().unwrap();
    assert!(messages.iter().all(|one| !marks.is_unread(one, ALEX)));
    assert_eq!(text("muted").parse(), Ok(mutes));

    // Ohne Neues antwortet der Server kurz.
    let known = on_phone["version"].clone();
    let (_, unchanged) = exchange(&server, &phone, json!({ "known": known })).await;
    assert_eq!(unchanged, json!({ "version": known, "state": null }));

    let (_, for_kim) = exchange(&server, &kim, json!({})).await;
    assert_eq!(for_kim["state"], json!({ "read": "", "muted": "" }));
}

#[tokio::test]
async fn only_readable_states_of_signed_in_people_are_accepted() {
    let server = Server::start(RIGHTS).await;
    let alex = server.cookie(ALEX).await;
    assert_eq!(exchange(&server, "", json!({})).await.0, 401);
    for body in [
        json!({ "state": { "read": "x", "muted": "" } }),
        json!({ "state": { "read": "5", "muted": "laut" } }),
        json!({ "state": { "read": "5" } }),
        json!({ "account": KIM.to_string() }),
    ] {
        assert_eq!(exchange(&server, &alex, body).await.0, 422);
    }
}
