//! The project's security owners, as automatic response pages them (Node's
//! `Server/Utils/SecurityAutomaticResponse/SecurityAutomaticResponseOwners.ts`): its Security
//! Admins - the people who turn policies on - or, in a project with none, its Project Owners.
//!
//! At the hourly limit an attack too large for a policy needs a person now, so Node paged them:
//! an alert of the project, and a direct page of each of them through their own notification
//! rules. This server does not page people directly yet (see [`page`]). A block lifted
//! because a signed-in user was seen from its address, and a trial run that finished, are an
//! email each. Never fails: what a policy did stands whether or not anyone could be told, and the
//! log says why not.

use ou_db_pg::project_people::{users_holding, ProjectPerson, PROJECT_OWNER};
use ou_db_pg::PgService;
use ou_markdown::email::render_email_markdown;
use ou_notifications::email_log::EmailAbout;
use ou_notifications::email_service::{EmailSendOptions, OutgoingEmail};
use ou_notifications::email_templates::EmailEnvelope;
use ou_workers::ExecutorDeps;
use serde_json::{json, Map};
use uuid::Uuid;

/// The permission the people who turn policies on hold.
pub const SECURITY_ADMIN: &str = "SecurityAdmin";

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

/// Pages the project's security owners about something new (`SecurityAutomaticResponseOwners.page`):
/// Node raised an alert of the project and paged each of them directly through their own rules
/// (`OnCallPageService.page`, `OnCallDutyPolicyExecutionLogService.startDirectPage`). This server
/// does not page people directly yet, so nobody is paged and nothing is written: the decision says
/// the owners could not be paged. Whether anyone was paged: never, here.
pub async fn page(service: &PgService, project_id: Uuid, title: &str) -> bool {
    match find(service, project_id).await {
        Ok(owners) if owners.is_empty() => {
            tracing::warn!(%project_id, title, "SecurityAutomaticResponseOwners: the project has no Security Admin or Project Owner to page");
        }
        Ok(_) => {
            tracing::warn!(%project_id, title, "SecurityAutomaticResponseOwners: this server does not page people directly yet, so the project's security owners were not paged");
        }
        Err(error) => {
            tracing::error!(%project_id, title, %error, "SecurityAutomaticResponseOwners: could not read the project's security owners");
        }
    }
    false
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
