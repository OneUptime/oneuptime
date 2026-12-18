//! The alerts a poll brought in, as cases (`SecurityConnectionCases.recordImportedAlerts`): each
//! finding at or above the connection's Open Cases From opens a case, or joins the open one about
//! the same host, user or address. Sign-ins and other events stay events. Every alert, whatever
//! its severity, adds to the risk of the user and host it names.

use super::connection::Connection;
use super::SecurityConnections;
use crate::security_case_ingest::{record_detections, SecurityDetectionSignal};
use crate::security_data_hooks::common::now;
use crate::security_detection::record_entity_risk_for_entities;
use crate::security_signals::entities::SecurityEntity;
use crate::security_signals::imported_alerts::{
    case_minimum_severity, imported_alert_risk, imported_alert_risk_entities,
    imported_alert_signal, is_at_least_severity, AlertSource, IMPORTED_ALERTS_PER_POLL_LIMIT,
    IMPORTED_ALERT_CLASS_UIDS,
};
use crate::security_signals::ocsf_severity_id;
use ou_security::normalized_event::NormalizedEvent;
use ou_security_connectors::ConnectorDefinition;
use serde_json::Value;

/// The most findings one batch adds risk from, the most severe first (`IMPORTED_ALERT_RISK_LIMIT`).
const RISK_LIMIT: usize = 200;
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
/// connection's Open Cases From still says something about who it names. The most severe first,
/// at most [`RISK_LIMIT`]. Never fails: what cannot be recorded is logged.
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
    let mut findings: Vec<&NormalizedEvent> = events
        .iter()
        .filter(|event| RISK_CLASS_UIDS.contains(&event.class_uid))
        .collect();
    findings.sort_by_key(|event| {
        std::cmp::Reverse(ocsf_severity_id(&event.severity_name).unwrap_or(0))
    });
    for event in findings.into_iter().take(RISK_LIMIT) {
        let Some(risk) = imported_alert_risk(source, event) else {
            continue;
        };
        let entities: Vec<Value> = imported_alert_risk_entities(event)
            .iter()
            .map(SecurityEntity::to_json)
            .collect();
        let recorded = record_entity_risk_for_entities(
            &runs.deps.pool,
            source.project_id,
            &entities,
            &risk,
            now(),
        )
        .await;
        if let Err(error) = recorded {
            tracing::warn!(connection_id = %connection.id, error = %error, "SecurityConnectionCases: the risk of a finding could not be recorded");
        }
    }
}
