//! Network Device SNMP hydration for monitor steps (`NetworkDeviceHydrationUtil.ts`).
//!
//! Resolves SNMP connection credentials for `Network Device` monitors and monitor tests
//! following Node's inheritance chain:
//! 1. Device's own `snmpCredentialProfileId` (if set and readable),
//! 2. Device's own inline SNMP columns (`snmpCommunityString` or `snmpV3Username`/`snmpV3Auth`),
//! 3. Device's site (`NetworkSite.snmpCredentialProfileId`) walking up parent sites.
//!
//! Encrypted credential columns (`snmpCommunityString`, `snmpV3AuthKey`, `snmpV3PrivKey`)
//! are revealed with [`KeySecrets`]. Devices whose credential lookup fails are left
//! unhydrated rather than falling back to `"public"`.

use crate::criteria::stored_id;
use crate::monitor_keys::KeySecrets;
use ou_config::js::utf16_len;
use ou_domain_core::network_parity::{
    parse_snmp_auth_protocol, parse_snmp_priv_protocol, parse_snmp_security_level,
};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// The longest SNMPv3 user name (`MAX_SNMP_USER_NAME_LENGTH`).
const MAX_SNMP_USER_NAME_LENGTH: usize = 32;

/// SNMP credential carrier resolved from a device or credential profile.
#[derive(Clone, Default)]
pub struct SnmpCredentialCarrier {
    pub snmp_version: Option<String>,
    pub snmp_community_string: Option<String>,
    pub snmp_port: Option<i32>,
    pub snmp_v3_security_level: Option<String>,
    pub snmp_v3_username: Option<String>,
    pub snmp_v3_auth_protocol: Option<String>,
    pub snmp_v3_auth_key: Option<String>,
    pub snmp_v3_priv_protocol: Option<String>,
    pub snmp_v3_priv_key: Option<String>,
    pub legacy_snmp_v3_auth: Option<Value>,
}

impl std::fmt::Debug for SnmpCredentialCarrier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SnmpCredentialCarrier")
            .field("snmp_version", &self.snmp_version)
            .field("snmp_port", &self.snmp_port)
            .field("snmp_v3_security_level", &self.snmp_v3_security_level)
            .finish_non_exhaustive()
    }
}

impl SnmpCredentialCarrier {
    /// Whether its version is SNMPv3, however that is written (`SnmpVersionUtil.isV3`).
    pub fn is_v3(&self) -> bool {
        self.snmp_version
            .as_deref()
            .map(str::trim)
            .is_some_and(|version| version.eq_ignore_ascii_case("v3") || version == "3")
    }

    /// Whether this carrier holds usable credentials for its SNMP version.
    pub fn has_usable_credentials(&self) -> bool {
        if self.is_v3() {
            self.snmp_v3_username
                .as_deref()
                .is_some_and(|u| !u.trim().is_empty())
                || self
                    .legacy_snmp_v3_auth
                    .as_ref()
                    .and_then(|v| v.get("username"))
                    .and_then(Value::as_str)
                    .is_some_and(|u| !u.trim().is_empty())
        } else {
            self.snmp_community_string
                .as_deref()
                .is_some_and(|c| !c.trim().is_empty())
        }
    }
}

/// An SNMPv3 login that a trap can be read with: its level and protocols by the names every
/// probe knows, with every key they need.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct SnmpV3Login {
    pub user_name: String,
    pub security_level: &'static str,
    /// The authentication protocol and its passphrase.
    pub auth: Option<(&'static str, String)>,
    /// The privacy protocol and its passphrase.
    pub privacy: Option<(&'static str, String)>,
}

impl std::fmt::Debug for SnmpV3Login {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SnmpV3Login")
            .field("user_name", &self.user_name)
            .field("security_level", &self.security_level)
            .finish_non_exhaustive()
    }
}

impl SnmpV3Login {
    /// The login of a carrier, whichever columns hold it (`SnmpTrapReceiverUsers.toUser`). None
    /// when a poll with it could not work either: a level or protocol nothing reads, or a key
    /// missing. What is not set is what a poll takes: no authentication, MD5 and DES.
    pub fn of(carrier: &SnmpCredentialCarrier) -> Option<Self> {
        let stored = build_snmp_v3_auth(carrier)?;
        let text = |key: &str| {
            let text = stored.get(key).and_then(Value::as_str);
            text.filter(|text| !text.trim().is_empty())
        };
        let user_name = text("username")?.trim();
        if utf16_len(user_name) > MAX_SNMP_USER_NAME_LENGTH {
            return None;
        }
        let security_level = match text("securityLevel") {
            Some(level) => parse_snmp_security_level(Some(level))?,
            None => "noAuthNoPriv",
        };
        let mut login = Self {
            user_name: user_name.to_string(),
            security_level,
            auth: None,
            privacy: None,
        };
        if security_level != "noAuthNoPriv" {
            let protocol = match text("authProtocol") {
                Some(protocol) => parse_snmp_auth_protocol(Some(protocol))?,
                None => "MD5",
            };
            login.auth = Some((protocol, text("authKey")?.to_string()));
        }
        if security_level == "authPriv" {
            let protocol = match text("privProtocol") {
                Some(protocol) => parse_snmp_priv_protocol(Some(protocol))?,
                None => "DES",
            };
            login.privacy = Some((protocol, text("privKey")?.to_string()));
        }
        Some(login)
    }
}

/// Assembles the `snmpV3Auth` JSON object expected by probes (`buildSnmpV3Auth`).
pub fn build_snmp_v3_auth(carrier: &SnmpCredentialCarrier) -> Option<Value> {
    if let Some(username) = carrier
        .snmp_v3_username
        .as_deref()
        .map(str::trim)
        .filter(|u| !u.is_empty())
    {
        let mut obj = Map::new();
        obj.insert("username".to_string(), Value::String(username.to_string()));
        if let Some(level) = carrier
            .snmp_v3_security_level
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            obj.insert(
                "securityLevel".to_string(),
                Value::String(level.to_string()),
            );
        }
        if let Some(proto) = carrier
            .snmp_v3_auth_protocol
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            obj.insert("authProtocol".to_string(), Value::String(proto.to_string()));
        }
        if let Some(key) = carrier
            .snmp_v3_auth_key
            .as_deref()
            .filter(|s| !s.is_empty())
        {
            obj.insert("authKey".to_string(), Value::String(key.to_string()));
        }
        if let Some(proto) = carrier
            .snmp_v3_priv_protocol
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            obj.insert("privProtocol".to_string(), Value::String(proto.to_string()));
        }
        if let Some(key) = carrier
            .snmp_v3_priv_key
            .as_deref()
            .filter(|s| !s.is_empty())
        {
            obj.insert("privKey".to_string(), Value::String(key.to_string()));
        }
        return Some(Value::Object(obj));
    }

    carrier
        .legacy_snmp_v3_auth
        .as_ref()
        .filter(|v| {
            v.get("username")
                .and_then(Value::as_str)
                .is_some_and(|u| !u.trim().is_empty())
        })
        .cloned()
}

/// Builds the `snmpMonitor` configuration object injected into a Network Device step
/// (`NetworkDeviceHydrationUtil.buildSnmpMonitorConfig`).
pub fn build_snmp_monitor_config(
    hostname: &str,
    carrier: &SnmpCredentialCarrier,
    oids: Vec<Value>,
    monitor_interfaces: bool,
    snmp_v3_context_name: Option<&str>,
) -> Value {
    let version = carrier
        .snmp_version
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "V2c".to_string());
    let port = carrier.snmp_port.filter(|&p| p > 0).unwrap_or(161);

    let mut config = Map::new();
    config.insert("hostname".to_string(), Value::String(hostname.to_string()));
    config.insert("port".to_string(), json!(port));
    config.insert("snmpVersion".to_string(), Value::String(version));
    config.insert("oids".to_string(), Value::Array(oids));
    config.insert(
        "monitorInterfaces".to_string(),
        Value::Bool(monitor_interfaces),
    );
    if let Some(community) = carrier
        .snmp_community_string
        .as_deref()
        .filter(|s| !s.is_empty())
    {
        config.insert(
            "communityString".to_string(),
            Value::String(community.to_string()),
        );
    }
    if let Some(mut v3_auth) = build_snmp_v3_auth(carrier) {
        if let Some(ctx) = snmp_v3_context_name
            .map(str::trim)
            .filter(|c| !c.is_empty())
        {
            if let Some(v3_obj) = v3_auth.as_object_mut() {
                v3_obj.insert("contextName".to_string(), Value::String(ctx.to_string()));
            }
        }
        config.insert("snmpV3Auth".to_string(), v3_auth);
    }
    Value::Object(config)
}

#[derive(Debug)]
struct LoadedDevice {
    id: Uuid,
    project_id: Uuid,
    hostname: Option<String>,
    site_id: Option<Uuid>,
    credential_profile_id: Option<Uuid>,
    snmp_v3_context_name: Option<String>,
    carrier: SnmpCredentialCarrier,
}

/// Hydrates `snmpMonitor` onto every `Network Device` step in `monitors`
/// (each a serialized probe monitor/test JSON object) by batch-loading `"NetworkDevice"`,
/// `"NetworkSite"`, and `"NetworkSnmpCredentialProfile"` rows from PostgreSQL
/// (`NetworkDeviceHydrationUtil.hydrateNetworkDeviceMonitors`).
pub async fn hydrate_network_device_monitors(
    pool: &PgPool,
    key_secrets: &KeySecrets,
    monitors: &mut [Value],
) -> Result<(), sqlx::Error> {
    // 1. Collect all referenced networkDeviceIds across Network Device monitors.
    let mut device_ids: Vec<Uuid> = Vec::new();
    let mut seen: HashSet<Uuid> = HashSet::new();

    for monitor in monitors.iter() {
        if monitor.get("monitorType").and_then(Value::as_str) != Some("Network Device") {
            continue;
        }
        let Some(steps) = monitor
            .pointer("/monitorSteps/value/monitorStepsInstanceArray")
            .and_then(Value::as_array)
        else {
            continue;
        };
        for step in steps {
            if let Some(did) =
                stored_id(step.pointer("/value/networkDeviceMonitor/networkDeviceId"))
                    .and_then(|s| Uuid::parse_str(&s).ok())
            {
                if seen.insert(did) {
                    device_ids.push(did);
                }
            }
        }
    }

    if device_ids.is_empty() {
        return Ok(());
    }

    // 2. Batch-load NetworkDevice rows.
    let device_rows = sqlx::query(
        r#"SELECT "_id", "projectId", "hostname", "siteId", "snmpCredentialProfileId",
                  "snmpVersion", "snmpCommunityString", "snmpPort",
                  "snmpV3SecurityLevel", "snmpV3Username", "snmpV3AuthProtocol",
                  "snmpV3AuthKey", "snmpV3PrivProtocol", "snmpV3PrivKey",
                  "snmpV3Auth", "snmpV3ContextName"
           FROM "NetworkDevice"
           WHERE "_id" = ANY($1::uuid[]) AND "deletedAt" IS NULL"#,
    )
    .bind(&device_ids)
    .fetch_all(pool)
    .await?;

    let mut devices: HashMap<Uuid, LoadedDevice> = HashMap::new();
    let mut profile_ids: HashSet<Uuid> = HashSet::new();
    let mut site_ids_to_walk: HashSet<Uuid> = HashSet::new();

    for row in device_rows {
        let id: Uuid = row.try_get("_id")?;
        let project_id: Uuid = row.try_get("projectId")?;
        let credential_profile_id: Option<Uuid> = row.try_get("snmpCredentialProfileId")?;
        let site_id: Option<Uuid> = row.try_get("siteId")?;
        if let Some(pid) = credential_profile_id {
            profile_ids.insert(pid);
        }
        if let Some(sid) = site_id {
            site_ids_to_walk.insert(sid);
        }

        let reveal_opt = |col: &str| -> Result<Option<String>, sqlx::Error> {
            let raw: Option<String> = row.try_get(col)?;
            Ok(raw.and_then(|s| key_secrets.reveal(&s)))
        };

        let carrier = SnmpCredentialCarrier {
            snmp_version: row.try_get("snmpVersion")?,
            snmp_community_string: reveal_opt("snmpCommunityString")?,
            snmp_port: row.try_get("snmpPort")?,
            snmp_v3_security_level: row.try_get("snmpV3SecurityLevel")?,
            snmp_v3_username: row.try_get("snmpV3Username")?,
            snmp_v3_auth_protocol: row.try_get("snmpV3AuthProtocol")?,
            snmp_v3_auth_key: reveal_opt("snmpV3AuthKey")?,
            snmp_v3_priv_protocol: row.try_get("snmpV3PrivProtocol")?,
            snmp_v3_priv_key: reveal_opt("snmpV3PrivKey")?,
            legacy_snmp_v3_auth: row
                .try_get::<Option<Value>, _>("snmpV3Auth")?
                .map(|stored| key_secrets.reveal_json("NetworkDevice", "snmpV3Auth", &stored)),
        };

        devices.insert(
            id,
            LoadedDevice {
                id,
                project_id,
                hostname: row.try_get("hostname")?,
                site_id,
                credential_profile_id,
                snmp_v3_context_name: row.try_get("snmpV3ContextName")?,
                carrier,
            },
        );
    }

    // 3. Walk up NetworkSite hierarchy (bounded to 8 levels) to collect site profiles.
    let mut sites: HashMap<Uuid, (Uuid, Option<Uuid>, Option<Uuid>)> = HashMap::new();
    let mut frontier: Vec<Uuid> = site_ids_to_walk.into_iter().collect();
    for _ in 0..8 {
        if frontier.is_empty() {
            break;
        }
        let rows = sqlx::query(
            r#"SELECT "_id", "projectId", "parentSiteId", "snmpCredentialProfileId"
               FROM "NetworkSite"
               WHERE "_id" = ANY($1::uuid[]) AND "deletedAt" IS NULL"#,
        )
        .bind(&frontier)
        .fetch_all(pool)
        .await?;
        frontier.clear();
        for row in rows {
            let sid: Uuid = row.try_get("_id")?;
            let pid: Uuid = row.try_get("projectId")?;
            let parent: Option<Uuid> = row.try_get("parentSiteId")?;
            let prof: Option<Uuid> = row.try_get("snmpCredentialProfileId")?;
            if let Some(pr) = prof {
                profile_ids.insert(pr);
            }
            if let Some(p) = parent {
                if !sites.contains_key(&p) {
                    frontier.push(p);
                }
            }
            sites.insert(sid, (pid, parent, prof));
        }
    }

    // 4. Load all referenced NetworkSnmpCredentialProfile rows.
    let mut profiles: HashMap<Uuid, (Uuid, SnmpCredentialCarrier)> = HashMap::new();
    if !profile_ids.is_empty() {
        let prof_list: Vec<Uuid> = profile_ids.into_iter().collect();
        let rows = sqlx::query(
            r#"SELECT "_id", "projectId", "snmpVersion", "snmpCommunityString", "snmpPort",
                      "snmpV3SecurityLevel", "snmpV3Username", "snmpV3AuthProtocol",
                      "snmpV3AuthKey", "snmpV3PrivProtocol", "snmpV3PrivKey"
               FROM "NetworkSnmpCredentialProfile"
               WHERE "_id" = ANY($1::uuid[]) AND "deletedAt" IS NULL"#,
        )
        .bind(&prof_list)
        .fetch_all(pool)
        .await?;
        for row in rows {
            let id: Uuid = row.try_get("_id")?;
            let pid: Uuid = row.try_get("projectId")?;
            let reveal_opt = |col: &str| -> Result<Option<String>, sqlx::Error> {
                let raw: Option<String> = row.try_get(col)?;
                Ok(raw.and_then(|s| key_secrets.reveal(&s)))
            };
            profiles.insert(
                id,
                (
                    pid,
                    SnmpCredentialCarrier {
                        snmp_version: row.try_get("snmpVersion")?,
                        snmp_community_string: reveal_opt("snmpCommunityString")?,
                        snmp_port: row.try_get("snmpPort")?,
                        snmp_v3_security_level: row.try_get("snmpV3SecurityLevel")?,
                        snmp_v3_username: row.try_get("snmpV3Username")?,
                        snmp_v3_auth_protocol: row.try_get("snmpV3AuthProtocol")?,
                        snmp_v3_auth_key: reveal_opt("snmpV3AuthKey")?,
                        snmp_v3_priv_protocol: row.try_get("snmpV3PrivProtocol")?,
                        snmp_v3_priv_key: reveal_opt("snmpV3PrivKey")?,
                        legacy_snmp_v3_auth: None,
                    },
                ),
            );
        }
    }

    // 5. Hydrate each Network Device monitor step.
    for monitor in monitors.iter_mut() {
        if monitor.get("monitorType").and_then(Value::as_str) != Some("Network Device") {
            continue;
        }
        let monitor_project_id =
            stored_id(monitor.get("projectId")).and_then(|s| Uuid::parse_str(&s).ok());
        let Some(steps) = monitor
            .pointer_mut("/monitorSteps/value/monitorStepsInstanceArray")
            .and_then(Value::as_array_mut)
        else {
            continue;
        };

        for step in steps {
            let Some(data) = step.get_mut("value").and_then(Value::as_object_mut) else {
                continue;
            };
            let Some(ndm) = data.get("networkDeviceMonitor").and_then(Value::as_object) else {
                continue;
            };
            let Some(device_id) =
                stored_id(ndm.get("networkDeviceId")).and_then(|s| Uuid::parse_str(&s).ok())
            else {
                continue;
            };
            let Some(device) = devices.get(&device_id) else {
                continue;
            };
            // Tenant boundary: never hydrate a device from another project.
            if monitor_project_id.is_some_and(|mpid| mpid != device.project_id) {
                continue;
            }
            let Some(hostname) = device
                .hostname
                .as_deref()
                .map(str::trim)
                .filter(|h| !h.is_empty())
            else {
                continue;
            };

            let Some(resolved_carrier) = resolve_device_carrier(device, &sites, &profiles) else {
                tracing::warn!(
                    device_id = %device.id,
                    "could not resolve SNMP credentials for device; leaving step unhydrated"
                );
                continue;
            };

            let oids = ndm
                .get("oids")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let monitor_interfaces = ndm.get("monitorInterfaces") != Some(&Value::Bool(false));

            let snmp_cfg = build_snmp_monitor_config(
                hostname,
                resolved_carrier,
                oids,
                monitor_interfaces,
                device.snmp_v3_context_name.as_deref(),
            );
            data.insert("snmpMonitor".to_string(), snmp_cfg);
        }
    }

    Ok(())
}

fn resolve_device_carrier<'a>(
    device: &'a LoadedDevice,
    sites: &HashMap<Uuid, (Uuid, Option<Uuid>, Option<Uuid>)>,
    profiles: &'a HashMap<Uuid, (Uuid, SnmpCredentialCarrier)>,
) -> Option<&'a SnmpCredentialCarrier> {
    // 1. Explicit device credential profile.
    if let Some(prof_id) = device.credential_profile_id {
        if let Some((pid, carrier)) = profiles.get(&prof_id) {
            if *pid == device.project_id && carrier.has_usable_credentials() {
                return Some(carrier);
            }
        }
    }
    // 2. Device's own inline SNMP columns.
    if device.carrier.has_usable_credentials() {
        return Some(&device.carrier);
    }
    // 3. Site hierarchy fallback.
    let mut cursor = device.site_id;
    let mut visited = HashSet::new();
    while let Some(sid) = cursor {
        if !visited.insert(sid) {
            break;
        }
        let Some(&(pid, parent, prof_id)) = sites.get(&sid) else {
            break;
        };
        if pid != device.project_id {
            break;
        }
        if let Some(pr_id) = prof_id {
            if let Some((pr_pid, carrier)) = profiles.get(&pr_id) {
                if *pr_pid == device.project_id && carrier.has_usable_credentials() {
                    return Some(carrier);
                }
            }
        }
        cursor = parent;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_snmp_v2c_and_v3_configs_with_context_name() {
        let v2 = SnmpCredentialCarrier {
            snmp_version: Some("V2c".to_string()),
            snmp_community_string: Some("private-ro".to_string()),
            snmp_port: Some(1161),
            ..Default::default()
        };
        assert!(v2.has_usable_credentials());
        let cfg =
            build_snmp_monitor_config("switch-01.lan", &v2, vec![json!("1.3.6.1")], true, None);
        assert_eq!(cfg["hostname"], "switch-01.lan");
        assert_eq!(cfg["port"], 1161);
        assert_eq!(cfg["communityString"], "private-ro");
        assert!(cfg.get("snmpV3Auth").is_none());

        let v3 = SnmpCredentialCarrier {
            snmp_version: Some("V3".to_string()),
            snmp_v3_username: Some("netops".to_string()),
            snmp_v3_security_level: Some("authPriv".to_string()),
            snmp_v3_auth_protocol: Some("SHA256".to_string()),
            snmp_v3_auth_key: Some("auth-secret".to_string()),
            snmp_v3_priv_protocol: Some("AES".to_string()),
            snmp_v3_priv_key: Some("priv-secret".to_string()),
            ..Default::default()
        };
        assert!(v3.has_usable_credentials());
        let cfg3 = build_snmp_monitor_config("core-rtr", &v3, vec![], false, Some("vlan-10"));
        assert_eq!(cfg3["snmpV3Auth"]["username"], "netops");
        assert_eq!(cfg3["snmpV3Auth"]["contextName"], "vlan-10");
        assert_eq!(cfg3["monitorInterfaces"], false);

        // Legacy snmpV3Auth fallback & Debug redaction & default version/port
        let legacy_v3 = SnmpCredentialCarrier {
            snmp_version: Some("3".to_string()),
            snmp_port: Some(0),
            legacy_snmp_v3_auth: Some(
                json!({ "username": "legacy-user", "securityLevel": "noAuthNoPriv" }),
            ),
            ..Default::default()
        };
        let _ = format!("{legacy_v3:?}");
        assert!(legacy_v3.has_usable_credentials());
        assert!(build_snmp_v3_auth(&legacy_v3).is_some());
        let empty_ver = SnmpCredentialCarrier {
            snmp_version: Some("   ".to_string()),
            snmp_port: Some(0),
            ..Default::default()
        };
        assert!(!empty_ver.has_usable_credentials());
        let cfg_def = build_snmp_monitor_config("edge-rtr", &empty_ver, vec![], false, None);
        assert_eq!(cfg_def["snmpVersion"], "V2c");
        assert_eq!(cfg_def["port"], 161);
    }
}
