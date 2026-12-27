//! Senders of the emails that more than one crate sends: a private user's invitation, and what a
//! status page's subscriber is asked and told about their subscription. The invitation to a
//! project is [`crate::team_invitation_email`]'s.

use ou_i18n::{ServerTranslator, DEFAULT_LANGUAGE};
use serde_json::{Map, Value};

use crate::email_address::to_email;
use crate::email_service::{EmailSendError, EmailSendOptions, MailService, OutgoingEmail};
use crate::email_templates::EmailEnvelope;
use crate::subscriber_messages::subscriber_email_footer;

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
    let email = OutgoingEmail {
        to_email: to_email(params.to_email).map_err(EmailSendError::BadData)?,
        envelope: EmailEnvelope {
            subject,
            is_subject_literal: true,
            template_type: Some("PrivateUserInvitation.hbs".to_owned()),
            vars,
            ..EmailEnvelope::default()
        },
        ..OutgoingEmail::default()
    };
    mail.send(&email, options).await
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
    let translator = ServerTranslator::for_reader(params.language);
    let footer = subscriber_email_footer(params.footer_text, &translator);
    vars.insert("footerText".to_owned(), Value::String(footer.clone()));
    vars.insert(
        "subscriberEmailNotificationFooterText".to_owned(),
        Value::String(footer),
    );
    if let Some(unsub) = params.unsubscribe_url.filter(|s| !s.trim().is_empty()) {
        vars.insert("unsubscribeUrl".to_owned(), Value::String(unsub.to_owned()));
    }
    vars
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::email_templates::render_email_template;

    #[test]
    fn subscription_lifecycle_emails_render_localized_default_and_custom_footers(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let base = StatusPageSubscriptionEmail {
            to_email: "reader@example.com",
            status_page_name: "Acme Status",
            status_page_url: "https://status.acme.test",
            action_url: "https://status.acme.test/action",
            logo_url: None,
            footer_text: None,
            unsubscribe_url: Some("https://status.acme.test/unsubscribe/1"),
            language: Some("en"),
            is_public_status_page: true,
        };
        let expected_en = "This is an automated email sent to you because you are subscribed to this Status Page.";
        let expected_de = "Dies ist eine automatische E-Mail, die an Sie gesendet wurde, weil Sie diese Statusseite abonniert haben.";
        let templates = [
            ("ConfirmStatusPageSubscription.hbs", "confirmationUrl"),
            ("SubscribedToStatusPage.hbs", ""),
            (
                "ManageExistingStatusPageSubscriberSubscription.hbs",
                "manageSubscriptionUrl",
            ),
        ];

        for (template, action_key) in templates {
            // Default English footer
            let mut en_vars = status_page_vars(&base);
            if !action_key.is_empty() {
                en_vars.insert(
                    action_key.to_owned(),
                    Value::String(base.action_url.to_owned()),
                );
            }
            let en_html = render_email_template(template, &Value::Object(en_vars))?;
            assert!(en_html.contains(expected_en), "{template}: {en_html}");

            // Default German footer
            let de_params = StatusPageSubscriptionEmail {
                language: Some("de"),
                ..base
            };
            let mut de_vars = status_page_vars(&de_params);
            de_vars.insert("emailLanguage".to_owned(), Value::String("de".to_owned()));
            if !action_key.is_empty() {
                de_vars.insert(
                    action_key.to_owned(),
                    Value::String(base.action_url.to_owned()),
                );
            }
            let de_html = render_email_template(template, &Value::Object(de_vars))?;
            assert!(de_html.contains(expected_de), "{template}: {de_html}");

            // Custom footer text rendered verbatim with HTML escaping and links preserved
            let custom_params = StatusPageSubscriptionEmail {
                footer_text: Some(
                    "Acme & Co. <Support>\n<a href=\"https://acme.test/help\">Help</a>",
                ),
                language: Some("de"),
                ..base
            };
            let mut custom_vars = status_page_vars(&custom_params);
            if !action_key.is_empty() {
                custom_vars.insert(
                    action_key.to_owned(),
                    Value::String(base.action_url.to_owned()),
                );
            }
            let custom_html = render_email_template(template, &Value::Object(custom_vars))?;
            assert!(
                custom_html.contains(
                    "Acme &amp; Co. &lt;Support&gt;<br/><a href=\"https://acme.test/help\">Help</a>"
                ),
                "{template}: {custom_html}"
            );
            assert!(!custom_html.contains(expected_de), "{template}");
        }
        Ok(())
    }
}
