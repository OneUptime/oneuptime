//! What happens elsewhere in OneUptime when an issue opens, or becomes worse (Node's
//! `Server/Utils/DataSecurity/DataSecurityIntegrations.ts` and the owners' email of
//! `Server/Utils/AI/DataSecurity/DataSecurityOwnerNotice.ts` at `9d77202ce4e`).
//!
//! Data Security does not run its own pager or SOC queue; it hands what it finds to the parts
//! of OneUptime that already do, as the project's settings say:
//!
//! - a Critical issue opens a security case (on by default), grouped by store, and a Critical
//!   exposure of a store with Restricted or Confidential data has the case assessed on its own;
//! - a Critical issue raises an alert (off by default), which ends with the issue
//!   ([`super::issue_alerts`]), and declares an incident (off by default), which its own people
//!   close;
//! - every new and reopened issue, and an open one that becomes worse, adds to its store's risk in
//!   Security Events > Entity Risk, by its severity, whether it opens a case or not;
//! - every new issue is emailed to its store's owners (on by default): the issue and its
//!   severity, never a sample. While OneUptime AI works on new issues, the email waits for its
//!   analysis - at most ten minutes - and carries each analyzed issue's verdict and shortest
//!   path, each owner reading only what they may read ([`super::ai::owner_notice`]);
//! - OneUptime AI works on every new and reopened issue, and on one that became worse, as the
//!   project's Data Security AI rules say, while its AI switches are on ([`super::ai::engine`]):
//!   one queued job per issue.
//!
//! All of them are owed from the moment an issue is open, or is as severe as they take: jobs that
//! are written with it do them, each once, and are tried again when something fails
//! ([`super::opened_issues`]).

use super::ai::engine::read_switches;
use super::checks::is_telemetry_finding_check;
use super::exposure::reads::is_exposure_check;
use super::feed::{issue_link, store_link, write_issue_line, IssueLine, BLUE_500, RED_500};
use super::issue_alerts::issue_fingerprint;
use super::jobs::{queue_ai_evaluation, queue_exposure_assessment, HeldOwnerNotice};
use super::kinds::data_store_entity_value;
use super::risk::{Sensitivity, Severity};
use super::settings::Settings;
use crate::security_case_ingest::{
    record_detections_of_run, SecurityDetectionSignal, LONGEST_WAIT_FOR_CASES,
};
use crate::security_entity_risk::recorder::{EntityRisk, RiskFinding};
use crate::security_entity_risk::score::{risk_points_for_severity, Observation};
use crate::security_event_alerting::{
    open_deduped_records, resolve_severity_id, AlertableMatch, RecordsToOpen, SecurityRecordKind,
};
use crate::security_kept_matches::{Failure, Unwritten, Written};
use crate::security_signals::entities::SecurityEntity;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_database_agent::js::utf16_prefix;
use ou_markdown::email::render_email_markdown;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::DashboardUrl;
use ou_notifications::email_templates::EmailEnvelope;
use ou_workers::cron::WorkerJobContext;
use ou_workers::executors::support::ExecutorDeps;
use ou_workers::user_notifications::{ChannelDispatcher, NotificationAbout};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use std::time::Duration;
use uuid::Uuid;

/// The most owners one store's notice is sent to (`MAX_NOTIFIED_OWNERS`).
const MAX_NOTIFIED_OWNERS: i64 = 50;
/// What is kept of an email that went to an owner, and of one that would be refused again.
const TOLD: &str = "told";
const REFUSED: &str = "refused";
/// How long it is kept: longer than an email is tried for.
const OWNER_TOLD_FOR: Duration = Duration::from_secs(24 * 60 * 60);
/// The most of an alert's, an incident's or a detection's title.
const MAX_TITLE_LENGTH: usize = 480;
/// `LIMIT_PER_PROJECT`.
const LIMIT_PER_PROJECT: i64 = 10_000;
/// The entity type a store is in Security Operations (`SecurityEntityType.DataStore`).
pub const DATA_STORE_ENTITY_TYPE: &str = "Data Store";
/// Where Data Security's detections come from (`SecurityDetectionSource.DataSecurity`).
pub const DATA_SECURITY_DETECTION_SOURCE: &str = "Data Security";

/// An issue that opened, or became worse, with the store it opened on
/// (`OpenedIssueForIntegrations`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenedOnStore {
    /// The issue.
    pub issue_id: Uuid,
    /// Its check.
    pub check_id: String,
    /// Its title.
    pub title: String,
    /// Its severity.
    pub severity: Severity,
    /// The store.
    pub data_store_id: Uuid,
    /// The store's name.
    pub data_store_name: String,
    /// What identifies the store in its project.
    pub data_store_key: String,
    /// How sensitive the store is.
    pub sensitivity: Sensitivity,
    /// The cloud resource the store is.
    pub cloud_resource_id: Option<Uuid>,
    /// The database server the store is.
    pub database_server_id: Option<Uuid>,
    /// The service whose telemetry the store is.
    pub service_id: Option<Uuid>,
    /// When it opened, as far as that was kept. One that became worse opened earlier.
    pub opened_at: Option<DateTime<Utc>>,
}

impl OpenedOnStore {
    /// Since when a case, an alert or an incident about it is the one it starts now, as it opens
    /// or becomes worse `at`: it gets one of each while it is open.
    fn started_since(&self, at: DateTime<Utc>) -> DateTime<Utc> {
        self.opened_at.unwrap_or(at)
    }

    /// `entityValueOf`: the entity its store is in Security Operations.
    fn entity_value(&self) -> String {
        if self.data_store_key.is_empty() {
            data_store_entity_value(&self.data_store_id.to_string())
        } else {
            data_store_entity_value(&self.data_store_key)
        }
    }

    /// `isAssessedOnItsOwn`: a Critical exposure of sensitive data.
    fn is_assessed_on_its_own(&self) -> bool {
        self.severity == Severity::Critical
            && is_exposure_check(Some(&self.check_id))
            && self.sensitivity >= Sensitivity::Confidential
    }

    /// `getIssueAffectedResources`: the store's own records, for the alert or incident raised.
    fn affected_resources(&self) -> Map<String, Value> {
        [
            ("cloudResources", self.cloud_resource_id),
            ("databaseServers", self.database_server_id),
            ("services", self.service_id),
        ]
        .into_iter()
        .filter_map(|(relation, id)| {
            Some((relation.to_string(), json!([{ "_id": id?.to_string() }])))
        })
        .collect()
    }
}

/// The dashboard's address, as this server's jobs link to it.
pub fn dashboard_of(deps: &ExecutorDeps) -> DashboardUrl {
    DashboardUrl::from_env(&deps.env)
}

/// What issues that opened could not start elsewhere, and why.
#[derive(Debug, Default, thiserror::Error)]
#[error("{}", .unwritten.in_words())]
pub struct NotStarted {
    unwritten: Unwritten,
    lines: Vec<(Uuid, &'static str, String)>,
}

impl NotStarted {
    fn add(&mut self, what: Written, issue_id: Uuid, failure: Failure) {
        let line = match what {
            Written::Case => Some((
                "SecurityCaseOpened",
                "OneUptime could not open a security case for this issue. ",
            )),
            Written::Alert => Some((
                "AlertRaised",
                "OneUptime could not raise an alert for this issue, so nobody on call was paged about it. ",
            )),
            Written::Incident => Some((
                "IncidentDeclared",
                "OneUptime could not declare an incident for this issue. ",
            )),
            Written::Finding | Written::Risk => None,
        };
        if let Some((event_type, line)) = line {
            let why = failure.in_words().trim_end_matches('.');
            let line = FeedMarkdown::template(&[line, "."], &[MarkdownArg::Text(why)]);
            self.lines
                .push((issue_id, event_type, line.as_str().to_string()));
        }
        self.unwritten.add(what, 1, failure);
    }

    /// What the timelines of the issues say of it once nothing more is tried: the issue, the kind
    /// of line, and the line.
    pub(super) fn lines(&self) -> impl Iterator<Item = (Uuid, &'static str, &str)> {
        self.lines
            .iter()
            .map(|(issue_id, event_type, line)| (*issue_id, *event_type, line.as_str()))
    }
}

/// What a store's issues that opened, or became worse, `at` a time start elsewhere: a Critical
/// one's alert, incident and security case, as the project's settings say, and what each adds to
/// its store's risk. Started again for the same time, this adds what is missing and nothing twice.
/// An issue that was Critical before since it opened gets no second alert, incident or detection,
/// also once somebody resolved or deleted the first. Each part is tried, whatever became of the
/// others.
///
/// # Errors
///
/// What could not be written.
pub async fn start_elsewhere(
    deps: &ExecutorDeps,
    project_id: Uuid,
    settings: &Settings,
    issues: &[OpenedOnStore],
    at: DateTime<Utc>,
) -> Result<(), NotStarted> {
    let critical: Vec<&OpenedOnStore> = issues
        .iter()
        .filter(|issue| issue.severity == Severity::Critical)
        .collect();
    let mut missing = NotStarted::default();
    // Whoever is on call first: a case may wait for the project's other detections.
    for record in records_of_critical_issues(settings) {
        if !critical.is_empty() {
            raise(deps, project_id, record, &critical, at, &mut missing).await;
        }
    }
    if settings.open_cases_for_critical_issues && !critical.is_empty() {
        open_security_cases(deps, project_id, &critical, at, &mut missing).await;
    }
    // After the cases, so a risk that reaches the threshold joins a store's own.
    let findings = issues.iter().map(|issue| risk_of(project_id, issue, at));
    let risk = EntityRisk::new(deps.clone())
        .record_of_run(project_id, findings.collect(), LONGEST_WAIT_FOR_CASES)
        .await;
    missing.unwritten.append(risk);
    if missing.unwritten.is_empty() {
        Ok(())
    } else {
        Err(missing)
    }
}

/// The records that a Critical issue opens, as the project's settings say, each with the severity
/// they name for its kind.
fn records_of_critical_issues(
    settings: &Settings,
) -> impl Iterator<Item = (SecurityRecordKind, Option<Uuid>)> {
    let alert = (settings.raise_alerts_for_critical_issues)
        .then_some((SecurityRecordKind::Alert, settings.alert_severity_id));
    let incident = (settings.declare_incidents_for_critical_issues)
        .then_some((SecurityRecordKind::Incident, settings.incident_severity_id));
    alert.into_iter().chain(incident)
}

/// Those of `issues` that a record is to be opened for which this server does not open by itself
/// now.
pub(super) fn held_back(
    deps: &ExecutorDeps,
    settings: &Settings,
    issues: &[OpenedOnStore],
) -> Vec<Uuid> {
    let opens = |kind: SecurityRecordKind| deps.env.opens_automatically(kind.into());
    if records_of_critical_issues(settings).all(|(kind, _)| opens(kind)) {
        return Vec::new();
    }
    let critical = issues
        .iter()
        .filter(|issue| issue.severity == Severity::Critical);
    critical.map(|issue| issue.issue_id).collect()
}

/// How what was started for an issue that opened, or became worse, `at` a time knows it from
/// another time.
fn name_of_opening(at: DateTime<Utc>) -> String {
    format!("opened:{}", at.timestamp_millis())
}

/// What `issue` adds to the risk of its store (`riskFindingsForDataSecurityIssues`). Its check is
/// the source, so one that fails on the store again within the week adds nothing more.
fn risk_of(project_id: Uuid, issue: &OpenedOnStore, at: DateTime<Utc>) -> RiskFinding {
    let severity = issue.severity.as_str();
    RiskFinding {
        project_id,
        entities: vec![(DATA_STORE_ENTITY_TYPE.to_string(), issue.entity_value())],
        observation: Observation {
            source_key: format!("data-security:{}", issue.check_id.to_lowercase()),
            source: DATA_SECURITY_DETECTION_SOURCE.to_string(),
            source_name: issue.title.clone(),
            severity: severity.to_string(),
            points: risk_points_for_severity(severity),
            seen_at: at,
            firing_key: Some(name_of_opening(at)),
            ..Observation::default()
        },
    }
}

/// `isAutomaticAiOn`: whether OneUptime AI works on the project's new issues on its own - Enable
/// AI on, and "Work on new Data Security issues" on.
pub async fn is_automatic_ai_on(pool: &PgPool, project_id: Uuid) -> Result<bool, sqlx::Error> {
    let switches = read_switches(pool, project_id).await?;
    Ok(switches.is_some_and(|switches| switches.are_on()))
}

/// `getDataSecurityAiLinkInDashboard`: Data Security → AI in the Dashboard, for a project.
pub fn ai_link(dashboard: &DashboardUrl, project_id: Uuid) -> String {
    dashboard.add_route(&format!("/{project_id}/data-security/ai"))
}

/// `openSecurityCases`: each Critical issue's detection in its store's case, and what follows it.
async fn open_security_cases(
    deps: &ExecutorDeps,
    project_id: Uuid,
    issues: &[&OpenedOnStore],
    at: DateTime<Utc>,
    missing: &mut NotStarted,
) {
    let dashboard = dashboard_of(deps);
    let signals: Vec<SecurityDetectionSignal> = issues
        .iter()
        .map(|issue| {
            let link = issue_link(&dashboard, project_id, issue.issue_id);
            let entity = issue.entity_value();
            let description = FeedMarkdown::template(
                &[
                    "Data Security found a **Critical** issue on ",
                    " (",
                    " data): ",
                    ". [Open the issue](",
                    ").",
                ],
                &[
                    MarkdownArg::Text(&issue.data_store_name),
                    MarkdownArg::Text(issue.sensitivity.as_str()),
                    MarkdownArg::Text(&issue.title),
                    MarkdownArg::Text(&link),
                ],
            );
            let title = format!("{}: {}", issue.title, issue.data_store_name);
            SecurityDetectionSignal {
                project_id,
                source: DATA_SECURITY_DETECTION_SOURCE.to_string(),
                fingerprint: issue_fingerprint(issue.issue_id),
                title: utf16_prefix(&title, MAX_TITLE_LENGTH).to_string(),
                description: Some(description.as_str().to_string()),
                severity: issue.severity.as_str().to_string(),
                event_count: 1,
                group_value: Some(entity.clone()),
                entities: vec![SecurityEntity::new(DATA_STORE_ENTITY_TYPE, &entity)],
                rule_name: Some(format!("Data Security: {}", issue.check_id)),
                seen_at: at,
                firing_key: Some(name_of_opening(issue.started_since(at))),
                is_brought_again: true,
                ..SecurityDetectionSignal::default()
            }
        })
        .collect();
    let ingested =
        record_detections_of_run(deps, project_id, &signals, LONGEST_WAIT_FOR_CASES).await;
    let mut not_recorded: HashMap<String, Failure> = ingested.not_recorded.into_iter().collect();
    let mut recorded: Vec<&OpenedOnStore> = Vec::with_capacity(issues.len());
    for &issue in issues {
        match not_recorded.remove(&issue_fingerprint(issue.issue_id)) {
            Some(failure) => missing.add(Written::Case, issue.issue_id, failure),
            None => recorded.push(issue),
        }
    }
    if let Err(failure) = follow_cases(deps, project_id, &recorded, at).await {
        tracing::error!("DataSecurity: could not link issues to their security cases in project {project_id}: {failure}");
        missing
            .unwritten
            .add(Written::Case, recorded.len(), failure);
    }
}

/// What an issue's timeline says once it is in a security case.
const SENT_TO_A_CASE: &str = "Sent to Security Operations: a security case about this store was opened, or the open one took this issue in.";

/// `linkIssuesToCases`: the case each issue's newest detection is in, linked on the issue. A
/// Critical exposure's case is assessed, and the issue's timeline says it was sent there: once
/// for each opening.
async fn follow_cases(
    deps: &ExecutorDeps,
    project_id: Uuid,
    issues: &[&OpenedOnStore],
    at: DateTime<Utc>,
) -> Result<(), Failure> {
    if issues.is_empty() {
        return Ok(());
    }
    let pool = &deps.pool;
    let unread = |error: sqlx::Error| {
        Failure::of_statement("The cases of issues that opened could not be read", &error)
    };
    let fingerprints: Vec<String> = issues
        .iter()
        .map(|issue| issue_fingerprint(issue.issue_id))
        .collect();
    let detections: Vec<(String, Uuid)> = sqlx::query_as(
        r#"SELECT DISTINCT ON ("fingerprint") "fingerprint", "securityCaseId"
           FROM "SecurityDetection"
           WHERE "projectId" = $1 AND "fingerprint" = ANY($2) AND "securityCaseId" IS NOT NULL
             AND "deletedAt" IS NULL
           ORDER BY "fingerprint", "createdAt" DESC LIMIT $3"#,
    )
    .bind(project_id)
    .bind(&fingerprints)
    .bind(LIMIT_PER_PROJECT)
    .fetch_all(pool)
    .await
    .map_err(unread)?;
    let case_of: HashMap<String, Uuid> = detections.into_iter().collect();
    let sent = sent_to_a_case(pool, issues, at).await.map_err(unread)?;
    let mut assessed: HashSet<Uuid> = HashSet::new();
    for issue in issues {
        let Some(&case_id) = case_of.get(&issue_fingerprint(issue.issue_id)) else {
            continue;
        };
        link_issue(pool, issue.issue_id, IssueLink::Case, case_id).await?;
        if sent.contains(&issue.issue_id) {
            continue;
        }
        if issue.is_assessed_on_its_own()
            && assessed.insert(case_id)
            && !queue_exposure_assessment(pool, project_id, case_id, issue.issue_id).await
        {
            return Err(Failure::from(format!(
                "The exposure assessment of security case {case_id} could not be queued"
            )));
        }
        write_issue_line(
            &deps.service,
            project_id,
            issue.issue_id,
            IssueLine {
                event_type: "SecurityCaseOpened",
                color: RED_500,
                markdown: SENT_TO_A_CASE,
            },
            None,
        )
        .await;
    }
    Ok(())
}

/// Those of the issues whose timeline says since they opened that they are in a case.
async fn sent_to_a_case(
    pool: &PgPool,
    issues: &[&OpenedOnStore],
    at: DateTime<Utc>,
) -> Result<HashSet<Uuid>, sqlx::Error> {
    let ids: Vec<Uuid> = issues.iter().map(|issue| issue.issue_id).collect();
    let since: Vec<DateTime<Utc>> = issues.iter().map(|issue| issue.started_since(at)).collect();
    let sent: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT feed."dataSecurityIssueId" FROM "DataSecurityIssueFeed" feed
           JOIN unnest($1::uuid[], $2::timestamptz[]) AS issue("id", "since")
             ON feed."dataSecurityIssueId" = issue."id" AND feed."createdAt" >= issue."since"
           WHERE feed."feedInfoInMarkdown" = $3 AND feed."deletedAt" IS NULL"#,
    )
    .bind(ids)
    .bind(since)
    .bind(SENT_TO_A_CASE)
    .fetch_all(pool)
    .await?;
    Ok(sent.into_iter().collect())
}

/// Those of the issues whose timeline has a line of the kind `event_type` since `opened_at`.
async fn told_since(
    pool: &PgPool,
    issues: &[Uuid],
    event_type: &str,
    opened_at: DateTime<Utc>,
) -> Result<HashSet<Uuid>, sqlx::Error> {
    let told: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "dataSecurityIssueId" FROM "DataSecurityIssueFeed"
           WHERE "dataSecurityIssueId" = ANY($1) AND "dataSecurityIssueFeedEventType" = $2
             AND "createdAt" >= $3 AND "deletedAt" IS NULL"#,
    )
    .bind(issues)
    .bind(event_type)
    .bind(opened_at)
    .fetch_all(pool)
    .await?;
    Ok(told.into_iter().collect())
}

/// What an issue started, as its page links to it.
#[derive(Debug, Clone, Copy)]
enum IssueLink {
    Case,
    Alert,
    Incident,
}

/// `linkIssue`: OneUptime's own columns, with no hook.
async fn link_issue(
    pool: &PgPool,
    issue_id: Uuid,
    link: IssueLink,
    record_id: Uuid,
) -> Result<(), Failure> {
    let statement = match link {
        IssueLink::Case => {
            r#"UPDATE "DataSecurityIssue" SET "securityCaseId" = $2 WHERE "_id" = $1"#
        }
        IssueLink::Alert => r#"UPDATE "DataSecurityIssue" SET "alertId" = $2 WHERE "_id" = $1"#,
        IssueLink::Incident => {
            r#"UPDATE "DataSecurityIssue" SET "incidentId" = $2 WHERE "_id" = $1"#
        }
    };
    sqlx::query(statement)
        .bind(issue_id)
        .bind(record_id)
        .execute(pool)
        .await
        .map(drop)
        .map_err(|error| {
            let what = format!("Issue {issue_id} could not be linked to what it started");
            Failure::of_statement(&what, &error)
        })
}

/// `matchOf`: what an alert or an incident for an issue says.
fn match_of(issue: &OpenedOnStore, link: &str) -> AlertableMatch {
    let title = format!("Data Security: {} ({})", issue.title, issue.data_store_name);
    let description = FeedMarkdown::template(
        &[
            "",
            " holds ",
            " data and failed a Data Security check: ",
            ". [Open the issue](",
            ").",
        ],
        &[
            MarkdownArg::Text(&issue.data_store_name),
            MarkdownArg::Text(issue.sensitivity.as_str()),
            MarkdownArg::Text(&issue.title),
            MarkdownArg::Text(link),
        ],
    );
    let root_cause = FeedMarkdown::template(
        &["The Data Security check \"", "\" failed on ", "."],
        &[
            MarkdownArg::Text(&issue.check_id),
            MarkdownArg::Text(&issue.data_store_name),
        ],
    );
    AlertableMatch {
        fingerprint: issue_fingerprint(issue.issue_id),
        title: utf16_prefix(&title, MAX_TITLE_LENGTH).to_string(),
        description: description.as_str().to_string(),
        root_cause: root_cause.as_str().to_string(),
        affected_resources: issue.affected_resources(),
        ..AlertableMatch::default()
    }
}

/// `raiseAlerts` and `declareIncidents`: one record per Critical issue while it is open, linked on
/// it, at the severity the project's settings name for its kind.
async fn raise(
    deps: &ExecutorDeps,
    project_id: Uuid,
    (kind, severity_id): (SecurityRecordKind, Option<Uuid>),
    issues: &[&OpenedOnStore],
    at: DateTime<Utc>,
    missing: &mut NotStarted,
) {
    let severity = resolve_severity_id(&deps.pool, kind, project_id, severity_id, "Critical", true);
    let severity_id = match severity.await {
        Ok(Some(severity_id)) => severity_id,
        Ok(None) => {
            tracing::warn!("DataSecurity: project {project_id} has no severity to raise a {kind:?} at; none was raised.");
            return;
        }
        Err(error) => {
            tracing::error!(
                "DataSecurity: could not raise a {kind:?} for project {project_id}: {error}"
            );
            for issue in issues {
                missing.add(kind.into(), issue.issue_id, Failure::from(error.clone()));
            }
            return;
        }
    };
    let dashboard = dashboard_of(deps);
    let log_label = format!("DataSecurity: project {project_id}");
    let (link, event_type, line) = match kind {
        SecurityRecordKind::Alert => (
            IssueLink::Alert,
            "AlertRaised",
            "An alert was raised, so whoever is on call is paged. It is resolved once the issue is no longer open.",
        ),
        SecurityRecordKind::Incident => (
            IssueLink::Incident,
            "IncidentDeclared",
            "An incident was declared, so your incident process takes over: on-call, workspace channels and status pages.",
        ),
    };
    for issue in issues {
        let about = match_of(issue, &issue_link(&dashboard, project_id, issue.issue_id));
        let to_open = RecordsToOpen {
            kind,
            project_id,
            severity_id,
            matches: std::slice::from_ref(&about),
            event_window: None,
            first_judged_at: Some(issue.started_since(at)),
            log_label: &log_label,
        };
        let records = open_deduped_records(deps, None, &to_open).await;
        for (_, failure) in records.unwritten {
            missing.add(kind.into(), issue.issue_id, failure);
        }
        let Some(record) = records.open.first() else {
            continue;
        };
        if let Err(failure) = link_issue(&deps.pool, issue.issue_id, link, record.record_id).await {
            tracing::error!("DataSecurity: {failure}");
            missing.unwritten.add(kind.into(), 1, failure);
        }
        if record.is_new {
            write_issue_line(
                &deps.service,
                project_id,
                issue.issue_id,
                IssueLine {
                    event_type,
                    color: RED_500,
                    markdown: line,
                },
                None,
            )
            .await;
        }
    }
}

/// Someone who owns a store, directly or through a team.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreOwner {
    /// Their user.
    pub id: Uuid,
    /// Their email.
    pub email: String,
}

impl<'r> sqlx::FromRow<'r, sqlx::postgres::PgRow> for StoreOwner {
    fn from_row(row: &'r sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
        use sqlx::Row as _;
        Ok(Self {
            id: row.try_get("_id")?,
            email: row.try_get("email")?,
        })
    }
}

/// `getOwnersToNotify`: a store's owners, directly or through a team, who have joined the
/// project: nobody is emailed about a project's data before they join it.
pub async fn owners_to_notify(
    pool: &PgPool,
    project_id: Uuid,
    data_store_id: Uuid,
) -> Result<Vec<StoreOwner>, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT DISTINCT u."_id", u."email"
           FROM "User" u
           JOIN "TeamMember" member
             ON member."userId" = u."_id" AND member."projectId" = $1
            AND member."hasAcceptedInvitation" = true AND member."deletedAt" IS NULL
           WHERE u."deletedAt" IS NULL AND u."email" IS NOT NULL AND u."email" <> ''
             AND (
               EXISTS (SELECT 1 FROM "DataStoreOwnerUser" owner
                       WHERE owner."dataStoreId" = $2 AND owner."userId" = u."_id"
                         AND owner."deletedAt" IS NULL)
               OR EXISTS (SELECT 1 FROM "DataStoreOwnerTeam" owner
                          JOIN "TeamMember" of_team
                            ON of_team."teamId" = owner."teamId"
                           AND of_team."userId" = u."_id"
                           AND of_team."hasAcceptedInvitation" = true
                           AND of_team."deletedAt" IS NULL
                          WHERE owner."dataStoreId" = $2 AND owner."deletedAt" IS NULL)
             )
           ORDER BY u."_id" LIMIT $3"#,
    )
    .bind(project_id)
    .bind(data_store_id)
    .bind(MAX_NOTIFIED_OWNERS)
    .fetch_all(pool)
    .await
}

/// `getOwnerNoticeSubject`.
fn notice_subject(store_name: &str, issue_count: usize) -> String {
    let issues = if issue_count == 1 {
        "1 new issue".to_string()
    } else {
        format!("{issue_count} new issues")
    };
    format!("Data Security: {issues} on {store_name}")
}

/// What OneUptime AI's analysis of an issue adds to one owner's email
/// (`OwnerNoticeAnalysisLines`): its lines, or none - no analysis, or nothing of it the owner
/// may read.
#[async_trait]
pub trait OwnerNoticeAnalysisLines: Send {
    /// The lines `owner` reads under `issue`.
    async fn lines(&mut self, owner: &StoreOwner, issue: &OpenedOnStore) -> Vec<MarkdownText>;
}

/// `buildOwnerNoticeMarkdown`: the store, how sensitive it is, each new issue's severity and
/// title, and the way to the store - the store's name as text, never as Markdown. Under an issue
/// OneUptime AI analyzed, the lines of its analysis the reader may read (`analysis_lines`, by
/// the issue's place); and, while OneUptime AI works on the project's new issues, where what it
/// proposes waits (`ai_link`).
fn notice_markdown(
    issues: &[OpenedOnStore],
    link: &str,
    analysis_lines: &[Vec<MarkdownText>],
    ai_link: Option<&str>,
) -> MarkdownText {
    let Some(first) = issues.first() else {
        return FeedMarkdown::template(&[""], &[]);
    };
    let count = issues.len().to_string();
    let store = [
        MarkdownArg::Text(&first.data_store_name),
        MarkdownArg::Text(first.sensitivity.as_str()),
        MarkdownArg::Text(&count),
    ];
    let opening = if issues.len() == 1 {
        FeedMarkdown::template(
            &[
                "**",
                "** (",
                " data), which you own, has a new Data Security issue:",
            ],
            &store[..2],
        )
    } else {
        FeedMarkdown::template(
            &[
                "**",
                "** (",
                " data), which you own, has ",
                " new Data Security issues:",
            ],
            &store,
        )
    };
    let lines: Vec<MarkdownText> = issues
        .iter()
        .enumerate()
        .map(|(index, issue)| {
            let headline = FeedMarkdown::template(
                &["**", "**: ", ""],
                &[
                    MarkdownArg::Text(issue.severity.as_str()),
                    MarkdownArg::Text(&issue.title),
                ],
            );
            let mut parts = vec![MarkdownArg::Markdown(&headline)];
            if let Some(under) = analysis_lines.get(index) {
                parts.extend(under.iter().map(MarkdownArg::Markdown));
            }
            // Each line under its issue: a hard break, then the bullet's indent.
            FeedMarkdown::join(&parts, "  \n  ")
        })
        .collect();
    let lines: Vec<MarkdownArg<'_>> = lines.iter().map(MarkdownArg::Markdown).collect();
    let list = FeedMarkdown::bullet_list(&lines, None);
    let closing = FeedMarkdown::template(
        &[
            "[Open the store](",
            ") to see each issue and how to fix it.",
        ],
        &[MarkdownArg::Text(link)],
    );
    let ai = ai_link.map(|ai_link| {
        FeedMarkdown::template(
            &[
                "OneUptime AI looks at new issues as your AI rules allow. Anything it proposes waits for you on [Data Security → AI](",
                "), and anything it does is on the issue's timeline.",
            ],
            &[MarkdownArg::Text(ai_link)],
        )
    });
    let mut parts = vec![
        MarkdownArg::Markdown(&opening),
        MarkdownArg::Markdown(&list),
        MarkdownArg::Markdown(&closing),
    ];
    if let Some(ai) = &ai {
        parts.push(MarkdownArg::Markdown(ai));
    }
    FeedMarkdown::join(&parts, "\n\n")
}

/// `notifyOwners`: emails a store's owners about the issues of `notice`, one email per owner: the
/// same for all of them, or, with `analysis_lines` (while OneUptime AI works on new issues), each
/// owner's own, with the lines of the analysis they may read under each issue, and where what AI
/// proposes waits. Each owner is emailed once, however often this is tried, and in the end the
/// timeline of each issue says how many were. Returns how many that is.
///
/// # Errors
///
/// When another try may reach more of them, or could write what this one could not.
pub async fn notify_owners(
    deps: &ExecutorDeps,
    notice: &HeldOwnerNotice,
    issues: &[OpenedOnStore],
    mut analysis_lines: Option<&mut (dyn OwnerNoticeAnalysisLines + '_)>,
    ctx: &WorkerJobContext,
) -> Result<usize, String> {
    let (project_id, store_id) = (notice.project_id, notice.data_store_id);
    let failed = |error: sqlx::Error| error.to_string();
    let owners = owners_to_notify(&deps.pool, project_id, store_id)
        .await
        .map_err(failed)?;
    let Some(first) = issues.first().filter(|_| !owners.is_empty()) else {
        return Ok(0);
    };
    let dashboard = dashboard_of(deps);
    let ai_link = analysis_lines
        .is_some()
        .then(|| ai_link(&dashboard, project_id));
    let dispatcher = ChannelDispatcher::from_executor_deps(deps);
    let subject = notice_subject(&first.data_store_name, issues.len());
    let link = store_link(&dashboard, project_id, store_id);
    // The template places the message as HTML: written from Markdown, never as it is.
    let message_with = |analysis: &[Vec<MarkdownText>]| {
        render_email_markdown(notice_markdown(issues, &link, analysis, ai_link.as_deref()).as_str())
    };
    let shared_message = message_with(&[]);
    let opened_at = notice.opened_at;
    let (mut told, mut may_be_told) = (0_usize, 0_usize);
    for owner in &owners {
        let mark = format!(
            "data-security-owner-told-{store_id}-{}-{}",
            opened_at.timestamp_millis(),
            owner.id
        );
        if ctx.attempt > 1 {
            match deps.cache.get(&mark).await {
                Ok(Some(came_of_it)) => {
                    told += usize::from(came_of_it == TOLD);
                    continue;
                }
                Ok(None) => {}
                // Rather twice than never.
                Err(error) if ctx.is_last_attempt() => {
                    tracing::warn!("DataSecurity: an owner of store {store_id} may be emailed again, as it could not be read whether they were: {error}");
                }
                Err(error) => return Err(error.to_string()),
            }
        }
        let message = match analysis_lines.as_deref_mut() {
            Some(lines_of) => {
                let mut analysis = Vec::with_capacity(issues.len());
                for issue in issues {
                    analysis.push(lines_of.lines(owner, issue).await);
                }
                message_with(&analysis)
            }
            None => shared_message.clone(),
        };
        let vars = Map::from_iter([
            ("subject".to_string(), json!(subject)),
            ("message".to_string(), json!(message)),
        ]);
        let envelope = EmailEnvelope {
            subject: subject.clone(),
            is_subject_literal: true,
            template_type: Some("SimpleMessage.hbs".to_string()),
            vars,
            body: None,
            language: None,
        };
        let about = NotificationAbout {
            project_id: Some(project_id),
            user_id: Some(owner.id),
            ..NotificationAbout::default()
        };
        let outcome = dispatcher
            .send_email(&owner.email, envelope, &about, None)
            .await;
        let came_of_it = if outcome.sent {
            told += 1;
            TOLD
        } else {
            tracing::error!(
                "DataSecurity: an owner of store {store_id} could not be emailed: {}",
                outcome.status_message
            );
            if outcome.another_try.is_due() {
                may_be_told += 1;
                continue;
            }
            REFUSED
        };
        let kept = deps
            .cache
            .set(&mark, came_of_it.to_string(), OWNER_TOLD_FOR);
        if let Err(error) = kept.await {
            tracing::error!("DataSecurity: what came of the email to an owner of store {store_id} could not be kept: {error}");
        }
    }
    if may_be_told > 0 && !ctx.is_last_attempt() {
        return Err(format!(
            "{may_be_told} of {} owners of store {store_id} could not be emailed yet",
            owners.len()
        ));
    }
    let ids: Vec<Uuid> = issues.iter().map(|issue| issue.issue_id).collect();
    if told > 0 {
        sqlx::query(
            r#"UPDATE "DataSecurityIssue" SET "isOwnerNotified" = true WHERE "_id" = ANY($1)"#,
        )
        .bind(&ids)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;
    }
    let line = IssueLine {
        event_type: "OwnersNotified",
        color: if told > 0 { BLUE_500 } else { RED_500 },
        markdown: &owners_told_line(told, owners.len()),
    };
    let has_line = told_since(&deps.pool, &ids, line.event_type, opened_at)
        .await
        .map_err(failed)?;
    for issue_id in ids.into_iter().filter(|id| !has_line.contains(id)) {
        write_issue_line(&deps.service, project_id, issue_id, line, None).await;
    }
    Ok(told)
}

/// What an issue's timeline says of its store's owners once `told` of `owners` were emailed.
fn owners_told_line(told: usize, owners: usize) -> String {
    match (told, owners) {
        (0, 1) => "OneUptime could not email the store's owner about this issue.".to_string(),
        (0, _) => {
            format!("OneUptime could not email any of the store's {owners} owners about this issue.")
        }
        (1, 1) => "The store's owner was emailed about this issue.".to_string(),
        _ if told == owners => {
            format!("The store's {owners} owners were emailed about this issue.")
        }
        (1, _) => format!("1 of the store's {owners} owners was emailed about this issue. OneUptime could not email the others."),
        _ => format!("{told} of the store's {owners} owners were emailed about this issue. OneUptime could not email the others."),
    }
}

/// `onNewTelemetryFindings`: when a telemetry scan creates a new finding on a store whose
/// telemetry issue is already open, queues OneUptime AI to work on that issue again while
/// automatic Data Security AI is on (#10366). Best effort: errors are logged.
pub async fn on_new_telemetry_findings(pool: &PgPool, project_id: Uuid, data_store_id: Uuid) {
    const MAX_REWORKED_ISSUES: i64 = 100;
    let switches = match read_switches(pool, project_id).await {
        Ok(switches) => switches,
        Err(error) => {
            tracing::error!(
                "DataSecurity: could not have OneUptime AI work again on the telemetry issues of store {data_store_id}: {error}"
            );
            return;
        }
    };
    if !switches.is_some_and(|s| s.are_on()) {
        return;
    }
    let issues: Vec<(Uuid, Option<String>)> = match sqlx::query_as(
        r#"SELECT "_id", "checkId" FROM "DataSecurityIssue"
           WHERE "projectId" = $1 AND "dataStoreId" = $2 AND "status" = 'Open'
             AND "deletedAt" IS NULL
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(data_store_id)
    .bind(MAX_REWORKED_ISSUES)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(error) => {
            tracing::error!(
                "DataSecurity: could not have OneUptime AI work again on the telemetry issues of store {data_store_id}: {error}"
            );
            return;
        }
    };
    for (issue_id, check_id) in issues {
        if check_id.as_deref().is_some_and(is_telemetry_finding_check) {
            queue_ai_evaluation(pool, project_id, issue_id).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn issue(title: &str, severity: Severity) -> OpenedOnStore {
        OpenedOnStore {
            issue_id: Uuid::nil(),
            check_id: "public-read".to_string(),
            title: title.to_string(),
            severity,
            data_store_id: Uuid::nil(),
            data_store_name: "customers *prod*".to_string(),
            data_store_key: "cloud:aws:x".to_string(),
            sensitivity: Sensitivity::Restricted,
            cloud_resource_id: Some(Uuid::nil()),
            database_server_id: None,
            service_id: None,
            opened_at: None,
        }
    }

    #[test]
    fn the_owners_email_names_the_store_as_text_and_each_issue() {
        let first = issue("Anyone on the internet can read it", Severity::Critical);
        let second = issue("Nobody owns this sensitive store", Severity::Medium);
        let one = notice_markdown(std::slice::from_ref(&first), "https://x/store", &[], None);
        assert_eq!(
            one.as_str(),
            "**customers \\*prod\\*** (Restricted data), which you own, has a new Data Security issue:\n\n- **Critical**: Anyone on the internet can read it\n\n[Open the store](https://x/store) to see each issue and how to fix it."
        );
        assert!(
            notice_markdown(&[first, second], "https://x/store", &[], None)
                .as_str()
                .contains("has 2 new Data Security issues:")
        );
        assert_eq!(
            notice_subject("orders", 1),
            "Data Security: 1 new issue on orders"
        );
        assert_eq!(
            notice_subject("orders", 3),
            "Data Security: 3 new issues on orders"
        );
    }

    #[test]
    fn under_each_issue_its_analysis_and_after_them_where_ai_proposals_wait() {
        let first = issue("Anyone on the internet can read it", Severity::Critical);
        let second = issue("Nobody owns this sensitive store", Severity::Medium);
        let analysis = vec![vec![
            FeedMarkdown::template(&["OneUptime AI: **", "**."], &[MarkdownArg::Text("Real")]),
            FeedMarkdown::template(
                &["Shortest path to fixed: ", ""],
                &[MarkdownArg::Text("Block *public* access.")],
            ),
        ]];
        assert_eq!(
            notice_markdown(&[first, second], "https://x/store", &analysis, Some("https://x/ai")).as_str(),
            "**customers \\*prod\\*** (Restricted data), which you own, has 2 new Data Security issues:\n\n- **Critical**: Anyone on the internet can read it  \n  OneUptime AI: **Real**.  \n  Shortest path to fixed: Block \\*public\\* access.\n- **Medium**: Nobody owns this sensitive store\n\n[Open the store](https://x/store) to see each issue and how to fix it.\n\nOneUptime AI looks at new issues as your AI rules allow. Anything it proposes waits for you on [Data Security → AI](https://x/ai), and anything it does is on the issue's timeline."
        );
    }

    #[test]
    fn the_timeline_says_how_many_owners_the_email_went_to() {
        for (told, owners, line) in [
            (1, 1, "The store's owner was emailed about this issue."),
            (3, 3, "The store's 3 owners were emailed about this issue."),
            (1, 2, "1 of the store's 2 owners was emailed about this issue. OneUptime could not email the others."),
            (2, 5, "2 of the store's 5 owners were emailed about this issue. OneUptime could not email the others."),
            (0, 1, "OneUptime could not email the store's owner about this issue."),
            (0, 4, "OneUptime could not email any of the store's 4 owners about this issue."),
        ] {
            assert_eq!(owners_told_line(told, owners), line);
        }
    }

    #[test]
    fn only_a_critical_exposure_of_sensitive_data_is_assessed_on_its_own() {
        let exposure = issue("x", Severity::Critical);
        assert!(exposure.is_assessed_on_its_own());
        assert!(!OpenedOnStore {
            sensitivity: Sensitivity::Internal,
            ..exposure.clone()
        }
        .is_assessed_on_its_own());
        assert!(!OpenedOnStore {
            check_id: "secrets-stored".to_string(),
            ..exposure.clone()
        }
        .is_assessed_on_its_own());
        assert_eq!(
            Value::Object(exposure.affected_resources()),
            json!({ "cloudResources": [{ "_id": Uuid::nil().to_string() }] })
        );
    }
}
