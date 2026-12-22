//! A fix of changes through MCP servers that did not help, undone (Node's
//! `McpRemediationRunner.executeCompensatingRollback`).
//!
//! Each change that succeeded is undone by the undo tool its server's tool names, newest first
//! ([`super::mcp_compensation`]). The undo is claimed once, by one conditional write a second
//! verifier tick loses. Before each undo is sent, what holds now is checked again: Enable AI is
//! on, the server is the project's and on, the undo tool is still offered and is the tool it was
//! when the binding was set (its fingerprint), and the time left. One that fails does not stop
//! the others; each says how it went, on the fix and on the record's feed and channels, and what
//! a server answered is kept without its sign-in or other secrets.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use chrono::Utc;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::feed::{GREEN_500, RED_500};
use serde_json::Value;
use sqlx::Row;
use uuid::Uuid;

use super::feed::{say, FixNote};
use super::mcp_compensation::{
    build_rollback_plan, parse_plan_bindings, summarize, ForwardCall, RollbackOutcome,
    RollbackPlan, RollbackStatus, RollbackStep, ServerTools, StepStatus, ToolBinding,
    MAX_COMPENSATING_ERROR_CHARS, MAX_COMPENSATING_RESULT_CHARS,
};
use super::suggestion::Suggestion;
use super::{iso_time, RemediationServices};
use crate::external_mcp::store::StoredMcpServer;
use crate::external_mcp::tool::{mcp_tool_fingerprint, McpToolDescription};
use crate::external_mcp::toolkit::{
    call_server_tool, server_tools_now, ExternalMcpAccess, AI_OFF, AI_UNCONFIRMED,
};
use crate::external_mcp_tools::read_external_mcp_server_tools;
use crate::redaction::ToolResultSerializer;

/// How long one undo may take by default, and at most (`DEFAULT_` and
/// `MAX_COMPENSATING_ROLLBACK_STEP_TIMEOUT_MS`).
const DEFAULT_STEP_TIMEOUT: Duration = Duration::from_secs(60);
/// How long every undo of a fix may take together (`DEFAULT_COMPENSATING_ROLLBACK_TOTAL_TIMEOUT_MS`).
const DEFAULT_TOTAL_TIMEOUT: Duration = Duration::from_secs(3 * 60);
/// The most of an undo's error a feed line tells (`MAX_FEED_ROLLBACK_ERROR_CHARS`).
const MAX_FEED_ROLLBACK_ERROR_CHARS: usize = 300;

/// What undoing a fix came to (`McpCompensatingRollbackExecutionResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Undone {
    /// How it came out.
    pub outcome: RollbackOutcome,
    /// What it came to, in a sentence.
    pub summary: String,
}

impl Undone {
    fn nothing(summary: &str) -> Self {
        Self {
            outcome: RollbackOutcome::NoRollbackConfigured,
            summary: summary.to_string(),
        }
    }

    fn already(summary: &str) -> Self {
        Self {
            outcome: RollbackOutcome::AlreadyAttempted,
            summary: summary.to_string(),
        }
    }
}

/// `text` redacted, then held to `max` UTF-16 units with Node's mark (`capText`).
fn redacted_cap(text: &str, max: usize) -> String {
    let redacted = ToolResultSerializer::redact(text).text;
    if redacted.encode_utf16().count() <= max {
        return redacted;
    }
    format!(
        "{}\n… [truncated]",
        crate::ask_ai::page_context::utf16_prefix(&redacted, max)
    )
}

/// Undoes the fix of changes through MCP servers `suggestion`, whose verification failed: what
/// it came to, or `None` where this server reaches no MCP server.
pub async fn undo_mcp_changes(
    services: &RemediationServices,
    suggestion: &Suggestion,
) -> Option<Undone> {
    let Some(access) = services.external_mcp.as_ref() else {
        tracing::error!(suggestion_id = %suggestion.id, "a fix through MCP servers did not help, and this server reaches no MCP server to undo it with");
        return None;
    };
    let mut state = Undo {
        services,
        access,
        suggestion,
        plan: Value::Null,
        rollback: None,
    };
    match state.run().await {
        Ok(undone) => Some(undone),
        Err(error) => Some(state.fail(&error).await),
    }
}

/// One undo, as it goes.
struct Undo<'a> {
    services: &'a RemediationServices,
    access: &'a ExternalMcpAccess,
    suggestion: &'a Suggestion,
    /// The fix's plan, as stored, its undo kept in it.
    plan: Value,
    rollback: Option<RollbackPlan>,
}

impl Undo<'_> {
    async fn run(&mut self) -> Result<Undone, String> {
        let pool = &self.services.pool;
        let row = sqlx::query(
            r#"SELECT "projectId", "suggestionType", "mcpToolCallPlan", "verificationStatus"
                 FROM "AutoRemediationSuggestion" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(self.suggestion.id)
        .fetch_optional(pool)
        .await
        .map_err(|error| error.to_string())?;
        let Some(row) = row else {
            return Ok(Undone::nothing(
                "MCP remediation suggestion no longer exists in this project.",
            ));
        };
        let read = |name: &str| row.try_get::<Option<String>, _>(name).ok().flatten();
        let project: Option<Uuid> = row.try_get("projectId").ok();
        if project != Some(self.suggestion.project_id)
            || read("suggestionType").as_deref() != Some("McpToolCalls")
        {
            return Ok(Undone::nothing(
                "MCP remediation suggestion no longer exists in this project.",
            ));
        }
        if read("verificationStatus").as_deref() != Some("Failed") {
            return Ok(Undone::nothing(
                "Compensating rollback only runs after verification has settled as Failed.",
            ));
        }
        self.plan = row
            .try_get::<Option<Value>, _>("mcpToolCallPlan")
            .ok()
            .flatten()
            .unwrap_or(Value::Null);
        let calls = ForwardCall::of_plan(&self.plan);
        if calls.is_empty() {
            return Ok(Undone::nothing(
                "No MCP tool calls were recorded for this suggestion.",
            ));
        }
        if let Some(status) = RollbackPlan::stored_status(self.plan.get("compensatingRollback")) {
            if status != RollbackStatus::NotAttempted {
                let summary = self
                    .plan
                    .pointer("/compensatingRollback/summary")
                    .and_then(Value::as_str)
                    .unwrap_or(
                        "Compensating rollback was already attempted for this MCP remediation.",
                    )
                    .to_string();
                return Ok(Undone::already(&summary));
            }
        }
        let succeeded: Vec<&ForwardCall> = calls
            .iter()
            .filter(|call| call.status == "Succeeded" && !call.was_read_only)
            .collect();
        if succeeded.is_empty() {
            return Ok(Undone::nothing(
                "No succeeded MCP write calls to roll back for this suggestion.",
            ));
        }

        let wanted: Vec<String> = succeeded
            .iter()
            .map(|call| call.server_id.to_lowercase())
            .collect();
        let servers: HashMap<String, StoredMcpServer> = self
            .access
            .store
            .servers_for_run(self.suggestion.project_id)
            .await?
            .into_iter()
            .map(|(server, _)| server)
            .filter(|server| {
                server.project_id == Some(self.suggestion.project_id)
                    && server.is_enabled != Some(false)
                    && wanted.contains(&server.id.to_string())
            })
            .map(|server| (server.id.to_string(), server))
            .collect();
        let tools = self.stored_tools(&servers).await?;
        let mut rollback = build_rollback_plan(
            &calls,
            &parse_plan_bindings(self.plan.get("compensatingBindings")),
            &tools,
        );
        if rollback.steps.is_empty() {
            return Ok(Undone::nothing(
                "No compensating undo actions were configured for the succeeded MCP tool calls.",
            ));
        }
        rollback.status = RollbackStatus::Running;
        rollback.started_at = Some(iso_time(Utc::now()));
        self.rollback = Some(rollback);
        if !self.claim().await? {
            return Ok(Undone::already(
                "Compensating rollback was already claimed by another worker.",
            ));
        }

        let deadline = Instant::now() + DEFAULT_TOTAL_TIMEOUT;
        let mut live: HashMap<String, Result<Vec<McpToolDescription>, String>> = HashMap::new();
        let steps = self.rollback.as_ref().map_or(0, |plan| plan.steps.len());
        for index in 0..steps {
            self.step(index, &servers, &mut live, deadline).await?;
        }
        let Some(rollback) = self.rollback.as_mut() else {
            return Err("the undo was lost".to_string());
        };
        let summary = summarize(rollback);
        rollback.status = summary.status;
        rollback.outcome = Some(summary.outcome);
        rollback.completed_at = Some(iso_time(Utc::now()));
        rollback.summary = Some(summary.summary.clone());
        let feed = feed_markdown(rollback);
        self.persist().await?;
        let color = if summary.outcome == RollbackOutcome::Succeeded {
            GREEN_500
        } else {
            RED_500
        };
        say(
            self.services,
            self.suggestion,
            FixNote::told(feed).in_color(color),
        )
        .await;
        Ok(Undone {
            outcome: summary.outcome,
            summary: summary.summary,
        })
    }

    /// What each server's row says of its tools: the undo each write tool names, the tools that
    /// only read, and each tool's fingerprint.
    async fn stored_tools(
        &self,
        servers: &HashMap<String, StoredMcpServer>,
    ) -> Result<ServerTools, String> {
        let ids: Vec<Uuid> = servers.values().map(|server| server.id).collect();
        let rows: Vec<(Uuid, Option<Value>)> = sqlx::query_as(
            r#"SELECT "_id", "tools" FROM "ExternalMcpServer"
                WHERE "_id" = ANY($1) AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(&ids)
        .bind(self.suggestion.project_id)
        .fetch_all(&self.services.pool)
        .await
        .map_err(|error| error.to_string())?;
        let mut tools = ServerTools::default();
        for (id, stored) in rows {
            let key = id.to_string();
            let stored = stored.unwrap_or(Value::Null);
            for tool in read_external_mcp_server_tools(&stored) {
                if tool.reads_only {
                    tools
                        .read_only
                        .entry(key.clone())
                        .or_default()
                        .insert(tool.name.clone());
                }
                if let Some(fingerprint) = tool.fingerprint {
                    tools
                        .fingerprints
                        .entry(key.clone())
                        .or_default()
                        .insert(tool.name, fingerprint);
                }
            }
            for raw in stored.as_array().into_iter().flatten() {
                let name = raw.get("name").and_then(Value::as_str);
                let binding = raw
                    .get("compensatingAction")
                    .and_then(|binding| ToolBinding::parse(binding, name));
                if let Some(binding) = binding {
                    let bindings = tools.bindings.entry(key.clone()).or_default();
                    if !bindings
                        .iter()
                        .any(|kept| kept.write_tool_name == binding.write_tool_name)
                    {
                        bindings.push(binding);
                    }
                }
            }
        }
        Ok(tools)
    }

    /// The plan with its undo in it, as stored.
    fn plan_with_rollback(&self) -> Value {
        let mut plan = self.plan.clone();
        if let (Some(object), Some(rollback)) = (plan.as_object_mut(), &self.rollback) {
            object.insert("compensatingRollback".to_string(), rollback.to_json());
        }
        plan
    }

    /// Claims the undo, once (`attemptMcpCompensatingRollbackClaim`): whether this call did.
    async fn claim(&self) -> Result<bool, String> {
        let claimed = sqlx::query(
            r#"UPDATE "AutoRemediationSuggestion"
                  SET "mcpToolCallPlan" = $2, "updatedAt" = now(), "version" = "version" + 1
                WHERE "_id" = $1 AND "verificationStatus" = 'Failed' AND "deletedAt" IS NULL
                  AND COALESCE("mcpToolCallPlan" -> 'compensatingRollback' ->> 'status', 'NotAttempted') = 'NotAttempted'"#,
        )
        .bind(self.suggestion.id)
        .bind(self.plan_with_rollback())
        .execute(&self.services.pool)
        .await
        .map_err(|error| error.to_string())?;
        Ok(claimed.rows_affected() > 0)
    }

    /// Keeps the plan, its undo as it stands (`persistPlan`).
    async fn persist(&self) -> Result<(), String> {
        sqlx::query(
            r#"UPDATE "AutoRemediationSuggestion"
                  SET "mcpToolCallPlan" = $2, "updatedAt" = now(), "version" = "version" + 1
                WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(self.suggestion.id)
        .bind(self.plan_with_rollback())
        .execute(&self.services.pool)
        .await
        .map(|_| ())
        .map_err(|error| error.to_string())
    }

    fn step_mut(&mut self, index: usize) -> Option<&mut RollbackStep> {
        self.rollback
            .as_mut()
            .and_then(|plan| plan.steps.get_mut(index))
    }

    /// Ends step `index` as failed, saying why, and keeps it.
    async fn fail_step(&mut self, index: usize, error: String) -> Result<(), String> {
        if let Some(step) = self.step_mut(index) {
            step.status = StepStatus::Failed;
            step.completed_at = Some(iso_time(Utc::now()));
            step.error_message = Some(error);
        }
        self.persist().await
    }

    /// Sends the undo of step `index`, after the checks of what holds now.
    async fn step(
        &mut self,
        index: usize,
        servers: &HashMap<String, StoredMcpServer>,
        live: &mut HashMap<String, Result<Vec<McpToolDescription>, String>>,
        deadline: Instant,
    ) -> Result<(), String> {
        let Some(step) = self.step_mut(index).map(|step| step.clone()) else {
            return Ok(());
        };
        // A step whose arguments could not be bound stays failed.
        if step.status == StepStatus::Failed {
            if let Some(step) = self.step_mut(index) {
                step.error_message = step
                    .error_message
                    .as_deref()
                    .map(|error| redacted_cap(error, MAX_COMPENSATING_ERROR_CHARS));
                step.completed_at
                    .get_or_insert_with(|| iso_time(Utc::now()));
            }
            return self.persist().await;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return self
                .fail_step(
                    index,
                    "Compensating rollback exceeded its total time budget before this undo step could run.".to_string(),
                )
                .await;
        }
        // Enable AI, read now: it fails closed.
        match self.access.store.is_ai_on(self.suggestion.project_id).await {
            Ok(true) => {}
            Ok(false) => return self.fail_step(index, AI_OFF.to_string()).await,
            Err(_) => return self.fail_step(index, AI_UNCONFIRMED.to_string()).await,
        }
        let Some(server) = servers.get(&step.server_id.to_lowercase()) else {
            return self
                .fail_step(
                    index,
                    format!(
                        "The MCP server \"{}\" was turned off or removed, so the undo call \"{}\" was not sent.",
                        step.server_name_snapshot, step.undo_tool_name
                    ),
                )
                .await;
        };
        let tools = match live.get(&step.server_id.to_lowercase()) {
            Some(tools) => tools.clone(),
            None => {
                let read = server_tools_now(self.access, server)
                    .await
                    .map_err(|error| redacted_cap(&error, MAX_COMPENSATING_ERROR_CHARS));
                live.insert(step.server_id.to_lowercase(), read.clone());
                read
            }
        };
        let tools = match tools {
            Ok(tools) => tools,
            Err(error) => {
                return self
                    .fail_step(
                        index,
                        format!(
                            "Could not inspect tools on MCP server \"{}\" before undo: {error}",
                            step.server_name_snapshot
                        ),
                    )
                    .await;
            }
        };
        let Some(tool) = tools.iter().find(|tool| tool.name == step.undo_tool_name) else {
            return self
                .fail_step(
                    index,
                    format!(
                        "Undo tool \"{}\" is not offered by MCP server \"{}\".",
                        step.undo_tool_name, step.server_name_snapshot
                    ),
                )
                .await;
        };
        // The undo tool must be the tool it was when the binding was set.
        if let Some(expected) = &step.expected_undo_tool_fingerprint {
            if &mcp_tool_fingerprint(tool) != expected {
                return self
                    .fail_step(
                        index,
                        format!(
                            "Refused undo call \"{}\" on MCP server \"{}\": the tool definition fingerprint changed since configuration (possible rug-pull).",
                            step.undo_tool_name, step.server_name_snapshot
                        ),
                    )
                    .await;
            }
        }
        if let Some(step) = self.step_mut(index) {
            step.status = StepStatus::Running;
            step.started_at = Some(iso_time(Utc::now()));
        }
        self.persist().await?;
        let cap = DEFAULT_STEP_TIMEOUT.min(deadline.saturating_duration_since(Instant::now()));
        let answered = call_server_tool(
            self.access,
            server,
            &step.undo_tool_name,
            &step.undo_arguments,
            Some(&tool.input_schema),
            Some(u64::try_from(cap.as_millis()).unwrap_or(u64::MAX)),
            usize::MAX,
        )
        .await;
        if let Some(step) = self.step_mut(index) {
            match answered {
                Ok((false, text)) => {
                    step.status = StepStatus::Succeeded;
                    step.result_text = Some(redacted_cap(&text, MAX_COMPENSATING_RESULT_CHARS));
                }
                Ok((true, text)) => {
                    step.status = StepStatus::Failed;
                    step.error_message = Some(redacted_cap(&text, MAX_COMPENSATING_ERROR_CHARS));
                }
                Err(error) => {
                    step.status = StepStatus::Failed;
                    step.error_message = Some(redacted_cap(&error, MAX_COMPENSATING_ERROR_CHARS));
                }
            }
            step.completed_at = Some(iso_time(Utc::now()));
        }
        self.persist().await
    }

    /// An undo that could not go on: it says so, on the fix and on the feed.
    async fn fail(&mut self, error: &str) -> Undone {
        let redacted = redacted_cap(error, MAX_COMPENSATING_ERROR_CHARS);
        tracing::error!(suggestion_id = %self.suggestion.id, "a fix through MCP servers could not be undone: {redacted}");
        let Some(rollback) = self.rollback.as_mut() else {
            return Undone {
                outcome: RollbackOutcome::Failed,
                summary: format!("Compensating rollback could not complete: {redacted}"),
            };
        };
        rollback.status = RollbackStatus::Failed;
        rollback.outcome = Some(RollbackOutcome::Failed);
        rollback.completed_at = Some(iso_time(Utc::now()));
        rollback.error_message = Some(redacted.clone());
        let summary = "Compensating rollback could not complete due to an unexpected error. Manual intervention may be needed.".to_string();
        rollback.summary = Some(summary.clone());
        if let Err(error) = self.persist().await {
            tracing::error!(suggestion_id = %self.suggestion.id, "the failed undo of a fix through MCP servers could not be kept: {error}");
        }
        let feed = FeedMarkdown::template(
            &["⚠️ **Auto-remediation MCP rollback failed:** ", ""],
            &[MarkdownArg::Text(&redacted)],
        );
        say(
            self.services,
            self.suggestion,
            FixNote::told(feed.into_string()).in_color(RED_500),
        )
        .await;
        Undone {
            outcome: RollbackOutcome::Failed,
            summary,
        }
    }
}

/// What the feed says of an undo (`buildCompensatingRollbackFeedMarkdown`): how it came out,
/// then each undo.
pub fn feed_markdown(rollback: &RollbackPlan) -> String {
    let summary = summarize(rollback);
    let text = MarkdownArg::Text(&summary.summary);
    let header = match summary.outcome {
        RollbackOutcome::Succeeded => FeedMarkdown::template(
            &["↩️ **Auto-remediation MCP rollback succeeded** — ", ""],
            &[text],
        ),
        RollbackOutcome::PartialFailure => FeedMarkdown::template(
            &[
                "⚠️ **Auto-remediation MCP rollback partially failed** — ",
                "",
            ],
            &[text],
        ),
        _ => FeedMarkdown::template(
            &["⚠️ **Auto-remediation MCP rollback failed** — ", ""],
            &[text],
        ),
    };
    let mut lines: Vec<MarkdownText> = vec![header];
    for step in &rollback.steps {
        let rollback_sequence = step.rollback_sequence.to_string();
        let forward_sequence = step.forward_sequence.to_string();
        let error = step
            .error_message
            .as_deref()
            .map(|error| {
                let redacted = ToolResultSerializer::redact(error).text;
                if redacted.encode_utf16().count() <= MAX_FEED_ROLLBACK_ERROR_CHARS {
                    redacted
                } else {
                    format!(
                        "{}\n… [truncated]",
                        crate::ask_ai::page_context::utf16_prefix(
                            &redacted,
                            MAX_FEED_ROLLBACK_ERROR_CHARS
                        )
                    )
                }
            })
            .filter(|error| !error.is_empty());
        let values = [
            MarkdownArg::Text(&rollback_sequence),
            MarkdownArg::Text(&forward_sequence),
            MarkdownArg::Text(&step.forward_tool_name),
            MarkdownArg::Text(&step.undo_tool_name),
            MarkdownArg::Text(&step.server_name_snapshot),
        ];
        let line = match (step.status, &error) {
            (StepStatus::Succeeded, _) => FeedMarkdown::template(
                &[
                    "- Step ",
                    " (undoing #",
                    " `",
                    "`): `",
                    "` on \"",
                    "\" — **Succeeded**",
                ],
                &values,
            ),
            (status, Some(error)) => {
                let status = status.as_str();
                let mut with = values.to_vec();
                with.push(MarkdownArg::Text(status));
                with.push(MarkdownArg::Text(error));
                FeedMarkdown::template(
                    &[
                        "- Step ",
                        " (undoing #",
                        " `",
                        "`): `",
                        "` on \"",
                        "\" — **",
                        "**: ",
                        "",
                    ],
                    &with,
                )
            }
            (status, None) => {
                let mut with = values.to_vec();
                with.push(MarkdownArg::Text(status.as_str()));
                FeedMarkdown::template(
                    &[
                        "- Step ",
                        " (undoing #",
                        " `",
                        "`): `",
                        "` on \"",
                        "\" — **",
                        "**",
                    ],
                    &with,
                )
            }
        };
        lines.push(line);
    }
    let parts: Vec<MarkdownArg<'_>> = lines.iter().map(MarkdownArg::Markdown).collect();
    FeedMarkdown::join(&parts, "\n").into_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Map;

    fn sample_step(seq: i64, status: StepStatus, err: Option<String>) -> RollbackStep {
        RollbackStep {
            rollback_sequence: seq,
            forward_sequence: seq,
            server_id: Uuid::new_v4().to_string(),
            server_name_snapshot: "Deploy MCP".to_string(),
            forward_tool_name: "set_replicas".to_string(),
            undo_tool_name: "restore_replicas".to_string(),
            undo_arguments: Map::new(),
            expected_undo_tool_fingerprint: None,
            status,
            result_text: None,
            error_message: err,
            started_at: None,
            completed_at: None,
        }
    }

    #[test]
    fn redacted_cap_and_feed_markdown_cover_all_outcomes_and_truncation() {
        assert_eq!(redacted_cap("short ok", 50), "short ok");
        let long = "x".repeat(400);
        let capped = redacted_cap(&long, 50);
        assert!(capped.contains("[truncated]"));

        let ok_plan = RollbackPlan {
            status: RollbackStatus::Succeeded,
            outcome: Some(RollbackOutcome::Succeeded),
            started_at: Some("2026-01-01T00:00:00Z".to_string()),
            completed_at: Some("2026-01-01T00:00:05Z".to_string()),
            summary: None,
            error_message: None,
            steps: vec![sample_step(1, StepStatus::Succeeded, None)],
            skipped_calls: Vec::new(),
        };
        let md_ok = feed_markdown(&ok_plan);
        assert!(md_ok.contains("MCP rollback succeeded"));
        assert!(md_ok.contains("**Succeeded**"));

        let partial_plan = RollbackPlan {
            status: RollbackStatus::PartialFailure,
            outcome: Some(RollbackOutcome::PartialFailure),
            started_at: None,
            completed_at: None,
            summary: None,
            error_message: None,
            steps: vec![
                sample_step(1, StepStatus::Succeeded, None),
                sample_step(
                    2,
                    StepStatus::Failed,
                    Some("error timeout on worker ".repeat(20)),
                ),
                sample_step(3, StepStatus::Failed, None),
            ],
            skipped_calls: Vec::new(),
        };
        let md_partial = feed_markdown(&partial_plan);
        assert!(md_partial.contains("partially failed"));
        assert!(md_partial.contains("truncated"));

        let failed_plan = RollbackPlan {
            status: RollbackStatus::Failed,
            outcome: Some(RollbackOutcome::Failed),
            started_at: None,
            completed_at: None,
            summary: None,
            error_message: Some("boom".to_string()),
            steps: vec![sample_step(
                1,
                StepStatus::Failed,
                Some("timeout".to_string()),
            )],
            skipped_calls: Vec::new(),
        };
        let md_fail = feed_markdown(&failed_plan);
        assert!(md_fail.contains("MCP rollback failed"));
        assert!(md_fail.contains("timeout"));
    }
}

#[cfg(test)]
#[path = "mcp_rollback_tests.rs"]
mod coverage_tests;
