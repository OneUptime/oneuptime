//! What a feature flag's variants did: each variant of each flag of each service, against its
//! flag's baseline, as far as the caller reads the telemetry.

use chrono::{DateTime, Duration, Utc};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::harness::{
    ch_time, insert, lines, mcp, seed, TestResult, CHECKOUT, PAYMENTS, PROJECT_A, PROJECT_B,
};

/// The RUM application whose sessions carry `checkout-v2` too.
const STOREFRONT_APP: &str = "a7777777-7777-4777-8777-777777777777";

/// A span of `service`, started `at`, that took `ms` and carries `attributes` and `events`.
fn span(
    project: &str,
    service: &str,
    at: DateTime<Utc>,
    ms: i64,
    failed: bool,
    attributes: Value,
    events: Value,
) -> Value {
    let start = at.timestamp_nanos_opt().unwrap_or_default();
    let span_id = Uuid::new_v4().simple().to_string();
    json!({
        "_id": span_id,
        "projectId": project,
        "primaryEntityId": service,
        "primaryEntityType": "OpenTelemetry",
        "traceId": Uuid::new_v4().simple().to_string(),
        "spanId": &span_id[..16],
        "name": "POST /checkout",
        "kind": "SPAN_KIND_SERVER",
        "startTime": ch_time(at),
        "endTime": ch_time(at + Duration::milliseconds(ms)),
        "startTimeUnixNano": start,
        "endTimeUnixNano": start + ms * 1_000_000,
        "durationUnixNano": ms * 1_000_000,
        "statusCode": if failed { 2 } else { 1 },
        "attributes": attributes,
        "attributeKeys": attributes.as_object().map(|a| a.keys().cloned().collect::<Vec<_>>()),
        "events": events.to_string(),
        "retentionDate": "2099-01-01 00:00:00",
        "createdAt": ch_time(at),
    })
}

/// `count` spans of `checkout-v2`'s `variant` on `service`, `failed` of them failed.
fn checkout_spans(
    project: &str,
    service: &str,
    at: DateTime<Utc>,
    variant: &str,
    count: usize,
    failed: usize,
    ms: i64,
) -> Vec<Value> {
    let attributes = json!({
        "feature_flag.key": "checkout-v2",
        "feature_flag.variant": variant,
        "feature_flag.provider.name": "LaunchDarkly",
    });
    (0..count)
        .map(|n| {
            span(
                project,
                service,
                at,
                ms,
                n < failed,
                attributes.clone(),
                json!([]),
            )
        })
        .collect()
}

/// `count` spans whose `feature_flag.evaluation` event chose `new-pricing`'s `variant`.
fn pricing_spans(at: DateTime<Utc>, variant: &str, count: usize) -> Vec<Value> {
    let events = json!([{
        "time": ch_time(at),
        "name": "feature_flag.evaluation",
        "attributes": { "feature_flag.key": "new-pricing", "feature_flag.result.variant": variant },
    }]);
    (0..count)
        .map(|_| {
            span(
                PROJECT_A,
                PAYMENTS,
                at,
                40,
                false,
                json!({}),
                events.clone(),
            )
        })
        .collect()
}

/// A finalized RUM session of the storefront that chose `variant`, with an error or none.
fn session(at: DateTime<Utc>, variant: &str, failed: bool) -> Value {
    let attributes = json!({ "feature_flags.checkout-v2": variant });
    json!({
        "projectId": PROJECT_A,
        "rumApplicationId": STOREFRONT_APP,
        "primaryEntityId": STOREFRONT_APP,
        "primaryEntityType": "RumApplication",
        "sessionId": Uuid::new_v4().to_string(),
        "startTime": ch_time(at),
        "endTime": ch_time(at + Duration::minutes(1)),
        "version": 2,
        "isFinalized": true,
        "errorCount": i32::from(failed),
        "hasError": failed,
        "attributes": attributes,
        "attributeKeys": ["feature_flags.checkout-v2"],
        "retentionDate": "2099-01-01 00:00:00",
        "createdAt": ch_time(at),
    })
}

#[tokio::test]
async fn a_variant_that_fails_more_than_its_baseline_is_found_in_the_callers_telemetry(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, client) = ou_testkit::or_skip!(
        ou_db_ch::testing::fresh_clickhouse_tables(&[
            "SpanItemV3",
            "ExceptionItemV3",
            "RumSessionV1"
        ])
        .await?
    );
    seed(&pool).await?;
    let at = Utc::now() - Duration::minutes(10);
    let mut spans = Vec::new();
    // checkout-v2 on checkout: "on" fails half the time and is five times slower.
    spans.extend(checkout_spans(PROJECT_A, CHECKOUT, at, "off", 60, 1, 100));
    spans.extend(checkout_spans(PROJECT_A, CHECKOUT, at, "on", 60, 30, 500));
    // new-pricing on payments, told by span events: both variants alike.
    spans.extend(pricing_spans(at, "a", 60));
    spans.extend(pricing_spans(at, "b", 55));
    // Another project's flag, and one too long ago.
    spans.extend(checkout_spans(PROJECT_B, CHECKOUT, at, "on", 60, 60, 900));
    spans.extend(checkout_spans(
        PROJECT_A,
        CHECKOUT,
        at - Duration::hours(3),
        "off",
        60,
        60,
        900,
    ));
    insert(&client, "SpanItemV3", &spans).await?;
    // The storefront's sessions: one in three of "on"'s had an error.
    let sessions: Vec<Value> = (0..30)
        .map(|n| session(at, "off", n == 0))
        .chain((0..30).map(|n| session(at, "on", n % 3 == 0)))
        .collect();
    insert(&client, "RumSessionV1", &sessions).await?;
    let mcp = mcp(&pool, client, "")?;

    // An owner reads the RUM sessions too.
    let impact = mcp
        .read(&mcp.keys.owner_a, "query_feature_flag_impact", json!({}))
        .await?;
    let rows = lines(&impact);
    assert_eq!(rows.len(), 3, "{impact}");
    assert_eq!(
        impact["citation"]["label"],
        json!("Feature flag impact (3 flags, 2 regressions)")
    );
    // The worst first: checkout-v2 on checkout, against "off".
    assert!(
        rows[0].starts_with(&format!(
            "flagKey=checkout-v2 | service=checkout | serviceId={CHECKOUT} | provider=LaunchDarkly | verdict=regression | baselineVariant=off | suspectVariant=on | signals=[\"error_rate\",\"p99_latency\"] | reasons=[\"span error rate 1.7% -> 50% (+48.33 pp, 30x, 30/60 spans)\",\"p99 latency 100\u{a0}ms -> 500\u{a0}ms (+400\u{a0}ms, 5x)\"] | errorRateBaselinePercent=1.67 | errorRateSuspectPercent=50 | p99BaselineMs=100 | p99SuspectMs=500 | sampleTraceId="
        )),
        "{}",
        rows[0]
    );
    assert!(rows[0].contains(" | variantCount=2 | variants=[{\"variant\":\"off\",\"spans\":60,\"errors\":1,\"errorRatePercent\":1.67,\"p99Ms\":100,\"exceptions\":0,\"exceptionRatePercent\":0},{\"variant\":\"on\",\"spans\":60,\"errors\":30,\"errorRatePercent\":50,\"p99Ms\":500,\"exceptions\":0,\"exceptionRatePercent\":0}] | explanation=Feature flag \"checkout-v2\" variant \"on\" regressed vs baseline \"off\""), "{}", rows[0]);
    // The storefront's sessions, a cohort of their own.
    assert!(
        rows[1].starts_with(&format!(
            "flagKey=checkout-v2 | service={STOREFRONT_APP} | serviceId={STOREFRONT_APP} | verdict=regression | baselineVariant=off | suspectVariant=on | signals=[\"rum_error_rate\"] | reasons=[\"RUM error session rate 3.3% -> 33.3% (+30 pp, 10x, 10/30 sessions)\"]"
        )),
        "{}",
        rows[1]
    );
    assert!(
        rows[2].starts_with(&format!(
            "flagKey=new-pricing | service=payments | serviceId={PAYMENTS} | verdict=healthy | baselineVariant=a | variantCount=2 |"
        )),
        "{}",
        rows[2]
    );
    assert!(rows[2].ends_with("explanation=Feature flag \"new-pricing\" shows no statistically significant regression across 2 eligible variants compared against baseline \"a\"."), "{}", rows[2]);
    assert_eq!(impact["citation"]["target"], json!({ "type": "Traces" }));

    // A member may not read RUM sessions, so none is read for them: the spans' flags alone.
    let of_spans = mcp
        .read(&mcp.keys.member_a, "query_feature_flag_impact", json!({}))
        .await?;
    let rows = lines(&of_spans);
    assert_eq!(rows.len(), 2, "{of_spans}");
    assert!(
        rows[0].starts_with("flagKey=checkout-v2 | service=checkout |"),
        "{}",
        rows[0]
    );
    assert!(
        rows[1].starts_with("flagKey=new-pricing | service=payments |"),
        "{}",
        rows[1]
    );

    // The regressions alone, one flag at most.
    let worst = mcp
        .read(
            &mcp.keys.owner_a,
            "query_feature_flag_impact",
            json!({ "onlyRegressions": true, "limit": 1 }),
        )
        .await?;
    assert_eq!(lines(&worst).len(), 1, "{worst}");
    assert_eq!(worst["isTruncated"], json!(true));
    assert_eq!(
        worst["citation"]["label"],
        json!("Feature flag impact (1 flag, 1 regression)")
    );

    // Whoever reads the storefront's telemetry alone sees checkout's flag, of its spans; they may
    // not read services, so it is named by its id.
    let labelled = mcp
        .read(
            &mcp.keys.storefront_a,
            "query_feature_flag_impact",
            json!({}),
        )
        .await?;
    let rows = lines(&labelled);
    assert_eq!(rows.len(), 1, "{labelled}");
    assert!(
        rows[0].starts_with(&format!(
            "flagKey=checkout-v2 | service={CHECKOUT} | serviceId={CHECKOUT} | provider=LaunchDarkly | verdict=regression |"
        )),
        "{}",
        rows[0]
    );

    // One service, one flag.
    let of_payments = mcp
        .read(
            &mcp.keys.member_a,
            "query_feature_flag_impact",
            json!({ "serviceId": PAYMENTS, "flagKey": "new-pricing" }),
        )
        .await?;
    assert_eq!(lines(&of_payments).len(), 1, "{of_payments}");
    let none = mcp
        .read(
            &mcp.keys.member_a,
            "query_feature_flag_impact",
            json!({ "flagKey": "dark-mode" }),
        )
        .await?;
    assert_eq!(
        none["data"],
        json!("No feature flag telemetry found for \"dark-mode\" in the selected time range.")
    );
    assert_eq!(none["rowCount"], json!(0));

    // The other project reads its own flag alone: too few spans of any other variant to judge.
    let theirs = mcp
        .read(&mcp.keys.member_b, "query_feature_flag_impact", json!({}))
        .await?;
    let rows = lines(&theirs);
    assert_eq!(rows.len(), 1, "{theirs}");
    assert!(rows[0].contains("verdict=insufficient_data"), "{}", rows[0]);

    // Who reads no traces runs it not.
    let (status, error) = mcp
        .refusal(
            &mcp.keys.incidents_a,
            "query_feature_flag_impact",
            json!({}),
        )
        .await?;
    assert_eq!(
        (status, error.as_str()),
        (403, "Permission denied for tool: query_feature_flag_impact")
    );
    Ok(())
}
