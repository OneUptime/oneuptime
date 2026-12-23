//! Send Test SMS and Send Test Call on a project's own call and SMS configuration: `POST /sms/test`
//! and `POST /call/test` (Node's `Notification/API/SMS.ts` and `Call.ts`).
//!
//! A test goes through the project's own account, so it asks what every test send asks
//! (`TestSendAccess`), before anything is read: a signed-in member, not a key, on a credential that
//! may make changes, on the plan such configurations are sold on, who could add one, and a
//! configuration they may read in their own project. One of another project and one that does not
//! exist are answered alike.
//!
//! It goes out from the number a real message to the same phone would, which the answer names, is
//! kept in the project's log as one, and is never said to be sent when it was not.

use super::alt_callbacks::{
    alt_provider_status_callback_url, parse_telephony_provider_kind,
    project_call_sms_config_to_alternative_config, provider_kind_db_name,
};
use super::answers::{self, error_response, exception_answer};
use super::auth::{
    require_authenticated_project_member, tenant_holds_permission_group, ProjectRouteAccess,
    TEST_NOTIFICATION_PERMISSION_MESSAGE,
};
use super::stores::{NewCallLog, NewSmsLog, NotificationDataStore, TestedCallSmsConfig};
use super::NotificationRouterState;
use crate::delivery_reports::with_provider_config;
use crate::email_settings::{js_text, js_truthy};
use crate::twilio_numbers::{failure_words, twilio_refusal, TwilioUse};
use crate::voice_sms::{
    telephony_failure_reason, TelephonyError, TelephonyProviderKind, TwilioClient, TwimlStep,
};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_base_api::router::route_error_answer;
use ou_db_pg::DbError;
use ou_delivery_ledger::{DeliveryChannel, DeliveryConfig, DeliveryDispatch, DeliveryProvider};
use ou_setup::node_values::phone;
use ou_wire::ExceptionCode;
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

const TEST_SMS: &str = "This is a test SMS from OneUptime.";
const TEST_CALL: &str = "This is a test call from OneUptime.";

/// Who may add a call and SMS configuration (`ProjectCallSMSConfig`'s create permissions).
pub const PROJECT_CALL_SMS_CONFIG_CREATE_PERMISSIONS: &[&str] =
    &["ProjectOwner", "ProjectAdmin", "CreateProjectCallSMSConfig"];

/// What a configuration that is another project's, or not there, is answered with
/// (`CommonAPI.assertResourceBelongsToProject`).
const NOT_THE_PROJECTS: &str = "You are not authorized to access this project's data.";

/// What a server without its PostgreSQL database answers.
const NO_POSTGRES: &str =
    "This server is not connected to a PostgreSQL database, so it has no configuration to test.";

/// What a provider is called, and whether it sends SMS and makes calls
/// (`CALL_AND_SMS_PROVIDER_CATALOG`).
const fn capabilities(kind: TelephonyProviderKind) -> (&'static str, bool, bool) {
    match kind {
        TelephonyProviderKind::Twilio => ("Twilio", true, true),
        TelephonyProviderKind::Gateway => ("Custom Webhook Gateway", true, true),
        TelephonyProviderKind::HttpTemplate => {
            ("HTTP Template (SMSEagle / Teltonika / Custom)", true, true)
        }
        TelephonyProviderKind::AwsEndUserMessaging => ("AWS End User Messaging", true, true),
        TelephonyProviderKind::AmazonSns => ("Amazon SNS", true, false),
        TelephonyProviderKind::Telnyx => ("Telnyx", true, true),
        TelephonyProviderKind::Vonage => ("Vonage", true, true),
        TelephonyProviderKind::Plivo => ("Plivo", true, true),
        TelephonyProviderKind::AzureAcs => ("Azure Communication Services", true, true),
        TelephonyProviderKind::Sinch => ("Sinch", true, true),
        TelephonyProviderKind::Smpp => ("SMPP", true, false),
        TelephonyProviderKind::Snpp => ("SNPP (Pager)", true, false),
        TelephonyProviderKind::SipVoiceGateway => ("SIP Voice Gateway", false, true),
    }
}

/// `POST /sms/test`.
pub(crate) async fn handle_sms_test(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    test_send(&state, &headers, &raw, false)
        .await
        .unwrap_or_else(|refused| refused)
}

/// `POST /call/test`.
pub(crate) async fn handle_call_test(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    test_send(&state, &headers, &raw, true)
        .await
        .unwrap_or_else(|refused| refused)
}

/// One test, past the checks of who sends it.
struct TestSend<'a> {
    state: &'a NotificationRouterState,
    store: &'a dyn NotificationDataStore,
    request_id: &'a str,
    project_id: String,
    config: TestedCallSmsConfig,
    to: String,
    /// A call, or else an SMS.
    calls: bool,
}

async fn test_send(
    state: &NotificationRouterState,
    headers: &HeaderMap,
    raw: &[u8],
    calls: bool,
) -> Result<Response, Response> {
    let request_id = answers::request_id(headers);
    let body = answers::express_body(headers, raw, &request_id)?;
    let access = ProjectRouteAccess {
        required_permission_groups: &[],
        record_scoped_permission_groups: &[],
        require_write: true,
        require_human_user: true,
        permission_refusal: TEST_NOTIFICATION_PERMISSION_MESSAGE,
    };
    let caller = require_authenticated_project_member(
        state,
        headers,
        body.as_object(),
        &access,
        &request_id,
    )
    .await?;
    let not_the_projects = || {
        exception_answer(
            ExceptionCode::NotAuthorizedException,
            NOT_THE_PROJECTS,
            &request_id,
        )
    };
    let failed = |error: DbError| {
        let wire = route_error_answer(&error, Some(&request_id));
        let status = StatusCode::from_u16(wire.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        (status, Json(Value::Object(wire.body))).into_response()
    };
    let store = state.data_store.as_deref().ok_or_else(|| {
        exception_answer(ExceptionCode::ServerException, NO_POSTGRES, &request_id)
    })?;
    store
        .check_call_sms_config_plan(&caller.props)
        .await
        .map_err(failed)?;
    let may_add_one = caller.is_master_admin
        || caller
            .props
            .user_tenant_access_permission
            .get(&caller.project_id.to_ascii_lowercase())
            .is_some_and(|held| {
                tenant_holds_permission_group(held, PROJECT_CALL_SMS_CONFIG_CREATE_PERMISSIONS)
            });
    if !may_add_one {
        return Err(exception_answer(
            ExceptionCode::NotAuthorizedException,
            TEST_NOTIFICATION_PERMISSION_MESSAGE,
            &request_id,
        ));
    }
    let config_id = body.get("callSMSConfigId").map(js_text).unwrap_or_default();
    let config = store
        .call_sms_config_to_test(&config_id, &caller.props)
        .await
        .map_err(failed)?
        .filter(|config| {
            let project_id = &config.record.project_id;
            project_id.eq_ignore_ascii_case(&caller.project_id)
        })
        .ok_or_else(not_the_projects)?;
    let refused =
        |message: &str| exception_answer(ExceptionCode::BadDataException, message, &request_id);
    let to = body
        .get("toPhone")
        .filter(|to| js_truthy(to))
        .map(js_text)
        .ok_or_else(|| refused("toPhone is required"))?;
    let test = TestSend {
        state,
        store,
        request_id: &request_id,
        project_id: caller.project_id,
        config,
        to: phone(&to).map_err(|refusal| refused(&refusal))?,
        calls,
    };
    let provider = test
        .config
        .record
        .provider_type
        .as_deref()
        .and_then(parse_telephony_provider_kind)
        .unwrap_or(TelephonyProviderKind::Twilio);
    if provider == TelephonyProviderKind::Twilio {
        test.through_twilio().await
    } else {
        test.through(provider).await
    }
}

/// Where a test is logged, and where the provider says what became of it.
struct Logged {
    id: String,
    callback_token: String,
}

impl TestSend<'_> {
    /// A refusal the person sending the test reads (`next(new BadDataException(...))`).
    fn refuse(&self, message: &str) -> Response {
        exception_answer(ExceptionCode::BadDataException, message, self.request_id)
    }

    /// What the configuration lacks (`Response.sendErrorResponse`).
    fn lacks(&self, message: &str) -> Response {
        error_response(ExceptionCode::BadDataException, message, self.request_id)
    }

    fn failed(&self, error: &DbError) -> Response {
        tracing::error!(%error, "a test send could not be logged");
        answers::unexplained_answer(self.request_id)
    }

    /// What OneUptime Health > Delivery counts it as.
    fn channel(&self) -> DeliveryChannel {
        if self.calls {
            DeliveryChannel::Call
        } else {
            DeliveryChannel::Sms
        }
    }

    /// A project that has SMS, or calls, turned off has none sent, a test among them.
    async fn check_channel_is_on(&self) -> Result<(), Response> {
        let is_on = self
            .store
            .project_channel_is_on(&self.project_id, self.calls)
            .await
            .map_err(|error| self.failed(&error))?;
        if is_on {
            return Ok(());
        }
        let who = "A Project Owner, a Billing Admin or someone with Manage Billing can turn";
        let place = "on in Project Settings > Notifications > Notification Channels.";
        // Not sent, on the project's own account (`SmsService`'s and `CallService`'s
        // `markNotSent`), for OneUptime Health > Delivery.
        ou_delivery_ledger::count_not_sent(
            DeliveryDispatch::start(self.channel())
                .on_settings(DeliveryConfig::Project)
                .for_project(Some(self.project_id.clone())),
        );
        Err(self.refuse(&if self.calls {
            format!("Call not placed: Phone calls are off in this project. {who} them {place}")
        } else {
            format!("SMS not sent: SMS is off in this project. {who} it {place}")
        }))
    }

    /// The project's log of the test, written before it goes out.
    async fn log(&self, from: Option<&str>, provider: &str) -> Result<Logged, Response> {
        let callback_token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        let (project_id, to_number) = (Some(self.project_id.clone()), self.to.clone());
        let (from_number, status) = (from.map(str::to_owned), "Sending".to_owned());
        let (provider_type, status_callback_token) =
            (Some(provider.to_owned()), Some(callback_token.clone()));
        let created = if self.calls {
            let log = NewCallLog {
                project_id,
                to_number,
                from_number,
                call_data: json!([{ "sayMessage": TEST_CALL }]),
                status,
                provider_type,
                status_callback_token,
                ..NewCallLog::default()
            };
            self.store.create_call_log(&log).await
        } else {
            let log = NewSmsLog {
                project_id,
                to_number,
                from_number,
                sms_text: TEST_SMS.to_owned(),
                status,
                provider_type,
                status_callback_token,
                ..NewSmsLog::default()
            };
            self.store.create_sms_log(&log).await
        };
        created
            .map(|id| Logged { id, callback_token })
            .map_err(|error| self.failed(&error))
    }

    /// How the test goes, on the project's own account through `provider`, for OneUptime
    /// Health > Delivery and `notification.send.count`: a test goes through the senders a
    /// real message goes through (`SmsService`, `CallService`). Started as it is handed over.
    fn dispatch(&self, provider: DeliveryProvider) -> DeliveryDispatch {
        DeliveryDispatch::start(self.channel())
            .via(provider)
            .on_settings(DeliveryConfig::Project)
            .for_project(Some(&self.project_id))
    }

    /// What became of it, in the log: `taken`, with the provider's id for it, or why it was not.
    async fn finish(
        &self,
        log: &Logged,
        sent: &Result<Option<String>, TelephonyError>,
        taken: &str,
        mut dispatch: DeliveryDispatch,
    ) {
        if let Err(error) = sent {
            dispatch.set_failure_reason(telephony_failure_reason(error));
        }
        dispatch.end_as_sent(sent.is_ok());
        let (store, id) = (self.store, log.id.as_str());
        let (status, why) = match sent {
            Ok(_) => (taken, None),
            Err(error) => ("Error", Some(failure_words(error))),
        };
        let written = if self.calls {
            if let Ok(Some(sid)) = sent {
                let _ = store.set_call_log_provider_call_id(id, sid).await;
            }
            store
                .update_call_log_status(id, status, why.as_deref(), None)
                .await
        } else {
            if let Ok(Some(sid)) = sent {
                let _ = store.set_sms_log_provider_message_id(id, sid).await;
            }
            store
                .update_sms_log_status(id, status, why.as_deref(), None)
                .await
        };
        if let Err(error) = written {
            tracing::error!(%error, log_id = id, "a test send's log could not be finished");
        }
    }

    /// The test went out, from this number.
    fn sent_from(number: Option<&str>) -> Response {
        (StatusCode::OK, Json(json!({ "fromPhoneNumber": number }))).into_response()
    }

    async fn through_twilio(&self) -> Result<Response, Response> {
        let (config, numbers) = (&self.config.record, &self.config.numbers);
        let filled = |value: &Option<String>| value.clone().filter(|value| !value.is_empty());
        let sid = filled(&config.twilio_account_sid)
            .ok_or_else(|| self.lacks("twilioAccountSID is required"))?;
        let token = filled(&config.twilio_auth_token)
            .ok_or_else(|| self.lacks("twilioAuthToken is required"))?;
        if numbers.primary.is_none() && numbers.used_for != TwilioUse::SmsOnly {
            return Err(self.lacks("twilioPrimaryPhoneNumber is required"));
        }
        if let Some(reason) = numbers.cannot_send_reason(self.calls) {
            return Err(self.lacks(&reason));
        }
        let from = numbers
            .sender_for(&self.to, self.calls)
            .unwrap_or_default()
            .to_owned();
        self.check_channel_is_on().await?;
        let log = self.log(Some(&from), "Twilio").await?;
        let base = self.state.twilio_public_base_url.trim_end_matches('/');
        let kind = if self.calls { "call" } else { "sms" };
        // Its callback says it went out on the project's own account (`withProviderConfig`).
        let callback = with_provider_config(
            &format!(
                "{base}/notification/{kind}/status-callback/{}/{}",
                log.id, log.callback_token
            ),
            true,
        );
        let api = self.state.twilio_api_base_url_override.clone();
        let client = TwilioClient::new(sid, token, from.clone(), api);
        let dispatch = self.dispatch(DeliveryProvider::Twilio);
        let sent = if self.calls {
            let says = [TwimlStep::Say {
                message: TEST_CALL.to_owned(),
            }];
            let voice = config.twilio_call_voice.as_deref();
            client
                .make_call(&self.to, &says, "en", voice, Some(&callback), None)
                .await
        } else {
            client.send_sms(&self.to, TEST_SMS, Some(&callback)).await
        };
        let sent = sent.map(Some);
        let taken = if self.calls { "Success" } else { "Sent" };
        self.finish(&log, &sent, taken, dispatch).await;
        sent.map(|_| Self::sent_from(Some(&from))).map_err(|error| {
            tracing::warn!(%error, "a project's Twilio test was not taken");
            let refusal = twilio_refusal(&error, self.calls);
            self.refuse(refusal.as_deref().unwrap_or(if self.calls {
                "Error making test call. Please check the Twilio logs for more details."
            } else {
                "Failed to send test SMS. Please check the Twilio logs for more details."
            }))
        })
    }

    async fn through(&self, provider: TelephonyProviderKind) -> Result<Response, Response> {
        let record = &self.config.record;
        let (label, sends_sms, makes_calls) = capabilities(provider);
        let is_capable = if self.calls { makes_calls } else { sends_sms };
        let mut config = project_call_sms_config_to_alternative_config(record, self.calls)
            .filter(|_| is_capable)
            .ok_or_else(|| {
                let cannot = if self.calls {
                    "place voice calls"
                } else {
                    "send SMS"
                };
                self.lacks(&format!("This {label} configuration cannot {cannot}."))
            })?;
        self.check_channel_is_on().await?;
        let from = record
            .provider_config
            .as_ref()
            .and_then(|config| config.get("fromNumber"))
            .and_then(Value::as_str);
        let log = self.log(from, provider_kind_db_name(provider)).await?;
        config.status_callback_url = config.status_callback_url.or_else(|| {
            alt_provider_status_callback_url(
                &self.state.twilio_public_base_url,
                provider,
                &log.id,
                &log.callback_token,
                self.calls,
            )
            .map(|url| with_provider_config(&url, true))
        });
        if self.calls && provider == TelephonyProviderKind::Plivo && config.answer_url.is_none() {
            let public_base = self
                .state
                .twilio_public_base_url
                .trim()
                .trim_end_matches('/');
            if !public_base.is_empty() {
                config.answer_url = Some(format!(
                    "{public_base}/notification/call/plivo-answer/{}/{}",
                    log.id, log.callback_token
                ));
            }
        }
        config.call_id = self.calls.then(|| log.id.clone());
        let text = if self.calls { TEST_CALL } else { TEST_SMS };
        let dispatch = self.dispatch(provider.delivery_provider());
        let sent = self
            .state
            .alternative_dispatcher
            .dispatch(&config, &self.to, text, self.calls)
            .await
            .map(|taken| taken.external_id);
        // A call the provider reports on is under way until it does.
        let taken = match (self.calls, config.status_callback_url.is_some()) {
            (false, _) => "Sent",
            (true, true) => "Calling",
            (true, false) => "Success",
        };
        self.finish(&log, &sent, taken, dispatch).await;
        sent.map(|_| Self::sent_from(from)).map_err(|error| {
            tracing::warn!(%error, provider = label, "a project's telephony test was not taken");
            self.refuse(&sanitized_provider_test_error(
                label, self.calls, provider, &error,
            ))
        })
    }
}

/// Formats an alternative telephony provider test error for `/call/test` and `/sms/test`
/// without reflecting raw internal HTTP response bodies to callers (`A5-T3-02`).
fn sanitized_provider_test_error(
    label: &str,
    calls: bool,
    provider: TelephonyProviderKind,
    error: &TelephonyError,
) -> String {
    const MAX_CALLER_ERROR_CHARS: usize = 240;
    let kind = if calls { "call" } else { "SMS" };
    match error {
        TelephonyError::Validation(msg) => {
            let clean = msg.split_whitespace().collect::<Vec<_>>().join(" ");
            if clean.chars().count() <= MAX_CALLER_ERROR_CHARS {
                clean
            } else {
                let prefix: String = clean.chars().take(MAX_CALLER_ERROR_CHARS - 3).collect();
                format!("{prefix}...")
            }
        }
        TelephonyError::Transport(_) => format!(
            "Could not reach {label} to send the test {kind}. Check your configuration and network settings."
        ),
        TelephonyError::Provider {
            status_code,
            message,
            ..
        } => {
            // Never reflect raw upstream response bodies for customer-configured HTTP targets.
            if matches!(
                provider,
                TelephonyProviderKind::SipVoiceGateway
                    | TelephonyProviderKind::HttpTemplate
                    | TelephonyProviderKind::Gateway
            ) {
                return format!(
                    "{label} rejected the test {kind} with HTTP {status_code}. Check the provider logs for details."
                );
            }
            // For managed cloud providers, extract only a concise structured JSON message if present.
            if let Ok(parsed) = serde_json::from_str::<Value>(message) {
                let structured = parsed
                    .get("message")
                    .or_else(|| parsed.get("error"))
                    .or_else(|| parsed.get("detail"))
                    .and_then(Value::as_str)
                    .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
                    .filter(|s| !s.is_empty());
                if let Some(detail) = structured {
                    let capped = if detail.chars().count() <= MAX_CALLER_ERROR_CHARS {
                        detail
                    } else {
                        let prefix: String =
                            detail.chars().take(MAX_CALLER_ERROR_CHARS - 3).collect();
                        format!("{prefix}...")
                    };
                    return format!("{label} rejected the test {kind} (HTTP {status_code}): {capped}");
                }
            }
            format!("{label} rejected the test {kind} with HTTP {status_code}.")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_pg::{find_table, DatabaseRequestType, RbacEngine};

    /// Who may add a configuration, as the model has it.
    #[test]
    fn a_test_is_for_who_may_add_a_configuration() {
        let create = find_table("ProjectCallSMSConfig")
            .map(|table| RbacEngine::table_permissions(table, DatabaseRequestType::Create));
        assert_eq!(create, Some(PROJECT_CALL_SMS_CONFIG_CREATE_PERMISSIONS));
    }
}
