//! The alerts a poll brought in, as cases (`SecurityConnectionCases.recordImportedAlerts`): each
//! finding at or above the connection's Open Cases From opens a case, or joins the open one about
//! the same host, user or address. Sign-ins and other events stay events. Every alert, whatever
//! its severity, adds to the risk of the user and host it names.

use super::connection::Connection;
use super::SecurityConnections;
use crate::security_case_ingest::{record_detections, SecurityDetectionSignal};
use crate::security_entity_risk::recorder::EntityRisk;
use crate::security_signals::imported_alerts::{
    case_minimum_severity, imported_alert_risk, imported_alert_signal, is_at_least_severity,
    risk_of_alerts, AlertSource, IMPORTED_ALERTS_PER_POLL_LIMIT, IMPORTED_ALERT_CLASS_UIDS,
};
use ou_security::normalized_event::NormalizedEvent;
use ou_security_connectors::ConnectorDefinition;
use serde_json::Value;

/// The findings that add risk: every finding a connected product reports - vulnerability (2002),
/// compliance (2003), detection (2004), incident (2005) (`SecurityEntityRiskFindings`'
/// `IMPORTED_ALERT_CLASS_UIDS`).
const RISK_CLASS_UIDS: [i32; 4] = [2002, 2003, 2004, 2005];

/// Opens the cases of the alerts among `events`, stored as `rows`. They are stored already: a case
/// that cannot be opened is logged, and never fails the poll.
pub async fn record_alerts(
    runs: &SecurityConnections,
    connection: &Connection,
    definition: &ConnectorDefinition,
    events: &[NormalizedEvent],
    rows: &[Value],
) {
    let alerts: Vec<(&NormalizedEvent, &Value)> = events
        .iter()
        .zip(rows)
        .filter(|(event, _)| IMPORTED_ALERT_CLASS_UIDS.contains(&event.class_uid))
        .collect();
    let source = AlertSource {
        project_id: connection.project_id,
        connection_id: connection.id,
        connection_name: if connection.name.is_empty() {
            definition.product_name
        } else {
            &connection.name
        },
        product_name: definition.product_name,
    };
    if let Some(minimum) = case_minimum_severity(connection.case_minimum_severity.as_deref()) {
        let signals: Vec<SecurityDetectionSignal> = alerts
            .iter()
            .filter(|(event, _)| is_at_least_severity(&event.severity_name, minimum))
            .take(IMPORTED_ALERTS_PER_POLL_LIMIT)
            .map(|(event, row)| imported_alert_signal(source, event, row.as_object()))
            .collect();
        if !signals.is_empty() {
            record_detections(&runs.deps, signals).await;
        }
    }

    // After the cases, so a risk that reaches the threshold joins theirs: every finding of the
    // batch, as Node's `recordRisk` reads them, once it holds an alert.
    if !alerts.is_empty() {
        record_risk(runs, connection, definition, events).await;
    }
}

/// Every finding of `events`, at any severity, adds to the risk of the user, host and workload it
/// names (`recordRisk`, `riskFindingsForImportedAlerts`): the product judged it, and one below the
/// connection's Open Cases From still says something about who it names. Never fails: what cannot
/// be recorded is logged.
pub async fn record_risk(
    runs: &SecurityConnections,
    connection: &Connection,
    definition: &ConnectorDefinition,
    events: &[NormalizedEvent],
) {
    let source = AlertSource {
        project_id: connection.project_id,
        connection_id: connection.id,
        connection_name: if connection.name.is_empty() {
            definition.product_name
        } else {
            &connection.name
        },
        product_name: definition.product_name,
    };
    let findings: Vec<&NormalizedEvent> = events
        .iter()
        .filter(|event| RISK_CLASS_UIDS.contains(&event.class_uid))
        .collect();
    let findings = risk_of_alerts(source.project_id, findings, |event| {
        imported_alert_risk(source, event)
    });
    // One call, as Node's recordRisk made it: the project's risk under its lock once.
    EntityRisk::new(runs.deps.clone()).record(findings).await;
}
