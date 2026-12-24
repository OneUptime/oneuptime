//! Keeping a store's issues in step with its checks (Node's
//! `Server/Utils/DataSecurity/DataSecurityIssueReconciler.ts` at `9d77202ce4e`).
//!
//! Every evaluation runs every check on a store; this turns the results into issue rows, one
//! per store and check:
//!
//! - a failing check with a severity opens an issue, or updates the open one; a resolved issue
//!   whose check fails again opens again, and so does an accepted one whose acceptance ran out;
//! - a passing check resolves its open or accepted issue, saying how; one that no longer
//!   applies, or was turned off, resolves it as no longer checked;
//! - a check that cannot tell leaves its issue as it is, and the issue says once what could not
//!   be read: nobody may conclude a problem is fixed because OneUptime could not look;
//! - "Not an issue" is a person's verdict and stays.
//!
//! What changes is written to the issue's timeline. Unchanged issues are touched only to note
//! the check still fails, and at most hourly. What an issue that opens starts elsewhere is owed
//! from the transaction that opens it ([`super::opened_issues`]).

use super::checks::{CheckResult, EvaluatedCheck};
use super::feed::{
    write_issue_line, IssueLine, GRAY_500, GREEN_500, ISSUE_FEED, ORANGE_500, RED_500, YELLOW_500,
};
use super::issue_alerts::{settle_proposals, ClosedIssue};
use super::opened_issues::OwedElsewhere;
use super::resolution::{
    describe_pull_request, is_verified_fix, resolved, PendingResolution, ResolutionDetails,
};
use super::risk::{risk_score, RiskInput, Sensitivity, Severity};
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_database_agent::js::utf16_prefix;
use ou_db_pg::hooks::{CreateBy, UpdateBy};
use ou_db_pg::writes_with_record::WritesWithRecord;
use ou_db_pg::{find_table, InteractionProps, PgService};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::feed::{create_feed_item, FeedItem};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

/// How stale an open issue's `lastDetectedAt` may get before it is refreshed.
const LAST_DETECTED_REFRESH_IN_MINUTES: i64 = 60;
/// The most issues a store has: one per check.
const MAX_ISSUES_PER_STORE: i64 = 100;
/// The longest evidence an issue keeps.
const MAX_EVIDENCE_LENGTH: usize = 500;
/// The most data types an issue keeps.
const MAX_ISSUE_DATA_TYPES: usize = 50;
/// The most lines of what could not be read that an issue's timeline repeats.
const MAX_UNREAD_NAMED: usize = 5;
/// The timeline's entry for an open issue whose check cannot tell any more.
const COULD_NOT_BE_CHECKED: &str = "CouldNotBeChecked";

/// What an issue's status may be (`DataSecurityIssueStatus`).
pub mod status {
    /// Open.
    pub const OPEN: &str = "Open";
    /// Resolved.
    pub const RESOLVED: &str = "Resolved";
    /// Its risk is accepted until a date.
    pub const ACCEPTED: &str = "Accepted";
    /// A person says it is no issue.
    pub const NOT_AN_ISSUE: &str = "Not an issue";
    /// `ALL_DATA_SECURITY_ISSUE_STATUSES`.
    pub const ALL: [&str; 4] = [OPEN, RESOLVED, ACCEPTED, NOT_AN_ISSUE];
}

/// An issue of the store, as the evaluation read it.
#[derive(Debug, Clone)]
pub struct ExistingIssue {
    /// The issue.
    pub id: Uuid,
    /// Its store.
    pub data_store_id: Uuid,
    /// Its check.
    pub check_id: String,
    /// Its title.
    pub title: String,
    /// Its status.
    pub status: String,
    /// Its severity.
    pub severity: String,
    /// Its risk score.
    pub risk_score: i32,
    /// What its check saw.
    pub evidence: Option<String>,
    /// Until when its risk is accepted.
    pub accepted_until: Option<DateTime<Utc>>,
    /// When its check last failed.
    pub last_detected_at: Option<DateTime<Utc>>,
    /// How many times it opened again.
    pub reopen_count: i32,
    /// How it resolved.
    pub resolution: Option<String>,
    /// The facts behind that.
    pub resolution_details: Option<Value>,
    /// A change made to fix it, waiting for its check to pass.
    pub pending_resolution: Option<Value>,
}

impl<'r> sqlx::FromRow<'r, sqlx::postgres::PgRow> for ExistingIssue {
    fn from_row(row: &'r sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
        use sqlx::Row as _;
        Ok(Self {
            id: row.try_get("_id")?,
            data_store_id: row.try_get("dataStoreId")?,
            check_id: row.try_get("checkId")?,
            title: row.try_get("title")?,
            status: row.try_get("status")?,
            severity: row.try_get("severity")?,
            risk_score: row.try_get("riskScore")?,
            evidence: row.try_get("evidence")?,
            accepted_until: row.try_get("acceptedUntil")?,
            last_detected_at: row.try_get("lastDetectedAt")?,
            reopen_count: row.try_get("reopenCount")?,
            resolution: row.try_get("resolution")?,
            resolution_details: row.try_get("resolutionDetails")?,
            pending_resolution: row.try_get("pendingResolution")?,
        })
    }
}

/// What [`reconcile_store`] works from (`ReconcileStoreInput`).
#[derive(Debug)]
pub struct ReconcileInput<'a> {
    /// The project.
    pub project_id: Uuid,
    /// The store.
    pub data_store_id: Uuid,
    /// How sensitive it is.
    pub sensitivity: Sensitivity,
    /// Its exposure.
    pub exposure: &'a str,
    /// About how many records it holds.
    pub estimated_records: Option<i64>,
    /// Whether it serves production.
    pub is_production: bool,
    /// Whether Security Operations saw activity on it lately.
    pub has_recent_security_activity: bool,
    /// What it holds.
    pub data_type_ids: &'a [String],
    /// Every check that ran on it.
    pub checks: &'a [EvaluatedCheck],
    /// What could not be read of its configuration, in sentences (its posture's warnings).
    pub unread: &'a [String],
    /// Its issues.
    pub existing: &'a [ExistingIssue],
    /// The telemetry checks whose data a scrub rule hides at ingest: one of them passing
    /// resolves its issue as contained, never as fixed.
    pub contained_check_ids: &'a HashSet<&'static str>,
    /// Now.
    pub now: DateTime<Utc>,
}

/// An issue that opened, or opened again (`ReconciledIssue`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenedIssue {
    /// The issue.
    pub issue_id: Uuid,
    /// Its check.
    pub check_id: String,
    /// Its title.
    pub title: String,
    /// Its severity.
    pub severity: Severity,
    /// Its risk score.
    pub risk_score: i64,
}

/// What an evaluation did to a store's issues (`ReconcileStoreOutput`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReconcileOutput {
    /// The issues that opened, or opened again.
    pub opened: Vec<OpenedIssue>,
    /// The issues it resolved, and why.
    pub closed: Vec<ClosedIssue>,
    /// The store's open issues.
    pub open_issue_count: i64,
    /// The worst severity among them.
    pub highest_severity: Option<Severity>,
    /// The highest risk score among them.
    pub highest_risk_score: i64,
}

impl ReconcileInput<'_> {
    /// What an issue that opens on the store owes elsewhere.
    fn owed_elsewhere(&self) -> Arc<dyn WritesWithRecord> {
        Arc::new(OwedElsewhere {
            project_id: self.project_id,
            data_store_id: self.data_store_id,
            sensitivity: self.sensitivity,
        })
    }
}

impl ReconcileOutput {
    fn count(&mut self, severity: Option<Severity>, risk_score: i64) {
        self.open_issue_count += 1;
        self.highest_severity = self.highest_severity.max(severity);
        self.highest_risk_score = self.highest_risk_score.max(risk_score);
    }
}

/// Where the reconciler reads and writes.
#[derive(Debug, Clone, Copy)]
pub struct Reconciler<'a> {
    /// The records' service, hooks and all.
    pub service: &'a PgService,
    /// The primary database.
    pub pool: &'a PgPool,
}

/// Why an issue is no longer open, finishing "the issue is no longer open: ...".
fn resolved_why(how: &str) -> &'static str {
    match how {
        resolved::CONTAINED_AT_INGEST => {
            "a scrub rule hides its data at ingest, though the code still writes it"
        }
        resolved::FIXED_FROM_HERE => "it was fixed from here, and its check passes now",
        resolved::NO_LONGER_CHECKED => "its check no longer runs on the store",
        _ => "its check passes now",
    }
}

/// `getIssueKey`: one issue per store and check.
pub fn issue_key(data_store_id: Uuid, check_id: &str) -> String {
    format!("{data_store_id}|{check_id}")
}

fn severity_color(severity: Severity) -> &'static str {
    if severity >= Severity::High {
        RED_500
    } else {
        ORANGE_500
    }
}

fn iso(at: DateTime<Utc>) -> Value {
    json!(at.to_rfc3339_opts(SecondsFormat::Millis, true))
}

fn issue_data_types(input: &ReconcileInput<'_>) -> Value {
    json!(input.data_type_ids[..input.data_type_ids.len().min(MAX_ISSUE_DATA_TYPES)])
}

/// What an issue that opens again says, beside what it was.
struct Reopening {
    severity: Severity,
    risk_score: i64,
    /// What its check saw and what its risk is made of, when its check ran again.
    seen: Option<(String, Value)>,
    markdown: MarkdownText,
    event_type: &'static str,
}

impl Reconciler<'_> {
    /// `reconcileStore`: every check's result turned into the store's issues. One check that
    /// cannot be reconciled is logged, and the rest go on.
    pub async fn reconcile_store(&self, input: &ReconcileInput<'_>) -> ReconcileOutput {
        let mut output = ReconcileOutput::default();
        let by_check: HashMap<&str, &ExistingIssue> = input
            .existing
            .iter()
            .map(|issue| (issue.check_id.as_str(), issue))
            .collect();
        let mut evaluated_ids: HashSet<&str> = HashSet::new();
        let mut not_checked: Vec<&ExistingIssue> = Vec::new();
        for evaluated in input.checks {
            let check_id = evaluated.check.id;
            evaluated_ids.insert(check_id);
            let issue = by_check.get(check_id).copied();
            let done = match (&evaluated.result, evaluated.severity) {
                (CheckResult::Fail { evidence, .. }, Some(severity)) => {
                    self.when_failing(input, evaluated, severity, evidence, issue, &mut output)
                        .await
                }
                (CheckResult::Unknown, _) => {
                    // Cannot tell: an open issue stays open and counts.
                    if let Some(issue) = issue.filter(|issue| issue.status == status::OPEN) {
                        output.count(
                            Severity::parse(&issue.severity),
                            i64::from(issue.risk_score),
                        );
                        not_checked.push(issue);
                    }
                    Ok(())
                }
                (CheckResult::NotApplicable, _) => match issue {
                    Some(issue) => {
                        let how = resolved::NO_LONGER_CHECKED;
                        self.resolve(input, issue, how, None, &mut output).await
                    }
                    None => Ok(()),
                },
                _ => match issue {
                    Some(issue) => self.when_passing(input, issue, &mut output).await,
                    None => Ok(()),
                },
            };
            if let Err(error) = done {
                tracing::error!(
                    "DataSecurity: could not reconcile check {check_id} of store {}: {error}",
                    input.data_store_id
                );
            }
        }
        if let Err(error) = self.say_not_checked(input, &not_checked).await {
            tracing::error!(
                "DataSecurity: could not say on the issues of store {} what could not be read: {error}",
                input.data_store_id
            );
        }
        // Issues of checks that no longer run on this store: turned off, or not for its kind.
        for issue in input
            .existing
            .iter()
            .filter(|issue| !evaluated_ids.contains(issue.check_id.as_str()))
        {
            if let Err(error) = self
                .resolve(input, issue, resolved::NO_LONGER_CHECKED, None, &mut output)
                .await
            {
                tracing::error!(
                    "DataSecurity: could not resolve the issue of check {} of store {}: {error}",
                    issue.check_id,
                    input.data_store_id
                );
            }
        }
        output
    }

    /// Tells on the timeline of each of `issues`, which are open while their checks cannot tell,
    /// what could not be read: once, until the check sees the problem again.
    async fn say_not_checked(
        &self,
        input: &ReconcileInput<'_>,
        issues: &[&ExistingIssue],
    ) -> Result<(), sqlx::Error> {
        if issues.is_empty() {
            return Ok(());
        }
        let ids: Vec<Uuid> = issues.iter().map(|issue| issue.id).collect();
        let told: Vec<(Uuid, DateTime<Utc>)> = sqlx::query_as(
            r#"SELECT "dataSecurityIssueId", MAX("postedAt") FROM "DataSecurityIssueFeed"
               WHERE "dataSecurityIssueId" = ANY($1) AND "dataSecurityIssueFeedEventType" = $2
                 AND "postedAt" IS NOT NULL AND "deletedAt" IS NULL
               GROUP BY "dataSecurityIssueId""#,
        )
        .bind(&ids)
        .bind(COULD_NOT_BE_CHECKED)
        .fetch_all(self.pool)
        .await?;
        let told: HashMap<Uuid, DateTime<Utc>> = told.into_iter().collect();
        let line = not_checked_line(input.unread);
        for issue in issues {
            let is_told = told
                .get(&issue.id)
                .is_some_and(|at| issue.last_detected_at.is_none_or(|seen| *at >= seen));
            if is_told {
                continue;
            }
            create_feed_item(
                self.service,
                ISSUE_FEED,
                FeedItem {
                    record_id: issue.id.to_string(),
                    project_id: input.project_id.to_string(),
                    event_type: COULD_NOT_BE_CHECKED.to_string(),
                    feed_info_in_markdown: line.as_str().to_string(),
                    display_color: Some(YELLOW_500.to_string()),
                    posted_at: Some(input.now.to_rfc3339()),
                    ..FeedItem::default()
                },
            )
            .await;
        }
        Ok(())
    }

    async fn update(&self, issue_id: Uuid, data: Value) -> Result<(), String> {
        self.update_with(issue_id, data, Vec::new()).await
    }

    /// Updates an issue, and writes `writes` in the same transaction.
    async fn update_with(
        &self,
        issue_id: Uuid,
        data: Value,
        writes: Vec<Arc<dyn WritesWithRecord>>,
    ) -> Result<(), String> {
        let table = find_table("DataSecurityIssue").ok_or("the issue table is unknown")?;
        let Value::Object(data) = data else {
            return Err("an issue's change is an object".to_string());
        };
        let mut update_by = UpdateBy::by_id(issue_id, data, InteractionProps::root());
        update_by.writes = writes;
        self.service
            .update_by(table, update_by)
            .await
            .map(drop)
            .map_err(|error| error.to_string())
    }

    async fn say(
        &self,
        project_id: Uuid,
        issue_id: Uuid,
        event_type: &str,
        color: &str,
        line: &MarkdownText,
    ) {
        write_issue_line(
            self.service,
            project_id,
            issue_id,
            IssueLine {
                event_type,
                color,
                markdown: line.as_str(),
            },
            None,
        )
        .await;
    }

    async fn when_failing(
        &self,
        input: &ReconcileInput<'_>,
        evaluated: &EvaluatedCheck,
        severity: Severity,
        evidence: &str,
        issue: Option<&ExistingIssue>,
        output: &mut ReconcileOutput,
    ) -> Result<(), String> {
        let now = input.now;
        let risk = risk_score(RiskInput {
            severity,
            exposure: input.exposure,
            estimated_records: input.estimated_records,
            has_recent_security_activity: input.has_recent_security_activity,
            is_production: input.is_production,
        });
        let evidence = utf16_prefix(evidence, MAX_EVIDENCE_LENGTH).to_string();
        let Some(issue) = issue else {
            return self
                .open(
                    input,
                    evaluated,
                    severity,
                    &evidence,
                    &risk.factors,
                    risk.score,
                    output,
                )
                .await;
        };
        if issue.status == status::NOT_AN_ISSUE {
            // A person's verdict stands; note only that the check still fails.
            return self.touch(issue, now).await;
        }
        let acceptance_expired = issue.status == status::ACCEPTED
            && issue.accepted_until.is_some_and(|until| until <= now);
        if issue.status == status::RESOLVED || acceptance_expired {
            let markdown = if acceptance_expired {
                FeedMarkdown::template(
                    &["The accepted risk expired and the check still fails, so the issue is open again."],
                    &[],
                )
            } else {
                reopened_line(issue, &evidence)
            };
            let reopening = Reopening {
                severity,
                risk_score: risk.score,
                seen: Some((evidence, risk.factors)),
                markdown,
                event_type: if acceptance_expired {
                    "AcceptanceExpired"
                } else {
                    "Reopened"
                },
            };
            return self
                .reopen(input, issue, evaluated.check.title, reopening, output)
                .await;
        }
        if issue.status == status::ACCEPTED {
            return self.touch(issue, now).await;
        }
        // Open, and still failing: change what changed.
        let severity_changed = issue.severity != severity.as_str();
        let changed = severity_changed
            || i64::from(issue.risk_score) != risk.score
            || issue.evidence.as_deref().unwrap_or_default() != evidence;
        if changed {
            self.update(
                issue.id,
                json!({
                    "severity": severity.as_str(),
                    "riskScore": risk.score,
                    "riskFactors": risk.factors,
                    "evidence": evidence,
                    "lastDetectedAt": iso(now),
                    "dataTypeIds": issue_data_types(input),
                }),
            )
            .await?;
            if severity_changed {
                let before = if issue.severity.is_empty() {
                    "none"
                } else {
                    issue.severity.as_str()
                };
                let line = FeedMarkdown::template(
                    &[
                        "Severity changed from **",
                        "** to **",
                        "**, as the store's data or exposure changed.",
                    ],
                    &[
                        MarkdownArg::Text(before),
                        MarkdownArg::Text(severity.as_str()),
                    ],
                );
                self.say(
                    input.project_id,
                    issue.id,
                    "SeverityChanged",
                    severity_color(severity),
                    &line,
                )
                .await;
            }
        } else {
            self.touch(issue, now).await?;
        }
        output.count(Some(severity), risk.score);
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn open(
        &self,
        input: &ReconcileInput<'_>,
        evaluated: &EvaluatedCheck,
        severity: Severity,
        evidence: &str,
        risk_factors: &Value,
        score: i64,
        output: &mut ReconcileOutput,
    ) -> Result<(), String> {
        let check = evaluated.check;
        let frameworks: Vec<Value> = check
            .requirements
            .iter()
            .map(|(framework, requirement)| {
                json!({ "framework": framework, "requirement": requirement })
            })
            .collect();
        let data = json!({
            "projectId": input.project_id.to_string(),
            "dataStoreId": input.data_store_id.to_string(),
            "issueKey": issue_key(input.data_store_id, check.id),
            "checkId": check.id,
            "checkGroup": check.group,
            "title": check.title,
            "evidence": evidence,
            "severity": severity.as_str(),
            "riskScore": score,
            "riskFactors": risk_factors,
            "status": status::OPEN,
            "dataTypeIds": issue_data_types(input),
            "frameworks": frameworks,
            "firstDetectedAt": iso(input.now),
            "lastDetectedAt": iso(input.now),
        });
        let Value::Object(data) = data else {
            return Err("an issue is an object".to_string());
        };
        let table = find_table("DataSecurityIssue").ok_or("the issue table is unknown")?;
        let mut create_by = CreateBy::new(data, InteractionProps::root());
        create_by.writes.push(input.owed_elsewhere());
        let created = self
            .service
            .create_with(table, create_by)
            .await
            .map_err(|error| error.to_string())?;
        if let Some(issue_id) = created
            .record
            .get("_id")
            .and_then(ou_db_pg::relation_id::read)
            .and_then(|id| Uuid::parse_str(&id).ok())
        {
            let line = FeedMarkdown::template(
                &["**", "** issue opened: ", ". ", ""],
                &[
                    MarkdownArg::Text(severity.as_str()),
                    MarkdownArg::Text(check.title),
                    MarkdownArg::Text(evidence),
                ],
            );
            self.say(
                input.project_id,
                issue_id,
                "IssueOpened",
                severity_color(severity),
                &line,
            )
            .await;
            output.opened.push(OpenedIssue {
                issue_id,
                check_id: check.id.to_string(),
                title: check.title.to_string(),
                severity,
                risk_score: score,
            });
        }
        output.count(Some(severity), score);
        Ok(())
    }

    /// Notes that the check still fails, at most hourly, with no hook and no new version.
    async fn touch(&self, issue: &ExistingIssue, now: DateTime<Utc>) -> Result<(), String> {
        let is_fresh = issue
            .last_detected_at
            .is_some_and(|at| now - at < Duration::minutes(LAST_DETECTED_REFRESH_IN_MINUTES));
        if is_fresh {
            return Ok(());
        }
        sqlx::query(r#"UPDATE "DataSecurityIssue" SET "lastDetectedAt" = $2 WHERE "_id" = $1"#)
            .bind(issue.id)
            .bind(now)
            .execute(self.pool)
            .await
            .map(drop)
            .map_err(|error| error.to_string())
    }

    /// A passing check: an open or accepted issue resolves, saying how. A leak that came back
    /// after a verified fix is the exception: it opens again even while a scrub rule hides it,
    /// and a rule hiding it never closes it.
    async fn when_passing(
        &self,
        input: &ReconcileInput<'_>,
        issue: &ExistingIssue,
        output: &mut ReconcileOutput,
    ) -> Result<(), String> {
        let is_contained = input.contained_check_ids.contains(issue.check_id.as_str());
        let regression = ResolutionDetails::read(issue.resolution_details.as_ref()).regression();
        if issue.status == status::RESOLVED {
            let Some(regression) = regression else {
                return Ok(());
            };
            let came_back = regression.describe();
            let markdown = FeedMarkdown::template(
                &[
                    "Opened again. ",
                    if is_contained {
                        " The scrub rule kept after the fix hides it at ingest, so nothing new is stored, but the code writes it again."
                    } else {
                        ""
                    },
                ],
                &[MarkdownArg::Markdown(&came_back)],
            );
            let reopening = Reopening {
                severity: Severity::parse(&issue.severity).unwrap_or(Severity::Medium),
                risk_score: i64::from(issue.risk_score),
                seen: None,
                markdown,
                event_type: "FixRegressed",
            };
            return self
                .reopen(input, issue, &issue.title, reopening, output)
                .await;
        }
        if issue.status == status::OPEN && regression.is_some() && is_contained {
            // Came back, and only hidden at ingest: open until fixed again, or a person decides.
            output.count(
                Severity::parse(&issue.severity),
                i64::from(issue.risk_score),
            );
            return self.touch(issue, input.now).await;
        }
        let pending = PendingResolution::read(issue.pending_resolution.as_ref());
        let how = if is_contained {
            resolved::CONTAINED_AT_INGEST
        } else if pending
            .as_ref()
            .is_some_and(|pending| pending.is_current(input.now))
        {
            resolved::FIXED_FROM_HERE
        } else {
            resolved::CHECK_PASSED
        };
        self.resolve(input, issue, how, pending.as_ref(), output)
            .await
    }

    async fn resolve(
        &self,
        input: &ReconcileInput<'_>,
        issue: &ExistingIssue,
        how: &'static str,
        pending: Option<&PendingResolution>,
        output: &mut ReconcileOutput,
    ) -> Result<(), String> {
        if issue.status != status::OPEN && issue.status != status::ACCEPTED {
            return Ok(());
        }
        let pending = pending.filter(|_| how == resolved::FIXED_FROM_HERE);
        let mut details = ResolutionDetails::at(input.now);
        if let Some(pending) = pending {
            details = details.by_response_action(pending);
        }
        self.update(
            issue.id,
            json!({
                "status": status::RESOLVED,
                "resolvedAt": iso(input.now),
                "acceptedReason": null,
                "acceptedUntil": null,
                "resolution": how,
                "resolutionDetails": details.to_json(),
                "pendingResolution": null,
            }),
        )
        .await?;
        let (event_type, color, line) = resolved_entry(how, pending);
        self.say(input.project_id, issue.id, event_type, color, &line)
            .await;
        output.closed.push(ClosedIssue {
            issue_id: issue.id,
            why: resolved_why(how).to_string(),
        });
        settle_proposals(
            self.pool,
            &[issue.id],
            how != resolved::NO_LONGER_CHECKED,
            input.now,
        )
        .await;
        Ok(())
    }

    /// An issue opens again: it forgets how it resolved - but a leak that came back after a
    /// verified fix keeps which version brought it back.
    async fn reopen(
        &self,
        input: &ReconcileInput<'_>,
        issue: &ExistingIssue,
        title: &str,
        reopening: Reopening,
        output: &mut ReconcileOutput,
    ) -> Result<(), String> {
        let kept = ResolutionDetails::read(issue.resolution_details.as_ref()).only_regression();
        let mut data = json!({
            "status": status::OPEN,
            "severity": reopening.severity.as_str(),
            "riskScore": reopening.risk_score,
            "lastDetectedAt": iso(input.now),
            "resolvedAt": null,
            "acceptedReason": null,
            "acceptedUntil": null,
            "resolution": null,
            "resolutionDetails": kept,
            "pendingResolution": null,
            "reopenCount": issue.reopen_count + 1,
        });
        if let Some((evidence, risk_factors)) = reopening.seen {
            data["evidence"] = json!(evidence);
            data["riskFactors"] = risk_factors;
        }
        self.update_with(issue.id, data, vec![input.owed_elsewhere()])
            .await?;
        self.say(
            input.project_id,
            issue.id,
            reopening.event_type,
            severity_color(reopening.severity),
            &reopening.markdown,
        )
        .await;
        output.opened.push(OpenedIssue {
            issue_id: issue.id,
            check_id: issue.check_id.clone(),
            title: title.to_string(),
            severity: reopening.severity,
            risk_score: reopening.risk_score,
        });
        output.count(Some(reopening.severity), reopening.risk_score);
        Ok(())
    }

    /// `resolveIssuesOfArchivedStore`: a store discovery no longer finds is archived, and its
    /// open issues are resolved with it; an accepted risk and a person's Not an issue stay.
    pub async fn resolve_issues_of_archived_store(
        &self,
        project_id: Uuid,
        data_store_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<Vec<ClosedIssue>, String> {
        let issues: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "DataSecurityIssue"
               WHERE "projectId" = $1 AND "dataStoreId" = $2 AND "status" = $3
                 AND "deletedAt" IS NULL
               LIMIT $4"#,
        )
        .bind(project_id)
        .bind(data_store_id)
        .bind(status::OPEN)
        .bind(MAX_ISSUES_PER_STORE)
        .fetch_all(self.pool)
        .await
        .map_err(|error| error.to_string())?;
        let mut closed = Vec::new();
        for issue_id in issues {
            let resolved = self
                .update(
                    issue_id,
                    json!({
                        "status": status::RESOLVED,
                        "resolvedAt": iso(now),
                        "resolution": resolved::STORE_ARCHIVED,
                        "resolutionDetails": ResolutionDetails::at(now).to_json(),
                        "pendingResolution": null,
                    }),
                )
                .await;
            if let Err(error) = resolved {
                tracing::error!("DataSecurity: could not resolve issue {issue_id} of archived store {data_store_id}: {error}");
                continue;
            }
            let line = FeedMarkdown::template(
                &["Resolved: the store was archived, as its source no longer lists it. The issue opens again if the store comes back and its check still fails."],
                &[],
            );
            self.say(project_id, issue_id, "Resolved", GRAY_500, &line)
                .await;
            closed.push(ClosedIssue {
                issue_id,
                why: "its store was archived".to_string(),
            });
            // Nothing OneUptime AI proposed for it is needed now; nothing is proven either.
            settle_proposals(self.pool, &[issue_id], false, now).await;
        }
        Ok(closed)
    }
}

/// `getResolvedEntry`: what the timeline says of an issue that resolved, by how.
fn resolved_entry(
    how: &str,
    pending: Option<&PendingResolution>,
) -> (&'static str, &'static str, MarkdownText) {
    let plain = |text: &str| FeedMarkdown::template(&[text], &[]);
    match how {
        resolved::NO_LONGER_CHECKED => (
            "Resolved",
            GRAY_500,
            plain("Resolved: the check no longer runs on this store - it was turned off, or no longer applies."),
        ),
        resolved::CONTAINED_AT_INGEST => (
            "Contained",
            YELLOW_500,
            plain("Contained at ingest, not fixed: a scrub rule hides this data before it is stored, but the code still writes it - to stdout, and everywhere else the service sends its telemetry. Fix the code to stop it where it starts."),
        ),
        resolved::FIXED_FROM_HERE => (
            "Resolved",
            GREEN_500,
            match pending {
                Some(pending) => FeedMarkdown::template(
                    &[
                        "Resolved: fixed from here. **",
                        "** changed the store, and its check passes now.",
                    ],
                    &[MarkdownArg::Text(&pending.response_action)],
                ),
                None => plain("Resolved: fixed from here, and its check passes now."),
            },
        ),
        _ => (
            "Resolved",
            GREEN_500,
            plain("Resolved: the check passes now."),
        ),
    }
}

/// What the timeline says of an open issue whose check cannot tell any more: `unread` is what
/// could not be read of its store, in sentences.
fn not_checked_line(unread: &[String]) -> MarkdownText {
    const STAYS: &str = "OneUptime could not check this again, so the issue stays as it is. ";
    if unread.is_empty() {
        let line = format!("{STAYS}What its check needs could not be read.");
        return FeedMarkdown::template(&[&line], &[]);
    }
    let named = unread[..unread.len().min(MAX_UNREAD_NAMED)].join(" ");
    let more = unread.len().saturating_sub(MAX_UNREAD_NAMED);
    let rest = if more > 0 {
        format!(" The store's configuration names {more} more.")
    } else {
        String::new()
    };
    FeedMarkdown::template(&[STAYS, &rest], &[MarkdownArg::Text(&named)])
}

/// `getReopenedLine`: what the timeline says of a resolved issue whose check failed again.
fn reopened_line(issue: &ExistingIssue, evidence: &str) -> MarkdownText {
    let details = ResolutionDetails::read(issue.resolution_details.as_ref());
    let evidence = MarkdownArg::Text(evidence);
    if let Some(regression) = details.regression() {
        let came_back = regression.describe();
        return FeedMarkdown::template(
            &["Opened again. ", " ", ""],
            &[MarkdownArg::Markdown(&came_back), evidence],
        );
    }
    if is_verified_fix(issue.resolution.as_deref()) && details.fix().is_some() {
        let pull_request = describe_pull_request(details.fix());
        return FeedMarkdown::template(
            &[
                "The check failed again after the issue was fixed in ",
                ", so it is open again. ",
                "",
            ],
            &[MarkdownArg::Markdown(&pull_request), evidence],
        );
    }
    FeedMarkdown::template(
        &[
            "The check failed again after the issue was resolved, so it is open again. ",
            "",
        ],
        &[evidence],
    )
}

/// The columns an issue is read with ([`ExistingIssue`]).
pub const ISSUE_COLUMNS: &str = r#""_id", "dataStoreId", "checkId", "title", "status", "severity", "riskScore", "evidence", "acceptedUntil", "lastDetectedAt", "reopenCount", "resolution", "resolutionDetails", "pendingResolution""#;
