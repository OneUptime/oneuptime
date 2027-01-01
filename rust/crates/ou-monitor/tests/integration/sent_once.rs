//! What is sent to a monitor comes once: a request, an email and an SNMP trap. When PostgreSQL
//! does not take the incident or the alert that one opens, both are opened once it does, and one
//! that cannot be judged for now is judged then (#17754). On PostgreSQL, by the jobs of a server.

use crate::complete_monitoring::{records_on, seed_monitor, single_criteria_steps, statuses_in};
use crate::large_steps::add_small_objects;
use crate::snmp_traps::{Network, TestError, TestResult};
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::{DistributedLock, LocalCacheBackend, LockLease};
use ou_domain_core::MonitorStore;
use ou_jobs::PgJobQueue;
use ou_monitor::criteria_types::monitor_type;
use ou_monitor::evaluator::{
    evaluation_lock_key, CoreStatusWriter, EvaluationError, MonitorStatusWriter,
    PgMonitorEvaluator, StatusChange, StatusWrite,
};
use ou_monitor::incoming_jobs::{
    IncomingRequestJob, IncomingRequestPendingJob, PgMonitorIngestQueueSink,
};
use ou_monitor::incoming_request::INCOMING_REQUEST;
use ou_monitor::incoming_request_stores::{IncomingRequestPendingStore, PendingRequestLimits};
use ou_monitor::incoming_secrets::SecretGate;
use ou_monitor::ingest_jobs::{
    incoming_request_pending_job, ingest_job, jobs, register, IngestJob, QUEUE,
};
use ou_monitor::leave_no_room;
use ou_monitor::monitor_keys::{KeySecrets, MonitorKeys};
use ou_monitor::monitor_log::{MonitorLogRecord, MonitorLogWriter};
use ou_monitor::snmp_trap_queue::{
    traps_by_sender, WaitingSnmpTraps, MAX_WAITING_TRAPS_PER_SENDER, SNMP_TRAP_LISTS_QUEUE,
};
use ou_monitor::telemetry_monitor::extra_ingest_jobs::INCOMING_EMAIL_INGEST;
use ou_monitor::telemetry_monitor::IncomingEmailIngestJob;
use ou_monitor::waiting_messages::WaitingMessages;
use ou_monitor::waiting_records::WaitingRecords;
use ou_workers::execution::{InMemoryCronLeaseStore, InMemoryProcessRegistry, InMemoryRunRecorder};
use ou_workers::executors::monitors::NOT_OPENED_JOB_NAME;
use ou_workers::owner_dispatch::{InMemoryOwnerProbeRunner, OwnerNotificationDispatcher};
use ou_workers::{PgQueueBackend, WorkerConfig, WorkerRuntime};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// PostgreSQL has no connection left: an error that passes.
const TOO_MANY_CONNECTIONS: &str = "53300";
/// A text is too long for its column: the same row is refused however often it is sent.
const TOO_LONG: &str = "22001";

const LINK_DOWN: &str = "1.3.6.1.6.3.1.1.5.3";
const LINK_UP: &str = "1.3.6.1.6.3.1.1.5.4";

/// The queues of what waits, besides the monitors' own.
const LISTS: [&str; 3] = [
    SNMP_TRAP_LISTS_QUEUE,
    "monitor-waiting-message",
    "monitor-waiting-record",
];

/// How something is sent to a monitor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sent {
    /// By a request that has a job of its own.
    Request,
    /// By a request that is kept with the others of its monitor.
    KeptRequest,
    Email,
    Trap,
}

const ALL_WAYS: [Sent; 4] = [Sent::Request, Sent::KeptRequest, Sent::Email, Sent::Trap];

/// Writes the monitors' statuses. PostgreSQL is away for the next `away_for` of them.
struct Statuses {
    inner: CoreStatusWriter,
    away_for: AtomicUsize,
}

#[async_trait]
impl MonitorStatusWriter for Statuses {
    async fn current_status(&self, monitor_id: &str) -> Result<Option<String>, EvaluationError> {
        self.inner.current_status(monitor_id).await
    }

    async fn last_status(&self, monitor_id: &str) -> Result<Option<String>, EvaluationError> {
        self.inner.last_status(monitor_id).await
    }

    async fn change_status(&self, change: StatusChange) -> Result<StatusWrite, EvaluationError> {
        let one_less = |left: usize| left.checked_sub(1);
        let is_away = self
            .away_for
            .try_update(Ordering::SeqCst, Ordering::SeqCst, one_less);
        if is_away.is_ok() {
            return Err(EvaluationError::Database(sqlx::Error::PoolTimedOut));
        }
        self.inner.change_status(change).await
    }
}

/// Keeps what is written to the monitors' logs.
#[derive(Debug, Default)]
struct Logs(Mutex<Vec<Value>>);

#[async_trait]
impl MonitorLogWriter for Logs {
    async fn write_log(&self, record: &MonitorLogRecord) -> Result<(), String> {
        self.0.lock().push(record.to_clickhouse_row());
        Ok(())
    }
}

/// A project whose monitors open an incident and an alert, each paging an on-call policy, for
/// what is sent to them, and the jobs of its server.
struct World {
    network: Network,
    statuses: Arc<Statuses>,
    logs: Arc<Logs>,
    lock: Arc<LocalCacheBackend>,
    kept_requests: IncomingRequestPendingStore,
    runtime: WorkerRuntime,
    policy: Uuid,
}

impl World {
    async fn open() -> Result<Option<Self>, TestError> {
        let lock = Arc::new(LocalCacheBackend::new(1000));
        let Some(network) = Network::open_with(lock.clone()).await? else {
            return Ok(None);
        };
        let pool = network.pool.clone();
        let statuses = Arc::new(Statuses {
            inner: statuses_in(&network.store),
            away_for: AtomicUsize::new(0),
        });
        let logs = Arc::new(Logs::default());
        let queue = PgJobQueue::new(pool.clone());
        let evaluator = PgMonitorEvaluator::new(
            pool.clone(),
            statuses.clone(),
            records_on(&pool)?.with_waiting_records(queue),
            lock.clone(),
        )
        .with_monitor_log_writer(logs.clone());

        let secrets = KeySecrets::new("test-secret", None);
        let keys = MonitorKeys::new(pool.clone(), secrets.clone());
        let gate = SecretGate::new(pool.clone(), secrets, None);
        let requests = IncomingRequestJob::new(evaluator.clone(), keys.clone(), gate);
        let kept_requests =
            IncomingRequestPendingStore::postgres(pool.clone(), PendingRequestLimits::default());
        let kept = IncomingRequestPendingJob::new(
            pool.clone(),
            requests.clone(),
            kept_requests.clone(),
            Arc::new(PgMonitorIngestQueueSink::new(pool.clone())),
        );
        let requests: Arc<dyn IngestJob> = Arc::new(requests);
        let emails: Arc<dyn IngestJob> =
            Arc::new(IncomingEmailIngestJob::new(evaluator.clone(), keys));

        let backend = PgQueueBackend::new(pool.clone());
        backend.ensure_schema().await?;
        let runtime = WorkerRuntime::new(
            WorkerConfig::from_env(&ou_config::EnvSource::from_pairs([
                ("APP_VERSION", "18.8.0"),
                ("WORKER_QUEUES", "all"),
            ])),
            Arc::new(backend),
            Arc::new(InMemoryCronLeaseStore::new()),
            Arc::new(LocalCacheBackend::new(100)),
            Arc::new(InMemoryProcessRegistry::new()),
            Arc::new(InMemoryRunRecorder::new()),
            Arc::new(OwnerNotificationDispatcher::with_default_jobs(Arc::new(
                InMemoryOwnerProbeRunner::new(),
            ))),
        );
        runtime.open_boot_gate();
        register(
            &runtime,
            &[requests.clone(), Arc::new(kept), emails.clone()],
        );
        WaitingSnmpTraps::new(pool.clone(), None, evaluator.clone()).register(&runtime);
        WaitingMessages::new(pool.clone(), vec![requests, emails]).register(&runtime);
        WaitingRecords::new(evaluator).register(&runtime);

        let policy = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug")
               VALUES ($1, 1, $2, 'Shop', 'shop')"#,
        )
        .bind(policy)
        .bind(network.seeded.project_id)
        .execute(&pool)
        .await?;
        Ok(Some(Self {
            network,
            statuses,
            logs,
            lock,
            kept_requests,
            runtime,
            policy,
        }))
    }

    /// A monitor that goes Offline and opens an incident and an alert when it is told "down", and
    /// is Operational again when it is told "up". What is sent to it goes to its address, which is
    /// beside it: a key, or that of a device.
    async fn monitor(&self, sent: Sent) -> Result<(Uuid, String), TestError> {
        self.monitor_with(sent, |_| {}).await
    }

    /// [`Self::monitor`], after `change` to its criteria "down".
    async fn monitor_with(
        &self,
        sent: Sent,
        change: impl FnOnce(&mut Value),
    ) -> Result<(Uuid, String), TestError> {
        let network = &self.network;
        let is_told = |text: &str, oid: &str| match sent {
            Sent::Request | Sent::KeptRequest => {
                json!([{ "checkOn": "Request Body", "filterType": "Contains", "value": text }])
            }
            Sent::Email => {
                json!([{ "checkOn": "Email Subject", "filterType": "Contains", "value": text }])
            }
            Sent::Trap => json!([{
                "checkOn": "SNMP Trap Received (Trap OID)", "filterType": "Equal To", "value": oid,
            }]),
        };
        let key = Uuid::new_v4();
        let [.., a, b, c] = key.into_bytes();
        let (key, device_address) = (key.to_string(), format!("10.{a}.{b}.{c}"));
        let (kind, column, extra) = match sent {
            Sent::Request | Sent::KeptRequest => {
                (INCOMING_REQUEST, Some("incomingRequestSecretKey"), None)
            }
            Sent::Email => (
                monitor_type::INCOMING_EMAIL,
                Some("incomingEmailSecretKey"),
                None,
            ),
            Sent::Trap => {
                let device = network.device(&device_address).await?;
                let of_device = json!({ "networkDeviceId": device });
                let extra = Some(("networkDeviceMonitor", of_device));
                (monitor_type::NETWORK_DEVICE, None, extra)
            }
        };
        let is_down = is_told("down", LINK_DOWN);
        let mut steps = single_criteria_steps("step", "down", &network.seeded, is_down, extra);
        let criteria = steps
            .pointer_mut(
                "/value/monitorStepsInstanceArray/0/value/monitorCriteria/value/monitorCriteriaInstanceArray",
            )
            .and_then(Value::as_array_mut)
            .ok_or("the step has no criteria")?;
        let mut up = criteria[0].clone();
        for (name, value) in [
            ("id", json!("up")),
            ("filters", is_told("up", LINK_UP)),
            ("monitorStatusId", json!(network.seeded.online_status_id)),
            ("createIncidents", json!(false)),
            ("incidents", json!([])),
        ] {
            up["value"][name] = value;
        }
        let down = &mut criteria[0]["value"];
        down["incidents"][0]["onCallPolicyIds"] = json!([self.policy]);
        down["createAlerts"] = json!(true);
        down["alerts"] = json!([{
            "id": "alert", "title": "It is down", "description": "", "autoResolveAlert": true,
            "onCallPolicyIds": [self.policy],
        }]);
        change(down);
        criteria.push(up);
        let monitor = seed_monitor(
            &network.pool,
            &network.store,
            &network.seeded,
            kind,
            steps,
            None,
            true,
        );
        let monitor = monitor.await?;
        let Some(column) = column else {
            return Ok((monitor, device_address));
        };
        let sql = format!(r#"UPDATE "Monitor" SET "{column}" = $2 WHERE "_id" = $1"#);
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(monitor)
            .bind(&key)
            .execute(&network.pool)
            .await?;
        Ok((monitor, key))
    }

    /// Sends `text` to a monitor's address, as the server queues what it receives.
    async fn send(&self, sent: Sent, address: &str, text: &str) -> TestResult {
        self.send_body(sent, address, json!({ "says": text })).await
    }

    /// [`Self::send`] of a request or an email with this body, or of what it `says`.
    async fn send_body(&self, sent: Sent, address: &str, body: Value) -> TestResult {
        let queue = PgJobQueue::new(self.network.pool.clone());
        let now = Utc::now().to_rfc3339();
        let text = body["says"].as_str().unwrap_or_default().to_string();
        match sent {
            Sent::Request | Sent::KeptRequest => {
                let request = json!({
                    "secretKey": address,
                    "requestHeaders": { "content-type": "application/json" },
                    "requestBody": body,
                    "requestMethod": "POST",
                    "ingestionTimestamp": now,
                    "presentedSecretHashes": [],
                });
                let job = if sent == Sent::Request {
                    ingest_job(jobs::INCOMING_REQUEST_INGEST, request)
                } else {
                    let id = Uuid::new_v4().to_string();
                    self.kept_requests
                        .push(address, &id, &request, None)
                        .await?;
                    let hash = IncomingRequestPendingStore::get_secret_key_hash(address);
                    let project = self.network.seeded.project_id;
                    incoming_request_pending_job(&hash, Some(project), Duration::ZERO)
                };
                queue.enqueue(&job).await?;
            }
            Sent::Email => {
                let email = json!({
                    "secretKey": address,
                    "emailFrom": "backup@example.com",
                    "emailTo": "monitor@example.com",
                    "emailSubject": text,
                    "emailBody": body.to_string(),
                    "emailHeaders": { "message-id": format!("<{}@example.com>", Uuid::new_v4()) },
                    "receivedAt": now,
                });
                queue
                    .enqueue(&ingest_job(INCOMING_EMAIL_INGEST, email))
                    .await?;
            }
            Sent::Trap => {
                let trap = json!({
                    "sourceIpAddress": address,
                    "trapOid": if text == "down" { LINK_DOWN } else { LINK_UP },
                    "snmpVersion": "2c",
                    "receivedAt": now,
                    "varbinds": [{ "oid": "1.3.6.1.2.1.2.2.1.1.3", "value": "3" }],
                });
                let lists = traps_by_sender(&self.network.probe.to_string(), &[trap]);
                queue
                    .push_to_lists(SNMP_TRAP_LISTS_QUEUE, &lists, MAX_WAITING_TRAPS_PER_SENDER)
                    .await?;
            }
        }
        Ok(())
    }

    /// Runs the jobs that are due, until none is.
    async fn work(&self) -> TestResult {
        loop {
            let mut ran = self.runtime.process_next_job(QUEUE).await?.is_some();
            for name in LISTS {
                let next = self.runtime.process_next_raw_job(name, QUEUE, name);
                ran |= next.await?.is_some();
            }
            if !ran {
                return Ok(());
            }
        }
    }

    /// Has all that waits for its next try be tried now, and what comes of it: how much still
    /// waits.
    async fn try_again(&self) -> Result<i64, TestError> {
        sqlx::raw_sql(
            r#"UPDATE "ou_jobs" SET "available_at" = now() WHERE "status" = 'queued';
               UPDATE "ou_job_list_items" SET "not_before" = now()"#,
        )
        .execute(&self.network.pool)
        .await?;
        self.work().await?;
        self.waiting().await
    }

    /// How many messages and records wait.
    async fn waiting(&self) -> Result<i64, TestError> {
        Ok(
            sqlx::query_scalar(r#"SELECT COUNT(*) FROM "ou_job_list_items""#)
                .fetch_one(&self.network.pool)
                .await?,
        )
    }

    /// PostgreSQL refuses the next `times` rows of `table` that are written, or of those whose
    /// text says `about`, with the error `code`.
    async fn refuse(&self, table: &str, about: &str, times: u32, code: &str) -> TestResult {
        let sql = format!(
            r#"DROP TRIGGER IF EXISTS "refuse" ON "{table}";
               DROP SEQUENCE IF EXISTS "refused_{table}";
               CREATE SEQUENCE "refused_{table}";
               CREATE OR REPLACE FUNCTION "refuse_{table}"() RETURNS trigger LANGUAGE plpgsql AS $$
               BEGIN
                 IF strpos(to_jsonb(NEW)::text, '{about}') > 0 THEN
                   IF nextval('"refused_{table}"') <= {times} THEN
                     RAISE EXCEPTION 'the row is refused' USING ERRCODE = '{code}';
                   END IF;
                 END IF;
                 RETURN NEW;
               END $$;
               CREATE TRIGGER "refuse" BEFORE INSERT ON "{table}"
               FOR EACH ROW EXECUTE FUNCTION "refuse_{table}"()"#
        );
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(&self.network.pool)
            .await?;
        Ok(())
    }

    /// How many incidents of the monitor are open and how many are resolved, the same of its
    /// alerts, and how often their on-call policy was started.
    async fn opened(&self, monitor: Uuid) -> Result<Opened, TestError> {
        let (open_incidents, resolved_incidents, incident_runs) = sqlx::query_as(
            r#"SELECT COUNT(*) FILTER (WHERE NOT s."isResolvedState"),
                      COUNT(*) FILTER (WHERE s."isResolvedState"),
                      (SELECT COUNT(*) FROM "OnCallDutyPolicyExecutionLog" l
                       JOIN "IncidentMonitor" j ON j."incidentId" = l."triggeredByIncidentId"
                       WHERE j."monitorId" = $1)
               FROM "Incident" i JOIN "IncidentMonitor" m ON m."incidentId" = i."_id"
               JOIN "IncidentState" s ON s."_id" = i."currentIncidentStateId"
               WHERE m."monitorId" = $1"#,
        )
        .bind(monitor)
        .fetch_one(&self.network.pool)
        .await?;
        let (open_alerts, resolved_alerts, alert_runs) = sqlx::query_as(
            r#"SELECT COUNT(*) FILTER (WHERE NOT s."isResolvedState"),
                      COUNT(*) FILTER (WHERE s."isResolvedState"),
                      (SELECT COUNT(*) FROM "OnCallDutyPolicyExecutionLog" l
                       JOIN "Alert" a ON a."_id" = l."triggeredByAlertId"
                       WHERE a."monitorId" = $1)
               FROM "Alert" a JOIN "AlertState" s ON s."_id" = a."currentAlertStateId"
               WHERE a."monitorId" = $1"#,
        )
        .bind(monitor)
        .fetch_one(&self.network.pool)
        .await?;
        Ok(Opened {
            incidents: (open_incidents, resolved_incidents),
            alerts: (open_alerts, resolved_alerts),
            pages: (incident_runs, alert_runs),
        })
    }

    /// The statuses the monitor had, the oldest first.
    async fn statuses_of(&self, monitor: Uuid) -> Result<Vec<&'static str>, TestError> {
        let store = &self.network.store;
        let timeline = store.list_monitor_timeline(&monitor.to_string()).await?;
        let offline = self.network.seeded.offline_status_id.to_string();
        let name = |status: &str| if status == offline { "down" } else { "up" };
        let statuses = timeline.iter().map(|row| name(&row.monitor_status_id));
        Ok(statuses.collect())
    }

    /// What the owners of the monitor are to be told that was not opened.
    async fn told(&self, monitor: Uuid) -> Result<Vec<Value>, TestError> {
        Ok(sqlx::query_scalar(
            r#"SELECT "payload"->'data'->'what' FROM "ou_jobs"
               WHERE "payload"->>'jobName' = $1 AND "payload"->'data'->>'monitorId' = $2
               ORDER BY "id""#,
        )
        .bind(NOT_OPENED_JOB_NAME)
        .bind(monitor.to_string())
        .fetch_all(&self.network.pool)
        .await?)
    }

    /// The titles and texts of what the monitor's log says could not be done.
    fn failures_in_log(&self, monitor: Uuid) -> Vec<(String, String)> {
        let rows = self.logs.0.lock().clone();
        let of_monitor = rows
            .iter()
            .filter(|row| row["monitorId"] == json!(monitor.to_string()));
        let bodies = of_monitor.filter_map(|row| match &row["logBody"] {
            Value::String(text) => serde_json::from_str(text).ok(),
            body => Some(body.clone()),
        });
        let events = bodies.flat_map(|body: Value| {
            let events = body.pointer("/evaluationSummary/events").cloned();
            serde_json::from_value::<Vec<Value>>(events.unwrap_or_default()).unwrap_or_default()
        });
        events
            .map(|event| {
                let text = |name: &str| event[name].as_str().unwrap_or_default().to_string();
                (text("title"), text("message"))
            })
            .filter(|(title, _)| title.contains("failed"))
            .collect()
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Opened {
    /// The open ones and the resolved ones.
    incidents: (i64, i64),
    alerts: (i64, i64),
    /// How often the on-call policy was started, for incidents and for alerts.
    pages: (i64, i64),
}

const NOTHING: Opened = Opened {
    incidents: (0, 0),
    alerts: (0, 0),
    pages: (0, 0),
};

/// One incident and one alert, each of which paged once.
const ONE_OF_EACH: Opened = Opened {
    incidents: (1, 0),
    alerts: (1, 0),
    pages: (1, 1),
};

/// Issue #17754: PostgreSQL is away for a moment just as an incident, or an alert, is to be
/// written. Nothing sends the message again.
#[tokio::test]
async fn an_incident_or_alert_that_could_not_be_written_is_written_later_once() -> TestResult {
    let Some(world) = World::open().await? else {
        return Ok(());
    };
    for sent in ALL_WAYS {
        for refused in [
            &["Incident", "Alert"][..],
            &["Alert"][..],
            &["Incident"][..],
        ] {
            let (monitor, address) = world.monitor(sent).await?;
            for table in refused {
                world.refuse(table, "", 3, TOO_MANY_CONNECTIONS).await?;
            }
            world.send(sent, &address, "down").await?;
            world.work().await?;
            let after_two_tries = world.opened(monitor).await?;
            let is_there = |table: &str| i64::from(!refused.contains(&table));
            assert_eq!(
                (after_two_tries.incidents.0, after_two_tries.alerts.0),
                (is_there("Incident"), is_there("Alert")),
                "{sent:?}, without {refused:?}"
            );

            let mut tries = 0;
            while world.try_again().await? > 0 && tries < 10 {
                tries += 1;
            }
            assert_eq!(world.opened(monitor).await?, ONE_OF_EACH, "{sent:?}");
            assert_eq!(world.waiting().await?, 0, "{sent:?}");
            assert_eq!(world.told(monitor).await?, Vec::<Value>::new(), "{sent:?}");

            // The same again: what it opened is open.
            world.send(sent, &address, "down").await?;
            world.work().await?;
            assert_eq!(world.opened(monitor).await?, ONE_OF_EACH, "{sent:?}");
            world.send(sent, &address, "up").await?;
            world.work().await?;
            let resolved = Opened {
                incidents: (0, 1),
                alerts: (0, 1),
                pages: (1, 1),
            };
            assert_eq!(world.opened(monitor).await?, resolved, "{sent:?}");
        }
    }
    Ok(())
}

/// Issue #17754: a criteria that opens a record for every email finds the incident that the email
/// opened, and opens the alert that is missing.
#[tokio::test]
async fn an_email_that_opened_its_incident_opens_its_alert_too() -> TestResult {
    let Some(world) = World::open().await? else {
        return Ok(());
    };
    let (monitor, address) = world
        .monitor_with(Sent::Email, |criteria| {
            criteria["openForEveryEmail"] = json!(true);
        })
        .await?;
    world.refuse("Alert", "", 3, TOO_MANY_CONNECTIONS).await?;
    for emails in 1..=2 {
        world.send(Sent::Email, &address, "down").await?;
        world.work().await?;
        let mut tries = 0;
        while world.try_again().await? > 0 && tries < 10 {
            tries += 1;
        }
        let of_each = Opened {
            incidents: (emails, 0),
            alerts: (emails, 0),
            pages: (emails, emails),
        };
        assert_eq!(world.opened(monitor).await?, of_each);
    }
    Ok(())
}

/// Issue #17754: what cannot be judged, because PostgreSQL is away or because the monitor is busy,
/// is judged later, before what was sent after it, and opens each record once.
#[tokio::test]
async fn what_cannot_be_judged_for_now_is_judged_later_and_in_its_order() -> TestResult {
    let Some(world) = World::open().await? else {
        return Ok(());
    };
    for sent in ALL_WAYS {
        let (monitor, address) = world.monitor(sent).await?;
        world.statuses.away_for.store(5, Ordering::SeqCst);
        world.send(sent, &address, "down").await?;
        world.work().await?;
        assert_eq!(world.opened(monitor).await?, NOTHING, "{sent:?}");
        world.send(sent, &address, "up").await?;
        world.work().await?;
        assert_eq!(
            world.statuses_of(monitor).await?,
            Vec::<&str>::new(),
            "{sent:?}: the first waits, and the second behind it"
        );

        let mut tries = 0;
        while world.statuses_of(monitor).await?.len() < 2 {
            world.try_again().await?;
            tries += 1;
            assert!(tries < 12, "{sent:?}: it is never judged");
        }
        assert_eq!(
            world.statuses_of(monitor).await?,
            ["down", "up"],
            "{sent:?}"
        );
        let resolved = Opened {
            incidents: (0, 1),
            alerts: (0, 1),
            pages: (1, 1),
        };
        assert_eq!(world.opened(monitor).await?, resolved, "{sent:?}");
        assert_eq!(world.try_again().await?, 0, "{sent:?}");
        assert_eq!(world.told(monitor).await?, Vec::<Value>::new(), "{sent:?}");
    }
    Ok(())
}

/// A monitor with large settings finds no memory for them while other checks take it. What it was
/// sent waits for as long as that lasts: it did not fail.
#[tokio::test]
async fn what_finds_no_memory_is_never_given_up() -> TestResult {
    let Some(world) = World::open().await? else {
        return Ok(());
    };
    for sent in ALL_WAYS {
        let (monitor, address) = world.monitor(sent).await?;
        add_small_objects(&world.network.pool, &[monitor], 10_000).await?;
        world.statuses.away_for.store(1_000, Ordering::SeqCst);
        world.send(sent, &address, "down").await?;
        world.work().await?;
        world.statuses.away_for.store(0, Ordering::SeqCst);
        let all_taken = leave_no_room(None).await?;
        for _ in 0..20 {
            world.try_again().await?;
        }
        assert_eq!(world.told(monitor).await?, Vec::<Value>::new(), "{sent:?}");
        assert_eq!(world.opened(monitor).await?, NOTHING, "{sent:?}");
        drop(all_taken);
        assert_eq!(world.try_again().await?, 0, "{sent:?}");
        assert_eq!(world.opened(monitor).await?, ONE_OF_EACH, "{sent:?}");
    }
    Ok(())
}

/// What was sent after it is judged after it, also when there is memory again by then.
#[tokio::test]
async fn what_finds_no_memory_is_judged_before_what_was_sent_after_it() -> TestResult {
    let Some(world) = World::open().await? else {
        return Ok(());
    };
    for sent in ALL_WAYS {
        let (monitor, address) = world.monitor(sent).await?;
        add_small_objects(&world.network.pool, &[monitor], 10_000).await?;
        let all_taken = leave_no_room(None).await?;
        world.send(sent, &address, "down").await?;
        world.work().await?;
        drop(all_taken);
        world.send(sent, &address, "up").await?;
        world.work().await?;
        assert_eq!(world.try_again().await?, 0, "{sent:?}");
        let (statuses, opened) = if sent == Sent::KeptRequest {
            // Of requests that wait together the newest says how things are.
            (vec![], NOTHING)
        } else {
            let resolved = Opened {
                incidents: (0, 1),
                alerts: (0, 1),
                pages: (1, 1),
            };
            (vec!["down", "up"], resolved)
        };
        assert_eq!(world.statuses_of(monitor).await?, statuses, "{sent:?}");
        assert_eq!(world.opened(monitor).await?, opened, "{sent:?}");
    }
    Ok(())
}

/// Large settings and large messages wait for the memory that others of their project take. What
/// another project takes leaves them a part.
#[tokio::test]
async fn what_is_sent_waits_for_the_memory_of_its_own_project() -> TestResult {
    let Some(world) = World::open().await? else {
        return Ok(());
    };
    let project = world.network.seeded.project_id;
    for (settings, message) in [(10_000, 0), (0, 600_000)] {
        for sent in ALL_WAYS {
            let is_kept = sent == Sent::KeptRequest;
            // A trap comes in one packet.
            if sent == Sent::Trap && message > 0 {
                continue;
            }
            let (monitor, address) = world.monitor(sent).await?;
            add_small_objects(&world.network.pool, &[monitor], settings).await?;
            let down = json!({ "says": "down", "filler": "x".repeat(message) });
            if !is_kept {
                // It waits with its monitor's others then, where a kept one is from the start.
                world.statuses.away_for.store(1_000, Ordering::SeqCst);
                world.send_body(sent, &address, down.clone()).await?;
                world.work().await?;
                world.statuses.away_for.store(0, Ordering::SeqCst);
            }
            let of_project = leave_no_room(Some(project)).await?;
            if is_kept {
                world.send_body(sent, &address, down).await?;
            }
            world.try_again().await?;
            let judged = world.statuses_of(monitor).await?;
            assert_eq!(judged, Vec::<&str>::new(), "{sent:?}, {settings}");
            drop(of_project);
            let _of_another = leave_no_room(Some(Uuid::new_v4())).await?;
            world.try_again().await?;
            let judged = world.statuses_of(monitor).await?;
            assert_eq!(judged, ["down"], "{sent:?}, {settings}");
        }
    }
    Ok(())
}

/// A request that waited for longer than a criteria looks back was received in time all the same.
#[tokio::test]
async fn a_request_that_waited_is_judged_as_of_when_it_came() -> TestResult {
    let Some(world) = World::open().await? else {
        return Ok(());
    };
    let (monitor, address) = world
        .monitor_with(Sent::KeptRequest, |criteria| {
            criteria["filters"] = json!([
                { "checkOn": "Incoming Request", "filterType": "Recieved In Minutes", "value": 5 },
                { "checkOn": "Request Body", "filterType": "Contains", "value": "down" },
            ]);
        })
        .await?;
    world.statuses.away_for.store(2, Ordering::SeqCst);
    world.send(Sent::KeptRequest, &address, "down").await?;
    world.work().await?;
    let pool = &world.network.pool;
    let (item, waiting): (i64, String) =
        sqlx::query_as(r#"SELECT "id", "payload" FROM "ou_job_list_items""#)
            .fetch_one(pool)
            .await?;
    let mut waiting: Value = serde_json::from_str(&waiting)?;
    let came = &mut waiting["data"]["ingestionTimestamp"];
    let at: DateTime<Utc> = serde_json::from_value(came.clone())?;
    *came = json!((at - ChronoDuration::minutes(12)).to_rfc3339());
    sqlx::query(r#"UPDATE "ou_job_list_items" SET "payload" = $2 WHERE "id" = $1"#)
        .bind(item)
        .bind(waiting.to_string())
        .execute(pool)
        .await?;
    assert_eq!(world.try_again().await?, 0);
    assert_eq!(world.opened(monitor).await?, ONE_OF_EACH);
    Ok(())
}

/// A notification of an Alertmanager with these alerts firing.
fn firing(alerts: &[&str]) -> Value {
    let alerts: Vec<Value> = alerts
        .iter()
        .map(|name| json!({ "status": "firing", "labels": { "alertname": name } }))
        .collect();
    json!({ "says": "down", "alerts": alerts })
}

/// Issue #17754: one series whose incident PostgreSQL refuses for good keeps no other from its
/// own. It is given up after some tries: the monitor's log says so, and its owners are told.
#[tokio::test]
async fn an_incident_that_is_refused_for_good_is_given_up_and_the_owners_are_told() -> TestResult {
    let Some(world) = World::open().await? else {
        return Ok(());
    };
    for sent in [Sent::Request, Sent::KeptRequest] {
        let (monitor, address) = world
            .monitor_with(sent, |criteria| {
                criteria["incidents"][0]["title"] = json!("{{alertname}} fires");
                criteria["incidentGrouping"] = json!({
                    "groupByJSONPath": "requestBody.alerts[*].labels.alertname",
                });
            })
            .await?;
        world
            .refuse("Incident", "Disk fires", u32::MAX, TOO_LONG)
            .await?;
        let body = firing(&["Cpu", "Disk", "Memory"]);
        world.send_body(sent, &address, body).await?;
        world.work().await?;
        let opened = world.opened(monitor).await?;
        assert_eq!((opened.incidents, opened.alerts), ((2, 0), (3, 0)));
        // The check tried it, and the queue at once.
        assert_eq!(world.waiting().await?, 1, "{sent:?}: it is tried once more");
        assert_eq!(world.told(monitor).await?, Vec::<Value>::new());

        assert_eq!(world.try_again().await?, 0, "{sent:?}: it is given up");
        assert_eq!(world.opened(monitor).await?, opened, "{sent:?}");
        let told = world.told(monitor).await?;
        assert_eq!(told, [json!({ "incident": "Disk fires" })], "{sent:?}");
        let failures = world.failures_in_log(monitor);
        assert_eq!(failures.len(), 1, "{failures:?}");
        let (title, message) = &failures[0];
        assert_eq!(title, "Incident creation failed");
        assert!(
            message.starts_with("Could not create an incident for series "),
            "{message}"
        );
    }
    Ok(())
}

/// Issue #17754: a message that could not be judged for a quarter of an hour is given up: the
/// monitor's log says so, its owners are told, and what was sent after it has its turn.
#[tokio::test]
async fn a_message_that_can_never_be_judged_is_given_up_and_the_owners_are_told() -> TestResult {
    let Some(world) = World::open().await? else {
        return Ok(());
    };
    for sent in ALL_WAYS {
        let (monitor, address) = world.monitor(sent).await?;
        world.statuses.away_for.store(1_000, Ordering::SeqCst);
        world.send(sent, &address, "down").await?;
        world.work().await?;
        let mut tries = 1;
        while world.told(monitor).await?.is_empty() {
            assert!(tries < 20, "{sent:?}: nobody is told");
            world.try_again().await?;
            tries += 1;
        }
        assert!(tries > 10, "{sent:?}: given up after {tries} tries");
        assert_eq!(world.told(monitor).await?, [json!("unknown")], "{sent:?}");
        assert_eq!(world.waiting().await?, 0, "{sent:?}");
        assert_eq!(world.opened(monitor).await?, NOTHING, "{sent:?}");

        world.statuses.away_for.store(0, Ordering::SeqCst);
        world.send(sent, &address, "down").await?;
        world.try_again().await?;
        assert_eq!(world.opened(monitor).await?, ONE_OF_EACH, "{sent:?}");
    }
    Ok(())
}

/// A recovery that comes while an incident still waits to be written: there is nothing left to
/// open, and nobody is paged for what is over.
#[tokio::test]
async fn an_incident_that_is_over_before_it_is_written_is_not_opened() -> TestResult {
    let Some(world) = World::open().await? else {
        return Ok(());
    };
    for sent in ALL_WAYS {
        let (monitor, address) = world.monitor(sent).await?;
        world
            .refuse("Incident", "", 2, TOO_MANY_CONNECTIONS)
            .await?;
        world.send(sent, &address, "down").await?;
        world.work().await?;
        assert_eq!(world.waiting().await?, 1, "{sent:?}: the incident");
        // One that still fires opens no second.
        world.send(sent, &address, "down").await?;
        world.work().await?;
        assert_eq!(world.waiting().await?, 1, "{sent:?}: the same");
        world.send(sent, &address, "up").await?;
        world.work().await?;
        assert_eq!(world.waiting().await?, 0, "{sent:?}: it is over");
        world.try_again().await?;
        let only_the_alert = Opened {
            incidents: (0, 0),
            alerts: (0, 1),
            pages: (0, 1),
        };
        assert_eq!(world.opened(monitor).await?, only_the_alert, "{sent:?}");
    }
    Ok(())
}

/// The answer to a write that PostgreSQL did does not always come through: the incident is there,
/// and is not written again.
#[tokio::test]
async fn an_incident_that_was_written_after_all_is_not_written_twice() -> TestResult {
    let Some(world) = World::open().await? else {
        return Ok(());
    };
    let (monitor, address) = world.monitor(Sent::Request).await?;
    world
        .refuse("Incident", "", 2, TOO_MANY_CONNECTIONS)
        .await?;
    world.send(Sent::Request, &address, "down").await?;
    world.work().await?;
    let waits: String = sqlx::query_scalar(r#"SELECT "payload" FROM "ou_job_list_items""#)
        .fetch_one(&world.network.pool)
        .await?;
    assert_eq!(world.try_again().await?, 0);
    assert_eq!(world.opened(monitor).await?, ONE_OF_EACH);

    sqlx::query(
        r#"INSERT INTO "ou_job_list_items" ("queue", "list", "payload")
           VALUES ('monitor-waiting-record', $1, $2)"#,
    )
    .bind(monitor.to_string())
    .bind(&waits)
    .execute(&world.network.pool)
    .await?;
    let job = ou_jobs::list_job(
        "monitor-waiting-record",
        &monitor.to_string(),
        Duration::ZERO,
    );
    PgJobQueue::new(world.network.pool.clone())
        .enqueue(&job)
        .await?;
    world.work().await?;
    assert_eq!(world.waiting().await?, 0);
    assert_eq!(world.opened(monitor).await?, ONE_OF_EACH);
    Ok(())
}

/// Records that wait for a monitor that another check is busy with are none that failed.
#[tokio::test]
async fn a_busy_monitor_does_not_count_against_what_waits_for_it() -> TestResult {
    let Some(world) = World::open().await? else {
        return Ok(());
    };
    let (monitor, address) = world.monitor(Sent::Request).await?;
    world
        .refuse("Incident", "", 2, TOO_MANY_CONNECTIONS)
        .await?;
    world.send(Sent::Request, &address, "down").await?;
    world.work().await?;
    let tries = || async {
        let tries: i32 = sqlx::query_scalar(r#"SELECT "attempts" FROM "ou_job_list_items""#)
            .fetch_one(&world.network.pool)
            .await?;
        Ok::<i32, TestError>(tries)
    };
    let before = tries().await?;
    let key = evaluation_lock_key(monitor);
    let busy: Option<LockLease> = world.lock.acquire(&key, Duration::from_secs(120)).await?;
    let busy = busy.ok_or("the monitor is busy already")?;
    world.try_again().await?;
    assert_eq!(tries().await?, before);
    world.lock.release(&busy).await?;
    assert_eq!(world.try_again().await?, 0);
    assert_eq!(world.opened(monitor).await?, ONE_OF_EACH);
    Ok(())
}
