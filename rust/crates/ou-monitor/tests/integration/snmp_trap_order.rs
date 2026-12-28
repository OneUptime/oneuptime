//! The traps of a device are judged one after the other, in the order they came, each until it
//! was: by the worker that a server runs, on PostgreSQL (#17350).

use crate::complete_monitoring::{seed_monitor, single_criteria_steps};
use crate::logged::Logged;
use crate::snmp_traps::{history_in, Network, TestError, TestResult};
use async_trait::async_trait;
use chrono::Utc;
use ou_cache::{CacheError, DistributedLock, LocalCacheBackend, LockLease};
use ou_config::EnvSource;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_domain_core::MonitorStore;
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_monitor::criteria_types::monitor_type;
use ou_monitor::device_names::{DeviceNames, NameResolver};
use ou_monitor::evaluator::evaluation_lock_key;
use ou_monitor::snmp_trap_queue::{
    say_dropped_traps, traps_by_sender, WaitingSnmpTraps, MAX_WAITING_TRAPS_PER_SENDER,
    SNMP_TRAP_LISTS_QUEUE,
};
use ou_workers::cron::{WorkerJobContext, WorkerJobHandler};
use ou_workers::driver::{DriverSettings, WorkerRunReport};
use ou_workers::execution::{
    InMemoryCronLeaseStore, InMemoryProcessRegistry, InMemoryRunRecorder, JobDeadline,
    NoopBootMigrationHooks,
};
use ou_workers::owner_dispatch::{InMemoryOwnerProbeRunner, OwnerNotificationDispatcher};
use ou_workers::queues::QueueName;
use ou_workers::{PgQueueBackend, WorkerConfig, WorkerError, WorkerRuntime};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::time::{sleep, Instant};
use uuid::Uuid;

const LINK_DOWN: &str = "1.3.6.1.6.3.1.1.5.3";
const LINK_UP: &str = "1.3.6.1.6.3.1.1.5.4";
/// "upsOnBattery" of a UPS.
const ON_BATTERY: &str = "1.3.6.1.4.1.318.0.5";

/// The monitors' lock on a server whose evaluations take a while, as they do where they wait for
/// ClickHouse. It counts how often each monitor was evaluated.
struct SlowLock {
    inner: LocalCacheBackend,
    evaluation_takes: Duration,
    taken: Mutex<HashMap<String, usize>>,
}

impl SlowLock {
    fn new(evaluation_takes: Duration) -> Arc<Self> {
        Arc::new(Self {
            inner: LocalCacheBackend::new(1000),
            evaluation_takes,
            taken: Mutex::new(HashMap::new()),
        })
    }

    fn evaluations_of(&self, monitor: Uuid) -> usize {
        let taken = self.taken.lock();
        taken
            .get(&evaluation_lock_key(monitor))
            .copied()
            .unwrap_or_default()
    }

    /// Keeps the monitor busy until the lease is released.
    async fn hold(&self, monitor: Uuid) -> Result<LockLease, TestError> {
        let key = evaluation_lock_key(monitor);
        let lease = self.inner.acquire(&key, Duration::from_secs(60)).await?;
        Ok(lease.ok_or("the monitor is busy already")?)
    }
}

#[async_trait]
impl DistributedLock for SlowLock {
    async fn acquire(&self, key: &str, ttl: Duration) -> Result<Option<LockLease>, CacheError> {
        let lease = self.inner.acquire(key, ttl).await?;
        if lease.is_some() {
            *self.taken.lock().entry(key.to_string()).or_default() += 1;
        }
        Ok(lease)
    }

    async fn release(&self, lease: &LockLease) -> Result<bool, CacheError> {
        sleep(self.evaluation_takes).await;
        self.inner.release(lease).await
    }

    async fn extend(&self, lease: &LockLease, ttl: Duration) -> Result<bool, CacheError> {
        self.inner.extend(lease, ttl).await
    }

    fn supports_extend(&self) -> bool {
        self.inner.supports_extend()
    }
}

/// The background jobs of a server, of which only the traps' have something to do.
struct Server {
    stop: oneshot::Sender<()>,
    run: JoinHandle<Result<WorkerRunReport, WorkerError>>,
}

impl Server {
    async fn start(network: &Network) -> Result<Self, TestError> {
        let traps = WaitingSnmpTraps::new(network.pool.clone(), None, network.evaluator.clone());
        Self::start_with(network, traps).await
    }

    async fn start_with(network: &Network, traps: WaitingSnmpTraps) -> Result<Self, TestError> {
        let config = WorkerConfig::from_env(&EnvSource::from_pairs([
            ("APP_VERSION", "18.8.0"),
            ("WORKER_QUEUES", "MonitorIngest"),
        ]));
        let runtime = WorkerRuntime::new(
            config,
            Arc::new(PgQueueBackend::new(network.pool.clone())),
            Arc::new(InMemoryCronLeaseStore::new()),
            Arc::new(LocalCacheBackend::new(100)),
            Arc::new(InMemoryProcessRegistry::new()),
            Arc::new(InMemoryRunRecorder::new()),
            Arc::new(OwnerNotificationDispatcher::with_default_jobs(Arc::new(
                InMemoryOwnerProbeRunner::new(),
            ))),
        );
        runtime
            .boot(true, true, &NoopBootMigrationHooks, &[])
            .await?;
        traps.register(&runtime);
        let (stop, stopped) = oneshot::channel();
        let connections = network.pool.options().get_max_connections();
        // It does not wait for the jobs that run when it stops, and another server soon takes
        // over what it left.
        let settings = DriverSettings {
            drain: Duration::ZERO,
            stalled_check_every: Some(Duration::from_millis(500)),
            lock_duration: Some(Duration::from_secs(1)),
            // The app keeps two connections of the pool from the jobs, too.
            max_concurrent_jobs: usize::try_from(connections.saturating_sub(2)).ok(),
            ..DriverSettings::default()
        };
        let run = tokio::spawn(async move {
            Arc::new(runtime)
                .run(settings, async {
                    let _ = stopped.await;
                })
                .await
        });
        Ok(Self { stop, run })
    }

    async fn stop(self) -> TestResult {
        let _ = self.stop.send(());
        self.run.await??;
        Ok(())
    }
}

/// A network on which `lock` keeps two evaluations of a monitor apart, and a queue.
async fn open(lock: &Arc<SlowLock>) -> Result<Option<Network>, TestError> {
    let Some(network) = Network::open_with(lock.clone()).await? else {
        return Ok(None);
    };
    PgJobQueue::new(network.pool.clone())
        .ensure_schema()
        .await?;
    Ok(Some(network))
}

fn trap(address: &str, oid: &str) -> Value {
    json!({
        "sourceIpAddress": address,
        "trapOid": oid,
        "snmpVersion": "2c",
        "receivedAt": Utc::now().to_rfc3339(),
        "varbinds": [{ "oid": "1.3.6.1.2.1.2.2.1.1.3", "value": "3" }],
    })
}

fn when_trap(oid: &str) -> Value {
    json!([{
        "checkOn": "SNMP Trap Received (Trap OID)",
        "filterType": "Equal To",
        "value": oid,
    }])
}

/// A monitor that goes Offline, with an incident, when its device says that a port is down, and
/// is Operational again, with the incident resolved, when the device says that the port is up.
async fn port_monitor(network: &Network, device: Uuid) -> Result<Uuid, TestError> {
    let of_device = ("networkDeviceMonitor", json!({ "networkDeviceId": device }));
    let seeded = &network.seeded;
    let mut steps = single_criteria_steps(
        "step",
        "down",
        seeded,
        when_trap(LINK_DOWN),
        Some(of_device),
    );
    let criteria = steps
        .pointer_mut(
            "/value/monitorStepsInstanceArray/0/value/monitorCriteria/value/monitorCriteriaInstanceArray",
        )
        .and_then(Value::as_array_mut)
        .ok_or("the step has no criteria")?;
    let mut up = criteria[0].clone();
    for (key, value) in [
        ("id", json!("up")),
        ("name", json!("Port is up")),
        ("filters", when_trap(LINK_UP)),
        ("monitorStatusId", json!(seeded.online_status_id)),
        ("createIncidents", json!(false)),
        ("incidents", json!([])),
    ] {
        up["value"][key] = value;
    }
    criteria.push(up);
    let monitor = seed_monitor(
        &network.pool,
        &network.store,
        seeded,
        monitor_type::NETWORK_DEVICE,
        steps,
        None,
        true,
    );
    monitor.await
}

/// The statuses a monitor had, the oldest first.
async fn statuses(network: &Network, monitor: Uuid) -> Result<Vec<&'static str>, TestError> {
    let timeline = network
        .store
        .list_monitor_timeline(&monitor.to_string())
        .await?;
    let name = |status: &str| {
        if status == network.seeded.offline_status_id.to_string() {
            "Offline"
        } else {
            "Operational"
        }
    };
    Ok(timeline
        .iter()
        .map(|row| name(&row.monitor_status_id))
        .collect())
}

/// How many incidents of a monitor are open, and how many are resolved.
async fn open_and_resolved(network: &Network, monitor: Uuid) -> Result<(i64, i64), sqlx::Error> {
    sqlx::query_as(
        r#"SELECT COUNT(*) FILTER (WHERE NOT s."isResolvedState"),
                  COUNT(*) FILTER (WHERE s."isResolvedState")
           FROM "Incident" i JOIN "IncidentMonitor" m ON m."incidentId" = i."_id"
           JOIN "IncidentState" s ON s."_id" = i."currentIncidentStateId"
           WHERE m."monitorId" = $1"#,
    )
    .bind(monitor)
    .fetch_one(&network.pool)
    .await
}

/// Queues traps as the server does to which a probe sends them.
async fn queue(network: &Network, traps: &[Value]) -> TestResult {
    let lists = traps_by_sender(&network.probe.to_string(), traps);
    let dropped = PgJobQueue::new(network.pool.clone())
        .push_to_lists(SNMP_TRAP_LISTS_QUEUE, &lists, MAX_WAITING_TRAPS_PER_SENDER)
        .await?;
    assert_eq!(dropped, []);
    Ok(())
}

async fn waiting(network: &Network) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(r#"SELECT COUNT(*) FROM "ou_job_list_items""#)
        .fetch_one(&network.pool)
        .await
}

/// Waits until at most `traps` are waiting.
async fn until_waiting(network: &Network, traps: i64) -> TestResult {
    let until = Instant::now() + Duration::from_secs(90);
    while waiting(network).await? > traps {
        if Instant::now() > until {
            return Err(format!("{} traps still wait", waiting(network).await?).into());
        }
        sleep(Duration::from_millis(20)).await;
    }
    Ok(())
}

/// A UPS that sends many traps at once, of which one says that it runs on battery: that one is
/// judged too, however busy its monitor is.
#[tokio::test]
async fn of_many_traps_at_once_none_is_lost() -> TestResult {
    let lock = SlowLock::new(Duration::from_millis(80));
    let Some(network) = open(&lock).await? else {
        return Ok(());
    };
    let server = Server::start(&network).await?;
    let mut monitors = Vec::new();
    for number in 1..=4 {
        let address = format!("10.77.0.{number}");
        let device = network.device(&address).await?;
        monitors.push(network.monitor(device, when_trap(ON_BATTERY)).await?);
        let mut traps: Vec<Value> = [LINK_DOWN, LINK_UP]
            .into_iter()
            .cycle()
            .take(49)
            .map(|oid| trap(&address, oid))
            .collect();
        traps.insert(number * 10, trap(&address, ON_BATTERY));
        queue(&network, &traps).await?;
    }
    until_waiting(&network, 0).await?;
    server.stop().await?;
    for monitor in monitors {
        assert_eq!(lock.evaluations_of(monitor), 50);
        assert_eq!(network.incidents(monitor).await?.len(), 1);
    }
    Ok(())
}

/// DNS that takes a second for the first answer, and says that every name has one address.
struct LateDns;

#[async_trait]
impl NameResolver for LateDns {
    async fn addresses_of(&self, _name: &str) -> io::Result<Vec<IpAddr>> {
        sleep(Duration::from_secs(1)).await;
        Ok(vec![IpAddr::from([10, 77, 1, 1])])
    }
}

/// A device that was added by its DNS name, and DNS is late just when its port goes down. The
/// traps wait for the answer, in their order, and none is taken for one from no device.
#[tokio::test]
async fn traps_wait_for_the_name_of_the_device_they_came_from() -> TestResult {
    let lock = SlowLock::new(Duration::ZERO);
    let Some(network) = open(&lock).await? else {
        return Ok(());
    };
    let device = network.device("switch-1.example.com").await?;
    let monitor = port_monitor(&network, device).await?;
    let names = DeviceNames::new(Arc::new(LateDns), Duration::from_millis(50));
    let traps = WaitingSnmpTraps::new(network.pool.clone(), None, network.evaluator.clone());
    let server = Server::start_with(&network, traps.with_names(names)).await?;
    let sent = [LINK_DOWN, LINK_UP, LINK_DOWN].map(|oid| trap("10.77.1.1", oid));
    queue(&network, &sent).await?;
    until_waiting(&network, 0).await?;
    server.stop().await?;
    assert_eq!(
        statuses(&network, monitor).await?,
        ["Offline", "Operational", "Offline"]
    );
    assert_eq!(open_and_resolved(&network, monitor).await?, (1, 1));
    Ok(())
}

/// Twenty ports that go down and up again at the same moment: each monitor went through what its
/// port did, and ends where the port is, with an open incident when it is down.
#[tokio::test]
async fn a_port_that_flaps_ends_as_its_last_trap_says() -> TestResult {
    let lock = SlowLock::new(Duration::from_millis(80));
    let Some(network) = open(&lock).await? else {
        return Ok(());
    };
    let server = Server::start(&network).await?;
    let mut traps = Vec::new();
    let mut ports = Vec::new();
    for number in 1..=20 {
        let address = format!("10.78.0.{number}");
        let monitor = port_monitor(&network, network.device(&address).await?).await?;
        let (sent, expected): (&[&str], &[&str]) = if number % 2 == 0 {
            (
                &[LINK_DOWN, LINK_UP, LINK_DOWN, LINK_UP],
                &["Offline", "Operational", "Offline", "Operational"],
            )
        } else {
            (
                &[LINK_DOWN, LINK_UP, LINK_DOWN],
                &["Offline", "Operational", "Offline"],
            )
        };
        traps.extend(sent.iter().map(|oid| trap(&address, oid)));
        ports.push((address, monitor, expected));
    }
    queue(&network, &traps).await?;
    until_waiting(&network, 0).await?;
    server.stop().await?;
    for (address, monitor, expected) in ports {
        assert_eq!(statuses(&network, monitor).await?, expected, "{address}");
        let is_down = expected.last() == Some(&"Offline");
        assert_eq!(
            open_and_resolved(&network, monitor).await?,
            if is_down { (1, 1) } else { (0, 2) },
            "{address}"
        );
    }
    Ok(())
}

/// A monitor that is busy for five seconds, longer than an evaluation waits for it: its device's
/// traps wait too, and are judged in their order. The traps of another device do not wait.
#[tokio::test]
async fn the_traps_of_a_busy_monitor_wait_for_it() -> TestResult {
    let lock = SlowLock::new(Duration::ZERO);
    let Some(network) = open(&lock).await? else {
        return Ok(());
    };
    let server = Server::start(&network).await?;
    let busy = port_monitor(&network, network.device("10.79.0.1").await?).await?;
    let other = port_monitor(&network, network.device("10.79.0.2").await?).await?;
    let held = lock.hold(busy).await?;
    queue(
        &network,
        &[
            trap("10.79.0.1", LINK_DOWN),
            trap("10.79.0.1", LINK_UP),
            trap("10.79.0.1", LINK_DOWN),
            trap("10.79.0.2", LINK_DOWN),
        ],
    )
    .await?;
    let since = Instant::now();
    until_waiting(&network, 3).await?;
    assert_eq!(statuses(&network, other).await?, ["Offline"]);
    tokio::time::sleep_until(since + Duration::from_secs(5)).await;
    assert_eq!(statuses(&network, busy).await?, [""; 0]);
    lock.inner.release(&held).await?;
    until_waiting(&network, 0).await?;
    server.stop().await?;
    assert_eq!(
        statuses(&network, busy).await?,
        ["Offline", "Operational", "Offline"]
    );
    Ok(())
}

/// A server that ends in the middle of its work, once with its job left behind and once without
/// a trace of it: the next server judges what is left, in the same order.
#[tokio::test]
async fn what_a_server_left_is_judged_by_the_next() -> TestResult {
    for is_job_lost in [false, true] {
        let lock = SlowLock::new(Duration::from_millis(40));
        let Some(network) = open(&lock).await? else {
            return Ok(());
        };
        let monitor = port_monitor(&network, network.device("10.80.0.1").await?).await?;
        let traps: Vec<Value> = [LINK_DOWN, LINK_UP]
            .into_iter()
            .cycle()
            .take(40)
            .map(|oid| trap("10.80.0.1", oid))
            .collect();
        queue(&network, &traps).await?;

        let first = Server::start(&network).await?;
        until_waiting(&network, 25).await?;
        first.stop().await?;
        let left = waiting(&network).await?;
        assert!(left > 0 && left <= 25, "{left}");
        if is_job_lost {
            sqlx::query(r#"DELETE FROM "ou_jobs""#)
                .execute(&network.pool)
                .await?;
        }

        let second = Server::start(&network).await?;
        until_waiting(&network, 0).await?;
        second.stop().await?;
        let expected: Vec<&str> = ["Offline", "Operational"]
            .into_iter()
            .cycle()
            .take(40)
            .collect();
        assert_eq!(statuses(&network, monitor).await?, expected);
    }
    Ok(())
}

/// The first item of the list: how often it was tried, how many seconds it is not tried for, and
/// how many monitors are still to judge it.
async fn first_waiting(network: &Network) -> Result<(i32, f64, usize), TestError> {
    let (attempts, wait, payload): (i32, f64, String) = sqlx::query_as(
        r#"SELECT "attempts", EXTRACT(EPOCH FROM "not_before" - NOW())::float8, "payload"
           FROM "ou_job_list_items" ORDER BY "id" LIMIT 1"#,
    )
    .fetch_one(&network.pool)
    .await?;
    let payload: Value = serde_json::from_str(&payload)?;
    let left = payload["evaluations"].as_array().map_or(0, Vec::len);
    Ok((attempts, wait, left))
}

/// Works through the list of `address` as its job does, now, whatever it waits for.
async fn work(traps: &WaitingSnmpTraps, network: &Network, address: &str) -> TestResult {
    sqlx::query(r#"UPDATE "ou_job_list_items" SET "not_before" = NULL"#)
        .execute(&network.pool)
        .await?;
    let context = WorkerJobContext::new(
        SNMP_TRAP_LISTS_QUEUE,
        QueueName::MonitorIngest,
        json!({ "list": format!("{}/{address}", network.probe) }),
        JobDeadline::with_timeout(Duration::from_secs(60)),
    );
    traps
        .run(context)
        .await
        .map_err(|error| error.to_string())?;
    Ok(())
}

/// A trap whose incident PostgreSQL does not resolve is tried for a quarter of an hour (#17754)
/// before the next trap of its device, by the monitor it is about only, and is in the history
/// once.
#[tokio::test]
async fn a_trap_that_cannot_be_judged_is_given_up_after_a_quarter_of_an_hour() -> TestResult {
    let (logged, _guard) = Logged::start();
    let lock = SlowLock::new(Duration::ZERO);
    let Some(network) = open(&lock).await? else {
        return Ok(());
    };
    let clickhouse = fresh_clickhouse_tables(&["LogItemV3"]).await?;
    let clickhouse = clickhouse.as_ref().map(|(_database, client)| client);
    let traps = WaitingSnmpTraps::new(
        network.pool.clone(),
        clickhouse.map(|clickhouse| history_in(&network.pool, clickhouse)),
        network.evaluator.clone(),
    );
    let device = network.device("10.81.0.1").await?;
    sqlx::query(r#"UPDATE "NetworkDevice" SET "name" = 'UPS of rack 4' WHERE "_id" = $1"#)
        .bind(device)
        .execute(&network.pool)
        .await?;
    let battery = network.monitor(device, when_trap(ON_BATTERY)).await?;
    let port = port_monitor(&network, device).await?;
    queue(&network, &[trap("10.81.0.1", LINK_DOWN)]).await?;
    work(&traps, &network, "10.81.0.1").await?;
    assert_eq!(open_and_resolved(&network, port).await?, (1, 0));

    for statement in [
        "CREATE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql AS \
         $$ BEGIN RAISE EXCEPTION 'the disk is full'; END $$",
        r#"CREATE TRIGGER refuse BEFORE UPDATE OF "currentIncidentStateId" ON "Incident"
           FOR EACH ROW EXECUTE FUNCTION refuse()"#,
    ] {
        sqlx::query(statement).execute(&network.pool).await?;
    }
    queue(
        &network,
        &[trap("10.81.0.1", LINK_UP), trap("10.81.0.1", ON_BATTERY)],
    )
    .await?;
    let waits = [5.0, 10.0, 20.0, 40.0, 80.0].into_iter();
    let waits = waits.chain(std::iter::repeat_n(120.0, 7));
    for (tries, wait) in (1..).zip(waits) {
        work(&traps, &network, "10.81.0.1").await?;
        let (_, waits, left) = first_waiting(&network).await?;
        assert!(waits > wait - 2.0 && waits <= wait, "{waits}");
        assert_eq!(left, 1, "only the monitor that could not judge it is left");
        assert_eq!(lock.evaluations_of(port), 1 + tries);
        assert_eq!(lock.evaluations_of(battery), 2);
        assert_eq!(waiting(&network).await?, 2);
        assert_eq!(network.incidents(battery).await?.len(), 0);
    }
    work(&traps, &network, "10.81.0.1").await?;
    assert_eq!(waiting(&network).await?, 0);
    assert_eq!(open_and_resolved(&network, port).await?, (1, 0));
    // The status comes before the incident, so the monitor is what the trap says.
    assert_eq!(statuses(&network, port).await?, ["Offline", "Operational"]);
    assert_eq!(network.incidents(battery).await?.len(), 1);

    let given_up = logged.with("giving up on it");
    let expected = format!(
        "SNMP trap {LINK_UP} from UPS of rack 4 (10.81.0.1) via probe {} could not be judged \
         by monitor {port} in 13 tries; giving up on it: ",
        network.probe
    );
    assert_eq!(given_up.len(), 1, "{given_up:?}");
    assert!(given_up[0].contains("ERROR"), "{given_up:?}");
    assert!(given_up[0].contains(&expected), "{given_up:?}");
    assert!(given_up[0].contains("the disk is full"), "{given_up:?}");
    let in_its_log = logged.with("a check could not be evaluated and was given up");
    assert_eq!(in_its_log.len(), 1, "{in_its_log:?}");
    assert!(in_its_log[0].contains(&port.to_string()), "{in_its_log:?}");
    if let Some(clickhouse) = clickhouse {
        let history: Vec<Value> = clickhouse
            .query_json_rows(
                "SELECT attributes['snmpTrap.oid'] AS oid, toString(COUNT()) AS times \
                 FROM LogItemV3 GROUP BY oid ORDER BY oid",
            )
            .await?;
        assert_eq!(
            history,
            [ON_BATTERY, LINK_DOWN, LINK_UP].map(|oid| json!({ "oid": oid, "times": "1" }))
        );
    }

    // Once PostgreSQL takes it again, a trap that was refused once has closed the incident.
    queue(&network, &[trap("10.81.0.1", LINK_UP)]).await?;
    work(&traps, &network, "10.81.0.1").await?;
    assert_eq!(waiting(&network).await?, 1);
    sqlx::query(r#"DROP TRIGGER refuse ON "Incident""#)
        .execute(&network.pool)
        .await?;
    work(&traps, &network, "10.81.0.1").await?;
    assert_eq!(waiting(&network).await?, 0);
    assert_eq!(open_and_resolved(&network, port).await?, (0, 1));
    assert_eq!(statuses(&network, port).await?, ["Offline", "Operational"]);
    Ok(())
}

/// A monitor that is busy whenever a trap is tried is waited for ten minutes, and that does not
/// count as a failure; after that the trap is given up like any other.
#[tokio::test]
async fn a_monitor_that_stays_busy_is_not_waited_for_for_ever() -> TestResult {
    let (logged, _guard) = Logged::start();
    let lock = SlowLock::new(Duration::ZERO);
    let Some(network) = open(&lock).await? else {
        return Ok(());
    };
    let traps = WaitingSnmpTraps::new(network.pool.clone(), None, network.evaluator.clone());
    let device = network.device("10.82.0.1").await?;
    let monitor = network.monitor(device, when_trap(ON_BATTERY)).await?;
    lock.hold(monitor).await?;
    queue(&network, &[trap("10.82.0.1", ON_BATTERY)]).await?;
    for _ in 0..4 {
        work(&traps, &network, "10.82.0.1").await?;
        let (attempts, waits, left) = first_waiting(&network).await?;
        assert_eq!((attempts, left), (0, 1));
        assert!(waits <= 1.0, "{waits}");
    }
    sqlx::query(r#"UPDATE "ou_job_list_items" SET "created_at" = NOW() - INTERVAL '10 minutes'"#)
        .execute(&network.pool)
        .await?;
    for left in [1, 1, 0] {
        work(&traps, &network, "10.82.0.1").await?;
        assert_eq!(waiting(&network).await?, left);
    }
    let given_up = logged.with("giving up on it: The monitor's evaluation lock could not be taken");
    assert_eq!(given_up.len(), 1, "{given_up:?}");
    Ok(())
}

/// The jobs that a server of an earlier release queued, one for each trap, are worked too.
#[tokio::test]
async fn traps_an_earlier_release_queued_are_judged() -> TestResult {
    let lock = SlowLock::new(Duration::ZERO);
    let Some(network) = open(&lock).await? else {
        return Ok(());
    };
    let device = network.device("10.83.0.1").await?;
    let monitor = network.monitor(device, when_trap(ON_BATTERY)).await?;
    let queue = PgJobQueue::new(network.pool.clone());
    for payload in [
        json!({ "probeId": network.probe, "snmpTrap": trap("10.83.0.1", ON_BATTERY) }),
        json!({ "probeId": network.probe }),
        json!({ "snmpTrap": trap("10.83.0.1", ON_BATTERY) }),
    ] {
        queue
            .enqueue(&EnqueueJob::new("probe-snmp-trap", payload))
            .await?;
    }
    let server = Server::start(&network).await?;
    let until = Instant::now() + Duration::from_secs(30);
    while network.incidents(monitor).await?.is_empty() && Instant::now() < until {
        sleep(Duration::from_millis(20)).await;
    }
    until_waiting(&network, 0).await?;
    server.stop().await?;
    assert_eq!(network.incidents(monitor).await?.len(), 1);
    assert_eq!(lock.evaluations_of(monitor), 1);
    Ok(())
}

#[test]
fn a_device_that_lost_traps_is_named_in_the_log() {
    let (logged, _guard) = Logged::start();
    say_dropped_traps(&[
        ("probe-1/10.84.0.1".to_string(), 1),
        ("probe-1/2001:db8::1".to_string(), 230),
    ]);
    for expected in [
        "SNMP traps from 10.84.0.1 via probe probe-1: more than 10000 are waiting to be \
         processed, so the oldest 1 was dropped.",
        "SNMP traps from 2001:db8::1 via probe probe-1: more than 10000 are waiting to be \
         processed, so the oldest 230 were dropped.",
    ] {
        assert_eq!(logged.with(expected).len(), 1, "{expected}");
    }
}
