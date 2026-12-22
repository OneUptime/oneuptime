//! When an exposure is assessed on its own (`ExposureAssessmentRun` of Node's
//! `Server/Utils/AI/DataSecurity/ExposureAssessmentRun.ts` at `9d77202ce4e`, #10377): as Data
//! Security opens a security case for a Critical exposure, one queued job per case
//! (`DataSecurity:AssessExposure`).
//!
//! 1. The issue that opened the case, and its store: a Critical exposure - public, or shared
//!    outside the company - of a store with Restricted or Confidential data
//!    ([`is_assessed_on_its_own`]). Anything else is assessed only when a person asks: a bucket of
//!    website images gets none.
//! 2. Plain code's assessment is started on the case, once ([`super::assessment::start_on_its_own`]):
//!    the window, who could read it, whose data, the secrets to rotate and the breach laws that may
//!    apply are worked out every time it is read, AI on or off.
//! 3. Where the store logs its reads, Data Security reads its own access logs for the exposure
//!    window ([`super::assessment::read_logs_on_its_own`]) before OneUptime AI writes it up, so
//!    the write-up rests on what the logs say (#10951).
//! 4. OneUptime AI writes it up under the project's Data Security AI rules (#10364): Enable AI and
//!    "Work on new Data Security issues" on, and the issue's Analyze work not Off by the rules that
//!    match it ([`decide_ai`]) - an assessment changes nothing, as an analysis does not. Its call
//!    runs on the provider the rule picks and counts toward the daily budget; a missing provider,
//!    credits used up or the day's limit reached write nothing, and a person can still ask
//!    ([`super::assessment::draft_on_its_own`]).
//!
//! Read and written as OneUptime, with the project scoped explicitly. Never fails: what goes wrong
//! is logged.

use super::assessment::{
    draft_on_its_own, read_logs_on_its_own, start_on_its_own, Desk, DraftOutcome,
};
use super::reads::is_exposure_check;
use crate::data_security::ai::engine::{
    match_rules, read_data_types, read_rule_subject, read_rules, read_switches, RuleSubject,
};
use crate::data_security::ai::input::effective_sensitivity_of;
use crate::data_security::ai::plan::{decide_work, Autonomy, RulesRead, Work};
use ou_ai::ProjectLlm;
use ou_db_pg::DbError;
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

/// `SecuritySeverity.Critical`.
const CRITICAL: &str = "Critical";

/// `ASSESSED_ON_ITS_OWN_SENSITIVITIES`: the data a Critical exposure is assessed on its own for.
const ASSESSED_ON_ITS_OWN_SENSITIVITIES: [&str; 2] = ["Restricted", "Confidential"];

/// `isAssessedOnItsOwn`: whether a Critical exposure is assessed on its own - of a store that holds
/// Restricted or Confidential data. Any other case about a store is assessed when a person asks.
pub fn is_assessed_on_its_own(
    severity: Option<&str>,
    check_id: Option<&str>,
    sensitivity: Option<&str>,
) -> bool {
    severity == Some(CRITICAL)
        && is_exposure_check(check_id)
        && ASSESSED_ON_ITS_OWN_SENSITIVITIES.contains(&sensitivity.unwrap_or_default())
}

/// Why nothing was started (`ExposureRunSkip`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunSkip {
    /// The issue or its store is gone: deleted, or the store archived.
    IssueGone,
    /// Not a Critical exposure of a store with Restricted or Confidential data.
    NotAssessedOnItsOwn,
    /// The case was assessed already: its assessment stands.
    AlreadyAssessed,
}

impl RunSkip {
    /// As Node's enum names it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::IssueGone => "issue-gone",
            Self::NotAssessedOnItsOwn => "not-assessed-on-its-own",
            Self::AlreadyAssessed => "already-assessed",
        }
    }
}

/// Why OneUptime AI did not write the assessment up on its own (`ExposureRunAiSkip`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunAiSkip {
    /// Enable AI, or "Work on new Data Security issues", is off.
    AiOff,
    /// The project's Data Security AI rules could not be read.
    RulesUnreadable,
    /// The project has rules, and none matches the issue.
    NoMatchingRule,
    /// The rules that match turn the issue's Analyze work off.
    AnalyzeOff,
}

impl RunAiSkip {
    /// As Node's enum names it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AiOff => "ai-off",
            Self::RulesUnreadable => "rules-unreadable",
            Self::NoMatchingRule => "no-matching-rule",
            Self::AnalyzeOff => "analyze-off",
        }
    }
}

/// What a run did (`ExposureRunOutcome`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunOutcome {
    /// It started the case's assessment.
    pub started: bool,
    /// Why it started none.
    pub skipped: Option<RunSkip>,
    /// Why OneUptime AI did not write it up.
    pub ai_skipped: Option<RunAiSkip>,
    /// What OneUptime AI's write-up came to, when it was asked for one.
    pub drafted: Option<DraftOutcome>,
}

impl RunOutcome {
    fn skipped(why: RunSkip) -> Self {
        Self {
            skipped: Some(why),
            ..Self::default()
        }
    }
}

/// The issue that opened the case, as the run reads it: its check, its check's group, its
/// severity, the data types it found and its store.
type IssueRow = (String, Option<String>, String, Option<Value>, Option<Uuid>);

/// Its store: how sensitive a scan found it, how sensitive a person said it is, whether it is
/// archived, and what a Data Security AI rule matches it by - its kind, provider, environment,
/// service and labels.
type StoreRow = (
    String,
    Option<String>,
    bool,
    String,
    Option<String>,
    String,
    Option<Uuid>,
    Vec<Uuid>,
);

fn db(error: sqlx::Error) -> DbError {
    DbError::Database(error.to_string())
}

/// The texts of a JSON list.
fn texts(value: Option<&Value>) -> Vec<String> {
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

/// `run`: the case's assessment, started on its own when the issue that opened it is a Critical
/// exposure of sensitive data, and written up by OneUptime AI as the project's rules allow, asked
/// through `llm`. What goes wrong is logged, and the run says it did nothing.
pub async fn run(
    desk: &Desk<'_>,
    llm: &dyn ProjectLlm,
    security_case_id: Uuid,
    issue_id: Uuid,
) -> RunOutcome {
    match try_run(desk, llm, security_case_id, issue_id).await {
        Ok(outcome) => outcome,
        Err(error) => {
            tracing::error!(
                "DataSecurity: could not assess the exposure of security case {security_case_id}: {error}"
            );
            RunOutcome::default()
        }
    }
}

async fn try_run(
    desk: &Desk<'_>,
    llm: &dyn ProjectLlm,
    security_case_id: Uuid,
    issue_id: Uuid,
) -> Result<RunOutcome, DbError> {
    let issue: Option<IssueRow> = sqlx::query_as(
        r#"SELECT "checkId", "checkGroup", "severity", "dataTypeIds", "dataStoreId"
           FROM "DataSecurityIssue"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(issue_id)
    .bind(desk.project_id)
    .fetch_optional(desk.pool)
    .await
    .map_err(db)?;
    let Some((check_id, check_group, severity, data_type_ids, Some(data_store_id))) = issue else {
        return Ok(RunOutcome::skipped(RunSkip::IssueGone));
    };
    let store: Option<StoreRow> = sqlx::query_as(
        r#"SELECT store."sensitivity", store."sensitivityOverride", store."isArchived", store."kind",
                  store."provider", store."environment", store."serviceId",
                  ARRAY(SELECT link."labelId" FROM "DataStoreLabel" link
                        JOIN "Label" label ON label."_id" = link."labelId" AND label."deletedAt" IS NULL
                        WHERE link."dataStoreId" = store."_id"
                        ORDER BY link."labelId") AS "labelIds"
           FROM "DataStore" store
           WHERE store."_id" = $1 AND store."projectId" = $2 AND store."deletedAt" IS NULL"#,
    )
    .bind(data_store_id)
    .bind(desk.project_id)
    .fetch_optional(desk.pool)
    .await
    .map_err(db)?;
    let Some((
        sensitivity,
        sensitivity_override,
        is_archived,
        kind,
        provider,
        environment,
        service_id,
        label_ids,
    )) = store
    else {
        return Ok(RunOutcome::skipped(RunSkip::IssueGone));
    };
    if is_archived {
        return Ok(RunOutcome::skipped(RunSkip::IssueGone));
    }
    let effective = effective_sensitivity_of(Some(&sensitivity), sensitivity_override.as_deref());
    if !is_assessed_on_its_own(Some(&severity), Some(&check_id), Some(&effective)) {
        return Ok(RunOutcome::skipped(RunSkip::NotAssessedOnItsOwn));
    }
    if !start_on_its_own(desk, security_case_id, data_store_id).await? {
        return Ok(RunOutcome::skipped(RunSkip::AlreadyAssessed));
    }
    // Read the store's own access logs for the window where it logs its reads (#10951),
    // before OneUptime AI writes up the assessment so the write-up rests on what they say.
    read_logs_on_its_own(desk, security_case_id).await;
    let data_type_ids = texts(data_type_ids.as_ref());
    let label_ids: Vec<String> = label_ids.iter().map(Uuid::to_string).collect();
    let started = RunOutcome {
        started: true,
        ..RunOutcome::default()
    };
    // Node lost what it had done when the decision failed, and said nothing was started: the
    // assessment stands, so the run says it was started, and that OneUptime AI wrote none of it.
    let decided = match decide_ai(
        desk.pool,
        desk.project_id,
        RuleSubject {
            check_id: &check_id,
            check_group: check_group.as_deref().unwrap_or_default(),
            severity: &severity,
            data_type_ids: &data_type_ids,
            // A rule matches the store's sensitivity as a scan found it, as Node's did.
            sensitivity: &sensitivity,
            kind: &kind,
            provider: provider.as_deref().unwrap_or_default(),
            environment: &environment,
            label_ids: &label_ids,
            service_id,
        },
    )
    .await
    {
        Ok(decided) => decided,
        Err(error) => {
            tracing::error!(
                "DataSecurity AI: could not decide whether to write up the exposure of security case {security_case_id}: {error}"
            );
            return Ok(started);
        }
    };
    Ok(match decided {
        Err(ai_skipped) => RunOutcome {
            ai_skipped: Some(ai_skipped),
            ..started
        },
        Ok(llm_provider_id) => RunOutcome {
            drafted: Some(draft_on_its_own(desk, llm, security_case_id, &llm_provider_id).await),
            ..started
        },
    })
}

/// `decideAi`: whether OneUptime AI writes the assessment up on its own, as the project's switches
/// and its Data Security AI rules decide the issue's Analyze work - and the LLM provider a rule
/// picks (empty for the project's own); else why not.
pub async fn decide_ai(
    pool: &PgPool,
    project_id: Uuid,
    issue: RuleSubject<'_>,
) -> Result<Result<String, RunAiSkip>, DbError> {
    let switches = read_switches(pool, project_id).await.map_err(db)?;
    if !switches.is_some_and(|switches| switches.are_on()) {
        return Ok(Err(RunAiSkip::AiOff));
    }
    let rules = read_rules(pool, project_id).await;
    let (_, category_of) = read_data_types(pool, project_id).await.map_err(db)?;
    let facts = read_rule_subject(pool, project_id, issue, &category_of)
        .await
        .map_err(db)?;
    let plan = decide_work(
        true,
        true,
        rules.as_ref().map(|rules| RulesRead {
            rules_set_up: !rules.is_empty(),
            matching: match_rules(rules, &facts),
        }),
        Some(issue.severity),
    );
    if rules.is_none() {
        return Ok(Err(RunAiSkip::RulesUnreadable));
    }
    if plan.skip.is_some() {
        return Ok(Err(RunAiSkip::NoMatchingRule));
    }
    if plan.work(Work::Analyze).autonomy == Autonomy::Off {
        return Ok(Err(RunAiSkip::AnalyzeOff));
    }
    Ok(Ok(plan.llm_provider_id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_critical_exposure_of_sensitive_data_is_assessed_on_its_own() {
        assert!(is_assessed_on_its_own(
            Some("Critical"),
            Some("public-read"),
            Some("Restricted")
        ));
        assert!(is_assessed_on_its_own(
            Some("Critical"),
            Some("shared-with-external-accounts"),
            Some("Confidential")
        ));
        assert!(!is_assessed_on_its_own(
            Some("High"),
            Some("public-read"),
            Some("Restricted")
        ));
        assert!(!is_assessed_on_its_own(
            Some("Critical"),
            Some("no-owner"),
            Some("Restricted")
        ));
        assert!(!is_assessed_on_its_own(
            Some("Critical"),
            Some("public-read"),
            Some("Internal")
        ));
        assert!(!is_assessed_on_its_own(
            Some("Critical"),
            None,
            Some("Restricted")
        ));
        assert!(!is_assessed_on_its_own(
            Some("Critical"),
            Some("public-read"),
            None
        ));
    }

    #[test]
    fn each_skip_is_named_as_node_named_it() {
        assert_eq!(RunSkip::IssueGone.as_str(), "issue-gone");
        assert_eq!(
            RunSkip::NotAssessedOnItsOwn.as_str(),
            "not-assessed-on-its-own"
        );
        assert_eq!(RunSkip::AlreadyAssessed.as_str(), "already-assessed");
        assert_eq!(RunAiSkip::AiOff.as_str(), "ai-off");
        assert_eq!(RunAiSkip::RulesUnreadable.as_str(), "rules-unreadable");
        assert_eq!(RunAiSkip::NoMatchingRule.as_str(), "no-matching-rule");
        assert_eq!(RunAiSkip::AnalyzeOff.as_str(), "analyze-off");
    }

    #[test]
    fn a_list_of_data_types_is_read_as_its_texts() {
        assert_eq!(
            texts(Some(&serde_json::json!(["email-address", 7, "iban"]))),
            vec!["email-address", "iban"]
        );
        assert!(texts(Some(&serde_json::json!("email-address"))).is_empty());
        assert!(texts(None).is_empty());
    }
}
