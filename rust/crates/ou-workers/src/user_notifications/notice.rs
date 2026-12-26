//! A notice on its way to one person: every method of theirs is told at the same time, each through
//! its own provider, and none waits for another's (Node hands them all over and waits for none).

use super::methods::NoticeMethods;
use super::service::{derive_push_entity_data, webhook_summary};
use super::settings_tab::tab_query;
use super::{
    escape_html_basic, ChannelDeliveryOutcome, ChannelDispatcher, NotificationAbout,
    PushPresentation, SendUserNotificationRequest, SendUserNotificationSummary,
    UserNotificationDeliveryOptions,
};
use crate::notices_on_their_way;
use chrono::Utc;
use futures::stream::FuturesUnordered;
use futures::StreamExt as _;
use ou_delivery_ledger::{
    CustomChannelIdentity, DeliveryChannel, DeliveryDispatch, DeliveryProvider,
};
use ou_markdown::FeedMarkdown;
use ou_notifications::custom_channel::{
    build_custom_channel_notification_payload, record_custom_channel_health, send_custom_channel,
    CustomChannelNotificationInput, CustomChannelPerson, CustomChannelReference,
};
use ou_notifications::messaging_push::{ExpoPlatform, ExpoPushTarget, PushDeliveryLevel};
use ou_notifications::telephony_config::{
    fit_notification_sms_for_sending, forget_unsent_owner_email, record_or_defer_owner_email,
    EmailRollupDecision,
};
use ou_notifications::voice_sms::TwimlStep;
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::Row;
use std::future::Future;
use std::sync::Arc;
use tokio::sync::oneshot;
use uuid::Uuid;

/// What came of telling one method; none when it cannot be told at all.
type Told = Option<ChannelDeliveryOutcome>;

/// A notice handed over to every method of its person. It goes on by itself: whoever holds this
/// may wait for what comes of it, or drop it.
#[derive(Debug, Default)]
pub struct NoticeOnItsWay {
    /// Whether the person is a member of the project with a setting for the event.
    setting_found: bool,
    methods: FuturesUnordered<oneshot::Receiver<Told>>,
}

impl NoticeOnItsWay {
    /// Tells `methods`, each on its own.
    pub(super) fn start(notice: Notice, methods: NoticeMethods) -> Self {
        let notice = Arc::new(notice);
        let mut on_its_way = Self {
            setting_found: true,
            ..Self::default()
        };
        for to in methods.emails {
            on_its_way.tell(&notice, DeliveryChannel::Email, |notice| async move {
                notice.email(&to).await
            });
        }
        for phone in methods.sms_phones {
            on_its_way.tell(&notice, DeliveryChannel::Sms, |notice| async move {
                notice.sms(&phone).await
            });
        }
        for phone in methods.call_phones {
            on_its_way.tell(&notice, DeliveryChannel::Call, |notice| async move {
                notice.call(&phone).await
            });
        }
        for device in methods.devices {
            on_its_way.tell(&notice, DeliveryChannel::Push, |notice| async move {
                notice.push(device).await
            });
        }
        for phone in methods.whatsapp_phones {
            on_its_way.tell(&notice, DeliveryChannel::WhatsApp, |notice| async move {
                notice.whatsapp(&phone).await
            });
        }
        for chat in methods.telegram_chats {
            on_its_way.tell(&notice, DeliveryChannel::Telegram, |notice| async move {
                notice.telegram(&chat).await
            });
        }
        let workspaces = [
            (DeliveryChannel::Slack, "Slack", methods.slack_users),
            (
                DeliveryChannel::MicrosoftTeams,
                "MicrosoftTeams",
                methods.teams_users,
            ),
            (
                DeliveryChannel::Mattermost,
                "Mattermost",
                methods.mattermost_users,
            ),
        ];
        for (channel, workspace, users) in workspaces {
            for user in users {
                on_its_way.tell(&notice, channel, move |notice| async move {
                    notice.workspace_message(workspace, &user).await
                });
            }
        }
        for (url, secret) in methods.webhooks {
            on_its_way.tell(&notice, DeliveryChannel::Webhook, |notice| async move {
                notice.webhook(url, secret).await
            });
        }
        if let Some(channels) = methods.custom_channels {
            let whose = Arc::new((channels.project_name, channels.person));
            for row in channels.rows {
                let whose = Arc::clone(&whose);
                on_its_way.tell(
                    &notice,
                    DeliveryChannel::CustomChannel,
                    |notice| async move { notice.custom_channel(&row, &whose.0, &whose.1).await },
                );
            }
        }
        on_its_way
    }

    fn tell<F: Future<Output = Told> + Send + 'static>(
        &mut self,
        notice: &Arc<Notice>,
        channel: DeliveryChannel,
        telling: impl FnOnce(Arc<Notice>) -> F,
    ) {
        let (ended, told) = oneshot::channel();
        let telling = telling(Arc::clone(notice));
        notices_on_their_way::send(channel, async move {
            // Nobody may wait for it any more.
            let _ = ended.send(telling.await);
        });
        self.methods.push(told);
    }

    /// Whether the person is a member of the project with a setting for the event.
    pub fn setting_found(&self) -> bool {
        self.setting_found
    }

    /// What came of all of them, once each has ended.
    pub(super) async fn ended(mut self) -> SendUserNotificationSummary {
        let mut summary = self.nothing_yet();
        while let Some(told) = self.methods.next().await {
            count(&mut summary, told);
        }
        summary
    }

    /// Whether the person was told: once one of their methods was, or all have failed.
    pub(crate) async fn told(mut self) -> SendUserNotificationSummary {
        let mut summary = self.nothing_yet();
        while let Some(told) = self.methods.next().await {
            count(&mut summary, told);
            if summary.succeeded > 0 {
                break;
            }
        }
        summary
    }

    fn nothing_yet(&self) -> SendUserNotificationSummary {
        SendUserNotificationSummary {
            setting_found: self.setting_found,
            ..SendUserNotificationSummary::default()
        }
    }
}

/// One whose sending broke off counts as failed.
fn count(summary: &mut SendUserNotificationSummary, told: Result<Told, oneshot::error::RecvError>) {
    let sent = match told {
        Ok(None) => return,
        Ok(Some(outcome)) => outcome.sent,
        Err(_) => false,
    };
    summary.attempted = summary.attempted.saturating_add(1);
    if sent {
        summary.succeeded = summary.succeeded.saturating_add(1);
    } else {
        summary.failed = summary.failed.saturating_add(1);
    }
}

/// One notice, as each of its person's methods is told it.
pub(super) struct Notice {
    pub(super) dispatcher: ChannelDispatcher,
    pub(super) req: SendUserNotificationRequest,
    pub(super) about: NotificationAbout,
    pub(super) options: UserNotificationDeliveryOptions,
}

impl Notice {
    /// An email, with those of other notices when many come at once (`EmailRollupWriter`).
    async fn email(&self, to: &str) -> Told {
        let req = &self.req;
        let mut envelope = req.email_envelope.clone();
        envelope
            .vars
            .entry("notificationPreferencesUrl".to_string())
            .or_insert_with(|| {
                Value::String(format!(
                    "{}/dashboard/{}/user-settings/notification-settings{}",
                    self.dispatcher.public_base_url(),
                    req.project_id,
                    tab_query(&req.event_type)
                ))
            });
        let (pool, project, person) = (self.dispatcher.pool(), req.project_id, req.user_id);
        let (event, now) = (req.event_type.as_str(), Utc::now());
        if !self.options.at_once
            && self.options.attachments.is_empty()
            && record_or_defer_owner_email(pool, project, person, to, event, &envelope, now).await
                == EmailRollupDecision::DeferredToRollup
        {
            return Some(ChannelDeliveryOutcome::taken(
                "Deferred",
                "Deferred to email rollup.".to_string(),
                None,
            ));
        }
        let attachments = self.options.attachments.clone();
        let outcome = self
            .dispatcher
            .send_email_with_attachments(to, envelope, attachments, &self.about, None)
            .await;
        if !outcome.sent {
            forget_unsent_owner_email(pool, project, person, to, event, now).await;
        }
        Some(outcome)
    }

    /// A text, cut to what one may be long (`NotificationSms`).
    async fn sms(&self, phone: &str) -> Told {
        let text = fit_notification_sms_for_sending(&self.req.sms_message);
        Some(self.dispatcher.send_sms(phone, &text, &self.about).await)
    }

    async fn call(&self, phone: &str) -> Told {
        let message = &self.req.call_message;
        let steps = [TwimlStep::Say {
            message: message.clone(),
        }];
        Some(
            self.dispatcher
                .make_call(phone, message, &steps, &self.about)
                .await,
        )
    }

    /// Never a critical alert: only a page wakes a phone that is told not to disturb.
    async fn push(&self, (token, kind, name): (String, String, Option<String>)) -> Told {
        let req = &self.req;
        let platform = if kind.eq_ignore_ascii_case("ios") {
            ExpoPlatform::Ios
        } else {
            ExpoPlatform::Android
        };
        let target = ExpoPushTarget {
            to: token,
            title: req.push_title.clone(),
            body: req.push_body.clone(),
            url: req.push_url.clone(),
            level: PushDeliveryLevel::Standard,
            sound_name: None,
            volume: None,
            platform,
            category_id: None,
            data: derive_push_entity_data(req, &self.about),
        };
        let mut presentation = PushPresentation::from_email_vars(&req.email_envelope.vars);
        // A browser puts a push in the place of the last one with the same tag: one kind of
        // notice never in the place of another kind's.
        if presentation.tag.is_none() {
            presentation.tag = Some(req.event_type.clone());
        }
        Some(
            self.dispatcher
                .send_push_with_presentation(
                    target,
                    Some(&kind),
                    name.as_deref(),
                    &self.about,
                    &presentation,
                )
                .await,
        )
    }

    /// Only what has a template that Meta approved goes to WhatsApp.
    async fn whatsapp(&self, phone: &str) -> Told {
        let message = self.req.whatsapp.as_ref()?;
        Some(
            self.dispatcher
                .send_whatsapp(
                    phone,
                    &message.template_key,
                    "en",
                    &message.body_template,
                    &message.var_order,
                    &message.vars,
                    &message.preview_text,
                    &self.about,
                )
                .await,
        )
    }

    async fn telegram(&self, chat: &str) -> Told {
        let html = self.req.telegram_html.clone().unwrap_or_else(|| {
            format!(
                "🔔 <b>{}</b>\n\n{}",
                escape_html_basic(self.headline()),
                escape_html_basic(&self.req.sms_message)
            )
        });
        Some(
            self.dispatcher
                .send_telegram(chat, &html, Some("HTML"), &self.about)
                .await,
        )
    }

    async fn workspace_message(&self, workspace: &str, user: &str) -> Told {
        let req = &self.req;
        let text = req.workspace_markdown.clone().unwrap_or_else(|| {
            // Both name a record, and anybody can have put anything in its title.
            FeedMarkdown::builder()
                .lit("🔔 **")
                .text(self.headline())
                .lit("**\n\n")
                .text(&req.sms_message)
                .build()
                .into_string()
        });
        Some(
            self.dispatcher
                .send_workspace_dm_with_blocks(
                    workspace,
                    user,
                    &req.push_title,
                    &text,
                    self.options.workspace_dm_blocks.as_ref(),
                    &self.about,
                )
                .await,
        )
    }

    async fn webhook(&self, stored_url: String, stored_secret: Option<String>) -> Told {
        let (req, about) = (&self.req, &self.about);
        // The address is kept encrypted at rest, as the secret is.
        let Some(url) = self.dispatcher.decrypt_secret(Some(stored_url)) else {
            tracing::error!(
                user_id = %req.user_id,
                project_id = %req.project_id,
                "A webhook notification method was not sent to: its address cannot be read with this server's ENCRYPTION_SECRET."
            );
            return None;
        };
        let secret = self.dispatcher.decrypt_secret(stored_secret);
        let payload = webhook_summary(req, about, Utc::now());
        Some(
            self.dispatcher
                .send_webhook(
                    &url,
                    secret.as_deref(),
                    Some(&req.event_type),
                    &payload,
                    about,
                )
                .await,
        )
    }

    /// A custom channel is the server's own (`CustomNotificationChannelDeliveryService`), its
    /// address never written where a project can read it.
    async fn custom_channel(
        &self,
        row: &PgRow,
        project_name: &str,
        person: &CustomChannelPerson,
    ) -> Told {
        let req = &self.req;
        let id = row.try_get::<Uuid, _>("_id").ok()?;
        let config = self.dispatcher.custom_channel_config_from_row(id, row);
        let identity = CustomChannelIdentity::of(id.to_string(), Some(config.name.as_str()));
        let about = NotificationAbout {
            custom_channel: identity.clone(),
            ..self.about.clone()
        };
        let refused = self
            .dispatcher
            .refuse_for_blocked_project(DeliveryChannel::CustomChannel, &about)
            .await;
        if refused.is_some() {
            return refused;
        }
        let payload = build_custom_channel_notification_payload(&CustomChannelNotificationInput {
            sent_at: Utc::now(),
            channel: CustomChannelReference {
                id: id.to_string(),
                name: config.name.clone(),
            },
            title: req.push_title.clone(),
            message: req.push_body.clone(),
            project: Some(CustomChannelReference {
                id: req.project_id.to_string(),
                name: project_name.to_string(),
            }),
            user: person.clone(),
            notification_type: req.event_type.clone(),
            url: req.push_url.clone(),
        });
        let mut dispatch = DeliveryDispatch::start(DeliveryChannel::CustomChannel)
            .via(DeliveryProvider::CustomChannel)
            .to_custom_channel(identity)
            .for_project(Some(req.project_id));
        let policy = &self.dispatcher.webhook_ssrf_policy;
        let delivery = send_custom_channel(policy, &config, "notification", &payload, None).await;
        dispatch.end_as_sent(delivery.delivered);
        record_custom_channel_health(
            self.dispatcher.pool(),
            id,
            config.delivery_health.as_ref(),
            &delivery,
            Utc::now(),
        )
        .await;
        Some(delivery.into())
    }

    /// What a chat's message begins with when the notice has no words of its own for it.
    fn headline(&self) -> &str {
        match self.req.email_envelope.subject.trim() {
            "" => "OneUptime notification",
            subject => subject,
        }
    }
}
