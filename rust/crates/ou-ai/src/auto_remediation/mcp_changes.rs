//! The changes through MCP servers a person approved, made (Node's
//! `McpRemediationRunner.executeApprovedCalls`).
//!
//! Exactly the changes OneUptime AI recorded are made, in their order, each marked `Running`
//! before it is sent: a server that dies under it leaves a true record. Before each one, what
//! holds now is checked again: the fix is still approved and watched, Enable AI is on, the server
//! is the project's and on, and the policy gateway allows the change. After one that fails, the
//! rest are skipped. One maker works a fix at a time: another that finds it taken leaves it.

use chrono::Utc;
use ou_model_hooks::feed::{GREEN_500, RED_500};
use serde_json::{json, Map, Value};
use sqlx::{AssertSqlSafe, PgPool, Row};
use uuid::Uuid;

use super::feed::{say, FixNote};
use super::mcp_plan::{change_count, McpCallPlan, McpCallStatus, MAX_STORED_MCP_RESULT_CHARS};
use super::suggestion::{Suggestion, COLUMNS};
use super::{iso_time, RemediationServices};
use crate::external_mcp::store::StoredMcpServer;
use crate::external_mcp::toolkit::{call_server_tool, AI_OFF, AI_UNCONFIRMED};
use crate::policy_gateway::types::{
    PolicyActionCategory, PolicyEvaluationRequest, PolicyExecutionPlane, PolicyRiskTier,
    PolicyTarget,
};
use crate::policy_gateway::PolicyGateway;

/// What the lock a maker holds a fix's changes with is named after
/// (`APPROVED_CALLS_LOCK_NAMESPACE`).
const LOCK_NAMESPACE: &str = "AutoRemediationMcpToolCalls";
/// The most of a server's error a change keeps.
const MAX_ERROR_CHARS: usize = 2_000;
/// Why the rest are skipped once a change failed.
const AFTER_A_FAILED_CHANGE: &str = "Skipped because an earlier change failed.";
/// Why the rest are skipped once the fix was settled.
const AFTER_THE_FIX_SETTLED: &str = "Skipped: this fix was settled (verified, failed, or actioned by a person) before the change was made.";

/// `text` held to `max` UTF-16 units with Node's mark (`capText`).
pub(super) fn capped(text: &str, max: usize) -> String {
    if text.encode_utf16().count() <= max {
        return text.to_string();
    }
    format!(
        "{}\n… [truncated]",
        crate::ask_ai::page_context::utf16_prefix(text, max)
    )
}

/// The first of `keys` that `arguments` holds as text with something in it
/// (`readOptionalStringArg`).
fn argument_text(arguments: &Map<String, Value>, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| {
        arguments
            .get(*key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    })
}

/// What a change through an MCP server touches, as the policy gateway weighs it
/// (`buildMcpPolicyTarget`).
pub fn policy_target(
    server_id: &str,
    server_name: &str,
    tool_name: &str,
    arguments: &Map<String, Value>,
) -> PolicyTarget {
    PolicyTarget {
        mcp_server_id: Some(server_id.to_string()),
        mcp_server_name: Some(server_name.to_string()),
        mcp_tool_name: Some(tool_name.to_string()),
        namespace: argument_text(arguments, &["namespace", "k8sNamespace", "kubeNamespace"]),
        environment: argument_text(arguments, &["environment", "env"]),
        repository: argument_text(arguments, &["repository", "repo"]),
        branch_name: argument_text(arguments, &["branchName", "branch"]),
        resource_type: argument_text(arguments, &["resourceType", "kind"]),
        resource_id: argument_text(arguments, &["resourceId", "resource", "service"]),
        ..PolicyTarget::default()
    }
}

/// Makes the approved changes of the fix `id` (`executeApprovedCalls`). Never fails: what went
/// wrong is kept on the changes and said on the record's feed.
pub async fn make_approved_changes(services: &RemediationServices, id: Uuid) {
    let pool = &services.pool;
    let key = format!("{LOCK_NAMESPACE}:{id}");
    let mut connection = match pool.acquire().await {
        Ok(connection) => connection,
        Err(error) => {
            tracing::error!(suggestion_id = %id, "the approved changes of a fix were not made: {error}");
            return;
        }
    };
    let locked: Result<bool, sqlx::Error> =
        sqlx::query_scalar("SELECT pg_try_advisory_lock(hashtext($1))")
            .bind(&key)
            .fetch_one(&mut *connection)
            .await;
    match locked {
        Ok(true) => {}
        // Another maker holds it: that one makes them.
        Ok(false) => return,
        Err(error) => {
            tracing::error!(suggestion_id = %id, "the approved changes of a fix were not made: {error}");
            return;
        }
    }
    if let Err(error) = make(services, id).await {
        tracing::error!(suggestion_id = %id, "the approved changes of a fix were not all made: {error}");
    }
    let unlocked = sqlx::query("SELECT pg_advisory_unlock(hashtext($1))")
        .bind(&key)
        .execute(&mut *connection)
        .await;
    if let Err(error) = unlocked {
        tracing::error!(suggestion_id = %id, "the lock on a fix's changes could not be let go; it goes with its connection: {error}");
        connection.detach();
    }
}

/// Whether the fix `id` may still have a change made (`isStillExecutable`): approved, watched,
/// and inside its window. One that cannot be read is taken to still be: the change is checked
/// again on its own.
async fn is_still_executable(pool: &PgPool, id: Uuid) -> bool {
    let read: Result<Option<bool>, sqlx::Error> = sqlx::query_scalar(
        r#"SELECT "status" = 'Approved' AND "verificationStatus" = 'Pending'
                  AND ("verificationDeadlineAt" IS NULL OR "verificationDeadlineAt" >= now())
             FROM "AutoRemediationSuggestion" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(id)
    .fetch_optional(pool)
    .await;
    match read {
        Ok(still) => still == Some(true),
        Err(error) => {
            tracing::error!(suggestion_id = %id, "could not read a fix again before its next change; going on: {error}");
            true
        }
    }
}

/// Keeps the plan as it stands (`persistPlan`).
pub(super) async fn persist(pool: &PgPool, id: Uuid, plan: &Value) -> Result<(), String> {
    sqlx::query(
        r#"UPDATE "AutoRemediationSuggestion"
              SET "mcpToolCallPlan" = $2, "updatedAt" = now(), "version" = "version" + 1
            WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(id)
    .bind(plan)
    .execute(pool)
    .await
    .map(|_| ())
    .map_err(|error| error.to_string())
}

/// One change of the plan, as it is made.
fn set(call: &mut Value, key: &str, value: Value) {
    if let Some(call) = call.as_object_mut() {
        call.insert(key.to_string(), value);
    }
}

async fn make(services: &RemediationServices, id: Uuid) -> Result<(), String> {
    let pool = &services.pool;
    let Some(access) = services.external_mcp.as_ref() else {
        return Err("this server reaches no MCP server".to_string());
    };
    let sql = format!(
        r#"SELECT {COLUMNS}, s."status" AS "fixStatus"
             FROM "AutoRemediationSuggestion" s WHERE s."_id" = $1 AND s."deletedAt" IS NULL"#
    );
    let row = sqlx::query(AssertSqlSafe(sql))
        .bind(id)
        .fetch_optional(pool)
        .await
        .map_err(|error| error.to_string())?;
    let Some(row) = row else {
        return Ok(());
    };
    let suggestion = Suggestion::of_row(&row).map_err(|error| error.to_string())?;
    let status: Option<String> = row
        .try_get("fixStatus")
        .map_err(|error| error.to_string())?;
    if status.as_deref() != Some("Approved")
        || suggestion.suggestion_type != super::suggestion::SuggestionType::McpToolCalls
    {
        return Ok(());
    }
    let Some(mut plan) = suggestion
        .mcp_tool_call_plan
        .clone()
        .filter(|plan| plan.get("calls").is_some_and(Value::is_array))
    else {
        return Ok(());
    };
    let servers: Vec<StoredMcpServer> = access
        .store
        .servers_for_run(suggestion.project_id)
        .await?
        .into_iter()
        .map(|(server, _)| server)
        .filter(|server| {
            server.project_id == Some(suggestion.project_id) && server.is_enabled != Some(false)
        })
        .collect();
    let gateway = PolicyGateway::new(pool.clone());
    let count = plan
        .get("calls")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let mut stop: Option<&str> = None;
    for index in 0..count {
        let Some(call) = plan
            .get_mut("calls")
            .and_then(Value::as_array_mut)
            .and_then(|calls| calls.get_mut(index))
        else {
            continue;
        };
        if call.get("status").and_then(Value::as_str) != Some("Proposed") {
            continue;
        }
        if let Some(why) = stop {
            set(call, "status", json!("Skipped"));
            set(call, "errorMessage", json!(why));
            continue;
        }
        if !is_still_executable(pool, id).await {
            stop = Some(AFTER_THE_FIX_SETTLED);
            set(call, "status", json!("Skipped"));
            set(call, "errorMessage", json!(AFTER_THE_FIX_SETTLED));
            continue;
        }
        let text = |key: &str| {
            call.get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        let (server_id, server_name, tool_name) = (
            text("serverId"),
            text("serverNameSnapshot"),
            text("toolName"),
        );
        let arguments: Map<String, Value> = call
            .get("arguments")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let started_at = iso_time(Utc::now());
        set(call, "startedAt", json!(started_at));
        let refusal = match servers
            .iter()
            .find(|server| server.id.to_string() == server_id.to_lowercase())
        {
            None => Some(format!(
                "The MCP server \"{server_name}\" was turned off or removed, so the change was not made."
            )),
            Some(_) => match access.store.is_ai_on(suggestion.project_id).await {
                // Enable AI, read now: a fix approved before it went off makes no change after.
                Ok(false) => Some(AI_OFF.to_string()),
                Err(_) => Some(AI_UNCONFIRMED.to_string()),
                Ok(true) => {
                    let decided = gateway
                        .evaluate(
                            PolicyEvaluationRequest {
                                project_id: suggestion.project_id.to_string(),
                                plane: PolicyExecutionPlane::ExternalMcp,
                                action: "mcp_tool_call_approved".to_string(),
                                risk_tier: PolicyRiskTier::StandardWrite,
                                category: Some(PolicyActionCategory::ReliabilityFix),
                                is_reliability_fix: Some(true),
                                is_automated: Some(false),
                                actor_user_id: None,
                                approved_by_user_ids: None,
                                target: Some(policy_target(
                                    &server_id,
                                    &server_name,
                                    &tool_name,
                                    &arguments,
                                )),
                                evaluated_at: None,
                                correlation_id: Some(id.to_string()),
                                metadata: None,
                            },
                            None,
                        )
                        .await;
                    decided.decision.denied.then_some(decided.decision.summary)
                }
            },
        };
        if let Some(refusal) = refusal {
            set(call, "status", json!("Failed"));
            set(call, "completedAt", json!(started_at));
            set(call, "errorMessage", json!(refusal));
            stop = Some(AFTER_A_FAILED_CHANGE);
            persist(pool, id, &plan).await?;
            continue;
        }
        set(call, "status", json!("Running"));
        persist(pool, id, &plan).await?;
        let Some(server) = servers
            .iter()
            .find(|server| server.id.to_string() == server_id.to_lowercase())
        else {
            continue;
        };
        let answered = call_server_tool(
            access,
            server,
            &tool_name,
            &arguments,
            None,
            None,
            MAX_STORED_MCP_RESULT_CHARS,
        )
        .await;
        let Some(call) = plan
            .get_mut("calls")
            .and_then(Value::as_array_mut)
            .and_then(|calls| calls.get_mut(index))
        else {
            continue;
        };
        match answered {
            Ok((false, text)) => {
                set(call, "status", json!("Succeeded"));
                set(call, "resultText", json!(text));
            }
            Ok((true, text)) => {
                set(call, "status", json!("Failed"));
                set(call, "errorMessage", json!(capped(&text, MAX_ERROR_CHARS)));
                stop = Some(AFTER_A_FAILED_CHANGE);
            }
            Err(error) => {
                set(call, "status", json!("Failed"));
                set(call, "errorMessage", json!(capped(&error, MAX_ERROR_CHARS)));
                stop = Some(AFTER_A_FAILED_CHANGE);
            }
        }
        set(call, "completedAt", json!(iso_time(Utc::now())));
        persist(pool, id, &plan).await?;
    }
    persist(pool, id, &plan).await?;

    let made = McpCallPlan::parse(Some(&plan));
    let failed = made.as_ref().is_some_and(|made| {
        made.calls
            .iter()
            .any(|call| call.status == McpCallStatus::Failed)
    });
    let sent = made.as_ref().map_or(0, McpCallPlan::sent_calls);
    let note = if failed {
        FixNote::told("⚠️ **The approved fix through MCP servers did not complete** — a change failed, and the changes after it were skipped. Review them on the Remediation card.")
            .in_color(RED_500)
    } else {
        FixNote::on_the_feed(format!(
            "⚡ **The approved fix through MCP servers was made** ({}). Verification is watching the monitors for recovery.",
            change_count(sent)
        ))
        .in_color(GREEN_500)
    };
    say(services, &suggestion, note).await;
    Ok(())
}

#[cfg(test)]
#[path = "mcp_changes_tests.rs"]
mod coverage_tests;
