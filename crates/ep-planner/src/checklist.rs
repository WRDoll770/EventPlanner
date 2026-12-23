use ep_core::{Planner, PlannerPoint};
use planner_core::{
    dmx,
    model::{Issue, Project, Severity},
    power,
};

/// Fehlende Leistung und fehlender Stromkreis.
const POWER_GAPS: [&str; 2] = ["missing_watts", "unassigned"];
/// Fehlende Adresse und fehlende Linie.
const DMX_GAPS: [&str; 2] = ["unpatched", "unwired"];

/// Die Meldungen beider Planer für die Checkliste des Projekts.
///
/// Hinweise und Warnungen darf man mit „Passt so“ bestätigen, Fehler wie eine
/// Überlastung oder eine fehlende Leistung nicht.
///
/// Nutzt das Projekt einen Planer nicht, fehlen Angaben dafür mit Absicht. Was
/// für den Strom fehlt, steht deshalb erst mit einer Zuleitung in der Liste, was
/// für DMX fehlt, erst mit einem Node (entschieden in #224).
pub fn checklist_points(plan: &Project) -> Vec<PlannerPoint> {
    let power = power::evaluate(plan).issues.into_iter();
    let dmx = dmx::evaluate(plan).issues.into_iter();
    let power = power
        .filter(|issue| !plan.feeds.is_empty() || !POWER_GAPS.contains(&issue.code.as_str()))
        .map(|issue| point(Planner::Power, issue));
    let dmx = dmx
        .filter(|issue| !plan.nodes.is_empty() || !DMX_GAPS.contains(&issue.code.as_str()))
        .map(|issue| point(Planner::Dmx, issue));
    power.chain(dmx).collect()
}

fn point(planner: Planner, issue: Issue) -> PlannerPoint {
    PlannerPoint {
        planner,
        confirmable: match issue.severity {
            Severity::Error => false,
            Severity::Warning | Severity::Info => true,
        },
        rule: issue.code,
        affected: issue.refs.into_iter().collect(),
        cause: issue.cause,
        message: issue.text,
    }
}
