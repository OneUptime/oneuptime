//! Governance pieces compared with Node: AIBillingService
//! (packages/Common/Server/Services/AIBillingService.ts), AIService's daily
//! usage lanes, ToolOutputPager, the agent loop detector, the tool result
//! serializer and the run privacy filter.

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, TimeZone, Utc};
use ou_ai::*;
use ou_cache::{DistributedLock, LocalCacheBackend};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A card that records each charge and fails while told to.
#[derive(Debug, Default)]
struct Card {
    charges: Mutex<Vec<i64>>,
    declines: Mutex<bool>,
}

#[async_trait]
impl AutoRechargeCharger for Card {
    async fn charge(&self, _project_id: &str, amount_cents: i64) -> Result<(), String> {
        self.charges.lock().push(amount_cents);
        if *self.declines.lock() {
            Err("card declined".to_string())
        } else {
            Ok(())
        }
    }
}

fn noon() -> Result<DateTime<Utc>, Box<dyn std::error::Error>> {
    Ok(Utc
        .with_ymd_and_hms(2026, 6, 1, 12, 0, 0)
        .single()
        .ok_or("no such time")?)
}

fn billing(card: Arc<Card>) -> AIBillingService {
    let lock: Arc<dyn DistributedLock> = Arc::new(LocalCacheBackend::new(100));
    AIBillingService::new(lock, card)
}

fn auto_recharging(project_id: &str, balance: i64) -> ProjectBillingState {
    let mut state = ProjectBillingState::enabled(project_id, balance);
    state.auto_recharge_enabled = true;
    state.auto_recharge_when_below_cents = 500;
    state.auto_recharge_amount_cents = 2_000;
    state
}

#[tokio::test]
async fn auto_recharge_runs_only_when_the_balance_falls_below_its_threshold() -> TestResult {
    // Node's needsRecharge: balance / 100 < whenBalanceFallsToInUSD.
    let card = Arc::new(Card::default());
    let service = billing(Arc::clone(&card));
    service.upsert_project(auto_recharging("at", 500));
    assert!(!service.try_auto_recharge("at", noon()?).await?);
    assert!(card.charges.lock().is_empty());
    service.ensure_can_run("at", 10, noon()?).await?;
    assert!(card.charges.lock().is_empty());

    service.upsert_project(auto_recharging("below", 499));
    assert!(service.try_auto_recharge("below", noon()?).await?);
    assert_eq!(*card.charges.lock(), vec![2_000]);
    assert_eq!(
        service.get_project("below").map(|p| p.balance_usd_cents),
        Some(2_499)
    );
    Ok(())
}

#[test]
fn a_long_output_is_paged_and_read_as_nodes_pager_does() -> TestResult {
    let pager = ToolOutputPager::with_bounds(2_000, 100_000);
    let text: String = (0..12_345)
        .map(|i| char::from(b'a' + (i % 26) as u8))
        .collect();
    let paged = pager.paginate("kubectl logs", &text, Some("Narrow it with --since."));
    let id = paged.output_id.ok_or("not paged")?;
    assert_eq!(
        paged.continuation_note,
        format!("[This output is 12,345 characters long and nothing was cut: you are seeing the first 2,000. To read the rest, call read_tool_output with outputId=\"{id}\" and offset=2000. Narrow it with --since.]")
    );

    let read = |offset: Value, length: Value| {
        pager.execute_read(&Map::from_iter([
            ("outputId".to_string(), json!(id)),
            ("offset".to_string(), offset),
            ("length".to_string(), length),
        ]))
    };
    let page = read(json!(10_000), json!(2_000))?;
    assert!(
        page.starts_with("kubectl logs — characters 10,000–12,000 of 12,345\n"),
        "{page}"
    );
    assert!(page.contains("offset=12000 to continue."), "{page}");
    // Numbers are floored; text is read by parseInt; a length is at least 1.
    assert!(read(json!(10.7), json!(2.9))?.contains("characters 10–12 of"));
    assert!(read(json!(" +12abc"), json!("3x"))?.contains("characters 12–15 of"));
    assert!(read(json!("-5"), json!(-4))?.contains("characters 12,340–12,341 of"));
    assert!(read(json!("abc"), json!(null))?.contains("characters 0–2,000 of"));
    assert!(read(json!(true), json!("-"))?.contains("characters 0–2,000 of"));
    Ok(())
}

#[test]
fn an_untrusted_line_is_cut_as_prompt_text_cuts_it() {
    // PromptText.fitToLength: at a word close by, saying what was left out.
    assert_eq!(
        untrusted_line("alpha beta\u{feff}gamma delta", 12),
        "alpha beta… [12 more characters omitted]"
    );
    // Never half of a note.
    assert_eq!(
        untrusted_line("see [image omitted: PNG, 3 KB] here", 10),
        "see… [32 more characters omitted]"
    );
    assert_eq!(quoted_untrusted_line("short\n line", 40), "\"short line\"");
    // Counted in UTF-16 code units, as JavaScript counts a string, and never through a pair.
    let emoji = "\u{1f600}";
    assert_eq!(
        untrusted_line(&emoji.repeat(10), 5),
        format!("{}… [16 more characters omitted]", emoji.repeat(2))
    );
    assert_eq!(
        untrusted_line(&format!("ab {} cd", emoji.repeat(3)), 6),
        "ab… [10 more characters omitted]"
    );
    assert_eq!(
        untrusted_line(&format!("{emoji} [image omitted: PNG] {emoji}{emoji}"), 12),
        format!("{emoji}… [26 more characters omitted]")
    );
    assert_eq!(untrusted_line(&emoji.repeat(3), 6), emoji.repeat(3));
    // Node's untrustedLine: redacted, then carried as PromptText.field carries a field, its
    // embedded data left out before it is cut. The rules read the data as text first.
    let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
    assert_eq!(
        untrusted_line(
            &format!("shot data:image/png;base64,{png}\npassword=hunter22 end"),
            80
        ),
        "shot [image omitted: PNG, 70 bytes] password=[redacted] end"
    );
    assert_eq!(
        untrusted_line(&format!("shot data:image/png;base64,{png} tail"), 20),
        "shot… [36 more characters omitted]"
    );
    let hex = format!("data:application/octet-stream;base64,{}", "ab".repeat(32));
    assert_eq!(
        untrusted_line(&hex, 200),
        "data:application/octet-stream;base64,[redacted-hex]"
    );
}

#[test]
fn a_long_output_is_counted_and_paged_in_utf16_units() -> TestResult {
    // `ToolOutputPager` counts and slices `text.length`: an emoji is two.
    let pager = ToolOutputPager::with_bounds(4, 100_000);
    let emoji = "\u{1f600}";
    let paged = pager.paginate("cat", &emoji.repeat(3), None);
    assert_eq!(paged.first_page, emoji.repeat(2));
    assert_eq!(paged.total_chars, 6);
    let id = paged.output_id.ok_or("not paged")?;
    let page = pager.read(&id, Some(4), None)?;
    assert_eq!(
        (page.text.as_str(), page.end, page.has_more),
        (emoji, 6, false)
    );
    // Half a pair is U+FFFD by the time it is sent.
    let halves = pager.read(&id, Some(1), Some(2))?;
    assert_eq!(halves.text, "\u{fffd}\u{fffd}");
    let unpaged = pager.paginate("cat", &emoji.repeat(2), None);
    assert_eq!((unpaged.is_paged, unpaged.total_chars), (false, 4));
    Ok(())
}

fn log(project_id: &str, feature: &str, tokens: u64, at: DateTime<Utc>) -> LlmLogEntry {
    LlmLogEntry {
        id: format!("{project_id}-{feature}-{tokens}"),
        project_id: project_id.to_string(),
        feature: feature.to_string(),
        model_name: "m".to_string(),
        prompt_tokens: tokens,
        completion_tokens: 0,
        total_tokens: tokens,
        cached_input_tokens: None,
        cache_creation_tokens: None,
        incident_id: None,
        alert_id: None,
        status: LlmLogStatus::Success,
        created_at: at,
    }
}

#[test]
fn autonomous_tokens_are_summed_from_the_ledger() -> TestResult {
    let store = LlmLogStore::new();
    let since = noon()?;
    store.record(log("p1", AI_INCIDENT_INVESTIGATION_FEATURE, 100, since));
    store.record(log(
        "p1",
        "Sentinel Alert Investigation",
        50,
        since + ChronoDuration::hours(1),
    ));
    store.record(log("p1", "Ask AI Chat", 1_000, since));
    store.record(log(
        "p1",
        AI_INCIDENT_INVESTIGATION_FEATURE,
        7,
        since - ChronoDuration::seconds(1),
    ));
    store.record(log("p2", AI_INCIDENT_INVESTIGATION_FEATURE, 9, since));
    assert_eq!(store.autonomous_tokens_since("p1", since), 150);
    assert_eq!(store.list_for_project("p2").len(), 1);
    Ok(())
}

#[tokio::test]
async fn billing_refuses_what_node_refuses() -> TestResult {
    let card = Arc::new(Card::default());
    let service = billing(Arc::clone(&card));
    assert!(format!("{service:?}").contains("project_count: 0"));
    let missing = || GovernanceError::ProjectNotFound("nope".to_string());
    assert_eq!(
        service.ensure_can_run("nope", 1, noon()?).await.err(),
        Some(missing())
    );
    assert_eq!(
        service.deduct_balance_atomic("nope", 1).err(),
        Some(missing())
    );
    assert_eq!(service.manual_recharge("nope", 1).err(), Some(missing()));
    assert_eq!(
        service.try_auto_recharge("nope", noon()?).await.err(),
        Some(missing())
    );

    service.upsert_project(ProjectBillingState::enabled("poor", 5));
    assert_eq!(
        service.deduct_balance_atomic("poor", 6),
        Err(GovernanceError::InsufficientBalance(
            AI_BALANCE_INSUFFICIENT_MESSAGE.to_string()
        ))
    );
    // Without auto-recharge set up, there is nothing to charge.
    assert!(!service.try_auto_recharge("poor", noon()?).await?);

    // Inside the hour after a declined charge, the card is not tried again.
    let mut declined = auto_recharging("declined", 100);
    declined.auto_recharge_last_failed_at = Some(noon()? - ChronoDuration::minutes(10));
    service.upsert_project(declined);
    assert!(!service.try_auto_recharge("declined", noon()?).await?);
    assert!(card.charges.lock().is_empty());

    // Another server holding the recharge lock means no charge here.
    let lock = Arc::new(LocalCacheBackend::new(100));
    let shared: Arc<dyn DistributedLock> = lock.clone();
    let locked = AIBillingService::new(Arc::clone(&shared), Arc::new(AlwaysSucceedCharger));
    locked.upsert_project(auto_recharging("busy", 100));
    let lease = shared
        .acquire("ai:auto-recharge:busy", std::time::Duration::from_secs(30))
        .await?
        .ok_or("lock not taken")?;
    assert!(!locked.try_auto_recharge("busy", noon()?).await?);
    shared.release(&lease).await?;
    // Free again, the self-hosted charger always succeeds.
    assert!(locked.try_auto_recharge("busy", noon()?).await?);
    assert_eq!(
        locked.get_project("busy").map(|p| p.balance_usd_cents),
        Some(2_100)
    );
    Ok(())
}

#[tokio::test]
async fn ai_billing_service_renews_lock_while_charging() -> TestResult {
    #[derive(Debug)]
    struct SlowCard {
        delay: std::time::Duration,
        calls: parking_lot::Mutex<u32>,
    }

    #[async_trait::async_trait]
    impl AutoRechargeCharger for SlowCard {
        async fn charge(&self, _project_id: &str, _amount_cents: i64) -> Result<(), String> {
            *self.calls.lock() += 1;
            tokio::time::sleep(self.delay).await;
            Ok(())
        }
    }

    let lock = Arc::new(LocalCacheBackend::new(100));
    let shared: Arc<dyn DistributedLock> = lock.clone();
    let card = Arc::new(SlowCard {
        delay: std::time::Duration::from_millis(300),
        calls: parking_lot::Mutex::new(0),
    });
    let service = Arc::new(
        AIBillingService::new(Arc::clone(&shared), card.clone())
            .with_lock_timeout(std::time::Duration::from_millis(100)),
    );
    service.upsert_project(auto_recharging("slow-renew", 100));

    let s1 = Arc::clone(&service);
    let now = noon()?;
    let handle = tokio::spawn(async move { s1.try_auto_recharge("slow-renew", now).await });
    // Wait past the initial 100ms TTL so only a renewed lease blocks a second contender.
    tokio::time::sleep(std::time::Duration::from_millis(180)).await;
    assert!(!service.try_auto_recharge("slow-renew", now).await?);
    assert!(handle.await??);
    assert_eq!(*card.calls.lock(), 1);
    assert_eq!(
        service
            .get_project("slow-renew")
            .map(|p| p.balance_usd_cents),
        Some(2_100)
    );
    Ok(())
}

#[test]
fn daily_limits_hold_each_lane_as_node_holds_them() -> TestResult {
    // A legacy incident feature without a subject counts in the incident lane.
    assert_eq!(
        get_daily_usage_lanes(AI_INCIDENT_INVESTIGATION_FEATURE, None, None),
        vec![AiDailyUsageLane::Incident]
    );
    assert_eq!(
        get_daily_usage_lanes(AI_ALERT_INVESTIGATION_FEATURE, None, Some("a1")),
        vec![AiDailyUsageLane::Alert]
    );

    let counter = AiDailyUsageCounter::new();
    let now = noon()?;
    // No limits set: nothing is held.
    assert!(counter
        .check_budget("free", &[AiDailyUsageLane::Alert], now)
        .is_ok());

    // An alert lane with no limit of its own holds nothing either.
    counter.set_limits(
        "incident-only",
        DailyUsageLimits {
            incident_daily_token_limit: Some(5),
            alert_daily_token_limit: None,
            project_daily_token_limit: None,
        },
    );
    assert!(counter
        .check_budget("incident-only", &[AiDailyUsageLane::Alert], now)
        .is_ok());

    counter.set_limits(
        "p",
        DailyUsageLimits {
            incident_daily_token_limit: None,
            alert_daily_token_limit: Some(10),
            project_daily_token_limit: Some(100),
        },
    );
    counter.record(
        "p",
        &[AiDailyUsageLane::Alert, AiDailyUsageLane::Alert],
        10,
        now,
    );
    // Counted once per lane however often it is named.
    assert_eq!(counter.snapshot("p", now).alert_tokens, 10);
    assert!(matches!(
        counter.check_budget("p", &[AiDailyUsageLane::Alert], now),
        Err(GovernanceError::DailyLimitExceeded {
            lane: AiDailyUsageLane::Alert,
            used: 10,
            limit: 10
        })
    ));
    // A lane without a limit, or the project lane named, holds nothing more.
    assert!(counter
        .check_budget(
            "p",
            &[AiDailyUsageLane::Incident, AiDailyUsageLane::Project],
            now
        )
        .is_ok());
    counter.record("p", &[AiDailyUsageLane::Project], 90, now);
    assert!(matches!(
        counter.check_budget("p", &[], now),
        Err(GovernanceError::DailyLimitExceeded {
            lane: AiDailyUsageLane::Project,
            used: 100,
            limit: 100
        })
    ));
    Ok(())
}

#[test]
fn run_limits_decide_and_say_what_node_says() {
    // Node's AIAgentRunLimitsHelper, its answers taken from the Node release.
    let limits = AIAgentRunLimits {
        max_llm_calls: Some(1),
        max_tool_calls: Some(1_000),
        max_tokens: Some(2_500_000),
        max_wall_clock_ms: 90_000,
        time_limit_source: AIRunTimeLimitSource::Project,
    };
    let said = [
        (AIRunStopReason::TimeLimit, "This run has reached its time limit of 2 minutes. Answer now with the findings so far, clearly stating what you could and could not verify and what you would check next. Do not request more tools.", "Skipped: this run has reached its time limit of 2 minutes. Answer with the data you already have.", "_This run stopped at this project's time limit of 2 minutes per run. Change it in Project Settings → AI → AI Features → More settings → Limits per run._", "_This run stopped at this project's time limit of 2 minutes per run. Change it in [Project Settings → AI → AI Features → More settings → Limits per run](https://x/y)._", "This run stopped at this project's time limit of 2 minutes per run. Change it in Project Settings → AI → AI Features → More settings → Limits per run."),
        (AIRunStopReason::ModelCalls, "This is the last model call this run may make: the project allows 1 model call per run. Answer now with the findings so far, clearly stating what you could and could not verify and what you would check next. Do not request more tools.", "Skipped: this run has reached the project's limit of 1 model call per run. Answer with the data you already have.", "_This run stopped at this project's limit of 1 model call per run. Change it in Project Settings → AI → AI Features → More settings → Limits per run._", "_This run stopped at this project's limit of 1 model call per run. Change it in [Project Settings → AI → AI Features → More settings → Limits per run](https://x/y)._", "This run stopped at this project's limit of 1 model call per run. Change it in Project Settings → AI → AI Features → More settings → Limits per run."),
        (AIRunStopReason::ToolCalls, "This run has made 1,000 tool calls, the most the project allows per run. Answer now with the findings so far, clearly stating what you could and could not verify and what you would check next. Do not request more tools.", "Skipped: this run has made 1,000 tool calls, the most the project allows per run. Answer with the data you already have.", "_This run stopped at this project's limit of 1,000 tool calls per run. Change it in Project Settings → AI → AI Features → More settings → Limits per run._", "_This run stopped at this project's limit of 1,000 tool calls per run. Change it in [Project Settings → AI → AI Features → More settings → Limits per run](https://x/y)._", "This run stopped at this project's limit of 1,000 tool calls per run. Change it in Project Settings → AI → AI Features → More settings → Limits per run."),
        (AIRunStopReason::Tokens, "This run is about to reach the project's limit of 2,500,000 tokens per run. Answer now with the findings so far, clearly stating what you could and could not verify and what you would check next. Do not request more tools.", "Skipped: this run has reached the project's limit of 2,500,000 tokens per run. Answer with the data you already have.", "_This run stopped at this project's limit of 2,500,000 tokens per run. Change it in Project Settings → AI → AI Features → More settings → Limits per run._", "_This run stopped at this project's limit of 2,500,000 tokens per run. Change it in [Project Settings → AI → AI Features → More settings → Limits per run](https://x/y)._", "This run stopped at this project's limit of 2,500,000 tokens per run. Change it in Project Settings → AI → AI Features → More settings → Limits per run."),
        (AIRunStopReason::Loop, "Your recent tool calls keep returning what you have already seen, so this run is going in circles. Answer now with the findings so far, clearly stating what you could and could not verify and what you would check next. Do not request more tools.", "Skipped: this run is going in circles. Answer with the data you already have.", "_This run stopped early: it kept repeating calls that showed it nothing new._", "_This run stopped early: it kept repeating calls that showed it nothing new._", "This run stopped early: it kept repeating calls that showed it nothing new."),
    ];
    for (reason, wrap_up, skipped, note, linked_note, text) in said {
        assert_eq!(limits.wrap_up_instruction(reason), wrap_up, "{reason:?}");
        assert_eq!(limits.skipped_tool_call_text(reason), skipped, "{reason:?}");
        assert_eq!(limits.stop_note(reason, None), note, "{reason:?}");
        assert_eq!(limits.stop_note(reason, Some("")), note, "{reason:?}");
        assert_eq!(
            limits.stop_note(reason, Some("https://x/y")),
            linked_note,
            "{reason:?}"
        );
        assert_eq!(limits.stop_note_text(reason), text, "{reason:?}");
    }
    let by_source = [
        (AIRunTimeLimitSource::Default, "_This run stopped at the default time limit of 1 minute per run. Change it in Project Settings → AI → AI Features → More settings → Limits per run._", "This run stopped at the default time limit of 1 minute per run. Change it in Project Settings → AI → AI Features → More settings → Limits per run."),
        (AIRunTimeLimitSource::Project, "_This run stopped at this project's time limit of 1 minute per run. Change it in Project Settings → AI → AI Features → More settings → Limits per run._", "This run stopped at this project's time limit of 1 minute per run. Change it in Project Settings → AI → AI Features → More settings → Limits per run."),
        (AIRunTimeLimitSource::IncidentInvestigation, "_This investigation stopped at the incident investigation time limit of 1 minute. Change it in Incidents → AI → Settings → More settings → Investigation limits._", "This investigation stopped at the incident investigation time limit of 1 minute. Change it in Incidents → AI → Settings → More settings → Investigation limits."),
        (AIRunTimeLimitSource::AlertInvestigation, "_This investigation stopped at the alert investigation time limit of 1 minute. Change it in Alerts → AI → Settings → More settings → Investigation limits._", "This investigation stopped at the alert investigation time limit of 1 minute. Change it in Alerts → AI → Settings → More settings → Investigation limits."),
        (AIRunTimeLimitSource::ChatApp, "_This answer stopped after 1 minute, the longest a chat answer may take. Ask AI in the Dashboard can take longer._", "This answer stopped after 1 minute, the longest a chat answer may take. Ask AI in the Dashboard can take longer."),
    ];
    for (time_limit_source, note, text) in by_source {
        let limits = AIAgentRunLimits {
            max_wall_clock_ms: 60_000,
            time_limit_source,
            ..limits.clone()
        };
        assert_eq!(limits.stop_note(AIRunStopReason::TimeLimit, None), note);
        assert_eq!(limits.stop_note_text(AIRunStopReason::TimeLimit), text);
    }
    let minutes: Vec<u64> = [0, 29_999, 30_000, 89_999, 90_000, 150_000]
        .into_iter()
        .map(|max_wall_clock_ms| {
            AIAgentRunLimits {
                max_wall_clock_ms,
                ..AIAgentRunLimits::default()
            }
            .time_limit_in_minutes()
        })
        .collect();
    assert_eq!(minutes, [1, 1, 1, 1, 2, 3]);
    assert_eq!(
        AIAgentRunLimits::default().max_wall_clock_ms,
        DEFAULT_AI_RUN_TIME_LIMIT_IN_MINUTES * 60_000
    );
    let chat = AIAgentRunLimits::for_workspace_chat();
    assert_eq!(
        (chat.max_wall_clock_ms, chat.time_limit_source),
        (
            CHAT_APP_ANSWER_TIME_LIMIT_IN_MINUTES * 60_000,
            AIRunTimeLimitSource::ChatApp
        )
    );
    assert_eq!(chat.deadline_at_ms(1_000), 1_000 + 25 * 60_000);

    let decision = |reason, may_answer| Some(AIRunStopDecision { reason, may_answer });
    let used =
        |llm_call_count, tool_call_count, token_count, last_call_token_count| AIAgentRunUsage {
            llm_call_count,
            tool_call_count,
            token_count,
            last_call_token_count,
        };
    assert_eq!(
        limits.stop_decision(&used(0, 0, 0, 0), 0, 90_000),
        decision(AIRunStopReason::TimeLimit, true)
    );
    let calls = AIAgentRunLimits {
        max_llm_calls: Some(3),
        ..limits.clone()
    };
    assert_eq!(
        calls.cap_stop_decision(&used(2, 0, 0, 0)),
        decision(AIRunStopReason::ModelCalls, true)
    );
    assert_eq!(calls.continuation_stop_reason(&used(2, 0, 0, 0)), None);
    assert_eq!(
        calls.continuation_stop_reason(&used(3, 0, 0, 0)),
        Some(AIRunStopReason::ModelCalls)
    );
    let tokens = AIAgentRunLimits {
        max_llm_calls: None,
        max_tokens: Some(100),
        ..limits.clone()
    };
    assert_eq!(
        tokens.cap_stop_decision(&used(9, 0, 60, 40)),
        decision(AIRunStopReason::Tokens, true)
    );
    assert_eq!(
        tokens.cap_stop_decision(&used(9, 0, 100, 0)),
        decision(AIRunStopReason::Tokens, false)
    );
    assert_eq!(tokens.cap_stop_decision(&used(9, 999, 50, 10)), None);
    let tools = AIAgentRunLimits {
        max_llm_calls: None,
        max_tokens: None,
        max_tool_calls: Some(2),
        ..limits.clone()
    };
    assert_eq!(
        tools.cap_stop_decision(&used(9, 2, 0, 0)),
        decision(AIRunStopReason::ToolCalls, true)
    );
    assert_eq!(
        tools.tool_call_refusal(2, 0, 5),
        Some(AIRunStopReason::ToolCalls)
    );
    assert_eq!(tools.tool_call_refusal(1, 0, 5), None);
    assert_eq!(
        tools.tool_call_refusal(0, 0, 90_000),
        Some(AIRunStopReason::TimeLimit)
    );
}

#[test]
fn the_pager_refuses_what_node_refuses() -> TestResult {
    let pager = ToolOutputPager::default();
    let short = pager.paginate("x", "short", None);
    assert!(!short.is_paged);
    assert_eq!(
        pager.execute_read(&Map::from_iter([("outputId".to_string(), json!("  "))])),
        Err("outputId is required — use the outputId named in the long output's note (e.g. \"out-1\").".to_string())
    );
    assert_eq!(
        pager.execute_read(&Map::from_iter([("outputId".to_string(), json!("out-9"))])),
        Err("No stored output is called \"out-9\" in this run (it may have been released to save memory). Re-run the command, narrowing it if you only need part of its output.".to_string())
    );
    Ok(())
}

#[test]
fn the_serializer_redacts_what_node_redacts() {
    let redact = |text: &str| ToolResultSerializer::redact(text).text;
    // Nested values are redacted wherever they are.
    let (value, count) = ToolResultSerializer::redact_json_value(
        &json!({"logs": ["password=hunter2", 7, null], "who": "alice@example.com"}),
        RedactionOptions::default(),
    );
    assert_eq!(
        value,
        json!({"logs": ["password=[redacted]", 7, null], "who": "[redacted-email]"})
    );
    assert_eq!(count, 2);

    // An image URI without base64 is left; a key block without its end is
    // left, as Node leaves it; "-----BEGIN " without a private key is left.
    assert_eq!(
        redact("data:image/svg+xml,<svg/>"),
        "data:image/svg+xml,<svg/>"
    );
    let open_key = format!("key: -----BEGIN {}\nMIIE", "PRIVATE KEY-----");
    assert_eq!(redact(&open_key), open_key);
    assert_eq!(
        redact("-----BEGIN CERTIFICATE-----"),
        "-----BEGIN CERTIFICATE-----"
    );
    // A short bearer token is not a secret; a three-part JWT is.
    assert_eq!(redact("Bearer abc"), "Bearer abc");
    assert_eq!(
        redact("eyJhbGciOiJIUzI1NiJ9xxxxxxxxxxxxxxx"),
        "eyJhbGciOiJIUzI1NiJ9xxxxxxxxxxxxxxx"
    );
    // A value is what follows the key and its spaces, a placeholder too, as Node reads it.
    assert_eq!(redact("password= next"), "password= [redacted]");
    assert_eq!(redact("password=[redacted-x]"), "password=[redacted]");
    // A long run of digits is no card; a domain without a real TLD is no
    // email; 999.1.1.1 is no address.
    assert_eq!(
        redact("id 12345678901234567890123"),
        "id 12345678901234567890123"
    );
    assert_eq!(redact("bob@localhost.1"), "bob@localhost.1");
    assert_eq!(redact("at 999.1.1.1 now"), "at 999.1.1.1 now");
}

#[test]
fn audiences_meet_and_posts_stay_where_their_subject_is_read() {
    let ops = ReadAudience::restricted(vec!["ops".to_string()], Vec::new(), Vec::new());
    assert_eq!(ops.intersect(&ReadAudience::project_wide()), ops);
    // An incident run posts only where everyone reading may read its
    // subject: never project-wide for a restricted subject.
    let filter = AIRunPrivacyFilter::for_sre_subject(ops.clone());
    assert!(!filter.may_post_to(&ReadAudience::project_wide()));
    assert!(filter.may_post_to(&ops));
}

#[test]
fn the_last_governance_paths_behave_as_node_does() -> TestResult {
    // A new UTC day starts every lane from nothing.
    let counter = AiDailyUsageCounter::new();
    let now = noon()?;
    counter.set_limits(
        "p",
        DailyUsageLimits {
            incident_daily_token_limit: None,
            alert_daily_token_limit: Some(10),
            project_daily_token_limit: None,
        },
    );
    counter.record(
        "p",
        &[AiDailyUsageLane::Alert],
        9,
        now - ChronoDuration::days(1),
    );
    counter.record("p", &[AiDailyUsageLane::Alert], 4, now);
    assert_eq!(counter.snapshot("p", now).alert_tokens, 4);
    assert!(counter
        .check_budget("p", &[AiDailyUsageLane::Alert], now)
        .is_ok());

    // Read to the end, the page says so.
    let pager = ToolOutputPager::with_bounds(5, 100);
    assert!(!pager.has_stored_outputs());
    let id = pager
        .paginate("out", "0123456789", None)
        .output_id
        .ok_or("not paged")?;
    assert!(pager.has_stored_outputs());
    let last = pager.execute_read(&Map::from_iter([
        ("outputId".to_string(), json!(id)),
        ("offset".to_string(), json!(5)),
    ]))?;
    assert!(last.contains("[End of output.]"), "{last}");

    // Arguments in a list are compared with their keys in order; a round
    // with no calls changes nothing.
    assert_eq!(
        canonical_arguments(&json!([{"b": 1, "a": 2}])),
        r#"[{"a":2,"b":1}]"#
    );
    let mut detector = AgentLoopDetector::new();
    assert_eq!(detector.record_round(&[]), AgentLoopVerdict::Continue);

    let redact = |text: &str| ToolResultSerializer::redact(text).text;
    // The header's name is a key whose value is the word Bearer, as Node reads it.
    assert_eq!(
        redact("Authorization: Bearer   abcdefghijklmnopqrstuvwx"),
        "Authorization: [redacted] [redacted-token]"
    );
    assert_eq!(redact("sk-short"), "sk-short");
    assert_eq!(redact("mypassword=abc"), "mypassword=abc");
    assert_eq!(
        redact("mail bob@example.com. now"),
        "mail [redacted-email]. now"
    );
    assert_eq!(redact("bob@localhost"), "bob@localhost");

    // A bracket that opens no note is cut through; a word longer than the
    // search is cut where it stands.
    assert_eq!(
        untrusted_line("see [x] and more words here", 9),
        "see [x]… [20 more characters omitted]"
    );
    assert_eq!(
        untrusted_line(&"x".repeat(100), 70),
        format!("{}… [30 more characters omitted]", "x".repeat(70))
    );
    Ok(())
}
