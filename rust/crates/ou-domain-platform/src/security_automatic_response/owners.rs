//! The project's security owners, as automatic response pages and tells them (Node's
//! `Server/Utils/SecurityAutomaticResponse/SecurityAutomaticResponseOwners.ts`): its Security
//! Admins - the people who turn policies on - or, in a project with none, its Project Owners.
//!
//! At the hourly limit an attack too large for a policy needs a person now, so they are paged
//! ([`page`]): one alert of the project, however many addresses ask for the page, and a direct page
//! of each of them about it through their own notification rules. What a policy did stands whether
//! or not anyone could be paged, and the log says why not. A block lifted because a signed-in user
//! was seen from its address, and a trial run that finished, are an email each, which is queued
//! with that ([`letters`]).

use chrono::{DateTime, Utc};
use ou_db_pg::job_with_record::JobWithRecord;
use ou_db_pg::list_order::in_list_order;
use ou_db_pg::project_people::{users_holding, ProjectPerson, PROJECT_OWNER};
use ou_db_pg::{find_table, InteractionProps, PgService};
use ou_domain_incidents::escalation::{
    DirectPageAbout, DirectPageAsk, DirectPageRequest, DirectPageTargets,
};
use ou_domain_incidents::policy_runs::jobs::paging_engine;
use ou_markdown::email::render_email_markdown;
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::owed_emails::OwedEmail;
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

/// The permission the people who turn policies on hold.
pub const SECURITY_ADMIN: &str = "SecurityAdmin";

/// Where the alert a page raises came from, for whoever opens it (its `rootCause`).
pub const PAGE_ROOT_CAUSE: &str = "Paged by an automatic response policy of Security Events.";

/// The Security Admins, or the Project Owners when the project has none
/// (`SecurityAutomaticResponseOwners.find`).
///
/// # Errors
///
/// The project's teams cannot be read.
pub async fn find(service: &PgService, project_id: Uuid) -> Result<Vec<ProjectPerson>, String> {
    let admins = users_holding(service, project_id, SECURITY_ADMIN)
        .await
        .map_err(|error| error.to_string())?;
    if !admins.is_empty() {
        return Ok(admins);
    }
    users_holding(service, project_id, PROJECT_OWNER)
        .await
        .map_err(|error| error.to_string())
}

/// What the project's security owners are paged about.
#[derive(Debug, Clone, Copy)]
pub(super) struct OwnersPage<'a> {
    /// Its alert's title.
    pub(super) title: &'a str,
    /// Its alert's description.
    pub(super) description_in_markdown: &'a str,
    /// What its alert is known by in the project (its `seriesFingerprint`).
    pub(super) known_by: &'a str,
    /// An alert known by that is the page's own when it was raised since then.
    pub(super) raised_since: DateTime<Utc>,
}

/// Pages the project's security owners about `page` (`SecurityAutomaticResponseOwners.page`,
/// `OnCallPageService.page`): raises its alert, unless the project has it already, and pages each
/// of them about it directly, all at once and through their own notification rules
/// ([`ou_domain_incidents::escalation::EscalationEngine::start_direct_page`]). Acknowledging the
/// page acknowledges the alert. Whether anyone was paged; false when nobody could be, and the log
/// says why.
pub(super) async fn page(deps: &ExecutorDeps, project_id: Uuid, page: &OwnersPage<'_>) -> bool {
    let title = page.title;
    let owners = match find(&deps.service, project_id).await {
        Ok(owners) => owners,
        Err(error) => {
            tracing::error!(%project_id, title, %error, "SecurityAutomaticResponseOwners: could not read the project's security owners");
            return false;
        }
    };
    if owners.is_empty() {
        tracing::warn!(%project_id, title, "SecurityAutomaticResponseOwners: the project has no Security Admin or Project Owner to page");
        return false;
    }
    page_all(deps, project_id, page, &owners)
        .await
        .unwrap_or_else(|error| {
            tracing::error!(%project_id, title, %error, "SecurityAutomaticResponseOwners: could not page the project's security owners");
            false
        })
}

/// Pages `owners` about the alert of `page`, and says whether that reached anyone. About an alert
/// that is there already, only when it can reach somebody now: the page that came with the alert
/// says on it why nobody was reached.
async fn page_all(
    deps: &ExecutorDeps,
    project_id: Uuid,
    page: &OwnersPage<'_>,
    owners: &[ProjectPerson],
) -> Result<bool, String> {
    let raised = raised_alert(&deps.pool, project_id, page)
        .await
        .map_err(|error| format!("The project's alerts could not be read: {error}"))?;
    let is_raised = raised.is_some();
    let (alert_id, title) = match raised {
        Some(alert) => alert,
        None => {
            let alert_id = raise_alert(deps, project_id, page).await?;
            (alert_id, page.title.trim().to_string())
        }
    };
    let request = DirectPageRequest {
        project_id: project_id.to_string(),
        about: DirectPageAbout::Alert {
            id: alert_id.to_string(),
        },
        title,
        targets: DirectPageTargets {
            user_ids: owners.iter().map(|owner| owner.id.to_string()).collect(),
            ..DirectPageTargets::default()
        },
        asked: DirectPageAsk::default(),
        workflow: None,
        is_observer_page: false,
    };
    let engine = paging_engine(deps);
    let not_started =
        |error| format!("The page about the alert {alert_id} could not be started: {error}");
    if is_raised && !engine.can_page_again(&request).await.map_err(not_started)? {
        return Ok(false);
    }
    let run = engine
        .start_direct_page(request)
        .await
        .map_err(not_started)?;
    let is_paged = !run.outcome.paged.is_empty();
    if !is_paged {
        tracing::warn!(%project_id, %alert_id, execution_log_id = %run.execution_log_id, "SecurityAutomaticResponseOwners: the page reached none of the project's security owners; its run says why");
    }
    Ok(is_paged)
}

/// The alert of `page` that the project has already: its id, and its title now.
async fn raised_alert(
    pool: &PgPool,
    project_id: Uuid,
    page: &OwnersPage<'_>,
) -> Result<Option<(Uuid, String)>, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "_id", "title" FROM "Alert"
           WHERE "projectId" = $1 AND "seriesFingerprint" = $2 AND "createdAt" >= $3
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(project_id)
    .bind(page.known_by)
    .bind(page.raised_since)
    .fetch_optional(pool)
    .await
}

/// Raises the alert of `page` (`OnCallPageService.createAlert`), of the project's most severe
/// alert severity that is not archived, saying where it came from. Raised as OneUptime, through
/// the alert's hooks, as any alert is: numbered, in its created state, in its feed and its
/// channels. The alert's id.
async fn raise_alert(
    deps: &ExecutorDeps,
    project_id: Uuid,
    page: &OwnersPage<'_>,
) -> Result<Uuid, String> {
    let severity: Option<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT "_id" FROM "AlertSeverity"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND COALESCE("isArchived", FALSE) = FALSE
           ORDER BY {} LIMIT 1"#,
        in_list_order("AlertSeverity")
    )))
    .bind(project_id)
    .fetch_optional(&deps.pool)
    .await
    .map_err(|error| format!("The project's alert severities could not be read: {error}"))?;
    let severity = severity.ok_or("Nobody was paged. This project has no alert severities, and a page about something new is an alert. Add one in Project Settings.")?;
    let alerts = find_table("Alert").ok_or("The Alert table is not known.")?;
    let mut alert = Map::new();
    alert.insert("projectId".into(), json!(project_id));
    alert.insert("title".into(), json!(page.title.trim()));
    alert.insert("seriesFingerprint".into(), json!(page.known_by));
    alert.insert("alertSeverityId".into(), json!(severity));
    let description = page.description_in_markdown.trim();
    if !description.is_empty() {
        alert.insert("description".into(), json!(description));
    }
    alert.insert("rootCause".into(), json!(PAGE_ROOT_CAUSE));
    let props = InteractionProps {
        tenant_id: Some(project_id.to_string()),
        ..InteractionProps::root()
    };
    let created = deps
        .service
        .create(alerts, alert, &props, Vec::new())
        .await
        .map_err(|error| format!("The alert could not be raised: {error}"))?;
    created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::try_parse(id).ok())
        .ok_or_else(|| "The alert was raised without an id.".to_string())
}

/// The emails that tell the project's security owners `message_in_markdown` under `subject`
/// (`SecurityAutomaticResponseOwners.tell`), one for each who has an address.
///
/// # Errors
///
/// The project's teams cannot be read.
async fn emails(
    service: &PgService,
    project_id: Uuid,
    subject: &str,
    message_in_markdown: &str,
) -> Result<Vec<OwedEmail>, String> {
    let envelope = EmailEnvelope {
        subject: subject.to_string(),
        is_subject_literal: true,
        template_type: Some("SimpleMessage.hbs".to_string()),
        vars: Map::from_iter([
            ("subject".to_string(), json!(subject)),
            (
                "message".to_string(),
                json!(render_email_markdown(message_in_markdown)),
            ),
        ]),
        ..EmailEnvelope::default()
    };
    let owners = find(service, project_id).await?;
    let emails = owners.into_iter().filter_map(|owner| {
        let address = owner.email.as_deref().map(str::trim)?;
        (!address.is_empty()).then(|| OwedEmail {
            project_id: Some(project_id.to_string()),
            user_id: Some(owner.id.to_string()),
            ..OwedEmail::new(address, envelope.clone())
        })
    });
    Ok(emails.collect())
}

/// Emails the project's security owners `message_in_markdown` under `subject`; what cannot be sent
/// for a moment is sent later. When the project's teams cannot be read nobody is told, and the log
/// says so.
pub async fn tell(deps: &ExecutorDeps, project_id: Uuid, subject: &str, message_in_markdown: &str) {
    match emails(&deps.service, project_id, subject, message_in_markdown).await {
        Ok(emails) => {
            let mail = deps.effective_mail_service();
            for email in &emails {
                mail.send_or_owe(email).await;
            }
        }
        Err(error) => {
            tracing::error!(%project_id, subject, %error, "SecurityAutomaticResponseOwners: could not tell the project's security owners");
        }
    }
}

/// The jobs that email the project's security owners `message_in_markdown` under `subject`, to be
/// queued in the transaction that writes what it tells of.
///
/// # Errors
///
/// The project's teams cannot be read.
pub(super) async fn letters(
    deps: &ExecutorDeps,
    project_id: Uuid,
    subject: &str,
    message_in_markdown: &str,
) -> Result<Vec<JobWithRecord>, String> {
    let emails = emails(&deps.service, project_id, subject, message_in_markdown).await?;
    let mail = deps.effective_mail_service();
    Ok(emails
        .iter()
        .filter_map(|email| mail.job_of_owed(email))
        .collect())
}
