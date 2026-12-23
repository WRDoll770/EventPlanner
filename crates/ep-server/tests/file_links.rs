//! Prüft Links nach außen über echte Verbindungen, so wie ein Browser.

mod common;

use std::time::Duration;

use common::{ALEX, Device, KIM, Server, eventually, now, put_file};
use ep_core::{Action, FileContent, FileName, FileNode, Id, Permission, ProjectFiles};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::sleep,
};

const PROJECT: Id = Id::from_u128(10);
const LIGHT: Id = Id::from_u128(100);
const PLANS: Id = Id::from_u128(101);
const PLAN: Id = Id::from_u128(102);
const SOUND: Id = Id::from_u128(103);
const PATCH: Id = Id::from_u128(104);
const PLAN_BYTES: &[u8] = b"Der ganze Lichtplan";
const PATCH_BYTES: &[u8] = b"Die Patchliste";
const PASSWORD: &str = "Kabeltrommel";
const EDIT: &[Permission] = &[
    Permission::ReadFiles,
    Permission::WriteFiles,
    Permission::DownloadFiles,
];

struct Reply {
    status: u16,
    head: String,
    body: Vec<u8>,
}

impl Reply {
    fn text(&self) -> String {
        String::from_utf8(self.body.clone()).unwrap()
    }

    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap()
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.head.lines().find_map(|line| {
            let (found, value) = line.split_once(": ")?;
            found.eq_ignore_ascii_case(name).then_some(value)
        })
    }

    /// Alles, was ein Empfänger sieht, ohne die Uhrzeit.
    fn visible(&self) -> (String, String) {
        let lines = self.head.lines();
        let lines: Vec<_> = lines.filter(|line| !line.starts_with("date: ")).collect();
        (lines.join("\n"), self.text())
    }
}

async fn send(server: &Server, request: &str, headers: &str, body: &str) -> Reply {
    let mut stream = TcpStream::connect(server.socket_address()).await.unwrap();
    let request = format!(
        "{request} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n{headers}\
         Content-Length: {}\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).await.unwrap();
    let end = answer.windows(4).position(|part| part == b"\r\n\r\n");
    let end = end.expect("die Antwort hat Kopfzeilen");
    let head = String::from_utf8(answer[..end].to_vec()).unwrap();
    Reply {
        status: head.split(' ').nth(1).unwrap().parse().unwrap(),
        head,
        body: answer.split_off(end + 4),
    }
}

async fn get(server: &Server, path: &str, headers: &str) -> Reply {
    send(server, &format!("GET {path}"), headers, "").await
}

async fn enter(server: &Server, path: &str, password: &str) -> Reply {
    let headers = "Content-Type: application/x-www-form-urlencoded\r\n";
    let body = format!("password={password}");
    send(server, &format!("POST {path}"), headers, &body).await
}

async fn api(server: &Server, person: Id, request: &str, body: &Value) -> Reply {
    let cookie = server.cookie(person).await;
    let headers = format!("Cookie: {cookie}\r\nContent-Type: application/json\r\n");
    send(server, request, &headers, &body.to_string()).await
}

async fn create(server: &Server, person: Id, entry: Id, options: Value) -> Reply {
    let mut body = json!({ "project": PROJECT.to_string(), "entry": entry.to_string() });
    for (name, value) in options.as_object().unwrap() {
        body[name] = value.clone();
    }
    api(server, person, "POST /api/files/links", &body).await
}

/// Legt als Kim einen Link an. Liefert Kennung und Adresse.
async fn link(server: &Server, entry: Id, options: Value) -> (String, String) {
    let reply = create(server, KIM, entry, options).await;
    assert_eq!(reply.status, 201, "{}", reply.text());
    let created = reply.json();
    let text = |name: &str| created[name].as_str().unwrap().to_owned();
    (text("id"), text("path"))
}

async fn list(server: &Server, person: Id, entry: Id) -> Reply {
    let request = format!("GET /api/files/links?project={PROJECT}&entry={entry}");
    api(server, person, &request, &Value::Null).await
}

async fn revoke(server: &Server, person: Id, id: &str) -> u16 {
    let request = format!("DELETE /api/files/links/{id}");
    api(server, person, &request, &Value::Null).await.status
}

async fn share_with_alex(server: &Server, entry: Id) {
    let body = json!({
        "project": PROJECT.to_string(),
        "entry": entry.to_string(),
        "account": ALEX.to_string(),
        "enabled": true,
    });
    let reply = api(server, KIM, "PUT /api/files/shares", &body).await;
    assert_eq!(reply.status, 204);
}

async fn change(device: &Device, id: Id, actions: Vec<Action>) {
    for action in actions {
        device.change(FileNode::object(PROJECT, id), action).await;
    }
    eventually("der Postausgang ist leer", async || {
        device.waiting().await.is_empty().then_some(())
    })
    .await;
}

/// Ein Server mit „Licht/Pläne/Plan.pdf“ und „Ton/Patch.csv“, dazu Kims Gerät.
async fn start(permissions: &[Permission]) -> (Server, Device) {
    let server = Server::start(permissions).await;
    let mut kim = Device::new(&server, KIM).await;
    kim.connect(&server.address()).await;
    let name = |text| FileName::new(text).unwrap();
    for (id, title, parent) in [
        (LIGHT, "Licht <1>", None),
        (PLANS, "Pläne", Some(LIGHT)),
        (SOUND, "Ton", None),
    ] {
        change(&kim, id, FileNode::create_folder(&name(title), parent)).await;
    }
    for (id, title, parent, bytes) in [
        (PLAN, "Plan & Liste.pdf", PLANS, PLAN_BYTES),
        (PATCH, "Patch.csv", SOUND, PATCH_BYTES),
    ] {
        let content = FileContent {
            hash: *put_file(server.files(), bytes).as_bytes(),
            size: bytes.len() as u64,
        };
        server.has_uploaded(KIM, content).await;
        let actions = FileNode::create_file(&name(title), Some(parent), content);
        change(&kim, id, actions).await;
    }
    (server, kim)
}

#[tokio::test]
async fn open_link_shows_the_file_and_loads_it_after_a_click() {
    let (server, _kim) = start(EDIT).await;
    let (_, path) = link(&server, PLAN, json!({})).await;
    // 128 Bit Zufall, bei jedem Link andere.
    assert_eq!(path.len(), "/f/".len() + 32);
    assert_ne!(link(&server, PLAN, json!({})).await.1, path);

    let page = get(&server, &path, "").await;
    assert_eq!(page.status, 200);
    let text = page.text();
    assert!(text.contains("Plan &amp; Liste.pdf"), "{text}");
    assert!(text.contains("19 Bytes"), "{text}");
    assert!(!text.contains("Licht"), "{text}");
    assert_eq!(page.header("referrer-policy"), Some("no-referrer"));
    assert_eq!(page.header("cache-control"), Some("no-store"));

    let file = format!("{path}/{PLAN}");
    assert!(text.contains(&format!("href=\"{file}\"")), "{text}");
    let whole = get(&server, &file, "").await;
    assert_eq!((whole.status, &whole.body[..]), (200, PLAN_BYTES));
    let disposition = whole.header("content-disposition").unwrap();
    assert!(disposition.starts_with("attachment;"), "{disposition}");
    let part = get(&server, &file, "Range: bytes=10-\r\n").await;
    assert_eq!((part.status, &part.body[..]), (206, &PLAN_BYTES[10..]));
}

#[tokio::test]
async fn harmless_files_are_shown_on_the_page() {
    let (server, kim) = start(EDIT).await;
    // Der Browser darf aus dem eigenen Haus laden, sonst von nirgends.
    let (_, path) = link(&server, PLAN, json!({})).await;
    let page = get(&server, &path, "").await;
    let policy = page.header("content-security-policy").unwrap();
    assert!(policy.starts_with("default-src 'none'"), "{policy}");
    assert!(policy.contains("img-src 'self'"), "{policy}");
    let file = format!("{path}/{PLAN}");
    let frame = format!("src=\"{file}?show=true\"");
    assert!(page.text().contains(&frame), "{}", page.text());

    let shown = get(&server, &format!("{file}?show=true"), "").await;
    assert_eq!((shown.status, &shown.body[..]), (200, PLAN_BYTES));
    assert_eq!(shown.header("content-type"), Some("application/pdf"));
    let disposition = shown.header("content-disposition").unwrap();
    assert!(disposition.starts_with("inline;"), "{disposition}");
    // Videos holt der Browser in Teilen.
    let range = "Range: bytes=10-\r\n";
    let part = get(&server, &format!("{file}?show=true"), range).await;
    assert_eq!((part.status, &part.body[..]), (206, &PLAN_BYTES[10..]));

    // Aus einer HTML-Datei wird auch mit `show` nie eine Seite.
    let name = FileName::new("Seite.html").unwrap();
    let content = FileContent {
        hash: *put_file(server.files(), PLAN_BYTES).as_bytes(),
        size: PLAN_BYTES.len() as u64,
    };
    change(
        &kim,
        PLAN,
        FileNode::create_file(&name, Some(PLANS), content),
    )
    .await;
    let page = get(&server, &path, "").await.text();
    assert!(!page.contains("show=true"), "{page}");
    for query in ["?show=true", "?show=vielleicht", ""] {
        let reply = get(&server, &format!("{file}{query}"), "").await;
        let kind = reply.header("content-type");
        assert_eq!(kind, Some("application/octet-stream"), "{query}");
        let disposition = reply.header("content-disposition").unwrap();
        assert!(disposition.starts_with("attachment;"), "{disposition}");
    }

    // Ohne Passwort gibt es auch keine Vorschau.
    let (_, locked) = link(&server, PLAN, json!({ "password": PASSWORD })).await;
    let page = get(&server, &locked, "").await;
    assert!(!page.text().contains("show=true"));
    let shown = get(&server, &format!("{locked}/{PLAN}?show=true"), "").await;
    assert_eq!(shown.status, 403);
}

#[tokio::test]
async fn folder_link_shows_nothing_outside_the_folder() {
    let (server, kim) = start(EDIT).await;
    let (_, path) = link(&server, LIGHT, json!({})).await;
    let page = get(&server, &path, "").await.text();
    assert!(page.contains("<h1>Licht &lt;1&gt;</h1>"), "{page}");
    assert!(page.contains("Pläne"), "{page}");
    // Tieferes steht erst im Ordner darin.
    assert!(!page.contains("Plan &amp; Liste.pdf"), "{page}");
    assert!(!page.contains("Zurück"), "{page}");

    let inner = get(&server, &format!("{path}/{PLANS}"), "").await.text();
    assert!(inner.contains("Plan &amp; Liste.pdf"), "{inner}");
    let back = format!("href=\"{path}/{LIGHT}\">Zurück zu „Licht &lt;1&gt;“");
    assert!(inner.contains(&back), "{inner}");
    let file = get(&server, &format!("{path}/{PLAN}"), "").await;
    assert_eq!(file.body, PLAN_BYTES);

    // Fremdes, Unbekanntes und Unlesbares sieht genau gleich aus.
    let missing = Id::from_u128(999).to_string();
    let wrong = get(&server, "/f/abc", "").await.visible();
    for entry in [
        &SOUND.to_string(),
        &PATCH.to_string(),
        &missing,
        "..%2F",
        "x",
    ] {
        let reply = get(&server, &format!("{path}/{entry}"), "").await;
        assert_eq!(reply.status, 404, "{entry}");
        assert_eq!(reply.visible(), wrong, "{entry}");
    }
    // Ein Link auf den inneren Ordner führt nicht nach oben.
    let (_, inner) = link(&server, PLANS, json!({})).await;
    assert!(!get(&server, &inner, "").await.text().contains("Licht"));
    let above = get(&server, &format!("{inner}/{LIGHT}"), "").await;
    assert_eq!(above.status, 404);

    // Der Inhalt zählt so, wie er gerade ist.
    let files = ProjectFiles::from_history(&kim.store.load().await.unwrap(), PROJECT);
    change(&kim, PATCH, files.move_to(PATCH, Some(PLANS)).unwrap()).await;
    change(&kim, PLAN, files.move_to(PLAN, Some(SOUND)).unwrap()).await;
    assert_eq!(
        get(&server, &format!("{path}/{PATCH}"), "").await.body,
        PATCH_BYTES
    );
    assert_eq!(
        get(&server, &format!("{path}/{PLAN}"), "").await.status,
        404
    );
}

#[tokio::test]
async fn password_link_reveals_nothing_before_the_password() {
    let (server, _kim) = start(EDIT).await;
    let (_, path) = link(&server, LIGHT, json!({ "password": PASSWORD })).await;
    let missing = Id::from_u128(999);
    let first = get(&server, &path, "").await;
    assert_eq!(first.status, 403);
    assert!(first.text().contains("<form method=\"post\""));
    assert!(!first.text().contains("Licht"));
    // Ohne Passwort ist nicht zu erkennen, was es im Ordner gibt.
    for entry in [&PLAN.to_string(), &missing.to_string(), "x"] {
        let reply = get(&server, &format!("{path}/{entry}"), "").await;
        assert_eq!(reply.visible(), first.visible(), "{entry}");
    }

    let wrong = enter(&server, &path, "Kabeltrommeln").await;
    assert_eq!(wrong.status, 403);
    assert!(wrong.text().contains("Das Passwort ist falsch."));
    assert_eq!(wrong.header("set-cookie"), None);

    let right = enter(&server, &path, PASSWORD).await;
    assert_eq!(right.status, 303);
    assert_eq!(right.header("location"), Some(path.as_str()));
    let cookie = right.header("set-cookie").unwrap();
    for attribute in ["; HttpOnly", "; SameSite=Lax", "; Secure"] {
        assert!(cookie.contains(attribute), "{cookie}");
    }
    assert!(cookie.contains(&format!("; Path={path};")), "{cookie}");
    let cookie = format!("Cookie: {}\r\n", cookie.split(';').next().unwrap());
    assert!(get(&server, &path, &cookie).await.text().contains("Pläne"));
    let file = get(&server, &format!("{path}/{PLAN}"), &cookie).await;
    assert_eq!(file.body, PLAN_BYTES);

    // Das Cookie gilt für keinen anderen Link, auch nicht mit demselben Passwort.
    let (_, other) = link(&server, LIGHT, json!({ "password": PASSWORD })).await;
    assert_eq!(get(&server, &other, &cookie).await.status, 403);
    let forged = "Cookie: ep_file_link=1\r\n";
    assert_eq!(get(&server, &path, forged).await.status, 403);
}

#[tokio::test]
async fn password_guesses_are_slowed_down_for_each_link() {
    let (server, _kim) = start(EDIT).await;
    let options = json!({ "password": PASSWORD });
    let (_, path) = link(&server, PLAN, options.clone()).await;
    let (_, other) = link(&server, PLAN, options).await;
    let cookie = enter(&server, &path, PASSWORD).await;
    let cookie = cookie.header("set-cookie").unwrap().split(';').next();
    let cookie = format!("Cookie: {}\r\n", cookie.unwrap());
    for _ in 0..5 {
        assert_eq!(enter(&server, &path, "Lampenfieber").await.status, 403);
    }
    // Auch das richtige Passwort muss jetzt warten.
    let slowed = enter(&server, &path, PASSWORD).await;
    assert_eq!(slowed.status, 429);
    assert!(slowed.header("retry-after").is_some());
    assert!(slowed.text().contains("Zu viele Fehlversuche"));
    // Wer es schon eingegeben hat, merkt davon nichts.
    assert_eq!(get(&server, &path, &cookie).await.status, 200);
    assert_eq!(enter(&server, &other, PASSWORD).await.status, 303);
}

#[tokio::test]
async fn sign_in_link_opens_for_every_account_but_nobody_else() {
    let (server, _kim) = start(EDIT).await;
    let (_, path) = link(&server, PLAN, json!({ "needs_sign_in": true })).await;
    let file = format!("{path}/{PLAN}");
    for address in [&path, &file] {
        let reply = get(&server, address, "").await;
        assert_eq!(reply.status, 403);
        assert!(!reply.text().contains("Plan &amp;"));
        assert_eq!(reply.header("refresh"), None);
    }
    // Alex sieht die Datei im Projekt nicht, über den Link schon.
    assert_eq!(list(&server, ALEX, PLAN).await.status, 404);
    let cookie = format!("Cookie: {}\r\n", server.cookie(ALEX).await);
    assert_eq!(get(&server, &path, &cookie).await.status, 200);
    assert_eq!(get(&server, &file, &cookie).await.body, PLAN_BYTES);
    server.sign_out(ALEX).await;
    assert_eq!(get(&server, &file, &cookie).await.status, 403);

    // Von einer fremden Website fehlt das Cookie. Die Seite öffnet sich deshalb
    // einmal selbst neu, aber nicht immer wieder.
    let foreign = get(&server, &path, "Sec-Fetch-Site: cross-site\r\n").await;
    let again = format!("0;url={path}");
    assert_eq!(foreign.header("refresh"), Some(again.as_str()));
    let own = get(&server, &path, "Sec-Fetch-Site: same-origin\r\n").await;
    assert_eq!(own.header("refresh"), None);
}

#[tokio::test]
async fn wrong_expired_and_revoked_links_look_alike() {
    let (server, kim) = start(EDIT).await;
    let end = now().as_unix_millis() + 3_000;
    let mut dead = vec![format!("/f/{}", Id::from_u128(7)), "/f/abc".to_owned()];
    let mut expiring = Vec::new();
    for options in [
        json!({}),
        json!({ "password": PASSWORD }),
        json!({ "needs_sign_in": true }),
    ] {
        let (id, path) = link(&server, PLAN, options.clone()).await;
        assert_ne!(get(&server, &path, "").await.status, 404);
        assert_eq!(revoke(&server, KIM, &id).await, 204);
        assert_eq!(revoke(&server, KIM, &id).await, 404);
        dead.push(path);

        let mut options = options;
        options["expires_at"] = end.into();
        let (_, path) = link(&server, PLAN, options).await;
        assert_ne!(get(&server, &path, "").await.status, 404);
        expiring.push(path);
    }
    let left = end.saturating_sub(now().as_unix_millis());
    sleep(Duration::from_millis(left)).await;
    dead.append(&mut expiring);

    // Ein Link zu einer gelöschten Datei gilt erst wieder, wenn sie zurück ist.
    let (_, orphan) = link(&server, PATCH, json!({})).await;
    let files = ProjectFiles::from_history(&kim.store.load().await.unwrap(), PROJECT);
    for (object, action) in files.delete(PATCH) {
        change(&kim, object.object, vec![action]).await;
    }
    dead.push(orphan);

    let mut seen = Vec::new();
    for path in &dead {
        seen.push(get(&server, path, "").await.visible());
        seen.push(get(&server, &format!("{path}/{PLAN}"), "").await.visible());
        seen.push(enter(&server, path, PASSWORD).await.visible());
    }
    assert!(seen[0].0.starts_with("HTTP/1.1 404"), "{}", seen[0].0);
    for (number, answer) in seen.iter().enumerate() {
        assert_eq!(answer, &seen[0], "{}", dead[number / 3]);
    }
}

#[tokio::test]
async fn only_editors_who_see_the_file_may_share_it() {
    let (server, _kim) = start(&[]).await;
    let shares = async |server: &Server, person| {
        let reply = create(server, person, PLAN, json!({})).await;
        reply.status
    };
    // Unsichtbar sieht aus wie nicht vorhanden.
    let missing = create(&server, ALEX, Id::from_u128(999), json!({})).await;
    let hidden = create(&server, ALEX, PLAN, json!({})).await;
    assert_eq!((hidden.status, missing.status), (404, 404));
    assert_eq!(hidden.body, missing.body);
    server.allow(EDIT).await;
    assert_eq!(shares(&server, ALEX).await, 404);
    assert_eq!(shares(&server, KIM).await, 201);

    let (server, _kim) = start(&[]).await;
    share_with_alex(&server, PLANS).await;
    assert_eq!(shares(&server, ALEX).await, 404);
    // Ohne „Dateien herunterladen“ käme Alex über den eigenen Link an den Inhalt.
    for rights in [
        &[Permission::ReadFiles][..],
        &[Permission::ReadFiles, Permission::WriteFiles],
        &[Permission::ReadFiles, Permission::DownloadFiles],
    ] {
        server.allow(rights).await;
        assert_eq!(shares(&server, ALEX).await, 403, "{rights:?}");
        let (id, _) = link(&server, PLAN, json!({})).await;
        let listed = list(&server, ALEX, PLAN).await.json();
        assert_eq!(listed["may_change"], false, "{rights:?}");
        for hidden in ["id", "path"] {
            assert!(listed["links"][0].get(hidden).is_none_or(Value::is_null));
        }
        assert_eq!(revoke(&server, ALEX, &id).await, 403, "{rights:?}");
        assert_eq!(revoke(&server, KIM, &id).await, 204);
    }
    server.allow(EDIT).await;
    let own = create(&server, ALEX, PLAN, json!({})).await;
    assert_eq!(own.status, 201);

    // Der Link am Ordner darüber zählt in der Liste mit. Alex sieht diesen
    // Ordner nicht und bekommt deshalb nicht dessen Adresse.
    let (above, _) = link(&server, LIGHT, json!({ "password": PASSWORD })).await;
    let listed = list(&server, ALEX, PLAN).await.json();
    assert_eq!(listed["may_change"], true);
    let links = listed["links"].as_array().unwrap();
    assert_eq!(links.len(), 2);
    assert_eq!(links[0]["id"], own.json()["id"]);
    assert_eq!(links[0]["path"], own.json()["path"]);
    assert_eq!(links[0]["created_by"], "Alex");
    assert_eq!(links[0]["is_direct"], true);
    assert_eq!(links[1]["protection"], "password");
    assert_eq!(links[1]["is_direct"], false);
    for hidden in ["id", "path", "folder"] {
        assert!(links[1].get(hidden).is_none_or(Value::is_null), "{hidden}");
    }
    assert_eq!(revoke(&server, ALEX, &above).await, 404);

    // Der Admin sieht alles und darf auch fremde Links zurücknehmen.
    let listed = list(&server, KIM, PLAN).await.json();
    assert_eq!(listed["links"][1]["id"], above.as_str());
    assert_eq!(listed["links"][1]["folder"], LIGHT.to_string());
    let id = own.json()["id"].as_str().unwrap().to_owned();
    assert_eq!(revoke(&server, KIM, &id).await, 204);
    assert_eq!(list(&server, ALEX, SOUND).await.status, 404);
}

#[tokio::test]
async fn unusable_options_are_refused() {
    let (server, _kim) = start(EDIT).await;
    let past = now().as_unix_millis() - 1;
    for options in [
        json!({ "password": "sieben7" }),
        json!({ "password": "x".repeat(257) }),
        json!({ "password": PASSWORD, "needs_sign_in": true }),
        json!({ "expires_at": past }),
        json!({ "secret": "selbst gewählt" }),
    ] {
        let reply = create(&server, KIM, PLAN, options.clone()).await;
        assert_eq!(reply.status, 422, "{options}");
    }
    assert_eq!(list(&server, KIM, PLAN).await.json()["links"], json!([]));
}

#[tokio::test]
async fn links_survive_a_restart() {
    let (mut server, kim) = start(EDIT).await;
    let (_, path) = link(&server, PLAN, json!({ "password": PASSWORD })).await;
    let entered = enter(&server, &path, PASSWORD).await;
    let cookie = entered.header("set-cookie").unwrap().split(';').next();
    let cookie = format!("Cookie: {}\r\n", cookie.unwrap());
    drop(kim);
    server.stop().await;
    server.restart().await;
    // Auch das Passwort gilt weiter als eingegeben.
    assert_eq!(get(&server, &path, &cookie).await.status, 200);
}
