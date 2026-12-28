//! What a feed's own settings leave no place for, on the test PostgreSQL and ClickHouse: the
//! indicators below a **Minimum Confidence** that was raised, or that an update puts below it,
//! and those of a deleted feed match and mark nothing; a minimum lowered again brings them back;
//! and a changed **Confidence** is that of every indicator of a list or a CrowdSec feed after the
//! next poll. The indicators of a disabled feed go on.

use super::threat_intel_feed_polls::{
    answer, create_connection, create_feed, feed_of, google_service_account_json, identities,
    indicator, make_due, polls, seed_project, service, TestResult,
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{InteractionProps, PgService};
use ou_domain_platform::security_threat_intel_lookup::find_active_indicators_by_values;
use ou_domain_platform::threat_intel::enricher::enrich_normalized_events;
use ou_domain_platform::threat_intel::poller::ThreatIntelPolls;
use ou_security::normalized_event::NormalizedEvent;
use ou_security_connectors::testing::{path_of, query_of, FakeApi};
use ou_security_connectors::transport::{
    ConnectorTransport, HttpRequest, HttpResponse, TransportError,
};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration as StdDuration;
use uuid::Uuid;

/// Runs the job that polls the feeds. How many polls failed.
async fn run(polls: &ThreatIntelPolls) -> TestResult<u64> {
    let pass = polls
        .poll_due_feeds(Utc::now(), StdDuration::from_secs(120))
        .await?;
    Ok(pass.failed)
}

/// Those of `values` that an active indicator of the project names, with its confidence.
async fn active(
    ch: &ClickHouseClient,
    project: Uuid,
    values: &[&str],
) -> TestResult<BTreeMap<String, i64>> {
    let values: Vec<String> = values.iter().map(|value| (*value).to_string()).collect();
    let found =
        find_active_indicators_by_values(ch, &project.to_string(), &values, Utc::now()).await?;
    Ok(found
        .into_iter()
        .map(|indicator| (indicator.indicator_value, indicator.confidence as i64))
        .collect())
}

/// The names of the feeds with an active indicator that names one of `values`.
async fn feeds_matching(
    ch: &ClickHouseClient,
    project: Uuid,
    values: &[String],
) -> TestResult<Vec<String>> {
    let found =
        find_active_indicators_by_values(ch, &project.to_string(), values, Utc::now()).await?;
    let mut feeds: Vec<String> = found.into_iter().map(|found| found.feed_name).collect();
    feeds.sort();
    Ok(feeds)
}

fn held(values: &[(&str, i64)]) -> BTreeMap<String, i64> {
    values
        .iter()
        .map(|(value, confidence)| ((*value).to_string(), *confidence))
        .collect()
}

/// An edit of a feed, as its form saves it.
async fn edit(service: &PgService, feed: Uuid, fields: Value) -> TestResult {
    let table =
        ou_db_pg::metadata::find_table("ThreatIntelFeed").ok_or("no ThreatIntelFeed table")?;
    let data = fields.as_object().cloned().unwrap_or_default();
    service
        .update_one_by_id(table, feed, data, None, &InteractionProps::root())
        .await?;
    Ok(())
}

async fn summary(pool: &PgPool, feed: Uuid) -> TestResult<String> {
    Ok(feed_of(pool, feed)
        .await?
        .try_get::<Option<String>, _>("lastPollSummary")?
        .unwrap_or_default())
}

fn taxii(minimum: i64) -> Value {
    json!({
        "name": "ISAC",
        "feedType": "taxii",
        "apiRootUrl": "https://taxii.example.com/api1/",
        "collectionId": "c1",
        "minimumConfidence": minimum,
    })
}

#[tokio::test]
async fn a_changed_minimum_confidence_reaches_the_indicators_a_feed_has_read() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["ThreatIntelIndicatorItemV1"]).await?);
    let service = service(&pool)?;
    let project = seed_project(&pool).await?;
    let feed = create_feed(&service, project, taxii(50)).await?;
    // The whole collection for a poll from the start, nothing for one that goes on.
    let api = FakeApi::new(|request, _| {
        let mut page = json!({});
        if query_of(request, "added_after").is_none() {
            page = json!({ "objects": [
                indicator("indicator--low", "[ipv4-addr:value = '198.51.100.7' OR domain-name:value = 'low.example']", json!({ "confidence": 20 })),
                indicator("indicator--high", "[ipv4-addr:value = '198.51.100.8']", json!({ "confidence": 80 })),
                indicator("indicator--unscored", "[ipv4-addr:value = '198.51.100.9']", json!({ "confidence": null })),
            ] });
        }
        Ok(answer(200, &page.to_string(), &[]))
    });
    let polls = polls(&pool, &service, &ch, &api);
    let values = [
        "198.51.100.7",
        "low.example",
        "198.51.100.8",
        "198.51.100.9",
    ];
    let above = held(&[("198.51.100.8", 80), ("198.51.100.9", 0)]);
    let all = held(&[
        ("198.51.100.7", 20),
        ("low.example", 20),
        ("198.51.100.8", 80),
        ("198.51.100.9", 0),
    ]);
    assert_eq!(run(&polls).await?, 0);
    assert_eq!(active(&ch, project, &values).await?, above);

    // Twice, as what a feed let go once comes back like what it never took.
    for _ in 0..2 {
        // Lowered: what was left out is there after the next poll.
        edit(&service, feed, json!({ "minimumConfidence": 0 })).await?;
        assert_eq!(run(&polls).await?, 0);
        assert_eq!(active(&ch, project, &values).await?, all);

        // Raised: what is below it now stops matching.
        edit(&service, feed, json!({ "minimumConfidence": 50 })).await?;
        assert_eq!(run(&polls).await?, 0);
        assert_eq!(active(&ch, project, &values).await?, above);
        let said = summary(&pool, feed).await?;
        assert!(
            said.contains(
                "1 below minimum confidence, let go 2 stored values below minimum confidence"
            ),
            "{said}"
        );
    }
    let requests = api.requests();
    assert_eq!(requests.len(), 5);
    assert!(requests
        .iter()
        .all(|request| query_of(request, "added_after").is_none()));
    // Not withdrawn by the provider: the Dashboard says Expired, not Revoked.
    assert!(identities(&ch, feed)
        .await?
        .values()
        .all(|(_, revoked)| !revoked));

    // Sent back as it is stored: the next poll goes on where the last one came to.
    edit(&service, feed, json!({ "minimumConfidence": 50 })).await?;
    make_due(&pool, feed).await?;
    assert_eq!(run(&polls).await?, 0);
    let requests = api.requests();
    assert_eq!(requests.len(), 6);
    assert!(query_of(&requests[5], "added_after").is_some());
    assert_eq!(active(&ch, project, &values).await?, above);
    Ok(())
}

#[tokio::test]
async fn a_raised_minimum_holds_when_the_source_does_not_answer() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["ThreatIntelIndicatorItemV1"]).await?);
    let service = service(&pool)?;
    let project = seed_project(&pool).await?;
    let feed = create_feed(&service, project, taxii(0)).await?;
    let page = json!({ "objects": [
        indicator("indicator--low", "[ipv4-addr:value = '198.51.100.7']", json!({ "confidence": 20 })),
        indicator("indicator--high", "[ipv4-addr:value = '198.51.100.8']", json!({})),
    ] })
    .to_string();
    let api = FakeApi::new(move |_, before| {
        Ok(match before {
            0 => answer(200, &page, &[]),
            _ => answer(403, "no", &[]),
        })
    });
    let polls = polls(&pool, &service, &ch, &api);
    let values = ["198.51.100.7", "198.51.100.8"];
    assert_eq!(run(&polls).await?, 0);
    assert_eq!(
        active(&ch, project, &values).await?,
        held(&[("198.51.100.7", 20), ("198.51.100.8", 80)])
    );
    edit(&service, feed, json!({ "minimumConfidence": 50 })).await?;
    assert_eq!(run(&polls).await?, 1);
    assert_eq!(
        active(&ch, project, &values).await?,
        held(&[("198.51.100.8", 80)])
    );
    Ok(())
}

#[tokio::test]
async fn an_update_the_feeds_rules_leave_out_withdraws_what_is_stored() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["ThreatIntelIndicatorItemV1"]).await?);
    let service = service(&pool)?;
    let project = seed_project(&pool).await?;
    let feed = create_feed(&service, project, taxii(50)).await?;
    let a = "[ipv4-addr:value = '198.51.100.7' OR domain-name:value = 'a.example']";
    let b = "[ipv4-addr:value = '198.51.100.8']";
    let c = "[ipv4-addr:value = '198.51.100.9']";
    let on = |day: u32| format!("2026-11-{day:02}T00:00:00.000Z");
    let pages = [
        json!([
            indicator("indicator--a", a, json!({})),
            indicator("indicator--b", b, json!({})),
            indicator("indicator--c", c, json!({})),
        ]),
        // One comes to be below the minimum, one has a pattern that is not read, and of two
        // versions of the third the newer one is below the minimum.
        json!([
            indicator(
                "indicator--a",
                a,
                json!({ "modified": on(2), "confidence": 10 })
            ),
            indicator(
                "indicator--b",
                "[ipv4-addr:value = '198.51.100.8' AND domain-name:value = 'b.example']",
                json!({ "modified": on(2) })
            ),
            indicator(
                "indicator--c",
                c,
                json!({ "modified": on(3), "confidence": 30 })
            ),
            indicator(
                "indicator--c",
                c,
                json!({ "modified": on(2), "confidence": 90 })
            ),
        ]),
        // An older version of the first changes nothing; the others are kept again.
        json!([
            indicator("indicator--a", a, json!({})),
            indicator("indicator--b", b, json!({ "modified": on(4) })),
            indicator(
                "indicator--c",
                c,
                json!({ "modified": on(4), "confidence": 60 })
            ),
        ]),
    ]
    .map(|objects| json!({ "objects": objects }).to_string());
    let api = FakeApi::new(move |_, before| Ok(answer(200, &pages[before.min(2)], &[])));
    let polls = polls(&pool, &service, &ch, &api);
    let values = ["198.51.100.7", "a.example", "198.51.100.8", "198.51.100.9"];
    assert_eq!(run(&polls).await?, 0);
    assert_eq!(active(&ch, project, &values).await?.len(), 4);

    make_due(&pool, feed).await?;
    assert_eq!(run(&polls).await?, 0);
    assert_eq!(active(&ch, project, &values).await?, held(&[]));
    let said = summary(&pool, feed).await?;
    for part in [
        "skipped 1 unsupported patterns",
        "2 below minimum confidence, let go 3 stored values below minimum confidence",
        "retracted 1 value dropped by updated patterns",
    ] {
        assert!(said.contains(part), "{part}: {said}");
    }

    make_due(&pool, feed).await?;
    assert_eq!(run(&polls).await?, 0);
    assert_eq!(
        active(&ch, project, &values).await?,
        held(&[("198.51.100.8", 80), ("198.51.100.9", 60)])
    );
    Ok(())
}

#[tokio::test]
async fn an_indicator_google_secops_scores_below_the_minimum_is_let_go() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["ThreatIntelIndicatorItemV1"]).await?);
    let service = service(&pool)?;
    let project = seed_project(&pool).await?;
    let connection = create_connection(
        &service,
        project,
        "google-secops",
        json!({
            "region": "us",
            "instanceResourceName": "projects/acme/locations/us/instances/inst-1",
        }),
        json!({ "serviceAccountJson": google_service_account_json()? }),
    )
    .await?;
    let feed = create_feed(
        &service,
        project,
        json!({
            "name": "Google SecOps",
            "feedType": "google-secops",
            "securityEventConnectionId": connection.to_string(),
            "minimumConfidence": 70,
        }),
    )
    .await?;
    let api = FakeApi::new(|request, before| {
        if request.url == "https://oauth2.googleapis.com/token" {
            let token = json!({ "access_token": "token", "expires_in": 3600 });
            return Ok(answer(200, &token.to_string(), &[]));
        }
        let found = json!({
            "matches": [{
                "artifactIndicator": { "domain": "c2.example" },
                "confidenceScore": if before == 1 { 20 } else { 85 },
            }],
            "moreDataAvailable": false,
        });
        Ok(answer(200, &found.to_string(), &[]))
    });
    let polls = polls(&pool, &service, &ch, &api);
    let above = held(&[("c2.example", 85)]);
    assert_eq!(run(&polls).await?, 0);
    assert_eq!(active(&ch, project, &["c2.example"]).await?, above);

    // Google SecOps is less sure of it now, and then as sure as before.
    make_due(&pool, feed).await?;
    assert_eq!(run(&polls).await?, 0);
    assert_eq!(active(&ch, project, &["c2.example"]).await?, held(&[]));
    assert_eq!(
        summary(&pool, feed).await?,
        "Read 0 indicators Google SecOps found in your events (1 match), 1 below the minimum confidence, let go 1 stored indicator below the minimum confidence."
    );
    make_due(&pool, feed).await?;
    assert_eq!(run(&polls).await?, 0);
    assert_eq!(active(&ch, project, &["c2.example"]).await?, above);

    // The feed asks for more than that, and then for less again.
    for (minimum, matching) in [(90, held(&[])), (50, above)] {
        edit(&service, feed, json!({ "minimumConfidence": minimum })).await?;
        assert_eq!(run(&polls).await?, 0);
        assert_eq!(active(&ch, project, &["c2.example"]).await?, matching);
    }
    Ok(())
}

#[tokio::test]
async fn a_new_confidence_is_that_of_every_indicator_after_the_next_poll() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["ThreatIntelIndicatorItemV1"]).await?);
    let service = service(&pool)?;
    let project = seed_project(&pool).await?;
    let list = create_feed(
        &service,
        project,
        json!({
            "name": "Blocklist",
            "feedType": "list",
            "listUrl": "https://lists.example.com/ips.txt",
            "indicatorConfidence": 40,
        }),
    )
    .await?;
    let crowdsec = create_feed(
        &service,
        project,
        json!({
            "name": "CrowdSec",
            "feedType": "crowdsec",
            "apiRootUrl": "https://lapi.example.com:8080/v1/",
            "apiToken": "bouncer-key",
            "indicatorConfidence": 40,
        }),
    )
    .await?;
    // The list does not change. CrowdSec has every decision in force for a poll from the start,
    // and no new one for a poll that goes on.
    let api = FakeApi::new(|request, _| {
        if path_of(request) == "/ips.txt" {
            return Ok(answer(200, "198.51.100.7\n", &[]));
        }
        let mut decisions = json!({ "new": [], "deleted": [] });
        if query_of(request, "startup").as_deref() == Some("true") {
            decisions["new"] = json!([{
                "id": 101, "origin": "crowdsec", "scenario": "crowdsecurity/ssh-bf",
                "scope": "Ip", "type": "ban", "value": "203.0.113.9", "duration": "4h", "simulated": false,
            }]);
        }
        Ok(answer(200, &decisions.to_string(), &[]))
    });
    let polls = polls(&pool, &service, &ch, &api);
    let values = ["198.51.100.7", "203.0.113.9"];
    assert_eq!(run(&polls).await?, 0);
    assert_eq!(
        active(&ch, project, &values).await?,
        held(&[("198.51.100.7", 40), ("203.0.113.9", 40)])
    );
    for feed in [list, crowdsec] {
        edit(&service, feed, json!({ "indicatorConfidence": 90 })).await?;
    }
    assert_eq!(run(&polls).await?, 0);
    assert_eq!(
        active(&ch, project, &values).await?,
        held(&[("198.51.100.7", 90), ("203.0.113.9", 90)])
    );
    Ok(())
}

#[tokio::test]
async fn the_indicators_of_a_deleted_feed_mark_nothing_and_those_of_a_disabled_one_go_on(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["ThreatIntelIndicatorItemV1"]).await?);
    let service = service(&pool)?;
    let project = seed_project(&pool).await?;
    let mut feeds = Vec::new();
    for name in ["deleted", "gone", "disabled"] {
        let list = format!("https://lists.example.com/{name}.txt");
        let fields = json!({ "name": name, "feedType": "list", "listUrl": list });
        feeds.push(create_feed(&service, project, fields).await?);
    }
    let api = FakeApi::new(|request, _| {
        let value = match path_of(request).as_str() {
            "/deleted.txt" => "198.51.100.7",
            "/gone.txt" => "198.51.100.8",
            _ => "198.51.100.9",
        };
        Ok(answer(200, value, &[]))
    });
    let values = ["198.51.100.7", "198.51.100.8", "198.51.100.9"].map(str::to_string);
    let this_hour = polls(&pool, &service, &ch, &api);
    assert_eq!(run(&this_hour).await?, 0);
    assert_eq!(
        feeds_matching(&ch, project, &values).await?,
        ["deleted", "disabled", "gone"]
    );

    let table =
        ou_db_pg::metadata::find_table("ThreatIntelFeed").ok_or("no ThreatIntelFeed table")?;
    service
        .delete_one_by_id(table, feeds[0], false, &InteractionProps::root())
        .await?;
    edit(&service, feeds[2], json!({ "isEnabled": false })).await?;
    // A deleted feed at the next pass.
    assert_eq!(run(&this_hour).await?, 0);
    assert_eq!(
        feeds_matching(&ch, project, &values).await?,
        ["disabled", "gone"]
    );
    // And once an hour, or with an empty cache, whatever feed is gone.
    sqlx::query(r#"DELETE FROM "ThreatIntelFeed" WHERE "_id" = $1"#)
        .bind(feeds[1])
        .execute(&pool)
        .await?;
    let next_hour = polls(&pool, &service, &ch, &api);
    assert_eq!(run(&next_hour).await?, 0);
    assert_eq!(feeds_matching(&ch, project, &values).await?, ["disabled"]);
    assert_eq!(api.requests().len(), 3);

    let mut events = values.map(|value| NormalizedEvent {
        observables: vec![value],
        ..NormalizedEvent::default()
    });
    enrich_normalized_events(&ch, project, &mut events).await;
    let marked = events
        .iter()
        .map(|event| event.attributes.get("threat.feed").and_then(Value::as_str))
        .collect::<Vec<Option<&str>>>();
    assert_eq!(marked, [None, None, Some("disabled")]);
    Ok(())
}

/// A TAXII server that is read while somebody raises the feed's minimum.
#[derive(Debug)]
struct RaisedMeanwhile {
    pool: PgPool,
    feed: Uuid,
}

#[async_trait]
impl ConnectorTransport for RaisedMeanwhile {
    async fn send(&self, _request: HttpRequest) -> Result<HttpResponse, TransportError> {
        sqlx::query(
            r#"UPDATE "ThreatIntelFeed" SET "minimumConfidence" = 50, "cursor" = NULL,
               "nextPageToken" = NULL, "lastPolledAt" = NULL WHERE "_id" = $1"#,
        )
        .bind(self.feed)
        .execute(&self.pool)
        .await
        .map_err(|error| TransportError::new(error.to_string()))?;
        let low = indicator(
            "indicator--low",
            "[ipv4-addr:value = '198.51.100.7']",
            json!({ "confidence": 20 }),
        );
        Ok(answer(200, &json!({ "objects": [low] }).to_string(), &[]))
    }
}

#[tokio::test]
async fn a_minimum_raised_while_the_feed_is_polled_holds_after_the_next_poll() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["ThreatIntelIndicatorItemV1"]).await?);
    let service = service(&pool)?;
    let project = seed_project(&pool).await?;
    let feed = create_feed(&service, project, taxii(0)).await?;
    let polls = polls(
        &pool,
        &service,
        &ch,
        &FakeApi::new(|_, _| Ok(answer(500, "", &[]))),
    )
    .with_transport(Arc::new(RaisedMeanwhile {
        pool: pool.clone(),
        feed,
    }));
    assert_eq!(run(&polls).await?, 0);
    assert_eq!(
        active(&ch, project, &["198.51.100.7"]).await?,
        held(&[("198.51.100.7", 20)])
    );
    let polled = feed_of(&pool, feed).await?;
    assert_eq!(polled.try_get::<Option<String>, _>("cursor")?, None);
    assert_eq!(
        polled.try_get::<Option<DateTime<Utc>>, _>("lastPolledAt")?,
        None
    );

    // Due again at once.
    assert_eq!(run(&polls).await?, 0);
    assert_eq!(active(&ch, project, &["198.51.100.7"]).await?, held(&[]));
    Ok(())
}
