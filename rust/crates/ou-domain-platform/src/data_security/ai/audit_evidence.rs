//! A framework's audit evidence: read, drafted by OneUptime AI when a person asks, and edited
//! requirement by requirement (Node's `AuditEvidencePrompt.ts` and `AuditEvidenceDrafter.ts`,
//! #10375, at `9d77202ce4e`).

use super::analysis::language_of_caller;
use super::call::{ask, CallRequest, Feature};
use super::compliance_fact_list::AiComplianceFacts;
use super::compliance_input::{
    audit_evidence_facts, build_audit_evidence_prompt, AuditEvidencePromptRequirement,
};
use super::input::Prompt;
use super::shared_document::{kept_changing, SharedDocument, MAX_WRITES};
use super::strict_answer::{read_strict_answer, Shape};
use crate::caller_guard::caller_holds_any;
use crate::data_security::audit_evidence::{
    audit_evidence_entry_key, edit_audit_evidence_paragraph, hold_audit_evidence_to_facts,
    is_evidence_paragraph_stale, merge_audit_evidence_draft, read_project_audit_evidence,
    requirement_facts, summarize_requirement_facts, AuditEvidenceAnswerParagraph,
    AuditEvidenceParagraphSource, FrameworkAuditEvidence, ProjectAuditEvidence,
    MAX_EVIDENCE_PARAGRAPH_LENGTH,
};
use crate::data_security::audit_evidence_reader::{read_audit_evidence, AuditEvidenceRead};
use crate::data_security::compliance::FRAMEWORKS;
use crate::data_security::record_reader::RecordReader;
use chrono::{DateTime, Utc};
use ou_ai::ProjectLlm;
use ou_database_agent::js::is_js_uuid;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{find_table, DbError, InteractionProps, PgService};
use ou_model_hooks::feed::user_text;
use ou_model_hooks::DashboardUrl;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, HashSet};
use uuid::Uuid;

/// `AUDIT_EVIDENCE_MAX_TOKENS`.
pub const AUDIT_EVIDENCE_MAX_TOKENS: u32 = 4_000;
/// `AUDIT_EVIDENCE_TEMPERATURE`.
pub const AUDIT_EVIDENCE_TEMPERATURE: f64 = 0.0;

/// `STORES_REFUSED_MESSAGE`.
pub const STORES_REFUSED_MESSAGE: &str = "Audit evidence names the stores in each requirement's scope, and you may not read data stores in this project.";
/// `EVIDENCE_NOTHING_TO_DRAFT_MESSAGE`.
pub const EVIDENCE_NOTHING_TO_DRAFT_MESSAGE: &str = "Every paragraph of this evidence was written by a person, so there is nothing for OneUptime AI to draft.";
/// `EVIDENCE_ANSWER_UNREAD_MESSAGE`.
pub const EVIDENCE_ANSWER_UNREAD_MESSAGE: &str =
    "OneUptime AI's answer could not be read as audit evidence. Try again in a moment.";
/// `EVIDENCE_CHANGE_REFUSED_MESSAGE`.
pub const EVIDENCE_CHANGE_REFUSED_MESSAGE: &str = "You may read this audit evidence, but not change it: it is kept with the project's Data Security settings. Ask a Project Owner or Project Admin for a role that may edit them.";

/// Validates the framework parameter as Node's `DataSecurityAPI.readFramework` does.
pub fn read_framework(value: Option<&Value>) -> Result<&'static str, DbError> {
    if let Some(name) = value.and_then(Value::as_str) {
        if let Some(info) = FRAMEWORKS.iter().find(|info| info.framework == name) {
            return Ok(info.framework);
        }
    }
    let all: Vec<&str> = FRAMEWORKS.iter().map(|info| info.framework).collect();
    Err(DbError::BadData(format!(
        "Say which framework: one of {}.",
        all.join(", ")
    )))
}

/// `getAuditEvidenceInstructions`.
pub fn audit_evidence_instructions(language: &str) -> String {
    [
        "You are OneUptime AI, writing the evidence an auditor reads under each requirement of a compliance framework, from what OneUptime Data Security's checks and issue history show. It is evidence for an audit, not a certificate and not legal advice.",
        "The user message names the framework and the period in days, and lists its requirements, each with its status and the ids of its own facts (requirements[].facts), then the facts. Write one paragraph per requirement, from that requirement's own facts alone.",
        "Each paragraph says, in this order and only as far as its facts say it: which stores are in scope; which checks are evidence for the requirement and whether they pass; how many of its issues opened and were fixed in the period, and how fast at the median; the risks accepted under it, with their reasons and when they expire; and what turned it off, and why. Use the facts' own numbers, written as digits. Never round, add up or work out a number of your own, never name a person, and never claim more than the facts show.",
        "A requirement whose status is Not evaluated says that its checks could not judge any store in its scope yet, and never that they pass. One Data Security meets by reading every store says so.",
        "Cite in facts the ids of every fact a paragraph rests on: only that requirement's own.",
        &format!(
            "Write in the language whose code is \"{language}\", in the plain, factual tone of an audit report. Plain text, one paragraph each: no Markdown, no lists, no ids in the words."
        ),
        &format!(
            "Answer with one JSON object and nothing else: {{\"paragraphs\": [{{\"requirement\": \"Art. 32\", \"text\": \"...\", \"facts\": [\"E1\", \"E2\"]}}]}}, one entry per requirement, each text at most {MAX_EVIDENCE_PARAGRAPH_LENGTH} characters."
        ),
    ]
    .join("\n\n")
}

/// `AUDIT_EVIDENCE_ANSWER_SHAPE`.
pub fn audit_evidence_answer_shape() -> Shape {
    Shape::Object(vec![(
        "paragraphs",
        Shape::list(
            Shape::Object(vec![
                (
                    "requirement",
                    Shape::text(40).one_line().refused_when_too_long(),
                ),
                (
                    "text",
                    Shape::text(MAX_EVIDENCE_PARAGRAPH_LENGTH * 2).one_line(),
                ),
                (
                    "facts",
                    Shape::list(Shape::text(10).one_line().refused_when_too_long(), 40),
                ),
            ]),
            20,
        ),
    )])
}

/// `readAuditEvidenceAnswer`.
pub fn read_audit_evidence_answer(
    content: Option<&str>,
) -> Option<Vec<AuditEvidenceAnswerParagraph>> {
    let parsed = read_strict_answer(content?, &audit_evidence_answer_shape())?;
    let items = parsed.get("paragraphs")?.as_array()?;
    let mut paragraphs = Vec::with_capacity(items.len());
    for item in items {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let requirement = obj
            .get("requirement")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let text = obj
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let facts = obj
            .get("facts")
            .and_then(Value::as_array)
            .map(|ids| {
                ids.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        paragraphs.push(AuditEvidenceAnswerParagraph {
            requirement,
            text,
            facts,
        });
    }
    Some(paragraphs)
}

/// `buildFrameworkEvidencePrompt`.
pub fn framework_evidence_prompt(
    built: &AiComplianceFacts,
    framework: &str,
    framework_name: &str,
    period_in_days: i64,
    requirements: &[AuditEvidencePromptRequirement],
    language: &str,
) -> Prompt {
    build_audit_evidence_prompt(
        &audit_evidence_instructions(language),
        built,
        framework,
        framework_name,
        period_in_days,
        requirements,
    )
}

/// Dependencies for reading, drafting, and editing audit evidence.
#[derive(Debug, Clone, Copy)]
pub struct AuditEvidenceDesk<'a> {
    /// Service for permission-checked reads/updates.
    pub service: &'a PgService,
    /// Database pool.
    pub pool: &'a PgPool,
    /// ClickHouse client (for record reader).
    pub clickhouse: Option<&'a ClickHouseClient>,
    /// Dashboard URL (for record reader).
    pub dashboard: &'a DashboardUrl,
    /// Project id.
    pub project_id: Uuid,
    /// Now.
    pub now: DateTime<Utc>,
}

struct EvidenceContext {
    read: AuditEvidenceRead,
    built: AiComplianceFacts,
    stored: Option<FrameworkAuditEvidence>,
}

fn assert_may_read(props: &InteractionProps) -> Result<(), DbError> {
    if props.is_root || props.is_master_admin {
        return Ok(());
    }
    let read_perms = find_table("DataStore").map_or(&[][..], |t| t.read_permissions());
    if caller_holds_any(props, read_perms) {
        Ok(())
    } else {
        Err(DbError::NotAuthorized(STORES_REFUSED_MESSAGE.to_string()))
    }
}

async fn get_or_create_setting_id(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Uuid, DbError> {
    let existing: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "DataSecuritySetting"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;
    if let Some(id) = existing {
        return Ok(id);
    }
    let table = find_table("DataSecuritySetting").ok_or_else(|| {
        DbError::Database("DataSecuritySetting is not in the schema.".to_string())
    })?;
    let mut row = Map::new();
    row.insert("projectId".to_string(), json!(project_id.to_string()));
    let created = service
        .create(table, row, &InteractionProps::root(), Vec::new())
        .await?;
    created
        .record
        .get("_id")
        .and_then(ou_db_pg::relation_id::read)
        .and_then(|id| Uuid::parse_str(&id).ok())
        .ok_or_else(|| DbError::Database("Created DataSecuritySetting had no _id.".to_string()))
}

/// `AuditEvidenceDrafter.mayChangeEvidence`.
pub async fn may_change_evidence(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    props: &InteractionProps,
) -> Result<bool, DbError> {
    if props.is_root || props.is_master_admin {
        return Ok(true);
    }
    let setting_id = get_or_create_setting_id(service, pool, project_id).await?;
    let table = find_table("DataSecuritySetting").ok_or_else(|| {
        DbError::Database("DataSecuritySetting is not in the schema.".to_string())
    })?;
    let update_perms = table.update_permissions();
    if !caller_holds_any(props, update_perms) {
        return Ok(false);
    }
    let mut query = Map::new();
    query.insert("_id".to_string(), json!(setting_id.to_string()));
    query.insert("projectId".to_string(), json!(project_id.to_string()));
    let select = Map::from_iter([("_id".to_string(), json!(true))]);
    match service
        .find_by(table, query, Some(&select), None, 0, 1, props, false)
        .await
    {
        Ok(found) => Ok(!found.rows.is_empty()),
        Err(DbError::NotAuthorized(_)) => Ok(false),
        Err(other) => Err(other),
    }
}

/// Whether the caller may change the paragraphs of this evidence: with permission to change the
/// project's settings, and to read every store that the paragraphs are about.
async fn may_change(
    desk: &AuditEvidenceDesk<'_>,
    context: &EvidenceContext,
    props: &InteractionProps,
) -> Result<bool, DbError> {
    Ok(context.read.reads_every_store
        && may_change_evidence(desk.service, desk.pool, desk.project_id, props).await?)
}

async fn assert_may_change_evidence(
    desk: &AuditEvidenceDesk<'_>,
    context: &EvidenceContext,
    props: &InteractionProps,
) -> Result<(), DbError> {
    if !may_change(desk, context, props).await? {
        return Err(DbError::NotAuthorized(
            EVIDENCE_CHANGE_REFUSED_MESSAGE.to_string(),
        ));
    }
    Ok(())
}

async fn read_context(
    desk: &AuditEvidenceDesk<'_>,
    framework: &str,
    period_in_days: i64,
    props: &InteractionProps,
) -> Result<EvidenceContext, DbError> {
    assert_may_read(props)?;
    let read = read_audit_evidence(
        desk.service,
        desk.pool,
        desk.project_id,
        framework,
        period_in_days,
        props,
        desk.now,
    )
    .await?;
    let audit_evidence: Option<Option<Value>> = sqlx::query_scalar(
        r#"SELECT "auditEvidence" FROM "DataSecuritySetting"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC LIMIT 1"#,
    )
    .bind(desk.project_id)
    .fetch_optional(desk.pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;
    let project = read_project_audit_evidence(audit_evidence.flatten().as_ref());
    let key = audit_evidence_entry_key(framework, period_in_days);
    // A paragraph is about every store in the framework's scope: told to who may read them all.
    let stored = project
        .entries
        .get(&key)
        .filter(|_| read.reads_every_store)
        .cloned();
    let built = audit_evidence_facts(framework, period_in_days, &read.requirements);
    Ok(EvidenceContext {
        read,
        built,
        stored,
    })
}

/// Writes the evidence of one framework and period as `change` makes it of the one that is there
/// by now: a paragraph somebody wrote while a model drafted, or while this is being saved, stays
/// as they wrote it.
async fn write_entry(
    desk: &AuditEvidenceDesk<'_>,
    framework: &str,
    period_in_days: i64,
    change: impl Fn(Option<&FrameworkAuditEvidence>) -> Result<FrameworkAuditEvidence, DbError>,
) -> Result<FrameworkAuditEvidence, DbError> {
    let setting_id = get_or_create_setting_id(desk.service, desk.pool, desk.project_id).await?;
    let key = audit_evidence_entry_key(framework, period_in_days);
    for _ in 0..MAX_WRITES {
        let stored: Option<Option<Value>> = sqlx::query_scalar(
            r#"SELECT "auditEvidence" FROM "DataSecuritySetting"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(setting_id)
        .bind(desk.project_id)
        .fetch_optional(desk.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        let was = stored.flatten();
        let mut project: ProjectAuditEvidence = read_project_audit_evidence(was.as_ref());
        let next = change(project.entries.get(&key))?;
        project.entries.insert(key.clone(), next.clone());
        let document =
            serde_json::to_value(&project).map_err(|e| DbError::Database(e.to_string()))?;
        let is_written = SharedDocument::AuditEvidence
            .write_where_unchanged(desk.pool, setting_id, was.as_ref(), Some(&document))
            .await?;
        if is_written {
            return Ok(next);
        }
    }
    Err(kept_changing())
}

async fn to_response(
    desk: &AuditEvidenceDesk<'_>,
    framework: &str,
    period_in_days: i64,
    props: &InteractionProps,
    context: &EvidenceContext,
    stored: Option<&FrameworkAuditEvidence>,
) -> Result<Value, DbError> {
    let mut requirements: Vec<Value> =
        Vec::with_capacity(context.read.framework.requirements.len());
    let mut any_draftable = false;
    for req in &context.read.framework.requirements {
        let own = requirement_facts(&context.built.facts, &req.requirement);
        let paragraph = stored.and_then(|s| s.paragraphs.get(&req.requirement));
        let is_stale =
            paragraph.is_some_and(|p| is_evidence_paragraph_stale(p, &context.built.facts));
        if paragraph.is_none_or(|p| p.source != AuditEvidenceParagraphSource::Edited) {
            any_draftable = true;
        }
        requirements.push(json!({
            "requirement": req.requirement,
            "title": req.title,
            "status": req.status,
            "facts": own,
            "paragraph": paragraph,
            "isParagraphStale": is_stale,
            "summary": summarize_requirement_facts(&own),
        }));
    }

    let readable: HashSet<String> = context.read.readable_store_ids.iter().cloned().collect();
    let reader = RecordReader {
        service: desk.service,
        pool: desk.pool,
        clickhouse: desk.clickhouse,
        dashboard: desk.dashboard,
    };
    let record_rows = reader
        .read(desk.project_id, props, None, desk.now)
        .await?
        .rows
        .into_iter()
        .filter(|row| readable.contains(&row.data_store_id.to_lowercase()))
        .collect::<Vec<_>>();

    let enable_ai: Option<Option<bool>> = sqlx::query_scalar(
        r#"SELECT "enableAi" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(desk.project_id)
    .fetch_optional(desk.pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;
    let is_ai_enabled = enable_ai.flatten() != Some(false);
    let can_edit = may_change(desk, context, props).await?;

    let project_id_str = desk.project_id.to_string();
    let mut editors: BTreeMap<String, String> = BTreeMap::new();
    if let Some(stored) = stored {
        for paragraph in stored.paragraphs.values() {
            if let Some(id) = paragraph
                .edited_by_user_id
                .as_deref()
                .filter(|id| is_js_uuid(id))
            {
                if !editors.contains_key(id) {
                    let name = user_text(desk.service, id, Some(&project_id_str))
                        .await
                        .unwrap_or_else(|_| "Somebody".to_string());
                    editors.insert(id.to_string(), name);
                }
            }
        }
    }

    let mut response = Map::from_iter([
        ("framework".to_string(), json!(framework)),
        (
            "fullName".to_string(),
            json!(context.read.framework.full_name),
        ),
        ("scope".to_string(), json!(context.read.framework.scope)),
        ("score".to_string(), json!(context.read.framework.score)),
        (
            "storesInScope".to_string(),
            json!(context.read.framework.stores_in_scope),
        ),
        ("periodInDays".to_string(), json!(period_in_days)),
        ("requirements".to_string(), Value::Array(requirements)),
        ("record".to_string(), json!(record_rows)),
        (
            "issueHistory".to_string(),
            json!(context.read.issue_history),
        ),
        ("editors".to_string(), json!(editors)),
        ("isAiEnabled".to_string(), json!(is_ai_enabled)),
        ("canEdit".to_string(), json!(can_edit)),
        (
            "canDraft".to_string(),
            json!(can_edit && is_ai_enabled && any_draftable),
        ),
    ]);
    if let Some(drafted_at) = stored.and_then(|s| s.drafted_at.as_ref()) {
        response.insert("draftedAt".to_string(), json!(drafted_at));
    }
    if let Some(language) = stored.map(|s| &s.language) {
        response.insert("language".to_string(), json!(language));
    }
    Ok(Value::Object(response))
}

/// `AuditEvidenceDrafter.read`.
pub async fn read_framework_audit_evidence(
    desk: &AuditEvidenceDesk<'_>,
    framework: &str,
    period_in_days: i64,
    props: &InteractionProps,
) -> Result<Value, DbError> {
    let context = read_context(desk, framework, period_in_days, props).await?;
    to_response(
        desk,
        framework,
        period_in_days,
        props,
        &context,
        context.stored.as_ref(),
    )
    .await
}

/// `AuditEvidenceDrafter.draftForPerson`.
pub async fn draft_framework_audit_evidence(
    desk: &AuditEvidenceDesk<'_>,
    llm: &dyn ProjectLlm,
    framework: &str,
    period_in_days: i64,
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

    let context = read_context(desk, framework, period_in_days, props).await?;
    assert_may_change_evidence(desk, &context, props).await?;

    let to_draft: Vec<AuditEvidencePromptRequirement> = context
        .read
        .framework
        .requirements
        .iter()
        .filter(|req| {
            context
                .stored
                .as_ref()
                .and_then(|s| s.paragraphs.get(&req.requirement))
                .is_none_or(|p| p.source != AuditEvidenceParagraphSource::Edited)
        })
        .map(|req| AuditEvidencePromptRequirement {
            requirement: req.requirement.clone(),
            title: req.title.clone(),
            status: req.status.clone(),
        })
        .collect();

    if to_draft.is_empty() {
        return Err(DbError::BadData(
            EVIDENCE_NOTHING_TO_DRAFT_MESSAGE.to_string(),
        ));
    }

    let language = language_of_caller(desk.pool, desk.project_id, props.user_id.as_deref()).await;
    let prompt = framework_evidence_prompt(
        &context.built,
        framework,
        &context.read.framework.full_name,
        period_in_days,
        &to_draft,
        &language,
    );
    let user_uuid = props
        .user_id
        .as_deref()
        .and_then(|id| Uuid::parse_str(id).ok());
    let response = ask(
        llm,
        CallRequest {
            project_id: desk.project_id,
            user_id: user_uuid,
            feature: Feature::DraftAuditEvidence,
            prompt: &prompt,
            max_tokens: AUDIT_EVIDENCE_MAX_TOKENS,
            temperature: Some(AUDIT_EVIDENCE_TEMPERATURE),
            protect_request_parameters: false,
            rule_picked_provider_id: "",
        },
    )
    .await?;

    let asked: HashSet<&str> = to_draft.iter().map(|r| r.requirement.as_str()).collect();
    let answer = read_audit_evidence_answer(Some(response.content.as_str())).unwrap_or_default();
    let filtered: Vec<AuditEvidenceAnswerParagraph> = answer
        .into_iter()
        .filter(|p| asked.contains(p.requirement.as_str()))
        .collect();
    let drafted =
        hold_audit_evidence_to_facts(framework, &filtered, &context.built.facts, desk.now);
    if drafted.is_empty() {
        return Err(DbError::BadData(EVIDENCE_ANSWER_UNREAD_MESSAGE.to_string()));
    }

    let stored = write_entry(desk, framework, period_in_days, |previous| {
        Ok(merge_audit_evidence_draft(
            previous,
            framework,
            period_in_days,
            &drafted,
            &context.built.facts,
            &language,
            desk.now,
        ))
    })
    .await?;

    to_response(
        desk,
        framework,
        period_in_days,
        props,
        &context,
        Some(&stored),
    )
    .await
}

/// `AuditEvidenceDrafter.editParagraph`.
pub async fn edit_framework_audit_evidence(
    desk: &AuditEvidenceDesk<'_>,
    framework: &str,
    period_in_days: i64,
    requirement: &str,
    text: &str,
    props: &InteractionProps,
) -> Result<Value, DbError> {
    let context = read_context(desk, framework, period_in_days, props).await?;
    assert_may_change_evidence(desk, &context, props).await?;

    let language = match context.stored.as_ref() {
        Some(existing) => existing.language.clone(),
        None => language_of_caller(desk.pool, desk.project_id, props.user_id.as_deref()).await,
    };
    let stored = write_entry(desk, framework, period_in_days, |previous| {
        edit_audit_evidence_paragraph(
            previous,
            framework,
            period_in_days,
            requirement,
            text,
            &context.built.facts,
            props.user_id.as_deref(),
            &language,
            desk.now,
        )
        .map_err(|refusal| DbError::BadData(refusal.to_string()))
    })
    .await?;

    to_response(
        desk,
        framework,
        period_in_days,
        props,
        &context,
        Some(&stored),
    )
    .await
}
