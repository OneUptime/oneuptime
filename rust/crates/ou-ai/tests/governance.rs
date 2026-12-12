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
}
