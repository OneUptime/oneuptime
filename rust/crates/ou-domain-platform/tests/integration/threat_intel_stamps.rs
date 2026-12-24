//! Threat intel's stamps at ingest on the test ClickHouse, as Node's `ThreatIntelEnricher` stamps
//! a batch: each event an active indicator of the project names - its own value, written as
//! indicators are kept, or an address inside a range - carries the `threat.*` attributes of the
//! best of them (the most confident, the narrower of two as confident) and how many of its
//! observables matched; a withdrawn or expired indicator and another project's never stamp; a
//! project known to hold none is not read again until a poll says it wrote some.

use chrono::{Duration, Utc};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::ClickHouseClient;
use ou_domain_platform::threat_intel::enricher::{
    enrich_normalized_events, invalidate_project_cache,
};
use ou_domain_platform::threat_intel::indicator_rows::{
    indicator_row, insert_indicator_rows, IndicatorRow,
};
use ou_security::normalized_event::NormalizedEvent;
use serde_json::{Map, Value};
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// `(type, value, confidence, revoked, valid for)` of a feed's indicators.
async fn seed(
    ch: &ClickHouseClient,
    project_id: Uuid,
    feed_id: Uuid,
    indicators: &[(&str, &str, i64, bool, Duration)],
) -> TestResult {
    let written_at = Utc::now() - Duration::hours(1);
    let rows: Vec<Value> = indicators
        .iter()
        .enumerate()
        .map(
            |(index, (indicator_type, value, confidence, revoked, valid_for))| {
                indicator_row(&IndicatorRow {
                    project_id,
                    feed_id,
                    feed_name: "Known bad",
                    stix_id: &format!("indicator--{index}"),
                    indicator_type,
                    indicator_value: value,
                    indicator_name: "",
                    confidence: *confidence,
                    labels: &[],
                    valid_from: written_at,
                    valid_until: written_at + *valid_for,
                    revoked: *revoked,
                    version: u64::try_from(written_at.timestamp_millis()).unwrap_or_default(),
                    retention_date: written_at + Duration::days(3),
                    now: written_at,
                })
            },
        )
        .collect();
    insert_indicator_rows(ch, &rows).await?;
    Ok(())
}

fn event(observables: &[&str]) -> NormalizedEvent {
    NormalizedEvent {
        observables: observables.iter().map(|value| value.to_string()).collect(),
        ..NormalizedEvent::default()
    }
}

fn stamp(event: &NormalizedEvent) -> Option<Map<String, Value>> {
    let stamped: Map<String, Value> = event
        .attributes
        .iter()
        .filter(|(key, _)| key.starts_with("threat."))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    (!stamped.is_empty()).then_some(stamped)
}

fn text<'a>(stamp: &'a Option<Map<String, Value>>, key: &str) -> Option<&'a str> {
    stamp.as_ref()?.get(key)?.as_str()
}

#[tokio::test]
async fn each_event_an_indicator_names_is_stamped_with_the_best_of_them() -> TestResult {
    let Some((_ch_db, ch)) = fresh_clickhouse_tables(&["ThreatIntelIndicatorItemV1"]).await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    let feed_id = Uuid::new_v4();
    seed(
        &ch,
        project_id,
        feed_id,
        &[
            ("ipv4-addr", "203.0.113.7", 60, false, Duration::days(2)),
            ("ipv4-addr", "203.0.113.0/24", 60, false, Duration::days(2)),
            ("ipv4-addr", "198.51.100.0/24", 85, false, Duration::days(2)),
            ("domain-name", "evil.example", 95, false, Duration::days(2)),
            ("ipv4-addr", "192.0.2.1", 90, true, Duration::days(2)),
            ("ipv4-addr", "192.0.2.2", 90, false, Duration::minutes(30)),
        ],
    )
    .await?;
    // Another project's indicator never stamps this one's events.
    seed(
        &ch,
        Uuid::new_v4(),
        Uuid::new_v4(),
        &[("ipv4-addr", "192.0.2.9", 99, false, Duration::days(2))],
    )
    .await?;

    let mut events = vec![
        // As confident as the range around it: the address itself is narrower.
        event(&["203.0.113.7", "alice"]),
        // The domain in capitals, and an address inside the more confident range.
        event(&["EVIL.Example", "::ffff:198.51.100.23", "bob"]),
        event(&["192.0.2.1"]),
        event(&["192.0.2.2"]),
        event(&["192.0.2.9"]),
        event(&["carol", "   "]),
    ];
    let result = enrich_normalized_events(&ch, project_id, &mut events).await;
    assert_eq!(result.events_matched, 2);
    assert_eq!(result.values_looked_up, 9);

    let first = stamp(&events[0]);
    assert_eq!(text(&first, "threat.matched"), Some("true"));
    assert_eq!(text(&first, "threat.indicator_value"), Some("203.0.113.7"));
    assert_eq!(text(&first, "threat.indicator_type"), Some("ipv4-addr"));
    assert_eq!(text(&first, "threat.feed"), Some("Known bad"));
    assert_eq!(
        text(&first, "threat.feed_id"),
        Some(feed_id.to_string().as_str())
    );
    assert_eq!(text(&first, "threat.confidence"), Some("60"));
    assert_eq!(text(&first, "threat.match_count"), Some("1"));
    assert!(text(&first, "threat.indicator_id").is_some_and(|id| id.starts_with("indicator--")));

    let second = stamp(&events[1]);
    assert_eq!(
        text(&second, "threat.indicator_value"),
        Some("evil.example")
    );
    assert_eq!(text(&second, "threat.confidence"), Some("95"));
    assert_eq!(text(&second, "threat.match_count"), Some("2"));

    for unstamped in &events[2..] {
        assert_eq!(stamp(unstamped), None);
    }
    Ok(())
}

#[tokio::test]
async fn a_project_known_to_hold_none_is_read_again_once_a_poll_writes_some() -> TestResult {
    let Some((_ch_db, ch)) = fresh_clickhouse_tables(&["ThreatIntelIndicatorItemV1"]).await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    let mut events = vec![event(&["203.0.113.50"])];
    assert_eq!(
        enrich_normalized_events(&ch, project_id, &mut events)
            .await
            .events_matched,
        0
    );
    seed(
        &ch,
        project_id,
        Uuid::new_v4(),
        &[("ipv4-addr", "203.0.113.50", 70, false, Duration::days(2))],
    )
    .await?;
    // Kept for a minute: the batch right after is not looked up.
    let result = enrich_normalized_events(&ch, project_id, &mut events).await;
    assert_eq!((result.events_matched, result.values_looked_up), (0, 0));
    // A poll that wrote indicators forgets it: the next batch is stamped.
    invalidate_project_cache(project_id);
    let result = enrich_normalized_events(&ch, project_id, &mut events).await;
    assert_eq!(result.events_matched, 1);
    assert_eq!(
        stamp(&events[0])
            .as_ref()
            .and_then(|stamped| stamped.get("threat.indicator_value"))
            .and_then(Value::as_str),
        Some("203.0.113.50")
    );
    Ok(())
}

#[tokio::test]
async fn a_range_of_a_new_length_stamps_the_next_batch_and_the_lengths_are_not_read_for_every_batch(
) -> TestResult {
    let Some((_ch_db, ch)) = fresh_clickhouse_tables(&["ThreatIntelIndicatorItemV1"]).await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    let feed_id = Uuid::new_v4();
    let range = |value: &'static str| [("ipv4-addr", value, 75, false, Duration::days(2))];
    seed(&ch, project_id, feed_id, &range("198.51.100.0/24")).await?;
    let batch = || async {
        let mut events = vec![event(&["198.51.100.7"]), event(&["203.0.113.9"])];
        enrich_normalized_events(&ch, project_id, &mut events).await;
        let indicators = events.iter().map(|event| {
            let stamped = stamp(event);
            text(&stamped, "threat.indicator_value").map(str::to_string)
        });
        indicators.collect::<Vec<Option<String>>>()
    };
    let wide = Some("198.51.100.0/24".to_string());
    assert_eq!(batch().await, [wide.clone(), None]);
    assert_eq!(batch().await, [wide.clone(), None]);
    seed(&ch, project_id, feed_id, &range("203.0.113.0/28")).await?;
    assert_eq!(batch().await, [wide, Some("203.0.113.0/28".to_string())]);

    // Once before the range was stored, and once since.
    ch.execute("SYSTEM FLUSH LOGS query_log").await?;
    let reads = ch
        .execute(&format!(
            "SELECT count() FROM system.query_log WHERE event_date >= yesterday() \
             AND current_database = '{}' AND type = 'QueryFinish' AND is_initial_query \
             AND startsWith(query, 'SELECT DISTINCT')",
            ch.database()
        ))
        .await?;
    assert_eq!(reads.trim(), "2");
    Ok(())
}
