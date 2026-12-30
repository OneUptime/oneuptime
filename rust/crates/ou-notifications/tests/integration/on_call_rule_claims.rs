//! A claim whose notifications may not have been written, as it is kept for whoever runs the page's
//! rules next. Servers of the Node release read it, and keep theirs in the same form
//! (`OnCallRuleClaims.toCacheValue`).

use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_notifications::rules::{OnCallRuleClaimInFlight, FALLBACK_CLAIM_KEY};
use serde_json::{json, Value};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[tokio::test]
async fn a_claim_in_flight_is_kept_as_node_keeps_it() -> TestResult {
    let cache = LocalCacheBackend::new(100);
    let page = Uuid::from_u128(1);
    let claim = OnCallRuleClaimInFlight {
        claim_key: "rule-1:repeat:2".to_owned(),
        rule_id: "rule-1".to_owned(),
        claimed_at_ms: 1_780_000_000_000,
        owed: true,
    };
    claim.keep(&cache, page).await;

    let key = "on-call-rule-claims-in-flight-00000000-0000-0000-0000-000000000001";
    let kept = cache.get(key).await?.ok_or("no claim under Node's key")?;
    assert_eq!(
        serde_json::from_str::<Value>(&kept)?,
        json!({
            "claimKey": "rule-1:repeat:2",
            "ruleId": "rule-1",
            "claimedAt": 1_780_000_000_000_i64,
            "owed": true,
        })
    );
    assert_eq!(
        serde_json::from_str::<OnCallRuleClaimInFlight>(&kept)?,
        claim
    );
    Ok(())
}

#[test]
fn a_claim_a_node_server_kept_is_read() -> TestResult {
    // The fallback's claim, which has no rule; one that does not say it is owed is not.
    let kept = r#"{"claimKey":"__fallback__","ruleId":"","claimedAt":1780000000000}"#;
    assert_eq!(
        serde_json::from_str::<OnCallRuleClaimInFlight>(kept)?,
        OnCallRuleClaimInFlight {
            claim_key: FALLBACK_CLAIM_KEY.to_owned(),
            rule_id: String::new(),
            claimed_at_ms: 1_780_000_000_000,
            owed: false,
        }
    );
    Ok(())
}
