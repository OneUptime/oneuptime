//! A rule in a sentence, as a check: Write a Check from a Sentence (Node's
//! `DataCheckFromSentence.ts` and `DataObservabilityAPI`'s `checks/suggest`, at `9d77202ce4e`).
//!
//! "Orders never have a negative total" is a rule a team knows and would rather not write SQL
//! for. OneUptime AI is given the table - its engine, its name as a query writes it, its columns
//! and their types - and the sentence, and asked for one read-only query that counts the rows
//! that break the rule, with when to alert: above 0, for a rule that must never be broken. Its
//! answer is read strictly ([`read_check_suggestion`]): JSON only, the query held to everything a
//! Custom SQL check is ([`check_custom_sql_for_dialect`]), and nothing saved - the person reviews it, as any
//! check, before adding it. A MongoDB collection has no SQL: its check is an aggregation
//! pipeline, held to everything a MongoDB custom check is ([`check_mongo_pipeline`]).
//!
//! The check's name and what it counts are written in the language the person reads OneUptime
//! in, when it is one the Dashboard is read in: one more line in the system message. Anything
//! else sent as a language is dropped at the route and never reaches the prompt.

use crate::data_observability::asset_facts::{read_data_asset_columns, DataAssetColumn};
use crate::data_observability::check_rules::{
    check_custom_sql_for_dialect, check_mongo_pipeline, DATAVERSE_NO_WITH_MESSAGE,
};
use crate::data_observability::check_sql::{quote_identifier, starts_with_with, table_reference};
use crate::data_observability::js::{clamp_utf16, is_js_white_space, js_trim};
use crate::data_observability::read_scope::{assert_can_read_table, db};
use crate::security_data::DO_OPERATE;
use crate::served_route::{answer, Call};
use crate::service_map_details::request_id_of;
use crate::state::PlatformDomainState;
use crate::tool_import::json_text::{self, JsonNode};
use crate::unserved::Unserved;
use crate::RequestHeaders;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::response::Response;
use ou_ai::{AiLogRequest, LLMMessage, ProjectLlm, INTERACTIVE_AI_GENERATION_TIMEOUT_MS};
use ou_database_agent::statements::SqlReadOnlyDialect;
use ou_db_pg::data_store_kinds::collector_engine_of_kind;
use ou_db_pg::DbError;
use ou_monitor::json::js_number_text;
use ou_sandbox::js::value::string_to_number;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

/// The longest rule read, in UTF-16 units (`MAX_SENTENCE_LENGTH`).
const MAX_SENTENCE_LENGTH: usize = 1_000;
/// One answer, and one more told what was wrong with it (`MAX_ATTEMPTS`).
const MAX_ATTEMPTS: usize = 2;
/// The longest answer (`MAX_OUTPUT_TOKENS`).
const MAX_OUTPUT_TOKENS: u32 = 1_000;
/// The most columns the model is shown (`MAX_COLUMNS_SHOWN`).
const MAX_COLUMNS_SHOWN: usize = 200;
/// The longest name kept, in UTF-16 units (`MAX_NAME_LENGTH`).
const MAX_NAME_LENGTH: usize = 100;
/// The longest explanation, or why, kept, in UTF-16 units (`MAX_EXPLANATION_LENGTH`).
const MAX_EXPLANATION_LENGTH: usize = 500;
/// How the model is sampled.
const TEMPERATURE: f64 = 0.2;

/// The AI Log's feature (`AI_DATA_CHECK_DRAFT_FEATURE`).
pub const AI_DATA_CHECK_DRAFT_FEATURE: &str = "AI Data Check Draft";

/// What a request naming no table it may read is refused with.
pub const CHOOSE_THE_TABLE: &str = "Choose the table the check reads.";
/// `DataCheckFromSentenceRefusal.noRule`.
pub const NO_RULE: &str = "Say the rule the check should hold to.";
/// `DataCheckFromSentenceRefusal.tableNotFound`.
pub const TABLE_NOT_FOUND: &str = "The table was not found.";
/// `DataCheckFromSentenceRefusal.engineNotChecked`.
pub const ENGINE_NOT_CHECKED: &str =
    "Data Observability does not run checks on this table's database.";
/// `DataCheckFromSentenceRefusal.answerNotACheck`.
pub const ANSWER_NOT_A_CHECK: &str =
    "The AI's answer was not a check. Say the rule another way, or write the check yourself.";
/// `DataCheckFromSentenceRefusal.queryNamesNoValue`.
pub const QUERY_NAMES_NO_VALUE: &str = "The AI's query does not name its number value. Say the rule another way, or write the check yourself.";
/// `DataCheckFromSentenceRefusal.pipelineNamesNoValue`.
pub const PIPELINE_NAMES_NO_VALUE: &str = "The AI's pipeline does not name its number value. Say the rule another way, or write the check yourself.";
/// `RULE_NOT_A_CHECK_REFUSAL`: the model said the rule cannot be checked with the table's
/// columns, and why, in the reader's language.
const RULE_NOT_A_CHECK: (&str, &str) = ("The rule could not be made a check: ", "");
/// `CHECK_NOT_WRITTEN_REFUSAL`: the model answered twice with something OneUptime cannot run;
/// the reason is OneUptime's own sentence for what was wrong with the last answer.
const CHECK_NOT_WRITTEN: (&str, &str) = (
    "OneUptime AI could not write a check OneUptime can run for that rule (",
    ") Say it another way, or write the check yourself.",
);

/// The English the Dashboard is read in by default (`DEFAULT_READER_LANGUAGE`).
const DEFAULT_READER_LANGUAGE: &str = "en";

/// The languages the Dashboard is read in, by code, with their English and their own names
/// (`SUPPORTED_DASHBOARD_LANGUAGES`).
const DASHBOARD_LANGUAGES: [(&str, &str, &str); 18] = [
    ("en", "English", "English"),
    ("de", "German", "Deutsch"),
    ("fr", "French", "Français"),
    ("es", "Spanish", "Español"),
    ("it", "Italian", "Italiano"),
    ("pt", "Portuguese", "Português"),
    ("nl", "Dutch", "Nederlands"),
    ("da", "Danish", "Dansk"),
    ("no", "Norwegian", "Norsk"),
    ("sv", "Swedish", "Svenska"),
    ("ru", "Russian", "Русский"),
    ("ja", "Japanese", "日本語"),
    ("ko", "Korean", "한국어"),
    ("zh-CN", "Chinese (Simplified)", "简体中文"),
    ("zh-TW", "Chinese (Traditional)", "繁體中文"),
    ("hi", "Hindi", "हिन्दी"),
    ("fa", "Persian", "فارسی"),
    ("ar", "Arabic", "العربية"),
];

/// A check of the table, for the person to review (`DataCheckSuggestion`).
#[derive(Debug, Clone, PartialEq)]
pub struct DataCheckSuggestion {
    /// Its name, in the reader's language.
    pub name: String,
    /// The query, or a MongoDB collection's pipeline as JSON.
    pub custom_sql: String,
    /// `Above` or `Below`.
    pub alert_condition: &'static str,
    /// The number it alerts past.
    pub alert_threshold: f64,
    /// What it counts, in the reader's language.
    pub explanation: String,
}

impl DataCheckSuggestion {
    /// As the route answers it.
    pub fn to_json(&self) -> Value {
        json!({
            "name": self.name,
            "customSql": self.custom_sql,
            "alertCondition": self.alert_condition,
            "alertThreshold": crate::data_observability::js::json_number(self.alert_threshold),
            "explanation": self.explanation,
        })
    }
}

/// What OneUptime AI is asked: its instructions, and the table and the rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckPrompt {
    /// The system message.
    pub system: String,
    /// The user message.
    pub user: String,
}

/// Whether `value` is a code the Dashboard is read in, exactly as it lists it
/// (`isReaderLanguage`): "de" is, "DE", "de-AT" and "German" are not.
pub fn is_reader_language(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|code| DASHBOARD_LANGUAGES.iter().any(|(known, ..)| *known == code))
}

/// The line that asks for the name, the explanation and an error's why in the reader's language
/// (`getCheckFromSentenceLanguageLine`): none for English, no language, or one the Dashboard is
/// not read in.
pub fn check_from_sentence_language_line(language: Option<&str>, engine: &str) -> Option<String> {
    let language = language?;
    if language == DEFAULT_READER_LANGUAGE {
        return None;
    }
    let (_, english_name, native_name) = DASHBOARD_LANGUAGES
        .iter()
        .find(|(code, ..)| *code == language)?;
    let query = if engine == "mongodb" {
        "the pipeline, with the fields as listed"
    } else {
        "the SQL, with the table and column names as listed"
    };
    Some(
        [
            format!("Write the name, the explanation and the why of an error in this language: {english_name}, {native_name}."),
            "It is the language the person who asked reads OneUptime in; the example below is in English only to show the shape.".to_string(),
            format!("Keep everything else exactly as asked: {query}; the JSON keys; and \"Above\" or \"Below\"."),
        ]
        .join(" "),
    )
}

/// MongoDB's prompt: a collection's fields, and an aggregation pipeline for an answer
/// (`buildPipelinePrompt`).
fn pipeline_prompt(
    sentence: &str,
    schema_name: &str,
    table_name: &str,
    columns: &[DataAssetColumn],
    language_line: Option<String>,
) -> CheckPrompt {
    let fields = columns
        .iter()
        .take(MAX_COLUMNS_SHOWN)
        .map(|column| format!("- {} {}", column.name, column.data_type))
        .collect::<Vec<_>>()
        .join("\n");
    let mut system = vec![
        "You turn a rule about a MongoDB collection, written in a sentence, into one data quality check.".to_string(),
        "Write ONE read-only aggregation pipeline, as a JSON array of stages, that ends in one document with a number named value: how many documents break the rule (or, when the rule is about a total or an average, that number itself).".to_string(),
        "Rules:".to_string(),
        "- It runs on the collection given: never $out, $merge, $function, $accumulator, $where or $lookup into another database.".to_string(),
        "- Read only the fields listed. A field may be missing or null in any document.".to_string(),
        r#"- End with {"$count": "value"}, or a $group or $project that names its number value."#.to_string(),
        r#"Answer with JSON only, no prose and no code fence: {"name": "a short name for the check", "pipeline": [the stages], "alertCondition": "Above" or "Below", "alertThreshold": a number, "explanation": "one sentence on what the pipeline counts"}."#.to_string(),
    ];
    system.extend(language_line);
    system.push(r#"For a rule that must never be broken, count the documents that break it and alert Above 0. Example: "orders never have a negative total" becomes {"name": "Orders with a negative total", "pipeline": [{"$match": {"total": {"$lt": 0}}}, {"$count": "value"}], "alertCondition": "Above", "alertThreshold": 0, "explanation": "Counts orders whose total is below zero."}"#.to_string());
    system.push(
        r#"If the sentence cannot be checked with the fields given, answer {"error": "why"}."#
            .to_string(),
    );
    let fields = if fields.is_empty() {
        "- (none known)".to_string()
    } else {
        fields
    };
    CheckPrompt {
        system: system.join("\n"),
        user: format!(
            "Collection: {table_name} (MongoDB, database {schema_name})\nFields:\n{fields}\n\nRule: {sentence}"
        ),
    }
}

/// What OneUptime AI is asked for the rule `sentence` about the table (`buildCheckFromSentencePrompt`):
/// refused with no rule, and for a name no query of `engine` can quote.
pub fn build_check_from_sentence_prompt(
    sentence: &str,
    engine: &str,
    schema_name: &str,
    table_name: &str,
    columns: &[DataAssetColumn],
    language: Option<&str>,
) -> Result<CheckPrompt, DbError> {
    let sentence = clamp_utf16(js_trim(sentence), MAX_SENTENCE_LENGTH);
    if sentence.is_empty() {
        return Err(DbError::BadData(NO_RULE.to_string()));
    }
    let language_line = check_from_sentence_language_line(language, engine);
    if engine == "mongodb" {
        return Ok(pipeline_prompt(
            &sentence,
            schema_name,
            table_name,
            columns,
            language_line,
        ));
    }
    let table = table_reference(engine, schema_name, table_name).map_err(DbError::BadData)?;
    let mut lines = Vec::new();
    for column in columns.iter().take(MAX_COLUMNS_SHOWN) {
        let name = quote_identifier(engine, &column.name).map_err(DbError::BadData)?;
        let not_null = if column.is_nullable { "" } else { " NOT NULL" };
        lines.push(format!("- {name} {}{not_null}", column.data_type));
    }
    let columns = if lines.is_empty() {
        "- (none known)".to_string()
    } else {
        lines.join("\n")
    };
    let dialect = if engine == "dataverse" {
        "- Write SQL for Microsoft Dataverse's TDS endpoint: SQL Server's T-SQL, read-only, with no WITH (common table expressions), no window functions (OVER) and no table hints. Start with SELECT.".to_string()
    } else {
        format!("- Write SQL for {engine}.")
    };
    let mut system = vec![
        "You turn a rule about a database table, written in a sentence, into one data quality check.".to_string(),
        "Write ONE read-only SQL query that returns a single number named value: how many rows break the rule (or, when the rule is about a total or an average, that number itself).".to_string(),
        "Rules:".to_string(),
        "- Start with SELECT or WITH. One statement only: no semicolons, no comments, never INSERT, UPDATE, DELETE, MERGE, DDL or a function that writes.".to_string(),
        format!("- Read only the table given, written exactly as {table}, and only the columns listed, quoted as listed."),
        dialect,
        "- Alias the number AS value.".to_string(),
        r#"Answer with JSON only, no prose and no code fence: {"name": "a short name for the check", "sql": "the query", "alertCondition": "Above" or "Below", "alertThreshold": a number, "explanation": "one sentence on what the query counts"}."#.to_string(),
    ];
    system.extend(language_line);
    system.push(r#"For a rule that must never be broken, count the rows that break it and alert Above 0. Example: "orders never have a negative total" becomes {"name": "Orders with a negative total", "sql": "SELECT COUNT(*) AS value FROM \"public\".\"orders\" WHERE \"total\" < 0", "alertCondition": "Above", "alertThreshold": 0, "explanation": "Counts orders whose total is below zero."}"#.to_string());
    system.push(
        r#"If the sentence cannot be checked with the columns given, answer {"error": "why"}."#
            .to_string(),
    );
    Ok(CheckPrompt {
        system: system.join("\n"),
        user: format!("Table: {table} ({engine})\nColumns:\n{columns}\n\nRule: {sentence}"),
    })
}

/// `text` without `prefix`, matched in ASCII's case only, as a pattern with `/i` and no `u` does.
fn strip_prefix_ascii_case<'t>(text: &'t str, prefix: &str) -> Option<&'t str> {
    let head = text.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| text.get(prefix.len()..))
        .flatten()
}

/// The model's answer as a JSON object (`readJson`): trimmed, out of a code fence, from its
/// first `{` to its last `}`.
fn read_json(text: &str) -> Result<Vec<(String, JsonNode)>, String> {
    let mut trimmed = js_trim(text);
    // `/^```(?:json)?\s*/i`
    if let Some(rest) = trimmed.strip_prefix("```") {
        trimmed = strip_prefix_ascii_case(rest, "json")
            .unwrap_or(rest)
            .trim_start_matches(is_js_white_space);
    }
    // `/\s*```$/`
    if let Some(rest) = trimmed.strip_suffix("```") {
        trimmed = rest.trim_end_matches(is_js_white_space);
    }
    let (Some(start), Some(end)) = (trimmed.find('{'), trimmed.rfind('}')) else {
        return Err(ANSWER_NOT_A_CHECK.to_string());
    };
    if end <= start {
        return Err(ANSWER_NOT_A_CHECK.to_string());
    }
    match trimmed.get(start..=end).and_then(json_text::parse) {
        Some(JsonNode::Record(fields)) => Ok(fields),
        _ => Err(ANSWER_NOT_A_CHECK.to_string()),
    }
}

/// A field of the answer.
fn field<'a>(answer: &'a [(String, JsonNode)], name: &str) -> Option<&'a JsonNode> {
    answer
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value)
}

/// A field of the answer, where it is text.
fn text_field<'a>(answer: &'a [(String, JsonNode)], name: &str) -> Option<&'a str> {
    match field(answer, name) {
        Some(JsonNode::Text(text)) => Some(text),
        _ => None,
    }
}

/// `String(value)` of an array's item, as `Array.prototype.join` writes it.
fn joined_text(node: &JsonNode) -> String {
    match node {
        JsonNode::Null => String::new(),
        JsonNode::Bool(value) => value.to_string(),
        JsonNode::Number(number) => js_number_text(*number),
        JsonNode::Text(text) => text.clone(),
        JsonNode::List(items) => items.iter().map(joined_text).collect::<Vec<_>>().join(","),
        JsonNode::Record(_) => "[object Object]".to_string(),
    }
}

/// `Number(value)`: NaN for a field that is not there.
fn js_number_of(node: Option<&JsonNode>) -> f64 {
    match node {
        None | Some(JsonNode::Record(_)) => f64::NAN,
        Some(JsonNode::Null) => 0.0,
        Some(JsonNode::Bool(value)) => f64::from(u8::from(*value)),
        Some(JsonNode::Number(number)) => *number,
        Some(JsonNode::Text(text)) => string_to_number(text),
        Some(list @ JsonNode::List(_)) => string_to_number(&joined_text(list)),
    }
}

/// The last value of `name` in an object (`JSON.parse` keeps the last duplicate key).
fn record_field<'a>(fields: &'a [(String, JsonNode)], name: &str) -> Option<&'a JsonNode> {
    fields
        .iter()
        .rfind(|(key, _)| key == name)
        .map(|(_, value)| value)
}

/// Whether `node` is an object with top-level key `name`.
fn record_has_key(node: &JsonNode, name: &str) -> bool {
    matches!(node, JsonNode::Record(fields) if record_field(fields, name).is_some())
}

/// Whether a `$project` entry excludes its field (`0` or `false`).
fn is_project_exclusion(node: &JsonNode) -> bool {
    matches!(node, JsonNode::Bool(false))
        || matches!(node, JsonNode::Number(value) if *value == 0.0)
}

/// Whether every field named by a `$project` stage is an exclusion (`0` or `false`), so other
/// fields produced earlier in the pipeline pass through unchanged.
fn is_exclusion_only_projection(fields: &[(String, JsonNode)]) -> bool {
    let mut effective: HashMap<&str, &JsonNode> = HashMap::new();
    for (key, value) in fields {
        effective.insert(key.as_str(), value);
    }
    !effective.is_empty() && effective.values().all(|value| is_project_exclusion(value))
}

/// Whether a MongoDB aggregation pipeline produces a top-level `value` field in its output
/// documents (#15807): its producing stage is `{"$count": "value"}`, or a `$group`, `$project`,
/// `$addFields`, `$set`, `$replaceRoot` or `$replaceWith` that names `value` at the top of what
/// it produces, followed only by shape-keeping stages (`$match`, `$sort`, `$limit`, `$skip`, or
/// an `$addFields`/`$set`/exclusion-only `$project` that leaves `value` intact).
///
/// Node's guard (`JSON.stringify(stages).includes('"value"')`) passed any pipeline holding the
/// string `"value"` anywhere (for example `[{"$match": {"kind": "value"}}, {"$count": "n"}]`),
/// whose result documents have no `value` key for a MongoDB custom check to read.
fn pipeline_produces_value(stages: &JsonNode) -> bool {
    let JsonNode::List(stages) = stages else {
        return false;
    };
    for stage in stages.iter().rev() {
        let JsonNode::Record(fields) = stage else {
            return false;
        };
        let [(op, body)] = fields.as_slice() else {
            return false;
        };
        match op.as_str() {
            "$match" | "$sort" | "$limit" | "$skip" => continue,
            "$count" => return matches!(body, JsonNode::Text(name) if name == "value"),
            "$group" => return record_has_key(body, "value"),
            "$addFields" | "$set" => {
                let JsonNode::Record(_) = body else {
                    return false;
                };
                if record_has_key(body, "value") {
                    return true;
                }
            }
            "$project" => {
                let JsonNode::Record(spec) = body else {
                    return false;
                };
                match record_field(spec, "value") {
                    Some(value) => return !is_project_exclusion(value),
                    None if is_exclusion_only_projection(spec) => continue,
                    None => return false,
                }
            }
            "$replaceRoot" => {
                let JsonNode::Record(spec) = body else {
                    return false;
                };
                return record_field(spec, "newRoot")
                    .is_some_and(|root| record_has_key(root, "value"));
            }
            "$replaceWith" => return record_has_key(body, "value"),
            _ => return false,
        }
    }
    false
}

/// A pipeline answer, as a MongoDB custom check holds it: JSON text, read-only, naming its value
/// (`readPipelineAnswer`).
fn read_pipeline_answer(answer: &[(String, JsonNode)]) -> Result<String, String> {
    let text = match field(answer, "pipeline") {
        Some(JsonNode::Text(text)) => text.clone(),
        // `JSON.stringify(pipeline ?? "")`
        None | Some(JsonNode::Null) => json_text::stringify(&JsonNode::Text(String::new())),
        Some(other) => json_text::stringify(other),
    };
    check_mongo_pipeline(&text)?;
    // `JSON.stringify(stages)`: the stages as JavaScript writes them back, keys in their order.
    let parsed = json_text::parse(js_trim(&text)).ok_or_else(|| ANSWER_NOT_A_CHECK.to_string())?;
    if !pipeline_produces_value(&parsed) {
        return Err(PIPELINE_NAMES_NO_VALUE.to_string());
    }
    Ok(json_text::stringify(&parsed))
}

/// Whether a query names its number value: `AS value`, in any ASCII case, bare or in its quotes
/// (`"value"`, `` `value` ``, `[value]`), with JavaScript's white space before it.
///
/// Node's guard, `/\bAS\s+["`[]?value["`\]]?/i`, also took a name that only starts with
/// `value` (`AS valueOf`, `AS values`, `AS "value_count"`), whose check is then never read: a
/// check's result is read by its `value` column. Here the name is `value` itself.
fn names_its_value(sql: &str) -> bool {
    let bytes = sql.as_bytes();
    let is_word = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_';
    sql.char_indices().any(|(at, _)| {
        let starts_a_word = at == 0 || bytes.get(at - 1).is_none_or(|before| !is_word(*before));
        let Some(rest) = sql
            .get(at..)
            .filter(|_| starts_a_word)
            .and_then(|rest| strip_prefix_ascii_case(rest, "as"))
        else {
            return false;
        };
        let after = rest.trim_start_matches(is_js_white_space);
        if after.len() == rest.len() {
            return false;
        }
        let quoted = |closer: char| (after.get(1..).unwrap_or_default(), Some(closer));
        let (name, closer) = match after.as_bytes().first() {
            Some(b'"') => quoted('"'),
            Some(b'`') => quoted('`'),
            Some(b'[') => quoted(']'),
            _ => (after, None),
        };
        let Some(end) = strip_prefix_ascii_case(name, "value") else {
            return false;
        };
        match closer {
            Some(closer) => end.starts_with(closer),
            None => end.as_bytes().first().is_none_or(|next| !is_word(*next)),
        }
    })
}

/// The why of the model's refusal, as `RULE_NOT_A_CHECK_REFUSAL` says it.
fn rule_not_a_check(reason: &str) -> String {
    format!("{}{reason}{}", RULE_NOT_A_CHECK.0, RULE_NOT_A_CHECK.1)
}

/// Whether `message` is the model's refusal of the rule (`readRefusalValues` of
/// `RULE_NOT_A_CHECK_REFUSAL`): its words, then a why.
fn is_rule_not_a_check(message: &str) -> bool {
    js_trim(message)
        .strip_prefix(RULE_NOT_A_CHECK.0)
        .is_some_and(|reason| !reason.is_empty())
}

/// The model's answer, as a check to review (`readCheckSuggestion`): refused unless it is one a
/// Custom SQL check may be - for MongoDB, a custom pipeline. An answer that names no check is
/// named by the rule as the person wrote it.
pub fn read_check_suggestion(
    text: &str,
    engine: Option<&str>,
    sentence: Option<&str>,
) -> Result<DataCheckSuggestion, String> {
    let answer = read_json(text)?;
    if let Some(why) = text_field(&answer, "error") {
        let why = js_trim(why);
        if !why.is_empty() {
            return Err(rule_not_a_check(&clamp_utf16(why, MAX_EXPLANATION_LENGTH)));
        }
    }
    let custom_sql = if engine == Some("mongodb") {
        read_pipeline_answer(&answer)?
    } else {
        let dialect = engine
            .map(SqlReadOnlyDialect::from_engine)
            .unwrap_or(SqlReadOnlyDialect::Generic);
        let sql =
            check_custom_sql_for_dialect(text_field(&answer, "sql").unwrap_or_default(), dialect)?;
        if engine == Some("dataverse") && starts_with_with(sql) {
            return Err(DATAVERSE_NO_WITH_MESSAGE.to_string());
        }
        if !names_its_value(sql) {
            return Err(QUERY_NAMES_NO_VALUE.to_string());
        }
        sql.to_string()
    };
    let alert_condition = if text_field(&answer, "alertCondition") == Some("Below") {
        "Below"
    } else {
        "Above"
    };
    let threshold = js_number_of(field(&answer, "alertThreshold"));
    // `(sentence || "").slice(0, 1000).replace(/\s+/g, " ").trim()`
    let as_written = clamp_utf16(sentence.unwrap_or_default(), MAX_SENTENCE_LENGTH)
        .split(is_js_white_space)
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let named = clamp_utf16(
        js_trim(text_field(&answer, "name").unwrap_or_default()),
        MAX_NAME_LENGTH,
    )
    .into_owned();
    let name = if !named.is_empty() {
        named
    } else if !as_written.is_empty() {
        clamp_utf16(&as_written, MAX_NAME_LENGTH).into_owned()
    } else {
        "Rule from a sentence".to_string()
    };
    Ok(DataCheckSuggestion {
        name,
        custom_sql,
        alert_condition,
        alert_threshold: if threshold.is_finite() {
            threshold
        } else {
            0.0
        },
        explanation: clamp_utf16(
            js_trim(text_field(&answer, "explanation").unwrap_or_default()),
            MAX_EXPLANATION_LENGTH,
        )
        .into_owned(),
    })
}

/// A table's row, as the draft reads it: its schema, name, columns and database.
type AssetRow = (Option<String>, Option<String>, Option<Value>, Option<Uuid>);

/// What a check from a sentence is drafted for.
#[derive(Debug, Clone)]
pub struct CheckFromSentence<'a> {
    /// The project.
    pub project_id: Uuid,
    /// Who asked.
    pub user_id: Option<Uuid>,
    /// The table.
    pub data_asset_id: Uuid,
    /// The rule, as the person wrote it.
    pub sentence: &'a str,
    /// The language the person reads OneUptime in; none, or one OneUptime is not read in, is
    /// English.
    pub language: Option<&'a str>,
}

/// A check of the table from the rule, for the person to review (`DataCheckFromSentence.draft`):
/// the model is asked once, and once more told why its answer could not be a check, before
/// saying it could not write one. Refused while AI is off for the project, before a token is
/// spent.
pub async fn draft_check_from_sentence(
    llm: &dyn ProjectLlm,
    pool: &PgPool,
    request: &CheckFromSentence<'_>,
) -> Result<DataCheckSuggestion, DbError> {
    llm.assert_project_ai_enabled(request.project_id).await?;
    let asset: Option<AssetRow> = sqlx::query_as(
        r#"SELECT "schemaName", "name", "columns", "dataStoreId" FROM "DataAsset"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(request.data_asset_id)
    .bind(request.project_id)
    .fetch_optional(pool)
    .await
    .map_err(db)?;
    let Some((schema_name, Some(table_name), columns, Some(data_store_id))) =
        asset.filter(|(_, name, ..)| name.as_deref().is_some_and(|name| !name.is_empty()))
    else {
        return Err(DbError::BadData(TABLE_NOT_FOUND.to_string()));
    };
    let kind: Option<Option<String>> = sqlx::query_scalar(
        r#"SELECT "kind" FROM "DataStore"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(data_store_id)
    .bind(request.project_id)
    .fetch_optional(pool)
    .await
    .map_err(db)?;
    let Some(engine) = collector_engine_of_kind(kind.flatten().as_deref()) else {
        return Err(DbError::BadData(ENGINE_NOT_CHECKED.to_string()));
    };
    let prompt = build_check_from_sentence_prompt(
        request.sentence,
        engine,
        schema_name.as_deref().unwrap_or_default(),
        &table_name,
        &read_data_asset_columns(columns.as_ref()),
        request.language,
    )?;
    let mut messages = vec![
        LLMMessage::system(prompt.system),
        LLMMessage::user(prompt.user),
    ];
    let mut last_error = String::new();
    for _attempt in 0..MAX_ATTEMPTS {
        let mut call = AiLogRequest::new(
            request.project_id,
            AI_DATA_CHECK_DRAFT_FEATURE,
            messages.clone(),
        );
        call.user_id = request.user_id;
        call.max_tokens = Some(MAX_OUTPUT_TOKENS);
        call.temperature = Some(TEMPERATURE);
        // The person waits on the page: one attempt, within the proxy's budget.
        call.request_timeout_in_ms = Some(INTERACTIVE_AI_GENERATION_TIMEOUT_MS);
        call.request_retries = Some(0);
        // The rule and the table's columns may name the business: no previews kept.
        call.store_content_previews = false;
        let content = llm.execute_with_logging(call).await?.content;
        match read_check_suggestion(&content, Some(engine), Some(request.sentence)) {
            Ok(suggestion) => return Ok(suggestion),
            Err(error) => {
                // A rule that cannot be checked with these columns is the answer, not a mistake.
                if is_rule_not_a_check(&error) {
                    return Err(DbError::BadData(error));
                }
                messages.push(LLMMessage::assistant(content, None));
                messages.push(LLMMessage::user(format!(
                    "That cannot be a check: {error} Answer again with the JSON only."
                )));
                last_error = error;
            }
        }
    }
    Err(DbError::BadData(format!(
        "{}{last_error}{}",
        CHECK_NOT_WRITTEN.0, CHECK_NOT_WRITTEN.1
    )))
}

/// What `checks/suggest` asks of its caller first (`OPERATE_PERMISSIONS`): a member of the
/// project who may operate Data Observability, while the server has it on.
static CHECK_SUGGEST: &Unserved = &DO_OPERATE;

/// `POST /data-observability/checks/suggest`: a check of the body's `dataAssetId` from its
/// `sentence`, in its `language` where that is one the Dashboard is read in. Answered as not
/// served by a server whose platform has no OneUptime AI to ask.
pub async fn post_check_suggest(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(params): Path<HashMap<String, String>>,
    body: Bytes,
) -> Response {
    let call = match Call::begin(CHECK_SUGGEST, &state, &headers, &params, &body).await {
        Ok(call) => call,
        Err(refused) => return refused,
    };
    let Some(llm) = state.project_llm.clone() else {
        return CHECK_SUGGEST
            .answer_with_state(&state, &headers, &params, &call.body)
            .await;
    };
    answer(suggest(&call, llm.as_ref()).await, request_id_of(&headers))
}

/// The route's work, once its caller may ask.
async fn suggest(call: &Call, llm: &dyn ProjectLlm) -> Result<Value, DbError> {
    let data_asset_id = call.body_id("dataAssetId", CHOOSE_THE_TABLE)?;
    assert_can_read_table(&call.service, call.project_id, data_asset_id, &call.props).await?;
    let language = call
        .body
        .get("language")
        .filter(|language| is_reader_language(language))
        .and_then(Value::as_str);
    let user_id = call
        .props
        .user_id
        .as_deref()
        .and_then(|id| Uuid::parse_str(id).ok());
    let suggestion = draft_check_from_sentence(
        llm,
        &call.pool,
        &CheckFromSentence {
            project_id: call.project_id,
            user_id,
            data_asset_id,
            sentence: call
                .body
                .get("sentence")
                .and_then(Value::as_str)
                .unwrap_or_default(),
            language,
        },
    )
    .await?;
    Ok(suggestion.to_json())
}

#[cfg(test)]
mod tests;
