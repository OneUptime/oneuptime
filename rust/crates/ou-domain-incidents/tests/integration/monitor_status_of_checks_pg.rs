//! What a monitor's own checks make of its status and its history while incidents open and
//! resolve with them (#16921), with every hook an incident and a status event have: the status is
//! the one the last check decides, and each status event ends where the next one starts.

use super::monitor_holds_pg::World;
use super::state_moves_pg::{fail_next, has_failed};
use chrono::{DateTime, Duration, Utc};
use ou_base_api::InMemoryAuthResolver;
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_domain_core::{CoreDomainConfig, CoreDomainState, PgCoreStore};
use ou_monitor::evaluator::{CoreStatusWriter, Evaluation, PgMonitorEvaluator};
use ou_monitor::grouping::compute_series_fingerprint;
use ou_monitor::records::MonitorRecords;
use ou_workers::executors::monitor_status_follow_up::{
    follow_up_status_change, read_status_change,
};
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// How a monitor is checked, and what brings it back when all is well.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    /// By a probe, with a criteria that good checks meet.
    Probed,
    /// By a probe: good checks meet no criteria, so it goes back to its default status.
    BackToDefault,
    /// Host by host, by what a query finds of each.
    Grouped,
}

const KINDS: [Kind; 3] = [Kind::Probed, Kind::BackToDefault, Kind::Grouped];

/// What a check finds.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Found {
    Good,
    Slow,
    Down,
}

/// A status event: its id, its status, when it starts and ends, why, and the check behind it.
type Event = (
    Uuid,
    Uuid,
    DateTime<Utc>,
    Option<DateTime<Utc>>,
    Option<String>,
    Option<Value>,
);

/// A monitor that is Down, with an incident that resolves itself, or Degraded, or Operational.
struct Checked<'a> {
    world: &'a World,
    kind: Kind,
    id: Uuid,
    probe: Uuid,
    evaluator: PgMonitorEvaluator,
}

impl<'a> Checked<'a> {
    async fn new(world: &'a World, kind: Kind, slow_opens_one: bool) -> TestResult<Self> {
        let filter = |found: Found| match (kind == Kind::Grouped, found) {
            (true, Found::Down) => json!(["Metric Value", "Greater Than", 90]),
            (true, Found::Slow) => json!(["Metric Value", "Greater Than", 70]),
            (true, Found::Good) => json!(["Metric Value", "Less Than Or Equal To", 70]),
            (false, Found::Down) => json!(["Response Status Code", "Greater Than", 499]),
            (false, Found::Slow) => json!(["Response Time (in ms)", "Greater Than", 1000]),
            (false, Found::Good) => json!(["Is Online", "True", null]),
        };
        let criteria = |found: Found, status: Uuid, opens_one: bool| {
            let name = format!("{found:?}");
            let filter = filter(found);
            json!({ "_type": "MonitorCriteriaInstance", "value": {
                "id": name,
                "name": name,
                "filterCondition": "All",
                "filters": [{ "checkOn": filter[0], "filterType": filter[1], "value": filter[2] }],
                "changeMonitorStatus": true,
                "monitorStatusId": status,
                "createIncidents": opens_one,
                "incidents": [{
                    "id": format!("{name}-incident"),
                    "title": name,
                    "description": name,
                    "incidentSeverityId": world.severity,
                    "autoResolveIncident": true,
                }],
            } })
        };
        let mut instances = vec![
            criteria(Found::Down, world.down, true),
            criteria(Found::Slow, world.degraded, slow_opens_one),
        ];
        if kind != Kind::BackToDefault {
            instances.push(criteria(Found::Good, world.operational, false));
        }
        let steps = json!({ "_type": "MonitorSteps", "value": {
            "defaultMonitorStatusId": world.operational,
            "monitorStepsInstanceArray": [{ "_type": "MonitorStep", "value": {
                "id": "step",
                "monitorCriteria": {
                    "_type": "MonitorCriteria",
                    "value": { "monitorCriteriaInstanceArray": instances },
                },
            } }],
        } });
        let id = world.monitor("Shop", world.operational).await?;
        sqlx::query(
            r#"UPDATE "Monitor" SET "monitorType" = $2, "monitorSteps" = $3 WHERE "_id" = $1"#,
        )
        .bind(id)
        .bind(if kind == Kind::Grouped {
            "Metrics"
        } else {
            "Website"
        })
        .bind(steps)
        .execute(&world.pool)
        .await?;
        let probe: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Probe" ("version", "key", "name", "slug", "probeVersion", "isGlobalProbe")
               VALUES (1, $1, 'Probe', $1, '1.0.0', TRUE) RETURNING "_id""#,
        )
        .bind(format!("probe-{}", Uuid::new_v4().simple()))
        .fetch_one(&world.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "MonitorProbe" ("version", "projectId", "probeId", "monitorId", "isEnabled")
               VALUES (1, $1, $2, $3, TRUE)"#,
        )
        .bind(world.project)
        .bind(probe)
        .bind(id)
        .execute(&world.pool)
        .await?;
        let state = CoreDomainState::with_refusing_providers(
            CoreDomainConfig::default(),
            Arc::new(InMemoryAuthResolver::new("monitor-status-of-checks")),
            Arc::new(PgCoreStore::new(world.pool.clone())),
            world.locks.clone(),
            &EnvSource::new(),
        );
        let records =
            MonitorRecords::new(world.pool.clone(), world.service.clone(), &EnvSource::new());
        let evaluator = PgMonitorEvaluator::new(
            world.pool.clone(),
            Arc::new(CoreStatusWriter::new(Arc::new(state))),
            records,
            Arc::new(LocalCacheBackend::new(1_000)),
        );
        Ok(Self {
            world,
            kind,
            id,
            probe,
            evaluator,
        })
    }

    /// Judges a check that finds this.
    async fn check(&self, found: Found) -> TestResult<Evaluation> {
        if self.kind == Kind::Grouped {
            let value = match found {
                Found::Good => 10,
                Found::Slow => 80,
                Found::Down => 95,
            };
            let series = [("web-1", value), ("web-2", 10)].map(|(host, value)| {
                let labels = Map::from_iter([("host".to_string(), json!(host))]);
                json!({
                    "fingerprint": compute_series_fingerprint(&labels),
                    "labels": labels,
                    "aggregatedResults": [{ "data": [{ "value": value }] }],
                })
            });
            let response = json!({
                "monitorId": self.id,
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
            let evaluator = &self.evaluator;
            return Ok(evaluator
                .evaluate_telemetry_response(self.id, None, &response, Utc::now())
                .await?);
        }
        let response = json!({
            "monitorId": self.id,
            "probeId": self.probe,
            "monitorStepId": "step",
            "isOnline": true,
            "responseCode": if found == Found::Down { 500 } else { 200 },
            "responseTimeInMs": if found == Found::Slow { 2000 } else { 100 },
        });
        Ok(self
            .evaluator
            .evaluate_probe_response(&response, Utc::now())
            .await?)
    }

    /// Takes the criteria on slow answers off the monitor, and has it back only once the answers
    /// are quick: a slow one, or a host that is half busy, meets nothing then.
    async fn leave_a_margin(&self) -> TestResult {
        let mut steps: Value =
            sqlx::query_scalar(r#"SELECT "monitorSteps" FROM "Monitor" WHERE "_id" = $1"#)
                .bind(self.id)
                .fetch_one(&self.world.pool)
                .await?;
        let criteria = "/value/monitorStepsInstanceArray/0/value/monitorCriteria/value/monitorCriteriaInstanceArray";
        let criteria = steps.pointer_mut(criteria).and_then(Value::as_array_mut);
        let criteria = criteria.ok_or("the criteria")?;
        criteria.remove(1);
        if self.kind == Kind::Probed {
            criteria[1]["value"]["filters"] = json!([
                { "checkOn": "Response Time (in ms)", "filterType": "Less Than", "value": 1000 },
            ]);
        }
        sqlx::query(r#"UPDATE "Monitor" SET "monitorSteps" = $2 WHERE "_id" = $1"#)
            .bind(self.id)
            .bind(steps)
            .execute(&self.world.pool)
            .await?;
        Ok(())
    }

    async fn open_incidents(&self) -> TestResult<i64> {
        Ok(sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "Incident" i
               JOIN "IncidentMonitor" m ON m."incidentId" = i."_id"
               JOIN "IncidentState" s ON s."_id" = i."currentIncidentStateId"
               WHERE m."monitorId" = $1 AND NOT s."isResolvedState""#,
        )
        .bind(self.id)
        .fetch_one(&self.world.pool)
        .await?)
    }

    /// Has the incident of an outage page a policy.
    async fn page(&self) -> TestResult {
        let policy: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "OnCallDutyPolicy" ("version", "projectId", "name", "slug")
               VALUES (1, $1, 'Shop', gen_random_uuid()::text) RETURNING "_id""#,
        )
        .bind(self.world.project)
        .fetch_one(&self.world.pool)
        .await?;
        let first_criteria = "{value,monitorStepsInstanceArray,0,value,monitorCriteria,value,\
                              monitorCriteriaInstanceArray,0,value,incidents,0,onCallPolicyIds}";
        sqlx::query(
            r#"UPDATE "Monitor" SET "monitorSteps" =
                 jsonb_set("monitorSteps"::jsonb, $2::text[], jsonb_build_array($3::text))
               WHERE "_id" = $1"#,
        )
        .bind(self.id)
        .bind(first_criteria)
        .bind(policy.to_string())
        .execute(&self.world.pool)
        .await?;
        Ok(())
    }

    /// The monitor's incidents, the first opened first: whether each is resolved, and how many
    /// runs of a policy it started.
    async fn incidents(&self) -> TestResult<Vec<(Uuid, bool, i64)>> {
        Ok(sqlx::query_as(
            r#"SELECT i."_id", s."isResolvedState",
                      (SELECT COUNT(*) FROM "OnCallDutyPolicyExecutionLog" run
                       WHERE run."triggeredByIncidentId" = i."_id")
               FROM "Incident" i
               JOIN "IncidentMonitor" m ON m."incidentId" = i."_id"
               JOIN "IncidentState" s ON s."_id" = i."currentIncidentStateId"
               WHERE m."monitorId" = $1 ORDER BY i."createdAt""#,
        )
        .bind(self.id)
        .fetch_all(&self.world.pool)
        .await?)
    }

    /// The monitor's status events in the order they were written, the last of which has not
    /// ended and is in the status the monitor has.
    async fn events(&self) -> TestResult<Vec<Event>> {
        let events: Vec<Event> = sqlx::query_as(
            r#"SELECT "_id", "monitorStatusId", "startsAt", "endsAt", "rootCause", "statusChangeLog"
               FROM "MonitorStatusTimeline" WHERE "monitorId" = $1 AND "deletedAt" IS NULL
               ORDER BY "createdAt""#,
        )
        .bind(self.id)
        .fetch_all(&self.world.pool)
        .await?;
        let still_on: Vec<Uuid> = events
            .iter()
            .filter(|event| event.3.is_none())
            .map(|event| event.0)
            .collect();
        let last = events.last().ok_or("no status event")?;
        assert_eq!(still_on, [last.0], "{:?}: {events:?}", self.kind);
        assert_eq!(last.1, self.world.status_of(self.id).await?, "{events:?}");
        assert!(
            events.iter().all(|event| event.2 <= last.2),
            "{:?}: {events:?}",
            self.kind
        );
        Ok(events)
    }

    /// The same, each of them ending where the next one starts.
    async fn events_in_a_row(&self) -> TestResult<Vec<Event>> {
        let events = self.events().await?;
        for pair in events.windows(2) {
            assert!(pair[0].2 < pair[1].2, "{:?}: {events:?}", self.kind);
            assert_eq!(pair[0].3, Some(pair[1].2), "{:?}: {events:?}", self.kind);
        }
        Ok(events)
    }

    /// What the monitor's activity says of a status event: what happened, and why.
    async fn activity_of(&self, event: Uuid) -> TestResult<(String, String)> {
        let world = self.world;
        let cache = Arc::new(LocalCacheBackend::new(1_000));
        let deps = ExecutorDeps::new(world.pool.clone(), world.service.clone(), cache).with_env(
            EnvSource::from_pairs([("HOST", "ou.test"), ("HTTP_PROTOCOL", "https")]),
        );
        let change = read_status_change(&world.pool, event)
            .await?
            .ok_or("no status event")?;
        let followed_up = follow_up_status_change(&deps, &change).await?;
        assert!(followed_up.feed_item_written);
        Ok(sqlx::query_as(
            r#"SELECT "feedInfoInMarkdown", "moreInformationInMarkdown" FROM "MonitorFeed"
               WHERE "monitorId" = $1 ORDER BY "createdAt" DESC LIMIT 1"#,
        )
        .bind(self.id)
        .fetch_one(&world.pool)
        .await?)
    }
}

/// An outage that ends in slow answers, and then in good ones.
#[tokio::test]
async fn a_monitor_is_operational_again_once_its_checks_are_good() -> TestResult {
    let world = ou_testkit::or_skip!(World::start().await?);
    for kind in KINDS {
        for slow_opens_one in [false, true] {
            let monitor = Checked::new(&world, kind, slow_opens_one).await?;
            let mut causes = Vec::new();
            for (step, (found, status, open, events)) in [
                (Found::Good, world.operational, 0, 1),
                (Found::Down, world.down, 1, 2),
                (Found::Slow, world.degraded, i64::from(slow_opens_one), 3),
                (Found::Good, world.operational, 0, 4),
                (Found::Good, world.operational, 0, 4),
            ]
            .into_iter()
            .enumerate()
            {
                let of = format!("{kind:?}, {slow_opens_one}, check {step} ({found:?})");
                let evaluation = monitor.check(found).await?;
                let written = monitor.events_in_a_row().await?;
                assert_eq!(written.len(), events, "{of}: {written:?}");
                assert_eq!(world.status_of(monitor.id).await?, status, "{of}");
                assert_eq!(monitor.open_incidents().await?, open, "{of}");
                if evaluation.status_changed_to.is_some() {
                    assert_eq!(evaluation.status_changed_to, Some(status.to_string()));
                    causes.push(evaluation.root_cause);
                }
            }

            // Each keeps why it is, and the check that says so.
            let events = monitor.events().await?;
            assert_eq!(causes.len(), 3, "{causes:?}");
            for (event, cause) in events[1..].iter().zip(causes) {
                let cause = cause.unwrap_or("No monitoring criteria met.".to_string());
                let kept = event.4.as_deref().unwrap_or_default();
                assert!(kept.starts_with(&cause), "{kind:?}: {kept:?} - {cause:?}");
                assert!(event.5.is_some(), "{kind:?}: {cause:?}");
            }
        }
    }
    Ok(())
}

/// Between the criteria that takes it down and the one that brings it back a monitor stays down
/// (#17175), also when the incident of the first one is over there: that is what the second one
/// is for, and the status changes once for an outage and not with every check.
#[tokio::test]
async fn a_monitor_between_its_two_criteria_stays_down_when_its_incident_resolves() -> TestResult {
    let world = ou_testkit::or_skip!(World::start().await?);
    for kind in [Kind::Probed, Kind::Grouped] {
        let monitor = Checked::new(&world, kind, false).await?;
        monitor.leave_a_margin().await?;
        for (found, status, incidents) in [
            (Found::Down, world.down, 1),
            (Found::Slow, world.down, 0),
            (Found::Down, world.down, 1),
            (Found::Slow, world.down, 0),
            (Found::Good, world.operational, 0),
            (Found::Slow, world.operational, 0),
        ] {
            monitor.check(found).await?;
            assert_eq!(
                (
                    world.status_of(monitor.id).await?,
                    monitor.open_incidents().await?
                ),
                (status, incidents),
                "{kind:?}: {found:?}"
            );
        }
        let events = monitor.events().await?;
        let statuses: Vec<Uuid> = events.iter().map(|event| event.1).collect();
        assert_eq!(
            statuses,
            [world.operational, world.down, world.operational],
            "{kind:?}: {events:?}"
        );
    }
    Ok(())
}

/// An outage that ends in good answers at once: why and by which check is known of its end too.
#[tokio::test]
async fn a_recovery_says_why_in_the_activity_of_the_monitor() -> TestResult {
    let world = ou_testkit::or_skip!(World::start().await?);
    for kind in KINDS {
        let monitor = Checked::new(&world, kind, false).await?;
        monitor.check(Found::Down).await?;
        let evaluation = monitor.check(Found::Good).await?;
        assert_eq!(evaluation.incidents_resolved.len(), 1, "{kind:?}");
        let events = monitor.events_in_a_row().await?;
        assert_eq!(events.len(), 3, "{kind:?}: {events:?}");
        let recovery = events.last().ok_or("no recovery")?;
        assert_eq!(recovery.1, world.operational, "{kind:?}");
        assert!(recovery.5.is_some(), "{kind:?}");
        let cause = recovery.4.as_deref().unwrap_or_default().trim();
        assert!(!cause.is_empty(), "{kind:?}");
        let (what, why) = monitor.activity_of(recovery.0).await?;
        assert!(what.contains("Operational"), "{what}");
        let first_line = cause.lines().next().unwrap_or_default();
        assert!(why.contains(first_line), "{why}");
    }
    Ok(())
}

/// A monitor whose events an earlier version left out of order: Degraded, written after
/// Operational, starts before it. The next good check brings it back - also when the daily
/// repair of status events has ended the one that was still on.
#[tokio::test]
async fn a_monitor_left_degraded_recovers_with_its_next_good_check() -> TestResult {
    let world = ou_testkit::or_skip!(World::start().await?);
    for kind in KINDS {
        for is_repaired in [false, true] {
            let monitor = Checked::new(&world, kind, false).await?;
            sqlx::query(r#"DELETE FROM "MonitorStatusTimeline" WHERE "monitorId" = $1"#)
                .bind(monitor.id)
                .execute(&world.pool)
                .await?;
            let an_hour_ago = Utc::now() - Duration::hours(1);
            let at = |ms: i64| an_hour_ago + Duration::milliseconds(ms);
            for (status, starts_at, ends_at) in [
                (world.operational, at(3_242), Some(at(22_537))),
                (world.down, at(22_537), Some(at(31_093))),
                (world.operational, at(31_093), Some(at(30_569))),
                (world.degraded, at(30_569), is_repaired.then(|| at(31_093))),
            ] {
                sqlx::query(
                    r#"INSERT INTO "MonitorStatusTimeline"
                         ("version", "projectId", "monitorId", "monitorStatusId", "startsAt", "endsAt")
                       VALUES (1, $1, $2, $3, $4, $5)"#,
                )
                .bind(world.project)
                .bind(monitor.id)
                .bind(status)
                .bind(starts_at)
                .bind(ends_at)
                .execute(&world.pool)
                .await?;
            }
            sqlx::query(r#"UPDATE "Monitor" SET "currentMonitorStatusId" = $2 WHERE "_id" = $1"#)
                .bind(monitor.id)
                .bind(world.degraded)
                .execute(&world.pool)
                .await?;

            let of = format!("{kind:?}, repaired: {is_repaired}");
            for events in [5, 5] {
                monitor.check(Found::Good).await?;
                assert_eq!(
                    world.status_of(monitor.id).await?,
                    world.operational,
                    "{of}"
                );
                assert_eq!(monitor.events().await?.len(), events, "{of}");
            }
            monitor.check(Found::Down).await?;
            monitor.check(Found::Good).await?;
            let events = monitor.events().await?;
            assert_eq!(events.len(), 7, "{of}: {events:?}");
            assert_eq!(events[6].1, world.operational, "{of}");
        }
    }
    Ok(())
}

/// An incident that PostgreSQL did not let a good check resolve, and one that an earlier version
/// left open while its timeline says "Resolved" (#17760). The next good check resolves it, and the
/// next outage opens an incident of its own, which pages.
#[tokio::test]
async fn an_incident_that_stayed_open_is_resolved_by_the_next_check() -> TestResult {
    let world = ou_testkit::or_skip!(World::start().await?);
    for kind in KINDS {
        for was_left_so in [false, true] {
            let of = format!("{kind:?}, by an earlier version: {was_left_so}");
            let monitor = Checked::new(&world, kind, false).await?;
            monitor.page().await?;
            monitor.check(Found::Down).await?;
            let opened = monitor.incidents().await?;
            let [(first, false, 1)] = opened[..] else {
                return Err(format!("{of}: {opened:?}").into());
            };
            if was_left_so {
                sqlx::query(
                    r#"INSERT INTO "IncidentStateTimeline"
                         ("version", "projectId", "incidentId", "incidentStateId", "startsAt")
                       SELECT 1, "projectId", $1, "_id", now() FROM "IncidentState"
                       WHERE "projectId" = $2 AND "isResolvedState""#,
                )
                .bind(first)
                .bind(world.project)
                .execute(&world.pool)
                .await?;
            } else {
                let its_state =
                    r#"OLD."currentIncidentStateId" IS DISTINCT FROM NEW."currentIncidentStateId""#;
                fail_next(&world.pool, "Incident", "UPDATE", its_state).await?;
                let failed = monitor.check(Found::Good).await;
                assert!(failed.is_err() && has_failed(&world.pool).await?, "{of}");
            }
            assert_eq!(monitor.incidents().await?, opened, "{of}");

            let resolved = monitor.check(Found::Good).await?;
            assert_eq!(resolved.incidents_resolved, [first], "{of}");
            assert_eq!(monitor.incidents().await?, [(first, true, 1)], "{of}");
            monitor.check(Found::Down).await?;
            let incidents = monitor.incidents().await?;
            assert!(
                matches!(incidents[..], [(_, true, 1), (_, false, 1)]),
                "{of}: {incidents:?}"
            );
        }
    }
    Ok(())
}
