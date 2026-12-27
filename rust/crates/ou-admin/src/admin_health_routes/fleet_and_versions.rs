//! ClickHouse mutations, global probe replicas, fleet overview, and component versions
//! (`GET /api/admin/health/{clickhouse-mutations,fleet,probe-replicas,versions}`),
//! matching Node's `AdminHealthClickhouseMutations.ts`, `ProbeReplicas.ts`,
//! `InstallationFleet.ts`, and `ComponentVersions.ts`.

use std::collections::{HashMap, HashSet};

use axum::extract::State;
use axum::response::Response;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_log_redaction::scrub_secrets_from_message;
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::Row as _;
use uuid::Uuid;

use crate::datastore_versions;
use crate::probe_fleet::{
    self, Autoscaler, FleetProbe, IssueKind, ReplicaDiagnostics, ReplicaIssue,
};
use crate::support_bundle_probes::{clip_chars, CH_MESSAGE_MAX_LENGTH};
use crate::AdminState;

use super::{
    install_kind_from_state, json_ok, parse_u64_json, pg_table_exists, read_process_fleet,
};

/// Replicas that have not reported for this long are treated as gone
/// (`GLOBAL_PROBE_REPLICA_FRESH_FOR_MS = 3 * 60 * 1000`).
const GLOBAL_PROBE_REPLICA_FRESH_MS: i64 = 3 * 60 * 1000;

/// Scrubs and caps a ClickHouse mutation failure reason (`CH_MESSAGE_MAX_LENGTH = 500`).
pub(super) fn scrub_mutation_fail_reason(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() {
        return None;
    }
    let scrubbed = scrub_secrets_from_message(trimmed);
    let cleaned = scrubbed.trim();
    if cleaned.is_empty() {
        return None;
    }
    Some(clip_chars(cleaned, CH_MESSAGE_MAX_LENGTH))
}

/// Extracts `valkey_version:` (preferred) or `redis_version:` from Valkey `INFO server`.
pub(super) fn parse_valkey_server_version(info: &str) -> Option<String> {
    if let Some(v) = datastore_versions::valkey_version_of(info) {
        return Some(v);
    }
    info.lines()
        .find_map(|line| line.trim_end().strip_prefix("redis_version:"))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

fn issue_kind_wire(kind: IssueKind) -> &'static str {
    match kind {
        IssueKind::InvertedBatching => "inverted_batching",
        IssueKind::IcmpUnavailable => "icmp_unavailable",
        IssueKind::PlaywrightNotReady => "playwright_not_ready",
        IssueKind::LowDevShm => "low_dev_shm",
        IssueKind::SyntheticSaturated => "synthetic_saturated",
        IssueKind::DevicePollSaturated => "device_poll_saturated",
        IssueKind::BatcherDrops => "batcher_drops",
        IssueKind::HighEventLoopDrift => "high_event_loop_drift",
    }
}

fn autoscaler_wire(autoscaler: Autoscaler) -> Option<&'static str> {
    match autoscaler {
        Autoscaler::None => None,
        Autoscaler::Keda => Some("keda"),
        Autoscaler::Hpa => Some("hpa"),
    }
}

fn reporting_replicas(
    replicas: &[ReplicaDiagnostics],
    now: DateTime<Utc>,
) -> Vec<ReplicaDiagnostics> {
    let now_ms = now.timestamp_millis();
    replicas
        .iter()
        .filter(|r| now_ms - r.reported_at.timestamp_millis() <= GLOBAL_PROBE_REPLICA_FRESH_MS)
        .cloned()
        .collect()
}

fn replica_facts_json(replica: &ReplicaDiagnostics, issues: &[ReplicaIssue]) -> Value {
    let mut kinds: Vec<&'static str> = Vec::new();
    for issue in issues {
        if issue.instance_id == replica.instance_id {
            let wire = issue_kind_wire(issue.kind);
            if !kinds.contains(&wire) {
                kinds.push(wire);
            }
        }
    }
    let started_at = (replica.reported_at
        - ChronoDuration::seconds(replica.uptime_seconds.min(i64::MAX as u64) as i64))
    .to_rfc3339();
    let ping = if replica.icmp_fallback_active {
        "fallback"
    } else if !replica.icmp_capable || replica.icmp_error.is_some() {
        "unavailable"
    } else {
        "native"
    };
    let browser_ready = replica.playwright_ready && replica.playwright_error.is_none();

    json!({
        "instanceId": replica.instance_id,
        "hostname": replica.hostname,
        "version": replica.reported_version,
        "reportedAt": replica.reported_at.to_rfc3339(),
        "startedAt": started_at,
        "monitoringWorkers": replica.monitoring_workers,
        "monitorFetchLimit": replica.monitor_fetch_limit,
        "monitorSlotsUsed": replica.monitor_slots_used,
        "monitorSlotsTotal": replica.monitor_slots_total,
        "syntheticSlotsUsed": replica.synthetic_slots_used,
        "syntheticSlotsTotal": replica.synthetic_slots_total,
        "syntheticWaiting": replica.synthetic_waiter_count,
        "syntheticRefused": replica.synthetic_rejected_count,
        "devicePollSlotsUsed": replica.device_poll_slots_used,
        "devicePollSlotsTotal": replica.device_poll_slots_total,
        "resultsQueued": replica.monitor_batcher_queue_size.saturating_add(replica.device_batcher_queue_size),
        "resultsDropped": replica.monitor_batcher_dropped_count.saturating_add(replica.device_batcher_dropped_count),
        "longestStallMs": replica.event_loop_max_drift_ms,
        "rssBytes": replica.rss_bytes,
        "heapUsedBytes": replica.heap_used_bytes,
        "ping": ping,
        "pingError": replica.icmp_error,
        "browserReady": browser_ready,
        "browserError": replica.playwright_error,
        "devShmFreeBytes": replica.dev_shm_free_bytes,
        "issues": kinds,
    })
}

fn summarize_fleet_probe_replicas(replicas: &[ReplicaDiagnostics], now: DateTime<Utc>) -> Value {
    let reporting = reporting_replicas(replicas, now);
    if reporting.is_empty() {
        return json!({
            "replicaCount": 0,
            "unhealthyReplicaCount": 0,
            "load": Value::Null,
            "autoscaler": Value::Null,
            "maxReplicas": Value::Null,
        });
    }

    let issues = probe_fleet::evaluate(&reporting);
    let unhealthy_ids: HashSet<&str> = issues.iter().map(|i| i.instance_id.as_str()).collect();

    let mut monitor_used: u64 = 0;
    let mut monitor_total: u64 = 0;
    let mut synth_used: u64 = 0;
    let mut synth_total: u64 = 0;
    let mut device_used: u64 = 0;
    let mut device_total: u64 = 0;
    let mut queued: u64 = 0;
    let mut dropped: u64 = 0;

    for r in &reporting {
        monitor_used = monitor_used.saturating_add(r.monitor_slots_used);
        monitor_total = monitor_total.saturating_add(r.monitor_slots_total);
        synth_used = synth_used.saturating_add(r.synthetic_slots_used);
        synth_total = synth_total.saturating_add(r.synthetic_slots_total);
        device_used = device_used.saturating_add(r.device_poll_slots_used);
        device_total = device_total.saturating_add(r.device_poll_slots_total);
        queued = queued
            .saturating_add(r.monitor_batcher_queue_size)
            .saturating_add(r.device_batcher_queue_size);
        dropped = dropped
            .saturating_add(r.monitor_batcher_dropped_count)
            .saturating_add(r.device_batcher_dropped_count);
    }

    // All reporting replicas must agree on the same Helm deployment for autoscaler/maxReplicas.
    let agreed_helm = reporting.first().and_then(|first| {
        let helm = first.helm_deployment.as_ref()?;
        let all_match = reporting
            .iter()
            .all(|r| r.helm_deployment.as_ref() == Some(helm));
        all_match.then_some(helm)
    });
    let autoscaler = agreed_helm.and_then(|h| autoscaler_wire(h.autoscaler));
    let max_replicas = agreed_helm
        .filter(|h| h.autoscaler != Autoscaler::None)
        .and_then(|h| h.max_replicas);

    json!({
        "replicaCount": reporting.len(),
        "unhealthyReplicaCount": unhealthy_ids.len(),
        "load": {
            "monitorSlotsUsed": monitor_used,
            "monitorSlotsTotal": monitor_total,
            "syntheticSlotsUsed": synth_used,
            "syntheticSlotsTotal": synth_total,
            "devicePollSlotsUsed": device_used,
            "devicePollSlotsTotal": device_total,
            "resultsQueued": queued,
            "resultsDropped": dropped,
        },
        "autoscaler": autoscaler,
        "maxReplicas": max_replicas,
    })
}

async fn read_live_probe_fleet(state: &AdminState, now: DateTime<Utc>) -> Option<Vec<FleetProbe>> {
    let pool = state.postgres_pool()?;
    let cache = state.cache_backend()?;
    match probe_fleet::read_probe_fleet(pool, cache.as_ref(), now).await {
        Ok(fleet) => Some(fleet),
        Err(err) => {
            tracing::warn!(error = %err, "AdminHealth: could not read the probes' copies");
            None
        }
    }
}

// ---------------------------------------------------------------------------
// ClickHouse Mutations (`GET /api/admin/health/clickhouse-mutations`)
// SECURITY: NEVER selects `command` from `system.mutations` (may contain row values).
// ---------------------------------------------------------------------------

pub(super) async fn collect_clickhouse_mutations(state: &AdminState) -> Value {
    let unchecked = || {
        json!({
            "checked": false,
            "unfinished": Value::Null,
            "failed": Value::Null,
            "mutations": [],
            "activeMerges": Value::Null,
            "settings": [],
        })
    };

    let Some(ch) = state.clickhouse_client() else {
        return unchecked();
    };
    if ch.ping().await.is_err() {
        return unchecked();
    }

    #[derive(Deserialize)]
    struct SummaryRow {
        #[serde(default)]
        unfinished: Value,
        #[serde(default)]
        failed: Value,
    }

    #[derive(Deserialize)]
    struct MutationRow {
        database: String,
        table: String,
        mutation_id: String,
        #[serde(default)]
        parts_to_do: Value,
        #[serde(default)]
        create_time: Option<String>,
        #[serde(default)]
        latest_fail_time: Option<String>,
        #[serde(default)]
        latest_fail_reason: Option<String>,
    }

    #[derive(Deserialize)]
    struct CountRow {
        #[serde(default)]
        cnt: Value,
    }

    #[derive(Deserialize)]
    struct SettingRow {
        name: String,
        value: String,
    }

    let summary = ch
        .query_json_rows::<SummaryRow>(
            "SELECT countIf(is_done = 0) AS unfinished, countIf(latest_fail_reason != '') AS failed \
             FROM system.mutations",
        )
        .await
        .ok()
        .and_then(|rows| rows.into_iter().next());

    let mut mutations_json = Vec::new();
    let mut fallback_unfinished: u64 = 0;
    let mut fallback_failed: u64 = 0;

    // Deliberately excludes `command` (may hold customer row literals).
    if let Ok(rows) = ch
        .query_json_rows::<MutationRow>(
            "SELECT database, table, mutation_id, parts_to_do, \
             toString(create_time) AS create_time, \
             toString(latest_fail_time) AS latest_fail_time, \
             latest_fail_reason \
             FROM system.mutations \
             WHERE is_done = 0 OR latest_fail_reason != '' \
             ORDER BY create_time ASC LIMIT 50",
        )
        .await
    {
        for row in rows {
            let parts_to_do = parse_u64_json(&row.parts_to_do);
            let fail_reason = scrub_mutation_fail_reason(row.latest_fail_reason.as_deref());
            if parts_to_do > 0 {
                fallback_unfinished += 1;
            }
            if fail_reason.is_some() {
                fallback_failed += 1;
            }
            mutations_json.push(json!({
                "database": row.database,
                "table": row.table,
                "mutationId": row.mutation_id,
                "partsToDo": parts_to_do,
                "createdAt": row.create_time,
                "failedAt": row.latest_fail_time.filter(|s| !s.starts_with("1970-01-01")),
                "failReason": fail_reason,
            }));
        }
    }

    let unfinished = summary
        .as_ref()
        .map(|s| parse_u64_json(&s.unfinished))
        .unwrap_or(fallback_unfinished);
    let failed = summary
        .as_ref()
        .map(|s| parse_u64_json(&s.failed))
        .unwrap_or(fallback_failed);

    let active_merges = ch
        .query_json_rows::<CountRow>("SELECT count() AS cnt FROM system.merges")
        .await
        .ok()
        .and_then(|rows| rows.first().map(|r| parse_u64_json(&r.cnt)))
        .unwrap_or(0);

    let settings_json = ch
        .query_json_rows::<SettingRow>(
            "SELECT name, value FROM system.server_settings \
             WHERE name IN ('background_pool_size', 'max_concurrent_insert_queries', 'max_concurrent_queries') \
             ORDER BY name ASC",
        )
        .await
        .map(|rows| {
            rows.into_iter()
                .map(|r| json!({ "name": r.name, "value": r.value }))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    json!({
        "checked": true,
        "unfinished": unfinished,
        "failed": failed,
        "mutations": mutations_json,
        "activeMerges": active_merges,
        "settings": settings_json,
    })
}

pub(crate) async fn handle_get_clickhouse_mutations(State(state): State<AdminState>) -> Response {
    json_ok(collect_clickhouse_mutations(&state).await)
}

// ---------------------------------------------------------------------------
// Fleet (`GET /api/admin/health/fleet`) & Probe Replicas (`GET /api/admin/health/probe-replicas`)
// ---------------------------------------------------------------------------

pub(super) async fn collect_fleet(state: &AdminState) -> Value {
    let now_dt = Utc::now();
    let now = now_dt.to_rfc3339();
    let install_kind = install_kind_from_state(state);
    let server_version = state.app_version().to_string();

    let Some(pool) = state.postgres_pool() else {
        return json!({
            "checkedAt": now,
            "installKind": install_kind,
            "serverVersion": server_version,
            "globalProbes": Value::Null,
            "globalRunners": Value::Null,
        });
    };

    let live_fleet_by_id: HashMap<String, FleetProbe> = read_live_probe_fleet(state, now_dt)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|p| (p.probe_id.to_ascii_lowercase(), p))
        .collect();

    let global_probes = if pg_table_exists(pool, "Probe").await {
        let rows = sqlx::query(
            r#"
            SELECT "_id", "name", "lastAlive", "reportedVersion", "probeVersion",
                   "connectionStatus", "checksLateSince", "checksLastLateAt",
                   "checksLastLateDueAt", "devicePollsLateSince", "devicePollsLastLateAt",
                   "devicePollsLastLateDueAt"
            FROM "Probe"
            WHERE "deletedAt" IS NULL AND "isGlobalProbe" = true
            ORDER BY "name" ASC
            "#,
        )
        .fetch_all(pool)
        .await
        .unwrap_or_default();

        let list: Vec<Value> = rows
            .into_iter()
            .map(|row| {
                let id: Uuid = row.try_get("_id").unwrap_or_default();
                let id_str = id.to_string();
                let last_alive: Option<DateTime<Utc>> = row.try_get("lastAlive").ok().flatten();
                let reported_ver: Option<String> = row.try_get("reportedVersion").ok().flatten();
                let probe_ver: Option<String> = row.try_get("probeVersion").ok().flatten();
                let replica_summary = live_fleet_by_id
                    .get(&id_str.to_ascii_lowercase())
                    .map(|probe| summarize_fleet_probe_replicas(&probe.replicas, now_dt))
                    .unwrap_or_else(|| {
                        json!({
                            "replicaCount": 0,
                            "unhealthyReplicaCount": 0,
                            "load": Value::Null,
                            "autoscaler": Value::Null,
                            "maxReplicas": Value::Null,
                        })
                    });

                json!({
                    "id": id_str,
                    "name": row.try_get::<String, _>("name").unwrap_or_default(),
                    "lastAlive": last_alive.map(|t| t.to_rfc3339()),
                    "checksLateSince": row.try_get::<Option<DateTime<Utc>>, _>("checksLateSince").ok().flatten().map(|t| t.to_rfc3339()),
                    "checksLastLateAt": row.try_get::<Option<DateTime<Utc>>, _>("checksLastLateAt").ok().flatten().map(|t| t.to_rfc3339()),
                    "checksLastLateDueAt": row.try_get::<Option<DateTime<Utc>>, _>("checksLastLateDueAt").ok().flatten().map(|t| t.to_rfc3339()),
                    "devicePollsLateSince": row.try_get::<Option<DateTime<Utc>>, _>("devicePollsLateSince").ok().flatten().map(|t| t.to_rfc3339()),
                    "devicePollsLastLateAt": row.try_get::<Option<DateTime<Utc>>, _>("devicePollsLastLateAt").ok().flatten().map(|t| t.to_rfc3339()),
                    "devicePollsLastLateDueAt": row.try_get::<Option<DateTime<Utc>>, _>("devicePollsLastLateDueAt").ok().flatten().map(|t| t.to_rfc3339()),
                    "version": reported_ver.or(probe_ver),
                    "replicaCount": replica_summary["replicaCount"],
                    "unhealthyReplicaCount": replica_summary["unhealthyReplicaCount"],
                    "load": replica_summary["load"],
                    "autoscaler": replica_summary["autoscaler"],
                    "maxReplicas": replica_summary["maxReplicas"],
                })
            })
            .collect();
        Value::Array(list)
    } else {
        Value::Array(Vec::new())
    };

    let global_runners = if pg_table_exists(pool, "Runner").await {
        let rows = sqlx::query(
            r#"
            SELECT "_id", "name", "lastAlive", "agentVersion", "connectionStatus"
            FROM "Runner"
            WHERE "deletedAt" IS NULL AND "isGlobalRunner" = true
            ORDER BY "name" ASC
            "#,
        )
        .fetch_all(pool)
        .await
        .unwrap_or_default();

        let list: Vec<Value> = rows
            .into_iter()
            .map(|row| {
                let id: Uuid = row.try_get("_id").unwrap_or_default();
                let last_alive: Option<DateTime<Utc>> = row.try_get("lastAlive").ok().flatten();
                let status: Option<String> = row.try_get("connectionStatus").ok().flatten();
                json!({
                    "id": id.to_string(),
                    "name": row.try_get::<String, _>("name").unwrap_or_default(),
                    "lastAlive": last_alive.map(|t| t.to_rfc3339()),
                    "version": row.try_get::<Option<String>, _>("agentVersion").ok().flatten(),
                    "isConnected": status.as_deref() == Some("connected"),
                })
            })
            .collect();
        Value::Array(list)
    } else {
        Value::Array(Vec::new())
    };

    json!({
        "checkedAt": now,
        "installKind": install_kind,
        "serverVersion": server_version,
        "globalProbes": global_probes,
        "globalRunners": global_runners,
    })
}

pub(crate) async fn handle_get_fleet(State(state): State<AdminState>) -> Response {
    json_ok(collect_fleet(&state).await)
}

/// `GET /api/admin/health/probe-replicas` (`ProbeReplicas.ts::getProbeReplicasAnswer`).
pub(crate) async fn handle_get_probe_replicas(State(state): State<AdminState>) -> Response {
    let now = Utc::now();
    let Some(mut fleet) = read_live_probe_fleet(&state, now).await else {
        return json_ok(json!({ "checked": false, "probes": [] }));
    };

    fleet.sort_by(|a, b| a.probe_name.cmp(&b.probe_name));

    let probes: Vec<Value> = fleet
        .into_iter()
        .map(|mut probe| {
            probe.replicas.sort_by(|a, b| a.hostname.cmp(&b.hostname));
            let replicas: Vec<Value> = probe
                .replicas
                .iter()
                .map(|replica| {
                    let mut issue_kinds: Vec<&'static str> = Vec::new();
                    for issue in &probe.issues {
                        if issue.instance_id == replica.instance_id {
                            let wire = issue_kind_wire(issue.kind);
                            if !issue_kinds.contains(&wire) {
                                issue_kinds.push(wire);
                            }
                        }
                    }
                    json!({
                        "instanceId": replica.instance_id,
                        "hostname": replica.hostname,
                        "version": replica.reported_version,
                        "reportedAt": replica.reported_at.to_rfc3339(),
                        "issues": issue_kinds,
                        "facts": replica_facts_json(replica, &probe.issues),
                    })
                })
                .collect();
            json!({
                "probeId": probe.probe_id,
                "probeName": probe.probe_name,
                "replicas": replicas,
            })
        })
        .collect();

    json_ok(json!({
        "checked": true,
        "probes": probes,
    }))
}

// ---------------------------------------------------------------------------
// Versions (`GET /api/admin/health/versions`)
// ---------------------------------------------------------------------------

pub(crate) async fn collect_versions(state: &AdminState) -> Value {
    let now_dt = Utc::now();
    let now = now_dt.to_rfc3339();
    let app_version = state.app_version().to_string();
    let install_kind = install_kind_from_state(state);
    let settings = state.health_settings();
    let build = settings
        .git_sha
        .as_deref()
        .map(str::trim)
        .filter(|sha| !sha.is_empty() && !sha.eq_ignore_ascii_case("unknown"))
        .map(ToOwned::to_owned);
    let edition = if settings.is_enterprise_edition == Some(true) {
        "Enterprise"
    } else {
        "Community"
    };

    let mut datastores = Vec::new();
    if let Some(pool) = state.postgres_pool() {
        let pg_ver: Option<String> = sqlx::query_scalar("SHOW server_version")
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();
        datastores.push(json!({ "name": "PostgreSQL", "version": pg_ver }));
    }
    if let Some(ch) = state.clickhouse_client() {
        #[derive(Deserialize)]
        struct VerRow {
            v: String,
        }
        let ch_ver = ch
            .query_json_rows::<VerRow>("SELECT version() AS v")
            .await
            .ok()
            .and_then(|rows| rows.into_iter().next().map(|r| r.v));
        datastores.push(json!({ "name": "ClickHouse", "version": ch_ver }));
    }
    if let Some(valkey) = state.cache_backend().and_then(|cache| cache.as_valkey()) {
        let valkey_ver = valkey
            .info_section("server")
            .await
            .ok()
            .as_deref()
            .and_then(parse_valkey_server_version);
        datastores.push(json!({ "name": "Valkey", "version": valkey_ver }));
    }

    let live_fleet_by_id: HashMap<String, FleetProbe> = read_live_probe_fleet(state, now_dt)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|p| (p.probe_id.to_ascii_lowercase(), p))
        .collect();

    let fleet = collect_fleet(state).await;
    let global_probes = fleet["globalProbes"].as_array().map(|arr| {
        arr.iter()
            .map(|p| {
                let id_key = p["id"].as_str().unwrap_or_default().to_ascii_lowercase();
                let mut replicas: Vec<Value> = live_fleet_by_id
                    .get(&id_key)
                    .map(|probe| {
                        let mut fresh = reporting_replicas(&probe.replicas, now_dt);
                        fresh.sort_by(|a, b| a.hostname.cmp(&b.hostname));
                        fresh
                            .into_iter()
                            .map(|r| {
                                json!({
                                    "hostname": r.hostname,
                                    "version": r.reported_version,
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                if replicas.is_empty() {
                    replicas = Vec::new();
                }
                let is_connected = p["replicaCount"].as_u64().unwrap_or(0) > 0
                    || p["lastAlive"]
                        .as_str()
                        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                        .is_some_and(|t| {
                            now_dt
                                .signed_duration_since(t.with_timezone(&Utc))
                                .num_seconds()
                                <= 300
                        });
                json!({
                    "id": p["id"],
                    "name": p["name"],
                    "version": p["version"],
                    "isConnected": is_connected,
                    "replicas": replicas,
                })
            })
            .collect::<Vec<_>>()
    });

    let global_runners = fleet["globalRunners"].as_array().map(|arr| {
        arr.iter()
            .map(|r| {
                json!({
                    "id": r["id"],
                    "name": r["name"],
                    "version": r["version"],
                    "isConnected": r["isConnected"],
                })
            })
            .collect::<Vec<_>>()
    });

    let processes = read_process_fleet(state).await.map(|fleet| {
        fleet
            .running
            .iter()
            .map(|process| {
                json!({
                    "role": process.view.role,
                    "hostname": process.view.hostname,
                    "version": process.view.version,
                    "build": process.view.build,
                    "startedAt": process.view.started_at,
                })
            })
            .collect::<Vec<_>>()
    });

    json!({
        "checkedAt": now,
        "installKind": install_kind,
        "server": {
            "version": app_version,
            "build": build,
            "edition": edition,
            "runtime": "rust",
        },
        "processes": processes,
        "globalProbes": global_probes,
        "globalRunners": global_runners,
        "datastores": datastores,
    })
}

pub(crate) async fn handle_get_versions(State(state): State<AdminState>) -> Response {
    json_ok(collect_versions(&state).await)
}
