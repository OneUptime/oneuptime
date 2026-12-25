//! A monitor judged series by series - by host, by pod, by port - from its check to its records
//! in PostgreSQL (issue #16965): whoever is on call is told of every series that
//! breaches, also when hundreds do at once, and a record stays open for as long as a series it
//! speaks for does.

use super::records::{now, records_on, seed_monitor, seed_project, Node, StandIns, Statuses};
use super::wave3_monitor_turn2::RecordingLogWriter;
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::testing::fresh_pool;
use ou_monitor::evaluator::{Evaluation, PgMonitorEvaluator};
use ou_monitor::grouping::compute_series_fingerprint;
use ou_monitor::records::RecordKind;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::error::Error;
use std::ops::RangeInclusive;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error>>;

pub(super) const KINDS: [RecordKind; 2] = [RecordKind::Incident, RecordKind::Alert];

/// A monitor of the project of Node's fixture, which is online to begin with.
pub(super) struct Fleet {
    pool: PgPool,
    pub(super) monitor_id: Uuid,
    pub(super) stand_ins: Arc<StandIns>,
    statuses: Arc<Statuses>,
    pub(super) evaluator: PgMonitorEvaluator,
}

impl Fleet {
    /// The monitor of `monitor_type` with these criteria.
    pub(super) async fn watched_by(
        pool: PgPool,
        node: &Node,
        monitor_type: &str,
        criteria: &[Value],
    ) -> Result<Self, Box<dyn Error>> {
        seed_project(&pool, node, node.scenario("offline-opens")?).await?;
        let online = node.id("online")?;
        let criteria: Vec<&Map<String, Value>> =
            criteria.iter().filter_map(Value::as_object).collect();
        let steps = node.steps_with(&criteria, Some(json!(online)));
        let monitor_id = Uuid::new_v4();
        seed_monitor(&pool, node, monitor_id, "Fleet", &steps, online).await?;
        sqlx::query(r#"UPDATE "Monitor" SET "monitorType" = $2 WHERE "_id" = $1"#)
            .bind(monitor_id)
            .bind(monitor_type)
            .execute(&pool)
            .await?;
        let stand_ins = StandIns::new(&pool);
        let statuses = Statuses::at(online);
        let evaluator = PgMonitorEvaluator::new(
            pool.clone(),
            statuses.clone(),
            records_on(&pool, &stand_ins, &EnvSource::new())?,
            Arc::new(LocalCacheBackend::new(100)),
        );
        Ok(Self {
            pool,
            monitor_id,
            stand_ins,
            statuses,
            evaluator,
        })
    }

    /// Judges what a metric query found of each host.
    async fn check(
        &self,
        hosts: impl IntoIterator<Item = (String, u32)>,
    ) -> Result<Evaluation, Box<dyn Error>> {
        let series: Vec<Value> = hosts
            .into_iter()
            .map(|(host, value)| {
                let labels = Map::from_iter([("host".to_string(), json!(host))]);
                json!({
                    "fingerprint": compute_series_fingerprint(&labels),
                    "labels": labels,
                    "aggregatedResults": [{ "data": [{ "value": value }] }]
                })
            })
            .collect();
        let found = json!({
            "monitorId": self.monitor_id,
            "metricViewConfig": {
                "queryConfigs": [{
                    "metricAliasData": { "metricVariable": "a" },
                    "metricQueryData": { "filterData": { "metricName": "host.cpu" } }
                }],
                "formulaConfigs": []
            },
            "metricResult": [{ "data": [] }],
            "seriesBreakdown": series
        });
        let evaluation = self
            .evaluator
            .evaluate_telemetry_response(self.monitor_id, None, &found, now()?)
            .await?;
        Ok(evaluation)
    }

    /// Judges a request that says of each host whether it is firing.
    async fn request(
        &self,
        hosts: impl IntoIterator<Item = (String, bool)>,
    ) -> Result<Evaluation, Box<dyn Error>> {
        let alerts: Vec<Value> = hosts
            .into_iter()
            .map(|(host, is_firing)| {
                json!({ "host": host, "status": if is_firing { "firing" } else { "resolved" } })
            })
            .collect();
        let request = json!({
            "monitorId": self.monitor_id,
            "incomingRequestReceivedAt": now()?.to_rfc3339(),
            "requestBody": { "alerts": alerts }
        });
        let evaluation = self
            .evaluator
            .evaluate_incoming_request(&request, None, now()?)
            .await?;
        Ok(evaluation)
    }

    /// The titles of the monitor's records of `kind` that are not resolved.
    pub(super) async fn open(&self, kind: RecordKind) -> Result<Vec<String>, Box<dyn Error>> {
        let (table, state) = (kind.table(), kind.current_state_column());
        let titles = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT r."title" FROM "{table}" r JOIN "{table}State" s ON s."_id" = r."{state}"
               WHERE NOT s."isResolvedState" ORDER BY r."title""#
        )))
        .fetch_all(&self.pool)
        .await?;
        Ok(titles)
    }

    /// The series the one record of `kind` that speaks for many stands for.
    async fn stands_for(&self, kind: RecordKind) -> Result<Vec<String>, Box<dyn Error>> {
        let series: Value = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "rolledUpSeriesFingerprints" FROM "{}"
               WHERE "rolledUpSeriesFingerprints" IS NOT NULL"#,
            kind.table()
        )))
        .fetch_one(&self.pool)
        .await?;
        Ok(serde_json::from_value(series)?)
    }

    /// Why the last record of `kind` to resolve did.
    pub(super) fn last_resolved_because(&self, kind: RecordKind) -> Option<String> {
        let timelines = self.stand_ins.handed(kind.timeline_table());
        let why = timelines.last()?.data.get("rootCause")?;
        why.as_str().map(str::to_string)
    }
}

/// How many records an evaluation opened and resolved: incidents, then alerts.
pub(super) fn opened_and_resolved(evaluation: &Evaluation) -> [(usize, usize); 2] {
    [
        (
            evaluation.incidents_opened.len(),
            evaluation.incidents_resolved.len(),
        ),
        (
            evaluation.alerts_opened.len(),
            evaluation.alerts_resolved.len(),
        ),
    ]
}

fn host(number: usize) -> String {
    format!("host-{number:03}")
}

/// Hosts by their numbers, each with the same value.
fn hosts(numbers: RangeInclusive<usize>, value: u32) -> impl Iterator<Item = (String, u32)> {
    numbers.map(move |number| (host(number), value))
}

/// The fingerprints of hosts by their numbers.
fn fingerprints(numbers: RangeInclusive<usize>) -> Vec<String> {
    numbers
        .map(|number| {
            compute_series_fingerprint(&Map::from_iter([("host".to_string(), json!(host(number)))]))
        })
        .collect()
}

/// A criteria met by each host whose value is above `limit`, which opens an incident and an
/// alert for it and takes the monitor offline.
fn above(node: &Node, name: &str, limit: u32) -> Result<Value, Box<dyn Error>> {
    let title = format!("{} on {{{{host}}}}", name.to_lowercase());
    Ok(json!({
        "id": name,
        "name": name,
        "filterCondition": "All",
        "filters": [{ "checkOn": "Metric Value", "filterType": "Greater Than", "value": limit }],
        "changeMonitorStatus": true,
        "monitorStatusId": node.id("offline")?,
        "createIncidents": true,
        "incidents": [{
            "id": format!("{name}-incident"),
            "title": title,
            "description": "Look at {{host}}.",
            "incidentSeverityId": node.id("sevHigh")?,
            "autoResolveIncident": true
        }],
        "createAlerts": true,
        "alerts": [{
            "id": format!("{name}-alert"),
            "title": title,
            "description": "Look at {{host}}.",
            "alertSeverityId": node.id("aSevHigh")?,
            "autoResolveAlert": true
        }]
    }))
}

/// Issue #16965: only the first hundred hosts were judged.
#[tokio::test]
async fn the_last_host_of_a_large_fleet_has_its_incident() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let node = Node::load()?;
    let hot = above(&node, "Hot", 90)?;
    let fleet = Fleet::watched_by(pool, &node, "Metrics", &[hot]).await?;

    let found = hosts(1..=159, 10).chain(hosts(160..=160, 95));
    let evaluation = fleet.check(found).await?;
    assert_eq!(opened_and_resolved(&evaluation), [(1, 0), (1, 0)]);
    assert_eq!(
        evaluation.status_changed_to,
        Some(node.id("offline")?.to_string())
    );
    for kind in KINDS {
        assert_eq!(fleet.open(kind).await?, ["hot on host-160"]);
    }

    let evaluation = fleet.check(hosts(1..=160, 10)).await?;
    assert_eq!(opened_and_resolved(&evaluation), [(0, 1), (0, 1)]);
    assert_eq!(
        evaluation.status_changed_to,
        Some(node.id("online")?.to_string())
    );
    Ok(())
}

/// Issue #16965: with a hundred new hosts before it, a host that was still hot was no longer
/// judged, and its incident resolved.
#[tokio::test]
async fn an_incident_stays_open_when_the_fleet_grows_past_its_host() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let node = Node::load()?;
    let hot = above(&node, "Hot", 90)?;
    let fleet = Fleet::watched_by(pool, &node, "Metrics", &[hot]).await?;
    let last = || hosts(500..=500, 95);

    let evaluation = fleet.check(hosts(1..=60, 10).chain(last())).await?;
    assert_eq!(opened_and_resolved(&evaluation), [(1, 0), (1, 0)]);
    let evaluation = fleet.check(hosts(1..=160, 10).chain(last())).await?;
    assert_eq!(opened_and_resolved(&evaluation), [(0, 0), (0, 0)]);
    assert_eq!(evaluation.status_changed_to, None);
    for kind in KINDS {
        assert_eq!(fleet.open(kind).await?, ["hot on host-500"]);
    }
    Ok(())
}

/// Issue #16965: a zone that goes down opens fifty records and one for all the others, which
/// resolves with the last of them.
#[tokio::test]
async fn hundreds_of_series_at_once_open_fifty_records_and_one_for_the_rest() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let node = Node::load()?;
    let hot = above(&node, "Hot", 90)?;
    let fleet = Fleet::watched_by(pool, &node, "Metrics", &[hot]).await?;

    let evaluation = fleet.check(hosts(1..=160, 95)).await?;
    assert_eq!(opened_and_resolved(&evaluation), [(51, 0), (51, 0)]);
    for kind in KINDS {
        let opened = fleet.stand_ins.handed(kind.table());
        let titles: Vec<&str> = opened
            .iter()
            .filter_map(|record| record.data.get("title").and_then(Value::as_str))
            .collect();
        let expected: Vec<String> = (1..=50)
            .map(|number| format!("hot on {}", host(number)))
            .chain(["Hot - 110 more series".to_string()])
            .collect();
        assert_eq!(titles, expected);
        assert_eq!(fleet.stands_for(kind).await?, fingerprints(51..=160));

        let of_the_rest = &opened.last().ok_or("a record of the rest")?.data;
        let text = |key: &str| of_the_rest.get(key).and_then(Value::as_str).unwrap_or("");
        let description = text("description");
        let noun = kind.table().to_lowercase();
        assert!(
            description.contains(&format!(
                "opens at most 50 {noun}s of this criteria at once"
            )),
            "{description}"
        );
        // A hundred of them by name.
        let named = |number: usize| description.contains(&host(number));
        assert!(!named(50) && named(51) && named(150) && !named(151));
        assert!(description.contains("and 10 more"), "{description}");
        assert!(description.contains("Look at host-051."), "{description}");
        let root_cause = text("rootCause");
        assert!(
            root_cause.starts_with("110 more series met this criteria. The first of them"),
            "{root_cause}"
        );
        // It is about no host in particular.
        let fingerprint = text("seriesFingerprint");
        assert!(fingerprint.starts_with("series-rollup:"), "{fingerprint}");
    }

    // Still down: nothing opens again. One more host has a record of its own.
    let evaluation = fleet.check(hosts(1..=160, 95)).await?;
    assert_eq!(opened_and_resolved(&evaluation), [(0, 0), (0, 0)]);
    let evaluation = fleet.check(hosts(1..=161, 95)).await?;
    assert_eq!(opened_and_resolved(&evaluation), [(1, 0), (1, 0)]);

    // All but one of the hosts it stands for recover: it stays open, and what it stands for is
    // what it stood for when it opened.
    let found = hosts(1..=159, 10).chain(hosts(160..=160, 95));
    let evaluation = fleet.check(found).await?;
    assert_eq!(opened_and_resolved(&evaluation), [(0, 51), (0, 51)]);
    for kind in KINDS {
        assert_eq!(fleet.open(kind).await?, ["Hot - 110 more series"]);
        assert_eq!(fleet.stands_for(kind).await?.len(), 110);
    }

    let evaluation = fleet.check(hosts(1..=161, 10)).await?;
    assert_eq!(opened_and_resolved(&evaluation), [(0, 1), (0, 1)]);
    for kind in KINDS {
        let why = fleet.last_resolved_because(kind).ok_or("a root cause")?;
        let expected = "None of the 110 series it stood for satisfies criteria \"Hot\" any more.";
        assert!(why.ends_with(expected), "{why}");
        assert!(fleet.open(kind).await?.is_empty());
    }
    Ok(())
}

/// The check of a large fleet is megabytes long. The log and the status timeline of its monitor,
/// and the record that stands for the hosts past the limit, keep a part of it, with the hosts they
/// are about. The record of one host keeps that host.
#[tokio::test]
async fn what_is_kept_of_a_check_does_not_grow_with_the_fleet() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let node = Node::load()?;
    let hot = above(&node, "Hot", 90)?;
    let mut fleet = Fleet::watched_by(pool, &node, "Metrics", &[hot]).await?;
    let log = RecordingLogWriter::default();
    fleet.evaluator = fleet
        .evaluator
        .with_monitor_log_writer(Arc::new(log.clone()));

    // How many hosts are kept of a check, the first of them, and how many it had.
    let kept_of = |check: &Value| -> Result<(usize, Value, Value), Box<dyn Error>> {
        let size = check.to_string().len();
        assert!(size <= 256 * 1024, "{size}");
        let hosts = check["seriesBreakdown"].as_array().ok_or("no hosts")?;
        let count = match check.get("evidenceScope") {
            Some(scope) => scope["seriesInEvaluation"].clone(),
            None => check["loggedSeries"]["seriesInEvaluation"].clone(),
        };
        let first = hosts.first().ok_or("no host")?["labels"]["host"].clone();
        Ok((hosts.len(), first, count))
    };

    let found = hosts(1..=2940, 10).chain(hosts(2941..=3000, 95));
    let evaluation = fleet.check(found).await?;
    assert_eq!(opened_and_resolved(&evaluation), [(51, 0), (51, 0)]);
    let changes = fleet.statuses.changes();
    let change = changes.first().ok_or("a change of the status")?;
    let logged = log.rows.lock().pop().ok_or("an entry in the log")?;
    let logged: Value = serde_json::from_str(logged["logBody"].as_str().ok_or("its text")?)?;
    for check in [
        change.status_change_log.as_ref().ok_or("its check")?,
        &logged,
    ] {
        let (kept, first, count) = kept_of(check)?;
        assert_eq!((first, count), (json!("host-2941"), json!(3000)));
        assert!((500..2000).contains(&kept), "{kept}");
        assert_eq!(check["isEvidenceTruncated"], true);
    }

    let evaluation = fleet.check(hosts(1..=3000, 10)).await?;
    assert_eq!(opened_and_resolved(&evaluation), [(0, 51), (0, 51)]);
    for kind in KINDS {
        for (table, log) in [
            (kind.table(), "createdStateLog"),
            (kind.timeline_table(), "stateChangeLog"),
        ] {
            let handed = fleet.stand_ins.handed(table);
            let checks = handed.iter().filter_map(|row| row.data.get(log));
            let (of_one, of_many): (Vec<&Value>, Vec<&Value>) =
                checks.partition(|check| check.get("evidenceScope").is_some());
            assert_eq!((of_one.len(), of_many.len()), (50, 1), "{table}");
            for check in of_one {
                let (kept, _, count) = kept_of(check)?;
                assert_eq!((kept, count), (1, json!(3000)), "{table}");
            }
            let (kept, first, count) = kept_of(of_many[0])?;
            assert_eq!((first, count), (json!("host-2991"), json!(3000)), "{table}");
            assert!((500..2000).contains(&kept), "{table}: {kept}");
        }
    }
    Ok(())
}

/// Issue #16965: a series that meets several criteria of one measurement gets one record, from
/// the first of them that opens any, and keeps the one it has while it meets that criteria.
#[tokio::test]
async fn a_criteria_that_opens_nothing_does_not_keep_a_series_from_its_record() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let node = Node::load()?;
    let mut down = above(&node, "Down", 90)?;
    down["createIncidents"] = json!(false);
    down["createAlerts"] = json!(false);
    let mut hot = above(&node, "Hot", 90)?;
    let mut warm = above(&node, "Warm", 70)?;
    for criteria in [&mut hot, &mut warm] {
        criteria["changeMonitorStatus"] = json!(false);
    }
    // Only an alert for the warm ones.
    warm["createIncidents"] = json!(false);
    let fleet = Fleet::watched_by(pool, &node, "Metrics", &[down, hot, warm]).await?;

    let evaluation = fleet.check(hosts(1..=1, 95)).await?;
    assert_eq!(
        evaluation.status_changed_to,
        Some(node.id("offline")?.to_string())
    );
    assert_eq!(opened_and_resolved(&evaluation), [(1, 0), (1, 0)]);
    for kind in KINDS {
        assert_eq!(fleet.open(kind).await?, ["hot on host-001"]);
    }

    // Cooler: the record of the higher band resolves, and the lower one opens its own.
    let evaluation = fleet.check(hosts(1..=1, 80)).await?;
    assert_eq!(opened_and_resolved(&evaluation), [(0, 1), (1, 1)]);
    assert_eq!(fleet.open(RecordKind::Alert).await?, ["warm on host-001"]);
    assert!(fleet.open(RecordKind::Incident).await?.is_empty());

    // Hotter again: it still is above 70, so that alert is not over.
    let evaluation = fleet.check(hosts(1..=1, 95)).await?;
    assert_eq!(opened_and_resolved(&evaluation), [(1, 0), (1, 0)]);
    assert_eq!(
        fleet.open(RecordKind::Alert).await?,
        ["hot on host-001", "warm on host-001"]
    );
    // Offline, back while only "Warm" is met, which sets no status, and offline again
    // (`MonitorResource.setStatusOfCheck`).
    let statuses: Vec<String> = fleet
        .statuses
        .changes()
        .into_iter()
        .map(|change| change.monitor_status_id)
        .collect();
    let (online, offline) = (node.id("online")?, node.id("offline")?);
    assert_eq!(
        statuses,
        [offline, online, offline].map(|status| status.to_string())
    );
    Ok(())
}

/// Issue #16965: a request that names more hosts than an evaluation opens records for, and the
/// requests that say they recovered, some at a time.
#[tokio::test]
async fn a_record_of_many_values_of_a_request_resolves_with_the_last_of_them() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let node = Node::load()?;
    let mut firing = above(&node, "Firing", 0)?;
    firing["filters"] = json!([{
        "checkOn": "Request Body",
        "filterType": "Contains",
        "value": "alerts"
    }]);
    firing["incidentGrouping"] = json!({
        "groupByJSONPath": "requestBody.alerts[*].host",
        "resolvedWhenJSONPath": "requestBody.alerts[*].status",
        "resolvedWhenValue": "resolved"
    });
    let fleet = Fleet::watched_by(pool, &node, "Incoming Request", &[firing]).await?;
    let say = |numbers: RangeInclusive<usize>, is_firing: bool| {
        numbers.map(move |number| (host(number), is_firing))
    };

    let evaluation = fleet.request(say(1..=60, true)).await?;
    assert_eq!(opened_and_resolved(&evaluation), [(51, 0), (51, 0)]);
    for kind in KINDS {
        assert_eq!(fleet.stands_for(kind).await?, fingerprints(51..=60));
        let open = fleet.open(kind).await?;
        assert_eq!(
            open.first().map(String::as_str),
            Some("Firing - 10 more series")
        );
    }
    // The same request again opens nothing.
    let evaluation = fleet.request(say(1..=60, true)).await?;
    assert_eq!(opened_and_resolved(&evaluation), [(0, 0), (0, 0)]);

    // Six of the ten recovered, and one of those with a record of their own. The others say
    // nothing: that is no recovery.
    let recovered = say(50..=50, false).chain(say(51..=56, false));
    let evaluation = fleet.request(recovered).await?;
    assert_eq!(opened_and_resolved(&evaluation), [(0, 1), (0, 1)]);
    for kind in KINDS {
        assert_eq!(fleet.stands_for(kind).await?, fingerprints(57..=60));
        assert_eq!(fleet.open(kind).await?.len(), 50);
    }
    // One of them fires again: it is not among what the record stands for any more.
    let evaluation = fleet.request(say(51..=51, true)).await?;
    assert_eq!(opened_and_resolved(&evaluation), [(1, 0), (1, 0)]);

    let evaluation = fleet.request(say(57..=60, false)).await?;
    assert_eq!(opened_and_resolved(&evaluation), [(0, 1), (0, 1)]);
    for kind in KINDS {
        let open = fleet.open(kind).await?;
        assert_eq!(open.len(), 50);
        assert!(!open.iter().any(|title| title.contains("more series")));
    }
    Ok(())
}
