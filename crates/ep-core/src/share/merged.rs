use std::collections::{BTreeMap, BTreeSet};

use super::{Entry, EntryKind, FileTree};
use crate::{Id, Timestamp};

/// Eine Datei oder ein Ordner, wie er nach dem Abgleich in den Daten steht.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MergedEntry {
    pub is_folder: bool,
    /// Der Ordner, in dem der Eintrag liegen soll. `None` ist die oberste Ebene.
    pub parent: Option<Id>,
    /// Zeitstempel der Änderung, die `parent` zuletzt gesetzt hat.
    pub placed_at: Timestamp,
}

/// Ein Eintrag, der nicht im gewünschten Ordner liegen kann und deshalb auf der
/// obersten Ebene erscheint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Displaced {
    pub id: Id,
    pub wanted_parent: Id,
    pub reason: DisplacedReason,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisplacedReason {
    /// Den Ordner gibt es hier nicht: Er ist gelöscht oder noch nicht angekommen.
    ParentMissing,
    /// Der gewünschte Ordner ist in Wahrheit eine Datei.
    ParentIsFile,
    /// Mehrere Ordner wurden gleichzeitig ineinander verschoben. Dieser wurde
    /// als letzter verschoben.
    FoldersInCircle,
}

impl FileTree {
    /// Macht aus jedem abgeglichenen Stand einen gültigen Baum, auf jedem Gerät
    /// denselben. `entries` enthält alle nicht gelöschten Dateien und Ordner.
    ///
    /// Kein Eintrag geht verloren. Was nicht in seinem Ordner liegen kann,
    /// kommt samt Inhalt auf die oberste Ebene und wird gemeldet. Dort gelten
    /// nur noch Freigaben am Eintrag selbst und darunter, darum sieht dadurch
    /// niemand mehr als vorher.
    ///
    /// Bilden Ordner einen Kreis, weicht der zuletzt verschobene. Der älteste
    /// wäre die falsche Wahl: Das kann ein Ordner sein, den niemand angefasst
    /// hat.
    ///
    /// Das Ergebnis darf nicht als neue Änderung gespeichert werden. Kommt ein
    /// fehlender Ordner später an, liegt der Inhalt dann von selbst richtig.
    /// Freigaben werden danach wie sonst hinzugefügt.
    pub fn from_merged(entries: &BTreeMap<Id, MergedEntry>) -> (Self, Vec<Displaced>) {
        let mut displaced = Vec::new();
        let mut tree = Self::default();
        for (&id, entry) in entries {
            let problem = entry.parent.and_then(|wanted_parent| {
                let reason = match entries.get(&wanted_parent) {
                    None => DisplacedReason::ParentMissing,
                    Some(parent) if !parent.is_folder => DisplacedReason::ParentIsFile,
                    Some(_) => return None,
                };
                Some(Displaced {
                    id,
                    wanted_parent,
                    reason,
                })
            });
            displaced.extend(problem);
            let kind = if entry.is_folder {
                EntryKind::Folder
            } else {
                EntryKind::File
            };
            let parent = entry.parent.filter(|_| problem.is_none());
            tree.entries.insert(id, Entry { kind, parent });
        }

        // Jeder Eintrag hat höchstens einen Ordner über sich. Deshalb führt der
        // Weg nach oben in höchstens einen Kreis, und es reicht, dort eine
        // Verbindung zu lösen.
        let mut checked = BTreeSet::new();
        for &start in entries.keys() {
            let mut path = Vec::new();
            let mut next = Some(start);
            while let Some(id) = next
                && checked.insert(id)
            {
                path.push(id);
                next = tree.entries.get(&id).and_then(|entry| entry.parent);
            }
            // Endet der Weg bei einem Eintrag, der schon auf ihm liegt, ist das
            // ein Kreis. Sonst endet er oben oder auf einem geprüften Weg.
            let circle_start = path.iter().position(|id| Some(*id) == next);
            let last_moved = circle_start.and_then(|start| {
                path[start..]
                    .iter()
                    .filter_map(|id| Some((entries.get(id)?.placed_at, *id)))
                    .max()
            });
            if let Some((_, id)) = last_moved
                && let Some(entry) = tree.entries.get_mut(&id)
                && let Some(wanted_parent) = entry.parent.take()
            {
                displaced.push(Displaced {
                    id,
                    wanted_parent,
                    reason: DisplacedReason::FoldersInCircle,
                });
            }
        }
        displaced.sort_by_key(|entry| entry.id);
        (tree, displaced)
    }
}
