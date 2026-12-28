//! Monitors grouped by `host.name`, as the guides write it. OpenTelemetry sends the host as an
//! attribute of the resource: a data point, a log or a span has it there, and not itself (#20493).

use crate::anomalies::{averages_of, unusual, Project};
use crate::complete_monitoring::single_criteria_steps;
use crate::silent_series::{list, FLEETS};
use chrono::{DateTime, Duration as ChronoDuration, DurationRound as _, Utc};
use ou_monitor::criteria_types::monitor_type;
use serde_json::{json, Value};
use std::error::Error;
use uuid::Uuid;

type TestError = Box<dyn Error + Send + Sync>;
type TestResult<T = ()> = Result<T, TestError>;

/// Where the steps of a monitor with one step have the title of its incidents.
const TITLE: &str = "/value/monitorStepsInstanceArray/0/value/monitorCriteria/value\
                     /monitorCriteriaInstanceArray/0/value/incidents/0/title";

/// What a monitor judges of each host.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Judged {
    Average,
    Percentile,
    LastReading,
    Logs,
    Spans,
}

const JUDGED: [Judged; 5] = [
    Judged::Average,
    Judged::Percentile,
    Judged::LastReading,
    Judged::Logs,
    Judged::Spans,
];

/// What a host says of itself, and whether its disk is full.
type Host = (Value, bool);

/// Hosts that only their resource names.
fn hosts<const COUNT: usize>(names: [&str; COUNT], full: &[&str]) -> [Host; COUNT] {
    names.map(|name| (json!({ "resource.host.name": name }), full.contains(&name)))
}

impl Judged {
    /// The name its rows are stored under, which is in lower case.
    fn metric(self) -> String {
        format!("disk.used.{self:?}").to_lowercase()
    }

    /// What the hosts send before a check, a second after each other.
    async fn send(self, project: &Project, check: DateTime<Utc>, hosts: &[Host]) -> TestResult {
        let (table, time) = match self {
            Self::Logs => ("LogItemV3", "time"),
            Self::Spans => ("SpanItemV3", "startTime"),
            Self::Average | Self::Percentile | Self::LastReading => ("MetricItemV3", "time"),
        };
        let mut rows = Vec::new();
        let mut at = check - ChronoDuration::seconds(90);
        for (attributes, is_full) in hosts {
            let mut attributes = attributes.clone();
            attributes["disk"] = json!(if *is_full { "full" } else { "free" });
            let fields = match self {
                Self::Logs => json!({ "body": "a report", "attributes": attributes }),
                Self::Spans => json!({
                    "endTime": at.format("%Y-%m-%d %H:%M:%S%.9f").to_string(),
                    "traceId": "t", "spanId": "s", "name": "a report", "statusCode": 1,
                    "durationUnixNano": 1_000_000, "attributes": attributes,
                }),
                Self::Average | Self::Percentile | Self::LastReading => json!({
                    "name": self.metric(), "metricPointType": "Gauge",
                    "value": if *is_full { 97.0 } else { 5.0 }, "attributes": attributes,
                }),
            };
            rows.push(project.row(Uuid::nil(), time, at, fields));
            at += ChronoDuration::seconds(1);
        }
        project.insert(table, &rows).await
    }

    /// A monitor that opens an incident where a disk is full, for each value of an attribute.
    async fn monitor(self, project: &Project, group_by: &str) -> TestResult<Uuid> {
        let is_above = |check_on: &str, limit: i64| {
            json!([{
                "checkOn": check_on, "filterType": "Greater Than", "value": limit,
                "metricMonitorOptions": {
                    "metricAlias": "a", "metricAggregationType": "Any Value",
                },
            }])
        };
        let full_ones = |window: &str| {
            json!({
                (window): 300,
                "attributes": { "disk": "full" },
                "groupByAttributes": [group_by],
            })
        };
        let (monitor_type, config, conditions) = match self {
            Self::Logs => {
                let config = ("logMonitor", full_ones("lastXSecondsOfLogs"));
                (monitor_type::LOGS, config, is_above("Log Count", 0))
            }
            Self::Spans => {
                let config = ("traceMonitor", full_ones("lastXSecondsOfSpans"));
                (monitor_type::TRACES, config, is_above("Span Count", 0))
            }
            Self::Average | Self::Percentile | Self::LastReading => {
                let is_percentile = self == Self::Percentile;
                let aggregation = if is_percentile { "P95" } else { "Avg" };
                let filters = json!({ "metricName": self.metric(), "aggegationType": aggregation });
                let config = json!({
                    "rollingTime": "Past 5 Minutes",
                    "judgeLatestReading": self == Self::LastReading,
                    "metricViewConfig": { "queryConfigs": [{
                        "metricAliasData": { "metricVariable": "a" },
                        "metricQueryData": {
                            "filterData": filters, "groupByAttributeKeys": [group_by],
                        },
                    }] },
                });
                let config = ("metricMonitor", config);
                (monitor_type::METRICS, config, is_above("Metric Value", 90))
            }
        };
        let seeded = &project.seeded;
        let mut steps = single_criteria_steps("step", "full", seeded, conditions, Some(config));
        let title = format!("The disk of {{{{{group_by}}}}} is full");
        *steps.pointer_mut(TITLE).ok_or("the title")? = json!(title);
        project.monitor_with_steps(monitor_type, steps).await
    }
}

/// The hosts that these incidents are of.
async fn hosts_of(project: &Project, incidents: &[Uuid]) -> TestResult<Vec<String>> {
    let hosts = sqlx::query_scalar(
        r#"SELECT COALESCE("seriesLabels" ->> 'host.name', '-') AS host
           FROM "Incident" WHERE "_id" = ANY($1) ORDER BY host"#,
    );
    Ok(hosts.bind(incidents).fetch_all(&project.pool).await?)
}

/// The labels of the series that these incidents are of, and its fingerprint.
async fn series_of(project: &Project, incidents: &[Uuid]) -> TestResult<Vec<(Value, String)>> {
    let series = sqlx::query_as(
        r#"SELECT "seriesLabels", "seriesFingerprint" FROM "Incident" WHERE "_id" = ANY($1)"#,
    );
    Ok(series.bind(incidents).fetch_all(&project.pool).await?)
}

/// All hosts were one series without a name: they had one incident, and while it was open nobody
/// was told of the next one.
#[tokio::test]
async fn each_host_has_an_incident_of_its_own() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let later = project.now + ChronoDuration::minutes(20);
    let names = ["web-1", "web-2", "web-3"];
    for judged in JUDGED {
        let monitor = judged.monitor(&project, "host.name").await?;
        for (check, full, opened, resolved) in [
            (
                project.now,
                ["web-1", "web-3"],
                &["web-1", "web-3"][..],
                &[][..],
            ),
            (later, ["web-2", "web-3"], &["web-2"], &["web-1"]),
        ] {
            judged.send(&project, check, &hosts(names, &full)).await?;
            let evaluation = project.judge(monitor, check).await?;
            let titles: Vec<String> = sqlx::query_scalar(
                r#"SELECT "title" FROM "Incident" WHERE "_id" = ANY($1) ORDER BY "title""#,
            )
            .bind(&evaluation.incidents_opened)
            .fetch_all(&project.pool)
            .await?;
            let expected: Vec<String> = opened
                .iter()
                .map(|host| format!("The disk of {host} is full"))
                .collect();
            assert_eq!(titles, expected, "{judged:?}");
            let recovered = hosts_of(&project, &evaluation.incidents_resolved).await?;
            assert_eq!(recovered, resolved, "{judged:?}");
        }
    }
    Ok(())
}

/// An open incident is found by the stored fingerprint of its series. What a row says itself comes
/// before what its resource says, a name with `resource.` in front is that of the resource, and
/// what neither says makes one series.
#[tokio::test]
async fn a_series_that_was_told_apart_already_is_the_same_one() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let later = project.now + ChronoDuration::minutes(20);
    let of_both = json!({
        "host.name": "vm-1", "resource.host.name": "node-1",
        "queue": "mail", "resource.queue": "orders",
    });
    for judged in JUDGED {
        for check in [project.now, later] {
            judged
                .send(&project, check, &[(of_both.clone(), true)])
                .await?;
        }
        for (key, value, fingerprint) in [
            ("host.name", "vm-1", "bde7e5b5e79ef065"),
            ("queue", "mail", "c5453148643eab35"),
            ("resource.host.name", "node-1", "7f119f01a0c3bf2a"),
            ("region", "", "dae910306eee4563"),
        ] {
            let monitor = judged.monitor(&project, key).await?;
            let first = project.judge(monitor, project.now).await?;
            let stored = series_of(&project, &first.incidents_opened).await?;
            let expected = [(json!({ key: value }), fingerprint.to_string())];
            assert_eq!(stored, expected, "{judged:?} by {key}");

            let second = project.judge(monitor, later).await?;
            let changed = [second.incidents_opened, second.incidents_resolved].concat();
            assert_eq!(changed, Vec::<Uuid>::new(), "{judged:?} by {key}");
        }
    }
    Ok(())
}

/// What is open for the one series that all hosts were when a server is updated is resolved by its
/// first check, though another host is silent then: nobody reports under that name any more.
#[tokio::test]
async fn what_is_open_for_all_hosts_together_resolves_once_each_is_judged() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let long_ago = project.now - ChronoDuration::days(30);
    let seen = [long_ago, project.now];
    list(&project, FLEETS[1].listed_in, "web-9", seen, false).await?;
    let updated = project.now + ChronoDuration::minutes(20);
    let names = ["web-1", "web-2", "web-3"];
    for judged in JUDGED {
        let monitor = judged.monitor(&project, "host.name").await?;
        // Rows without a host make the series that all of them were.
        judged
            .send(&project, project.now, &[(json!({}), true)])
            .await?;
        let together = project.judge(monitor, project.now).await?.incidents_opened;
        assert_eq!(
            series_of(&project, &together).await?,
            [(json!({ "host.name": "" }), "b95743572523733b".to_string())],
            "{judged:?}"
        );

        let sent = hosts(names, &["web-1", "web-3"]);
        judged.send(&project, updated, &sent).await?;
        let first = project.judge(monitor, updated).await?;
        let opened = hosts_of(&project, &first.incidents_opened).await?;
        assert_eq!(opened, ["web-1", "web-3"], "{judged:?}");
        assert_eq!(first.incidents_resolved, together, "{judged:?}");
    }
    Ok(())
}

/// With "Resolved by Attributes" an incident waits for a log. No log is of all hosts together any
/// more, so what is open for them is resolved by that of any host, as it was before.
#[tokio::test]
async fn the_log_that_resolves_a_host_resolves_what_is_open_for_all_of_them() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let step = json!({
        "lastXSecondsOfLogs": 300,
        "attributes": { "disk": "full" },
        "groupByAttributes": ["host.name"],
        "resolvedByAttributes": { "disk": "free" },
    });
    let any = json!({ "checkOn": "Log Count", "filterType": "Greater Than", "value": 0 });
    let step = ("logMonitor", step);
    let monitor = project.monitor(monitor_type::LOGS, step, any).await?;

    let without_a_host = |is_full: bool| (json!({}), is_full);
    let both_full = hosts(["web-1", "web-2"], &["web-1", "web-2"]);
    let [free] = hosts(["web-1"], &[]);
    let [also_free] = hosts(["web-2"], &[]);
    for (minutes, sent, opened, resolved) in [
        (0, vec![without_a_host(true)], &[""][..], &[][..]),
        (20, both_full.to_vec(), &["web-1", "web-2"], &[]),
        (40, vec![free], &[], &["", "web-1"]),
        // Logs that name no host stay a series of their own, which is failing again here.
        (60, vec![without_a_host(true), also_free], &[""], &["web-2"]),
        (80, vec![without_a_host(false)], &[], &[""]),
    ] {
        let check = project.now + ChronoDuration::minutes(minutes);
        Judged::Logs.send(&project, check, &sent).await?;
        let evaluation = project.judge(monitor, check).await?;
        let failed = hosts_of(&project, &evaluation.incidents_opened).await?;
        assert_eq!(failed, opened, "minute {minutes}");
        let recovered = hosts_of(&project, &evaluation.incidents_resolved).await?;
        assert_eq!(recovered, resolved, "minute {minutes}");
    }
    Ok(())
}

/// A host that stops is missed by its name, by "has no data" and by "fewer than 1 span".
#[tokio::test]
async fn a_host_that_stops_is_missed_by_its_name() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let at = |minutes| project.now + ChronoDuration::minutes(minutes);
    let names = ["web-1", "web-2", "web-3"];
    let of_hosts = &FLEETS[1];
    for (name, seen_at) in names.into_iter().zip([at(-60), project.now, project.now]) {
        let times = [at(-60 * 24 * 30), seen_at];
        list(&project, of_hosts.listed_in, name, times, false).await?;
    }
    let metric = Judged::Average.metric();
    let no_data = json!({
        "checkOn": "Metric Value", "filterType": "Is Empty",
        "metricMonitorOptions": { "metricAlias": "a" },
    });
    let spans = json!({ "lastXSecondsOfSpans": 300, "groupByAttributes": ["host.name"] });
    let no_span = json!({ "checkOn": "Span Count", "filterType": "Less Than", "value": 1 });
    for (judged, monitor_type, config, condition) in [
        (
            Judged::Average,
            of_hosts.monitor_type,
            of_hosts.averages(&metric, &["host.name"], json!({})),
            no_data,
        ),
        (
            Judged::Spans,
            monitor_type::TRACES,
            ("traceMonitor", spans),
            no_span,
        ),
    ] {
        let monitor = project.monitor(monitor_type, config, condition).await?;
        judged.send(&project, at(-60), &hosts(names, &[])).await?;
        judged
            .send(&project, project.now, &hosts(["web-2", "web-3"], &[]))
            .await?;
        let silent = project.judge(monitor, project.now).await?.incidents_opened;
        assert_eq!(hosts_of(&project, &silent).await?, ["web-1"], "{judged:?}");

        judged.send(&project, at(20), &hosts(names, &[])).await?;
        let back = project.judge(monitor, at(20)).await?;
        assert_eq!(back.incidents_opened, Vec::<Uuid>::new(), "{judged:?}");
        assert_eq!(back.incidents_resolved, silent, "{judged:?}");
    }
    Ok(())
}

/// Nobody knows how a host is that went silent: what is open for it stays open while the others
/// report, until it does too.
#[tokio::test]
async fn a_silent_host_keeps_its_incident() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let long_ago = project.now - ChronoDuration::days(30);
    let seen = [long_ago, project.now];
    list(&project, FLEETS[1].listed_in, "web-1", seen, false).await?;
    let judged = Judged::Average;
    let monitor = judged.monitor(&project, "host.name").await?;
    let nothing = Vec::<Uuid>::new();
    let mut open = Vec::new();
    for (minutes, sent, resolves) in [
        (0, hosts(["web-1", "web-2"], &["web-1"]).to_vec(), false),
        (30, hosts(["web-2"], &[]).to_vec(), false),
        (60, hosts(["web-1", "web-2"], &[]).to_vec(), true),
    ] {
        let check = project.now + ChronoDuration::minutes(minutes);
        judged.send(&project, check, &sent).await?;
        let evaluation = project.judge(monitor, check).await?;
        let resolved = if resolves { &open } else { &nothing };
        assert_eq!(&evaluation.incidents_resolved, resolved, "minute {minutes}");
        open.extend(evaluation.incidents_opened);
        assert_eq!(
            hosts_of(&project, &open).await?,
            ["web-1"],
            "minute {minutes}"
        );
    }
    Ok(())
}

/// A host is compared with its own weeks before: a thousand connections are not normal for one
/// because another one always has as many.
#[tokio::test]
async fn a_host_is_unusual_by_its_own_weeks_before() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let service = Uuid::new_v4();
    let connections = |host: &str, value: f64, at: DateTime<Utc>| {
        let gauge = json!({
            "name": "connections", "metricPointType": "Gauge", "value": value,
            "attributes": { "resource.host.name": host },
        });
        project.row(service, "time", at, gauge)
    };
    let reading = project.now - ChronoDuration::seconds(90);
    let mut rows = vec![
        connections("db-1", 1_000.0, reading),
        connections("db-2", 1_000.0, reading),
    ];
    let hour = reading.duration_trunc(ChronoDuration::hours(1))?;
    for weeks in [1, 2] {
        for number in 0..12 {
            let of_hour = ChronoDuration::minutes(5 * number);
            let at = hour - ChronoDuration::weeks(weeks) + of_hour;
            // 98 to 102, and ten times as many on the other one.
            let moves = (number % 5 - 2) as f64;
            rows.push(connections("db-1", 100.0 + moves, at));
            rows.push(connections("db-2", 1_000.0 + 10.0 * moves, at));
        }
    }
    project.insert("MetricItemV3", &rows).await?;

    let step = averages_of(service, "connections", &["host.name"]);
    let high = unusual("Metric Value", "Anomalously High");
    let monitor = project.monitor(monitor_type::METRICS, step, high).await?;
    let opened = project.judge(monitor, project.now).await?.incidents_opened;
    assert_eq!(hosts_of(&project, &opened).await?, ["db-1"]);
    Ok(())
}
