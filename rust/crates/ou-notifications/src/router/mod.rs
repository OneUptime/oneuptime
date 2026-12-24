use crate::email::MailTransport;
use crate::email_service::MailService;
use crate::emails_to_all_users::EmailsToAllUsers;
use crate::messaging_push::{
    ExpoPushClient, TelegramClient, WhatsAppClient, WhatsAppSendsOnTheirWay, WEBHOOK_RETRY_DELAYS,
};
use crate::project_messaging::ProjectSendChecks;
use crate::server_test_sends::SmsDeliveryWait;
use crate::slack::SlackClient;
use crate::teams::{BotFrameworkTokenVerifier, MicrosoftTeamsClient};
use crate::telegram_updates::DEFAULT_VERIFICATION_CODE_EXPIRY_MINUTES;
use crate::voice_sms::{
    rewrite_twilio_public_path, AlternativeTelephonyDispatcher, CallAndSmsGatewayClient,
    TwilioClient,
};
#[cfg(any(test, feature = "testkit"))]
use crate::whatsapp_store::InMemoryWhatsAppStatusStore;
use crate::whatsapp_store::WhatsAppStatusStore;
use crate::workspace_broken_state::BrokenNotice;
use crate::workspace_user_groups::TeamsAppCredentials;
use axum::extract::State;
use axum::http::uri::PathAndQuery;
use axum::http::{header, HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use ou_base_api::AuthResolver;
use ou_cache::{AtomicCacheBackend, CacheBackend};
use ou_config::EnvSource;
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::PgService;
use ou_http_kit::SsrfPolicy;
use ou_security::qs::FORM_FIELD_LIMIT;
use ou_security::{
    ClientIpResolver, ClusterKeyAuthorization, InMemoryRateLimitStore, RateLimitStore,
    SlackAuthorization, WrongClusterKeyLimit,
};
use push_relay::push_relay_routes;
use seen_deliveries::SeenDeliveries;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

pub mod admin_email;
pub mod alt_callbacks;
mod answers;
pub mod auth;
pub mod call_keypad;
mod callback_gateway_handlers;
mod email_event_refusals;
mod email_handlers;
pub mod incoming_call;
mod mattermost_connect;
mod message_senders;
mod messaging_handlers;
mod project_choice;
pub mod project_test_sends;
mod provider_reports;
mod push_relay;
mod seen_deliveries;
mod send_checks;
pub(crate) mod slack_handlers;
mod sms_call_handlers;
pub mod stores;
mod taken_messages;
mod teams_handlers;
pub mod twilio_callbacks;
pub mod user_routes;
mod whatsapp_admin;
mod whatsapp_reports;
mod workspace_common;

pub use admin_email::{AuthResolverSessions, RequestSession, RequestSessions};
pub use alt_callbacks::{
    alt_provider_status_callback_url, is_valid_aws_sns_subscribe_url, map_aws_sms_status,
    map_azure_sms_status, map_plivo_call_status, map_plivo_sms_status, map_sinch_dice_outcome,
    map_sinch_sms_status, map_sip_voice_gateway_outcome, map_telnyx_call_status,
    map_telnyx_sms_status, map_vonage_call_status, map_vonage_sms_status,
    parse_custom_provider_config, parse_telephony_provider_kind,
    project_call_sms_config_to_alternative_config, provider_kind_db_name,
    verify_sinch_voice_callback_signature, verify_telnyx_webhook_signature,
    verify_vonage_webhook_jwt, AltProviderCallbackSecrets, SinchVoiceAppSecret,
};
pub use call_keypad::{
    ask_again_twiml, keypad_answer_text, read_wrong_key_count, say_twiml,
    sign_on_call_keypad_token, verify_on_call_keypad_token, CacheKeypadReplayGuard,
    CallKeypadHandler, CallKeypadPrompt, InMemoryKeypadReplayGuard, KeypadPressRequest,
    KeypadPressResponse, KeypadReplayGuard, PgCallKeypadHandler, StandaloneCallKeypadHandler,
    VerifiedKeypadToken, CALL_NOT_ACKNOWLEDGED_SENTENCE, CALL_WRONG_KEY_ASKS,
    CALL_WRONG_KEY_SENTENCE, KEYPAD_ACKNOWLEDGED_STATUS_MESSAGE, KEYPAD_TOKEN_EXPIRES_IN_SECONDS,
    KEYPAD_TOKEN_PURPOSE,
};
pub use email_handlers::is_valid_aws_sns_cert_url;
pub use incoming_call::{
    generate_greeting_and_dial_twiml, generate_hangup_twiml, incoming_call_policy_repeats_allowed,
    incoming_call_ring_seconds, GreetingSpeech, IncomingCallEscalationRuleRecord,
    IncomingCallLogItemPatch, IncomingCallLogItemRecord, IncomingCallLogPatch,
    IncomingCallLogRecord, IncomingCallPolicyRecord, IncomingCallResponder, IncomingCallStore,
    NewIncomingCallLog, NewIncomingCallLogItem, PgIncomingCallStore,
    DEFAULT_INCOMING_CALL_GREETING_MESSAGE, DEFAULT_INCOMING_CALL_NO_ANSWER_MESSAGE,
    DEFAULT_INCOMING_CALL_NO_ONE_AVAILABLE_MESSAGE, INCOMING_CALL_NEXT_ENGINEER_MESSAGE,
    INCOMING_CALL_POLICY_OFF_MESSAGE,
};
pub use mattermost_connect::connect_prompt_in_mattermost;
pub use push_relay::{
    read_push_relay_server_enabled, PushRelayRateLimits, RelayRateLimiter, RelayRouteRateLimit,
    MAX_EXPO_PUSH_RECEIPT_IDS_PER_REQUEST, PUSH_RELAY_NOT_SERVED_MESSAGE,
    RELAY_RATE_LIMITER_MAX_ENTRIES, RELAY_RATE_LIMIT_PER_ADDRESS,
};
pub use stores::{
    CallLogCallbackRecord, ClaimedTelegramRow, EmailDeliveryEventKind, GlobalTelegramConfig,
    GlobalWhatsAppConfig, NewCallLog, NewSmsLog, NewWorkspaceLog, NotificationDataStore,
    PgNotificationDataStore, ProjectCallSmsConfigRecord, SmsLogCallbackRecord, UserContactRecord,
    UserPushDeviceRecord, WorkspaceAuthTokenRecord,
};
pub use twilio_callbacks::{
    TwilioSigner, TwilioStatusCallback, TwilioStatusCallbackChecks, TwilioStatusCallbackRequest,
};
pub use workspace_common::{add_private_note, CHAT_AI_NOT_AVAILABLE};

use callback_gateway_handlers::{
    handle_call_amd_callback, handle_call_and_sms_gateway_send, handle_call_and_sms_gateway_test,
    handle_call_status_callback_per_log, handle_gateway_status_callback_per_log,
    handle_incoming_call_webhook, handle_sms_status_callback_per_log,
    handle_twilio_status_callback,
};
use email_handlers::{handle_email_events, handle_email_send};
use messaging_handlers::{
    handle_outgoing_webhook_send, handle_server_aws_identity, handle_slack_send, handle_teams_send,
    handle_teams_webhook, handle_telegram_connect, handle_telegram_register_webhook,
    handle_telegram_send, handle_telegram_test, handle_telegram_verify_bot,
    handle_telegram_webhook, handle_telegram_webhook_info, handle_whatsapp_send,
    handle_whatsapp_webhook_event, handle_whatsapp_webhook_verify,
};
use sms_call_handlers::{
    handle_call_gather_input, handle_call_gather_input_path, handle_call_make, handle_call_twiml,
    handle_sms_send,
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
    /// Where a master admin's emails to every user are written down.
    pub emails_to_all_users: Option<EmailsToAllUsers>,
    pub mail_transport: Option<Arc<dyn MailTransport>>,
    pub smtp_test_transport: Option<Arc<dyn MailTransport>>,
    pub twilio_client: Option<Arc<TwilioClient>>,
    pub twilio_webhook_auth_token: Option<String>,
    pub twilio_callback_token: Option<String>,
    pub twilio_public_base_url: String,
    /// The certificates of custom domains are issued here, and not left to a proxy: a status
    /// page is read at its domain once that has one.
    pub issues_free_custom_domain_certificates: bool,
    /// Checks Twilio's SMS status, call status and answering machine callbacks against the
    /// accounts their messages and calls went out on, and logs and counts each refusal for
    /// OneUptime Health (`findTwilioAccountThatSigned`, `TwilioCallbackRefusalLog`,
    /// `TwilioCallbackHealth`). Without it, a callback signed with any of the candidate auth
    /// tokens is accepted, and nothing is counted.
    pub twilio_status_callback_checks: Option<Arc<dyn TwilioStatusCallbackChecks>>,
    /// The address that stands in for a provider's own when it is asked with a project's account,
    /// in tests: Twilio's, and for the phone numbers of incoming calls every provider's.
    pub twilio_api_base_url_override: Option<String>,
    /// The address that stands in for Amazon SNS's when a subscription is confirmed, in tests.
    pub aws_sns_base_url_override: Option<String>,
    /// How long the server's test SMS waits for Twilio to say how it ended.
    pub sms_delivery_wait: SmsDeliveryWait,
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
    /// What answers a key pressed on another provider's call as a key pressed on Twilio's is
    /// answered, once the server fills it ([`with_pg_stores`](Self::with_pg_stores) hands it to
    /// the store).
    pub keypad_answers: crate::on_call_answers::OnCallKeypadAnswersRelay,
    /// The incidents domain's on-call duty, once the server fills it: whom an incoming call to
    /// an on-call schedule rings.
    pub on_call_duty: crate::on_call_duty::OnCallDutyRelay,
    /// The incidents domain's pages, once the server fills it: what "page @nawaz" in a chat
    /// pages people with.
    pub on_call_pages: crate::on_call_pages::OnCallPagesRelay,
    /// Optional AWS account root ARN for `GET /smtp-config/aws-role-setup`.
    pub server_aws_trusted_principal_arn: Option<String>,
    pub gateway_client: Option<Arc<CallAndSmsGatewayClient>>,
    /// Multi-provider dispatcher for non-Twilio SMS & Voice providers (`#14109`).
    pub alternative_dispatcher: Arc<AlternativeTelephonyDispatcher>,
    /// Server-level webhook verification secrets for non-Twilio provider callbacks (`#14109`).
    pub alt_callback_secrets: alt_callbacks::AltProviderCallbackSecrets,
    pub telegram_client: Option<Arc<TelegramClient>>,
    /// Optional server-level Telegram bot token used when `/telegram/send` omits `bot_token`.
    pub telegram_bot_token: Option<String>,
    pub telegram_webhook_secret: Option<String>,
    /// Where the Telegram bot's `/start` attempts are counted (`VerificationCodeRateLimit`):
    /// in the process, or the shared store [`Self::with_shared_rate_limit_store`] wires.
    pub verification_rate_limit_store: Arc<dyn RateLimitStore>,
    /// How long a Telegram verification link lasts (`NOTIFICATION_VERIFICATION_CODE_EXPIRY_MINUTES`).
    pub verification_code_expiry_minutes: i64,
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
    /// What tells a project's owners and admins that Slack uninstalled the app or revoked its
    /// bot's token, and so their connection stopped working (`WorkspaceBrokenState`, #12939): the
    /// Dashboard the email links to, at the server's `HOST` by default, and the mail service it
    /// is sent with - [`Self::mail_service`] when it names none.
    pub broken_notice: BrokenNotice,
    /// Incoming Slack webhook URL told of 👍/👎 feedback on OneUptime AI answers in Microsoft Teams
    /// (`NOTIFICATION_SLACK_WEBHOOK_ON_AI_FEEDBACK`, #14691).
    pub notification_slack_webhook_on_ai_feedback: Option<String>,
    pub teams_client: Option<Arc<MicrosoftTeamsClient>>,
    /// Server-side Microsoft Teams bot token fallback used when no per-project
    /// `WorkspaceProjectAuthToken` is loaded from `data_store` (`#13926`).
    pub teams_bot_token: Option<String>,
    /// The Microsoft Teams app this server is configured with: what the bot signs in with to
    /// answer a press of a card's button in the conversation it was pressed in (else
    /// [`Self::teams_bot_token`]).
    pub teams_app: TeamsAppCredentials,
    pub bot_verifier: Option<Arc<BotFrameworkTokenVerifier>>,
    /// The installation's token signing key (`TokenSigningKey.get`), which a playbook step's
    /// approval buttons are signed under (a key derived from it for them alone). Without it no
    /// press of them is read.
    pub token_signing_key: Option<String>,
    /// What decides a press of a playbook step's Approve, Approve Some… or Reject: the Security
    /// product's own decision, as the member who pressed. Without it a press is answered that it
    /// could not be checked.
    pub playbook_approvals: Option<Arc<dyn crate::playbook_approval::PlaybookApprovalPresses>>,
    /// What decides a press of a public note's Approve or Reject: what its page decides with.
    /// Without it a press is answered to try again.
    pub public_note_approvals:
        Option<Arc<dyn crate::public_note_approval::PublicNoteApprovalPresses>>,
    /// What decides a press of a proposed AI fix's Review and approve, Approve and run, or
    /// Dismiss in Slack and Microsoft Teams (`WorkspaceRemediationActions`, `#15545`).
    pub remediation_approvals:
        Option<Arc<dyn crate::remediation_approval::RemediationApprovalPresses>>,
    /// What decides a press of Approve or Dismiss on a workflow's request for approval: what the
    /// Dashboard decides with. Without it a press is answered to try again.
    pub workflow_approvals: Option<Arc<dyn crate::workflow_approval::WorkflowApprovalPresses>>,
    /// Pluggable OneUptime AI responder for Slack (`/oneuptime ask`, `@mention`, DM) and
    /// Microsoft Teams (`personal` chat, `groupChat`, `channel` mention) questions (`#15091`).
    pub chat_ai: Option<Arc<dyn crate::chat_ai::ChatAiAnswerer>>,
    /// Installation product name shown in chat AI notices (defaults to `"OneUptime"`).
    pub product_name: Option<String>,
    /// The cache the installation's servers share: which project a conversation is about, which
    /// deliveries were taken, and what a call through Azure says once it is answered.
    pub cache: Option<Arc<dyn CacheBackend>>,
    /// The messages Microsoft Teams delivered, each answered once.
    pub seen_teams_messages: SeenDeliveries,
    /// The people and channels in Slack that were said hello to, and the messages that were
    /// answered.
    pub seen_slack_events: SeenDeliveries,
    /// Which messages are being saved as notes right now, so that two people reacting to one at
    /// once save it once: all the servers of an installation share it.
    pub note_claims: Option<Arc<dyn AtomicCacheBackend>>,
    /// The calls Azure said were answered, each spoken to once.
    pub answered_azure_calls: SeenDeliveries,
    pub email_event_secrets: EmailEventSecrets,
    /// The events the email providers sent, each recorded once.
    pub seen_email_events: SeenDeliveries,
    pub webhook_ssrf_policy: SsrfPolicy,
    pub webhook_retry_delays: [Duration; 2],
    /// Asks AWS which identity the server signs in as (`GET /server-aws-identity`).
    pub server_aws_identity: crate::server_aws_identity::ServerAwsIdentityCheck,
    /// What the internal send routes hold a message for a project to before it goes out - a
    /// master admin's block, the project's switch for a paid channel, its balance where the
    /// server bills - and the charge once one went out on the server's account, as Node's
    /// senders made them (#15518). Without them (a test's router) nothing is held back or paid.
    pub project_sends: Option<Arc<ProjectSendChecks>>,
    /// Server-wide product switches (`ServerProducts`, #6815) for refusing routes whose product
    /// is turned off (`ProductKey::OnCall`, `ProductKey::StatusPages`). Automatically wired by
    /// [`Self::with_pg_stores`] and overridable with [`Self::with_server_products`].
    pub server_products: Option<ServerProducts>,
}

impl std::fmt::Debug for NotificationRouterState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NotificationRouterState")
            .field("has_mail_service", &self.mail_service.is_some())
            .field("has_request_sessions", &self.request_sessions.is_some())
            .field("has_auth_resolver", &self.auth_resolver.is_some())
            .field(
                "has_emails_to_all_users",
                &self.emails_to_all_users.is_some(),
            )
            .field("has_mail_transport", &self.mail_transport.is_some())
            .field("has_twilio_client", &self.twilio_client.is_some())
            .field(
                "has_twilio_status_callback_checks",
                &self.twilio_status_callback_checks.is_some(),
            )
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
            .field("broken_notice", &self.broken_notice)
            .field("has_teams_client", &self.teams_client.is_some())
            .field("has_bot_verifier", &self.bot_verifier.is_some())
            .field("teams_app", &self.teams_app)
            .field("has_token_signing_key", &self.token_signing_key.is_some())
            .field("has_playbook_approvals", &self.playbook_approvals.is_some())
            .field(
                "has_public_note_approvals",
                &self.public_note_approvals.is_some(),
            )
            .field(
                "has_remediation_approvals",
                &self.remediation_approvals.is_some(),
            )
            .field("has_workflow_approvals", &self.workflow_approvals.is_some())
            .field("has_chat_ai", &self.chat_ai.is_some())
            .field("product_name", &self.product_name)
            .field("has_cache", &self.cache.is_some())
            .field("has_project_sends", &self.project_sends.is_some())
            .field("has_server_products", &self.server_products.is_some())
            .finish()
    }
}

#[cfg(any(test, feature = "testkit"))]
impl Default for NotificationRouterState {
    /// A state for tests. Its test SMS does not wait to hear how it ended.
    fn default() -> Self {
        Self {
            sms_delivery_wait: SmsDeliveryWait {
                for_at_most: Duration::ZERO,
                ..SmsDeliveryWait::default()
            },
            ..Self::with_whatsapp_statuses(Arc::new(InMemoryWhatsAppStatusStore::new()))
        }
    }
}

impl NotificationRouterState {
    /// Creates a `NotificationRouterState` backed by an explicit [`WhatsAppStatusStore`]
    /// (for production servers, [`crate::PgWhatsAppStatusStore`]).
    pub fn with_whatsapp_statuses(whatsapp_statuses: Arc<dyn WhatsAppStatusStore>) -> Self {
        Self {
            mail_service: None,
            request_sessions: None,
            auth_resolver: None,
            emails_to_all_users: None,
            mail_transport: None,
            smtp_test_transport: None,
            twilio_client: None,
            twilio_webhook_auth_token: None,
            twilio_callback_token: None,
            twilio_public_base_url: "https://oneuptime.local".to_owned(),
            issues_free_custom_domain_certificates: false,
            twilio_status_callback_checks: None,
            twilio_api_base_url_override: None,
            aws_sns_base_url_override: None,
            sms_delivery_wait: SmsDeliveryWait::default(),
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
            keypad_answers: crate::on_call_answers::OnCallKeypadAnswersRelay::default(),
            on_call_duty: crate::on_call_duty::OnCallDutyRelay::default(),
            on_call_pages: crate::on_call_pages::OnCallPagesRelay::default(),
            server_aws_trusted_principal_arn: None,
            gateway_client: None,
            alternative_dispatcher: Arc::new(AlternativeTelephonyDispatcher::new()),
            alt_callback_secrets: alt_callbacks::AltProviderCallbackSecrets::default(),
            telegram_client: None,
            telegram_bot_token: None,
            telegram_webhook_secret: None,
            verification_rate_limit_store: Arc::new(InMemoryRateLimitStore::new()),
            verification_code_expiry_minutes: DEFAULT_VERIFICATION_CODE_EXPIRY_MINUTES,
            whatsapp_client: None,
            whatsapp_access_token: None,
            whatsapp_phone_number_id: None,
            whatsapp_app_secret: None,
            whatsapp_verify_token: None,
            whatsapp_statuses,
            whatsapp_sends: WhatsAppSendsOnTheirWay::default(),
            expo_client: None,
            push_relay_server_enabled: false,
            push_relay_rate_limits: PushRelayRateLimits::default(),
            client_ip_resolver: ClientIpResolver::default(),
            expo_send_timeout: Duration::from_secs(30),
            expo_receipts_timeout: Duration::from_secs(30),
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
            broken_notice: BrokenNotice::from_env(
                &EnvSource::from_process_env().unwrap_or_default(),
            ),
            notification_slack_webhook_on_ai_feedback: None,
            teams_client: None,
            teams_bot_token: None,
            teams_app: TeamsAppCredentials::default(),
            bot_verifier: None,
            token_signing_key: None,
            playbook_approvals: None,
            public_note_approvals: None,
            remediation_approvals: None,
            workflow_approvals: None,
            chat_ai: None,
            product_name: None,
            cache: None,
            seen_teams_messages: SeenDeliveries::default(),
            seen_slack_events: SeenDeliveries::default(),
            note_claims: None,
            answered_azure_calls: SeenDeliveries::default(),
            email_event_secrets: EmailEventSecrets::default(),
            seen_email_events: SeenDeliveries::default(),
            webhook_ssrf_policy: crate::custom_channel::webhook_ssrf_policy_from_process_env(),
            webhook_retry_delays: WEBHOOK_RETRY_DELAYS,
            server_aws_identity: crate::server_aws_identity::ServerAwsIdentityCheck::default(),
            project_sends: None,
            server_products: None,
        }
    }

    /// Configures a shared [`RateLimitStore`] (such as a Valkey-backed
    /// [`ou_security::CacheRateLimitStore`]) for `cluster_key` wrong-key limiting,
    /// `slack_replay_store`, `verification_rate_limit_store`, and `push_relay_rate_limits`.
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
        self.verification_rate_limit_store = Arc::clone(&store);
        self.push_relay_rate_limits = PushRelayRateLimits::with_rate_limit_store(store);
        self
    }

    /// Configures a shared [`RateLimitStore`] with a custom key prefix for `push_relay_rate_limits`
    /// while also wiring `cluster_key`, `slack_replay_store`, and `verification_rate_limit_store`
    /// to the same store.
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
        self.verification_rate_limit_store = Arc::clone(&store);
        self.push_relay_rate_limits =
            PushRelayRateLimits::with_rate_limit_store_and_prefix(store, push_relay_key_prefix);
        self
    }

    /// Wires server-wide product switches (`ServerProducts`) used to refuse routes whose product
    /// is disabled (`ProductKey::OnCall`, `ProductKey::StatusPages`).
    #[must_use]
    pub fn with_server_products(mut self, products: ServerProducts) -> Self {
        self.server_products = Some(products);
        self
    }

    /// Wires both `request_sessions` and `auth_resolver` to an [`ou_base_api::AuthResolver`]
    /// so master-admin and project-member notification routes verify real signed-in callers.
    pub fn with_auth_resolver(mut self, resolver: Arc<dyn AuthResolver>) -> Self {
        self.request_sessions = Some(Arc::new(AuthResolverSessions::new(Arc::clone(&resolver))));
        self.auth_resolver = Some(resolver);
        self
    }

    /// Holds every message the internal send routes send for a project to `checks`, and pays
    /// for one that went out on the server's account with them (#15518).
    #[must_use]
    pub fn with_project_send_checks(mut self, checks: ProjectSendChecks) -> Self {
        self.project_sends = Some(Arc::new(checks));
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
            stores::PgNotificationDataStore::new(pool.clone(), Arc::clone(&service))
                .with_keypad_answers(self.keypad_answers.clone()),
        );
        let incoming_store: Arc<dyn incoming_call::IncomingCallStore> = Arc::new(
            incoming_call::PgIncomingCallStore::new(pool.clone(), Arc::clone(&data_store))
                .with_on_call_duty(self.on_call_duty.clone()),
        );
        let replay_guard: Arc<dyn call_keypad::KeypadReplayGuard> = match keypad_replay_cache {
            Some(cache) => {
                if self.cache.is_none() {
                    self.cache = Some(Arc::clone(&cache));
                }
                Arc::new(call_keypad::CacheKeypadReplayGuard::new(cache, ""))
            }
            None => Arc::new(call_keypad::InMemoryKeypadReplayGuard::new()),
        };
        self.emails_to_all_users = Some(EmailsToAllUsers::new(pool.clone()));
        let keypad: Arc<dyn call_keypad::CallKeypadHandler> = Arc::new(
            call_keypad::PgCallKeypadHandler::new(pool, Arc::clone(&data_store), replay_guard)
                .with_keypad_answers(self.keypad_answers.clone()),
        );
        if self.server_products.is_none() {
            let env = EnvSource::from_process_env().unwrap_or_default();
            let mut warnings = Vec::new();
            self.server_products = Some(ServerProducts::from_env(service, &env, &mut warnings));
        }
        // The SMPP sessions it binds write their SMSCs' delivery receipts to the SMS log.
        let mut dispatcher = (*self.alternative_dispatcher)
            .clone()
            .with_smpp_receipts(Arc::new(alt_callbacks::StoreSmppReceipts::new(Arc::clone(
                &data_store,
            ))));
        if let Some(cache) = &self.cache {
            dispatcher = dispatcher.with_cache(Arc::clone(cache));
        }
        self.alternative_dispatcher = Arc::new(dispatcher);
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
    ou_crypto::constant_time_eq_bytes(a.as_bytes(), b.as_bytes())
}

pub(crate) fn parse_form_params(body: &[u8]) -> BTreeMap<String, Vec<String>> {
    let mut map: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (k, v) in url::form_urlencoded::parse(body).take(FORM_FIELD_LIMIT) {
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
        .route(
            "/api/admin/email/sent-to-all-users",
            get(admin_email::handle_sent_to_all_users),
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
            "/call/amd-callback/{call_log_id}/{token}",
            post(handle_call_amd_callback),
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
            "/call/pressed-key/{call_log_id}/{token}",
            post(alt_callbacks::handle_pressed_key),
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
            "/call-and-sms-gateway/status-callback/{channel}/{log_id}/{token}",
            post(handle_gateway_status_callback_per_log),
        )
        // Incoming call policy routing (#13925).
        .route(
            "/incoming-call/voice",
            post(incoming_call::handle_incoming_call_voice),
        )
        .route(
            "/incoming-call/ended",
            post(incoming_call::handle_incoming_call_ended),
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
        // Send Test SMS and Send Test Call on a project's own configuration.
        .route("/sms/test", post(project_test_sends::handle_sms_test))
        .route("/call/test", post(project_test_sends::handle_call_test))
        .route("/telegram/webhook", post(handle_telegram_webhook))
        .route("/telegram/connect", post(handle_telegram_connect))
        // Master admins only, never a key: which AWS identity the server signs in as.
        .route("/server-aws-identity", get(handle_server_aws_identity))
        .route("/telegram/verify-bot", post(handle_telegram_verify_bot))
        .route(
            "/telegram/register-webhook",
            post(handle_telegram_register_webhook),
        )
        .route("/telegram/webhook-info", post(handle_telegram_webhook_info))
        .route("/telegram/test", post(handle_telegram_test))
        .route(
            "/whatsapp/webhook",
            get(handle_whatsapp_webhook_verify).post(handle_whatsapp_webhook_event),
        )
        // Settings > WhatsApp in the Admin Dashboard, for master admins.
        .route("/whatsapp/connect", post(whatsapp_admin::handle_connect))
        .route(
            "/whatsapp/verify-connection",
            post(whatsapp_admin::handle_verify_connection),
        )
        .route(
            "/whatsapp/generate-webhook-token",
            post(whatsapp_admin::handle_generate_webhook_token),
        )
        .route(
            "/whatsapp/templates-status",
            post(whatsapp_admin::handle_templates_status),
        )
        .route("/whatsapp/test", post(whatsapp_admin::handle_test))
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
pub(super) async fn require_cluster_key(
    State(state): State<Arc<NotificationRouterState>>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    Arc::clone(&state.cluster_key)
        .authorize_request(request, next)
        .await
}

fn workspace_routes(state: &Arc<NotificationRouterState>) -> Router<Arc<NotificationRouterState>> {
    // Each request whose signature was checked says how the server's Slack
    // app fares (#12944), for OneUptime Health.
    let slack_auth = Arc::new(
        SlackAuthorization::new(
            state.slack_signing_secret.clone(),
            Arc::clone(&state.slack_replay_store),
        )
        .with_outcome_hook(Arc::new(|is_accepted, content_type, raw_body| {
            let _ = crate::workspace_app_outcomes::slack_request_checked(
                is_accepted,
                content_type,
                raw_body,
            );
        })),
    );
    let slack_webhooks = Router::new()
        .route(
            "/api/slack/events",
            post(slack_handlers::handle_slack_events),
        )
        .route(
            "/api/slack/actions",
            post(slack_handlers::handle_slack_actions),
        )
        .route(
            "/api/slack/interactive",
            post(slack_handlers::handle_slack_actions),
        )
        .route(
            "/api/slack/command",
            post(slack_handlers::handle_slack_command),
        )
        .route(
            "/api/slack/options-load",
            post(slack_handlers::handle_slack_options_load),
        )
        .route_layer(axum::middleware::from_fn_with_state(
            slack_auth,
            require_slack_authorization,
        ));
    let open = Router::new()
        .route(
            "/api/microsoft-bot/messages",
            get(teams_handlers::handle_microsoft_bot_messages_get)
                .post(teams_handlers::handle_microsoft_bot_messages),
        )
        .route(
            "/api/microsoft-bot/test",
            get(teams_handlers::handle_microsoft_bot_test),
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

pub(super) async fn require_slack_authorization(
    State(auth): State<Arc<SlackAuthorization>>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    auth.authorize_request(request, next).await
}

/// A provider that failed to take a message, as Node answers an `Error` it does not
/// explain (`next(err)`): `500` and the request's reference, the provider's own words
/// kept to the log.
pub(super) fn provider_failure(headers: &HeaderMap, error: &dyn std::fmt::Display) -> Response {
    tracing::error!("Notification provider failed: {error}");
    answers::unexplained_answer(&answers::request_id(headers))
}

/// Unwraps a OneUptime wire-serialized scalar (`{"_type": "...", "value": "..."}`) or plain string.
pub(super) fn unwrap_wire_string(value: Option<&Value>) -> Option<String> {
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

pub(super) fn body_wire_str(body: &Value, keys: &[&str]) -> Option<String> {
    let obj = body.as_object()?;
    for key in keys {
        if let Some(s) = unwrap_wire_string(obj.get(*key)) {
            return Some(s);
        }
    }
    None
}
