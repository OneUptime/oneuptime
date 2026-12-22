//! AWS STS XML response parsing, host validation, and credential refresh scheduling.

use super::*;

/// When credentials fetched at `fetched_at` are fetched again: five minutes before they expire,
/// or - for ones that expire sooner - halfway to it. Ones without an expiry are reused for
/// fifteen minutes.
pub fn refresh_at(credentials: &AwsChainCredentials, fetched_at: DateTime<Utc>) -> DateTime<Utc> {
    let span = |duration: Duration| chrono::Duration::from_std(duration).unwrap_or_default();
    let Some(expires_at) = credentials.expires_at else {
        return fetched_at + span(AWS_CREDENTIALS_WITHOUT_EXPIRY_REUSE);
    };
    let early = expires_at - span(AWS_CREDENTIALS_REFRESH_BEFORE_EXPIRY);
    if early > fetched_at {
        return early;
    }
    let half_ms = ((expires_at - fetched_at).num_milliseconds() / 2).max(0);
    fetched_at + chrono::Duration::milliseconds(half_ms)
}

/// The STS endpoint of a Region: `sts.{region}.amazonaws.com`, or `amazonaws.com.cn` in the
/// China partition.
pub fn sts_host(region: &str) -> String {
    let value = region.trim().to_lowercase();
    let domain = if value.starts_with("cn-") {
        "amazonaws.com.cn"
    } else {
        "amazonaws.com"
    };
    format!("sts.{value}.{domain}")
}

/// Whether a full container credentials URI may be asked: https anywhere, or plain http to a
/// loopback address or the ECS or EKS Pod Identity agent.
pub fn is_allowed_container_credentials_uri(uri: &str) -> bool {
    let Ok(parsed) = url::Url::parse(uri) else {
        return false;
    };
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return false;
    }
    match parsed.scheme() {
        "https" => true,
        "http" => {
            let host = parsed.host_str().unwrap_or_default().to_lowercase();
            if PLAIN_HTTP_CONTAINER_HOSTS.contains(&host.as_str()) {
                return true;
            }
            // The loopback block, 127.0.0.0/8.
            let octets: Vec<&str> = host.split('.').collect();
            octets.len() == 4
                && octets.first() == Some(&"127")
                && octets.iter().all(|octet| {
                    (1..=3).contains(&octet.len())
                        && octet.bytes().all(|b| b.is_ascii_digit())
                        && octet.parse::<u16>().is_ok_and(|number| number <= 255)
                })
        }
        _ => false,
    }
}

/// A URL's host as `URL.host` says it: with its port when it is not the scheme's own.
pub(super) fn url_host(parsed: &url::Url) -> Option<String> {
    let host = parsed.host_str()?;
    Some(match parsed.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_string(),
    })
}

pub(super) fn host_of(url: &str) -> String {
    url::Url::parse(url)
        .ok()
        .and_then(|parsed| url_host(&parsed))
        .unwrap_or_else(|| url.to_string())
}

/// Which agent a container credentials address is, in words.
pub(super) fn describe_container_endpoint(url: &str) -> String {
    let host = host_of(url);
    if host == "169.254.170.2" {
        return "the Amazon ECS credentials endpoint (169.254.170.2)".to_string();
    }
    if EKS_POD_IDENTITY_HOSTS.contains(&host.as_str()) {
        return format!("the EKS Pod Identity agent ({host})");
    }
    format!("the container credentials endpoint ({host})")
}

/// An STS refusal, in words that say what to change. The token never reaches the message,
/// whatever STS echoes.
pub fn explain_sts_error(
    answer: &AwsChainHttpResponse,
    role_arn: &str,
    secrets: &[&str],
) -> AwsCredentialChainError {
    let (code, message) = read_sts_error(&answer.body_text);
    let status = if code.is_empty() {
        format!("HTTP {}", answer.status)
    } else {
        format!("HTTP {} {code}", answer.status)
    };
    let said = said_part(&message, secrets, "AWS STS said");
    let is_retryable = is_retryable_status(answer.status)
        || matches!(
            code.as_str(),
            "Throttling" | "IDPCommunicationError" | "ExpiredTokenException"
        );
    let meaning = match code.as_str() {
        "AccessDenied" => format!("AWS STS did not let this server assume the role {role_arn} ({status}). Check that the role's trust policy allows sts:AssumeRoleWithWebIdentity for this cluster's OIDC provider and OneUptime's service account."),
        "InvalidIdentityToken" => format!("AWS STS did not accept this server's web identity token for the role {role_arn} ({status}). Check that the token's issuer, the cluster's OIDC provider, is an identity provider in IAM."),
        "ExpiredTokenException" => format!("This server's web identity token has expired ({status}). It is read again on the next try."),
        "IDPRejectedClaim" => format!("AWS STS did not accept a claim in this server's web identity token for the role {role_arn} ({status}). Check the conditions in the role's trust policy."),
        "RegionDisabledException" => format!("AWS STS is not turned on in this server's Region for the account of the role {role_arn} ({status}). Turn it on in IAM's account settings."),
        _ if is_retryable => format!("AWS STS could not give this server credentials just now ({status}). It is asked again on the next try."),
        _ => format!("AWS STS did not give this server credentials for the role {role_arn} ({status})."),
    };
    AwsCredentialChainError::new(
        format!("{meaning}{said}"),
        is_retryable,
        AwsCredentialSource::WebIdentity,
    )
}

/// An STS error's code and words, from its JSON or its XML.
pub fn read_sts_error(body: &str) -> (String, String) {
    let trimmed = body.trim();
    if trimmed.starts_with('{') {
        let error = parse_json_object(trimmed).and_then(|parsed| parsed.get("Error").cloned());
        let text = |name: &str| {
            error
                .as_ref()
                .and_then(|error| error.get(name))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        return (text("Code"), text("Message"));
    }
    (
        read_xml_element(trimmed, "Code").unwrap_or_default(),
        read_xml_element(trimmed, "Message").unwrap_or_default(),
    )
}

/// The credentials in an `AssumeRoleWithWebIdentity` answer: JSON when STS honoured
/// `Accept: application/json`, otherwise its XML.
pub fn read_sts_credentials(body: &str) -> Option<AwsChainCredentials> {
    let trimmed = body.trim();
    let source = AwsCredentialSource::WebIdentity;
    if trimmed.starts_with('{') {
        let credentials = parse_json_object(trimmed)?
            .get("AssumeRoleWithWebIdentityResponse")?
            .get("AssumeRoleWithWebIdentityResult")?
            .get("Credentials")?
            .as_object()?
            .clone();
        return to_credentials(
            credentials.get("AccessKeyId"),
            credentials.get("SecretAccessKey"),
            credentials.get("SessionToken"),
            credentials.get("Expiration"),
            source,
        );
    }
    let text = |name: &str| read_xml_element(trimmed, name).map(Value::String);
    to_credentials(
        text("AccessKeyId").as_ref(),
        text("SecretAccessKey").as_ref(),
        text("SessionToken").as_ref(),
        text("Expiration").as_ref(),
        source,
    )
}

/// The text of the first `<name>...</name>` in a short XML answer, with the five predefined
/// entities decoded.
pub fn read_xml_element(xml: &str, name: &str) -> Option<String> {
    let open = format!("<{name}>");
    let close = format!("</{name}>");
    let start = xml.find(&open)? + open.len();
    let end = start + xml.get(start..)?.find(&close)?;
    Some(
        xml.get(start..end)?
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&apos;", "'")
            .replace("&amp;", "&")
            .trim()
            .to_string(),
    )
}

/// Credentials as a source wrote them, or `None` when a key is missing or would not fit in a
/// header.
pub(super) fn to_credentials(
    access_key_id: Option<&Value>,
    secret_access_key: Option<&Value>,
    session_token: Option<&Value>,
    expiration: Option<&Value>,
    source: AwsCredentialSource,
) -> Option<AwsChainCredentials> {
    let text = |value: Option<&Value>| {
        value
            .and_then(Value::as_str)
            .map(|text| text.trim().to_string())
            .unwrap_or_default()
    };
    let access_key_id = text(access_key_id);
    let secret_access_key = text(secret_access_key);
    let session_token = text(session_token);
    if !is_header_safe(&access_key_id)
        || !is_header_safe(&secret_access_key)
        || (!session_token.is_empty() && !is_header_safe(&session_token))
    {
        return None;
    }
    Some(AwsChainCredentials {
        access_key_id,
        secret_access_key,
        session_token: Some(session_token).filter(|token| !token.is_empty()),
        expires_at: expiration.and_then(read_expiration),
        source,
    })
}

/// STS's JSON gives seconds since the epoch; its XML, ECS, EKS and EC2 ISO 8601.
pub(super) fn read_expiration(value: &Value) -> Option<DateTime<Utc>> {
    if let Some(seconds) = value.as_f64().filter(|seconds| seconds.is_finite()) {
        #[allow(clippy::cast_possible_truncation)]
        let milliseconds = (seconds * 1000.0).round() as i64;
        return Utc.timestamp_millis_opt(milliseconds).single();
    }
    let text = value.as_str()?.trim();
    if text.is_empty() {
        return None;
    }
    if let Ok(time) = DateTime::parse_from_rfc3339(text) {
        return Some(time.with_timezone(&Utc));
    }
    // A date alone is its first moment, in UTC.
    NaiveDate::parse_from_str(text, "%Y-%m-%d")
        .ok()
        .and_then(|day| day.and_hms_opt(0, 0, 0))
        .map(|time| time.and_utc())
}

pub(super) fn parse_json_object(text: &str) -> Option<Map<String, Value>> {
    match serde_json::from_str::<Value>(text).ok()? {
        Value::Object(object) => Some(object),
        _ => None,
    }
}

/// A number as JavaScript writes it: `2`, not `2.0`.
pub(super) fn js_number(number: f64) -> String {
    if number.fract() == 0.0 && number.abs() < 1e15 {
        #[allow(clippy::cast_possible_truncation)]
        let whole = number as i64;
        whole.to_string()
    } else {
        number.to_string()
    }
}

/// Throttled, timed out on the source's side, or the source's own failure.
pub(super) const fn is_retryable_status(status: u16) -> bool {
    status == 429 || status == 408 || status >= 500
}

/// ` <who>: <words>.` from a source's answer, made safe to show: every secret replaced,
/// whitespace collapsed, cut to a line. Empty when it said nothing.
pub(super) fn said_part(text: &str, secrets: &[&str], who: &str) -> String {
    let mut said = text.to_string();
    for secret in secrets {
        if secret.chars().count() >= 4 {
            said = said.replace(secret, "[redacted]");
        }
    }
    let said = said.split_whitespace().collect::<Vec<_>>().join(" ");
    if said.is_empty() {
        return String::new();
    }
    let said = if said.chars().count() > MAX_DETAIL_LENGTH {
        format!(
            "{}…",
            said.chars().take(MAX_DETAIL_LENGTH).collect::<String>()
        )
    } else {
        said
    };
    // The message ends as a sentence, whatever the source's words end with.
    let ends = said.ends_with(['.', '!', '?', '…']);
    format!(" {who}: {said}{}", if ends { "" } else { "." })
}

pub(super) fn capitalize(text: &str) -> String {
    let mut characters = text.chars();
    match characters.next() {
        Some(first) => first.to_uppercase().chain(characters).collect(),
        None => String::new(),
    }
}
