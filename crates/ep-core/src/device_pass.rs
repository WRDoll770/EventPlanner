//! Der Ausweis eines Geräts für die Zeit ohne Hauptserver.
//!
//! Der Hauptserver stellt ihn aus und unterschreibt ihn. Damit prüfen sich Gerät
//! und temporärer Server gegenseitig, ohne ihn zu fragen: Der Ausweis sagt dem
//! PC, wer da kommt und was die Person darf. Dem Gerät sagt sein eigener, welcher
//! PC der temporäre Server sein darf.
//!
//! Der Aufrufer stellt sicher, dass
//! - die Unterschrift des Hauptservers geprüft ist und
//! - das Gegenüber den geheimen Schlüssel zu dem genannten öffentlichen hat.

use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
    fmt,
    time::Duration,
};

use crate::{
    AccountName, Action, Area, ChangeContent, History, Id, ObjectRef, Permission, PermissionSet,
    Person, ProjectAccesses, PublicKey, WallTime,
    chat::{CHAT, check_chat_change, project_of_chat_change},
    gdtf::GDTF,
    plugin::{PLUGINS, is_plugin_deletion},
    stock::STOCK,
    wiki::WIKI,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DevicePass {
    pub device: PublicKey,
    pub account: Id,
    pub name: AccountName,
    /// Stand beim Ausstellen. Endgültig prüft der Hauptserver jede Änderung selbst.
    pub is_admin: bool,
    /// Von den Rechten für Projekte nur, was in allen bereitgestellten gilt. Ein PC mit
    /// einer älteren App kennt `in_projects` nicht und zeigt so nie zu viel.
    pub permissions: PermissionSet,
    /// Die Rechte in jedem bereitgestellten Projekt. Fehlt eins, gilt `permissions`.
    pub in_projects: BTreeMap<Id, PermissionSet>,
    /// Darf die Person allgemein Dateien herunterladen? Danach richten sich Dateien in
    /// Direktnachrichten, GDTF-Ablage und Plugins, denn die gehören zu keinem Projekt.
    /// `permissions` sagt es nicht: Dort zählen nur die Projekte.
    pub downloads_everywhere: bool,
    pub issued_at: WallTime,
    /// Ab diesem Zeitpunkt gilt er nicht mehr.
    pub valid_until: WallTime,
    /// Fehlt, solange kein Admin einen PC festgelegt hat.
    pub temp_server: Option<TempServerPc>,
}

/// Der PC, der ohne Hauptserver einspringt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TempServerPc {
    pub key: PublicKey,
    /// Nur diese Projekte stellt er bereit.
    pub projects: BTreeSet<Id>,
}

impl TempServerPc {
    /// Stellt der PC dieses Projekt bereit?
    ///
    /// Material, Wiki, Chat, GDTF-Ablage und Plugins stehen unter eigenen Kennungen, die
    /// keine Projekte sind.
    pub fn shares(&self, project: Id) -> bool {
        ![STOCK, WIKI, CHAT, GDTF, PLUGINS].contains(&project) && self.projects.contains(&project)
    }

    /// Wozu diese Änderung gehört, wenn sie in den Abgleich über den PC darf.
    ///
    /// Material, Wiki, GDTF-Ablage und Plugins gehören zu keinem Projekt und dürfen immer,
    /// außer der PC stellt gar nichts bereit.
    ///
    /// `messages` enthält alles, was zu Nachrichten bekannt ist, um die es geht. Zu
    /// welchem Chat eine gelöschte gehörte, steht nur dort. Ist sie unbekannt, bleibt die
    /// Änderung hier, denn es könnte eine Direktnachricht sein. Dateien erkennt der
    /// Aufrufer.
    pub fn place_of(&self, change: &ChangeContent, messages: &History) -> Option<LanPlace> {
        let project = change.object.project;
        let (place, is_shared) = match Area::of(change.object) {
            Area::ProjectChat => {
                let project = project_of_chat_change(messages, change)?;
                (LanPlace::Chat(project), self.shares(project))
            }
            Area::Material => (LanPlace::Material, !self.projects.is_empty()),
            Area::Wiki => (LanPlace::Wiki, !self.projects.is_empty()),
            Area::Gdtf => (LanPlace::Gdtf, !self.projects.is_empty()),
            Area::Plugins => (LanPlace::Plugins, !self.projects.is_empty()),
            _ => (LanPlace::Project(project), self.shares(project)),
        };
        is_shared.then_some(place)
    }
}

/// Wozu eine Änderung am temporären Server gehört. Danach richten sich die Rechte.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LanPlace {
    Project(Id),
    /// Dateien und Ordner dieses Projekts. Was davon jemand sieht, sagt
    /// [`crate::LanFileChanges`].
    Files(Id),
    /// Der Chat dieses Projekts.
    Chat(Id),
    /// Auch einzelne Geräte mit Seriennummer.
    Material,
    Wiki,
    Gdtf,
    Plugins,
}

impl LanPlace {
    const fn area(self) -> Area {
        match self {
            Self::Project(_) => Area::Projects,
            Self::Files(_) => Area::Files,
            Self::Chat(_) => Area::ProjectChat,
            Self::Material => Area::Material,
            Self::Wiki => Area::Wiki,
            Self::Gdtf => Area::Gdtf,
            Self::Plugins => Area::Plugins,
        }
    }

    /// GDTF-Ablage oder Plugins, wenn das Objekt dazu gehört.
    pub fn library_of(object: ObjectRef) -> Option<Self> {
        match Area::of(object) {
            Area::Gdtf => Some(Self::Gdtf),
            Area::Plugins => Some(Self::Plugins),
            _ => None,
        }
    }

    /// Welches Recht diese Änderung hier braucht. Wie am Hauptserver, siehe
    /// [`crate::judge`].
    fn needed_for(self, change: &ChangeContent) -> Permission {
        match self {
            Self::Gdtf if change.action == Action::Delete => Permission::DeleteGdtf,
            Self::Plugins if is_plugin_deletion(change) => Permission::DeletePlugins,
            place => place.area().write(),
        }
    }
}

impl DevicePass {
    /// So lange arbeitet ein Gerät ohne Hauptserver (Entscheidung E3).
    pub const LIFETIME: Duration = Duration::from_secs(14 * 24 * 60 * 60);
    /// Ist sonst alles gleich, lohnt sich ein neuer Ausweis erst nach dieser Zeit.
    const RENEW_AFTER: Duration = Duration::from_secs(60 * 60);

    /// Stellt einen Ausweis für die angemeldete Person aus.
    pub fn issue(
        device: PublicKey,
        person: Person,
        accesses: &ProjectAccesses,
        name: AccountName,
        temp_server: Option<TempServerPc>,
        now: WallTime,
    ) -> Self {
        let account = person.account();
        let general = account.permissions();
        let provided = temp_server.iter().flat_map(|pc| &pc.projects);
        let in_projects: BTreeMap<_, _> = provided
            .map(|project| (*project, accesses.get(*project).permissions(general)))
            .collect();
        let is_everywhere = |permission: &Permission| {
            if in_projects.is_empty() || !permission.is_for_projects() {
                general.contains(*permission)
            } else {
                in_projects.values().all(|set| set.contains(*permission))
            }
        };
        Self {
            device,
            account: account.id(),
            name,
            is_admin: person.is_admin(),
            permissions: Permission::ALL.into_iter().filter(is_everywhere).collect(),
            in_projects,
            downloads_everywhere: general.contains(Permission::DownloadFiles),
            issued_at: now,
            valid_until: later(now, Self::LIFETIME),
            temp_server,
        }
    }

    /// Prüft den Ausweis, den das Gerät mit dem Schlüssel `key` vorzeigt.
    pub fn check_holder(&self, key: PublicKey, now: WallTime) -> Result<(), PassRejected> {
        self.check_time(now)?;
        if self.device == key {
            Ok(())
        } else {
            Err(PassRejected::OtherDevice)
        }
    }

    /// Prüft mit dem eigenen Ausweis, ob der PC mit dem Schlüssel `key` der
    /// temporäre Server sein darf.
    ///
    /// Auch der PC selbst fragt so, ob er einspringen soll.
    pub fn check_temp_server(
        &self,
        key: PublicKey,
        now: WallTime,
    ) -> Result<&TempServerPc, PassRejected> {
        self.check_time(now)?;
        self.temp_server
            .as_ref()
            .filter(|pc| pc.key == key)
            .ok_or(PassRejected::NotTempServer)
    }

    /// Darf der temporäre Server diese Änderung von dem Gerät mit diesem Ausweis
    /// vorläufig annehmen?
    ///
    /// Vorher müssen Ausweis und Unterschrift geprüft sein. `place` und `messages` wie
    /// bei [`TempServerPc::place_of`]. Endgültig entscheidet der Hauptserver mit
    /// [`crate::judge`].
    pub fn check_change(
        &self,
        change: &ChangeContent,
        place: Option<LanPlace>,
        messages: &History,
    ) -> Result<(), ChangeRejected> {
        if change.author != self.account {
            return Err(ChangeRejected::WrongAuthor);
        }
        let place = place.ok_or(ChangeRejected::NotShared)?;
        if !self.may_at(place, place.needed_for(change)) {
            return Err(ChangeRejected::MissingPermission);
        }
        // Nach einem Abbruch kommt dieselbe Änderung noch einmal.
        let is_known = || {
            let mut known = messages.object_changes(change.object);
            known.any(|known| known.id == change.id)
        };
        if matches!(place, LanPlace::Chat(_)) && !is_known() {
            // Empfänger gibt es nur bei Direktnachrichten.
            check_chat_change(messages, change, self.is_admin, false)
                .map_err(|_| ChangeRejected::NotAllowed)?;
        }
        Ok(())
    }

    /// Darf die Person am temporären Server Dateien kurz teilen?
    pub fn may_share_temporarily(&self) -> bool {
        self.is_admin || self.permissions.contains(Permission::ShareTemporarily)
    }

    fn may_at(&self, place: LanPlace, permission: Permission) -> bool {
        let in_project = match place {
            LanPlace::Project(project) | LanPlace::Files(project) | LanPlace::Chat(project) => {
                self.in_projects.get(&project)
            }
            LanPlace::Material | LanPlace::Wiki | LanPlace::Gdtf | LanPlace::Plugins => None,
        };
        let permissions = in_project.unwrap_or(&self.permissions);
        self.is_admin || permissions.contains(permission)
    }

    /// Darf die Person das lesen? Sonst bekommt sie daraus nichts, auch nicht das
    /// selbst Geschriebene.
    pub fn reads(&self, place: LanPlace) -> bool {
        self.may_at(place, place.area().read())
    }

    /// Darf die Person dort Dateien ändern und neue hinzufügen?
    pub fn writes_files(&self, project: Id) -> bool {
        // Ohne Leserecht hat das Gerät keine Liste, an der der PC etwas prüfen könnte.
        let place = LanPlace::Files(project);
        self.may_at(place, Permission::WriteFiles) && self.reads(place)
    }

    /// Nimmt der PC von der Person neue Inhalte für diesen Ort an?
    pub fn brings_contents(&self, place: LanPlace) -> bool {
        match place {
            LanPlace::Files(project) => self.writes_files(project),
            // Schreiben genügt. Wer dort nicht lesen darf, bringt trotzdem Dateien.
            LanPlace::Chat(_) | LanPlace::Gdtf | LanPlace::Plugins => {
                self.may_at(place, place.area().write())
            }
            LanPlace::Project(_) | LanPlace::Material | LanPlace::Wiki => false,
        }
    }

    /// Darf die Person Dateien dieses Projekts und seines Chats, die sie sieht, auch als
    /// Datei speichern?
    pub fn downloads_files(&self, project: Id) -> bool {
        self.may_at(LanPlace::Files(project), Permission::DownloadFiles)
    }

    /// Darf die Person Dateien aus der GDTF-Ablage und von Plugins herunterladen, die sie
    /// sieht? Beide gehören zu keinem Projekt, also zählt nur, was überall gilt.
    pub fn downloads_from_libraries(&self) -> bool {
        self.is_admin || self.downloads_everywhere
    }

    /// Nimmt der PC verschlossene Direktnachrichten von diesem Gerät an?
    pub fn writes_direct_messages(&self) -> bool {
        self.is_admin || self.permissions.contains(Permission::WriteDirect)
    }

    /// Bekommt dieses Gerät verschlossene Direktnachrichten?
    pub fn reads_direct_messages(&self) -> bool {
        self.is_admin || self.permissions.contains(Permission::ReadDirect)
    }

    /// Bekommt dieses Gerät Dateien aus Direktnachrichten?
    ///
    /// Der PC kann nicht hineinsehen, ob sich eine nur ansehen lässt. Ohne „Dateien
    /// herunterladen“ gibt er deshalb keine heraus.
    pub fn loads_direct_files(&self) -> bool {
        self.reads_direct_messages() && self.downloads_from_libraries()
    }

    /// Darf die Person alle bereitgestellten Projekte lesen?
    pub fn reads_projects(&self) -> bool {
        self.is_admin || self.permissions.contains(Permission::ReadProjects)
    }

    /// Soll `new` diesen Ausweis ersetzen?
    ///
    /// Das Gerät fragt oft nach. Ohne diese Regel schriebe es jedes Mal.
    pub fn is_outdated_by(&self, new: &Self) -> bool {
        let same_content = Self {
            issued_at: self.issued_at,
            valid_until: self.valid_until,
            ..new.clone()
        } == *self;
        // Nach dem Stellen der Uhr am Server kann der neue auch früher enden.
        !same_content
            || new.issued_at >= later(self.issued_at, Self::RENEW_AFTER)
            || new.valid_until < self.valid_until
    }

    fn check_time(&self, now: WallTime) -> Result<(), PassRejected> {
        if now < self.valid_until {
            Ok(())
        } else {
            Err(PassRejected::Expired)
        }
    }
}

fn later(time: WallTime, by: Duration) -> WallTime {
    let millis = u64::try_from(by.as_millis()).unwrap_or(u64::MAX);
    WallTime::from_unix_millis(time.as_unix_millis().saturating_add(millis))
}

/// Warum der temporäre Server eine Änderung nicht annimmt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChangeRejected {
    /// Sie nennt eine andere Person als der Ausweis.
    WrongAuthor,
    /// Sie gehört zu nichts, was der PC bereitstellt.
    NotShared,
    MissingPermission,
    /// Eine Nachricht lässt sich nicht ändern und eine fremde nicht löschen.
    NotAllowed,
}

/// Warum sich Gerät und PC nicht vertrauen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PassRejected {
    /// Das Gerät war zu lange nicht mit dem Hauptserver verbunden.
    Expired,
    /// Der Ausweis gehört zu einem anderen Schlüssel.
    OtherDevice,
    /// Diesen PC hat kein Admin festgelegt.
    NotTempServer,
}

impl fmt::Display for PassRejected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Expired => {
                "Dieses Gerät war zu lange nicht mit dem Hauptserver verbunden. \
                 Sein Ausweis ist abgelaufen"
            }
            Self::OtherDevice => "Der Ausweis gehört zu einem anderen Gerät",
            Self::NotTempServer => "Dieser PC ist nicht als temporärer Server festgelegt",
        })
    }
}

impl Error for PassRejected {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Account, ChatMessage, InitialSetup, Permission, ProjectAccess};

    const LAPTOP: PublicKey = PublicKey([1; 32]);
    const PC: PublicKey = PublicKey([2; 32]);
    const STRANGER: PublicKey = PublicKey([3; 32]);
    const START: u64 = 1_000;
    const LIFETIME: u64 = 14 * 24 * 60 * 60 * 1_000;

    fn at(millis: u64) -> WallTime {
        WallTime::from_unix_millis(millis)
    }

    fn pass(now: u64) -> DevicePass {
        let permissions = [Permission::EditProjects].into_iter().collect();
        let account = Account::new(Id::from_u128(7), permissions);
        let person = Person::from_local_login(account, &InitialSetup::open());
        let pc = TempServerPc {
            key: PC,
            projects: [Id::from_u128(10)].into(),
        };
        let name = AccountName::new("Alex").unwrap();
        DevicePass::issue(
            LAPTOP,
            person,
            &ProjectAccesses::default(),
            name,
            Some(pc),
            at(now),
        )
    }

    #[test]
    fn device_and_designated_pc_accept_each_other() {
        let pass = pass(START);
        assert_eq!(pass.check_holder(LAPTOP, at(START)), Ok(()));
        let pc = pass.check_temp_server(PC, at(START)).unwrap();
        assert_eq!(pc.projects, [Id::from_u128(10)].into());
        assert!(!pass.is_admin);
        assert!(pass.permissions.contains(Permission::EditProjects));
        assert!(!pass.permissions.contains(Permission::EditMaterial));
    }

    #[test]
    fn reading_and_writing_direct_messages_are_separate() {
        let mut pass = pass(START);
        let rights =
            |pass: &DevicePass| (pass.reads_direct_messages(), pass.writes_direct_messages());
        assert_eq!(rights(&pass), (false, false));
        pass.permissions = [Permission::ReadDirect].into_iter().collect();
        assert_eq!(rights(&pass), (true, false));
        pass.permissions = [Permission::WriteDirect].into_iter().collect();
        assert_eq!(rights(&pass), (false, true));
        pass.permissions = [Permission::ReadChat, Permission::WriteChat]
            .into_iter()
            .collect();
        assert_eq!(rights(&pass), (false, false));
        pass.is_admin = true;
        assert_eq!(rights(&pass), (true, true));
    }

    /// Was in Projekten gilt, sagt nichts über Direktnachrichten.
    #[test]
    fn files_in_direct_messages_need_the_general_right_to_download() {
        let project = Id::from_u128(10);
        let issue = |rights: &[Permission], in_project: ProjectAccess| {
            let account = Account::new(Id::from_u128(7), rights.iter().copied().collect());
            let person = Person::from_local_login(account, &InitialSetup::open());
            let accesses = [(project, in_project)].into_iter().collect();
            let pc = pass(START).temp_server;
            let name = AccountName::new("Alex").unwrap();
            DevicePass::issue(LAPTOP, person, &accesses, name, pc, at(START))
        };
        let download = || [Permission::DownloadFiles].into_iter().collect();
        let allowed = || ProjectAccess {
            granted: download(),
            ..ProjectAccess::GENERAL
        };
        let denied = || ProjectAccess {
            revoked: download(),
            ..ProjectAccess::GENERAL
        };
        let (read, both) = (
            [Permission::ReadDirect],
            [Permission::ReadDirect, Permission::DownloadFiles],
        );
        assert!(!issue(&read, allowed()).loads_direct_files());
        assert!(issue(&both, denied()).loads_direct_files());
        assert!(!issue(&[Permission::DownloadFiles], allowed()).loads_direct_files());
        let mut admin = issue(&[], denied());
        admin.is_admin = true;
        assert!(admin.loads_direct_files());
    }

    #[test]
    fn strangers_are_rejected_on_both_sides() {
        let mut pass = pass(START);
        for key in [PC, STRANGER] {
            let result = pass.check_holder(key, at(START));
            assert_eq!(result, Err(PassRejected::OtherDevice));
        }
        for key in [LAPTOP, STRANGER] {
            let result = pass.check_temp_server(key, at(START));
            assert_eq!(result, Err(PassRejected::NotTempServer));
        }
        pass.temp_server = None;
        let result = pass.check_temp_server(PC, at(START));
        assert_eq!(result, Err(PassRejected::NotTempServer));
    }

    #[test]
    fn pass_ends_exactly_after_14_days() {
        let pass = pass(START);
        let last = at(START + LIFETIME - 1);
        assert_eq!(pass.check_holder(LAPTOP, last), Ok(()));
        assert!(pass.check_temp_server(PC, last).is_ok());
        for end in [START + LIFETIME, u64::MAX] {
            let end = at(end);
            assert_eq!(pass.check_holder(LAPTOP, end), Err(PassRejected::Expired));
            let result = pass.check_temp_server(PC, end);
            assert_eq!(result, Err(PassRejected::Expired));
        }
    }

    #[test]
    fn only_own_changes_with_the_permission_are_taken() {
        let change = |author| ChangeContent {
            timestamp: crate::Timestamp::from_parts(at(START), 0, Id::from_u128(1)),
            id: Id::from_u128(1),
            author: Id::from_u128(author),
            object: crate::ObjectRef {
                project: Id::from_u128(10),
                object: Id::from_u128(11),
            },
            action: crate::Action::Delete,
            seen: [].into(),
            seen_decisions: [].into(),
        };
        let mut pass = pass(START);
        let check = |pass: &DevicePass, author| {
            let (change, messages) = (change(author), History::default());
            let place = pass.temp_server.as_ref().unwrap();
            pass.check_change(&change, place.place_of(&change, &messages), &messages)
        };
        assert_eq!(check(&pass, 7), Ok(()));
        let foreign = Err(ChangeRejected::WrongAuthor);
        assert_eq!(check(&pass, 8), foreign);

        pass.in_projects.clear();
        pass.permissions = [Permission::EditMaterial].into_iter().collect();
        let denied = Err(ChangeRejected::MissingPermission);
        assert_eq!(check(&pass, 7), denied);

        // Admins dürfen alles, aber auch nur unter ihrem eigenen Namen.
        pass.is_admin = true;
        assert_eq!(check(&pass, 7), Ok(()));
        assert_eq!(check(&pass, 8), foreign);

        pass.temp_server.as_mut().unwrap().projects.clear();
        assert_eq!(check(&pass, 7), Err(ChangeRejected::NotShared));
    }

    /// Eine Änderung an der Nachricht mit der Kennung 50.
    fn in_chat(id: u128, author: u128, action: crate::Action) -> ChangeContent {
        ChangeContent {
            timestamp: crate::Timestamp::from_parts(at(START + id as u64), 0, Id::from_u128(1)),
            id: Id::from_u128(id),
            author: Id::from_u128(author),
            object: ChatMessage::object(Id::from_u128(50)),
            action,
            seen: [].into(),
            seen_decisions: [].into(),
        }
    }

    fn to(target: crate::ChatTarget) -> crate::Action {
        ChatMessage::create(target, "Hallo", &[]).unwrap()
    }

    fn known(changes: &[ChangeContent]) -> History {
        let mut history = History::default();
        for content in changes.iter().cloned() {
            history.insert(crate::Change {
                content,
                signature: None,
            });
        }
        history
    }

    #[test]
    fn only_messages_in_provided_projects_have_a_place() {
        use crate::{Action, ChatTarget};
        let project = Id::from_u128(10);
        let pc = TempServerPc {
            key: PC,
            projects: [project, CHAT].into(),
        };
        let here = to(ChatTarget::Project(project));
        let elsewhere = to(ChatTarget::Project(Id::from_u128(11)));
        let in_no_project = to(ChatTarget::Project(CHAT));
        let direct = to(ChatTarget::Person(Id::from_u128(8)));
        let chat = Some(LanPlace::Chat(project));
        for (action, expected) in [
            (&here, chat),
            (&elsewhere, None),
            (&in_no_project, None),
            (&direct, None),
        ] {
            let written = in_chat(1, 7, action.clone());
            assert_eq!(pc.place_of(&written, &History::default()), expected);
            // Bei einer Löschung entscheidet die Nachricht, die verschwindet.
            let deleted = in_chat(2, 7, Action::Delete);
            assert_eq!(pc.place_of(&deleted, &known(&[written])), expected);
            assert_eq!(pc.place_of(&deleted, &History::default()), None);
        }
        // Wer das Ziel einer Nachricht umschreibt, bekommt sie so nicht heraus.
        for [old, new] in [[&direct, &here], [&here, &direct], [&here, &elsewhere]] {
            let known = known(&[in_chat(1, 7, old.clone())]);
            assert_eq!(pc.place_of(&in_chat(2, 7, new.clone()), &known), None);
        }
    }

    #[test]
    fn chat_has_its_own_rights_and_rules() {
        use crate::{Action, ChatTarget};
        let project = Id::from_u128(10);
        let (here, chat) = (LanPlace::Project(project), LanPlace::Chat(project));
        let mut pass = pass(START);
        let mut allow = |permissions: &[Permission]| {
            let set = permissions.iter().copied().collect();
            pass.in_projects = [(project, set)].into();
            pass.clone()
        };
        let message = in_chat(1, 7, to(ChatTarget::Project(project)));
        let nothing = History::default();

        let projects = allow(&[Permission::ReadProjects, Permission::EditProjects]);
        assert!(projects.reads(here) && !projects.reads(chat));
        let denied = Err(ChangeRejected::MissingPermission);
        assert_eq!(
            projects.check_change(&message, Some(chat), &nothing),
            denied
        );

        let writer = allow(&[Permission::WriteChat]);
        assert!(!writer.reads(chat));
        assert_eq!(writer.check_change(&message, Some(chat), &nothing), Ok(()));
        let reader = allow(&[Permission::ReadChat]);
        assert!(reader.reads(chat) && !reader.reads(here));
        assert_eq!(reader.check_change(&message, Some(chat), &nothing), denied);

        // Noch einmal geschickt ist erlaubt, ändern nicht.
        let own = known(std::slice::from_ref(&message));
        assert_eq!(writer.check_change(&message, Some(chat), &own), Ok(()));
        let again = in_chat(2, 7, message.action.clone());
        let not_allowed = Err(ChangeRejected::NotAllowed);
        assert_eq!(writer.check_change(&again, Some(chat), &own), not_allowed);

        let foreign = known(&[in_chat(1, 8, message.action.clone())]);
        let deleted = in_chat(2, 7, Action::Delete);
        assert_eq!(writer.check_change(&deleted, Some(chat), &own), Ok(()));
        assert_eq!(
            writer.check_change(&deleted, Some(chat), &foreign),
            not_allowed
        );
        let admin = DevicePass {
            is_admin: true,
            ..writer
        };
        assert_eq!(admin.check_change(&deleted, Some(chat), &foreign), Ok(()));
    }

    /// Eine Änderung von Alex an einem Objekt unter dieser Kennung.
    fn in_area(project: Id) -> ChangeContent {
        ChangeContent {
            object: crate::ObjectRef {
                project,
                object: Id::from_u128(50),
            },
            ..in_chat(1, 7, crate::Action::Delete)
        }
    }

    #[test]
    fn shared_areas_have_a_place_unless_nothing_is_provided() {
        let mut pc = pass(START).temp_server.unwrap();
        let place_of = |pc: &TempServerPc, project| {
            let change = in_area(project);
            pc.place_of(&change, &History::default())
        };
        assert_eq!(place_of(&pc, STOCK), Some(LanPlace::Material));
        assert_eq!(place_of(&pc, WIKI), Some(LanPlace::Wiki));
        assert_eq!(place_of(&pc, GDTF), Some(LanPlace::Gdtf));
        assert_eq!(place_of(&pc, PLUGINS), Some(LanPlace::Plugins));
        assert_eq!(place_of(&pc, Id::from_u128(11)), None);
        pc.projects.clear();
        for project in [STOCK, WIKI, GDTF, PLUGINS] {
            assert_eq!(place_of(&pc, project), None);
        }
    }

    #[test]
    fn material_and_wiki_follow_the_general_rights() {
        let nothing = History::default();
        let areas = [
            (LanPlace::Material, STOCK, Area::Material),
            (LanPlace::Wiki, WIKI, Area::Wiki),
        ];
        for (place, project, area) in areas {
            let change = in_area(project);
            let allow = |permissions: &[Permission]| DevicePass {
                permissions: permissions.iter().copied().collect(),
                // Was in einem Projekt gilt, zählt hier nicht.
                in_projects: [(project, Permission::ALL.into_iter().collect())].into(),
                downloads_everywhere: false,
                ..pass(START)
            };
            let check = |pass: &DevicePass| pass.check_change(&change, Some(place), &nothing);
            let denied = Err(ChangeRejected::MissingPermission);

            let writer = allow(&[area.write()]);
            assert!(!writer.reads(place));
            assert_eq!(check(&writer), Ok(()));
            let reader = allow(&[area.read()]);
            assert!(reader.reads(place));
            assert_eq!(check(&reader), denied);
            let others = Permission::ALL.into_iter();
            let others: Vec<_> = others
                .filter(|one| ![area.read(), area.write()].contains(one))
                .collect();
            let other = allow(&others);
            assert!(!other.reads(place));
            assert_eq!(check(&other), denied);
            let admin = DevicePass {
                is_admin: true,
                ..other
            };
            assert!(admin.reads(place));
            assert_eq!(check(&admin), Ok(()));
        }
    }

    /// Lesen, schreiben, löschen und herunterladen sind auch am PC vier Rechte.
    #[test]
    fn libraries_need_their_own_right_for_everything() {
        let field = |name| crate::Field::new(name);
        let set = |field, value| crate::Action::Set { field, value };
        let text = crate::Value::Text("1.0".to_owned());
        let version = field("plugin.version.1.0");
        let cases = [
            (LanPlace::Gdtf, GDTF, set(field("gdtf.file"), text.clone())),
            (LanPlace::Plugins, PLUGINS, set(version.clone(), text)),
        ];
        let deletions = [
            (LanPlace::Gdtf, GDTF, Action::Delete),
            (LanPlace::Plugins, PLUGINS, Action::Delete),
            (
                LanPlace::Plugins,
                PLUGINS,
                set(version, crate::Value::Empty),
            ),
        ];
        let restored = [
            (LanPlace::Gdtf, GDTF, Action::Restore),
            (LanPlace::Plugins, PLUGINS, Action::Restore),
        ];
        let area = |place: LanPlace| place.area();
        let delete = |place| match place {
            LanPlace::Gdtf => Permission::DeleteGdtf,
            _ => Permission::DeletePlugins,
        };
        let writing = cases.into_iter().chain(restored);
        let writing = writing.map(|(place, id, action)| (place, id, action, area(place).write()));
        let deleting = deletions.into_iter();
        let deleting = deleting.map(|(place, id, action)| (place, id, action, delete(place)));
        for (place, project, action, needed) in writing.chain(deleting) {
            let change = ChangeContent {
                action,
                ..in_area(project)
            };
            for permission in Permission::ALL {
                let mut pass = pass(START);
                pass.permissions = [permission].into_iter().collect();
                pass.in_projects = [(project, Permission::ALL.into_iter().collect())].into();
                pass.downloads_everywhere = permission == Permission::DownloadFiles;
                let checked = pass.check_change(&change, Some(place), &History::default());
                assert_eq!(checked.is_ok(), permission == needed, "{permission:?}");
                assert_eq!(pass.reads(place), permission == area(place).read());
                assert_eq!(
                    pass.brings_contents(place),
                    permission == area(place).write()
                );
                assert_eq!(
                    pass.downloads_from_libraries(),
                    permission == Permission::DownloadFiles
                );
                pass.is_admin = true;
                let checked = pass.check_change(&change, Some(place), &History::default());
                assert_eq!(checked, Ok(()));
                assert!(pass.reads(place) && pass.brings_contents(place));
                assert!(pass.downloads_from_libraries());
            }
        }
    }

    #[test]
    fn rights_follow_the_project() {
        use crate::ProjectAccess;
        let [own, hidden, plain, elsewhere] = [10, 11, 12, 13].map(Id::from_u128);
        let account = crate::Account::new(
            Id::from_u128(7),
            [Permission::EditProjects, Permission::EditWiki]
                .into_iter()
                .collect(),
        );
        let person = Person::from_local_login(account, &crate::InitialSetup::open());
        let owner = ProjectAccess::OWNER;
        let nothing = ProjectAccess::exactly(PermissionSet::EMPTY);
        let accesses = [(own, owner), (hidden, nothing), (elsewhere, owner)]
            .into_iter()
            .collect();
        let issue = |projects: &[Id]| {
            let pc = TempServerPc {
                key: PC,
                projects: projects.iter().copied().collect(),
            };
            let name = AccountName::new("Alex").unwrap();
            DevicePass::issue(LAPTOP, person, &accesses, name, Some(pc), at(START))
        };
        let pass = issue(&[own, hidden, plain]);
        let change = |project| pass.may_at(LanPlace::Project(project), Permission::EditProjects);
        let reads = |pass: &DevicePass, project| pass.reads(LanPlace::Project(project));
        assert_eq!(
            [own, hidden, plain].map(|one| reads(&pass, one)),
            [true, false, false]
        );
        assert_eq!([own, hidden, plain].map(change), [true, false, true]);
        // Was in keinem Projekt vergeben wird, bleibt. Der Rest gilt überall.
        assert_eq!(
            pass.permissions,
            [Permission::EditWiki].into_iter().collect()
        );
        assert!(!pass.reads_projects());
        assert!(issue(&[own]).reads_projects());
        // Nicht bereitgestellt, also steht es auch nicht im Ausweis.
        assert!(!reads(&pass, elsewhere));
        assert_eq!(issue(&[]).permissions, account.permissions());
    }

    #[test]
    fn sharing_needs_its_own_permission() {
        let mut pass = pass(START);
        assert!(!pass.may_share_temporarily());
        pass.permissions = [Permission::ShareTemporarily].into_iter().collect();
        assert!(pass.may_share_temporarily());
        pass.permissions = PermissionSet::EMPTY;
        pass.is_admin = true;
        assert!(pass.may_share_temporarily());
    }

    #[test]
    fn pc_shares_only_chosen_projects() {
        let project = Id::from_u128(10);
        let pc = TempServerPc {
            key: PC,
            projects: [project, STOCK, WIKI, CHAT, GDTF, PLUGINS].into(),
        };
        assert!(pc.shares(project));
        for other in [Id::from_u128(11), STOCK, WIKI, CHAT, GDTF, PLUGINS] {
            assert!(!pc.shares(other), "{other}");
        }
    }

    #[test]
    fn end_of_time_does_not_overflow() {
        assert_eq!(pass(u64::MAX).valid_until, at(u64::MAX));
    }

    #[test]
    fn new_content_replaces_at_once_and_the_same_only_after_an_hour() {
        let old = pass(START);
        let hour = 60 * 60 * 1_000;
        assert!(!old.is_outdated_by(&old));
        assert!(!old.is_outdated_by(&pass(START + hour - 1)));
        assert!(old.is_outdated_by(&pass(START + hour)));
        // Die Uhr des Servers ging vor und ist jetzt richtig gestellt.
        assert!(old.is_outdated_by(&pass(START - 1)));

        let changes: [fn(&mut DevicePass); 4] = [
            |pass| pass.permissions = PermissionSet::EMPTY,
            |pass| pass.is_admin = true,
            |pass| pass.temp_server = None,
            |pass| pass.name = AccountName::new("Robin").unwrap(),
        ];
        for change in changes {
            let mut new = old.clone();
            change(&mut new);
            assert!(old.is_outdated_by(&new), "{new:?}");
        }
    }
}
