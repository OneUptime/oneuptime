//! A project's own daily AI limits (Project Settings → AI → AI Features → More settings), as
//! Node's `ProjectAiDailyLimits` reads them: a token limit over everything the project's AI
//! does in a UTC day, and a spend limit over what it is billed for, each `None` for no limit.

use chrono::{DateTime, Duration, NaiveTime, Utc};
use serde::{Deserialize, Serialize};

/// Which of a project's daily AI limits stopped its AI (`ProjectAiDailyLimit`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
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
