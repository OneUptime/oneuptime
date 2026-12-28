//! What a server of an older release hands to this one to send.
//!
//! While an installation is updated, servers of a release before 18.8.0, which run on Node.js,
//! still work beside this one. One that does not serve the notification API itself posts each
//! SMS, call, WhatsApp message, Telegram message and webhook to the app, and by then that is this
//! server: a page among them reaches nobody otherwise. They go out as this server's own messages
//! do. This server posts to none of these routes.

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::rejection::JsonRejection;
use axum::extract::State;
use axum::routing::post;
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use ou_i18n::{to_reader_language, DEFAULT_LANGUAGE};
use ou_notifications::another_try::{AnotherTry, NotSent};
use ou_notifications::messaging_push::WebhookCertificateCheck;
use ou_notifications::voice_sms::{CallSentence, CallWords, TwimlStep};
use ou_notifications::whatsapp_templates::{
    build_whatsapp_template_from_map, find_whatsapp_template_by_name,
};
use ou_workers::user_notifications::{ChannelDeliveryOutcome, NotificationAbout};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use super::delivery::page_action_links;
use super::page_call::AnsweredBy;
use super::LiveNotificationDispatcher;
use crate::page_words::call::PageCall;
use crate::state::DomainError;

/// Why a WhatsApp message without a template that Meta approved is not sent, in the words of the
/// older release.
const NO_TEMPLATE: &str = "The WhatsApp message was not sent because a template key is required: Meta delivers a business-initiated WhatsApp message only from an approved message template. Send it with an approved template's key.";

/// The routes that older servers post to. Whoever serves them has to check the key that the
/// servers of an installation share.
pub fn router(dispatcher: Arc<LiveNotificationDispatcher>) -> Router {
    Router::new()
        .route("/api/notification/sms/send", post(send_sms))
        .route("/api/notification/call/make-call", post(make_call))
        .route("/api/notification/whatsapp/send", post(send_whatsapp))
        .route("/api/notification/telegram/send", post(send_telegram))
        .route("/api/notification/webhook/send", post(send_webhook))
        .with_state(dispatcher)
}

type Posted<T> = Result<Json<T>, JsonRejection>;
type Answer = Result<Json<Value>, DomainError>;

fn read<T>(posted: Posted<T>) -> Result<T, DomainError> {
    let Json(message) = posted.map_err(|refused| DomainError::BadData(refused.body_text()))?;
    Ok(message)
}

/// What the older server is told: why a message was not sent, too. It posts one again that was
/// answered with 503, and no other, since every other may have been sent.
fn answer(out: ChannelDeliveryOutcome) -> Answer {
    match out.result() {
        Ok(_) => Ok(Json(json!({}))),
        Err(NotSent { why, another_try }) => Err(match another_try {
            AnotherTry::Never => DomainError::BadData(why),
            AnotherTry::Soon => DomainError::ServiceUnavailable(why),
            AnotherTry::Seldom => DomainError::QueryTimeout(why),
        }),
    }
}

/// What a message is about.
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct About {
    project_id: Option<Uuid>,
    user_id: Option<Uuid>,
    incident_id: Option<Uuid>,
    alert_id: Option<Uuid>,
    alert_episode_id: Option<Uuid>,
    monitor_id: Option<Uuid>,
    scheduled_maintenance_id: Option<Uuid>,
    status_page_id: Option<Uuid>,
    status_page_announcement_id: Option<Uuid>,
    team_id: Option<Uuid>,
    on_call_policy_id: Option<Uuid>,
    on_call_policy_escalation_rule_id: Option<Uuid>,
    on_call_schedule_id: Option<Uuid>,
    /// The notification of the page that the message is.
    user_on_call_log_timeline_id: Option<Uuid>,
    /// Whether it holds a secret, which no log keeps.
    is_sensitive: bool,
}

#[derive(Deserialize)]
struct Sms {
    to: String,
    message: String,
    #[serde(flatten)]
    about: About,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TelegramMessage {
    to: String,
    body: String,
    parse_mode: Option<String>,
    #[serde(flatten)]
    about: About,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WhatsAppMessage {
    to: String,
    template_key: Option<String>,
    #[serde(default)]
    template_variables: HashMap<String, String>,
    #[serde(flatten)]
    about: About,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Webhook {
    url: String,
    event_type: Option<String>,
    payload: Value,
    secret: Option<String>,
    #[serde(default)]
    certificates: Certificates,
    #[serde(flatten)]
    about: About,
}

/// How the certificate of a webhook's receiver is checked.
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Certificates {
    allow_self_signed_certificates: bool,
    ca_certificate: Option<String>,
}

impl Certificates {
    fn check(self) -> WebhookCertificateCheck {
        let is_given = |pem: &String| !pem.trim().is_empty();
        match self.ca_certificate.filter(is_given) {
            _ if self.allow_self_signed_certificates => WebhookCertificateCheck::Skipped,
            Some(pem) => WebhookCertificateCheck::ByCaCertificate(pem),
            None => WebhookCertificateCheck::AsEveryRequest,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Call {
    call_request: CallRequest,
    #[serde(flatten)]
    about: About,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CallRequest {
    to: Phone,
    /// In English.
    data: Vec<Part>,
    /// The same in the language of the person it calls, when that is another.
    in_language: Option<InLanguage>,
}

#[derive(Deserialize)]
struct Phone {
    value: String,
}

#[derive(Deserialize)]
struct InLanguage {
    language: String,
    data: Vec<Part>,
}

/// What a call says, piece by piece.
#[derive(Deserialize)]
#[serde(untagged)]
enum Part {
    Asks(Question),
    Says(Sentence),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Sentence {
    say_message: String,
    record_number: Option<String>,
    code: Option<String>,
    #[serde(default)]
    after_prompt: bool,
    #[serde(default)]
    repeated: bool,
}

/// The question that a key answers, at the end of a page's call.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Question {
    intro_message: String,
    no_input_message: String,
    on_input_call_request: Answers,
}

/// What is said to a key. What 2 did, which escalates the page, is known only once it is pressed.
#[derive(Deserialize)]
struct Answers {
    #[serde(rename = "1")]
    acknowledged: Said,
    default: Said,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Said {
    say_message: String,
}

/// The call that `parts` make, in `voice`: in one text, and step by step. Only a page can be
/// answered by a key.
fn call_of(
    parts: &[Part],
    voice: Option<&str>,
    page: Option<&AnsweredBy<'_>>,
) -> (String, Vec<TwimlStep>) {
    let mut said = Vec::new();
    let mut question = None;
    for part in parts {
        match part {
            Part::Says(sentence) => said.push(sentence),
            Part::Asks(asked) => question = Some(asked),
        }
    }
    let sentences = said.iter().map(|sentence| CallSentence {
        text: sentence.say_message.clone(),
        record_number: sentence.record_number.clone(),
        is_after_question: sentence.after_prompt,
        is_repeated: sentence.repeated,
    });
    let sentences = sentences.collect::<Vec<_>>();
    if let Some((question, page)) = question.zip(page) {
        let answers = &question.on_input_call_request;
        let call = PageCall {
            sentences,
            question: question.intro_message.clone(),
            no_key: question.no_input_message.clone(),
            wrong_key: answers.default.say_message.clone(),
            answered: answers.acknowledged.say_message.clone(),
            resolved: None,
        };
        return page.a_key_on(call, voice);
    }
    let steps = said.into_iter().map(|sentence| TwimlStep::SaySpoken {
        message: sentence.say_message.clone(),
        record_number: sentence.record_number.clone(),
        code: sentence.code.clone(),
    });
    let steps = steps.chain([TwimlStep::Hangup]).collect();
    (CallSentence::in_one_text(&sentences), steps)
}

type Server = State<Arc<LiveNotificationDispatcher>>;

async fn send_sms(State(server): Server, posted: Posted<Sms>) -> Answer {
    let Sms { to, message, about } = read(posted)?;
    let about = server.about_posted(about, Utc::now()).await?;
    let out = server.build_channel_dispatcher();
    answer(out.send_sms(&to, &message, &about).await)
}

async fn send_telegram(State(server): Server, posted: Posted<TelegramMessage>) -> Answer {
    let message = read(posted)?;
    let about = server.about_posted(message.about, Utc::now()).await?;
    let (to, text) = (&message.to, &message.body);
    let out = server.build_channel_dispatcher();
    let sent = out.send_telegram(to, text, message.parse_mode.as_deref(), &about);
    answer(sent.await)
}

async fn send_whatsapp(State(server): Server, posted: Posted<WhatsAppMessage>) -> Answer {
    let message = read(posted)?;
    let key = message.template_key.as_deref();
    let template = key
        .and_then(find_whatsapp_template_by_name)
        .ok_or_else(|| DomainError::BadData(NO_TEMPLATE.to_owned()))?;
    let words = build_whatsapp_template_from_map(template.id, message.template_variables);
    let about = server.about_posted(message.about, Utc::now()).await?;
    let out = server.build_channel_dispatcher();
    let sent = out.send_whatsapp(
        &message.to,
        &words.template_key,
        &words.language_code,
        &words.body_template,
        &words.ordered_param_names,
        &words.variables,
        &words.preview_text,
        &about,
    );
    answer(sent.await)
}

async fn send_webhook(State(server): Server, posted: Posted<Webhook>) -> Answer {
    let webhook = read(posted)?;
    let about = server.about_posted(webhook.about, Utc::now()).await?;
    let out = server.build_channel_dispatcher();
    let sent = out
        .send_webhook_checked(
            &webhook.url,
            webhook.secret.as_deref(),
            webhook.event_type.as_deref(),
            &webhook.payload,
            &webhook.certificates.check(),
            &about,
        )
        .await;
    answer(sent)
}

async fn make_call(State(server): Server, posted: Posted<Call>) -> Answer {
    let Call {
        call_request:
            CallRequest {
                to,
                data,
                in_language,
            },
        about,
    } = read(posted)?;
    let now = Utc::now();
    let about = server.about_posted(about, now).await?;
    let signing_key = server.signing_key().await.map_err(not_now)?;
    let notification = about
        .user_on_call_log_timeline_id
        .map(|page| page.to_string());
    let page = notification.as_deref().map(|notification| AnsweredBy {
        base_url: &server.public_base_url,
        notification,
        signing_key: &signing_key,
        now,
    });
    let theirs = in_language
        .as_ref()
        .map(|words| (to_reader_language(Some(&words.language)), &words.data));
    let words = CallWords {
        language: theirs.map_or(DEFAULT_LANGUAGE, |(language, _)| language),
        write: &|translator, speaker| {
            let parts = theirs.filter(|(language, _)| *language == translator.language());
            let parts = parts.map_or(&data, |(_, parts)| parts);
            call_of(parts, speaker.voice, page.as_ref())
        },
    };
    let out = server.build_channel_dispatcher();
    let made = out.make_call_in_their_language(&to.value, &words, &about);
    answer(made.await)
}

/// Why a message waits for the older server's next try: something of this server's own could not
/// be read.
fn not_now(error: sqlx::Error) -> DomainError {
    DomainError::ServiceUnavailable(format!(
        "OneUptime could not read what it needs to send this message: {error}"
    ))
}

impl LiveNotificationDispatcher {
    /// What a posted message is about, as this server says it of its own.
    async fn about_posted(
        &self,
        about: About,
        now: DateTime<Utc>,
    ) -> Result<NotificationAbout, DomainError> {
        // What is sent about a status page to nobody of the project is sent to a subscriber.
        let subscribed_to = about.status_page_id.filter(|_| about.user_id.is_none());
        let project_call_sms_config_id = match subscribed_to {
            Some(page) => self.sms_account_of(page).await.map_err(not_now)?,
            None => None,
        };
        let page_links = match about.user_on_call_log_timeline_id {
            Some(page) => {
                let key = self.signing_key().await.map_err(not_now)?;
                let page = page.to_string();
                Some(page_action_links(&key, &self.public_base_url, &page, now))
            }
            None => None,
        };
        Ok(NotificationAbout {
            project_id: about.project_id,
            user_id: about.user_id,
            incident_id: about.incident_id,
            alert_id: about.alert_id,
            alert_episode_id: about.alert_episode_id,
            monitor_id: about.monitor_id,
            scheduled_maintenance_id: about.scheduled_maintenance_id,
            status_page_id: about.status_page_id,
            status_page_announcement_id: about.status_page_announcement_id,
            team_id: about.team_id,
            on_call_duty_policy_id: about.on_call_policy_id,
            on_call_duty_policy_escalation_rule_id: about.on_call_policy_escalation_rule_id,
            on_call_duty_policy_schedule_id: about.on_call_schedule_id,
            user_on_call_log_timeline_id: about.user_on_call_log_timeline_id,
            project_call_sms_config_id,
            is_to_status_page_subscriber: subscribed_to.is_some(),
            is_sensitive: about.is_sensitive,
            page_links,
            ..NotificationAbout::default()
        })
    }

    /// The account of its project that a status page texts its subscribers through, when it has
    /// one of its own.
    async fn sms_account_of(&self, status_page: Uuid) -> Result<Option<Uuid>, sqlx::Error> {
        sqlx::query_scalar(
            r#"SELECT account."_id" FROM "StatusPage" page
               JOIN "ProjectCallSMSConfig" account
                 ON account."_id" = page."callSmsConfigId" AND account."deletedAt" IS NULL
               WHERE page."_id" = $1"#,
        )
        .bind(status_page)
        .fetch_optional(&self.pool)
        .await
    }
}
