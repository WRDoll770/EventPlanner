//! Wer angemeldet ist und ob der Hauptserver erreichbar ist.

use std::{collections::BTreeSet, time::Duration};

use ep_core::{ChatTarget, Id, Permission, PermissionSet, ProjectAccesses};
use ep_web_store::{RightsByProject, app::TempServer, is_desktop_app};
use leptos::{ev, prelude::*, task::spawn_local};

use crate::{
    api::{self, SessionInfo, backups::BackupReport},
    browser::sleep,
    servers,
};

// Diese Namen stehen im Speicher des Browsers. Dort steht nie ein Geheimnis: Die
// Sitzung liegt in einem Cookie, das die Seite nicht lesen kann.
const ACCOUNT_ID: &str = "account-id";
const ACCOUNT_NAME: &str = "account-name";
const ACCOUNT_IS_ADMIN: &str = "account-is-admin";
/// Die Namen der Rechte, getrennt durch Leerzeichen.
const ACCOUNT_RIGHTS: &str = "account-rights";
/// Siehe [`RightsByProject`].
const ACCOUNT_PROJECTS: &str = "account-projects";
/// Gesetzt, wenn es unter dieser Adresse nur die Website gibt.
const NO_SERVER: &str = "no-server";
/// Wann zuletzt jemand abgemeldet wurde. Andere Tabs erfahren es dadurch.
const SIGNED_OUT: &str = "signed-out";

/// So oft fragt die Seite nach, ob sich die Rechte geändert haben.
const RECHECK_EVERY: Duration = Duration::from_secs(30);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Account {
    pub id: Id,
    pub name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Connection {
    /// Die Website läuft für sich allein, ohne Hauptserver und Konto.
    NoServer,
    Connecting,
    /// Änderungen gehen sofort in beide Richtungen.
    Online,
    Offline,
    /// Der Server ist erreichbar, kennt die Anmeldung aber nicht mehr.
    Expired,
    /// Unter der Adresse antwortet ein anderer Server als bisher.
    OtherServer,
    /// Der Abgleich scheitert an etwas anderem, siehe [`Session::problem`].
    Failing,
}

impl Connection {
    /// Warum gerade nichts geht, das nur der Server kann. `None`, wenn es geht.
    pub fn obstacle(self) -> Option<&'static str> {
        match self {
            Self::Online => None,
            Self::NoServer => Some(
                "Hier gibt es keinen Server, und ohne ihn gibt es keine Konten. Alles liegt nur \
                 auf diesem Gerät.",
            ),
            Self::Connecting => Some("Die Verbindung zum Server wird gerade aufgebaut."),
            Self::Offline => Some(
                "Du bist offline. Konten und Rechte ändert nur der Server, damit eine Änderung \
                 sofort überall gilt. Sobald die Verbindung wieder steht, geht es hier weiter.",
            ),
            Self::Expired => Some("Bitte melde dich neu an."),
            Self::OtherServer | Self::Failing => {
                Some("Der Abgleich mit dem Server ist gestört. Oben steht, woran es liegt.")
            }
        }
    }
}

/// Sitzung, mit der die Seite gerade arbeitet. Das Konto wechselt nur durch
/// Neuladen, damit nie Daten zweier Konten durcheinandergeraten.
#[derive(Clone, Copy)]
pub struct Session {
    account: StoredValue<Option<Account>>,
    /// Entscheidet nur, was die Seite anbietet. Jede Anfrage prüft der Server.
    pub is_admin: RwSignal<bool>,
    /// Nur für [`Self::may`].
    permissions: RwSignal<PermissionSet>,
    /// Projekte, in denen etwas anderes gilt. Nur für [`Self::may_in`].
    accesses: RwSignal<ProjectAccesses>,
    pub connection: RwSignal<Connection>,
    /// Mit dieser Adresse arbeitet die Seite gerade. Die Desktop-App nennt sie erst
    /// nach dem Start.
    pub server: RwSignal<String>,
    /// Adressen beider Hauptserver, zuerst die von Server 1. Leer, solange nur einer
    /// bekannt ist.
    pub servers: RwSignal<Vec<String>>,
    /// Kann diese Seite ohne neue Anmeldung zum anderen Hauptserver wechseln?
    pub can_switch: RwSignal<bool>,
    /// Springt gerade Server 2 ein? Dann ist nichts endgültig.
    pub is_provisional: RwSignal<bool>,
    /// Einträge, die bisher nur Server 2 hat, siehe
    /// [`Snapshot::saved_on_second`](ep_web_store::Snapshot::saved_on_second).
    pub on_second: RwSignal<BTreeSet<Id>>,
    /// Woran der Abgleich scheitert, falls die Person davon wissen muss.
    pub problem: RwSignal<Option<String>>,
    /// Nur in der Desktop-App. Im Browser bleibt es beim Hauptserver.
    pub temp_server: RwSignal<TempServer>,
    /// Bis zu dieser Größe gehen Dateien über das Gerät einer anderen Person, während
    /// alles andere auf eigenes Internet wartet. `None`, wenn es darüber keine gibt.
    pub file_limit: RwSignal<Option<u64>>,
    /// Nur bei Admins und erst, wenn der Server geantwortet hat.
    pub backups: RwSignal<Option<BackupReport>>,
}

impl Session {
    /// Nimmt der Server gerade Dateien an? Solange Server 2 einspringt, tut er das
    /// nicht.
    pub fn can_upload(&self) -> bool {
        self.connection.get() == Connection::Online && !self.is_provisional.get()
    }

    /// Liegen Dateien aus Projekten ganz ohne Server auf diesem Rechner? Das kann nur
    /// die Desktop-App.
    pub fn keeps_files(&self) -> bool {
        self.connection.get() == Connection::NoServer && is_desktop_app()
    }

    /// Kommt eine Datei dieser Größe gerade vom Server hierher?
    pub fn can_load(&self, size: u64) -> bool {
        self.connection.get() == Connection::Online
            || self.file_limit.get().is_some_and(|limit| size <= limit)
    }

    /// Kommen Dateien dieses Projekts gerade vom temporären Server?
    pub fn loads_from_pc(&self, project: Id) -> bool {
        self.temp_server
            .with(|temp_server| temp_server.files.contains(&project.to_string()))
    }

    /// Hat er davon auch, was seit dem Ausfall dazukam?
    pub fn loads_new_from_pc(&self, project: Id) -> bool {
        self.temp_server
            .with(|temp_server| temp_server.new_files.contains(&project.to_string()))
    }

    /// Geht eine Datei dieser Größe gerade über den temporären Server ins Projekt, weil der
    /// Hauptserver sie nicht annimmt? Dafür muss die Person hier auch lesen dürfen.
    pub fn sends_to_pc(&self, project: Id, size: u64) -> bool {
        self.loads_new_from_pc(project)
            && self.may_in(project, Permission::ReadFiles)
            && self.may_in(project, Permission::WriteFiles)
            && !self.can_send(size)
    }

    /// Gehen Dateien an Nachrichten dorthin gerade über den temporären Server? Er hat nur,
    /// was seit dem Ausfall dazukam.
    pub fn has_chat_files_at_pc(&self, target: ChatTarget) -> bool {
        self.temp_server.with(|temp_server| match target {
            ChatTarget::Project(id) => temp_server.chat_files.contains(&id.to_string()),
            ChatTarget::Person(id) => temp_server.direct_files.contains(&id.to_string()),
        })
    }

    /// Geht eine Datei dieser Größe an einer Nachricht gerade über den temporären Server,
    /// weil der Hauptserver sie nicht annimmt?
    pub fn sends_chat_to_pc(&self, target: ChatTarget, size: u64) -> bool {
        self.has_chat_files_at_pc(target) && !self.can_send(size)
    }

    /// Gehen neue Dateien der GDTF-Ablage und von Plugins gerade über den temporären Server?
    /// Er hat nur, was seit dem Ausfall dazukam.
    pub fn has_libraries_at_pc(&self) -> bool {
        self.temp_server
            .with(|temp_server| temp_server.has_libraries)
    }

    /// Geht eine Datei dieser Größe gerade über den temporären Server in die GDTF-Ablage,
    /// weil der Hauptserver sie nicht annimmt?
    pub fn sends_gdtf_to_pc(&self, size: u64) -> bool {
        self.has_libraries_at_pc() && !self.can_send(size)
    }

    /// Ebenso für Dateien und Bilder von Plugins. Über ein anderes Gerät gehen sie nicht
    /// zum Hauptserver.
    pub fn sends_plugins_to_pc(&self) -> bool {
        self.has_libraries_at_pc() && !self.can_upload()
    }

    /// Wie [`Self::can_upload`], für eine Datei dieser Größe.
    pub fn can_send(&self, size: u64) -> bool {
        self.can_load(size) && !self.is_provisional.get()
    }

    /// Legt die App eine Datei dieser Größe selbst ab, weil sie nicht zum Hauptserver kann?
    /// Ohne `project` ist sie für die GDTF-Ablage. Die gibt es ganz ohne Server nicht.
    pub fn keeps_file(&self, project: Option<Id>, size: u64) -> bool {
        match project {
            Some(project) => self.keeps_files() || self.sends_to_pc(project, size),
            None => self.sends_gdtf_to_pc(size),
        }
    }

    /// Was für Dateien gilt, solange alles andere auf eigenes Internet wartet.
    pub fn limit_hint(&self) -> Option<String> {
        let limit = megabytes_limit(self.file_limit.get()?);
        let uploads = if self.is_provisional.get() {
            " Hochladen geht erst wieder, wenn Server 1 zurück ist."
        } else {
            ""
        };
        Some(format!(
            "Du arbeitest über ein anderes Gerät. Dateien bis {limit} gehen darüber, größere \
             warten, bis dieses Gerät selbst Internet hat.{uploads}"
        ))
    }

    /// Warum eine Datei dieser Größe gerade wartet, obwohl kleinere gehen.
    pub fn too_large(&self, size: u64) -> Option<String> {
        let limit = self.file_limit.get().filter(|limit| size > *limit)?;
        let limit = megabytes_limit(limit);
        Some(format!(
            "Größer als {limit}. Geht, sobald dieses Gerät selbst Internet hat."
        ))
    }

    /// `None` heißt, dass es keinen Server gibt.
    pub fn start(account: Option<Account>) -> Self {
        if account.is_some() {
            // Nach dem Abmelden soll auch in anderen Tabs nichts mehr zu sehen sein.
            let _ = window_event_listener(ev::storage, move |event| {
                if event.key().as_deref() == Some(SIGNED_OUT) {
                    let _ = window().location().reload();
                }
            });
        }
        Self {
            connection: RwSignal::new(match account {
                Some(_) => Connection::Connecting,
                None => Connection::NoServer,
            }),
            server: RwSignal::new(if is_desktop_app() {
                String::new()
            } else {
                servers::own()
            }),
            servers: RwSignal::default(),
            // In der Desktop-App gilt die Anmeldung immer für beide.
            can_switch: RwSignal::new(is_desktop_app()),
            is_provisional: RwSignal::new(false),
            on_second: RwSignal::default(),
            is_admin: RwSignal::new(account.is_some() && read(ACCOUNT_IS_ADMIN).is_some()),
            permissions: RwSignal::new(remembered_permissions()),
            accesses: RwSignal::new(remembered_projects().accesses()),
            account: StoredValue::new(account),
            problem: RwSignal::new(None),
            temp_server: RwSignal::new(TempServer::default()),
            file_limit: RwSignal::new(None),
            backups: RwSignal::new(None),
        }
    }

    pub fn account(self) -> Option<Account> {
        self.account.get_value()
    }

    pub fn account_id(self) -> Option<Id> {
        self.account().map(|account| account.id)
    }

    /// Darf die Person das, soweit die Seite weiß? Ohne Server gibt es keine Rechte,
    /// dann geht alles. Entscheidet nur, was die Seite anbietet.
    pub fn may(self, permission: Permission) -> bool {
        self.account.with_value(Option::is_none)
            || self.is_admin.get()
            || self.permissions.read().contains(permission)
    }

    /// Wie [`Self::may`], aber in diesem Projekt.
    pub fn may_in(self, project: Id, permission: Permission) -> bool {
        self.account.with_value(Option::is_none) || self.is_admin.get() || {
            let access = self.accesses.read().get(project);
            let general = self.permissions.get();
            access.permissions(general).contains(permission)
        }
    }

    /// Hat die Person dieses Recht wenigstens in einem Projekt ausdrücklich?
    pub fn may_in_some_project(self, permission: Permission) -> bool {
        let accesses = self.accesses.read();
        let mut permissions = accesses
            .iter()
            .map(|(_, access)| access.permissions(PermissionSet::EMPTY));
        permissions.any(|permissions| permissions.contains(permission))
    }

    /// Gibt es Projekte, in denen der Person dieses Recht fehlt?
    pub fn lacks_somewhere(self, permission: Permission) -> bool {
        !self.may(permission) || {
            let accesses = self.accesses.read();
            let mut projects = accesses.iter();
            !self.is_admin.get() && projects.any(|(project, _)| !self.may_in(project, permission))
        }
    }

    /// Darf die Person in diesem Projekt Rechte vergeben?
    pub fn manages(self, project: Id) -> bool {
        self.account.with_value(Option::is_some)
            && (self.is_admin.get() || self.accesses.read().get(project).is_owner)
    }

    /// Hält Rechte und Adminrolle aktuell, solange die Seite offen ist. Ein Admin
    /// kann sie jederzeit ändern.
    pub fn follow(self) {
        // Die Desktop-App fragt selbst nach, siehe `desktop.rs`.
        if self.account.with_value(Option::is_none) || is_desktop_app() {
            return;
        }
        let ask = move || {
            spawn_local(async move {
                self.recheck().await;
            });
        };
        // Beim Verbinden fragt schon der Abgleich.
        spawn_local(async move {
            loop {
                sleep(RECHECK_EVERY).await;
                if self.connection.get_untracked() == Connection::Online {
                    ask();
                }
            }
        });
    }

    /// Fragt den Server nach den eigenen Rechten. Nötig, wenn die Person gerade selbst
    /// etwas daran geändert haben kann.
    pub async fn recheck(self) {
        // Die Desktop-App fragt selbst nach, siehe `desktop.rs`.
        if is_desktop_app() {
            return;
        }
        if let Ok(info) = api::session().await
            && Some(info.account.id) == self.account_id()
            && !info.needs_new_password
        {
            self.update(&info);
        }
    }

    /// Gibt es hier „Kurz teilen“?
    pub fn may_share(self) -> bool {
        self.account.with_value(Option::is_some) && self.may(Permission::ShareTemporarily)
    }

    /// Übernimmt, was der Server über das Konto sagt.
    pub fn update(self, info: &SessionInfo) {
        remember(
            &info.account,
            info.is_admin,
            info.permissions,
            &info.projects,
        );
        self.set_rights(info.is_admin, info.permissions, &info.projects);
    }

    pub fn set_rights(
        self,
        is_admin: bool,
        permissions: PermissionSet,
        projects: &RightsByProject,
    ) {
        // Sonst baute jede Nachfrage die Seite neu auf.
        if self.is_admin.get_untracked() != is_admin {
            self.is_admin.set(is_admin);
        }
        if self.permissions.get_untracked() != permissions {
            self.permissions.set(permissions);
        }
        let accesses = projects.accesses();
        if *self.accesses.read_untracked() != accesses {
            self.accesses.set(accesses);
        }
    }
}

/// Eine Grenze in ganzen Megabyte, zum Beispiel „10 MB“.
pub fn megabytes_limit(bytes: u64) -> String {
    format!("{} MB", bytes / 1_000_000)
}

pub fn use_session() -> Session {
    expect_context()
}

/// Merkt sich das Konto, damit die Seite auch ohne Netz startet.
pub fn remember(
    account: &Account,
    is_admin: bool,
    permissions: PermissionSet,
    projects: &RightsByProject,
) {
    let codes: Vec<_> = permissions.iter().map(Permission::code).collect();
    write(ACCOUNT_RIGHTS, Some(&codes.join(" ")));
    write(ACCOUNT_PROJECTS, Some(&projects.to_json()));
    write(ACCOUNT_IS_ADMIN, is_admin.then_some("1"));
    write(ACCOUNT_ID, Some(&account.id.to_string()));
    write(ACCOUNT_NAME, Some(&account.name));
    write(NO_SERVER, None);
}

/// Weiß die Seite noch nichts, bietet sie alles an. Ablehnen kann dann der Server.
fn remembered_permissions() -> PermissionSet {
    match read(ACCOUNT_RIGHTS) {
        Some(codes) => codes.split(' ').filter_map(Permission::from_code).collect(),
        None => Permission::ALL.into_iter().collect(),
    }
}

fn remembered_projects() -> RightsByProject {
    read(ACCOUNT_PROJECTS)
        .and_then(|text| RightsByProject::from_json(&text))
        .unwrap_or_default()
}

/// Beim nächsten Start ist wieder die Anmeldung nötig. Die Einträge bleiben.
pub fn forget() {
    write(ACCOUNT_ID, None);
    write(ACCOUNT_NAME, None);
    write(ACCOUNT_IS_ADMIN, None);
    write(ACCOUNT_RIGHTS, None);
    write(ACCOUNT_PROJECTS, None);
}

/// Wie [`forget`], beendet aber auch die Arbeit in den anderen Tabs.
pub fn forget_everywhere() {
    forget();
    write(SIGNED_OUT, Some(&js_sys::Date::now().to_string()));
}

/// In der Desktop-App weiß die App, wer angemeldet ist.
pub fn remembered() -> Option<Account> {
    if is_desktop_app() {
        return None;
    }
    Some(Account {
        id: read(ACCOUNT_ID)?.parse().ok()?,
        name: read(ACCOUNT_NAME)?,
    })
}

pub fn remember_no_server() {
    write(NO_SERVER, Some("1"));
}

pub fn has_no_server() -> bool {
    read(NO_SERVER).is_some()
}

pub fn read(key: &str) -> Option<String> {
    window().local_storage().ok()??.get_item(key).ok()?
}

/// Verbietet der Browser das Merken, fragt die Seite beim nächsten Start wieder
/// den Server.
pub fn write(key: &str, value: Option<&str>) {
    if let Ok(Some(storage)) = window().local_storage() {
        let _ = match value {
            Some(value) => storage.set_item(key, value),
            None => storage.remove_item(key),
        };
    }
}
