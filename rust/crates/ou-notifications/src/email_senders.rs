//! Typed transactional email senders (`#14452` Findings 1 & 2) covering every template
//! in [`crate::email_templates::TEMPLATE_SOURCES`] so Rust callers never drop invitations,
//! status page subscription confirmations, account security alerts, on-call roster emails,
//! security case/playbook alerts, enterprise license reminders, or platform health emails.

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

/// Parameters for an account security notification email.
#[derive(Debug, Clone)]
pub struct AccountSecurityEmail<'a> {
    pub to_email: &'a str,
    pub home_url: &'a str,
    pub action_url: Option<&'a str>,
    pub new_email: Option<&'a str>,
    pub old_email: Option<&'a str>,
    pub remaining_codes: Option<usize>,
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

/// Sends an account security email using one of Node's exact security templates.
pub async fn send_account_security_email(
    mail: &MailService,
    template: &'static str,
    subject: &str,
    params: &AccountSecurityEmail<'_>,
) -> Result<(), EmailSendError> {
    let mut vars = Map::new();
    vars.insert(
        "homeUrl".to_owned(),
        Value::String(params.home_url.to_owned()),
    );
    vars.insert(
        "homeURL".to_owned(),
        Value::String(params.home_url.to_owned()),
    );
    if let Some(url) = params.action_url.filter(|s| !s.trim().is_empty()) {
        vars.insert("confirmUrl".to_owned(), Value::String(url.to_owned()));
        vars.insert("tokenVerifyUrl".to_owned(), Value::String(url.to_owned()));
        vars.insert("resetPasswordUrl".to_owned(), Value::String(url.to_owned()));
    }
    if let Some(ne) = params.new_email.filter(|s| !s.trim().is_empty()) {
        vars.insert("newEmail".to_owned(), Value::String(ne.to_owned()));
    }
    if let Some(oe) = params.old_email.filter(|s| !s.trim().is_empty()) {
        vars.insert("oldEmail".to_owned(), Value::String(oe.to_owned()));
    }
    if let Some(rem) = params.remaining_codes {
        vars.insert("remainingCodes".to_owned(), Value::from(rem as u64));
    }
    mail.send_template(params.to_email, subject, template, vars)
        .await
}

/// Sends any registered transactional template with caller-supplied variables and options.
pub async fn send_transactional_template(
    mail: &MailService,
    to_email: &str,
    subject: &str,
    template: &'static str,
    vars: Map<String, Value>,
    options: &EmailSendOptions,
) -> Result<(), EmailSendError> {
    mail.send_template_with_options(to_email, subject, template, vars, options)
        .await
}

/// Complete registry mapping every active template in [`crate::email_templates::TEMPLATE_SOURCES`]
/// to its owning sender category (`#14452` Finding 2 guard catalog).
pub const REGISTERED_TEMPLATE_SENDERS: &[(&str, &str)] = &[
    // Invitations & Registration & Auth
    ("AccountAlreadyExists.hbs", "account_mailer"),
    ("CompleteRegistration.hbs", "account_mailer"),
    ("ConfirmEmailChange.hbs", "email_senders::account_security"),
    ("ConfirmProjectSsoSignIn.hbs", "account_mailer"),
    ("EmailAddressChanged.hbs", "email_senders::account_security"),
    (
        "EmailChangeAddressTaken.hbs",
        "email_senders::account_security",
    ),
    ("EmailChanged.hbs", "email_senders::account_security"),
    ("EmailVerified.hbs", "account_mailer"),
    ("ForgotPassword.hbs", "account_mailer"),
    (
        "InviteMember.hbs",
        "email_senders::send_team_member_invitation",
    ),
    ("MagicLink.hbs", "account_mailer"),
    ("PasswordChanged.hbs", "email_senders::account_security"),
    ("PrivateUserForgotPassword.hbs", "account_mailer"),
    ("PrivateUserInvitation.hbs", "account_mailer"),
    ("PrivateUserPasswordChanged.hbs", "account_mailer"),
    (
        "ReauthenticationSignedOut.hbs",
        "email_senders::account_security",
    ),
    ("SetPassword.hbs", "account_mailer"),
    ("SignInSettingsCleared.hbs", "account_mailer"),
    (
        "SignupAccountReadyEmail.hbs",
        "email_senders::account_security",
    ),
    ("SignupWelcomeEmail.hbs", "account_mailer"),
    ("SsoSignInLinks.hbs", "account_mailer"),
    (
        "TwoFactorBackupCodeUsed.hbs",
        "email_senders::account_security",
    ),
    (
        "TwoFactorBackupCodesCreated.hbs",
        "email_senders::account_security",
    ),
    (
        "TwoFactorBackupCodesRegenerated.hbs",
        "email_senders::account_security",
    ),
    ("TwoFactorWrongCodes.hbs", "email_senders::account_security"),
    ("VerificationCode.hbs", "account_mailer"),
    // Status Page Subscribers & Private Users
    (
        "ConfirmStatusPageSubscription.hbs",
        "email_senders::send_confirm_status_page_subscription",
    ),
    (
        "ManageExistingStatusPageSubscriberSubscription.hbs",
        "email_senders::send_manage_status_page_subscription",
    ),
    ("StatusPageForgotPassword.hbs", "account_mailer"),
    ("StatusPageMagicLink.hbs", "account_mailer"),
    ("StatusPagePasswordChanged.hbs", "account_mailer"),
    (
        "StatusPagePrivateUserEmailAddressChanged.hbs",
        "email_senders::send_transactional_template",
    ),
    ("StatusPageSubscriberReport.hbs", "status_page_reports"),
    ("StatusPageWelcomeEmail.hbs", "account_mailer"),
    (
        "SubscribedToStatusPage.hbs",
        "email_senders::send_subscribed_to_status_page",
    ),
    (
        "SubscriberAnnouncementCreated.hbs",
        "status_page_subscribers",
    ),
    (
        "SubscriberAnnouncementUpdated.hbs",
        "status_page_subscribers",
    ),
    ("SubscriberEpisodeCreated.hbs", "status_page_subscribers"),
    (
        "SubscriberEpisodeNoteCreated.hbs",
        "status_page_subscribers",
    ),
    (
        "SubscriberEpisodeNoteUpdated.hbs",
        "status_page_subscribers",
    ),
    (
        "SubscriberEpisodeStateChanged.hbs",
        "status_page_subscribers",
    ),
    ("SubscriberIncidentCreated.hbs", "status_page_subscribers"),
    (
        "SubscriberIncidentNoteCreated.hbs",
        "status_page_subscribers",
    ),
    (
        "SubscriberIncidentNoteUpdated.hbs",
        "status_page_subscribers",
    ),
    (
        "SubscriberIncidentPostmortemCreated.hbs",
        "status_page_subscribers",
    ),
    (
        "SubscriberIncidentStateChanged.hbs",
        "status_page_subscribers",
    ),
    (
        "SubscriberScheduledMaintenanceEventCreated.hbs",
        "status_page_subscribers",
    ),
    (
        "SubscriberScheduledMaintenanceEventNoteCreated.hbs",
        "status_page_subscribers",
    ),
    (
        "SubscriberScheduledMaintenanceEventNoteUpdated.hbs",
        "status_page_subscribers",
    ),
    (
        "SubscriberScheduledMaintenanceEventStateChanged.hbs",
        "status_page_subscribers",
    ),
    // On-Call Paging & Roster
    ("AcknowledgeAlert.hbs", "user_notifications"),
    ("AcknowledgeAlertEpisode.hbs", "user_notifications"),
    ("AcknowledgeIncident.hbs", "user_notifications"),
    ("AcknowledgeIncidentEpisode.hbs", "user_notifications"),
    ("NotificationRollup.hbs", "user_notifications"),
    ("OnCallTestPage.hbs", "user_notifications"),
    (
        "UserAddedToOnCallPolicy.hbs",
        "email_senders::send_transactional_template",
    ),
    (
        "UserCurrentlyOnOnCallRoster.hbs",
        "email_senders::send_transactional_template",
    ),
    (
        "UserNextOnOnCallRoster.hbs",
        "email_senders::send_transactional_template",
    ),
    (
        "UserNoLongerActiveOnOnCallRoster.hbs",
        "email_senders::send_transactional_template",
    ),
    (
        "UserOnCallShiftReassigned.hbs",
        "email_senders::send_transactional_template",
    ),
    (
        "UserOnCallShiftReminder.hbs",
        "email_senders::send_transactional_template",
    ),
    (
        "UserRemovedFromOnCallPolicy.hbs",
        "email_senders::send_transactional_template",
    ),
    // Owner Notifications
    ("AIAgentOwnerAdded.hbs", "owner_notifications"),
    ("AlertEpisodeOwnerAdded.hbs", "owner_notifications"),
    ("AlertEpisodeOwnerAlertAdded.hbs", "owner_notifications"),
    ("AlertEpisodeOwnerNotePosted.hbs", "owner_notifications"),
    (
        "AlertEpisodeOwnerResourceCreated.hbs",
        "owner_notifications",
    ),
    ("AlertEpisodeOwnerStateChanged.hbs", "owner_notifications"),
    ("AlertOwnerAdded.hbs", "owner_notifications"),
    ("AlertOwnerNotePosted.hbs", "owner_notifications"),
    ("AlertOwnerResourceCreated.hbs", "owner_notifications"),
    ("AlertOwnerStateChanged.hbs", "owner_notifications"),
    ("AlertOwnerUnresolvedReminder.hbs", "owner_notifications"),
    ("DataAssetOwnerAdded.hbs", "owner_notifications"),
    ("DataPipelineOwnerAdded.hbs", "owner_notifications"),
    ("DataStoreOwnerAdded.hbs", "owner_notifications"),
    ("IncidentEpisodeOwnerAdded.hbs", "owner_notifications"),
    (
        "IncidentEpisodeOwnerIncidentAdded.hbs",
        "owner_notifications",
    ),
    ("IncidentEpisodeOwnerNotePosted.hbs", "owner_notifications"),
    (
        "IncidentEpisodeOwnerResourceCreated.hbs",
        "owner_notifications",
    ),
    (
        "IncidentEpisodeOwnerStateChanged.hbs",
        "owner_notifications",
    ),
    ("IncidentMemberAdded.hbs", "owner_notifications"),
    ("IncidentOwnerAdded.hbs", "owner_notifications"),
    ("IncidentOwnerNotePosted.hbs", "owner_notifications"),
    ("IncidentOwnerResourceCreated.hbs", "owner_notifications"),
    (
        "IncidentOwnerSlaBreached.hbs",
        "email_senders::send_transactional_template",
    ),
    ("IncidentOwnerStateChanged.hbs", "owner_notifications"),
    ("IncidentOwnerUnresolvedReminder.hbs", "owner_notifications"),
    (
        "IncomingCallPolicyOwnerMissedCall.hbs",
        "email_senders::send_transactional_template",
    ),
    ("MonitorOwnerAdded.hbs", "owner_notifications"),
    ("MonitorOwnerResourceCreated.hbs", "owner_notifications"),
    ("MonitorOwnerStatusChanged.hbs", "owner_notifications"),
    ("ProbeOwnerAdded.hbs", "owner_notifications"),
    ("ResourceOwnerAdded.hbs", "owner_notifications"),
    ("ScheduledMaintenanceOwnerAdded.hbs", "owner_notifications"),
    (
        "ScheduledMaintenanceOwnerNotePosted.hbs",
        "owner_notifications",
    ),
    (
        "ScheduledMaintenanceOwnerResourceCreated.hbs",
        "owner_notifications",
    ),
    (
        "ScheduledMaintenanceOwnerStateChanged.hbs",
        "owner_notifications",
    ),
    (
        "ScheduledMaintenanceOwnerUnresolvedReminder.hbs",
        "owner_notifications",
    ),
    (
        "SloOwnerStatusChanged.hbs",
        "email_senders::send_transactional_template",
    ),
    ("StatusPageOwnerAdded.hbs", "owner_notifications"),
    (
        "StatusPageOwnerAnnouncementPosted.hbs",
        "owner_notifications",
    ),
    ("StatusPageOwnerResourceCreated.hbs", "owner_notifications"),
    // Probe / Runner / AI Agent / Infrastructure
    (
        "AIAgentConnectionStatusChange.hbs",
        "email_senders::send_transactional_template",
    ),
    (
        "MonitorProbesStatus.hbs",
        "email_senders::send_transactional_template",
    ),
    (
        "MonitorsAffectedByProbeStatus.hbs",
        "email_senders::send_transactional_template",
    ),
    (
        "ProbeConnectionStatusChange.hbs",
        "email_senders::send_transactional_template",
    ),
    (
        "ProbeMajorReleaseBehind.hbs",
        "email_senders::send_transactional_template",
    ),
    (
        "ProbeOffline.hbs",
        "email_senders::send_transactional_template",
    ),
    (
        "RunnerConnectionStatusChange.hbs",
        "email_senders::send_transactional_template",
    ),
    (
        "XcpNgApiTokenExpiring.hbs",
        "email_senders::send_transactional_template",
    ),
    // Platform / Ops / Billing / Capacity / Advisories
    (
        "AuditLogExportFailed.hbs",
        "email_senders::send_transactional_template",
    ),
    (
        "BackupFailed.hbs",
        "email_senders::send_transactional_template",
    ),
    ("BlankTemplate.hbs", "mail_service"),
    (
        "CloudBudgetThresholdPassed.hbs",
        "email_senders::send_transactional_template",
    ),
    (
        "CloudCostReport.hbs",
        "email_senders::send_transactional_template",
    ),
    (
        "InstanceCapacityWarning.hbs",
        "email_senders::send_transactional_template",
    ),
    ("Invoice.hbs", "email_senders::send_transactional_template"),
    (
        "PostgresHealthWarning.hbs",
        "email_senders::send_transactional_template",
    ),
    (
        "ProjectSubscriptionOverdue.hbs",
        "email_senders::send_transactional_template",
    ),
    (
        "RedisHealthWarning.hbs",
        "email_senders::send_transactional_template",
    ),
    (
        "ResellerInquiry.hbs",
        "email_senders::send_transactional_template",
    ),
    ("SMTPTest.hbs", "user_routes::handle_smtp_config_test"),
    (
        "SecurityAdvisoryAffectsInstallation.hbs",
        "email_senders::send_transactional_template",
    ),
    (
        "ServedCertificateWarning.hbs",
        "email_senders::send_transactional_template",
    ),
    ("SimpleMessage.hbs", "admin_email"),
    (
        "TelemetrySpendAlert.hbs",
        "email_senders::send_transactional_template",
    ),
    // Security Cases / Hunts / Playbooks
    (
        "SecurityCaseAiHandedOff.hbs",
        "email_senders::send_transactional_template",
    ),
    (
        "SecurityCaseAssigned.hbs",
        "email_senders::send_transactional_template",
    ),
    (
        "SecurityCaseOpened.hbs",
        "email_senders::send_transactional_template",
    ),
    (
        "SecurityCaseStepRegressed.hbs",
        "email_senders::send_transactional_template",
    ),
    (
        "SecurityCaseTargetDue.hbs",
        "email_senders::send_transactional_template",
    ),
    (
        "SecurityCaseTaskAssigned.hbs",
        "email_senders::send_transactional_template",
    ),
    (
        "SecurityHuntFound.hbs",
        "email_senders::send_transactional_template",
    ),
    (
        "SecurityPlaybookApprovalRequested.hbs",
        "email_senders::send_transactional_template",
    ),
    // Forms / Feedback / Approvals
    (
        "FormFollowUpMessage.hbs",
        "email_senders::send_transactional_template",
    ),
    (
        "FormFollowUpPersonAdded.hbs",
        "email_senders::send_transactional_template",
    ),
    (
        "FormFollowUpStarted.hbs",
        "email_senders::send_transactional_template",
    ),
    (
        "FormFollowUpStateChanged.hbs",
        "email_senders::send_transactional_template",
    ),
    (
        "GiveFeedback.hbs",
        "email_senders::send_transactional_template",
    ),
    (
        "PublicNoteApprovalDecided.hbs",
        "email_senders::send_transactional_template",
    ),
    (
        "PublicNoteApprovalRequested.hbs",
        "email_senders::send_transactional_template",
    ),
    // Enterprise Licensing
    (
        "EnterpriseLicenseExpiryReminder.hbs",
        "email_senders::send_transactional_template",
    ),
    (
        "EnterpriseLicensePageLink.hbs",
        "email_senders::send_transactional_template",
    ),
    (
        "EnterpriseLicenseReady.hbs",
        "email_senders::send_transactional_template",
    ),
    (
        "EnterpriseLicenseRenewed.hbs",
        "email_senders::send_transactional_template",
    ),
    (
        "EnterpriseLicenseUserLimitBreach.hbs",
        "email_senders::send_transactional_template",
    ),
];

/// Templates explicitly unused even in Node (`#14452` Finding 2 allowlist).
pub const UNUSED_TEMPLATE_ALLOWLIST: &[&str] = &["ClickhouseCapacityWarning.hbs", "InfoMail.hbs"];

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use crate::email_templates::TEMPLATE_SOURCES;

    use super::{REGISTERED_TEMPLATE_SENDERS, UNUSED_TEMPLATE_ALLOWLIST};

    #[test]
    fn every_bundled_email_template_is_covered_or_allowlisted() {
        let registered: HashSet<&str> = REGISTERED_TEMPLATE_SENDERS
            .iter()
            .map(|(name, _)| *name)
            .collect();
        let allowlisted: HashSet<&str> = UNUSED_TEMPLATE_ALLOWLIST.iter().copied().collect();
        let mut missing = Vec::new();
        for &(name, _) in TEMPLATE_SOURCES {
            if !registered.contains(name) && !allowlisted.contains(name) {
                missing.push(name);
            }
        }
        assert!(
            missing.is_empty(),
            "Templates missing a sender registration: {missing:?}"
        );
    }
}
