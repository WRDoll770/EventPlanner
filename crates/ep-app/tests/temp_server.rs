//! Drei Apps arbeiten ohne Hauptserver über den festgelegten PC weiter und kehren
//! danach zurück. Nur das Suchen im Netz ist nachgestellt.

#[path = "common/bridge.rs"]
mod bridge;
mod common;
#[path = "common/lan_stock.rs"]
mod lan_stock;
#[path = "common/uplink.rs"]
mod uplink;

use std::{
    net::{Ipv4Addr, SocketAddr},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::Duration,
};

use common::{TestServer, browse_through, start_provider_behind};
use ep_app::{AppError, Backend, LocalNetwork, OwnNetwork, WebFile, WebFiles};
use ep_core::{
    Action, ChatMessage, ChatTarget, Field, Id, JoinState, ObjectRef, Permission, PermissionSet,
    Person, Project, StockDraft, StockItem, StockUnit, SwitchTimes, UnitDraft, Value, WallTime,
    WikiDraft, WikiPage,
};
use ep_discovery::{Identity, KeyServer, SearchError};
use ep_json::{
    Account, DeviceDecision, LanAnswer, LanProjects, LanState, LanWebsite, Link, Overview, Place,
    ServerAnswer, ServerRequest, Snapshot, TempServerState, WriteRequest, decode, decode_decision,
};
use ep_store::Store;
use ep_sync::client::Way;
use ep_web_policy::{Servers, content_security_policy};
use serde_json::{Value as Json, json};
use tempfile::TempDir;
use tokio::{runtime::Runtime, task::JoinSet};
use uplink::Uplink;

const PASSWORD: &str = "nur für Tests erfunden";
const GALA: Id = Id::from_u128(10);
const FAIR: Id = Id::from_u128(12);
/// Großzügig, weil Rechner in der Prüfung langsam sein können.
const PATIENCE: Duration = Duration::from_secs(60);
const TIMES: SwitchTimes = SwitchTimes {
    to_other: Duration::from_millis(200),
    back: Duration::from_millis(1_500),
    to_temporary: Duration::from_millis(500),
};

type Announced = Arc<Mutex<Vec<(Id, SocketAddr)>>>;

/// Ein lokales Netz, in dem jede Meldung sofort ankommt. Ins Internet kommt jede App
/// für sich.
#[derive(Clone, Default)]
struct Cable(Announced, Uplink);

impl Cable {
    /// Die Meldungen der PCs. Suchende stehen auch im Netz, aber mit dem Port 9, hinter
    /// dem nichts ist. Wann sie kommen und gehen, hängt vom Tempo des Rechners ab.
    fn pcs(&self) -> Vec<(Id, SocketAddr)> {
        let announced = self.0.lock().unwrap();
        let pcs = announced.iter().filter(|(_, address)| address.port() != 9);
        pcs.copied().collect()
    }
}

struct Announcement(Announced, (Id, SocketAddr));

impl Drop for Announcement {
    fn drop(&mut self) {
        let mut announced = self.0.lock().unwrap();
        // Mehrere Suchende melden sich mit demselben Port. Nur eine Meldung endet hier.
        let own = announced.iter().position(|known| *known == self.1);
        announced.remove(own.unwrap());
    }
}

impl LocalNetwork for Cable {
    fn announce(&self, device: Id, port: u16) -> Result<Box<dyn Send>, SearchError> {
        let address = (Ipv4Addr::LOCALHOST, port).into();
        self.0.lock().unwrap().push((device, address));
        Ok(Box::new(Announcement(
            Arc::clone(&self.0),
            (device, address),
        )))
    }

    fn find(&self, device: Id) -> Result<Vec<SocketAddr>, SearchError> {
        let announced = self.0.lock().unwrap();
        let matching = announced.iter().filter(|(id, _)| *id == device);
        Ok(matching.map(|(_, address)| *address).collect())
    }

    fn own_networks(&self) -> Vec<OwnNetwork> {
        vec![OwnNetwork {
            name: "Test".to_owned(),
            address: Ipv4Addr::LOCALHOST,
        }]
    }

    fn way(&self) -> Arc<dyn Way> {
        Arc::new(self.1.clone())
    }
}

struct App {
    backend: Backend,
    account: Option<Id>,
    folder: TempDir,
    cable: Cable,
    times: SwitchTimes,
}

async fn open(folder: &TempDir, cable: &Cable, times: SwitchTimes) -> Backend {
    open_with_reserve(folder, cable, times, 0).await
}

/// `disk_reserve` Bytes müssen auf der Festplatte frei bleiben.
async fn open_with_reserve(
    folder: &TempDir,
    cable: &Cable,
    times: SwitchTimes,
    disk_reserve: u64,
) -> Backend {
    // Fehlt eine Datei, kommt wie in der echten App die Startseite.
    let website = WebFiles::new(|path| {
        let (content, kind) = match path {
            "style.css" => ("b {}", "text/css"),
            _ => (
                "<html><head><script>start()</script></head></html>",
                "text/html",
            ),
        };
        Some(WebFile {
            content: content.into(),
            media_type: kind.to_owned(),
        })
    });
    let network = Arc::new(cable.clone());
    Backend::open_with(folder.path(), website, network, times, disk_reserve)
        .await
        .unwrap()
}

impl App {
    async fn new(server: &str, cable: &Cable, times: SwitchTimes) -> Self {
        let folder = TempDir::new().unwrap();
        let cable = Cable(Arc::clone(&cable.0), Uplink::default());
        let backend = open(&folder, &cable, times).await;
        backend.connect(Some(server)).await.unwrap();
        Self {
            backend,
            account: None,
            folder,
            cable,
            times,
        }
    }

    async fn restart(self) -> Self {
        drop(self.backend);
        Self {
            backend: open(&self.folder, &self.cable, self.times).await,
            ..self
        }
    }

    async fn send(&self, method: &str, path: &str, body: Json) -> ServerAnswer {
        let request = ServerRequest {
            method: method.to_owned(),
            path: path.to_owned(),
            body: Some(body.to_string()),
        };
        let answer = self.backend.request(request).await.unwrap();
        assert!(matches!(answer.status, 200..=204), "{answer:?}");
        answer
    }

    async fn sign_in(mut self, name: &str) -> Self {
        let body = json!({ "name": name, "password": PASSWORD });
        self.send("POST", "api/session", body).await;
        let Place::SignedIn { id, .. } = self.backend.overview(0).await.place else {
            panic!("nicht angemeldet");
        };
        self.account = Some(id.parse().unwrap());
        self
    }

    async fn state(&self) -> Snapshot {
        let answer = self.backend.load(self.account).await.unwrap();
        let account = Account {
            id: self.account,
            may_resolve: answer.may_resolve,
            ..Account::default()
        };
        let changes = answer.entries.iter().map(|text| decode(text).unwrap());
        let decisions = answer.decisions.iter();
        let decisions = decisions.map(|text| decode_decision(text).unwrap());
        Snapshot::new(account, changes, decisions)
    }

    async fn name_project(&self, project: Id, name: &str) {
        self.name_projects([(project, name.to_owned())]).await;
    }

    /// Speichert alle Namen auf einmal.
    async fn name_projects(&self, projects: impl IntoIterator<Item = (Id, String)>) {
        let projects = projects.into_iter();
        let actions = projects.map(|(project, name)| {
            let action = Action::Set {
                field: Field::new("name"),
                value: Value::Text(name),
            };
            (Project::object(project), action)
        });
        self.write(actions.collect()).await;
    }

    async fn write(&self, actions: Vec<(ObjectRef, Action)>) {
        loop {
            let request = WriteRequest::new(&self.state().await, &actions);
            let answer = self.backend.write(self.account, request).await.unwrap();
            if answer.done {
                return;
            }
        }
    }

    async fn say(&self, id: u128, target: ChatTarget) {
        let message = ChatMessage::create(target, &format!("Nachricht {id}"), &[]).unwrap();
        let object = ChatMessage::object(Id::from_u128(id));
        self.write(vec![(object, message)]).await;
    }

    async fn messages(&self) -> Vec<u128> {
        let messages = ChatMessage::all(&self.state().await.current).into_iter();
        messages.map(|message| message.id.as_u128()).collect()
    }

    /// Legt Material, ein einzelnes Gerät davon oder eine Wiki-Seite an, je nach Objekt.
    async fn create(&self, object: ObjectRef, actions: Vec<Action>) {
        let actions = actions.into_iter().map(|action| (object, action));
        self.write(actions.collect()).await;
    }

    async fn create_material(&self, id: Id, title: &str) {
        let draft = StockDraft {
            title: title.to_owned(),
            quantity: Some(4),
            ..StockDraft::default()
        };
        let actions = draft.check().unwrap().create();
        self.create(StockItem::object(id), actions).await;
    }

    async fn create_page(&self, id: Id, title: &str) {
        let draft = WikiDraft {
            title: title.to_owned(),
            text: "Zuerst das Licht".to_owned(),
        };
        let actions = draft.check().unwrap().create();
        self.create(WikiPage::object(id), actions).await;
    }

    /// Was hier von Material, einzelnen Geräten und Wiki zu sehen ist.
    async fn common(&self) -> Vec<String> {
        let state = self.state().await.current;
        let material = StockItem::all(&state).into_iter().map(|item| item.title);
        let units = StockUnit::all(&state).into_iter();
        let pages = WikiPage::all(&state).into_iter().map(|page| page.title);
        let units = units.map(|unit| unit.serial_number);
        material.chain(units).chain(pages).collect()
    }

    async fn until_common(&self, wanted: &[&str]) {
        self.until(&format!("{wanted:?}"), async |_| {
            self.common().await == wanted
        })
        .await;
    }

    /// Die Reihenfolge zählt hier nicht. Fest steht sie nur zwischen einer Nachricht und
    /// der Antwort darauf. Wer eine andere nicht kennt, kann eine frühere Zeit eintragen,
    /// denn die Uhr geht um die Laufzeit der Antwort des Servers nach.
    async fn until_messages(&self, wanted: &[u128]) {
        self.until(&format!("Nachrichten {wanted:?}"), async |_| {
            let mut messages = self.messages().await;
            messages.sort_unstable();
            messages == wanted
        })
        .await;
    }

    /// Wartet wie die Oberfläche auf Neues, bis `check` stimmt.
    async fn until(&self, what: &str, check: impl AsyncFn(&Overview) -> bool) {
        let waiting = async {
            let mut seen = 0;
            loop {
                let overview = self.backend.overview(seen).await;
                if check(&overview).await {
                    return;
                }
                seen = overview.version;
            }
        };
        let result = tokio::time::timeout(PATIENCE, waiting).await;
        let status = self.backend.temp_server().await;
        let messages = self.messages().await;
        assert!(
            result.is_ok(),
            "Zu lange gewartet: {what}, da ist {messages:?}, {status:?}"
        );
    }

    async fn names(&self) -> Vec<String> {
        let projects = Project::all(&self.state().await.current).into_iter();
        projects.map(|project| project.name).collect()
    }

    async fn until_names(&self, wanted: &[&str]) {
        self.until(&format!("{wanted:?}"), async |_| {
            self.names().await == wanted
        })
        .await;
    }

    async fn until_nothing_waits(&self) {
        let is_empty = async |_: &Overview| self.state().await.waiting.is_empty();
        self.until("alles übertragen", is_empty).await;
    }

    async fn status(&self) -> TempServerState {
        // Diesen Weg nimmt auch die Oberfläche.
        let Place::SignedIn { temp_server, .. } = self.backend.overview(0).await.place else {
            panic!("nicht angemeldet");
        };
        temp_server.state
    }

    async fn until_status(&self, wanted: TempServerState) {
        self.until(&format!("{wanted:?}"), async |_| {
            self.status().await == wanted
        })
        .await;
    }

    /// Wartet auf die Verbindung mit dem Hauptserver.
    async fn until_online(&self) {
        let is_online = async |overview: &Overview| match &overview.place {
            Place::SignedIn { link, .. } => *link == Link::Online,
            _ => false,
        };
        self.until("verbunden", is_online).await;
    }

    async fn until_refused(&self) {
        let is_refused =
            async |_: &Overview| matches!(self.status().await, TempServerState::Refused(_));
        self.until("abgelehnt", is_refused).await;
    }

    /// Lässt am PC das Gerät von `guest` herein, sobald seine Anfrage da ist.
    async fn accept(&self, guest: &Self) {
        self.until_requested(guest).await;
        let device = self.device_of(guest).await.unwrap().0;
        self.backend
            .decide_device(device, DeviceDecision::Accept)
            .await
            .unwrap();
        guest.until_status(TempServerState::Connected).await;
    }

    async fn until_requested(&self, guest: &Self) {
        let has_asked = async |_: &Overview| {
            let known = self.device_of(guest).await;
            known.is_some_and(|(_, state)| state == JoinState::Requested)
        };
        self.until("Anfrage", has_asked).await;
    }

    async fn device_of(&self, guest: &Self) -> Option<(Id, JoinState)> {
        let devices = self.backend.temp_server().await.unwrap().devices;
        let mut devices = devices.into_iter();
        let known = devices.find(|known| Some(known.account) == guest.account);
        known.map(|known| (known.device, known.state))
    }

    async fn until_pass_names_a_pc(&self) {
        self.until_pass(|pass| pass["temp_server"].is_object())
            .await;
    }

    /// Der Schlüssel dieses Geräts, wie er im Ausweis steht.
    async fn device_key(&self) -> Json {
        let key = Mutex::new(Json::Null);
        self.until_pass(|pass| {
            *key.lock().unwrap() = pass["device"].clone();
            true
        })
        .await;
        key.into_inner().unwrap()
    }

    /// Der Speicher unter der App, mit allem, was die Oberfläche nicht zeigt.
    async fn store(&self) -> Store {
        let file = format!("event-planner-{}.db", self.account.unwrap());
        Store::open(self.folder.path().join(file)).await.unwrap()
    }

    /// Wartet, bis die Schlüsselliste so viele Geräte nennt, die etwas öffnen können.
    async fn until_reachable(&self, wanted: usize) {
        let store = self.store().await;
        let waiting = async {
            loop {
                if let Some((content, _)) = store.message_key_list().await.unwrap() {
                    let list: Json = serde_json::from_str(&content).unwrap();
                    let devices = list["devices"].as_array().unwrap().iter();
                    if devices.filter(|one| one["sealing"].is_object()).count() == wanted {
                        return;
                    }
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        let result = tokio::time::timeout(PATIENCE, waiting).await;
        store.close().await;
        assert!(result.is_ok(), "Die passende Schlüsselliste kommt nicht");
    }

    async fn until_pass(&self, fits: impl Fn(&Json) -> bool) {
        let store = self.store().await;
        let waiting = async {
            loop {
                if let Some((content, _)) = store.device_pass().await.unwrap()
                    && fits(&serde_json::from_str(&content).unwrap())
                {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        let result = tokio::time::timeout(PATIENCE, waiting).await;
        store.close().await;
        assert!(result.is_ok(), "Der passende Ausweis kommt nicht");
    }
}

/// Legt das Gerät einer Person als PC für die Gala fest.
async fn choose_pc(kim: &App, owner: &str) {
    // Der PC meldet sich beim Hauptserver kurz nach dem ersten Verbinden.
    let chosen = async {
        loop {
            let answer = kim.send("GET", "api/temp-server", Json::Null).await;
            let overview: Json = serde_json::from_str(&answer.body.unwrap()).unwrap();
            let devices = overview["devices"].as_array().unwrap();
            if let Some(own) = devices.iter().find(|device| device["name"] == owner) {
                return own["id"].clone();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    let device = tokio::time::timeout(PATIENCE, chosen).await.unwrap();
    let body = json!({ "device": device, "projects": [GALA.to_string()] });
    kim.send("PUT", "api/temp-server", body).await;
}

/// Kim gibt einer Person diese Rechte.
async fn grant(kim: &App, person: &App, permissions: &[&str]) {
    for permission in permissions {
        let body = json!({
            "account": person.account.unwrap().to_string(),
            "permission": permission,
            "enabled": true,
        });
        kim.send("PUT", "api/accounts/permission", body).await;
    }
}

/// Ein Hauptserver und drei Apps. Der PC gehört Kim und stellt nur die Gala bereit.
struct Team {
    server: Option<TestServer>,
    data: TempDir,
    pc: App,
    alex: App,
    zoe: App,
}

impl Team {
    async fn new(times: SwitchTimes) -> Self {
        Self::behind(times, str::to_owned).await
    }

    /// `front` liefert zur Adresse des Hauptservers die, unter der ihn alle erreichen.
    async fn behind(times: SwitchTimes, front: impl FnOnce(&str) -> String) -> Self {
        let data = TempDir::new().unwrap();
        let cable = Cable::default();
        let server = TestServer::start(data.path(), None).await;
        let address = front(&server.address);
        let kim = App::new(&address, &cable, times).await;
        let body = json!({ "code": server.code, "name": "Kim", "password": PASSWORD });
        kim.send("POST", "api/setup", body).await;
        let pc = kim.sign_in("Kim").await;
        pc.name_project(GALA, "Gala").await;
        let mut guests = Vec::new();
        for name in ["Alex", "Zoe"] {
            let body = json!({ "name": name, "password": PASSWORD });
            pc.send("POST", "api/accounts", body).await;
            let guest = App::new(&address, &cable, times).await.sign_in(name).await;
            grant(&pc, &guest, &["read_projects", "edit_projects"]).await;
            guest.until_names(&["Gala"]).await;
            guests.push(guest);
        }

        choose_pc(&pc, "Kim").await;
        // Beim nächsten Verbinden kommt der neue Ausweis sofort.
        let zoe = guests.pop().unwrap().restart().await;
        let alex = guests.pop().unwrap().restart().await;
        // Ein langsamer PC springt beim Start kurz ein. Die anderen sollen dann schon
        // verbunden sein, sonst fragen sie gleich bei ihm an.
        for app in [&alex, &zoe] {
            app.until_online().await;
        }
        let pc = pc.restart().await;
        pc.until_online().await;
        for app in [&pc, &alex, &zoe] {
            app.until_pass_names_a_pc().await;
        }
        Self {
            server: Some(server),
            data,
            pc,
            alex,
            zoe,
        }
    }

    /// Schaltet den Hauptserver aus und liefert seine Adresse.
    async fn lose_server(&mut self) -> String {
        self.server.take().unwrap().stop().await
    }

    /// Macht statt Kim das Gerät von Alex zum PC und verbindet alle neu.
    async fn with_pc_of_alex(mut self) -> Self {
        choose_pc(&self.pc, "Alex").await;
        // Beim nächsten Verbinden kommt der neue Ausweis sofort.
        self.alex = self.alex.restart().await;
        self.alex
            .until_pass(|pass| pass["temp_server"]["key"] == pass["device"])
            .await;
        let key = self.alex.device_key().await;
        self.pc = self.pc.restart().await;
        self.zoe = self.zoe.restart().await;
        for guest in [&self.pc, &self.zoe] {
            guest
                .until_pass(|pass| pass["temp_server"]["key"] == key)
                .await;
            guest.until_online().await;
        }
        self
    }

    async fn return_server(&mut self, address: &str) {
        self.server = Some(TestServer::start(self.data.path(), Some(address)).await);
    }
}

/// Die Oberfläche fragt oft nach dem Zustand, während der Abgleich ihn gerade ändert.
/// Keiner von beiden darf dabei auf den anderen warten.
#[test]
fn overview_never_blocks_the_sync() {
    let (sender, finished) = mpsc::channel();
    // Hängt etwas, hängt die ganze Laufzeit. Darum wartet ein anderer Faden.
    thread::spawn(move || {
        let runtime = Runtime::new().unwrap();
        runtime.block_on(async {
            let team = Arc::new(Team::new(TIMES).await);
            let mut asking = JoinSet::new();
            for _ in 0..4 {
                let team = Arc::clone(&team);
                asking.spawn(async move {
                    loop {
                        team.pc.backend.overview(0).await;
                        tokio::task::yield_now().await;
                    }
                });
            }
            for number in 0..150 {
                let name = format!("Gala {number}");
                team.pc.name_project(GALA, &name).await;
            }
            team.pc.until_nothing_waits().await;
        });
        sender.send(()).unwrap();
    });
    finished.recv_timeout(2 * PATIENCE).unwrap();
}

#[tokio::test]
async fn team_works_on_through_the_pc_and_returns_to_the_main_server() {
    let mut team = Team::new(TIMES).await;
    // Auf einem langsamen Rechner ist er beim Start manchmal kurz eingesprungen.
    team.pc.until_status(TempServerState::Unused).await;
    team.pc.backend.check_may_restart().await.unwrap();
    let address = team.lose_server().await;
    team.pc.until_status(TempServerState::Hosting).await;
    // Ein Update startete die App neu und trennte alle anderen.
    let refused = team.pc.backend.check_may_restart().await;
    assert!(matches!(refused, Err(AppError::RestartWhileHosting)));
    team.alex.backend.check_may_restart().await.unwrap();
    team.pc.accept(&team.alex).await;
    team.pc.accept(&team.zoe).await;

    // Alle drei schreiben, und alle sehen es. Die Messe stellt der PC nicht bereit.
    let everyone = [&team.pc, &team.alex, &team.zoe];
    for (number, app) in everyone.iter().enumerate() {
        let name = format!("Gala {number}");
        app.name_project(GALA, &name).await;
        for app in everyone {
            app.until_names(&[&name]).await;
        }
    }
    team.alex.name_project(FAIR, "Messe").await;
    team.alex.until_names(&["Gala 2", "Messe"]).await;

    // Der PC fällt aus, und beide arbeiten allein weiter.
    let pc = team.pc.restart().await;
    team.zoe.name_project(GALA, "Gala nach dem Ausfall").await;
    team.pc = pc;

    team.return_server(&address).await;
    for app in [&team.pc, &team.alex, &team.zoe] {
        app.until_names(&["Gala nach dem Ausfall", "Messe"]).await;
        app.until_nothing_waits().await;
        app.until_status(TempServerState::Unused).await;
    }
    let count = async |app: &App| {
        let answer = app.backend.load(app.account).await.unwrap();
        answer.entries.len()
    };
    assert_eq!(count(&team.pc).await, 6);
    assert_eq!(count(&team.alex).await, 6);
    assert_eq!(count(&team.zoe).await, 6);
}

/// Der Chat der Gala geht über den PC. Alles andere im Chat bleibt auf dem Gerät.
#[tokio::test]
async fn project_chat_works_without_the_main_server() {
    let mut team = Team::new(TIMES).await;
    for guest in [&team.alex, &team.zoe] {
        let permissions = ["read_chat", "write_chat", "read_direct", "write_direct"];
        grant(&team.pc, guest, &permissions).await;
    }
    // Beim nächsten Verbinden kommt der neue Ausweis sofort.
    team.alex = team.alex.restart().await;
    team.zoe = team.zoe.restart().await;
    for guest in [&team.alex, &team.zoe] {
        guest
            .until_pass(|pass| {
                let here = pass["in_projects"][GALA.to_string()].as_array();
                here.is_some_and(|codes| codes.contains(&json!("write_chat")))
            })
            .await;
        guest.until_online().await;
    }
    team.pc = team.pc.restart().await;
    team.pc.until_online().await;
    for app in [&team.pc, &team.alex, &team.zoe] {
        app.until_reachable(3).await;
    }
    let gala = ChatTarget::Project(GALA);
    team.zoe.say(100, gala).await;
    for app in [&team.pc, &team.alex, &team.zoe] {
        app.until_messages(&[100]).await;
    }

    team.pc.until_status(TempServerState::Unused).await;
    let address = team.lose_server().await;
    team.pc.until_status(TempServerState::Hosting).await;
    team.pc.accept(&team.alex).await;
    team.pc.accept(&team.zoe).await;
    for app in [&team.pc, &team.alex, &team.zoe] {
        let overview = app.backend.temp_server().await.unwrap();
        assert_eq!(overview.chats, [GALA].into());
    }

    let kim = team.pc.account.unwrap();
    team.alex.say(101, ChatTarget::Person(kim)).await;
    team.alex.say(102, ChatTarget::Project(FAIR)).await;
    team.alex.say(103, gala).await;
    team.alex.until_messages(&[100, 101, 102, 103]).await;
    // Die späteste ist da, also wären es auch die anderen.
    team.zoe.until_messages(&[100, 103]).await;
    // Auch an die Person am PC kommt eine Direktnachricht nur verschlossen an.
    team.pc.until_messages(&[100, 101, 103]).await;
    team.pc.say(104, gala).await;
    team.zoe.until_messages(&[100, 103, 104]).await;

    // Auch was der Hauptserver schon kannte, lässt sich löschen.
    let delete = |id| (ChatMessage::object(Id::from_u128(id)), Action::Delete);
    team.zoe.write(vec![delete(100)]).await;
    team.alex.write(vec![delete(101), delete(103)]).await;
    team.pc.until_messages(&[104]).await;
    team.zoe.until_messages(&[104]).await;
    team.alex.until_messages(&[102, 104]).await;
    team.alex.say(105, gala).await;
    for (app, unknown) in [(&team.pc, vec![102]), (&team.zoe, vec![101, 102])] {
        app.until_messages(&[104, 105]).await;
        let known = app.state().await.history;
        for unknown in unknown {
            let object = ChatMessage::object(Id::from_u128(unknown));
            assert_eq!(known.object_changes(object).count(), 0);
        }
    }

    team.return_server(&address).await;
    for app in [&team.pc, &team.alex, &team.zoe] {
        app.until_nothing_waits().await;
        app.until_messages(&[102, 104, 105]).await;
        app.until_status(TempServerState::Unused).await;
        let overview = app.backend.temp_server().await.unwrap();
        assert_eq!(overview.chats, [].into());
        // Jede Nachricht steht genau einmal da, gelöschte mit ihrer Löschung.
        let known = app.state().await.history;
        for (id, changes) in [(100, 2), (102, 1), (103, 2), (104, 1), (105, 1)] {
            let object = ChatMessage::object(Id::from_u128(id));
            assert_eq!(known.object_changes(object).count(), changes, "{id}");
        }
    }
}

/// Der PC gehört Alex, und Alex hat mit den Direktnachrichten nichts zu tun.
#[tokio::test]
async fn direct_messages_pass_the_pc_only_sealed() {
    let team = Team::new(TIMES).await;
    grant(&team.pc, &team.zoe, &["read_direct", "write_direct"]).await;
    let mut team = team.with_pc_of_alex().await;
    for app in [&team.pc, &team.zoe] {
        app.until_reachable(2).await;
    }
    let kim = team.pc.account.unwrap();
    let (alex, zoe) = (team.alex.account.unwrap(), team.zoe.account.unwrap());

    let address = team.lose_server().await;
    team.alex.until_status(TempServerState::Hosting).await;
    // Kims Gerät ist noch nicht da. Bis dahin hebt der PC den Umschlag auf.
    team.alex.accept(&team.zoe).await;
    let overview = team.zoe.backend.temp_server().await.unwrap();
    assert_eq!(overview.direct_messages, [kim, zoe].into());
    team.zoe.say(100, ChatTarget::Person(kim)).await;
    team.zoe.say(101, ChatTarget::Person(alex)).await;
    team.alex.accept(&team.pc).await;
    team.pc.until_messages(&[100]).await;
    team.pc.say(102, ChatTarget::Person(zoe)).await;
    team.zoe.until_messages(&[100, 101, 102]).await;
    let mut order = team.zoe.messages().await;
    // Von der Nachricht an Alex weiß Kim nichts.
    order.retain(|id| *id != 101);
    assert_eq!(order, [100, 102], "Die Antwort steht nach der Nachricht");
    let delete = (ChatMessage::object(Id::from_u128(100)), Action::Delete);
    team.zoe.write(vec![delete]).await;
    team.pc.until_messages(&[102]).await;

    let known = team.alex.state().await.history;
    for id in [100, 101, 102] {
        let object = ChatMessage::object(Id::from_u128(id));
        assert_eq!(known.object_changes(object).count(), 0, "{id}");
    }
    let stores_text = |app: &App| {
        let files = std::fs::read_dir(app.folder.path()).unwrap();
        files
            .map(|file| file.unwrap().path())
            // Darin steht nur, wo SQLite was findet, und Windows sperrt sie.
            .filter(|path| path.is_file() && !path.to_string_lossy().ends_with("-shm"))
            .any(|path| {
                let content = std::fs::read(path).unwrap();
                content.windows(10).any(|part| part == b"Nachricht ")
            })
    };
    assert!(!stores_text(&team.alex));
    assert!(stores_text(&team.zoe), "sonst prüft die Zeile davor nichts");

    team.return_server(&address).await;
    for app in [&team.pc, &team.alex, &team.zoe] {
        app.until_nothing_waits().await;
        app.until_status(TempServerState::Unused).await;
    }
    team.pc.until_messages(&[102]).await;
    team.zoe.until_messages(&[101, 102]).await;
    for app in [&team.pc, &team.zoe] {
        let known = app.state().await.history;
        for (id, changes) in [(100, 2), (102, 1)] {
            let object = ChatMessage::object(Id::from_u128(id));
            assert_eq!(known.object_changes(object).count(), changes, "{id}");
        }
    }
}

/// Der PC gibt auch einen Chat weiter, den seine Person nicht lesen darf. Danach behält
/// er nichts davon.
#[tokio::test]
async fn pc_keeps_no_messages_its_person_may_not_read() {
    let team = Team::new(TIMES).await;
    grant(&team.pc, &team.zoe, &["write_chat"]).await;
    let mut team = team.with_pc_of_alex().await;

    let address = team.lose_server().await;
    team.alex.until_status(TempServerState::Hosting).await;
    team.alex.accept(&team.pc).await;
    team.alex.accept(&team.zoe).await;
    team.zoe.say(100, ChatTarget::Project(GALA)).await;
    team.pc.until_messages(&[100]).await;

    team.return_server(&address).await;
    for app in [&team.pc, &team.alex, &team.zoe] {
        app.until_nothing_waits().await;
        app.until_status(TempServerState::Unused).await;
    }
    team.pc.until_messages(&[100]).await;
    assert_eq!(team.alex.messages().await, []);
}

const LAMP: Id = Id::from_u128(200);
const CABLE: Id = Id::from_u128(201);
const UNIT: Id = Id::from_u128(202);
const PAGE: Id = Id::from_u128(203);
const OF_ZOE: Id = Id::from_u128(204);

/// Material und Wiki gehen über den PC, mit den Rechten aus dem Ausweis.
#[tokio::test]
async fn material_and_wiki_work_without_the_main_server() {
    let mut team = Team::new(TIMES).await;
    let reads = ["read_material", "read_wiki"];
    grant(&team.pc, &team.zoe, &reads).await;
    grant(&team.pc, &team.alex, &reads).await;
    grant(&team.pc, &team.alex, &["edit_material", "edit_wiki"]).await;
    // Beim nächsten Verbinden kommt der neue Ausweis sofort.
    team.alex = team.alex.restart().await;
    team.zoe = team.zoe.restart().await;
    for (guest, last) in [(&team.alex, "edit_wiki"), (&team.zoe, "read_wiki")] {
        guest
            .until_pass(|pass| {
                let codes = pass["permissions"].as_array().unwrap();
                codes.contains(&json!(last))
            })
            .await;
        guest.until_online().await;
    }
    team.alex.create_material(LAMP, "Lampe").await;
    for app in [&team.pc, &team.alex, &team.zoe] {
        app.until_common(&["Lampe"]).await;
        app.until_nothing_waits().await;
    }

    team.pc.until_status(TempServerState::Unused).await;
    let address = team.lose_server().await;
    team.pc.until_status(TempServerState::Hosting).await;
    team.pc.accept(&team.alex).await;
    team.pc.accept(&team.zoe).await;
    for app in [&team.pc, &team.alex, &team.zoe] {
        let overview = app.backend.temp_server().await.unwrap();
        assert!(overview.has_material_and_wiki);
    }

    // Ohne das Recht zu schreiben nimmt der PC nichts an.
    team.zoe.create_material(OF_ZOE, "Nebel").await;
    team.alex.create_material(CABLE, "Kabel").await;
    let unit = UnitDraft {
        serial_number: "BEISPIEL-1".to_owned(),
        ..UnitDraft::default()
    };
    let actions = unit.check().unwrap().create(CABLE);
    team.alex.create(StockUnit::object(UNIT), actions).await;
    team.alex.create_page(PAGE, "Aufbau").await;
    let all = ["Kabel", "Lampe", "BEISPIEL-1", "Aufbau"];
    team.pc.until_common(&all).await;
    team.alex.until_common(&all).await;
    let with_own = ["Kabel", "Lampe", "Nebel", "BEISPIEL-1", "Aufbau"];
    team.zoe.until_common(&with_own).await;
    // Auch was am PC selbst entsteht, kommt an.
    let delete = (StockItem::object(LAMP), Action::Delete);
    team.pc.write(vec![delete]).await;
    let left = ["Kabel", "BEISPIEL-1", "Aufbau"];
    team.alex.until_common(&left).await;
    team.zoe
        .until_common(&["Kabel", "Nebel", "BEISPIEL-1", "Aufbau"])
        .await;

    team.return_server(&address).await;
    let mut known = Vec::new();
    for app in [&team.pc, &team.alex, &team.zoe] {
        app.until_nothing_waits().await;
        app.until_common(&left).await;
        app.until_status(TempServerState::Unused).await;
        let overview = app.backend.temp_server().await.unwrap();
        assert!(!overview.has_material_and_wiki);
        let state = app.state().await;
        let objects = [LAMP, CABLE, UNIT].map(StockItem::object);
        let objects = objects.into_iter().chain([WikiPage::object(PAGE)]);
        let ids = objects.map(|object| {
            let changes = state.history.object_changes(object);
            changes.map(|change| change.id).collect::<Vec<_>>()
        });
        known.push(ids.collect::<Vec<_>>());
    }
    // Jede Änderung steht überall genau einmal.
    assert!(known.iter().all(|ids| *ids == known[0]), "{known:?}");
    let mut ids: Vec<_> = known[0].iter().flatten().collect();
    let count = ids.len();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), count);
}

/// Der PC gibt auch Material und Wiki weiter, die seine Person nicht lesen darf. Zu sehen
/// bekommt sie davon nichts, und danach ist es wieder weg.
#[tokio::test]
async fn pc_passes_on_material_its_person_may_not_read() {
    let team = Team::new(TIMES).await;
    grant(&team.pc, &team.zoe, &["edit_material", "edit_wiki"]).await;
    let mut team = team.with_pc_of_alex().await;
    team.zoe
        .until_pass(|pass| {
            let codes = pass["permissions"].as_array().unwrap();
            codes.contains(&json!("edit_wiki"))
        })
        .await;

    let address = team.lose_server().await;
    team.alex.until_status(TempServerState::Hosting).await;
    team.alex.accept(&team.pc).await;
    team.alex.accept(&team.zoe).await;
    team.zoe.create_material(CABLE, "Kabel").await;
    team.zoe.create_page(PAGE, "Aufbau").await;
    team.pc.until_common(&["Kabel", "Aufbau"]).await;
    // Es ist da, sonst hätte Kim es nicht bekommen.
    let hidden = [StockItem::object(CABLE), WikiPage::object(PAGE)];
    let store = team.alex.store().await;
    let stored = async || {
        let history = store.load().await.unwrap();
        let counts = hidden.map(|object| history.object_changes(object).count());
        counts.into_iter().sum::<usize>()
    };
    assert!(stored().await > 0);
    let shown = team.alex.state().await.history;
    for object in hidden {
        assert_eq!(shown.object_changes(object).count(), 0);
    }

    team.return_server(&address).await;
    for app in [&team.pc, &team.zoe] {
        app.until_nothing_waits().await;
        app.until_status(TempServerState::Unused).await;
    }
    team.pc.until_common(&["Kabel", "Aufbau"]).await;
    let is_gone = async {
        while stored().await > 0 {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::time::timeout(PATIENCE, is_gone).await.unwrap();
    assert_eq!(team.alex.common().await, [""; 0]);
}

/// Solange Server 2 einspringt, bleibt der PC still. Erst wenn beide fehlen, ist er dran.
#[tokio::test]
async fn pc_takes_over_only_when_both_main_servers_are_gone() {
    // Server 2 braucht 10 Sekunden zum Einspringen. So lange muss der PC warten.
    let times = SwitchTimes {
        to_other: Duration::from_secs(1),
        back: Duration::from_secs(3),
        to_temporary: Duration::from_secs(30),
    };
    let mut team = Team::new(times).await;
    let second_data = TempDir::new().unwrap();
    let second = TestServer::start(second_data.path(), None).await;
    let first = team.server.as_ref().unwrap().address.clone();
    let body = json!({ "address": second.address, "code": second.code, "own_address": first });
    team.pc.send("POST", "api/main-servers/second", body).await;
    let is_at = |overview: &Overview, address: &str| {
        matches!(
            &overview.place,
            Place::SignedIn { server, servers, link: Link::Online, .. }
                if server == address && servers.len() == 2
        )
    };
    for app in [&team.pc, &team.alex, &team.zoe] {
        app.until("kennt beide", async |overview| is_at(overview, &first))
            .await;
    }
    // Bis dahin muss Server 2 auch die Anmeldungen kennen.
    tokio::time::sleep(Duration::from_secs(3)).await;

    let address = team.lose_server().await;
    for app in [&team.pc, &team.alex, &team.zoe] {
        app.until("arbeitet mit Server 2", async |overview| {
            assert_eq!(app.status().await, TempServerState::Unused);
            is_at(overview, &second.address)
        })
        .await;
    }
    team.alex.name_project(GALA, "Gala bei Server 2").await;
    team.pc.until_names(&["Gala bei Server 2"]).await;
    // Auch Browser im lokalen Netz bekommen so lange nichts.
    assert_eq!(team.pc.website().await, LanWebsite::default());

    let servers = [first.clone(), second.address.clone()];
    second.stop().await;
    team.pc.until_status(TempServerState::Hosting).await;
    let mut visitor = Visitor::new(&team.pc.website_address().await);
    let code = visitor.ask("Handy").await;
    team.pc.decide_browser(&code, true).await;
    let shown = visitor.until_shown("Gala bei Server 2").await;
    assert_eq!(shown.main_servers, servers);
    team.pc.accept(&team.alex).await;
    team.alex.name_project(GALA, "Gala am PC").await;
    team.pc.until_names(&["Gala am PC"]).await;

    // Server 2 bleibt aus. Was nur er bestätigt hat, schickt jedes Gerät noch einmal.
    team.return_server(&address).await;
    for app in [&team.pc, &team.alex, &team.zoe] {
        app.until("zurück bei Server 1", async |overview| {
            is_at(overview, &first)
        })
        .await;
        app.until_names(&["Gala am PC"]).await;
        app.until_nothing_waits().await;
        app.until_status(TempServerState::Unused).await;
    }
}

/// Der Hauptserver lehnt ab, was alle über den PC schon gesehen haben.
#[tokio::test]
async fn change_refused_later_disappears_on_every_other_device() {
    let mut team = Team::new(TIMES).await;
    team.pc.until_status(TempServerState::Unused).await;
    let address = team.lose_server().await;
    team.pc.until_status(TempServerState::Hosting).await;
    team.pc.accept(&team.alex).await;
    team.pc.accept(&team.zoe).await;
    team.alex.name_project(GALA, "Gala von Alex").await;
    for app in [&team.pc, &team.alex, &team.zoe] {
        app.until_names(&["Gala von Alex"]).await;
    }

    // Beim Abgleich fehlt Alex das Recht inzwischen.
    let store = Store::open(team.data.path().join("server.db"))
        .await
        .unwrap();
    let setup = store.initial_setup().await.unwrap();
    let kim = ep_core::Account::new(team.pc.account.unwrap(), PermissionSet::EMPTY);
    let kim = Person::from_local_login(kim, &setup);
    let alex = team.alex.account.unwrap();
    let now = WallTime::from_unix_millis(1);
    let changed = store.change_permission(kim, alex, Permission::EditProjects, false, now);
    assert_eq!(changed.await.unwrap(), Ok(true));
    store.close().await;
    team.return_server(&address).await;

    for app in [&team.pc, &team.alex, &team.zoe] {
        app.until_names(&["Gala"]).await;
        app.until_nothing_waits().await;
    }
    // Nur Alex erfährt den Grund und kann entscheiden, was damit geschieht.
    for (app, expected) in [(&team.pc, 0), (&team.alex, 1), (&team.zoe, 0)] {
        let entries = app.backend.load(app.account).await.unwrap().entries;
        let refused = entries
            .iter()
            .filter(|entry| decode(entry).unwrap().state.refusal.is_some());
        assert_eq!(refused.count(), expected);
        assert_eq!(entries.len(), 1 + expected);
    }
}

#[tokio::test]
async fn pc_is_found_again_at_a_new_address_and_strangers_are_ignored() {
    let mut team = Team::new(TIMES).await;
    team.lose_server().await;
    team.pc.until_status(TempServerState::Hosting).await;
    team.pc.accept(&team.alex).await;
    let device = team.pc.device_of(&team.alex).await.unwrap().0;

    // Ein fremder PC meldet sich mit derselben Kennung und steht vorn in der Liste.
    let cable = team.pc.cable.clone();
    let stranger = Identity::from_pkcs8(&Identity::generate_pkcs8().unwrap()).unwrap();
    let stranger = KeyServer::bind((Ipv4Addr::LOCALHOST, 0).into(), &stranger).unwrap();
    let fake = stranger.local_addr().unwrap();
    std::thread::spawn(move || stranger.run());
    let (id, before) = cable.pcs()[0];
    cable.0.lock().unwrap().insert(0, (id, fake));

    team.pc = team.pc.restart().await;
    team.pc.until_status(TempServerState::Hosting).await;
    let addresses = cable.find(id).unwrap();
    assert!(!addresses.contains(&before), "{addresses:?}, {before}");
    // Ohne neue Anfrage, denn die Annahme gilt noch.
    team.alex.until_status(TempServerState::Connected).await;
    let known = team.pc.device_of(&team.alex).await;
    assert_eq!(known, Some((device, JoinState::Accepted)));
    team.pc.name_project(GALA, "Gala woanders").await;
    team.alex.until_names(&["Gala woanders"]).await;
}

#[tokio::test]
async fn turned_away_devices_ask_again_only_on_request() {
    let mut team = Team::new(TIMES).await;
    team.lose_server().await;
    team.pc.until_status(TempServerState::Hosting).await;
    team.pc.accept(&team.alex).await;

    team.pc.backend.kick_all_devices().await.unwrap();
    team.alex.until_refused().await;
    team.pc.name_project(GALA, "Gala ohne Alex").await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(team.pc.device_of(&team.alex).await, None);
    assert_eq!(team.alex.names().await, ["Gala"]);

    team.alex.backend.ask_temp_server().await.unwrap();
    team.pc.until_requested(&team.alex).await;
    let device = team.pc.device_of(&team.alex).await.unwrap().0;
    team.pc
        .backend
        .decide_device(device, DeviceDecision::Reject)
        .await
        .unwrap();
    team.alex.until_refused().await;

    team.pc
        .backend
        .decide_device(device, DeviceDecision::Block)
        .await
        .unwrap();
    // Auch nach einem Neustart des PCs bleibt die Sperre.
    team.pc = team.pc.restart().await;
    team.pc.until_status(TempServerState::Hosting).await;
    team.alex.backend.ask_temp_server().await.unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    team.alex.until_refused().await;
    let known = team.pc.device_of(&team.alex).await;
    assert_eq!(known, Some((device, JoinState::Blocked)));

    team.pc
        .backend
        .decide_device(device, DeviceDecision::Unblock)
        .await
        .unwrap();
    team.alex.backend.ask_temp_server().await.unwrap();
    team.pc.accept(&team.alex).await;
    team.alex.until_names(&["Gala ohne Alex"]).await;
}

/// Der Hauptserver kommt nur kurz zurück, und genau dann legt ein Admin den PC fest.
#[tokio::test]
async fn pc_chosen_during_a_short_contact_takes_over() {
    let data = TempDir::new().unwrap();
    let server = TestServer::start(data.path(), None).await;
    // So lange bleibt er in diesem Test nie erreichbar.
    let times = SwitchTimes {
        back: Duration::from_secs(60 * 60),
        ..TIMES
    };
    let kim = App::new(&server.address, &Cable::default(), times).await;
    let body = json!({ "code": server.code, "name": "Kim", "password": PASSWORD });
    kim.send("POST", "api/setup", body).await;
    let kim = kim.sign_in("Kim").await;
    kim.name_project(GALA, "Gala").await;
    kim.until_nothing_waits().await;

    let address = server.stop().await;
    kim.name_project(GALA, "Gala allein").await;
    tokio::time::sleep(4 * times.to_temporary).await;
    assert_eq!(kim.status().await, TempServerState::Unused);

    let server = TestServer::start(data.path(), Some(&address)).await;
    kim.until_nothing_waits().await;
    choose_pc(&kim, "Kim").await;
    kim.until_pass_names_a_pc().await;
    server.stop().await;
    kim.until_status(TempServerState::Hosting).await;
}

/// Während der PC einspringt, legt ein Admin einen anderen fest. Der Hauptserver fällt
/// wieder aus, bevor er lange genug da war.
#[tokio::test]
async fn replaced_pc_stops_and_asks_the_new_one() {
    // So lange bleibt er in diesem Test nie erreichbar.
    let times = SwitchTimes {
        back: Duration::from_secs(60 * 60),
        ..TIMES
    };
    let mut team = Team::new(times).await;
    let address = team.lose_server().await;
    team.pc.until_status(TempServerState::Hosting).await;
    team.return_server(&address).await;
    team.pc.until_online().await;
    choose_pc(&team.pc, "Alex").await;

    // Beim nächsten Verbinden kommt der neue Ausweis sofort.
    team.lose_server().await;
    team.return_server(&address).await;
    let key = team.alex.device_key().await;
    for app in [&team.pc, &team.alex] {
        app.until_pass(|pass| pass["temp_server"]["key"] == key)
            .await;
    }
    team.lose_server().await;
    team.alex.until_status(TempServerState::Hosting).await;
    team.alex.accept(&team.pc).await;
    team.alex.name_project(GALA, "Gala bei Alex").await;
    team.pc.until_names(&["Gala bei Alex"]).await;
}

/// Der Hauptserver nimmt Verbindungen an, antwortet aber nicht. Die laufende Anfrage
/// darf die geschlossene App nicht festhalten, sonst gäbe es den PC kurz doppelt.
#[tokio::test]
async fn closed_app_stops_hosting_even_while_a_request_hangs() {
    let mut team = Team::new(TIMES).await;
    let address = team.lose_server().await;
    let address = address.trim_start_matches("http://");
    let _silent = std::net::TcpListener::bind(address).unwrap();
    let cable = team.pc.cable.clone();
    // Beim Start fragt die App den Hauptserver sofort.
    let pc = team.pc.restart().await;
    pc.until_status(TempServerState::Hosting).await;
    assert_eq!(cable.pcs().len(), 1);

    drop(pc.backend);
    let gone = async {
        while !cable.pcs().is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let result = tokio::time::timeout(Duration::from_secs(5), gone).await;
    assert!(result.is_ok(), "Der PC meldet sich weiter im Netz");
}

/// Ein Browser im lokalen Netz.
struct Visitor {
    http: reqwest::Client,
    address: String,
    cookie: Option<String>,
}

impl Visitor {
    fn new(address: &str) -> Self {
        Self {
            http: reqwest::Client::builder().no_proxy().build().unwrap(),
            address: address.to_owned(),
            cookie: None,
        }
    }

    async fn send(&mut self, method: &str, path: &str, body: Option<Json>) -> (u16, String) {
        let method = method.parse().unwrap();
        let address = format!("{}{path}", self.address);
        let mut request = self.http.request(method, address);
        if let Some(cookie) = &self.cookie {
            request = request.header("cookie", cookie);
        }
        if let Some(body) = body {
            let request_body = body.to_string();
            request = request.header("content-type", "application/json");
            request = request.body(request_body);
        }
        let response = request.send().await.unwrap();
        assert_eq!(response.headers()["cache-control"], "no-store");
        if let Some(cookie) = response.headers().get("set-cookie") {
            let cookie = cookie.to_str().unwrap();
            assert!(cookie.contains("HttpOnly") && cookie.contains("SameSite=Strict"));
            self.cookie = Some(cookie.split(';').next().unwrap().to_owned());
        }
        let policy = response.headers()["content-security-policy"].clone();
        let (status, text) = (response.status().as_u16(), response.text().await.unwrap());
        // Nur das Skript aus der Startseite darf laufen, auch mit der Markierung darin.
        let page = if text.contains("<head>") { &text } else { "" };
        assert_eq!(policy, content_security_policy(page, Servers::Own));
        assert_eq!(
            policy.to_str().unwrap().contains("'sha256-"),
            !page.is_empty()
        );
        (status, text)
    }

    /// Fragt an und liefert den Code, den der Browser zeigt.
    async fn ask(&mut self, name: &str) -> String {
        let body = json!({ "name": name });
        let (status, text) = self.send("POST", "api/local", Some(body)).await;
        assert_eq!(status, 200, "{text}");
        match LanAnswer::from_json(&text).unwrap().state {
            LanState::Waiting { code } => code,
            other => panic!("{other:?}"),
        }
    }

    async fn look(&mut self, seen: u64) -> LanAnswer {
        let path = format!("api/local?seen={seen}");
        let (_, text) = self.send("GET", &path, None).await;
        LanAnswer::from_json(&text).unwrap()
    }

    /// Wartet wie die Seite auf Neues, bis `check` stimmt.
    async fn until(&mut self, check: impl Fn(&LanState) -> bool) -> LanState {
        let waiting = async {
            let mut seen = 0;
            loop {
                let LanAnswer { version, state } = self.look(seen).await;
                if check(&state) {
                    return state;
                }
                seen = version;
            }
        };
        tokio::time::timeout(PATIENCE, waiting).await.unwrap()
    }

    async fn until_shown(&mut self, name: &str) -> LanProjects {
        let shows = |state: &LanState| match state {
            LanState::Accepted(shown) => shown.projects.iter().any(|one| one.name == name),
            _ => false,
        };
        match self.until(shows).await {
            LanState::Accepted(shown) => shown,
            other => panic!("{other:?}"),
        }
    }
}

impl App {
    async fn website(&self) -> LanWebsite {
        self.backend.temp_server().await.unwrap().website
    }

    async fn website_address(&self) -> String {
        let has_address = async |_: &Overview| !self.website().await.addresses.is_empty();
        self.until("Adresse der Website", has_address).await;
        self.website().await.addresses[0].clone()
    }

    /// Entscheidet über den Browser, der diesen Code zeigt.
    async fn decide_browser(&self, code: &str, let_in: bool) {
        self.answer_browser(
            code,
            if let_in {
                DeviceDecision::AcceptOnce
            } else {
                DeviceDecision::Reject
            },
        )
        .await;
    }

    async fn answer_browser(&self, code: &str, decision: DeviceDecision) {
        let browsers = self.website().await.browsers;
        let browser = browsers.iter().find(|browser| browser.code == code);
        let id = browser.unwrap().id.parse().unwrap();
        self.backend.decide_browser(id, decision).await.unwrap();
    }
}

/// Wer gemerkt ist, kommt beim nächsten Ausfall ohne neue Anfrage herein, auch wenn die
/// App am PC dazwischen neu gestartet ist. Alle anderen fragen neu an.
#[tokio::test]
async fn next_outage_lets_only_remembered_guests_in_without_asking() {
    let mut team = Team::new(TIMES).await;
    let main_server = team.lose_server().await;
    team.pc.until_status(TempServerState::Hosting).await;
    team.pc.accept(&team.alex).await;
    team.pc.until_requested(&team.zoe).await;
    let zoe = team.pc.device_of(&team.zoe).await.unwrap().0;
    let once = DeviceDecision::AcceptOnce;
    team.pc.backend.decide_device(zoe, once).await.unwrap();
    team.zoe.until_status(TempServerState::Connected).await;
    let address = team.pc.website_address().await;
    let mut tablet = Visitor::new(&address);
    let code = tablet.ask("Tablet").await;
    team.pc.answer_browser(&code, DeviceDecision::Accept).await;
    tablet.until_shown("Gala").await;
    let mut phone = Visitor::new(&address);
    let code = phone.ask("Handy").await;
    team.pc.answer_browser(&code, once).await;
    phone.until_shown("Gala").await;

    team.return_server(&main_server).await;
    for app in [&team.pc, &team.alex, &team.zoe] {
        app.until_status(TempServerState::Unused).await;
        app.until_online().await;
    }
    team.pc = team.pc.restart().await;
    team.pc.until_online().await;
    team.lose_server().await;
    team.pc.until_status(TempServerState::Hosting).await;

    team.alex.until_status(TempServerState::Connected).await;
    team.pc.until_requested(&team.zoe).await;
    // Der Port kann ein anderer sein, das Cookie gilt trotzdem.
    let address = team.pc.website_address().await;
    tablet.address.clone_from(&address);
    phone.address = address;
    tablet.until_shown("Gala").await;
    assert_eq!(phone.look(0).await.state, LanState::New);
    let browsers = team.pc.website().await.browsers;
    assert_eq!(browsers.len(), 1);
    assert_eq!(browsers[0].name, "Tablet");
}

#[tokio::test]
async fn browsers_get_nothing_from_a_person_who_may_not_read() {
    let mut team = Team::new(TIMES).await;
    let alex = team.alex.account.unwrap().to_string();
    let body = json!({ "account": alex, "permission": "read_projects", "enabled": false });
    let answer = team.pc.send("PUT", "api/accounts/permission", body).await;
    assert!(matches!(answer.status, 200..=204), "{answer:?}");
    choose_pc(&team.pc, "Alex").await;
    // Beim nächsten Verbinden kommt der neue Ausweis sofort.
    let alex = team.alex.restart().await;
    alex.until_pass(|pass| pass["temp_server"]["key"] == pass["device"])
        .await;

    team.server.take().unwrap().stop().await;
    alex.until_status(TempServerState::Hosting).await;
    // Mit dem Recht stünde die Adresse gleich da.
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(alex.website().await, LanWebsite::default());
}

#[tokio::test]
async fn browsers_read_only_after_a_decision_and_only_chosen_projects() {
    let mut team = Team::new(TIMES).await;
    team.pc.name_project(FAIR, "Messe").await;
    team.pc.until_nothing_waits().await;
    assert!(team.pc.website().await.addresses.is_empty());
    let main_server = team.lose_server().await;
    team.pc.until_status(TempServerState::Hosting).await;
    let address = team.pc.website_address().await;

    // Ohne Entscheidung gibt es nur die leere Oberfläche.
    let mut visitor = Visitor::new(&address);
    for path in ["", "index.html", "gibt-es-nicht"] {
        let (status, page) = visitor.send("GET", path, None).await;
        assert_eq!(status, 200);
        assert!(page.contains("<meta name=\"temporary-server\""), "{page}");
    }
    let (_, style) = visitor.send("GET", "style.css", None).await;
    assert_eq!(style, "b {}");
    assert_eq!(visitor.look(0).await.state, LanState::New);
    let code = visitor.ask("Handy von Alex").await;
    assert_eq!(
        visitor.look(0).await.state,
        LanState::Waiting { code: code.clone() }
    );
    let has_asked = async |overview: &Overview| {
        let Place::SignedIn { temp_server, .. } = &overview.place else {
            return false;
        };
        let mut browsers = temp_server.website.browsers.iter();
        browsers.any(|browser| browser.code == code && browser.name == "Handy von Alex")
    };
    team.pc.until("Anfrage im Browser", has_asked).await;

    team.pc.decide_browser(&code, true).await;
    let shown = visitor.until_shown("Gala").await;
    assert_eq!(shown.projects.len(), 1);
    assert_eq!(shown.main_servers, std::slice::from_ref(&main_server));
    // Schreiben kann er nicht, und andere sehen nichts.
    for method in ["PUT", "DELETE", "PATCH"] {
        let (status, _) = visitor.send(method, "api/local", Some(json!({}))).await;
        assert_eq!(status, 405, "{method}");
    }
    assert_eq!(visitor.send("POST", "api/changes", None).await.0, 405);
    let mut stranger = Visitor::new(&address);
    assert_eq!(stranger.look(0).await.state, LanState::New);
    team.pc.name_project(GALA, "Gala am Abend").await;
    visitor.until_shown("Gala am Abend").await;

    // Rauswerfen gilt sofort, ablehnen auch.
    team.pc.decide_browser(&code, false).await;
    assert_eq!(visitor.look(0).await.state, LanState::Rejected);
    let code = visitor.ask("Handy von Alex").await;
    team.pc.decide_browser(&code, false).await;
    assert_eq!(visitor.look(0).await.state, LanState::Rejected);
    let code = visitor.ask("Handy von Alex").await;
    team.pc.decide_browser(&code, true).await;
    visitor.until_shown("Gala am Abend").await;
    team.pc.backend.kick_all_devices().await.unwrap();
    assert_eq!(visitor.look(0).await.state, LanState::New);
    let code = visitor.ask("Handy von Alex").await;
    team.pc.decide_browser(&code, true).await;
    visitor.until_shown("Gala am Abend").await;

    // Die Verbindung steht noch, wenn der Hauptserver übernimmt.
    let is_closed = |state: &LanState| *state == LanState::Closed;
    let (closed, ()) = tokio::join!(visitor.until(is_closed), team.return_server(&main_server));
    assert_eq!(closed, LanState::Closed);
    team.pc.until_status(TempServerState::Unused).await;
    assert_eq!(team.pc.website().await, LanWebsite::default());
}
