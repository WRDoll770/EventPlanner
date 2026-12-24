//! Regeln für Dateien, die ein Gerät für die Zeit ohne Verbindung behält.
//!
//! Die Person markiert Dateien und Ordner. Was daraus folgt, steht hier. Laden,
//! Speichern und Löschen gehören nicht hierher.

use std::collections::BTreeSet;

use crate::{FileNode, Id, NodeKind, Permission, PermissionSet, ProjectFiles};

/// Wie das Gerät gerade zum Hauptserver steht.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServerContact {
    /// Der Abgleich läuft. Was das Gerät über Dateien und Rechte weiß, ist aktuell.
    Connected,
    /// Der Server ist nicht erreichbar.
    Missing,
    /// Der Server ist erreichbar, erkennt die Anmeldung aber nicht mehr an, zum
    /// Beispiel weil das Konto gesperrt ist.
    SignedOut,
}

/// Was für eine Datei gilt, von der das Gerät eine Kopie hat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CopyClaim {
    /// Sie oder ein Ordner darüber ist markiert, und die Person darf sie herunterladen.
    Wanted,
    /// Die Person will sie hier nicht mehr behalten.
    Unmarked,
    /// Sie ist gelöscht, oder die Person hat keinen Zugriff oder kein Recht mehr.
    Lost,
}

/// Bleibt eine Kopie auf dem Gerät?
///
/// Ohne Verbindung bleibt auch, was verloren scheint. Eine Löschung kann der Server
/// noch ablehnen, und dann fehlte die Datei ausgerechnet ohne Netz.
pub const fn keeps_copy(contact: ServerContact, claim: CopyClaim) -> bool {
    match (contact, claim) {
        (ServerContact::SignedOut, _) | (_, CopyClaim::Unmarked) => false,
        (_, CopyClaim::Wanted) | (ServerContact::Missing, CopyClaim::Lost) => true,
        (ServerContact::Connected, CopyClaim::Lost) => false,
    }
}

impl ProjectFiles {
    /// Alle Dateien, die das Gerät behalten soll.
    ///
    /// `marked` sind die markierten Dateien und Ordner dieses Projekts, `permissions`
    /// die Rechte der Person darin.
    pub fn to_keep(&self, marked: &BTreeSet<Id>, permissions: PermissionSet) -> Vec<&FileNode> {
        self.nodes
            .iter()
            .filter(|(id, node)| {
                matches!(node.kind, NodeKind::File(_))
                    && self.copy_claim(**id, marked, permissions) == CopyClaim::Wanted
            })
            .map(|(_, node)| node)
            .collect()
    }

    /// Was für die Datei `id` gilt, sonst wie [`Self::to_keep`].
    pub fn copy_claim(
        &self,
        id: Id,
        marked: &BTreeSet<Id>,
        permissions: PermissionSet,
    ) -> CopyClaim {
        let is_known = self.nodes.contains_key(&id);
        let is_marked = marked.iter().any(|top| self.tree.is_within(id, *top));
        if marked.is_empty() || (is_known && !is_marked) {
            return CopyClaim::Unmarked;
        }
        let may_keep = [Permission::ReadFiles, Permission::DownloadFiles]
            .iter()
            .all(|needed| permissions.contains(*needed));
        if is_known && may_keep {
            CopyClaim::Wanted
        } else {
            CopyClaim::Lost
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Action, Change, FileContent, FileName, History, WallTime};

    const PROJECT: Id = Id::from_u128(1);
    const LIGHT: Id = Id::from_u128(10);
    const PLANS: Id = Id::from_u128(11);
    const PLAN: Id = Id::from_u128(20);
    const SHOW: Id = Id::from_u128(21);

    /// Licht/Pläne/Plan und daneben Show.
    fn files(deleted: &[Id]) -> ProjectFiles {
        let name = |text| FileName::new(text).unwrap();
        let content = FileContent {
            hash: [1; 32],
            size: 5,
        };
        let mut all = vec![
            (LIGHT, FileNode::create_folder(&name("Licht"), None)),
            (PLANS, FileNode::create_folder(&name("Pläne"), Some(LIGHT))),
            (
                PLAN,
                FileNode::create_file(&name("Plan"), Some(PLANS), content),
            ),
            (SHOW, FileNode::create_file(&name("Show"), None, content)),
        ];
        all.extend(deleted.iter().map(|id| (*id, vec![Action::Delete])));
        let mut history = History::default();
        let mut ids = (1000..).map(Id::from_u128);
        for (object, actions) in all {
            for action in actions {
                let object = FileNode::object(PROJECT, object);
                let (now, person) = (WallTime::from_unix_millis(0), Id::from_u128(100));
                let id = ids.next().unwrap();
                let content = history.next_change(id, now, person, person, object, action);
                history.insert(Change {
                    content: content.unwrap(),
                    signature: None,
                });
            }
        }
        ProjectFiles::from_history(&history, PROJECT)
    }

    fn rights(all: &[Permission]) -> PermissionSet {
        all.iter().copied().collect()
    }

    const BOTH: [Permission; 2] = [Permission::ReadFiles, Permission::DownloadFiles];

    #[test]
    fn marks_reach_everything_inside_a_folder() {
        let files = files(&[]);
        let kept = |marked: &[Id]| -> Vec<Id> {
            let marked = marked.iter().copied().collect();
            let kept = files.to_keep(&marked, rights(&BOTH));
            kept.into_iter().map(|node| node.object.object).collect()
        };
        assert_eq!(kept(&[]), []);
        assert_eq!(kept(&[LIGHT]), [PLAN]);
        assert_eq!(kept(&[PLANS, PLAN]), [PLAN]);
        assert_eq!(kept(&[SHOW]), [SHOW]);
        assert_eq!(kept(&[LIGHT, SHOW]), [PLAN, SHOW]);
        // Diesen Eintrag gibt es nicht mehr.
        assert_eq!(kept(&[Id::from_u128(99)]), []);
    }

    #[test]
    fn copies_need_both_rights_and_an_existing_file() {
        let marked = BTreeSet::from([LIGHT]);
        let claim = |files: &ProjectFiles, id, all: &[Permission]| {
            files.copy_claim(id, &marked, rights(all))
        };
        let all = files(&[]);
        assert_eq!(claim(&all, PLAN, &BOTH), CopyClaim::Wanted);
        for missing in [&[][..], &BOTH[..1], &BOTH[1..]] {
            assert_eq!(claim(&all, PLAN, missing), CopyClaim::Lost);
            assert_eq!(
                all.to_keep(&marked, rights(missing)),
                Vec::<&FileNode>::new()
            );
        }
        assert_eq!(claim(&all, SHOW, &BOTH), CopyClaim::Unmarked);
        let without_plan = files(&[PLAN]);
        assert_eq!(claim(&without_plan, PLAN, &BOTH), CopyClaim::Lost);
        // Markiert ist nichts mehr, dann ist auch der Verlust egal.
        let nothing = BTreeSet::new();
        let unmarked = without_plan.copy_claim(PLAN, &nothing, rights(&BOTH));
        assert_eq!(unmarked, CopyClaim::Unmarked);
    }

    #[test]
    fn lost_copies_go_as_soon_as_the_server_answers() {
        use CopyClaim::{Lost, Unmarked, Wanted};
        use ServerContact::{Connected, Missing, SignedOut};

        for (contact, claim, stays) in [
            (Connected, Wanted, true),
            (Connected, Unmarked, false),
            (Connected, Lost, false),
            (Missing, Wanted, true),
            (Missing, Unmarked, false),
            (Missing, Lost, true),
            (SignedOut, Wanted, false),
            (SignedOut, Unmarked, false),
            (SignedOut, Lost, false),
        ] {
            assert_eq!(keeps_copy(contact, claim), stays, "{contact:?} {claim:?}");
        }
    }
}
