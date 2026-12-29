//! AWS Security Hub's `GetFindings` (`AwsSecurityHubClient.ts`,
//! <https://docs.aws.amazon.com/securityhub/1.0/APIReference/API_GetFindings.html>): `POST
//! /findings` of the Region's endpoint, signed with the keys the connection signed in with, a
//! hundred findings a page at most.

use crate::aws_sign_in::{is_of_the_clock, AwsKeys};
use crate::redaction::{redact_text, safe_body, scrub};
use crate::transport::{quoted, ConnectorTransport, HttpRequest, HttpResponse};
use crate::{iso, ConnectorError, FetchWindow};
use chrono::Utc;
use http::Method;
use ou_http_kit::{sign_aws_request, AwsSignInput};
use ou_security::log_parsers::helpers::read_string;
use ou_security::log_parsers::json::{JsObject, JsValue};
use serde_json::json;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

const STEP: &str = "AWS Security Hub findings request";
/// The most findings of a page.
pub(super) const PAGE_SIZE: usize = 100;

/// The codes of a signature AWS refused, before Security Hub looked at who may do what: the key,
/// its secret, its token or the clock is wrong, and never the IAM policy
/// (<https://docs.aws.amazon.com/IAM/latest/UserGuide/signature-v4-troubleshooting.html>).
const SIGNATURE_CODES: [&str; 12] = [
    "UnrecognizedClientException",
    "InvalidClientTokenId",
    "InvalidSignatureException",
    "SignatureDoesNotMatch",
    "IncompleteSignatureException",
    "ExpiredTokenException",
    "ExpiredToken",
    "RequestExpired",
    "RequestTimeTooSkewed",
    "MissingAuthenticationTokenException",
    "MissingAuthenticationToken",
    "InvalidAccessKeyId",
];

/// The code of a signature refused for its time: another key would be refused as well.
pub(super) const CLOCK_CODES: [&str; 2] = ["RequestExpired", "RequestTimeTooSkewed"];

/// What AWS writes for each code where it gives no code, as a refused signature's answer often
/// does. In order: the words of an expired token begin as an unknown one's do.
const CODES_BY_WORDS: [(&str, &str); 7] = [
    (
        "security token included in the request is expired",
        "ExpiredTokenException",
    ),
    (
        "security token included in the request is invalid",
        "UnrecognizedClientException",
    ),
    (
        "signature we calculated does not match",
        "InvalidSignatureException",
    ),
    (
        "missing authentication token",
        "MissingAuthenticationTokenException",
    ),
    (
        "authorization header requires",
        "IncompleteSignatureException",
    ),
    ("is not authorized to perform", "AccessDeniedException"),
    (
        "is not subscribed to aws security hub",
        "InvalidAccessException",
    ),
];

/// Whose keys sign the requests: what a refusal most likely means depends on it, and whether a
/// project may read what AWS answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SignedBy {
    /// The connection's own access key.
    AccessKey,
    /// The IAM role the connection signed in to.
    Role,
    /// This server's own AWS identity.
    Server,
}

/// A page of findings, and what asks for the next one.
pub(super) struct Page {
    pub findings: Vec<JsObject>,
    pub next: Option<String>,
}

pub(super) struct SecurityHubClient {
    region: String,
    keys: AwsKeys,
    signed_by: SignedBy,
    transport: Arc<dyn ConnectorTransport>,
    timeout: Duration,
    request_count: AtomicU64,
}

impl fmt::Debug for SecurityHubClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SecurityHubClient")
            .field("region", &self.region)
            .field("signed_by", &self.signed_by)
            .finish_non_exhaustive()
    }
}

/// Whether AWS refused the signature of a request.
pub(super) fn is_of_the_key(error: &ConnectorError) -> bool {
    error.status() == Some(401) && error.code().is_none()
        || error
            .code()
            .is_some_and(|code| SIGNATURE_CODES.contains(&code))
}

/// Whether AWS knew who asked, and Security Hub refused them. A 403 that does not say is not
/// taken for one: a wrong secret can look just so.
pub(super) fn is_of_the_policy(error: &ConnectorError) -> bool {
    matches!(
        error.code(),
        Some("AccessDeniedException" | "InvalidAccessException")
    )
}

/// The code of an AWS error: of its header, of its body, or by its words.
fn code_of(response: &HttpResponse) -> Option<String> {
    let body = response.json_object();
    let of_body = |keys: &[&str]| {
        body.and_then(|body| {
            keys.iter()
                .map(|key| read_string(body, key))
                .find(|value| !value.is_empty())
        })
    };
    let words = of_body(&["message", "Message"]).unwrap_or_else(|| response.body_text.clone());
    if is_of_the_clock(&words) {
        return Some("RequestTimeTooSkewed".to_owned());
    }
    let words = words.to_lowercase();
    let declared = response
        .header("x-amzn-errortype")
        .map(str::to_owned)
        .or_else(|| of_body(&["__type", "Code", "code"]))
        .unwrap_or_default();
    // `com.amazon.coral.service#AccessDeniedException:http://internal.amazon.com/...`
    let declared = declared.split(':').next().unwrap_or("");
    let declared = declared.rsplit('#').next().unwrap_or("").trim();
    if !declared.is_empty() {
        return Some(declared.to_owned());
    }
    CODES_BY_WORDS
        .iter()
        .find(|(said, _)| words.contains(said))
        .map(|(_, code)| (*code).to_owned())
}

/// What a refusal most likely means.
fn hint(status: u16, code: &str, signed_by: SignedBy) -> &'static str {
    let is_keys = SIGNATURE_CODES.contains(&code) && !CLOCK_CODES.contains(&code)
        || status == 401 && code.is_empty();
    match (signed_by, code) {
        (SignedBy::Role, _) if is_keys => return "AWS does not take the IAM role's session in this Region, which may not be enabled for the role's account.",
        (SignedBy::Server, _) if is_keys => return "AWS does not take this server's own credentials in this Region.",
        (SignedBy::Role | SignedBy::Server, "") if status == 403 => return "AWS refused the request without naming an error code. Check that the identity is allowed securityhub:GetFindings.",
        _ => {}
    }
    match code {
        "UnrecognizedClientException" | "InvalidClientTokenId" | "InvalidAccessKeyId" => "AWS does not recognize the Access key ID (or the session token sent with it). Check the id; for temporary credentials paste the matching session token, and for a long-lived AKIA key leave the session token empty.",
        "ExpiredTokenException" | "ExpiredToken" => "The temporary credentials have expired. Issue new credentials with STS and update the connection, or use a long-lived access key.",
        code if CLOCK_CODES.contains(&code) => "AWS rejected the request time; the OneUptime server clock is more than 5 minutes off. Fix NTP on the app and worker hosts.",
        "InvalidAccessException" => "Security Hub is not enabled for this account in this Region, or the account is not a Security Hub administrator here. Enable Security Hub in the Region, or point the connection at the administrator account's home Region.",
        "AccessDeniedException" => "AWS verified the signature, but the IAM identity is not allowed to call securityhub:GetFindings. Attach a policy that allows securityhub:GetFindings (for example the AWSSecurityHubReadOnlyAccess managed policy) to the user or role.",
        "LimitExceededException" | "ThrottlingException" => "Security Hub is throttling GetFindings (3 requests per second per account and Region); the next poll retries.",
        code if SIGNATURE_CODES.contains(&code) => "AWS rejected the request signature. The Secret access key does not match the Access key ID (or the session token is missing for an ASIA... key). Create a new access key and update the connection.",
        _ => match status {
            403 => "AWS refused the request without naming an error code, so it is not known whether the credentials or the IAM policy were rejected. Check the Access key ID, the Secret access key and the Session token first (empty for an AKIA key, required for an ASIA key), then that the identity is allowed securityhub:GetFindings.",
            401 => "AWS refused the credentials. Check the Access key ID and Secret access key.",
            404 => "No Security Hub endpoint answered at this Region. Check the Region code.",
            429 => "Security Hub is throttling GetFindings (3 requests per second per account and Region); the next poll retries.",
            500.. => "Security Hub reported a server-side problem; the next poll retries.",
            400 => "Security Hub rejected the request. The findings query is built by the connector, not from your settings; report this message to OneUptime support.",
            _ => "",
        },
    }
}

/// The Region's endpoint. China's is a partition of its own.
fn host_of(region: &str) -> String {
    let china = if region.starts_with("cn-") { ".cn" } else { "" };
    format!("securityhub.{region}.amazonaws.com{china}")
}

impl SecurityHubClient {
    pub(super) fn new(
        region: String,
        keys: AwsKeys,
        signed_by: SignedBy,
        transport: Arc<dyn ConnectorTransport>,
        timeout: Duration,
    ) -> Self {
        Self {
            region,
            keys,
            signed_by,
            transport,
            timeout,
            request_count: AtomicU64::new(0),
        }
    }

    pub(super) fn request_count(&self) -> u64 {
        self.request_count.load(Ordering::Relaxed)
    }

    /// What its requests are signed with.
    pub(super) fn keys(&self) -> &AwsKeys {
        &self.keys
    }

    /// Signs what it asks from now on with `keys`.
    pub(super) fn sign_with(&mut self, keys: AwsKeys) {
        self.keys = keys;
    }

    fn secrets(&self) -> [&str; 2] {
        [&self.keys.secret_access_key, &self.keys.session_token]
    }

    /// A page of the findings created in `window`, oldest first: the first one, or the one `next`
    /// asks for. The window's end is in it, and what it has twice is stored once.
    ///
    /// # Errors
    ///
    /// When AWS or Security Hub refuses it, or cannot be asked.
    pub(super) async fn findings(
        &self,
        window: FetchWindow,
        size: usize,
        next: Option<&str>,
    ) -> Result<Page, ConnectorError> {
        let mut body = json!({
            "Filters": { "CreatedAt": [{ "Start": iso(window.start), "End": iso(window.end) }] },
            "SortCriteria": [{ "Field": "CreatedAt", "SortOrder": "asc" }],
            "MaxResults": size.clamp(1, PAGE_SIZE),
        });
        if let Some(next) = next {
            body["NextToken"] = next.into();
        }
        // The very bytes that are sent are what is signed.
        let body = body.to_string();
        let host = host_of(&self.region);
        let headers = sign_aws_request(&AwsSignInput {
            method: "POST",
            host: &host,
            path: "/findings",
            query: &[],
            headers: &[("Content-Type", "application/json")],
            body: body.as_bytes(),
            access_key_id: &self.keys.access_key_id,
            secret_access_key: &self.keys.secret_access_key,
            session_token: Some(&self.keys.session_token),
            region: &self.region,
            service: "securityhub",
            now: Utc::now(),
        });
        let url = format!("https://{host}/findings");
        let mut request = HttpRequest::new(Method::POST, url, self.timeout).json(body);
        request.headers = headers;
        self.request_count.fetch_add(1, Ordering::Relaxed);
        let response = self.transport.send(request).await.map_err(|failed| {
            let why = scrub(&redact_text(&failed.to_string()), &self.secrets());
            ConnectorError::new(format!("{STEP} did not complete: {why}"))
        })?;
        if !response.is_success() {
            return Err(self.refused(&response));
        }
        let Some(body) = response.json_object() else {
            return Err(ConnectorError::new(format!(
                "{STEP} returned a non-JSON body."
            )));
        };
        let Some(JsValue::Array(findings)) = body.get("Findings") else {
            return Err(ConnectorError::new(format!(
                "{STEP} returned an unrecognized response shape: expected a \"Findings\" array."
            )));
        };
        Ok(Page {
            findings: findings
                .iter()
                .filter_map(JsValue::as_object)
                .cloned()
                .collect(),
            next: Some(read_string(body, "NextToken")).filter(|next| !next.trim().is_empty()),
        })
    }

    fn refused(&self, response: &HttpResponse) -> ConnectorError {
        let code = code_of(response);
        let body = match safe_body(response, &self.secrets()) {
            none if none.is_empty() => "(empty response body)".to_owned(),
            body => body,
        };
        let hint = match hint(
            response.status,
            code.as_deref().unwrap_or(""),
            self.signed_by,
        ) {
            "" => String::new(),
            hint => format!(" — {hint}"),
        };
        let said = if self.signed_by == SignedBy::Server {
            // It names the role and the account the server runs as, which are its operator's.
            tracing::warn!(
                region = %self.region,
                status = response.status,
                "AWS Security Hub refused a request signed as this server: {body}"
            );
            let code = code.as_deref().unwrap_or("no error code");
            format!("(HTTP {}, {code})", response.status)
        } else {
            format!("(HTTP {}): {}", response.status, quoted(&body))
        };
        let error =
            ConnectorError::new(format!("{STEP} failed {said}{hint}")).with_status(response.status);
        match code {
            Some(code) => error.with_code(code),
            None => error,
        }
    }
}
