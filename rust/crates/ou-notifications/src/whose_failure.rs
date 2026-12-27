//! Whose it is that a message did not go out (Node's `EmailSendFailure`, `TwilioSendFailure` and
//! `TelegramSendFailure`; Meta's refusals are `crate::whatsapp_setup::WhatsAppSendRefusal`).
//!
//! An address that does not exist, a number that replied STOP or a person who blocked the bot is
//! that one recipient's: every other message still goes out. A provider that asks for fewer
//! messages is busy, and fails only once that has lasted. Everything else is the server's: its
//! settings, its account, the way to the provider. So is what nobody can tell, for an outage must
//! not stay hidden.

use std::sync::LazyLock;

use regex_automata::meta::Regex;
use serde_json::Value;

use crate::email::{EmailError, DATA_REFUSED, MESSAGE_REFUSED, NO_RECIPIENT_TAKEN};
use crate::email_providers::unverified_identities;
use crate::email_service::EmailSendError;
use crate::messaging_push::MessagingError;
use crate::sending_health::{
    ServerSendingChannel,
    ServerSendingFailureScope::{self, Recipient, Server, Throttled},
    ServerSendingOutcome,
};
use crate::twilio_errors::{
    describe_twilio_code, in_twilios_words, read_twilio_code, without_phone_numbers,
    REFUSED_NUMBER_CODES,
};
use crate::voice_sms::TelephonyError;

/// A message that a provider did not take, or was not reached for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailedSend {
    pub scope: ServerSendingFailureScope,
    /// Why, for those who run the server.
    pub why: String,
    /// The provider's code, when it gave one.
    pub code: Option<String>,
}

impl FailedSend {
    /// What is kept of it. One recipient's is kept with them.
    pub fn outcome(self, channel: ServerSendingChannel, recipient: &str) -> ServerSendingOutcome {
        ServerSendingOutcome {
            recipient: (self.scope == Recipient).then(|| recipient.to_owned()),
            scope: self.scope,
            ..ServerSendingOutcome::failure(channel, self.why, self.code)
        }
    }

    /// An email `from` this address, for the reason its log gives.
    pub fn of_email(error: &EmailSendError, from: &str, why: &str) -> Self {
        Self {
            scope: match error {
                EmailSendError::Mail(error) => whose_email(error, from),
                _ => Server,
            },
            why: why.to_owned(),
            code: None,
        }
    }

    /// An SMS or a call. Twilio says with its code whose it is, and the other providers with
    /// their words. The words kept name no phone number: every admin of the server reads them.
    pub fn of_telephony(error: &TelephonyError) -> Self {
        let (answer, scope) = match error {
            TelephonyError::Provider {
                provider,
                status_code,
                message,
            } => {
                let is_twilio = provider == "Twilio";
                let answer = is_twilio.then(|| serde_json::from_str::<Value>(message));
                let scope = match status_code {
                    429 => Throttled,
                    _ if !is_twilio && is_refused_number(message) => Recipient,
                    _ => Server,
                };
                (answer.and_then(Result::ok), scope)
            }
            _ => (None, Server),
        };
        let answer = answer.unwrap_or_default();
        let Some(code) = read_twilio_code(answer.get("code")) else {
            return Self {
                scope,
                why: without_phone_numbers(&error.to_string()),
                code: None,
            };
        };
        let said = answer.get("message").and_then(Value::as_str);
        let said = said.unwrap_or_default();
        let (scope, why) = match code.as_str() {
            code if REFUSED_NUMBER_CODES.contains(&code) => {
                (Recipient, describe_twilio_code(answer.get("code"), said))
            }
            // Too many requests, and too many SMS.
            "20429" | "14107" => (Throttled, in_twilios_words(&code, said)),
            _ => (Server, in_twilios_words(&code, said)),
        };
        Self {
            scope,
            why,
            code: Some(code),
        }
    }

    /// A message of the server's Telegram bot.
    pub fn of_telegram(error: &MessagingError) -> Self {
        let MessagingError::Provider {
            status_code,
            message,
            ..
        } = error
        else {
            return Self {
                scope: Server,
                why: error.to_string(),
                code: None,
            };
        };
        let said = message.to_lowercase();
        let names_the_chat = ["chat not found", "user not found", "peer_id_invalid"]
            .iter()
            .any(|words| said.contains(words));
        Self {
            scope: match status_code {
                // The person blocked the bot, never wrote to it, or is gone.
                403 => Recipient,
                400 if names_the_chat => Recipient,
                429 => Throttled,
                _ => Server,
            },
            why: message.clone(),
            code: Some(status_code.to_string()),
        }
    }
}

/// What is kept of a message that went out to `recipient`.
pub fn went_out(channel: ServerSendingChannel, recipient: &str) -> ServerSendingOutcome {
    ServerSendingOutcome {
        recipient: Some(recipient.to_owned()),
        ..ServerSendingOutcome::success(channel)
    }
}

/// Whose it is that an email `from` this address was not taken.
fn whose_email(error: &EmailError, from: &str) -> ServerSendingFailureScope {
    // What was said, whether that can be about who the email is for, and whose it is when the
    // words do not tell.
    let (words, may_be_recipients, otherwise) = match error {
        EmailError::Smtp {
            response_code,
            response,
            message,
            ..
        } => {
            // What is refused before is the sign-in or the sender.
            let steps = [NO_RECIPIENT_TAKEN, DATA_REFUSED, MESSAGE_REFUSED];
            let otherwise = match response_code {
                // The mail server hangs up.
                Some(421) => Throttled,
                _ if message.starts_with(NO_RECIPIENT_TAKEN) => Recipient,
                _ => Server,
            };
            let is_past_the_sender = steps.iter().any(|step| message.starts_with(step));
            (response, is_past_the_sender, otherwise)
        }
        EmailError::Provider {
            status_code,
            message,
            ..
        } => match status_code {
            // This one email is too large.
            Some(413) => return Recipient,
            Some(429) => (message, true, Throttled),
            // The key, the sender's mailbox or domain, or the mail service itself.
            Some(401 | 404 | 500..=599) => (message, false, Server),
            _ => (message, true, Server),
        },
        EmailError::Template(_)
        | EmailError::Validation(_)
        | EmailError::OAuth(_)
        | EmailError::SignInNotAnswered(_)
        | EmailError::Transport(_)
        | EmailError::Unanswered(_) => return Server,
    };
    // Amazon SES names the addresses it has not verified: the sender's, or, while the account is
    // in its sandbox, a recipient's.
    let unverified = unverified_identities(words);
    let whose = if unverified.is_empty() {
        said(words).unwrap_or(otherwise)
    } else {
        let from = from.to_lowercase();
        let from = from.trim_matches(['>', ' ']).rsplit('<').next();
        if unverified
            .iter()
            .any(|address| Some(address.as_str()) == from)
        {
            Server
        } else {
            Recipient
        }
    };
    if whose == Recipient && !may_be_recipients {
        return Server;
    }
    whose
}

/// What the phone providers other than Twilio say of a number that they do not send to: it is
/// none, its owner opted out, or the account may not send there.
static REFUSED_NUMBER: LazyLock<Option<Regex>> = LazyLock::new(|| {
    let said = r#"(?i)opted[ _-]?out|blocked due to stop|unroutable|white-?listed destination|not valid to publish to|\b(?:to|dst|destination|dialed)\b['"`]? (?:phone )?(?:number|address|region)"#;
    Regex::new(said).ok()
});

/// Whether another phone provider than Twilio refused the number itself, in these `words`.
fn is_refused_number(words: &str) -> bool {
    let said = REFUSED_NUMBER.as_ref();
    if said.is_some_and(|said| said.is_match(words)) {
        return true;
    }
    // Plivo says it alike of the number an SMS is sent from.
    let names_the_sender = ["from", "src", "source", "sender"]
        .iter()
        .any(|sender| words.to_lowercase().contains(sender));
    words.contains("is not a valid phone number") && !names_the_sender
}

/// What mail servers and mail services say, in whatever case, and whose that is. The first that
/// fits decides.
const SAYINGS: &[(ServerSendingFailureScope, &str)] = &[
    // The account has sent all it may.
    (
        Server,
        r"daily (?:user )?(?:message |sending )?(?:quota|limit)|(?:sending|submission) quota|sending limit|\b5\.(?:4\.5|1\.90)\b",
    ),
    // An address or its mailbox, by the status (RFC 3463): 5.1.1 is nobody, 4.2.2 a full mailbox.
    (
        Recipient,
        r"(?:^|[^.\d])[45]\.(?:1\.(?:[1-6]|10)|2\.[1-4])(?:[^.\d]|$)",
    ),
    (
        Recipient,
        r"(?:mailbox|inbox|recipient|tried to reach)[^.]*\bquota|storage allocation|out of storage",
    ),
    (Recipient, r"gr[ea]ylist|receiving mail at a rate"),
    (
        Server,
        r"quota[ _]?exceeded|exceeded the max(?:imum)? (?:emails|messages|number|defers)",
    ),
    (
        Throttled,
        r"throttl|maximum sending rate|rate[ -]?limit|\b4\.7\.28\b",
    ),
    (
        Throttled,
        r"too many (?:requests|messages|connections|concurrent)|try again later",
    ),
    // The address the server sends from, its domain's records, or its mailbox.
    (
        Server,
        r"client host.{0,100}\b(?:rejected|blocked)|helo command rejected|blocked using|black ?list|block ?list|banned sending",
    ),
    (
        Server,
        r"\b[45]\.7\.2\d\b|unauthenticated email|\b(?:dmarc|spf|dkim)\b|unusual (?:rate|sending)",
    ),
    (Server, r"SendAsDenied|not allowed to send as|\b5\.7\.60\b"),
    // Ahead of the sender and the domain: "Recipient address rejected: Domain not found".
    (Recipient, r"recipient address rejected|could not deliver"),
    (
        Server,
        r"sender[^.]*\b(?:rejected|refused|denied|not (?:allowed|authori[sz]ed|permitted|verified|owned))|sender (?:signature|identity)",
    ),
    (
        Server,
        r"\bfrom\b[^.]*\b(?:address|domain|email)\b[^.]*\b(?:not (?:a )?(?:verified|valid|allowed|permitted|authori[sz]ed)|does not (?:match|contain)|rejected)|mail from domain",
    ),
    (
        Server,
        r"\bdomain\b[^.]*\bnot (?:verified|found|registered)|verify (?:a|your) domain",
    ),
    (
        Server,
        r"relay(?:ing)? (?:access )?(?:denied|not permitted)|(?:unable|not permitted) to relay|rcpthosts",
    ),
    (
        Server,
        r"suspended|sending (?:is )?paused|SendingPaused|account (?:is )?(?:disabled|blocked|inactive|under review)",
    ),
    // One recipient, or this one message.
    (
        Recipient,
        r"mailbox (?:unavailable|not found|does not exist|(?:is )?full|disabled|inactive)|no mailbox|tried to reach",
    ),
    (
        Recipient,
        r"user unknown|unknown user|no such (?:user|recipient|address|mailbox)|no valid recipients",
    ),
    (
        Recipient,
        r"recipient[^.]*\b(?:rejected|refused|not found|unknown|invalid|(?:is not|isn't) valid|does not exist|not verified|blocked|suppressed|inactive|unavailable|denied)",
    ),
    (
        Recipient,
        r"marked (?:as )?inactive|suppression list|is suppressed",
    ),
    (
        Recipient,
        r"(?:mailbox|user|address|account|recipient)\b[^.]*\b(?:does not|doesn't) exist",
    ),
    (
        Recipient,
        r"address rejected|invalid recipient|undeliverable|authorized recipients",
    ),
    // The field a mail service names: 'To', or SendGrid's `personalizations.0.to.0.email`.
    (
        Recipient,
        r#"invalid ['"`]?to['"`]? (?:address|field|parameter)|['"`]to['"`] parameter|\bto (?:email|address)[^.]*\bvalid address|personalizations\.\d+\.(?:to|cc)\b|is not a valid (?:email )?address"#,
    ),
    (
        Recipient,
        r"\b5\.3\.4\b|message (?:size|(?:is )?too (?:large|big))|exceeds (?:the )?(?:maximum )?(?:message )?size",
    ),
    // A mail server that wants a sign-in or TLS first, or that cannot do its work.
    (
        Server,
        r"\b53[045]\b|\b5\.7\.(?:8|9|14|57|139)\b|authenticat(?:e|ion|ed)\b|credentials|password",
    ),
    (Server, r"\b(?:tls|ssl|certificate|encryption)\b"),
    (
        Server,
        r"\b[45]\.3\.[0-35-9]\b|lookup failure|insufficient (?:system|disk)|service (?:not available|unavailable)",
    ),
];

static SAYINGS_READ: LazyLock<Vec<(ServerSendingFailureScope, Regex)>> = LazyLock::new(|| {
    let read = SAYINGS.iter().filter_map(|(whose, said)| {
        let said = Regex::new(&format!("(?i){said}")).ok()?;
        Some((*whose, said))
    });
    read.collect()
});

/// Whose these `words` say it is, if they do.
fn said(words: &str) -> Option<ServerSendingFailureScope> {
    let mut sayings = SAYINGS_READ.iter();
    let fitting = sayings.find(|(_, said)| said.is_match(words))?;
    Some(fitting.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const FROM: &str = "alerts@oneuptime.example.com";
    const TO: &str = "new.user@customer.example.com";

    /// What the mail server answered at a `step` of the session.
    fn smtp(step: &str, answer: &str) -> ServerSendingFailureScope {
        let refused = EmailError::Smtp {
            response_code: answer.get(..3).and_then(|code| code.parse().ok()),
            response: answer.to_owned(),
            message: format!("{step}: {answer}"),
            refused_inline_images: false,
        };
        whose_email(&refused, FROM)
    }

    /// What a mail service answered over HTTP, in the words the email's log keeps.
    fn http(status: u16, words: &str) -> ServerSendingFailureScope {
        let refused = EmailError::Provider {
            provider: "A mail service".to_owned(),
            status_code: Some(status),
            message: words.to_owned(),
            is_retryable: false,
            retry_after_secs: None,
            refused_inline_images: false,
        };
        whose_email(&refused, FROM)
    }

    #[test]
    fn every_saying_is_read() {
        assert_eq!(SAYINGS_READ.len(), SAYINGS.len());
    }

    #[test]
    fn an_address_or_a_message_that_a_mail_server_refuses_is_its_recipients() {
        for answer in [
            // Gmail
            "550-5.1.1 The email account that you tried to reach does not exist. Please try double-checking the recipient's email address for typos.",
            "552-5.2.2 The recipient's inbox is out of storage space and inactive.",
            "552-5.2.2 The email account that you tried to reach is over quota.",
            "450-4.2.1 The user you are trying to contact is receiving mail at a rate that prevents additional messages from being delivered.",
            "553 5.1.2 We weren't able to find the recipient domain. Please check for any spelling errors.",
            // Microsoft 365 and Exchange
            "550 5.1.10 RESOLVER.ADR.RecipientNotFound; Recipient not found by SMTP address lookup",
            "550 5.1.1 RESOLVER.ADR.ExRecipNotFound; not found",
            "550 5.4.1 Recipient address rejected: Access denied.",
            // Postfix and others
            "550 5.1.1 <nobody@example.com>: Recipient address rejected: User unknown in virtual mailbox table",
            "450 4.1.2 <new.user@custmer.example>: Recipient address rejected: Domain not found",
            "550 Recipient address rejected: Domain not found",
            "552 5.2.2 <new.user@customer.example.com> Quota exceeded (mailbox for user is full)",
            "552 Mailbox quota exceeded",
            "550 Requested action not taken: mailbox unavailable",
            "550 The mail server could not deliver mail to new.user@customer.example.com. The account or domain may not exist.",
            "550 No such user here",
            "550 The user does not exist",
            "554 5.7.1 The address is on the suppression list",
            "553 5.1.3 Invalid recipient address syntax",
            "452 4.2.2 Mailbox full",
            "552 5.3.4 Message size exceeds fixed limit",
            "451 4.7.1 Greylisted, please try again in 300 seconds",
            "451 4.7.1 Greylisting in action, please try again later",
        ] {
            assert_eq!(smtp(NO_RECIPIENT_TAKEN, answer), Recipient, "{answer}");
            assert_eq!(smtp(MESSAGE_REFUSED, answer), Recipient, "{answer}");
            // Said of the sender, before the mail server knows who the email is for.
            assert_eq!(smtp("Mail command failed", answer), Server, "{answer}");
        }
        // Whatever the words, an address that is refused is that recipient's.
        for answer in [
            "550 Rejected",
            "550 Unrouteable address",
            "551 User not local",
        ] {
            assert_eq!(smtp(NO_RECIPIENT_TAKEN, answer), Recipient, "{answer}");
            assert_eq!(smtp(MESSAGE_REFUSED, answer), Server, "{answer}");
        }
    }

    #[test]
    fn the_settings_the_sender_and_the_account_are_the_servers() {
        for answer in [
            // A sign-in
            "535-5.7.8 Username and Password not accepted.",
            "535 Authentication Credentials Invalid",
            "534-5.7.9 Application-specific password required.",
            "530 5.7.0 Authentication required",
            "530 5.7.57 Client not authenticated to send mail. Error: 535 5.7.139 Authentication unsuccessful, SmtpClientAuthentication is disabled for the Tenant.",
            "550-Please turn on SMTP Authentication in your mail client.",
            "530 5.7.0 Must issue a STARTTLS command first",
            // The sender, its domain, relaying
            "553 5.7.1 <alerts@oneuptime.example.com>: Sender address rejected: not owned by user alerts@other.example.com",
            "450 4.1.8 <alerts@oneuptime.example.com>: Sender address rejected: Domain not found",
            "553 Sender is not allowed to relay emails",
            "550 5.7.1 Unable to relay",
            "550 relay not permitted",
            "554 5.7.1 <new.user@customer.example.com>: Relay access denied",
            "553 sorry, that domain isn't in my list of allowed rcpthosts (#5.7.1)",
            "550-5.7.26 This mail is unauthenticated, which poses a security risk to the sender and Gmail users, and has been blocked.",
            "550 5.7.23 <new.user@customer.example.com>: Recipient address rejected: Message rejected due to: SPF fail - not authorized.",
            "554 5.2.0 STOREDRV.Submission.Exception:SendAsDeniedException.MapiExceptionSendAsDenied",
            // The host
            "554 5.7.1 Service unavailable; Client host [203.0.113.5] blocked using bl.example.org",
            "450 4.7.1 Client host rejected: cannot find your hostname, [203.4.1.2]",
            "550 5.7.606 Access denied, banned sending IP [203.0.113.5]",
            // The account
            "550-5.4.5 Daily user sending limit exceeded.",
            "550 5.1.90 Your message can't be sent because you've reached your daily limit for message recipients",
            "454 Throttling failure: Daily message quota exceeded.",
            "552 5.7.1 Quota exceeded",
            "550 Domain example.com has exceeded the max emails per hour (250/250 (100%)) allowed. Message discarded.",
            "554 Message rejected: Sending paused for this account.",
            // The mail server itself
            "452 4.3.1 Insufficient system storage",
            "451 4.3.0 <new.user@customer.example.com>: Temporary lookup failure",
        ] {
            for step in [NO_RECIPIENT_TAKEN, MESSAGE_REFUSED, "Mail command failed", "Invalid login"] {
                assert_eq!(smtp(step, answer), Server, "{step}: {answer}");
            }
        }
        for unknown in ["554 Something went wrong.", "554 Transaction failed", ""] {
            assert_eq!(smtp(MESSAGE_REFUSED, unknown), Server, "{unknown}");
        }
        for not_there in [
            EmailError::Transport("connect ECONNREFUSED 192.0.2.5:587".to_owned()),
            EmailError::Unanswered("SMTP read: timed out".to_owned()),
            EmailError::OAuth("invalid_client: mailbox unavailable".to_owned()),
            EmailError::SignInNotAnswered("The token endpoint did not answer".to_owned()),
            EmailError::Validation("invalid TLS host".to_owned()),
        ] {
            assert_eq!(whose_email(&not_there, FROM), Server, "{not_there}");
        }
    }

    #[test]
    fn a_mail_server_that_wants_fewer_messages_is_busy() {
        for answer in [
            "454 Throttling failure: Maximum sending rate exceeded.",
            "421-4.7.0 Try again later, closing connection.",
            "421 4.7.28 Our system has detected an unusual rate of unsolicited mail. Please try again later.",
            "432 4.3.2 Concurrent connections limit exceeded. Too many concurrent connections",
            "421 4.4.2 mail.example.com Error: timeout exceeded",
        ] {
            for step in [NO_RECIPIENT_TAKEN, MESSAGE_REFUSED, "Mail command failed"] {
                assert_eq!(smtp(step, answer), Throttled, "{step}: {answer}");
            }
        }
    }

    #[test]
    fn a_mail_service_names_the_recipient_the_sender_or_its_limit() {
        for (status, words) in [
            (422, "Postmark will not send to bounced@example.com: it is marked inactive after a hard bounce or a spam complaint (HTTP 422, ErrorCode 406). Postmark said: You tried to send to recipient(s) that have been marked as inactive."),
            (422, "Postmark refused the email (HTTP 422, ErrorCode 300). Postmark said: Invalid 'To' address: 'not-an-address'."),
            (422, "Resend refused the email (HTTP 422 validation_error). Resend said: validation_error: Invalid `to` field."),
            (403, "sandbox123.mailgun.org is a Mailgun sandbox domain, which sends only to its authorized recipients (HTTP 403). Add the recipient under the domain's authorized recipients, or send from a domain of your own. Mailgun said: Domain sandbox123.mailgun.org is not allowed to send: Free accounts are for test purposes only."),
            (400, "SendGrid did not accept the email (HTTP 400 Bad Request). SendGrid said: Does not contain a valid address. (personalizations.0.to.0.email)"),
            (400, "SendGrid did not accept the email (HTTP 400 Bad Request). SendGrid said: The to email does not contain a valid address."),
            (400, "Microsoft Graph sendMail failed with HTTP 400. ErrorInvalidRecipients At least one recipient isn't valid."),
            (413, "Mailgun would not take an email this large (HTTP 413)."),
        ] {
            assert_eq!(http(status, words), Recipient, "{words}");
        }
        for (status, words) in [
            (403, "SendGrid would not send this email (HTTP 403 Forbidden). The API key needs the Mail Send permission, and the From Email must be a sender verified in SendGrid. SendGrid said: The from address does not match a verified Sender Identity. (from)"),
            (400, "SendGrid did not accept the email (HTTP 400 Bad Request). SendGrid said: The from email does not contain a valid address. (from.email)"),
            (401, "SendGrid did not accept the API key (HTTP 401 Unauthorized). SendGrid said: Maximum credits exceeded"),
            (422, "alerts@oneuptime.example.com is not a confirmed sender signature in Postmark (HTTP 422, ErrorCode 400). Add and confirm it under Sender Signatures, or verify its domain."),
            (403, "Resend's test domain sends only to the account's own address (HTTP 403 validation_error). Verify a domain of your own in Resend and send from an address at it."),
            (403, "oneuptime.example.com is not a verified domain in Resend (HTTP 403 validation_error). Resend said: The oneuptime.example.com domain is not verified."),
            (429, "The Resend account has sent all the email its plan allows for now (HTTP 429 monthly_quota_exceeded). Resend said: monthly_quota_exceeded: You have reached your monthly email sending quota"),
            (404, "Mailgun has no domain mg.example.com in its us region (HTTP 404). Mailgun said: Domain not found: mg.example.com"),
            (404, "Microsoft Graph could not find the sender mailbox (404). Graph said: ErrorInvalidUser The mailbox does not exist."),
            (400, "The custom MAIL FROM domain of alerts@oneuptime.example.com is not verified in Amazon SES (HTTP 400 MailFromDomainNotVerifiedException)."),
            (400, "Amazon SES has suspended sending for this AWS account (HTTP 400 AccountSuspendedException)."),
            (400, "This AWS account has sent all the email its Amazon SES quota allows today (HTTP 400). Amazon SES said: Daily message quota exceeded."),
            (503, "Mailgun did not send the email (HTTP 503). Mailgun said: recipient service unavailable"),
            (400, "Mailgun refused the email (HTTP 400)."),
        ] {
            assert_eq!(http(status, words), Server, "{words}");
        }
        for (status, words) in [
            (429, "Amazon SES is limiting how fast this AWS account sends (HTTP 429 TooManyRequestsException)."),
            (429, "Postmark is limiting how fast this server sends (HTTP 429). Postmark said: Rate limit exceeded"),
            (400, "Amazon SES is limiting how fast this AWS account sends (HTTP 400 Throttling). Amazon SES said: Throttling: Maximum sending rate exceeded."),
        ] {
            assert_eq!(http(status, words), Throttled, "{words}");
        }
    }

    #[test]
    fn amazon_ses_names_the_address_it_has_not_verified() {
        let refused = |named: &str| {
            format!("554 Message rejected: Email address is not verified. The following identities failed the check in region EU-WEST-1: {named}")
        };
        for (named, whose) in [
            (TO.to_owned(), Recipient),
            (FROM.to_owned(), Server),
            (format!("{TO}, {}", FROM.to_uppercase()), Server),
        ] {
            assert_eq!(smtp(MESSAGE_REFUSED, &refused(&named)), whose, "{named}");
            assert_eq!(http(400, &refused(&named)), whose, "{named}");
        }
        // With no address named, it can be the sender's.
        let unnamed = "554 Message rejected: Email address is not verified.";
        assert_eq!(smtp(MESSAGE_REFUSED, unnamed), Server);
        let from_with_a_name = whose_email(
            &EmailError::Smtp {
                response_code: Some(554),
                response: refused(FROM),
                message: format!("{MESSAGE_REFUSED}: {}", refused(FROM)),
                refused_inline_images: false,
            },
            "OneUptime <Alerts@oneuptime.example.com>",
        );
        assert_eq!(from_with_a_name, Server);
    }

    fn twilio(status_code: u16, answer: &Value) -> FailedSend {
        FailedSend::of_telephony(&TelephonyError::Provider {
            provider: "Twilio".to_owned(),
            status_code,
            message: answer.to_string(),
        })
    }

    #[test]
    fn twilio_says_with_its_code_whose_it_is() {
        for code in [
            21211, 21214, 21215, 21217, 21219, 21408, 21608, 21610, 21612, 21614,
        ] {
            assert_eq!(
                twilio(400, &json!({ "code": code })).scope,
                Recipient,
                "{code}"
            );
        }
        for code in [20429, 14107] {
            assert_eq!(
                twilio(429, &json!({ "code": code })).scope,
                Throttled,
                "{code}"
            );
        }
        for code in [20003, 20005, 21606, 21659, 30034, 20500, 99999] {
            assert_eq!(
                twilio(400, &json!({ "code": code })).scope,
                Server,
                "{code}"
            );
        }
        assert_eq!(twilio(429, &json!({})).scope, Throttled);
        assert_eq!(twilio(503, &json!({})).scope, Server);

        let failed = |scope, why: &str, code: Option<&str>| FailedSend {
            scope,
            why: why.to_owned(),
            code: code.map(str::to_owned),
        };
        assert_eq!(
            twilio(400, &json!({
                "code": 21610,
                "message": "Attempt to send to unsubscribed recipient +15555550123"
            })),
            failed(Recipient, "Twilio error 21610: The recipient replied STOP, so Twilio no longer sends them SMS from this number.", Some("21610")),
        );
        assert_eq!(
            twilio(
                400,
                &json!({
                    "code": 21217,
                    "message": "Phone number +1 (555) 555-0123 does not appear to be valid"
                })
            ),
            failed(
                Recipient,
                "Twilio error 21217: Phone number [number] does not appear to be valid",
                Some("21217")
            ),
        );
        assert_eq!(
            twilio(401, &json!({ "code": 20003, "message": "Authenticate" })),
            failed(Server, "Authenticate (Twilio error 20003)", Some("20003")),
        );
        assert_eq!(
            twilio(400, &json!({
                "code": 21606,
                "message": "The From phone number +14155550100 is not a valid, SMS-capable inbound phone number for your account."
            })).why,
            "The From phone number [number] is not a valid, SMS-capable inbound phone number for your account (Twilio error 21606)",
        );
        assert_eq!(
            twilio(401, &json!({ "code": 20003 })).why,
            "Twilio error 20003"
        );
        assert_eq!(
            twilio(503, &Value::Null),
            failed(Server, "Twilio returned HTTP 503.", None)
        );
    }

    #[test]
    fn another_phone_provider_is_the_servers_and_busy_only_when_it_says_so() {
        let answered = |status_code, message: &str| {
            FailedSend::of_telephony(&TelephonyError::Provider {
                provider: "Gateway".to_owned(),
                status_code,
                message: message.to_owned(),
            })
        };
        // A code in its words is not Twilio's.
        let refused = answered(
            400,
            r#"{"code":21610,"message":"+15555550123 replied STOP"}"#,
        );
        assert_eq!((refused.scope, refused.code), (Server, None));
        assert!(!refused.why.contains("555"), "{}", refused.why);
        assert_eq!(answered(429, "The gateway is busy.").scope, Throttled);
        for not_there in [
            TelephonyError::NotReached("Could not reach +15555550123".to_owned()),
            TelephonyError::Transport("Twilio did not answer.".to_owned()),
            TelephonyError::Validation("The From number is missing.".to_owned()),
        ] {
            let failed = FailedSend::of_telephony(&not_there);
            assert_eq!((failed.scope, failed.code), (Server, None));
            assert!(!failed.why.contains("555"), "{}", failed.why);
        }
    }

    #[test]
    fn another_phone_provider_says_in_words_that_it_refuses_a_number() {
        let whose = |status_code, words: &str| {
            let refused = TelephonyError::Provider {
                provider: "Telnyx".to_owned(),
                status_code,
                message: words.to_owned(),
            };
            FailedSend::of_telephony(&refused).scope
        };
        for (status, words) in [
            (422, "Telnyx returned HTTP 422: 40310 - Invalid 'to' address - The number is not valid."),
            (403, "Telnyx returned HTTP 403: 40300 - Blocked due to STOP message - Messages cannot be sent from +15555550100 to +15555550123 due to an existing block rule."),
            (400, "Telnyx returned HTTP 400: 40309 - Invalid destination region."),
            (403, "Telnyx returned HTTP 403: D13 - Dialed number is not included in whitelisted countries."),
            (200, "Vonage did not send the SMS (Non White-listed Destination - rejected). Check the provider's API Key, API Secret and From Number, and the number the SMS was sent to."),
            (200, "Vonage did not send the SMS (Unroutable message - rejected). Check the provider's API Key, API Secret and From Number, and the number the SMS was sent to."),
            (400, "Plivo returned HTTP 400: 15555550123 is not a valid phone number."),
            (400, "Amazon SNS returned HTTP 400: OptedOut - Phone number is opted out."),
            (400, "Amazon SNS returned HTTP 400: InvalidParameter - Invalid parameter: PhoneNumber Reason: +1555 is not valid to publish to."),
            (400, "AWS End User Messaging returned HTTP 400: ConflictException - DESTINATION_PHONE_NUMBER_OPTED_OUT."),
            (400, "Azure Communication Services did not send the SMS (Invalid To phone number format.). Check the provider's From Number and the number the SMS was sent to."),
            (400, "SMPP refused the SMS: ESME_RINVDSTADR (Invalid Destination Address)."),
        ] {
            assert_eq!(whose(status, words), Recipient, "{words}");
        }
        for (status, words) in [
            (400, "Telnyx returned HTTP 400: 40305 - Invalid 'from' address - The number is not valid."),
            (403, "Telnyx returned HTTP 403: 40300 - The 'from' number is not assigned to a messaging profile."),
            (401, "Telnyx returned HTTP 401: 10009 - Authentication failed."),
            (200, "Vonage did not send the SMS (Quota Exceeded - rejected). Check the provider's API Key, API Secret and From Number, and the number the SMS was sent to."),
            (200, "Vonage did not send the SMS (Illegal Sender Address - rejected). Check the provider's API Key, API Secret and From Number, and the number the SMS was sent to."),
            (400, "Plivo returned HTTP 400: src 15555550100 is not a valid phone number."),
            (400, "SMPP refused the SMS: ESME_RINVSRCADR (Invalid Source Address)."),
            (400, "HTTP Template returned HTTP 400."),
        ] {
            assert_eq!(whose(status, words), Server, "{words}");
        }
        assert_eq!(whose(429, "Telnyx returned HTTP 429."), Throttled);
    }

    #[test]
    fn telegram_says_with_its_status_whose_it_is() {
        for (status_code, said, whose) in [
            (403, "Forbidden: bot was blocked by the user", Recipient),
            (403, "Forbidden: user is deactivated", Recipient),
            (400, "Bad Request: chat not found", Recipient),
            (400, "Bad Request: user not found", Recipient),
            (400, "Bad Request: PEER_ID_INVALID", Recipient),
            (400, "Bad Request: message text is empty", Server),
            (401, "Unauthorized", Server),
            (429, "Too Many Requests: retry after 5", Throttled),
            (502, "Bad Gateway", Server),
        ] {
            let failed = FailedSend::of_telegram(&MessagingError::Provider {
                provider: "Telegram".to_owned(),
                status_code,
                tries: 1,
                message: said.to_owned(),
                code: None,
            });
            assert_eq!((failed.scope, failed.why.as_str()), (whose, said));
        }
        let unreached = MessagingError::NotReached("connection refused".to_owned());
        assert_eq!(FailedSend::of_telegram(&unreached).scope, Server);
    }

    #[test]
    fn only_a_recipients_refusal_names_them_and_every_message_that_goes_out_does() {
        let kept = |scope| {
            let failed = FailedSend {
                scope,
                why: "Why".to_owned(),
                code: None,
            };
            let kept = failed.outcome(ServerSendingChannel::Email, TO);
            assert_eq!((kept.succeeded, kept.scope), (false, scope));
            kept.recipient
        };
        assert_eq!(kept(Recipient).as_deref(), Some(TO));
        assert_eq!(kept(Server), None);
        assert_eq!(kept(Throttled), None);
        let went = went_out(ServerSendingChannel::Email, TO);
        assert_eq!(
            (went.succeeded, went.recipient.as_deref()),
            (true, Some(TO))
        );
    }
}
