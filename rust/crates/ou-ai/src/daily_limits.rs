//! A project's own daily AI limits (Project Settings → AI → AI Features → More settings), as
//! Node's `ProjectAiDailyLimits` reads them: a token limit over everything the project's AI
//! does in a UTC day, and a spend limit over what it is billed for, each `None` for no limit.

use chrono::{DateTime, Duration, NaiveTime, Utc};
use ou_db_pg::DbError;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Number, Value};

/// Which of a project's daily AI limits stopped its AI (`ProjectAiDailyLimit`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProjectAiDailyLimit {
    /// The token limit.
    Tokens,
    /// The spend limit.
    Spend,
}

/// A project's daily AI limits (`ProjectAiDailyLimitValues`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ProjectAiDailyLimitValues {
    /// The tokens its AI may use in a UTC day.
    pub token_limit: Option<i64>,
    /// The US dollars it may be billed for its AI in a UTC day: only where billing is on.
    pub spend_limit_in_usd: Option<i64>,
}

/// What a project's AI used today (`ProjectAiDailyUsage`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ProjectAiDailyUsage {
    /// Its tokens, as OneUptime counts them (`tokens::count`).
    pub used_tokens_today: u64,
    /// The cents billed for them.
    pub spent_today_in_usd_cents: i64,
}

/// A limit as a column holds it: a whole number of at least 0 (`getLimit`), or no limit.
pub fn get_limit(value: Option<i64>) -> Option<i64> {
    value.map(|limit| limit.max(0))
}

/// The limits of a project whose row holds `token_limit` and `spend_limit_in_usd`
/// (`getLimits`): a spend limit only where billing is on.
pub fn get_limits(
    token_limit: Option<i64>,
    spend_limit_in_usd: Option<i64>,
    is_billing_enabled: bool,
) -> ProjectAiDailyLimitValues {
    ProjectAiDailyLimitValues {
        token_limit: get_limit(token_limit),
        spend_limit_in_usd: get_limit(spend_limit_in_usd.filter(|_| is_billing_enabled)),
    }
}

/// Whether the project has a limit at all (`hasLimit`).
pub fn has_limit(limits: &ProjectAiDailyLimitValues) -> bool {
    limits.token_limit.is_some() || limits.spend_limit_in_usd.is_some()
}

/// The limit `usage` has reached, the token limit first (`getReachedLimit`): spend only
/// counts when the work is billed (`is_spend_counted`).
pub fn get_reached_limit(
    limits: &ProjectAiDailyLimitValues,
    usage: &ProjectAiDailyUsage,
    is_spend_counted: bool,
) -> Option<ProjectAiDailyLimit> {
    let tokens_reached = limits
        .token_limit
        .is_some_and(|limit| i128::from(usage.used_tokens_today) >= i128::from(limit));
    let spend_reached = is_spend_counted
        && limits.spend_limit_in_usd.is_some_and(|limit| {
            i128::from(usage.spent_today_in_usd_cents) >= i128::from(limit) * 100
        });
    match (tokens_reached, spend_reached) {
        (true, _) => Some(ProjectAiDailyLimit::Tokens),
        (false, true) => Some(ProjectAiDailyLimit::Spend),
        (false, false) => None,
    }
}

/// Midnight UTC of the day `now` falls in (`getDayStart`).
pub fn day_start(now: DateTime<Utc>) -> DateTime<Utc> {
    now.date_naive().and_time(NaiveTime::MIN).and_utc()
}

/// When the day `now` falls in ends (`getNextReset`).
pub fn next_reset(now: DateTime<Utc>) -> DateTime<Utc> {
    day_start(now) + Duration::days(1)
}

/// A moment as JavaScript's `Date.toISOString` writes it: `2026-12-03T00:00:00.000Z`.
pub fn to_iso_string(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

/// The fewest tokens a day a token limit may allow (`MIN_PROJECT_AI_DAILY_TOKEN_LIMIT`).
pub const MIN_PROJECT_AI_DAILY_TOKEN_LIMIT: i64 = 1;

/// The most tokens a day a token limit may allow (`MAX_PROJECT_AI_DAILY_TOKEN_LIMIT`).
pub const MAX_PROJECT_AI_DAILY_TOKEN_LIMIT: i64 = 2_000_000_000;

/// The fewest US dollars a day a spend limit may allow (`MIN_PROJECT_AI_DAILY_SPEND_LIMIT_IN_USD`).
pub const MIN_PROJECT_AI_DAILY_SPEND_LIMIT_IN_USD: i64 = 1;

/// The most US dollars a day a spend limit may allow (`MAX_PROJECT_AI_DAILY_SPEND_LIMIT_IN_USD`).
pub const MAX_PROJECT_AI_DAILY_SPEND_LIMIT_IN_USD: i64 = 1_000_000;

/// The `Project` column that holds the token limit (`PROJECT_AI_DAILY_TOKEN_LIMIT_COLUMN`).
pub const PROJECT_AI_DAILY_TOKEN_LIMIT_COLUMN: &str = "aiDailyTokenLimit";

/// The `Project` column that holds the spend limit (`PROJECT_AI_DAILY_SPEND_LIMIT_COLUMN`).
pub const PROJECT_AI_DAILY_SPEND_LIMIT_COLUMN: &str = "aiDailySpendLimitInUSD";

/// A token limit that cannot be saved (`TOKEN_LIMIT_ERROR`).
pub const TOKEN_LIMIT_ERROR: &str = "The daily AI token limit must be a whole number from 1 to 2,000,000,000. Leave it empty for no limit. To turn OneUptime AI off, use Enable AI.";

/// A spend limit that cannot be saved (`SPEND_LIMIT_ERROR`).
pub const SPEND_LIMIT_ERROR: &str = "The daily AI spend limit must be a whole number of US dollars from 1 to 1,000,000. Leave it empty for no limit. To turn OneUptime AI off, use Enable AI.";

/// A spend limit saved where AI is not billed (`ProjectService`'s daily limit rules).
pub const SPEND_LIMIT_NOT_BILLED_ERROR: &str = "The daily AI spend limit counts AI credits, which this server does not bill, so it can only be set where billing is enabled. Use the daily AI token limit instead.";

/// Why `value` cannot be saved as the project's `limit` (`getWriteError`), or `None` when it
/// can: null clears the limit; anything else must be a whole number within the limit's
/// bounds, given as a number - the API and the dashboard turn a typed `"200000"` into one
/// before the project's hooks read it. `ProjectService` refuses with it, and with
/// [`SPEND_LIMIT_NOT_BILLED_ERROR`] for a spend limit where billing is off.
pub fn get_write_error(
    limit: ProjectAiDailyLimit,
    value: &serde_json::Value,
) -> Option<&'static str> {
    let (min, max, error) = match limit {
        ProjectAiDailyLimit::Tokens => (
            MIN_PROJECT_AI_DAILY_TOKEN_LIMIT,
            MAX_PROJECT_AI_DAILY_TOKEN_LIMIT,
            TOKEN_LIMIT_ERROR,
        ),
        ProjectAiDailyLimit::Spend => (
            MIN_PROJECT_AI_DAILY_SPEND_LIMIT_IN_USD,
            MAX_PROJECT_AI_DAILY_SPEND_LIMIT_IN_USD,
            SPEND_LIMIT_ERROR,
        ),
    };
    let is_whole_in_bounds =
        |number: f64| number.fract() == 0.0 && number >= min as f64 && number <= max as f64;
    match value {
        serde_json::Value::Null => None,
        serde_json::Value::Number(number) if number.as_f64().is_some_and(is_whole_in_bounds) => {
            None
        }
        _ => Some(error),
    }
}

/// Normalizes a JSON value destined for a numeric database column
/// (`Common/Types/Database/NumericColumnValue.ts: coerceNumericColumnValue`).
///
/// Only strings that parse cleanly to a finite number are converted. Blank strings and
/// non-numeric strings are left unchanged so callers decide whether blank clears to `null`
/// and validation refuses garbage with the column's error message.
pub fn coerce_numeric_column_value(value: &Value) -> Value {
    let Some(raw) = value.as_str() else {
        return value.clone();
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return value.clone();
    }
    if let Ok(integer) = trimmed.parse::<i64>() {
        return Value::Number(Number::from(integer));
    }
    let Ok(parsed) = trimmed.parse::<f64>() else {
        return value.clone();
    };
    if !parsed.is_finite() {
        return value.clone();
    }
    if parsed == 0.0 {
        return Value::Number(Number::from(0));
    }
    if parsed.fract() == 0.0 && parsed >= i64::MIN as f64 && parsed <= i64::MAX as f64 {
        return Value::Number(Number::from(parsed as i64));
    }
    Number::from_f64(parsed).map_or_else(|| value.clone(), Value::Number)
}

/// Applies `ProjectService.applyAiDailyLimitRules` to a `Project` create/update payload in place:
/// - absent columns are left untouched;
/// - blank/whitespace strings normalize to `null` (clears the limit);
/// - numeric strings (e.g. `"200000"`) coerce to JSON numbers via [`coerce_numeric_column_value`];
/// - invalid values fail with `DbError::BadData` carrying [`TOKEN_LIMIT_ERROR`] or
///   [`SPEND_LIMIT_ERROR`];
/// - non-null spend limits fail with [`SPEND_LIMIT_NOT_BILLED_ERROR`] when `!is_billing_enabled`
///   (clearing the spend limit to `null` or `""` is always permitted).
pub fn apply_ai_daily_limit_rules(
    data: &mut Map<String, Value>,
    is_billing_enabled: bool,
) -> Result<(), DbError> {
    for (column, limit) in [
        (
            PROJECT_AI_DAILY_TOKEN_LIMIT_COLUMN,
            ProjectAiDailyLimit::Tokens,
        ),
        (
            PROJECT_AI_DAILY_SPEND_LIMIT_COLUMN,
            ProjectAiDailyLimit::Spend,
        ),
    ] {
        let Some(current) = data.get(column) else {
            continue;
        };
        let normalized = match current {
            Value::String(text) if text.trim().is_empty() => Value::Null,
            other => coerce_numeric_column_value(other),
        };
        if let Some(error) = get_write_error(limit, &normalized) {
            return Err(DbError::BadData(error.to_string()));
        }
        if limit == ProjectAiDailyLimit::Spend && !normalized.is_null() && !is_billing_enabled {
            return Err(DbError::BadData(SPEND_LIMIT_NOT_BILLED_ERROR.to_string()));
        }
        data.insert(column.to_string(), normalized);
    }
    Ok(())
}

/// Where the limits are changed, as every sentence about them names it
/// (`PROJECT_AI_DAILY_LIMITS_LOCATION`).
pub const PROJECT_AI_DAILY_LIMITS_LOCATION: &str =
    "Project Settings → AI → AI Features → More settings";

/// The people who may change the limits, in words (`WHO_CAN_CHANGE_PROJECT_AI_DAILY_LIMITS`):
/// those with the update permissions of both limit columns, who may also turn OneUptime AI off.
pub const WHO_CAN_CHANGE_PROJECT_AI_DAILY_LIMITS: &str =
    "a Project Owner or someone with Manage Billing";

/// The sentence saying one of the project's daily limits stopped some AI work
/// (`getReachedSentence`): which limit, and how much of it was used today.
pub fn reached_sentence(
    reached_limit: Option<ProjectAiDailyLimit>,
    limits: &ProjectAiDailyLimitValues,
    usage: &ProjectAiDailyUsage,
) -> String {
    if reached_limit == Some(ProjectAiDailyLimit::Spend) {
        return format!(
            "This project has reached its daily AI spend limit: {} of {} spent today.",
            format_usd(usage.spent_today_in_usd_cents),
            format_usd(limits.spend_limit_in_usd.unwrap_or(0).saturating_mul(100)),
        );
    }
    format!(
        "This project has reached its daily AI token limit: {} of {} tokens used today.",
        to_en_us(usage.used_tokens_today),
        to_en_us(u64::try_from(limits.token_limit.unwrap_or(0)).unwrap_or(0)),
    )
}

/// Who can change the limits, and where (`getWhoCanChangeSentence`), as the sentence that
/// follows one saying a limit stopped AI: for whoever reads it, who may not be one of them.
pub fn who_can_change_sentence() -> String {
    let who = WHO_CAN_CHANGE_PROJECT_AI_DAILY_LIMITS;
    let (first, rest) = who.split_at(who.chars().next().map_or(0, char::len_utf8));
    format!(
        "{}{rest} can raise or remove the limit in {PROJECT_AI_DAILY_LIMITS_LOCATION}.",
        first.to_uppercase()
    )
}

/// A dollar amount as OneUptime writes AI credits (`formatUsd`): "$25" for whole dollars,
/// "$3.20" otherwise, and nothing below "$0".
pub fn format_usd(amount_in_usd_cents: i64) -> String {
    let cents = u64::try_from(amount_in_usd_cents).unwrap_or(0);
    let dollars = to_en_us(cents / 100);
    match cents % 100 {
        0 => format!("${dollars}"),
        part => format!("${dollars}.{part:02}"),
    }
}

/// A whole number as JavaScript's `toLocaleString("en-US")` writes it: 12,345.
pub fn to_en_us(number: u64) -> String {
    let digits = number.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}
