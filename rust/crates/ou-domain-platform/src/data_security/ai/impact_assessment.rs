//! A store's data protection impact assessment: read, drafted by OneUptime AI when a person asks,
//! and edited part by part (Node's `ImpactAssessmentPrompt.ts` and `ImpactAssessmentDrafter.ts`,
//! #10375, at `9d77202ce4e`).

use super::analysis::{language_of_caller, PURPLE_500};
use super::call::{ask, CallRequest, Feature};
use super::compliance_fact_list::AiComplianceFacts;
use super::compliance_input::{
    build_impact_assessment_prompt, impact_assessment_facts, RecordEntry,
};
use super::engine::read_data_types;
use super::input::Prompt;
use super::record_dossier::{read_impact_assessment_dossier, read_paperwork_store, PaperworkStore};
use super::shared_document::{kept_changing, SharedDocument, MAX_WRITES};
use super::strict_answer::{read_strict_answer, Shape};
use crate::caller_guard::caller_holds_any;
use crate::data_security::feed::{DATA_STORE_FEED, GRAY_500};
use crate::data_security::impact_assessment::{
    edit_impact_assessment_section, hold_impact_assessment_to_facts, impact_assessment_part_title,
    impact_assessment_status, merge_impact_assessment_draft, read_store_impact_assessment,
    stale_impact_assessment_parts, ImpactAssessmentAnswerPart, ImpactAssessmentSection,
    ImpactAssessmentSectionSource, ImpactAssessmentTrigger, ImpactAssessmentTriggerView,
    StoreImpactAssessment, IMPACT_ASSESSMENT_PARTS, MAX_IMPACT_ASSESSMENT_SECTION_LENGTH,
};
use crate::data_security::kinds::is_declared_kind;
use crate::data_security::record_of_processing::RecordFieldStatus;
use crate::data_security::record_reader::{RecordReader, RecordRow};
use crate::data_security::store_change_access::{assert_may_change, may_change};
use chrono::{DateTime, Utc};
use ou_ai::code_task::CodeTaskApiState;
use ou_ai::ProjectLlm;
use ou_database_agent::js::is_js_uuid;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{find_table, DbError, InteractionProps, PgService};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::feed::{create_feed_item, user_markdown, user_text, FeedItem};
use ou_model_hooks::DashboardUrl;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, HashSet};
use uuid::Uuid;

/// `IMPACT_ASSESSMENT_MAX_TOKENS`.
pub const IMPACT_ASSESSMENT_MAX_TOKENS: u32 = 3_000;
/// `IMPACT_ASSESSMENT_TEMPERATURE`.
pub const IMPACT_ASSESSMENT_TEMPERATURE: f64 = 0.0;

/// `NOT_NEEDED_MESSAGE`.
pub const NOT_NEEDED_MESSAGE: &str = "This store does not need an impact assessment: it holds no special category data, no data about many people, and none of its data leaves its people's countries.";
/// `NOTHING_TO_DRAFT_MESSAGE`.
pub const NOTHING_TO_DRAFT_MESSAGE: &str = "Every part of this assessment was written by a person, so there is nothing for OneUptime AI to draft.";
/// `ANSWER_UNREAD_MESSAGE`.
pub const ANSWER_UNREAD_MESSAGE: &str =
    "OneUptime AI's answer could not be read as an assessment. Try again in a moment.";
/// `ISSUES_REFUSED_MESSAGE`.
pub const ISSUES_REFUSED_MESSAGE: &str = "An impact assessment rests on the store's issues, and you may not read Data Security issues in this project.";
/// `ASSESSMENT_CHANGE_REFUSED_MESSAGE`.
pub const ASSESSMENT_CHANGE_REFUSED_MESSAGE: &str = "You may read this store's impact assessment, but not change it. Ask a Project Owner or Project Admin for a role that may edit this data store.";

/// `getImpactAssessmentInstructions`.
pub fn impact_assessment_instructions(language: &str) -> String {
    [
        "You are OneUptime AI, drafting a data protection impact assessment (GDPR Article 35) for one data store, for the organization's privacy team to review, edit and own. Your draft is a starting point, not legal advice.",
        "The user message says why the store needs an assessment (whyItNeedsOne), the parts to write and what each asks (parts), and the facts OneUptime's scans know about the store, each with an id (F1, F2...). Write each part from the facts alone.",
        "Write each part as a few short paragraphs or a list, in plain words for a reader who is not an engineer. Name the store's open issues and say what each risks for the people the data is about. Where the facts do not say something the part asks - why the processing is necessary, a measure that may exist outside what OneUptime sees - say that it is not known from what OneUptime sees and is for the team to complete. Never invent a measure, a number or a recipient.",
        "Cite in facts the ids of every fact a part rests on. A part the facts say nothing for is null.",
        &format!(
            "Write in the language whose code is \"{language}\". Markdown paragraphs and lists only: no headings, no tables, no links, no ids in the words."
        ),
        &format!(
            "Answer with one JSON object and nothing else: {{\"processing\": {{\"markdown\": \"...\", \"facts\": [\"F1\"]}}, \"necessity\": {{...}}, \"risks\": {{...}}, \"measures\": {{...}}}}, one key per part asked, each at most {MAX_IMPACT_ASSESSMENT_SECTION_LENGTH} characters."
        ),
    ]
    .join("\n\n")
}

fn part_shape() -> Shape {
    Shape::optional(Shape::nullable(Shape::Object(vec![
        (
            "markdown",
            Shape::text(MAX_IMPACT_ASSESSMENT_SECTION_LENGTH * 2),
        ),
        (
            "facts",
            Shape::list(Shape::text(10).one_line().refused_when_too_long(), 60),
        ),
    ])))
}

/// `IMPACT_ASSESSMENT_ANSWER_SHAPE`.
pub fn impact_assessment_answer_shape() -> Shape {
    Shape::Object(vec![
        ("processing", part_shape()),
        ("necessity", part_shape()),
        ("risks", part_shape()),
        ("measures", part_shape()),
    ])
}

/// `readImpactAssessmentAnswer`.
pub fn read_impact_assessment_answer(
    content: Option<&str>,
) -> Option<BTreeMap<String, ImpactAssessmentAnswerPart>> {
    let parsed = read_strict_answer(content?, &impact_assessment_answer_shape())?;
    let mut answer = BTreeMap::new();
    for part in IMPACT_ASSESSMENT_PARTS {
        let Some(obj) = parsed.get(part).and_then(Value::as_object) else {
            continue;
        };
        let markdown = obj
            .get("markdown")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let facts = obj
            .get("facts")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        answer.insert(
            part.to_string(),
            ImpactAssessmentAnswerPart { markdown, facts },
        );
    }
    Some(answer)
}

/// Builds the full prompt for drafting an impact assessment (`buildStoreImpactAssessmentPrompt`).
pub fn store_impact_assessment_prompt(
    built: &AiComplianceFacts,
    triggers: &[ImpactAssessmentTriggerView],
    parts: &[&str],
    language: &str,
) -> Prompt {
    build_impact_assessment_prompt(
        &impact_assessment_instructions(language),
        built,
        triggers,
        parts,
    )
}

/// Dependencies for reading, drafting, and editing an impact assessment.
#[derive(Debug, Clone, Copy)]
pub struct ImpactAssessmentDesk<'a> {
    /// Service for permission-checked reads and feeds.
    pub service: &'a PgService,
    /// Database pool.
    pub pool: &'a PgPool,
    /// ClickHouse client (for record reader telemetry retention if needed).
    pub clickhouse: Option<&'a ClickHouseClient>,
    /// Dashboard URL (for user links in timeline).
    pub dashboard: &'a DashboardUrl,
    /// Reads the connected repositories for the code that declares the store.
    pub code_tasks: Option<&'a CodeTaskApiState>,
    /// Project id.
    pub project_id: Uuid,
    /// Now.
    pub now: DateTime<Utc>,
}

struct AssessmentContext {
    store: PaperworkStore,
    row: RecordRow,
    triggers: Vec<ImpactAssessmentTriggerView>,
    assessment: Option<StoreImpactAssessment>,
    built: AiComplianceFacts,
}

fn may_read_issues(props: &InteractionProps) -> bool {
    if props.is_root || props.is_master_admin {
        return true;
    }
    let read_perms = find_table("DataSecurityIssue").map_or(&[][..], |t| t.read_permissions());
    caller_holds_any(props, read_perms)
}

fn record_entries_of(row: &RecordRow) -> Vec<RecordEntry> {
    row.fields
        .iter()
        .filter_map(|view| {
            let chosen = if view.status == RecordFieldStatus::Drafted {
                view.draft
                    .as_ref()
                    .map(|draft| &draft.value)
                    .unwrap_or(&view.value)
            } else {
                &view.value
            };
            let text = chosen.to_text();
            (!text.trim().is_empty()).then_some(RecordEntry {
                field: view.field,
                value: text,
                status: view.status,
            })
        })
        .collect()
}

async fn read_context(
    desk: &ImpactAssessmentDesk<'_>,
    data_store_id: Uuid,
    props: &InteractionProps,
) -> Result<AssessmentContext, DbError> {
    if !may_read_issues(props) {
        return Err(DbError::NotAuthorized(ISSUES_REFUSED_MESSAGE.to_string()));
    }
    let reader = RecordReader {
        service: desk.service,
        pool: desk.pool,
        clickhouse: desk.clickhouse,
        dashboard: desk.dashboard,
    };
    let row = reader
        .read_row(desk.project_id, props, data_store_id, desk.now)
        .await?;
    let store = read_paperwork_store(desk.pool, desk.project_id, data_store_id).await?;
    let kept: Option<Option<Value>> = sqlx::query_scalar(
        r#"SELECT "impactAssessment" FROM "DataStore"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(data_store_id)
    .bind(desk.project_id)
    .fetch_optional(desk.pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;
    let dossier = read_impact_assessment_dossier(
        desk.pool,
        desk.code_tasks,
        desk.project_id,
        &store,
        record_entries_of(&row),
        desk.now,
    )
    .await;
    let (namer, _) = read_data_types(desk.pool, desk.project_id)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
    let built = impact_assessment_facts(&dossier, &namer);
    let triggers = row.impact_assessment.triggers.clone();
    Ok(AssessmentContext {
        store,
        row,
        triggers,
        assessment: read_store_impact_assessment(kept.flatten().as_ref()),
        built,
    })
}

async fn to_response(
    desk: &ImpactAssessmentDesk<'_>,
    props: &InteractionProps,
    context: &AssessmentContext,
    assessment: Option<&StoreImpactAssessment>,
) -> Result<Value, DbError> {
    let enable_ai: Option<Option<bool>> = sqlx::query_scalar(
        r#"SELECT "enableAi" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(desk.project_id)
    .fetch_optional(desk.pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;
    let is_ai_enabled = enable_ai.flatten() != Some(false);
    let can_edit = may_change(desk.service, context.store.id, props).await?;

    let mut editor_ids: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    if let Some(assessment) = assessment {
        for section in assessment.sections.values() {
            if let Some(id) = section
                .edited_by_user_id
                .as_deref()
                .filter(|id| is_js_uuid(id))
            {
                if seen.insert(id.to_string()) {
                    editor_ids.push(id.to_string());
                }
            }
        }
    }
    let project_id_str = desk.project_id.to_string();
    let mut editors: BTreeMap<String, String> = BTreeMap::new();
    for id in editor_ids {
        let name = user_text(desk.service, &id, Some(&project_id_str))
            .await
            .unwrap_or_else(|_| "Somebody".to_string());
        editors.insert(id, name);
    }

    let status = impact_assessment_status(&context.triggers, assessment);
    let stale_parts = stale_impact_assessment_parts(assessment, &context.built.facts);
    let can_draft = can_edit
        && is_ai_enabled
        && !context.triggers.is_empty()
        && IMPACT_ASSESSMENT_PARTS.iter().any(|part| {
            assessment
                .and_then(|a| a.sections.get(*part))
                .is_none_or(|s| s.source != ImpactAssessmentSectionSource::Edited)
        });

    Ok(json!({
        "dataStoreId": context.row.data_store_id,
        "storeName": context.row.name,
        "storeKind": context.row.kind,
        "region": context.row.region,
        "status": status,
        "triggers": context.triggers,
        "assessment": assessment,
        "facts": context.built.facts,
        "staleParts": stale_parts,
        "editors": editors,
        "isAiEnabled": is_ai_enabled,
        "canEdit": can_edit,
        "canDraft": can_draft,
    }))
}

/// `ImpactAssessmentDrafter.read`.
pub async fn read_impact_assessment(
    desk: &ImpactAssessmentDesk<'_>,
    data_store_id: Uuid,
    props: &InteractionProps,
) -> Result<Value, DbError> {
    let context = read_context(desk, data_store_id, props).await?;
    to_response(desk, props, &context, context.assessment.as_ref()).await
}

/// `ImpactAssessmentDrafter.draftForPerson`.
pub async fn draft_impact_assessment_for_person(
    desk: &ImpactAssessmentDesk<'_>,
    llm: &dyn ProjectLlm,
    data_store_id: Uuid,
    props: &InteractionProps,
) -> Result<Value, DbError> {
    let enable_ai: Option<Option<bool>> = sqlx::query_scalar(
        r#"SELECT "enableAi" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(desk.project_id)
    .fetch_optional(desk.pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;
    if enable_ai.flatten() == Some(false) {
        return Err(DbError::BadData(
            ou_ai::governance::AI_DISABLED_MESSAGE.to_string(),
        ));
    }

    let context = read_context(desk, data_store_id, props).await?;
    assert_may_change(
        desk.service,
        data_store_id,
        props,
        ASSESSMENT_CHANGE_REFUSED_MESSAGE,
    )
    .await?;

    if is_declared_kind(context.store.record.kind.as_deref().unwrap_or_default())
        || context.triggers.is_empty()
    {
        return Err(DbError::BadData(NOT_NEEDED_MESSAGE.to_string()));
    }

    let parts: Vec<&str> = IMPACT_ASSESSMENT_PARTS
        .iter()
        .copied()
        .filter(|part| {
            context
                .assessment
                .as_ref()
                .and_then(|a| a.sections.get(*part))
                .is_none_or(|s| s.source != ImpactAssessmentSectionSource::Edited)
        })
        .collect();
    if parts.is_empty() {
        return Err(DbError::BadData(NOTHING_TO_DRAFT_MESSAGE.to_string()));
    }

    let language = language_of_caller(desk.pool, desk.project_id, props.user_id.as_deref()).await;
    let prompt =
        store_impact_assessment_prompt(&context.built, &context.triggers, &parts, &language);
    let user_uuid = props
        .user_id
        .as_deref()
        .and_then(|id| Uuid::parse_str(id).ok());
    let response = ask(
        llm,
        CallRequest {
            project_id: desk.project_id,
            user_id: user_uuid,
            feature: Feature::DraftImpactAssessment,
            prompt: &prompt,
            max_tokens: IMPACT_ASSESSMENT_MAX_TOKENS,
            temperature: Some(IMPACT_ASSESSMENT_TEMPERATURE),
            protect_request_parameters: false,
            rule_picked_provider_id: "",
        },
    )
    .await?;

    let answer = read_impact_assessment_answer(Some(response.content.as_str()));
    let filtered_answer: BTreeMap<String, ImpactAssessmentAnswerPart> = answer
        .unwrap_or_default()
        .into_iter()
        .filter(|(part, _)| parts.contains(&part.as_str()))
        .collect();
    let drafted = hold_impact_assessment_to_facts(&filtered_answer, &context.built.facts, desk.now);
    if drafted.is_empty() {
        return Err(DbError::BadData(ANSWER_UNREAD_MESSAGE.to_string()));
    }

    let triggers: Vec<ImpactAssessmentTrigger> =
        context.triggers.iter().map(|t| t.trigger).collect();
    let merged = write_assessment(desk, data_store_id, |previous| {
        Ok(merge_impact_assessment_draft(
            previous,
            &drafted,
            &context.built.facts,
            &triggers,
            &language,
            desk.now,
        ))
    })
    .await?;

    let feed_md = draft_in_words(&drafted, &merged);
    create_feed_item(
        desk.service,
        DATA_STORE_FEED,
        FeedItem {
            record_id: data_store_id.to_string(),
            project_id: desk.project_id.to_string(),
            event_type: "AiProposed".to_string(),
            feed_info_in_markdown: feed_md.as_str().to_string(),
            display_color: Some(PURPLE_500.to_string()),
            user_id: props.user_id.clone(),
            ..FeedItem::default()
        },
    )
    .await;

    to_response(desk, props, &context, Some(&merged)).await
}

/// Writes the store's assessment as `change` makes it of the one that is there by now: a part
/// somebody wrote while a model drafted, or while this is being saved, stays as they wrote it.
async fn write_assessment(
    desk: &ImpactAssessmentDesk<'_>,
    data_store_id: Uuid,
    change: impl Fn(Option<&StoreImpactAssessment>) -> Result<StoreImpactAssessment, DbError>,
) -> Result<StoreImpactAssessment, DbError> {
    for _ in 0..MAX_WRITES {
        let stored: Option<Option<Value>> = sqlx::query_scalar(
            r#"SELECT "impactAssessment" FROM "DataStore"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(data_store_id)
        .bind(desk.project_id)
        .fetch_optional(desk.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        let Some(was) = stored else {
            return Err(DbError::BadData("The data store is gone.".to_string()));
        };
        let next = change(read_store_impact_assessment(was.as_ref()).as_ref())?;
        let document = if next.sections.is_empty() {
            None
        } else {
            Some(serde_json::to_value(&next).map_err(|e| DbError::Database(e.to_string()))?)
        };
        let is_written = SharedDocument::ImpactAssessment
            .write_where_unchanged(desk.pool, data_store_id, was.as_ref(), document.as_ref())
            .await?;
        if is_written {
            return Ok(next);
        }
    }
    Err(kept_changing())
}

/// What the store's timeline says of a draft: the parts it wrote, and those a person edited
/// while the model wrote them, which stay theirs.
fn draft_in_words(
    drafted: &BTreeMap<String, ImpactAssessmentSection>,
    merged: &StoreImpactAssessment,
) -> MarkdownText {
    let titles = |are_edited: bool| -> String {
        let titles: Vec<&str> = IMPACT_ASSESSMENT_PARTS
            .iter()
            .copied()
            .filter(|part| drafted.contains_key(*part))
            .filter(|part| {
                let section = merged.sections.get(*part);
                section.is_some_and(|s| s.source == ImpactAssessmentSectionSource::Edited)
                    == are_edited
            })
            .map(impact_assessment_part_title)
            .collect();
        titles.join(", ")
    };
    let (written, edited) = (titles(false), titles(true));
    if edited.is_empty() {
        return FeedMarkdown::template(
            &[
                "OneUptime AI drafted this store's data protection impact assessment, for you to review and edit: **",
                "**.",
            ],
            &[MarkdownArg::Text(&written)],
        );
    }
    if written.is_empty() {
        return FeedMarkdown::template(
            &[
                "OneUptime AI drafted this store's data protection impact assessment, but your team edited it in the meantime, so it stays as you wrote it: **",
                "**.",
            ],
            &[MarkdownArg::Text(&edited)],
        );
    }
    FeedMarkdown::template(
        &[
            "OneUptime AI drafted this store's data protection impact assessment, for you to review and edit: **",
            "**. Your team edited this in the meantime, so it stays as you wrote it: **",
            "**.",
        ],
        &[MarkdownArg::Text(&written), MarkdownArg::Text(&edited)],
    )
}

/// `ImpactAssessmentDrafter.editPart`.
pub async fn edit_impact_assessment_part(
    desk: &ImpactAssessmentDesk<'_>,
    data_store_id: Uuid,
    props: &InteractionProps,
    part: &str,
    markdown: &str,
) -> Result<Value, DbError> {
    let context = read_context(desk, data_store_id, props).await?;
    assert_may_change(
        desk.service,
        data_store_id,
        props,
        ASSESSMENT_CHANGE_REFUSED_MESSAGE,
    )
    .await?;

    let language = match context.assessment.as_ref() {
        Some(existing) => existing.language.clone(),
        None => language_of_caller(desk.pool, desk.project_id, props.user_id.as_deref()).await,
    };
    let edited = write_assessment(desk, data_store_id, |previous| {
        edit_impact_assessment_section(
            previous,
            part,
            markdown,
            &context.built.facts,
            props.user_id.as_deref(),
            &language,
            desk.now,
        )
        .map_err(|refusal| DbError::BadData(refusal.to_string()))
    })
    .await?;

    let project_id_str = desk.project_id.to_string();
    let by_whom: Option<MarkdownText> = match props.user_id.as_deref() {
        Some(user_id) => {
            user_markdown(desk.service, desk.dashboard, user_id, Some(&project_id_str))
                .await
                .ok()
        }
        None => None,
    };
    let part_title = impact_assessment_part_title(part);
    let feed_md = match by_whom {
        Some(by_whom) => FeedMarkdown::template(
            &[
                "📝 The impact assessment's **",
                "** was edited by **",
                "**.",
            ],
            &[
                MarkdownArg::Text(part_title),
                MarkdownArg::Markdown(&by_whom),
            ],
        ),
        None => FeedMarkdown::template(
            &["📝 The impact assessment's **", "** was edited."],
            &[MarkdownArg::Text(part_title)],
        ),
    };
    create_feed_item(
        desk.service,
        DATA_STORE_FEED,
        FeedItem {
            record_id: data_store_id.to_string(),
            project_id: desk.project_id.to_string(),
            event_type: "DataStoreUpdated".to_string(),
            feed_info_in_markdown: feed_md.as_str().to_string(),
            display_color: Some(GRAY_500.to_string()),
            user_id: props.user_id.clone(),
            ..FeedItem::default()
        },
    )
    .await;

    let response_assessment = (!edited.sections.is_empty()).then_some(&edited);
    to_response(desk, props, &context, response_assessment).await
}
