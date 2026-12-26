//! Writing how an issue was fixed, once a fix is followed to production (Node's
//! `Server/Utils/DataSecurity/DataSecurityIssueResolutions.ts`, #10368, at `9d77202ce4e`).
//!
//! - `FixedInCode`: resolves an open issue or upgrades a contained one with the pull request,
//!   deployed version, verified timestamp, and kept scrub rules; marks its findings fixed
//!   (`DataStoreFinding.fixedAt`); closes its alerts and settles AI proposals; queues evaluation.
//! - `FixedInInfrastructureCode`: resolves/upgrades issues whose check passed after the PR merged.
//! - `mark_came_back`: records the regression on `resolutionDetails`, clears `fixedAt` on its
//!   findings, writes on the store's timeline, and queues evaluation so `DataSecurityIssueReconciler`
//!   reopens the issue with its alerts and owner notices.

use std::collections::HashSet;

use chrono::{DateTime, SecondsFormat, Utc};
use ou_ai::code_fix::fix_production::verifier::FollowedFix;
use ou_database_agent::js::{js_trim, utf16_prefix};
use ou_db_pg::{find_table, InteractionProps, PgService};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::feed::{create_feed_item, FeedItem};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use super::feed::{
    friendly_time, write_issue_line, IssueLine, DATA_STORE_FEED, GREEN_500, ORANGE_500, RED_500,
};
use super::issue_alerts::{resolve_for_closed_issues, settle_proposals, ClosedIssue};
use super::jobs::queue_evaluation;
use super::reconciler::status;
use super::resolution::{describe_pull_request, resolved, ResolutionDetails};

/// The most issues one fix writes to (`MAX_ISSUES_WRITTEN`).
const MAX_ISSUES_WRITTEN: i64 = 500;
/// The most findings of one fix marked fixed (`MAX_FINDINGS_MARKED`).
const MAX_FINDINGS_MARKED: usize = 2000;
/// Maximum stored text length in resolution details (`MAX_RESOLUTION_TEXT_LENGTH`).
const MAX_RESOLUTION_TEXT_LENGTH: usize = 300;

/// The colours the timelines use for how a fix stands (`FIX_LINE_COLORS`).
pub mod fix_line_colors {
    use super::{ORANGE_500, RED_500};

    pub const SHIPPED: &str = ORANGE_500;
    pub const NOT_APPLIED: &str = ORANGE_500;
    pub const REGRESSED: &str = RED_500;
}

/// The pull request a fix came in, as a resolution keeps it (`DataSecurityIssueResolutionFix`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolutionFix {
    pub pull_request_id: String,
    pub task_id: Option<String>,
    pub number: Option<u64>,
    pub url: Option<String>,
    pub repository: Option<String>,
    pub merged_at: Option<String>,
    pub version: Option<String>,
    pub commit_sha: Option<String>,
    pub deployed_at: Option<String>,
}

impl ResolutionFix {
    /// Serializes to the JSON object shape stored under `resolutionDetails.fix`.
    pub fn to_map(&self) -> Map<String, Value> {
        let mut map = Map::new();
        map.insert("pullRequestId".to_string(), json!(self.pull_request_id));
        if let Some(task_id) = &self.task_id {
            map.insert("taskId".to_string(), json!(task_id));
        }
        if let Some(number) = self.number.filter(|n| *n > 0) {
            map.insert("number".to_string(), json!(number));
        }
        if let Some(url) = &self.url {
            map.insert("url".to_string(), json!(url));
        }
        if let Some(repository) = &self.repository {
            map.insert("repository".to_string(), json!(repository));
        }
        if let Some(merged_at) = &self.merged_at {
            map.insert("mergedAt".to_string(), json!(merged_at));
        }
        if let Some(version) = &self.version {
            map.insert("version".to_string(), json!(version));
        }
        if let Some(commit_sha) = &self.commit_sha {
            map.insert("commitSha".to_string(), json!(commit_sha));
        }
        if let Some(deployed_at) = &self.deployed_at {
            map.insert("deployedAt".to_string(), json!(deployed_at));
        }
        map
    }
}

/// One scrub rule kept as defence in depth (`DataSecurityIssueResolutionRule`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolutionRule {
    pub id: String,
    pub signal: String,
    pub name: String,
}

impl ResolutionRule {
    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "signal": self.signal,
            "name": self.name,
        })
    }
}

/// Regression metadata recorded when a verified telemetry leak comes back
/// (`DataSecurityIssueRegression`).
#[derive(Debug, Clone, PartialEq)]
pub struct RegressionRecord {
    pub at: DateTime<Utc>,
    pub version: Option<String>,
    pub fix: Option<Map<String, Value>>,
}

impl RegressionRecord {
    pub fn to_json(&self) -> Value {
        let mut map = Map::new();
        map.insert(
            "at".to_string(),
            json!(self.at.to_rfc3339_opts(SecondsFormat::Millis, true)),
        );
        if let Some(version) = self.version.as_deref().filter(|s| !s.is_empty()) {
            map.insert("version".to_string(), json!(version));
        }
        if let Some(fix) = &self.fix {
            map.insert("fix".to_string(), Value::Object(fix.clone()));
        }
        Value::Object(map)
    }
}

fn read_resolution_url(raw: Option<&str>) -> Option<String> {
    let text = js_trim(raw?);
    if text.is_empty() {
        return None;
    }
    let clipped = utf16_prefix(text, MAX_RESOLUTION_TEXT_LENGTH);
    let lower = clipped.to_lowercase();
    (lower.starts_with("http://") || lower.starts_with("https://")).then(|| clipped.to_string())
}

/// Builds the [`ResolutionFix`] stored on resolved issues (`getResolutionFixOf`).
pub fn resolution_fix_of(
    fix: &FollowedFix,
    task_id: Option<Uuid>,
    version: Option<&str>,
    commit_sha: Option<&str>,
    deployed_at: Option<DateTime<Utc>>,
) -> ResolutionFix {
    let owner = fix
        .repo_organization_name
        .as_deref()
        .filter(|s| !s.is_empty())
        .or_else(|| {
            fix.repository
                .as_ref()
                .and_then(|repo| repo.organization_name.as_deref())
                .filter(|s| !s.is_empty())
        });
    let name = fix
        .repo_name
        .as_deref()
        .filter(|s| !s.is_empty())
        .or_else(|| {
            fix.repository
                .as_ref()
                .and_then(|repo| repo.repository_name.as_deref())
                .filter(|s| !s.is_empty())
        });
    let repository = match (owner, name) {
        (Some(owner), Some(name)) => {
            let full = format!("{owner}/{name}");
            Some(utf16_prefix(&full, MAX_RESOLUTION_TEXT_LENGTH).to_string())
        }
        _ => None,
    };
    ResolutionFix {
        pull_request_id: fix.id.to_string(),
        task_id: task_id.map(|id| id.to_string()),
        number: fix
            .pull_request_number
            .and_then(|n| u64::try_from(n).ok())
            .filter(|n| *n > 0),
        url: read_resolution_url(fix.pull_request_url.as_deref()),
        repository,
        merged_at: fix
            .merged_at
            .map(|at| at.to_rfc3339_opts(SecondsFormat::Millis, true)),
        version: version
            .filter(|v| !v.is_empty())
            .map(|v| utf16_prefix(v, MAX_RESOLUTION_TEXT_LENGTH).to_string()),
        commit_sha: commit_sha
            .filter(|s| !s.is_empty())
            .map(|s| utf16_prefix(s, MAX_RESOLUTION_TEXT_LENGTH).to_string()),
        deployed_at: deployed_at.map(|at| at.to_rfc3339_opts(SecondsFormat::Millis, true)),
    }
}

/// `"Fixed in pull request #482, deployed in version 2.4.1, verified at ..."` (`describeFixedInCode`).
pub fn describe_fixed_in_code(fix: &ResolutionFix, verified_at: DateTime<Utc>) -> MarkdownText {
    let fix_map = fix.to_map();
    let pr = describe_pull_request(Some(&fix_map));
    let shipped = if let Some(version) = fix.version.as_deref().filter(|v| !v.is_empty()) {
        FeedMarkdown::template(&["deployed in version ", ""], &[MarkdownArg::Text(version)])
    } else if let Some(sha) = fix.commit_sha.as_deref().filter(|s| !s.is_empty()) {
        let short = utf16_prefix(sha, 7);
        let code = FeedMarkdown::code(short);
        FeedMarkdown::template(
            &["deployed in commit ", ""],
            &[MarkdownArg::Markdown(&code)],
        )
    } else {
        FeedMarkdown::template(&["deployed"], &[])
    };
    let time = friendly_time(verified_at);
    FeedMarkdown::template(
        &["Fixed in ", ", ", ", verified at ", "."],
        &[
            MarkdownArg::Markdown(&pr),
            MarkdownArg::Markdown(&shipped),
            MarkdownArg::Text(&time),
        ],
    )
}

/// `"Fixed in pull request #57, applied, verified at ...: the store's configuration passes its check."`
/// (`describeFixedInInfrastructureCode`).
pub fn describe_fixed_in_infrastructure_code(
    fix: &ResolutionFix,
    verified_at: DateTime<Utc>,
) -> MarkdownText {
    let fix_map = fix.to_map();
    let pr = describe_pull_request(Some(&fix_map));
    let time = friendly_time(verified_at);
    FeedMarkdown::template(
        &[
            "Fixed in ",
            ", applied, verified at ",
            ": the store's configuration passes its check.",
        ],
        &[MarkdownArg::Markdown(&pr), MarkdownArg::Text(&time)],
    )
}

/// What a verified code fix keeps: the scrub rules that contained the leak (`describeKeptRules`).
pub fn describe_kept_rules(rules: &[ResolutionRule]) -> Option<MarkdownText> {
    if rules.is_empty() {
        return None;
    }
    let formatted: Vec<MarkdownText> = rules
        .iter()
        .map(|rule| {
            let name = if rule.name.is_empty() {
                "a scrub rule"
            } else {
                rule.name.as_str()
            };
            FeedMarkdown::template(&["**", "**"], &[MarkdownArg::Text(name)])
        })
        .collect();
    let args: Vec<MarkdownArg<'_>> = formatted.iter().map(MarkdownArg::Markdown).collect();
    let names = FeedMarkdown::join(&args, ", ");
    if rules.len() == 1 {
        Some(FeedMarkdown::template(
            &[
                "The scrub rule that contained it, ",
                ", is kept, so a regression is hidden on arrival. It has changed nothing since the fix: remove it from the issue when you no longer want it.",
            ],
            &[MarkdownArg::Markdown(&names)],
        ))
    } else {
        Some(FeedMarkdown::template(
            &[
                "The scrub rules that contained it, ",
                ", are kept, so a regression is hidden on arrival. They have changed nothing since the fix: remove them from the issue when you no longer want them.",
            ],
            &[MarkdownArg::Markdown(&names)],
        ))
    }
}

/// Marks a code fix proven in production (`DataSecurityIssueResolutions.markFixedInCode`).
#[allow(clippy::too_many_arguments)]
pub async fn mark_fixed_in_code(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    issue_ids: &[Uuid],
    fix: &ResolutionFix,
    verified_at: DateTime<Utc>,
    kept_rules: &[ResolutionRule],
    finding_ids: &[Uuid],
) -> Vec<Uuid> {
    let mut details_map = Map::new();
    details_map.insert(
        "at".to_string(),
        json!(verified_at.to_rfc3339_opts(SecondsFormat::Millis, true)),
    );
    details_map.insert("fix".to_string(), Value::Object(fix.to_map()));
    if !kept_rules.is_empty() {
        details_map.insert(
            "scrubRules".to_string(),
            Value::Array(kept_rules.iter().map(ResolutionRule::to_json).collect()),
        );
    }
    let details = ResolutionDetails::read(Some(&Value::Object(details_map)));

    let first = describe_fixed_in_code(fix, verified_at);
    let kept = describe_kept_rules(kept_rules);
    let line = match &kept {
        Some(kept_line) => FeedMarkdown::join(
            &[
                MarkdownArg::Markdown(&first),
                MarkdownArg::Markdown(kept_line),
            ],
            " ",
        ),
        None => first,
    };

    mark_findings_fixed(pool, project_id, finding_ids, Some(verified_at)).await;
    let written = write_resolution(
        pool,
        service,
        project_id,
        issue_ids,
        resolved::FIXED_IN_CODE,
        &details,
        verified_at,
        "its fix was verified in production",
    )
    .await;

    note_on_issues(
        pool,
        service,
        project_id,
        &written,
        "FixVerified",
        Some("IssueFixVerified"),
        GREEN_500,
        line.as_str(),
        None,
    )
    .await;

    written
}

/// Marks an infrastructure-code fix proven in production
/// (`DataSecurityIssueResolutions.markFixedInInfrastructureCode`).
pub async fn mark_fixed_in_infrastructure_code(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    issue_ids: &[Uuid],
    fix: &ResolutionFix,
    verified_at: DateTime<Utc>,
) -> Vec<Uuid> {
    let details = ResolutionDetails::read(Some(&json!({
        "at": verified_at.to_rfc3339_opts(SecondsFormat::Millis, true),
        "fix": Value::Object(fix.to_map()),
    })));
    let written = write_resolution(
        pool,
        service,
        project_id,
        issue_ids,
        resolved::FIXED_IN_INFRASTRUCTURE_CODE,
        &details,
        verified_at,
        "its fix was applied and its check passes",
    )
    .await;

    let line = describe_fixed_in_infrastructure_code(fix, verified_at);
    note_on_issues(
        pool,
        service,
        project_id,
        &written,
        "FixVerified",
        Some("IssueFixVerified"),
        GREEN_500,
        line.as_str(),
        None,
    )
    .await;

    written
}

/// Marks a verified telemetry-leak fix whose leak came back
/// (`DataSecurityIssueResolutions.markCameBack`).
pub async fn mark_came_back(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    issue_id: Uuid,
    existing_resolution_details: Option<&Value>,
    regression: &RegressionRecord,
    finding_ids: &[Uuid],
) {
    let mut details_value = ResolutionDetails::read(existing_resolution_details).to_json();
    if let Some(obj) = details_value.as_object_mut() {
        obj.insert("regression".to_string(), regression.to_json());
    }
    let details = ResolutionDetails::read(Some(&details_value));

    if let Err(error) =
        sqlx::query(r#"UPDATE "DataSecurityIssue" SET "resolutionDetails" = $2 WHERE "_id" = $1"#)
            .bind(issue_id)
            .bind(details.to_json())
            .execute(pool)
            .await
    {
        tracing::error!("DataSecurity: could not record regression on issue {issue_id}: {error}");
        return;
    }

    mark_findings_fixed(pool, project_id, finding_ids, None).await;

    if let Some(reg) = details.regression() {
        let line = reg.describe();
        note_on_stores(
            pool,
            service,
            project_id,
            &[issue_id],
            "IssueFixRegressed",
            RED_500,
            line.as_str(),
        )
        .await;
    }

    queue_evaluation(pool, project_id).await;
}

/// Writes a resolution onto open or resolved issues; leaves accepted/set-aside issues alone
/// (`DataSecurityIssueResolutions.writeResolution`).
#[allow(clippy::too_many_arguments)]
pub async fn write_resolution(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    issue_ids: &[Uuid],
    resolution: &str,
    details: &ResolutionDetails,
    at: DateTime<Utc>,
    closed_why: &str,
) -> Vec<Uuid> {
    if issue_ids.is_empty() {
        return Vec::new();
    }
    let issues: Vec<(Uuid, String)> = match sqlx::query_as(
        r#"SELECT "_id", "status" FROM "DataSecurityIssue"
           WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(issue_ids)
    .bind(MAX_ISSUES_WRITTEN)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(error) => {
            tracing::error!(
                "DataSecurity: could not read issues of project {project_id} to write resolution: {error}"
            );
            return Vec::new();
        }
    };
    let Some(table) = find_table("DataSecurityIssue") else {
        tracing::error!("DataSecurity: DataSecurityIssue table is not known");
        return Vec::new();
    };
    let mut written = Vec::new();
    let mut closed = Vec::new();
    let at_iso = at.to_rfc3339_opts(SecondsFormat::Millis, true);
    let details_json = details.to_json();

    for (issue_id, current_status) in issues {
        if current_status != status::OPEN && current_status != status::RESOLVED {
            continue;
        }
        let mut data = Map::new();
        data.insert("status".to_string(), json!(status::RESOLVED));
        data.insert("resolution".to_string(), json!(resolution));
        data.insert("resolutionDetails".to_string(), details_json.clone());
        data.insert("pendingResolution".to_string(), Value::Null);
        if current_status == status::OPEN {
            data.insert("resolvedAt".to_string(), json!(at_iso));
            data.insert("acceptedReason".to_string(), Value::Null);
            data.insert("acceptedUntil".to_string(), Value::Null);
        }
        match service
            .update_one_by_id(table, issue_id, data, None, &InteractionProps::root())
            .await
        {
            Ok(_) => {
                written.push(issue_id);
                if current_status == status::OPEN {
                    closed.push(issue_id);
                }
            }
            Err(error) => {
                tracing::error!(
                    "DataSecurity: could not write how issue {issue_id} was fixed; the fix's next check tries again: {error}"
                );
            }
        }
    }

    if !closed.is_empty() {
        let closed_items: Vec<ClosedIssue> = closed
            .iter()
            .map(|&issue_id| ClosedIssue {
                issue_id,
                why: closed_why.to_string(),
            })
            .collect();
        resolve_for_closed_issues(service, pool, project_id, &closed_items, true).await;
        settle_proposals(pool, &closed, true, at).await;
    }

    if !written.is_empty() {
        queue_evaluation(pool, project_id).await;
    }

    written
}

/// Marks a fix's findings fixed (or counting again when `fixed_at` is `None`)
/// (`DataSecurityIssueResolutions.markFindingsFixed`).
pub async fn mark_findings_fixed(
    pool: &PgPool,
    project_id: Uuid,
    finding_ids: &[Uuid],
    fixed_at: Option<DateTime<Utc>>,
) {
    if finding_ids.is_empty() {
        return;
    }
    let slice = &finding_ids[..finding_ids.len().min(MAX_FINDINGS_MARKED)];
    if let Err(error) = sqlx::query(
        r#"UPDATE "DataStoreFinding"
           SET "fixedAt" = $3, "version" = "version" + 1, "updatedAt" = now()
           WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(slice)
    .bind(fixed_at)
    .execute(pool)
    .await
    {
        tracing::error!(
            "DataSecurity: could not mark {} finding(s) of project {project_id} as {}: {error}",
            finding_ids.len(),
            if fixed_at.is_some() {
                "fixed"
            } else {
                "counting again"
            }
        );
    }
}

/// Writes a line on each issue's timeline — and their stores', when `store_event_type` is given
/// (`DataSecurityIssueResolutions.noteOnIssues`). Never fails.
#[allow(clippy::too_many_arguments)]
pub async fn note_on_issues(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    issue_ids: &[Uuid],
    event_type: &str,
    store_event_type: Option<&str>,
    color: &str,
    markdown: &str,
    user_id: Option<&str>,
) {
    for &issue_id in issue_ids {
        write_issue_line(
            service,
            project_id,
            issue_id,
            IssueLine {
                event_type,
                color,
                markdown,
            },
            user_id,
        )
        .await;
    }
    if let Some(store_event_type) = store_event_type {
        note_on_stores(
            pool,
            service,
            project_id,
            issue_ids,
            store_event_type,
            color,
            markdown,
        )
        .await;
    }
}

/// Writes the same line on each issue's store's timeline, once per store
/// (`DataSecurityIssueResolutions.noteOnStores`). Never fails.
pub async fn note_on_stores(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    issue_ids: &[Uuid],
    event_type: &str,
    color: &str,
    markdown: &str,
) {
    if issue_ids.is_empty() {
        return;
    }
    let issues: Vec<(Option<Uuid>, Option<String>)> = match sqlx::query_as(
        r#"SELECT "dataStoreId", "title" FROM "DataSecurityIssue"
           WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(issue_ids)
    .bind(MAX_ISSUES_WRITTEN)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(error) => {
            tracing::error!(
                "DataSecurity: could not write on the stores' timelines how a fix stands: {error}"
            );
            return;
        }
    };
    let mut seen: HashSet<Uuid> = HashSet::new();
    for (data_store_id, title) in issues {
        let Some(store_id) = data_store_id else {
            continue;
        };
        if !seen.insert(store_id) {
            continue;
        }
        let title_text = title
            .as_deref()
            .filter(|t| !t.is_empty())
            .unwrap_or("An issue");
        let prefix = FeedMarkdown::template(&["**", "**: "], &[MarkdownArg::Text(title_text)]);
        let line = format!("{}{markdown}", prefix.as_str());
        create_feed_item(
            service,
            DATA_STORE_FEED,
            FeedItem {
                record_id: store_id.to_string(),
                project_id: project_id.to_string(),
                event_type: event_type.to_string(),
                feed_info_in_markdown: line,
                display_color: Some(color.to_string()),
                ..FeedItem::default()
            },
        )
        .await;
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    use super::*;

    #[test]
    fn describes_fixed_in_code_infra_and_kept_rules_as_node_does() {
        let at = Utc
            .with_ymd_and_hms(2026, 11, 21, 14, 10, 0)
            .single()
            .unwrap_or_default();
        let fix = ResolutionFix {
            pull_request_id: Uuid::nil().to_string(),
            task_id: None,
            number: Some(482),
            url: Some("https://github.com/acme/shop/pull/482".to_string()),
            repository: Some("acme/shop".to_string()),
            merged_at: None,
            version: Some("2.4.1".to_string()),
            commit_sha: Some("1a2b3c4d5e6f".to_string()),
            deployed_at: None,
        };
        assert_eq!(
            describe_fixed_in_code(&fix, at).as_str(),
            "Fixed in pull request [#482](https://github.com/acme/shop/pull/482), deployed in version 2.4.1, verified at Nov 21, 2026, 2:10 PM UTC."
        );
        let commit_only = ResolutionFix {
            version: None,
            ..fix.clone()
        };
        assert_eq!(
            describe_fixed_in_code(&commit_only, at).as_str(),
            "Fixed in pull request [#482](https://github.com/acme/shop/pull/482), deployed in commit `1a2b3c4`, verified at Nov 21, 2026, 2:10 PM UTC."
        );
        assert_eq!(
            describe_fixed_in_infrastructure_code(&fix, at).as_str(),
            "Fixed in pull request [#482](https://github.com/acme/shop/pull/482), applied, verified at Nov 21, 2026, 2:10 PM UTC: the store's configuration passes its check."
        );
        let one_rule = [ResolutionRule {
            id: Uuid::nil().to_string(),
            signal: "log".to_string(),
            name: "Hide emails".to_string(),
        }];
        assert_eq!(
            describe_kept_rules(&one_rule).map(|t| t.into_string()),
            Some("The scrub rule that contained it, **Hide emails**, is kept, so a regression is hidden on arrival. It has changed nothing since the fix: remove it from the issue when you no longer want it.".to_string())
        );
    }
}
