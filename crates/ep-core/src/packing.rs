//! Material in Projekten: einplanen, packen und zurückbringen.

use std::collections::{BTreeMap, BTreeSet};

use crate::{
    Action, Availability, Booking, Field, HiddenBooking, History, Id, Material, ObjectRef,
    ObjectState, Overbooking, Period, Project, RestoreError, StockDetails, StockItem, StockUnit,
    Value, availability, hidden_booking::with_stand_ins, overbookings, stock::read_quantity,
};

// Diese Namen stehen in gespeicherten Änderungen und dürfen sich nicht ändern.
// Am ersten erkennt man, dass ein Objekt ein Eintrag der Packliste ist.
const MATERIAL: &str = "packing.material";
const QUANTITY: &str = "packing.quantity";
const PACKED: &str = "packing.packed";
const RETURNED: &str = "packing.returned";

/// Eine Angabe eines Eintrags der Packliste.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PackingField {
    Material,
    Quantity,
    Packed,
    Returned,
}

impl PackingField {
    pub const ALL: [Self; 4] = [Self::Material, Self::Quantity, Self::Packed, Self::Returned];

    pub fn to_field(self) -> Field {
        Field::new(match self {
            Self::Material => MATERIAL,
            Self::Quantity => QUANTITY,
            Self::Packed => PACKED,
            Self::Returned => RETURNED,
        })
    }
}

/// Ein Eintrag der Packliste. Er bucht zugleich das Material.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PackingEntry {
    pub object: ObjectRef,
    pub material: Id,
    pub quantity: u32,
    /// Ist die ganze Menge gepackt?
    pub packed: bool,
    /// Ist alles wieder im Lager? Nur bei gepackten Einträgen gesetzt.
    pub returned: bool,
}

impl PackingEntry {
    /// `None`, wenn es den Eintrag nicht oder nicht mehr gibt.
    pub fn find(history: &History, object: ObjectRef) -> Option<Self> {
        Self::from_state(object, &history.object_state(object)?)
    }

    /// Aktionen, die `quantity` Stück zusätzlich einplanen.
    ///
    /// Steht das Material schon auf der Packliste, wächst dieser Eintrag. Sonst
    /// entsteht einer mit der Kennung `new_id`.
    pub fn plan(
        history: &History,
        project: Id,
        material: Id,
        quantity: u32,
        new_id: Id,
    ) -> Vec<(ObjectRef, Action)> {
        let existing = all_entries(history)
            .into_iter()
            .find(|entry| entry.object.project == project && entry.material == material);
        let (object, actions) = match existing {
            Some(entry) => (
                entry.object,
                entry.set_quantity(entry.quantity.saturating_add(quantity)),
            ),
            None => (
                ObjectRef {
                    project,
                    object: new_id,
                },
                vec![
                    set(MATERIAL, Value::Id(material)),
                    set(QUANTITY, Value::Integer(quantity.into())),
                ],
            ),
        };
        actions.into_iter().map(|action| (object, action)).collect()
    }

    /// Ändert die Menge. Kommt etwas dazu, ist noch nicht mehr alles gepackt.
    pub fn set_quantity(&self, quantity: u32) -> Vec<Action> {
        if quantity == self.quantity {
            return Vec::new();
        }
        let mut actions = vec![set(QUANTITY, Value::Integer(quantity.into()))];
        if quantity > self.quantity {
            actions.extend(self.set_packed(false));
        }
        actions
    }

    /// Was nicht gepackt ist, kann auch nicht zurück sein.
    pub fn set_packed(&self, packed: bool) -> Vec<Action> {
        let mut actions = Vec::new();
        if packed != self.packed {
            actions.push(set(PACKED, Value::Bool(packed)));
        }
        if !packed && self.returned {
            actions.push(set(RETURNED, Value::Bool(false)));
        }
        actions
    }

    pub fn set_returned(&self, returned: bool) -> Vec<Action> {
        if returned == self.returned || !self.packed {
            return Vec::new();
        }
        vec![set(RETURNED, Value::Bool(returned))]
    }

    /// Aktionen, die bei `field` den alten Wert `old` zurückholen, mit denselben
    /// Folgen wie beim Ändern von Hand.
    pub fn restore(&self, field: PackingField, old: &Value) -> Result<Vec<Action>, RestoreError> {
        match (field, old) {
            (PackingField::Quantity, Value::Integer(quantity)) => u32::try_from(*quantity)
                .ok()
                .filter(|quantity| (1..=StockDetails::MAX_QUANTITY).contains(quantity))
                .map(|quantity| self.set_quantity(quantity))
                .ok_or(RestoreError::Invalid),
            (PackingField::Packed, Value::Bool(packed)) => Ok(self.set_packed(*packed)),
            (PackingField::Returned, Value::Bool(true)) if !self.packed => {
                Err(RestoreError::NotPacked)
            }
            (PackingField::Returned, Value::Bool(returned)) => Ok(self.set_returned(*returned)),
            // Das Material eines Eintrags bleibt für immer gleich.
            _ => Err(RestoreError::Invalid),
        }
    }

    fn from_state(object: ObjectRef, state: &ObjectState<'_>) -> Option<Self> {
        if state.is_deleted() {
            return None;
        }
        Self::read(object, state)
    }

    /// Die Angaben, auch wenn es gelöscht ist.
    pub(crate) fn read(object: ObjectRef, state: &ObjectState<'_>) -> Option<Self> {
        let value = |name| match &state.fields.get(&Field::new(name))?.current.action {
            Action::Set { value, .. } => Some(value),
            Action::Delete | Action::Restore => None,
        };
        let Some(Value::Id(material)) = value(MATERIAL) else {
            return None;
        };
        let packed = value(PACKED) == Some(&Value::Bool(true));
        Some(Self {
            object,
            material: *material,
            quantity: value(QUANTITY).map_or(0, read_quantity),
            packed,
            returned: packed && value(RETURNED) == Some(&Value::Bool(true)),
        })
    }

    fn booking(&self) -> Booking {
        Booking {
            project: self.object.project,
            material: self.material,
            quantity: self.quantity,
        }
    }
}

fn set(name: &str, value: Value) -> Action {
    Action::Set {
        field: Field::new(name),
        value,
    }
}

fn all_entries(history: &History) -> Vec<PackingEntry> {
    history
        .state()
        .iter()
        .filter_map(|(object, state)| PackingEntry::from_state(*object, state))
        .collect()
}

/// Material, Projekte und Packlisten zusammen, um sie gegeneinander zu rechnen.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Inventory {
    /// Sortiert nach Titel.
    pub items: Vec<StockItem>,
    /// Einzeln erfasste Geräte, sortiert nach Seriennummer.
    pub units: Vec<StockUnit>,
    /// Einträge aller nicht gelöschten Projekte.
    pub entries: Vec<PackingEntry>,
    /// Dauer der Projekte. Projekte ohne lesbare Dauer fehlen.
    periods: BTreeMap<Id, Period>,
    /// Was Projekte brauchen, die diese Person nicht lesen darf. Die Kennungen
    /// gibt es nur hier, sie sagen nichts über die Projekte.
    hidden: BTreeMap<Id, HiddenBooking>,
}

/// Material, das einem Projekt an mindestens einem Tag fehlt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shortage {
    /// Fehlende Stücke am schlimmsten Tag, über alle Projekte zusammen.
    pub missing: u64,
    /// Andere Projekte, die an diesen Tagen dasselbe Material brauchen, auch
    /// verborgene, siehe [`Inventory::hidden`].
    pub others: BTreeSet<Id>,
}

impl Inventory {
    pub fn from_history(history: &History) -> Self {
        let projects = Project::all(history);
        let known: BTreeSet<Id> = projects.iter().map(|project| project.id).collect();
        Self {
            items: StockItem::all(history),
            units: StockUnit::all(history),
            entries: all_entries(history)
                .into_iter()
                .filter(|entry| known.contains(&entry.object.project))
                .collect(),
            periods: projects
                .iter()
                .filter_map(|project| Some((project.id, project.period?)))
                .collect(),
            hidden: BTreeMap::new(),
        }
    }

    /// Rechnet ab jetzt auch mit dem, was verborgene Projekte brauchen.
    #[must_use]
    pub fn with_hidden(mut self, bookings: &[HiddenBooking]) -> Self {
        self.hidden = with_stand_ins(bookings);
        let periods = self.hidden.iter();
        self.periods
            .extend(periods.filter_map(|(id, booking)| Some((*id, booking.period?))));
        self
    }

    /// Was das Projekt braucht, wenn `id` in einem Ergebnis hier für eines steht,
    /// das die Person nicht lesen darf. Sonst `None`.
    pub fn hidden(&self, id: Id) -> Option<&HiddenBooking> {
        self.hidden.get(&id)
    }

    /// Alles, was verborgene Projekte von einem Material brauchen, das früheste
    /// zuerst.
    pub fn hidden_of_material(&self, material: Id) -> Vec<HiddenBooking> {
        let all = self.hidden.values().copied();
        let mut found: Vec<_> = all.filter(|one| one.material == material).collect();
        found.sort_unstable();
        found
    }

    /// Was `project` braucht, so wie es Leute ohne Leserecht erfahren.
    pub fn needs_of(&self, project: Id) -> Vec<HiddenBooking> {
        let mut needs: BTreeMap<Id, u32> = BTreeMap::new();
        for entry in self.of_project(project).filter(|entry| entry.quantity > 0) {
            let sum = needs.entry(entry.material).or_default();
            *sum = sum.saturating_add(entry.quantity);
        }
        let period = self.periods.get(&project).copied();
        needs
            .into_iter()
            .map(|(material, quantity)| HiddenBooking {
                material,
                period,
                quantity,
            })
            .collect()
    }

    pub(crate) const fn periods(&self) -> &BTreeMap<Id, Period> {
        &self.periods
    }

    pub fn item(&self, id: Id) -> Option<&StockItem> {
        self.items.iter().find(|item| item.id == id)
    }

    pub fn units_of(&self, material: Id) -> impl Iterator<Item = &StockUnit> {
        self.units
            .iter()
            .filter(move |unit| unit.material == material)
    }

    /// Mit den einzelnen Geräten, von denen die defekten nicht zählen.
    pub fn material(&self, id: Id) -> Option<Material> {
        Some(self.item(id)?.to_material(self.units_of(id)))
    }

    pub fn of_project(&self, project: Id) -> impl Iterator<Item = &PackingEntry> {
        self.entries
            .iter()
            .filter(move |entry| entry.object.project == project)
    }

    pub fn of_material(&self, material: Id) -> impl Iterator<Item = &PackingEntry> {
        self.entries
            .iter()
            .filter(move |entry| entry.material == material)
    }

    /// Projekte, die das Material brauchen, deren Dauer aber fehlt. Sie können
    /// in keine Berechnung hier eingehen.
    pub fn without_period(&self, material: Id) -> BTreeSet<Id> {
        self.all_bookings()
            .filter(|booking| booking.material == material)
            .map(|booking| booking.project)
            .filter(|project| !self.periods.contains_key(project))
            .collect()
    }

    /// Was während des Projekts noch frei ist. `None` ohne Dauer oder Material.
    pub fn availability(&self, project: Id, material: Id) -> Option<Availability> {
        let period = *self.periods.get(&project)?;
        let material = self.material(material)?;
        availability(&material, &self.bookings(), &self.periods, period).ok()
    }

    /// Andere Projekte, die das Material während des Projekts brauchen, auch
    /// verborgene, siehe [`Self::hidden`].
    pub fn others_during(&self, project: Id, material: Id) -> BTreeSet<Id> {
        let Some(period) = self.periods.get(&project) else {
            return BTreeSet::new();
        };
        self.bookings()
            .into_iter()
            .filter(|booking| booking.material == material && booking.quantity > 0)
            .map(|booking| booking.project)
            .filter(|other| *other != project && self.periods[other].overlaps(*period))
            .collect()
    }

    /// Alle Überbuchungen eines Materials, nach Datum sortiert.
    pub fn overbookings(&self, material: Id) -> Vec<Overbooking> {
        self.material(material)
            .and_then(|material| overbookings(&material, &self.bookings(), &self.periods).ok())
            .unwrap_or_default()
    }

    /// Fehlt dem Projekt etwas von diesem Material?
    pub fn shortage(&self, project: Id, material: Id) -> Option<Shortage> {
        let affected: Vec<Overbooking> = self
            .overbookings(material)
            .into_iter()
            .filter(|overbooking| overbooking.demand.contains_key(&project))
            .collect();
        Some(Shortage {
            missing: affected.iter().map(Overbooking::missing).max()?,
            others: affected
                .iter()
                .flat_map(|overbooking| overbooking.demand.keys().copied())
                .filter(|other| *other != project)
                .collect(),
        })
    }

    /// Nur Buchungen, deren Dauer bekannt ist. Damit gibt es beim Rechnen
    /// keinen Fehler mehr.
    fn bookings(&self) -> Vec<Booking> {
        self.all_bookings()
            .filter(|booking| self.periods.contains_key(&booking.project))
            .collect()
    }

    /// Auch die verborgenen und die ohne bekannte Dauer.
    pub(crate) fn all_bookings(&self) -> impl Iterator<Item = Booking> {
        let hidden = self.hidden.iter().map(|(id, booking)| Booking {
            project: *id,
            material: booking.material,
            quantity: booking.quantity,
        });
        self.entries.iter().map(PackingEntry::booking).chain(hidden)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Change, Date, ProjectDraft, StockDraft, StockError, StockField, UnitDraft, UpdateError,
        WallTime,
    };

    const LAMP: Id = Id::from_u128(10);
    const A: Id = Id::from_u128(1);
    const B: Id = Id::from_u128(2);

    #[derive(Default)]
    struct Fixture {
        history: History,
        next_id: u128,
    }

    impl Fixture {
        fn new_id(&mut self) -> Id {
            self.next_id += 1;
            Id::from_u128(1_000 + self.next_id)
        }

        fn write(&mut self, changes: impl IntoIterator<Item = (ObjectRef, Action)>) {
            for (object, action) in changes {
                let id = self.new_id();
                let device = Id::from_u128(100);
                let now = WallTime::from_unix_millis(1);
                let content = self
                    .history
                    .next_change(id, now, device, device, object, action)
                    .unwrap();
                self.history.insert(Change {
                    content,
                    signature: None,
                });
            }
        }

        fn on(&mut self, object: ObjectRef, actions: Vec<Action>) {
            self.write(actions.into_iter().map(|action| (object, action)));
        }

        fn project(&mut self, id: Id, first: &str, last: &str) {
            let day = |text| Date::from_iso(text).unwrap().to_day();
            let draft = ProjectDraft {
                name: "Projekt".to_owned(),
                first: day(first),
                last: day(last),
                ..ProjectDraft::default()
            };
            self.on(Project::object(id), draft.check().unwrap().create());
        }

        fn plan(&mut self, project: Id, quantity: u32) -> PackingEntry {
            let id = self.new_id();
            let changes = PackingEntry::plan(&self.history, project, LAMP, quantity, id);
            let object = changes[0].0;
            self.write(changes);
            PackingEntry::find(&self.history, object).unwrap()
        }

        fn inventory(&self) -> Inventory {
            Inventory::from_history(&self.history)
        }
    }

    fn lamp() -> StockDraft {
        StockDraft {
            title: "Lampe".to_owned(),
            quantity: Some(10),
            place: "Regal 1".to_owned(),
            ..StockDraft::default()
        }
    }

    /// 10 Lampen, A und B teilen sich den 3. Januar.
    fn fixture() -> Fixture {
        let mut fixture = Fixture::default();
        fixture.on(StockItem::object(LAMP), lamp().check().unwrap().create());
        fixture.project(A, "2027-01-01", "2027-01-03");
        fixture.project(B, "2027-01-03", "2027-01-05");
        fixture
    }

    #[test]
    fn kinds_of_objects_do_not_mix() {
        let mut fixture = fixture();
        fixture.plan(A, 1);
        assert_eq!(Project::all(&fixture.history).len(), 2);
        assert_eq!(fixture.inventory().items.len(), 1);
        assert_eq!(fixture.inventory().entries.len(), 1);
    }

    #[test]
    fn overlapping_projects_name_each_other() {
        let mut fixture = fixture();
        fixture.plan(A, 6);
        assert_eq!(fixture.inventory().availability(B, LAMP).unwrap().free(), 4);
        assert_eq!(fixture.inventory().shortage(A, LAMP), None);

        fixture.plan(B, 7);
        let shortage = |other| Shortage {
            missing: 3,
            others: BTreeSet::from([other]),
        };
        let inventory = fixture.inventory();
        assert_eq!(inventory.shortage(A, LAMP), Some(shortage(B)));
        assert_eq!(inventory.shortage(B, LAMP), Some(shortage(A)));

        // Ein gelöschtes Projekt braucht nichts mehr.
        fixture.on(Project::object(B), vec![Action::Delete]);
        assert_eq!(fixture.inventory().shortage(A, LAMP), None);
        assert_eq!(fixture.inventory().of_material(LAMP).count(), 1);
    }

    #[test]
    fn planning_again_extends_the_entry_and_unpacks_it() {
        let mut fixture = fixture();
        let entry = fixture.plan(A, 2);
        fixture.on(entry.object, entry.set_packed(true));
        let extended = fixture.plan(A, 3);
        assert_eq!(extended.object, entry.object);
        assert_eq!((extended.quantity, extended.packed), (5, false));

        // Nach dem Entfernen entsteht ein neuer Eintrag.
        fixture.on(entry.object, vec![Action::Delete]);
        let fresh = fixture.plan(A, 1);
        assert_ne!(fresh.object, entry.object);
        assert_eq!(fresh.quantity, 1);
    }

    #[test]
    fn packed_and_returned_depend_on_each_other() {
        let mut fixture = fixture();
        let object = fixture.plan(A, 2).object;
        let read = |fixture: &Fixture| PackingEntry::find(&fixture.history, object).unwrap();

        assert_eq!(read(&fixture).set_returned(true), []);
        fixture.on(object, read(&fixture).set_packed(true));
        fixture.on(object, read(&fixture).set_returned(true));
        assert!(read(&fixture).returned);
        // Weniger lässt den Haken stehen, denn der Rest ist ja gepackt.
        fixture.on(object, read(&fixture).set_quantity(1));
        assert!(read(&fixture).packed);
        fixture.on(object, read(&fixture).set_packed(false));
        assert!(!read(&fixture).packed && !read(&fixture).returned);
        // Der alte Haken „zurück“ taucht beim nächsten Packen nicht wieder auf.
        fixture.on(object, read(&fixture).set_packed(true));
        assert!(!read(&fixture).returned);
    }

    #[test]
    fn restoring_a_higher_quantity_unpacks_the_entry() {
        let mut fixture = fixture();
        let object = fixture.plan(A, 5).object;
        let read = |fixture: &Fixture| PackingEntry::find(&fixture.history, object).unwrap();
        let quantity =
            |entry: PackingEntry, old| entry.restore(PackingField::Quantity, &Value::Integer(old));
        fixture.on(object, read(&fixture).set_quantity(2));
        fixture.on(object, read(&fixture).set_packed(true));
        fixture.on(object, read(&fixture).set_returned(true));

        fixture.on(object, quantity(read(&fixture), 1).unwrap());
        let entry = read(&fixture);
        assert_eq!(
            (entry.quantity, entry.packed, entry.returned),
            (1, true, true)
        );
        fixture.on(object, quantity(entry, 5).unwrap());
        let entry = read(&fixture);
        assert_eq!(
            (entry.quantity, entry.packed, entry.returned),
            (5, false, false)
        );

        for wrong in [-1, 0, 1_000_001, i64::MAX] {
            assert_eq!(quantity(entry, wrong), Err(RestoreError::Invalid));
        }
    }

    #[test]
    fn restoring_a_check_mark_follows_the_same_rules_as_setting_it() {
        let entry = fixture().plan(A, 2);
        let yes = Value::Bool(true);
        assert_eq!(
            entry.restore(PackingField::Returned, &yes),
            Err(RestoreError::NotPacked)
        );
        assert_eq!(
            entry.restore(PackingField::Packed, &yes),
            Ok(entry.set_packed(true))
        );
        let packed = PackingEntry {
            packed: true,
            ..entry
        };
        assert_eq!(
            packed.restore(PackingField::Returned, &yes),
            Ok(packed.set_returned(true))
        );
        let returned = PackingEntry {
            returned: true,
            ..packed
        };
        let undone = returned
            .restore(PackingField::Packed, &Value::Bool(false))
            .unwrap();
        assert_eq!(undone.len(), 2);
        for (field, old) in [
            (PackingField::Material, Value::Id(B)),
            (PackingField::Packed, Value::Empty),
            (PackingField::Quantity, Value::Text("2".to_owned())),
        ] {
            assert_eq!(entry.restore(field, &old), Err(RestoreError::Invalid));
        }
    }

    #[test]
    fn defective_units_reduce_what_is_free() {
        let mut fixture = fixture();
        let unit = StockUnit::object(Id::from_u128(20));
        let defective = |defective| {
            let draft = UnitDraft {
                serial_number: "BEISPIEL-1".to_owned(),
                defective,
                ..UnitDraft::default()
            };
            draft.check().unwrap()
        };
        fixture.on(unit, defective(false).create(LAMP));
        fixture.plan(A, 10);
        let inventory = fixture.inventory();
        // Das Gerät ist kein eigenes Material.
        assert_eq!(inventory.items.len(), 1);
        assert_eq!(inventory.units_of(LAMP).count(), 1);
        assert_eq!(inventory.availability(A, LAMP).unwrap().usable, 10);
        assert_eq!(inventory.shortage(A, LAMP), None);

        let seen = StockUnit::find(&fixture.history, unit.object).unwrap();
        let update = defective(true).update(&seen, Some(&seen)).unwrap();
        fixture.on(unit, update);
        assert_eq!(fixture.inventory().availability(A, LAMP).unwrap().usable, 9);
        assert_eq!(fixture.inventory().shortage(A, LAMP).unwrap().missing, 1);

        fixture.on(unit, vec![Action::Delete]);
        let inventory = fixture.inventory();
        assert_eq!((inventory.items.len(), inventory.units.len()), (1, 0));
        assert_eq!(inventory.shortage(A, LAMP), None);
    }

    #[test]
    fn missing_period_is_reported_instead_of_guessed() {
        let mut fixture = fixture();
        fixture.plan(A, 99);
        let period = Action::Set {
            field: Field::new("period"),
            value: Value::Empty,
        };
        fixture.on(Project::object(A), vec![period]);
        let inventory = fixture.inventory();
        assert_eq!(inventory.without_period(LAMP), BTreeSet::from([A]));
        assert_eq!(inventory.availability(A, LAMP), None);
        assert_eq!(inventory.availability(B, LAMP).unwrap().free(), 10);
    }

    /// Dasselbe ohne Leserecht für `project`.
    fn without_reading(fixture: &Fixture, project: Id) -> Inventory {
        let all = fixture.inventory();
        let mut history = History::default();
        for (change, _) in fixture.history.iter() {
            if change.object.project != project {
                history.insert(Change {
                    content: change.clone(),
                    signature: None,
                });
            }
        }
        Inventory::from_history(&history).with_hidden(&all.needs_of(project))
    }

    #[test]
    fn hidden_projects_count_like_visible_ones() {
        let mut fixture = fixture();
        fixture.plan(A, 6);
        let compare = |fixture: &Fixture| {
            let (all, some) = (fixture.inventory(), without_reading(fixture, A));
            assert_eq!(some.of_project(A).count(), 0);
            assert_eq!(some.availability(B, LAMP), all.availability(B, LAMP));
            let missing = |one: &Inventory| one.shortage(B, LAMP).map(|one| one.missing);
            assert_eq!(missing(&some), missing(&all));
            let days = |one: &Inventory| {
                let all = one.overbookings(LAMP).into_iter();
                all.map(|one| (one.period, one.missing()))
                    .collect::<Vec<_>>()
            };
            assert_eq!(days(&some), days(&all));
            assert_eq!(
                some.without_period(LAMP).len(),
                all.without_period(LAMP).len()
            );
            some
        };
        assert_eq!(compare(&fixture).availability(B, LAMP).unwrap().free(), 4);

        fixture.plan(B, 7);
        let inventory = compare(&fixture);
        let shortage = inventory.shortage(B, LAMP).unwrap();
        assert_eq!(shortage.missing, 3);
        assert_eq!(shortage.others, inventory.others_during(B, LAMP));
        let hidden: Vec<_> = shortage
            .others
            .iter()
            .map(|id| inventory.hidden(*id))
            .collect();
        assert_eq!(hidden.len(), 1);
        assert_eq!(hidden[0].unwrap().quantity, 6);
        // Die Kennung verrät das Projekt nicht.
        assert!(!shortage.others.contains(&A));

        let period = Action::Set {
            field: Field::new("period"),
            value: Value::Empty,
        };
        fixture.on(Project::object(A), vec![period]);
        assert_eq!(compare(&fixture).without_period(LAMP).len(), 1);
        fixture.on(Project::object(A), vec![Action::Delete]);
        assert_eq!(compare(&fixture).hidden_of_material(LAMP), []);
    }

    #[test]
    fn equal_needs_of_two_hidden_projects_count_twice() {
        let fixture = fixture();
        let need = HiddenBooking {
            material: LAMP,
            period: fixture.inventory().periods.get(&B).copied(),
            quantity: 4,
        };
        let inventory = fixture.inventory().with_hidden(&[need, need]);
        assert_eq!(inventory.hidden_of_material(LAMP), [need, need]);
        assert_eq!(inventory.others_during(B, LAMP).len(), 2);
        assert_eq!(inventory.availability(B, LAMP).unwrap().free(), 2);
        // Dieselben Angaben ergeben überall dieselben Kennungen.
        assert_eq!(inventory, fixture.inventory().with_hidden(&[need, need]));
        // Was nicht mehr gemeldet wird, zählt auch nicht mehr.
        assert_eq!(
            fixture.inventory().with_hidden(&[]).availability(B, LAMP),
            fixture.inventory().availability(B, LAMP)
        );
    }

    #[test]
    fn needs_join_all_entries_of_one_material() {
        let mut fixture = fixture();
        fixture.plan(A, 2);
        // Zwei Geräte haben dasselbe eingeplant, ohne voneinander zu wissen.
        let second = ObjectRef {
            project: A,
            object: Id::from_u128(77),
        };
        let actions = vec![
            set(MATERIAL, Value::Id(LAMP)),
            set(QUANTITY, Value::Integer(3)),
        ];
        fixture.on(second, actions);
        let inventory = fixture.inventory();
        let need = HiddenBooking {
            material: LAMP,
            period: inventory.periods.get(&A).copied(),
            quantity: 5,
        };
        assert_eq!(inventory.needs_of(A), [need]);
        assert_eq!(inventory.needs_of(B), []);
    }

    #[test]
    fn deleted_material_stays_visible_on_the_packing_list() {
        let mut fixture = fixture();
        fixture.plan(A, 2);
        fixture.on(StockItem::object(LAMP), vec![Action::Delete]);
        let inventory = fixture.inventory();
        assert_eq!(inventory.item(LAMP), None);
        assert_eq!(inventory.of_project(A).count(), 1);
        assert_eq!(inventory.overbookings(LAMP), []);
    }

    #[test]
    fn stock_input_is_checked() {
        let draft = StockDraft {
            title: " ".to_owned(),
            place: "x".repeat(201),
            ..StockDraft::default()
        };
        assert_eq!(
            draft.check(),
            Err(vec![
                StockError::TitleMissing,
                StockError::QuantityInvalid,
                StockError::TooLong(StockField::Place),
            ])
        );
        for quantity in [Some(0), Some(1_000_001)] {
            let draft = StockDraft { quantity, ..lamp() };
            assert_eq!(draft.check(), Err(vec![StockError::QuantityInvalid]));
        }
    }

    #[test]
    fn stock_update_never_overwrites_an_unseen_change() {
        let before = fixture().inventory().items[0].clone();
        let now = StockItem {
            quantity: 12,
            place: "Regal 2".to_owned(),
            ..before.clone()
        };
        let mut mine = StockDraft {
            quantity: Some(8),
            ..lamp()
        };
        let update = |draft: &StockDraft, seen| draft.check().unwrap().update(seen, Some(&now));
        assert_eq!(
            update(&mine, &before),
            Err(UpdateError::ChangedMeanwhile(vec![StockField::Quantity]))
        );
        mine.rebase(&before, &now);
        assert_eq!((mine.quantity, mine.place.as_str()), (Some(8), "Regal 2"));
        assert_eq!(update(&mine, &now).unwrap().len(), 1);
    }
}
