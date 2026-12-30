//! A person's own fix of a Data Security issue, followed to production (Node's
//! `DataSecurityLinkedFixes.ts` and `DataSecurityLinkedFixLive.ts`, #10831, #11290, at
//! `9d77202ce4e`).
//!
//! 1. When linked (`start_following`), a `TelemetryLeak` fix's baseline is taken immediately
//!    (`telemetry_leak_watch::read_baseline`); if unreadable, the link is marked `Unverifiable`
//!    and `cannot_tell_fix_markdown` is posted on the issue's timeline. If the PR was already
//!    merged when linked, its production check runs at once (`FixProductionVerifier::verify_one`).
//! 2. While open, `follow_all` (run by `SecurityCases:FollowLinkedPullRequests` every 15 minutes
//!    alongside security case links) reads each open link's state on its code host. On merge, it
//!    stamps `AwaitingDeploy`, announces realtime, and runs `verify_one` immediately. On close
//!    without merging, it writes `FixClosed` on the issue's timeline and announces realtime.
//! 3. From merge on, `FixProductionVerifier` follows it with the same `TelemetryLeak` and
//!    `StoreConfiguration` checks AI fixes get, announcing realtime whenever a shown column moves.

use ou_runtime::job_failures::one_failed;
use std::fmt;
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_ai::code_fix::fix_production::check::{FixProductionCheck, FixProductionStatus};
use ou_ai::code_fix::fix_production::data_security_target::read_linked_data_security_fix_target;
use ou_ai::code_fix::fix_production::verdict::{
    fields_when_merged, fit_verdict, FixProductionStart,
};
use ou_ai::code_fix::fix_production::verifier::{
    FixProductionVerifier, FixRepository, FollowedFix, VerifierRun,
};
use ou_ai::AiError;
use ou_code_host::kind::CodeRepositoryType;
use ou_code_host::linked_pull_requests::{LinkedPullRequestStates, LinkedRepository};
use ou_code_host::pull_request_link::pull_request_link_name;
use ou_code_host::pull_request_state::PullRequestState;
use ou_db_pg::{DatabaseRequestType, PgService, RealtimeEvent, RealtimeEventEmitter};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::feed::{write_issue_line, IssueLine, GRAY_500};
use super::fix_verification::telemetry_leak_watch;
use super::issue_resolutions::note_on_issues;

/// The most open links one follower run reads (`DATA_SECURITY_ISSUE_PULL_REQUEST_FOLLOW_BATCH`).
pub const DATA_SECURITY_ISSUE_PULL_REQUEST_FOLLOW_BATCH: i64 = 100;

/// The table holding linked Data Security fixes.
pub const LINKED_FIX_TABLE: &str = "DataSecurityIssuePullRequest";

/// Maximum merged links read by `FixProductionVerifier` (`LIMIT_MAX`).
const MAX_LINKED_FIXES_TO_VERIFY: i64 = 10_000;

/// Select clause shared by `read_to_follow`, `read_to_verify`, and `start_following`.
const LINKED_FIX_SELECT: &str = r#"SELECT link."_id", link."projectId", link."dataSecurityIssueId",
       link."createdByUserId", link."createdAt", link."codeRepositoryId",
       link."pullRequestUrl", link."pullRequestNumber"::bigint AS "pullRequestNumber",
       link."pullRequestState", link."repoOrganizationName", link."repoName",
       link."mergeCommitSha", link."mergedAt", link."deployedAt", link."deployedVersion",
       link."deployedCommitSha", link."productionCheck", link."productionStatus",
       link."productionStatusAt", link."productionSummary", link."productionBaseline",
       cr."_id" AS "repositoryId", cr."projectId" AS "repositoryProjectId",
       cr."repositoryHostedAt", cr."organizationName", cr."repositoryName",
       cr."gitHubAppInstallationId"
FROM "DataSecurityIssuePullRequest" link
LEFT JOIN "CodeRepository" cr
  ON cr."_id" = link."codeRepositoryId" AND cr."deletedAt" IS NULL
WHERE link."deletedAt" IS NULL"#;

/// What one run of [`DataSecurityLinkedFixes::follow_all`] followed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LinkedFixFollowRun {
    pub followed: u64,
    pub merged: u64,
    pub closed: u64,
}

fn text_col(row: &PgRow, col: &str) -> Option<String> {
    row.try_get::<Option<String>, _>(col)
        .ok()
        .flatten()
        .filter(|s| !s.is_empty())
}

fn followed_fix_from_linked_row(row: &PgRow) -> Result<FollowedFix, sqlx::Error> {
    let repository = row
        .try_get::<Option<Uuid>, _>("repositoryId")?
        .map(|id| FixRepository {
            id,
            project_id: row.try_get("repositoryProjectId").ok().flatten(),
            hosted_at: text_col(row, "repositoryHostedAt"),
            organization_name: text_col(row, "organizationName"),
            repository_name: text_col(row, "repositoryName"),
            github_app_installation_id: text_col(row, "gitHubAppInstallationId"),
        });
    let baseline: Option<Value> = row.try_get("productionBaseline")?;
    Ok(FollowedFix {
        id: row.try_get("_id")?,
        project_id: row.try_get("projectId")?,
        ai_run_id: None,
        data_security_issue_id: row.try_get("dataSecurityIssueId")?,
        created_by_user_id: row.try_get("createdByUserId")?,
        code_repository_id: row.try_get("codeRepositoryId")?,
        created_at: row.try_get("createdAt")?,
        merge_commit_sha: text_col(row, "mergeCommitSha"),
        merged_at: row.try_get("mergedAt")?,
        production_status: text_col(row, "productionStatus"),
        production_status_at: row.try_get("productionStatusAt")?,
        production_summary: row.try_get("productionSummary")?,
        production_check: row.try_get("productionCheck")?,
        production_baseline: match baseline {
            Some(Value::Object(map)) => map,
            _ => Map::new(),
        },
        pull_request_number: row.try_get("pullRequestNumber")?,
        pull_request_url: text_col(row, "pullRequestUrl"),
        deployed_at: row.try_get("deployedAt")?,
        deployed_version: text_col(row, "deployedVersion"),
        deployed_commit_sha: text_col(row, "deployedCommitSha"),
        repo_organization_name: text_col(row, "repoOrganizationName"),
        repo_name: text_col(row, "repoName"),
        repository,
        linked_fix_shown_written: false,
    })
}

fn linked_fix_name_of(fix: &FollowedFix) -> String {
    match (
        fix.repo_organization_name
            .as_deref()
            .filter(|s| !s.is_empty()),
        fix.repo_name.as_deref().filter(|s| !s.is_empty()),
        fix.pull_request_number.filter(|n| *n != 0),
    ) {
        (Some(owner), Some(name), Some(number)) => pull_request_link_name(owner, name, number),
        _ => fix.pull_request_url.clone().unwrap_or_default(),
    }
}

fn describe_link(name: &str, url: &str) -> MarkdownText {
    if url.starts_with("https://") || url.starts_with("http://") {
        FeedMarkdown::link(MarkdownArg::Text(name), url)
    } else {
        FeedMarkdown::template(&["**", "**"], &[MarkdownArg::Text(name)])
    }
}

/// `"🔗 Linked the pull request acme/checkout#482 as this issue's fix. OneUptime follows it..."`
/// (`linkedFixMarkdown`).
pub fn linked_fix_markdown(name: &str, url: &str, check: Option<&str>) -> String {
    let link = describe_link(name, url);
    if check == Some(FixProductionCheck::StoreConfiguration.as_str()) {
        FeedMarkdown::template(
            &[
                "🔗 Linked the pull request ",
                " as this issue's fix. OneUptime follows it: once it merges and the change is applied, the issue counts as fixed in infrastructure code when the store passes its check.",
            ],
            &[MarkdownArg::Markdown(&link)],
        )
        .into_string()
    } else {
        FeedMarkdown::template(
            &[
                "🔗 Linked the pull request ",
                " as this issue's fix. OneUptime follows it to production: once it ships, the issue counts as fixed in code when the new version no longer writes the data.",
            ],
            &[MarkdownArg::Markdown(&link)],
        )
        .into_string()
    }
}

/// `"The pull request acme/checkout#482, linked as this issue's fix, was closed without merging. OneUptime no longer follows it."`
/// (`closedFixMarkdown`).
pub fn closed_fix_markdown(name: &str, url: &str) -> String {
    let link = describe_link(name, url);
    FeedMarkdown::template(
        &[
            "The pull request ",
            ", linked as this issue's fix, was closed without merging. OneUptime no longer follows it.",
        ],
        &[MarkdownArg::Markdown(&link)],
    )
    .into_string()
}

/// `"OneUptime cannot tell whether the pull request acme/checkout#482 stops the leak. ..."`
/// (`cannotTellFixMarkdown`).
pub fn cannot_tell_fix_markdown(name: &str, url: &str, summary: &str) -> String {
    let link = describe_link(name, url);
    FeedMarkdown::template(
        &[
            "OneUptime cannot tell whether the pull request ",
            " stops the leak. ",
            "",
        ],
        &[MarkdownArg::Markdown(&link), MarkdownArg::Text(summary)],
    )
    .into_string()
}

/// What a merge writes beside its state: its check waits for the deploy that ships it — unless
/// the link was decided already (`DataSecurityLinkedFixes.productionFieldsWhenMerged`).
pub fn production_fields_when_merged(
    production_check: Option<&str>,
    production_status: Option<&str>,
    now: DateTime<Utc>,
) -> Option<FixProductionStart> {
    let check = production_check.and_then(FixProductionCheck::parse)?;
    if production_status
        .and_then(|s| FixProductionStatus::from_database_value(Some(s)))
        .is_some_and(FixProductionStatus::is_final)
    {
        return None;
    }
    fields_when_merged(None, None, Some(check), now).production
}

/// Reads merged `DataSecurityIssuePullRequest` rows waiting for verification
/// (`FixProductionVerifier.readFixesToVerify` linked-fix half).
pub async fn read_linked_fixes_to_verify(pool: &PgPool) -> Result<Vec<FollowedFix>, AiError> {
    let sql = format!(
        r#"{LINKED_FIX_SELECT}
           AND link."pullRequestState" = 'merged'
           AND link."productionStatus" IN ('AwaitingDeploy', 'Watching')
           ORDER BY link."productionStatusAt" ASC, link."_id" ASC
           LIMIT $1"#
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(MAX_LINKED_FIXES_TO_VERIFY)
        .fetch_all(pool)
        .await
        .map_err(|e| AiError::Internal(e.to_string()))?;
    rows.iter()
        .map(followed_fix_from_linked_row)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| AiError::Internal(e.to_string()))
}

/// Announces a linked Data Security fix change on realtime (`DataSecurityLinkedFixLive.announce`).
pub async fn announce_linked_fix_row(
    realtime: Option<&dyn RealtimeEventEmitter>,
    project_id: Uuid,
    id: Uuid,
) {
    if let Some(realtime) = realtime {
        realtime
            .emit_realtime(RealtimeEvent {
                table_name: LINKED_FIX_TABLE.to_string(),
                event_type: DatabaseRequestType::Update.verb().to_string(),
                record_id: id.to_string(),
                tenant_id: Some(project_id.to_string()),
            })
            .await;
    }
}

/// Callback invoked by `DataSecurityIssuePullRequestHooks::on_create_success` once a link is
/// created (`DataSecurityLinkedFixes.startFollowing`).
#[async_trait]
pub trait DataSecurityLinkedFixStarter: Send + Sync + fmt::Debug {
    async fn start_following(&self, project_id: Uuid, id: Uuid);
}

/// Relay handed to `DataSecurityIssuePullRequestHooks` before `DatabaseRuntime` finishes building
/// the `PgService` and `FixProductionVerifier` (mirroring `ShippedLinkDeploysRelay`).
#[derive(Debug, Clone, Default)]
pub struct DataSecurityLinkedFixStarterRelay {
    starter: Arc<OnceLock<Arc<dyn DataSecurityLinkedFixStarter>>>,
}

impl DataSecurityLinkedFixStarterRelay {
    #[cfg(any(test, feature = "testkit"))]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn fill(&self, starter: Arc<dyn DataSecurityLinkedFixStarter>) -> bool {
        self.starter.set(starter).is_ok()
    }
}

#[async_trait]
impl DataSecurityLinkedFixStarter for DataSecurityLinkedFixStarterRelay {
    async fn start_following(&self, project_id: Uuid, id: Uuid) {
        if let Some(starter) = self.starter.get() {
            starter.start_following(project_id, id).await;
        }
    }
}

/// Follower and starter for pull requests linked to Data Security issues
/// (`DataSecurityLinkedFixes`).
pub struct DataSecurityLinkedFixes {
    pool: PgPool,
    service: Arc<PgService>,
    reader: Option<Arc<dyn LinkedPullRequestStates>>,
    verifier: Arc<FixProductionVerifier>,
    realtime: Option<Arc<dyn RealtimeEventEmitter>>,
}

impl fmt::Debug for DataSecurityLinkedFixes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DataSecurityLinkedFixes")
            .field("has_reader", &self.reader.is_some())
            .field("has_realtime", &self.realtime.is_some())
            .finish_non_exhaustive()
    }
}

impl DataSecurityLinkedFixes {
    /// Builds the linked-fix follower/starter.
    pub fn new(
        pool: PgPool,
        service: Arc<PgService>,
        verifier: Arc<FixProductionVerifier>,
    ) -> Self {
        Self {
            pool,
            service,
            reader: None,
            verifier,
            realtime: None,
        }
    }

    /// Code-host state reader for following open pull requests (`follow_all`).
    pub fn with_reader(mut self, reader: Arc<dyn LinkedPullRequestStates>) -> Self {
        self.reader = Some(reader);
        self
    }

    /// Realtime emitter for announcing linked fix changes (`DataSecurityLinkedFixLive`).
    pub fn with_realtime(mut self, realtime: Arc<dyn RealtimeEventEmitter>) -> Self {
        self.realtime = Some(realtime);
        self
    }

    /// Follows every open `DataSecurityIssuePullRequest` on its code host
    /// (`DataSecurityLinkedFixes.followAll`).
    pub async fn follow_all(
        &self,
        now: DateTime<Utc>,
        has_passed: &(dyn Fn() -> bool + Sync),
    ) -> Result<LinkedFixFollowRun, String> {
        let Some(reader) = &self.reader else {
            return Ok(LinkedFixFollowRun::default());
        };
        let sql = format!(
            r#"{LINKED_FIX_SELECT}
               AND link."pullRequestState" = $1
               ORDER BY link."followedAt" ASC
               LIMIT $2"#
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(PullRequestState::Open.as_str())
            .bind(DATA_SECURITY_ISSUE_PULL_REQUEST_FOLLOW_BATCH)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| {
                format!("could not read the Data Security issue pull requests to follow: {e}")
            })?;
        let mut links: Vec<FollowedFix> = rows
            .iter()
            .map(followed_fix_from_linked_row)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;

        let mut summary = LinkedFixFollowRun::default();
        let mut checks = VerifierRun::new(now);

        for link in &mut links {
            if has_passed() {
                break;
            }
            summary.followed += 1;
            let (Some(repo), Some(number)) = (
                link.repository.as_ref().and_then(|r| {
                    Some(LinkedRepository {
                        id: r.id,
                        project_id: r.project_id?,
                        kind: CodeRepositoryType::read(r.hosted_at.as_deref()),
                        organization_name: r.organization_name.clone(),
                        repository_name: r.repository_name.clone(),
                        github_app_installation_id: r.github_app_installation_id.clone(),
                    })
                }),
                link.pull_request_number.filter(|n| *n != 0),
            ) else {
                self.touch_followed_at(link.id, now).await;
                continue;
            };

            let read = match reader.read_state(&repo, number).await {
                Ok(read) => read,
                Err(problem) => {
                    tracing::debug!(
                        "DataSecurityLinkedFixes: could not follow linked pull request {}; it is followed again next time: {problem:?}",
                        link.id
                    );
                    self.touch_followed_at(link.id, now).await;
                    continue;
                }
            };

            if read.state == PullRequestState::Open {
                self.touch_followed_at(link.id, now).await;
                continue;
            }

            let is_merged = read.state == PullRequestState::Merged;
            let is_closed = read.state == PullRequestState::Closed;
            let read_merged_at = is_merged.then(|| read.merged_at.unwrap_or(now));
            let read_merge_sha = is_merged
                .then(|| read.merge_commit_sha.filter(|s| !s.is_empty()))
                .flatten();
            let production_start = if is_merged {
                production_fields_when_merged(
                    link.production_check.as_deref(),
                    link.production_status.as_deref(),
                    now,
                )
            } else {
                None
            };

            let written = sqlx::query(
                r#"UPDATE "DataSecurityIssuePullRequest"
                   SET "pullRequestState" = $2,
                       "mergedAt" = COALESCE($3, "mergedAt"),
                       "mergeCommitSha" = COALESCE($4, "mergeCommitSha"),
                       "productionCheck" = COALESCE($5, "productionCheck"),
                       "productionStatus" = COALESCE($6, "productionStatus"),
                       "productionStatusAt" = COALESCE($7, "productionStatusAt"),
                       "productionSummary" = COALESCE($8, "productionSummary"),
                       "followedAt" = $9,
                       "updatedAt" = $9
                   WHERE "_id" = $1"#,
            )
            .bind(link.id)
            .bind(read.state.as_str())
            .bind(read_merged_at)
            .bind(&read_merge_sha)
            .bind(production_start.as_ref().map(|p| p.check.as_str()))
            .bind(production_start.as_ref().map(|p| p.status.as_str()))
            .bind(production_start.as_ref().map(|p| p.status_at))
            .bind(production_start.as_ref().map(|p| p.summary))
            .bind(now)
            .execute(&self.pool)
            .await;
            if let Err(error) = written {
                tracing::error!(
                    "DataSecurityLinkedFixes: could not write what it found of linked pull request {}: {error}",
                    link.id
                );
                one_failed("linked pull requests", &error);
                continue;
            }

            if let Some(at) = read_merged_at {
                link.merged_at = Some(at);
            }
            if let Some(sha) = read_merge_sha {
                link.merge_commit_sha = Some(sha);
            }
            if let Some(start) = &production_start {
                link.production_check = Some(start.check.as_str().to_string());
                link.production_status = Some(start.status.as_str().to_string());
                link.production_status_at = Some(start.status_at);
                link.production_summary = Some(start.summary.to_string());
            }

            announce_linked_fix_row(self.realtime.as_deref(), link.project_id, link.id).await;

            if is_closed {
                summary.closed += 1;
                self.say_closed(link).await;
            } else if is_merged {
                summary.merged += 1;
                if link.production_status.as_deref()
                    == Some(FixProductionStatus::AwaitingDeploy.as_str())
                {
                    if let Err(error) = self.verifier.verify_one(link, &mut checks).await {
                        tracing::error!(
                            "DataSecurityLinkedFixes: could not check newly merged linked pull request {}: {error}",
                            link.id
                        );
                        one_failed("linked pull requests", &error);
                    }
                }
            }
        }

        Ok(summary)
    }

    async fn touch_followed_at(&self, id: Uuid, now: DateTime<Utc>) {
        if let Err(error) = sqlx::query(
            r#"UPDATE "DataSecurityIssuePullRequest" SET "followedAt" = $2 WHERE "_id" = $1"#,
        )
        .bind(id)
        .bind(now)
        .execute(&self.pool)
        .await
        {
            tracing::error!(
                "DataSecurityLinkedFixes: could not update followedAt of linked pull request {id}: {error}"
            );
        }
    }

    /// A link just made: takes a telemetry leak's baseline at once, and checks an already-merged
    /// pull request immediately (`DataSecurityLinkedFixes.startFollowing`). Never fails.
    pub async fn start_following_at(&self, project_id: Uuid, id: Uuid, now: DateTime<Utc>) {
        let mut run = VerifierRun::new(now);
        let sql =
            format!(r#"{LINKED_FIX_SELECT} AND link."_id" = $1 AND link."projectId" = $2 LIMIT 1"#);
        let row = match sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .bind(project_id)
            .fetch_optional(&self.pool)
            .await
        {
            Ok(Some(row)) => row,
            Ok(None) => return,
            Err(error) => {
                tracing::error!(
                    "DataSecurityLinkedFixes: could not start following linked pull request {id}: {error}"
                );
                return;
            }
        };
        let pull_request_state = text_col(&row, "pullRequestState");
        let mut fix = match followed_fix_from_linked_row(&row) {
            Ok(fix) => fix,
            Err(error) => {
                tracing::error!(
                    "DataSecurityLinkedFixes: could not read linked pull request {id}: {error}"
                );
                return;
            }
        };

        if fix.data_security_issue_id.is_none() {
            return;
        }

        if fix.production_check.as_deref() == Some(FixProductionCheck::TelemetryLeak.as_str())
            && !fix.production_baseline.contains_key("telemetryLeak")
        {
            match self.take_baseline(&mut fix, &mut run).await {
                Ok(true) => return,
                Ok(false) => {}
                Err(error) => {
                    tracing::error!(
                        "DataSecurityLinkedFixes: could not take telemetry leak baseline for linked pull request {id}; its check starts at the verifier's next round: {error}"
                    );
                    return;
                }
            }
        }

        if pull_request_state.as_deref() == Some(PullRequestState::Merged.as_str())
            && fix.production_status.as_deref()
                == Some(FixProductionStatus::AwaitingDeploy.as_str())
        {
            if let Err(error) = self.verifier.verify_one(&mut fix, &mut run).await {
                tracing::error!(
                    "DataSecurityLinkedFixes: could not check already-merged linked pull request {id}: {error}"
                );
            }
        }
    }

    /// Takes a telemetry leak's baseline when linked (`DataSecurityLinkedFixes.takeBaseline`).
    /// Returns `Ok(true)` if the link was decided `Unverifiable` immediately.
    async fn take_baseline(
        &self,
        fix: &mut FollowedFix,
        run: &mut VerifierRun,
    ) -> Result<bool, AiError> {
        let Some(issue_id) = fix.data_security_issue_id else {
            return Ok(false);
        };
        let check = fix
            .production_check
            .as_deref()
            .and_then(FixProductionCheck::parse);
        let Some(target) = read_linked_data_security_fix_target(
            &self.pool,
            fix.project_id,
            issue_id,
            check,
            fix.created_by_user_id,
        )
        .await
        .map_err(|e| AiError::Internal(e.to_string()))?
        else {
            return Ok(false);
        };

        let read = telemetry_leak_watch::read_baseline(
            &self.pool,
            self.verifier.clickhouse(),
            fix.project_id,
            &target,
            run.now,
            run.now,
        )
        .await
        .map_err(AiError::Internal)?;

        match read {
            Ok(baseline) => {
                self.verifier
                    .save_baseline(fix, "telemetryLeak", json!(baseline))
                    .await?;
                Ok(false)
            }
            Err(verdict) => {
                let verdict = fit_verdict(verdict);
                self.verifier
                    .write_linked_fix_verdict(fix, verdict.status, &verdict.summary, run.now)
                    .await?;
                let line = cannot_tell_fix_markdown(
                    &linked_fix_name_of(fix),
                    fix.pull_request_url.as_deref().unwrap_or_default(),
                    &verdict.summary,
                );
                note_on_issues(
                    &self.pool,
                    &self.service,
                    fix.project_id,
                    &[issue_id],
                    "FixUnverifiable",
                    None,
                    GRAY_500,
                    &line,
                    None,
                )
                .await;
                announce_linked_fix_row(self.realtime.as_deref(), fix.project_id, fix.id).await;
                Ok(true)
            }
        }
    }

    async fn say_closed(&self, fix: &FollowedFix) {
        let Some(issue_id) = fix.data_security_issue_id else {
            return;
        };
        let line = closed_fix_markdown(
            &linked_fix_name_of(fix),
            fix.pull_request_url.as_deref().unwrap_or_default(),
        );
        write_issue_line(
            &self.service,
            fix.project_id,
            issue_id,
            IssueLine {
                event_type: "FixClosed",
                color: GRAY_500,
                markdown: &line,
            },
            None,
        )
        .await;
    }
}

#[async_trait]
impl DataSecurityLinkedFixStarter for DataSecurityLinkedFixes {
    async fn start_following(&self, project_id: Uuid, id: Uuid) {
        self.start_following_at(project_id, id, Utc::now()).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_linked_closed_and_cannot_tell_markdown_verbatim() {
        assert_eq!(
            linked_fix_markdown(
                "acme/checkout#482",
                "https://github.com/acme/checkout/pull/482",
                Some("TelemetryLeak"),
            ),
            "🔗 Linked the pull request [acme/checkout#482](https://github.com/acme/checkout/pull/482) as this issue's fix. OneUptime follows it to production: once it ships, the issue counts as fixed in code when the new version no longer writes the data."
        );
        assert_eq!(
            linked_fix_markdown(
                "acme/infra#17",
                "https://gitlab.com/acme/infra/-/merge_requests/17",
                Some("StoreConfiguration"),
            ),
            "🔗 Linked the pull request [acme/infra#17](https://gitlab.com/acme/infra/-/merge_requests/17) as this issue's fix. OneUptime follows it: once it merges and the change is applied, the issue counts as fixed in infrastructure code when the store passes its check."
        );
        assert_eq!(
            closed_fix_markdown(
                "acme/checkout#482",
                "https://github.com/acme/checkout/pull/482",
            ),
            "The pull request [acme/checkout#482](https://github.com/acme/checkout/pull/482), linked as this issue's fix, was closed without merging. OneUptime no longer follows it."
        );
        assert_eq!(
            cannot_tell_fix_markdown(
                "acme/checkout#482",
                "https://github.com/acme/checkout/pull/482",
                "No findings left.",
            ),
            "OneUptime cannot tell whether the pull request [acme/checkout#482](https://github.com/acme/checkout/pull/482) stops the leak. No findings left."
        );
    }

    #[test]
    fn production_fields_when_merged_skips_already_decided_links() {
        let now = Utc::now();
        assert_eq!(
            production_fields_when_merged(Some("TelemetryLeak"), None, now).map(|p| p.status),
            Some(FixProductionStatus::AwaitingDeploy)
        );
        assert_eq!(
            production_fields_when_merged(Some("TelemetryLeak"), Some("Unverifiable"), now),
            None
        );
        assert_eq!(
            production_fields_when_merged(Some("StoreConfiguration"), Some("Verified"), now),
            None
        );
    }
}
