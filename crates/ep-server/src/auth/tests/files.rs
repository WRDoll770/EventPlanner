use ep_core::{
    Accepted, Action, Entry, Field, FileContent, FileName, FileNode, Known, ObjectRef, Place,
    Project, RoleName, Signature, Term,
};

use super::*;

pub const PROJECT: Id = Id::from_u128(0xa0);
const LIGHT: Id = Id::from_u128(0xa1);
pub const PLAN: Id = Id::from_u128(0xa2);
pub const ROLE: Id = Id::from_u128(0xa3);
pub const DELETED_ROLE: Id = Id::from_u128(0xa4);
const UNKNOWN: Id = Id::from_u128(0xff);

impl Server {
    /// Legt den Ordner „Licht“ mit der Datei „Plan.pdf“ an, noch ohne Freigaben.
    pub async fn add_files(&self) {
        let name = |text| FileName::new(text).unwrap();
        let content = FileContent {
            hash: [1; 32],
            size: 1,
        };
        self.accept(LIGHT, FileNode::create_folder(&name("Licht"), None))
            .await;
        let actions = FileNode::create_file(&name("Plan.pdf"), Some(LIGHT), content);
        self.accept(PLAN, actions).await;
    }

    /// Bestätigt Änderungen an einem Eintrag, so wie der Abgleich.
    async fn accept(&self, id: Id, actions: Vec<Action>) {
        self.accept_at(FileNode::object(PROJECT, id), actions).await;
    }

    /// Legt das Projekt selbst an und darin zwei Rollen.
    pub async fn add_roles(&self, admin: Id) {
        let name = Action::Set {
            field: Field::new("name"),
            value: ep_core::Value::Text("Gala".to_owned()),
        };
        self.accept_at(Project::object(PROJECT), vec![name]).await;
        let setup = self.store.initial_setup().await.unwrap();
        let admin = Person::from_local_login(Account::new(admin, PermissionSet::EMPTY), &setup);
        for (role, name) in [(ROLE, "Licht"), (DELETED_ROLE, "Ton")] {
            let name = RoleName::new(name).unwrap();
            let store = &self.store;
            let created = store.create_project_role(
                admin,
                PROJECT,
                role,
                &name,
                WallTime::from_unix_millis(1),
            );
            assert_eq!(created.await.unwrap(), Ok(()));
        }
    }

    async fn accept_at(&self, object: ObjectRef, actions: Vec<Action>) {
        for action in actions {
            let history = self.store.load().await.unwrap();
            let number = history.iter().count() as u64 + 1;
            let content = history
                .next_change(
                    Id::from_u128(number.into()),
                    WallTime::from_unix_millis(number * 1000),
                    Id::from_u128(1),
                    Id::from_u128(2),
                    object,
                    action,
                )
                .unwrap();
            let judge = |entry: Entry, _: Known<'_>| {
                Ok(Accepted {
                    written_at: entry.timestamp(),
                    entry,
                    may_resolve: false,
                })
            };
            let sign = |_: &Accepted, _: &Signature, _: Place| Signature::from_bytes([2]);
            let entries = [(Entry::Change(content), Signature::from_bytes([1]))];
            let outcomes = self
                .store
                .accept(&entries, Term::default(), &judge, &|_| false, &sign)
                .await;
            assert!(outcomes.unwrap()[0].is_ok());
        }
    }

    async fn shares(&self, cookie: &str, entry: Id) -> Answer {
        let path = format!("/api/files/shares?project={PROJECT}&entry={entry}");
        self.call(Method::GET, &path, cookie, Value::Null).await
    }

    async fn share(&self, cookie: &str, entry: Id, account: &str, enabled: bool) -> Answer {
        let body = json!({
            "project": PROJECT.to_string(),
            "entry": entry.to_string(),
            "account": account,
            "enabled": enabled,
        });
        self.call(Method::PUT, "/api/files/shares", cookie, body)
            .await
    }

    async fn allow(&self, admin: &str, account: &str, permissions: &[&str]) {
        for permission in permissions {
            let body = json!({ "account": account, "permission": permission, "enabled": true });
            let path = "/api/accounts/permission";
            assert_eq!(self.call(Method::PUT, path, admin, body).await.status, 204);
        }
    }

    async fn account(&self, name: &str) -> String {
        let name = AccountName::new(name).unwrap();
        let login = self.store.local_login(&name).await.unwrap();
        login.unwrap().id.to_string()
    }
}

#[tokio::test]
async fn hidden_files_answer_like_missing_ones() {
    let server = Server::with_accounts().await;
    server.add_files().await;
    let (kim, alex) = (server.sign_in("Kim").await, server.sign_in("Alex").await);
    let id = server.account("Alex").await;
    assert_eq!(server.shares("", PLAN).await.status, 401);
    assert_eq!(server.share("", PLAN, &id, true).await.status, 401);

    // Ohne und mit dem Recht: Alex sieht die Datei nicht und kann sie sich auch
    // nicht selbst freigeben.
    for _ in 0..2 {
        for (hidden, missing) in [
            (
                server.shares(&alex, PLAN).await,
                server.shares(&alex, UNKNOWN).await,
            ),
            (
                server.share(&alex, PLAN, &id, true).await,
                server.share(&alex, UNKNOWN, &id, true).await,
            ),
            (
                server.share(&alex, PLAN, "00", true).await,
                server.share(&alex, UNKNOWN, "00", true).await,
            ),
        ] {
            assert!(hidden.status.is_client_error());
            assert_eq!((hidden.status, hidden.text), (missing.status, missing.text));
        }
        server
            .allow(&kim, &id, &["read_files", "write_files"])
            .await;
    }
    assert_eq!(server.shares(&alex, PLAN).await.status, 404);
}

#[tokio::test]
async fn shares_need_the_permission_and_work_at_once() {
    let server = Server::with_accounts().await;
    server.add_files().await;
    let (kim, alex) = (server.sign_in("Kim").await, server.sign_in("Alex").await);
    let (kim_id, alex_id) = (server.account("Kim").await, server.account("Alex").await);

    assert_eq!(server.share(&kim, LIGHT, &alex_id, true).await.status, 204);
    // Eine Freigabe gibt niemandem das Recht, Dateien zu lesen.
    assert_eq!(server.shares(&alex, PLAN).await.status, 404);
    server.allow(&kim, &alex_id, &["read_files"]).await;
    let answer = server.shares(&alex, PLAN).await;
    assert_eq!(answer.status, 200);
    let through_folder = json!({
        "account": alex_id, "name": "Alex", "is_direct": false, "folder": LIGHT.to_string(),
    });
    assert_eq!(
        answer.body,
        json!({ "may_change": false, "people": [through_folder] })
    );
    // Sehen allein reicht nicht zum Freigeben.
    assert_eq!(server.share(&alex, PLAN, &kim_id, true).await.status, 403);
    server.allow(&kim, &alex_id, &["write_files"]).await;
    assert_eq!(server.share(&alex, PLAN, &kim_id, true).await.status, 204);
    let unknown = server.share(&alex, PLAN, &UNKNOWN.to_string(), true).await;
    assert_eq!(unknown.status, 404);
    let people = &server.shares(&alex, PLAN).await.body["people"];
    assert_eq!(people.as_array().unwrap().len(), 2);

    assert_eq!(server.share(&kim, LIGHT, &alex_id, false).await.status, 204);
    assert_eq!(server.shares(&alex, PLAN).await.status, 404);
    assert_eq!(server.share(&alex, PLAN, &kim_id, false).await.status, 404);
}

#[tokio::test]
async fn folders_above_stay_hidden() {
    let server = Server::with_accounts().await;
    server.add_files().await;
    let (kim, alex) = (server.sign_in("Kim").await, server.sign_in("Alex").await);
    let (kim_id, alex_id) = (server.account("Kim").await, server.account("Alex").await);
    server.share(&kim, LIGHT, &kim_id, true).await;
    server.share(&kim, PLAN, &alex_id, true).await;
    server.allow(&kim, &alex_id, &["read_files"]).await;
    let expected = json!([
        { "account": alex_id, "name": "Alex", "is_direct": true, "folder": null },
        { "account": kim_id, "name": "Kim", "is_direct": false, "folder": null },
    ]);
    assert_eq!(server.shares(&alex, PLAN).await.body["people"], expected);
    assert_eq!(server.shares(&alex, LIGHT).await.status, 404);
}
