use std::{
    collections::BTreeSet,
    io,
    ops::Range,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError, Weak},
    time::Duration,
};

use ep_core::{
    Area, ContentPurpose, Id, ObjectRef, PluginImage, Preview, StockItem, SwitchTimes, WallTime,
};
use ep_json::{
    Answer, DecideRequest, DeviceDecision, Link, Overview, Place, ReceiveAnswer, ReceiveRequest,
    Received, ReceivedAction, ServerAnswer, ServerRequest, WriteRequest, decode_decision,
};
use ep_store::ContentHash;
use ep_sync::{
    Fault,
    client::{
        self, Problem, Settings, ShareClient, Status, SyncClient, Ways, device_key,
        normalize_address,
    },
    temp_share::{self, ChosenFiles, ShareOverview},
};
use tokio::{
    sync::{RwLock, oneshot, watch},
    task::JoinHandle,
    time::{Interval, MissedTickBehavior, interval},
};

use crate::{
    AppError, LocalNetwork, Mdns, WebFiles,
    browser_login::BrowserLogin,
    detour::CurrentWay,
    direct_share::DirectShare,
    download,
    identity::Identity,
    media::MediaFile,
    pass,
    receive::Receiver,
    saved::{Login, Saved, SavedAccount},
    server::{Http, read_content},
    temp_server::{Setup, TempServer, TempServerOverview},
    workspace::{Person, Workspace, local_time, open_store},
};

const DATABASE: &str = "event-planner.db";
/// So große Dateien zeigt die Oberfläche höchstens.
const LARGEST_SHOWN: usize = Preview::Pdf.largest() as usize;
/// So große Fassungen vergleicht die Oberfläche höchstens, das gilt für Archive. Größere
/// fragt sie nicht an.
const LARGEST_COMPARED: usize = 100 * 1024 * 1024;
/// So oft fragt die App nach Rechten und Namen.
const CHECK_EVERY: Duration = Duration::from_secs(30);
/// Beim Verbinden fragt der Server bei Keycloak nach, ob sich Rollen geändert haben.
/// Das Ergebnis holt die App kurz danach.
const FIRST_CHECK: Duration = Duration::from_secs(3);
/// So lange wartet die App auf die Anmeldung im Browser. Länger gilt der Versuch
/// auch beim Server nicht.
const BROWSER_LOGIN_LIMIT: Duration = Duration::from_secs(10 * 60);

/// Alles, was die Oberfläche von der App braucht.
///
/// Nur die App spricht mit dem Server. Die Oberfläche hat keinen Zugriff aufs
/// Netz und bekommt das Cookie der Anmeldung nie zu sehen.
#[derive(Clone)]
pub struct Backend(pub(crate) Arc<Shared>);

pub(crate) struct Shared {
    folder: PathBuf,
    /// Projekte ohne Server.
    local: Workspace,
    pub(crate) http: Http,
    /// Wie alles außer dem Abgleich zum Hauptserver kommt.
    way: CurrentWay,
    times: SwitchTimes,
    pub(crate) current: RwLock<Current>,
    changes: watch::Sender<Counters>,
    /// Bricht das Warten auf den Browser ab, sobald der Sender verschwindet.
    browser_login: Mutex<Option<oneshot::Sender<()>>>,
    /// Was gerade geteilt wird, auch ohne [`Shared::current`] zu sperren. Das Fenster
    /// fragt danach, während es zugeht, und darf dabei auf nichts warten.
    sharing: Mutex<Weak<Sharing>>,
    website: WebFiles,
    network: Arc<dyn LocalNetwork>,
    receiver: Receiver,
}

pub(crate) struct Current {
    pub(crate) saved: Saved,
    /// Vorhanden, solange in [`Current::saved`] jemand angemeldet ist.
    online: Option<Online>,
    /// Cookie einer Anmeldung mit temporärem Passwort. Bis die Person ein eigenes
    /// gesetzt hat, gilt sie als abgemeldet. Nach einem Neustart meldet sie sich
    /// noch einmal an.
    unfinished: Option<String>,
}

/// Siehe [`Overview::version`] und [`Overview::data`].
#[derive(Clone, Copy, Debug, Default)]
struct Counters {
    version: u64,
    data: u64,
}

/// Der Speicher eines Kontos und sein laufender Abgleich.
struct Online {
    workspace: Workspace,
    sync: SyncClient,
    sharing: Arc<Sharing>,
    temp_server: TempServer,
    watching: JoinHandle<()>,
}

/// Endet beim Abmelden, so wie die Tempshares auf dem Server.
struct Sharing {
    shares: ShareClient,
    /// Bietet dieselben Dateien im lokalen Netz selbst an, wenn dort kein Server steht.
    direct: DirectShare,
}

impl Drop for Online {
    fn drop(&mut self) {
        self.watching.abort();
    }
}

impl Online {
    /// Die Uhrzeit für neue Einträge, möglichst nach der Uhr des Servers.
    fn now(&self) -> WallTime {
        self.sync.status().borrow().correct(local_time())
    }
}

impl Backend {
    /// Öffnet die Daten in `folder` und legt ihn an, falls es ihn nicht gibt.
    /// Ist jemand angemeldet, beginnt auch der Abgleich.
    ///
    /// Als temporärer Server gibt die App `website` an Browser im lokalen Netz.
    pub async fn open(folder: &Path, website: WebFiles) -> Result<Self, AppError> {
        Self::open_with(folder, website, Arc::new(Mdns), SwitchTimes::default()).await
    }

    /// Wie [`Self::open`], mit einem anderen lokalen Netz und anderen Wartezeiten.
    /// So kommen Tests ohne echtes Netz und ohne langes Warten aus.
    pub async fn open_with(
        folder: &Path,
        website: WebFiles,
        network: Arc<dyn LocalNetwork>,
        times: SwitchTimes,
    ) -> Result<Self, AppError> {
        let store = open_store(folder, DATABASE).await?;
        let Identity { device, author } = Identity::load_or_create(folder)?;
        let saved = Saved::load(folder);
        let way = CurrentWay::new(network.way());
        let shared = Arc::new(Shared {
            folder: folder.to_owned(),
            local: Workspace {
                store,
                device,
                author,
            },
            http: Http::new(way.clone()).await?,
            way,
            times,
            current: RwLock::new(Current {
                saved: Saved::Undecided,
                online: None,
                unfinished: None,
            }),
            changes: watch::Sender::new(Counters {
                version: 1,
                data: 0,
            }),
            browser_login: Mutex::default(),
            sharing: Mutex::default(),
            website,
            network,
            receiver: Receiver::start(folder),
        });
        let online = match &saved {
            Saved::Server {
                address,
                login: Some(login),
                ..
            } => Some(shared.go_online(vec![address.clone()], login, None).await?),
            _ => None,
        };
        *shared.current.write().await = Current {
            saved,
            online,
            unfinished: None,
        };
        Ok(Self(shared))
    }

    /// Wartet, bis sich seit `seen` etwas geändert hat, und liefert dann alles.
    /// Jede Übersicht hat eine höhere Nummer als 0.
    pub async fn overview(&self, seen: u64) -> Overview {
        let mut changes = self.0.changes.subscribe();
        // Der Sender lebt so lange wie `self`, darum gelingt das Warten immer.
        let _ = changes.wait_for(|now| now.version != seen).await;
        let current = self.0.current.read().await;
        // Erst danach lesen. Eine zu alte Nummer führt nur zu einer Antwort mehr.
        let Counters { version, data } = *changes.borrow();
        Overview {
            version,
            data,
            place: current.place(),
        }
    }

    /// Merkt sich die Adresse eines Servers. `None` heißt: ohne Server arbeiten.
    pub async fn connect(&self, address: Option<&str>) -> Result<(), AppError> {
        let saved = match address {
            None => Saved::Local,
            Some(text) => {
                let address = normalize_address(&with_scheme(text))?;
                self.0.http.check(&address).await?;
                Saved::Server {
                    address,
                    servers: Vec::new(),
                    login: None,
                }
            }
        };
        let mut current = self.0.current.write().await;
        // Vorher muss sich die Person abmelden, dabei warnt die Oberfläche.
        if current.online.is_some() {
            return Err(AppError::InvalidRequest);
        }
        self.0.replace(&mut current, saved, None)
    }

    /// Stellt eine Anfrage an den Server. Beim An- und Abmelden wechselt die App
    /// dabei zum passenden Speicher.
    pub async fn request(&self, request: ServerRequest) -> Result<ServerAnswer, AppError> {
        let (addresses, session, unfinished) = {
            let current = self.0.current.read().await;
            let Saved::Server { login, .. } = &current.saved else {
                return Err(AppError::InvalidRequest);
            };
            let session = login.as_ref().map(|login| login.session.clone());
            (current.addresses(), session, current.unfinished.clone())
        };
        let is_question = request.method == "GET";
        let is_sign_out = request.method == "DELETE" && request.path == "api/session";
        let cookie = session.as_deref().or(unfinished.as_deref());
        let (address, reply) = self.0.http.send_to_any(&addresses, cookie, request).await?;
        if is_sign_out && reply.answer.status == 204 {
            let mut current = self.0.current.write().await;
            let saved = current.signed_out();
            self.0.replace(&mut current, saved, None)?;
        } else if let Some(session) = reply.session {
            self.sign_in(address, session, None).await?;
        } else if let Some(session) = unfinished
            && matches!(reply.answer.status, 200..=299)
        {
            // Vielleicht hat die Person gerade ihr eigenes Passwort gesetzt.
            let result = self.sign_in(address, session.clone(), Some(&session)).await;
            // Das neue Passwort gilt dann trotzdem. Die nächste Frage versucht das
            // Anmelden noch einmal.
            if is_question {
                result?;
            }
        }
        Ok(reply.answer)
    }

    /// Schickt einen Teil einer Datei an den Server.
    pub async fn send_bytes(&self, path: &str, bytes: Vec<u8>) -> Result<ServerAnswer, AppError> {
        let (address, session) = self.signed_in_server().await?;
        self.0
            .http
            .send_bytes(&address, &session, path, bytes)
            .await
    }

    /// Lädt eine Datei an einer Chat-Nachricht, damit die Oberfläche sie zeigen kann.
    pub async fn attachment(&self, message: Id, number: usize) -> Result<Vec<u8>, AppError> {
        let (address, session) = self.signed_in_server().await?;
        let http = &self.0.http;
        let show = ContentPurpose::Show;
        let response = http.attachment(&address, &session, message, number, show);
        read_content(response.await?, LARGEST_SHOWN).await
    }

    /// Lädt einen Teil des 3D-Modells mit der Prüfsumme `hash`.
    pub async fn model_part(
        &self,
        project: Id,
        hash: &str,
        range: Range<u64>,
    ) -> Result<Vec<u8>, AppError> {
        let (address, session) = self.signed_in_server().await?;
        let http = &self.0.http;
        http.model_part(&address, &session, project, hash, range)
            .await
    }

    /// Speichert eine Datei an einer Chat-Nachricht in `folder` und liefert ihren
    /// Namen dort. Vorhandene Dateien bleiben, wie sie sind.
    pub async fn save_attachment(
        &self,
        message: Id,
        number: usize,
        folder: &Path,
        name: &str,
    ) -> Result<String, AppError> {
        let (address, session) = self.signed_in_server().await?;
        let http = &self.0.http;
        let save = ContentPurpose::Save;
        let response = http.attachment(&address, &session, message, number, save);
        download::save(response.await?, folder, name).await
    }

    /// Der Inhalt einer Datei aus einem Projekt, um sie zu zeigen. Ohne `version`
    /// ist es die geltende Fassung.
    pub async fn file_content(
        &self,
        file: ObjectRef,
        version: Option<Id>,
    ) -> Result<Vec<u8>, AppError> {
        let (address, session) = self.signed_in_server().await?;
        let http = &self.0.http;
        let response = http.file(&address, &session, file, version, ContentPurpose::Show);
        read_content(response.await?, LARGEST_COMPARED).await
    }

    /// Siehe [`Http::media_part`].
    pub(crate) async fn media_part(
        &self,
        file: MediaFile,
        first: u64,
        last: u64,
    ) -> Result<reqwest::Response, AppError> {
        let (address, session) = self.signed_in_server().await?;
        let http = &self.0.http;
        http.media_part(&address, &session, file, first, last).await
    }

    /// Speichert eine Datei aus einem Projekt, sonst wie [`Self::file_content`] und
    /// [`Self::save_attachment`].
    pub async fn save_file(
        &self,
        file: ObjectRef,
        version: Option<Id>,
        folder: &Path,
        name: &str,
    ) -> Result<String, AppError> {
        let (address, session) = self.signed_in_server().await?;
        let http = &self.0.http;
        let response = http.file(&address, &session, file, version, ContentPurpose::Save);
        download::save(response.await?, folder, name).await
    }

    /// Speichert etwas, das die Oberfläche schon hat, sonst wie
    /// [`Self::save_attachment`].
    pub async fn save_bytes(
        &self,
        content: &[u8],
        folder: &Path,
        name: &str,
    ) -> Result<String, AppError> {
        download::save_bytes(content, folder, name).await
    }

    /// Speichert eine Version eines Plugins, sonst wie [`Self::save_attachment`]. Ohne
    /// `file` alle Dateien als Archiv.
    pub async fn save_plugin_version(
        &self,
        plugin: Id,
        version: Id,
        file: Option<usize>,
        folder: &Path,
        name: &str,
    ) -> Result<String, AppError> {
        let (address, session) = self.signed_in_server().await?;
        let http = &self.0.http;
        let response = http.plugin_version(&address, &session, plugin, version, file);
        download::save(response.await?, folder, name).await
    }

    /// Lädt ein Bild von der Seite eines Plugins, damit die Oberfläche es zeigen kann.
    pub async fn plugin_image(&self, plugin: Id, image: ContentHash) -> Result<Vec<u8>, AppError> {
        let (address, session) = self.signed_in_server().await?;
        let response = self.0.http.plugin_image(&address, &session, plugin, image);
        read_content(response.await?, PluginImage::MAX_BYTES as usize).await
    }

    /// Der Server, mit dem die App gerade arbeitet, und die Anmeldung dort.
    pub(crate) async fn signed_in_server(&self) -> Result<(String, String), AppError> {
        let current = self.0.current.read().await;
        let address = current.addresses().into_iter().next();
        match (&current.saved, address) {
            (
                Saved::Server {
                    login: Some(login), ..
                },
                Some(address),
            ) => Ok((address, login.session.clone())),
            _ => Err(AppError::NotSignedIn),
        }
    }

    /// Meldet über Keycloak oder Ähnliches an. `open` öffnet die Adresse im normalen
    /// Browser des Systems.
    ///
    /// Wartet auf die Person und liefert `false`, wenn der Versuch abgebrochen oder
    /// durch einen neueren ersetzt wurde.
    pub async fn sign_in_with_browser(
        &self,
        open: impl FnOnce(&str) -> io::Result<()> + Send,
    ) -> Result<bool, AppError> {
        let addresses = self.signed_out_servers().await;
        let addresses = addresses.ok_or(AppError::InvalidRequest)?;
        let (keep_waiting, mut cancelled) = oneshot::channel();
        self.replace_browser_login(Some(keep_waiting));
        let starting = async {
            // Den Einmalcode kennt nur der Server, der ihn ausgestellt hat.
            let address = self.0.http.first_answering(&addresses).await;
            let login = BrowserLogin::start(&address).await?;
            Ok::<_, AppError>((address, login))
        };
        // Bis ein Server antwortet, kann es dauern. Nach einem Abbruch soll sich kein
        // Browser mehr öffnen.
        let (address, login) = tokio::select! {
            biased;
            _ = &mut cancelled => return Ok(false),
            started = starting => started?,
        };
        open(login.url()).map_err(AppError::Browser)?;
        let returned = tokio::select! {
            returned = login.returned() => returned?,
            _ = &mut cancelled => return Ok(false),
            () = tokio::time::sleep(BROWSER_LOGIN_LIMIT) => return Err(AppError::BrowserTimeout),
        };
        let result = self
            .redeem(&addresses, address, &returned.code, login.secret())
            .await;
        returned.show(matches!(result, Ok(true))).await;
        result
    }

    /// Hört auf, auf den Browser zu warten. Wer sich dort noch anmeldet, bleibt in
    /// der App abgemeldet.
    pub fn cancel_browser_login(&self) {
        self.replace_browser_login(None);
    }

    fn replace_browser_login(&self, new: Option<oneshot::Sender<()>>) {
        let waiting = &self.0.browser_login;
        *waiting.lock().unwrap_or_else(PoisonError::into_inner) = new;
    }

    /// Die Adressen des gewählten Servers, solange dort niemand angemeldet ist.
    async fn signed_out_servers(&self) -> Option<Vec<String>> {
        let current = self.0.current.read().await;
        match &current.saved {
            Saved::Server { login: None, .. } => Some(current.saved.addresses()),
            _ => None,
        }
    }

    /// Tauscht den Einmalcode gegen eine Sitzung und wechselt zu ihrem Konto.
    async fn redeem(
        &self,
        expected: &[String],
        address: String,
        code: &str,
        secret: &str,
    ) -> Result<bool, AppError> {
        // Während die Person im Browser war, kann sich hier etwas geändert haben.
        if self.signed_out_servers().await.as_deref() != Some(expected) {
            return Ok(false);
        }
        let body = serde_json::json!({ "code": code, "secret": secret });
        let request = ServerRequest {
            method: "POST".to_owned(),
            path: "api/oidc/app-session".to_owned(),
            body: Some(body.to_string()),
        };
        let reply = self.0.http.send(&address, None, request).await?;
        let session = reply.session.ok_or(AppError::BrowserLoginFailed)?;
        self.sign_in(address, session, None).await?;
        Ok(true)
    }

    /// Wechselt zum Konto von `session`, sobald es kein temporäres Passwort mehr
    /// hat. `address` ist die Adresse, bei der sich die Person angemeldet hat. Mit
    /// `unfinished` nur, wenn diese Anmeldung noch offen ist.
    async fn sign_in(
        &self,
        address: String,
        session: String,
        unfinished: Option<&str>,
    ) -> Result<(), AppError> {
        let account = self.0.http.account(&address, &session).await?;
        let mut current = self.0.current.write().await;
        if unfinished.is_some() && current.unfinished.as_deref() != unfinished {
            return Ok(());
        }
        let Some(account) = account else {
            if unfinished.is_none() {
                let saved = current.signed_out();
                self.0.replace(&mut current, saved, None)?;
                current.unfinished = Some(session);
            }
            return Ok(());
        };
        let login = Login { session, account };
        // Der alte Abgleich endet, bevor der neue dieselbe Datei öffnet. Klappt danach
        // etwas nicht, ist die App richtig abgemeldet und nicht nur halb.
        let saved = current.signed_out();
        self.0.replace(&mut current, saved, None)?;
        // Damit geht dann auch ein neuer Versuch.
        current.unfinished = unfinished.map(str::to_owned);
        let mut addresses = current.saved.addresses();
        addresses.retain(|known| *known != address);
        addresses.insert(0, address);
        let online = self.0.go_online(addresses, &login, None).await?;
        let mut saved = current.signed_out();
        if let Saved::Server { login: new, .. } = &mut saved {
            *new = Some(Box::new(login));
        }
        self.0.replace(&mut current, saved, Some(online))
    }

    /// `account` ist das Konto, mit dem die Oberfläche rechnet, bei allen
    /// Funktionen für Daten. So landet nach einem Wechsel nichts beim falschen.
    pub async fn load(&self, account: Option<Id>) -> Result<Answer, AppError> {
        let current = self.0.current.read().await;
        let (workspace, person, _) = self.0.workspace(&current, account)?;
        workspace.load(&person).await
    }

    /// Siehe [`Workspace::write`].
    pub async fn write(
        &self,
        account: Option<Id>,
        request: WriteRequest,
    ) -> Result<Answer, AppError> {
        let current = self.0.current.read().await;
        let (workspace, person, now) = self.0.workspace(&current, account)?;
        let answer = workspace.write(request, now, &person).await?;
        current.wake();
        Ok(answer)
    }

    /// Siehe [`Workspace::decide`].
    pub async fn decide(
        &self,
        account: Option<Id>,
        request: DecideRequest,
    ) -> Result<Answer, AppError> {
        let current = self.0.current.read().await;
        let (workspace, person, now) = self.0.workspace(&current, account)?;
        let answer = workspace.decide(request, now, &person).await?;
        current.wake();
        Ok(answer)
    }

    /// Löscht eine eigene Entscheidung, die nicht gilt. `decision` ist wie von
    /// [`ep_json::encode_decision`].
    pub async fn discard_rejected(
        &self,
        account: Option<Id>,
        decision: &str,
    ) -> Result<(), AppError> {
        let decision = decode_decision(decision).ok_or(AppError::InvalidRequest)?;
        let current = self.0.current.read().await;
        let (workspace, person, _) = self.0.workspace(&current, account)?;
        workspace
            .discard_rejected(&decision.decision, &person)
            .await
    }

    /// Löscht abgelehnte Änderungen.
    pub async fn discard_refused(
        &self,
        account: Option<Id>,
        changes: &BTreeSet<Id>,
    ) -> Result<(), AppError> {
        let current = self.0.current.read().await;
        let (workspace, ..) = self.0.workspace(&current, account)?;
        workspace.discard_refused(changes).await
    }

    /// Gleicht ab jetzt mit dem Server ab, der gerade antwortet. Nur aufrufen,
    /// wenn die Person das ausdrücklich bestätigt.
    pub async fn trust_new_server(&self) -> Result<(), AppError> {
        let mut current = self.0.current.write().await;
        let Current {
            saved:
                Saved::Server {
                    address,
                    login: Some(login),
                    ..
                },
            online: Some(online),
            ..
        } = &mut *current
        else {
            return Err(AppError::InvalidRequest);
        };
        online.workspace.store.forget_main_server().await?;
        // Was gerade geteilt wird, hat mit dem Abgleich nichts zu tun.
        let sharing = Some(Arc::clone(&online.sharing));
        *online = self
            .0
            .go_online(vec![address.clone()], login, sharing)
            .await?;
        self.0.announce(false);
        Ok(())
    }

    /// Wie es um den temporären Server steht. `None`, solange niemand angemeldet
    /// ist. Ändert sich etwas, meldet das auch [`Self::overview`].
    pub async fn temp_server(&self) -> Option<TempServerOverview> {
        let current = self.0.current.read().await;
        current.online.as_ref().map(|o| o.temp_server.overview())
    }

    /// Entscheidet, ob ein Gerät an diesem PC hereindarf. Das und
    /// [`Self::kick_all_devices`] darf, wer hier am PC sitzt.
    pub async fn decide_device(
        &self,
        device: Id,
        decision: DeviceDecision,
    ) -> Result<(), AppError> {
        self.at_temp_server(|temp_server| temp_server.decide(device, decision))
            .await
    }

    /// Lässt am temporären Server einen Browser herein oder schickt ihn weg.
    pub async fn decide_browser(&self, browser: Id, let_in: bool) -> Result<(), AppError> {
        self.at_temp_server(|temp_server| temp_server.decide_browser(browser, let_in))
            .await
    }

    /// Trennt alle, auch Browser. Wer wieder herein will, muss neu anfragen.
    pub async fn kick_all_devices(&self) -> Result<(), AppError> {
        self.at_temp_server(TempServer::kick_all).await
    }

    /// Dürfen andere Geräte den Hauptserver über dieses erreichen? Das fragt die
    /// Oberfläche immer zuerst die Person, denn es kostet ihr Datenvolumen. Nur der
    /// festgelegte PC tut es ungefragt, bis die Person es hier beendet.
    pub async fn allow_bridge(&self, allowed: bool) -> Result<(), AppError> {
        self.at_temp_server(|temp_server| {
            temp_server.allow_bridge(allowed);
            Ok(())
        })
        .await
    }

    /// Darf ein anderes Gerät diesen Tempshare über dieses online anbieten? Auch das kostet
    /// Datenvolumen, darum entscheidet die Person über jeden einzelnen.
    pub async fn allow_share(&self, device: Id, share: Id, allowed: bool) -> Result<(), AppError> {
        self.at_temp_server(|temp_server| {
            temp_server.allow_share(device, share, allowed);
            Ok(())
        })
        .await
    }

    /// Dürfen Browser im selben Netz den Hauptserver über diesen PC erreichen?
    pub async fn allow_browser_way(&self, allowed: bool) -> Result<(), AppError> {
        self.at_temp_server(|temp_server| temp_server.allow_browser_way(allowed))
            .await
    }

    /// Fragt den temporären Server noch einmal, etwa nach einer Ablehnung. Nur
    /// aufrufen, wenn die Person das möchte.
    pub async fn ask_temp_server(&self) -> Result<(), AppError> {
        self.at_temp_server(|temp_server| {
            temp_server.ask();
            Ok(())
        })
        .await
    }

    async fn at_temp_server(
        &self,
        act: impl FnOnce(&TempServer) -> Result<(), AppError>,
    ) -> Result<(), AppError> {
        let current = self.0.current.read().await;
        let online = current.online.as_ref().ok_or(AppError::NotSignedIn)?;
        act(&online.temp_server)
    }

    /// Was ohne Server auf diesem Rechner liegt.
    pub async fn load_local(&self) -> Result<Answer, AppError> {
        self.0.local.load(&Person::default()).await
    }

    /// Übergibt ausgewählte Projekte dieses Rechners an das angemeldete Konto.
    ///
    /// Danach stehen sie hier unter den gelöschten. Bricht es dazwischen ab,
    /// sind sie an beiden Stellen, und ein zweiter Versuch legt nichts doppelt an.
    pub async fn hand_over(&self, projects: &BTreeSet<Id>) -> Result<(), AppError> {
        let current = self.0.current.read().await;
        let (Some(online), Some(login)) = (&current.online, current.login()) else {
            return Err(AppError::InvalidRequest);
        };
        let local = &self.0.local;
        loop {
            let changes = local.for_target(projects, &online.workspace).await?;
            for change in &changes {
                let is_stock = change.object == StockItem::object(change.object.object);
                let area = if is_stock {
                    Area::Material
                } else {
                    Area::Projects
                };
                // Sonst lehnte der Server sie erst ab, wenn sie hier weg sind. Und
                // ohne das Recht zu lesen sähe die Person sie danach nie wieder.
                for needed in [area.write(), area.read()] {
                    if !login.account.may(needed) {
                        return Err(AppError::MissingPermission(needed));
                    }
                }
            }
            online.workspace.take(changes).await?;
            current.wake();
            let known = online.workspace.known_ids().await?;
            let is_known = |id| known.contains(&id);
            // Kam inzwischen etwas dazu, geht auch das noch mit.
            if local
                .remove_projects(projects, is_known, local_time())
                .await?
            {
                break;
            }
        }
        self.0.announce(true);
        Ok(())
    }

    /// Wartet, bis sich beim Teilen seit `seen` etwas geändert hat. Bei 0 kommt
    /// die Antwort sofort.
    pub async fn shares(&self, seen: u64) -> Result<ShareOverview, AppError> {
        let mut overview = self.sharing(ShareClient::overview).await?;
        // Scheitert, sobald sich die Person abmeldet.
        let now = overview.wait_for(|now| now.version != seen).await;
        now.map(|now| now.clone())
            .map_err(|_| AppError::NotSignedIn)
    }

    /// Merkt sich, was die Person im Fenster des Systems ausgewählt hat. Die
    /// Oberfläche erfährt nur Namen und Größen und kann nur das teilen.
    pub async fn choose_files(&self, paths: Vec<PathBuf>) -> Result<ChosenFiles, AppError> {
        let current = self.0.current.read().await;
        let online = current.online.as_ref().ok_or(AppError::NotSignedIn)?;
        Ok(online.sharing.shares.choose(paths).await?)
    }

    /// Teilt die Auswahl `chosen`, siehe [`ChosenFiles::id`].
    pub async fn share(
        &self,
        chosen: &str,
        password: Option<String>,
        duration: Duration,
    ) -> Result<temp_share::Link, AppError> {
        Ok(self
            .sharing(|shares| shares.share(chosen, password, duration))
            .await??)
    }

    pub async fn extend_share(
        &self,
        link: temp_share::Link,
        duration: Duration,
    ) -> Result<(), AppError> {
        self.sharing(|shares| shares.extend(link, duration)).await
    }

    /// Bittet darum, einen Tempshare über ein anderes Gerät online anbieten zu dürfen.
    pub async fn offer_online(&self, link: temp_share::Link) -> Result<(), AppError> {
        self.sharing(|shares| shares.ask_online(link)).await
    }

    /// Beendet das Teilen, falls es noch läuft, und nimmt es aus der Liste.
    pub async fn end_share(&self, link: temp_share::Link) -> Result<(), AppError> {
        self.sharing(|shares| shares.remove(link)).await
    }

    /// Bräche beim Beenden der App etwas ab?
    pub fn is_sharing(&self) -> bool {
        self.0
            .sharing()
            .is_some_and(|sharing| sharing.shares.is_busy())
    }

    /// Lädt gerade jemand etwas von diesem Rechner oder über ihn, oder kommt hier etwas an?
    pub async fn is_loading(&self) -> bool {
        if self.0.receiver.is_loading() {
            return true;
        }
        let current = self.0.current.read().await;
        let online = current.online.as_ref();
        online.is_some_and(|online| {
            online.sharing.shares.is_loading() || online.temp_server.is_loading()
        })
    }

    /// Siehe [`ShareClient::ask_to_close`].
    pub fn ask_to_close(&self, asks: bool) -> bool {
        self.0
            .sharing()
            .is_some_and(|sharing| sharing.shares.ask_to_close(asks))
    }

    /// Siehe [`Receiver::overview`]. Alles zum Empfangen geht ohne Konto und gehört
    /// deshalb zum Rechner.
    pub async fn received(&self, seen: u64, downloads: &Path) -> Received {
        self.0.receiver.overview(seen, downloads).await
    }

    /// Siehe [`Receiver::use_folder`].
    pub fn receive_into(&self, folder: PathBuf) -> Result<(), AppError> {
        self.0.receiver.use_folder(folder)
    }

    /// Siehe [`Receiver::receive`].
    pub async fn receive(
        &self,
        request: ReceiveRequest,
        downloads: &Path,
    ) -> Result<ReceiveAnswer, AppError> {
        self.0.receiver.receive(request, downloads).await
    }

    /// Siehe [`Receiver::act`].
    pub async fn act_on_received(&self, id: &str, action: ReceivedAction) -> Result<(), AppError> {
        self.0.receiver.act(id, action).await
    }

    async fn sharing<T>(&self, use_it: impl FnOnce(&ShareClient) -> T) -> Result<T, AppError> {
        let current = self.0.current.read().await;
        let online = current.online.as_ref().ok_or(AppError::NotSignedIn)?;
        Ok(use_it(&online.sharing.shares))
    }
}

impl Current {
    fn login(&self) -> Option<&Login> {
        match &self.saved {
            Saved::Server { login, .. } => login.as_deref(),
            _ => None,
        }
    }

    /// Dieselbe Wahl ohne Anmeldung.
    fn signed_out(&self) -> Saved {
        let mut saved = self.saved.clone();
        if let Saved::Server { login, .. } = &mut saved {
            *login = None;
        }
        saved
    }

    /// Wohin Anfragen gehen. Mit laufendem Abgleich genau zu dem Server, mit dem er
    /// arbeitet, sonst zum ersten, der antwortet.
    fn addresses(&self) -> Vec<String> {
        match &self.online {
            Some(online) => vec![online.sync.status().borrow().address.clone()],
            None => self.saved.addresses(),
        }
    }

    fn wake(&self) {
        if let Some(online) = &self.online {
            online.sync.wake();
        }
    }

    fn place(&self) -> Place {
        let (address, servers, login) = match &self.saved {
            Saved::Undecided => return Place::Undecided,
            Saved::Local => return Place::Local,
            Saved::Server {
                address,
                servers,
                login,
            } => (address, servers, login),
        };
        let (Some(login), Some(online)) = (login, &self.online) else {
            return Place::SignedOut {
                server: address.clone(),
                servers: servers.clone(),
            };
        };
        // Eine Kopie, denn `borrow` hält den Abgleich an. Holt dieser Faden den Zustand
        // dabei ein zweites Mal, wartet er vielleicht für immer.
        let status = online.sync.status().borrow().clone();
        let (link, problem) = describe(&status);
        Place::SignedIn {
            server: status.address,
            servers: status.servers,
            is_provisional: status.is_provisional,
            on_second: status.on_second.iter().map(Id::to_string).collect(),
            id: login.account.id.clone(),
            name: login.account.name.clone(),
            is_admin: login.account.is_admin,
            permissions: login.account.permissions.clone(),
            projects: login.account.projects.clone(),
            link,
            problem,
            temp_server: Box::new(online.temp_server.overview().into()),
        }
    }
}

impl Shared {
    fn announce(&self, has_new_data: bool) {
        self.changes.send_modify(|counters| {
            counters.version += 1;
            counters.data += u64::from(has_new_data);
        });
    }

    /// `None`, solange niemand angemeldet ist.
    fn sharing(&self) -> Option<Arc<Sharing>> {
        let sharing = &self.sharing;
        sharing
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .upgrade()
    }

    fn replace(
        &self,
        current: &mut Current,
        saved: Saved,
        online: Option<Online>,
    ) -> Result<(), AppError> {
        saved.save(&self.folder)?;
        *current = Current {
            saved,
            online,
            unfinished: None,
        };
        self.announce(true);
        Ok(())
    }

    fn workspace<'a>(
        &'a self,
        current: &'a Current,
        account: Option<Id>,
    ) -> Result<(&'a Workspace, Person, WallTime), AppError> {
        match (&current.online, current.login()) {
            (Some(online), Some(login)) if account == Some(online.workspace.author) => {
                Ok((&online.workspace, login.account.person(), online.now()))
            }
            (None, _) if account.is_none() => Ok((&self.local, Person::default(), local_time())),
            _ => Err(AppError::OtherAccount),
        }
    }

    /// Öffnet den Speicher des Kontos und beginnt den Abgleich.
    ///
    /// `addresses` sind alle bekannten. Mit der ersten beginnt er. `sharing` läuft
    /// weiter, falls es das schon gibt.
    async fn go_online(
        self: &Arc<Self>,
        addresses: Vec<String>,
        login: &Login,
        sharing: Option<Arc<Sharing>>,
    ) -> Result<Online, AppError> {
        let author = login.account.id().ok_or(AppError::NoPlanner)?;
        let store = open_store(&self.folder, &format!("event-planner-{author}.db")).await?;
        let key = device_key(&store).await?;
        let device = key.public().id();
        let first = addresses.first().ok_or(AppError::InvalidRequest)?;
        let sharing = match sharing {
            Some(sharing) => sharing,
            None => {
                let way = Arc::new(self.way.clone());
                let shares = ShareClient::start_over(first, login.session.clone(), way)?;
                let network = Arc::clone(&self.network);
                let name = login.account.name.clone();
                let direct = DirectShare::start(shares.direct(), network, author, name);
                Arc::new(Sharing { shares, direct })
            }
        };
        *self.sharing.lock().unwrap_or_else(PoisonError::into_inner) = Arc::downgrade(&sharing);
        let settings = Settings {
            addresses,
            session: login.session.clone(),
            times: self.times,
        };
        let (detour, bridge) = watch::channel(None);
        let ways = Ways {
            direct: self.network.way(),
            detour: bridge.clone(),
        };
        let sync = SyncClient::start_over(store.clone(), settings, ways).await?;
        // Erst jetzt, denn ohne neuen Abgleich gilt der bisherige Umweg weiter.
        self.way.follow(bridge);
        let (small_files, bridge) = watch::channel(None);
        self.way.follow_for_files(bridge, sync.status());
        let shared = Arc::downgrade(self);
        let temp_server = TempServer::start(Setup {
            store: store.clone(),
            key,
            account: author,
            main_server: sync.status(),
            network: Arc::clone(&self.network),
            detour,
            small_files,
            http: self.http.clone(),
            times: self.times,
            website: self.website.clone(),
            shares: sharing.shares.at_temp_server(),
            guest_shares: sharing.direct.guests(),
            file: self.folder.join(format!("lokale-geraete-{author}.json")),
            browser_way_file: self.folder.join(format!("browser-weg-{author}.json")),
            on_change: Box::new(move |has_new_data| {
                if let Some(shared) = shared.upgrade() {
                    shared.announce(has_new_data);
                }
            }),
        });
        let workspace = Workspace {
            store,
            device,
            author,
        };
        let watching = tokio::spawn(watch_sync(
            Arc::downgrade(self),
            workspace.clone(),
            sync.status(),
            self.http.clone(),
            login.session.clone(),
        ));
        Ok(Online {
            workspace,
            sync,
            sharing,
            temp_server,
            watching,
        })
    }

    /// Merkt sich beide Hauptserver für die Zeit, in der niemand angemeldet ist.
    async fn save_servers(&self, session: &str, new: &[String]) {
        let mut current = self.current.write().await;
        if current.login().is_none_or(|login| login.session != session) {
            return;
        }
        if let Saved::Server { servers, .. } = &mut current.saved
            && servers != new
        {
            *servers = new.to_vec();
            // Klappt es nicht, stehen sie weiter in der Serverliste des Kontos.
            let _ = current.saved.save(&self.folder);
        }
    }

    /// Übernimmt neue Rechte und Namen des Kontos, das mit `session` angemeldet ist.
    async fn update_account(&self, session: &str, new: SavedAccount) {
        let mut current = self.current.write().await;
        let Saved::Server {
            login: Some(login), ..
        } = &mut current.saved
        else {
            return;
        };
        // Inzwischen kann sich jemand anderes angemeldet haben.
        if login.session != session || login.account.id != new.id || login.account == new {
            return;
        }
        let SavedAccount { .. } = std::mem::replace(&mut login.account, new);
        // Klappt es nicht, fragt die App beim nächsten Start einfach neu.
        let _ = current.saved.save(&self.folder);
        self.announce(true);
    }
}

/// Meldet der Oberfläche, was sich beim Abgleich tut, und hält Rechte, Namen und
/// Ausweis aktuell.
async fn watch_sync(
    shared: Weak<Shared>,
    workspace: Workspace,
    mut status: watch::Receiver<Status>,
    http: Http,
    session: String,
) {
    let mut revision = 0;
    let mut was_online = false;
    let mut next_check = regular_checks();
    loop {
        let is_check = tokio::select! {
            changed = status.changed() => match changed {
                Ok(()) => false,
                Err(_) => return,
            },
            _ = next_check.tick() => true,
        };
        let (is_connected, new_revision, is_online, address, servers) = {
            let status = status.borrow_and_update();
            let is_connected = matches!(status.link, client::Link::Online);
            // Manchmal läuft über einen Umweg nur der Abgleich, keine andere Anfrage.
            let is_online = is_connected && !status.is_sync_only;
            (
                is_connected,
                status.revision,
                is_online,
                status.address.clone(),
                status.servers.clone(),
            )
        };
        if !is_check {
            let Some(shared) = shared.upgrade() else {
                return;
            };
            shared.announce(new_revision != revision);
        }
        revision = new_revision;
        if is_connected
            && let Some(shared) = shared.upgrade()
            && let Some(online) = &shared.current.read().await.online
        {
            // Geteilt wird immer über den Server, mit dem auch der Abgleich arbeitet.
            let _ = online.sharing.shares.use_server(&address);
            if is_online && !was_online {
                online.sharing.shares.wake();
            }
        }
        if is_check || (is_online && !was_online) {
            // Eine Anfrage kann lange dauern. Hielte sie `shared` fest, liefen Abgleich
            // und temporärer Server nach dem Schließen weiter.
            let account = http.account(&address, &session).await;
            let Some(shared) = shared.upgrade() else {
                return;
            };
            // Ohne Netz bleibt der letzte bekannte Stand.
            if let Ok(Some(account)) = account {
                shared.update_account(&session, account).await;
            }
            drop(shared);
            // Klappt es nicht, gilt der bisherige Ausweis bis zu seinem Ablauf.
            let Workspace { store, author, .. } = &workspace;
            let _ = pass::refresh(&http, store, *author, &address, &session).await;
        }
        if is_online && !was_online {
            let Some(shared) = shared.upgrade() else {
                return;
            };
            shared.save_servers(&session, &servers).await;
            next_check.reset_after(FIRST_CHECK);
        }
        was_online = is_online;
    }
}

/// Holt Versäumtes nicht nach. Sonst fragte die App nach dem Ruhezustand den Server
/// hundertfach ohne Pause.
fn regular_checks() -> Interval {
    let mut checks = interval(CHECK_EVERY);
    checks.set_missed_tick_behavior(MissedTickBehavior::Delay);
    checks
}

/// Kein Netz zu haben, ist kein Fehler und braucht keine Erklärung.
fn describe(status: &Status) -> (Link, Option<String>) {
    match &status.link {
        client::Link::Connecting => (Link::Connecting, None),
        // Fast alles außer dem Abgleich wartet dann. Was die Oberfläche dazu sagt, steht in
        // `BridgeState`, und welche Dateien trotzdem gehen, in `TempServer::file_limit`.
        client::Link::Online if status.is_sync_only => (Link::Offline, None),
        client::Link::Online => (Link::Online, None),
        client::Link::Offline(problem) | client::Link::Stopped(problem) => match &**problem {
            Problem::Unreachable(_) | Problem::Lost => (Link::Offline, None),
            Problem::NotSignedIn | Problem::Fault(Fault::NotSignedIn) => (Link::Expired, None),
            // Das kann nur Server 2 sein. Mit Server 1 geht es weiter wie bisher.
            Problem::OtherServer if matches!(status.link, client::Link::Offline(_)) => {
                (Link::Offline, None)
            }
            Problem::OtherServer => (Link::OtherServer, None),
            problem => (Link::Failing, Some(format!("{problem}."))),
        },
    }
}

/// Wer nur `planer.example.com` eintippt, meint die verschlüsselte Adresse.
fn with_scheme(text: &str) -> String {
    let text = text.trim();
    if text.contains("://") {
        text.to_owned()
    } else {
        format!("https://{text}")
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;
    use tokio::time::{advance, timeout};

    use super::*;

    #[tokio::test(start_paused = true)]
    async fn missed_checks_are_not_made_up_for() {
        let mut checks = regular_checks();
        checks.tick().await;
        advance(100 * CHECK_EVERY).await;
        checks.tick().await;
        let next = timeout(CHECK_EVERY / 2, checks.tick()).await;
        assert!(next.is_err());
    }

    /// Mit Anmeldung bei einem Server, der nicht antwortet.
    async fn signed_in(folder: &TempDir) -> Backend {
        let account = Id::from_u128(7);
        let saved = serde_json::json!({ "Server": {
            "address": "http://127.0.0.1:9",
            "login": {
                "session": "cookie=erfunden",
                "account": {
                    "id": account.to_string(),
                    "name": "Kim",
                    "is_admin": false,
                    "permissions": [],
                    "names": {},
                },
            },
        }});
        std::fs::write(folder.path().join("verbindung.json"), saved.to_string()).unwrap();
        Backend::open(folder.path(), WebFiles::default())
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn window_can_close_while_the_account_changes() {
        let folder = TempDir::new().unwrap();
        let backend = signed_in(&folder).await;
        // So lange wie ein Wechsel des Kontos.
        let mut current = backend.0.current.write().await;
        assert!(!backend.is_sharing());
        assert!(!backend.ask_to_close(true));
        assert!(backend.ask_to_close(true));
        // Danach gibt es nichts mehr, was abbräche.
        current.online = None;
        assert!(!backend.ask_to_close(true));
    }
}
