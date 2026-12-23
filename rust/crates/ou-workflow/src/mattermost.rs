//! Mattermost incoming webhook validation, normalization, and sanitized webhook
//! error formatting (`MattermostWebhook.ts`, `SendMessageToChannel.ts`, `A5-T6-09`).

use ou_http_kit::HttpClientError;
use serde_json::Value;
use url::Url;

use crate::types::WorkflowError;

/// Length of a Mattermost incoming webhook ID (`26` lowercase ASCII letters/digits).
pub(crate) const MATTERMOST_WEBHOOK_ID_LENGTH: usize = 26;
/// Maximum Mattermost channel/username length (`64` characters).
pub(crate) const MATTERMOST_MAX_NAME_LENGTH: usize = 64;
/// Maximum URL length accepted for Mattermost webhook and icon URLs.
pub(crate) const MATTERMOST_MAX_URL_LENGTH: usize = 2048;
/// Maximum Mattermost webhook response body read (`64 KiB`, `MATTERMOST_MAX_RESPONSE_BYTES`).
pub(crate) const MATTERMOST_MAX_RESPONSE_BYTES: usize = 64 * 1024;
/// Maximum length of a sanitized Mattermost AppError reason quoted in logs.
const MATTERMOST_MAX_REASON_LENGTH: usize = 300;
const HOOKS_PATH_SEGMENT: &str = "/hooks/";
const MATTERMOST_WEBHOOK_URL_LABEL: &str = "Mattermost Incoming Webhook URL";

/// Validates a Mattermost incoming webhook URL matching Node's
/// `MattermostWebhook.getWebhookUrlProblem`:
/// - `http://` or `https://` literal scheme
/// - No spaces, control characters, or backslashes
/// - No userinfo (`@`, username, password)
/// - Valid non-empty host (no `https:///...`)
/// - No query (`?`) or fragment (`#`)
/// - Path ends with `/hooks/<26 lowercase alphanumeric chars>` verbatim (no `..` traversal)
///
/// Never quotes any portion of the secret webhook URL in returned error messages.
pub(crate) fn validate_mattermost_webhook_url(raw: &str) -> Result<String, WorkflowError> {
    let value = raw.trim();
    if value.is_empty() {
        return Err(WorkflowError::BadData(format!(
            "{MATTERMOST_WEBHOOK_URL_LABEL} not found. Paste the URL Mattermost shows for the webhook under Integrations, Incoming Webhooks."
        )));
    }
    if value.len() > MATTERMOST_MAX_URL_LENGTH {
        return Err(WorkflowError::BadData(format!(
            "{MATTERMOST_WEBHOOK_URL_LABEL} is too long to be a webhook's URL."
        )));
    }
    if value
        .chars()
        .any(|c| (c as u32) <= 0x20 || (c as u32) == 0x7f || c == '\\')
    {
        return Err(WorkflowError::BadData(format!(
            "{MATTERMOST_WEBHOOK_URL_LABEL} holds a space, a line break or a backslash, which a webhook's URL never does. Paste it again, exactly as Mattermost shows it."
        )));
    }

    let parsed = Url::parse(value).map_err(|_| {
        WorkflowError::BadData(format!(
            "{MATTERMOST_WEBHOOK_URL_LABEL} is not a URL. It looks like https://mattermost.example.com/hooks/ and then the webhook's ID."
        ))
    })?;

    if (parsed.scheme() != "https" && parsed.scheme() != "http")
        || !(value.starts_with("https://") || value.starts_with("http://"))
    {
        return Err(WorkflowError::BadData(format!(
            "{MATTERMOST_WEBHOOK_URL_LABEL} must start with https:// (or http:// for a server without TLS)."
        )));
    }

    if !parsed.username().is_empty() || parsed.password().is_some() || value.contains('@') {
        return Err(WorkflowError::BadData(format!(
            "{MATTERMOST_WEBHOOK_URL_LABEL} must not hold a user name or a password."
        )));
    }

    let scheme_len = if value.starts_with("https://") {
        "https://".len()
    } else {
        "http://".len()
    };
    if parsed.host_str().is_none() || value.as_bytes().get(scheme_len) == Some(&b'/') {
        return Err(WorkflowError::BadData(format!(
            "{MATTERMOST_WEBHOOK_URL_LABEL} has no server in it."
        )));
    }

    if value.contains('?')
        || value.contains('#')
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err(WorkflowError::BadData(format!(
            "{MATTERMOST_WEBHOOK_URL_LABEL} ends with the webhook's ID: nothing goes after it, no ? and no #."
        )));
    }

    let pathname = parsed.path();
    let Some(hooks_idx) = pathname.rfind(HOOKS_PATH_SEGMENT) else {
        return Err(WorkflowError::BadData(invalid_webhook_path_message()));
    };
    let tail = &pathname[hooks_idx..];
    let id = &tail[HOOKS_PATH_SEGMENT.len()..];
    if id.len() != MATTERMOST_WEBHOOK_ID_LENGTH
        || !id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        || !value.ends_with(tail)
    {
        return Err(WorkflowError::BadData(invalid_webhook_path_message()));
    }

    Ok(value.to_owned())
}

fn invalid_webhook_path_message() -> String {
    format!(
        "{MATTERMOST_WEBHOOK_URL_LABEL} is not an incoming webhook's URL. It is the server's address, then /hooks/ and the webhook's ID of {MATTERMOST_WEBHOOK_ID_LENGTH} lowercase letters and digits, as Mattermost shows it under Integrations, Incoming Webhooks."
    )
}

/// Normalizes and validates a Mattermost channel name (`MattermostWebhook.getChannel`):
/// trims, lowercases, strips a leading `~` or `#`, accepts optional `@` for direct messages,
/// and validates length `<= 64` and `[a-z0-9-_.]`.
pub(crate) fn normalize_mattermost_channel(raw: &str) -> Result<String, WorkflowError> {
    let trimmed = raw.trim().to_ascii_lowercase();
    let stripped = trimmed
        .strip_prefix('~')
        .or_else(|| trimmed.strip_prefix('#'))
        .unwrap_or(&trimmed);
    let (is_dm, name) = match stripped.strip_prefix('@') {
        Some(rest) => (true, rest),
        None => (false, stripped),
    };
    if name.is_empty() {
        return Err(WorkflowError::BadData(
            "Channel needs a channel's name, such as town-square, or @ and a username for a direct message."
                .to_owned(),
        ));
    }
    if name.len() > MATTERMOST_MAX_NAME_LENGTH {
        return Err(WorkflowError::BadData(format!(
            "Channel is longer than a Mattermost channel's name can be ({MATTERMOST_MAX_NAME_LENGTH} characters)."
        )));
    }
    let valid_chars = name
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_' | b'.'));
    if !valid_chars {
        return Err(WorkflowError::BadData(if is_dm {
            "Channel takes @ and a username for a direct message, such as @jane.doe: lowercase letters, digits, '.', '-' and '_'."
                .to_owned()
        } else {
            "Channel takes the channel's name as its URL shows it, such as town-square, not the name it is shown under: lowercase letters, digits, '-' and '_'."
                .to_owned()
        }));
    }
    Ok(if is_dm {
        format!("@{name}")
    } else {
        name.to_owned()
    })
}

/// Validates a Mattermost override username (`MattermostWebhook.getUsername`).
pub(crate) fn validate_mattermost_username(raw: &str) -> Result<String, WorkflowError> {
    let username = raw.trim();
    if username.chars().count() > MATTERMOST_MAX_NAME_LENGTH {
        return Err(WorkflowError::BadData(format!(
            "Username can be at most {MATTERMOST_MAX_NAME_LENGTH} characters, as a Mattermost username can."
        )));
    }
    if username
        .chars()
        .any(|c| (c as u32) < 0x20 || (c as u32) == 0x7f)
    {
        return Err(WorkflowError::BadData(
            "Username must be one line, without line breaks or tabs.".to_owned(),
        ));
    }
    Ok(username.to_owned())
}

/// Validates a Mattermost `icon_url` (`MattermostWebhook.getIconUrl`): `http://` or `https://`
/// URL with non-empty host and length `<= 2048`.
pub(crate) fn validate_mattermost_icon_url(raw: &str) -> Result<String, WorkflowError> {
    let icon_url = raw.trim();
    let parsed = Url::parse(icon_url).ok();
    let valid = icon_url.len() <= MATTERMOST_MAX_URL_LENGTH
        && parsed.is_some_and(|u| {
            (u.scheme() == "https" || u.scheme() == "http") && u.host_str().is_some()
        });
    if !valid {
        return Err(WorkflowError::BadData(
            "Icon URL must be the https:// address of a picture, such as https://example.com/oneuptime.png."
                .to_owned(),
        ));
    }
    Ok(icon_url.to_owned())
}

/// Formats a sanitized Mattermost non-2xx HTTP error without leaking raw response bodies or URLs
/// (`MattermostWebhook.describeHttpError`). Only parses structured Mattermost AppError JSON.
pub(crate) fn describe_mattermost_http_error(
    status: u16,
    body: &[u8],
    has_channel: bool,
) -> String {
    let status_label = format!("HTTP {status}");
    if let Some((app_id, message)) = parse_mattermost_app_error(body) {
        let cleaned = clean_reason(&message);
        if !cleaned.is_empty() {
            let reason = as_sentence(&cleaned);
            let hint = mattermost_refusal_hint(&app_id, has_channel);
            let verb = if status >= 500 {
                "could not take the message"
            } else {
                "refused the message"
            };
            return match hint {
                Some(hint) => format!("Mattermost {verb} ({status_label}): {reason} {hint}"),
                None => format!("Mattermost {verb} ({status_label}): {reason}"),
            };
        }
    }
    if status == 404 {
        return format!(
            "Mattermost did not take the message: the server answered {status_label}, and not as Mattermost answers. Check that {MATTERMOST_WEBHOOK_URL_LABEL} is the webhook's URL, as Mattermost shows it."
        );
    }
    format!("Mattermost did not take the message: the server answered {status_label}.")
}

/// Formats a sanitized non-2xx HTTP error for generic webhook providers without leaking raw body bytes.
pub(crate) fn describe_sanitized_webhook_http_error(provider_name: &str, status: u16) -> String {
    format!("{provider_name} returned HTTP {status}.")
}

/// Classifies an [`HttpClientError`] into a safe, URL-free error message so secret webhook URLs
/// embedded inside `reqwest`/transport diagnostics never leak into `WorkflowLog`.
pub(crate) fn describe_sanitized_webhook_transport_error(
    provider_name: &str,
    err: &HttpClientError,
    timeout_secs: u64,
) -> WorkflowError {
    match err {
        HttpClientError::Ssrf(_) => WorkflowError::BadData(format!(
            "{provider_name} webhook URL was blocked by the outbound network policy."
        )),
        HttpClientError::ResponseTooLarge { .. } => WorkflowError::ServiceUnavailable(format!(
            "{provider_name}'s answer was larger than an answer to a webhook can be, so it was not read."
        )),
        HttpClientError::Transport(detail) => {
            let lower = detail.to_ascii_lowercase();
            let message = if lower.contains("timed out")
                || lower.contains("timeout")
                || lower.contains("deadline")
            {
                format!(
                    "{provider_name} did not answer within {} seconds, so the message may not have been posted.",
                    timeout_secs.max(1)
                )
            } else if lower.contains("connection refused") || lower.contains("econnrefused") {
                format!("The {provider_name} server refused the connection.")
            } else if lower.contains("connection reset")
                || lower.contains("connection closed")
                || lower.contains("broken pipe")
                || lower.contains("unexpected eof")
                || lower.contains("hang up")
            {
                format!(
                    "The connection to the {provider_name} server closed before it answered, so the message may not have been posted."
                )
            } else if lower.contains("tls")
                || lower.contains("ssl")
                || lower.contains("certificate")
                || lower.contains("handshake")
                || lower.contains("wrong version number")
            {
                format!("Could not establish a trusted TLS connection to the {provider_name} server.")
            } else if lower.contains("dns")
                || lower.contains("failed to lookup")
                || lower.contains("name or service not known")
                || lower.contains("no address associated")
            {
                format!("The {provider_name} server host name could not be resolved.")
            } else if lower.contains("redirect") {
                format!("{provider_name} responded with an unexpected redirect.")
            } else {
                format!("Could not reach the {provider_name} server.")
            };
            WorkflowError::ServiceUnavailable(message)
        }
    }
}

/// Ensures pre-flight URL/DNS/SSRF errors for secret webhooks never echo the secret URL path.
pub(crate) fn sanitize_webhook_preflight_error(
    provider_name: &str,
    err: WorkflowError,
) -> WorkflowError {
    match err {
        WorkflowError::BadData(_) => WorkflowError::BadData(format!(
            "{provider_name} webhook URL was blocked by the outbound network policy."
        )),
        WorkflowError::ServiceUnavailable(_) => WorkflowError::ServiceUnavailable(format!(
            "Could not resolve or reach the {provider_name} server."
        )),
        other => other,
    }
}

fn parse_mattermost_app_error(body: &[u8]) -> Option<(String, String)> {
    let parsed: Value = serde_json::from_slice(body).ok()?;
    let obj = parsed.as_object()?;
    let id = obj.get("id").and_then(Value::as_str)?.trim();
    let message = obj.get("message").and_then(Value::as_str)?.trim();
    if id.is_empty() || message.is_empty() {
        return None;
    }
    // Require Mattermost's structured AppError shape (`status_code` integer or `.app_error` id)
    // so arbitrary non-Mattermost JSON error bodies are not echoed blindly.
    let looks_like_app_error =
        id.ends_with(".app_error") || obj.get("status_code").and_then(Value::as_u64).is_some();
    if !looks_like_app_error {
        return None;
    }
    Some((id.to_owned(), message.to_owned()))
}

fn mattermost_refusal_hint(app_id: &str, has_channel: bool) -> Option<&'static str> {
    match app_id {
        "web.incoming_webhook.invalid.app_error" => {
            Some("The webhook may have been deleted: add a new one, and use its URL.")
        }
        "web.incoming_webhook.disabled.app_error" => {
            Some("A Mattermost system admin turns incoming webhooks on in the System Console, under Integrations.")
        }
        "web.incoming_webhook.channel_locked.app_error" => {
            Some("This webhook is locked to its own channel: leave Channel empty, or use a webhook that is not locked.")
        }
        "web.incoming_webhook.channel.app_error" if has_channel => {
            Some("Channel takes the channel's name as its URL shows it, such as town-square, not the name it is shown under.")
        }
        _ => None,
    }
}

fn clean_reason(raw: &str) -> String {
    let collapsed: String = raw
        .chars()
        .map(|c| {
            if c.is_control() || c == '\r' || c == '\n' || c == '\t' {
                ' '
            } else {
                c
            }
        })
        .collect();
    let mut words = Vec::new();
    for token in collapsed.split_whitespace() {
        let lower = token.to_ascii_lowercase();
        if lower.starts_with("http://") || lower.starts_with("https://") {
            words.push("[redacted-url]");
        } else {
            words.push(token);
        }
    }
    let joined = words.join(" ");
    joined.chars().take(MATTERMOST_MAX_REASON_LENGTH).collect()
}

fn as_sentence(text: &str) -> String {
    if text.ends_with(['.', '!', '?', '…']) {
        text.to_owned()
    } else {
        format!("{text}.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID_ID: &str = "abcdefghijklmnopqrstuvwxyz";
    const VALID_URL: &str = "https://mattermost.example.com/hooks/abcdefghijklmnopqrstuvwxyz";

    #[test]
    fn validates_mattermost_webhook_urls_without_leaking_url() {
        assert_eq!(
            validate_mattermost_webhook_url(VALID_URL).ok().as_deref(),
            Some(VALID_URL)
        );
        assert_eq!(
            validate_mattermost_webhook_url(&format!(
                "  http://mm.internal:8065/subpath/hooks/{VALID_ID}\n"
            ))
            .ok()
            .as_deref(),
            Some(&format!("http://mm.internal:8065/subpath/hooks/{VALID_ID}")[..])
        );

        let secret_token = "s3cr3tw3bh00k1d01234567890";
        let bad_cases = [
            "".to_owned(),
            format!("ftp://mattermost.example.com/hooks/{secret_token}"),
            format!("https://user:pass@mattermost.example.com/hooks/{secret_token}"),
            format!("https://mattermost.example.com/hooks/{secret_token}?extra=1"),
            format!("https://mattermost.example.com/hooks/{secret_token}#frag"),
            format!("https://mattermost.example.com/api/v4/posts/{secret_token}"),
            format!("https://mattermost.example.com/hooks/{}", "A".repeat(26)),
            "https://mattermost.example.com/hooks/tooshort".to_owned(),
            format!("https://mattermost.example.com/hooks/x/../{secret_token}"),
            format!("https:///hooks/{secret_token}"),
            format!("https://mattermost.example.com/hooks/{secret_token} trailing"),
        ];
        for bad in &bad_cases {
            let err = validate_mattermost_webhook_url(bad);
            assert!(err.is_err(), "expected rejection for {bad:?}");
            if let Err(e) = err {
                let msg = e.to_string();
                assert!(
                    !msg.contains(secret_token),
                    "error message must never quote secret webhook token: {msg}"
                );
            }
        }
    }

    #[test]
    fn normalizes_channel_and_validates_username_and_icon_url() {
        assert_eq!(
            normalize_mattermost_channel(" ~Town-Square ")
                .ok()
                .as_deref(),
            Some("town-square")
        );
        assert_eq!(
            normalize_mattermost_channel("#Incidents_01")
                .ok()
                .as_deref(),
            Some("incidents_01")
        );
        assert_eq!(
            normalize_mattermost_channel("@Jane.Doe").ok().as_deref(),
            Some("@jane.doe")
        );
        assert!(normalize_mattermost_channel("#").is_err());
        assert!(normalize_mattermost_channel("bad channel name!").is_err());
        assert!(normalize_mattermost_channel(&"a".repeat(65)).is_err());

        assert_eq!(
            validate_mattermost_username("  OneUptime Bot  ")
                .ok()
                .as_deref(),
            Some("OneUptime Bot")
        );
        assert!(validate_mattermost_username("line1\nline2").is_err());
        assert!(validate_mattermost_username(&"u".repeat(65)).is_err());

        assert_eq!(
            validate_mattermost_icon_url(" https://cdn.example.com/icon.png ")
                .ok()
                .as_deref(),
            Some("https://cdn.example.com/icon.png")
        );
        assert!(validate_mattermost_icon_url("javascript:alert(1)").is_err());
        assert!(validate_mattermost_icon_url("data:image/png;base64,AAAA").is_err());
        assert!(validate_mattermost_icon_url("not-a-url").is_err());
    }

    #[test]
    fn scrubs_raw_bodies_and_urls_from_webhook_errors() {
        let html_err = describe_mattermost_http_error(
            502,
            b"<html><body>Internal Secret Proxy Stacktrace https://secret.internal/hooks/abc</body></html>",
            false,
        );
        assert!(!html_err.contains("Internal Secret Proxy"));
        assert!(!html_err.contains("https://secret.internal"));
        assert!(html_err.contains("HTTP 502"));

        let app_err = describe_mattermost_http_error(
            404,
            br#"{"id":"web.incoming_webhook.channel.app_error","message":"Couldn't find the channel","status_code":404}"#,
            true,
        );
        assert!(app_err.contains("Couldn't find the channel."));
        assert!(app_err.contains("town-square"));

        let transport_err = describe_sanitized_webhook_transport_error(
            "Mattermost",
            &HttpClientError::Transport(format!(
                "error sending request for url ({VALID_URL}): connection refused"
            )),
            15,
        );
        let msg = transport_err.to_string();
        assert!(
            !msg.contains(VALID_ID),
            "transport error leaked secret URL: {msg}"
        );
        assert!(
            msg.contains("refused the connection"),
            "unexpected msg: {msg}"
        );
    }
}
