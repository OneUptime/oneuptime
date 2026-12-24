//! What Azure Communication Services reports about a call it placed (Node
//! `AzureAcs/AzureAcsEventCallback.ts`).
//!
//! Azure only makes the phone ring. When somebody answers, it has to be asked to read the page
//! out and to listen for a key, and to hang up at the end.

use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{Path, RawQuery, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_db_pg::DbError;
use ou_delivery_ledger::{DeliveryConfig, DeliveryProvider};
use serde_json::{json, Value};

use super::handlers::{apply_call_callback_update, correct_call_outcome};
use super::{
    is_call_status_before_outcome, map_azure_dtmf_tone,
    project_call_sms_config_to_alternative_config, provider_kind_db_name,
};
use crate::delivery_reports::provider_config_of_query;
use crate::router::stores::{CallLogCallbackRecord, NotificationDataStore};
use crate::router::{constant_time_str_eq, json_error, NotificationRouterState};
use crate::voice_sms::{
    hang_up_azure_call, scrubbed_provider_text, AlternativeProviderConfig, PlacedAzureCall,
    TelephonyError, TelephonyProviderKind,
};

/// How long a call is remembered as answered: Azure may say so more than once, and the person is
/// spoken to once.
const ANSWERED_FOR: Duration = Duration::from_secs(15 * 60);

/// What Azure's `subCode` is when nobody pressed a key in time, neither a first nor a next one.
const NO_KEY_PRESSED: [u64; 2] = [8510, 8532];

/// `POST /call/azure-acs-events/{call_log_id}/{token}` (`AzureAcsEventCallback.ts`).
pub async fn handle_azure_acs_call_events(
    State(state): State<Arc<NotificationRouterState>>,
    Path((call_log_id, token)): Path<(String, String)>,
    RawQuery(query): RawQuery,
    body: Bytes,
) -> Response {
    let Some(store) = &state.data_store else {
        return json_error(StatusCode::FORBIDDEN, "call log store not configured");
    };
    let Ok(Some(log)) = store.find_call_log_for_callback(&call_log_id).await else {
        return json_error(StatusCode::FORBIDDEN, "invalid callback");
    };
    let Some(expected_token) = log.status_callback_token.as_deref() else {
        return json_error(StatusCode::FORBIDDEN, "invalid callback token");
    };
    if !constant_time_str_eq(expected_token, &token) {
        return json_error(StatusCode::FORBIDDEN, "invalid callback token");
    }
    let Ok(parsed) = serde_json::from_slice::<Value>(&body) else {
        return json_error(StatusCode::BAD_REQUEST, "invalid json");
    };
    let events = match parsed {
        Value::Array(events) => events,
        event => vec![event],
    };
    let call = AzureCall {
        state: &state,
        store: store.as_ref(),
        log: &log,
        placed_on: provider_config_of_query(query.as_deref()),
    };
    for event in &events {
        let kind = event
            .get("type")
            .or_else(|| event.get("eventType"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        if kind == "Microsoft.EventGrid.SubscriptionValidationEvent" {
            if let Some(code) = event
                .pointer("/data/validationCode")
                .and_then(Value::as_str)
            {
                return (StatusCode::OK, Json(json!({ "validationResponse": code })))
                    .into_response();
            }
        }
        if let Err(error) = call.take(kind, event).await {
            tracing::error!(%error, call_log_id = %log.id, "The key pressed on a call through Azure could not be applied");
            return json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "failed to apply keypad action",
            );
        }
    }
    (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
}

/// A call Azure reports about.
struct AzureCall<'a> {
    state: &'a NotificationRouterState,
    store: &'a dyn NotificationDataStore,
    log: &'a CallLogCallbackRecord,
    /// Whose settings it was placed on.
    placed_on: DeliveryConfig,
}

impl AzureCall<'_> {
    async fn take(&self, kind: &str, event: &Value) -> Result<(), DbError> {
        let connection = event
            .pointer("/data/callConnectionId")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let result = event.pointer("/data/resultInformation");
        let number = |name: &str| result?.get(name)?.as_u64();
        let said = result
            .and_then(|result| result.get("message"))
            .and_then(Value::as_str)
            .filter(|said| !said.trim().is_empty());
        match kind
            .strip_prefix("Microsoft.Communication.")
            .unwrap_or(kind)
        {
            "CallConnected" => {
                let _ = Self::answered;
                self.ended(self.log, "Success", "Azure ACS call connected.", None).await;
            }
            "RecognizeCompleted" => {
                let pressed = self.key_pressed(event).await;
                self.hang_up(connection).await;
                return pressed;
            }
            // All of it was read out, or nobody pressed a key.
            "PlayCompleted" => self.hang_up(connection).await,
            "RecognizeFailed"
                if number("subCode").is_some_and(|code| NO_KEY_PRESSED.contains(&code)) =>
            {
                self.hang_up(connection).await;
            }
            "RecognizeFailed" | "PlayFailed" => {
                let why = scrubbed_provider_text(said.unwrap_or("it gave no reason"), &[]);
                self.said_nothing(&format!(
                    "The call was answered, but Azure Communication Services could not read the message out ({why})."
                ))
                .await;
                self.hang_up(connection).await;
            }
            "CreateCallFailed" => {
                let (code, sub_code) = (number("code"), number("subCode"));
                let is = |number: u64| code == Some(number) || sub_code == Some(number);
                let status = if is(486) {
                    "Busy"
                } else if is(480) || is(408) {
                    "Missed Call"
                } else {
                    "Error"
                };
                let code = sub_code.or(code).map(|code| code.to_string());
                let why = said.or(code.as_deref()).unwrap_or("unknown");
                let message = format!("Azure ACS call failed ({why}).");
                self.ended(self.log, status, &message, code.as_deref())
                    .await;
            }
            // What else it says changes nothing: that the call was hung up, say.
            _ => {}
        }
        Ok(())
    }

    /// Somebody answered: reads the page out to them, once.
    async fn answered(&self, connection: &str) {
        let key = format!("azure-call-answered-{}", self.log.id);
        let cache = self.state.cache.as_deref();
        let is_first = self
            .state
            .answered_azure_calls
            .is_first(cache, &key, ANSWERED_FOR);
        if !is_first.await {
            return;
        }
        match self.read_out(connection).await {
            Ok(()) => {
                self.ended(self.log, "Success", "Azure ACS call connected.", None)
                    .await;
            }
            Err(error) => {
                self.said_nothing(&format!(
                    "The call was answered, but nothing was read out: {error}"
                ))
                .await;
                // Azure may have been asked all the same when only its answer was lost.
                if !matches!(error, TelephonyError::Transport(_)) {
                    self.hang_up(connection).await;
                }
            }
        }
    }

    async fn read_out(&self, connection: &str) -> Result<(), TelephonyError> {
        let Some(placed) = self.placed().await else {
            return Err(TelephonyError::Validation(
                "OneUptime no longer knew what this call was to say.".to_owned(),
            ));
        };
        let settings = self.settings_of(Some(&placed)).await?;
        let asker = &self.state.alternative_dispatcher.asker;
        placed.speak(asker, &settings, connection).await
    }

    async fn hang_up(&self, connection: &str) {
        let placed = self.placed().await;
        let hung_up = match self.settings_of(placed.as_ref()).await {
            Ok(settings) => {
                let asker = &self.state.alternative_dispatcher.asker;
                hang_up_azure_call(asker, &settings, connection).await
            }
            Err(error) => Err(error),
        };
        if let Err(error) = hung_up {
            // The person may have been faster.
            tracing::info!(%error, call_log_id = %self.log.id, "Azure did not hang up a call that was over");
        }
    }

    /// What the call is to say, while it is known.
    async fn placed(&self) -> Option<PlacedAzureCall> {
        PlacedAzureCall::of_log(&self.log.id, self.state.cache.as_deref()).await
    }

    /// The settings the call was placed on: those `placed` is of, or the only ones there are.
    async fn settings_of(
        &self,
        placed: Option<&PlacedAzureCall>,
    ) -> Result<AlternativeProviderConfig, TelephonyError> {
        let settings = self.settings().await.map_err(|error| {
            tracing::error!(%error, call_log_id = %self.log.id, "The settings of Azure Communication Services could not be read");
            TelephonyError::Validation(
                "the settings of Azure Communication Services could not be read.".to_owned(),
            )
        })?;
        let its_own = match placed {
            Some(placed) => settings.into_iter().find(|settings| placed.is_of(settings)),
            None => <[AlternativeProviderConfig; 1]>::try_from(settings)
                .ok()
                .map(|[settings]| settings),
        };
        its_own.ok_or_else(|| {
            TelephonyError::Validation(
                "the Azure Communication Services settings it was placed with were changed or deleted."
                    .to_owned(),
            )
        })
    }

    /// The settings of Azure of those who placed the call: a project's call is never answered on
    /// the installation's settings.
    async fn settings(&self) -> Result<Vec<AlternativeProviderConfig>, DbError> {
        let azure = TelephonyProviderKind::AzureAcs;
        if self.placed_on == DeliveryConfig::Server {
            let server = self.store.load_server_telephony_config().await?;
            let settings = server.call_alt_provider.into_iter();
            return Ok(settings.filter(|settings| settings.kind == azure).collect());
        }
        let Some(project) = self.log.project_id.as_deref() else {
            return Ok(Vec::new());
        };
        let records = self
            .store
            .list_call_sms_configs_by_provider(Some(project), provider_kind_db_name(azure))
            .await?;
        Ok(records
            .iter()
            .filter_map(project_call_sms_config_to_alternative_config)
            .collect())
    }

    async fn key_pressed(&self, event: &Value) -> Result<(), DbError> {
        let tone = event
            .pointer("/data/recognizeResult/dtmfResult/tones/0")
            .or_else(|| event.pointer("/data/dtmfResult/tones/0"))
            .or_else(|| event.pointer("/data/tones/0"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        let page = self.log.user_on_call_log_timeline_id.as_deref();
        if let Some((digit, page)) = map_azure_dtmf_tone(tone).zip(page) {
            self.store.apply_on_call_keypad_digit(page, digit).await?;
        }
        Ok(())
    }

    async fn ended(
        &self,
        log: &CallLogCallbackRecord,
        status: &str,
        message: &str,
        code: Option<&str>,
    ) {
        apply_call_callback_update(
            self.store,
            log,
            status,
            Some(message),
            code,
            self.placed_on,
            DeliveryProvider::AzureCommunicationServices,
        )
        .await;
    }

    /// The person heard nothing, so nobody was paged, whatever was written down before.
    async fn said_nothing(&self, message: &str) {
        let now = self.store.find_call_log_for_callback(&self.log.id).await;
        let now = now.ok().flatten();
        let log = now.as_ref().unwrap_or(self.log);
        if is_call_status_before_outcome(log.status.as_deref()) {
            self.ended(log, "Error", message, None).await;
        } else {
            correct_call_outcome(self.store, log, message, self.placed_on).await;
        }
    }
}
