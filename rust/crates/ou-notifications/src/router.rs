use crate::email::{
    send_even_without_images, verify_amazon_sns_event, verify_mailgun_event, verify_postmark_event,
    verify_resend_event, verify_sendgrid_event, EmailMessage, MailTransport,
};
use crate::email_service::{send_mail_of_request_body, EmailSendError, MailService};
use crate::messaging_push::{
    is_valid_telegram_secret_token, send_signed_webhook, verify_whatsapp_signature,
    whatsapp_unknown_id_http_status, ExpoPushClient, TelegramClient, TelegramMessage,
    WhatsAppClient, WhatsAppDeliveryStatus, WhatsAppSending, WhatsAppSendsOnTheirWay,
};
use crate::rules::js_number;
use crate::slack::{build_slack_blocks, SlackBlockInput, SlackClient};
use crate::teams::{BotFrameworkTokenVerifier, MicrosoftTeamsClient, TeamsCardButton};
use crate::voice_sms::{
    build_call_and_sms_gateway_payload, build_twiml_for_call, rewrite_twilio_public_path,
    sign_keypad_token, verify_gateway_status_callback, verify_keypad_token,
    verify_twilio_webhook_signature, CallAndSmsGatewayClient, CallAndSmsGatewayEvent,
    GatewayActionLinks, GatewayInLanguage, GatewayPayloadInput, TwilioClient, TwimlStep,
};
use crate::whatsapp_store::{
    build_whatsapp_status_message, InMemoryWhatsAppStatusStore, WhatsAppSentRecord,
    WhatsAppStatusStore, WhatsAppStatusTransition,
};
use axum::body::Bytes;
use axum::extract::{OriginalUri, Path, Query, State};
use axum::http::uri::PathAndQuery;
use axum::http::{header, HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use ou_base_api::AuthResolver;
use ou_http_kit::{verify_slack_signature, SsrfPolicy};
use ou_security::{
    ClientIpResolver, ClusterKeyAuthorization, InMemoryRateLimitStore, RateLimitStore,
    WrongClusterKeyLimit,
};
use push_relay::push_relay_routes;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;
use subtle::ConstantTimeEq;
use uuid::Uuid;

pub mod admin_email;
mod answers;
mod push_relay;

pub use admin_email::{AuthResolverSessions, RequestSession, RequestSessions, UserEmails};
pub use push_relay::{
    read_push_relay_server_enabled, PushRelayRateLimits, RelayRateLimiter, RelayRouteRateLimit,
    MAX_EXPO_PUSH_RECEIPT_IDS_PER_REQUEST, PUSH_RELAY_NOT_SERVED_MESSAGE,
    RELAY_RATE_LIMITER_MAX_ENTRIES, RELAY_RATE_LIMIT_PER_ADDRESS,
};

/// Provider secrets used by `POST /email/events/{provider}`.
#[derive(Debug, Clone, Default)]
pub struct EmailEventSecrets {
    pub sendgrid_verification_key: Option<String>,
    pub mailgun_signing_key: Option<String>,
    pub postmark_basic_username: Option<String>,
    pub postmark_basic_password: Option<String>,
    pub resend_webhook_secret: Option<String>,
    pub sns_allowed_topic_arns: Vec<String>,
    pub sns_cert_pem_by_url: HashMap<String, String>,
}

/// Shared state backing all notification HTTP routers.
pub struct NotificationRouterState {
    /// Node's `MailService`, which `/email/send` sends with.
    pub mail_service: Option<Arc<MailService>>,
    /// Where a request's session is read, for the master admin's routes.
    pub request_sessions: Option<Arc<dyn admin_email::RequestSessions>>,
    /// Every user's address, which a broadcast goes to.
    pub user_emails: Option<Arc<dyn admin_email::UserEmails>>,
    pub mail_transport: Option<Arc<dyn MailTransport>>,
    pub smtp_test_transport: Option<Arc<dyn MailTransport>>,
    pub twilio_client: Option<Arc<TwilioClient>>,
    pub twilio_webhook_auth_token: Option<String>,
    pub twilio_callback_token: Option<String>,
    pub twilio_public_base_url: String,
    pub keypad_signing_secret: String,
    pub gateway_client: Option<Arc<CallAndSmsGatewayClient>>,
    pub gateway_callback_token: Option<String>,
    pub telegram_client: Option<Arc<TelegramClient>>,
    pub telegram_webhook_secret: Option<String>,
    pub whatsapp_client: Option<Arc<WhatsAppClient>>,
    pub whatsapp_app_secret: Option<String>,
    pub whatsapp_verify_token: Option<String>,
    pub whatsapp_statuses: Arc<dyn WhatsAppStatusStore>,
    /// The `/whatsapp/send` requests Meta has not answered yet.
    pub whatsapp_sends: WhatsAppSendsOnTheirWay,
    pub expo_client: Option<Arc<ExpoPushClient>>,
    /// Whether this server relays pushes for servers without Expo credentials of their
    /// own (Node `PUSH_NOTIFICATION_RELAY_SERVER_ENABLED`); everywhere else the relay's
    /// routes answer `404`. It sends with `expo_client`, which holds `EXPO_ACCESS_TOKEN`.
    pub push_relay_server_enabled: bool,
    /// Each relay route's requests a minute, per client address and per IPv6 `/64`.
    pub push_relay_rate_limits: PushRelayRateLimits,
    /// Where a request comes from, behind the proxies this server trusts
    /// (`TRUSTED_PROXY_HOPS`); the relay's rate limits count by it.
    pub client_ip_resolver: ClientIpResolver,
    /// How long the relay waits for Expo to take a push (`EXPO_PUSH_SEND_TIMEOUT_MS`).
    pub expo_send_timeout: Duration,
    /// How long the relay waits for Expo's receipts (`EXPO_PUSH_RECEIPTS_REQUEST_TIMEOUT_MS`).
    pub expo_receipts_timeout: Duration,
    /// The waits before asking Expo again after its `429`, as `expo-server-sdk` waits.
    pub expo_rate_limit_waits: [Duration; 2],
    /// Checks the cluster-key header of every route only OneUptime's own services call
    /// (`ONEUPTIME_SECRET`). By default a key nobody holds, so those routes refuse every
    /// request until the server is given its own.
    pub cluster_key: Arc<ClusterKeyAuthorization>,
    pub slack_client: Option<Arc<SlackClient>>,
    pub slack_signing_secret: Option<String>,
    pub teams_client: Option<Arc<MicrosoftTeamsClient>>,
    pub bot_verifier: Option<Arc<BotFrameworkTokenVerifier>>,
    pub email_event_secrets: EmailEventSecrets,
    pub webhook_ssrf_policy: SsrfPolicy,
    pub webhook_retry_delays: [Duration; 2],
}

impl std::fmt::Debug for NotificationRouterState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NotificationRouterState")
            .field("has_mail_service", &self.mail_service.is_some())
            .field("has_request_sessions", &self.request_sessions.is_some())
            .field("has_user_emails", &self.user_emails.is_some())
            .field("has_mail_transport", &self.mail_transport.is_some())
            .field("has_twilio_client", &self.twilio_client.is_some())
            .field("has_gateway_client", &self.gateway_client.is_some())
            .field("has_telegram_client", &self.telegram_client.is_some())
            .field("has_whatsapp_client", &self.whatsapp_client.is_some())
            .field("has_expo_client", &self.expo_client.is_some())
            .field("push_relay_server_enabled", &self.push_relay_server_enabled)
            .field("has_slack_client", &self.slack_client.is_some())
            .field("has_teams_client", &self.teams_client.is_some())
            .field("has_bot_verifier", &self.bot_verifier.is_some())
            .finish()
    }
}

impl Default for NotificationRouterState {
    fn default() -> Self {
        Self {
            mail_service: None,
            request_sessions: None,
            user_emails: None,
            mail_transport: None,
            smtp_test_transport: None,
            twilio_client: None,
            twilio_webhook_auth_token: None,
            twilio_callback_token: None,
            twilio_public_base_url: "https://oneuptime.local".to_owned(),
            // A secret nobody holds: keypad tokens are accepted only once the server is
            // given its own, never with one anyone can read here.
            keypad_signing_secret: format!(
                "{}{}",
                Uuid::new_v4().simple(),
                Uuid::new_v4().simple()
            ),
            gateway_client: None,
            gateway_callback_token: None,
            telegram_client: None,
            telegram_webhook_secret: None,
            whatsapp_client: None,
            whatsapp_app_secret: None,
            whatsapp_verify_token: None,
            whatsapp_statuses: Arc::new(InMemoryWhatsAppStatusStore::new()),
            whatsapp_sends: WhatsAppSendsOnTheirWay::default(),
            expo_client: None,
            push_relay_server_enabled: false,
            push_relay_rate_limits: PushRelayRateLimits::default(),
            client_ip_resolver: ClientIpResolver::default(),
            expo_send_timeout: Duration::from_secs(30),
            expo_receipts_timeout: Duration::from_secs(30),
            expo_rate_limit_waits: [Duration::from_secs(1), Duration::from_secs(2)],
            cluster_key: Arc::new(ClusterKeyAuthorization::new(
                None,
                format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple()),
                Arc::new(WrongClusterKeyLimit::new(Arc::new(
                    InMemoryRateLimitStore::new(),
                ))),
                ClientIpResolver::default(),
            )),
            slack_client: None,
            slack_signing_secret: None,
            teams_client: None,
            bot_verifier: None,
            email_event_secrets: EmailEventSecrets::default(),
            webhook_ssrf_policy: SsrfPolicy::default(),
            webhook_retry_delays: [Duration::from_secs(1), Duration::from_secs(2)],
        }
    }
}

impl NotificationRouterState {
    /// Configures a shared [`RateLimitStore`] (such as a Valkey-backed
    /// [`ou_security::CacheRateLimitStore`]) for both `cluster_key` wrong-key limiting
    /// and `push_relay_rate_limits`.
    pub fn with_shared_rate_limit_store(
        mut self,
        cluster_key_secret: Option<String>,
        fallback_signing_key: String,
        store: Arc<dyn RateLimitStore>,
    ) -> Self {
        self.cluster_key = Arc::new(ClusterKeyAuthorization::new(
            cluster_key_secret,
            fallback_signing_key,
            Arc::new(WrongClusterKeyLimit::new(Arc::clone(&store))),
            self.client_ip_resolver,
        ));
        self.push_relay_rate_limits = PushRelayRateLimits::with_rate_limit_store(store);
        self
    }

    /// Configures a shared [`RateLimitStore`] with a custom key prefix for `push_relay_rate_limits`
    /// while also wiring `cluster_key` to the same store.
    pub fn with_shared_rate_limit_store_and_prefix(
        mut self,
        cluster_key_secret: Option<String>,
        fallback_signing_key: String,
        store: Arc<dyn RateLimitStore>,
        push_relay_key_prefix: impl Into<String>,
    ) -> Self {
        self.cluster_key = Arc::new(ClusterKeyAuthorization::new(
            cluster_key_secret,
            fallback_signing_key,
            Arc::new(WrongClusterKeyLimit::new(Arc::clone(&store))),
            self.client_ip_resolver,
        ));
        self.push_relay_rate_limits =
            PushRelayRateLimits::with_rate_limit_store_and_prefix(store, push_relay_key_prefix);
        self
    }

    /// Wires `request_sessions` to an [`ou_base_api::AuthResolver`] so admin email and other
    /// user-authenticated routes verify real signed-in users and master admins.
    pub fn with_auth_resolver(mut self, resolver: Arc<dyn AuthResolver>) -> Self {
        self.request_sessions = Some(Arc::new(AuthResolverSessions::new(resolver)));
        self
    }
}

fn json_error(status: StatusCode, message: impl Into<String>) -> Response {
    (status, Json(json!({ "error": message.into() }))).into_response()
}

fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

fn constant_time_str_eq(a: &str, b: &str) -> bool {
    a.as_bytes().ct_eq(b.as_bytes()).into()
}

fn parse_form_params(body: &[u8]) -> BTreeMap<String, Vec<String>> {
    let mut map: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (k, v) in url::form_urlencoded::parse(body) {
        map.entry(k.into_owned()).or_default().push(v.into_owned());
    }
    map
}

/// The first value of a forwarded header: a chain of proxies lists one per hop
/// (`https, http`), the first being what the caller used.
fn first_forwarded_value<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    header_str(headers, name)
        .and_then(|value| value.split(',').next())
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

/// The public URLs Twilio may have signed a webhook request at, as Node's
/// `getTwilioWebhookUrls` (`Common/Server/Utils/TwilioWebhookSignature.ts`) builds
/// them: the request's own path and query, behind the ingress's `/api/notification`
/// to `/notification` rewrite, at the scheme and host the request names and at the
/// configured public base URL, each once. Twilio signs the exact URL it called, so
/// the path is never taken from anything but the request itself.
fn twilio_webhook_urls(public_base_url: &str, headers: &HeaderMap, uri: &Uri) -> Vec<String> {
    let path = rewrite_twilio_public_path(uri.path_and_query().map_or("/", PathAndQuery::as_str));
    let mut urls = Vec::with_capacity(2);
    let host = first_forwarded_value(headers, "x-forwarded-host")
        .or_else(|| first_forwarded_value(headers, header::HOST.as_str()));
    if let Some(host) = host {
        let scheme = first_forwarded_value(headers, "x-forwarded-proto")
            .or(uri.scheme_str())
            .unwrap_or("http");
        urls.push(format!("{scheme}://{host}{path}"));
    }
    let configured = format!("{}{path}", public_base_url.trim_end_matches('/'));
    if !urls.contains(&configured) {
        urls.push(configured);
    }
    urls
}

/// Build the complete notification Axum router mounted at BOTH `/*` and `/api/notification/*`,
/// plus workspace endpoints `/api/slack/*`, `/api/microsoft-bot/*`, and `/api/microsoft-teams/*`.
pub fn notification_router(state: Arc<NotificationRouterState>) -> Router {
    let core = core_notification_routes(&state);
    Router::new()
        .merge(core.clone())
        .nest("/api/notification", core)
        .merge(workspace_routes(&state))
        .merge(admin_email_routes())
        .with_state(state)
}

/// The notification routes a server mounts (#13848): those of [`notification_router`]
/// that answer as Node's notification routes do and keep nothing in memory that Node
/// keeps in its tables - `/email/send`, the master admin's broadcast emails and the
/// push relay. The rest join it as each is ported. Node's core routes are served at
/// the root and under `/api/notification`, as Node mounts them.
pub fn server_notification_router(state: Arc<NotificationRouterState>) -> Router {
    let core = server_core_routes(&state);
    Router::new()
        .merge(core.clone())
        .nest("/api/notification", core)
        .merge(admin_email_routes())
        .with_state(state)
}

/// The master admin's email routes, where Node's AdminAPI serves them.
fn admin_email_routes() -> Router<Arc<NotificationRouterState>> {
    Router::new()
        .route(
            "/api/admin/email/send-test",
            post(admin_email::handle_send_test),
        )
        .route(
            "/api/admin/email/send-to-all-users",
            post(admin_email::handle_send_to_all_users),
        )
}

/// The core routes a server mounts (see [`server_notification_router`]).
fn server_core_routes(
    state: &Arc<NotificationRouterState>,
) -> Router<Arc<NotificationRouterState>> {
    let open = Router::new()
        // Behind MasterAdminAuthorization, as Node mounts BroadcastEmailAPI.
        .route(
            "/broadcast-email/send-test",
            post(admin_email::handle_send_test),
        )
        .route(
            "/broadcast-email/send-to-all-users",
            post(admin_email::handle_send_to_all_users),
        )
        // Open by design, as Node's PushRelayAPI is.
        .nest_service("/push-relay", push_relay_routes(Arc::clone(state)));
    let internal = Router::new()
        .route("/email/send", post(handle_email_send))
        .route_layer(axum::middleware::from_fn_with_state(
            Arc::clone(state),
            require_cluster_key,
        ));
    open.merge(internal)
}

fn core_notification_routes(
    state: &Arc<NotificationRouterState>,
) -> Router<Arc<NotificationRouterState>> {
    // Signed by the provider that calls them.
    let open = Router::new()
        .route("/email/events/{provider}", post(handle_email_events))
        .route(
            "/sms/status-callback/{token}",
            post(handle_twilio_status_callback),
        )
        .route(
            "/call/status-callback/{token}",
            post(handle_twilio_status_callback),
        )
        .route("/call/gather-input", post(handle_call_gather_input))
        .route(
            "/call-and-sms-gateway/status-callback/{token}",
            post(handle_gateway_status_callback),
        )
        .route("/incoming-call/webhook", post(handle_incoming_call_webhook))
        .route("/telegram/webhook", post(handle_telegram_webhook))
        .route(
            "/whatsapp/webhook",
            get(handle_whatsapp_webhook_verify).post(handle_whatsapp_webhook_event),
        );
    // Each of these sends with this server's credentials, or buys and releases its
    // phone numbers: only OneUptime's own services may ask, with the cluster-key header.
    let internal = Router::new()
        .route("/smtp-config/test", post(handle_smtp_config_test))
        .route("/sms/send", post(handle_sms_send))
        .route("/call/make-call", post(handle_call_make))
        .route("/call/twiml", post(handle_call_twiml))
        .route(
            "/call-and-sms-gateway/send",
            post(handle_call_and_sms_gateway_send),
        )
        .route(
            "/call-and-sms-gateway/test",
            post(handle_call_and_sms_gateway_test),
        )
        .route("/phone-number/search", post(handle_phone_number_search))
        .route("/phone-number/purchase", post(handle_phone_number_purchase))
        .route("/phone-number/release", post(handle_phone_number_release))
        .route("/telegram/send", post(handle_telegram_send))
        .route("/whatsapp/send", post(handle_whatsapp_send))
        .route("/webhook/send", post(handle_outgoing_webhook_send))
        .route("/server-test/send", post(handle_server_test_send))
        .route_layer(axum::middleware::from_fn_with_state(
            Arc::clone(state),
            require_cluster_key,
        ));
    server_core_routes(state).merge(open).merge(internal)
}

/// Node's `ClusterKeyAuthorization.isAuthorizedServiceMiddleware`: the request names
/// this installation's cluster key in the cluster-key header, or is refused before its
/// route reads it.
async fn require_cluster_key(
    State(state): State<Arc<NotificationRouterState>>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    Arc::clone(&state.cluster_key)
        .authorize_request(request, next)
        .await
}

fn workspace_routes(state: &Arc<NotificationRouterState>) -> Router<Arc<NotificationRouterState>> {
    let open = Router::new()
        .route("/api/slack/events", post(handle_slack_events))
        .route("/api/slack/actions", post(handle_slack_actions))
        .route(
            "/api/microsoft-bot/messages",
            post(handle_microsoft_bot_messages),
        );
    let internal = Router::new()
        .route("/api/slack/send", post(handle_slack_send))
        .route("/api/microsoft-teams/send", post(handle_teams_send))
        .route("/api/microsoft-teams/webhook", post(handle_teams_webhook))
        .route_layer(axum::middleware::from_fn_with_state(
            Arc::clone(state),
            require_cluster_key,
        ));
    open.merge(internal)
}

/// A provider that failed to take a message, as Node answers an `Error` it does not
/// explain (`next(err)`): `500` and the request's reference, the provider's own words
/// kept to the log.
fn provider_failure(headers: &HeaderMap, error: &dyn std::fmt::Display) -> Response {
    tracing::error!("Notification provider failed: {error}");
    answers::unexplained_answer(&answers::request_id(headers))
}

// ============================================================================
// Email Handlers
// ============================================================================

#[derive(Debug, Deserialize)]
struct SendEmailRequest {
    to: String,
    from_email: String,
    from_name: Option<String>,
    subject: String,
    html: Option<String>,
}

/// `POST /email/send` (`Notification/API/Mail.ts`): sends the email the body asks
/// for, answering `{}` once it went, or the exception that stopped it, as
/// `expressErrorHandler` answers one.
async fn handle_email_send(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let request_id = answers::request_id(&headers);
    let body = match answers::express_body(&headers, &raw, &request_id) {
        Ok(body) => body,
        Err(answer) => return answer,
    };
    let sent = match &state.mail_service {
        Some(service) => send_mail_of_request_body(service, &body).await,
        None => Err(EmailSendError::Failed(
            "The mail service is not set up.".to_string(),
        )),
    };
    match sent {
        Ok(()) => (StatusCode::OK, Json(json!({}))).into_response(),
        Err(error) => match error.exception_code() {
            Some(code) => answers::exception_answer(code, &error.to_string(), &request_id),
            None => {
                tracing::error!("An email was not sent: {error}");
                answers::unexplained_answer(&request_id)
            }
        },
    }
}

async fn handle_smtp_config_test(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    Json(req): Json<SendEmailRequest>,
) -> Response {
    let transport = state
        .smtp_test_transport
        .as_ref()
        .or(state.mail_transport.as_ref());
    let Some(transport) = transport else {
        return json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "smtp transport not configured",
        );
    };
    let msg = EmailMessage {
        to: req.to,
        cc: Vec::new(),
        from_email: req.from_email,
        from_name: req.from_name,
        reply_to: None,
        subject: req.subject,
        html: req
            .html
            .unwrap_or_else(|| "<p>OneUptime SMTP test</p>".to_owned()),
        text: None,
        inline_images: Vec::new(),
        attachments: Vec::new(),
        headers: BTreeMap::new(),
        idempotency_key: None,
    };
    match send_even_without_images(transport.as_ref(), &msg, &[]).await {
        Ok(res) => (StatusCode::OK, Json(json!({ "ok": true, "result": res }))).into_response(),
        Err(e) => provider_failure(&headers, &e),
    }
}

/// A secret saved to check a mail service's events with: `None` when unset or empty
/// (Node's `EmailEventIntake.isSetUp` reads both as "not set up").
fn saved_secret(secret: &Option<String>) -> Option<&str> {
    secret.as_deref().filter(|value| !value.is_empty())
}

/// `POST /email/events/{provider}`, answered as Node's `API/EmailEvents.ts` and
/// `Services/EmailEvents/EmailEventIntake.ts` answer it: `404` for a provider whose
/// events the server does not read, `403` while nothing is saved to check its events
/// with, `401` for a post not signed with what is saved, `200` once verified.
async fn handle_email_events(
    State(state): State<Arc<NotificationRouterState>>,
    Path(provider): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let secrets = &state.email_event_secrets;
    let not_set_up = || {
        json_error(
            StatusCode::FORBIDDEN,
            "nothing is saved to check this mail service's events with",
        )
    };
    let verification = match provider.as_str() {
        "sendgrid" => {
            let Some(key) = saved_secret(&secrets.sendgrid_verification_key) else {
                return not_set_up();
            };
            let sig = header_str(&headers, "x-twilio-email-event-webhook-signature");
            let ts = header_str(&headers, "x-twilio-email-event-webhook-timestamp");
            verify_sendgrid_event(key, sig, ts, &String::from_utf8_lossy(&body))
        }
        "mailgun" => {
            let Some(key) = saved_secret(&secrets.mailgun_signing_key) else {
                return not_set_up();
            };
            let Ok(parsed) = serde_json::from_slice::<Value>(&body) else {
                return json_error(StatusCode::BAD_REQUEST, "invalid json");
            };
            verify_mailgun_event(key, &parsed)
        }
        "postmark" => {
            let (Some(user), Some(pass)) = (
                saved_secret(&secrets.postmark_basic_username),
                saved_secret(&secrets.postmark_basic_password),
            ) else {
                return not_set_up();
            };
            verify_postmark_event(user, pass, header_str(&headers, "authorization"))
        }
        "resend" => {
            let Some(secret) = saved_secret(&secrets.resend_webhook_secret) else {
                return not_set_up();
            };
            let id = header_str(&headers, "svix-id").unwrap_or("");
            let ts = header_str(&headers, "svix-timestamp").unwrap_or("");
            let sig = header_str(&headers, "svix-signature").unwrap_or("");
            verify_resend_event(secret, id, ts, sig, &body, Utc::now().timestamp())
        }
        "amazon-ses" => {
            if secrets.sns_allowed_topic_arns.is_empty() {
                return not_set_up();
            }
            let Some(message) = serde_json::from_slice::<Value>(&body)
                .ok()
                .filter(Value::is_object)
            else {
                return json_error(
                    StatusCode::UNAUTHORIZED,
                    "the message is not signed the way Amazon SNS signs one",
                );
            };
            verify_amazon_sns_event(&message, &secrets.sns_allowed_topic_arns, |cert_url| {
                secrets
                    .sns_cert_pem_by_url
                    .get(cert_url)
                    .cloned()
                    .ok_or_else(|| "certificate not cached".to_owned())
            })
        }
        _ => return json_error(StatusCode::NOT_FOUND, "unknown email event provider"),
    };

    if verification.verified {
        (
            StatusCode::OK,
            Json(json!({ "accepted": true, "provider": provider })),
        )
            .into_response()
    } else {
        // Every refusal carries its reason (`EmailEventVerification::refused`).
        json_error(
            StatusCode::UNAUTHORIZED,
            verification.message.unwrap_or_default(),
        )
    }
}

// ============================================================================
// Voice, SMS, Gateway, Incoming Call, Phone Number Handlers
// ============================================================================

#[derive(Debug, Deserialize)]
struct SendSmsRequest {
    to: String,
    body: String,
    status_callback_url: Option<String>,
}

async fn handle_sms_send(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    Json(req): Json<SendSmsRequest>,
) -> Response {
    let Some(twilio) = &state.twilio_client else {
        return json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "twilio client not configured",
        );
    };
    match twilio
        .send_sms(&req.to, &req.body, req.status_callback_url.as_deref())
        .await
    {
        Ok(sid) => (StatusCode::OK, Json(json!({ "sid": sid }))).into_response(),
        Err(e) => provider_failure(&headers, &e),
    }
}

#[derive(Debug, Deserialize)]
struct MakeCallRequest {
    to: String,
    steps: Vec<TwimlStep>,
    language: Option<String>,
    voice: Option<String>,
    status_callback_url: Option<String>,
    /// Where Twilio posts whether a machine answered; no detection without it.
    voicemail_callback_url: Option<String>,
}

async fn handle_call_make(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    Json(req): Json<MakeCallRequest>,
) -> Response {
    let Some(twilio) = &state.twilio_client else {
        return json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "twilio client not configured",
        );
    };
    match twilio
        .make_call(
            &req.to,
            &req.steps,
            req.language.as_deref().unwrap_or("en"),
            req.voice.as_deref(),
            req.status_callback_url.as_deref(),
            req.voicemail_callback_url.as_deref(),
        )
        .await
    {
        Ok(sid) => (StatusCode::OK, Json(json!({ "sid": sid }))).into_response(),
        Err(e) => provider_failure(&headers, &e),
    }
}

#[derive(Debug, Deserialize)]
struct BuildTwimlRequest {
    steps: Vec<TwimlStep>,
    language: Option<String>,
    voice: Option<String>,
}

async fn handle_call_twiml(Json(req): Json<BuildTwimlRequest>) -> Response {
    let xml = build_twiml_for_call(
        &req.steps,
        req.language.as_deref().unwrap_or("en"),
        req.voice.as_deref(),
    );
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/xml; charset=utf-8")],
        xml,
    )
        .into_response()
}

#[derive(Debug, Deserialize)]
struct GatherInputRequest {
    token: String,
    timeline_id: String,
    action: String,
    digits: Option<String>,
}

async fn handle_call_gather_input(
    State(state): State<Arc<NotificationRouterState>>,
    Json(req): Json<GatherInputRequest>,
) -> Response {
    let now = Utc::now().timestamp();
    if !verify_keypad_token(
        &state.keypad_signing_secret,
        &req.timeline_id,
        &req.action,
        &req.token,
        now,
    ) {
        return json_error(StatusCode::UNAUTHORIZED, "invalid or expired keypad token");
    }
    let reply_text = match req.digits.as_deref() {
        Some("1") => "Incident acknowledged. Thank you.",
        Some("2") => "Escalating to next responder.",
        _ => "Input recorded.",
    };
    let xml = build_twiml_for_call(
        &[
            TwimlStep::Say {
                message: reply_text.to_owned(),
            },
            TwimlStep::Hangup,
        ],
        "en",
        None,
    );
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/xml; charset=utf-8")],
        xml,
    )
        .into_response()
}

/// A Twilio delivery-status callback, held to both locks Node's `API/SMS.ts` and
/// `API/Call.ts` status callbacks hold it to: the URL token and Twilio's signature of
/// the URL it called. A request failing either is refused with `403`.
async fn handle_twilio_status_callback(
    State(state): State<Arc<NotificationRouterState>>,
    Path(token): Path<String>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(expected_token) = state.twilio_callback_token.as_deref() else {
        return json_error(StatusCode::FORBIDDEN, "callback token not configured");
    };
    let Some(auth_token) = state.twilio_webhook_auth_token.as_deref() else {
        return json_error(StatusCode::FORBIDDEN, "twilio auth token not configured");
    };
    let sig = header_str(&headers, "x-twilio-signature").unwrap_or("");
    let urls = twilio_webhook_urls(&state.twilio_public_base_url, &headers, &uri);
    let params = parse_form_params(&body);
    if !verify_twilio_webhook_signature(
        auth_token,
        sig,
        &urls,
        &params,
        Some(expected_token),
        Some(&token),
    ) {
        return json_error(StatusCode::FORBIDDEN, "invalid twilio signature");
    }
    (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
}

/// An incoming call, answered only when Twilio signed it (Node's `API/IncomingCall.ts`,
/// `TwilioCallProvider.validateWebhookSignature`): no auth token to check the signature
/// with refuses the call rather than skipping the check.
async fn handle_incoming_call_webhook(
    State(state): State<Arc<NotificationRouterState>>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(auth_token) = state.twilio_webhook_auth_token.as_deref() else {
        return json_error(StatusCode::FORBIDDEN, "twilio auth token not configured");
    };
    let sig = header_str(&headers, "x-twilio-signature").unwrap_or("");
    let urls = twilio_webhook_urls(&state.twilio_public_base_url, &headers, &uri);
    let params = parse_form_params(&body);
    if !verify_twilio_webhook_signature(auth_token, sig, &urls, &params, None, None) {
        return json_error(StatusCode::FORBIDDEN, "invalid twilio signature");
    }
    let keypad_tok = sign_keypad_token(
        &state.keypad_signing_secret,
        "incoming-call",
        "ack",
        Utc::now().timestamp() + 300,
    );
    let xml = build_twiml_for_call(
        &[
            TwimlStep::Gather {
                action_url: format!("/call/gather-input?token={keypad_tok}"),
                num_digits: 1,
                timeout_seconds: 5,
                intro_message: "Welcome to OneUptime. Press 1 to acknowledge.".to_owned(),
                no_input_message: Some("No input received. Goodbye.".to_owned()),
            },
            TwimlStep::Hangup,
        ],
        "en",
        None,
    );
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/xml; charset=utf-8")],
        xml,
    )
        .into_response()
}

#[derive(Debug, Deserialize)]
struct GatewaySendRequest {
    event: CallAndSmsGatewayEvent,
    id: String,
    to: Option<String>,
    message: String,
    #[serde(default)]
    is_sensitive: bool,
    project: Option<(String, String)>,
    actions: Option<GatewayActionLinks>,
    in_language: Option<GatewayInLanguage>,
    status_callback_url: Option<String>,
}

async fn handle_call_and_sms_gateway_send(
    State(state): State<Arc<NotificationRouterState>>,
    Json(req): Json<GatewaySendRequest>,
) -> Response {
    let Some(client) = &state.gateway_client else {
        return json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "call and sms gateway not configured",
        );
    };
    let input = GatewayPayloadInput {
        event: req.event,
        id: req.id,
        sent_at: Utc::now(),
        to: req.to,
        message: req.message,
        is_sensitive: req.is_sensitive,
        project: req.project,
        actions: req.actions,
        in_language: req.in_language,
        status_callback_url: req.status_callback_url,
    };
    let payload = build_call_and_sms_gateway_payload(&input);
    let outcome = client.send(req.event, &payload).await;
    if outcome.delivered {
        (StatusCode::OK, Json(outcome)).into_response()
    } else {
        (StatusCode::BAD_GATEWAY, Json(outcome)).into_response()
    }
}

async fn handle_call_and_sms_gateway_test(
    State(state): State<Arc<NotificationRouterState>>,
    Json(mut req): Json<GatewaySendRequest>,
) -> Response {
    req.event = CallAndSmsGatewayEvent::Test;
    handle_call_and_sms_gateway_send(State(state), Json(req)).await
}

/// A Call & SMS Gateway status callback, held to the URL token and the gateway's
/// `X-OneUptime-Signature`; Node's `API/CallAndSmsGateway.ts` refuses a request
/// failing either with `403`.
async fn handle_gateway_status_callback(
    State(state): State<Arc<NotificationRouterState>>,
    Path(token): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(expected_token) = state.gateway_callback_token.as_deref() else {
        return json_error(
            StatusCode::FORBIDDEN,
            "gateway callback token not configured",
        );
    };
    let Some(client) = &state.gateway_client else {
        return json_error(StatusCode::FORBIDDEN, "call and sms gateway not configured");
    };
    let sig = header_str(&headers, "x-oneuptime-signature").unwrap_or("");
    if !verify_gateway_status_callback(&client.secret, sig, &body, expected_token, &token) {
        return json_error(StatusCode::FORBIDDEN, "invalid gateway callback");
    }
    (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
}

#[derive(Debug, Deserialize)]
struct PhoneSearchRequest {
    country_code: String,
    area_code: Option<String>,
}

async fn handle_phone_number_search(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    Json(req): Json<PhoneSearchRequest>,
) -> Response {
    let Some(twilio) = &state.twilio_client else {
        return json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "twilio client not configured",
        );
    };
    match twilio
        .search_available_numbers(&req.country_code, req.area_code.as_deref())
        .await
    {
        Ok(list) => (StatusCode::OK, Json(list)).into_response(),
        Err(e) => provider_failure(&headers, &e),
    }
}

#[derive(Debug, Deserialize)]
struct PhonePurchaseRequest {
    phone_number: String,
    voice_url: Option<String>,
}

async fn handle_phone_number_purchase(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    Json(req): Json<PhonePurchaseRequest>,
) -> Response {
    let Some(twilio) = &state.twilio_client else {
        return json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "twilio client not configured",
        );
    };
    match twilio
        .purchase_number(&req.phone_number, req.voice_url.as_deref())
        .await
    {
        Ok(purchased) => (StatusCode::OK, Json(purchased)).into_response(),
        Err(e) => provider_failure(&headers, &e),
    }
}

#[derive(Debug, Deserialize)]
struct PhoneReleaseRequest {
    incoming_number_sid: String,
}

async fn handle_phone_number_release(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    Json(req): Json<PhoneReleaseRequest>,
) -> Response {
    let Some(twilio) = &state.twilio_client else {
        return json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "twilio client not configured",
        );
    };
    match twilio.release_number(&req.incoming_number_sid).await {
        Ok(released) => (StatusCode::OK, Json(json!({ "released": released }))).into_response(),
        Err(e) => provider_failure(&headers, &e),
    }
}

// ============================================================================
// Telegram, WhatsApp, Outgoing Webhook, Expo Push Relay, Server Test Handlers
// ============================================================================

#[derive(Debug, Deserialize)]
struct TelegramSendRequest {
    bot_token: String,
    chat_id: String,
    text: String,
    parse_mode: Option<String>,
    #[serde(default)]
    disable_web_page_preview: Option<bool>,
}

async fn handle_telegram_send(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    Json(req): Json<TelegramSendRequest>,
) -> Response {
    let Some(client) = &state.telegram_client else {
        return json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "telegram client not configured",
        );
    };
    match client
        .send(
            &req.bot_token,
            &TelegramMessage {
                to: req.chat_id,
                body: req.text,
                parse_mode: req.parse_mode,
                disable_web_page_preview: req.disable_web_page_preview,
            },
        )
        .await
    {
        Ok(msg_id) => (StatusCode::OK, Json(json!({ "message_id": msg_id }))).into_response(),
        Err(e) => provider_failure(&headers, &e),
    }
}

/// Telegram's webhook, as Node's `API/Telegram.ts` serves it: a missing or weak
/// configured secret disables the webhook (`503`) instead of turning authentication
/// off, and an update not carrying the exact secret is refused (`403`) before its
/// body is read.
async fn handle_telegram_webhook(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(expected) = state
        .telegram_webhook_secret
        .as_deref()
        .map(str::trim)
        .filter(|secret| is_valid_telegram_secret_token(secret))
    else {
        return json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "telegram webhook secret not configured",
        );
    };
    let got = header_str(&headers, "x-telegram-bot-api-secret-token").unwrap_or("");
    if !constant_time_str_eq(got, expected) {
        return json_error(StatusCode::FORBIDDEN, "invalid telegram secret token");
    }
    let Ok(update) = serde_json::from_slice::<Value>(&body) else {
        return json_error(StatusCode::BAD_REQUEST, "invalid json");
    };
    let update_id = update.get("update_id").and_then(Value::as_i64);
    (
        StatusCode::OK,
        Json(json!({ "ok": true, "update_id": update_id })),
    )
        .into_response()
}

#[derive(Debug, Deserialize)]
struct WhatsAppSendRequest {
    phone_number_id: String,
    access_token: String,
    to: String,
    template_name: String,
    language_code: String,
    template_text: String,
    ordered_param_names: Vec<String>,
    variables: HashMap<String, String>,
    #[serde(default)]
    project_id: Option<Uuid>,
    #[serde(default)]
    whats_app_log_id: Option<Uuid>,
}

async fn handle_whatsapp_send(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    Json(req): Json<WhatsAppSendRequest>,
) -> Response {
    let Some(client) = &state.whatsapp_client else {
        return json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "whatsapp client not configured",
        );
    };
    // On its way until Meta answers and the message's id is written: a status Meta
    // sends before then is asked for again. Finished after the id is in.
    let on_its_way = state.whatsapp_sends.start().await;
    let sent = client
        .send_template_message(
            &req.access_token,
            &req.phone_number_id,
            &req.to,
            &req.template_name,
            &req.language_code,
            &req.template_text,
            &req.ordered_param_names,
            &req.variables,
        )
        .await;
    if let Ok(id) = &sent {
        let record = WhatsAppSentRecord {
            message_id: id,
            status: WhatsAppDeliveryStatus::Sent,
            whats_app_log_id: req.whats_app_log_id,
            project_id: req.project_id,
            to_number: Some(req.to.as_str()),
            from_number: Some(req.phone_number_id.as_str()),
            message_text: Some(req.template_text.as_str()),
        };
        if let Err(error) = state.whatsapp_statuses.record_sent(&record).await {
            tracing::error!(message_id = %id, %error, "Failed to persist sent WhatsApp status");
        }
    }
    state.whatsapp_sends.finish(on_its_way).await;
    match sent {
        Ok(id) => (StatusCode::OK, Json(json!({ "message_id": id }))).into_response(),
        Err(e) => provider_failure(&headers, &e),
    }
}

#[derive(Debug, Deserialize)]
struct WhatsAppVerifyQuery {
    #[serde(rename = "hub.mode")]
    mode: Option<String>,
    #[serde(rename = "hub.verify_token")]
    verify_token: Option<String>,
    #[serde(rename = "hub.challenge")]
    challenge: Option<String>,
}

/// Meta's webhook verification, as Node's `API/WhatsApp.ts` (`GET /webhook`) answers
/// it: only a `subscribe` request carrying a challenge is answered (`400` otherwise),
/// echoing the challenge when the verify token matches the configured one (`403`
/// otherwise, and always while none is configured).
async fn handle_whatsapp_webhook_verify(
    State(state): State<Arc<NotificationRouterState>>,
    Query(q): Query<WhatsAppVerifyQuery>,
) -> Response {
    let (Some("subscribe"), Some(challenge)) = (
        q.mode.as_deref(),
        q.challenge.filter(|challenge| !challenge.is_empty()),
    ) else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "not a whatsapp webhook verification request",
        );
    };
    let expected = state.whatsapp_verify_token.as_deref().map_or("", str::trim);
    let provided = q.verify_token.as_deref().map_or("", str::trim);
    if expected.is_empty() || !constant_time_str_eq(provided, expected) {
        return json_error(StatusCode::FORBIDDEN, "whatsapp verification failed");
    }
    (StatusCode::OK, challenge).into_response()
}

/// The statuses of a Meta webhook event: `entry[].changes[].value.statuses[]` of a
/// `whatsapp_business_account` event, where Meta puts them (Node's `API/WhatsApp.ts`).
fn whatsapp_status_items(event: &Value) -> Vec<&Value> {
    if event.get("object").and_then(Value::as_str) != Some("whatsapp_business_account") {
        return Vec::new();
    }
    event
        .get("entry")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.get("changes").and_then(Value::as_array))
        .flatten()
        .filter_map(|change| change.pointer("/value/statuses").and_then(Value::as_array))
        .flatten()
        .collect()
}

/// A status's `timestamp` in seconds, as Node's `Number()` reads it, or `None` where
/// that is no finite number. Meta sends a string of Unix seconds. `true` and `false`
/// would be 1 and 0, in 1970 and so never recent, as no time at all is; an array is
/// read as its one item.
fn whatsapp_status_seconds(timestamp: &Value) -> Option<f64> {
    match timestamp {
        Value::String(text) => js_number(text),
        Value::Number(number) => number.as_f64(),
        Value::Array(items) => match items.as_slice() {
            [item] => whatsapp_status_seconds(item),
            _ => None,
        },
        Value::Bool(_) | Value::Null | Value::Object(_) => None,
    }
    .filter(|seconds| seconds.is_finite())
}

/// How long before `now_ms` Meta says a status happened, in seconds rounded up, so that
/// it is at most `WHATSAPP_UNKNOWN_ID_HARD_WINDOW_SECS` exactly when Node's
/// `isRecentStatus` (`API/WhatsApp.ts`) finds `timestamp * 1000 >= now - 10m` in
/// milliseconds. A status without a timestamp that is a number is never recent.
fn whatsapp_status_age_secs(item: &Value, now_ms: i64) -> Option<i64> {
    let seconds = whatsapp_status_seconds(item.get("timestamp")?)?;
    Some(((now_ms as f64 - seconds * 1_000.0) / 1_000.0).ceil() as i64)
}

/// Meta's delivery statuses, authenticated as Node's `WhatsAppAuthorization` does it
/// (the signature is the only authentication, so an unset app secret refuses every
/// event, with `400` as every refusal there). Every status is applied before the
/// answer, and `503` asks Meta to send the event again when a recent status names a
/// message not known yet while a message is on its way to Meta
/// ([`whatsapp_unknown_id_http_status`]).
async fn handle_whatsapp_webhook_event(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(secret) = state
        .whatsapp_app_secret
        .as_deref()
        .map(str::trim)
        .filter(|secret| !secret.is_empty())
    else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "whatsapp app secret not configured",
        );
    };
    let sig = header_str(&headers, "x-hub-signature-256").unwrap_or("");
    if !verify_whatsapp_signature(secret, &body, sig) {
        return json_error(StatusCode::BAD_REQUEST, "invalid whatsapp signature");
    }
    let Ok(event) = serde_json::from_slice::<Value>(&body) else {
        return json_error(StatusCode::BAD_REQUEST, "invalid json");
    };
    let now_ms = Utc::now().timestamp_millis();
    let mut updated = 0usize;
    let mut send_again = false;
    // Read before the statuses are: a send that ends writes its message's id before it
    // stops being on its way, so a status finds one or the other.
    let mut sending = state.whatsapp_sends.at(now_ms).await;
    if matches!(sending, WhatsAppSending::NoneOnItsWay) {
        match state.whatsapp_statuses.has_send_on_its_way().await {
            Ok(true) => sending = WhatsAppSending::OnItsWay,
            Ok(false) => {}
            Err(error) => {
                tracing::warn!(%error, "Failed to check in-flight WhatsApp sends in store");
            }
        }
    }
    for item in whatsapp_status_items(&event) {
        let (Some(msg_id), Some(next)) = (
            item.get("id").and_then(Value::as_str),
            item.get("status")
                .and_then(|raw| WhatsAppDeliveryStatus::deserialize(raw).ok()),
        ) else {
            continue;
        };
        let status_message = build_whatsapp_status_message(item);
        match state
            .whatsapp_statuses
            .transition_status(msg_id, next, status_message.as_deref())
            .await
        {
            Ok(WhatsAppStatusTransition::Updated) => {
                updated += 1;
            }
            Ok(WhatsAppStatusTransition::Stale) => {}
            Ok(WhatsAppStatusTransition::NotFound) => {
                send_again |= whatsapp_status_age_secs(item, now_ms).is_some_and(|age| {
                    whatsapp_unknown_id_http_status(age, sending) == StatusCode::SERVICE_UNAVAILABLE
                });
            }
            Err(error) => {
                tracing::error!(message_id = %msg_id, %error, "Failed to transition WhatsApp status");
                send_again = true;
            }
        }
    }
    if send_again {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "retry": true, "updated": updated })),
        )
            .into_response();
    }
    (
        StatusCode::OK,
        Json(json!({ "ok": true, "updated": updated })),
    )
        .into_response()
}

#[derive(Deserialize)]
struct OutgoingWebhookRequest {
    url: String,
    resolved_ips: Option<Vec<IpAddr>>,
    secret: Option<String>,
    event_type: Option<String>,
    payload: Value,
}

impl std::fmt::Debug for OutgoingWebhookRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OutgoingWebhookRequest")
            .field("url", &self.url)
            .field("resolved_ips", &self.resolved_ips)
            .field("secret", &self.secret.as_ref().map(|_| "[REDACTED]"))
            .field("event_type", &self.event_type)
            .field("payload", &self.payload)
            .finish()
    }
}

async fn handle_outgoing_webhook_send(
    State(state): State<Arc<NotificationRouterState>>,
    Json(req): Json<OutgoingWebhookRequest>,
) -> Response {
    let ips = req.resolved_ips.unwrap_or_default();
    match send_signed_webhook(
        &state.webhook_ssrf_policy,
        &req.url,
        ips,
        req.secret.as_deref(),
        req.event_type.as_deref(),
        &req.payload,
        state.webhook_retry_delays,
    )
    .await
    {
        Ok(delivery) => (StatusCode::OK, Json(delivery)).into_response(),
        Err(e) => json_error(StatusCode::BAD_REQUEST, e.to_string()),
    }
}

#[derive(Debug, Deserialize)]
struct ServerTestSendRequest {
    channel: String,
    to: String,
    from: Option<String>,
    message: Option<String>,
}

async fn handle_server_test_send(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    Json(req): Json<ServerTestSendRequest>,
) -> Response {
    let msg_text = req
        .message
        .unwrap_or_else(|| "OneUptime server test notification".to_owned());
    match req.channel.to_ascii_lowercase().as_str() {
        "email" => {
            let Some(transport) = &state.mail_transport else {
                return json_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "mail transport not configured",
                );
            };
            let msg = EmailMessage {
                to: req.to,
                cc: Vec::new(),
                from_email: req
                    .from
                    .unwrap_or_else(|| "noreply@oneuptime.local".to_owned()),
                from_name: Some("OneUptime".to_owned()),
                reply_to: None,
                subject: "OneUptime Test Email".to_owned(),
                html: format!(
                    "<p>{}</p>",
                    ou_markdown::escape::safe_html_escape(&msg_text)
                ),
                text: None,
                inline_images: Vec::new(),
                attachments: Vec::new(),
                headers: BTreeMap::new(),
                idempotency_key: None,
            };
            match send_even_without_images(transport.as_ref(), &msg, &[]).await {
                Ok(res) => {
                    (StatusCode::OK, Json(json!({ "ok": true, "result": res }))).into_response()
                }
                Err(e) => provider_failure(&headers, &e),
            }
        }
        "sms" => {
            let Some(twilio) = &state.twilio_client else {
                return json_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "twilio client not configured",
                );
            };
            match twilio.send_sms(&req.to, &msg_text, None).await {
                Ok(sid) => {
                    (StatusCode::OK, Json(json!({ "ok": true, "sid": sid }))).into_response()
                }
                Err(e) => provider_failure(&headers, &e),
            }
        }
        _ => json_error(StatusCode::BAD_REQUEST, "unsupported test send channel"),
    }
}

// ============================================================================
// Workspace Handlers: Slack & Microsoft Teams / Bot Framework
// ============================================================================

/// Why a request to a Slack webhook is refused, as Node's `SlackAuthorization`
/// refuses one (`400`): while no signing secret is set every request is, signed or
/// not, and otherwise one whose signature or timestamp does not verify.
fn slack_request_refusal(
    state: &NotificationRouterState,
    headers: &HeaderMap,
    body: &[u8],
) -> Option<Response> {
    let Some(secret) = state
        .slack_signing_secret
        .as_deref()
        .filter(|secret| !secret.is_empty())
    else {
        return Some(json_error(
            StatusCode::BAD_REQUEST,
            "slack signing secret not configured",
        ));
    };
    let ts = header_str(headers, "x-slack-request-timestamp").unwrap_or("");
    let sig = header_str(headers, "x-slack-signature").unwrap_or("");
    if verify_slack_signature(secret, body, ts, sig, Utc::now().timestamp(), 300) {
        None
    } else {
        Some(json_error(
            StatusCode::BAD_REQUEST,
            "invalid slack signature",
        ))
    }
}

async fn handle_slack_events(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Some(refusal) = slack_request_refusal(&state, &headers, &body) {
        return refusal;
    }
    let parsed: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => return json_error(StatusCode::BAD_REQUEST, "invalid json"),
    };
    if parsed.get("type").and_then(Value::as_str) == Some("url_verification") {
        let challenge = parsed
            .get("challenge")
            .and_then(Value::as_str)
            .unwrap_or("");
        return (StatusCode::OK, Json(json!({ "challenge": challenge }))).into_response();
    }
    (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
}

async fn handle_slack_actions(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Some(refusal) = slack_request_refusal(&state, &headers, &body) {
        return refusal;
    }
    (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
}

#[derive(Debug, Deserialize)]
struct SlackSendRequest {
    auth_token: String,
    channel: String,
    title: String,
    markdown: String,
    thread_ts: Option<String>,
}

async fn handle_slack_send(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    Json(req): Json<SlackSendRequest>,
) -> Response {
    let Some(slack) = &state.slack_client else {
        return json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "slack client not configured",
        );
    };
    let empty_uploads = HashMap::new();
    let built = build_slack_blocks(
        &[
            SlackBlockInput::Header(req.title.clone()),
            SlackBlockInput::Markdown(req.markdown.clone()),
        ],
        &empty_uploads,
        false,
    );
    match slack
        .chat_post_message(
            &req.auth_token,
            &req.channel,
            &req.title,
            &built,
            req.thread_ts.as_deref(),
        )
        .await
    {
        Ok(res) => (StatusCode::OK, Json(res)).into_response(),
        Err(e) => provider_failure(&headers, &e),
    }
}

async fn handle_microsoft_bot_messages(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    Json(activity): Json<Value>,
) -> Response {
    let Some(verifier) = &state.bot_verifier else {
        return json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "bot framework verifier not configured",
        );
    };
    let auth = header_str(&headers, "authorization").unwrap_or("");
    let channel_id = activity
        .get("channelId")
        .and_then(Value::as_str)
        .unwrap_or("");
    match verifier
        .verify_request(auth, channel_id, Utc::now().timestamp())
        .await
    {
        Ok(claims) => (
            StatusCode::OK,
            Json(json!({ "ok": true, "service_url": claims.service_url })),
        )
            .into_response(),
        Err(e) => json_error(StatusCode::UNAUTHORIZED, e.to_string()),
    }
}

#[derive(Debug, Deserialize)]
struct TeamsSendRequest {
    service_url: Option<String>,
    conversation_id: String,
    bot_token: String,
    title: String,
    markdown: String,
    buttons: Option<Vec<TeamsCardButton>>,
}

async fn handle_teams_send(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    Json(req): Json<TeamsSendRequest>,
) -> Response {
    let Some(teams) = &state.teams_client else {
        return json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "teams client not configured",
        );
    };
    let buttons = req.buttons.unwrap_or_default();
    match teams
        .send_proactive_card(
            req.service_url.as_deref(),
            &req.conversation_id,
            &req.bot_token,
            &req.title,
            &req.markdown,
            &buttons,
        )
        .await
    {
        Ok(res) => (StatusCode::OK, Json(res)).into_response(),
        Err(e) => provider_failure(&headers, &e),
    }
}

#[derive(Debug, Deserialize, Serialize)]
struct TeamsWebhookRequest {
    webhook_url: String,
    title: String,
    markdown: String,
}

async fn handle_teams_webhook(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    Json(req): Json<TeamsWebhookRequest>,
) -> Response {
    let Some(teams) = &state.teams_client else {
        return json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "teams client not configured",
        );
    };
    match teams
        .send_incoming_webhook(&req.webhook_url, &req.title, &req.markdown)
        .await
    {
        Ok(()) => (StatusCode::OK, Json(json!({ "ok": true }))).into_response(),
        Err(e) => provider_failure(&headers, &e),
    }
}

#[cfg(test)]
mod debug_redaction_tests {
    use super::*;

    #[test]
    fn outgoing_webhook_request_redacts_secret_in_debug() {
        let req = OutgoingWebhookRequest {
            url: "https://hooks.example/event".into(),
            resolved_ips: None,
            secret: Some("whsec_super_secret_signing_key".into()),
            event_type: Some("incident.created".into()),
            payload: json!({"id": 1}),
        };
        let printed = format!("{req:?}");
        assert!(printed.contains("[REDACTED]"));
        assert!(!printed.contains("whsec_super_secret_signing_key"));
    }
}
