//! What the Admin Dashboard's WhatsApp settings (Settings > WhatsApp) ask of Meta's Graph API:
//! whether an access token reaches a phone number, and how Meta answers for the message templates
//! OneUptime sends (Node's `WhatsAppService.verifyCredentials` and `getTemplatesStatus`, and
//! `WhatsAppConfigValidation`) - and whose a refused message is (`WhatsAppSendFailure`).
//!
//! Every failure is a sentence for the administrator. None of them holds the access token, which
//! Meta's own words can repeat.

use crate::email_providers::encode_uri_component;
use crate::email_settings::{js_text, js_truthy};
use crate::messaging_push::{MessagingError, WhatsAppClient, WHATSAPP_GRAPH_API_VERSION};
use crate::sending_health::{
    ServerSendingChannel, ServerSendingFailureScope, ServerSendingOutcome,
};
use crate::whatsapp_templates::WHATSAPP_TEMPLATES;
use ou_http_kit::{unanswered_reason, Unanswered};
use ou_runtime::job_places::WaitsOutside;
use serde::Serialize;
use serde_json::Value;
use std::time::Duration;
use thiserror::Error;

/// How long Meta may take to answer (`WHATSAPP_API_TIMEOUT_MS`).
const GRAPH_TIMEOUT: Duration = Duration::from_secs(30);

/// How many templates a page of them lists, and how many pages are read.
const TEMPLATES_PER_PAGE: &str = "250";
const MAX_TEMPLATE_PAGES: usize = 5;

/// What stands where a secret stood.
const REDACTED: &str = "[REDACTED]";

/// What a phone number id that is none is refused with.
const INVALID_PHONE_NUMBER_ID: &str = "Phone Number ID must be the numeric ID from Meta WhatsApp Manager (digits only, not the phone number itself).";

/// What a business account id that is none is refused with.
pub const INVALID_BUSINESS_ACCOUNT_ID: &str = "Business Account ID must be the numeric WhatsApp Business Account ID (WABA ID) from Meta Business Manager.";

/// Why Meta could not be asked, or what it refused: the sentence the administrator reads.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{0}")]
pub struct WhatsAppSetupError(String);

/// One of Meta's numeric ids: a phone number's, or a business account's. Digits only, which also
/// keeps it one segment of a Graph API path.
pub fn is_meta_numeric_id(raw: &str) -> bool {
    let id = raw.trim();
    (5..=32).contains(&id.len()) && id.bytes().all(|byte| byte.is_ascii_digit())
}

/// What an access token of Meta's looks like: printable, without a space, and none of what is
/// pasted in its place - an address, an `Authorization` header, a curl command.
pub fn is_meta_access_token(raw: &str) -> bool {
    let token = raw.trim();
    let lower = token.to_ascii_lowercase();
    (20..=4096).contains(&token.len())
        && token.bytes().all(|byte| byte.is_ascii_graphic())
        && !["http://", "https://", "bearer", "curl"]
            .iter()
            .any(|prefix| lower.starts_with(prefix))
}

/// The phone number WhatsApp messages go out from, as Meta knows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WhatsAppPhoneNumberIdentity {
    /// Meta's id of it.
    pub id: String,
    /// The number, as Meta writes it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_phone_number: Option<String>,
    /// The business name people see.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verified_name: Option<String>,
    /// How Meta rates the messages sent from it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quality_rating: Option<String>,
}

/// How Meta answers for one of the templates OneUptime sends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WhatsAppTemplateStatus {
    /// The template's name.
    pub template_id: &'static str,
    /// The language it is in.
    pub language: String,
    /// Meta's status, `MISSING` for a template Meta does not know.
    pub status: String,
    /// Meta's category of it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    /// Why Meta rejected it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rejected_reason: Option<String>,
}

/// How Meta answers for every template OneUptime sends.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WhatsAppTemplatesStatus {
    /// The templates OneUptime sends.
    pub total_required: usize,
    /// The ones that can be sent.
    pub approved_count: usize,
    /// The ones Meta is deciding on.
    pub pending_count: usize,
    /// The ones Meta rejected, paused or disabled.
    pub rejected_count: usize,
    /// The ones Meta does not know.
    pub missing_count: usize,
    /// Each of them, in OneUptime's order.
    pub templates: Vec<WhatsAppTemplateStatus>,
}

/// A template as Meta lists it.
#[derive(Debug, Clone)]
struct ListedTemplate {
    name: String,
    status: String,
    language: String,
    category: Option<String>,
    rejected_reason: Option<String>,
}

impl ListedTemplate {
    /// `None` for an entry without a name or a status.
    fn read(entry: &Value) -> Option<Self> {
        let name = text_of(entry.get("name"));
        let status = text_of(entry.get("status")).to_uppercase();
        if name.is_empty() || status.is_empty() {
            return None;
        }
        Some(Self {
            name,
            status,
            language: text_of(entry.get("language")),
            category: filled(entry.get("category")),
            rejected_reason: filled(entry.get("rejected_reason")).filter(|reason| reason != "NONE"),
        })
    }

    /// Which of two listed in one language is the one to go by: the one nearest to being sent.
    fn priority(&self) -> u8 {
        match self.status.as_str() {
            "APPROVED" => 6,
            "PENDING" => 5,
            "IN_APPEAL" => 4,
            "PAUSED" => 3,
            "DISABLED" => 2,
            "REJECTED" => 1,
            _ => 0,
        }
    }

    /// Whether it is `template` in its language, or in a region's version of it (`en_US`).
    fn is(&self, template: &str, language: &str) -> bool {
        let listed = self.language.to_lowercase();
        let expected = language.trim().to_lowercase();
        self.name == template
            && !expected.is_empty()
            && listed
                .strip_prefix(&expected)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with(['_', '-']))
    }
}

/// `String(value || "").trim()`.
fn text_of(value: Option<&Value>) -> String {
    value
        .filter(|value| js_truthy(value))
        .map(|value| js_text(value).trim().to_owned())
        .unwrap_or_default()
}

/// A text with something in it.
fn filled(value: Option<&Value>) -> Option<String> {
    let text = value?.as_str()?.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// `text` without the access token, as it is and as a URL writes it.
fn without_token(text: &str, access_token: &str) -> String {
    let token = access_token.trim();
    if token.is_empty() {
        return text.to_owned();
    }
    text.replace(token, REDACTED)
        .replace(&encode_uri_component(token), REDACTED)
}

/// Why a request got no answer, as Node said it.
fn failure_words(error: &reqwest::Error) -> String {
    if error.is_timeout() {
        return format!("timeout of {}ms exceeded", GRAPH_TIMEOUT.as_millis());
    }
    match unanswered_reason(error, &[]) {
        // Which address refused is not known here.
        Unanswered::Refused(_) => "connect ECONNREFUSED".to_owned(),
        reason => reason.to_string(),
    }
}

/// A number Meta names an error by.
fn error_number(body: &Value, name: &str) -> Option<i64> {
    body.get("error")?.get(name)?.as_i64()
}

/// Meta's words for an error, without the access token; empty when it has none.
fn error_words(body: &Value, access_token: &str) -> String {
    let words = body
        .get("error")
        .and_then(|error| error.get("message"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    without_token(words.trim(), access_token)
}

/// What Meta refused, in OneUptime's words where it has some, else in Meta's
/// (`extractMetaGraphError`).
fn refusal(status: u16, body: &Value, access_token: &str) -> WhatsAppSetupError {
    let code = error_number(body, "code");
    let subcode = error_number(body, "error_subcode");
    WhatsAppSetupError(match (code, subcode) {
        (Some(190), _) => "Meta rejected this access token (it may be invalid or expired). Generate a permanent System User token in Meta Business Manager.".to_owned(),
        (Some(100), Some(33)) | (Some(803), _) => "Meta could not find this ID with the provided access token. Verify the numeric ID and confirm your System User is assigned to the WhatsApp Business Account.".to_owned(),
        (Some(10 | 200), _) => "This access token is missing required permissions. Grant whatsapp_business_messaging and whatsapp_business_management to your System User.".to_owned(),
        _ => {
            let words = error_words(body, access_token);
            if words.is_empty() {
                format!("Meta Graph API returned HTTP {status}.")
            } else {
                words
            }
        }
    })
}

impl WhatsAppClient {
    /// What Meta answers for `path`, asked `to` do something a refusal names.
    async fn ask_graph(
        &self,
        path: &str,
        query: &[(&str, &str)],
        access_token: &str,
        to: &str,
    ) -> Result<Value, WhatsAppSetupError> {
        let url = format!(
            "{}/{WHATSAPP_GRAPH_API_VERSION}/{path}",
            self.base_url.trim_end_matches('/')
        );
        let request = self
            .client
            .get(url)
            .query(query)
            .bearer_auth(access_token)
            .timeout(GRAPH_TIMEOUT);
        let answered = async {
            let response = request.send().outside().await?;
            let status = response.status();
            Ok::<_, reqwest::Error>((status, response.text().await?))
        };
        let (status, text) = answered.await.map_err(|error| {
            let reason = without_token(&failure_words(&error), access_token);
            WhatsAppSetupError(format!(
                "Could not reach Meta Graph API to {to} ({reason}). Check that this server can connect to graph.facebook.com over HTTPS, then try again."
            ))
        })?;
        let body = serde_json::from_str(&text).unwrap_or(Value::Null);
        if status.is_success() {
            Ok(body)
        } else {
            Err(refusal(status.as_u16(), &body, access_token))
        }
    }

    /// The phone number `phone_number_id` names, if `access_token` reaches it.
    pub async fn verify_credentials(
        &self,
        access_token: &str,
        phone_number_id: &str,
    ) -> Result<WhatsAppPhoneNumberIdentity, WhatsAppSetupError> {
        let access_token = access_token.trim();
        let phone_number_id = phone_number_id.trim();
        if !is_meta_access_token(access_token) {
            return Err(WhatsAppSetupError("That doesn't look like a valid Meta WhatsApp access token. Copy the full System User token from Meta Business Manager (no 'Bearer' prefix or spaces).".to_owned()));
        }
        if !is_meta_numeric_id(phone_number_id) {
            return Err(WhatsAppSetupError(INVALID_PHONE_NUMBER_ID.to_owned()));
        }
        let fields = "id,display_phone_number,verified_name,quality_rating";
        let number = self
            .ask_graph(
                phone_number_id,
                &[("fields", fields)],
                access_token,
                "check these credentials",
            )
            .await?;
        let id = text_of(number.get("id"));
        if id.is_empty() {
            return Err(WhatsAppSetupError(
                "Meta Graph API did not return a valid WhatsApp phone number record.".to_owned(),
            ));
        }
        Ok(WhatsAppPhoneNumberIdentity {
            id,
            display_phone_number: filled(number.get("display_phone_number")),
            verified_name: filled(number.get("verified_name")),
            quality_rating: filled(number.get("quality_rating")),
        })
    }

    /// How Meta answers for each template OneUptime sends, of the ones the business account
    /// `business_account_id` has.
    pub async fn templates_status(
        &self,
        access_token: &str,
        business_account_id: &str,
    ) -> Result<WhatsAppTemplatesStatus, WhatsAppSetupError> {
        let access_token = access_token.trim();
        let business_account_id = business_account_id.trim();
        if !is_meta_access_token(access_token) {
            return Err(WhatsAppSetupError(
                "Meta WhatsApp access token is invalid. Update your credentials first.".to_owned(),
            ));
        }
        if !is_meta_numeric_id(business_account_id) {
            return Err(WhatsAppSetupError(INVALID_BUSINESS_ACCOUNT_ID.to_owned()));
        }
        let path = format!("{business_account_id}/message_templates");
        let mut listed: Vec<ListedTemplate> = Vec::new();
        let mut after: Option<String> = None;
        for _ in 0..MAX_TEMPLATE_PAGES {
            let mut query = vec![
                ("fields", "name,status,language,category,rejected_reason"),
                ("limit", TEMPLATES_PER_PAGE),
            ];
            query.extend(after.as_deref().map(|after| ("after", after)));
            let page = self
                .ask_graph(
                    &path,
                    &query,
                    access_token,
                    "check template approval status",
                )
                .await?;
            let entries = page.get("data").and_then(Value::as_array);
            listed.extend(
                entries
                    .into_iter()
                    .flatten()
                    .filter_map(ListedTemplate::read),
            );
            let has_next = page.pointer("/paging/next").is_some_and(js_truthy);
            after = filled(page.pointer("/paging/cursors/after")).filter(|_| has_next);
            if after.is_none() {
                break;
            }
        }
        Ok(status_of(&listed))
    }
}

/// How Meta answers for each template OneUptime sends, of the templates it `listed`.
fn status_of(listed: &[ListedTemplate]) -> WhatsAppTemplatesStatus {
    let mut answer = WhatsAppTemplatesStatus {
        total_required: WHATSAPP_TEMPLATES.len(),
        ..WhatsAppTemplatesStatus::default()
    };
    for template in WHATSAPP_TEMPLATES {
        let best = listed
            .iter()
            .filter(|listed| listed.is(template.name, template.language))
            .reduce(|best, other| {
                if other.priority() > best.priority() {
                    other
                } else {
                    best
                }
            });
        let Some(best) = best else {
            answer.missing_count += 1;
            answer.templates.push(WhatsAppTemplateStatus {
                template_id: template.name,
                language: template.language.to_owned(),
                status: "MISSING".to_owned(),
                category: None,
                rejected_reason: None,
            });
            continue;
        };
        match best.status.as_str() {
            "APPROVED" => answer.approved_count += 1,
            "PENDING" | "IN_APPEAL" => answer.pending_count += 1,
            _ => answer.rejected_count += 1,
        }
        answer.templates.push(WhatsAppTemplateStatus {
            template_id: template.name,
            language: best.language.clone(),
            status: best.status.clone(),
            category: best.category.clone(),
            rejected_reason: best.rejected_reason.clone(),
        });
    }
    answer
}

/// A message Meta refused, read from its answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WhatsAppSendRefusal {
    /// Meta's words, or that the message failed when it has none.
    pub words: String,
    /// Meta's code for it.
    pub code: Option<i64>,
}

impl WhatsAppSendRefusal {
    /// Why a message failed with `error`: Meta refused it, or was not reached.
    pub fn of(error: &MessagingError) -> Self {
        match error {
            MessagingError::Provider { message, code, .. } => {
                let words = message.trim();
                Self {
                    words: if words.is_empty() {
                        "Failed to send WhatsApp message.".to_owned()
                    } else {
                        words.to_owned()
                    },
                    code: code.filter(|code| *code > 0),
                }
            }
            _ => Self {
                words: error.to_string(),
                code: None,
            },
        }
    }

    /// Whose it is, by Meta's code: one number's, which does not use WhatsApp or has not written
    /// for a day; Meta asking the account to slow down; or the server's - every code not listed
    /// too, so a real outage is never hidden.
    pub fn scope(&self) -> ServerSendingFailureScope {
        match self.code {
            Some(131_026 | 131_047) => ServerSendingFailureScope::Recipient,
            Some(4 | 80_007 | 130_429 | 131_056) => ServerSendingFailureScope::Throttled,
            _ => ServerSendingFailureScope::Server,
        }
    }

    /// What OneUptime Health keeps of it, for a message `to` a number: one number's refusal is
    /// kept with that number, in OneUptime's words, and never says the server's WhatsApp fails.
    pub fn outcome(&self, to: &str) -> ServerSendingOutcome {
        let scope = self.scope();
        let meaning = match self.code {
            Some(131_026) => Some("Meta could not deliver the message to this number, for example because it does not use WhatsApp."),
            Some(131_047) => Some("More than 24 hours have passed since this person last wrote, so only a template message reaches them."),
            _ => None,
        };
        let reason = match (meaning, self.code) {
            (Some(meaning), Some(code)) => format!("Meta error {code}: {meaning}"),
            _ => self.words.clone(),
        };
        let mut outcome = ServerSendingOutcome::failure(
            ServerSendingChannel::WhatsApp,
            reason,
            self.code.map(|code| code.to_string()),
        );
        outcome.recipient = (scope == ServerSendingFailureScope::Recipient).then(|| to.to_owned());
        outcome.scope = scope;
        outcome
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const TOKEN: &str = "EAAG0123456789abcdefghij";

    #[test]
    fn metas_ids_are_digits_and_its_tokens_one_printable_word() {
        for id in ["12345", " 109876543210987 ", &"9".repeat(32)] {
            assert!(is_meta_numeric_id(id), "{id}");
        }
        for id in [
            "",
            "1234",
            "+14155550100",
            "12345/messages",
            &"9".repeat(33),
        ] {
            assert!(!is_meta_numeric_id(id), "{id}");
        }
        assert!(is_meta_access_token(TOKEN));
        assert!(is_meta_access_token(&format!("  {TOKEN}\n")));
        for token in [
            "",
            "EAAG-too-short",
            "Bearer EAAG0123456789abcdefghij",
            "bearerEAAG0123456789abcdefghij",
            "https://graph.facebook.com/v23.0/12345",
            "curl-https-graph-facebook-com",
            "EAAG0123456789 abcdefghij",
            "EAAG0123456789é1abcdefghij",
            &"x".repeat(4097),
        ] {
            assert!(!is_meta_access_token(token), "{token}");
        }
    }

    /// Meta's errors in OneUptime's words, or its own without the token it repeats.
    #[test]
    fn a_refusal_says_what_to_do_and_never_the_token() {
        let said = |error: Value| refusal(400, &json!({ "error": error }), TOKEN).to_string();
        assert!(said(json!({ "code": 190 })).starts_with("Meta rejected this access token"));
        for error in [
            json!({ "code": 100, "error_subcode": 33 }),
            json!({ "code": 803 }),
        ] {
            assert!(said(error).starts_with("Meta could not find this ID"));
        }
        for code in [10, 200] {
            assert!(said(json!({ "code": code })).contains("missing required permissions"));
        }
        assert_eq!(
            said(json!({ "code": 100, "message": format!(" Bad token {TOKEN}. ") })),
            "Bad token [REDACTED]."
        );
        assert_eq!(
            refusal(502, &Value::Null, TOKEN).to_string(),
            "Meta Graph API returned HTTP 502."
        );
        assert_eq!(
            without_token("a%2Fb and a/b", "a/b"),
            "[REDACTED] and [REDACTED]"
        );
    }

    /// A template counts in its language or a region's version of it, by the entry nearest to
    /// being sent.
    #[test]
    fn each_template_is_counted_once_by_its_best_entry() -> Result<(), String> {
        let listed: Vec<ListedTemplate> = [
            json!({ "name": "oneuptime_created_alert", "status": "rejected", "language": "en", "rejected_reason": "SCAM" }),
            json!({ "name": "oneuptime_created_alert", "status": "APPROVED", "language": "en_US", "category": "UTILITY", "rejected_reason": "NONE" }),
            json!({ "name": "oneuptime_created_incident", "status": "IN_APPEAL", "language": "EN" }),
            json!({ "name": "oneuptime_verification_code", "status": "PAUSED", "language": "en-GB" }),
            // Another language, and an entry without a status.
            json!({ "name": "oneuptime_test_notification", "status": "APPROVED", "language": "eng" }),
            json!({ "name": "oneuptime_test_notification", "language": "en" }),
        ]
        .iter()
        .filter_map(ListedTemplate::read)
        .collect();
        let answer = status_of(&listed);
        let count = WHATSAPP_TEMPLATES.len();
        assert_eq!(answer.total_required, count);
        assert_eq!(
            (
                answer.approved_count,
                answer.pending_count,
                answer.rejected_count
            ),
            (1, 1, 1)
        );
        assert_eq!(answer.missing_count, count - 3);
        let of = |name: &str| {
            let found = answer
                .templates
                .iter()
                .find(|status| status.template_id == name);
            found.map(|status| json!(status)).ok_or(name.to_owned())
        };
        assert_eq!(
            of("oneuptime_created_alert")?,
            json!({ "templateId": "oneuptime_created_alert", "language": "en_US", "status": "APPROVED", "category": "UTILITY" })
        );
        assert_eq!(
            of("oneuptime_test_notification")?,
            json!({ "templateId": "oneuptime_test_notification", "language": "en", "status": "MISSING" })
        );
        Ok(())
    }

    /// One number's refusal is kept with the number, and any other is the server's.
    #[test]
    fn a_refused_message_is_kept_as_whose_it_is() {
        let outcome = |code: i64| {
            let error = MessagingError::Provider {
                provider: "WhatsApp".to_owned(),
                status_code: 400,
                tries: 1,
                message: "(#1) No".to_owned(),
                code: Some(code),
            };
            WhatsAppSendRefusal::of(&error).outcome("+14155550100")
        };
        let recipients = outcome(131_026);
        assert_eq!(recipients.scope, ServerSendingFailureScope::Recipient);
        assert_eq!(recipients.recipient.as_deref(), Some("+14155550100"));
        assert_eq!(
            recipients.failure_reason.as_deref(),
            Some("Meta error 131026: Meta could not deliver the message to this number, for example because it does not use WhatsApp.")
        );
        for code in [4, 80_007, 130_429, 131_056] {
            let busy = outcome(code);
            assert_eq!(busy.scope, ServerSendingFailureScope::Throttled, "{code}");
            assert_eq!(busy.recipient, None);
        }
        for code in [190, 131_031, 1] {
            let servers = outcome(code);
            assert_eq!(servers.scope, ServerSendingFailureScope::Server, "{code}");
            assert_eq!(servers.recipient, None);
            assert_eq!(servers.failure_reason.as_deref(), Some("(#1) No"));
        }
        let unread = WhatsAppSendRefusal::of(&MessagingError::Provider {
            provider: "WhatsApp".to_owned(),
            status_code: 502,
            tries: 1,
            message: String::new(),
            code: None,
        });
        assert_eq!(unread.words, "Failed to send WhatsApp message.");
        assert_eq!(unread.code, None);
    }
}
