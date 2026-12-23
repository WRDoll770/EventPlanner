//! Rechte in einem einzelnen Projekt: Owner, Rollen und Einträge für Personen.
//!
//! Die allgemeinen Rechte einer Person gelten in jedem Projekt. Rolle und Eintrag geben
//! dort weitere dazu. Was der Eintrag ausdrücklich verbietet, darf sie in diesem Projekt
//! nicht, egal woher sie es sonst hätte. Mit [`Person::within`] gelten danach dieselben
//! Regeln wie überall.

use std::{collections::BTreeMap, error::Error, fmt};

use super::{Denied, Permission, PermissionSet, Person};
use crate::Id;

impl Permission {
    /// Alle Rechte, die sich in einem Projekt einzeln vergeben lassen.
    pub const IN_PROJECT: [Self; 9] = [
        Self::ReadProjects,
        Self::EditProjects,
        Self::ReadFiles,
        Self::ViewAllFiles,
        Self::WriteFiles,
        Self::DownloadFiles,
        Self::ReadChat,
        Self::WriteChat,
        Self::ResolveConflicts,
    ];

    const IN_PROJECT_BITS: u32 = {
        let (mut bits, mut index) = (0, 0);
        while index < Self::IN_PROJECT.len() {
            bits |= Self::IN_PROJECT[index].bit();
            index += 1;
        }
        bits
    };

    /// Lässt es sich in einem Projekt vergeben? Alles andere gilt für den ganzen
    /// Server, und das vergeben nur Admins.
    pub const fn is_for_projects(self) -> bool {
        Self::IN_PROJECT_BITS & self.bit() != 0
    }
}

impl PermissionSet {
    /// Alles, was sich in einem Projekt vergeben lässt.
    pub const ALL_IN_PROJECT: Self = Self(Permission::IN_PROJECT_BITS);

    /// Nur, was sich in einem Projekt vergeben lässt.
    #[must_use]
    pub const fn in_project(self) -> Self {
        Self(self.0 & Permission::IN_PROJECT_BITS)
    }
}

/// Was für eine Person in einem Projekt ausdrücklich eingestellt ist.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(kani, derive(kani::Arbitrary))]
pub struct Exceptions {
    granted: PermissionSet,
    revoked: PermissionSet,
}

impl Exceptions {
    /// Ausdrücklich erlaubt.
    pub const fn granted(self) -> PermissionSet {
        self.granted
    }

    /// Ausdrücklich verboten, auch wenn die Person es allgemein oder mit ihrer Rolle
    /// dürfte.
    pub const fn revoked(self) -> PermissionSet {
        self.revoked
    }

    /// `None` heißt: nichts eingestellt.
    #[must_use]
    pub const fn with(self, permission: Permission, enabled: Option<bool>) -> Self {
        Self {
            granted: self.granted.with(permission, matches!(enabled, Some(true))),
            revoked: self
                .revoked
                .with(permission, matches!(enabled, Some(false))),
        }
    }
}

/// Der Eintrag einer Person in einem Projekt.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProjectEntry {
    pub role: Option<Id>,
    pub exceptions: Exceptions,
}

impl ProjectEntry {
    /// Steht nichts darin, braucht es ihn nicht.
    pub fn is_empty(self) -> bool {
        self == Self::default()
    }

    /// Was daraus folgt, wenn die Rolle `role` erlaubt. Ohne Rolle ist das leer.
    pub const fn access(self, is_owner: bool, role: PermissionSet) -> ProjectAccess {
        ProjectAccess {
            is_owner,
            granted: PermissionSet(role.0 | self.exceptions.granted.0).in_project(),
            revoked: self.exceptions.revoked.in_project(),
        }
    }
}

/// Was in einem Projekt für eine Person anders ist als sonst.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(kani, derive(kani::Arbitrary))]
pub struct ProjectAccess {
    pub is_owner: bool,
    /// Kommt zu den allgemeinen Rechten dazu.
    pub granted: PermissionSet,
    /// Gilt hier nicht, egal woher es sonst käme.
    pub revoked: PermissionSet,
}

impl ProjectAccess {
    /// Es gelten nur die allgemeinen Rechte.
    pub const GENERAL: Self = Self {
        is_owner: false,
        granted: PermissionSet::EMPTY,
        revoked: PermissionSet::EMPTY,
    };

    pub const OWNER: Self = Self {
        is_owner: true,
        ..Self::GENERAL
    };

    /// Genau diese Rechte, egal welche allgemeinen die Person hat. So merkt sich ein
    /// Gerät, was der Server schon ausgerechnet hat.
    pub const fn exactly(permissions: PermissionSet) -> Self {
        Self {
            is_owner: false,
            granted: permissions.in_project(),
            revoked: PermissionSet(Permission::IN_PROJECT_BITS & !permissions.0),
        }
    }

    /// Was jemand mit den allgemeinen Rechten `general` in dem Projekt darf.
    pub const fn permissions(self, general: PermissionSet) -> PermissionSet {
        if self.is_owner {
            return PermissionSet::ALL_IN_PROJECT;
        }
        PermissionSet((general.0 | self.granted.0) & !self.revoked.0).in_project()
    }
}

impl Person {
    /// Dieselbe Person mit den Rechten, die sie in einem Projekt hat.
    ///
    /// Das Ergebnis gilt nur für Prüfungen in diesem Projekt. Rechte für den ganzen
    /// Server und der Adminstatus bleiben, wie sie sind.
    #[must_use]
    pub const fn within(self, access: ProjectAccess) -> Self {
        let mut person = self;
        let general = person.account.permissions;
        let in_project = access.permissions(general);
        let elsewhere = general.0 & !Permission::IN_PROJECT_BITS;
        person.account.permissions = PermissionSet(elsewhere | in_project.0);
        person
    }

    /// Darf die Person in dem Projekt Rollen anlegen und Rechte vergeben?
    pub const fn check_managing_project(self, access: ProjectAccess) -> Result<(), Denied> {
        if self.is_admin || access.is_owner {
            Ok(())
        } else {
            Err(Denied::NotOwner)
        }
    }

    /// Darf die Person dieses Recht in dem Projekt vergeben oder entziehen?
    ///
    /// Rechte für den ganzen Server gehören nicht dazu, auch nicht bei Admins. Sonst
    /// bekäme sie jemand über den Umweg einer Rolle.
    pub const fn check_granting(
        self,
        access: ProjectAccess,
        permission: Permission,
    ) -> Result<(), Denied> {
        if !permission.is_for_projects() {
            return Err(Denied::NotInProject(permission));
        }
        self.check_managing_project(access)
    }

    /// Darf die Person bestimmen, wer Owner ist? Das dürfen nur Admins.
    pub const fn check_changing_owners(self) -> Result<(), Denied> {
        if self.is_admin {
            Ok(())
        } else {
            Err(Denied::NotAdmin)
        }
    }

    /// Wird die Person Owner eines Projekts, das sie anlegt?
    ///
    /// Owner sehen ihr Projekt. Wer Projekte nur schreiben darf, soll aber auch das
    /// Eigene nicht sehen. Für so ein Projekt bestimmt ein Admin den Owner.
    pub const fn owns_new_projects(self) -> bool {
        self.is_admin || self.account.permissions.contains(Permission::ReadProjects)
    }
}

/// Alle Projekte, in denen für eine Person etwas anderes gilt als sonst.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProjectAccesses(BTreeMap<Id, ProjectAccess>);

impl ProjectAccesses {
    pub fn get(&self, project: Id) -> ProjectAccess {
        self.0.get(&project).copied().unwrap_or_default()
    }

    pub fn iter(&self) -> impl Iterator<Item = (Id, ProjectAccess)> {
        self.0.iter().map(|(project, access)| (*project, *access))
    }

    /// Die Person mit den Rechten, die in `project` gelten. `None` steht für alles,
    /// was zu keinem Projekt gehört.
    pub fn person(&self, person: Person, project: Option<Id>) -> Person {
        project.map_or(person, |project| person.within(self.get(project)))
    }

    /// Hat die Person dieses Recht allgemein oder wenigstens in einem Projekt?
    pub fn has_anywhere(&self, person: Person, permission: Permission) -> bool {
        let has = |person: Person| {
            person.is_admin() || person.account().permissions().contains(permission)
        };
        has(person) || self.0.values().any(|access| has(person.within(*access)))
    }
}

impl FromIterator<(Id, ProjectAccess)> for ProjectAccesses {
    fn from_iter<T: IntoIterator<Item = (Id, ProjectAccess)>>(accesses: T) -> Self {
        Self(accesses.into_iter().collect())
    }
}

/// Name einer Rolle in einem Projekt.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RoleName(String);

impl RoleName {
    pub const MAX_CHARS: usize = 40;

    /// Leerzeichen am Rand fallen weg, weil man sie beim Tippen nicht sieht.
    pub fn new(text: &str) -> Result<Self, InvalidRoleName> {
        let text = text.trim();
        let is_valid = !text.is_empty()
            && text.chars().count() <= Self::MAX_CHARS
            && !text.chars().any(char::is_control);
        is_valid
            .then(|| Self(text.to_owned()))
            .ok_or(InvalidRoleName)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Form zum Vergleichen. „Licht“ und „licht“ sind dieselbe Rolle.
    pub fn key(&self) -> String {
        self.0.to_lowercase()
    }
}

/// Der Name ist leer, zu lang oder enthält Steuerzeichen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidRoleName;

impl fmt::Display for InvalidRoleName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Der Name der Rolle muss 1 bis {} Zeichen lang sein",
            RoleName::MAX_CHARS
        )
    }
}

impl Error for InvalidRoleName {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Account, Area, InitialSetup, Object, ObjectRef};

    const HERE: Id = Id::from_u128(1);
    const ELSEWHERE: Id = Id::from_u128(2);

    fn set(permissions: &[Permission]) -> PermissionSet {
        permissions.iter().copied().collect()
    }

    fn person(permissions: &[Permission]) -> Person {
        let account = Account::new(Id::from_u128(7), set(permissions));
        Person::from_local_login(account, &InitialSetup::open())
    }

    fn admin() -> Person {
        let mut setup = InitialSetup::open();
        setup.complete(Id::from_u128(7)).unwrap();
        Person::from_local_login(person(&[]).account(), &setup)
    }

    fn access(granted: &[Permission], revoked: &[Permission]) -> ProjectAccess {
        ProjectAccess {
            is_owner: false,
            granted: set(granted),
            revoked: set(revoked),
        }
    }

    const OWNER: ProjectAccess = ProjectAccess::OWNER;

    #[test]
    fn list_and_bits_name_the_same_permissions() {
        for permission in Permission::ALL {
            let is_listed = Permission::IN_PROJECT.contains(&permission);
            assert_eq!(permission.is_for_projects(), is_listed, "{permission}");
        }
    }

    #[test]
    fn entry_gives_and_takes_only_in_its_project() {
        let here = access(&[Permission::ReadChat], &[Permission::ReadProjects]);
        let accesses: ProjectAccesses = [(HERE, here)].into_iter().collect();
        let person = person(&[
            Permission::ReadProjects,
            Permission::ReadFiles,
            Permission::ReadWiki,
        ]);
        let reads = |project: Id, area: Area| {
            let object = ObjectRef {
                project,
                object: project,
            };
            let person = accesses.person(person, Some(project));
            person.check_reading(area, object).is_ok()
        };
        assert!(reads(HERE, Area::ProjectChat));
        assert!(!reads(HERE, Area::Projects));
        // Dazu steht nichts im Eintrag, also zählt das allgemeine Recht.
        assert!(reads(HERE, Area::Files));
        assert!(reads(ELSEWHERE, Area::Projects));
        assert!(!reads(ELSEWHERE, Area::ProjectChat));
        // Was für den ganzen Server gilt, bleibt.
        assert!(reads(HERE, Area::Wiki));
        assert_eq!(accesses.person(person, None), person);

        assert!(accesses.has_anywhere(person, Permission::ReadChat));
        assert!(accesses.has_anywhere(person, Permission::ReadProjects));
        assert!(!accesses.has_anywhere(person, Permission::WriteChat));
        assert!(accesses.has_anywhere(admin(), Permission::WriteChat));
    }

    #[test]
    fn a_ban_wins_over_general_rights_and_role() {
        let (read, files) = (Permission::ReadProjects, Permission::ReadFiles);
        let (chat, edit) = (Permission::ReadChat, Permission::EditProjects);
        let role = set(&[read, files]);
        let entry = ProjectEntry {
            role: Some(Id::from_u128(3)),
            exceptions: Exceptions::default()
                .with(files, Some(false))
                .with(edit, Some(false))
                .with(chat, Some(true)),
        };
        let allowed = |general: &[Permission]| entry.access(false, role).permissions(set(general));
        assert_eq!(allowed(&[]), set(&[read, chat]));
        assert_eq!(allowed(&[edit, files]), set(&[read, chat]));
        // Später allgemein erlaubt, gilt es auch hier.
        let write = Permission::WriteChat;
        assert_eq!(allowed(&[write]), set(&[read, chat, write]));
        let owner = entry.access(true, role).permissions(set(&[]));
        assert_eq!(owner, PermissionSet::ALL_IN_PROJECT);

        let undone = [files, edit, chat]
            .into_iter()
            .fold(entry.exceptions, |rest, one| rest.with(one, None));
        assert_eq!(undone, Exceptions::default());
        assert!(!entry.is_empty() && ProjectEntry::default().is_empty());
    }

    #[test]
    fn server_wide_rights_never_come_from_a_project() {
        let everything = ProjectEntry {
            role: None,
            exceptions: Permission::ALL
                .into_iter()
                .fold(Exceptions::default(), |all, one| all.with(one, Some(true))),
        };
        let all = set(&Permission::ALL);
        for access in [
            OWNER,
            everything.access(false, all),
            ProjectAccess::exactly(all),
            access(&Permission::ALL, &[]),
        ] {
            let inside = person(&[]).within(access);
            assert_eq!(
                inside.account().permissions(),
                PermissionSet::ALL_IN_PROJECT
            );
            assert!(!inside.is_admin());
            let wiki = Object::WikiPage(HERE);
            assert!(inside.check(Permission::ReadWiki, wiki).is_err());
        }
        // Und dort lassen sie sich auch nicht nehmen.
        let inside = person(&[Permission::ReadWiki]).within(access(&[], &Permission::ALL));
        assert_eq!(inside, person(&[Permission::ReadWiki]));
    }

    #[test]
    fn who_manages_a_project() {
        let general = ProjectAccess::GENERAL;
        let everything = person(&Permission::ALL);
        for (person, access, expected) in [
            (everything, general, Err(Denied::NotOwner)),
            (
                everything,
                access(&Permission::ALL, &[]),
                Err(Denied::NotOwner),
            ),
            (person(&[]), OWNER, Ok(())),
            (admin(), general, Ok(())),
        ] {
            assert_eq!(person.check_managing_project(access), expected);
            let granting = person.check_granting(access, Permission::ReadChat);
            assert_eq!(granting, expected);
            let wiki = Permission::EditWiki;
            let too_much = Err(Denied::NotInProject(wiki));
            assert_eq!(person.check_granting(access, wiki), too_much);
        }
        assert_eq!(admin().check_changing_owners(), Ok(()));
        assert_eq!(everything.check_changing_owners(), Err(Denied::NotAdmin));
    }

    #[test]
    fn whoever_only_writes_does_not_own_new_projects() {
        assert!(!person(&[Permission::EditProjects]).owns_new_projects());
        assert!(person(&[Permission::ReadProjects]).owns_new_projects());
        assert!(admin().owns_new_projects());
    }

    #[test]
    fn role_names_are_short_and_visible() {
        let longest = "ä".repeat(RoleName::MAX_CHARS);
        assert_eq!(RoleName::new(" Licht ").unwrap().as_str(), "Licht");
        assert!(RoleName::new(&longest).is_ok());
        for wrong in ["", "  ", "a\nb", &format!("{longest}a")] {
            assert_eq!(RoleName::new(wrong), Err(InvalidRoleName));
        }
        let key = |name| RoleName::new(name).unwrap().key();
        assert_eq!(key("Licht"), key("LICHT"));
    }
}
