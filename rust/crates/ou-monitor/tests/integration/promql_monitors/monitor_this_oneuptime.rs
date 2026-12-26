//! The monitors that "Monitor This OneUptime" makes (#18001), judged over an hour of what OneUptime
//! sends of itself: each alerts on what lasts, and says which job, queue or process it is.

use super::catalogue;
use crate::anomalies::Project;
use chrono::Duration as ChronoDuration;
use ou_monitor::criteria_types::monitor_type;
use serde_json::{json, Value};
use std::error::Error;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error + Send + Sync>>;

const MONITORS: &str =
    include_str!("../../../../ou-admin/src/admin_self_monitoring/starter_monitors.json");

/// How far back the measured time goes, a point a minute: past the 30 minutes that a queue is
/// compared with, and the 15 of its monitor.
const MINUTES: i64 = 65;

/// A series of a metric: who sends it, its attributes, and its value so many minutes ago.
type Series = (&'static str, &'static str, Value, fn(i64) -> i64);

/// What fails or waits all the while, and beside it what does for a moment.
fn an_hour_of_oneuptime() -> Vec<(&'static str, bool, Vec<Series>)> {
    let job = |name: &str, outcome: &str| {
        json!({
            "messaging.destination.name": "WorkerCritical", "messaging.operation.name": name,
            "outcome": outcome,
        })
    };
    let cron = |name: &str, outcome: &str| json!({ "cron.job": name, "outcome": outcome });
    let queue = |name: &str| json!({ "messaging.destination.name": name, "state": "waiting" });
    let waiting = || json!({ "state": "pending", "db.pool.role": "primary" });
    let p99 = || json!({ "quantile": "p99" });
    let answered = |class: &str| json!({ "status_class": class });
    vec![
        (
            "worker.job.count",
            true,
            vec![
                (
                    "worker",
                    "worker-1",
                    job("OnCall:Escalate", "failure"),
                    |ago| MINUTES - ago,
                ),
                // Twice in a quarter of an hour, and well otherwise.
                (
                    "worker",
                    "worker-1",
                    job("OnCall:Remind", "failure"),
                    |ago| i64::from(ago < 9) + i64::from(ago < 3),
                ),
                (
                    "worker",
                    "worker-1",
                    job("OnCall:Remind", "success"),
                    |ago| 60 * (MINUTES - ago),
                ),
            ],
        ),
        (
            "oneuptime.cron.run.count",
            true,
            vec![
                ("probe", "probe-1", cron("FetchMonitors", "error"), |ago| {
                    MINUTES - ago
                }),
                ("probe", "probe-1", cron("Alive", "error"), |ago| {
                    i64::from(ago < 9) + i64::from(ago < 3)
                }),
            ],
        ),
        (
            "queue.size",
            false,
            vec![
                ("worker", "worker-1", queue("Telemetry"), |ago| {
                    8_000 - 100 * ago
                }),
                // Long, and shorter every minute.
                ("worker", "worker-1", queue("Workflow"), |ago| {
                    2_000 + 100 * ago
                }),
            ],
        ),
        (
            "process.runtime.nodejs.eventloop.lag",
            false,
            vec![
                ("app", "app-1", p99(), |_| 800),
                ("app", "app-2", p99(), |ago| {
                    if (3..6).contains(&ago) {
                        800
                    } else {
                        20
                    }
                }),
            ],
        ),
        (
            "db.client.connection.count",
            false,
            vec![
                ("worker", "worker-1", waiting(), |_| 4),
                ("app", "app-1", waiting(), |ago| i64::from(ago == 3)),
            ],
        ),
        (
            "http.server.request.count",
            true,
            vec![
                ("app", "app-1", answered("2xx"), |ago| 108 * (MINUTES - ago)),
                ("app", "app-1", answered("5xx"), |ago| 12 * (MINUTES - ago)),
                // One of the ten requests of an hour.
                ("probe", "probe-1", answered("2xx"), |ago| {
                    (MINUTES - ago) / 7
                }),
                ("probe", "probe-1", answered("5xx"), |ago| {
                    i64::from(ago < 4)
                }),
            ],
        ),
    ]
}

async fn send(project: &Project) -> TestResult {
    let mut rows = Vec::new();
    for (metric, is_counter, series) in an_hour_of_oneuptime() {
        catalogue(project, &[(metric, "", is_counter)]).await?;
        for (service, host, mut attributes, value) in series {
            let id = Uuid::new_v4();
            attributes["resource.service.name"] = json!(service);
            attributes["resource.host.name"] = json!(host);
            for ago in 0..=MINUTES {
                let mut point = json!({
                    "name": metric, "metricPointType": "Gauge", "value": value(ago),
                    "attributes": attributes,
                });
                if is_counter {
                    point["metricPointType"] = json!("Sum");
                    point["isMonotonic"] = json!(true);
                    point["aggregationTemporality"] = json!("Cumulative");
                }
                let at = project.now - ChronoDuration::minutes(ago) - ChronoDuration::seconds(10);
                rows.push(project.row(id, "time", at, point));
            }
        }
    }
    project.insert("MetricItemV3", &rows).await
}

#[tokio::test]
async fn each_alerts_on_what_lasts_and_names_it() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    send(&project).await?;
    let seeded = &project.seeded;
    let mut monitors = MONITORS.to_owned();
    for (mark, id) in [
        ("{{operational status}}", seeded.online_status_id),
        ("{{degraded status}}", seeded.offline_status_id),
        ("{{critical severity}}", seeded.alert_severity_id),
        ("{{warning severity}}", seeded.alert_severity_id),
    ] {
        monitors = monitors.replace(mark, &id.to_string());
    }
    let monitors: Vec<Value> = serde_json::from_str(&monitors)?;

    let mut told = Vec::new();
    for monitor in &monitors {
        let name = monitor["name"].as_str().ok_or("a monitor's name")?;
        let steps = monitor["monitorSteps"].clone();
        let id = project
            .monitor_with_steps(monitor_type::METRICS, steps)
            .await?;
        let opened = project.judge(id, project.now).await?.alerts_opened;
        let alerts: Vec<String> =
            sqlx::query_scalar(r#"SELECT "description" FROM "Alert" WHERE "_id" = ANY($1)"#)
                .bind(&opened)
                .fetch_all(&project.pool)
                .await?;
        let [alert] = alerts.as_slice() else {
            return Err(format!("{name} was to open one alert: {alerts:?}").into());
        };
        let guide = format!("#{}", name.to_lowercase());
        // What the text does not name of its series is listed after it.
        let listed = alert.split_once("\n\n**Affected resource**");
        let text = listed.map_or(alert.as_str(), |(text, _)| text);
        assert!(text.ends_with(&guide), "{name}: {alert}");
        assert!(!alert.contains("{{"), "{name}: {alert}");
        told.push((
            name,
            alert
                .split_once('.')
                .map_or("", |(first, _)| first)
                .to_owned(),
        ));
    }
    let expected = [
        (
            "OneUptimeCriticalJobFailing",
            "OnCall:Escalate, on the WorkerCritical queue that runs on-call paging, escalations, heartbeat, online-status and SLA checks, failed or timed out 3 times or more in 15 minutes",
        ),
        (
            "OneUptimeCronFailing",
            "FetchMonitors, in probe, failed 3 times or more in 15 minutes",
        ),
        (
            "OneUptimeQueueBacklogGrowing",
            "The Telemetry queue holds more than 1000 waiting jobs, and more than 30 minutes ago: the workers take them more slowly than they come",
        ),
        (
            "OneUptimeEventLoopLagHigh",
            "The event loop of app-1 is more than 500 ms late at p99: every request, job and timer in that process waits as long",
        ),
        (
            "OneUptimeDatabaseConnectionsWaiting",
            "Queries in worker-1 wait for a Postgres connection (primary pool), and have for 10 minutes: its pool is full",
        ),
        (
            "OneUptimeServerErrors",
            "More than 5% of the requests app answered in the last 5 minutes were 5xx errors",
        ),
    ];
    assert_eq!(told, expected.map(|(name, said)| (name, said.to_owned())));
    Ok(())
}
