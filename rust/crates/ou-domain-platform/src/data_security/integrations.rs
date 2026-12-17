//! What happens elsewhere in OneUptime when an issue opens (Node's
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
//! - every new issue is emailed to its store's owners (on by default): the issue and its
//!   severity, never a sample.
//!
//! Each is best effort: an issue is already open and on its timeline, so an integration that
//! fails is logged and skipped, never retried into a second case or a second page.
//!
//! Node also had OneUptime AI work on each new issue, and held the owners' email for its
//! analysis. Nothing here works on them yet (`DataSecurity:AiEvaluateIssue` in
//! `ou_workers::not_ported`), so the email goes at once, without one, and says nothing of AI.

use super::feed::{issue_link, store_link, write_issue_line, IssueLine, BLUE_500, RED_500};
use super::issue_alerts::issue_fingerprint;
use super::jobs::{queue_exposure_assessment, HeldOwnerNotice};
use super::kinds::data_store_entity_value;
use super::reconciler::status;
use super::risk::{Sensitivity, Severity};
use super::settings::Settings;
use crate::security_case_ingest::{record_detections, SecurityDetectionSignal};
use crate::security_event_alerting::{
    open_deduped_records_with_outcomes, resolve_severity_id, AlertableMatch, SecurityRecordKind,
};
use crate::security_signals::entities::SecurityEntity;
use chrono::Utc;
use ou_database_agent::js::utf16_prefix;
use ou_markdown::email::render_email_markdown;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::DashboardUrl;
use ou_notifications::email_templates::EmailEnvelope;
use ou_workers::executors::support::ExecutorDeps;
use ou_workers::user_notifications::{ChannelDispatcher, NotificationAbout};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

/// The most owners one store's notice is sent to (`MAX_NOTIFIED_OWNERS`).
const MAX_NOTIFIED_OWNERS: i64 = 50;
/// The most of an alert's, an incident's or a detection's title.
const MAX_TITLE_LENGTH: usize = 480;
/// `LIMIT_PER_PROJECT`.
const LIMIT_PER_PROJECT: i64 = 10_000;
/// The entity type a store is in Security Operations (`SecurityEntityType.DataStore`).
pub const DATA_STORE_ENTITY_TYPE: &str = "Data Store";
/// Where Data Security's detections come from (`SecurityDetectionSource.DataSecurity`).
pub const DATA_SECURITY_DETECTION_SOURCE: &str = "Data Security";

/// The checks that find a store open to people outside the company (`EXPOSURE_CHECK_IDS`).
const EXPOSURE_CHECK_IDS: [&str; 5] = [
    "public-read",
    "public-write",
    "snapshot-public",
    "snapshot-shared-externally",
    "shared-with-external-accounts",
];

/// An issue that opened, with the store it opened on (`OpenedIssueForIntegrations`).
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
}

impl OpenedOnStore {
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
            && EXPOSURE_CHECK_IDS.contains(&self.check_id.as_str())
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
    let https = deps
        .env
        .get_non_empty("HTTP_PROTOCOL")
        .is_some_and(|protocol| protocol.eq_ignore_ascii_case("https"));
    DashboardUrl::new(https, deps.env.get("HOST").unwrap_or_default())
}

/// `onIssuesOpened`: hands the issues that opened to the parts of OneUptime the project's
/// settings name.
pub async fn on_issues_opened(
    deps: &ExecutorDeps,
    project_id: Uuid,
    settings: &Settings,
    issues: &[OpenedOnStore],
) {
    let critical: Vec<&OpenedOnStore> = issues
        .iter()
        .filter(|issue| issue.severity == Severity::Critical)
        .collect();
    if !critical.is_empty() {
        if settings.open_cases_for_critical_issues {
            open_security_cases(deps, project_id, &critical).await;
        }
        if settings.raise_alerts_for_critical_issues {
            raise(
                deps,
                project_id,
                SecurityRecordKind::Alert,
                settings.alert_severity_id,
                &critical,
            )
            .await;
        }
        if settings.declare_incidents_for_critical_issues {
            raise(
                deps,
                project_id,
                SecurityRecordKind::Incident,
                settings.incident_severity_id,
                &critical,
            )
            .await;
        }
    }
    if settings.notify_owners {
        notify_owners(deps, project_id, issues).await;
    }
}

/// `openSecurityCases`: each Critical issue's detection in its store's case, the case linked on
/// the issue, and a Critical exposure's case assessed.
async fn open_security_cases(deps: &ExecutorDeps, project_id: Uuid, issues: &[&OpenedOnStore]) {
    let dashboard = dashboard_of(deps);
    let now = Utc::now();
    let signals: Vec<SecurityDetectionSignal> = issues
        .iter()
        .map(|issue| {
            let link = issue_link(&dashboard, project_id, issue.issue_id);
            let entity = issue.entity_value();
            let description = FeedMarkdown::template(
                &[
                    "Data Security opened a **Critical** issue on ",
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
                seen_at: now,
                ..SecurityDetectionSignal::default()
            }
        })
        .collect();
    record_detections(deps, signals).await;
    let case_of = link_issues_to_cases(&deps.pool, project_id, issues).await;
    let mut assessed: HashSet<Uuid> = HashSet::new();
    for issue in issues {
        let Some(case_id) = case_of.get(&issue.issue_id) else {
            continue;
        };
        if issue.is_assessed_on_its_own() && assessed.insert(*case_id) {
            queue_exposure_assessment(&deps.pool, project_id, *case_id, issue.issue_id).await;
        }
    }
    for issue in issues
        .iter()
        .filter(|issue| case_of.contains_key(&issue.issue_id))
    {
        write_issue_line(
            &deps.service,
            project_id,
            issue.issue_id,
            IssueLine {
                event_type: "SecurityCaseOpened",
                color: RED_500,
                markdown: "Sent to Security Operations: a security case about this store was opened, or the open one took this issue in.",
            },
            None,
        )
        .await;
    }
}

/// `linkIssuesToCases`: the case each issue's newest detection is in, linked on the issue.
async fn link_issues_to_cases(
    pool: &PgPool,
    project_id: Uuid,
    issues: &[&OpenedOnStore],
) -> HashMap<Uuid, Uuid> {
    let fingerprints: Vec<String> = issues
        .iter()
        .map(|issue| issue_fingerprint(issue.issue_id))
        .collect();
    let detections: Result<Vec<(String, Uuid)>, sqlx::Error> = sqlx::query_as(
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
    .await;
    let detections = match detections {
        Ok(detections) => detections,
        Err(error) => {
            tracing::error!("DataSecurity: could not link issues to their security cases in project {project_id}: {error}");
            return HashMap::new();
        }
    };
    let case_of: HashMap<String, Uuid> = detections.into_iter().collect();
    let mut linked = HashMap::new();
    for issue in issues {
        if let Some(case_id) = case_of.get(&issue_fingerprint(issue.issue_id)) {
            link_issue(pool, issue.issue_id, IssueLink::Case, *case_id).await;
            linked.insert(issue.issue_id, *case_id);
        }
    }
    linked
}

/// What an issue started, as its page links to it.
#[derive(Debug, Clone, Copy)]
enum IssueLink {
    Case,
    Alert,
    Incident,
}

/// `linkIssue`: OneUptime's own columns, with no hook; the case, alert or incident is there
/// whether or not the issue links to it.
async fn link_issue(pool: &PgPool, issue_id: Uuid, link: IssueLink, record_id: Uuid) {
    let statement = match link {
        IssueLink::Case => {
            r#"UPDATE "DataSecurityIssue" SET "securityCaseId" = $2 WHERE "_id" = $1"#
        }
        IssueLink::Alert => r#"UPDATE "DataSecurityIssue" SET "alertId" = $2 WHERE "_id" = $1"#,
        IssueLink::Incident => {
            r#"UPDATE "DataSecurityIssue" SET "incidentId" = $2 WHERE "_id" = $1"#
        }
    };
    if let Err(error) = sqlx::query(statement)
        .bind(issue_id)
        .bind(record_id)
        .execute(pool)
        .await
    {
        tracing::error!(
            "DataSecurity: could not link issue {issue_id} to what it started: {error}"
        );
    }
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

/// `raiseAlerts` and `declareIncidents`: one open record per Critical issue, linked on it.
async fn raise(
    deps: &ExecutorDeps,
    project_id: Uuid,
    kind: SecurityRecordKind,
    severity_id: Option<Uuid>,
    issues: &[&OpenedOnStore],
) {
    let severity_id = match resolve_severity_id(
        &deps.pool,
        kind,
        project_id,
        severity_id,
        "Critical",
        true,
    )
    .await
    {
        Ok(Some(severity_id)) => severity_id,
        Ok(None) => {
            tracing::warn!("DataSecurity: project {project_id} has no severity to raise a {kind:?} at; none was raised.");
            return;
        }
        Err(error) => {
            tracing::error!(
                "DataSecurity: could not raise a {kind:?} for project {project_id}: {error}"
            );
            return;
        }
    };
    let dashboard = dashboard_of(deps);
    let matches: Vec<AlertableMatch> = issues
        .iter()
        .map(|issue| match_of(issue, &issue_link(&dashboard, project_id, issue.issue_id)))
        .collect();
    let outcomes = open_deduped_records_with_outcomes(
        &deps.service,
        &deps.pool,
        kind,
        project_id,
        severity_id,
        &matches,
        &format!("DataSecurity: project {project_id}"),
    )
    .await;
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
        let fingerprint = issue_fingerprint(issue.issue_id);
        let Some(outcome) = outcomes
            .iter()
            .find(|outcome| outcome.fingerprint == fingerprint)
        else {
            continue;
        };
        link_issue(&deps.pool, issue.issue_id, link, outcome.record_id).await;
        if outcome.is_new {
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

/// `buildOwnerNoticeMarkdown`: the store, how sensitive it is, each new issue's severity and
/// title, and the way to the store - the store's name as text, never as Markdown.
fn notice_markdown(issues: &[&OpenedOnStore], link: &str) -> MarkdownText {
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
        .map(|issue| {
            FeedMarkdown::template(
                &["**", "**: ", ""],
                &[
                    MarkdownArg::Text(issue.severity.as_str()),
                    MarkdownArg::Text(&issue.title),
                ],
            )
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
    FeedMarkdown::join(
        &[
            MarkdownArg::Markdown(&opening),
            MarkdownArg::Markdown(&list),
            MarkdownArg::Markdown(&closing),
        ],
        "\n\n",
    )
}

/// `notifyOwners`: emails each store's owners about its new issues, one email per owner, and
/// says on each issue's timeline how many were. Returns how many emails went.
pub async fn notify_owners(
    deps: &ExecutorDeps,
    project_id: Uuid,
    issues: &[OpenedOnStore],
) -> usize {
    let mut by_store: BTreeMap<Uuid, Vec<&OpenedOnStore>> = BTreeMap::new();
    for issue in issues {
        by_store.entry(issue.data_store_id).or_default().push(issue);
    }
    let dashboard = dashboard_of(deps);
    let dispatcher = ChannelDispatcher::from_executor_deps(deps);
    let mut sent = 0;
    for (store_id, store_issues) in by_store {
        let owners = match owners_to_notify(&deps.pool, project_id, store_id).await {
            Ok(owners) => owners,
            Err(error) => {
                tracing::error!(
                    "DataSecurity: could not notify the owners of store {store_id}: {error}"
                );
                continue;
            }
        };
        if owners.is_empty() {
            continue;
        }
        let subject = notice_subject(
            store_issues
                .first()
                .map_or("", |issue| issue.data_store_name.as_str()),
            store_issues.len(),
        );
        // The template places the message as HTML: written from Markdown, never as it is.
        let message = render_email_markdown(
            notice_markdown(&store_issues, &store_link(&dashboard, project_id, store_id)).as_str(),
        );
        for owner in &owners {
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
            if outcome.sent {
                sent += 1;
            } else {
                tracing::error!(
                    "DataSecurity: an owner of store {store_id} could not be emailed: {}",
                    outcome.status_message
                );
            }
        }
        let line = if owners.len() == 1 {
            "The store's owner was emailed about this issue.".to_string()
        } else {
            format!(
                "The store's {} owners were emailed about this issue.",
                owners.len()
            )
        };
        for issue in store_issues {
            if let Err(error) = sqlx::query(
                r#"UPDATE "DataSecurityIssue" SET "isOwnerNotified" = true WHERE "_id" = $1"#,
            )
            .bind(issue.issue_id)
            .execute(&deps.pool)
            .await
            {
                tracing::error!(
                    "DataSecurity: could not mark issue {} as told to its owners: {error}",
                    issue.issue_id
                );
            }
            write_issue_line(
                &deps.service,
                project_id,
                issue.issue_id,
                IssueLine {
                    event_type: "OwnersNotified",
                    color: BLUE_500,
                    markdown: &line,
                },
                None,
            )
            .await;
        }
    }
    sent
}

/// An issue of a held notice, with its store, as its email names them.
#[derive(Debug)]
struct NoticeIssue {
    id: Uuid,
    check_id: String,
    title: String,
    severity: String,
    store_name: String,
    store_key: String,
    sensitivity: Option<String>,
}

impl<'r> sqlx::FromRow<'r, sqlx::postgres::PgRow> for NoticeIssue {
    fn from_row(row: &'r sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
        use sqlx::Row as _;
        Ok(Self {
            id: row.try_get("_id")?,
            check_id: row.try_get("checkId")?,
            title: row.try_get("title")?,
            severity: row.try_get("severity")?,
            store_name: row.try_get("storeName")?,
            store_key: row.try_get("storeKey")?,
            sensitivity: row.try_get("sensitivity")?,
        })
    }
}

/// `DataSecurityOwnerNotice.send`: a notice held for OneUptime AI's analysis - one a Node server
/// queued - sent about the issues still open, without one. Returns how many emails went.
pub async fn send_held_notice(
    deps: &ExecutorDeps,
    notice: &HeldOwnerNotice,
) -> Result<usize, sqlx::Error> {
    let issues: Vec<NoticeIssue> = sqlx::query_as(
        r#"SELECT issue."_id", issue."checkId", issue."title", issue."severity",
                  store."name" AS "storeName", store."storeKey",
                  COALESCE(NULLIF(store."sensitivityOverride", ''), store."sensitivity") AS "sensitivity"
           FROM "DataSecurityIssue" issue
           JOIN "DataStore" store ON store."_id" = issue."dataStoreId" AND store."deletedAt" IS NULL
           WHERE issue."projectId" = $1 AND issue."dataStoreId" = $2 AND issue."_id" = ANY($3)
             AND issue."status" = $4 AND issue."isOwnerNotified" = false
             AND issue."deletedAt" IS NULL
           ORDER BY issue."riskScore" DESC, issue."_id""#,
    )
    .bind(notice.project_id)
    .bind(notice.data_store_id)
    .bind(&notice.issue_ids)
    .bind(status::OPEN)
    .fetch_all(&deps.pool)
    .await?;
    let opened: Vec<OpenedOnStore> = issues
        .into_iter()
        .map(|issue| OpenedOnStore {
            issue_id: issue.id,
            check_id: issue.check_id,
            title: issue.title,
            severity: Severity::parse(&issue.severity).unwrap_or(Severity::Low),
            data_store_id: notice.data_store_id,
            data_store_name: issue.store_name,
            data_store_key: issue.store_key,
            sensitivity: issue
                .sensitivity
                .as_deref()
                .and_then(Sensitivity::parse)
                .unwrap_or_default(),
            cloud_resource_id: None,
            database_server_id: None,
            service_id: None,
        })
        .collect();
    Ok(notify_owners(deps, notice.project_id, &opened).await)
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
        }
    }

    #[test]
    fn the_owners_email_names_the_store_as_text_and_each_issue() {
        let first = issue("Anyone on the internet can read it", Severity::Critical);
        let second = issue("Nobody owns this sensitive store", Severity::Medium);
        let one = notice_markdown(&[&first], "https://x/store");
        assert_eq!(
            one.as_str(),
            "**customers \\*prod\\*** (Restricted data), which you own, has a new Data Security issue:\n\n- **Critical**: Anyone on the internet can read it\n\n[Open the store](https://x/store) to see each issue and how to fix it."
        );
        assert!(notice_markdown(&[&first, &second], "https://x/store")
            .as_str()
            .contains("has 2 new Data Security issues:"));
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
