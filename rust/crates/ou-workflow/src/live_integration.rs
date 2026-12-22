//! Live [`IntegrationBackend`] delivering real workflow integration steps (Email, SMS, Voice
//! Call, Slack, Microsoft Teams, Discord, Telegram, Mattermost, and signed Outgoing Webhooks)
//! via `ou-notifications` and `ou-http-kit` with SSRF protection and IP pinning.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use chrono::Utc;
use http::header::CONTENT_TYPE;
use http::{HeaderMap, HeaderValue, Method};
use ou_config::EnvSource;
use ou_crypto::decrypt_with_rotation;
use ou_delivery_ledger::{reason, DeliveryChannel, DeliveryDispatch, DeliveryProvider};
use ou_http_kit::{send_pinned_request_direct, RetryConfig, SsrfPolicy};
use ou_notifications::custom_channel::webhook_ssrf_policy_from_process_env;
use ou_notifications::email::{
    EmailMessage, MailTransport, SmtpAuth, SmtpRetries, SmtpTimeouts, SmtpTlsMode, SmtpTransport,
};
use ou_notifications::email_service::{EmailSendOptions, MailService, OutgoingEmail};
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::messaging_push::{
    is_valid_discord_webhook_url, send_signed_webhook, TelegramClient, TelegramMessage,
};
use ou_notifications::project_messaging::{PaidMessagingChannel, ProjectSendChecks, SendHeld};
use ou_notifications::slack::{
    build_slack_blocks, is_valid_slack_incoming_webhook_url, SlackBlockInput, SlackClient,
};
use ou_notifications::teams::{
    is_valid_teams_incoming_webhook_url, MicrosoftTeamsClient, MicrosoftTeamsCloud,
};
use ou_notifications::voice_sms::{
    build_call_and_sms_gateway_payload, telephony_failure_reason, CallAndSmsGatewayClient,
    CallAndSmsGatewayEvent, GatewayPayloadInput, TwilioClient, TwimlStep,
};
use ou_sandbox::DnsLookup;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use url::Url;
use uuid::Uuid;

use crate::components::{
    default_dns_lookup, ComponentRunContext, ComponentRunOutcome, IntegrationBackend,
};
use crate::domain_steps::{
    run_ai_generate_text, run_on_call_page_step, run_runbook_step, AiTextBackend,
    OnCallPageBackend, RunbookStartBackend,
};
use crate::from_another_tool::{run_from_another_tool, FromAnotherToolKind};
use crate::irc::{run_irc_send_message, IrcTlsConnector, RustlsIrcTlsConnector};
use crate::openstack_fix::{run_openstack_propose_fix, OpenStackFixProposer};
use crate::production_verify::{run_verify_production_health, ProductionHealthReader};
use crate::record_files::{run_get_attachments_from_record, run_get_files_from_markdown};
use crate::types::WorkflowError;
use crate::zabbix::run_zabbix_update_problem;

/// Maximum Discord webhook message length (Discord API hard limit).
pub const DISCORD_MAX_MESSAGE_CHARS: usize = 2_000;
/// Maximum Mattermost webhook message length (Mattermost API hard limit).
pub const MATTERMOST_MAX_MESSAGE_CHARS: usize = 16_383;

/// Saved project workspace OAuth record loaded from `"WorkspaceProjectAuthToken"`.
#[derive(Debug, Clone)]
pub struct WorkspaceAuthRecord {
    /// Bot / OAuth bearer token.
    pub auth_token: String,
    /// Optional workspace metadata JSON (`teamId`, `serviceUrl`, `availableTeams`, etc.).
    pub misc_data: Option<Value>,
}

/// Server-side loader for a project's saved `WorkspaceProjectAuthToken` (Slack / Microsoft Teams),
/// ensuring connected workspace credentials are loaded from the database rather than caller args
/// (Wave 2 handoff `#13926`).
#[async_trait]
pub trait WorkspaceAuthLoader: Send + Sync {
    /// Returns the saved OAuth bot token for `(project_id, workspace_type)` if connected.
    async fn load_auth_token(
        &self,
        project_id: &str,
        workspace_type: &str,
    ) -> Result<Option<String>, WorkflowError>;

    /// Returns the saved OAuth bot token and `miscData` for `(project_id, workspace_type)`.
    async fn load_auth_record(
        &self,
        project_id: &str,
        workspace_type: &str,
    ) -> Result<Option<WorkspaceAuthRecord>, WorkflowError> {
        Ok(self
            .load_auth_token(project_id, workspace_type)
            .await?
            .map(|auth_token| WorkspaceAuthRecord {
                auth_token,
                misc_data: None,
            }))
    }
}

/// PostgreSQL-backed [`WorkspaceAuthLoader`] querying `"WorkspaceProjectAuthToken"`
/// and decrypting `authToken` via `ou_crypto::decrypt_with_rotation` (`#14449` F2).
#[derive(Clone)]
pub struct PgWorkspaceAuthLoader {
    pool: PgPool,
    encryption_secret: Option<String>,
    previous_encryption_secret: Option<String>,
}

impl fmt::Debug for PgWorkspaceAuthLoader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgWorkspaceAuthLoader")
            .field("has_encryption_secret", &self.encryption_secret.is_some())
            .finish_non_exhaustive()
    }
}

impl PgWorkspaceAuthLoader {
    /// Creates a new PostgreSQL workspace auth loader, reading `ENCRYPTION_SECRET`
    /// and `ENCRYPTION_SECRET_PREVIOUS` from the process environment when present.
    pub fn new(pool: PgPool) -> Self {
        // Through `EnvSource`, so a key read from `ENCRYPTION_SECRET_FILE` is
        // the key, as it is everywhere else.
        let env = EnvSource::from_process_env().unwrap_or_default();
        Self {
            pool,
            encryption_secret: env.encryption_secret(),
            previous_encryption_secret: env.previous_encryption_secret(),
        }
    }

    /// Configures explicit encryption secrets used to decrypt `WorkspaceProjectAuthToken.authToken`.
    #[must_use]
    pub fn with_secrets(
        mut self,
        encryption_secret: impl Into<String>,
        previous_encryption_secret: Option<String>,
    ) -> Self {
        let sec = encryption_secret.into();
        self.encryption_secret = (!sec.trim().is_empty()).then_some(sec);
        self.previous_encryption_secret = previous_encryption_secret
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        self
    }

    fn decrypt_token(&self, raw: Option<String>) -> Option<String> {
        let raw = raw?;
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        let plain = match self.encryption_secret.as_deref() {
            Some(sec) => {
                decrypt_with_rotation(trimmed, sec, self.previous_encryption_secret.as_deref())
                    .unwrap_or_else(|_| trimmed.to_owned())
            }
            None => trimmed.to_owned(),
        };
        let cleaned = plain.trim().to_owned();
        (!cleaned.is_empty()).then_some(cleaned)
    }
}

#[async_trait]
impl WorkspaceAuthLoader for PgWorkspaceAuthLoader {
    async fn load_auth_token(
        &self,
        project_id: &str,
        workspace_type: &str,
    ) -> Result<Option<String>, WorkflowError> {
        let Ok(project_uuid) = Uuid::parse_str(project_id.trim()) else {
            return Ok(None);
        };
        let row: Option<(Option<String>,)> = sqlx::query_as(
            "SELECT \"authToken\" FROM \"WorkspaceProjectAuthToken\" \
             WHERE \"projectId\" = $1 AND \"workspaceType\" = $2 AND \"deletedAt\" IS NULL \
             ORDER BY \"createdAt\" DESC LIMIT 1",
        )
        .bind(project_uuid)
        .bind(workspace_type)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| WorkflowError::Internal(format!("Workspace auth lookup failed: {e}")))?;
        Ok(self.decrypt_token(row.and_then(|(tok,)| tok)))
    }
    async fn load_auth_record(
        &self,
        project_id: &str,
        workspace_type: &str,
    ) -> Result<Option<WorkspaceAuthRecord>, WorkflowError> {
        let Ok(project_uuid) = Uuid::parse_str(project_id.trim()) else {
            return Ok(None);
        };
        let row: Option<(Option<String>, Option<Value>)> = sqlx::query_as(
            "SELECT \"authToken\", \"miscData\" FROM \"WorkspaceProjectAuthToken\" \
             WHERE \"projectId\" = $1 AND \"workspaceType\" = $2 AND \"deletedAt\" IS NULL \
             ORDER BY \"createdAt\" DESC LIMIT 1",
        )
        .bind(project_uuid)
        .bind(workspace_type)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| WorkflowError::Internal(format!("Workspace auth lookup failed: {e}")))?;
        Ok(row.and_then(|(tok, misc_data)| {
            let auth_token = self.decrypt_token(tok)?;
            Some(WorkspaceAuthRecord {
                auth_token,
                misc_data,
            })
        }))
    }
}

/// Production [`IntegrationBackend`] executing real outbound Email, SMS, Voice Call, Slack,
/// Microsoft Teams, Discord, Telegram, Mattermost, IRC, Zabbix, OpenStack, On-Call Paging,
/// Runbooks, AI Generation, Production Health Verification, Record Files/Attachments,
/// External-Tool Incident/Alert Sync, and Webhook workflow steps with SSRF checks.
#[derive(Clone)]
pub struct LiveIntegrationBackend {
    /// Optional default mail transport used when a `send-email` step omits `smtp-host`.
    mail_transport: Option<Arc<dyn MailTransport>>,
    /// Optional server [`MailService`] used by `request-approval-notify` (`email:` targets)
    /// so approval emails use the project/server mail settings and enforce `Project.isBlocked`.
    mail_service: Option<Arc<MailService>>,
    /// Optional Dashboard base URL (`https://oneuptime.com`) used to link approval cards back
    /// to the Approval Inbox.
    dashboard_base_url: Option<String>,
    /// Optional Twilio client for `send-sms` and `make-call` / `send-call` steps.
    twilio_client: Option<Arc<TwilioClient>>,
    /// Optional Call & SMS Gateway client used as fallback when `twilio_client` is absent.
    gateway_client: Option<Arc<CallAndSmsGatewayClient>>,
    /// Optional Slack API client for connected-workspace channel messages.
    slack_client: Option<Arc<SlackClient>>,
    /// Optional Microsoft Teams Bot Framework client for connected-workspace channel messages.
    teams_client: Option<Arc<MicrosoftTeamsClient>>,
    /// Optional server-side loader for `WorkspaceProjectAuthToken` credentials (`#13926`).
    workspace_auth: Option<Arc<dyn WorkspaceAuthLoader>>,
    /// Optional Telegram Bot API client for `telegram-send-message-to-chat`.
    telegram_client: Option<Arc<TelegramClient>>,
    /// Optional live backend for `page-users`, `page-team`, `page-on-call`, `page-on-call-policy`.
    on_call_page_backend: Option<Arc<dyn OnCallPageBackend>>,
    /// Optional live backend for `runbook-run`.
    runbook_backend: Option<Arc<dyn RunbookStartBackend>>,
    /// Optional live backend for `ai-generate-text`.
    ai_backend: Option<Arc<dyn AiTextBackend>>,
    /// Optional live backend for `openstack-propose-fix` (`#14835`, `#14886`).
    openstack_fix_proposer: Option<Arc<dyn OpenStackFixProposer>>,
    /// Optional live telemetry reader for `verify-production-health`.
    production_health_reader: Option<Arc<dyn ProductionHealthReader>>,
    /// Optional TLS connector for `irc-send-message-to-channel` when `disable-tls` is `false`.
    irc_tls_connector: Option<Arc<dyn IrcTlsConnector>>,
    /// SSRF policy enforced on outbound webhooks.
    ssrf_policy: SsrfPolicy,
    /// Optional separate egress SSRF policy for SMTP, IRC, and Zabbix (e.g., permitting
    /// RFC1918 private relays on self-hosted installs while still blocking loopback,
    /// link-local, and cloud metadata addresses).
    smtp_ssrf_policy: Option<SsrfPolicy>,
    /// DNS resolver used for SSRF validation and IP pinning.
    dns_lookup: Arc<dyn DnsLookup>,
    /// When `true` (default), enforces official provider webhook URL prefixes for Slack, Teams,
    /// and Discord (`hooks.slack.com`, `*.webhook.office.com`, `discord.com/api/webhooks`).
    enforce_provider_hosts: bool,
    /// Retry delays for signed outgoing webhooks (`send-webhook`).
    webhook_retry_delays: [Duration; 2],
    /// What a `send-sms` or `make-call` step's text or call is held to for the workflow's
    /// project - a master admin's block, its switch, its balance where the server bills - and
    /// the charge once it went out on the server's account, as every message the server sends
    /// for a project (#15518). Without them nothing is held back or paid.
    project_sends: Option<Arc<ProjectSendChecks>>,
}

impl fmt::Debug for LiveIntegrationBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LiveIntegrationBackend")
            .field("has_mail_transport", &self.mail_transport.is_some())
            .field("has_mail_service", &self.mail_service.is_some())
            .field("has_dashboard_base_url", &self.dashboard_base_url.is_some())
            .field("has_twilio_client", &self.twilio_client.is_some())
            .field("has_gateway_client", &self.gateway_client.is_some())
            .field("has_slack_client", &self.slack_client.is_some())
            .field("has_teams_client", &self.teams_client.is_some())
            .field("has_workspace_auth", &self.workspace_auth.is_some())
            .field("has_telegram_client", &self.telegram_client.is_some())
            .field(
                "has_on_call_page_backend",
                &self.on_call_page_backend.is_some(),
            )
            .field("has_runbook_backend", &self.runbook_backend.is_some())
            .field("has_ai_backend", &self.ai_backend.is_some())
            .field(
                "has_openstack_fix_proposer",
                &self.openstack_fix_proposer.is_some(),
            )
            .field(
                "has_production_health_reader",
                &self.production_health_reader.is_some(),
            )
            .field("has_irc_tls_connector", &self.irc_tls_connector.is_some())
            .field("has_smtp_ssrf_policy", &self.smtp_ssrf_policy.is_some())
            .field("enforce_provider_hosts", &self.enforce_provider_hosts)
            .field("has_project_sends", &self.project_sends.is_some())
            .finish()
    }
}

impl Default for LiveIntegrationBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl LiveIntegrationBackend {
    /// Creates a new `LiveIntegrationBackend` with default strict SSRF and provider-host policies.
    pub fn new() -> Self {
        let teams_cloud =
            MicrosoftTeamsCloud::parse(std::env::var("MICROSOFT_TEAMS_CLOUD").ok().as_deref())
                .unwrap_or(MicrosoftTeamsCloud::Commercial);
        let irc_tls_connector: Option<Arc<dyn IrcTlsConnector>> = match RustlsIrcTlsConnector::new()
        {
            Ok(connector) => Some(Arc::new(connector)),
            Err(err) => {
                tracing::error!("Failed to initialize default IRC TLS connector: {err}");
                None
            }
        };
        Self {
            mail_transport: None,
            mail_service: None,
            dashboard_base_url: None,
            twilio_client: None,
            gateway_client: None,
            slack_client: Some(Arc::new(SlackClient::new("https://slack.com/api", true))),
            teams_client: Some(Arc::new(MicrosoftTeamsClient::new(teams_cloud, true))),
            workspace_auth: None,
            telegram_client: Some(Arc::new(TelegramClient::new("https://api.telegram.org"))),
            on_call_page_backend: None,
            runbook_backend: None,
            ai_backend: None,
            openstack_fix_proposer: None,
            production_health_reader: None,
            irc_tls_connector,
            ssrf_policy: webhook_ssrf_policy_from_process_env(),
            smtp_ssrf_policy: None,
            dns_lookup: default_dns_lookup(),
            enforce_provider_hosts: true,
            webhook_retry_delays: [Duration::from_secs(1), Duration::from_secs(2)],
            project_sends: None,
        }
    }

    /// Holds a `send-sms` or `make-call` step's text or call to `checks` for the workflow's
    /// project, and pays for one that went out with them.
    #[must_use]
    pub fn with_project_send_checks(mut self, checks: Arc<ProjectSendChecks>) -> Self {
        self.project_sends = Some(checks);
        self
    }

    /// Configures the server [`MailService`] used for workflow approval email notifications
    /// (`request-approval-notify`, `#16602`).
    #[must_use]
    pub fn with_mail_service(mut self, mail_service: Arc<MailService>) -> Self {
        self.mail_service = Some(mail_service);
        self
    }

    /// Configures the Dashboard base URL included in workflow approval notification cards.
    #[must_use]
    pub fn with_dashboard_url(mut self, dashboard_base_url: impl Into<String>) -> Self {
        let trimmed = dashboard_base_url
            .into()
            .trim()
            .trim_end_matches('/')
            .to_owned();
        self.dashboard_base_url = (!trimmed.is_empty()).then_some(trimmed);
        self
    }

    /// What a text or call costs its project, as `cost_cents` prices it, and whether the server
    /// bills the project's balance for it.
    fn price(&self, cost_cents: impl FnOnce(&ProjectSendChecks) -> i32) -> (i32, bool) {
        match &self.project_sends {
            Some(checks) if checks.billing_enabled() => (cost_cents(checks), true),
            _ => (0, false),
        }
    }

    /// Why a text or call on `channel` for `project_id` may not go out, counted as not sent (or,
    /// when the project could not be read, failed): a master admin blocked the project, it
    /// turned the channel off, or its balance cannot pay `cost_cents`. `None` when it may go out.
    async fn held_back(
        &self,
        project_id: &str,
        channel: PaidMessagingChannel,
        cost_cents: i32,
        should_charge: bool,
        delivery: &mut DeliveryDispatch,
    ) -> Option<WorkflowError> {
        let checks = self.project_sends.as_ref()?;
        let held = checks
            .hold(project_id, None, channel, cost_cents, should_charge)
            .await?;
        Some(match held {
            SendHeld::Blocked(reason) => {
                delivery.mark_not_sent();
                delivery.end_as_sent(false);
                WorkflowError::BadData(reason)
            }
            SendHeld::NotSent { reason, .. } => {
                delivery.mark_not_sent();
                delivery.end_as_sent(false);
                WorkflowError::BadData(format!("{}: {reason}", channel.not_sent_words()))
            }
            SendHeld::Unchecked(reason) => {
                delivery.end_as_sent(false);
                WorkflowError::ServiceUnavailable(reason)
            }
        })
    }

    /// Why nothing may go out on `channel` for `project_id`, a project a master admin blocked
    /// (`BlockedProjectNotifications.getRefusal`), counted as not sent.
    async fn refused_for_blocked_project(
        &self,
        project_id: &str,
        channel: PaidMessagingChannel,
        delivery: &mut DeliveryDispatch,
    ) -> Option<WorkflowError> {
        let checks = self.project_sends.as_ref()?;
        let reason = checks
            .blocked(channel.refusal_name(), Some(project_id), None)
            .await?;
        delivery.mark_not_sent();
        delivery.end_as_sent(false);
        Some(WorkflowError::BadData(reason))
    }

    /// Pays for a text or call of `project_id` that went out on the server's account.
    async fn charge(&self, project_id: &str, cost_cents: i32, should_charge: bool) {
        if let (Some(checks), true) = (&self.project_sends, should_charge) {
            let _ = checks.charge(project_id, cost_cents).await;
        }
    }

    /// Configures PostgreSQL workspace auth with explicit encryption secrets (`#14449` F2).
    pub fn with_pg_workspace_auth_with_secrets(
        mut self,
        pool: PgPool,
        encryption_secret: impl Into<String>,
        previous_encryption_secret: Option<String>,
    ) -> Self {
        self.workspace_auth = Some(Arc::new(
            PgWorkspaceAuthLoader::new(pool)
                .with_secrets(encryption_secret, previous_encryption_secret),
        ));
        self
    }

    /// Configures a Microsoft Teams Bot Framework client.
    pub fn with_teams_client(mut self, client: Arc<MicrosoftTeamsClient>) -> Self {
        self.teams_client = Some(client);
        self
    }

    /// Configures a live [`OnCallPageBackend`] for `page-users`, `page-team`, `page-on-call`,
    /// and `page-on-call-policy`.
    pub fn with_on_call_page_backend(mut self, backend: Arc<dyn OnCallPageBackend>) -> Self {
        self.on_call_page_backend = Some(backend);
        self
    }

    /// Configures a live [`RunbookStartBackend`] for `runbook-run`.
    pub fn with_runbook_backend(mut self, backend: Arc<dyn RunbookStartBackend>) -> Self {
        self.runbook_backend = Some(backend);
        self
    }

    /// Configures a live [`AiTextBackend`] for `ai-generate-text`.
    pub fn with_ai_backend(mut self, backend: Arc<dyn AiTextBackend>) -> Self {
        self.ai_backend = Some(backend);
        self
    }

    /// Configures a live [`ProductionHealthReader`] for `verify-production-health`.
    pub fn with_production_health_reader(
        mut self,
        reader: Arc<dyn ProductionHealthReader>,
    ) -> Self {
        self.production_health_reader = Some(reader);
        self
    }

    /// Configures a TLS connector for `irc-send-message-to-channel`.
    pub fn with_irc_tls_connector(mut self, connector: Arc<dyn IrcTlsConnector>) -> Self {
        self.irc_tls_connector = Some(connector);
        self
    }

    /// Sets a separate SSRF egress policy for SMTP, IRC, and Zabbix (e.g., permitting private
    /// RFC1918 relays on self-hosted installs while still refusing loopback, link-local, and
    /// cloud metadata addresses).
    pub fn with_smtp_ssrf_policy(mut self, policy: SsrfPolicy) -> Self {
        self.smtp_ssrf_policy = Some(policy);
        self
    }

    fn egress_ssrf_policy(&self) -> &SsrfPolicy {
        self.smtp_ssrf_policy.as_ref().unwrap_or(&self.ssrf_policy)
    }

    /// Configures a default mail transport for `send-email` steps that do not provide custom SMTP.
    pub fn with_mail_transport(mut self, transport: Arc<dyn MailTransport>) -> Self {
        self.mail_transport = Some(transport);
        self
    }

    /// Configures a Twilio client for `send-sms` and `make-call` steps.
    pub fn with_twilio_client(mut self, client: Arc<TwilioClient>) -> Self {
        self.twilio_client = Some(client);
        self
    }

    /// Configures a Call & SMS Gateway client for `send-sms` and `make-call` steps.
    pub fn with_gateway_client(mut self, client: Arc<CallAndSmsGatewayClient>) -> Self {
        self.gateway_client = Some(client);
        self
    }

    /// Configures a Slack API client.
    pub fn with_slack_client(mut self, client: Arc<SlackClient>) -> Self {
        self.slack_client = Some(client);
        self
    }

    /// Configures a server-side [`WorkspaceAuthLoader`] for loading saved Slack/Teams
    /// `WorkspaceProjectAuthToken` credentials (`#13926`).
    pub fn with_workspace_auth_loader(mut self, loader: Arc<dyn WorkspaceAuthLoader>) -> Self {
        self.workspace_auth = Some(loader);
        self
    }

    /// Convenience helper wiring [`PgWorkspaceAuthLoader`] from a PostgreSQL pool.
    pub fn with_pg_workspace_auth(mut self, pool: PgPool) -> Self {
        self.workspace_auth = Some(Arc::new(PgWorkspaceAuthLoader::new(pool)));
        self
    }

    /// Configures a Telegram Bot API client.
    pub fn with_telegram_client(mut self, client: Arc<TelegramClient>) -> Self {
        self.telegram_client = Some(client);
        self
    }

    /// Configures a live [`OpenStackFixProposer`] for `openstack-propose-fix` steps
    /// (`#14835`, `#14886`).
    pub fn with_openstack_fix_proposer(mut self, proposer: Arc<dyn OpenStackFixProposer>) -> Self {
        self.openstack_fix_proposer = Some(proposer);
        self
    }

    /// Sets the SSRF policy enforced on outbound webhook and SMTP connections.
    pub fn with_ssrf_policy(mut self, policy: SsrfPolicy) -> Self {
        self.ssrf_policy = policy;
        self
    }

    /// Overrides the DNS lookup implementation (useful in tests with local HTTP servers).
    pub fn with_dns_lookup(mut self, dns_lookup: Arc<dyn DnsLookup>) -> Self {
        self.dns_lookup = dns_lookup;
        self
    }

    /// Enables or disables strict provider hostname prefix validation for Slack/Teams/Discord
    /// webhooks (defaults to `true`; disable only in local integration tests).
    pub fn with_enforce_provider_hosts(mut self, enforce: bool) -> Self {
        self.enforce_provider_hosts = enforce;
        self
    }

    /// Overrides retry delays for signed outgoing webhooks.
    pub fn with_webhook_retry_delays(mut self, delays: [Duration; 2]) -> Self {
        self.webhook_retry_delays = delays;
        self
    }

    async fn resolve_and_validate_url(&self, raw_url: &str) -> Result<Vec<IpAddr>, WorkflowError> {
        let parsed = Url::parse(raw_url)
            .map_err(|e| WorkflowError::BadData(format!("Invalid webhook URL '{raw_url}': {e}")))?;
        let host = parsed
            .host_str()
            .ok_or_else(|| WorkflowError::BadData("Webhook URL must include a host".to_owned()))?;
        let port = parsed.port_or_known_default().unwrap_or(443);
        let ips =
            self.dns_lookup.lookup(host, port).await.map_err(|e| {
                WorkflowError::ServiceUnavailable(format!("DNS lookup failed: {e}"))
            })?;
        if ips.is_empty() {
            return Err(WorkflowError::ServiceUnavailable(format!(
                "No IP addresses resolved for host '{host}'"
            )));
        }
        self.ssrf_policy
            .validate_url_and_ips(raw_url, &ips)
            .map_err(|e| {
                WorkflowError::BadData(format!("Webhook URL blocked by SSRF policy: {e}"))
            })?;
        Ok(ips)
    }

    async fn post_pinned_json(
        &self,
        raw_url: &str,
        payload: &Value,
        provider_name: &str,
    ) -> Result<Value, WorkflowError> {
        let ips = self.resolve_and_validate_url(raw_url).await?;
        let body = serde_json::to_vec(payload)
            .map_err(|e| WorkflowError::Internal(format!("JSON serialize failed: {e}")))?;
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        let retry = RetryConfig {
            max_attempts: 1,
            base_delay: Duration::from_millis(100),
            max_delay: Duration::from_secs(1),
            request_timeout: Duration::from_secs(15),
            max_response_bytes: 1024 * 1024,
        };
        let resp = send_pinned_request_direct(
            &self.ssrf_policy,
            &retry,
            Method::POST,
            raw_url,
            ips,
            headers,
            Some(Bytes::from(body)),
        )
        .await
        .map_err(|e| {
            WorkflowError::ServiceUnavailable(format!("{provider_name} request failed: {e}"))
        })?;

        if !resp.status.is_success() {
            let text = String::from_utf8_lossy(&resp.body);
            return Err(WorkflowError::ServiceUnavailable(format!(
                "{provider_name} returned HTTP {}: {}",
                resp.status.as_u16(),
                text.chars().take(300).collect::<String>()
            )));
        }
        Ok(json!({
            "delivered": true,
            "statusCode": resp.status.as_u16(),
        }))
    }

    async fn execute_send_email(&self, args: &Map<String, Value>) -> Result<Value, WorkflowError> {
        let to = required_str(args, &["to", "toEmail"])?;
        let from = required_str(args, &["from", "fromEmail"])?;
        let subject = optional_str(args, &["subject"]).unwrap_or_default();
        // Match Email.ts: the Builder saves the body under `email-body`; keep `body`/`html`/`text`
        // as fallbacks for legacy/programmatic workflows.
        let body = optional_str(args, &["email-body", "body", "html", "text"]).unwrap_or_default();
        let from_name = optional_str(args, &["from-name", "fromName"]);

        let message = EmailMessage {
            to,
            cc: Vec::new(),
            from_email: from,
            from_name,
            reply_to: optional_str(args, &["reply-to", "replyTo"]),
            subject,
            html: body,
            text: None,
            inline_images: Vec::new(),
            attachments: Vec::new(),
            headers: BTreeMap::new(),
            idempotency_key: None,
        };

        if let Some(smtp_host) = optional_str(args, &["smtp-host", "smtpHost"]) {
            let port_u64 = args
                .get("smtp-port")
                .or_else(|| args.get("smtpPort"))
                .and_then(|v| {
                    v.as_u64()
                        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
                })
                .unwrap_or(587);
            let port = u16::try_from(port_u64)
                .map_err(|_| WorkflowError::BadData(format!("Invalid smtp-port: {port_u64}")))?;
            let ips = self
                .dns_lookup
                .lookup(&smtp_host, port)
                .await
                .map_err(|e| {
                    WorkflowError::ServiceUnavailable(format!("SMTP DNS lookup failed: {e}"))
                })?;
            if ips.is_empty() {
                return Err(WorkflowError::ServiceUnavailable(format!(
                    "No IP addresses resolved for SMTP host '{smtp_host}'"
                )));
            }
            let probe_host = if smtp_host.contains(':') {
                format!("[{smtp_host}]")
            } else {
                smtp_host.clone()
            };
            let probe_url = format!("https://{probe_host}:{port}/");
            self.egress_ssrf_policy()
                .validate_url_and_ips(&probe_url, &ips)
                .map_err(|e| {
                    WorkflowError::BadData(format!("SMTP host blocked by SSRF policy: {e}"))
                })?;
            // Match Email.ts: `secure` is explicit implicit-TLS (`true`/`"true"`/`1`), defaulting
            // to `false` (opportunistic STARTTLS, `SmtpTlsMode::None`), so plaintext/STARTTLS
            // relays such as Mailpit and corporate port-25/587 relays work identically to Node.
            let secure = args
                .get("secure")
                .map(|v| match v {
                    Value::Bool(b) => *b,
                    Value::String(s) => s.trim().eq_ignore_ascii_case("true"),
                    Value::Number(n) => n.as_i64() == Some(1),
                    _ => false,
                })
                .unwrap_or(false);
            let tls_mode = if secure {
                SmtpTlsMode::ImplicitTls
            } else {
                SmtpTlsMode::None
            };
            let auth = match (
                optional_str(args, &["smtp-username", "smtpUsername"]),
                optional_str(args, &["smtp-password", "smtpPassword"]),
            ) {
                (Some(username), Some(password)) => SmtpAuth::Plain { username, password },
                (None, None) => SmtpAuth::None,
                _ => {
                    return Err(WorkflowError::BadData(
                        "SMTP Username and SMTP Password must both be provided together."
                            .to_owned(),
                    ));
                }
            };
            let transport = SmtpTransport {
                host: smtp_host,
                port,
                pinned_addresses: ips,
                tls_mode,
                auth,
                ehlo_domain: "localhost".to_owned(),
                oauth_service: None,
                timeouts: SmtpTimeouts {
                    connection: Duration::from_secs(15),
                    greeting: Duration::from_secs(15),
                    socket: Duration::from_secs(15),
                },
                retries: SmtpRetries {
                    attempts: 1,
                    base_delay: Duration::from_millis(100),
                },
            };
            let message_id = transport
                .send_mail(&message)
                .await
                .map_err(|e| WorkflowError::ServiceUnavailable(format!("SMTP send failed: {e}")))?;
            return Ok(json!({
                "delivered": true,
                "provider": transport.provider_name(),
                "messageId": message_id,
            }));
        }

        let Some(transport) = &self.mail_transport else {
            return Err(WorkflowError::BadData(
                "smtp-host is required when no global mail transport is configured".to_owned(),
            ));
        };
        let message_id = transport
            .send_mail(&message)
            .await
            .map_err(|e| WorkflowError::ServiceUnavailable(format!("Email send failed: {e}")))?;
        Ok(json!({
            "delivered": true,
            "provider": transport.provider_name(),
            "messageId": message_id,
        }))
    }

    async fn execute_send_sms(
        &self,
        project_id: &str,
        args: &Map<String, Value>,
    ) -> Result<Value, WorkflowError> {
        let to = required_str(args, &["to", "toNumber"])?;
        let message = required_str(args, &["message", "body", "text"])?;
        // Counted for OneUptime Health > Delivery as every SMS the server sends, on its own
        // account, for the workflow's project.
        let mut delivery =
            DeliveryDispatch::start(DeliveryChannel::Sms).for_project(Some(project_id));
        // Held to the workflow's project as every SMS the server sends for one: refused for a
        // project a master admin blocked, then - once there is something to send it with - none
        // while the project has SMS off or too little balance, and paid for once it went out.
        let channel = PaidMessagingChannel::Sms;
        if let Some(refused) = self
            .refused_for_blocked_project(project_id, channel, &mut delivery)
            .await
        {
            return Err(refused);
        }
        let (cost_cents, should_charge) =
            self.price(|checks| checks.costs().sms_cost_cents(&to, &message));
        if self.twilio_client.is_some() || self.gateway_client.is_some() {
            if let Some(held) = self
                .held_back(
                    project_id,
                    channel,
                    cost_cents,
                    should_charge,
                    &mut delivery,
                )
                .await
            {
                return Err(held);
            }
        }

        if let Some(twilio) = &self.twilio_client {
            delivery.set_provider(DeliveryProvider::Twilio);
            let sent = twilio.send_sms(&to, &message, None).await;
            if let Err(e) = &sent {
                delivery.set_failure_reason(telephony_failure_reason(e));
            }
            delivery.end_as_sent(sent.is_ok());
            let sid = sent.map_err(|e| {
                WorkflowError::ServiceUnavailable(format!("Twilio SMS failed: {e}"))
            })?;
            self.charge(project_id, cost_cents, should_charge).await;
            return Ok(json!({ "delivered": true, "provider": "twilio", "sid": sid }));
        }

        if let Some(gateway) = &self.gateway_client {
            let payload = build_call_and_sms_gateway_payload(&GatewayPayloadInput {
                event: CallAndSmsGatewayEvent::Sms,
                id: Uuid::new_v4().to_string(),
                sent_at: Utc::now(),
                to: Some(to),
                message,
                is_sensitive: false,
                project: Some((project_id.to_owned(), project_id.to_owned())),
                actions: None,
                in_language: None,
                status_callback_url: None,
            });
            delivery.set_provider(DeliveryProvider::SmsAndCallGateway);
            let outcome = gateway.send(CallAndSmsGatewayEvent::Sms, &payload).await;
            if !outcome.delivered {
                delivery.set_failure_reason(outcome.status_code.and_then(reason::of_http_status));
            }
            delivery.end_as_sent(outcome.delivered);
            if outcome.delivered {
                self.charge(project_id, cost_cents, should_charge).await;
                return Ok(json!({ "delivered": true, "provider": "gateway" }));
            }
            return Err(WorkflowError::ServiceUnavailable(format!(
                "SMS gateway delivery failed: {}",
                outcome.message
            )));
        }

        // Nothing to send it with: failed.
        delivery.end_as_sent(false);
        Err(WorkflowError::ServiceUnavailable(
            "SMS transport is not configured".to_owned(),
        ))
    }

    async fn execute_make_call(
        &self,
        project_id: &str,
        args: &Map<String, Value>,
    ) -> Result<Value, WorkflowError> {
        let to = required_str(args, &["to", "toNumber"])?;
        let message = required_str(args, &["message", "say", "text"])?;
        // Counted as every call the server places, on its own account, for the project.
        let mut delivery =
            DeliveryDispatch::start(DeliveryChannel::Call).for_project(Some(project_id));
        // Held to the workflow's project as every call the server places for one (see
        // `execute_send_sms`), a minute paid for once it was placed.
        let channel = PaidMessagingChannel::Call;
        if let Some(refused) = self
            .refused_for_blocked_project(project_id, channel, &mut delivery)
            .await
        {
            return Err(refused);
        }
        let (cost_cents, should_charge) = self.price(|checks| checks.costs().call_cost_cents(&to));
        if self.twilio_client.is_some() || self.gateway_client.is_some() {
            if let Some(held) = self
                .held_back(
                    project_id,
                    channel,
                    cost_cents,
                    should_charge,
                    &mut delivery,
                )
                .await
            {
                return Err(held);
            }
        }

        if let Some(twilio) = &self.twilio_client {
            delivery.set_provider(DeliveryProvider::Twilio);
            let steps = [TwimlStep::Say { message }];
            let placed = twilio
                .make_call(&to, &steps, "en-US", None, None, None)
                .await;
            if let Err(e) = &placed {
                delivery.set_failure_reason(telephony_failure_reason(e));
            }
            delivery.end_as_sent(placed.is_ok());
            let sid = placed.map_err(|e| {
                WorkflowError::ServiceUnavailable(format!("Twilio call failed: {e}"))
            })?;
            self.charge(project_id, cost_cents, should_charge).await;
            return Ok(json!({ "delivered": true, "provider": "twilio", "sid": sid }));
        }

        if let Some(gateway) = &self.gateway_client {
            let payload = build_call_and_sms_gateway_payload(&GatewayPayloadInput {
                event: CallAndSmsGatewayEvent::Call,
                id: Uuid::new_v4().to_string(),
                sent_at: Utc::now(),
                to: Some(to),
                message,
                is_sensitive: false,
                project: Some((project_id.to_owned(), project_id.to_owned())),
                actions: None,
                in_language: None,
                status_callback_url: None,
            });
            delivery.set_provider(DeliveryProvider::SmsAndCallGateway);
            let outcome = gateway.send(CallAndSmsGatewayEvent::Call, &payload).await;
            if !outcome.delivered {
                delivery.set_failure_reason(outcome.status_code.and_then(reason::of_http_status));
            }
            delivery.end_as_sent(outcome.delivered);
            if outcome.delivered {
                self.charge(project_id, cost_cents, should_charge).await;
                return Ok(json!({ "delivered": true, "provider": "gateway" }));
            }
            return Err(WorkflowError::ServiceUnavailable(format!(
                "Call gateway delivery failed: {}",
                outcome.message
            )));
        }

        // Nothing to call with: failed.
        delivery.end_as_sent(false);
        Err(WorkflowError::ServiceUnavailable(
            "Voice call transport is not configured".to_owned(),
        ))
    }

    async fn execute_slack(
        &self,
        project_id: &str,
        args: &Map<String, Value>,
    ) -> Result<Value, WorkflowError> {
        let text = required_str(args, &["text", "message"])?;
        // Connected Slack workspace channel: credentials MUST be loaded server-side from
        // `WorkspaceProjectAuthToken` for `project_id`, NEVER from caller-supplied `bot-token`
        // (matching Node's `Slack/SendMessageToChannel.ts` and Wave 2 handoff `#13926`).
        if let Some(channel_target) = optional_str(
            args,
            &["channel-name", "channelName", "channel-id", "channelId"],
        ) {
            let channel = channel_target.trim_start_matches('#').trim().to_owned();
            if channel.is_empty() {
                return Err(WorkflowError::BadData(
                    "Connected Slack Channel cannot be empty.".to_owned(),
                ));
            }
            let auth_token = match &self.workspace_auth {
                Some(loader) => loader.load_auth_token(project_id, "Slack").await?,
                None => None,
            };
            let Some(bot_token) = auth_token else {
                return Err(WorkflowError::BadData(
                    "Slack is not connected for this project. Connect Slack in Project Settings, or provide a Slack Incoming Webhook URL."
                        .to_owned(),
                ));
            };
            let Some(slack) = &self.slack_client else {
                return Err(WorkflowError::ServiceUnavailable(
                    "Slack client is not configured".to_owned(),
                ));
            };
            let uploaded: HashMap<String, String> = HashMap::new();
            let built =
                build_slack_blocks(&[SlackBlockInput::Markdown(text.clone())], &uploaded, false);
            let posted = slack
                .chat_post_message(&bot_token, &channel, &text, &built, None)
                .await
                .map_err(|e| WorkflowError::ServiceUnavailable(format!("Slack API failed: {e}")))?;
            return Ok(json!({
                "delivered": true,
                "ts": posted.ts,
                "channel": posted.channel,
            }));
        }
        if let Some(webhook_url) = optional_str(args, &["webhook-url", "webhookUrl"]) {
            if self.enforce_provider_hosts && !is_valid_slack_incoming_webhook_url(&webhook_url) {
                return Err(WorkflowError::BadData(
                    "Slack Webhook URL must start with https://hooks.slack.com/services/"
                        .to_owned(),
                ));
            }
            return self
                .post_pinned_json(&webhook_url, &json!({ "text": text }), "Slack")
                .await;
        }
        Err(WorkflowError::BadData(
            "Provide either a Connected Slack Channel or a Slack Webhook URL.".to_owned(),
        ))
    }

    async fn execute_teams(
        &self,
        project_id: &str,
        args: &Map<String, Value>,
    ) -> Result<Value, WorkflowError> {
        let text = required_str(args, &["text", "message"])?;

        // Connected Microsoft Teams workspace channel (matching Node's
        // `MicrosoftTeams/SendMessageToChannel.ts`).
        if let Some(channel_target) = optional_str(
            args,
            &["channel-name", "channelName", "channel-id", "channelId"],
        ) {
            let auth_record = match &self.workspace_auth {
                Some(loader) => {
                    loader
                        .load_auth_record(project_id, "MicrosoftTeams")
                        .await?
                }
                None => None,
            };
            let Some(auth) = auth_record else {
                return Err(WorkflowError::BadData(
                    "Microsoft Teams is not connected for this project. Connect Microsoft Teams in Project Settings, or provide a Teams Incoming Webhook URL."
                        .to_owned(),
                ));
            };
            let misc = auth.misc_data.as_ref().and_then(Value::as_object);
            let conversation_id = if channel_target.starts_with("19:") {
                channel_target
            } else {
                let resolved_team_id = optional_str(args, &["team-id", "teamId"])
                    .or_else(|| {
                        misc.and_then(|m| m.get("teamId"))
                            .and_then(Value::as_str)
                            .map(|s| s.trim().to_owned())
                            .filter(|s| !s.is_empty())
                    })
                    .or_else(|| {
                        let avail = misc
                            .and_then(|m| m.get("availableTeams"))
                            .and_then(Value::as_object)?;
                        if avail.len() == 1 {
                            avail.keys().next().cloned()
                        } else {
                            None
                        }
                    });
                let Some(team_id) = resolved_team_id else {
                    return Err(WorkflowError::BadData(
                        "Connected Teams Team is required when posting to a connected Microsoft Teams channel."
                            .to_owned(),
                    ));
                };
                resolve_teams_channel_id(misc, &team_id, &channel_target).ok_or_else(|| {
                    WorkflowError::BadData(format!(
                        "Could not find connected Microsoft Teams channel \"{channel_target}\" in team \"{team_id}\"."
                    ))
                })?
            };
            let service_url = misc
                .and_then(|m| m.get("serviceUrl"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let title = optional_str(args, &["title"]).unwrap_or_default();
            let Some(teams_client) = &self.teams_client else {
                return Err(WorkflowError::ServiceUnavailable(
                    "Microsoft Teams client is not configured".to_owned(),
                ));
            };
            let posted = teams_client
                .send_proactive_card(
                    service_url,
                    &conversation_id,
                    &auth.auth_token,
                    &title,
                    &text,
                    &[],
                )
                .await
                .map_err(|e| {
                    WorkflowError::ServiceUnavailable(format!("Microsoft Teams API failed: {e}"))
                })?;
            return Ok(json!({
                "delivered": true,
                "activityId": posted.activity_id,
                "channel": conversation_id,
            }));
        }

        let webhook_url = required_str(args, &["webhook-url", "webhookUrl"])?;
        if self.enforce_provider_hosts && !is_valid_teams_incoming_webhook_url(&webhook_url) {
            return Err(WorkflowError::BadData(
                "Invalid Microsoft Teams incoming webhook URL".to_owned(),
            ));
        }
        let title = optional_str(args, &["title"]);
        let card = build_teams_workflow_adaptive_card(title.as_deref(), &text);
        self.post_pinned_json(&webhook_url, &card, "Microsoft Teams")
            .await
    }

    async fn execute_discord(&self, args: &Map<String, Value>) -> Result<Value, WorkflowError> {
        let raw_text = required_str(args, &["text", "message", "content"])?;
        let text = fit_text_to_length(&raw_text, DISCORD_MAX_MESSAGE_CHARS);
        let webhook_url = required_str(args, &["webhook-url", "webhookUrl"])?;
        if self.enforce_provider_hosts && !is_valid_discord_webhook_url(&webhook_url) {
            return Err(WorkflowError::BadData(
                "Discord webhook URL must be https://discord.com/api/webhooks/... or https://discordapp.com/api/webhooks/...".to_owned(),
            ));
        }
        self.post_pinned_json(&webhook_url, &json!({ "content": text }), "Discord")
            .await
    }

    async fn execute_mattermost(&self, args: &Map<String, Value>) -> Result<Value, WorkflowError> {
        let raw_text = required_str(args, &["text", "message"])?;
        let text = fit_text_to_length(&raw_text, MATTERMOST_MAX_MESSAGE_CHARS);
        let webhook_url = required_str(args, &["webhook-url", "webhookUrl"])?;
        let mut payload = Map::new();
        payload.insert("text".to_owned(), Value::String(text));
        if let Some(ch) = optional_str(args, &["channel"]) {
            payload.insert("channel".to_owned(), Value::String(ch));
        }
        if let Some(username) = optional_str(args, &["username"]) {
            payload.insert("username".to_owned(), Value::String(username));
        }
        if let Some(icon) = optional_str(args, &["icon-url", "iconUrl"]) {
            payload.insert("icon_url".to_owned(), Value::String(icon));
        }
        self.post_pinned_json(&webhook_url, &Value::Object(payload), "Mattermost")
            .await
    }

    async fn execute_telegram(&self, args: &Map<String, Value>) -> Result<Value, WorkflowError> {
        let bot_token = required_str(args, &["bot-token", "botToken"])?;
        if !is_valid_telegram_bot_token(&bot_token) {
            return Err(WorkflowError::BadData(
                "Telegram Bot Token is not in a valid format. It should look like 123456789:ABCdefGhIJKlmnoPQRstuVWxyz, exactly as BotFather issued it."
                    .to_owned(),
            ));
        }
        let chat_id = required_str(args, &["chat-id", "chatId"])?;
        let text = required_str(args, &["text", "message"])?;
        let parse_mode = optional_str(args, &["parse-mode", "parseMode"]);
        let Some(client) = &self.telegram_client else {
            return Err(WorkflowError::ServiceUnavailable(
                "Telegram client is not configured".to_owned(),
            ));
        };
        let msg_id = client
            .send(
                &bot_token,
                &TelegramMessage {
                    to: chat_id,
                    body: text,
                    parse_mode,
                    disable_web_page_preview: None,
                },
            )
            .await
            .map_err(|e| WorkflowError::ServiceUnavailable(format!("Telegram send failed: {e}")))?;
        Ok(json!({ "delivered": true, "messageId": msg_id }))
    }

    async fn execute_webhook(&self, args: &Map<String, Value>) -> Result<Value, WorkflowError> {
        let url = required_str(args, &["url", "webhook-url", "webhookUrl"])?;
        let ips = self.resolve_and_validate_url(&url).await?;
        let secret = optional_str(args, &["secret", "signing-secret", "signingSecret"]);
        let event_type = optional_str(args, &["event-type", "eventType"]);
        let payload = args
            .get("payload")
            .or_else(|| args.get("body"))
            .cloned()
            .unwrap_or_else(|| json!({}));

        let delivery = send_signed_webhook(
            &self.ssrf_policy,
            &url,
            ips,
            secret.as_deref(),
            event_type.as_deref(),
            &payload,
            self.webhook_retry_delays,
        )
        .await
        .map_err(|e| WorkflowError::ServiceUnavailable(format!("Webhook delivery failed: {e}")))?;

        Ok(json!({
            "delivered": delivery.delivered,
            "statusCode": delivery.status_code,
            "attempts": delivery.attempts,
        }))
    }

    /// Delivers a `RequestApproval` `notify-channels` card across Slack, Microsoft Teams,
    /// Mattermost, or Email (`WorkflowApprovalNotifier.ts`, `#16602`).
    async fn execute_request_approval_notify(
        &self,
        project_id: &str,
        args: &Map<String, Value>,
    ) -> Result<Value, WorkflowError> {
        let kind = required_str(args, &["kind"])?.to_ascii_lowercase();
        let target = required_str(args, &["channel"])?;
        let title =
            optional_str(args, &["title"]).unwrap_or_else(|| "Workflow Approval".to_owned());
        let summary = optional_str(args, &["summary"]).unwrap_or_default();
        let risk_level = optional_str(args, &["riskLevel"]).unwrap_or_else(|| "Medium".to_owned());
        let required_approvals = args
            .get("requiredApprovals")
            .and_then(Value::as_u64)
            .unwrap_or(1);
        let expires_at = optional_str(args, &["expiresAt"]).unwrap_or_default();
        let plan_fingerprint = optional_str(args, &["planFingerprint"]).unwrap_or_default();
        let action_preview = optional_str(args, &["actionPreview"]).unwrap_or_default();
        let deep_link_path = optional_str(args, &["deepLinkPath"]);

        let review_url = match (&self.dashboard_base_url, &deep_link_path) {
            (Some(base), Some(path)) => Some(format!(
                "{}/{}",
                base.trim_end_matches('/'),
                path.trim_start_matches('/')
            )),
            _ => None,
        };

        let mut lines = vec![
            format!("A workflow is waiting for your approval: {title}"),
            String::new(),
        ];
        if !summary.is_empty() {
            lines.push(summary.clone());
            lines.push(String::new());
        }
        lines.push(format!("Risk Level: {risk_level}"));
        lines.push(format!("Required Approvals: {required_approvals}"));
        if !expires_at.is_empty() {
            lines.push(format!("Expires At: {expires_at}"));
        }
        if !plan_fingerprint.is_empty() {
            lines.push(format!("Plan Fingerprint: {plan_fingerprint}"));
        }
        if !action_preview.is_empty() {
            lines.push(String::new());
            lines.push(format!("Action Preview:\n{action_preview}"));
        }
        if let Some(url) = &review_url {
            lines.push(String::new());
            lines.push(format!("Review in OneUptime: {url}"));
        }
        let body_text = lines.join("\n");

        match kind.as_str() {
            "slack" => {
                let mut slack_args = Map::new();
                slack_args.insert("channel-name".to_owned(), Value::String(target));
                slack_args.insert("text".to_owned(), Value::String(body_text));
                self.execute_slack(project_id, &slack_args).await
            }
            "teams" => {
                let mut teams_args = Map::new();
                teams_args.insert("channel-name".to_owned(), Value::String(target));
                teams_args.insert(
                    "title".to_owned(),
                    Value::String(format!("[{risk_level} Risk Approval] {title}")),
                );
                teams_args.insert("text".to_owned(), Value::String(body_text));
                self.execute_teams(project_id, &teams_args).await
            }
            "mattermost" => {
                self.execute_mattermost_approval_card(project_id, &target, &body_text)
                    .await
            }
            "email" => {
                let subject = format!("[{risk_level} Risk Approval] {title}");
                if let Some(mail_service) = &self.mail_service {
                    let mut vars = Map::new();
                    vars.insert("subject".to_owned(), Value::String(subject.clone()));
                    vars.insert("message".to_owned(), Value::String(body_text));
                    let outgoing = OutgoingEmail {
                        to_email: target.clone(),
                        envelope: EmailEnvelope {
                            subject,
                            is_subject_literal: true,
                            template_type: Some("SimpleMessage.hbs".to_owned()),
                            vars,
                            body: None,
                            language: None,
                        },
                        project_log_subject: None,
                        cc_emails: Vec::new(),
                        reply_to_email: None,
                        attachments: Vec::new(),
                    };
                    let options = EmailSendOptions {
                        project_id: Some(project_id.to_owned()),
                        ..EmailSendOptions::default()
                    };
                    mail_service
                        .send(&outgoing, &options)
                        .await
                        .map_err(|err| WorkflowError::ServiceUnavailable(err.to_string()))?;
                    return Ok(json!({ "delivered": true, "channel": target, "kind": "email" }));
                }
                if let Some(transport) = &self.mail_transport {
                    let msg = EmailMessage {
                        to: target.clone(),
                        cc: Vec::new(),
                        from_email: "noreply@oneuptime.com".to_owned(),
                        from_name: Some("OneUptime".to_owned()),
                        reply_to: None,
                        subject,
                        html: body_text.clone(),
                        text: Some(body_text),
                        inline_images: Vec::new(),
                        attachments: Vec::new(),
                        headers: BTreeMap::new(),
                        idempotency_key: None,
                    };
                    transport
                        .send_mail(&msg)
                        .await
                        .map_err(|err| WorkflowError::ServiceUnavailable(err.to_string()))?;
                    return Ok(json!({ "delivered": true, "channel": target, "kind": "email" }));
                }
                Err(WorkflowError::ServiceUnavailable(
                    "Approval email delivery is not configured on this server.".to_owned(),
                ))
            }
            other => Err(WorkflowError::BadData(format!(
                "Unsupported workflow approval notification channel kind: \"{other}\"."
            ))),
        }
    }

    async fn execute_mattermost_approval_card(
        &self,
        project_id: &str,
        channel_target: &str,
        text: &str,
    ) -> Result<Value, WorkflowError> {
        let auth_record = match &self.workspace_auth {
            Some(loader) => loader.load_auth_record(project_id, "Mattermost").await?,
            None => None,
        };
        let Some(auth) = auth_record else {
            return Err(WorkflowError::BadData(
                "Mattermost is not connected for this project.".to_owned(),
            ));
        };
        let Some((server_url, access_token, team_id)) =
            parse_mattermost_credentials(&auth.auth_token, auth.misc_data.as_ref())
        else {
            return Err(WorkflowError::BadData(
                "Mattermost connection credentials are incomplete.".to_owned(),
            ));
        };

        let base = server_url.trim_end_matches('/');
        let trimmed = channel_target.trim().trim_start_matches('#').trim();
        if trimmed.is_empty() {
            return Err(WorkflowError::BadData(
                "Mattermost channel cannot be empty.".to_owned(),
            ));
        }

        let is_mattermost_id =
            trimmed.len() == 26 && trimmed.bytes().all(|b| b.is_ascii_alphanumeric());
        let channel_id = if is_mattermost_id {
            trimmed.to_owned()
        } else {
            let Some(team_id) = team_id.filter(|t| !t.trim().is_empty()) else {
                return Err(WorkflowError::BadData(format!(
                    "Mattermost connection is missing a default team ID to look up channel \"{trimmed}\"."
                )));
            };
            let lookup_url = format!("{base}/api/v4/teams/{team_id}/channels/name/{trimmed}");
            let ips = self.resolve_and_validate_url(&lookup_url).await?;
            let mut headers = HeaderMap::new();
            let bearer =
                HeaderValue::from_str(&format!("Bearer {access_token}")).map_err(|_| {
                    WorkflowError::BadData("Invalid Mattermost access token header.".to_owned())
                })?;
            headers.insert(http::header::AUTHORIZATION, bearer);
            let resp = send_pinned_request_direct(
                &self.ssrf_policy,
                &RetryConfig::default(),
                Method::GET,
                &lookup_url,
                ips,
                headers,
                None,
            )
            .await
            .map_err(|err| {
                WorkflowError::ServiceUnavailable(format!(
                    "Mattermost channel lookup failed: {err}"
                ))
            })?;
            if !resp.status.is_success() {
                return Err(WorkflowError::BadData(format!(
                    "Mattermost channel \"{trimmed}\" was not found (HTTP {}).",
                    resp.status.as_u16()
                )));
            }
            let parsed: Value = serde_json::from_slice(&resp.body).unwrap_or(Value::Null);
            parsed
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .ok_or_else(|| {
                    WorkflowError::BadData(format!(
                        "Mattermost channel \"{trimmed}\" was not found."
                    ))
                })?
        };

        let post_url = format!("{base}/api/v4/posts");
        let ips = self.resolve_and_validate_url(&post_url).await?;
        let mut headers = HeaderMap::new();
        let bearer = HeaderValue::from_str(&format!("Bearer {access_token}")).map_err(|_| {
            WorkflowError::BadData("Invalid Mattermost access token header.".to_owned())
        })?;
        headers.insert(http::header::AUTHORIZATION, bearer);
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        let payload = serde_json::to_vec(&json!({
            "channel_id": channel_id,
            "message": fit_text_to_length(text, MATTERMOST_MAX_MESSAGE_CHARS),
        }))
        .map_err(|err| WorkflowError::Internal(err.to_string()))?;

        let resp = send_pinned_request_direct(
            &self.ssrf_policy,
            &RetryConfig::default(),
            Method::POST,
            &post_url,
            ips,
            headers,
            Some(Bytes::from(payload)),
        )
        .await
        .map_err(|err| {
            WorkflowError::ServiceUnavailable(format!("Mattermost API failed: {err}"))
        })?;
        if !resp.status.is_success() {
            return Err(WorkflowError::ServiceUnavailable(format!(
                "Mattermost API returned HTTP {}",
                resp.status.as_u16()
            )));
        }
        Ok(json!({
            "delivered": true,
            "channel": channel_id,
            "kind": "mattermost",
        }))
    }
}

#[async_trait]
impl IntegrationBackend for LiveIntegrationBackend {
    async fn execute_integration(
        &self,
        component_id: &str,
        project_id: &str,
        args: &Map<String, Value>,
    ) -> Result<Value, WorkflowError> {
        match component_id {
            "send-email" => self.execute_send_email(args).await,
            "send-sms" => self.execute_send_sms(project_id, args).await,
            "make-call" | "send-call" => self.execute_make_call(project_id, args).await,
            "slack-send-message-to-channel" => self.execute_slack(project_id, args).await,
            "microsoft-teams-send-message-to-channel" => {
                self.execute_teams(project_id, args).await
            }
            "discord-send-message-to-channel" => self.execute_discord(args).await,
            "mattermost-send-message-to-channel" => self.execute_mattermost(args).await,
            "telegram-send-message-to-chat" => self.execute_telegram(args).await,
            "send-webhook" | "outgoing-webhook" | "webhook-send" => {
                self.execute_webhook(args).await
            }
            "request-approval-notify" => {
                self.execute_request_approval_notify(project_id, args).await
            }
            "page-users"
            | "page-team"
            | "page-on-call"
            | "page-on-call-policy"
            | "runbook-run"
            | "ai-generate-text"
            | "incident-from-another-tool"
            | "alert-from-another-tool"
            | "zabbix-update-problem"
            | "openstack-propose-fix"
            | "verify-production-health"
            | "get-files-from-markdown"
            | "get-attachments-from-record"
            | "irc-send-message-to-channel" => Err(WorkflowError::BadData(format!(
                "Component '{component_id}' requires full workflow step execution context (execute_step)."
            ))),
            _ => Err(WorkflowError::ServiceUnavailable(format!(
                "Integration component '{component_id}' is not supported by LiveIntegrationBackend"
            ))),
        }
    }

    async fn execute_step(
        &self,
        component_id: &str,
        args: &Map<String, Value>,
        ctx: &mut ComponentRunContext<'_>,
    ) -> Result<ComponentRunOutcome, WorkflowError> {
        match component_id {
            "page-users" | "page-team" | "page-on-call" | "page-on-call-policy" => {
                run_on_call_page_step(
                    component_id,
                    args,
                    self.on_call_page_backend.as_deref(),
                    ctx,
                )
                .await
            }
            "runbook-run" => run_runbook_step(args, self.runbook_backend.as_deref(), ctx).await,
            "ai-generate-text" => run_ai_generate_text(args, self.ai_backend.as_deref(), ctx).await,
            "incident-from-another-tool" => {
                run_from_another_tool(FromAnotherToolKind::Incident, args, ctx).await
            }
            "alert-from-another-tool" => {
                run_from_another_tool(FromAnotherToolKind::Alert, args, ctx).await
            }
            "zabbix-update-problem" => {
                run_zabbix_update_problem(
                    args,
                    self.egress_ssrf_policy(),
                    self.dns_lookup.as_ref(),
                    ctx.logs,
                )
                .await
            }
            "openstack-propose-fix" => {
                run_openstack_propose_fix(args, self.openstack_fix_proposer.as_deref(), ctx).await
            }
            "verify-production-health" => {
                run_verify_production_health(args, self.production_health_reader.as_deref(), ctx)
                    .await
            }
            "get-files-from-markdown" => run_get_files_from_markdown(args, ctx).await,
            "get-attachments-from-record" => run_get_attachments_from_record(args, ctx).await,
            "irc-send-message-to-channel" => {
                run_irc_send_message(
                    args,
                    self.egress_ssrf_policy(),
                    self.irc_tls_connector.as_deref(),
                    ctx,
                )
                .await
            }
            _ => {
                match self
                    .execute_integration(component_id, ctx.project_id, args)
                    .await
                {
                    Ok(answer) => Ok(ComponentRunOutcome::ok("success", answer)),
                    Err(err) => {
                        let error = err.to_string();
                        ctx.logs.push(format!("{component_id} failed: {error}"));
                        Ok(ComponentRunOutcome::ok("error", json!({ "error": error })))
                    }
                }
            }
        }
    }
}

/// Builds Microsoft Teams' Workflows-compatible Adaptive Card envelope (matching Node's
/// `MicrosoftTeams/SendMessageToChannel.ts`).
pub fn build_teams_workflow_adaptive_card(title: Option<&str>, text: &str) -> Value {
    let mut body = Vec::new();
    if let Some(t) = title.map(str::trim).filter(|t| !t.is_empty()) {
        body.push(json!({
            "type": "TextBlock",
            "weight": "Bolder",
            "size": "Medium",
            "wrap": true,
            "text": t,
        }));
    }
    body.push(json!({
        "type": "TextBlock",
        "wrap": true,
        "text": text,
    }));
    json!({
        "type": "message",
        "attachments": [
            {
                "contentType": "application/vnd.microsoft.card.adaptive",
                "contentUrl": null,
                "content": {
                    "$schema": "http://adaptivecards.io/schemas/adaptive-card.json",
                    "msteams": {
                        "width": "Full",
                    },
                    "type": "AdaptiveCard",
                    "version": "1.2",
                    "body": body,
                }
            }
        ]
    })
}

/// Fits `text` within `max_chars` characters, appending an ellipsis note when truncated
/// (matching Node's `MessageFit.fitTextToLength` for Discord 2,000 & Mattermost 16,383 limits).
pub fn fit_text_to_length(text: &str, max_chars: usize) -> String {
    let char_count = text.chars().count();
    if char_count <= max_chars {
        return text.to_owned();
    }
    let suffix = "… (truncated)";
    let suffix_chars = suffix.chars().count();
    if max_chars <= suffix_chars {
        return text.chars().take(max_chars).collect();
    }
    let head: String = text.chars().take(max_chars - suffix_chars).collect();
    format!("{head}{suffix}")
}

fn resolve_teams_channel_id(
    misc: Option<&Map<String, Value>>,
    team_id: &str,
    channel_name: &str,
) -> Option<String> {
    let target_lower = channel_name.trim().to_ascii_lowercase();
    let misc = misc?;
    if let Some(team) = misc
        .get("availableTeams")
        .and_then(Value::as_object)
        .and_then(|teams| teams.get(team_id))
        .and_then(Value::as_object)
    {
        if let Some(channels) = team.get("channels").and_then(Value::as_object) {
            for (cid, cname) in channels {
                if cid == channel_name
                    || cname
                        .as_str()
                        .is_some_and(|n| n.trim().to_ascii_lowercase() == target_lower)
                {
                    return Some(cid.clone());
                }
            }
        }
        if let Some(channels) = team.get("channels").and_then(Value::as_array) {
            for ch in channels {
                let cid = ch.get("id").and_then(Value::as_str);
                let cname = ch
                    .get("name")
                    .or_else(|| ch.get("displayName"))
                    .and_then(Value::as_str);
                if cid == Some(channel_name)
                    || cname.is_some_and(|n| n.trim().to_ascii_lowercase() == target_lower)
                {
                    return cid.map(ToString::to_string);
                }
            }
        }
    }
    None
}

fn parse_mattermost_credentials(
    auth_token: &str,
    misc_data: Option<&Value>,
) -> Option<(String, String, Option<String>)> {
    let token_json = serde_json::from_str::<Value>(auth_token).ok();
    let read_field = |key: &str| -> Option<String> {
        token_json
            .as_ref()
            .and_then(|v| v.get(key))
            .or_else(|| misc_data.and_then(|v| v.get(key)))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let server = read_field("serverUrl")?.trim_end_matches('/').to_owned();
    if server.is_empty() {
        return None;
    }
    let bot_token = token_json
        .as_ref()
        .and_then(|v| {
            v.get("botToken")
                .or_else(|| v.get("accessToken"))
                .or_else(|| v.get("token"))
        })
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            let t = auth_token.trim();
            (!t.is_empty()).then(|| t.to_owned())
        })?;
    Some((server, bot_token, read_field("teamId")))
}

fn optional_str(args: &Map<String, Value>, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(val) = args.get(*key) {
            let text = match val {
                Value::String(s) => s.trim().to_owned(),
                Value::Number(n) => n.to_string(),
                _ => continue,
            };
            if !text.is_empty() {
                return Some(text);
            }
        }
    }
    None
}

fn required_str(args: &Map<String, Value>, keys: &[&str]) -> Result<String, WorkflowError> {
    optional_str(args, keys).ok_or_else(|| {
        let primary = keys.first().copied().unwrap_or("value");
        WorkflowError::BadData(format!("{primary} is required"))
    })
}

/// Validates Node's `TELEGRAM_BOT_TOKEN_REGEX` (`^\d+:[A-Za-z0-9_-]+$`) so a malformed token
/// can never inject path segments or query strings into the Telegram Bot API URL.
fn is_valid_telegram_bot_token(token: &str) -> bool {
    let Some((bot_id, secret)) = token.split_once(':') else {
        return false;
    };
    !bot_id.is_empty()
        && bot_id.bytes().all(|b| b.is_ascii_digit())
        && !secret.is_empty()
        && secret
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_integration_backend_wires_default_irc_tls_connector() {
        let backend = LiveIntegrationBackend::new();
        assert!(
            backend.irc_tls_connector.is_some(),
            "LiveIntegrationBackend::new() must provide a default RustlsIrcTlsConnector"
        );
    }
}
