//! Concurrent health check orchestration (`evaluate_detailed`) for `PgInstallationHealthFindings`.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;

use chrono::Utc;
use ou_cache::CacheError;
use ou_db_pg::disk_full_writes::DiskFullWrite;
use serde_json::Value;

use crate::address_check::{AddressCheckResult, AddressCheckStore};
use crate::clickhouse_health::{read_clickhouse_health, ClickhouseHealthSnapshot};
use crate::clickhouse_insert_refusals::{
    insert_refusal_findings, read_insert_refusals, InsertRefusal,
};
use crate::clock_skew::{read_clocks, ClockReading, CLOCKS_CHECK};
use crate::custom_channels::{read_custom_channels_that_are_on, CustomChannelFact};
use crate::datastore_failure::Datastore;
use crate::datastore_ping::{ping_postgres, PingFailure};
use crate::datastore_versions::{datastore_version_findings, read_clickhouse_version, versions_of};
use crate::delivery_ledger::{facts as delivery_facts, DeliveryFacts, DeliveryLedger};
use crate::enterprise_license::ENTERPRISE_LICENSE_CHECK;
use crate::extended_channels::ExtendedChannelFacts;
use crate::global_probe_release::release_since;
use crate::health_catalogue::{
    catalogue, unchecked, unchecked_finding, UncheckedReason, NOT_MADE_BY_THIS_RELEASE,
};
use crate::host_checks::{read_host_checks, HostChecksReport};
use crate::network_check::{NetworkCheckResult, NetworkCheckStore};
use crate::network_page::network_findings;
use crate::own_work::{
    global_runner_findings, own_checks_finding, read_global_runners, read_own_check_runs,
    GlobalRunner, OwnCheckRuns, GLOBAL_RUNNERS_CHECK, OWN_CHECKS_CHECK, RUNNER_ALIVE_WINDOW,
};
use crate::postgres_health::{
    read_postgres_health, read_postgres_health_outside_pool, stopped_by_disk_finding,
    PostgresHealthSnapshot,
};
use crate::probe_fleet::{read_probe_fleet, FleetProbe, ReplicaDiagnostics};
use crate::process_health::ProcessFleet;
use crate::process_registry::read_fleet;
use crate::read_replica::read_replica_finding;
use crate::realtime_connections::{read_realtime_connections, RealtimeConnections};
use crate::receiving_history::{read_receiving_history, ReceivingHistory};
use crate::scheduled_jobs::{ScheduledJobsRead, ScheduledJobsUnread};
use crate::shared_visitor_addresses::{read_shared_visitor_addresses, SharedVisitorAddress};
use crate::status_health::{
    judge_status_health, InstallationHealthFinding, InstallationHealthLevel,
};
use crate::telemetry_refusals::{
    read_telemetry_ingest_refusals, TelemetryIngestRefusals, TelemetryIngestRefusalsFleet,
    TelemetryQueueValkeyMemory,
};
use crate::twilio_callbacks::{read_twilio_callbacks, TwilioCallbacks};
use crate::valkey_health::read_valkey_health;
use crate::workspace_apps::WorkspaceAppFailureFact;

use super::*;

struct DatastoreProbeSnapshot {
    postgres: PostgresHealthStatus,
    clickhouse: ClickHouseHealthStatus,
    valkey: ValkeyHealthStatus,
    disk_full_write: Option<DiskFullWrite>,
    is_pool_full: bool,
}

struct CoreHealthReadings {
    valkey_health: Option<Result<ValkeyRead, UncheckedReason>>,
    postgres_health: Result<PostgresHealthSnapshot, UncheckedReason>,
    clickhouse_health: Option<Result<ClickhouseHealthSnapshot, UncheckedReason>>,
    receiving: Result<Result<ReceivingHistory, sqlx::Error>, UncheckedReason>,
    own_checks: Option<Result<Result<OwnCheckRuns, CacheError>, UncheckedReason>>,
    runners: Result<Result<Vec<GlobalRunner>, sqlx::Error>, UncheckedReason>,
    scheduled_jobs: Option<Result<Result<ScheduledJobsRead, ScheduledJobsUnread>, UncheckedReason>>,
    clocks: Vec<ClockReading>,
    clickhouse_version: Option<String>,
    insert_refusals: Option<Vec<InsertRefusal>>,
    last_address_check: Option<AddressCheckResult>,
    network_check: Option<NetworkCheckResult>,
}

struct FleetAndChannelReadings {
    delivery: Option<Result<Result<DeliveryFacts, String>, UncheckedReason>>,
    probe_fleet: Option<Result<Result<Vec<FleetProbe>, String>, UncheckedReason>>,
    shared_addresses: Result<Result<Vec<SharedVisitorAddress>, String>, UncheckedReason>,
    custom_channels: Result<Result<Option<Vec<CustomChannelFact>>, String>, UncheckedReason>,
    extended_channels: Option<Result<Result<Vec<ExtendedChannelFacts>, String>, UncheckedReason>>,
    workspace_apps: Option<Result<Result<Vec<WorkspaceAppFailureFact>, String>, UncheckedReason>>,
    twilio_callbacks: Option<Result<Result<TwilioCallbacks, String>, UncheckedReason>>,
    host_checks: Result<Result<Vec<HostChecksReport>, String>, UncheckedReason>,
    processes: Option<Result<Result<ProcessFleet, String>, UncheckedReason>>,
    telemetry_refusals: Option<Result<Result<TelemetryIngestRefusals, String>, UncheckedReason>>,
    realtime_connections: Option<Result<Result<RealtimeConnections, String>, UncheckedReason>>,
    server_setup: Option<Result<Result<Value, String>, UncheckedReason>>,
}

struct AppliedFindingsContext {
    fleet_replicas: BTreeMap<String, Vec<ReplicaDiagnostics>>,
    server_release_since: Option<chrono::DateTime<Utc>>,
    host_checks: Option<Value>,
}

impl PgInstallationHealthFindings {
    /// Runs every check this release makes, and says the others did not run.
    pub async fn evaluate_detailed(&self) -> InstallationHealthReport {
        let mut checks = Checks::default();
        let ds = self.probe_datastores(&mut checks).await;

        // Each within a deadline of its own, at once: none holds up the answer.
        // Each on the heap: held in this one future, they made it too large for
        // a thread's stack to build in a build without optimizations.
        let (core, fleet) = tokio::join!(
            self.read_core_health_inputs(&ds),
            self.read_fleet_and_channel_inputs(&ds),
        );
        let scheduled_jobs = core.scheduled_jobs;
        let core_without_jobs = CoreHealthReadings {
            scheduled_jobs: None,
            ..core
        };
        let applied = self.apply_concurrent_findings(&mut checks, &ds, core_without_jobs, fleet);

        let (migrations, queues, workers, probes) = if ds.postgres.reachable {
            let (migrations, upgrade) = self.check_migrations(&mut checks).await;
            let queues = self.check_queues(&mut checks).await;
            self.judge_scheduled_jobs(&mut checks, scheduled_jobs, &queues);
            let workers = self.check_workers().await;
            let probes = self
                .check_probes(&mut checks, &applied.fleet_replicas)
                .await;
            self.check_probe_releases(
                &mut checks,
                &applied.fleet_replicas,
                applied.server_release_since,
            )
            .await;
            self.check_version(&mut checks, upgrade.as_ref()).await;
            self.check_enterprise_license(&mut checks).await;
            (migrations, queues, workers, probes)
        } else {
            // Which queues a server works is not known: every job that does not run is said.
            self.judge_scheduled_jobs(&mut checks, scheduled_jobs, &QueueHealthStatus::default());
            for check in [
                "version",
                ENTERPRISE_LICENSE_CHECK,
                "migrations",
                "queues",
                "queue-workers",
                "queue-job-failures",
                "global-probes",
            ] {
                checks.not_run(check, UncheckedReason::DatastoreDown("postgres"));
            }
            (
                MigrationHealthStatus::default(),
                QueueHealthStatus::default(),
                WorkerHealthStatus::default(),
                ProbeFleetHealthStatus::default(),
            )
        };

        let self_heartbeat = self.check_self_heartbeat(&mut checks).await;
        self.check_tls_certificates(&mut checks, ds.postgres.reachable)
            .await;
        self.check_runtime_config(&mut checks, ds.postgres.reachable, probes.global_connected)
            .await;

        finish_health_report(
            checks,
            HealthReportInputs {
                ds,
                migrations,
                queues,
                workers,
                probes,
                self_heartbeat,
                host_checks: applied.host_checks,
            },
        )
    }

    async fn probe_datastores(&self, checks: &mut Checks) -> DatastoreProbeSnapshot {
        // The datastores, each asked within its deadline and all at once, as
        // Node's doctor pinged them: one that does not answer holds up none
        // of the others. PostgreSQL: every check but the other datastores'
        // reads it.
        let pg_start = Instant::now();
        let mut clickhouse_checks = Checks::default();
        let mut valkey_checks = Checks::default();
        let ((pg_ping, pg_latency_ms), clickhouse, valkey, read_replica) = tokio::join!(
            async {
                let ping = ping_postgres(&self.pool).await;
                (
                    ping,
                    u64::try_from(pg_start.elapsed().as_millis()).unwrap_or(0),
                )
            },
            self.check_clickhouse(&mut clickhouse_checks),
            self.check_valkey(&mut valkey_checks),
            // PostgreSQL's read replica, when there is one (Node's `postgres-read-replica`).
            async {
                match &self.read_replica {
                    Some(replica) => read_replica_finding(replica, self.install_kind).await,
                    None => None,
                }
            },
        );
        if let Some(found) = read_replica {
            checks.push(found);
        }
        // The last write PostgreSQL refused for its full disk, as a process
        // kept it in Valkey (#12766): read while Valkey answers.
        let disk_full_write = match self.cache.as_deref() {
            Some(cache) if valkey.reachable => {
                ou_db_pg::disk_full_writes::read(cache, &self.disk_full_write_key).await
            }
            _ => None,
        };
        // Every connection of OneUptime's pool in use while PostgreSQL answers
        // a connection of the check's own: PostgreSQL's health is read through
        // one such, as Node's doctor read it (#12767).
        let is_pool_full = matches!(pg_ping, Err(PingFailure::PoolFull { .. }));
        let postgres = match pg_ping {
            Ok(full_pool) => {
                // Full as the ping began and as it ended, its query waiting
                // for a connection while PostgreSQL answers (#12767, #15684).
                if let Some(full_pool) = full_pool {
                    checks.push(full_pool.finding(self.install_kind));
                }
                let active_connections = sqlx::query_scalar::<_, i64>(
                    "SELECT COUNT(*) FROM pg_stat_activity WHERE datname = current_database()",
                )
                .fetch_one(&self.pool)
                .await
                .ok();
                let server_version = sqlx::query_scalar::<_, String>("SHOW server_version")
                    .fetch_one(&self.pool)
                    .await
                    .ok();
                PostgresHealthStatus {
                    reachable: true,
                    latency_ms: pg_latency_ms,
                    active_connections,
                    server_version,
                    error: None,
                }
            }
            Err(err) => {
                let admin_path = catalogue().admin_path("postgres");
                // Stopped by its full disk, once it refused a write for it.
                let stopped = stopped_by_disk_finding(
                    disk_full_write.as_ref(),
                    err.is_explained_by_disk(),
                    self.install_kind,
                );
                checks.push(stopped.unwrap_or_else(|| {
                    err.finding(Datastore::Postgres, admin_path, self.install_kind)
                }));
                PostgresHealthStatus {
                    reachable: false,
                    latency_ms: pg_latency_ms,
                    active_connections: None,
                    server_version: None,
                    error: Some(err.to_string()),
                }
            }
        };

        checks.merge(clickhouse_checks);
        checks.merge(valkey_checks);

        DatastoreProbeSnapshot {
            postgres,
            clickhouse,
            valkey,
            disk_full_write,
            is_pool_full,
        }
    }

    async fn read_core_health_inputs(&self, ds: &DatastoreProbeSnapshot) -> CoreHealthReadings {
        let (
            valkey_health,
            postgres_health,
            clickhouse_health,
            receiving,
            own_checks,
            runners,
            scheduled_jobs,
            clocks,
            last_address_check,
            network_check,
            clickhouse_version,
            insert_refusals,
        ) = tokio::join!(
            Box::pin(async {
                let cache = self.cache.as_ref()?;
                if !ds.valkey.reachable {
                    return Some(Err(UncheckedReason::DatastoreDown("valkey")));
                }
                let read = read_valkey_health(cache.as_valkey()?, &self.valkey_readings_key);
                Some(within_deadline(read).await)
            }),
            Box::pin(async {
                if ds.postgres.reachable {
                    return within_deadline(read_postgres_health(
                        &self.pool,
                        &self.postgres_health,
                    ))
                    .await;
                }
                if !ds.is_pool_full {
                    return Err(UncheckedReason::DatastoreDown("postgres"));
                }
                // The pool is full: its lock waits and long transactions are
                // named all the same, through a connection of the check's own.
                let read = read_postgres_health_outside_pool(&self.pool, &self.postgres_health);
                match within_deadline(read).await {
                    Ok(Ok(snapshot)) => Ok(snapshot),
                    // PostgreSQL turned that connection away: its finding says why.
                    Ok(Err(_)) => Err(UncheckedReason::DatastoreDown("postgres")),
                    Err(timed_out) => Err(timed_out),
                }
            }),
            Box::pin(async {
                let client = self.clickhouse.as_deref()?;
                if !ds.clickhouse.reachable {
                    return Some(Err(UncheckedReason::DatastoreDown("clickhouse")));
                }
                let cache = self.cache.as_deref().filter(|_| ds.valkey.reachable);
                let read = read_clickhouse_health(client, &self.clickhouse_cluster, cache);
                Some(within_deadline(read).await)
            }),
            Box::pin(async {
                if !ds.postgres.reachable {
                    return Err(UncheckedReason::DatastoreDown("postgres"));
                }
                within_deadline(read_receiving_history(&self.pool, 1)).await
            }),
            Box::pin(async {
                let cache = self.cache.as_ref().filter(|_| ds.valkey.reachable);
                Some(within_deadline(read_own_check_runs(cache?)).await)
            }),
            Box::pin(async {
                if !ds.postgres.reachable {
                    return Err(UncheckedReason::DatastoreDown("postgres"));
                }
                within_deadline(read_global_runners(&self.pool, &self.server_products)).await
            }),
            Box::pin(async {
                let source = self.scheduled_jobs.as_ref()?;
                if !ds.valkey.reachable {
                    return Some(Err(UncheckedReason::DatastoreDown("valkey")));
                }
                Some(within_deadline(source.read(Utc::now())).await)
            }),
            Box::pin(read_clocks(
                ds.postgres.reachable.then_some(&self.pool),
                self.clickhouse
                    .as_deref()
                    .filter(|_| ds.clickhouse.reachable),
                self.cache.as_deref().filter(|_| ds.valkey.reachable),
            )),
            // What the last address check found, while it is fresh (#12976): a
            // fact read beside the checks, within the deadline, and none when it
            // is not there (`addressCheckRead`).
            Box::pin(async {
                let store = self
                    .address_check
                    .clone()
                    .unwrap_or_else(|| AddressCheckStore::new(self.cache.clone()));
                within_deadline(store.read(Utc::now())).await.ok().flatten()
            }),
            // What the last Network check found (#12778): a fact read beside
            // the checks, within the deadline, and none when it is not there.
            Box::pin(async {
                let store = self
                    .network_check
                    .clone()
                    .unwrap_or_else(|| NetworkCheckStore::new(self.cache.clone()));
                within_deadline(store.read(Utc::now())).await.ok().flatten()
            }),
            // What ClickHouse says it runs (#12893): a fact read beside the
            // checks, within the deadline, and none when it does not say.
            Box::pin(async {
                let client = self
                    .clickhouse
                    .as_deref()
                    .filter(|_| ds.clickhouse.reachable)?;
                within_deadline(read_clickhouse_version(client))
                    .await
                    .ok()
                    .flatten()
            }),
            // The inserts ClickHouse refused, as the processes that made them
            // keep them (#12765): read while Valkey answers, whether ClickHouse
            // does or not, and none when they cannot be read.
            Box::pin(async {
                self.clickhouse.as_ref()?;
                let backend = self
                    .cache
                    .as_deref()?
                    .as_valkey()
                    .filter(|_| ds.valkey.reachable)?;
                read_insert_refusals(backend, &self.insert_refusals_key, Utc::now())
                    .await
                    .ok()
            }),
        );

        CoreHealthReadings {
            valkey_health,
            postgres_health,
            clickhouse_health,
            receiving,
            own_checks,
            runners,
            scheduled_jobs,
            clocks,
            clickhouse_version,
            insert_refusals,
            last_address_check,
            network_check,
        }
    }

    async fn read_fleet_and_channel_inputs(
        &self,
        ds: &DatastoreProbeSnapshot,
    ) -> FleetAndChannelReadings {
        let (
            delivery,
            probe_fleet,
            shared_addresses,
            custom_channels,
            extended_channels,
            workspace_apps,
            twilio_callbacks,
            host_checks,
            processes,
            telemetry_refusals,
            realtime_connections,
            server_setup,
        ) = tokio::join!(
            Box::pin(async {
                let backend = self.cache.as_deref()?.as_valkey()?;
                if !ds.valkey.reachable {
                    return Some(Err(UncheckedReason::DatastoreDown("valkey")));
                }
                let ledger = DeliveryLedger::new(Arc::new(backend.clone()))
                    .with_prefix(&self.delivery_ledger_prefix);
                let now = Utc::now();
                let read = async {
                    ledger
                        .read_last_hour(now)
                        .await
                        .map(|minutes| delivery_facts(&minutes, now))
                };
                Some(within_deadline(read).await)
            }),
            Box::pin(async {
                let backend = self.cache.as_deref()?.as_valkey()?;
                if !ds.postgres.reachable {
                    return Some(Err(UncheckedReason::DatastoreDown("postgres")));
                }
                if !ds.valkey.reachable {
                    return Some(Err(UncheckedReason::DatastoreDown("valkey")));
                }
                let read = read_probe_fleet(&self.pool, backend, Utc::now());
                Some(within_deadline(read).await)
            }),
            Box::pin(async {
                if !ds.postgres.reachable {
                    return Err(UncheckedReason::DatastoreDown("postgres"));
                }
                within_deadline(read_shared_visitor_addresses(&self.pool, Utc::now())).await
            }),
            Box::pin(async {
                if !ds.postgres.reachable {
                    return Err(UncheckedReason::DatastoreDown("postgres"));
                }
                within_deadline(read_custom_channels_that_are_on(
                    &self.pool,
                    self.enterprise_features.as_ref(),
                ))
                .await
            }),
            Box::pin(async {
                let source = self.extended_channels.as_ref()?;
                if !ds.postgres.reachable {
                    return Some(Err(UncheckedReason::DatastoreDown("postgres")));
                }
                Some(within_deadline(source.channels()).await)
            }),
            Box::pin(async {
                let source = self.workspace_apps.as_ref()?;
                if !ds.postgres.reachable {
                    return Some(Err(UncheckedReason::DatastoreDown("postgres")));
                }
                Some(within_deadline(source.failures()).await)
            }),
            Box::pin(async {
                let cache = self.cache.as_deref()?;
                if !ds.postgres.reachable {
                    return Some(Err(UncheckedReason::DatastoreDown("postgres")));
                }
                if cache.as_valkey().is_some() && !ds.valkey.reachable {
                    return Some(Err(UncheckedReason::DatastoreDown("valkey")));
                }
                Some(within_deadline(read_twilio_callbacks(&self.pool, cache, Utc::now())).await)
            }),
            Box::pin(async {
                if !ds.postgres.reachable {
                    return Err(UncheckedReason::DatastoreDown("postgres"));
                }
                within_deadline(read_host_checks(&self.pool)).await
            }),
            Box::pin(async {
                let backend = self.cache.as_deref()?.as_valkey()?;
                if !ds.valkey.reachable {
                    return Some(Err(UncheckedReason::DatastoreDown("valkey")));
                }
                let now = Utc::now();
                // This process's own view, live, as the Node release's read took it.
                let own = crate::process_registry::running().map(|registry| registry.own_view(now));
                let read = read_fleet(
                    backend,
                    &self.process_registry_keys,
                    own,
                    now,
                    crate::health_catalogue::install_kind_name(self.install_kind),
                );
                Some(within_deadline(read).await)
            }),
            Box::pin(async {
                let backend = self.cache.as_deref()?.as_valkey()?;
                if !ds.valkey.reachable {
                    return Some(Err(UncheckedReason::DatastoreDown("valkey")));
                }
                let fleet = TelemetryIngestRefusalsFleet::new(Arc::new(backend.clone()))
                    .with_keys(self.telemetry_refusals_keys.clone());
                let read = async {
                    read_telemetry_ingest_refusals(
                        &fleet,
                        ds.postgres.reachable.then_some(&self.pool),
                        self.telemetry_refused_from_percent,
                    )
                    .await
                    .map_err(|err| err.to_string())
                };
                Some(within_deadline(read).await)
            }),
            Box::pin(async {
                let backend = self.cache.as_deref()?.as_valkey()?;
                if !ds.valkey.reachable {
                    return Some(Err(UncheckedReason::DatastoreDown("valkey")));
                }
                let read = async {
                    read_realtime_connections(backend, &self.realtime_connections_keys, Utc::now())
                        .await
                        .map_err(|err| err.to_string())
                };
                Some(within_deadline(read).await)
            }),
            // The server setup checklist, as `GET /global-config/setup-checklist`
            // answers it: every fact it reads is in PostgreSQL.
            Box::pin(async {
                let source = self.server_setup.as_ref()?;
                if !ds.postgres.reachable {
                    return Some(Err(UncheckedReason::DatastoreDown("postgres")));
                }
                Some(within_deadline(source.checklist()).await)
            }),
        );

        FleetAndChannelReadings {
            delivery,
            probe_fleet,
            shared_addresses,
            custom_channels,
            extended_channels,
            workspace_apps,
            twilio_callbacks,
            host_checks,
            processes,
            telemetry_refusals,
            realtime_connections,
            server_setup,
        }
    }

    fn apply_concurrent_findings(
        &self,
        checks: &mut Checks,
        ds: &DatastoreProbeSnapshot,
        core: CoreHealthReadings,
        fleet: FleetAndChannelReadings,
    ) -> AppliedFindingsContext {
        let postgres_health = core.postgres_health.map(|snapshot| PostgresHealthSnapshot {
            disk_full_write: ds.disk_full_write.clone(),
            ..snapshot
        });
        self.judge_postgres_health(checks, postgres_health);
        self.judge_clickhouse_health(checks, core.clickhouse_health);
        // The inserts ClickHouse refused of late, a finding a reason.
        for found in insert_refusal_findings(
            core.insert_refusals.as_deref().unwrap_or_default(),
            self.install_kind,
        ) {
            checks.push(found);
        }
        // The datastores' versions against those OneUptime runs on (#12893):
        // Valkey's from the INFO its health was read from.
        let valkey_version = match &core.valkey_health {
            Some(Ok(Ok((info, _)))) => info.valkey_version.clone(),
            _ => None,
        };
        let versions = versions_of(
            ds.postgres.server_version.as_deref(),
            core.clickhouse_version.as_deref(),
            valkey_version.as_deref(),
            self.datastore_versions_read_on,
        );
        for found in datastore_version_findings(&versions, self.install_kind) {
            checks.push(found);
        }
        // Health's own reading of Valkey's memory, which the telemetry refusals read too.
        let own_valkey_memory = match &core.valkey_health {
            Some(Ok(Ok((info, _)))) => Some(TelemetryQueueValkeyMemory {
                used_memory_in_bytes: info.used_memory,
                max_memory_in_bytes: info.max_memory,
            }),
            _ => None,
        };
        self.judge_telemetry_refusals(
            checks,
            fleet.telemetry_refusals,
            own_valkey_memory,
            ds.valkey.reachable,
        );
        self.judge_realtime_connections(
            checks,
            fleet.realtime_connections,
            core.last_address_check.and_then(|result| result.proxy),
        );
        // The hosts the last Network check could not reach (`networkFindings`).
        for found in network_findings(core.network_check.as_ref(), self.install_kind) {
            checks.push(found);
        }
        let unreachable: Vec<&str> = [
            (ds.clickhouse.reachable, "ClickHouse"),
            (ds.valkey.reachable, "Valkey"),
        ]
        .into_iter()
        .filter_map(|(reachable, name)| (!reachable).then_some(name))
        .collect();
        // Runners are silent by the time OneUptime was receiving, where that is known.
        let silent_before = match &core.receiving {
            Ok(Ok(history)) => history.silent_before(RUNNER_ALIVE_WINDOW),
            _ => Utc::now() - RUNNER_ALIVE_WINDOW,
        };
        let history = match &core.receiving {
            Ok(Ok(history)) => Some(history),
            _ => None,
        };
        self.judge_valkey_health(checks, core.valkey_health, history);
        self.judge_receiving(checks, core.receiving, &unreachable);
        match core.runners {
            Ok(Ok(runners)) => {
                for found in global_runner_findings(&runners, silent_before, self.install_kind) {
                    checks.push(found);
                }
            }
            Ok(Err(err)) => checks.failed(GLOBAL_RUNNERS_CHECK, err),
            Err(reason) => checks.not_run(GLOBAL_RUNNERS_CHECK, reason),
        }
        // What the global probes' checks judge each by (#12772, #12962): what
        // its copies reported, and since when this server's release runs here.
        let fleet_replicas: BTreeMap<String, Vec<ReplicaDiagnostics>> = match &fleet.probe_fleet {
            Some(Ok(Ok(fleet))) => fleet
                .iter()
                .map(|probe| (probe.probe_id.clone(), probe.replicas.clone()))
                .collect(),
            _ => BTreeMap::new(),
        };
        let server_release_since = match &fleet.processes {
            Some(Ok(Ok(fleet))) => release_since(&fleet.running, &self.app_version),
            _ => None,
        };
        self.judge_processes(checks, fleet.processes);
        self.judge_delivery(checks, fleet.delivery);
        self.judge_probe_fleet(checks, fleet.probe_fleet);
        self.judge_shared_addresses(checks, fleet.shared_addresses);
        self.judge_custom_channels(checks, fleet.custom_channels);
        self.judge_extended_channels(checks, fleet.extended_channels);
        self.judge_workspace_apps(checks, fleet.workspace_apps);
        self.judge_server_setup(checks, fleet.server_setup);
        self.judge_twilio_callbacks(checks, fleet.twilio_callbacks);
        let host_checks = self.judge_host_checks(checks, fleet.host_checks);
        match core.own_checks {
            Some(Ok(Ok(runs))) => {
                let late =
                    own_checks_finding(&runs, self.watching_since, Utc::now(), self.install_kind);
                if let Some(found) = late {
                    checks.push(found);
                }
            }
            Some(Ok(Err(err))) => checks.failed(OWN_CHECKS_CHECK, err),
            Some(Err(reason)) => checks.not_run(OWN_CHECKS_CHECK, reason),
            None if self.cache.is_some() => {
                checks.not_run(OWN_CHECKS_CHECK, UncheckedReason::DatastoreDown("valkey"));
            }
            None => checks.not_made(OWN_CHECKS_CHECK, "Valkey is not set up on this server"),
        }
        if ds.postgres.reachable || ds.clickhouse.reachable || ds.valkey.reachable {
            self.judge_clocks(checks, &core.clocks);
        } else {
            checks.not_run(CLOCKS_CHECK, UncheckedReason::DatastoreDown("postgres"));
        }

        AppliedFindingsContext {
            fleet_replicas,
            server_release_since,
            host_checks,
        }
    }
}

struct HealthReportInputs {
    ds: DatastoreProbeSnapshot,
    migrations: MigrationHealthStatus,
    queues: QueueHealthStatus,
    workers: WorkerHealthStatus,
    probes: ProbeFleetHealthStatus,
    self_heartbeat: Option<InstallationHealthSelfHeartbeat>,
    host_checks: Option<Value>,
}

fn finish_health_report(checks: Checks, inputs: HealthReportInputs) -> InstallationHealthReport {
    let HealthReportInputs {
        ds,
        migrations,
        queues,
        workers,
        probes,
        self_heartbeat,
        host_checks,
    } = inputs;
    let Checks {
        mut findings,
        not_run,
    } = checks;
    findings.extend(
        not_run
            .iter()
            .filter_map(|(check, reason)| unchecked_finding(check, reason)),
    );
    // Every finding, worst first, as Node's `evaluate` answered: what to fix, then what is
    // worth a look, each level in the order its checks found them.
    findings.sort_by_key(|finding| finding.level.rank());
    let mut checked = Vec::new();
    let mut unchecked_checks = Vec::new();
    for entry in &catalogue().checks {
        let check = entry.check.as_str();
        if check == QUEUE_VALKEY_CHECK {
            continue;
        }
        match not_run.get(check) {
            Some(reason) => unchecked_checks.push(unchecked(check, reason)),
            None if CHECKS_MADE.contains(&check) => checked.push(check.to_string()),
            None => unchecked_checks.push(unchecked(
                check,
                &UncheckedReason::NotMade(NOT_MADE_BY_THIS_RELEASE.to_string()),
            )),
        }
    }

    let status_findings: Vec<InstallationHealthFinding> = findings
        .iter()
        .map(|f| InstallationHealthFinding {
            id: f.id.clone(),
            level: f.level,
        })
        .collect();
    let status_health = judge_status_health(&status_findings);
    let status = if findings
        .iter()
        .any(|f| f.level == InstallationHealthLevel::Fix)
    {
        OverallHealthStatus::Unhealthy
    } else if findings
        .iter()
        .any(|f| f.level == InstallationHealthLevel::Warn)
    {
        OverallHealthStatus::Degraded
    } else {
        OverallHealthStatus::Healthy
    };

    InstallationHealthReport {
        status,
        status_health,
        checked_at: Utc::now(),
        findings,
        checked,
        unchecked: unchecked_checks,
        postgres: ds.postgres,
        clickhouse: ds.clickhouse,
        valkey: ds.valkey,
        migrations,
        queues,
        workers,
        probes,
        self_heartbeat,
        host_checks,
    }
}
