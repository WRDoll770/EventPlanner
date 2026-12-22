//! Was ist vor der Veranstaltung noch zu tun?
//!
//! [`ProjectFacts::checklist`] berechnet die offenen Punkte jedes Mal neu aus
//! den Daten. Gespeichert werden nur eigene Aufgaben und Bestätigungen mit
//! „Passt so“. Ein Punkt verschwindet deshalb von selbst, sobald seine Ursache
//! behoben ist.

use std::collections::{BTreeMap, BTreeSet};

mod stored;

pub use stored::{
    ChecklistField, ListedPoint, ProjectChecklist, TaskError, TaskTitle, set_confirmed,
};

use crate::{Booking, Day, Id, Material, ObjectRef, Overbooking, Period, ResolvedObject};

/// Alles, woraus die Checkliste eines Projekts entsteht.
///
/// Die Reihenfolge in den Listen spielt keine Rolle.
#[derive(Clone, Copy, Debug)]
pub struct ProjectFacts<'a> {
    pub project: Id,
    /// Leerer Text zählt wie keine Location.
    pub location: Option<&'a str>,
    /// Dauer aller Projekte, auch des eigenen.
    pub periods: &'a BTreeMap<Id, Period>,
    pub materials: &'a [Material],
    /// Buchungen aller Projekte.
    pub bookings: &'a [Booking],
    /// Packliste dieses Projekts. Ob sie zu den Buchungen passt, wird hier
    /// nicht geprüft.
    pub packing_list: &'a [PackingItem],
    /// Stand aus [`crate::ConflictView::state`]. Objekte anderer Projekte
    /// werden übergangen.
    pub objects: &'a BTreeMap<ObjectRef, ResolvedObject<'a>>,
    pub tasks: &'a [Task],
    /// Was die Planer für dieses Projekt melden.
    pub planner_points: &'a [PlannerPoint],
    /// Alle Bestätigungen, siehe [`ProjectFacts::confirmation`].
    pub confirmed: &'a BTreeSet<Id>,
}

/// Ein Eintrag der Packliste.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PackingItem {
    pub id: Id,
    pub quantity: u32,
    /// Ist die ganze Menge gepackt?
    pub packed: bool,
}

/// Eine eigene Aufgabe zum Abhaken.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Task {
    pub id: Id,
    pub title: String,
    pub done: bool,
}

/// Ein Punkt, den ein Planer meldet, zum Beispiel eine überlastete Zuleitung.
///
/// Die Regel dahinter gehört dem Planer. Er meldet den Punkt bei jeder
/// Berechnung neu, solange die Ursache besteht.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct PlannerPoint {
    pub planner: Planner,
    /// Darf man den Punkt mit „Passt so“ bestätigen? Was sich nicht bestätigen
    /// lässt, steht in der Checkliste zuerst.
    pub confirmable: bool,
    /// Feste Kennung der Regel, zum Beispiel `overload`.
    pub rule: String,
    /// Kennungen der betroffenen Dinge, so wie der Planer sie führt.
    pub affected: BTreeSet<String>,
    /// Die Werte, von denen der Punkt abhängt, zum Beispiel `load_w` = `4200`.
    /// Ändert sich einer, verliert eine Bestätigung ihre Gültigkeit.
    pub cause: BTreeMap<String, String>,
    /// Text für die Oberfläche. Er zählt nicht zur Ursache, damit eine neue
    /// Formulierung keine Bestätigung aufhebt.
    pub message: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Planner {
    Power,
    Dmx,
}

/// Ein offener Punkt mit seiner Ursache.
// Die abgeleitete Ordnung ist die Reihenfolge der Checkliste: erst nach Art, wie
// hier aufgezählt, dann nach Inhalt. Sie umfasst alle Angaben, deshalb hängt das
// Ergebnis nicht davon ab, wie die Eingaben sortiert waren.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum OpenPoint {
    /// Zu diesem Objekt gibt es offene Konflikte.
    UndecidedConflict {
        object: ObjectRef,
        conflicts: BTreeSet<Id>,
        /// Es fehlen noch Änderungen von anderen Geräten. Der Konflikt kann
        /// sich dadurch noch von selbst auflösen.
        still_loading: bool,
    },
    /// Ohne Dauer lassen sich Material und Prüfdaten nicht prüfen.
    PeriodMissing,
    LocationMissing,
    /// Eingeplantes Material ist nicht bekannt, zum Beispiel weil es gelöscht
    /// wurde.
    MaterialUnknown {
        material: Id,
    },
    /// Material ist an Tagen dieses Projekts überbucht.
    Overbooked {
        material: Id,
        overbookings: Vec<Overbooking>,
    },
    /// Andere Projekte brauchen dasselbe Material, ihre Dauer ist aber nicht
    /// bekannt. Es könnte also überbucht sein.
    AvailabilityUncertain {
        material: Id,
        projects_without_period: BTreeSet<Id>,
    },
    /// Die Prüfung eines Geräts ist vor dem letzten Projekttag fällig.
    ///
    /// Gebucht werden nur Stückzahlen. Der Punkt erscheint deshalb für jedes
    /// Gerät des Materials, das nicht defekt ist.
    InspectionExpires {
        material: Id,
        unit: Id,
        due: Day,
        project_end: Day,
    },
    PackingIncomplete {
        /// Die fehlenden Einträge mit ihrer Menge.
        unpacked: BTreeMap<Id, u32>,
    },
    Planner(PlannerPoint),
    /// Eine eigene Aufgabe, die noch nicht abgehakt ist.
    Task {
        title: String,
        id: Id,
    },
}

/// Die Checkliste eines Projekts, immer gleich sortiert.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Checklist {
    pub open: Vec<OpenPoint>,
    /// Mit „Passt so“ bestätigt. Die Ursache besteht weiter.
    pub confirmed: Vec<OpenPoint>,
}

impl ProjectFacts<'_> {
    pub fn checklist(&self) -> Checklist {
        let mut points = BTreeSet::new();
        points.extend(self.conflicts());
        points.extend(self.missing_details());
        points.extend(self.material_points());
        points.extend(self.packing());
        points.extend(self.planner_points.iter().cloned().map(OpenPoint::Planner));
        points.extend(
            self.tasks
                .iter()
                .filter(|task| !task.done)
                .map(|task| OpenPoint::Task {
                    title: task.title.clone(),
                    id: task.id,
                }),
        );

        let (confirmed, open) = points.into_iter().partition(|point| {
            self.confirmation(point)
                .is_some_and(|id| self.confirmed.contains(&id))
        });
        Checklist { open, confirmed }
    }

    /// Kennung, unter der „Passt so“ für diesen Punkt gespeichert wird.
    ///
    /// Sie gilt für dieses Projekt und genau diese Ursache. Ändert sich die
    /// Ursache, passt sie nicht mehr und der Punkt ist wieder offen.
    ///
    /// `None` heißt, dass sich der Punkt nicht bestätigen lässt: Konflikte
    /// werden entschieden, Aufgaben abgehakt, und ohne Dauer fehlen Prüfungen.
    pub fn confirmation(&self, point: &OpenPoint) -> Option<Id> {
        // Die Kennung wird gespeichert und zwischen Geräten verglichen. Jede
        // Änderung an der Berechnung, auch an den Nummern der Arten, braucht
        // deshalb einen neuen Namen in `Fingerprint::new`.
        let mut cause = Fingerprint::new();
        cause.id(self.project);
        match point {
            OpenPoint::UndecidedConflict { .. }
            | OpenPoint::PeriodMissing
            | OpenPoint::Task { .. } => return None,
            OpenPoint::LocationMissing => cause.number(1),
            OpenPoint::MaterialUnknown { material } => {
                cause.number(2);
                cause.id(*material);
            }
            OpenPoint::Overbooked {
                material,
                overbookings,
            } => {
                cause.number(3);
                cause.id(*material);
                cause.len(overbookings.len());
                for overbooking in overbookings {
                    cause.day(overbooking.period.first());
                    cause.day(overbooking.period.last());
                    cause.number(overbooking.usable.into());
                    cause.len(overbooking.demand.len());
                    for (project, quantity) in &overbooking.demand {
                        cause.id(*project);
                        cause.number(*quantity);
                    }
                }
            }
            OpenPoint::AvailabilityUncertain {
                material,
                projects_without_period,
            } => {
                cause.number(4);
                cause.id(*material);
                cause.len(projects_without_period.len());
                for project in projects_without_period {
                    cause.id(*project);
                }
            }
            OpenPoint::InspectionExpires {
                material,
                unit,
                due,
                project_end,
            } => {
                cause.number(5);
                cause.id(*material);
                cause.id(*unit);
                cause.day(*due);
                cause.day(*project_end);
            }
            OpenPoint::PackingIncomplete { unpacked } => {
                cause.number(6);
                cause.len(unpacked.len());
                for (item, quantity) in unpacked {
                    cause.id(*item);
                    cause.number((*quantity).into());
                }
            }
            OpenPoint::Planner(point) => {
                if !point.confirmable {
                    return None;
                }
                cause.number(7);
                cause.number(match point.planner {
                    Planner::Power => 1,
                    Planner::Dmx => 2,
                });
                cause.text(&point.rule);
                cause.len(point.affected.len());
                for affected in &point.affected {
                    cause.text(affected);
                }
                cause.len(point.cause.len());
                for (name, value) in &point.cause {
                    cause.text(name);
                    cause.text(value);
                }
            }
        }
        Some(cause.finish())
    }

    fn conflicts(&self) -> impl Iterator<Item = OpenPoint> {
        self.objects
            .iter()
            .filter(|(object, _)| object.project == self.project)
            .filter_map(|(object, state)| {
                let conflicts: BTreeSet<Id> = state.conflicts().map(|c| c.id).collect();
                (!conflicts.is_empty()).then_some(OpenPoint::UndecidedConflict {
                    object: *object,
                    conflicts,
                    still_loading: !state.missing.is_empty(),
                })
            })
    }

    fn missing_details(&self) -> impl Iterator<Item = OpenPoint> {
        let has_location = self.location.is_some_and(|text| !text.trim().is_empty());
        let has_period = self.periods.contains_key(&self.project);
        [
            (!has_location).then_some(OpenPoint::LocationMissing),
            (!has_period).then_some(OpenPoint::PeriodMissing),
        ]
        .into_iter()
        .flatten()
    }

    /// Prüft das Material, das dieses Projekt eingeplant hat.
    fn material_points(&self) -> Vec<OpenPoint> {
        let booked: BTreeSet<Id> = self
            .bookings
            .iter()
            .filter(|booking| booking.project == self.project && booking.quantity > 0)
            .map(|booking| booking.material)
            .collect();
        let known: BTreeSet<Id> = self.materials.iter().map(|material| material.id).collect();

        let mut points: Vec<OpenPoint> = booked
            .difference(&known)
            .map(|&material| OpenPoint::MaterialUnknown { material })
            .collect();
        // Ohne eigene Dauer meldet die Checkliste schon `PeriodMissing`.
        if let Some(period) = self.periods.get(&self.project) {
            for material in self.materials.iter().filter(|m| booked.contains(&m.id)) {
                points.extend(self.availability(material));
                points.extend(expiring_inspections(material, period.last()));
            }
        }
        points
    }

    fn availability(&self, material: &Material) -> impl Iterator<Item = OpenPoint> {
        let (with_period, without_period): (Vec<Booking>, Vec<Booking>) = self
            .bookings
            .iter()
            .filter(|booking| booking.material == material.id && booking.quantity > 0)
            .partition(|booking| self.periods.contains_key(&booking.project));

        let overbookings: Vec<Overbooking> =
            crate::overbookings(material, &with_period, self.periods)
                .expect("nur Buchungen mit bekannter Dauer")
                .into_iter()
                .filter(|overbooking| overbooking.demand.contains_key(&self.project))
                .collect();
        let overbooked = (!overbookings.is_empty()).then_some(OpenPoint::Overbooked {
            material: material.id,
            overbookings,
        });
        let uncertain = (!without_period.is_empty()).then(|| OpenPoint::AvailabilityUncertain {
            material: material.id,
            projects_without_period: without_period.iter().map(|b| b.project).collect(),
        });
        overbooked.into_iter().chain(uncertain)
    }

    fn packing(&self) -> Option<OpenPoint> {
        let unpacked: BTreeMap<Id, u32> = self
            .packing_list
            .iter()
            .filter(|item| !item.packed && item.quantity > 0)
            .map(|item| (item.id, item.quantity))
            .collect();
        (!unpacked.is_empty()).then_some(OpenPoint::PackingIncomplete { unpacked })
    }
}

/// Am Tag der Fälligkeit selbst gilt die alte Prüfung noch.
fn expiring_inspections(material: &Material, project_end: Day) -> impl Iterator<Item = OpenPoint> {
    material
        .units
        .iter()
        .filter(|(_, unit)| !unit.defective)
        .filter_map(move |(&unit, details)| {
            let due = details.inspection_date.filter(|due| *due < project_end)?;
            Some(OpenPoint::InspectionExpires {
                material: material.id,
                unit,
                due,
                project_end,
            })
        })
}

/// Fasst eine Ursache zu einer Kennung zusammen.
///
/// Vor allem mit wechselnder Länge steht die Länge. Zwei verschiedene Ursachen
/// ergeben so nie dieselben Bytes.
struct Fingerprint(blake3::Hasher);

impl Fingerprint {
    fn new() -> Self {
        Self(blake3::Hasher::new_derive_key(
            "EventPlanner 2026-12-21 checklist confirmation v1",
        ))
    }

    fn number(&mut self, value: u64) {
        self.0.update(&value.to_be_bytes());
    }

    fn len(&mut self, len: usize) {
        self.number(len as u64);
    }

    fn id(&mut self, id: Id) {
        self.0.update(&id.as_u128().to_be_bytes());
    }

    fn day(&mut self, day: Day) {
        self.0.update(&day.days_since_1970().to_be_bytes());
    }

    fn text(&mut self, text: &str) {
        self.len(text.len());
        self.0.update(text.as_bytes());
    }

    fn finish(&self) -> Id {
        let mut bytes = [0; 16];
        self.0.finalize_xof().fill(&mut bytes);
        Id::from_u128(u128::from_be_bytes(bytes))
    }
}

#[cfg(test)]
mod tests;
