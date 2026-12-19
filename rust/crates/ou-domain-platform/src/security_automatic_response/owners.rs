//! The project's security owners, as automatic response pages them (Node's
//! `Server/Utils/SecurityAutomaticResponse/SecurityAutomaticResponseOwners.ts`): its Security
//! Admins - the people who turn policies on - or, in a project with none, its Project Owners.
//!
//! At the hourly limit an attack too large for a policy needs a person now, so they are paged:
//! an alert of the project, and a page of each of them through their own notification rules (a
//! direct page, which the on-call pager runs as it runs every person's page). A block lifted
//! because a signed-in user was seen from its address, and a trial run that finished, are an
//! email each. Never fails: what a policy did stands whether or not anyone could be told, and the
//! log says why not.

use ou_db_pg::project_people::{users_holding, ProjectPerson, PROJECT_OWNER};
use ou_db_pg::{find_table, InteractionProps, PgRow, PgService};
use ou_markdown::email::render_email_markdown;
use ou_notifications::email_log::EmailAbout;
use ou_notifications::email_service::{EmailSendOptions, OutgoingEmail};
use ou_notifications::email_templates::EmailEnvelope;
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

/// The permission the people who turn policies on hold.
pub const SECURITY_ADMIN: &str = "SecurityAdmin";

/// What a page about something new reads as on the alert, as Node's page said it.
pub const PAGED_BY_POLICY_ROOT_CAUSE: &str =
    "Paged by an automatic response policy of Security Events.";

/// What the people are paged about (`UserNotificationEventType.AlertCreated`).
const ALERT_CREATED: &str = "AlertCreated";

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

/// The project's most severe alert severity that is not archived: what an alert OneUptime raises
/// without one is (`OnCallPageService.createAlert`).
async fn most_severe(pool: &PgPool, project_id: Uuid) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT "_id" FROM "AlertSeverity"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
             AND COALESCE("isArchived", FALSE) = FALSE
           ORDER BY "order" ASC
           LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
}

fn created_id(record: &PgRow) -> Option<String> {
    record
        .get("_id")
        .and_then(Value::as_str)
        .map(str::to_string)
}

/// Pages the project's security owners about something new, as an alert of the project
/// (`SecurityAutomaticResponseOwners.page`). Whether anyone was paged; false when nobody could
/// be.
pub async fn page(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    title: &str,
    description_in_markdown: &str,
) -> bool {
    match try_page(service, pool, project_id, title, description_in_markdown).await {
        Ok(paged) => paged,
        Err(error) => {
            tracing::error!(%project_id, title, %error, "SecurityAutomaticResponseOwners: could not page the project's security owners");
            false
        }
    }
}

async fn try_page(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    title: &str,
    description_in_markdown: &str,
) -> Result<bool, String> {
    let owners = find(service, project_id).await?;
    if owners.is_empty() {
        tracing::warn!(%project_id, title, "SecurityAutomaticResponseOwners: the project has no Security Admin or Project Owner to page");
        return Ok(false);
    }
    let Some(severity) = most_severe(pool, project_id)
        .await
        .map_err(|error| error.to_string())?
    else {
        return Err("Nobody was paged. This project has no alert severities, and a page about something new is an alert. Add one in Project Settings.".to_string());
    };
    let root = InteractionProps::root();
    let table = |name: &str| find_table(name).ok_or_else(|| format!("Unknown table: {name}"));
    let mut alert = PgRow::new();
    alert.insert("projectId".to_string(), json!(project_id.to_string()));
    alert.insert("title".to_string(), json!(title.trim()));
    alert.insert("alertSeverityId".to_string(), json!(severity.to_string()));
    let description = description_in_markdown.trim();
    if !description.is_empty() {
        alert.insert("description".to_string(), json!(description));
    }
    alert.insert("rootCause".to_string(), json!(PAGED_BY_POLICY_ROOT_CAUSE));
    let created = service
        .create(table("Alert")?, alert, &root, Vec::new())
        .await
        .map_err(|error| error.to_string())?;
    let alert_id = created_id(&created.record).ok_or("The alert was created without an id.")?;

    // A direct page about the alert: its run, and each person's page through their own rules.
    let mut run = PgRow::new();
    run.insert("projectId".to_string(), json!(project_id.to_string()));
    run.insert("status".to_string(), json!("Executed"));
    run.insert(
        "statusMessage".to_string(),
        json!("Paged directly by an automatic response policy."),
    );
    run.insert(
        "userNotificationEventType".to_string(),
        json!(ALERT_CREATED),
    );
    run.insert("triggeredByAlertId".to_string(), json!(alert_id));
    let run = service
        .create(
            table("OnCallDutyPolicyExecutionLog")?,
            run,
            &root,
            Vec::new(),
        )
        .await
        .map_err(|error| error.to_string())?;
    let run_id = created_id(&run.record).ok_or("The page was created without an id.")?;
    let mut paged = 0usize;
    for owner in &owners {
        let mut log = PgRow::new();
        log.insert("projectId".to_string(), json!(project_id.to_string()));
        log.insert("userId".to_string(), json!(owner.id.to_string()));
        log.insert("onCallDutyPolicyExecutionLogId".to_string(), json!(run_id));
        log.insert("status".to_string(), json!("Executing"));
        log.insert(
            "statusMessage".to_string(),
            json!("Paged by an automatic response policy."),
        );
        log.insert(
            "userNotificationEventType".to_string(),
            json!(ALERT_CREATED),
        );
        log.insert("triggeredByAlertId".to_string(), json!(alert_id));
        match service
            .create(table("UserOnCallLog")?, log, &root, Vec::new())
            .await
        {
            Ok(_) => paged += 1,
            Err(error) => {
                tracing::warn!(%project_id, user = %owner.id, %error, "SecurityAutomaticResponseOwners: could not page a security owner");
            }
        }
    }
    Ok(paged > 0)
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
