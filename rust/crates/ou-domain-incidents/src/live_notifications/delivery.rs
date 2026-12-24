//! Per-channel on-call page delivery, push notification logging, timeline CAS
//! updates, timing telemetry, and workspace channel auto-invites.

use super::{
    fit, strip_duplicate_page_prefix, DispatchChannel, DispatchTargetMethod,
    LiveNotificationDispatcher, LoadedPageRow, PageContent, PushLogEntry, GLOBAL_CONFIG_ID,
};
use crate::call_keypad::{sign_keypad_token as sign_on_call_keypad_jwt, CallKeypadPrompt};
use crate::custom_channel_actions::{
    CUSTOM_CHANNEL_ACTION_TOKEN_PARAM, CUSTOM_CHANNEL_ACTION_TOKEN_PURPOSE,
};
use crate::escalation::ON_CALL_PAGE_SENT_STATUS_MESSAGE;
use crate::on_their_way;
use crate::page_links::{
    acknowledge_page_url, call_gather_input_url, pass_on_page_url, sign_page_link_token,
    PAGE_LINK_TOKEN_EXPIRES_IN_SECONDS,
};
use crate::pg::pg_err;
use crate::policy_runs::in_flight::level_in_flight;
use crate::policy_runs::user_on_call_pending::atomic_claim_notification_rule;
use crate::state::DomainError;
use chrono::{DateTime, Utc};
use ou_config::escape::escape_html;
use ou_config::EnvSource;
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceInviteReason, WorkspaceRecord};
use ou_delivery_ledger::timing::{self, PageStartMoment, ScheduledSendMoment};
use ou_delivery_ledger::{DeliveryChannel, DeliveryDispatch, DeliveryProvider};
use ou_i18n::DEFAULT_LANGUAGE;
use ou_notifications::custom_channel::{
    build_custom_channel_page_payload, build_custom_channel_test_payload,
    record_custom_channel_health, send_custom_channel, CustomChannelActionLinks,
    CustomChannelConfig, CustomChannelPageInput, CustomChannelPerson, CustomChannelRecord,
    CustomChannelReference, CustomChannelTestInput,
};
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::messaging_push::PushDeliveryLevel;
use ou_notifications::push_receipts::{ExpoPushReceiptQueue, PendingExpoPushReceipt};
use ou_notifications::push_support::{
    build_expo_push_client, classify_push_device_type, deactivate_gone_push_device,
    load_or_create_vapid_keys_with_pool, push_failure_reason, push_provider, send_push_to_device,
    DevicePushMessage, PushTransportKind, DEFAULT_VAPID_SUBJECT,
};
use ou_notifications::rules::{UserOnCallPageStatus, UserRuleEvaluationPolicy};
use ou_notifications::sending_health::record_server_sending_outcome;
use ou_notifications::voice_sms::{CallWords, GatewayActionLinks, TwimlStep};
use ou_notifications::whatsapp_templates::{build_on_call_whatsapp_page, WhatsAppTemplateId};
use ou_runtime::app_metrics::notification::{PageStartKind, SendSchedule};
use ou_runtime::job_places::WaitsOutside;
use ou_workers::user_notifications::{
    record_timeline_send_result_from, ChannelDispatcher, NotificationAbout,
};
use serde_json::{json, Map};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use uuid::Uuid;

struct MethodDeliveryContext<'a> {
    channel_dispatcher: &'a ChannelDispatcher,
    page: &'a LoadedPageRow,
    content: &'a PageContent,
    timeline_id_str: String,
    signing_key: String,
    base_url: &'a str,
    now: DateTime<Utc>,
    ack_link: String,
    pass_on_link: String,
    view_link: String,
    about: NotificationAbout,
    clean_title: &'a str,
    message: &'a str,
    repeat_number: u32,
}

/// What the notifications of one page have in common, read before any of them is written.
pub(super) struct PageToSend {
    page: LoadedPageRow,
    content: PageContent,
    message: String,
    channel_dispatcher: ChannelDispatcher,
    page_start: Option<PageStartMoment>,
    scheduled_send: Option<ScheduledSendMoment>,
}

/// One notification of a page, to one of the person's methods.
pub(super) struct NotificationToSend {
    id: Uuid,
    rule_id: Option<Uuid>,
    target: DispatchTargetMethod,
    push_level: Option<String>,
    repeat_number: u32,
}

impl NotificationToSend {
    pub(super) fn new(
        rule_id: Option<Uuid>,
        target: &DispatchTargetMethod,
        push_level: Option<&str>,
        repeat_number: u32,
    ) -> Self {
        Self {
            id: Uuid::new_v4(),
            rule_id,
            target: target.clone(),
            push_level: push_level.map(str::to_string),
            repeat_number,
        }
    }
}

struct AcceptedNotificationTiming<'a> {
    timeline_id_str: &'a str,
    stored_in_cache: bool,
    initial_page_start: Option<PageStartMoment>,
    initial_scheduled_send: Option<ScheduledSendMoment>,
    sent_at: DateTime<Utc>,
}

impl LiveNotificationDispatcher {
    async fn record_push_log(&self, entry: PushLogEntry<'_>) -> Option<Uuid> {
        let project_id = entry.about.project_id?;
        let log_id = Uuid::new_v4();
        match sqlx::query(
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
        .bind(log_id)
        .bind(project_id)
        .bind(fit(entry.title, 500))
        .bind(entry.body)
        .bind(entry.device_type.map(|s| fit(s, 100)))
        .bind(entry.device_name.map(|s| fit(s, 100)))
        .bind(entry.log_status)
        .bind(fit(entry.status_message, 500))
        .bind(entry.about.incident_id)
        .bind(entry.about.alert_id)
        .bind(entry.about.monitor_id)
        .bind(entry.about.scheduled_maintenance_id)
        .bind(entry.about.status_page_id)
        .bind(entry.about.status_page_announcement_id)
        .bind(entry.about.user_id)
        .bind(entry.about.team_id)
        .bind(entry.about.on_call_duty_policy_id)
        .bind(entry.about.on_call_duty_policy_escalation_rule_id)
        .bind(entry.about.on_call_duty_policy_schedule_id)
        .execute(&self.pool)
        .await
        {
            Ok(_) => Some(log_id),
            Err(err) => {
                tracing::warn!(
                    project_id = %project_id,
                    error = %err,
                    "Failed to record PushNotificationLog entry"
                );
                None
            }
        }
    }

    async fn deliver_email_page(
        &self,
        ctx: &MethodDeliveryContext<'_>,
        target: &DispatchTargetMethod,
    ) -> Result<String, String> {
        let page = ctx.page;
        let content = ctx.content;
        let clean_title = ctx.clean_title;
        let mut vars = Map::new();
        vars.insert("projectName".to_string(), json!(content.project_name));
        vars.insert("passOnLink".to_string(), json!(ctx.pass_on_link));
        vars.insert("currentState".to_string(), json!(content.state_name));
        vars.insert("currentStateColor".to_string(), json!(content.state_color));
        vars.insert("currentStateTextColor".to_string(), json!("#ffffff"));
        vars.insert(
            "resourcesAffected".to_string(),
            json!(content.resources_affected),
        );
        vars.insert(
            "rootCause".to_string(),
            json!(escape_html(&content.root_cause)),
        );
        if let Some(n) = content.page_again_number.filter(|&n| n > 0) {
            vars.insert(
                "pageAgainInfo".to_string(),
                json!(format!(
                    "Page again #{n}: this record has not been resolved yet."
                )),
            );
        }
        if let Some(ref by) = content.triggered_by_name {
            vars.insert(
                "personPageInfo".to_string(),
                json!(format!("{by} paged you.")),
            );
        }
        if let Some(ref note) = content.page_message {
            vars.insert("personPageMessage".to_string(), json!(escape_html(note)));
        }
        if content.is_observer_page {
            vars.insert(
                "observerPageInfo".to_string(),
                json!("FYI — you are being kept informed as an observer."),
            );
            vars.insert(
                "observerPageWhy".to_string(),
                json!("Responders are already handling this; marking it seen lets the team know you saw it."),
            );
        }

        let (template_name, subject) = if page.is_test_page {
            let subj = format!("[TEST] On-Call Test Page — {}", content.project_name);
            vars.insert("productName".to_string(), json!("OneUptime"));
            vars.insert(
                "whatItTests".to_string(),
                json!(if clean_title.is_empty() {
                    "This is a test page to confirm on-call notifications reach you."
                } else {
                    clean_title
                }),
            );
            vars.insert(
                "sentBy".to_string(),
                json!(content.triggered_by_name.as_deref().unwrap_or("OneUptime")),
            );
            vars.insert("acknowledgeLink".to_string(), json!(ctx.ack_link));
            ("OnCallTestPage.hbs", subj)
        } else if page.incident_id.is_some() {
            let subj = record_page_subject("Incident", content, clean_title);
            vars.insert("incidentNumber".to_string(), json!(content.record_number));
            vars.insert("incidentTitle".to_string(), json!(clean_title));
            vars.insert("incidentSeverity".to_string(), json!(content.severity_name));
            vars.insert(
                "incidentSeverityColor".to_string(),
                json!(content.severity_color),
            );
            vars.insert("incidentSeverityTextColor".to_string(), json!("#ffffff"));
            vars.insert(
                "incidentDescription".to_string(),
                json!(escape_html(&content.record_description)),
            );
            vars.insert("incidentViewLink".to_string(), json!(ctx.view_link));
            vars.insert("acknowledgeIncidentLink".to_string(), json!(ctx.ack_link));
            ("AcknowledgeIncident.hbs", subj)
        } else if page.alert_id.is_some() {
            let subj = record_page_subject("Alert", content, clean_title);
            vars.insert("alertNumber".to_string(), json!(content.record_number));
            vars.insert("alertTitle".to_string(), json!(clean_title));
            vars.insert("alertSeverity".to_string(), json!(content.severity_name));
            vars.insert(
                "alertSeverityColor".to_string(),
                json!(content.severity_color),
            );
            vars.insert("alertSeverityTextColor".to_string(), json!("#ffffff"));
            vars.insert(
                "alertDescription".to_string(),
                json!(escape_html(&content.record_description)),
            );
            vars.insert("alertViewLink".to_string(), json!(ctx.view_link));
            vars.insert("acknowledgeAlertLink".to_string(), json!(ctx.ack_link));
            ("AcknowledgeAlert.hbs", subj)
        } else if page.incident_episode_id.is_some() {
            let subj = record_page_subject("Incident Episode", content, clean_title);
            vars.insert("episodeNumber".to_string(), json!(content.record_number));
            vars.insert("incidentEpisodeTitle".to_string(), json!(clean_title));
            vars.insert(
                "incidentEpisodeSeverity".to_string(),
                json!(content.severity_name),
            );
            vars.insert(
                "incidentEpisodeSeverityColor".to_string(),
                json!(content.severity_color),
            );
            vars.insert(
                "incidentEpisodeSeverityTextColor".to_string(),
                json!("#ffffff"),
            );
            vars.insert(
                "incidentEpisodeDescription".to_string(),
                json!(escape_html(&content.record_description)),
            );
            vars.insert("episodeViewLink".to_string(), json!(ctx.view_link));
            vars.insert(
                "acknowledgeIncidentEpisodeLink".to_string(),
                json!(ctx.ack_link),
            );
            ("AcknowledgeIncidentEpisode.hbs", subj)
        } else if page.alert_episode_id.is_some() {
            let subj = record_page_subject("Alert Episode", content, clean_title);
            vars.insert("episodeNumber".to_string(), json!(content.record_number));
            vars.insert("alertEpisodeTitle".to_string(), json!(clean_title));
            vars.insert(
                "alertEpisodeSeverity".to_string(),
                json!(content.severity_name),
            );
            vars.insert(
                "alertEpisodeSeverityColor".to_string(),
                json!(content.severity_color),
            );
            vars.insert(
                "alertEpisodeSeverityTextColor".to_string(),
                json!("#ffffff"),
            );
            vars.insert(
                "alertEpisodeDescription".to_string(),
                json!(escape_html(&content.record_description)),
            );
            vars.insert("episodeViewLink".to_string(), json!(ctx.view_link));
            vars.insert(
                "acknowledgeAlertEpisodeLink".to_string(),
                json!(ctx.ack_link),
            );
            ("AcknowledgeAlertEpisode.hbs", subj)
        } else {
            let subj = format!(
                "ACTION REQUIRED: {} — {}",
                fit(clean_title, 120),
                content.project_name
            );
            vars.insert("title".to_string(), json!(clean_title));
            vars.insert(
                "message".to_string(),
                json!(format!(
                    "<p>{}</p><p><a href=\"{}\">Acknowledge</a> | <a href=\"{}\">Escalate</a></p>",
                    escape_html(clean_title),
                    escape_html(&ctx.ack_link),
                    escape_html(&ctx.pass_on_link),
                )),
            );
            ("SimpleMessage.hbs", subj)
        };

        vars.insert("subject".to_string(), json!(subject));
        vars.insert("preheader".to_string(), json!(fit(clean_title, 140)));

        let envelope = EmailEnvelope {
            subject,
            is_subject_literal: true,
            template_type: Some(template_name.to_string()),
            vars,
            ..EmailEnvelope::default()
        };
        let out = ctx
            .channel_dispatcher
            .send_email(&target.destination, envelope, &ctx.about, None)
            .await;
        if out.sent {
            Ok(out.status_message)
        } else {
            Err(out.status_message)
        }
    }

    async fn deliver_sms_page(
        &self,
        ctx: &MethodDeliveryContext<'_>,
        target: &DispatchTargetMethod,
    ) -> Result<String, String> {
        let short_ack = self.create_short_link(&ctx.ack_link).await;
        let sms_body = if ctx.page.is_test_page {
            format!(
                "TEST page from OneUptime ({}): {}. Confirm: {}",
                ctx.content.project_name,
                fit(ctx.clean_title, 90),
                short_ack
            )
        } else if ctx.content.is_observer_page {
            format!(
                "OneUptime FYI ({}): {}. Mark seen: {}",
                ctx.content.project_name,
                fit(ctx.clean_title, 95),
                short_ack
            )
        } else {
            format!(
                "OneUptime ({}): {}. Ack: {}",
                ctx.content.project_name,
                fit(ctx.clean_title, 100),
                short_ack
            )
        };
        let out = ctx
            .channel_dispatcher
            .send_sms(&target.destination, &sms_body, &ctx.about)
            .await;
        if out.sent {
            Ok(out.status_message)
        } else {
            Err(out.status_message)
        }
    }

    async fn deliver_call_page(
        &self,
        ctx: &MethodDeliveryContext<'_>,
        target: &DispatchTargetMethod,
    ) -> Result<String, String> {
        let page = ctx.page;
        let content = ctx.content;
        let prompt_text = if page.is_test_page {
            "Press 1 to acknowledge this test page.".to_string()
        } else if content.is_observer_page {
            "Press 1 to mark this page as seen.".to_string()
        } else {
            "Press 1 to acknowledge, or press 2 to escalate.".to_string()
        };
        let no_input_text = "No input received. Good bye.".to_string();
        let mut answers = Map::new();
        answers.insert(
            "1".to_string(),
            json!({
                "sayMessage": if page.is_test_page {
                    "Thank you. This test page has been acknowledged. Good bye."
                } else if content.is_observer_page {
                    "Thank you. This page has been marked as seen. Good bye."
                } else {
                    "Thank you. This page has been acknowledged. Good bye."
                }
            }),
        );
        if !page.is_test_page && !content.is_observer_page {
            answers.insert(
                "2".to_string(),
                json!({
                    "sayMessage": "This page has been escalated to the next responder. Good bye."
                }),
            );
        }
        answers.insert(
            "default".to_string(),
            json!({
                "sayMessage": "Invalid input. Good bye."
            }),
        );
        let prompt = CallKeypadPrompt {
            say_message: prompt_text.clone(),
            no_input_message: no_input_text.clone(),
            timeout_in_seconds: 10,
        };
        let said = if page.is_test_page {
            format!(
                "This is a test on-call page from One Uptime for project {}. {}.",
                content.project_name, ctx.clean_title
            )
        } else {
            format!(
                "This is an on-call page from One Uptime for project {}. {}.",
                content.project_name, ctx.clean_title
            )
        };
        let words = CallWords {
            // The words are English whatever language the person reads.
            language: DEFAULT_LANGUAGE,
            write: &|_, voice| {
                let signing_key = &ctx.signing_key;
                let keypad_token = if signing_key.is_empty() {
                    String::new()
                } else {
                    let timeline = Some(ctx.timeline_id_str.as_str());
                    let question = Some(&prompt);
                    sign_on_call_keypad_jwt(
                        signing_key,
                        timeline,
                        &answers,
                        question,
                        voice,
                        ctx.now,
                    )
                    .unwrap_or_default()
                };
                let steps = vec![
                    TwimlStep::Gather {
                        action_url: call_gather_input_url(
                            ctx.base_url,
                            &ctx.timeline_id_str,
                            &keypad_token,
                        ),
                        num_digits: 1,
                        timeout_seconds: 10,
                        intro_message: format!("{said} {prompt_text}"),
                        no_input_message: Some(no_input_text.clone()),
                    },
                    TwimlStep::Hangup,
                ];
                // Without the question, which a gateway asks in its own way.
                (said.clone(), steps)
            },
        };
        let out = ctx
            .channel_dispatcher
            .make_call_in_their_language(&target.destination, &words, &ctx.about)
            .await;
        if out.sent {
            Ok(out.status_message)
        } else {
            Err(out.status_message)
        }
    }

    async fn deliver_push_page(
        &self,
        ctx: &MethodDeliveryContext<'_>,
        target: &DispatchTargetMethod,
        push_level_override: Option<&str>,
    ) -> Result<String, String> {
        if let Some(refused) = ctx
            .channel_dispatcher
            .refuse_for_blocked_project(DeliveryChannel::Push, &ctx.about)
            .await
        {
            return Err(refused.status_message);
        }
        let page = ctx.page;
        let content = ctx.content;
        let clean_title = ctx.clean_title;
        let device_type = target.extra.as_deref().unwrap_or("");
        let push_title = if page.is_test_page {
            "TEST: OneUptime On-Call Test Page".to_string()
        } else if content.is_observer_page {
            format!("FYI: {}", fit(clean_title, 120))
        } else if ctx.repeat_number > 0 {
            format!(
                "On-Call Page (Repeat #{}): {}",
                ctx.repeat_number,
                fit(clean_title, 100)
            )
        } else if !content.record_number.is_empty() {
            format!("{} — {}", content.record_number, fit(clean_title, 120))
        } else {
            fit(clean_title, 120)
        };
        let push_body = if page.is_test_page {
            format!(
                "Test page for {}. Tap to confirm pages reach you.",
                content.project_name
            )
        } else if let Some(ref note) = content.page_message {
            format!("{} — {}", content.project_name, fit(note, 180))
        } else {
            format!(
                "Project: {} — {}",
                content.project_name,
                fit(clean_title, 180)
            )
        };

        let (entity_type, entity_id, event_type_key, title_field) = if page.is_test_page {
            (
                "test-page",
                ctx.timeline_id_str.clone(),
                "on-call-test-page",
                "title",
            )
        } else if let Some(inc_id) = page.incident_id {
            (
                "incident",
                inc_id.to_string(),
                "incident-created",
                "incidentTitle",
            )
        } else if let Some(alert_id) = page.alert_id {
            ("alert", alert_id.to_string(), "alert-created", "alertTitle")
        } else if let Some(ep_id) = page.incident_episode_id {
            (
                "incident-episode",
                ep_id.to_string(),
                "incident-episode-created",
                "episodeTitle",
            )
        } else if let Some(ep_id) = page.alert_episode_id {
            (
                "alert-episode",
                ep_id.to_string(),
                "alert-episode-created",
                "episodeTitle",
            )
        } else {
            (
                "test-page",
                ctx.timeline_id_str.clone(),
                "on-call-page",
                "title",
            )
        };

        let mut data: BTreeMap<String, String> = BTreeMap::new();
        data.insert("type".to_string(), event_type_key.to_string());
        data.insert("entityType".to_string(), entity_type.to_string());
        data.insert("entityId".to_string(), entity_id);
        data.insert("projectId".to_string(), page.project_id.to_string());
        data.insert("projectName".to_string(), content.project_name.clone());
        data.insert(title_field.to_string(), clean_title.to_string());
        data.insert("url".to_string(), ctx.view_link.clone());
        data.insert("acknowledgeUrl".to_string(), ctx.ack_link.clone());
        data.insert(
            "userOnCallLogTimelineId".to_string(),
            ctx.timeline_id_str.clone(),
        );
        if content.is_observer_page {
            data.insert("isObserverPage".to_string(), "true".to_string());
        }

        let rule_wants_critical = match push_level_override.map(str::trim) {
            Some(lvl) if lvl.eq_ignore_ascii_case("Standard") => false,
            Some(lvl) if lvl.eq_ignore_ascii_case("Critical") => true,
            _ => true,
        };
        let is_critical_delivery =
            target.is_critical && rule_wants_critical && !content.is_observer_page;
        let level = if is_critical_delivery {
            PushDeliveryLevel::Critical
        } else {
            PushDeliveryLevel::Standard
        };
        let category_id = if page.is_test_page {
            "ON_CALL_TEST_PAGE"
        } else if content.is_observer_page {
            "ON_CALL_OBSERVER_PAGE"
        } else {
            "ON_CALL_PAGE"
        };
        let env = self
            .env
            .clone()
            .unwrap_or_else(|| EnvSource::from_process_env().unwrap_or_default());
        let expo_client = if self.expo_push_client_overridden {
            self.expo_push_client.clone()
        } else {
            build_expo_push_client(
                env.get_non_empty("EXPO_ACCESS_TOKEN").as_deref(),
                env.get_non_empty("PUSH_NOTIFICATION_RELAY_URL").as_deref(),
            )
        };
        let vapid_keys = if classify_push_device_type(Some(device_type), &target.destination)
            == PushTransportKind::WebPush
        {
            let enc_secret = self.encryption_secret.clone();
            let prev_secret = self.previous_encryption_secret.clone();
            load_or_create_vapid_keys_with_pool(
                &self.pool,
                env.get_non_empty("VAPID_PUBLIC_KEY").as_deref(),
                env.get_non_empty("VAPID_PRIVATE_KEY").as_deref(),
                move |plain| {
                    if enc_secret.is_empty() {
                        Ok(plain.to_owned())
                    } else {
                        Ok(ou_crypto::encrypt(plain, &enc_secret))
                    }
                },
                move |stored| {
                    let trimmed = stored.trim();
                    if trimmed.starts_with(ou_crypto::ENCRYPTED_VALUE_PREFIX)
                        && !self.encryption_secret.is_empty()
                    {
                        ou_crypto::decrypt_with_rotation(
                            trimmed,
                            &self.encryption_secret,
                            prev_secret.as_deref(),
                        )
                        .map_err(|e| e.to_string())
                    } else {
                        Ok(trimmed.to_owned())
                    }
                },
            )
            .await
            .ok()
            .flatten()
        } else {
            None
        };
        let vapid_subject = env
            .get_non_empty("VAPID_SUBJECT")
            .unwrap_or_else(|| DEFAULT_VAPID_SUBJECT.to_owned());
        let webhook_ssrf_policy = self.effective_webhook_ssrf_policy(&env);
        let enforce_web_push_allowlist = !webhook_ssrf_policy.allow_private_networks;
        let push_tag = if page.is_test_page {
            "oneuptime-test-page"
        } else if page.incident_id.is_some() {
            "incident-created"
        } else if page.alert_id.is_some() {
            "alert-created"
        } else if page.incident_episode_id.is_some() {
            "incident-episode-created"
        } else if page.alert_episode_id.is_some() {
            "alert-episode-created"
        } else {
            "oneuptime-notification"
        };
        let msg = DevicePushMessage {
            device_token: &target.destination,
            device_type: Some(device_type),
            title: &push_title,
            body: &push_body,
            url: Some(&ctx.view_link),
            level,
            sound_name: if is_critical_delivery {
                target.critical_sound.as_deref()
            } else {
                None
            },
            volume: if is_critical_delivery {
                target
                    .critical_volume
                    .map(|v| (f32::from(v) / 100.0).clamp(0.1, 1.0))
            } else {
                None
            },
            category_id: Some(category_id),
            data,
            tag: Some(push_tag),
            icon: None,
            badge: None,
            require_interaction: !page.is_test_page,
        };
        // The page's push, sent here rather than by the channel dispatcher, counted for
        // OneUptime Health > Delivery as the Node release's push sender counted it, and
        // timed from its hand-over to the push service.
        let mut delivery = DeliveryDispatch::start(DeliveryChannel::Push)
            .on_call_page(true)
            .for_project(Some(page.project_id));
        let dispatch = send_push_to_device(
            &msg,
            &expo_client,
            vapid_keys.as_ref(),
            &vapid_subject,
            enforce_web_push_allowlist,
            &webhook_ssrf_policy,
        )
        .outside()
        .await;
        delivery.set_provider(push_provider(&dispatch));
        delivery.set_failure_reason(push_failure_reason(&dispatch));
        delivery.end_as_sent(dispatch.accepted);

        if dispatch.device_gone {
            let _ = deactivate_gone_push_device(&self.pool, &target.destination, None).await;
        }
        let log_status = if dispatch.accepted {
            "Success"
        } else {
            "Error"
        };
        let push_log_id = self
            .record_push_log(PushLogEntry {
                title: &push_title,
                body: &push_body,
                device_type: Some(device_type),
                device_name: target.device_name.as_deref(),
                log_status,
                status_message: &dispatch.status_message,
                about: &ctx.about,
            })
            .await;
        let receipt =
            PendingExpoPushReceipt::of(&dispatch, &expo_client, &target.destination, Utc::now());
        if let (Some(cache), Some(mut receipt)) = (&self.cache, receipt) {
            receipt.push_log_id = push_log_id;
            receipt.user_on_call_log_timeline_id = ctx.about.user_on_call_log_timeline_id;
            receipt.project_id = Some(page.project_id);
            let queue = ExpoPushReceiptQueue::new(Arc::clone(cache));
            queue.add(&[receipt]).await;
        }
        if let Some(outcome) = dispatch.server_outcome() {
            let _ = record_server_sending_outcome(&self.pool, &outcome).await;
        }
        if dispatch.accepted {
            Ok(dispatch.status_message)
        } else {
            Err(dispatch.status_message)
        }
    }

    async fn deliver_telegram_page(
        &self,
        ctx: &MethodDeliveryContext<'_>,
        target: &DispatchTargetMethod,
    ) -> Result<String, String> {
        let short_ack = self.create_short_link(&ctx.ack_link).await;
        let short_pass = self.create_short_link(&ctx.pass_on_link).await;
        let html = if ctx.page.is_test_page {
            format!(
                "<b>[TEST] OneUptime On-Call Test Page</b>\n\nProject: {}\n{}\n\n<a href=\"{}\">Acknowledge test page</a>",
                escape_html(&ctx.content.project_name),
                escape_html(ctx.clean_title),
                escape_html(&short_ack),
            )
        } else {
            format!(
                "🚨 <b>OneUptime On-Call Page</b>\n\nProject: {}\n{}\n\n<a href=\"{}\">Acknowledge</a> | <a href=\"{}\">Escalate</a>",
                escape_html(&ctx.content.project_name),
                escape_html(ctx.clean_title),
                escape_html(&short_ack),
                escape_html(&short_pass)
            )
        };
        let out = ctx
            .channel_dispatcher
            .send_telegram(&target.destination, &html, Some("HTML"), &ctx.about)
            .await;
        if out.sent {
            Ok(out.status_message)
        } else {
            Err(out.status_message)
        }
    }

    async fn deliver_whatsapp_page(
        &self,
        ctx: &MethodDeliveryContext<'_>,
        target: &DispatchTargetMethod,
    ) -> Result<String, String> {
        let short_ack = self.create_short_link(&ctx.ack_link).await;
        let short_view = self.create_short_link(&ctx.view_link).await;
        let template_id = if ctx.page.alert_id.is_some() {
            WhatsAppTemplateId::AlertCreated
        } else if ctx.page.incident_episode_id.is_some() {
            WhatsAppTemplateId::IncidentEpisodeCreated
        } else if ctx.page.alert_episode_id.is_some() {
            WhatsAppTemplateId::AlertEpisodeCreated
        } else {
            WhatsAppTemplateId::IncidentCreated
        };
        let built = build_on_call_whatsapp_page(
            template_id,
            &ctx.content.record_number,
            ctx.clean_title,
            &ctx.content.project_name,
            &short_ack,
            &short_view,
        );
        let out = ctx
            .channel_dispatcher
            .send_whatsapp(
                &target.destination,
                &built.template_key,
                &built.language_code,
                &built.body_template,
                &built.ordered_param_names,
                &built.variables,
                &built.preview_text,
                &ctx.about,
            )
            .await;
        if out.sent {
            Ok(out.status_message)
        } else {
            Err(out.status_message)
        }
    }

    async fn deliver_workspace_dm_page(
        &self,
        ctx: &MethodDeliveryContext<'_>,
        target: &DispatchTargetMethod,
    ) -> Result<String, String> {
        let short_ack = self.create_short_link(&ctx.ack_link).await;
        let short_pass = self.create_short_link(&ctx.pass_on_link).await;
        let (platform, md) = match target.channel {
            DispatchChannel::Slack => (
                "Slack",
                format!(
                    "🚨 *OneUptime On-Call Page* ({})\n\n{}\n\n<{short_ack}|Acknowledge> | <{short_pass}|Escalate>",
                    ctx.content.project_name, ctx.clean_title
                ),
            ),
            DispatchChannel::MicrosoftTeams => (
                "MicrosoftTeams",
                format!(
                    "🚨 **OneUptime On-Call Page** ({})\n\n{}\n\n[Acknowledge]({short_ack}) | [Escalate]({short_pass})",
                    ctx.content.project_name, ctx.clean_title
                ),
            ),
            _ => (
                "Mattermost",
                format!(
                    "🚨 **OneUptime On-Call Page** ({})\n\n{}\n\n[Acknowledge]({short_ack}) | [Escalate]({short_pass})",
                    ctx.content.project_name, ctx.clean_title
                ),
            ),
        };
        let out = ctx
            .channel_dispatcher
            .send_workspace_dm(
                platform,
                &target.destination,
                "OneUptime On-Call Page",
                &md,
                &ctx.about,
            )
            .await;
        if out.sent {
            Ok(out.status_message)
        } else {
            Err(out.status_message)
        }
    }

    async fn deliver_webhook_page(
        &self,
        ctx: &MethodDeliveryContext<'_>,
        target: &DispatchTargetMethod,
    ) -> Result<String, String> {
        let page = ctx.page;
        let content = ctx.content;
        let event_name = if page.is_test_page {
            "on-call.testPage.created"
        } else if page.incident_id.is_some() {
            "on-call.incident.created"
        } else if page.alert_id.is_some() {
            "on-call.alert.created"
        } else if page.incident_episode_id.is_some() {
            "on-call.incidentEpisode.created"
        } else if page.alert_episode_id.is_some() {
            "on-call.alertEpisode.created"
        } else {
            "on-call.page"
        };
        let payload = json!({
            "eventType": event_name,
            "projectId": page.project_id.to_string(),
            "projectName": content.project_name,
            "executionLogId": page.execution_log_id.to_string(),
            "userId": page.user_id.to_string(),
            "userOnCallLogTimelineId": ctx.timeline_id_str,
            "title": ctx.clean_title,
            "recordNumber": content.record_number,
            "severity": content.severity_name,
            "state": content.state_name,
            "viewUrl": ctx.view_link,
            "acknowledgeUrl": ctx.ack_link,
            "escalateUrl": ctx.pass_on_link,
            "isObserverPage": content.is_observer_page,
            "isTestPage": page.is_test_page,
            "message": ctx.message,
        });
        let out = ctx
            .channel_dispatcher
            .send_webhook(
                &target.destination,
                target.secret.as_deref(),
                Some(event_name),
                &payload,
                &ctx.about,
            )
            .await;
        if out.sent {
            Ok(out.status_message)
        } else {
            Err(out.status_message)
        }
    }

    /// Delivers an on-call page to an installation `CustomNotificationChannel` (HTTP or MQTT)
    /// using the canonical v1 payload (`build_custom_channel_page_payload` /
    /// `build_custom_channel_test_payload`), `send_custom_channel`, and
    /// `record_custom_channel_health` — without writing into project `"WebhookLog"` (`A4-T5-11`).
    async fn deliver_custom_channel_page(
        &self,
        ctx: &MethodDeliveryContext<'_>,
        target: &DispatchTargetMethod,
    ) -> Result<String, String> {
        // Respect Enterprise license gating (records `NotSent` on timeline & ledger without
        // contacting any endpoint or writing `"WebhookLog"`).
        if !ctx.channel_dispatcher.custom_channels_are_active() {
            let out = ctx
                .channel_dispatcher
                .send_custom_channel_page(
                    &target.destination,
                    target.secret.as_deref(),
                    None,
                    &json!({}),
                    &ctx.about,
                )
                .await;
            return Err(out.status_message);
        }
        if let Some(refused) = ctx
            .channel_dispatcher
            .refuse_for_blocked_project(DeliveryChannel::CustomChannel, &ctx.about)
            .await
        {
            return Err(refused.status_message);
        }

        let page = ctx.page;
        let content = ctx.content;
        let channel_name = target
            .custom_channel_name
            .as_deref()
            .unwrap_or("")
            .to_string();
        let fallback_cfg = CustomChannelConfig {
            id: Some(target.method_id),
            name: channel_name.clone(),
            transport: "http".to_string(),
            webhook_url: Some(target.destination.clone()),
            secret: target.secret.clone(),
            delivery_health: None,
            mqtt: None,
        };
        let channel_cfg = target.custom_channel.as_ref().unwrap_or(&fallback_cfg);

        let channel_ref = CustomChannelReference {
            id: target.method_id.to_string(),
            name: channel_cfg.name.clone(),
        };
        let project_ref = CustomChannelReference {
            id: page.project_id.to_string(),
            name: content.project_name.clone(),
        };

        let user_row: Option<(Option<String>, Option<String>)> = sqlx::query_as(
            r#"SELECT "name", "email" FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(page.user_id)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten();
        let user = CustomChannelPerson {
            id: page.user_id.to_string(),
            name: user_row
                .as_ref()
                .and_then(|(n, _)| n.clone())
                .unwrap_or_default(),
            email: user_row
                .as_ref()
                .and_then(|(_, e)| e.clone())
                .unwrap_or_default(),
        };

        let (event_name, payload) = if page.is_test_page {
            (
                "test",
                build_custom_channel_test_payload(&CustomChannelTestInput {
                    sent_at: ctx.now,
                    channel: channel_ref,
                    project: Some(project_ref),
                    user,
                }),
            )
        } else {
            let (event, record_type, record_id) = if let Some(id) = page.incident_id {
                ("on-call.incident.created", "incident", id)
            } else if let Some(id) = page.alert_id {
                ("on-call.alert.created", "alert", id)
            } else if let Some(id) = page.incident_episode_id {
                ("on-call.incidentEpisode.created", "incidentEpisode", id)
            } else if let Some(id) = page.alert_episode_id {
                ("on-call.alertEpisode.created", "alertEpisode", id)
            } else {
                (
                    "on-call.incident.created",
                    "incident",
                    page.execution_log_id,
                )
            };

            let policy_ref = match page.policy_id {
                Some(pid) => {
                    let pname: Option<String> = sqlx::query_scalar(
                        r#"SELECT "name" FROM "OnCallDutyPolicy" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                    )
                    .bind(pid)
                    .fetch_optional(&self.pool)
                    .await
                    .ok()
                    .flatten();
                    Some(CustomChannelReference {
                        id: pid.to_string(),
                        name: pname.unwrap_or_default(),
                    })
                }
                None => None,
            };
            let rule_ref = match page.escalation_rule_id {
                Some(rid) => {
                    let rname: Option<String> = sqlx::query_scalar(
                        r#"SELECT "name" FROM "OnCallDutyPolicyEscalationRule" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                    )
                    .bind(rid)
                    .fetch_optional(&self.pool)
                    .await
                    .ok()
                    .flatten();
                    Some(CustomChannelReference {
                        id: rid.to_string(),
                        name: rname.unwrap_or_default(),
                    })
                }
                None => None,
            };
            let team_ref = match page.team_id {
                Some(team_id) => {
                    let name: Option<String> = sqlx::query_scalar(
                        r#"SELECT "name" FROM "Team" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                    )
                    .bind(team_id)
                    .fetch_optional(&self.pool)
                    .await
                    .ok()
                    .flatten();
                    Some(CustomChannelReference {
                        id: team_id.to_string(),
                        name: name.unwrap_or_default(),
                    })
                }
                None => None,
            };

            let links = page_action_links(
                &ctx.signing_key,
                ctx.base_url,
                &ctx.timeline_id_str,
                ctx.now,
            );
            let payload = build_custom_channel_page_payload(&CustomChannelPageInput {
                event: event.to_string(),
                notification_id: ctx.timeline_id_str.clone(),
                sent_at: ctx.now,
                channel: channel_ref,
                title: ctx.clean_title.to_string(),
                message: ctx.message.to_string(),
                project: project_ref,
                team: team_ref,
                user,
                record_type: record_type.to_string(),
                record: CustomChannelRecord {
                    id: record_id.to_string(),
                    number: (!content.record_number.trim().is_empty())
                        .then(|| content.record_number.clone()),
                    title: content.record_title.clone(),
                    description: content.record_description.clone(),
                    severity: (!content.severity_name.trim().is_empty())
                        .then(|| content.severity_name.clone()),
                    state: (!content.state_name.trim().is_empty())
                        .then(|| content.state_name.clone()),
                    url: Some(ctx.view_link.clone()),
                },
                on_call_policy: policy_ref,
                escalation_rule: rule_ref,
                is_page_again: content.page_again_number.unwrap_or(0) > 0,
                is_observer_page: content.is_observer_page,
                actions: CustomChannelActionLinks {
                    acknowledge: links.acknowledge,
                    escalate: links.escalate,
                    resolve: links.resolve,
                },
            });
            (event, payload)
        };

        let env = self
            .env
            .clone()
            .unwrap_or_else(|| EnvSource::from_process_env().unwrap_or_default());
        let ssrf_policy = self.effective_webhook_ssrf_policy(&env);
        let mut delivery = DeliveryDispatch::start(DeliveryChannel::CustomChannel)
            .via(DeliveryProvider::CustomChannel)
            .to_custom_channel(target.custom_channel_identity())
            .on_call_page(true)
            .for_project(Some(page.project_id));

        let outcome = send_custom_channel(&ssrf_policy, channel_cfg, event_name, &payload, None)
            .outside()
            .await;

        if let Some(failure) = outcome.failure {
            delivery.set_failure_reason(Some(failure.as_str().to_string()));
        }
        delivery.end_as_sent(outcome.delivered);

        record_custom_channel_health(
            &self.pool,
            target.method_id,
            channel_cfg.delivery_health.as_ref(),
            &outcome,
            Utc::now(),
        )
        .await;

        if outcome.delivered {
            Ok(outcome.status_message)
        } else {
            Err(outcome.status_message)
        }
    }

    /// Sends one notification via [`ChannelDispatcher`] (or `send_web_push` / `send_unified_push`
    /// for browser & UnifiedPush devices), writing channel logs, using canonical signed
    /// `pageToken`/`keypadToken` links (`#14415`), and updating `UserOnCallLogTimeline` via CAS.
    async fn deliver_to_method(
        &self,
        of: &PageToSend,
        notification: &NotificationToSend,
    ) -> Result<String, String> {
        let PageToSend {
            page,
            content,
            message,
            channel_dispatcher,
            ..
        } = of;
        let target = &notification.target;
        let now = Utc::now();
        let signing_key = self.resolve_signing_key().await;
        let timeline_id_str = notification.id.to_string();
        let page_token = if !signing_key.is_empty() {
            sign_page_link_token(&signing_key, &timeline_id_str, now)
        } else {
            None
        };
        let base_url = self.public_base_url.trim_end_matches('/');
        let ack_link = acknowledge_page_url(base_url, &timeline_id_str, page_token.as_deref());
        let pass_on_link = pass_on_page_url(base_url, &timeline_id_str, page_token.as_deref());
        let view_link = if page.is_test_page {
            format!(
                "{base_url}/dashboard/{}/on-call-duty/policies",
                page.project_id
            )
        } else if let Some(inc_id) = page.incident_id {
            format!(
                "{base_url}/dashboard/{}/incidents/{inc_id}",
                page.project_id
            )
        } else if let Some(alert_id) = page.alert_id {
            format!("{base_url}/dashboard/{}/alerts/{alert_id}", page.project_id)
        } else if let Some(ep_id) = page.incident_episode_id {
            format!(
                "{base_url}/dashboard/{}/incidents/episodes/{ep_id}",
                page.project_id
            )
        } else if let Some(ep_id) = page.alert_episode_id {
            format!(
                "{base_url}/dashboard/{}/alerts/episodes/{ep_id}",
                page.project_id
            )
        } else {
            format!("{base_url}/dashboard/{}", page.project_id)
        };

        let about = NotificationAbout {
            project_id: Some(page.project_id),
            user_id: Some(page.user_id),
            incident_id: page.incident_id,
            alert_id: page.alert_id,
            incident_episode_id: page.incident_episode_id,
            alert_episode_id: page.alert_episode_id,
            on_call_duty_policy_id: page.policy_id,
            on_call_duty_policy_escalation_rule_id: page.escalation_rule_id,
            on_call_duty_policy_schedule_id: page.schedule_id,
            team_id: page.team_id,
            user_on_call_log_timeline_id: Some(notification.id),
            custom_channel: target.custom_channel_identity(),
            page_links: Some(page_action_links(
                &signing_key,
                base_url,
                &timeline_id_str,
                now,
            )),
            ..NotificationAbout::default()
        };

        let display_title = if content.record_title.trim().is_empty() {
            message.trim()
        } else {
            content.record_title.trim()
        };
        let clean_title = strip_duplicate_page_prefix(display_title);

        let ctx = MethodDeliveryContext {
            channel_dispatcher,
            page,
            content,
            timeline_id_str,
            signing_key,
            base_url,
            now,
            ack_link,
            pass_on_link,
            view_link,
            about,
            clean_title,
            message,
            repeat_number: notification.repeat_number,
        };

        match target.channel {
            DispatchChannel::Email => self.deliver_email_page(&ctx, target).await,
            DispatchChannel::Sms => self.deliver_sms_page(&ctx, target).await,
            DispatchChannel::Call => self.deliver_call_page(&ctx, target).await,
            DispatchChannel::Push => {
                self.deliver_push_page(&ctx, target, notification.push_level.as_deref())
                    .await
            }
            DispatchChannel::Telegram => self.deliver_telegram_page(&ctx, target).await,
            DispatchChannel::WhatsApp => self.deliver_whatsapp_page(&ctx, target).await,
            DispatchChannel::Slack
            | DispatchChannel::MicrosoftTeams
            | DispatchChannel::Mattermost => self.deliver_workspace_dm_page(&ctx, target).await,
            DispatchChannel::Webhook => self.deliver_webhook_page(&ctx, target).await,
            DispatchChannel::CustomChannel => self.deliver_custom_channel_page(&ctx, target).await,
        }
    }

    /// What the notifications of `page` need, read before any of them is written.
    pub(super) async fn page_to_send(
        &self,
        page: &LoadedPageRow,
        message: &str,
        is_level_delivery: bool,
    ) -> PageToSend {
        let (page_start, scheduled_send) = self
            .resolve_initial_notification_timing(page, is_level_delivery)
            .await;
        PageToSend {
            page: page.clone(),
            content: self.load_page_content(page, message).await,
            message: message.to_string(),
            channel_dispatcher: self.build_channel_dispatcher(),
            page_start,
            scheduled_send,
        }
    }

    /// Writes the notifications of one rule as "Sending", all of them or none. With `claim`
    /// the page notes with them that the rule ran, so no rule runs twice and none is lost by a
    /// server that stops in between; `false`, and nothing is written, when it ran already.
    pub(super) async fn write_notifications(
        &self,
        page: &LoadedPageRow,
        claim: Option<&str>,
        notifications: &[NotificationToSend],
    ) -> Result<bool, DomainError> {
        const CONTEXT: &str = "live_notifications.delivery";
        let mut tx = self.pool.begin().await.map_err(pg_err(CONTEXT))?;
        if let Some(claim) = claim {
            let claimed_at = Utc::now().to_rfc3339();
            let page_id = page.user_on_call_log_id;
            if !atomic_claim_notification_rule(&mut *tx, page_id, claim, &claimed_at)
                .await
                .map_err(pg_err(CONTEXT))?
            {
                return Ok(false);
            }
        }
        for notification in notifications {
            let target = &notification.target;
            let method_col = target.channel.timeline_column();
            let initial_msg = target
                .channel
                .sending_message(&target.destination, notification.repeat_number);
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"INSERT INTO "UserOnCallLogTimeline" (
                       "_id", "projectId", "userId", "userNotificationLogId",
                       "userNotificationRuleId", "onCallDutyPolicyId",
                       "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId",
                       "onCallDutyPolicyEscalationRuleId", "userNotificationEventType",
                       "triggeredByIncidentId", "triggeredByAlertId",
                       "triggeredByIncidentEpisodeId", "triggeredByAlertEpisodeId",
                       "status", "statusMessage", "{method_col}", "userBelongsToTeamId", "version",
                       "createdByActorType", "createdAt", "updatedAt"
                   )
                   VALUES (
                       $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14,
                       'Sending', $15, $16, $17, 1, 'System', clock_timestamp(), clock_timestamp()
                   )"#
            )))
            .bind(notification.id)
            .bind(page.project_id)
            .bind(page.user_id)
            .bind(page.user_on_call_log_id)
            .bind(notification.rule_id)
            .bind(page.policy_id)
            .bind(page.execution_log_id)
            .bind(page.execution_log_timeline_id)
            .bind(page.escalation_rule_id)
            .bind(fit(&page.event_type, 100))
            .bind(page.incident_id)
            .bind(page.alert_id)
            .bind(page.incident_episode_id)
            .bind(page.alert_episode_id)
            .bind(fit(&initial_msg, 500))
            .bind(target.method_id)
            .bind(page.team_id)
            .execute(&mut *tx)
            .await
            .map_err(pg_err(CONTEXT))?;
        }
        tx.commit().await.map_err(pg_err(CONTEXT))?;
        Ok(true)
    }

    /// Tells the feed of the notifications [`Self::write_notifications`] wrote, and sends them
    /// behind whoever pages.
    pub(super) async fn send_behind(
        &self,
        page: PageToSend,
        notifications: Vec<NotificationToSend>,
    ) {
        if let Some(feed) = &self.paging_feed {
            let ids: Vec<Uuid> = notifications.iter().map(|sent| sent.id).collect();
            feed.notifications_created(&ids).await;
        }
        let sending = Arc::new((self.clone(), page));
        for notification in notifications {
            let sending = Arc::clone(&sending);
            on_their_way::send(notification.target.channel, async move {
                let (dispatcher, page) = &*sending;
                // Boxed, so that one that stands in line takes little room.
                Box::pin(dispatcher.send_notification(page, &notification)).await;
            });
        }
    }

    /// Sends one notification, and writes what became of it.
    async fn send_notification(&self, of: &PageToSend, notification: &NotificationToSend) {
        let timeline_id_str = notification.id.to_string();
        let stored_in_cache = match (self.cache.as_deref(), of.page_start, of.scheduled_send) {
            (Some(cache), Some(start), _) => {
                timing::store_page_start_of(cache, &timeline_id_str, start).await
            }
            (Some(cache), None, Some(due)) => {
                timing::store_due_time_of(cache, &timeline_id_str, due).await
            }
            _ => false,
        };
        let (succeeded, final_status, final_msg) =
            match self.deliver_to_method(of, notification).await {
                Ok(msg) => (true, "Sent", msg),
                Err(err_msg) => (false, "Error", err_msg),
            };

        // Ensure timeline row transitions via Node's 3-attempt optimistic CAS
        // (no-op if ChannelDispatcher / MailService already settled it).
        let written =
            record_timeline_send_result_from(&self.pool, notification.id, final_status, &final_msg)
                .await;
        match written {
            Ok(Some(before)) => {
                if let Some(feed) = &self.paging_feed {
                    feed.notification_status_written(notification.id, final_status, Some(&before))
                        .await;
                }
            }
            Ok(None) => {}
            Err(error) => {
                tracing::error!(notification_id = %notification.id, %error, "Could not write what became of a page's notification");
            }
        }
        if succeeded {
            self.record_accepted_notification_timing(
                &of.page,
                &notification.target,
                AcceptedNotificationTiming {
                    timeline_id_str: &timeline_id_str,
                    stored_in_cache,
                    initial_page_start: of.page_start,
                    initial_scheduled_send: of.scheduled_send,
                    sent_at: Utc::now(),
                },
            )
            .await;
        } else if stored_in_cache {
            if let Some(cache) = self.cache.as_deref() {
                let _ = timing::take_page_start_of(cache, &timeline_id_str).await;
                let _ = timing::take_due_time_of(cache, &timeline_id_str).await;
            }
        }
    }

    /// Resolves the page start or scheduled send moment active as this notification is created:
    /// task-local timing first, then (for level deliveries only) the run's `LevelInFlight` entry
    /// in Valkey.
    async fn resolve_initial_notification_timing(
        &self,
        page: &LoadedPageRow,
        is_level_delivery: bool,
    ) -> (Option<PageStartMoment>, Option<ScheduledSendMoment>) {
        if let Some(ps) = timing::current_page_start() {
            return (Some(ps), None);
        }
        if let Some(ss) = timing::current_scheduled_send() {
            return (None, Some(ss));
        }
        if is_level_delivery {
            if let Some(cache) = self.cache.as_deref() {
                if let Some(level) =
                    level_in_flight(cache, &page.execution_log_id.to_string()).await
                {
                    if let Some(ps) = level.page_start.and_then(|s| {
                        Some(PageStartMoment {
                            started_at: s.started_at,
                            start: PageStartKind::parse(&s.start)?,
                        })
                    }) {
                        return (Some(ps), None);
                    }
                    if let Some(ss) = level.scheduled_send.and_then(|s| {
                        Some(ScheduledSendMoment {
                            due_at: s.due_at,
                            schedule: SendSchedule::parse(&s.schedule)?,
                        })
                    }) {
                        return (None, Some(ss));
                    }
                }
            }
        }
        (None, None)
    }

    /// Records `notification.time_to_send` or `notification.send.lag` once an on-call notification
    /// is accepted by its provider (`UserOnCallLogTimelineService.recordTimeToSend`).
    ///
    /// When the moment was stored in Valkey before delivery (`stored_in_cache == true`), it is
    /// ONLY taken atomically from Valkey: if `None` comes back, `NotificationHooks` already took
    /// and recorded it when `PgEmailStore` / `PgService` wrote `status = 'Sent'`, so we must not
    /// double-record. When no cache was available (or the store failed), we fall back to the
    /// resolved in-memory moment.
    async fn record_accepted_notification_timing(
        &self,
        page: &LoadedPageRow,
        target: &DispatchTargetMethod,
        timing_info: AcceptedNotificationTiming<'_>,
    ) {
        let AcceptedNotificationTiming {
            timeline_id_str,
            stored_in_cache,
            initial_page_start,
            initial_scheduled_send,
            sent_at,
        } = timing_info;
        let (page_start, scheduled_send) = if stored_in_cache {
            if let Some(cache) = self.cache.as_deref() {
                let ps = timing::take_page_start_of(cache, timeline_id_str).await;
                let ss = if ps.is_none() {
                    timing::take_due_time_of(cache, timeline_id_str).await
                } else {
                    None
                };
                (ps, ss)
            } else {
                (None, None)
            }
        } else {
            (initial_page_start, initial_scheduled_send)
        };
        let channel = target.channel.delivery_channel();
        let trigger_type = page.trigger_type();
        let custom_channel = target.custom_channel_identity();
        if let Some(ps) = page_start {
            timing::record_time_to_send(
                channel,
                ps,
                trigger_type,
                custom_channel.as_ref(),
                sent_at,
            );
        } else if let Some(ss) = scheduled_send {
            timing::record_send_lag(channel, ss, trigger_type, custom_channel.as_ref(), sent_at);
        }
    }

    /// Notes on `page` that what was due of it is on its way, and on the run's line that paged
    /// the person that their page went out.
    pub(super) async fn note_page_sent(
        &self,
        page: &LoadedPageRow,
        has_rules_left: bool,
    ) -> Result<(), DomainError> {
        let (status, message) = if has_rules_left {
            (
                UserOnCallPageStatus::Executing,
                "Immediate notification rules executed; delayed rules pending.",
            )
        } else {
            (
                UserOnCallPageStatus::Completed,
                "All notification rules executed.",
            )
        };
        sqlx::query(
            r#"UPDATE "UserOnCallLog"
               SET "status" = $2,
                   "statusMessage" = $3,
                   "updatedAt" = NOW()
               WHERE "_id" = $1
                 AND "status" IN ('Scheduled', 'Started')
                 AND "deletedAt" IS NULL"#,
        )
        .bind(page.user_on_call_log_id)
        .bind(status.as_str())
        .bind(message)
        .execute(&self.pool)
        .await
        .map_err(pg_err("live_notifications.delivery"))?;
        self.mark_step_sent(page.execution_log_timeline_id).await
    }

    /// Marks the run's line that paged the person as sent, once its page went out - only
    /// while it still says it is paging them (`Executing`), as `UserOnCallLogService` marks it
    /// - and tells the feed of the run's pages.
    pub(super) async fn mark_step_sent(&self, step_id: Uuid) -> Result<(), DomainError> {
        let marked: Option<Uuid> = sqlx::query_scalar(
            r#"UPDATE "OnCallDutyPolicyExecutionLogTimeline"
               SET "status" = 'Notification Sent',
                   "statusMessage" = $2,
                   "version" = "version" + 1,
                   "updatedAt" = NOW()
               WHERE "_id" = $1
                 AND "status" = 'Executing'
                 AND "deletedAt" IS NULL
               RETURNING "_id""#,
        )
        .bind(step_id)
        .bind(ON_CALL_PAGE_SENT_STATUS_MESSAGE)
        .fetch_optional(&self.pool)
        .await
        .map_err(pg_err("live_notifications.delivery"))?;
        if let (Some(feed), Some(step_id)) = (&self.paging_feed, marked) {
            feed.step_status_written(step_id, Some("Executing")).await;
        }
        Ok(())
    }

    /// Loads eligible methods and delivers a single due rule or fallback execution
    /// on behalf of `UserOnCallLog:ExecutePendingExecutions` (`#14107`).
    pub(crate) async fn execute_rule_delivery_for_pending_log(
        &self,
        page: &LoadedPageRow,
        rule_id: Option<Uuid>,
        rule_method_ids: &[(DispatchChannel, Uuid)],
        push_only_repeat: u32,
        is_fallback: bool,
        message: &str,
    ) -> Result<bool, DomainError> {
        let allow_unverified_admin_phone: bool = sqlx::query_scalar(
            r#"SELECT COALESCE("allowUnverifiedAdminPhoneNotifications", FALSE)
               FROM "GlobalConfig"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(GLOBAL_CONFIG_ID)
        .fetch_optional(&self.pool)
        .await
        .map_err(pg_err("live_notifications.delivery"))?
        .unwrap_or(false);

        let eval_policy = UserRuleEvaluationPolicy {
            allow_unverified_admin_added_phone: allow_unverified_admin_phone,
        };
        let available_methods = self
            .load_user_methods(page.project_id, page.user_id, eval_policy)
            .await?;

        let selected: Vec<&DispatchTargetMethod> = if is_fallback {
            self.select_zero_rule_fallback(
                page.project_id,
                page.user_id,
                &available_methods,
                eval_policy,
            )
            .await?
        } else {
            let lookup: HashMap<(DispatchChannel, Uuid), &DispatchTargetMethod> = available_methods
                .iter()
                .map(|m| ((m.channel, m.method_id), m))
                .collect();
            let mut out = Vec::new();
            for (ch, mid) in rule_method_ids {
                if push_only_repeat > 0 && *ch != DispatchChannel::Push {
                    continue;
                }
                if let Some(&target) = lookup.get(&(*ch, *mid)) {
                    out.push(target);
                }
            }
            out
        };

        if selected.is_empty() {
            return Ok(false);
        }

        let push_level: Option<String> = match rule_id {
            Some(rule_id) => sqlx::query_scalar::<_, Option<String>>(
                r#"SELECT "pushNotificationLevel" FROM "UserNotificationRule"
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(rule_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(pg_err("live_notifications.delivery"))?
            .flatten(),
            None => None,
        };
        let notifications: Vec<NotificationToSend> = selected
            .into_iter()
            .map(|target| {
                NotificationToSend::new(rule_id, target, push_level.as_deref(), push_only_repeat)
            })
            .collect();
        let to_send = self.page_to_send(page, message, false).await;
        self.write_notifications(page, None, &notifications).await?;
        self.send_behind(to_send, notifications).await;
        // At least one verified/eligible channel was selected and its notification is on its
        // way; what its transport answers is written to `UserOnCallLogTimeline` / `EmailLog`,
        // matching Node.
        Ok(true)
    }

    /// The person `page` reaches joins the channels of the record it pages for - an incident,
    /// an alert, or an incident or alert episode - whose rules add on-call responders, as soon
    /// as they are paged, without the page waiting for it
    /// (`UserNotificationRuleService.runWorkspaceRulesForOnCallNotification`). A test page is
    /// for no record, and somebody paged as an observer is kept informed, not pulled into the
    /// response (`isObserverRun`): neither joins anything.
    pub(super) async fn add_to_record_channels(&self, page: &LoadedPageRow) {
        let Some(messaging) = self.workspace_messaging.clone() else {
            return;
        };
        if page.is_test_page {
            return;
        }
        let Some(record) = paged_record(page) else {
            return;
        };
        let pool = self.pool.clone();
        let (execution_log_id, user_id) = (page.execution_log_id, page.user_id.to_string());
        ou_model_hooks::state_changes::in_background(async move {
            let is_observer_run = sqlx::query_scalar::<_, bool>(
                r#"SELECT COALESCE("isObserverPage", FALSE) FROM "OnCallDutyPolicyExecutionLog"
                   WHERE "_id" = $1"#,
            )
            .bind(execution_log_id)
            .fetch_optional(&pool)
            .await;
            match is_observer_run {
                Ok(Some(true)) => return,
                Ok(_) => {}
                // Worded as a responder's page, as Node reads a run it cannot read.
                Err(err) => tracing::debug!(
                    execution_log_id = %execution_log_id,
                    error = %err,
                    "Could not read whether the run pages observers; adding its person as a responder."
                ),
            }
            messaging
                .invite_users(&record, &[user_id], WorkspaceInviteReason::OnCall)
                .await;
        })
        .await;
    }
}

/// The subject of the email of a page about a record, `kind` being the kind of record. A page
/// again says why it comes (`getOnCallPageEmailSubject`).
fn record_page_subject(kind: &str, content: &PageContent, title: &str) -> String {
    let title = fit(title, 120);
    let label = if content.record_number.is_empty() {
        kind.to_string()
    } else {
        format!("{kind} {}", content.record_number)
    };
    if content.page_again_number.is_some_and(|number| number > 0) {
        format!("ACTION REQUIRED: {label} still not resolved - {title}")
    } else {
        format!(
            "ACTION REQUIRED: {label} {title} — {}",
            content.project_name
        )
    }
}

/// The one record `page` is for, as its channels are found: none when it names none, or more
/// than one (`ON_CALL_INVITE_RECORD_MISSING_MESSAGE`, `ON_CALL_INVITE_RECORDS_MIXED_MESSAGE`).
pub(super) fn paged_record(page: &LoadedPageRow) -> Option<WorkspaceRecord> {
    let named = [
        (page.incident_id, WorkspaceEventType::Incident),
        (page.alert_id, WorkspaceEventType::Alert),
        (
            page.incident_episode_id,
            WorkspaceEventType::IncidentEpisode,
        ),
        (page.alert_episode_id, WorkspaceEventType::AlertEpisode),
    ];
    let mut records = named
        .into_iter()
        .filter_map(|(id, event_type)| id.map(|id| (id, event_type)));
    let (id, event_type) = records.next()?;
    if records.next().is_some() {
        tracing::warn!(
            user_on_call_log_id = %page.user_on_call_log_id,
            "A page is for one record: an incident, an alert or an episode. Its person joins no channel."
        );
        return None;
    }
    Some(WorkspaceRecord::new(
        page.project_id.to_string(),
        event_type,
        id.to_string(),
    ))
}

/// The pages that acknowledge, escalate and resolve what the notification `timeline_id` is about,
/// for a custom channel or a gateway to call (`CustomChannelActionToken.getActionLinks`).
fn page_action_links(
    signing_key: &str,
    base_url: &str,
    timeline_id: &str,
    now: DateTime<Utc>,
) -> GatewayActionLinks {
    let token = sign_custom_channel_action_token(signing_key, timeline_id, now)
        .map(|token| format!("?{CUSTOM_CHANNEL_ACTION_TOKEN_PARAM}={token}"))
        .unwrap_or_default();
    let link = |action: &str| {
        format!("{base_url}/api/custom-notification-channel/page/{timeline_id}/{action}{token}")
    };
    GatewayActionLinks {
        acknowledge: link("acknowledge"),
        escalate: link("escalate"),
        resolve: link("resolve"),
    }
}

/// Signs a 7-day `custom-channel-action` HS256 JWT naming `timeline_id` for the
/// acknowledge/escalate/resolve action URLs embedded in v1 custom channel payloads
/// (`CustomChannelActionToken.sign`, `A4-T5-11`).
fn sign_custom_channel_action_token(
    signing_key: &str,
    timeline_id: &str,
    now: DateTime<Utc>,
) -> Option<String> {
    if signing_key.is_empty() || timeline_id.is_empty() {
        return None;
    }
    let iat = now.timestamp();
    let exp = iat.saturating_add(PAGE_LINK_TOKEN_EXPIRES_IN_SECONDS);
    let claims = json!({
        "purpose": CUSTOM_CHANNEL_ACTION_TOKEN_PURPOSE,
        "notification": timeline_id,
        "iat": iat,
        "exp": exp,
    });
    ou_crypto::sign_hs256_jwt(&claims, signing_key).ok()
}
