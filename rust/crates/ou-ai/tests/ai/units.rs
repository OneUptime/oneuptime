//! How tokens are counted and what a project's daily limits are: Node's `AiTokenCount`,
//! `ProjectAiDailyLimits` and `RecordAiTokenLimit`.

use chrono::{TimeZone, Utc};
use ou_ai::daily_limits::{
    day_start, format_usd, get_limit, get_limits, get_reached_limit, has_limit, next_reset,
    reached_sentence, to_en_us, to_iso_string, who_can_change_sentence, ProjectAiDailyLimit,
    ProjectAiDailyLimitValues, ProjectAiDailyUsage, PROJECT_AI_DAILY_LIMITS_LOCATION,
    WHO_CAN_CHANGE_PROJECT_AI_DAILY_LIMITS,
};
use ou_ai::tokens::{
    cache_weights, count, count_all, to_token_count, AiTokenUsageSum, AiTokenWeight,
    DEFAULT_CACHE_TOKEN_WEIGHTS,
};
use ou_ai::usage::{
    project_daily_limit_message, record_ai_token_limit_run_error, AutonomousBudgetStatus,
    ProjectAiDailyLimitStatus, RecordAiTokenLimitKind,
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

#[test]
fn a_reached_limit_is_said_in_nodes_words() {
    let token_limit = ProjectAiDailyLimitValues {
        token_limit: Some(200_000),
        spend_limit_in_usd: None,
    };
    let spend_limit = ProjectAiDailyLimitValues {
        token_limit: Some(5000),
        spend_limit_in_usd: Some(25),
    };
    assert_eq!(
        reached_sentence(
            Some(ProjectAiDailyLimit::Tokens),
            &token_limit,
            &ProjectAiDailyUsage {
                used_tokens_today: 201_234,
                spent_today_in_usd_cents: 0,
            },
        ),
        "This project has reached its daily AI token limit: 201,234 of 200,000 tokens used today."
    );
    assert_eq!(
        reached_sentence(
            Some(ProjectAiDailyLimit::Spend),
            &spend_limit,
            &ProjectAiDailyUsage {
                used_tokens_today: 9_000_000,
                spent_today_in_usd_cents: 2503,
            },
        ),
        "This project has reached its daily AI spend limit: $25.03 of $25 spent today."
    );
    assert_eq!(
        who_can_change_sentence(),
        "A Project Owner or someone with Manage Billing can raise or remove the limit in Project Settings → AI → AI Features → More settings."
    );
    assert_eq!(
        PROJECT_AI_DAILY_LIMITS_LOCATION,
        "Project Settings → AI → AI Features → More settings"
    );
    assert_eq!(
        WHO_CAN_CHANGE_PROJECT_AI_DAILY_LIMITS,
        "a Project Owner or someone with Manage Billing"
    );
    // The one sentence every refusal by the project's own limit says.
    let status = ProjectAiDailyLimitStatus {
        limits: ProjectAiDailyLimitValues {
            token_limit: Some(1000),
            spend_limit_in_usd: None,
        },
        reached_limit: Some(ProjectAiDailyLimit::Tokens),
        usage: ProjectAiDailyUsage {
            used_tokens_today: 1200,
            spent_today_in_usd_cents: 0,
        },
        is_spend_counted: false,
        resets_at: Utc::now(),
        last_reached_at: None,
    };
    assert_eq!(
        project_daily_limit_message(&status),
        "This project has reached its daily AI token limit: 1,200 of 1,000 tokens used today. OneUptime AI starts again at midnight UTC. A Project Owner or someone with Manage Billing can raise or remove the limit in Project Settings → AI → AI Features → More settings."
    );
}

#[test]
fn amounts_are_written_as_node_writes_them() {
    for (cents, written) in [
        (150, "$1.50"),
        (100, "$1"),
        (123_456_789, "$1,234,567.89"),
        (100_000_000, "$1,000,000"),
        (5, "$0.05"),
        (-3, "$0"),
    ] {
        assert_eq!(format_usd(cents), written, "{cents}");
    }
    for (number, written) in [
        (0, "0"),
        (999, "999"),
        (1200, "1,200"),
        (12_345, "12,345"),
        (2_000_000_000, "2,000,000,000"),
    ] {
        assert_eq!(to_en_us(number), written);
    }
}

#[test]
fn a_lanes_limit_is_said_in_nodes_words() {
    let status = |limit_in_tokens: Option<i64>, used_tokens_today: u64| AutonomousBudgetStatus {
        exhausted: true,
        limit_in_tokens,
        used_tokens_today,
    };
    // A limit of 0 or less pauses the work.
    for limit in [0, -1] {
        assert_eq!(
            record_ai_token_limit_run_error(RecordAiTokenLimitKind::Incident, &status(Some(limit), 40)),
            "The Daily Incident AI Token Limit is set to 0, which pauses automatic AI work for incidents. Raise it above 0 under Incidents → AI → Settings → More settings, or clear it, then try again."
        );
        assert_eq!(
            record_ai_token_limit_run_error(RecordAiTokenLimitKind::Alert, &status(Some(limit), 0)),
            "The Daily Alert AI Token Limit is set to 0, which pauses automatic AI work for alerts. Raise it above 0 under Alerts → AI → Settings → More settings, or clear it, then try again."
        );
    }
    // One used up says how much of it today's work used.
    assert_eq!(
        record_ai_token_limit_run_error(RecordAiTokenLimitKind::Incident, &status(Some(1000), 1200)),
        "Automatic AI work for incidents used 1,200 of its Daily Incident AI Token Limit of 1,000 tokens today. Raise or clear it under Incidents → AI → Settings → More settings, or wait until midnight UTC, when it resets. Then try again."
    );
    assert_eq!(
        record_ai_token_limit_run_error(RecordAiTokenLimitKind::Alert, &status(Some(200_000), 200_000)),
        "Automatic AI work for alerts used 200,000 of its Daily Alert AI Token Limit of 200,000 tokens today. Raise or clear it under Alerts → AI → Settings → More settings, or wait until midnight UTC, when it resets. Then try again."
    );
    // No limit stops nothing; were it asked, the limit reads as 0.
    assert!(
        record_ai_token_limit_run_error(RecordAiTokenLimitKind::Incident, &status(None, 5))
            .contains("used 5 of its Daily Incident AI Token Limit of 0 tokens")
    );
}
