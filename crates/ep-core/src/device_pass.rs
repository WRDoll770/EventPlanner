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
    AccountName, ChangeContent, Id, Permission, PermissionSet, Person, ProjectAccesses, PublicKey,
    WallTime, chat::CHAT, gdtf::GDTF, plugin::PLUGINS, stock::STOCK, wiki::WIKI,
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
    /// Gehört ein Objekt aus diesem Projekt in den Abgleich über den PC?
    ///
    /// Material, Wiki, Chat, GDTF-Ablage und Plugins haben keine Projekte. Im Chat
    /// stehen auch Direktnachrichten, die der PC nicht sehen darf.
    pub fn shares(&self, project: Id) -> bool {
        ![STOCK, WIKI, CHAT, GDTF, PLUGINS].contains(&project) && self.projects.contains(&project)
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
    /// Vorher müssen Ausweis und Unterschrift geprüft sein. Ob die Änderung eine
    /// Datei betrifft und zu einem bereitgestellten Projekt gehört, prüft der
    /// Aufrufer. Endgültig entscheidet der Hauptserver mit [`crate::judge`].
    pub fn check_change(&self, change: &ChangeContent) -> Result<(), ChangeRejected> {
        if change.author != self.account {
            Err(ChangeRejected::WrongAuthor)
        } else if self.may_in(change.object.project, Permission::EditProjects) {
            Ok(())
        } else {
            Err(ChangeRejected::MissingPermission)
        }
    }

    /// Darf die Person am temporären Server Dateien kurz teilen?
    pub fn may_share_temporarily(&self) -> bool {
        self.is_admin || self.permissions.contains(Permission::ShareTemporarily)
    }

    fn may_in(&self, project: Id, permission: Permission) -> bool {
        let permissions = self.in_projects.get(&project).unwrap_or(&self.permissions);
        self.is_admin || permissions.contains(permission)
    }

    /// Darf die Person dieses Projekt lesen? Sonst bekommt sie daraus nichts, auch
    /// nicht das selbst Geschriebene.
    pub fn reads_project(&self, project: Id) -> bool {
        self.may_in(project, Permission::ReadProjects)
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
    MissingPermission,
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
    use crate::{Account, InitialSetup, Permission};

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
        assert_eq!(pass.check_change(&change(7)), Ok(()));
        let foreign = Err(ChangeRejected::WrongAuthor);
        assert_eq!(pass.check_change(&change(8)), foreign);

        pass.in_projects.clear();
        pass.permissions = [Permission::EditMaterial].into_iter().collect();
        let denied = Err(ChangeRejected::MissingPermission);
        assert_eq!(pass.check_change(&change(7)), denied);

        // Admins dürfen alles, aber auch nur unter ihrem eigenen Namen.
        pass.is_admin = true;
        assert_eq!(pass.check_change(&change(7)), Ok(()));
        assert_eq!(pass.check_change(&change(8)), foreign);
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
        let owner = ProjectAccess {
            is_owner: true,
            entry: None,
        };
        let nothing = ProjectAccess {
            is_owner: false,
            entry: Some(PermissionSet::EMPTY),
        };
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
        let change = |project| pass.may_in(project, Permission::EditProjects);
        assert_eq!(
            [own, hidden, plain].map(|one| pass.reads_project(one)),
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
        assert!(!pass.reads_project(elsewhere));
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
