//! Setting up the server's WhatsApp in the Admin Dashboard (Settings > WhatsApp): `POST
//! /whatsapp/{connect,verify-connection,generate-webhook-token,templates-status,test}` (Node's
//! `Notification/API/WhatsApp.ts`), for master admins.
//!
//! The settings are the server's own, in `GlobalConfig`. They are checked with Meta before they
//! are kept, and nothing is said to be connected that was not saved.

use super::answers::{self, exception_answer};
use super::auth::require_master_admin;
use super::stores::{GlobalWhatsAppConfig, NotificationDataStore};
use super::{provider_failure, NotificationRouterState};
use crate::email_settings::{js_text, js_truthy};
use crate::messaging_push::{MessagingError, WhatsAppClient};
use crate::sending_health::{ServerSendingChannel, ServerSendingOutcome};
use crate::whatsapp_setup::{is_meta_numeric_id, WhatsAppSendRefusal, INVALID_BUSINESS_ACCOUNT_ID};
use crate::whatsapp_templates::build_whatsapp_test_notification;
use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use ou_db_pg::typed_values::phone;
use ou_wire::ExceptionCode;
use serde_json::{json, Map, Value};
use std::sync::Arc;

/// What a server without its PostgreSQL database answers.
const NO_POSTGRES: &str =
    "This server is not connected to a PostgreSQL database, which keeps its WhatsApp settings.";

/// A request of a master admin's.
struct AdminRequest {
    state: Arc<NotificationRouterState>,
    headers: HeaderMap,
    id: String,
    body: Value,
}

impl AdminRequest {
    /// Refused unless a master admin asks.
    async fn read(
        state: Arc<NotificationRouterState>,
        headers: HeaderMap,
        raw: Bytes,
    ) -> Result<Self, Response> {
        let id = answers::request_id(&headers);
        require_master_admin(&state, &headers, &id).await?;
        let body = answers::express_body(&headers, &raw, &id)?;
        Ok(Self {
            state,
            headers,
            id,
            body,
        })
    }

    /// `String(body[name] || "").trim()`.
    fn text(&self, name: &str) -> String {
        self.body
            .get(name)
            .filter(|value| js_truthy(value))
            .map(|value| js_text(value).trim().to_owned())
            .unwrap_or_default()
    }

    /// A refusal the administrator reads.
    fn refuse(&self, message: impl std::fmt::Display) -> Response {
        exception_answer(
            ExceptionCode::BadDataException,
            &message.to_string(),
            &self.id,
        )
    }

    fn store(&self) -> Result<&dyn NotificationDataStore, Response> {
        self.state
            .data_store
            .as_deref()
            .ok_or_else(|| exception_answer(ExceptionCode::ServerException, NO_POSTGRES, &self.id))
    }

    fn client(&self) -> WhatsAppClient {
        self.state
            .whatsapp_client
            .as_deref()
            .cloned()
            .unwrap_or_default()
    }

    /// The saved settings, with the access token and the phone number a message needs (Node's
    /// `getMetaWhatsAppConfig`).
    async fn saved(&self) -> Result<SavedWhatsApp, Response> {
        let saved = self
            .store()?
            .load_global_whatsapp_config()
            .await
            .map_err(|error| provider_failure(&self.headers, &error))?;
        let missing = |what: &str| {
            self.refuse(format!(
                "Meta WhatsApp {what} not configured. Please set it in the Admin Dashboard: {}/admin",
                self.state.twilio_public_base_url.trim_end_matches('/')
            ))
        };
        Ok(SavedWhatsApp {
            access_token: saved.access_token.ok_or_else(|| missing("access token"))?,
            phone_number_id: saved
                .phone_number_id
                .ok_or_else(|| missing("phone number ID"))?,
            business_account_id: saved.business_account_id,
        })
    }

    async fn save(&self, changes: GlobalWhatsAppConfig) -> Result<(), Response> {
        self.store()?
            .save_global_whatsapp_config(&changes)
            .await
            .map_err(|error| provider_failure(&self.headers, &error))
    }
}

/// The saved settings a message goes out with.
struct SavedWhatsApp {
    access_token: String,
    phone_number_id: String,
    business_account_id: Option<String>,
}

/// `answer`, with `state` said of it first.
fn stating(state: &str, answer: &impl serde::Serialize) -> Response {
    let mut said = Map::new();
    said.insert(state.to_owned(), Value::Bool(true));
    if let Value::Object(fields) = json!(answer) {
        said.extend(fields);
    }
    (StatusCode::OK, Json(Value::Object(said))).into_response()
}

fn answered(answer: Result<Response, Response>) -> Response {
    answer.unwrap_or_else(|refused| refused)
}

/// `POST /whatsapp/connect`: keeps an access token and a phone number, and a business account,
/// once Meta says the token reaches the number.
pub(crate) async fn handle_connect(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    answered(connect(state, headers, raw).await)
}

async fn connect(
    state: Arc<NotificationRouterState>,
    headers: HeaderMap,
    raw: Bytes,
) -> Result<Response, Response> {
    let request = AdminRequest::read(state, headers, raw).await?;
    let access_token = request.text("accessToken");
    let phone_number_id = request.text("phoneNumberId");
    let business_account_id = request.text("businessAccountId");
    if access_token.is_empty() {
        return Err(request.refuse("Access token is required."));
    }
    if phone_number_id.is_empty() {
        return Err(request.refuse("Phone Number ID is required."));
    }
    if !business_account_id.is_empty() && !is_meta_numeric_id(&business_account_id) {
        return Err(request.refuse(INVALID_BUSINESS_ACCOUNT_ID));
    }
    request.store()?;
    let number = request
        .client()
        .verify_credentials(&access_token, &phone_number_id)
        .await
        .map_err(|refusal| request.refuse(refusal))?;
    let changes = GlobalWhatsAppConfig {
        access_token: Some(access_token),
        phone_number_id: Some(phone_number_id),
        business_account_id: Some(business_account_id).filter(|id| !id.is_empty()),
        ..GlobalWhatsAppConfig::default()
    };
    request.save(changes).await?;
    Ok(stating("connected", &number))
}

/// `POST /whatsapp/verify-connection`: asks Meta about a token and a number, the saved ones for
/// what the request leaves out.
pub(crate) async fn handle_verify_connection(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    answered(verify_connection(state, headers, raw).await)
}

async fn verify_connection(
    state: Arc<NotificationRouterState>,
    headers: HeaderMap,
    raw: Bytes,
) -> Result<Response, Response> {
    let request = AdminRequest::read(state, headers, raw).await?;
    let mut access_token = request.text("accessToken");
    let mut phone_number_id = request.text("phoneNumberId");
    if access_token.is_empty() || phone_number_id.is_empty() {
        let saved = request.saved().await?;
        if access_token.is_empty() {
            access_token = saved.access_token;
        }
        if phone_number_id.is_empty() {
            phone_number_id = saved.phone_number_id;
        }
    }
    let number = request
        .client()
        .verify_credentials(&access_token, &phone_number_id)
        .await
        .map_err(|refusal| request.refuse(refusal))?;
    Ok(stating("verified", &number))
}

/// `POST /whatsapp/generate-webhook-token`: a new token Meta proves itself with when it is given
/// the webhook's address.
pub(crate) async fn handle_generate_webhook_token(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    answered(generate_webhook_token(state, headers, raw).await)
}

async fn generate_webhook_token(
    state: Arc<NotificationRouterState>,
    headers: HeaderMap,
    raw: Bytes,
) -> Result<Response, Response> {
    let request = AdminRequest::read(state, headers, raw).await?;
    let mut random = [0_u8; 32];
    SystemRandom::new()
        .fill(&mut random)
        .map_err(|error| provider_failure(&request.headers, &error))?;
    let verify_token = URL_SAFE_NO_PAD.encode(random);
    let changes = GlobalWhatsAppConfig {
        webhook_verify_token: Some(verify_token.clone()),
        ..GlobalWhatsAppConfig::default()
    };
    request.save(changes).await?;
    let host = request.state.twilio_public_base_url.trim_end_matches('/');
    let answer = json!({
        "verifyToken": verify_token,
        "webhookUrl": format!("{host}/api/notification/whatsapp/webhook"),
    });
    Ok((StatusCode::OK, Json(answer)).into_response())
}

/// `POST /whatsapp/templates-status`: which of the templates OneUptime sends Meta has approved.
pub(crate) async fn handle_templates_status(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    answered(templates_status(state, headers, raw).await)
}

async fn templates_status(
    state: Arc<NotificationRouterState>,
    headers: HeaderMap,
    raw: Bytes,
) -> Result<Response, Response> {
    let request = AdminRequest::read(state, headers, raw).await?;
    let saved = request.saved().await?;
    let business_account_id = Some(request.text("businessAccountId"))
        .filter(|id| !id.is_empty())
        .or(saved.business_account_id)
        .ok_or_else(|| {
            request.refuse("Add your Business Account ID first so OneUptime can check template approval status with Meta.")
        })?;
    let status = request
        .client()
        .templates_status(&saved.access_token, &business_account_id)
        .await
        .map_err(|refusal| request.refuse(refusal))?;
    Ok((StatusCode::OK, Json(status)).into_response())
}

/// `POST /whatsapp/test`: sends the test template with the saved settings. It is the server's
/// message, whoever asks: no project is charged for it, and none logs it. What Meta answered is
/// what OneUptime Health says of the server's WhatsApp.
pub(crate) async fn handle_test(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    answered(test(state, headers, raw).await)
}

async fn test(
    state: Arc<NotificationRouterState>,
    headers: HeaderMap,
    raw: Bytes,
) -> Result<Response, Response> {
    let request = AdminRequest::read(state, headers, raw).await?;
    let to = request.text("toPhone");
    if to.is_empty() {
        return Err(request.refuse("toPhone is required"));
    }
    let to = phone(&to).map_err(|refusal| request.refuse(refusal))?;
    let saved = request.saved().await?;
    let message = build_whatsapp_test_notification();
    let sent = request
        .client()
        .send_template_message(
            &saved.access_token,
            &saved.phone_number_id,
            &to,
            &message.template_key,
            &message.language_code,
            &message.body_template,
            &message.ordered_param_names,
            &message.variables,
        )
        .await
        .map_err(|error| match error {
            MessagingError::Provider { message, .. } => {
                WhatsAppSendRefusal::read(&message, &saved.access_token)
            }
            error => WhatsAppSendRefusal {
                words: error.to_string(),
                code: None,
            },
        });
    let outcome = match &sent {
        Ok(_) => ServerSendingOutcome::success(ServerSendingChannel::WhatsApp),
        Err(refusal) => refusal.outcome(&to),
    };
    if let Err(error) = request
        .store()?
        .record_server_sending_health(&outcome)
        .await
    {
        tracing::error!(%error, "How the WhatsApp test went could not be kept");
    }
    match sent {
        Ok(_) => Ok((StatusCode::OK, Json(json!({}))).into_response()),
        Err(refusal) => Err(request.refuse(refusal.words)),
    }
}
