//! Arbeitet ohne Hauptserver über einen PC im lokalen Netz weiter und gleicht
//! danach mit dem echten Server ab.

mod common;

use std::{collections::BTreeSet, net::SocketAddr, time::Duration};

use common::{ALEX, Device, KIM, Server, case, eventually, now, title};
use ep_core::{
    AccountName, Action, ChatTarget, DevicePass, Entry, Field, Id, JoinState, ObjectRef,
    Permission, TempServerPc, Value,
};
use ep_discovery::{Errand, Host, Identity, JoinDesk, join};
use ep_store::Snapshot;
use ep_sync::{
    SecretKey, SignedPass,
    client::{
        device_key,
        lan::{BridgeTalk, Lan, LanStatus},
    },
    lan::Taken,
};
use tokio::{
    sync::{mpsc, watch},
    task::JoinSet,
};

const EDIT: &[Permission] = &[Permission::ReadProjects, Permission::EditProjects];

/// Ein PC, der einspringt. Fällt er weg, enden alle Verbindungen.
struct Pc {
    address: SocketAddr,
    desk: JoinDesk,
    pc: TempServerPc,
    main_server: SecretKey,
    _tasks: JoinSet<()>,
}

impl Pc {
    /// `main_server` stellt die Ausweise aus, muss aber nicht mehr laufen.
    async fn start(device: &Device, main_server: SecretKey) -> Self {
        let key = device_key(&device.store).await.unwrap();
        let pc = TempServerPc {
            key: key.public().into(),
            projects: BTreeSet::from([case(0).project]),
        };
        let desk = JoinDesk::new();
        let host = Host::bind(
            "127.0.0.1:0".parse().unwrap(),
            &Identity::from_secret_key(&key).unwrap(),
            &[main_server.public()],
            desk.clone(),
        )
        .await
        .unwrap();
        let address = host.local_addr().unwrap();
        let (sender, mut guests) = mpsc::channel(8);
        let lan = Lan {
            store: device.store.clone(),
            key,
            pc: pc.clone(),
            direct: None,
            files: None,
            has_libraries: true,
        };
        let mut tasks = JoinSet::new();
        tasks.spawn(host.run(now, sender));
        tasks.spawn(async move {
            let mut sessions = JoinSet::new();
            while let Some(guest) = guests.recv().await {
                let lan = lan.clone();
                sessions.spawn(async move {
                    let revision = watch::Sender::new(0);
                    lan.serve(guest.stream, &guest.pass, &revision, BridgeTalk::none())
                        .await;
                });
            }
        });
        Self {
            address,
            desk,
            pc,
            main_server,
            _tasks: tasks,
        }
    }

    /// Verbindet ein Gerät, das der lokale Admin annimmt.
    async fn admit(&self, device: &Device, permissions: &[Permission]) -> Guest {
        let key = device_key(&device.store).await.unwrap();
        let pass = DevicePass {
            device: key.public().into(),
            account: device.person,
            name: AccountName::new("Alex").unwrap(),
            is_admin: device.person == KIM,
            permissions: permissions.iter().copied().collect(),
            in_projects: [].into(),
            downloads_everywhere: false,
            issued_at: now(),
            valid_until: ep_core::WallTime::from_unix_millis(u64::MAX),
            temp_server: Some(self.pc.clone()),
        };
        let pass = SignedPass::sign(&pass, &self.main_server);
        let (address, main_server) = (self.address, self.main_server.public());
        let lan = Lan {
            store: device.store.clone(),
            key: key.clone(),
            pc: self.pc.clone(),
            direct: None,
            files: None,
            has_libraries: true,
        };
        let account = device.person;
        let status = watch::Sender::new(LanStatus::default());
        let receiver = status.subscribe();
        let mut task = JoinSet::new();
        let id = key.public().id();
        task.spawn(async move {
            let stream = join(
                address,
                &key,
                &pass,
                &[main_server],
                now(),
                Errand::Sync { ask: true },
                || (),
            )
            .await
            .unwrap()
            .stream;
            lan.follow(stream, account, &status, BridgeTalk::none())
                .await;
        });
        eventually("die Anfrage ist da", async || {
            let is_open = self
                .desk
                .devices()
                .iter()
                .any(|known| known.device == id && known.state == JoinState::Requested);
            is_open.then_some(())
        })
        .await;
        self.desk.accept(id).unwrap();
        Guest {
            status: receiver,
            task,
        }
    }
}

struct Guest {
    status: watch::Receiver<LanStatus>,
    task: JoinSet<()>,
}

impl Guest {
    async fn answer(&self, entry: &Entry) -> Taken {
        let Entry::Change(change) = entry else {
            panic!("keine Änderung");
        };
        let mut status = self.status.clone();
        let answered = status.wait_for(|status| status.answers.contains_key(&change.id));
        let status = tokio::time::timeout(common::PATIENCE, answered)
            .await
            .unwrap()
            .unwrap();
        status.answers[&change.id]
    }
}

async fn server_key(server: &Server) -> SecretKey {
    device_key(&server.store).await.unwrap()
}

/// Wartet, bis alle Geräte dieselben Änderungen kennen.
async fn same_changes(devices: &[&Device], count: usize) {
    eventually("alle kennen dasselbe", async || {
        let mut expected = None;
        for device in devices {
            let history = device.store.load().await.unwrap();
            let ids: BTreeSet<Id> = history.iter().map(|(change, _)| change.id).collect();
            if ids.len() != count || *expected.get_or_insert_with(|| ids.clone()) != ids {
                return None;
            }
        }
        Some(())
    })
    .await;
}

/// Wartet, bis alle denselben Stand wie der Server haben und nichts mehr wartet.
async fn converge(server: &Server, devices: &[&Device]) -> Snapshot {
    eventually("alle haben den Stand des Servers", async || {
        let expected = server.store.snapshot().await.unwrap();
        for device in devices {
            let is_done = device.waiting().await.is_empty()
                && device.store.snapshot().await.unwrap() == expected;
            if !is_done {
                return None;
            }
        }
        Some(expected)
    })
    .await
}

async fn shown_title(device: &Device, object: ObjectRef) -> String {
    title(&device.store.snapshot().await.unwrap(), object)
}

#[tokio::test]
async fn three_devices_work_on_without_the_main_server_and_nothing_is_lost() {
    let mut server = Server::start(EDIT).await;
    let main_key = server_key(&server).await;
    let mut pc_device = Device::new(&server, KIM).await;
    let mut one = Device::new(&server, ALEX).await;
    let mut two = Device::new(&server, ALEX).await;
    one.write(case(1), "title", "vorher").await;
    for device in [&mut pc_device, &mut one, &mut two] {
        device.connect(&server.address()).await;
    }
    converge(&server, &[&pc_device, &one, &two]).await;

    // Der PC verpasst noch etwas, das der Server schon bestätigt hat.
    pc_device.disconnect();
    two.disconnect();
    one.write(case(2), "title", "spät bestätigt").await;
    converge(&server, &[&one]).await;
    one.disconnect();
    server.stop().await;

    let pc = Pc::start(&pc_device, main_key).await;
    let first = one.write(case(1), "title", "ohne Verbindung").await;
    let guest_one = pc.admit(&one, EDIT).await;
    let guest_two = pc.admit(&two, EDIT).await;
    same_changes(&[&pc_device, &one, &two], 3).await;
    assert_eq!(guest_one.answer(&first).await, Taken::Saved);

    // Ab jetzt geht alles live hin und her, auch vom PC selbst.
    let second = two.write(case(1), "title", "von zwei").await;
    let third = pc_device.write(case(3), "title", "vom PC").await;
    same_changes(&[&pc_device, &one, &two], 5).await;
    assert_eq!(guest_two.answer(&second).await, Taken::Saved);
    assert_eq!(shown_title(&one, case(1)).await, "von zwei");
    assert_eq!(shown_title(&two, case(3)).await, "vom PC");

    // Vorläufig heißt: Eigenes bleibt im Postausgang, Fremdes kommt nicht hinein.
    assert_eq!(one.waiting().await, [first]);
    assert_eq!(two.waiting().await, [second]);
    assert_eq!(pc_device.waiting().await, [third]);

    // Der PC fällt mitten im Betrieb aus. Alle arbeiten weiter.
    drop(pc);
    for mut guest in [guest_one, guest_two] {
        let ended = tokio::time::timeout(common::PATIENCE, guest.task.join_next());
        ended.await.unwrap().unwrap().unwrap();
    }
    one.write(case(4), "title", "nach dem Ausfall").await;

    server.restart().await;
    // Zuerst kommt ein Gerät, das von den anderen nur Unbestätigtes hat.
    two.connect(&server.address()).await;
    two.online().await;
    one.connect(&server.address()).await;
    pc_device.connect(&server.address()).await;
    let state = converge(&server, &[&pc_device, &one, &two]).await;
    assert_eq!(state.history.iter().count(), 6);
    assert_eq!(state.unconfirmed, BTreeSet::new());
    assert_eq!(title(&state, case(1)), "von zwei");
    assert_eq!(title(&state, case(2)), "spät bestätigt");
    assert_eq!(title(&state, case(4)), "nach dem Ausfall");
}

#[tokio::test]
async fn reconnecting_continues_where_it_stopped() {
    let server = Server::start(EDIT).await;
    let pc_device = Device::new(&server, KIM).await;
    let mut one = Device::new(&server, ALEX).await;
    let two = Device::new(&server, ALEX).await;
    // Erst beim Verbinden lernen alle den Schlüssel des Hauptservers.
    one.connect(&server.address()).await;
    one.online().await;
    one.disconnect();

    let pc = Pc::start(&pc_device, server_key(&server).await).await;
    let guest_one = pc.admit(&one, EDIT).await;
    let guest_two = pc.admit(&two, EDIT).await;
    one.write(case(1), "title", "eins").await;
    same_changes(&[&pc_device, &one, &two], 1).await;

    pc.desk.kick_all();
    for mut guest in [guest_one, guest_two] {
        let ended = tokio::time::timeout(common::PATIENCE, guest.task.join_next());
        ended.await.unwrap().unwrap().unwrap();
    }
    one.write(case(2), "title", "getrennt").await;
    pc_device.write(case(3), "title", "am PC").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(two.store.load().await.unwrap().iter().count(), 1);

    let _one = pc.admit(&one, EDIT).await;
    let _two = pc.admit(&two, EDIT).await;
    same_changes(&[&pc_device, &one, &two], 3).await;
}

#[tokio::test]
async fn files_messages_and_other_projects_stay_on_the_device() {
    let server = Server::start(EDIT).await;
    let pc_device = Device::new(&server, KIM).await;
    let one = Device::new(&server, ALEX).await;
    let two = Device::new(&server, ALEX).await;
    let set = |field: &str| Action::Set {
        field: Field::new(field),
        value: Value::Text("geheim".to_owned()),
    };
    // Für alle drei Geräte gilt dasselbe, auch für den PC.
    for (device, number) in [(&one, 100), (&pc_device, 200)] {
        let file = case(number);
        device.change(file, set("file.name")).await;
        // Hier steht nicht mehr dabei, dass es um eine Datei geht.
        device.change(file, Action::Delete).await;
        let other_project = ObjectRef {
            project: Id::from_u128(11),
            object: Id::from_u128(number),
        };
        device.change(other_project, set("title")).await;
        let message = ep_core::ChatMessage::object(Id::from_u128(number + 1));
        let text =
            ep_core::ChatMessage::create(ChatTarget::Person(KIM), "nur für Kim", &[]).unwrap();
        device.change(message, text).await;
    }

    let pc = Pc::start(&pc_device, server_key(&server).await).await;
    let _one = pc.admit(&one, EDIT).await;
    let _two = pc.admit(&two, EDIT).await;
    one.write(case(1), "title", "für alle").await;
    pc_device.write(case(2), "title", "auch für alle").await;
    same_changes(&[&two], 2).await;
    // Je vier eigene und die beiden gemeinsamen.
    same_changes(&[&one], 6).await;
    same_changes(&[&pc_device], 6).await;
}

#[tokio::test]
async fn changes_without_the_permission_reach_nobody() {
    let server = Server::start(&[]).await;
    let pc_device = Device::new(&server, KIM).await;
    let one = Device::new(&server, ALEX).await;
    let two = Device::new(&server, ALEX).await;
    let pc = Pc::start(&pc_device, server_key(&server).await).await;
    let guest_one = pc.admit(&one, &[Permission::EditMaterial]).await;
    let _two = pc.admit(&two, EDIT).await;

    let denied = one.write(case(1), "title", "ohne Recht").await;
    assert_eq!(guest_one.answer(&denied).await, Taken::MissingPermission);
    two.write(case(2), "title", "mit Recht").await;
    same_changes(&[&pc_device, &two], 1).await;
    // Verloren ist sie nicht. Endgültig entscheidet der Hauptserver.
    assert_eq!(one.waiting().await, [denied]);
}
