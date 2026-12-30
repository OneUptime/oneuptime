//! What AI Insights' three detectors over the AI calls in a project's traces share (Node's
//! `LlmBadAnswerSpikeDetector`, `LlmToolLoopDetector` and `LlmCostRegressionDetector`): the
//! calls are the spans OpenTelemetry's `gen_ai.*` conventions mark, read by their denormalized
//! columns and counters only - never a prompt, an answer, a tool's arguments or who asked - and
//! the services of a company AI tool whose conversations only owners and admins read are left
//! out of every read, in the query and again in the rows ([`super::restricted_service_ids`]).

use std::collections::{HashMap, HashSet};

use ou_db_ch::{ParamOptions, QuerySettings, Statement, TimeoutOverflowMode};
use ou_model_hooks::js;
use serde_json::Value;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::governance::untrusted_line;

/// A model answering (`IS_ANSWER_SQL`): a call of kind `answer`, or of no kind that asked a
/// model (the spans written before calls had kinds).
pub(crate) const IS_ANSWER_SQL: &str =
    "(llmCallKind = 'answer' OR (llmCallKind = '' AND llmRequestModel != ''))";

/// A bad answer: a failed call or any issue (`IS_BAD_ANSWER_SQL`, #16448).
pub(crate) const IS_BAD_ANSWER_SQL: &str = "(statusCode = 2 OR notEmpty(llmIssues))";

/// Where a tool call's arguments are recorded (`LlmToolCallArgumentsAttributeKeys`), the first
/// attribute key that holds them (#16448).
pub(crate) const TOOL_CALL_ARGUMENTS_ATTRIBUTE_KEYS: [&str; 3] = [
    "gen_ai.tool.call.arguments",
    "ai.toolCall.args",
    "input.value",
];

/// The tool a call ran: its `gen_ai.tool.name`, else the span's name (#16448).
pub(crate) const TOOL_NAME_SQL: &str =
    "if(ifNull(llmToolName, '') != '', llmToolName, ifNull(name, ''))";

/// A conversation's calls, or one request's when it names no conversation
/// (`CONVERSATION_KEY_SQL`, `LlmConversationKeyUtil`'s `c:` and `t:`).
pub(crate) const CONVERSATION_KEY_SQL: &str =
    "if(llmConversationId != '', concat('c:', llmConversationId), concat('t:', lower(traceId)))";

/// The model a call asked for, else the one that answered.
pub(crate) const MODEL_SQL: &str =
    "if(ifNull(llmRequestModel, '') != '', llmRequestModel, ifNull(llmResponseModel, ''))";

/// The longest label of a call an insight quotes (`MAX_LABEL_LENGTH`).
pub(crate) const MAX_LABEL_LENGTH: usize = 120;

/// The longest part of a fingerprint taken from a label (`MAX_FINGERPRINT_PART_LENGTH`).
const MAX_FINGERPRINT_PART_LENGTH: usize = 80;

/// What every read of the calls asks of ClickHouse (`QUERY_SETTINGS`): 30 seconds at most, an
/// error past them rather than a part of the answer, and the scan's memory bounded.
pub(crate) fn query_settings() -> QuerySettings {
    QuerySettings {
        max_execution_time_secs: Some(30),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        bound_scan_memory: true,
        ..QuerySettings::default()
    }
}

/// `ObjectID.isValidUUID`: an 8-4-4-4-12 UUID, in either case.
pub(crate) fn is_valid_uuid(id: &str) -> bool {
    let bytes = id.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(at, byte)| match at {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

/// `sanitizeLabel`: text a call's telemetry chose (a model, an operation, an agent, a tool), on
/// one redacted line of at most `max_length`, its backticks made quotes so it cannot close the
/// code span it is quoted in.
pub(crate) fn sanitize_label(value: &str, max_length: usize) -> String {
    if value.is_empty() {
        return String::new();
    }
    untrusted_line(value, max_length).replace('`', "'")
}

/// The label, when anything of it is left (`sanitizeLabel(value) || undefined`).
pub(crate) fn label_or_none(value: &str) -> Option<String> {
    Some(sanitize_label(value, MAX_LABEL_LENGTH)).filter(|label| !label.is_empty())
}

/// `sanitizeTraceId`: a trace id as hex, lower case, or none.
pub(crate) fn sanitize_trace_id(value: &str) -> Option<String> {
    let normalized = js::trim(value).to_lowercase();
    let is_hex = (16..=64).contains(&normalized.len())
        && normalized
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
    is_hex.then_some(normalized)
}

/// `normalizeFingerprintPart`: a label as a part of a fingerprint - lower case, each run of
/// anything but `a-z0-9._:/-` one `-`, no `-` at either end - or `none` when nothing is left.
pub(crate) fn normalize_fingerprint_part(value: &str, none: &str) -> String {
    let label = sanitize_label(value, MAX_FINGERPRINT_PART_LENGTH).to_lowercase();
    let mut part = String::with_capacity(label.len());
    let mut in_run = false;
    for c in label.chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | ':' | '/' | '-')
        {
            part.push(c);
            in_run = false;
        } else if !in_run {
            part.push('-');
            in_run = true;
        }
    }
    let part = part.trim_matches('-');
    if part.is_empty() {
        none.to_string()
    } else {
        part.to_string()
    }
}

/// `Number(value ?? 0)`, as a row's value is read.
fn number_of(value: Option<&Value>) -> f64 {
    value.map_or(0.0, js::to_number)
}

/// `toNonNegativeInt`: a whole count, 0 for anything else.
pub(crate) fn to_non_negative_int(value: Option<&Value>) -> u64 {
    let number = number_of(value);
    if !number.is_finite() || number <= 0.0 {
        0
    } else {
        number.floor() as u64
    }
}

/// `toNonNegativeFloat`: a positive finite number, 0 for anything else.
pub(crate) fn to_non_negative_float(value: Option<&Value>) -> f64 {
    let number = number_of(value);
    if !number.is_finite() || number <= 0.0 {
        0.0
    } else {
        number
    }
}

/// `readStringValue`: a text value, trimmed; `""` for any other.
pub(crate) fn read_string_value(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => js::trim(text).to_string(),
        _ => String::new(),
    }
}

/// `Math.round(value * 10^decimals) / 10^decimals`, 0 for a value that is not finite.
pub(crate) fn round_to(value: f64, decimals: i32) -> f64 {
    if !value.is_finite() {
        return 0.0;
    }
    let factor = 10f64.powi(decimals);
    js::round(value * factor) / factor
}

/// `compareAscii`: text compared as JavaScript's `<` compares it, by UTF-16 code units.
pub(crate) fn compare_ascii(a: &str, b: &str) -> std::cmp::Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

/// `toExcludedObjectIds`: the restricted services that are ids, in order, for the reads' `NOT
/// IN`.
pub(crate) fn excluded_service_ids(restricted: &HashSet<String>) -> Vec<String> {
    let mut ids: Vec<String> = restricted
        .iter()
        .map(|id| js::trim(id).to_string())
        .filter(|id| is_valid_uuid(id))
        .collect();
    ids.sort();
    ids
}

/// ` AND primaryEntityId IN (...)` and ` AND primaryEntityId NOT IN (...)` of the lists that
/// hold any (`TelemetryReadScopeUtil.appendServiceFilter`).
pub(crate) fn push_service_filter(
    statement: &mut Statement,
    service_ids: &[String],
    excluded_service_ids: &[String],
) {
    if !service_ids.is_empty() {
        statement.push_sql(" AND primaryEntityId IN ");
        statement.push_text_array_param(service_ids, ParamOptions::plain());
    }
    if !excluded_service_ids.is_empty() {
        statement.push_sql(" AND primaryEntityId NOT IN ");
        statement.push_text_array_param(excluded_service_ids, ParamOptions::plain());
    }
}

/// The first of a span's `keys` that holds a value, else `''`: `if(attributes['k1'] != '',
/// attributes['k1'], if(attributes['k2'] != '', ...))`. The keys are the code's own.
pub(crate) fn first_attribute_sql(keys: &[&str]) -> String {
    keys.iter().rev().fold("''".to_string(), |fallback, key| {
        format!("if(attributes['{key}'] != '', attributes['{key}'], {fallback})")
    })
}

/// The names of the project's services among `service_ids`, by their ids in lower case
/// (`readServiceNames`): a service without a name, deleted, or of another project is not
/// named, and a read that fails names none.
pub(crate) async fn read_service_names(
    pool: &PgPool,
    project_id: Uuid,
    service_ids: &[String],
    detector: &str,
) -> HashMap<String, String> {
    let mut seen = HashSet::new();
    let mut ids: Vec<Uuid> = Vec::new();
    for raw in service_ids {
        let normalized = js::trim(raw).to_lowercase();
        if normalized.is_empty() || !is_valid_uuid(raw) || !seen.insert(normalized) {
            continue;
        }
        if let Ok(id) = Uuid::parse_str(raw) {
            ids.push(id);
        }
    }
    let mut names = HashMap::new();
    if ids.is_empty() {
        return names;
    }
    let rows = sqlx::query(
        r#"SELECT "_id", "name" FROM "Service"
            WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL
            LIMIT $3"#,
    )
    .bind(project_id)
    .bind(&ids)
    .bind(i64::try_from(ids.len()).unwrap_or(i64::MAX))
    .fetch_all(pool)
    .await;
    match rows {
        Ok(rows) => {
            for row in &rows {
                let id: Result<Uuid, _> = row.try_get("_id");
                let name: Result<Option<String>, _> = row.try_get("name");
                if let (Ok(id), Ok(Some(name))) = (id, name) {
                    if !name.is_empty() {
                        names.insert(id.to_string().to_lowercase(), name);
                    }
                }
            }
        }
        Err(error) => tracing::debug!(
            %project_id,
            %error,
            "{detector}: could not resolve service names"
        ),
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_label_is_one_line_its_backticks_quotes() {
        assert_eq!(sanitize_label("", MAX_LABEL_LENGTH), "");
        assert_eq!(
            sanitize_label("gpt-4o\n  `chat`", MAX_LABEL_LENGTH),
            "gpt-4o 'chat'"
        );
        assert_eq!(label_or_none("   "), None);
        assert_eq!(label_or_none("claude").as_deref(), Some("claude"));
    }

    #[test]
    fn a_trace_id_is_lower_case_hex_or_none() {
        assert_eq!(
            sanitize_trace_id(" 4BF92F3577B34DA6A3CE929D0E0E4736 ").as_deref(),
            Some("4bf92f3577b34da6a3ce929d0e0e4736")
        );
        assert_eq!(sanitize_trace_id("4bf92f35"), None);
        assert_eq!(sanitize_trace_id("not-a-trace-id-at-all"), None);
        assert_eq!(sanitize_trace_id(&"a".repeat(65)), None);
    }

    #[test]
    fn a_fingerprint_part_keeps_only_what_a_fingerprint_may_hold() {
        assert_eq!(normalize_fingerprint_part("GPT-4o", "any"), "gpt-4o");
        assert_eq!(
            normalize_fingerprint_part("  Claude Sonnet 4.5 (beta)!", "any"),
            "claude-sonnet-4.5-beta"
        );
        assert_eq!(
            normalize_fingerprint_part("models/gemini:pro", "any"),
            "models/gemini:pro"
        );
        assert_eq!(normalize_fingerprint_part("", "any"), "any");
        assert_eq!(normalize_fingerprint_part("***", "default"), "default");
    }

    #[test]
    fn a_rows_values_are_read_as_javascript_reads_them() {
        assert_eq!(to_non_negative_int(Some(&json!("18"))), 18);
        assert_eq!(to_non_negative_int(Some(&json!(18.9))), 18);
        assert_eq!(to_non_negative_int(Some(&json!(-3))), 0);
        assert_eq!(to_non_negative_int(Some(&json!("nope"))), 0);
        assert_eq!(to_non_negative_int(None), 0);
        assert_eq!(to_non_negative_float(Some(&json!("0.25"))), 0.25);
        assert_eq!(to_non_negative_float(Some(&json!(null))), 0.0);
        assert_eq!(read_string_value(Some(&json!("  gpt-4o "))), "gpt-4o");
        assert_eq!(read_string_value(Some(&json!(12))), "");
        assert_eq!(round_to(2.5e-5, 4), 0.0);
        assert_eq!(round_to(0.12345, 4), 0.1235);
        assert_eq!(round_to(f64::NAN, 2), 0.0);
    }

    #[test]
    fn only_ids_are_left_out_and_in_order() {
        let restricted: HashSet<String> = [
            "cccccccc-cccc-4ccc-8ccc-cccccccccccc".to_string(),
            "not-an-id".to_string(),
            "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa".to_string(),
        ]
        .into_iter()
        .collect();
        assert_eq!(
            excluded_service_ids(&restricted),
            [
                "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
                "cccccccc-cccc-4ccc-8ccc-cccccccccccc"
            ]
        );
        assert!(is_valid_uuid("AAAAAAAA-aaaa-4aaa-8aaa-aaaaaaaaaaaa"));
        assert!(!is_valid_uuid("aaaaaaaaaaaa4aaa8aaaaaaaaaaaaaaaaaaa"));
    }

    #[test]
    fn the_first_key_that_holds_a_value_wins() {
        assert_eq!(
            first_attribute_sql(&["a", "b"]),
            "if(attributes['a'] != '', attributes['a'], if(attributes['b'] != '', attributes['b'], ''))"
        );
        let mut statement = Statement::new();
        push_service_filter(&mut statement, &[], &["x".to_string()]);
        assert!(statement.sql.starts_with(" AND primaryEntityId NOT IN "));
        assert!(
            !statement.sql.contains("primaryEntityId IN"),
            "{}",
            statement.sql
        );
    }
}
