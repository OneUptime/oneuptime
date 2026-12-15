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
use ou_http_kit::{send_pinned_request_direct, RetryConfig, SsrfPolicy};
use ou_notifications::email::{
    EmailMessage, MailTransport, SmtpAuth, SmtpRetries, SmtpTimeouts, SmtpTlsMode, SmtpTransport,
};
use ou_notifications::messaging_push::{
    is_valid_discord_webhook_url, send_signed_webhook, TelegramClient, TelegramMessage,
};
use ou_notifications::slack::{
    build_slack_blocks, is_valid_slack_incoming_webhook_url, SlackBlockInput, SlackClient,
};
use ou_notifications::teams::{
    build_incoming_webhook_message_card, is_valid_teams_incoming_webhook_url,
};
use ou_notifications::voice_sms::{
    build_call_and_sms_gateway_payload, CallAndSmsGatewayClient, CallAndSmsGatewayEvent,
    GatewayPayloadInput, TwilioClient, TwimlStep,
};
use ou_sandbox::DnsLookup;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use url::Url;
use uuid::Uuid;

use crate::components::{default_dns_lookup, IntegrationBackend};
use crate::types::WorkflowError;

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
}

/// PostgreSQL-backed [`WorkspaceAuthLoader`] querying `"WorkspaceProjectAuthToken"`.
#[derive(Clone)]
pub struct PgWorkspaceAuthLoader {
    pool: PgPool,
}

impl fmt::Debug for PgWorkspaceAuthLoader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgWorkspaceAuthLoader")
            .finish_non_exhaustive()
    }
}

impl PgWorkspaceAuthLoader {
    /// Creates a new PostgreSQL workspace auth loader.
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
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
        Ok(row
            .and_then(|(tok,)| tok)
            .map(|t| t.trim().to_owned())
            .filter(|t| !t.is_empty()))
    }
}

/// Production [`IntegrationBackend`] executing real outbound Email, SMS, Voice Call, Slack,
/// Microsoft Teams, Discord, Telegram, Mattermost, and Webhook workflow steps with SSRF checks.
#[derive(Clone)]
pub struct LiveIntegrationBackend {
    /// Optional default mail transport used when a `send-email` step omits `smtp-host`.
    mail_transport: Option<Arc<dyn MailTransport>>,
    /// Optional Twilio client for `send-sms` and `make-call` / `send-call` steps.
    twilio_client: Option<Arc<TwilioClient>>,
    /// Optional Call & SMS Gateway client used as fallback when `twilio_client` is absent.
    gateway_client: Option<Arc<CallAndSmsGatewayClient>>,
    /// Optional Slack API client for connected-workspace channel messages.
    slack_client: Option<Arc<SlackClient>>,
    /// Optional server-side loader for `WorkspaceProjectAuthToken` credentials (`#13926`).
    workspace_auth: Option<Arc<dyn WorkspaceAuthLoader>>,
    /// Optional Telegram Bot API client for `telegram-send-message-to-chat`.
    telegram_client: Option<Arc<TelegramClient>>,
    /// SSRF policy enforced on every outbound webhook and custom SMTP target.
    ssrf_policy: SsrfPolicy,
    /// DNS resolver used for SSRF validation and IP pinning.
    dns_lookup: Arc<dyn DnsLookup>,
    /// When `true` (default), enforces official provider webhook URL prefixes for Slack, Teams,
    /// and Discord (`hooks.slack.com`, `*.webhook.office.com`, `discord.com/api/webhooks`).
    enforce_provider_hosts: bool,
    /// Retry delays for signed outgoing webhooks (`send-webhook`).
    webhook_retry_delays: [Duration; 2],
}

impl fmt::Debug for LiveIntegrationBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LiveIntegrationBackend")
            .field("has_mail_transport", &self.mail_transport.is_some())
            .field("has_twilio_client", &self.twilio_client.is_some())
            .field("has_gateway_client", &self.gateway_client.is_some())
            .field("has_slack_client", &self.slack_client.is_some())
            .field("has_workspace_auth", &self.workspace_auth.is_some())
            .field("has_telegram_client", &self.telegram_client.is_some())
            .field("enforce_provider_hosts", &self.enforce_provider_hosts)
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
        Self {
            mail_transport: None,
            twilio_client: None,
            gateway_client: None,
            slack_client: Some(Arc::new(SlackClient::new("https://slack.com", true))),
            workspace_auth: None,
            telegram_client: Some(Arc::new(TelegramClient::new("https://api.telegram.org"))),
            ssrf_policy: SsrfPolicy::default(),
            dns_lookup: default_dns_lookup(),
            enforce_provider_hosts: true,
            webhook_retry_delays: [Duration::from_secs(1), Duration::from_secs(2)],
        }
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
        let body = optional_str(args, &["body", "html", "text"]).unwrap_or_default();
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
            let probe_url = format!("https://{smtp_host}:{port}/");
            self.ssrf_policy
                .validate_url_and_ips(&probe_url, &ips)
                .map_err(|e| {
                    WorkflowError::BadData(format!("SMTP host blocked by SSRF policy: {e}"))
                })?;
            let secure = args
                .get("secure")
                .map(|v| match v {
                    Value::Bool(b) => *b,
                    Value::String(s) => s.eq_ignore_ascii_case("true"),
                    Value::Number(n) => n.as_i64() == Some(1),
                    _ => false,
                })
                .unwrap_or(port == 465);
            let tls_mode = if secure {
                SmtpTlsMode::ImplicitTls
            } else {
                SmtpTlsMode::StartTls
            };
            let auth = match (
                optional_str(args, &["smtp-username", "smtpUsername"]),
                optional_str(args, &["smtp-password", "smtpPassword"]),
            ) {
                (Some(username), Some(password)) => SmtpAuth::Plain { username, password },
                _ => SmtpAuth::None,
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

        if let Some(twilio) = &self.twilio_client {
            let sid = twilio.send_sms(&to, &message, None).await.map_err(|e| {
                WorkflowError::ServiceUnavailable(format!("Twilio SMS failed: {e}"))
            })?;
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
            let outcome = gateway.send(CallAndSmsGatewayEvent::Sms, &payload).await;
            if outcome.delivered {
                return Ok(json!({ "delivered": true, "provider": "gateway" }));
            }
            return Err(WorkflowError::ServiceUnavailable(format!(
                "SMS gateway delivery failed: {}",
                outcome.message
            )));
        }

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

        if let Some(twilio) = &self.twilio_client {
            let steps = [TwimlStep::Say { message }];
            let sid = twilio
                .make_call(&to, &steps, "en-US", None, None, None)
                .await
                .map_err(|e| {
                    WorkflowError::ServiceUnavailable(format!("Twilio call failed: {e}"))
                })?;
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
            let outcome = gateway.send(CallAndSmsGatewayEvent::Call, &payload).await;
            if outcome.delivered {
                return Ok(json!({ "delivered": true, "provider": "gateway" }));
            }
            return Err(WorkflowError::ServiceUnavailable(format!(
                "Call gateway delivery failed: {}",
                outcome.message
            )));
        }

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

    async fn execute_teams(&self, args: &Map<String, Value>) -> Result<Value, WorkflowError> {
        let text = required_str(args, &["text", "message"])?;
        let webhook_url = required_str(args, &["webhook-url", "webhookUrl"])?;
        let title = optional_str(args, &["title"]).unwrap_or_else(|| "OneUptime".to_owned());
        if self.enforce_provider_hosts && !is_valid_teams_incoming_webhook_url(&webhook_url) {
            return Err(WorkflowError::BadData(
                "Invalid Microsoft Teams incoming webhook URL".to_owned(),
            ));
        }
        let card = build_incoming_webhook_message_card(&title, &text);
        self.post_pinned_json(&webhook_url, &card, "Microsoft Teams")
            .await
    }

    async fn execute_discord(&self, args: &Map<String, Value>) -> Result<Value, WorkflowError> {
        let text = required_str(args, &["text", "message", "content"])?;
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
        let text = required_str(args, &["text", "message"])?;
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
            "microsoft-teams-send-message-to-channel" => self.execute_teams(args).await,
            "discord-send-message-to-channel" => self.execute_discord(args).await,
            "mattermost-send-message-to-channel" => self.execute_mattermost(args).await,
            "telegram-send-message-to-chat" => self.execute_telegram(args).await,
            "send-webhook" | "outgoing-webhook" | "webhook-send" => {
                self.execute_webhook(args).await
            }
            _ => Err(WorkflowError::ServiceUnavailable(format!(
                "Integration component '{component_id}' is not supported by LiveIntegrationBackend"
            ))),
        }
    }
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
