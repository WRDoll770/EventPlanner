//! Über welches Gerät die anderen den Hauptserver erreichen.

use std::collections::BTreeMap;

use crate::Id;

/// Größere Dateien gehen nicht von selbst über das Gerät einer anderen Person, denn es
/// kostet ihr Datenvolumen. Sie warten auf eigenes Internet.
pub const LARGEST_BRIDGED_FILE: u64 = 10_000_000;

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

    /// Alle, das gewählte zuerst.
    pub fn all(&self) -> impl Iterator<Item = Id> + '_ {
        self.ready.iter().copied()
    }

    /// Alle für das Gerät `asking`, das beste zuerst. Es selbst ist nie dabei, denn es
    /// fragt nur, weil es den Hauptserver nicht erreicht.
    pub fn for_device(&self, asking: Id) -> impl Iterator<Item = Id> + '_ {
        self.all().filter(move |device| *device != asking)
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

/// Ein Gerät ohne Internet möchte einen Tempshare über die Brücke online anbieten.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct OnlineRequest {
    pub device: Id,
    /// Neu für jedes Mal, wenn die Person dort fragt.
    pub id: Id,
    pub files: u32,
    /// Alle Dateien zusammen. So viel überträgt die Brücke für jeden, der alles lädt.
    pub size: u64,
}

/// Was die Person an der Brücke zu solchen Anfragen gesagt hat.
///
/// Eine Antwort gilt genau für die Anfrage, die sie gesehen hat. Nennt sie später eine
/// andere Datenmenge, muss sie neu entscheiden.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OnlineConsent {
    requests: Vec<OnlineRequest>,
    /// Bleiben, wenn eine Anfrage kurz verschwindet. Sonst fragte die App nach jedem
    /// Aussetzer im Netz neu.
    answers: BTreeMap<OnlineRequest, bool>,
}

impl OnlineConsent {
    /// Ersetzt alle offenen und beantworteten Anfragen.
    pub fn set_requests(&mut self, requests: Vec<OnlineRequest>) {
        self.requests = requests;
    }

    /// `None` in der Antwort heißt, dass die Person noch entscheiden muss.
    pub fn requests(&self) -> impl Iterator<Item = (OnlineRequest, Option<bool>)> + '_ {
        let requests = self.requests.iter();
        requests.map(|request| (*request, self.answers.get(request).copied()))
    }

    /// Liefert `false`, wenn es diese Anfrage nicht mehr gibt.
    pub fn answer(&mut self, device: Id, id: Id, allowed: bool) -> bool {
        let mut requests = self.requests.iter();
        let request = requests.find(|known| (known.device, known.id) == (device, id));
        if let Some(request) = request {
            self.answers.insert(*request, allowed);
        }
        request.is_some()
    }

    /// Darf das Gerät gerade Dateien über diese Brücke schicken?
    pub fn allows(&self, device: Id) -> bool {
        self.requests()
            .any(|(request, answer)| request.device == device && answer == Some(true))
    }

    /// Vergisst auch alle Antworten.
    pub fn clear(&mut self) {
        *self = Self::default();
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

    const REQUEST: OnlineRequest = OnlineRequest {
        device: id(1),
        id: id(10),
        files: 2,
        size: 5_000,
    };

    #[test]
    fn files_pass_only_after_a_yes_to_exactly_this_amount() {
        let mut consent = OnlineConsent::default();
        assert!(!consent.answer(REQUEST.device, REQUEST.id, true));
        consent.set_requests(vec![REQUEST]);
        assert!(!consent.allows(id(1)));
        assert!(!consent.answer(id(2), REQUEST.id, true));
        assert!(consent.answer(id(1), REQUEST.id, true));
        assert!(consent.allows(id(1)));
        assert!(!consent.allows(id(2)));

        let larger = OnlineRequest {
            size: 5_001,
            ..REQUEST
        };
        consent.set_requests(vec![larger]);
        assert!(!consent.allows(id(1)));
        assert_eq!(consent.requests().collect::<Vec<_>>(), [(larger, None)]);
    }

    #[test]
    fn answers_survive_a_short_interruption_but_not_the_end() {
        let mut consent = OnlineConsent::default();
        let other = OnlineRequest {
            id: id(11),
            ..REQUEST
        };
        consent.set_requests(vec![REQUEST, other]);
        consent.answer(id(1), REQUEST.id, true);
        consent.answer(id(1), other.id, false);
        consent.set_requests(Vec::new());
        assert!(!consent.allows(id(1)));
        consent.set_requests(vec![other]);
        assert!(!consent.allows(id(1)));
        consent.set_requests(vec![other, REQUEST]);
        assert!(consent.allows(id(1)));
        // Die Person überlegt es sich anders.
        consent.answer(id(1), REQUEST.id, false);
        assert!(!consent.allows(id(1)));
        consent.answer(id(1), REQUEST.id, true);
        consent.clear();
        consent.set_requests(vec![REQUEST]);
        assert!(!consent.allows(id(1)));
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
