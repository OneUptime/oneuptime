//! Individual datastore, queue, fleet, certificate, and runtime checks for `PgInstallationHealthFindings`.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_config::setup::InstallKind;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::node_takeover::queues_unread_since;
use ou_jobs::{
    queue_of, PgJobQueue, OVERDUE_SCHEDULED_JOB_AFTER, QUEUE_OF_SQL, QUEUE_WORKER_HEARTBEAT_PREFIX,
};
use serde::Deserialize;
use serde_json::Value;
use uuid::Uuid;

use crate::address_check::AddressCheckProxy;
use crate::clickhouse_health::{
    clickhouse_health_findings, ClickhouseHealthSnapshot, CLICKHOUSE_HEALTH_CHECK,
};
use crate::clickhouse_replica_disks::read_replica_disks;
use crate::clickhouse_schema::clickhouse_schema_finding;
use crate::clock_skew::{clock_findings, ClockReading};
use crate::custom_channels::{custom_channel_findings, CustomChannelFact, CUSTOM_CHANNELS_CHECK};
use crate::custom_domain_renewals::{custom_domain_certificate_finding, read_failing_renewals};
use crate::datastore_failure::{Datastore, DatastoreFailure};
use crate::datastore_ping::ping;
use crate::delivery_ledger::{
    notification_delivery_findings, DeliveryFacts, NOTIFICATION_DELIVERY_CHECK,
};
use crate::enterprise_license::{enterprise_license_findings, ENTERPRISE_LICENSE_CHECK};
use crate::extended_channels::{
    extended_sending_channel_findings, ExtendedChannelFacts, EXTENDED_SENDING_CHANNELS_CHECK,
};
use crate::global_probe_release::{
    global_probe_release_findings, read_global_probe_releases, ReplicaRelease,
};
use crate::global_probes_behind::{probe_behind_findings, run_by, BehindProbe};
use crate::global_probes_disconnected::{is_left_behind, monitors_of_probes};
use crate::health_catalogue::{
    catalogue, finding, format_bytes, format_time, HealthAction, HealthFinding, UncheckedReason,
    NOT_MADE_BY_THIS_RELEASE,
};
use crate::host_checks::{
    host_check_findings, host_checks_facts, host_checks_lines, HostChecksReport, HOST_CHECKS_CHECK,
};
use crate::postgres_health::{
    postgres_health_findings, PostgresHealthSnapshot, POSTGRES_HEALTH_CHECK,
};
use crate::probe_behind::read_global_probes_behind;
use crate::probe_behind::BEHIND_ON_DEVICE_POLLS;
use crate::probe_fleet::{probe_fleet_findings, FleetProbe, ReplicaDiagnostics, PROBE_FLEET_CHECK};
use crate::probe_work_refusals::{probe_work_findings, read_work_refusals};
use crate::process_health::{process_findings, ProcessFleet, PROCESSES_CHECK};
use crate::queue_health::{read_waiting_jobs, JobsWaitFor, QueueFindings, QueueLoad, WaitingJobs};
use crate::realtime_connections::{
    realtime_connection_findings_behind, RealtimeConnections, REALTIME_CONNECTIONS_CHECK,
};
use crate::receiving_history::{
    receiving_findings, unchecked_receiving_finding, ReceivingHistory, RECEIVING_CHECK,
};
use crate::runtime_config::{
    read_key_check, runtime_config_findings, RuntimeConfigContext, RuntimeConfigRead,
    RUNTIME_CONFIG_CHECK,
};
use crate::scheduled_jobs::{
    scheduled_job_findings, ScheduledJobsRead, ScheduledJobsUnread, SCHEDULED_JOBS_CHECK,
};
use crate::server_setup::{
    setup_findings, unreadable_of, with_scrubbed_reasons, SERVER_SETUP_CHECK,
};
use crate::shared_visitor_addresses::{
    shared_visitor_address_findings, SharedVisitorAddress, SHARED_VISITOR_ADDRESSES_CHECK,
};
use crate::status_health::InstallationHealthLevel;
use crate::telemetry_refusals::{
    telemetry_refused_findings, TelemetryIngestRefusals, TelemetryQueueValkeyMemory,
    TELEMETRY_REFUSALS_CHECK,
};
use crate::tls_certificates::{
    check_served_certificate, read_primary_host_tls_certificate_issues,
    served_certificate_findings, tls_certificate_findings, TLS_CERTIFICATES_CHECK,
};
use crate::twilio_callbacks::{twilio_callback_findings, TwilioCallbacks, TWILIO_CALLBACKS_CHECK};
use crate::update_available::update_available_finding;
use crate::upgrade_health::{upgrade_finding, Upgrade};
use crate::valkey_health::{valkey_health_findings, VALKEY_HEALTH_CHECK};
use crate::workspace_apps::{
    workspace_app_findings, WorkspaceAppFailureFact, WORKSPACE_APPS_CHECK,
};

use super::*;

impl PgInstallationHealthFindings {
    /// What was read of Valkey's health. `receiving` tells a Valkey that
    /// restarted from one that started with OneUptime.
    pub(super) fn judge_valkey_health(
        &self,
        checks: &mut Checks,
        read: Option<Result<ValkeyRead, UncheckedReason>>,
        receiving: Option<&ReceivingHistory>,
    ) {
        match read {
            Some(Ok(Ok((info, window)))) => {
                for found in valkey_health_findings(
                    &info,
                    window,
                    self.telemetry_refused_from_percent,
                    receiving,
                    self.install_kind,
                ) {
                    checks.push(found);
                }
            }
            Some(Ok(Err(err))) => checks.failed(VALKEY_HEALTH_CHECK, err),
            Some(Err(reason)) => checks.not_run(VALKEY_HEALTH_CHECK, reason),
            None => checks.leave_out(VALKEY_HEALTH_CHECK),
        }
    }

    /// What was read of PostgreSQL's health, and what could not be.
    pub(super) fn judge_postgres_health(
        &self,
        checks: &mut Checks,
        read: Result<PostgresHealthSnapshot, UncheckedReason>,
    ) {
        match read {
            Ok(snapshot) => {
                for found in
                    postgres_health_findings(&snapshot, &self.postgres_health, self.install_kind)
                {
                    checks.push(found);
                }
                if !snapshot.unread.is_empty() {
                    checks.failed(POSTGRES_HEALTH_CHECK, snapshot.unread.join("; "));
                }
            }
            Err(reason) => checks.not_run(POSTGRES_HEALTH_CHECK, reason),
        }
    }

    /// What was read of ClickHouse's health, and what could not be.
    pub(super) fn judge_clickhouse_health(
        &self,
        checks: &mut Checks,
        read: Option<Result<ClickhouseHealthSnapshot, UncheckedReason>>,
    ) {
        match read {
            Some(Ok(snapshot)) => {
                for found in clickhouse_health_findings(&snapshot, self.install_kind) {
                    checks.push(found);
                }
                if !snapshot.unread.is_empty() {
                    checks.failed(CLICKHOUSE_HEALTH_CHECK, snapshot.unread.join("; "));
                }
            }
            Some(Err(reason)) => checks.not_run(CLICKHOUSE_HEALTH_CHECK, reason),
            None => checks.not_made(
                CLICKHOUSE_HEALTH_CHECK,
                "ClickHouse is not set up on this server",
            ),
        }
    }

    /// When OneUptime was not receiving in the last day, and the telemetry
    /// it lost: a record that could not be read is a finding, as neither was
    /// looked at.
    pub(super) fn judge_receiving(
        &self,
        checks: &mut Checks,
        read: Result<Result<ReceivingHistory, sqlx::Error>, UncheckedReason>,
        unreachable: &[&str],
    ) {
        match read {
            Ok(Ok(history)) => {
                for found in receiving_findings(&history, unreachable, self.install_kind) {
                    checks.push(found);
                }
            }
            Ok(Err(err)) => {
                tracing::warn!(
                    "AdminHealth: could not read when OneUptime was not receiving, so neither its downtime nor its lost telemetry is checked: {err}"
                );
                checks.push(unchecked_receiving_finding(self.install_kind));
                checks.not_run(
                    RECEIVING_CHECK,
                    UncheckedReason::NotMade(first_line(&err.to_string())),
                );
            }
            Err(reason) => checks.not_run(RECEIVING_CHECK, reason),
        }
    }

    /// The scheduled jobs that do not run, keep failing or are skipped, but
    /// those of a queue nothing works, whose own finding says so.
    pub(super) fn judge_scheduled_jobs(
        &self,
        checks: &mut Checks,
        read: Option<Result<Result<ScheduledJobsRead, ScheduledJobsUnread>, UncheckedReason>>,
        queues: &QueueHealthStatus,
    ) {
        match read {
            Some(Ok(Ok(jobs))) => {
                let stalled: Vec<String> = queues
                    .by_queue
                    .iter()
                    .filter(|(_, queue)| {
                        queue.workers == Some(0) || queue.overdue.is_some_and(|overdue| overdue > 0)
                    })
                    .map(|(name, _)| name.clone())
                    .collect();
                for found in scheduled_job_findings(&jobs, &stalled, Utc::now(), self.install_kind)
                {
                    checks.push(found);
                }
            }
            Some(Ok(Err(ScheduledJobsUnread::RecordsUnreadable(err)))) => {
                checks.failed(SCHEDULED_JOBS_CHECK, err);
            }
            Some(Ok(Err(ScheduledJobsUnread::NoJobsHere))) | None => {
                checks.not_made(
                    SCHEDULED_JOBS_CHECK,
                    "the server that checked does not run the background jobs",
                );
            }
            Some(Err(reason)) => checks.not_run(SCHEDULED_JOBS_CHECK, reason),
        }
    }

    /// The clocks that were read, beside this app's.
    pub(super) fn judge_clocks(&self, checks: &mut Checks, readings: &[ClockReading]) {
        for found in clock_findings(readings, self.install_kind) {
            checks.push(found);
        }
    }

    /// The heartbeat URL that did not take the last heartbeat
    /// (`selfHeartbeatFindings`): worth a look.
    pub(super) async fn check_self_heartbeat(
        &self,
        checks: &mut Checks,
    ) -> Option<InstallationHealthSelfHeartbeat> {
        let host = self.self_heartbeat_host.as_ref()?;
        let last_attempt = match self.cache.as_ref() {
            Some(cache) => match cache.get(SELF_HEARTBEAT_CACHE_KEY).await {
                Ok(raw) => raw.and_then(|raw| parse_self_heartbeat_attempt(&raw)),
                Err(err) => {
                    checks.failed("self-heartbeat", err);
                    None
                }
            },
            None => None,
        };
        if let Some(attempt) = last_attempt
            .as_ref()
            .filter(|a| !is_self_heartbeat_taken(a))
        {
            let catalogue = catalogue();
            let mut built = finding(
                "self-heartbeat-not-taken",
                InstallationHealthLevel::Warn,
                self.install_kind,
            )
            .guide_path(if self.install_kind == InstallKind::Kubernetes {
                catalogue.guide("selfHeartbeatOnKubernetes")
            } else {
                catalogue.guide("selfHeartbeat")
            });
            if let Some(code) = attempt.status_code {
                built = built.value("status", code.to_string());
                // It requires a secret, and got none or a wrong one (`isSecretRefused`).
                built = if matches!(code, 401 | 403) {
                    built
                        .words(catalogue.sentence("selfHeartbeatSecretRefused"))
                        .fix(&catalogue.install_words("selfHeartbeatSecretFix", self.install_kind))
                } else {
                    built.words(catalogue.sentence("selfHeartbeatRefused"))
                };
            }
            if let Some(at) = DateTime::parse_from_rfc3339(&attempt.at)
                .ok()
                .map(|at| at.with_timezone(&Utc))
            {
                built = built.time("time", at);
            }
            checks.push(built.build());
        }
        Some(InstallationHealthSelfHeartbeat {
            host: host.clone(),
            last_attempt,
        })
    }

    /// ClickHouse, and its fullest disk when it is short of room (`diskFindings`).
    pub(super) async fn check_clickhouse(&self, checks: &mut Checks) -> ClickHouseHealthStatus {
        let Some(ref ch) = self.clickhouse else {
            for check in ["clickhouse", "clickhouse-disk"] {
                checks.not_made(check, "ClickHouse is not set up on this server");
            }
            return ClickHouseHealthStatus {
                configured: false,
                reachable: false,
                latency_ms: None,
                disks: Vec::new(),
                error: None,
            };
        };

        let start = Instant::now();
        // A query, as OneUptime's own are: `/ping` answers whatever the password.
        match ping(ch.execute("SELECT 1"), DatastoreFailure::of_clickhouse).await {
            Ok(_) => {
                let latency_ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(0);
                let mut disks = Vec::new();
                #[derive(Deserialize)]
                struct DiskRow {
                    name: String,
                    #[serde(default)]
                    free_space: serde_json::Value,
                    #[serde(default)]
                    total_space: serde_json::Value,
                }
                let parse_u64 = |v: &serde_json::Value| -> u64 {
                    v.as_u64()
                        .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
                        .unwrap_or(0)
                };
                match ch
                    .query_json_rows::<DiskRow>(
                        "SELECT name, free_space, total_space FROM system.disks",
                    )
                    .await
                {
                    Ok(rows) => {
                        for row in rows {
                            let free = parse_u64(&row.free_space);
                            let total = parse_u64(&row.total_space);
                            let used_percent = if total > 0 {
                                ((total.saturating_sub(free) as f64) / (total as f64)) * 100.0
                            } else {
                                0.0
                            };
                            disks.push(ClickHouseDiskStatus {
                                name: row.name,
                                free_bytes: free,
                                total_bytes: total,
                                used_percent: (used_percent * 10.0).round() / 10.0,
                            });
                        }
                        let found = self.disk_findings(checks, ch, &disks).await;
                        // Their fix is offered when automatic pruning is off.
                        let is_pruning_off =
                            !found.is_empty() && self.is_clickhouse_pruning_off().await;
                        for mut found in found {
                            if is_pruning_off {
                                found.action = Some(HealthAction::new(
                                    "enable-clickhouse-pruning",
                                    std::collections::BTreeMap::new(),
                                ));
                            }
                            checks.push(found);
                        }
                    }
                    Err(err) => checks.failed("clickhouse-disk", err),
                }
                ClickHouseHealthStatus {
                    configured: true,
                    reachable: true,
                    latency_ms: Some(latency_ms),
                    disks,
                    error: None,
                }
            }
            Err(err) => {
                let latency_ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(0);
                let admin_path = catalogue().admin_path("clickhouse");
                checks.push(err.finding(Datastore::ClickHouse, admin_path, self.install_kind));
                checks.not_run(
                    "clickhouse-disk",
                    UncheckedReason::DatastoreDown("clickhouse"),
                );
                ClickHouseHealthStatus {
                    configured: true,
                    reachable: false,
                    latency_ms: Some(latency_ms),
                    disks: Vec::new(),
                    error: Some(err.to_string()),
                }
            }
        }
    }

    /// Whether automatic pruning of ClickHouse is off, as the server's
    /// settings say (`isClickhousePruningOn`): not when they cannot be read.
    pub(super) async fn is_clickhouse_pruning_off(&self) -> bool {
        sqlx::query_scalar::<_, Option<bool>>(
            r#"SELECT "clickhouseDataPruningEnabled" FROM "GlobalConfig"
               WHERE "_id" = '00000000-0000-0000-0000-000000000000' AND "deletedAt" IS NULL"#,
        )
        .fetch_optional(&self.pool)
        .await
        .is_ok_and(|enabled| enabled.flatten() != Some(true))
    }

    /// ClickHouse's disks (`diskFindings`): the fullest, when it is short of
    /// room, and the one that fills soonest, within two weeks (#12799) - one
    /// finding a disk, the forecast's when it names the fullest. The disks of
    /// every replica that answers, named by their node; `checks` is told of
    /// those that do not. Where the replicas could not be read at all, it is
    /// told why, and the disks of the replica asked are judged.
    pub(super) async fn disk_findings(
        &self,
        checks: &mut Checks,
        client: &ClickHouseClient,
        local: &[ClickHouseDiskStatus],
    ) -> Vec<HealthFinding> {
        let now = Utc::now();
        let (replicas, forecast_reads) = tokio::join!(
            within_deadline(read_replica_disks(client, &self.clickhouse_cluster)),
            within_deadline(
                crate::clickhouse_growth::read_clickhouse_disk_forecast_reads(
                    client,
                    &self.clickhouse_cluster,
                    Some(&self.pool),
                    now,
                    Some(crate::clickhouse_growth::CLICKHOUSE_DISK_OUTLOOKS_DOCTOR_WAIT),
                )
            ),
        );
        let disks = match replicas {
            Ok(Ok(read)) => {
                if !read.unanswered.is_empty() {
                    let away = UncheckedReason::ReplicasUnanswered(read.unanswered);
                    checks.not_run("clickhouse-disk", away);
                }
                read.disks
            }
            Ok(Err(error)) => {
                checks.failed("clickhouse-disk", error);
                Vec::new()
            }
            Err(reason) => {
                checks.not_run("clickhouse-disk", reason);
                Vec::new()
            }
        };
        let disk_pairs: Vec<(
            ClickHouseDiskStatus,
            crate::clickhouse_growth::ClickhouseDiskForecastInput,
        )> = if disks.is_empty() {
            local
                .iter()
                .map(|disk| {
                    let (host, disk_name) = match disk.name.rsplit_once(' ') {
                        Some((h, d)) => (h.to_string(), d.to_string()),
                        None => (String::new(), disk.name.clone()),
                    };
                    let used_f = disk.total_bytes.saturating_sub(disk.free_bytes) as f64;
                    let input = crate::clickhouse_growth::ClickhouseDiskForecastInput {
                        host,
                        disk_name,
                        used_in_bytes: used_f,
                        total_in_bytes: disk.total_bytes as f64,
                    };
                    (disk.clone(), input)
                })
                .collect()
        } else {
            disks
                .into_iter()
                .map(|disk| {
                    let total = disk.total_space as u64;
                    let used_f = (disk.total_space - disk.free_space).max(0.0);
                    let used = used_f as u64;
                    let status = ClickHouseDiskStatus {
                        name: crate::instance_capacity::clickhouse_disk_scope(
                            &disk.host,
                            &disk.disk_name,
                        ),
                        free_bytes: total.saturating_sub(used),
                        total_bytes: total,
                        used_percent: used as f64 / total as f64 * 100.0,
                    };
                    let input = crate::clickhouse_growth::ClickhouseDiskForecastInput {
                        host: disk.host,
                        disk_name: disk.disk_name,
                        used_in_bytes: used_f,
                        total_in_bytes: disk.total_space,
                    };
                    (status, input)
                })
                .collect()
        };
        let disks: Vec<ClickHouseDiskStatus> = disk_pairs
            .iter()
            .map(|(status, _)| status.clone())
            .collect();
        let reads = forecast_reads.unwrap_or_default();
        let forecast =
            crate::clickhouse_disk_forecast::soonest_to_fill_from_reads(&disk_pairs, &reads, now)
                .map(|soonest| {
                    crate::clickhouse_disk_forecast::forecast_finding(
                        &soonest,
                        self.thresholds.disk_fix_free_percent,
                        self.install_kind,
                    )
                });
        let mut found = Vec::new();
        if let Some(fullest) = self.fullest_disk_finding(&disks) {
            let is_forecast = forecast
                .as_ref()
                .is_some_and(|forecast| forecast.values.get("disk") == fullest.values.get("disk"));
            if !is_forecast {
                found.push(fullest);
            }
        }
        found.extend(forecast);
        found
    }

    pub(super) fn fullest_disk_finding(
        &self,
        disks: &[ClickHouseDiskStatus],
    ) -> Option<HealthFinding> {
        let (disk, free_percent) = disks
            .iter()
            .filter(|disk| disk.total_bytes > 0)
            .map(|disk| {
                let free_percent = (disk.free_bytes as f64 / disk.total_bytes as f64) * 100.0;
                (disk, free_percent)
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))?;
        if free_percent >= self.thresholds.disk_warn_free_percent {
            return None;
        }
        let level = if free_percent < self.thresholds.disk_fix_free_percent {
            InstallationHealthLevel::Fix
        } else {
            InstallationHealthLevel::Warn
        };
        Some(
            finding("clickhouse-disk", level, self.install_kind)
                .fix(&catalogue().clickhouse_disk_fix_of(self.install_kind))
                .value("disk", disk.name.clone())
                .value("free", format_bytes(disk.free_bytes))
                .value("total", format_bytes(disk.total_bytes))
                .admin_path(catalogue().admin_path("clickhouse"))
                .build(),
        )
    }

    /// The server's cache, which live updates and the locks use, and its Valkey: a server
    /// without one keeps the cache itself, and nothing is asked of a Valkey there.
    pub(super) async fn check_valkey(&self, checks: &mut Checks) -> CacheProbe {
        let no_valkey = ValkeyHealthStatus {
            configured: false,
            reachable: false,
            latency_ms: None,
            error: None,
        };
        let Some(cache) = &self.cache else {
            checks.leave_out("valkey");
            return CacheProbe {
                answers: false,
                valkey: no_valkey,
            };
        };

        let start = Instant::now();
        let answer = ping(
            cache.get("ou-admin:health-ping"),
            DatastoreFailure::of_valkey,
        )
        .await;
        let latency_ms = Some(u64::try_from(start.elapsed().as_millis()).unwrap_or(0));
        let error = match answer {
            Ok(_) if cache.as_valkey().is_none() => {
                checks.leave_out("valkey");
                return CacheProbe {
                    answers: true,
                    valkey: no_valkey,
                };
            }
            Ok(_) => None,
            Err(err) => {
                let admin_path = catalogue().admin_path("redis");
                checks.push(err.finding(Datastore::Valkey, admin_path, self.install_kind));
                Some(err.to_string())
            }
        };
        CacheProbe {
            answers: error.is_none(),
            valkey: ValkeyHealthStatus {
                configured: true,
                reachable: error.is_none(),
                latency_ms,
                error,
            },
        }
    }

    /// The migrations, as the Migrations page reads them
    /// (`getInstallationHealthFacts`' migrations): those this release holds
    /// that the database has not applied - its schema and data migrations -
    /// and, when one of them failed, its latest failure (`migrationFindings`);
    /// a startup migration that failed (`startupMigrationFindings`); and those
    /// the database has that this release does not know - a newer release
    /// migrated it (`databaseAheadFindings`). Where this server applies the
    /// migrations as it starts, a pending or failed one offers to run them
    /// again (`InstallationHealthFindingActions`).
    /// The migrations (`migrationFindings`, `upgradeFindings`,
    /// `clickhouseSchemaFindings`, `startupMigrationFindings`,
    /// `databaseAheadFindings`), and the upgrade to a newer release that has
    /// not finished, which the version check reads too.
    pub(super) async fn check_migrations(
        &self,
        checks: &mut Checks,
    ) -> (MigrationHealthStatus, Option<Upgrade>) {
        let last_migrated_version: Option<String> = sqlx::query_scalar(
            r#"
            SELECT "lastMigratedVersion"
            FROM "GlobalConfig"
            WHERE "_id" = '00000000-0000-0000-0000-000000000000'
              AND "deletedAt" IS NULL
            "#,
        )
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten();

        let applied: Result<Vec<(String, Option<i64>)>, sqlx::Error> = sqlx::query_as(
            r#"SELECT "name", "timestamp"::bigint FROM "migrations" ORDER BY "id" ASC"#,
        )
        .fetch_all(&self.pool)
        .await;
        let own_count: u64 =
            sqlx::query_scalar::<_, i64>(r#"SELECT COUNT(*) FROM "ou_schema_migrations""#)
                .fetch_one(&self.pool)
                .await
                .ok()
                .and_then(|count| u64::try_from(count).ok())
                .unwrap_or(0);

        let applied = match applied {
            Ok(applied) => applied,
            Err(err) => {
                checks.failed("migrations", err);
                let status = MigrationHealthStatus {
                    last_migrated_version,
                    ..MigrationHealthStatus::default()
                };
                return (status, None);
            }
        };
        let status = MigrationHealthStatus {
            table_present: true,
            applied_count: u64::try_from(applied.len())
                .unwrap_or(0)
                .saturating_add(own_count),
            latest_migration: applied.last().map(|(name, _)| name.clone()),
            last_migrated_version,
        };

        let Some(shipped) = self.known_migrations.as_ref() else {
            checks.failed(
                "migrations",
                "this server was not told which migrations its release holds",
            );
            return (status, None);
        };
        let records = crate::migration_status::MigrationRecords::read(&self.pool).await;
        let answer = crate::migration_status::migration_status(
            &self.app_version,
            &shipped.schema,
            &shipped.data,
            records,
            Utc::now(),
        );
        let facts = MigrationFacts::read(&answer);
        for reason in &facts.unread {
            checks.failed("migrations", reason);
        }
        for finding in self.migration_findings(&facts) {
            checks.push(finding);
        }
        (status, facts.upgrade)
    }

    /// The findings of the migrations `facts` (`migrationFindings`,
    /// `startupMigrationFindings`, `databaseAheadFindings`).
    pub(super) fn migration_findings(&self, facts: &MigrationFacts) -> Vec<HealthFinding> {
        let catalogue = catalogue();
        let mut findings = Vec::new();
        // The fix runs them again on this install: the migrate Job's, on Kubernetes (#12889).
        let fix_on = &self.migration_fix_on;
        let rerun = self
            .applies_migrations
            .then(|| HealthAction::new("rerun-pending-migrations", BTreeMap::new()));
        if facts.pending > 0 {
            let built = match &facts.failure {
                Some(failure) => finding(
                    "migration-failed",
                    InstallationHealthLevel::Fix,
                    fix_on.install_kind.unwrap_or(self.install_kind),
                )
                .value("name", failure.name.clone())
                .value(
                    "time",
                    failure
                        .at
                        .map_or_else(|| UNKNOWN_DATE.to_string(), format_time),
                )
                .value("reason", failure.reason.clone()),
                None => finding(
                    "migrations-pending",
                    InstallationHealthLevel::Warn,
                    fix_on.install_kind.unwrap_or(self.install_kind),
                )
                .value("count", facts.pending.to_string()),
            };
            let mut built = fix_on
                .values
                .iter()
                .fold(built, |built, (key, value)| built.value(key, value.clone()))
                .admin_path(catalogue.admin_path("migrations"))
                .guide_path(catalogue.guide("runMigrationsAgain"));
            if let Some(rerun) = rerun.clone() {
                built = built.action(rerun);
            }
            findings.push(built.build());
        }
        // An upgrade to a newer release that has not finished (#12883).
        if let Some(upgrade) = &facts.upgrade {
            findings.push(upgrade_finding(
                upgrade,
                &self.app_version,
                self.install_kind,
                fix_on,
            ));
        }
        // What the latest ClickHouse schema sync could not do (#12891).
        if let Some(found) = facts
            .clickhouse_schema
            .as_ref()
            .and_then(|schema| clickhouse_schema_finding(schema, self.install_kind))
        {
            findings.push(found);
        }
        if let Some(failure) = &facts.startup_failure {
            let built = finding(
                "startup-migration-failed",
                InstallationHealthLevel::Fix,
                self.install_kind,
            )
            .value("name", failure.name.clone())
            .value("reason", failure.reason.clone());
            let built = match failure.at {
                Some(at) => built.time("time", at),
                None => built.value("time", UNKNOWN_DATE),
            };
            findings.push(built.admin_path(catalogue.admin_path("migrations")).build());
        }
        if let Some(ahead) = &facts.ahead {
            let mut built = finding(
                "database-newer-than-app",
                InstallationHealthLevel::Warn,
                self.install_kind,
            )
            .plural("migrations", catalogue.plural("migrations", ahead.count))
            .admin_path(catalogue.admin_path("migrations"))
            .guide_path(catalogue.guide("upgrading"));
            if let Some((version, at)) = &ahead.migrated_by {
                built = built
                    .words(catalogue.sentence("databaseMigratedBy"))
                    .value("version", version.clone())
                    .time("time", *at);
            }
            findings.push(built.build());
        }
        findings
    }

    /// The TLS certificates (`tlsCertificateFindings`,
    /// `servedCertificateFindings`): HOST's certificate OneUptime orders and
    /// the custom domains' that this server keeps from renewing, read while
    /// PostgreSQL answers, and the certificate people get at HOST, read from
    /// this server, which asks no datastore.
    pub(super) async fn check_tls_certificates(
        &self,
        checks: &mut Checks,
        is_postgres_reachable: bool,
    ) {
        let Some(settings) = &self.tls_certificates else {
            checks.not_run(
                TLS_CERTIFICATES_CHECK,
                UncheckedReason::NotMade(NOT_MADE_BY_THIS_RELEASE.to_string()),
            );
            return;
        };
        let now = Utc::now();
        let (issues, failing) = if is_postgres_reachable {
            let cache = self.cache.as_deref();
            let read = tokio::try_join!(
                read_primary_host_tls_certificate_issues(&self.pool, cache, settings, now),
                read_failing_renewals(&self.pool, cache, settings, now),
            );
            read.unwrap_or_else(|err| {
                checks.failed(TLS_CERTIFICATES_CHECK, err);
                (Vec::new(), Vec::new())
            })
        } else {
            checks.not_run(
                TLS_CERTIFICATES_CHECK,
                UncheckedReason::DatastoreDown("postgres"),
            );
            (Vec::new(), Vec::new())
        };
        let served = check_served_certificate(settings, now, false).await;
        for found in tls_certificate_findings(&issues, self.install_kind) {
            checks.push(found);
        }
        for found in served_certificate_findings(served.as_ref(), &issues, self.install_kind) {
            checks.push(found);
        }
        if let Some(found) = custom_domain_certificate_finding(&failing, now, self.install_kind) {
            checks.push(found);
        }
    }

    /// This process's own settings (`runtimeConfigFindings`): the key check
    /// read while PostgreSQL answers, the files its settings name read now.
    pub(super) async fn check_runtime_config(
        &self,
        checks: &mut Checks,
        is_postgres_connected: bool,
        global_probes_reporting: u64,
    ) {
        let Some((facts, encryption)) = &self.runtime_config else {
            checks.not_run(
                RUNTIME_CONFIG_CHECK,
                UncheckedReason::NotMade(NOT_MADE_BY_THIS_RELEASE.to_string()),
            );
            return;
        };
        let key_check = if is_postgres_connected {
            read_key_check(&self.pool, encryption).await
        } else {
            "unknown"
        };
        let is_probes_step_skipped = is_postgres_connected
            && global_probes_reporting == 0
            && self.is_probes_step_skipped().await;
        let read = RuntimeConfigRead::read_files(facts.clone(), key_check, Utc::now());
        for found in runtime_config_findings(
            &read,
            &RuntimeConfigContext {
                install_kind: self.install_kind,
                is_postgres_connected,
                is_probes_step_skipped,
                is_encryption_secret_rotating: encryption.previous.is_some(),
            },
        ) {
            checks.push(found);
        }
    }

    /// Whether an admin chose to do without global probes: the setup
    /// checklist's Probes step marked not needed (`isProbesStepSkipped`).
    pub(super) async fn is_probes_step_skipped(&self) -> bool {
        let choices: Option<Option<Value>> = sqlx::query_scalar(
            r#"SELECT "serverSetupChoices" FROM "GlobalConfig"
               WHERE "_id" = '00000000-0000-0000-0000-000000000000' AND "deletedAt" IS NULL"#,
        )
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten();
        choices
            .flatten()
            .is_some_and(|choices| choices["choices"]["probes"]["kind"] == "skipped")
    }

    /// The on-call pages of the last hour (`notification-delivery`, the Node
    /// release's `notificationDeliveryFindings`): as each process counted
    /// them in Valkey. Not made where the server has no Valkey.
    pub(super) fn judge_delivery(
        &self,
        checks: &mut Checks,
        delivery: Option<Result<Result<DeliveryFacts, String>, UncheckedReason>>,
    ) {
        match delivery {
            Some(Ok(Ok(facts))) => {
                for found in notification_delivery_findings(&facts, self.install_kind) {
                    checks.push(found);
                }
            }
            Some(Ok(Err(err))) => checks.failed(NOTIFICATION_DELIVERY_CHECK, err),
            Some(Err(reason)) => checks.not_run(NOTIFICATION_DELIVERY_CHECK, reason),
            None => checks.not_made(
                NOTIFICATION_DELIVERY_CHECK,
                "Valkey is not set up on this server",
            ),
        }
    }

    /// The telemetry OneUptime refuses now (`telemetry-refusals`, the Node
    /// release's `telemetryRefusedFindings`): every project's, or one
    /// project's signal, as the processes that take telemetry wrote it, and
    /// every project's as Health's own reading of Valkey's memory shows. What
    /// the processes wrote that could not be read is said. Not made where the
    /// server has no Valkey.
    pub(super) fn judge_telemetry_refusals(
        &self,
        checks: &mut Checks,
        read: Option<Result<Result<TelemetryIngestRefusals, String>, UncheckedReason>>,
        own: Option<TelemetryQueueValkeyMemory>,
        is_valkey_reachable: bool,
    ) {
        let refusals = match read {
            Some(Ok(Ok(refusals))) => refusals,
            Some(Ok(Err(err))) => {
                let unread = TelemetryIngestRefusals::unread(self.telemetry_refused_from_percent);
                for found in telemetry_refused_findings(
                    Some(&unread),
                    own,
                    is_valkey_reachable,
                    self.install_kind,
                ) {
                    checks.push(found);
                }
                checks.not_run(
                    TELEMETRY_REFUSALS_CHECK,
                    UncheckedReason::NotMade(first_line(&err)),
                );
                return;
            }
            Some(Err(reason)) => {
                checks.not_run(TELEMETRY_REFUSALS_CHECK, reason);
                return;
            }
            None => {
                checks.not_made(
                    TELEMETRY_REFUSALS_CHECK,
                    "Valkey is not set up on this server",
                );
                return;
            }
        };
        for found in
            telemetry_refused_findings(Some(&refusals), own, is_valkey_reachable, self.install_kind)
        {
            checks.push(found);
        }
    }

    /// The live updates connections (`realtime-connections`, the Node
    /// release's `realtimeConnectionFindings` and
    /// `liveUpdatesLongPollingFindings`): those the App servers refused in
    /// the last hour, and which way the ones they took connected in the last
    /// day, counted in Valkey. Not made where the server has no Valkey.
    pub(super) fn judge_realtime_connections(
        &self,
        checks: &mut Checks,
        read: Option<Result<Result<RealtimeConnections, String>, UncheckedReason>>,
        proxy: Option<AddressCheckProxy>,
    ) {
        match read {
            Some(Ok(Ok(connections))) => {
                for found in
                    realtime_connection_findings_behind(&connections, self.install_kind, proxy)
                {
                    checks.push(found);
                }
            }
            Some(Ok(Err(err))) => checks.failed(REALTIME_CONNECTIONS_CHECK, err),
            Some(Err(reason)) => checks.not_run(REALTIME_CONNECTIONS_CHECK, reason),
            None => checks.not_made(
                REALTIME_CONNECTIONS_CHECK,
                "Valkey is not set up on this server",
            ),
        }
    }

    /// Twilio's callbacks (`twilio-callbacks`, the Node release's
    /// `twilioCallbackFindings`): refused, or not arriving. Not made without
    /// the cache the refusals are counted in.
    pub(super) fn judge_twilio_callbacks(
        &self,
        checks: &mut Checks,
        callbacks: Option<Result<Result<TwilioCallbacks, String>, UncheckedReason>>,
    ) {
        match callbacks {
            Some(Ok(Ok(callbacks))) => {
                for found in twilio_callback_findings(&callbacks, self.install_kind) {
                    checks.push(found);
                }
            }
            Some(Ok(Err(err))) => checks.failed(TWILIO_CALLBACKS_CHECK, err),
            Some(Err(reason)) => checks.not_run(TWILIO_CALLBACKS_CHECK, reason),
            None => checks.not_made(
                TWILIO_CALLBACKS_CHECK,
                "this process has no cache to read Twilio's callbacks from",
            ),
        }
    }

    /// What the scheduled doctors reported from the host and the cluster (`host-checks`, the
    /// Node release's `hostCheckFindings`, #12820), and the card's lines of the reports it says.
    pub(super) fn judge_host_checks(
        &self,
        checks: &mut Checks,
        reports: Result<Result<Vec<HostChecksReport>, String>, UncheckedReason>,
    ) -> Option<Value> {
        match reports {
            Ok(Ok(reports)) => {
                let facts = host_checks_facts(&reports, Utc::now());
                for found in host_check_findings(&facts, self.install_kind) {
                    checks.push(found);
                }
                (!facts.is_empty()).then(|| host_checks_lines(&facts))
            }
            Ok(Err(err)) => {
                checks.failed(HOST_CHECKS_CHECK, err);
                None
            }
            Err(reason) => {
                checks.not_run(HOST_CHECKS_CHECK, reason);
                None
            }
        }
    }

    /// The server's WhatsApp and Telegram (`extended-sending-channels`, the
    /// Node release's `extendedSendingChannelFindings`). Not made without a
    /// reader of where they stand.
    pub(super) fn judge_extended_channels(
        &self,
        checks: &mut Checks,
        channels: Option<Result<Result<Vec<ExtendedChannelFacts>, String>, UncheckedReason>>,
    ) {
        match channels {
            Some(Ok(Ok(channels))) => {
                for found in extended_sending_channel_findings(&channels, self.install_kind) {
                    checks.push(found);
                }
            }
            Some(Ok(Err(err))) => checks.failed(EXTENDED_SENDING_CHANNELS_CHECK, err),
            Some(Err(reason)) => checks.not_run(EXTENDED_SENDING_CHANNELS_CHECK, reason),
            None => checks.not_made(
                EXTENDED_SENDING_CHANNELS_CHECK,
                "this process reads no state of the server's WhatsApp and Telegram",
            ),
        }
    }

    /// The server's Slack and Microsoft Teams apps (`workspace-apps`, the Node
    /// release's `workspaceAppFindings`): each problem of each that fails.
    pub(super) fn judge_workspace_apps(
        &self,
        checks: &mut Checks,
        apps: Option<Result<Result<Vec<WorkspaceAppFailureFact>, String>, UncheckedReason>>,
    ) {
        match apps {
            Some(Ok(Ok(failures))) => {
                for found in workspace_app_findings(&failures, self.install_kind) {
                    checks.push(found);
                }
            }
            Some(Ok(Err(err))) => checks.failed(WORKSPACE_APPS_CHECK, err),
            Some(Err(reason)) => checks.not_run(WORKSPACE_APPS_CHECK, reason),
            None => checks.not_made(
                WORKSPACE_APPS_CHECK,
                "this process reads no state of the server's Slack and Microsoft Teams apps",
            ),
        }
    }

    /// The server setup checklist's open steps (`server-setup`, the Node
    /// release's `setupFindings`), what each provider said scrubbed of
    /// anything that looks like a secret. A fact the checklist could not read
    /// leaves the check said as not all made, with its findings
    /// (`couldNotRead`).
    pub(super) fn judge_server_setup(
        &self,
        checks: &mut Checks,
        setup: Option<Result<Result<Value, String>, UncheckedReason>>,
    ) {
        match setup {
            Some(Ok(Ok(answer))) => {
                let answer = with_scrubbed_reasons(answer);
                if let Some(unread) = unreadable_of(&answer) {
                    checks.failed(SERVER_SETUP_CHECK, unread);
                }
                for found in setup_findings(&answer, self.install_kind) {
                    checks.push(found);
                }
            }
            Some(Ok(Err(err))) => checks.failed(SERVER_SETUP_CHECK, err),
            Some(Err(reason)) => checks.not_run(SERVER_SETUP_CHECK, reason),
            None => checks.not_made(
                SERVER_SETUP_CHECK,
                "this process reads no server setup checklist",
            ),
        }
    }

    /// The custom notification channels that are on (`custom-channels`, the
    /// Node release's `customChannelFindings`): each whose pages fail. None
    /// while custom channels are not active: nothing is sent to them then.
    pub(super) fn judge_custom_channels(
        &self,
        checks: &mut Checks,
        channels: Result<Result<Option<Vec<CustomChannelFact>>, String>, UncheckedReason>,
    ) {
        match channels {
            Ok(Ok(channels)) => {
                let channels = channels.unwrap_or_default();
                for found in custom_channel_findings(&channels, self.install_kind) {
                    checks.push(found);
                }
            }
            Ok(Err(err)) => checks.failed(CUSTOM_CHANNELS_CHECK, err),
            Err(reason) => checks.not_run(CUSTOM_CHANNELS_CHECK, reason),
        }
    }

    /// Where people sign in from (`shared-visitor-addresses`, the Node
    /// release's `SharedVisitorAddresses`): a private address several of
    /// them share.
    pub(super) fn judge_shared_addresses(
        &self,
        checks: &mut Checks,
        shared: Result<Result<Vec<SharedVisitorAddress>, String>, UncheckedReason>,
    ) {
        match shared {
            Ok(Ok(addresses)) => {
                for found in shared_visitor_address_findings(&addresses, self.install_kind) {
                    checks.push(found);
                }
            }
            Ok(Err(err)) => checks.failed(SHARED_VISITOR_ADDRESSES_CHECK, err),
            Err(reason) => checks.not_run(SHARED_VISITOR_ADDRESSES_CHECK, reason),
        }
    }

    /// The global probes' copies (`probe-fleet`, the Node release's
    /// `probeFleetFindings`): what each reported in Valkey. Not made where
    /// the server has no Valkey.
    pub(super) fn judge_probe_fleet(
        &self,
        checks: &mut Checks,
        fleet: Option<Result<Result<Vec<FleetProbe>, String>, UncheckedReason>>,
    ) {
        match fleet {
            Some(Ok(Ok(fleet))) => {
                for found in probe_fleet_findings(&fleet, self.install_kind) {
                    checks.push(found);
                }
            }
            Some(Ok(Err(err))) => checks.failed(PROBE_FLEET_CHECK, err),
            Some(Err(reason)) => checks.not_run(PROBE_FLEET_CHECK, reason),
            None => checks.not_made(PROBE_FLEET_CHECK, "Valkey is not set up on this server"),
        }
    }

    /// The server's processes (`processes`, the Node release's
    /// `processFindings`): what each process wrote in Valkey, with this
    /// one's own view taken live. Not made where the server has no Valkey,
    /// which each process reports to.
    pub(super) fn judge_processes(
        &self,
        checks: &mut Checks,
        processes: Option<Result<Result<ProcessFleet, String>, UncheckedReason>>,
    ) {
        match processes {
            Some(Ok(Ok(fleet))) => {
                for found in process_findings(&fleet, self.install_kind) {
                    checks.push(found);
                }
            }
            Some(Ok(Err(err))) => checks.failed(PROCESSES_CHECK, err),
            Some(Err(reason)) => checks.not_run(PROCESSES_CHECK, reason),
            None => checks.not_made(PROCESSES_CHECK, "Valkey is not set up on this server"),
        }
    }

    /// The Enterprise license (`enterprise-license`, the Node release's
    /// `enterpriseLicenseFindings`), read within the deadline: nothing to
    /// judge on the Community Edition or OneUptime Cloud.
    pub(super) async fn check_enterprise_license(&self, checks: &mut Checks) {
        let Some(source) = &self.license else {
            return;
        };
        match within_deadline(source.license()).await {
            Ok(license) => {
                for found in
                    enterprise_license_findings(license.as_ref(), Utc::now(), self.install_kind)
                {
                    checks.push(found);
                }
            }
            Err(reason) => checks.not_run(ENTERPRISE_LICENSE_CHECK, reason),
        }
    }

    /// The latest release the update check saw (`GlobalConfig.latestReleaseVersion`),
    /// when it is newer than this server's (`versionFindings`): said by what
    /// lies in between, as the update check read it ([`UpdateSource`]).
    /// A newer release (`versionFindings`): none while an upgrade to it, or
    /// past it, has not finished - the upgrade's finding says what to do.
    pub(super) async fn check_version(&self, checks: &mut Checks, upgrade: Option<&Upgrade>) {
        let latest = sqlx::query_scalar::<_, Option<String>>(
            r#"SELECT "latestReleaseVersion" FROM "GlobalConfig"
               WHERE "_id" = '00000000-0000-0000-0000-000000000000' AND "deletedAt" IS NULL"#,
        )
        .fetch_optional(&self.pool)
        .await;
        match latest {
            Ok(latest) => {
                let newer = latest
                    .flatten()
                    .map(|latest| latest.trim().to_string())
                    .filter(|latest| {
                        crate::admin_health::is_update_available(&self.app_version, latest)
                    })
                    .filter(|latest| !upgrade.is_some_and(|upgrade| upgrade.reaches(latest)));
                if let Some(latest) = newer {
                    // What lies in between; a read that fails says so, and
                    // the finding says what is known without it, as Node's.
                    let update = match &self.updates {
                        None => None,
                        Some(updates) => match within_deadline(updates.update()).await {
                            Ok(Ok(update)) => update,
                            Ok(Err(err)) => {
                                checks.failed("version", err);
                                None
                            }
                            Err(reason) => {
                                checks.not_run("version", reason);
                                None
                            }
                        },
                    };
                    checks.push(update_available_finding(
                        &self.app_version,
                        &latest,
                        update.as_ref(),
                        self.install_kind,
                        Utc::now(),
                    ));
                }
            }
            Err(err) => checks.failed("version", err),
        }
    }

    /// The queues: those the workers are behind on (`queueFindings`), those no
    /// server works and the one with the most scheduled jobs overdue
    /// (`queueWorkerFindings`), and the queue whose jobs keep failing
    /// (`queueJobFailureFindings`).
    pub(super) async fn check_queues(&self, checks: &mut Checks) -> QueueHealthStatus {
        let mut status = QueueHealthStatus {
            table_present: true,
            ..QueueHealthStatus::default()
        };

        match sqlx::query(
            r#"
            SELECT "queue",
                   COUNT(*) FILTER (WHERE "status" = 'queued') AS queued_cnt,
                   COUNT(*) FILTER (WHERE "status" = 'running') AS running_cnt
            FROM "ou_jobs"
            GROUP BY "queue"
            "#,
        )
        .fetch_all(&self.pool)
        .await
        {
            Ok(rows) => {
                for row in rows {
                    let name: String = row.try_get("queue").unwrap_or_default();
                    let queued =
                        u64::try_from(row.try_get::<i64, _>("queued_cnt").unwrap_or(0).max(0))
                            .unwrap_or(0);
                    let running =
                        u64::try_from(row.try_get::<i64, _>("running_cnt").unwrap_or(0).max(0))
                            .unwrap_or(0);
                    status.queued = status.queued.saturating_add(queued);
                    status.running = status.running.saturating_add(running);
                    let entry = status
                        .by_queue
                        .entry(queue_of(&name).to_string())
                        .or_default();
                    entry.queued = entry.queued.saturating_add(queued);
                    entry.running = entry.running.saturating_add(running);
                }
            }
            Err(err) => {
                status.table_present = false;
                for check in ["queues", "queue-workers", "queue-job-failures"] {
                    checks.failed(check, &err);
                }
                return status;
            }
        }

        let failing = self.read_job_failures(&mut status, checks).await;
        let waiting = match read_waiting_jobs(&self.pool, Utc::now()).await {
            Ok(waiting) => Some(waiting),
            Err(err) => {
                // How many jobs a queue has says less than how long they have waited.
                checks.failed("queues", err);
                None
            }
        };
        let is_found = |id: &str| checks.findings.iter().any(|found| found.id == id);
        let findings = QueueFindings {
            workers: &self.queue_workers,
            install_kind: self.install_kind,
            jobs_wait_for: JobsWaitFor {
                postgres: is_found("postgres-connections"),
                clickhouse: is_found("clickhouse-insert-backpressure"),
            },
            admin_path: self.queues_admin_path(catalogue().admin_path("capacity")),
        };
        let without_workers = self
            .read_queue_liveness(&mut status, waiting.as_ref(), &findings, checks)
            .await;
        let loads: Vec<QueueLoad> = status
            .by_queue
            .iter()
            .filter(|(queue, _)| !without_workers.contains(*queue))
            .map(|(queue, entry)| {
                let jobs = waiting
                    .as_ref()
                    .map(|waiting| waiting.get(queue).copied().unwrap_or_default());
                QueueLoad {
                    queue: queue.clone(),
                    waiting: jobs.map_or(entry.queued, |jobs| jobs.count),
                    oldest_ms: jobs.map(|jobs| jobs.oldest_ms),
                }
            })
            .collect();
        for found in findings.behind(&loads, self.thresholds.queue_backlog) {
            checks.push(found);
        }

        if let Some(found) = failing {
            checks.push(found);
        }
        if let Some(found) = self.audit_log_entries_finding().await {
            checks.push(found);
        }
        // Releases before this server kept their queued jobs in Valkey.
        match queues_unread_since(&self.pool).await {
            Ok(Some(updated_at)) => checks.push(
                finding(
                    EARLIER_RELEASE_JOBS_NOT_READ,
                    InstallationHealthLevel::Warn,
                    self.install_kind,
                )
                .time("time", updated_at)
                .build(),
            ),
            Ok(None) => {}
            Err(err) => checks.failed("queues", err),
        }

        status
    }

    /// Audit log entries ClickHouse did not store (#12933,
    /// `auditLogEntryFindings`): while the audit log's queue keeps failed
    /// jobs, each holding one entry or more that is stored nowhere else.
    /// Worth a look: OneUptime works, but the audit log misses them until a
    /// master admin retries them. Nothing is said where the count was not
    /// read.
    pub(super) async fn audit_log_entries_finding(&self) -> Option<HealthFinding> {
        let kept: i64 =
            sqlx::query_scalar(r#"SELECT COUNT(*) FROM "ou_job_dead_letters" WHERE "queue" = $1"#)
                .bind(AUDIT_LOG_WRITE_QUEUE)
                .fetch_one(&self.pool)
                .await
                .ok()?;
        let kept = u64::try_from(kept).ok().filter(|kept| *kept > 0)?;
        let catalogue = catalogue();
        Some(
            finding(
                AUDIT_LOG_ENTRIES_NOT_STORED,
                InstallationHealthLevel::Warn,
                self.install_kind,
            )
            .plural("entries", catalogue.plural("auditLogEntries", kept))
            .admin_path(self.queues_admin_path(catalogue.admin_path("overview")))
            .guide_path(catalogue.guide("auditLogEntriesNotStored"))
            .build(),
        )
    }

    /// Background Queues, on the Enterprise Edition; the page of every
    /// edition `community` names elsewhere (`getQueuesAdminPath`).
    pub(super) fn queues_admin_path<'a>(&self, community: &'a str) -> &'a str {
        if self.is_enterprise_edition == Some(false) {
            community
        } else {
            catalogue().admin_path("queues")
        }
    }

    /// The jobs that failed for good in each queue, and the finding of the
    /// queue whose jobs keep failing now: as many failed in the last 15
    /// minutes as OneUptime Health's limit, or more. A job that fails is
    /// tried again here before it fails for good, so only those count.
    pub(super) async fn read_job_failures(
        &self,
        status: &mut QueueHealthStatus,
        checks: &mut Checks,
    ) -> Option<HealthFinding> {
        let recent_ms = i64::try_from(catalogue().limits.queue_job_failures_recent_ms)
            .unwrap_or(15 * 60 * 1000);
        // A job without a name is called what it is kept under, which for a report of
        // MonitorIngest is its kind.
        let rows = match sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"
            SELECT {QUEUE_OF_SQL} AS "of_queue",
                   COUNT(*) FILTER (WHERE "failed_at" >= NOW() - INTERVAL '1 hour') AS last_hour,
                   COUNT(*) FILTER (WHERE "failed_at" >= NOW() - ($1::bigint * INTERVAL '1 millisecond')) AS recent,
                   (ARRAY_AGG(COALESCE("payload"->>'jobName', "payload"->>'type', "queue")
                              ORDER BY "failed_at" DESC))[1] AS job,
                   (ARRAY_AGG("last_error" ORDER BY "failed_at" DESC))[1] AS reason
            FROM "ou_job_dead_letters"
            WHERE "failed_at" >= NOW() - INTERVAL '1 hour'
            GROUP BY 1
            "#
        )))
        .bind(recent_ms)
        .fetch_all(&self.pool)
        .await
        {
            Ok(rows) => rows,
            Err(err) => {
                checks.failed("queue-job-failures", err);
                return None;
            }
        };

        let mut failing: Vec<(String, u64, String, String)> = Vec::new();
        for row in rows {
            let queue: String = row.try_get("of_queue").unwrap_or_default();
            let last_hour =
                u64::try_from(row.try_get::<i64, _>("last_hour").unwrap_or(0).max(0)).unwrap_or(0);
            let recent =
                u64::try_from(row.try_get::<i64, _>("recent").unwrap_or(0).max(0)).unwrap_or(0);
            status.dead_lettered_last_hour =
                status.dead_lettered_last_hour.saturating_add(last_hour);
            status
                .by_queue
                .entry(queue.clone())
                .or_default()
                .dead_lettered_last_hour = last_hour;
            if recent >= self.thresholds.queue_job_failures.max(1) {
                let job: Option<String> = row.try_get("job").ok().flatten();
                let reason: Option<String> = row.try_get("reason").ok().flatten();
                failing.push((
                    queue,
                    recent,
                    job.filter(|job| !job.trim().is_empty())
                        .unwrap_or_else(|| "unknown".to_string()),
                    reason
                        .map(|reason| first_line(&reason))
                        .filter(|reason| !reason.is_empty())
                        .unwrap_or_else(|| "-".to_string()),
                ));
            }
        }
        failing.sort_by_key(|f| std::cmp::Reverse(f.1));
        let (queue, count, job, reason) = failing.first()?.clone();
        let catalogue = catalogue();
        let others: Vec<&str> = failing.iter().skip(1).map(|f| f.0.as_str()).collect();
        let mut built = finding(
            "background-jobs-failing",
            InstallationHealthLevel::Warn,
            self.install_kind,
        )
        .words(catalogue.word(if others.is_empty() {
            "backgroundJobsFailing.one"
        } else {
            "backgroundJobsFailing.several"
        }))
        .value("queue", queue.clone())
        .value("job", job)
        .value("reason", reason)
        .plural("failures", catalogue.plural("queueJobFailures", count))
        .admin_path(catalogue.admin_path("queues"))
        .guide_path(catalogue.guide("backgroundJobsFailing"))
        // The jobs that failed for good are kept: retrying them runs them again.
        .action(HealthAction::new(
            "retry-failed-jobs",
            BTreeMap::from([("queue".to_string(), queue)]),
        ));
        if !others.is_empty() {
            built = built.value("queues", others.join(", "));
        }
        Some(built.build())
    }

    /// Who works each queue, and the scheduled jobs overdue: the
    /// `no-queue-workers` and `scheduled-jobs-overdue` findings. Answers the
    /// queues that a server should work and none does: the monitored ones, and
    /// those in which jobs wait.
    pub(super) async fn read_queue_liveness(
        &self,
        status: &mut QueueHealthStatus,
        waiting: Option<&BTreeMap<String, WaitingJobs>>,
        findings: &QueueFindings<'_>,
        checks: &mut Checks,
    ) -> BTreeSet<String> {
        let mut without_workers: Vec<String> = Vec::new();
        let mut liveness_queues: BTreeSet<String> = self.monitored_queues.iter().cloned().collect();
        liveness_queues.extend(status.by_queue.keys().cloned());
        liveness_queues.extend(
            waiting
                .into_iter()
                .flatten()
                .map(|(queue, _)| queue.clone()),
        );
        if liveness_queues.is_empty() {
            return BTreeSet::new();
        }
        let ordered: Vec<String> = liveness_queues.into_iter().collect();
        let refs: Vec<&str> = ordered.iter().map(String::as_str).collect();
        let snapshots = match PgJobQueue::new(self.pool.clone())
            .queue_liveness(&refs, Utc::now(), OVERDUE_SCHEDULED_JOB_AFTER)
            .await
        {
            Ok(snapshots) => snapshots,
            Err(err) => {
                checks.failed("queue-workers", err);
                return BTreeSet::new();
            }
        };

        let mut worst_overdue: Option<(String, u64)> = None;
        for snap in snapshots {
            let entry = status.by_queue.entry(snap.queue.clone()).or_default();
            entry.workers = snap.workers;
            entry.worker_releases = snap.releases;
            entry.overdue = snap.overdue;

            let needs_workers = self.monitored_queues.contains(&snap.queue)
                || waiting.is_some_and(|waiting| waiting.contains_key(&snap.queue));
            if needs_workers && snap.workers == Some(0) {
                without_workers.push(snap.queue);
            } else if snap.workers != Some(0) && entry.running == 0 {
                // While its jobs run, a server takes them: it is behind at most.
                let overdue = snap.overdue.unwrap_or(0);
                if overdue > 0
                    && worst_overdue
                        .as_ref()
                        .is_none_or(|(_, best)| overdue > *best)
                {
                    worst_overdue = Some((snap.queue, overdue));
                }
            }
        }

        if let Some(found) = findings.without_workers(without_workers.clone()) {
            checks.push(found);
        }
        if let Some((queue, count)) = worst_overdue {
            let catalogue = catalogue();
            checks.push(
                finding(
                    "scheduled-jobs-overdue",
                    InstallationHealthLevel::Warn,
                    self.install_kind,
                )
                .value("queue", queue)
                .plural("jobs", catalogue.plural("scheduledJobs", count))
                .admin_path(catalogue.admin_path("queues"))
                .guide_path(catalogue.guide("queueWorkers"))
                .build(),
            );
        }

        without_workers.into_iter().collect()
    }

    pub(super) async fn check_workers(&self) -> WorkerHealthStatus {
        let active_cron_leases = sqlx::query_scalar::<_, i64>(
            r#"SELECT COUNT(*) FROM "ou_cron_leases"
               WHERE "lease_expires_at" > NOW()
                 AND NOT starts_with("job_name", $1)"#,
        )
        .bind(QUEUE_WORKER_HEARTBEAT_PREFIX)
        .fetch_one(&self.pool)
        .await
        .unwrap_or(0);
        let active_workers = sqlx::query_scalar::<_, i64>(
            r#"SELECT COUNT(DISTINCT CASE
                   WHEN starts_with("job_name", $1) THEN split_part("job_name", ':', 3)
                   ELSE "owner_id"
               END)
               FROM "ou_cron_leases"
               WHERE "lease_expires_at" > NOW()"#,
        )
        .bind(QUEUE_WORKER_HEARTBEAT_PREFIX)
        .fetch_one(&self.pool)
        .await
        .unwrap_or(0);

        WorkerHealthStatus {
            active_cron_leases: u64::try_from(active_cron_leases.max(0)).unwrap_or(0),
            active_workers: u64::try_from(active_workers.max(0)).unwrap_or(0),
        }
    }

    /// The global probes, and each that stopped reporting while another
    /// still reports, the one stopped longest first, with what it leaves of
    /// its monitors (`globalProbeDisconnectedFindings`). While none reports,
    /// the server setup checklist says so, as it always did.
    /// The connected global probes on another release than the server's, or
    /// whose replicas run different ones (`globalProbeReleaseFindings`),
    /// read within the deadline under the `global-probes` check.
    pub(super) async fn check_probe_releases(
        &self,
        checks: &mut Checks,
        replicas: &BTreeMap<String, Vec<ReplicaDiagnostics>>,
        since: Option<DateTime<Utc>>,
    ) {
        match within_deadline(read_global_probe_releases(&self.pool)).await {
            Ok(Ok(probes)) => {
                let found = global_probe_release_findings(
                    &self.app_version,
                    since,
                    Utc::now(),
                    &probes,
                    |probe_id| {
                        replicas
                            .get(probe_id)
                            .map(|replicas| replicas.iter().map(ReplicaRelease::of).collect())
                            .unwrap_or_default()
                    },
                    self.install_kind,
                );
                for found in found {
                    checks.push(found);
                }
            }
            Ok(Err(err)) => checks.failed("global-probes", err),
            Err(reason) => checks.not_run("global-probes", reason),
        }
    }

    pub(super) async fn check_probes(
        &self,
        checks: &mut Checks,
        fleet_replicas: &BTreeMap<String, Vec<ReplicaDiagnostics>>,
    ) -> ProbeFleetHealthStatus {
        // The App replicas that still answer most probe requests for work
        // busy, from the views they write to Valkey (`probeWorkFindings`).
        // Views that cannot be read say nothing, as in Node.
        let mut is_work_refused = false;
        if let Some(cache) = self.cache.as_deref() {
            let read = tokio::time::timeout(
                READ_DEADLINE,
                read_work_refusals(cache, &self.probe_scheduling_key, Utc::now()),
            )
            .await
            .ok()
            .flatten();
            is_work_refused = read
                .as_ref()
                .is_some_and(|refusals| refusals.is_refusing_now());
            for found in probe_work_findings(read.as_ref(), self.install_kind) {
                checks.push(found);
            }
        }
        // The connected global probes that are behind (#9488, #9499), each
        // with whose settings it is set by and how it runs, as its copies say.
        match within_deadline(read_global_probes_behind(&self.pool)).await {
            Ok(Ok(behind)) => {
                let now = Utc::now();
                let mut probes: Vec<BehindProbe> = Vec::with_capacity(behind.len());
                for behind in behind {
                    let replicas = fleet_replicas
                        .get(&behind.id.to_string())
                        .map(Vec::as_slice)
                        .unwrap_or_default();
                    let (config_env_prefix, run_by) = run_by(replicas, now);
                    // What one behind on its devices needs to keep up, when
                    // that can be told (`withDevicePollCapacity`); global
                    // probes are few, so each is read in turn.
                    let capacity = match &self.device_poll_capacity {
                        Some(source) if behind.work == BEHIND_ON_DEVICE_POLLS => {
                            within_deadline(source.capacity(behind.id))
                                .await
                                .ok()
                                .flatten()
                        }
                        _ => None,
                    };
                    probes.push(BehindProbe {
                        behind,
                        config_env_prefix,
                        run_by,
                        capacity,
                    });
                }
                for found in probe_behind_findings(&probes, is_work_refused, self.install_kind) {
                    checks.push(found);
                }
            }
            Ok(Err(err)) => checks.failed("global-probes", err),
            Err(reason) => checks.not_run("global-probes", reason),
        }
        let cutoff = Utc::now() - ChronoDuration::seconds(GLOBAL_PROBE_ALIVE_WINDOW_SECS);
        let rows = match sqlx::query(
            r#"
            SELECT "_id", COALESCE("name", '') AS "name", "isGlobalProbe",
                   LOWER(COALESCE("connectionStatus", '')) AS "connectionStatus", "lastAlive"
            FROM "Probe"
            WHERE "deletedAt" IS NULL
            "#,
        )
        .fetch_all(&self.pool)
        .await
        {
            Ok(rows) => rows,
            Err(err) => {
                checks.failed("global-probes", err);
                return ProbeFleetHealthStatus::default();
            }
        };

        let mut fleet = ProbeFleetHealthStatus::default();
        let mut reporting = 0_u64;
        let mut stopped: Vec<(Uuid, String, DateTime<Utc>)> = Vec::new();
        for row in rows {
            let id: Option<Uuid> = row.try_get("_id").ok();
            let name: String = row.try_get("name").unwrap_or_default();
            let is_global: bool = row.try_get("isGlobalProbe").unwrap_or(false);
            let connection: String = row.try_get("connectionStatus").unwrap_or_default();
            let last_alive: Option<DateTime<Utc>> = row.try_get("lastAlive").ok().flatten();
            if !is_global {
                fleet.project_total += 1;
                if connection == "connected" {
                    fleet.project_connected += 1;
                }
                continue;
            }
            fleet.global_total += 1;
            if connection == "connected" {
                reporting += 1;
                if last_alive.is_none_or(|at| at >= cutoff) {
                    fleet.global_connected += 1;
                }
            } else if connection == "disconnected" {
                if let (Some(id), Some(at)) = (id, last_alive) {
                    stopped.push((id, name, at));
                }
            }
        }

        if reporting == 0 || stopped.is_empty() {
            return fleet;
        }

        let ids: Vec<Uuid> = stopped.iter().map(|(id, _, _)| *id).collect();
        let counts = match monitors_of_probes(&self.pool, &ids).await {
            Ok(counts) => counts,
            Err(err) => {
                checks.failed("global-probes", err);
                return fleet;
            }
        };
        let now = Utc::now();
        stopped.sort_by_key(|(_, _, at)| *at);
        let catalogue = catalogue();
        for (id, name, last_alive) in stopped {
            let (monitors, unchecked_count) = counts.get(&id).copied().unwrap_or((0, 0));
            let unchecked_count = unchecked_count.min(monitors);
            if is_left_behind(monitors, last_alive, now) {
                continue;
            }
            let fewer = monitors.saturating_sub(unchecked_count);
            let words = match (unchecked_count > 0, fewer > 0) {
                (true, true) => None,
                (true, false) => Some("globalProbeDisconnected.unchecked"),
                (false, true) => Some("globalProbeDisconnected.fewer"),
                (false, false) => Some("globalProbeDisconnected.unused"),
            };
            let level = if unchecked_count > 0 {
                InstallationHealthLevel::Fix
            } else {
                InstallationHealthLevel::Warn
            };
            let probe_name = if name.trim().is_empty() {
                id.to_string()
            } else {
                name.trim().to_string()
            };
            let mut built = finding(
                &format!("global-probe-disconnected-{id}"),
                level,
                self.install_kind,
            )
            .value("probe", probe_name)
            .time("time", last_alive)
            .admin_path(catalogue.admin_path("globalProbes"));
            if let Some(words) = words {
                built = built.words(catalogue.word(words));
            }
            if unchecked_count == 0 && fewer == 0 {
                built = built.fix(catalogue.sentence("unusedGlobalProbeFix"));
            }
            if unchecked_count > 0 {
                built = built.plural(
                    "unchecked",
                    catalogue.plural("monitorsCheckedByNoOtherProbe", unchecked_count),
                );
            }
            if fewer > 0 {
                built = built.plural(
                    "fewer",
                    catalogue.plural("monitorsCheckedFromFewerProbes", fewer),
                );
            }
            checks.push(built.build());
        }

        fleet
    }
}
