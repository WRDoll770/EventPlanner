//! Material, das in Projekten ohne Leserecht eingeplant ist.

use std::collections::BTreeMap;

use crate::{Id, Period};

/// Was ein verborgenes Projekt von einem Material braucht.
///
/// Mehr erfährt die Person nicht, auch keine Kennung des Projekts. Neue Angaben
/// hier verraten etwas über Projekte, die jemand nicht sehen darf.
// Die Ordnung hängt nur vom Inhalt ab. So zeigt auch die Reihenfolge nicht, was
// zusammen in einem Projekt steht.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct HiddenBooking {
    pub material: Id,
    /// Fehlt, wenn das Projekt keine Dauer hat.
    pub period: Option<Period>,
    /// Alles, was das Projekt davon braucht, zusammen.
    pub quantity: u32,
}

/// Gibt jeder Buchung eine Kennung, unter der sich mit ihr rechnen lässt wie mit
/// einem eigenen Projekt.
///
/// Sie entsteht nur aus dem Inhalt. Darum ergibt derselbe Stand auf jedem Gerät
/// dieselben Kennungen, und ein „Passt so“ in der Checkliste gilt weiter.
pub fn with_stand_ins(bookings: &[HiddenBooking]) -> BTreeMap<Id, HiddenBooking> {
    let mut seen: BTreeMap<HiddenBooking, u64> = BTreeMap::new();
    bookings
        .iter()
        .map(|booking| {
            let count = seen.entry(*booking).or_default();
            *count += 1;
            (stand_in(booking, *count), *booking)
        })
        .collect()
}

/// `count` unterscheidet Projekte, die genau dasselbe brauchen.
fn stand_in(booking: &HiddenBooking, count: u64) -> Id {
    let mut hasher = blake3::Hasher::new_derive_key("EventPlanner 2026-12-24 hidden booking v1");
    hasher.update(&booking.material.as_u128().to_be_bytes());
    hasher.update(&[u8::from(booking.period.is_some())]);
    if let Some(period) = booking.period {
        hasher.update(&period.first().days_since_1970().to_be_bytes());
        hasher.update(&period.last().days_since_1970().to_be_bytes());
    }
    hasher.update(&booking.quantity.to_be_bytes());
    hasher.update(&count.to_be_bytes());
    let mut bytes = [0; 16];
    hasher.finalize_xof().fill(&mut bytes);
    Id::from_u128(u128::from_be_bytes(bytes))
}
