//! Der Server bietet die Pakete der Desktop-App an.

use std::fs;

use serde_json::{Value, json};
use tempfile::TempDir;

mod common;

use common::{ALEX, Server, http};

const PATH: &str = "/api/app-update";

#[tokio::test(flavor = "multi_thread")]
async fn packages_are_offered_to_everyone_who_is_signed_in() {
    let folder = TempDir::new().unwrap();
    let mut description = json!({
        "release": "0.1.0+1766448000",
        "commit": "1a2b3c4",
        "packages": {
            "linux-x86_64-appimage": { "file": "app.AppImage", "signature": "Unterschrift" },
        },
    });
    fs::write(folder.path().join("updates.json"), description.to_string()).unwrap();
    fs::write(folder.path().join("app.AppImage"), "\"Paket\"").unwrap();
    fs::write(folder.path().join("geheim.txt"), "nicht für andere").unwrap();

    let mut server = Server::start(&[]).await;
    let get = async |server: &Server, path: &str, cookie: &str| {
        http(server.socket_address(), "GET", path, cookie, &Value::Null).await
    };
    let cookie = server.cookie(ALEX).await;
    assert_eq!(get(&server, PATH, &cookie).await.status, 204);
    let package = format!("{PATH}/app.AppImage");
    assert_eq!(get(&server, &package, &cookie).await.status, 404);

    server.restart_with_app_updates(folder.path()).await;
    let answer = get(&server, PATH, &cookie).await;
    assert_eq!(answer.status, 200);
    description["packages"]["linux-x86_64-appimage"]["size"] = json!(7);
    assert_eq!(answer.body, description);

    let answer = get(&server, &package, &cookie).await;
    assert_eq!((answer.status, answer.body), (200, json!("Paket")));
    assert!(answer.head.contains("content-length: 7"), "{}", answer.head);
    assert!(answer.head.contains("attachment"), "{}", answer.head);

    for hidden in ["geheim.txt", "updates.json", "..%2Fapp.AppImage", "fehlt"] {
        let answer = get(&server, &format!("{PATH}/{hidden}"), &cookie).await;
        assert_eq!(answer.status, 404, "{hidden}");
    }
    for path in [PATH, &package] {
        assert_eq!(get(&server, path, "").await.status, 401, "{path}");
    }
}
