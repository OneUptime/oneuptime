//! The tiers of an SLO's error budget policy each have a threshold of their own: of two at one
//! threshold, the budget would only ever reach one.

use crate::server::{allow, Server, TestResult};
use http::{Method, StatusCode};
use ou_db_pg::{find_table, InteractionProps, UpdateBy};
use serde_json::{json, Value};

const TIERS: &str = "/service-level-objective-error-budget-policy-tier";

fn tier(slo: &str, threshold: &Value) -> Value {
    json!({
        "serviceLevelObjectiveId": slo, "name": "Careful", "whatWeDo": "We stop releases.",
        "thresholdPercentage": threshold,
    })
}

#[tokio::test]
async fn a_tier_is_not_saved_at_the_threshold_of_another() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let admins = server.team(&[allow("ProjectAdmin", &[])]).await?;
    let admin = server.member_of(&admins).await?;
    let mut slos = Vec::new();
    for name in ["checkout", "search"] {
        let slo = json!({ "name": name, "slug": name, "targetPercentage": 99.9 });
        slos.push(server.row("ServiceLevelObjective", slo).await?);
    }
    let [checkout, search] = slos.as_slice() else {
        return Err("an SLO is missing".into());
    };
    let mut tiers = Vec::new();
    for (slo, threshold) in [
        (checkout, 25.0),
        (checkout, 10.0),
        (checkout, 33.333),
        (search, 25.0),
    ] {
        let tier = tier(slo, &json!(threshold));
        tiers.push(server.create(&admin, TIERS, tier).await?);
    }
    let [quarter, tenth, ..] = tiers.as_slice() else {
        return Err("a tier is missing".into());
    };
    let change = async |tier: &str, threshold: &Value| {
        let data = json!({ "data": { "thresholdPercentage": threshold } });
        let path = format!("{TIERS}/{tier}");
        server.ask(&admin, Method::PUT, &path, data).await
    };

    for (threshold, shown) in [
        (json!(25), "25%"),
        (json!("25.00"), "25%"),
        (json!(33.333), "33.33%"),
    ] {
        let another = json!({ "data": tier(checkout, &threshold) });
        for (status, answer) in [
            server.ask(&admin, Method::POST, TIERS, another).await?,
            change(tenth, &threshold).await?,
        ] {
            assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
            let told = format!("already has a tier at {shown}");
            assert!(answer.to_string().contains(&told), "{answer}");
        }
    }
    let (Value::Object(both), Value::Object(one)) = (
        json!({ "_id": { "_type": "Includes", "value": [quarter, tenth] } }),
        json!({ "thresholdPercentage": 75 }),
    ) else {
        return Err("no objects".into());
    };
    let update = UpdateBy::new(both, one, InteractionProps::root());
    let table = find_table("ServiceLevelObjectiveErrorBudgetPolicyTier").ok_or("no table")?;
    let refused = server.service().update_by(table, update).await;
    let refused = refused.err().ok_or("two tiers have one threshold")?;
    assert!(
        refused.to_string().contains("already has a tier at 75%"),
        "{refused}"
    );

    // A tier keeps its own threshold, and the one it leaves is free.
    for (tier, threshold) in [(quarter, 25), (quarter, 50), (tenth, 25)] {
        let (status, answer) = change(tier, &json!(threshold)).await?;
        assert_eq!(status, StatusCode::OK, "{threshold} {answer}");
    }
    Ok(())
}
