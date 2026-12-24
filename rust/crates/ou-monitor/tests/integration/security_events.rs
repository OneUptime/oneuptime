//! A Security Events monitor, end to end: which events its window holds, what a watchlist it reads
//! holds, and that a check whose list is gone changes nothing.

use crate::anomalies::Project;
use chrono::Duration as ChronoDuration;
use ou_db_ch::format_clickhouse_datetime;
use ou_jobs::PgJobQueue;
use ou_monitor::criteria_types::monitor_type;
use serde_json::{json, Value};
use std::error::Error;
use uuid::Uuid;

type TestError = Box<dyn Error + Send + Sync>;
type TestResult = Result<(), TestError>;

/// Makes a watchlist: what it holds, and the values with the hours until they leave it.
async fn watchlist(
    project: &Project,
    (name, entity_type): (&str, &str),
    values: &[(&str, Option<i64>)],
) -> Result<Uuid, TestError> {
    let list = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityWatchlist" (
               "_id", "version", "projectId", "name", "entityType", "source"
           ) VALUES ($1, 1, $2, $3, $4, 'Manual')"#,
    )
    .bind(list)
    .bind(project.seeded.project_id)
    .bind(name)
    .bind(entity_type)
    .execute(&project.pool)
    .await?;
    for (value, hours) in values {
        sqlx::query(
            r#"INSERT INTO "SecurityWatchlistItem" (
                   "_id", "version", "projectId", "securityWatchlistId", "value", "expiresAt"
               ) VALUES ($1, 1, $2, $3, $4, $5)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project.seeded.project_id)
        .bind(list)
        .bind(value)
        .bind(hours.map(|hours| project.now + ChronoDuration::hours(hours)))
        .execute(&project.pool)
        .await?;
    }
    Ok(list)
}

/// Makes `list` follow a threat intel feed that lists one address and has withdrawn another.
async fn follow_a_feed(project: &Project, list: Uuid) -> TestResult {
    let feed = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ThreatIntelFeed" (
               "_id", "version", "projectId", "name", "feedType", "isEnabled",
               "minimumConfidence", "createdByActorType"
           ) VALUES ($1, 1, $2, 'Bad addresses', 'PlainList', true, 50, 'System')"#,
    )
    .bind(feed)
    .bind(project.seeded.project_id)
    .execute(&project.pool)
    .await?;
    sqlx::query(
        r#"UPDATE "SecurityWatchlist"
           SET "source" = 'Threat Intel Feed', "threatIntelFeedId" = $2 WHERE "_id" = $1"#,
    )
    .bind(list)
    .bind(feed)
    .execute(&project.pool)
    .await?;
    let to_the_nanosecond = "%Y-%m-%d %H:%M:%S%.9f";
    let two_days = ChronoDuration::days(2);
    let indicators = [("203.0.113.9", false), ("192.0.2.5", true)].map(|(address, is_revoked)| {
        let indicator = json!({
            "feedId": feed, "feedName": "Bad addresses", "stixId": format!("indicator--{address}"),
            "indicatorType": "ipv4-addr", "indicatorValue": address, "indicatorName": address,
            "confidence": 90, "revoked": is_revoked, "version": 1,
            "validUntil": (project.now + two_days).format(to_the_nanosecond).to_string(),
        });
        let mut row = project.row(feed, "validFrom", project.now - two_days, indicator);
        if let Some(row) = row.as_object_mut() {
            row.retain(|column, _| !column.starts_with("primaryEntity"));
        }
        row
    });
    project
        .insert("ThreatIntelIndicatorItemV1", &indicators)
        .await
}

/// An event of the window of a check that is due now.
fn event(project: &Project, source: Uuid, fields: Value) -> Value {
    let at = project.now - ChronoDuration::minutes(2);
    project.row(source, "time", at, fields)
}

fn above_none() -> Value {
    json!({ "checkOn": "Security Event Count", "filterType": "Greater Than", "value": 0 })
}

/// A connection imports what a product found every few minutes, and a new monitor looks at the last
/// minute: most events had happened before that by the time they arrived, and no check counted them
/// (#17729).
#[tokio::test]
async fn an_event_counts_from_when_it_arrived() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let arrived = project.now - ChronoDuration::seconds(30);
    for (happened_before, counts) in [
        (ChronoDuration::zero(), 1),
        (ChronoDuration::minutes(4), 1),
        (ChronoDuration::hours(23), 1),
        // History that somebody imports.
        (ChronoDuration::hours(25), 0),
        // A product whose clock runs ahead.
        (ChronoDuration::minutes(-50), 1),
    ] {
        let source = Uuid::new_v4();
        let fields = json!({
            "message": "a finding", "createdAt": format_clickhouse_datetime(arrived),
        });
        let event = project.row(source, "time", arrived - happened_before, fields);
        project.insert("SecurityEventItemV1", &[event]).await?;
        let config = json!({ "telemetryServiceIds": [source] });
        let config = ("securityEventsMonitor", config);
        let monitor = project
            .monitor(monitor_type::SECURITY_EVENTS, config, above_none())
            .await?;
        // One check counts it, and pages. Those before and after it do not.
        for (minutes, expected) in [(-1, 0), (0, counts), (1, 0)] {
            let at = project.now + ChronoDuration::minutes(minutes);
            let opened = project.incidents_opened(monitor, at).await?;
            assert_eq!(opened, expected, "{happened_before} {minutes}");
            let check = project.log_of_check(monitor, at).await?;
            assert_eq!(check["securityEventCount"], expected, "{happened_before}");
        }
    }
    Ok(())
}

/// **Send a test attack** pages nobody, whatever a monitor counts.
#[tokio::test]
async fn the_events_of_a_test_attack_count_for_no_monitor() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    for (product, expected) in [("OneUptime setup test", 0), ("SSH", 1)] {
        let source = Uuid::new_v4();
        let fields = json!({ "message": "a failed sign-in", "productName": product });
        let events = [event(&project, source, fields)];
        project.insert("SecurityEventItemV1", &events).await?;
        let config = json!({ "telemetryServiceIds": [source], "lastXSecondsOfEvents": 300 });
        let config = ("securityEventsMonitor", config);
        let opened = project
            .incidents_of(monitor_type::SECURITY_EVENTS, config, above_none())
            .await?;
        assert_eq!(opened, expected, "{product}");
    }
    Ok(())
}

/// While OneUptime is behind in storing what it received, the window of a check ends where the
/// stored telemetry ends. An event counts from when it was stored, so none is missing before the
/// check was due.
#[tokio::test]
async fn events_count_while_other_telemetry_waits_to_be_stored() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    PgJobQueue::new(project.pool.clone())
        .ensure_schema()
        .await?;
    sqlx::query(
        r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "created_at", "updated_at")
           VALUES ('Telemetry', '{}'::jsonb, 'queued', $1, $1)"#,
    )
    .bind(project.now - ChronoDuration::minutes(5))
    .execute(&project.pool)
    .await?;
    let source = Uuid::new_v4();
    let at = project.now - ChronoDuration::seconds(30);
    let event = project.row(source, "time", at, json!({ "message": "a finding" }));
    project.insert("SecurityEventItemV1", &[event]).await?;
    let config = json!({ "telemetryServiceIds": [source] });
    let config = ("securityEventsMonitor", config);
    let opened = project
        .incidents_of(monitor_type::SECURITY_EVENTS, config, above_none())
        .await?;
    assert_eq!(opened, 1);
    Ok(())
}

/// The lists of a monitor are those of the Events page: whatever the case of a value, with a
/// feed's addresses when it follows one, and without what has left it.
#[tokio::test]
async fn a_monitor_reads_a_watchlist_as_a_search_does() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let users = [("Jürgen", None), ("svc-*", None), ("former", Some(-1))];
    watchlist(&project, ("vip_users", "User"), &users).await?;
    let networks = [("198.51.100.0/24", None)];
    watchlist(&project, ("offices", "IP Address"), &networks).await?;
    watchlist(&project, ("machines", "Host"), &networks).await?;
    let bad = watchlist(&project, ("bad_addresses", "IP Address"), &[]).await?;
    follow_a_feed(&project, bad).await?;
    // (the field and its value, the list, an event that is on it, one that is not)
    let cases = [
        ("principalUser", json!("JÜRGEN"), "VIP_Users", (1, 0)),
        ("principalUser", json!("svc-backup"), "vip_users", (1, 0)),
        ("principalUser", json!("former"), "vip_users", (0, 1)),
        ("principalIp", json!("198.51.100.7"), "offices", (1, 0)),
        ("principalIp", json!("198.51.101.7"), "offices", (0, 1)),
        // A range is one in a list of addresses only.
        ("principalHost", json!("198.51.100.7"), "machines", (0, 1)),
        ("principalIp", json!("203.0.113.9"), "bad_addresses", (1, 0)),
        ("principalIp", json!("192.0.2.5"), "bad_addresses", (0, 1)),
        (
            "observables",
            json!(["host-1", "203.0.113.9"]),
            "bad_addresses",
            (1, 0),
        ),
    ];
    for (field, value, list, (on_it, not_on_it)) in cases {
        let source = Uuid::new_v4();
        let mut fields = json!({ "message": "signed in" });
        fields[field] = value.clone();
        let events = [event(&project, source, fields)];
        project.insert("SecurityEventItemV1", &events).await?;
        for (is_not_on_list, expected) in [(false, on_it), (true, not_on_it)] {
            let row = json!({ "field": field, "watchlist": list, "isNotOnList": is_not_on_list });
            let config = json!({
                "telemetryServiceIds": [source], "lastXSecondsOfEvents": 300,
                "watchlistFilters": [row],
            });
            let config = ("securityEventsMonitor", config);
            let opened = project
                .incidents_of(monitor_type::SECURITY_EVENTS, config, above_none())
                .await?;
            assert_eq!(opened, expected, "{field} {value}, {row}");
        }
    }
    Ok(())
}

/// A list that is gone was read as an empty one: "is not on the list" held for every event and
/// paged, and the incident of what is on it resolved itself.
#[tokio::test]
async fn a_check_whose_watchlist_is_gone_changes_nothing() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let list = watchlist(&project, ("admins", "User"), &[("ana", None)]).await?;
    let source = Uuid::new_v4();
    let events = ["ana", "bo"].map(|user| {
        let signed_in = json!({ "message": "signed in", "principalUser": user });
        event(&project, source, signed_in)
    });
    project.insert("SecurityEventItemV1", &events).await?;
    let monitor = |is_not_on_list: bool| {
        let row = json!({
            "field": "principalUser", "watchlist": "admins", "isNotOnList": is_not_on_list,
        });
        let config = json!({
            "telemetryServiceIds": [source], "lastXSecondsOfEvents": 300,
            "watchlistFilters": [row],
        });
        let config = ("securityEventsMonitor", config);
        project.monitor(monitor_type::SECURITY_EVENTS, config, above_none())
    };
    let of_admins = monitor(false).await?;
    let of_others = monitor(true).await?;
    let opened = project.judge(of_admins, project.now).await?;
    assert_eq!(opened.incidents_opened.len(), 1);

    sqlx::query(r#"UPDATE "SecurityWatchlist" SET "deletedAt" = NOW() WHERE "_id" = $1"#)
        .bind(list)
        .execute(&project.pool)
        .await?;
    let next = project.now + ChronoDuration::minutes(1);
    for monitor in [of_admins, of_others] {
        let unjudged = project.judge(monitor, next).await?;
        assert!(unjudged.incidents_opened.is_empty(), "{unjudged:?}");
        assert!(unjudged.incidents_resolved.is_empty(), "{unjudged:?}");
        let said = project.events_of_check(monitor, next).await?;
        let why = said.iter().find_map(|event| event["message"].as_str());
        assert!(
            why.is_some_and(|why| why.contains("no watchlist named admins")),
            "{said:?}"
        );
    }
    let open: i64 = sqlx::query_scalar(
        r#"SELECT count(*) FROM "Incident" incident
           JOIN "IncidentState" state ON state."_id" = incident."currentIncidentStateId"
           WHERE incident."projectId" = $1 AND NOT state."isResolvedState""#,
    )
    .bind(project.seeded.project_id)
    .fetch_one(&project.pool)
    .await?;
    assert_eq!(open, 1);
    Ok(())
}
