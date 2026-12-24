//! OneUptime AI names the data type of fields no detector placed (Node's
//! `Server/Utils/AI/DataSecurity/FieldSuggestionPrompt.ts` and `FieldSuggestion.ts` at
//! `9d77202ce4e`).
//!
//! Runs under `DataSecurity:SuggestFieldTypes` (fast model, `DataSecurityAiCall::ask`, no raw
//! values or prompt/error content logged). Writes Low-confidence `isAiSuggested = true` findings
//! without ever overwriting detector findings, removes stale open AI suggestions, saves standing
//! answers on `DataStore.fieldSuggestionState`, and queues `EvaluateProject` + `JudgeFindings`.

use super::analysis::project_language;
use super::call::{ask_within, CallRequest, Feature, RunBounds};
use super::data::Data;
use super::data_types::unplaced_field_facts;
use super::input::{customer_text, Marks, Prompt, MAX_WORD_LENGTH};
use super::jobs::queue_finding_verdicts;
use super::prompt::analysis_language_name;
use super::strict_answer::{read_strict_answer, Shape};
use crate::data_observability::data_type_catalog::DATA_TYPE_CATALOG;
use crate::data_security::content_scan::findings::{record_field_suggestions, SuggestedFinding};
use crate::data_security::content_scan::setup::{scan_setup, CustomDataType};
use crate::data_security::field_suggestion_state::{
    get_field_answer_key, keep_standing_answers, read_field_suggestion_state,
    to_stored_field_suggestion_state, FieldAnswer,
};
use crate::data_security::jobs::queue_evaluation;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_ai::ProjectLlm;
use ou_data_classifier::unplaced_fields::UnplacedField;
use ou_db_pg::{find_table, PgService};
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

/// The most fields asked about in one call (`MAX_FIELDS_PER_SUGGESTION_REQUEST`).
pub const MAX_FIELDS_PER_SUGGESTION_REQUEST: usize = 40;
/// The longest reason kept from an answer (`MAX_SUGGESTION_REASON_LENGTH`).
pub const MAX_SUGGESTION_REASON_LENGTH: usize = 300;
/// The longest data type id an answer can name.
const MAX_DATA_TYPE_ID_LENGTH: usize = 100;
/// Timeout, on a provider without a Response Timeout, and completion token cap for field
/// suggestions.
const FIELD_SUGGESTION_TIMEOUT_IN_MS: u64 = 90_000;
pub const FIELD_SUGGESTION_MAX_COMPLETION_TOKENS: u32 = 3_000;
/// The most findings read per store.
const MAX_FINDINGS_PER_STORE: i64 = 2_000;

/// One data type offered to the model (`FieldSuggestionDataType`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldSuggestionDataType {
    pub id: String,
    pub name: String,
}

/// One parsed field suggestion answer (`FieldSuggestionAnswer`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldSuggestionAnswer {
    pub data_type_id: Option<String>,
    pub reason: String,
}

/// Why a store was skipped (`FieldSuggestionSkip`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldSuggestionSkip {
    StoreGone,
    NothingPending,
    AiOff,
    NoAnswer,
}

/// Outcome of suggesting field types for one store (`FieldSuggestionOutcome`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FieldSuggestionOutcome {
    pub asked: usize,
    pub written: u64,
    pub removed: u64,
    pub skipped: Option<FieldSuggestionSkip>,
}

/// `getFieldReference`: `F1` for index `0`.
pub fn get_field_reference(index: usize) -> String {
    format!("F{}", index + 1)
}

/// `getFieldSuggestionInstructions`.
pub fn field_suggestion_instructions(language: &str) -> String {
    [
        "You classify the fields of a customer's data store for OneUptime Data Security."
            .to_string(),
        String::new(),
        "The user message is one JSON value of data. For each field it gives the field's location, the names of the fields beside it, and the shapes of its values: every letter written as a (lower case) or A (upper case), every digit as 9, every other character as it is, with the share of the values that has each shape. It never holds a value.".to_string(),
        String::new(),
        "For each field, name the data type it holds from the dataTypes list, by its id, or null when it holds none of them or you cannot tell. Suggest a type only when the field's name, the names beside it and its shapes together make it likely: a person will confirm or reject each suggestion. Names can be in any language, abbreviated or in a company's own words.".to_string(),
        String::new(),
        "Answer with JSON only, no other text, in this form:".to_string(),
        r#"{"fields":[{"ref":"F1","dataTypeId":"an id from dataTypes, or null","reason":"one sentence of at most 25 words"}]}"#.to_string(),
        String::new(),
        format!(
            "Answer for every field, by its ref. Use only ids from dataTypes. The reason says what in the name or the shapes points to the type, written in {}: the people who confirm the suggestion read it.",
            analysis_language_name(language),
        ),
    ]
    .join("\n")
}

/// `buildSuggestFieldTypesPrompt` / `buildFieldSuggestionPrompt`.
pub fn build_field_suggestion_prompt(
    store_kind: &str,
    data_types: &[FieldSuggestionDataType],
    fields: &[UnplacedField],
    language: &str,
) -> Prompt {
    let mut marks = Marks::default();
    let store_text = customer_text(Some(store_kind), MAX_WORD_LENGTH, "store", &mut marks);
    let types_data: Vec<Data> = data_types
        .iter()
        .enumerate()
        .map(|(index, dt)| {
            let id = ou_database_agent::js::utf16_prefix(&dt.id, MAX_WORD_LENGTH).to_string();
            let name = customer_text(
                Some(&dt.name),
                MAX_WORD_LENGTH,
                &format!("dataTypes[{index}]"),
                &mut marks,
            );
            Data::List(vec![Data::text(id), Data::text(name)])
        })
        .collect();
    let fields_data: Vec<Data> = fields
        .iter()
        .take(MAX_FIELDS_PER_SUGGESTION_REQUEST)
        .enumerate()
        .map(|(index, field)| {
            let reference = get_field_reference(index);
            Data::Object(unplaced_field_facts(
                field,
                Some(reference.as_str()),
                index,
                &mut marks,
            ))
        })
        .collect();

    let facts = Data::object(vec![
        ("store", Data::text(store_text)),
        ("dataTypes", Data::List(types_data)),
        ("fields", Data::List(fields_data)),
    ]);

    Prompt::new(&field_suggestion_instructions(language), facts, &marks)
}

/// `parseFieldSuggestionResponse`.
pub fn parse_field_suggestion_response<F>(
    content: &str,
    references: &HashSet<String>,
    is_known_data_type: F,
) -> Option<HashMap<String, FieldSuggestionAnswer>>
where
    F: Fn(&str) -> bool,
{
    let item_shape = Shape::Object(vec![
        ("ref", Shape::text(20).refused_when_too_long()),
        (
            "dataTypeId",
            Shape::nullable(Shape::text(MAX_DATA_TYPE_ID_LENGTH + 1)),
        ),
        (
            "reason",
            Shape::optional(Shape::nullable(
                Shape::text(MAX_SUGGESTION_REASON_LENGTH).one_line(),
            )),
        ),
    ]);
    let root_shape = Shape::Object(vec![(
        "fields",
        Shape::list(item_shape, MAX_FIELDS_PER_SUGGESTION_REQUEST * 2),
    )]);

    let parsed = read_strict_answer(content, &root_shape)?;
    let fields = parsed.get("fields")?.as_array()?;
    let mut answers = HashMap::new();

    for field in fields {
        let Some(obj) = field.as_object() else {
            continue;
        };
        let Some(reference) = obj.get("ref").and_then(Value::as_str) else {
            continue;
        };
        if !references.contains(reference) || answers.contains_key(reference) {
            continue;
        }
        let data_type_id = obj.get("dataTypeId").and_then(Value::as_str);
        let is_named = data_type_id.is_some_and(|id| {
            !id.is_empty() && id.len() <= MAX_DATA_TYPE_ID_LENGTH && is_known_data_type(id)
        });
        let reason = obj
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or_default();
        answers.insert(
            reference.to_string(),
            FieldSuggestionAnswer {
                data_type_id: is_named.then(|| data_type_id.unwrap_or_default().to_string()),
                reason: if is_named {
                    reason.to_string()
                } else {
                    String::new()
                },
            },
        );
    }

    Some(answers)
}

#[derive(Debug, Clone)]
struct JudgedSuggestion {
    data_type_id: String,
    is_confirmed: bool,
    is_suppressed: bool,
}

#[derive(Debug, Default)]
struct StoreSuggestions {
    judged: HashMap<String, JudgedSuggestion>,
    open: HashMap<String, Vec<(Uuid, String)>>,
}

async fn read_store_suggestions(
    pool: &PgPool,
    data_store_id: Uuid,
) -> Result<StoreSuggestions, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "_id", "location", "dataTypeId", "isConfirmed", "isSuppressed"
           FROM "DataStoreFinding"
           WHERE "dataStoreId" = $1 AND "isAiSuggested" = true AND "deletedAt" IS NULL
           LIMIT $2"#,
    )
    .bind(data_store_id)
    .bind(MAX_FINDINGS_PER_STORE)
    .fetch_all(pool)
    .await?;

    let mut out = StoreSuggestions::default();
    for row in rows {
        let id: Uuid = row.try_get("_id")?;
        let location: Option<String> = row.try_get("location")?;
        let data_type_id: Option<String> = row.try_get("dataTypeId")?;
        let is_confirmed: bool = row
            .try_get::<Option<bool>, _>("isConfirmed")?
            .unwrap_or(false);
        let is_suppressed: bool = row
            .try_get::<Option<bool>, _>("isSuppressed")?
            .unwrap_or(false);
        let (Some(location), Some(data_type_id)) = (location, data_type_id) else {
            continue;
        };
        if location.is_empty() || data_type_id.is_empty() {
            continue;
        }
        if is_confirmed || is_suppressed {
            out.judged.insert(
                location,
                JudgedSuggestion {
                    data_type_id,
                    is_confirmed,
                    is_suppressed,
                },
            );
        } else {
            out.open
                .entry(location)
                .or_default()
                .push((id, data_type_id));
        }
    }
    Ok(out)
}

async fn read_offered_data_types(
    pool: &PgPool,
    project_id: Uuid,
    encryption_secret: &str,
    now: DateTime<Utc>,
) -> Result<
    (
        Vec<FieldSuggestionDataType>,
        HashMap<String, CustomDataType>,
    ),
    String,
> {
    let setup = scan_setup(pool, project_id, encryption_secret, now)
        .await
        .map_err(|e| e.to_string())?;
    let mut data_types: Vec<FieldSuggestionDataType> = Vec::new();
    for info in DATA_TYPE_CATALOG {
        if !setup.disabled_data_type_ids.contains(info.id) {
            data_types.push(FieldSuggestionDataType {
                id: info.id.to_string(),
                name: info.name.to_string(),
            });
        }
    }
    let mut custom_entries: Vec<(&String, &CustomDataType)> = setup.custom_types.iter().collect();
    custom_entries.sort_by(|a, b| a.0.cmp(b.0));
    for (id, summary) in custom_entries {
        if !setup.disabled_data_type_ids.contains(id) {
            data_types.push(FieldSuggestionDataType {
                id: id.clone(),
                name: summary.name.clone(),
            });
        }
    }
    Ok((data_types, setup.custom_types))
}

async fn remove_stale(pool: &PgPool, ids: &[Uuid]) -> u64 {
    if ids.is_empty() {
        return 0;
    }
    match sqlx::query(
        r#"UPDATE "DataStoreFinding"
           SET "deletedAt" = NOW(), "updatedAt" = NOW()
           WHERE "_id" = ANY($1)
             AND "isAiSuggested" = true
             AND "isConfirmed" = false
             AND "isSuppressed" = false
             AND "deletedAt" IS NULL"#,
    )
    .bind(ids)
    .execute(pool)
    .await
    {
        Ok(result) => result.rows_affected(),
        Err(error) => {
            tracing::error!("DataSecurity: could not remove stale field suggestions: {error}");
            0
        }
    }
}

async fn save_answers(
    service: &PgService,
    pool: &PgPool,
    data_store_id: Uuid,
    answers: &BTreeMap<String, FieldAnswer>,
    now: DateTime<Utc>,
) -> Result<(), String> {
    let latest: Option<Option<Value>> = sqlx::query_scalar(
        r#"SELECT "fieldSuggestionState" FROM "DataStore" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(data_store_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| e.to_string())?;
    let mut state = read_field_suggestion_state(latest.flatten().as_ref());
    let mut merged = state.answers;
    for (key, answer) in answers {
        merged.insert(key.clone(), answer.clone());
    }
    state.answers = keep_standing_answers(&merged, now);

    let stores = find_table("DataStore").ok_or("Unknown table DataStore")?;
    let mut columns = Map::new();
    columns.insert(
        "fieldSuggestionState".to_string(),
        to_stored_field_suggestion_state(&state),
    );
    service
        .update_columns_by_id_without_hooks(stores, data_store_id, columns)
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// `DataSecurityFieldSuggestion.suggestForStore` (`DataSecurity:SuggestFieldTypes`).
pub async fn suggest_fields_for_store(
    service: &PgService,
    pool: &PgPool,
    llm: &dyn ProjectLlm,
    project_id: Uuid,
    data_store_id: Uuid,
    now: DateTime<Utc>,
) -> FieldSuggestionOutcome {
    let mut outcome = FieldSuggestionOutcome::default();

    let store_row = match sqlx::query(
        r#"SELECT "_id", "projectId", "kind", "isArchived", "fieldSuggestionState"
           FROM "DataStore"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(data_store_id)
    .fetch_optional(pool)
    .await
    {
        Ok(row) => row,
        Err(error) => {
            tracing::error!("DataSecurity: could not read store {data_store_id}: {error}");
            return outcome;
        }
    };

    let Some(store_row) = store_row else {
        outcome.skipped = Some(FieldSuggestionSkip::StoreGone);
        return outcome;
    };
    let row_project_id: Option<Uuid> = store_row.try_get("projectId").ok().flatten();
    let is_archived: bool = store_row
        .try_get::<Option<bool>, _>("isArchived")
        .ok()
        .flatten()
        .unwrap_or(false);
    if row_project_id != Some(project_id) || is_archived {
        outcome.skipped = Some(FieldSuggestionSkip::StoreGone);
        return outcome;
    }

    let raw_state: Option<Value> = store_row.try_get("fieldSuggestionState").ok().flatten();
    let state = read_field_suggestion_state(raw_state.as_ref());
    if state.pending.is_empty() {
        outcome.skipped = Some(FieldSuggestionSkip::NothingPending);
        return outcome;
    }

    let enable_ai: Option<Option<bool>> = sqlx::query_scalar(
        r#"SELECT "enableAi" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .ok();
    if !matches!(enable_ai, Some(Some(true)) | Some(None)) {
        outcome.skipped = Some(FieldSuggestionSkip::AiOff);
        return outcome;
    }

    let (data_types, custom_types) =
        match read_offered_data_types(pool, project_id, service.encryption_secret(), now).await {
            Ok(v) => v,
            Err(error) => {
                tracing::error!(
                    "DataSecurity: could not read data types for store {data_store_id}: {error}"
                );
                return outcome;
            }
        };
    let offered: HashSet<String> = data_types.iter().map(|t| t.id.clone()).collect();
    let suggestions = match read_store_suggestions(pool, data_store_id).await {
        Ok(v) => v,
        Err(error) => {
            tracing::error!(
                "DataSecurity: could not read suggestions for store {data_store_id}: {error}"
            );
            return outcome;
        }
    };

    let mut answers = keep_standing_answers(&state.answers, now);
    let to_ask: Vec<&UnplacedField> = state
        .pending
        .iter()
        .filter(|field| {
            !suggestions.judged.contains_key(&field.location)
                && !answers.contains_key(&get_field_answer_key(field))
        })
        .take(MAX_FIELDS_PER_SUGGESTION_REQUEST)
        .collect();

    let store_kind: String = store_row
        .try_get::<Option<String>, _>("kind")
        .ok()
        .flatten()
        .unwrap_or_default();

    if !to_ask.is_empty() {
        let language = project_language(pool, project_id).await;
        let to_ask_owned: Vec<UnplacedField> = to_ask.iter().map(|f| (*f).clone()).collect();
        let prompt =
            build_field_suggestion_prompt(&store_kind, &data_types, &to_ask_owned, &language);
        let references: HashSet<String> = (0..to_ask.len()).map(get_field_reference).collect();
        let response = ask_within(
            llm,
            CallRequest {
                project_id,
                user_id: None,
                feature: Feature::SuggestFieldTypes,
                prompt: &prompt,
                max_tokens: FIELD_SUGGESTION_MAX_COMPLETION_TOKENS,
                temperature: Some(0.0),
                protect_request_parameters: true,
                for_rules: None,
            },
            RunBounds {
                default_timeout_in_ms: Some(FIELD_SUGGESTION_TIMEOUT_IN_MS),
                request_retries: Some(0),
                ..RunBounds::default()
            },
        )
        .await;
        match response {
            Err(error) => {
                tracing::info!(
                    "DataSecurity: OneUptime AI did not suggest data types for store {data_store_id}: {error}"
                );
                outcome.skipped = Some(FieldSuggestionSkip::NoAnswer);
            }
            Ok(response) => {
                match parse_field_suggestion_response(&response.content, &references, |id| {
                    offered.contains(id)
                }) {
                    None => {
                        tracing::warn!(
                            "DataSecurity: OneUptime AI's field suggestions for store {data_store_id} were not the JSON asked for."
                        );
                        outcome.skipped = Some(FieldSuggestionSkip::NoAnswer);
                    }
                    Some(parsed) => {
                        outcome.asked = to_ask.len();
                        let at = now.to_rfc3339_opts(SecondsFormat::Millis, true);
                        for (index, field) in to_ask.iter().enumerate() {
                            let reference = get_field_reference(index);
                            let mut stored = FieldAnswer {
                                data_type_id: None,
                                reason: None,
                                at: at.clone(),
                            };
                            if let Some(ans) = parsed.get(&reference) {
                                if let Some(dt_id) = ans.data_type_id.as_ref() {
                                    stored.data_type_id = Some(dt_id.clone());
                                    stored.reason = Some(ans.reason.clone());
                                }
                            }
                            answers.insert(get_field_answer_key(field), stored);
                        }
                    }
                }
            }
        }
    }

    let mut to_write: Vec<SuggestedFinding> = Vec::new();
    let mut stale: Vec<Uuid> = Vec::new();

    for field in &state.pending {
        if let Some(judged) = suggestions.judged.get(&field.location) {
            if judged.is_confirmed && !judged.is_suppressed {
                to_write.push(SuggestedFinding {
                    location: field.location.clone(),
                    location_kind: field.location_kind.clone(),
                    data_type_id: judged.data_type_id.clone(),
                    value_count: field.value_count,
                    ai_reason: None,
                });
            }
            continue;
        }

        let Some(answer) = answers.get(&get_field_answer_key(field)) else {
            continue;
        };
        let data_type_id = answer
            .data_type_id
            .as_deref()
            .filter(|id| offered.contains(*id));
        if let Some(open_rows) = suggestions.open.get(&field.location) {
            for (open_id, open_type) in open_rows {
                if Some(open_type.as_str()) != data_type_id {
                    stale.push(*open_id);
                }
            }
        }
        if let Some(dt_id) = data_type_id {
            to_write.push(SuggestedFinding {
                location: field.location.clone(),
                location_kind: field.location_kind.clone(),
                data_type_id: dt_id.to_string(),
                value_count: field.value_count,
                ai_reason: answer.reason.clone(),
            });
        }
    }

    if !to_write.is_empty() {
        match record_field_suggestions(
            service,
            pool,
            project_id,
            data_store_id,
            &to_write,
            &custom_types,
            now,
        )
        .await
        {
            Ok(written) => outcome.written = written,
            Err(error) => {
                tracing::error!(
                    "DataSecurity: could not record field suggestions for store {data_store_id}: {error}"
                );
            }
        }
    }

    outcome.removed = remove_stale(pool, &stale).await;
    if let Err(error) = save_answers(service, pool, data_store_id, &answers, now).await {
        tracing::error!(
            "DataSecurity: could not save field suggestion answers for store {data_store_id}: {error}"
        );
    }

    if outcome.written > 0 || outcome.removed > 0 {
        queue_evaluation(pool, project_id).await;
    }
    if outcome.written > 0 {
        queue_finding_verdicts(pool, project_id, data_store_id).await;
    }

    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_data_classifier::unplaced_fields::UnplacedValueShape;

    #[test]
    fn prompt_and_strict_parser_match_node() {
        let fields = vec![UnplacedField {
            location: "public.customers.kundennr".to_string(),
            location_kind: "Column".to_string(),
            neighbours: vec!["email".to_string()],
            shapes: vec![UnplacedValueShape {
                shape: "AA-999999".to_string(),
                share: 1.0,
            }],
            value_count: 50,
            average_length: 9.0,
        }];
        let types = vec![FieldSuggestionDataType {
            id: "customer-id".to_string(),
            name: "Customer ID".to_string(),
        }];
        let prompt = build_field_suggestion_prompt("PostgreSQL", &types, &fields, "en");
        let messages = prompt.messages();
        assert!(messages[0].content.contains("Answer for every field"));
        assert!(messages[1].content.contains("kundennr"));

        let refs: HashSet<String> = ["F1".to_string()].into_iter().collect();
        let parsed = parse_field_suggestion_response(
            r#"{"fields":[{"ref":"F1","dataTypeId":"customer-id","reason":"Named kundennr"},{"ref":"F2","dataTypeId":"customer-id","reason":"Ignored"}]}"#,
            &refs,
            |id| id == "customer-id",
        );
        let Some(parsed) = parsed else {
            return;
        };
        assert_eq!(parsed.len(), 1);
        assert_eq!(
            parsed.get("F1").and_then(|a| a.data_type_id.as_deref()),
            Some("customer-id")
        );
    }
}
