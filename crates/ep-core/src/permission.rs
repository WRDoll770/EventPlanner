//! Wer darf was?
//!
//! Server und App rufen dieselbe Funktion [`Person::check`] auf. Verbindlich
//! ist die Antwort des Servers, die App zeigt damit nur früher an, was geht.
//!
//! Der Adminstatus steht bewusst nicht im [`Account`], sondern entsteht bei
//! jeder Anmeldung neu. Dafür gibt es genau zwei Quellen: die abgeschlossene
//! [`InitialSetup`] und die [`KeycloakAdminRole`] aus einem geprüften Token.
//! Eine Rechteänderung liefert nur einen neuen [`Account`] und kann deshalb
//! niemanden zum Admin machen.
//!
//! [`Person`] und [`KeycloakAdminRole`] dürfen weder `Default` noch
//! `Deserialize` bekommen. Das wäre ein weiterer Weg zum Adminstatus.

mod project;

use std::{error::Error, fmt};

pub use project::{
    Exceptions, InvalidRoleName, ProjectAccess, ProjectAccesses, ProjectEntry, RoleName,
};

use crate::{Id, ObjectRef, chat::CHAT, gdtf::GDTF, plugin::PLUGINS, stock::STOCK, wiki::WIKI};

/// Ein Einzelrecht. Es gilt auf dem ganzen Server. Hat die Person in einem Projekt
/// einen eigenen Eintrag, zählt dort dieser, siehe [`Person::within`].
///
/// Lesen und Schreiben sind in jedem [`Area`] getrennt, und keines schließt das
/// andere ein.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(kani, derive(kani::Arbitrary))]
pub enum Permission {
    ReadProjects,
    EditProjects,
    /// Freigegebene und selbst angelegte Dateien ansehen.
    ReadFiles,
    /// Erweitert [`Self::ReadFiles`] auf alle Dateien. Allein bewirkt es nichts.
    ViewAllFiles,
    WriteFiles,
    /// Dateien, die man sieht, auch als Datei speichern.
    DownloadFiles,
    ReadMaterial,
    EditMaterial,
    ReadWiki,
    EditWiki,
    ReadChat,
    WriteChat,
    ReadDirect,
    WriteDirect,
    ReadGdtf,
    /// Dateien in die GDTF-Ablage hochladen.
    WriteGdtf,
    DeleteGdtf,
    ReadPlugins,
    /// Plugins anlegen, ändern und neue Versionen hochladen.
    WritePlugins,
    DeletePlugins,
    ResolveConflicts,
    ShareTemporarily,
}

impl Permission {
    /// Alle Rechte, zum Beispiel für die Liste in der Nutzerverwaltung.
    pub const ALL: [Self; 22] = [
        Self::ReadProjects,
        Self::EditProjects,
        Self::ReadFiles,
        Self::ViewAllFiles,
        Self::WriteFiles,
        Self::DownloadFiles,
        Self::ReadMaterial,
        Self::EditMaterial,
        Self::ReadWiki,
        Self::EditWiki,
        Self::ReadChat,
        Self::WriteChat,
        Self::ReadDirect,
        Self::WriteDirect,
        Self::ReadGdtf,
        Self::WriteGdtf,
        Self::DeleteGdtf,
        Self::ReadPlugins,
        Self::WritePlugins,
        Self::DeletePlugins,
        Self::ResolveConflicts,
        Self::ShareTemporarily,
    ];

    /// Fester Name für Schnittstellen. Er darf sich nicht mehr ändern.
    pub const fn code(self) -> &'static str {
        match self {
            Self::ReadProjects => "read_projects",
            Self::EditProjects => "edit_projects",
            Self::ReadFiles => "read_files",
            Self::ViewAllFiles => "view_all_files",
            Self::WriteFiles => "write_files",
            Self::DownloadFiles => "download_files",
            Self::ReadMaterial => "read_material",
            Self::EditMaterial => "edit_material",
            Self::ReadWiki => "read_wiki",
            Self::EditWiki => "edit_wiki",
            Self::ReadChat => "read_chat",
            Self::WriteChat => "write_chat",
            Self::ReadDirect => "read_direct",
            Self::WriteDirect => "write_direct",
            Self::ReadGdtf => "read_gdtf",
            Self::WriteGdtf => "write_gdtf",
            Self::DeleteGdtf => "delete_gdtf",
            Self::ReadPlugins => "read_plugins",
            Self::WritePlugins => "write_plugins",
            Self::DeletePlugins => "delete_plugins",
            Self::ResolveConflicts => "resolve_conflicts",
            Self::ShareTemporarily => "share_temporarily",
        }
    }

    /// Das Recht zu einem Namen aus [`Self::code`].
    pub fn from_code(code: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|permission| permission.code() == code)
    }

    const fn applies_to(self, object: Object) -> bool {
        match self {
            Self::ReadProjects => matches!(object, Object::Project(_)),
            // Hochladen für das 3D-Modell.
            Self::EditProjects => matches!(object, Object::Project(_) | Object::Upload),
            Self::ReadFiles | Self::ViewAllFiles => matches!(object, Object::File(_)),
            // Auch die Dateien an Nachrichten, in der GDTF-Ablage und in Plugins.
            Self::DownloadFiles => matches!(
                object,
                Object::File(_)
                    | Object::ChatMessage(_)
                    | Object::DirectMessage(_)
                    | Object::Gdtf(_)
                    | Object::Plugin(_)
            ),
            Self::WriteFiles => matches!(object, Object::File(_) | Object::Upload),
            Self::ReadMaterial | Self::EditMaterial => matches!(object, Object::Material(_)),
            Self::ReadWiki | Self::EditWiki => matches!(object, Object::WikiPage(_)),
            Self::ReadChat => matches!(object, Object::ChatMessage(_)),
            Self::WriteChat => matches!(object, Object::ChatMessage(_) | Object::Upload),
            Self::ReadDirect => matches!(object, Object::DirectMessage(_)),
            Self::WriteDirect => matches!(object, Object::DirectMessage(_) | Object::Upload),
            Self::ReadGdtf | Self::DeleteGdtf => matches!(object, Object::Gdtf(_)),
            Self::WriteGdtf => matches!(object, Object::Gdtf(_) | Object::Upload),
            Self::ReadPlugins | Self::DeletePlugins => matches!(object, Object::Plugin(_)),
            Self::WritePlugins => matches!(object, Object::Plugin(_) | Object::Upload),
            Self::ResolveConflicts => matches!(object, Object::Conflict(_)),
            Self::ShareTemporarily => matches!(object, Object::TempShare),
        }
    }

    const fn bit(self) -> u32 {
        1 << self as u32
    }
}

impl fmt::Display for Permission {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::ReadProjects => "Projekte lesen",
            Self::EditProjects => "Projekte schreiben",
            Self::ReadFiles => "Dateien lesen",
            Self::ViewAllFiles => "Alle Dateien lesen",
            Self::WriteFiles => "Dateien schreiben",
            Self::DownloadFiles => "Dateien herunterladen",
            Self::ReadMaterial => "Material lesen",
            Self::EditMaterial => "Material schreiben",
            Self::ReadWiki => "Wiki lesen",
            Self::EditWiki => "Wiki schreiben",
            Self::ReadChat => "Projekt-Chat lesen",
            Self::WriteChat => "Projekt-Chat schreiben",
            Self::ReadDirect => "Direktnachrichten lesen",
            Self::WriteDirect => "Direktnachrichten schreiben",
            Self::ReadGdtf => "GDTF-Ablage lesen",
            Self::WriteGdtf => "GDTF-Ablage schreiben",
            Self::DeleteGdtf => "GDTF-Dateien löschen",
            Self::ReadPlugins => "Plugins lesen",
            Self::WritePlugins => "Plugins schreiben",
            Self::DeletePlugins => "Plugins löschen",
            Self::ResolveConflicts => "Konflikte entscheiden",
            Self::ShareTemporarily => "Kurz teilen",
        })
    }
}

/// Ein Bereich, in dem sich Lesen und Schreiben einzeln schalten lassen.
///
/// Wer nur schreiben darf, liest auch das nicht, was er selbst geschrieben hat.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(kani, derive(kani::Arbitrary))]
pub enum Area {
    Projects,
    Files,
    Material,
    Wiki,
    ProjectChat,
    DirectMessages,
    Gdtf,
    Plugins,
}

impl Area {
    pub const ALL: [Self; 8] = [
        Self::Projects,
        Self::Files,
        Self::Material,
        Self::Wiki,
        Self::ProjectChat,
        Self::DirectMessages,
        Self::Gdtf,
        Self::Plugins,
    ];

    pub const fn read(self) -> Permission {
        match self {
            Self::Projects => Permission::ReadProjects,
            Self::Files => Permission::ReadFiles,
            Self::Material => Permission::ReadMaterial,
            Self::Wiki => Permission::ReadWiki,
            Self::ProjectChat => Permission::ReadChat,
            Self::DirectMessages => Permission::ReadDirect,
            Self::Gdtf => Permission::ReadGdtf,
            Self::Plugins => Permission::ReadPlugins,
        }
    }

    /// In der GDTF-Ablage und bei Plugins gehört das Löschen nicht dazu, siehe
    /// [`Permission::DeleteGdtf`] und [`Permission::DeletePlugins`].
    pub const fn write(self) -> Permission {
        match self {
            Self::Projects => Permission::EditProjects,
            Self::Files => Permission::WriteFiles,
            Self::Material => Permission::EditMaterial,
            Self::Wiki => Permission::EditWiki,
            Self::ProjectChat => Permission::WriteChat,
            Self::DirectMessages => Permission::WriteDirect,
            Self::Gdtf => Permission::WriteGdtf,
            Self::Plugins => Permission::WritePlugins,
        }
    }

    /// Der Bereich eines Objekts, das weder eine Datei noch eine Direktnachricht
    /// ist. Beides sieht man der Kennung nicht an.
    pub fn of(object: ObjectRef) -> Self {
        match object.project {
            STOCK => Self::Material,
            WIKI => Self::Wiki,
            CHAT => Self::ProjectChat,
            GDTF => Self::Gdtf,
            PLUGINS => Self::Plugins,
            _ => Self::Projects,
        }
    }

    /// Worauf sich eine Prüfung der beiden Rechte bezieht.
    pub const fn object(self, object: ObjectRef) -> Object {
        match self {
            Self::Projects => Object::Project(object.project),
            Self::Files => Object::File(object.object),
            Self::Material => Object::Material(object.object),
            Self::Wiki => Object::WikiPage(object.object),
            Self::ProjectChat => Object::ChatMessage(object.object),
            Self::DirectMessages => Object::DirectMessage(object.object),
            Self::Gdtf => Object::Gdtf(object.object),
            Self::Plugins => Object::Plugin(object.object),
        }
    }
}

impl fmt::Display for Area {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Projects => "Projekte",
            Self::Files => "Dateien",
            Self::Material => "Material",
            Self::Wiki => "Wiki",
            Self::ProjectChat => "Projekt-Chat",
            Self::DirectMessages => "Direktnachrichten",
            Self::Gdtf => "GDTF-Ablage",
            Self::Plugins => "Plugins",
        })
    }
}

/// Worauf sich eine Anfrage bezieht.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(kani, derive(kani::Arbitrary))]
pub enum Object {
    Project(Id),
    File(Id),
    Material(Id),
    Conflict(Id),
    /// Ein neuer Tempshare. Er wird nie gespeichert und hat darum keine Kennung.
    TempShare,
    WikiPage(Id),
    /// Eine Nachricht im Chat eines Projekts.
    ChatMessage(Id),
    DirectMessage(Id),
    /// Eine Datei in der GDTF-Ablage.
    Gdtf(Id),
    /// Ein Plugin mit allen Versionen.
    Plugin(Id),
    /// Ein Inhalt, den jemand hochlädt. Er gehört noch zu keiner Datei, keiner
    /// Nachricht, keinem Plugin und keinem Projekt.
    Upload,
}

/// Die eingeschalteten Rechte eines Kontos.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[cfg_attr(kani, derive(kani::Arbitrary))]
pub struct PermissionSet(u32);

impl PermissionSet {
    pub const EMPTY: Self = Self(0);

    pub const fn contains(self, permission: Permission) -> bool {
        self.0 & permission.bit() != 0
    }

    pub fn iter(self) -> impl Iterator<Item = Permission> {
        Permission::ALL
            .into_iter()
            .filter(move |permission| self.contains(*permission))
    }

    const fn with(self, permission: Permission, enabled: bool) -> Self {
        if enabled {
            Self(self.0 | permission.bit())
        } else {
            Self(self.0 & !permission.bit())
        }
    }
}

/// Zum Laden gespeicherter Rechte. Änderungen laufen über
/// [`Person::change_permission`].
impl FromIterator<Permission> for PermissionSet {
    fn from_iter<T: IntoIterator<Item = Permission>>(permissions: T) -> Self {
        permissions
            .into_iter()
            .fold(Self::EMPTY, |set, permission| set.with(permission, true))
    }
}

/// Ein gespeichertes Konto. Es sagt nichts darüber, ob jemand Admin ist.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(kani, derive(kani::Arbitrary))]
pub struct Account {
    id: Id,
    permissions: PermissionSet,
}

impl Account {
    pub const fn new(id: Id, permissions: PermissionSet) -> Self {
        Self { id, permissions }
    }

    pub const fn id(self) -> Id {
        self.id
    }

    pub const fn permissions(self) -> PermissionSet {
        self.permissions
    }
}

/// Die Ersteinrichtung des Hauptservers. Dabei entsteht genau ein lokaler Admin.
///
/// Der lokale Admin eines temporären Servers gehört nicht hierher: Er verwaltet
/// nur Verbindungen und hat keine Sonderrechte in Projekten.
#[derive(Debug, PartialEq, Eq)]
#[cfg_attr(kani, derive(kani::Arbitrary))]
pub struct InitialSetup {
    local_admin: Option<Id>,
}

impl InitialSetup {
    /// Der Server ist noch nicht eingerichtet, es gibt keinen lokalen Admin.
    pub const fn open() -> Self {
        Self { local_admin: None }
    }

    /// Legt den lokalen Admin fest. Das geht nur ein einziges Mal.
    pub const fn complete(&mut self, local_admin: Id) -> Result<(), SetupAlreadyCompleted> {
        if self.local_admin.is_some() {
            return Err(SetupAlreadyCompleted);
        }
        self.local_admin = Some(local_admin);
        Ok(())
    }

    pub const fn local_admin(&self) -> Option<Id> {
        self.local_admin
    }
}

/// Der Server ist schon eingerichtet, der lokale Admin steht fest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SetupAlreadyCompleted;

impl fmt::Display for SetupAlreadyCompleted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Der Server ist bereits eingerichtet")
    }
}

impl Error for SetupAlreadyCompleted {}

/// Nachweis, dass ein geprüftes Keycloak-Token die Adminrolle enthält.
#[derive(Debug)]
pub struct KeycloakAdminRole(());

impl KeycloakAdminRole {
    /// Sucht die eingestellte Adminrolle in den Rollen des Tokens.
    ///
    /// Der Aufrufer muss Unterschrift, Aussteller, Zielgruppe und Ablauf des
    /// Tokens vorher geprüft haben. Rollen, die er sich bei der letzten Anmeldung
    /// aus einem so geprüften Token gemerkt hat, gelten ebenfalls. Groß- und Kleinschreibung zählt. Ist keine
    /// Adminrolle eingestellt, macht Keycloak niemanden zum Admin.
    pub fn from_verified_token(token_roles: &[&str], admin_role: &str) -> Option<Self> {
        has_role(token_roles, admin_role).then_some(Self(()))
    }
}

/// Ohne eingestellte Rolle hat sie niemand, auch nicht mit einem leeren Eintrag im
/// Token. Groß- und Kleinschreibung zählt.
fn has_role(token_roles: &[&str], role: &str) -> bool {
    !role.trim().is_empty() && token_roles.contains(&role)
}

/// Darf sich jemand mit diesen Rollen über Keycloak anmelden?
///
/// Das geht nur mit der Zugangsrolle oder der Adminrolle. Ist beides nicht
/// eingestellt, kommt niemand hinein. Für die Rollen gilt dasselbe wie bei
/// [`KeycloakAdminRole::from_verified_token`].
pub fn keycloak_allows_login(
    token_roles: &[&str],
    access_role: Option<&str>,
    admin_role: Option<&str>,
) -> bool {
    [access_role, admin_role]
        .into_iter()
        .flatten()
        .any(|role| has_role(token_roles, role))
}

/// Eine angemeldete Person mit ihrem Konto und ihrem Adminstatus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Person {
    account: Account,
    is_admin: bool,
}

impl Person {
    /// Anmeldung mit lokalem Konto. Admin ist nur das Konto aus der Einrichtung.
    pub fn from_local_login(account: Account, setup: &InitialSetup) -> Self {
        Self {
            account,
            is_admin: setup.local_admin == Some(account.id),
        }
    }

    /// Anmeldung über Keycloak. Admin ist nur, wer dort gerade die Rolle hat.
    pub const fn from_keycloak_login(
        account: Account,
        admin_role: Option<KeycloakAdminRole>,
    ) -> Self {
        Self {
            account,
            is_admin: admin_role.is_some(),
        }
    }

    pub const fn account(self) -> Account {
        self.account
    }

    pub const fn is_admin(self) -> bool {
        self.is_admin
    }

    /// Darf die Person das? Admins dürfen alles, was zum Objekt passt.
    pub const fn check(self, permission: Permission, object: Object) -> Result<(), Denied> {
        if !permission.applies_to(object) {
            return Err(Denied::WrongObject(permission));
        }
        if self.is_admin || self.account.permissions.contains(permission) {
            Ok(())
        } else {
            Err(Denied::MissingPermission(permission))
        }
    }

    /// Darf die Person in diesem Bereich lesen? Wer etwas geschrieben hat, spielt
    /// dabei keine Rolle.
    ///
    /// Bei Dateien und Direktnachrichten genügt das allein nicht, siehe
    /// [`Self::reads_file`] und [`crate::ChatMessage::only_for`].
    pub const fn check_reading(self, area: Area, object: ObjectRef) -> Result<(), Denied> {
        self.check(area.read(), area.object(object))
    }

    /// Darf die Person die Datei oder den Ordner sehen? `is_shared` sagt, ob der
    /// Eintrag für sie freigegeben ist.
    pub fn reads_file(self, file: Id, is_shared: bool) -> bool {
        let file = Object::File(file);
        self.check(Permission::ReadFiles, file).is_ok()
            && (is_shared || self.check(Permission::ViewAllFiles, file).is_ok())
    }

    /// Schaltet ein einzelnes Recht an oder aus und liefert das geänderte Konto.
    ///
    /// `self` ist die Person, die ändert. Das geht nur als Admin, auch beim
    /// eigenen Konto.
    pub const fn change_permission(
        self,
        target: Account,
        permission: Permission,
        enabled: bool,
    ) -> Result<Account, Denied> {
        if !self.is_admin {
            return Err(Denied::NotAdmin);
        }
        Ok(Account {
            id: target.id,
            permissions: target.permissions.with(permission, enabled),
        })
    }

    /// Legt ein neues Konto an. Es hat zunächst keine Rechte.
    ///
    /// `self` ist die Person, die das Konto anlegt. Das geht nur als Admin.
    pub const fn create_account(self, id: Id) -> Result<Account, Denied> {
        if !self.is_admin {
            return Err(Denied::NotAdmin);
        }
        Ok(Account::new(id, PermissionSet::EMPTY))
    }

    /// Darf die Person für dieses lokale Konto ein neues Passwort setzen, ohne
    /// das alte zu kennen?
    ///
    /// Das geht nur als Admin und nie beim lokalen Admin, auch nicht für ihn
    /// selbst. Sonst käme ein Admin aus Keycloak an dessen Konto und bliebe
    /// darüber Admin, wenn er seine Rolle verliert.
    pub fn check_password_reset(self, target: Id, setup: &InitialSetup) -> Result<(), Denied> {
        if !self.is_admin {
            return Err(Denied::NotAdmin);
        }
        if setup.local_admin == Some(target) {
            return Err(Denied::LocalAdminPassword);
        }
        Ok(())
    }

    /// Darf die Person alle Konten, ihre Rechte und das Protokoll sehen?
    pub const fn check_account_overview(self) -> Result<(), Denied> {
        if self.is_admin {
            Ok(())
        } else {
            Err(Denied::NotAdmin)
        }
    }

    /// Darf die Person dieses lokale Konto sperren oder entsperren?
    ///
    /// Das geht nur als Admin und nie beim lokalen Admin. Seine Anmeldung muss
    /// immer möglich bleiben, auch wenn Keycloak ausfällt.
    pub fn check_blocking(self, target: Id, setup: &InitialSetup) -> Result<(), Denied> {
        if !self.is_admin {
            return Err(Denied::NotAdmin);
        }
        if setup.local_admin == Some(target) {
            return Err(Denied::LocalAdminBlocked);
        }
        Ok(())
    }

    /// Darf die Person dieses Konto löschen?
    ///
    /// Das geht nur als Admin, nie beim lokalen Admin und nie beim eigenen Konto.
    /// So bleibt immer jemand übrig, der den Server verwalten kann.
    pub fn check_deletion(self, target: Id, setup: &InitialSetup) -> Result<(), Denied> {
        if !self.is_admin {
            return Err(Denied::NotAdmin);
        }
        if setup.local_admin == Some(target) {
            return Err(Denied::LocalAdminDeleted);
        }
        if self.account.id == target {
            return Err(Denied::OwnAccountDeleted);
        }
        Ok(())
    }

    /// Darf die Person die Anmeldung über Keycloak einstellen?
    ///
    /// Das darf nur der lokale Admin. Wer Anbieter und Adminrolle festlegt,
    /// bestimmt auch, wer Admin wird. Ein Admin darf aber niemanden dazu machen.
    pub fn check_login_settings(self, setup: &InitialSetup) -> Result<(), Denied> {
        if setup.local_admin == Some(self.account.id) {
            Ok(())
        } else {
            Err(Denied::NotLocalAdmin)
        }
    }
}

/// Warum etwas verboten ist.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Denied {
    /// Das Recht ist bei dieser Person ausgeschaltet.
    MissingPermission(Permission),
    /// Das Recht gilt nicht für diese Art von Objekt. Das ist ein Fehler im Aufruf.
    WrongObject(Permission),
    /// Konten, Passwörter und Rechte verwalten dürfen nur Admins.
    NotAdmin,
    /// Das Passwort des lokalen Admins setzt nur ein Befehl auf dem Server neu.
    LocalAdminPassword,
    /// Der lokale Admin lässt sich nicht sperren.
    LocalAdminBlocked,
    /// Der lokale Admin lässt sich nicht löschen.
    LocalAdminDeleted,
    /// Das eigene Konto löscht nur ein anderer Admin.
    OwnAccountDeleted,
    /// Die Anmeldung über Keycloak stellt nur der lokale Admin ein.
    NotLocalAdmin,
    /// Rollen und Rechte in einem Projekt vergeben nur seine Owner und Admins.
    NotOwner,
    /// Das Recht gilt für den ganzen Server und lässt sich nicht in einem Projekt
    /// vergeben.
    NotInProject(Permission),
}

impl fmt::Display for Denied {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingPermission(permission) => {
                write!(f, "Dafür fehlt das Recht „{permission}“")
            }
            Self::WrongObject(permission) => {
                write!(f, "Das Recht „{permission}“ gilt hierfür nicht")
            }
            Self::NotAdmin => f.write_str("Das dürfen nur Admins"),
            Self::LocalAdminPassword => f.write_str(
                "Das Passwort des lokalen Admins lässt sich nur direkt auf dem Server neu setzen",
            ),
            Self::LocalAdminBlocked => f.write_str("Der lokale Admin lässt sich nicht sperren"),
            Self::LocalAdminDeleted => f.write_str("Der lokale Admin lässt sich nicht löschen"),
            Self::OwnAccountDeleted => {
                f.write_str("Dein eigenes Konto kann nur ein anderer Admin löschen")
            }
            Self::NotOwner => f.write_str("Das dürfen nur Owner dieses Projekts und Admins"),
            Self::NotInProject(permission) => {
                write!(
                    f,
                    "Das Recht „{permission}“ gilt für den ganzen Server und lässt sich nicht im Projekt vergeben"
                )
            }
            Self::NotLocalAdmin => {
                f.write_str("Das darf nur der lokale Admin, der bei der Einrichtung entstanden ist")
            }
        }
    }
}

impl Error for Denied {}

#[cfg(test)]
mod tests;

#[cfg(kani)]
mod proofs;
