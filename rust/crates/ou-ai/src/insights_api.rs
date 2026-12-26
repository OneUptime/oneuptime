//! AI Insights and AI connection routes served beside the AI pipelines
//! ([`crate::pipelines::build_app_pipelines_router`]), answered as Node's answer them:
//!
//! - `POST /ai-insight/highlights` (`AIInsightAPI`, `InsightHighlights`): what the AI Insights
//!   inbox leads with - the open finding to look at first, the service behind the most open
//!   findings, and what is new this week - read under the caller's own permissions.
//! - `POST /ai-insight/deploy-regression-revert` (`AIInsightAPI`, `DeployRegressionResponder`):
//!   human-triggered one-click Git revert pull request creation for a `DeployRegression` insight,
//!   enforcing user read access on the insight, repository read/edit access, `CodeTaskGate`,
//!   hidden-task privacy, and idempotent dedupe.
//! - `POST /llm-observability-connection/test` (`LlmObservabilityConnectionAPI`): a test of an
//!   OpenAI or Anthropic organization's admin key, an Azure subscription's app registration, a
//!   Google Cloud project's service account, an AWS access key or a Cursor team's Admin API key
//!   reads its last days of usage, and one of a Claude Enterprise compliance access key or a
//!   Microsoft 365 tenant's app registration counts its last days of conversations
//!   ([`crate::llm_connections`]).
//! - `POST /llm-observability-connection/{id}/read-now`: a read of the connection is queued now
//!   ([`crate::llm_connections::read`]), after the caller is checked as Node checks them.
//!
//! Both refuse while LLM Observability is switched off on the server
//! (`ServerProductRoutes.refuseWhileOff(ProductKey.Llm)`).
//!
//! [`find_accessible_insight`] is the access check every insight action shares
//! (`AIInsightAPI.findAccessibleInsight`).

use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::Json;
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{InteractionProps, UserType};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::daily_limits::to_iso_string;
use crate::investigation_report::analysis_of;
use crate::llm_connections::test_results::{from_error, TestFailure};
use crate::llm_connections::{
    merge_secrets, test_connection, validate_settings, Settings, TestedProvider,
};
use crate::pipelines::{
    authenticate_user, authorize_resource_project, holds_any_permission, opt_str,
    require_authorized_project_id, AiState, PipelineAccess,
};
use crate::provider_test::READ_ONLY_CREDENTIAL_MESSAGE;
use crate::store::{AiInsightHighlightRow, AiInsightRecord};
use crate::AiError;

/// The most open insights the highlights read (`AI_INSIGHT_HIGHLIGHTS_SCAN_LIMIT`).
pub const AI_INSIGHT_HIGHLIGHTS_SCAN_LIMIT: u32 = 500;

/// How recent a first sighting is "new" (`AI_INSIGHT_HIGHLIGHTS_NEW_WINDOW_IN_DAYS`).
pub const AI_INSIGHT_HIGHLIGHTS_NEW_WINDOW_IN_DAYS: i64 = 7;

/// The fewest open findings a service is named for (`AI_INSIGHT_HIGHLIGHTS_SERVICE_MIN`).
pub const AI_INSIGHT_HIGHLIGHTS_SERVICE_MIN: usize = 2;

/// An insight that does not exist or is not the caller's
/// (`AiRunRefusalCode.InsightNotFoundOrNoAccess`).
pub const INSIGHT_NOT_FOUND_OR_NO_ACCESS_MESSAGE: &str =
    "AI insight not found (or you do not have access to it).";

/// Resolving a Resolved insight (`AiRunRefusalCode.InsightAlreadyResolved`).
pub const INSIGHT_ALREADY_RESOLVED_MESSAGE: &str =
    "This AI insight is already resolved and cannot be resolved again.";

/// Resolving a Dismissed insight (`AiRunRefusalCode.InsightAlreadyDismissed`).
pub const INSIGHT_ALREADY_DISMISSED_MESSAGE: &str =
    "This AI insight is already dismissed and cannot be resolved again.";

/// A verdict other than the two the inbox records.
pub const INVALID_VERDICT_MESSAGE: &str = "verdict must be \"Confirmed\" or \"Dismissed\".";

/// Who may test and read AI connections (`LlmObservabilityConnectionAPI.assertCanOperate`).
pub const LLM_CONNECTION_OPERATE_FORBIDDEN_MESSAGE: &str =
    "Project Owners, Project Admins and LLM Observability Admins can test and read AI connections.";

/// A read-now for something that is not a connection id.
pub const LLM_CONNECTION_INVALID_ID_MESSAGE: &str = "A valid connection ID is required.";

/// A test of no provider OneUptime connects to (`getDefinitionOrThrow`).
pub const LLM_CONNECTION_PROVIDER_REFUSED_MESSAGE: &str =
    "Provider must be one of the AI providers and AI tools OneUptime can connect to.";

/// A read-now of a connection that is turned off (`LlmObservabilityConnectionAPI`).
pub const LLM_CONNECTION_TURNED_OFF_MESSAGE: &str =
    "This connection is turned off. Turn it on to read it.";

/// A request made by someone other than a signed-in user (`CommonAPI.assertAuthenticatedUser`).
const NOT_A_USER_MESSAGE: &str = "A logged-in user session is required.";

/// A request for a project's data from outside it (`CommonAPI.assertAuthenticatedProjectMember`).
const NOT_A_PROJECT_MEMBER_MESSAGE: &str = "You are not authorized to access this project's data.";

/// The permissions that may test and read AI connections: the model's update permissions.
const LLM_CONNECTION_OPERATE_PERMISSIONS: &[&str] =
    &["ProjectOwner", "ProjectAdmin", "LlmObservabilityAdmin"];

/// The title an AI connection's provider goes by (`LlmConnectionCatalog`).
pub fn llm_connection_provider_title(provider: &str) -> Option<&'static str> {
    Some(match provider.trim().to_ascii_lowercase().as_str() {
        "openai" => "OpenAI",
        "anthropic" => "Anthropic",
        "azure-openai" => "Azure OpenAI and Microsoft Foundry",
        "aws-bedrock" => "Amazon Bedrock",
        "google-vertex-ai" => "Google Vertex AI",
        "cursor" => "Cursor",
        "claude-enterprise" => "Claude Enterprise",
        "microsoft-365-copilot" => "Microsoft 365 Copilot",
        _ => return None,
    })
}

// ============================================================================
// Insight access
// ============================================================================

/// `AIInsightAPI.findAccessibleInsight`: the insight a request names, when the caller may act
/// on it. An insight that does not exist and one in another project are refused alike (`400`,
/// [`INSIGHT_NOT_FOUND_OR_NO_ACCESS_MESSAGE`]) so the route never says whether an id exists
/// elsewhere; a caller without the project's AI write access is refused as the pipelines refuse
/// one.
pub(crate) async fn find_accessible_insight(
    state: &AiState,
    caller: Option<&InteractionProps>,
    body: &Map<String, Value>,
) -> Result<AiInsightRecord, AiError> {
    let insight_id = opt_str(body, "insightId")
        .ok_or_else(|| AiError::BadData("insightId is required".to_string()))?;
    let not_found = || AiError::BadData(INSIGHT_NOT_FOUND_OR_NO_ACCESS_MESSAGE.to_string());
    let insight = if Uuid::parse_str(insight_id).is_ok() || caller.is_none() {
        state.pipeline_store.get_insight(insight_id).await?
    } else {
        None
    };
    let access = crate::pipelines::member_or(state, caller, PipelineAccess::Write);
    let Some(insight) = insight else {
        if caller.is_some() {
            require_authorized_project_id(body, caller, access)?;
        }
        return Err(not_found());
    };
    if let Some(props) = caller {
        let caller_project = opt_str(body, "projectId")
            .map(ToString::to_string)
            .or_else(|| props.normalized_tenant_id());
        if caller_project.is_some_and(|project| !project.eq_ignore_ascii_case(&insight.project_id))
        {
            return Err(not_found());
        }
    }
    authorize_resource_project(Some(body), caller, &insight.project_id, access)?;
    // Under the person's own permissions, as Node's `findAccessibleInsight` reads it
    // (`AIInsightService.findOneById` with their props): labels and blocks hold.
    if let Some(viewer) = crate::viewer::Viewer::of(state, caller, &insight.project_id) {
        let id = Uuid::parse_str(&insight.id).map_err(|_| not_found())?;
        if !viewer.reads("AIInsight", id).await? {
            return Err(not_found());
        }
    }
    Ok(insight)
}

// ============================================================================
// Highlights
// ============================================================================

/// `POST /ai-insight/highlights` (`AIInsightAPI`): what the AI Insights inbox leads with, from
/// the open findings the caller may read. Body: `{}`. Response: `AIInsightHighlights`.
pub(crate) async fn ai_insight_highlights(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    body: Option<Json<Map<String, Value>>>,
) -> Result<Json<Value>, AiError> {
    let body = body.map(|Json(body)| body).unwrap_or_default();
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    if caller.as_ref().is_some_and(|props| props.user_id.is_none()) {
        return Err(AiError::Forbidden(NOT_A_USER_MESSAGE.to_string()));
    }
    let project_id = require_authorized_project_id(&body, caller.as_ref(), PipelineAccess::Read)?;
    let rows = state
        .pipeline_store
        .list_open_insights(
            &project_id,
            caller.as_ref(),
            AI_INSIGHT_HIGHLIGHTS_SCAN_LIMIT,
        )
        .await?;
    let is_partial = rows.len() >= AI_INSIGHT_HIGHLIGHTS_SCAN_LIMIT as usize;
    Ok(Json(build_insight_highlights(
        Utc::now(),
        &rows,
        is_partial,
    )))
}

/// High before Medium before Low; a severity a newer server added, last.
fn severity_rank(severity: &str) -> u8 {
    match severity {
        "High" => 0,
        "Medium" => 1,
        "Low" => 2,
        _ => 3,
    }
}

fn time_of(at: Option<DateTime<Utc>>) -> i64 {
    at.map_or(0, |at| at.timestamp_millis())
}

/// `InsightHighlightsBuilder.rankRows` (no row carries an impact score: the highlights never
/// read one): the most severe first, then the most recently seen, then the one seen most often.
fn rank_order(a: &AiInsightHighlightRow, b: &AiInsightHighlightRow) -> Ordering {
    severity_rank(&a.severity)
        .cmp(&severity_rank(&b.severity))
        .then_with(|| time_of(b.last_seen_at).cmp(&time_of(a.last_seen_at)))
        .then_with(|| {
            b.occurrence_count
                .unwrap_or(0)
                .cmp(&a.occurrence_count.unwrap_or(0))
        })
        .then_with(|| a.id.cmp(&b.id))
}

/// `InsightHighlightsBuilder.toFinding`: a finding as the highlights name it.
fn to_finding(row: &AiInsightHighlightRow) -> Value {
    let mut finding = Map::new();
    finding.insert("id".to_string(), json!(row.id));
    finding.insert("title".to_string(), json!(row.title));
    finding.insert("insightType".to_string(), json!(row.insight_type));
    finding.insert("severity".to_string(), json!(row.severity));
    if let Some(name) = row.service_name.as_deref().filter(|name| !name.is_empty()) {
        finding.insert("serviceName".to_string(), json!(name));
    }
    if let Some(count) = row.occurrence_count {
        finding.insert("occurrenceCount".to_string(), json!(count));
    }
    if let Some(at) = row.first_seen_at {
        finding.insert("firstSeenAt".to_string(), json!(to_iso_string(at)));
    }
    if let Some(at) = row.last_seen_at {
        finding.insert("lastSeenAt".to_string(), json!(to_iso_string(at)));
    }
    if let Some(summary) = row
        .triage_summary_markdown
        .as_deref()
        .and_then(report_summary)
    {
        finding.insert("triageSummary".to_string(), json!(summary));
    }
    Value::Object(finding)
}

/// `InsightHighlightsBuilder.getTopService`: the service behind the most open findings - at
/// least [`AI_INSIGHT_HIGHLIGHTS_SERVICE_MIN`] of them, more than any other service, and not
/// every open finding there is (that would only say the project has one service).
fn top_service(rows: &[AiInsightHighlightRow]) -> Option<Value> {
    struct Service {
        id: Option<String>,
        name: String,
        count: usize,
    }
    let mut order: Vec<String> = Vec::new();
    let mut services: HashMap<String, Service> = HashMap::new();
    for row in rows {
        let name = row.service_name.as_deref().unwrap_or("").trim();
        if name.is_empty() {
            continue;
        }
        let key = row
            .telemetry_service_id
            .clone()
            .unwrap_or_else(|| format!("name:{}", name.to_lowercase()));
        let service = services.entry(key.clone()).or_insert_with(|| {
            order.push(key);
            Service {
                id: row.telemetry_service_id.clone(),
                name: name.to_string(),
                count: 0,
            }
        });
        service.count += 1;
    }
    let mut ranked: Vec<&Service> = order.iter().filter_map(|key| services.get(key)).collect();
    ranked.sort_by(|a, b| {
        b.count.cmp(&a.count).then_with(|| {
            a.name
                .to_lowercase()
                .cmp(&b.name.to_lowercase())
                .then_with(|| a.name.cmp(&b.name))
        })
    });
    let top = ranked.first()?;
    if top.count < AI_INSIGHT_HIGHLIGHTS_SERVICE_MIN
        || ranked
            .get(1)
            .is_some_and(|second| second.count >= top.count)
        || top.count >= rows.len()
    {
        return None;
    }
    let mut service = Map::new();
    if let Some(id) = &top.id {
        service.insert("id".to_string(), json!(id));
    }
    service.insert("name".to_string(), json!(top.name));
    service.insert("count".to_string(), json!(top.count));
    Some(Value::Object(service))
}

/// `InsightHighlightsBuilder.build`: the highlights of the open findings read (`rows`), as of
/// `now`. `is_partial` says the read stopped at [`AI_INSIGHT_HIGHLIGHTS_SCAN_LIMIT`].
pub fn build_insight_highlights(
    now: DateTime<Utc>,
    rows: &[AiInsightHighlightRow],
    is_partial: bool,
) -> Value {
    let new_since =
        (now - Duration::days(AI_INSIGHT_HIGHLIGHTS_NEW_WINDOW_IN_DAYS)).timestamp_millis();
    let mut new_rows: Vec<&AiInsightHighlightRow> = rows
        .iter()
        .filter(|row| time_of(row.first_seen_at) >= new_since)
        .collect();
    new_rows.sort_by(|a, b| {
        time_of(b.first_seen_at)
            .cmp(&time_of(a.first_seen_at))
            .then_with(|| a.id.cmp(&b.id))
    });
    let top = rows.iter().min_by(|a, b| rank_order(a, b));
    // The newest is said only when it is not the finding already named first.
    let newest = new_rows
        .iter()
        .find(|row| top.is_none_or(|top| top.id != row.id));

    let mut highlights = Map::new();
    highlights.insert("openCount".to_string(), json!(rows.len()));
    if let Some(top) = top {
        highlights.insert("topFinding".to_string(), to_finding(top));
    }
    if let Some(service) = top_service(rows) {
        highlights.insert("topService".to_string(), service);
    }
    highlights.insert("newCount".to_string(), json!(new_rows.len()));
    if let Some(newest) = newest {
        highlights.insert("newest".to_string(), to_finding(newest));
    }
    highlights.insert("isPartial".to_string(), json!(is_partial));
    Value::Object(highlights)
}

// ============================================================================
// A triage report, as one or two plain sentences
// ============================================================================

/// The fewest characters a summary may read (`MIN_TLDR_CHARS`).
const MIN_SUMMARY_CHARS: usize = 20;

/// The most characters a summary may hold (`MAX_TLDR_CHARS`).
const MAX_SUMMARY_CHARS: usize = 320;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReportSection {
    Summary,
    RootCause,
    Other,
}

/// The report section a label names (`KNOWN_LABELS`), English labels only.
fn section_of_label(label: &str) -> Option<ReportSection> {
    let mut normalized = label
        .trim()
        .trim_end_matches([':', '\u{FF1A}'])
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    // "Most likely root cause (medium confidence)" -> "most likely root cause".
    if let Some(open) = normalized.find(" (") {
        if normalized.ends_with(')') {
            normalized.truncate(open);
        }
    }
    Some(match normalized.as_str() {
        "summary" | "tl;dr" | "tl; dr" | "tldr" => ReportSection::Summary,
        "most likely root cause"
        | "likely root cause"
        | "probable root cause"
        | "root cause"
        | "root cause hypothesis" => ReportSection::RootCause,
        "impact"
        | "customer impact"
        | "user impact"
        | "business impact"
        | "impact assessment"
        | "impact and scope"
        | "scope of impact"
        | "blast radius"
        | "who is affected"
        | "what is affected"
        | "evidence"
        | "key evidence"
        | "supporting evidence"
        | "key findings"
        | "findings"
        | "ruled out"
        | "what was ruled out"
        | "other causes ruled out"
        | "causes ruled out"
        | "other causes checked"
        | "alternatives ruled out"
        | "hypotheses ruled out"
        | "suggested next steps"
        | "next steps"
        | "recommended next steps"
        | "recommended actions"
        | "recommendations"
        | "evidence checked" => ReportSection::Other,
        _ => return None,
    })
}

/// A line that opens a report section: a heading (`## Summary`), a bold label
/// (`**Summary:** text`) or a plain label (`Summary: text`). Returns the section and what
/// follows the label on the same line.
fn section_label_line(line: &str) -> Option<(ReportSection, String)> {
    let trimmed = line.trim();
    if trimmed.starts_with('#') {
        let text = trimmed.trim_start_matches('#').trim().trim_end_matches('#');
        let text = text.trim().trim_matches(|c| c == '*' || c == '_');
        return section_of_label(text).map(|section| (section, String::new()));
    }
    for marker in ["**", "__"] {
        if let Some(rest) = trimmed.strip_prefix(marker) {
            let end = rest.find(marker)?;
            let label = &rest[..end];
            let mut after = rest[end + marker.len()..].trim_start();
            // "**Most likely root cause** (medium confidence) — body": the confidence is
            // part of the label line, not of the body.
            if after.starts_with('(') {
                if let Some(close) = after.find(')') {
                    after = after[close + 1..].trim_start();
                }
            }
            let after = after
                .strip_prefix([':', '\u{FF1A}', '-', '\u{2013}', '\u{2014}'])
                .unwrap_or(after)
                .trim();
            return section_of_label(label).map(|section| (section, after.to_string()));
        }
    }
    let (label, after) = trimmed.split_once([':', '\u{FF1A}'])?;
    if label.chars().count() > 40 {
        return None;
    }
    section_of_label(label).map(|section| (section, after.trim().to_string()))
}

/// Extracts the "Most likely root cause" section of an investigation markdown report, if present
/// (`parseInvestigationReport(markdown).rootCause`).
pub fn extract_root_cause_section(markdown: &str) -> Option<String> {
    if markdown.trim().is_empty() {
        return None;
    }
    let (sections, _) = report_sections(markdown);
    first_section(&sections, ReportSection::RootCause)
}

/// `InvestigationReportSummary.fromReport`: a triage report's own summary as plain text - its
/// Summary section, else its root cause section, else (for a report with neither) its body -
/// with citation markers dropped, flattened and capped like a TL;DR. `None` when nothing usable
/// is left.
pub fn report_summary(markdown: &str) -> Option<String> {
    if markdown.trim().is_empty() {
        return None;
    }
    let (sections, body) = report_sections(markdown);
    let section = match first_section(&sections, ReportSection::Summary)
        .or_else(|| first_section(&sections, ReportSection::RootCause))
    {
        Some(section) => section,
        None if sections.is_empty() => body,
        None => return None,
    };
    flatten_summary(&without_citations(&section))
}

/// The Summary section of a report as it is written (`parseInvestigationReport(...).summary`),
/// when it has one.
pub(crate) fn summary_section(markdown: &str) -> Option<String> {
    first_section(&report_sections(markdown).0, ReportSection::Summary)
}

/// The first section of a kind that says something.
fn first_section(sections: &[(ReportSection, String)], wanted: ReportSection) -> Option<String> {
    sections
        .iter()
        .filter(|(section, _)| *section == wanted)
        .map(|(_, text)| text.trim().to_string())
        .find(|text| !text.is_empty())
}

/// A report's sections in order, and the text before the first, as the model wrote them.
fn report_sections(markdown: &str) -> (Vec<(ReportSection, String)>, String) {
    let mut sections: Vec<(ReportSection, Vec<String>)> = Vec::new();
    let mut body: Vec<String> = Vec::new();
    let markdown = markdown.replace("\r\n", "\n").replace('\r', "\n");
    for line in analysis_of(&markdown).lines() {
        if let Some((section, after)) = section_label_line(line) {
            let mut lines = Vec::new();
            if !after.is_empty() {
                lines.push(after);
            }
            sections.push((section, lines));
            continue;
        }
        if let Some((_, lines)) = sections.last_mut() {
            lines.push(line.to_string());
        } else {
            body.push(line.to_string());
        }
    }
    let sections = sections
        .into_iter()
        .map(|(section, lines)| (section, lines.join("\n")))
        .collect();
    (sections, body.join("\n"))
}

/// Drops citation markers (`[C3]`) and the space a dropped one leaves before punctuation.
fn without_citations(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let chars: Vec<char> = text.chars().collect();
    let mut index = 0;
    while index < chars.len() {
        if chars[index] == '[' && chars.get(index + 1) == Some(&'C') {
            let digits = chars[index + 2..]
                .iter()
                .take_while(|c| c.is_ascii_digit())
                .count();
            if (1..=3).contains(&digits) && chars.get(index + 2 + digits) == Some(&']') {
                index += digits + 3;
                continue;
            }
        }
        out.push(chars[index]);
        index += 1;
    }
    // "dry [C1]." leaves "dry ." behind.
    let mut cleaned = String::with_capacity(out.len());
    let mut pending_spaces = String::new();
    for c in out.chars() {
        if c == ' ' || c == '\t' {
            pending_spaces.push(c);
            continue;
        }
        if !".,;:!?。，、；：！？".contains(c) {
            cleaned.push_str(&pending_spaces);
        }
        pending_spaces.clear();
        cleaned.push(c);
    }
    cleaned.push_str(&pending_spaces);
    cleaned
}

/// `InvestigationTldr.sanitizeTldr`, for English reports: Markdown flattened to plain text
/// (headings, quote and list markers, links, emphasis, code marks), white space collapsed, a
/// leading "Summary:" / "TL;DR:" label removed; `None` under [`MIN_SUMMARY_CHARS`]; cut on a
/// word boundary with an ellipsis past [`MAX_SUMMARY_CHARS`].
pub(crate) fn flatten_summary(text: &str) -> Option<String> {
    let mut lines: Vec<String> = Vec::new();
    for line in text.lines() {
        let mut line = line.trim().to_string();
        loop {
            let before = line.clone();
            let stripped = line.trim_start_matches('#').trim_start();
            let stripped = stripped
                .strip_prefix("> ")
                .or_else(|| stripped.strip_prefix("- "))
                .or_else(|| stripped.strip_prefix("+ "))
                .or_else(|| stripped.strip_prefix("* "))
                .unwrap_or(stripped);
            line = stripped.trim_start().to_string();
            if line == before {
                break;
            }
        }
        lines.push(line);
    }
    let joined = lines.join(" ");
    let mut flat = String::with_capacity(joined.len());
    let chars: Vec<char> = joined.chars().collect();
    let mut index = 0;
    while index < chars.len() {
        let c = chars[index];
        if c == '[' {
            // "[label](url)" -> "label"; a "[" that opens no link stays.
            if let Some(close) = chars[index..].iter().position(|c| *c == ']') {
                let label_end = index + close;
                if chars.get(label_end + 1) == Some(&'(') {
                    if let Some(paren) = chars[label_end + 1..].iter().position(|c| *c == ')') {
                        flat.extend(&chars[index + 1..label_end]);
                        index = label_end + 1 + paren + 1;
                        continue;
                    }
                }
            }
        }
        if c == '*' || c == '`' {
            index += 1;
            continue;
        }
        if c == '~' && chars.get(index + 1) == Some(&'~') {
            index += 2;
            continue;
        }
        if c == '_' {
            let prev_is_word = index > 0 && chars[index - 1].is_alphanumeric();
            let next_is_word = chars.get(index + 1).is_some_and(|c| c.is_alphanumeric());
            if !(prev_is_word && next_is_word) {
                index += 1;
                continue;
            }
        }
        flat.push(c);
        index += 1;
    }
    let mut text = flat.split_whitespace().collect::<Vec<_>>().join(" ");
    loop {
        let lower = text.to_lowercase();
        let label_len = ["tl;dr", "tl; dr", "tldr", "summary"]
            .iter()
            .find(|label| lower.starts_with(**label))
            .map(|label| label.len());
        let Some(len) = label_len else { break };
        let rest = text[len..].trim_start();
        let Some(after) = rest
            .strip_prefix([':', '\u{FF1A}', '-', '\u{2013}', '\u{2014}'])
            .map(str::trim_start)
        else {
            break;
        };
        text = after.to_string();
    }
    if text.chars().count() < MIN_SUMMARY_CHARS {
        return None;
    }
    if text.chars().count() <= MAX_SUMMARY_CHARS {
        return Some(text);
    }
    let hard_cut: String = text.chars().take(MAX_SUMMARY_CHARS - 1).collect();
    let truncated = match hard_cut.rfind(' ') {
        Some(space) if hard_cut[..space].chars().count() > MIN_SUMMARY_CHARS => &hard_cut[..space],
        _ => hard_cut.as_str(),
    };
    let trimmed =
        truncated.trim_end_matches(|c: char| c.is_whitespace() || ".,;:。，、；：".contains(c));
    if trimmed.chars().count() < MIN_SUMMARY_CHARS {
        return None;
    }
    Some(format!("{trimmed}\u{2026}"))
}

// ============================================================================
// Deploy regression revert
// ============================================================================

/// `POST /ai-insight/deploy-regression-revert`
/// (`AIInsightAPI` -> `DeployRegressionResponder.createRevertPullRequestForInsight`):
/// starts (or idempotently returns) a Git revert pull request task for a non-Kubernetes
/// `DeployRegression` insight.
///
/// Body: `{ insightId, codeRepositoryId? }`. Response: `{ runId, alreadyExisted }`.
pub(crate) async fn ai_insight_deploy_regression_revert(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    if let Some(products) = state.server_products() {
        products
            .assert_product_is_on(ProductKey::AIInsights)
            .await?;
    }
    let insight = find_accessible_insight(&state, caller.as_ref(), &body).await?;
    if insight.insight_type != crate::insight_scan::DEPLOY_REGRESSION {
        return Err(AiError::BadData(
            "A Git revert pull request can only be started from a deploy regression insight."
                .to_string(),
        ));
    }

    let props = caller.ok_or_else(|| AiError::Unauthorized(NOT_A_USER_MESSAGE.to_string()))?;
    let user_id = props
        .user_id
        .as_deref()
        .and_then(|raw| Uuid::parse_str(raw.trim()).ok())
        .ok_or_else(|| AiError::Forbidden(NOT_A_USER_MESSAGE.to_string()))?;
    let project_id = Uuid::parse_str(&insight.project_id)
        .map_err(|_| AiError::BadData(INSIGHT_NOT_FOUND_OR_NO_ACCESS_MESSAGE.to_string()))?;
    let insight_id = Uuid::parse_str(&insight.id)
        .map_err(|_| AiError::BadData(INSIGHT_NOT_FOUND_OR_NO_ACCESS_MESSAGE.to_string()))?;

    let code_tasks = state.code_tasks().ok_or_else(|| {
        AiError::Internal("Code tasks are not configured on this server.".to_string())
    })?;
    let code_repository_id = body.get("codeRepositoryId").and_then(Value::as_str);

    let result =
        crate::insight_scan::deploy_regression_responder::create_revert_pull_request_for_insight(
            code_tasks,
            code_tasks.clickhouse(),
            &props,
            project_id,
            insight_id,
            user_id,
            code_repository_id,
        )
        .await?;

    Ok(Json(json!({
        "runId": result.ai_run_id.to_string(),
        "alreadyExisted": result.already_existed,
    })))
}

/// The project a caller may test and read AI connections in (`requireUserAuthentication`,
/// `assertAuthenticatedProjectMember`, `assertCanOperate`).
fn authorize_llm_connection_operator(
    caller: Option<&InteractionProps>,
    body: &Map<String, Value>,
) -> Result<Option<String>, AiError> {
    let Some(props) = caller else {
        return Ok(opt_str(body, "projectId").map(str::to_string));
    };
    if props.user_type == UserType::Api || props.user_id.is_none() {
        return Err(AiError::Forbidden(NOT_A_PROJECT_MEMBER_MESSAGE.to_string()));
    }
    if props.is_read_only_credential {
        return Err(AiError::Forbidden(READ_ONLY_CREDENTIAL_MESSAGE.to_string()));
    }
    let project_id = match (opt_str(body, "projectId"), props.normalized_tenant_id()) {
        (Some(body_project), Some(tenant)) if !body_project.eq_ignore_ascii_case(&tenant) => {
            return Err(AiError::Forbidden(NOT_A_PROJECT_MEMBER_MESSAGE.to_string()));
        }
        (_, Some(tenant)) => tenant,
        (Some(body_project), None) => body_project.to_string(),
        (None, None) => return Err(AiError::BadData("Project ID is required".to_string())),
    };
    if props.is_master_admin {
        return Ok(Some(project_id));
    }
    if props
        .tenant_access(&project_id)
        .is_none_or(|access| access.is_sso_sign_in_awaited)
    {
        return Err(AiError::Forbidden(NOT_A_PROJECT_MEMBER_MESSAGE.to_string()));
    }
    if !holds_any_permission(props, &project_id, LLM_CONNECTION_OPERATE_PERMISSIONS) {
        return Err(AiError::Forbidden(
            LLM_CONNECTION_OPERATE_FORBIDDEN_MESSAGE.to_string(),
        ));
    }
    Ok(Some(project_id))
}

/// `ServerProductRoutes.refuseWhileOff(ProductKey.Llm)`: AI connections are neither tested nor
/// read while LLM Observability is switched off on this server.
async fn refuse_while_llm_observability_off(state: &AiState) -> Result<(), AiError> {
    if let Some(products) = state.server_products() {
        products.assert_product_is_on(ProductKey::Llm).await?;
    }
    Ok(())
}

/// What keeps a test from reading.
enum SettingsRefused {
    /// Settings the form could still fix: the test's answer, next to the field, not a failed
    /// request (Node's `BadDataException` from `readSettingsToTest`).
    Form { provider: String, message: String },
    /// A request that fails as a request.
    Request(AiError),
}

/// `readSettingsToTest`: a saved connection's settings with the form's unsaved values over
/// them - a credential left empty keeps the stored one - or settings never saved.
async fn read_settings_to_test(
    state: &AiState,
    caller: Option<&InteractionProps>,
    project_id: Option<&str>,
    body: &Map<String, Value>,
) -> Result<Settings, SettingsRefused> {
    let provider_text = |value: Option<&Value>| match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    };
    let form = |provider: String, message: String| SettingsRefused::Form { provider, message };
    let parse = |value: Option<&Value>, label: &str| {
        ou_security_connectors::settings::parse_json_object(value, label)
    };
    // A provider that is none of the catalog's is a setting the form can fix
    // (`getDefinitionOrThrow`).
    let untested = || {
        Err(form(
            provider_text(body.get("provider")),
            LLM_CONNECTION_PROVIDER_REFUSED_MESSAGE.to_string(),
        ))
    };
    match body.get("connectionId") {
        None | Some(Value::Null) => {
            let provider = provider_text(body.get("provider"));
            let Some(tested) = TestedProvider::of(&provider) else {
                return untested();
            };
            let config = parse(body.get("config"), "Settings")
                .map_err(|message| form(provider.clone(), message))?;
            let secrets = parse(body.get("secrets"), "Credentials")
                .map_err(|message| form(provider.clone(), message))?;
            validate_settings(tested, config, secrets, true)
                .map_err(|message| form(provider, message))
        }
        Some(connection_id) => {
            let provider = provider_text(body.get("provider"));
            let connection_id = connection_id
                .as_str()
                .and_then(|id| Uuid::parse_str(id.trim()).ok())
                .ok_or_else(|| {
                    form(
                        provider.clone(),
                        LLM_CONNECTION_INVALID_ID_MESSAGE.to_string(),
                    )
                })?;
            let stored = read_stored_connection(state, caller, project_id, connection_id)
                .await
                .map_err(SettingsRefused::Request)?;
            let Some(tested) = TestedProvider::of(&stored.provider) else {
                return untested();
            };
            // A refusal names the provider the request named, as Node's test answer does.
            let config = match body.get("config") {
                Some(config) => parse(Some(config), "Settings")
                    .map_err(|message| form(provider.clone(), message))?,
                None => stored.config,
            };
            let provided = match body.get("secrets") {
                Some(secrets) => parse(Some(secrets), "Credentials")
                    .map_err(|message| form(provider.clone(), message))?,
                None => Map::new(),
            };
            let secrets = merge_secrets(tested, &stored.secrets, &provided)
                .map_err(|message| form(provider.clone(), message))?;
            validate_settings(tested, config, secrets, true)
                .map_err(|message| form(provider, message))
        }
    }
}

/// A saved connection's settings, decrypted (`getConnectorSettings`).
struct StoredConnection {
    provider: String,
    config: Map<String, Value>,
    secrets: Map<String, Value>,
}

/// The connection `connection_id`, when the caller may read it in their project
/// (`assertResourceBelongsToProject`), with its settings read as OneUptime.
async fn read_stored_connection(
    state: &AiState,
    caller: Option<&InteractionProps>,
    project_id: Option<&str>,
    connection_id: Uuid,
) -> Result<StoredConnection, AiError> {
    let service = state
        .pipeline_store
        .pg_service()
        .ok_or_else(|| AiError::Internal("This server cannot read AI connections.".to_string()))?;
    let table = ou_db_pg::metadata::find_table("LlmObservabilityConnection").ok_or_else(|| {
        AiError::Internal("No table is named LlmObservabilityConnection.".to_string())
    })?;
    let not_theirs = || AiError::Forbidden(NOT_A_PROJECT_MEMBER_MESSAGE.to_string());
    let project_id = project_id.ok_or_else(not_theirs)?;
    let mut query = Map::new();
    query.insert("_id".to_string(), json!(connection_id.to_string()));
    query.insert("projectId".to_string(), json!(project_id));
    let reader = caller.cloned().unwrap_or_else(InteractionProps::root);
    let select = |columns: &[&str]| -> Map<String, Value> {
        columns
            .iter()
            .map(|column| ((*column).to_string(), json!(true)))
            .collect()
    };
    let accessible = service
        .find_by(
            table,
            query.clone(),
            Some(&select(&["_id", "projectId"])),
            None,
            0,
            1,
            &reader,
            false,
        )
        .await
        .map_err(AiError::from)?;
    if accessible.rows.is_empty() {
        return Err(not_theirs());
    }
    let stored = service
        .find_by(
            table,
            query,
            Some(&select(&["_id", "provider", "config", "secrets"])),
            None,
            0,
            1,
            &InteractionProps::root(),
            false,
        )
        .await
        .map_err(AiError::from)?;
    let row = stored
        .rows
        .into_iter()
        .next()
        .ok_or_else(|| AiError::BadData("The connection no longer exists.".to_string()))?;
    let parse = |value: Option<&Value>, label: &str| {
        ou_security_connectors::settings::parse_json_object(value, label).map_err(AiError::BadData)
    };
    Ok(StoredConnection {
        provider: row
            .get("provider")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        config: parse(row.get("config"), "Settings")?,
        secrets: parse(row.get("secrets"), "Credentials")?,
    })
}

/// `POST /llm-observability-connection/test`: after the caller is checked, a small real read of
/// the connection's provider with the settings the form sent, or a saved connection's merged over
/// them ([`test_connection`]), answered as the `LlmConnectionTestResult` the Connect page reads.
/// A provider whose connector is not ported is refused (`400`), naming it. Nothing is imported or
/// stored.
pub(crate) async fn llm_observability_connection_test(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    body: Option<Json<Map<String, Value>>>,
) -> Result<Json<Value>, AiError> {
    let body = body.map(|Json(body)| body).unwrap_or_default();
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    refuse_while_llm_observability_off(&state).await?;
    let project_id = authorize_llm_connection_operator(caller.as_ref(), &body)?;
    let settings =
        match read_settings_to_test(&state, caller.as_ref(), project_id.as_deref(), &body).await {
            Ok(settings) => settings,
            Err(SettingsRefused::Form { provider, message }) => {
                let result = from_error(&provider, &TestFailure::Settings(message), &[], 0);
                return Ok(Json(serde_json::to_value(result).unwrap_or(Value::Null)));
            }
            Err(SettingsRefused::Request(error)) => return Err(error),
        };
    let transport = state
        .llm_connector_transport()
        .ok_or_else(|| AiError::Internal("This server cannot reach AI providers.".to_string()))?;
    let result = test_connection(&settings, transport.as_ref(), Utc::now(), None).await;
    Ok(Json(serde_json::to_value(result).unwrap_or(Value::Null)))
}

/// `POST /llm-observability-connection/{id}/read-now` (`LlmObservabilityConnectionAPI`): a read
/// of the connection, queued now, when the caller may read it in their project and it is
/// turned on. Answers `{ queued: true }`.
pub(crate) async fn llm_observability_connection_read_now(
    State(state): State<Arc<AiState>>,
    Path(connection_id): Path<String>,
    headers: HeaderMap,
    body: Option<Json<Map<String, Value>>>,
) -> Result<Json<Value>, AiError> {
    let body = body.map(|Json(body)| body).unwrap_or_default();
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    refuse_while_llm_observability_off(&state).await?;
    let project_id = authorize_llm_connection_operator(caller.as_ref(), &body)?;
    let Ok(connection_id) = Uuid::parse_str(connection_id.trim()) else {
        return Err(AiError::BadData(
            LLM_CONNECTION_INVALID_ID_MESSAGE.to_string(),
        ));
    };
    let service = state
        .pipeline_store
        .pg_service()
        .ok_or_else(|| AiError::Internal("This server cannot read AI connections.".to_string()))?;
    let pool = state.pipeline_store.pg_pool().cloned().ok_or_else(|| {
        AiError::Internal("This server cannot queue a read of an AI connection.".to_string())
    })?;
    let table = ou_db_pg::metadata::find_table("LlmObservabilityConnection").ok_or_else(|| {
        AiError::Internal("No table is named LlmObservabilityConnection.".to_string())
    })?;
    let not_theirs = || AiError::Forbidden(NOT_A_PROJECT_MEMBER_MESSAGE.to_string());
    let project_id = project_id.ok_or_else(not_theirs)?;
    let mut query = Map::new();
    query.insert("_id".to_string(), json!(connection_id.to_string()));
    query.insert("projectId".to_string(), json!(project_id));
    let select: Map<String, Value> = ["_id", "projectId", "isEnabled"]
        .into_iter()
        .map(|column| (column.to_string(), json!(true)))
        .collect();
    let reader = caller.unwrap_or_else(InteractionProps::root);
    let found = service
        .find_by(table, query, Some(&select), None, 0, 1, &reader, false)
        .await
        .map_err(AiError::from)?;
    let connection = found.rows.into_iter().next().ok_or_else(not_theirs)?;
    if connection.get("isEnabled").and_then(Value::as_bool) != Some(true) {
        return Err(AiError::BadData(
            LLM_CONNECTION_TURNED_OFF_MESSAGE.to_string(),
        ));
    }
    crate::llm_connections::read::enqueue_read(&pool, connection_id)
        .await
        .map_err(AiError::Internal)?;
    Ok(Json(json!({ "queued": true })))
}

#[cfg(test)]
mod tests {
    use crate::investigation_report::{build_branded_report, ReportCitation};

    use super::*;

    fn row(id: &str, severity: &str, last_seen_hours_ago: i64) -> AiInsightHighlightRow {
        let now = Utc::now();
        AiInsightHighlightRow {
            id: id.to_string(),
            title: format!("Insight {id}"),
            insight_type: "NewException".to_string(),
            severity: severity.to_string(),
            service_name: None,
            telemetry_service_id: None,
            occurrence_count: Some(1),
            first_seen_at: Some(now - Duration::days(30)),
            last_seen_at: Some(now - Duration::hours(last_seen_hours_ago)),
            triage_summary_markdown: None,
        }
    }

    #[test]
    fn highlights_lead_with_the_most_severe_then_the_most_recent() {
        let rows = vec![
            row("a", "Low", 1),
            row("b", "High", 5),
            row("c", "High", 2),
            row("d", "Medium", 0),
        ];
        let highlights = build_insight_highlights(Utc::now(), &rows, false);
        assert_eq!(highlights["openCount"], json!(4));
        assert_eq!(highlights["topFinding"]["id"], json!("c"));
        assert_eq!(highlights["newCount"], json!(0));
        assert!(highlights.get("newest").is_none());
        assert!(highlights.get("topService").is_none());
        assert_eq!(highlights["isPartial"], json!(false));
    }

    #[test]
    fn highlights_name_a_service_only_when_it_leads_and_is_not_everything() {
        let mut rows = vec![row("a", "High", 1), row("b", "High", 2), row("c", "Low", 3)];
        rows[0].service_name = Some("checkout".to_string());
        rows[1].service_name = Some("Checkout ".to_string());
        rows[2].service_name = Some("search".to_string());
        let highlights = build_insight_highlights(Utc::now(), &rows, false);
        assert_eq!(
            highlights["topService"],
            json!({"name": "checkout", "count": 2})
        );

        // Every open finding in one service says nothing.
        let highlights = build_insight_highlights(Utc::now(), &rows[..2], false);
        assert!(highlights.get("topService").is_none());

        // A tie names no service.
        rows[2].service_name = Some("search".to_string());
        let mut tied = rows.clone();
        tied.push(row("d", "Low", 4));
        tied[3].service_name = Some("search".to_string());
        let highlights = build_insight_highlights(Utc::now(), &tied, false);
        assert!(highlights.get("topService").is_none());
    }

    #[test]
    fn highlights_say_what_is_new_besides_the_top_finding() {
        let now = Utc::now();
        let mut rows = vec![row("a", "High", 1), row("b", "Low", 2), row("c", "Low", 3)];
        rows[0].first_seen_at = Some(now - Duration::hours(1));
        rows[1].first_seen_at = Some(now - Duration::hours(2));
        rows[2].first_seen_at = Some(now - Duration::days(8));
        let highlights = build_insight_highlights(now, &rows, true);
        assert_eq!(highlights["newCount"], json!(2));
        assert_eq!(highlights["topFinding"]["id"], json!("a"));
        assert_eq!(highlights["newest"]["id"], json!("b"));
        assert_eq!(highlights["isPartial"], json!(true));
    }

    #[test]
    fn a_report_summary_is_its_summary_section_as_plain_text() {
        let report =
            "## Summary\nThe **checkout** pool ran dry [C1].\n\n## Most likely root cause\nA leak.";
        assert_eq!(
            report_summary(report).as_deref(),
            Some("The checkout pool ran dry.")
        );
        let report = "**Most likely root cause** (medium confidence)\nA connection leak in `PaymentClient` exhausted the pool.";
        assert_eq!(
            report_summary(report).as_deref(),
            Some("A connection leak in PaymentClient exhausted the pool.")
        );
        assert_eq!(
            report_summary("The database ran out of connections at noon.").as_deref(),
            Some("The database ran out of connections at noon.")
        );
        assert_eq!(report_summary("## Evidence\n- one"), None);
        assert_eq!(report_summary("Too short."), None);
        // What OneUptime puts around a report is no part of what it found.
        let written = "The database ran out of connections at noon.";
        for (report, citations) in [
            (written.to_string(), vec![]),
            (format!("## Summary\n{written}"), vec![]),
            (
                format!("{written} [C1]"),
                vec![ReportCitation {
                    id: "C1".to_string(),
                    tool_name: "query_metrics".to_string(),
                    label: "Metrics query".to_string(),
                    row_count: 4,
                }],
            ),
        ] {
            let posted = build_branded_report(&report, None, &citations, 1, Some("lab-model"));
            assert_eq!(
                report_summary(&posted).as_deref(),
                Some(written),
                "{posted}"
            );
        }
        let long = format!("## Summary\n{}", "word ".repeat(200));
        let summary = report_summary(&long).unwrap_or_default();
        assert!(summary.ends_with('\u{2026}'));
        assert!(summary.chars().count() <= MAX_SUMMARY_CHARS);
    }
}
