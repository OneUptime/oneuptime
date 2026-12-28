//! What a RUM application's settings are held to (Node's `RumApplicationService`). Which pages
//! a recording may hold, which event properties stay readable, what counts as frustration, and
//! what product analytics keeps are checked on every write and stored as the recorders read
//! them. A setting that could not do what it says is refused in words that name it: a page path
//! no page can match, or a selector no browser reads, would be something somebody meant to keep
//! out of every recording, recorded.
//!
//! An application made from now on starts with product analytics events on, unless its create
//! says otherwise.

mod css_selector;
mod page_paths;
pub mod replay_gate;
pub mod replay_plan;
pub mod replay_settings;
mod signals;

use crate::js;
use async_trait::async_trait;
use ou_db_pg::{CreateBy, DbError, HookContext, ModelHooks, OnCreate, PgRow, UpdateBy};
use serde_json::{json, Value};
use std::collections::HashSet;

/// Whether an application's visits send product analytics events.
const PRODUCT_ANALYTICS: &str = "isProductAnalyticsEnabled";
const FRUSTRATION_SIGNALS: &str = "sessionReplayFrustrationSignals";
const RECORD_ONLY_PAGES: &str = "sessionReplayRecordOnlyPages";
const NEVER_RECORD_PAGES: &str = "sessionReplayNeverRecordPages";
/// The settings that name pages by their path.
pub const SETTINGS_WITH_PAGE_PATHS: [&str; 3] =
    [RECORD_ONLY_PAGES, NEVER_RECORD_PAGES, FRUSTRATION_SIGNALS];

/// How many months product analytics may be kept, and what it is kept when nobody chose
/// (`PRODUCT_ANALYTICS_RETENTION_MONTHS_OPTIONS`).
const RETENTION_MONTHS: [i64; 4] = [3, 6, 13, 25];
const DEFAULT_RETENTION_MONTHS: i64 = 13;
/// The most property keys a list names, and the longest of them
/// (`PRODUCT_ANALYTICS_USER_PROPERTY_LIMITS`).
const MAX_PROPERTY_KEYS: usize = 20;
const MAX_PROPERTY_KEY_LENGTH: usize = 40;

/// A setting as it is stored, or what is wrong with it, in the words its owner reads.
type Checked<T> = Result<T, String>;

/// Reads one setting as it was sent.
type Check = fn(&Value) -> Checked<Value>;

/// The settings that are checked, in the order Node names what is wrong with them.
const CHECKS: [(&str, Check); 14] = [
    (FRUSTRATION_SIGNALS, signals::checked),
    ("productAnalyticsUserPropertyKeys", checked_trait_keys),
    ("productAnalyticsRetentionInMonths", checked_months),
    (RECORD_ONLY_PAGES, |value| {
        page_paths::checked(value, "Record only these pages")
    }),
    (NEVER_RECORD_PAGES, |value| {
        page_paths::checked(value, "Never record these pages")
    }),
    (
        "sessionReplayReadableEventProperties",
        checked_readable_keys,
    ),
    ("sessionReplayMaskSelectors", |value| {
        const EXAMPLE: &str = "[\".customer-name\", \"#invoice-total\"]";
        replay_settings::checked_selectors(value, "Additional mask selectors", EXAMPLE)
    }),
    ("sessionReplayBlockSelectors", |value| {
        const EXAMPLE: &str = "[\"iframe.payment\", \".id-document\"]";
        replay_settings::checked_selectors(value, "Block selectors", EXAMPLE)
    }),
    ("sessionReplayMaskingMode", |value| {
        replay_settings::checked_choice(value, "Masking mode", &replay_settings::MASKING_MODES)
    }),
    ("sessionReplayConsentMode", |value| {
        replay_settings::checked_choice(value, "Consent", &replay_settings::CONSENT_MODES)
    }),
    ("sessionReplayCaptureTrigger", |value| {
        const TITLE: &str = "When to upload a recording";
        replay_settings::checked_choice(value, TITLE, &replay_settings::CAPTURE_TRIGGERS)
    }),
    ("sessionReplayAllowedOrigins", |value| {
        const KIND: &str = "origins, such as [\"https://app.example.com\"]";
        replay_settings::checked_texts(value, "Allowed origins", KIND)
    }),
    ("sessionReplayIgnoreErrorPatterns", |value| {
        const KIND: &str = "patterns, such as [\"ResizeObserver loop\"]";
        replay_settings::checked_texts(value, "Ignored error patterns", KIND)
    }),
    ("sessionReplayTracePropagationOrigins", |value| {
        const KIND: &str = "origins, such as [\"https://api.example.com\"]";
        replay_settings::checked_texts(value, "Trace propagation origins", KIND)
    }),
];

/// Checks the settings `data` names and puts each as it is stored. A write is not judged on a
/// setting it leaves alone; `null` puts one back to its default.
fn check_settings(data: &mut PgRow) -> Result<(), DbError> {
    for (column, check) in CHECKS {
        let Some(value) = data.get(column) else {
            continue;
        };
        let stored = check(value).map_err(DbError::BadData)?;
        data.insert(column.to_string(), stored);
    }
    Ok(())
}

/// `checkProductAnalyticsRetention`.
fn checked_months(value: &Value) -> Checked<Value> {
    if value.is_null() {
        return Ok(json!(DEFAULT_RETENTION_MONTHS));
    }
    RETENTION_MONTHS
        .into_iter()
        .find(|months| value.as_f64() == Some(*months as f64))
        .map(|months| json!(months))
        .ok_or_else(|| {
            "Product analytics can be kept for 3, 6, 13 or 25 months. Choose one of these."
                .to_string()
        })
}

/// `canonicalizeProductAnalyticsUserPropertyKeys`: the traits as the recorders read them.
fn checked_trait_keys(value: &Value) -> Checked<Value> {
    let keys = entries_of(value)
        .ok_or("Product analytics user properties must be a list of trait keys.")?;
    Ok(json!(normalize_user_property_keys(Some(&json!(keys)))))
}

/// `checkSessionReplayReadablePropertyKeys`: refused where the recorders would cut a key short,
/// and so name another.
fn checked_readable_keys(value: &Value) -> Checked<Value> {
    const TITLE: &str = "Readable event properties";
    let keys = texts_of(value).ok_or_else(|| {
        format!("{TITLE} must be a list of property keys, such as [\"plan\", \"step\"].")
    })?;
    if let Some(key) = keys
        .iter()
        .find(|key| js::length(key) > MAX_PROPERTY_KEY_LENGTH)
    {
        return Err(format!(
            "{TITLE}: a property key can be at most {MAX_PROPERTY_KEY_LENGTH} characters, and \"{}\" is longer.",
            js::slice(key, 60)
        ));
    }
    let keys = each_once(keys);
    if keys.len() > MAX_PROPERTY_KEYS {
        return Err(format!(
            "{TITLE} can name at most {MAX_PROPERTY_KEYS} property keys."
        ));
    }
    Ok(json!(normalize_user_property_keys(Some(&json!(keys)))))
}

/// The entries of a list, or `None` for what is none. `null` has none, and so has a blank
/// text: the settings page sends that for an emptied box. A text may hold the list itself.
fn entries_of(value: &Value) -> Option<Vec<Value>> {
    match value {
        Value::Null => Some(Vec::new()),
        Value::Array(entries) => Some(entries.clone()),
        Value::String(text) if js::trim(text).is_empty() => Some(Vec::new()),
        Value::String(text) => serde_json::from_str(text).ok(),
        _ => None,
    }
}

/// The texts of a list, trimmed, or `None` for what is no list of texts.
fn texts_of(value: &Value) -> Option<Vec<String>> {
    let entries = entries_of(value)?;
    let texts = entries
        .iter()
        .map(|entry| Some(js::trim(entry.as_str()?).to_string()));
    texts.collect()
}

/// `texts` without its empty ones and its repeats.
fn each_once(mut texts: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    texts.retain(|text| !text.is_empty() && seen.insert(text.clone()));
    texts
}

/// A list of property keys as the recorders read it, whatever it holds: at most 20 keys of at
/// most 40 characters, trimmed, each once whatever its case
/// (`normalizeProductAnalyticsUserPropertyKeys`).
pub fn normalize_user_property_keys(value: Option<&Value>) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    let entries = value.and_then(Value::as_array).into_iter().flatten();
    for entry in entries.filter_map(Value::as_str) {
        let key = js::slice(js::trim(entry), MAX_PROPERTY_KEY_LENGTH);
        let lower = key.to_lowercase();
        if key.is_empty() || key == "__proto__" || seen.contains(&lower) {
            continue;
        }
        seen.push(lower);
        keys.push(key.to_string());
        if keys.len() >= MAX_PROPERTY_KEYS {
            break;
        }
    }
    keys
}

/// The settings of an application that an earlier build stored without a check.
#[derive(Debug, Default, PartialEq)]
pub struct PutRight {
    /// The settings that change, as they are stored.
    pub settings: PgRow,
    /// The page paths that match no page and do not say which was meant. They stay as they are.
    pub unclear: Vec<String>,
}

/// Puts right the page paths in `stored` ([`SETTINGS_WITH_PAGE_PATHS`]) that no page can match:
/// "checkout" is "/checkout".
pub fn put_page_paths_right(stored: &PgRow) -> PutRight {
    let mut right = PutRight::default();
    for column in SETTINGS_WITH_PAGE_PATHS {
        let Some(value) = stored.get(column) else {
            continue;
        };
        let put_right = if column == FRUSTRATION_SIGNALS {
            signals::put_right(value, &mut right.unclear)
        } else {
            page_paths::put_right(value, &mut right.unclear)
        };
        if let Some(changed) = put_right.filter(|changed| changed != value) {
            right.settings.insert(column.to_string(), changed);
        }
    }
    right
}

/// The hooks of a RUM application's settings.
#[derive(Debug, Clone, Copy)]
pub struct RumApplicationHooks;

#[async_trait]
impl ModelHooks for RumApplicationHooks {
    async fn check_create_before_references(
        &self,
        _ctx: HookContext<'_>,
        create_by: &mut CreateBy,
    ) -> Result<(), DbError> {
        check_settings(&mut create_by.data)
    }

    async fn check_update_before_references(
        &self,
        _ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        check_settings(&mut update_by.data)
    }

    /// `applyNewApplicationDefaults`. The column's own default stays off: an application that
    /// was there before product analytics events keeps what it had.
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let named = create_by.data.get(PRODUCT_ANALYTICS);
        if named.is_none_or(Value::is_null) {
            create_by
                .data
                .insert(PRODUCT_ANALYTICS.to_string(), Value::Bool(true));
        }
        Ok(OnCreate::new(create_by))
    }
}

#[cfg(test)]
mod tests;
