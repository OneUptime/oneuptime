//! A security case's exposure assessment, read, started, written up by OneUptime AI and edited
//! (`read`, `assess`, `startOnItsOwn`, `draftForPerson`, `draftOnItsOwn`, `editPart` and
//! `toResponse` of Node's `Server/Utils/AI/DataSecurity/ExposureAssessmentDrafter.ts` at
//! `9d77202ce4e`, #10377).
//!
//! When a store of sensitive data was open to people who should not read it, the questions that
//! follow come under a deadline: for how long was it open, did anyone read it, whose data was in
//! it, and which law says to tell whom, by when. Plain code works the answers out every time the
//! assessment is read ([`super::reader`], [`super::view`]), so it always says what is true now. The
//! case keeps only what is not worked out ([`super::stored`]): which store it is about and who
//! started it, where a person said the people live, and OneUptime AI's write-up - what it means, a
//! notice to the regulator, a notice to the people affected and an internal summary - each held to
//! the facts it rests on, and each one a person edited theirs from then on ([`super::drafts`]).
//!
//! - Data Security starts one on its own when it opens a case for a Critical exposure of a store
//!   with Restricted or Confidential data ([`start_on_its_own`]), and OneUptime AI writes it up
//!   there as the project's Data Security AI rules allow ([`draft_on_its_own`]);
//! - a person starts one on any case about a store they may read ([`assess`]), and asks OneUptime
//!   AI for the write-up ([`draft_for_person`]) or writes a part themselves ([`edit_part`]).
//!
//! Its readers are the case's who may read the store and its findings too, since it names what
//! the store holds; to change it, they may edit the case as well. The case's timeline says when
//! it was started, written up or edited - never what it says. Nothing is sent anywhere: a notice is
//! text a person edits and copies.

use super::drafts::{edit_draft, hold_drafts_to_facts, merge_drafts};
use super::log_reads::{LogRead, LogReadStatus};
use super::prompt::{
    case_exposure_prompt, read_exposure_assessment_answer, EXPOSURE_ASSESSMENT_MAX_TOKENS,
    EXPOSURE_ASSESSMENT_TEMPERATURE,
};
use super::reader::{
    may_change, may_read_access_of, read_access_logs, read_checklist, read_scope, read_view,
    CaseScope, CaseStore, ReadExposure, Said, CHANGE_REFUSED_MESSAGE, NOT_ABOUT_A_STORE_MESSAGE,
};
use super::reads::ReadsLogged;
use super::s3_access_logs::{S3LogReadLimitsInTime, JOB_LOG_READ_LIMITS, PERSON_LOG_READ_LIMITS};
use super::stored::{
    draftable_parts, read_stored, set_data_held_for, set_people_places, stale_parts, start,
    DraftPart, Starter, StoredAssessment,
};
use crate::data_security::ai::analysis::{project_language, PURPLE_500};
use crate::data_security::ai::call::{ask, picked_provider, CallRequest, Feature, ForRules};
use crate::data_security::ai::compliance_fact_list::AiComplianceFacts;
use crate::data_security::ai::exposure_facts::exposure_assessment_facts;
use crate::data_security::ai::plan::WorkRules;
use crate::data_security::impact_assessment::ImpactAssessmentSection;
use chrono::{DateTime, Utc};
use ou_ai::run_queue::{INSUFFICIENT_AI_BALANCE, PROJECT_DAILY_LIMIT_REACHED, PROVIDER_MISSING};
use ou_ai::ProjectLlm;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{DbError, InteractionProps, PgService, UserType};
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::feed::{
    create_feed_item, user_markdown, user_text, FeedItem, FeedTable, GRAY_500,
};
use ou_model_hooks::DashboardUrl;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::BTreeMap;
use uuid::Uuid;

/// `PICK_A_STORE_MESSAGE`.
pub const PICK_A_STORE_MESSAGE: &str =
    "This case is about more than one data store. Say which store to assess.";

/// `NOT_ASSESSED_MESSAGE`.
pub const NOT_ASSESSED_MESSAGE: &str =
    "This case has no exposure assessment yet. Assess the exposure first.";

/// `NOTHING_TO_DRAFT_MESSAGE`.
pub const NOTHING_TO_DRAFT_MESSAGE: &str = "A person wrote every part of this assessment's write-up, so there is nothing for OneUptime AI to draft.";

/// `ANSWER_UNREAD_MESSAGE`.
pub const ANSWER_UNREAD_MESSAGE: &str = "OneUptime AI's write-up did not hold to the assessment's facts, so none of it was kept. Try again in a moment, or write the notices yourself.";

/// The language OneUptime writes in when a person picked none (`DEFAULT_READER_LANGUAGE`).
const DEFAULT_LANGUAGE: &str = "en";

/// A security case's timeline (`SecurityCaseFeed`).
pub const SECURITY_CASE_FEED: FeedTable = FeedTable {
    table: "SecurityCaseFeed",
    record_column: "securityCaseId",
    event_type_column: "securityCaseFeedEventType",
};

/// `SecurityCaseFeedEventType.ExposureAssessment`.
const EXPOSURE_ASSESSMENT_EVENT: &str = "ExposureAssessment";

/// What the assessment of a case is read and started with.
#[derive(Debug, Clone, Copy)]
pub struct Desk<'a> {
    /// The service, for what is read as the caller.
    pub service: &'a PgService,
    /// The database, for what is read and written as OneUptime.
    pub pool: &'a PgPool,
    /// The change events, when this server reads them.
    pub clickhouse: Option<&'a ClickHouseClient>,
    /// Where a person's page is, for the timeline to link them.
    pub dashboard: &'a DashboardUrl,
    /// The clouds this server reaches, for reading S3 access logs.
    pub clouds: Option<&'a Clouds>,
    /// The encryption secret, and the one before it, for decrypting cloud connections.
    pub secrets: (&'a str, Option<&'a str>),
    /// The project.
    pub project_id: Uuid,
    /// Now.
    pub now: DateTime<Utc>,
}

/// What plain code works out now, and the facts OneUptime AI is told of it (`AssessmentContext`).
#[derive(Debug, Clone)]
struct Context {
    stored: StoredAssessment,
    read: ReadExposure,
    built: AiComplianceFacts,
}

/// `readContext`.
async fn read_context(
    desk: &Desk<'_>,
    scope: &CaseScope,
    stored: &StoredAssessment,
) -> Result<Context, DbError> {
    let data_store_id = Uuid::parse_str(&stored.data_store_id)
        .map_err(|_| DbError::NotFound(NOT_ABOUT_A_STORE_MESSAGE.to_string()))?;
    let read = read_view(
        desk.pool,
        desk.clickhouse,
        desk.project_id,
        scope.security_case_id,
        data_store_id,
        Said {
            places_named: stored
                .people_live_in
                .as_ref()
                .map(|people| people.places.as_slice()),
            holds_for_another: stored
                .data_held_for
                .as_ref()
                .map(|held_for| held_for.for_another),
            log_read: stored.log_read.as_ref(),
        },
        desk.now,
    )
    .await?;
    let built = exposure_assessment_facts(&read.store, &read.view, None);
    Ok(Context {
        stored: stored.clone(),
        read,
        built,
    })
}

/// `read`: the assessment as the caller may read it, with what plain code works out now.
pub async fn read(
    desk: &Desk<'_>,
    security_case_id: Uuid,
    props: &InteractionProps,
) -> Result<Value, DbError> {
    let scope = read_scope(
        desk.service,
        desk.pool,
        desk.project_id,
        security_case_id,
        props,
    )
    .await?;
    let context = match &scope.stored {
        Some(stored) => Some(read_context(desk, &scope, stored).await?),
        None => None,
    };
    to_response(desk, props, &scope, context.as_ref()).await
}

/// `pickStore`: the store to assess - the one asked for, else the one assessed, else the one the
/// case is about.
fn pick_store(scope: &CaseScope, requested: Option<Uuid>) -> Result<String, DbError> {
    let ids: Vec<&str> = scope
        .stores
        .iter()
        .map(|store| store.data_store_id.as_str())
        .collect();
    let not_about = || DbError::NotFound(NOT_ABOUT_A_STORE_MESSAGE.to_string());
    if let Some(requested) = requested {
        let requested = requested.to_string();
        return if ids.contains(&requested.as_str()) {
            Ok(requested)
        } else {
            Err(not_about())
        };
    }
    if let Some(stored) = &scope.stored {
        if ids.contains(&stored.data_store_id.as_str()) {
            return Ok(stored.data_store_id.clone());
        }
    }
    match ids.as_slice() {
        [] => Err(not_about()),
        [only] => Ok((*only).to_string()),
        _ => Err(DbError::BadData(PICK_A_STORE_MESSAGE.to_string())),
    }
}

/// `UserLanguage.getLanguage`: the language a person picked, else English.
async fn user_language(pool: &PgPool, user_id: &str) -> String {
    let Ok(user_id) = Uuid::parse_str(user_id) else {
        return DEFAULT_LANGUAGE.to_string();
    };
    let language: Result<Option<Option<String>>, sqlx::Error> = sqlx::query_scalar(
        r#"SELECT "language" FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(user_id)
    .fetch_optional(pool)
    .await;
    language
        .ok()
        .flatten()
        .flatten()
        .and_then(|language| ou_i18n::to_supported_language(language.trim()))
        .unwrap_or(DEFAULT_LANGUAGE)
        .to_string()
}

/// `languageOf`: the language of the person who asked, else the project's.
async fn language_of(desk: &Desk<'_>, props: &InteractionProps) -> String {
    match props.user_id.as_deref() {
        Some(user_id) => user_language(desk.pool, user_id).await,
        None => project_language(desk.pool, desk.project_id).await,
    }
}

/// `save`: the case's own column, round its hooks - nobody reads it through the API.
async fn save(
    pool: &PgPool,
    security_case_id: Uuid,
    assessment: &StoredAssessment,
) -> Result<(), DbError> {
    sqlx::query(
        r#"UPDATE "SecurityCase" SET "exposureAssessment" = $2, "updatedAt" = now()
           WHERE "_id" = $1"#,
    )
    .bind(security_case_id)
    .bind(assessment.to_json())
    .execute(pool)
    .await
    .map_err(|error| DbError::Database(error.to_string()))?;
    Ok(())
}

/// What the timeline says of a start, by whom when a person started it.
fn started_line(by_whom: Option<&str>) -> String {
    const WHAT: &str = "how long the store was open, who could read it, whose data it was and which breach laws may apply. It is on the case's Overview, under Was It a Breach?";
    match by_whom.filter(|name| !name.is_empty()) {
        Some(name) => format!("**{name}** assessed this exposure: {WHAT}"),
        None => format!("This exposure was assessed: {WHAT}"),
    }
}

/// `writeTimeline`: one line on the case's timeline - what happened to the assessment, never what
/// it says. A line that cannot be written is logged, and the assessment stands.
async fn write_timeline(
    desk: &Desk<'_>,
    security_case_id: Uuid,
    user_id: Option<&str>,
    color: &str,
    line: impl FnOnce(Option<&MarkdownText>) -> String,
) {
    let project_id = desk.project_id.to_string();
    let by_whom = match user_id {
        Some(user_id) => {
            match user_markdown(desk.service, desk.dashboard, user_id, Some(&project_id)).await {
                Ok(name) => Some(name),
                Err(error) => {
                    tracing::error!(
                        "DataSecurity: could not write the timeline of security case {security_case_id}'s exposure assessment: {error}"
                    );
                    return;
                }
            }
        }
        None => None,
    };
    create_feed_item(
        desk.service,
        SECURITY_CASE_FEED,
        FeedItem {
            record_id: security_case_id.to_string(),
            project_id,
            event_type: EXPOSURE_ASSESSMENT_EVENT.to_string(),
            feed_info_in_markdown: line(by_whom.as_ref()),
            display_color: Some(color.to_string()),
            user_id: user_id.map(str::to_string),
            ..FeedItem::default()
        },
    )
    .await;
}

/// `assess`: a person starts the case's assessment - of the one store it is about, or the store
/// they pick. Asking again for the same store changes nothing; for another store, the assessment
/// starts over for that one.
pub async fn assess(
    desk: &Desk<'_>,
    security_case_id: Uuid,
    props: &InteractionProps,
    data_store_id: Option<Uuid>,
) -> Result<Value, DbError> {
    if !may_change(desk.service, security_case_id, props).await? {
        return Err(DbError::NotAuthorized(CHANGE_REFUSED_MESSAGE.to_string()));
    }
    let scope = read_scope(
        desk.service,
        desk.pool,
        desk.project_id,
        security_case_id,
        props,
    )
    .await?;
    let picked = pick_store(&scope, data_store_id)?;
    if scope
        .stored
        .as_ref()
        .map(|stored| stored.data_store_id.as_str())
        != Some(picked.as_str())
    {
        let started = start(
            &picked,
            Starter::Person,
            props.user_id.clone(),
            &language_of(desk, props).await,
            desk.now,
        );
        save(desk.pool, security_case_id, &started).await?;
        write_timeline(
            desk,
            security_case_id,
            props.user_id.as_deref(),
            PURPLE_500,
            |by_whom| started_line(by_whom.map(MarkdownText::as_str)),
        )
        .await;
    }
    read(desk, security_case_id, props).await
}

/// What the case keeps now, read as OneUptime: `None` when the case is gone, `Some(None)` when it
/// keeps no assessment.
async fn read_kept(
    desk: &Desk<'_>,
    security_case_id: Uuid,
) -> Result<Option<Option<Value>>, DbError> {
    sqlx::query_scalar(
        r#"SELECT "exposureAssessment" FROM "SecurityCase"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(security_case_id)
    .bind(desk.project_id)
    .fetch_optional(desk.pool)
    .await
    .map_err(|error| DbError::Database(error.to_string()))
}

/// `startOnItsOwn`: Data Security starts the assessment on its own, as it opens a case for a
/// Critical exposure - once per case, never over one already started. Whether it started one.
pub async fn start_on_its_own(
    desk: &Desk<'_>,
    security_case_id: Uuid,
    data_store_id: Uuid,
) -> Result<bool, DbError> {
    let Some(kept) = read_kept(desk, security_case_id).await? else {
        return Ok(false);
    };
    if read_stored(kept.as_ref()).is_some() {
        return Ok(false);
    }
    let started = start(
        &data_store_id.to_string(),
        Starter::DataSecurity,
        None,
        &project_language(desk.pool, desk.project_id).await,
        desk.now,
    );
    save(desk.pool, security_case_id, &started).await?;
    write_timeline(desk, security_case_id, None, PURPLE_500, |_| {
        "Data Security assessed this exposure: how long the store was open, who could read it, whose data it was and which breach laws may apply. It is on the case's Overview, under Was It a Breach?".to_string()
    })
    .await;
    Ok(true)
}

/// The case's assessment as a person may change it: refused unless they may change it, and
/// unless the case has one.
async fn changeable(
    desk: &Desk<'_>,
    security_case_id: Uuid,
    props: &InteractionProps,
) -> Result<(CaseScope, StoredAssessment), DbError> {
    if !may_change(desk.service, security_case_id, props).await? {
        return Err(DbError::NotAuthorized(CHANGE_REFUSED_MESSAGE.to_string()));
    }
    let scope = read_scope(
        desk.service,
        desk.pool,
        desk.project_id,
        security_case_id,
        props,
    )
    .await?;
    let stored = scope
        .stored
        .clone()
        .ok_or_else(|| DbError::BadData(NOT_ASSESSED_MESSAGE.to_string()))?;
    Ok((scope, stored))
}

/// What the timeline says when a person says where the people live.
fn people_places_line(by_whom: Option<&str>) -> String {
    match by_whom.filter(|name| !name.is_empty()) {
        Some(name) => format!("**{name}** said where the people the exposed data is about live. The exposure assessment's breach laws follow it."),
        None => "Where the people the exposed data is about live was said. The exposure assessment's breach laws follow it.".to_string(),
    }
}

/// `setPeoplePlaces`: where a person says the people the data is about live - the places the
/// breach laws are applied with from then on. None takes the answer back.
pub async fn set_people_places_for_person(
    desk: &Desk<'_>,
    security_case_id: Uuid,
    props: &InteractionProps,
    places: &[Value],
) -> Result<Value, DbError> {
    let (_, stored) = changeable(desk, security_case_id, props).await?;
    let updated = set_people_places(&stored, places, props.user_id.clone(), desk.now);
    save(desk.pool, security_case_id, &updated).await?;
    write_timeline(
        desk,
        security_case_id,
        props.user_id.as_deref(),
        GRAY_500,
        |by_whom| people_places_line(by_whom.map(MarkdownText::as_str)),
    )
    .await;
    read(desk, security_case_id, props).await
}

/// What the timeline says when a person says whose data the store holds: for another
/// organization, the organization's own, or the answer taken back.
fn data_held_for_line(for_another: Option<bool>, by_whom: Option<&str>) -> String {
    let by_whom = by_whom.filter(|name| !name.is_empty());
    match (for_another, by_whom) {
        (None, Some(name)) => format!("**{name}** took back the answer to whose data the exposed store holds."),
        (None, None) => "The answer to whose data the exposed store holds was taken back.".to_string(),
        (Some(true), Some(name)) => format!("**{name}** said the organization holds the exposed data for another organization. The exposure assessment adds the notices owed to the data's owner."),
        (Some(true), None) => "The organization holds the exposed data for another organization, as was said. The exposure assessment adds the notices owed to the data's owner.".to_string(),
        (Some(false), Some(name)) => format!("**{name}** said the exposed data is the organization's own."),
        (Some(false), None) => "The exposed data is the organization's own, as was said.".to_string(),
    }
}

/// `setDataHeldFor`: whether a person says the organization holds the exposed data for another
/// organization (#11427) - when it does, the assessment adds the notices such an organization owes
/// the data's owner. Neither true nor false takes the answer back.
pub async fn set_data_held_for_person(
    desk: &Desk<'_>,
    security_case_id: Uuid,
    props: &InteractionProps,
    for_another: Option<&Value>,
) -> Result<Value, DbError> {
    let (_, stored) = changeable(desk, security_case_id, props).await?;
    let updated = set_data_held_for(&stored, for_another, props.user_id.clone(), desk.now);
    let answer = updated
        .data_held_for
        .as_ref()
        .map(|held_for| held_for.for_another);
    save(desk.pool, security_case_id, &updated).await?;
    write_timeline(
        desk,
        security_case_id,
        props.user_id.as_deref(),
        GRAY_500,
        |by_whom| data_held_for_line(answer, by_whom.map(MarkdownText::as_str)),
    )
    .await;
    read(desk, security_case_id, props).await
}

/// What the timeline says when a person or Data Security reads the store's access logs for the
/// exposure's window (#10951).
fn read_logs_line(log_read: &LogRead, by_whom: Option<&str>) -> String {
    let outside = log_read.reads_from_outside().reads;
    let is_read = log_read.status == LogReadStatus::Read;
    let said = if !is_read {
        "they could not be read.".to_string()
    } else if outside > 0 {
        format!(
            "they show {outside} reads from outside your accounts{}.",
            if log_read.is_complete {
                ""
            } else {
                ", in the part read so far"
            }
        )
    } else if log_read.is_complete {
        "they show no read from outside your accounts.".to_string()
    } else {
        "the part read so far shows no read from outside your accounts.".to_string()
    };
    match by_whom.filter(|name| !name.is_empty()) {
        Some(name) => {
            format!("**{name}** read the store's access logs for the exposure's window: {said}")
        }
        None => {
            format!("Data Security read the store's access logs for the exposure's window: {said}")
        }
    }
}

/// `readLogsForPerson`: a person asks OneUptime to read the store's access logs for the exposure's
/// window (#10951).
pub async fn read_logs_for_person(
    desk: &Desk<'_>,
    security_case_id: Uuid,
    props: &InteractionProps,
) -> Result<Value, DbError> {
    let (scope, stored) = changeable(desk, security_case_id, props).await?;
    read_and_keep_logs(
        desk,
        security_case_id,
        &scope,
        &stored,
        PERSON_LOG_READ_LIMITS,
        false,
        props.user_id.as_deref(),
    )
    .await?;
    read(desk, security_case_id, props).await
}

/// `readLogsOnItsOwn`: Data Security reads the store's access logs on its own as it assesses a
/// case (`ExposureAssessmentRun`), longer and further, so the write-up rests on what they say.
/// Only for a store whose reads are logged. Never fails: what goes wrong is logged.
pub async fn read_logs_on_its_own(desk: &Desk<'_>, security_case_id: Uuid) -> Option<LogRead> {
    let root = InteractionProps::root();
    let scope = match read_scope(
        desk.service,
        desk.pool,
        desk.project_id,
        security_case_id,
        &root,
    )
    .await
    {
        Ok(scope) => scope,
        Err(error) => {
            tracing::error!(
                "DataSecurity: could not read the access logs for security case {security_case_id}'s exposure: {error}"
            );
            return None;
        }
    };
    let stored = scope.stored.clone()?;
    match read_and_keep_logs(
        desk,
        security_case_id,
        &scope,
        &stored,
        JOB_LOG_READ_LIMITS,
        true,
        None,
    )
    .await
    {
        Ok(log_read) => log_read,
        Err(error) => {
            tracing::error!(
                "DataSecurity: could not read the access logs for security case {security_case_id}'s exposure: {error}"
            );
            None
        }
    }
}

/// `readAndKeepLogs`: the logs read for the window as it is now, kept on the case over what it
/// holds now.
async fn read_and_keep_logs(
    desk: &Desk<'_>,
    security_case_id: Uuid,
    scope: &CaseScope,
    stored: &StoredAssessment,
    limits: S3LogReadLimitsInTime,
    only_where_logged: bool,
    user_id: Option<&str>,
) -> Result<Option<LogRead>, DbError> {
    let context = read_context(desk, scope, stored).await?;
    if only_where_logged && context.read.view.reads.logged != ReadsLogged::Logged {
        return Ok(None);
    }
    let data_store_id = Uuid::parse_str(&stored.data_store_id)
        .map_err(|_| DbError::NotFound(NOT_ABOUT_A_STORE_MESSAGE.to_string()))?;
    let log_read = read_access_logs(
        desk.pool,
        desk.clouds,
        desk.secrets,
        desk.project_id,
        data_store_id,
        context.read.view.window.as_ref(),
        limits,
        desk.now,
    )
    .await;
    let previous = read_kept(desk, security_case_id)
        .await?
        .and_then(|kept| read_stored(kept.as_ref()));
    let Some(mut previous) = previous else {
        return Ok(Some(log_read));
    };
    if previous.data_store_id != stored.data_store_id {
        return Ok(Some(log_read));
    }
    previous.log_read = Some(log_read.clone());
    save(desk.pool, security_case_id, &previous).await?;
    write_timeline(desk, security_case_id, user_id, GRAY_500, |by_whom| {
        read_logs_line(&log_read, by_whom.map(MarkdownText::as_str))
    })
    .await;
    Ok(Some(log_read))
}

/// Why OneUptime AI wrote nothing on its own (`ExposureDraftSkip`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DraftSkip {
    /// The case has no assessment.
    NotAssessed,
    /// A person wrote every part.
    NothingToDraft,
    /// The project has no LLM provider it could use.
    NoLlmProvider,
    /// OneUptime's provider, and no AI credits to pay it.
    NoAiCredits,
    /// One of the project's own daily AI limits is reached.
    AiDailyLimitReached,
    /// Its answer could not be read, or none of it held to the facts.
    NothingHeld,
    /// Something went wrong: it is logged.
    Failed,
}

impl DraftSkip {
    /// As Node's enum names it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotAssessed => "not-assessed",
            Self::NothingToDraft => "nothing-to-draft",
            Self::NoLlmProvider => "no-llm-provider",
            Self::NoAiCredits => "no-ai-credits",
            Self::AiDailyLimitReached => "ai-daily-limit-reached",
            Self::NothingHeld => "nothing-held",
            Self::Failed => "failed",
        }
    }
}

/// What OneUptime AI's write-up on its own came to (`ExposureDraftOutcome`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DraftOutcome {
    /// It wrote these parts.
    Drafted(Vec<DraftPart>),
    /// It wrote nothing, for this reason.
    Skipped(DraftSkip),
}

/// The parts of a draft, in their order.
fn parts_of(drafted: &BTreeMap<DraftPart, ImpactAssessmentSection>) -> Vec<DraftPart> {
    drafted.keys().copied().collect()
}

/// `hold`: OneUptime AI's answer, read strictly and held to the facts - only the parts asked.
fn hold(
    content: Option<&str>,
    parts: &[DraftPart],
    facts: &[Value],
    now: DateTime<Utc>,
) -> BTreeMap<DraftPart, ImpactAssessmentSection> {
    let Some(answer) = read_exposure_assessment_answer(content) else {
        return BTreeMap::new();
    };
    let asked = answer
        .into_iter()
        .filter(|(part, _)| parts.contains(part))
        .collect();
    hold_drafts_to_facts(&asked, facts, now).sections
}

/// `mergeAndSave`: a draft merged over the assessment as it is now - a part a person saved
/// meanwhile stands - and kept.
async fn merge_and_save(
    desk: &Desk<'_>,
    security_case_id: Uuid,
    drafted: &BTreeMap<DraftPart, ImpactAssessmentSection>,
    facts: &[Value],
    language: &str,
) -> Result<StoredAssessment, DbError> {
    let previous = read_kept(desk, security_case_id)
        .await?
        .and_then(|kept| read_stored(kept.as_ref()))
        .ok_or_else(|| DbError::BadData(NOT_ASSESSED_MESSAGE.to_string()))?;
    let merged = merge_drafts(&previous, drafted, facts, language, desk.now);
    save(desk.pool, security_case_id, &merged).await?;
    Ok(merged)
}

/// What the timeline says when OneUptime AI wrote the assessment up: the parts it wrote, never
/// what they say.
fn drafted_line(parts: &[DraftPart]) -> String {
    let titles = parts
        .iter()
        .map(|part| part.title())
        .collect::<Vec<_>>()
        .join(", ");
    FeedMarkdown::template(
        &[
            "OneUptime AI wrote up the exposure assessment, for a person to review and edit: **",
            "**. Nothing was sent.",
        ],
        &[MarkdownArg::Text(&titles)],
    )
    .into_string()
}

/// What the timeline says when a person edits a part, by whom when it can name them.
fn edited_line(part: DraftPart, by_whom: Option<&MarkdownText>) -> String {
    match by_whom.filter(|name| !name.is_empty()) {
        Some(name) => FeedMarkdown::template(
            &["The exposure assessment's **", "** was edited by **", "**."],
            &[MarkdownArg::Text(part.title()), MarkdownArg::Markdown(name)],
        ),
        None => FeedMarkdown::template(
            &["The exposure assessment's **", "** was edited."],
            &[MarkdownArg::Text(part.title())],
        ),
    }
    .into_string()
}

/// The rule of the obligation that is due first, as the prompt names it.
fn due_first(context: &Context) -> Option<&'static str> {
    context
        .read
        .view
        .most_urgent
        .as_ref()
        .map(|obligation| obligation.rule_id.as_str())
}

/// `draftForPerson`: a person asks OneUptime AI to write the assessment up - every part no person
/// edited, in the language of the person who asked. A case not assessed yet is assessed first.
pub async fn draft_for_person(
    desk: &Desk<'_>,
    llm: &dyn ProjectLlm,
    security_case_id: Uuid,
    props: &InteractionProps,
) -> Result<Value, DbError> {
    if !may_change(desk.service, security_case_id, props).await? {
        return Err(DbError::NotAuthorized(CHANGE_REFUSED_MESSAGE.to_string()));
    }
    llm.assert_project_ai_enabled(desk.project_id).await?;
    let mut scope = read_scope(
        desk.service,
        desk.pool,
        desk.project_id,
        security_case_id,
        props,
    )
    .await?;
    if scope.stored.is_none() {
        assess(desk, security_case_id, props, None).await?;
        scope = read_scope(
            desk.service,
            desk.pool,
            desk.project_id,
            security_case_id,
            props,
        )
        .await?;
    }
    let stored = scope
        .stored
        .clone()
        .ok_or_else(|| DbError::BadData(NOT_ASSESSED_MESSAGE.to_string()))?;
    let context = read_context(desk, &scope, &stored).await?;
    let parts = draftable_parts(Some(&context.stored));
    if parts.is_empty() {
        return Err(DbError::BadData(NOTHING_TO_DRAFT_MESSAGE.to_string()));
    }
    let language = language_of(desk, props).await;
    let prompt = case_exposure_prompt(&context.built, &parts, due_first(&context), &language);
    let user_id = props
        .user_id
        .as_deref()
        .and_then(|user_id| Uuid::parse_str(user_id).ok());
    let response = ask(
        llm,
        CallRequest {
            project_id: desk.project_id,
            user_id,
            feature: Feature::DraftExposureAssessmentOnRequest,
            prompt: &prompt,
            max_tokens: EXPOSURE_ASSESSMENT_MAX_TOKENS,
            temperature: Some(EXPOSURE_ASSESSMENT_TEMPERATURE),
            protect_request_parameters: false,
            for_rules: None,
        },
    )
    .await?;
    let drafted = hold(
        Some(&response.content),
        &parts,
        &context.built.facts,
        desk.now,
    );
    if drafted.is_empty() {
        return Err(DbError::BadData(ANSWER_UNREAD_MESSAGE.to_string()));
    }
    let merged = merge_and_save(
        desk,
        security_case_id,
        &drafted,
        &context.built.facts,
        &language,
    )
    .await?;
    let titles = parts_of(&drafted);
    write_timeline(
        desk,
        security_case_id,
        props.user_id.as_deref(),
        PURPLE_500,
        |_| drafted_line(&titles),
    )
    .await;
    let context = Context {
        stored: merged,
        ..context
    };
    to_response(desk, props, &scope, Some(&context)).await
}

/// `getBlocker`: what stops OneUptime AI before it is asked - no provider, no credits, the day's
/// limit.
async fn blocker(
    llm: &dyn ProjectLlm,
    project_id: Uuid,
    rules: &WorkRules,
) -> Result<Option<DraftSkip>, DbError> {
    Ok(
        match llm
            .automatic_work_blocker(project_id, picked_provider(&rules.llm_provider_id))
            .await?
        {
            Some(PROVIDER_MISSING) => Some(DraftSkip::NoLlmProvider),
            Some(INSUFFICIENT_AI_BALANCE) => Some(DraftSkip::NoAiCredits),
            Some(PROJECT_DAILY_LIMIT_REACHED) => Some(DraftSkip::AiDailyLimitReached),
            _ => None,
        },
    )
}

/// `draftOnItsOwn`: OneUptime AI writes the assessment up on its own - every part no person
/// edited, in the project's language, for the AI `rules` that have the issue analyzed: on the
/// provider they pick, and after their notes. A missing provider, AI credits used up or the
/// project's daily limit reached writes nothing; a person can still ask. Never fails: what goes
/// wrong is logged.
pub async fn draft_on_its_own(
    desk: &Desk<'_>,
    llm: &dyn ProjectLlm,
    security_case_id: Uuid,
    rules: &WorkRules,
) -> DraftOutcome {
    match try_draft_on_its_own(desk, llm, security_case_id, rules).await {
        Ok(outcome) => outcome,
        Err(error) => {
            tracing::error!(
                "DataSecurity AI: could not write up the exposure assessment of security case {security_case_id}: {error}"
            );
            DraftOutcome::Skipped(DraftSkip::Failed)
        }
    }
}

async fn try_draft_on_its_own(
    desk: &Desk<'_>,
    llm: &dyn ProjectLlm,
    security_case_id: Uuid,
    rules: &WorkRules,
) -> Result<DraftOutcome, DbError> {
    let root = InteractionProps::root();
    let scope = read_scope(
        desk.service,
        desk.pool,
        desk.project_id,
        security_case_id,
        &root,
    )
    .await?;
    let Some(stored) = scope.stored.clone() else {
        return Ok(DraftOutcome::Skipped(DraftSkip::NotAssessed));
    };
    let parts = draftable_parts(Some(&stored));
    if parts.is_empty() {
        return Ok(DraftOutcome::Skipped(DraftSkip::NothingToDraft));
    }
    if let Some(blocked) = blocker(llm, desk.project_id, rules).await? {
        return Ok(DraftOutcome::Skipped(blocked));
    }
    let context = read_context(desk, &scope, &stored).await?;
    let language = project_language(desk.pool, desk.project_id).await;
    let prompt = case_exposure_prompt(&context.built, &parts, due_first(&context), &language);
    let response = ask(
        llm,
        CallRequest {
            project_id: desk.project_id,
            user_id: None,
            feature: Feature::DraftExposureAssessment,
            prompt: &prompt,
            max_tokens: EXPOSURE_ASSESSMENT_MAX_TOKENS,
            temperature: Some(EXPOSURE_ASSESSMENT_TEMPERATURE),
            // No person started it: the call's own messages and bounds hold.
            protect_request_parameters: true,
            for_rules: Some(ForRules::new(
                rules,
                desk.service,
                desk.pool,
                SECURITY_CASE_FEED,
                security_case_id,
            )),
        },
    )
    .await?;
    let drafted = hold(
        Some(&response.content),
        &parts,
        &context.built.facts,
        desk.now,
    );
    if drafted.is_empty() {
        return Ok(DraftOutcome::Skipped(DraftSkip::NothingHeld));
    }
    merge_and_save(
        desk,
        security_case_id,
        &drafted,
        &context.built.facts,
        &language,
    )
    .await?;
    let written = parts_of(&drafted);
    write_timeline(desk, security_case_id, None, PURPLE_500, |_| {
        drafted_line(&written)
    })
    .await;
    Ok(DraftOutcome::Drafted(written))
}

/// `editPart`: a person's words for one part - theirs from then on, never drafted again. An empty
/// part is taken out, for OneUptime AI to draft again.
pub async fn edit_part(
    desk: &Desk<'_>,
    security_case_id: Uuid,
    props: &InteractionProps,
    part: DraftPart,
    markdown: &str,
) -> Result<Value, DbError> {
    let (scope, stored) = changeable(desk, security_case_id, props).await?;
    let context = read_context(desk, &scope, &stored).await?;
    let edited = edit_draft(
        &context.stored,
        part,
        markdown,
        &context.built.facts,
        props.user_id.clone(),
        desk.now,
    )
    .map_err(|refusal| DbError::BadData(refusal.to_string()))?;
    save(desk.pool, security_case_id, &edited).await?;
    write_timeline(
        desk,
        security_case_id,
        props.user_id.as_deref(),
        GRAY_500,
        |by_whom| edited_line(part, by_whom),
    )
    .await;
    let context = Context {
        stored: edited,
        ..context
    };
    to_response(desk, props, &scope, Some(&context)).await
}

/// Whether the project's AI is on (`enableAi`, on unless turned off).
async fn is_ai_enabled(pool: &PgPool, project_id: Uuid) -> Result<bool, DbError> {
    let enabled: Option<Option<bool>> =
        sqlx::query_scalar(r#"SELECT "enableAi" FROM "Project" WHERE "_id" = $1"#)
            .bind(project_id)
            .fetch_optional(pool)
            .await
            .map_err(|error| DbError::Database(error.to_string()))?;
    Ok(enabled.flatten() != Some(false))
}

/// The people the assessment names by id: whoever edited a part, said where the people live or
/// whose data it is, and started it.
fn editor_ids(stored: Option<&StoredAssessment>) -> Vec<String> {
    let Some(stored) = stored else {
        return Vec::new();
    };
    let mut ids: Vec<String> = Vec::new();
    let candidates = stored
        .sections
        .values()
        .map(|section| section.edited_by_user_id.clone())
        .chain([
            stored
                .people_live_in
                .as_ref()
                .and_then(|people| people.said_by_user_id.clone()),
            stored
                .data_held_for
                .as_ref()
                .and_then(|held_for| held_for.said_by_user_id.clone()),
            stored.started_by_user_id.clone(),
        ]);
    for id in candidates.flatten() {
        if Uuid::parse_str(&id).is_ok() && !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids
}

/// `toResponse`: the assessment as the server answers it (`DataSecurityExposureAssessmentResponse`).
/// Who read the store, by name, only for a reader who may see who can reach it; everyone else
/// gets the counts (#10951).
async fn to_response(
    desk: &Desk<'_>,
    props: &InteractionProps,
    scope: &CaseScope,
    context: Option<&Context>,
) -> Result<Value, DbError> {
    let is_ai_enabled = is_ai_enabled(desk.pool, desk.project_id).await?;
    // Assessing, drafting and editing take a person, whatever an API key may write.
    let can_change = props.user_type != UserType::Api
        && may_change(desk.service, scope.security_case_id, props).await?;
    let stored = context.map(|context| &context.stored);
    let facts: Vec<Value> = context
        .map(|context| context.built.facts.clone())
        .unwrap_or_default();
    let project_id = desk.project_id.to_string();
    let mut editors = Map::new();
    // Each as the project knows them: someone only invited by their invitation's name.
    for id in editor_ids(stored) {
        let name = user_text(desk.service, &id, Some(&project_id)).await?;
        editors.insert(id, Value::String(name));
    }
    let checklist = match stored {
        Some(_) => {
            read_checklist(desk.service, desk.project_id, scope.security_case_id, props).await?
        }
        None => Vec::new(),
    };
    let may_read_access = match stored {
        Some(stored) => {
            let store = &stored.data_store_id;
            may_read_access_of(desk.service, desk.project_id, store, props).await?
        }
        None => false,
    };
    let shown_stored = stored.map(|stored| {
        let mut shown = stored.clone();
        if !may_read_access {
            shown.log_read = shown.log_read.map(|read| read.without_principals());
        }
        shown.to_json()
    });
    let shown_view = context.map(|context| {
        let mut view = context.read.view.clone();
        if !may_read_access {
            view.reads.from_logs = view.reads.from_logs.map(|read| read.without_principals());
        }
        view.to_json()
    });
    let mut out = Map::from_iter([
        (
            "securityCaseId".to_string(),
            json!(scope.security_case_id.to_string()),
        ),
        (
            "stores".to_string(),
            Value::Array(scope.stores.iter().map(CaseStore::to_json).collect()),
        ),
        (
            "assessment".to_string(),
            shown_stored.unwrap_or(Value::Null),
        ),
        ("view".to_string(), shown_view.unwrap_or(Value::Null)),
        ("facts".to_string(), Value::Array(facts.clone())),
        (
            "staleParts".to_string(),
            json!(stale_parts(stored, &facts)
                .into_iter()
                .map(|part| part.as_str())
                .collect::<Vec<_>>()),
        ),
        ("editors".to_string(), Value::Object(editors)),
        (
            "checklist".to_string(),
            Value::Array(checklist.iter().map(|answer| answer.to_json()).collect()),
        ),
        ("isAiEnabled".to_string(), json!(is_ai_enabled)),
        ("canChange".to_string(), json!(can_change)),
        (
            "canDraft".to_string(),
            json!(
                can_change
                    && is_ai_enabled
                    && (stored.is_none() || !draftable_parts(stored).is_empty())
            ),
        ),
    ]);
    if let Some(stored) = stored {
        out.insert("dataStoreId".to_string(), json!(stored.data_store_id));
    }
    Ok(Value::Object(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(id: &str) -> CaseStore {
        CaseStore {
            data_store_id: id.to_string(),
            name: "Example Store".to_string(),
            kind: "AWS S3 Bucket".to_string(),
            sensitivity: "Restricted".to_string(),
        }
    }

    fn scope(ids: &[&str], stored: Option<&str>) -> CaseScope {
        CaseScope {
            security_case_id: Uuid::nil(),
            stores: ids.iter().map(|id| store(id)).collect(),
            stored: stored.map(|id| start(id, Starter::DataSecurity, None, "en", Utc::now())),
        }
    }

    #[test]
    fn the_store_assessed_is_the_one_asked_for_else_the_one_assessed_else_the_only_one() {
        let one = Uuid::from_u128(1);
        let two = Uuid::from_u128(2);
        let (one_text, two_text) = (one.to_string(), two.to_string());
        let both = [one_text.as_str(), two_text.as_str()];
        assert_eq!(
            pick_store(&scope(&both, None), Some(two)).ok(),
            Some(two_text.clone())
        );
        assert!(matches!(
            pick_store(&scope(&both, None), Some(Uuid::from_u128(3))),
            Err(DbError::NotFound(message)) if message == NOT_ABOUT_A_STORE_MESSAGE
        ));
        assert_eq!(
            pick_store(&scope(&both, Some(&two_text)), None).ok(),
            Some(two_text.clone())
        );
        assert!(matches!(
            pick_store(&scope(&both, None), None),
            Err(DbError::BadData(message)) if message == PICK_A_STORE_MESSAGE
        ));
        assert_eq!(
            pick_store(&scope(&both[..1], None), None).ok(),
            Some(one_text)
        );
        assert!(matches!(
            pick_store(&scope(&[], None), None),
            Err(DbError::NotFound(_))
        ));
    }

    #[test]
    fn the_timeline_says_who_started_it_and_where_it_is() {
        assert_eq!(
            started_line(Some("[Example User](https://oneuptime.example.com/dashboard/p1/users/u1)")),
            "**[Example User](https://oneuptime.example.com/dashboard/p1/users/u1)** assessed this exposure: how long the store was open, who could read it, whose data it was and which breach laws may apply. It is on the case's Overview, under Was It a Breach?"
        );
        assert!(started_line(None).starts_with("This exposure was assessed: how long"));
        assert!(started_line(Some("")).starts_with("This exposure was assessed:"));
    }

    #[test]
    fn the_timeline_says_what_a_person_said_never_what_the_assessment_says() {
        let name = Some("[Example User](https://oneuptime.example.com/dashboard/p1/users/u1)");
        assert_eq!(
            people_places_line(name),
            "**[Example User](https://oneuptime.example.com/dashboard/p1/users/u1)** said where the people the exposed data is about live. The exposure assessment's breach laws follow it."
        );
        assert!(people_places_line(None).starts_with("Where the people"));
        assert_eq!(
            data_held_for_line(Some(true), None),
            "The organization holds the exposed data for another organization, as was said. The exposure assessment adds the notices owed to the data's owner."
        );
        assert!(data_held_for_line(Some(false), name)
            .ends_with("** said the exposed data is the organization's own."));
        assert!(data_held_for_line(None, name)
            .ends_with("** took back the answer to whose data the exposed store holds."));
        assert_eq!(
            data_held_for_line(None, None),
            "The answer to whose data the exposed store holds was taken back."
        );
    }

    #[test]
    fn the_people_an_assessment_names_are_each_named_once() {
        let user = Uuid::from_u128(7).to_string();
        let mut stored = start("s1", Starter::Person, Some(user.clone()), "en", Utc::now());
        stored.people_live_in = Some(super::super::stored::PeoplePlaces {
            places: Vec::new(),
            said_at: String::new(),
            said_by_user_id: Some(user.clone()),
        });
        stored.data_held_for = Some(super::super::stored::DataHeldFor {
            for_another: true,
            said_at: String::new(),
            said_by_user_id: Some("not-an-id".to_string()),
        });
        assert_eq!(editor_ids(Some(&stored)), vec![user]);
        assert!(editor_ids(None).is_empty());
    }
}
