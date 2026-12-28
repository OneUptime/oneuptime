//! The recommended alert on Windows services that stopped, as the Dashboard makes it for one host
//! and for all of them (#14350). Each service of each host is told of by itself once it has not
//! run for five minutes, and nobody hears of those that stand still on a healthy Windows.

use crate::anomalies::Project;
use crate::silent_series::{list, CRITERIA, FLEETS};
use chrono::Duration as ChronoDuration;
use flate2::read::GzDecoder;
use ou_monitor::criteria_types::monitor_type;
use serde_json::{json, Value};
use std::error::Error;
use std::io::Read as _;
use uuid::Uuid;

type TestError = Box<dyn Error + Send + Sync>;
type TestResult<T = ()> = Result<T, TestError>;

/// The monitors that the Dashboard makes from its recommendations, as it stores them.
const RECOMMENDED: &[u8] =
    include_bytes!("../../../ou-domain-core/tests/fixtures/recommended_monitors.json.gz");

/// How Windows starts a service, and the number of the state it is in.
type State = (&'static str, i64);

const RUNS: State = ("auto_start", 4);
const STOPPED: State = ("auto_start", 1);
const STARTS: State = ("auto_start", 2);
const DISABLED: State = ("disabled", 1);

/// What stands still on both hosts all the time and is no cause for concern: services that stop by
/// themselves, one that is started by hand, and one that is out of use.
const IDLE: [(&str, State); 4] = [
    ("edgeupdate", STOPPED),
    ("CDPUserSvc_3f2a1", STOPPED),
    ("WinHttpAutoProxySvc", ("demand_start", 1)),
    ("RemoteAccess", DISABLED),
];

/// The Print Spooler and the web server of a host, or `None` while it reports nothing.
type Host = Option<[State; 2]>;

const HEALTHY: Host = Some([RUNS, RUNS]);
const NAMES: [&str; 2] = ["web-1", "web-2"];

/// The steps of the monitor that the Dashboard makes from the recommendation, for one host or for
/// all of them (`FleetAlertPolicyBuilder`).
fn alert_on(project: &Project, host: Option<&str>) -> TestResult<Value> {
    let mut made = String::new();
    GzDecoder::new(RECOMMENDED).read_to_string(&mut made)?;
    let seeded = &project.seeded;
    for (number, id) in [
        (1, seeded.online_status_id),
        (2, seeded.offline_status_id),
        (3, seeded.incident_severity_id),
        (4, seeded.alert_severity_id),
    ] {
        let of_fixture = format!("10000000-0000-4000-8000-{number:012}");
        made = made.replace(&of_fixture, &id.to_string());
    }
    let mut made: Value = serde_json::from_str(&made)?;
    let mut steps = made["recommended"]
        .as_array_mut()
        .into_iter()
        .flatten()
        .find(|each| each["key"] == "Host:host-windows-service-stopped")
        .map(|each| each["monitorSteps"].take())
        .ok_or("the recommendation")?;
    let watched = steps
        .pointer_mut("/value/monitorStepsInstanceArray/0/value/hostMonitor")
        .ok_or("the host")?;
    watched["hostIdentifier"] = json!(host.unwrap_or_default());
    if host.is_none() {
        let query = &mut watched["metricViewConfig"]["queryConfigs"][0]["metricQueryData"];
        query["groupByAttributeKeys"] = json!(["resource.host.name", "name"]);
    }
    // Every id that is made with a monitor is one and the same in the fixture.
    let criteria = steps.pointer_mut(CRITERIA).and_then(Value::as_array_mut);
    for one in criteria.ok_or("the criteria")? {
        one["value"]["id"] = json!(Uuid::new_v4());
    }
    Ok(steps)
}

/// What the collectors of the hosts report every half minute from one minute to another.
async fn report(project: &Project, [from, to]: [i64; 2], hosts: &[Host; 2]) -> TestResult {
    let mut rows = Vec::new();
    for (host, services) in NAMES.iter().zip(hosts) {
        let Some([spooler, web_server]) = services else {
            continue;
        };
        for (name, (startup_mode, state)) in IDLE
            .into_iter()
            .chain([("Spooler", *spooler), ("W3SVC", *web_server)])
        {
            for half_minute in 2 * from..2 * to {
                let at = project.now + ChronoDuration::seconds(30 * half_minute);
                let gauge = json!({
                    "name": "windows.service.status", "metricPointType": "Gauge", "value": state,
                    "attributes": {
                        "resource.host.name": host, "name": name, "startup_mode": startup_mode,
                    },
                });
                rows.push(project.row(Uuid::nil(), "time", at, gauge));
            }
        }
        sqlx::query(r#"UPDATE "Host" SET "lastSeenAt" = $1 WHERE "hostIdentifier" = $2"#)
            .bind(project.now + ChronoDuration::minutes(to))
            .bind(host)
            .execute(&project.pool)
            .await?;
    }
    project.insert("MetricItemV3", &rows).await
}

/// The services that these incidents are of, with the host where the monitor watches several.
async fn told_of(project: &Project, incidents: &[Uuid]) -> TestResult<Vec<String>> {
    let services = sqlx::query_scalar(
        r#"SELECT concat_ws(' ', "seriesLabels" ->> 'resource.host.name',
                            "seriesLabels" ->> 'name') AS service
           FROM "Incident" WHERE "_id" = ANY($1) ORDER BY service"#,
    );
    Ok(services.bind(incidents).fetch_all(&project.pool).await?)
}

/// What a check opened, and what it resolved.
type Told = [&'static [&'static str]; 2];

const NOTHING: Told = [&[], &[]];

#[tokio::test]
async fn a_service_that_starts_with_windows_is_told_of_until_it_runs() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let listed = project.now - ChronoDuration::days(30);
    for host in NAMES {
        list(
            &project,
            FLEETS[0].listed_in,
            host,
            [listed, project.now],
            false,
        )
        .await?;
    }
    let mut monitors = Vec::new();
    for host in [Some(NAMES[0]), None] {
        let steps = alert_on(&project, host)?;
        monitors.push(
            project
                .monitor_with_steps(monitor_type::HOST, steps)
                .await?,
        );
    }

    // Until which minute the hosts report what, and what the check at its end makes of it: that of
    // the monitor of the first host, and that of the monitor of both.
    let story: &[(i64, [Host; 2], Told, Told)] = &[
        (0, [HEALTHY, HEALTHY], NOTHING, NOTHING),
        // Not yet: it may only be starting again.
        (3, [Some([STOPPED, RUNS]), HEALTHY], NOTHING, NOTHING),
        (
            6,
            [Some([STOPPED, RUNS]), HEALTHY],
            [&["Spooler"], &[]],
            [&["web-1 Spooler"], &[]],
        ),
        // Told of once, and apart from another service of another host.
        (
            12,
            [Some([STOPPED, RUNS]), Some([RUNS, STOPPED])],
            NOTHING,
            [&["web-2 W3SVC"], &[]],
        ),
        (
            14,
            [HEALTHY, Some([RUNS, STOPPED])],
            [&[], &["Spooler"]],
            [&[], &["web-1 Spooler"]],
        ),
        // Somebody takes the web server out of use.
        (
            20,
            [HEALTHY, Some([RUNS, DISABLED])],
            NOTHING,
            [&[], &["web-2 W3SVC"]],
        ),
        (
            26,
            [HEALTHY, Some([STOPPED, RUNS])],
            NOTHING,
            [&["web-2 Spooler"], &[]],
        ),
        // While a host is silent nobody knows how its services are.
        (36, [HEALTHY, None], NOTHING, NOTHING),
        (38, [HEALTHY, HEALTHY], NOTHING, [&[], &["web-2 Spooler"]]),
        // The first host restarts.
        (40, [None, HEALTHY], NOTHING, NOTHING),
        (41, [Some([STARTS, STARTS]), HEALTHY], NOTHING, NOTHING),
        (43, [HEALTHY, HEALTHY], NOTHING, NOTHING),
        (47, [HEALTHY, HEALTHY], NOTHING, NOTHING),
    ];
    let mut reported = -10;
    for (minute, hosts, of_first, of_both) in story {
        report(&project, [reported, *minute], hosts).await?;
        reported = *minute;
        let at = project.now + ChronoDuration::minutes(*minute);
        for (monitor, told) in monitors.iter().zip([of_first, of_both]) {
            let judged = project.judge(*monitor, at).await?;
            let made_of_it = [
                told_of(&project, &judged.incidents_opened).await?,
                told_of(&project, &judged.incidents_resolved).await?,
            ];
            assert_eq!(made_of_it, *told, "minute {minute}");
            // Each comes as an incident and as an alert.
            assert_eq!(judged.alerts_opened.len(), told[0].len(), "minute {minute}");
            assert_eq!(
                judged.alerts_resolved.len(),
                told[1].len(),
                "minute {minute}"
            );
        }
    }
    Ok(())
}
