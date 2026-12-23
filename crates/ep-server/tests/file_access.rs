//! Prüft, dass jedes Gerät nur von Dateien erfährt, die seine Person sehen darf.

mod common;

use std::collections::BTreeSet;

use common::{ALEX, Device, KIM, Mode, Proxy, Server, case, eventually, http, title};
use ep_core::{
    Account, Answer, ConflictView, Entry, FileContent, FileName, FileNode, Id, Object, ObjectRef,
    Permission, PermissionSet, Person, ProjectFiles, Refusal,
};
use serde_json::json;

const PROJECT: Id = Id::from_u128(10);
const FOLDER: Id = Id::from_u128(100);
const PLAN: Id = Id::from_u128(101);
const EDIT: &[Permission] = &[
    Permission::ReadProjects,
    Permission::EditProjects,
    Permission::ReadFiles,
    Permission::WriteFiles,
    Permission::DownloadFiles,
    Permission::ReadMaterial,
    Permission::EditMaterial,
];

fn file(id: Id) -> ObjectRef {
    FileNode::object(PROJECT, id)
}

fn name(text: &str) -> FileName {
    FileName::new(text).unwrap()
}

fn content(number: u8) -> FileContent {
    FileContent {
        hash: [number; 32],
        size: number.into(),
    }
}

/// Alle dürfen den Inhalt verwenden, den [`add_file`] nennt.
async fn start() -> Server {
    let server = Server::start(EDIT).await;
    for person in [KIM, ALEX] {
        server.has_uploaded(person, content(1)).await;
    }
    server
}

async fn add_folder(device: &Device, id: Id, title: &str) {
    for action in FileNode::create_folder(&name(title), None) {
        device.change(file(id), action).await;
    }
}

async fn add_file(device: &Device, id: Id, title: &str, folder: Option<Id>) {
    for action in FileNode::create_file(&name(title), folder, content(1)) {
        device.change(file(id), action).await;
    }
}

async fn files(device: &Device) -> ProjectFiles {
    ProjectFiles::from_history(&device.store.load().await.unwrap(), PROJECT)
}

async fn rename(device: &Device, id: Id, title: &str) {
    rename_in(&files(device).await, device, id, title).await;
}

async fn rename_in(known: &ProjectFiles, device: &Device, id: Id, title: &str) {
    let node = &known.nodes[&id];
    for action in node.rename(Some(node), &name(title)).unwrap() {
        device.change(file(id), action).await;
    }
}

async fn move_to(device: &Device, id: Id, folder: Option<Id>) {
    move_in(&files(device).await, device, id, folder).await;
}

async fn move_in(known: &ProjectFiles, device: &Device, id: Id, folder: Option<Id>) {
    for action in known.move_to(id, folder).unwrap() {
        device.change(file(id), action).await;
    }
}

async fn delete(device: &Device, id: Id) {
    delete_in(&files(device).await, device, id).await;
}

async fn delete_in(known: &ProjectFiles, device: &Device, id: Id) {
    for (object, action) in known.delete(id) {
        device.change(object, action).await;
    }
}

/// Ändert eine Freigabe für Alex so wie die Website.
async fn share(server: &Server, entry: Id, enabled: bool) {
    let body = json!({
        "project": PROJECT.to_string(),
        "entry": entry.to_string(),
        "account": ALEX.to_string(),
        "enabled": enabled,
    });
    let cookie = server.cookie(KIM).await;
    let path = "/api/files/shares";
    let answer = http(server.socket_address(), "PUT", path, &cookie, &body).await;
    assert_eq!(answer.status, 204, "{}", answer.body);
}

/// Alle Änderungen, die `person` nach den Freigaben auf dem Server sehen darf.
async fn visible(server: &Server, person: Id) -> BTreeSet<Id> {
    let setup = server.store.initial_setup().await.unwrap();
    let person = Person::from_local_login(Account::new(person, PermissionSet::EMPTY), &setup);
    let files = server.store.project_files(PROJECT).await.unwrap();
    let snapshot = server.store.snapshot().await.unwrap();
    let is_file = |object: ObjectRef| {
        let mut changes = snapshot.history.object_changes(object);
        changes.any(ep_core::is_file_change)
    };
    let sees = |object: ObjectRef| {
        !is_file(object)
            || person
                .check(Permission::ViewAllFiles, Object::File(object.object))
                .is_ok()
            || files.is_shared_with(object.object, person.account().id())
    };
    let changes = snapshot.history.iter().map(|(change, _)| change);
    changes
        .filter(|change| sees(change.object))
        .map(|change| change.id)
        .collect()
}

async fn stored(device: &Device) -> BTreeSet<Id> {
    let snapshot = device.store.snapshot().await.unwrap();
    let changes = snapshot.history.iter().map(|(change, _)| change.id);
    changes.collect()
}

/// Wartet, bis jedes Gerät genau das hat, was seine Person sehen darf, und den
/// Rest nur als Platzhalter.
async fn settle(server: &Server, devices: &[&Device]) {
    eventually("jedes Gerät hat genau das Erlaubte", async || {
        let newest = server.store.last_number().await.unwrap();
        for device in devices {
            let last = device.store.last_place().await.unwrap();
            let is_complete = device.waiting().await.is_empty()
                && last.map_or(0, |last| last.place.number) == newest
                && device
                    .store
                    .former_confirmations(1)
                    .await
                    .unwrap()
                    .is_empty()
                && stored(device).await == visible(server, device.person).await;
            if !is_complete {
                return None;
            }
        }
        Some(())
    })
    .await;
}

#[tokio::test]
async fn files_arrive_with_a_share_and_leave_with_it() {
    let server = start().await;
    let mut kim = Device::new(&server, KIM).await;
    let mut alex = Device::new(&server, ALEX).await;
    kim.connect(&server.address()).await;
    alex.connect(&server.address()).await;
    kim.write(case(1), "title", "Aufgabe").await;
    add_folder(&kim, FOLDER, "Geheim").await;
    add_file(&kim, PLAN, "Plan.pdf", Some(FOLDER)).await;
    kim.write(case(2), "title", "danach").await;
    settle(&server, &[&kim, &alex]).await;
    let snapshot = alex.store.snapshot().await.unwrap();
    assert_eq!(title(&snapshot, case(1)), "Aufgabe");
    assert_eq!(title(&snapshot, case(2)), "danach");
    assert!(files(&alex).await.nodes.is_empty());
    assert!(!alex.store.withheld().await.unwrap().is_empty());
    assert_eq!(files(&kim).await.nodes.len(), 2);

    // Die Freigabe am Ordner bringt auch den Inhalt.
    share(&server, FOLDER, true).await;
    settle(&server, &[&kim, &alex]).await;
    let seen = files(&alex).await;
    assert_eq!(seen.nodes[&PLAN].name, "Plan.pdf");
    assert_eq!(seen.nodes[&FOLDER].name, "Geheim");
    assert_eq!(alex.store.withheld().await.unwrap(), [] as [u64; 0]);

    // Ab jetzt kommt auch Neues sofort.
    rename(&kim, PLAN, "Plan 2.pdf").await;
    settle(&server, &[&kim, &alex]).await;
    assert_eq!(files(&alex).await.nodes[&PLAN].name, "Plan 2.pdf");

    // Verschieben in den freigegebenen Ordner und wieder heraus.
    move_to(&kim, PLAN, None).await;
    settle(&server, &[&kim, &alex]).await;
    assert!(!files(&alex).await.nodes.contains_key(&PLAN));
    move_to(&kim, PLAN, Some(FOLDER)).await;
    settle(&server, &[&kim, &alex]).await;
    assert!(files(&alex).await.nodes.contains_key(&PLAN));

    share(&server, FOLDER, false).await;
    settle(&server, &[&kim, &alex]).await;
    assert!(files(&alex).await.nodes.is_empty());
}

#[tokio::test]
async fn changes_of_shares_arrive_after_working_offline() {
    let server = start().await;
    let mut kim = Device::new(&server, KIM).await;
    let mut alex = Device::new(&server, ALEX).await;
    kim.connect(&server.address()).await;
    alex.connect(&server.address()).await;
    add_file(&kim, PLAN, "Plan.pdf", None).await;
    settle(&server, &[&kim, &alex]).await;

    alex.disconnect();
    share(&server, PLAN, true).await;
    alex.write(case(1), "title", "offline").await;
    alex.connect(&server.address()).await;
    settle(&server, &[&kim, &alex]).await;
    assert!(files(&alex).await.nodes.contains_key(&PLAN));

    alex.disconnect();
    share(&server, PLAN, false).await;
    kim.write(case(2), "title", "inzwischen").await;
    alex.connect(&server.address()).await;
    settle(&server, &[&kim, &alex]).await;
    assert!(files(&alex).await.nodes.is_empty());
}

#[tokio::test]
async fn deleted_files_disappear_everywhere_and_come_back() {
    let server = start().await;
    let mut kim = Device::new(&server, KIM).await;
    let mut alex = Device::new(&server, ALEX).await;
    kim.connect(&server.address()).await;
    alex.connect(&server.address()).await;
    add_folder(&kim, FOLDER, "Pläne").await;
    add_file(&kim, PLAN, "Plan.pdf", Some(FOLDER)).await;
    settle(&server, &[&kim, &alex]).await;
    share(&server, FOLDER, true).await;
    settle(&server, &[&kim, &alex]).await;

    delete(&kim, FOLDER).await;
    settle(&server, &[&kim, &alex]).await;
    // Alex weiß von der Löschung, statt die Datei weiter anzuzeigen.
    assert!(files(&alex).await.nodes.is_empty());
    assert!(
        alex.store
            .load()
            .await
            .unwrap()
            .object_state(file(PLAN))
            .unwrap()
            .is_deleted()
    );
    for id in [FOLDER, PLAN] {
        alex.change(file(id), ep_core::Action::Restore).await;
    }
    settle(&server, &[&kim, &alex]).await;
    assert_eq!(files(&kim).await.nodes.len(), 2);
}

#[tokio::test]
async fn own_files_stay_visible_without_a_share() {
    let server = start().await;
    let mut kim = Device::new(&server, KIM).await;
    let mut alex = Device::new(&server, ALEX).await;
    let mut second = Device::new(&server, ALEX).await;
    for device in [&mut kim, &mut alex, &mut second] {
        device.connect(&server.address()).await;
    }
    add_file(&alex, PLAN, "Von Alex.pdf", None).await;
    settle(&server, &[&kim, &alex, &second]).await;
    rename(&second, PLAN, "Von Alex 2.pdf").await;
    settle(&server, &[&kim, &alex, &second]).await;
    assert_eq!(files(&alex).await.nodes[&PLAN].name, "Von Alex 2.pdf");
    assert_eq!(alex.store.refused().await.unwrap(), []);
}

/// Alex benennt offline um, während Kim die Freigabe zurücknimmt.
#[tokio::test]
async fn change_without_access_is_refused_with_the_reason() {
    let server = start().await;
    let mut kim = Device::new(&server, KIM).await;
    let mut alex = Device::new(&server, ALEX).await;
    kim.connect(&server.address()).await;
    alex.connect(&server.address()).await;
    add_file(&kim, PLAN, "Plan.pdf", None).await;
    settle(&server, &[&kim, &alex]).await;
    share(&server, PLAN, true).await;
    settle(&server, &[&kim, &alex]).await;

    alex.disconnect();
    rename(&alex, PLAN, "Neuer Name.pdf").await;
    share(&server, PLAN, false).await;
    alex.connect(&server.address()).await;
    settle(&server, &[&kim, &alex]).await;
    // Die eigene Änderung geht nicht still verloren.
    let refused = alex.store.refused().await.unwrap();
    assert!(matches!(
        refused[..],
        [(Entry::Change(_), Refusal::FileNotShared)]
    ));
    assert_eq!(
        refused[0].1.to_string(),
        "Du hast keinen Zugriff auf diese Datei oder diesen Ordner"
    );
    assert_eq!(files(&kim).await.nodes[&PLAN].name, "Plan.pdf");
    // Bei allem anderen geht die Arbeit weiter.
    alex.write(case(1), "title", "Aufgabe").await;
    settle(&server, &[&kim, &alex]).await;
}

async fn has_question(device: &Device, id: Id) -> bool {
    let snapshot = device.store.snapshot().await.unwrap();
    let may_resolve = |change: &ep_core::ChangeContent| snapshot.may_resolve.contains(&change.id);
    let view = ConflictView::new(&snapshot.history, &snapshot.decisions, &may_resolve);
    let state = view.object(file(id)).unwrap();
    state.conflicts().next().is_some()
}

/// Alex darf Konflikte entscheiden und antwortet offline, während Kim die Freigabe
/// einer der beiden Dateien zurücknimmt.
#[tokio::test]
async fn decision_without_access_is_refused_and_the_question_stays_open() {
    const LIST: Id = Id::from_u128(102);
    let server = start().await;
    server
        .allow(&[Permission::EditProjects, Permission::ResolveConflicts])
        .await;
    let mut kim = Device::new(&server, KIM).await;
    let mut alex = Device::new(&server, ALEX).await;
    kim.connect(&server.address()).await;
    alex.connect(&server.address()).await;
    for id in [PLAN, LIST] {
        add_file(&kim, id, "Plan.pdf", None).await;
    }
    settle(&server, &[&kim, &alex]).await;
    for id in [PLAN, LIST] {
        share(&server, id, true).await;
    }
    settle(&server, &[&kim, &alex]).await;
    kim.disconnect();
    alex.disconnect();
    for id in [PLAN, LIST] {
        rename(&kim, id, "Von Kim.pdf").await;
        rename(&alex, id, "Von Alex.pdf").await;
    }
    kim.connect(&server.address()).await;
    alex.connect(&server.address()).await;
    settle(&server, &[&kim, &alex]).await;
    assert!(has_question(&alex, PLAN).await && has_question(&alex, LIST).await);

    alex.disconnect();
    for id in [PLAN, LIST] {
        alex.answer(file(id), &Answer::KeepMine).await;
    }
    share(&server, PLAN, false).await;
    alex.connect(&server.address()).await;
    settle(&server, &[&kim, &alex]).await;
    let refused = alex.store.refused().await.unwrap();
    assert!(matches!(
        &refused[..],
        [(Entry::Decision(decision), Refusal::FileNotShared)]
            if decision.choice.object == file(PLAN)
    ));
    eventually("die andere Entscheidung ist bei Kim", async || {
        (!has_question(&kim, LIST).await).then_some(())
    })
    .await;
    assert_eq!(files(&kim).await.nodes[&LIST].name, "Von Alex.pdf");

    // Über den Plan kann Kim als Admin noch entscheiden.
    assert!(has_question(&kim, PLAN).await);
    kim.answer(file(PLAN), &Answer::KeepMine).await;
    settle(&server, &[&kim, &alex]).await;
    assert!(!has_question(&kim, PLAN).await);
    assert_eq!(kim.store.refused().await.unwrap(), []);
}

/// Der Server hat die Änderung, aber das Gerät weiß es noch nicht, als die
/// Freigabe endet.
#[tokio::test]
async fn lost_answer_and_lost_access_do_not_block_the_outbox() {
    let server = start().await;
    let line = Proxy::start(&server).await;
    let mut kim = Device::new(&server, KIM).await;
    let mut alex = Device::new(&server, ALEX).await;
    kim.connect(&server.address()).await;
    alex.connect(&line.address()).await;
    add_file(&kim, PLAN, "Plan.pdf", None).await;
    settle(&server, &[&kim, &alex]).await;
    share(&server, PLAN, true).await;
    settle(&server, &[&kim, &alex]).await;

    line.set(Mode::SwallowDown);
    rename(&alex, PLAN, "Angekommen.pdf").await;
    eventually("Kim hat den neuen Namen", async || {
        (files(&kim).await.nodes[&PLAN].name == "Angekommen.pdf").then_some(())
    })
    .await;
    assert_eq!(alex.waiting().await.len(), 1);
    line.set(Mode::Down);
    share(&server, PLAN, false).await;
    line.set(Mode::Open);
    alex.write(case(1), "title", "danach").await;
    settle(&server, &[&kim, &alex]).await;
    assert_eq!(alex.store.refused().await.unwrap(), []);
    assert!(files(&alex).await.nodes.is_empty());
}

#[tokio::test]
async fn permission_to_see_all_files_takes_effect_at_once() {
    let server = start().await;
    let mut kim = Device::new(&server, KIM).await;
    let mut alex = Device::new(&server, ALEX).await;
    kim.connect(&server.address()).await;
    alex.connect(&server.address()).await;
    add_file(&kim, PLAN, "Plan.pdf", None).await;
    settle(&server, &[&kim, &alex]).await;
    let cookie = server.cookie(KIM).await;
    for enabled in [true, false] {
        let body = json!({
            "account": ALEX.to_string(),
            "permission": "view_all_files",
            "enabled": enabled,
        });
        let path = "/api/accounts/permission";
        let answer = http(server.socket_address(), "PUT", path, &cookie, &body).await;
        assert_eq!(answer.status, 204, "{}", answer.body);
        eventually("die Datei kommt und geht", async || {
            (files(&alex).await.nodes.contains_key(&PLAN) == enabled).then_some(())
        })
        .await;
    }
}

/// Nach dem Backup fehlen dem Server Dateien und Freigaben.
#[tokio::test]
async fn restored_server_gets_files_back_without_showing_them_to_everyone() {
    let mut server = start().await;
    let mut kim = Device::new(&server, KIM).await;
    let mut alex = Device::new(&server, ALEX).await;
    kim.connect(&server.address()).await;
    alex.connect(&server.address()).await;
    kim.write(case(1), "title", "im Backup").await;
    settle(&server, &[&kim, &alex]).await;
    let backup = server.backup().await;
    let own = Id::from_u128(102);
    add_file(&kim, PLAN, "Von Kim.pdf", None).await;
    add_file(&alex, own, "Von Alex.pdf", None).await;
    settle(&server, &[&kim, &alex]).await;
    share(&server, PLAN, true).await;
    settle(&server, &[&kim, &alex]).await;
    assert_eq!(files(&alex).await.nodes.len(), 2);

    server.stop().await;
    server.restore(&backup).await;
    // Alex bringt auch die Datei von Kim zurück und verliert sie dabei, denn die
    // Freigabe war nicht im Backup.
    alex.sign_in(&server).await;
    alex.connect(&server.address()).await;
    settle(&server, &[&alex]).await;
    let left: Vec<_> = files(&alex).await.nodes.into_keys().collect();
    assert_eq!(left, [own]);
    kim.sign_in(&server).await;
    kim.connect(&server.address()).await;
    settle(&server, &[&kim, &alex]).await;
    assert_eq!(files(&kim).await.nodes.len(), 2);
    share(&server, PLAN, true).await;
    settle(&server, &[&kim, &alex]).await;
    assert_eq!(files(&alex).await.nodes.len(), 2);
}

/// Viele zufällige Schritte. Am Ende hat jedes Gerät genau das Erlaubte.
#[tokio::test]
async fn random_steps_end_with_exactly_the_allowed_files() {
    for seed in 1..=6 {
        random_steps(seed).await;
    }
}

async fn random_steps(seed: u64) {
    let mut state = seed;
    let mut next = |limit: u64| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state % limit
    };
    let server = start().await;
    let mut kim = Device::new(&server, KIM).await;
    let mut alex = Device::new(&server, ALEX).await;
    let folders = [200, 201].map(Id::from_u128);
    for (index, folder) in folders.into_iter().enumerate() {
        add_folder(&kim, folder, &format!("Ordner {index}")).await;
    }
    kim.connect(&server.address()).await;
    settle(&server, &[&kim]).await;
    let mut created = 0;
    for step in 0..40_u32 {
        let device = if next(2) == 0 { &kim } else { &alex };
        // Der Schritt geht von diesem Stand aus, wie bei einer Person vor dem
        // Bildschirm. Währenddessen kann der Abgleich schon etwas entfernen.
        let shown = files(device).await;
        let known: Vec<Id> = shown.nodes.keys().copied().collect();
        let some = known
            .get(next(known.len().max(1) as u64) as usize)
            .copied()
            .filter(|id| !folders.contains(id));
        match (next(9), some) {
            (0 | 1, _) => {
                let folder = known.iter().copied().find(|id| folders.contains(id));
                created += 1;
                let id = Id::from_u128(300 + created);
                add_file(device, id, &format!("Datei {created}"), folder).await;
            }
            (2, Some(id)) => rename_in(&shown, device, id, &format!("Name {step}")).await,
            (3, Some(id)) => {
                let folder = known.iter().copied().rfind(|id| folders.contains(id));
                move_in(&shown, device, id, folder).await;
            }
            (4, Some(id)) => delete_in(&shown, device, id).await,
            (5 | 6, _) => {
                let entry = folders[next(2) as usize];
                share(&server, entry, next(2) == 0).await;
            }
            (7, _) if alex.sync.is_some() => alex.disconnect(),
            (7, _) => alex.connect(&server.address()).await,
            _ => drop(device.write(case(step.into()), "title", "x").await),
        }
    }
    alex.connect(&server.address()).await;
    settle(&server, &[&kim, &alex]).await;
}
