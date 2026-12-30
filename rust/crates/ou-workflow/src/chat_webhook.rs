//! Posting a message to a chat tool's incoming webhook, and what a step says when it was not
//! taken, or not while the run had the time for it.
//!
//! A webhook's URL is a credential: whoever has it can post to the channel. An error goes into
//! the run's log and on to the next step, so none of these holds the URL or any part of it, not
//! even where the HTTP client's own words or the server's answer do.

use std::future::Future;
use std::net::IpAddr;
use std::time::{Duration, Instant};

use bytes::Bytes;
use http::header::{ACCEPT, CONTENT_TYPE, USER_AGENT};
use http::{HeaderMap, HeaderValue, Method};
use ou_config::TextRoom;
use ou_http_kit::{
    not_sent, BoundedResponse, CertificateCheck, NameMismatch, PinnedRequest, PinnedRequestError,
    RetryConfig, SsrfPolicy, TlsOptions, Unanswered,
};
use ou_notifications::tries::{answered_within, asked_wait, Failure, Tries};
use ou_runtime::job_places::WaitsOutside;
use serde_json::Value;
use url::Url;

use crate::api_step::{read_answer, refusal_message};
use crate::js;
use crate::types::WorkflowError;

/// The code of a request that got no answer in the time it had, as axios names it.
const NOT_IN_TIME: &str = "ECONNABORTED";
/// What stands here for an answer larger than is read: axios gives it no code of its own.
pub(crate) const ANSWER_TOO_LARGE: &str = "ANSWER_TOO_LARGE";

/// Kept back from a run's time, so that it can still record what came of a step and go on.
pub(crate) const WORKFLOW_TIME_MARGIN: Duration = Duration::from_secs(2);

/// How much memory an answer may take that is read for the server's own reason, in MB.
const MAX_REASON_MB: usize = 1;
/// How much of a server's own reason is quoted.
const MAX_REASON_LENGTH: usize = 300;
/// A part of a webhook's URL this long is its secret; a shorter one (`services`) is a word a
/// server may well use.
const SHORTEST_SECRET: usize = 16;

/// The codes of a message that never left, because no connection to the server came about.
const NEVER_CONNECTED: [&str; 4] = [
    "ECONNREFUSED",
    "ENETUNREACH",
    "EHOSTUNREACH",
    "EADDRNOTAVAIL",
];

/// Node's code for a failure the HTTP client only tells in words.
const CODES_BY_WORDS: [(&str, &str); 5] = [
    ("Network is unreachable", "ENETUNREACH"),
    ("No route to host", "EHOSTUNREACH"),
    ("assign requested address", "EADDRNOTAVAIL"),
    ("timed out", "ETIMEDOUT"),
    ("Broken pipe", "EPIPE"),
];

/// What comes of `sending` a message through `system` while the run has the time for it:
/// `time_left` is all it has, `None` where no run waits for the message.
pub(crate) async fn sent_in_time<T>(
    system: &str,
    time_left: Option<Duration>,
    sending: impl Future<Output = Result<T, WorkflowError>>,
) -> Result<T, WorkflowError> {
    let Some(time_left) = time_left else {
        return sending.await;
    };
    let time = time_left.saturating_sub(WORKFLOW_TIME_MARGIN);
    let sent = answered_within(time, sending).await;
    sent.unwrap_or_else(|| {
        Err(WorkflowError::ServiceUnavailable(format!("{system} did not answer before the run's time was up. The message may have been sent all the same.")))
    })
}

/// A message to one incoming webhook.
pub(crate) struct WebhookPost<'a> {
    pub(crate) url: &'a Url,
    /// The addresses the URL's checks approved.
    pub(crate) addresses: Vec<IpAddr>,
    /// The checks themselves, made again where the request is sent.
    pub(crate) policy: &'a SsrfPolicy,
    /// What OneUptime says it is.
    pub(crate) user_agent: &'a str,
    pub(crate) payload: &'a Value,
    /// How long the answer may take.
    pub(crate) time: Duration,
    /// How much of the answer is read.
    pub(crate) max_response_bytes: usize,
    /// Whether the message goes past the outbound proxy.
    pub(crate) is_direct: bool,
}

/// Why a message got no answer.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum NoAnswer {
    /// It never left for its server: why, in words that say what to do.
    NotSent(String),
    /// The code of what went wrong, "" where it has no name (see [`failure_code`]).
    Failed(String),
}

impl NoAnswer {
    /// Why a request to `url` failed with `error`.
    pub(crate) fn of(error: &PinnedRequestError, url: &Url) -> Self {
        match not_sent(error, url) {
            Some(words) => Self::NotSent(words),
            None => Self::Failed(failure_code(error).to_string()),
        }
    }

    /// How sure it is that nobody took the message. `None` when the next one would fail as well.
    pub(crate) fn failure(&self) -> Option<Failure> {
        match self {
            Self::NotSent(_) => None,
            Self::Failed(code) if code == ANSWER_TOO_LARGE => None,
            Self::Failed(code) if NEVER_CONNECTED.contains(&code.as_str()) => {
                Some(Failure::NotTaken)
            }
            Self::Failed(_) => Some(Failure::Unanswered),
        }
    }

    /// Why `system` gave no answer to a message sent to it within `time`.
    pub(crate) fn words(&self, system: &str, time: Duration) -> String {
        match self {
            Self::NotSent(words) => words.clone(),
            Self::Failed(code) => not_reached(system, code, time),
        }
    }
}

impl WebhookPost<'_> {
    /// Posts the message once, as JSON: the answer, or why there is none. It goes only to the
    /// approved addresses, or through the outbound proxy: no redirect is followed.
    pub(crate) async fn send(&self) -> Result<BoundedResponse, NoAnswer> {
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
        if let Ok(user_agent) = HeaderValue::from_str(self.user_agent) {
            headers.insert(USER_AGENT, user_agent);
        }
        let config = RetryConfig {
            max_attempts: 1,
            base_delay: Duration::ZERO,
            max_delay: Duration::ZERO,
            request_timeout: self.time,
            max_response_bytes: self.max_response_bytes,
        };
        let request = PinnedRequest {
            method: Method::POST,
            url: self.url.as_str(),
            resolved_ips: self.addresses.clone(),
            headers,
            body: Some(Bytes::from(self.payload.to_string())),
            certificate_check: CertificateCheck::of_process(),
            tls_options: TlsOptions::default(),
        };
        let asked_at = Instant::now();
        let answer = if self.is_direct {
            request.send_direct(self.policy, &config).await
        } else {
            request.send(self.policy, &config).await
        };
        answer.map_err(|error| {
            if asked_at.elapsed() >= self.time {
                NoAnswer::Failed(NOT_IN_TIME.to_string())
            } else {
                NoAnswer::of(&error, self.url)
            }
        })
    }

    /// The same, and again as `tries` says while the server cannot take the message for the
    /// moment, as long as the run has the time for one more: `time_left` is what it has. Answers
    /// what came of the last.
    pub(crate) async fn send_in_tries(
        &self,
        tries: Tries,
        time_left: Duration,
    ) -> Result<BoundedResponse, NoAnswer> {
        let began = Instant::now();
        let mut sent = 0;
        loop {
            let answer = self.send().await;
            sent += 1;
            let (failure, asked) = match &answer {
                Ok(answer) => (
                    Failure::of_status(answer.status.as_u16()),
                    asked_wait(&answer.headers),
                ),
                Err(no_answer) => (no_answer.failure(), None),
            };
            let wait = failure.and_then(|failure| tries.next_wait(failure, asked, sent, began));
            let is_in_time = |wait: &Duration| {
                began.elapsed() + *wait + self.time + WORKFLOW_TIME_MARGIN <= time_left
            };
            let Some(wait) = wait.filter(is_in_time) else {
                return answer;
            };
            tokio::time::sleep(wait).outside().await;
        }
    }
}

/// Why no answer came, as Node's `error.code` names it; "" where it has no name.
pub(crate) fn failure_code(error: &PinnedRequestError) -> &str {
    let reason = match error {
        PinnedRequestError::Unanswered { reason, .. } => reason,
        PinnedRequestError::Aborted { .. } => return "ECONNRESET",
        PinnedRequestError::TooLarge { .. }
        | PinnedRequestError::BudgetSpent { .. }
        | PinnedRequestError::TooManyValues { .. } => return ANSWER_TOO_LARGE,
        PinnedRequestError::DecodeFailed { .. } => return "Z_DATA_ERROR",
        PinnedRequestError::Ssrf(_) | PinnedRequestError::NoMemory { .. } => return "",
    };
    match reason {
        Unanswered::Refused(_) => "ECONNREFUSED",
        Unanswered::HungUp | Unanswered::Reset => "ECONNRESET",
        Unanswered::HttpParseError => "HPE_INVALID_CONSTANT",
        Unanswered::Certificate(problem) => problem.code(),
        Unanswered::NameMismatch(_) => NameMismatch::CODE,
        Unanswered::Tls { code, .. } => code.as_deref().unwrap_or("EPROTO"),
        Unanswered::Aggregate(attempts) => attempts
            .first()
            .map_or("", |attempt| code_of_attempt(attempt)),
        Unanswered::Other(words) => code_in_words(words),
        Unanswered::NotSent(_) => "",
    }
}

/// The code of one address's failed connection: `connect EHOSTUNREACH 10.0.0.1:443`, or the
/// client's own words where Node's are not known.
fn code_of_attempt(attempt: &str) -> &str {
    let mut words = attempt.split(' ').skip(1);
    match words.next() {
        Some(code) if code.starts_with('E') && code.bytes().all(|b| b.is_ascii_uppercase()) => code,
        _ => code_in_words(attempt),
    }
}

/// The code for the client's words.
fn code_in_words(words: &str) -> &'static str {
    CODES_BY_WORDS
        .iter()
        .find(|(said, _)| words.contains(said))
        .map_or("", |(_, code)| code)
}

/// Whether `code` is that of a request nothing answered in time.
pub(crate) fn is_not_in_time(code: &str) -> bool {
    matches!(code, NOT_IN_TIME | "ETIMEDOUT")
}

/// A time as a sentence gives it: whole seconds, at least one.
pub(crate) fn seconds(time: Duration) -> u128 {
    ((time.as_millis() + 500) / 1000).max(1)
}

/// [`NoAnswer::words`] of a request that failed with `code`.
fn not_reached(system: &str, code: &str, time: Duration) -> String {
    match code {
        code if is_not_in_time(code) => format!(
            "{system} did not answer within {} seconds, so the message may not have been sent.",
            seconds(time)
        ),
        ANSWER_TOO_LARGE => format!(
            "{system}'s answer was larger than an answer to a webhook can be, so it was not read."
        ),
        "" => format!("Could not reach {system}."),
        code => format!("Could not reach {system} ({code})."),
    }
}

/// Why `system` refused a message sent to `webhook_url`: its own reason, as Node reads one out
/// of an answer (`HTTPErrorResponse.message`), or that it gave none.
pub(crate) fn refused(system: &str, status: u16, body: &[u8], webhook_url: &Url) -> String {
    let read = read_answer(body, &TextRoom::of_megabytes(MAX_REASON_MB));
    let said = read.map_or_else(|_| String::new(), |body| refusal_message(&body));
    // A web page is no reason: it comes from something in between, and says so at length.
    let reason = if said.trim_start().starts_with('<') {
        String::new()
    } else {
        clean_reason(&said, webhook_url)
    };
    if reason.is_empty() {
        return format!("{system} returned HTTP {status} and did not say why. Check the step's webhook URL and the message, then run the workflow again.");
    }
    format!("{system} returned HTTP {status}: {reason}")
}

/// A server's reason as one short line: control and direction characters become spaces, runs of
/// spaces one, and a long one is cut. Nothing of `webhook_url` is left in it: a server may
/// repeat the address it was asked at.
pub(crate) fn clean_reason(reason: &str, webhook_url: &Url) -> String {
    let mut cleaned = String::new();
    let mut length = 0;
    let mut is_after_space = true;
    for character in without_url(reason, webhook_url).chars() {
        if is_blank(character) {
            if !is_after_space {
                cleaned.push(' ');
                length += 1;
                is_after_space = true;
            }
            continue;
        }
        cleaned.push(character);
        length += character.len_utf16();
        is_after_space = false;
        if length > MAX_REASON_LENGTH {
            let kept = js::utf16_prefix(&cleaned, MAX_REASON_LENGTH);
            return format!("{}…", kept.trim_end_matches(js::is_js_whitespace));
        }
    }
    cleaned.trim_end_matches(js::is_js_whitespace).to_string()
}

/// Whether a character would break a line, turn its direction or show as nothing.
fn is_blank(character: char) -> bool {
    matches!(
        character,
        '\0'..=' '
            | '\u{7f}'..='\u{9f}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}'
    )
}

/// `text` with every part of `webhook_url` that could be used to post there taken out.
fn without_url(text: &str, webhook_url: &Url) -> String {
    let path = webhook_url.path();
    let query = webhook_url.query().unwrap_or_default();
    let with_query = format!("{path}?{query}");
    let decoded: Vec<String> = webhook_url
        .query_pairs()
        .map(|(_, value)| value.into_owned())
        .collect();
    // The longest first: a part taken out of the whole would leave the rest of it.
    let secrets = [webhook_url.as_str(), &with_query, path]
        .into_iter()
        .chain(path.split('/'))
        .chain(query.split(['&', '=']))
        .chain(decoded.iter().map(String::as_str))
        .filter(|part| part.len() >= SHORTEST_SECRET);
    let mut kept = text.to_string();
    for secret in secrets {
        if kept.contains(secret) {
            kept = kept.replace(secret, "[webhook URL]");
        }
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const SLACK: &str = "https://hooks.slack.com/services/A-TEAM/A-HOOK/not-a-real-webhook-token";
    const TEAMS: &str = "https://prod-42.westeurope.logic.azure.com/workflows/0123456789abcdef0123456789abcdef/triggers/manual/paths/invoke?api-version=2016-10-01&sig=q3Zx%2BaBcDeFgHiJkLmNoP";

    #[test]
    fn a_tool_that_refused_is_quoted_and_one_that_said_nothing_is_said_to() -> TestResult {
        let nothing_said = |status: u16| {
            format!("Slack returned HTTP {status} and did not say why. Check the step's webhook URL and the message, then run the workflow again.")
        };
        // Slack answers in plain text, Discord and Microsoft Teams in JSON of their own shapes.
        let cases: [(u16, &str, String); 9] = [
            (404, "no_service", "Slack returned HTTP 404: no_service".to_string()),
            (
                404,
                r#"{"message": "Unknown Webhook", "code": 10015}"#,
                "Slack returned HTTP 404: Unknown Webhook".to_string(),
            ),
            (
                401,
                r#"{"error": {"code": "DirectApiAuthorizationRequired", "message": "The request must be authenticated only by Shared Access scheme."}}"#,
                "Slack returned HTTP 401: The request must be authenticated only by Shared Access scheme.".to_string(),
            ),
            (400, "invalid\npayload\u{202e}\t here ", "Slack returned HTTP 400: invalid payload here".to_string()),
            (500, "", nothing_said(500)),
            (500, " \n ", nothing_said(500)),
            (500, r#"{"retry_after": 3}"#, nothing_said(500)),
            (502, "<html><body>nginx INTERNAL-DETAIL</body></html>", nothing_said(502)),
            (502, "\n <!DOCTYPE html><p>INTERNAL-DETAIL</p>", nothing_said(502)),
        ];
        let url = Url::parse(SLACK)?;
        let said: Vec<String> = cases
            .iter()
            .map(|(status, body, _)| refused("Slack", *status, body.as_bytes(), &url))
            .collect();
        let expected: Vec<String> = cases.iter().map(|(_, _, words)| words.clone()).collect();
        assert_eq!(said, expected);

        let long = refused("Discord", 400, "a🚨 ".repeat(400).as_bytes(), &url);
        assert!(long.ends_with('…'), "{long}");
        assert!(
            js::utf16_len(&long)
                <= js::utf16_len("Discord returned HTTP 400: ") + MAX_REASON_LENGTH + 1
        );
        Ok(())
    }

    #[test]
    fn an_answer_that_repeats_the_webhooks_address_gives_none_of_it_away() -> TestResult {
        for (webhook, secrets) in [
            (SLACK, vec!["not-a-real-webhook-token", "A-TEAM/A-HOOK"]),
            (
                TEAMS,
                vec![
                    "q3Zx%2BaBcDeFgHiJkLmNoP",
                    "q3Zx+aBcDeFgHiJkLmNoP",
                    "0123456789abcdef",
                ],
            ),
        ] {
            let url = Url::parse(webhook)?;
            let path = url.path().to_string();
            let query = url.query().unwrap_or_default().to_string();
            let token = path.rsplit('/').next().unwrap_or_default().to_string();
            for said in [
                format!("Cannot POST {path}"),
                format!("Cannot POST {path}?{query}"),
                format!("No route for {webhook}, sorry"),
                format!(
                    "{{\"message\": \"Token {token} is not valid; sig=q3Zx+aBcDeFgHiJkLmNoP\"}}"
                ),
            ] {
                let words = refused("Slack", 404, said.as_bytes(), &url);
                for secret in &secrets {
                    assert!(!words.contains(secret), "{words}");
                }
                assert!(words.starts_with("Slack returned HTTP 404: "), "{words}");
            }
        }
        Ok(())
    }

    #[test]
    fn a_failure_is_named_without_its_words() {
        let other = |words: &str| PinnedRequestError::Unanswered {
            reason: Unanswered::Other(words.to_string()),
        };
        let of_tls = |code: Option<&str>| PinnedRequestError::Unanswered {
            reason: Unanswered::Tls {
                code: code.map(str::to_string),
                words: "the server does not speak TLS on this port".to_string(),
            },
        };
        let asked = "error sending request: client error (Connect): ";
        let cases = [
            (
                other(&format!(
                    "{asked}tcp connect error: Network is unreachable (os error 101)"
                )),
                "ENETUNREACH",
            ),
            (
                other(&format!(
                    "{asked}tcp connect error: No route to host (os error 113)"
                )),
                "EHOSTUNREACH",
            ),
            (
                of_tls(Some("ERR_SSL_WRONG_VERSION_NUMBER")),
                "ERR_SSL_WRONG_VERSION_NUMBER",
            ),
            (of_tls(Some("ECONNRESET")), "ECONNRESET"),
            (of_tls(None), "EPROTO"),
            (other(&format!("{asked}operation timed out")), "ETIMEDOUT"),
            (
                other("error sending request: operation timed out"),
                "ETIMEDOUT",
            ),
            (other(&format!("{asked}something new")), ""),
            (
                PinnedRequestError::Unanswered {
                    reason: Unanswered::NotSent("Invalid TLS servername".to_string()),
                },
                "",
            ),
            (
                PinnedRequestError::Unanswered {
                    reason: Unanswered::Aggregate(vec![
                        "connect EHOSTUNREACH 10.0.0.1:443".to_string(),
                        "connect ECONNREFUSED 10.0.0.2:443".to_string(),
                    ]),
                },
                "EHOSTUNREACH",
            ),
            (
                PinnedRequestError::Unanswered {
                    reason: Unanswered::Aggregate(vec![format!(
                        "connect 10.0.0.1:443 ({asked}No route to host)"
                    )]),
                },
                "EHOSTUNREACH",
            ),
            (
                PinnedRequestError::Unanswered {
                    reason: Unanswered::HungUp,
                },
                "ECONNRESET",
            ),
        ];
        let named: Vec<&str> = cases.iter().map(|(error, _)| failure_code(error)).collect();
        let expected: Vec<&str> = cases.iter().map(|(_, code)| *code).collect();
        assert_eq!(named, expected);

        let time = Duration::from_millis(15_000);
        let said = [
            "ETIMEDOUT",
            NOT_IN_TIME,
            ANSWER_TOO_LARGE,
            "ECONNREFUSED",
            "",
        ]
        .map(|code| not_reached("Discord", code, time));
        assert_eq!(
            said,
            [
                "Discord did not answer within 15 seconds, so the message may not have been sent.",
                "Discord did not answer within 15 seconds, so the message may not have been sent.",
                "Discord's answer was larger than an answer to a webhook can be, so it was not read.",
                "Could not reach Discord (ECONNREFUSED).",
                "Could not reach Discord.",
            ]
        );
    }

    #[test]
    fn a_message_the_outbound_proxy_held_back_says_so() -> TestResult {
        let url = Url::parse(SLACK)?;
        let tunnel = "error sending request: client error (Connect): tunnel error: ";
        let time = Duration::from_secs(15);
        let said = [
            Unanswered::Other(format!("{tunnel}unsuccessful")),
            Unanswered::Other(format!("{tunnel}proxy authorization required")),
            Unanswered::Other(format!(
                "{tunnel}failed to create underlying connection: dns error"
            )),
            Unanswered::NotSent("The outbound proxy cannot be used.".to_string()),
            Unanswered::HungUp,
        ]
        .map(|reason| {
            let error = PinnedRequestError::Unanswered { reason };
            NoAnswer::of(&error, &url).words("Slack", time)
        });
        assert_eq!(
            said,
            [
                "The outbound proxy did not open a connection to hooks.slack.com:443, so the request was not sent. Ask whoever runs this OneUptime server to let the proxy reach that host.",
                "The outbound proxy answered 407 Proxy Authentication Required: it did not take OneUptime's user name and password, so the request to hooks.slack.com:443 was not sent. Ask whoever runs this OneUptime server to check the user name and password in HTTPS_PROXY, HTTP_PROXY or ALL_PROXY.",
                "The outbound proxy could not be reached, so the request to hooks.slack.com:443 was not sent. Ask whoever runs this OneUptime server to check the proxy set in HTTPS_PROXY, HTTP_PROXY or ALL_PROXY.",
                "The outbound proxy cannot be used.",
                "Could not reach Slack (ECONNRESET).",
            ]
        );
        Ok(())
    }
}
