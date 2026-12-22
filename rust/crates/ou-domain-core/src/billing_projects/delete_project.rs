//! Project deletion route (`POST /project/:id/delete-project`).

use super::*;
use crate::projects::pg_service_for_project_delete;
use crate::shown_image_access::enrich_props_for_project;
use crate::state::CoreDomainState;
use crate::{
    assert_credential_can_write, assert_permitted_in_project, authenticate, parse_json_object,
    parse_uuid, DomainError,
};
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::Json;
use ou_db_pg::{find_table, DatabaseRequestType, DeleteBy};
use ou_notifications::operator_slack::ProjectDeletedNotice;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::Arc;

/// `POST /api/project/:id/delete-project` (`ProjectAPI`, #13889, #14264).
pub(crate) async fn delete_project(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let project_id = parse_uuid(&id, "Invalid project ID.")?;
    let payload = if body.is_empty() {
        Map::new()
    } else {
        parse_json_object(&body)?
    };
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_credential_can_write(&props)?;
    if !props
        .tenant_id
        .as_deref()
        .is_some_and(|t| t.eq_ignore_ascii_case(&project_id))
    {
        return Err(DomainError::BadData(
            PROJECT_ID_MISMATCH_MESSAGE.to_string(),
        ));
    }
    assert_permitted_in_project(
        &props,
        &project_id,
        &["ProjectOwner", "DeleteProject"],
        "Only Project Owners can delete a project.",
    )?;

    let deletion_reason: Option<String> = data_object(&payload)
        .get("deletionReason")
        .and_then(Value::as_str)
        .map(|s| {
            s.replace('\0', "")
                .trim()
                .chars()
                .take(MAX_DELETION_REASON_LENGTH)
                .collect::<String>()
        })
        .filter(|s| !s.is_empty());

    let project = state
        .store
        .get_project(&project_id)
        .await?
        .ok_or_else(|| DomainError::NotFound("Project not found.".to_string()))?;

    if let Some(pool) = state.store.pg_pool() {
        let pid = Uuid::parse_str(&project_id)
            .map_err(|_| DomainError::BadData("Invalid project ID.".to_string()))?;
        let project_table = find_table("Project").ok_or_else(|| {
            DomainError::Internal("Project table missing from schema.".to_string())
        })?;
        let caller_props = enrich_props_for_project(pool, &props, &project_id).await?;
        let service = pg_service_for_project_delete(&state, pool);

        let mut delete_by = DeleteBy::new(
            Map::from_iter([("_id".to_string(), Value::String(project_id.clone()))]),
            caller_props.clone(),
        );
        if let Some(ref reason) = deletion_reason {
            delete_by
                .misc_data_props
                .insert("deletionReason".to_string(), Value::String(reason.clone()));
        }

        // Delete through PgService so ProjectHooks (AccessChange, Slack, post-delete Stripe
        // cancellation) and Enterprise ProjectBillingHooks (marketplace billing & Vercel
        // unlinking) run in Node's exact onBeforeDelete -> DELETE -> onDeleteSuccess order.
        if service.delete_by(project_table, delete_by).await? == 0 {
            return Err(service
                .get_unwritten_by_id_error(
                    project_table,
                    pid,
                    &caller_props,
                    DatabaseRequestType::Delete,
                )
                .await
                .into());
        }

        // Record DeletedProject unconditionally (even when billing_enabled == false), without
        // duplicating an Enterprise row while ensuring deletionReason is preserved.
        let already_recorded: bool = sqlx::query_scalar(
            r#"SELECT EXISTS (SELECT 1 FROM "DeletedProject" WHERE "projectId" = $1)"#,
        )
        .bind(pid)
        .fetch_one(pool)
        .await
        .unwrap_or(false);
        if already_recorded {
            if let Some(ref reason) = deletion_reason {
                if let Err(err) = sqlx::query(
                    r#"UPDATE "DeletedProject" SET "deletionReason" = $1, "updatedAt" = now()
                       WHERE "projectId" = $2 AND "deletionReason" IS NULL"#,
                )
                .bind(reason)
                .bind(pid)
                .execute(pool)
                .await
                {
                    tracing::warn!(project_id = %project_id, error = %err, "failed to backfill deletionReason on DeletedProject");
                }
            }
        } else if let Err(err) = state
            .store
            .record_deleted_project(
                &project,
                deletion_reason.as_deref(),
                props.user_id.as_deref(),
            )
            .await
        {
            tracing::warn!(project_id = %project_id, error = %err, "failed to record DeletedProject after project deletion");
        }
        state.auth.forget_current_plan(&project_id).await;
        return Ok(Json(json!({})));
    }

    // In-memory store path: delete first, log DeletedProject unconditionally, forget plan,
    // notify Slack, and cancel subscriptions best-effort.
    let mut deleted_project = project.clone();
    deleted_project.is_deleted = true;
    state.store.upsert_project(deleted_project).await?;
    if let Err(err) = state
        .store
        .record_deleted_project(
            &project,
            deletion_reason.as_deref(),
            props.user_id.as_deref(),
        )
        .await
    {
        tracing::warn!(project_id = %project_id, error = %err, "failed to record DeletedProject after in-memory deletion");
    }
    state.auth.forget_current_plan(&project_id).await;
    let billing_svc = state.billing_service();
    let provider = state
        .config
        .billing_enabled
        .then(|| billing_svc.provider_if_enabled())
        .flatten();
    if state.config.operator_slack.on_deleted_project.is_some() {
        state
            .config
            .operator_slack
            .notify_project_deleted(&ProjectDeletedNotice {
                project_id: Some(project_id.clone()),
                project_name: (!project.name.is_empty()).then(|| project.name.clone()),
                created_at: None,
                plan_name: Some(project.plan.as_str().to_owned()),
                subscription_status: project.payment_provider_subscription_status.clone(),
                created_by_name: None,
                created_by_email: None,
                deletion_reason,
            });
    }
    if let Some(provider) = provider {
        for sub_id in [
            project.payment_provider_subscription_id.as_deref(),
            project.payment_provider_metered_subscription_id.as_deref(),
        ]
        .into_iter()
        .flatten()
        .filter(|s| !s.trim().is_empty())
        {
            if let Err(err) = provider.cancel_subscription(sub_id).await {
                tracing::warn!(project_id = %project_id, subscription_id = %sub_id, error = %err, "failed to cancel subscription after project deletion");
            }
        }
    }
    Ok(Json(json!({})))
}
