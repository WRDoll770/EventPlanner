//! Übergibt ausgewählte Projekte, die ohne Server entstanden sind, an ein Konto.

use std::collections::{BTreeMap, BTreeSet};

use crate::{
    Action, ChangeContent, History, Id, ObjectRef, StockItem, StockUnit, Timestamp, Value,
};

/// Alle Änderungen der `projects` und des Materials, das sie brauchen, so als
/// hätte `author` sie auf `device` geschrieben.
///
/// Der Server nimmt nur Einträge der angemeldeten Person und des Geräts an, das
/// sie sendet. Kennungen, Uhrzeiten und was jede Änderung kannte, bleiben
/// gleich. Darum bleibt der ganze Verlauf erhalten, und wer dasselbe zweimal
/// übergibt, erkennt es an den Kennungen wieder.
///
/// Sortiert ist das Ergebnis von alt nach neu.
pub fn hand_over(
    history: &History,
    projects: &BTreeSet<Id>,
    device: Id,
    author: Id,
) -> Vec<ChangeContent> {
    let stock = needed_stock(history, projects);
    let mut changes: Vec<_> = history
        .iter()
        .map(|(change, _)| change)
        .filter(|change| {
            projects.contains(&change.object.project) || stock.contains(&change.object)
        })
        .map(|change| ChangeContent {
            timestamp: Timestamp::from_parts(
                change.timestamp.time(),
                change.timestamp.counter(),
                device,
            ),
            author,
            ..change.clone()
        })
        .collect();
    changes.sort();
    changes
}

/// Das Material auf den Packlisten und alle Geräte, die dazu erfasst sind.
fn needed_stock(history: &History, projects: &BTreeSet<Id>) -> BTreeSet<ObjectRef> {
    let mut references: BTreeMap<ObjectRef, BTreeSet<ObjectRef>> = BTreeMap::new();
    for (change, _) in history.iter() {
        if let Action::Set {
            value: Value::Id(id),
            ..
        } = &change.action
        {
            let targets = references.entry(change.object).or_default();
            targets.insert(StockItem::object(*id));
        }
    }
    let is_stock = |object: &ObjectRef| *object == StockItem::object(object.object);
    let known: BTreeSet<_> = history.objects().filter(is_stock).collect();
    let mut needed: BTreeSet<_> = references
        .iter()
        .filter(|(object, _)| projects.contains(&object.project))
        .flat_map(|(_, targets)| targets)
        .filter(|target| known.contains(target))
        .copied()
        .collect();
    // Ohne seine Geräte wäre vom Material auf dem Server weniger bekannt als hier.
    let units = history.state();
    needed.extend(
        references
            .iter()
            .filter(|(object, targets)| {
                is_stock(object)
                    && units.get(object).is_some_and(StockUnit::is_unit)
                    && !targets.is_disjoint(&needed)
            })
            .map(|(object, _)| *object)
            .collect::<Vec<_>>(),
    );
    needed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Change, Field, PackingEntry, Project, WallTime};

    const OLD_DEVICE: Id = Id::from_u128(1);
    const NOBODY: Id = Id::from_u128(2);
    const DEVICE: Id = Id::from_u128(3);
    const KIM: Id = Id::from_u128(4);

    const GALA: Id = Id::from_u128(10);
    const FAIR: Id = Id::from_u128(11);
    const LAMP: Id = Id::from_u128(20);
    const CABLE: Id = Id::from_u128(21);
    const LAMP_UNIT: Id = Id::from_u128(22);
    const CABLE_UNIT: Id = Id::from_u128(23);

    #[derive(Default)]
    struct Local {
        history: History,
        ids: u128,
    }

    impl Local {
        fn write(&mut self, object: ObjectRef, action: Action) {
            self.ids += 1;
            let content = self
                .history
                .next_change(
                    Id::from_u128(1000 + self.ids),
                    WallTime::from_unix_millis(5),
                    OLD_DEVICE,
                    NOBODY,
                    object,
                    action,
                )
                .unwrap();
            self.history.insert(Change {
                content,
                signature: None,
            });
        }

        fn set(&mut self, object: ObjectRef, field: &str, value: Value) {
            let field = Field::new(field);
            self.write(object, Action::Set { field, value });
        }

        fn plan(&mut self, project: Id, material: Id) {
            let entry = Id::from_u128(500 + self.ids);
            for (object, action) in PackingEntry::plan(&self.history, project, material, 2, entry) {
                self.write(object, action);
            }
        }
    }

    fn text(text: &str) -> Value {
        Value::Text(text.to_owned())
    }

    fn example() -> History {
        let mut local = Local::default();
        for (id, title) in [(LAMP, "Lampe"), (CABLE, "Kabel")] {
            local.set(StockItem::object(id), "title", text(title));
        }
        for (unit, material) in [(LAMP_UNIT, LAMP), (CABLE_UNIT, CABLE)] {
            local.set(
                StockItem::object(unit),
                "unit.material",
                Value::Id(material),
            );
        }
        for (id, name, material) in [(GALA, "Gala", LAMP), (FAIR, "Messe", CABLE)] {
            local.set(Project::object(id), "name", text("alt"));
            local.set(Project::object(id), "name", text(name));
            local.plan(id, material);
        }
        local.history
    }

    fn collect(changes: Vec<ChangeContent>) -> History {
        let unsigned = |content| Change {
            content,
            signature: None,
        };
        changes.into_iter().map(unsigned).collect()
    }

    #[test]
    fn chosen_project_takes_its_material_along_and_nothing_else() {
        let handed = collect(hand_over(&example(), &[GALA].into(), DEVICE, KIM));
        let stock = |id| StockItem::object(id);
        let objects: BTreeSet<_> = handed.objects().collect();
        assert!(objects.contains(&stock(LAMP)) && objects.contains(&stock(LAMP_UNIT)));
        assert!(!objects.contains(&stock(CABLE)) && !objects.contains(&stock(CABLE_UNIT)));
        assert!(objects.iter().all(|object| object.project != FAIR));
        assert_eq!(Project::all(&handed).len(), 1);
    }

    #[test]
    fn everything_belongs_to_the_account_and_the_history_stays() {
        let before = example();
        let handed = hand_over(&before, &[GALA, FAIR].into(), DEVICE, KIM);
        assert_eq!(handed.len(), before.iter().count());
        for change in &handed {
            assert_eq!((change.author, change.device()), (KIM, DEVICE));
            let (old, _) = before.iter().find(|(old, _)| old.id == change.id).unwrap();
            assert_eq!((&old.seen, &old.action), (&change.seen, &change.action));
            assert_eq!(old.timestamp.time(), change.timestamp.time());
        }
        assert!(handed.is_sorted_by_key(|change| change.timestamp));
        let after = collect(handed);
        assert_eq!(Project::all(&after), Project::all(&before));
        assert_eq!(StockItem::all(&after), StockItem::all(&before));
    }

    #[test]
    fn nothing_chosen_means_nothing_handed_over() {
        assert_eq!(hand_over(&example(), &BTreeSet::new(), DEVICE, KIM), []);
    }
}
