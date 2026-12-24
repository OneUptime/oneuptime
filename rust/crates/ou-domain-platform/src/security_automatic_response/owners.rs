//! The project's security owners, as automatic response pages and tells them (Node's
//! `Server/Utils/SecurityAutomaticResponse/SecurityAutomaticResponseOwners.ts`): its Security
//! Admins - the people who turn policies on - or, in a project with none, its Project Owners.
//!
//! At the hourly limit an attack too large for a policy needs a person now, so they are paged
//! ([`page`]): an alert of the project, and a direct page of each of them about it through their
//! own notification rules. A block lifted because a signed-in user was seen from its address, and
//! a trial run that finished, are an email each ([`tell`]). Never fails: what a policy did stands
//! whether or not anyone could be told, and the log says why not.

use ou_db_pg::project_people::{users_holding, ProjectPerson, PROJECT_OWNER};
use ou_db_pg::{find_table, InteractionProps, PgService};
use ou_domain_incidents::escalation::{
    DirectPageAbout, DirectPageAsk, DirectPageRequest, DirectPageTargets,
};
use ou_domain_incidents::policy_runs::jobs::paging_engine;
use ou_markdown::email::render_email_markdown;
use ou_notifications::email_log::EmailAbout;
use ou_notifications::email_service::{EmailSendOptions, OutgoingEmail};
use ou_notifications::email_templates::EmailEnvelope;
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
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

/// Pages the project's security owners about something new (`SecurityAutomaticResponseOwners.page`,
/// `OnCallPageService.page`): raises an alert of the project - `title` and
/// `description_in_markdown`, of its most severe alert severity - and pages each of them about it
/// directly, all at once and through their own notification rules
/// ([`ou_domain_incidents::escalation::EscalationEngine::start_direct_page`]). Acknowledging the
/// page acknowledges the alert. Whether anyone was paged; false when nobody could be, and the log
/// says why.
pub async fn page(
    deps: &ExecutorDeps,
    project_id: Uuid,
    title: &str,
    description_in_markdown: &str,
) -> bool {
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
    let alert_id = match raise_alert(deps, project_id, title, description_in_markdown).await {
        Ok(alert_id) => alert_id,
        Err(error) => {
            tracing::error!(%project_id, title, %error, "SecurityAutomaticResponseOwners: could not page the project's security owners");
            return false;
        }
    };
    let request = DirectPageRequest {
        project_id: project_id.to_string(),
        about: DirectPageAbout::Alert {
            id: alert_id.to_string(),
        },
        title: title.trim().to_string(),
        targets: DirectPageTargets {
            user_ids: owners.iter().map(|owner| owner.id.to_string()).collect(),
            ..DirectPageTargets::default()
        },
        asked: DirectPageAsk::default(),
        workflow: None,
        is_observer_page: false,
    };
    match paging_engine(deps).start_direct_page(request).await {
        Ok(run) => {
            if run.outcome.paged.is_empty() {
                tracing::warn!(%project_id, title, execution_log_id = %run.execution_log_id, "SecurityAutomaticResponseOwners: the page reached none of the project's security owners; its run says why");
            }
            !run.outcome.paged.is_empty()
        }
        Err(error) => {
            tracing::error!(%project_id, title, %alert_id, %error, "SecurityAutomaticResponseOwners: could not page the project's security owners");
            false
        }
    }
}

/// Raises the alert a page is about (`OnCallPageService.createAlert`): `title` and
/// `description_in_markdown`, of the project's most severe alert severity that is not archived,
/// saying where it came from. Raised as OneUptime, through the alert's hooks, as any alert is:
/// numbered, in its created state, in its feed and its channels. The alert's id.
async fn raise_alert(
    deps: &ExecutorDeps,
    project_id: Uuid,
    title: &str,
    description_in_markdown: &str,
) -> Result<Uuid, String> {
    let severity: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "AlertSeverity"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND COALESCE("isArchived", FALSE) = FALSE
           ORDER BY "order" ASC LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(&deps.pool)
    .await
    .map_err(|error| format!("The project's alert severities could not be read: {error}"))?;
    let severity = severity.ok_or("Nobody was paged. This project has no alert severities, and a page about something new is an alert. Add one in Project Settings.")?;
    let alerts = find_table("Alert").ok_or("The Alert table is not known.")?;
    let mut alert = Map::new();
    alert.insert("projectId".into(), json!(project_id));
    alert.insert("title".into(), json!(title.trim()));
    alert.insert("alertSeverityId".into(), json!(severity));
    let description = description_in_markdown.trim();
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

/// Emails the project's security owners `message_in_markdown` under `subject`, in the
/// `SimpleMessage` email (`SecurityAutomaticResponseOwners.tell`). How many were sent; one
/// owner's failure is logged and nobody else's.
pub async fn tell(
    deps: &ExecutorDeps,
    project_id: Uuid,
    subject: &str,
    message_in_markdown: &str,
) -> usize {
    let owners = match find(&deps.service, project_id).await {
        Ok(owners) => owners,
        Err(error) => {
            tracing::error!(%project_id, subject, %error, "SecurityAutomaticResponseOwners: could not tell the project's security owners");
            return 0;
        }
    };
    let html = render_email_markdown(message_in_markdown);
    let mail = deps.effective_mail_service();
    let mut sent = 0;
    for owner in owners {
        let Some(address) = owner
            .email
            .as_deref()
            .map(str::trim)
            .filter(|email| !email.is_empty())
        else {
            continue;
        };
        let mut vars = Map::new();
        vars.insert("subject".into(), json!(subject));
        vars.insert("message".into(), json!(html));
        let email = OutgoingEmail {
            to_email: address.to_string(),
            envelope: EmailEnvelope {
                subject: subject.to_string(),
                is_subject_literal: true,
                template_type: Some("SimpleMessage.hbs".to_string()),
                vars,
                body: None,
                language: None,
            },
            ..OutgoingEmail::default()
        };
        let options = EmailSendOptions {
            project_id: Some(project_id.to_string()),
            timeout: Some(std::time::Duration::from_secs(20)),
            about: EmailAbout {
                user_id: Some(owner.id.to_string()),
                ..EmailAbout::default()
            },
            ..EmailSendOptions::default()
        };
        match mail.send(&email, &options).await {
            Ok(_) => sent += 1,
            Err(error) => {
                tracing::warn!(%project_id, user = %owner.id, subject, %error, "SecurityAutomaticResponseOwners: could not email a security owner");
            }
        }
    }
    sent
}
