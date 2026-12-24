//! `WhoWasToldAPI` HTTP route handlers.

mod answer;
pub(crate) mod log_status;
mod read;

use super::*;
use answer::{Answer, Told};
use chrono::SecondsFormat;
use read::Reader;

pub(super) async fn who_was_told_incident(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Path(incident_id_raw): Path<String>,
) -> Result<Response, DomainError> {
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        HashMap::new(),
        HashMap::new(),
        None,
    )
    .await?;
    let (project_id, _) = assert_authenticated_project_member(&props)?;
    let incident_id = parse_uuid(
        &incident_id_raw,
        "Name the incident by its ID, as the incident's page address has it.",
    )?;
    // `WhoWasToldService` reads the incident with the caller's props.
    INCIDENT_READ.assert_held(&props, &project_id, "read")?;

    let inc = state
        .incidents_store
        .get_incident(&incident_id)
        .await?
        .filter(|i| i.project_id.eq_ignore_ascii_case(&project_id))
        .ok_or_else(|| DomainError::NotFound("Incident not found.".to_string()))?;
    assert_record_readable_via_pg(
        &state,
        &props,
        &project_id,
        "Incident",
        &incident_id,
        || DomainError::NotFound("Incident not found.".to_string()),
    )
    .await?;
    let teams = caller_teams(&state, &props, &project_id).await;
    if !can_access_related_record(&inc.privacy, &project_id, &props, &teams) {
        return Err(DomainError::NotFound("Incident not found.".to_string()));
    }

    let kind = TriggeredRecordKind::Incident;
    who_was_told_response(&state, &props, &project_id, kind, &incident_id).await
}

pub(super) async fn who_was_told_alert(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Path(alert_id_raw): Path<String>,
) -> Result<Response, DomainError> {
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        HashMap::new(),
        HashMap::new(),
        None,
    )
    .await?;
    let (project_id, _) = assert_authenticated_project_member(&props)?;
    let alert_id = parse_uuid(
        &alert_id_raw,
        "Name the alert by its ID, as the alert's page address has it.",
    )?;
    // `WhoWasToldService` reads the alert with the caller's props.
    ALERT_READ.assert_held(&props, &project_id, "read")?;

    let alert = state
        .incidents_store
        .get_alert(&alert_id)
        .await?
        .filter(|a| a.project_id.eq_ignore_ascii_case(&project_id))
        .ok_or_else(|| DomainError::NotFound("Alert not found.".to_string()))?;
    assert_record_readable_via_pg(&state, &props, &project_id, "Alert", &alert_id, || {
        DomainError::NotFound("Alert not found.".to_string())
    })
    .await?;
    let teams = caller_teams(&state, &props, &project_id).await;
    if !can_access_related_record(&alert.privacy, &project_id, &props, &teams) {
        return Err(DomainError::NotFound("Alert not found.".to_string()));
    }

    let kind = TriggeredRecordKind::Alert;
    who_was_told_response(&state, &props, &project_id, kind, &alert_id).await
}

/// Answers who was told about the incident or the alert, which whoever asks may read
/// (`WhoWasToldService.read`).
async fn who_was_told_response(
    state: &IncidentsDomainState,
    props: &InteractionProps,
    project_id: &str,
    kind: TriggeredRecordKind,
    record_id: &str,
) -> Result<Response, DomainError> {
    let is_alert = kind == TriggeredRecordKind::Alert;
    let (column, run_column) = if is_alert {
        ("alertId", "triggeredByAlertId")
    } else {
        ("incidentId", "triggeredByIncidentId")
    };
    // Only a test's stores in memory have no service that reads as somebody.
    let read = match pg_service_for_request(state) {
        Some(service) => {
            let reader = Reader::new(service, props, project_id);
            let runs = async {
                let runs = reader.runs(run_column, record_id).await?;
                let steps = reader.steps(&runs.rows).await?;
                Ok::<_, DomainError>((runs, steps))
            };
            let subscribers = async {
                if is_alert {
                    return Ok(None);
                }
                reader.subscribers(record_id).await.map(Some)
            };
            Some(tokio::try_join!(
                runs,
                reader.logs(column, record_id),
                subscribers
            )?)
        }
        None => None,
    };
    let ((runs, steps), logs, subscribers) = read.unwrap_or_default();
    Ok(json_no_cache(&Answer {
        record_kind: if is_alert { "Alert" } else { "Incident" },
        record_id,
        checked_at: state
            .clock
            .now()
            .to_rfc3339_opts(SecondsFormat::Millis, true),
        told: Told::of(&runs.rows, steps, logs.rows),
        runs: runs.rows,
        subscribers,
        hidden_notification_count: logs.hidden,
        hidden_run_count: runs.hidden,
        is_truncated: runs.is_truncated || logs.is_truncated,
    }))
}

#[cfg(test)]
#[path = "who_was_told_tests.rs"]
mod tests;
