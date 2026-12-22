use std::collections::BTreeMap;

use ep_core::{Action, Field, History, Id, ObjectRef, ObjectState, UpdateError, Value};
use planner_core::model::{Cable, Feed, Fixture, FixtureType, Patch, Settings, Trade};

use crate::field::*;

/// Etwas aus dem Rechenkern, das im Verlauf ein Objekt ist.
pub trait Record: Sized {
    /// Alle Angaben, immer in derselben Reihenfolge.
    fn values(&self) -> Vec<(&'static str, Value)>;

    /// `None`, wenn das Objekt etwas anderes ist.
    fn from_values<'a>(id: Id, get: impl Fn(&str) -> Option<&'a Value>) -> Option<Self>;
}

/// Das Objekt zu einer Kennung aus dem Rechenkern.
pub fn object(project: Id, id: &str) -> Option<ObjectRef> {
    let object = id.parse().ok()?;
    Some(ObjectRef { project, object })
}

/// `None`, wenn es das Objekt nicht oder nicht mehr gibt.
pub fn find<R: Record>(history: &History, object: ObjectRef) -> Option<R> {
    from_state(object.object, &history.object_state(object)?)
}

pub(crate) fn from_state<R: Record>(id: Id, state: &ObjectState<'_>) -> Option<R> {
    if state.is_deleted() {
        return None;
    }
    R::from_values(id, |name| value(state, name))
}

pub(crate) fn value<'a>(state: &ObjectState<'a>, name: &str) -> Option<&'a Value> {
    match &state.fields.get(&Field::new(name))?.current.action {
        Action::Set { value, .. } => Some(value),
        Action::Delete => None,
    }
}

pub(crate) fn set(name: &str, value: Value) -> Action {
    Action::Set {
        field: Field::new(name),
        value,
    }
}

/// Aktionen, die ein neues Objekt anlegen. Leere Angaben fehlen darin.
pub fn create<R: Record>(new: &R) -> Vec<Action> {
    new.values()
        .into_iter()
        .filter(|(_, value)| *value != Value::Empty)
        .map(|(name, value)| set(name, value))
        .collect()
}

/// Aktionen, die nur das schreiben, was die Person geändert hat.
///
/// `before` ist der Stand, den sie gesehen hat, `now` der jetzige. Wurde
/// dieselbe Angabe inzwischen anders geändert, gibt es einen Fehler, damit
/// nichts unbemerkt überschrieben wird.
pub fn update<R: Record>(
    before: &R,
    now: Option<&R>,
    new: &R,
) -> Result<Vec<Action>, UpdateError<&'static str>> {
    let now = now.ok_or(UpdateError::Deleted)?;
    let mut actions = Vec::new();
    let mut changed_meanwhile = Vec::new();
    let states = before.values().into_iter().zip(now.values());
    for (((name, before), (_, now)), (_, new)) in states.zip(new.values()) {
        if new == before || new == now {
            continue;
        }
        if now != before {
            changed_meanwhile.push(name);
        }
        actions.push(set(name, new));
    }
    if changed_meanwhile.is_empty() {
        Ok(actions)
    } else {
        Err(UpdateError::ChangedMeanwhile(changed_meanwhile))
    }
}

/// Übernimmt nach [`UpdateError::ChangedMeanwhile`] den jetzigen Stand in alle
/// Angaben, die die Person nicht selbst geändert hat.
pub fn rebase<R: Record>(id: Id, before: &R, now: &R, mine: &R) -> Option<R> {
    let states = before.values().into_iter().zip(now.values());
    let values: BTreeMap<&str, Value> = states
        .zip(mine.values())
        .map(|(((name, before), (_, now)), (_, mine))| {
            (name, if mine == before { now } else { mine })
        })
        .collect();
    R::from_values(id, |name| values.get(name))
}

impl Record for Feed {
    fn values(&self) -> Vec<(&'static str, Value)> {
        vec![
            (FEED_NAME, text(&self.name)),
            (FEED_MILLIAMPS, thousandths(self.amps)),
            (FEED_THREE_PHASE, Value::Bool(self.phases == 3)),
            (FEED_FUSE, optional(self.fuse)),
            (FEED_CIRCUITS, number(self.circuits_per_phase)),
            (FEED_CIRCUIT_MILLIAMPS, thousandths(self.circuit_amps)),
            (FEED_OUTLETS, number(self.three_phase_outlets)),
            (FEED_OUTLET_MILLIAMPS, thousandths(self.three_phase_amps)),
            (FEED_CABLE, cable_value(&self.cable)),
        ]
    }

    fn from_values<'a>(id: Id, get: impl Fn(&str) -> Option<&'a Value>) -> Option<Self> {
        let default = Self::default();
        Some(Self {
            id: id.to_string(),
            // Ohne Nennstrom gibt es nichts zu rechnen, dann ist es keine Zuleitung.
            amps: read_thousandths(get(FEED_MILLIAMPS))?,
            name: read_text(get(FEED_NAME)),
            phases: if get(FEED_THREE_PHASE) == Some(&Value::Bool(true)) {
                3
            } else {
                1
            },
            fuse: read_thousandths(get(FEED_FUSE)),
            circuits_per_phase: read_number(get(FEED_CIRCUITS))
                .unwrap_or(default.circuits_per_phase),
            circuit_amps: read_thousandths(get(FEED_CIRCUIT_MILLIAMPS))
                .unwrap_or(default.circuit_amps),
            three_phase_outlets: read_number(get(FEED_OUTLETS))
                .unwrap_or(default.three_phase_outlets),
            three_phase_amps: read_thousandths(get(FEED_OUTLET_MILLIAMPS))
                .unwrap_or(default.three_phase_amps),
            cable: read_cable(get(FEED_CABLE)),
            ..default
        })
    }
}

impl Record for FixtureType {
    fn values(&self) -> Vec<(&'static str, Value)> {
        let channels: Vec<String> = self.channels.iter().map(u32::to_string).collect();
        vec![
            (TYPE_TRADE, Value::Text(trade_name(self.trade).to_owned())),
            (TYPE_NAME, text(&self.name)),
            (TYPE_MODE, text(&self.mode)),
            (TYPE_MILLIWATTS, optional(self.watts)),
            (TYPE_WATTS_SOURCE, text(&self.watts_source)),
            (TYPE_COS_PHI, optional(self.cos_phi)),
            (TYPE_THREE_PHASE, Value::Bool(self.three_phase)),
            (TYPE_CHANNELS, text(&channels.join(","))),
        ]
    }

    fn from_values<'a>(id: Id, get: impl Fn(&str) -> Option<&'a Value>) -> Option<Self> {
        let Some(Value::Text(trade)) = get(TYPE_TRADE) else {
            return None;
        };
        Some(Self {
            id: id.to_string(),
            name: read_text(get(TYPE_NAME)),
            mode: read_text(get(TYPE_MODE)),
            trade: read_trade(trade),
            watts: read_thousandths(get(TYPE_MILLIWATTS)),
            watts_source: read_text(get(TYPE_WATTS_SOURCE)),
            cos_phi: read_thousandths(get(TYPE_COS_PHI)),
            three_phase: get(TYPE_THREE_PHASE) == Some(&Value::Bool(true)),
            channels: read_text(get(TYPE_CHANNELS))
                .split(',')
                .filter_map(|channels| channels.parse().ok())
                .collect(),
        })
    }
}

impl Record for Fixture {
    fn values(&self) -> Vec<(&'static str, Value)> {
        let position = [self.x, self.y, self.z].map(|metres| (metres * 1000.0).round() as i64);
        let [x, y, z] = position;
        let patch: Vec<String> = self
            .patch
            .iter()
            .map(|patch| match patch {
                Some(patch) => format!("{}.{}", patch.universe, patch.address),
                None => "-".to_owned(),
            })
            .collect();
        vec![
            (
                FIXTURE_TYPE,
                self.type_id.parse().map_or(Value::Empty, Value::Id),
            ),
            (FIXTURE_NAME, text(&self.name)),
            (FIXTURE_NUMBER, text(&self.fid)),
            (
                FIXTURE_POSITION,
                if position == [0; 3] {
                    Value::Empty
                } else {
                    Value::Text(format!("{x}/{y}/{z}"))
                },
            ),
            (FIXTURE_PATCH, text(&patch.join(","))),
            (FIXTURE_SHARED_ADDRESS, Value::Bool(self.shared_address)),
            (
                FIXTURE_CIRCUIT,
                self.circuit.as_ref().map_or(Value::Empty, |circuit| {
                    let chosen = if self.circuit_locked {
                        BY_HAND
                    } else {
                        AUTOMATIC
                    };
                    Value::Text(format!("{chosen} {circuit}"))
                }),
            ),
        ]
    }

    fn from_values<'a>(id: Id, get: impl Fn(&str) -> Option<&'a Value>) -> Option<Self> {
        let Some(Value::Id(type_id)) = get(FIXTURE_TYPE) else {
            return None;
        };
        let position = read_text(get(FIXTURE_POSITION));
        let mut metres = position
            .split('/')
            .map(|part| part.parse::<i64>().map_or(0.0, |mm| mm as f64 / 1000.0));
        let mut metres = || metres.next().unwrap_or_default();
        let circuit = read_text(get(FIXTURE_CIRCUIT));
        let circuit = circuit.split_once(' ');
        let patch = read_text(get(FIXTURE_PATCH));
        Some(Self {
            id: id.to_string(),
            type_id: type_id.to_string(),
            name: read_text(get(FIXTURE_NAME)),
            fid: read_text(get(FIXTURE_NUMBER)),
            x: metres(),
            y: metres(),
            z: metres(),
            patch: if patch.is_empty() {
                Vec::new()
            } else {
                patch.split(',').map(read_patch).collect()
            },
            circuit: circuit.map(|(_, id)| id.to_owned()),
            circuit_locked: circuit.is_some_and(|(chosen, _)| chosen == BY_HAND),
            shared_address: get(FIXTURE_SHARED_ADDRESS) == Some(&Value::Bool(true)),
        })
    }
}

/// Die Annahmen stehen beim Projekt selbst, siehe [`ep_core::Project::object`].
/// Was dort fehlt, hat den Vorgabewert.
impl Record for Settings {
    fn values(&self) -> Vec<(&'static str, Value)> {
        vec![
            (VOLTAGE, thousandths(self.voltage)),
            (COS_PHI, thousandths(self.cos_phi)),
            (RESERVE, thousandths(self.reserve)),
            (SIMULTANEITY, thousandths(self.simultaneity)),
            (IMBALANCE, thousandths(self.max_imbalance)),
            (MAX_PER_CIRCUIT, number(self.max_per_circuit)),
            (MAX_VOLTAGE_DROP, thousandths(self.max_voltage_drop * 100.0)),
        ]
    }

    fn from_values<'a>(_: Id, get: impl Fn(&str) -> Option<&'a Value>) -> Option<Self> {
        let default = Self::default();
        let read = |name, default| read_thousandths(get(name)).unwrap_or(default);
        Some(Self {
            voltage: read(VOLTAGE, default.voltage),
            cos_phi: read(COS_PHI, default.cos_phi),
            reserve: read(RESERVE, default.reserve),
            simultaneity: read(SIMULTANEITY, default.simultaneity),
            max_imbalance: read(IMBALANCE, default.max_imbalance),
            max_per_circuit: read_number(get(MAX_PER_CIRCUIT)).unwrap_or(default.max_per_circuit),
            max_voltage_drop: read_thousandths(get(MAX_VOLTAGE_DROP))
                .map_or(default.max_voltage_drop, |percent| percent / 100.0),
            ..default
        })
    }
}

// Auch das steht in gespeicherten Änderungen und darf sich nicht ändern.
const BY_HAND: &str = "hand";
const AUTOMATIC: &str = "auto";
const UNKNOWN: &str = "-";

fn trade_name(trade: Trade) -> &'static str {
    match trade {
        Trade::Light => "light",
        Trade::Sound => "sound",
        Trade::Video => "video",
        Trade::Other => "other",
    }
}

fn read_trade(name: &str) -> Trade {
    match name {
        "light" => Trade::Light,
        "sound" => Trade::Sound,
        "video" => Trade::Video,
        _ => Trade::Other,
    }
}

fn read_patch(text: &str) -> Option<Patch> {
    let (universe, address) = text.split_once('.')?;
    Some(Patch {
        universe: universe.parse().ok()?,
        address: address.parse().ok()?,
    })
}

fn text(text: &str) -> Value {
    if text.is_empty() {
        Value::Empty
    } else {
        Value::Text(text.to_owned())
    }
}

fn number(number: u32) -> Value {
    Value::Integer(number.into())
}

/// Der Verlauf kennt keine Kommazahlen, siehe [`Value`].
fn thousandths(number: f64) -> Value {
    if number.is_finite() {
        Value::Integer((number * 1000.0).round() as i64)
    } else {
        Value::Empty
    }
}

fn optional(number: Option<f64>) -> Value {
    number.map_or(Value::Empty, thousandths)
}

/// Siehe [`FEED_CABLE`].
pub(crate) fn cable_value(cable: &Cable) -> Value {
    let part = |number| match optional(number) {
        Value::Integer(number) => number.to_string(),
        _ => UNKNOWN.to_owned(),
    };
    match (part(cable.length_m), part(cable.area_mm2)) {
        (length, area) if length == UNKNOWN && area == UNKNOWN => Value::Empty,
        (length, area) => Value::Text(format!("{length}/{area}")),
    }
}

/// Was sich nicht lesen lässt, ist unbekannt und wird damit nicht geprüft.
pub(crate) fn read_cable(value: Option<&Value>) -> Cable {
    let text = read_text(value);
    let (length, area) = text.split_once('/').unwrap_or_default();
    let read = |part: &str| Some(part.parse::<i64>().ok()? as f64 / 1000.0);
    Cable {
        length_m: read(length),
        area_mm2: read(area),
    }
}

fn read_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::Text(text)) => text.clone(),
        _ => String::new(),
    }
}

fn read_number(value: Option<&Value>) -> Option<u32> {
    match value {
        Some(Value::Integer(number)) => u32::try_from(*number).ok(),
        _ => None,
    }
}

fn read_thousandths(value: Option<&Value>) -> Option<f64> {
    match value {
        Some(Value::Integer(number)) => Some(*number as f64 / 1000.0),
        _ => None,
    }
}
