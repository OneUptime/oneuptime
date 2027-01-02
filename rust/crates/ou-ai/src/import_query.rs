//! One query of an import, converted by OneUptime AI: Node's `ImportQueryConversion`
//! (packages/Common/Server/Utils/AI/ObservabilityImport/ImportQueryConversion.ts).
//!
//! A dashboard or an alert rule imported from Grafana, Prometheus or Datadog may hold a query
//! no rule of the import converts. When the person asks, OneUptime AI converts that one query
//! to PromQL. Only the query, its language and the dashboard's variable names are sent, all
//! from the person's own file, so nothing of the project reaches the model. The answer is
//! checked as the import's preview checks a query; one that does not pass is sent back once
//! with what was wrong, and one that still does not is refused with the reason. Nothing is
//! created here: the person reads the query and chooses to use it.
//!
//! One request, two at most, started by a person who waits for it: each call is metered and
//! billed as any other, inside the project's daily AI limits, and refused while AI is off for
//! the project.
//!
//! The check, and the functions the model is told it may write, are this server's PromQL
//! engine's ([`PromQlDraftCheck`]), which the caller hands in.

use ou_config::TextRoom;
use ou_db_pg::DbError;
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::llm::{
    LLMMessage, MessageRole, INTERACTIVE_AI_GENERATION_TIMEOUT_MS, MAX_ANSWER_VALUES_MB,
};
use crate::prompt_text;
use crate::service::{AiLogRequest, ProjectLlm};

/// The longest query sent (`IMPORT_QUERY_MAX_LENGTH`): past any real one, short of a page.
pub const IMPORT_QUERY_MAX_LENGTH: usize = 4000;
/// The most variable names sent (`MAX_VARIABLE_NAMES`).
const MAX_VARIABLE_NAMES: usize = 50;
/// The longest variable name sent (`MAX_VARIABLE_NAME_LENGTH`).
const MAX_VARIABLE_NAME_LENGTH: usize = 100;
/// The longest answer (`MAX_OUTPUT_TOKENS`).
const MAX_OUTPUT_TOKENS: u32 = 1200;
/// One answer, and one more told what was wrong with it (`IMPORT_QUERY_MAX_ATTEMPTS`).
pub const IMPORT_QUERY_MAX_ATTEMPTS: usize = 2;
/// The longest explanation kept (`MAX_EXPLANATION_LENGTH`).
const MAX_EXPLANATION_LENGTH: usize = 400;
/// The AI Log's feature (`AI_IMPORT_QUERY_CONVERSION_FEATURE`).
pub const AI_IMPORT_QUERY_CONVERSION_FEATURE: &str = "AI Import Query Conversion";
/// What the model is asked (`INSTRUCTION`).
const INSTRUCTION: &str = "Convert this query. Answer with the JSON object only.";
/// What a request without a language is refused with.
pub const IMPORT_QUERY_LANGUAGE_REQUIRED: &str =
    "Say which language the query is in: PromQL or Datadog.";
/// What a request without a query is refused with.
pub const IMPORT_QUERY_REQUIRED: &str = "Name the query OneUptime AI should convert.";
/// Why a model's answer could not be read.
const NOT_THE_JSON_ASKED_FOR: &str = "the answer was not the JSON object asked for";

/// The language of an imported query (`ImportQueryLanguage`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportQueryLanguage {
    /// A Prometheus or Grafana query.
    PromQl,
    /// A Datadog metric query.
    Datadog,
}

impl ImportQueryLanguage {
    /// The language as a request names it.
    fn read(value: Option<&Value>) -> Option<Self> {
        match value.and_then(Value::as_str) {
            Some("PromQL") => Some(Self::PromQl),
            Some("Datadog") => Some(Self::Datadog),
            _ => None,
        }
    }

    /// The language as the model is told it.
    fn described(self) -> &'static str {
        match self {
            Self::PromQl => "PromQL",
            Self::Datadog => "Datadog metric query",
        }
    }
}

/// What the import's preview sent (`ImportQueryConversionRequest`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportQueryConversionRequest {
    /// The query's language.
    pub language: ImportQueryLanguage,
    /// The query as the file holds it.
    pub query: String,
    /// The names of the dashboard's variables.
    pub variable_names: Vec<String>,
}

/// The query's language, the query and the dashboard's variable names, each read as its type,
/// nothing else kept (`readImportQueryConversionRequest`).
pub fn read_import_query_conversion_request(
    body: &Value,
) -> Result<ImportQueryConversionRequest, DbError> {
    let empty = Map::new();
    let object = body.as_object().unwrap_or(&empty);
    let language = ImportQueryLanguage::read(object.get("language"))
        .ok_or_else(|| DbError::BadData(IMPORT_QUERY_LANGUAGE_REQUIRED.to_string()))?;
    Ok(ImportQueryConversionRequest {
        language,
        query: object
            .get("query")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        variable_names: object
            .get("variableNames")
            .and_then(Value::as_array)
            .map(|names| {
                names
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default(),
    })
}

/// This server's PromQL engine, as the conversion asks it: the functions it runs, for the
/// prompt, and why a draft cannot be used, as the import's preview would say it.
pub trait PromQlDraftCheck: Send + Sync {
    /// The functions the engine runs, sorted.
    fn function_names(&self) -> &'static [&'static str];
    /// Why `promql` cannot be used, in English, or none when it can (`checkImportQueryDraft`).
    fn problem(&self, promql: &str) -> Option<String>;
}

/// The system prompt (`IMPORT_QUERY_SYSTEM_PROMPT`), naming the functions the engine runs.
pub fn import_query_system_prompt(function_names: &[&str]) -> String {
    format!(
        r#"You convert one query into PromQL that OneUptime runs over a project's own metrics. Answer with one JSON object and nothing else: {{"promql": "<the PromQL>", "explanation": "<one short sentence on what it reads>"}}. If it cannot be written in PromQL, answer {{"promql": "", "explanation": "<why, in one sentence>"}}.

How the project's metrics are named:
- Metrics sent with Prometheus remote write keep their Prometheus names and labels (http_requests_total{{job="api", instance="10.0.0.1:9100"}}).
- OpenTelemetry metrics answer to their Prometheus names: dots and dashes become underscores (http.server.request.duration is http_server_request_duration); histograms are _bucket (with le), _count and _sum.
- Datadog Agent metrics keep their names with each dot an underscore (system.cpu.user is system_cpu_user). Each Datadog tag "key:value" is the label key="value", a dot in the key an underscore (kube_namespace:prod is kube_namespace="prod"). Tags without a key are in the label datadog_tags, joined by commas.
- Datadog's space aggregation (avg:, sum:, min:, max:) is the PromQL aggregation, its "by {{tags}}" a "by (labels)". Datadog first reduces each series' points in an interval: an average for a gauge (avg_over_time(m[$__interval])), a sum with .as_count() (sum_over_time(m[$__interval])).

What you may write:
- PromQL functions: {functions}; the aggregations sum, avg, min, max, count, group, stddev, stdvar, topk, bottomk, quantile, count_values; offset and subqueries.
- Grafana's $__interval, $__rate_interval and $__range, which the dashboard fills in.
- A dashboard variable only as {{{{name}}}} inside a label matcher's quotes, as host="{{{{host}}}}", and only the variables listed.
- When the query ends in a comparison with a number (> 0.9), keep it.

Write one PromQL expression that returns numbers per series, never a range vector. Do not invent metric names: use the ones the query names."#,
        functions = function_names.join(", ")
    )
}

/// The messages of the first call (`buildImportQueryMessages`): the system prompt, and the
/// query with its language, the dashboard's variables and what it is used for, as JSON.
pub fn build_import_query_messages(
    function_names: &[&str],
    request: &ImportQueryConversionRequest,
    query: &str,
    is_for_monitor: bool,
) -> Vec<LLMMessage> {
    let variables: Vec<String> = request
        .variable_names
        .iter()
        .take(MAX_VARIABLE_NAMES)
        .map(|name| prompt_text::field(Some(name), MAX_VARIABLE_NAME_LENGTH, None))
        .filter(|name| !name.is_empty())
        .collect();
    let used_for = if is_for_monitor {
        "an alert rule, evaluated every minute"
    } else {
        "a dashboard chart"
    };
    // `JSON.stringify` of an object keeps its keys in the order they were written.
    let asked = format!(
        r#"{{"language":{},"query":{},"dashboardVariables":{},"usedFor":{}}}"#,
        Value::from(request.language.described()),
        Value::from(prompt_text::field(
            Some(query),
            IMPORT_QUERY_MAX_LENGTH,
            None
        )),
        Value::from(variables),
        Value::from(used_for),
    );
    vec![
        message(
            MessageRole::System,
            import_query_system_prompt(function_names),
        ),
        message(MessageRole::User, format!("{INSTRUCTION}\n\n{asked}")),
    ]
}

/// A message of the conversation.
fn message(role: MessageRole, content: String) -> LLMMessage {
    LLMMessage {
        role,
        content,
        tool_calls: None,
        tool_call_id: None,
    }
}

/// The JSON object in a model's answer (`readAnswerJson`): what a code fence holds when it
/// wrote one (it was told not to), else the whole answer. None that would not fit in memory.
pub fn read_answer_json(answer: &str) -> Option<Map<String, Value>> {
    let mut text = answer.trim();
    if let Some(fence) = text.find("```") {
        if let Some(line_end) = text[fence..].find('\n').map(|end| fence + end) {
            let body = &text[line_end + 1..];
            text = match body.find("```") {
                Some(close) => &body[..close],
                None => body,
            }
            .trim();
        }
    }
    let start = text.find('{')?;
    let end = text.rfind('}')?;
    if end <= start {
        return None;
    }
    let json = &text[start..=end];
    let room = TextRoom::of_megabytes(MAX_ANSWER_VALUES_MB);
    room.fits_value_of(json).ok()?;
    match serde_json::from_str::<Value>(json).ok()? {
        Value::Object(object) => Some(object),
        _ => None,
    }
}

/// A query OneUptime AI converted (`ImportQueryConversionResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportQueryConversionResult {
    /// The PromQL, checked.
    pub prom_ql: String,
    /// What it reads, in one sentence.
    pub explanation: String,
}

/// Converts the request's query (`ImportQueryConversion.convert`): refused when it is empty or
/// too long, or AI is off for the project; else asked of the project's model, and its answer
/// checked by `check`, once more when it does not pass.
pub async fn convert_import_query(
    llm: &dyn ProjectLlm,
    check: &dyn PromQlDraftCheck,
    project_id: Uuid,
    user_id: Option<Uuid>,
    request: &ImportQueryConversionRequest,
    is_for_monitor: bool,
) -> Result<ImportQueryConversionResult, DbError> {
    let query = request.query.trim();
    if query.is_empty() {
        return Err(DbError::BadData(IMPORT_QUERY_REQUIRED.to_string()));
    }
    // JavaScript counts a string's length in UTF-16 units.
    if query.encode_utf16().count() > IMPORT_QUERY_MAX_LENGTH {
        return Err(DbError::BadData(format!(
            "This query is longer than {IMPORT_QUERY_MAX_LENGTH} characters, more than OneUptime AI converts at once. Shorten it, or convert it by hand."
        )));
    }
    // AI off for the project, before any token is spent; the call asks again.
    llm.assert_project_ai_enabled(project_id).await?;

    let mut messages =
        build_import_query_messages(check.function_names(), request, query, is_for_monitor);
    let mut last_error = String::new();
    for _attempt in 0..IMPORT_QUERY_MAX_ATTEMPTS {
        let mut call = AiLogRequest::new(
            project_id,
            AI_IMPORT_QUERY_CONVERSION_FEATURE,
            messages.clone(),
        );
        call.user_id = user_id;
        call.max_tokens = Some(MAX_OUTPUT_TOKENS);
        call.temperature = Some(0.0);
        // The person waits on the preview: one attempt, within the proxy's budget.
        call.request_timeout_in_ms = Some(INTERACTIVE_AI_GENERATION_TIMEOUT_MS);
        call.request_retries = Some(0);
        // The query may name the person's systems: no previews kept.
        call.store_content_previews = false;
        let response = llm.execute_with_logging(call).await?;

        let answer = read_answer_json(&response.content);
        let prom_ql = answer
            .as_ref()
            .and_then(|answer| answer.get("promql"))
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_string();
        let explanation = prompt_text::field(
            Some(
                answer
                    .as_ref()
                    .and_then(|answer| answer.get("explanation"))
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
            ),
            MAX_EXPLANATION_LENGTH,
            None,
        )
        .trim()
        .to_string();

        if answer.is_some() && prom_ql.is_empty() {
            let why = explanation.trim_end_matches(|c: char| c == '.' || c.is_whitespace());
            let why = if explanation.is_empty() {
                String::new()
            } else {
                format!(" {why}.")
            };
            return Err(DbError::BadData(format!(
                "OneUptime AI could not convert this query.{why} Convert it by hand after the import, or leave it out."
            )));
        }
        let problem = if answer.is_some() {
            check.problem(&prom_ql)
        } else {
            Some(NOT_THE_JSON_ASKED_FOR.to_string())
        };
        let Some(problem) = problem else {
            return Ok(ImportQueryConversionResult {
                prom_ql,
                explanation,
            });
        };
        // Once more, told what was wrong; the answer is the model's own.
        messages.push(message(MessageRole::Assistant, response.content));
        messages.push(message(
            MessageRole::User,
            format!("That cannot be used: {problem}. Answer with the corrected JSON object only."),
        ));
        last_error = problem;
    }
    Err(DbError::BadData(format!(
        "OneUptime AI could not write PromQL OneUptime runs for this query ({last_error}). Convert it by hand after the import, or leave it out."
    )))
}
