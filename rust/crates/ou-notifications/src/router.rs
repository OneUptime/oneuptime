use crate::email::{
    verify_amazon_sns_event, verify_mailgun_event, verify_postmark_event, verify_resend_event,
    verify_sendgrid_event, MailTransport,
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
    verify_gateway_status_callback, verify_twilio_webhook_signature, AlternativeProviderConfig,
    AlternativeTelephonyDispatcher, CallAndSmsGatewayClient, CallAndSmsGatewayEvent,
    GatewayActionLinks, GatewayInLanguage, GatewayPayloadInput, TelephonyProviderKind,
    TwilioClient, TwimlStep,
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
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use chrono::Utc;
use ou_base_api::AuthResolver;
use ou_cache::CacheBackend;
use ou_db_pg::PgService;
use ou_http_kit::SsrfPolicy;
use ou_security::{
    ClientIpResolver, ClusterKeyAuthorization, InMemoryRateLimitStore, RateLimitStore,
    SlackAuthorization, WrongClusterKeyLimit,
};
use ou_wire::ExceptionCode;
use push_relay::push_relay_routes;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, HashMap};
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;
use subtle::ConstantTimeEq;
use uuid::Uuid;

pub mod admin_email;
pub mod alt_callbacks;
mod answers;
pub mod auth;
pub mod call_keypad;
pub mod incoming_call;
mod push_relay;
pub mod stores;
pub mod user_routes;

pub use admin_email::{
    AuthResolverSessions, PgUserEmails, RequestSession, RequestSessions, UserEmails,
};
pub use alt_callbacks::{
    alt_provider_status_callback_url, is_valid_aws_sns_subscribe_url, map_aws_sms_status,
    map_azure_call_event_status, map_azure_sms_status, map_plivo_call_status, map_plivo_sms_status,
    map_sinch_dice_outcome, map_sinch_sms_status, map_sip_voice_gateway_outcome,
    map_telnyx_call_status, map_telnyx_sms_status, map_vonage_call_status, map_vonage_sms_status,
    parse_custom_provider_config, parse_telephony_provider_kind,
    project_call_sms_config_to_alternative_config, provider_kind_db_name,
    verify_sinch_voice_callback_signature, verify_telnyx_webhook_signature,
    verify_vonage_webhook_jwt, AltProviderCallbackSecrets, SinchVoiceAppSecret, FALLBACK_PLIVO_XML,
};
pub use call_keypad::{
    ask_again_twiml, keypad_answer_text, read_wrong_key_count, say_twiml,
    sign_on_call_keypad_token, verify_on_call_keypad_token, CacheKeypadReplayGuard,
    CallKeypadHandler, CallKeypadPrompt, InMemoryKeypadReplayGuard, KeypadPressRequest,
    KeypadPressResponse, KeypadReplayGuard, PgCallKeypadHandler, StandaloneCallKeypadHandler,
    VerifiedKeypadToken, CALL_NOT_ACKNOWLEDGED_SENTENCE, CALL_WRONG_KEY_ASKS,
    CALL_WRONG_KEY_SENTENCE, KEYPAD_ACKNOWLEDGED_STATUS_MESSAGE, KEYPAD_PASSED_ON_STATUS_MESSAGE,
    KEYPAD_TOKEN_EXPIRES_IN_SECONDS, KEYPAD_TOKEN_PURPOSE,
};
pub use incoming_call::{
    generate_greeting_and_dial_twiml, generate_hangup_twiml, incoming_call_policy_repeats_allowed,
    incoming_call_ring_seconds, IncomingCallEscalationRuleRecord, IncomingCallLogItemPatch,
    IncomingCallLogItemRecord, IncomingCallLogPatch, IncomingCallLogRecord,
    IncomingCallPolicyRecord, IncomingCallResponder, IncomingCallStore, NewIncomingCallLog,
    NewIncomingCallLogItem, PgIncomingCallStore, DEFAULT_INCOMING_CALL_GREETING_MESSAGE,
    DEFAULT_INCOMING_CALL_NO_ANSWER_MESSAGE, DEFAULT_INCOMING_CALL_NO_ONE_AVAILABLE_MESSAGE,
    INCOMING_CALL_NEXT_ENGINEER_MESSAGE, INCOMING_CALL_POLICY_OFF_MESSAGE,
};
pub use push_relay::{
    read_push_relay_server_enabled, PushRelayRateLimits, RelayRateLimiter, RelayRouteRateLimit,
    MAX_EXPO_PUSH_RECEIPT_IDS_PER_REQUEST, PUSH_RELAY_NOT_SERVED_MESSAGE,
    RELAY_RATE_LIMITER_MAX_ENTRIES, RELAY_RATE_LIMIT_PER_ADDRESS,
};
pub use stores::{
    AttachPolicyPhoneNumber, CallLogCallbackRecord, NewCallLog, NewSmsLog, NewWorkspaceLog,
    NotificationDataStore, PgNotificationDataStore, PolicyPhoneNumberRow, PolicyPhoneOwnerRecord,
    PreviewIncidentRecord, PreviewStatusPageRecord, ProjectCallSmsConfigRecord,
    SmsLogCallbackRecord, UserContactRecord, UserPushDeviceRecord, WorkspaceAuthTokenRecord,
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
    /// Node's `MailService`, which `/email/send` and `/smtp-config/test` send with.
    pub mail_service: Option<Arc<MailService>>,
    /// Where a request's session is read, for the master admin's routes.
    pub request_sessions: Option<Arc<dyn admin_email::RequestSessions>>,
    /// Full user/project authentication & RBAC resolver (`ou-base-api`), automatically
    /// populated by [`Self::with_auth_resolver`].
    pub auth_resolver: Option<Arc<dyn AuthResolver>>,
    /// Every user's address, which a broadcast goes to.
    pub user_emails: Option<Arc<dyn admin_email::UserEmails>>,
    pub mail_transport: Option<Arc<dyn MailTransport>>,
    pub smtp_test_transport: Option<Arc<dyn MailTransport>>,
    pub twilio_client: Option<Arc<TwilioClient>>,
    pub twilio_webhook_auth_token: Option<String>,
    pub twilio_callback_token: Option<String>,
    pub twilio_public_base_url: String,
    /// Optional Twilio REST API base URL override for project configs in tests.
    pub twilio_api_base_url_override: Option<String>,
    pub keypad_signing_secret: String,
    /// Pluggable on-call keypad press handler (`#13925`).
    pub keypad_handler: Option<Arc<dyn call_keypad::CallKeypadHandler>>,
    /// Replay guard shared across standalone keypad requests when `keypad_handler` is `None`.
    pub keypad_replay_guard: Arc<dyn call_keypad::KeypadReplayGuard>,
    /// Pluggable incoming-call policy & call-log store (`#13925`).
    pub incoming_call_store: Option<Arc<dyn incoming_call::IncomingCallStore>>,
    /// Pluggable Postgres / in-memory store for telephony logs, project configs, users,
    /// phone numbers, and subscriber previews (`#13923`, `#13924`).
    pub data_store: Option<Arc<dyn stores::NotificationDataStore>>,
    /// Optional AWS account root ARN for `GET /smtp-config/aws-role-setup`.
    pub server_aws_trusted_principal_arn: Option<String>,
    pub gateway_client: Option<Arc<CallAndSmsGatewayClient>>,
    pub gateway_callback_token: Option<String>,
    /// Multi-provider dispatcher for non-Twilio SMS & Voice providers (`#14109`).
    pub alternative_dispatcher: Arc<AlternativeTelephonyDispatcher>,
    /// Server-level webhook verification secrets for non-Twilio provider callbacks (`#14109`).
    pub alt_callback_secrets: alt_callbacks::AltProviderCallbackSecrets,
    pub telegram_client: Option<Arc<TelegramClient>>,
    /// Optional server-level Telegram bot token used when `/telegram/send` omits `bot_token`.
    pub telegram_bot_token: Option<String>,
    pub telegram_webhook_secret: Option<String>,
    pub whatsapp_client: Option<Arc<WhatsAppClient>>,
    /// Optional server-level WhatsApp access token used when `/whatsapp/send` omits `access_token`.
    pub whatsapp_access_token: Option<String>,
    /// Optional server-level WhatsApp phone number ID used when `/whatsapp/send` omits `phone_number_id`.
    pub whatsapp_phone_number_id: Option<String>,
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
    /// Shared replay-prevention store for `SlackAuthorization` (`#13926`). Automatically
    /// wired to the shared store by [`Self::with_shared_rate_limit_store`].
    pub slack_replay_store: Arc<dyn RateLimitStore>,
    /// Server-side Slack bot token fallback used when no per-project `WorkspaceProjectAuthToken`
    /// is loaded from `data_store` (`#13926`: `/api/slack/send` never reads tokens from caller JSON).
    pub slack_bot_token: Option<String>,
    pub teams_client: Option<Arc<MicrosoftTeamsClient>>,
    /// Server-side Microsoft Teams bot token fallback used when no per-project
    /// `WorkspaceProjectAuthToken` is loaded from `data_store` (`#13926`).
    pub teams_bot_token: Option<String>,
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
            .field("has_auth_resolver", &self.auth_resolver.is_some())
            .field("has_user_emails", &self.user_emails.is_some())
            .field("has_mail_transport", &self.mail_transport.is_some())
            .field("has_twilio_client", &self.twilio_client.is_some())
            .field("has_keypad_handler", &self.keypad_handler.is_some())
            .field(
                "has_incoming_call_store",
                &self.incoming_call_store.is_some(),
            )
            .field("has_data_store", &self.data_store.is_some())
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
            auth_resolver: None,
            user_emails: None,
            mail_transport: None,
            smtp_test_transport: None,
            twilio_client: None,
            twilio_webhook_auth_token: None,
            twilio_callback_token: None,
            twilio_public_base_url: "https://oneuptime.local".to_owned(),
            twilio_api_base_url_override: None,
            // A secret nobody holds: keypad tokens are accepted only once the server is
            // given its own, never with one anyone can read here.
            keypad_signing_secret: format!(
                "{}{}",
                Uuid::new_v4().simple(),
                Uuid::new_v4().simple()
            ),
            keypad_handler: None,
            keypad_replay_guard: Arc::new(call_keypad::InMemoryKeypadReplayGuard::new()),
            incoming_call_store: None,
            data_store: None,
            server_aws_trusted_principal_arn: None,
            gateway_client: None,
            gateway_callback_token: None,
            alternative_dispatcher: Arc::new(AlternativeTelephonyDispatcher::new()),
            alt_callback_secrets: alt_callbacks::AltProviderCallbackSecrets::default(),
            telegram_client: None,
            telegram_bot_token: None,
            telegram_webhook_secret: None,
            whatsapp_client: None,
            whatsapp_access_token: None,
            whatsapp_phone_number_id: None,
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
            slack_replay_store: Arc::new(InMemoryRateLimitStore::new()),
            slack_bot_token: None,
            teams_client: None,
            teams_bot_token: None,
            bot_verifier: None,
            email_event_secrets: EmailEventSecrets::default(),
            webhook_ssrf_policy: SsrfPolicy::default(),
            webhook_retry_delays: [Duration::from_secs(1), Duration::from_secs(2)],
        }
    }
}

impl NotificationRouterState {
    /// Configures a shared [`RateLimitStore`] (such as a Valkey-backed
    /// [`ou_security::CacheRateLimitStore`]) for `cluster_key` wrong-key limiting,
    /// `slack_replay_store`, and `push_relay_rate_limits`.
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
        self.slack_replay_store = Arc::clone(&store);
        self.push_relay_rate_limits = PushRelayRateLimits::with_rate_limit_store(store);
        self
    }

    /// Configures a shared [`RateLimitStore`] with a custom key prefix for `push_relay_rate_limits`
    /// while also wiring `cluster_key` and `slack_replay_store` to the same store.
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
        self.slack_replay_store = Arc::clone(&store);
        self.push_relay_rate_limits =
            PushRelayRateLimits::with_rate_limit_store_and_prefix(store, push_relay_key_prefix);
        self
    }

    /// Wires both `request_sessions` and `auth_resolver` to an [`ou_base_api::AuthResolver`]
    /// so master-admin and project-member notification routes verify real signed-in callers.
    pub fn with_auth_resolver(mut self, resolver: Arc<dyn AuthResolver>) -> Self {
        self.request_sessions = Some(Arc::new(AuthResolverSessions::new(Arc::clone(&resolver))));
        self.auth_resolver = Some(resolver);
        self
    }

    /// Wires PostgreSQL stores for telephony logs, project configs, incoming call routing,
    /// on-call keypad mutations, user lookups, and subscriber previews in one call.
    pub fn with_pg_stores(
        mut self,
        pool: PgPool,
        service: Arc<PgService>,
        keypad_replay_cache: Option<Arc<dyn CacheBackend>>,
    ) -> Self {
        let data_store: Arc<dyn stores::NotificationDataStore> = Arc::new(
            stores::PgNotificationDataStore::new(pool.clone(), Arc::clone(&service)),
        );
        let incoming_store: Arc<dyn incoming_call::IncomingCallStore> = Arc::new(
            incoming_call::PgIncomingCallStore::new(pool.clone(), Arc::clone(&data_store)),
        );
        let replay_guard: Arc<dyn call_keypad::KeypadReplayGuard> = match keypad_replay_cache {
            Some(cache) => Arc::new(call_keypad::CacheKeypadReplayGuard::new(cache, "")),
            None => Arc::new(call_keypad::InMemoryKeypadReplayGuard::new()),
        };
        let keypad: Arc<dyn call_keypad::CallKeypadHandler> = Arc::new(
            call_keypad::PgCallKeypadHandler::new(pool, Arc::clone(&data_store), replay_guard),
        );
        if self.user_emails.is_none() {
            self.user_emails = Some(Arc::new(PgUserEmails::new(service)));
        }
        self.data_store = Some(data_store);
        self.incoming_call_store = Some(incoming_store);
        self.keypad_handler = Some(keypad);
        self
    }
}

pub(crate) fn json_error(status: StatusCode, message: impl Into<String>) -> Response {
    (status, Json(json!({ "error": message.into() }))).into_response()
}

pub(crate) fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

pub(crate) fn constant_time_str_eq(a: &str, b: &str) -> bool {
    a.as_bytes().ct_eq(b.as_bytes()).into()
}

pub(crate) fn parse_form_params(body: &[u8]) -> BTreeMap<String, Vec<String>> {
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
/// configured public base URL, each once.
pub(crate) fn twilio_webhook_urls(
    public_base_url: &str,
    headers: &HeaderMap,
    uri: &Uri,
) -> Vec<String> {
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
/// push relay. Node's core routes are served at the root and under `/api/notification`,
/// as Node mounts them.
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
    // Provider webhooks (authenticated by provider signatures / per-record tokens)
    // and user/master-admin routes (authenticated by AuthResolver / RequestSessions — never cluster key).
    let open = Router::new()
        .route("/email/events/{provider}", post(handle_email_events))
        // Per-log Twilio delivery-status callbacks (Node paths) + legacy global-token path.
        .route(
            "/sms/status-callback/{sms_log_id}/{token}",
            post(handle_sms_status_callback_per_log),
        )
        .route(
            "/call/status-callback/{call_log_id}/{token}",
            post(handle_call_status_callback_per_log),
        )
        .route(
            "/sms/status-callback/{token}",
            post(handle_twilio_status_callback),
        )
        .route(
            "/call/status-callback/{token}",
            post(handle_twilio_status_callback),
        )
        // Alternative telephony provider delivery-status & answer callbacks (#14109).
        .route(
            "/sms/aws-status-callback/{token}",
            post(alt_callbacks::handle_aws_sms_status_callback),
        )
        .route(
            "/sms/telnyx-status-callback/{sms_log_id}/{token}",
            post(alt_callbacks::handle_telnyx_sms_status_callback),
        )
        .route(
            "/sms/vonage-status-callback/{sms_log_id}/{token}",
            post(alt_callbacks::handle_vonage_sms_status_callback),
        )
        .route(
            "/sms/plivo-status-callback/{sms_log_id}/{token}",
            post(alt_callbacks::handle_plivo_sms_status_callback),
        )
        .route(
            "/sms/azure-acs-events/{token}",
            post(alt_callbacks::handle_azure_acs_sms_events),
        )
        .route(
            "/sms/sinch-status-callback/{sms_log_id}/{token}",
            post(alt_callbacks::handle_sinch_sms_status_callback),
        )
        .route(
            "/call/telnyx-status-callback/{call_log_id}/{token}",
            post(alt_callbacks::handle_telnyx_call_status_callback),
        )
        .route(
            "/call/vonage-status-callback/{call_log_id}/{token}",
            post(alt_callbacks::handle_vonage_call_status_callback),
        )
        .route(
            "/call/plivo-answer/{call_log_id}/{token}",
            post(alt_callbacks::handle_plivo_answer_webhook),
        )
        .route(
            "/call/plivo-status-callback/{call_log_id}/{token}",
            post(alt_callbacks::handle_plivo_call_status_callback),
        )
        .route(
            "/call/azure-acs-events/{call_log_id}/{token}",
            post(alt_callbacks::handle_azure_acs_call_events),
        )
        .route(
            "/call/sinch-voice-callback",
            post(alt_callbacks::handle_sinch_voice_callback),
        )
        .route(
            "/call/sip-status-callback/{call_log_id}/{token}",
            post(alt_callbacks::handle_sip_voice_gateway_status_callback),
        )
        // On-call keypad callbacks (#13925).
        .route(
            "/call/gather-input/{item_id}",
            post(handle_call_gather_input_path),
        )
        .route("/call/gather-input", post(handle_call_gather_input))
        .route(
            "/call-and-sms-gateway/status-callback/{token}",
            post(handle_gateway_status_callback),
        )
        // Incoming call policy routing (#13925).
        .route(
            "/incoming-call/voice",
            post(incoming_call::handle_incoming_call_voice),
        )
        .route(
            "/incoming-call/dial-status/{call_log_id}/{call_log_item_id}",
            post(incoming_call::handle_incoming_call_dial_status_path),
        )
        .route(
            "/incoming-call/dial-status",
            post(incoming_call::handle_incoming_call_dial_status_query),
        )
        .route("/incoming-call/webhook", post(handle_incoming_call_webhook))
        .route("/telegram/webhook", post(handle_telegram_webhook))
        .route(
            "/whatsapp/webhook",
            get(handle_whatsapp_webhook_verify).post(handle_whatsapp_webhook_event),
        )
        // User- and project-member-authenticated routes (#13924).
        .route(
            "/smtp-config/aws-role-setup",
            get(user_routes::handle_smtp_config_aws_role_setup),
        )
        .route(
            "/smtp-config/test",
            post(user_routes::handle_smtp_config_test),
        )
        .route(
            "/phone-number/search",
            post(user_routes::handle_phone_number_search),
        )
        .route(
            "/phone-number/list-owned",
            post(user_routes::handle_phone_number_list_owned),
        )
        .route(
            "/phone-number/purchase",
            post(user_routes::handle_phone_number_purchase),
        )
        .route(
            "/phone-number/assign-existing",
            post(user_routes::handle_phone_number_assign_existing),
        )
        .route(
            "/phone-number/release/{incoming_call_policy_id}",
            delete(user_routes::handle_phone_number_release_by_policy),
        )
        .route(
            "/phone-number/release/{incoming_call_policy_id}/{incoming_call_policy_phone_number_id}",
            delete(user_routes::handle_phone_number_release_by_policy_and_number),
        )
        .route(
            "/phone-number/release",
            post(user_routes::handle_phone_number_release_post),
        )
        .route(
            "/subscriber-notification-preview/preview",
            post(user_routes::handle_subscriber_preview),
        )
        .route(
            "/subscriber-notification-preview/send-test",
            post(user_routes::handle_subscriber_preview_send_test),
        )
        // Master-admin-only server test send routes (#13924).
        .route(
            "/server-test/email",
            post(user_routes::handle_server_test_email),
        )
        .route(
            "/server-test/sms",
            post(user_routes::handle_server_test_sms),
        )
        .route(
            "/server-test/call",
            post(user_routes::handle_server_test_call),
        )
        .route(
            "/server-test/push",
            post(user_routes::handle_server_test_push),
        )
        .route(
            "/server-test/send",
            post(user_routes::handle_server_test_send),
        );

    // Internal routes: only OneUptime's own services may call these, carrying the cluster key.
    let internal = Router::new()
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
        .route(
            "/phone-number/internal/release",
            post(user_routes::handle_phone_number_internal_release),
        )
        .route("/telegram/send", post(handle_telegram_send))
        .route("/whatsapp/send", post(handle_whatsapp_send))
        .route("/webhook/send", post(handle_outgoing_webhook_send))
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
    let slack_auth = Arc::new(SlackAuthorization::new(
        state.slack_signing_secret.clone(),
        Arc::clone(&state.slack_replay_store),
    ));
    let slack_webhooks = Router::new()
        .route("/api/slack/events", post(handle_slack_events))
        .route("/api/slack/actions", post(handle_slack_actions))
        .route_layer(axum::middleware::from_fn_with_state(
            slack_auth,
            require_slack_authorization,
        ));
    let open = Router::new().route(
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
    slack_webhooks.merge(open).merge(internal)
}

async fn require_slack_authorization(
    State(auth): State<Arc<SlackAuthorization>>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    auth.authorize_request(request, next).await
}

/// A provider that failed to take a message, as Node answers an `Error` it does not
/// explain (`next(err)`): `500` and the request's reference, the provider's own words
/// kept to the log.
fn provider_failure(headers: &HeaderMap, error: &dyn std::fmt::Display) -> Response {
    tracing::error!("Notification provider failed: {error}");
    answers::unexplained_answer(&answers::request_id(headers))
}

/// Unwraps a OneUptime wire-serialized scalar (`{"_type": "...", "value": "..."}`) or plain string.
fn unwrap_wire_string(value: Option<&Value>) -> Option<String> {
    let v = value?;
    if let Some(s) = v.as_str() {
        let t = s.trim();
        return (!t.is_empty()).then(|| t.to_owned());
    }
    if let Some(obj) = v.as_object() {
        if let Some(s) = obj.get("value").and_then(Value::as_str) {
            let t = s.trim();
            return (!t.is_empty()).then(|| t.to_owned());
        }
    }
    None
}

fn body_wire_str(body: &Value, keys: &[&str]) -> Option<String> {
    let obj = body.as_object()?;
    for key in keys {
        if let Some(s) = unwrap_wire_string(obj.get(*key)) {
            return Some(s);
        }
    }
    None
}

fn twilio_from_custom_config(
    body: &Value,
    base_url_override: Option<String>,
) -> Option<TwilioClient> {
    let custom = body
        .get("customTwilioConfig")
        .or_else(|| body.get("custom_twilio_config"))?
        .as_object()?;
    let sid = unwrap_wire_string(
        custom
            .get("accountSid")
            .or_else(|| custom.get("accountSID")),
    )?;
    let token = unwrap_wire_string(custom.get("authToken"))?;
    let from = unwrap_wire_string(
        custom
            .get("primaryPhoneNumber")
            .or_else(|| custom.get("phoneNumber")),
    )
    .unwrap_or_else(|| "+10000000000".to_owned());
    Some(TwilioClient::new(sid, token, from, base_url_override))
}

// ============================================================================
// Email Handlers
// ============================================================================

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
        json_error(
            StatusCode::UNAUTHORIZED,
            verification.message.unwrap_or_default(),
        )
    }
}

// ============================================================================
// Voice, SMS, Gateway, Incoming Call, Keypad Handlers
// ============================================================================

/// `POST /sms/send` (`Notification/API/SMS.ts`): accepts Node's camelCase body
/// (`{ to, message, projectId, isSensitive, customTwilioConfig, ... }`) as well as
/// `body`/`status_callback_url` aliases, writes `SmsLog` when `data_store` is configured,
/// and returns `{}` (or `400 BadDataException` if unconfigured or missing fields).
async fn handle_sms_send(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let request_id = answers::request_id(&headers);
    let body = match answers::express_body(&headers, &raw, &request_id) {
        Ok(b) => b,
        Err(resp) => return resp,
    };

    let Some(to) = body_wire_str(&body, &["to"]) else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "`to` phone number is required",
            &request_id,
        );
    };
    let Some(message) = body_wire_str(&body, &["message", "body"]) else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "`message` is required",
            &request_id,
        );
    };

    let explicit_callback = body_wire_str(&body, &["statusCallbackUrl", "status_callback_url"]);
    let project_id = body_wire_str(&body, &["projectId", "project_id"]);
    let is_sensitive = body
        .get("isSensitive")
        .or_else(|| body.get("is_sensitive"))
        .and_then(Value::as_bool)
        .unwrap_or(false);

    // Check for an alternative (non-Twilio) telephony provider via `customProviderConfig`
    // or a project `ProjectCallSMSConfig` row (`#14109`).
    let mut alt_cfg: Option<AlternativeProviderConfig> =
        alt_callbacks::parse_custom_provider_config(&body, false);
    if alt_cfg.is_none() {
        if let (Some(store), Some(cfg_id)) = (
            &state.data_store,
            body_wire_str(
                &body,
                &["projectCallSmsConfigId", "project_call_sms_config_id"],
            ),
        ) {
            if let Ok(Some(row)) = store.find_call_sms_config(&cfg_id).await {
                alt_cfg = alt_callbacks::project_call_sms_config_to_alternative_config(&row, false);
            }
        }
    }

    if let Some(mut alt) = alt_cfg {
        let mut created_log_id: Option<String> = None;
        if let (Some(store), Some(_)) = (&state.data_store, &project_id) {
            let cb_token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
            let logged_text = if is_sensitive {
                "This message is sensitive and is not logged.".to_owned()
            } else {
                message.clone()
            };
            if let Ok(log_id) = store
                .create_sms_log(&stores::NewSmsLog {
                    project_id: project_id.clone(),
                    to_number: to.clone(),
                    from_number: (!alt.from.is_empty()).then(|| alt.from.clone()),
                    sms_text: logged_text,
                    status: "Sending".to_owned(),
                    status_message: None,
                    provider_type: Some(alt_callbacks::provider_kind_db_name(alt.kind).to_owned()),
                    provider_message_id: None,
                    status_callback_token: Some(cb_token.clone()),
                    user_on_call_log_timeline_id: body_wire_str(
                        &body,
                        &["userOnCallLogTimelineId", "user_on_call_log_timeline_id"],
                    ),
                    incident_id: body_wire_str(&body, &["incidentId", "incident_id"]),
                    alert_id: body_wire_str(&body, &["alertId", "alert_id"]),
                    scheduled_maintenance_id: body_wire_str(
                        &body,
                        &["scheduledMaintenanceId", "scheduled_maintenance_id"],
                    ),
                    status_page_id: body_wire_str(&body, &["statusPageId", "status_page_id"]),
                    status_page_announcement_id: body_wire_str(
                        &body,
                        &["statusPageAnnouncementId", "status_page_announcement_id"],
                    ),
                    user_id: body_wire_str(&body, &["userId", "user_id"]),
                    on_call_duty_policy_id: body_wire_str(
                        &body,
                        &["onCallPolicyId", "onCallDutyPolicyId"],
                    ),
                    on_call_duty_policy_escalation_rule_id: body_wire_str(
                        &body,
                        &[
                            "onCallPolicyEscalationRuleId",
                            "onCallDutyPolicyEscalationRuleId",
                        ],
                    ),
                    on_call_duty_policy_schedule_id: body_wire_str(
                        &body,
                        &["onCallScheduleId", "onCallDutyPolicyScheduleId"],
                    ),
                    team_id: body_wire_str(&body, &["teamId", "team_id"]),
                    sms_cost_in_usd_cents: None,
                })
                .await
            {
                if alt.status_callback_url.is_none() {
                    alt.status_callback_url = explicit_callback.clone().or_else(|| {
                        alt_callbacks::alt_provider_status_callback_url(
                            &state.twilio_public_base_url,
                            alt.kind,
                            &log_id,
                            &cb_token,
                            false,
                        )
                    });
                }
                created_log_id = Some(log_id);
            }
        } else if alt.status_callback_url.is_none() {
            alt.status_callback_url = explicit_callback;
        }

        return match state
            .alternative_dispatcher
            .dispatch(&alt, &to, &message, false)
            .await
        {
            Ok(res) => {
                if let (Some(store), Some(log_id)) = (&state.data_store, created_log_id.as_deref())
                {
                    if let Some(ext_id) = res.external_id.as_deref() {
                        let _ = store.set_sms_log_provider_message_id(log_id, ext_id).await;
                    }
                    let _ = store
                        .update_sms_log_status(log_id, "Sent", None, None)
                        .await;
                }
                (StatusCode::OK, Json(json!({}))).into_response()
            }
            Err(e) => {
                if let (Some(store), Some(log_id)) = (&state.data_store, created_log_id.as_deref())
                {
                    let err_msg = e.to_string();
                    let _ = store
                        .update_sms_log_status(log_id, "Error", Some(&err_msg), None)
                        .await;
                }
                provider_failure(&headers, &e)
            }
        };
    }

    let custom_client =
        twilio_from_custom_config(&body, state.twilio_api_base_url_override.clone());
    let client_ref: Option<&TwilioClient> = custom_client
        .as_ref()
        .or_else(|| state.twilio_client.as_deref());
    let Some(twilio) = client_ref else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "Twilio is not configured for this server or project.",
            &request_id,
        );
    };

    // Pre-create SmsLog with a unique per-log callback token when Postgres store is attached.
    let mut created_log_id: Option<String> = None;
    let mut effective_callback_url = explicit_callback;

    if let (Some(store), Some(_)) = (&state.data_store, &project_id) {
        let cb_token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        let logged_text = if is_sensitive {
            "This message is sensitive and is not logged.".to_owned()
        } else {
            message.clone()
        };
        if let Ok(log_id) = store
            .create_sms_log(&stores::NewSmsLog {
                project_id: project_id.clone(),
                to_number: to.clone(),
                from_number: None,
                sms_text: logged_text,
                status: "Sending".to_owned(),
                status_message: None,
                provider_type: Some("Twilio".to_owned()),
                provider_message_id: None,
                status_callback_token: Some(cb_token.clone()),
                user_on_call_log_timeline_id: body_wire_str(
                    &body,
                    &["userOnCallLogTimelineId", "user_on_call_log_timeline_id"],
                ),
                incident_id: body_wire_str(&body, &["incidentId", "incident_id"]),
                alert_id: body_wire_str(&body, &["alertId", "alert_id"]),
                scheduled_maintenance_id: body_wire_str(
                    &body,
                    &["scheduledMaintenanceId", "scheduled_maintenance_id"],
                ),
                status_page_id: body_wire_str(&body, &["statusPageId", "status_page_id"]),
                status_page_announcement_id: body_wire_str(
                    &body,
                    &["statusPageAnnouncementId", "status_page_announcement_id"],
                ),
                user_id: body_wire_str(&body, &["userId", "user_id"]),
                on_call_duty_policy_id: body_wire_str(
                    &body,
                    &["onCallPolicyId", "onCallDutyPolicyId"],
                ),
                on_call_duty_policy_escalation_rule_id: body_wire_str(
                    &body,
                    &[
                        "onCallPolicyEscalationRuleId",
                        "onCallDutyPolicyEscalationRuleId",
                    ],
                ),
                on_call_duty_policy_schedule_id: body_wire_str(
                    &body,
                    &["onCallScheduleId", "onCallDutyPolicyScheduleId"],
                ),
                team_id: body_wire_str(&body, &["teamId", "team_id"]),
                sms_cost_in_usd_cents: None,
            })
            .await
        {
            if effective_callback_url.is_none() {
                effective_callback_url = Some(format!(
                    "{}/notification/sms/status-callback/{log_id}/{cb_token}",
                    state.twilio_public_base_url.trim_end_matches('/')
                ));
            }
            created_log_id = Some(log_id);
        }
    }

    match twilio
        .send_sms(&to, &message, effective_callback_url.as_deref())
        .await
    {
        Ok(_sid) => {
            if let (Some(store), Some(log_id)) = (&state.data_store, created_log_id.as_deref()) {
                let _ = store
                    .update_sms_log_status(log_id, "Sent", None, None)
                    .await;
            }
            (StatusCode::OK, Json(json!({}))).into_response()
        }
        Err(e) => {
            if let (Some(store), Some(log_id)) = (&state.data_store, created_log_id.as_deref()) {
                let err_msg = e.to_string();
                let _ = store
                    .update_sms_log_status(log_id, "Error", Some(&err_msg), None)
                    .await;
            }
            provider_failure(&headers, &e)
        }
    }
}

/// Converts Node's `CallRequest.data` array (`[{ type: "Say" | "GatherInput" | "Hangup", ... }]`)
/// or direct `steps` array into [`Vec<TwimlStep>`].
fn parse_call_steps(body: &Value) -> Vec<TwimlStep> {
    // 1. Direct `steps` field (Rust `TwimlStep` format).
    if let Some(steps_val) = body.get("steps") {
        if let Ok(steps) = serde_json::from_value::<Vec<TwimlStep>>(steps_val.clone()) {
            return steps;
        }
    }
    // 2. Node `callRequest.data` array.
    let items = body
        .get("callRequest")
        .and_then(|cr| cr.get("data"))
        .and_then(Value::as_array)
        .or_else(|| body.get("data").and_then(Value::as_array));

    let Some(arr) = items else {
        return Vec::new();
    };
    let mut steps = Vec::new();
    for item in arr {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let kind = obj
            .get("type")
            .or_else(|| obj.get("_type"))
            .and_then(Value::as_str)
            .unwrap_or("");
        match kind.to_ascii_lowercase().as_str() {
            "say" => {
                if let Some(msg) = obj
                    .get("sayMessage")
                    .or_else(|| obj.get("message"))
                    .and_then(Value::as_str)
                {
                    steps.push(TwimlStep::Say {
                        message: msg.to_owned(),
                    });
                }
            }
            "gatherinput" | "gather" => {
                let intro = obj
                    .get("introMessage")
                    .or_else(|| obj.get("sayMessage"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let action_url = obj
                    .get("responseUrl")
                    .or_else(|| obj.get("actionUrl"))
                    .or_else(|| obj.get("action_url"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let num_digits = obj
                    .get("numDigits")
                    .or_else(|| obj.get("num_digits"))
                    .and_then(Value::as_u64)
                    .unwrap_or(1) as u32;
                let timeout_seconds = obj
                    .get("timeoutInSeconds")
                    .or_else(|| obj.get("timeout_seconds"))
                    .and_then(Value::as_u64)
                    .unwrap_or(5) as u32;
                let no_input_message = obj
                    .get("noInputMessage")
                    .or_else(|| obj.get("no_input_message"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                steps.push(TwimlStep::Gather {
                    action_url,
                    num_digits,
                    timeout_seconds,
                    intro_message: intro,
                    no_input_message,
                });
            }
            "hangup" => steps.push(TwimlStep::Hangup),
            _ => {
                if let Some(msg) = obj.get("sayMessage").and_then(Value::as_str) {
                    steps.push(TwimlStep::Say {
                        message: msg.to_owned(),
                    });
                }
            }
        }
    }
    steps
}

/// `POST /call/make-call` (`Notification/API/Call.ts`): accepts Node's camelCase
/// `{ callRequest: { to, data }, projectId, customTwilioConfig, ... }` as well as
/// direct `{ to, steps, language, voice, statusCallbackUrl, voicemailCallbackUrl }`,
/// logs `CallLog` in Postgres when `data_store` is configured, and returns `{}`.
async fn handle_call_make(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let request_id = answers::request_id(&headers);
    let body = match answers::express_body(&headers, &raw, &request_id) {
        Ok(b) => b,
        Err(resp) => return resp,
    };

    let to = body_wire_str(&body, &["to"]).or_else(|| {
        body.get("callRequest")
            .and_then(|cr| body_wire_str(cr, &["to"]))
    });
    let Some(to) = to else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "`to` phone number is required",
            &request_id,
        );
    };

    let steps = parse_call_steps(&body);
    if steps.is_empty() {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "Call steps or callRequest.data is required",
            &request_id,
        );
    }

    let language = body_wire_str(&body, &["language"])
        .or_else(|| {
            body.get("callRequest")
                .and_then(|cr| body_wire_str(cr, &["language"]))
        })
        .unwrap_or_else(|| "en".to_owned());
    let voice = body_wire_str(&body, &["voice"]).or_else(|| {
        body.get("callRequest")
            .and_then(|cr| body_wire_str(cr, &["voice"]))
    });
    let explicit_callback = body_wire_str(&body, &["statusCallbackUrl", "status_callback_url"]);
    let voicemail_callback =
        body_wire_str(&body, &["voicemailCallbackUrl", "voicemail_callback_url"]);
    let project_id = body_wire_str(&body, &["projectId", "project_id"]);
    let is_sensitive = body
        .get("isSensitive")
        .or_else(|| body.get("is_sensitive"))
        .and_then(Value::as_bool)
        .unwrap_or(false);

    // Check for an alternative (non-Twilio) voice provider via `customProviderConfig`
    // or a project `ProjectCallSMSConfig` row (`#14109`).
    let mut alt_cfg: Option<AlternativeProviderConfig> =
        alt_callbacks::parse_custom_provider_config(&body, true);
    if alt_cfg.is_none() {
        if let (Some(store), Some(cfg_id)) = (
            &state.data_store,
            body_wire_str(
                &body,
                &["projectCallSmsConfigId", "project_call_sms_config_id"],
            ),
        ) {
            if let Ok(Some(row)) = store.find_call_sms_config(&cfg_id).await {
                alt_cfg = alt_callbacks::project_call_sms_config_to_alternative_config(&row, true);
            }
        }
    }

    if let Some(mut alt) = alt_cfg {
        let spoken_text: String = steps
            .iter()
            .filter_map(|step| match step {
                TwimlStep::Say { message }
                | TwimlStep::SaySpoken { message, .. }
                | TwimlStep::Gather {
                    intro_message: message,
                    ..
                } if !message.trim().is_empty() => Some(message.trim().to_owned()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(" ");
        if alt.voice.is_none() {
            alt.voice = voice.clone();
        }
        if alt.locale.is_none() {
            alt.locale = Some(language.clone());
        }

        let mut created_log_id: Option<String> = None;
        if let (Some(store), Some(_)) = (&state.data_store, &project_id) {
            let cb_token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
            let call_data = if is_sensitive {
                json!({ "sensitive": true })
            } else {
                json!({
                    "message": spoken_text,
                    "steps": &steps,
                    "voice": &alt.voice,
                    "language": &language,
                })
            };
            if let Ok(log_id) = store
                .create_call_log(&stores::NewCallLog {
                    project_id: project_id.clone(),
                    to_number: to.clone(),
                    from_number: (!alt.from.is_empty()).then(|| alt.from.clone()),
                    call_data,
                    status: "Calling".to_owned(),
                    status_message: None,
                    provider_type: Some(alt_callbacks::provider_kind_db_name(alt.kind).to_owned()),
                    provider_call_id: None,
                    status_callback_token: Some(cb_token.clone()),
                    user_on_call_log_timeline_id: body_wire_str(
                        &body,
                        &["userOnCallLogTimelineId", "user_on_call_log_timeline_id"],
                    ),
                    incident_id: body_wire_str(&body, &["incidentId", "incident_id"]),
                    alert_id: body_wire_str(&body, &["alertId", "alert_id"]),
                    scheduled_maintenance_id: body_wire_str(
                        &body,
                        &["scheduledMaintenanceId", "scheduled_maintenance_id"],
                    ),
                    status_page_id: body_wire_str(&body, &["statusPageId", "status_page_id"]),
                    status_page_announcement_id: body_wire_str(
                        &body,
                        &["statusPageAnnouncementId", "status_page_announcement_id"],
                    ),
                    user_id: body_wire_str(&body, &["userId", "user_id"]),
                    on_call_duty_policy_id: body_wire_str(
                        &body,
                        &["onCallPolicyId", "onCallDutyPolicyId"],
                    ),
                    on_call_duty_policy_escalation_rule_id: body_wire_str(
                        &body,
                        &[
                            "onCallPolicyEscalationRuleId",
                            "onCallDutyPolicyEscalationRuleId",
                        ],
                    ),
                    on_call_duty_policy_schedule_id: body_wire_str(
                        &body,
                        &["onCallScheduleId", "onCallDutyPolicyScheduleId"],
                    ),
                    team_id: body_wire_str(&body, &["teamId", "team_id"]),
                    call_cost_in_usd_cents: None,
                })
                .await
            {
                if alt.status_callback_url.is_none() {
                    alt.status_callback_url = explicit_callback.clone().or_else(|| {
                        alt_callbacks::alt_provider_status_callback_url(
                            &state.twilio_public_base_url,
                            alt.kind,
                            &log_id,
                            &cb_token,
                            true,
                        )
                    });
                }
                if alt.kind == TelephonyProviderKind::Plivo && alt.answer_url.is_none() {
                    alt.answer_url = Some(format!(
                        "{}/notification/call/plivo-answer/{log_id}/{cb_token}",
                        state.twilio_public_base_url.trim_end_matches('/')
                    ));
                }
                created_log_id = Some(log_id);
            }
        } else if alt.status_callback_url.is_none() {
            alt.status_callback_url = explicit_callback;
        }

        return match state
            .alternative_dispatcher
            .dispatch(&alt, &to, &spoken_text, true)
            .await
        {
            Ok(res) => {
                if let (Some(store), Some(log_id)) = (&state.data_store, created_log_id.as_deref())
                {
                    if let Some(ext_id) = res.external_id.as_deref() {
                        let _ = store.set_call_log_provider_call_id(log_id, ext_id).await;
                    }
                    let next_status = if alt.status_callback_url.is_some() {
                        "Calling"
                    } else {
                        "Success"
                    };
                    let _ = store
                        .update_call_log_status(log_id, next_status, None, None)
                        .await;
                }
                (StatusCode::OK, Json(json!({}))).into_response()
            }
            Err(e) => {
                if let (Some(store), Some(log_id)) = (&state.data_store, created_log_id.as_deref())
                {
                    let err_msg = e.to_string();
                    let _ = store
                        .update_call_log_status(log_id, "Error", Some(&err_msg), None)
                        .await;
                }
                provider_failure(&headers, &e)
            }
        };
    }

    let custom_client =
        twilio_from_custom_config(&body, state.twilio_api_base_url_override.clone());
    let client_ref: Option<&TwilioClient> = custom_client
        .as_ref()
        .or_else(|| state.twilio_client.as_deref());
    let Some(twilio) = client_ref else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "Twilio is not configured for this server or project.",
            &request_id,
        );
    };

    let mut created_log_id: Option<String> = None;
    let mut effective_callback_url = explicit_callback;

    if let (Some(store), Some(_)) = (&state.data_store, &project_id) {
        let cb_token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        let call_data = if is_sensitive {
            json!({ "sensitive": true })
        } else {
            body.get("callRequest")
                .cloned()
                .unwrap_or_else(|| json!({ "steps": &steps }))
        };
        if let Ok(log_id) = store
            .create_call_log(&stores::NewCallLog {
                project_id: project_id.clone(),
                to_number: to.clone(),
                from_number: None,
                call_data,
                status: "Calling".to_owned(),
                status_message: None,
                provider_type: Some("Twilio".to_owned()),
                provider_call_id: None,
                status_callback_token: Some(cb_token.clone()),
                user_on_call_log_timeline_id: body_wire_str(
                    &body,
                    &["userOnCallLogTimelineId", "user_on_call_log_timeline_id"],
                ),
                incident_id: body_wire_str(&body, &["incidentId", "incident_id"]),
                alert_id: body_wire_str(&body, &["alertId", "alert_id"]),
                scheduled_maintenance_id: body_wire_str(
                    &body,
                    &["scheduledMaintenanceId", "scheduled_maintenance_id"],
                ),
                status_page_id: body_wire_str(&body, &["statusPageId", "status_page_id"]),
                status_page_announcement_id: body_wire_str(
                    &body,
                    &["statusPageAnnouncementId", "status_page_announcement_id"],
                ),
                user_id: body_wire_str(&body, &["userId", "user_id"]),
                on_call_duty_policy_id: body_wire_str(
                    &body,
                    &["onCallPolicyId", "onCallDutyPolicyId"],
                ),
                on_call_duty_policy_escalation_rule_id: body_wire_str(
                    &body,
                    &[
                        "onCallPolicyEscalationRuleId",
                        "onCallDutyPolicyEscalationRuleId",
                    ],
                ),
                on_call_duty_policy_schedule_id: body_wire_str(
                    &body,
                    &["onCallScheduleId", "onCallDutyPolicyScheduleId"],
                ),
                team_id: body_wire_str(&body, &["teamId", "team_id"]),
                call_cost_in_usd_cents: None,
            })
            .await
        {
            if effective_callback_url.is_none() {
                effective_callback_url = Some(format!(
                    "{}/notification/call/status-callback/{log_id}/{cb_token}",
                    state.twilio_public_base_url.trim_end_matches('/')
                ));
            }
            created_log_id = Some(log_id);
        }
    }

    match twilio
        .make_call(
            &to,
            &steps,
            &language,
            voice.as_deref(),
            effective_callback_url.as_deref(),
            voicemail_callback.as_deref(),
        )
        .await
    {
        Ok(_sid) => {
            if let (Some(store), Some(log_id)) = (&state.data_store, created_log_id.as_deref()) {
                let _ = store
                    .update_call_log_status(log_id, "Success", None, None)
                    .await;
            }
            (StatusCode::OK, Json(json!({}))).into_response()
        }
        Err(e) => {
            if let (Some(store), Some(log_id)) = (&state.data_store, created_log_id.as_deref()) {
                let err_msg = e.to_string();
                let _ = store
                    .update_call_log_status(log_id, "Error", Some(&err_msg), None)
                    .await;
            }
            provider_failure(&headers, &e)
        }
    }
}

#[derive(Debug, Deserialize)]
struct BuildTwimlRequest {
    steps: Vec<TwimlStep>,
    language: Option<String>,
    voice: Option<String>,
}

async fn handle_call_twiml(headers: HeaderMap, raw: Bytes) -> Response {
    let request_id = answers::request_id(&headers);
    let body = match answers::express_body(&headers, &raw, &request_id) {
        Ok(b) => b,
        Err(resp) => return resp,
    };
    let req: BuildTwimlRequest = match serde_json::from_value(body) {
        Ok(r) => r,
        Err(e) => {
            return answers::exception_answer(
                ExceptionCode::BadDataException,
                &format!("Invalid TwiML request: {e}"),
                &request_id,
            );
        }
    };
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

/// `POST /call/gather-input/{item_id}` (`#13925`): verifies HS256 `OnCallKeypadToken`,
/// verifies per-project/server Twilio signature, enforces single-use token replay guard,
/// and delegates to `state.keypad_handler` (or `StandaloneCallKeypadHandler`).
async fn handle_call_gather_input_path(
    State(state): State<Arc<NotificationRouterState>>,
    Path(item_id): Path<String>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    dispatch_call_gather_input(state, item_id, uri, headers, body).await
}

/// `POST /call/gather-input?itemId=...&token=...` (`#13925`): query-param variant.
async fn handle_call_gather_input(
    State(state): State<Arc<NotificationRouterState>>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let query_params: Vec<(String, String)> = uri
        .query()
        .map(|q| {
            url::form_urlencoded::parse(q.as_bytes())
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect()
        })
        .unwrap_or_default();
    let item_id = query_params
        .iter()
        .find(|(k, _)| k == "itemId" || k == "notificationId" || k == "timeline_id")
        .map(|(_, v)| v.clone())
        .unwrap_or_default();
    if item_id.is_empty() {
        return call_keypad::KeypadPressResponse::forbidden().into_axum_response();
    }
    dispatch_call_gather_input(state, item_id, uri, headers, body).await
}

async fn dispatch_call_gather_input(
    state: Arc<NotificationRouterState>,
    item_id: String,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let original_url = uri.path_and_query().map_or_else(
        || "/call/gather-input".to_owned(),
        |pq| pq.as_str().to_owned(),
    );
    let query_params: Vec<(String, String)> = uri
        .query()
        .map(|q| {
            url::form_urlencoded::parse(q.as_bytes())
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect()
        })
        .unwrap_or_default();
    let form_params = parse_form_params(&body);
    let signed_urls = twilio_webhook_urls(&state.twilio_public_base_url, &headers, &uri);

    let req = call_keypad::KeypadPressRequest {
        item_id,
        original_url,
        signed_urls,
        headers,
        query_params,
        form_params,
        keypad_signing_secret: state.keypad_signing_secret.clone(),
        server_twilio_auth_token: state.twilio_webhook_auth_token.clone(),
    };

    let response = if let Some(handler) = &state.keypad_handler {
        handler.handle_keypad_press(req).await
    } else {
        call_keypad::StandaloneCallKeypadHandler::with_replay_guard(Arc::clone(
            &state.keypad_replay_guard,
        ))
        .handle_keypad_press(req)
        .await
    };
    response.into_axum_response()
}

pub(crate) fn is_stale_sms_status(current: Option<&str>, next: &str) -> bool {
    let is_final = |s: &str| matches!(s, "Delivered" | "Undelivered" | "Failed");
    current.is_some_and(is_final) && !is_final(next)
}

fn map_twilio_sms_status(raw: &str) -> &'static str {
    match raw.to_ascii_lowercase().as_str() {
        "queued" | "accepted" => "Queued",
        "sending" => "Sending",
        "sent" => "Sent",
        "delivered" => "Delivered",
        "undelivered" => "Undelivered",
        "failed" => "Failed",
        _ => "Sent",
    }
}

fn map_twilio_call_status(raw: &str) -> &'static str {
    match raw.to_ascii_lowercase().as_str() {
        "completed" => "Success",
        "busy" => "Busy",
        "no-answer" | "canceled" => "Missed Call",
        "failed" => "Error",
        "in-progress" | "ringing" | "queued" | "initiated" => "Calling",
        _ => "Calling",
    }
}

/// `POST /sms/status-callback/{sms_log_id}/{token}` (`API/SMS.ts`, `#13923`):
/// verifies the log's own per-message `statusCallbackToken` AND Twilio's signature
/// against the project's `ProjectCallSMSConfig` auth tokens or the server's auth token.
async fn handle_sms_status_callback_per_log(
    State(state): State<Arc<NotificationRouterState>>,
    Path((sms_log_id, token)): Path<(String, String)>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(store) = &state.data_store else {
        return json_error(StatusCode::FORBIDDEN, "sms log store not configured");
    };
    let log = match store.find_sms_log_for_callback(&sms_log_id).await {
        Ok(Some(row)) => row,
        Ok(None) | Err(_) => return json_error(StatusCode::FORBIDDEN, "invalid callback"),
    };
    let Some(expected_token) = log.status_callback_token.as_deref() else {
        return json_error(StatusCode::FORBIDDEN, "invalid callback token");
    };
    if !constant_time_str_eq(expected_token, &token) {
        return json_error(StatusCode::FORBIDDEN, "invalid callback token");
    }

    let mut auth_tokens = Vec::new();
    if let Some(proj_id) = log.project_id.as_deref() {
        if let Ok(project_tokens) = store.list_project_twilio_auth_tokens(proj_id).await {
            auth_tokens.extend(project_tokens);
        }
    }
    if let Some(server_tok) = state
        .twilio_webhook_auth_token
        .as_deref()
        .filter(|s| !s.is_empty())
    {
        if !auth_tokens.iter().any(|t| t == server_tok) {
            auth_tokens.push(server_tok.to_owned());
        }
    }

    let urls = twilio_webhook_urls(&state.twilio_public_base_url, &headers, &uri);
    let params = parse_form_params(&body);
    if !call_keypad::verify_any_twilio_auth_token(&auth_tokens, &headers, &urls, &params) {
        return json_error(StatusCode::FORBIDDEN, "invalid twilio signature");
    }

    let raw_status = params
        .get("MessageStatus")
        .or_else(|| params.get("SmsStatus"))
        .and_then(|v| v.first())
        .map(String::as_str)
        .unwrap_or("");
    let next_status = map_twilio_sms_status(raw_status);
    let error_code = params
        .get("ErrorCode")
        .and_then(|v| v.first())
        .map(String::as_str);

    if !is_stale_sms_status(log.status.as_deref(), next_status) {
        let _ = store
            .update_sms_log_status(&log.id, next_status, None, error_code)
            .await;
    }

    (StatusCode::OK, Json(json!({}))).into_response()
}

/// `POST /call/status-callback/{call_log_id}/{token}` (`API/Call.ts`, `#13923`):
/// verifies the log's own per-call `statusCallbackToken` AND Twilio's signature.
async fn handle_call_status_callback_per_log(
    State(state): State<Arc<NotificationRouterState>>,
    Path((call_log_id, token)): Path<(String, String)>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(store) = &state.data_store else {
        return json_error(StatusCode::FORBIDDEN, "call log store not configured");
    };
    let log = match store.find_call_log_for_callback(&call_log_id).await {
        Ok(Some(row)) => row,
        Ok(None) | Err(_) => return json_error(StatusCode::FORBIDDEN, "invalid callback"),
    };
    let Some(expected_token) = log.status_callback_token.as_deref() else {
        return json_error(StatusCode::FORBIDDEN, "invalid callback token");
    };
    if !constant_time_str_eq(expected_token, &token) {
        return json_error(StatusCode::FORBIDDEN, "invalid callback token");
    }

    let mut auth_tokens = Vec::new();
    if let Some(proj_id) = log.project_id.as_deref() {
        if let Ok(project_tokens) = store.list_project_twilio_auth_tokens(proj_id).await {
            auth_tokens.extend(project_tokens);
        }
    }
    if let Some(server_tok) = state
        .twilio_webhook_auth_token
        .as_deref()
        .filter(|s| !s.is_empty())
    {
        if !auth_tokens.iter().any(|t| t == server_tok) {
            auth_tokens.push(server_tok.to_owned());
        }
    }

    let urls = twilio_webhook_urls(&state.twilio_public_base_url, &headers, &uri);
    let params = parse_form_params(&body);
    if !call_keypad::verify_any_twilio_auth_token(&auth_tokens, &headers, &urls, &params) {
        return json_error(StatusCode::FORBIDDEN, "invalid twilio signature");
    }

    let raw_status = params
        .get("CallStatus")
        .and_then(|v| v.first())
        .map(String::as_str)
        .unwrap_or("");
    let next_status = map_twilio_call_status(raw_status);
    let error_code = params
        .get("ErrorCode")
        .and_then(|v| v.first())
        .map(String::as_str);

    let _ = store
        .update_call_log_status(&log.id, next_status, None, error_code)
        .await;

    (StatusCode::OK, Json(json!({}))).into_response()
}

/// Legacy single-segment Twilio delivery-status callback (`/{token}`).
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

/// `POST /incoming-call/webhook`: delegates to policy-backed `/incoming-call/voice` when an
/// [`IncomingCallStore`] is configured, and otherwise rejects unsigned calls with `403`.
async fn handle_incoming_call_webhook(
    State(state): State<Arc<NotificationRouterState>>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if state.incoming_call_store.is_some() {
        return incoming_call::handle_incoming_call_voice(
            State(state),
            OriginalUri(uri),
            headers,
            body,
        )
        .await;
    }
    let Some(auth_token) = state.twilio_webhook_auth_token.as_deref() else {
        return json_error(StatusCode::FORBIDDEN, "twilio auth token not configured");
    };
    let sig = header_str(&headers, "x-twilio-signature").unwrap_or("");
    let urls = twilio_webhook_urls(&state.twilio_public_base_url, &headers, &uri);
    let params = parse_form_params(&body);
    if !verify_twilio_webhook_signature(auth_token, sig, &urls, &params, None, None) {
        return json_error(StatusCode::FORBIDDEN, "invalid twilio signature");
    }
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/xml; charset=utf-8")],
        incoming_call::generate_hangup_twiml(
            Some(incoming_call::DEFAULT_INCOMING_CALL_NO_ONE_AVAILABLE_MESSAGE),
            None,
        ),
    )
        .into_response()
}

#[derive(Debug, Deserialize)]
struct GatewaySendRequest {
    event: CallAndSmsGatewayEvent,
    id: String,
    to: Option<String>,
    message: String,
    #[serde(default, alias = "isSensitive")]
    is_sensitive: bool,
    project: Option<(String, String)>,
    actions: Option<GatewayActionLinks>,
    #[serde(default, alias = "inLanguage")]
    in_language: Option<GatewayInLanguage>,
    #[serde(default, alias = "statusCallbackUrl")]
    status_callback_url: Option<String>,
}

async fn handle_call_and_sms_gateway_send(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let request_id = answers::request_id(&headers);
    let body = match answers::express_body(&headers, &raw, &request_id) {
        Ok(b) => b,
        Err(resp) => return resp,
    };
    let req: GatewaySendRequest = match serde_json::from_value(body) {
        Ok(r) => r,
        Err(e) => {
            return answers::exception_answer(
                ExceptionCode::BadDataException,
                &format!("Invalid gateway request: {e}"),
                &request_id,
            );
        }
    };
    send_gateway_request(&state, req, &request_id).await
}

async fn handle_call_and_sms_gateway_test(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let request_id = answers::request_id(&headers);
    let body = match answers::express_body(&headers, &raw, &request_id) {
        Ok(b) => b,
        Err(resp) => return resp,
    };
    let mut req: GatewaySendRequest = match serde_json::from_value(body) {
        Ok(r) => r,
        Err(e) => {
            return answers::exception_answer(
                ExceptionCode::BadDataException,
                &format!("Invalid gateway test request: {e}"),
                &request_id,
            );
        }
    };
    req.event = CallAndSmsGatewayEvent::Test;
    send_gateway_request(&state, req, &request_id).await
}

async fn send_gateway_request(
    state: &NotificationRouterState,
    req: GatewaySendRequest,
    request_id: &str,
) -> Response {
    let Some(client) = &state.gateway_client else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "Call and SMS gateway is not configured.",
            request_id,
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

// ============================================================================
// Telegram, WhatsApp, Outgoing Webhook Handlers
// ============================================================================

/// `POST /telegram/send` (`Notification/API/Telegram.ts`): accepts Node's camelCase
/// `{ to, body, parseMode, disableWebPagePreview, projectId, ... }` as well as
/// `chat_id`/`text`/`bot_token` aliases, and returns `{}` (or `400 BadDataException`).
async fn handle_telegram_send(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let request_id = answers::request_id(&headers);
    let body = match answers::express_body(&headers, &raw, &request_id) {
        Ok(b) => b,
        Err(resp) => return resp,
    };

    let Some(to) = body_wire_str(&body, &["to", "chat_id", "chatId"]) else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "`to` chat id is required",
            &request_id,
        );
    };
    let Some(text) = body_wire_str(&body, &["body", "text", "message"]) else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "`body` is required",
            &request_id,
        );
    };
    let Some(client) = &state.telegram_client else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "Telegram bot is not configured on this server.",
            &request_id,
        );
    };
    let mut bot_token = state
        .telegram_bot_token
        .clone()
        .filter(|t| !t.trim().is_empty());
    if bot_token.is_none() {
        if let Some(store) = &state.data_store {
            if let Ok(tok) = store.find_server_telegram_bot_token().await {
                bot_token = tok;
            }
        }
    }
    let Some(bot_token) = bot_token else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "Telegram bot token is not configured.",
            &request_id,
        );
    };

    let parse_mode = body_wire_str(&body, &["parseMode", "parse_mode"]);
    let disable_web_page_preview = body
        .get("disableWebPagePreview")
        .or_else(|| body.get("disable_web_page_preview"))
        .and_then(Value::as_bool);

    match client
        .send(
            &bot_token,
            &TelegramMessage {
                to,
                body: text,
                parse_mode,
                disable_web_page_preview,
            },
        )
        .await
    {
        Ok(_msg_id) => (StatusCode::OK, Json(json!({}))).into_response(),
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

/// `POST /whatsapp/send` (`Notification/API/WhatsApp.ts`): accepts Node's camelCase
/// payload (`{ to, templateName/templateId, languageCode/language, templateText/body,
/// orderedParamNames, variables, projectId, whatsAppLogId, ... }`) as well as snake_case
/// aliases, records in-flight send & status store, and returns `{}`.
async fn handle_whatsapp_send(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let request_id = answers::request_id(&headers);
    let body = match answers::express_body(&headers, &raw, &request_id) {
        Ok(b) => b,
        Err(resp) => return resp,
    };

    let Some(to) = body_wire_str(&body, &["to"]) else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "`to` phone number is required",
            &request_id,
        );
    };
    let Some(client) = &state.whatsapp_client else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "WhatsApp is not configured on this server.",
            &request_id,
        );
    };
    let mut access_token = state
        .whatsapp_access_token
        .clone()
        .filter(|t| !t.trim().is_empty());
    let mut phone_number_id = state
        .whatsapp_phone_number_id
        .clone()
        .filter(|p| !p.trim().is_empty());
    if access_token.is_none() || phone_number_id.is_none() {
        if let Some(store) = &state.data_store {
            if let Ok(Some((db_tok, db_pn))) = store.find_server_whatsapp_credentials().await {
                if access_token.is_none() {
                    access_token = Some(db_tok);
                }
                if phone_number_id.is_none() {
                    phone_number_id = Some(db_pn);
                }
            }
        }
    }
    let (Some(access_token), Some(phone_number_id)) = (access_token, phone_number_id) else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "WhatsApp credentials are not configured.",
            &request_id,
        );
    };

    let template_name = body_wire_str(&body, &["templateName", "template_name", "templateId"])
        .unwrap_or_else(|| "oneuptime_alert".to_owned());
    let language_code = body_wire_str(&body, &["languageCode", "language_code", "language"])
        .unwrap_or_else(|| "en_US".to_owned());
    let template_text =
        body_wire_str(&body, &["templateText", "template_text", "body"]).unwrap_or_default();
    let ordered_param_names: Vec<String> = body
        .get("orderedParamNames")
        .or_else(|| body.get("ordered_param_names"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let variables: HashMap<String, String> = body
        .get("variables")
        .or_else(|| body.get("templateVariables"))
        .and_then(Value::as_object)
        .map(|obj| {
            obj.iter()
                .map(|(k, v)| {
                    let s = v
                        .as_str()
                        .map(str::to_owned)
                        .unwrap_or_else(|| v.to_string());
                    (k.clone(), s)
                })
                .collect()
        })
        .unwrap_or_default();
    let project_id =
        body_wire_str(&body, &["projectId", "project_id"]).and_then(|s| Uuid::try_parse(&s).ok());
    let whats_app_log_id = body_wire_str(&body, &["whatsAppLogId", "whats_app_log_id"])
        .and_then(|s| Uuid::try_parse(&s).ok());

    let on_its_way = state.whatsapp_sends.start().await;
    let sent = client
        .send_template_message(
            &access_token,
            &phone_number_id,
            &to,
            &template_name,
            &language_code,
            &template_text,
            &ordered_param_names,
            &variables,
        )
        .await;
    if let Ok(id) = &sent {
        let record = WhatsAppSentRecord {
            message_id: id,
            status: WhatsAppDeliveryStatus::Sent,
            whats_app_log_id,
            project_id,
            to_number: Some(to.as_str()),
            from_number: Some(phone_number_id.as_str()),
            message_text: Some(template_text.as_str()),
        };
        if let Err(error) = state.whatsapp_statuses.record_sent(&record).await {
            tracing::error!(message_id = %id, %error, "Failed to persist sent WhatsApp status");
        }
    }
    state.whatsapp_sends.finish(on_its_way).await;
    match sent {
        Ok(_id) => (StatusCode::OK, Json(json!({}))).into_response(),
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

fn whatsapp_status_age_secs(item: &Value, now_ms: i64) -> Option<i64> {
    let seconds = whatsapp_status_seconds(item.get("timestamp")?)?;
    Some(((now_ms as f64 - seconds * 1_000.0) / 1_000.0).ceil() as i64)
}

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
    secret: Option<String>,
    #[serde(default, alias = "eventType")]
    event_type: Option<String>,
    payload: Value,
}

impl std::fmt::Debug for OutgoingWebhookRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OutgoingWebhookRequest")
            .field("url", &self.url)
            .field("secret", &self.secret.as_ref().map(|_| "[REDACTED]"))
            .field("event_type", &self.event_type)
            .field("payload", &self.payload)
            .finish()
    }
}

/// Resolves the outbound webhook target's IP addresses on the server so caller-supplied
/// `resolved_ips` can never bypass [`SsrfPolicy`] (`#13926`).
async fn resolve_webhook_target_ips(raw_url: &str) -> Result<Vec<IpAddr>, String> {
    let parsed =
        reqwest::Url::parse(raw_url.trim()).map_err(|e| format!("Invalid webhook URL: {e}"))?;
    match parsed.host() {
        Some(url::Host::Ipv4(ip)) => Ok(vec![IpAddr::V4(ip)]),
        Some(url::Host::Ipv6(ip)) => Ok(vec![IpAddr::V6(ip)]),
        Some(url::Host::Domain(domain)) => {
            let port = parsed.port_or_known_default().unwrap_or(443);
            let addrs = tokio::net::lookup_host((domain, port))
                .await
                .map_err(|e| format!("Failed to resolve webhook host `{domain}`: {e}"))?;
            let mut ips = Vec::new();
            for addr in addrs {
                let ip = addr.ip();
                if !ips.contains(&ip) {
                    ips.push(ip);
                }
            }
            if ips.is_empty() {
                return Err(format!(
                    "Webhook host `{domain}` resolved to no IP addresses"
                ));
            }
            Ok(ips)
        }
        None => Err("Webhook URL is missing a host".to_owned()),
    }
}

async fn handle_outgoing_webhook_send(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let request_id = answers::request_id(&headers);
    let body = match answers::express_body(&headers, &raw, &request_id) {
        Ok(b) => b,
        Err(resp) => return resp,
    };
    let req: OutgoingWebhookRequest = match serde_json::from_value(body) {
        Ok(r) => r,
        Err(e) => {
            return answers::exception_answer(
                ExceptionCode::BadDataException,
                &format!("Invalid webhook request: {e}"),
                &request_id,
            );
        }
    };
    let ips = match resolve_webhook_target_ips(&req.url).await {
        Ok(ips) => ips,
        Err(msg) => {
            return answers::exception_answer(ExceptionCode::BadDataException, &msg, &request_id);
        }
    };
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
        Err(e) => {
            answers::exception_answer(ExceptionCode::BadDataException, &e.to_string(), &request_id)
        }
    }
}

// ============================================================================
// Workspace Handlers: Slack & Microsoft Teams / Bot Framework
// ============================================================================

async fn handle_slack_events(body: Bytes) -> Response {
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

async fn handle_slack_actions(_body: Bytes) -> Response {
    (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
}

#[derive(Debug, Deserialize)]
struct SlackSendRequest {
    #[serde(alias = "channelId")]
    channel: String,
    title: String,
    markdown: String,
    #[serde(default, alias = "threadTs")]
    thread_ts: Option<String>,
    #[serde(default, alias = "projectId")]
    project_id: Option<String>,
}

async fn handle_slack_send(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let request_id = answers::request_id(&headers);
    let body = match answers::express_body(&headers, &raw, &request_id) {
        Ok(b) => b,
        Err(resp) => return resp,
    };
    let req: SlackSendRequest = match serde_json::from_value(body) {
        Ok(r) => r,
        Err(e) => {
            return answers::exception_answer(
                ExceptionCode::BadDataException,
                &format!("Invalid Slack send request: {e}"),
                &request_id,
            );
        }
    };
    let Some(slack) = &state.slack_client else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "Slack client is not configured.",
            &request_id,
        );
    };
    let mut auth_token: Option<String> = None;
    if let (Some(store), Some(project_id)) = (&state.data_store, req.project_id.as_deref()) {
        if let Ok(Some(rec)) = store.find_workspace_auth_token(project_id, "Slack").await {
            auth_token = Some(rec.auth_token);
        }
    }
    if auth_token.is_none() {
        auth_token = state
            .slack_bot_token
            .clone()
            .filter(|t| !t.trim().is_empty());
    }
    let Some(auth_token) = auth_token else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "Slack workspace auth token is not configured.",
            &request_id,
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
            &auth_token,
            &req.channel,
            &req.title,
            &built,
            req.thread_ts.as_deref(),
        )
        .await
    {
        Ok(res) => {
            if let (Some(store), Some(_)) = (&state.data_store, &req.project_id) {
                let _ = store
                    .create_workspace_log(&stores::NewWorkspaceLog {
                        project_id: req.project_id,
                        workspace_type: "Slack".to_owned(),
                        channel_id: Some(req.channel),
                        channel_name: None,
                        thread_id: Some(res.ts.clone()),
                        message: req.markdown,
                        status: "Success".to_owned(),
                        status_message: None,
                        user_id: None,
                        incident_id: None,
                        alert_id: None,
                    })
                    .await;
            }
            (StatusCode::OK, Json(res)).into_response()
        }
        Err(e) => provider_failure(&headers, &e),
    }
}

async fn handle_microsoft_bot_messages(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let request_id = answers::request_id(&headers);
    let activity = match answers::express_body(&headers, &raw, &request_id) {
        Ok(b) => b,
        Err(resp) => return resp,
    };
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
    #[serde(default, alias = "serviceUrl")]
    service_url: Option<String>,
    #[serde(alias = "conversationId")]
    conversation_id: String,
    title: String,
    markdown: String,
    buttons: Option<Vec<TeamsCardButton>>,
    #[serde(default, alias = "projectId")]
    project_id: Option<String>,
}

async fn handle_teams_send(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let request_id = answers::request_id(&headers);
    let body = match answers::express_body(&headers, &raw, &request_id) {
        Ok(b) => b,
        Err(resp) => return resp,
    };
    let req: TeamsSendRequest = match serde_json::from_value(body) {
        Ok(r) => r,
        Err(e) => {
            return answers::exception_answer(
                ExceptionCode::BadDataException,
                &format!("Invalid Microsoft Teams send request: {e}"),
                &request_id,
            );
        }
    };
    let Some(teams) = &state.teams_client else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "Microsoft Teams client is not configured.",
            &request_id,
        );
    };
    let mut bot_token: Option<String> = None;
    let mut resolved_service_url = req.service_url.clone();
    if let (Some(store), Some(project_id)) = (&state.data_store, req.project_id.as_deref()) {
        if let Ok(Some(rec)) = store
            .find_workspace_auth_token(project_id, "MicrosoftTeams")
            .await
        {
            bot_token = Some(rec.auth_token);
            if resolved_service_url.is_none() {
                resolved_service_url = rec.service_url;
            }
        }
    }
    if bot_token.is_none() {
        bot_token = state
            .teams_bot_token
            .clone()
            .filter(|t| !t.trim().is_empty());
    }
    let Some(bot_token) = bot_token else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "Microsoft Teams bot token is not configured.",
            &request_id,
        );
    };
    let buttons = req.buttons.unwrap_or_default();
    match teams
        .send_proactive_card(
            resolved_service_url.as_deref(),
            &req.conversation_id,
            &bot_token,
            &req.title,
            &req.markdown,
            &buttons,
        )
        .await
    {
        Ok(res) => {
            if let (Some(store), Some(_)) = (&state.data_store, &req.project_id) {
                let _ = store
                    .create_workspace_log(&stores::NewWorkspaceLog {
                        project_id: req.project_id,
                        workspace_type: "MicrosoftTeams".to_owned(),
                        channel_id: Some(req.conversation_id),
                        channel_name: None,
                        thread_id: Some(res.activity_id.clone()),
                        message: req.markdown,
                        status: "Success".to_owned(),
                        status_message: None,
                        user_id: None,
                        incident_id: None,
                        alert_id: None,
                    })
                    .await;
            }
            (StatusCode::OK, Json(res)).into_response()
        }
        Err(e) => provider_failure(&headers, &e),
    }
}

#[derive(Debug, Deserialize, Serialize)]
struct TeamsWebhookRequest {
    #[serde(alias = "webhookUrl")]
    webhook_url: String,
    title: String,
    markdown: String,
}

async fn handle_teams_webhook(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let request_id = answers::request_id(&headers);
    let body = match answers::express_body(&headers, &raw, &request_id) {
        Ok(b) => b,
        Err(resp) => return resp,
    };
    let req: TeamsWebhookRequest = match serde_json::from_value(body) {
        Ok(r) => r,
        Err(e) => {
            return answers::exception_answer(
                ExceptionCode::BadDataException,
                &format!("Invalid Microsoft Teams webhook request: {e}"),
                &request_id,
            );
        }
    };
    let Some(teams) = &state.teams_client else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "Microsoft Teams client is not configured.",
            &request_id,
        );
    };
    match teams
        .send_incoming_webhook(&req.webhook_url, &req.title, &req.markdown)
        .await
    {
        Ok(()) => (StatusCode::OK, Json(json!({}))).into_response(),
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
            secret: Some("whsec_super_secret_signing_key".into()),
            event_type: Some("incident.created".into()),
            payload: json!({"id": 1}),
        };
        let printed = format!("{req:?}");
        assert!(printed.contains("[REDACTED]"));
        assert!(!printed.contains("whsec_super_secret_signing_key"));
    }
}
