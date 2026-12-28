//! `mattermost-send-message-to-channel`: posts a message to a Mattermost incoming webhook, as
//! Node's `Mattermost/SendMessageToChannel.ts` and `MattermostWebhook.ts` do.
//!
//! Mattermost is usually self-hosted, so its webhook URL cannot be held to one vendor's host as
//! Slack's and Discord's are. What is held instead: the URL has to be an incoming webhook's,
//! so the step cannot send a request anywhere at all; its host goes through the checks of the
//! API steps, and the request goes only to the addresses they approved, or through the outbound
//! proxy; no redirect is followed.
//!
//! The URL is a secret: whoever has it can post to the channel. No message here quotes it or
//! any part of it. An answer is told as Mattermost's own reason when it is Mattermost's JSON,
//! and otherwise by its status alone.

use std::time::{Duration, Instant};

use http::StatusCode;
use ou_http_kit::{classify_ip, AddressTier, SsrfPolicy};
use ou_markdown::{fit_text_to_length, TRUNCATED_TEXT_NOTE};
use ou_notifications::tries::{answered_within, asked_wait, Failure, NotDone, Tries};
use ou_runtime::job_places::WaitsOutside;
use ou_sandbox::DnsLookup;
use serde_json::{json, Map, Value};
use url::Url;

use crate::chat_webhook::{
    clean_reason, is_not_in_time, seconds, NoAnswer, WebhookPost, ANSWER_TOO_LARGE,
    WORKFLOW_TIME_MARGIN,
};
use crate::components::{ComponentRunContext, ComponentRunOutcome};
use crate::js;
use crate::live_integration::MATTERMOST_MAX_MESSAGE_CHARS;
use crate::types::WorkflowError;
use crate::webhook_target::WebhookTarget;

/// What the URL is called wherever the step talks about it.
const URL_LABEL: &str = "Mattermost Incoming Webhook URL";
/// The longest URL a webhook's, or a picture's, can sensibly be.
const MAX_URL_LENGTH: usize = 2048;
/// What sits between the server's address and the webhook's ID.
const HOOKS_PATH_SEGMENT: &str = "/hooks/";
/// A webhook's ID: 26 lowercase letters and digits, as Mattermost makes them.
const WEBHOOK_ID_LENGTH: usize = 26;
/// Mattermost's own limit on the name of a channel or a user.
const MAX_NAME_LENGTH: usize = 64;
/// How much of an answer is read: Mattermost answers "ok", or a short JSON error.
const MAX_RESPONSE_BYTES: usize = 64 * 1024;

/// How long the step may take to post the message once, looking up the server included.
const MAX_STEP_TIME: Duration = Duration::from_secs(30);
/// With less than this for it, the message is not posted.
const MIN_STEP_TIME: Duration = Duration::from_secs(2);
/// What is kept of that time for the request, once the server is looked up.
const MIN_REQUEST_TIME: Duration = Duration::from_secs(1);
/// What the step says when it has less than [`MIN_STEP_TIME`].
const NOT_ENOUGH_TIME: &str =
    "Not enough of the workflow's run time is left to send a message to Mattermost.";

/// The codes Node gives a certificate that was not trusted.
const UNTRUSTED_CERTIFICATE_CODES: [&str; 9] = [
    "DEPTH_ZERO_SELF_SIGNED_CERT",
    "SELF_SIGNED_CERT_IN_CHAIN",
    "UNABLE_TO_VERIFY_LEAF_SIGNATURE",
    "UNABLE_TO_GET_ISSUER_CERT",
    "UNABLE_TO_GET_ISSUER_CERT_LOCALLY",
    "CERT_UNTRUSTED",
    "CERT_SIGNATURE_FAILURE",
    "CERT_REVOKED",
    "CERT_REJECTED",
];

/// What a step posts with.
pub(crate) struct MattermostSender<'a> {
    /// The addresses the instance's administrator lets a webhook reach.
    pub(crate) policy: &'a SsrfPolicy,
    /// What the server's name is looked up with.
    pub(crate) dns_lookup: &'a dyn DnsLookup,
    /// What OneUptime says it is.
    pub(crate) user_agent: &'a str,
    /// How a message is sent again while the server is away.
    pub(crate) tries: Tries,
}

/// The step's settings, read and checked.
struct Settings {
    webhook_url: Url,
    /// The body of the request: the text cut to fit one post, and of the other settings those
    /// that were given, under Mattermost's names.
    message: Value,
    /// The channel, or `@` and a user, to post to instead of the webhook's own.
    channel: Option<String>,
    is_text_cut: bool,
}

/// Runs the step. A setting that can never work is a mistake in the workflow and stops the run,
/// before anything is sent; what the network or Mattermost does with a message that could have
/// worked takes the Error output.
pub(crate) async fn run_mattermost_send_message(
    args: &Map<String, Value>,
    sender: &MattermostSender<'_>,
    ctx: &mut ComponentRunContext<'_>,
) -> Result<ComponentRunOutcome, WorkflowError> {
    let settings = read_settings(args).map_err(WorkflowError::BadData)?;
    if settings.is_text_cut {
        ctx.logs.push(format!(
            "Message Text is longer than a Mattermost post can be (16,383 characters), so it was cut to fit and ends with \"{TRUNCATED_TEXT_NOTE}\"."
        ));
    }
    let run_has = Duration::from_millis(ctx.remaining_workflow_ms);
    match sender.send(&settings, run_has).await {
        Ok(()) => {
            ctx.logs.push(match &settings.channel {
                Some(channel) => format!("Mattermost took the message for {channel}."),
                None => "Mattermost took the message.".to_string(),
            });
            Ok(ComponentRunOutcome::ok("success", json!({})))
        }
        Err(error) => {
            ctx.logs.push(error.clone());
            Ok(ComponentRunOutcome::ok("error", json!({ "error": error })))
        }
    }
}

/// How long the step may take to post the message once: always inside what the run has left of its
/// own time.
fn time_to_post(run_has: Duration) -> Duration {
    run_has
        .saturating_sub(WORKFLOW_TIME_MARGIN)
        .min(MAX_STEP_TIME)
}

/// [`time_to_post`] as the step begins: `None` when that is not enough to start.
fn step_time(run_has: Duration) -> Option<Duration> {
    Some(time_to_post(run_has)).filter(|time| *time >= MIN_STEP_TIME)
}

/// Every setting, or what to change about the first that cannot work.
fn read_settings(args: &Map<String, Value>) -> Result<Settings, String> {
    let setting = |id: &str| js::to_text(args.get(id));

    // A URL pasted or stored with a line break after it is still the URL.
    let webhook_url = read_webhook_url(js::js_trim(&setting("webhook-url")))?;

    let text = setting("text");
    if text.is_empty() {
        return Err("Mattermost message not found.".to_string());
    }
    if js::js_trim(&text).is_empty() {
        return Err("Message Text has nothing to send: it is blank.".to_string());
    }
    // Mattermost would split a longer message into as many posts as it takes.
    let fitted = fit_text_to_length(&text, MATTERMOST_MAX_MESSAGE_CHARS, TRUNCATED_TEXT_NOTE);
    let is_text_cut = fitted != text;

    let mut message = Map::new();
    message.insert("text".to_string(), Value::String(fitted));
    let channel = Some(setting("channel"))
        .filter(|channel| !js::js_trim(channel).is_empty())
        .map(|channel| read_channel(&channel))
        .transpose()?;
    if let Some(channel) = &channel {
        message.insert("channel".to_string(), Value::String(channel.clone()));
    }
    let username = read_username(&setting("username"))?;
    if !username.is_empty() {
        message.insert("username".to_string(), Value::String(username));
    }
    let icon_url = setting("icon-url");
    if !js::js_trim(&icon_url).is_empty() {
        message.insert(
            "icon_url".to_string(),
            Value::String(read_icon_url(&icon_url)?),
        );
    }
    Ok(Settings {
        webhook_url,
        message: Value::Object(message),
        channel,
        is_text_cut,
    })
}

/// An incoming webhook's URL, or what is wrong with it and what to paste instead, in words that
/// quote nothing of it.
fn read_webhook_url(value: &str) -> Result<Url, String> {
    let problem = |words: &str| Err(format!("{URL_LABEL} {words}"));
    if value.is_empty() {
        return problem("not found. Paste the URL Mattermost shows for the webhook under Integrations, Incoming Webhooks.");
    }
    if js::utf16_len(value) > MAX_URL_LENGTH {
        return problem("is too long to be a webhook's URL.");
    }
    if value
        .chars()
        .any(|c| matches!(c, '\0'..=' ' | '\u{7f}' | '\\'))
    {
        return problem("holds a space, a line break or a backslash, which a webhook's URL never does. Paste it again, exactly as Mattermost shows it.");
    }
    let Ok(url) = Url::parse(value) else {
        return problem("is not a URL. It looks like https://mattermost.example.com/hooks/ and then the webhook's ID.");
    };
    // Read as typed, not only as the URL parser reads it: the parser takes "HTTPS:/host" for
    // "https://host", which nobody pastes.
    let after_scheme = value
        .strip_prefix("https://")
        .or_else(|| value.strip_prefix("http://"));
    let Some(after_scheme) = after_scheme else {
        return problem("must start with https:// (or http:// for a server without TLS).");
    };
    if value.contains('@') {
        return problem("must not hold a user name or a password.");
    }
    // The parser skips a third slash and takes the next part of the path for the server:
    // "https:///hooks/..." would go to a server called "hooks".
    if after_scheme.starts_with('/') {
        return problem("has no server in it.");
    }
    if value.contains(['?', '#']) {
        return problem("ends with the webhook's ID: nothing goes after it, no ? and no #.");
    }
    // The webhook's path ends the URL as typed, too: "/hooks/x/../<id>" is read as
    // "/hooks/<id>", but it is not a URL Mattermost shows anyone.
    let is_webhooks = webhook_path(url.path()).is_some_and(|path| value.ends_with(path));
    if !is_webhooks {
        return problem(&format!("is not an incoming webhook's URL. It is the server's address, then /hooks/ and the webhook's ID of {WEBHOOK_ID_LENGTH} lowercase letters and digits, as Mattermost shows it under Integrations, Incoming Webhooks."));
    }
    Ok(url)
}

/// The `/hooks/<id>` a webhook's path ends with, after whatever path Mattermost is served under.
fn webhook_path(path: &str) -> Option<&str> {
    let tail = &path[path.rfind(HOOKS_PATH_SEGMENT)?..];
    let id = tail.strip_prefix(HOOKS_PATH_SEGMENT)?;
    let is_id = id.len() == WEBHOOK_ID_LENGTH
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
    is_id.then_some(tail)
}

/// The channel to post in, as Mattermost takes it: a channel's name, or `@` and a user name.
/// People copy a channel as Mattermost writes it in a message (`~town-square`) or as Slack does
/// (`#town-square`), so either mark is taken off, and Mattermost's names are lowercase.
fn read_channel(value: &str) -> Result<String, String> {
    let lowercase = js::js_trim(value).to_lowercase();
    let channel = lowercase.strip_prefix(['~', '#']).unwrap_or(&lowercase);
    let direct = channel.strip_prefix('@');
    let name = direct.unwrap_or(channel);
    if name.is_empty() {
        return Err("Channel needs a channel's name, such as town-square, or @ and a username for a direct message.".to_string());
    }
    if js::utf16_len(name) > MAX_NAME_LENGTH {
        return Err(format!(
            "Channel is longer than a Mattermost channel's name can be ({MAX_NAME_LENGTH} characters)."
        ));
    }
    let is_name = name
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_' | b'.'));
    if !is_name {
        return Err(if direct.is_some() {
            "Channel takes @ and a username for a direct message, such as @jane.doe: lowercase letters, digits, '.', '-' and '_'."
        } else {
            "Channel takes the channel's name as its URL shows it, such as town-square, not the name it is shown under: lowercase letters, digits, '-' and '_'."
        }
        .to_string());
    }
    Ok(channel.to_string())
}

/// The name to post under; "" for none.
fn read_username(value: &str) -> Result<String, String> {
    let username = js::js_trim(value);
    if js::utf16_len(username) > MAX_NAME_LENGTH {
        return Err(format!(
            "Username can be at most {MAX_NAME_LENGTH} characters, as a Mattermost username can."
        ));
    }
    if username
        .chars()
        .any(|c| matches!(c, '\0'..='\u{1f}' | '\u{7f}'))
    {
        return Err("Username must be one line, without line breaks or tabs.".to_string());
    }
    Ok(username.to_string())
}

/// The picture to post with. Mattermost's own apps load it, not OneUptime, so where it points
/// is not checked further.
fn read_icon_url(value: &str) -> Result<String, String> {
    let icon_url = js::js_trim(value);
    let is_address = js::utf16_len(icon_url) <= MAX_URL_LENGTH
        && Url::parse(icon_url).is_ok_and(|url| matches!(url.scheme(), "https" | "http"));
    if !is_address {
        return Err("Icon URL must be the https:// address of a picture, such as https://example.com/oneuptime.png.".to_string());
    }
    Ok(icon_url.to_string())
}

impl MattermostSender<'_> {
    /// Posts the message, again while the server is away and the run has the time for it, or says
    /// why Mattermost does not have it. `run_has` is all the time the run has left.
    async fn send(&self, settings: &Settings, run_has: Duration) -> Result<(), String> {
        if step_time(run_has).is_none() {
            return Err(NOT_ENOUGH_TIME.to_string());
        }
        let began = Instant::now();
        let post = || {
            let left = run_has.saturating_sub(began.elapsed());
            self.send_once(settings, time_to_post(left))
        };
        // Each request ends before the run does.
        let sent = answered_within(run_has, self.tries.run(post)).await;
        let sent = sent.unwrap_or_else(|| Err(NotDone::for_good(NOT_ENOUGH_TIME.to_string())));
        sent.map_err(|not_done| not_done.error)
    }

    /// Posts the message once, within `time`.
    async fn send_once(&self, settings: &Settings, time: Duration) -> Result<(), NotDone<String>> {
        let started = Instant::now();
        let target = WebhookTarget {
            label: URL_LABEL,
            policy: self.policy,
            dns_lookup: self.dns_lookup,
        };
        let looked_up = tokio::time::timeout(
            time.saturating_sub(MIN_REQUEST_TIME),
            target.addresses_of(&settings.webhook_url),
        )
        .await;
        let Ok(addresses) = looked_up else {
            return Err(NotDone::for_good("Looking up the Mattermost server took all the time the step had, so the message was not sent.".to_string()));
        };
        let addresses = addresses.map_err(|refused| NotDone::from(refused).map(String::from))?;
        // A proxy that leads to the internet does not reach a server on a private network.
        let is_direct = addresses
            .iter()
            .any(|address| classify_ip(*address) != AddressTier::Public);
        let time_left = time.saturating_sub(started.elapsed());
        let post = WebhookPost {
            url: &settings.webhook_url,
            addresses,
            policy: self.policy,
            user_agent: self.user_agent,
            payload: &settings.message,
            time: time_left,
            max_response_bytes: MAX_RESPONSE_BYTES,
            is_direct,
        };
        let answer = post.send().outside().await.map_err(|none| {
            let failure = none.failure();
            let words = match none {
                NoAnswer::NotSent(words) => words,
                NoAnswer::Failed(code) => describe_failure(&code, time_left),
            };
            NotDone::after(failure, words)
        })?;
        if answer.status.is_success() {
            return Ok(());
        }
        let said = String::from_utf8_lossy(&answer.body);
        Err(NotDone {
            error: describe_answer(answer.status, &said, settings),
            failure: Failure::of_status(answer.status.as_u16()),
            asked_wait: asked_wait(&answer.headers),
        })
    }
}

/// Why an answer that is not a 2xx means the message was not posted: a redirect, Mattermost's
/// own reason (with what to do about it, where that is known), or the status of an answer that
/// did not come from Mattermost.
fn describe_answer(status: StatusCode, body: &str, settings: &Settings) -> String {
    let answered = match status.canonical_reason() {
        Some(name) => format!("HTTP {} {name}", status.as_u16()),
        None => format!("HTTP {}", status.as_u16()),
    };
    if status.is_redirection() {
        return format!("Mattermost did not take the message: the server answered with a redirect ({answered}), which the step does not follow. Use the webhook's URL exactly as Mattermost shows it, with https:// if the server uses it.");
    }
    if let Some((id, message)) = read_app_error(body) {
        let reason = clean_reason(&message, &settings.webhook_url);
        // A reason with nothing left to show once it is cleaned is no reason.
        if !reason.is_empty() {
            let verb = if status.is_server_error() {
                "could not take the message"
            } else {
                "refused the message"
            };
            let end = if reason.ends_with(['.', '!', '?', '…']) {
                ""
            } else {
                "."
            };
            let hint = refusal_hint(&id, settings.channel.is_some())
                .map(|hint| format!(" {hint}"))
                .unwrap_or_default();
            return format!("Mattermost {verb} ({answered}): {reason}{end}{hint}");
        }
    }
    if status == StatusCode::NOT_FOUND {
        return format!("Mattermost did not take the message: the server answered {answered}, and not as Mattermost answers. Check that {URL_LABEL} is the webhook's URL, as Mattermost shows it.");
    }
    format!("Mattermost did not take the message: the server answered {answered}.")
}

/// The id ("" for none) and the message of an answer that is a Mattermost error.
fn read_app_error(body: &str) -> Option<(String, String)> {
    let answer: Value = serde_json::from_str(js::js_trim(body)).ok()?;
    let answer = answer.as_object()?;
    let message = answer.get("message").and_then(Value::as_str)?;
    if js::js_trim(message).is_empty() {
        return None;
    }
    let id = answer.get("id").and_then(Value::as_str).unwrap_or_default();
    Some((id.to_string(), message.to_string()))
}

/// What to do about the refusals people meet most, by the id Mattermost gives each. The message
/// it sends with them is in the server's language; these say how to fix it.
fn refusal_hint(id: &str, has_channel: bool) -> Option<&'static str> {
    match id {
        "web.incoming_webhook.invalid.app_error" => {
            Some("The webhook may have been deleted: add a new one, and use its URL.")
        }
        "web.incoming_webhook.disabled.app_error" => Some("A Mattermost system admin turns incoming webhooks on in the System Console, under Integrations."),
        "web.incoming_webhook.channel_locked.app_error" => Some("This webhook is locked to its own channel: leave Channel empty, or use a webhook that is not locked."),
        // Where Channel was left empty it is the webhook's own channel that is gone.
        "web.incoming_webhook.channel.app_error" if has_channel => Some("Channel takes the channel's name as its URL shows it, such as town-square, not the name it is shown under."),
        _ => None,
    }
}

/// Why no answer came back at all, by Node's code for it.
fn describe_failure(code: &str, time: Duration) -> String {
    match code {
        code if is_not_in_time(code) => format!(
            "Mattermost did not answer within {} seconds, so the message may not have been posted.",
            seconds(time)
        ),
        ANSWER_TOO_LARGE => "Mattermost's answer was larger than an answer to a webhook can be, so it was not read.".to_string(),
        "ECONNREFUSED" => format!(
            "The Mattermost server refused the connection. Check the server and port in {URL_LABEL}."
        ),
        "ECONNRESET" => "The connection to the Mattermost server closed before it answered, so the message may not have been posted.".to_string(),
        "EHOSTUNREACH" | "ENETUNREACH" | "EADDRNOTAVAIL" | "ENOTFOUND" | "EAI_AGAIN" => {
            format!("The Mattermost server could not be reached from OneUptime ({code}).")
        }
        "ERR_TLS_CERT_ALTNAME_INVALID" => format!(
            "The Mattermost server's TLS certificate is not for the server named in {URL_LABEL}."
        ),
        "CERT_HAS_EXPIRED" | "CERT_NOT_YET_VALID" => {
            format!("The Mattermost server's TLS certificate is not valid now ({code}).")
        }
        code if UNTRUSTED_CERTIFICATE_CODES.contains(&code) => format!("The Mattermost server's TLS certificate is not trusted ({code}). A self-hosted install can trust its own certificate authority: TRUSTED_CA_CERTIFICATES_FILE on Docker Compose, ssl.trustedCaBundle on Kubernetes."),
        "EPROTO" | "ERR_SSL_WRONG_VERSION_NUMBER" => format!("Could not make a TLS connection to the Mattermost server. If it does not use TLS, {URL_LABEL} starts with http://."),
        "" => "Could not reach the Mattermost server.".to_string(),
        code => format!("Could not reach the Mattermost server ({code})."),
    }
}

#[cfg(test)]
mod tests;
