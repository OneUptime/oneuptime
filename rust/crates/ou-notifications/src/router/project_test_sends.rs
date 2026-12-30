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
//! kept in the project's log as one, and is never said to be sent when it was not. One person may
//! send only so many tests in an hour (`crate::test_send_limit`), as each may ring any phone.

use super::alt_callbacks::{provider_kind_db_name, provider_kind_of, provider_label};
use super::answers::{self, error_response, exception_answer};
use super::auth::{
    require_a_test_left, require_authenticated_project_member, tenant_holds_permission_group,
    ProjectRouteAccess, TEST_NOTIFICATION_PERMISSION_MESSAGE,
};
use super::stores::{NewCallLog, NewSmsLog, NotificationDataStore, ProjectCallSmsConfigRecord};
use super::NotificationRouterState;
use crate::delivery_reports::with_provider_config;
use crate::email_settings::{js_text, js_truthy};
use crate::installation_brand::installation_brand;
use crate::project_sending::{
    record_project_sending_outcome, ProjectFailure, ProjectMessage, ProjectSendingOutcome,
};
use crate::twilio_numbers::{twilio_refusal, TwilioUse};
use crate::voice_sms::{
    telephony_failure_reason, OutgoingMessage, ProviderDispatchResult, Sender, TakenMessage,
    TelephonyError, TelephonyProviderKind, TwimlStep,
};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::Utc;
use ou_db_pg::typed_values::phone;
use ou_db_pg::DbError;
use ou_delivery_ledger::{DeliveryChannel, DeliveryConfig, DeliveryDispatch, DeliveryProvider};
use ou_wire::ExceptionCode;
use serde_json::json;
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

/// Whether a provider can report to this server what becomes of a message: it has an address for
/// the outside. Without one a message's log has no token, for nobody will show it.
fn hears_back(state: &NotificationRouterState) -> bool {
    !state.twilio_public_base_url.trim().is_empty()
}

/// The status a message's log is written with, before the message is sent.
fn status_before(is_call: bool) -> &'static str {
    if is_call {
        "Calling"
    } else {
        "Sending"
    }
}

/// One test, past the checks of who sends it.
struct TestSend<'a> {
    state: &'a NotificationRouterState,
    store: &'a dyn NotificationDataStore,
    request_id: &'a str,
    /// Who sends it.
    user_id: String,
    project_id: String,
    config: ProjectCallSmsConfigRecord,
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
    let failed = |error: DbError| answers::db_error_answer(&error, &request_id);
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
        .filter(|config| config.project_id.eq_ignore_ascii_case(&caller.project_id))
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
        user_id: caller.user_id,
        project_id: caller.project_id,
        config,
        to: phone(&to).map_err(|refusal| refused(&refusal))?,
        calls,
    };
    let provider = provider_kind_of(&test.config);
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

    /// The configuration is not for what is being tested.
    fn cannot_send(&self, provider: TelephonyProviderKind) -> Response {
        let label = provider_label(provider);
        self.lacks(&if self.calls {
            format!("This {label} configuration cannot place voice calls.")
        } else {
            format!("This {label} configuration cannot send SMS.")
        })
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

    /// Nothing but the provider is left to say no: the project has the channel on, and the person
    /// who sends the test may send one more.
    async fn check_it_may_go_out(&self) -> Result<(), Response> {
        self.check_channel_is_on().await?;
        require_a_test_left(self.state, &self.user_id, self.request_id).await
    }

    /// The project's log of the test, written before it goes out.
    async fn log(&self, from: Option<&str>, provider: &str) -> Result<Logged, Response> {
        let callback_token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        let (project_id, to_number) = (Some(self.project_id.clone()), self.to.clone());
        let from_number = from.map(str::to_owned);
        let status = status_before(self.calls).to_owned();
        let provider_type = Some(provider.to_owned());
        let status_callback_token = hears_back(self.state).then(|| callback_token.clone());
        let brand = installation_brand();
        let created = if self.calls {
            let log = NewCallLog {
                project_id,
                to_number,
                from_number,
                call_data: json!([{ "sayMessage": brand.text(TEST_CALL) }]),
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
                sms_text: brand.text(TEST_SMS).into_owned(),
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

    /// What became of it, in the log: how it stands once its provider took it, or why it did not.
    async fn finish(
        &self,
        log: &Logged,
        sent: &Result<TakenMessage, TelephonyError>,
        mut dispatch: DeliveryDispatch,
    ) {
        if let Err(error) = sent {
            dispatch.set_failure_reason(telephony_failure_reason(error));
        }
        dispatch.end_as_sent(sent.is_ok());
        self.note_sending(sent.as_ref().err()).await;
        let id = log.id.as_str();
        match sent {
            Ok(taken) => {
                self.keep_provider_id(id, taken).await;
                self.write_status(id, taken.log_status, &taken.log_message)
                    .await;
            }
            Err(error) => self.write_status(id, "Error", &error.to_string()).await,
        }
        self.store.tell_of_log(self.calls, id).await;
    }

    /// Keeps what the provider calls the message, which its reports name it by.
    async fn keep_provider_id(&self, log_id: &str, taken: &TakenMessage) {
        let Some(id) = taken.provider_id.as_deref().map(str::trim) else {
            return;
        };
        let kept = match (id.is_empty(), self.calls) {
            (true, _) => Ok(()),
            (false, true) => self.store.set_call_log_provider_call_id(log_id, id).await,
            (false, false) => self.store.set_sms_log_provider_message_id(log_id, id).await,
        };
        if let Err(error) = kept {
            tracing::warn!(%error, log_id, provider_id = id, "Could not keep the ID a provider gave a message");
        }
    }

    /// Writes on the log how the message stands. A report that was faster than the provider's
    /// answer says more, and stays.
    async fn write_status(&self, log_id: &str, status: &str, says: &str) {
        let (was, says) = (Some(status_before(self.calls)), Some(says));
        let store = self.store;
        let written = if self.calls {
            store.move_call_log_status(log_id, was, status, says, None)
        } else {
            store.move_sms_log_status(log_id, was, status, says, None)
        };
        if let Err(error) = written.await {
            tracing::error!(%error, log_id, status, "a test send's log could not be finished");
        }
    }

    /// A test says how the configuration does, as every message through it. `failed` is why it
    /// was not taken.
    async fn note_sending(&self, failed: Option<&TelephonyError>) {
        let id = |id: &str| Uuid::try_parse(id).ok();
        let ids = id(&self.project_id).zip(id(&self.config.id));
        let (Some(pool), Some((project_id, sender_id))) = (self.store.pg_pool(), ids) else {
            return;
        };
        let outcome = ProjectSendingOutcome {
            project_id,
            sender_id,
            message: if self.calls {
                ProjectMessage::Call
            } else {
                ProjectMessage::Sms
            },
            failed: failed.map(ProjectFailure::of_telephony),
            at: Utc::now(),
        };
        if let Err(error) = record_project_sending_outcome(pool, &outcome).await {
            tracing::warn!(%error, "It could not be written down how a project's own phone account did");
        }
    }

    /// The test went out, from this number.
    fn sent_from(number: Option<&str>) -> Response {
        (StatusCode::OK, Json(json!({ "fromPhoneNumber": number }))).into_response()
    }

    async fn through_twilio(&self) -> Result<Response, Response> {
        let (config, numbers) = (&self.config, self.config.numbers());
        if config.twilio_account_sid.is_none() {
            return Err(self.lacks("twilioAccountSID is required"));
        }
        if config.twilio_auth_token.is_none() {
            return Err(self.lacks("twilioAuthToken is required"));
        }
        if numbers.primary.is_none() && numbers.used_for != TwilioUse::SmsOnly {
            return Err(self.lacks("twilioPrimaryPhoneNumber is required"));
        }
        if let Some(reason) = numbers.cannot_send_reason(self.calls) {
            return Err(self.lacks(&reason));
        }
        let sender = match config.sender(&self.to, self.calls) {
            Ok(Some(Sender::Twilio(sender))) => sender,
            Ok(_) => return Err(self.cannot_send(TelephonyProviderKind::Twilio)),
            Err(lacks) => return Err(self.lacks(&lacks)),
        };
        let from = sender.from.clone();
        self.check_it_may_go_out().await?;
        let log = self.log(Some(&from), "Twilio").await?;
        let base = self.state.twilio_public_base_url.trim();
        let base = base.trim_end_matches('/');
        let kind = if self.calls { "call" } else { "sms" };
        // Its callback says it went out on the project's own account (`withProviderConfig`).
        let callback = hears_back(self.state).then(|| {
            let (id, token) = (&log.id, &log.callback_token);
            let url = format!("{base}/notification/{kind}/status-callback/{id}/{token}");
            with_provider_config(&url, true)
        });
        let callback = callback.as_deref();
        let api = self.state.twilio_api_base_url_override.clone();
        let client = sender.client(api);
        let dispatch = self.dispatch(DeliveryProvider::Twilio);
        let sent = if self.calls {
            let says = [TwimlStep::Say {
                message: TEST_CALL.to_owned(),
            }];
            let voice = sender.account.call_voice.as_deref();
            client
                .make_call(&self.to, &says, "en", voice, callback, None)
                .await
        } else {
            client.send_sms(&self.to, TEST_SMS, callback).await
        };
        let sent = sent.map(|sid| {
            let taken = ProviderDispatchResult::by_twilio(sid);
            TakenMessage::of(self.calls, taken, callback.is_some())
        });
        self.finish(&log, &sent, dispatch).await;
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
        let config = match self.config.sender(&self.to, self.calls) {
            Ok(Some(Sender::Other(config))) => config,
            Ok(_) => return Err(self.cannot_send(provider)),
            Err(lacks) => return Err(self.lacks(&lacks)),
        };
        self.check_it_may_go_out().await?;
        let from = config.sender_for_log(&self.to, self.calls);
        let from = from.as_deref();
        let log = self.log(from, provider_kind_db_name(provider)).await?;
        let spoken = [TwimlStep::Say {
            message: TEST_CALL.to_string(),
        }];
        let config = config.for_message(OutgoingMessage {
            is_call: self.calls,
            public_url: self.state.twilio_public_base_url.trim(),
            log: Some((log.id.clone(), &log.callback_token)),
            steps: &spoken,
            language: "en",
            ..OutgoingMessage::default()
        });
        let text = if self.calls { TEST_CALL } else { TEST_SMS };
        let is_awaited = config.status_callback_url.is_some();
        let dispatch = self.dispatch(provider.delivery_provider());
        let sent = self
            .state
            .alternative_dispatcher
            .dispatch(&config, &self.to, text, self.calls)
            .await
            .map(|taken| TakenMessage::of(self.calls, taken, is_awaited));
        self.finish(&log, &sent, dispatch).await;
        sent.map(|_| Self::sent_from(from)).map_err(|error| {
            let label = provider_label(provider);
            tracing::warn!(%error, provider = label, "a project's telephony test was not taken");
            self.refuse(&error.to_string())
        })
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
