//! Über welches Gerät die anderen den Hauptserver erreichen.

use crate::Id;

/// Die Geräte, die gerade weiterleiten könnten, in der Reihenfolge ihrer Wahl.
///
/// Gewählt ist immer das erste. Es bleibt gewählt, solange es kann, denn jeder
/// Wechsel bricht laufende Übertragungen ab.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Bridges {
    ready: Vec<Id>,
}

impl Bridges {
    pub fn chosen(&self) -> Option<Id> {
        self.ready.first().copied()
    }

    /// Alle für das Gerät `asking`, das beste zuerst. Es selbst ist nie dabei, denn es
    /// fragt nur, weil es den Hauptserver nicht erreicht.
    pub fn for_device(&self, asking: Id) -> impl Iterator<Item = Id> + '_ {
        let ready = self.ready.iter().copied();
        ready.filter(move |device| *device != asking)
    }

    /// Das Gerät erreicht den Hauptserver, und die Person dort erlaubt das Weiterleiten.
    pub fn add(&mut self, device: Id) {
        if !self.ready.contains(&device) {
            self.ready.push(device);
        }
    }

    pub fn remove(&mut self, device: Id) {
        self.ready.retain(|known| *known != device);
    }

    /// Das Gerät antwortet nicht. Es kommt erst wieder dran, wenn es kein anderes gibt.
    pub fn put_last(&mut self, device: Id) {
        if self.ready.contains(&device) {
            self.remove(device);
            self.add(device);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use proptest::prelude::*;

    use super::*;

    const fn id(number: u128) -> Id {
        Id::from_u128(number)
    }

    #[test]
    fn first_ready_device_stays_until_it_fails() {
        let mut bridges = Bridges::default();
        assert_eq!(bridges.chosen(), None);
        for number in [2, 1, 3, 2] {
            bridges.add(id(number));
            assert_eq!(bridges.chosen(), Some(id(2)));
        }
        bridges.put_last(id(2));
        assert_eq!(bridges.chosen(), Some(id(1)));
        bridges.remove(id(1));
        assert_eq!(bridges.chosen(), Some(id(3)));
        bridges.remove(id(3));
        // Ein langsames Gerät ist besser als keins.
        assert_eq!(bridges.chosen(), Some(id(2)));
        bridges.put_last(id(2));
        assert_eq!(bridges.chosen(), Some(id(2)));
        // Wer nicht weiterleiten will, wird auch so nicht gewählt.
        bridges.put_last(id(9));
        assert_eq!(bridges.for_device(id(1)).collect::<Vec<_>>(), [id(2)]);
    }

    #[test]
    fn device_never_uses_itself() {
        let mut bridges = Bridges::default();
        bridges.add(id(1));
        assert_eq!(bridges.for_device(id(1)).next(), None);
        bridges.add(id(2));
        assert_eq!(bridges.for_device(id(1)).next(), Some(id(2)));
        assert_eq!(bridges.for_device(id(2)).next(), Some(id(1)));
    }

    proptest! {
        #[test]
        fn chosen_device_is_ready_and_changes_only_for_a_reason(
            steps in prop::collection::vec((0..3_u8, 0..4_u128), 0..40),
        ) {
            let mut bridges = Bridges::default();
            let mut ready = BTreeSet::new();
            for (step, device) in steps {
                let (before, device) = (bridges.chosen(), id(device));
                match step {
                    0 => {
                        bridges.add(device);
                        ready.insert(device);
                    }
                    1 => {
                        bridges.remove(device);
                        ready.remove(&device);
                    }
                    _ => bridges.put_last(device),
                }
                let chosen = bridges.chosen();
                prop_assert_eq!(chosen.is_some(), !ready.is_empty());
                prop_assert!(chosen.is_none_or(|chosen| ready.contains(&chosen)));
                let has_reason = step != 0 && before == Some(device);
                prop_assert!(before.is_none() || has_reason || chosen == before);
                let all: BTreeSet<_> = bridges.for_device(id(99)).collect();
                prop_assert_eq!(&all, &ready);
            }
        }
    }
}
