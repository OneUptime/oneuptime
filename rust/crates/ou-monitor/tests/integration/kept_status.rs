//! A monitor with a margin between the criteria that takes it off its default status and the one
//! that only brings it back (#17175): while neither is met it stays where it is. One that judges
//! each of its disks or series waits for those its status is from, whatever the others do.

use super::complete_monitoring::{
    attach_probe, build_evaluator_and_store, current_status, ids_of_project, seed_monitor,
    seed_probe_row, seed_project_fixture, SeededProject,
};
use super::wave3_monitor_turn2::RecordingLogWriter;
use chrono::{DateTime, Duration, Utc};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::testing::fresh_pool;
use ou_domain_core::{InMemoryCoreStore, MonitorStore};
use ou_monitor::evaluator::{Evaluation, PgMonitorEvaluator, LEFT_FOR_NEXT_CHECK};
use ou_monitor::grouping::compute_series_fingerprint;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::error::Error;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn Error + Send + Sync>>;

// The ids of a project of Node, which `ids_of_project` replaces with those of the test's.
const ONLINE: &str = "11111111-1111-4111-8111-111111111111";
const OFFLINE: &str = "22222222-2222-4222-8222-222222222222";
const INCIDENT_SEVERITY: &str = "33333333-3333-4333-8333-333333333333";
const ALERT_SEVERITY: &str = "44444444-4444-4444-8444-444444444444";

/// The fingerprint of the disk `/data`, on Node as on Rust.
const DATA: &str = "f1620acf52f136e1";

/// What a monitor watches, and so how it is judged.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Watches {
    /// The processor of a server: the monitor as a whole.
    Cpu,
    /// How fast a website answers: the same, by a probe.
    Website,
    /// Every disk of a server.
    Disks,
    /// The same, and its processor, which a check names "".
    DisksAndCpu,
    /// A metric of every host.
    Hosts,
}

impl Watches {
    fn monitor_type(self) -> &'static str {
        match self {
            Self::Cpu | Self::Disks | Self::DisksAndCpu => "Server",
            Self::Website => "Website",
            Self::Hosts => "Host",
        }
    }

    /// A filter that compares what is watched with `value`.
    fn filter(self, filter_type: &str, value: u32) -> Value {
        match self {
            Self::Cpu => {
                json!({ "checkOn": "CPU Usage (in %)", "filterType": filter_type, "value": value })
            }
            // A website is watched in milliseconds, of which there are ten for each percent.
            Self::Website => json!({
                "checkOn": "Response Time (in ms)", "filterType": filter_type,
                "value": value * 10,
            }),
            Self::Disks | Self::DisksAndCpu => json!({
                "checkOn": "Disk Usage (in %)", "filterType": filter_type, "value": value,
                "serverMonitorOptions": { "diskPath": "*" },
            }),
            Self::Hosts => json!({
                "checkOn": "Metric Value", "filterType": filter_type, "value": value,
                "metricMonitorOptions": {
                    "metricAggregationType": "Any Value", "metricAlias": "a",
                },
            }),
        }
    }
}

/// A criteria that sets `status` and opens nothing.
fn criteria(name: &str, status: &str, filter: Value) -> Value {
    json!({
        "id": name, "name": name, "description": "", "filterCondition": "All",
        "filters": [filter], "changeMonitorStatus": true, "monitorStatusId": status,
        "createIncidents": false, "incidents": [], "createAlerts": false, "alerts": [],
    })
}

/// Offline above 90, and back at or below 81.
fn pair(watches: Watches) -> [Value; 2] {
    [
        criteria("Full", OFFLINE, watches.filter("Greater Than", 90)),
        criteria(
            "Healthy",
            ONLINE,
            watches.filter("Less Than Or Equal To", 81),
        ),
    ]
}

/// Why a monitor kept its status, when it did, and of each criteria whether it was met and why.
type Said = (Option<String>, Vec<(bool, String)>);

/// A monitor and what its checks find, one after the other.
struct Watched {
    pool: PgPool,
    seeded: SeededProject,
    store: Arc<InMemoryCoreStore>,
    evaluator: PgMonitorEvaluator,
    cache: Arc<LocalCacheBackend>,
    log: RecordingLogWriter,
    watches: Watches,
    monitor: Uuid,
    probe: Uuid,
    started: DateTime<Utc>,
    checks: AtomicI64,
}

impl Watched {
    async fn by(pool: &PgPool, watches: Watches, criteria: &[Value]) -> TestResult<Self> {
        let seeded = seed_project_fixture(pool).await?;
        let cache = Arc::new(LocalCacheBackend::new(100).with_a_copy_of(LEFT_FOR_NEXT_CHECK));
        let log = RecordingLogWriter::default();
        let (evaluator, store) = build_evaluator_and_store(pool, cache.clone())?;
        let evaluator = evaluator
            .with_cache(cache.clone())
            .with_monitor_log_writer(Arc::new(log.clone()));
        let criteria: Vec<Value> = criteria
            .iter()
            .map(|one| json!({ "_type": "MonitorCriteriaInstance", "value": one }))
            .collect();
        let steps = json!({
            "_type": "MonitorSteps",
            "value": {
                "defaultMonitorStatusId": ONLINE,
                "monitorStepsInstanceArray": [{
                    "_type": "MonitorStep",
                    "value": {
                        "id": "step",
                        "monitorCriteria": {
                            "_type": "MonitorCriteria",
                            "value": { "monitorCriteriaInstanceArray": criteria },
                        },
                    },
                }],
            },
        });
        let steps = ids_of_project(&seeded, &steps)?;
        let monitor_type = watches.monitor_type();
        let monitor = seed_monitor(pool, &store, &seeded, monitor_type, steps, None, true).await?;
        let probe = seed_probe_row(pool, seeded.project_id, "Probe", "connected", false).await?;
        attach_probe(pool, seeded.project_id, monitor, probe, true).await?;
        Ok(Self {
            pool: pool.clone(),
            seeded,
            store,
            evaluator,
            cache,
            log,
            watches,
            monitor,
            probe,
            started: Utc::now(),
            checks: AtomicI64::new(0),
        })
    }

    /// Judges a check that found `found`: the value of each disk or host by its name, or the
    /// one value of what is watched as a whole.
    async fn finds(&self, found: &[(&str, u32)]) -> TestResult<Evaluation> {
        let number = self.checks.fetch_add(1, Ordering::Relaxed);
        let now = self.started + Duration::minutes(number);
        let whole = found.first().map(|(_, value)| *value);
        let report = |measured: Value| {
            json!({
                "monitorId": self.monitor, "hostname": "db-1", "requestReceivedAt": now,
                "basicInfrastructureMetrics": measured,
            })
        };
        let evaluated = match self.watches {
            Watches::Website => {
                let check = json!({
                    "monitorId": self.monitor, "probeId": self.probe, "monitorStepId": "step",
                    "isOnline": true, "responseTimeInMs": whole.map(|value| value * 10),
                });
                self.evaluator.evaluate_probe_response(&check, now).await?
            }
            Watches::Cpu => {
                let check = report(json!({ "cpuMetrics": { "percentUsed": whole, "cores": 2 } }));
                self.evaluator
                    .evaluate_server_monitor(&check, None, now)
                    .await?
            }
            Watches::Disks | Watches::DisksAndCpu => {
                let disks: Vec<Value> = found
                    .iter()
                    .filter(|(disk, _)| !disk.is_empty())
                    .map(|(disk, value)| json!({ "diskPath": disk, "percentUsed": value }))
                    .collect();
                let mut measured = json!({ "diskMetrics": disks });
                if let Some((_, used)) = found.iter().find(|(disk, _)| disk.is_empty()) {
                    measured["cpuMetrics"] = json!({ "percentUsed": used, "cores": 2 });
                }
                let check = report(measured);
                self.evaluator
                    .evaluate_server_monitor(&check, None, now)
                    .await?
            }
            Watches::Hosts => {
                let series: Vec<Value> = found
                    .iter()
                    .map(|(host, value)| {
                        let labels = Map::from_iter([("host".to_string(), json!(host))]);
                        json!({
                            "fingerprint": compute_series_fingerprint(&labels),
                            "labels": labels,
                            "aggregatedResults": [{ "data": [{ "value": value }] }],
                        })
                    })
                    .collect();
                let check = json!({
                    "monitorId": self.monitor,
                    "metricViewConfig": {
                        "queryConfigs": [{
                            "metricAliasData": { "metricVariable": "a" },
                            "metricQueryData": { "filterData": { "metricName": "host.cpu" } },
                        }],
                        "formulaConfigs": [],
                    },
                    "metricResult": [{ "data": [] }],
                    "seriesBreakdown": series,
                });
                self.evaluator
                    .evaluate_telemetry_response(self.monitor, Some("step"), &check, now)
                    .await?
            }
        };
        Ok(evaluated)
    }

    async fn is_offline(&self) -> TestResult<bool> {
        let current = current_status(&self.store, self.monitor).await?;
        let offline = self.seeded.offline_status_id.to_string();
        assert!(current == offline || current == self.seeded.online_status_id.to_string());
        Ok(current == offline)
    }

    /// How many records of the project's `table` are open.
    async fn open(&self, table: &str) -> Result<i64, sqlx::Error> {
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT count(*) FROM "{table}" record
               JOIN "{table}State" state ON state."_id" = record."current{table}StateId"
               WHERE record."projectId" = $1 AND NOT state."isResolvedState""#
        )))
        .bind(self.seeded.project_id)
        .fetch_one(&self.pool)
        .await
    }

    /// What the log says of the last check.
    fn last_said(&self) -> TestResult<Said> {
        let rows = self.log.rows.lock();
        let body = rows.last().and_then(|row| row["logBody"].as_str());
        let body: Value = serde_json::from_str(body.ok_or("an entry in the log")?)?;
        let summary = &body["evaluationSummary"];
        let events = summary["events"].as_array().into_iter().flatten();
        let mut kept = events.filter(|event| event["type"] == "monitor-status-kept");
        let kept = kept.next().and_then(|event| event["message"].as_str());
        let criteria = summary["criteriaResults"].as_array().into_iter().flatten();
        let criteria = criteria.map(|one| {
            let message = one["message"].as_str().unwrap_or_default();
            (one["met"] == true, message.to_string())
        });
        Ok((kept.map(str::to_string), criteria.collect()))
    }

    /// Where the series behind the status are kept.
    fn key(&self) -> String {
        format!("monitor-series-behind-status-{}-step", self.monitor)
    }
}

/// The values of the documentation: at 89% the monitor stays where it is. The disks and hosts
/// that were never near full meet the criteria that brings it back on every check.
#[tokio::test]
async fn a_monitor_stays_where_it_is_between_its_two_criteria() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    for watches in [
        Watches::Cpu,
        Watches::Website,
        Watches::Disks,
        Watches::Hosts,
    ] {
        for opens in ["nothing", "Alert", "Incident"] {
            let [mut full, healthy] = pair(watches);
            if opens == "Alert" {
                full["createAlerts"] = json!(true);
                full["alerts"] = json!([{
                    "id": "alert", "title": "Full", "description": "", "autoResolveAlert": true,
                    "alertSeverityId": ALERT_SEVERITY,
                }]);
            } else if opens == "Incident" {
                full["createIncidents"] = json!(true);
                full["incidents"] = json!([{
                    "id": "incident", "title": "Full", "description": "",
                    "autoResolveIncident": true, "incidentSeverityId": INCIDENT_SEVERITY,
                }]);
            }
            let monitor = Watched::by(&pool, watches, &[full, healthy]).await?;
            for (value, is_full, is_offline) in [
                (20, false, false),
                (96, true, true),
                (89, false, true),
                (85, false, true),
                (91, true, true),
                (88, false, true),
                (80, false, false),
                (85, false, false),
            ] {
                monitor.finds(&[("/data", value), ("/", 20)]).await?;
                let when = format!("{watches:?} at {value}, which opens {opens}");
                assert_eq!(monitor.is_offline().await?, is_offline, "{when}");
                if opens != "nothing" {
                    let open = i64::from(is_full);
                    assert_eq!(monitor.open(opens).await?, open, "{when}");
                }
            }
            // One outage, however often the value crossed the line.
            let events = monitor
                .store
                .list_monitor_timeline(&monitor.monitor.to_string())
                .await?;
            let statuses: Vec<&str> = events
                .iter()
                .map(|event| event.monitor_status_id.as_str())
                .collect();
            let offline = monitor.seeded.offline_status_id.to_string();
            let online = monitor.seeded.online_status_id.to_string();
            assert_eq!(
                statuses,
                [offline.as_str(), online.as_str()],
                "{watches:?} {opens}"
            );
        }
    }
    Ok(())
}

/// The log says why nothing changed.
#[tokio::test]
async fn the_log_says_what_a_monitor_waits_for() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let monitor = Watched::by(&pool, Watches::Cpu, &pair(Watches::Cpu)).await?;
    monitor.finds(&[("", 96)]).await?;
    assert_eq!(monitor.last_said()?.0, None);
    monitor.finds(&[("", 89)]).await?;
    assert_eq!(
        monitor.last_said()?.0.as_deref(),
        Some("The monitor keeps its status: no criteria matched, and it comes back only when \"Healthy\" is met.")
    );

    // A criteria that sets no status is met.
    let mut warm = criteria("Warm", ONLINE, Watches::Cpu.filter("Greater Than", 85));
    warm["changeMonitorStatus"] = json!(false);
    let [full, healthy] = pair(Watches::Cpu);
    let monitor = Watched::by(&pool, Watches::Cpu, &[full, healthy, warm]).await?;
    monitor.finds(&[("", 96)]).await?;
    monitor.finds(&[("", 89)]).await?;
    assert!(monitor.is_offline().await?);
    assert_eq!(
        monitor.last_said()?.0.as_deref(),
        Some("The monitor keeps its status: no criteria that changes the status matched, and it comes back only when \"Healthy\" is met.")
    );

    let monitor = Watched::by(&pool, Watches::Disks, &pair(Watches::Disks)).await?;
    monitor.finds(&[("/data", 96), ("/", 20)]).await?;
    assert_eq!(monitor.last_said()?.0, None);
    monitor.finds(&[("/data", 89), ("/", 20)]).await?;
    let (kept, criteria) = monitor.last_said()?;
    assert_eq!(
        kept.as_deref(),
        Some("The monitor keeps its status: it waits for Disk: /data to meet a criteria that brings it back.")
    );
    let [(false, _), (false, healthy)] = criteria.as_slice() else {
        return Err(format!("neither criteria is met: {criteria:?}").into());
    };
    assert!(
        healthy.contains("Disk: /data met a criteria that changed the monitor's status"),
        "{healthy}"
    );
    Ok(())
}

/// Issues #17822 and #18228: a server that judges each of its disks has one incident for its
/// processor, and waits for that as for each of the disks.
#[tokio::test]
async fn a_server_waits_for_its_processor_as_for_each_of_its_disks() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let filters = |filter_type: &str, value: u32| {
        let of = [Watches::Disks, Watches::Cpu];
        of.map(|watches| watches.filter(filter_type, value))
    };
    let incident = json!([{
        "id": "incident", "title": "Full", "description": "",
        "autoResolveIncident": true, "incidentSeverityId": INCIDENT_SEVERITY,
    }]);
    let that_opens = |mut criteria: Value| {
        criteria["createIncidents"] = json!(true);
        criteria["incidents"] = incident.clone();
        criteria
    };
    let [disk_full, busy] = filters("Greater Than", 90);
    let mut either = that_opens(criteria("Full", OFFLINE, json!(null)));
    either["filterCondition"] = json!("Any");
    either["filters"] = json!([disk_full, busy]);
    let mut healthy = criteria("Healthy", ONLINE, json!(null));
    healthy["filters"] = json!(filters("Less Than Or Equal To", 81));

    // One criteria for both, and one for each of them.
    let disk = that_opens(criteria("Disk", OFFLINE, disk_full));
    let processor = that_opens(criteria("Processor", OFFLINE, busy));
    for criteria in [
        vec![either, healthy.clone()],
        vec![disk, processor, healthy],
    ] {
        let monitor = Watched::by(&pool, Watches::DisksAndCpu, &criteria).await?;
        let before = monitor.open("Incident").await?;
        for (processor, data, open, is_offline) in [
            (20, 20, 0, false),
            (96, 20, 1, true),
            (89, 20, 0, true),
            (96, 95, 2, true),
            (89, 95, 1, true),
            (89, 85, 0, true),
            // The one is back, and the other is not.
            (80, 85, 0, true),
            (80, 80, 0, false),
            (89, 85, 0, false),
        ] {
            monitor
                .finds(&[("", processor), ("/data", data), ("/", 20)])
                .await?;
            let when = format!("{} criteria, {processor}, {data}", criteria.len());
            let opened = monitor.open("Incident").await? - before;
            assert_eq!(opened, open, "{when}");
            assert_eq!(monitor.is_offline().await?, is_offline, "{when}");
            let (kept, _) = monitor.last_said()?;
            let waits = match (processor, data) {
                (89, 20) => Some("the server or device itself"),
                (89, 85) if is_offline => Some("Disk: /data; the server or device itself"),
                (80, 85) => Some("Disk: /data"),
                _ => None,
            };
            let waits = waits.map(|what| {
                format!(
                    "The monitor keeps its status: it waits for {what} to meet a criteria that brings it back."
                )
            });
            assert_eq!(kept, waits, "{when}");
        }
    }
    Ok(())
}

/// Nothing brings such a monitor back but what always did.
#[tokio::test]
async fn a_monitor_without_a_margin_goes_back_to_its_default_status() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    for watches in [
        Watches::Cpu,
        Watches::Website,
        Watches::Disks,
        Watches::Hosts,
    ] {
        let [full, healthy] = pair(watches);
        // No criteria only brings it back, or the only one is off, or opens an alert.
        let mut off = healthy.clone();
        off["isEnabled"] = json!(false);
        let mut tells = healthy.clone();
        tells["createAlerts"] = json!(true);
        tells["alerts"] = json!([{
            "id": "alert", "title": "Back", "description": "", "alertSeverityId": ALERT_SEVERITY,
        }]);
        for without in [
            vec![full.clone()],
            vec![full.clone(), off],
            vec![full.clone(), tells],
        ] {
            let monitor = Watched::by(&pool, watches, &without).await?;
            monitor.finds(&[("/data", 96), ("/", 85)]).await?;
            assert!(monitor.is_offline().await?, "{watches:?}");
            monitor.finds(&[("/data", 89), ("/", 85)]).await?;
            assert!(!monitor.is_offline().await?, "{watches:?} {without:?}");
        }

        // It says itself when it is over: below 70, whatever else is met at 80.
        let mut own = full;
        own["recoveryFilters"] = json!([watches.filter("Less Than", 70)]);
        own["recoveryFilterCondition"] = json!("All");
        for with_recovery in [vec![own.clone()], vec![own, healthy]] {
            let monitor = Watched::by(&pool, watches, &with_recovery).await?;
            for (value, is_offline) in [(96, true), (89, true), (80, true), (60, false)] {
                monitor.finds(&[("/data", value), ("/", 20)]).await?;
                let when = format!(
                    "{watches:?} at {value} with {} criteria",
                    with_recovery.len()
                );
                assert_eq!(monitor.is_offline().await?, is_offline, "{when}");
            }
        }
    }
    Ok(())
}

/// A series that never met the criteria of the problem holds nothing, however near it is.
#[tokio::test]
async fn a_monitor_waits_for_no_other_series_than_those_its_status_is_from() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    for watches in [Watches::Disks, Watches::Hosts] {
        let monitor = Watched::by(&pool, watches, &pair(watches)).await?;
        monitor
            .finds(&[("/data", 96), ("/", 85), ("/var", 95)])
            .await?;
        for (found, is_offline) in [
            // One of the two is back, the other waits.
            (vec![("/data", 60), ("/", 85), ("/var", 89)], true),
            // It is gone, while others are still there: nobody waits for it.
            (vec![("/data", 60), ("/", 85)], false),
            (vec![("/data", 92), ("/", 85)], true),
            // A check that read none says nothing of them.
            (vec![], true),
            (vec![("/data", 89), ("/", 20)], true),
            (vec![("/data", 81), ("/", 85)], false),
        ] {
            monitor.finds(&found).await?;
            assert_eq!(
                monitor.is_offline().await?,
                is_offline,
                "{watches:?} {found:?}"
            );
        }
    }
    Ok(())
}

/// A server that is killed leaves the next one what it has copied (#18722).
#[tokio::test]
async fn the_next_server_knows_the_series_that_a_status_is_from() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    for watches in [Watches::Disks, Watches::Hosts] {
        let mut monitor = Watched::by(&pool, watches, &pair(watches)).await?;
        monitor.finds(&[("/data", 96), ("/", 85)]).await?;
        let next = LocalCacheBackend::new(100);
        next.take_back(monitor.cache.changed());
        monitor.evaluator = monitor.evaluator.with_cache(Arc::new(next));
        monitor.finds(&[("/data", 89), ("/", 20)]).await?;
        assert!(monitor.is_offline().await?, "{watches:?}");
    }
    Ok(())
}

/// The series behind a status are where Node kept them, and as Node wrote them.
#[tokio::test]
async fn what_node_kept_of_a_status_is_read_after_the_upgrade() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let monitor = Watched::by(&pool, Watches::Disks, &pair(Watches::Disks)).await?;
    monitor.finds(&[("/data", 96), ("/", 20)]).await?;
    let by_node = json!([DATA]).to_string();
    assert_eq!(monitor.cache.get(&monitor.key()).await?, Some(by_node));

    // It is kept as long as it is needed.
    monitor.finds(&[("/data", 60), ("/", 20)]).await?;
    assert!(!monitor.is_offline().await?);
    assert_eq!(monitor.cache.get(&monitor.key()).await?, None);

    // Offline since before the upgrade, with what Node wrote, and with nothing.
    for (kept, is_offline) in [(json!([DATA]), true), (json!([]), false)] {
        let monitor = Watched::by(&pool, Watches::Disks, &pair(Watches::Disks)).await?;
        monitor.finds(&[("/data", 96), ("/", 20)]).await?;
        let week = std::time::Duration::from_secs(7 * 24 * 60 * 60);
        monitor
            .cache
            .set(&monitor.key(), kept.to_string(), week)
            .await?;
        monitor.finds(&[("/data", 89), ("/", 20)]).await?;
        assert_eq!(monitor.is_offline().await?, is_offline, "{kept}");
    }
    Ok(())
}
