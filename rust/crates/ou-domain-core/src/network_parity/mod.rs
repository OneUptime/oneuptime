//! Exact Node parity helpers for Network Sites (`#14160`), Network Inventory derived
//! fields (`#14156`), and Network Naming preview redaction (`#13942`).

pub(super) use crate::network_alert_policy_engine::{MonitorPlanCheck, PolicyEngine};
pub(super) use crate::network_import::names::DeviceNameSource;
pub(super) use crate::network_manufacturer::{
    refresh_manufacturer, ManufacturerInputs, MANUFACTURER_INPUTS,
};
pub(super) use crate::network_site_assignment::assign_site;
pub(super) use crate::network_site_rollup::is_monitor_backed;
pub(super) use crate::DomainError;
pub(super) use async_trait::async_trait;
pub(super) use chrono::{DateTime, Duration, SecondsFormat, Utc};
pub(super) use ou_config::EnvSource;
pub(super) use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
pub(super) use ou_db_pg::{
    CarryForward, CreateBy, DbError, DeleteBy, HookContext, HookRegistryError, ModelHooks,
    OnCreate, OnDelete, OnUpdate, PgHookRegistry, PgRow, PgService, UpdateBy,
};
pub(super) use ou_model_hooks::network_device_status::{
    request_site_rollups, restamp_monitor_backed_devices, roll_up_sites, MonitorBacked,
};
pub(super) use serde_json::{json, Map, Value};
pub(super) use sqlx::{PgPool, Row as _};
pub(super) use std::collections::{HashMap, HashSet, VecDeque};
pub(super) use std::net::IpAddr;
pub(super) use std::sync::Arc;
pub(super) use uuid::Uuid;

mod alert_policy_checks;
mod deleted_devices;
mod discovery_scan_hooks;
mod hooks;
mod site_hooks;
mod site_probe;
#[cfg(test)]
mod tests;

pub(crate) use discovery_scan_hooks::HOSTED_PROBE_RUNS_NO_SCAN;
pub use discovery_scan_hooks::{
    parse_snmp_auth_protocol, parse_snmp_priv_protocol, parse_snmp_security_level,
    NetworkDiscoveryScanHooks, NetworkDiscoveryScanWakeProbeHooks,
};
pub use hooks::*;
pub use site_hooks::NetworkSiteHooks;

/// Maximum depth of a `NetworkSite` hierarchy (`1 + 13 * 37 = 482 <= 500` chars).
pub const MAX_NETWORK_SITE_DEPTH: i32 = 12;

/// Maximum custom SNMP OIDs allowed on a single `NetworkDevice`.
pub const MAX_NETWORK_DEVICE_CUSTOM_OIDS: usize = 100;

/// Maximum custom SNMP tables allowed on a single `NetworkDevice`.
pub const MAX_NETWORK_DEVICE_CUSTOM_TABLES: usize = 20;

/// Maximum sites deletable in a single `delete-empty-sites` request (`#14160`).
pub const DELETE_EMPTY_SITES_MAX: usize = 10_000;

/// Permissions allowed to delete `NetworkSite` records (`#14160`).
pub const NETWORK_SITE_DELETE_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "SettingsAdmin",
    "SettingsMember",
    "DeleteNetworkSite",
    "NetworkAdmin",
    "NetworkMember",
];

/// Exact Node refusal when a caller lacks permission to delete empty sites (`#14160`).
pub const DELETE_EMPTY_SITES_REFUSED_MESSAGE: &str = "You may not delete sites in this project. Ask a Project Owner or Project Admin to delete the empty sites.";

/// Builds a `ClickHouseClient` from environment variables when ClickHouse is configured.
pub fn clickhouse_client_from_env(env: &EnvSource) -> Option<ClickHouseClient> {
    env.get_non_empty("CLICKHOUSE_HOST")?;
    let ds = ou_config::DatastoreConfig::from_env(env);
    let mut cfg = ClickHouseConfig::new(ds.clickhouse.url);
    cfg.database = ds.clickhouse.database;
    cfg.username = ds.clickhouse.username;
    cfg.password = ds.clickhouse.password;
    if let Some(tls) = ds.clickhouse.tls {
        cfg.tls_ca_pem = Some(tls.ca_pem);
        cfg.tls_client_pem = tls.client_pem;
    }
    ClickHouseClient::new(cfg).ok()
}

/// Validates `{ siteIds: UUID[] }` for `POST /network-site/delete-empty-sites` (`#14160`).
pub fn parse_delete_empty_site_ids(
    payload: &Map<String, Value>,
) -> Result<Vec<String>, DomainError> {
    let Some(arr) = payload.get("siteIds").and_then(Value::as_array) else {
        return Err(DomainError::BadData(
            "Pick the empty sites to delete.".to_string(),
        ));
    };
    if arr.is_empty() {
        return Err(DomainError::BadData(
            "Pick the empty sites to delete.".to_string(),
        ));
    }
    if arr.len() > DELETE_EMPTY_SITES_MAX {
        return Err(DomainError::BadData(format!(
            "Delete at most {DELETE_EMPTY_SITES_MAX} sites at a time."
        )));
    }
    let mut out = Vec::with_capacity(arr.len());
    let mut seen = HashSet::new();
    for item in arr {
        let Some(raw) = item.as_str() else {
            return Err(DomainError::BadData(
                "Pick the empty sites to delete.".to_string(),
            ));
        };
        let Ok(u) = Uuid::parse_str(raw.trim()) else {
            return Err(DomainError::BadData(
                "Pick the empty sites to delete.".to_string(),
            ));
        };
        let norm = u.to_string();
        if seen.insert(norm.clone()) {
            out.push(norm);
        }
    }
    Ok(out)
}

/// Formats an epoch millisecond timestamp as RFC-3339 with millisecond precision.
pub fn iso_from_ms(ms: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(ms)
        .map(|dt| dt.to_rfc3339_opts(SecondsFormat::Millis, true))
        .unwrap_or_else(|| "1970-01-01T00:00:00.000Z".to_string())
}

// ============================================================================
// #14429 — Shared Network Normalization & Pattern Matching
// ============================================================================

/// Validates and normalizes a MAC address into lowercase colon-separated form
/// (`aa:bb:cc:dd:ee:ff`). Accepts colon (`aa:bb:...`), hyphen (`aa-bb-...`),
/// Cisco dot (`aabb.ccdd.eeff`), or bare 12-hex (`aabbccddeeff`) inputs.
pub fn normalize_mac_address(raw: &str) -> Result<String, DomainError> {
    let hex: String = raw
        .trim()
        .chars()
        .filter(|c| !matches!(c, ':' | '-' | '.' | ' '))
        .collect();
    if hex.len() != 12 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(DomainError::BadData(
            "Invalid MAC address. Provide 12 hexadecimal characters (for example aa:bb:cc:dd:ee:ff)."
                .to_string(),
        ));
    }
    let lower = hex.to_ascii_lowercase();
    let pairs: Vec<&str> = (0..12).step_by(2).map(|i| &lower[i..i + 2]).collect();
    Ok(pairs.join(":"))
}

/// Returns `true` if `ip_str` falls within `cidr_or_ip` (supports both exact IP
/// and IPv4/IPv6 CIDR notation such as `10.0.0.0/24` or `2001:db8::/32`).
pub fn ip_matches_cidr(ip_str: &str, cidr_or_ip: &str) -> bool {
    let target = cidr_or_ip.trim();
    if target.is_empty() {
        return false;
    }
    let Ok(ip) = ip_str.trim().parse::<IpAddr>() else {
        return false;
    };
    if let Some((net_part, prefix_part)) = target.split_once('/') {
        let Ok(net) = net_part.trim().parse::<IpAddr>() else {
            return false;
        };
        let Ok(prefix) = prefix_part.trim().parse::<u32>() else {
            return false;
        };
        match (ip, net) {
            (IpAddr::V4(a), IpAddr::V4(b)) if prefix <= 32 => {
                let mask = if prefix == 0 {
                    0u32
                } else {
                    !0u32 << (32 - prefix)
                };
                (u32::from(a) & mask) == (u32::from(b) & mask)
            }
            (IpAddr::V6(a), IpAddr::V6(b)) if prefix <= 128 => {
                let mask = if prefix == 0 {
                    0u128
                } else {
                    !0u128 << (128 - prefix)
                };
                (u128::from(a) & mask) == (u128::from(b) & mask)
            }
            _ => false,
        }
    } else if let Ok(exact) = target.parse::<IpAddr>() {
        ip == exact
    } else {
        false
    }
}

/// Case-insensitive wildcard (`*`, `?`) or substring pattern match used by
/// network site assignment, label, auto-import, and naming rules.
pub fn matches_network_pattern(candidate: &str, pattern: &str) -> bool {
    let pat = pattern.trim();
    if pat.is_empty() {
        return true;
    }
    let cand_lc = candidate.trim().to_ascii_lowercase();
    let pat_lc = pat.to_ascii_lowercase();
    if pat_lc.contains('*') || pat_lc.contains('?') {
        wildcard_match(&cand_lc, &pat_lc)
    } else {
        cand_lc.contains(&pat_lc)
    }
}

fn wildcard_match(text: &str, pattern: &str) -> bool {
    let t: Vec<char> = text.chars().collect();
    let p: Vec<char> = pattern.chars().collect();
    let (mut ti, mut pi) = (0usize, 0usize);
    let (mut star_idx, mut match_idx) = (None::<usize>, 0usize);

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            ti += 1;
            pi += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_idx = Some(pi);
            match_idx = ti;
            pi += 1;
        } else if let Some(si) = star_idx {
            pi = si + 1;
            match_idx += 1;
            ti = match_idx;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

// ============================================================================
// #14429 — Network Alert Policy Scope & Reconciliation Engine
// ============================================================================

/// Canonicalized `NetworkAlertPolicy.scope` matching `NetworkAlertPolicyScopeUtil`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NormalizedAlertPolicyScope {
    pub site_ids: Vec<Uuid>,
    pub role_ids: Vec<Uuid>,
    pub label_ids: Vec<Uuid>,
}

impl NormalizedAlertPolicyScope {
    /// Parses raw JSONB scope (`siteIds`, `networkDeviceRoleIds`, `labelIds`).
    pub fn from_json(raw: Option<&Value>) -> Self {
        let Some(obj) = raw.and_then(Value::as_object) else {
            return Self::default();
        };
        Self {
            site_ids: parse_uuid_list(obj.get("siteIds")),
            role_ids: parse_uuid_list(
                obj.get("networkDeviceRoleIds")
                    .or_else(|| obj.get("roleIds")),
            ),
            label_ids: parse_uuid_list(obj.get("labelIds")),
        }
    }

    pub fn is_unscoped(&self) -> bool {
        self.site_ids.is_empty() && self.role_ids.is_empty() && self.label_ids.is_empty()
    }

    pub fn to_json(&self) -> Value {
        json!({
            "siteIds": self.site_ids.iter().map(Uuid::to_string).collect::<Vec<_>>(),
            "networkDeviceRoleIds": self.role_ids.iter().map(Uuid::to_string).collect::<Vec<_>>(),
            "labelIds": self.label_ids.iter().map(Uuid::to_string).collect::<Vec<_>>(),
        })
    }

    /// AND across kinds, OR within a kind, empty kind matches everything.
    pub fn matches_device(
        &self,
        site_id: Option<Uuid>,
        role_id: Option<Uuid>,
        device_label_ids: &HashSet<Uuid>,
    ) -> bool {
        if !self.site_ids.is_empty() && !site_id.is_some_and(|s| self.site_ids.contains(&s)) {
            return false;
        }
        if !self.role_ids.is_empty() && !role_id.is_some_and(|r| self.role_ids.contains(&r)) {
            return false;
        }
        if !self.label_ids.is_empty()
            && !self.label_ids.iter().any(|l| device_label_ids.contains(l))
        {
            return false;
        }
        true
    }
}

fn parse_uuid_list(val: Option<&Value>) -> Vec<Uuid> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let push_str = |s: &str, out: &mut Vec<Uuid>, seen: &mut HashSet<Uuid>| {
        if let Ok(u) = Uuid::parse_str(s.trim()) {
            if seen.insert(u) {
                out.push(u);
            }
        }
    };
    match val {
        Some(Value::String(s)) => push_str(s, &mut out, &mut seen),
        Some(Value::Array(arr)) => {
            for item in arr {
                if let Some(s) = item
                    .as_str()
                    .or_else(|| item.get("value").and_then(Value::as_str))
                    .or_else(|| item.get("_id").and_then(Value::as_str))
                {
                    push_str(s, &mut out, &mut seen);
                }
            }
        }
        _ => {}
    }
    out
}

// ============================================================================
// #14429 — Network Site Hierarchy, Rollup & Unhealthy Site Alert Engine
// ============================================================================

/// Formats a canonical `NetworkSite.materializedPath`: `/{root}/.../{id}/`.
pub fn format_site_materialized_path(parent_path: Option<&str>, site_id: Uuid) -> String {
    let id_str = site_id.to_string().to_ascii_lowercase();
    match parent_path.map(str::trim).filter(|s| !s.is_empty()) {
        Some(p) => {
            let base = p.trim_end_matches('/');
            if base.starts_with('/') {
                format!("{base}/{id_str}/")
            } else {
                format!("/{base}/{id_str}/")
            }
        }
        None => format!("/{id_str}/"),
    }
}

struct SitePathBackfillRow {
    id: Uuid,
    parent_id: Option<Uuid>,
    materialized_path: Option<String>,
    depth: Option<i32>,
}

/// Backfills `materializedPath` and `depth` for any `NetworkSite` rows missing them.
pub async fn backfill_missing_site_materialized_paths(pool: &PgPool) -> Result<u64, DbError> {
    let rows = sqlx::query(
        r#"SELECT "_id", "projectId", "parentSiteId", "materializedPath", "depth"
           FROM "NetworkSite"
           WHERE "deletedAt" IS NULL"#,
    )
    .fetch_all(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;

    let mut by_project: HashMap<Uuid, Vec<SitePathBackfillRow>> = HashMap::new();
    for r in rows {
        if let (Ok(id), Ok(pid)) = (
            r.try_get::<Uuid, _>("_id"),
            r.try_get::<Uuid, _>("projectId"),
        ) {
            let parent_id: Option<Uuid> = r.try_get("parentSiteId").ok().flatten();
            let materialized_path: Option<String> = r.try_get("materializedPath").ok().flatten();
            let depth: Option<i32> = r.try_get("depth").ok().flatten();
            by_project
                .entry(pid)
                .or_default()
                .push(SitePathBackfillRow {
                    id,
                    parent_id,
                    materialized_path,
                    depth,
                });
        }
    }

    let mut updated = 0u64;
    for (_project_id, sites) in by_project {
        let mut children_of: HashMap<Option<Uuid>, Vec<Uuid>> = HashMap::new();
        let mut current: HashMap<Uuid, (Option<String>, Option<i32>)> = HashMap::new();
        for site in &sites {
            children_of.entry(site.parent_id).or_default().push(site.id);
            current.insert(site.id, (site.materialized_path.clone(), site.depth));
        }
        let mut queue: VecDeque<(Uuid, Option<String>, i32)> = VecDeque::new();
        for root_id in children_of.get(&None).into_iter().flatten() {
            queue.push_back((*root_id, None, 0));
        }
        let mut visited: HashSet<Uuid> = HashSet::new();
        while let Some((id, parent_path, depth)) = queue.pop_front() {
            if !visited.insert(id) || depth > MAX_NETWORK_SITE_DEPTH {
                continue;
            }
            let expected_path = format_site_materialized_path(parent_path.as_deref(), id);
            let needs_update = current.get(&id).is_none_or(|(mp, d)| {
                mp.as_deref() != Some(expected_path.as_str()) || *d != Some(depth)
            });
            if needs_update {
                sqlx::query(
                    r#"UPDATE "NetworkSite"
                       SET "materializedPath" = $2, "depth" = $3, "updatedAt" = NOW()
                       WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(id)
                .bind(&expected_path)
                .bind(depth)
                .execute(pool)
                .await
                .map_err(|e| DbError::Database(e.to_string()))?;
                updated += 1;
            }
            for child_id in children_of.get(&Some(id)).into_iter().flatten() {
                queue.push_back((*child_id, Some(expected_path.clone()), depth + 1));
            }
        }
    }
    Ok(updated)
}

/// Has `site_ids` of `project_id`, and every site above them, rolled up by the project's
/// rollup job (Node's `requestRollupsForSitesAndAncestors`, `crate::network_site_rollup`): they
/// are made due now, and `NetworkSite:RecomputeDueRollups` is queued. Never fails: the
/// stale-rollup sweep is the backstop.
pub async fn request_network_site_rollups(pool: &PgPool, project_id: Uuid, site_ids: &[Uuid]) {
    request_site_rollups(pool, project_id, site_ids).await;
}

/// [`request_network_site_rollups`] of one site.
pub async fn request_network_site_rollup(pool: &PgPool, project_id: Uuid, site_id: Uuid) {
    request_network_site_rollups(pool, project_id, &[site_id]).await;
}
