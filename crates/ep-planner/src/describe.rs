//! Teile des Plans, ihre Angaben und deren Werte in den Worten der Oberfläche,
//! zum Beispiel für den Verlauf und für Konflikte.

use ep_core::{History, Id, ObjectRef, Value};
use planner_core::model::{Cable, Feed, Fixture, FixtureType, Line, Node};

use crate::{
    field::*,
    number_text, object, patch_text,
    record::{BY_HAND, Record, read_cable, read_patch, read_position, read_trade, value},
};

/// Was ein Objekt aus dem Plan ist.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Feed,
    FixtureType,
    Fixture,
    Node,
    Line,
}

impl Part {
    /// Auch für Gelöschtes. `None`, wenn das Objekt nicht zum Plan gehört.
    pub fn of(history: &History, object: ObjectRef) -> Option<Self> {
        let state = history.object_state(object)?;
        state.fields.keys().find_map(|field| {
            Some(match field.as_str().split_once('.')?.0 {
                "feed" => Self::Feed,
                "fixture_type" => Self::FixtureType,
                "fixture" => Self::Fixture,
                "node" => Self::Node,
                "dmx_line" => Self::Line,
                _ => return None,
            })
        })
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Feed => "Zuleitung",
            Self::FixtureType => "Gerätetyp",
            Self::Fixture => "Gerät",
            Self::Node => "Node",
            Self::Line => "DMX-Linie",
        }
    }

    /// Name des Objekts, auch wenn es gelöscht ist. `None`, wenn es keinen hat.
    pub fn name(self, history: &History, object: ObjectRef) -> Option<String> {
        let name = match self {
            Self::Feed => read::<Feed>(history, object)?.name,
            Self::FixtureType => type_name(&read(history, object)?),
            Self::Fixture => fixture_name(&read(history, object)?),
            Self::Node => read::<Node>(history, object)?.name,
            Self::Line => {
                let line = read::<Line>(history, object)?;
                if line.node.is_empty() {
                    format!("ohne Node, Universum {}", line.universe)
                } else {
                    output_text(history, object.project, &line.node, line.port + 1)
                }
            }
        };
        (!name.is_empty()).then_some(name)
    }
}

/// Zum Beispiel „Spot 3 (103)“.
pub fn fixture_name(fixture: &Fixture) -> String {
    if fixture.fid.is_empty() {
        fixture.name.clone()
    } else {
        format!("{} ({})", fixture.name, fixture.fid)
    }
}

/// Zum Beispiel „Spot, 16 Bit“.
pub fn type_name(kind: &FixtureType) -> String {
    if kind.mode.is_empty() {
        kind.name.clone()
    } else {
        format!("{}, {}", kind.name, kind.mode)
    }
}

/// Zum Beispiel „25 m, 2,5 mm²“. Leer, wenn nichts eingetragen ist.
pub fn cable_text(cable: &Cable) -> String {
    let length = cable.length_m.map(|m| format!("{} m", number_text(m)));
    let area = cable
        .area_mm2
        .map(|mm2| format!("{} mm²", number_text(mm2)));
    let parts: Vec<String> = length.into_iter().chain(area).collect();
    parts.join(", ")
}

/// Wie die Angabe in den Fenstern heißt. `None` bei Feldern, die nicht zum Plan
/// gehören oder aus einer neueren Version stammen.
pub fn field_label(field: &str) -> Option<String> {
    if let Some(circuit) = field.strip_prefix(CIRCUIT_CABLE_PREFIX) {
        return Some(format!("Leitung {}", circuit_text(circuit)));
    }
    let label = match field {
        FEED_NAME | TYPE_NAME | FIXTURE_NAME | NODE_NAME => "Name",
        FEED_MILLIAMPS => "Anschluss",
        FEED_THREE_PHASE | TYPE_THREE_PHASE => "Drehstrom",
        FEED_FUSE => "Vorsicherung",
        FEED_CIRCUITS => "Stromkreise je Phase",
        FEED_CIRCUIT_MILLIAMPS => "Absicherung je Stromkreis",
        FEED_OUTLETS => "Drehstromanschlüsse",
        FEED_OUTLET_MILLIAMPS => "Absicherung je Drehstromanschluss",
        FEED_CABLE => "Leitung",
        TYPE_MODE => "Modus",
        TYPE_TRADE => "Gewerk",
        TYPE_MILLIWATTS => "Leistung",
        TYPE_WATTS_SOURCE => "Quelle der Leistung",
        TYPE_COS_PHI | COS_PHI => "Leistungsfaktor",
        TYPE_CHANNELS => "DMX-Kanäle",
        TYPE_ORIGIN | FIXTURE_ORIGIN | NODE_ORIGIN => "Kennung in der MVR-Datei",
        FIXTURE_TYPE => "Gerätetyp",
        FIXTURE_NUMBER => "Nummer",
        FIXTURE_POSITION | NODE_POSITION => "Position",
        FIXTURE_PATCH => "Adresse",
        FIXTURE_SHARED_ADDRESS => "Multipatch",
        FIXTURE_CIRCUIT => "Stromkreis",
        NODE_OUTPUTS => "Ausgänge",
        LINE_OUTPUT => "Ausgang",
        LINE_UNIVERSE => "Universum",
        LINE_FIXTURES => "Reihenfolge der Geräte",
        VOLTAGE => "Spannung",
        RESERVE => "Reserve",
        SIMULTANEITY => "Gleichzeitigkeit",
        IMBALANCE => "Schieflast",
        MAX_PER_CIRCUIT => "Geräte je Stromkreis",
        MAX_VOLTAGE_DROP => "Spannungsfall",
        MAX_PER_LINE => "Geräte je Linie",
        MAX_LINE_LENGTH => "Länge je Linie",
        CABLE_SLACK => "Zugabe je Kabel",
        _ => return None,
    };
    Some(label.to_owned())
}

/// Der Wert einer Angabe zum Lesen, mit Einheit und Namen statt Kennungen.
/// `None`, wenn er schon so lesbar ist, wie er gespeichert ist.
pub fn value_text(history: &History, project: Id, field: &str, value: &Value) -> Option<String> {
    match value {
        Value::Integer(number) => integer_text(field, *number),
        Value::Text(text) => stored_text(history, project, field, value, text),
        Value::Id(id) if field == FIXTURE_TYPE => Some(reference(
            history,
            object(project, &id.to_string()),
            Part::FixtureType,
        )),
        // Ohne Eintrag steht etwas im Nullpunkt.
        Value::Empty if matches!(field, FIXTURE_POSITION | NODE_POSITION) => {
            Some(position_text(None))
        }
        _ => None,
    }
}

fn integer_text(field: &str, number: i64) -> Option<String> {
    // Der Verlauf kennt keine Kommazahlen, deshalb stehen dort Tausendstel.
    let thousandths = number as f64 / 1000.0;
    let (number, unit) = match field {
        FEED_MILLIAMPS | FEED_FUSE | FEED_CIRCUIT_MILLIAMPS | FEED_OUTLET_MILLIAMPS => {
            (thousandths, " A")
        }
        TYPE_MILLIWATTS => (thousandths, " W"),
        VOLTAGE => (thousandths, " V"),
        TYPE_COS_PHI | COS_PHI => (thousandths, ""),
        RESERVE | SIMULTANEITY | IMBALANCE => (thousandths * 100.0, " %"),
        MAX_VOLTAGE_DROP => (thousandths, " %"),
        MAX_LINE_LENGTH | CABLE_SLACK => (thousandths, " m"),
        MAX_PER_CIRCUIT if number == 0 => return Some("Unbegrenzt".to_owned()),
        _ => return None,
    };
    Some(format!("{}{unit}", number_text(number)))
}

fn stored_text(
    history: &History,
    project: Id,
    field: &str,
    value: &Value,
    text: &str,
) -> Option<String> {
    let list = |none: &str, parts: Vec<String>| {
        if parts.is_empty() {
            none.to_owned()
        } else {
            parts.join(", ")
        }
    };
    let parts = || text.split(',').filter(|part| !part.is_empty());
    Some(match field {
        TYPE_TRADE => read_trade(text).label().to_owned(),
        TYPE_CHANNELS => text.replace(',', " + "),
        FIXTURE_POSITION | NODE_POSITION => position_text(Some(value)),
        FIXTURE_PATCH => {
            let address = |part| read_patch(part).map_or("Keine Adresse".to_owned(), patch_text);
            list("Keine Adresse", parts().map(address).collect())
        }
        FIXTURE_CIRCUIT => {
            let (chosen, circuit) = text.split_once(' ')?;
            let (feed, rest) = circuit.split_once('/')?;
            let feed = reference(history, object(project, feed), Part::Feed);
            format!("{feed} {}{}", circuit_text(rest), by_hand(chosen))
        }
        NODE_OUTPUTS => {
            let output = |(number, part): (usize, &str)| match part.parse::<u32>() {
                Ok(universe) => format!("{number}: Universum {universe}"),
                Err(_) => format!("{number}: frei"),
            };
            list("Keine Ausgänge", (1..).zip(parts()).map(output).collect())
        }
        LINE_OUTPUT => {
            let (node, output) = text.split_once('/')?;
            output_text(history, project, node, output.parse().ok()?)
        }
        LINE_FIXTURES => {
            let (chosen, fixtures) = text.split_once(' ')?;
            let fixtures = fixtures.split(',').filter(|id| !id.is_empty());
            let names = fixtures.map(|id| reference(history, object(project, id), Part::Fixture));
            format!(
                "{}{}",
                list("Keine Geräte", names.collect()),
                by_hand(chosen)
            )
        }
        _ if field == FEED_CABLE || field.starts_with(CIRCUIT_CABLE_PREFIX) => {
            match cable_text(&read_cable(Some(value))) {
                cable if cable.is_empty() => "Unbekannt".to_owned(),
                cable => cable,
            }
        }
        _ => return None,
    })
}

fn by_hand(chosen: &str) -> &'static str {
    if chosen == BY_HAND { " (von Hand)" } else { "" }
}

fn position_text(value: Option<&Value>) -> String {
    let [x, y, z] = read_position(value).map(number_text);
    format!("Quer {x} m, Tiefe {y} m, Höhe {z} m")
}

/// Ausgänge zählen ab 1.
fn output_text(history: &History, project: Id, node: &str, output: usize) -> String {
    let node = reference(history, object(project, node), Part::Node);
    format!("{node} Ausgang {output}")
}

/// Aus „L1/2“ wird „L1.2“ und aus „3P/1“ „Drehstrom 1“, wie in
/// [`crate::circuit_label`].
fn circuit_text(circuit: &str) -> String {
    match circuit.split_once('/') {
        Some(("3P", number)) => format!("Drehstrom {number}"),
        Some((phase, number)) => format!("{phase}.{number}"),
        None => circuit.to_owned(),
    }
}

/// Der Name von etwas, worauf eine Angabe verweist.
fn reference(history: &History, object: Option<ObjectRef>, part: Part) -> String {
    object
        .and_then(|object| part.name(history, object))
        .unwrap_or_else(|| format!("{} ohne Namen", part.label()))
}

/// Wie [`crate::find`], aber auch für Gelöschtes.
fn read<R: Record>(history: &History, object: ObjectRef) -> Option<R> {
    let state = history.object_state(object)?;
    R::from_values(object.object, |name| value(&state, name))
}
