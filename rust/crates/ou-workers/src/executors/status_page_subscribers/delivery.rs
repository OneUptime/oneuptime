//! Telling the subscribers of each status page of an event: who they are, and a message to each
//! on the channel they gave.

use super::delivery_record::{Channel, DeliveryRecord, Outcome, PageDelivery, PassedOver, Stopped};
use super::event_on_page::EventOnPage;
use super::field_pictures::FieldPictures;
use super::own_email::{own_email, subject};
use super::own_texts::{own_chat, own_sms};
use super::pages::{PageMailServer, PageSend, PageTemplate, PreparedPage, PreparedSend};
use super::webhook_body::webhook_body;
use super::*;
use crate::execution::JobDeadline;
use crate::executors::support::ExecutorDeps;
use crate::subscriber_webhook::post_to_subscriber_webhook;
use crate::user_notifications::{ChannelDispatcher, NotificationAbout};
use futures::stream::{self, StreamExt};
use ou_crypto::{decrypt_with_rotation, encrypt, ENCRYPTED_VALUE_PREFIX};
use ou_delivery_ledger::{
    DeliveryChannel, DeliveryConfig, DeliveryDestination, DeliveryDispatch, DeliveryProvider,
};
use ou_http_kit::ssrf::SsrfPolicy;
use ou_i18n::ServerTranslator;
use ou_notifications::custom_channel::webhook_ssrf_policy;
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::slack::{markdown_to_webhook_text, SlackClient};
use ou_notifications::subscriber_messages::TemplateValues;
use ou_notifications::teams::{MicrosoftTeamsClient, MicrosoftTeamsCloud};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::future::Future;
use std::time::Instant;
use uuid::Uuid;

/// Decrypts an encrypted `StatusPageSubscriber` column (`subscriberWebhook`,
/// `slackIncomingWebhookUrl`, `microsoftTeamsIncomingWebhookUrl`, or
/// `unsubscribeToken`), handling Rust `enc:v1:` ciphertext, legacy Node
/// ciphertext (with key rotation), and legacy plaintext values (`#14445`).
pub(super) fn decrypt_subscriber_secret(
    raw: Option<String>,
    encryption_secret: &str,
    previous_encryption_secret: Option<&str>,
    is_plain: impl Fn(&str) -> bool,
) -> Option<String> {
    let trimmed = raw?.trim().to_string();
    if trimmed.is_empty() {
        return None;
    }
    if !trimmed.starts_with(ENCRYPTED_VALUE_PREFIX) && is_plain(&trimmed) {
        return Some(trimmed);
    }
    let effective_secret = if encryption_secret.is_empty() {
        "secret"
    } else {
        encryption_secret
    };
    match decrypt_with_rotation(&trimmed, effective_secret, previous_encryption_secret) {
        Ok(plain) => {
            let plain_trimmed = plain.trim().to_string();
            (!plain_trimmed.is_empty()).then_some(plain_trimmed)
        }
        Err(_) if !trimmed.starts_with(ENCRYPTED_VALUE_PREFIX) => Some(trimmed),
        Err(_) => None,
    }
}

pub(super) fn is_plaintext_url(value: &str) -> bool {
    value.starts_with("http://") || value.starts_with("https://")
}

pub(super) async fn query_subscribers_batch(
    deps: &ExecutorDeps,
    page: &LoadedStatusPage,
    after_id: Option<Uuid>,
) -> Result<SubscriberBatch, sqlx::Error> {
    let pool = &deps.pool;
    let encryption_secret = deps.env.encryption_secret_or_default();
    let previous_encryption_secret = deps.env.previous_encryption_secret();
    let private_clause = if page.limit_to_private_users {
        r#"AND "subscriberEmail" IS NOT NULL AND TRIM("subscriberEmail") <> ''
           AND LOWER(TRIM("subscriberEmail")) IN (
               SELECT LOWER(TRIM("email")) FROM "StatusPagePrivateUser"
               WHERE "statusPageId" = $1 AND "deletedAt" IS NULL AND "email" IS NOT NULL
           )"#
    } else {
        ""
    };
    let sql = format!(
        r#"SELECT "_id", "subscriberEmail", "subscriberPhone", "subscriberWebhook",
                  "slackIncomingWebhookUrl", "microsoftTeamsIncomingWebhookUrl",
                  COALESCE("isSubscribedToAllResources", TRUE) AS "allRes",
                  COALESCE("isSubscribedToAllEventTypes", TRUE) AS "allEv",
                  "statusPageEventTypes", "unsubscribeToken",
                  COALESCE("isAddedByTeam", FALSE) AS "addedByTeam",
                  "language"
           FROM "StatusPageSubscriber"
           WHERE "statusPageId" = $1
             AND "deletedAt" IS NULL
             AND COALESCE("isUnsubscribed", FALSE) = FALSE
             AND COALESCE("isSubscriptionConfirmed", TRUE) = TRUE
             AND ($2::uuid IS NULL OR "_id" > $2)
             {private_clause}
           ORDER BY "_id" ASC
           LIMIT $3"#
    );

    let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(page.id)
        .bind(after_id)
        .bind(SUBSCRIBER_BATCH_SIZE)
        .fetch_all(pool)
        .await?;

    let rows_fetched = rows.len();
    let mut last_id: Option<Uuid> = None;
    let mut out = Vec::with_capacity(rows_fetched);
    for row in rows {
        let Ok(sub_id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        last_id = Some(sub_id);
        let email: Option<String> = row
            .try_get::<Option<String>, _>("subscriberEmail")
            .ok()
            .flatten()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        if let Some(ref em) = email {
            if !email_matches_allowed_domains(em, &page.allowed_email_domains) {
                continue;
            }
        }

        let raw_token: Option<String> = row.try_get("unsubscribeToken").ok().flatten();
        let decrypted_token = decrypt_subscriber_secret(
            raw_token,
            &encryption_secret,
            previous_encryption_secret.as_deref(),
            is_valid_hex64,
        );
        let token = match decrypted_token.as_deref() {
            Some(t) if is_valid_hex64(t) => t.to_string(),
            _ => {
                let minted = mint_unsubscribe_token();
                let stored = if encryption_secret.is_empty() {
                    minted.clone()
                } else {
                    encrypt(&minted, &encryption_secret)
                };
                let _ = sqlx::query(
                    r#"UPDATE "StatusPageSubscriber"
                       SET "unsubscribeToken" = $2, "updatedAt" = NOW()
                       WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(sub_id)
                .bind(&stored)
                .execute(pool)
                .await;
                minted
            }
        };

        let event_types: Vec<String> = row
            .try_get::<Option<Value>, _>("statusPageEventTypes")
            .ok()
            .flatten()
            .and_then(|v| v.as_array().cloned())
            .map(|arr| {
                arr.into_iter()
                    .filter_map(|x| x.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();

        let (phone, webhook, slack_webhook, teams_webhook) = if page.limit_to_private_users {
            (None, None, None, None)
        } else {
            let clean = |col: &str| {
                row.try_get::<Option<String>, _>(col)
                    .ok()
                    .flatten()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
            };
            let clean_secret_url = |col: &str| {
                decrypt_subscriber_secret(
                    row.try_get::<Option<String>, _>(col).ok().flatten(),
                    &encryption_secret,
                    previous_encryption_secret.as_deref(),
                    is_plaintext_url,
                )
            };
            (
                clean("subscriberPhone"),
                clean_secret_url("subscriberWebhook"),
                clean_secret_url("slackIncomingWebhookUrl"),
                clean_secret_url("microsoftTeamsIncomingWebhookUrl"),
            )
        };

        out.push(LoadedSubscriber {
            id: sub_id,
            email,
            phone,
            webhook,
            slack_webhook,
            teams_webhook,
            is_subscribed_to_all_resources: row.try_get("allRes").unwrap_or(true),
            is_subscribed_to_all_event_types: row.try_get("allEv").unwrap_or(true),
            event_types,
            unsubscribe_token: token,
            is_added_by_team: row.try_get("addedByTeam").unwrap_or(false),
            language: row
                .try_get::<Option<String>, _>("language")
                .ok()
                .flatten()
                .filter(|s| !s.trim().is_empty()),
        });
    }
    Ok(SubscriberBatch {
        subscribers: out,
        rows_fetched,
        last_id,
    })
}

pub(super) async fn load_subscriber_resource_ids(
    pool: &PgPool,
    page_id: Uuid,
    subscriber_ids: &[Uuid],
) -> Result<HashMap<Uuid, HashSet<Uuid>>, sqlx::Error> {
    if subscriber_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows: Vec<(Uuid, Uuid)> = sqlx::query_as(
        r#"SELECT j."statusPageSubscriberId", j."statusPageResourceId"
           FROM "StatusPageSubscriberStatusPageResource" j
           JOIN "StatusPageResource" r
             ON r."_id" = j."statusPageResourceId"
            AND r."statusPageId" = $1
            AND r."deletedAt" IS NULL
           WHERE j."statusPageSubscriberId" = ANY($2::uuid[])"#,
    )
    .bind(page_id)
    .bind(subscriber_ids)
    .fetch_all(pool)
    .await?;

    let mut map: HashMap<Uuid, HashSet<Uuid>> = HashMap::new();
    for (sub_id, res_id) in rows {
        map.entry(sub_id).or_default().insert(res_id);
    }
    Ok(map)
}

/// What posts to the incoming webhooks of Slack and Microsoft Teams.
#[derive(Debug, Clone)]
pub(super) struct ChatClients {
    pub(super) slack: SlackClient,
    pub(super) teams: MicrosoftTeamsClient,
}

/// Clients that post to the hosts of Slack and of Microsoft Teams alone.
impl Default for ChatClients {
    fn default() -> Self {
        Self {
            slack: SlackClient::new("https://slack.com/api", true),
            teams: MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, true),
        }
    }
}

/// What every message of one notification needs.
struct Sender<'a> {
    deps: &'a ExecutorDeps,
    dispatcher: &'a ChannelDispatcher,
    kind: SubscriberNotificationJobKind,
    payload: &'a EventNotificationPayload,
    affected_status_pages: &'a str,
    deadline: &'a JobDeadline,
    /// No message begins after it, so that the job settles in its own time.
    ends_at: Instant,
    /// How many subscribers are written to at the same time.
    concurrency: usize,
    /// The email addresses and phone numbers that were told, when each of them is told once
    /// across the pages.
    told: Option<Mutex<BTreeSet<(Channel, String)>>>,
    /// Where a webhook that the project's team added may be: what the server's settings open.
    /// One that a visitor added stays on public addresses.
    team_webhook_policy: SsrfPolicy,
    chats: ChatClients,
    pictures: FieldPictures<'a>,
}

/// What one page tells its subscribers.
struct PageMessage<'a> {
    event: EventOnPage<'a>,
    send: &'a PageSend,
    /// What the page's own templates are filled with.
    values: TemplateValues,
    about: NotificationAbout,
}

/// Whom a message is written to.
struct Reader {
    translator: ServerTranslator,
    unsubscribe_url: String,
}

/// What became of the messages to one subscriber.
#[derive(Default)]
struct Told {
    outcomes: Vec<(Channel, Outcome)>,
    /// Of the email.
    subject: Option<String>,
}

/// The custom fields of the incident that went out with its messages.
#[derive(Default)]
struct SentFields {
    /// A message of OneUptime's own went out, which carries those the project included.
    by_own_message: bool,
    /// Those the templates place that were sent, by their keys.
    placed: BTreeSet<String>,
}

/// Sends the notification `kind` about `payload` to the subscribers of its pages, one page after
/// the other. What it did is the answer, whatever failed.
pub(super) async fn deliver_event_to_subscribers(
    deps: &ExecutorDeps,
    dispatcher: &ChannelDispatcher,
    kind: SubscriberNotificationJobKind,
    payload: &EventNotificationPayload,
    prepared: &PreparedSend,
    chats: ChatClients,
    deadline: &JobDeadline,
) -> DeliveryRecord {
    let sender = Sender {
        deps,
        dispatcher,
        kind,
        payload,
        affected_status_pages: &prepared.affected_status_pages,
        deadline,
        ends_at: Instant::now() + SUBSCRIBER_SEND_WINDOW,
        concurrency: deps
            .env
            .get_non_empty("SUBSCRIBER_NOTIFICATION_SEND_CONCURRENCY")
            .and_then(|places| places.parse().ok())
            .filter(|places| *places > 0)
            .unwrap_or(DEFAULT_SEND_CONCURRENCY),
        told: prepared.is_once_per_address.then(Mutex::default),
        team_webhook_policy: webhook_ssrf_policy(&deps.env),
        chats,
        pictures: FieldPictures::of(payload),
    };
    let mut told_before: Vec<String> = payload.already_notified_pages.iter().cloned().collect();
    told_before.sort();
    let mut record = DeliveryRecord {
        told_pages: told_before,
        left_out: prepared.left_out.clone(),
        is_once_per_address: prepared.is_once_per_address,
        goes_on: !payload.already_notified_pages.is_empty(),
        is_project_blocked: prepared.is_project_blocked,
        ..DeliveryRecord::default()
    };
    let mut fields = SentFields::default();
    for PreparedPage { page, send } in &prepared.pages {
        let name = &page.dashboard_name;
        let delivery = match send {
            Err(reason) => PageDelivery::passed_over(name, *reason),
            Ok(_) if sender.is_out_of_time() => {
                PageDelivery::passed_over(name, PassedOver::OutOfTime)
            }
            Ok(send) => {
                let delivery = sender.deliver_to_page(page, send).await;
                fields.note(send, &delivery);
                // A page whose subscribers were all told is not told again by Retry.
                if kind == SubscriberNotificationJobKind::IncidentCreated && !delivery.fell_short()
                {
                    let page_id = page.id.to_string();
                    checkpoint_incident_notified_page(&deps.pool, payload.incident_id, &page_id)
                        .await;
                    record.told_pages.push(page_id);
                }
                delivery
            }
        };
        record.pages.push(delivery);
    }
    record.custom_fields_sent = payload
        .incident_custom_fields
        .sent_markdown(fields.by_own_message, &fields.placed);
    record
}

impl SentFields {
    /// Adds what the messages of one page carried.
    fn note(&mut self, send: &PageSend, delivery: &PageDelivery) {
        let templates = &send.templates;
        for (channel, template) in [
            (Channel::Email, &templates.email),
            (Channel::Sms, &templates.sms),
            (Channel::Slack, &templates.slack),
            (Channel::MicrosoftTeams, &templates.teams),
            (Channel::Webhook, &None),
        ] {
            if !delivery.has_sent(channel) {
                continue;
            }
            match template {
                Some(template) => self.placed.extend(template.placed_fields()),
                // OneUptime's own text message is too short for them.
                None => self.by_own_message |= channel != Channel::Sms,
            }
        }
    }
}

impl Sender<'_> {
    fn is_out_of_time(&self) -> bool {
        self.deadline.has_passed() || Instant::now() >= self.ends_at
    }

    /// Tells the subscribers of `page`. A subscriber who cannot be read ends it there: the
    /// notification says so, and the next page is told.
    async fn deliver_to_page(&self, page: &LoadedStatusPage, send: &PageSend) -> PageDelivery {
        let problem = match &send.mail_server {
            PageMailServer::Unusable(problem) => Some(problem.clone()),
            PageMailServer::Installation | PageMailServer::Own(_) => None,
        };
        let mut delivery = PageDelivery::to(&page.dashboard_name, problem);
        let payload = self.payload;
        let event = EventOnPage::new(self.kind, payload, page, &send.resources);
        let message = PageMessage {
            values: event.template_values(self.affected_status_pages),
            event,
            send,
            about: NotificationAbout {
                project_id: Some(payload.project_id),
                incident_id: payload.incident_id,
                scheduled_maintenance_id: payload.scheduled_maintenance_id,
                status_page_id: Some(page.id),
                status_page_announcement_id: payload.announcement_id,
                project_call_sms_config_id: page.call_sms_config_id,
                // The page's own SMS config or the server's, never the project's default.
                is_to_status_page_subscriber: true,
                ..NotificationAbout::default()
            },
        };
        let mut after = None;
        loop {
            if self.is_out_of_time() {
                delivery.stop(Stopped::OutOfTime);
                break;
            }
            let (subscribers, next) = match self.subscribers_after(page, send, after).await {
                Ok(batch) => batch,
                Err(error) => {
                    tracing::error!(
                        job = self.kind.job_name(),
                        status_page_id = %page.id,
                        %error,
                        "The subscribers of a status page could not be read"
                    );
                    delivery.stop(Stopped::Failed);
                    break;
                }
            };
            let told: Vec<Option<Told>> = stream::iter(subscribers)
                .map(|subscriber| self.tell(&message, subscriber))
                .buffer_unordered(self.concurrency)
                .collect()
                .await;
            for told in told {
                let Some(told) = told else {
                    delivery.stop(Stopped::OutOfTime);
                    continue;
                };
                for (channel, outcome) in told.outcomes {
                    delivery.count(channel, outcome);
                }
                if let Some(subject) = &told.subject {
                    delivery.note_subject(subject);
                }
            }
            if next.is_none() {
                break;
            }
            after = next;
        }
        delivery
    }

    /// The next subscribers of `page` who want to hear of this event, and where to go on. `None`
    /// at the end.
    async fn subscribers_after(
        &self,
        page: &LoadedStatusPage,
        send: &PageSend,
        after: Option<Uuid>,
    ) -> Result<(Vec<LoadedSubscriber>, Option<Uuid>), sqlx::Error> {
        let batch = query_subscribers_batch(self.deps, page, after).await?;
        let is_last = i64::try_from(batch.rows_fetched).unwrap_or(i64::MAX) < SUBSCRIBER_BATCH_SIZE;
        let next = batch.last_id.filter(|_| !is_last);
        let mut subscribers = batch.subscribers;
        // An announcement about no resource is for everyone.
        let is_for_everyone =
            self.kind.subject() == Subject::Announcement && send.resource_ids.is_empty();
        if page.allow_choose_resources && !is_for_everyone {
            let ids: Vec<Uuid> = subscribers.iter().map(|subscriber| subscriber.id).collect();
            let chosen = load_subscriber_resource_ids(&self.deps.pool, page.id, &ids).await?;
            subscribers.retain(|subscriber| {
                subscriber.is_subscribed_to_all_resources
                    || chosen
                        .get(&subscriber.id)
                        .is_some_and(|chosen| !chosen.is_disjoint(&send.resource_ids))
            });
        }
        if page.allow_choose_event_types {
            let event_type = self.kind.meta().status_page_event_type;
            subscribers.retain(|subscriber| {
                subscriber.is_subscribed_to_all_event_types
                    || subscriber.event_types.iter().any(|kind| kind == event_type)
            });
        }
        Ok((subscribers, next))
    }

    /// Writes to one subscriber on every channel they gave. `None` when the time for it is over.
    async fn tell(&self, message: &PageMessage<'_>, subscriber: LoadedSubscriber) -> Option<Told> {
        if self.is_out_of_time() {
            return None;
        }
        let page = message.event.page;
        let language = subscriber.language.as_deref();
        let reader = Reader {
            translator: ServerTranslator::for_reader(language.or(Some(&page.default_language))),
            unsubscribe_url: format!(
                "{}/unsubscribe/{}-{}",
                page.url, subscriber.id, subscriber.unsubscribe_token
            ),
        };
        let mut told = Told::default();
        if let Some(address) = &subscriber.email {
            let (outcome, subject) = self.email(message, &reader, address).await;
            told.outcomes.push((Channel::Email, outcome));
            told.subject = subject;
        }
        if let Some(number) = &subscriber.phone {
            let outcome = self.sms(message, &reader, number).await;
            told.outcomes.push((Channel::Sms, outcome));
        }
        if let Some(url) = &subscriber.slack_webhook {
            let outcome = self.slack(message, &reader, url).await;
            told.outcomes.push((Channel::Slack, outcome));
        }
        if let Some(url) = &subscriber.teams_webhook {
            let outcome = self.teams(message, &reader, url).await;
            told.outcomes.push((Channel::MicrosoftTeams, outcome));
        }
        if let Some(url) = &subscriber.webhook {
            let outcome = self.webhook(message, &reader, &subscriber, url).await;
            told.outcomes.push((Channel::Webhook, outcome));
        }
        Some(told)
    }

    /// The email, and its subject unless the address had it before.
    async fn email(
        &self,
        message: &PageMessage<'_>,
        reader: &Reader,
        address: &str,
    ) -> (Outcome, Option<String>) {
        let PageMessage {
            event,
            send,
            values,
            about,
        } = message;
        let (translator, unsubscribe_url) = (&reader.translator, reader.unsubscribe_url.as_str());
        let envelope = match &send.templates.email {
            Some(template) => EmailEnvelope {
                subject: match &template.subject {
                    Some(subject) => values.in_text(subject, unsubscribe_url),
                    None => subject(event, true, translator),
                },
                is_subject_literal: true,
                template_type: Some("BlankTemplate.hbs".to_owned()),
                vars: Map::from_iter([(
                    "body".to_owned(),
                    json!(values.in_email(&template.body, unsubscribe_url)),
                )]),
                body: None,
                language: None,
            },
            None => own_email(event, unsubscribe_url, translator),
        };
        let subject = envelope.subject.clone();
        let sent = async {
            let server = match &send.mail_server {
                PageMailServer::Installation => None,
                PageMailServer::Own(server) => Some(server.as_ref().clone()),
                PageMailServer::Unusable(_) => return false,
            };
            self.show_pictures(send.templates.email.as_ref()).await;
            let sent = self.dispatcher.send_email(address, envelope, about, server);
            sent.await.sent
        };
        let key = address.trim().to_ascii_lowercase();
        let outcome = self.once(Channel::Email, key, sent).await;
        let subject = (outcome != Outcome::AlreadySent).then_some(subject);
        (outcome, subject)
    }

    /// Has the pictures shown that the next message carries, written with `template` or in
    /// OneUptime's own words.
    async fn show_pictures(&self, template: Option<&PageTemplate>) {
        self.pictures.show(&self.deps.service, template).await;
    }

    async fn sms(&self, message: &PageMessage<'_>, reader: &Reader, number: &str) -> Outcome {
        let text = match &message.send.templates.sms {
            Some(template) => message
                .values
                .in_text(&template.body, &reader.unsubscribe_url),
            None => own_sms(&message.event, &reader.unsubscribe_url, &reader.translator),
        };
        let sent = async {
            let sent = self.dispatcher.send_sms(number, &text, &message.about);
            sent.await.sent
        };
        self.once(Channel::Sms, normalize_phone_key(number), sent)
            .await
    }

    /// Sends to an address, unless it was told through a page before this one.
    async fn once(
        &self,
        channel: Channel,
        address: String,
        sent: impl Future<Output = bool>,
    ) -> Outcome {
        let key = (channel, address);
        if let Some(told) = &self.told {
            if !told.lock().insert(key.clone()) {
                return Outcome::AlreadySent;
            }
        }
        if sent.await {
            return Outcome::Sent;
        }
        // The next page this address is subscribed to may reach it.
        if let Some(told) = &self.told {
            told.lock().remove(&key);
        }
        Outcome::Failed
    }

    async fn slack(&self, message: &PageMessage<'_>, reader: &Reader, url: &str) -> Outcome {
        let template = &message.send.templates.slack;
        let text = markdown_to_webhook_text(&message.chat(reader, template));
        let sent = async {
            self.show_pictures(template.as_ref()).await;
            let posted = self.chats.slack.send_incoming_webhook(url, &text, None);
            posted.await.is_ok()
        };
        posted(
            DeliveryChannel::Slack,
            DeliveryProvider::Slack,
            DeliveryDestination::IncomingWebhook,
            sent,
        )
        .await
    }

    async fn teams(&self, message: &PageMessage<'_>, reader: &Reader, url: &str) -> Outcome {
        let template = &message.send.templates.teams;
        let markdown = message.chat(reader, template);
        let sent = async {
            self.show_pictures(template.as_ref()).await;
            let posted = self.chats.teams.send_incoming_webhook(url, "", &markdown);
            posted.await.is_ok()
        };
        posted(
            DeliveryChannel::MicrosoftTeams,
            DeliveryProvider::MicrosoftTeams,
            DeliveryDestination::IncomingWebhook,
            sent,
        )
        .await
    }

    async fn webhook(
        &self,
        message: &PageMessage<'_>,
        reader: &Reader,
        subscriber: &LoadedSubscriber,
        url: &str,
    ) -> Outcome {
        let body = webhook_body(&message.event, &reader.unsubscribe_url);
        let public_addresses = SsrfPolicy::default();
        let policy = if subscriber.is_added_by_team {
            &self.team_webhook_policy
        } else {
            &public_addresses
        };
        let sent = async {
            self.show_pictures(None).await;
            let sent = post_to_subscriber_webhook(policy, url, &body).await;
            if let Err(problem) = &sent {
                tracing::warn!(
                    job = self.kind.job_name(),
                    subscriber_id = %subscriber.id,
                    problem,
                    "A subscriber's webhook did not take a notification"
                );
            }
            sent.is_ok()
        };
        posted(
            DeliveryChannel::Webhook,
            DeliveryProvider::Webhook,
            DeliveryDestination::StatusPageSubscriber,
            sent,
        )
        .await
    }
}

impl PageMessage<'_> {
    /// The Slack or Microsoft Teams message, in Markdown.
    fn chat(&self, reader: &Reader, template: &Option<PageTemplate>) -> String {
        match template {
            Some(template) => self.values.in_chat(&template.body, &reader.unsubscribe_url),
            None => {
                own_chat(&self.event, &reader.unsubscribe_url, &reader.translator).into_string()
            }
        }
    }
}

/// Counts one post to an endpoint of a subscriber's own, never an on-call page, for OneUptime
/// Health > Delivery and `notification.send.count`: delivered only when the endpoint took it.
async fn posted(
    channel: DeliveryChannel,
    provider: DeliveryProvider,
    destination: DeliveryDestination,
    sent: impl Future<Output = bool>,
) -> Outcome {
    let mut dispatch = DeliveryDispatch::start(channel)
        .via(provider)
        .to_destination(destination)
        .on_settings(DeliveryConfig::Project);
    let is_sent = sent.await;
    dispatch.end_as_sent(is_sent);
    if is_sent {
        Outcome::Sent
    } else {
        Outcome::Failed
    }
}

async fn checkpoint_incident_notified_page(
    pool: &PgPool,
    incident_id: Option<Uuid>,
    page_id_lower: &str,
) {
    if let Some(inc_id) = incident_id {
        let _ = sqlx::query(
            r#"UPDATE "Incident"
               SET "statusPagesNotifiedOnCreation" =
                   CASE
                       WHEN jsonb_typeof("statusPagesNotifiedOnCreation") = 'array'
                       THEN "statusPagesNotifiedOnCreation" || to_jsonb($2::text)
                       ELSE jsonb_build_array($2::text)
                   END,
                   "updatedAt" = NOW()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(inc_id)
        .bind(page_id_lower)
        .execute(pool)
        .await;
    }
}
