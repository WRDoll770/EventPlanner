//! Ein Verlauf zum Ausprobieren.

use ep_core::{Action, Change, History, Id, ObjectRef, WallTime};
use ep_planner::{Merged, Record, create, merge};
use planner_core::import::Import;

pub const PROJECT: Id = Id::from_u128(1);

pub fn id(value: u128) -> Id {
    Id::from_u128(value)
}

pub fn object(value: u128) -> ObjectRef {
    ObjectRef {
        project: PROJECT,
        object: id(value),
    }
}

#[derive(Default)]
pub struct Store {
    pub history: History,
    next: u128,
}

impl Store {
    fn new_id(&mut self) -> Id {
        self.next += 1;
        id(1_000_000 + self.next)
    }

    pub fn write(&mut self, changes: impl IntoIterator<Item = (ObjectRef, Action)>) {
        for (object, action) in changes {
            let new = self.new_id();
            let now = WallTime::from_unix_millis(1);
            let content = self
                .history
                .next_change(new, now, id(2), id(3), object, action)
                .unwrap();
            self.history.insert(Change {
                content,
                signature: None,
            });
        }
    }

    pub fn add<R: Record>(&mut self, at: u128, record: &R) {
        self.write(
            create(record)
                .into_iter()
                .map(|action| (object(at), action)),
        );
    }

    #[allow(dead_code, reason = "nicht jede Testdatei importiert")]
    pub fn import(&mut self, import: &Import) -> Merged {
        let mut next = self.next + 5_000_000;
        let merged = merge(&self.history, PROJECT, import, || {
            next += 1;
            Ok::<_, ()>(id(next))
        })
        .unwrap();
        self.next += 10_000;
        self.write(merged.changes.clone());
        merged
    }
}
