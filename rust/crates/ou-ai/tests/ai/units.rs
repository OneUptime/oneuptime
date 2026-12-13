//! How tokens are counted and what a project's daily limits are: Node's `AiTokenCount` and
//! `ProjectAiDailyLimits`.

use chrono::{TimeZone, Utc};
use ou_ai::daily_limits::{
    day_start, get_limit, get_limits, get_reached_limit, has_limit, next_reset, to_iso_string,
    ProjectAiDailyLimit, ProjectAiDailyLimitValues, ProjectAiDailyUsage,
};
use ou_ai::tokens::{
    cache_weights, count, count_all, to_token_count, AiTokenUsageSum, AiTokenWeight,
    DEFAULT_CACHE_TOKEN_WEIGHTS,
};

fn usage(model: Option<&str>, total: u64, read: u64, write: u64) -> AiTokenUsageSum {
    AiTokenUsageSum {
        total_tokens: total,
        cached_input_tokens: read,
        cache_creation_tokens: write,
        model_name: model.map(str::to_string),
    }
}

#[test]
fn tokens_are_counted_as_node_counts_them() {
    // A model the catalog does not price: a read from the cache counts a tenth, a write five
    // quarters, rounded up.
    assert_eq!(count(&usage(None, 1000, 400, 100)), 500 + 40 + 125);
    assert_eq!(
        count(&usage(Some("my-own-model"), 1000, 401, 1)),
        598 + 41 + 2
    );
    assert_eq!(count(&usage(Some("  "), 10, 0, 0)), 10);
    // A priced model counts at its own price: gpt-5.4-mini reads at a tenth and writes at the
    // fresh price, having no write price of its own.
    let priced = cache_weights(Some("gpt-5.4-mini"));
    assert!(priced.is_model_priced);
    assert_eq!(
        priced.read,
        AiTokenWeight {
            numerator: 1,
            denominator: 10
        }
    );
    assert_eq!(
        priced.write,
        AiTokenWeight {
            numerator: 1,
            denominator: 1
        }
    );
    assert_eq!(
        count(&usage(Some("gpt-5.4-mini"), 1000, 400, 100)),
        500 + 40 + 100
    );
    // One with a write price.
    let sonnet = cache_weights(Some("claude-sonnet-4-5"));
    assert_eq!(
        sonnet.write,
        AiTokenWeight {
            numerator: 5,
            denominator: 4
        }
    );
    // One without a cache-read price counts as the defaults.
    assert_eq!(
        cache_weights(Some("gpt-5.4-pro")),
        DEFAULT_CACHE_TOKEN_WEIGHTS
    );
    // More cached than in all is no fresh token.
    assert_eq!(count(&usage(None, 10, 30, 0)), 3);
    assert_eq!(
        count_all(&[
            usage(None, 1000, 400, 100),
            usage(Some("gpt-5.4-mini"), 1000, 400, 100)
        ]),
        665 + 640
    );
    assert_eq!(count_all(&[]), 0);
}

#[test]
fn counts_are_read_as_node_reads_them() {
    assert_eq!(to_token_count("42"), 42);
    assert_eq!(to_token_count(" 42.9 "), 42);
    assert_eq!(to_token_count("1e3"), 1000);
    for nothing in ["", "-5", "0", "abc", "NaN", "Infinity"] {
        assert_eq!(to_token_count(nothing), 0, "{nothing}");
    }
}

#[test]
fn daily_limits_are_read_as_node_reads_them() {
    assert_eq!(get_limit(None), None);
    assert_eq!(get_limit(Some(-3)), Some(0));
    assert_eq!(get_limit(Some(7)), Some(7));
    let both = get_limits(Some(100), Some(2), true);
    assert_eq!(
        both,
        ProjectAiDailyLimitValues {
            token_limit: Some(100),
            spend_limit_in_usd: Some(2)
        }
    );
    // Where AI is not billed there is no spend limit.
    assert_eq!(
        get_limits(Some(100), Some(2), false).spend_limit_in_usd,
        None
    );
    assert!(has_limit(&both));
    assert!(has_limit(&get_limits(None, Some(1), true)));
    assert!(!has_limit(&get_limits(None, None, true)));

    let used = |tokens, cents| ProjectAiDailyUsage {
        used_tokens_today: tokens,
        spent_today_in_usd_cents: cents,
    };
    assert_eq!(get_reached_limit(&both, &used(99, 199), true), None);
    assert_eq!(
        get_reached_limit(&both, &used(100, 0), true),
        Some(ProjectAiDailyLimit::Tokens)
    );
    assert_eq!(
        get_reached_limit(&both, &used(0, 200), true),
        Some(ProjectAiDailyLimit::Spend)
    );
    // Both reached: the token limit is named.
    assert_eq!(
        get_reached_limit(&both, &used(100, 200), true),
        Some(ProjectAiDailyLimit::Tokens)
    );
    // Spend is not counted for work that is not billed.
    assert_eq!(get_reached_limit(&both, &used(0, 200), false), None);
    assert_eq!(
        get_reached_limit(&get_limits(None, None, true), &used(9, 9), true),
        None
    );

    let now = Utc.with_ymd_and_hms(2026, 12, 3, 17, 45, 12).single();
    let now = now.unwrap_or_default();
    assert_eq!(to_iso_string(day_start(now)), "2026-12-03T00:00:00.000Z");
    assert_eq!(to_iso_string(next_reset(now)), "2026-12-04T00:00:00.000Z");
    assert_eq!(
        to_iso_string(now + chrono::Duration::milliseconds(5)),
        "2026-12-03T17:45:12.005Z"
    );
}

/// Node's daily limits, and the project service that refuses them, as their sources hold them.
const NODE_DAILY_LIMITS: &str =
    include_str!("../../../../../packages/Common/Types/AI/ProjectAiDailyLimits.ts");
const NODE_PROJECT_SERVICE: &str =
    include_str!("../../../../../packages/Common/Server/Services/ProjectService.ts");

#[test]
fn a_limit_is_saved_only_as_node_saves_it() {
    use ou_ai::daily_limits::{
        get_write_error, SPEND_LIMIT_ERROR, SPEND_LIMIT_NOT_BILLED_ERROR, TOKEN_LIMIT_ERROR,
    };
    use serde_json::json;
    for (limit, value, error) in [
        (ProjectAiDailyLimit::Tokens, json!(null), None),
        (ProjectAiDailyLimit::Tokens, json!(1), None),
        (ProjectAiDailyLimit::Tokens, json!(200000.0), None),
        (ProjectAiDailyLimit::Tokens, json!(2_000_000_000), None),
        (
            ProjectAiDailyLimit::Tokens,
            json!(0),
            Some(TOKEN_LIMIT_ERROR),
        ),
        (
            ProjectAiDailyLimit::Tokens,
            json!(-5),
            Some(TOKEN_LIMIT_ERROR),
        ),
        (
            ProjectAiDailyLimit::Tokens,
            json!(2_000_000_001_i64),
            Some(TOKEN_LIMIT_ERROR),
        ),
        (
            ProjectAiDailyLimit::Tokens,
            json!(1.5),
            Some(TOKEN_LIMIT_ERROR),
        ),
        (
            ProjectAiDailyLimit::Tokens,
            json!("200000"),
            Some(TOKEN_LIMIT_ERROR),
        ),
        (
            ProjectAiDailyLimit::Tokens,
            json!(true),
            Some(TOKEN_LIMIT_ERROR),
        ),
        (ProjectAiDailyLimit::Spend, json!(1_000_000), None),
        (
            ProjectAiDailyLimit::Spend,
            json!(1_000_001),
            Some(SPEND_LIMIT_ERROR),
        ),
        (
            ProjectAiDailyLimit::Spend,
            json!(0),
            Some(SPEND_LIMIT_ERROR),
        ),
    ] {
        assert_eq!(get_write_error(limit, &value), error, "{limit:?} {value}");
    }
    // The words and bounds are Node's.
    let template = |error: &str, bounds: &str, min: &str, max: &str| {
        error.replace(
            bounds,
            &format!("from ${{{min}}} to ${{{max}.toLocaleString(\"en-US\")}}"),
        )
    };
    let tokens = template(
        TOKEN_LIMIT_ERROR,
        "from 1 to 2,000,000,000",
        "MIN_PROJECT_AI_DAILY_TOKEN_LIMIT",
        "MAX_PROJECT_AI_DAILY_TOKEN_LIMIT",
    );
    assert!(NODE_DAILY_LIMITS.contains(&format!("const TOKEN_LIMIT_ERROR: string = `{tokens}`;")));
    let spend = template(
        SPEND_LIMIT_ERROR,
        "from 1 to 1,000,000",
        "MIN_PROJECT_AI_DAILY_SPEND_LIMIT_IN_USD",
        "MAX_PROJECT_AI_DAILY_SPEND_LIMIT_IN_USD",
    );
    assert!(NODE_DAILY_LIMITS.contains(&format!("const SPEND_LIMIT_ERROR: string = `{spend}`;")));
    for (name, value) in [
        (
            "MIN_PROJECT_AI_DAILY_TOKEN_LIMIT",
            ou_ai::daily_limits::MIN_PROJECT_AI_DAILY_TOKEN_LIMIT,
        ),
        (
            "MAX_PROJECT_AI_DAILY_TOKEN_LIMIT",
            ou_ai::daily_limits::MAX_PROJECT_AI_DAILY_TOKEN_LIMIT,
        ),
        (
            "MIN_PROJECT_AI_DAILY_SPEND_LIMIT_IN_USD",
            ou_ai::daily_limits::MIN_PROJECT_AI_DAILY_SPEND_LIMIT_IN_USD,
        ),
        (
            "MAX_PROJECT_AI_DAILY_SPEND_LIMIT_IN_USD",
            ou_ai::daily_limits::MAX_PROJECT_AI_DAILY_SPEND_LIMIT_IN_USD,
        ),
    ] {
        let declared = NODE_DAILY_LIMITS
            .lines()
            .find_map(|line| line.strip_prefix(&format!("export const {name}: number = ")))
            .map(|rest| rest.trim_end_matches(';').replace('_', ""));
        assert_eq!(declared, Some(value.to_string()), "{name}");
    }
    for (name, column) in [
        (
            "PROJECT_AI_DAILY_TOKEN_LIMIT_COLUMN",
            ou_ai::daily_limits::PROJECT_AI_DAILY_TOKEN_LIMIT_COLUMN,
        ),
        (
            "PROJECT_AI_DAILY_SPEND_LIMIT_COLUMN",
            ou_ai::daily_limits::PROJECT_AI_DAILY_SPEND_LIMIT_COLUMN,
        ),
    ] {
        assert!(NODE_DAILY_LIMITS.contains(&format!("{name}: ")), "{name}");
        assert!(
            NODE_DAILY_LIMITS.contains(&format!("\"{column}\"")),
            "{column}"
        );
    }
    assert!(NODE_PROJECT_SERVICE.contains(&format!("\"{SPEND_LIMIT_NOT_BILLED_ERROR}\"")));
}
