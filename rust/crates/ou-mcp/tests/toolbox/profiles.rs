//! The tools that read continuous profiles: where the time goes, what took more of it after a
//! change, and one function's part - by function, whatever line of it was running, and the time a
//! library takes put to the code of the project's own that called it.

use chrono::{DateTime, Duration, Utc};
use serde_json::{json, Value};
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

use crate::harness::{
    ch_time, insert, iso, lines, mcp, seed, TestResult, BILLING, CHECKOUT, DASHBOARD, PAYMENTS,
    PROJECT_A, PROJECT_B,
};

/// A sample of 10 ms of CPU time in `stack`, its leaf first, with the hash ingestion gives the
/// stack: the routes read a profile's stacks one hash at a time.
fn sample(project: &str, service: &str, at: DateTime<Utc>, stack: &[&str]) -> Value {
    json!({
        "_id": Uuid::new_v4().to_string(),
        "projectId": project,
        "primaryEntityId": service,
        "primaryEntityType": "Service",
        "profileId": "p1",
        "time": ch_time(at),
        "timeUnixNano": at.timestamp_nanos_opt().unwrap_or_default(),
        "stacktrace": stack,
        "stacktraceHash": hex::encode(Sha256::digest(stack.join("\n").as_bytes())),
        "frameTypes": stack.iter().map(|_| "").collect::<Vec<_>>(),
        "value": 10_000_000,
        "profileType": "cpu",
        "labels": {},
        "retentionDate": "2099-01-01 00:00:00",
        "createdAt": ch_time(at),
    })
}

/// The profile those samples are of.
fn profile(project: &str, service: &str, at: DateTime<Utc>, samples: i64) -> Value {
    json!({
        "_id": Uuid::new_v4().to_string(),
        "projectId": project,
        "primaryEntityId": service,
        "primaryEntityType": "Service",
        "profileId": "p1",
        "startTime": ch_time(at),
        "endTime": ch_time(at + Duration::minutes(10)),
        "startTimeUnixNano": at.timestamp_nanos_opt().unwrap_or_default(),
        "endTimeUnixNano": (at + Duration::minutes(10)).timestamp_nanos_opt().unwrap_or_default(),
        "durationNano": 600_000_000_000_i64,
        "profileType": "cpu",
        "unit": "nanoseconds",
        "periodType": "cpu",
        "period": 10_000_000,
        "sampleCount": samples,
        "retentionDate": "2099-01-01 00:00:00",
        "createdAt": ch_time(at),
    })
}

#[tokio::test]
async fn a_profile_says_where_the_time_goes_and_what_took_more_of_it() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    seed(&pool).await?;
    let now = DateTime::<Utc>::from_timestamp(Utc::now().timestamp(), 0).ok_or("now")?;
    let change = now - Duration::minutes(30);
    let (before, after) = (
        change - Duration::minutes(15),
        change + Duration::minutes(15),
    );
    let mut samples = Vec::new();
    for second in 0..60 {
        let (was, is) = (
            before + Duration::seconds(second),
            after + Duration::seconds(second),
        );
        samples.push(sample(
            PROJECT_A,
            CHECKOUT,
            was,
            &["total@src/cart.ts:10", "main@src/main.ts:1"],
        ));
        // After the change two thirds of it go to parsing; `total` moved down a few lines.
        samples.push(sample(
            PROJECT_A,
            CHECKOUT,
            is,
            match second < 40 {
                true => &[
                    "parse@node:internal/json:5",
                    "readCart@src/cart.ts:20",
                    "main@src/main.ts:1",
                ],
                false => &["total@src/cart.ts:14", "main@src/main.ts:1"],
            },
        ));
        samples.push(sample(
            PROJECT_A,
            PAYMENTS,
            is,
            &["settle@src/pay.ts:3"],
        ));
        samples.push(sample(
            PROJECT_B,
            BILLING,
            is,
            &["theirs@src/bill.ts:9"],
        ));
    }
    insert(&client, "ProfileSampleItemV3", &samples).await?;
    insert(
        &client,
        "ProfileItemV3",
        &[
            profile(PROJECT_A, CHECKOUT, before, 60),
            profile(PROJECT_A, CHECKOUT, after, 60),
            profile(PROJECT_A, PAYMENTS, after, 60),
            profile(PROJECT_B, BILLING, after, 60),
        ],
    )
    .await?;
    let mcp = mcp(&pool, client, "")?;
    let member = &mcp.keys.member_a;
    let window = |more: Value| {
        let mut arguments =
            json!({ "serviceId": CHECKOUT, "startTime": iso(change), "endTime": iso(now) });
        if let (Some(arguments), Some(more)) = (arguments.as_object_mut(), more.as_object()) {
            arguments.extend(more.clone());
        }
        arguments
    };

    let hot = mcp
        .read(member, "get_profile_hotspots", window(json!({})))
        .await?;
    let rows = lines(&hot);
    assert!(rows[0].starts_with("CPU time"), "{hot}");
    assert!(rows[0].contains("60 samples, 600 ms in all."), "{hot}");
    assert_eq!(
        rows[1..3],
        [
            "rank=1 | function=parse | file=node:internal/json | line=5 | code=the language runtime | self=67% | total=67% | selfValue=400 ms",
            "rank=2 | function=total | file=src/cart.ts | line=14 | code=the application's own code | self=33% | total=33% | ownCode=33% | selfValue=200 ms",
        ],
        "{hot}"
    );
    // By what a change can win back: the parsing is readCart's, which has no time of its own.
    let own = mcp
        .read(
            member,
            "get_profile_hotspots",
            window(json!({ "onlyOwnCode": true })),
        )
        .await?;
    assert!(
        lines(&own)[1].starts_with("rank=1 | function=readCart | file=src/cart.ts | line=20 | code=the application's own code | self=0% | total=67% | ownCode=67%"),
        "{own}"
    );
    assert!(
        own["citation"]["url"]
            .as_str()
            .is_some_and(|url| url.starts_with(&format!("{DASHBOARD}/{PROJECT_A}/profiles?serviceId={CHECKOUT}"))),
        "{own}"
    );

    let compared = mcp
        .read(
            member,
            "compare_profiles",
            json!({ "serviceId": CHECKOUT, "changeTime": iso(change), "windowMinutes": 30 }),
        )
        .await?;
    let said = compared["data"].as_str().unwrap_or_default();
    for words in [
        "function=parse | file=node:internal/json | code=the language runtime | selfBefore=0% | selfAfter=67% | change=+66.7 points | totalBefore=0% | totalAfter=67% | status=new",
        // The same function, though its line moved.
        "function=total | file=src/cart.ts | code=the application's own code | selfBefore=100% | selfAfter=33% | change=-66.7 points | totalBefore=100% | totalAfter=33% | status=faster",
        "function=readCart | file=src/cart.ts | ownCodeBefore=0% | ownCodeAfter=67% | change=+66.7 points",
    ] {
        assert!(said.contains(words), "no {words:?} in {said}");
    }

    let function = mcp
        .read(
            member,
            "get_profile_function",
            window(json!({
                "functionName": "readCart", "beforeStartTime": iso(change - Duration::minutes(30)),
                "beforeEndTime": iso(change),
            })),
        )
        .await?;
    let said = function["data"].as_str().unwrap_or_default();
    for words in [
        "Function: readCart",
        "File: src/cart.ts:20",
        "Whose code: the application's own code",
        "Self: 0% of the window (0 ns)",
        "Own-code time: 67% (400 ms)",
        "own-code time 0% -> 67%",
        "- 67%: main (src/main.ts)",
        "- 67%: parse (node:internal/json) (the language runtime)",
    ] {
        assert!(said.contains(words), "no {words:?} in {said}");
    }
    let unknown = mcp
        .read(
            member,
            "get_profile_function",
            window(json!({ "functionName": "settle" })),
        )
        .await?;
    assert!(
        unknown["data"]
            .as_str()
            .is_some_and(|said| said.starts_with("settle took no CPU time between")),
        "{unknown}"
    );

    // The whole project's, of what the caller reads: not the payments service's for whoever reads
    // the storefront alone, nor another project's for anyone.
    for (key, has_payments) in [(member, true), (&mcp.keys.storefront_a, false)] {
        let all = mcp
            .read(
                key,
                "get_profile_hotspots",
                json!({ "startTime": iso(change), "endTime": iso(now) }),
            )
            .await?;
        let said = all["data"].as_str().unwrap_or_default();
        assert_eq!(said.contains("function=settle"), has_payments, "{all}");
        assert!(said.contains("function=parse"), "{all}");
        assert!(!said.contains("theirs"), "{all}");
    }
    let nothing = mcp
        .read(
            member,
            "get_profile_hotspots",
            json!({ "startTime": "2026-01-01T00:00:00Z", "endTime": "2026-01-01T01:00:00Z" }),
        )
        .await?;
    assert!(
        nothing["data"]
            .as_str()
            .is_some_and(|said| said.starts_with("No profiles were received between")),
        "{nothing}"
    );
    Ok(())
}
