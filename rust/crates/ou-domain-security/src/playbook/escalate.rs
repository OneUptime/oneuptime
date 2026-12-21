//! The steps that escalate the case (`SecurityPlaybookActions.pageOnCall` and `declareIncident`).
//!
//! Page on-call runs the step's on-call policy about the case, as `OnCallPageService.page` does
//! for one policy: about the case's incident when it became one, so the people paged land on the
//! incident, else about a new alert that names the case, links to it, links to the exact records
//! the case names (`read_case_incident_links`), and names the policy - which the alert starts
//! itself once it is set up.
//!
//! Declare an incident: an incident declared for the case, as OneUptime, the two linked both ways:
//! the case keeps the incident's id and says so on its timeline, and the incident's description,
//! affected resources, and feed name the case and the exact records the case names.

use super::actions::{said, Outcome, StepContext};
use super::engine::{ai_name, Run, EVENT_NOTIFICATION};
use chrono::{DateTime, Utc};
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord};
use ou_db_pg::{find_table, InteractionProps};
use ou_domain_platform::security_case_incident_links::{
    apply_linked_resources, incident_declared_from_case_markdown, read_case_incident_links,
};
use ou_domain_platform::security_data_hooks::security_case_feed::{
    create_security_case_feed_item, SecurityCaseFeedItem,
};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::incident_feed::IncidentFeedEventType;
use ou_model_hooks::record_entries::{RecordEntry, RecordFeeds};
use ou_model_hooks::DashboardUrl;
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use uuid::Uuid;

/// A case's timeline line of an incident declared for it (`IncidentDeclared`).
pub const EVENT_INCIDENT_DECLARED: &str = "IncidentDeclared";
/// What a case with no number is called (`"Security case"`).
const SECURITY_CASE: &str = "Security case";
/// What a policy run about an incident pages people with (`UserNotificationEventType`).
const INCIDENT_CREATED: &str = "IncidentCreated";
/// Why a policy run a step started waits (`OnCallDutyPolicyStatus.Scheduled`), and what it says.
const SCHEDULED: &str = "Scheduled";
const SCHEDULED_MESSAGE: &str = "Scheduled by a security playbook step.";

/// The triggers whose runs wait while OneUptime AI responds first to a case
/// (`SECURITY_CASE_AI_HOLD_PAGE_TRIGGERS`): the runs that started on their own.
const HOLD_PAGE_TRIGGERS: [&str; 3] = [
    "Case Opened",
    "Detection Added",
    "Triaged as Likely Malicious",
];
/// A hold that holds (`SecurityCaseAiHoldOutcome.Holding`).
const HOLDING: &str = "Holding";
/// The ends of a hold that alert people: handed to them, or stopped by anything but a person
/// taking the case (`isSecurityCaseAiHoldAlerting`).
const ALERTING_HOLD_ENDS: [&str; 11] = [
    "NeedsApproval",
    "HandedOff",
    "TimeRanOut",
    "NotStarted",
    "NotMalicious",
    "NotVerified",
    "ActiveAttack",
    "TurnedOff",
    "ProductOff",
    "PageNow",
    "RoseInPriority",
];
/// A hold a person ended by taking the case (`SecurityCaseAiHoldOutcome.TakenByPerson`).
const TAKEN_BY_PERSON: &str = "TakenByPerson";

/// What a Page On-Call step does while OneUptime AI responds first to its case
/// (`SecurityCaseAiHoldPageDecision`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HoldDecision {
    /// Page as the step says.
    Page,
    /// Wait until the hold ends.
    Wait,
    /// Page nobody: the hold ended so, by this outcome.
    Skip(String),
}

/// Whether a run's Page On-Call step pages, waits or is skipped, by the case's hold: a run a
/// person started, or one that did not start on its own, pages; a case never held pages; a hold
/// that holds waits; a run started after the hold ended pages; else it pages when the hold
/// alerted people and is skipped when it did not (`decideSecurityCaseAiHoldPage`).
pub fn hold_decision(
    outcome: Option<&str>,
    hold_ended_at: Option<DateTime<Utc>>,
    trigger: &str,
    is_started_by_person: bool,
    run_created_at: Option<DateTime<Utc>>,
) -> HoldDecision {
    if is_started_by_person || !HOLD_PAGE_TRIGGERS.contains(&trigger) {
        return HoldDecision::Page;
    }
    let Some(outcome) = outcome.filter(|outcome| !outcome.is_empty()) else {
        return HoldDecision::Page;
    };
    if outcome == HOLDING {
        return HoldDecision::Wait;
    }
    if let (Some(created), Some(ended)) = (run_created_at, hold_ended_at) {
        if created > ended {
            return HoldDecision::Page;
        }
    }
    if ALERTING_HOLD_ENDS.contains(&outcome) {
        HoldDecision::Page
    } else {
        HoldDecision::Skip(outcome.to_string())
    }
}

/// A record a page is about, as its summary names it: "Incident INC-7", "Alert #3"
/// (`OnCallPageRecord.label`).
fn record_label(kind: &str, prefixed: Option<String>, number: Option<i64>) -> String {
    match prefixed.filter(|prefixed| !prefixed.is_empty()) {
        Some(prefixed) => format!("{kind} {prefixed}"),
        None => format!(
            "{kind} #{}",
            number.map(|number| number.to_string()).unwrap_or_default()
        ),
    }
}

/// What a skipped `Page On-Call` step says when OneUptime AI's hold ended without alerting people
/// (`SecurityCaseAiHold.getPageSkippedMessage`).
pub(super) fn page_skipped_message(outcome: &str, ai_name: &str) -> String {
    if outcome == TAKEN_BY_PERSON {
        format!("Skipped: a person took the case while {ai_name} responded first, so nobody else was paged.")
    } else {
        format!("Skipped: the case was resolved while {ai_name} responded first, so nobody had to be paged.")
    }
}

/// Reads the case's hold of a page for `run` (`SecurityCaseAiHold.getPageDecision`):
/// a hold that cannot be read pages.
pub(super) async fn read_hold_decision(
    deps: &ExecutorDeps,
    run: &Run,
) -> Result<HoldDecision, String> {
    let hold: Option<(Option<String>, Option<DateTime<Utc>>)> = sqlx::query_as(
        r#"SELECT "aiHoldOutcome", "aiHoldEndedAt" FROM "SecurityCase"
           WHERE "_id" = $1 AND "projectId" = $2"#,
    )
    .bind(run.case_id)
    .bind(run.project_id)
    .fetch_optional(&deps.pool)
    .await
    .map_err(|error| format!("The case's hold could not be read: {error}"))?;
    let run_row: Option<(Option<Uuid>, Option<DateTime<Utc>>)> = sqlx::query_as(
        r#"SELECT "triggeredByUserId", "createdAt" FROM "SecurityPlaybookRun" WHERE "_id" = $1"#,
    )
    .bind(run.id)
    .fetch_optional(&deps.pool)
    .await
    .map_err(|error| format!("The run could not be read: {error}"))?;
    let (outcome, ended) = hold.unwrap_or_default();
    let (started_by, created) = run_row.unwrap_or_default();
    Ok(hold_decision(
        outcome.as_deref(),
        ended,
        &run.trigger,
        started_by.is_some(),
        created,
    ))
}

impl StepContext<'_> {
    /// Runs the step's on-call policy about the case's incident, or about a new alert that names
    /// the case (`pageOnCall`).
    pub(super) async fn page_on_call(&self) -> Result<Outcome, String> {
        let wanted = Uuid::try_parse(self.step.text("onCallPolicyId")).ok();
        let policy: Option<(Uuid, Option<String>)> = sqlx::query_as(
            r#"SELECT "_id", "name" FROM "OnCallDutyPolicy"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(wanted)
        .bind(self.case.project_id)
        .fetch_optional(&self.deps.pool)
        .await
        .map_err(|error| format!("The on-call policy could not be read: {error}"))?;
        let Some((policy_id, policy_name)) = policy else {
            return Ok(Outcome::failed(
                "The on-call policy this step runs no longer exists.",
            ));
        };
        let policy_name = policy_name.unwrap_or_default();
        let label = match self.case.incident_id {
            Some(incident_id) => {
                match self
                    .start_policy_for_incident(policy_id, incident_id)
                    .await?
                {
                    Ok(label) => label,
                    Err(why) => return Ok(Outcome::failed(why)),
                }
            }
            None => match self.open_alert_naming(policy_id).await? {
                Ok(label) => label,
                Err(why) => return Ok(Outcome::failed(why)),
            },
        };
        let summary = format!("Started on-call policy {policy_name} for {label}.");
        let mut outcome = Outcome::succeeded(said(
            &["Paged on-call with policy **", "** (", ")."],
            &[&policy_name, &label],
        ))
        .about(EVENT_NOTIFICATION);
        outcome.details = Some(FeedMarkdown::multiline_text(&summary));
        Ok(outcome)
    }

    /// Starts `policy_id` about the case's incident (`startPolicy`): a run of it, which the
    /// worker pages the policy's first rule from. The incident's label, or why nobody was paged.
    async fn start_policy_for_incident(
        &self,
        policy_id: Uuid,
        incident_id: Uuid,
    ) -> Result<Result<String, String>, String> {
        let incident: Option<(Option<String>, Option<i64>)> = sqlx::query_as(
            r#"SELECT "incidentNumberWithPrefix", "incidentNumber"::bigint FROM "Incident"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(incident_id)
        .bind(self.case.project_id)
        .fetch_optional(&self.deps.pool)
        .await
        .map_err(|error| format!("The case's incident could not be read: {error}"))?;
        let Some((prefixed, number)) = incident else {
            return Ok(Err(format!(
                "Nobody was paged. No incident has the ID {incident_id}."
            )));
        };
        let label = record_label("Incident", prefixed, number);
        let runs = find_table("OnCallDutyPolicyExecutionLog")
            .ok_or("The OnCallDutyPolicyExecutionLog table is not known.")?;
        let run = Map::from_iter([
            ("projectId".to_string(), json!(self.case.project_id)),
            ("onCallDutyPolicyId".to_string(), json!(policy_id)),
            ("triggeredByIncidentId".to_string(), json!(incident_id)),
            (
                "userNotificationEventType".to_string(),
                json!(INCIDENT_CREATED),
            ),
            ("status".to_string(), json!(SCHEDULED)),
            ("statusMessage".to_string(), json!(SCHEDULED_MESSAGE)),
        ]);
        if let Err(error) = self
            .deps
            .service
            .create(runs, run, &InteractionProps::root(), Vec::new())
            .await
        {
            return Ok(Err(format!(
                "Nobody was paged about {label}. The on-call policy could not be started: {error}"
            )));
        }
        Ok(Ok(label))
    }

    /// Opens an alert that names the case, links to it and names `policy_id`, which it starts
    /// itself once it is set up (`createAlert`): of the project's first alert severity that is not
    /// archived. The alert's label, or why nobody was paged.
    async fn open_alert_naming(&self, policy_id: Uuid) -> Result<Result<String, String>, String> {
        let severity: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "AlertSeverity"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND COALESCE("isArchived", FALSE) = FALSE
               ORDER BY "order" ASC LIMIT 1"#,
        )
        .bind(self.case.project_id)
        .fetch_optional(&self.deps.pool)
        .await
        .map_err(|error| format!("The project's alert severities could not be read: {error}"))?;
        let Some(severity) = severity else {
            return Ok(Err("Nobody was paged. This project has no alert severities, and a page about something new is an alert. Add one in Project Settings.".to_string()));
        };
        let values = self.template_values().await?;
        let description = self.message_markdown(&values);
        let alerts = find_table("Alert").ok_or("The Alert table is not known.")?;
        let mut alert = Map::from_iter([
            ("projectId".to_string(), json!(self.case.project_id)),
            (
                "title".to_string(),
                json!(format!("Security case {}: {}", values.number, values.title)
                    .trim()
                    .to_string()),
            ),
            ("alertSeverityId".to_string(), json!(severity)),
            ("description".to_string(), json!(description.as_str())),
            (
                "onCallDutyPolicies".to_string(),
                json!([{ "_id": policy_id }]),
            ),
        ]);
        match read_case_incident_links(
            &self.deps.pool,
            self.deps.clickhouse.as_ref(),
            self.case.project_id,
            self.case.id,
        )
        .await
        {
            Ok(linked) => apply_linked_resources(&mut alert, &linked),
            Err(error) => {
                tracing::error!(
                    case_id = %self.case.id,
                    "Security playbook: what case {} names could not be read; its alert is linked to nothing: {error}",
                    self.case.number
                );
            }
        }
        let created = self
            .deps
            .service
            .create(alerts, alert, &InteractionProps::root(), Vec::new())
            .await
            .map_err(|error| format!("Nobody was paged. The alert could not be opened: {error}"))?;
        let alert_id = created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .and_then(|id| Uuid::try_parse(id).ok())
            .ok_or("The alert was opened without an id.")?;
        let numbered: Option<(Option<String>, Option<i64>)> = sqlx::query_as(
            r#"SELECT "alertNumberWithPrefix", "alertNumber"::bigint FROM "Alert" WHERE "_id" = $1"#,
        )
        .bind(alert_id)
        .fetch_optional(&self.deps.pool)
        .await
        .map_err(|error| format!("The alert's number could not be read: {error}"))?;
        let (prefixed, number) = numbered.unwrap_or_default();
        Ok(Ok(record_label("Alert", prefixed, number)))
    }

    /// Declares an incident of the step's severity for the case (`declareIncident`); skipped when
    /// one is declared already.
    pub(super) async fn declare_incident(&self) -> Result<Outcome, String> {
        if self.case.incident_id.is_some() {
            return Ok(Outcome::skipped(said(
                &["An incident is already declared for this case."],
                &[],
            )));
        }
        let wanted = Uuid::try_parse(self.step.text("incidentSeverityId")).ok();
        let severity: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "IncidentSeverity"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(wanted)
        .bind(self.case.project_id)
        .fetch_optional(&self.deps.pool)
        .await
        .map_err(|error| format!("The incident severity could not be read: {error}"))?;
        let Some(severity) = severity else {
            return Ok(Outcome::failed(
                "The incident severity this step names no longer exists.",
            ));
        };
        let case_number = if self.case.number.is_empty() {
            SECURITY_CASE
        } else {
            self.case.number.as_str()
        };
        let case_url = self.case_url();
        let title = if self.case.title.is_empty() {
            SECURITY_CASE
        } else {
            self.case.title.as_str()
        };
        // "Declared from security case [SEC-1](link).", and the case's own description below.
        let declared = FeedMarkdown::template(
            &["Declared from security case [", "](", ")."],
            &[MarkdownArg::Text(case_number), MarkdownArg::Text(&case_url)],
        );
        let description = if self.case.description.is_empty() {
            declared.clone()
        } else {
            let own = FeedMarkdown::as_markdown(&self.case.description);
            FeedMarkdown::template(
                &["", "\n\n", ""],
                &[
                    MarkdownArg::Markdown(&declared),
                    MarkdownArg::Markdown(&own),
                ],
            )
        };
        let linked = match read_case_incident_links(
            &self.deps.pool,
            self.deps.clickhouse.as_ref(),
            self.case.project_id,
            self.case.id,
        )
        .await
        {
            Ok(linked) => linked,
            Err(error) => {
                tracing::error!(
                    case_id = %self.case.id,
                    "Security playbook: what case {case_number} names could not be read; the incident is declared without them: {error}"
                );
                Vec::new()
            }
        };
        let incidents = find_table("Incident").ok_or("The Incident table is not known.")?;
        let mut record = Map::from_iter([
            ("projectId".to_string(), json!(self.case.project_id)),
            (
                "title".to_string(),
                json!(format!("{case_number}: {title}")),
            ),
            ("incidentSeverityId".to_string(), json!(severity)),
            ("description".to_string(), json!(description.as_str())),
            ("isCreatedAutomatically".to_string(), json!(true)),
        ]);
        apply_linked_resources(&mut record, &linked);
        let created = self
            .deps
            .service
            .create(incidents, record, &InteractionProps::root(), Vec::new())
            .await
            .map_err(|error| format!("The incident could not be declared: {error}"))?;
        let incident_id = created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .and_then(|id| Uuid::try_parse(id).ok())
            .ok_or("The incident was declared without an id.")?;
        // Its number as the project writes it, else "#7", else "the incident".
        let numbered: Option<(Option<String>, Option<i64>)> = sqlx::query_as(
            r#"SELECT "incidentNumberWithPrefix", "incidentNumber"::bigint FROM "Incident"
               WHERE "_id" = $1"#,
        )
        .bind(incident_id)
        .fetch_optional(&self.deps.pool)
        .await
        .map_err(|error| format!("The incident's number could not be read: {error}"))?;
        let incident_number = match numbered {
            Some((Some(prefixed), _)) if !prefixed.is_empty() => prefixed,
            Some((_, Some(number))) => format!("#{number}"),
            _ => "the incident".to_string(),
        };
        // The case keeps the incident, without its hooks (`updateColumnsByIdWithoutHooks`).
        sqlx::query(
            r#"UPDATE "SecurityCase" SET "incidentId" = $2, "updatedAt" = NOW() WHERE "_id" = $1"#,
        )
        .bind(self.case.id)
        .bind(incident_id)
        .execute(&self.deps.pool)
        .await
        .map_err(|error| format!("The case could not keep its incident: {error}"))?;
        let incident_url = DashboardUrl::from_env(&self.deps.env).add_route(&format!(
            "/{}/incidents/{incident_id}",
            self.case.project_id
        ));
        // "🚨 Declared incident [INC-7](link) (playbook **Triage**)." (`incidentDeclaredMarkdown`).
        let by = if self.run.is_ai() {
            let ai = ai_name(self.deps).await;
            said(&[" (by **", "**)"], &[&ai])
        } else {
            said(&[" (playbook **", "**)"], &[&self.run.playbook_name])
        };
        let line = FeedMarkdown::template(
            &["🚨 Declared incident [", "](", ")", "."],
            &[
                MarkdownArg::Text(&incident_number),
                MarkdownArg::Text(&incident_url),
                MarkdownArg::Markdown(&by),
            ],
        );
        create_security_case_feed_item(
            &self.deps.service,
            &SecurityCaseFeedItem {
                project_id: &self.case.project_id.to_string(),
                security_case_id: &self.case.id.to_string(),
                feed_info_in_markdown: line.as_str(),
                event_type: EVENT_INCIDENT_DECLARED,
                more_information_in_markdown: None,
                display_color: None,
                user_id: None,
                posted_at: None,
            },
        )
        .await;
        let from_case: MarkdownText =
            incident_declared_from_case_markdown(case_number, &case_url, &linked);
        let feeds = RecordFeeds::new(
            DashboardUrl::from_env(&self.deps.env),
            Arc::clone(&self.deps.workspace_messaging),
        );
        let record = WorkspaceRecord::new(
            self.case.project_id.to_string(),
            WorkspaceEventType::Incident,
            incident_id.to_string(),
        );
        let entry = RecordEntry::new(
            IncidentFeedEventType::INCIDENT_UPDATED.as_str(),
            from_case.as_str(),
        );
        let _ = feeds.write(&self.deps.service, &record, entry).await;
        Ok(
            Outcome::succeeded(said(&["Declared incident **", "**."], &[&incident_number]))
                .written(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    #[test]
    fn a_page_waits_for_oneuptime_ai_only_in_a_run_that_started_on_its_own() {
        let now = Utc::now();
        let decide = |outcome: Option<&str>, trigger: &str, by_person: bool| {
            hold_decision(
                outcome,
                Some(now),
                trigger,
                by_person,
                Some(now - Duration::minutes(5)),
            )
        };
        assert_eq!(
            decide(Some("Holding"), "Case Opened", false),
            HoldDecision::Wait
        );
        assert_eq!(decide(Some("Holding"), "Manual", false), HoldDecision::Page);
        assert_eq!(
            decide(Some("Holding"), "Case Opened", true),
            HoldDecision::Page
        );
        assert_eq!(decide(None, "Detection Added", false), HoldDecision::Page);
        assert_eq!(
            decide(Some("HandedOff"), "Detection Added", false),
            HoldDecision::Page
        );
        assert_eq!(
            decide(Some("Resolved"), "Detection Added", false),
            HoldDecision::Skip("Resolved".to_string())
        );
        assert_eq!(
            decide(Some("TakenByPerson"), "Case Opened", false),
            HoldDecision::Skip("TakenByPerson".to_string())
        );
        // A run started after the hold ended pages, however it ended.
        assert_eq!(
            hold_decision(
                Some("Resolved"),
                Some(now - Duration::minutes(5)),
                "Case Opened",
                false,
                Some(now)
            ),
            HoldDecision::Page
        );
    }

    #[test]
    fn a_record_is_named_by_its_number() {
        assert_eq!(
            record_label("Alert", Some("ALR-3".to_string()), Some(3)),
            "Alert ALR-3"
        );
        assert_eq!(record_label("Incident", None, Some(7)), "Incident #7");
        assert_eq!(record_label("Alert", Some(String::new()), None), "Alert #");
    }
}
