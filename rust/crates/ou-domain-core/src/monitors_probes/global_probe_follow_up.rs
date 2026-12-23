//! Follow-up work after global probe monitor moves (`GlobalProbeMonitorMove.followUp`) and
//! additions (`GlobalProbeAddToMonitors.followUp`), matching Node (`#12311`, `#9904`, `#12952`,
//! `#12954`, `#16383`):
//!
//! 1. Tell the target probe its monitors are due (`probe_pending_work::mark_pending_at`).
//! 2. Recompute `Monitor.isNoProbeEnabledOnThisMonitor` and
//!    `Monitor.isAllProbesDisconnectedFromThisMonitor` set-based across every monitor on the
//!    probe (`MonitorService.refreshProbeStatus` / `syncProbeMonitorsSetBased`).
//! 3. Re-evaluate automatic `Monitor.networkDeviceId` ties for every affected monitor
//!    (`MonitorTieOnProbeChange.followProbesOf`), preserving person-made and legacy ties and
//!    recording tie changes on `MonitorFeed`.
//!
//! Every step is best-effort and logs failures rather than failing the already-committed move or
//! add response.

use super::{
    CoreDomainState, DateTime, HashMap, HashSet, PgPool, RenewableLockGuard, RenewableLockOptions,
    Uuid, Value, PROBED_MONITOR_TYPES,
};
use chrono::Utc;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::feed::{GRAY_500, NO_PROJECT_TO_LINK};
use ou_model_hooks::DashboardUrl;
use sqlx::Row as _;
use std::sync::Arc;
use std::time::Duration;

/// Batch size for set-based `refreshProbeStatus` pagination (`REFRESH_PROBE_STATUS_BATCH_SIZE`).
const REFRESH_PROBE_STATUS_BATCH_SIZE: i64 = 1_000;

/// Value stored in `Probe.connectionStatus` when a probe is disconnected.
const PROBE_CONNECTION_STATUS_DISCONNECTED: &str = "Disconnected";

/// Address-checking monitor types whose `monitorDestination` names a host/IP directly
/// (`DEVICE_ADDRESS_MONITOR_TYPES`).
const DEVICE_ADDRESS_MONITOR_TYPES: &[&str] = &["Ping", "IP", "Port", "NTP"];

/// URL-checking monitor types whose `monitorDestination` is a URL on a host
/// (`DEVICE_URL_MONITOR_TYPES`).
const DEVICE_URL_MONITOR_TYPES: &[&str] = &["Website", "API", "SSL Certificate"];

/// Per-monitor lock lease (`MONITOR_TIE_LOCK_TIMEOUT_MS`).
const MONITOR_TIE_LOCK_TTL: Duration = Duration::from_secs(60);

/// Best-effort acquisition wait for a per-monitor tie lock before falling back to CAS.
const MONITOR_TIE_LOCK_WAIT: Duration = Duration::from_secs(5);

/// Runs all three Node follow-up steps after a global probe monitor move or add:
/// pending-work hint, set-based probe status flag refresh, and automatic network-device tie
/// re-evaluation. Never fails its caller.
pub(super) async fn follow_up_global_probe_monitors(
    state: &CoreDomainState,
    probe_id: &str,
    affected_monitor_ids: &[String],
) {
    if affected_monitor_ids.is_empty() {
        return;
    }

    // 1. Tell the target probe it has monitor work waiting (`MonitorProbeService.markProbesPending`).
    if let Some(cache) = state.cache.as_deref() {
        let now = DateTime::from_timestamp_millis(state.now_ms()).unwrap_or_else(Utc::now);
        crate::probe_pending_work::mark_pending_at(
            cache,
            probe_id,
            crate::probe_pending_work::feature::MONITORS,
            now,
        )
        .await;
    }

    let Some(pool) = state.store.pg_pool() else {
        return;
    };

    // 2. Recompute `isNoProbeEnabledOnThisMonitor` and `isAllProbesDisconnectedFromThisMonitor`
    //    across monitors attached to `probe_id` (`MonitorService.refreshProbeStatus`).
    if let Ok(probe_uuid) = Uuid::parse_str(probe_id.trim()) {
        if let Err(err) = refresh_probe_status(pool, probe_uuid, state.config.billing_enabled).await
        {
            tracing::error!(
                probe_id = %probe_id,
                error = %err,
                "Global probe follow-up: refreshProbeStatus failed"
            );
        }
    }

    // 3. Re-evaluate automatic network-device ties (`MonitorTieOnProbeChange.followProbesOf`).
    follow_probes_of_monitors(state, pool, affected_monitor_ids).await;
}

/// Set-based recomputation of `Monitor.isNoProbeEnabledOnThisMonitor` and
/// `Monitor.isAllProbesDisconnectedFromThisMonitor` for every probeable monitor on `probe_id`
/// (matching Node's `MonitorService.syncProbeMonitorsSetBased`).
pub(super) async fn refresh_probe_status(
    pool: &PgPool,
    probe_id: Uuid,
    billing_enabled: bool,
) -> Result<usize, sqlx::Error> {
    let probable_types: Vec<&str> = PROBED_MONITOR_TYPES.to_vec();
    let mut cursor: Option<Uuid> = None;
    let mut updated_total = 0usize;

    loop {
        let batch_monitor_ids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT mp."monitorId"
               FROM "MonitorProbe" mp
               WHERE mp."probeId" = $1::uuid
                 AND mp."deletedAt" IS NULL
                 AND mp."monitorId" IS NOT NULL
                 AND ($2::uuid IS NULL OR mp."monitorId" > $2::uuid)
               GROUP BY mp."monitorId"
               ORDER BY mp."monitorId" ASC
               LIMIT $3"#,
        )
        .bind(probe_id)
        .bind(cursor)
        .bind(REFRESH_PROBE_STATUS_BATCH_SIZE)
        .fetch_all(pool)
        .await?;

        let Some(&last_id) = batch_monitor_ids.last() else {
            break;
        };
        cursor = Some(last_id);

        let updated: Vec<Uuid> = sqlx::query_scalar(
            r#"WITH target AS (
                 SELECT m."_id" AS "monitorId",
                        COALESCE(m."isNoProbeEnabledOnThisMonitor", false) AS "oldNoProbe",
                        COALESCE(m."isAllProbesDisconnectedFromThisMonitor", false) AS "oldAllDisconnected",
                        EXISTS (
                          SELECT 1
                          FROM "MonitorProbe" mp
                          WHERE mp."monitorId" = m."_id"
                            AND mp."deletedAt" IS NULL
                            AND mp."isEnabled" = true
                        ) AS "hasEnabled",
                        EXISTS (
                          SELECT 1
                          FROM "MonitorProbe" mp
                          INNER JOIN "Probe" p
                            ON p."_id" = mp."probeId"
                           AND p."deletedAt" IS NULL
                          WHERE mp."monitorId" = m."_id"
                            AND mp."deletedAt" IS NULL
                            AND mp."isEnabled" = true
                            AND p."isGlobalProbe" = true
                        ) AS "hasGlobalEnabled",
                        EXISTS (
                          SELECT 1
                          FROM "MonitorProbe" mp
                          LEFT JOIN "Probe" p
                            ON p."_id" = mp."probeId"
                           AND p."deletedAt" IS NULL
                          WHERE mp."monitorId" = m."_id"
                            AND mp."deletedAt" IS NULL
                            AND mp."isEnabled" = true
                            AND COALESCE(p."connectionStatus", '') <> $4
                        ) AS "hasNonDisconnectedEnabled"
                 FROM "Monitor" m
                 WHERE m."_id" = ANY($1::uuid[])
                   AND m."deletedAt" IS NULL
                   AND m."monitorType" = ANY($2::text[])
               ),
               calc AS (
                 SELECT "monitorId",
                        "oldNoProbe",
                        NOT "hasEnabled" AS "newNoProbe",
                        "oldAllDisconnected",
                        CASE
                          WHEN NOT "hasEnabled" THEN false
                          WHEN $3::boolean AND "hasGlobalEnabled" THEN "oldAllDisconnected"
                          ELSE NOT "hasNonDisconnectedEnabled"
                        END AS "newAllDisconnected"
                 FROM target
               )
               UPDATE "Monitor" AS m
               SET "isNoProbeEnabledOnThisMonitor" = calc."newNoProbe",
                   "isAllProbesDisconnectedFromThisMonitor" = calc."newAllDisconnected",
                   "updatedAt" = CURRENT_TIMESTAMP
               FROM calc
               WHERE m."_id" = calc."monitorId"
                 AND (
                   calc."oldNoProbe" IS DISTINCT FROM calc."newNoProbe"
                   OR calc."oldAllDisconnected" IS DISTINCT FROM calc."newAllDisconnected"
                 )
               RETURNING m."_id""#,
        )
        .bind(&batch_monitor_ids)
        .bind(&probable_types)
        .bind(billing_enabled)
        .bind(PROBE_CONNECTION_STATUS_DISCONNECTED)
        .fetch_all(pool)
        .await?;

        updated_total = updated_total.saturating_add(updated.len());
    }

    Ok(updated_total)
}

/// Re-evaluates automatic network-device ties for every unique monitor in `monitor_ids`
/// (`MonitorTieOnProbeChange.followProbesOf`).
async fn follow_probes_of_monitors(state: &CoreDomainState, pool: &PgPool, monitor_ids: &[String]) {
    let dashboard_url = dashboard_url_of(state);
    let mut seen = HashSet::new();
    for raw_id in monitor_ids {
        let Ok(monitor_id) = Uuid::parse_str(raw_id.trim()) else {
            continue;
        };
        if !seen.insert(monitor_id) {
            continue;
        }
        if let Err(err) = follow_probes_of_one_monitor_with_deps(
            Some(Arc::clone(&state.monitor_locks)),
            &dashboard_url,
            pool,
            monitor_id,
        )
        .await
        {
            tracing::error!(
                monitor_id = %monitor_id,
                error = %err,
                "Network device tie: failed to re-evaluate tie after probes changed"
            );
        }
    }
}

/// Pool-backed entry point for `MonitorProbe` hooks (`MonitorTieOnProbeChange.followProbesOf`,
/// `A5-T2-10`), using the process's `DashboardUrl` and CAS-guarded updates.
pub(crate) async fn follow_probes_of_monitors_for_hooks(pool: &PgPool, monitor_ids: &[Uuid]) {
    if monitor_ids.is_empty() {
        return;
    }
    let env = ou_config::EnvSource::from_process_env().unwrap_or_default();
    let dashboard_url = DashboardUrl::from_env(&env);
    let mut seen = HashSet::new();
    for &monitor_id in monitor_ids {
        if !seen.insert(monitor_id) {
            continue;
        }
        if let Err(err) =
            follow_probes_of_one_monitor_with_deps(None, &dashboard_url, pool, monitor_id).await
        {
            tracing::error!(
                monitor_id = %monitor_id,
                error = %err,
                "Network device tie: failed to re-evaluate tie after MonitorProbe change"
            );
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CandidateDevice {
    id: Uuid,
    site_id: Option<Uuid>,
    probe_id: Option<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SeenFromProbes {
    Device(Uuid),
    Ambiguous,
    None,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TieChange {
    Tie {
        device_id: Uuid,
    },
    Retie {
        from_device_id: Uuid,
        device_id: Uuid,
    },
    Untie {
        from_device_id: Uuid,
    },
}

#[derive(Debug, Clone, Default)]
struct MultiProbeReach {
    sites: HashSet<Option<Uuid>>,
    is_known: bool,
}

/// Whether OneUptime may set, move, or clear a monitor's network-device tie
/// (`NetworkDeviceTieSource.mayOneUptimeChangeTie`).
fn may_oneuptime_change_tie(
    linked_device_id: Option<Uuid>,
    tie_source: Option<&str>,
    auto_provisioned_device_id: Option<Uuid>,
) -> bool {
    if auto_provisioned_device_id.is_some() {
        return false;
    }
    match tie_source.map(str::trim) {
        Some(src) if src.eq_ignore_ascii_case("Automatic") => true,
        Some(src) if src.eq_ignore_ascii_case("Person") => false,
        Some(_) => false,
        None => linked_device_id.is_none(),
    }
}

/// Decides what tie change (if any) follows a probe change (`decideTieAfterProbeChange`).
fn decide_tie_after_probe_change(
    linked_device_id: Option<Uuid>,
    tie_source: Option<&str>,
    auto_provisioned_device_id: Option<Uuid>,
    seen_device_id: Option<Uuid>,
) -> Option<TieChange> {
    if !may_oneuptime_change_tie(linked_device_id, tie_source, auto_provisioned_device_id) {
        return None;
    }
    if linked_device_id == seen_device_id {
        return None;
    }
    match (linked_device_id, seen_device_id) {
        (None, Some(device_id)) => Some(TieChange::Tie { device_id }),
        (Some(from_device_id), None) => Some(TieChange::Untie { from_device_id }),
        (Some(from_device_id), Some(device_id)) => Some(TieChange::Retie {
            from_device_id,
            device_id,
        }),
        (None, None) => None,
    }
}

/// Strips IPv6 brackets or `:port` from a host string (`DeviceWebUiUtil.getHost`).
fn bare_host(address: &str) -> String {
    let trimmed = address.trim();
    if let Some(rest) = trimmed.strip_prefix('[') {
        return match rest.find(']') {
            Some(closing) if closing > 0 => rest[..closing].to_string(),
            _ => String::new(),
        };
    }
    if trimmed.find(':') != trimmed.rfind(':') {
        // Two or more colons: bare IPv6 literal.
        return trimmed.to_string();
    }
    match trimmed.find(':') {
        Some(colon) => trimmed[..colon].to_string(),
        None => trimmed.to_string(),
    }
}

/// Reads the host from a step's `monitorDestination` JSON value for URL or address monitor types
/// (`MonitorCheckedHost.readStepHost`).
fn read_step_host(destination: &Value, is_url_type: bool) -> Option<String> {
    if is_url_type {
        // Handles plain string URLs, `{ "_type": "URL", "value": "https://..." }`, and
        // structured `{ "_type": "URL", "value": { "hostname": { "value": "..." } | "..." } }`.
        let raw_url = match destination {
            Value::String(s) => Some(s.as_str()),
            Value::Object(map) => match map.get("value") {
                Some(Value::String(s)) => Some(s.as_str()),
                Some(Value::Object(inner)) => {
                    let host_val = inner.get("hostname").or_else(|| inner.get("host"));
                    let extracted = match host_val {
                        Some(Value::String(h)) => Some(h.as_str()),
                        Some(Value::Object(hmap)) => hmap.get("value").and_then(Value::as_str),
                        _ => None,
                    };
                    if let Some(h) = extracted {
                        let trimmed = h.trim();
                        if trimmed.is_empty() || trimmed.contains("{{") {
                            return None;
                        }
                        let bare = bare_host(trimmed);
                        return (!bare.is_empty()).then_some(bare);
                    }
                    None
                }
                _ => None,
            },
            _ => None,
        }?;
        let trimmed = raw_url.trim();
        if trimmed.is_empty() || trimmed.contains("{{") {
            return None;
        }
        let parsed = url::Url::parse(trimmed).ok()?;
        let host = parsed.host_str()?;
        let bare = bare_host(host);
        return (!bare.is_empty()).then_some(bare);
    }

    let raw = match destination {
        Value::String(s) => Some(s.as_str()),
        Value::Object(map) => map.get("value").and_then(Value::as_str),
        _ => None,
    }?;
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains("{{") {
        return None;
    }
    let bare = bare_host(trimmed);
    (!bare.is_empty()).then_some(bare)
}

/// Extracts the single host checked by every step of `monitor_steps`, or `None` when the monitor
/// type does not check a host, checks none, uses a variable, or checks more than one host
/// (`MonitorCheckedHost.getMonitorCheckedHost`).
fn monitor_checked_host(monitor_type: &str, monitor_steps: Option<&Value>) -> Option<String> {
    let is_addr = DEVICE_ADDRESS_MONITOR_TYPES.contains(&monitor_type);
    let is_url = DEVICE_URL_MONITOR_TYPES.contains(&monitor_type);
    if !is_addr && !is_url {
        return None;
    }
    let steps_val = monitor_steps?;
    let steps_arr = steps_val
        .get("value")
        .and_then(|v| v.get("monitorStepsInstanceArray"))
        .or_else(|| steps_val.get("monitorStepsInstanceArray"))
        .and_then(Value::as_array)?;
    if steps_arr.is_empty() {
        return None;
    }
    let mut single_host: Option<String> = None;
    for step in steps_arr {
        let step_obj = step.get("value").unwrap_or(step);
        let dest = step_obj.get("monitorDestination")?;
        let host = read_step_host(dest, is_url)?;
        if let Some(ref existing) = single_host {
            if !existing.eq_ignore_ascii_case(&host) {
                return None;
            }
        } else {
            single_host = Some(host);
        }
    }
    single_host
}

/// `DeviceAddressScope.pickDeviceSeenFrom` with `WhenReachUnknown::OnlyDeviceInNoSite`.
fn pick_device_seen_from_probes(
    candidates: &[CandidateDevice],
    probe_ids: &HashSet<Uuid>,
    reach: &MultiProbeReach,
) -> SeenFromProbes {
    if candidates.is_empty() {
        return SeenFromProbes::None;
    }

    // 1. A device polled directly by one of the monitor's probes.
    let polled: Vec<Uuid> = candidates
        .iter()
        .filter(|d| d.probe_id.is_some_and(|pid| probe_ids.contains(&pid)))
        .map(|d| d.id)
        .collect();
    match polled.as_slice() {
        [only] => return SeenFromProbes::Device(*only),
        [_, _, ..] => return SeenFromProbes::Ambiguous,
        [] => {}
    }

    // 2. When reach is known: unique device in a site the probes reach; else none.
    if reach.is_known {
        let in_reach: Vec<Uuid> = candidates
            .iter()
            .filter(|d| reach.sites.contains(&d.site_id))
            .map(|d| d.id)
            .collect();
        return match in_reach.as_slice() {
            [only] => SeenFromProbes::Device(*only),
            [_, _, ..] => SeenFromProbes::Ambiguous,
            [] => SeenFromProbes::None,
        };
    }

    // 3. When reach is unknown (`WhenReachUnknown.OnlyDeviceInNoSite`): only tie when a single
    //    unplaced (`siteId IS NULL`) device exists at the address.
    if candidates.len() > 1 {
        return SeenFromProbes::Ambiguous;
    }
    let only = &candidates[0];
    if only.site_id.is_some() {
        return SeenFromProbes::None;
    }
    SeenFromProbes::Device(only.id)
}

/// Multi-probe reach query matching `NetworkDeviceService.readProbeReach` + `toProbeReach`.
async fn probe_reach_multi(
    pool: &PgPool,
    project_id: Uuid,
    probe_ids: &[Uuid],
    sites: &[Uuid],
) -> Result<MultiProbeReach, sqlx::Error> {
    if probe_ids.is_empty() {
        return Ok(MultiProbeReach::default());
    }
    let facts = sqlx::query(
        r#"SELECT
             EXISTS (SELECT 1 FROM "NetworkDevice" WHERE "projectId" = $1 AND "probeId" = ANY($2::uuid[])
                       AND "siteId" IS NOT NULL AND "deletedAt" IS NULL) AS "inSites",
             EXISTS (SELECT 1 FROM "NetworkDevice" WHERE "projectId" = $1 AND "probeId" = ANY($2::uuid[])
                       AND "siteId" IS NULL AND "deletedAt" IS NULL) AS "inNoSite",
             EXISTS (SELECT 1 FROM "NetworkSite" WHERE "projectId" = $1 AND "probeId" = ANY($2::uuid[])
                       AND "deletedAt" IS NULL) AS "isDefault""#,
    )
    .bind(project_id)
    .bind(probe_ids)
    .fetch_one(pool)
    .await?;

    let reached: Vec<Uuid> = if sites.is_empty() {
        Vec::new()
    } else {
        sqlx::query_scalar(
            r#"WITH RECURSIVE up AS (
                 SELECT s."_id" AS "site", s."probeId", s."parentSiteId", 0 AS "depth"
                 FROM "NetworkSite" s
                 WHERE s."_id" = ANY($3::uuid[]) AND s."projectId" = $1 AND s."deletedAt" IS NULL
                 UNION ALL
                 SELECT up."site", p."probeId", p."parentSiteId", up."depth" + 1
                 FROM up JOIN "NetworkSite" p ON p."_id" = up."parentSiteId" AND p."deletedAt" IS NULL
                 WHERE up."probeId" IS NULL AND up."depth" < 64
               )
               SELECT "site" FROM up WHERE "probeId" = ANY($2::uuid[])
               UNION
               SELECT "siteId" FROM "NetworkDevice"
               WHERE "projectId" = $1 AND "probeId" = ANY($2::uuid[]) AND "siteId" = ANY($3::uuid[])
                 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(probe_ids)
        .bind(sites)
        .fetch_all(pool)
        .await?
    };

    let in_no_site: bool = facts.try_get("inNoSite")?;
    let in_a_site = facts.try_get::<bool, _>("inSites")?
        || facts.try_get::<bool, _>("isDefault")?
        || !reached.is_empty();
    let mut reached_sites: HashSet<Option<Uuid>> = reached.into_iter().map(Some).collect();
    if in_no_site && !in_a_site {
        reached_sites.insert(None);
    }
    Ok(MultiProbeReach {
        sites: reached_sites,
        is_known: in_a_site || in_no_site,
    })
}

async fn follow_probes_of_one_monitor_with_deps(
    monitor_locks: Option<Arc<dyn ou_cache::DistributedLock>>,
    dashboard_url: &DashboardUrl,
    pool: &PgPool,
    monitor_id: Uuid,
) -> Result<(), sqlx::Error> {
    let lock_key = format!("NetworkDeviceTie:Monitor:{monitor_id}");
    let _lock = match monitor_locks {
        Some(locks) => RenewableLockGuard::acquire_with_retry(
            locks,
            &lock_key,
            MONITOR_TIE_LOCK_TTL,
            MONITOR_TIE_LOCK_WAIT,
            RenewableLockOptions::default(),
        )
        .await
        .ok()
        .flatten(),
        None => None,
    };

    let row = sqlx::query(
        r#"SELECT "_id", "projectId", "monitorType", "monitorSteps",
                  "networkDeviceId", "networkDeviceTieSource", "autoProvisionedNetworkDeviceId"
           FROM "Monitor"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(monitor_id)
    .fetch_optional(pool)
    .await?;

    let Some(row) = row else {
        return Ok(());
    };
    let project_id: Uuid = row.try_get("projectId")?;
    let monitor_type: String = row
        .try_get::<Option<String>, _>("monitorType")?
        .unwrap_or_default();
    let monitor_steps: Option<Value> = row.try_get("monitorSteps")?;
    let linked_device_id: Option<Uuid> = row.try_get("networkDeviceId")?;
    let tie_source: Option<String> = row.try_get("networkDeviceTieSource")?;
    let auto_prov_id: Option<Uuid> = row.try_get("autoProvisionedNetworkDeviceId")?;

    if !may_oneuptime_change_tie(linked_device_id, tie_source.as_deref(), auto_prov_id) {
        return Ok(());
    }

    let host = monitor_checked_host(&monitor_type, monitor_steps.as_ref());
    let seen = match host.as_deref() {
        Some(h) => see_device_at(pool, project_id, monitor_id, h).await?,
        None => SeenFromProbes::None,
    };
    let seen_device_id = match seen {
        SeenFromProbes::Device(id) => Some(id),
        SeenFromProbes::Ambiguous | SeenFromProbes::None => None,
    };

    let Some(change) = decide_tie_after_probe_change(
        linked_device_id,
        tie_source.as_deref(),
        auto_prov_id,
        seen_device_id,
    ) else {
        return Ok(());
    };

    let new_device_id: Option<Uuid> = match change {
        TieChange::Tie { device_id } | TieChange::Retie { device_id, .. } => Some(device_id),
        TieChange::Untie { .. } => None,
    };

    // Compare-and-set on the exact tie fields read above so a concurrent edit by a person stays.
    let res = sqlx::query(
        r#"UPDATE "Monitor"
           SET "networkDeviceId" = $4,
               "networkDeviceTieSource" = 'Automatic',
               "updatedAt" = NOW(),
               "version" = "version" + 1
           WHERE "_id" = $1
             AND "projectId" = $2
             AND "deletedAt" IS NULL
             AND "networkDeviceId" IS NOT DISTINCT FROM $3
             AND "networkDeviceTieSource" IS NOT DISTINCT FROM $5
             AND "autoProvisionedNetworkDeviceId" IS NULL"#,
    )
    .bind(monitor_id)
    .bind(project_id)
    .bind(linked_device_id)
    .bind(new_device_id)
    .bind(tie_source.as_deref())
    .execute(pool)
    .await?;

    if res.rows_affected() == 0 {
        return Ok(());
    }

    tracing::info!(
        project_id = %project_id,
        monitor_id = %monitor_id,
        host = host.as_deref().unwrap_or(""),
        "Network device tie updated after probes changed: {change:?}"
    );

    record_tie_change_on_feed(
        dashboard_url,
        pool,
        project_id,
        monitor_id,
        &change,
        host.as_deref().unwrap_or(""),
        &seen,
    )
    .await;

    Ok(())
}

async fn see_device_at(
    pool: &PgPool,
    project_id: Uuid,
    monitor_id: Uuid,
    host: &str,
) -> Result<SeenFromProbes, sqlx::Error> {
    let bare_lower = bare_host(host).to_ascii_lowercase();
    if bare_lower.is_empty() {
        return Ok(SeenFromProbes::None);
    }

    let rows = sqlx::query(
        r#"SELECT "_id", "siteId", "probeId"
           FROM "NetworkDevice"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND (
               LOWER(BTRIM("hostname")) = $2
               OR LOWER(BTRIM(BTRIM("hostname"), '[]')) = $2
             )
           ORDER BY "createdAt" ASC, "_id" ASC"#,
    )
    .bind(project_id)
    .bind(&bare_lower)
    .fetch_all(pool)
    .await?;

    if rows.is_empty() {
        return Ok(SeenFromProbes::None);
    }

    let mut candidates = Vec::with_capacity(rows.len());
    for row in rows {
        candidates.push(CandidateDevice {
            id: row.try_get("_id")?,
            site_id: row.try_get("siteId")?,
            probe_id: row.try_get("probeId")?,
        });
    }

    let probe_ids_vec: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT DISTINCT "probeId"
           FROM "MonitorProbe"
           WHERE "projectId" = $1
             AND "monitorId" = $2
             AND "isEnabled" = true
             AND "deletedAt" IS NULL
             AND "probeId" IS NOT NULL"#,
    )
    .bind(project_id)
    .bind(monitor_id)
    .fetch_all(pool)
    .await?;

    let probe_id_set: HashSet<Uuid> = probe_ids_vec.iter().copied().collect();
    let decided_by_polled = candidates
        .iter()
        .any(|d| d.probe_id.is_some_and(|pid| probe_id_set.contains(&pid)));
    let reach = if decided_by_polled {
        MultiProbeReach::default()
    } else {
        let candidate_sites: Vec<Uuid> = candidates
            .iter()
            .filter_map(|d| d.site_id)
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        probe_reach_multi(pool, project_id, &probe_ids_vec, &candidate_sites).await?
    };

    Ok(pick_device_seen_from_probes(
        &candidates,
        &probe_id_set,
        &reach,
    ))
}

/// Writes the tie-change line on `MonitorFeed` (best effort, matching Node
/// `MonitorTieOnProbeChange.recordOnFeed`).
async fn record_tie_change_on_feed(
    dashboard_url: &DashboardUrl,
    pool: &PgPool,
    project_id: Uuid,
    monitor_id: Uuid,
    change: &TieChange,
    host: &str,
    seen: &SeenFromProbes,
) {
    let device_ids: Vec<Uuid> = match *change {
        TieChange::Tie { device_id } => vec![device_id],
        TieChange::Untie { from_device_id } => vec![from_device_id],
        TieChange::Retie {
            from_device_id,
            device_id,
        } => vec![from_device_id, device_id],
    };

    let names: HashMap<Uuid, String> = match sqlx::query(
        r#"SELECT "_id", "name" FROM "NetworkDevice"
           WHERE "projectId" = $1 AND "_id" = ANY($2::uuid[]) AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(&device_ids)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows
            .into_iter()
            .filter_map(|r| {
                let id: Uuid = r.try_get("_id").ok()?;
                let name: Option<String> = r.try_get("name").ok().flatten();
                name.filter(|n| !n.trim().is_empty()).map(|n| (id, n))
            })
            .collect(),
        Err(err) => {
            tracing::warn!(
                monitor_id = %monitor_id,
                error = %err,
                "Network device tie: could not read device names for MonitorFeed"
            );
            HashMap::new()
        }
    };

    let device_link = |device_id: Uuid| -> MarkdownText {
        let name = names
            .get(&device_id)
            .map(String::as_str)
            .unwrap_or("a network device");
        let link = dashboard_url.add_route(&format!("/{project_id}/network-devices/{device_id}"));
        FeedMarkdown::template(
            &["**[", "](", ")**"],
            &[MarkdownArg::Text(name), MarkdownArg::Text(&link)],
        )
    };

    let markdown = match *change {
        TieChange::Tie { device_id } => {
            let link = device_link(device_id);
            FeedMarkdown::template(
                &[
                    "🔗 Tied this monitor to network device ",
                    ": its probes changed, and that is the device they see at ",
                    ".",
                ],
                &[MarkdownArg::Markdown(&link), MarkdownArg::Text(host)],
            )
        }
        TieChange::Retie {
            from_device_id,
            device_id,
        } => {
            let from = device_link(from_device_id);
            let to = device_link(device_id);
            FeedMarkdown::template(
                &[
                    "🔗 Moved this monitor from network device ",
                    " to ",
                    ": its probes changed, and that is the device they see at ",
                    " now.",
                ],
                &[
                    MarkdownArg::Markdown(&from),
                    MarkdownArg::Markdown(&to),
                    MarkdownArg::Text(host),
                ],
            )
        }
        TieChange::Untie { from_device_id } => {
            let from = device_link(from_device_id);
            if host.is_empty() {
                FeedMarkdown::template(
                    &[
                        "🔗 Untied this monitor from network device ",
                        ": its probes changed, and it checks no single address.",
                    ],
                    &[MarkdownArg::Markdown(&from)],
                )
            } else if *seen == SeenFromProbes::Ambiguous {
                FeedMarkdown::template(
                    &[
                        "🔗 Untied this monitor from network device ",
                        ": its probes changed, and they see more than one device at ",
                        " and cannot tell them apart. Tie it to the right one from that device's page.",
                    ],
                    &[MarkdownArg::Markdown(&from), MarkdownArg::Text(host)],
                )
            } else {
                FeedMarkdown::template(
                    &[
                        "🔗 Untied this monitor from network device ",
                        ": its probes changed, and they no longer see that device at ",
                        ".",
                    ],
                    &[MarkdownArg::Markdown(&from), MarkdownArg::Text(host)],
                )
            }
        }
    };

    if let Err(err) = sqlx::query(
        r#"INSERT INTO "MonitorFeed" (
               "_id", "projectId", "monitorId", "feedInfoInMarkdown",
               "monitorFeedEventType", "displayColor", "postedAt",
               "version", "createdAt", "updatedAt"
           ) VALUES ($1, $2, $3, $4, 'MonitorUpdated', $5, NOW(), 1, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(monitor_id)
    .bind(markdown.as_str())
    .bind(GRAY_500)
    .execute(pool)
    .await
    {
        tracing::error!(
            monitor_id = %monitor_id,
            error = %err,
            "Network device tie: could not record MonitorFeed item"
        );
    }
}

/// Builds the server's `DashboardUrl` from `state.config`.
pub(super) fn dashboard_url_of(state: &CoreDomainState) -> DashboardUrl {
    DashboardUrl::new(
        matches!(state.config.http_protocol, ou_auth::HttpProtocol::Https),
        &state.config.host,
    )
}

/// Resolves the caller's Markdown attribution string (`FeedPersonName.getMarkdown`) for a
/// monitoring switch timeline event, supporting both PG (`state.records`) and in-memory stores.
pub(super) async fn switched_by_markdown(
    state: &CoreDomainState,
    user_id: Option<&str>,
    project_id: &str,
) -> MarkdownText {
    let Some(user_id) = user_id.map(str::trim).filter(|id| !id.is_empty()) else {
        return MarkdownText::default();
    };
    let dashboard_url = dashboard_url_of(state);

    if let Some(service) = state.records.as_deref() {
        match ou_model_hooks::feed::user_markdown(
            service,
            &dashboard_url,
            user_id,
            Some(project_id),
        )
        .await
        {
            Ok(md) => return md,
            Err(err) => {
                if !err.to_string().contains(NO_PROJECT_TO_LINK) {
                    tracing::warn!(
                        user_id = %user_id,
                        project_id = %project_id,
                        error = %err,
                        "MonitorGroup switch: failed to resolve actor markdown via PgService"
                    );
                }
            }
        }
    }

    let Ok(Some(user)) = state.store.get_user(user_id).await else {
        return MarkdownText::default();
    };
    let name = ou_model_hooks::feed::member_name(Some(&user.name), Some(&user.email));
    let name = if name.is_empty() {
        "User".to_string()
    } else {
        name
    };
    let link = ou_model_hooks::feed::user_link(&dashboard_url, project_id, user_id);
    FeedMarkdown::template(
        &["[", "](", ")"],
        &[MarkdownArg::Text(&name), MarkdownArg::Text(&link)],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn may_oneuptime_change_tie_matches_node_rules() {
        let dev = Some(Uuid::new_v4());
        // Untied with no source -> allowed
        assert!(may_oneuptime_change_tie(None, None, None));
        // Untied by Person -> NOT allowed
        assert!(!may_oneuptime_change_tie(None, Some("Person"), None));
        // Tied by Person -> NOT allowed
        assert!(!may_oneuptime_change_tie(dev, Some("Person"), None));
        // Legacy tie (no source, has device) -> NOT allowed
        assert!(!may_oneuptime_change_tie(dev, None, None));
        // Automatic tie -> allowed
        assert!(may_oneuptime_change_tie(dev, Some("Automatic"), None));
        assert!(may_oneuptime_change_tie(None, Some("Automatic"), None));
        // Auto-provisioned monitor -> never allowed
        assert!(!may_oneuptime_change_tie(dev, Some("Automatic"), dev));
    }

    #[test]
    fn monitor_checked_host_extracts_single_host_and_rejects_variables_or_multi_host() {
        let ping_steps = json!({
            "_type": "MonitorSteps",
            "value": {
                "monitorStepsInstanceArray": [
                    { "_type": "MonitorStep", "value": { "monitorDestination": "10.0.0.5:80" } }
                ]
            }
        });
        assert_eq!(
            monitor_checked_host("Ping", Some(&ping_steps)).as_deref(),
            Some("10.0.0.5")
        );

        let url_steps = json!({
            "monitorStepsInstanceArray": [
                { "monitorDestination": "https://[2001:db8::1]:8443/status" }
            ]
        });
        assert_eq!(
            monitor_checked_host("Website", Some(&url_steps)).as_deref(),
            Some("2001:db8::1")
        );

        let variable_steps = json!({
            "monitorStepsInstanceArray": [
                { "monitorDestination": "https://{{monitorSecrets.host}}/health" }
            ]
        });
        assert_eq!(monitor_checked_host("API", Some(&variable_steps)), None);

        let multi_host = json!({
            "monitorStepsInstanceArray": [
                { "monitorDestination": "10.0.0.5" },
                { "monitorDestination": "10.0.0.6" }
            ]
        });
        assert_eq!(monitor_checked_host("Ping", Some(&multi_host)), None);

        // Non-device monitor types return None
        assert_eq!(monitor_checked_host("Logs", Some(&ping_steps)), None);
    }

    #[test]
    fn pick_device_seen_from_probes_respects_polled_site_and_unknown_reach() {
        let p_a = Uuid::new_v4();
        let p_b = Uuid::new_v4();
        let s_a = Uuid::new_v4();
        let s_b = Uuid::new_v4();
        let d_a = CandidateDevice {
            id: Uuid::new_v4(),
            site_id: Some(s_a),
            probe_id: Some(p_a),
        };
        let d_b = CandidateDevice {
            id: Uuid::new_v4(),
            site_id: Some(s_b),
            probe_id: Some(p_b),
        };
        let d_unplaced = CandidateDevice {
            id: Uuid::new_v4(),
            site_id: None,
            probe_id: None,
        };

        // 1. Direct poll wins even across two sites at same IP
        assert_eq!(
            pick_device_seen_from_probes(
                &[d_a.clone(), d_b.clone()],
                &HashSet::from([p_b]),
                &MultiProbeReach::default(),
            ),
            SeenFromProbes::Device(d_b.id)
        );

        // 2. Unknown reach + placed device -> None (`OnlyDeviceInNoSite`)
        assert_eq!(
            pick_device_seen_from_probes(
                std::slice::from_ref(&d_a),
                &HashSet::new(),
                &MultiProbeReach::default(),
            ),
            SeenFromProbes::None
        );

        // 3. Unknown reach + sole unplaced device -> tied!
        assert_eq!(
            pick_device_seen_from_probes(
                std::slice::from_ref(&d_unplaced),
                &HashSet::new(),
                &MultiProbeReach::default(),
            ),
            SeenFromProbes::Device(d_unplaced.id)
        );

        // 4. Known site reach -> unique device in reached site
        let reach = MultiProbeReach {
            sites: HashSet::from([Some(s_a)]),
            is_known: true,
        };
        assert_eq!(
            pick_device_seen_from_probes(&[d_a.clone(), d_b], &HashSet::new(), &reach),
            SeenFromProbes::Device(d_a.id)
        );
    }
}
