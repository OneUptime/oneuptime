//! OneUptime says new, more or slower when it knows how it was before, from enough requests
//! (#14352): not of what a service had from its first hour on, and not of a handful of requests.

use super::*;

/// What the project's insights say: their titles, and how bad they are.
async fn said(pool: &PgPool, project_id: Uuid) -> Result<Vec<(String, String)>, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "title", "severity" FROM "AIInsight" WHERE "projectId" = $1
            ORDER BY "title" COLLATE "C""#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
}

fn says(insights: &[(&str, &str)]) -> Vec<(String, String)> {
    let owned = |(title, severity): &(&str, &str)| (title.to_string(), severity.to_string());
    insights.iter().map(owned).collect()
}

#[tokio::test]
async fn what_a_service_raises_from_its_first_day_on_is_told_when_it_is_loud() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = seed_project(&pool, true, false).await?;
    let checkout = seed_service(&pool, project_id, "checkout").await?;
    let cart = seed_service(&pool, project_id, "cart").await?;
    let now = Utc::now();
    sqlx::query(r#"UPDATE "Service" SET "createdAt" = $2 WHERE "_id" = $1"#)
        .bind(cart)
        .bind(now - Duration::hours(30))
        .execute(&pool)
        .await?;
    for (entity_id, message, count, hours) in [
        (cart, "no such cart", 49, 29),
        (cart, "connection refused", 50, 29),
        // It came up in the cart's second day.
        (cart, "no such coupon", 3, 5),
        (checkout, "card declined", 3, 29),
    ] {
        seed_exception(
            &pool,
            ExceptionSeed {
                project_id,
                entity_id,
                message,
                fingerprint: message,
                count,
                first_seen_at: now - Duration::hours(hours),
                error_class: "unknown",
                merged_into: None,
            },
        )
        .await?;
    }

    let scanner = InsightScanner::new(pool.clone(), None, products(&pool, ""), None);
    scanner.scan_all_projects(&never_out_of_time).await;
    assert_eq!(
        said(&pool, project_id).await?,
        says(&[
            (
                "New exception: TypeError: card declined in checkout",
                "Medium"
            ),
            (
                "New exception: TypeError: connection refused in cart",
                "High"
            ),
            ("New exception: TypeError: no such coupon in cart", "Medium"),
        ])
    );
    Ok(())
}

/// A job fails every night, and another service failed for two minutes as it started.
#[tokio::test]
async fn an_exception_is_found_while_it_goes_on_and_again_every_night() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = seed_project(&pool, true, false).await?;
    let service_id = seed_service(&pool, project_id, "backup").await?;
    let now = Utc::now();
    let seed = |message, count, hours| ExceptionSeed {
        project_id,
        entity_id: service_id,
        message,
        fingerprint: message,
        count,
        first_seen_at: now - Duration::hours(hours),
        error_class: "unknown",
        merged_into: None,
    };
    let started = seed_exception(&pool, seed("connection refused", 40, 3)).await?;
    sqlx::query(
        r#"UPDATE "TelemetryException" SET "lastSeenAt" = "firstSeenAt" + INTERVAL '2 minutes'
            WHERE "_id" = $1"#,
    )
    .bind(started)
    .execute(&pool)
    .await?;
    let nightly = seed_exception(&pool, seed("disk is full", 3, 0)).await?;

    let scanner = InsightScanner::new(pool.clone(), None, products(&pool, ""), None);
    let scan = async || {
        let summary = scanner.scan_all_projects(&never_out_of_time).await;
        (summary.created, summary.refreshed)
    };
    // Its last failure is `hours` ago now, the one that started it a day before that.
    let last_failed = async |hours: i32, count: i32| {
        sqlx::query(
            r#"UPDATE "TelemetryException" SET "occuranceCount" = $3,
                      "lastSeenAt" = NOW() - make_interval(hours => $2),
                      "firstSeenAt" = NOW() - make_interval(hours => $2 + 24 * ($3 / 3 - 1))
                WHERE "_id" = $1"#,
        )
        .bind(nightly)
        .bind(hours)
        .bind(count)
        .execute(&pool)
        .await
    };
    assert_eq!(scan().await, (1, 0));
    let title = "New exception: TypeError: disk is full in backup";
    assert_eq!(said(&pool, project_id).await?, says(&[(title, "Medium")]));
    // It is quiet by day, and fails again the next night.
    last_failed(12, 3).await?;
    assert_eq!(scan().await, (0, 0));
    last_failed(0, 6).await?;
    assert_eq!(scan().await, (0, 1));
    // It is new no more in the third night, and found all the same.
    last_failed(12, 6).await?;
    assert_eq!(scan().await, (0, 0));
    last_failed(0, 9).await?;
    assert_eq!(scan().await, (0, 1));
    assert_eq!(said(&pool, project_id).await?, says(&[(title, "Medium")]));
    Ok(())
}

/// The logs of `entity_id` came for `hours` hours before the last one, with `usual` errors in
/// each, and `last_hour` in the last.
fn logs_with_errors(
    project_id: Uuid,
    entity_id: Uuid,
    hours: i64,
    usual: i64,
    last_hour: i64,
) -> Vec<Value> {
    let now = Utc::now();
    let row = |severity: &str, ago: Duration| {
        let body = "the payment failed";
        log_row(
            project_id,
            entity_id,
            severity,
            body,
            "",
            json!({}),
            now - ago,
        )
    };
    let within = |count: i64| (0..count).map(move |index| Duration::seconds(index * 3500 / count));
    let mut rows = vec![row(
        "Information",
        Duration::hours(hours + 1) + Duration::minutes(1),
    )];
    rows.extend(within(last_hour).map(|ago| row("Error", ago + Duration::seconds(5))));
    for hour in 1..=hours {
        rows.extend(within(usual).map(|ago| row("Error", ago + Duration::hours(hour))));
    }
    rows
}

/// Every service is judged by its own lines, over the hours its logs were seen for.
#[tokio::test]
async fn more_errors_than_usual_are_told_of_a_service_whose_usual_is_known() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, clickhouse) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let project_id = seed_project(&pool, true, false).await?;
    // OneUptime has known each of the services for a month, and its logs for these hours before
    // the last one: with so many errors in each, and so many in the last.
    let mut logs = logs_with_errors(project_id, project_id, 10, 10, 150);
    for (name, hours, usual, last_hour) in [
        ("steady-from-the-first-hour", 8, 120, 120),
        ("connected-just-now", 0, 0, 300),
        ("known-for-five-hours", 5, 10, 200),
        ("risen", 8, 20, 200),
        ("loud-as-ever", 24, 200, 210),
        ("quiet-until-now", 40, 0, 100),
    ] {
        let service_id = seed_service(&pool, project_id, name).await?;
        logs.extend(logs_with_errors(
            project_id, service_id, hours, usual, last_hour,
        ));
    }
    clickhouse
        .insert_json_each_row_bytes("LogItemV3", ndjson(&logs).as_bytes())
        .await?;

    let scanner = InsightScanner::new(
        pool.clone(),
        Some(clickhouse.clone()),
        products(&pool, ""),
        None,
    );
    scanner.scan_all_projects(&never_out_of_time).await;
    assert_eq!(
        said(&pool, project_id).await?,
        says(&[
            ("Error-log spike: 10.0x normal volume in risen", "High"),
            (
                "Error-log spike: 100.0x normal volume in quiet-until-now",
                "High"
            ),
            (
                "Error-log spike: 15.0x normal volume in logs that name no service",
                "High"
            ),
        ])
    );
    for row in insights(&pool, project_id).await? {
        let detail: String = row.try_get("detailMarkdown")?;
        let baseline = match row.try_get::<Option<String>, _>("serviceName")?.as_deref() {
            Some("risen") => "20.00/hour over the prior 8h (160 total)",
            Some(_) => "0.00/hour over the prior 24h (0 total)",
            None => {
                let of_the_project = (Some("Project".to_string()), Some(project_id), None);
                assert_eq!(about_of(&row)?, of_the_project);
                "10.00/hour over the prior 10h (100 total)"
            }
        };
        assert!(detail.contains(baseline), "{detail}");
    }
    Ok(())
}

/// Requests of a service, `every` so many seconds from `first` on, each its trace's one span.
fn requests(
    project_id: Uuid,
    service_id: Uuid,
    name: &str,
    first: DateTime<Utc>,
    every: i64,
    durations_ms: impl IntoIterator<Item = i64>,
) -> Vec<Value> {
    (0..)
        .zip(durations_ms)
        .map(|(index, duration_ms)| {
            span_row(SpanSeed {
                project_id,
                service_id,
                trace_id: &Uuid::new_v4().simple().to_string(),
                span_id: "request".to_string(),
                parent_span_id: None,
                name,
                kind: "SPAN_KIND_SERVER",
                start: first + Duration::seconds(index * every),
                duration_ms,
                status_code: 1,
                status_message: "",
                events: json!([]),
                attributes: json!({}),
            })
        })
        .collect()
}

/// Each service answered 200 requests in 100 ms the day before. In the last hour some took three
/// seconds.
#[tokio::test]
async fn slower_is_told_of_ten_slow_requests_among_a_hundred() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, clickhouse) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let project_id = seed_project(&pool, true, false).await?;
    let now = Utc::now();
    let mut spans = Vec::new();
    for (name, quick, slow) in [
        ("three-slow", 147, 3),
        ("nine-slow", 141, 9),
        ("ten-slow", 140, 10),
        ("few-requests", 0, 99),
        ("all-slow", 0, 120),
    ] {
        let service_id = seed_service(&pool, project_id, name).await?;
        let of_service = |name, hours, minutes, every, durations: Vec<i64>| {
            let first = now - Duration::hours(hours) - Duration::minutes(minutes);
            requests(project_id, service_id, name, first, every, durations)
        };
        spans.extend(of_service("GET /cart", 23, 0, 300, vec![100; 200]));
        spans.extend(of_service("GET /cart", 0, 55, 20, vec![100; quick]));
        spans.extend(of_service("GET /orders", 0, 50, 20, vec![3000; slow]));
    }
    clickhouse
        .insert_json_each_row_bytes("SpanItemV3", ndjson(&spans).as_bytes())
        .await?;

    let scanner = InsightScanner::new(
        pool.clone(),
        Some(clickhouse.clone()),
        products(&pool, ""),
        None,
    );
    scanner.scan_all_projects(&never_out_of_time).await;
    assert_eq!(
        said(&pool, project_id).await?,
        says(&[
            // Ten calls are too few to name what is slow, and the quick one is not to blame.
            ("Latency regression: p99 30.0x in ten-slow", "High"),
            (
                "Latency regression: p99 30.0x on GET /orders in all-slow",
                "High"
            ),
        ])
    );
    Ok(())
}
