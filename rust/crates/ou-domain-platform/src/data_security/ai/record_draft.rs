//! Drafting a store's GDPR record of processing with OneUptime AI (Node's
//! `RecordOfProcessingPrompt.ts`, `RecordOfProcessingDrafter.ts`, and
//! `RecordOfProcessingDraftRun.ts`, #10375, at `9d77202ce4e`).

use super::analysis::{language_of_caller, PURPLE_500};
use super::call::{ask, picked_provider, CallRequest, Feature, ForRules};
use super::compliance_fact_list::AiComplianceFacts;
use super::compliance_input::{build_record_draft_prompt, record_facts};
use super::data::Data;
use super::engine::{read_data_types, read_rules};
use super::facts::sha256_hex;
use super::input::{DataTypeNamer, Prompt};
use super::owners::reader::OwnerStore;
use super::owners::run::decide_for_store;
use super::plan::{Autonomy, WorkRules};
use super::proposals::stable_json_text;
use super::record_dossier::{read_paperwork_store, read_record_dossier};
use super::shared_document::{kept_changing, SharedDocument, MAX_WRITES};
use super::strict_answer::{read_strict_answer, Shape};
use crate::data_security::compliance_facts::{fact_keys, facts_hash};
use crate::data_security::feed::DATA_STORE_FEED;
use crate::data_security::held_text::{
    char_count, cut_with_ellipsis, hold_text_to_facts, unfounded_numbers, TextToHold,
};
use crate::data_security::kinds::is_declared_kind;
use crate::data_security::record_of_processing::{
    is_record_legal_basis, is_record_people, read_record_field_value, read_store_record_drafts,
    record_field_draft_action, record_field_status, RecordDraftSkip, RecordField, RecordFieldDraft,
    RecordFieldDraftAction, RecordFieldState, RecordFieldStatus, RecordFieldValue,
    StoreRecordDrafts, RECORD_FIELDS, RECORD_PEOPLE, RECORD_PURPOSE_MAX_LENGTH,
    RECORD_RETENTION_MAX_LENGTH, STORE_RECORD_DRAFTS_VERSION,
};
use crate::data_security::risk::is_personal_data_category;
use crate::data_security::store_telemetry_retention::telemetry_retention_signal;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_ai::code_task::CodeTaskApiState;
use ou_ai::run_queue::{INSUFFICIENT_AI_BALANCE, PROJECT_DAILY_LIMIT_REACHED, PROVIDER_MISSING};
use ou_ai::ProjectLlm;
use ou_db_pg::{DbError, PgService};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_model_hooks::feed::{create_feed_item, FeedItem};
use ou_workers::executors::support::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap};
use uuid::Uuid;

/// Bumped when what the drafts are asked changes (`RECORD_DRAFT_VERSION`).
pub const RECORD_DRAFT_VERSION: i64 = 1;
/// Max tokens for record drafting (`RECORD_DRAFT_MAX_TOKENS`).
pub const RECORD_DRAFT_MAX_TOKENS: u32 = 900;
/// Sampling temperature (`RECORD_DRAFT_TEMPERATURE`).
pub const RECORD_DRAFT_TEMPERATURE: f64 = 0.0;
/// Max length of a drafted legal basis / people reason (`MAX_RECORD_DRAFT_REASON_LENGTH`).
pub const MAX_RECORD_DRAFT_REASON_LENGTH: usize = 300;
/// Max stores whose drafts one daily run asks OneUptime AI for (`RECORD_DRAFT_STORES_PER_RUN`).
pub const RECORD_DRAFT_STORES_PER_RUN: usize = 50;
/// Max stores one daily run reads (`MAX_STORES_READ`).
const MAX_STORES_READ: i64 = 2_000;

/// `getRecordDraftInstructions`.
pub fn record_draft_instructions(language: &str) -> String {
    [
        "You are OneUptime AI, drafting one data store's entry in an organization's GDPR record of processing (Article 30), for a person on its privacy or security team to confirm or correct. Your draft is a starting point, not legal advice.",
        "The user message holds the fields to draft (draft), what each lawful basis and each category of people means, and the facts OneUptime's scans know about the store, each with an id (F1, F2...). Draft only the fields in draft, and draft each from the facts alone.",
        "purpose: why the organization holds this data, in one or two plain sentences a regulator reads - what it is used for and by which service or product, from the store's name, description and tags and the services that use it. Never describe the data types alone.",
        "retention: how long the data is kept, in a short phrase, only where a fact says how long: a backup retention, the retention set for telemetry, a tag. Say the days as the fact says them. Where no fact says how long records are kept, leave retention empty.",
        "legalBasis: the one lawful basis from legalBases that fits the purpose best - Contract for what a customer's order or account needs, Legal obligation where a law requires keeping it, Legitimate interests for security, fraud prevention and running the service, Consent for marketing and optional tracking - with a reason in one sentence.",
        "people: the categories of people the data is about, from people, by what the data types, the store and its services say - customers for orders and accounts, employees for HR, patients for health records - with a reason in one sentence. Name only the categories the facts point to.",
        "Cite in facts the ids of every fact a field rests on. A field the facts do not support is null, never a guess. Never name a person.",
        &format!(
            "Write purpose, retention and every reason in the language whose code is \"{language}\". Plain text: no Markdown, no ids in the words."
        ),
        "Answer with one JSON object and nothing else: {\"purpose\": {\"text\": \"...\", \"facts\": [\"F1\"]} or null, \"retention\": {\"text\": \"...\", \"facts\": [\"F4\"]} or null, \"legalBasis\": {\"value\": \"Contract\", \"reason\": \"...\", \"facts\": [\"F2\"]} or null, \"people\": {\"value\": [\"Customers\"], \"reason\": \"...\", \"facts\": [\"F2\"] } or null}. Leave out, or set to null, every field not in draft.",
    ]
    .join("\n\n")
}

fn ids_shape() -> Shape {
    Shape::list(Shape::text(10).one_line().refused_when_too_long(), 30)
}

fn text_field_shape(max_length: usize) -> Shape {
    Shape::optional(Shape::nullable(Shape::Object(vec![
        ("text", Shape::text(max_length * 2).one_line()),
        ("facts", ids_shape()),
    ])))
}

/// `RECORD_DRAFT_ANSWER_SHAPE`.
pub fn record_draft_answer_shape() -> Shape {
    Shape::Object(vec![
        ("purpose", text_field_shape(RECORD_PURPOSE_MAX_LENGTH)),
        ("retention", text_field_shape(RECORD_RETENTION_MAX_LENGTH)),
        (
            "legalBasis",
            Shape::optional(Shape::nullable(Shape::Object(vec![
                ("value", Shape::text(40).one_line()),
                (
                    "reason",
                    Shape::text(MAX_RECORD_DRAFT_REASON_LENGTH * 2).one_line(),
                ),
                ("facts", ids_shape()),
            ]))),
        ),
        (
            "people",
            Shape::optional(Shape::nullable(Shape::Object(vec![
                (
                    "value",
                    Shape::list(Shape::text(40).one_line(), RECORD_PEOPLE.len()),
                ),
                (
                    "reason",
                    Shape::text(MAX_RECORD_DRAFT_REASON_LENGTH * 2).one_line(),
                ),
                ("facts", ids_shape()),
            ]))),
        ),
    ])
}

/// `readRecordDraftAnswer`.
pub fn read_record_draft_answer(content: Option<&str>) -> Option<Value> {
    read_strict_answer(content?, &record_draft_answer_shape())
}

/// Builds the full prompt for record drafting (`buildRecordDraftPrompt`).
pub fn record_draft_prompt(
    built: &AiComplianceFacts,
    fields: &[RecordField],
    language: &str,
) -> Prompt {
    build_record_draft_prompt(&record_draft_instructions(language), built, fields)
}

fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn hold_reason(reason: &str, facts: &[Value], keys: &[String]) -> Option<String> {
    let collapsed = collapse_whitespace(reason);
    let cut = cut_with_ellipsis(&collapsed, MAX_RECORD_DRAFT_REASON_LENGTH);
    if char_count(&cut) < 8 {
        return None;
    }
    let cited: Vec<Value> = facts
        .iter()
        .filter(|fact| {
            fact.get("key")
                .and_then(Value::as_str)
                .is_some_and(|key| keys.iter().any(|k| k == key))
        })
        .cloned()
        .collect();
    unfounded_numbers(&cut, &cited).is_empty().then_some(cut)
}

fn strings_of(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// `holdRecordDraftToFacts`: validates each requested field against the facts given to the model.
pub fn hold_record_draft_to_facts(
    answer: &Value,
    fields: &[RecordField],
    facts: &[Value],
    language: &str,
    now: DateTime<Utc>,
) -> BTreeMap<RecordField, RecordFieldDraft> {
    let mut drafts = BTreeMap::new();
    let drafted_at = now.to_rfc3339_opts(SecondsFormat::Millis, true);
    let make_draft =
        |value: RecordFieldValue, reason: String, keys: Vec<String>| RecordFieldDraft {
            value,
            reason,
            facts_hash: facts_hash(facts, &keys),
            fact_keys: keys,
            drafted_at: drafted_at.clone(),
            language: language.to_string(),
        };

    for &field in fields {
        match field {
            RecordField::Purpose | RecordField::Retention => {
                let key = if field == RecordField::Purpose {
                    "purpose"
                } else {
                    "retention"
                };
                let Some(raw) = answer.get(key).and_then(Value::as_object) else {
                    continue;
                };
                let (max_len, min_len) = if field == RecordField::Purpose {
                    (RECORD_PURPOSE_MAX_LENGTH, 12)
                } else {
                    (RECORD_RETENTION_MAX_LENGTH, 3)
                };
                let Some(held) = hold_text_to_facts(TextToHold {
                    text: raw.get("text"),
                    cited: raw.get("facts"),
                    facts,
                    max_length: max_len,
                    min_length: Some(min_len),
                    is_one_line: None,
                }) else {
                    continue;
                };
                drafts.insert(
                    field,
                    make_draft(
                        RecordFieldValue::Text(held.text),
                        String::new(),
                        held.fact_keys,
                    ),
                );
            }
            RecordField::LegalBasis => {
                let Some(raw) = answer.get("legalBasis").and_then(Value::as_object) else {
                    continue;
                };
                let Some(basis) = raw
                    .get("value")
                    .and_then(Value::as_str)
                    .filter(|v| is_record_legal_basis(v))
                else {
                    continue;
                };
                let keys = fact_keys(facts, &strings_of(raw.get("facts")));
                if keys.is_empty() {
                    continue;
                }
                let Some(reason) = raw
                    .get("reason")
                    .and_then(Value::as_str)
                    .and_then(|r| hold_reason(r, facts, &keys))
                else {
                    continue;
                };
                drafts.insert(
                    field,
                    make_draft(RecordFieldValue::Text(basis.to_string()), reason, keys),
                );
            }
            RecordField::People => {
                let Some(raw) = answer.get("people").and_then(Value::as_object) else {
                    continue;
                };
                let picked: Vec<String> = strings_of(raw.get("value"))
                    .into_iter()
                    .filter(|p| is_record_people(p))
                    .collect();
                let people: Vec<String> = RECORD_PEOPLE
                    .iter()
                    .filter(|(label, _)| picked.iter().any(|p| p == label))
                    .map(|(label, _)| (*label).to_string())
                    .collect();
                if people.is_empty() {
                    continue;
                }
                let keys = fact_keys(facts, &strings_of(raw.get("facts")));
                if keys.is_empty() {
                    continue;
                }
                let Some(reason) = raw
                    .get("reason")
                    .and_then(Value::as_str)
                    .and_then(|r| hold_reason(r, facts, &keys))
                else {
                    continue;
                };
                drafts.insert(
                    field,
                    make_draft(RecordFieldValue::People(people), reason, keys),
                );
            }
        }
    }

    drafts
}

/// `getRecordDraftInputHash`: sixty-four hex digits of version, language, and AI fact data.
pub fn record_draft_input_hash(built: &AiComplianceFacts, language: &str) -> String {
    let payload = json!({
        "version": RECORD_DRAFT_VERSION,
        "language": language,
        "data": Data::List(built.data.clone()).to_value(),
    });
    sha256_hex(&stable_json_text(&payload))
}

/// Store record columns needed to compute statuses (`RECORD_SELECT`).
#[derive(Debug, Clone)]
struct RecordRowColumns {
    kind: String,
    data_categories: Vec<String>,
    purpose: Option<Value>,
    retention: Option<Value>,
    legal_basis: Option<Value>,
    data_subjects: Option<Value>,
    record_drafts: Option<Value>,
}

impl RecordRowColumns {
    fn column(&self, field: RecordField) -> Option<&Value> {
        match field {
            RecordField::Purpose => self.purpose.as_ref(),
            RecordField::Retention => self.retention.as_ref(),
            RecordField::LegalBasis => self.legal_basis.as_ref(),
            RecordField::People => self.data_subjects.as_ref(),
        }
    }

    fn statuses(&self, drafts: &StoreRecordDrafts) -> HashMap<RecordField, RecordFieldStatus> {
        let is_telemetry = telemetry_retention_signal(Some(&self.kind)).is_some();
        let mut out = HashMap::new();
        for field in RECORD_FIELDS {
            let value = read_record_field_value(field, self.column(field));
            out.insert(
                field,
                record_field_status(
                    &value,
                    drafts.fields.get(&field),
                    field == RecordField::Retention && is_telemetry,
                ),
            );
        }
        out
    }

    fn is_drafted_for_record(&self) -> bool {
        !is_declared_kind(&self.kind)
            && self
                .data_categories
                .iter()
                .any(|c| is_personal_data_category(c))
    }

    fn may_take_a_draft(&self) -> bool {
        let drafts = read_store_record_drafts(self.record_drafts.as_ref());
        let statuses = self.statuses(&drafts);
        RECORD_FIELDS.iter().any(|field| {
            !matches!(
                statuses.get(field),
                Some(RecordFieldStatus::Written | RecordFieldStatus::FilledIn)
            )
        })
    }
}

async fn read_record_columns(
    pool: &PgPool,
    project_id: Uuid,
    data_store_id: Uuid,
) -> Result<RecordRowColumns, DbError> {
    let row = sqlx::query(
        r#"SELECT "kind", "dataCategories",
                  to_jsonb("purpose") AS "purpose",
                  to_jsonb("retention") AS "retention",
                  to_jsonb("legalBasis") AS "legalBasis",
                  "dataSubjects", "recordDrafts"
           FROM "DataStore"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(data_store_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|error| DbError::Database(error.to_string()))?
    .ok_or_else(|| DbError::BadData("The data store is gone.".to_string()))?;

    let cats: Option<Value> = row
        .try_get("dataCategories")
        .map_err(|e| DbError::Database(e.to_string()))?;
    let data_categories = cats
        .and_then(|v| v.as_array().cloned())
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let col = |name: &str| -> Result<Option<Value>, DbError> {
        Ok(row
            .try_get::<Option<Value>, _>(name)
            .map_err(|e| DbError::Database(e.to_string()))?
            .filter(|v| !v.is_null()))
    };
    Ok(RecordRowColumns {
        kind: row
            .try_get::<Option<String>, _>("kind")
            .map_err(|e| DbError::Database(e.to_string()))?
            .unwrap_or_default(),
        data_categories,
        purpose: col("purpose")?,
        retention: col("retention")?,
        legal_basis: col("legalBasis")?,
        data_subjects: col("dataSubjects")?,
        record_drafts: col("recordDrafts")?,
    })
}

/// Outcome of drafting one store's record (`RecordDraftOutcome`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordDraftOutcome {
    /// Drafted or proposed at least one field.
    Drafted {
        /// Fields drafted.
        drafted_fields: Vec<RecordField>,
        /// Confirmed fields with a proposed change.
        proposed_fields: Vec<RecordField>,
    },
    /// Nothing was drafted, and why.
    Skipped(RecordDraftSkip),
}

/// Request to draft one store's record.
#[derive(Debug, Clone)]
pub struct RecordDraftRequest<'a> {
    /// The project.
    pub project_id: Uuid,
    /// The store.
    pub data_store_id: Uuid,
    /// `Feature::DraftRecord` (autonomous) or `Feature::DraftRecordOnRequest` (person).
    pub feature: Feature,
    /// Person who asked, when `DraftRecordOnRequest`.
    pub user_id: Option<&'a str>,
    /// Draft again what no person confirmed.
    pub force: bool,
    /// The AI rules that have the store judged; none when a person asks.
    pub rules: &'a WorkRules,
    /// Pre-read data type namer (optional, avoids re-reading per store in daily runs).
    pub namer: Option<&'a DataTypeNamer>,
    /// Reads the connected repositories for the code that declares the store.
    pub code_tasks: Option<&'a CodeTaskApiState>,
    /// Now.
    pub now: DateTime<Utc>,
}

fn field_title(field: RecordField) -> &'static str {
    match field {
        RecordField::Purpose => "Purpose",
        RecordField::Retention => "Retention",
        RecordField::LegalBasis => "Legal Basis",
        RecordField::People => "People It Is About",
    }
}

async fn write_record_draft_timeline(
    service: &PgService,
    project_id: Uuid,
    data_store_id: Uuid,
    drafted_fields: &[RecordField],
    proposed_fields: &[RecordField],
    user_id: Option<&str>,
) {
    let named = |fields: &[RecordField]| -> String {
        fields
            .iter()
            .map(|f| field_title(*f))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut lines: Vec<String> = Vec::new();
    if !drafted_fields.is_empty() {
        let names = named(drafted_fields);
        lines.push(
            FeedMarkdown::template(
                &[
                    "OneUptime AI drafted this store's record of processing for you to review: **",
                    "**.",
                ],
                &[MarkdownArg::Text(&names)],
            )
            .as_str()
            .to_string(),
        );
    }
    if !proposed_fields.is_empty() {
        let names = named(proposed_fields);
        lines.push(
            FeedMarkdown::template(
                &[
                    "A fact the confirmed record rests on changed, so OneUptime AI proposes a change, for you to take or leave: **",
                    "**.",
                ],
                &[MarkdownArg::Text(&names)],
            )
            .as_str()
            .to_string(),
        );
    }
    create_feed_item(
        service,
        DATA_STORE_FEED,
        FeedItem {
            record_id: data_store_id.to_string(),
            project_id: project_id.to_string(),
            event_type: "AiProposed".to_string(),
            feed_info_in_markdown: lines.join("\n\n"),
            display_color: Some(PURPLE_500.to_string()),
            user_id: user_id.map(str::to_string),
            ..FeedItem::default()
        },
    )
    .await;
}

/// `RecordOfProcessingDrafter.draftStore`: drafts one store's record of processing.
pub async fn draft_store_record(
    service: &PgService,
    pool: &PgPool,
    llm: &dyn ProjectLlm,
    req: RecordDraftRequest<'_>,
) -> Result<RecordDraftOutcome, DbError> {
    let by_person = req.feature == Feature::DraftRecordOnRequest;
    let project_id = req.project_id;
    let data_store_id = req.data_store_id;
    match draft_store_record_inner(service, pool, llm, req, by_person).await {
        Ok(outcome) => Ok(outcome),
        Err(error) if by_person => Err(error),
        Err(error) => {
            tracing::error!(
                "DataSecurity AI: could not draft the record of store {data_store_id} of project {project_id}: {error}",
            );
            Ok(RecordDraftOutcome::Skipped(RecordDraftSkip::Failed))
        }
    }
}

async fn draft_store_record_inner(
    service: &PgService,
    pool: &PgPool,
    llm: &dyn ProjectLlm,
    req: RecordDraftRequest<'_>,
    by_person: bool,
) -> Result<RecordDraftOutcome, DbError> {
    if by_person {
        let enable_ai: Option<Option<bool>> = sqlx::query_scalar(
            r#"SELECT "enableAi" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(req.project_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        if enable_ai.flatten() == Some(false) {
            return Err(DbError::BadData(
                ou_ai::governance::AI_DISABLED_MESSAGE.to_string(),
            ));
        }
    }

    let store = read_paperwork_store(pool, req.project_id, req.data_store_id).await?;
    if is_declared_kind(store.record.kind.as_deref().unwrap_or_default()) {
        return Ok(RecordDraftOutcome::Skipped(RecordDraftSkip::Declared));
    }
    if !store
        .record
        .data_categories
        .iter()
        .any(|c| is_personal_data_category(c))
    {
        return Ok(RecordDraftOutcome::Skipped(
            RecordDraftSkip::NotPersonalData,
        ));
    }

    let current = read_record_columns(pool, req.project_id, req.data_store_id).await?;
    let drafts = read_store_record_drafts(current.record_drafts.as_ref());
    let language = language_of_caller(pool, req.project_id, req.user_id).await;
    let dossier = read_record_dossier(pool, req.code_tasks, req.project_id, &store).await;
    let owned_namer = if req.namer.is_none() {
        Some(
            read_data_types(pool, req.project_id)
                .await
                .map_err(|e| DbError::Database(e.to_string()))?
                .0,
        )
    } else {
        None
    };
    let namer = req
        .namer
        .or(owned_namer.as_ref())
        .ok_or_else(|| DbError::Database("DataTypeNamer unavailable".to_string()))?;
    let built = record_facts(&dossier, namer);
    let input_hash = record_draft_input_hash(&built, &language);
    let statuses = current.statuses(&drafts);

    let mut actions: Vec<(RecordField, RecordFieldDraftAction)> = Vec::new();
    for field in RECORD_FIELDS {
        let status = statuses
            .get(&field)
            .copied()
            .unwrap_or(RecordFieldStatus::Empty);
        let action = record_field_draft_action(
            status,
            drafts.fields.get(&field),
            &built.facts,
            drafts.input_hash.as_deref(),
            &input_hash,
            req.force,
        );
        if action != RecordFieldDraftAction::Leave {
            actions.push((field, action));
        }
    }
    if actions.is_empty() {
        return Ok(RecordDraftOutcome::Skipped(RecordDraftSkip::NothingToDraft));
    }

    if !by_person {
        let pick = picked_provider(&req.rules.llm_provider_id);
        match llm.automatic_work_blocker(req.project_id, pick).await {
            Ok(Some(PROVIDER_MISSING)) => {
                return Ok(RecordDraftOutcome::Skipped(RecordDraftSkip::NoLlmProvider));
            }
            Ok(Some(INSUFFICIENT_AI_BALANCE)) => {
                return Ok(RecordDraftOutcome::Skipped(RecordDraftSkip::NoAiCredits));
            }
            Ok(Some(PROJECT_DAILY_LIMIT_REACHED)) => {
                return Ok(RecordDraftOutcome::Skipped(
                    RecordDraftSkip::AiDailyLimitReached,
                ));
            }
            Ok(_) => {}
            Err(error) => return Err(error),
        }
    }

    let fields: Vec<RecordField> = actions.iter().map(|(f, _)| *f).collect();
    let prompt = record_draft_prompt(&built, &fields, &language);
    let user_uuid = req.user_id.and_then(|id| Uuid::parse_str(id).ok());
    let response = ask(
        llm,
        CallRequest {
            project_id: req.project_id,
            user_id: user_uuid,
            feature: req.feature,
            prompt: &prompt,
            max_tokens: RECORD_DRAFT_MAX_TOKENS,
            temperature: Some(RECORD_DRAFT_TEMPERATURE),
            protect_request_parameters: !by_person,
            for_rules: Some(ForRules::new(
                req.rules,
                service,
                pool,
                DATA_STORE_FEED,
                req.data_store_id,
            )),
        },
    )
    .await?;

    let answer = read_record_draft_answer(Some(response.content.as_str()));
    let held = answer
        .as_ref()
        .map(|ans| hold_record_draft_to_facts(ans, &fields, &built.facts, &language, req.now))
        .unwrap_or_default();

    // What a person wrote or confirmed while the model drafted, or while this is saved, stands.
    let mut saved = None;
    for _ in 0..MAX_WRITES {
        let fresh = read_record_columns(pool, req.project_id, req.data_store_id).await?;
        let was = fresh.record_drafts.as_ref();
        let merged = merge_record_drafts(&fresh, &statuses, &actions, &held);
        let next = StoreRecordDrafts {
            version: STORE_RECORD_DRAFTS_VERSION,
            facts: built.facts.clone(),
            fields: merged.fields,
            input_hash: Some(input_hash.clone()),
            drafted_at: Some(req.now.to_rfc3339_opts(SecondsFormat::Millis, true)),
        };
        let next = serde_json::to_value(&next).map_err(|e| DbError::Database(e.to_string()))?;
        let document = SharedDocument::RecordDrafts;
        if document
            .write_where_unchanged(pool, req.data_store_id, was, Some(&next))
            .await?
        {
            saved = Some((merged.drafted, merged.proposed));
            break;
        }
    }
    let (drafted_fields, proposed_fields) = saved.ok_or_else(kept_changing)?;

    if drafted_fields.is_empty() && proposed_fields.is_empty() {
        return Ok(RecordDraftOutcome::Skipped(RecordDraftSkip::NothingHeld));
    }

    write_record_draft_timeline(
        service,
        req.project_id,
        req.data_store_id,
        &drafted_fields,
        &proposed_fields,
        req.user_id,
    )
    .await;

    Ok(RecordDraftOutcome::Drafted {
        drafted_fields,
        proposed_fields,
    })
}

/// The drafts of a record once a model's are among them.
struct MergedDrafts {
    fields: BTreeMap<RecordField, RecordFieldState>,
    /// The fields it drafted.
    drafted: Vec<RecordField>,
    /// The confirmed fields it proposes to change.
    proposed: Vec<RecordField>,
}

/// Puts what a model drafted beside the record as it is by now. A field that is not as the
/// model was asked about it any more, because a person wrote or confirmed it, is left alone.
fn merge_record_drafts(
    fresh: &RecordRowColumns,
    asked_about: &HashMap<RecordField, RecordFieldStatus>,
    actions: &[(RecordField, RecordFieldDraftAction)],
    held: &BTreeMap<RecordField, RecordFieldDraft>,
) -> MergedDrafts {
    let drafts = read_store_record_drafts(fresh.record_drafts.as_ref());
    let statuses = fresh.statuses(&drafts);
    let mut merged = MergedDrafts {
        fields: drafts.fields,
        drafted: Vec::new(),
        proposed: Vec::new(),
    };
    for (field, action) in actions.iter().copied() {
        if statuses.get(&field) != asked_about.get(&field) {
            continue;
        }
        let mut state = merged.fields.get(&field).cloned().unwrap_or_default();
        let draft = held.get(&field).cloned();
        if action == RecordFieldDraftAction::Draft {
            if draft.is_some() {
                merged.drafted.push(field);
            }
            state.draft = draft;
        } else if let Some(draft) = draft {
            state.proposed = Some(draft);
            merged.proposed.push(field);
        }
        if state.draft.is_some() || state.confirmed.is_some() || state.proposed.is_some() {
            merged.fields.insert(field, state);
        } else {
            merged.fields.remove(&field);
        }
    }
    merged
}

/// Outcome of the daily automatic run (`RecordDraftRunOutcome`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecordDraftRunOutcome {
    /// `"ai-off"` or `"rules-unreadable"`, when skipped.
    pub skipped: Option<&'static str>,
    /// Stores OneUptime AI was asked about.
    pub stores_asked: usize,
    /// Stores OneUptime AI drafted for.
    pub stores_drafted: usize,
    /// Why the run stopped before its budget, when it did.
    pub stopped_because: Option<RecordDraftSkip>,
}

const STOPS_THE_RUN: [RecordDraftSkip; 3] = [
    RecordDraftSkip::NoLlmProvider,
    RecordDraftSkip::NoAiCredits,
    RecordDraftSkip::AiDailyLimitReached,
];

/// `RecordOfProcessingDraftRun.run`: daily autonomous record drafting for one project.
pub async fn run_record_drafts_for_project(
    deps: &ExecutorDeps,
    llm: &dyn ProjectLlm,
    code_tasks: Option<&CodeTaskApiState>,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> RecordDraftRunOutcome {
    let mut outcome = RecordDraftRunOutcome::default();
    let run = run_record_drafts_into(deps, llm, code_tasks, project_id, now, &mut outcome);
    if let Err(error) = run.await {
        tracing::error!(
            "DataSecurity AI: could not draft the record of processing of project {project_id}: {error}"
        );
    }
    outcome
}

async fn run_record_drafts_into(
    deps: &ExecutorDeps,
    llm: &dyn ProjectLlm,
    code_tasks: Option<&CodeTaskApiState>,
    project_id: Uuid,
    now: DateTime<Utc>,
    outcome: &mut RecordDraftRunOutcome,
) -> Result<(), String> {
    let pool = &deps.pool;
    let switches: Option<(Option<bool>, Option<bool>)> = sqlx::query_as(
        r#"SELECT "enableAi", "enableAutomaticDataSecurityAi"
           FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| e.to_string())?;
    let Some((enable_ai, enable_auto)) = switches else {
        outcome.skipped = Some("ai-off");
        return Ok(());
    };
    if enable_ai == Some(false) || enable_auto != Some(true) {
        outcome.skipped = Some("ai-off");
        return Ok(());
    }

    let Some(rules) = read_rules(pool, project_id).await else {
        outcome.skipped = Some("rules-unreadable");
        return Ok(());
    };

    let rows = sqlx::query(
        r#"SELECT store."_id", store."name", store."kind", store."provider", store."region",
                  store."environment", store."sensitivity", store."sensitivityOverride",
                  store."providerResourceId", store."dataTypeIds", store."dataCategories",
                  store."exposure", store."isPublicByDesign", store."cloudTags", store."posture",
                  store."estimatedRecords", store."objectCount", store."cloudResourceId",
                  store."serviceId", store."createdByActorType", store."createdByUserId",
                  ARRAY(SELECT link."labelId" FROM "DataStoreLabel" link
                        JOIN "Label" label ON label."_id" = link."labelId" AND label."deletedAt" IS NULL
                        WHERE link."dataStoreId" = store."_id"
                        ORDER BY link."labelId") AS "labelIds",
                  to_jsonb(store."purpose") AS "purpose",
                  to_jsonb(store."retention") AS "retention",
                  to_jsonb(store."legalBasis") AS "legalBasis",
                  store."dataSubjects", store."recordDrafts"
           FROM "DataStore" store
           WHERE store."projectId" = $1 AND COALESCE(store."isArchived", false) = false
             AND store."deletedAt" IS NULL
           ORDER BY store."riskScore" DESC NULLS LAST
           LIMIT $2"#,
    )
    .bind(project_id)
    .bind(MAX_STORES_READ)
    .fetch_all(pool)
    .await
    .map_err(|e| e.to_string())?;

    let mut candidates: Vec<OwnerStore> = Vec::new();
    for row in rows {
        let id: Uuid = row.try_get("_id").map_err(|e| e.to_string())?;
        let kind: String = row
            .try_get::<Option<String>, _>("kind")
            .map_err(|e| e.to_string())?
            .unwrap_or_default();
        let cats = row
            .try_get::<Option<Value>, _>("dataCategories")
            .map_err(|e| e.to_string())?;
        let data_categories: Vec<String> = cats
            .and_then(|v| v.as_array().cloned())
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let col = |name: &str| -> Result<Option<Value>, String> {
            Ok(row
                .try_get::<Option<Value>, _>(name)
                .map_err(|e| e.to_string())?
                .filter(|v| !v.is_null()))
        };
        let record_cols = RecordRowColumns {
            kind: kind.clone(),
            data_categories: data_categories.clone(),
            purpose: col("purpose")?,
            retention: col("retention")?,
            legal_basis: col("legalBasis")?,
            data_subjects: col("dataSubjects")?,
            record_drafts: col("recordDrafts")?,
        };
        if !record_cols.is_drafted_for_record() || !record_cols.may_take_a_draft() {
            continue;
        }
        let dt_ids = row
            .try_get::<Option<Value>, _>("dataTypeIds")
            .map_err(|e| e.to_string())?
            .and_then(|v| v.as_array().cloned())
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let tags: Option<Value> = row.try_get("cloudTags").map_err(|e| e.to_string())?;
        let records: Option<i64> = row.try_get("estimatedRecords").map_err(|e| e.to_string())?;
        let objects: Option<i64> = row.try_get("objectCount").map_err(|e| e.to_string())?;
        let provider_resource_id: Option<String> = row
            .try_get("providerResourceId")
            .map_err(|e| e.to_string())?;
        let label_uuids: Vec<Uuid> = row
            .try_get::<Option<Vec<Uuid>>, _>("labelIds")
            .map_err(|e| e.to_string())?
            .unwrap_or_default();
        let label_ids: Vec<String> = label_uuids
            .into_iter()
            .map(|u| u.to_string().to_lowercase())
            .collect();
        #[allow(clippy::cast_precision_loss)]
        let number = |v: Option<i64>| v.map(|n| n as f64);
        let store_record = super::input::StoreRecord {
            id: id.to_string(),
            name: row.try_get("name").map_err(|e| e.to_string())?,
            kind: Some(kind),
            provider: row.try_get("provider").map_err(|e| e.to_string())?,
            region: row.try_get("region").map_err(|e| e.to_string())?,
            environment: row.try_get("environment").map_err(|e| e.to_string())?,
            sensitivity: row.try_get("sensitivity").map_err(|e| e.to_string())?,
            sensitivity_override: row
                .try_get("sensitivityOverride")
                .map_err(|e| e.to_string())?,
            provider_resource_id: provider_resource_id.clone(),
            data_type_ids: dt_ids,
            data_categories,
            exposure: row.try_get("exposure").map_err(|e| e.to_string())?,
            is_public_by_design: row.try_get("isPublicByDesign").map_err(|e| e.to_string())?,
            cloud_tags: tags
                .as_ref()
                .and_then(Value::as_object)
                .map(super::dossier::jsonb_entries)
                .unwrap_or_default(),
            posture: row.try_get("posture").map_err(|e| e.to_string())?,
            estimated_records: number(records),
            object_count: number(objects),
        };
        candidates.push(OwnerStore {
            id,
            record: store_record,
            cloud_tags: tags,
            service_id: row.try_get("serviceId").map_err(|e| e.to_string())?,
            cloud_resource_id: row.try_get("cloudResourceId").map_err(|e| e.to_string())?,
            provider_resource_id,
            label_ids,
            created_by_actor_type: row
                .try_get("createdByActorType")
                .map_err(|e| e.to_string())?,
            created_by_user_id: row.try_get("createdByUserId").map_err(|e| e.to_string())?,
        });
    }

    if candidates.is_empty() {
        return Ok(());
    }

    let (namer, category_of) = read_data_types(pool, project_id)
        .await
        .map_err(|e| e.to_string())?;

    for store in &candidates {
        if outcome.stores_asked >= RECORD_DRAFT_STORES_PER_RUN {
            break;
        }
        let decided = decide_for_store(pool, project_id, store, &rules, &category_of)
            .await
            .map_err(|e| e.to_string())?;
        let Some((judge, rules)) = decided else {
            continue;
        };
        if judge.autonomy == Autonomy::Off {
            continue;
        }
        let result = draft_store_record(
            &deps.service,
            pool,
            llm,
            RecordDraftRequest {
                project_id,
                data_store_id: store.id,
                feature: Feature::DraftRecord,
                user_id: None,
                force: false,
                rules: &rules,
                namer: Some(&namer),
                code_tasks,
                now,
            },
        )
        .await
        .unwrap_or(RecordDraftOutcome::Skipped(RecordDraftSkip::Failed));

        match result {
            RecordDraftOutcome::Drafted { .. } => {
                outcome.stores_asked += 1;
                outcome.stores_drafted += 1;
            }
            RecordDraftOutcome::Skipped(reason) if STOPS_THE_RUN.contains(&reason) => {
                outcome.stopped_because = Some(reason);
                break;
            }
            RecordDraftOutcome::Skipped(RecordDraftSkip::NothingHeld | RecordDraftSkip::Failed) => {
                outcome.stores_asked += 1;
            }
            RecordDraftOutcome::Skipped(_) => {}
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn holds_record_draft_fields_to_facts() {
        let now = Utc::now();
        let facts = vec![
            json!({ "id": "F1", "key": "store", "kind": "StoreIdentity", "name": "orders-db", "storeKind": "PostgreSQL" }),
            json!({ "id": "F2", "key": "store:retention", "kind": "TelemetryRetention", "signal": "logs", "days": 30 }),
        ];
        let raw = json!({
            "purpose": { "text": "Stores customer order records for the checkout service (F1).", "facts": ["F1"] },
            "retention": { "text": "Kept for 30 days", "facts": ["F2"] },
            "legalBasis": { "value": "Contract", "reason": "Needed to fulfill customer orders.", "facts": ["F1"] },
            "people": { "value": ["Customers", "UnknownGroup"], "reason": "Holds customer order information.", "facts": ["F1"] }
        });
        let parsed = read_record_draft_answer(Some(&raw.to_string()));
        assert!(parsed.is_some());
        if let Some(parsed) = parsed {
            let held = hold_record_draft_to_facts(&parsed, &RECORD_FIELDS, &facts, "en", now);
            assert_eq!(held.len(), 4);
            assert_eq!(
                held[&RecordField::Purpose].value,
                RecordFieldValue::Text(
                    "Stores customer order records for the checkout service.".to_string()
                )
            );
            assert_eq!(
                held[&RecordField::People].value,
                RecordFieldValue::People(vec!["Customers".to_string()])
            );
        }
    }
}
