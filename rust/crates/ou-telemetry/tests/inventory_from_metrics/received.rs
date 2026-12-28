//! What the ingest does with a batch before its readings are read: the heartbeat of the host
//! it came from, and an agent's data of what a probe reads.

use crate::harness::{harness, minutes_ago, resource_metrics, says, text, TestResult};
use chrono::{DateTime, Duration, Utc};
use serde_json::{json, Value};

const HEARTBEAT: &str = "oneuptime.host.heartbeat";

/// When a stored row's reading was taken.
fn taken_at(row: &Value) -> Result<DateTime<Utc>, Box<dyn std::error::Error>> {
    let nanos = row
        .get("timeUnixNano")
        .and_then(Value::as_i64)
        .ok_or("no time")?;
    Ok(DateTime::from_timestamp_nanos(nanos))
}

#[tokio::test]
async fn a_host_beats_once_a_batch_at_its_latest_reading() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let host = [("host.name", "web-1"), ("os.type", "linux")];
    let latest = minutes_ago(1);
    h.metrics(vec![
        resource_metrics(
            &host,
            &[("system.cpu.utilization", 0.1, &[])],
            minutes_ago(9),
        ),
        resource_metrics(&host, &[("system.memory.utilization", 0.2, &[])], latest),
        // A resource of no host beats for none.
        resource_metrics(&[("service.name", "api")], &[("jobs", 1.0, &[])], latest),
    ])
    .await?;
    let rows = h.stored("MetricItemV3").await?;
    let beats: Vec<&Value> = rows
        .iter()
        .filter(|row| text(row, "name") == HEARTBEAT)
        .collect();
    assert_eq!(beats.len(), 1, "{rows:?}");
    says(
        beats[0],
        &json!({"primaryEntityType": "Host", "metricPointType": "Gauge"}),
    );
    assert!((taken_at(beats[0])? - latest).abs() < Duration::milliseconds(2));
    says(
        &h.row(&format!(
            r#"SELECT "unit" FROM "MetricType" WHERE "projectId" = $1 AND "name" = '{HEARTBEAT}'"#
        ))
        .await?,
        &json!({"unit": "1"}),
    );

    // A host whose clock is an hour behind is up all the same.
    h.metrics(vec![resource_metrics(
        &[("host.name", "web-2"), ("os.type", "linux")],
        &[("system.cpu.utilization", 0.1, &[])],
        minutes_ago(60),
    )])
    .await?;
    let rows = h.stored("MetricItemV3").await?;
    let beat = rows
        .iter()
        .rfind(|row| text(row, "name") == HEARTBEAT)
        .ok_or("no heartbeat")?;
    assert!(taken_at(beat)? > minutes_ago(3));
    Ok(())
}

#[tokio::test]
async fn a_backlogged_host_batch_beats_at_its_arrival_time_not_the_worker_clock() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let arrived = minutes_ago(10);
    let scraped = arrived - Duration::seconds(20);
    let host = [("host.name", "web-backlog"), ("os.type", "linux")];

    h.metrics_arrived_at(
        vec![resource_metrics(
            &host,
            &[("system.cpu.utilization", 0.3, &[])],
            scraped,
        )],
        Some(arrived),
    )
    .await?;

    // A future-skewed arrival stamp is still capped at the processing clock (`now`).
    let future_arrived = Utc::now() + Duration::minutes(5);
    let host_future = [("host.name", "web-future"), ("os.type", "linux")];
    h.metrics_arrived_at(
        vec![resource_metrics(
            &host_future,
            &[("system.cpu.utilization", 0.2, &[])],
            future_arrived,
        )],
        Some(future_arrived),
    )
    .await?;

    let rows = h.stored("MetricItemV3").await?;
    let beats: Vec<&Value> = rows
        .iter()
        .filter(|row| text(row, "name") == HEARTBEAT)
        .collect();
    assert_eq!(beats.len(), 2, "{rows:?}");

    // Backlogged batch stays on its arrival timeline instead of piling into `now - 2m..now`.
    assert!(
        (taken_at(beats[0])? - scraped).abs() < Duration::milliseconds(2),
        "expected heartbeat near arrival scrape {scraped}, got {:?}",
        taken_at(beats[0])?
    );

    // Future-skewed arrival stamp never places a heartbeat into the future.
    let now_after = Utc::now() + Duration::seconds(1);
    assert!(
        taken_at(beats[1])? <= now_after,
        "future arrival must clamp to worker clock: got {:?}",
        taken_at(beats[1])?
    );
    Ok(())
}

#[tokio::test]
async fn an_agent_s_data_of_a_vcenter_a_probe_collects_is_left_out_and_said() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    sqlx::query(
        r#"INSERT INTO "VMwareVCenter"
             ("projectId", "name", "slug", "collectionMethod", "lastSuccessfulCollectionAt",
              "vcenterCredentialsUpdatedAt", "version")
           VALUES ($1::uuid, 'VC-Prod', $1, 'Probe', now(), now() - interval '1 day', 1)"#,
    )
    .bind(&h.project_id)
    .execute(&h.pool)
    .await?;
    let object = [
        ("vmware.vcenter.name", "vc-prod"),
        ("vcenter.datacenter.name", "DC1"),
        ("vcenter.host.name", "esx1"),
    ];
    let mut agent = object.to_vec();
    agent.push(("oneuptime.agent.version", "18.7.0"));
    let cpu = [("vcenter.host.cpu.utilization", 12.5, &[][..])];
    h.scrape(&agent, &cpu).await?;
    h.scrape(&agent, &cpu).await?;
    assert_eq!(h.stored("MetricItemV3").await?.len(), 0);
    assert_eq!(h.count("VMwareResource").await?, 0);
    let feed = h
        .rows(
            r#"SELECT "vmwareVCenterFeedEventType", "feedInfoInMarkdown", "displayColor"
               FROM "VMwareVCenterFeed" WHERE "projectId" = $1"#,
        )
        .await?;
    assert_eq!(feed.len(), 1, "said once a day: {feed:?}");
    says(
        &feed[0],
        &json!({"vmwareVCenterFeedEventType": "VMwareVCenterUpdated", "displayColor": "#ffbf53"}),
    );
    assert!(
        text(&feed[0], "feedInfoInMarkdown")
            .ends_with("Left out of its latest data: 1 datapoint, from VMware agent `18.7.0`."),
        "{feed:?}"
    );

    // What the probe reads is kept.
    h.scrape(&object, &cpu).await?;
    assert_eq!(h.count("VMwareResource").await?, 1);
    Ok(())
}
