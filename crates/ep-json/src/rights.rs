//! Die Rechte des angemeldeten Kontos in einzelnen Projekten, so wie der Hauptserver
//! sie nennt. So merken sich Website und Desktop-App sie auch für die Zeit ohne Netz.

use std::collections::BTreeMap;

use ep_core::{Permission, PermissionSet, ProjectAccess, ProjectAccesses};
use serde::{Deserialize, Serialize};

/// Nur Projekte, in denen etwas anderes gilt als die allgemeinen Rechte. Der
/// Schlüssel ist die Kennung des Projekts.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RightsByProject(BTreeMap<String, ProjectRights>);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct ProjectRights {
    is_owner: bool,
    /// Alles, was das Konto dort darf, auch mit allgemeinen Rechten, siehe [`Permission::code`].
    permissions: Vec<String>,
}

impl RightsByProject {
    pub fn from_json(text: &str) -> Option<Self> {
        serde_json::from_str(text).ok()
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("nur Texte, das geht immer")
    }

    /// Was ein neuerer Server nennt und diese Version nicht kennt, zählt nicht.
    pub fn accesses(&self) -> ProjectAccesses {
        self.0
            .iter()
            .filter_map(|(project, rights)| {
                let access = ProjectAccess {
                    is_owner: rights.is_owner,
                    ..ProjectAccess::exactly(read_codes(&rights.permissions))
                };
                Some((project.parse().ok()?, access))
            })
            .collect()
    }

    /// In welchen Projekten darf das Konto Konflikte entscheiden und in welchen nicht?
    /// Die übrigen richten sich nach dem allgemeinen Recht.
    pub fn resolving(&self, is_admin: bool) -> BTreeMap<String, bool> {
        let resolves = |access: ProjectAccess| {
            let permissions = access.permissions(PermissionSet::EMPTY);
            is_admin || permissions.contains(Permission::ResolveConflicts)
        };
        self.accesses()
            .iter()
            .map(|(project, access)| (project.to_string(), resolves(access)))
            .collect()
    }
}

/// Rechte, die diese Version noch nicht kennt, zählen nicht.
pub fn read_codes(codes: &[String]) -> PermissionSet {
    let codes = codes.iter().map(String::as_str);
    codes.filter_map(Permission::from_code).collect()
}

#[cfg(test)]
mod tests {
    use ep_core::Id;

    use super::*;

    #[test]
    fn answer_of_the_server_is_understood_and_kept() {
        let [own, other, plain] = [1, 2, 3].map(Id::from_u128);
        let text = format!(
            r#"{{"{own}":{{"is_owner":true,"permissions":["resolve_conflicts"]}},
                "{other}":{{"is_owner":false,"permissions":["read_projects","fly"],"new":1}},
                "kein Projekt":{{"is_owner":true,"permissions":[]}}}}"#
        );
        let rights = RightsByProject::from_json(&text).unwrap();
        assert_eq!(
            RightsByProject::from_json(&rights.to_json()),
            Some(rights.clone())
        );

        let accesses = rights.accesses();
        assert!(accesses.get(own).is_owner);
        let expected = [Permission::ReadProjects].into_iter().collect();
        assert_eq!(accesses.get(other), ProjectAccess::exactly(expected));
        assert_eq!(accesses.get(plain), ProjectAccess::GENERAL);
        assert_eq!(accesses.iter().count(), 2);

        let resolving = |is_admin| rights.resolving(is_admin).into_values().collect::<Vec<_>>();
        assert_eq!(resolving(false), [true, false]);
        assert_eq!(resolving(true), [true, true]);
        assert_eq!(RightsByProject::from_json("[]"), None);
    }
}
