//! When the cost agent says that it is not ready, as nothing arrives.

use super::super::collector::{assess_cost_health, CostHealthInput};
use super::super::*;
use super::world::{World, OPENCOST};
use super::TestResult;
use crate::test_support::LogCapture;

const MINUTE_MS: i64 = 60_000;

/// An agent that started this many minutes ago and has read every hour since, and two before.
fn after(minutes: i64) -> CostHealthInput<'static> {
    let hours = minutes / 60;
    CostHealthInput {
        consecutive_poll_failures: 0,
        consecutive_ship_failures: 0,
        max_poll_failures: 3,
        last_shipped_end_ms: Some(hours * HOUR_MS),
        latest_closed_end_ms: hours * HOUR_MS,
        window_ms: HOUR_MS,
        stale_windows: 3,
        started_at_ms: 0,
        now_ms: minutes * MINUTE_MS,
        last_poll_error: None,
        last_ship_error: None,
        windows_completed: hours.unsigned_abs() + 2,
        windows_with_costs: 0,
        lookback_windows: 2,
    }
}

#[test]
fn hours_without_costs_are_told_from_hours_with_some() {
    // The first hours may be from before the engine was there, and the next ones late.
    assert_eq!(assess_cost_health(after(5 * 60)), (true, Vec::new()));
    let (is_healthy, reasons) = assess_cost_health(after(5 * 60 + 1));
    assert!(!is_healthy);
    assert_eq!(
        reasons,
        ["no costs have reached OneUptime in the 301 minutes since startup: the cost engine answered for 7 windows, all without costs"]
    );
    let once = CostHealthInput {
        windows_with_costs: 1,
        ..after(5 * 60 + 1)
    };
    assert_eq!(assess_cost_health(once), (true, Vec::new()));
    let refused = CostHealthInput {
        last_ship_error: Some("HTTP 403"),
        ..after(5 * 60 + 1)
    };
    let (_, reasons) = assess_cost_health(refused);
    assert_eq!(
        reasons,
        ["no costs have reached OneUptime in the 301 minutes since startup: sending them failed: HTTP 403"]
    );
}

#[tokio::test]
async fn an_engine_that_has_no_costs_for_any_hour_is_named_as_the_reason() -> TestResult {
    let engine = "opencost/opencost";
    let mut world = World::with(&[OPENCOST], vec![(engine, "", Vec::new())]).await?;
    // Windows of a second in place of an hour.
    world.more_settings = [
        ("WINDOW_SECONDS", "1"),
        ("ENGINE_SETTLE_SECONDS", "0"),
        ("HEALTH_STALE_WINDOWS", "2"),
    ]
    .map(|(name, value)| (name, value.to_string()))
    .to_vec();
    let settings = world.settings("auto", false);
    let log = LogCapture::start()?;
    let mut said = Vec::new();
    let health = world
        .collect_until_told(settings, |cluster, health| {
            let told = health.snapshot();
            let is_why = |reason: &String| reason.contains("all without costs");
            if said.is_empty() && told.reasons.iter().any(is_why) {
                assert!(cluster.shipped.is_empty());
                said = told.reasons;
                // And now it has some.
                cluster.engines = vec![(engine, "", vec!["prod"])];
            }
            !said.is_empty() && told.healthy
        })
        .await?;
    assert!(health.snapshot().healthy);
    assert!(!world.cluster.lock().shipped.is_empty());
    let log = log.text()?;
    assert!(
        log.contains("the cost agent is not ready any more"),
        "{log}"
    );
    Ok(())
}
