//! Push, WhatsApp, Telegram, and signed personal webhook delivery and log persistence.

use chrono::Utc;
use ou_db_pg::announce_insert;
use ou_delivery_ledger::{DeliveryChannel, DeliveryConfig, DeliveryDispatch, DeliveryProvider};
use ou_notifications::email_log::clip_text;
use ou_notifications::messaging_push::{
    send_signed_webhook, telegram_failure_reason, whatsapp_failure_reason, ExpoPushTarget,
};
// A project's paid messaging - its channel switches, its balance and what each message costs -
// which the Notification service's internal send routes and the workflows check too.
use super::*;
use ou_notifications::project_messaging::{
    check_project_channel_gate_with_notice, deduct_project_messaging_balance, ChannelGateOutcome,
    PaidMessagingChannel,
};
use ou_notifications::push_receipts::{ExpoPushReceiptQueue, PendingExpoPushReceipt};
use ou_notifications::push_support::{
    deactivate_gone_push_device, push_failure_reason, push_provider, send_push_to_device,
    DevicePushMessage,
};
use ou_notifications::sending_health::{
    record_server_sending_outcome, ServerSendingChannel, ServerSendingOutcome,
};
use ou_notifications::webhook_address::{mask_webhook_address, mask_webhook_address_in};
use ou_runtime::job_places::WaitsOutside;
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::time::Duration;
use uuid::Uuid;

struct WhatsAppTemplateMessage<'a> {
    to_number: &'a str,
    template_name: &'a str,
    language: &'a str,
    body_template: &'a str,
    var_order: &'a [String],
    vars: &'a HashMap<String, String>,
    rendered_preview: &'a str,
}

struct WhatsAppLogEntry<'a> {
    to_number: &'a str,
    from_number: Option<&'a str>,
    message_text: &'a str,
    status: &'a str,
    status_message: &'a str,
    cost_cents: i32,
    whatsapp_message_id: Option<&'a str>,
    attempts: i32,
}

struct TelegramLogEntry<'a> {
    to_chat_id: &'a str,
    from_bot_username: Option<&'a str>,
    message_text: &'a str,
    status: &'a str,
    status_message: &'a str,
    cost_cents: i32,
    telegram_message_id: Option<&'a str>,
    attempts: i32,
}

/// Browser Web Push / UnifiedPush presentation fields carried alongside [`ExpoPushTarget`]
/// (`PushNotificationMessage.tag`, `icon`, `badge`, `requireInteraction`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PushPresentation {
    /// Browser notification replacement tag (`PushNotificationMessage.tag`).
    pub tag: Option<String>,
    /// Optional icon URL (`PushNotificationMessage.icon`).
    pub icon: Option<String>,
    /// Optional badge URL (`PushNotificationMessage.badge`).
    pub badge: Option<String>,
    /// Whether the browser keeps the notification on screen until dismissed.
    pub require_interaction: bool,
}

impl PushPresentation {
    /// Reads optional push presentation vars (`PUSH_TAG_VAR`, `PUSH_ICON_VAR`, `PUSH_BADGE_VAR`,
    /// `PUSH_REQUIRE_INTERACTION_VAR`) from `vars`.
    pub fn from_email_vars(vars: &Map<String, Value>) -> Self {
        let non_empty = |key: &str| {
            vars.get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        };
        Self {
            tag: non_empty(crate::owner_words::PUSH_TAG_VAR),
            icon: non_empty(crate::owner_words::PUSH_ICON_VAR),
            badge: non_empty(crate::owner_words::PUSH_BADGE_VAR),
            require_interaction: vars
                .get(crate::owner_words::PUSH_REQUIRE_INTERACTION_VAR)
                .and_then(Value::as_bool)
                .unwrap_or(false),
        }
    }
}

impl ChannelDispatcher {
    /// Sends a push notification dispatched by `device_type` (Browser Web Push with VAPID,
    /// UnifiedPush with RFC 8291, or Expo Push direct / OneUptime Push Relay), deactivates
    /// dead devices (`DeviceNotRegistered` / 404 / 410), enqueues pending Expo push receipts
    /// into Valkey, writes `"PushNotificationLog"`, updates server push sending health,
    /// and updates `"UserOnCallLogTimeline"` via CAS (`#14453` Findings 1–5).
    pub async fn send_push(
        &self,
        target: ExpoPushTarget,
        device_type: Option<&str>,
        device_name: Option<&str>,
        about: &NotificationAbout,
    ) -> ChannelDeliveryOutcome {
        self.send_push_with_presentation(
            target,
            device_type,
            device_name,
            about,
            &PushPresentation::default(),
        )
        .await
    }

    /// Sends a push notification with browser Web Push / UnifiedPush presentation fields
    /// (`tag`, `icon`, `badge`, `requireInteraction`).
    pub async fn send_push_with_presentation(
        &self,
        target: ExpoPushTarget,
        device_type: Option<&str>,
        device_name: Option<&str>,
        about: &NotificationAbout,
        presentation: &PushPresentation,
    ) -> ChannelDeliveryOutcome {
        let channel = DeliveryChannel::Push;
        if let Some(refused) = self.refuse_for_blocked_project(channel, about).await {
            return refused;
        }
        let mut delivery = self.start_delivery(channel, about);
        let outcome = self
            .send_push_measured(
                target,
                device_type,
                device_name,
                about,
                presentation,
                &mut delivery,
            )
            .await;
        delivery.end_as_sent(outcome.sent);
        outcome
    }

    async fn send_push_measured(
        &self,
        target: ExpoPushTarget,
        device_type: Option<&str>,
        device_name: Option<&str>,
        about: &NotificationAbout,
        presentation: &PushPresentation,
        delivery: &mut DeliveryDispatch,
    ) -> ChannelDeliveryOutcome {
        let title = target.title.clone();
        let body = target.body.clone();
        let device_token = target.to.clone();
        let vapid_keys = if ou_notifications::push_support::classify_push_device_type(
            device_type,
            &device_token,
        ) == ou_notifications::push_support::PushTransportKind::WebPush
        {
            self.load_or_create_vapid_keys().await
        } else {
            None
        };
        let msg = DevicePushMessage {
            device_token: &device_token,
            device_type,
            title: &title,
            body: &body,
            url: target.url.as_deref(),
            level: target.level,
            sound_name: target.sound_name.as_deref(),
            volume: target.volume,
            category_id: target.category_id.as_deref(),
            data: target.data,
            tag: presentation.tag.as_deref(),
            icon: presentation.icon.as_deref(),
            badge: presentation.badge.as_deref(),
            require_interaction: presentation.require_interaction,
        };
        let dispatch = send_push_to_device(
            &msg,
            &self.expo_push_client,
            vapid_keys.as_ref(),
            &self.vapid_subject,
            self.enforce_web_push_allowlist,
            &self.webhook_ssrf_policy,
        )
        .outside()
        .await;

        delivery.set_provider(push_provider(&dispatch));
        delivery.set_failure_reason(push_failure_reason(&dispatch));
        if dispatch.device_gone {
            let _ = deactivate_gone_push_device(&self.pool, &device_token, None).await;
        }

        let sent = dispatch.accepted;
        let log_status = if sent { "Success" } else { "Error" };
        let status_message = clip_text(&dispatch.status_message, MAX_STATUS_MSG_LEN);
        let provider_id = dispatch.ticket_id.clone();

        let push_log_id = Uuid::new_v4();
        let mut wrote_push_log = false;
        if let Some(project_id) = about.project_id {
            if sqlx::query(
                r#"INSERT INTO "PushNotificationLog" (
                       "_id", "createdAt", "updatedAt", "version", "projectId",
                       "title", "body", "deviceType", "deviceName", "status", "statusMessage",
                       "incidentId", "alertId", "monitorId", "scheduledMaintenanceId",
                       "statusPageId", "statusPageAnnouncementId", "userId", "teamId",
                       "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId",
                       "onCallDutyPolicyScheduleId"
                   ) VALUES (
                       $1, NOW(), NOW(), 1, $2,
                       $3, $4, $5, $6, $7, $8,
                       $9, $10, $11, $12,
                       $13, $14, $15, $16,
                       $17, $18, $19
                   )"#,
            )
            .bind(push_log_id)
            .bind(project_id)
            .bind(clip_text(&title, 500))
            .bind(&body)
            .bind(device_type.map(|s| clip_text(s, 100)))
            .bind(device_name.map(|s| clip_text(s, 100)))
            .bind(log_status)
            .bind(&status_message)
            .bind(about.incident_id)
            .bind(about.alert_id)
            .bind(about.monitor_id)
            .bind(about.scheduled_maintenance_id)
            .bind(about.status_page_id)
            .bind(about.status_page_announcement_id)
            .bind(about.user_id)
            .bind(about.team_id)
            .bind(about.on_call_duty_policy_id)
            .bind(about.on_call_duty_policy_escalation_rule_id)
            .bind(about.on_call_duty_policy_schedule_id)
            .execute(&self.pool)
            .await
            .is_ok()
            {
                wrote_push_log = true;
                announce_insert("PushNotificationLog", &[push_log_id]).await;
            }
        }

        // Enqueue Expo/Relay ticket for async receipt polling (`#14453` Findings 3 & 5).
        let receipt = PendingExpoPushReceipt::of(
            &dispatch,
            &self.expo_push_client,
            &device_token,
            Utc::now(),
        );
        if let (Some(cache), Some(mut receipt)) = (&self.cache, receipt) {
            receipt.push_log_id = wrote_push_log.then_some(push_log_id);
            receipt.user_on_call_log_timeline_id = about.user_on_call_log_timeline_id;
            receipt.project_id = about.project_id;
            let queue = ExpoPushReceiptQueue::new(Arc::clone(cache));
            queue.add(&[receipt]).await;
        }
        if let Some(outcome) = dispatch.server_outcome() {
            let _ = record_server_sending_outcome(&self.pool, &outcome).await;
        }

        if let Some(tid) = about.user_on_call_log_timeline_id {
            let tl_status = if sent { "Sent" } else { "Error" };
            let _ = self
                .record_send_result(tid, tl_status, &status_message)
                .await;
        }

        ChannelDeliveryOutcome {
            sent,
            log_status: log_status.to_string(),
            status_message,
            provider_id,
            cost_cents: 0,
        }
    }

    /// Sends a WhatsApp template message with project gate & billing, writes
    /// `"WhatsAppLog"` (with `"userOnCallLogTimelineId"`), deducts balance, and
    /// updates `"UserOnCallLogTimeline"` via CAS.
    #[allow(clippy::too_many_arguments)]
    pub async fn send_whatsapp(
        &self,
        to_number: &str,
        template_name: &str,
        language: &str,
        body_template: &str,
        var_order: &[String],
        vars: &HashMap<String, String>,
        rendered_preview: &str,
        about: &NotificationAbout,
    ) -> ChannelDeliveryOutcome {
        let mut delivery = self.start_delivery(DeliveryChannel::WhatsApp, about);
        let outcome = self
            .send_whatsapp_measured(
                &WhatsAppTemplateMessage {
                    to_number,
                    template_name,
                    language,
                    body_template,
                    var_order,
                    vars,
                    rendered_preview,
                },
                about,
                &mut delivery,
            )
            .await;
        delivery.end_as_sent(outcome.sent);
        outcome
    }

    async fn send_whatsapp_measured(
        &self,
        msg: &WhatsAppTemplateMessage<'_>,
        about: &NotificationAbout,
        delivery: &mut DeliveryDispatch,
    ) -> ChannelDeliveryOutcome {
        let WhatsAppTemplateMessage {
            to_number,
            template_name,
            language,
            body_template,
            var_order,
            vars,
            rendered_preview,
        } = *msg;
        let cost_cents = self.costs.whatsapp_default_cents;
        let should_charge = self.billing_enabled;

        if let Some(blocked) = self
            .check_whatsapp_project_gate(
                to_number,
                rendered_preview,
                cost_cents,
                should_charge,
                about,
                delivery,
            )
            .await
        {
            return blocked;
        }

        let (access_token, phone_number_id) = match self
            .load_whatsapp_credentials(to_number, rendered_preview, about)
            .await
        {
            Ok(creds) => creds,
            Err(outcome) => return outcome,
        };

        let log_id = self
            .insert_whatsapp_log(
                &WhatsAppLogEntry {
                    to_number,
                    from_number: Some(&phone_number_id),
                    message_text: rendered_preview,
                    status: "Queued",
                    status_message: "Sending WhatsApp message...",
                    cost_cents: 0,
                    whatsapp_message_id: None,
                    attempts: 1,
                },
                about,
            )
            .await
            .ok();

        delivery.set_provider(DeliveryProvider::MetaWhatsApp);
        let outcome = match self
            .whatsapp_client
            .send_template_message(
                &access_token,
                &phone_number_id,
                to_number,
                template_name,
                language,
                body_template,
                var_order,
                vars,
            )
            .outside()
            .await
        {
            Ok(msg_id) => {
                let charged = if should_charge { cost_cents } else { 0 };
                let msg = format!("WhatsApp message sent ({msg_id}).");
                if let Some(lid) = log_id {
                    if !lid.is_nil() {
                        let _ = sqlx::query(
                            r#"UPDATE "WhatsAppLog"
                               SET "status" = 'Sent',
                                   "statusMessage" = $2,
                                   "whatsAppMessageId" = $3,
                                   "whatsAppCostInUSDCents" = $4,
                                   "updatedAt" = NOW(),
                                   "version" = "version" + 1
                               WHERE "_id" = $1"#,
                        )
                        .bind(lid)
                        .bind(clip_text(&msg, MAX_STATUS_MSG_LEN))
                        .bind(&msg_id)
                        .bind(charged)
                        .execute(&self.pool)
                        .await;
                    }
                }
                if let Some(pid) = about.project_id {
                    if charged > 0 {
                        let _ = deduct_project_messaging_balance(&self.pool, pid, charged).await;
                    }
                }
                let _ = record_server_sending_outcome(
                    &self.pool,
                    &ServerSendingOutcome::success(ServerSendingChannel::WhatsApp),
                )
                .await;
                if let Some(tid) = about.user_on_call_log_timeline_id {
                    let _ = self.record_send_result(tid, "Sent", &msg).await;
                }
                ChannelDeliveryOutcome {
                    sent: true,
                    log_status: "Sent".to_string(),
                    status_message: msg,
                    provider_id: Some(msg_id),
                    cost_cents: charged,
                }
            }
            Err(err) => {
                delivery.set_failure_reason(whatsapp_failure_reason(&err));
                let msg = clip_text(&err.to_string(), MAX_STATUS_MSG_LEN);
                let _ = record_server_sending_outcome(
                    &self.pool,
                    &ServerSendingOutcome::failure(
                        ServerSendingChannel::WhatsApp,
                        msg.clone(),
                        None,
                    ),
                )
                .await;
                if let Some(lid) = log_id {
                    if !lid.is_nil() {
                        let _ = sqlx::query(
                            r#"UPDATE "WhatsAppLog"
                               SET "status" = 'Error',
                                   "statusMessage" = $2,
                                   "updatedAt" = NOW(),
                                   "version" = "version" + 1
                               WHERE "_id" = $1"#,
                        )
                        .bind(lid)
                        .bind(&msg)
                        .execute(&self.pool)
                        .await;
                    }
                }
                if let Some(tid) = about.user_on_call_log_timeline_id {
                    let _ = self.record_send_result(tid, "Error", &msg).await;
                }
                ChannelDeliveryOutcome {
                    sent: false,
                    log_status: "Error".to_string(),
                    status_message: msg,
                    provider_id: None,
                    cost_cents: 0,
                }
            }
        };
        if let Some(id) = log_id.filter(|id| !id.is_nil()) {
            announce_insert("WhatsAppLog", &[id]).await;
        }
        outcome
    }

    async fn check_whatsapp_project_gate(
        &self,
        to_number: &str,
        rendered_preview: &str,
        cost_cents: i32,
        should_charge: bool,
        about: &NotificationAbout,
        delivery: &mut DeliveryDispatch,
    ) -> Option<ChannelDeliveryOutcome> {
        let pid = about.project_id?;
        match check_project_channel_gate_with_notice(
            &self.pool,
            pid,
            PaidMessagingChannel::WhatsApp,
            cost_cents,
            should_charge,
            self.mail_service.as_ref(),
            &self.public_base_url,
        )
        .await
        {
            Ok(ChannelGateOutcome::Allowed) => None,
            Ok(ChannelGateOutcome::ProjectBlocked) => {
                let msg = "Project is blocked.".to_string();
                let _ = self
                    .insert_whatsapp_log(
                        &WhatsAppLogEntry {
                            to_number,
                            from_number: None,
                            message_text: rendered_preview,
                            status: "Error",
                            status_message: &msg,
                            cost_cents: 0,
                            whatsapp_message_id: None,
                            attempts: 0,
                        },
                        about,
                    )
                    .await;
                self.record_not_sent(delivery, about.user_on_call_log_timeline_id, &msg)
                    .await;
                Some(ChannelDeliveryOutcome {
                    sent: false,
                    log_status: "Error".to_string(),
                    status_message: msg,
                    provider_id: None,
                    cost_cents: 0,
                })
            }
            Ok(ChannelGateOutcome::ChannelDisabled(msg)) => {
                let _ = self
                    .insert_whatsapp_log(
                        &WhatsAppLogEntry {
                            to_number,
                            from_number: None,
                            message_text: rendered_preview,
                            status: "Error",
                            status_message: &msg,
                            cost_cents: 0,
                            whatsapp_message_id: None,
                            attempts: 0,
                        },
                        about,
                    )
                    .await;
                self.record_not_sent(delivery, about.user_on_call_log_timeline_id, &msg)
                    .await;
                Some(ChannelDeliveryOutcome {
                    sent: false,
                    log_status: "Error".to_string(),
                    status_message: msg,
                    provider_id: None,
                    cost_cents: 0,
                })
            }
            Ok(ChannelGateOutcome::LowBalance { .. }) => {
                let msg = PaidMessagingChannel::WhatsApp
                    .low_balance_message()
                    .to_string();
                let _ = self
                    .insert_whatsapp_log(
                        &WhatsAppLogEntry {
                            to_number,
                            from_number: None,
                            message_text: rendered_preview,
                            status: "Low Balance",
                            status_message: &msg,
                            cost_cents: 0,
                            whatsapp_message_id: None,
                            attempts: 0,
                        },
                        about,
                    )
                    .await;
                self.record_not_sent(delivery, about.user_on_call_log_timeline_id, &msg)
                    .await;
                Some(ChannelDeliveryOutcome {
                    sent: false,
                    log_status: "Low Balance".to_string(),
                    status_message: msg,
                    provider_id: None,
                    cost_cents: 0,
                })
            }
            Err(err) => {
                let msg = clip_text(&err.to_string(), MAX_STATUS_MSG_LEN);
                if let Some(tid) = about.user_on_call_log_timeline_id {
                    let _ = self.record_send_result(tid, "Error", &msg).await;
                }
                Some(ChannelDeliveryOutcome {
                    sent: false,
                    log_status: "Error".to_string(),
                    status_message: msg,
                    provider_id: None,
                    cost_cents: 0,
                })
            }
        }
    }

    async fn load_whatsapp_credentials(
        &self,
        to_number: &str,
        rendered_preview: &str,
        about: &NotificationAbout,
    ) -> Result<(String, String), ChannelDeliveryOutcome> {
        let creds: Option<(Option<String>, Option<String>)> = sqlx::query_as(
            r#"SELECT "metaWhatsAppAccessToken", "metaWhatsAppPhoneNumberId"
               FROM "GlobalConfig"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(GLOBAL_CONFIG_ID)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten();

        let err_msg = match creds {
            Some((tok, pid)) => match (
                self.decrypt_secret(tok),
                pid.filter(|s| !s.trim().is_empty()),
            ) {
                (Some(t), Some(p)) => return Ok((t, p)),
                _ => "WhatsApp credentials are incomplete.".to_string(),
            },
            None => "WhatsApp is not configured.".to_string(),
        };
        let _ = self
            .insert_whatsapp_log(
                &WhatsAppLogEntry {
                    to_number,
                    from_number: None,
                    message_text: rendered_preview,
                    status: "Error",
                    status_message: &err_msg,
                    cost_cents: 0,
                    whatsapp_message_id: None,
                    attempts: 0,
                },
                about,
            )
            .await;
        if let Some(tid) = about.user_on_call_log_timeline_id {
            let _ = self.record_send_result(tid, "Error", &err_msg).await;
        }
        Err(ChannelDeliveryOutcome {
            sent: false,
            log_status: "Error".to_string(),
            status_message: err_msg,
            provider_id: None,
            cost_cents: 0,
        })
    }

    async fn insert_whatsapp_log(
        &self,
        entry: &WhatsAppLogEntry<'_>,
        about: &NotificationAbout,
    ) -> Result<Uuid, sqlx::Error> {
        let WhatsAppLogEntry {
            to_number,
            from_number,
            message_text,
            status,
            status_message,
            cost_cents,
            whatsapp_message_id,
            attempts,
        } = *entry;
        let Some(project_id) = about.project_id else {
            return Ok(Uuid::nil());
        };
        let message_text = logged_text(message_text, about);
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "WhatsAppLog" (
                   "_id", "createdAt", "updatedAt", "version", "projectId",
                   "toNumber", "fromNumber", "messageText", "status", "statusMessage",
                   "whatsAppCostInUSDCents", "whatsAppMessageId", "attempts",
                   "incidentId", "alertId", "monitorId", "scheduledMaintenanceId",
                   "statusPageId", "statusPageAnnouncementId", "userId", "teamId",
                   "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId",
                   "onCallDutyPolicyScheduleId", "userOnCallLogTimelineId"
               ) VALUES (
                   $1, NOW(), NOW(), 1, $2,
                   $3, $4, $5, $6, $7,
                   $8, $9, $10,
                   $11, $12, $13, $14,
                   $15, $16, $17, $18,
                   $19, $20, $21, $22
               )"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(clip_text(to_number, 30))
        .bind(from_number.map(|s| clip_text(s, 30)))
        .bind(message_text)
        .bind(status)
        .bind(clip_text(status_message, MAX_STATUS_MSG_LEN))
        .bind(cost_cents)
        .bind(whatsapp_message_id)
        .bind(attempts)
        .bind(about.incident_id)
        .bind(about.alert_id)
        .bind(about.monitor_id)
        .bind(about.scheduled_maintenance_id)
        .bind(about.status_page_id)
        .bind(about.status_page_announcement_id)
        .bind(about.user_id)
        .bind(about.team_id)
        .bind(about.on_call_duty_policy_id)
        .bind(about.on_call_duty_policy_escalation_rule_id)
        .bind(about.on_call_duty_policy_schedule_id)
        .bind(about.user_on_call_log_timeline_id)
        .execute(&self.pool)
        .await?;
        // One on its way is told of once it says what became of it.
        if status != "Queued" {
            announce_insert("WhatsAppLog", &[id]).await;
        }
        Ok(id)
    }

    /// Sends a Telegram message with project gate & billing, writes `"TelegramLog"`,
    /// deducts balance, and updates `"UserOnCallLogTimeline"` via CAS.
    pub async fn send_telegram(
        &self,
        chat_id: &str,
        message_text: &str,
        parse_mode: Option<&str>,
        about: &NotificationAbout,
    ) -> ChannelDeliveryOutcome {
        let mut delivery = self.start_delivery(DeliveryChannel::Telegram, about);
        let outcome = self
            .send_telegram_measured(chat_id, message_text, parse_mode, about, &mut delivery)
            .await;
        delivery.end_as_sent(outcome.sent);
        outcome
    }

    async fn send_telegram_measured(
        &self,
        chat_id: &str,
        message_text: &str,
        parse_mode: Option<&str>,
        about: &NotificationAbout,
        delivery: &mut DeliveryDispatch,
    ) -> ChannelDeliveryOutcome {
        let cost_cents = self.costs.telegram_default_cents;
        // Matches Node `TelegramService.ts:373` (`if (shouldChargeForMessage && messageCostInUSDCents > 0)`):
        // Telegram is free by default unless a per-message cost is configured.
        let should_charge = self.billing_enabled && cost_cents > 0;

        if let Some(pid) = about.project_id {
            match check_project_channel_gate_with_notice(
                &self.pool,
                pid,
                PaidMessagingChannel::Telegram,
                cost_cents,
                should_charge,
                self.mail_service.as_ref(),
                &self.public_base_url,
            )
            .await
            {
                Ok(ChannelGateOutcome::Allowed) => {}
                Ok(ChannelGateOutcome::ProjectBlocked) => {
                    let msg = "Project is blocked.".to_string();
                    let _ = self
                        .insert_telegram_log(
                            &TelegramLogEntry {
                                to_chat_id: chat_id,
                                from_bot_username: None,
                                message_text,
                                status: "Error",
                                status_message: &msg,
                                cost_cents: 0,
                                telegram_message_id: None,
                                attempts: 0,
                            },
                            about,
                        )
                        .await;
                    self.record_not_sent(delivery, about.user_on_call_log_timeline_id, &msg)
                        .await;
                    return ChannelDeliveryOutcome {
                        sent: false,
                        log_status: "Error".to_string(),
                        status_message: msg,
                        provider_id: None,
                        cost_cents: 0,
                    };
                }
                Ok(ChannelGateOutcome::ChannelDisabled(msg)) => {
                    let _ = self
                        .insert_telegram_log(
                            &TelegramLogEntry {
                                to_chat_id: chat_id,
                                from_bot_username: None,
                                message_text,
                                status: "Error",
                                status_message: &msg,
                                cost_cents: 0,
                                telegram_message_id: None,
                                attempts: 0,
                            },
                            about,
                        )
                        .await;
                    self.record_not_sent(delivery, about.user_on_call_log_timeline_id, &msg)
                        .await;
                    return ChannelDeliveryOutcome {
                        sent: false,
                        log_status: "Error".to_string(),
                        status_message: msg,
                        provider_id: None,
                        cost_cents: 0,
                    };
                }
                Ok(ChannelGateOutcome::LowBalance { .. }) => {
                    let msg = PaidMessagingChannel::Telegram
                        .low_balance_message()
                        .to_string();
                    let _ = self
                        .insert_telegram_log(
                            &TelegramLogEntry {
                                to_chat_id: chat_id,
                                from_bot_username: None,
                                message_text,
                                status: "Low Balance",
                                status_message: &msg,
                                cost_cents: 0,
                                telegram_message_id: None,
                                attempts: 0,
                            },
                            about,
                        )
                        .await;
                    self.record_not_sent(delivery, about.user_on_call_log_timeline_id, &msg)
                        .await;
                    return ChannelDeliveryOutcome {
                        sent: false,
                        log_status: "Low Balance".to_string(),
                        status_message: msg,
                        provider_id: None,
                        cost_cents: 0,
                    };
                }
                Err(err) => {
                    let msg = clip_text(&err.to_string(), MAX_STATUS_MSG_LEN);
                    if let Some(tid) = about.user_on_call_log_timeline_id {
                        let _ = self.record_send_result(tid, "Error", &msg).await;
                    }
                    return ChannelDeliveryOutcome {
                        sent: false,
                        log_status: "Error".to_string(),
                        status_message: msg,
                        provider_id: None,
                        cost_cents: 0,
                    };
                }
            }
        }

        let cfg_row: Option<(Option<String>, Option<String>)> = sqlx::query_as(
            r#"SELECT "telegramBotToken", "telegramBotUsername"
               FROM "GlobalConfig"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(GLOBAL_CONFIG_ID)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten();

        let (bot_token, bot_username) = match cfg_row {
            Some((tok, uname)) => match self.decrypt_secret(tok) {
                Some(t) => (t, uname),
                None => {
                    let msg = "Telegram bot token is not configured.".to_string();
                    let _ = self
                        .insert_telegram_log(
                            &TelegramLogEntry {
                                to_chat_id: chat_id,
                                from_bot_username: None,
                                message_text,
                                status: "Error",
                                status_message: &msg,
                                cost_cents: 0,
                                telegram_message_id: None,
                                attempts: 0,
                            },
                            about,
                        )
                        .await;
                    if let Some(tid) = about.user_on_call_log_timeline_id {
                        let _ = self.record_send_result(tid, "Error", &msg).await;
                    }
                    return ChannelDeliveryOutcome {
                        sent: false,
                        log_status: "Error".to_string(),
                        status_message: msg,
                        provider_id: None,
                        cost_cents: 0,
                    };
                }
            },
            None => {
                let msg = "Telegram bot token is not configured.".to_string();
                let _ = self
                    .insert_telegram_log(
                        &TelegramLogEntry {
                            to_chat_id: chat_id,
                            from_bot_username: None,
                            message_text,
                            status: "Error",
                            status_message: &msg,
                            cost_cents: 0,
                            telegram_message_id: None,
                            attempts: 0,
                        },
                        about,
                    )
                    .await;
                if let Some(tid) = about.user_on_call_log_timeline_id {
                    let _ = self.record_send_result(tid, "Error", &msg).await;
                }
                return ChannelDeliveryOutcome {
                    sent: false,
                    log_status: "Error".to_string(),
                    status_message: msg,
                    provider_id: None,
                    cost_cents: 0,
                };
            }
        };

        delivery.set_provider(DeliveryProvider::TelegramBotApi);
        match self
            .telegram_client
            .send_message(&bot_token, chat_id, message_text, parse_mode)
            .outside()
            .await
        {
            Ok(msg_id) => {
                let msg_id_str = msg_id.to_string();
                let charged = if should_charge { cost_cents } else { 0 };
                let msg = format!("Telegram message sent ({msg_id_str}).");
                let _ = self
                    .insert_telegram_log(
                        &TelegramLogEntry {
                            to_chat_id: chat_id,
                            from_bot_username: bot_username.as_deref(),
                            message_text,
                            status: "Sent",
                            status_message: &msg,
                            cost_cents: charged,
                            telegram_message_id: Some(&msg_id_str),
                            attempts: 1,
                        },
                        about,
                    )
                    .await;
                if let Some(pid) = about.project_id {
                    if charged > 0 {
                        let _ = deduct_project_messaging_balance(&self.pool, pid, charged).await;
                    }
                }
                let _ = record_server_sending_outcome(
                    &self.pool,
                    &ServerSendingOutcome::success(ServerSendingChannel::Telegram),
                )
                .await;
                if let Some(tid) = about.user_on_call_log_timeline_id {
                    let _ = self.record_send_result(tid, "Sent", &msg).await;
                }
                ChannelDeliveryOutcome {
                    sent: true,
                    log_status: "Sent".to_string(),
                    status_message: msg,
                    provider_id: Some(msg_id_str),
                    cost_cents: charged,
                }
            }
            Err(err) => {
                delivery.set_failure_reason(telegram_failure_reason(&err));
                let msg = clip_text(&err.to_string(), MAX_STATUS_MSG_LEN);
                let _ = record_server_sending_outcome(
                    &self.pool,
                    &ServerSendingOutcome::failure(
                        ServerSendingChannel::Telegram,
                        msg.clone(),
                        None,
                    ),
                )
                .await;
                let _ = self
                    .insert_telegram_log(
                        &TelegramLogEntry {
                            to_chat_id: chat_id,
                            from_bot_username: bot_username.as_deref(),
                            message_text,
                            status: "Error",
                            status_message: &msg,
                            cost_cents: 0,
                            telegram_message_id: None,
                            attempts: 1,
                        },
                        about,
                    )
                    .await;
                if let Some(tid) = about.user_on_call_log_timeline_id {
                    let _ = self.record_send_result(tid, "Error", &msg).await;
                }
                ChannelDeliveryOutcome {
                    sent: false,
                    log_status: "Error".to_string(),
                    status_message: msg,
                    provider_id: None,
                    cost_cents: 0,
                }
            }
        }
    }

    async fn insert_telegram_log(
        &self,
        entry: &TelegramLogEntry<'_>,
        about: &NotificationAbout,
    ) -> Result<Uuid, sqlx::Error> {
        let TelegramLogEntry {
            to_chat_id,
            from_bot_username,
            message_text,
            status,
            status_message,
            cost_cents,
            telegram_message_id,
            attempts,
        } = *entry;
        let Some(project_id) = about.project_id else {
            return Ok(Uuid::nil());
        };
        let message_text = logged_text(message_text, about);
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "TelegramLog" (
                   "_id", "createdAt", "updatedAt", "version", "projectId",
                   "toChatId", "fromBotUsername", "messageText", "telegramMessageId",
                   "status", "statusMessage", "telegramCostInUSDCents", "attempts",
                   "incidentId", "alertId", "monitorId", "scheduledMaintenanceId",
                   "statusPageId", "statusPageAnnouncementId", "userId", "teamId",
                   "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId",
                   "onCallDutyPolicyScheduleId"
               ) VALUES (
                   $1, NOW(), NOW(), 1, $2,
                   $3, $4, $5, $6,
                   $7, $8, $9, $10,
                   $11, $12, $13, $14,
                   $15, $16, $17, $18,
                   $19, $20, $21
               )"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(clip_text(to_chat_id, 100))
        .bind(from_bot_username.map(|s| clip_text(s, 100)))
        .bind(message_text)
        .bind(telegram_message_id)
        .bind(status)
        .bind(clip_text(status_message, MAX_STATUS_MSG_LEN))
        .bind(cost_cents)
        .bind(attempts)
        .bind(about.incident_id)
        .bind(about.alert_id)
        .bind(about.monitor_id)
        .bind(about.scheduled_maintenance_id)
        .bind(about.status_page_id)
        .bind(about.status_page_announcement_id)
        .bind(about.user_id)
        .bind(about.team_id)
        .bind(about.on_call_duty_policy_id)
        .bind(about.on_call_duty_policy_escalation_rule_id)
        .bind(about.on_call_duty_policy_schedule_id)
        .execute(&self.pool)
        .await?;
        announce_insert("TelegramLog", &[id]).await;
        Ok(id)
    }

    /// Sends a signed JSON webhook (`UserWebhook` / `CustomNotificationChannel`),
    /// writes `"WebhookLog"`, and updates `"UserOnCallLogTimeline"` via CAS.
    pub async fn send_webhook(
        &self,
        webhook_url: &str,
        secret: Option<&str>,
        event_type: Option<&str>,
        payload: &Value,
        about: &NotificationAbout,
    ) -> ChannelDeliveryOutcome {
        self.send_webhook_on(
            DeliveryChannel::Webhook,
            webhook_url,
            secret,
            event_type,
            payload,
            about,
        )
        .await
    }

    /// [`Self::send_webhook`], counted for OneUptime Health > Delivery on `channel`: a
    /// person's webhook (`Webhook`, on its own endpoint, as the Node release's `WebhookService`
    /// counted it), or a custom channel's (`CustomChannel`, the server's own).
    pub async fn send_webhook_on(
        &self,
        channel: DeliveryChannel,
        webhook_url: &str,
        secret: Option<&str>,
        event_type: Option<&str>,
        payload: &Value,
        about: &NotificationAbout,
    ) -> ChannelDeliveryOutcome {
        if let Some(refused) = self.refuse_for_blocked_project(channel, about).await {
            return refused;
        }
        let (config, provider) = if channel == DeliveryChannel::Webhook {
            (DeliveryConfig::Project, DeliveryProvider::Webhook)
        } else {
            (DeliveryConfig::Server, DeliveryProvider::CustomChannel)
        };
        let mut delivery = self
            .start_delivery(channel, about)
            .via(provider)
            .on_settings(config);
        let outcome = self
            .send_webhook_measured(webhook_url, secret, event_type, payload, about)
            .await;
        delivery.end_as_sent(outcome.sent);
        outcome
    }

    /// [`Self::send_webhook_on`]'s send: what it says of the endpoint's answer is its status
    /// alone, which the Node release's `WebhookService` counted no reason for.
    async fn send_webhook_measured(
        &self,
        webhook_url: &str,
        secret: Option<&str>,
        event_type: Option<&str>,
        payload: &Value,
        about: &NotificationAbout,
    ) -> ChannelDeliveryOutcome {
        let req_body = serde_json::to_string(payload).unwrap_or_else(|_| "{}".to_string());
        let target = allowed_webhook_target(
            &self.webhook_ssrf_policy,
            self.host_resolver.as_ref(),
            "Webhook URL",
            webhook_url,
        )
        .await;
        let res = match target {
            Ok((_, ips)) => send_signed_webhook(
                &self.webhook_ssrf_policy,
                webhook_url,
                ips,
                secret,
                event_type,
                payload,
                [Duration::from_millis(50), Duration::from_millis(100)],
            )
            .outside()
            .await
            .map_err(|e| e.to_string()),
            Err(err) => Err(err),
        };

        // The log is read by everyone who reads the project's notification logs, and a webhook's
        // address is its credential: the log keeps its scheme and host alone, and an error that
        // quotes it says no more.
        let logged_url = mask_webhook_address(webhook_url);
        let logged_error = |error: &str| {
            clip_text(
                &mask_webhook_address_in(error, webhook_url),
                MAX_STATUS_MSG_LEN,
            )
        };
        let (sent, log_status, status_code, resp_body, attempts, status_message) = match res {
            Ok(delivery) => {
                let attempts_i32 = i32::try_from(delivery.attempts.max(1)).unwrap_or(1);
                let message = webhook_answer_message(&delivery).unwrap_or_else(|| {
                    logged_error(
                        delivery
                            .error
                            .as_deref()
                            .unwrap_or("Webhook delivery failed."),
                    )
                });
                (
                    delivery.delivered,
                    if delivery.delivered {
                        "Success"
                    } else {
                        "Error"
                    },
                    delivery.status_code.map(i32::from),
                    // An endpoint may answer with what it was sent.
                    delivery.response_body.as_deref().map(|body| {
                        truncated_for_webhook_log(
                            &logged_text(body, about),
                            MAX_LOGGED_WEBHOOK_BODY_LENGTH,
                        )
                    }),
                    attempts_i32,
                    message,
                )
            }
            Err(err) => (false, "Error", None, None, 1, logged_error(&err)),
        };

        if let Some(project_id) = about.project_id {
            let log_id = Uuid::new_v4();
            let written = sqlx::query(
                r#"INSERT INTO "WebhookLog" (
                       "_id", "createdAt", "updatedAt", "version", "projectId",
                       "webhookUrl", "requestBody", "responseStatusCode", "responseBody",
                       "status", "statusMessage", "attempts",
                       "incidentId", "alertId", "monitorId", "scheduledMaintenanceId",
                       "statusPageId", "statusPageAnnouncementId", "userId", "teamId",
                       "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId",
                       "onCallDutyPolicyScheduleId"
                   ) VALUES (
                       $1, NOW(), NOW(), 1, $2,
                       $3, $4, $5, $6,
                       $7, $8, $9,
                       $10, $11, $12, $13,
                       $14, $15, $16, $17,
                       $18, $19, $20
                   )"#,
            )
            .bind(log_id)
            .bind(project_id)
            .bind(clip_text(&logged_url, 500))
            .bind(truncated_for_webhook_log(
                &logged_text(&req_body, about),
                MAX_LOGGED_WEBHOOK_BODY_LENGTH,
            ))
            .bind(status_code)
            .bind(resp_body.as_deref())
            .bind(log_status)
            .bind(clip_text(&status_message, MAX_STATUS_MSG_LEN))
            .bind(attempts)
            .bind(about.incident_id)
            .bind(about.alert_id)
            .bind(about.monitor_id)
            .bind(about.scheduled_maintenance_id)
            .bind(about.status_page_id)
            .bind(about.status_page_announcement_id)
            .bind(about.user_id)
            .bind(about.team_id)
            .bind(about.on_call_duty_policy_id)
            .bind(about.on_call_duty_policy_escalation_rule_id)
            .bind(about.on_call_duty_policy_schedule_id)
            .execute(&self.pool)
            .await;
            if written.is_ok() {
                announce_insert("WebhookLog", &[log_id]).await;
            }
        }

        if let Some(tid) = about.user_on_call_log_timeline_id {
            let tl_status = if sent { "Sent" } else { "Error" };
            let _ = self
                .record_send_result(tid, tl_status, &status_message)
                .await;
        }

        ChannelDeliveryOutcome {
            sent,
            log_status: log_status.to_string(),
            status_message,
            provider_id: None,
            cost_cents: 0,
        }
    }
}
