//! Verbindet den Rechenkern `planner-core` mit dem Verlauf aus `ep-core`.
//!
//! Zuleitungen, Gerätetypen, Geräte, Nodes und DMX-Linien sind eigene Objekte im Projekt, jede
//! Angabe ein eigenes Feld. So lassen sich Änderungen mehrerer Personen
//! zusammenführen. Die Annahmen stehen beim Projekt selbst, damit zwei Geräte
//! ohne Verbindung sie nicht doppelt anlegen.
//!
//! Dieses Paket greift nicht auf Netz, Uhr, Zufall oder Dateien zu.

mod add;
mod cable;
mod cabling;
mod checklist;
mod deleted;
mod describe;
mod draft;
mod merge;
mod plan;
mod record;

pub use add::{add_from_gdtf, known_type};
pub use cable::{circuit_cable, update_circuit_cable};
pub use cabling::{
    CableError, Place, Suggested, connect, draw_cable, line_changes, output_label, place_of,
    places, suggest_dmx,
};
pub use checklist::checklist_points;
pub use deleted::{DeletedPart, restore};
pub use describe::{Part, cable_text, field_label, fixture_name, type_name, value_text};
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
    macro_rules! fields {
        ($($(#[$doc:meta])* $name:ident = $text:literal;)*) => {
            $($(#[$doc])* pub const $name: &str = $text;)*

            /// Alle Felder außer denen mit [`CIRCUIT_CABLE_PREFIX`].
            pub const ALL: &[&str] = &[$($name),*];
        };
    }

    /// Leitung ab dem Verteiler, ein Feld je Stromkreis, etwa
    /// `feed.circuit_cable.L1/2`. Der Wert ist wie bei [`FEED_CABLE`].
    pub const CIRCUIT_CABLE_PREFIX: &str = "feed.circuit_cable.";

    fields! {
        FEED_NAME = "feed.name";
        FEED_MILLIAMPS = "feed.milliamps";
        FEED_THREE_PHASE = "feed.three_phase";
        FEED_FUSE = "feed.fuse_milliamps";
        FEED_CIRCUITS = "feed.circuits_per_phase";
        FEED_CIRCUIT_MILLIAMPS = "feed.circuit_milliamps";
        FEED_OUTLETS = "feed.three_phase_outlets";
        FEED_OUTLET_MILLIAMPS = "feed.three_phase_milliamps";
        /// Leitung bis zum Verteiler: Länge in mm und Querschnitt in Tausendstel mm²,
        /// etwa `25000/2500`, `-` heißt unbekannt. Beides zusammen, damit sich die
        /// Länge der einen Person nicht mit dem Querschnitt der anderen mischt.
        FEED_CABLE = "feed.cable";

        TYPE_NAME = "fixture_type.name";
        TYPE_MODE = "fixture_type.mode";
        TYPE_TRADE = "fixture_type.trade";
        TYPE_MILLIWATTS = "fixture_type.milliwatts";
        TYPE_WATTS_SOURCE = "fixture_type.watts_source";
        TYPE_COS_PHI = "fixture_type.cos_phi_thousandths";
        TYPE_THREE_PHASE = "fixture_type.three_phase";
        TYPE_CHANNELS = "fixture_type.channels";
        /// Kennung in der importierten Datei.
        TYPE_ORIGIN = "fixture_type.origin";

        FIXTURE_TYPE = "fixture.type";
        FIXTURE_NAME = "fixture.name";
        FIXTURE_NUMBER = "fixture.number";
        FIXTURE_POSITION = "fixture.position_mm";
        FIXTURE_PATCH = "fixture.patch";
        FIXTURE_SHARED_ADDRESS = "fixture.shared_address";
        /// Stromkreis und ob er von Hand gewählt ist. Beides zusammen, damit sich
        /// der Kreis der einen Person nicht mit der Sperre der anderen mischt.
        FIXTURE_CIRCUIT = "fixture.circuit";
        /// Kennung in der importierten Datei.
        FIXTURE_ORIGIN = "fixture.origin";

        NODE_NAME = "node.name";
        NODE_POSITION = "node.position_mm";
        /// Universum je Ausgang, „-“ heißt frei wählbar.
        NODE_OUTPUTS = "node.outputs";
        /// Kennung in der importierten Datei.
        NODE_ORIGIN = "node.origin";

        /// Node und Ausgang ab 1. Fehlt bei Linien, deren Node noch offen ist.
        LINE_OUTPUT = "dmx_line.output";
        LINE_UNIVERSE = "dmx_line.universe";
        /// Geräte in Reihenfolge und ob sie von Hand gewählt ist, aus demselben
        /// Grund wie bei [`FIXTURE_CIRCUIT`] zusammen.
        LINE_FIXTURES = "dmx_line.fixtures";

        VOLTAGE = "power.millivolts";
        COS_PHI = "power.cos_phi_thousandths";
        RESERVE = "power.reserve_thousandths";
        SIMULTANEITY = "power.simultaneity_thousandths";
        IMBALANCE = "power.max_imbalance_thousandths";
        MAX_PER_CIRCUIT = "power.max_per_circuit";
        /// In Tausendstel Prozent, damit auch 3,25 % ohne Runden passen.
        MAX_VOLTAGE_DROP = "power.max_voltage_drop_milli_percent";

        MAX_PER_LINE = "dmx.max_per_line";
        MAX_LINE_LENGTH = "dmx.max_line_mm";
        CABLE_SLACK = "dmx.slack_mm";
    }
}
