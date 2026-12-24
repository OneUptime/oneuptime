//! SMS and voice-call delivery, telephony provider dispatch, and SmsLog/CallLog persistence.

use chrono::Utc;
use ou_db_pg::announce_insert;
use ou_delivery_ledger::{DeliveryChannel, DeliveryDispatch, DeliveryProvider};
use ou_i18n::DEFAULT_LANGUAGE;
use ou_notifications::delivery_reports::with_provider_config;
use ou_notifications::email_log::{clip_text, redact_subscription_credentials};
// A project's paid messaging - its channel switches, its balance and what each message costs -
// which the Notification service's internal send routes and the workflows check too.
use super::*;
use ou_notifications::project_messaging::{
    check_project_channel_gate_with_notice, deduct_project_messaging_balance, project_name,
    ChannelGateOutcome, PaidMessagingChannel,
};
use ou_notifications::secret_messages::{keep_call_words, CALL_NOT_LOGGED};
use ou_notifications::sending_health::{
    record_project_sending_outcome, record_server_sending_outcome, ProjectSenderType,
    ProjectSendingOutcome, ProjectSendingPart, ServerSendingChannel, ServerSendingOutcome,
};
use ou_notifications::telephony_config::ServerTelephonyConfig;
use ou_notifications::twilio_numbers::PassedOver;
use ou_notifications::voice_sms::{
    AlternativeProviderConfig, CallWords, MessageAbout, OutgoingMessage, ProviderOwner, Sender,
    SpokenCall, TelephonyProviderKind, TwimlStep,
};
use ou_runtime::job_places::WaitsOutside;
use serde_json::{json, Value};
use uuid::Uuid;

struct SmsDispatchInput<'a> {
    log_id: Option<Uuid>,
    callback_token: &'a str,
    to_number: &'a str,
    sms_text: &'a str,
    about: &'a NotificationAbout,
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

struct CallDispatchInput<'a> {
    call_log_id: Option<Uuid>,
    callback_token: &'a str,
    to_number: &'a str,
    call: &'a SpokenCall,
    about: &'a NotificationAbout,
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

/// The project's own account for a message; an error when the server's takes it, with what the
/// project's own is used for instead, when it has one.
type OwnSender = Result<Sender, Option<PassedOver>>;

/// Why nothing is sent when the project's settings could not be read.
fn could_not_verify(is_call: bool, error: &sqlx::Error) -> String {
    let what = if is_call { "call" } else { "SMS" };
    clip_text(
        &format!("Could not verify project {what} settings: {error}"),
        MAX_STATUS_MSG_LEN,
    )
}

/// A message that was handed to no provider.
fn unsent(log_status: &str, why: String) -> ChannelDeliveryOutcome {
    ChannelDeliveryOutcome {
        sent: false,
        log_status: log_status.to_owned(),
        status_message: why,
        provider_id: None,
        cost_cents: 0,
    }
}

/// What the log keeps of a call: what it says, and what a provider that asks for the words once
/// the call is answered has to know.
fn call_data_of(call: &SpokenCall) -> Value {
    json!({
        "message": call.plain,
        "language": call.language,
        "stepCount": call.steps.len(),
    })
}

/// The log reports about a message name it by, with the token that lets them in.
fn log_of(id: Option<Uuid>, callback_token: &str) -> Option<(String, &str)> {
    let id = id.filter(|id| !id.is_nil())?;
    Some((id.to_string(), callback_token))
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
        let logged_text = redact_subscription_credentials(sms_text);
        let own = match self.own_sender(to_number, false, about).await {
            Ok(own) => own,
            Err(why) => {
                return self
                    .sms_without_sender(to_number, &logged_text, why, about)
                    .await
            }
        };
        // A project's own provider account, or the server's (`setProvider`).
        delivery.set_on_project_settings(own.is_ok());
        let cost_cents = self.costs.sms_cost_cents(to_number, sms_text);
        let should_charge = self.billing_enabled && own.is_err();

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

        let sender = match self.own_or_servers(own, to_number, false, about).await {
            Ok(sender) => sender,
            Err(why) => {
                return self
                    .sms_without_sender(to_number, &logged_text, why, about)
                    .await
            }
        };
        let owner = sender.owner().clone();

        // Pre-insert `SmsLog` in `'Sending'` with a random callback token.
        let callback_token = Uuid::new_v4().simple().to_string();
        let from_number = sender.from_number(to_number, false);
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
                    provider_type: Some(sender.provider_name()),
                    provider_message_id: None,
                    attempts: 1,
                },
                about,
            )
            .await
            .ok();

        let dispatch_res = self
            .dispatch_sms_provider(
                sender,
                &SmsDispatchInput {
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

        self.finalize_sms_dispatch_outcome(dispatch_res, log_id, charged, &owner, about)
            .await
    }

    /// What a message to `to` goes out through on the project's own account: the configuration a
    /// status page names, else the project's default. One that lacks something is an error when it
    /// was named, and passed over for the server's when it is the default.
    async fn own_sender(
        &self,
        to: &str,
        is_call: bool,
        about: &NotificationAbout,
    ) -> Result<OwnSender, String> {
        // A status page's subscriber is texted through the page's own config or the server's:
        // the project's default is not looked for.
        let named = about.project_call_sms_config_id;
        let is_asked = named.is_some() || !about.is_to_status_page_subscriber;
        let Some(project_id) = about.project_id.filter(|_| is_asked) else {
            return Ok(Err(None));
        };
        let own = self
            .load_project_call_sms_config(project_id, named, is_call)
            .await
            .map_err(|error| could_not_verify(is_call, &error))?;
        let Some(own) = own else {
            return Ok(Err(None));
        };
        let passed_over = PassedOver {
            used_for: own.numbers().used_for,
            is_status_pages: about.is_to_status_page_subscriber,
        };
        match own.sender(to, is_call) {
            Ok(Some(sender)) => Ok(Ok(sender)),
            Err(why) if named.is_some() => Err(why),
            Ok(None) | Err(_) => Ok(Err(Some(passed_over))),
        }
    }

    /// The project's own sender, or else what the server's own messages go out through now.
    async fn own_or_servers(
        &self,
        own: OwnSender,
        to: &str,
        is_call: bool,
        about: &NotificationAbout,
    ) -> Result<Sender, String> {
        let passed_over = match own {
            Ok(sender) => return Ok(sender),
            Err(passed_over) => passed_over,
        };
        let server = ServerTelephonyConfig::read(&self.pool, &self.env)
            .await
            .map_err(|error| {
                format!("Could not read this server's SMS and call settings: {error}")
            })?;
        let mut sender = server.sender(to, is_call, passed_over)?;
        if is_call {
            let (project, is_billed) = (about.project_id, self.billing_enabled);
            server
                .speak_for_project(&mut sender, project, &self.pool, is_billed)
                .await;
        }
        Ok(sender)
    }

    /// An SMS nothing sends, and why, which its page says too.
    async fn sms_without_sender(
        &self,
        to_number: &str,
        logged_text: &str,
        why: String,
        about: &NotificationAbout,
    ) -> ChannelDeliveryOutcome {
        self.page_failed(&why, about).await;
        self.unsent_sms(to_number, logged_text, "Error", why, about)
            .await
    }

    async fn page_failed(&self, why: &str, about: &NotificationAbout) {
        if let Some(timeline_id) = about.user_on_call_log_timeline_id {
            let _ = self.record_send_result(timeline_id, "Error", why).await;
        }
    }

    /// Logs an SMS that was handed to no provider.
    async fn unsent_sms(
        &self,
        to_number: &str,
        logged_text: &str,
        log_status: &str,
        why: String,
        about: &NotificationAbout,
    ) -> ChannelDeliveryOutcome {
        let entry = SmsLogEntry {
            to_number,
            from_number: None,
            sms_text: logged_text,
            status: log_status,
            status_message: &why,
            cost_cents: 0,
            callback_token: None,
            provider_type: None,
            provider_message_id: None,
            attempts: 0,
        };
        if let Err(error) = self.insert_sms_log(&entry, about).await {
            tracing::warn!(%error, "Could not log an SMS that was not sent: {why}");
        }
        unsent(log_status, why)
    }

    /// The same for a call.
    async fn unplaced_call(
        &self,
        to_number: &str,
        call_data: &Value,
        log_status: &str,
        why: String,
        about: &NotificationAbout,
    ) -> ChannelDeliveryOutcome {
        let entry = CallLogEntry {
            to_number,
            from_number: None,
            call_data,
            status: log_status,
            status_message: &why,
            cost_cents: 0,
            callback_token: None,
            provider_type: None,
            provider_call_id: None,
            attempts: 0,
        };
        if let Err(error) = self.insert_call_log(&entry, about).await {
            tracing::warn!(%error, "Could not log a call that was not placed: {why}");
        }
        unsent(log_status, why)
    }

    /// Why the project's messages of `channel` are not sent now, if they are not, and the status
    /// their log says; an error when that could not be read.
    async fn held_for_project(
        &self,
        project_id: Uuid,
        channel: PaidMessagingChannel,
        cost_cents: i32,
        should_charge: bool,
    ) -> Result<Option<(&'static str, String)>, sqlx::Error> {
        let gate = check_project_channel_gate_with_notice(
            &self.pool,
            project_id,
            channel,
            cost_cents,
            should_charge,
            self.mail_service.as_ref(),
            &self.public_base_url,
        );
        Ok(match gate.await? {
            ChannelGateOutcome::Allowed => None,
            ChannelGateOutcome::ProjectBlocked => {
                Some(("Error", "Project is blocked.".to_string()))
            }
            ChannelGateOutcome::ChannelDisabled(why) => Some(("Error", why)),
            ChannelGateOutcome::LowBalance { .. } => {
                Some(("Low Balance", channel.low_balance_message().to_string()))
            }
        })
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
        let held = self
            .held_for_project(
                about.project_id?,
                PaidMessagingChannel::Sms,
                cost_cents,
                should_charge,
            )
            .await;
        let (log_status, why) = match held {
            Ok(held) => held?,
            Err(error) => {
                let why = could_not_verify(false, &error);
                let unsent = self.sms_without_sender(to_number, logged_text, why, about);
                return Some(unsent.await);
            }
        };
        self.record_not_sent(delivery, about.user_on_call_log_timeline_id, &why)
            .await;
        let unsent = self.unsent_sms(to_number, logged_text, log_status, why, about);
        Some(unsent.await)
    }

    /// Sends `text` through a provider other than Twilio, or calls `to` and says it, and answers
    /// with the ID the provider gave it.
    async fn send_through_other(
        &self,
        other: AlternativeProviderConfig,
        to: &str,
        text: &str,
        message: OutgoingMessage<'_>,
        about: &NotificationAbout,
        delivery: &mut DeliveryDispatch,
    ) -> Result<String, String> {
        delivery.set_provider(other.kind.delivery_provider());
        let is_call = message.is_call;
        let told = self.told_about(other.kind, about).await;
        let provider = other.for_message(OutgoingMessage {
            public_url: &self.public_base_url,
            about: MessageAbout {
                in_language: message.about.in_language.clone(),
                ..told
            },
            ..message
        });
        self.alternative_dispatcher
            .dispatch(&provider, to, text, is_call)
            .await
            .map(|taken| {
                taken
                    .external_id
                    .unwrap_or_else(|| format!("http-{}", taken.status_code))
            })
            .map_err(|error| failed_with(delivery, &error))
    }

    /// What a gateway is told a message is about.
    async fn told_about(
        &self,
        provider: TelephonyProviderKind,
        about: &NotificationAbout,
    ) -> MessageAbout {
        let project = match about.project_id.filter(|_| provider.is_told_about()) {
            Some(id) => {
                let name = project_name(&self.pool, id).await.unwrap_or_else(|error| {
                    tracing::warn!(project_id = %id, %error, "a gateway is not told the project's name");
                    None
                });
                Some((id.to_string(), name.unwrap_or_default()))
            }
            None => None,
        };
        MessageAbout {
            project,
            is_sensitive: about.is_sensitive,
            links: about.page_links.clone(),
            in_language: None,
        }
    }

    async fn dispatch_sms_provider(
        &self,
        sender: Sender,
        input: &SmsDispatchInput<'_>,
        delivery: &mut DeliveryDispatch,
    ) -> Result<String, String> {
        let SmsDispatchInput {
            log_id,
            callback_token,
            to_number,
            sms_text,
            about,
        } = *input;
        let is_projects = sender.is_projects();
        let twilio = match sender {
            Sender::Twilio(twilio) => twilio,
            Sender::Other(other) => {
                let message = OutgoingMessage {
                    is_call: false,
                    log: log_of(log_id, callback_token),
                    ..OutgoingMessage::default()
                };
                return self
                    .send_through_other(*other, to_number, sms_text, message, about, delivery)
                    .await;
            }
        };
        // The address the provider reports how it ended on says whose account it went out on
        // (`withProviderConfig`), for OneUptime Health > Delivery.
        let callback = self
            .twilio_sms_status_callback_url(log_id, callback_token)
            .map(|url| with_provider_config(&url, is_projects));
        delivery.set_provider(DeliveryProvider::Twilio);
        twilio
            .client(self.twilio_base_url.clone())
            .send_sms(to_number, sms_text, callback.as_deref())
            .await
            .map_err(|error| failed_with(delivery, &error))
    }

    /// Writes how the settings a message went out on did, `refusal` saying why when it was not
    /// taken: a project's own for its owners, else the server's.
    async fn note_sending(&self, owner: &ProviderOwner, is_call: bool, refusal: Option<&str>) {
        let ProviderOwner::Project {
            project_id,
            config_id,
        } = owner
        else {
            let channel = if is_call {
                ServerSendingChannel::Call
            } else {
                ServerSendingChannel::Sms
            };
            let outcome = match refusal {
                None => ServerSendingOutcome::success(channel),
                Some(why) => ServerSendingOutcome::failure(channel, why.to_owned(), None),
            };
            let _ = record_server_sending_outcome(&self.pool, &outcome).await;
            return;
        };
        let config_id = config_id.as_deref().map(Uuid::try_parse);
        let (Ok(project_id), Some(Ok(sender_id))) = (Uuid::try_parse(project_id), config_id) else {
            return;
        };
        let outcome = ProjectSendingOutcome {
            project_id,
            sender_type: ProjectSenderType::CallSmsConfig,
            sender_id,
            part: if is_call {
                ProjectSendingPart::Call
            } else {
                ProjectSendingPart::Sms
            },
            succeeded: refusal.is_none(),
            failure_reason: refusal.map(str::to_owned),
            error_code: None,
            at: Utc::now(),
        };
        let mail_service = self.mail_service.as_ref();
        let _ = record_project_sending_outcome(&self.pool, &outcome, mail_service).await;
    }

    async fn finalize_sms_dispatch_outcome(
        &self,
        dispatch_res: Result<String, String>,
        log_id: Option<Uuid>,
        charged: i32,
        owner: &ProviderOwner,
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
                self.note_sending(owner, false, None).await;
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
                self.note_sending(owner, false, Some(&msg)).await;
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
        let sms_text = logged_text(sms_text, about);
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
        // One on its way is told of once it says what became of it.
        if status != "Sending" {
            announce_insert("SmsLog", &[id]).await;
        }
        Ok(id)
    }

    /// Writes what became of an SMS to its log, and starts the workflows that wait for a new one:
    /// they hear of it once it says so.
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
        announce_insert("SmsLog", &[log_id]).await;
    }

    /// Calls `to_number` and says `plain_message`, step by step as `steps` have it, in English.
    /// The project's switch for calls and its balance are asked first, and the call is logged
    /// with how it goes on; the page it is for hears of it too (`CallService.makeCall`).
    pub async fn make_call(
        &self,
        to_number: &str,
        plain_message: &str,
        steps: &[TwimlStep],
        about: &NotificationAbout,
    ) -> ChannelDeliveryOutcome {
        let words = CallWords {
            language: DEFAULT_LANGUAGE,
            write: &|_, _| (plain_message.to_owned(), steps.to_vec()),
        };
        self.make_call_in_their_language(to_number, &words, about)
            .await
    }

    /// The same in the language of the person it calls, where the account the call goes out on has
    /// a voice for it, else in English.
    pub async fn make_call_in_their_language(
        &self,
        to_number: &str,
        words: &CallWords<'_>,
        about: &NotificationAbout,
    ) -> ChannelDeliveryOutcome {
        let mut delivery = self.start_delivery(DeliveryChannel::Call, about);
        let outcome = self
            .make_call_measured(to_number, words, about, &mut delivery)
            .await;
        delivery.end_as_sent(outcome.sent);
        outcome
    }

    async fn make_call_measured(
        &self,
        to_number: &str,
        words: &CallWords<'_>,
        about: &NotificationAbout,
        delivery: &mut DeliveryDispatch,
    ) -> ChannelDeliveryOutcome {
        // For the log of a call that nothing places.
        let unsaid = call_data_of(&words.in_english());
        let own = match self.own_sender(to_number, true, about).await {
            Ok(own) => own,
            Err(why) => {
                return self
                    .call_without_sender(to_number, &unsaid, why, about)
                    .await
            }
        };
        // A project's own provider account, or the server's (`setProvider`).
        delivery.set_on_project_settings(own.is_ok());
        let cost_cents = self.costs.call_cost_cents(to_number);
        let should_charge = self.billing_enabled && own.is_err();

        if let Some(blocked) = self
            .check_call_project_gate(
                to_number,
                &unsaid,
                cost_cents,
                should_charge,
                about,
                delivery,
            )
            .await
        {
            return blocked;
        }

        let sender = match self.own_or_servers(own, to_number, true, about).await {
            Ok(sender) => sender,
            Err(why) => {
                return self
                    .call_without_sender(to_number, &unsaid, why, about)
                    .await
            }
        };
        let call = words.through(&sender);
        let call_data = call_data_of(&call);
        let owner = sender.owner().clone();
        let callback_token = Uuid::new_v4().simple().to_string();
        let from_number = sender.from_number(to_number, true);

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
                    provider_type: Some(sender.provider_name()),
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
                sender,
                &CallDispatchInput {
                    call_log_id,
                    callback_token: &callback_token,
                    to_number,
                    call: &call,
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

        self.finalize_call_dispatch_outcome(dispatch_res, call_log_id, charged, &owner, about)
            .await
    }

    /// A call nothing places, and why, which its page says too.
    async fn call_without_sender(
        &self,
        to_number: &str,
        call_data: &Value,
        why: String,
        about: &NotificationAbout,
    ) -> ChannelDeliveryOutcome {
        self.page_failed(&why, about).await;
        self.unplaced_call(to_number, call_data, "Error", why, about)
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
        let held = self
            .held_for_project(
                about.project_id?,
                PaidMessagingChannel::Call,
                cost_cents,
                should_charge,
            )
            .await;
        let (log_status, why) = match held {
            Ok(held) => held?,
            Err(error) => {
                let why = could_not_verify(true, &error);
                let unplaced = self.call_without_sender(to_number, call_data, why, about);
                return Some(unplaced.await);
            }
        };
        self.record_not_sent(delivery, about.user_on_call_log_timeline_id, &why)
            .await;
        let unplaced = self.unplaced_call(to_number, call_data, log_status, why, about);
        Some(unplaced.await)
    }

    async fn dispatch_call_provider(
        &self,
        sender: Sender,
        input: &CallDispatchInput<'_>,
        delivery: &mut DeliveryDispatch,
    ) -> Result<String, String> {
        let CallDispatchInput {
            call_log_id,
            callback_token,
            to_number,
            call,
            about,
        } = *input;
        let is_projects = sender.is_projects();
        let twilio = match sender {
            Sender::Twilio(twilio) => twilio,
            Sender::Other(other) => {
                let message = OutgoingMessage {
                    is_call: true,
                    log: log_of(call_log_id, callback_token),
                    about: MessageAbout {
                        in_language: call.in_language.clone(),
                        ..MessageAbout::default()
                    },
                    steps: &call.steps,
                    language: call.language,
                    ..OutgoingMessage::default()
                };
                return self
                    .send_through_other(*other, to_number, &call.plain, message, about, delivery)
                    .await;
            }
        };
        // The address the provider reports how it ended on says whose account it went out on
        // (`withProviderConfig`), for OneUptime Health > Delivery.
        let callback = self
            .twilio_call_status_callback_url(call_log_id, callback_token)
            .map(|url| with_provider_config(&url, is_projects));
        let voicemail = self.twilio_call_amd_callback_url(call_log_id, callback_token, about);
        delivery.set_provider(DeliveryProvider::Twilio);
        twilio
            .client(self.twilio_base_url.clone())
            .make_call(
                to_number,
                &call.steps,
                call.language,
                call.voice,
                callback.as_deref(),
                voicemail.as_deref(),
            )
            .await
            .map_err(|error| failed_with(delivery, &error))
    }

    async fn finalize_call_dispatch_outcome(
        &self,
        dispatch_res: Result<String, String>,
        call_log_id: Option<Uuid>,
        charged: i32,
        owner: &ProviderOwner,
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
                self.note_sending(owner, true, None).await;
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
                self.note_sending(owner, true, Some(&msg)).await;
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

    /// [`Self::finalize_sms_log`], of a call.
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
        announce_insert("CallLog", &[log_id]).await;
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
        // One on its way is told of once it says what became of it.
        if status != "Calling" {
            announce_insert("CallLog", &[id]).await;
        }
        Ok(id)
    }
}
