//! The SNMPv3 users a probe's trap receiver takes traps from (`SnmpTrapReceiverUsers.ts`): every
//! SNMPv3 login its devices carry, and the default login of each site whose Default Probe it is,
//! so that a device nobody has added yet is taken as its neighbours are.
//!
//! Each comes with the addresses its devices send from, which the probe tries it for first, and
//! with the records that hold it, which the probe sends back with every trap it signed.

use super::data_and_snmp::usable_snmp_carriers;
use super::{active_statuses, PgProbeWorkStore};
use ou_monitor::network_device_hydration::{SnmpCredentialCarrier, SnmpV3Login};
use ou_monitor::snmp_trap_routing::{
    canonicalize_ip_or_host, parse_other_addresses, resolve_hostnames,
};
use serde_json::{json, Map, Value};
use sqlx::Row;
use std::collections::hash_map::Entry;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::net::IpAddr;
use std::time::Duration;
use uuid::Uuid;

/// The most devices and sites a probe's users are read from (`MAX_TRAP_RECEIVER_DEVICES`).
const MAX_DEVICES: i64 = 20_000;
const MAX_SITES: i64 = 5000;
/// The most users a probe is given, and takes (`MAX_SNMP_TRAP_RECEIVER_USERS`).
const MAX_USERS: usize = 5000;
/// The most addresses a user comes with (`MAX_SNMP_TRAP_RECEIVER_USER_ADDRESSES`).
const MAX_USER_ADDRESSES: usize = 256;
/// The most records of each kind a login names. A longer list is left out whole: cut short, it
/// would deny that a device carries the login (`SnmpV3CredentialHolders.ts`).
const MAX_HOLDER_PROJECTS: usize = 1000;
const MAX_HOLDER_DEVICES: usize = 256;
const MAX_HOLDER_SITES: usize = 64;
/// How long the names of devices are looked up for while the probe waits for its answer. A name
/// that takes longer is known at the probe's next ask.
const DNS_BUDGET: Duration = Duration::from_secs(3);

/// A device with the SNMPv3 logins it carries.
struct TrapDevice<'a> {
    id: Uuid,
    project_id: Uuid,
    hostname: String,
    other_addresses: Option<String>,
    logins: Vec<&'a SnmpCredentialCarrier>,
}

impl TrapDevice<'_> {
    /// The name the device was added by, when that is no address.
    fn dns_name(&self) -> Option<&str> {
        let is_name = !self.hostname.is_empty() && self.hostname.parse::<IpAddr>().is_err();
        is_name.then_some(self.hostname.as_str())
    }

    /// The addresses its traps come from, each once.
    fn addresses(&self, resolved: &HashMap<String, Vec<String>>) -> Vec<String> {
        let of_name = self.dns_name().and_then(|name| resolved.get(name));
        let own = self.dns_name().is_none().then(|| self.hostname.clone());
        let mut addresses: Vec<String> = Vec::new();
        for address in own
            .into_iter()
            .chain(parse_other_addresses(self.other_addresses.as_deref()))
            .chain(of_name.into_iter().flatten().cloned())
        {
            if address.parse::<IpAddr>().is_ok() && !addresses.contains(&address) {
                addresses.push(address);
            }
        }
        addresses
    }
}

/// One login, and what holds it.
#[derive(Default)]
struct TrapUser {
    addresses: Vec<String>,
    project_ids: BTreeSet<Uuid>,
    device_ids: BTreeSet<Uuid>,
    site_ids: BTreeSet<Uuid>,
}

/// The users in the order they were found, one for each login however many records hold it.
#[derive(Default)]
struct TrapUsers {
    users: Vec<(SnmpV3Login, TrapUser)>,
    places: HashMap<SnmpV3Login, usize>,
    is_full: bool,
}

impl TrapUsers {
    /// The user of a login, or none when there is no room for another.
    fn user_of(&mut self, carrier: &SnmpCredentialCarrier) -> Option<&mut TrapUser> {
        let login = SnmpV3Login::of(carrier)?;
        let place = match self.places.entry(login) {
            Entry::Occupied(place) => *place.get(),
            Entry::Vacant(_) if self.users.len() >= MAX_USERS => {
                self.is_full = true;
                return None;
            }
            Entry::Vacant(place) => {
                let login = place.key().clone();
                self.users.push((login, TrapUser::default()));
                *place.insert(self.users.len() - 1)
            }
        };
        self.users.get_mut(place).map(|(_, user)| user)
    }

    fn add_device(&mut self, device: &TrapDevice<'_>, resolved: &HashMap<String, Vec<String>>) {
        for login in &device.logins {
            let Some(user) = self.user_of(login) else {
                continue;
            };
            user.project_ids.insert(device.project_id);
            user.device_ids.insert(device.id);
            for address in device.addresses(resolved) {
                if user.addresses.len() < MAX_USER_ADDRESSES && !user.addresses.contains(&address) {
                    user.addresses.push(address);
                }
            }
        }
    }

    /// A site's default login, which is used from no address until a device is added.
    fn add_site(&mut self, site_id: Uuid, project_id: Uuid, login: &SnmpCredentialCarrier) {
        if let Some(user) = self.user_of(login) {
            user.project_ids.insert(project_id);
            user.site_ids.insert(site_id);
        }
    }

    fn into_answer(self) -> Vec<Value> {
        self.users
            .into_iter()
            .map(|(login, user)| user.into_answer(login))
            .collect()
    }
}

impl TrapUser {
    /// As a probe reads it. The probes of the Node releases know a user by `userName` and
    /// `heldBy`; the first Rust ones were written for `username` and `signedBy`.
    fn into_answer(self, login: SnmpV3Login) -> Value {
        let mut answer = Map::new();
        let mut put = |key: &str, value: Value| answer.insert(key.to_string(), value);
        put("userName", json!(login.user_name));
        put("username", json!(login.user_name));
        put("securityLevel", json!(login.security_level));
        if let Some((protocol, key)) = login.auth {
            put("authProtocol", json!(protocol));
            put("authKey", json!(key));
        }
        if let Some((protocol, key)) = login.privacy {
            put("privProtocol", json!(protocol));
            put("privKey", json!(key));
        }
        put("addresses", json!(self.addresses));
        if self.project_ids.len() <= MAX_HOLDER_PROJECTS {
            let mut holders = json!({ "projectIds": self.project_ids });
            if self.device_ids.len() <= MAX_HOLDER_DEVICES {
                holders["deviceIds"] = json!(self.device_ids);
            }
            if self.site_ids.len() <= MAX_HOLDER_SITES {
                holders["siteIds"] = json!(self.site_ids);
            }
            put("projectId", json!(self.project_ids.first()));
            put("signedBy", holders.clone());
            put("heldBy", holders);
        }
        Value::Object(answer)
    }
}

impl PgProbeWorkStore {
    /// The users the probe's trap receiver takes, as the probe reads them.
    pub(super) async fn load_snmp_trap_users(
        &self,
        probe_id: Uuid,
    ) -> Result<Vec<Value>, sqlx::Error> {
        let device_rows = sqlx::query(
            r#"WITH RECURSIVE "V3Site" AS (
                 -- The sites that hand an SNMPv3 login down, and every site below them.
                 SELECT s."_id"
                 FROM "NetworkSite" s
                 INNER JOIN "NetworkSnmpCredentialProfile" cp
                   ON cp."_id" = s."snmpCredentialProfileId"
                 WHERE lower(btrim(coalesce(cp."snmpVersion", ''))) IN ('3', 'v3')
                   AND s."projectId" IN
                     (SELECT "projectId" FROM "NetworkDevice" WHERE "probeId" = $1)
                 UNION
                 SELECT s."_id"
                 FROM "NetworkSite" s
                 INNER JOIN "V3Site" ON s."parentSiteId" = "V3Site"."_id"
               )
               SELECT nd."_id", nd."projectId", nd."hostname", nd."otherAddresses", nd."siteId",
                      nd."snmpCredentialProfileId", nd."snmpVersion", nd."snmpCommunityString",
                      nd."snmpPort", nd."snmpV3SecurityLevel", nd."snmpV3Username",
                      nd."snmpV3AuthProtocol", nd."snmpV3AuthKey", nd."snmpV3PrivProtocol",
                      nd."snmpV3PrivKey", nd."snmpV3Auth"
               FROM "NetworkDevice" nd
               INNER JOIN "Project" p ON nd."projectId" = p."_id"
               INNER JOIN "Probe" pr ON nd."probeId" = pr."_id"
               LEFT JOIN "NetworkSnmpCredentialProfile" cp
                 ON cp."_id" = nd."snmpCredentialProfileId"
               WHERE nd."probeId" = $1
                 AND nd."deletedAt" IS NULL
                 AND p."deletedAt" IS NULL
                 AND p."isBlocked" = false
                 AND (p."paymentProviderSubscriptionStatus" IS NULL OR p."paymentProviderSubscriptionStatus" = ANY($2::text[]))
                 AND (p."paymentProviderMeteredSubscriptionStatus" IS NULL OR p."paymentProviderMeteredSubscriptionStatus" = ANY($2::text[]))
                 AND (pr."isGlobalProbe" = true OR pr."projectId" = nd."projectId")
                 AND (lower(btrim(coalesce(nd."snmpVersion", ''))) IN ('3', 'v3')
                      OR lower(btrim(coalesce(cp."snmpVersion", ''))) IN ('3', 'v3')
                      OR nd."siteId" IN (SELECT "_id" FROM "V3Site"))
               ORDER BY nd."_id"
               LIMIT $3"#,
        )
        .bind(probe_id)
        .bind(active_statuses())
        .bind(MAX_DEVICES)
        .fetch_all(&self.pool)
        .await?;
        let default_rows = sqlx::query(
            r#"SELECT s."_id", s."projectId", s."snmpCredentialProfileId"
               FROM "NetworkSite" s
               INNER JOIN "NetworkSnmpCredentialProfile" cp
                 ON cp."_id" = s."snmpCredentialProfileId"
               INNER JOIN "Project" p ON s."projectId" = p."_id"
               INNER JOIN "Probe" pr ON s."probeId" = pr."_id"
               WHERE s."probeId" = $1
                 AND s."deletedAt" IS NULL
                 AND p."deletedAt" IS NULL
                 AND p."isBlocked" = false
                 AND (p."paymentProviderSubscriptionStatus" IS NULL OR p."paymentProviderSubscriptionStatus" = ANY($2::text[]))
                 AND (p."paymentProviderMeteredSubscriptionStatus" IS NULL OR p."paymentProviderMeteredSubscriptionStatus" = ANY($2::text[]))
                 AND (pr."isGlobalProbe" = true OR pr."projectId" = s."projectId")
                 AND lower(btrim(coalesce(cp."snmpVersion", ''))) IN ('3', 'v3')
               ORDER BY s."_id"
               LIMIT $3"#,
        )
        .bind(probe_id)
        .bind(active_statuses())
        .bind(MAX_SITES)
        .fetch_all(&self.pool)
        .await?;

        let mut profile_ids: HashSet<Uuid> = HashSet::new();
        let mut site_ids: HashSet<Uuid> = HashSet::new();
        let mut own_logins: Vec<SnmpCredentialCarrier> = Vec::with_capacity(device_rows.len());
        for row in &device_rows {
            profile_ids.extend(row.try_get::<Option<Uuid>, _>("snmpCredentialProfileId")?);
            site_ids.extend(row.try_get::<Option<Uuid>, _>("siteId")?);
            own_logins.push(self.device_snmp_carrier(row)?);
        }
        for row in &default_rows {
            profile_ids.extend(row.try_get::<Option<Uuid>, _>("snmpCredentialProfileId")?);
        }
        let (sites, profiles_of_sites) = self.load_site_chain(&site_ids).await?;
        profile_ids.extend(profiles_of_sites);
        let profiles = self.load_snmp_profiles(&profile_ids).await?;

        let mut devices: Vec<TrapDevice<'_>> = Vec::with_capacity(device_rows.len());
        for (row, own) in device_rows.iter().zip(&own_logins) {
            let project_id: Uuid = row.try_get("projectId")?;
            let profile_id: Option<Uuid> = row.try_get("snmpCredentialProfileId")?;
            let site_id: Option<Uuid> = row.try_get("siteId")?;
            let carriers =
                usable_snmp_carriers(project_id, profile_id, own, site_id, &sites, &profiles);
            let logins: Vec<_> = carriers.into_iter().filter(|c| c.is_v3()).collect();
            if logins.is_empty() {
                continue;
            }
            let hostname: Option<String> = row.try_get("hostname")?;
            devices.push(TrapDevice {
                id: row.try_get("_id")?,
                project_id,
                hostname: canonicalize_ip_or_host(hostname.as_deref().unwrap_or_default()),
                other_addresses: row.try_get("otherAddresses")?,
                logins,
            });
        }

        let names = devices.iter().filter_map(TrapDevice::dns_name);
        let resolved = resolve_hostnames(names, DNS_BUDGET).await;
        let mut users = TrapUsers::default();
        for device in &devices {
            users.add_device(device, &resolved);
        }
        for row in &default_rows {
            let project_id: Uuid = row.try_get("projectId")?;
            let profile_id: Uuid = row.try_get("snmpCredentialProfileId")?;
            if let Some((of_project, login)) = profiles.get(&profile_id) {
                if *of_project == project_id {
                    users.add_site(row.try_get("_id")?, project_id, login);
                }
            }
        }
        if users.is_full {
            tracing::warn!(
                probe_id = %probe_id,
                "The devices and sites of a probe carry more than {MAX_USERS} SNMPv3 logins. Its trap receiver takes the first {MAX_USERS}, and refuses traps signed with the others."
            );
        }
        Ok(users.into_answer())
    }
}
