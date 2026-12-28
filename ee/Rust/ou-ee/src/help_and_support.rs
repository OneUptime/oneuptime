//! Enterprise Help & Support rules, configuration seeding, and White-Label
//! partial-update/wire-response formatting (`#14482`).
//!
//! Ports Node's `packages/Common/Types/HelpAndSupport/{HelpAndSupport,HelpAndSupportAnswer,HelpAndSupportSeed}.ts`,
//! `ee/Server/HelpAndSupport/{API/HelpAndSupportAPI,HelpAndSupportSeeding}.ts`, and
//! `ee/Server/WhiteLabel/WhiteLabelSettings.ts`.

use crate::governance::{validate_branding_image_data_url, BrandingSettings, SniffedImageKind};
use chrono::{DateTime, SecondsFormat, Utc};
use ou_config::{js, EnvSource};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use url::Url;

/// Maximum length of a white-label product name (`PRODUCT_NAME_MAX_LENGTH`).
pub const PRODUCT_NAME_MAX_LENGTH: usize = 50;

/// Maximum length of a white-label website URL (`WEBSITE_URL_MAX_LENGTH`).
pub const WEBSITE_URL_MAX_LENGTH: usize = 500;

/// Maximum length of a Help & Support link (`HELP_LINK_MAX_LENGTH`).
pub const HELP_LINK_MAX_LENGTH: usize = 2000;

/// Maximum length of an SSO invite message (`INVITE_MESSAGE_MAX_LENGTH`).
pub const INVITE_MESSAGE_MAX_LENGTH: usize = 1000;

/// Key stored inside `GlobalConfig.helpAndSupport` recording seeded items (`SEEDED_ITEMS_KEY`).
pub const SEEDED_ITEMS_KEY: &str = "seededFromConfiguration";

/// Message returned when a white-label `PUT /branding/settings` carries no recognized key.
pub const NOTHING_TO_SAVE_MESSAGE: &str =
    "Send the product name, the website or an image to change.";

/// Message returned for an invalid white-label website URL.
pub const WEBSITE_URL_MESSAGE: &str =
    "The website must be a web address that starts with http:// or https://.";

// ============================================================================
// Help and Support Pure Rules & Seeding
// ============================================================================

/// Every Help and Support placement (`HelpItem`), in settings-page display order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HelpItem {
    /// Help > Support Email, error screens.
    SupportEmail,
    /// Help > Chat on Slack.
    Chat,
    /// Help > Request Demo.
    RequestDemo,
    /// Help > Give feedback.
    GiveFeedback,
    /// Footer Help & Support link / Accounts Contact link.
    HelpLink,
    /// Report a bug or request a feature on GitHub.
    GitHub,
    /// Get the mobile app prompts.
    MobileApp,
    /// SSO "You need to be invited." screen message.
    InviteMessage,
}

/// All 8 Help and Support items in settings-page display order (`HELP_ITEMS`).
pub const HELP_ITEMS: [HelpItem; 8] = [
    HelpItem::SupportEmail,
    HelpItem::Chat,
    HelpItem::RequestDemo,
    HelpItem::GiveFeedback,
    HelpItem::HelpLink,
    HelpItem::GitHub,
    HelpItem::MobileApp,
    HelpItem::InviteMessage,
];

/// The 6 items returned to signed-in users by `GET /global-config/help-and-support/links`
/// (`HELP_AND_SUPPORT_LINKS_ITEMS`).
pub const HELP_AND_SUPPORT_LINKS_ITEMS: [HelpItem; 6] = [
    HelpItem::SupportEmail,
    HelpItem::Chat,
    HelpItem::HelpLink,
    HelpItem::RequestDemo,
    HelpItem::MobileApp,
    HelpItem::GitHub,
];

impl HelpItem {
    /// Parses a wire `HelpItem` name.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "supportEmail" => Some(Self::SupportEmail),
            "chat" => Some(Self::Chat),
            "requestDemo" => Some(Self::RequestDemo),
            "giveFeedback" => Some(Self::GiveFeedback),
            "helpLink" => Some(Self::HelpLink),
            "gitHub" => Some(Self::GitHub),
            "mobileApp" => Some(Self::MobileApp),
            "inviteMessage" => Some(Self::InviteMessage),
            _ => None,
        }
    }

    /// Canonical camelCase wire name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SupportEmail => "supportEmail",
            Self::Chat => "chat",
            Self::RequestDemo => "requestDemo",
            Self::GiveFeedback => "giveFeedback",
            Self::HelpLink => "helpLink",
            Self::GitHub => "gitHub",
            Self::MobileApp => "mobileApp",
            Self::InviteMessage => "inviteMessage",
        }
    }

    /// Environment variable seeding this item on first boot (`HELP_AND_SUPPORT_SEED_VARIABLES`).
    pub const fn seed_env_var(self) -> &'static str {
        match self {
            Self::SupportEmail => "HELP_AND_SUPPORT_SUPPORT_EMAIL",
            Self::Chat => "HELP_AND_SUPPORT_CHAT",
            Self::RequestDemo => "HELP_AND_SUPPORT_REQUEST_DEMO",
            Self::GiveFeedback => "HELP_AND_SUPPORT_GIVE_FEEDBACK",
            Self::HelpLink => "HELP_AND_SUPPORT_HELP_LINK",
            Self::GitHub => "HELP_AND_SUPPORT_GITHUB",
            Self::MobileApp => "HELP_AND_SUPPORT_MOBILE_APP",
            Self::InviteMessage => "HELP_AND_SUPPORT_INVITE_MESSAGE",
        }
    }

    /// Choices allowed for this item (`HELP_ITEM_CHOICES`).
    pub const fn allowed_choices(self) -> &'static [HelpChoice] {
        match self {
            Self::SupportEmail => &[HelpChoice::Default, HelpChoice::Email, HelpChoice::Hidden],
            Self::Chat | Self::HelpLink | Self::MobileApp => {
                &[HelpChoice::Default, HelpChoice::Link, HelpChoice::Hidden]
            }
            Self::RequestDemo | Self::GitHub => &[HelpChoice::Default, HelpChoice::Hidden],
            Self::GiveFeedback => &[
                HelpChoice::Default,
                HelpChoice::Email,
                HelpChoice::Link,
                HelpChoice::Hidden,
            ],
            Self::InviteMessage => &[HelpChoice::Default, HelpChoice::Text],
        }
    }

    /// Returns true for switch-only items (`requestDemo`, `gitHub`).
    pub const fn is_switch(self) -> bool {
        matches!(self, Self::RequestDemo | Self::GitHub)
    }
}

/// Allowed configuration mode for a `HelpItem` (`HelpChoice`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HelpChoice {
    /// OneUptime built-in default.
    Default,
    /// Custom email address.
    Email,
    /// Custom `https://`, `http://`, or `mailto:` URL.
    Link,
    /// Plain-text message.
    Text,
    /// Hide the placement.
    Hidden,
}

impl HelpChoice {
    /// Parses a wire `HelpChoice` name.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "default" => Some(Self::Default),
            "email" => Some(Self::Email),
            "link" => Some(Self::Link),
            "text" => Some(Self::Text),
            "hidden" => Some(Self::Hidden),
            _ => None,
        }
    }

    /// Canonical camelCase wire name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Email => "email",
            Self::Link => "link",
            Self::Text => "text",
            Self::Hidden => "hidden",
        }
    }
}

/// Stored choice + optional value for a single `HelpItem`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelpItemSetting {
    /// Active choice.
    pub choice: HelpChoice,
    /// Associated address, URL, or text (`None` for `Default` / `Hidden`).
    pub value: Option<String>,
}

impl Default for HelpItemSetting {
    fn default() -> Self {
        Self {
            choice: HelpChoice::Default,
            value: None,
        }
    }
}

/// Complete map of every `HelpItem` to its sanitized setting.
pub type HelpAndSupportConfig = BTreeMap<HelpItem, HelpItemSetting>;

/// A validated single-item change posted to `POST /global-config/help-and-support`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelpItemChange {
    /// Target item.
    pub item: HelpItem,
    /// Validated new setting.
    pub setting: HelpItemSetting,
}

/// A configuration seed value that failed validation (`HelpAndSupportSeedProblem`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HelpAndSupportSeedProblem {
    /// Item name.
    pub item: String,
    /// Source environment variable name.
    pub variable: String,
    /// Human-readable refusal reason.
    pub problem: String,
}

/// Result of parsing `HELP_AND_SUPPORT_*` environment variables (`HelpAndSupportSeed`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HelpAndSupportSeed {
    /// What each valid value asks for, OneUptime's default included.
    pub changes: Vec<HelpItemChange>,
    /// Invalid environment variable values to report to admins.
    pub problems: Vec<HelpAndSupportSeedProblem>,
}

/// Full response returned by `GET`/`POST /global-config/help-and-support` (`HelpAndSupportAnswer`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HelpAndSupportAnswerJson {
    /// Non-default settings map (`{ [item]: { choice, value? } }`).
    pub settings: Value,
    /// Whether `BILLING_ENABLED=true`.
    pub is_one_uptime_cloud: bool,
    /// `GlobalConfig.adminNotificationEmail`, if configured.
    pub admin_notification_email: Option<String>,
    /// Whether the server can publicly send email.
    pub can_send_email: bool,
    /// Whether white-label branding renames the product from `"OneUptime"`.
    pub is_product_renamed: bool,
    /// Items currently retaining their seeded configuration values.
    pub seeded_items: Vec<String>,
    /// Environment seed validation problems.
    pub seed_problems: Vec<HelpAndSupportSeedProblem>,
}

fn has_control_char(value: &str, allow_newlines: bool) -> bool {
    value.chars().any(|c| {
        let code = u32::from(c);
        if allow_newlines && code == 0x0A {
            return false;
        }
        code < 0x20 || (0x7F..=0x9F).contains(&code)
    })
}

fn has_unsafe_char(value: &str) -> bool {
    value
        .chars()
        .any(|c| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | '`' | '\\'))
}

fn is_valid_simple_email(address: &str) -> bool {
    let Some((local, domain)) = address.split_once('@') else {
        return false;
    };
    if local.is_empty() || domain.is_empty() || domain.contains('@') {
        return false;
    }
    let Some((d_left, tld)) = domain.rsplit_once('.') else {
        return false;
    };
    !d_left.is_empty()
        && tld.len() >= 2
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && !domain.contains("..")
}

/// Validates an email address for Help & Support (`getHelpEmailProblem`).
pub fn validate_help_email(value: Option<&Value>) -> Result<String, &'static str> {
    let raw = value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("Enter the email address people should write to.")?;
    if has_unsafe_char(raw) || has_control_char(raw, false) || !is_valid_simple_email(raw) {
        return Err(
            "Enter one email address, written as name@example.com, without a name or angle brackets.",
        );
    }
    Ok(raw.to_ascii_lowercase())
}

/// Validates an `https://`, `http://`, or `mailto:` link (`getHelpLinkProblem`).
pub fn validate_help_link(value: Option<&Value>) -> Result<String, &'static str> {
    const INVALID_MSG: &str =
        "Enter a whole link, such as https://help.example.com, without spaces or quotes.";
    const SCHEME_MSG: &str = "Use a link that starts with https://, http:// or mailto:. Other kinds of links can run code in the browser, so they are refused.";

    let raw = value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("Enter the link people should open.")?;
    if js::utf16_len(raw) > HELP_LINK_MAX_LENGTH {
        return Err("The link can be at most 2000 characters.");
    }
    let parsed = Url::parse(raw).ok();
    if let Some(ref url) = parsed {
        if !matches!(url.scheme(), "https" | "http" | "mailto") {
            return Err(SCHEME_MSG);
        }
    }
    let Some(url) = parsed else {
        return Err(INVALID_MSG);
    };
    if has_unsafe_char(raw) || has_control_char(raw, false) {
        return Err(INVALID_MSG);
    }
    let lc = raw.to_ascii_lowercase();
    if url.scheme() == "mailto" {
        let rest = &raw["mailto:".len()..];
        let before_query = rest.split('?').next().unwrap_or("");
        let addrs: Vec<&str> = before_query.split(',').map(str::trim).collect();
        if !addrs.is_empty()
            && addrs
                .iter()
                .all(|a| validate_help_email(Some(&Value::String((*a).to_string()))).is_ok())
        {
            return Ok(raw.to_string());
        }
        return Err(INVALID_MSG);
    }
    let starts_whole = lc.starts_with("https://") || lc.starts_with("http://");
    let after_scheme = if lc.starts_with("https://") {
        &raw["https://".len()..]
    } else {
        &raw["http://".len()..]
    };
    let valid_host_start = after_scheme
        .chars()
        .next()
        .is_some_and(|c| !matches!(c, '/' | '?' | '#'));
    if !starts_whole
        || !valid_host_start
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(INVALID_MSG);
    }
    Ok(raw.to_string())
}

/// Normalizes and validates plain text for `inviteMessage` (`getInviteMessageProblem`).
pub fn validate_invite_message(value: Option<&Value>) -> Result<String, &'static str> {
    let raw = value
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or("Write the message, or go back to the default.")?;
    let normalized = raw
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\t', " ")
        .split('\n')
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string();
    if js::utf16_len(&normalized) > INVITE_MESSAGE_MAX_LENGTH {
        return Err("The message can be at most 1000 characters.");
    }
    if normalized.contains('<') || normalized.contains('>') {
        return Err("The message is shown as plain text, so it can't contain < or >. Links and email addresses in it become links by themselves.");
    }
    if has_control_char(&normalized, true) {
        return Err("The message can hold letters, numbers, punctuation and line breaks only.");
    }
    Ok(normalized)
}

fn validate_item_choice_value(
    item: HelpItem,
    choice_raw: Option<&str>,
    value: Option<&Value>,
) -> Result<HelpItemSetting, &'static str> {
    let choice = choice_raw
        .and_then(HelpChoice::parse)
        .filter(|c| item.allowed_choices().contains(c))
        .ok_or("Pick one of the choices this setting has, then save again.")?;
    let kept_value = match choice {
        HelpChoice::Email => Some(validate_help_email(value)?),
        HelpChoice::Link => Some(validate_help_link(value)?),
        HelpChoice::Text => Some(validate_invite_message(value)?),
        HelpChoice::Default | HelpChoice::Hidden => None,
    };
    Ok(HelpItemSetting {
        choice,
        value: kept_value,
    })
}

/// Parses and validates a single-item change body `{ item, choice, value }` (`readHelpItemChange`).
pub fn read_help_item_change(body: &Value) -> Result<HelpItemChange, &'static str> {
    let obj = body.as_object();
    let item = obj
        .and_then(|m| m.get("item"))
        .and_then(Value::as_str)
        .and_then(HelpItem::parse)
        .ok_or("Pick one of the places this page lists, then save again.")?;
    let choice = obj.and_then(|m| m.get("choice")).and_then(Value::as_str);
    let value = obj.and_then(|m| m.get("value"));
    let setting = validate_item_choice_value(item, choice, value)?;
    Ok(HelpItemChange { item, setting })
}

/// Default settings with every item set to `Default`.
pub fn default_help_and_support_config() -> HelpAndSupportConfig {
    HELP_ITEMS
        .into_iter()
        .map(|item| (item, HelpItemSetting::default()))
        .collect()
}

/// Reads stored `GlobalConfig.helpAndSupport` JSON safely (`readHelpAndSupportSettings`).
pub fn read_help_and_support_settings(stored: Option<&Value>) -> HelpAndSupportConfig {
    let mut out = default_help_and_support_config();
    let Some(obj) = stored.and_then(Value::as_object) else {
        return out;
    };
    for item in HELP_ITEMS {
        let Some(entry) = obj.get(item.as_str()).and_then(Value::as_object) else {
            continue;
        };
        let choice = entry.get("choice").and_then(Value::as_str);
        if let Ok(setting) = validate_item_choice_value(item, choice, entry.get("value")) {
            out.insert(item, setting);
        }
    }
    out
}

fn to_help_and_support_map(
    config: &HelpAndSupportConfig,
    items: &[HelpItem],
) -> Map<String, Value> {
    let mut map = Map::new();
    for &item in items {
        if let Some(setting) = config.get(&item) {
            if setting.choice == HelpChoice::Default {
                continue;
            }
            let entry = match &setting.value {
                Some(v) => json!({ "choice": setting.choice.as_str(), "value": v }),
                None => json!({ "choice": setting.choice.as_str() }),
            };
            map.insert(item.as_str().to_string(), entry);
        }
    }
    map
}

/// Serializes non-default settings for `items` into Node's `{ [item]: { choice, value? } }` wire JSON.
pub fn to_help_and_support_json(config: &HelpAndSupportConfig, items: &[HelpItem]) -> Value {
    Value::Object(to_help_and_support_map(config, items))
}

/// Reads the `seededFromConfiguration` items still non-default (`readSeededItems`).
pub fn read_seeded_items(stored: Option<&Value>) -> Vec<HelpItem> {
    let Some(listed) = stored
        .and_then(Value::as_object)
        .and_then(|m| m.get(SEEDED_ITEMS_KEY))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let names: Vec<&str> = listed.iter().filter_map(Value::as_str).collect();
    let cfg = read_help_and_support_settings(stored);
    HELP_ITEMS
        .into_iter()
        .filter(|item| {
            names.contains(&item.as_str())
                && cfg
                    .get(item)
                    .is_some_and(|s| s.choice != HelpChoice::Default)
        })
        .collect()
}

/// Applies one validated `change` on top of `stored`, preserving all other items and updating
/// `seededFromConfiguration` (`withSeededItemsKept`).
pub fn apply_help_item_change(stored: Option<&Value>, change: &HelpItemChange) -> Value {
    let mut cfg = read_help_and_support_settings(stored);
    cfg.insert(change.item, change.setting.clone());
    let mut json = to_help_and_support_map(&cfg, &HELP_ITEMS);
    let seeded: Vec<Value> = read_seeded_items(stored)
        .into_iter()
        .filter(|&i| i != change.item)
        .map(|i| Value::String(i.as_str().to_string()))
        .collect();
    if !seeded.is_empty() {
        json.insert(SEEDED_ITEMS_KEY.to_string(), Value::Array(seeded));
    }
    Value::Object(json)
}

fn has_url_scheme(text: &str) -> bool {
    let Some((scheme, _)) = text.split_once(':') else {
        return false;
    };
    let mut chars = scheme.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
}

fn seed_value_to_choice(item: HelpItem, raw: &str) -> Option<(String, Option<String>)> {
    let text = raw.trim();
    if text.is_empty() {
        return None;
    }
    let word = text.to_ascii_lowercase();
    if word == "default" {
        return Some((word, None));
    }
    match item {
        HelpItem::RequestDemo | HelpItem::GitHub => {
            if matches!(word.as_str(), "shown" | "show" | "true" | "yes") {
                Some(("default".to_string(), None))
            } else if matches!(word.as_str(), "hidden" | "hide" | "false" | "no") {
                Some(("hidden".to_string(), None))
            } else {
                Some((text.to_string(), None))
            }
        }
        _ if matches!(word.as_str(), "hidden" | "hide") => Some(("hidden".to_string(), None)),
        HelpItem::SupportEmail => Some(("email".to_string(), Some(text.to_string()))),
        HelpItem::Chat | HelpItem::HelpLink | HelpItem::MobileApp => {
            Some(("link".to_string(), Some(text.to_string())))
        }
        HelpItem::InviteMessage => Some(("text".to_string(), Some(text.to_string()))),
        HelpItem::GiveFeedback => {
            let choice = if has_url_scheme(text) {
                "link"
            } else {
                "email"
            };
            Some((choice.to_string(), Some(text.to_string())))
        }
    }
}

/// Parses `HELP_AND_SUPPORT_*` configuration variables (`readHelpAndSupportSeed`).
pub fn read_help_and_support_seed(env: &EnvSource) -> HelpAndSupportSeed {
    let mut seed = HelpAndSupportSeed::default();
    for item in HELP_ITEMS {
        let variable = item.seed_env_var();
        let Some(raw) = env.get(variable) else {
            continue;
        };
        let Some((choice, value)) = seed_value_to_choice(item, raw) else {
            continue;
        };
        let allowed =
            HelpChoice::parse(&choice).is_some_and(|c| item.allowed_choices().contains(&c));
        if !allowed {
            let problem = if item.is_switch() {
                "Use \"shown\" or \"hidden\"."
            } else {
                "This setting cannot be hidden. Leave it empty to keep OneUptime's default."
            };
            seed.problems.push(HelpAndSupportSeedProblem {
                item: item.as_str().to_string(),
                variable: variable.to_string(),
                problem: problem.to_string(),
            });
            continue;
        }
        let body = json!({
            "item": item.as_str(),
            "choice": choice,
            "value": value,
        });
        match read_help_item_change(&body) {
            Ok(change) => seed.changes.push(change),
            Err(problem) => seed.problems.push(HelpAndSupportSeedProblem {
                item: item.as_str().to_string(),
                variable: variable.to_string(),
                problem: problem.to_string(),
            }),
        }
    }
    seed
}

/// Converts a parsed seed into the JSON written to `GlobalConfig.helpAndSupport`,
/// or `None` when nothing moves off defaults (`toSeededHelpAndSupportJSON`).
pub fn to_seeded_help_and_support_json(seed: &HelpAndSupportSeed) -> Option<Value> {
    let mut cfg = default_help_and_support_config();
    let mut seeded = Vec::with_capacity(seed.changes.len());
    for change in &seed.changes {
        if change.setting.choice != HelpChoice::Default {
            cfg.insert(change.item, change.setting.clone());
            seeded.push(Value::String(change.item.as_str().to_string()));
        }
    }
    if seeded.is_empty() {
        return None;
    }
    let mut map = to_help_and_support_map(&cfg, &HELP_ITEMS);
    map.insert(SEEDED_ITEMS_KEY.to_string(), Value::Array(seeded));
    Some(Value::Object(map))
}

/// The variables of `seed` that ask for something else than `saved` holds, which are not applied
/// (`getUnappliedSeedItems`).
pub(crate) fn unapplied_seed_variables(
    seed: &HelpAndSupportSeed,
    saved: &Value,
) -> Vec<&'static str> {
    let held = read_help_and_support_settings(Some(saved));
    seed.changes
        .iter()
        .filter(|change| held.get(&change.item) != Some(&change.setting))
        .map(|change| change.item.seed_env_var())
        .collect()
}

/// Builds Node's `HelpAndSupportAnswer` JSON (`toHelpAndSupportAnswerJSON`).
pub fn build_help_and_support_answer(
    stored: Option<&Value>,
    is_one_uptime_cloud: bool,
    admin_notification_email: Option<String>,
    can_send_email: bool,
    is_product_renamed: bool,
    env: &EnvSource,
) -> HelpAndSupportAnswerJson {
    let settings = read_help_and_support_settings(stored);
    let seeded_items = read_seeded_items(stored)
        .into_iter()
        .map(|i| i.as_str().to_string())
        .collect();
    let seed_problems = read_help_and_support_seed(env).problems;
    HelpAndSupportAnswerJson {
        settings: to_help_and_support_json(&settings, &HELP_ITEMS),
        is_one_uptime_cloud,
        admin_notification_email: admin_notification_email
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        can_send_email,
        is_product_renamed,
        seeded_items,
        seed_problems,
    }
}

// ============================================================================
// White-Label Partial Update & Node Wire Response
// ============================================================================

/// Image slot kind for white-label branding routes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrandingImageKind {
    /// Light background logo (`/api/branding/logo`).
    Logo,
    /// Dark background logo (`/api/branding/dark-logo`).
    DarkLogo,
    /// Browser favicon (`/api/branding/favicon`).
    Favicon,
}

impl BrandingImageKind {
    /// What it is called in a sentence: "The logo must be ...".
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Logo => "logo",
            Self::DarkLogo => "logo for dark backgrounds",
            Self::Favicon => "browser tab icon",
        }
    }

    /// Public path relative to installation root (`/api/branding/...`), optionally versioned.
    pub fn public_path(self, updated_at: Option<DateTime<Utc>>) -> String {
        let base = match self {
            Self::Logo => "/api/branding/logo",
            Self::DarkLogo => "/api/branding/dark-logo",
            Self::Favicon => "/api/branding/favicon",
        };
        match updated_at {
            Some(ts) => format!("{base}?v={}", ts.timestamp_millis()),
            None => base.to_string(),
        }
    }

    /// Download file stem (`logo`, `logo-dark`, `favicon`) used in `Content-Disposition`.
    pub const fn file_stem(self) -> &'static str {
        match self {
            Self::Logo => "logo",
            Self::DarkLogo => "logo-dark",
            Self::Favicon => "favicon",
        }
    }
}

/// File extension for a sniffed branding image kind.
pub const fn image_extension(kind: SniffedImageKind) -> &'static str {
    match kind {
        SniffedImageKind::Png => "png",
        SniffedImageKind::Jpeg => "jpg",
        SniffedImageKind::Gif => "gif",
        SniffedImageKind::Webp => "webp",
        SniffedImageKind::Ico => "ico",
        SniffedImageKind::Svg => "svg",
    }
}

/// Validates a white-label product name (`ProductBrandingUtil.getProductNameProblem`).
pub fn validate_product_name(value: &str) -> Result<(), String> {
    if js::utf16_len(value) > PRODUCT_NAME_MAX_LENGTH {
        return Err(format!(
            "The product name can be at most {PRODUCT_NAME_MAX_LENGTH} characters."
        ));
    }
    if has_control_char(value, false) || value.chars().any(|c| matches!(c, '<' | '>' | '{' | '}')) {
        return Err(
            "The product name can't contain line breaks or the characters < > { }.".to_string(),
        );
    }
    Ok(())
}

/// Validates a white-label website URL (`getWebsiteUrlProblem`).
pub fn validate_website_url(value: &str) -> Result<(), String> {
    if js::utf16_len(value) > WEBSITE_URL_MAX_LENGTH {
        return Err(format!(
            "The website can be at most {WEBSITE_URL_MAX_LENGTH} characters."
        ));
    }
    let lc = value.to_ascii_lowercase();
    if !(lc.starts_with("http://") || lc.starts_with("https://"))
        || value.chars().any(char::is_whitespace)
    {
        return Err(WEBSITE_URL_MESSAGE.to_string());
    }
    let url = Url::parse(value).map_err(|_| WEBSITE_URL_MESSAGE.to_string())?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(WEBSITE_URL_MESSAGE.to_string());
    }
    Ok(())
}

fn parse_optional_text_patch(
    obj: &Map<String, Value>,
    key: &str,
    label: &str,
) -> Result<Option<Option<String>>, String> {
    let Some(val) = obj.get(key) else {
        return Ok(None);
    };
    if val.is_null() {
        return Ok(Some(None));
    }
    let Some(s) = val.as_str() else {
        return Err(format!("The {label} must be text."));
    };
    let trimmed = s.trim();
    Ok(Some((!trimmed.is_empty()).then(|| trimmed.to_string())))
}

fn parse_optional_image_patch(
    obj: &Map<String, Value>,
    key: &str,
    image: BrandingImageKind,
) -> Result<Option<Option<String>>, String> {
    let Some(val) = obj.get(key) else {
        return Ok(None);
    };
    if val.is_null() || val.as_str().is_some_and(str::is_empty) {
        return Ok(Some(None));
    }
    // What is no text cannot be read either.
    let data_url = val.as_str().unwrap_or_default();
    let validated = validate_branding_image_data_url(data_url, image)?;
    Ok(Some(Some(validated.canonical_data_url)))
}

/// Applies Node's partial-update `PUT /branding/settings` body (`{ productName?, websiteUrl?,
/// logo?, darkLogo?, favicon? }`) onto `current`, leaving absent keys untouched.
pub fn apply_white_label_update(
    current: &BrandingSettings,
    raw_body: &[u8],
    now: DateTime<Utc>,
) -> Result<BrandingSettings, String> {
    let body: Value = serde_json::from_slice(raw_body)
        .map_err(|_| "Invalid branding settings JSON".to_string())?;
    let Some(obj) = body.as_object() else {
        return Err(NOTHING_TO_SAVE_MESSAGE.to_string());
    };

    let mut next = current.clone();
    let mut changed = false;

    if let Some(name_patch) = parse_optional_text_patch(obj, "productName", "product name")? {
        if let Some(ref name) = name_patch {
            validate_product_name(name)?;
        }
        next.product_name = name_patch;
        changed = true;
    }
    if let Some(website_patch) = parse_optional_text_patch(obj, "websiteUrl", "website")? {
        if let Some(ref url) = website_patch {
            validate_website_url(url)?;
        }
        next.website_url = website_patch;
        changed = true;
    }
    if let Some(logo_patch) = parse_optional_image_patch(obj, "logo", BrandingImageKind::Logo)? {
        next.logo_data_url = logo_patch;
        changed = true;
    }
    if let Some(dark_patch) =
        parse_optional_image_patch(obj, "darkLogo", BrandingImageKind::DarkLogo)?
    {
        next.dark_logo_data_url = dark_patch;
        changed = true;
    }
    if let Some(fav_patch) = parse_optional_image_patch(obj, "favicon", BrandingImageKind::Favicon)?
    {
        next.favicon_data_url = fav_patch;
        changed = true;
    }

    if !changed {
        return Err(NOTHING_TO_SAVE_MESSAGE.to_string());
    }
    next.updated_at = Some(now);
    Ok(next)
}

fn describe_image(
    data_url: Option<&str>,
    kind: BrandingImageKind,
    updated_at: Option<DateTime<Utc>>,
) -> Value {
    let Some(raw) = data_url else {
        return Value::Null;
    };
    let Ok(img) = validate_branding_image_data_url(raw, kind) else {
        return Value::Null;
    };
    json!({
        "type": img.kind.mime_type(),
        "sizeInBytes": img.bytes.len(),
        "url": kind.public_path(updated_at),
    })
}

/// Formats stored `BrandingSettings` into Node's exact `toWhiteLabelSettingsResponse` JSON:
/// `{ productName, websiteUrl, logo: { type, sizeInBytes, url } | null, darkLogo, favicon, updatedAt }`.
pub fn to_white_label_settings_response(settings: &BrandingSettings) -> Value {
    let product_name = settings
        .product_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && validate_product_name(s).is_ok());
    let website_url = settings
        .website_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && validate_website_url(s).is_ok());
    json!({
        "productName": product_name,
        "websiteUrl": website_url,
        "logo": describe_image(
            settings.logo_data_url.as_deref(),
            BrandingImageKind::Logo,
            settings.updated_at,
        ),
        "darkLogo": describe_image(
            settings.dark_logo_data_url.as_deref(),
            BrandingImageKind::DarkLogo,
            settings.updated_at,
        ),
        "favicon": describe_image(
            settings.favicon_data_url.as_deref(),
            BrandingImageKind::Favicon,
            settings.updated_at,
        ),
        "updatedAt": settings
            .updated_at
            .map(|ts| ts.to_rfc3339_opts(SecondsFormat::Millis, true)),
    })
}
