//! Insight, code-task, auto-remediation suggestion, and AI outcome closed-loop tools.

use chrono::Utc;
use ou_ai::code_task::task_list::{
    read_task_list, read_task_search, TaskList, TaskListRepositories, TaskListRequest, ALL_TASKS,
    TASK_LIST_FILTERS,
};
use ou_ai::{
    AiInsightAction, AiPipelineStore, PgAiPipelinesStore, RedactionOptions, ToolResultSerializer,
};
use ou_db_pg::ai_run_privacy::{AiRunCondition, AiRunReader};
use ou_db_pg::server_products::{product_off_message, ProductKey};
use ou_db_pg::{find_table, CountBy, DbError, FindBy, PgRow, ScopePredicate};
use ou_sandbox::js::date as js_date;
use ou_sandbox::js::utf16::{utf16_len, utf16_slice};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::ai_outcomes::{AiOutcomeRecordsAsk, AiOutcomesReadError};
use crate::caller::{encode_uri_component, refusal, resolve_caller, status_of, ToolCaller};
use crate::catalog::{not_run_message, McpToolFailure, ToolExecutionContext};

/// `record_deployment`: records a deployment or change marker (`handleRecordDeployment`).
use super::*;

// ============================================================================
// `list_ai_insights` (`handleListAiInsights`)
// ============================================================================

/// `list_ai_insights`: lists OneUptime AI's insights, or reads one with its evidence.
pub const LIST_AI_INSIGHTS_TOOL_NAME: &str = "list_ai_insights";

/// The arguments `list_ai_insights` takes: its input schema's properties.
pub(super) const LIST_AI_INSIGHTS_ARGUMENTS: [&str; 9] = [
    "insightId",
    "status",
    "severity",
    "insightType",
    "humanVerdict",
    "serviceId",
    "lookbackDays",
    "limit",
    "skip",
];

/// How many rows a list reads when none is asked, and at most, and how far it pages
/// (`DEFAULT_LIST_LIMIT`, `MAX_LIST_LIMIT`, `MAX_LIST_SKIP`).
pub(super) const DEFAULT_LIST_LIMIT: i64 = 20;
pub(super) const MAX_LIST_LIMIT: i64 = 50;
pub(super) const MAX_LIST_SKIP: i64 = 1000;

/// How long a markdown field, a summary in a list and a JSON value may be
/// (`MAX_MARKDOWN_FIELD_LENGTH`, `MAX_SUMMARY_SNIPPET_LENGTH`, `MAX_PLAN_JSON_LENGTH`).
pub(super) const MAX_MARKDOWN_FIELD_LENGTH: usize = 8000;
pub(super) const MAX_SUMMARY_SNIPPET_LENGTH: usize = 600;
pub(super) const MAX_PLAN_JSON_LENGTH: usize = 8000;

/// `AIInsightStatus`, `AIInsightSeverity`, `AIInsightType` and `AIInsightHumanVerdict`, in
/// Node's order.
pub(super) const INSIGHT_STATUSES: [&str; 5] = [
    "Detected",
    "ActionRequired",
    "FixOpened",
    "Resolved",
    "Dismissed",
];
pub(super) const INSIGHT_SEVERITIES: [&str; 3] = ["High", "Medium", "Low"];
pub(super) const INSIGHT_TYPES: [&str; 26] = [
    "NewException",
    "ExceptionSpike",
    "ErrorLogSpike",
    "TraceLatencyRegression",
    "MetricDrift",
    "DataDrift",
    "DeployRegression",
    "FeatureFlagRegression",
    "ProfileHotspot",
    "TraceSlowOperation",
    "TraceFailingOperation",
    "TraceMissingTracing",
    "ExceptionMissingStackTrace",
    "LogErrorPattern",
    "LogMissingLogging",
    "LogNoisyPattern",
    "MetricHighCardinality",
    "MetricHistogramBuckets",
    "MetricMissingMetrics",
    "MetricMissingRequestMetrics",
    "LlmBadAnswerSpike",
    "LlmToolLoop",
    "LlmCostRegression",
    "RumFrustrationSpike",
    "RumWebVitalsRegression",
    "ProductFunnelDrop",
];
pub(super) const INSIGHT_VERDICTS: [&str; 2] = ["Confirmed", "Dismissed"];

/// The columns an insight's AI runs are named by: its triage's and its fix's.
pub(super) const INSIGHT_RUN_KEYS: [&str; 2] = ["triageAiRunId", "fixAiRunId"];

pub(super) fn list_ai_insights_input_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "insightId": { "type": "string", "description": "Insight UUID for full detail." },
            "status": { "type": "string", "enum": INSIGHT_STATUSES },
            "severity": { "type": "string", "enum": INSIGHT_SEVERITIES },
            "insightType": { "type": "string", "enum": INSIGHT_TYPES },
            "humanVerdict": { "type": "string", "enum": INSIGHT_VERDICTS },
            "serviceId": { "type": "string", "description": "Service UUID." },
            "lookbackDays": {
                "type": "number",
                "minimum": 1,
                "maximum": 90,
                "description": "Lookback days (default 30).",
            },
            "limit": {
                "type": "number",
                "minimum": 1,
                "maximum": MAX_LIST_LIMIT,
                "description": "Max results (default 20).",
            },
            "skip": {
                "type": "number",
                "minimum": 0,
                "maximum": MAX_LIST_SKIP,
                "description": "Pagination offset.",
            },
        },
        "additionalProperties": false,
    })
}

/// A whole number between `min` and `max`, `default` when none is sent (`readBoundedInt`).
pub(super) fn read_bounded_int(
    raw: Option<&Value>,
    default: i64,
    min: i64,
    max: i64,
) -> Result<i64, McpToolFailure> {
    let number = match raw {
        None | Some(Value::Null) => return Ok(default),
        Some(Value::Number(number)) => number.as_f64().filter(|number| number.is_finite()),
        Some(_) => None,
    }
    .ok_or_else(|| refusal(400, "Numeric pagination parameter is invalid."))?;
    Ok((number.floor() as i64).clamp(min, max))
}

/// Text redacted, and held to `max` characters with an ellipsis (`redactText`).
pub(super) struct Redacted {
    pub(super) text: String,
    pub(super) count: usize,
    pub(super) is_cut: bool,
}

pub(super) fn redact_text(raw: Option<&str>, max: Option<usize>) -> Redacted {
    let Some(raw) = raw.filter(|raw| !raw.is_empty()) else {
        return Redacted {
            text: String::new(),
            count: 0,
            is_cut: false,
        };
    };
    let redacted =
        ToolResultSerializer::redact_and_omit_embedded_data(raw, RedactionOptions::default());
    match max.filter(|max| utf16_len(&redacted.text) > *max) {
        Some(max) => Redacted {
            text: format!(
                "{}\u{2026}",
                utf16_slice(&redacted.text, 0, max - 1).trim_end()
            ),
            count: redacted.redaction_count,
            is_cut: true,
        },
        None => Redacted {
            text: redacted.text,
            count: redacted.redaction_count,
            is_cut: false,
        },
    }
}

/// A JSON value redacted, and held to `max` characters as text (`redactOptionalJson`).
pub(super) fn redact_optional_json(
    value: Option<&Value>,
    max: usize,
) -> (Option<Value>, usize, bool) {
    let Some(value) = value.filter(|value| value.is_object() || value.is_array()) else {
        return (None, 0, false);
    };
    let pass = ToolResultSerializer::redact_and_omit_embedded_data(
        &value.to_string(),
        RedactionOptions::default(),
    );
    if utf16_len(&pass.text) > max {
        let cut = format!("{}\u{2026}", utf16_slice(&pass.text, 0, max - 1).trim_end());
        return (Some(json!(cut)), pass.redaction_count, true);
    }
    let parsed = serde_json::from_str(&pass.text).unwrap_or_else(|_| json!(pass.text));
    (Some(parsed), pass.redaction_count, false)
}

/// A row's moment as `toISOString` writes it; `null` when it has none.
pub(super) fn iso_of(row: &PgRow, column: &str) -> Value {
    let raw = match row.get(column) {
        Some(Value::Object(wrapped)) => wrapped.get("value"),
        other => other,
    };
    raw.and_then(Value::as_str)
        .map(js_date::parse)
        .and_then(js_date::iso_string)
        .map_or(Value::Null, Value::String)
}

/// A row's text; `null` when it has none, or an empty one (`value || null`).
pub(super) fn text_or_null(row: &PgRow, column: &str) -> Value {
    match row.get(column) {
        Some(Value::String(text)) if !text.is_empty() => json!(text),
        Some(Value::Object(wrapped)) => wrapped
            .get("value")
            .filter(|value| value.as_str().is_some_and(|text| !text.is_empty()))
            .cloned()
            .unwrap_or(Value::Null),
        _ => Value::Null,
    }
}

impl ClosedLoopTools<'_> {
    /// `list_ai_insights` (`handleListAiInsights`): the insights last seen in a window, the
    /// latest first, or one with its evidence - as the caller may read them, and none whose
    /// triage or fix is an AI run the caller may not read (`AIRunOutputReadFilter`).
    pub(super) async fn list_ai_insights(
        &self,
        ctx: &ToolExecutionContext,
        arguments: &Map<String, Value>,
    ) -> Result<Value, McpToolFailure> {
        assert_allowed_arguments(
            LIST_AI_INSIGHTS_TOOL_NAME,
            &LIST_AI_INSIGHTS_ARGUMENTS,
            arguments,
        )?;
        let Some(auth) = self.auth else {
            return Err(McpToolFailure::from(not_run_message(
                LIST_AI_INSIGHTS_TOOL_NAME,
            )));
        };
        let caller = resolve_caller(auth, ctx, READ_FAMILY).await?;

        let insight_id = read_optional_uuid(arguments, "insightId")?;
        let status = read_optional_enum(arguments, "status", &INSIGHT_STATUSES)?;
        let severity = read_optional_enum(arguments, "severity", &INSIGHT_SEVERITIES)?;
        let insight_type = read_optional_enum(arguments, "insightType", &INSIGHT_TYPES)?;
        let verdict = read_optional_enum(arguments, "humanVerdict", &INSIGHT_VERDICTS)?;
        let service_id = read_optional_uuid(arguments, "serviceId")?;
        let lookback_days = read_bounded_int(arguments.get("lookbackDays"), 30, 1, 90)?;
        let limit = read_bounded_int(
            arguments.get("limit"),
            DEFAULT_LIST_LIMIT,
            1,
            MAX_LIST_LIMIT,
        )?;
        let skip = read_bounded_int(arguments.get("skip"), 0, 0, MAX_LIST_SKIP)?;

        let mut query = Map::from_iter([("projectId".to_owned(), json!(caller.project_id))]);
        match insight_id {
            Some(id) => {
                query.insert("_id".to_owned(), json!(id.to_string()));
            }
            None => {
                let end = Utc::now();
                let start = end - chrono::Duration::days(lookback_days);
                query.insert(
                    "lastSeenAt".to_owned(),
                    json!({
                        "_type": "InBetween",
                        "startValue": { "_type": "DateTime", "value": start.to_rfc3339_opts(chrono::SecondsFormat::Millis, true) },
                        "endValue": { "_type": "DateTime", "value": end.to_rfc3339_opts(chrono::SecondsFormat::Millis, true) },
                    }),
                );
            }
        }
        for (column, value) in [
            ("status", status),
            ("severity", severity),
            ("insightType", insight_type),
            ("humanVerdict", verdict),
        ] {
            if let Some(value) = value {
                query.insert(column.to_owned(), json!(value));
            }
        }
        if let Some(service) = service_id {
            query.insert("telemetryServiceId".to_owned(), json!(service.to_string()));
        }

        // Besides the insight's own permissions, the AI runs that triaged or fixed it are read
        // only by whoever may read them (`AIRunOutputReadFilter.applyToRunKey`).
        let reader = AiRunReader::of(&caller.props);
        let narrowing: Vec<ScopePredicate> = match reader.reads_every_run {
            true => Vec::new(),
            false => INSIGHT_RUN_KEYS
                .iter()
                .map(|column| {
                    ScopePredicate::AiRun(AiRunCondition::NamesReadableRun {
                        column: (*column).to_owned(),
                        reader: reader.clone(),
                    })
                })
                .collect(),
        };
        let table = find_table("AIInsight")
            .ok_or_else(|| redacted_refusal(500, "Closed-loop tool execution failed."))?;
        let mut select: Map<String, Value> = [
            "_id",
            "insightType",
            "status",
            "severity",
            "classification",
            "title",
            "serviceName",
            "telemetryServiceId",
            "telemetryExceptionId",
            "traceId",
            "metricName",
            "occurrenceCount",
            "firstSeenAt",
            "lastSeenAt",
            "triageAiRunId",
            "fixAiRunId",
            "triageSummaryMarkdown",
            "triageCompletedAt",
            "humanVerdict",
            "humanVerdictAt",
        ]
        .into_iter()
        .map(|column| (column.to_owned(), json!(true)))
        .collect();
        if insight_id.is_some() {
            select.insert("detailMarkdown".to_owned(), json!(true));
            select.insert("evidence".to_owned(), json!(true));
        }
        let (effective_skip, effective_limit) = match insight_id {
            Some(_) => (0, 1),
            None => (skip, limit),
        };
        let mut find = FindBy::new(query.clone(), caller.props.clone());
        find.select = Some(select);
        find.sort = Some(Map::from_iter([("lastSeenAt".to_owned(), json!("DESC"))]));
        find.skip = u64::try_from(effective_skip).unwrap_or(0);
        find.limit = u32::try_from(effective_limit).unwrap_or(1);
        find.narrowed_by = narrowing.clone();
        let mut count = CountBy::new(query, caller.props.clone());
        count.narrowed_by = narrowing;
        let (found, counted) = futures::join!(
            self.service.find_with(table, find),
            self.service.count_with(table, count, None, false),
        );
        let failed = |error: DbError| redacted_refusal(status_of(&error), &error.to_string());
        let rows = found.map_err(failed)?.rows;
        let total = counted.map_err(failed)?.count;

        let mut redaction_count = 0;
        let mut is_truncated = false;
        let insights: Vec<Value> = rows
            .iter()
            .map(|row| {
                let id = ou_db_pg::relation_id::read(row.get("_id").unwrap_or(&Value::Null))
                    .unwrap_or_default();
                let text = |column: &str| row.get(column).and_then(Value::as_str);
                let title = redact_text(text("title"), None);
                let service = redact_text(text("serviceName"), None);
                let metric = redact_text(text("metricName"), None);
                let triage = redact_text(
                    text("triageSummaryMarkdown"),
                    Some(match insight_id {
                        Some(_) => MAX_MARKDOWN_FIELD_LENGTH,
                        None => MAX_SUMMARY_SNIPPET_LENGTH,
                    }),
                );
                redaction_count += title.count + service.count + metric.count + triage.count;
                is_truncated |= triage.is_cut;
                let or_null = |text: String| match text.is_empty() {
                    true => Value::Null,
                    false => json!(text),
                };
                let id_of = |column: &str| {
                    row.get(column)
                        .and_then(ou_db_pg::relation_id::read)
                        .map_or(Value::Null, Value::String)
                };
                let mut item = Map::from_iter([
                    ("id".to_owned(), json!(id)),
                    ("title".to_owned(), json!(title.text)),
                    ("insightType".to_owned(), text_or_null(row, "insightType")),
                    ("status".to_owned(), text_or_null(row, "status")),
                    ("severity".to_owned(), text_or_null(row, "severity")),
                    (
                        "classification".to_owned(),
                        text_or_null(row, "classification"),
                    ),
                    ("humanVerdict".to_owned(), text_or_null(row, "humanVerdict")),
                    ("humanVerdictAt".to_owned(), iso_of(row, "humanVerdictAt")),
                    ("serviceId".to_owned(), id_of("telemetryServiceId")),
                    ("serviceName".to_owned(), or_null(service.text)),
                    (
                        "telemetryExceptionId".to_owned(),
                        id_of("telemetryExceptionId"),
                    ),
                    ("traceId".to_owned(), text_or_null(row, "traceId")),
                    ("metricName".to_owned(), or_null(metric.text)),
                    (
                        "occurrenceCount".to_owned(),
                        row.get("occurrenceCount")
                            .filter(|count| !count.is_null())
                            .cloned()
                            .unwrap_or(json!(1)),
                    ),
                    ("firstSeenAt".to_owned(), iso_of(row, "firstSeenAt")),
                    ("lastSeenAt".to_owned(), iso_of(row, "lastSeenAt")),
                    ("triageAiRunId".to_owned(), id_of("triageAiRunId")),
                    ("fixAiRunId".to_owned(), id_of("fixAiRunId")),
                    (
                        "triageCompletedAt".to_owned(),
                        iso_of(row, "triageCompletedAt"),
                    ),
                ]);
                if !triage.text.is_empty() {
                    item.insert("triageSummary".to_owned(), json!(triage.text));
                }
                if insight_id.is_some() {
                    let detail =
                        redact_text(text("detailMarkdown"), Some(MAX_MARKDOWN_FIELD_LENGTH));
                    redaction_count += detail.count;
                    is_truncated |= detail.is_cut;
                    if !detail.text.is_empty() {
                        item.insert("detailMarkdown".to_owned(), json!(detail.text));
                    }
                    let (evidence, count, is_cut) =
                        redact_optional_json(row.get("evidence"), MAX_PLAN_JSON_LENGTH);
                    redaction_count += count;
                    is_truncated |= is_cut;
                    if let Some(evidence) = evidence {
                        item.insert("evidence".to_owned(), evidence);
                    }
                }
                if !id.is_empty() {
                    let sub_path = format!("ai/insights/{}", encode_uri_component(&id));
                    if let Some(url) =
                        dashboard_url(self.dashboard_base_url, &caller.project_id, &sub_path)
                    {
                        item.insert("url".to_owned(), json!(url));
                    }
                }
                Value::Object(item)
            })
            .collect();

        let returned = insights.len();
        let sub_path = match insight_id {
            Some(id) => format!("ai/insights/{}", encode_uri_component(&id.to_string())),
            None => "ai/insights".to_owned(),
        };
        let mut citation = Map::from_iter([(
            "label".to_owned(),
            json!(match insight_id {
                Some(id) => format!("AI Insight {id}"),
                None => format!("AI Insights ({returned} of {total})"),
            }),
        )]);
        if let Some(url) = dashboard_url(self.dashboard_base_url, &caller.project_id, &sub_path) {
            citation.insert("url".to_owned(), json!(url));
        }
        Ok(json!({
            "success": true,
            "tool": LIST_AI_INSIGHTS_TOOL_NAME,
            "returnedCount": returned,
            "totalCount": total,
            "skip": effective_skip,
            "limit": effective_limit,
            "hasMore": (effective_skip as u64) + (returned as u64) < total,
            "isTruncated": is_truncated,
            "redactionCount": redaction_count,
            "insights": insights,
            "citation": citation,
        }))
    }
}

// ============================================================================
// `list_code_tasks` (`handleListCodeTasks`)
// ============================================================================

/// `list_code_tasks`: lists the requests people and OneUptime made of AI in the project's code,
/// as Code lists them.
pub const LIST_CODE_TASKS_TOOL_NAME: &str = "list_code_tasks";

/// The arguments `list_code_tasks` takes (`assertAllowedKeys`).
pub(super) const LIST_CODE_TASKS_ARGUMENTS: [&str; 6] = [
    "repositoryId",
    "filter",
    "search",
    "includeProductionReviews",
    "limit",
    "skip",
];

/// The longest search the schema allows (Node's `maxLength`; the search read is cut at
/// `MAX_CODE_TASK_SEARCH_LENGTH`, as Code reads one).
pub(super) const CODE_TASK_SEARCH_SCHEMA_MAX_LENGTH: u64 = 200;

pub(super) fn list_code_tasks_input_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "repositoryId": { "type": "string", "description": "CodeRepository UUID." },
            "filter": { "type": "string", "enum": TASK_LIST_FILTERS },
            "search": {
                "type": "string",
                "maxLength": CODE_TASK_SEARCH_SCHEMA_MAX_LENGTH,
                "description": "Title or #number search.",
            },
            "includeProductionReviews": {
                "type": "boolean",
                "description": "List PR production reviews.",
            },
            "limit": {
                "type": "number",
                "minimum": 1,
                "maximum": MAX_LIST_LIMIT,
                "description": "Max results (default 20).",
            },
            "skip": {
                "type": "number",
                "minimum": 0,
                "maximum": MAX_LIST_SKIP,
                "description": "Pagination offset.",
            },
        },
        "additionalProperties": false,
    })
}

/// What a page of code tasks is answered with, Node's keys in Node's order.
struct CodeTaskPage<'a> {
    project_id: &'a str,
    repository_id: Option<Uuid>,
    tasks: Vec<Value>,
    total: i64,
    skip: i64,
    limit: i64,
    pub(super) redaction_count: usize,
}

impl ClosedLoopTools<'_> {
    /// `list_code_tasks` (`handleListCodeTasks`): the code tasks of the repositories the caller
    /// may read, or of one of them, the latest first - held to the runs the caller may read
    /// (`AIRunOutputReadFilter`), their words redacted.
    pub(super) async fn list_code_tasks(
        &self,
        ctx: &ToolExecutionContext,
        arguments: &Map<String, Value>,
    ) -> Result<Value, McpToolFailure> {
        assert_allowed_arguments(
            LIST_CODE_TASKS_TOOL_NAME,
            &LIST_CODE_TASKS_ARGUMENTS,
            arguments,
        )?;
        let Some(auth) = self.auth else {
            return Err(McpToolFailure::from(not_run_message(
                LIST_CODE_TASKS_TOOL_NAME,
            )));
        };
        let caller = resolve_caller(auth, ctx, READ_FAMILY).await?;

        let repository_id = read_optional_uuid(arguments, "repositoryId")?;
        let filter =
            read_optional_enum(arguments, "filter", &TASK_LIST_FILTERS)?.unwrap_or(ALL_TASKS);
        let search = read_task_search(arguments.get("search"));
        let is_production_reviews =
            arguments.get("includeProductionReviews") == Some(&Value::Bool(true));
        let limit = read_bounded_int(
            arguments.get("limit"),
            DEFAULT_LIST_LIMIT,
            1,
            MAX_LIST_LIMIT,
        )?;
        let skip = read_bounded_int(arguments.get("skip"), 0, 0, MAX_LIST_SKIP)?;

        let project = Uuid::parse_str(&caller.project_id)
            .map_err(|_| redacted_refusal(500, "Closed-loop tool execution failed."))?;
        let pool = self
            .service
            .primary_pool()
            .ok_or_else(|| redacted_refusal(500, "Closed-loop tool execution failed."))?;
        let request = TaskListRequest {
            repositories: match repository_id {
                Some(id) => TaskListRepositories::One(id),
                None => TaskListRepositories::Readable,
            },
            filter,
            search,
            is_production_reviews,
            limit,
            skip,
        };
        let list = read_task_list(self.service, pool, &caller.props, project, request)
            .await
            .map_err(|error| redacted_refusal(status_of(&error), &error.to_string()))?;
        let (summaries, total) = match list {
            TaskList::NothingReadable => {
                // Nothing was read: Node answered so before it read a task.
                let mut citation = Map::from_iter([("label".to_owned(), json!("Code Tasks (0)"))]);
                if let Some(url) =
                    dashboard_url(self.dashboard_base_url, &caller.project_id, "code")
                {
                    citation.insert("url".to_owned(), json!(url));
                }
                return Ok(json!({
                    "success": true,
                    "tool": LIST_CODE_TASKS_TOOL_NAME,
                    "returnedCount": 0,
                    "totalCount": 0,
                    "skip": skip,
                    "limit": limit,
                    "hasMore": false,
                    "redactionCount": 0,
                    "tasks": [],
                    "citation": citation,
                }));
            }
            TaskList::Page { tasks, total_count } => (tasks, total_count),
        };

        let mut redaction_count = 0;
        let tasks: Vec<Value> = summaries
            .iter()
            .map(|summary| {
                let (task, count) = self.code_task_item(&caller.project_id, summary);
                redaction_count += count;
                task
            })
            .collect();
        Ok(self.code_task_page(CodeTaskPage {
            project_id: &caller.project_id,
            repository_id,
            tasks,
            total,
            skip,
            limit,
            redaction_count,
        }))
    }

    /// A task as `list_code_tasks` answers it: what Code's list shows of it (`CodeTaskSummaryJSON`),
    /// its words redacted, and a link to it; with how many redactions were made.
    fn code_task_item(&self, project_id: &str, summary: &Map<String, Value>) -> (Value, usize) {
        fn text(value: Option<&Value>) -> Option<&str> {
            value.and_then(Value::as_str)
        }
        let pull_request = summary.get("pullRequest").and_then(Value::as_object);
        let origin = summary.get("origin").and_then(Value::as_object);
        let title = redact_text(text(summary.get("title")), None);
        let reply = redact_text(
            text(summary.get("latestReply")),
            Some(MAX_SUMMARY_SNIPPET_LENGTH),
        );
        let pull_request_title = redact_text(
            text(pull_request.and_then(|pull_request| pull_request.get("title"))),
            None,
        );
        let origin_label = redact_text(text(origin.and_then(|origin| origin.get("label"))), None);
        let error = redact_text(
            text(summary.get("errorMessage")),
            Some(MAX_SUMMARY_SNIPPET_LENGTH),
        );
        let count =
            title.count + reply.count + pull_request_title.count + origin_label.count + error.count;

        let id = text(summary.get("id")).unwrap_or_default().to_owned();
        let field = |key: &str| summary.get(key).cloned().unwrap_or(Value::Null);
        let mut item = Map::new();
        item.insert("id".to_owned(), json!(id));
        if let Some(number) = summary.get("taskNumber") {
            item.insert("taskNumber".to_owned(), number.clone());
        }
        item.insert("title".to_owned(), json!(title.text));
        item.insert("recipe".to_owned(), field("recipe"));
        item.insert("state".to_owned(), field("state"));
        item.insert("isQueued".to_owned(), field("isQueued"));
        item.insert(
            "codeRepositoryId".to_owned(),
            match text(summary.get("codeRepositoryId")) {
                Some(repository) if !repository.is_empty() => json!(repository),
                _ => Value::Null,
            },
        );
        item.insert("turnCount".to_owned(), field("turnCount"));
        item.insert("createdAt".to_owned(), field("createdAt"));
        item.insert("lastActivityAt".to_owned(), field("lastActivityAt"));
        if !reply.text.is_empty() {
            item.insert("latestReply".to_owned(), json!(reply.text));
        }
        if !error.text.is_empty() {
            item.insert("errorMessage".to_owned(), json!(error.text));
        }
        if let Some(pull_request) = pull_request {
            let mut shown = Map::new();
            if let Some(number) = pull_request.get("number") {
                shown.insert("number".to_owned(), number.clone());
            }
            if !pull_request_title.text.is_empty() {
                shown.insert("title".to_owned(), json!(pull_request_title.text));
            }
            for key in ["url", "branch"] {
                if let Some(value) = text(pull_request.get(key)).filter(|value| !value.is_empty()) {
                    shown.insert(key.to_owned(), json!(value));
                }
            }
            shown.insert(
                "state".to_owned(),
                pull_request.get("state").cloned().unwrap_or(Value::Null),
            );
            if let Some(production) = pull_request
                .get("production")
                .filter(|production| !production.is_null())
            {
                shown.insert("production".to_owned(), production.clone());
            }
            item.insert("pullRequest".to_owned(), Value::Object(shown));
        }
        if let Some(changes) = summary.get("changes").filter(|changes| !changes.is_null()) {
            item.insert("changes".to_owned(), changes.clone());
        }
        if let Some(origin) = origin {
            let mut shown = Map::new();
            shown.insert(
                "type".to_owned(),
                origin.get("type").cloned().unwrap_or(Value::Null),
            );
            if let Some(record) = text(origin.get("recordId")).filter(|record| !record.is_empty()) {
                shown.insert("recordId".to_owned(), json!(record));
            }
            if !origin_label.text.is_empty() {
                shown.insert("label".to_owned(), json!(origin_label.text));
            }
            for key in ["url", "insightType"] {
                if let Some(value) = text(origin.get(key)).filter(|value| !value.is_empty()) {
                    shown.insert(key.to_owned(), json!(value));
                }
            }
            item.insert("origin".to_owned(), Value::Object(shown));
        }
        let sub_path = format!("code/task/{}", encode_uri_component(&id));
        if let Some(url) = dashboard_url(self.dashboard_base_url, project_id, &sub_path) {
            item.insert("url".to_owned(), json!(url));
        }
        (Value::Object(item), count)
    }

    /// `list_code_tasks`' answer for a page of tasks, linked to the repository's tasks or Code.
    fn code_task_page(&self, page: CodeTaskPage<'_>) -> Value {
        let returned = page.tasks.len();
        let sub_path = match page.repository_id {
            Some(id) => format!("code/repository/{}", encode_uri_component(&id.to_string())),
            None => "code".to_owned(),
        };
        let mut citation = Map::from_iter([(
            "label".to_owned(),
            json!(format!("Code Tasks ({returned} of {})", page.total)),
        )]);
        if let Some(url) = dashboard_url(self.dashboard_base_url, page.project_id, &sub_path) {
            citation.insert("url".to_owned(), json!(url));
        }
        json!({
            "success": true,
            "tool": LIST_CODE_TASKS_TOOL_NAME,
            "returnedCount": returned,
            "totalCount": page.total,
            "skip": page.skip,
            "limit": page.limit,
            "hasMore": page.skip + i64::try_from(returned).unwrap_or(i64::MAX) < page.total,
            "redactionCount": page.redaction_count,
            "tasks": page.tasks,
            "citation": citation,
        })
    }
}

// ============================================================================
// `list_auto_remediation_suggestions` (`handleListAutoRemediationSuggestions`)
// ============================================================================

/// `list_auto_remediation_suggestions`: lists the fixes OneUptime AI proposed, with their plans
/// and how they went.
pub const LIST_AUTO_REMEDIATION_SUGGESTIONS_TOOL_NAME: &str = "list_auto_remediation_suggestions";

/// The arguments `list_auto_remediation_suggestions` takes: its input schema's properties.
pub(super) const LIST_SUGGESTIONS_ARGUMENTS: [&str; 6] = [
    "incidentId",
    "alertId",
    "status",
    "verificationStatus",
    "limit",
    "skip",
];

/// `AutoRemediationSuggestionStatus` and `AutoRemediationVerificationStatus`, in Node's order.
pub(super) const SUGGESTION_STATUSES: [&str; 6] = [
    "Planning",
    "Suggested",
    "Approved",
    "AutoExecuted",
    "Dismissed",
    "NoneApplicable",
];
pub(super) const VERIFICATION_STATUSES: [&str; 4] = ["Pending", "Verified", "Failed", "Skipped"];

/// What a suggestion is read with (`handleListAutoRemediationSuggestions`' select).
const SUGGESTION_SELECT: [&str; 24] = [
    "_id",
    "status",
    "executionMode",
    "suggestionType",
    "verificationStatus",
    "verificationCompletedAt",
    "verificationNote",
    "incidentId",
    "alertId",
    "runbookId",
    "runbookNameSnapshot",
    "savedAsRunbookId",
    "ruleNameSnapshot",
    "kubernetesClusterId",
    "resourceType",
    "resourceId",
    "aiRunId",
    "runbookExecutionId",
    "rationaleMarkdown",
    "commandPlan",
    "mcpToolCallPlan",
    "approvedAt",
    "dismissedAt",
    "createdAt",
];

pub(super) fn list_suggestions_input_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "incidentId": { "type": "string", "description": "Incident UUID." },
            "alertId": { "type": "string", "description": "Alert UUID." },
            "status": { "type": "string", "enum": SUGGESTION_STATUSES },
            "verificationStatus": { "type": "string", "enum": VERIFICATION_STATUSES },
            "limit": {
                "type": "number",
                "minimum": 1,
                "maximum": MAX_LIST_LIMIT,
                "description": "Max results (default 20).",
            },
            "skip": {
                "type": "number",
                "minimum": 0,
                "maximum": MAX_LIST_SKIP,
                "description": "Pagination offset.",
            },
        },
        "additionalProperties": false,
    })
}

/// The answer for a subject the caller does not see: no suggestion, as Node answers it.
fn no_suggestions(skip: i64, limit: i64) -> Value {
    json!({
        "success": true,
        "tool": LIST_AUTO_REMEDIATION_SUGGESTIONS_TOOL_NAME,
        "returnedCount": 0,
        "totalCount": 0,
        "skip": skip,
        "limit": limit,
        "hasMore": false,
        "isTruncated": false,
        "redactionCount": 0,
        "suggestions": [],
        "citation": { "label": "Auto-Remediation Suggestions (0)" },
    })
}

impl ClosedLoopTools<'_> {
    /// Whether the caller sees the incident or alert `id` of their project: read as they read
    /// it, its privacy included (`IncidentService.findOneBy`/`AlertService.findOneBy` under
    /// their props).
    async fn sees_subject(
        &self,
        caller: &ToolCaller,
        table_name: &str,
        id: Uuid,
    ) -> Result<bool, McpToolFailure> {
        let table = find_table(table_name)
            .ok_or_else(|| redacted_refusal(500, "Closed-loop tool execution failed."))?;
        let query = Map::from_iter([
            ("_id".to_owned(), json!(id.to_string())),
            ("projectId".to_owned(), json!(caller.project_id)),
        ]);
        let select = Map::from_iter([("_id".to_owned(), json!(true))]);
        let found = self
            .service
            .find_by(
                table,
                query,
                Some(&select),
                None,
                0,
                1,
                &caller.props,
                false,
            )
            .await
            .map_err(|error| redacted_refusal(status_of(&error), &error.to_string()))?;
        Ok(!found.rows.is_empty())
    }

    /// `list_auto_remediation_suggestions` (`handleListAutoRemediationSuggestions`): the fixes
    /// OneUptime AI proposed, the latest first - as the caller may read them, the privacy of
    /// their incident or alert included (the service's own filters), and none whose AI run the
    /// caller may not read (`AIRunOutputReadFilter`).
    pub(super) async fn list_auto_remediation_suggestions(
        &self,
        ctx: &ToolExecutionContext,
        arguments: &Map<String, Value>,
    ) -> Result<Value, McpToolFailure> {
        assert_allowed_arguments(
            LIST_AUTO_REMEDIATION_SUGGESTIONS_TOOL_NAME,
            &LIST_SUGGESTIONS_ARGUMENTS,
            arguments,
        )?;
        let Some(auth) = self.auth else {
            return Err(McpToolFailure::from(not_run_message(
                LIST_AUTO_REMEDIATION_SUGGESTIONS_TOOL_NAME,
            )));
        };
        let caller = resolve_caller(auth, ctx, READ_FAMILY).await?;

        let incident_id = read_optional_uuid(arguments, "incidentId")?;
        let alert_id = read_optional_uuid(arguments, "alertId")?;
        let status = read_optional_enum(arguments, "status", &SUGGESTION_STATUSES)?;
        let verification =
            read_optional_enum(arguments, "verificationStatus", &VERIFICATION_STATUSES)?;
        let limit = read_bounded_int(
            arguments.get("limit"),
            DEFAULT_LIST_LIMIT,
            1,
            MAX_LIST_LIMIT,
        )?;
        let skip = read_bounded_int(arguments.get("skip"), 0, 0, MAX_LIST_SKIP)?;

        // The subject asked about, as the caller sees it: none for one they do not.
        for (table_name, id) in [("Incident", incident_id), ("Alert", alert_id)] {
            if let Some(id) = id {
                if !self.sees_subject(&caller, table_name, id).await? {
                    return Ok(no_suggestions(skip, limit));
                }
            }
        }

        let mut query = Map::from_iter([("projectId".to_owned(), json!(caller.project_id))]);
        for (column, value) in [
            ("incidentId", incident_id.map(|id| id.to_string())),
            ("alertId", alert_id.map(|id| id.to_string())),
            ("status", status.map(ToOwned::to_owned)),
            ("verificationStatus", verification.map(ToOwned::to_owned)),
        ] {
            if let Some(value) = value {
                query.insert(column.to_owned(), json!(value));
            }
        }
        // The service holds the read to the incidents and alerts the caller sees; the AI run
        // behind a suggestion is read only by whoever may read it
        // (`AIRunOutputReadFilter.applyToRunKey`).
        let reader = AiRunReader::of(&caller.props);
        let narrowing: Vec<ScopePredicate> = match reader.reads_every_run {
            true => Vec::new(),
            false => vec![ScopePredicate::AiRun(AiRunCondition::NamesReadableRun {
                column: "aiRunId".to_owned(),
                reader: reader.clone(),
            })],
        };
        let table = find_table("AutoRemediationSuggestion")
            .ok_or_else(|| redacted_refusal(500, "Closed-loop tool execution failed."))?;
        let mut find = FindBy::new(query.clone(), caller.props.clone());
        find.select = Some(
            SUGGESTION_SELECT
                .iter()
                .map(|column| ((*column).to_owned(), json!(true)))
                .collect(),
        );
        find.sort = Some(Map::from_iter([("createdAt".to_owned(), json!("DESC"))]));
        find.skip = u64::try_from(skip).unwrap_or(0);
        find.limit = u32::try_from(limit).unwrap_or(1);
        find.narrowed_by = narrowing.clone();
        let mut count = CountBy::new(query, caller.props.clone());
        count.narrowed_by = narrowing;
        let (found, counted) = futures::join!(
            self.service.find_with(table, find),
            self.service.count_with(table, count, None, false),
        );
        let failed = |error: DbError| redacted_refusal(status_of(&error), &error.to_string());
        let rows = found.map_err(failed)?.rows;
        let total = counted.map_err(failed)?.count;

        let mut redaction_count = 0;
        let mut is_truncated = false;
        let suggestions: Vec<Value> = rows
            .iter()
            .map(|row| {
                let text = |column: &str| row.get(column).and_then(Value::as_str);
                let id_of = |column: &str| {
                    row.get(column)
                        .and_then(ou_db_pg::relation_id::read)
                        .map_or(Value::Null, Value::String)
                };
                let or_null = |text: String| match text.is_empty() {
                    true => Value::Null,
                    false => json!(text),
                };
                let rationale =
                    redact_text(text("rationaleMarkdown"), Some(MAX_MARKDOWN_FIELD_LENGTH));
                let note = redact_text(text("verificationNote"), Some(MAX_SUMMARY_SNIPPET_LENGTH));
                let rule = redact_text(text("ruleNameSnapshot"), None);
                let runbook = redact_text(text("runbookNameSnapshot"), None);
                let (command_plan, command_count, command_cut) =
                    redact_optional_json(row.get("commandPlan"), MAX_PLAN_JSON_LENGTH);
                let (mcp_plan, mcp_count, mcp_cut) =
                    redact_optional_json(row.get("mcpToolCallPlan"), MAX_PLAN_JSON_LENGTH);
                redaction_count += rationale.count
                    + note.count
                    + rule.count
                    + runbook.count
                    + command_count
                    + mcp_count;
                is_truncated |= rationale.is_cut || note.is_cut || command_cut || mcp_cut;

                let id = ou_db_pg::relation_id::read(row.get("_id").unwrap_or(&Value::Null))
                    .unwrap_or_default();
                let incident = id_of("incidentId");
                let alert = id_of("alertId");
                let subject_path = match (incident.as_str(), alert.as_str()) {
                    (Some(incident), _) => {
                        Some(format!("incidents/{}", encode_uri_component(incident)))
                    }
                    (None, Some(alert)) => Some(format!("alerts/{}", encode_uri_component(alert))),
                    (None, None) => None,
                };
                let mut item = Map::from_iter([
                    ("id".to_owned(), json!(id)),
                    ("status".to_owned(), text_or_null(row, "status")),
                    (
                        "executionMode".to_owned(),
                        text_or_null(row, "executionMode"),
                    ),
                    (
                        "suggestionType".to_owned(),
                        text_or_null(row, "suggestionType"),
                    ),
                    (
                        "verificationStatus".to_owned(),
                        text_or_null(row, "verificationStatus"),
                    ),
                    (
                        "verificationCompletedAt".to_owned(),
                        iso_of(row, "verificationCompletedAt"),
                    ),
                ]);
                if !note.text.is_empty() {
                    item.insert("verificationNote".to_owned(), json!(note.text));
                }
                item.extend([
                    ("incidentId".to_owned(), incident),
                    ("alertId".to_owned(), alert),
                    ("runbookId".to_owned(), id_of("runbookId")),
                    ("runbookName".to_owned(), or_null(runbook.text)),
                    ("savedAsRunbookId".to_owned(), id_of("savedAsRunbookId")),
                    ("ruleName".to_owned(), or_null(rule.text)),
                    (
                        "kubernetesClusterId".to_owned(),
                        id_of("kubernetesClusterId"),
                    ),
                    ("resourceType".to_owned(), text_or_null(row, "resourceType")),
                    ("resourceId".to_owned(), id_of("resourceId")),
                    ("aiRunId".to_owned(), id_of("aiRunId")),
                    ("runbookExecutionId".to_owned(), id_of("runbookExecutionId")),
                ]);
                if !rationale.text.is_empty() {
                    item.insert("rationaleMarkdown".to_owned(), json!(rationale.text));
                }
                if let Some(plan) = command_plan {
                    item.insert("commandPlan".to_owned(), plan);
                }
                if let Some(plan) = mcp_plan {
                    item.insert("mcpToolCallPlan".to_owned(), plan);
                }
                item.extend([
                    ("approvedAt".to_owned(), iso_of(row, "approvedAt")),
                    ("dismissedAt".to_owned(), iso_of(row, "dismissedAt")),
                    ("createdAt".to_owned(), iso_of(row, "createdAt")),
                ]);
                if let Some(url) = subject_path.and_then(|path| {
                    dashboard_url(self.dashboard_base_url, &caller.project_id, &path)
                }) {
                    item.insert("url".to_owned(), json!(url));
                }
                Value::Object(item)
            })
            .collect();

        let returned = suggestions.len();
        let sub_path = match (incident_id, alert_id) {
            (Some(id), _) => format!("incidents/{}", encode_uri_component(&id.to_string())),
            (None, Some(id)) => format!("alerts/{}", encode_uri_component(&id.to_string())),
            (None, None) => "ai".to_owned(),
        };
        let mut citation = Map::from_iter([(
            "label".to_owned(),
            json!(format!(
                "Auto-Remediation Suggestions ({returned} of {total})"
            )),
        )]);
        if let Some(url) = dashboard_url(self.dashboard_base_url, &caller.project_id, &sub_path) {
            citation.insert("url".to_owned(), json!(url));
        }
        Ok(json!({
            "success": true,
            "tool": LIST_AUTO_REMEDIATION_SUGGESTIONS_TOOL_NAME,
            "returnedCount": returned,
            "totalCount": total,
            "skip": skip,
            "limit": limit,
            "hasMore": (skip as u64) + (returned as u64) < total,
            "isTruncated": is_truncated,
            "redactionCount": redaction_count,
            "suggestions": suggestions,
            "citation": citation,
        }))
    }
}

// ============================================================================
// `confirm_or_dismiss_insight` (`handleConfirmOrDismissInsight`)
// ============================================================================

/// `confirm_or_dismiss_insight`: records whether an insight was real.
pub const CONFIRM_OR_DISMISS_INSIGHT_TOOL_NAME: &str = "confirm_or_dismiss_insight";

/// The arguments `confirm_or_dismiss_insight` takes: its input schema's properties.
pub(super) const CONFIRM_OR_DISMISS_INSIGHT_ARGUMENTS: [&str; 2] = ["insightId", "verdict"];

/// What an insight read for a verdict says when the caller does not see it (`NotFoundException`).
pub(super) const INSIGHT_NOT_FOUND: &str =
    "AI Insight not found (or you do not have access to it).";

pub(super) fn confirm_or_dismiss_insight_input_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "insightId": { "type": "string", "description": "AIInsight UUID." },
            "verdict": { "type": "string", "enum": INSIGHT_VERDICTS },
        },
        "required": ["insightId", "verdict"],
        "additionalProperties": false,
    })
}

/// `readRequiredUuid`: a UUID the tool cannot run without.
pub(super) fn read_required_uuid(
    arguments: &Map<String, Value>,
    key: &str,
) -> Result<Uuid, McpToolFailure> {
    read_optional_uuid(arguments, key)?.ok_or_else(|| refusal(400, format!("'{key}' is required.")))
}

impl ClosedLoopTools<'_> {
    /// `confirm_or_dismiss_insight` (`handleConfirmOrDismissInsight`): the caller's verdict on
    /// an insight they may read - its AI runs included (`AIRunOutputReadFilter`) - recorded as
    /// `AIInsightService.applyHumanVerdict` records it: Dismissed closes the insight, Confirmed
    /// reopens one that was dismissed.
    pub(super) async fn confirm_or_dismiss_insight(
        &self,
        ctx: &ToolExecutionContext,
        arguments: &Map<String, Value>,
    ) -> Result<Value, McpToolFailure> {
        assert_allowed_arguments(
            CONFIRM_OR_DISMISS_INSIGHT_TOOL_NAME,
            &CONFIRM_OR_DISMISS_INSIGHT_ARGUMENTS,
            arguments,
        )?;
        let Some(auth) = self.auth else {
            return Err(McpToolFailure::from(not_run_message(
                CONFIRM_OR_DISMISS_INSIGHT_TOOL_NAME,
            )));
        };
        let caller = resolve_caller(auth, ctx, FAMILY).await?;
        // `ServerProducts.assertProductIsOn(ProductKey.AIInsights)`.
        if let Some(products) = self.products {
            if let Some(off) = products.first_off(&[ProductKey::AIInsights]).await {
                return Err(refusal(403, product_off_message(off)));
            }
        }
        let insight_id = read_required_uuid(arguments, "insightId")?;
        let verdict =
            read_optional_enum(arguments, "verdict", &INSIGHT_VERDICTS)?.ok_or_else(|| {
                refusal(
                    400,
                    "verdict is required and must be \"Confirmed\" or \"Dismissed\".",
                )
            })?;

        // The insight as the caller reads it, in their project, and only if they may read the
        // AI runs that triaged and fixed it.
        if !self.sees_insight(&caller, insight_id).await? {
            return Err(refusal(404, INSIGHT_NOT_FOUND));
        }

        // `AIInsightService.applyHumanVerdict`, as the insights' own store applies it.
        let pool = self
            .service
            .primary_pool()
            .ok_or_else(|| redacted_refusal(500, "Closed-loop tool execution failed."))?;
        let store = PgAiPipelinesStore::new(pool.clone());
        let updated = store
            .apply_insight_action(
                &insight_id.to_string(),
                AiInsightAction::Verdict {
                    verdict: verdict.to_owned(),
                    user_id: caller.props.user_id.clone(),
                },
            )
            .await
            .map_err(|error| redacted_refusal(status_of(&error), &error.to_string()))?
            .ok_or_else(|| refusal(404, INSIGHT_NOT_FOUND))?;

        let id = insight_id.to_string();
        let mut citation = Map::from_iter([(
            "label".to_owned(),
            json!(format!("AI Insight {verdict}: {id}")),
        )]);
        let sub_path = format!("ai/insights/{}", encode_uri_component(&id));
        if let Some(url) = dashboard_url(self.dashboard_base_url, &caller.project_id, &sub_path) {
            citation.insert("url".to_owned(), json!(url));
        }
        Ok(json!({
            "success": true,
            "tool": CONFIRM_OR_DISMISS_INSIGHT_TOOL_NAME,
            "insightId": id,
            "verdict": verdict,
            "status": updated.status,
            "citation": citation,
        }))
    }
}

// ============================================================================
// get_ai_outcomes (`handleGetAiOutcomes`)
// ============================================================================

/// `get_ai_outcomes`.
pub const GET_AI_OUTCOMES_TOOL_NAME: &str = "get_ai_outcomes";

/// The arguments `get_ai_outcomes` takes (`additionalProperties: false`).
pub(super) const GET_AI_OUTCOMES_ARGUMENTS: [&str; 4] = ["part", "outcome", "limit", "skip"];

/// `AI_OUTCOMES_PARTS`.
pub(super) const AI_OUTCOMES_PARTS: [&str; 9] = [
    "pages",
    "remediationFixes",
    "pullRequestFixes",
    "rootCauses",
    "dataSecurityAnalyses",
    "dataSecurityChanges",
    "dataSecurityProposals",
    "issueVerdicts",
    "leaks",
];

/// The outcomes of each part, by the key its count has in the part's counts
/// (`AI_OUTCOMES_PART_OUTCOMES`).
pub(super) const AI_OUTCOMES_PART_OUTCOMES: [(&str, &[&str]); 9] = [
    (
        "pages",
        &[
            "resolvedByAi",
            "recoveredOnItsOwn",
            "handledByPerson",
            "handedOff",
            "holdTimeRanOut",
            "pageNowPressed",
            "holding",
        ],
    ),
    (
        "remediationFixes",
        &["verified", "failed", "pending", "skipped"],
    ),
    (
        "pullRequestFixes",
        &[
            "verified",
            "regressed",
            "watching",
            "awaitingDeploy",
            "unverifiable",
        ],
    ),
    ("rootCauses", &["confirmed", "partial", "wrong"]),
    ("dataSecurityAnalyses", &["analyzed"]),
    (
        "dataSecurityChanges",
        &["proven", "waiting", "undone", "failed"],
    ),
    ("dataSecurityProposals", &["approved", "dismissed"]),
    (
        "issueVerdicts",
        &["agreed", "disagreed", "waiting", "cannotTell"],
    ),
    ("leaks", &["fixed", "open", "foundAfter"]),
];

/// `isAiOutcomesPartOutcome`.
pub(super) fn is_part_outcome(part: &str, outcome: &str) -> bool {
    AI_OUTCOMES_PART_OUTCOMES
        .iter()
        .any(|(name, outcomes)| *name == part && outcomes.contains(&outcome))
}

pub(super) fn get_ai_outcomes_input_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "part": {
                "type": "string",
                "enum": AI_OUTCOMES_PARTS,
                "description": "Drill-down category.",
            },
            "outcome": { "type": "string", "description": "Outcome key within part." },
            "limit": {
                "type": "number",
                "minimum": 1,
                "maximum": MAX_LIST_LIMIT,
                "description": "Max drill-down records.",
            },
            "skip": {
                "type": "number",
                "minimum": 0,
                "maximum": MAX_LIST_SKIP,
                "description": "Pagination offset.",
            },
        },
        "additionalProperties": false,
    })
}

/// A record of AI Results with its text redacted, as Node's tool redacted it: the finding, the
/// incident's or alert's title, the pull request's title, the runbook, the proposal and the
/// Data Security issue's title. Adds what it redacted to `redaction_count`.
pub(super) fn redacted_record(record: &Value, redaction_count: &mut usize) -> Value {
    let Some(fields) = record.as_object() else {
        return record.clone();
    };
    let mut fields = fields.clone();
    let mut redact = |text: Option<&Value>| -> Option<Value> {
        let text = text
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())?;
        let pass = redact_text(Some(text), None);
        *redaction_count += pass.count;
        Some(json!(pass.text))
    };
    for key in [
        "summary",
        "pullRequestTitle",
        "runbookName",
        "proposalTitle",
    ] {
        if let Some(text) = redact(fields.get(key)) {
            fields.insert(key.to_owned(), text);
        }
    }
    for key in ["subject", "dataSecurityIssue"] {
        let Some(Value::Object(nested)) = fields.get(key) else {
            continue;
        };
        let mut nested = nested.clone();
        if let Some(title) = redact(nested.get("title")) {
            nested.insert("title".to_owned(), title);
        }
        fields.insert(key.to_owned(), Value::Object(nested));
    }
    Value::Object(fields)
}

impl ClosedLoopTools<'_> {
    /// `get_ai_outcomes` (`handleGetAiOutcomes`): AI Results' twelve weeks of numbers, or the
    /// records one of them counts - read as the caller in their project
    /// (`resolveClosedLoopContext` in read mode), each part as they may read it, through the
    /// readers the AI Results page's routes call.
    pub(super) async fn get_ai_outcomes(
        &self,
        ctx: &ToolExecutionContext,
        arguments: &Map<String, Value>,
    ) -> Result<Value, McpToolFailure> {
        assert_allowed_arguments(
            GET_AI_OUTCOMES_TOOL_NAME,
            &GET_AI_OUTCOMES_ARGUMENTS,
            arguments,
        )?;
        let (Some(auth), Some(readers)) = (self.auth, self.ai_outcomes) else {
            return Err(McpToolFailure::from(not_run_message(
                GET_AI_OUTCOMES_TOOL_NAME,
            )));
        };
        let caller = resolve_caller(auth, ctx, READ_FAMILY).await?;
        let part = read_optional_enum(arguments, "part", &AI_OUTCOMES_PARTS)?;
        let outcome = read_optional_string(arguments, "outcome")?;
        let citation_url = dashboard_url(self.dashboard_base_url, &caller.project_id, "ai/results");
        let failed = |error: AiOutcomesReadError| redacted_refusal(error.status, &error.message);

        if part.is_some() || outcome.is_some() {
            let (Some(part), Some(outcome)) = (part, outcome) else {
                return Err(refusal(
                    400,
                    "Pass both 'part' and 'outcome' to drill into AI outcome records, or omit both for the 12-week summary.",
                ));
            };
            if !is_part_outcome(part, &outcome) {
                return Err(refusal(
                    400,
                    format!("Invalid outcome '{outcome}' for part '{part}'."),
                ));
            }
            let limit = read_bounded_int(
                arguments.get("limit"),
                DEFAULT_LIST_LIMIT,
                1,
                MAX_LIST_LIMIT,
            )?;
            let skip = read_bounded_int(arguments.get("skip"), 0, 0, MAX_LIST_SKIP)?;
            let ask = AiOutcomeRecordsAsk {
                part: part.to_owned(),
                outcome,
                skip: usize::try_from(skip).unwrap_or(0),
                page_size: usize::try_from(limit).unwrap_or(1),
            };
            let read = readers
                .records(&caller.props, &caller.project_id, &ask)
                .await
                .map_err(failed)?;
            let mut redaction_count = 0;
            let records: Vec<Value> = read["records"]
                .as_array()
                .map(|records| {
                    records
                        .iter()
                        .map(|record| redacted_record(record, &mut redaction_count))
                        .collect()
                })
                .unwrap_or_default();
            let total = read["total"].as_u64().unwrap_or(0);
            let mut citation = Map::from_iter([(
                "label".to_owned(),
                json!(format!("AI Outcomes: {part}/{} ({total})", ask.outcome)),
            )]);
            if let Some(url) = citation_url {
                citation.insert("url".to_owned(), json!(url));
            }
            return Ok(json!({
                "success": true,
                "tool": GET_AI_OUTCOMES_TOOL_NAME,
                "part": read["part"],
                "outcome": read["outcome"],
                "returnedCount": records.len(),
                "totalCount": total,
                "nextSkip": read["nextSkip"],
                "redactionCount": redaction_count,
                "records": records,
                "citation": citation,
            }));
        }

        let outcomes = readers
            .outcomes(&caller.props, &caller.project_id)
            .await
            .map_err(failed)?;
        let mut citation =
            Map::from_iter([("label".to_owned(), json!("AI Outcomes (12-week summary)"))]);
        if let Some(url) = citation_url {
            citation.insert("url".to_owned(), json!(url));
        }
        Ok(json!({
            "success": true,
            "tool": GET_AI_OUTCOMES_TOOL_NAME,
            "redactionCount": 0,
            "outcomes": outcomes,
            "citation": citation,
        }))
    }
}
