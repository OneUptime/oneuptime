//! Senders of the emails that more than one crate sends: invitations, and what a status page's
//! subscriber is asked and told about their subscription.

use ou_i18n::{ServerTranslator, DEFAULT_LANGUAGE};
use serde_json::{Map, Value};

use crate::email_address::to_email;
use crate::email_service::{EmailSendError, EmailSendOptions, MailService, OutgoingEmail};
use crate::email_templates::EmailEnvelope;

/// Parameters for sending a team invitation email (`InviteMember.hbs`).
#[derive(Debug, Clone)]
pub struct TeamInvitationEmail<'a> {
    pub to_email: &'a str,
    pub project_name: &'a str,
    pub register_link: &'a str,
    pub home_url: &'a str,
    pub invited_by_name: Option<&'a str>,
}

/// Parameters for sending a private user invitation email (`PrivateUserInvitation.hbs`).
#[derive(Debug, Clone)]
pub struct PrivateUserInvitationEmail<'a> {
    pub to_email: &'a str,
    pub resource_name: &'a str,
    pub resource_type: &'a str,
    pub invitation_link: &'a str,
    pub home_url: &'a str,
}

/// Parameters for status page subscriber emails (`ConfirmStatusPageSubscription.hbs`,
/// `SubscribedToStatusPage.hbs`, `ManageExistingStatusPageSubscriberSubscription.hbs`).
#[derive(Debug, Clone)]
pub struct StatusPageSubscriptionEmail<'a> {
    pub to_email: &'a str,
    pub status_page_name: &'a str,
    pub status_page_url: &'a str,
    pub action_url: &'a str,
    pub logo_url: Option<&'a str>,
    pub footer_text: Option<&'a str>,
    pub unsubscribe_url: Option<&'a str>,
    /// The language the subscriber is written to in (`SubscriberLanguage.getLanguage`): the
    /// subject and the template's own words; English when `None`.
    pub language: Option<&'a str>,
    /// Whether the page is public (`isPublicStatusPage`).
    pub is_public_status_page: bool,
}

/// Node's `SubscriberEmailText.confirmSubscriptionSubject`.
pub const CONFIRM_SUBSCRIPTION_SUBJECT: &str = "Confirm your subscription to {{statusPageName}}";
/// Node's `SubscriberEmailText.subscribedSubject`.
pub const SUBSCRIBED_SUBJECT: &str = "You have been subscribed to {{statusPageName}}";
/// Node's `SubscriberEmailText.manageSubscriptionSubject`.
pub const MANAGE_SUBSCRIPTION_SUBJECT: &str = "Manage your Subscription for {{statusPageName}}";

/// A subscriber email's subject, `subject` (one of the three above) in `language`
/// (`writeInLanguage`).
pub fn subscription_email_subject(
    subject: &str,
    status_page_name: &str,
    language: Option<&str>,
) -> String {
    ServerTranslator::for_reader(language)
        .translate_template(subject, &[("statusPageName", status_page_name)])
}

/// Sends `InviteMember.hbs` when a user is invited to a project team (`#14452` Finding 1).
pub async fn send_team_member_invitation(
    mail: &MailService,
    params: &TeamInvitationEmail<'_>,
    options: &EmailSendOptions,
) -> Result<(), EmailSendError> {
    let mut vars = Map::new();
    vars.insert(
        "projectName".to_owned(),
        Value::String(params.project_name.to_owned()),
    );
    vars.insert("isNewUser".to_owned(), Value::String("true".to_owned()));
    vars.insert(
        "registerLink".to_owned(),
        Value::String(params.register_link.to_owned()),
    );
    vars.insert(
        "signInLink".to_owned(),
        Value::String(params.register_link.to_owned()),
    );
    vars.insert(
        "homeUrl".to_owned(),
        Value::String(params.home_url.to_owned()),
    );
    vars.insert(
        "homeURL".to_owned(),
        Value::String(params.home_url.to_owned()),
    );
    if let Some(inviter) = params.invited_by_name.filter(|s| !s.trim().is_empty()) {
        vars.insert("inviterLabel".to_owned(), Value::String(inviter.to_owned()));
        vars.insert("inviterName".to_owned(), Value::String(inviter.to_owned()));
        vars.insert(
            "invitedByName".to_owned(),
            Value::String(inviter.to_owned()),
        );
    }
    let subject = format!("You have been invited to {}", params.project_name);
    mail.send_template_with_options(params.to_email, &subject, "InviteMember.hbs", vars, options)
        .await
}

/// Sends `PrivateUserInvitation.hbs` when a private dashboard/status-page/form user is invited.
pub async fn send_private_user_invitation(
    mail: &MailService,
    params: &PrivateUserInvitationEmail<'_>,
    options: &EmailSendOptions,
) -> Result<(), EmailSendError> {
    let mut vars = Map::new();
    vars.insert(
        "resourceName".to_owned(),
        Value::String(params.resource_name.to_owned()),
    );
    vars.insert(
        "resourceType".to_owned(),
        Value::String(params.resource_type.to_owned()),
    );
    vars.insert(
        "invitationUrl".to_owned(),
        Value::String(params.invitation_link.to_owned()),
    );
    vars.insert(
        "tokenVerifyUrl".to_owned(),
        Value::String(params.invitation_link.to_owned()),
    );
    vars.insert(
        "homeUrl".to_owned(),
        Value::String(params.home_url.to_owned()),
    );
    let subject = format!("You have been invited to {}", params.resource_name);
    mail.send_template_with_options(
        params.to_email,
        &subject,
        "PrivateUserInvitation.hbs",
        vars,
        options,
    )
    .await
}

/// Sends `ConfirmStatusPageSubscription.hbs` for double opt-in subscriber confirmation.
pub async fn send_confirm_status_page_subscription(
    mail: &MailService,
    params: &StatusPageSubscriptionEmail<'_>,
    options: &EmailSendOptions,
) -> Result<(), EmailSendError> {
    let mut vars = status_page_vars(params);
    vars.insert(
        "confirmationUrl".to_owned(),
        Value::String(params.action_url.to_owned()),
    );
    send_subscription_email(
        mail,
        params,
        CONFIRM_SUBSCRIPTION_SUBJECT,
        "ConfirmStatusPageSubscription.hbs",
        vars,
        options,
    )
    .await
}

/// Sends `SubscribedToStatusPage.hbs` once a subscriber is confirmed or directly subscribed.
pub async fn send_subscribed_to_status_page(
    mail: &MailService,
    params: &StatusPageSubscriptionEmail<'_>,
    options: &EmailSendOptions,
) -> Result<(), EmailSendError> {
    let mut vars = status_page_vars(params);
    vars.insert(
        "manageSubscriptionUrl".to_owned(),
        Value::String(params.action_url.to_owned()),
    );
    send_subscription_email(
        mail,
        params,
        SUBSCRIBED_SUBJECT,
        "SubscribedToStatusPage.hbs",
        vars,
        options,
    )
    .await
}

/// Sends `ManageExistingStatusPageSubscriberSubscription.hbs` when a subscriber requests
/// a link to update their preferences.
pub async fn send_manage_status_page_subscription(
    mail: &MailService,
    params: &StatusPageSubscriptionEmail<'_>,
    options: &EmailSendOptions,
) -> Result<(), EmailSendError> {
    let mut vars = status_page_vars(params);
    vars.insert(
        "manageSubscriptionUrl".to_owned(),
        Value::String(params.action_url.to_owned()),
    );
    send_subscription_email(
        mail,
        params,
        MANAGE_SUBSCRIPTION_SUBJECT,
        "ManageExistingStatusPageSubscriberSubscription.hbs",
        vars,
        options,
    )
    .await
}

/// One of a subscriber's own emails as Node's `MailService.sendMail` was handed it: its subject
/// in the subscriber's language, as written (`isSubjectLiteral`), and the template's own words in
/// it too (the envelope's `language`, left out for English).
async fn send_subscription_email(
    mail: &MailService,
    params: &StatusPageSubscriptionEmail<'_>,
    subject: &str,
    template: &str,
    vars: Map<String, Value>,
    options: &EmailSendOptions,
) -> Result<(), EmailSendError> {
    let email = OutgoingEmail {
        to_email: to_email(params.to_email).map_err(EmailSendError::BadData)?,
        envelope: EmailEnvelope {
            subject: subscription_email_subject(subject, params.status_page_name, params.language),
            is_subject_literal: true,
            template_type: Some(template.to_owned()),
            vars,
            body: None,
            language: params
                .language
                .and_then(ou_i18n::to_supported_language)
                .filter(|language| *language != DEFAULT_LANGUAGE)
                .map(str::to_owned),
        },
        ..OutgoingEmail::default()
    };
    mail.send(&email, options).await
}

fn status_page_vars(params: &StatusPageSubscriptionEmail<'_>) -> Map<String, Value> {
    let mut vars = Map::new();
    vars.insert(
        "statusPageName".to_owned(),
        Value::String(params.status_page_name.to_owned()),
    );
    vars.insert(
        "statusPageUrl".to_owned(),
        Value::String(params.status_page_url.to_owned()),
    );
    vars.insert(
        "homeUrl".to_owned(),
        Value::String(params.status_page_url.to_owned()),
    );
    vars.insert(
        "isPublicStatusPage".to_owned(),
        Value::String(params.is_public_status_page.to_string()),
    );
    if let Some(logo) = params.logo_url.filter(|s| !s.trim().is_empty()) {
        vars.insert("logoUrl".to_owned(), Value::String(logo.to_owned()));
    }
    if let Some(footer) = params.footer_text.filter(|s| !s.trim().is_empty()) {
        vars.insert("footerText".to_owned(), Value::String(footer.to_owned()));
        vars.insert(
            "subscriberEmailNotificationFooterText".to_owned(),
            Value::String(footer.to_owned()),
        );
    }
    if let Some(unsub) = params.unsubscribe_url.filter(|s| !s.trim().is_empty()) {
        vars.insert("unsubscribeUrl".to_owned(), Value::String(unsub.to_owned()));
    }
    vars
}
