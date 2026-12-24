//! SMS and voice-call delivery, telephony provider dispatch, and SmsLog/CallLog persistence.

use chrono::Utc;
use ou_delivery_ledger::{reason, DeliveryChannel, DeliveryDispatch, DeliveryProvider};
use ou_notifications::delivery_reports::with_provider_config;
use ou_notifications::email_log::{clip_text, redact_subscription_credentials};
// A project's paid messaging - its channel switches, its balance and what each message costs -
// which the Notification service's internal send routes and the workflows check too.
use super::*;
use ou_notifications::project_messaging::{
    check_project_channel_gate_with_notice, deduct_project_messaging_balance, CannotSend,
    ChannelGateOutcome, PaidMessagingChannel,
};
use ou_notifications::router::alt_callbacks::{
    alt_provider_status_callback_url, project_call_sms_config_to_alternative_config,
    provider_kind_db_name,
};
use ou_notifications::router::stores::ProjectCallSmsConfigRecord;
use ou_notifications::secret_messages::{keep_call_words, CALL_NOT_LOGGED, MESSAGE_NOT_LOGGED};
use ou_notifications::sending_health::{
    record_project_sending_outcome, record_server_sending_outcome, ProjectSenderType,
    ProjectSendingOutcome, ProjectSendingPart, ServerSendingChannel, ServerSendingOutcome,
};
use ou_notifications::telephony_config::ServerTelephonyConfig;
use ou_notifications::voice_sms::{
    build_call_and_sms_gateway_payload, AlternativeCallGather, CallAndSmsGatewayClient,
    CallAndSmsGatewayEvent, GatewayPayloadInput, TelephonyProviderKind, TwilioClient, TwimlStep,
};
use ou_runtime::job_places::WaitsOutside;
use serde_json::{json, Value};
use uuid::Uuid;

pub(super) struct SmsDispatchInput<'a> {
    pub(super) project_cfg: &'a Option<(ProjectCallSmsConfigRecord, Option<String>)>,
    pub(super) server_cfg: Option<&'a ServerTelephonyConfig>,
    pub(super) has_custom_provider: bool,
    pub(super) log_id: Option<Uuid>,
    pub(super) callback_token: &'a str,
    pub(super) to_number: &'a str,
    pub(super) sms_text: &'a str,
    pub(super) about: &'a NotificationAbout,
}

pub(super) struct SmsLogEntry<'a> {
    pub(super) to_number: &'a str,
    pub(super) from_number: Option<&'a str>,
    pub(super) sms_text: &'a str,
    pub(super) status: &'a str,
    pub(super) status_message: &'a str,
    pub(super) cost_cents: i32,
    pub(super) callback_token: Option<&'a str>,
    pub(super) provider_type: Option<&'a str>,
    pub(super) provider_message_id: Option<&'a str>,
    pub(super) attempts: i32,
}

struct CallScript<'a> {
    to_number: &'a str,
    plain_message: &'a str,
    steps: &'a [TwimlStep],
    language: &'a str,
    voice: Option<&'a str>,
}

pub(super) struct CallDispatchInput<'a> {
    pub(super) project_cfg: &'a Option<(ProjectCallSmsConfigRecord, Option<String>)>,
    pub(super) server_cfg: Option<&'a ServerTelephonyConfig>,
    pub(super) has_custom_provider: bool,
    pub(super) call_log_id: Option<Uuid>,
    pub(super) callback_token: &'a str,
    pub(super) to_number: &'a str,
    pub(super) plain_message: &'a str,
    pub(super) steps: &'a [TwimlStep],
    pub(super) language: &'a str,
    pub(super) voice: Option<&'a str>,
    pub(super) about: &'a NotificationAbout,
}

pub(super) struct CallLogEntry<'a> {
    pub(super) to_number: &'a str,
    pub(super) from_number: Option<&'a str>,
    pub(super) call_data: &'a Value,
    pub(super) status: &'a str,
    pub(super) status_message: &'a str,
    pub(super) cost_cents: i32,
    pub(super) callback_token: Option<&'a str>,
    pub(super) provider_type: Option<&'a str>,
    pub(super) provider_call_id: Option<&'a str>,
    pub(super) attempts: i32,
}

impl ChannelDispatcher {
    /// Sends an SMS with project channel gating, billing/balance checks, `SmsLog`
    /// persistence (pre-insert `'Sending'` -> CAS update `'Sent'`/`'Error'` + redacted
    /// subscription tokens), `AlternativeTelephonyDispatcher` + Twilio + Gateway +
    /// GlobalConfig support, high-risk country pricing, status callbacks, sending health,
    /// balance deduction, and `UserOnCallLogTimeline` CAS update.
    pub async fn send_sms(
        &self,
        to_number: &str,
        sms_text: &str,
        about: &NotificationAbout,
    ) -> ChannelDeliveryOutcome {
        let mut delivery = self.start_delivery(DeliveryChannel::Sms, about);
        let outcome = self
            .send_sms_measured(to_number, sms_text, about, &mut delivery)
            .await;
        delivery.end_as_sent(outcome.sent);
        outcome
    }

    async fn send_sms_measured(
        &self,
        to_number: &str,
        sms_text: &str,
        about: &NotificationAbout,
        delivery: &mut DeliveryDispatch,
    ) -> ChannelDeliveryOutcome {
        // A status page's subscriber is texted through the page's own config or the server's:
        // the project's default is not looked for.
        let named_config_only = about.is_to_status_page_subscriber;
        let project_cfg = match about.project_id {
            Some(pid) if !named_config_only || about.project_call_sms_config_id.is_some() => self
                .load_project_call_sms_config(pid, about.project_call_sms_config_id, false)
                .await
                .ok()
                .flatten(),
            _ => None,
        };
        let has_custom_provider = project_cfg.is_some();
        // A project's own provider account, or the server's (`setProvider`).
        delivery.set_on_project_settings(has_custom_provider);
        let cost_cents = self.costs.sms_cost_cents(to_number, sms_text);
        let should_charge = self.billing_enabled && !has_custom_provider;
        let logged_text = redact_subscription_credentials(sms_text);

        if let Some(blocked) = self
            .check_sms_project_gate(
                to_number,
                &logged_text,
                cost_cents,
                should_charge,
                about,
                delivery,
            )
            .await
        {
            return blocked;
        }

        let server_cfg = if project_cfg.is_none() {
            Some(self.load_server_telephony_config().await)
        } else {
            None
        };

        // Pre-insert `SmsLog` in `'Sending'` with a random callback token.
        let callback_token = Uuid::new_v4().simple().to_string();
        let (provider_type_label, from_number) =
            self.resolve_sms_provider_label(&project_cfg, server_cfg.as_ref());

        let log_id = self
            .insert_sms_log(
                &SmsLogEntry {
                    to_number,
                    from_number: from_number.as_deref(),
                    sms_text: &logged_text,
                    status: "Sending",
                    status_message: "Sending SMS...",
                    cost_cents: 0,
                    callback_token: Some(&callback_token),
                    provider_type: Some(&provider_type_label),
                    provider_message_id: None,
                    attempts: 1,
                },
                about,
            )
            .await
            .ok();

        let dispatch_res = self
            .dispatch_sms_provider(
                &SmsDispatchInput {
                    project_cfg: &project_cfg,
                    server_cfg: server_cfg.as_ref(),
                    has_custom_provider,
                    log_id,
                    callback_token: &callback_token,
                    to_number,
                    sms_text,
                    about,
                },
                delivery,
            )
            .outside()
            .await;

        let charged = if dispatch_res.is_ok() && should_charge {
            cost_cents
        } else {
            0
        };

        self.finalize_sms_dispatch_outcome(dispatch_res, log_id, charged, &project_cfg, about)
            .await
    }

    async fn check_sms_project_gate(
        &self,
        to_number: &str,
        logged_text: &str,
        cost_cents: i32,
        should_charge: bool,
        about: &NotificationAbout,
        delivery: &mut DeliveryDispatch,
    ) -> Option<ChannelDeliveryOutcome> {
        let pid = about.project_id?;
        match check_project_channel_gate_with_notice(
            &self.pool,
            pid,
            PaidMessagingChannel::Sms,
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
                    .insert_sms_log(
                        &SmsLogEntry {
                            to_number,
                            from_number: None,
                            sms_text: logged_text,
                            status: "Error",
                            status_message: &msg,
                            cost_cents: 0,
                            callback_token: None,
                            provider_type: None,
                            provider_message_id: None,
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
                    .insert_sms_log(
                        &SmsLogEntry {
                            to_number,
                            from_number: None,
                            sms_text: logged_text,
                            status: "Error",
                            status_message: &msg,
                            cost_cents: 0,
                            callback_token: None,
                            provider_type: None,
                            provider_message_id: None,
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
                let msg = PaidMessagingChannel::Sms.low_balance_message().to_string();
                let _ = self
                    .insert_sms_log(
                        &SmsLogEntry {
                            to_number,
                            from_number: None,
                            sms_text: logged_text,
                            status: "Low Balance",
                            status_message: &msg,
                            cost_cents: 0,
                            callback_token: None,
                            provider_type: None,
                            provider_message_id: None,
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
                let msg = clip_text(
                    &format!("Could not verify project SMS settings: {err}"),
                    MAX_STATUS_MSG_LEN,
                );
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

    pub(super) fn resolve_sms_provider_label(
        &self,
        project_cfg: &Option<(ProjectCallSmsConfigRecord, Option<String>)>,
        server_cfg: Option<&ServerTelephonyConfig>,
    ) -> (String, Option<String>) {
        if let Some((cfg, sms_from)) = project_cfg {
            (
                cfg.provider_type
                    .clone()
                    .unwrap_or_else(|| "Twilio".to_string()),
                sms_from.clone(),
            )
        } else if let Some(sc) = server_cfg {
            if let Some(ref alt) = sc.sms_alt_provider {
                (
                    provider_kind_db_name(alt.kind).to_string(),
                    (!alt.from.is_empty()).then(|| alt.from.clone()),
                )
            } else if sc.gateway.is_some() {
                ("CallAndSmsGateway".to_string(), None)
            } else if let Some((_, _, from)) = sc.twilio_credentials(false) {
                ("Twilio".to_string(), Some(from))
            } else if let Some((_, _, _, ref sms_from)) = self.global_twilio {
                ("Twilio".to_string(), Some(sms_from.clone()))
            } else {
                ("Twilio".to_string(), None)
            }
        } else if let Some((_, _, _, ref sms_from)) = self.global_twilio {
            ("Twilio".to_string(), Some(sms_from.clone()))
        } else {
            ("Twilio".to_string(), None)
        }
    }

    pub(super) async fn dispatch_sms_provider(
        &self,
        input: &SmsDispatchInput<'_>,
        delivery: &mut DeliveryDispatch,
    ) -> Result<String, String> {
        let SmsDispatchInput {
            project_cfg,
            server_cfg,
            has_custom_provider,
            log_id,
            callback_token,
            to_number,
            sms_text,
            about,
        } = *input;
        // The address the provider reports how it ended on says whose account it went out on
        // (`withProviderConfig`), for OneUptime Health > Delivery.
        let twilio_cb = self
            .twilio_sms_status_callback_url(log_id, callback_token)
            .map(|url| with_provider_config(&url, has_custom_provider));

        if let Some((cfg, sms_from)) = project_cfg {
            if let Some(mut alt_cfg) = project_call_sms_config_to_alternative_config(cfg, false) {
                delivery.set_provider(alt_cfg.kind.delivery_provider());
                alt_cfg.is_sensitive = about.is_sensitive;
                if alt_cfg.status_callback_url.is_none() {
                    if let Some(lid) = log_id.filter(|id| !id.is_nil()) {
                        alt_cfg.status_callback_url = alt_provider_status_callback_url(
                            &self.public_base_url,
                            alt_cfg.kind,
                            &lid.to_string(),
                            callback_token,
                            false,
                        )
                        .map(|url| with_provider_config(&url, true));
                    }
                }
                // On the project's own account: what its provider reports later is counted on it.
                self.alternative_dispatcher
                    .dispatch_on(&alt_cfg, to_number, sms_text, false, true)
                    .await
                    .map(|r| {
                        r.external_id
                            .unwrap_or_else(|| format!("http-{}", r.status_code))
                    })
                    .map_err(|e| failed_with(delivery, &e))
            } else if let (Some(sid), Some(tok), Some(from)) = (
                cfg.twilio_account_sid.as_ref(),
                cfg.twilio_auth_token.as_ref(),
                sms_from.as_ref(),
            ) {
                let client = TwilioClient::new(
                    sid.clone(),
                    tok.clone(),
                    from.clone(),
                    self.twilio_base_url.clone(),
                );
                delivery.set_provider(DeliveryProvider::Twilio);
                client
                    .send_sms(to_number, sms_text, twilio_cb.as_deref())
                    .await
                    .map_err(|e| failed_with(delivery, &e))
            } else {
                Err("Project SMS provider configuration is incomplete.".to_string())
            }
        } else if let Some(sc) = server_cfg {
            if let Some(mut alt_cfg) = sc.sms_alt_provider.clone() {
                delivery.set_provider(alt_cfg.kind.delivery_provider());
                alt_cfg.is_sensitive = about.is_sensitive;
                if alt_cfg.status_callback_url.is_none() {
                    if let Some(lid) = log_id.filter(|id| !id.is_nil()) {
                        alt_cfg.status_callback_url = alt_provider_status_callback_url(
                            &self.public_base_url,
                            alt_cfg.kind,
                            &lid.to_string(),
                            callback_token,
                            false,
                        );
                    }
                }
                self.alternative_dispatcher
                    .dispatch(&alt_cfg, to_number, sms_text, false)
                    .await
                    .map(|r| {
                        r.external_id
                            .unwrap_or_else(|| format!("http-{}", r.status_code))
                    })
                    .map_err(|e| failed_with(delivery, &e))
            } else if let Some((url, secret)) = sc.gateway_config() {
                delivery.set_provider(DeliveryProvider::SmsAndCallGateway);
                let gw = CallAndSmsGatewayClient::new(url, secret);
                let gw_cb = self.gateway_status_callback_url("sms", log_id, callback_token);
                let payload = build_call_and_sms_gateway_payload(&GatewayPayloadInput {
                    event: CallAndSmsGatewayEvent::Sms,
                    id: log_id
                        .filter(|id| !id.is_nil())
                        .unwrap_or_else(Uuid::new_v4)
                        .to_string(),
                    sent_at: Utc::now(),
                    to: Some(to_number.to_owned()),
                    message: sms_text.to_owned(),
                    is_sensitive: about.is_sensitive,
                    project: about.project_id.map(|p| (p.to_string(), String::new())),
                    actions: None,
                    in_language: None,
                    status_callback_url: gw_cb,
                });
                let out = gw.send(CallAndSmsGatewayEvent::Sms, &payload).await;
                if !out.delivered {
                    // The gateway's HTTP status (`of(Http, errorCode)`).
                    delivery.set_failure_reason(out.status_code.and_then(reason::of_http_status));
                }
                if out.delivered {
                    Ok(format!("gateway-http-{}", out.status_code.unwrap_or(200)))
                } else {
                    Err(if out.message.trim().is_empty() {
                        "Call and SMS gateway rejected SMS.".to_owned()
                    } else {
                        out.message
                    })
                }
            } else if let Some((sid, tok, from)) = sc.twilio_credentials(false) {
                let client = TwilioClient::new(sid, tok, from, self.twilio_base_url.clone());
                delivery.set_provider(DeliveryProvider::Twilio);
                client
                    .send_sms(to_number, sms_text, twilio_cb.as_deref())
                    .await
                    .map_err(|e| failed_with(delivery, &e))
            } else if let Some((ref sid, ref tok, _, ref sms_from)) = self.global_twilio {
                let client = TwilioClient::new(
                    sid.clone(),
                    tok.clone(),
                    sms_from.clone(),
                    self.twilio_base_url.clone(),
                );
                delivery.set_provider(DeliveryProvider::Twilio);
                client
                    .send_sms(to_number, sms_text, twilio_cb.as_deref())
                    .await
                    .map_err(|e| failed_with(delivery, &e))
            } else {
                Err(CannotSend::NoAccount.message(PaidMessagingChannel::Sms))
            }
        } else if let Some((ref sid, ref tok, _, ref sms_from)) = self.global_twilio {
            let client = TwilioClient::new(
                sid.clone(),
                tok.clone(),
                sms_from.clone(),
                self.twilio_base_url.clone(),
            );
            delivery.set_provider(DeliveryProvider::Twilio);
            client
                .send_sms(to_number, sms_text, twilio_cb.as_deref())
                .await
                .map_err(|e| failed_with(delivery, &e))
        } else {
            Err(CannotSend::NoAccount.message(PaidMessagingChannel::Sms))
        }
    }

    async fn finalize_sms_dispatch_outcome(
        &self,
        dispatch_res: Result<String, String>,
        log_id: Option<Uuid>,
        charged: i32,
        project_cfg: &Option<(ProjectCallSmsConfigRecord, Option<String>)>,
        about: &NotificationAbout,
    ) -> ChannelDeliveryOutcome {
        match dispatch_res {
            Ok(msg_id) => {
                let msg = format!("SMS sent ({msg_id}).");
                if let Some(lid) = log_id {
                    self.finalize_sms_log(lid, "Sent", &msg, Some(&msg_id), charged, 1)
                        .await;
                }
                if let Some(pid) = about.project_id {
                    if charged > 0 {
                        let _ = deduct_project_messaging_balance(&self.pool, pid, charged).await;
                    }
                }
                if let Some((cfg, _)) = project_cfg {
                    if let (Some(pid), Ok(cid)) = (about.project_id, Uuid::try_parse(&cfg.id)) {
                        let _ = record_project_sending_outcome(
                            &self.pool,
                            &ProjectSendingOutcome {
                                project_id: pid,
                                sender_type: ProjectSenderType::CallSmsConfig,
                                sender_id: cid,
                                part: ProjectSendingPart::Sms,
                                succeeded: true,
                                failure_reason: None,
                                error_code: None,
                                at: Utc::now(),
                            },
                            self.mail_service.as_ref(),
                        )
                        .await;
                    }
                } else {
                    let _ = record_server_sending_outcome(
                        &self.pool,
                        &ServerSendingOutcome::success(ServerSendingChannel::Sms),
                    )
                    .await;
                }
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
                let msg = clip_text(&err, MAX_STATUS_MSG_LEN);
                if let Some(lid) = log_id {
                    self.finalize_sms_log(lid, "Error", &msg, None, 0, 1).await;
                }
                if let Some((cfg, _)) = project_cfg {
                    if let (Some(pid), Ok(cid)) = (about.project_id, Uuid::try_parse(&cfg.id)) {
                        let _ = record_project_sending_outcome(
                            &self.pool,
                            &ProjectSendingOutcome {
                                project_id: pid,
                                sender_type: ProjectSenderType::CallSmsConfig,
                                sender_id: cid,
                                part: ProjectSendingPart::Sms,
                                succeeded: false,
                                failure_reason: Some(msg.clone()),
                                error_code: None,
                                at: Utc::now(),
                            },
                            self.mail_service.as_ref(),
                        )
                        .await;
                    }
                } else {
                    let _ = record_server_sending_outcome(
                        &self.pool,
                        &ServerSendingOutcome::failure(
                            ServerSendingChannel::Sms,
                            msg.clone(),
                            None,
                        ),
                    )
                    .await;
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
        }
    }

    pub(super) async fn insert_sms_log(
        &self,
        entry: &SmsLogEntry<'_>,
        about: &NotificationAbout,
    ) -> Result<Uuid, sqlx::Error> {
        let SmsLogEntry {
            to_number,
            from_number,
            sms_text,
            status,
            status_message,
            cost_cents,
            callback_token,
            provider_type,
            provider_message_id,
            attempts,
        } = *entry;
        let Some(project_id) = about.project_id else {
            return Ok(Uuid::nil());
        };
        let sms_text = if about.is_sensitive {
            MESSAGE_NOT_LOGGED
        } else {
            sms_text
        };
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "SmsLog" (
                   "_id", "createdAt", "updatedAt", "version", "projectId",
                   "toNumber", "fromNumber", "smsText", "status", "statusMessage",
                   "smsCostInUSDCents", "statusCallbackToken", "providerType",
                   "providerMessageId", "attempts",
                   "incidentId", "alertId", "monitorId", "scheduledMaintenanceId",
                   "statusPageId", "statusPageAnnouncementId", "userId", "teamId",
                   "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId",
                   "onCallDutyPolicyScheduleId", "userOnCallLogTimelineId"
               ) VALUES (
                   $1, NOW(), NOW(), 1, $2,
                   $3, $4, $5, $6, $7,
                   $8, $9, $10, $11, $12,
                   $13, $14, $15, $16,
                   $17, $18, $19, $20,
                   $21, $22, $23, $24
               )"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(clip_text(to_number, 30))
        .bind(from_number.map(|s| clip_text(s, 30)))
        .bind(sms_text)
        .bind(status)
        .bind(clip_text(status_message, MAX_STATUS_MSG_LEN))
        .bind(cost_cents)
        .bind(callback_token)
        .bind(provider_type)
        .bind(provider_message_id)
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
        Ok(id)
    }

    pub(super) async fn finalize_sms_log(
        &self,
        log_id: Uuid,
        status: &str,
        status_message: &str,
        provider_message_id: Option<&str>,
        cost_cents: i32,
        attempts: i32,
    ) {
        if log_id.is_nil() {
            return;
        }
        let clipped = clip_text(status_message, MAX_STATUS_MSG_LEN);
        let cas = sqlx::query(
            r#"UPDATE "SmsLog"
               SET "status" = $2,
                   "statusMessage" = $3,
                   "providerMessageId" = COALESCE($4, "providerMessageId"),
                   "smsCostInUSDCents" = $5,
                   "attempts" = $6,
                   "updatedAt" = NOW(),
                   "version" = "version" + 1
               WHERE "_id" = $1 AND "status" = 'Sending'"#,
        )
        .bind(log_id)
        .bind(status)
        .bind(&clipped)
        .bind(provider_message_id)
        .bind(cost_cents)
        .bind(attempts)
        .execute(&self.pool)
        .await;
        if let Ok(res) = cas {
            if res.rows_affected() == 0 {
                let _ = sqlx::query(
                    r#"UPDATE "SmsLog"
                       SET "smsCostInUSDCents" = $2,
                           "attempts" = $3,
                           "providerMessageId" = COALESCE($4, "providerMessageId"),
                           "updatedAt" = NOW()
                       WHERE "_id" = $1"#,
                )
                .bind(log_id)
                .bind(cost_cents)
                .bind(attempts)
                .bind(provider_message_id)
                .execute(&self.pool)
                .await;
            }
        }
    }

    /// Places a voice call with project channel gating, billing/balance checks,
    /// `CallLog` persistence (`userOnCallLogTimelineId`), alternative telephony
    /// & Twilio `<Gather>` TwiML support, balance deduction, and timeline CAS.
    pub async fn make_call(
        &self,
        to_number: &str,
        plain_message: &str,
        steps: &[TwimlStep],
        language: &str,
        voice: Option<&str>,
        about: &NotificationAbout,
    ) -> ChannelDeliveryOutcome {
        let mut delivery = self.start_delivery(DeliveryChannel::Call, about);
        let outcome = self
            .make_call_measured(
                &CallScript {
                    to_number,
                    plain_message,
                    steps,
                    language,
                    voice,
                },
                about,
                &mut delivery,
            )
            .await;
        delivery.end_as_sent(outcome.sent);
        outcome
    }

    async fn make_call_measured(
        &self,
        script: &CallScript<'_>,
        about: &NotificationAbout,
        delivery: &mut DeliveryDispatch,
    ) -> ChannelDeliveryOutcome {
        let CallScript {
            to_number,
            plain_message,
            steps,
            language,
            voice,
        } = *script;
        let project_cfg = match about.project_id {
            Some(pid) => self
                .load_project_call_sms_config(pid, about.project_call_sms_config_id, true)
                .await
                .ok()
                .flatten(),
            None => None,
        };
        let has_custom_provider = project_cfg.is_some();
        // A project's own provider account, or the server's (`setProvider`).
        delivery.set_on_project_settings(has_custom_provider);
        let cost_cents = self.costs.call_cost_cents(to_number);
        let should_charge = self.billing_enabled && !has_custom_provider;
        let call_data = json!({
            "message": plain_message,
            "language": language,
            "stepCount": steps.len(),
        });

        if let Some(blocked) = self
            .check_call_project_gate(
                to_number,
                &call_data,
                cost_cents,
                should_charge,
                about,
                delivery,
            )
            .await
        {
            return blocked;
        }

        let server_cfg = if project_cfg.is_none() {
            Some(self.load_server_telephony_config().await)
        } else {
            None
        };

        let callback_token = Uuid::new_v4().simple().to_string();
        let (provider_type_label, from_number) =
            self.resolve_call_provider_label(&project_cfg, server_cfg.as_ref());

        // Pre-insert CallLog in 'Calling' state so status/AMD/answer callback URLs
        // carry the real CallLog UUID + statusCallbackToken (#14109, #14455).
        let call_log_id = self
            .insert_call_log(
                &CallLogEntry {
                    to_number,
                    from_number: from_number.as_deref(),
                    call_data: &call_data,
                    status: "Calling",
                    status_message: "Placing call...",
                    cost_cents: 0,
                    callback_token: Some(&callback_token),
                    provider_type: Some(&provider_type_label),
                    provider_call_id: None,
                    attempts: 1,
                },
                about,
            )
            .await
            .ok();

        self.keep_words_of_secret_call(call_log_id, &call_data, about)
            .await;

        let dispatch_res = self
            .dispatch_call_provider(
                &CallDispatchInput {
                    project_cfg: &project_cfg,
                    server_cfg: server_cfg.as_ref(),
                    has_custom_provider,
                    call_log_id,
                    callback_token: &callback_token,
                    to_number,
                    plain_message,
                    steps,
                    language,
                    voice,
                    about,
                },
                delivery,
            )
            .outside()
            .await;

        let charged = if dispatch_res.is_ok() && should_charge {
            cost_cents
        } else {
            0
        };

        self.finalize_call_dispatch_outcome(dispatch_res, call_log_id, charged, &project_cfg, about)
            .await
    }

    /// The log does not hold what a secret call says, so it is kept for a provider that asks for
    /// it once the call is answered.
    async fn keep_words_of_secret_call(
        &self,
        call_log_id: Option<Uuid>,
        call_data: &Value,
        about: &NotificationAbout,
    ) {
        let (true, Some(id), Some(cache)) = (about.is_sensitive, call_log_id, &self.cache) else {
            return;
        };
        if let Err(error) = keep_call_words(cache.as_ref(), id, call_data).await {
            tracing::warn!(%error, call_log_id = %id, "Could not keep what a call that is not logged says");
        }
    }

    async fn check_call_project_gate(
        &self,
        to_number: &str,
        call_data: &Value,
        cost_cents: i32,
        should_charge: bool,
        about: &NotificationAbout,
        delivery: &mut DeliveryDispatch,
    ) -> Option<ChannelDeliveryOutcome> {
        let pid = about.project_id?;
        match check_project_channel_gate_with_notice(
            &self.pool,
            pid,
            PaidMessagingChannel::Call,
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
                    .insert_call_log(
                        &CallLogEntry {
                            to_number,
                            from_number: None,
                            call_data,
                            status: "Error",
                            status_message: &msg,
                            cost_cents: 0,
                            callback_token: None,
                            provider_type: None,
                            provider_call_id: None,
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
                    .insert_call_log(
                        &CallLogEntry {
                            to_number,
                            from_number: None,
                            call_data,
                            status: "Error",
                            status_message: &msg,
                            cost_cents: 0,
                            callback_token: None,
                            provider_type: None,
                            provider_call_id: None,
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
                let msg = PaidMessagingChannel::Call.low_balance_message().to_string();
                let _ = self
                    .insert_call_log(
                        &CallLogEntry {
                            to_number,
                            from_number: None,
                            call_data,
                            status: "Low Balance",
                            status_message: &msg,
                            cost_cents: 0,
                            callback_token: None,
                            provider_type: None,
                            provider_call_id: None,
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
                let msg = clip_text(
                    &format!("Could not verify project call settings: {err}"),
                    MAX_STATUS_MSG_LEN,
                );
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

    pub(super) fn resolve_call_provider_label(
        &self,
        project_cfg: &Option<(ProjectCallSmsConfigRecord, Option<String>)>,
        server_cfg: Option<&ServerTelephonyConfig>,
    ) -> (String, Option<String>) {
        if let Some((cfg, _)) = project_cfg {
            (
                cfg.provider_type
                    .clone()
                    .unwrap_or_else(|| "Twilio".to_string()),
                cfg.twilio_primary_phone_number.clone(),
            )
        } else if let Some(sc) = server_cfg {
            if let Some(ref alt) = sc.call_alt_provider {
                (
                    provider_kind_db_name(alt.kind).to_string(),
                    (!alt.from.is_empty()).then(|| alt.from.clone()),
                )
            } else if sc.gateway.is_some() {
                ("CallAndSmsGateway".to_string(), None)
            } else if let Some((_, _, from)) = sc.twilio_credentials(true) {
                ("Twilio".to_string(), Some(from))
            } else if let Some((_, _, ref primary, _)) = self.global_twilio {
                ("Twilio".to_string(), Some(primary.clone()))
            } else {
                ("Twilio".to_string(), None)
            }
        } else if let Some((_, _, ref primary, _)) = self.global_twilio {
            ("Twilio".to_string(), Some(primary.clone()))
        } else {
            ("Twilio".to_string(), None)
        }
    }

    pub(super) async fn dispatch_call_provider(
        &self,
        input: &CallDispatchInput<'_>,
        delivery: &mut DeliveryDispatch,
    ) -> Result<String, String> {
        let CallDispatchInput {
            project_cfg,
            server_cfg,
            has_custom_provider,
            call_log_id,
            callback_token,
            to_number,
            plain_message,
            steps,
            language,
            voice,
            about,
        } = *input;
        // The address the provider reports how it ended on says whose account it went out on
        // (`withProviderConfig`), for OneUptime Health > Delivery.
        let twilio_cb = self
            .twilio_call_status_callback_url(call_log_id, callback_token)
            .map(|url| with_provider_config(&url, has_custom_provider));
        let twilio_amd = self.twilio_call_amd_callback_url(call_log_id, callback_token, about);

        if let Some((cfg, _)) = project_cfg {
            if let Some(mut alt_cfg) = project_call_sms_config_to_alternative_config(cfg, true) {
                delivery.set_provider(alt_cfg.kind.delivery_provider());
                alt_cfg.is_sensitive = about.is_sensitive;
                if let Some(lid) = call_log_id.filter(|id| !id.is_nil()) {
                    let lid_str = lid.to_string();
                    if alt_cfg.status_callback_url.is_none() {
                        alt_cfg.status_callback_url = alt_provider_status_callback_url(
                            &self.public_base_url,
                            alt_cfg.kind,
                            &lid_str,
                            callback_token,
                            true,
                        )
                        .map(|url| with_provider_config(&url, true));
                    }
                    if alt_cfg.kind == TelephonyProviderKind::Plivo && alt_cfg.answer_url.is_none()
                    {
                        alt_cfg.answer_url = Some(format!(
                            "{}/notification/call/plivo-answer/{lid_str}/{callback_token}",
                            self.public_base_url.trim_end_matches('/')
                        ));
                    }
                    if alt_cfg.kind == TelephonyProviderKind::SipVoiceGateway {
                        alt_cfg.call_id = Some(lid_str);
                    }
                }
                if alt_cfg.voice.is_none() {
                    alt_cfg.voice = voice.map(str::to_owned);
                }
                if alt_cfg.locale.is_none() && !language.trim().is_empty() {
                    alt_cfg.locale = Some(language.to_owned());
                }
                if alt_cfg.dtmf_gather.is_none() {
                    alt_cfg.dtmf_gather = extract_dtmf_gather(steps);
                }
                self.alternative_dispatcher
                    .dispatch(&alt_cfg, to_number, plain_message, true)
                    .await
                    .map(|r| {
                        r.external_id
                            .unwrap_or_else(|| format!("http-{}", r.status_code))
                    })
                    .map_err(|e| failed_with(delivery, &e))
            } else if let (Some(sid), Some(tok), Some(from)) = (
                cfg.twilio_account_sid.as_ref(),
                cfg.twilio_auth_token.as_ref(),
                cfg.twilio_primary_phone_number.as_ref(),
            ) {
                let effective_voice = voice.or(cfg.twilio_call_voice.as_deref());
                let client = TwilioClient::new(
                    sid.clone(),
                    tok.clone(),
                    from.clone(),
                    self.twilio_base_url.clone(),
                );
                delivery.set_provider(DeliveryProvider::Twilio);
                client
                    .make_call(
                        to_number,
                        steps,
                        language,
                        effective_voice,
                        twilio_cb.as_deref(),
                        twilio_amd.as_deref(),
                    )
                    .await
                    .map_err(|e| failed_with(delivery, &e))
            } else {
                Err("Project call provider configuration is incomplete.".to_string())
            }
        } else if let Some(sc) = server_cfg {
            if let Some(mut alt_cfg) = sc.call_alt_provider.clone() {
                delivery.set_provider(alt_cfg.kind.delivery_provider());
                alt_cfg.is_sensitive = about.is_sensitive;
                if let Some(lid) = call_log_id.filter(|id| !id.is_nil()) {
                    let lid_str = lid.to_string();
                    if alt_cfg.status_callback_url.is_none() {
                        alt_cfg.status_callback_url = alt_provider_status_callback_url(
                            &self.public_base_url,
                            alt_cfg.kind,
                            &lid_str,
                            callback_token,
                            true,
                        );
                    }
                    if alt_cfg.kind == TelephonyProviderKind::Plivo && alt_cfg.answer_url.is_none()
                    {
                        alt_cfg.answer_url = Some(format!(
                            "{}/notification/call/plivo-answer/{lid_str}/{callback_token}",
                            self.public_base_url.trim_end_matches('/')
                        ));
                    }
                    if alt_cfg.kind == TelephonyProviderKind::SipVoiceGateway {
                        alt_cfg.call_id = Some(lid_str);
                    }
                }
                if alt_cfg.voice.is_none() {
                    alt_cfg.voice = voice.map(str::to_owned);
                }
                if alt_cfg.locale.is_none() && !language.trim().is_empty() {
                    alt_cfg.locale = Some(language.to_owned());
                }
                if alt_cfg.dtmf_gather.is_none() {
                    alt_cfg.dtmf_gather = extract_dtmf_gather(steps);
                }
                self.alternative_dispatcher
                    .dispatch(&alt_cfg, to_number, plain_message, true)
                    .await
                    .map(|r| {
                        r.external_id
                            .unwrap_or_else(|| format!("http-{}", r.status_code))
                    })
                    .map_err(|e| failed_with(delivery, &e))
            } else if let Some((url, secret)) = sc.gateway_config() {
                delivery.set_provider(DeliveryProvider::SmsAndCallGateway);
                let gw = CallAndSmsGatewayClient::new(url, secret);
                let gw_cb = self.gateway_status_callback_url("call", call_log_id, callback_token);
                let payload = build_call_and_sms_gateway_payload(&GatewayPayloadInput {
                    event: CallAndSmsGatewayEvent::Call,
                    id: call_log_id
                        .filter(|id| !id.is_nil())
                        .unwrap_or_else(Uuid::new_v4)
                        .to_string(),
                    sent_at: Utc::now(),
                    to: Some(to_number.to_owned()),
                    message: plain_message.to_owned(),
                    is_sensitive: about.is_sensitive,
                    project: about.project_id.map(|p| (p.to_string(), String::new())),
                    actions: None,
                    in_language: None,
                    status_callback_url: gw_cb,
                });
                let out = gw.send(CallAndSmsGatewayEvent::Call, &payload).await;
                if !out.delivered {
                    // The gateway's HTTP status (`of(Http, errorCode)`).
                    delivery.set_failure_reason(out.status_code.and_then(reason::of_http_status));
                }
                if out.delivered {
                    Ok(format!("gateway-http-{}", out.status_code.unwrap_or(200)))
                } else {
                    Err(if out.message.trim().is_empty() {
                        "Call and SMS gateway rejected call.".to_owned()
                    } else {
                        out.message
                    })
                }
            } else if let Some((sid, tok, from)) = sc.twilio_credentials(true) {
                let client = TwilioClient::new(sid, tok, from, self.twilio_base_url.clone());
                let effective_voice =
                    voice.or_else(|| sc.twilio.as_ref().and_then(|t| t.call_voice.as_deref()));
                delivery.set_provider(DeliveryProvider::Twilio);
                client
                    .make_call(
                        to_number,
                        steps,
                        language,
                        effective_voice,
                        twilio_cb.as_deref(),
                        twilio_amd.as_deref(),
                    )
                    .await
                    .map_err(|e| failed_with(delivery, &e))
            } else if let Some((ref sid, ref tok, ref primary, _)) = self.global_twilio {
                let client = TwilioClient::new(
                    sid.clone(),
                    tok.clone(),
                    primary.clone(),
                    self.twilio_base_url.clone(),
                );
                delivery.set_provider(DeliveryProvider::Twilio);
                client
                    .make_call(
                        to_number,
                        steps,
                        language,
                        voice,
                        twilio_cb.as_deref(),
                        twilio_amd.as_deref(),
                    )
                    .await
                    .map_err(|e| failed_with(delivery, &e))
            } else {
                Err(CannotSend::NoAccount.message(PaidMessagingChannel::Call))
            }
        } else if let Some((ref sid, ref tok, ref primary, _)) = self.global_twilio {
            let client = TwilioClient::new(
                sid.clone(),
                tok.clone(),
                primary.clone(),
                self.twilio_base_url.clone(),
            );
            delivery.set_provider(DeliveryProvider::Twilio);
            client
                .make_call(
                    to_number,
                    steps,
                    language,
                    voice,
                    twilio_cb.as_deref(),
                    twilio_amd.as_deref(),
                )
                .await
                .map_err(|e| failed_with(delivery, &e))
        } else {
            Err(CannotSend::NoAccount.message(PaidMessagingChannel::Call))
        }
    }

    async fn finalize_call_dispatch_outcome(
        &self,
        dispatch_res: Result<String, String>,
        call_log_id: Option<Uuid>,
        charged: i32,
        project_cfg: &Option<(ProjectCallSmsConfigRecord, Option<String>)>,
        about: &NotificationAbout,
    ) -> ChannelDeliveryOutcome {
        match dispatch_res {
            Ok(call_id) => {
                let msg = format!("Call placed ({call_id}).");
                if let Some(lid) = call_log_id {
                    self.finalize_call_log(lid, "Success", &msg, Some(&call_id), charged, 1)
                        .await;
                }
                if let Some(pid) = about.project_id {
                    if charged > 0 {
                        let _ = deduct_project_messaging_balance(&self.pool, pid, charged).await;
                    }
                }
                if let Some((cfg, _)) = project_cfg {
                    if let (Some(pid), Ok(cid)) = (about.project_id, Uuid::try_parse(&cfg.id)) {
                        let _ = record_project_sending_outcome(
                            &self.pool,
                            &ProjectSendingOutcome {
                                project_id: pid,
                                sender_type: ProjectSenderType::CallSmsConfig,
                                sender_id: cid,
                                part: ProjectSendingPart::Call,
                                succeeded: true,
                                failure_reason: None,
                                error_code: None,
                                at: Utc::now(),
                            },
                            self.mail_service.as_ref(),
                        )
                        .await;
                    }
                } else {
                    let _ = record_server_sending_outcome(
                        &self.pool,
                        &ServerSendingOutcome::success(ServerSendingChannel::Call),
                    )
                    .await;
                }
                if let Some(tid) = about.user_on_call_log_timeline_id {
                    let _ = self.record_send_result(tid, "Sent", &msg).await;
                }
                ChannelDeliveryOutcome {
                    sent: true,
                    log_status: "Success".to_string(),
                    status_message: msg,
                    provider_id: Some(call_id),
                    cost_cents: charged,
                }
            }
            Err(err) => {
                let msg = clip_text(&err, MAX_STATUS_MSG_LEN);
                if let Some(lid) = call_log_id {
                    self.finalize_call_log(lid, "Error", &msg, None, 0, 1).await;
                }
                if let Some((cfg, _)) = project_cfg {
                    if let (Some(pid), Ok(cid)) = (about.project_id, Uuid::try_parse(&cfg.id)) {
                        let _ = record_project_sending_outcome(
                            &self.pool,
                            &ProjectSendingOutcome {
                                project_id: pid,
                                sender_type: ProjectSenderType::CallSmsConfig,
                                sender_id: cid,
                                part: ProjectSendingPart::Call,
                                succeeded: false,
                                failure_reason: Some(msg.clone()),
                                error_code: None,
                                at: Utc::now(),
                            },
                            self.mail_service.as_ref(),
                        )
                        .await;
                    }
                } else {
                    let _ = record_server_sending_outcome(
                        &self.pool,
                        &ServerSendingOutcome::failure(
                            ServerSendingChannel::Call,
                            msg.clone(),
                            None,
                        ),
                    )
                    .await;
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
        }
    }

    pub(super) async fn finalize_call_log(
        &self,
        log_id: Uuid,
        status: &str,
        status_message: &str,
        provider_call_id: Option<&str>,
        cost_cents: i32,
        attempts: i32,
    ) {
        if log_id.is_nil() {
            return;
        }
        let clipped = clip_text(status_message, MAX_STATUS_MSG_LEN);
        let cas = sqlx::query(
            r#"UPDATE "CallLog"
               SET "status" = $2,
                   "statusMessage" = $3,
                   "providerCallId" = COALESCE($4, "providerCallId"),
                   "callCostInUSDCents" = $5,
                   "attempts" = $6,
                   "updatedAt" = NOW(),
                   "version" = "version" + 1
               WHERE "_id" = $1 AND "status" = 'Calling'"#,
        )
        .bind(log_id)
        .bind(status)
        .bind(&clipped)
        .bind(provider_call_id)
        .bind(cost_cents)
        .bind(attempts)
        .execute(&self.pool)
        .await;
        if let Ok(res) = cas {
            if res.rows_affected() == 0 {
                let _ = sqlx::query(
                    r#"UPDATE "CallLog"
                       SET "providerCallId" = COALESCE($2, "providerCallId"),
                           "callCostInUSDCents" = GREATEST("callCostInUSDCents", $3),
                           "updatedAt" = NOW(),
                           "version" = "version" + 1
                       WHERE "_id" = $1"#,
                )
                .bind(log_id)
                .bind(provider_call_id)
                .bind(cost_cents)
                .execute(&self.pool)
                .await;
            }
        }
    }

    pub(super) async fn insert_call_log(
        &self,
        entry: &CallLogEntry<'_>,
        about: &NotificationAbout,
    ) -> Result<Uuid, sqlx::Error> {
        let CallLogEntry {
            to_number,
            from_number,
            call_data,
            status,
            status_message,
            cost_cents,
            callback_token,
            provider_type,
            provider_call_id,
            attempts,
        } = *entry;
        let Some(project_id) = about.project_id else {
            return Ok(Uuid::nil());
        };
        let not_logged = json!({ "message": CALL_NOT_LOGGED });
        let call_data = if about.is_sensitive {
            &not_logged
        } else {
            call_data
        };
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "CallLog" (
                   "_id", "createdAt", "updatedAt", "version", "projectId",
                   "toNumber", "fromNumber", "callData", "status", "statusMessage",
                   "callCostInUSDCents", "statusCallbackToken", "providerType",
                   "providerCallId", "attempts",
                   "incidentId", "alertId", "monitorId", "scheduledMaintenanceId",
                   "statusPageId", "statusPageAnnouncementId", "userId", "teamId",
                   "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId",
                   "onCallDutyPolicyScheduleId", "userOnCallLogTimelineId"
               ) VALUES (
                   $1, NOW(), NOW(), 1, $2,
                   $3, $4, $5, $6, $7,
                   $8, $9, $10, $11, $12,
                   $13, $14, $15, $16,
                   $17, $18, $19, $20,
                   $21, $22, $23, $24
               )"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(clip_text(to_number, 30))
        .bind(from_number.map(|s| clip_text(s, 30)))
        .bind(call_data)
        .bind(status)
        .bind(clip_text(status_message, MAX_STATUS_MSG_LEN))
        .bind(cost_cents)
        .bind(callback_token)
        .bind(provider_type)
        .bind(provider_call_id)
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
        Ok(id)
    }
}

/// Extracts the first interactive keypad `<Gather>` step from a voice call script into
/// [`AlternativeCallGather`] for non-Twilio voice providers (`A4-T3-16`).
pub(super) fn extract_dtmf_gather(steps: &[TwimlStep]) -> Option<AlternativeCallGather> {
    steps.iter().find_map(|step| match step {
        TwimlStep::Gather {
            action_url,
            num_digits,
            timeout_seconds,
            intro_message,
            no_input_message,
        } if *num_digits > 0 => Some(AlternativeCallGather {
            num_digits: *num_digits,
            timeout_seconds: *timeout_seconds,
            action_url: (!action_url.trim().is_empty()).then(|| action_url.clone()),
            intro_message: (!intro_message.trim().is_empty()).then(|| intro_message.clone()),
            no_input_message: no_input_message.clone(),
        }),
        _ => None,
    })
}

#[cfg(test)]
mod dtmf_gather_tests {
    use super::*;

    #[test]
    fn extract_dtmf_gather_maps_gather_step_and_ignores_non_gather_or_zero_digits(
    ) -> Result<(), &'static str> {
        assert!(extract_dtmf_gather(&[TwimlStep::Say {
            message: "Hello".into(),
        }])
        .is_none());

        assert!(extract_dtmf_gather(&[TwimlStep::Gather {
            action_url: "https://example.com/gather".into(),
            num_digits: 0,
            timeout_seconds: 10,
            intro_message: "Press 1".into(),
            no_input_message: None,
        }])
        .is_none());

        let gather = extract_dtmf_gather(&[
            TwimlStep::Say {
                message: "Alert".into(),
            },
            TwimlStep::Gather {
                action_url: "https://example.com/gather".into(),
                num_digits: 1,
                timeout_seconds: 15,
                intro_message: "Press 1 to acknowledge".into(),
                no_input_message: Some("Goodbye".into()),
            },
        ])
        .ok_or("expected AlternativeCallGather")?;
        assert_eq!(gather.num_digits, 1);
        assert_eq!(gather.timeout_seconds, 15);
        assert_eq!(
            gather.action_url.as_deref(),
            Some("https://example.com/gather")
        );
        assert_eq!(
            gather.intro_message.as_deref(),
            Some("Press 1 to acknowledge")
        );
        assert_eq!(gather.no_input_message.as_deref(), Some("Goodbye"));
        Ok(())
    }
}
