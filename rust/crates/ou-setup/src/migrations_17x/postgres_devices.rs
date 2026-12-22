//! Rust port of `LinkMonitorsToTheirNetworkDevices` (`#9545`, `#9677`, `#9904`),
//! matching `MonitorDeviceLinkBackfill.ts`, `DeviceAddressScope.ts`,
//! `MonitorCheckedHost.ts`, `DeviceUrlTarget.ts`, and `DeviceWebUiUtil.ts`.

use crate::error_text;
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

const DEVICE_PAGE_SIZE: i64 = 10_000;
const MONITOR_PAGE_SIZE: i64 = 500;
const MAX_SITE_DEPTH: usize = 64;
const NO_SITE_KEY: &str = "";

const DEVICE_ADDRESS_MONITOR_TYPES: &[&str] = &["Ping", "IP", "Port", "NTP"];
const DEVICE_URL_MONITOR_TYPES: &[&str] = &["Website", "API", "SSL Certificate"];
const DEVICE_TARGET_MONITOR_TYPES: &[&str] = &[
    "Ping",
    "IP",
    "Port",
    "NTP",
    "Website",
    "API",
    "SSL Certificate",
];

#[derive(Debug, Clone)]
pub(crate) struct BookDevice {
    pub id: Uuid,
    pub site_id: Option<Uuid>,
    pub probe_id: Option<Uuid>,
}

#[derive(Debug, Clone)]
pub(crate) struct SiteForReach {
    pub id: Uuid,
    pub probe_id: Option<Uuid>,
    pub parent_site_id: Option<Uuid>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct ProbeReachIndex {
    site_keys_polled_by_probe: HashMap<String, HashSet<String>>,
    site_keys_with_probe_as_own_default: HashMap<String, HashSet<String>>,
    default_probe_by_site_key: HashMap<String, String>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct DeviceAddressBook {
    by_address: HashMap<String, Vec<BookDevice>>,
    reach: ProbeReachIndex,
}

fn id_key(id: Option<Uuid>) -> String {
    id.map(|u| u.to_string().to_lowercase()).unwrap_or_default()
}

/// Pure port of `DeviceWebUiUtil.getHost`.
pub(crate) fn get_device_host(address: &str) -> String {
    let host = address.trim();
    if let Some(rest) = host.strip_prefix('[') {
        return match rest.find(']') {
            Some(closing) if closing > 0 => rest[..closing].to_string(),
            _ => String::new(),
        };
    }
    // Two colons or more: an IPv6 literal, not "host:port".
    if host.find(':') != host.rfind(':') {
        return host.to_string();
    }
    match host.find(':') {
        Some(colon) => host[..colon].to_string(),
        None => host.to_string(),
    }
}

/// Pure port of `DeviceUrlTarget.readHost`.
pub(crate) fn read_url_host(url: &str) -> String {
    let trimmed = url.trim();
    let Some(scheme_end) = trimmed.find("://") else {
        return String::new();
    };
    let scheme = &trimmed[..scheme_end];
    if scheme.is_empty()
        || !scheme.as_bytes()[0].is_ascii_alphabetic()
        || !scheme
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'.' | b'-'))
    {
        return String::new();
    }
    let after_scheme = &trimmed[scheme_end + 3..];
    let authority_end = after_scheme
        .find(['/', '?', '#'])
        .unwrap_or(after_scheme.len());
    let authority = &after_scheme[..authority_end];
    let host_and_port = match authority.rfind('@') {
        Some(at) => &authority[at + 1..],
        None => authority,
    };

    let host = if let Some(rest) = host_and_port.strip_prefix('[') {
        match rest.find(']') {
            Some(closing) => &host_and_port[..=closing + 1],
            None => host_and_port,
        }
    } else {
        match host_and_port.find(':') {
            Some(colon) => &host_and_port[..colon],
            None => host_and_port,
        }
    };

    if host.contains("{{") || host.contains("}}") {
        return String::new();
    }
    if host.starts_with('[') && host.ends_with(']') && host.len() >= 2 {
        return host[1..host.len() - 1].to_string();
    }
    host.to_string()
}

fn address_key(host: &str) -> String {
    get_device_host(host).to_lowercase()
}

fn read_url_from_destination(dest: &Value) -> Option<String> {
    match dest {
        Value::String(s) => Some(s.clone()),
        Value::Object(obj) => {
            if obj.get("_type").and_then(Value::as_str) != Some("URL") {
                return None;
            }
            let val = obj.get("value")?;
            if let Some(s) = val.as_str() {
                return Some(s.to_string());
            }
            let inner = val.as_object()?;
            let protocol = inner
                .get("protocol")
                .and_then(Value::as_str)
                .unwrap_or("https://");
            let hostname = inner
                .get("hostname")
                .and_then(|h| {
                    h.as_str().or_else(|| {
                        h.as_object().and_then(|ho| ho.get("value")).and_then(|hv| {
                            hv.as_str().or_else(|| {
                                hv.as_object()
                                    .and_then(|hvo| hvo.get("hostname"))
                                    .and_then(Value::as_str)
                            })
                        })
                    })
                })
                .unwrap_or("");
            if hostname.is_empty() {
                return None;
            }
            let route = inner
                .get("route")
                .and_then(|r| r.as_str().or_else(|| r.as_object()?.get("value")?.as_str()))
                .unwrap_or("");
            Some(format!("{protocol}{hostname}{route}"))
        }
        _ => None,
    }
}

fn read_address_from_destination(dest: &Value) -> Option<String> {
    match dest {
        Value::String(s) => Some(s.clone()),
        Value::Object(obj) => {
            let ty = obj.get("_type").and_then(Value::as_str)?;
            let val = obj.get("value")?;
            match ty {
                "IP" => val.as_str().map(str::to_string).or_else(|| {
                    val.as_object()?
                        .get("ip")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                }),
                "Hostname" => val.as_str().map(str::to_string).or_else(|| {
                    let inner = val.as_object()?;
                    let host = inner.get("hostname").and_then(Value::as_str)?;
                    Some(host.to_string())
                }),
                "URL" => read_url_from_destination(dest),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Pure port of `getMonitorCheckedHost` reading stored `MonitorSteps` JSONB.
pub(crate) fn get_monitor_checked_host(monitor_type: &str, monitor_steps: &Value) -> String {
    let is_addr = DEVICE_ADDRESS_MONITOR_TYPES.contains(&monitor_type);
    let is_url = DEVICE_URL_MONITOR_TYPES.contains(&monitor_type);
    if !is_addr && !is_url {
        return String::new();
    }

    let Some(steps) = monitor_steps
        .as_object()
        .and_then(|o| o.get("value"))
        .and_then(Value::as_object)
        .and_then(|v| v.get("monitorStepsInstanceArray"))
        .and_then(Value::as_array)
    else {
        return String::new();
    };

    let mut host = String::new();
    for step in steps {
        let Some(dest) = step
            .as_object()
            .and_then(|o| o.get("value"))
            .and_then(Value::as_object)
            .and_then(|v| v.get("monitorDestination"))
        else {
            return String::new();
        };

        let step_host = if is_url {
            read_url_from_destination(dest)
                .map(|u| read_url_host(&u))
                .unwrap_or_default()
        } else {
            let text = read_address_from_destination(dest).unwrap_or_default();
            let trimmed = text.trim();
            if trimmed.is_empty() || trimmed.contains("{{") {
                String::new()
            } else {
                get_device_host(trimmed)
            }
        };

        if step_host.is_empty() {
            return String::new();
        }
        if !host.is_empty() && address_key(&host) != address_key(&step_host) {
            return String::new();
        }
        if host.is_empty() {
            host = step_host;
        }
    }

    host
}

pub(crate) type DeviceRowTuple = (Uuid, Option<String>, Option<Uuid>, Option<Uuid>);

pub(crate) fn build_device_address_book(
    devices: &[DeviceRowTuple],
    sites: &[SiteForReach],
) -> DeviceAddressBook {
    let mut by_address: HashMap<String, Vec<BookDevice>> = HashMap::new();
    let mut site_keys_polled_by_probe: HashMap<String, HashSet<String>> = HashMap::new();

    for (id, hostname, site_id, probe_id) in devices {
        let book_device = BookDevice {
            id: *id,
            site_id: *site_id,
            probe_id: *probe_id,
        };
        let p_key = id_key(*probe_id);
        if !p_key.is_empty() {
            site_keys_polled_by_probe
                .entry(p_key)
                .or_default()
                .insert(id_key(*site_id));
        }

        let key = address_key(hostname.as_deref().unwrap_or(""));
        if key.is_empty() {
            continue;
        }
        let entry = by_address.entry(key).or_default();
        if !entry.iter().any(|d| d.id == *id) {
            entry.push(book_device);
        }
    }

    let mut site_by_key: HashMap<String, &SiteForReach> = HashMap::new();
    let mut site_keys_with_probe_as_own_default: HashMap<String, HashSet<String>> = HashMap::new();
    for site in sites {
        let s_key = id_key(Some(site.id));
        site_by_key.insert(s_key.clone(), site);
        let p_key = id_key(site.probe_id);
        if !p_key.is_empty() {
            site_keys_with_probe_as_own_default
                .entry(p_key)
                .or_default()
                .insert(s_key);
        }
    }

    let mut default_probe_by_site_key: HashMap<String, String> = HashMap::new();
    for site_key in site_by_key.keys() {
        let mut current = site_by_key.get(site_key).copied();
        let mut visited: HashSet<String> = HashSet::new();
        for _ in 0..MAX_SITE_DEPTH {
            let Some(site) = current else {
                break;
            };
            let cur_key = id_key(Some(site.id));
            if !visited.insert(cur_key) {
                break;
            }
            let p_key = id_key(site.probe_id);
            if !p_key.is_empty() {
                default_probe_by_site_key.insert(site_key.clone(), p_key);
                break;
            }
            let parent_key = id_key(site.parent_site_id);
            current = if parent_key.is_empty() {
                None
            } else {
                site_by_key.get(&parent_key).copied()
            };
        }
    }

    DeviceAddressBook {
        by_address,
        reach: ProbeReachIndex {
            site_keys_polled_by_probe,
            site_keys_with_probe_as_own_default,
            default_probe_by_site_key,
        },
    }
}

/// Pure port of `pickDeviceForMonitor` (`WhenReachUnknown.OnlyDeviceInNoSite`).
pub(crate) fn pick_device_for_monitor(
    book: &DeviceAddressBook,
    monitor_type: &str,
    monitor_steps: &Value,
    probe_ids: &[Uuid],
) -> Option<Uuid> {
    let host = get_monitor_checked_host(monitor_type, monitor_steps);
    if host.is_empty() {
        return None;
    }
    let candidates = book.by_address.get(&address_key(&host))?;
    if candidates.is_empty() {
        return None;
    }

    let probe_keys: HashSet<String> = probe_ids.iter().map(|id| id_key(Some(*id))).collect();

    // 1. A device the probes poll directly.
    let polled: Vec<&BookDevice> = candidates
        .iter()
        .filter(|d| {
            let p = id_key(d.probe_id);
            !p.is_empty() && probe_keys.contains(&p)
        })
        .collect();
    if polled.len() == 1 {
        return Some(polled[0].id);
    }
    if polled.len() > 1 {
        return None;
    }

    // Compute probe reach.
    let mut polled_site_keys: HashSet<String> = HashSet::new();
    let mut is_default_probe_of_a_site = false;
    for p_key in &probe_keys {
        if let Some(sites) = book.reach.site_keys_polled_by_probe.get(p_key) {
            polled_site_keys.extend(sites.iter().cloned());
        }
        if book
            .reach
            .site_keys_with_probe_as_own_default
            .get(p_key)
            .is_some_and(|s| !s.is_empty())
        {
            is_default_probe_of_a_site = true;
        }
    }

    let polls_device_in_a_site = polled_site_keys.iter().any(|k| k != NO_SITE_KEY);
    let polls_device_in_no_site = polled_site_keys.contains(NO_SITE_KEY);

    let mut reachable_sites: HashSet<String> = HashSet::new();
    let mut is_in_a_site = polls_device_in_a_site || is_default_probe_of_a_site;
    if !probe_keys.is_empty() {
        let candidate_site_keys: HashSet<String> =
            candidates.iter().map(|d| id_key(d.site_id)).collect();
        for site_key in candidate_site_keys {
            if site_key == NO_SITE_KEY {
                continue;
            }
            let has_polled = polled_site_keys.contains(&site_key);
            let has_default = book
                .reach
                .default_probe_by_site_key
                .get(&site_key)
                .is_some_and(|dp| probe_keys.contains(dp));
            if has_polled || has_default {
                reachable_sites.insert(site_key);
                is_in_a_site = true;
            }
        }
        if polls_device_in_no_site && !is_in_a_site {
            reachable_sites.insert(NO_SITE_KEY.to_string());
        }
    }

    let reach_is_known = !probe_keys.is_empty() && (is_in_a_site || polls_device_in_no_site);

    // 2. A device in a site the probes look into; 3. else none.
    if reach_is_known {
        let in_reach: Vec<&BookDevice> = candidates
            .iter()
            .filter(|d| reachable_sites.contains(&id_key(d.site_id)))
            .collect();
        return (in_reach.len() == 1).then(|| in_reach[0].id);
    }

    // Reach unknown: `WhenReachUnknown.OnlyDeviceInNoSite`.
    if candidates.len() != 1 {
        return None;
    }
    let only = &candidates[0];
    (id_key(only.site_id) == NO_SITE_KEY).then_some(only.id)
}

/// `LinkMonitorsToTheirNetworkDevices` (`#9545`).
pub(super) async fn link_monitors_to_their_network_devices(pool: &PgPool) -> Result<(), String> {
    // 1. Read every live network device by project.
    let mut devices_by_project: BTreeMap<Uuid, Vec<DeviceRowTuple>> = BTreeMap::new();
    let mut after_device: Option<Uuid> = None;
    loop {
        let rows = match after_device {
            Some(cursor) => sqlx::query(
                r#"SELECT "_id", "projectId", "hostname", "siteId", "probeId"
                   FROM "NetworkDevice"
                   WHERE "deletedAt" IS NULL AND "projectId" IS NOT NULL AND "_id" > $2
                   ORDER BY "_id" ASC LIMIT $1"#,
            )
            .bind(DEVICE_PAGE_SIZE)
            .bind(cursor)
            .fetch_all(pool)
            .await
            .map_err(error_text)?,
            None => sqlx::query(
                r#"SELECT "_id", "projectId", "hostname", "siteId", "probeId"
                   FROM "NetworkDevice"
                   WHERE "deletedAt" IS NULL AND "projectId" IS NOT NULL
                   ORDER BY "_id" ASC LIMIT $1"#,
            )
            .bind(DEVICE_PAGE_SIZE)
            .fetch_all(pool)
            .await
            .map_err(error_text)?,
        };
        let page_len = rows.len();
        let mut last_id = None;
        for row in rows {
            let id: Uuid = row.try_get("_id").map_err(error_text)?;
            let project_id: Uuid = row.try_get("projectId").map_err(error_text)?;
            let hostname: Option<String> = row.try_get("hostname").map_err(error_text)?;
            let site_id: Option<Uuid> = row.try_get("siteId").map_err(error_text)?;
            let probe_id: Option<Uuid> = row.try_get("probeId").map_err(error_text)?;
            last_id = Some(id);
            devices_by_project
                .entry(project_id)
                .or_default()
                .push((id, hostname, site_id, probe_id));
        }
        if (page_len as i64) < DEVICE_PAGE_SIZE || last_id.is_none() {
            break;
        }
        after_device = last_id;
    }

    if devices_by_project.is_empty() {
        tracing::info!(
            "LinkMonitorsToTheirNetworkDevices: no projects with network devices; nothing to tie."
        );
        return Ok(());
    }

    // 2. Read sites for projects that have devices.
    let project_ids: Vec<Uuid> = devices_by_project.keys().copied().collect();
    let mut sites_by_project: HashMap<Uuid, Vec<SiteForReach>> = HashMap::new();
    let mut after_site: Option<Uuid> = None;
    loop {
        let rows = match after_site {
            Some(cursor) => sqlx::query(
                r#"SELECT "_id", "projectId", "probeId", "parentSiteId"
                   FROM "NetworkSite"
                   WHERE "deletedAt" IS NULL AND "projectId" = ANY($2::uuid[]) AND "_id" > $3
                   ORDER BY "_id" ASC LIMIT $1"#,
            )
            .bind(DEVICE_PAGE_SIZE)
            .bind(&project_ids)
            .bind(cursor)
            .fetch_all(pool)
            .await
            .map_err(error_text)?,
            None => sqlx::query(
                r#"SELECT "_id", "projectId", "probeId", "parentSiteId"
                   FROM "NetworkSite"
                   WHERE "deletedAt" IS NULL AND "projectId" = ANY($2::uuid[])
                   ORDER BY "_id" ASC LIMIT $1"#,
            )
            .bind(DEVICE_PAGE_SIZE)
            .bind(&project_ids)
            .fetch_all(pool)
            .await
            .map_err(error_text)?,
        };
        let page_len = rows.len();
        let mut last_id = None;
        for row in rows {
            let id: Uuid = row.try_get("_id").map_err(error_text)?;
            let project_id: Uuid = row.try_get("projectId").map_err(error_text)?;
            let probe_id: Option<Uuid> = row.try_get("probeId").map_err(error_text)?;
            let parent_site_id: Option<Uuid> = row.try_get("parentSiteId").map_err(error_text)?;
            last_id = Some(id);
            sites_by_project
                .entry(project_id)
                .or_default()
                .push(SiteForReach {
                    id,
                    probe_id,
                    parent_site_id,
                });
        }
        if (page_len as i64) < DEVICE_PAGE_SIZE || last_id.is_none() {
            break;
        }
        after_site = last_id;
    }

    let mut total_read: usize = 0;
    let mut total_tied: u64 = 0;
    let projects_count = devices_by_project.len();

    for (project_id, devices) in &devices_by_project {
        let sites = sites_by_project
            .get(project_id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let book = build_device_address_book(devices, sites);

        match tie_monitors_of_project(pool, *project_id, &book).await {
            Ok((read, tied)) => {
                total_read += read;
                total_tied += tied;
            }
            Err(err) => {
                tracing::error!(
                    "LinkMonitorsToTheirNetworkDevices: could not tie monitors of project {project_id}: {err}"
                );
            }
        }
    }

    tracing::info!(
        "LinkMonitorsToTheirNetworkDevices: tied {total_tied} of {total_read} untied monitor(s) across {projects_count} project(s)."
    );
    Ok(())
}

async fn tie_monitors_of_project(
    pool: &PgPool,
    project_id: Uuid,
    book: &DeviceAddressBook,
) -> Result<(usize, u64), String> {
    let mut after_id: Option<Uuid> = None;
    let mut read: usize = 0;
    let mut tied: u64 = 0;

    loop {
        let rows = match after_id {
            Some(cursor) => sqlx::query(
                r#"SELECT "_id", "monitorType", "monitorSteps"
                   FROM "Monitor"
                   WHERE "projectId" = $2
                     AND "deletedAt" IS NULL
                     AND "monitorType" = ANY($3::text[])
                     AND "networkDeviceId" IS NULL
                     AND "autoProvisionedNetworkDeviceId" IS NULL
                     AND ("networkDeviceTieSource" IS NULL OR "networkDeviceTieSource" <> 'Person')
                     AND "_id" > $4
                   ORDER BY "_id" ASC LIMIT $1"#,
            )
            .bind(MONITOR_PAGE_SIZE)
            .bind(project_id)
            .bind(DEVICE_TARGET_MONITOR_TYPES)
            .bind(cursor)
            .fetch_all(pool)
            .await
            .map_err(error_text)?,
            None => sqlx::query(
                r#"SELECT "_id", "monitorType", "monitorSteps"
                   FROM "Monitor"
                   WHERE "projectId" = $2
                     AND "deletedAt" IS NULL
                     AND "monitorType" = ANY($3::text[])
                     AND "networkDeviceId" IS NULL
                     AND "autoProvisionedNetworkDeviceId" IS NULL
                     AND ("networkDeviceTieSource" IS NULL OR "networkDeviceTieSource" <> 'Person')
                   ORDER BY "_id" ASC LIMIT $1"#,
            )
            .bind(MONITOR_PAGE_SIZE)
            .bind(project_id)
            .bind(DEVICE_TARGET_MONITOR_TYPES)
            .fetch_all(pool)
            .await
            .map_err(error_text)?,
        };

        let page_len = rows.len();
        if page_len == 0 {
            break;
        }
        read += page_len;

        let mut monitors: Vec<(Uuid, String, Value)> = Vec::with_capacity(page_len);
        let mut monitor_ids: Vec<Uuid> = Vec::with_capacity(page_len);
        let mut last_id = None;
        for row in rows {
            let id: Uuid = row.try_get("_id").map_err(error_text)?;
            let monitor_type: String = row.try_get("monitorType").map_err(error_text)?;
            let monitor_steps: Value = row
                .try_get::<Option<Value>, _>("monitorSteps")
                .map_err(error_text)?
                .unwrap_or(Value::Null);
            last_id = Some(id);
            monitor_ids.push(id);
            monitors.push((id, monitor_type, monitor_steps));
        }

        let probe_rows = sqlx::query(
            r#"SELECT "monitorId", "probeId"
               FROM "MonitorProbe"
               WHERE "projectId" = $1
                 AND "monitorId" = ANY($2::uuid[])
                 AND "deletedAt" IS NULL
                 AND "probeId" IS NOT NULL"#,
        )
        .bind(project_id)
        .bind(&monitor_ids)
        .fetch_all(pool)
        .await
        .map_err(error_text)?;

        let mut probes_by_monitor: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
        for prow in probe_rows {
            let mid: Uuid = prow.try_get("monitorId").map_err(error_text)?;
            let pid: Uuid = prow.try_get("probeId").map_err(error_text)?;
            probes_by_monitor.entry(mid).or_default().push(pid);
        }

        let mut by_device: BTreeMap<Uuid, Vec<Uuid>> = BTreeMap::new();
        for (mid, mtype, msteps) in &monitors {
            let probes = probes_by_monitor.get(mid).map(Vec::as_slice).unwrap_or(&[]);
            if let Some(device_id) = pick_device_for_monitor(book, mtype, msteps, probes) {
                by_device.entry(device_id).or_default().push(*mid);
            }
        }

        for (device_id, mids) in by_device {
            let done = sqlx::query(
                r#"UPDATE "Monitor"
                   SET "networkDeviceId" = $1,
                       "networkDeviceTieSource" = 'Automatic',
                       "updatedAt" = now(),
                       "version" = "version" + 1
                   WHERE "projectId" = $2
                     AND "_id" = ANY($3::uuid[])
                     AND "networkDeviceId" IS NULL
                     AND "autoProvisionedNetworkDeviceId" IS NULL
                     AND ("networkDeviceTieSource" IS NULL OR "networkDeviceTieSource" <> 'Person')
                     AND "deletedAt" IS NULL"#,
            )
            .bind(device_id)
            .bind(project_id)
            .bind(&mids)
            .execute(pool)
            .await
            .map_err(error_text)?;
            tied += done.rows_affected();
        }

        if (page_len as i64) < MONITOR_PAGE_SIZE || last_id.is_none() {
            break;
        }
        after_id = last_id;
    }

    Ok((read, tied))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_device_hosts_and_url_hosts() {
        assert_eq!(get_device_host("10.0.0.5:8080"), "10.0.0.5");
        assert_eq!(get_device_host("[2001:db8::1]:443"), "2001:db8::1");
        assert_eq!(get_device_host("2001:db8::1"), "2001:db8::1");
        assert_eq!(
            read_url_host("https://admin:pw@[2001:db8::1]:8443/status"),
            "2001:db8::1"
        );
        assert_eq!(read_url_host("https://{{monitorSecrets.host}}/"), "");
    }

    #[test]
    fn picks_device_respecting_site_scope_and_probe_reach() {
        let site_a = Uuid::from_u128(1);
        let site_b = Uuid::from_u128(2);
        let probe_a = Uuid::from_u128(10);
        let probe_b = Uuid::from_u128(20);
        let dev_a = Uuid::from_u128(100);
        let dev_b = Uuid::from_u128(200);

        let book = build_device_address_book(
            &[
                (
                    dev_a,
                    Some("10.0.0.5".to_string()),
                    Some(site_a),
                    Some(probe_a),
                ),
                (
                    dev_b,
                    Some("10.0.0.5".to_string()),
                    Some(site_b),
                    Some(probe_b),
                ),
            ],
            &[
                SiteForReach {
                    id: site_a,
                    probe_id: Some(probe_a),
                    parent_site_id: None,
                },
                SiteForReach {
                    id: site_b,
                    probe_id: Some(probe_b),
                    parent_site_id: None,
                },
            ],
        );

        let steps = json!({
            "_type": "MonitorSteps",
            "value": {
                "monitorStepsInstanceArray": [
                    {
                        "_type": "MonitorStep",
                        "value": {
                            "monitorDestination": { "_type": "IP", "value": "10.0.0.5" }
                        }
                    }
                ]
            }
        });

        assert_eq!(
            pick_device_for_monitor(&book, "Ping", &steps, &[probe_a]),
            Some(dev_a)
        );
        assert_eq!(
            pick_device_for_monitor(&book, "Ping", &steps, &[probe_b]),
            Some(dev_b)
        );
        // Probe with unknown reach does not guess between two sites.
        assert_eq!(
            pick_device_for_monitor(&book, "Ping", &steps, &[Uuid::from_u128(999)]),
            None
        );
    }
}
