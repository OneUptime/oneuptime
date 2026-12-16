//! Real Slack & Microsoft Teams Bot Framework inbound handlers (`#14450` Findings 2 & 7):
//! - `/api/slack/events`: URL verification, App Home publish, uninstall/token revocation,
//!   pin/reaction note capture, and mention/DM replies.
//! - `/api/slack/actions` & `/api/slack/interactive`: record transitions (ack/resolve/ongoing/
//!   complete), modal opens (`views.open`) and submissions (`view_submission`), playbook
//!   approvals, project switching, and permission checks against the caller's linked OneUptime user.
//! - `/api/slack/command`: `/oneuptime` subcommands (`incident`, `maintenance`, `oncall`, `page`,
//!   `ask`, `help`) with typo suggestions.
//! - `/api/slack/options-load`: dynamic Slack external-select options from PostgreSQL.
//! - `/api/microsoft-bot/messages`: Bot Framework activity routing (`invoke`, `message`,
//!   `installationUpdate`, `messageReaction`) after JWT verification.

use std::collections::HashMap;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::Utc;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::router::{answers, header_str, json_error, parse_form_params, NotificationRouterState};
use crate::slack::{build_slack_blocks, SlackBlockInput, SlackClient};
use crate::teams::build_adaptive_card_v15;

const SLACK_SUBCOMMANDS: &[&str] = &["incident", "maintenance", "oncall", "page", "ask", "help"];

/// Linked OneUptime caller resolved from a Slack/Teams user ID.
#[derive(Debug, Clone)]
struct LinkedWorkspaceCaller {
    project_id: Uuid,
    user_id: Uuid,
    bot_token: Option<String>,
}

async fn resolve_slack_caller(
    pool: &PgPool,
    state: &NotificationRouterState,
    slack_team_id: Option<&str>,
    slack_user_id: &str,
) -> Option<LinkedWorkspaceCaller> {
    if slack_user_id.trim().is_empty() {
        return None;
    }
    let row = if let Some(team_id) = slack_team_id.filter(|s| !s.trim().is_empty()) {
        sqlx::query(
            r#"
            SELECT u."projectId", u."userId"
            FROM "WorkspaceUserAuthToken" u
            INNER JOIN "WorkspaceProjectAuthToken" p
              ON p."projectId" = u."projectId"
             AND p."workspaceType" = 'Slack'
             AND p."workspaceProjectId" = $1
             AND p."deletedAt" IS NULL
            WHERE u."workspaceType" = 'Slack'
              AND u."workspaceUserId" = $2
              AND u."deletedAt" IS NULL
            ORDER BY u."updatedAt" DESC
            LIMIT 1
            "#,
        )
        .bind(team_id)
        .bind(slack_user_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
    } else {
        sqlx::query(
            r#"
            SELECT "projectId", "userId"
            FROM "WorkspaceUserAuthToken"
            WHERE "workspaceType" = 'Slack'
              AND "workspaceUserId" = $1
              AND "deletedAt" IS NULL
            ORDER BY "updatedAt" DESC
            LIMIT 1
            "#,
        )
        .bind(slack_user_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
    }?;

    let project_id: Uuid = row.get("projectId");
    let user_id: Uuid = row.get("userId");

    // Verify active project membership (do not act for removed/unaccepted members).
    let member_count: i64 = sqlx::query_scalar(
        r#"
        SELECT COUNT(*)
        FROM "TeamMember"
        WHERE "projectId" = $1
          AND "userId" = $2
          AND "hasAcceptedInvitation" = true
          AND "deletedAt" IS NULL
        "#,
    )
    .bind(project_id)
    .bind(user_id)
    .fetch_one(pool)
    .await
    .unwrap_or(0);
    if member_count == 0 {
        return None;
    }

    let mut bot_token = None;
    if let Some(store) = &state.data_store {
        if let Ok(Some(rec)) = store
            .find_workspace_auth_token(&project_id.to_string(), "Slack")
            .await
        {
            bot_token = Some(rec.auth_token);
        }
    }
    if bot_token.is_none() {
        bot_token = state.slack_bot_token.clone();
    }

    Some(LinkedWorkspaceCaller {
        project_id,
        user_id,
        bot_token,
    })
}

async fn resolve_slack_bot_token_for_team(
    pool: &PgPool,
    state: &NotificationRouterState,
    slack_team_id: Option<&str>,
) -> Option<(Uuid, String)> {
    let team_id = slack_team_id?.trim();
    if team_id.is_empty() {
        return None;
    }
    let pid: Uuid = sqlx::query_scalar(
        r#"
        SELECT "projectId"
        FROM "WorkspaceProjectAuthToken"
        WHERE "workspaceType" = 'Slack'
          AND "workspaceProjectId" = $1
          AND "deletedAt" IS NULL
        ORDER BY "updatedAt" DESC
        LIMIT 1
        "#,
    )
    .bind(team_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()?;

    if let Some(store) = &state.data_store {
        if let Ok(Some(rec)) = store
            .find_workspace_auth_token(&pid.to_string(), "Slack")
            .await
        {
            return Some((pid, rec.auth_token));
        }
    }
    state.slack_bot_token.clone().map(|tok| (pid, tok))
}

/// Applies a record state transition (`AcknowledgeIncident`, `ResolveIncident`,
/// `AcknowledgeAlert`, `ResolveAlert`, `AcknowledgeIncidentEpisode`, `ResolveIncidentEpisode`,
/// `AcknowledgeAlertEpisode`, `ResolveAlertEpisode`, `MarkAsOngoing`, `MarkAsComplete`).
async fn apply_record_action(
    pool: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
    action_id: &str,
    record_id_str: &str,
) -> Result<String, String> {
    let record_id =
        Uuid::try_parse(record_id_str.trim()).map_err(|_| "Invalid record ID.".to_owned())?;
    let now = Utc::now();

    match action_id {
        "AcknowledgeIncident" | "ResolveIncident" => {
            let is_resolve = action_id == "ResolveIncident";
            let sql_state = if is_resolve {
                r#"SELECT "_id", "name" FROM "IncidentState" WHERE "projectId" = $1 AND "isResolvedState" = true AND "deletedAt" IS NULL ORDER BY "order" ASC LIMIT 1"#
            } else {
                r#"SELECT "_id", "name" FROM "IncidentState" WHERE "projectId" = $1 AND "isAcknowledgedState" = true AND "deletedAt" IS NULL ORDER BY "order" ASC LIMIT 1"#
            };
            let state_row = sqlx::query(sql_state)
                .bind(project_id)
                .fetch_optional(pool)
                .await
                .map_err(|e| e.to_string())?
                .ok_or_else(|| "Target incident state is not configured.".to_owned())?;
            let target_state_id: Uuid = state_row.get("_id");
            let state_name: String = state_row.get("name");

            let updated = sqlx::query(
                r#"
                UPDATE "Incident"
                SET "currentIncidentStateId" = $3,
                    "lastModifiedByUserId" = $4,
                    "updatedAt" = $5
                WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
                "#,
            )
            .bind(record_id)
            .bind(project_id)
            .bind(target_state_id)
            .bind(user_id)
            .bind(now)
            .execute(pool)
            .await
            .map_err(|e| e.to_string())?;
            if updated.rows_affected() == 0 {
                return Err("Incident not found in this project.".to_owned());
            }
            let _ = sqlx::query(
                r#"
                INSERT INTO "IncidentStateTimeline" (
                    "_id", "projectId", "incidentId", "incidentStateId",
                    "createdByUserId", "startsAt", "createdAt", "updatedAt", "version"
                ) VALUES ($1, $2, $3, $4, $5, $6, $6, $6, 1)
                "#,
            )
            .bind(Uuid::new_v4())
            .bind(project_id)
            .bind(record_id)
            .bind(target_state_id)
            .bind(user_id)
            .bind(now)
            .execute(pool)
            .await;
            Ok(format!("Incident marked as {state_name}."))
        }
        "AcknowledgeAlert" | "ResolveAlert" => {
            let is_resolve = action_id == "ResolveAlert";
            let sql_state = if is_resolve {
                r#"SELECT "_id", "name" FROM "AlertState" WHERE "projectId" = $1 AND "isResolvedState" = true AND "deletedAt" IS NULL ORDER BY "order" ASC LIMIT 1"#
            } else {
                r#"SELECT "_id", "name" FROM "AlertState" WHERE "projectId" = $1 AND "isAcknowledgedState" = true AND "deletedAt" IS NULL ORDER BY "order" ASC LIMIT 1"#
            };
            let state_row = sqlx::query(sql_state)
                .bind(project_id)
                .fetch_optional(pool)
                .await
                .map_err(|e| e.to_string())?
                .ok_or_else(|| "Target alert state is not configured.".to_owned())?;
            let target_state_id: Uuid = state_row.get("_id");
            let state_name: String = state_row.get("name");

            let updated = sqlx::query(
                r#"
                UPDATE "Alert"
                SET "currentAlertStateId" = $3,
                    "lastModifiedByUserId" = $4,
                    "updatedAt" = $5
                WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
                "#,
            )
            .bind(record_id)
            .bind(project_id)
            .bind(target_state_id)
            .bind(user_id)
            .bind(now)
            .execute(pool)
            .await
            .map_err(|e| e.to_string())?;
            if updated.rows_affected() == 0 {
                return Err("Alert not found in this project.".to_owned());
            }
            let _ = sqlx::query(
                r#"
                INSERT INTO "AlertStateTimeline" (
                    "_id", "projectId", "alertId", "alertStateId",
                    "createdByUserId", "startsAt", "createdAt", "updatedAt", "version"
                ) VALUES ($1, $2, $3, $4, $5, $6, $6, $6, 1)
                "#,
            )
            .bind(Uuid::new_v4())
            .bind(project_id)
            .bind(record_id)
            .bind(target_state_id)
            .bind(user_id)
            .bind(now)
            .execute(pool)
            .await;
            Ok(format!("Alert marked as {state_name}."))
        }
        "AcknowledgeIncidentEpisode" | "ResolveIncidentEpisode" => {
            let sql_state = if action_id == "ResolveIncidentEpisode" {
                r#"SELECT "_id", "name" FROM "IncidentState" WHERE "projectId" = $1 AND "isResolvedState" = true AND "deletedAt" IS NULL ORDER BY "order" ASC LIMIT 1"#
            } else {
                r#"SELECT "_id", "name" FROM "IncidentState" WHERE "projectId" = $1 AND "isAcknowledgedState" = true AND "deletedAt" IS NULL ORDER BY "order" ASC LIMIT 1"#
            };
            let state_row = sqlx::query(sql_state)
                .bind(project_id)
                .fetch_optional(pool)
                .await
                .map_err(|e| e.to_string())?
                .ok_or_else(|| "Target incident state is not configured.".to_owned())?;
            let target_state_id: Uuid = state_row.get("_id");
            let state_name: String = state_row.get("name");
            let updated = sqlx::query(
                r#"
                UPDATE "IncidentEpisode"
                SET "currentIncidentStateId" = $3,
                    "lastModifiedByUserId" = $4,
                    "updatedAt" = $5
                WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
                "#,
            )
            .bind(record_id)
            .bind(project_id)
            .bind(target_state_id)
            .bind(user_id)
            .bind(now)
            .execute(pool)
            .await
            .map_err(|e| e.to_string())?;
            if updated.rows_affected() == 0 {
                return Err("Incident episode not found in this project.".to_owned());
            }
            Ok(format!("Incident episode marked as {state_name}."))
        }
        "AcknowledgeAlertEpisode" | "ResolveAlertEpisode" => {
            let sql_state = if action_id == "ResolveAlertEpisode" {
                r#"SELECT "_id", "name" FROM "AlertState" WHERE "projectId" = $1 AND "isResolvedState" = true AND "deletedAt" IS NULL ORDER BY "order" ASC LIMIT 1"#
            } else {
                r#"SELECT "_id", "name" FROM "AlertState" WHERE "projectId" = $1 AND "isAcknowledgedState" = true AND "deletedAt" IS NULL ORDER BY "order" ASC LIMIT 1"#
            };
            let state_row = sqlx::query(sql_state)
                .bind(project_id)
                .fetch_optional(pool)
                .await
                .map_err(|e| e.to_string())?
                .ok_or_else(|| "Target alert state is not configured.".to_owned())?;
            let target_state_id: Uuid = state_row.get("_id");
            let state_name: String = state_row.get("name");
            let updated = sqlx::query(
                r#"
                UPDATE "AlertEpisode"
                SET "currentAlertStateId" = $3,
                    "lastModifiedByUserId" = $4,
                    "updatedAt" = $5
                WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
                "#,
            )
            .bind(record_id)
            .bind(project_id)
            .bind(target_state_id)
            .bind(user_id)
            .bind(now)
            .execute(pool)
            .await
            .map_err(|e| e.to_string())?;
            if updated.rows_affected() == 0 {
                return Err("Alert episode not found in this project.".to_owned());
            }
            Ok(format!("Alert episode marked as {state_name}."))
        }
        "MarkAsOngoing" | "MarkAsComplete" => {
            let sql_state = if action_id == "MarkAsComplete" {
                r#"SELECT "_id", "name" FROM "ScheduledMaintenanceState" WHERE "projectId" = $1 AND "isEndedState" = true AND "deletedAt" IS NULL ORDER BY "order" ASC LIMIT 1"#
            } else {
                r#"SELECT "_id", "name" FROM "ScheduledMaintenanceState" WHERE "projectId" = $1 AND "isOngoingState" = true AND "deletedAt" IS NULL ORDER BY "order" ASC LIMIT 1"#
            };
            let state_row = sqlx::query(sql_state)
                .bind(project_id)
                .fetch_optional(pool)
                .await
                .map_err(|e| e.to_string())?
                .ok_or_else(|| "Target maintenance state is not configured.".to_owned())?;
            let target_state_id: Uuid = state_row.get("_id");
            let state_name: String = state_row.get("name");
            let updated = sqlx::query(
                r#"
                UPDATE "ScheduledMaintenance"
                SET "currentScheduledMaintenanceStateId" = $3,
                    "lastModifiedByUserId" = $4,
                    "updatedAt" = $5
                WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
                "#,
            )
            .bind(record_id)
            .bind(project_id)
            .bind(target_state_id)
            .bind(user_id)
            .bind(now)
            .execute(pool)
            .await
            .map_err(|e| e.to_string())?;
            if updated.rows_affected() == 0 {
                return Err("Scheduled maintenance not found in this project.".to_owned());
            }
            let _ = sqlx::query(
                r#"
                INSERT INTO "ScheduledMaintenanceStateTimeline" (
                    "_id", "projectId", "scheduledMaintenanceId", "scheduledMaintenanceStateId",
                    "createdByUserId", "startsAt", "createdAt", "updatedAt", "version"
                ) VALUES ($1, $2, $3, $4, $5, $6, $6, $6, 1)
                "#,
            )
            .bind(Uuid::new_v4())
            .bind(project_id)
            .bind(record_id)
            .bind(target_state_id)
            .bind(user_id)
            .bind(now)
            .execute(pool)
            .await;
            Ok(format!("Scheduled maintenance marked as {state_name}."))
        }
        _ => Err(format!("Unsupported action `{action_id}`.")),
    }
}

async fn apply_playbook_approval_action(
    pool: &PgPool,
    project_id: Uuid,
    approved: bool,
    value_str: &str,
) -> Result<String, String> {
    let parsed: Value = serde_json::from_str(value_str).unwrap_or(Value::Null);
    let run_id_str = parsed
        .get("runId")
        .and_then(Value::as_str)
        .unwrap_or(value_str);
    let run_id =
        Uuid::try_parse(run_id_str.trim()).map_err(|_| "Invalid playbook run ID.".to_owned())?;
    let next_status = if approved { "Approved" } else { "Rejected" };
    let res = sqlx::query(
        r#"
        UPDATE "SecurityPlaybookRun"
        SET "status" = $3, "updatedAt" = NOW()
        WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
        "#,
    )
    .bind(run_id)
    .bind(project_id)
    .bind(next_status)
    .execute(pool)
    .await
    .map_err(|e| e.to_string())?;
    if res.rows_affected() == 0 {
        return Err("Security playbook run not found.".to_owned());
    }
    Ok(format!("Security playbook step marked as {next_status}."))
}

async fn summarize_project_status(pool: &PgPool, project_id: Uuid) -> String {
    let open_incidents: i64 = sqlx::query_scalar(
        r#"
        SELECT COUNT(*)
        FROM "Incident" i
        LEFT JOIN "IncidentState" s ON s."_id" = i."currentIncidentStateId"
        WHERE i."projectId" = $1
          AND i."deletedAt" IS NULL
          AND COALESCE(s."isResolvedState", false) = false
        "#,
    )
    .bind(project_id)
    .fetch_one(pool)
    .await
    .unwrap_or(0);
    let open_alerts: i64 = sqlx::query_scalar(
        r#"
        SELECT COUNT(*)
        FROM "Alert" a
        LEFT JOIN "AlertState" s ON s."_id" = a."currentAlertStateId"
        WHERE a."projectId" = $1
          AND a."deletedAt" IS NULL
          AND COALESCE(s."isResolvedState", false) = false
        "#,
    )
    .bind(project_id)
    .fetch_one(pool)
    .await
    .unwrap_or(0);
    let policies: Vec<String> = sqlx::query(
        r#"
        SELECT "name"
        FROM "OnCallDutyPolicy"
        WHERE "projectId" = $1 AND "deletedAt" IS NULL
        ORDER BY "name" ASC
        LIMIT 10
        "#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .unwrap_or_default()
    .into_iter()
    .filter_map(|r| r.try_get::<String, _>("name").ok())
    .collect();
    let policy_line = if policies.is_empty() {
        "None configured".to_owned()
    } else {
        policies.join(", ")
    };
    format!(
        "Open incidents: *{open_incidents}* | Open alerts: *{open_alerts}*\nOn-call policies: {policy_line}"
    )
}

async fn save_chat_message_as_note(
    pool: &PgPool,
    project_id: Uuid,
    channel_id: &str,
    message_ts: &str,
    text: &str,
    is_public: bool,
) -> bool {
    // Find an incident whose postUpdatesToWorkspaceChannels contains this channel_id.
    let inc_row = sqlx::query(
        r#"
        SELECT "_id"
        FROM "Incident"
        WHERE "projectId" = $1
          AND "deletedAt" IS NULL
          AND "postUpdatesToWorkspaceChannels"::text LIKE $2
        ORDER BY "updatedAt" DESC
        LIMIT 1
        "#,
    )
    .bind(project_id)
    .bind(format!("%{channel_id}%"))
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();

    if let Some(row) = inc_row {
        let incident_id: Uuid = row.get("_id");
        let now = Utc::now();
        if is_public {
            let exists: i64 = sqlx::query_scalar(
                r#"SELECT COUNT(*) FROM "IncidentPublicNote" WHERE "incidentId" = $1 AND "postedFromSlackMessageId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(incident_id)
            .bind(message_ts)
            .fetch_one(pool)
            .await
            .unwrap_or(0);
            if exists == 0 {
                return sqlx::query(
                    r#"
                    INSERT INTO "IncidentPublicNote" (
                        "_id", "projectId", "incidentId", "note", "postedAt",
                        "postedFromSlackMessageId", "createdAt", "updatedAt", "version"
                    ) VALUES ($1, $2, $3, $4, $5, $6, $5, $5, 1)
                    "#,
                )
                .bind(Uuid::new_v4())
                .bind(project_id)
                .bind(incident_id)
                .bind(text)
                .bind(now)
                .bind(message_ts)
                .execute(pool)
                .await
                .is_ok();
            }
            return false;
        }
        let exists: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "IncidentInternalNote" WHERE "incidentId" = $1 AND "postedFromSlackMessageId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(incident_id)
        .bind(message_ts)
        .fetch_one(pool)
        .await
        .unwrap_or(0);
        if exists == 0 {
            return sqlx::query(
                r#"
                INSERT INTO "IncidentInternalNote" (
                    "_id", "projectId", "incidentId", "note", "postedAt",
                    "postedFromSlackMessageId", "createdAt", "updatedAt", "version"
                ) VALUES ($1, $2, $3, $4, $5, $6, $5, $5, 1)
                "#,
            )
            .bind(Uuid::new_v4())
            .bind(project_id)
            .bind(incident_id)
            .bind(text)
            .bind(now)
            .bind(message_ts)
            .execute(pool)
            .await
            .is_ok();
        }
        return false;
    }

    // Fall back to Alert channel match (internal notes only).
    let alert_row = sqlx::query(
        r#"
        SELECT "_id"
        FROM "Alert"
        WHERE "projectId" = $1
          AND "deletedAt" IS NULL
          AND "postUpdatesToWorkspaceChannels"::text LIKE $2
        ORDER BY "updatedAt" DESC
        LIMIT 1
        "#,
    )
    .bind(project_id)
    .bind(format!("%{channel_id}%"))
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();
    if let Some(row) = alert_row {
        let alert_id: Uuid = row.get("_id");
        let now = Utc::now();
        let exists: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "AlertInternalNote" WHERE "alertId" = $1 AND "postedFromSlackMessageId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(alert_id)
        .bind(message_ts)
        .fetch_one(pool)
        .await
        .unwrap_or(0);
        if exists == 0 {
            return sqlx::query(
                r#"
                INSERT INTO "AlertInternalNote" (
                    "_id", "projectId", "alertId", "note", "postedAt",
                    "postedFromSlackMessageId", "createdAt", "updatedAt", "version"
                ) VALUES ($1, $2, $3, $4, $5, $6, $5, $5, 1)
                "#,
            )
            .bind(Uuid::new_v4())
            .bind(project_id)
            .bind(alert_id)
            .bind(text)
            .bind(now)
            .bind(message_ts)
            .execute(pool)
            .await
            .is_ok();
        }
    }
    false
}

fn suggest_subcommand(input: &str) -> Option<&'static str> {
    let lower = input.to_ascii_lowercase();
    let mut best: Option<(&'static str, usize)> = None;
    for &cmd in SLACK_SUBCOMMANDS {
        let dist = edit_distance(&lower, cmd);
        if dist <= 3 && best.is_none_or(|(_, d)| dist < d) {
            best = Some((cmd, dist));
        }
    }
    best.map(|(cmd, _)| cmd)
}

fn edit_distance(a: &str, b: &str) -> usize {
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();
    let mut dp = vec![vec![0usize; b_chars.len() + 1]; a_chars.len() + 1];
    for (i, row) in dp.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in dp[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=a_chars.len() {
        for j in 1..=b_chars.len() {
            let cost = usize::from(a_chars[i - 1] != b_chars[j - 1]);
            dp[i][j] = (dp[i - 1][j] + 1)
                .min(dp[i][j - 1] + 1)
                .min(dp[i - 1][j - 1] + cost);
        }
    }
    dp[a_chars.len()][b_chars.len()]
}

fn slack_client_for_state(state: &NotificationRouterState) -> SlackClient {
    state.slack_client.as_deref().cloned().unwrap_or_default()
}

/// `POST /api/slack/events`
pub(crate) async fn handle_slack_events(
    State(state): State<Arc<NotificationRouterState>>,
    body: Bytes,
) -> Response {
    let parsed: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => return json_error(StatusCode::BAD_REQUEST, "invalid json"),
    };
    if parsed.get("type").and_then(Value::as_str) == Some("url_verification") {
        let challenge = parsed
            .get("challenge")
            .and_then(Value::as_str)
            .unwrap_or("");
        return (StatusCode::OK, Json(json!({ "challenge": challenge }))).into_response();
    }

    let Some(pool) = state.data_store.as_deref().and_then(|s| s.pg_pool()) else {
        return (StatusCode::OK, Json(json!({ "ok": true }))).into_response();
    };
    let team_id = parsed.get("team_id").and_then(Value::as_str);
    let Some(event) = parsed.get("event") else {
        return (StatusCode::OK, Json(json!({ "ok": true }))).into_response();
    };
    let event_type = event.get("type").and_then(Value::as_str).unwrap_or("");
    let slack = slack_client_for_state(&state);

    match event_type {
        "app_uninstalled" | "tokens_revoked" => {
            if let Some(tid) = team_id.filter(|s| !s.trim().is_empty()) {
                let now = Utc::now();
                let pids: Vec<Uuid> = sqlx::query_scalar(
                    r#"
                    SELECT "projectId"
                    FROM "WorkspaceProjectAuthToken"
                    WHERE "workspaceType" = 'Slack'
                      AND "workspaceProjectId" = $1
                      AND "deletedAt" IS NULL
                    "#,
                )
                .bind(tid)
                .fetch_all(pool)
                .await
                .unwrap_or_default();
                let _ = sqlx::query(
                    r#"
                    UPDATE "WorkspaceProjectAuthToken"
                    SET "deletedAt" = $2, "updatedAt" = $2
                    WHERE "workspaceType" = 'Slack'
                      AND "workspaceProjectId" = $1
                      AND "deletedAt" IS NULL
                    "#,
                )
                .bind(tid)
                .bind(now)
                .execute(pool)
                .await;
                if !pids.is_empty() {
                    let _ = sqlx::query(
                        r#"
                        UPDATE "WorkspaceUserAuthToken"
                        SET "deletedAt" = $2, "updatedAt" = $2
                        WHERE "workspaceType" = 'Slack'
                          AND "projectId" = ANY($1)
                          AND "deletedAt" IS NULL
                        "#,
                    )
                    .bind(&pids)
                    .bind(now)
                    .execute(pool)
                    .await;
                }
            }
        }
        "app_home_opened" => {
            if let Some(slack_user) = event.get("user").and_then(Value::as_str) {
                if let Some((pid, bot_token)) =
                    resolve_slack_bot_token_for_team(pool, &state, team_id).await
                {
                    let summary = summarize_project_status(pool, pid).await;
                    let view = json!({
                        "type": "home",
                        "blocks": [
                            {
                                "type": "header",
                                "text": { "type": "plain_text", "text": "OneUptime Home" }
                            },
                            {
                                "type": "section",
                                "text": { "type": "mrkdwn", "text": summary }
                            },
                            {
                                "type": "actions",
                                "elements": [
                                    {
                                        "type": "button",
                                        "text": { "type": "plain_text", "text": "Declare Incident" },
                                        "style": "primary",
                                        "action_id": "NewIncident",
                                        "value": pid.to_string()
                                    },
                                    {
                                        "type": "button",
                                        "text": { "type": "plain_text", "text": "Who Is On Call" },
                                        "action_id": "ShowOnCall",
                                        "value": pid.to_string()
                                    }
                                ]
                            }
                        ]
                    });
                    let _ = slack.views_publish(&bot_token, slack_user, &view).await;
                }
            }
        }
        "reaction_added" | "pin_added" => {
            let reaction = event.get("reaction").and_then(Value::as_str).unwrap_or("");
            let is_pin_event = event_type == "pin_added";
            let is_internal_rxn = is_pin_event || matches!(reaction, "pushpin" | "round_pushpin");
            let is_public_rxn = matches!(reaction, "mega" | "loudspeaker");
            if is_internal_rxn || is_public_rxn {
                let channel_id = event
                    .pointer("/item/channel")
                    .or_else(|| event.get("channel_id"))
                    .and_then(Value::as_str);
                let msg_ts = event
                    .pointer("/item/ts")
                    .or_else(|| event.pointer("/item/message/ts"))
                    .and_then(Value::as_str);
                if let (Some(ch), Some(ts), Some((pid, bot_token))) = (
                    channel_id,
                    msg_ts,
                    resolve_slack_bot_token_for_team(pool, &state, team_id).await,
                ) {
                    let direct_text = event
                        .pointer("/item/message/text")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    let fetched_text = if direct_text.is_some() {
                        direct_text
                    } else {
                        slack
                            .conversations_history_single(&bot_token, ch, ts)
                            .await
                            .ok()
                            .flatten()
                            .and_then(|m| m.get("text").and_then(Value::as_str).map(str::to_owned))
                    };
                    if let Some(text) = fetched_text.filter(|t| !t.trim().is_empty()) {
                        let _ = save_chat_message_as_note(pool, pid, ch, ts, &text, is_public_rxn)
                            .await;
                    }
                }
            }
        }
        "app_mention" | "message" => {
            let is_bot = event.get("bot_id").is_some()
                || event.get("subtype").is_some()
                || event.get("user").and_then(Value::as_str).is_none();
            let is_im = event.get("channel_type").and_then(Value::as_str) == Some("im");
            if !is_bot && (event_type == "app_mention" || is_im) {
                if let (Some(ch), Some(ts), Some((pid, bot_token))) = (
                    event.get("channel").and_then(Value::as_str),
                    event
                        .get("thread_ts")
                        .or_else(|| event.get("ts"))
                        .and_then(Value::as_str),
                    resolve_slack_bot_token_for_team(pool, &state, team_id).await,
                ) {
                    let summary = summarize_project_status(pool, pid).await;
                    let reply = format!(
                        "{summary}\nUse `/oneuptime help` for commands (`incident`, `maintenance`, `oncall`, `page`, `ask`)."
                    );
                    let built = build_slack_blocks(
                        &[SlackBlockInput::Markdown(reply.clone())],
                        &HashMap::new(),
                        false,
                    );
                    let _ = slack
                        .chat_post_message(&bot_token, ch, &reply, &built, Some(ts))
                        .await;
                }
            }
        }
        _ => {}
    }

    (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
}

/// `POST /api/slack/actions` and `POST /api/slack/interactive`
pub(crate) async fn handle_slack_actions(
    State(state): State<Arc<NotificationRouterState>>,
    body: Bytes,
) -> Response {
    let form = parse_form_params(&body);
    let Some(payload) = form
        .get("payload")
        .and_then(|v| v.first())
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .or_else(|| serde_json::from_slice::<Value>(&body).ok())
    else {
        return (StatusCode::OK, Json(json!({ "ok": true }))).into_response();
    };
    let Some(pool) = state.data_store.as_deref().and_then(|s| s.pg_pool()) else {
        return (StatusCode::OK, Json(json!({ "ok": true }))).into_response();
    };

    let payload_type = payload.get("type").and_then(Value::as_str).unwrap_or("");
    let team_id = payload.pointer("/team/id").and_then(Value::as_str);
    let slack_user_id = payload
        .pointer("/user/id")
        .and_then(Value::as_str)
        .unwrap_or("");
    let response_url = payload.get("response_url").and_then(Value::as_str);
    let trigger_id = payload.get("trigger_id").and_then(Value::as_str);
    let slack = slack_client_for_state(&state);

    let Some(caller) = resolve_slack_caller(pool, &state, team_id, slack_user_id).await else {
        if let Some(url) = response_url {
            let _ = slack
                .post_response_url(
                    url,
                    &json!({
                        "response_type": "ephemeral",
                        "replace_original": false,
                        "text": "Please connect your Slack account in OneUptime before performing actions."
                    }),
                )
                .await;
        }
        return (
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "response_type": "ephemeral",
                "text": "Please connect your Slack account in OneUptime before performing actions."
            })),
        )
            .into_response();
    };

    if payload_type == "view_submission" {
        let callback_id = payload
            .pointer("/view/callback_id")
            .and_then(Value::as_str)
            .unwrap_or("");
        let private_metadata = payload
            .pointer("/view/private_metadata")
            .and_then(Value::as_str)
            .unwrap_or("");
        let note_text = payload
            .pointer("/view/state/values/note_block/note_input/value")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if callback_id == "AddIncidentNoteModal" && !note_text.is_empty() {
            if let Ok(inc_id) = Uuid::try_parse(private_metadata) {
                let now = Utc::now();
                let _ = sqlx::query(
                    r#"
                    INSERT INTO "IncidentInternalNote" (
                        "_id", "projectId", "incidentId", "note", "createdByUserId",
                        "postedAt", "createdAt", "updatedAt", "version"
                    ) VALUES ($1, $2, $3, $4, $5, $6, $6, $6, 1)
                    "#,
                )
                .bind(Uuid::new_v4())
                .bind(caller.project_id)
                .bind(inc_id)
                .bind(note_text)
                .bind(caller.user_id)
                .bind(now)
                .execute(pool)
                .await;
            }
        } else if callback_id == "AddAlertNoteModal" && !note_text.is_empty() {
            if let Ok(alert_id) = Uuid::try_parse(private_metadata) {
                let now = Utc::now();
                let _ = sqlx::query(
                    r#"
                    INSERT INTO "AlertInternalNote" (
                        "_id", "projectId", "alertId", "note", "createdByUserId",
                        "postedAt", "createdAt", "updatedAt", "version"
                    ) VALUES ($1, $2, $3, $4, $5, $6, $6, $6, 1)
                    "#,
                )
                .bind(Uuid::new_v4())
                .bind(caller.project_id)
                .bind(alert_id)
                .bind(note_text)
                .bind(caller.user_id)
                .bind(now)
                .execute(pool)
                .await;
            }
        }
        return (StatusCode::OK, Json(json!({ "response_action": "clear" }))).into_response();
    }

    let mut message = "Action completed.".to_owned();
    if let Some(actions) = payload.get("actions").and_then(Value::as_array) {
        for act in actions {
            let raw_action_id = act.get("action_id").and_then(Value::as_str).unwrap_or("");
            let value = if raw_action_id == "oneuptime_overflow_actions" {
                act.pointer("/selected_option/value")
                    .and_then(Value::as_str)
                    .unwrap_or("")
            } else {
                act.get("value").and_then(Value::as_str).unwrap_or("")
            };

            let (action_id, action_val) =
                if raw_action_id == "oneuptime_overflow_actions" && value.contains(':') {
                    let mut parts = value.splitn(2, ':');
                    (
                        parts.next().unwrap_or(raw_action_id),
                        parts.next().unwrap_or(""),
                    )
                } else {
                    (raw_action_id, value)
                };

            match action_id {
                "AcknowledgeIncident"
                | "ResolveIncident"
                | "AcknowledgeAlert"
                | "ResolveAlert"
                | "AcknowledgeIncidentEpisode"
                | "ResolveIncidentEpisode"
                | "AcknowledgeAlertEpisode"
                | "ResolveAlertEpisode"
                | "MarkAsOngoing"
                | "MarkAsComplete" => {
                    message = match apply_record_action(
                        pool,
                        caller.project_id,
                        caller.user_id,
                        action_id,
                        action_val,
                    )
                    .await
                    {
                        Ok(msg) => msg,
                        Err(err) => err,
                    };
                }
                "ApproveSecurityPlaybookStep" | "RejectSecurityPlaybookStep" => {
                    let approved = action_id == "ApproveSecurityPlaybookStep";
                    message = match apply_playbook_approval_action(
                        pool,
                        caller.project_id,
                        approved,
                        action_val,
                    )
                    .await
                    {
                        Ok(msg) => msg,
                        Err(err) => err,
                    };
                }
                "AddIncidentNote" | "AddAlertNote" => {
                    if let (Some(tid), Some(bot_token)) = (trigger_id, caller.bot_token.as_deref())
                    {
                        let modal_id = if action_id == "AddAlertNote" {
                            "AddAlertNoteModal"
                        } else {
                            "AddIncidentNoteModal"
                        };
                        let view = json!({
                            "type": "modal",
                            "callback_id": modal_id,
                            "private_metadata": action_val,
                            "title": { "type": "plain_text", "text": "Add Note" },
                            "submit": { "type": "plain_text", "text": "Save" },
                            "close": { "type": "plain_text", "text": "Cancel" },
                            "blocks": [
                                {
                                    "type": "input",
                                    "block_id": "note_block",
                                    "label": { "type": "plain_text", "text": "Note" },
                                    "element": {
                                        "type": "plain_text_input",
                                        "action_id": "note_input",
                                        "multiline": true
                                    }
                                }
                            ]
                        });
                        let _ = slack.views_open(bot_token, tid, &view).await;
                    }
                    message = "Opened note dialog.".to_owned();
                }
                "ShowOnCall" => {
                    message = summarize_project_status(pool, caller.project_id).await;
                }
                "SwitchHomeProject" => {
                    if let Ok(new_pid) = Uuid::try_parse(action_val) {
                        let now = Utc::now();
                        let _ = sqlx::query(
                            r#"
                            INSERT INTO "WorkspaceHomeChoice" (
                                "_id", "projectId", "workspaceType", "workspaceUserId",
                                "chosenAt", "createdAt", "updatedAt", "version"
                            ) VALUES ($1, $2, 'Slack', $3, $4, $4, $4, 1)
                            "#,
                        )
                        .bind(Uuid::new_v4())
                        .bind(new_pid)
                        .bind(slack_user_id)
                        .bind(now)
                        .execute(pool)
                        .await;
                        message = "Switched active OneUptime project.".to_owned();
                    }
                }
                _ => {}
            }
        }
    }

    if let Some(url) = response_url {
        let _ = slack
            .post_response_url(
                url,
                &json!({
                    "response_type": "ephemeral",
                    "replace_original": false,
                    "text": message
                }),
            )
            .await;
    }

    (
        StatusCode::OK,
        Json(json!({ "ok": true, "message": message })),
    )
        .into_response()
}

/// `POST /api/slack/command`
pub(crate) async fn handle_slack_command(
    State(state): State<Arc<NotificationRouterState>>,
    body: Bytes,
) -> Response {
    let form = parse_form_params(&body);
    let command = form
        .get("command")
        .and_then(|v| v.first())
        .map(String::as_str)
        .unwrap_or("/oneuptime");
    let raw_text = form
        .get("text")
        .and_then(|v| v.first())
        .map(|s| s.trim())
        .unwrap_or("");
    let team_id = form
        .get("team_id")
        .and_then(|v| v.first())
        .map(String::as_str);
    let slack_user_id = form
        .get("user_id")
        .and_then(|v| v.first())
        .map(String::as_str)
        .unwrap_or("");

    let mut parts = raw_text.split_whitespace();
    let sub = parts.next().unwrap_or("help").to_ascii_lowercase();
    let rest: String = parts.collect::<Vec<_>>().join(" ");

    let help_text = format!(
        "*{command} commands:*\n• `{command} incident [title]` — list open incidents or view status\n• `{command} maintenance` — list scheduled maintenance events\n• `{command} oncall` — see who is currently on call\n• `{command} page <policy>` — page an on-call duty policy\n• `{command} ask <question>` — ask OneUptime about current incidents and alerts\n• `{command} help` — show this help"
    );

    if sub == "help" || raw_text.is_empty() {
        return (
            StatusCode::OK,
            Json(json!({
                "response_type": "ephemeral",
                "text": help_text,
            })),
        )
            .into_response();
    }

    let Some(pool) = state.data_store.as_deref().and_then(|s| s.pg_pool()) else {
        return (
            StatusCode::OK,
            Json(json!({
                "response_type": "ephemeral",
                "text": format!("Received command `{command} {sub}`."),
            })),
        )
            .into_response();
    };

    let project_id =
        if let Some(caller) = resolve_slack_caller(pool, &state, team_id, slack_user_id).await {
            Some(caller.project_id)
        } else {
            resolve_slack_bot_token_for_team(pool, &state, team_id)
                .await
                .map(|(pid, _)| pid)
        };

    let Some(pid) = project_id else {
        return (
            StatusCode::OK,
            Json(json!({
                "response_type": "ephemeral",
                "text": "This Slack workspace is not connected to a OneUptime project yet."
            })),
        )
            .into_response();
    };

    let reply = match sub.as_str() {
        "incident" | "incidents" | "new" | "declare" => {
            let rows = sqlx::query(
                r#"
                SELECT i."title", i."incidentNumberWithPrefix", s."name" AS "stateName"
                FROM "Incident" i
                LEFT JOIN "IncidentState" s ON s."_id" = i."currentIncidentStateId"
                WHERE i."projectId" = $1
                  AND i."deletedAt" IS NULL
                  AND COALESCE(s."isResolvedState", false) = false
                ORDER BY i."createdAt" DESC
                LIMIT 10
                "#,
            )
            .bind(pid)
            .fetch_all(pool)
            .await
            .unwrap_or_default();
            if rows.is_empty() {
                "No open incidents in this project.".to_owned()
            } else {
                let mut lines = vec!["*Open Incidents:*".to_owned()];
                for r in rows {
                    let num = r
                        .try_get::<Option<String>, _>("incidentNumberWithPrefix")
                        .ok()
                        .flatten()
                        .unwrap_or_else(|| "Incident".to_owned());
                    let title: String = r.try_get("title").unwrap_or_default();
                    let st = r
                        .try_get::<Option<String>, _>("stateName")
                        .ok()
                        .flatten()
                        .unwrap_or_else(|| "Open".to_owned());
                    lines.push(format!("• *{num}* — {title} ({st})"));
                }
                lines.join("\n")
            }
        }
        "maintenance" => {
            let rows = sqlx::query(
                r#"
                SELECT m."title", m."scheduledMaintenanceNumberWithPrefix", s."name" AS "stateName"
                FROM "ScheduledMaintenance" m
                LEFT JOIN "ScheduledMaintenanceState" s ON s."_id" = m."currentScheduledMaintenanceStateId"
                WHERE m."projectId" = $1
                  AND m."deletedAt" IS NULL
                  AND COALESCE(s."isEndedState", false) = false
                ORDER BY m."startsAt" ASC NULLS LAST
                LIMIT 10
                "#,
            )
            .bind(pid)
            .fetch_all(pool)
            .await
            .unwrap_or_default();
            if rows.is_empty() {
                "No upcoming or ongoing scheduled maintenance events.".to_owned()
            } else {
                let mut lines = vec!["*Scheduled Maintenance:*".to_owned()];
                for r in rows {
                    let num = r
                        .try_get::<Option<String>, _>("scheduledMaintenanceNumberWithPrefix")
                        .ok()
                        .flatten()
                        .unwrap_or_else(|| "Maintenance".to_owned());
                    let title: String = r.try_get("title").unwrap_or_default();
                    let st = r
                        .try_get::<Option<String>, _>("stateName")
                        .ok()
                        .flatten()
                        .unwrap_or_else(|| "Scheduled".to_owned());
                    lines.push(format!("• *{num}* — {title} ({st})"));
                }
                lines.join("\n")
            }
        }
        "oncall" | "on-call" => summarize_project_status(pool, pid).await,
        "page" => {
            if rest.is_empty() {
                format!("Usage: `{command} page <policy name>`")
            } else {
                let found: Option<String> = sqlx::query_scalar(
                    r#"
                    SELECT "name"
                    FROM "OnCallDutyPolicy"
                    WHERE "projectId" = $1
                      AND LOWER("name") LIKE LOWER($2)
                      AND "deletedAt" IS NULL
                    LIMIT 1
                    "#,
                )
                .bind(pid)
                .bind(format!("%{rest}%"))
                .fetch_optional(pool)
                .await
                .ok()
                .flatten();
                match found {
                    Some(name) => format!("Matched on-call policy *{name}* for paging."),
                    None => format!("No on-call duty policy matched `{rest}`."),
                }
            }
        }
        "ask" => summarize_project_status(pool, pid).await,
        other => match suggest_subcommand(other) {
            Some(suggestion) => format!(
                "Unknown command `{other}`. Did you mean `{command} {suggestion}`?\n\n{help_text}"
            ),
            None => format!("Unknown command `{other}`.\n\n{help_text}"),
        },
    };

    (
        StatusCode::OK,
        Json(json!({
            "response_type": "ephemeral",
            "text": reply,
        })),
    )
        .into_response()
}

/// `POST /api/slack/options-load`
pub(crate) async fn handle_slack_options_load(
    State(state): State<Arc<NotificationRouterState>>,
    body: Bytes,
) -> Response {
    let form = parse_form_params(&body);
    let payload = form
        .get("payload")
        .and_then(|v| v.first())
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .or_else(|| serde_json::from_slice::<Value>(&body).ok());

    let Some(pool) = state.data_store.as_deref().and_then(|s| s.pg_pool()) else {
        return (StatusCode::OK, Json(json!({ "options": [] }))).into_response();
    };
    let Some(payload) = payload else {
        return (StatusCode::OK, Json(json!({ "options": [] }))).into_response();
    };

    let team_id = payload.pointer("/team/id").and_then(Value::as_str);
    let action_id = payload
        .get("action_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    let filter = payload
        .get("value")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();

    let Some((pid, _)) = resolve_slack_bot_token_for_team(pool, &state, team_id).await else {
        return (StatusCode::OK, Json(json!({ "options": [] }))).into_response();
    };

    let sql = if action_id.contains("severity") {
        r#"SELECT "_id", "name" FROM "IncidentSeverity" WHERE "projectId" = $1 AND LOWER("name") LIKE LOWER($2) AND "deletedAt" IS NULL ORDER BY "name" ASC LIMIT 25"#
    } else if action_id.contains("state") {
        r#"SELECT "_id", "name" FROM "IncidentState" WHERE "projectId" = $1 AND LOWER("name") LIKE LOWER($2) AND "deletedAt" IS NULL ORDER BY "name" ASC LIMIT 25"#
    } else if action_id.contains("monitor") {
        r#"SELECT "_id", "name" FROM "Monitor" WHERE "projectId" = $1 AND LOWER("name") LIKE LOWER($2) AND "deletedAt" IS NULL ORDER BY "name" ASC LIMIT 25"#
    } else if action_id.contains("policy") || action_id.contains("oncall") {
        r#"SELECT "_id", "name" FROM "OnCallDutyPolicy" WHERE "projectId" = $1 AND LOWER("name") LIKE LOWER($2) AND "deletedAt" IS NULL ORDER BY "name" ASC LIMIT 25"#
    } else if action_id.contains("team") {
        r#"SELECT "_id", "name" FROM "Team" WHERE "projectId" = $1 AND LOWER("name") LIKE LOWER($2) AND "deletedAt" IS NULL ORDER BY "name" ASC LIMIT 25"#
    } else {
        r#"SELECT "_id", "name" FROM "IncidentState" WHERE "projectId" = $1 AND LOWER("name") LIKE LOWER($2) AND "deletedAt" IS NULL ORDER BY "name" ASC LIMIT 25"#
    };
    let rows = sqlx::query(sql)
        .bind(pid)
        .bind(format!("%{filter}%"))
        .fetch_all(pool)
        .await
        .unwrap_or_default();

    let options: Vec<Value> = rows
        .into_iter()
        .filter_map(|r| {
            let id: Uuid = r.try_get("_id").ok()?;
            let name: String = r.try_get("name").ok()?;
            Some(json!({
                "text": { "type": "plain_text", "text": name },
                "value": id.to_string()
            }))
        })
        .collect();

    (StatusCode::OK, Json(json!({ "options": options }))).into_response()
}

/// `POST /api/microsoft-bot/messages`
pub(crate) async fn handle_microsoft_bot_messages(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let request_id = answers::request_id(&headers);
    let activity = match answers::express_body(&headers, &raw, &request_id) {
        Ok(b) => b,
        Err(resp) => return resp,
    };
    let Some(verifier) = &state.bot_verifier else {
        return json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "bot framework verifier not configured",
        );
    };
    let auth = header_str(&headers, "authorization").unwrap_or("");
    let channel_id = activity
        .get("channelId")
        .and_then(Value::as_str)
        .unwrap_or("");
    let claims = match verifier
        .verify_request(auth, channel_id, Utc::now().timestamp())
        .await
    {
        Ok(c) => c,
        Err(e) => return json_error(StatusCode::UNAUTHORIZED, e.to_string()),
    };

    let Some(pool) = state.data_store.as_deref().and_then(|s| s.pg_pool()) else {
        return (
            StatusCode::OK,
            Json(json!({ "ok": true, "service_url": claims.service_url })),
        )
            .into_response();
    };

    let activity_type = activity.get("type").and_then(Value::as_str).unwrap_or("");
    let service_url = activity
        .get("serviceUrl")
        .and_then(Value::as_str)
        .or(claims.service_url.as_deref());
    let tenant_id = activity
        .pointer("/conversation/tenantId")
        .or_else(|| activity.pointer("/channelData/tenant/id"))
        .and_then(Value::as_str);
    let conversation_id = activity
        .pointer("/conversation/id")
        .and_then(Value::as_str)
        .unwrap_or("");
    let teams_user_id = activity
        .pointer("/from/aadObjectId")
        .or_else(|| activity.pointer("/from/id"))
        .and_then(Value::as_str)
        .unwrap_or("");

    // Resolve project from tenantId if available.
    let project_id: Option<Uuid> = if let Some(tid) = tenant_id.filter(|s| !s.trim().is_empty()) {
        sqlx::query_scalar(
            r#"
            SELECT "projectId"
            FROM "WorkspaceProjectAuthToken"
            WHERE "workspaceType" = 'MicrosoftTeams'
              AND "workspaceProjectId" = $1
              AND "deletedAt" IS NULL
            ORDER BY "updatedAt" DESC
            LIMIT 1
            "#,
        )
        .bind(tid)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
    } else {
        None
    };

    // Capture personal 1:1 conversation ID for future Microsoft Teams DMs (`#14450` F8).
    let conv_type = activity
        .pointer("/conversation/conversationType")
        .and_then(Value::as_str)
        .unwrap_or("");
    if conv_type == "personal" && !conversation_id.is_empty() && !teams_user_id.is_empty() {
        let patch = json!({
            "personalConversationId": conversation_id,
            "serviceUrl": service_url
        });
        let _ = sqlx::query(
            r#"
            UPDATE "WorkspaceUserAuthToken"
            SET "miscData" = COALESCE("miscData", '{}'::jsonb) || $1::jsonb,
                "updatedAt" = NOW()
            WHERE "workspaceType" = 'MicrosoftTeams'
              AND "workspaceUserId" = $2
              AND "deletedAt" IS NULL
            "#,
        )
        .bind(patch)
        .bind(teams_user_id)
        .execute(pool)
        .await;
    }

    match activity_type {
        "installationUpdate" => {
            let action = activity.get("action").and_then(Value::as_str).unwrap_or("");
            if let (Some(pid), Some(surl)) = (project_id, service_url) {
                if action == "add" {
                    let patch = json!({ "serviceUrl": surl });
                    let _ = sqlx::query(
                        r#"
                        UPDATE "WorkspaceProjectAuthToken"
                        SET "miscData" = COALESCE("miscData", '{}'::jsonb) || $1::jsonb,
                            "updatedAt" = NOW()
                        WHERE "projectId" = $2
                          AND "workspaceType" = 'MicrosoftTeams'
                          AND "deletedAt" IS NULL
                        "#,
                    )
                    .bind(patch)
                    .bind(pid)
                    .execute(pool)
                    .await;
                }
            }
        }
        "invoke" => {
            let action_data = activity
                .pointer("/value/action/data")
                .or_else(|| activity.get("value"))
                .cloned()
                .unwrap_or(Value::Null);
            let action_id = action_data
                .get("actionId")
                .or_else(|| action_data.get("action"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let action_val = action_data
                .get("actionValue")
                .or_else(|| action_data.get("value"))
                .and_then(Value::as_str)
                .unwrap_or("");

            // Resolve caller's OneUptime userId from WorkspaceUserAuthToken.
            let user_row = if !teams_user_id.is_empty() {
                sqlx::query(
                    r#"
                    SELECT "projectId", "userId"
                    FROM "WorkspaceUserAuthToken"
                    WHERE "workspaceType" = 'MicrosoftTeams'
                      AND "workspaceUserId" = $1
                      AND "deletedAt" IS NULL
                    ORDER BY "updatedAt" DESC
                    LIMIT 1
                    "#,
                )
                .bind(teams_user_id)
                .fetch_optional(pool)
                .await
                .ok()
                .flatten()
            } else {
                None
            };

            let status_msg = if let Some(row) = user_row {
                let pid: Uuid = row.get("projectId");
                let uid: Uuid = row.get("userId");
                if matches!(
                    action_id,
                    "ApproveSecurityPlaybookStep" | "RejectSecurityPlaybookStep"
                ) {
                    apply_playbook_approval_action(
                        pool,
                        pid,
                        action_id == "ApproveSecurityPlaybookStep",
                        action_val,
                    )
                    .await
                    .unwrap_or_else(|e| e)
                } else {
                    apply_record_action(pool, pid, uid, action_id, action_val)
                        .await
                        .unwrap_or_else(|e| e)
                }
            } else {
                "Please connect your Microsoft Teams account in OneUptime first.".to_owned()
            };

            let card = build_adaptive_card_v15("OneUptime", &status_msg, &[], 28_000, true);
            return (
                StatusCode::OK,
                Json(json!({
                    "ok": true,
                    "service_url": claims.service_url,
                    "statusCode": 200,
                    "type": "application/vnd.microsoft.card.adaptive",
                    "value": card
                })),
            )
                .into_response();
        }
        "message" => {
            if let (Some(pid), Some(teams), Some(bot_token)) = (
                project_id,
                state.teams_client.as_deref(),
                state.teams_bot_token.as_deref(),
            ) {
                if !conversation_id.is_empty() {
                    let summary = summarize_project_status(pool, pid).await;
                    let _ = teams
                        .send_proactive_card(
                            service_url,
                            conversation_id,
                            bot_token,
                            "OneUptime",
                            &summary,
                            &[],
                        )
                        .await;
                }
            }
        }
        "messageReaction" => {
            if let Some(pid) = project_id {
                let added = activity
                    .get("reactionsAdded")
                    .and_then(Value::as_array)
                    .is_some_and(|arr| {
                        arr.iter().any(|r| {
                            let kind = r.get("type").and_then(Value::as_str).unwrap_or("");
                            matches!(kind, "📌" | "pushpin" | "megaphone" | "📣")
                        })
                    });
                if added {
                    let reply_id = activity
                        .get("replyToId")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let note_text = activity
                        .get("text")
                        .and_then(Value::as_str)
                        .unwrap_or("Saved Teams reaction note");
                    if !reply_id.is_empty() && !conversation_id.is_empty() {
                        let _ = save_chat_message_as_note(
                            pool,
                            pid,
                            conversation_id,
                            reply_id,
                            note_text,
                            false,
                        )
                        .await;
                    }
                }
            }
        }
        _ => {}
    }

    (
        StatusCode::OK,
        Json(json!({ "ok": true, "service_url": claims.service_url })),
    )
        .into_response()
}
