//! Alternative telephony provider dispatcher (all 10 alternative providers) and webhook signing/verification.

#[cfg(any(test, feature = "testkit"))]
pub use super::alternative_signing::build_telnyx_texml;
pub use super::alternative_signing::{
    build_azure_acs_recognize_payload, build_plivo_voice_xml, build_plivo_voice_xml_with_steps,
    build_polly_ssml, build_sinch_ace_dtmf_svaml, build_telnyx_texml_with_gather,
    resolve_polly_voice_id, sign_sinch_voice_request, sign_sip_voice_gateway_payload,
    sign_vonage_jwt, strip_leading_plus, verify_sip_voice_gateway_signature,
};
use super::gateway_client::fit_gateway_message;
use super::provider_words::{not_allowed, provider_name};
use super::providers::{self, sip, Asker, Message};
use super::twilio_client::ca_bundle_contents;
use super::*;
use crate::aws_sts::AwsStsClient;
use crate::custom_channel::webhook_ssrf_policy_from_process_env;
use crate::installation_brand::installation_brand;
use crate::smpp_snpp::{
    format_snpp_pager_id, has_unsafe_tcp_host_char, send_smpp_sms, send_snpp_page, SmppSendRequest,
    SnppSendRequest, DEFAULT_SMPP_PORT, DEFAULT_SNPP_PORT, DEFAULT_SNPP_TIMEOUT,
};
use base64::engine::general_purpose::STANDARD;
use chrono::Utc;
use ou_cache::CacheBackend;
use ou_delivery_ledger::DeliveryConfig;
use ou_http_kit::{pinned_client, trusting_only, trusting_process_roots, SsrfPolicy};
use ou_markdown::{fit_text_to_length, MAX_SMS_LENGTH, TRUNCATED_TEXT_NOTE_PLAIN};
use ou_runtime::job_places::WaitsOutside;
use reqwest::{redirect, Client};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;
use subtle::ConstantTimeEq;
use url::Url;
use uuid::Uuid;

// ============================================================================
// 5. Alternative Telephony Provider Dispatcher (All 10 Alternative Providers)
// ============================================================================

/// Supported SMS / Outbound Voice telephony providers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TelephonyProviderKind {
    /// Native Twilio integration.
    Twilio,
    /// Self-hosted Call & SMS Gateway (`version: 1`).
    Gateway,
    /// Custom HTTP Template webhook provider.
    HttpTemplate,
    /// AWS End User Messaging SMS / Voice v2 (`pinpoint-sms-voice-v2`).
    AwsEndUserMessaging,
    /// Amazon SNS SMS (`sns`).
    AmazonSns,
    /// Telnyx Messaging / TeXML Call Control v2.
    Telnyx,
    /// Vonage SMS / Voice API (RS256 Application JWT for Voice).
    Vonage,
    /// Plivo SMS / Voice API.
    Plivo,
    /// Azure Communication Services (ACS).
    AzureAcs,
    /// Sinch SMS / Voice API (Application HMAC-SHA256 for Voice).
    Sinch,
    /// SIP Voice Gateway HTTP bridge (`X-OneUptime-Signature: sha256=...`).
    SipVoiceGateway,
    /// Direct SMPP v3.4 SMSC transport over TCP/TLS.
    Smpp,
    /// Direct RFC 1861 SNPP paging transport over TCP/TLS.
    Snpp,
}

impl TelephonyProviderKind {
    /// Whether it sends SMS, or, when `is_call`, makes calls (`CALL_AND_SMS_PROVIDER_CATALOG`).
    pub(crate) const fn can(self, is_call: bool) -> bool {
        match self {
            Self::AmazonSns | Self::Smpp | Self::Snpp => !is_call,
            Self::SipVoiceGateway => is_call,
            _ => true,
        }
    }

    /// Whether it is told what a message is about ([`super::MessageAbout`]).
    pub fn is_told_about(self) -> bool {
        matches!(self, Self::Gateway | Self::HttpTemplate)
    }

    /// What a message through it is handed to, as `notification.send.count` names it
    /// (`getCallAndSmsProvider`).
    pub fn delivery_provider(self) -> ou_delivery_ledger::DeliveryProvider {
        use ou_delivery_ledger::DeliveryProvider;
        match self {
            Self::Twilio => DeliveryProvider::Twilio,
            Self::Gateway => DeliveryProvider::SmsAndCallGateway,
            Self::HttpTemplate => DeliveryProvider::HttpTemplate,
            Self::AwsEndUserMessaging => DeliveryProvider::AwsEndUserMessaging,
            Self::AmazonSns => DeliveryProvider::AmazonSns,
            Self::Telnyx => DeliveryProvider::Telnyx,
            Self::Vonage => DeliveryProvider::Vonage,
            Self::Plivo => DeliveryProvider::Plivo,
            Self::AzureAcs => DeliveryProvider::AzureCommunicationServices,
            Self::Sinch => DeliveryProvider::Sinch,
            Self::SipVoiceGateway => DeliveryProvider::SipVoiceGateway,
            Self::Smpp => DeliveryProvider::Smpp,
            Self::Snpp => DeliveryProvider::Snpp,
        }
    }
}

/// Result of dispatching an SMS or Voice call via [`AlternativeTelephonyDispatcher`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderDispatchResult {
    /// Provider kind used.
    pub provider: TelephonyProviderKind,
    /// Provider external message/call ID, if returned.
    pub external_id: Option<String>,
    /// HTTP status code returned by the provider.
    pub status_code: u16,
    /// How a call ended, when the provider says so in its answer already.
    pub call_end: Option<CallEnd>,
}

impl ProviderDispatchResult {
    /// What Twilio took, by the ID it gave it.
    pub fn by_twilio(sid: String) -> Self {
        Self {
            provider: TelephonyProviderKind::Twilio,
            external_id: Some(sid),
            status_code: 201,
            call_end: None,
        }
    }
}

/// Where each provider's answer names the message or call it took, as Node's
/// `Providers/*` read them: HTTP template and Sinch SMS `id`, Telnyx `data.id` and
/// `data.call_control_id`, Plivo `message_uuid[0]` and `request_uuid`, Vonage
/// `message_uuid`, `messages[0].message-id` and `uuid`, AWS `MessageId`, Azure ACS
/// `value[0].messageId` and `callConnectionId`, Sinch and SIP voice gateway `callId`.
const PROVIDER_MESSAGE_ID_POINTERS: [&str; 17] = [
    "/id",
    "/data/id",
    "/data/call_sid",
    "/data/sid",
    "/data/call_control_id",
    "/call_sid",
    "/sid",
    "/message_uuid",
    "/message_uuid/0",
    "/request_uuid",
    "/request_uuid/0",
    "/messages/0/message-id",
    "/uuid",
    "/MessageId",
    "/value/0/messageId",
    "/callConnectionId",
    "/callId",
];

/// The ID a provider's answer gives the message or call it took.
pub(super) fn provider_message_id(answer: &Value) -> Option<String> {
    PROVIDER_MESSAGE_ID_POINTERS.iter().find_map(|pointer| {
        let id = answer.pointer(pointer)?.as_str()?.trim();
        (!id.is_empty()).then(|| id.to_owned())
    })
}

/// How the call ended that a SIP voice gateway was asked for, which it says in its answer when it
/// waits for the end (`syncOutcome`).
pub(super) fn sip_call_end(answer: &Value) -> Option<CallEnd> {
    let outcome = answer.get("outcome")?.as_str()?.trim().to_ascii_lowercase();
    match outcome.as_str() {
        "answered" => Some(CallEnd::Answered { seconds: None }),
        "busy" => Some(CallEnd::Busy),
        "no-answer" => Some(CallEnd::RangOut),
        "failed" => Some(CallEnd::NotConnected),
        _ => None,
    }
}

/// Why a SIP voice gateway could not place a call, which it says in a 2xx answer.
pub(super) fn failed_sip_call(cfg: &AlternativeProviderConfig, answer: &Value) -> Option<String> {
    if sip_call_end(answer) != Some(CallEnd::NotConnected) {
        return None;
    }
    let said = answer
        .get("statusMessage")
        .and_then(Value::as_str)
        .filter(|said| !said.trim().is_empty())
        .unwrap_or("SIP call failed.");
    Some(scrubbed_provider_text(said, &cfg.secrets()))
}

/// Where Twilio or the SMS and call gateway of `cfg` is asked, and what requests to it go out on:
/// to the addresses `asker` may reach, which were found at its host as it was asked, and to no
/// other. A redirect, which could lead anywhere, is not followed.
async fn server_of(
    asker: &Asker,
    cfg: &AlternativeProviderConfig,
    is_call: bool,
    timeout: Duration,
) -> Result<(String, Client), TelephonyError> {
    let url = Url::parse(cfg.base_url.trim()).map_or_else(
        |_| cfg.base_url.clone(),
        |url| String::from(asker.place_of(&url)),
    );
    let (url, addresses) = allowed_target(&asker.ssrf_policy, "Webhook URL", &url)
        .await
        .map_err(|refusal| {
            target_error(&refusal, not_allowed(cfg.kind, is_call, &refusal.words))
        })?;
    let own_ca = match cfg.kind {
        TelephonyProviderKind::Twilio => std::env::var_os(TWILIO_CA_BUNDLE),
        _ => None,
    };
    let builder = match own_ca {
        Some(path) => trusting_only(
            Client::builder(),
            &ca_bundle_contents(&path).map_err(TelephonyError::NotReached)?,
        ),
        None => trusting_process_roots(Client::builder()),
    };
    let builder = builder.redirect(redirect::Policy::none()).timeout(timeout);
    let client = pinned_client(builder, &url, addresses)
        .build()
        .map_err(|error| request_error(provider_name(cfg.kind, is_call), error))?;
    Ok((String::from(url), client))
}

/// Unified dispatcher across all alternative telephony providers.
#[derive(Clone)]
pub struct AlternativeTelephonyDispatcher {
    /// Waits before the second and third attempt to a Call & SMS Gateway (`[1s, 4s]`).
    pub gateway_retry_delays: [Duration; 2],
    /// When a request to Twilio is sent again.
    pub twilio_retry: TwilioRetryPolicy,
    pub(crate) asker: Asker,
    /// Signs in to AWS, by the installation's identity or a project's role.
    pub(super) aws: AwsStsClient,
    /// Where the installation's servers find what one of them keeps.
    pub(super) cache: Option<Arc<dyn CacheBackend>>,
    /// What the SMPP sessions it binds do with the delivery receipts their SMSCs send.
    smpp_receipts: Option<Arc<dyn crate::smpp_session::SmppReceipts>>,
}

impl std::fmt::Debug for AlternativeTelephonyDispatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AlternativeTelephonyDispatcher")
            .field("gateway_retry_delays", &self.gateway_retry_delays)
            .field("twilio_retry", &self.twilio_retry)
            .field("asker", &self.asker)
            .field("has_cache", &self.cache.is_some())
            .finish_non_exhaustive()
    }
}

impl Default for AlternativeTelephonyDispatcher {
    fn default() -> Self {
        Self::new()
    }
}

impl AlternativeTelephonyDispatcher {
    /// A dispatcher that reaches the servers the installation allows webhooks to reach: public
    /// ones, and of private networks what `ALLOW_PRIVATE_NETWORK_WEBHOOKS` and
    /// `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST` open.
    pub fn new() -> Self {
        Self {
            gateway_retry_delays: CALL_AND_SMS_GATEWAY_RETRY_DELAYS,
            twilio_retry: TwilioRetryPolicy::default(),
            asker: Asker::new(webhook_ssrf_policy_from_process_env()),
            aws: AwsStsClient::default(),
            cache: None,
            smpp_receipts: None,
        }
    }

    /// Hands the delivery receipts an SMSC sends on an SMPP session this
    /// dispatcher binds to `receipts`, which move each message's SMS log.
    #[must_use]
    pub fn with_smpp_receipts(
        mut self,
        receipts: Arc<dyn crate::smpp_session::SmppReceipts>,
    ) -> Self {
        self.smpp_receipts = Some(receipts);
        self
    }

    /// The same, with `ssrf_policy` for which servers it reaches.
    pub fn with_ssrf_policy(mut self, ssrf_policy: SsrfPolicy) -> Self {
        self.asker.ssrf_policy = ssrf_policy;
        self
    }

    /// Keeps in `cache` what the installation's other servers are to find: what a call through
    /// Azure is to say once it is answered, and which IAM roles were checked.
    #[must_use]
    pub fn with_cache(mut self, cache: Arc<dyn CacheBackend>) -> Self {
        self.aws.set_role_check_cache(Arc::clone(&cache));
        self.cache = Some(cache);
        self
    }

    /// In a test: does not wait between its tries, unless it is asked to.
    #[cfg(any(test, feature = "testkit"))]
    #[must_use]
    pub fn without_waits(mut self) -> Self {
        self.asker.first_wait = Duration::ZERO;
        self.gateway_retry_delays = [Duration::ZERO; 2];
        self
    }

    /// In a test: asks the server at `stand_in` instead of every provider, without waits.
    #[cfg(any(test, feature = "testkit"))]
    #[must_use]
    pub fn asking_instead(mut self, stand_in: Url) -> Self {
        let may_be_asked = stand_in
            .host_str()
            .and_then(ou_http_kit::AllowlistEntry::parse);
        self.asker.ssrf_policy.allowlist.extend(may_be_asked);
        self.asker.stand_in = Some(stand_in);
        self.without_waits()
    }

    /// In a test: signs in to AWS through `aws`.
    #[cfg(any(test, feature = "testkit"))]
    #[must_use]
    pub fn with_aws(mut self, aws: AwsStsClient) -> Self {
        self.aws = aws;
        self
    }

    /// Dispatches an SMS (`is_call == false`) or voice call (`is_call == true`)
    /// through the provider of `cfg`. A call says `message`, and then what its question adds.
    pub async fn dispatch(
        &self,
        cfg: &AlternativeProviderConfig,
        to: &str,
        message: &str,
        is_call: bool,
    ) -> Result<ProviderDispatchResult, TelephonyError> {
        let brand = installation_brand();
        let cfg = &*cfg.in_the_name_of(&brand);
        let message = &*brand.text(message);
        let fitted = if is_call {
            fit_gateway_message(message)
        } else {
            fit_text_to_length(message, MAX_SMS_LENGTH, TRUNCATED_TEXT_NOTE_PLAIN)
        };
        match cfg.kind {
            TelephonyProviderKind::Twilio => {
                let server = server_of(&self.asker, cfg, is_call, Duration::from_secs(30)).await?;
                self.dispatch_twilio(cfg, to, fitted, is_call, server).await
            }
            TelephonyProviderKind::Gateway => {
                let server = server_of(&self.asker, cfg, is_call, Duration::from_secs(10)).await?;
                self.dispatch_gateway(cfg, to, fitted, is_call, server)
                    .await
            }
            TelephonyProviderKind::Smpp => self.dispatch_smpp(cfg, to, fitted, is_call).await,
            TelephonyProviderKind::Snpp => self.dispatch_snpp(cfg, to, fitted, is_call).await,
            _ => {
                let message = Message::new(cfg, to, message, &fitted, is_call);
                providers::send(self, &message).await
            }
        }
    }

    async fn dispatch_smpp(
        &self,
        cfg: &AlternativeProviderConfig,
        to: &str,
        fitted: String,
        is_call: bool,
    ) -> Result<ProviderDispatchResult, TelephonyError> {
        if is_call {
            return Err(TelephonyError::Validation(
                "SMPP supports SMS delivery only, not voice calls.".to_owned(),
            ));
        }
        let (host, port, scheme_tls) =
            parse_tcp_endpoint(&cfg.base_url, DEFAULT_SMPP_PORT, "SMPP")?;
        let msg_id = send_smpp_sms(
            &self.asker.ssrf_policy,
            &SmppSendRequest {
                host,
                port,
                use_tls: cfg.use_tls || scheme_tls,
                system_id: cfg.api_key.clone(),
                password: cfg.api_secret.clone().unwrap_or_default(),
                source_addr: cfg.from.clone(),
                dest_addr: to.to_owned(),
                message: fitted,
                settings: cfg.smpp.clone(),
                custom_ca_pem: cfg.custom_ca_pem.clone(),
                reject_unauthorized: cfg.reject_unauthorized != Some(false),
            },
            self.smpp_receipts.clone(),
            if cfg.is_projects() {
                DeliveryConfig::Project
            } else {
                DeliveryConfig::Server
            },
        )
        .outside()
        .await?;
        Ok(ProviderDispatchResult {
            provider: TelephonyProviderKind::Smpp,
            external_id: msg_id,
            status_code: 200,
            call_end: None,
        })
    }

    async fn dispatch_snpp(
        &self,
        cfg: &AlternativeProviderConfig,
        to: &str,
        fitted: String,
        is_call: bool,
    ) -> Result<ProviderDispatchResult, TelephonyError> {
        if is_call {
            return Err(TelephonyError::Validation(
                "SNPP supports paging/SMS delivery only, not voice calls.".to_owned(),
            ));
        }
        let (host, port, scheme_tls) =
            parse_tcp_endpoint(&cfg.base_url, DEFAULT_SNPP_PORT, "SNPP")?;
        // A port that is no integer from 1 to 65535 is written as 0 (`isValidPort`).
        if port == 0 {
            return Err(TelephonyError::Validation(
                "SNPP: Port must be an integer between 1 and 65535.".to_owned(),
            ));
        }
        let resp = send_snpp_page(
            &self.asker.ssrf_policy,
            &SnppSendRequest {
                host,
                port,
                use_tls: cfg.use_tls || scheme_tls,
                login_id: (!cfg.api_key.trim().is_empty()).then(|| cfg.api_key.clone()),
                password: cfg.api_secret.clone(),
                pager_id: format_snpp_pager_id(to),
                message: fitted,
                use_multi_line_data: cfg.snpp.use_multi_line_data,
                timeout: cfg
                    .snpp
                    .timeout_ms
                    .map_or(DEFAULT_SNPP_TIMEOUT, Duration::from_millis),
                custom_ca_pem: cfg.custom_ca_pem.clone(),
                reject_unauthorized: cfg.reject_unauthorized != Some(false),
            },
        )
        .outside()
        .await?;
        Ok(ProviderDispatchResult {
            provider: TelephonyProviderKind::Snpp,
            external_id: (!resp.text.is_empty()).then_some(resp.text),
            status_code: resp.code,
            call_end: None,
        })
    }

    /// Calls `POST {base}/test` on a SIP Voice Gateway (`rust/crates/ou-sip-gateway/src/server.rs`).
    pub async fn test_sip_voice_gateway(
        &self,
        cfg: &AlternativeProviderConfig,
    ) -> Result<Value, TelephonyError> {
        sip::test(&self.asker, cfg).await
    }

    /// Through Twilio, as [`TwilioClient`] sends.
    async fn dispatch_twilio(
        &self,
        cfg: &AlternativeProviderConfig,
        to: &str,
        message: String,
        is_call: bool,
        (url, client): (String, Client),
    ) -> Result<ProviderDispatchResult, TelephonyError> {
        let mut twilio = TwilioClient::from_parts(
            cfg.api_key.clone(),
            cfg.api_secret.clone().unwrap_or_default(),
            cfg.from.clone(),
            Some(url),
        );
        twilio.client = Ok(client);
        twilio.retry = self.twilio_retry;
        let sid = if is_call {
            twilio
                .make_call(
                    to,
                    &[TwimlStep::Say { message }, TwimlStep::Hangup],
                    "en-US",
                    None,
                    None,
                    None,
                )
                .await?
        } else {
            twilio.send_sms(to, &message, None).await?
        };
        Ok(ProviderDispatchResult::by_twilio(sid))
    }

    /// Through a Call & SMS Gateway, as [`CallAndSmsGatewayClient`] sends. The request's
    /// `id` is the message's provider ID (Node `GatewaySmsProvider.ts`): the gateway's
    /// status callbacks name it.
    async fn dispatch_gateway(
        &self,
        cfg: &AlternativeProviderConfig,
        to: &str,
        message: String,
        is_call: bool,
        (url, client): (String, Client),
    ) -> Result<ProviderDispatchResult, TelephonyError> {
        let mut gateway = CallAndSmsGatewayClient::new(url, cfg.api_key.clone());
        gateway.client = client;
        gateway.retry_delays = self.gateway_retry_delays;
        let event = if is_call {
            CallAndSmsGatewayEvent::Call
        } else {
            CallAndSmsGatewayEvent::Sms
        };
        let id = cfg
            .call_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        let payload = build_call_and_sms_gateway_payload(&GatewayPayloadInput {
            event,
            id: id.clone(),
            sent_at: Utc::now(),
            to: Some(to.to_owned()),
            message,
            is_sensitive: cfg.about.is_sensitive,
            project: cfg.about.project.clone(),
            actions: cfg.about.links.clone(),
            in_language: cfg.about.in_language.clone(),
            status_callback_url: cfg.status_callback_url.clone(),
        });
        let outcome = gateway.send(event, &payload).await;
        match outcome.status_code {
            Some(status_code) if outcome.delivered => Ok(ProviderDispatchResult {
                provider: TelephonyProviderKind::Gateway,
                external_id: Some(id),
                status_code,
                call_end: None,
            }),
            Some(status_code) => Err(TelephonyError::Provider {
                provider: "Gateway".to_owned(),
                status_code,
                message: outcome.message,
            }),
            // Too long to be sent at all.
            None if outcome.attempts == 0 => Err(TelephonyError::Validation(outcome.message)),
            None => Err(TelephonyError::Transport(outcome.message)),
        }
    }
}

fn parse_tcp_endpoint(
    raw: &str,
    default_port: u16,
    label: &str,
) -> Result<(String, u16, bool), TelephonyError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(TelephonyError::Validation(format!(
            "{label}: host/endpoint URL is required."
        )));
    }
    let (scheme, authority) = match trimmed.split_once("://") {
        Some((scheme, rest)) => (scheme, rest),
        None => ("tcp", trimmed),
    };
    if authority.is_empty() || has_unsafe_tcp_host_char(authority) {
        return Err(TelephonyError::Validation(
            "Server host is not valid.".to_owned(),
        ));
    }
    let with_scheme = format!("{scheme}://{authority}");
    let parsed = Url::parse(&with_scheme)
        .map_err(|e| TelephonyError::Validation(format!("{label}: invalid endpoint URL: {e}")))?;
    if !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
        || !parsed.path().is_empty()
    {
        return Err(TelephonyError::Validation(
            "Server host is not valid.".to_owned(),
        ));
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| TelephonyError::Validation(format!("{label}: endpoint missing host.")))?
        .to_owned();
    if has_unsafe_tcp_host_char(&host) {
        return Err(TelephonyError::Validation(
            "Server host is not valid.".to_owned(),
        ));
    }
    let port = parsed.port().unwrap_or(default_port);
    let scheme_tls = matches!(
        parsed.scheme().to_ascii_lowercase().as_str(),
        "smpps" | "snpps" | "tls" | "https"
    );
    Ok((host, port, scheme_tls))
}

/// Plivo's V3 signature (`X-Plivo-Signature-V3`) of a request, as Plivo's own SDKs compute it
/// (`plivo-python`'s `signature_v3.py`): `base64(HMAC-SHA256(auth_token, canonical + "." +
/// nonce))`. `canonical` is the URL's origin and path, `"?"` and its query sorted by key and
/// value, and for a POST `"."` and its form parameters sorted by key, each `key + value` (a
/// key's values sorted). Without a query the parameters come right after the `"?"`: Node
/// (`computePlivoV3Signature`) wrote a `"."` there too, and refused what Plivo had signed.
fn plivo_v3_signature(
    auth_token: &str,
    url: &Url,
    post_params: &BTreeMap<String, Vec<String>>,
    nonce: &str,
) -> String {
    let mut query: Vec<(String, String)> = url
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    query.sort();
    let query: Vec<String> = query.iter().map(|(k, v)| format!("{k}={v}")).collect();
    let post_part: String = post_params
        .iter()
        .map(|(key, values)| {
            let mut pairs: Vec<String> = values.iter().map(|v| format!("{key}{v}")).collect();
            pairs.sort();
            pairs.concat()
        })
        .collect();
    let mut canonical = format!("{}{}", url.origin().ascii_serialization(), url.path());
    if !query.is_empty() || !post_part.is_empty() {
        canonical.push('?');
        canonical.push_str(&query.join("&"));
    }
    if !query.is_empty() && !post_part.is_empty() {
        canonical.push('.');
    }
    canonical.push_str(&post_part);
    canonical.push('.');
    canonical.push_str(nonce);
    STANDARD.encode(hmac_sha256(auth_token.as_bytes(), canonical.as_bytes()))
}

/// Verifies Plivo's V3 webhook signature header — one or more comma-separated
/// signatures — in constant time (Node `verifyPlivoV3Signature`). `post_params`
/// are a POST's form parameters (empty for a GET); a missing nonce, signature or token,
/// or a URL that cannot be read, never verifies.
pub fn verify_plivo_v3_signature(
    auth_token: &str,
    url: &str,
    post_params: &BTreeMap<String, Vec<String>>,
    nonce: &str,
    signature_header: &str,
) -> bool {
    let (auth_token, nonce, signature_header) =
        (auth_token.trim(), nonce.trim(), signature_header.trim());
    if auth_token.is_empty() || nonce.is_empty() || signature_header.is_empty() {
        return false;
    }
    let Ok(url) = Url::parse(url) else {
        return false;
    };
    let expected = plivo_v3_signature(auth_token, &url, post_params, nonce);
    signature_header
        .split(',')
        .map(str::trim)
        .any(|candidate| bool::from(candidate.as_bytes().ct_eq(expected.as_bytes())))
}

#[cfg(test)]
mod alternative_providers_unit_tests {
    use super::*;
    use ou_http_kit::{AllowlistEntry, SsrfPolicy};

    fn local_dispatcher() -> AlternativeTelephonyDispatcher {
        AlternativeTelephonyDispatcher::new().with_ssrf_policy(SsrfPolicy {
            allow_private_networks: true,
            allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
            ..SsrfPolicy::default()
        })
    }

    #[tokio::test]
    async fn provider_delivery_mapping_and_validation_errors(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Every TelephonyProviderKind::delivery_provider arm
        for kind in [
            TelephonyProviderKind::Twilio,
            TelephonyProviderKind::Gateway,
            TelephonyProviderKind::HttpTemplate,
            TelephonyProviderKind::AwsEndUserMessaging,
            TelephonyProviderKind::AmazonSns,
            TelephonyProviderKind::Telnyx,
            TelephonyProviderKind::Vonage,
            TelephonyProviderKind::Plivo,
            TelephonyProviderKind::AzureAcs,
            TelephonyProviderKind::Sinch,
            TelephonyProviderKind::SipVoiceGateway,
            TelephonyProviderKind::Smpp,
            TelephonyProviderKind::Snpp,
        ] {
            let _ = kind.delivery_provider();
        }

        // Vonage JWT validation errors (missing app id, non-PEM, bad base64, PKCS#1 bad DER)
        assert!(sign_vonage_jwt("", "pem", 1_700_000_000, 300).is_err());
        assert!(sign_vonage_jwt("app-1", "not-a-pem", 1_700_000_000, 300).is_err());
        assert!(sign_vonage_jwt(
            "app-1",
            "-----BEGIN PRIVATE KEY-----\n!!!bad!!!\n-----END PRIVATE KEY-----",
            1_700_000_000,
            300,
        )
        .is_err());
        assert!(sign_vonage_jwt(
            "app-1",
            "-----BEGIN RSA PRIVATE KEY-----\nAAAA\n-----END RSA PRIVATE KEY-----",
            1_700_000_000,
            300,
        )
        .is_err());

        // Sinch voice auth validation errors + empty body MD5 branch
        assert!(sign_sinch_voice_request(
            "POST",
            "/v1",
            "",
            "application/json",
            "",
            "sec",
            "2025-01-01T00:00:00Z"
        )
        .is_err());
        assert!(sign_sinch_voice_request(
            "POST",
            "/v1",
            "",
            "application/json",
            "key",
            "!!!bad!!!",
            "2025-01-01T00:00:00Z"
        )
        .is_err());
        let (auth_hdr, ts_hdr) = sign_sinch_voice_request(
            "POST",
            "/v1/callouts",
            "",
            "application/json",
            "app-k",
            &STANDARD.encode(b"super-secret-key"),
            "2025-01-01T00:00:00Z",
        )?;
        assert!(auth_hdr.starts_with("Application app-k:"));
        assert_eq!(ts_hdr, "2025-01-01T00:00:00Z");

        let dispatcher = local_dispatcher();

        // SMPP & SNPP refuse voice calls
        let smpp_cfg = AlternativeProviderConfig {
            kind: TelephonyProviderKind::Smpp,
            base_url: "smpp://127.0.0.1:2775".to_owned(),
            ..AlternativeProviderConfig::default()
        };
        assert!(dispatcher
            .dispatch(&smpp_cfg, "+15551234567", "hi", true)
            .await
            .is_err_and(|e| e.to_string().contains("SMS delivery only")));

        let snpp_cfg = AlternativeProviderConfig {
            kind: TelephonyProviderKind::Snpp,
            base_url: "snpp://127.0.0.1:444".to_owned(),
            ..AlternativeProviderConfig::default()
        };
        assert!(dispatcher
            .dispatch(&snpp_cfg, "+15551234567", "hi", true)
            .await
            .is_err_and(|e| e.to_string().contains("paging/SMS")));

        // SMPP & SNPP refuse hosts with userinfo, fragment, path, query, backslash, or whitespace
        for bad_host in [
            "127.0.0.1@public.example",
            "public.example#x",
            "public.example/path",
            "public.example?q=1",
            "public.example\\x",
            "public example",
            "public\texample",
            "public\nexample",
        ] {
            for raw in [
                format!("smpp://{bad_host}:2775"),
                format!("snpp://{bad_host}:444"),
                bad_host.to_owned(),
            ] {
                assert_eq!(
                    parse_tcp_endpoint(&raw, 2775, "SMPP")
                        .err()
                        .map(|e| e.to_string())
                        .as_deref(),
                    Some("Server host is not valid."),
                    "{raw:?}"
                );
            }
            let bad_smpp = AlternativeProviderConfig {
                kind: TelephonyProviderKind::Smpp,
                base_url: format!("smpp://{bad_host}:2775"),
                api_key: "esme".to_owned(),
                api_secret: Some("secret".to_owned()),
                ..AlternativeProviderConfig::default()
            };
            assert_eq!(
                dispatcher
                    .dispatch(&bad_smpp, "+15551234567", "hi", false)
                    .await
                    .err()
                    .map(|e| e.to_string())
                    .as_deref(),
                Some("Server host is not valid."),
                "SMPP dispatch {bad_host:?}"
            );
            let bad_snpp = AlternativeProviderConfig {
                kind: TelephonyProviderKind::Snpp,
                base_url: format!("snpp://{bad_host}:444"),
                ..AlternativeProviderConfig::default()
            };
            assert_eq!(
                dispatcher
                    .dispatch(&bad_snpp, "+15551234567", "hi", false)
                    .await
                    .err()
                    .map(|e| e.to_string())
                    .as_deref(),
                Some("Server host is not valid."),
                "SNPP dispatch {bad_host:?}"
            );
        }

        Ok(())
    }
}
