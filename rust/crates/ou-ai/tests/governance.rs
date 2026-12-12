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
