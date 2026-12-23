//! Prüft mit echtem Server und echten Geräten, dass Rechte in jedem Projekt für sich
//! gelten und wer sie vergeben darf.

mod common;

use common::{ALEX, Answer, Device, KIM, Server, eventually, http};
use ep_core::{
    AccountName, ChatMessage, ChatTarget, Entry, FileContent, FileName, FileNode, Id, Permission,
    Project, ProjectModel, Refusal,
};
use ep_store::{ContentHash, LocalLogin};
use serde_json::{Value, json};

const GALA: Id = Id::from_u128(10);
const FAIR: Id = Id::from_u128(11);
const PLAN: Id = Id::from_u128(100);
/// Eine dritte Person, die hier kein Gerät hat.
const ROBIN: Id = Id::from_u128(0x30);
const EDIT: &[Permission] = &[
    Permission::ReadProjects,
    Permission::EditProjects,
    Permission::ReadChat,
    Permission::WriteChat,
];

async fn write(device: &Device, project: Id, name: &str) -> Entry {
    device.write(Project::object(project), "name", name).await
}

async fn say(device: &Device, project: Id, number: u128) {
    let object = ChatMessage::object(Id::from_u128(0x500 + number));
    let text = format!("Nachricht {number}");
    let action = ChatMessage::create(ChatTarget::Project(project), &text, &[]).unwrap();
    device.change(object, action).await;
}

/// Namen aller Projekte und danach alle Nachrichten auf dem Gerät.
async fn known(device: &Device) -> Vec<String> {
    let history = device.store.load().await.unwrap();
    let mut projects: Vec<_> = [GALA, FAIR]
        .into_iter()
        .filter_map(|id| Project::find(&history, id))
        .map(|project| project.name)
        .collect();
    let mut messages: Vec<_> = ChatMessage::all(&history)
        .into_iter()
        .map(|message| message.text)
        .collect();
    messages.sort();
    projects.extend(messages);
    projects
}

/// Wartet, bis das Gerät nichts mehr zu schicken hat und genau das kennt.
async fn settle(device: &Device, expected: &[&str]) {
    eventually(&format!("Gerät kennt genau {expected:?}"), async || {
        (device.waiting().await.is_empty() && known(device).await == expected).then_some(())
    })
    .await;
}

async fn call(server: &Server, person: Id, method: &str, path: &str, body: Value) -> Answer {
    let cookie = server.cookie(person).await;
    http(server.socket_address(), method, path, &cookie, &body).await
}

/// Ändert etwas am Zugriff auf ein Projekt und liefert den Status.
async fn change(server: &Server, person: Id, method: &str, path: &str, body: Value) -> u16 {
    let path = format!("/api/projects/{path}");
    call(server, person, method, &path, body).await.status
}

/// Schaltet ein Recht von Alex so wie Kim auf der Website.
async fn set(server: &Server, project: Id, permission: Permission, enabled: bool) {
    let path = format!("{project}/access/people/{ALEX}/permission");
    let body = json!({ "permission": permission.code(), "enabled": enabled });
    assert_eq!(change(server, KIM, "PUT", &path, body).await, 204);
}

async fn connected(server: &Server, person: Id) -> Device {
    let mut device = Device::new(server, person).await;
    device.connect(&server.address()).await;
    device
}

/// Kim legt beide Projekte an und schreibt in jedem eine Nachricht.
async fn with_projects(server: &Server) -> Device {
    let kim = connected(server, KIM).await;
    write(&kim, GALA, "Gala").await;
    write(&kim, FAIR, "Messe").await;
    say(&kim, GALA, 1).await;
    say(&kim, FAIR, 2).await;
    settle(&kim, &["Gala", "Messe", "Nachricht 1", "Nachricht 2"]).await;
    kim
}

#[tokio::test]
async fn a_right_taken_in_one_project_hides_only_that_one() {
    let mut server = Server::start(EDIT).await;
    let _kim = with_projects(&server).await;
    let alex = connected(&server, ALEX).await;
    settle(&alex, &["Gala", "Messe", "Nachricht 1", "Nachricht 2"]).await;

    // Das Gerät ist verbunden und löscht sofort, was es nicht mehr haben darf.
    set(&server, GALA, Permission::ReadProjects, false).await;
    settle(&alex, &["Messe", "Nachricht 1", "Nachricht 2"]).await;
    set(&server, FAIR, Permission::ReadChat, false).await;
    settle(&alex, &["Messe", "Nachricht 1"]).await;
    // Schreiben ohne zu lesen geht weiter.
    write(&alex, GALA, "Gala 2").await;
    settle(&alex, &["Messe", "Nachricht 1"]).await;
    assert!(alex.store.refused().await.unwrap().is_empty());

    // Auch ein neues Gerät nach einem Neustart bekommt nicht mehr.
    server.stop().await;
    server.restart().await;
    let new = connected(&server, ALEX).await;
    settle(&new, &["Messe", "Nachricht 1"]).await;

    let path = format!("{GALA}/access/people/{ALEX}");
    assert_eq!(
        change(&server, KIM, "DELETE", &path, Value::Null).await,
        204
    );
    settle(&new, &["Gala 2", "Messe", "Nachricht 1"]).await;
}

#[tokio::test]
async fn a_right_given_in_one_project_opens_only_that_one() {
    let server = Server::start(&[]).await;
    let _kim = with_projects(&server).await;
    let mut alex = connected(&server, ALEX).await;
    settle(&alex, &[]).await;

    set(&server, FAIR, Permission::ReadProjects, true).await;
    set(&server, FAIR, Permission::EditProjects, true).await;
    settle(&alex, &["Messe"]).await;
    write(&alex, FAIR, "Messe 2").await;
    settle(&alex, &["Messe 2"]).await;

    // Woanders lehnt der Server ab, und nichts verschwindet still.
    let refused = write(&alex, GALA, "Übernommen").await;
    eventually("der Server lehnt ab", async || {
        let known = alex.store.refused().await.unwrap();
        let expected = Refusal::MissingPermission(Permission::EditProjects);
        (known == [(refused.clone(), expected)]).then_some(())
    })
    .await;

    // Ohne Verbindung geschrieben, bevor das Recht wegfällt.
    alex.disconnect();
    write(&alex, FAIR, "zu spät").await;
    set(&server, FAIR, Permission::EditProjects, false).await;
    alex.connect(&server.address()).await;
    eventually("auch das kommt zurück", async || {
        (alex.store.refused().await.unwrap().len() == 2).then_some(())
    })
    .await;
    let history = server.store.load().await.unwrap();
    let fair = Project::find(&history, FAIR).unwrap();
    assert_eq!(fair.name, "Messe 2");
}

/// Was ein Admin allgemein ändert, wirkt sofort in jedem Projekt, auch neben einem
/// Eintrag. Nur ein ausdrückliches Verbot bleibt.
#[tokio::test]
async fn general_rights_reach_every_project_unless_banned_there() {
    let server = Server::start(&[]).await;
    let _kim = with_projects(&server).await;
    let alex = connected(&server, ALEX).await;
    set(&server, GALA, Permission::ReadChat, true).await;
    settle(&alex, &["Nachricht 1"]).await;
    set(&server, FAIR, Permission::ReadChat, false).await;

    let general = async |permission: Permission, enabled: bool| {
        let body = json!({
            "account": ALEX.to_string(),
            "permission": permission.code(),
            "enabled": enabled,
        });
        let answer = call(&server, KIM, "PUT", "/api/accounts/permission", body).await;
        assert_eq!(answer.status, 204, "{}", answer.body);
    };
    general(Permission::ReadProjects, true).await;
    settle(&alex, &["Gala", "Messe", "Nachricht 1"]).await;
    general(Permission::ReadChat, true).await;
    general(Permission::EditProjects, true).await;
    write(&alex, GALA, "Gala 2").await;
    settle(&alex, &["Gala 2", "Messe", "Nachricht 1"]).await;
    general(Permission::ReadProjects, false).await;
    settle(&alex, &["Nachricht 1"]).await;
}

#[tokio::test]
async fn owners_manage_their_project_without_being_admin() {
    let server = Server::start(EDIT).await;
    let robin = LocalLogin {
        id: ROBIN,
        name: AccountName::new("Robin").unwrap(),
        password_hash: "unbenutzt".to_owned(),
        is_temporary: false,
    };
    assert!(server.store.create_local_login(&robin).await.unwrap());
    let kim = connected(&server, KIM).await;
    write(&kim, FAIR, "Messe").await;
    settle(&kim, &["Messe"]).await;
    let alex = connected(&server, ALEX).await;
    settle(&alex, &["Messe"]).await;
    write(&alex, GALA, "Gala").await;
    settle(&alex, &["Gala", "Messe"]).await;

    let session = call(&server, ALEX, "GET", "/api/session", Value::Null).await;
    let rights = &session.body["projects"];
    assert_eq!(rights.as_object().unwrap().len(), 1);
    assert_eq!(rights[GALA.to_string()]["is_owner"], true);
    let count = |permissions: &Value| permissions.as_array().unwrap().len();
    assert_eq!(count(&rights[GALA.to_string()]["permissions"]), 9);
    assert_eq!(session.body["is_admin"], false);

    let access = format!("/api/projects/{GALA}/access");
    let roles = format!("{access}/roles");
    let created = call(&server, ALEX, "POST", &roles, json!({ "name": " Licht " })).await;
    assert_eq!(created.status, 201, "{}", created.body);
    let role = created.body["id"].as_str().unwrap().to_owned();
    for (name, status) in [("licht", 409), (" ", 422), (&"x".repeat(41), 422)] {
        let answer = call(&server, ALEX, "POST", &roles, json!({ "name": name })).await;
        assert_eq!(answer.status, status, "{name}");
        assert!(!answer.body["error"].as_str().unwrap().is_empty());
    }
    for (path, body, status) in [
        (
            format!("{GALA}/access/roles/{role}/permission"),
            json!({ "permission": "read_projects", "enabled": true }),
            204,
        ),
        (
            format!("{GALA}/access/people/{ROBIN}/role"),
            json!({ "role": role }),
            204,
        ),
        (
            format!("{GALA}/access/people/{ROBIN}/permission"),
            json!({ "permission": "read_chat", "enabled": true }),
            204,
        ),
        (
            format!("{GALA}/access/people/{ROBIN}/permission"),
            json!({ "permission": "edit_wiki", "enabled": true }),
            403,
        ),
        (
            format!("{GALA}/access/people/{ROBIN}/permission"),
            json!({ "permission": "read_gdtf", "enabled": true }),
            403,
        ),
        (
            format!("{GALA}/access/roles/{role}/permission"),
            json!({ "permission": "share_temporarily", "enabled": true }),
            403,
        ),
        // Fehlt die Angabe, ist das kein „nicht eigens eingestellt“.
        (
            format!("{GALA}/access/people/{ROBIN}/permission"),
            json!({ "permission": "read_chat" }),
            422,
        ),
        // Weitere Owner bestimmt nur ein Admin.
        (
            format!("{GALA}/access/people/{ROBIN}/owner"),
            json!({ "enabled": true }),
            403,
        ),
        // In fremden Projekten geht nichts.
        (
            format!("{FAIR}/access/people/{ALEX}/permission"),
            json!({ "permission": "read_chat", "enabled": true }),
            403,
        ),
        (
            format!("{GALA}/access/people/{PLAN}/role"),
            json!({ "role": role }),
            404,
        ),
    ] {
        assert_eq!(change(&server, ALEX, "PUT", &path, body).await, status);
    }
    // Und Robin darf selbst nichts vergeben.
    let answer = call(&server, ROBIN, "GET", &access, Value::Null).await;
    assert_eq!(answer.status, 403);

    let shown = call(&server, ALEX, "GET", &access, Value::Null).await.body;
    assert_eq!(shown["may_change_owners"], false);
    let expected = json!([{ "id": role, "name": "Licht", "permissions": ["read_projects"] }]);
    assert_eq!(shown["roles"], expected);
    let find = |id: Id| {
        let people = shown["people"].as_array().unwrap();
        let found = people.iter().find(|person| person["id"] == id.to_string());
        found.unwrap().clone()
    };
    assert_eq!(
        find(ROBIN),
        json!({
            "id": ROBIN.to_string(),
            "name": "Robin",
            "is_admin": false,
            "is_blocked": false,
            "is_owner": false,
            "entry": { "role": role, "granted": ["read_chat"], "revoked": [] },
            "general": [],
            "permissions": ["read_projects", "read_chat"],
        })
    );
    assert_eq!(find(ALEX)["is_owner"], true);
    assert_eq!(count(&find(ALEX)["general"]), EDIT.len());
    assert_eq!(find(KIM)["is_admin"], true);
    assert_eq!(count(&find(KIM)["permissions"]), 9);

    let path = format!("{GALA}/access/roles/{role}");
    let deleted = change(&server, ALEX, "DELETE", &path, Value::Null).await;
    assert_eq!(deleted, 409);
}

/// Wer nur schreiben darf, sieht auch das selbst angelegte Projekt nicht.
#[tokio::test]
async fn write_only_creators_do_not_become_owners() {
    let server = Server::start(&[Permission::EditProjects]).await;
    let alex = connected(&server, ALEX).await;
    write(&alex, GALA, "Gala").await;
    settle(&alex, &[]).await;
    let path = format!("/api/projects/{GALA}/access");
    let answer = call(&server, ALEX, "GET", &path, Value::Null).await;
    assert_eq!(answer.status, 403);

    // Ein Admin macht Alex zum Owner, und das Projekt erscheint.
    let path = format!("{GALA}/access/people/{ALEX}/owner");
    let body = json!({ "enabled": true });
    assert_eq!(change(&server, KIM, "PUT", &path, body).await, 204);
    settle(&alex, &["Gala"]).await;
}

#[tokio::test]
async fn files_of_a_project_follow_its_rights() {
    let server = Server::start(&[]).await;
    let kim = with_projects(&server).await;
    let content = FileContent {
        hash: [1; 32],
        size: 1,
    };
    server.has_uploaded(KIM, content).await;
    for project in [GALA, FAIR] {
        let name = FileName::new("Plan.pdf").unwrap();
        for action in FileNode::create_file(&name, None, content) {
            // Ein Eintrag gehört zu einem Projekt, deshalb zwei Kennungen.
            let id = Id::from_u128(PLAN.as_u128() + project.as_u128());
            kim.change(FileNode::object(project, id), action).await;
        }
    }
    eventually("alles bestätigt", async || {
        kim.waiting().await.is_empty().then_some(())
    })
    .await;
    let status = async |project: Id, path: &str| {
        let id = Id::from_u128(PLAN.as_u128() + project.as_u128());
        let path = format!("/api/files/{path}?project={project}&entry={id}");
        call(&server, ALEX, "GET", &path, Value::Null).await.status
    };
    for path in ["shares", "links", "content"] {
        assert_eq!(status(GALA, path).await, 404);
    }
    set(&server, GALA, Permission::ReadFiles, true).await;
    set(&server, GALA, Permission::ViewAllFiles, true).await;
    for path in ["shares", "links"] {
        assert_eq!(status(GALA, path).await, 200);
        assert_eq!(status(FAIR, path).await, 404);
    }
    assert_eq!(status(GALA, "content").await, 403);
    set(&server, GALA, Permission::DownloadFiles, true).await;
    // Erlaubt, nur liegt der Inhalt in diesem Test nicht auf dem Server.
    assert_eq!(status(GALA, "content").await, 503);
    assert_eq!(status(FAIR, "content").await, 404);
}

/// Gibt dem Projekt ein 3D-Modell mit diesem Inhalt.
async fn give_model(device: &Device, project: Id, content: FileContent) {
    let model = ProjectModel {
        name: FileName::new("Halle.glb").unwrap(),
        content,
    };
    let history = device.store.load().await.unwrap();
    let seen = ProjectModel::find(&history, project);
    let changes = ProjectModel::replace(&history, project, seen.as_ref(), Some(&model));
    for (object, action) in changes.unwrap() {
        device.change(object, action).await;
    }
    eventually("Modell ist beim Server", async || {
        device.waiting().await.is_empty().then_some(())
    })
    .await;
}

#[tokio::test]
async fn models_follow_the_rights_in_the_project() {
    let server = Server::start(&[]).await;
    let kim = with_projects(&server).await;
    let [hall, tent] = [1, 2].map(|number| FileContent {
        hash: [number; 32],
        size: 1,
    });
    for (project, content) in [(GALA, hall), (FAIR, tent)] {
        server.has_uploaded(KIM, content).await;
        give_model(&kim, project, content).await;
    }
    let status = async |project: Id, content: FileContent| {
        let hash = ContentHash::from_bytes(content.hash);
        let path = format!("/api/models/content?project={project}&hash={hash}");
        call(&server, ALEX, "GET", &path, Value::Null).await.status
    };
    let statuses = async || [status(GALA, hall).await, status(FAIR, tent).await];

    // Erlaubt heißt hier 503, denn der Inhalt liegt in diesem Test nicht auf dem Server.
    assert_eq!(statuses().await, [403, 403]);
    set(&server, GALA, Permission::ReadProjects, true).await;
    assert_eq!(statuses().await, [503, 403]);
    server.allow(&[Permission::ReadProjects]).await;
    assert_eq!(statuses().await, [503, 503]);
    set(&server, GALA, Permission::ReadProjects, false).await;
    assert_eq!(statuses().await, [403, 503]);
}

/// In welches Projekt der Inhalt kommt, weiß der Server beim Hochladen noch nicht.
#[tokio::test]
async fn one_project_to_write_in_is_enough_to_upload() {
    let server = Server::start(&[]).await;
    with_projects(&server).await;
    let begin = async || {
        let body = json!({ "hash": ContentHash::of(b"Halle").to_string(), "size": 5 });
        let answer = call(&server, ALEX, "POST", "/api/files/upload", body).await;
        answer.status
    };
    set(&server, GALA, Permission::ReadProjects, true).await;
    assert_eq!(begin().await, 403);
    for permission in [
        Permission::EditProjects,
        Permission::WriteFiles,
        Permission::WriteChat,
    ] {
        set(&server, GALA, permission, true).await;
        assert_eq!(begin().await, 200, "{permission}");
        set(&server, GALA, permission, false).await;
        assert_eq!(begin().await, 403);
    }
}

/// Wer in einem Projekt alles darf, kommt so nicht an das Modell eines anderen.
#[tokio::test]
async fn model_can_be_used_again_only_where_it_is_visible() {
    let server = Server::start(&[]).await;
    let kim = with_projects(&server).await;
    let content = FileContent {
        hash: [1; 32],
        size: 1,
    };
    server.has_uploaded(KIM, content).await;
    give_model(&kim, FAIR, content).await;
    let path = format!("{GALA}/access/people/{ALEX}/owner");
    let body = json!({ "enabled": true });
    assert_eq!(change(&server, KIM, "PUT", &path, body).await, 204);

    let alex = connected(&server, ALEX).await;
    settle(&alex, &["Gala", "Nachricht 1"]).await;
    let refused = async || alex.store.refused().await.unwrap().len();
    give_model(&alex, GALA, content).await;
    assert!(matches!(
        alex.store.refused().await.unwrap()[..],
        [(Entry::Change(_), Refusal::ContentMissing)]
    ));
    let models = async || {
        let history = kim.store.load().await.unwrap();
        ProjectModel::find(&history, GALA)
    };
    assert_eq!(models().await, None);

    // Sieht Alex das Projekt mit dem Modell, darf es auch in das eigene.
    set(&server, FAIR, Permission::ReadProjects, true).await;
    settle(&alex, &["Gala", "Messe", "Nachricht 1"]).await;
    give_model(&alex, GALA, content).await;
    assert_eq!(refused().await, 1);
    eventually("Kim sieht das Modell", models).await;
}

/// Kims Einträge im Protokoll von Gala, das Neueste zuerst.
async fn log(server: &Server, query: &str) -> Value {
    let path = format!("/api/projects/{GALA}/access/log{query}");
    let answer = call(server, KIM, "GET", &path, Value::Null).await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    answer.body
}

/// Jede Anfrage zum Ändern kommt genau einmal ins Protokoll, wenn sie etwas bewirkt.
#[tokio::test]
async fn log_shows_owners_who_changed_what() {
    let server = Server::start(&[]).await;
    let _kim = with_projects(&server).await;
    let path = format!("/api/projects/{GALA}/access/log");
    let status = async || call(&server, ALEX, "GET", &path, Value::Null).await.status;
    // Alle Rechte im Projekt genügen nicht, man muss Owner sein.
    for permission in Permission::IN_PROJECT {
        set(&server, GALA, permission, true).await;
    }
    assert_eq!(status().await, 403);
    let count = async || log(&server, "").await["entries"].as_array().unwrap().len();
    // Kim ist beim Anlegen Owner geworden.
    let mut expected = 1 + Permission::IN_PROJECT.len();
    assert_eq!(count().await, expected);

    let roles = format!("/api/projects/{GALA}/access/roles");
    let created = call(&server, KIM, "POST", &roles, json!({ "name": "Licht" })).await;
    assert_eq!(created.status, 201);
    expected += 1;
    assert_eq!(count().await, expected);
    let role = created.body["id"].as_str().unwrap();
    let role_path = format!("{GALA}/access/roles/{role}");
    let alex = format!("{GALA}/access/people/{ALEX}");
    let read = |enabled: Value| json!({ "permission": "read_projects", "enabled": enabled });
    for (method, path, body) in [
        ("PUT", format!("{alex}/owner"), json!({ "enabled": true })),
        ("PUT", role_path.clone(), json!({ "name": "Ton" })),
        ("PUT", format!("{role_path}/permission"), read(true.into())),
        ("PUT", format!("{alex}/role"), json!({ "role": role })),
        ("PUT", format!("{alex}/permission"), read(false.into())),
        ("DELETE", alex, Value::Null),
        ("DELETE", role_path, Value::Null),
    ] {
        let status = change(&server, KIM, method, &path, body.clone()).await;
        assert_eq!(status, 204, "{method} {path}");
        expected += 1;
        assert_eq!(count().await, expected, "{method} {path}");
        // Beim zweiten Mal ändert sich nichts mehr.
        change(&server, KIM, method, &path, body).await;
        assert_eq!(count().await, expected, "noch einmal {method} {path}");
    }

    assert_eq!(status().await, 200);
    let shown = log(&server, "").await;
    assert_eq!(shown["has_more"], false);
    let entries = shown["entries"].as_array().unwrap();
    let kim = json!({ "id": KIM.to_string(), "name": "Kim", "is_deleted": false });
    assert_eq!(entries[0]["author"], kim);
    assert_eq!(entries[0]["account"], Value::Null);
    let ton = json!({ "name": "Ton", "permissions": ["read_projects"] });
    assert_eq!(entries[0]["before"], ton);
    assert_eq!(entries[0]["after"], Value::Null);
    assert!(entries[0]["changed_at"].as_u64().unwrap() > 1_700_000_000_000);
    assert_eq!(entries[1]["account"]["name"], "Alex");
    // Rolle und Name von damals, obwohl es sie nicht mehr gibt. Was vorher einzeln
    // erlaubt war, blieb mit der Rolle.
    let others = Permission::IN_PROJECT.map(Permission::code);
    let others: Vec<_> = others
        .into_iter()
        .filter(|code| *code != "read_projects")
        .collect();
    let before = json!({
        "is_owner": true,
        "entry": { "role": "Ton", "granted": others, "revoked": ["read_projects"] },
    });
    assert_eq!(entries[1]["before"], before);
    let after = json!({ "is_owner": true, "entry": null });
    assert_eq!(entries[1]["after"], after);
    assert_eq!(entries[1]["replaced_general"], false);
}

#[tokio::test]
async fn log_comes_in_pages() {
    let server = Server::start(&[]).await;
    let _kim = with_projects(&server).await;
    // Mit dem Eintrag vom Anlegen sind es 101.
    for number in 0..100 {
        set(&server, GALA, Permission::ReadChat, number % 2 == 0).await;
    }
    let first = log(&server, "").await;
    let entries = first["entries"].as_array().unwrap();
    assert_eq!((entries.len(), &first["has_more"]), (100, &true.into()));
    let oldest = &entries[99]["number"];
    let rest = log(&server, &format!("?before={oldest}")).await;
    let entries = rest["entries"].as_array().unwrap();
    assert_eq!((entries.len(), &rest["has_more"]), (1, &false.into()));
    assert_eq!(entries[0]["after"]["is_owner"], true);

    let status = async |project: Id, query: &str| {
        let path = format!("/api/projects/{project}/access/log{query}");
        call(&server, KIM, "GET", &path, Value::Null).await.status
    };
    assert_eq!(status(GALA, "?before=x").await, 400);
    assert_eq!(status(PLAN, "").await, 404);
}
