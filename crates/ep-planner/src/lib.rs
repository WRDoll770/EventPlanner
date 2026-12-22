//! Verbindet den Rechenkern `planner-core` mit dem Verlauf aus `ep-core`.
//!
//! Zuleitungen, Gerätetypen, Geräte, Nodes und DMX-Linien sind eigene Objekte im Projekt, jede
//! Angabe ein eigenes Feld. So lassen sich Änderungen mehrerer Personen
//! zusammenführen. Die Annahmen stehen beim Projekt selbst, damit zwei Geräte
//! ohne Verbindung sie nicht doppelt anlegen.
//!
//! Dieses Paket greift nicht auf Netz, Uhr, Zufall oder Dateien zu.

mod cable;
mod cabling;
mod checklist;
mod draft;
mod merge;
mod plan;
mod record;

pub use cable::{circuit_cable, update_circuit_cable};
pub use cabling::{
    CableError, Place, Suggested, connect, draw_cable, line_changes, output_label, place_of,
    places, suggest_dmx,
};
pub use checklist::checklist_points;
pub use draft::{
    AXES, CABLE_AREA, CABLE_LENGTH, CableDraft, FeedDraft, LimitsDraft, MAX_NEW_FIXTURES,
    MAX_OUTPUTS, NodeDraft, PatchDraft, Problem, SettingsDraft, TypeDraft, number_text, patch_text,
    read_count,
};
pub use merge::{Merged, merge};
pub use plan::{checked_circuits, circuit_label, load, natural_key, new_fixtures, suggest};
pub use record::{Record, create, find, object, rebase, update};

/// Namen der Felder im Verlauf.
///
/// Sie stehen in gespeicherten Änderungen und dürfen sich nicht ändern.
pub mod field {
    pub const FEED_NAME: &str = "feed.name";
    pub const FEED_MILLIAMPS: &str = "feed.milliamps";
    pub const FEED_THREE_PHASE: &str = "feed.three_phase";
    pub const FEED_FUSE: &str = "feed.fuse_milliamps";
    pub const FEED_CIRCUITS: &str = "feed.circuits_per_phase";
    pub const FEED_CIRCUIT_MILLIAMPS: &str = "feed.circuit_milliamps";
    pub const FEED_OUTLETS: &str = "feed.three_phase_outlets";
    pub const FEED_OUTLET_MILLIAMPS: &str = "feed.three_phase_milliamps";
    /// Leitung bis zum Verteiler: Länge in mm und Querschnitt in Tausendstel mm²,
    /// etwa `25000/2500`, `-` heißt unbekannt. Beides zusammen, damit sich die
    /// Länge der einen Person nicht mit dem Querschnitt der anderen mischt.
    pub const FEED_CABLE: &str = "feed.cable";
    /// Leitung ab dem Verteiler, ein Feld je Stromkreis, etwa
    /// `feed.circuit_cable.L1/2`. Der Wert ist wie bei [`FEED_CABLE`].
    pub const CIRCUIT_CABLE_PREFIX: &str = "feed.circuit_cable.";

    pub const TYPE_NAME: &str = "fixture_type.name";
    pub const TYPE_MODE: &str = "fixture_type.mode";
    pub const TYPE_TRADE: &str = "fixture_type.trade";
    pub const TYPE_MILLIWATTS: &str = "fixture_type.milliwatts";
    pub const TYPE_WATTS_SOURCE: &str = "fixture_type.watts_source";
    pub const TYPE_COS_PHI: &str = "fixture_type.cos_phi_thousandths";
    pub const TYPE_THREE_PHASE: &str = "fixture_type.three_phase";
    pub const TYPE_CHANNELS: &str = "fixture_type.channels";
    /// Kennung in der importierten Datei.
    pub const TYPE_ORIGIN: &str = "fixture_type.origin";

    pub const FIXTURE_TYPE: &str = "fixture.type";
    pub const FIXTURE_NAME: &str = "fixture.name";
    pub const FIXTURE_NUMBER: &str = "fixture.number";
    pub const FIXTURE_POSITION: &str = "fixture.position_mm";
    pub const FIXTURE_PATCH: &str = "fixture.patch";
    pub const FIXTURE_SHARED_ADDRESS: &str = "fixture.shared_address";
    /// Stromkreis und ob er von Hand gewählt ist. Beides zusammen, damit sich
    /// der Kreis der einen Person nicht mit der Sperre der anderen mischt.
    pub const FIXTURE_CIRCUIT: &str = "fixture.circuit";
    /// Kennung in der importierten Datei.
    pub const FIXTURE_ORIGIN: &str = "fixture.origin";

    pub const NODE_NAME: &str = "node.name";
    pub const NODE_POSITION: &str = "node.position_mm";
    /// Universum je Ausgang, „-“ heißt frei wählbar.
    pub const NODE_OUTPUTS: &str = "node.outputs";
    /// Kennung in der importierten Datei.
    pub const NODE_ORIGIN: &str = "node.origin";

    /// Node und Ausgang ab 1. Fehlt bei Linien, deren Node noch offen ist.
    pub const LINE_OUTPUT: &str = "dmx_line.output";
    pub const LINE_UNIVERSE: &str = "dmx_line.universe";
    /// Geräte in Reihenfolge und ob sie von Hand gewählt ist, aus demselben
    /// Grund wie bei [`FIXTURE_CIRCUIT`] zusammen.
    pub const LINE_FIXTURES: &str = "dmx_line.fixtures";

    pub const VOLTAGE: &str = "power.millivolts";
    pub const COS_PHI: &str = "power.cos_phi_thousandths";
    pub const RESERVE: &str = "power.reserve_thousandths";
    pub const SIMULTANEITY: &str = "power.simultaneity_thousandths";
    pub const IMBALANCE: &str = "power.max_imbalance_thousandths";
    pub const MAX_PER_CIRCUIT: &str = "power.max_per_circuit";
    /// In Tausendstel Prozent, damit auch 3,25 % ohne Runden passen.
    pub const MAX_VOLTAGE_DROP: &str = "power.max_voltage_drop_milli_percent";

    pub const MAX_PER_LINE: &str = "dmx.max_per_line";
    pub const MAX_LINE_LENGTH: &str = "dmx.max_line_mm";
    pub const CABLE_SLACK: &str = "dmx.slack_mm";
}
