//! What OneUptime keeps of an email it sent, or failed to send, as Node's `MailService`
//! keeps it: the project's Email Log row (`EmailLog`), the server's own email log row
//! (`ServerEmailLog`, as `ServerEmailLogRecorder` and `ServerEmailLogWriter` keep it), and
//! the status messages both say (`EmailStatusMessage`, `OnCallSentLine`).
//!
//! Everything here is a pure reading of an email and how it went: the rows are written by
//! [`crate::email_store`].

use serde_json::{Map, Value};

use crate::handlebars::is_js_space;

/// The most characters a status message's column holds (`MAX_EMAIL_STATUS_MESSAGE_LENGTH`,
/// `ColumnLength.LongText`), counted as JavaScript counts them (UTF-16 code units). The
/// database layer refuses a longer value rather than cutting it, so every message is
/// clipped to fit.
pub const MAX_EMAIL_STATUS_MESSAGE_LENGTH: usize = 500;

/// The most characters a short text column holds (`ColumnLength.ShortText`): an email's
/// template, as both logs keep it.
pub const SHORT_TEXT_LENGTH: usize = 100;

/// What a cut text ends with.
const ELLIPSIS: char = '\u{2026}';

/// That the email was not tracked once it went, in short (`EMAIL_DELIVERY_NOT_TRACKED_IN_SHORT`).
pub const EMAIL_DELIVERY_NOT_TRACKED_IN_SHORT: &str =
    "This does not mean the email was delivered. We do not track email delivery.";

/// That the email was not tracked once it went (`EMAIL_DELIVERY_NOT_TRACKED`).
pub const EMAIL_DELIVERY_NOT_TRACKED: &str = "This does not mean the email was delivered. We do not track email delivery. If the email was not delivered - it is likely due to the email address being invalid, user has blocked sending domain, or it could have landed in spam.";

/// What an email the mail service took says of itself (`EMAIL_SENT_STATUS_MESSAGE`).
pub const EMAIL_SENT_STATUS_MESSAGE: &str = "Email sent successfully. This does not mean the email was delivered. We do not track email delivery. If the email was not delivered - it is likely due to the email address being invalid, user has blocked sending domain, or it could have landed in spam.";

/// What comes before the mail service's answer when an email went without its images
/// (`EMAIL_SENT_WITHOUT_IMAGES_PREFIX`).
pub const EMAIL_SENT_WITHOUT_IMAGES_PREFIX: &str =
    "Email sent successfully without its images, which the mail service refused: ";

/// What an email without a reason of its own says when it went without its images.
const NO_REASON_GIVEN: &str = "it gave no reason";

/// The error a mail server that hung up gives (nodemailer's), and what is said of it
/// instead.
const UNEXPECTED_SOCKET_CLOSE: &str = "Unexpected socket close";

/// What an email says when its mail server hung up (`MailService.sendInternal`).
pub const EMAIL_UNEXPECTED_SOCKET_CLOSE_MESSAGE: &str = "Email failed to send. Unexpected socket close. This could mean various things, such as your SMTP server is unreachble, username and password is incorrect, your SMTP server is not configured to accept connections from this IP address, or TLS/SSL is not configured correctly, or ports are not configured correctly.";

/// What an email that failed without a message says.
pub const EMAIL_UNKNOWN_FAILURE_MESSAGE: &str = "Email failed to send. Unknown error.";

/// What a link is kept as in the server's email log (`SERVER_EMAIL_LOG_LINK`).
pub const SERVER_EMAIL_LOG_LINK: &str = "[link]";

/// What a run of letters and digits long enough to be a token is kept as
/// (`SERVER_EMAIL_LOG_REDACTED`).
pub const SERVER_EMAIL_LOG_REDACTED: &str = "[redacted]";

/// What a log line says in place of whom an email was for (`SERVER_EMAIL_LOG_RECIPIENT`).
pub const SERVER_EMAIL_LOG_RECIPIENT: &str = "[recipient]";

/// The fewest letters, digits, `_` and `-` in a row that may be a token.
const LONG_RUN_LENGTH: usize = 24;

/// What a status page subscription link's token is redacted to
/// (`StatusPageSubscriberUnsubscribe.REDACTED_TOKEN`).
pub const REDACTED_SUBSCRIPTION_TOKEN: &str = "[redacted]";

// ============================================================================
// Texts as JavaScript measures and cuts them
// ============================================================================

/// `text`'s length as JavaScript counts it: UTF-16 code units.
pub(crate) fn js_length(text: &str) -> usize {
    text.encode_utf16().count()
}

/// The first `units` UTF-16 code units of `text`, as JavaScript's `slice(0, units)` takes
/// them: half of an astral character it would cut through is written as Node's UTF-8
/// encoder writes a lone surrogate, U+FFFD.
pub(crate) fn js_slice(text: &str, units: usize) -> String {
    let mut taken = 0;
    let mut slice = String::new();
    for c in text.chars() {
        let width = c.len_utf16();
        if taken + width > units {
            if taken < units {
                slice.push('\u{FFFD}');
            }
            break;
        }
        slice.push(c);
        taken += width;
    }
    slice
}

/// Whether cutting `text` after `units` UTF-16 code units would cut an astral character
/// in two: whether the unit before the cut is a high surrogate.
fn cuts_a_pair(text: &str, units: usize) -> bool {
    units
        .checked_sub(1)
        .and_then(|before| text.encode_utf16().nth(before))
        .is_some_and(|unit| (0xD800..0xDC00).contains(&unit))
}

/// `text` as it is when it has at most `max_length` characters (UTF-16 code units), else
/// cut to end with an ellipsis, `max_length` characters in all - never between the two
/// halves of a surrogate pair (`EmailStatusMessage.clipText`).
pub fn clip_text(text: &str, max_length: usize) -> String {
    if js_length(text) <= max_length {
        return text.to_string();
    }
    let Some(mut cut) = max_length.checked_sub(1) else {
        return String::new();
    };
    if cuts_a_pair(text, cut) {
        cut -= 1;
    }
    let mut clipped = js_slice(text, cut)
        .trim_end_matches(is_js_space)
        .to_string();
    clipped.push(ELLIPSIS);
    clipped
}

// ============================================================================
// Status messages
// ============================================================================

/// A status message as its column holds it (`toEmailStatusMessage`).
pub fn to_email_status_message(message: &str) -> String {
    clip_text(message, MAX_EMAIL_STATUS_MESSAGE_LENGTH)
}

/// What the Email Log says of an email that went without its images, the mail service
/// having refused it with them (`getSentWithoutImagesStatusMessage`): `refusal` is the
/// service's answer. Both ends fit - that it went, and that delivery is not tracked -
/// and an answer too long to sit beside all of it sits beside its short form, cut if
/// it must be.
pub fn sent_without_images_status_message(refusal: &str) -> String {
    let trimmed = refusal.trim_matches(is_js_space);
    let answer = if trimmed.is_empty() {
        NO_REASON_GIVEN
    } else {
        trimmed
    };
    let sentence = if answer.ends_with(['.', '!', '?', ELLIPSIS]) {
        answer.to_string()
    } else {
        format!("{answer}.")
    };
    let whole =
        format!("{EMAIL_SENT_WITHOUT_IMAGES_PREFIX}{sentence} {EMAIL_DELIVERY_NOT_TRACKED}");
    if js_length(&whole) <= MAX_EMAIL_STATUS_MESSAGE_LENGTH {
        return whole;
    }
    let room = MAX_EMAIL_STATUS_MESSAGE_LENGTH
        - EMAIL_SENT_WITHOUT_IMAGES_PREFIX.len()
        - 1
        - EMAIL_DELIVERY_NOT_TRACKED_IN_SHORT.len();
    format!(
        "{EMAIL_SENT_WITHOUT_IMAGES_PREFIX}{} {EMAIL_DELIVERY_NOT_TRACKED_IN_SHORT}",
        clip_text(&sentence, room)
    )
}

/// What an email that went says of itself (`MailService.getSentStatusMessage`): with the
/// mail service's refusal of its images when it went without them.
pub fn sent_status_message(images_refused: Option<&str>) -> String {
    images_refused.map_or_else(
        || EMAIL_SENT_STATUS_MESSAGE.to_string(),
        sent_without_images_status_message,
    )
}

/// What an email that failed says of itself, as both logs and the on-call timeline keep
/// it (`MailService.sendInternal`): the error's message - in words of its own when the
/// mail server hung up, or when it has none - clipped to fit its column.
pub fn failure_status_message(error_message: &str) -> String {
    let message = match error_message {
        UNEXPECTED_SOCKET_CLOSE => EMAIL_UNEXPECTED_SOCKET_CLOSE_MESSAGE,
        "" => EMAIL_UNKNOWN_FAILURE_MESSAGE,
        message => message,
    };
    to_email_status_message(message)
}

// ============================================================================
// The project's Email Log
// ============================================================================

/// The subject a project's Email Log keeps (`MailService.getProjectLogSubject`), before
/// its credentials are redacted: the one its sender gave for the log, when it gave one
/// with more than spaces in it, else the one sent.
pub fn project_log_subject<'a>(subject: &'a str, project_log_subject: Option<&'a str>) -> &'a str {
    project_log_subject
        .filter(|logged| !logged.trim_matches(is_js_space).is_empty())
        .unwrap_or(subject)
}

/// Whether `text` at `at` holds a UUID as the subscription links write one: 8, 4, 4, 4
/// and 12 hexadecimal digits, in either case.
fn is_uuid_at(text: &[u8], at: usize) -> bool {
    let Some(candidate) = text.get(at..at + 36) else {
        return false;
    };
    candidate.iter().enumerate().all(|(index, byte)| {
        if matches!(index, 8 | 13 | 18 | 23) {
            *byte == b'-'
        } else {
            byte.is_ascii_hexdigit()
        }
    })
}

/// How many hexadecimal digits `text` holds from `at`, up to `most`.
fn hex_run(text: &[u8], at: usize, most: usize) -> usize {
    text.get(at..)
        .unwrap_or_default()
        .iter()
        .take(most)
        .take_while(|byte| byte.is_ascii_hexdigit())
        .count()
}

/// `text` with every match of a subscription link's credential replaced: at each place
/// one of `routes` and a UUID begin, `token` says where the part that is kept ends and
/// how long the credential after it is, when there is one.
fn redact_after(
    text: &str,
    routes: &[&str],
    token: impl Fn(&[u8], usize) -> Option<(usize, usize)>,
    kept_with: &str,
) -> String {
    let bytes = text.as_bytes();
    let mut redacted = String::with_capacity(text.len());
    let mut written = 0;
    let mut at = 0;
    while at < bytes.len() {
        let found = routes.iter().find_map(|route| {
            let after_route = at + route.len();
            (bytes.get(at..after_route) == Some(route.as_bytes()) && is_uuid_at(bytes, after_route))
                .then(|| token(bytes, after_route + 36))
                .flatten()
        });
        match found {
            Some((kept_end, credential_length)) => {
                redacted.push_str(&text[written..kept_end]);
                redacted.push_str(kept_with);
                written = kept_end + credential_length;
                at = written;
            }
            None => at += 1,
        }
    }
    redacted.push_str(&text[written..]);
    redacted
}

/// `text` with the token of every status page subscription link in it redacted
/// (`StatusPageSubscriberUnsubscribe.redactCredentials`): the unsubscribe and manage
/// links' `{id}-{64 hex}` become `{id}-[redacted]`, and a confirmation link's
/// `verification-token=` code `[redacted]`. For every copy of a message kept where others
/// than its recipient read it: the project's Email Log keeps the subject so.
pub fn redact_subscription_credentials(text: &str) -> String {
    let links = redact_after(
        text,
        &["/unsubscribe/", "/update-subscription/"],
        |bytes, after_id| {
            (bytes.get(after_id) == Some(&b'-') && hex_run(bytes, after_id + 1, 64) == 64)
                .then_some((after_id, 65))
        },
        "-[redacted]",
    );
    const QUERY: &str = "?verification-token=";
    redact_after(
        &links,
        &["/confirm-subscription/"],
        |bytes, after_id| {
            let code_at = after_id + QUERY.len();
            let code = hex_run(bytes, code_at, 64);
            (bytes.get(after_id..code_at) == Some(QUERY.as_bytes()) && code > 0)
                .then_some((code_at, code))
        },
        REDACTED_SUBSCRIPTION_TOKEN,
    )
}

/// How an email went, as both logs write it (`MailStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MailStatus {
    /// The mail service took it.
    Success,
    /// It was not sent.
    Error,
}

impl MailStatus {
    /// The status as Node writes it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Success => "Success",
            Self::Error => "Error",
        }
    }
}

/// The records an email is about, as its Email Log row names them (the ids
/// `MailService.send` is given).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EmailAbout {
    /// The project's mail server it went through (`projectSmtpConfigId`).
    pub project_smtp_config_id: Option<String>,
    /// `incidentId`.
    pub incident_id: Option<String>,
    /// `alertId`.
    pub alert_id: Option<String>,
    /// `monitorId`.
    pub monitor_id: Option<String>,
    /// `scheduledMaintenanceId`.
    pub scheduled_maintenance_id: Option<String>,
    /// `statusPageId`.
    pub status_page_id: Option<String>,
    /// `statusPageAnnouncementId`.
    pub status_page_announcement_id: Option<String>,
    /// `userId`.
    pub user_id: Option<String>,
    /// `teamId`.
    pub team_id: Option<String>,
    /// `onCallDutyPolicyId` (`onCallPolicyId`).
    pub on_call_duty_policy_id: Option<String>,
    /// `onCallDutyPolicyEscalationRuleId` (`onCallPolicyEscalationRuleId`).
    pub on_call_duty_policy_escalation_rule_id: Option<String>,
    /// `onCallDutyPolicyScheduleId` (`onCallScheduleId`).
    pub on_call_duty_policy_schedule_id: Option<String>,
    /// The on-call page's notification it was sent for (`userOnCallLogTimelineId`).
    pub user_on_call_log_timeline_id: Option<String>,
}

/// A project's Email Log row for an email (`EmailLog`), as `MailService.sendInternal`
/// fills it in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmailLogRow {
    /// `projectId`.
    pub project_id: String,
    /// Whom it was for (`toEmail`).
    pub to_email: String,
    /// Whom it was from (`fromEmail`), once known.
    pub from_email: Option<String>,
    /// Its subject, as the log keeps it ([`project_log_subject`], redacted).
    pub subject: String,
    /// Its template (`templateType`), as a short text column holds it.
    pub template_type: Option<String>,
    /// How it went.
    pub status: MailStatus,
    /// What was said of it.
    pub status_message: String,
    /// The id the server's own mail service gave it (`providerMessageId`).
    pub provider_message_id: Option<String>,
    /// The records it is about.
    pub about: EmailAbout,
}

impl EmailLogRow {
    /// The row of an email to `to_email` for `project_id`, about `about`, before it is
    /// sent: its subject as the log keeps it, its template as its column holds it.
    pub fn new(
        project_id: &str,
        to_email: &str,
        subject: &str,
        logged_subject: Option<&str>,
        template_type: Option<&str>,
        about: EmailAbout,
    ) -> Self {
        Self {
            project_id: project_id.to_string(),
            to_email: to_email.to_string(),
            from_email: None,
            subject: redact_subscription_credentials(project_log_subject(subject, logged_subject)),
            template_type: short_text(template_type),
            status: MailStatus::Error,
            status_message: String::new(),
            provider_message_id: None,
            about,
        }
    }

    /// The row as `EmailLogService.create` is given it: only what is set.
    pub fn to_row(&self) -> Map<String, Value> {
        let mut row = Map::new();
        let mut put = |name: &str, value: Option<&String>| {
            if let Some(value) = value {
                row.insert(name.to_string(), Value::String(value.clone()));
            }
        };
        let about = &self.about;
        put("projectId", Some(&self.project_id));
        put("toEmail", Some(&self.to_email));
        put("subject", Some(&self.subject));
        put("templateType", self.template_type.as_ref());
        put("projectSmtpConfigId", about.project_smtp_config_id.as_ref());
        put("incidentId", about.incident_id.as_ref());
        put("alertId", about.alert_id.as_ref());
        put("monitorId", about.monitor_id.as_ref());
        put(
            "scheduledMaintenanceId",
            about.scheduled_maintenance_id.as_ref(),
        );
        put("statusPageId", about.status_page_id.as_ref());
        put(
            "statusPageAnnouncementId",
            about.status_page_announcement_id.as_ref(),
        );
        put("userId", about.user_id.as_ref());
        put("teamId", about.team_id.as_ref());
        put("onCallDutyPolicyId", about.on_call_duty_policy_id.as_ref());
        put(
            "onCallDutyPolicyEscalationRuleId",
            about.on_call_duty_policy_escalation_rule_id.as_ref(),
        );
        put(
            "onCallDutyPolicyScheduleId",
            about.on_call_duty_policy_schedule_id.as_ref(),
        );
        put(
            "userOnCallLogTimelineId",
            about.user_on_call_log_timeline_id.as_ref(),
        );
        put("fromEmail", self.from_email.as_ref());
        put("statusMessage", Some(&self.status_message));
        put("providerMessageId", self.provider_message_id.as_ref());
        row.insert(
            "status".to_string(),
            Value::String(self.status.as_str().to_string()),
        );
        row
    }
}

/// A template's name as a short text column holds it, when it has one
/// (`templateType.slice(0, ColumnLength.ShortText)`).
fn short_text(value: Option<&str>) -> Option<String> {
    value
        .filter(|value| !value.is_empty())
        .map(|value| js_slice(value, SHORT_TEXT_LENGTH))
}

// ============================================================================
// The server's own email log
// ============================================================================

/// What the server's email log is told of an email (`ServerEmailLogFacts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerEmailLogFacts {
    /// Whether it went through the server's own email settings.
    pub is_server_settings: bool,
    /// Whom it was for.
    pub to_email: String,
    /// The subject sent, once rendered; the one asked for before.
    pub subject: Option<String>,
    /// Its template.
    pub template_type: Option<String>,
    /// The project it is for.
    pub project_id: Option<String>,
    /// Whether it went.
    pub is_sent: bool,
    /// The mail service's answer, or why nothing was sent.
    pub status_message: Option<String>,
}

/// Whether the server's email log keeps a row for an email (`ServerEmailLogRecorder.isKept`):
/// one through the server's own settings that belongs to no project, sent or not, and one
/// of a project's those settings failed to send.
pub fn is_kept_in_server_email_log(
    is_server_settings: bool,
    has_project: bool,
    is_sent: bool,
) -> bool {
    is_server_settings && (!has_project || !is_sent)
}

/// Whether `c` is a word character to a JavaScript `\b` (no `u` flag): `[A-Za-z0-9_]`.
fn is_js_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// Whether `c` may be in a link after its start (`[^\s<>"'()]`).
fn is_link_character(c: char) -> bool {
    !(is_js_space(c) || matches!(c, '<' | '>' | '"' | '\'' | '(' | ')'))
}

/// How long the link that starts `text` is, in bytes, when one does: a scheme and `://`,
/// or `www.` in any case, then at least one character of a link.
fn link_length(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let tail_from = |start: usize| -> Option<usize> {
        let tail = text.get(start..)?;
        let length: usize = tail
            .chars()
            .take_while(|c| is_link_character(*c))
            .map(char::len_utf8)
            .sum();
        (length > 0).then_some(start + length)
    };
    let scheme = bytes
        .first()
        .filter(|b| b.is_ascii_alphabetic())
        .and_then(|_| {
            let run = bytes
                .iter()
                .skip(1)
                .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'.' | b'-'))
                .count();
            let after = 1 + run;
            (bytes.get(after..after + 3) == Some(b"://".as_slice()))
                .then(|| tail_from(after + 3))
                .flatten()
        });
    scheme.or_else(|| {
        bytes
            .get(..4)
            .filter(|start| start.eq_ignore_ascii_case(b"www."))
            .and_then(|_| tail_from(4))
    })
}

/// `text` with every link (`LINK_PATTERN`) replaced by [`SERVER_EMAIL_LOG_LINK`].
fn replace_links(text: &str) -> String {
    let mut replaced = String::with_capacity(text.len());
    let mut previous: Option<char> = None;
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let at_boundary = is_js_word(c) && !previous.is_some_and(is_js_word);
        match link_length(rest).filter(|_| at_boundary) {
            Some(length) => {
                replaced.push_str(SERVER_EMAIL_LOG_LINK);
                previous = rest[..length].chars().next_back();
                rest = &rest[length..];
            }
            None => {
                replaced.push(c);
                previous = Some(c);
                rest = &rest[c.len_utf8()..];
            }
        }
    }
    replaced
}

/// `text` with every run of [`LONG_RUN_LENGTH`] or more letters, digits, `_` and `-` that
/// mixes digits and letters replaced by [`SERVER_EMAIL_LOG_REDACTED`]: a long run with no
/// digit, or no letter, is a word or a number, and stays.
fn replace_long_runs(text: &str) -> String {
    let in_run = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    let mut replaced = String::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        let run_length = rest.find(|c: char| !in_run(c)).unwrap_or(rest.len());
        let (run, after) = rest.split_at(run_length);
        let is_token = run.len() >= LONG_RUN_LENGTH
            && run.bytes().any(|b| b.is_ascii_digit())
            && run.bytes().any(|b| b.is_ascii_alphabetic());
        replaced.push_str(if is_token {
            SERVER_EMAIL_LOG_REDACTED
        } else {
            run
        });
        let other_length = after.find(in_run).unwrap_or(after.len());
        replaced.push_str(&after[..other_length]);
        rest = &after[other_length..];
    }
    replaced
}

/// A subject or an answer as the server's email log keeps it
/// (`ServerEmailLogRecorder.scrub`): links and tokens taken out, trimmed, and no longer
/// than its column; `None` when nothing is left.
pub fn scrub_for_server_email_log(text: Option<&str>) -> Option<String> {
    let text = text.filter(|text| !text.is_empty())?;
    let scrubbed = replace_long_runs(&replace_links(text));
    let scrubbed = scrubbed.trim_matches(is_js_space);
    (!scrubbed.is_empty()).then(|| clip_text(scrubbed, MAX_EMAIL_STATUS_MESSAGE_LENGTH))
}

/// A line about an email with whom it was for taken out
/// (`ServerEmailLogRecorder.withoutRecipient`): `to_email` as `Email` holds it, trimmed
/// and lowercased.
pub fn without_recipient(text: &str, to_email: &str) -> String {
    if to_email.is_empty() {
        return text.to_string();
    }
    text.replace(to_email, SERVER_EMAIL_LOG_RECIPIENT)
        .replace(&to_email.to_lowercase(), SERVER_EMAIL_LOG_RECIPIENT)
}

/// The server's email log row for an email (`ServerEmailLogWriter.toRow`): whom it was
/// for and how it went, its subject only when it belongs to no project (a project's
/// subject is the project's: its own Email Log keeps it), its template, the scrubbed
/// answer, and its project.
pub fn server_email_log_row(facts: &ServerEmailLogFacts) -> Map<String, Value> {
    let mut row = Map::new();
    row.insert("toEmail".to_string(), Value::String(facts.to_email.clone()));
    let status = if facts.is_sent {
        MailStatus::Success
    } else {
        MailStatus::Error
    };
    row.insert(
        "status".to_string(),
        Value::String(status.as_str().to_string()),
    );
    let subject = facts
        .project_id
        .is_none()
        .then(|| scrub_for_server_email_log(facts.subject.as_deref()))
        .flatten();
    let fields = [
        ("subject", subject),
        ("templateType", short_text(facts.template_type.as_deref())),
        (
            "statusMessage",
            scrub_for_server_email_log(facts.status_message.as_deref()),
        ),
        ("projectId", facts.project_id.clone()),
    ];
    for (name, value) in fields {
        if let Some(value) = value {
            row.insert(name.to_string(), Value::String(value));
        }
    }
    row
}
