//! Prüft mit echtem Server und echten Geräten, dass Material aus Projekten ohne
//! Leserecht mitzählt und was man dabei über sie erfährt.

mod common;

use common::{ALEX, Device, KIM, Mode, Proxy, Server, eventually, http};
use ep_core::{
    Action, Day, Field, HiddenBooking, Id, Inventory, ObjectRef, PackingEntry, Period, Permission,
    Project, ProjectDraft, StockDraft, StockItem, Value,
};
use serde_json::{Value as Json, json};

const GALA: Id = Id::from_u128(10);
const FAIR: Id = Id::from_u128(11);
const LAMP: Id = Id::from_u128(20);
const ENTRY: Id = Id::from_u128(30);
const READ: &[Permission] = &[Permission::ReadProjects, Permission::ReadMaterial];

/// So rechnet die Oberfläche auf diesem Gerät.
async fn inventory(device: &Device) -> Inventory {
    let state = device.store.snapshot().await.unwrap();
    Inventory::from_history(&state.history).with_hidden(&state.hidden_bookings)
}

/// Was für die Messe noch frei ist und was dort fehlt.
async fn numbers(device: &Device) -> Option<(u64, u64)> {
    let inventory = inventory(device).await;
    let free = inventory.availability(FAIR, LAMP)?.free();
    let missing = inventory.shortage(FAIR, LAMP).map(|one| one.missing);
    Some((free, missing.unwrap_or(0)))
}

/// Wartet, bis beide Geräte genau das anzeigen.
async fn both_show(kim: &Device, alex: &Device, free: u64, missing: u64) {
    for device in [kim, alex] {
        eventually(&format!("{free} frei und {missing} zu wenig"), async || {
            (numbers(device).await == Some((free, missing))).then_some(())
        })
        .await;
    }
}

async fn on(device: &Device, object: ObjectRef, actions: Vec<Action>) {
    for action in actions {
        device.change(object, action).await;
    }
}

async fn plan(device: &Device, project: Id, quantity: u32, entry: Id) {
    let history = device.store.load().await.unwrap();
    for (object, action) in PackingEntry::plan(&history, project, LAMP, quantity, entry) {
        device.change(object, action).await;
    }
}

/// Zehn Lampen. Die Gala braucht acht davon, die Messe überschneidet sich mit ihr.
async fn with_projects(server: &Server) -> Device {
    let mut kim = Device::new(server, KIM).await;
    kim.connect(&server.address()).await;
    let lamp = StockDraft {
        title: "Lampe".to_owned(),
        quantity: Some(10),
        ..StockDraft::default()
    };
    on(
        &kim,
        StockItem::object(LAMP),
        lamp.check().unwrap().create(),
    )
    .await;
    for (id, name, first, last) in [(GALA, "Geheime Gala", 5, 7), (FAIR, "Messe", 7, 9)] {
        let draft = ProjectDraft {
            name: name.to_owned(),
            location: "Halle 1".to_owned(),
            first: Some(Day::from_days_since_1970(first)),
            last: Some(Day::from_days_since_1970(last)),
            ..ProjectDraft::default()
        };
        on(&kim, Project::object(id), draft.check().unwrap().create()).await;
    }
    plan(&kim, GALA, 8, ENTRY).await;
    eventually("alles ist bestätigt", async || {
        kim.waiting().await.is_empty().then_some(())
    })
    .await;
    kim
}

async fn may_read_gala(server: &Server, enabled: bool) {
    let path = format!("/api/projects/{GALA}/access/people/{ALEX}/permission");
    let body = json!({ "permission": Permission::ReadProjects.code(), "enabled": enabled });
    let cookie = server.cookie(KIM).await;
    let answer = http(server.socket_address(), "PUT", &path, &cookie, &body).await;
    assert_eq!(answer.status, 204, "{}", answer.body);
}

async fn hidden(device: &Device) -> Vec<HiddenBooking> {
    device.store.snapshot().await.unwrap().hidden_bookings
}

fn need(first: i32, last: i32, quantity: u32) -> HiddenBooking {
    let day = Day::from_days_since_1970;
    HiddenBooking {
        material: LAMP,
        period: Period::new(day(first), day(last)).ok(),
        quantity,
    }
}

#[tokio::test]
async fn numbers_are_the_same_with_and_without_reading_the_other_project() {
    let server = Server::start(READ).await;
    let kim = with_projects(&server).await;
    may_read_gala(&server, false).await;
    let mut alex = Device::new(&server, ALEX).await;
    alex.connect(&server.address()).await;
    both_show(&kim, &alex, 2, 0).await;
    assert_eq!(hidden(&alex).await, [need(5, 7, 8)]);
    assert_eq!(hidden(&kim).await, []);
    // Von der Gala selbst weiß das Gerät nichts.
    let state = alex.store.snapshot().await.unwrap();
    assert!(Project::find(&state.history, GALA).is_none());
    let entry = ObjectRef {
        project: GALA,
        object: ENTRY,
    };
    assert!(PackingEntry::find(&state.history, entry).is_none());

    plan(&kim, FAIR, 5, Id::from_u128(31)).await;
    both_show(&kim, &alex, 0, 3).await;

    // Ändert sich die Gala, stimmt es danach wieder.
    let entry = ObjectRef {
        project: GALA,
        object: ENTRY,
    };
    let history = kim.store.load().await.unwrap();
    let planned = PackingEntry::find(&history, entry).unwrap();
    on(&kim, entry, planned.set_quantity(6)).await;
    both_show(&kim, &alex, 0, 1).await;
    let without_period = Action::Set {
        field: Field::new("period"),
        value: Value::Empty,
    };
    let history = kim.store.load().await.unwrap();
    let before = Project::find(&history, GALA).unwrap();
    on(&kim, Project::object(GALA), vec![without_period]).await;
    both_show(&kim, &alex, 5, 0).await;
    assert_eq!(inventory(&alex).await.without_period(LAMP).len(), 1);
    let again = ProjectDraft::from(&before).check().unwrap();
    let history = kim.store.load().await.unwrap();
    let now = Project::find(&history, GALA).unwrap();
    let update = again.update(&now, Some(&now)).unwrap();
    on(&kim, Project::object(GALA), update).await;
    both_show(&kim, &alex, 0, 1).await;
    on(&kim, Project::object(GALA), vec![Action::Delete]).await;
    both_show(&kim, &alex, 5, 0).await;
    assert_eq!(hidden(&alex).await, []);
}

#[tokio::test]
async fn changed_rights_count_material_neither_twice_nor_not_at_all() {
    let server = Server::start(READ).await;
    let kim = with_projects(&server).await;
    let mut alex = Device::new(&server, ALEX).await;
    alex.connect(&server.address()).await;
    both_show(&kim, &alex, 2, 0).await;
    for _ in 0..2 {
        may_read_gala(&server, false).await;
        eventually("die Gala ist weg", async || {
            let history = alex.store.load().await.unwrap();
            Project::find(&history, GALA).is_none().then_some(())
        })
        .await;
        // Auch direkt danach sieht das Material nie frei aus.
        assert_eq!(numbers(&alex).await, Some((2, 0)));
        assert_eq!(hidden(&alex).await, [need(5, 7, 8)]);

        may_read_gala(&server, true).await;
        eventually("die Gala ist wieder da", async || {
            hidden(&alex).await.is_empty().then_some(())
        })
        .await;
        assert_eq!(numbers(&alex).await, Some((2, 0)));
    }
}

#[tokio::test]
async fn without_reading_material_nothing_arrives_or_stays() {
    let server = Server::start(&[Permission::ReadProjects]).await;
    let _kim = with_projects(&server).await;
    may_read_gala(&server, false).await;
    let mut alex = Device::new(&server, ALEX).await;
    alex.connect(&server.address()).await;
    let knows_fair = async || {
        let history = alex.store.load().await.unwrap();
        Project::find(&history, FAIR).map(|_| ())
    };
    eventually("Alex kennt die Messe", knows_fair).await;
    assert_eq!(hidden(&alex).await, []);

    server.allow(READ).await;
    let count = async |number: usize| {
        eventually(&format!("{number} verborgene Buchungen"), async || {
            (hidden(&alex).await.len() == number).then_some(())
        })
        .await;
    };
    count(1).await;
    server.allow(&[Permission::ReadProjects]).await;
    count(0).await;
}

#[tokio::test]
async fn last_known_numbers_stay_while_the_server_is_out_of_reach() {
    let server = Server::start(READ).await;
    let kim = with_projects(&server).await;
    may_read_gala(&server, false).await;
    let proxy = Proxy::start(&server).await;
    let mut alex = Device::new(&server, ALEX).await;
    alex.connect(&proxy.address()).await;
    both_show(&kim, &alex, 2, 0).await;

    proxy.set(Mode::Down);
    alex.offline().await;
    on(&kim, Project::object(GALA), vec![Action::Delete]).await;
    eventually("die Gala ist gelöscht", async || {
        (numbers(&kim).await == Some((10, 0))).then_some(())
    })
    .await;
    assert_eq!(numbers(&alex).await, Some((2, 0)));

    proxy.set(Mode::Open);
    alex.wake();
    both_show(&kim, &alex, 10, 0).await;
}

/// Auch wer in der Gala schreiben, aber nicht lesen darf, zählt sie nur einmal.
#[tokio::test]
async fn own_blind_entries_count_once() {
    let server = Server::start(READ).await;
    let kim = with_projects(&server).await;
    may_read_gala(&server, false).await;
    let path = format!("/api/projects/{GALA}/access/people/{ALEX}/permission");
    let body = json!({ "permission": Permission::EditProjects.code(), "enabled": true });
    let cookie = server.cookie(KIM).await;
    let answer = http(server.socket_address(), "PUT", &path, &cookie, &body).await;
    assert_eq!((answer.status, answer.body), (204, Json::Null));
    let mut alex = Device::new(&server, ALEX).await;
    alex.connect(&server.address()).await;
    both_show(&kim, &alex, 2, 0).await;
    plan(&alex, GALA, 1, Id::from_u128(32)).await;
    both_show(&kim, &alex, 1, 0).await;
    assert_eq!(hidden(&alex).await, [need(5, 7, 9)]);
}
