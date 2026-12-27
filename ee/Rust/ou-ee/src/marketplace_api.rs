//! What the marketplace clients share, as Node's `MarketplaceApiError.ts`,
//! `MarketplaceHttp.ts`, the AWS JSON-RPC call of `AwsMarketplaceAPI.ts` and
//! `GoogleCloudMarketplaceAPI.ts` have it: one HTTP client with a deadline on
//! every request, the error a call that did not succeed raises, and the
//! Google Cloud APIs both OneUptime Cloud's marketplace billing and a
//! self-hosted installation bought on Google Cloud Marketplace call.

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{RsaKeyPair, RSA_PKCS1_SHA256};
use base64::alphabet;
use base64::engine::general_purpose::{STANDARD as BASE64_STD, URL_SAFE_NO_PAD};
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use base64::Engine as _;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_http_kit::trusting_process_roots;
use ou_notifications::email_providers::{encode_uri_component, sign_aws_request, AwsSignInput};
use parking_lot::Mutex;
use reqwest::{redirect, Client, Method};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;
use url::Position;

/// How long any marketplace request may take (`DEFAULT_MARKETPLACE_HTTP_TIMEOUT_IN_MS`):
/// a marketplace that takes a connection and never answers would otherwise hold
/// the usage report behind it.
pub const MARKETPLACE_HTTP_TIMEOUT: Duration = Duration::from_secs(30);

/// How much of a body goes into a message (`MarketplaceHttp.summarize`).
const SUMMARY_LENGTH: usize = 300;

/// Service Control check errors that mean Service Control could not check right now:
/// sending the same operation again may succeed.
pub(crate) const GOOGLE_CLOUD_RETRYABLE_CHECK_CODES: &[&str] = &[
    "SERVICE_STATUS_UNAVAILABLE",
    "BILLING_STATUS_UNAVAILABLE",
    "QUOTA_CHECK_UNAVAILABLE",
    "NAMESPACE_LOOKUP_UNAVAILABLE",
];

/// Service Control report errors (gRPC codes) worth sending the same report again for.
pub(crate) const GOOGLE_CLOUD_RETRYABLE_STATUS_CODES: &[&str] = &[
    "2",
    "4",
    "8",
    "10",
    "13",
    "14",
    "UNKNOWN",
    "DEADLINE_EXCEEDED",
    "RESOURCE_EXHAUSTED",
    "ABORTED",
    "INTERNAL",
    "UNAVAILABLE",
];

/// A marketplace call that did not succeed (`MarketplaceApiError`). `is_retryable`
/// separates "ask again later" (throttling, an outage, no answer at all) from an
/// answer that will not change. The message carries the marketplace's status and
/// a cut-down body, never a token or a key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarketplaceApiError {
    /// What went wrong, for the log.
    pub message: String,
    /// The marketplace's HTTP status, when it answered.
    pub status: Option<u16>,
    /// Whether the same request may be sent again.
    pub is_retryable: bool,
    /// The body it answered with.
    pub body: String,
    /// The marketplace's own name for the error (`CustomerNotEntitledException`...),
    /// empty when it gave none.
    pub code: String,
}

impl MarketplaceApiError {
    /// An error with no body and no code.
    pub fn new(message: impl Into<String>, status: Option<u16>, is_retryable: bool) -> Self {
        Self {
            message: message.into(),
            status,
            is_retryable,
            body: String::new(),
            code: String::new(),
        }
    }

    /// The same error, with the marketplace's own name for it.
    pub fn with_code(mut self, code: impl Into<String>) -> Self {
        self.code = code.into();
        self
    }

    /// The same error, with the body the marketplace answered.
    pub fn with_body(mut self, body: impl Into<String>) -> Self {
        self.body = body.into();
        self
    }

    /// Whether the marketplace said there is no such thing (`isNotFound`).
    pub fn is_not_found(&self) -> bool {
        self.status == Some(404)
    }
}

impl fmt::Display for MarketplaceApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for MarketplaceApiError {}

/// The client every marketplace request is sent with (`defaultMarketplaceHttpClient`):
/// this process's trusted roots and outbound proxy, a deadline, and a redirect taken
/// as a failure (`redirect: "error"`).
pub fn marketplace_http_client(timeout: Duration) -> Client {
    trusting_process_roots(Client::builder())
        .timeout(timeout)
        .redirect(redirect::Policy::custom(|attempt| {
            attempt.error("the marketplace answered with a redirect, which is not followed")
        }))
        .build()
        .unwrap_or_default()
}

/// What a marketplace answered (`MarketplaceHttpResponse`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarketplaceHttpResponse {
    /// Its HTTP status.
    pub status: u16,
    /// Its body, as text.
    pub body: String,
}

/// Sends `request` and reads the whole answer; `Err` with the reason when there
/// was no answer to read (no connection, the deadline, a redirect).
pub async fn send_marketplace_request(
    request: reqwest::RequestBuilder,
) -> Result<MarketplaceHttpResponse, String> {
    let answer = async {
        let response = request.send().await?;
        let status = response.status().as_u16();
        let body = response.text().await?;
        Ok::<_, reqwest::Error>(MarketplaceHttpResponse { status, body })
    };
    answer.await.map_err(|err| describe_error(&err))
}

/// A transport error's words, with the cause reqwest keeps under its own.
fn describe_error(err: &reqwest::Error) -> String {
    let mut words = err.to_string();
    let mut source = std::error::Error::source(err);
    while let Some(cause) = source {
        words.push_str(": ");
        words.push_str(&cause.to_string());
        source = cause.source();
    }
    words
}

/// A 2xx status (`MarketplaceHttp.isSuccess`).
pub fn is_success(status: u16) -> bool {
    (200..300).contains(&status)
}

/// A status worth sending the same request again for: throttling and the server's
/// own failures (`MarketplaceHttp.isRetryable`). Any other 4xx is an answer.
pub fn is_retryable_status(status: u16) -> bool {
    status == 408 || status == 429 || status >= 500
}

/// A body cut down for a log line or an error column (`MarketplaceHttp.summarize`):
/// whitespace folded, at most 300 characters and an ellipsis.
pub fn summarize(body: &str) -> String {
    let start: String = body.chars().take(SUMMARY_LENGTH * 4).collect();
    let flat = start.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= SUMMARY_LENGTH {
        return flat;
    }
    let cut: String = flat.chars().take(SUMMARY_LENGTH).collect();
    format!("{cut}...")
}

/// The body as a JSON object, `None` when it is empty or not one
/// (`MarketplaceHttp.parseJsonObject`).
pub fn parse_json_object(body: &str) -> Option<Map<String, Value>> {
    match serde_json::from_str::<Value>(body.trim()) {
        Ok(Value::Object(map)) => Some(map),
        _ => None,
    }
}

/// A date as JavaScript's `toISOString` writes it: UTC, to the millisecond.
pub fn iso_millis(moment: DateTime<Utc>) -> String {
    moment.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Base64 as Node's `Buffer.from(text, "base64")` takes it: either alphabet,
/// padding or none, whitespace ignored. Anything else decodes to nothing.
pub fn decode_base64_leniently(text: &str) -> Vec<u8> {
    const LENIENT: GeneralPurposeConfig = GeneralPurposeConfig::new()
        .with_decode_padding_mode(DecodePaddingMode::Indifferent)
        .with_decode_allow_trailing_bits(true);
    const STANDARD: GeneralPurpose = GeneralPurpose::new(&alphabet::STANDARD, LENIENT);
    const URL_SAFE: GeneralPurpose = GeneralPurpose::new(&alphabet::URL_SAFE, LENIENT);
    let compact: String = text.split_ascii_whitespace().collect();
    STANDARD
        .decode(&compact)
        .or_else(|_| URL_SAFE.decode(&compact))
        .unwrap_or_default()
}

// ============================================================================
// AWS JSON-RPC (`AwsMarketplaceAPI.call`, `AwsContainerMeteringAPI.call`)
// ============================================================================

/// What signs an AWS request: an access key, and the session's token for temporary
/// credentials.
#[derive(Clone, Copy)]
pub struct AwsSigningKey<'a> {
    /// The access key's id.
    pub access_key_id: &'a str,
    /// Its secret.
    pub secret_access_key: &'a str,
    /// The session's token, for temporary credentials (IRSA).
    pub session_token: Option<&'a str>,
}

/// Never prints the secret or the session's token.
impl fmt::Debug for AwsSigningKey<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AwsSigningKey")
            .field("access_key_id", &self.access_key_id)
            .finish_non_exhaustive()
    }
}

/// One AWS JSON-RPC call: a POST of `payload` to `url`, the operation in
/// `X-Amz-Target`, signed with Signature Version 4 for `region` and `service`, as
/// Node's `AwsSecurityHubClient.signRequest` signs it. The host signed is `url`'s own,
/// the one the request goes to. `Err` with the reason when there was no answer.
#[allow(clippy::too_many_arguments)]
pub async fn send_aws_json_request(
    client: &Client,
    url: &str,
    target: &str,
    content_type: &str,
    payload: &Value,
    key: AwsSigningKey<'_>,
    region: &str,
    service: &str,
    now: DateTime<Utc>,
) -> Result<MarketplaceHttpResponse, String> {
    let parsed = url::Url::parse(url).map_err(|err| err.to_string())?;
    // With its port, when that is not the protocol's own.
    let host = &parsed[Position::BeforeHost..Position::AfterPort];
    let body = payload.to_string();
    let headers = sign_aws_request(&AwsSignInput {
        method: "POST",
        host,
        path: parsed.path(),
        query: &[],
        headers: &[("Content-Type", content_type), ("X-Amz-Target", target)],
        body: body.as_bytes(),
        access_key_id: key.access_key_id,
        secret_access_key: key.secret_access_key,
        session_token: key.session_token,
        region,
        service,
        now,
    });
    let mut request = client.post(url).body(body);
    for (name, value) in headers {
        request = request.header(name, value);
    }
    send_marketplace_request(request).await
}

/// The exception name of an AWS JSON error, `""` when it names none
/// (`AwsMarketplaceAPI.readErrorType`: `"...#ExpiredTokenException"` ->
/// `"ExpiredTokenException"`).
pub fn read_aws_error_type(body: &str) -> String {
    let Some(parsed) = parse_json_object(body) else {
        return String::new();
    };
    let Some(Value::String(kind)) = parsed.get("__type").or_else(|| parsed.get("code")) else {
        return String::new();
    };
    match kind.rfind('#') {
        Some(index) => kind[index + 1..].to_string(),
        None => kind.clone(),
    }
}

// ============================================================================
// Google Cloud (`GoogleCloudMarketplaceAPI.ts`)
// ============================================================================

/// Google's own token endpoint, the only one an assertion is sent to.
pub const GOOGLE_TOKEN_URI: &str = "https://oauth2.googleapis.com/token";

/// The Partner Procurement API.
pub const GOOGLE_PROCUREMENT_API_BASE_URL: &str =
    "https://cloudcommerceprocurement.googleapis.com/v1";

/// Service Control, where usage is reported.
pub const GOOGLE_SERVICE_CONTROL_API_BASE_URL: &str = "https://servicecontrol.googleapis.com/v1";

const CLOUD_PLATFORM_SCOPE: &str = "https://www.googleapis.com/auth/cloud-platform";
const TOKEN_LIFETIME_SECS: i64 = 3600;
const TOKEN_EXPIRY_SLACK_MS: i64 = 120_000;
/// Google refuses an assertion issued in its future as `invalid_grant`, which reads
/// exactly like a bad key: `iat` is a minute back, for a host clock a little fast.
const TOKEN_CLOCK_SKEW_SECS: i64 = 60;
/// The most pages of entitlements read for one account.
const MAX_ENTITLEMENT_PAGES: usize = 20;

/// A Google service account's key, as Google Cloud gives it for download.
#[derive(Clone, PartialEq, Eq)]
pub struct GoogleServiceAccountKey {
    /// The account's email, the assertion's issuer.
    pub client_email: String,
    /// Its private key, in PEM.
    private_key: String,
    /// Where its assertion is traded for a token: always Google's own.
    pub token_uri: String,
}

/// Never prints the private key.
impl fmt::Debug for GoogleServiceAccountKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GoogleServiceAccountKey")
            .field("client_email", &self.client_email)
            .field("token_uri", &self.token_uri)
            .finish_non_exhaustive()
    }
}

impl GoogleServiceAccountKey {
    /// The key `raw` holds: its JSON as downloaded, or base64 of it, which is easier
    /// to keep in an environment variable. `None` when it is neither, or lacks the
    /// email or a private key (`parseServiceAccountKey`).
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        let mut candidates = vec![trimmed.as_bytes().to_vec()];
        if !trimmed.starts_with('{') {
            candidates.push(decode_base64_leniently(trimmed));
        }
        for candidate in candidates {
            let Some(parsed) = std::str::from_utf8(&candidate)
                .ok()
                .and_then(parse_json_object)
            else {
                continue;
            };
            let client_email = parsed.get("client_email").and_then(Value::as_str);
            let private_key = parsed.get("private_key").and_then(Value::as_str);
            return match (client_email, private_key) {
                (Some(email), Some(key)) if !email.is_empty() && key.contains("PRIVATE KEY") => {
                    Some(Self {
                        client_email: email.to_string(),
                        private_key: key.to_string(),
                        // A key file naming another endpoint would hand the signed
                        // assertion to whoever runs it.
                        token_uri: GOOGLE_TOKEN_URI.to_string(),
                    })
                }
                _ => None,
            };
        }
        None
    }

    /// The RS256 assertion traded for an access token (`JSONWebToken.signWithPrivateKey`):
    /// issued by the account, for `aud`, a minute in the past, valid for an hour.
    fn assertion(&self, aud: &str, now: DateTime<Utc>) -> Result<String, String> {
        let issued_at = now.timestamp() - TOKEN_CLOCK_SKEW_SECS;
        let claims = json!({
            "iss": self.client_email,
            "scope": CLOUD_PLATFORM_SCOPE,
            "aud": aud,
            "iat": issued_at,
            "exp": issued_at + TOKEN_LIFETIME_SECS,
        });
        let signing_input = format!(
            "{}.{}",
            URL_SAFE_NO_PAD.encode(br#"{"alg":"RS256","typ":"JWT"}"#),
            URL_SAFE_NO_PAD.encode(claims.to_string().as_bytes())
        );
        let key = rsa_key_pair(&self.private_key)?;
        let mut signature = vec![0u8; key.public_modulus_len()];
        // Fails only for a signature buffer of the wrong size or a broken RNG.
        let signed = key.sign(
            &RSA_PKCS1_SHA256,
            &SystemRandom::new(),
            signing_input.as_bytes(),
            &mut signature,
        );
        signed
            .ok()
            .ok_or("the service account's private key could not sign")?;
        Ok(format!(
            "{signing_input}.{}",
            URL_SAFE_NO_PAD.encode(signature)
        ))
    }
}

/// The RSA key a PEM holds: PKCS#8 (`PRIVATE KEY`, as Google writes it) or PKCS#1
/// (`RSA PRIVATE KEY`).
fn rsa_key_pair(pem: &str) -> Result<RsaKeyPair, String> {
    let mut label = String::new();
    let mut base64_body = String::new();
    let mut inside = false;
    for line in pem.lines().map(str::trim) {
        if let Some(rest) = line.strip_prefix("-----BEGIN ") {
            label = rest.trim_end_matches('-').to_string();
            inside = true;
        } else if line.starts_with("-----END ") {
            break;
        } else if inside {
            base64_body.push_str(line);
        }
    }
    let der = BASE64_STD
        .decode(base64_body.as_bytes())
        .map_err(|_| "the service account's private key is not PEM".to_string())?;
    let key = if label == "RSA PRIVATE KEY" {
        RsaKeyPair::from_der(&der)
    } else {
        RsaKeyPair::from_pkcs8(&der)
    };
    key.map_err(|_| "the service account's private key is not an RSA key".to_string())
}

/// One entitlement - a buyer's order - as the Procurement API returns it, only what
/// OneUptime reads (`GoogleCloudEntitlement`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoogleCloudEntitlement {
    /// Its resource name (`providers/<provider>/entitlements/<id>`).
    pub name: String,
    /// The last segment of its name.
    pub id: String,
    /// The buyer's procurement account.
    pub account_id: String,
    /// `ENTITLEMENT_ACTIVE`, `ENTITLEMENT_CANCELLED`...
    pub state: String,
    /// The plan bought.
    pub plan: Option<String>,
    /// The plan it changes to, while that waits.
    pub new_pending_plan: Option<String>,
    /// The product ordered: its service's name, or the product ID that begins it.
    pub product: Option<String>,
    /// Who its usage is reported against.
    pub usage_reporting_id: Option<String>,
    /// When it was made.
    pub create_time: Option<String>,
    /// When it last changed.
    pub update_time: Option<String>,
}

/// A buyer's procurement account, as the Procurement API returns it, only what
/// OneUptime reads (`GoogleCloudAccount`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoogleCloudAccount {
    /// Its ID.
    pub id: String,
    /// `ACCOUNT_ACTIVE`...
    pub state: Option<String>,
    /// Each approval's state by its name: `signup` is `APPROVED` once OneUptime approved it.
    pub approvals: BTreeMap<String, String>,
}

/// The last segment of a resource name (`providers/x/accounts/ID` -> `ID`).
fn last_segment(name: &str) -> String {
    name.rsplit('/').next().unwrap_or_default().to_string()
}

impl GoogleCloudEntitlement {
    /// An entitlement, `None` without a name and an account (`parseEntitlement`).
    pub fn parse(raw: &Map<String, Value>) -> Option<Self> {
        let name = raw.get("name").and_then(Value::as_str)?;
        let account = raw.get("account").and_then(Value::as_str)?;
        let read = |key: &str| {
            raw.get(key)
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
        };
        Some(Self {
            name: name.to_string(),
            id: last_segment(name),
            account_id: last_segment(account),
            state: read("state").unwrap_or_else(|| "ENTITLEMENT_STATE_UNSPECIFIED".to_string()),
            plan: read("plan"),
            new_pending_plan: read("newPendingPlan"),
            product: read("productExternalName").or_else(|| read("product")),
            usage_reporting_id: read("usageReportingId"),
            create_time: read("createTime"),
            update_time: read("updateTime"),
        })
    }
}

/// An ID put into a Procurement API path or filter, checked first (`pathId`). The
/// IDs come from Google, and are still held to the shape of Google's IDs here, so
/// no value can send a request to another path of the API than the resource it
/// names. Not retryable: a redelivered message carries the same ID.
fn google_resource_id<'a>(kind: &str, id: &'a str) -> Result<&'a str, MarketplaceApiError> {
    let starts_well = id
        .bytes()
        .next()
        .is_some_and(|first| first.is_ascii_alphanumeric());
    let is_id = starts_well
        && id.len() <= 128
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_');
    if is_id {
        Ok(id)
    } else {
        Err(MarketplaceApiError::new(
            format!("Not a Google Cloud Marketplace {kind} ID."),
            None,
            false,
        ))
    }
}

/// One usage operation for Service Control (`GoogleCloudUsageOperation`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoogleCloudUsageOperation {
    /// The same on every retry, so Service Control counts it once.
    pub operation_id: String,
    /// What the operation is.
    pub operation_name: String,
    /// Who is billed.
    pub consumer_id: String,
    /// When the usage starts.
    pub start_time: DateTime<Utc>,
    /// When it ends.
    pub end_time: DateTime<Utc>,
    /// The metric's full name.
    pub metric_name: String,
    /// How much was used.
    pub quantity: u64,
    /// Labels Google passes on to Cloud Billing, on the report alone.
    pub labels: Option<BTreeMap<String, String>>,
}

/// One error Service Control answered (`GoogleCloudServiceControlError`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoogleCloudServiceControlError {
    /// Its code (`SERVICE_NOT_ACTIVATED`, or a gRPC code such as `14`).
    pub code: String,
    /// Its words.
    pub detail: String,
}

/// Where a [`GoogleCloudMarketplaceApi`] sends its requests: Google's own addresses,
/// or a test's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoogleCloudEndpoints {
    /// The token endpoint.
    pub token_url: String,
    /// The Partner Procurement API's base URL.
    pub procurement_base_url: String,
    /// Service Control's base URL.
    pub service_control_base_url: String,
}

impl Default for GoogleCloudEndpoints {
    fn default() -> Self {
        Self {
            token_url: GOOGLE_TOKEN_URI.to_string(),
            procurement_base_url: GOOGLE_PROCUREMENT_API_BASE_URL.to_string(),
            service_control_base_url: GOOGLE_SERVICE_CONTROL_API_BASE_URL.to_string(),
        }
    }
}

/// The Google Cloud APIs a Google Cloud Marketplace product calls
/// (`GoogleCloudMarketplaceAPI`), signed in as its service account through the
/// JWT-bearer exchange, with the access token cached until shortly before it expires.
pub struct GoogleCloudMarketplaceApi {
    http: Client,
    provider_id: String,
    key: GoogleServiceAccountKey,
    service_name: Option<String>,
    endpoints: GoogleCloudEndpoints,
    /// The access token and when it expires (ms since the epoch).
    token: Mutex<Option<(String, i64)>>,
}

/// Never prints the key or the token.
impl fmt::Debug for GoogleCloudMarketplaceApi {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GoogleCloudMarketplaceApi")
            .field("provider_id", &self.provider_id)
            .field("service_name", &self.service_name)
            .finish_non_exhaustive()
    }
}

impl GoogleCloudMarketplaceApi {
    /// A client for `provider_id`'s products, signed in with `key`, reporting to
    /// `service_name`.
    pub fn new(
        http: Client,
        provider_id: impl Into<String>,
        key: GoogleServiceAccountKey,
        service_name: Option<String>,
    ) -> Self {
        Self {
            http,
            provider_id: provider_id.into(),
            key,
            service_name: service_name.filter(|name| !name.is_empty()),
            endpoints: GoogleCloudEndpoints::default(),
            token: Mutex::new(None),
        }
    }

    /// The same client, sending to `endpoints` (tests).
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_endpoints(mut self, endpoints: GoogleCloudEndpoints) -> Self {
        self.endpoints = endpoints;
        self
    }

    /// Every entitlement (order) of one account, across pages (`listEntitlements`).
    pub async fn list_entitlements(
        &self,
        account_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Vec<GoogleCloudEntitlement>, MarketplaceApiError> {
        let provider = google_resource_id("provider", &self.provider_id)?;
        let filter = format!("account={}", google_resource_id("account", account_id)?);
        let mut entitlements = Vec::new();
        let mut page_token: Option<String> = None;
        // A buyer has a handful of orders; the page bound only stops a runaway loop.
        for _ in 0..MAX_ENTITLEMENT_PAGES {
            let query = url::form_urlencoded::Serializer::new(String::new())
                .append_pair("filter", &filter)
                .extend_pairs(page_token.iter().map(|token| ("pageToken", token)))
                .finish();
            let url = format!(
                "{}/providers/{provider}/entitlements?{query}",
                self.endpoints.procurement_base_url
            );
            let body = self.call(Method::GET, &url, None, now).await?;
            entitlements.extend(
                body.get("entitlements")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_object)
                    .filter_map(GoogleCloudEntitlement::parse)
                    .filter(|entitlement| entitlement.account_id == account_id),
            );
            page_token = body
                .get("nextPageToken")
                .and_then(Value::as_str)
                .filter(|token| !token.is_empty())
                .map(str::to_string);
            if page_token.is_none() {
                break;
            }
        }
        Ok(entitlements)
    }

    /// The account, `None` when Google has no such one (`getAccount`).
    pub async fn get_account(
        &self,
        account_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<GoogleCloudAccount>, MarketplaceApiError> {
        let url = format!(
            "{}/{}",
            self.endpoints.procurement_base_url,
            self.account_name(account_id)?
        );
        let Some(body) = self.call_or_none_if_missing(&url, now).await? else {
            return Ok(None);
        };
        let approvals = body
            .get("approvals")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|approval| {
                let name = approval.get("name")?.as_str()?;
                let state = approval.get("state")?.as_str()?;
                Some((name.to_string(), state.to_string()))
            })
            .collect();
        Ok(Some(GoogleCloudAccount {
            id: account_id.to_string(),
            state: body
                .get("state")
                .and_then(Value::as_str)
                .map(str::to_string),
            approvals,
        }))
    }

    /// Approves the account's sign-up (`approveAccount`).
    pub async fn approve_account(
        &self,
        account_id: &str,
        now: DateTime<Utc>,
    ) -> Result<(), MarketplaceApiError> {
        let url = format!(
            "{}/{}:approve",
            self.endpoints.procurement_base_url,
            self.account_name(account_id)?
        );
        let body = json!({ "approvalName": "signup" });
        self.call(Method::POST, &url, Some(&body), now)
            .await
            .map(|_| ())
    }

    /// The entitlement, `None` when Google has no such one (`getEntitlement`).
    pub async fn get_entitlement(
        &self,
        entitlement_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<GoogleCloudEntitlement>, MarketplaceApiError> {
        let url = format!(
            "{}/{}",
            self.endpoints.procurement_base_url,
            self.entitlement_name(entitlement_id)?
        );
        let body = self.call_or_none_if_missing(&url, now).await?;
        Ok(body.as_ref().and_then(GoogleCloudEntitlement::parse))
    }

    /// Approves an entitlement waiting for it, which is what activates it (`approveEntitlement`).
    pub async fn approve_entitlement(
        &self,
        entitlement_id: &str,
        now: DateTime<Utc>,
    ) -> Result<(), MarketplaceApiError> {
        let url = format!(
            "{}/{}:approve",
            self.endpoints.procurement_base_url,
            self.entitlement_name(entitlement_id)?
        );
        self.call(Method::POST, &url, Some(&json!({})), now)
            .await
            .map(|_| ())
    }

    /// Approves the plan change an entitlement waits on, to `pending_plan_name`
    /// (`approvePlanChange`).
    pub async fn approve_plan_change(
        &self,
        entitlement_id: &str,
        pending_plan_name: &str,
        now: DateTime<Utc>,
    ) -> Result<(), MarketplaceApiError> {
        let url = format!(
            "{}/{}:approvePlanChange",
            self.endpoints.procurement_base_url,
            self.entitlement_name(entitlement_id)?
        );
        let body = json!({ "pendingPlanName": pending_plan_name });
        self.call(Method::POST, &url, Some(&body), now)
            .await
            .map(|_| ())
    }

    /// `providers/<provider>/accounts/<account>`, each ID checked (`getAccountName`).
    fn account_name(&self, account_id: &str) -> Result<String, MarketplaceApiError> {
        Ok(format!(
            "providers/{}/accounts/{}",
            google_resource_id("provider", &self.provider_id)?,
            google_resource_id("account", account_id)?
        ))
    }

    /// `providers/<provider>/entitlements/<entitlement>`, each ID checked (`getEntitlementName`).
    fn entitlement_name(&self, entitlement_id: &str) -> Result<String, MarketplaceApiError> {
        Ok(format!(
            "providers/{}/entitlements/{}",
            google_resource_id("provider", &self.provider_id)?,
            google_resource_id("entitlement", entitlement_id)?
        ))
    }

    /// A read, `None` when Google has no such thing (`callOrNullIfMissing`).
    async fn call_or_none_if_missing(
        &self,
        url: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<Map<String, Value>>, MarketplaceApiError> {
        match self.call(Method::GET, url, None, now).await {
            Ok(body) => Ok(Some(body)),
            Err(err) if err.is_not_found() => Ok(None),
            Err(err) => Err(err),
        }
    }

    /// Service Control's `check` of one usage operation: the errors it answered,
    /// none when the consumer can be billed. It is what says the consumer can no
    /// longer be billed, so a report is sent only after a check with no errors. The
    /// labels go on the report alone: a check carrying them is refused.
    pub async fn check_usage(
        &self,
        operation: &GoogleCloudUsageOperation,
        now: DateTime<Utc>,
    ) -> Result<Vec<GoogleCloudServiceControlError>, MarketplaceApiError> {
        let url = format!(
            "{}/services/{}:check",
            self.endpoints.service_control_base_url,
            self.service_name_in_path()?
        );
        let body = json!({ "operation": service_control_operation(operation, false) });
        let answer = self.call(Method::POST, &url, Some(&body), now).await?;
        Ok(read_service_control_errors(answer.get("checkErrors")))
    }

    /// Service Control's `report` of one usage operation: the errors it answered.
    pub async fn report_usage(
        &self,
        operation: &GoogleCloudUsageOperation,
        now: DateTime<Utc>,
    ) -> Result<Vec<GoogleCloudServiceControlError>, MarketplaceApiError> {
        let url = format!(
            "{}/services/{}:report",
            self.endpoints.service_control_base_url,
            self.service_name_in_path()?
        );
        let body = json!({ "operations": [service_control_operation(operation, true)] });
        let answer = self.call(Method::POST, &url, Some(&body), now).await?;
        Ok(read_service_control_errors(answer.get("reportErrors")))
    }

    fn service_name_in_path(&self) -> Result<String, MarketplaceApiError> {
        self.service_name
            .as_deref()
            .map(encode_uri_component)
            .ok_or_else(|| {
                MarketplaceApiError::new(
                    "Google Cloud Marketplace usage reporting is not set up: GOOGLE_CLOUD_MARKETPLACE_SERVICE_NAME is empty.",
                    None,
                    false,
                )
            })
    }

    /// One call, signed in: its JSON answer, `{}` for none. On HTTP 401, evicts the
    /// cached OAuth token and retries once with a fresh token.
    async fn call(
        &self,
        method: Method,
        url: &str,
        body: Option<&Value>,
        now: DateTime<Utc>,
    ) -> Result<Map<String, Value>, MarketplaceApiError> {
        let described = url.split('?').next().unwrap_or(url);
        let response = self
            .call_once(method.clone(), url, described, body, now)
            .await?;
        let response = if response.status == 401 {
            *self.token.lock() = None;
            self.call_once(method.clone(), url, described, body, now)
                .await?
        } else {
            response
        };
        if !is_success(response.status) {
            return Err(MarketplaceApiError::new(
                format!(
                    "Google Cloud API request failed ({method} {described}, HTTP {}): {}",
                    response.status,
                    summarize(&response.body)
                ),
                Some(response.status),
                is_retryable_status(response.status),
            )
            .with_body(response.body));
        }
        Ok(parse_json_object(&response.body).unwrap_or_default())
    }

    async fn call_once(
        &self,
        method: Method,
        url: &str,
        described: &str,
        body: Option<&Value>,
        now: DateTime<Utc>,
    ) -> Result<MarketplaceHttpResponse, MarketplaceApiError> {
        let access_token = self.access_token(now).await?;
        let mut request = self
            .http
            .request(method.clone(), url)
            .header("Authorization", format!("Bearer {access_token}"));
        if let Some(body) = body {
            request = request
                .header("Content-Type", "application/json")
                .body(body.to_string());
        }
        send_marketplace_request(request).await.map_err(|reason| {
            MarketplaceApiError::new(
                format!("Google Cloud API request failed ({method} {described}): {reason}"),
                None,
                true,
            )
        })
    }

    /// An access token for the service account, from the cache while it has more
    /// than two minutes to go.
    async fn access_token(&self, now: DateTime<Utc>) -> Result<String, MarketplaceApiError> {
        let now_ms = now.timestamp_millis();
        if let Some((token, expires_at_ms)) = self.token.lock().clone() {
            if now_ms < expires_at_ms - TOKEN_EXPIRY_SLACK_MS {
                return Ok(token);
            }
        }
        let signed = self.key.assertion(&self.key.token_uri, now);
        let assertion = signed.map_err(|reason| no_access_token(&reason, false))?;
        let form = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer")
            .append_pair("assertion", &assertion)
            .finish();
        let request = self
            .http
            .post(&self.endpoints.token_url)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(form);
        let sent = send_marketplace_request(request).await;
        let response = sent.map_err(|reason| no_access_token(&reason, true))?;
        let answer = parse_json_object(&response.body);
        let access_token = answer
            .as_ref()
            .and_then(|body| body.get("access_token"))
            .and_then(Value::as_str)
            .filter(|token| !token.is_empty());
        let (true, Some(access_token)) = (is_success(response.status), access_token) else {
            // The endpoint's error names the problem (invalid_grant...) without the key.
            return Err(MarketplaceApiError::new(
                format!(
                    "Could not get a Google access token (HTTP {}): {}",
                    response.status,
                    summarize(&response.body)
                ),
                Some(response.status),
                is_retryable_status(response.status),
            ));
        };
        let expires_in = answer
            .as_ref()
            .and_then(|body| body.get("expires_in"))
            .and_then(number_of)
            .filter(|seconds| *seconds > 0.0)
            .unwrap_or(3600.0);
        // Seconds to milliseconds: an hour is far inside i64.
        let expires_at_ms = now_ms + (expires_in * 1000.0) as i64;
        *self.token.lock() = Some((access_token.to_string(), expires_at_ms));
        Ok(access_token.to_string())
    }
}

/// Why Google was not asked: there is no access token to ask with.
fn no_access_token(reason: &str, is_retryable: bool) -> MarketplaceApiError {
    MarketplaceApiError::new(
        format!("Could not get a Google access token: {reason}"),
        None,
        is_retryable,
    )
}

/// A number as JavaScript's `Number(value)` reads a JSON number or numeric string.
pub fn number_of(value: &Value) -> Option<f64> {
    match value {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.trim().parse::<f64>().ok(),
        _ => None,
    }
}

/// The operation as Service Control takes it (`toServiceControlOperation`).
fn service_control_operation(operation: &GoogleCloudUsageOperation, with_labels: bool) -> Value {
    let mut body = json!({
        "operationId": operation.operation_id,
        "operationName": operation.operation_name,
        "consumerId": operation.consumer_id,
        "startTime": iso_millis(operation.start_time),
        "endTime": iso_millis(operation.end_time),
        "metricValueSets": [{
            "metricName": operation.metric_name,
            "metricValues": [{ "int64Value": operation.quantity.to_string() }],
        }],
    });
    if let (true, Some(labels), Some(map)) =
        (with_labels, operation.labels.as_ref(), body.as_object_mut())
    {
        map.insert("userLabels".to_string(), json!(labels));
    }
    body
}

/// Service Control's errors (`readServiceControlErrors`): a check error carries
/// `code` and `detail`, a report error `status: { code, message }`.
pub fn read_service_control_errors(raw: Option<&Value>) -> Vec<GoogleCloudServiceControlError> {
    let Some(Value::Array(entries)) = raw else {
        return Vec::new();
    };
    entries
        .iter()
        .filter_map(Value::as_object)
        .map(|entry| {
            let status = entry.get("status").and_then(Value::as_object);
            let pick = |own: &str, nested: &str| {
                entry
                    .get(own)
                    .filter(|value| !value.is_null())
                    .or_else(|| status.and_then(|s| s.get(nested)).filter(|v| !v.is_null()))
                    .map(text_of)
            };
            GoogleCloudServiceControlError {
                code: pick("code", "code").unwrap_or_else(|| "UNKNOWN".to_string()),
                detail: pick("detail", "message").unwrap_or_default(),
            }
        })
        .collect()
}

/// A JSON value as JavaScript's `String(value)` writes a string or a number.
fn text_of(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_say_what_happened_and_whether_to_ask_again() {
        let err = MarketplaceApiError::new("no", Some(404), false)
            .with_code("ResourceNotFound")
            .with_body("{}");
        assert!(err.is_not_found());
        assert_eq!(err.to_string(), "no");
        assert_eq!(err.code, "ResourceNotFound");
        assert_eq!(err.body, "{}");
        assert!(!MarketplaceApiError::new("x", None, true).is_not_found());
        for (status, retry) in [
            (408, true),
            (429, true),
            (500, true),
            (503, true),
            (400, false),
        ] {
            assert_eq!(is_retryable_status(status), retry, "{status}");
        }
        assert!(is_success(204));
        assert!(!is_success(302));
    }

    #[test]
    fn bodies_are_cut_down_and_read_as_objects() {
        assert_eq!(summarize("  a \n\t b  "), "a b");
        let long = "x".repeat(400);
        assert_eq!(summarize(&long), format!("{}...", "x".repeat(300)));
        assert!(parse_json_object("[1]").is_none());
        assert!(parse_json_object("").is_none());
        assert_eq!(
            parse_json_object(r#"{"a":1}"#).and_then(|m| m.get("a").cloned()),
            Some(json!(1))
        );
        assert_eq!(
            read_aws_error_type(r#"{"__type":"x#ThrottlingException"}"#),
            "ThrottlingException"
        );
        assert_eq!(
            read_aws_error_type(r#"{"code":"AccessDenied"}"#),
            "AccessDenied"
        );
        assert_eq!(read_aws_error_type(r#"{"__type":7}"#), "");
        assert_eq!(read_aws_error_type("not json"), "");
        assert_eq!(number_of(&json!("12")), Some(12.0));
        assert_eq!(number_of(&json!(12.5)), Some(12.5));
        assert_eq!(number_of(&json!(true)), None);
    }

    #[test]
    fn service_control_errors_read_either_shape() {
        let errors = read_service_control_errors(Some(&json!([
            { "code": "SERVICE_NOT_ACTIVATED", "detail": "off" },
            { "status": { "code": 14, "message": "down" } },
            { "code": null, "status": {} },
            "not an object",
        ])));
        assert_eq!(
            errors,
            vec![
                GoogleCloudServiceControlError {
                    code: "SERVICE_NOT_ACTIVATED".to_string(),
                    detail: "off".to_string()
                },
                GoogleCloudServiceControlError {
                    code: "14".to_string(),
                    detail: "down".to_string()
                },
                GoogleCloudServiceControlError {
                    code: "UNKNOWN".to_string(),
                    detail: String::new()
                },
            ]
        );
        assert!(read_service_control_errors(Some(&json!({}))).is_empty());
        assert!(read_service_control_errors(None).is_empty());
    }

    #[test]
    fn a_key_is_its_json_or_base64_of_it_and_never_printed() {
        let pem = concat!(
            "-----BEGIN ",
            "PRIVATE KEY-----\nAAAA\n-----END ",
            "PRIVATE KEY-----\n"
        );
        let raw = json!({ "client_email": "a@b.iam.gserviceaccount.com", "private_key": pem, "token_uri": "https://evil.example/token" }).to_string();
        let key = GoogleServiceAccountKey::parse(&raw);
        assert_eq!(
            key.as_ref().map(|k| k.token_uri.as_str()),
            Some(GOOGLE_TOKEN_URI)
        );
        assert!(!format!("{key:?}").contains("AAAA"));
        assert_eq!(
            GoogleServiceAccountKey::parse(&BASE64_STD.encode(raw.as_bytes())),
            key
        );
        assert!(GoogleServiceAccountKey::parse("   ").is_none());
        assert!(GoogleServiceAccountKey::parse("{}").is_none());
        assert!(GoogleServiceAccountKey::parse("bm90IGpzb24=").is_none());
        // A key that is not one fails to sign, and says so.
        let signed = key.map(|k| k.assertion("aud", Utc::now()));
        assert!(matches!(signed, Some(Err(_))));
        assert!(rsa_key_pair("no pem").is_err());
        assert!(rsa_key_pair(concat!(
            "-----BEGIN ",
            "PRIVATE KEY-----\n!!!!\n-----END ",
            "PRIVATE KEY-----"
        ))
        .is_err());
        assert!(rsa_key_pair(concat!(
            "-----BEGIN ",
            "RSA PRIVATE KEY-----\nAAAA\n-----END RSA"
        ))
        .is_err());
    }

    #[tokio::test]
    async fn a_redirect_or_an_address_with_no_host_is_no_answer(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let app = axum::Router::new().route(
            "/",
            axum::routing::get(|| async { axum::response::Redirect::to("/elsewhere") }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        tokio::spawn(std::future::IntoFuture::into_future(axum::serve(
            listener, app,
        )));
        let client = marketplace_http_client(MARKETPLACE_HTTP_TIMEOUT);
        let answer = send_marketplace_request(client.get(format!("http://{addr}/"))).await;
        assert!(
            answer
                .as_ref()
                .is_err_and(|reason| reason.contains("redirect")),
            "{answer:?}"
        );
        let key = AwsSigningKey {
            access_key_id: "AKIA",
            secret_access_key: "secret",
            session_token: Some("token"),
        };
        assert_eq!(
            format!("{key:?}"),
            "AwsSigningKey { access_key_id: \"AKIA\", .. }"
        );
        for url in ["not a url", "data:text/plain,hi", "https://127.0.0.1/"] {
            let sent = send_aws_json_request(
                &client,
                url,
                "X.Y",
                "application/x-amz-json-1.1",
                &json!({}),
                key,
                "us-east-1",
                "aws-marketplace",
                Utc::now(),
            )
            .await;
            assert!(sent.is_err(), "{url}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn google_needs_a_service_name_and_a_key_that_signs(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let pem = concat!(
            "-----BEGIN ",
            "PRIVATE KEY-----\nAAAA\n-----END ",
            "PRIVATE KEY-----\n"
        );
        let raw = json!({ "client_email": "a@b.iam.gserviceaccount.com", "private_key": pem })
            .to_string();
        let key = GoogleServiceAccountKey::parse(&raw).ok_or("a key")?;
        let operation = GoogleCloudUsageOperation {
            operation_id: "op".to_string(),
            operation_name: "OneUptime usage".to_string(),
            consumer_id: "project:p".to_string(),
            start_time: Utc::now(),
            end_time: Utc::now(),
            metric_name: "m".to_string(),
            quantity: 3,
            labels: Some(BTreeMap::from([(
                "cloudmarketplace.googleapis.com/resource_name".to_string(),
                "project-1".to_string(),
            )])),
        };
        let client = marketplace_http_client(MARKETPLACE_HTTP_TIMEOUT);
        let nameless =
            GoogleCloudMarketplaceApi::new(client.clone(), "p", key.clone(), Some(String::new()));
        assert!(format!("{nameless:?}").contains("GoogleCloudMarketplaceApi"));
        let refused = nameless.report_usage(&operation, Utc::now()).await;
        assert!(refused
            .is_err_and(|err| err.message.contains("SERVICE_NAME is empty") && !err.is_retryable));
        let unsignable = GoogleCloudMarketplaceApi::new(client, "p", key, Some("svc".to_string()));
        let refused = unsignable.check_usage(&operation, Utc::now()).await;
        assert!(refused.is_err_and(|err| err
            .message
            .starts_with("Could not get a Google access token")
            && !err.is_retryable));
        // The labels go on the report alone.
        assert_eq!(
            service_control_operation(&operation, true)["userLabels"]
                ["cloudmarketplace.googleapis.com/resource_name"],
            "project-1"
        );
        assert!(service_control_operation(&operation, false)
            .get("userLabels")
            .is_none());
        Ok(())
    }
}
