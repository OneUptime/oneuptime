//! The alerts a poll brought in, or a product sent, as cases
//! (`SecurityConnectionCases.recordImportedAlerts`): each finding at or above the connection's
//! Open Cases From opens a case, or joins the open one about the same host, user or address, the
//! most severe first. Sign-ins and other events stay events. Every alert, whatever its severity,
//! adds to the risk of the user and host it names.
//!
//! An alert is put in the line for its case ([`put_in_line`]) and its risk is written
//! ([`note_risk`]) before its event is stored, and the cases are opened after that
//! ([`open_cases`]): an alert that is stored is brought by no later poll, and is no longer lost
//! when the server stops in between (#18795, #19185).

use super::connection::Connection;
use super::SecurityConnections;
use crate::security_entity_risk::recorder::{EntityRisk, NotedRisk};
use crate::security_signals::imported_alerts::{
    case_minimum_severity, imported_alert_risk, imported_alert_signal, is_at_least_severity,
    risk_of_alerts, severity_rank, AlertSource, IMPORTED_ALERT_CLASS_UIDS,
};
use crate::security_threats_waiting::{ThreatLine, ThreatSource, CASES_PER_RUN, LONGEST_RUN};
use ou_security::normalized_event::NormalizedEvent;
use ou_security_connectors::ConnectorDefinition;
use serde_json::Value;
use std::cmp::Reverse;
use tokio::time::Instant;

/// The findings that add risk: every finding a connected product reports - vulnerability (2002),
/// compliance (2003), detection (2004), incident (2005) (`SecurityEntityRiskFindings`'
/// `IMPORTED_ALERT_CLASS_UIDS`).
const RISK_CLASS_UIDS: [i32; 4] = [2002, 2003, 2004, 2005];

/// The line in which the alerts of `connection` wait for their cases.
pub(super) fn line_of<'a>(
    runs: &'a SecurityConnections,
    connection: &Connection,
) -> ThreatLine<'a> {
    let source = ThreatSource::Connection(connection.id);
    ThreatLine::of(&runs.deps, connection.project_id, source)
}

/// Whether `event` is what a product calls an alert.
pub(super) fn is_alert(event: &NormalizedEvent) -> bool {
    IMPORTED_ALERT_CLASS_UIDS.contains(&event.class_uid)
}

/// Puts the alerts among `events`, which are about to be stored as `rows`, in the connection's
/// `line` for their cases.
///
/// # Errors
///
/// When the line cannot be written: `events` must not be stored then, so that they come again.
pub(super) async fn put_in_line(
    line: &mut ThreatLine<'_>,
    connection: &Connection,
    definition: &ConnectorDefinition,
    events: &[NormalizedEvent],
    rows: &[Value],
) -> Result<(), String> {
    let Some(minimum) = case_minimum_severity(connection.case_minimum_severity.as_deref()) else {
        return Ok(());
    };
    let source = source_of(connection, definition);
    let (mut old, new): (Vec<_>, Vec<_>) = events
        .iter()
        .zip(rows)
        .filter(|(event, _)| is_alert(event) && is_at_least_severity(&event.severity_name, minimum))
        .partition(|(event, _)| is_from_before(connection, definition, event));
    old.sort_by_key(|(event, _)| Reverse(severity_rank(&event.severity_name)));
    if old.len() > CASES_PER_RUN {
        tracing::info!(connection_id = %connection.id, "SecurityConnectionCases: of {} alerts from before the connection was made, the {CASES_PER_RUN} most severe open cases", old.len());
    }
    let threats = old
        .into_iter()
        .take(CASES_PER_RUN)
        .chain(new)
        .map(|(event, row)| imported_alert_signal(source, event, row.as_object()))
        .collect();
    line.add(threats).await
}

/// Opens the cases of the alerts in `line`, and those that the `risk` they added raises, now that
/// they are stored. What cannot be opened now opens later, and never fails the poll.
pub(super) async fn open_cases(
    runs: &SecurityConnections,
    line: &mut ThreatLine<'_>,
    risk: NotedRisk,
) {
    line.open_cases(Instant::now() + LONGEST_RUN).await;
    // After theirs, so that a risk that reaches the threshold joins them.
    EntityRisk::new(runs.deps.clone()).raise(risk).await;
}

fn source_of<'a>(
    connection: &'a Connection,
    definition: &'a ConnectorDefinition,
) -> AlertSource<'a> {
    AlertSource {
        project_id: connection.project_id,
        connection_id: connection.id,
        connection_name: if connection.name.is_empty() {
            definition.product_name
        } else {
            &connection.name
        },
        product_name: definition.product_name,
    }
}

/// Whether an alert is from before the product was connected, as those are that the first poll
/// finds when it looks back. So that they do not flood the queue, the most severe of them open
/// their cases, and none of the others waits for one.
fn is_from_before(
    connection: &Connection,
    definition: &ConnectorDefinition,
    alert: &NormalizedEvent,
) -> bool {
    let is_first_poll = connection.cursor.is_none() && !definition.alerts_are_pushed();
    is_first_poll
        || connection
            .created_at
            .is_some_and(|connected| alert.time < connected)
}

/// Every finding of `events`, at any severity, adds to the risk of the user, host and workload it
/// names (`recordRisk`, `riskFindingsForImportedAlerts`): the product judged it, and one below the
/// connection's Open Cases From still says something about who it names. Written before `events`
/// are stored; one whose storing fails comes again, and counts once. Never fails: what cannot be
/// written is logged.
pub(super) async fn note_risk(
    runs: &SecurityConnections,
    connection: &Connection,
    definition: &ConnectorDefinition,
    events: &[NormalizedEvent],
) -> NotedRisk {
    let source = source_of(connection, definition);
    let findings: Vec<&NormalizedEvent> = events
        .iter()
        .filter(|event| RISK_CLASS_UIDS.contains(&event.class_uid))
        .collect();
    let findings = risk_of_alerts(source.project_id, findings, |event| {
        imported_alert_risk(source, event)
    });
    // One call, as Node's recordRisk made it: the project's risk under its lock once.
    EntityRisk::new(runs.deps.clone()).note(findings).await
}
