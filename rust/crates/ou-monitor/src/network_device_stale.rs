//! Network Device stale-poll sweep (`NetworkDeviceMonitor:CheckStalePolls`, `#14428` Finding 7,
//! matching Node's `NetworkDeviceStalePoll.ts` and `CheckStalePolls.ts`):
//!
//! - 10-minute staleness floor: `max(3 * pollingIntervalInMinutes, 10)`
//! - A poll that came and said nothing of the device, as its probe cannot ping it, came
//!   (`lastPollReceivedAt`, #17751): such a device is not taken for a silent one
//! - [`ReceivingCoverage::get_silence_cutoff`] so OneUptime outages never blame devices
//! - Skips `monitoringMethod == 'Monitor'`
//! - Handles never-polled devices (`lastPolledAt IS NULL`, measured from `max(device.createdAt, monitor.createdAt)`)
//!   and gone devices (`MonitorNetworkDevice` pointing to a deleted device)
//! - Probe backlog awareness (`WaitingForProbe` allowance = `ceil(behind_ms / 60_000) + 5`)
//! - Keyset pagination (`_id > cursor ORDER BY _id ASC LIMIT 200`)
//! - Per-spell Valkey/cache deduplication (`network-device-stale-poll-reported:{monitorId}:{deviceId}`, 30d TTL)
//! - NEVER mutates `NetworkDevice.isReachable` / `isSnmpReachable`
//! - Evaluates with top-level `isOnline: false`, `isStalePoll: true`, `pingResponse`, and descriptive `failureCause`.

use crate::criteria_types::extra_check_on;
use crate::evaluator::{EvaluationError, PgMonitorEvaluator};
use crate::receiving_coverage::ReceivingCoverage;
use crate::records::steps_of_row;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::CacheBackend;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use std::time::{Duration, Instant};
use uuid::Uuid;

pub const DEFAULT_POLLING_INTERVAL_IN_MINUTES: i32 = 5;
pub const MISSED_POLLS_BEFORE_STALE: i64 = 3;
pub const MIN_STALE_AFTER_IN_MINUTES: i64 = 10;
pub const PROBE_BACKLOG_ALLOWANCE_IN_MINUTES: i64 = 5;
pub const STALE_DEVICE_PAGE_SIZE: i64 = 200;
pub const STALE_POLL_REPORT_TTL_SECONDS: u64 = 30 * 86_400;

/// Device fields needed to classify staleness.
#[derive(Debug, Clone)]
pub struct StalePollDevice {
    pub id: Uuid,
    pub project_id: Uuid,
    pub name: String,
    pub hostname: Option<String>,
    pub probe_id: Option<Uuid>,
    pub polling_interval_in_minutes: Option<i32>,
    pub last_polled_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

/// Probe status & backlog fields needed to distinguish probe backlog from device staleness.
#[derive(Debug, Clone)]
pub struct StalePollProbe {
    pub id: Uuid,
    pub name: String,
    pub connection_status: Option<String>,
    pub last_alive: Option<DateTime<Utc>>,
    pub device_polls_late_since: Option<DateTime<Utc>>,
    pub device_polls_last_late_at: Option<DateTime<Utc>>,
    pub device_polls_last_late_due_at: Option<DateTime<Utc>>,
}

/// Outcome of classifying a device's poll freshness.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StalePollState {
    OnTime,
    WaitingForProbe,
    Stale,
}

/// Full stale classification with human-readable `failureCause` reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StalePollClassification {
    pub state: StalePollState,
    pub reason: Option<String>,
    pub stale_after_in_minutes: i64,
}

/// Summary returned by [`run_stale_poll_sweep`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StalePollSweepSummary {
    pub devices_checked: usize,
    pub waiting_for_probe: usize,
    pub deduplicated: usize,
    pub monitors_evaluated: usize,
}

/// Computes the staleness threshold in minutes: `max(3 * interval, 10)`.
pub fn stale_after_in_minutes(interval: Option<i32>) -> i64 {
    let iv = i64::from(
        interval
            .unwrap_or(DEFAULT_POLLING_INTERVAL_IN_MINUTES)
            .max(1),
    );
    (iv * MISSED_POLLS_BEFORE_STALE).max(MIN_STALE_AFTER_IN_MINUTES)
}

/// Computes extra minutes to wait for a connected probe that is currently behind on device polls:
/// `ceil(behind_ms / 60_000) + 5` when connected and `devicePollsLateSince` is set.
pub fn probe_backlog_in_minutes(probe: &StalePollProbe) -> Option<i64> {
    let connected = probe
        .connection_status
        .as_deref()
        .is_some_and(|s| s.eq_ignore_ascii_case("connected"));
    if !connected || probe.device_polls_late_since.is_none() {
        return None;
    }
    let late_at = probe.device_polls_last_late_at?;
    let due_at = probe.device_polls_last_late_due_at?;
    let behind_ms = (late_at - due_at).num_milliseconds();
    if behind_ms <= 0 {
        return None;
    }
    Some((behind_ms + 59_999) / 60_000 + PROBE_BACKLOG_ALLOWANCE_IN_MINUTES)
}

/// Returns the deduplication spell token for a device (`"gone"`, `"never"`, or RFC3339 `lastPolledAt`).
pub fn spell_of(device: Option<&StalePollDevice>) -> String {
    match device {
        None => "gone".to_string(),
        Some(d) => match d.last_polled_at {
            None => "never".to_string(),
            Some(ts) => ts.to_rfc3339(),
        },
    }
}

/// Returns `true` if any enabled criteria filter on `step` can judge unreachability
/// (`SNMP Device Is Online == False` or `Device Is Reachable (ICMP) == False`).
pub fn step_can_say_unreachable(step: &Value) -> bool {
    let Some(instances) = step
        .get("monitorCriteria")
        .and_then(|mc| mc.pointer("/value/monitorCriteriaInstanceArray"))
        .and_then(Value::as_array)
    else {
        return false;
    };
    for inst in instances {
        let Some(c) = inst.get("value").and_then(Value::as_object) else {
            continue;
        };
        if c.get("isEnabled") == Some(&Value::Bool(false)) {
            continue;
        }
        if let Some(filters) = c.get("filters").and_then(Value::as_array) {
            for f in filters {
                let check_on = f.get("checkOn").and_then(Value::as_str).unwrap_or("");
                let ft = f.get("filterType").and_then(Value::as_str).unwrap_or("");
                if matches!(
                    check_on,
                    extra_check_on::SNMP_IS_ONLINE | extra_check_on::ICMP_IS_REACHABLE
                ) && ft == "False"
                {
                    return true;
                }
            }
        }
    }
    false
}

/// Classifies a `(device, probe, monitor_created_at)` against `receiving_cutoff`
/// (the timestamp corresponding to `stale_after_in_minutes` of OneUptime receiving time)
/// and optional `backlog_cutoff` (when probe is behind).
pub fn classify_stale_poll(
    device: &StalePollDevice,
    probe: Option<&StalePollProbe>,
    monitor_created_at: DateTime<Utc>,
    receiving_cutoff: DateTime<Utc>,
    backlog_cutoff: Option<DateTime<Utc>>,
) -> StalePollClassification {
    let base_window = stale_after_in_minutes(device.polling_interval_in_minutes);
    let reference_time = device
        .last_polled_at
        .unwrap_or_else(|| device.created_at.max(monitor_created_at));

    if reference_time > receiving_cutoff {
        return StalePollClassification {
            state: StalePollState::OnTime,
            reason: None,
            stale_after_in_minutes: base_window,
        };
    }

    // Check probe backlog allowance: if probe is connected & behind, and reference_time
    // is newer than the extended backlog cutoff, hold as WaitingForProbe.
    if let (Some(p), Some(ext_cutoff)) = (probe, backlog_cutoff) {
        if let Some(extra_mins) = probe_backlog_in_minutes(p) {
            if reference_time > ext_cutoff {
                return StalePollClassification {
                    state: StalePollState::WaitingForProbe,
                    reason: Some(format!(
                        "Waiting for probe \"{}\" which is running behind on device polls.",
                        p.name
                    )),
                    stale_after_in_minutes: base_window + extra_mins,
                };
            }
        }
    }

    let reason = if device.probe_id.is_none() {
        format!(
            "No probe is assigned to network device \"{}\", so it has not been polled for at least {base_window} minutes.",
            device.name
        )
    } else if device
        .hostname
        .as_deref()
        .map(str::trim)
        .is_none_or(str::is_empty)
    {
        format!(
            "Network device \"{}\" has no hostname or IP address configured, so it cannot be polled.",
            device.name
        )
    } else if let Some(p) = probe {
        let disconnected = p
            .connection_status
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case("disconnected"));
        if disconnected {
            match p.last_alive {
                Some(ts) => format!(
                    "Assigned probe \"{}\" is disconnected (last alive at {}), so no poll has arrived for \"{}\" in the last {base_window} minutes.",
                    p.name,
                    ts.to_rfc3339(),
                    device.name
                ),
                None => format!(
                    "Assigned probe \"{}\" is disconnected, so no poll has arrived for \"{}\" in the last {base_window} minutes.",
                    p.name, device.name
                ),
            }
        } else if probe_backlog_in_minutes(p).is_some() {
            format!(
                "No poll has arrived for \"{}\" from probe \"{}\" beyond both its {base_window}-minute window and the probe's current backlog.",
                device.name, p.name
            )
        } else {
            format!(
                "No poll has arrived for \"{}\" from probe \"{}\" in the last {base_window} minutes.",
                device.name, p.name
            )
        }
    } else {
        format!(
            "No poll has arrived for network device \"{}\" in the last {base_window} minutes.",
            device.name
        )
    };

    StalePollClassification {
        state: StalePollState::Stale,
        reason: Some(reason),
        stale_after_in_minutes: base_window,
    }
}

/// Where the silence of a network device that was reported to a monitor is remembered.
pub const REPORTED_SILENCE_NAMESPACE: &str = "network-device-stale-poll-reported";

fn stale_dedupe_key(monitor_id: Uuid, device_id: Uuid) -> String {
    format!("{REPORTED_SILENCE_NAMESPACE}:{monitor_id}:{device_id}")
}

async fn load_missing_probes(
    pool: &PgPool,
    needed_probes: &[Uuid],
    probe_cache: &mut HashMap<Uuid, StalePollProbe>,
) -> Result<(), EvaluationError> {
    if needed_probes.is_empty() {
        return Ok(());
    }
    let prows = sqlx::query(
        r#"SELECT "_id", "name", "connectionStatus", "lastAlive",
                  "devicePollsLateSince", "devicePollsLastLateAt", "devicePollsLastLateDueAt"
           FROM "Probe"
           WHERE "_id" = ANY($1::uuid[]) AND "deletedAt" IS NULL"#,
    )
    .bind(needed_probes)
    .fetch_all(pool)
    .await?;
    for prow in prows {
        let pid: Uuid = prow.try_get("_id")?;
        probe_cache.insert(
            pid,
            StalePollProbe {
                id: pid,
                name: prow
                    .try_get::<Option<String>, _>("name")?
                    .unwrap_or_default(),
                connection_status: prow.try_get("connectionStatus")?,
                last_alive: prow.try_get("lastAlive")?,
                device_polls_late_since: prow.try_get("devicePollsLateSince")?,
                device_polls_last_late_at: prow.try_get("devicePollsLastLateAt")?,
                device_polls_last_late_due_at: prow.try_get("devicePollsLastLateDueAt")?,
            },
        );
    }
    Ok(())
}

struct StaleDeviceEvalInput<'a> {
    pool: &'a PgPool,
    evaluator: &'a PgMonitorEvaluator,
    cache: Option<&'a dyn CacheBackend>,
    device: &'a StalePollDevice,
    probe: Option<&'a StalePollProbe>,
    base_cutoff: DateTime<Utc>,
    backlog_cutoff: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
}

async fn evaluate_device_stale_monitors(
    input: &StaleDeviceEvalInput<'_>,
    summary: &mut StalePollSweepSummary,
) -> Result<(), EvaluationError> {
    let StaleDeviceEvalInput {
        pool,
        evaluator,
        cache,
        device,
        probe,
        base_cutoff,
        backlog_cutoff,
        now,
    } = *input;
    let monitors = sqlx::query(
        r#"SELECT m."_id", m."monitorSteps", m."createdAt"
           FROM "MonitorNetworkDevice" mnd
           INNER JOIN "Monitor" m ON m."_id" = mnd."monitorId"
           WHERE mnd."networkDeviceId" = $1
             AND m."projectId" = $2
             AND m."monitorType" = 'Network Device'
             AND m."deletedAt" IS NULL
             AND m."isArchived" = FALSE
             AND m."disableActiveMonitoring" = FALSE"#,
    )
    .bind(device.id)
    .bind(device.project_id)
    .fetch_all(pool)
    .await?;

    let spell = spell_of(Some(device));
    for mrow in monitors {
        let monitor_id: Uuid = mrow.try_get("_id")?;
        let monitor_created_at: DateTime<Utc> = mrow.try_get("createdAt")?;
        let steps = steps_of_row(&mrow)?;

        let cls = classify_stale_poll(
            device,
            probe,
            monitor_created_at,
            base_cutoff,
            backlog_cutoff,
        );
        match cls.state {
            StalePollState::OnTime => continue,
            StalePollState::WaitingForProbe => {
                summary.waiting_for_probe += 1;
                continue;
            }
            StalePollState::Stale => {}
        }

        let Some(step_val) = first_unreachable_step(&steps) else {
            continue;
        };
        let step_id = step_val
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("default");

        let dedupe_key = stale_dedupe_key(monitor_id, device.id);
        if let Some(c) = cache {
            if c.get(&dedupe_key).await.ok().flatten().as_deref() == Some(spell.as_str()) {
                summary.deduplicated += 1;
                continue;
            }
        }

        let mut payload = json!({
            "projectId": device.project_id.to_string(),
            "monitorId": monitor_id.to_string(),
            "monitorStepId": step_id,
            "networkDeviceId": device.id.to_string(),
            "isOnline": false,
            "isStalePoll": true,
            "pingResponse": {
                "packetsSent": 0,
                "packetsReceived": 0,
                "packetLossPercent": 100.0,
                "isReachable": false,
            },
            "failureCause": cls.reason.unwrap_or_else(|| "Network device poll is stale.".to_string()),
            "monitoredAt": now.to_rfc3339(),
            "ingestedAt": now.to_rfc3339(),
        });
        if let (Some(pid), Some(obj)) = (device.probe_id, payload.as_object_mut()) {
            obj.insert("probeId".to_string(), Value::String(pid.to_string()));
        }

        match evaluator.evaluate_network_device(&payload, now).await {
            Ok(_) => {
                summary.monitors_evaluated += 1;
                if let Some(c) = cache {
                    let _ = c
                        .set(
                            &dedupe_key,
                            spell.clone(),
                            Duration::from_secs(STALE_POLL_REPORT_TTL_SECONDS),
                        )
                        .await;
                }
            }
            Err(EvaluationError::Refused(_) | EvaluationError::NotJudged(_)) => {}
            Err(err) => {
                evaluator
                    .give_up_check(Some(monitor_id), &err.to_string())
                    .await;
            }
        }
    }
    Ok(())
}

async fn evaluate_gone_devices(
    pool: &PgPool,
    evaluator: &PgMonitorEvaluator,
    cache: Option<&dyn CacheBackend>,
    now: DateTime<Utc>,
    summary: &mut StalePollSweepSummary,
) -> Result<(), EvaluationError> {
    let gone_rows = sqlx::query(
        r#"SELECT mnd."monitorId", mnd."networkDeviceId", m."projectId", m."monitorSteps"
           FROM "MonitorNetworkDevice" mnd
           INNER JOIN "Monitor" m ON m."_id" = mnd."monitorId"
           INNER JOIN "Project" p ON p."_id" = m."projectId"
           LEFT JOIN "NetworkDevice" d ON d."_id" = mnd."networkDeviceId" AND d."deletedAt" IS NULL
           WHERE d."_id" IS NULL
             AND m."monitorType" = 'Network Device'
             AND m."deletedAt" IS NULL
             AND m."isArchived" = FALSE
             AND m."disableActiveMonitoring" = FALSE
             AND p."deletedAt" IS NULL
             AND p."isBlocked" = FALSE
           LIMIT 500"#,
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    let spell = spell_of(None);
    for row in gone_rows {
        let monitor_id: Uuid = row.try_get("monitorId")?;
        let device_id: Uuid = row.try_get("networkDeviceId")?;
        let project_id: Uuid = row.try_get("projectId")?;
        let steps = steps_of_row(&row)?;
        let Some(step_val) = first_unreachable_step(&steps) else {
            continue;
        };
        let step_id = step_val
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("default");

        let dedupe_key = stale_dedupe_key(monitor_id, device_id);
        if let Some(c) = cache {
            if c.get(&dedupe_key).await.ok().flatten().as_deref() == Some(spell.as_str()) {
                summary.deduplicated += 1;
                continue;
            }
        }
        let payload = json!({
            "projectId": project_id.to_string(),
            "monitorId": monitor_id.to_string(),
            "monitorStepId": step_id,
            "networkDeviceId": device_id.to_string(),
            "isOnline": false,
            "isStalePoll": true,
            "pingResponse": {
                "packetsSent": 0,
                "packetsReceived": 0,
                "packetLossPercent": 100.0,
                "isReachable": false,
            },
            "failureCause": "The network device watched by this monitor no longer exists or has been deleted.",
            "monitoredAt": now.to_rfc3339(),
            "ingestedAt": now.to_rfc3339(),
        });
        if evaluator
            .evaluate_network_device(&payload, now)
            .await
            .is_ok()
        {
            summary.monitors_evaluated += 1;
            if let Some(c) = cache {
                let _ = c
                    .set(
                        &dedupe_key,
                        spell.clone(),
                        Duration::from_secs(STALE_POLL_REPORT_TTL_SECONDS),
                    )
                    .await;
            }
        }
    }
    Ok(())
}

/// Runs the full `NetworkDeviceMonitor:CheckStalePolls` sweep (`#14428` Finding 7).
///
/// Uses `receiving_coverage.get_silence_cutoff`, keyset pagination (`LIMIT 200`),
/// probe backlog allowance, per-spell deduplication in `cache`, never mutates
/// `NetworkDevice.isReachable`, and evaluates eligible monitors with top-level
/// `isOnline: false, isStalePoll: true`.
pub async fn run_stale_poll_sweep(
    pool: &PgPool,
    evaluator: &PgMonitorEvaluator,
    receiving_coverage: &ReceivingCoverage,
    cache: Option<&dyn CacheBackend>,
    now: DateTime<Utc>,
    deadline_secs: u64,
) -> Result<StalePollSweepSummary, EvaluationError> {
    let started = Instant::now();
    let mut summary = StalePollSweepSummary::default();
    let mut cutoff_cache: HashMap<i64, DateTime<Utc>> = HashMap::new();

    let min_cutoff = receiving_coverage
        .get_silence_cutoff(MIN_STALE_AFTER_IN_MINUTES, now)
        .await;
    cutoff_cache.insert(MIN_STALE_AFTER_IN_MINUTES, min_cutoff);

    let mut after_id: Option<Uuid> = None;
    let mut probe_cache: HashMap<Uuid, StalePollProbe> = HashMap::new();

    // 1. Keyset-paginated sweep over active, non-Monitor-method NetworkDevices.
    while started.elapsed().as_secs() < deadline_secs {
        let rows = sqlx::query(
            r#"SELECT d."_id", d."projectId", d."name", d."hostname", d."probeId",
                      d."pollingIntervalInMinutes",
                      GREATEST(d."lastPolledAt", d."lastPollReceivedAt") AS "lastPolledAt",
                      d."createdAt"
               FROM "NetworkDevice" d
               INNER JOIN "Project" p ON p."_id" = d."projectId"
               WHERE d."deletedAt" IS NULL
                 AND COALESCE(d."isArchived", FALSE) = FALSE
                 AND COALESCE(d."isPollingEnabled", TRUE) = TRUE
                 AND (d."monitoringMethod" IS NULL OR d."monitoringMethod" <> 'Monitor')
                 AND p."deletedAt" IS NULL
                 AND p."isBlocked" = FALSE
                 AND (d."lastPolledAt" IS NULL OR d."lastPolledAt" <= $1)
                 AND (d."lastPollReceivedAt" IS NULL OR d."lastPollReceivedAt" <= $1)
                 AND ($2::uuid IS NULL OR d."_id" > $2)
               ORDER BY d."_id" ASC
               LIMIT $3"#,
        )
        .bind(min_cutoff)
        .bind(after_id)
        .bind(STALE_DEVICE_PAGE_SIZE)
        .fetch_all(pool)
        .await?;

        if rows.is_empty() {
            break;
        }
        let page_len = rows.len() as i64;

        let mut devices: Vec<StalePollDevice> = Vec::with_capacity(rows.len());
        let mut needed_probes: Vec<Uuid> = Vec::new();
        for row in rows {
            let id: Uuid = row.try_get("_id")?;
            after_id = Some(id);
            let probe_id: Option<Uuid> = row.try_get("probeId")?;
            if let Some(pid) = probe_id {
                if !probe_cache.contains_key(&pid) && !needed_probes.contains(&pid) {
                    needed_probes.push(pid);
                }
            }
            devices.push(StalePollDevice {
                id,
                project_id: row.try_get("projectId")?,
                name: row
                    .try_get::<Option<String>, _>("name")?
                    .unwrap_or_default(),
                hostname: row.try_get("hostname")?,
                probe_id,
                polling_interval_in_minutes: row.try_get("pollingIntervalInMinutes")?,
                last_polled_at: row.try_get("lastPolledAt")?,
                created_at: row.try_get("createdAt")?,
            });
        }

        load_missing_probes(pool, &needed_probes, &mut probe_cache).await?;

        for device in devices {
            if started.elapsed().as_secs() >= deadline_secs {
                break;
            }
            summary.devices_checked += 1;

            let base_mins = stale_after_in_minutes(device.polling_interval_in_minutes);
            let base_cutoff = if let Some(&c) = cutoff_cache.get(&base_mins) {
                c
            } else {
                let c = receiving_coverage.get_silence_cutoff(base_mins, now).await;
                cutoff_cache.insert(base_mins, c);
                c
            };

            let probe = device.probe_id.and_then(|pid| probe_cache.get(&pid));
            let backlog_cutoff = if let Some(extra) = probe.and_then(probe_backlog_in_minutes) {
                let total_mins = base_mins + extra;
                let c = if let Some(&cached) = cutoff_cache.get(&total_mins) {
                    cached
                } else {
                    let computed = receiving_coverage.get_silence_cutoff(total_mins, now).await;
                    cutoff_cache.insert(total_mins, computed);
                    computed
                };
                Some(c)
            } else {
                None
            };

            evaluate_device_stale_monitors(
                &StaleDeviceEvalInput {
                    pool,
                    evaluator,
                    cache,
                    device: &device,
                    probe,
                    base_cutoff,
                    backlog_cutoff,
                    now,
                },
                &mut summary,
            )
            .await?;
        }

        if page_len < STALE_DEVICE_PAGE_SIZE {
            break;
        }
    }

    // 2. Gone devices: MonitorNetworkDevice rows whose device was deleted/removed.
    if started.elapsed().as_secs() < deadline_secs {
        evaluate_gone_devices(pool, evaluator, cache, now, &mut summary).await?;
    }

    let _ = ChronoDuration::seconds(0);
    Ok(summary)
}

fn first_unreachable_step(steps: &Value) -> Option<&Value> {
    let arr = steps
        .pointer("/value/monitorStepsInstanceArray")
        .and_then(Value::as_array)?;
    for item in arr {
        let Some(step) = item.get("value") else {
            continue;
        };
        if step_can_say_unreachable(step) {
            return Some(step);
        }
    }
    None
}
