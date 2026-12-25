//! Was die Person an diesem Gerät nicht sehen darf, obwohl es hier gespeichert ist.
//!
//! Am temporären Server speichert der PC auch Material, Wiki, GDTF-Ablage und Plugins für
//! andere, wenn seine Person sie nicht lesen darf. Sobald der Hauptserver zurück ist,
//! verschwindet das hier.
//! Ebenso ist es bei neuen und geänderten Dateien. Den Chat blendet die Oberfläche selbst
//! aus.

use std::{borrow::Cow, collections::BTreeSet};

use ep_core::{Area, Change, ChangeContent, DevicePass, History, Id, LanPlace, Permission};
use ep_store::Snapshot;

/// Die Person an diesem Gerät. Ohne Angaben sieht sie alles.
#[derive(Clone, Debug, Default)]
pub struct Viewer {
    pub account: Option<Id>,
    /// Die Bereiche aus [`SHARED`], die sie nicht lesen darf.
    pub unreadable: BTreeSet<Area>,
    /// Einzelne Änderungen an Dateien, siehe
    /// [`LanFiles::hidden_changes`](crate::lan_files::LanFiles::hidden_changes).
    pub hidden: BTreeSet<Id>,
}

/// Bereiche ohne Projekt, die der PC auch für andere speichert.
const SHARED: [(Area, LanPlace); 4] = [
    (Area::Material, LanPlace::Material),
    (Area::Wiki, LanPlace::Wiki),
    (Area::Gdtf, LanPlace::Gdtf),
    (Area::Plugins, LanPlace::Plugins),
];

/// Welche der Bereiche aus [`Viewer::unreadable`] ohne diese Rechte unlesbar sind.
pub fn unreadable(may: impl Fn(Permission) -> bool) -> BTreeSet<Area> {
    let areas = SHARED.into_iter().map(|(area, _)| area);
    areas.filter(|area| !may(area.read())).collect()
}

impl Viewer {
    /// Mit den Rechten aus dem eigenen Ausweis.
    pub fn of_pass(pass: &DevicePass) -> Self {
        let unreadable = SHARED.into_iter().filter(|(_, place)| !pass.reads(*place));
        Self {
            account: Some(pass.account),
            unreadable: unreadable.map(|(area, _)| area).collect(),
            hidden: BTreeSet::new(),
        }
    }

    /// Eigenes bleibt zu sehen, bis der Hauptserver es hat. Was er bestätigt hat, durfte
    /// die Person sehen.
    pub fn sees(&self, change: &ChangeContent, state: &Snapshot) -> bool {
        !self.hidden.contains(&change.id)
            && (Some(change.author) == self.account
                || !self.unreadable.contains(&Area::of(change.object))
                || !state.unconfirmed.contains(&change.id))
    }

    /// Der Verlauf ohne das Verborgene.
    pub fn visible<'a>(&self, state: &'a Snapshot) -> Cow<'a, History> {
        if self.unreadable.is_empty() {
            return Cow::Borrowed(&state.history);
        }
        let mut history = History::default();
        for (content, signature) in state.history.iter() {
            if self.sees(content, state) {
                history.insert(Change {
                    content: content.clone(),
                    signature: signature.cloned(),
                });
            }
        }
        Cow::Owned(history)
    }
}

#[cfg(test)]
mod tests {
    use ep_core::{
        Action, GdtfFile, ObjectRef, Plugin, Project, StockItem, Timestamp, WallTime, WikiPage,
    };

    use super::*;

    #[test]
    fn only_foreign_unconfirmed_changes_are_hidden() {
        let [me, other, id] = [1, 2, 50].map(Id::from_u128);
        let change = |author, object: ObjectRef| ChangeContent {
            timestamp: Timestamp::from_parts(WallTime::from_unix_millis(1), 0, author),
            id,
            author,
            object,
            action: Action::Delete,
            seen: [].into(),
            seen_decisions: [].into(),
        };
        let pending = Snapshot {
            unconfirmed: [id].into(),
            ..Snapshot::default()
        };
        let viewer = Viewer {
            account: Some(me),
            unreadable: unreadable(|permission| permission != Permission::ReadMaterial),
            hidden: BTreeSet::new(),
        };
        let foreign = change(other, StockItem::object(id));
        assert!(!viewer.sees(&foreign, &pending));
        assert!(viewer.sees(&foreign, &Snapshot::default()));
        assert!(viewer.sees(&change(me, StockItem::object(id)), &pending));
        for object in [WikiPage::object(id), Project::object(id)] {
            assert!(viewer.sees(&change(other, object), &pending));
        }
        assert!(Viewer::default().sees(&foreign, &pending));
        let nothing = Viewer {
            unreadable: unreadable(|_| false),
            ..viewer
        };
        for object in [Plugin::object(id), GdtfFile::object_with_id(id)] {
            assert!(!nothing.sees(&change(other, object), &pending));
            assert!(nothing.sees(&change(me, object), &pending));
        }
    }
}
