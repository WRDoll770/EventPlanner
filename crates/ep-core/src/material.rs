//! Verfügbarkeit von Material.
//!
//! Überbuchen ist erlaubt, die Oberfläche muss aber deutlich davor warnen.
//! Darum melden die Funktionen hier nur. Sie ändern und löschen keine Buchung
//! und lehnen auch keine ab.

use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
    fmt,
};

use crate::{Day, Id, Period};

/// Material, geführt als Stückzahl.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Material {
    pub id: Id,
    pub title: String,
    /// Gesamte Stückzahl, einschließlich aller Geräte in `units`.
    pub quantity: u32,
    /// Einzeln erfasste Geräte. Meist sind das weniger als `quantity`, weil nur
    /// Geräte mit eigenen Angaben hier stehen.
    pub units: BTreeMap<Id, Unit>,
}

impl Material {
    /// Stückzahl ohne die defekten Geräte.
    ///
    /// Sind mehr Geräte defekt gemeldet, als es Stücke gibt, ist das Ergebnis 0.
    pub fn usable_quantity(&self) -> u32 {
        let defective = self.units.values().filter(|unit| unit.defective).count();
        self.quantity
            .saturating_sub(u32::try_from(defective).unwrap_or(u32::MAX))
    }
}

/// Ein einzeln erfasstes Gerät.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Unit {
    pub serial_number: Option<String>,
    /// Datum der nächsten fälligen Prüfung. Es hat keinen Einfluss auf die
    /// Verfügbarkeit.
    pub inspection_date: Option<Day>,
    pub defective: bool,
}

/// Ein Projekt braucht eine Menge eines Materials, und zwar für seine ganze Dauer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Booking {
    pub project: Id,
    pub material: Id,
    pub quantity: u32,
}

/// Verfügbarkeit eines Materials in einem Zeitraum.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Availability {
    /// Stückzahl ohne defekte Geräte.
    pub usable: u32,
    /// Höchster gleichzeitiger Bedarf an einem Tag des Zeitraums.
    pub peak_demand: u64,
}

impl Availability {
    /// Menge, die an jedem Tag des Zeitraums noch frei ist.
    pub fn free(self) -> u64 {
        u64::from(self.usable).saturating_sub(self.peak_demand)
    }

    /// Menge, die am Tag mit dem höchsten Bedarf fehlt.
    pub fn missing(self) -> u64 {
        self.peak_demand.saturating_sub(u64::from(self.usable))
    }
}

/// Tage, an denen mehr gebucht als verfügbar ist.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Overbooking {
    /// An allen Tagen dieses Zeitraums sind dieselben Projekte beteiligt.
    pub period: Period,
    /// Stückzahl ohne defekte Geräte.
    pub usable: u32,
    /// Alle beteiligten Projekte mit ihrer gebuchten Menge.
    pub demand: BTreeMap<Id, u64>,
}

impl Overbooking {
    /// Wie viele Stücke fehlen.
    pub fn missing(&self) -> u64 {
        total(&self.demand).saturating_sub(u64::from(self.usable))
    }
}

/// Zu einer Buchung fehlt die Dauer des Projekts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnknownProjectError {
    pub project: Id,
}

impl fmt::Display for UnknownProjectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Für das gebuchte Projekt {} ist keine Dauer bekannt",
            self.project
        )
    }
}

impl Error for UnknownProjectError {}

/// Berechnet, wie viel von `material` im Zeitraum `period` frei ist.
///
/// `projects` enthält die Dauer jedes Projekts. Buchungen für anderes Material
/// werden übergangen. Fehlt zu einer Buchung die Dauer, gibt es einen Fehler,
/// weil sonst zu viel als frei gelten würde.
pub fn availability(
    material: &Material,
    bookings: &[Booking],
    projects: &BTreeMap<Id, Period>,
    period: Period,
) -> Result<Availability, UnknownProjectError> {
    let peak_demand = demand_sections(material.id, bookings, projects)?
        .iter()
        .filter(|section| section.period.overlaps(period))
        .map(|section| total(&section.demand))
        .max()
        .unwrap_or(0);
    Ok(Availability {
        usable: material.usable_quantity(),
        peak_demand,
    })
}

/// Findet alle Überbuchungen von `material`, nach Datum sortiert.
///
/// Ändern sich die beteiligten Projekte, beginnt ein neuer Eintrag. So nennt
/// jeder Eintrag genau die Projekte, die an seinen Tagen beteiligt sind.
/// Für `projects` und Fehler gilt dasselbe wie bei [`availability`].
pub fn overbookings(
    material: &Material,
    bookings: &[Booking],
    projects: &BTreeMap<Id, Period>,
) -> Result<Vec<Overbooking>, UnknownProjectError> {
    let usable = material.usable_quantity();
    Ok(demand_sections(material.id, bookings, projects)?
        .into_iter()
        .filter(|section| total(&section.demand) > u64::from(usable))
        .map(|section| Overbooking {
            period: section.period,
            usable,
            demand: section.demand,
        })
        .collect())
}

/// Zusammenhängende Tage, an denen dieselben Projekte Material brauchen.
struct DemandSection {
    period: Period,
    demand: BTreeMap<Id, u64>,
}

/// Teilt die Zeit überall dort, wo ein Projekt beginnt oder endet.
/// Abschnitte ohne Bedarf fehlen im Ergebnis.
fn demand_sections(
    material: Id,
    bookings: &[Booking],
    projects: &BTreeMap<Id, Period>,
) -> Result<Vec<DemandSection>, UnknownProjectError> {
    // Mehrere Buchungen eines Projekts zählen zusammen.
    let mut booked: BTreeMap<Id, (Period, u64)> = BTreeMap::new();
    for booking in bookings {
        if booking.material != material || booking.quantity == 0 {
            continue;
        }
        let project = booking.project;
        let period = *projects
            .get(&project)
            .ok_or(UnknownProjectError { project })?;
        booked.entry(project).or_insert((period, 0)).1 += u64::from(booking.quantity);
    }

    let starts: BTreeSet<Day> = booked
        .values()
        .flat_map(|(period, _)| [Some(period.first()), period.last().next()])
        .flatten()
        .collect();

    let mut sections = Vec::new();
    let mut remaining = starts.into_iter().peekable();
    while let Some(first) = remaining.next() {
        let demand: BTreeMap<Id, u64> = booked
            .iter()
            .filter(|(_, (period, _))| period.contains(first))
            .map(|(&project, &(_, quantity))| (project, quantity))
            .collect();
        if demand.is_empty() {
            continue;
        }
        // Ohne weiteren Abschnitt reicht dieser bis zum letzten darstellbaren Tag.
        let last = remaining
            .peek()
            .and_then(|day| day.previous())
            .unwrap_or(Day::MAX);
        sections.push(DemandSection {
            period: Period { first, last },
            demand,
        });
    }
    Ok(sections)
}

fn total(demand: &BTreeMap<Id, u64>) -> u64 {
    demand.values().sum()
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    const MATERIAL: Id = Id::from_u128(100);
    const OTHER_MATERIAL: Id = Id::from_u128(200);
    const A: Id = Id::from_u128(1);
    const B: Id = Id::from_u128(2);
    const C: Id = Id::from_u128(3);

    fn day(number: i32) -> Day {
        Day::from_days_since_1970(number)
    }

    fn period(first: i32, last: i32) -> Period {
        Period::new(day(first), day(last)).unwrap()
    }

    fn material(quantity: u32, defective: usize) -> Material {
        let units = (0u128..)
            .take(defective)
            .map(|number| {
                let unit = Unit {
                    defective: true,
                    ..Unit::default()
                };
                (Id::from_u128(number), unit)
            })
            .collect();
        Material {
            id: MATERIAL,
            title: "Scheinwerfer".to_owned(),
            quantity,
            units,
        }
    }

    fn book(project: Id, quantity: u32) -> Booking {
        Booking {
            project,
            material: MATERIAL,
            quantity,
        }
    }

    #[test]
    fn everything_is_free_without_bookings() {
        let result = availability(&material(10, 0), &[], &BTreeMap::new(), period(1, 5)).unwrap();
        assert_eq!(result.free(), 10);
        assert_eq!(result.missing(), 0);
        assert_eq!(
            overbookings(&material(0, 0), &[], &BTreeMap::new()),
            Ok(vec![])
        );
    }

    #[test]
    fn adjacent_projects_do_not_compete() {
        let projects = BTreeMap::from([(A, period(1, 3)), (B, period(4, 6))]);
        let bookings = [book(A, 6), book(B, 7)];
        let stock = material(10, 0);

        let result = availability(&stock, &bookings, &projects, period(1, 6)).unwrap();
        assert_eq!(result.free(), 3);
        assert_eq!(overbookings(&stock, &bookings, &projects), Ok(vec![]));
    }

    #[test]
    fn projects_sharing_one_day_compete_on_that_day() {
        let projects = BTreeMap::from([(A, period(1, 3)), (B, period(3, 6))]);
        let bookings = [book(A, 6), book(B, 7)];
        let stock = material(10, 0);

        let result = availability(&stock, &bookings, &projects, period(1, 6)).unwrap();
        assert_eq!(result.free(), 0);
        assert_eq!(result.missing(), 3);

        let found = overbookings(&stock, &bookings, &projects).unwrap();
        assert_eq!(
            found,
            [Overbooking {
                period: period(3, 3),
                usable: 10,
                demand: BTreeMap::from([(A, 6), (B, 7)]),
            }]
        );
        assert_eq!(found[0].missing(), 3);
    }

    #[test]
    fn single_day_projects_count_on_their_day_only() {
        let projects = BTreeMap::from([(A, period(5, 5)), (B, period(5, 5)), (C, period(6, 6))]);
        let bookings = [book(A, 2), book(B, 3), book(C, 4)];
        let free = |first, last| {
            availability(&material(10, 0), &bookings, &projects, period(first, last))
                .unwrap()
                .free()
        };

        assert_eq!(free(4, 4), 10);
        assert_eq!(free(5, 5), 5);
        assert_eq!(free(6, 6), 6);
        assert_eq!(free(7, 7), 10);
        assert_eq!(free(4, 7), 5);
    }

    #[test]
    fn pairwise_overlaps_count_the_peak_and_not_the_sum() {
        // A und B teilen sich Tag 3, B und C Tag 6. Alle drei zugleich gibt es nie.
        let projects = BTreeMap::from([(A, period(1, 3)), (B, period(3, 6)), (C, period(6, 9))]);
        let bookings = [book(A, 4), book(B, 4), book(C, 4)];

        let result = availability(&material(10, 0), &bookings, &projects, period(1, 9)).unwrap();
        assert_eq!(result.peak_demand, 8);
        assert_eq!(result.free(), 2);
        assert_eq!(
            overbookings(&material(8, 0), &bookings, &projects),
            Ok(vec![])
        );

        // Mit einem Stück weniger nennt jede Überbuchung nur ihre zwei Projekte.
        let involved: Vec<(Period, Vec<Id>)> = overbookings(&material(7, 0), &bookings, &projects)
            .unwrap()
            .into_iter()
            .map(|found| (found.period, found.demand.into_keys().collect()))
            .collect();
        assert_eq!(
            involved,
            [(period(3, 3), vec![A, B]), (period(6, 6), vec![B, C])]
        );
    }

    #[test]
    fn defective_units_are_not_available() {
        let projects = BTreeMap::from([(A, period(1, 3))]);
        let bookings = [book(A, 9)];
        let mut stock = material(10, 1);
        // Ein erfasstes, aber heiles Gerät ändert nichts.
        stock.units.insert(
            Id::from_u128(50),
            Unit {
                serial_number: Some("BEISPIEL-1".to_owned()),
                inspection_date: Some(day(0)),
                defective: false,
            },
        );
        assert_eq!(stock.usable_quantity(), 9);
        assert_eq!(overbookings(&stock, &bookings, &projects), Ok(vec![]));

        // Geht nach der Buchung ein zweites Gerät kaputt, fällt das auf.
        let found = overbookings(&material(10, 2), &bookings, &projects).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].missing(), 1);
    }

    #[test]
    fn more_defective_units_than_stock_means_none_usable() {
        assert_eq!(material(1, 2).usable_quantity(), 0);
    }

    #[test]
    fn bookings_of_one_project_add_up() {
        let projects = BTreeMap::from([(A, period(1, 3))]);
        let bookings = [book(A, 6), book(A, 6)];
        let found = overbookings(&material(10, 0), &bookings, &projects).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].demand, BTreeMap::from([(A, 12)]));
    }

    #[test]
    fn other_material_and_empty_bookings_are_ignored() {
        let projects = BTreeMap::from([(A, period(1, 3)), (B, period(1, 3))]);
        let other = Booking {
            material: OTHER_MATERIAL,
            ..book(C, 99)
        };
        let bookings = [book(A, 11), book(B, 0), other];
        let found = overbookings(&material(10, 0), &bookings, &projects).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].demand, BTreeMap::from([(A, 11)]));
    }

    #[test]
    fn missing_project_period_is_an_error() {
        let projects = BTreeMap::from([(A, period(1, 3))]);
        let bookings = [book(A, 1), book(B, 1)];
        let expected = UnknownProjectError { project: B };
        let stock = material(10, 0);
        assert_eq!(
            availability(&stock, &bookings, &projects, period(1, 1)),
            Err(expected)
        );
        assert_eq!(overbookings(&stock, &bookings, &projects), Err(expected));
    }

    #[test]
    fn extreme_values_do_not_overflow() {
        let projects = BTreeMap::from([(A, period(i32::MIN, i32::MAX)), (B, period(0, i32::MAX))]);
        let bookings = [book(A, u32::MAX), book(B, u32::MAX)];
        let found = overbookings(&material(u32::MAX, 0), &bookings, &projects).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].period, period(0, i32::MAX));
        assert_eq!(found[0].missing(), u64::from(u32::MAX));
    }

    /// Alle erzeugten Projekte liegen in diesen Tagen.
    const DAYS: std::ops::Range<i32> = 0..20;

    fn any_period() -> impl Strategy<Value = Period> {
        (DAYS, DAYS).prop_map(|(a, b)| period(a.min(b), a.max(b)))
    }

    fn any_projects() -> impl Strategy<Value = BTreeMap<Id, Period>> {
        prop::collection::vec(any_period(), 1..7)
            .prop_map(|periods| (0u128..).map(Id::from_u128).zip(periods).collect())
    }

    /// Buchungen als (Nummer des Projekts, Menge, anderes Material?).
    fn any_bookings() -> impl Strategy<Value = Vec<(prop::sample::Index, u32, bool)>> {
        prop::collection::vec(
            (
                any::<prop::sample::Index>(),
                0u32..8,
                prop::bool::weighted(0.2),
            ),
            0..12,
        )
    }

    /// Einfache Vergleichsrechnung: der Bedarf je Projekt an genau einem Tag.
    fn demand_on(
        day: Day,
        bookings: &[Booking],
        projects: &BTreeMap<Id, Period>,
    ) -> BTreeMap<Id, u64> {
        let mut demand = BTreeMap::new();
        for booking in bookings {
            let runs = projects[&booking.project].contains(day);
            if runs && booking.material == MATERIAL && booking.quantity > 0 {
                *demand.entry(booking.project).or_insert(0) += u64::from(booking.quantity);
            }
        }
        demand
    }

    proptest! {
        #[test]
        fn matches_a_day_by_day_calculation(
            projects in any_projects(),
            raw_bookings in any_bookings(),
            quantity in 0u32..20,
            defective in 0usize..4,
            asked in any_period(),
        ) {
            let bookings: Vec<Booking> = raw_bookings
                .into_iter()
                .map(|(project, quantity, is_other)| Booking {
                    project: *project.get(&projects.keys().copied().collect::<Vec<_>>()),
                    material: if is_other { OTHER_MATERIAL } else { MATERIAL },
                    quantity,
                })
                .collect();
            let stock = material(quantity, defective);
            let usable = i64::from(quantity) - i64::try_from(defective).unwrap();
            let usable = u64::try_from(usable.max(0)).unwrap();

            let peak = DAYS
                .map(day)
                .filter(|&day| asked.contains(day))
                .map(|day| demand_on(day, &bookings, &projects).values().sum::<u64>())
                .max()
                .unwrap();
            let result = availability(&stock, &bookings, &projects, asked).unwrap();
            prop_assert_eq!(u64::from(result.usable), usable);
            prop_assert_eq!(result.peak_demand, peak);
            prop_assert_eq!(result.free(), usable.saturating_sub(peak));
            prop_assert_eq!(result.missing(), peak.saturating_sub(usable));

            let found = overbookings(&stock, &bookings, &projects).unwrap();
            for pair in found.windows(2) {
                prop_assert!(pair[0].period.last() < pair[1].period.first());
            }
            for entry in &found {
                prop_assert!(DAYS.contains(&entry.period.first().days_since_1970()));
                prop_assert!(DAYS.contains(&entry.period.last().days_since_1970()));
            }
            for day in DAYS.map(day) {
                let demand = demand_on(day, &bookings, &projects);
                let reported = found.iter().find(|entry| entry.period.contains(day));
                if demand.values().sum::<u64>() > usable {
                    prop_assert_eq!(reported.map(|entry| &entry.demand), Some(&demand));
                } else {
                    prop_assert!(reported.is_none());
                }
            }
        }
    }
}
