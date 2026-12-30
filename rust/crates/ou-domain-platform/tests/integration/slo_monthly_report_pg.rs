//! An SLO's Monthly Report over PostgreSQL and ClickHouse: the months of a request or Metric SLO
//! hold what was counted for what it measures now and nothing counted for what it measured
//! before, and an SLO with nothing to report on says why.

use crate::common::{router, send, send_json, user_headers, HttpResponse, TestResult};
use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::{DateTime, Utc};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::slo_evaluator::event_accumulation_fingerprint;
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryOAuthProvider, PlatformConfig, PlatformDomainState,
    PlatformStore,
};
use ou_domain_platform::testing::ensure_project;
use ou_model_hooks::service_hours::testing::{stored, OFFICE};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// The middle of March 2046, when every report here is asked for: ClickHouse drops the counts
/// that are older than 400 days, by its own clock.
const NOW: &str = "2046-03-15T12:00:00Z";

/// Leaves an SLO as it was made.
const KEEP: &str = r#"UPDATE "ServiceLevelObjective" SET "version" = 1 WHERE "_id" = $1"#;
/// Gives an SLO its first monitor, which nothing has checked yet.
const FIRST_MONITOR: &str = r#"
    WITH slo AS (
        UPDATE "ServiceLevelObjective" SET "sloStatus" = 'Waiting' WHERE "_id" = $1
        RETURNING "_id", "projectId"
    ), status AS (
        INSERT INTO "MonitorStatus" (
            "version", "projectId", "name", "slug", "color", "isOperationalState", "priority"
        )
        SELECT 1, "projectId", 'Operational', 'operational', '#22c55e', true, 1 FROM slo
        RETURNING "_id", "projectId"
    ), monitor AS (
        INSERT INTO "Monitor" (
            "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId"
        )
        SELECT 1, "projectId", 'Checkout page', 'checkout-page', 'Website', "_id" FROM status
        RETURNING "_id"
    )
    INSERT INTO "ServiceLevelObjectiveMonitor" ("serviceLevelObjectiveId", "monitorId")
    SELECT slo."_id", monitor."_id" FROM slo, monitor"#;
/// A target OneUptime has not taken since it checks them.
const TARGET_100: &str =
    r#"UPDATE "ServiceLevelObjective" SET "targetPercentage" = 100 WHERE "_id" = $1"#;

fn at(text: &str) -> TestResult<DateTime<Utc>> {
    Ok(text.parse()?)
}

/// A server, and a project of its own.
struct Desk {
    pool: PgPool,
    router: Router,
    project: Uuid,
}

impl Desk {
    async fn open(pool: PgPool, clickhouse: ClickHouseClient) -> TestResult<Self> {
        let project = Uuid::new_v4();
        ensure_project(&pool, project).await?;
        let config = PlatformConfig::default();
        config.set_now(Some(at(NOW)?));
        let store = PgPlatformStore::new(pool.clone(), &config).with_clickhouse(clickhouse);
        let state = PlatformDomainState::with_components(
            config,
            Arc::new(store) as Arc<dyn PlatformStore>,
            Arc::new(InMemoryDataSourceExecutor::default()),
            Arc::new(InMemoryOAuthProvider),
        );
        Ok(Self {
            pool,
            router: router(Arc::new(state)),
            project,
        })
    }

    async fn run(&self, sql: &'static str, id: Uuid) -> TestResult {
        sqlx::query(sql).bind(id).execute(&self.pool).await?;
        Ok(())
    }

    async fn slo(&self, sli_type: &str) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "ServiceLevelObjective" (
                   "_id", "version", "projectId", "name", "slug", "sliType", "targetPercentage"
               ) VALUES ($1, 1, $2, 'Checkout', $3, $4, 99)"#,
        )
        .bind(id)
        .bind(self.project)
        .bind(format!("slo-{}", id.simple()))
        .bind(sli_type)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// Has `slo` measure one more service.
    async fn add_service(&self, slo: Uuid) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"WITH service AS (
                   INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
                   VALUES ($1, 1, $2, $3, $3) RETURNING "_id"
               )
               INSERT INTO "ServiceLevelObjectiveService" ("serviceLevelObjectiveId", "serviceId")
               SELECT $4, "_id" FROM service"#,
        )
        .bind(id)
        .bind(self.project)
        .bind(format!("svc-{}", id.simple()))
        .bind(slo)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// Keeps that `slo`'s requests were counted from `first` to `until`, for `counted_for`.
    async fn counted(
        &self,
        slo: Uuid,
        (first, until): (&str, &str),
        counted_for: &str,
    ) -> TestResult {
        sqlx::query(
            r#"UPDATE "ServiceLevelObjective"
               SET "firstAccumulatedBucketStartAt" = $2, "lastAccumulatedBucketEndAt" = $3,
                   "eventAccumulationFingerprint" = $4
               WHERE "_id" = $1"#,
        )
        .bind(slo)
        .bind(at(first)?)
        .bind(at(until)?)
        .bind(counted_for)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn ask(&self, slo: Uuid, question: &str) -> TestResult<HttpResponse> {
        let project = self.project.to_string();
        let path = format!("/api/service-level-objective/{slo}/{question}");
        let ada = user_headers("ada", &project);
        send(&self.router, Method::GET, &path, &ada, None).await
    }

    /// The last three months of `slo`: January, February and March 2046.
    async fn report(&self, slo: Uuid) -> TestResult<Value> {
        let answer = self.ask(slo, "monthly-report?months=3").await?;
        assert_eq!(answer.status, StatusCode::OK, "{:?}", answer.text());
        answer.json()
    }
}

/// A client of a ClickHouse that does not answer.
fn away() -> TestResult<ClickHouseClient> {
    Ok(ClickHouseClient::new(ClickHouseConfig::new(
        "http://127.0.0.1:1",
    ))?)
}

/// What a report says of each of its months, and of them all: counted, bad, and the verdict.
fn figures(report: &Value) -> Vec<Value> {
    let months = report["months"].as_array().cloned().unwrap_or_default();
    months
        .iter()
        .chain([&report["total"]])
        .map(|month| json!([month["total"], month["bad"], month["verdict"]]))
        .collect()
}

fn nothing_counted() -> Vec<Value> {
    vec![json!([0.0, 0.0, "NoData"]); 4]
}

/// A step's start, its good and its total count (one of them may be missing), and the version of
/// both.
type Step<'a> = (&'a str, Option<u32>, Option<u32>, u32);

/// Keeps the counts of an SLO's `steps`, as its evaluation does.
async fn keep_counts(
    clickhouse: &ClickHouseClient,
    (project, slo): (Uuid, Uuid),
    steps: &[Step<'_>],
) -> TestResult {
    for &(start, good, total, version) in steps {
        for (series, count) in [("good.count", good), ("total.count", total)] {
            let Some(count) = count else { continue };
            clickhouse
                .execute(&format!(
                    "INSERT INTO SloHistoryLocal \
                     (projectId, sloId, metricName, bucketStart, value, version, _id, createdAt) \
                     VALUES ('{project}', '{slo}', '{series}', '{start}', {count}, {version}, \
                     '{}', now())",
                    Uuid::new_v4()
                ))
                .await?;
        }
    }
    Ok(())
}

/// The SLO was changed in February. The steps counted before, for what it measured then, are
/// still kept, and so are steps the evaluation has not finished: neither is in the report.
#[tokio::test]
async fn a_report_holds_only_what_was_counted_for_what_the_slo_measures_now() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&["SloHistory"]).await?);
    let desk = Desk::open(pool, clickhouse.clone()).await?;
    let slo = desk.slo("Request Success").await?;
    let service = desk.add_service(slo).await?.to_string();
    let counted_for =
        event_accumulation_fingerprint("Request Success", &[service], None, None, None);
    let since_the_change = ("2046-02-10T00:00:00Z", "2046-03-15T11:50:00Z");
    desk.counted(slo, since_the_change, &counted_for).await?;

    let project = desk.project;
    let steps = [
        // Counted for what the SLO measured before, February's in the month of the change.
        ("2046-01-20 10:00:00", Some(10), Some(100), 1),
        ("2046-02-05 10:00:00", Some(50), Some(100), 1),
        // Counted for what it measures now, one of them counted twice.
        ("2046-02-20 10:00:00", Some(90), Some(100), 1),
        ("2046-03-01 00:00:00", Some(0), Some(100), 1),
        ("2046-03-01 00:00:00", Some(199), Some(200), 2),
        // Written by half, and not counted to its end.
        ("2046-02-21 10:00:00", None, Some(1_000), 1),
        ("2046-03-15 11:50:00", Some(0), Some(70), 1),
    ];
    keep_counts(&clickhouse, (project, slo), &steps).await?;

    let report = desk.report(slo).await?;
    assert_eq!(
        figures(&report),
        [
            json!([0.0, 0.0, "NoData"]),
            json!([100.0, 10.0, "Missed"]),
            json!([200.0, 1.0, "OnTrack"]),
            json!([300.0, 11.0, "BelowTarget"]),
        ],
        "{report}"
    );
    assert!(report["months"][0].get("sliPercentage").is_none());
    assert_eq!(report["months"][1]["sliPercentage"], 90.0);
    assert!(report.get("unavailableReason").is_none());

    // Changed again, it has no months until its requests are counted again.
    desk.add_service(slo).await?;
    assert_eq!(figures(&desk.report(slo).await?), nothing_counted());
    Ok(())
}

/// A request while the office is closed counts for nothing (#1599). It is counted all the same, so
/// that the hours may change without counting anything again.
#[tokio::test]
async fn a_report_over_service_hours_holds_the_requests_made_in_them() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&["SloHistory"]).await?);
    let desk = Desk::open(pool, clickhouse.clone()).await?;
    let slo = desk.slo("Request Success").await?;
    let service = desk.add_service(slo).await?.to_string();
    let counted_for =
        event_accumulation_fingerprint("Request Success", &[service], None, None, None);
    let this_year = ("2046-01-01T00:00:00Z", "2046-03-15T12:00:00Z");
    desk.counted(slo, this_year, &counted_for).await?;
    let steps = [
        // A Tuesday at night and at ten, and a Saturday.
        ("2046-02-20 03:00:00", Some(0), Some(1_000), 1),
        ("2046-02-20 10:00:00", Some(90), Some(100), 1),
        ("2046-02-24 10:00:00", Some(0), Some(1_000), 1),
        // A Thursday: the last step before nine and the first after it, and those around five.
        ("2046-03-01 08:55:00", Some(0), Some(500), 1),
        ("2046-03-01 09:00:00", Some(199), Some(200), 1),
        ("2046-03-01 16:55:00", Some(100), Some(100), 1),
        ("2046-03-01 17:00:00", Some(0), Some(500), 1),
    ];
    keep_counts(&clickhouse, (desk.project, slo), &steps).await?;

    let around_the_clock = figures(&desk.report(slo).await?);
    assert_eq!(
        around_the_clock[..3],
        [
            json!([0.0, 0.0, "NoData"]),
            json!([2_100.0, 2_010.0, "Missed"]),
            json!([1_300.0, 1_001.0, "BelowTarget"]),
        ]
    );
    let hours = stored("UTC", &OFFICE)?;
    let measure_in = r#"UPDATE "ServiceLevelObjective"
                        SET "serviceHours" = $2, "serviceHoursTimezone" = 'UTC' WHERE "_id" = $1"#;
    let measured = sqlx::query(measure_in).bind(slo).bind(&hours);
    measured.execute(&desk.pool).await?;
    let report = desk.report(slo).await?;
    assert_eq!(
        figures(&report),
        [
            json!([0.0, 0.0, "NoData"]),
            json!([100.0, 10.0, "Missed"]),
            json!([300.0, 1.0, "OnTrack"]),
            json!([400.0, 11.0, "BelowTarget"]),
        ],
        "{report}"
    );
    assert_eq!(report["serviceHours"], hours);
    Ok(())
}

/// Until the evaluation after a change has started to count again, the kept counts are of the
/// old services, request filter, latency threshold or metric. No month has them.
#[tokio::test]
async fn no_month_shows_the_counts_of_what_the_slo_measured_before() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    // A report that read the counts would be refused: ClickHouse is away.
    let desk = Desk::open(pool, away()?).await?;
    let metric = json!({
        "metricName": "http.server.requests",
        "kind": "Counter",
        "goodFilter": "@http.response.status_code:<500",
    });
    let changes = [
        (
            "Request Success",
            r#"UPDATE "ServiceLevelObjective" SET "requestFilter" = 'name:checkout' WHERE "_id" = $1"#,
        ),
        (
            "Request Latency",
            r#"UPDATE "ServiceLevelObjective" SET "latencyThresholdInMilliseconds" = 500 WHERE "_id" = $1"#,
        ),
        (
            "Metric",
            r#"UPDATE "ServiceLevelObjective"
               SET "metricQueryConfig" = "metricQueryConfig" || '{"filter": "@http.route:/pay"}'
               WHERE "_id" = $1"#,
        ),
        (
            "Request Success",
            r#"UPDATE "ServiceLevelObjective" SET "sliType" = 'Request Latency' WHERE "_id" = $1"#,
        ),
    ];
    for (sli_type, change) in changes {
        let slo = desk.slo(sli_type).await?;
        let service = desk.add_service(slo).await?.to_string();
        sqlx::query(
            r#"UPDATE "ServiceLevelObjective"
               SET "latencyThresholdInMilliseconds" = 300, "metricQueryConfig" = $2
               WHERE "_id" = $1"#,
        )
        .bind(slo)
        .bind(&metric)
        .execute(&desk.pool)
        .await?;
        let counted_for =
            event_accumulation_fingerprint(sli_type, &[service], Some(300.0), None, Some(&metric));
        let this_year = ("2046-01-01T00:00:00Z", "2046-03-15T11:50:00Z");
        desk.counted(slo, this_year, &counted_for).await?;
        // Unchanged, its counts are asked for.
        let refused = desk.ask(slo, "monthly-report?months=3").await?;
        assert_eq!(refused.status, StatusCode::SERVICE_UNAVAILABLE, "{change}");

        desk.run(change, slo).await?;
        assert_eq!(
            figures(&desk.report(slo).await?),
            nothing_counted(),
            "{change}"
        );
    }
    Ok(())
}

/// Counts that cannot be read are no "No data"; and what needs no counts does without them: the
/// report of an SLO that was never counted, and which recommended rules an SLO is missing.
#[tokio::test]
async fn a_report_whose_counts_cannot_be_read_is_refused() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let desk = Desk::open(pool, away()?).await?;
    let slo = desk.slo("Request Success").await?;
    let service = desk.add_service(slo).await?.to_string();
    assert_eq!(figures(&desk.report(slo).await?), nothing_counted());

    let counted_for =
        event_accumulation_fingerprint("Request Success", &[service], None, None, None);
    let march = ("2046-03-01T00:00:00Z", "2046-03-15T11:50:00Z");
    desk.counted(slo, march, &counted_for).await?;
    let refused = desk.ask(slo, "monthly-report?months=3").await?;
    assert_eq!(refused.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        refused.json()?["message"],
        "OneUptime could not reach its analytics database. Please try again in a moment."
    );
    // The year before it was counted has no counts to read.
    let last_year = desk.ask(slo, "monthly-report?year=2045").await?;
    assert_eq!(last_year.status, StatusCode::OK);

    let project = desk.project.to_string();
    let missing_rules = send_json(
        &desk.router,
        Method::POST,
        "/api/service-level-objective-burn-rate-rule/recommended-rules",
        &user_headers("ada", &project),
        &json!({ "serviceLevelObjectiveId": slo }),
    )
    .await?;
    assert_eq!(missing_rules.status, StatusCode::OK);
    let rules = missing_rules.json()?["rules"].as_array().map(Vec::len);
    assert_eq!(rules, Some(3));
    Ok(())
}

/// An SLO that measures nothing to report on answers a report without months, and with what is
/// missing (`SLO_MONTHLY_REPORT_UNAVAILABLE_MESSAGES`).
#[tokio::test]
async fn an_slo_with_nothing_to_report_on_says_why() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let desk = Desk::open(pool, away()?).await?;
    // Its SLI type, whether it has a service, what else is set, the unit, and what is said: by
    // the report, and by a release check of the same SLO.
    let cases = [
        ("Monitor Uptime", false, KEEP, "Seconds", "NoMonitors",
            "No monitors are attached to this SLO, so there is nothing to report. Attach monitors, or add a monitor rule, first.",
            "No monitors are attached to this SLO, so there is nothing to check. Attach monitors, or add a monitor rule, first."),
        ("Request Success", false, KEEP, "Requests", "NoServices",
            "This SLO measures requests, but no services are chosen, so there is nothing to report. Choose the services whose requests it measures first.",
            "This SLO measures requests, but no services are chosen, so there are no requests to check. Choose the services whose requests it measures first."),
        ("Request Latency", false, KEEP, "Requests", "NoServices",
            "This SLO measures requests, but no services are chosen, so there is nothing to report. Choose the services whose requests it measures first.",
            "This SLO measures requests, but no services are chosen, so there are no requests to check. Choose the services whose requests it measures first."),
        ("Metric", false, KEEP, "Events", "NoServicesForMetric",
            "This SLO measures a metric, but no services are chosen, so there is nothing to report. Choose the services whose metric it measures first.",
            "This SLO measures a metric, but no services are chosen, so there are no events to check. Choose the services whose metric it measures first."),
        ("Metric", true, KEEP, "Events", "NoMetric",
            "This Metric SLO has no metric it can count, so there is nothing to report. Choose its metric, and how its good events are told apart, first.",
            "Choose the metric this SLO counts, such as http.server.request.duration."),
        ("Metric", true,
            r#"UPDATE "ServiceLevelObjective"
               SET "metricQueryConfig" = '{"metricName": "http.server.requests", "kind": "Counter"}'
               WHERE "_id" = $1"#,
            "Events", "NoMetric",
            "This Metric SLO has no metric it can count, so there is nothing to report. Choose its metric, and how its good events are told apart, first.",
            "Say which of the counter's events are good, such as @http.response.status_code:<500."),
        ("Request Latency", true, KEEP, "Requests", "NoLatencyThreshold",
            "This Request Latency SLO has no latency threshold, so no request can be counted as fast enough. Set its latency threshold first.",
            "This Request Latency SLO has no latency threshold, so no request can be checked as fast enough. Set its latency threshold first."),
        ("Queue Depth", true, KEEP, "Seconds", "NotMeasured",
            "OneUptime does not measure this SLO's SLI type, so there is nothing to report. Choose Monitor Uptime, Request Success, Request Latency or Metric.",
            "This SLO's SLI type is not one OneUptime measures, so there is nothing to check. Choose Monitor Uptime, Request Success, Request Latency or Metric."),
        ("Request Success", true, TARGET_100, "Requests", "TargetOutOfRange",
            "This SLO's target is outside the valid range - it must be greater than 0 and below 100 - so no month can be judged against it. Set a target such as 99.9 first.",
            "This SLO's target is outside the valid range - it must be greater than 0 and below 100 - so its burn rate cannot be measured. Set a target such as 99.9 first."),
        // The first thing missing is the one said.
        ("Request Success", false, TARGET_100, "Requests", "NoServices",
            "This SLO measures requests, but no services are chosen, so there is nothing to report. Choose the services whose requests it measures first.",
            "This SLO measures requests, but no services are chosen, so there are no requests to check. Choose the services whose requests it measures first."),
    ];
    for (sli_type, has_service, setup, unit, reason, message, refusal) in cases {
        let slo = desk.slo(sli_type).await?;
        if has_service {
            desk.add_service(slo).await?;
        }
        desk.run(setup, slo).await?;
        let mut expected = json!({
            "sloId": slo,
            "sloName": "Checkout",
            "sliType": sli_type,
            "unit": unit,
            "timezone": "UTC",
            "period": { "kind": "LastMonths", "months": 3 },
            "generatedAt": "2046-03-15T12:00:00.000Z",
            "months": [],
            "total": { "includesMonthToDate": false, "total": 0, "bad": 0, "verdict": "NoData" },
            "monitors": [],
            "unavailableReason": reason,
            "unavailableMessage": message,
        });
        // No month can be judged against a target that is not one.
        if setup != TARGET_100 {
            expected["targetPercentage"] = json!(99.0);
        }
        assert_eq!(desk.report(slo).await?, expected, "{sli_type}");

        let refused = desk.ask(slo, "release-check").await?;
        assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{sli_type}");
        assert_eq!(refused.json()?["message"], refusal);
    }
    Ok(())
}

/// An SLO is waiting, and not healthy, until something has checked its first monitor.
#[tokio::test]
async fn a_release_check_says_that_an_slo_waits_for_its_first_check() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let desk = Desk::open(pool, away()?).await?;
    let slo = desk.slo("Monitor Uptime").await?;
    desk.run(FIRST_MONITOR, slo).await?;
    let answer = desk.ask(slo, "release-check").await?;
    assert_eq!(answer.status, StatusCode::OK);
    let answer = answer.json()?;
    assert_eq!(answer["sloStatus"], "Waiting");
    assert_eq!(answer["verdict"], "NotEnoughData");
    assert_eq!(
        answer["reason"],
        "This SLO's monitors recorded no status in the last 10 minutes, so there is nothing to judge."
    );
    Ok(())
}
