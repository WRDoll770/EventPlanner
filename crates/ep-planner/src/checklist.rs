use ep_core::{Planner, PlannerPoint};
use planner_core::{
    dmx,
    model::{Issue, Project, Severity},
    power,
};

/// Die Meldungen beider Planer für die Checkliste des Projekts.
///
/// Hinweise und Warnungen darf man mit „Passt so“ bestätigen, Fehler wie eine
/// Überlastung oder eine fehlende Leistung nicht.
pub fn checklist_points(plan: &Project) -> Vec<PlannerPoint> {
    let power = power::evaluate(plan).issues;
    let dmx = dmx::evaluate(plan).issues;
    let power = power.into_iter().map(|issue| point(Planner::Power, issue));
    power
        .chain(dmx.into_iter().map(|issue| point(Planner::Dmx, issue)))
        .collect()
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
