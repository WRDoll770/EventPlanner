//! Prüft, dass nach dem Einspielen eines Backups alles zurückkommt, was die
//! Geräte oder Server 2 noch haben.

mod common;

use std::{fs, io::Read, path::PathBuf};

use common::{ALEX, Device, KIM, Proxy, Server, case, eventually, http, noise, put_file, title};
use ep_core::{
    Accepted, Answer, Entry, FileContent, FileField, FileName, FileNode, Permission, Refusal,
    ServerList, Signature, Term,
};
use ep_store::{ContentHash, MainServer, Snapshot};
use ep_sync::{
    Receipt, Standing,
    client::{Link, Problem, Status, device_key},
};
use futures_util::future::join_all;
use serde_json::{Value, json};

const EDIT: &[Permission] = &[
    Permission::ReadProjects,
    Permission::EditProjects,
    Permission::ReadFiles,
    Permission::WriteFiles,
    Permission::DownloadFiles,
];

/// Wartet, bis alle denselben Stand haben und nichts mehr unterwegs ist.
async fn converge(server: &Server, devices: &[&Device]) -> Snapshot {
    eventually("alle haben denselben Stand", async || {
        let expected = server.store.snapshot().await.unwrap();
        for device in devices {
            let store = &device.store;
            if !device.waiting().await.is_empty()
                || !store.former_confirmations(1).await.unwrap().is_empty()
                || store.snapshot().await.unwrap() != expected
            {
                return None;
            }
        }
        Some(expected)
    })
    .await
}

fn count(snapshot: &Snapshot) -> usize {
    snapshot.history.iter().count()
}

/// Jeder Eintrag ist genau einmal bestätigt, ohne Lücke in den Nummern.
async fn assert_confirmed_once(server: &Server, expected: usize) {
    let confirmations = server.store.confirmations_after(0, 1000).await.unwrap();
    let numbers: Vec<_> = confirmations.iter().map(|c| c.place.number).collect();
    assert_eq!(numbers, (1..=expected as u64).collect::<Vec<_>>());
}

async fn sign_in_and_connect(server: &Server, devices: &mut [&mut Device]) {
    for device in devices {
        device.sign_in(server).await;
        device.connect(&server.address()).await;
    }
}

#[tokio::test]
async fn devices_bring_back_what_a_restored_server_forgot() {
    let mut server = Server::start(EDIT).await;
    let mut one = Device::new(&server, ALEX).await;
    let mut two = Device::new(&server, ALEX).await;
    one.connect(&server.address()).await;
    two.connect(&server.address()).await;
    one.write(case(1), "title", "im Backup").await;
    converge(&server, &[&one, &two]).await;
    let backup = server.backup().await;
    one.write(case(2), "title", "nicht im Backup").await;
    converge(&server, &[&one, &two]).await;
    two.write(case(1), "title", "auch nicht").await;
    let before = converge(&server, &[&one, &two]).await;

    server.stop().await;
    server.restore(&backup).await;
    // Die Sitzungen aus dem Backup gelten nicht mehr.
    for device in [&mut one, &mut two] {
        device.connect(&server.address()).await;
        assert!(matches!(*device.stopped().await, Problem::NotSignedIn));
    }
    assert_eq!(count(&server.store.snapshot().await.unwrap()), 1);

    sign_in_and_connect(&server, &mut [&mut one, &mut two]).await;
    let after = converge(&server, &[&one, &two]).await;
    assert_eq!(after, before);
    assert_confirmed_once(&server, 3).await;

    // Danach geht alles normal weiter.
    one.write(case(1), "title", "ganz neu").await;
    let state = converge(&server, &[&one, &two]).await;
    assert_eq!(title(&state, case(1)), "ganz neu");
    assert_confirmed_once(&server, 4).await;
}

/// Das Gerät, auf dem alles entstanden ist, gibt es nicht mehr. Ein anderes hat
/// eine Kopie, obwohl dort jemand ohne jedes Recht angemeldet ist.
#[tokio::test]
async fn others_bring_back_the_entries_of_a_lost_device() {
    let mut server = Server::start(EDIT).await;
    let backup = server.backup().await;
    let mut lost = Device::new(&server, KIM).await;
    let mut user = Device::new(&server, ALEX).await;
    lost.write(case(1), "title", "von Kim").await;
    user.write(case(1), "title", "von Alex").await;
    lost.connect(&server.address()).await;
    user.connect(&server.address()).await;
    converge(&server, &[&lost, &user]).await;
    lost.answer(case(1), &Answer::KeepUser(ALEX)).await;
    let before = eventually("die Entscheidung ist überall", async || {
        let state = user.store.snapshot().await.unwrap();
        (state.decisions.iter().count() == 1).then_some(state)
    })
    .await;
    drop(lost);

    server.stop().await;
    server.restore(&backup).await;
    server.allow(&[Permission::ReadProjects]).await;
    sign_in_and_connect(&server, &mut [&mut user]).await;
    let after = converge(&server, &[&user]).await;
    // Dazu gehört auch, dass Kim entscheiden durfte.
    assert_eq!(after, before);
    assert_eq!(title(&after, case(1)), "von Alex");
    assert_eq!(user.store.refused().await.unwrap(), []);
}

/// Unter der letzten Nummer steht zufällig wieder derselbe Eintrag. Nur an der
/// neuen Kennung merkt das Gerät, dass davor etwas anderes steht.
#[tokio::test]
async fn same_last_confirmation_does_not_hide_a_gap() {
    let mut server = Server::start(EDIT).await;
    let backup = server.backup().await;
    let mut one = Device::new(&server, ALEX).await;
    one.connect(&server.address()).await;
    one.write(case(1), "title", "fehlt sonst").await;
    one.write(case(2), "title", "zuletzt").await;
    converge(&server, &[&one]).await;
    let old = server.store.confirmations_after(0, 10).await.unwrap();
    one.disconnect();

    server.stop().await;
    server.restore(&backup).await;
    let mut new = Device::new(&server, ALEX).await;
    new.connect(&server.address()).await;
    new.write(case(3), "title", "neu").await;
    converge(&server, &[&new]).await;
    let key = device_key(&server.store).await.unwrap();
    let sign = |accepted: &Accepted, signature: &Signature, place| {
        Receipt::sign(&key, Standing::Final, accepted, signature, place)
    };
    let again = server
        .store
        .readmit(&old[1..], old[1].place.term, &|_| false, &sign);
    assert_eq!(again.await.unwrap(), [Ok(old[1].clone())]);

    sign_in_and_connect(&server, &mut [&mut one, &mut new]).await;
    let state = converge(&server, &[&one, &new]).await;
    assert_eq!(count(&state), 3);
    assert_confirmed_once(&server, 3).await;
}

/// Nach dem Backup entscheidet jemand noch einmal. Das zählt, und die frühere
/// Entscheidung verschwindet nicht still.
#[tokio::test]
async fn decision_made_again_after_the_backup_wins() {
    let mut server = Server::start(EDIT).await;
    let mut first = Device::new(&server, KIM).await;
    let mut second = Device::new(&server, KIM).await;
    let mut user = Device::new(&server, ALEX).await;
    first.write(case(1), "title", "von Kim").await;
    user.write(case(1), "title", "von Alex").await;
    for device in [&mut first, &mut second, &mut user] {
        device.connect(&server.address()).await;
    }
    converge(&server, &[&first, &second, &user]).await;
    let backup = server.backup().await;
    second.disconnect();
    user.disconnect();
    first.answer(case(1), &Answer::KeepMine).await;
    converge(&server, &[&first]).await;
    first.disconnect();

    server.stop().await;
    server.restore(&backup).await;
    sign_in_and_connect(&server, &mut [&mut second, &mut user]).await;
    second.answer(case(1), &Answer::KeepUser(ALEX)).await;
    converge(&server, &[&second, &user]).await;
    sign_in_and_connect(&server, &mut [&mut first]).await;
    let state = converge(&server, &[&first, &second, &user]).await;
    assert_eq!(title(&state, case(1)), "von Alex");
    let refused = first.store.refused().await.unwrap();
    assert!(matches!(
        refused[..],
        [(Entry::Decision(_), Refusal::AlreadyDecided)]
    ));
}

/// Reißt die Leitung beim Zurückbringen an vielen Stellen ab.
#[tokio::test]
async fn interruption_while_returning_neither_loses_nor_duplicates() {
    let cuts = join_all((0..4).map(interrupt_a_group)).await;
    // Sonst prüfte der Test keine Abbrüche.
    assert!(cuts.iter().sum::<usize>() >= 16, "{cuts:?}");
}

async fn interrupt_a_group(group: usize) -> usize {
    const SIZE: usize = 6;
    let mut server = Server::start(EDIT).await;
    let backup = server.backup().await;
    let mut devices = Vec::new();
    for index in 0..SIZE {
        let mut device = Device::new(&server, ALEX).await;
        device.connect(&server.address()).await;
        device.write(case(index as u128), "title", "x").await;
        device.write(case(index as u128), "note", "y").await;
        devices.push(device);
    }
    let before = converge(&server, &devices.iter().collect::<Vec<_>>()).await;
    assert_eq!(count(&before), SIZE * 2);

    server.stop().await;
    server.restore(&backup).await;
    let mut lines = Vec::new();
    for (index, device) in devices.iter_mut().enumerate() {
        let line = Proxy::start(&server).await;
        line.cut_once_after(1_000 + (index * 4 + group) * 500);
        device.sign_in(&server).await;
        device.connect(&line.address()).await;
        lines.push(line);
    }
    let after = converge(&server, &devices.iter().collect::<Vec<_>>()).await;
    assert_eq!(after, before);
    assert_confirmed_once(&server, SIZE * 2).await;
    lines.iter().filter(|line| line.was_cut()).count()
}

/// Verbindet zwei Server und wartet, bis `count` Einträge auf beiden liegen.
async fn pair(first: &Server, second: &Server, line: &Proxy) {
    let body = json!({
        "address": line.address(),
        "code": second.code(),
        "own_address": first.address(),
    });
    let cookie = first.cookie(KIM).await;
    let path = "/api/main-servers/second";
    let answer = http(first.socket_address(), "POST", path, &cookie, &body).await;
    assert_eq!(answer.status, 201, "{}", answer.body);
}

/// Wartet, bis beide Server genau dieselben Bestätigungen haben.
async fn same_confirmations(first: &Server, second: &Server, count: usize) {
    eventually("beide Server haben dasselbe", async || {
        let one = first.store.confirmations_after(0, 1000).await.unwrap();
        let two = second.store.confirmations_after(0, 1000).await.unwrap();
        let former = second.store.former_confirmations(1).await.unwrap();
        (one.len() == count && one == two && former.is_empty()).then_some(())
    })
    .await;
}

/// Kein Gerät ist mehr da, aber Server 2 hat alles.
#[tokio::test]
async fn second_server_brings_everything_back_to_the_first() {
    let mut first = Server::start(EDIT).await;
    let second = Server::start_empty().await;
    let line = Proxy::start(&second).await;
    pair(&first, &second, &line).await;
    let backup = first.backup().await;
    let mut device = Device::new(&first, ALEX).await;
    device.connect(&first.address()).await;
    // Mehr, als auf einmal zurückgeht.
    for number in 0..150 {
        device.write(case(number), "title", "danach").await;
    }
    same_confirmations(&first, &second, 150).await;
    // Das Gerät erfährt die letzten Bestätigungen erst nach den Servern.
    let before = converge(&first, &[&device]).await;
    drop(device);

    first.stop().await;
    first.restore(&backup).await;
    // Ein verbundenes Gerät erfährt davon sofort.
    let mut new = Device::new(&first, ALEX).await;
    new.connect(&first.address()).await;
    same_confirmations(&first, &second, 150).await;
    assert_eq!(converge(&first, &[&new]).await, before);
    assert_eq!(second.store.snapshot().await.unwrap(), before);
}

/// Holt Server 2 auf Server 1 zurück, wie es ein Admin tut.
async fn reconnect(first: &Server, line: &Proxy) -> (u16, Value) {
    let body = json!({ "address": line.address() });
    let cookie = first.cookie(KIM).await;
    let path = "/api/main-servers/second/reconnect";
    let answer = http(first.socket_address(), "POST", path, &cookie, &body).await;
    (answer.status, answer.body)
}

/// Das Gerät will mit diesem Server nicht mehr abgleichen.
async fn rejects_server(device: &Device) {
    let is_outdated = |status: &Status| {
        matches!(&status.link, Link::Offline(problem)
                 if matches!(**problem, Problem::OutdatedServer))
    };
    device.status("das Gerät lehnt ab", is_outdated).await;
}

/// Server 1 weiß nach dem Backup nichts mehr von Server 2.
#[tokio::test]
async fn backup_from_before_pairing_works_again_after_reconnecting() {
    let mut first = Server::start(EDIT).await;
    let mut one = Device::new(&first, ALEX).await;
    one.connect(&first.address()).await;
    one.write(case(1), "title", "im Backup").await;
    converge(&first, &[&one]).await;
    let backup = first.backup().await;

    let second = Server::start_empty().await;
    let line = Proxy::start(&second).await;
    pair(&first, &second, &line).await;
    let mut lost = Device::new(&first, ALEX).await;
    lost.connect(&first.address()).await;
    lost.write(case(2), "title", "nur noch auf Server 2").await;
    same_confirmations(&first, &second, 2).await;
    drop(lost);
    one.disconnect();
    one.sign_in(&first).await;
    one.connect(&first.address()).await;
    one.write(case(3), "title", "auch auf dem Gerät").await;
    same_confirmations(&first, &second, 3).await;
    let before = converge(&first, &[&one]).await;
    let lists = second.store.server_lists().await.unwrap();

    first.stop().await;
    first.restore(&backup).await;
    assert_eq!(first.store.server_list().await.unwrap(), None);
    one.sign_in(&first).await;
    one.connect(&first.address()).await;
    rejects_server(&one).await;

    let (status, body) = reconnect(&first, &line).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(first.store.server_lists().await.unwrap(), lists);
    one.connect(&first.address()).await;
    same_confirmations(&first, &second, 3).await;
    assert_eq!(converge(&first, &[&one]).await, before);
    assert_eq!(second.store.snapshot().await.unwrap(), before);

    // Danach geht alles normal weiter, und ein zweites Mal ist nicht nötig.
    one.write(case(1), "title", "ganz neu").await;
    same_confirmations(&first, &second, 4).await;
    let (status, body) = reconnect(&first, &line).await;
    assert_eq!(status, 409, "{body}");
}

/// Eine Liste mit der Nummer `term`, in der sonst alles gleich bleibt.
async fn add_list(signer: &Server, servers: &[&Server], term: Term, is_promotion: bool) {
    let known = signer.store.server_list().await.unwrap().unwrap();
    let mut first = known.first().clone();
    let mut second = known.second().unwrap().clone();
    if is_promotion {
        std::mem::swap(&mut first, &mut second);
    }
    let list = ServerList::from_parts(term, first, Some(second)).unwrap();
    let signed = device_key(&signer.store).await.unwrap().sign_list(list);
    for server in servers {
        let added = server
            .store
            .add_server_lists(Some(known.term()), std::slice::from_ref(&signed))
            .await;
        assert!(added.unwrap());
    }
}

/// Kennt Server 1 seinen zweiten noch, braucht es dafür niemanden.
#[tokio::test]
async fn first_server_fetches_a_newer_list_by_itself() {
    let mut first = Server::start(EDIT).await;
    let second = Server::start_empty().await;
    let line = Proxy::start(&second).await;
    pair(&first, &second, &line).await;
    let backup = first.backup().await;
    let term = Term {
        promotions: 0,
        revision: 2,
    };
    add_list(&first, &[&first, &second], term, false).await;
    let mut device = Device::new(&first, ALEX).await;
    device.connect(&first.address()).await;
    device.write(case(1), "title", "danach").await;
    same_confirmations(&first, &second, 1).await;
    let before = converge(&first, &[&device]).await;

    first.stop().await;
    first.restore(&backup).await;
    eventually("Server 1 hat die neue Liste", async || {
        let list = first.store.server_list().await.unwrap()?;
        (list.term() == term).then_some(())
    })
    .await;
    sign_in_and_connect(&first, &mut [&mut device]).await;
    same_confirmations(&first, &second, 1).await;
    assert_eq!(converge(&first, &[&device]).await, before);
}

/// Server 2 wurde befördert. Der alte Server 1 darf auch mit einem Backup nicht
/// wieder zu Server 1 werden, egal wie alt es ist.
#[tokio::test]
async fn replaced_first_server_never_leads_again_with_any_backup() {
    for is_paired in [false, true] {
        let mut first = Server::start(EDIT).await;
        let second = Server::start_empty().await;
        let line = Proxy::start(&second).await;
        let before_pairing = if is_paired {
            None
        } else {
            Some(first.backup().await)
        };
        pair(&first, &second, &line).await;
        let mut device = Device::new(&first, ALEX).await;
        device.connect(&first.address()).await;
        device.write(case(1), "title", "vorher").await;
        same_confirmations(&first, &second, 1).await;
        converge(&first, &[&device]).await;
        // Nur ein Backup je Durchlauf, denn zwei in derselben Sekunde hießen gleich.
        let backup = match before_pairing {
            Some(backup) => backup,
            None => first.backup().await,
        };
        first.stop().await;
        let term = Term {
            promotions: 1,
            revision: 0,
        };
        add_list(&second, &[&second], term, true).await;

        first.restore(&backup).await;
        if is_paired {
            // Er kennt Server 2 noch und erfährt von ihm, dass er abgelöst ist.
            eventually("der alte Server 1 übernimmt die neue Liste", async || {
                let list = first.store.server_list().await.unwrap()?;
                (list.term() == term).then_some(())
            })
            .await;
            assert_eq!(first.store.last_number().await.unwrap(), 1);
            continue;
        }
        let (status, body) = reconnect(&first, &line).await;
        assert_eq!(status, 502, "{body}");
        assert_eq!(first.store.server_list().await.unwrap(), None);
        // Das Gerät kennt die Beförderung von Server 2.
        let key = device_key(&first.store).await.unwrap().public();
        let known = MainServer {
            public_key: key.to_bytes(),
            term,
        };
        device.store.save_main_server(&known).await.unwrap();
        sign_in_and_connect(&first, &mut [&mut device]).await;
        rejects_server(&device).await;
        assert_eq!(second.store.last_number().await.unwrap(), 1);
    }
}

/// Unter der genannten Adresse antwortet jemand anderes.
#[tokio::test]
async fn restored_server_does_not_take_lists_from_strangers() {
    let server = Server::start(EDIT).await;
    let other = Server::start(EDIT).await;
    let second_of_other = Server::start_empty().await;
    let line = Proxy::start(&second_of_other).await;
    pair(&other, &second_of_other, &line).await;
    let (status, body) = reconnect(&server, &line).await;
    assert_eq!(status, 502, "{body}");
    assert_eq!(server.store.server_list().await.unwrap(), None);

    let body = json!({ "address": line.address() });
    let cookie = server.cookie(ALEX).await;
    let path = "/api/main-servers/second/reconnect";
    let answer = http(server.socket_address(), "POST", path, &cookie, &body).await;
    assert_eq!(answer.status, 403, "{}", answer.body);
}

/// Server 2 hat keinen eigenen Stand. Nach seinem Backup holt er nur nach.
#[tokio::test]
async fn restored_second_server_catches_up() {
    let first = Server::start(EDIT).await;
    let mut second = Server::start_empty().await;
    let line = Proxy::start(&second).await;
    pair(&first, &second, &line).await;
    let mut device = Device::new(&first, ALEX).await;
    device.connect(&first.address()).await;
    device.write(case(1), "title", "im Backup").await;
    same_confirmations(&first, &second, 1).await;
    eventually("Konten sind kopiert", async || {
        let setup = second.store.initial_setup().await.unwrap();
        setup.local_admin()
    })
    .await;
    let state = second.store.data_state().await.unwrap();
    assert!(state.is_some());
    let backup = second.backup().await;
    device.write(case(2), "title", "danach").await;
    same_confirmations(&first, &second, 2).await;

    second.stop().await;
    second.restore(&backup).await;
    assert_eq!(second.store.data_state().await.unwrap(), state);
    line.forward_to(&second);
    same_confirmations(&first, &second, 2).await;
}

/// Zwei verbundene Server und ein Backup von Server 1, in dem noch keine Datei
/// steht.
struct WithFiles {
    first: Server,
    second: Server,
    line: Proxy,
    backup: PathBuf,
    entries: usize,
}

impl WithFiles {
    async fn new() -> Self {
        let first = Server::start(EDIT).await;
        let second = Server::start_empty().await;
        let line = Proxy::start(&second).await;
        pair(&first, &second, &line).await;
        let backup = first.backup().await;
        Self {
            first,
            second,
            line,
            backup,
            entries: 0,
        }
    }

    /// Legt eine Datei mit diesen Fassungen an und wartet auf die Kopie.
    async fn add(&mut self, number: u128, versions: &[&[u8]]) -> Vec<ContentHash> {
        let mut device = Device::new(&self.first, ALEX).await;
        device.connect(&self.first.address()).await;
        let name = FileName::new("Plan.pdf").unwrap();
        let mut hashes = Vec::new();
        for bytes in versions {
            let hash = put_file(self.first.files(), bytes);
            let content = FileContent {
                hash: *hash.as_bytes(),
                size: bytes.len() as u64,
            };
            self.first.has_uploaded(ALEX, content).await;
            if hashes.is_empty() {
                for action in FileNode::create_file(&name, None, content) {
                    device.change(case(number), action).await;
                    self.entries += 1;
                }
            } else {
                let field = FileField::Content.of_file();
                let text = content.to_string();
                device.write(case(number), field.as_str(), &text).await;
                self.entries += 1;
            }
            hashes.push(hash);
        }
        same_confirmations(&self.first, &self.second, self.entries).await;
        for hash in &hashes {
            eventually("Server 2 hat die Datei", async || {
                self.second.files().find(*hash).unwrap()
            })
            .await;
        }
        hashes
    }

    async fn restore_first(&mut self) {
        self.first.stop().await;
        self.first.restore(&self.backup).await;
        assert_eq!(self.first.files().list().unwrap(), []);
    }

    async fn status(&self, admin: &str) -> Value {
        let address = self.first.socket_address();
        let path = "/api/main-servers";
        let answer = http(address, "GET", path, admin, &Value::Null).await;
        answer.body["second"].clone()
    }

    async fn is_back(&self, hash: ContentHash, expected: &[u8]) {
        let stored = eventually("die Datei ist zurück", async || {
            self.first.files().find(hash).unwrap()
        })
        .await;
        let mut bytes = Vec::new();
        stored.open().unwrap().read_to_end(&mut bytes).unwrap();
        assert!(bytes == expected, "der Inhalt ist ein anderer");
    }
}

/// Auch die ältere Fassung, eine leere und eine aus mehreren Stücken.
#[tokio::test]
async fn second_server_brings_missing_files_back() {
    let mut servers = WithFiles::new().await;
    let large = noise(700_000, 1);
    let versions: [&[u8]; 3] = [b"alte Fassung", &large, b""];
    let hashes = servers.add(1, &versions).await;
    // Darauf verweist kein Eintrag.
    let unused = put_file(servers.second.files(), b"nicht mehr gebraucht");

    servers.restore_first().await;
    for (hash, bytes) in hashes.iter().zip(versions) {
        servers.is_back(*hash, bytes).await;
    }
    same_confirmations(&servers.first, &servers.second, servers.entries).await;
    let admin = servers.first.cookie(KIM).await;
    let status = eventually("alles ist fertig", async || {
        let status = servers.status(&admin).await;
        (status["is_complete"] == true && status["returning_files"] == 0).then_some(status)
    })
    .await;
    assert_eq!(status["problem"], Value::Null);
    assert!(servers.first.files().find(unused).unwrap().is_none());

    // Danach kommen neue Dateien wieder wie gewohnt bei Server 2 an.
    servers.add(2, &[b"neu"]).await;
}

#[tokio::test]
async fn interrupted_return_of_a_file_continues_where_it_stopped() {
    let mut servers = WithFiles::new().await;
    let large = noise(6_000_000, 2);
    let hash = servers.add(1, &[&large]).await[0];
    let before = servers.line.forwarded();
    servers.line.cut_once_after(1_000_000);
    servers.restore_first().await;
    for next in [1_500_000, 2_000_000, usize::MAX] {
        eventually("die Leitung ist getrennt", async || {
            servers.line.was_cut().then_some(())
        })
        .await;
        servers.line.forget_cut();
        servers.line.cut_once_after(next);
    }
    servers.is_back(hash, &large).await;
    // Von vorn wären es mehr als 10 MB.
    let sent = servers.line.forwarded() - before;
    assert!(sent < 8_000_000, "{sent} Bytes übertragen");
}

#[tokio::test]
async fn first_server_does_not_accept_damaged_files() {
    let mut servers = WithFiles::new().await;
    let changed = servers.add(1, &[&noise(600_000, 3)]).await[0];
    let shortened = servers.add(2, &[&noise(600_000, 4)]).await[0];
    let good = servers.add(3, &[b"heil"]).await[0];
    let contents = servers.second.folder().join("files/contents");
    fs::write(contents.join(changed.to_string()), noise(600_000, 5)).unwrap();
    fs::write(contents.join(shortened.to_string()), b"kurz").unwrap();

    servers.restore_first().await;
    servers.is_back(good, b"heil").await;
    let admin = servers.first.cookie(KIM).await;
    let status = eventually("beide Schäden sind gemeldet", async || {
        let status = servers.status(&admin).await;
        let problem = status["problem"].as_str()?;
        problem
            .starts_with("2 Dateien fehlen")
            .then(|| status.clone())
    })
    .await;
    assert_eq!(status["is_connected"], true);
    for hash in [changed, shortened] {
        assert!(servers.first.files().find(hash).unwrap().is_none());
    }
    // Auch der Platz dafür ist wieder frei.
    assert_eq!(servers.first.files().used(), 4);
}
