//! Whether a person's last pages on a method arrived (`OnCallMethodDelivery`, #12946).
//!
//! A verified number can stop being its owner's, be switched off, or have replied STOP, and
//! pages go on being sent to it. So the last three pages of the last thirty days to each SMS
//! number, WhatsApp number and email address are looked at: when none arrived, each for a
//! reason that is the recipient's own by the provider's code, the method does not count as
//! reaching them. A failure that is the server's, the sender's or unclear counts for nothing.

use crate::policy_runs::undelivered_level::is_stuck_verdict;

/// How many pages in a row must have failed (`ON_CALL_METHOD_FAILED_PAGE_COUNT`).
pub(crate) const PAGES_JUDGED: usize = 3;

/// The channels whose failures say whose they are, with the column of a page's notification
/// that names the method.
pub(crate) const JUDGED_CHANNELS: [(&str, &str); 3] = [
    (SMS, "userSmsId"),
    (WHATSAPP, "userWhatsAppId"),
    (EMAIL, "userEmailId"),
];

const SMS: &str = "SMS";
const WHATSAPP: &str = "WhatsApp";
const EMAIL: &str = "Email";

/// Nothing of theirs arrives (`ON_CALL_METHODS_UNDELIVERED_READINESS_REASON`).
pub(super) const CANNOT_BE_REACHED: &str =
    "Their recent pages were not delivered - cannot be reached";

/// Twilio's refusals and delivery reports that are the number's own
/// (`TWILIO_RECIPIENT_CODES`, `TWILIO_DELIVERY_RECIPIENT_CODES`), with what each means where
/// OneUptime has words for it.
const TWILIO_CODES: [(&str, Option<&str>); 14] = [
    ("21211", Some("The number is not a valid phone number")),
    ("21214", None),
    ("21215", None),
    ("21217", None),
    ("21219", None),
    (
        "21408",
        Some("The Twilio account is not allowed to send SMS to this country"),
    ),
    (
        "21608",
        Some("A trial Twilio account can send only to numbers verified in it"),
    ),
    (
        "21610",
        Some("The recipient replied STOP, so Twilio no longer sends them SMS from this number"),
    ),
    ("21612", Some("The sending number cannot reach this number")),
    (
        "21614",
        Some("The number is not a mobile number, for example a landline"),
    ),
    ("30003", Some("The phone is off or out of reach")),
    (
        "30004",
        Some("The number is blocked from receiving the SMS"),
    ),
    (
        "30005",
        Some("The number is unknown and may no longer exist"),
    ),
    (
        "30006",
        Some("The number cannot receive SMS, for example a landline"),
    ),
];

/// Meta's (`WHATSAPP_RECIPIENT_CODES`).
const META_CODES: [(&str, Option<&str>); 2] = [
    (
        "131026",
        Some("Meta could not deliver the message to this number, for example because it does not use WhatsApp"),
    ),
    (
        "131047",
        Some("More than 24 hours have passed since this person last wrote, so only a template message reaches them"),
    ),
];

/// What a recipient's mail server answers that is the address's own: an enhanced status code
/// (RFC 3463), and a reply code (RFC 5321) when the answer has none that says something
/// (`EmailBounceCode`).
const ADDRESS_ENHANCED_CODES: [(&str, &str); 8] = [
    ("5.1.1", "The mailbox does not exist"),
    (
        "5.1.2",
        "The address's domain does not exist or cannot take email",
    ),
    ("5.1.3", "The address is not valid"),
    ("5.1.6", "The mailbox has moved, with no forwarding address"),
    ("5.1.10", "The address's domain takes no email"),
    ("5.2.1", "The mailbox is disabled"),
    ("5.2.2", "The mailbox is full"),
    (
        "5.4.1",
        "The recipient's mail server does not take email for the address",
    ),
];
const ADDRESS_REPLY_CODES: [(&str, &str); 3] = [
    ("550", "The mailbox is unavailable"),
    ("551", "The mailbox is not on that mail server"),
    ("553", "The mailbox name is not allowed"),
];

/// A page sent to a method, as its notification stands.
#[derive(Debug, Clone, Default)]
pub(crate) struct SentPage {
    pub status: String,
    pub status_message: String,
    /// The code the send, or the provider's report of it, left on the SMS' own log.
    pub sms_code: Option<String>,
}

/// A provider's report of a page (`readProviderDeliveryStatusMessage`): "Delivery status:
/// Bounced. Provider error code: 5.1.1. Provider error: 550 5.1.1 No such user."
struct Report<'a> {
    status: &'a str,
    code: Option<&'a str>,
    error: Option<&'a str>,
}

impl<'a> Report<'a> {
    fn read(message: &'a str) -> Option<Self> {
        let (status, mut rest) = message
            .trim()
            .strip_prefix("Delivery status: ")?
            .split_once('.')?;
        part(&mut rest, " Message ID: ");
        let code = part(&mut rest, " Provider error code: ");
        let error = rest
            .strip_prefix(" Provider error: ")
            .and_then(|error| error.strip_suffix('.'));
        (rest.is_empty() || error.is_some()).then_some(Self {
            status,
            code,
            error,
        })
    }
}

/// The one word `rest` goes on with after `label`, to its full stop, and `rest` after it.
fn part<'a>(rest: &mut &'a str, label: &str) -> Option<&'a str> {
    let said = rest.strip_prefix(label)?;
    let end = said
        .find(". ")
        .or_else(|| said.strip_suffix('.').map(str::len))?;
    *rest = &said[end + 1..];
    Some(&said[..end])
}

/// Meta's code in its report's words: "Message undeliverable (code 131026)".
fn meta_code_in(words: &str) -> Option<&str> {
    const LABEL: &str = "code ";
    words
        .match_indices(LABEL)
        .filter(|(at, _)| *at == 0 || words[..*at].ends_with('('))
        .find_map(|(at, _)| {
            let said = &words[at + LABEL.len()..];
            let digits = said.bytes().take_while(u8::is_ascii_digit).count();
            let (code, after) = said.split_at(digits);
            let ends = after.is_empty() || after.starts_with([')', ':']);
            (ends && !code.is_empty()).then_some(code)
        })
}

/// The code `code` is, when it is one of `known`: digits, without the zeros before them.
fn known_code(code: Option<&str>, known: &[(&str, Option<&str>)]) -> Option<String> {
    let code = code?.trim().trim_start_matches('0');
    known
        .iter()
        .any(|(listed, _)| *listed == code)
        .then(|| code.to_string())
}

/// The codes of three parts, or of one number, `text` holds as words of their own.
fn codes_in(text: &str, is_enhanced: bool) -> impl Iterator<Item = &str> {
    text.split(|c: char| !(c.is_alphanumeric() || c == '.' || c == '_' || c == '@'))
        .map(|word| word.trim_end_matches('.'))
        .filter(move |word| {
            let parts: Vec<&str> = word.split('.').collect();
            let is_number = |part: &str, longest: usize| {
                !part.is_empty()
                    && part.len() <= longest
                    && part.bytes().all(|b| b.is_ascii_digit())
            };
            let is_class = |part: &str| matches!(part.as_bytes().first(), Some(b'2' | b'4' | b'5'));
            match parts.as_slice() {
                [class, subject, detail] => {
                    is_enhanced
                        && class.len() == 1
                        && is_class(class)
                        && is_number(subject, 3)
                        && is_number(detail, 3)
                }
                [reply] => {
                    !is_enhanced && reply.len() == 3 && is_class(reply) && is_number(reply, 3)
                }
                _ => false,
            }
        })
}

/// The codes of a bounce that is the address's own (`getEmailBounceAddressCode`): "550 5.1.1".
fn address_code(report: &Report<'_>) -> Option<String> {
    let texts = [report.code, report.error];
    let texts = || texts.iter().copied().flatten();
    let enhanced = texts()
        .flat_map(|text| codes_in(text, true))
        .find(|code| !code.ends_with(".0.0"));
    let reply = texts().flat_map(|text| codes_in(text, false)).next();
    let Some(enhanced) = enhanced else {
        return reply
            .filter(|reply| ADDRESS_REPLY_CODES.iter().any(|(code, _)| code == reply))
            .map(str::to_string);
    };
    let is_the_address = ADDRESS_ENHANCED_CODES
        .iter()
        .any(|(code, _)| *code == enhanced);
    is_the_address.then(|| match reply.filter(|reply| reply.starts_with('5')) {
        Some(reply) => format!("{reply} {enhanced}"),
        None => enhanced.to_string(),
    })
}

impl SentPage {
    /// The code the page failed with, when it is one of the recipient's own
    /// (`getOnCallMethodPageRecipientCode`).
    fn recipient_code(&self, channel: &str) -> Option<String> {
        let is_not_delivered =
            self.status == "Error" && !is_stuck_verdict(Some(&self.status_message));
        if !is_not_delivered {
            return None;
        }
        let report = Report::read(&self.status_message);
        match (channel, report) {
            (SMS, Some(report)) => known_code(report.code, &TWILIO_CODES),
            (SMS, None) => known_code(self.sms_code.as_deref(), &TWILIO_CODES),
            (WHATSAPP, Some(report)) => known_code(report.code, &META_CODES)
                .or_else(|| known_code(report.error.and_then(meta_code_in), &META_CODES)),
            (EMAIL, Some(report)) if report.status == "Bounced" => address_code(&report),
            _ => None,
        }
    }
}

/// The codes the last pages to a method of `channel` were refused with, the latest first, when
/// none of them arrived and each was the recipient's own doing (`getOnCallMethodUndelivered`).
/// `pages` are those that were sent, the latest first.
pub(crate) fn refused_by_recipient(channel: &str, pages: &[SentPage]) -> Option<Vec<String>> {
    let last = pages.get(..PAGES_JUDGED)?;
    let mut codes: Vec<String> = Vec::new();
    for page in last {
        let code = page.recipient_code(channel)?;
        if !codes.contains(&code) {
            codes.push(code);
        }
    }
    Some(codes)
}

/// What a code of `channel`'s provider means, where OneUptime has words for it.
fn meaning(channel: &str, code: &str) -> Option<&'static str> {
    let listed = |codes: &[(&str, Option<&'static str>)]| {
        codes
            .iter()
            .find(|(known, _)| *known == code)
            .and_then(|(_, meaning)| *meaning)
    };
    match channel {
        WHATSAPP => listed(&META_CODES),
        EMAIL => {
            let last = code.split_whitespace().next_back()?;
            ADDRESS_ENHANCED_CODES
                .iter()
                .chain(&ADDRESS_REPLY_CODES)
                .find(|(known, _)| *known == last)
                .map(|(_, meaning)| *meaning)
        }
        _ => listed(&TWILIO_CODES),
    }
}

/// "The last 3 SMS to +1 ••• ••• 4821 were not delivered (Twilio error 30003: The phone is off
/// or out of reach)" (`getOnCallMethodUndeliveredReason`).
pub(super) fn reason(channel: &str, masked_identifier: &str, codes: &[String]) -> String {
    let (pages, provider) = match channel {
        SMS => ("SMS", "Twilio"),
        WHATSAPP => ("WhatsApp messages", "Meta"),
        EMAIL => ("emails", "SMTP"),
        _ => ("pages", "Provider"),
    };
    let why = match codes {
        [] => String::new(),
        [code] => match meaning(channel, code) {
            Some(meaning) => format!(" ({provider} error {code}: {meaning})"),
            None => format!(" ({provider} error {code})"),
        },
        codes => format!(" ({provider} errors {})", codes.join(", ")),
    };
    format!("The last {PAGES_JUDGED} {pages} to {masked_identifier} were not delivered{why}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failed(message: &str) -> SentPage {
        SentPage {
            status: "Error".to_string(),
            status_message: message.to_string(),
            sms_code: None,
        }
    }

    fn judged(channel: &str, pages: &[SentPage]) -> Option<String> {
        refused_by_recipient(channel, pages).map(|codes| reason(channel, "X", &codes))
    }

    #[test]
    fn a_method_is_out_of_reach_once_its_last_three_pages_failed_for_its_owners_reasons() {
        let off =
            failed("Delivery status: Undelivered. Message ID: SM1. Provider error code: 30003.");
        let refused = SentPage {
            sms_code: Some("21610".to_string()),
            ..failed("Twilio refused it.")
        };
        assert_eq!(
            judged(SMS, &[off.clone(), off.clone(), off.clone()]).as_deref(),
            Some("The last 3 SMS to X were not delivered (Twilio error 30003: The phone is off or out of reach)")
        );
        assert_eq!(
            judged(SMS, &[off.clone(), refused.clone(), off.clone()]).as_deref(),
            Some("The last 3 SMS to X were not delivered (Twilio errors 30003, 21610)")
        );
        // Two say nothing yet, one that arrived says it reaches them, and one refused for the
        // sender's own reasons says nothing of them.
        assert_eq!(judged(SMS, &[off.clone(), off.clone()]), None);
        let arrived = SentPage {
            status: "Sent".to_string(),
            ..SentPage::default()
        };
        assert_eq!(judged(SMS, &[off.clone(), arrived, off.clone()]), None);
        let filtered = failed("Delivery status: Undelivered. Provider error code: 30007.");
        assert_eq!(judged(SMS, &[filtered, off.clone(), off.clone()]), None);
        // Nor does one nobody heard back about.
        let stuck = failed("Sending did not finish within 15 minutes, so this notification may not have been sent.");
        assert_eq!(judged(SMS, &[stuck, refused.clone(), refused]), None);
    }

    #[test]
    fn metas_code_is_read_from_its_report_or_its_words() {
        let by_code =
            failed("Delivery status: Failed. Message ID: wamid.1. Provider error code: 131026.");
        let in_words = failed("Delivery status: Failed. Message ID: wamid.2. Provider error: Message undeliverable (code 131026).");
        assert_eq!(
            refused_by_recipient(WHATSAPP, &[by_code, in_words.clone(), in_words]),
            Some(vec!["131026".to_string()])
        );
    }

    #[test]
    fn an_address_is_out_of_reach_by_what_its_mail_server_answers() {
        let code_of = |code: Option<&str>, error: &str| {
            address_code(&Report {
                status: "Bounced",
                code,
                error: Some(error),
            })
        };
        assert_eq!(
            code_of(Some("5.1.1"), "550 5.1.1 The email account does not exist").as_deref(),
            Some("550 5.1.1")
        );
        assert_eq!(code_of(None, "550-No such user").as_deref(), Some("550"));
        assert_eq!(
            code_of(None, "5.2.2 Mailbox full").as_deref(),
            Some("5.2.2")
        );
        // A block by the server's own address, a host and a longer number are none of its.
        assert_eq!(code_of(None, "550 5.7.1 Blocked by policy"), None);
        assert_eq!(code_of(None, "from 10.5.1.1 id 5501"), None);
        let bounced = failed("Delivery status: Bounced. Provider error code: 5.1.1. Provider error: 550 5.1.1 No such user.");
        assert_eq!(
            judged(EMAIL, &[bounced.clone(), bounced.clone(), bounced]).as_deref(),
            Some("The last 3 emails to X were not delivered (SMTP error 550 5.1.1: The mailbox does not exist)")
        );
    }
}
