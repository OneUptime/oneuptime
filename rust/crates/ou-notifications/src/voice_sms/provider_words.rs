//! What the people of a project are told of a calling or SMS provider that did not take a
//! message: which one it was, and why.

use http::StatusCode;
use serde_json::Value;
use url::Url;

use super::{TelephonyProviderKind, CALL_AND_SMS_GATEWAY_NAME};
use crate::no_answer::WhyNoAnswer;

/// The longest text of a provider that is repeated (Node `MAX_ERROR_BODY_LENGTH`).
const MAX_REPEATED_CHARACTERS: usize = 500;
/// A shorter secret is left alone: taking it out would garble what is left and hide nothing.
const MIN_SECRET_CHARACTERS: usize = 4;

/// `text` on one line, without the configuration's `secrets`, and cut when it is long
/// (`ProviderHttpClient.scrub`).
pub(crate) fn scrubbed_provider_text(text: &str, secrets: &[&str]) -> String {
    let mut scrubbed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut secrets: Vec<&str> = secrets
        .iter()
        .copied()
        .filter(|secret| secret.chars().count() >= MIN_SECRET_CHARACTERS)
        .collect();
    // The longest first, so none is left standing beside a part of it that is one too.
    secrets.sort_by_key(|secret| std::cmp::Reverse(secret.len()));
    for secret in secrets {
        scrubbed = scrubbed.replace(secret, "[redacted]");
    }
    match scrubbed.char_indices().nth(MAX_REPEATED_CHARACTERS) {
        Some((cut, _)) => format!("{}...", &scrubbed[..cut]),
        None => scrubbed,
    }
}

/// The error that a provider gave, for the server's log: its code with its sentence behind it,
/// as [`scrubbed_provider_text`] repeats them. None when it gave neither.
pub fn provider_error_text(
    code: Option<&str>,
    sentence: Option<&str>,
    secrets: &[&str],
) -> Option<String> {
    let said = match (given(code), given(sentence)) {
        (Some(code), Some(sentence)) => format!("{code} ({sentence})"),
        (Some(said), None) | (None, Some(said)) => said.to_owned(),
        (None, None) => return None,
    };
    Some(scrubbed_provider_text(&said, secrets))
}

fn given(text: Option<&str>) -> Option<&str> {
    text.map(str::trim).filter(|text| !text.is_empty())
}

/// What Node's `Providers/*` call the provider when it fails.
pub(super) fn provider_name(kind: TelephonyProviderKind, is_call: bool) -> &'static str {
    match kind {
        TelephonyProviderKind::Twilio => "Twilio",
        TelephonyProviderKind::Gateway => CALL_AND_SMS_GATEWAY_NAME,
        TelephonyProviderKind::HttpTemplate => "HTTP Template",
        TelephonyProviderKind::AwsEndUserMessaging if is_call => "AWS End User Messaging Voice",
        TelephonyProviderKind::AwsEndUserMessaging => "AWS End User Messaging",
        TelephonyProviderKind::AmazonSns => "Amazon SNS",
        TelephonyProviderKind::Telnyx => "Telnyx",
        TelephonyProviderKind::Vonage if is_call => "Vonage Voice",
        TelephonyProviderKind::Vonage => "Vonage SMS",
        TelephonyProviderKind::Plivo => "Plivo",
        TelephonyProviderKind::AzureAcs => "Azure Communication Services",
        TelephonyProviderKind::Sinch if is_call => "Sinch Voice",
        TelephonyProviderKind::Sinch => "Sinch SMS",
        TelephonyProviderKind::SipVoiceGateway => "SIP Voice Gateway",
        TelephonyProviderKind::Smpp => "SMPP",
        TelephonyProviderKind::Snpp => "SNPP",
    }
}

/// Where Azure has the resources of Communication Services, in each of its clouds
/// (Node `ALLOWED_ACS_HOST_SUFFIXES`).
pub(super) const AZURE_DOMAINS: [&str; 5] = [
    "communication.azure.com",
    "communication.azure.us",
    "communication.azure.cn",
    "communication.microsoft.scloud",
    "communication.eaglex.ic.gov",
];

/// A provider's own API: the domains it is at, and the fields its answer to a request it refused
/// says why in. No other provider's answer is repeated: a configuration names its server, so
/// whoever wrote it could read whatever answers there.
struct OwnApi {
    domains: &'static [&'static str],
    reason: &'static [&'static str],
}

fn own_api(kind: TelephonyProviderKind) -> Option<OwnApi> {
    let (domains, reason): (&[&str], &[&str]) = match kind {
        TelephonyProviderKind::AwsEndUserMessaging => (
            &["amazonaws.com", "amazonaws.com.cn"],
            &["/__type", "/message", "/Message"],
        ),
        TelephonyProviderKind::AmazonSns => (
            &["amazonaws.com", "amazonaws.com.cn"],
            &["<Code>", "<Message>"],
        ),
        TelephonyProviderKind::Telnyx => (
            &["api.telnyx.com"],
            &["/errors/0/code", "/errors/0/title", "/errors/0/detail"],
        ),
        TelephonyProviderKind::Vonage => (
            &["api.nexmo.com", "rest.nexmo.com"],
            &["/title", "/error_title", "/detail"],
        ),
        TelephonyProviderKind::Plivo => {
            (&["api.plivo.com"], &["/error", "/error/error", "/message"])
        }
        TelephonyProviderKind::AzureAcs => (&AZURE_DOMAINS, &["/error/code", "/error/message"]),
        TelephonyProviderKind::Sinch => (
            &["api.sinch.com"],
            &["/code", "/errorCode", "/text", "/message"],
        ),
        TelephonyProviderKind::Twilio
        | TelephonyProviderKind::Gateway
        | TelephonyProviderKind::HttpTemplate
        | TelephonyProviderKind::SipVoiceGateway
        | TelephonyProviderKind::Smpp
        | TelephonyProviderKind::Snpp => return None,
    };
    Some(OwnApi { domains, reason })
}

impl OwnApi {
    fn is_at(&self, asked: &Url) -> bool {
        let host = asked.host_str().unwrap_or_default();
        self.domains.iter().any(|domain| {
            host.strip_suffix(domain)
                .is_some_and(|before| before.is_empty() || before.ends_with('.'))
        })
    }

    /// Why the provider refused the request, by its `answer`: the code it gave, then its words.
    fn reason_in(&self, answer: &str) -> String {
        let json: Value = serde_json::from_str(answer).unwrap_or_default();
        self.reason
            .iter()
            .filter_map(|field| match *field {
                // `com.amazonaws.pinpointsmsvoicev2#ValidationException`
                "/__type" => json
                    .pointer(field)?
                    .as_str()?
                    .rsplit('#')
                    .next()
                    .map(str::to_owned),
                _ if field.starts_with('<') => {
                    let (_, after) = answer.split_once(field)?;
                    after.split_once('<').map(|(text, _)| text.to_owned())
                }
                _ => match json.pointer(field)? {
                    Value::String(text) => Some(text.clone()),
                    Value::Number(number) => Some(number.to_string()),
                    _ => None,
                },
            })
            .map(|text| text.trim().to_owned())
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join(" - ")
    }
}

/// A request that a provider answered with an error.
pub(super) struct Refused<'a> {
    pub(super) kind: TelephonyProviderKind,
    /// What people know the provider by.
    pub(super) name: &'a str,
    /// The address that was asked.
    pub(super) asked: &'a Url,
    /// What no text may show of the settings.
    pub(super) secrets: Vec<&'a str>,
}

/// What a provider that answered `status` said: "Telnyx returned HTTP 422: 40310 - Invalid
/// 'to' address." All of its `answer` is for the server's log alone.
pub(super) fn refusal(refused: &Refused<'_>, status: StatusCode, answer: &str) -> String {
    let Refused {
        kind,
        name,
        asked,
        secrets,
    } = refused;
    let status = status.as_u16();
    tracing::warn!(
        provider = name,
        status,
        answer = %scrubbed_provider_text(answer, secrets),
        "a calling or SMS provider refused a request"
    );
    let reason = own_api(*kind)
        .filter(|api| api.is_at(asked))
        .map(|api| scrubbed_provider_text(&api.reason_in(answer), secrets))
        .unwrap_or_default();
    match reason.trim_end_matches('.') {
        "" => format!("{name} returned HTTP {status}."),
        reason => format!("{name} returned HTTP {status}: {reason}."),
    }
}

/// Why nothing was sent to the server a configuration names, which `refusal` says may not be
/// reached.
pub(super) fn not_allowed(kind: TelephonyProviderKind, is_call: bool, refusal: &str) -> String {
    let name = provider_name(kind, is_call);
    if kind == TelephonyProviderKind::Gateway {
        // The installation's own: its address is its administrator's to know.
        tracing::error!("The URL of {name} was refused: {refusal}");
        return format!(
            "Not delivered: the URL of {name} is not allowed. Your administrator can see why in the server's log."
        );
    }
    request_failed(name, refusal)
}

/// That a request to `provider` got no answer, and `why`.
pub(super) fn request_failed(provider: &str, why: &str) -> String {
    format!("{provider}: request failed ({why}).")
}

/// Why `provider` gave no answer. What the network said is for the server's log: it can name an
/// address in the server's network, or the proxy the server goes out through.
pub(crate) fn unanswered(provider: &str, error: reqwest::Error) -> String {
    let why = match WhyNoAnswer::of(&error) {
        WhyNoAnswer::NotARequest => "the credentials cannot be sent as they are written".to_owned(),
        why => why.to_string(),
    };
    tracing::warn!(
        provider,
        error = ?error.without_url(),
        "a calling or SMS provider gave no answer"
    );
    request_failed(provider, &why)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_providers_error_is_its_code_and_its_sentence_without_secrets_and_cut() {
        assert_eq!(
            provider_error_text(
                Some("invalid_client"),
                Some("AADSTS7000215: Invalid client secret.\r\nTrace ID: 1 of KEY-1234"),
                &["KEY-1234", ""],
            )
            .as_deref(),
            Some(
                "invalid_client (AADSTS7000215: Invalid client secret. Trace ID: 1 of [redacted])"
            )
        );
        for (code, sentence, said) in [
            (Some("access_denied"), None, Some("access_denied")),
            (Some(" "), Some("Not now."), Some("Not now.")),
            (None, Some(""), None),
        ] {
            assert_eq!(provider_error_text(code, sentence, &[]).as_deref(), said);
        }
        let long = provider_error_text(Some("invalid_client"), Some(&"x".repeat(5_000)), &[]);
        assert_eq!(
            long.map(|said| said.chars().count()),
            Some(MAX_REPEATED_CHARACTERS + 3)
        );
    }

    #[test]
    fn a_providers_text_is_one_line_without_secrets_and_cut() {
        assert_eq!(
            scrubbed_provider_text("  Bad\n key\tKEY-1234  ", &["KEY-1234"]),
            "Bad key [redacted]"
        );
        // A secret that holds another is taken out whole.
        assert_eq!(
            scrubbed_provider_text("abcd-efgh and abcd", &["abcd", "abcd-efgh"]),
            "[redacted] and [redacted]"
        );
        // A secret as short as a word is no secret to take out.
        assert_eq!(scrubbed_provider_text("abc def", &["abc", ""]), "abc def");
        let long = "é".repeat(501);
        assert_eq!(
            scrubbed_provider_text(&long, &[]),
            format!("{}...", "é".repeat(500))
        );
        assert_eq!(
            scrubbed_provider_text(&"é".repeat(500), &[]),
            "é".repeat(500)
        );
    }

    fn said(
        kind: TelephonyProviderKind,
        asked: &str,
        status: u16,
        answer: &str,
    ) -> Result<String, Box<dyn std::error::Error>> {
        let refused = Refused {
            kind,
            name: provider_name(kind, false),
            asked: &Url::parse(asked)?,
            secrets: vec!["KEY-1234"],
        };
        Ok(refusal(&refused, StatusCode::from_u16(status)?, answer))
    }

    #[test]
    fn a_provider_s_own_api_says_why_it_refused() -> Result<(), Box<dyn std::error::Error>> {
        use TelephonyProviderKind as Kind;

        for (kind, base_url, answer, expected) in [
            (
                Kind::Telnyx,
                "https://api.telnyx.com/v2",
                r#"{"errors":[{"code":"40310","title":"Invalid 'to' address","detail":"The number is not valid."}]}"#,
                "Telnyx returned HTTP 422: 40310 - Invalid 'to' address - The number is not valid.",
            ),
            (
                Kind::Vonage,
                "https://API.nexmo.com",
                r#"{"title":"Unauthorized","detail":"You did not provide correct credentials."}"#,
                "Vonage SMS returned HTTP 422: Unauthorized - You did not provide correct credentials.",
            ),
            (
                Kind::Plivo,
                "https://api.plivo.com",
                r#"{"api_id":"1","error":"src parameter is not valid"}"#,
                "Plivo returned HTTP 422: src parameter is not valid.",
            ),
            (
                Kind::AzureAcs,
                "https://acme.communication.azure.com",
                r#"{"error":{"code":"Denied","message":"Denied by the resource provider."}}"#,
                "Azure Communication Services returned HTTP 422: Denied - Denied by the resource provider.",
            ),
            (
                Kind::AzureAcs,
                "https://acme.communication.azure.cn",
                r#"{"error":{"code":"Denied","message":"Denied by the resource provider."}}"#,
                "Azure Communication Services returned HTTP 422: Denied - Denied by the resource provider.",
            ),
            (
                Kind::Sinch,
                "https://eu.sms.api.sinch.com",
                r#"{"code":"syntax_constraint_violation","text":"Invalid MSISDN"}"#,
                "Sinch SMS returned HTTP 422: syntax_constraint_violation - Invalid MSISDN.",
            ),
            (
                Kind::Sinch,
                "https://eu.sms.api.sinch.com",
                r#"{"errorCode":40001,"message":"Unauthorized"}"#,
                "Sinch SMS returned HTTP 422: 40001 - Unauthorized.",
            ),
            (
                Kind::AwsEndUserMessaging,
                "https://sms-voice.eu-west-1.amazonaws.com",
                r#"{"__type":"com.amazonaws.pinpointsmsvoicev2#ValidationException","message":"Bad number"}"#,
                "AWS End User Messaging returned HTTP 422: ValidationException - Bad number.",
            ),
            (
                Kind::AmazonSns,
                "https://sns.cn-north-1.amazonaws.com.cn",
                "<ErrorResponse><Error><Code>InvalidParameter</Code><Message>Bad number</Message></Error></ErrorResponse>",
                "Amazon SNS returned HTTP 422: InvalidParameter - Bad number.",
            ),
            // A key it repeats is taken out.
            (
                Kind::Plivo,
                "https://api.plivo.com",
                r#"{"error":"KEY-1234 may not send"}"#,
                "Plivo returned HTTP 422: [redacted] may not send.",
            ),
            // An answer that says nothing it is known to say.
            (
                Kind::Plivo,
                "https://api.plivo.com",
                "<html>upstream 10.0.0.7 timed out</html>",
                "Plivo returned HTTP 422.",
            ),
        ] {
            assert_eq!(said(kind, base_url, 422, answer)?, expected);
        }
        Ok(())
    }

    /// The server is the one the configuration names: whatever answers there is not repeated
    /// unless it is the provider itself.
    #[test]
    fn what_any_other_server_answers_is_not_repeated() -> Result<(), Box<dyn std::error::Error>> {
        use TelephonyProviderKind as Kind;

        let answer = r#"{"errors":[{"code":"1","title":"the database is at 10.0.0.7"}],"message":"the database is at 10.0.0.7"}"#;
        for base_url in [
            "http://10.0.0.7:8080",
            "https://api.telnyx.com.example.com",
            "https://evilapi.telnyx.com",
            "https://example.com/api.telnyx.com",
            "https://api.telnyx.com@example.com",
        ] {
            assert_eq!(
                said(Kind::Telnyx, base_url, 500, answer)?,
                "Telnyx returned HTTP 500.",
                "{base_url}"
            );
        }
        // These are always someone's own server.
        for (kind, name) in [
            (Kind::SipVoiceGateway, "SIP Voice Gateway"),
            (Kind::HttpTemplate, "HTTP Template"),
        ] {
            assert_eq!(
                said(kind, "https://api.telnyx.com", 502, answer)?,
                format!("{name} returned HTTP 502.")
            );
        }
        Ok(())
    }

    #[test]
    fn a_server_that_may_not_be_asked_is_said_to_be_the_configurations() {
        let refusal = "Webhook URL points to a private network address and is not allowed.";
        assert_eq!(
            not_allowed(TelephonyProviderKind::SipVoiceGateway, true, refusal),
            "SIP Voice Gateway: request failed (Webhook URL points to a private network address and is not allowed.)."
        );
        // The installation's own gateway: where it is, is not for a project to read.
        assert_eq!(
            not_allowed(TelephonyProviderKind::Gateway, true, refusal),
            "Not delivered: the URL of the SMS and call gateway is not allowed. Your administrator can see why in the server's log."
        );
    }
}
