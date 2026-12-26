//! Which device a scan's probe found at an address (`NetworkDeviceService.getDevicesByHostnames`,
//! `DeviceAddressScope`).
//!
//! Two sites may number their devices alike, so an address alone does not tell which device a
//! host is. The device the scan's probe polls there is the one; failing that, the only one in
//! the sites that probe reaches - those it polls a device of, or is the default probe of. When
//! several could be it, none is picked: the address is ambiguous.

use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Addresses one read looks up (`HOSTNAME_LOOKUP_CHUNK_SIZE`).
const LOOKUP_CHUNK_SIZE: usize = 500;

/// A device as an import looks at it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ListedDevice {
    /// The device.
    pub id: Uuid,
    /// Its name.
    pub name: Option<String>,
    /// Its address.
    pub hostname: Option<String>,
    /// How it is monitored.
    pub monitoring_method: Option<String>,
    /// The probe that polls it.
    pub probe_id: Option<Uuid>,
    /// The monitor it takes its status from.
    pub monitor_id: Option<Uuid>,
    /// Its site.
    pub site_id: Option<Uuid>,
    /// Whether it is archived.
    pub is_archived: bool,
}

/// The columns [`ListedDevice::of_row`] reads.
const DEVICE_COLUMNS: &str = r#""_id", "name", "hostname", "monitoringMethod", "probeId", "monitorId", "siteId", "isArchived""#;

impl ListedDevice {
    fn of_row(row: &PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("_id")?,
            name: row.try_get("name")?,
            hostname: row.try_get("hostname")?,
            monitoring_method: row.try_get("monitoringMethod")?,
            probe_id: row.try_get("probeId")?,
            monitor_id: row.try_get("monitorId")?,
            site_id: row.try_get("siteId")?,
            is_archived: row
                .try_get::<Option<bool>, _>("isArchived")?
                .unwrap_or(false),
        })
    }

    /// Whether it takes its status from a monitor (`isMonitorBacked`).
    pub fn is_monitor_backed(&self) -> bool {
        self.monitoring_method
            .as_deref()
            .is_some_and(|method| method.trim().eq_ignore_ascii_case("monitor"))
    }
}

/// What is at an address, seen from a scan's probe (`DeviceSeenFrom`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SeenDevice {
    /// This device.
    Device(Box<ListedDevice>),
    /// Several devices could be it.
    Ambiguous,
}

impl SeenDevice {
    /// What the devices are that a probe may mean at an address.
    fn of(devices: &[ListedDevice]) -> Option<Self> {
        match devices {
            [] => None,
            [only] => Some(Self::Device(Box::new(only.clone()))),
            _ => Some(Self::Ambiguous),
        }
    }

    /// The device, when it is told which one it is.
    pub fn device(self) -> Option<ListedDevice> {
        match self {
            Self::Device(device) => Some(*device),
            Self::Ambiguous => None,
        }
    }
}

/// The sites a probe reaches (`ProbeReach`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct ProbeReach {
    /// The sites asked about that it is in; `None` is being in no site.
    sites: HashSet<Option<Uuid>>,
    /// Whether anything says where it is.
    is_known: bool,
}

/// Which of `devices`, those at one address, the probe may mean there (`pickDeviceSeenFrom`,
/// with `WhenReachUnknown.OnlyDeviceAnywhere`): one is the device it knows, several it cannot
/// tell apart, and with none it found a machine that is no device here.
fn may_be(
    devices: Vec<ListedDevice>,
    probe: Option<Uuid>,
    reach: &ProbeReach,
) -> Vec<ListedDevice> {
    let is_polled = |device: &ListedDevice| probe.is_some() && device.probe_id == probe;
    if devices.iter().any(is_polled) {
        return devices.into_iter().filter(is_polled).collect();
    }
    if reach.is_known {
        let is_in_reach = |device: &ListedDevice| reach.sites.contains(&device.site_id);
        return devices.into_iter().filter(is_in_reach).collect();
    }
    devices
}

/// Where `probe` is, as far as `sites` are asked about (`readProbeReach`, `toProbeReach`).
async fn probe_reach(
    pool: &PgPool,
    project_id: Uuid,
    probe: Option<Uuid>,
    sites: &[Uuid],
) -> Result<ProbeReach, sqlx::Error> {
    let Some(probe) = probe else {
        return Ok(ProbeReach::default());
    };
    let facts = sqlx::query(
        r#"SELECT
             EXISTS (SELECT 1 FROM "NetworkDevice" WHERE "projectId" = $1 AND "probeId" = $2
                       AND "siteId" IS NOT NULL AND "deletedAt" IS NULL) AS "inSites",
             EXISTS (SELECT 1 FROM "NetworkDevice" WHERE "projectId" = $1 AND "probeId" = $2
                       AND "siteId" IS NULL AND "deletedAt" IS NULL) AS "inNoSite",
             EXISTS (SELECT 1 FROM "NetworkSite" WHERE "projectId" = $1 AND "probeId" = $2
                       AND "deletedAt" IS NULL) AS "isDefault""#,
    )
    .bind(project_id)
    .bind(probe)
    .fetch_one(pool)
    .await?;
    let reached = sites_reached(pool, project_id, probe, sites, &[]).await?;
    let in_no_site: bool = facts.try_get("inNoSite")?;
    let in_a_site = facts.try_get::<bool, _>("inSites")?
        || facts.try_get::<bool, _>("isDefault")?
        || !reached.is_empty();
    let mut sites: HashSet<Option<Uuid>> = reached.into_iter().map(Some).collect();
    if in_no_site && !in_a_site {
        sites.insert(None);
    }
    Ok(ProbeReach {
        sites,
        is_known: in_a_site || in_no_site,
    })
}

/// Those of `sites` that `probe` polls a device of, `except` for these devices, and those it is
/// the default probe of: a site's own, or the nearest parent's that has one.
pub(super) async fn sites_reached(
    pool: &PgPool,
    project_id: Uuid,
    probe: Uuid,
    sites: &[Uuid],
    except: &[Uuid],
) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        r#"WITH RECURSIVE up AS (
             SELECT s."_id" AS "site", s."probeId", s."parentSiteId", 0 AS "depth"
             FROM "NetworkSite" s
             WHERE s."_id" = ANY($3) AND s."projectId" = $1 AND s."deletedAt" IS NULL
             UNION ALL
             SELECT up."site", p."probeId", p."parentSiteId", up."depth" + 1
             FROM up JOIN "NetworkSite" p ON p."_id" = up."parentSiteId" AND p."deletedAt" IS NULL
             WHERE up."probeId" IS NULL AND up."depth" < 64
           )
           SELECT "site" FROM up WHERE "probeId" = $2
           UNION
           SELECT "siteId" FROM "NetworkDevice"
           WHERE "projectId" = $1 AND "probeId" = $2 AND "siteId" = ANY($3)
             AND "_id" <> ALL($4) AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(probe)
    .bind(sites)
    .bind(except)
    .fetch_all(pool)
    .await
}

/// What is at each of `addresses` that something is at, seen from `probe`: every reader of an
/// address asks here which device it is.
pub async fn devices_at(
    pool: &PgPool,
    project_id: Uuid,
    addresses: &[String],
    probe: Option<Uuid>,
) -> Result<HashMap<String, SeenDevice>, sqlx::Error> {
    Ok(devices_it_may_be(pool, project_id, addresses, probe)
        .await?
        .into_iter()
        .filter_map(|(address, devices)| Some((address, SeenDevice::of(&devices)?)))
        .collect())
}

/// The devices `probe` knows at `addresses`, where it is told which one it is: only onto these is
/// written what it found there.
pub(super) async fn known_devices(
    pool: &PgPool,
    project_id: Uuid,
    addresses: &[String],
    probe: Option<Uuid>,
) -> Result<Vec<ListedDevice>, sqlx::Error> {
    let seen = devices_at(pool, project_id, addresses, probe).await?;
    Ok(seen.into_values().filter_map(SeenDevice::device).collect())
}

/// The devices that `probe` may mean at each of `addresses`: the one it knows there, or those it
/// cannot tell apart.
pub(super) async fn devices_it_may_be(
    pool: &PgPool,
    project_id: Uuid,
    addresses: &[String],
    probe: Option<Uuid>,
) -> Result<HashMap<String, Vec<ListedDevice>>, sqlx::Error> {
    let mut wanted: Vec<&String> = addresses.iter().filter(|a| !a.is_empty()).collect();
    wanted.sort();
    wanted.dedup();
    let mut at_address: HashMap<String, Vec<ListedDevice>> = HashMap::new();
    for chunk in wanted.chunks(LOOKUP_CHUNK_SIZE) {
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT {DEVICE_COLUMNS} FROM "NetworkDevice"
               WHERE "projectId" = $1 AND "hostname" = ANY($2) AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC, "_id" ASC"#
        )))
        .bind(project_id)
        .bind(chunk.iter().map(|a| a.as_str()).collect::<Vec<_>>())
        .fetch_all(pool)
        .await?;
        for row in &rows {
            let device = ListedDevice::of_row(row)?;
            if let Some(address) = device.hostname.clone() {
                at_address.entry(address).or_default().push(device);
            }
        }
    }
    // Where the probe is matters only for an address it polls no device at.
    let mut sites: HashSet<Uuid> = HashSet::new();
    let mut asks_reach = false;
    for devices in at_address.values() {
        if probe.is_some() && devices.iter().any(|device| device.probe_id == probe) {
            continue;
        }
        asks_reach = true;
        sites.extend(devices.iter().filter_map(|device| device.site_id));
    }
    let reach = if asks_reach {
        let sites: Vec<Uuid> = sites.into_iter().collect();
        probe_reach(pool, project_id, probe, &sites).await?
    } else {
        ProbeReach::default()
    };
    Ok(at_address
        .into_iter()
        .map(|(address, devices)| (address, may_be(devices, probe, &reach)))
        .collect())
}

/// The device a discovered one is (`findDiscoveredDevice`): the one with its MAC, else the one
/// at its address in its site.
pub async fn device_of_endpoint(
    pool: &PgPool,
    project_id: Uuid,
    address: &str,
    mac_address: &str,
    site_id: Option<Uuid>,
) -> Result<Option<ListedDevice>, sqlx::Error> {
    let mac = mac_address.trim().to_lowercase();
    if !mac.is_empty() {
        let by_mac = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT {DEVICE_COLUMNS} FROM "NetworkDevice"
               WHERE "projectId" = $1 AND "macAddress" = ANY($2) AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC, "_id" ASC LIMIT 1"#
        )))
        .bind(project_id)
        .bind(vec![mac.clone(), mac.to_uppercase()])
        .fetch_optional(pool)
        .await?;
        if let Some(row) = by_mac {
            return ListedDevice::of_row(&row).map(Some);
        }
    }
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT {DEVICE_COLUMNS} FROM "NetworkDevice"
           WHERE "projectId" = $1 AND "hostname" = $2 AND "siteId" IS NOT DISTINCT FROM $3
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC, "_id" ASC LIMIT 1"#
    )))
    .bind(project_id)
    .bind(address)
    .bind(site_id)
    .fetch_optional(pool)
    .await?
    .map(|row| ListedDevice::of_row(&row))
    .transpose()
}

/// The project's device `device_id`.
pub async fn device_by_id(
    pool: &PgPool,
    project_id: Uuid,
    device_id: Uuid,
) -> Result<Option<ListedDevice>, sqlx::Error> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT {DEVICE_COLUMNS} FROM "NetworkDevice"
           WHERE "projectId" = $1 AND "_id" = $2 AND "deletedAt" IS NULL"#
    )))
    .bind(project_id)
    .bind(device_id)
    .fetch_optional(pool)
    .await?
    .map(|row| ListedDevice::of_row(&row))
    .transpose()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(id: u128, site: Option<u128>, probe: Option<u128>) -> ListedDevice {
        ListedDevice {
            id: Uuid::from_u128(id),
            site_id: site.map(Uuid::from_u128),
            probe_id: probe.map(Uuid::from_u128),
            ..ListedDevice::default()
        }
    }

    fn pick(
        devices: &[ListedDevice],
        probe: Option<Uuid>,
        reach: &ProbeReach,
    ) -> Option<SeenDevice> {
        SeenDevice::of(&may_be(devices.to_vec(), probe, reach))
    }

    fn picked(seen: Option<SeenDevice>) -> Option<u128> {
        seen.and_then(SeenDevice::device)
            .map(|device| device.id.as_u128())
    }

    #[test]
    fn the_device_a_probe_polls_at_the_address_is_the_one_it_found() {
        let probe = Some(Uuid::from_u128(90));
        let devices = [device(1, Some(10), Some(91)), device(2, Some(11), Some(90))];
        assert_eq!(
            picked(pick(&devices, probe, &ProbeReach::default())),
            Some(2)
        );
        let both = [device(1, Some(10), Some(90)), device(2, Some(11), Some(90))];
        assert_eq!(
            pick(&both, probe, &ProbeReach::default()),
            Some(SeenDevice::Ambiguous)
        );
    }

    #[test]
    fn else_the_only_one_where_the_probe_is() {
        let probe = Some(Uuid::from_u128(90));
        let devices = [device(1, Some(10), None), device(2, Some(11), None)];
        let in_site = |site: Option<u128>| ProbeReach {
            sites: HashSet::from([site.map(Uuid::from_u128)]),
            is_known: true,
        };
        assert_eq!(picked(pick(&devices, probe, &in_site(Some(11)))), Some(2));
        // A probe that is elsewhere found something the list does not have.
        assert_eq!(pick(&devices, probe, &in_site(None)), None);
        // Nothing says where the probe is: only one device anywhere can be it.
        let unknown = ProbeReach::default();
        assert_eq!(pick(&devices, probe, &unknown), Some(SeenDevice::Ambiguous));
        assert_eq!(picked(pick(&devices[..1], None, &unknown)), Some(1));
    }

    #[tokio::test]
    async fn network_import_devices_pg_coverage_push() -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let pid = Uuid::new_v4();
        let probe_a = Uuid::new_v4();
        let probe_b = Uuid::new_v4();
        let parent_site = Uuid::new_v4();
        let child_site = Uuid::new_v4();
        let dev1 = Uuid::new_v4();
        let dev2 = Uuid::new_v4();
        let dev_nosite = Uuid::new_v4();

        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdAt", "updatedAt")
               VALUES ($1, 'NetImport', $2, 1, NOW(), NOW())"#,
        )
        .bind(pid)
        .bind(format!("net-import-{pid}"))
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "Probe" ("_id", "projectId", "name", "slug", "key", "probeVersion", "isGlobalProbe", "version", "createdAt", "updatedAt")
               VALUES ($1, $3, 'P-A', $4, 'k1', '1.0.0', FALSE, 1, NOW(), NOW()),
                      ($2, $3, 'P-B', $5, 'k2', '1.0.0', FALSE, 1, NOW(), NOW())"#,
        )
        .bind(probe_a)
        .bind(probe_b)
        .bind(pid)
        .bind(format!("pa-{probe_a}"))
        .bind(format!("pb-{probe_b}"))
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "NetworkSite" ("_id", "projectId", "name", "slug", "probeId", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, 'HQ', $3, $4, 1, NOW(), NOW())"#,
        )
        .bind(parent_site)
        .bind(pid)
        .bind(format!("hq-{parent_site}"))
        .bind(probe_a)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "NetworkSite" ("_id", "projectId", "name", "slug", "parentSiteId", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, 'Floor2', $3, $4, 1, NOW(), NOW())"#,
        )
        .bind(child_site)
        .bind(pid)
        .bind(format!("f2-{child_site}"))
        .bind(parent_site)
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "NetworkDevice" ("_id", "projectId", "name", "slug", "hostname", "macAddress", "monitoringMethod", "siteId", "probeId", "isArchived", "version", "createdAt", "updatedAt")
               VALUES ($1, $4, 'sw-1', $5, '10.0.0.1', 'aa:bb:cc:dd:ee:01', 'Monitor', $7, NULL, FALSE, 1, NOW(), NOW()),
                      ($2, $4, 'sw-2', $6, '10.0.0.2', 'aa:bb:cc:dd:ee:02', 'Snmp', $7, $8, FALSE, 1, NOW(), NOW()),
                      ($3, $4, 'sw-3', $9, '10.0.0.3', NULL, 'Snmp', NULL, $10, FALSE, 1, NOW(), NOW())"#,
        )
        .bind(dev1)
        .bind(dev2)
        .bind(dev_nosite)
        .bind(pid)
        .bind(format!("sw1-{dev1}"))
        .bind(format!("sw2-{dev2}"))
        .bind(child_site)
        .bind(probe_a)
        .bind(format!("sw3-{dev_nosite}"))
        .bind(probe_b)
        .execute(&pool)
        .await?;

        // devices_at: inherited site reach (dev1 via parent_site default probe_a) + direct probe_a (dev2)
        let seen_a = devices_at(
            &pool,
            pid,
            &[
                String::new(),
                "10.0.0.1".to_string(),
                "10.0.0.2".to_string(),
                "10.0.0.1".to_string(),
            ],
            Some(probe_a),
        )
        .await?;
        assert!(
            matches!(seen_a.get("10.0.0.1"), Some(SeenDevice::Device(d)) if d.id == dev1 && d.is_monitor_backed())
        );
        assert!(
            matches!(seen_a.get("10.0.0.2"), Some(SeenDevice::Device(d)) if d.id == dev2 && !d.is_monitor_backed())
        );

        // devices_at with probe_b (in_no_site && !in_a_site) and with None probe
        let seen_b = devices_at(&pool, pid, &["10.0.0.3".to_string()], Some(probe_b)).await?;
        assert!(
            matches!(seen_b.get("10.0.0.3"), Some(SeenDevice::Device(d)) if d.id == dev_nosite)
        );
        let seen_none = devices_at(&pool, pid, &["10.0.0.1".to_string()], None).await?;
        assert!(seen_none.contains_key("10.0.0.1"));

        // device_of_endpoint: MAC match (case-insensitive) + hostname/site fallback + not found
        let by_mac = device_of_endpoint(&pool, pid, "192.0.2.1", "AA:BB:CC:DD:EE:01", None).await?;
        assert_eq!(by_mac.as_ref().map(|d| d.id), Some(dev1));
        let by_host = device_of_endpoint(&pool, pid, "10.0.0.1", "", Some(child_site)).await?;
        assert_eq!(by_host.as_ref().map(|d| d.id), Some(dev1));
        assert!(device_of_endpoint(&pool, pid, "10.9.9.9", "", None)
            .await?
            .is_none());

        // device_by_id: found & missing
        assert_eq!(
            device_by_id(&pool, pid, dev2).await?.map(|d| d.id),
            Some(dev2)
        );
        assert!(device_by_id(&pool, pid, Uuid::new_v4()).await?.is_none());

        Ok(())
    }
}
