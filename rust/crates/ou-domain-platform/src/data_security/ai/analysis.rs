//! OneUptime AI's analysis of a Data Security issue: is it real, what it puts at risk, what the
//! fix would break, the shortest path to fixed - ready before anyone opens the issue (Node's
//! `Server/Utils/AI/DataSecurity/DataSecurityIssueAnalysis.ts` at `9d77202ce4e`).
//!
//! Written on its own, as the engine's Analyze work ([`super::engine`]), for every new and
//! reopened issue the project's Data Security AI rules say (out of the box, Critical and High):
//! [`analyze`], which never fails - what stopped it is the reason the decision record gives.
//!
//! It reads what OneUptime knows about the issue ([`super::dossier`]), makes its facts
//! ([`super::input::analysis_facts`]), and hashes what OneUptime AI would be sent. Kept for what
//! it was written from: when the hash is the one the issue keeps, nothing is asked - an issue
//! evaluated again with nothing changed makes no model call.
//!
//! What is sent is the builder's - names, counts and configuration, never a value, a sample or a
//! record - asked through the one Data Security call ([`super::call`]), which keeps nothing of it
//! in the AI Logs and runs on the provider the deciding AI rule picks, else the project's own. The
//! answer is read strictly and held to its facts: a line naming no fact is dropped, a verdict with
//! no reason that rests on one is Cannot tell.
//!
//! It changes nothing but the analysis: the issue keeps it (`aiVerdict`, `aiAnalysis`,
//! `aiAnalyzedAt`, `aiAnalysisInputHash`, `aiAnalysisLlmLogId`), and its timeline gets one entry
//! per analysis written - its verdict. Never its status, never its severity: checks decide.

use super::call::{ask, picked_provider, CallRequest, Feature, ForRules};
use super::decision::DecisionReason;
use super::dossier::read_dossier_with_code_tasks;
use super::engine::read_data_types;
use super::facts::{
    analysis_input_hash, hold_analysis_to_facts, read_analysis, AnalysisRecord, Verdict,
};
use super::input::{analysis_facts, AnalysisFacts, DataTypeNamer, Dossier, Marks};
use super::plan::WorkRules;
use super::prompt::{
    issue_analysis_prompt, read_analysis_answer, ANALYSIS_MAX_TOKENS, ANALYSIS_TEMPERATURE,
};
use crate::data_security::feed::{write_issue_line, IssueLine, ISSUE_FEED};
use chrono::{DateTime, Utc};
use ou_ai::code_task::CodeTaskApiState;
use ou_ai::governance::AI_DISABLED_MESSAGE;
use ou_ai::run_queue::{INSUFFICIENT_AI_BALANCE, PROJECT_DAILY_LIMIT_REACHED, PROVIDER_MISSING};
use ou_ai::ProjectLlm;
use ou_db_pg::{DbError, PgService};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_workers::executors::support::ExecutorDeps;
use serde_json::Value;
use sqlx::PgPool;
use std::collections::HashMap;
use uuid::Uuid;

/// `Purple500`: the colour of OneUptime AI's lines.
pub const PURPLE_500: &str = "#a855f7";

/// The language OneUptime writes in when a project's people say none (`DEFAULT_READER_LANGUAGE`).
pub const DEFAULT_LANGUAGE: &str = "en";

/// The most members whose language is read (`MAX_PROJECT_LANGUAGE_MEMBERS`).
const MAX_PROJECT_LANGUAGE_MEMBERS: i64 = 1000;

/// An analysis as the issue keeps it (`StoredDataSecurityIssueAnalysis`).
#[derive(Debug, Clone, PartialEq)]
pub struct StoredAnalysis {
    /// The analysis.
    pub record: AnalysisRecord,
    /// When it was written.
    pub analyzed_at: Option<DateTime<Utc>>,
    /// What it was written from, hashed.
    pub input_hash: String,
    /// The AI Logs row of the call that wrote it.
    pub llm_log_id: Option<Uuid>,
}

/// What came of the engine's Analyze (`DataSecurityIssueAnalysisOutcome`).
#[derive(Debug, Clone, PartialEq)]
pub struct AnalysisOutcome {
    /// Whether an analysis was written now.
    pub analyzed: bool,
    /// Why none was, when none was: [`DecisionReason::Analyzed`] when one was.
    pub reason: DecisionReason,
    /// The analysis the issue keeps, when it keeps one.
    pub analysis: Option<StoredAnalysis>,
}

impl AnalysisOutcome {
    fn not_analyzed(reason: DecisionReason, analysis: Option<StoredAnalysis>) -> Self {
        Self {
            analyzed: false,
            reason,
            analysis,
        }
    }
}

/// `readStored`: the analysis an issue keeps, or `None` - none, or one this server cannot read.
pub async fn read_stored(
    pool: &PgPool,
    project_id: Uuid,
    issue_id: Uuid,
) -> Result<Option<StoredAnalysis>, sqlx::Error> {
    type Row = (
        Option<Value>,
        Option<DateTime<Utc>>,
        Option<String>,
        Option<Uuid>,
    );
    let row: Option<Row> = sqlx::query_as(
        r#"SELECT "aiAnalysis", "aiAnalyzedAt", "aiAnalysisInputHash", "aiAnalysisLlmLogId"
           FROM "DataSecurityIssue"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(issue_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await?;
    let Some((analysis, analyzed_at, input_hash, llm_log_id)) = row else {
        return Ok(None);
    };
    Ok(
        read_analysis(analysis.as_ref()).map(|record| StoredAnalysis {
            record,
            analyzed_at,
            input_hash: input_hash.unwrap_or_default(),
            llm_log_id,
        }),
    )
}

/// `getProjectLanguageOf`: the language more than half of the members picked, or English.
pub fn project_language_of(member_languages: &[String]) -> String {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for language in member_languages
        .iter()
        .filter(|language| !language.is_empty())
    {
        *counts.entry(language.as_str()).or_default() += 1;
    }
    counts
        .into_iter()
        .find(|(_, count)| count * 2 > member_languages.len())
        .map_or_else(
            || DEFAULT_LANGUAGE.to_string(),
            |(language, _)| language.to_string(),
        )
}

/// `UserLanguage.getLanguage`: the language a person picked for their account, else English.
pub async fn user_language(pool: &PgPool, user_id: &str) -> String {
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

/// The language of the person who asked, else the project's.
pub async fn language_of_caller(pool: &PgPool, project_id: Uuid, user_id: Option<&str>) -> String {
    match user_id {
        Some(user_id) => user_language(pool, user_id).await,
        None => project_language(pool, project_id).await,
    }
}

/// `ProjectLanguage.getLanguage`: the language a project's people read in - the one more than
/// half of its members picked for their account, else English. A read that fails is English.
pub async fn project_language(pool: &PgPool, project_id: Uuid) -> String {
    let languages: Result<Vec<Option<String>>, sqlx::Error> = sqlx::query_scalar(
        r#"SELECT u."language" FROM "User" u
           WHERE u."deletedAt" IS NULL
             AND u."_id" IN (
               SELECT DISTINCT m."userId" FROM "TeamMember" m
               WHERE m."projectId" = $1 AND m."hasAcceptedInvitation" = true
                 AND m."deletedAt" IS NULL AND m."userId" IS NOT NULL
               LIMIT $2)
           LIMIT $2"#,
    )
    .bind(project_id)
    .bind(MAX_PROJECT_LANGUAGE_MEMBERS)
    .fetch_all(pool)
    .await;
    match languages {
        Ok(languages) => {
            // `getUserChosenLanguage`: the one they picked, as OneUptime names it, or none.
            let chosen: Vec<String> = languages
                .into_iter()
                .map(|language| {
                    language
                        .as_deref()
                        .and_then(ou_i18n::to_supported_language)
                        .unwrap_or_default()
                        .to_string()
                })
                .collect();
            if chosen.is_empty() {
                DEFAULT_LANGUAGE.to_string()
            } else {
                project_language_of(&chosen)
            }
        }
        Err(error) => {
            tracing::debug!("Could not read the language of project {project_id}; what is written for it is in English: {error}");
            DEFAULT_LANGUAGE.to_string()
        }
    }
}

/// Whether `project_id` has AI enabled (`AIService.isProjectAIEnabled`).
pub async fn is_project_ai_enabled(pool: &PgPool, project_id: Uuid) -> Result<bool, sqlx::Error> {
    let on: Option<bool> = sqlx::query_scalar(
        r#"SELECT COALESCE("enableAi", TRUE) FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await?;
    Ok(on == Some(true))
}

/// What an analysis is written from, read and hashed once (`AnalysisInput`).
struct AnalysisInput {
    dossier: Dossier,
    built: AnalysisFacts,
    input_hash: String,
    language: String,
}

/// `readInput`: the issue's facts, and their hash.
#[allow(clippy::too_many_arguments)]
async fn read_input(
    service: &PgService,
    pool: &PgPool,
    code_tasks: Option<&CodeTaskApiState>,
    project_id: Uuid,
    issue_id: Uuid,
    language: String,
    namer: &DataTypeNamer,
    now: DateTime<Utc>,
) -> Result<AnalysisInput, String> {
    let dossier =
        read_dossier_with_code_tasks(service, pool, code_tasks, project_id, issue_id, now).await?;
    let built = analysis_facts(&dossier, namer, &mut Marks::default());
    let input_hash = analysis_input_hash(&built.data, &language);
    Ok(AnalysisInput {
        dossier,
        built,
        input_hash,
        language,
    })
}

/// The engine's Analyze (`DataSecurityIssueAnalysis.analyze`): the issue's analysis, written as
/// OneUptime AI when what it is written from changed - or it has none - for the `rules` that have
/// the issue analyzed. Never fails: what stopped it is the outcome's reason.
#[allow(clippy::too_many_arguments)]
pub async fn analyze(
    deps: &ExecutorDeps,
    llm: &dyn ProjectLlm,
    code_tasks: Option<&CodeTaskApiState>,
    project_id: Uuid,
    issue_id: Uuid,
    namer: &DataTypeNamer,
    rules: &WorkRules,
    now: DateTime<Utc>,
) -> AnalysisOutcome {
    let stored = match read_stored(&deps.pool, project_id, issue_id).await {
        Ok(stored) => stored,
        Err(error) => {
            tracing::error!("DataSecurity AI: could not analyze issue {issue_id} of project {project_id}: {error}");
            return AnalysisOutcome::not_analyzed(DecisionReason::AnalysisFailed, None);
        }
    };
    // The language it keeps, else the project's: an analysis is never written again only to
    // change its language.
    let language = match &stored {
        Some(stored) => stored.record.language.clone(),
        None => project_language(&deps.pool, project_id).await,
    };
    let input = match read_input(
        &deps.service,
        &deps.pool,
        code_tasks,
        project_id,
        issue_id,
        language,
        namer,
        now,
    )
    .await
    {
        Ok(input) => input,
        Err(error) => {
            tracing::error!("DataSecurity AI: could not analyze issue {issue_id} of project {project_id}: {error}");
            return AnalysisOutcome::not_analyzed(DecisionReason::AnalysisFailed, stored);
        }
    };
    if stored
        .as_ref()
        .is_some_and(|stored| stored.input_hash == input.input_hash)
    {
        return AnalysisOutcome::not_analyzed(DecisionReason::AlreadyAnalyzed, stored);
    }
    let picked = picked_provider(&rules.llm_provider_id);
    match llm.automatic_work_blocker(project_id, picked).await {
        Ok(Some(PROVIDER_MISSING)) => {
            return AnalysisOutcome::not_analyzed(DecisionReason::NoLlmProvider, stored);
        }
        Ok(Some(INSUFFICIENT_AI_BALANCE)) => {
            return AnalysisOutcome::not_analyzed(DecisionReason::NoAiCredits, stored);
        }
        Ok(Some(PROJECT_DAILY_LIMIT_REACHED)) => {
            return AnalysisOutcome::not_analyzed(DecisionReason::AiDailyLimitReached, stored);
        }
        Ok(_) => {}
        Err(error) => {
            tracing::error!("DataSecurity AI: could not analyze issue {issue_id} of project {project_id}: {error}");
            return AnalysisOutcome::not_analyzed(DecisionReason::AnalysisFailed, stored);
        }
    }
    let written = write(
        &deps.service,
        &deps.pool,
        llm,
        Feature::AnalyzeIssue,
        project_id,
        issue_id,
        None,
        &input,
        stored.as_ref(),
        namer,
        rules,
    )
    .await;
    match written {
        Ok(Some(analysis)) => AnalysisOutcome {
            analyzed: true,
            reason: DecisionReason::Analyzed,
            analysis: Some(analysis),
        },
        Ok(None) => AnalysisOutcome::not_analyzed(DecisionReason::AnalysisFailed, stored),
        Err(error) => {
            tracing::error!("DataSecurity AI: could not analyze issue {issue_id} of project {project_id}: {error}");
            AnalysisOutcome::not_analyzed(DecisionReason::AnalysisFailed, stored)
        }
    }
}

/// `DataSecurityIssueAnalysis.analyzeForPerson`: Explain with AI / Analyze / Analyze Again.
/// Returns `(analysis, is_new)`. Refuses when project AI is off, when the issue is missing, or
/// when the model call fails or returns an unreadable analysis.
#[allow(clippy::too_many_arguments)]
pub async fn analyze_for_person(
    service: &PgService,
    pool: &PgPool,
    llm: &dyn ProjectLlm,
    code_tasks: Option<&CodeTaskApiState>,
    project_id: Uuid,
    issue_id: Uuid,
    user_id: Option<Uuid>,
    force: bool,
    now: DateTime<Utc>,
) -> Result<(StoredAnalysis, bool), DbError> {
    if !is_project_ai_enabled(pool, project_id)
        .await
        .map_err(|error| DbError::Database(error.to_string()))?
    {
        return Err(DbError::BadData(AI_DISABLED_MESSAGE.to_string()));
    }
    let stored = read_stored(pool, project_id, issue_id)
        .await
        .map_err(|error| DbError::Database(error.to_string()))?;
    let keeps_language = stored.is_some() && !force;
    let language = match &stored {
        Some(stored) if keeps_language => stored.record.language.clone(),
        _ => match user_id {
            Some(user_id) => user_language(pool, &user_id.to_string()).await,
            None => project_language(pool, project_id).await,
        },
    };
    let (namer, _) = read_data_types(pool, project_id)
        .await
        .map_err(|error| DbError::Database(error.to_string()))?;
    let input = read_input(
        service, pool, code_tasks, project_id, issue_id, language, &namer, now,
    )
    .await
    .map_err(DbError::BadData)?;
    if let Some(stored) = stored.as_ref() {
        if !force && stored.input_hash == input.input_hash {
            return Ok((stored.clone(), false));
        }
    }
    let written = write(
        service,
        pool,
        llm,
        Feature::ExplainIssue,
        project_id,
        issue_id,
        user_id,
        &input,
        stored.as_ref(),
        &namer,
        &WorkRules::default(),
    )
    .await?;
    match written {
        Some(analysis) => Ok((analysis, true)),
        None => Err(DbError::BadData(
            "OneUptime AI's answer could not be read as an analysis. Try again in a moment."
                .to_string(),
        )),
    }
}

/// The timeline's line for an analysis written: its verdict, and the one it replaced.
fn analysis_line(verdict: Verdict, previous: Option<Verdict>) -> String {
    let title = verdict.title();
    let line = match previous {
        Some(previous) if previous != verdict => FeedMarkdown::template(
            &[
                "OneUptime AI analyzed this issue again: **",
                "**. It said **",
                "** before.",
            ],
            &[
                MarkdownArg::Text(title),
                MarkdownArg::Text(previous.title()),
            ],
        ),
        Some(_) => FeedMarkdown::template(
            &["OneUptime AI analyzed this issue again: **", "**."],
            &[MarkdownArg::Text(title)],
        ),
        None => FeedMarkdown::template(
            &["OneUptime AI analyzed this issue: **", "**."],
            &[MarkdownArg::Text(title)],
        ),
    };
    line.as_str().to_string()
}

/// `write`: one model call, its answer held to the facts, and the analysis kept on the issue with
/// its timeline's line. `Ok(None)` when the answer could not be read as an analysis: nothing is
/// kept then.
#[allow(clippy::too_many_arguments)]
async fn write(
    service: &PgService,
    pool: &PgPool,
    llm: &dyn ProjectLlm,
    feature: Feature,
    project_id: Uuid,
    issue_id: Uuid,
    user_id: Option<Uuid>,
    input: &AnalysisInput,
    previous: Option<&StoredAnalysis>,
    namer: &DataTypeNamer,
    rules: &WorkRules,
) -> Result<Option<StoredAnalysis>, DbError> {
    let prompt = issue_analysis_prompt(&input.dossier, &input.language, namer);
    let response = ask(
        llm,
        CallRequest {
            project_id,
            user_id,
            feature,
            prompt: &prompt,
            max_tokens: ANALYSIS_MAX_TOKENS,
            temperature: Some(ANALYSIS_TEMPERATURE),
            // No person started it: the call's own messages and bounds hold.
            protect_request_parameters: user_id.is_none(),
            // The team's notes on its systems, so that the path to fixed is the team's own.
            for_rules: Some(ForRules {
                always_reads_notes: true,
                ..ForRules::new(rules, service, pool, ISSUE_FEED, issue_id)
            }),
        },
    )
    .await?;
    let record = read_analysis_answer(&response.content)
        .and_then(|answer| hold_analysis_to_facts(&answer, &input.built.facts, &input.language));
    let Some(record) = record else {
        tracing::error!("DataSecurity AI: the analysis of issue {issue_id} of project {project_id} could not be read; nothing was kept.");
        return Ok(None);
    };
    let analyzed_at = Utc::now();
    let llm_log_id = Some(response.llm_log_id).filter(|id| !id.is_nil());
    sqlx::query(
        r#"UPDATE "DataSecurityIssue"
           SET "aiVerdict" = $2, "aiAnalysis" = $3, "aiAnalyzedAt" = $4,
               "aiAnalysisInputHash" = $5, "aiAnalysisLlmLogId" = $6
           WHERE "_id" = $1"#,
    )
    .bind(issue_id)
    .bind(record.verdict.as_str())
    .bind(record.to_json())
    .bind(analyzed_at)
    .bind(&input.input_hash)
    .bind(llm_log_id)
    .execute(pool)
    .await
    .map_err(|error| DbError::Database(error.to_string()))?;
    let line = analysis_line(
        record.verdict,
        previous.map(|previous| previous.record.verdict),
    );
    let user_id_str = user_id.map(|id| id.to_string());
    write_issue_line(
        service,
        project_id,
        issue_id,
        IssueLine {
            event_type: "AiAnalysis",
            color: PURPLE_500,
            markdown: &line,
        },
        user_id_str.as_deref(),
    )
    .await;
    Ok(Some(StoredAnalysis {
        record,
        analyzed_at: Some(analyzed_at),
        input_hash: input.input_hash.clone(),
        llm_log_id,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_project_reads_in_the_language_more_than_half_its_members_picked() {
        let picked = |languages: &[&str]| {
            project_language_of(
                &languages
                    .iter()
                    .map(|language| (*language).to_string())
                    .collect::<Vec<_>>(),
            )
        };
        assert_eq!(picked(&["de", "de", ""]), "de");
        assert_eq!(picked(&["de", "", ""]), "en");
        assert_eq!(picked(&["de", "fr"]), "en");
        assert_eq!(picked(&[]), "en");
    }

    #[test]
    fn the_timeline_says_the_verdict_and_the_one_it_replaced() {
        assert_eq!(
            analysis_line(Verdict::Real, None),
            "OneUptime AI analyzed this issue: **Real**."
        );
        assert_eq!(
            analysis_line(Verdict::CannotTell, Some(Verdict::Real)),
            "OneUptime AI analyzed this issue again: **Cannot tell**. It said **Real** before."
        );
        assert_eq!(
            analysis_line(Verdict::Real, Some(Verdict::Real)),
            "OneUptime AI analyzed this issue again: **Real**."
        );
    }
}
