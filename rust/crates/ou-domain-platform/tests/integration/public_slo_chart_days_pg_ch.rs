//! The SLO chart of a public dashboard draws its days in the time zone of who looks at it, as the
//! chart of the team's own dashboard does (#17471).

use crate::common::{send_json, HttpResponse, TestResult};
use crate::hooked_platform::HookedPlatform;
use crate::slo_recommended_policy_pg::Served;
use axum::http::{Method, StatusCode};
use chrono::{DateTime, Days, Duration, NaiveDate, NaiveTime, TimeZone, Utc};
use ou_domain_platform::testing::ensure_project;
use serde_json::{json, Value};
use uuid::Uuid;

/// The hour `hour` of `day` in `zone`.
fn at<Zone: TimeZone>(zone: Zone, day: NaiveDate, hour: u32) -> TestResult<DateTime<Utc>> {
    let time = NaiveTime::from_hms_opt(hour, 0, 0).ok_or("no such hour")?;
    let local = zone.from_local_datetime(&day.and_time(time)).single();
    Ok(local.ok_or("no such moment")?.with_timezone(&Utc))
}

/// The points an answer draws.
fn points(answer: &HttpResponse) -> TestResult<Vec<(DateTime<Utc>, f64)>> {
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text()?);
    answer.json()?["data"]
        .as_array()
        .ok_or("no data")?
        .iter()
        .map(|point| {
            let at = point["timestamp"].as_str().ok_or("no timestamp")?;
            let at = DateTime::parse_from_rfc3339(at)?.with_timezone(&Utc);
            Ok((at, point["value"].as_f64().ok_or("no value")?))
        })
        .collect()
}

#[tokio::test]
async fn a_point_of_a_day_is_the_day_of_who_looks_at_the_chart() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, clickhouse) =
        ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&["SloHistory"]).await?);
    let project_id = Uuid::new_v4();
    ensure_project(&pool, project_id).await?;
    let served = Served {
        platform: HookedPlatform::reading(&pool, Some(clickhouse.clone()))?,
        project_id,
    };
    let slo = served.slo("Payments").await?;
    let (dashboard, chart) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "Dashboard" (
               "_id", "projectId", "name", "slug", "isPublicDashboard", "isArchived",
               "enableMasterPassword", "requireSignIn", "dashboardViewConfig",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'Reliability', $3, TRUE, FALSE, FALSE, FALSE, $4, 1, 'System', NOW(), NOW())"#,
    )
    .bind(dashboard)
    .bind(project_id)
    .bind(format!("reliability-{}", dashboard.simple()))
    .bind(json!({ "components": [{
        "componentId": chart,
        "componentType": "Slo",
        "arguments": {
            "serviceLevelObjectiveId": slo,
            "sloMetric": "Sli",
            "displayType": "Chart",
        },
    }] }))
    .execute(&pool)
    .await?;

    // Noon in New York, and nine in the evening there, which is the next day in UTC.
    let new_york: ou_tz::Tz = "America/New_York".parse().map_err(|_| "no such zone")?;
    let today = Utc::now().date_naive();
    let day = today - Days::new(20);
    let mut rows = String::new();
    for (hour, value) in [(12, 90), (21, 70)] {
        let text = at(new_york, day, hour)?
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();
        let row = json!({
            "_id": Uuid::new_v4(),
            "createdAt": text,
            "projectId": project_id,
            "sloId": slo,
            "metricName": "sli.percent",
            "bucketStart": text,
            "value": value,
            "version": 1,
        });
        rows.push_str(&format!("{row}\n"));
    }
    clickhouse
        .insert_json_each_row_bytes("SloHistory", rows.as_bytes())
        .await?;

    let until = at(Utc, today, 0)?;
    let ask = |timezone: Value| {
        let mut aggregate_by = json!({
            "startTimestamp": (until - Duration::days(60)).to_rfc3339(),
            "endTimestamp": until.to_rfc3339(),
        });
        if timezone != json!("none sent") {
            aggregate_by["timezone"] = timezone;
        }
        let body = json!({ "componentId": chart, "aggregateBy": aggregate_by });
        let router = served.platform.router.clone();
        async move {
            let path = format!("/api/dashboard/slo-history-aggregate/{dashboard}");
            send_json(&router, Method::POST, &path, &[], &body).await
        }
    };

    for in_new_york in ["America/New_York", "America/new_york"] {
        let answered = points(&ask(json!(in_new_york)).await?)?;
        assert_eq!(answered, [(at(new_york, day, 0)?, 80.0)], "{in_new_york}");
    }
    let in_utc = [
        (at(Utc, day, 0)?, 90.0),
        (at(Utc, day + Days::new(1), 0)?, 70.0),
    ];
    for utc in [json!("none sent"), json!(null), json!("UTC")] {
        assert_eq!(points(&ask(utc.clone()).await?)?, in_utc, "{utc}");
    }
    for no_zone in [json!("America/Nowhere"), json!("New York"), json!(5)] {
        let refused = ask(no_zone.clone()).await?;
        assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{no_zone}");
        assert_eq!(
            refused.json()?["message"],
            "timezone must be a time zone name from the list OneUptime supports, such as America/New_York.",
            "{no_zone}"
        );
    }

    pool.close().await;
    Ok(())
}
