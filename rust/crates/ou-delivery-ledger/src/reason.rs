//! Why a notification failed, as one code of a bounded set (#12948, the Node
//! release's `NotificationDeliveryReason`).
//!
//! OneUptime Health > Delivery counts the messages every project sent by why
//! each one failed: Twilio's error code, the mail server's SMTP reply code,
//! the HTTP status a provider answered, Slack's, Expo's, Meta's or Telegram's
//! error, a network error's own code. Each is kept as `"<source>:<code>"` -
//! "twilio:20003", "smtp:535", "http:401" - so it is held to a bounded set
//! here: a source this file names, and a code as that source writes one.
//! Never a provider's words, which name the numbers and the addresses they
//! refused: no "@", no space, and never eight digits in a row, which may be a
//! phone number.
//!
//! What a code means, and the provider's page that explains it, are said here
//! too ([`describe`]): the Delivery page's words, keys of the Admin
//! Dashboard's locales, word for word as the page has them. A code with no
//! words of OneUptime's is shown with its provider's page alone.

use crate::reason_label;

/// Who a code is from (`NotificationDeliveryReasonSource`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReasonSource {
    Twilio,
    /// Meta's WhatsApp Cloud API.
    Meta,
    /// Telegram's Bot API, by the HTTP status it answered.
    Telegram,
    /// Expo's push service: a ticket's or a receipt's error.
    Expo,
    /// A mail server's reply code.
    Smtp,
    /// The HTTP status any other provider answered.
    Http,
    Slack,
    /// The network's own code: the provider was never reached.
    Network,
}

const SOURCES: [(ReasonSource, &str); 8] = [
    (ReasonSource::Twilio, "twilio"),
    (ReasonSource::Meta, "meta"),
    (ReasonSource::Telegram, "telegram"),
    (ReasonSource::Expo, "expo"),
    (ReasonSource::Smtp, "smtp"),
    (ReasonSource::Http, "http"),
    (ReasonSource::Slack, "slack"),
    (ReasonSource::Network, "net"),
];

impl ReasonSource {
    /// As a kept code starts: "twilio", "net".
    pub fn as_str(self) -> &'static str {
        SOURCES
            .iter()
            .find(|(source, _)| *source == self)
            .map_or("", |(_, text)| *text)
    }

    fn parse(text: &str) -> Option<Self> {
        SOURCES
            .iter()
            .find(|(_, known)| *known == text)
            .map(|(source, _)| *source)
    }
}

/// What the Delivery page says of one code (`NotificationDeliveryReasonInfo`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReasonInfo {
    /// As it is kept: "twilio:20003".
    pub code: String,
    /// A name and a code, drawn as written in every language: "Twilio 20003".
    pub label: String,
    /// What it means, in one line: a key of the Admin Dashboard's locales.
    pub meaning: Option<&'static str>,
    /// The provider's page that explains it.
    pub url: Option<String>,
}

/// The longest code kept, after its source (`MAX_CODE_LENGTH`).
const MAX_CODE_LENGTH: usize = 48;

/// What Twilio's error codes mean (`TWILIO_ERROR_CODE_MEANINGS`), each
/// taken from Twilio's page for its code: keys of the Dashboard's locales.
pub const TWILIO_ERROR_CODE_MEANINGS: [(&str, &str); 18] = [
    ("20003", "Twilio did not accept the account's credentials."),
    ("21211", "The number is not a valid phone number."),
    (
        "21408",
        "The Twilio account is not allowed to send SMS to this country.",
    ),
    (
        "21606",
        "The sending number cannot send SMS for this Twilio account.",
    ),
    (
        "21608",
        "A trial Twilio account can send only to numbers verified in it.",
    ),
    (
        "21610",
        "The recipient replied STOP, so Twilio no longer sends them SMS from this number.",
    ),
    ("21612", "The sending number cannot reach this number."),
    (
        "21614",
        "The number is not a mobile number, for example a landline.",
    ),
    (
        "30001",
        "Too many SMS were sent at once, and Twilio's queue overflowed.",
    ),
    (
        "30002",
        "The Twilio account was suspended before the SMS went out.",
    ),
    ("30003", "The phone is off or out of reach."),
    ("30004", "The number is blocked from receiving the SMS."),
    ("30005", "The number is unknown and may no longer exist."),
    (
        "30006",
        "The number cannot receive SMS, for example a landline.",
    ),
    ("30007", "Twilio or the carrier filtered the SMS as spam."),
    (
        "30008",
        "The carrier could not deliver the SMS and did not say why.",
    ),
    ("30032", "The toll-free sending number is not verified yet."),
    (
        "30034",
        "The sending number is not registered for A2P 10DLC, which US carriers require.",
    ),
];

/// Twilio's page of one of its codes (`TWILIO_ERROR_PAGE`).
const TWILIO_ERROR_PAGE: &str = "https://www.twilio.com/docs/api/errors/";

/// What Meta's codes mean, in OneUptime's words (`WHATSAPP_CODE_MEANINGS`):
/// keys of the Admin Dashboard's locales.
pub const WHATSAPP_CODE_MEANINGS: [(&str, &str); 8] = [
    ("190", "Meta did not accept the WhatsApp access token."),
    (
        "368",
        "Meta has blocked the WhatsApp Business account for a while for going against its policies.",
    ),
    (
        "131026",
        "Meta could not deliver the message to this number, for example because it does not use WhatsApp.",
    ),
    ("131031", "Meta has locked the WhatsApp Business account."),
    (
        "131042",
        "Meta refused the message because of a payment problem with the WhatsApp Business account.",
    ),
    (
        "131047",
        "More than 24 hours have passed since this person last wrote, so only a template message reaches them.",
    ),
    ("130429", "Meta asked the account to send fewer messages."),
    (
        "131056",
        "Meta asked the account to send this number fewer messages.",
    ),
];

/// A mail server's reply codes, in OneUptime's words (`SMTP_MEANINGS`): what
/// the server said, never why it might have.
const SMTP_MEANINGS: [(&str, &str); 12] = [
    (
        "421",
        "The mail server is not taking mail right now and asked to be tried later.",
    ),
    (
        "450",
        "The mail server could not deliver to the mailbox for now, for example while it greylists the sender.",
    ),
    (
        "451",
        "The mail server failed while it took the email and asked to be tried later.",
    ),
    (
        "452",
        "The mail server has too little room, or was handed too many recipients, to take the email now.",
    ),
    (
        "454",
        "The mail server could not start TLS or check the sign-in for now.",
    ),
    (
        "530",
        "The mail server takes mail only after a sign-in, or only over TLS.",
    ),
    (
        "534",
        "The mail server refused the way OneUptime signs in: it asks for a stronger one, such as an app password or OAuth.",
    ),
    (
        "535",
        "The mail server did not accept the username or the password.",
    ),
    (
        "550",
        "The mail server refused the email: the mailbox does not exist, or the sender may not send from that address.",
    ),
    (
        "552",
        "The mail server refused the email for its size, or because the mailbox is full.",
    ),
    (
        "553",
        "The mail server refused an address of the email, most often the sender's.",
    ),
    (
        "554",
        "The mail server refused the email, most often as spam or for the sending server's reputation.",
    ),
];

/// The HTTP statuses a provider answers most, in OneUptime's words (`HTTP_MEANINGS`).
const HTTP_MEANINGS: [(&str, &str); 11] = [
    ("400", "The provider could not read what OneUptime sent."),
    (
        "401",
        "The provider did not accept the credentials: an API key, a token or a password.",
    ),
    (
        "403",
        "The provider refused it: the credentials may not do this, or the account is restricted.",
    ),
    (
        "404",
        "The address the message was sent to does not exist at the provider.",
    ),
    ("408", "The provider took too long to read the request."),
    ("413", "The message was too large for the provider."),
    (
        "429",
        "The provider asked OneUptime to send fewer messages.",
    ),
    ("500", "The provider failed on its side."),
    ("502", "A gateway on the way to the provider failed."),
    ("503", "The provider is not available right now."),
    (
        "504",
        "A gateway on the way to the provider got no answer in time.",
    ),
];

/// The network's codes: the provider was never reached (`NETWORK_MEANINGS`).
const NETWORK_MEANINGS: [(&str, &str); 10] = [
    (
        "ECONNREFUSED",
        "Nothing answered at the provider's host and port: check the host, the port and any firewall between them.",
    ),
    (
        "ECONNRESET",
        "The connection to the provider was closed halfway.",
    ),
    ("ETIMEDOUT", "The provider did not answer in time."),
    ("ENOTFOUND", "The provider's host name is not in DNS."),
    (
        "EAI_AGAIN",
        "DNS did not answer for the provider's host name in time.",
    ),
    (
        "CERT_HAS_EXPIRED",
        "The provider's TLS certificate has expired.",
    ),
    (
        "DEPTH_ZERO_SELF_SIGNED_CERT",
        "The provider's TLS certificate is self-signed, so it is not trusted.",
    ),
    (
        "SELF_SIGNED_CERT_IN_CHAIN",
        "The provider's TLS certificate is self-signed, so it is not trusted.",
    ),
    (
        "UNABLE_TO_VERIFY_LEAF_SIGNATURE",
        "The provider's TLS certificate could not be verified.",
    ),
    (
        "ERR_TLS_CERT_ALTNAME_INVALID",
        "The provider's TLS certificate is for another host name.",
    ),
];

/// Slack's words for a project's connection that no longer works.
const SLACK_NOT_CONNECTED_MEANING: &str =
    "The project's connection to Slack no longer works, so it has to be connected again.";

/// Slack's errors a message is refused with most (`SLACK_MEANINGS`).
const SLACK_MEANINGS: [(&str, &str); 11] = [
    (
        "channel_not_found",
        "The Slack channel was not found, or OneUptime's bot cannot see it.",
    ),
    (
        "not_in_channel",
        "OneUptime's bot is not in the Slack channel.",
    ),
    ("is_archived", "The Slack channel is archived."),
    ("invalid_auth", SLACK_NOT_CONNECTED_MEANING),
    ("not_authed", SLACK_NOT_CONNECTED_MEANING),
    ("token_revoked", SLACK_NOT_CONNECTED_MEANING),
    ("token_expired", SLACK_NOT_CONNECTED_MEANING),
    ("account_inactive", SLACK_NOT_CONNECTED_MEANING),
    (
        "missing_scope",
        "OneUptime's Slack app is missing a permission this message needs.",
    ),
    ("ratelimited", "Slack asked OneUptime to slow down."),
    ("user_not_found", "The person was not found in Slack."),
];

/// Expo's errors for a push it could not send, or that never arrived (`EXPO_MEANINGS`).
const EXPO_MEANINGS: [(&str, &str); 5] = [
    (
        "DeviceNotRegistered",
        "The app is gone from the phone, or signed out, so the push cannot reach it.",
    ),
    ("MessageTooBig", "The push was too large."),
    (
        "MessageRateExceeded",
        "Too many pushes went to the phone at once.",
    ),
    (
        "InvalidCredentials",
        "Apple or Google did not accept the app's push credentials.",
    ),
    (
        "MismatchSenderId",
        "The push credentials belong to another app.",
    ),
];

/// What Telegram's Bot API answered, by its HTTP status (`TELEGRAM_MEANINGS`).
const TELEGRAM_MEANINGS: [(&str, &str); 4] = [
    (
        "400",
        "Telegram could not send to the chat, for example because it was not found.",
    ),
    ("401", "Telegram did not accept the bot token."),
    (
        "403",
        "The person blocked the bot, or never started a chat with it.",
    ),
    ("429", "Telegram asked the bot to send fewer messages."),
];

const SMTP_GUIDE_URL: &str = "/docs/emails/smtp#troubleshooting";
const META_ERRORS_URL: &str =
    "https://developers.facebook.com/docs/whatsapp/cloud-api/support/error-codes";
const TELEGRAM_ERRORS_URL: &str = "https://core.telegram.org/bots/api#making-requests";
const EXPO_ERRORS_URL: &str =
    "https://docs.expo.dev/push-notifications/sending-notifications/#individual-errors";
const SLACK_ERRORS_URL: &str = "https://api.slack.com/methods/chat.postMessage#errors";
const HTTP_STATUS_URL: &str = "https://developer.mozilla.org/docs/Web/HTTP/Status/";
const NETWORK_ERRORS_URL: &str = "https://nodejs.org/api/errors.html#common-system-errors";

fn meaning_in(table: &[(&str, &'static str)], code: &str) -> Option<&'static str> {
    table
        .iter()
        .find(|(known, _)| *known == code)
        .map(|(_, meaning)| *meaning)
}

/// Whether an SMS log's error code is Twilio's: five or six digits, the first
/// not a zero (`isTwilioErrorCode`, `/^[1-9]\d{4,5}$/`).
pub fn is_twilio_error_code(code: &str) -> bool {
    let code = code.trim();
    (5..=6).contains(&code.len())
        && code.bytes().all(|b| b.is_ascii_digit())
        && !code.starts_with('0')
}

/// What Twilio's error `code` means, when it is one listed (`getTwilioErrorCodeMeaning`).
pub fn twilio_error_code_meaning(code: &str) -> Option<&'static str> {
    if !is_twilio_error_code(code) {
        return None;
    }
    meaning_in(&TWILIO_ERROR_CODE_MEANINGS, code.trim())
}

/// What Meta's code means in OneUptime's words (`WhatsAppSendFailure.getMeaning`).
pub fn whatsapp_code_meaning(code: &str) -> Option<&'static str> {
    meaning_in(&WHATSAPP_CODE_MEANINGS, code.trim())
}

/// Whether `text` holds three digits, the first from `first` to '5'.
fn is_three_digit_status(text: &str, first: u8) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 3
        && (first..=b'5').contains(&bytes[0])
        && bytes[1].is_ascii_digit()
        && bytes[2].is_ascii_digit()
}

/// Whether `text` is a code `source` writes (`isCodeOf`).
fn is_code_of(source: ReasonSource, text: &str) -> bool {
    match source {
        ReasonSource::Twilio => is_twilio_error_code(text),
        // Meta's code as a webhook carries it: digits only (`readWhatsAppCode`).
        ReasonSource::Meta => {
            (1..=7).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit())
        }
        ReasonSource::Telegram | ReasonSource::Http => is_three_digit_status(text, b'1'),
        ReasonSource::Smtp => is_three_digit_status(text, b'2'),
        // "DeviceNotRegistered", as Expo writes its errors.
        ReasonSource::Expo => text.bytes().all(|b| b.is_ascii_alphabetic()),
        // "channel_not_found", as Slack writes its errors.
        ReasonSource::Slack => text
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'),
        // "ECONNREFUSED", "CERT_HAS_EXPIRED", "ERR_TLS_CERT_ALTNAME_INVALID".
        ReasonSource::Network => {
            text.len() >= 2
                && text.as_bytes()[0].is_ascii_uppercase()
                && text
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
        }
    }
}

/// Whether `text` holds a run of eight digits or more, which may be a phone number.
fn has_long_digit_run(text: &str) -> bool {
    let mut run = 0;
    for b in text.bytes() {
        run = if b.is_ascii_digit() { run + 1 } else { 0 };
        if run >= 8 {
            return true;
        }
    }
    false
}

/// A code as it is kept - `"<source>:<code>"` - or `None` for a code that is
/// not one this source writes, or that may hold a person's details (`of`).
pub fn of(source: ReasonSource, code: &str) -> Option<String> {
    let text = code.trim();
    if text.is_empty()
        || text.len() > MAX_CODE_LENGTH
        || !text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
        || has_long_digit_run(text)
        || !is_code_of(source, text)
    {
        return None;
    }
    Some(format!("{}:{text}", source.as_str()))
}

/// [`of`] a code given as a number, as a provider's API answers it: a whole
/// number, never one below zero.
pub fn of_number(source: ReasonSource, code: i64) -> Option<String> {
    (code >= 0).then(|| of(source, &code.to_string())).flatten()
}

/// The HTTP status a provider answered, as a reason: "http:401". Telegram's
/// is kept by its own source ([`ReasonSource::Telegram`]).
pub fn of_http_status(status: u16) -> Option<String> {
    of(ReasonSource::Http, &status.to_string())
}

/// A kept code's source and code, or `None` for what is not one (`parse`).
pub fn parse(reason: &str) -> Option<(ReasonSource, String)> {
    let text = reason.trim();
    let (source, code) = text.split_once(':')?;
    if source.is_empty() {
        return None;
    }
    let source = ReasonSource::parse(source)?;
    (of(source, code).as_deref() == Some(text)).then(|| (source, code.to_string()))
}

/// Whether a reason as read back from Valkey is one this file would keep (`isKept`).
pub fn is_kept(reason: &str) -> bool {
    reason.is_empty() || parse(reason).is_some()
}

/// What the Delivery page says of a kept code (`describe`).
pub fn describe(reason: &str) -> ReasonInfo {
    let Some((source, code)) = parse(reason) else {
        return ReasonInfo {
            code: reason.to_string(),
            label: reason.to_string(),
            meaning: None,
            url: None,
        };
    };
    let meaning = match source {
        ReasonSource::Twilio => twilio_error_code_meaning(&code),
        ReasonSource::Meta => whatsapp_code_meaning(&code),
        ReasonSource::Telegram => meaning_in(&TELEGRAM_MEANINGS, &code),
        ReasonSource::Expo => meaning_in(&EXPO_MEANINGS, &code),
        ReasonSource::Smtp => meaning_in(&SMTP_MEANINGS, &code),
        ReasonSource::Http => meaning_in(&HTTP_MEANINGS, &code),
        ReasonSource::Slack => meaning_in(&SLACK_MEANINGS, &code),
        ReasonSource::Network => meaning_in(&NETWORK_MEANINGS, &code),
    };
    let url = match source {
        ReasonSource::Twilio => {
            is_twilio_error_code(&code).then(|| format!("{TWILIO_ERROR_PAGE}{code}"))
        }
        ReasonSource::Meta => Some(META_ERRORS_URL.to_string()),
        ReasonSource::Telegram => Some(TELEGRAM_ERRORS_URL.to_string()),
        ReasonSource::Expo => Some(EXPO_ERRORS_URL.to_string()),
        ReasonSource::Smtp => Some(SMTP_GUIDE_URL.to_string()),
        ReasonSource::Http => Some(format!("{HTTP_STATUS_URL}{code}")),
        ReasonSource::Slack => Some(SLACK_ERRORS_URL.to_string()),
        ReasonSource::Network => Some(NETWORK_ERRORS_URL.to_string()),
    };
    ReasonInfo {
        code: reason.to_string(),
        label: reason_label(reason),
        meaning,
        url,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_is_kept_only_as_its_source_writes_one() {
        assert_eq!(
            of(ReasonSource::Twilio, "21211").as_deref(),
            Some("twilio:21211")
        );
        assert_eq!(
            of(ReasonSource::Twilio, " 30003 ").as_deref(),
            Some("twilio:30003")
        );
        assert_eq!(of(ReasonSource::Twilio, "500"), None);
        assert_eq!(of(ReasonSource::Twilio, "012345"), None);
        assert_eq!(of(ReasonSource::Smtp, "535").as_deref(), Some("smtp:535"));
        assert_eq!(of(ReasonSource::Smtp, "135"), None);
        assert_eq!(of_http_status(401).as_deref(), Some("http:401"));
        assert_eq!(of(ReasonSource::Http, "600"), None);
        assert_eq!(
            of(ReasonSource::Telegram, "403").as_deref(),
            Some("telegram:403")
        );
        assert_eq!(
            of(ReasonSource::Expo, "DeviceNotRegistered").as_deref(),
            Some("expo:DeviceNotRegistered")
        );
        assert_eq!(
            of(ReasonSource::Slack, "channel_not_found").as_deref(),
            Some("slack:channel_not_found")
        );
        assert_eq!(of(ReasonSource::Slack, "Channel"), None);
        assert_eq!(
            of(ReasonSource::Network, "ECONNREFUSED").as_deref(),
            Some("net:ECONNREFUSED")
        );
        assert_eq!(of(ReasonSource::Network, "econnrefused"), None);
        assert_eq!(
            of(ReasonSource::Meta, "131026").as_deref(),
            Some("meta:131026")
        );
        assert_eq!(
            of_number(ReasonSource::Meta, 190).as_deref(),
            Some("meta:190")
        );
        assert_eq!(of_number(ReasonSource::Meta, -1), None);
        // Never a person's details: a phone number, an address, words.
        assert_eq!(of(ReasonSource::Meta, "15551234567"), None);
        assert_eq!(of(ReasonSource::Slack, "someone@example.com"), None);
        assert_eq!(of(ReasonSource::Expo, "Device Not Registered"), None);
        assert_eq!(of(ReasonSource::Network, &"E".repeat(49)), None);
        assert_eq!(of(ReasonSource::Network, ""), None);
    }

    #[test]
    fn a_kept_code_reads_back_and_anything_else_is_not_kept() {
        assert_eq!(
            parse("twilio:20003"),
            Some((ReasonSource::Twilio, "20003".to_string()))
        );
        assert!(is_kept(""));
        assert!(is_kept("net:ETIMEDOUT"));
        assert!(!is_kept("twilio:500"));
        assert!(!is_kept("fax:123"));
        assert!(!is_kept(":123"));
        assert!(!is_kept("no colon"));
    }

    #[test]
    fn each_code_is_described_with_its_meaning_and_its_provider_s_page() {
        assert_eq!(
            describe("twilio:30003"),
            ReasonInfo {
                code: "twilio:30003".to_string(),
                label: "Twilio 30003".to_string(),
                meaning: Some("The phone is off or out of reach."),
                url: Some("https://www.twilio.com/docs/api/errors/30003".to_string()),
            }
        );
        let smtp = describe("smtp:535");
        assert_eq!(smtp.label, "SMTP 535");
        assert_eq!(
            smtp.meaning,
            Some("The mail server did not accept the username or the password.")
        );
        assert_eq!(
            smtp.url.as_deref(),
            Some("/docs/emails/smtp#troubleshooting")
        );
        let http = describe("http:418");
        assert_eq!(http.meaning, None);
        assert_eq!(
            http.url.as_deref(),
            Some("https://developer.mozilla.org/docs/Web/HTTP/Status/418")
        );
        assert_eq!(describe("net:ECONNREFUSED").label, "ECONNREFUSED");
        assert_eq!(
            describe("meta:131047").meaning,
            Some("More than 24 hours have passed since this person last wrote, so only a template message reaches them.")
        );
        assert_eq!(
            describe("slack:token_revoked").meaning,
            Some(SLACK_NOT_CONNECTED_MEANING)
        );
        assert_eq!(twilio_error_code_meaning("not-a-code"), None);
        let telegram = describe("telegram:401");
        assert_eq!(telegram.label, "Telegram 401");
        assert_eq!(telegram.url.as_deref(), Some(TELEGRAM_ERRORS_URL));
        let expo = describe("expo:DeviceNotRegistered");
        assert_eq!(expo.label, "Expo DeviceNotRegistered");
        assert_eq!(expo.url.as_deref(), Some(EXPO_ERRORS_URL));
        // Not a kept code: said as it is, with nothing more.
        assert_eq!(
            describe("whatever"),
            ReasonInfo {
                code: "whatever".to_string(),
                label: "whatever".to_string(),
                meaning: None,
                url: None,
            }
        );
    }
}
