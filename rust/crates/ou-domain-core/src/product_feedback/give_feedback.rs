//! Give feedback, emailed to the team that reads it (Node's
//! `Server/Utils/GiveFeedbackEmail.ts`, issue #8893), and where it goes
//! (`GiveFeedbackDestination` in `Types/ProductFeedback/ProductFeedback.ts`,
//! and the Give feedback item of `Types/HelpAndSupport/HelpAndSupport.ts`,
//! #10865).
//!
//! Give feedback is a message: the person writes to someone and wants an
//! answer. Once the answer is kept, it is emailed - with the person's name and
//! email address, their project, the page as a route with no ids and the
//! version - to:
//!
//! - the OneUptime team at support@oneuptime.com, on OneUptime Cloud;
//! - a self-hosted server's admins at its Admin Notification Email, through
//!   the server's own mail settings, never to OneUptime;
//! - nobody, on a self-hosted server with no Admin Notification Email: the
//!   answer is in Admin Dashboard > Feedback, as every answer is;
//! - an address of the server's own, where a master admin sent Give feedback
//!   there (Admin Dashboard > Settings > Help and Support, an Enterprise
//!   Edition feature), while the server can send email. Where it opens a page
//!   of the server's own, or is hidden, nothing is emailed.
//!
//! The person is copied and a reply goes to them, only at the address they
//! proved is theirs. Giving feedback never waits for any of this: the route
//! keeps the answer, decides what will be sent, answers, and only then sends
//! it. A person can have [`GIVE_FEEDBACK_EMAILS_PER_PERSON_PER_HOUR`] emailed
//! an hour and the server [`GIVE_FEEDBACK_EMAILS_PER_SERVER_PER_HOUR`]: past
//! either, the answer is still kept, just not emailed, and the Dashboard is
//! told so.

use crate::product_feedback::rate_limit::RateLimit;
use crate::product_feedback::rules::GiveFeedbackCategory;
use ou_config::js;
use ou_notifications::email_address::{is_valid_email_address, to_mailbox_address};
use ou_notifications::email_service::OutgoingEmail;
use ou_notifications::email_templates::EmailEnvelope;
use percent_encoding::percent_decode_str;
use serde_json::{Map, Value};

/// OneUptime's support address, where Give feedback goes on OneUptime Cloud
/// (`ONEUPTIME_SUPPORT_EMAIL`).
pub const ONEUPTIME_SUPPORT_EMAIL: &str = "support@oneuptime.com";
/// How many Give feedback one person has emailed an hour.
pub const GIVE_FEEDBACK_EMAILS_PER_PERSON_PER_HOUR: usize = 5;
/// How many Give feedback the server emails an hour, from everyone together.
pub const GIVE_FEEDBACK_EMAILS_PER_SERVER_PER_HOUR: usize = 200;
/// How much of the first line the subject shows.
pub const GIVE_FEEDBACK_SUBJECT_SUMMARY_LENGTH: usize = 80;
/// The template it is written with (`EmailTemplateType.GiveFeedback`).
pub const GIVE_FEEDBACK_TEMPLATE: &str = "GiveFeedback.hbs";
/// What a Give feedback posted where the server does not take one is told
/// (`GIVE_FEEDBACK_NOT_TAKEN_MESSAGE`).
pub const GIVE_FEEDBACK_NOT_TAKEN_MESSAGE: &str =
    "This server does not take Give feedback here. Open Help to see where to send it.";

const HOUR_MS: i64 = 60 * 60 * 1000;
/// The longest link Help and Support keeps (`HELP_LINK_MAX_LENGTH`).
const HELP_LINK_MAX_LENGTH: usize = 2000;
/// The one key the server's counter counts under.
const SERVER_KEY: &str = "server";

// ---------------------------------------------------------------------------
// Where a master admin sent it (Help and Support's Give feedback item)
// ---------------------------------------------------------------------------

/// Where Help and Support sends Give feedback (`HelpChoice`, the choices of
/// `HelpItem.GiveFeedback`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HelpChoice {
    /// Where it always went.
    Default,
    /// An address of the server's own.
    Email,
    /// A page of the server's own.
    Link,
    /// Not offered at all.
    Hidden,
}

/// The Give feedback item of Help and Support (`HelpItemSetting`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GiveFeedbackSetting {
    /// The choice.
    pub choice: HelpChoice,
    /// The address or the link an Email or a Link choice needs.
    pub value: Option<String>,
}

impl Default for GiveFeedbackSetting {
    fn default() -> Self {
        Self {
            choice: HelpChoice::Default,
            value: None,
        }
    }
}

/// C0 and C1 control characters (`hasControlCharacter`, no line break allowed).
fn has_control_character(value: &str) -> bool {
    value
        .chars()
        .any(|c| c < '\u{20}' || ('\u{7f}'..='\u{9f}').contains(&c))
}

/// Characters an address or a link never holds as they are: white space,
/// quotes, angle brackets, a backtick and a backslash.
fn has_unsafe_character(value: &str) -> bool {
    value
        .chars()
        .any(|c| js::is_whitespace(c) || matches!(c, '"' | '\'' | '<' | '>' | '`' | '\\'))
}

/// Whether `value` is an address people can write to (`getHelpEmailProblem`
/// is null): one valid address, without a name, angle brackets, spaces or
/// control characters.
pub fn is_help_email(value: &str) -> bool {
    let address = js::trim(value);
    !address.is_empty()
        && !has_unsafe_character(address)
        && !has_control_character(address)
        && is_valid_email_address(address)
}

/// `decodeURIComponent`: none for an escape that is not one, or bytes that are
/// no UTF-8.
fn decode_uri_component(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let pair = bytes.get(index + 1..index + 3)?;
            if !pair.iter().all(u8::is_ascii_hexdigit) {
                return None;
            }
            index += 3;
        } else {
            index += 1;
        }
    }
    percent_decode_str(value)
        .decode_utf8()
        .ok()
        .map(|decoded| decoded.into_owned())
}

/// Whether a `mailto:` link names addresses only (`getMailtoAddresses`).
fn is_mailto_of_addresses(link: &str) -> bool {
    let without_scheme = link.get("mailto:".len()..).unwrap_or_default();
    let before_query = without_scheme.split('?').next().unwrap_or_default();
    decode_uri_component(before_query).is_some_and(|decoded| decoded.split(',').all(is_help_email))
}

/// Whether `value` is a link Help and Support may show (`isSafeHelpLink`): a
/// whole https, http or mailto link, written with its scheme, with no white
/// space, quotes, angle brackets, backslash or control characters, no name
/// and password before its host, and at most 2000 long. Every other scheme -
/// `javascript:`, `data:` - is refused.
pub fn is_safe_help_link(value: &str) -> bool {
    let link = js::trim(value);
    if link.is_empty() || js::utf16_len(link) > HELP_LINK_MAX_LENGTH {
        return false;
    }
    let Ok(url) = url::Url::parse(link) else {
        return false;
    };
    let scheme = url.scheme().to_ascii_lowercase();
    if !matches!(scheme.as_str(), "https" | "http" | "mailto") {
        return false;
    }
    if has_unsafe_character(link) || has_control_character(link) {
        return false;
    }
    let lower = link.to_ascii_lowercase();
    let is_whole = if lower.starts_with("mailto:") {
        true
    } else {
        ["https://", "http://"].iter().any(|prefix| {
            lower
                .strip_prefix(prefix)
                .and_then(|rest| rest.chars().next())
                .is_some_and(|first| !matches!(first, '/' | '?' | '#'))
        })
    };
    if !is_whole {
        return false;
    }
    if scheme == "mailto" {
        return is_mailto_of_addresses(link);
    }
    url.host_str().is_some_and(|host| !host.is_empty())
        && url.username().is_empty()
        && url.password().is_none()
}

/// Help and Support's Give feedback item as the server keeps it
/// (`readHelpAndSupportSettings(helpAndSupport).giveFeedback`): a choice the
/// item does not have, or a value its choice would refuse - an unsafe link or
/// an address that is no address written straight into the database - reads
/// as the default.
pub fn read_give_feedback_setting(help_and_support: Option<&Value>) -> GiveFeedbackSetting {
    let entry = help_and_support
        .and_then(Value::as_object)
        .and_then(|stored| stored.get("giveFeedback"))
        .and_then(Value::as_object);
    let Some(entry) = entry else {
        return GiveFeedbackSetting::default();
    };
    let value = entry.get("value").and_then(Value::as_str);
    match entry.get("choice").and_then(Value::as_str) {
        Some("default") => GiveFeedbackSetting::default(),
        Some("hidden") => GiveFeedbackSetting {
            choice: HelpChoice::Hidden,
            value: None,
        },
        Some("email") => match value.filter(|value| is_help_email(value)) {
            Some(address) => GiveFeedbackSetting {
                choice: HelpChoice::Email,
                value: Some(js::trim(address).to_lowercase()),
            },
            None => GiveFeedbackSetting::default(),
        },
        Some("link") => match value.filter(|value| is_safe_help_link(value)) {
            Some(link) => GiveFeedbackSetting {
                choice: HelpChoice::Link,
                value: Some(js::trim(link).to_string()),
            },
            None => GiveFeedbackSetting::default(),
        },
        _ => GiveFeedbackSetting::default(),
    }
}

// ---------------------------------------------------------------------------
// Where it goes
// ---------------------------------------------------------------------------

/// Where Give feedback goes, as the server decides it and tells the
/// Dashboard (`GiveFeedbackDestination`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GiveFeedbackDestination {
    /// OneUptime Cloud: emailed to the OneUptime team.
    OneUptimeTeam,
    /// A self-hosted server with an Admin Notification Email: emailed there.
    ServerAdminsByEmail,
    /// A self-hosted server with none: kept for its admins, nothing leaves the server.
    ServerAdmins,
    /// An address of the server's own its admins chose: emailed there.
    SupportTeamByEmail,
    /// A page of the server's own its admins chose: opened instead.
    SupportPage,
}

impl GiveFeedbackDestination {
    /// As the settings say it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OneUptimeTeam => "oneuptime_team",
            Self::ServerAdminsByEmail => "server_admins_by_email",
            Self::ServerAdmins => "server_admins",
            Self::SupportTeamByEmail => "support_team_by_email",
            Self::SupportPage => "support_page",
        }
    }

    /// Whether Give feedback is emailed from here (`isGiveFeedbackEmailed`).
    pub const fn is_emailed(self) -> bool {
        !matches!(self, Self::ServerAdmins | Self::SupportPage)
    }
}

/// This server's feedback settings, read together (`ServerFeedbackSettings`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerFeedbackSettings {
    /// Whether it asks people at all (`!GlobalConfig.disableProductFeedback`).
    pub is_on: bool,
    /// Its Admin Notification Email.
    pub admin_notification_email: Option<String>,
    /// Where a master admin sent Give feedback (the default off the
    /// Enterprise Edition, or while its Help and Support is not active).
    pub give_feedback: GiveFeedbackSetting,
    /// Whether the server can send email: read only where Give feedback goes
    /// to an address of the server's own, the one place it matters.
    pub can_send_email: bool,
}

/// Where Give feedback goes (`getGiveFeedbackDestination`): where a master
/// admin sent it, and otherwise as it always went.
pub fn destination(
    is_oneuptime_cloud: bool,
    admin_notification_email: Option<&str>,
    give_feedback: &GiveFeedbackSetting,
) -> GiveFeedbackDestination {
    match give_feedback.choice {
        HelpChoice::Email => return GiveFeedbackDestination::SupportTeamByEmail,
        HelpChoice::Link => return GiveFeedbackDestination::SupportPage,
        HelpChoice::Default | HelpChoice::Hidden => {}
    }
    if is_oneuptime_cloud {
        return GiveFeedbackDestination::OneUptimeTeam;
    }
    if js::trim(admin_notification_email.unwrap_or_default()).is_empty() {
        GiveFeedbackDestination::ServerAdmins
    } else {
        GiveFeedbackDestination::ServerAdminsByEmail
    }
}

/// Whether Give feedback is offered at all (`isGiveFeedbackOffered`): not
/// where a master admin hid it, and not where it would go to an address of
/// the server's own that the server cannot send email to.
pub fn is_offered(give_feedback: &GiveFeedbackSetting, can_send_email: bool) -> bool {
    match give_feedback.choice {
        HelpChoice::Hidden => false,
        HelpChoice::Email => can_send_email,
        HelpChoice::Default | HelpChoice::Link => true,
    }
}

/// Where Give feedback goes on this server, and the address it is emailed to
/// (`GiveFeedbackEmail.getDestination`): nowhere at all where it is not
/// offered, so nothing is promised that cannot be kept.
pub fn delivery_address(
    settings: &ServerFeedbackSettings,
    is_oneuptime_cloud: bool,
) -> (GiveFeedbackDestination, Option<String>) {
    let goes_to = destination(
        is_oneuptime_cloud,
        settings.admin_notification_email.as_deref(),
        &settings.give_feedback,
    );
    if !is_offered(&settings.give_feedback, settings.can_send_email) {
        return (goes_to, None);
    }
    let to = match goes_to {
        GiveFeedbackDestination::OneUptimeTeam => Some(ONEUPTIME_SUPPORT_EMAIL.to_string()),
        GiveFeedbackDestination::SupportTeamByEmail => settings
            .give_feedback
            .value
            .as_deref()
            .and_then(to_mailbox_address),
        GiveFeedbackDestination::ServerAdminsByEmail => settings
            .admin_notification_email
            .as_deref()
            .and_then(to_mailbox_address),
        GiveFeedbackDestination::ServerAdmins | GiveFeedbackDestination::SupportPage => None,
    };
    (goes_to, to)
}

// ---------------------------------------------------------------------------
// The email
// ---------------------------------------------------------------------------

/// Who wrote it, as the server read them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Person {
    /// Their name, or "".
    pub name: String,
    /// Their address.
    pub email: String,
    /// Whether they proved it is theirs: only then are they copied and replied to.
    pub is_email_verified: bool,
}

/// What will be emailed, once the Dashboard has its answer
/// (`GiveFeedbackDelivery` with its `GiveFeedbackEmailData`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Delivery {
    /// The team's address.
    pub to: String,
    /// What it is about.
    pub category: GiveFeedbackCategory,
    /// What they wrote.
    pub details: String,
    /// The page, as a route with no ids.
    pub page: String,
    /// The product version.
    pub version: String,
    /// Who wrote it.
    pub person: Person,
    /// The project they gave it from, when they are its member: named when sent.
    pub project_id: Option<String>,
}

impl Delivery {
    /// The address a copy is on its way to (`getReceipt`'s `copyTo`): the
    /// person's, where they proved it.
    pub fn copy_to(&self) -> Option<&str> {
        self.person
            .is_email_verified
            .then_some(self.person.email.as_str())
    }
}

/// The two hourly counts of what is emailed: one person's, and the server's.
#[derive(Debug)]
pub struct GiveFeedbackLimits {
    per_person: RateLimit,
    per_server: RateLimit,
}

impl Default for GiveFeedbackLimits {
    fn default() -> Self {
        Self {
            per_person: RateLimit::new(
                GIVE_FEEDBACK_EMAILS_PER_PERSON_PER_HOUR,
                HOUR_MS,
                crate::product_feedback::rate_limit::PRODUCT_FEEDBACK_RATE_MAX_PEOPLE,
            ),
            per_server: RateLimit::new(GIVE_FEEDBACK_EMAILS_PER_SERVER_PER_HOUR, HOUR_MS, 1),
        }
    }
}

impl GiveFeedbackLimits {
    /// Whether one more may be emailed for `user_id` now, counting it: the
    /// person's count first, then the server's. Past either, it says why in
    /// the log.
    pub fn take(&self, user_id: &str, now_ms: i64) -> bool {
        if !self.per_person.take(user_id, now_ms) {
            tracing::warn!(
                "Give feedback was kept but not emailed: this person has had the most emailed this hour."
            );
            return false;
        }
        if !self.per_server.take(SERVER_KEY, now_ms) {
            tracing::warn!(
                "Give feedback was kept but not emailed: this server has emailed the most it may this hour."
            );
            return false;
        }
        true
    }
}

/// Splits at each line break (`\r\n`, `\r` or `\n`).
fn lines(text: &str) -> impl Iterator<Item = &str> {
    text.split("\r\n").flat_map(|part| part.split(['\r', '\n']))
}

/// The subject the team's inbox lists it by (`getGiveFeedbackSubject`): what it
/// is about, and the start of its first line - "Feedback (Something's broken):
/// The SLO page shows no budget". Nothing in it but words: every control
/// character a space, so nothing a person types can start a new header.
pub fn subject(category: GiveFeedbackCategory, details: &str) -> String {
    let first_line = lines(details)
        .map(|line| {
            let spaced: String = line
                .chars()
                .map(|c| {
                    if c < '\u{20}' || c == '\u{7f}' {
                        ' '
                    } else {
                        c
                    }
                })
                .collect();
            js::trim(&spaced).to_string()
        })
        .find(|line| !line.is_empty())
        .unwrap_or_default();
    let summary = if js::utf16_len(&first_line) > GIVE_FEEDBACK_SUBJECT_SUMMARY_LENGTH {
        let cut = js::substring(&first_line, GIVE_FEEDBACK_SUBJECT_SUMMARY_LENGTH - 1);
        format!("{}…", cut.trim_end_matches(js::is_whitespace))
    } else {
        first_line
    };
    let prefix = format!("Feedback ({})", category.title());
    if summary.is_empty() {
        prefix
    } else {
        format!("{prefix}: {summary}")
    }
}

/// Text as HTML (`SafeHtml.escape`).
fn escape_html(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            other => escaped.push(other),
        }
    }
    escaped
}

/// What the person wrote, as HTML (`getGiveFeedbackMessageHtml`): each line
/// escaped, a `<br/>` between lines, and no other markup.
pub fn message_html(details: &str) -> String {
    lines(details)
        .map(escape_html)
        .collect::<Vec<_>>()
        .join("<br/>")
}

/// The email itself (`buildGiveFeedbackEmail`): to the team, the person copied
/// and replied to where they proved their address, its subject sent as
/// written, never compiled.
pub fn email(delivery: &Delivery, project: Option<(&str, &str)>) -> OutgoingEmail {
    let person = &delivery.person;
    let person_email = to_mailbox_address(&person.email);
    let person_name = match js::trim(&person.name) {
        "" => person.email.clone(),
        name => name.to_string(),
    };
    let category = delivery.category.title();
    let copy_to = person_email.filter(|_| person.is_email_verified);
    let project_name = project.map(|(_, name)| name).unwrap_or_default();
    let preheader: Vec<&str> = [category, person_name.as_str(), project_name]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect();
    let mut vars = Map::new();
    let mut put = |name: &str, value: String| {
        vars.insert(name.to_string(), Value::String(value));
    };
    put("title", format!("Feedback from {person_name}"));
    put("preheader", preheader.join(" · "));
    put("category", category.to_string());
    put("messageHtml", message_html(&delivery.details));
    put("personName", js::trim(&person.name).to_string());
    put("personEmail", person.email.clone());
    put("projectName", project_name.to_string());
    put(
        "projectId",
        project.map(|(id, _)| id).unwrap_or_default().to_string(),
    );
    put("page", delivery.page.clone());
    put("version", delivery.version.clone());
    OutgoingEmail {
        to_email: delivery.to.clone(),
        envelope: EmailEnvelope {
            subject: subject(delivery.category, &delivery.details),
            is_subject_literal: true,
            template_type: Some(GIVE_FEEDBACK_TEMPLATE.to_string()),
            vars,
            ..EmailEnvelope::default()
        },
        cc_emails: copy_to.iter().cloned().collect(),
        reply_to_email: copy_to,
        ..OutgoingEmail::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn settings(admin: Option<&str>, give_feedback: GiveFeedbackSetting) -> ServerFeedbackSettings {
        ServerFeedbackSettings {
            is_on: true,
            admin_notification_email: admin.map(str::to_string),
            give_feedback,
            can_send_email: true,
        }
    }

    fn chosen(choice: HelpChoice, value: Option<&str>) -> GiveFeedbackSetting {
        GiveFeedbackSetting {
            choice,
            value: value.map(str::to_string),
        }
    }

    #[test]
    fn give_feedback_goes_where_the_server_says() {
        let default = GiveFeedbackSetting::default();
        for admin in [None, Some(""), Some("ops@acme.test")] {
            assert_eq!(
                destination(true, admin, &default),
                GiveFeedbackDestination::OneUptimeTeam
            );
        }
        assert_eq!(
            destination(false, Some("ops@acme.test"), &default),
            GiveFeedbackDestination::ServerAdminsByEmail
        );
        for admin in [None, Some(""), Some("   ")] {
            assert_eq!(
                destination(false, admin, &default),
                GiveFeedbackDestination::ServerAdmins
            );
        }
        let email = chosen(HelpChoice::Email, Some("support-team@acme.test"));
        assert_eq!(
            destination(true, None, &email),
            GiveFeedbackDestination::SupportTeamByEmail
        );
        let link = chosen(HelpChoice::Link, Some("https://desk.acme.test/feedback"));
        assert_eq!(
            destination(false, Some("ops@acme.test"), &link),
            GiveFeedbackDestination::SupportPage
        );
        assert!(GiveFeedbackDestination::OneUptimeTeam.is_emailed());
        assert!(GiveFeedbackDestination::ServerAdminsByEmail.is_emailed());
        assert!(GiveFeedbackDestination::SupportTeamByEmail.is_emailed());
        assert!(!GiveFeedbackDestination::ServerAdmins.is_emailed());
        assert!(!GiveFeedbackDestination::SupportPage.is_emailed());
    }

    #[test]
    fn it_is_emailed_to_the_address_of_where_it_goes_and_only_while_it_is_offered() {
        let default = GiveFeedbackSetting::default();
        assert_eq!(
            delivery_address(&settings(Some("ops@oneuptime.test"), default.clone()), true).1,
            Some(ONEUPTIME_SUPPORT_EMAIL.to_string())
        );
        assert_eq!(
            delivery_address(&settings(Some("Ops@Acme.test"), default.clone()), false),
            (
                GiveFeedbackDestination::ServerAdminsByEmail,
                Some("ops@acme.test".to_string())
            )
        );
        // An admin address that is not one mailbox is none.
        assert_eq!(
            delivery_address(
                &settings(Some("a@acme.test, b@acme.test"), default.clone()),
                false
            )
            .1,
            None
        );
        assert_eq!(
            delivery_address(&settings(None, default.clone()), false),
            (GiveFeedbackDestination::ServerAdmins, None)
        );
        let email = chosen(HelpChoice::Email, Some("support-team@acme.test"));
        assert_eq!(
            delivery_address(&settings(Some("ops@acme.test"), email.clone()), false).1,
            Some("support-team@acme.test".to_string())
        );
        let mut cannot_send = settings(None, email);
        cannot_send.can_send_email = false;
        assert_eq!(delivery_address(&cannot_send, false).1, None);
        let hidden = chosen(HelpChoice::Hidden, None);
        assert_eq!(
            delivery_address(&settings(Some("ops@acme.test"), hidden), false).1,
            None
        );
        // By default, exactly as before, whether or not the server can send email.
        let mut default_cannot_send = settings(Some("ops@acme.test"), default);
        default_cannot_send.can_send_email = false;
        assert_eq!(
            delivery_address(&default_cannot_send, false).1,
            Some("ops@acme.test".to_string())
        );
    }

    #[test]
    fn help_and_support_is_read_safely_whatever_the_database_holds() {
        let read = |value: Value| read_give_feedback_setting(Some(&value));
        assert_eq!(
            read_give_feedback_setting(None),
            GiveFeedbackSetting::default()
        );
        assert_eq!(read(json!({})), GiveFeedbackSetting::default());
        assert_eq!(
            read(
                json!({ "giveFeedback": { "choice": "email", "value": " Support-Team@Acme.test " } })
            ),
            chosen(HelpChoice::Email, Some("support-team@acme.test"))
        );
        assert_eq!(
            read(
                json!({ "giveFeedback": { "choice": "link", "value": " https://desk.acme.test/feedback " } })
            ),
            chosen(HelpChoice::Link, Some("https://desk.acme.test/feedback"))
        );
        assert_eq!(
            read(json!({ "giveFeedback": { "choice": "hidden", "value": "ignored" } })),
            chosen(HelpChoice::Hidden, None)
        );
        for unsafe_value in [
            json!({ "giveFeedback": { "choice": "link", "value": "javascript:alert(1)" } }),
            json!({ "giveFeedback": { "choice": "link", "value": "https://oneuptime.com@evil.test" } }),
            json!({ "giveFeedback": { "choice": "link", "value": "https:help.example.com" } }),
            json!({ "giveFeedback": { "choice": "link", "value": "https://help.example.com/a b" } }),
            json!({ "giveFeedback": { "choice": "link", "value": "mailto:not-an-address" } }),
            json!({ "giveFeedback": { "choice": "email", "value": "Ada <ada@acme.test>" } }),
            json!({ "giveFeedback": { "choice": "email", "value": 7 } }),
            json!({ "giveFeedback": { "choice": "text", "value": "words" } }),
            json!({ "giveFeedback": "email" }),
        ] {
            assert_eq!(
                read(unsafe_value.clone()),
                GiveFeedbackSetting::default(),
                "{unsafe_value}"
            );
        }
        assert!(is_safe_help_link(
            "mailto:help@acme.test,desk@acme.test?subject=Hi"
        ));
        assert!(is_safe_help_link("mailto:help%40acme.test"));
        assert!(!is_safe_help_link("mailto:help%zzacme.test"));
        assert!(is_safe_help_link("HTTPS://Desk.Acme.test"));
        assert!(!is_safe_help_link(&format!(
            "https://acme.test/{}",
            "a".repeat(2000)
        )));
    }

    #[test]
    fn its_subject_names_what_it_is_about_and_starts_with_their_first_line() {
        assert_eq!(
            subject(
                GiveFeedbackCategory::Confusing,
                "\n\n  Where do I set the paging order?  \nSecond line."
            ),
            "Feedback (Confusing): Where do I set the paging order?"
        );
        let long = subject(GiveFeedbackCategory::Idea, &"x".repeat(500));
        let summary = long.trim_start_matches("Feedback (Idea): ");
        assert_eq!(js::utf16_len(summary), GIVE_FEEDBACK_SUBJECT_SUMMARY_LENGTH);
        assert!(summary.ends_with('…'));
        assert_eq!(
            subject(
                GiveFeedbackCategory::Other,
                "Hello\u{0}\u{7}\tBcc: mallory@evil.test"
            ),
            "Feedback (Other): Hello   Bcc: mallory@evil.test"
        );
        assert_eq!(
            subject(GiveFeedbackCategory::Other, "   "),
            "Feedback (Other)"
        );
    }

    #[test]
    fn what_they_wrote_is_escaped_with_its_lines_kept() {
        assert_eq!(
            message_html(
                "<script>alert(1)</script>\r\n<a href=\"https://evil.test\">Reset</a> & more\rlast"
            ),
            "&lt;script&gt;alert(1)&lt;/script&gt;<br/>&lt;a href=&quot;https://evil.test&quot;&gt;Reset&lt;/a&gt; &amp; more<br/>last"
        );
    }

    fn delivery(is_email_verified: bool, name: &str) -> Delivery {
        Delivery {
            to: ONEUPTIME_SUPPORT_EMAIL.to_string(),
            category: GiveFeedbackCategory::Broken,
            details: "The SLO page shows no budget.\nIt did yesterday.".to_string(),
            page: "/dashboard/:projectId/slos".to_string(),
            version: "14.3.0".to_string(),
            person: Person {
                name: name.to_string(),
                email: "ada@acme.test".to_string(),
                is_email_verified,
            },
            project_id: Some("11111111-1111-4111-8111-111111111111".to_string()),
        }
    }

    #[test]
    fn the_email_goes_to_the_team_copies_the_person_and_says_who_wrote_and_from_where() {
        let project = Some(("11111111-1111-4111-8111-111111111111", "Acme Production"));
        let sent = email(&delivery(true, "Ada Lovelace"), project);
        assert_eq!(sent.to_email, ONEUPTIME_SUPPORT_EMAIL);
        assert_eq!(sent.cc_emails, vec!["ada@acme.test".to_string()]);
        assert_eq!(sent.reply_to_email.as_deref(), Some("ada@acme.test"));
        assert_eq!(
            sent.envelope.template_type.as_deref(),
            Some(GIVE_FEEDBACK_TEMPLATE)
        );
        assert!(sent.envelope.is_subject_literal);
        assert_eq!(
            Value::Object(sent.envelope.vars),
            json!({
                "title": "Feedback from Ada Lovelace",
                "preheader": "Something's broken · Ada Lovelace · Acme Production",
                "category": "Something's broken",
                "messageHtml": "The SLO page shows no budget.<br/>It did yesterday.",
                "personName": "Ada Lovelace",
                "personEmail": "ada@acme.test",
                "projectName": "Acme Production",
                "projectId": "11111111-1111-4111-8111-111111111111",
                "page": "/dashboard/:projectId/slos",
                "version": "14.3.0",
            })
        );
        let unproved = email(&delivery(false, "Ada Lovelace"), project);
        assert!(unproved.cc_emails.is_empty());
        assert_eq!(unproved.reply_to_email, None);
        assert_eq!(unproved.envelope.vars["personEmail"], "ada@acme.test");
        assert_eq!(delivery(false, "x").copy_to(), None);
        assert_eq!(delivery(true, "x").copy_to(), Some("ada@acme.test"));
        let nameless = email(&delivery(true, "  "), None);
        assert_eq!(
            nameless.envelope.vars["title"],
            "Feedback from ada@acme.test"
        );
        assert_eq!(
            nameless.envelope.vars["preheader"],
            "Something's broken · ada@acme.test"
        );
        assert_eq!(nameless.envelope.vars["personName"], "");
        assert_eq!(nameless.envelope.vars["projectId"], "");
    }

    #[test]
    fn so_many_are_emailed_an_hour_per_person_and_per_server() {
        let limits = GiveFeedbackLimits::default();
        for _ in 0..GIVE_FEEDBACK_EMAILS_PER_PERSON_PER_HOUR {
            assert!(limits.take("ada", 0));
        }
        assert!(!limits.take("ada", 0));
        assert!(limits.take("grace", 0));
        assert!(limits.take("ada", HOUR_MS + 1));
        let limits = GiveFeedbackLimits::default();
        for person in 0..GIVE_FEEDBACK_EMAILS_PER_SERVER_PER_HOUR {
            assert!(limits.take(&format!("person-{person}"), 0));
        }
        assert!(!limits.take("one-more", 0));
    }
}
