//! The fix pull request of an incident's or alert's investigation, from the record's AI card
//! (Node's `AIInvestigationAPI`): `POST /ai-investigation/code-fix-suggestion`, what the
//! Remediation step says about it, and `POST /ai-investigation/create-fix-task`, the person's
//! click that queues it ([`crate::code_fix::fix_from_incident`]).
//!
//! Both act inside the one project the request is for, with the person's permissions pinned to
//! it. The click also takes what approving one of the record's fixes takes when the record is
//! private - a team that owns it - and is refused while the server has the record's product,
//! or Code, switched off.

use std::sync::Arc;

use axum::extract::State;
use axum::http::HeaderMap;
use axum::Json;
use chrono::Utc;
use ou_db_pg::metadata::find_table;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{DatabaseRequestType, PgService};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::code_fix::fix_from_incident::{
    create_fix_task, suggestion_for_subject, FixAsked, FixSubject,
};
use crate::code_fix::suggested_fixes::SuggestedFixes;
use crate::investigation_card::{
    assert_subject_readable, bad_data, displayed_run_id, refuse_while_product_off, viewer,
    CardError, SubjectKind, TenantCheck, Viewer,
};
use crate::investigation_report::is_uuid;
use crate::pipelines::{AiState, INVESTIGATION_FIXES_NOT_WIRED_MESSAGE};
use crate::unified_approval::{
    private_record_refusal, reaches_private_record, ApprovalContext, ApprovalError,
};
use crate::AiError;

/// What opening a fix pull request is called when a private record refuses it
/// (`OPEN_CODE_FIX_PULL_REQUEST_ACTION`).
pub const OPEN_CODE_FIX_PULL_REQUEST_ACTION: &str = "open a fix pull request";

/// What the card's fix pull request is read and queued with, on a server that has it.
fn suggested_fixes(state: &AiState) -> Result<&SuggestedFixes, CardError> {
    state
        .suggested_fixes()
        .ok_or_else(|| bad_data(INVESTIGATION_FIXES_NOT_WIRED_MESSAGE))
}

/// The kind a body's `subjectType` names: exactly `"incident"` or `"alert"`.
fn subject_kind(body: &Map<String, Value>) -> Result<SubjectKind, CardError> {
    match body.get("subjectType").and_then(Value::as_str) {
        Some("incident") => Ok(SubjectKind::Incident),
        Some("alert") => Ok(SubjectKind::Alert),
        _ => Err(bad_data(r#"subjectType must be "incident" or "alert"."#)),
    }
}

/// The repository the person picked, when the body names one (`readPickedRepositoryId`): read
/// before anything else, so a pick that is no id is refused before the record is.
fn picked_repository_id(body: &Map<String, Value>) -> Result<Option<Uuid>, CardError> {
    match body.get("repositoryId") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(id)) if is_uuid(id) => Ok(Uuid::parse_str(id).ok()),
        Some(_) => Err(bad_data("repositoryId must be a repository's ID.")),
    }
}

/// The record's project, read with the person's permissions: refused as missing when they may
/// not read it.
async fn readable_record_project(
    service: &PgService,
    kind: SubjectKind,
    id: Uuid,
    viewer: &Viewer,
) -> Result<Uuid, CardError> {
    let not_found = || {
        bad_data(match kind {
            SubjectKind::Incident => "Incident not found (or you do not have access to it).",
            SubjectKind::Alert => "Alert not found (or you do not have access to it).",
        })
    };
    let table = find_table(kind.table()).ok_or_else(not_found)?;
    let query = Map::from_iter([("_id".to_string(), json!(id.to_string()))]);
    let select = Map::from_iter([
        ("_id".to_string(), json!(true)),
        ("projectId".to_string(), json!(true)),
    ]);
    let found = service
        .find_by(
            table,
            query,
            Some(&select),
            None,
            0,
            1,
            &viewer.props,
            false,
        )
        .await?;
    found
        .rows
        .first()
        .and_then(|row| row.get("projectId"))
        .and_then(|project| match project {
            Value::String(id) => Some(id.as_str()),
            Value::Object(object) => object.get("value").and_then(Value::as_str),
            _ => None,
        })
        .and_then(|id| Uuid::parse_str(id.trim()).ok())
        .ok_or_else(not_found)
}

/// `POST /ai-investigation/create-fix-task`: the person's click on "Open fix pull request".
/// Body: `{ subjectType, subjectId, aiRunId (or investigationRunId), repositoryId? }`. Answers
/// `{ aiRunId }`, the queued run a Runner takes.
pub async fn investigation_create_fix_task(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, CardError> {
    refuse_while_product_off(&state, &body, false).await?;
    if let Some(products) = state.server_products() {
        products.assert_product_is_on(ProductKey::Code).await?;
    }
    let viewer = viewer(&state, &headers, &body, TenantCheck::Scoped).await?;
    let kind = subject_kind(&body)?;
    let subject_id = body
        .get("subjectId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| bad_data("subjectId is required."))?;
    let investigation_run_id = displayed_run_id(&body)?;
    let picked_repository_id = picked_repository_id(&body)?;
    let fixes = suggested_fixes(&state)?;
    let subject_id = Uuid::parse_str(subject_id)
        .ok()
        .filter(|_| is_uuid(subject_id));
    let not_found = bad_data(match kind {
        SubjectKind::Incident => "Incident not found (or you do not have access to it).",
        SubjectKind::Alert => "Alert not found (or you do not have access to it).",
    });
    let Some(subject_id) = subject_id else {
        return Err(not_found);
    };
    let project_id = readable_record_project(fixes.db(), kind, subject_id, &viewer).await?;

    // On a private record, opening its fix pull request takes what approving one of its fixes
    // takes, through a team that owns it.
    let context = ApprovalContext::new(
        &viewer.tenant.to_string(),
        &viewer.user_id.to_string(),
        &viewer.props,
        Utc::now(),
    );
    let reached = reaches_private_record(
        fixes.db(),
        &context,
        kind.table(),
        subject_id,
        &[DatabaseRequestType::Create],
    )
    .await
    .map_err(|error| match error {
        ApprovalError::Ai(error) => CardError::Ai(error),
        ApprovalError::NotAuthorized(message) => CardError::NotAuthorized(message),
    })?;
    if !reached {
        return Err(CardError::NotAuthorized(private_record_refusal(
            OPEN_CODE_FIX_PULL_REQUEST_ACTION,
            kind.table(),
        )));
    }
    // The repositories it may be opened in are the person's own in the record's project.
    if project_id != viewer.tenant {
        return Err(CardError::Ai(AiError::Forbidden(
            "You are not authorized to access this project's data.".to_string(),
        )));
    }
    let run_id = create_fix_task(
        fixes,
        FixAsked {
            project_id,
            investigation_run_id,
            subject: FixSubject {
                kind,
                id: subject_id,
            },
            user_id: viewer.user_id,
            person: &viewer.props,
            picked_repository_id,
        },
    )
    .await?;
    Ok(Json(json!({ "aiRunId": run_id.to_string() })))
}

/// `POST /ai-investigation/code-fix-suggestion`: what the Remediation step of the record's AI
/// card says about the fix in the code its investigation recommends, for whoever may read the
/// record. Body: `{ subjectType, subjectId }`.
pub async fn investigation_code_fix_suggestion(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, CardError> {
    let viewer = viewer(&state, &headers, &body, TenantCheck::Scoped).await?;
    let kind = subject_kind(&body)?;
    let subject_id = body
        .get("subjectId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| is_uuid(id))
        .and_then(|id| Uuid::parse_str(id).ok())
        .ok_or_else(|| bad_data("subjectId must be a valid ID."))?;
    let fixes = suggested_fixes(&state)?;
    assert_subject_readable(fixes.db(), kind, subject_id, &viewer).await?;
    let suggestion = suggestion_for_subject(
        fixes,
        viewer.tenant,
        FixSubject {
            kind,
            id: subject_id,
        },
        &viewer.props,
    )
    .await?;
    Ok(Json(suggestion.to_json()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn a_pick_that_is_no_repository_id_is_refused_first() {
        let id = "aaaaaaaa-0000-4000-8000-000000000001";
        assert!(matches!(
            picked_repository_id(&body(json!({ "repositoryId": id }))),
            Ok(Some(_))
        ));
        assert!(matches!(picked_repository_id(&body(json!({}))), Ok(None)));
        assert!(matches!(
            picked_repository_id(&body(json!({ "repositoryId": null }))),
            Ok(None)
        ));
        for refused in [json!("acme/web"), json!(7)] {
            assert!(picked_repository_id(&body(json!({ "repositoryId": refused }))).is_err());
        }
        assert!(subject_kind(&body(json!({ "subjectType": "Incident" }))).is_err());
    }
}
