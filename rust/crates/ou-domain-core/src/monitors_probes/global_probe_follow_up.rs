//! Follow-up work after global probe monitor moves (`GlobalProbeMonitorMove.followUp`) and
//! additions (`GlobalProbeAddToMonitors.followUp`), matching Node (`#12311`, `#9904`, `#12952`,
//! `#12954`, `#16383`):
//!
//! 1. Tell the target probe its monitors are due (`probe_pending_work::mark_pending_at`).
//! 2. Recompute `Monitor.isNoProbeEnabledOnThisMonitor` and
//!    `Monitor.isAllProbesDisconnectedFromThisMonitor` set-based across every monitor on the
//!    probe (`MonitorService.refreshProbeStatus` / `syncProbeMonitorsSetBased`), and have the
//!    owners of those that changed told.
//! 3. Re-evaluate automatic `Monitor.networkDeviceId` ties for every affected monitor
//!    (`MonitorTieOnProbeChange.followProbesOf`), preserving person-made and legacy ties and
//!    recording tie changes on `MonitorFeed`.
//!
//! Every step is best-effort and logs failures rather than failing the already-committed move or
//! add response.

use super::{
    find_table, json, pg_service_for_monitors, CoreDomainState, DateTime, HashMap, HashSet,
    InteractionProps, Map, PgPool, PgService, UpdateBy, Uuid, Value,
};
use crate::device_address_scope::{
    seen_from, AmbiguousAddress, DeviceAt, ProbeReach, SeenAt, WhySeen,
};
use crate::monitor_lifecycle::{DEVICE_ADDRESS_MONITOR_TYPES, DEVICE_URL_MONITOR_TYPES};
use chrono::Utc;
use ou_config::EnvSource;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::feed::{create_feed_item, FeedItem, GRAY_500, NO_PROJECT_TO_LINK};
use ou_model_hooks::monitor_owner_feeds::MONITOR_FEED;
use ou_model_hooks::probe_flags::{refresh_monitors_of_probe, tell_owners_of_given_monitors};
use ou_model_hooks::DashboardUrl;
use sqlx::Row as _;

/// What `Monitor.networkDeviceTieSource` holds for a tie that OneUptime made or took off.
pub(crate) const AUTOMATIC_TIE: &str = "Automatic";

/// How often one monitor's tie is worked out at most, while other changes of it come between.
const MOST_TIES_WORKED_OUT: usize = 5;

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
    //    across monitors attached to `probe_id` (`MonitorService.refreshProbeStatus`), and tell
    //    the owners of those that changed.
    if let Ok(probe) = Uuid::parse_str(probe_id.trim()) {
        match refresh_monitors_of_probe(pool, probe, state.config.billing_enabled).await {
            Ok(changed) => tell_owners_of_given_monitors(pool, probe, &changed).await,
            Err(err) => tracing::error!(
                probe_id = %probe_id,
                error = %err,
                "Global probe follow-up: refreshProbeStatus failed"
            ),
        }
    }

    // 3. Re-evaluate automatic network-device ties (`MonitorTieOnProbeChange.followProbesOf`).
    let monitors: Vec<Uuid> = affected_monitor_ids
        .iter()
        .filter_map(|id| Uuid::parse_str(id.trim()).ok())
        .collect();
    follow_probes_of(&pg_service_for_monitors(state, pool), &monitors).await;
}

/// What became of a monitor's tie when it was worked out again.
enum WorkedOut {
    /// Nothing: it is right as it is, or it is somebody's own choice.
    Stays,
    /// Somebody else changed it before it was written, and theirs stays.
    ChangedMeanwhile,
    Changed(ChangedTie),
}

/// A tie that OneUptime changed, and what it was changed for.
struct ChangedTie {
    project: Uuid,
    monitor: Uuid,
    change: TieChange,
    /// The one address the monitor checks; empty when it checks no single one.
    host: String,
    seen: SeenFromProbes,
}

/// Works out again which network device each of `monitors` checks, each once, now that it has
/// other probes (`MonitorTieOnProbeChange.followProbesOf`), and has its feed say what changed.
/// Its probes are saved by now, so what goes wrong is logged and fails nothing.
pub(crate) async fn follow_probes_of(service: &PgService, monitors: &[Uuid]) {
    let Some(pool) = service.primary_pool() else {
        return;
    };
    let mut followed = HashSet::new();
    for &monitor in monitors {
        if !followed.insert(monitor) {
            continue;
        }
        // Two probes added at once are two changes, each followed by itself. Whoever changes a
        // tie looks at the probes once more after it, so the last change is made with all of
        // them seen, whatever the order, and neither waits for the other.
        for _ in 0..MOST_TIES_WORKED_OUT {
            match work_out_tie(service, pool, monitor).await {
                Ok(WorkedOut::Stays) => break,
                Ok(WorkedOut::ChangedMeanwhile) => {}
                Ok(WorkedOut::Changed(tie)) => record_tie_change_on_feed(service, pool, &tie).await,
                Err(error) => {
                    log_tie_not_worked_out(monitor, &*error);
                    break;
                }
            }
        }
    }
}

/// Ties a new monitor to the device that the probes it was created with see at the address it
/// checks, and says which. Its feed says nothing of it: no probe of it changed.
pub(crate) async fn tie_new_monitor(service: &PgService, monitor: Uuid) -> Option<Uuid> {
    match work_out_tie(service, service.primary_pool()?, monitor).await {
        Ok(WorkedOut::Changed(tie)) => tie.change.device(),
        Ok(WorkedOut::Stays | WorkedOut::ChangedMeanwhile) => None,
        Err(error) => {
            log_tie_not_worked_out(monitor, &*error);
            None
        }
    }
}

/// A monitor whose steps are about to be written, as it is stored.
pub(crate) struct MonitorBeforeWrite<'a> {
    pub(crate) id: Uuid,
    pub(crate) project: Uuid,
    /// The kind it is once it is written.
    pub(crate) monitor_type: &'a str,
    pub(crate) steps: Option<&'a Value>,
    /// The device it is tied to.
    pub(crate) device: Uuid,
}

/// Which device a monitor is of once `written` are its steps (`followAddressChange`): the one
/// that its probes see at the address they check, or none. `None` when its tie stays as it is:
/// it checks the address it did, or somebody tied it to a device at another address.
pub(crate) async fn tie_after_address_change(
    pool: &PgPool,
    monitor: &MonitorBeforeWrite<'_>,
    written: Option<&Value>,
) -> Result<Option<Option<Uuid>>, sqlx::Error> {
    let same_host = |one: &str, other: &str| bare_host(one).eq_ignore_ascii_case(&bare_host(other));
    let Some(checked) = monitor_checked_host(monitor.monitor_type, monitor.steps) else {
        return Ok(None);
    };
    let checks = monitor_checked_host(monitor.monitor_type, written);
    if checks
        .as_deref()
        .is_some_and(|host| same_host(host, &checked))
    {
        return Ok(None);
    }
    let device_at: Option<Option<String>> = sqlx::query_scalar(
        r#"SELECT "hostname" FROM "NetworkDevice"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(monitor.device)
    .bind(monitor.project)
    .fetch_optional(pool)
    .await?;
    let followed_the_address = device_at
        .flatten()
        .is_some_and(|hostname| same_host(&hostname, &checked));
    if !followed_the_address {
        return Ok(None);
    }
    let Some(host) = checks else {
        return Ok(Some(None));
    };
    let seen = see_device_at(pool, monitor.project, monitor.id, &host).await?;
    Ok(Some(seen.device()))
}

fn log_tie_not_worked_out(monitor: Uuid, error: &(dyn std::error::Error + Send + Sync)) {
    tracing::error!(
        monitor_id = %monitor,
        "Network device tie: could not work out which device a monitor checks: {error}"
    );
}

/// What a monitor's probes see at the address it checks (`DeviceSeenFrom`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SeenFromProbes {
    /// This device.
    Device(Uuid),
    /// These devices, which they cannot tell apart.
    Ambiguous(Vec<Uuid>, AmbiguousAddress),
    /// Nothing says where they look, and this device, the only one at the address, is in a site:
    /// it may be the one, but no monitor is tied to a site's device on a guess.
    MaybeOneInASite(Uuid),
    /// None of the project's devices: another network's host.
    None,
}

impl SeenFromProbes {
    fn of(seen: SeenAt) -> Self {
        match seen {
            SeenAt::Device(device, WhySeen::OnlyOneAtTheAddress) if device.site_id.is_some() => {
                Self::MaybeOneInASite(device.id)
            }
            SeenAt::Device(device, _) => Self::Device(device.id),
            SeenAt::Ambiguous(devices, why) => {
                Self::Ambiguous(devices.iter().map(|device| device.id).collect(), why)
            }
            SeenAt::None => Self::None,
        }
    }

    /// The device, when they see one.
    fn device(&self) -> Option<Uuid> {
        match self {
            Self::Device(id) => Some(*id),
            Self::Ambiguous(..) | Self::MaybeOneInASite(_) | Self::None => None,
        }
    }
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

impl TieChange {
    /// The device the monitor is tied to from now on.
    fn device(&self) -> Option<Uuid> {
        match *self {
            Self::Tie { device_id } | Self::Retie { device_id, .. } => Some(device_id),
            Self::Untie { .. } => None,
        }
    }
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
        Some(src) if src.eq_ignore_ascii_case(AUTOMATIC_TIE) => true,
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
pub(crate) fn bare_host(address: &str) -> String {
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
pub(crate) fn monitor_checked_host(
    monitor_type: &str,
    monitor_steps: Option<&Value>,
) -> Option<String> {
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

/// Works out which device a monitor checks, and ties it to that one when it is another. Only a
/// tie that OneUptime may change is changed, and only while it is as it was read: a change
/// somebody makes meanwhile stays.
async fn work_out_tie(
    service: &PgService,
    pool: &PgPool,
    monitor_id: Uuid,
) -> Result<WorkedOut, Box<dyn std::error::Error + Send + Sync>> {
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
        return Ok(WorkedOut::Stays);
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
        return Ok(WorkedOut::Stays);
    }

    let host = monitor_checked_host(&monitor_type, monitor_steps.as_ref());
    let seen = match host.as_deref() {
        Some(h) => see_device_at(pool, project_id, monitor_id, h).await?,
        None => SeenFromProbes::None,
    };
    let Some(change) = decide_tie_after_probe_change(
        linked_device_id,
        tie_source.as_deref(),
        auto_prov_id,
        seen.device(),
    ) else {
        return Ok(WorkedOut::Stays);
    };

    // The monitor's own update, so that its open pages, its workflows and the audit log hear of
    // it as of any other.
    let table = find_table("Monitor").ok_or("there is no table of monitors")?;
    let or_none = |value: Option<Value>| value.unwrap_or_else(|| json!({ "_type": "IsNull" }));
    let as_it_was_read = [
        ("_id", json!(monitor_id)),
        ("projectId", json!(project_id)),
        (
            "networkDeviceId",
            or_none(linked_device_id.map(|id| json!(id))),
        ),
        (
            "networkDeviceTieSource",
            or_none(tie_source.map(Value::String)),
        ),
        ("autoProvisionedNetworkDeviceId", or_none(None)),
    ];
    let tie = [
        ("networkDeviceId", json!(change.device())),
        ("networkDeviceTieSource", json!(AUTOMATIC_TIE)),
    ];
    let mut update = UpdateBy::new(
        Map::from_iter(as_it_was_read.map(|(column, value)| (column.to_string(), value))),
        Map::from_iter(tie.map(|(column, value)| (column.to_string(), value))),
        InteractionProps::root(),
    );
    update.limit = 1;
    if service.update_by(table, update).await? == 0 {
        return Ok(WorkedOut::ChangedMeanwhile);
    }

    let host = host.unwrap_or_default();
    tracing::info!(
        project_id = %project_id,
        monitor_id = %monitor_id,
        host,
        "Network device tie: worked out again: {change:?}"
    );
    Ok(WorkedOut::Changed(ChangedTie {
        project: project_id,
        monitor: monitor_id,
        change,
        host,
        seen,
    }))
}

/// The project's devices at `host`, whatever the case of its name, and with the brackets of an
/// IPv6 address or without.
pub(crate) async fn devices_at(
    pool: &PgPool,
    project_id: Uuid,
    host: &str,
) -> Result<Vec<DeviceAt>, sqlx::Error> {
    let bare_lower = bare_host(host).to_ascii_lowercase();
    if bare_lower.is_empty() {
        return Ok(Vec::new());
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
    rows.iter()
        .map(|row| {
            Ok(DeviceAt {
                id: row.try_get("_id")?,
                site_id: row.try_get("siteId")?,
                probe_id: row.try_get("probeId")?,
            })
        })
        .collect()
}

/// The probes of each of `monitors`, each once and in the same order. One that is switched off is
/// its monitor's still.
pub(crate) async fn probes_of(
    pool: &PgPool,
    project_id: Uuid,
    monitors: &[Uuid],
) -> Result<HashMap<Uuid, Vec<Uuid>>, sqlx::Error> {
    let rows: Vec<(Uuid, Vec<Uuid>)> = sqlx::query_as(
        r#"SELECT "monitorId", array_agg(DISTINCT "probeId" ORDER BY "probeId")
           FROM "MonitorProbe"
           WHERE "projectId" = $1
             AND "monitorId" = ANY($2)
             AND "deletedAt" IS NULL
             AND "probeId" IS NOT NULL
           GROUP BY "monitorId""#,
    )
    .bind(project_id)
    .bind(monitors)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().collect())
}

async fn see_device_at(
    pool: &PgPool,
    project_id: Uuid,
    monitor_id: Uuid,
    host: &str,
) -> Result<SeenFromProbes, sqlx::Error> {
    let candidates = devices_at(pool, project_id, host).await?;
    if candidates.is_empty() {
        return Ok(SeenFromProbes::None);
    }
    let probes = probes_of(pool, project_id, &[monitor_id]).await?;
    let probes = probes.get(&monitor_id).map(Vec::as_slice);
    seen_from_probes(pool, project_id, &candidates, probes.unwrap_or_default()).await
}

/// Which of `candidates`, the devices at one address, `probes` see there.
pub(crate) async fn seen_from_probes(
    pool: &PgPool,
    project_id: Uuid,
    candidates: &[DeviceAt],
    probes: &[Uuid],
) -> Result<SeenFromProbes, sqlx::Error> {
    let reach = ProbeReach::read(pool, project_id, probes, &[candidates]).await?;
    Ok(SeenFromProbes::of(seen_from(candidates, probes, &reach)))
}

/// Writes the tie-change line on `MonitorFeed` (best effort, matching Node
/// `MonitorTieOnProbeChange.recordOnFeed`).
async fn record_tie_change_on_feed(service: &PgService, pool: &PgPool, tie: &ChangedTie) {
    let ChangedTie {
        project: project_id,
        monitor: monitor_id,
        change,
        host,
        seen,
    } = tie;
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

    let env = EnvSource::from_process_env().unwrap_or_default();
    let dashboard_url = DashboardUrl::from_env(&env);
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
            } else if matches!(seen, SeenFromProbes::Ambiguous(..)) {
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

    let item = FeedItem {
        record_id: monitor_id.to_string(),
        project_id: project_id.to_string(),
        event_type: "MonitorUpdated".to_string(),
        feed_info_in_markdown: markdown.to_string(),
        display_color: Some(GRAY_500.to_string()),
        ..FeedItem::default()
    };
    create_feed_item(service, MONITOR_FEED, item).await;
}

/// Builds the server's `DashboardUrl` from `state.config`.
pub(crate) fn dashboard_url_of(state: &CoreDomainState) -> DashboardUrl {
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
    fn a_monitor_is_tied_to_no_device_of_a_site_on_a_guess() {
        let [placed, unplaced] = [Some(Uuid::new_v4()), None].map(|site_id| DeviceAt {
            id: Uuid::new_v4(),
            site_id,
            probe_id: None,
        });
        for (seen, expected) in [
            (
                SeenAt::Device(placed, WhySeen::OnlyOneAtTheAddress),
                SeenFromProbes::MaybeOneInASite(placed.id),
            ),
            (
                SeenAt::Device(unplaced, WhySeen::OnlyOneAtTheAddress),
                SeenFromProbes::Device(unplaced.id),
            ),
            (
                SeenAt::Device(placed, WhySeen::OnlyOneInTheirSites),
                SeenFromProbes::Device(placed.id),
            ),
            (
                SeenAt::Ambiguous(vec![placed, unplaced], AmbiguousAddress::ReachUnknown),
                SeenFromProbes::Ambiguous(
                    vec![placed.id, unplaced.id],
                    AmbiguousAddress::ReachUnknown,
                ),
            ),
            (SeenAt::None, SeenFromProbes::None),
        ] {
            assert_eq!(SeenFromProbes::of(seen), expected);
        }
    }

    #[test]
    fn read_step_host_handles_structured_urls_templates_and_addresses() {
        assert_eq!(
            read_step_host(
                &json!({ "_type": "URL", "value": { "hostname": { "value": "api.acme.test" } } }),
                true
            )
            .as_deref(),
            Some("api.acme.test")
        );
        assert_eq!(
            read_step_host(&json!({ "value": { "host": "db.acme.test" } }), true).as_deref(),
            Some("db.acme.test")
        );
        assert_eq!(
            read_step_host(
                &json!({ "value": { "hostname": "{{secrets.host}}" } }),
                true
            ),
            None
        );
        assert_eq!(
            read_step_host(&json!({ "value": { "hostname": "   " } }), true),
            None
        );
        assert_eq!(
            read_step_host(&json!({ "_type": "IP", "value": "10.0.0.9" }), false).as_deref(),
            Some("10.0.0.9")
        );
        assert_eq!(read_step_host(&json!("{{ip}}"), false), None);
        assert_eq!(read_step_host(&json!(42), true), None);

        let err = std::io::Error::other("simulated db error");
        log_tie_not_worked_out(Uuid::new_v4(), &err);
    }

    #[tokio::test]
    async fn record_tie_change_on_feed_writes_untie_reasons_to_monitor_feed(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let pid = Uuid::new_v4();
        let mid = Uuid::new_v4();
        let status_id = Uuid::new_v4();
        let dev_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'TieFeed', $2, 1)"#,
        )
        .bind(pid)
        .bind(format!("tiefeed-{}", &pid.to_string()[..8]))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "MonitorStatus" (
                   "_id", "projectId", "name", "slug", "color", "priority",
                   "isOperationalState", "isOfflineState", "isArchived", "version"
               ) VALUES ($1, $2, 'Up', 'up-tf', '#00ff00', 1, true, false, false, 1)"#,
        )
        .bind(status_id)
        .bind(pid)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Monitor" (
                   "_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId",
                   "disableActiveMonitoring", "disableActiveMonitoringBecauseOfManualIncident",
                   "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent", "isArchived",
                   "isOwnerNotifiedOfResourceCreation", "keepMonitoringDuringIncidents",
                   "keepResponseContent", "version"
               ) VALUES ($1, $2, 'Edge', 'edge-tf', 'Ping', $3, false, false, false, false, false, false, false, 1)"#,
        )
        .bind(mid)
        .bind(pid)
        .bind(status_id)
        .execute(&pool)
        .await?;
        let svc = PgService::new(
            std::sync::Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            ou_db_pg::PgServiceConfig::default(),
        );
        record_tie_change_on_feed(
            &svc,
            &pool,
            &ChangedTie {
                project: pid,
                monitor: mid,
                change: TieChange::Untie {
                    from_device_id: dev_id,
                },
                host: String::new(),
                seen: SeenFromProbes::None,
            },
        )
        .await;
        record_tie_change_on_feed(
            &svc,
            &pool,
            &ChangedTie {
                project: pid,
                monitor: mid,
                change: TieChange::Untie {
                    from_device_id: dev_id,
                },
                host: "10.0.0.1".to_string(),
                seen: SeenFromProbes::Ambiguous(vec![dev_id], AmbiguousAddress::ReachUnknown),
            },
        )
        .await;
        record_tie_change_on_feed(
            &svc,
            &pool,
            &ChangedTie {
                project: pid,
                monitor: mid,
                change: TieChange::Untie {
                    from_device_id: dev_id,
                },
                host: "10.0.0.1".to_string(),
                seen: SeenFromProbes::None,
            },
        )
        .await;

        let feed_texts: Vec<String> = sqlx::query_scalar(
            r#"SELECT "feedInfoInMarkdown" FROM "MonitorFeed" WHERE "monitorId" = $1"#,
        )
        .bind(mid)
        .fetch_all(&pool)
        .await?;
        assert_eq!(feed_texts.len(), 3, "{feed_texts:?}");
        assert!(feed_texts.iter().any(|t| t.contains("no single address")));
        assert!(feed_texts
            .iter()
            .any(|t| t.contains("more than one device")));
        assert!(feed_texts
            .iter()
            .any(|t| t.contains("no longer see that device")));
        Ok(())
    }
}
