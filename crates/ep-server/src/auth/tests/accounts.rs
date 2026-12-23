use super::*;

impl Server {
    async fn get(&self, path: &str, cookie: &str) -> Answer {
        self.call(Method::GET, path, cookie, Value::Null).await
    }

    async fn id(&self, name: &str) -> String {
        let name = AccountName::new(name).unwrap();
        let login = self.store.local_login(&name).await.unwrap();
        login.unwrap().id.to_string()
    }

    async fn switch(&self, cookie: &str, account: &str, permission: &str, enabled: bool) -> u16 {
        let body = json!({ "account": account, "permission": permission, "enabled": enabled });
        let path = "/api/accounts/permission";
        let answer = self.call(Method::PUT, path, cookie, body).await;
        answer.status.as_u16()
    }

    async fn block(&self, cookie: &str, account: &str, blocked: bool) -> u16 {
        let body = json!({ "account": account, "blocked": blocked });
        let path = "/api/accounts/blocked";
        let answer = self.call(Method::PUT, path, cookie, body).await;
        answer.status.as_u16()
    }

    async fn delete(&self, cookie: &str, account: &str) -> u16 {
        let path = format!("/api/accounts/{account}");
        let answer = self.call(Method::DELETE, &path, cookie, Value::Null).await;
        answer.status.as_u16()
    }
}

#[tokio::test]
async fn only_admins_reach_the_user_management() {
    let server = Server::with_accounts().await;
    let (kim, alex) = (server.sign_in("Kim").await, server.sign_in("Alex").await);
    let id = server.id("Alex").await;
    // Auch mit allen Einzelrechten bleibt die Verwaltung zu.
    for permission in Permission::ALL {
        let status = server.switch(&kim, &id, permission.code(), true).await;
        assert_eq!(status, 204);
    }
    for (cookie, status) in [("", 401), (&*alex, 403)] {
        for path in ["/api/accounts", "/api/accounts/permission-log"] {
            let answer = server.get(path, cookie).await;
            assert_eq!(answer.status, status, "{path}");
            assert!(answer.body.is_object(), "{path}");
        }
        // Die Antwort verrät nicht, welche Konten es gibt.
        for account in [&*id, "00000000000000000000000000000001", "kaputt"] {
            let switched = server.switch(cookie, account, "edit_projects", false).await;
            assert_eq!(switched, status);
            assert_eq!(server.block(cookie, account, true).await, status);
            assert_eq!(server.delete(cookie, account).await, status);
        }
    }
    let session = server.session(&alex).await.body;
    let permissions = session["permissions"].as_array().unwrap();
    assert_eq!(permissions.len(), Permission::ALL.len());
    assert_eq!(session["is_admin"], false);
}

#[tokio::test]
async fn everyone_signed_in_sees_names_but_nothing_else() {
    let server = Server::with_accounts().await;
    let (kim, alex) = (server.sign_in("Kim").await, server.sign_in("Alex").await);
    let (kim_id, alex_id) = (server.id("Kim").await, server.id("Alex").await);
    let expected = |is_alex_blocked| {
        json!([
            { "id": alex_id, "name": "Alex", "is_blocked": is_alex_blocked, "is_deleted": false },
            { "id": kim_id, "name": "Kim", "is_blocked": false, "is_deleted": false },
        ])
    };
    for cookie in [&kim, &alex] {
        assert_eq!(
            server.get("/api/people", cookie).await.body,
            expected(false)
        );
    }
    let answer = server.get("/api/people", "").await;
    assert_eq!(answer.status, 401);
    assert_eq!(answer.body, json!({ "error": "Bitte melde dich an" }));

    // Einträge gesperrter Personen bleiben, also auch ihr Name.
    assert_eq!(server.block(&kim, &alex_id, true).await, 204);
    assert_eq!(server.get("/api/people", &kim).await.body, expected(true));
    assert_eq!(server.get("/api/people", &alex).await.status, 401);
}

#[tokio::test]
async fn admins_see_all_accounts_and_switch_single_permissions() {
    let server = Server::with_accounts().await;
    let (kim, alex) = (server.sign_in("Kim").await, server.sign_in("Alex").await);
    let (kim_id, alex_id) = (server.id("Kim").await, server.id("Alex").await);
    let account = |id: &str, name, is_admin, permissions: &[&str]| {
        json!({
            "id": id, "name": name, "is_admin": is_admin, "permissions": permissions,
            "is_local": true, "is_blocked": false
        })
    };
    let expected = json!([
        account(&alex_id, "Alex", false, &[]),
        account(&kim_id, "Kim", true, &[]),
    ]);
    assert_eq!(server.get("/api/accounts", &kim).await.body, expected);

    for (permission, enabled) in [
        ("edit_material", true),
        ("resolve_conflicts", true),
        ("edit_material", false),
    ] {
        let status = server.switch(&kim, &alex_id, permission, enabled).await;
        assert_eq!(status, 204);
    }
    let expected = json!([
        account(&alex_id, "Alex", false, &["resolve_conflicts"]),
        account(&kim_id, "Kim", true, &[]),
    ]);
    assert_eq!(server.get("/api/accounts", &kim).await.body, expected);
    // Wirkt in der Sitzung, die schon vorher offen war.
    let session = server.session(&alex).await.body;
    assert_eq!(session["permissions"], json!(["resolve_conflicts"]));

    let unknown = "00000000000000000000000000000001";
    assert_eq!(
        server.switch(&kim, unknown, "edit_projects", true).await,
        404
    );
    // Der Adminstatus ist kein Recht, das sich schalten lässt.
    for wrong in ["", "admin", "is_admin"] {
        assert_eq!(server.switch(&kim, &alex_id, wrong, true).await, 422);
    }
    assert_eq!(
        server.switch(&kim, "kaputt", "edit_projects", true).await,
        422
    );
}

#[tokio::test]
async fn log_shows_who_changed_which_permission_when() {
    let server = Server::with_accounts().await;
    let kim = server.sign_in("Kim").await;
    let (kim_id, alex_id) = (server.id("Kim").await, server.id("Alex").await);
    let path = "/api/accounts/permission-log";
    assert_eq!(server.get(path, &kim).await.body, json!([]));

    let start = now().as_unix_millis();
    // Die Wiederholung ändert nichts und steht deshalb nicht im Protokoll.
    for enabled in [true, true, false] {
        server
            .switch(&kim, &alex_id, "edit_projects", enabled)
            .await;
    }
    let end = now().as_unix_millis();

    let log = server.get(path, &kim).await.body;
    let entries = log.as_array().unwrap();
    assert_eq!(entries.len(), 2);
    for (entry, enabled) in entries.iter().zip([false, true]) {
        assert_eq!(entry["author"], json!({ "id": kim_id, "name": "Kim" }));
        assert_eq!(entry["account"], json!({ "id": alex_id, "name": "Alex" }));
        assert_eq!(entry["permission"], "edit_projects");
        assert_eq!(entry["enabled"], enabled);
        assert!((start..=end).contains(&entry["changed_at"].as_u64().unwrap()));
    }
    let older = format!("{path}?before={}", entries[0]["number"]);
    assert_eq!(server.get(&older, &kim).await.body, json!([entries[1]]));
    for wrong in ["before=x", "after=1"] {
        let answer = server.get(&format!("{path}?{wrong}"), &kim).await;
        assert_eq!(answer.status, 400);
        assert!(answer.body["error"].is_string());
    }
}

#[tokio::test]
async fn blocked_accounts_are_signed_out_and_stay_out() {
    let server = Server::with_accounts().await;
    let (kim, alex) = (server.sign_in("Kim").await, server.sign_in("Alex").await);
    let id = server.id("Alex").await;

    assert_eq!(server.block(&kim, &id, true).await, 204);
    assert_eq!(server.session(&alex).await.status, 401);
    assert_eq!(server.session(&kim).await.status, 200);
    let list = server.get("/api/accounts", &kim).await.body;
    assert_eq!(list[0]["is_blocked"], true);
    // Nur wer das Passwort kennt, erfährt von der Sperre.
    for (password, status) in [(OTHER_PASSWORD, 401), (PASSWORD, 403)] {
        let answer = server
            .post("/api/session", "", credentials("Alex", password))
            .await;
        assert_eq!(answer.status, status);
        assert!(!answer.headers.contains_key(header::SET_COOKIE));
    }

    assert_eq!(server.block(&kim, &id, false).await, 204);
    assert_eq!(server.session(&alex).await.status, 401);
    server.sign_in("Alex").await;
}

#[tokio::test]
async fn the_local_admin_cannot_be_blocked() {
    let server = Server::with_accounts().await;
    let kim = server.sign_in("Kim").await;
    let id = server.id("Kim").await;
    assert_eq!(server.block(&kim, &id, true).await, 403);
    assert_eq!(server.session(&kim).await.status, 200);
    let unknown = "00000000000000000000000000000001";
    assert_eq!(server.block(&kim, unknown, true).await, 404);
}

#[tokio::test]
async fn deleted_accounts_are_gone_but_keep_their_name_in_the_history() {
    let server = Server::with_accounts().await;
    let (kim, alex) = (server.sign_in("Kim").await, server.sign_in("Alex").await);
    let (kim_id, id) = (server.id("Kim").await, server.id("Alex").await);
    let edit = "edit_projects";
    assert_eq!(server.switch(&kim, &id, edit, true).await, 204);

    assert_eq!(server.delete(&kim, &id).await, 204);
    assert_eq!(server.session(&alex).await.status, 401);
    let list = server.get("/api/accounts", &kim).await.body;
    assert_eq!(list.as_array().unwrap().len(), 1);
    assert_eq!(list[0]["id"], *kim_id);
    let names = server.get("/api/people", &kim).await.body;
    assert_eq!(
        names,
        json!([
            { "id": id, "name": "Alex", "is_blocked": false, "is_deleted": true },
            { "id": kim_id, "name": "Kim", "is_blocked": false, "is_deleted": false },
        ])
    );
    let log = server.get("/api/accounts/permission-log", &kim).await.body;
    assert_eq!(log[0]["account"]["name"], "Alex");

    // Die Anmeldung klingt wie bei einem Konto, das es nie gab.
    let body = credentials("Alex", PASSWORD);
    assert_eq!(server.post("/api/session", "", body).await.status, 401);
    assert_eq!(server.delete(&kim, &id).await, 404);
    assert_eq!(server.switch(&kim, &id, edit, true).await, 404);
    assert_eq!(server.block(&kim, &id, false).await, 404);

    // Der Name ist wieder frei. Das neue Konto erbt nichts.
    let new = credentials("Alex", PASSWORD);
    assert_eq!(server.post("/api/accounts", &kim, new).await.status, 201);
    assert_ne!(server.id("Alex").await, id);
    let alex = server.sign_in("Alex").await;
    assert_eq!(server.session(&alex).await.body["permissions"], json!([]));
}

#[tokio::test]
async fn the_local_admin_cannot_be_deleted() {
    let server = Server::with_accounts().await;
    let kim = server.sign_in("Kim").await;
    let id = server.id("Kim").await;
    assert_eq!(server.delete(&kim, &id).await, 403);
    assert_eq!(server.session(&kim).await.status, 200);
    for unknown in ["00000000000000000000000000000001", "kaputt"] {
        assert_eq!(server.delete(&kim, unknown).await, 404);
    }
}
