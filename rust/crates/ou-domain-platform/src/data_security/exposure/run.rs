//! When an exposure is assessed on its own (`ExposureAssessmentRun.run` of Node's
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
//!    apply are worked out every time it is read.
//!
//! Node then read the store's own access logs for the window where it logs its reads (#10951),
//! and had OneUptime AI write the assessment up under the project's Data Security AI rules
//! (#10364). This server does neither yet (#14516): the job's register says so
//! (`ou_workers::not_ported`), and a person reads the assessment plain code works out.
//!
//! Read and written as OneUptime, with the project scoped explicitly. Never fails: what goes wrong
//! is logged.

use super::assessment::{start_on_its_own, Desk};
use super::reads::is_exposure_check;
use crate::data_security::ai::input::effective_sensitivity_of;
use ou_db_pg::DbError;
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

/// What a run did (`ExposureRunOutcome`, without OneUptime AI's part).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RunOutcome {
    /// It started the case's assessment.
    pub started: bool,
    /// Why it started none.
    pub skipped: Option<RunSkip>,
}

impl RunOutcome {
    fn skipped(why: RunSkip) -> Self {
        Self {
            started: false,
            skipped: Some(why),
        }
    }
}

/// The issue that opened the case: its check, its severity and its store.
type IssueRow = (String, String, Uuid);

/// Its store: how sensitive a scan found it, how sensitive a person said it is, and whether it is
/// archived.
type StoreRow = (String, Option<String>, bool);

fn db(error: sqlx::Error) -> DbError {
    DbError::Database(error.to_string())
}

/// `run`: the case's assessment, started on its own when the issue that opened it is a Critical
/// exposure of sensitive data. What goes wrong is logged, and the run did nothing.
pub async fn run(desk: &Desk<'_>, security_case_id: Uuid, issue_id: Uuid) -> RunOutcome {
    match try_run(desk, security_case_id, issue_id).await {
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
    security_case_id: Uuid,
    issue_id: Uuid,
) -> Result<RunOutcome, DbError> {
    let issue: Option<IssueRow> = sqlx::query_as(
        r#"SELECT "checkId", "severity", "dataStoreId" FROM "DataSecurityIssue"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(issue_id)
    .bind(desk.project_id)
    .fetch_optional(desk.pool)
    .await
    .map_err(db)?;
    let Some((check_id, severity, data_store_id)) = issue else {
        return Ok(RunOutcome::skipped(RunSkip::IssueGone));
    };
    let store: Option<StoreRow> = sqlx::query_as(
        r#"SELECT "sensitivity", "sensitivityOverride", "isArchived" FROM "DataStore"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(data_store_id)
    .bind(desk.project_id)
    .fetch_optional(desk.pool)
    .await
    .map_err(db)?;
    let Some((sensitivity, sensitivity_override, is_archived)) = store else {
        return Ok(RunOutcome::skipped(RunSkip::IssueGone));
    };
    if is_archived {
        return Ok(RunOutcome::skipped(RunSkip::IssueGone));
    }
    let sensitivity = effective_sensitivity_of(Some(&sensitivity), sensitivity_override.as_deref());
    if !is_assessed_on_its_own(Some(&severity), Some(&check_id), Some(&sensitivity)) {
        return Ok(RunOutcome::skipped(RunSkip::NotAssessedOnItsOwn));
    }
    if !start_on_its_own(desk, security_case_id, data_store_id).await? {
        return Ok(RunOutcome::skipped(RunSkip::AlreadyAssessed));
    }
    Ok(RunOutcome {
        started: true,
        skipped: None,
    })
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
    }
}
