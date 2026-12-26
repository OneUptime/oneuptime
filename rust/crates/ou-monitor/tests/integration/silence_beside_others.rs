//! A host, cluster or other resource that goes silent while others report (#18132). Nobody knows
//! whether it has recovered: what is open for it stays open, and its monitor keeps the status it
//! has from it, until it reports again, is archived, or was silent for 24 hours.

use crate::anomalies::Project;
use crate::complete_monitoring::{current_status, single_criteria_steps};
use crate::silent_series::{list, with_recovery, Fleet, FLEETS};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_monitor::criteria_types::monitor_type;
use serde_json::{json, Value};
use std::error::Error;
use uuid::Uuid;

type TestError = Box<dyn Error + Send + Sync>;
type TestResult<T = ()> = Result<T, TestError>;

/// Where a check sets the status by a criteria that opens nothing.
const OPENS_INCIDENTS: &str = "/value/monitorStepsInstanceArray/0/value/monitorCriteria/value/\
                               monitorCriteriaInstanceArray/0/value/createIncidents";

/// A condition on the value of a series, and what missing data means to it.
fn when(filter_type: &str, limit: i32, on_no_data: Value) -> Value {
    json!({
        "checkOn": "Metric Value",
        "filterType": filter_type,
        "value": limit,
        "metricMonitorOptions": {
            "metricAlias": "a",
            "metricAggregationType": "Any Value",
            "onNoDataPolicy": on_no_data
        }
    })
}

/// The steps of a monitor that is offline while a resource of the fleet meets a condition.
fn offline_when(project: &Project, fleet: &Fleet, metric: &str, condition: Value) -> Value {
    let config = fleet.averages(metric, &[fleet.key], json!({}));
    let conditions = json!([condition]);
    single_criteria_steps("step", "busy", &project.seeded, conditions, Some(config))
}

/// Points of a metric, one for each `(attributes, value)`, a minute and a half before a check.
async fn send(
    project: &Project,
    metric: &str,
    check_at: DateTime<Utc>,
    points: &[(Value, f64)],
) -> TestResult {
    let at = check_at - ChronoDuration::seconds(90);
    let rows: Vec<Value> = points
        .iter()
        .map(|(attributes, value)| {
            let point = json!({
                "name": metric,
                "metricPointType": "Gauge",
                "value": value,
                "attributes": attributes,
            });
            project.row(Uuid::nil(), "time", at, point)
        })
        .collect();
    project.insert("MetricItemV3", &rows).await
}

/// How many incidents of a monitor are open.
async fn open_incidents(project: &Project, monitor: Uuid) -> TestResult<i64> {
    let open = sqlx::query_scalar(
        r#"SELECT count(*) FROM "Incident" incident
           JOIN "IncidentMonitor" watched ON watched."incidentId" = incident."_id"
           JOIN "IncidentState" state ON state."_id" = incident."currentIncidentStateId"
           WHERE watched."monitorId" = $1 AND NOT state."isResolvedState""#,
    );
    Ok(open.bind(monitor).fetch_one(&project.pool).await?)
}

/// What the check of a time says of resources that have gone silent.
async fn said_of_the_silent(
    project: &Project,
    monitor: Uuid,
    at: DateTime<Utc>,
) -> TestResult<Vec<String>> {
    let events = project.events_of_check(monitor, at).await?.into_iter();
    let silent = events.filter(|event| event["type"] == "series-silent");
    let said = silent.filter_map(|event| event["message"].as_str().map(str::to_string));
    Ok(said.collect())
}

/// A point of a resource, by the attribute that names it.
fn of(key: &str, name: &str, value: f64) -> (Value, f64) {
    (json!({ key: name }), value)
}

/// What becomes of a host whose processor was busy at noon, when it is judged again later.
struct Later {
    case: &'static str,
    /// When the monitor is judged again, in minutes since noon.
    judged_at: i64,
    /// When OneUptime last heard of the host by then; `None` for one that was deleted.
    last_heard_at: Option<i64>,
    is_archived: bool,
    /// How busy it is by then, if it says so.
    busy: Option<f64>,
    stays_open: bool,
    /// Whether the evaluation says that nothing is heard of it.
    is_told: bool,
}

impl Later {
    /// One that nothing was heard of since noon, half an hour later.
    const SILENT: Self = Self {
        case: "it is silent",
        judged_at: 30,
        last_heard_at: Some(0),
        is_archived: false,
        busy: None,
        stays_open: true,
        is_told: true,
    };
    const RESOLVED: Self = Self {
        stays_open: false,
        is_told: false,
        ..Self::SILENT
    };
}

#[tokio::test]
async fn a_host_that_goes_silent_keeps_its_incident_while_others_report() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let hosts = &FLEETS[0];
    let at = |minutes| project.now + ChronoDuration::minutes(minutes);
    let checks = [
        Later::SILENT,
        Later {
            case: "what it sent before the window arrived in it",
            last_heard_at: Some(21),
            ..Later::SILENT
        },
        Later {
            case: "it has been silent for almost a day",
            judged_at: 23 * 60,
            ..Later::SILENT
        },
        Later {
            case: "it has been silent for a day",
            judged_at: 25 * 60,
            ..Later::RESOLVED
        },
        Later {
            case: "it is archived",
            is_archived: true,
            ..Later::RESOLVED
        },
        Later {
            case: "it was deleted",
            last_heard_at: None,
            ..Later::RESOLVED
        },
        Later {
            case: "it reports, and this no more: a disk was unmounted",
            last_heard_at: Some(29),
            ..Later::RESOLVED
        },
        Later {
            case: "it reports again, and is well",
            last_heard_at: Some(29),
            busy: Some(5.0),
            ..Later::RESOLVED
        },
        Later {
            case: "it reports again, and is as busy",
            last_heard_at: Some(29),
            busy: Some(97.0),
            stays_open: true,
            ..Later::RESOLVED
        },
    ];
    for (place, later) in checks.iter().enumerate() {
        // Without a criteria that brings the monitor back, and with one that the other host meets.
        for is_brought_back in [false, true] {
            let case = format!("{}, brought back: {is_brought_back}", later.case);
            let metric = format!("cpu.{place}.{is_brought_back}");
            let name = format!("web-{place}-{is_brought_back}");
            let high = when("Greater Than", 90, Value::Null);
            let mut steps = offline_when(&project, hosts, &metric, high);
            if is_brought_back {
                steps = with_recovery(steps, when("Less Than", 80, Value::Null))?;
            }
            let monitor = project
                .monitor_with_steps(hosts.monitor_type, steps)
                .await?;
            let points = [of(hosts.key, &name, 97.0), of(hosts.key, "other", 5.0)];
            send(&project, &metric, project.now, &points).await?;
            let judged = project.judge(monitor, project.now).await?;
            assert_eq!(judged.incidents_opened.len(), 1, "{case}");
            let offline = project.seeded.offline_status_id.to_string();
            assert_eq!(judged.status_changed_to.as_ref(), Some(&offline), "{case}");

            if let Some(heard) = later.last_heard_at {
                let times = [at(-60 * 24 * 30), at(heard)];
                list(&project, hosts.listed_in, &name, times, later.is_archived).await?;
            }
            let mut points = vec![of(hosts.key, "other", 5.0)];
            points.extend(later.busy.map(|busy| of(hosts.key, &name, busy)));
            let check_at = at(later.judged_at);
            send(&project, &metric, check_at, &points).await?;
            let judged = project.judge(monitor, check_at).await?;

            let open = open_incidents(&project, monitor).await?;
            let resolved = judged.incidents_resolved.len();
            let expected = if later.stays_open { (1, 0) } else { (0, 1) };
            assert_eq!((open, resolved), expected, "{case}");
            let status = if later.stays_open {
                offline
            } else {
                project.seeded.online_status_id.to_string()
            };
            let current = current_status(&project.store, monitor).await?;
            assert_eq!(current, status, "{case}");

            let told = said_of_the_silent(&project, monitor, check_at).await?;
            assert_eq!(told.len(), usize::from(later.is_told), "{case}: {told:?}");
            if let (Some(told), Some(heard)) = (told.first(), later.last_heard_at) {
                let since = at(heard).format("%Y-%m-%d %H:%M:%S UTC");
                let start = format!("Nothing has been heard of Host: {name} since {since},");
                assert!(told.starts_with(&start), "{case}: {told}");
            }
        }
    }
    Ok(())
}

/// A criteria that sets the status and opens nothing leaves no record that names the host. The
/// monitor remembers which hosts it has its status from.
#[tokio::test]
async fn a_silent_host_keeps_the_status_it_set() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let at = |minutes| project.now + ChronoDuration::minutes(minutes);
    // A monitor of hosts, and one of any metric that is grouped by them.
    for (place, hosts) in [(0, &FLEETS[0]), (1, &FLEETS[1])] {
        for is_brought_back in [false, true] {
            let case = format!("{}, brought back: {is_brought_back}", hosts.monitor_type);
            let metric = format!("cpu.{place}.{is_brought_back}");
            let name = format!("web-{place}-{is_brought_back}");
            let high = when("Greater Than", 90, Value::Null);
            let mut steps = offline_when(&project, hosts, &metric, high);
            let opens_incidents = steps.pointer_mut(OPENS_INCIDENTS);
            *opens_incidents.ok_or("the criteria of the step")? = json!(false);
            if is_brought_back {
                steps = with_recovery(steps, when("Less Than", 80, Value::Null))?;
            }
            let monitor = project
                .monitor_with_steps(hosts.monitor_type, steps)
                .await?;
            let points = [of(hosts.key, &name, 97.0), of(hosts.key, "other", 5.0)];
            send(&project, &metric, project.now, &points).await?;
            let judged = project.judge(monitor, project.now).await?;
            assert_eq!(judged.incidents_opened.len(), 0, "{case}");
            assert!(judged.status_changed_to.is_some(), "{case}");

            let times = [at(-60 * 24 * 30), project.now];
            list(&project, hosts.listed_in, &name, times, false).await?;
            // One check after the other finds nothing of it. By the last one nobody reports.
            for (minutes, others) in [(30, &["other"][..]), (60, &["other"]), (90, &[])] {
                let others = others.iter().map(|other| of(hosts.key, other, 5.0));
                let others: Vec<(Value, f64)> = others.collect();
                if !others.is_empty() {
                    send(&project, &metric, at(minutes), &others).await?;
                }
                let judged = project.judge(monitor, at(minutes)).await?;
                assert_eq!(judged.status_changed_to, None, "{case}, minute {minutes}");
            }

            let points = [of(hosts.key, &name, 5.0), of(hosts.key, "other", 5.0)];
            send(&project, &metric, at(120), &points).await?;
            let judged = project.judge(monitor, at(120)).await?;
            let online = project.seeded.online_status_id.to_string();
            assert_eq!(judged.status_changed_to, Some(online), "{case}");
        }
    }
    Ok(())
}

/// While the list of the hosts cannot be read nobody knows who is silent. The check changes
/// nothing, and is made again.
#[tokio::test]
async fn nothing_resolves_while_nobody_knows_who_reports() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let hosts = &FLEETS[0];
    let steps = offline_when(
        &project,
        hosts,
        "cpu",
        when("Greater Than", 90, Value::Null),
    );
    let monitor = project
        .monitor_with_steps(hosts.monitor_type, steps)
        .await?;
    let points = [of(hosts.key, "web-1", 97.0), of(hosts.key, "web-2", 5.0)];
    send(&project, "cpu", project.now, &points).await?;
    project.judge(monitor, project.now).await?;

    let later = project.now + ChronoDuration::minutes(30);
    send(&project, "cpu", later, &points[1..]).await?;
    for (change, is_judged, open) in [
        (r#"ALTER TABLE "Host" RENAME TO "Away""#, false, 1),
        (r#"ALTER TABLE "Away" RENAME TO "Host""#, true, 0),
    ] {
        sqlx::query(change).execute(&project.pool).await?;
        let judged = project.judge(monitor, later).await;
        assert_eq!(judged.is_ok(), is_judged, "{change}: {judged:?}");
        assert_eq!(open_incidents(&project, monitor).await?, open, "{change}");
    }
    Ok(())
}

/// Each kind of resource is found in the list it has, and is told by the name people know it by.
/// PromQL calls the host of a series `host_name`.
#[tokio::test]
async fn every_kind_of_resource_may_go_silent() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let [silent, reports] = ["a", "b"].map(|name| {
        let first = format!("{name}0000000");
        format!("{first}-0000-4000-8000-00000000000{name}")
    });
    let times = [project.now - ChronoDuration::days(30), project.now];
    let later = project.now + ChronoDuration::minutes(30);
    let in_promql = FLEETS.len();
    for (place, fleet) in FLEETS.iter().chain([&FLEETS[1]]).enumerate() {
        let case = format!("{} by {}, {place}", fleet.monitor_type, fleet.key);
        let metric = format!("busy_{place}");
        let high = when("Greater Than", 90, Value::Null);
        let mut steps = offline_when(&project, fleet, &metric, high);
        if place == in_promql {
            let config = "/value/monitorStepsInstanceArray/0/value/metricMonitor";
            let config = steps.pointer_mut(config).ok_or("what the monitor reads")?;
            config["queryLanguage"] = json!("PromQL");
            config["promQLQuery"] = json!(format!("max by (host_name) ({metric})"));
            config["metricViewConfig"] = json!({ "queryConfigs": [] });
        }
        let monitor = project
            .monitor_with_steps(fleet.monitor_type, steps)
            .await?;
        // What a monitor of Docker or Podman tells its containers by.
        let runtime = fleet.monitor_type.to_lowercase();
        let point = |name: &str, value: f64| {
            let attributes = json!({ fleet.key: name, "resource.container.runtime": runtime });
            (attributes, value)
        };
        let points = [point(&silent, 97.0), point(&reports, 5.0)];
        send(&project, &metric, project.now, &points).await?;
        let judged = project.judge(monitor, project.now).await?;
        assert_eq!(judged.incidents_opened.len(), 1, "{case}");

        for name in [&silent, &reports] {
            list(&project, fleet.listed_in, name, times, false).await?;
        }
        let [table, sends, _] = fleet.listed_in;
        // What a database or a pool sends for its name tells nobody which one it is.
        let has_a_name_of_its_own = matches!(table, "DatabaseServer" | "XcpNgPool");
        if has_a_name_of_its_own {
            let renamed = format!(
                r#"UPDATE "{table}" SET "name" = CASE WHEN "{sends}"::text = $1 THEN 'orders' ELSE 'billing' END"#
            );
            sqlx::query(sqlx::AssertSqlSafe(renamed))
                .bind(&silent)
                .execute(&project.pool)
                .await?;
        }
        send(&project, &metric, later, &points[1..]).await?;
        let judged = project.judge(monitor, later).await?;
        assert_eq!(judged.incidents_resolved, Vec::<Uuid>::new(), "{case}");
        assert_eq!(judged.status_changed_to, None, "{case}");
        let told = said_of_the_silent(&project, monitor, later).await?;
        let known_as = if has_a_name_of_its_own {
            "orders"
        } else {
            silent.as_str()
        };
        let named = format!(": {known_as} since ");
        assert!(
            told.len() == 1 && told[0].contains(&named),
            "{case}: {told:?}"
        );
        let clear = format!(r#"DELETE FROM "{table}""#);
        sqlx::query(sqlx::AssertSqlSafe(clear))
            .execute(&project.pool)
            .await?;
    }
    Ok(())
}

/// A device of an IoT fleet is silent as well, until its credential is turned off.
#[tokio::test]
async fn a_device_that_goes_silent_keeps_its_incident_until_it_is_turned_off() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let (fleet_id, credential) = (Uuid::new_v4(), Uuid::new_v4());
    let project_id = project.seeded.project_id;
    sqlx::query(
        r#"INSERT INTO "IoTFleet" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Building A', $1::text)"#,
    )
    .bind(fleet_id)
    .bind(project_id)
    .execute(&project.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IoTDeviceCredential" (
               "_id", "version", "projectId", "iotFleetId", "name", "externalId",
               "isEnabled", "secretKey"
           ) VALUES ($1, 1, $2, $3, 'Door-1', 'Door-1', true, 'unused')"#,
    )
    .bind(credential)
    .bind(project_id)
    .bind(fleet_id)
    .execute(&project.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IoTDevice" (
               "_id", "version", "projectId", "iotFleetId", "kind", "externalId", "lastSeenAt"
           ) VALUES ($1, 1, $2, $3, 'Device', 'Door-1', $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(fleet_id)
    .bind(project.now)
    .execute(&project.pool)
    .await?;

    let devices = Fleet::new(
        monitor_type::IOT_DEVICE,
        "iotMonitor",
        ["", "", ""],
        "device.id",
    );
    let hot = when("Greater Than", 60, Value::Null);
    let mut steps = offline_when(&project, &devices, "temperature", hot);
    let config = "/value/monitorStepsInstanceArray/0/value/iotMonitor";
    let config = steps.pointer_mut(config).ok_or("what the monitor reads")?;
    config["fleetIdentifier"] = json!("building a");
    let monitor = project
        .monitor_with_steps(devices.monitor_type, steps)
        .await?;
    let door = |name: &str, degrees: f64| {
        let attributes = json!({ "resource.iot.fleet.name": "Building A", "device.id": name });
        (attributes, degrees)
    };
    let points = [door("Door-1", 70.0), door("Door-2", 20.0)];
    send(&project, "temperature", project.now, &points).await?;
    let judged = project.judge(monitor, project.now).await?;
    assert_eq!(judged.incidents_opened.len(), 1);

    for (minutes, is_enabled, open) in [(30, true, 1), (60, false, 0)] {
        let turned =
            sqlx::query(r#"UPDATE "IoTDeviceCredential" SET "isEnabled" = $2 WHERE "_id" = $1"#);
        turned
            .bind(credential)
            .bind(is_enabled)
            .execute(&project.pool)
            .await?;
        let at = project.now + ChronoDuration::minutes(minutes);
        send(&project, "temperature", at, &points[1..]).await?;
        project.judge(monitor, at).await?;
        let left = open_incidents(&project, monitor).await?;
        assert_eq!(left, open, "enabled: {is_enabled}");
    }
    Ok(())
}

/// A criteria that says what missing data means has said what becomes of a silent host.
#[tokio::test]
async fn a_criteria_that_says_what_missing_data_means_is_asked() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let hosts = &FLEETS[0];
    let times = [project.now - ChronoDuration::days(30), project.now];
    list(&project, hosts.listed_in, "web-1", times, false).await?;
    let later = project.now + ChronoDuration::minutes(30);
    for (place, (own, others, condition, stays_open)) in [
        (97.0, 5.0, when("Greater Than", 90, json!("Trigger")), 1),
        // 0 is not above 90, and is below 10.
        (
            97.0,
            5.0,
            when("Greater Than", 90, json!("Treat As Zero")),
            0,
        ),
        (5.0, 97.0, when("Less Than", 10, json!("Treat As Zero")), 1),
    ]
    .into_iter()
    .enumerate()
    {
        let metric = format!("cpu.{place}");
        let steps = offline_when(&project, hosts, &metric, condition.clone());
        let monitor = project
            .monitor_with_steps(hosts.monitor_type, steps)
            .await?;
        let points = [of(hosts.key, "web-1", own), of(hosts.key, "web-2", others)];
        send(&project, &metric, project.now, &points).await?;
        let judged = project.judge(monitor, project.now).await?;
        assert_eq!(judged.incidents_opened.len(), 1, "{condition}");
        send(&project, &metric, later, &points[1..]).await?;
        project.judge(monitor, later).await?;
        let open = open_incidents(&project, monitor).await?;
        assert_eq!(open, stays_open, "{condition}");
    }
    Ok(())
}

/// A check opens fifty records, and one more for all the others: it does not say who they are.
/// It stays open while any of them is silent.
#[tokio::test]
async fn one_record_for_many_stays_open_while_any_of_them_is_silent() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let hosts = &FLEETS[0];
    let at = |minutes| project.now + ChronoDuration::minutes(minutes);
    let config = hosts.averages("disk", &[hosts.key, "mountpoint"], json!({}));
    let full = json!([when("Greater Than", 90, Value::Null)]);
    let steps = single_criteria_steps("step", "full", &project.seeded, full, Some(config));
    let monitor = project
        .monitor_with_steps(hosts.monitor_type, steps)
        .await?;
    let names: Vec<String> = (0..52).map(|number| format!("web-{number}")).collect();
    let disk = |name: &str, full: f64| (json!({ hosts.key: name, "mountpoint": "/data" }), full);
    let points: Vec<(Value, f64)> = names.iter().map(|name| disk(name, 97.0)).collect();
    send(&project, "disk", project.now, &points).await?;
    let judged = project.judge(monitor, project.now).await?;
    assert_eq!(judged.incidents_opened.len(), 51);
    let times = [at(-60 * 24 * 30), project.now];
    for name in &names {
        list(&project, hosts.listed_in, name, times, false).await?;
    }

    // Which two have none of their own is only known by those that have one.
    let have_their_own: Vec<String> = sqlx::query_scalar(
        r#"SELECT "seriesLabels" ->> $2 FROM "Incident"
           WHERE "_id" = ANY($1) AND "seriesLabels" ->> $2 IS NOT NULL"#,
    )
    .bind(&judged.incidents_opened)
    .bind(hosts.key)
    .fetch_all(&project.pool)
    .await?;
    let others = names.iter().filter(|name| !have_their_own.contains(name));
    let others: Vec<&String> = others.collect();
    let [silent, _] = others[..] else {
        return Err(format!("two hosts share a record: {others:?}").into());
    };
    for (minutes, is_silent, open) in [(30, true, 1), (60, false, 0)] {
        let reporting = names.iter().filter(|name| !is_silent || *name != silent);
        let points: Vec<(Value, f64)> = reporting.map(|name| disk(name, 5.0)).collect();
        send(&project, "disk", at(minutes), &points).await?;
        project.judge(monitor, at(minutes)).await?;
        let left = open_incidents(&project, monitor).await?;
        assert_eq!(left, open, "minute {minutes}");
    }
    Ok(())
}
