//! Custom data types drafted by OneUptime AI: from a person's sentence (`DataTypeFromSentence`),
//! and discovered from unplaced fields across stores (`DataTypeDiscovery`, `DataTypeDraftPrompt`,
//! #10371, at `9d77202ce4e`).

use super::call::{ask_within, CallRequest, Feature, RunBounds};
use super::data::Data;
use super::input::{
    customer_text, data_type_names, Marks, Prompt, MAX_ISSUE_VALUE_LENGTH, MAX_WORD_LENGTH,
};
use super::plan::{ProposalKind, Work};
use super::proposals::plan_fingerprint;
use super::strict_answer::{read_strict_answer, Shape, WhenTooLong};
use crate::data_observability::data_type_catalog::DATA_TYPE_CATALOG;
use crate::data_security::data_type_candidates::{
    find_data_type_candidates, CandidateInputField, DataTypeCandidate, DataTypeCandidateField,
};
use crate::data_security::data_type_proposal::{
    check_data_type_draft, narrow_data_type_draft, read_data_type_draft, DataTypeDraft,
    DataTypeDraftProblem, DataTypeDropReason, DataTypeGroupField, DataTypeProposalPlan,
    ALL_DATA_CATEGORIES, ALL_DATA_SENSITIVITIES, DROPPED_DATA_TYPE_COOLDOWN_DAYS,
    MAX_DRAFT_DESCRIPTION_LENGTH, MAX_DRAFT_NAME_LENGTH, MAX_DRAFT_PATTERN_LENGTH,
    MAX_DRAFT_REASON_LENGTH, MAX_DRAFT_WORDS, MAX_PLAN_FIELDS, PROVING_HOURS,
};
use crate::data_security::data_type_proving::{finish_proofs, start_proving};
use crate::data_security::field_suggestion_state::{
    get_field_answer_key, keep_standing_answers, read_field_suggestion_state,
};
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_ai::ProjectLlm;
use ou_data_classifier::custom_data_type_detector::CustomDataTypeValidator;
use ou_data_classifier::field_name_hints::split_field_name;
use ou_data_classifier::js::JsString;
use ou_data_classifier::unplaced_fields::{
    is_value_shape, UnplacedField, MAX_FIELD_NEIGHBOURS, MAX_FIELD_SHAPES, MAX_NEIGHBOUR_LENGTH,
    MAX_UNPLACED_LOCATION_LENGTH,
};
use ou_database_agent::js::{js_trim, utf16_prefix};
use ou_db_pg::{find_table, DbError, InteractionProps};
use ou_workers::executors::support::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::HashSet;
use uuid::Uuid;

/// Interactive generation timeout (`INTERACTIVE_AI_GENERATION_TIMEOUT_IN_MS`, 55 seconds).
const INTERACTIVE_AI_GENERATION_TIMEOUT_IN_MS: u64 = 55_000;
/// Most fields of a group sent to `DraftDataTypes` (`MAX_DATA_TYPE_GROUP_FIELDS`).
pub const MAX_DATA_TYPE_GROUP_FIELDS: usize = 30;
/// Most known data type names sent (`MAX_KNOWN_DATA_TYPE_NAMES`).
pub const MAX_KNOWN_DATA_TYPE_NAMES: usize = 400;
/// Most example shapes accepted (`MAX_DATA_TYPE_EXAMPLE_SHAPES`).
pub const MAX_DATA_TYPE_EXAMPLE_SHAPES: usize = 10;
/// Longest description sentence (`MAX_DATA_TYPE_SENTENCE_LENGTH`).
pub const MAX_DATA_TYPE_SENTENCE_LENGTH: usize = 1_000;
/// Shortest description sentence (`MIN_DESCRIBE_SENTENCE_LENGTH`).
pub const MIN_DESCRIBE_SENTENCE_LENGTH: usize = 3;
/// Longest previous pattern sent on retry (`MAX_PREVIOUS_PATTERN_LENGTH`).
const MAX_PREVIOUS_PATTERN_LENGTH: usize = 500;
/// Completion token limit (`DESCRIBE_DATA_TYPE_MAX_COMPLETION_TOKENS` / `DATA_TYPE_DRAFT_MAX_COMPLETION_TOKENS`).
pub const DATA_TYPE_DRAFT_MAX_COMPLETION_TOKENS: u32 = 1_500;
/// Timeout for autonomous discovery (`DATA_TYPE_DRAFT_TIMEOUT_IN_MS`).
pub const DATA_TYPE_DRAFT_TIMEOUT_IN_MS: u64 = 90_000;
/// Max attempts per draft (`DATA_TYPE_DRAFT_ATTEMPTS` / `DESCRIBE_DATA_TYPE_ATTEMPTS`).
pub const DATA_TYPE_DRAFT_ATTEMPTS: usize = 2;
/// Most groups drafted in one discovery run (`MAX_DRAFTS_PER_RUN`).
pub const MAX_DRAFTS_PER_RUN: usize = 3;
/// Most stores read in one discovery run (`MAX_DISCOVERY_STORES`).
pub const MAX_DISCOVERY_STORES: i64 = 500;
/// Most existing proposals read to deduplicate (`MAX_DRAFTS_READ`).
const MAX_DRAFTS_READ: i64 = 1_000;

/// Exact refusal messages matching `DataTypeFromSentence.ts`.
pub const DESCRIBE_SENTENCE_MISSING_MESSAGE: &str = "Describe the data type in a sentence, such as: our employee IDs look like EMP-123456, sometimes without the dash.";
/// Exact refusal when sentence exceeds 1,000 characters.
pub const DESCRIBE_SENTENCE_TOO_LONG_MESSAGE: &str =
    "Describe the data type in at most 1,000 characters.";
/// Exact refusal when example shapes contain non-shapes.
pub const DESCRIBE_EXAMPLES_NOT_SHAPES_MESSAGE: &str = "Only the shapes of your examples are sent, such as AAA-999999 for EMP-123456. Reload the page and try again.";
/// Exact refusal when AI did not return JSON matching the schema.
pub const DESCRIBE_NO_ANSWER_MESSAGE: &str =
    "OneUptime AI did not answer with a data type. Try again, or describe it differently.";
/// Exact refusal when neither attempt produced a usable regex.
pub const DESCRIBE_UNUSABLE_MESSAGE: &str = "OneUptime AI could not write a pattern OneUptime can run for that description. Describe it differently, or write the pattern yourself.";

const UNUSABLE_DRAFT_WORDS: &str =
    "its category, sensitivity or checksum is not one of those listed, or it has no name or pattern";

/// `unplacedFieldFacts`: serializes an unplaced field into AI prompt `Data` (shared by
/// `SuggestFieldTypes` and `DraftDataTypes`).
pub fn unplaced_field_facts(
    field: &UnplacedField,
    reference: Option<&str>,
    index: usize,
    marks: &mut Marks,
) -> Vec<(String, Data)> {
    let path = format!("fields[{index}]");
    let location = customer_text(
        Some(field.location.as_str()),
        MAX_UNPLACED_LOCATION_LENGTH,
        &format!("{path}.location"),
        marks,
    );
    let kind = customer_text(
        Some(field.location_kind.as_str()),
        MAX_WORD_LENGTH,
        &format!("{path}.kind"),
        marks,
    );
    let neighbours: Vec<String> = field
        .neighbours
        .iter()
        .take(MAX_FIELD_NEIGHBOURS)
        .enumerate()
        .map(|(n, name)| {
            customer_text(
                Some(name.as_str()),
                MAX_NEIGHBOUR_LENGTH,
                &format!("{path}.neighbours[{n}]"),
                marks,
            )
        })
        .collect();
    let shapes: Vec<Data> = field
        .shapes
        .iter()
        .take(MAX_FIELD_SHAPES)
        .map(|s| Data::List(vec![Data::text(s.shape.as_str()), Data::Number(s.share)]))
        .collect();
    let mut entries = Vec::new();
    if let Some(ref_id) = reference {
        entries.push(("ref".to_string(), Data::text(ref_id)));
    }
    entries.push(("location".to_string(), Data::text(location)));
    entries.push(("kind".to_string(), Data::text(kind)));
    entries.push(("neighbours".to_string(), Data::texts(&neighbours)));
    entries.push(("shapes".to_string(), Data::List(shapes)));
    #[allow(clippy::cast_precision_loss)]
    entries.push(("values".to_string(), Data::Number(field.value_count as f64)));
    entries.push((
        "averageLength".to_string(),
        Data::Number(field.average_length),
    ));
    entries
}

/// Retry feedback passed to the second drafting attempt (`AiDataTypeDraftRetry`).
#[derive(Debug, Clone)]
pub struct DraftRetry {
    /// Previous pattern text.
    pub pattern: String,
    /// Why it was rejected (`draft_problem_words`).
    pub problem: &'static str,
}

/// `DRAFT_PROBLEM_WORDS`.
pub fn draft_problem_words(problem: DataTypeDraftProblem) -> &'static str {
    match problem {
        DataTypeDraftProblem::PatternUnusable => {
            "it does not compile, cannot run in linear time, uses a backreference or a lookaround, or matches empty text"
        }
        DataTypeDraftProblem::FindsPlainWords => {
            "it matches plain words, so it would match words everywhere"
        }
        DataTypeDraftProblem::MissesItsShapes => {
            "it matches none of the shapes of the values it was written for"
        }
    }
}

fn how_to_draft() -> String {
    let category_words = ALL_DATA_CATEGORIES
        .iter()
        .map(|c| format!("\"{c}\""))
        .collect::<Vec<_>>()
        .join(", ");
    let sensitivity_words = ALL_DATA_SENSITIVITIES
        .iter()
        .map(|s| format!("\"{s}\""))
        .collect::<Vec<_>>()
        .join(", ");
    let validator_words = CustomDataTypeValidator::ALL
        .iter()
        .map(|v| format!("\"{}\"", v.as_str()))
        .collect::<Vec<_>>()
        .join(", ");
    [
        "A draft has these fields:",
        "- name: what the company would call it, in English, at most 60 characters, such as \"Insurance policy number\".",
        "- description: one sentence of what it is and what it looks like, its example written as a shape, such as AA-9999999.",
        &format!("- category: one of {category_words}."),
        &format!("- sensitivity: one of {sensitivity_words}. Restricted where a leak harms people (health, government and financial account identifiers); Confidential for an identifier of a person, a customer or their contract; Internal for the business's own."),
        "- pattern: a JavaScript regular expression for one value, without slashes or flags. A shape's A is [A-Z], its a is [a-z], its 9 is \\d, any other character is itself; a separator only some shapes write is optional; a count is exact where the shapes agree and a range where they differ. Begin and end with \\b where the value begins and ends with a letter or a digit. It must never match empty text, use no backreference and no lookaround, and match no plain word, date or amount.",
        "- ignoreCase: true only when the case of its letters does not matter.",
        "- keywords: at most 5 lower-case words that, near a value, say it is this data, such as \"policy\".",
        "- nameHints: at most 8 field names that hold it, in lower-case words with spaces between them, such as \"policy no\" for policy_no.",
        &format!("- validator: one of {validator_words}; not \"None\" only when a check digit of that kind is all but certain."),
        "",
        "Answer with JSON only, no other text, in this form:",
        "{\"dataType\":{\"name\":\"...\",\"description\":\"...\",\"category\":\"...\",\"sensitivity\":\"...\",\"pattern\":\"...\",\"ignoreCase\":false,\"keywords\":[\"...\"],\"nameHints\":[\"...\"],\"validator\":\"None\"},\"reason\":\"one sentence of at most 30 words\"}",
        "or, when there is no data type of the company's own to draft:",
        "{\"dataType\":null,\"reason\":\"one sentence of at most 30 words\"}",
        "The reason says what in the names and the shapes points to your answer.",
        "",
        "previousDraft, when present, is your last answer's pattern and why it could not be used: write a pattern without that problem.",
    ]
    .join("\n")
}

/// `DRAFT_DATA_TYPE_SYSTEM_PROMPT`.
pub fn draft_data_type_system_prompt() -> String {
    [
        "You draft data types for OneUptime Data Security: the kinds of sensitive data a company has of its own - a customer number, a policy number, a patient reference, an employee ID - that no built-in detector knows.",
        "",
        "The user message is one JSON value of data: a group of fields, in several of the company's data stores, that no detector could place and that look like one kind of value. For each field it gives the kind of store it is in, its location, the names of the fields beside it, and the shapes of its values - every letter written as a (lower case) or A (upper case), every digit as 9, every other character as it is - with the share of the values that has each shape. It never holds a value. knownDataTypes lists the data types OneUptime already knows, by name.",
        "",
        "Decide whether the group holds one kind of sensitive data of the company's own: an identifier of a person, a customer, a patient, an employee, a contract or an account, or a secret. Answer dataType null when it holds one of the knownDataTypes, or nothing anyone protects: a product code, an order or tracking number, a version, a measurement, a status.",
        "",
        "Otherwise draft it from the field names and the shapes.",
        "",
        &how_to_draft(),
    ]
    .join("\n")
}

/// `DESCRIBE_DATA_TYPE_SYSTEM_PROMPT`.
pub fn describe_data_type_system_prompt() -> String {
    [
        "You draft one data type for OneUptime Data Security from a person's description: a kind of sensitive data their company has of its own, such as an employee ID or a policy number.",
        "",
        "The user message is one JSON value of data: the person's description in their own words, and the shapes of their examples, if they gave any - every letter written as a (lower case) or A (upper case), every digit as 9, every other character as it is. The examples themselves are never sent. knownDataTypes lists the data types OneUptime already knows, by name.",
        "",
        "Draft the data type the description asks for. Take the literal parts from the description, such as a prefix it names (EMP-), and the rest from the shapes: lengths, letters, digits, a separator only some examples write. The pattern must find every example the shapes stand for. Answer dataType null only when the description names no kind of data, or names one of the knownDataTypes exactly.",
        "",
        &how_to_draft(),
    ]
    .join("\n")
}

fn previous_draft_facts(retry: Option<&DraftRetry>, marks: &mut Marks) -> Option<Data> {
    let retry = retry?;
    let pattern = customer_text(
        Some(retry.pattern.as_str()),
        MAX_PREVIOUS_PATTERN_LENGTH,
        "previousDraft.pattern",
        marks,
    );
    let problem = utf16_prefix(retry.problem, MAX_ISSUE_VALUE_LENGTH).to_string();
    Some(Data::Object(vec![
        ("pattern".to_string(), Data::text(pattern)),
        ("problem".to_string(), Data::text(problem)),
    ]))
}

/// `buildDraftDataTypePrompt`.
pub fn build_draft_data_type_prompt(
    fields: &[(&str, &UnplacedField)],
    store_count: usize,
    known_data_types: &[String],
    retry: Option<&DraftRetry>,
) -> Prompt {
    let mut marks = Marks::default();
    let field_items: Vec<Data> = fields
        .iter()
        .take(MAX_DATA_TYPE_GROUP_FIELDS)
        .enumerate()
        .map(|(index, (store_kind, field))| {
            let store = customer_text(
                Some(*store_kind),
                MAX_WORD_LENGTH,
                &format!("fields[{index}].store"),
                &mut marks,
            );
            let mut entries = vec![("store".to_string(), Data::text(store))];
            entries.extend(unplaced_field_facts(field, None, index, &mut marks));
            Data::Object(entries)
        })
        .collect();
    let known = data_type_names(
        &known_data_types[..known_data_types.len().min(MAX_KNOWN_DATA_TYPE_NAMES)],
        "knownDataTypes",
        &mut marks,
    );
    let prev = previous_draft_facts(retry, &mut marks);
    #[allow(clippy::cast_precision_loss)]
    let facts = Data::without_empty(vec![
        ("stores", Some(Data::Number(store_count as f64))),
        ("fields", Some(Data::List(field_items))),
        ("knownDataTypes", Some(Data::texts(&known))),
        ("previousDraft", prev),
    ]);
    Prompt::new(&draft_data_type_system_prompt(), facts, &marks)
}

/// `buildDescribeDataTypePrompt`.
pub fn build_describe_data_type_prompt(
    sentence: &str,
    example_shapes: &[String],
    known_data_types: &[String],
    retry: Option<&DraftRetry>,
) -> Prompt {
    let mut marks = Marks::default();
    let mut shapes: Vec<String> = Vec::new();
    for shape in example_shapes {
        if shapes.len() >= MAX_DATA_TYPE_EXAMPLE_SHAPES {
            break;
        }
        if is_value_shape(shape) && !shapes.contains(shape) {
            shapes.push(shape.clone());
        }
    }
    let description = customer_text(
        Some(sentence),
        MAX_DATA_TYPE_SENTENCE_LENGTH,
        "description",
        &mut marks,
    );
    let known = data_type_names(
        &known_data_types[..known_data_types.len().min(MAX_KNOWN_DATA_TYPE_NAMES)],
        "knownDataTypes",
        &mut marks,
    );
    let prev = previous_draft_facts(retry, &mut marks);
    let facts = Data::without_empty(vec![
        ("description", Some(Data::text(description))),
        ("exampleShapes", Some(Data::texts(&shapes))),
        ("knownDataTypes", Some(Data::texts(&known))),
        ("previousDraft", prev),
    ]);
    Prompt::new(&describe_data_type_system_prompt(), facts, &marks)
}

/// `DATA_TYPE_DRAFT_ANSWER`.
pub fn data_type_draft_answer_shape() -> Shape {
    let draft = Shape::Object(vec![
        ("name", Shape::text(MAX_DRAFT_NAME_LENGTH).one_line()),
        (
            "description",
            Shape::optional(Shape::nullable(
                Shape::text(MAX_DRAFT_DESCRIPTION_LENGTH).one_line(),
            )),
        ),
        ("category", Shape::text(100)),
        ("sensitivity", Shape::text(50)),
        (
            "pattern",
            Shape::Text {
                max_length: MAX_DRAFT_PATTERN_LENGTH,
                when_too_long: WhenTooLong::Refuse,
                is_one_line: false,
                one_of: None,
            },
        ),
        ("ignoreCase", Shape::optional(Shape::nullable(Shape::Flag))),
        (
            "keywords",
            Shape::optional(Shape::nullable(Shape::list(
                Shape::text(100).one_line(),
                MAX_DRAFT_WORDS,
            ))),
        ),
        (
            "nameHints",
            Shape::optional(Shape::nullable(Shape::list(
                Shape::text(100).one_line(),
                MAX_DRAFT_WORDS,
            ))),
        ),
        (
            "validator",
            Shape::optional(Shape::nullable(Shape::text(20))),
        ),
    ]);
    Shape::Object(vec![
        ("dataType", Shape::nullable(draft)),
        (
            "reason",
            Shape::optional(Shape::nullable(
                Shape::text(MAX_DRAFT_REASON_LENGTH).one_line(),
            )),
        ),
    ])
}

/// Parsed answer from `readDataTypeDraftAnswer`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DataTypeDraftAnswer {
    /// Usable draft object.
    Draft {
        /// Parsed draft.
        draft: DataTypeDraft,
        /// AI reason.
        reason: String,
    },
    /// Model explicitly said `dataType: null`.
    None {
        /// AI reason.
        reason: String,
    },
    /// Model returned a `dataType` object with invalid category/sensitivity/validator/etc.
    Unusable {
        /// AI reason.
        reason: String,
    },
}

/// `readDataTypeDraftAnswer`.
pub fn read_data_type_draft_answer(content: Option<&str>) -> Option<DataTypeDraftAnswer> {
    let parsed = read_strict_answer(content?, &data_type_draft_answer_shape())?;
    let reason = parsed
        .get("reason")
        .and_then(Value::as_str)
        .map(|s| utf16_prefix(s, MAX_DRAFT_REASON_LENGTH).to_string())
        .unwrap_or_default();
    let dt = parsed.get("dataType")?;
    if dt.is_null() {
        return Some(DataTypeDraftAnswer::None { reason });
    }
    let mut normalized = dt.as_object()?.clone();
    if normalized.get("description").is_none_or(Value::is_null) {
        normalized.insert("description".to_string(), json!(""));
    }
    if normalized.get("ignoreCase").is_none_or(Value::is_null) {
        normalized.insert("ignoreCase".to_string(), json!(false));
    }
    if normalized.get("keywords").is_none_or(Value::is_null) {
        normalized.insert("keywords".to_string(), json!([]));
    }
    if normalized.get("nameHints").is_none_or(Value::is_null) {
        normalized.insert("nameHints".to_string(), json!([]));
    }
    if normalized.get("validator").is_none_or(Value::is_null) {
        normalized.insert("validator".to_string(), json!("None"));
    }
    match read_data_type_draft(&Value::Object(normalized)) {
        Some(draft) => Some(DataTypeDraftAnswer::Draft { draft, reason }),
        None => Some(DataTypeDraftAnswer::Unusable { reason }),
    }
}

/// `readExampleShapes`.
pub fn read_example_shapes(value: Option<&Value>) -> Result<Vec<String>, DbError> {
    let Some(value) = value.filter(|v| !v.is_null()) else {
        return Ok(Vec::new());
    };
    let Some(items) = value.as_array() else {
        return Err(DbError::BadData(
            DESCRIBE_EXAMPLES_NOT_SHAPES_MESSAGE.to_string(),
        ));
    };
    let mut shapes = Vec::new();
    for item in items.iter().take(MAX_DATA_TYPE_EXAMPLE_SHAPES * 5) {
        let Some(text) = item.as_str().filter(|s| is_value_shape(s)) else {
            return Err(DbError::BadData(
                DESCRIBE_EXAMPLES_NOT_SHAPES_MESSAGE.to_string(),
            ));
        };
        if !shapes.iter().any(|s| s == text) && shapes.len() < MAX_DATA_TYPE_EXAMPLE_SHAPES {
            shapes.push(text.to_string());
        }
    }
    Ok(shapes)
}

/// `readDescribeSentence`.
pub fn read_describe_sentence(value: Option<&Value>) -> Result<String, DbError> {
    let sentence = value
        .and_then(Value::as_str)
        .map(|s| js_trim(s).to_string())
        .unwrap_or_default();
    let len = sentence.encode_utf16().count();
    if len < MIN_DESCRIBE_SENTENCE_LENGTH {
        return Err(DbError::BadData(
            DESCRIBE_SENTENCE_MISSING_MESSAGE.to_string(),
        ));
    }
    if len > MAX_DATA_TYPE_SENTENCE_LENGTH {
        return Err(DbError::BadData(
            DESCRIBE_SENTENCE_TOO_LONG_MESSAGE.to_string(),
        ));
    }
    Ok(sentence)
}

async fn read_known_data_types(pool: &PgPool, project_id: Uuid) -> Vec<String> {
    let mut names: Vec<String> = DATA_TYPE_CATALOG
        .iter()
        .map(|info| info.name.to_string())
        .collect();
    match sqlx::query_scalar::<_, String>(
        r#"SELECT "name" FROM "DataSecurityCustomDataType"
           WHERE "projectId" = $1 AND "isEnabled" = true AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC, "_id" ASC LIMIT 500"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    {
        Ok(custom) => names.extend(custom),
        Err(error) => {
            tracing::warn!(
                "DataSecurity: could not read project {project_id}'s own data types; drafting without them: {error}"
            );
        }
    }
    names
}

/// Output of [`draft_data_type_from_sentence`] (`DescribedDataType`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DescribedDataType {
    /// Drafted type.
    pub draft: DataTypeDraft,
    /// One-sentence explanation.
    pub reason: String,
}

/// `DataTypeFromSentence.draft`: drafts a custom data type from a person's sentence and example
/// shapes without saving it.
pub async fn draft_data_type_from_sentence(
    pool: &PgPool,
    llm: &dyn ProjectLlm,
    project_id: Uuid,
    user_id: Option<&str>,
    sentence: Option<&Value>,
    example_shapes: Option<&Value>,
) -> Result<DescribedDataType, DbError> {
    let sentence = read_describe_sentence(sentence)?;
    let shapes = read_example_shapes(example_shapes)?;

    let enable_ai: Option<Option<bool>> = sqlx::query_scalar(
        r#"SELECT "enableAi" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;
    if enable_ai.flatten() == Some(false) {
        return Err(DbError::BadData(
            ou_ai::governance::AI_DISABLED_MESSAGE.to_string(),
        ));
    }

    let known = read_known_data_types(pool, project_id).await;
    let user_uuid = user_id.and_then(|id| Uuid::parse_str(id).ok());
    let mut retry: Option<DraftRetry> = None;

    for _ in 0..DESCRIBE_DATA_TYPE_ATTEMPTS {
        let prompt = build_describe_data_type_prompt(&sentence, &shapes, &known, retry.as_ref());
        let response = ask_within(
            llm,
            CallRequest {
                project_id,
                user_id: user_uuid,
                feature: Feature::DescribeDataType,
                prompt: &prompt,
                max_tokens: DATA_TYPE_DRAFT_MAX_COMPLETION_TOKENS,
                temperature: Some(0.0),
                protect_request_parameters: false,
                rule_picked_provider_id: "",
            },
            RunBounds {
                ai_run_id: None,
                request_timeout_in_ms: Some(INTERACTIVE_AI_GENERATION_TIMEOUT_IN_MS),
                request_retries: Some(0),
            },
        )
        .await?;

        let Some(answer) = read_data_type_draft_answer(Some(response.content.as_str())) else {
            return Err(DbError::BadData(DESCRIBE_NO_ANSWER_MESSAGE.to_string()));
        };
        match answer {
            DataTypeDraftAnswer::None { reason } => {
                let cleaned = reason.trim_end_matches(|c: char| c == '.' || c.is_whitespace());
                let msg = if cleaned.is_empty() {
                    "OneUptime AI found no data type to draft in that description. Describe it differently, or write the pattern yourself.".to_string()
                } else {
                    format!(
                        "OneUptime AI found no data type to draft in that description: {cleaned}. Describe it differently, or write the pattern yourself."
                    )
                };
                return Err(DbError::BadData(msg));
            }
            DataTypeDraftAnswer::Unusable { .. } => {
                retry = Some(DraftRetry {
                    pattern: String::new(),
                    problem: UNUSABLE_DRAFT_WORDS,
                });
            }
            DataTypeDraftAnswer::Draft { draft, reason } => {
                match check_data_type_draft(&draft, None) {
                    None => return Ok(DescribedDataType { draft, reason }),
                    Some(problem) => {
                        retry = Some(DraftRetry {
                            pattern: draft.pattern,
                            problem: draft_problem_words(problem),
                        });
                    }
                }
            }
        }
    }

    Err(DbError::BadData(DESCRIBE_UNUSABLE_MESSAGE.to_string()))
}

const DESCRIBE_DATA_TYPE_ATTEMPTS: usize = DATA_TYPE_DRAFT_ATTEMPTS;

// ============================================================================
// Autonomous Custom Data Type Discovery (`DataTypeDiscovery.ts`)
// ============================================================================

/// Outcome of [`discover_data_types_for_project`] (`DataTypeDiscoveryOutcome`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DataTypeDiscoveryOutcome {
    /// Proving drafts decided (proposed or dropped).
    pub decided: usize,
    /// Candidate groups found.
    pub candidates: usize,
    /// New drafts created and placed into `Proving`.
    pub drafted: usize,
    /// Candidate groups dropped (not a data type or unusable draft).
    pub dropped: usize,
    /// Optional skip reason (`"ai-off"` or `"nothing-to-group"`).
    pub skipped: Option<&'static str>,
}

/// Existing proposal summary for deduplication (`DraftedGroup`).
#[derive(Debug, Clone)]
pub struct DraftedGroup {
    /// Stored `planKey`.
    pub plan_key: String,
    /// Proposal status.
    pub status: String,
    /// Expiration timestamp if expired.
    pub expired_at: Option<DateTime<Utc>>,
    /// Normalized `<storeId>\n<location>` keys of fields in the proposal plan.
    pub fields: HashSet<String>,
}

fn field_ref(data_store_id: &str, location: &str) -> String {
    format!("{}\n{location}", data_store_id.to_lowercase())
}

fn field_own_name(location: &str) -> &str {
    location.rsplit('.').next().unwrap_or(location)
}

/// `getGroupNameHints`.
pub fn get_group_name_hints(fields: &[DataTypeCandidateField]) -> Vec<String> {
    let mut hints = Vec::new();
    for entry in fields {
        let own = JsString::from(field_own_name(&entry.field.location));
        let hint = split_field_name(own.as_js()).join(" ");
        let hint = hint.trim().to_string();
        if !hint.is_empty() && !hints.contains(&hint) {
            hints.push(hint);
        }
    }
    hints
}

/// `withGroupNameHints`.
pub fn with_group_name_hints(
    draft: &DataTypeDraft,
    candidate: &DataTypeCandidate,
) -> DataTypeDraft {
    let mut name_hints = draft.name_hints.clone();
    for hint in get_group_name_hints(&candidate.fields) {
        if name_hints.len() >= MAX_DRAFT_WORDS {
            break;
        }
        if !name_hints.contains(&hint) {
            name_hints.push(hint);
        }
    }
    DataTypeDraft {
        name_hints,
        ..draft.clone()
    }
}

fn to_group_field(entry: &DataTypeCandidateField) -> DataTypeGroupField {
    DataTypeGroupField {
        data_store_id: entry.data_store_id.clone(),
        store_name: entry.store_name.clone(),
        store_kind: entry.store_kind.clone(),
        service_id: entry.service_id.clone(),
        location: entry.field.location.clone(),
        location_kind: entry.field.location_kind.clone(),
        shapes: entry.field.shapes.clone(),
        value_count: entry.field.value_count,
    }
}

/// `toDataTypePlan`.
pub fn to_data_type_plan(
    candidate: &DataTypeCandidate,
    draft: &DataTypeDraft,
    reason: &str,
    now: DateTime<Utc>,
    proving_hours: i64,
) -> DataTypeProposalPlan {
    let draft = with_group_name_hints(draft, candidate);
    let narrowed = narrow_data_type_draft(&draft, &candidate.words);
    DataTypeProposalPlan {
        group_key: candidate.key.clone(),
        skeleton: candidate.skeleton.clone(),
        words: candidate.words.clone(),
        fields: candidate
            .fields
            .iter()
            .take(MAX_PLAN_FIELDS)
            .map(to_group_field)
            .collect(),
        field_count: candidate.fields.len(),
        store_count: candidate.stores,
        shapes: candidate.shapes.clone(),
        draft,
        narrowed,
        reason: reason.to_string(),
        proving_since: now.to_rfc3339_opts(SecondsFormat::Millis, true),
        proving_until: (now + Duration::hours(proving_hours))
            .to_rfc3339_opts(SecondsFormat::Millis, true),
        proof: None,
    }
}

/// `isGroupTaken`: checks whether a candidate group was already drafted/proposed/decided, or
/// dropped within [`DROPPED_DATA_TYPE_COOLDOWN_DAYS`].
pub fn is_group_taken(
    candidate: &DataTypeCandidate,
    drafted: &[DraftedGroup],
    now: DateTime<Utc>,
) -> bool {
    let cooldown_start = now - Duration::days(DROPPED_DATA_TYPE_COOLDOWN_DAYS);
    let refs: Vec<String> = candidate
        .fields
        .iter()
        .map(|entry| field_ref(&entry.data_store_id, &entry.field.location))
        .collect();
    drafted.iter().any(|group| {
        let is_dropped_long_ago =
            group.status == "Expired" && group.expired_at.is_none_or(|at| at < cooldown_start);
        if is_dropped_long_ago {
            return false;
        }
        if group.plan_key == candidate.key {
            return true;
        }
        let shared = refs.iter().filter(|r| group.fields.contains(*r)).count();
        shared > 0 && shared * 2 >= refs.len()
    })
}

fn read_drafted_fields(plan: Option<&Value>) -> HashSet<String> {
    let mut fields = HashSet::new();
    let Some(items) = plan
        .and_then(Value::as_object)
        .and_then(|o| o.get("fields"))
        .and_then(Value::as_array)
    else {
        return fields;
    };
    for item in items {
        if let Some(obj) = item.as_object() {
            if let (Some(store_id), Some(loc)) = (
                obj.get("dataStoreId").and_then(Value::as_str),
                obj.get("location").and_then(Value::as_str),
            ) {
                fields.insert(field_ref(store_id, loc));
            }
        }
    }
    fields
}

async fn read_unplaced_fields_for_discovery(
    pool: &PgPool,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> Result<Vec<CandidateInputField>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "_id", "name", "kind", "serviceId", "fieldSuggestionState"
           FROM "DataStore"
           WHERE "projectId" = $1 AND COALESCE("isArchived", false) = false
             AND "fieldSuggestionState" IS NOT NULL AND "deletedAt" IS NULL
           ORDER BY "contentScannedAt" DESC NULLS LAST
           LIMIT $2"#,
    )
    .bind(project_id)
    .bind(MAX_DISCOVERY_STORES)
    .fetch_all(pool)
    .await?;

    let mut fields = Vec::new();
    for row in rows {
        let id: Uuid = row.try_get("_id")?;
        let name: String = row
            .try_get::<Option<String>, _>("name")?
            .unwrap_or_default();
        let kind: String = row
            .try_get::<Option<String>, _>("kind")?
            .unwrap_or_default();
        let service_id: Option<Uuid> = row.try_get("serviceId")?;
        let raw_state: Option<Value> = row.try_get("fieldSuggestionState")?;
        let state = read_field_suggestion_state(raw_state.as_ref());
        let standing = keep_standing_answers(&state.answers, now);
        for field in state.pending {
            let key = get_field_answer_key(&field);
            if standing
                .get(&key)
                .and_then(|ans| ans.data_type_id.as_ref())
                .is_some()
            {
                continue;
            }
            fields.push(CandidateInputField {
                data_store_id: id.to_string(),
                store_name: name.clone(),
                store_kind: kind.clone(),
                service_id: service_id.map(|s| s.to_string()),
                field,
            });
        }
    }
    Ok(fields)
}

async fn read_drafted_groups(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Vec<DraftedGroup>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "planKey", "status", "expiredAt", "plan"
           FROM "DataSecurityAiProposal"
           WHERE "projectId" = $1 AND "kind" = 'AddDataType' AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC
           LIMIT $2"#,
    )
    .bind(project_id)
    .bind(MAX_DRAFTS_READ)
    .fetch_all(pool)
    .await?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let plan_key: String = row
            .try_get::<Option<String>, _>("planKey")?
            .unwrap_or_default();
        let status: String = row
            .try_get::<Option<String>, _>("status")?
            .unwrap_or_default();
        let expired_at: Option<DateTime<Utc>> = row.try_get("expiredAt")?;
        let plan: Option<Value> = row.try_get("plan")?;
        out.push(DraftedGroup {
            plan_key,
            status,
            expired_at,
            fields: read_drafted_fields(plan.as_ref()),
        });
    }
    Ok(out)
}

async fn get_proving_hours(pool: &PgPool, project_id: Uuid) -> i64 {
    let interval: Option<Option<i32>> = sqlx::query_scalar(
        r#"SELECT "contentScanIntervalInHours" FROM "DataSecuritySetting"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();
    let hours = i64::from(interval.flatten().unwrap_or(24).max(1));
    PROVING_HOURS.max(hours + 1)
}

async fn draft_candidate(
    llm: &dyn ProjectLlm,
    project_id: Uuid,
    candidate: &DataTypeCandidate,
    known_data_types: &[String],
) -> Option<DataTypeDraftAnswer> {
    let mut retry: Option<DraftRetry> = None;
    let mut last: Option<DataTypeDraftAnswer> = None;
    let field_refs: Vec<(&str, &UnplacedField)> = candidate
        .fields
        .iter()
        .map(|entry| (entry.store_kind.as_str(), &entry.field))
        .collect();

    for _ in 0..DATA_TYPE_DRAFT_ATTEMPTS {
        let prompt = build_draft_data_type_prompt(
            &field_refs,
            candidate.stores,
            known_data_types,
            retry.as_ref(),
        );
        let response = match ask_within(
            llm,
            CallRequest {
                project_id,
                user_id: None,
                feature: Feature::DraftDataTypes,
                prompt: &prompt,
                max_tokens: DATA_TYPE_DRAFT_MAX_COMPLETION_TOKENS,
                temperature: Some(0.0),
                protect_request_parameters: true,
                rule_picked_provider_id: "",
            },
            RunBounds {
                ai_run_id: None,
                request_timeout_in_ms: Some(DATA_TYPE_DRAFT_TIMEOUT_IN_MS),
                request_retries: Some(0),
            },
        )
        .await
        {
            Ok(response) => response,
            Err(error) => {
                tracing::info!(
                    "DataSecurity: OneUptime AI drafted no data type for project {project_id}: {error}"
                );
                return None;
            }
        };

        let Some(answer) = read_data_type_draft_answer(Some(response.content.as_str())) else {
            tracing::warn!(
                "DataSecurity: OneUptime AI's data type draft for project {project_id} was not the JSON asked for."
            );
            return last;
        };

        let DataTypeDraftAnswer::Draft { draft, reason } = answer else {
            return Some(answer);
        };

        match check_data_type_draft(&draft, Some(&candidate.shapes)) {
            None => return Some(DataTypeDraftAnswer::Draft { draft, reason }),
            Some(problem) => {
                last = Some(DataTypeDraftAnswer::Unusable {
                    reason: reason.clone(),
                });
                retry = Some(DraftRetry {
                    pattern: draft.pattern,
                    problem: draft_problem_words(problem),
                });
            }
        }
    }
    last
}

async fn record_dropped(
    deps: &ExecutorDeps,
    project_id: Uuid,
    candidate: &DataTypeCandidate,
    reason: DataTypeDropReason,
    ai_reason: &str,
    now: DateTime<Utc>,
) -> Result<(), String> {
    let fields: Vec<DataTypeGroupField> = candidate
        .fields
        .iter()
        .take(MAX_PLAN_FIELDS)
        .map(to_group_field)
        .collect();
    let plan = json!({
        "groupKey": candidate.key,
        "skeleton": candidate.skeleton,
        "words": candidate.words,
        "fields": fields,
        "fieldCount": candidate.fields.len(),
        "storeCount": candidate.stores,
        "shapes": candidate.shapes,
        "reason": ai_reason,
    });
    let kind = ProposalKind::AddDataType;
    let fingerprint = plan_fingerprint(kind, &plan);
    let title = utf16_prefix(
        &format!(
            "No data type drafted for {} fields of {} stores",
            candidate.fields.len(),
            candidate.stores
        ),
        500,
    )
    .to_string();
    let row = Map::from_iter([
        ("projectId".to_string(), json!(project_id.to_string())),
        ("kind".to_string(), json!(kind.as_str())),
        ("work".to_string(), json!(Work::Judge.as_str())),
        ("safety".to_string(), json!(kind.safety().as_str())),
        ("status".to_string(), json!("Expired")),
        (
            "expiredAt".to_string(),
            json!(now.to_rfc3339_opts(SecondsFormat::Millis, true)),
        ),
        ("title".to_string(), json!(title)),
        ("plan".to_string(), plan),
        (
            "planKey".to_string(),
            json!(utf16_prefix(&candidate.key, 100)),
        ),
        ("planFingerprint".to_string(), json!(fingerprint)),
        ("riskScore".to_string(), json!(0)),
        ("autonomy".to_string(), json!("Suggest")),
        (
            "result".to_string(),
            json!({ "dropReason": reason.as_str() }),
        ),
    ]);
    let table = find_table("DataSecurityAiProposal")
        .ok_or_else(|| "the schema has no table DataSecurityAiProposal".to_string())?;
    deps.service
        .create(table, row, &InteractionProps::root(), Vec::new())
        .await
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// `DataTypeDiscovery.runForProject`: finishes proofs, groups unplaced fields, drafts custom data
/// types, and starts proving or records dropped. Never throws.
pub async fn discover_data_types_for_project(
    deps: &ExecutorDeps,
    llm: &dyn ProjectLlm,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> DataTypeDiscoveryOutcome {
    let mut outcome = DataTypeDiscoveryOutcome::default();
    if let Err(error) = discover_into(deps, llm, project_id, now, &mut outcome).await {
        tracing::error!(
            "DataSecurity: could not look for the data types of project {project_id}: {error}"
        );
    }
    outcome
}

async fn discover_into(
    deps: &ExecutorDeps,
    llm: &dyn ProjectLlm,
    project_id: Uuid,
    now: DateTime<Utc>,
    outcome: &mut DataTypeDiscoveryOutcome,
) -> Result<(), String> {
    let pool = &deps.pool;
    // Counts decide whether AI is on or not.
    outcome.decided = finish_proofs(pool, project_id, now).await;

    let enable_ai: Option<Option<bool>> = sqlx::query_scalar(
        r#"SELECT "enableAi" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| e.to_string())?;
    if enable_ai.flatten() == Some(false) || enable_ai.is_none() {
        outcome.skipped = Some("ai-off");
        return Ok(());
    }

    let unplaced = read_unplaced_fields_for_discovery(pool, project_id, now)
        .await
        .map_err(|e| e.to_string())?;
    let candidates = find_data_type_candidates(&unplaced);
    outcome.candidates = candidates.len();
    if candidates.is_empty() {
        outcome.skipped = Some("nothing-to-group");
        return Ok(());
    }

    let drafted = read_drafted_groups(pool, project_id)
        .await
        .map_err(|e| e.to_string())?;
    let fresh: Vec<&DataTypeCandidate> = candidates
        .iter()
        .filter(|c| !is_group_taken(c, &drafted, now))
        .take(MAX_DRAFTS_PER_RUN)
        .collect();
    if fresh.is_empty() {
        return Ok(());
    }

    let known = read_known_data_types(pool, project_id).await;
    let proving_hours = get_proving_hours(pool, project_id).await;

    for candidate in fresh {
        let Some(answer) = draft_candidate(llm, project_id, candidate, &known).await else {
            continue;
        };
        match answer {
            DataTypeDraftAnswer::Draft { draft, reason } => {
                let plan = to_data_type_plan(candidate, &draft, &reason, now, proving_hours);
                if start_proving(&deps.service, project_id, &plan)
                    .await?
                    .is_some()
                {
                    outcome.drafted += 1;
                }
            }
            DataTypeDraftAnswer::None { reason } => {
                record_dropped(
                    deps,
                    project_id,
                    candidate,
                    DataTypeDropReason::NotADataType,
                    &reason,
                    now,
                )
                .await?;
                outcome.dropped += 1;
            }
            DataTypeDraftAnswer::Unusable { reason } => {
                record_dropped(
                    deps,
                    project_id,
                    candidate,
                    DataTypeDropReason::DraftUnusable,
                    &reason,
                    now,
                )
                .await?;
                outcome.dropped += 1;
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_describe_inputs_and_parses_draft_answer() {
        assert!(read_describe_sentence(Some(&json!("hi"))).is_err());
        assert!(
            read_describe_sentence(Some(&json!("our employee IDs look like EMP-123456"))).is_ok()
        );
        assert!(read_example_shapes(Some(&json!(["AAA-999999"]))).is_ok());
        // Raw example value must be rejected!
        assert!(read_example_shapes(Some(&json!(["EMP-123456"]))).is_err());

        let raw = json!({
            "dataType": {
                "name": "Employee ID",
                "description": "Company employee identifier formatted like AAA-999999.",
                "category": "Contact and identity",
                "sensitivity": "Confidential",
                "pattern": "\\bEMP-?\\d{6}\\b",
                "ignoreCase": false,
                "keywords": ["employee"],
                "nameHints": ["employee id"],
                "validator": "None"
            },
            "reason": "Matches the described EMP prefix and 6 digits."
        });
        let parsed = read_data_type_draft_answer(Some(&raw.to_string()));
        assert!(matches!(parsed, Some(DataTypeDraftAnswer::Draft { .. })));
    }
}
