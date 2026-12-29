//! Node's email templates, rendered as Node's `MailService.render` renders them.
//!
//! Every template and partial is bundled under
//! `rust/crates/ou-notifications/templates`, compiled in, and rendered by the
//! Handlebars of [`crate::handlebars`] with the helpers Node registers
//! (`Notification/Utils/Handlebars.ts`, `EmailDetailCard.ts`, `EmailLanguage.ts`).
//! [`render_email`] is `MailService.renderEmail`: the defaults every email gets (its
//! year, how the installation names and shows itself, whether the server is
//! self-hosted, the email's language), its template or its own body compiled, a cut
//! text's note linked to what the email is about, and its subject.
//!
//! The words of an email in English are Node's to the byte ([`crate::email_words`]). In
//! another language they are looked up in the server's locales by `ou-i18n`, whose
//! translator does not yet write numbers, plural forms and spacing as Node's does: an
//! email in another language can differ from Node's there.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::LazyLock;

use ou_i18n::ServerTranslator;
use ou_markdown::email::{EmailLogo, EmailSize};
/// What an email of [`EmailEnvelope::simple_message`] says.
pub use ou_markdown::SafeHtml;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::email_words::{self, WordValue, WordValues};
use crate::handlebars::{
    escape_html, is_js_space, js_to_number, render, render_text, HandlebarsError, HelperCall,
    Helpers, JsValue, Partials, Template,
};

// ============================================================================
// The templates
// ============================================================================

macro_rules! node_files {
    ($dir:literal, $suffix:literal, [$($name:literal),* $(,)?]) => {
        &[$((
            $name,
            include_str!(concat!("../templates/", $dir, $name, $suffix)),
        )),*]
    };
}

/// Node's email templates by file name (`EmailTemplateType`'s values), as Node reads
/// them from `FeatureSet/Notification/Templates`.
pub const TEMPLATE_SOURCES: &[(&str, &str)] = node_files!(
    "",
    "",
    [
        "AIAgentConnectionStatusChange.hbs",
        "AIAgentOwnerAdded.hbs",
        "AccountAlreadyExists.hbs",
        "AcknowledgeAlert.hbs",
        "AcknowledgeAlertEpisode.hbs",
        "AcknowledgeIncident.hbs",
        "AcknowledgeIncidentEpisode.hbs",
        "AlertEpisodeOwnerAdded.hbs",
        "AlertEpisodeOwnerAlertAdded.hbs",
        "AlertEpisodeOwnerNotePosted.hbs",
        "AlertEpisodeOwnerResourceCreated.hbs",
        "AlertEpisodeOwnerStateChanged.hbs",
        "AlertOwnerAdded.hbs",
        "AlertOwnerNotePosted.hbs",
        "AlertOwnerResourceCreated.hbs",
        "AlertOwnerStateChanged.hbs",
        "AlertOwnerUnresolvedReminder.hbs",
        "AuditLogExportFailed.hbs",
        "BackupFailed.hbs",
        "BlankTemplate.hbs",
        "CloudBudgetThresholdPassed.hbs",
        "CloudCostReport.hbs",
        "CompleteRegistration.hbs",
        "ConfirmEmailChange.hbs",
        "ConfirmProjectSsoSignIn.hbs",
        "ConfirmStatusPageSubscription.hbs",
        "DataAssetOwnerAdded.hbs",
        "DataPipelineOwnerAdded.hbs",
        "DataStoreOwnerAdded.hbs",
        "EmailAddressChanged.hbs",
        "EmailChangeAddressTaken.hbs",
        "EmailChanged.hbs",
        "EmailVerified.hbs",
        "EnterpriseLicenseExpiryReminder.hbs",
        "EnterpriseLicensePageLink.hbs",
        "EnterpriseLicenseReady.hbs",
        "EnterpriseLicenseRenewed.hbs",
        "EnterpriseLicenseUserLimitBreach.hbs",
        "ForgotPassword.hbs",
        "FormFollowUpMessage.hbs",
        "FormFollowUpPersonAdded.hbs",
        "FormFollowUpStarted.hbs",
        "FormFollowUpStateChanged.hbs",
        "GiveFeedback.hbs",
        "IncidentEpisodeOwnerAdded.hbs",
        "IncidentEpisodeOwnerIncidentAdded.hbs",
        "IncidentEpisodeOwnerNotePosted.hbs",
        "IncidentEpisodeOwnerResourceCreated.hbs",
        "IncidentEpisodeOwnerStateChanged.hbs",
        "IncidentMemberAdded.hbs",
        "IncidentOwnerAdded.hbs",
        "IncidentOwnerNotePosted.hbs",
        "IncidentOwnerResourceCreated.hbs",
        "IncidentOwnerSlaBreached.hbs",
        "IncidentOwnerStateChanged.hbs",
        "IncidentOwnerUnresolvedReminder.hbs",
        "IncomingCallPolicyOwnerMissedCall.hbs",
        "InstanceCapacityWarning.hbs",
        "InviteMember.hbs",
        "Invoice.hbs",
        "MagicLink.hbs",
        "ManageExistingStatusPageSubscriberSubscription.hbs",
        "MonitorOwnerAdded.hbs",
        "MonitorOwnerResourceCreated.hbs",
        "MonitorOwnerStatusChanged.hbs",
        "MonitorProbesStatus.hbs",
        "MonitorsAffectedByProbeStatus.hbs",
        "NewSignIn.hbs",
        "NotificationRollup.hbs",
        "OnCallTestPage.hbs",
        "PasswordChanged.hbs",
        "PostgresHealthWarning.hbs",
        "PrivateUserForgotPassword.hbs",
        "PrivateUserInvitation.hbs",
        "PrivateUserPasswordChanged.hbs",
        "ProbeConnectionStatusChange.hbs",
        "ProbeMajorReleaseBehind.hbs",
        "ProbeOffline.hbs",
        "ProbeOwnerAdded.hbs",
        "ProjectSubscriptionOverdue.hbs",
        "PublicNoteApprovalDecided.hbs",
        "PublicNoteApprovalRequested.hbs",
        "ReauthenticationSignedOut.hbs",
        "RedisHealthWarning.hbs",
        "ResellerInquiry.hbs",
        "ResourceOwnerAdded.hbs",
        "RunnerConnectionStatusChange.hbs",
        "SMTPTest.hbs",
        "ScheduledMaintenanceOwnerAdded.hbs",
        "ScheduledMaintenanceOwnerNotePosted.hbs",
        "ScheduledMaintenanceOwnerResourceCreated.hbs",
        "ScheduledMaintenanceOwnerStateChanged.hbs",
        "ScheduledMaintenanceOwnerUnresolvedReminder.hbs",
        "SecurityAdvisoryAffectsInstallation.hbs",
        "SecurityCaseAiHandedOff.hbs",
        "SecurityCaseAssigned.hbs",
        "SecurityCaseOpened.hbs",
        "SecurityCaseStepRegressed.hbs",
        "SecurityCaseTargetDue.hbs",
        "SecurityCaseTaskAssigned.hbs",
        "SecurityHuntFound.hbs",
        "SecurityPlaybookApprovalRequested.hbs",
        "ServedCertificateWarning.hbs",
        "SetPassword.hbs",
        "SignInSettingsCleared.hbs",
        "SignupAccountReadyEmail.hbs",
        "SignupWelcomeEmail.hbs",
        "SimpleMessage.hbs",
        "SloOwnerStatusChanged.hbs",
        "SsoSignInLinks.hbs",
        "StatusPageForgotPassword.hbs",
        "StatusPageMagicLink.hbs",
        "StatusPageOwnerAdded.hbs",
        "StatusPageOwnerAnnouncementPosted.hbs",
        "StatusPageOwnerResourceCreated.hbs",
        "StatusPagePasswordChanged.hbs",
        "StatusPagePrivateUserEmailAddressChanged.hbs",
        "StatusPageSubscriberReport.hbs",
        "StatusPageWelcomeEmail.hbs",
        "SubscribedToStatusPage.hbs",
        "SubscriberAnnouncementCreated.hbs",
        "SubscriberAnnouncementUpdated.hbs",
        "SubscriberEpisodeCreated.hbs",
        "SubscriberEpisodeNoteCreated.hbs",
        "SubscriberEpisodeNoteUpdated.hbs",
        "SubscriberEpisodeStateChanged.hbs",
        "SubscriberIncidentCreated.hbs",
        "SubscriberIncidentNoteCreated.hbs",
        "SubscriberIncidentNoteUpdated.hbs",
        "SubscriberIncidentPostmortemCreated.hbs",
        "SubscriberIncidentStateChanged.hbs",
        "SubscriberScheduledMaintenanceEventCreated.hbs",
        "SubscriberScheduledMaintenanceEventNoteCreated.hbs",
        "SubscriberScheduledMaintenanceEventNoteUpdated.hbs",
        "SubscriberScheduledMaintenanceEventStateChanged.hbs",
        "TelemetrySpendAlert.hbs",
        "TwoFactorBackupCodeUsed.hbs",
        "TwoFactorBackupCodesCreated.hbs",
        "TwoFactorBackupCodesRegenerated.hbs",
        "TwoFactorWrongCodes.hbs",
        "UserAddedToOnCallPolicy.hbs",
        "UserCurrentlyOnOnCallRoster.hbs",
        "UserNextOnOnCallRoster.hbs",
        "UserNoLongerActiveOnOnCallRoster.hbs",
        "UserOnCallShiftReassigned.hbs",
        "UserOnCallShiftReminder.hbs",
        "UserRemovedFromOnCallPolicy.hbs",
        "VerificationCode.hbs",
        "WorkflowFailing.hbs",
        "XcpNgApiTokenExpiring.hbs",
    ]
);

/// Node's partials by name: each file of `Templates/Partials`, without `.hbs`.
pub const PARTIAL_SOURCES: &[(&str, &str)] = node_files!(
    "Partials/",
    ".hbs",
    [
        "BigTextBlock",
        "ButtonBlock",
        "CustomLogo",
        "DetailBoxEnd",
        "DetailBoxField",
        "DetailBoxStart",
        "EmailTitle",
        "End",
        "Footer",
        "Header",
        "IncidentCustomFieldRows",
        "InfoBlock",
        "LinkBlock",
        "Logo",
        "OwnerInfo",
        "OwnerStatusUpdatesNotice",
        "RequestOriginFields",
        "SeverityBadge",
        "Start",
        "StateTransition",
        "StatusBadge",
        "StatusTransition",
        "Style",
        "SupportBlock",
        "Thanks",
        "TitleBlock",
        "UnsubscribeBlock",
        "UnsubscribeOwnerEmail",
        "VerticalSpace",
        "WarningBanner",
    ]
);

/// The templates and partials, compiled once: each template as Handlebars compiles
/// it, or why it cannot be; each partial that compiles.
struct Compiled {
    templates: BTreeMap<&'static str, Result<Template, HandlebarsError>>,
    partials: BTreeMap<String, Template>,
}

static COMPILED: LazyLock<Compiled> = LazyLock::new(|| Compiled {
    templates: TEMPLATE_SOURCES
        .iter()
        .map(|(name, source)| (*name, Template::compile(source)))
        .collect(),
    partials: PARTIAL_SOURCES
        .iter()
        .filter_map(|(name, source)| {
            Template::compile(source)
                .ok()
                .map(|template| ((*name).to_string(), template))
        })
        .collect(),
});

/// Node's partials, as `Handlebars.registerPartial` registers them.
#[derive(Debug, Clone, Copy, Default)]
pub struct EmailPartials;

impl Partials for EmailPartials {
    fn partial(&self, name: &str) -> Option<&Template> {
        COMPILED.partials.get(name)
    }
}

/// Whether Node has an email template of this file name.
#[cfg(any(test, feature = "testkit"))]
pub fn is_email_template(name: &str) -> bool {
    COMPILED.templates.contains_key(name)
}

/// The email template `name` rendered with `vars`, as `compileEmailBody` renders it.
pub fn render_email_template(name: &str, vars: &Value) -> Result<String, EmailRenderError> {
    match COMPILED.templates.get(name) {
        Some(template) => {
            let template = template.as_ref().map_err(HandlebarsError::clone)?;
            Ok(render(template, vars, &EmailPartials, &EmailHelpers)?)
        }
        None => Err(EmailRenderError::UnknownTemplate(name.to_string())),
    }
}

/// A sender's own text rendered with `vars`, as `HandlebarsText.render` renders it.
pub fn render_email_text(text: &str, vars: &Value) -> Result<String, EmailRenderError> {
    Ok(render_text(text, vars, &EmailPartials, &EmailHelpers)?)
}

/// Why an email could not be rendered.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EmailRenderError {
    /// Node has no template of this name (its read of the file fails).
    #[error("ENOENT: no such file or directory, open 'FeatureSet/Notification/Templates/{0}'")]
    UnknownTemplate(String),
    /// Handlebars refused the template or the text, or a helper threw.
    #[error("{0}")]
    Template(#[from] HandlebarsError),
}

// ============================================================================
// The helpers (Notification/Utils/Handlebars.ts, EmailDetailCard.ts, EmailLanguage.ts)
// ============================================================================

/// Every helper Node registers for its emails.
pub const EMAIL_HELPERS: [&str; 19] = [
    "ifCond",
    "concat",
    "ifNotCond",
    "brandName",
    "brandNameHtml",
    "detailCardStart",
    "detailCardDivider",
    "detailCardEnd",
    "t",
    "tHtml",
    "tt",
    "ttHtml",
    "ttMailtoHtml",
    "tp",
    "tNumber",
    "emailStart",
    "emailEnd",
    "emailValueDirAttribute",
    "emailHtmlValue",
];

/// The helpers of our own, for what people typed: `linesHtml` shows a text as it is, on the lines
/// it has, and `textWithLinksHtml` does so too, but for the links typed in it, which stay links.
const TYPED_TEXT_HELPERS: [&str; 2] = ["linesHtml", "textWithLinksHtml"];

/// The email helpers: Node's, and the two for typed text (`linesHtml`, `textWithLinksHtml`).
///
/// A JavaScript helper is given its parameters and then Handlebars' `options`, so a
/// call with fewer parameters than the helper takes reads `options` as a parameter,
/// and a call with more reads a parameter as its `options`: these helpers read them
/// the same way. A parameter read as `options` has no hash and no data here (an object
/// with a `hash` or `data` of its own would have one in Node).
#[derive(Debug, Clone, Copy, Default)]
pub struct EmailHelpers;

/// What a helper reads as its argument at a place.
enum Arg<'a> {
    /// A parameter.
    Param(JsValue<'a>),
    /// Handlebars' `options`: the argument after the last parameter.
    Options,
    /// Nothing: `undefined`.
    Missing,
}

fn arg<'a>(call: &HelperCall<'a, '_>, index: usize) -> Arg<'a> {
    match call.params().get(index) {
        Some(value) => Arg::Param(value.clone()),
        None if index == call.params().len() => Arg::Options,
        None => Arg::Missing,
    }
}

/// `asText(value)`: a helper's text argument, as text.
fn as_text(arg: &Arg<'_>) -> String {
    match arg {
        Arg::Param(value) if !value.is_nullish() => value.to_js_string(),
        Arg::Options => "[object Object]".to_string(),
        _ => String::new(),
    }
}

/// The email's root variables, when the helper's `options` is Handlebars' own (it
/// takes `arity` parameters): what `options.data.root` holds under `name`.
fn root_value<'a>(call: &HelperCall<'a, '_>, arity: usize, name: &str) -> JsValue<'a> {
    if call.params().len() == arity {
        call.root().lookup(name)
    } else {
        JsValue::Undefined
    }
}

/// The language the email is written in (`getEmailLanguageFromRoot`).
fn email_language(call: &HelperCall<'_, '_>, arity: usize) -> &'static str {
    match root_value(call, arity, "emailLanguage").as_str() {
        Some(language) => ou_i18n::to_reader_language(Some(language)),
        None => ou_i18n::DEFAULT_LANGUAGE,
    }
}

/// Whether the email reads right to left (`isRightToLeftEmail`).
fn is_right_to_left_email(call: &HelperCall<'_, '_>, arity: usize) -> bool {
    root_value(call, arity, "isEmailRightToLeft").as_str() == Some("true")
}

/// The name the installation goes by (`getBrandNameFromEmailRoot`).
fn brand_name(call: &HelperCall<'_, '_>) -> String {
    match root_value(call, 0, "brandProductName").as_str() {
        Some(name) if !name.trim_matches(is_js_space).is_empty() => name.to_string(),
        _ => ONEUPTIME_PRODUCT_NAME.to_string(),
    }
}

/// A helper's hash as the values of a sentence (`toTemplateValues`): a number stays a
/// number, `null` and `undefined` are empty, anything else is its text.
fn template_values(call: &HelperCall<'_, '_>, arity: usize) -> WordValues {
    if call.params().len() != arity {
        return WordValues::new();
    }
    call.hash()
        .iter()
        .map(|(name, value)| {
            let value = match value.as_json() {
                Some(Value::Number(number)) => {
                    WordValue::Number(number.as_f64().unwrap_or(f64::NAN))
                }
                _ if value.is_nullish() => WordValue::Text(String::new()),
                _ => WordValue::Text(value.to_js_string()),
            };
            (name.clone(), value)
        })
        .collect()
}

/// The words of an email in its language: Node's English, or the server's locales.
enum Words {
    English,
    Translated(ServerTranslator),
}

impl Words {
    fn of(language: &'static str) -> Self {
        if language == ou_i18n::DEFAULT_LANGUAGE {
            Self::English
        } else {
            Self::Translated(ServerTranslator::for_reader(Some(language)))
        }
    }

    fn pairs(values: &WordValues) -> Vec<(String, String)> {
        values
            .iter()
            .map(|(name, value)| (name.clone(), value.to_text()))
            .collect()
    }

    /// `f` called with `pairs` as the server's translator takes them.
    fn with_pairs<R>(pairs: &[(String, String)], f: impl FnOnce(&[(&str, &str)]) -> R) -> R {
        let pairs: Vec<(&str, &str)> = pairs
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();
        f(&pairs)
    }

    fn text(&self, text: &str) -> String {
        match self {
            _ if text.is_empty() => String::new(),
            Self::English => email_words::translate_text(text),
            Self::Translated(translator) => translator.translate_text(text),
        }
    }

    fn template(&self, template: &str, values: &WordValues) -> String {
        match self {
            Self::English => email_words::translate_template(template, values),
            Self::Translated(translator) => Self::with_pairs(&Self::pairs(values), |pairs| {
                translator.translate_template(template, pairs)
            }),
        }
    }

    fn plural(&self, one: &str, other: &str, count: f64, values: &WordValues) -> String {
        match self {
            Self::English => email_words::translate_plural(one, other, count, values),
            // A count past an integer's range is written at its end, as `as` saturates.
            Self::Translated(translator) => Self::with_pairs(&Self::pairs(values), |pairs| {
                translator.translate_plural(one, other, count as i64, pairs)
            }),
        }
    }

    fn around(&self, template: &str, slot: &str, values: &WordValues) -> (String, String) {
        match self {
            Self::English => email_words::template_around(template, slot, values),
            Self::Translated(translator) => {
                let mut with_marker = Self::pairs(values);
                with_marker.retain(|(name, _)| name != slot);
                with_marker.push((slot.to_string(), "\0".to_string()));
                let translated = Self::with_pairs(&with_marker, |pairs| {
                    translator.translate_template(template, pairs)
                });
                match translated.split('\0').collect::<Vec<_>>().as_slice() {
                    [before, after] => ((*before).to_string(), (*after).to_string()),
                    _ => email_words::template_around(template, slot, values),
                }
            }
        }
    }
}

/// How the address of a `mailto:` link in an email's sentence looks (`MAILTO_LINK_STYLE`).
pub const MAILTO_LINK_STYLE: &str = "color: #111111; text-decoration: underline; font-weight: 500;";

/// A sentence whose `{{address}}` is a `mailto:` link (`getSentenceWithMailtoHtml`).
fn sentence_with_mailto_html(call: &HelperCall<'_, '_>) -> String {
    let words = Words::of(email_language(call, 1));
    let template = as_text(&arg(call, 0));
    let values = template_values(call, 1);
    let address = values
        .get("address")
        .map(WordValue::to_text)
        .unwrap_or_default();
    let address = address.trim_matches(is_js_space);
    let (before, after) = words.around(&template, "address", &values);
    let link = if address.is_empty() {
        String::new()
    } else {
        format!(
            "<a href=\"{}\" style=\"{MAILTO_LINK_STYLE}\">{}</a>",
            escape_html(&email_words::mailto_href(address)),
            escape_html(address)
        )
    };
    format!("{}{link}{}", escape_html(&before), escape_html(&after))
}

/// Where Node keeps the open detail card in a render's data frame (`DETAIL_CARD_DATA_KEY`).
const DETAIL_CARD_DATA_KEY: &str = "oneuptimeEmailDetailCard";

/// A detail card as Node keeps it in the data frame: the rows it has had so far, and
/// whether it is still open.
fn detail_card(rows: f64, is_open: bool) -> Value {
    serde_json::json!({ "rows": rows, "isOpen": is_open })
}

/// The detail card open in the data frame, if one is (`openCardOf`).
fn open_card(call: &HelperCall<'_, '_>) -> Option<Rc<RefCell<Value>>> {
    if !call.params().is_empty() {
        return None;
    }
    call.data_slot(DETAIL_CARD_DATA_KEY)
        .filter(|card| JsValue::Json(&card.borrow()).lookup("isOpen").is_truthy())
}

/// `detailCardDivider`: the divider before each row of a card but its first.
fn detail_card_divider<'a>(call: &HelperCall<'a, '_>) -> Result<String, HandlebarsError> {
    let Some(card) = open_card(call) else {
        return Ok(String::new());
    };
    let rows = js_to_number(&JsValue::Json(&card.borrow()).lookup("rows")) + 1.0;
    *card.borrow_mut() = detail_card(rows, true);
    if rows > 1.0 {
        call.render_block(call.this())
    } else {
        Ok(String::new())
    }
}

/// `ifCond` and `ifNotCond`: their block when the two values are (or are not) the same.
fn if_cond<'a>(call: &HelperCall<'a, '_>, same: bool) -> Result<String, HandlebarsError> {
    let equal = match call.params() {
        [first, second, ..] => first.strict_equals(second),
        _ => false,
    };
    let block = if equal == same { "fn" } else { "inverse" };
    match call.params().get(2) {
        None if call.params().len() == 2 => {
            if equal == same {
                call.render_block(call.this())
            } else {
                call.render_inverse(call.this())
            }
        }
        Some(options) if !options.is_nullish() => Err(HandlebarsError::new(format!(
            "TypeError: options.{block} is not a function"
        ))),
        options => Err(HandlebarsError::new(format!(
            "TypeError: Cannot read properties of {} (reading '{block}')",
            if options.is_some_and(|options| options.as_json() == Some(&Value::Null)) {
                "null"
            } else {
                "undefined"
            }
        ))),
    }
}

/// `text` escaped as Handlebars escapes it, with a line break for each of its own but the last.
fn lines_html(text: &str) -> String {
    escape_html(text.trim_end_matches(['\r', '\n']))
        .replace("\r\n", "\n")
        .replace(['\r', '\n'], "<br/>")
}

impl Helpers for EmailHelpers {
    fn has(&self, name: &str) -> bool {
        EMAIL_HELPERS.contains(&name) || TYPED_TEXT_HELPERS.contains(&name)
    }

    fn call<'a>(
        &self,
        name: &str,
        call: &HelperCall<'a, '_>,
    ) -> Result<JsValue<'a>, HandlebarsError> {
        let text = match name {
            "ifCond" | "ifNotCond" => if_cond(call, name == "ifCond")?,
            "concat" => call
                .params()
                .iter()
                .map(|value| {
                    if value.is_nullish() {
                        String::new()
                    } else {
                        value.to_js_string()
                    }
                })
                .collect(),
            "brandName" => brand_name(call),
            "brandNameHtml" => escape_html(&brand_name(call)),
            "detailCardStart" => {
                if call.params().is_empty() {
                    call.set_data_slot(
                        DETAIL_CARD_DATA_KEY,
                        Rc::new(RefCell::new(detail_card(0.0, true))),
                    );
                }
                String::new()
            }
            "detailCardDivider" => detail_card_divider(call)?,
            "detailCardEnd" => {
                if let Some(card) = open_card(call) {
                    let rows = js_to_number(&JsValue::Json(&card.borrow()).lookup("rows"));
                    *card.borrow_mut() = detail_card(rows, false);
                }
                String::new()
            }
            "t" | "tHtml" => {
                let words = Words::of(email_language(call, 1));
                let text =
                    email_words::with_duration_words_held(&words.text(&as_text(&arg(call, 0))));
                if name == "t" {
                    text
                } else {
                    escape_html(&text)
                }
            }
            "tt" | "ttHtml" => {
                let words = Words::of(email_language(call, 1));
                let text = words.template(&as_text(&arg(call, 0)), &template_values(call, 1));
                if name == "tt" {
                    text
                } else {
                    escape_html(&text)
                }
            }
            "ttMailtoHtml" => return Ok(JsValue::safe(sentence_with_mailto_html(call))),
            "tp" => {
                let words = Words::of(email_language(call, 3));
                let count = match arg(call, 2) {
                    Arg::Param(value) => js_to_number(&value),
                    _ => f64::NAN,
                };
                words.plural(
                    &as_text(&arg(call, 0)),
                    &as_text(&arg(call, 1)),
                    if count.is_finite() { count } else { 0.0 },
                    &template_values(call, 3),
                )
            }
            // `writeEmailNumber`: a number as the email's language writes it. In English
            // that is `String(value)`; in another, the server's locales do not yet say
            // how it writes numbers, so it is `String(value)` there too.
            "tNumber" => match arg(call, 0) {
                Arg::Param(value) if value.is_nullish() => String::new(),
                value => as_text(&value),
            },
            "emailStart" | "emailEnd" => {
                let start = !is_right_to_left_email(call, 0);
                if start == (name == "emailStart") {
                    "left"
                } else {
                    "right"
                }
                .to_string()
            }
            "emailValueDirAttribute" => {
                let direction = email_words::email_value_direction(&as_text(&arg(call, 0)));
                return Ok(JsValue::safe(format!(" dir=\"{}\"", direction.as_str())));
            }
            "emailHtmlValue" => {
                return Ok(JsValue::safe(email_words::email_html_value(&as_text(
                    &arg(call, 0),
                ))))
            }
            "linesHtml" => return Ok(JsValue::safe(lines_html(&as_text(&arg(call, 0))))),
            "textWithLinksHtml" => {
                let html = SafeHtml::new().text_with_links(&as_text(&arg(call, 0)));
                return Ok(JsValue::safe(html.into_string()));
            }
            _ => return Err(HandlebarsError::new(format!("Missing helper: \"{name}\""))),
        };
        Ok(JsValue::string(text))
    }
}

// ============================================================================
// An email, rendered (MailService.renderEmail)
// ============================================================================

/// OneUptime's own name (`ONEUPTIME_PRODUCT_NAME`).
pub const ONEUPTIME_PRODUCT_NAME: &str = "OneUptime";

/// What an email says before it is rendered: Node's `EmailEnvelope`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmailEnvelope {
    /// Its subject: a template, unless it is literal.
    #[serde(default)]
    pub subject: String,
    /// Whether the subject is sent exactly as it is.
    #[serde(default)]
    pub is_subject_literal: bool,
    /// The template it is written with (`EmailTemplateType`: a file name).
    #[serde(default)]
    pub template_type: Option<String>,
    /// The template's, or the body's, variables.
    #[serde(default)]
    pub vars: Map<String, Value>,
    /// Its own body, a template, when it names no template.
    #[serde(default)]
    pub body: Option<String>,
    /// The language its own words are in.
    #[serde(default)]
    pub language: Option<String>,
}

impl EmailEnvelope {
    /// An email that says `message` below its `subject`, which is sent as it is.
    pub fn simple_message(subject: &str, message: &SafeHtml) -> Self {
        Self {
            subject: subject.to_owned(),
            is_subject_literal: true,
            template_type: Some("SimpleMessage.hbs".to_owned()),
            vars: Map::from_iter([
                ("subject".to_owned(), Value::from(subject)),
                ("message".to_owned(), Value::from(message.as_str())),
            ]),
            ..Self::default()
        }
    }
}

/// An email's subject and HTML body, as it is sent (Node's `RenderedEmail`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenderedEmail {
    /// Its subject.
    pub subject: String,
    /// Its HTML body.
    pub body: String,
}

/// How an installation that renamed itself names and shows itself
/// (`EnterpriseEdition.getProductBranding()`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EmailBranding {
    /// The product's name.
    pub product_name: Option<String>,
    /// The product's website.
    pub website_url: Option<String>,
    /// The product's logo, when every mail client draws it (`isLogoEmailSafe`): the image
    /// itself as a `data:` address, which goes inside the email, so opening it fetches nothing.
    pub email_logo_url: Option<String>,
}

/// What every email this server sends is rendered with.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EmailRenderSettings {
    /// How the installation names and shows itself: none on the Community Edition.
    pub branding: Option<EmailBranding>,
    /// Whether this is OneUptime Cloud (`IsBillingEnabled`), whose emails name
    /// OneUptime's support rather than the server's admin.
    pub is_billing_enabled: bool,
    /// The server's own support address, where its admins set one (Help and Support):
    /// read only on a self-hosted server.
    pub server_support_email: Option<String>,
    /// The year an email says it is, when it names none: the current year when unset.
    pub year: Option<String>,
}

/// The variables that name and show the installation (`BRAND_VARIABLE_NAMES`).
pub const BRAND_VARIABLE_NAMES: [&str; 5] = [
    "brandProductName",
    "isBrandRenamed",
    "brandWebsiteUrl",
    "brandLogoUrl",
    "oneUptimeLogoUrl",
];

/// The variables that say whether the server is self-hosted (`SERVER_KIND_VARIABLE_NAMES`).
pub const SERVER_KIND_VARIABLE_NAMES: [&str; 2] = ["isSelfHosted", "serverSupportEmail"];

/// The variables that say the email's language (`EMAIL_LANGUAGE_VARIABLE_NAMES`).
pub const EMAIL_LANGUAGE_VARIABLE_NAMES: [&str; 3] =
    ["emailLanguage", "emailDirection", "isEmailRightToLeft"];

/// Whether `text` is not empty once JavaScript trims it.
fn is_non_blank(text: &str) -> bool {
    !text.trim_matches(is_js_space).is_empty()
}

/// How the installation names and shows itself (`getEmailBrandingVariables`).
pub fn email_branding_variables(branding: Option<&EmailBranding>) -> Vec<(&'static str, String)> {
    let product_name = branding
        .and_then(|branding| branding.product_name.as_deref())
        .filter(|name| is_non_blank(name))
        .map_or(ONEUPTIME_PRODUCT_NAME, |name| {
            name.trim_matches(is_js_space)
        });
    let is_renamed = product_name != ONEUPTIME_PRODUCT_NAME;
    let mut variables = vec![("brandProductName", product_name.to_string())];
    if is_renamed {
        variables.push(("isBrandRenamed", "true".to_string()));
        if let Some(website) = branding
            .and_then(|branding| branding.website_url.as_deref())
            .filter(|website| !website.is_empty())
        {
            variables.push(("brandWebsiteUrl", website.to_string()));
        }
    }
    let logo = branding
        .and_then(|branding| branding.email_logo_url.as_deref())
        .filter(|logo| !logo.is_empty());
    if let Some(logo) = logo {
        variables.push(("brandLogoUrl", logo.to_string()));
    } else if !is_renamed && !EmailLogo::data_url().is_empty() {
        variables.push(("oneUptimeLogoUrl", EmailLogo::data_url().to_string()));
    }
    variables
}

/// Whether the server is self-hosted, and its own support address
/// (`getEmailServerKindVariables`).
pub fn email_server_kind_variables(
    is_billing_enabled: bool,
    server_support_email: Option<&str>,
) -> Vec<(&'static str, String)> {
    if is_billing_enabled {
        return Vec::new();
    }
    let address = server_support_email
        .unwrap_or_default()
        .trim_matches(is_js_space);
    let mut variables = vec![("isSelfHosted", "true".to_string())];
    if !address.is_empty() {
        variables.push(("serverSupportEmail", address.to_string()));
    }
    variables
}

/// A subject's own words naming the installation's product, where it renamed itself
/// (`withBrandedSubject`).
pub fn with_branded_subject(subject: &str, is_renamed: bool) -> String {
    if is_renamed {
        replace_product_name(subject, "{{{brandProductName}}}")
    } else {
        subject.to_string()
    }
}

/// `text` with each "OneUptime" that is the product's name written as `product_name`
/// (`ProductBrandingUtil.replaceProductName`, whose `PRODUCT_NAME_WORD` is
/// `/(^|[^A-Za-z0-9_\-/.@])OneUptime(s?)(?![A-Za-z0-9_/@]|\.[A-Za-z0-9])/g`).
pub fn replace_product_name(text: &str, product_name: &str) -> String {
    if !text.contains(ONEUPTIME_PRODUCT_NAME) || !is_non_blank(product_name) {
        return text.to_string();
    }
    let joins_before =
        |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '/' | '.' | '@');
    let joins_after = |rest: &str| {
        let mut chars = rest.chars();
        match chars.next() {
            Some(c) if c.is_ascii_alphanumeric() || matches!(c, '_' | '/' | '@') => true,
            Some('.') => chars.next().is_some_and(|c| c.is_ascii_alphanumeric()),
            _ => false,
        }
    };
    // The product's name at `name_at`, and its `s`, with nothing that joins it after.
    let name_at = |name_at: usize| -> Option<(usize, usize, &'static str)> {
        let after_name = name_at + ONEUPTIME_PRODUCT_NAME.len();
        if !text.get(name_at..)?.starts_with(ONEUPTIME_PRODUCT_NAME) {
            return None;
        }
        let after = text.get(after_name..).unwrap_or_default();
        if after.starts_with('s') && !joins_after(after.get(1..).unwrap_or_default()) {
            Some((name_at, after_name + 1, "s"))
        } else if !joins_after(after) {
            Some((name_at, after_name, ""))
        } else {
            None
        }
    };
    let mut replaced = String::with_capacity(text.len());
    let mut written = 0;
    let mut at = 0;
    while let Some(c) = text.get(at..).and_then(|rest| rest.chars().next()) {
        // `^`, then a character that does not join a word, before the name.
        let matched = (if at == 0 { name_at(0) } else { None }).or_else(|| {
            (!joins_before(c))
                .then(|| name_at(at + c.len_utf8()))
                .flatten()
        });
        match matched {
            Some((start, end, genitive)) => {
                replaced.push_str(text.get(written..start).unwrap_or_default());
                replaced.push_str(product_name);
                replaced.push_str(genitive);
                written = end;
                at = end;
            }
            None => at += c.len_utf8(),
        }
    }
    replaced.push_str(text.get(written..).unwrap_or_default());
    replaced
}

/// The link to what an email is about (`EmailSize.getRecordLink`): `detailsUrl`, then
/// the first `*ViewLink` (by name: the variables keep no order), when it is a web
/// address.
pub fn record_link(vars: &Map<String, Value>) -> Option<String> {
    let candidates = vars.get("detailsUrl").into_iter().chain(
        vars.iter()
            .filter(|(name, _)| name.ends_with("ViewLink"))
            .map(|(_, value)| value),
    );
    candidates
        .map(|value| {
            if value.is_null() {
                String::new()
            } else {
                JsValue::Json(value)
                    .to_js_string()
                    .trim_matches(is_js_space)
                    .to_string()
            }
        })
        .find(|link| {
            ["http://", "https://"].iter().any(|scheme| {
                link.get(..scheme.len())
                    .is_some_and(|start| start.eq_ignore_ascii_case(scheme))
            })
        })
}

/// The email `envelope` says, rendered as Node's `MailService.render` renders it - or,
/// without `with_images`, as an email is sent when a mail service would not take its
/// images: its header shows the product's name alone, not a logo that cannot go with it.
pub fn render_email(
    envelope: &EmailEnvelope,
    settings: &EmailRenderSettings,
    with_images: bool,
) -> Result<RenderedEmail, EmailRenderError> {
    let mut vars = envelope.vars.clone();
    if !vars
        .get("year")
        .is_some_and(|year| JsValue::Json(year).is_truthy())
    {
        let year = settings
            .year
            .clone()
            .unwrap_or_else(|| chrono::Datelike::year(&chrono::Local::now()).to_string());
        vars.insert("year".to_string(), Value::String(year));
    }
    let mut brand = email_branding_variables(settings.branding.as_ref());
    if !with_images {
        brand.retain(|(name, value)| match *name {
            "oneUptimeLogoUrl" => false,
            "brandLogoUrl" => !value.starts_with("data:"),
            _ => true,
        });
    }
    let is_renamed = brand
        .iter()
        .any(|(name, value)| *name == "isBrandRenamed" && value == "true");
    let support_email = if settings.is_billing_enabled {
        None
    } else {
        settings.server_support_email.as_deref()
    };
    let server_kind = email_server_kind_variables(settings.is_billing_enabled, support_email);
    let language = ou_i18n::email_language_variables_map(envelope.language.as_deref());
    for name in BRAND_VARIABLE_NAMES
        .iter()
        .chain(SERVER_KIND_VARIABLE_NAMES.iter())
        .chain(EMAIL_LANGUAGE_VARIABLE_NAMES.iter())
    {
        vars.remove(*name);
    }
    for (name, value) in brand.into_iter().chain(server_kind).chain(
        language
            .into_iter()
            .map(|(name, value)| (name, value.to_string())),
    ) {
        vars.insert(name.to_string(), Value::String(value));
    }
    let link = record_link(&vars);
    let context = Value::Object(vars);
    let compiled = match envelope
        .template_type
        .as_deref()
        .filter(|name| !name.is_empty())
    {
        Some(name) => render_email_template(name, &context)?,
        None => render_email_text(envelope.body.as_deref().unwrap_or_default(), &context)?,
    };
    let body = EmailSize::link_truncated_text_notes(&compiled, link.as_deref());
    let subject = if envelope.is_subject_literal {
        envelope.subject.clone()
    } else {
        render_email_text(
            &with_branded_subject(&envelope.subject, is_renamed),
            &context,
        )?
    };
    Ok(RenderedEmail { subject, body })
}

#[cfg(test)]
mod owner_status_updates_tests {
    use super::*;
    use serde_json::json;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn owner_status_updates_partial_renders_switch_off_or_keeps_original_sentence() -> TestResult {
        let on_html = render_email_template("MonitorOwnerAdded.hbs", &json!({}))?;
        assert!(
            on_html.contains("You will be notified when the status of this monitor changes."),
            "expected original sentence when switch is on: {on_html}"
        );
        assert!(
            !on_html.contains("is off for you."),
            "unexpected off-notice when switch is on: {on_html}"
        );

        let off_html = render_email_template(
            "MonitorOwnerAdded.hbs",
            &json!({
                "futureUpdatesSwitchOff": true,
                "futureUpdatesSwitchName": "Monitor status changed",
                "futureUpdatesReason": "to hear when this monitor goes down or comes back",
                "futureUpdatesSettingsUrl": "https://oneuptime.example.com/dashboard/p1/user-settings/notification-settings?tab=monitoring",
            }),
        )?;
        assert!(
            !off_html.contains("You will be notified when the status of this monitor changes."),
            "must not promise future updates when switch is off: {off_html}"
        );
        assert!(
            off_html.contains("Monitor status changed</strong> is off for you. Turn it on in your <a class=\"st-Link\" href=\"https://oneuptime.example.com/dashboard/p1/user-settings/notification-settings?tab&#x3D;monitoring\" style=\"color: #111111; font-weight: 500; text-decoration: underline;\">notification settings</a> to hear when this monitor goes down or comes back."),
            "unexpected off-notice html: {off_html}"
        );

        let off_without_url = render_email_template(
            "StatusPageOwnerAdded.hbs",
            &json!({
                "futureUpdatesSwitchOff": true,
                "futureUpdatesSwitchName": "Status page announcement posted",
                "futureUpdatesReason": "to hear when new announcements are posted on this status page",
            }),
        )?;
        assert!(
            !off_without_url.contains("You will be notified when new announcements are posted"),
            "{off_without_url}"
        );
        assert!(
            off_without_url.contains("Status page announcement posted</strong> is off for you. Turn it on in your notification settings to hear when new announcements are posted on this status page."),
            "{off_without_url}"
        );
        Ok(())
    }
}
