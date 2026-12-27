//! What a probe is told to read a network device with (`NetworkDeviceHydrationUtil.ts`): for the
//! devices it polls, for the steps of Network Device monitors and of their tests, and for SNMP
//! walks.
//!
//! The first of these that holds usable credentials is taken:
//! 1. the device's own SNMP columns,
//! 2. the credential profile the device names,
//! 3. the default credential profile of the device's own site. A site above it is not asked.
//!
//! The traps of a device are read with every SNMPv3 login among them ([`SnmpV3Login`]).
//!
//! A server is upgraded before its probes, so everything here is written as the probes of the
//! releases before read it, the version of SNMP above all ([`snmp_version_for_probes`]).

use crate::criteria::stored_id;
use crate::monitor_keys::KeySecrets;
use ou_config::js::utf16_len;
use ou_domain_core::network_parity::{
    parse_snmp_auth_protocol, parse_snmp_priv_protocol, parse_snmp_security_level,
};
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgConnection, PgPool, Row};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// The longest SNMPv3 user name (`MAX_SNMP_USER_NAME_LENGTH`).
const MAX_SNMP_USER_NAME_LENGTH: usize = 32;

/// How long a probe waits for one answer of a device, which has no setting for it.
const SNMP_REQUEST_TIMEOUT_IN_MS: u32 = 5_000;

/// The UDP port SNMP answers on when neither a device nor the credentials it is read with
/// name one. Both port columns start here, so a port that is set and is not this is read as
/// one typed on the device.
const SNMP_DEFAULT_PORT: i32 = 161;

/// The version of SNMP as every probe reads it: `1`, `2c` or `3` (`SnmpVersionUtil.parse`). The
/// columns hold `V1`, `V2c` or `V3`, and a probe of release 18 takes those for `2c`: it would
/// poll an SNMPv3 device in clear text, with the community `public`.
pub fn snmp_version_for_probes(stored: Option<&str>) -> &'static str {
    match stored
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "1" | "v1" => "1",
        "3" | "v3" => "3",
        _ => "2c",
    }
}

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
    /// The credentials in the columns that a device and a credential profile both have.
    fn from_row(row: &PgRow, secrets: &KeySecrets) -> Result<Self, sqlx::Error> {
        let secret = |column: &str| -> Result<Option<String>, sqlx::Error> {
            let stored: Option<String> = row.try_get(column)?;
            Ok(stored.and_then(|stored| secrets.reveal(&stored)))
        };
        Ok(Self {
            snmp_version: row.try_get("snmpVersion")?,
            snmp_community_string: secret("snmpCommunityString")?,
            snmp_port: row.try_get("snmpPort")?,
            snmp_v3_security_level: row.try_get("snmpV3SecurityLevel")?,
            snmp_v3_username: row.try_get("snmpV3Username")?,
            snmp_v3_auth_protocol: row.try_get("snmpV3AuthProtocol")?,
            snmp_v3_auth_key: secret("snmpV3AuthKey")?,
            snmp_v3_priv_protocol: row.try_get("snmpV3PrivProtocol")?,
            snmp_v3_priv_key: secret("snmpV3PrivKey")?,
            legacy_snmp_v3_auth: None,
        })
    }

    /// Whether its version is SNMPv3, however that is written (`SnmpVersionUtil.isV3`).
    pub fn is_v3(&self) -> bool {
        snmp_version_for_probes(self.snmp_version.as_deref()) == "3"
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

    /// The SNMPv3 context `name` as a session with these credentials opens it: none over v1 and
    /// v2c, which have no contexts (`getSnmpV3ContextName`).
    pub fn snmp_v3_context<'a>(&self, name: Option<&'a str>) -> Option<&'a str> {
        name.map(str::trim)
            .filter(|name| !name.is_empty() && self.is_v3())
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
        let level = carrier
            .snmp_v3_security_level
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("noAuthNoPriv");
        obj.insert(
            "securityLevel".to_string(),
            Value::String(level.to_string()),
        );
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
    let version = snmp_version_for_probes(carrier.snmp_version.as_deref());
    let port = carrier
        .snmp_port
        .filter(|&p| p > 0)
        .unwrap_or(SNMP_DEFAULT_PORT);

    let mut config = Map::new();
    config.insert("hostname".to_string(), Value::String(hostname.to_string()));
    config.insert("port".to_string(), json!(port));
    config.insert("snmpVersion".to_string(), json!(version));
    config.insert("timeout".to_string(), json!(SNMP_REQUEST_TIMEOUT_IN_MS));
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
        if let (Some(context), Some(v3_obj)) = (
            carrier.snmp_v3_context(snmp_v3_context_name),
            v3_auth.as_object_mut(),
        ) {
            v3_obj.insert(
                "contextName".to_string(),
                Value::String(context.to_string()),
            );
        }
        config.insert("snmpV3Auth".to_string(), v3_auth);
    }
    Value::Object(config)
}

/// How a network device's row says it is read over SNMP.
#[derive(Debug, Clone)]
pub struct SnmpDevice {
    pub id: Uuid,
    pub project_id: Uuid,
    /// Where it is reached; empty when nobody has said.
    pub hostname: String,
    /// The SNMPv3 context it is read in, a logical switch for example.
    pub snmp_v3_context_name: Option<String>,
    /// Its own credentials, which may be none.
    pub own_credentials: SnmpCredentialCarrier,
    site_id: Option<Uuid>,
    credential_profile_id: Option<Uuid>,
}

impl SnmpDevice {
    /// Reads a row of `"NetworkDevice"` that has the columns of [`load_snmp_devices`].
    pub fn from_row(row: &PgRow, secrets: &KeySecrets) -> Result<Self, sqlx::Error> {
        let legacy_snmp_v3_auth = row
            .try_get::<Option<Value>, _>("snmpV3Auth")?
            .map(|stored| secrets.reveal_json("NetworkDevice", "snmpV3Auth", &stored));
        Ok(Self {
            id: row.try_get("_id")?,
            project_id: row.try_get("projectId")?,
            hostname: row
                .try_get::<Option<String>, _>("hostname")?
                .map(|hostname| hostname.trim().to_string())
                .unwrap_or_default(),
            snmp_v3_context_name: row.try_get("snmpV3ContextName")?,
            own_credentials: SnmpCredentialCarrier {
                legacy_snmp_v3_auth,
                ..SnmpCredentialCarrier::from_row(row, secrets)?
            },
            site_id: row.try_get("siteId")?,
            credential_profile_id: row.try_get("snmpCredentialProfileId")?,
        })
    }

    /// Whether other rows than its own decide what it is read with: it has no usable credentials
    /// itself, and a profile or a site that may.
    pub fn inherits_credentials(&self) -> bool {
        !self.own_credentials.has_usable_credentials()
            && (self.credential_profile_id.is_some() || self.site_id.is_some())
    }
}

/// Reads the network devices `ids` as [`SnmpDevice`]s, by id; one that is deleted is left out.
pub async fn load_snmp_devices(
    pool: &PgPool,
    secrets: &KeySecrets,
    ids: &[Uuid],
) -> Result<HashMap<Uuid, SnmpDevice>, sqlx::Error> {
    let mut conn = pool.acquire().await?;
    read_snmp_devices(&mut conn, secrets, ids).await
}

async fn read_snmp_devices(
    conn: &mut PgConnection,
    secrets: &KeySecrets,
    ids: &[Uuid],
) -> Result<HashMap<Uuid, SnmpDevice>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "_id", "projectId", "hostname", "siteId", "snmpCredentialProfileId",
                  "snmpVersion", "snmpCommunityString", "snmpPort",
                  "snmpV3SecurityLevel", "snmpV3Username", "snmpV3AuthProtocol",
                  "snmpV3AuthKey", "snmpV3PrivProtocol", "snmpV3PrivKey",
                  "snmpV3Auth", "snmpV3ContextName"
           FROM "NetworkDevice"
           WHERE "_id" = ANY($1::uuid[]) AND "deletedAt" IS NULL"#,
    )
    .bind(ids)
    .fetch_all(conn)
    .await?;
    rows.iter()
        .map(|row| SnmpDevice::from_row(row, secrets).map(|device| (device.id, device)))
        .collect()
}

/// What a batch of devices may inherit credentials from.
#[derive(Debug, Default)]
pub struct InheritedSnmpCredentials {
    /// The default credential profile of each site that names one.
    site_profiles: HashMap<Uuid, Uuid>,
    /// Credential profiles by id, each with its project.
    profiles: HashMap<Uuid, (Uuid, SnmpCredentialCarrier)>,
}

impl InheritedSnmpCredentials {
    /// Reads the profiles that `devices` name and those their sites name, to know what each is
    /// [read with](Self::credentials_of). Devices with usable credentials of their own need
    /// nothing read.
    pub async fn load<'a>(
        pool: &PgPool,
        secrets: &KeySecrets,
        devices: impl IntoIterator<Item = &'a SnmpDevice>,
    ) -> Result<Self, sqlx::Error> {
        let (site_ids, profile_ids) = inherited_by(devices);
        Self::read_from(pool, secrets, site_ids, profile_ids).await
    }

    /// Reads the profiles that `devices` name and those their sites name, whatever credentials
    /// the devices have themselves, to know [all of them](Self::all_credentials_of), and with
    /// them the profiles `profile_ids`.
    pub async fn load_all<'a>(
        pool: &PgPool,
        secrets: &KeySecrets,
        devices: impl IntoIterator<Item = &'a SnmpDevice>,
        mut profile_ids: HashSet<Uuid>,
    ) -> Result<Self, sqlx::Error> {
        let (site_ids, of_devices) = named_by(devices);
        profile_ids.extend(of_devices);
        Self::read_from(pool, secrets, site_ids, profile_ids).await
    }

    async fn read_from(
        pool: &PgPool,
        secrets: &KeySecrets,
        site_ids: HashSet<Uuid>,
        profile_ids: HashSet<Uuid>,
    ) -> Result<Self, sqlx::Error> {
        if site_ids.is_empty() && profile_ids.is_empty() {
            return Ok(Self::default());
        }
        let mut conn = pool.acquire().await?;
        Self::read(&mut conn, secrets, site_ids, profile_ids).await
    }

    async fn read(
        conn: &mut PgConnection,
        secrets: &KeySecrets,
        site_ids: HashSet<Uuid>,
        mut profile_ids: HashSet<Uuid>,
    ) -> Result<Self, sqlx::Error> {
        let site_profiles = load_site_profiles(&mut *conn, site_ids).await?;
        profile_ids.extend(site_profiles.values());
        Ok(Self {
            site_profiles,
            profiles: load_snmp_profiles(conn, secrets, profile_ids).await?,
        })
    }

    /// The credentials `device` is read with, or `None` when neither it nor what it inherits
    /// from has any that are usable (`resolveSnmpCredentials`).
    ///
    /// The walk is finished with the device's own UDP port: a port typed on the device is
    /// walked on whichever credentials it is read with, and a device with none of its own is
    /// walked on the port of the profile that gives the credentials, and 161 without one
    /// (#20657). Both port columns start at 161 and a device can be saved without a port of
    /// its own, so a port that is set and is not 161 is read as typed.
    pub fn credentials_of(&self, device: &SnmpDevice) -> Option<SnmpCredentialCarrier> {
        let mut credentials = self.all_credentials_of(device).first().copied().cloned()?;
        if let Some(port) = device
            .own_credentials
            .snmp_port
            .filter(|&port| port > 0 && port != SNMP_DEFAULT_PORT)
        {
            credentials.snmp_port = Some(port);
        }
        Some(credentials)
    }

    /// Every usable credential of `device`, in the order a poll prefers them: its own, those of
    /// the profile it names, and those of the default profile of its site.
    pub fn all_credentials_of<'a>(
        &'a self,
        device: &'a SnmpDevice,
    ) -> Vec<&'a SnmpCredentialCarrier> {
        let own = Some(&device.own_credentials).filter(|own| own.has_usable_credentials());
        let of_profile =
            |id: Option<Uuid>| id.and_then(|id| self.credentials_of_profile(device.project_id, id));
        let site_profile = device
            .site_id
            .and_then(|id| self.site_profiles.get(&id))
            .copied();
        [
            own,
            of_profile(device.credential_profile_id),
            of_profile(site_profile),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    /// The credentials of the profile `id` when they are usable, for a device or a site of
    /// `project_id`. A profile of another project is never used, whoever names it.
    pub fn credentials_of_profile(
        &self,
        project_id: Uuid,
        id: Uuid,
    ) -> Option<&SnmpCredentialCarrier> {
        let (owner, credentials) = self.profiles.get(&id)?;
        if *owner != project_id {
            tracing::error!(
                profile_id = %id,
                project_id = %project_id,
                "a network device or a site names an SNMP credential profile of another project; its credentials are not used"
            );
            return None;
        }
        credentials.has_usable_credentials().then_some(credentials)
    }
}

/// The sites and the profiles that those of `devices` name that have no credentials of their own.
fn inherited_by<'a>(
    devices: impl IntoIterator<Item = &'a SnmpDevice>,
) -> (HashSet<Uuid>, HashSet<Uuid>) {
    let devices = devices.into_iter();
    named_by(devices.filter(|device| device.inherits_credentials()))
}

/// The sites that `devices` are on, and the profiles that they name themselves.
fn named_by<'a>(
    devices: impl IntoIterator<Item = &'a SnmpDevice>,
) -> (HashSet<Uuid>, HashSet<Uuid>) {
    let mut site_ids = HashSet::new();
    let mut profile_ids = HashSet::new();
    for device in devices {
        site_ids.extend(device.site_id);
        profile_ids.extend(device.credential_profile_id);
    }
    (site_ids, profile_ids)
}

/// Reads the default credential profiles that the network sites `ids` name, by site.
async fn load_site_profiles(
    conn: &mut PgConnection,
    ids: HashSet<Uuid>,
) -> Result<HashMap<Uuid, Uuid>, sqlx::Error> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let ids: Vec<Uuid> = ids.into_iter().collect();
    let rows: Vec<(Uuid, Uuid)> = sqlx::query_as(
        r#"SELECT "_id", "snmpCredentialProfileId"
           FROM "NetworkSite"
           WHERE "_id" = ANY($1::uuid[]) AND "snmpCredentialProfileId" IS NOT NULL
             AND "deletedAt" IS NULL"#,
    )
    .bind(&ids)
    .fetch_all(conn)
    .await?;
    Ok(rows.into_iter().collect())
}

/// Reads the credential profiles `ids`, each with its project.
async fn load_snmp_profiles(
    conn: &mut PgConnection,
    secrets: &KeySecrets,
    ids: HashSet<Uuid>,
) -> Result<HashMap<Uuid, (Uuid, SnmpCredentialCarrier)>, sqlx::Error> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let ids: Vec<Uuid> = ids.into_iter().collect();
    let rows = sqlx::query(
        r#"SELECT "_id", "projectId", "snmpVersion", "snmpCommunityString", "snmpPort",
                  "snmpV3SecurityLevel", "snmpV3Username", "snmpV3AuthProtocol",
                  "snmpV3AuthKey", "snmpV3PrivProtocol", "snmpV3PrivKey"
           FROM "NetworkSnmpCredentialProfile"
           WHERE "_id" = ANY($1::uuid[]) AND "deletedAt" IS NULL"#,
    )
    .bind(&ids)
    .fetch_all(conn)
    .await?;
    rows.iter()
        .map(|row| {
            Ok((
                row.try_get("_id")?,
                (
                    row.try_get("projectId")?,
                    SnmpCredentialCarrier::from_row(row, secrets)?,
                ),
            ))
        })
        .collect()
}

/// The network device a step of a Network Device monitor checks.
fn device_of_step(step: &Value) -> Option<Uuid> {
    stored_id(step.pointer("/value/networkDeviceMonitor/networkDeviceId"))
        .and_then(|id| Uuid::parse_str(&id).ok())
}

/// The steps of `monitor` when it is a Network Device monitor.
fn network_device_steps(monitor: &mut Value) -> &mut [Value] {
    if monitor.get("monitorType").and_then(Value::as_str) != Some("Network Device") {
        return &mut [];
    }
    monitor
        .pointer_mut("/monitorSteps/value/monitorStepsInstanceArray")
        .and_then(Value::as_array_mut)
        .map(Vec::as_mut_slice)
        .unwrap_or_default()
}

/// Writes `snmpMonitor` into every step of the Network Device monitors, or of their tests, in
/// `monitors`: the address and the credentials of the device the step checks, which a probe
/// cannot read itself (`hydrateNetworkDeviceMonitors`). A step whose device is gone, or is
/// another project's, is left as it is.
pub async fn hydrate_network_device_monitors(
    pool: &PgPool,
    key_secrets: &KeySecrets,
    monitors: &mut [Value],
) -> Result<(), sqlx::Error> {
    if devices_checked_by(monitors).is_empty() {
        return Ok(());
    }
    let mut conn = pool.acquire().await?;
    hydrate_network_device_monitors_on(&mut conn, key_secrets, monitors).await
}

/// The network devices that the steps of `monitors` check.
fn devices_checked_by(monitors: &mut [Value]) -> HashSet<Uuid> {
    monitors
        .iter_mut()
        .flat_map(|monitor| network_device_steps(monitor).iter())
        .filter_map(device_of_step)
        .collect()
}

/// [`hydrate_network_device_monitors`] on a connection that the caller has.
pub(crate) async fn hydrate_network_device_monitors_on(
    conn: &mut PgConnection,
    key_secrets: &KeySecrets,
    monitors: &mut [Value],
) -> Result<(), sqlx::Error> {
    let device_ids: Vec<Uuid> = devices_checked_by(monitors).into_iter().collect();
    if device_ids.is_empty() {
        return Ok(());
    }
    let devices = read_snmp_devices(&mut *conn, key_secrets, &device_ids).await?;
    let (site_ids, profile_ids) = inherited_by(devices.values());
    let inherited =
        InheritedSnmpCredentials::read(conn, key_secrets, site_ids, profile_ids).await?;

    for monitor in monitors.iter_mut() {
        let monitor_project_id =
            stored_id(monitor.get("projectId")).and_then(|id| Uuid::parse_str(&id).ok());
        for step in network_device_steps(monitor) {
            let Some(device) =
                device_of_step(step)
                    .and_then(|id| devices.get(&id))
                    .filter(|device| {
                        !device.hostname.is_empty()
                            && monitor_project_id.is_none_or(|id| id == device.project_id)
                    })
            else {
                continue;
            };
            let asked = step.pointer("/value/networkDeviceMonitor");
            let oids = asked
                .and_then(|asked| asked.get("oids"))
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let monitor_interfaces =
                asked.and_then(|asked| asked.get("monitorInterfaces")) != Some(&Value::Bool(false));
            // A device without usable credentials is asked with what it has, so the probe says
            // what the device answers to that.
            let credentials = inherited
                .credentials_of(device)
                .unwrap_or_else(|| device.own_credentials.clone());
            let config = build_snmp_monitor_config(
                &device.hostname,
                &credentials,
                oids,
                monitor_interfaces,
                device.snmp_v3_context_name.as_deref(),
            );
            if let Some(data) = step.get_mut("value").and_then(Value::as_object_mut) {
                data.insert("snmpMonitor".to_string(), config);
            }
        }
    }

    Ok(())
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
        assert_eq!(cfg_def["snmpVersion"], "2c");
        assert_eq!(cfg_def["port"], 161);
        assert_eq!(cfg_def["timeout"], 5000);
    }

    #[test]
    fn a_probe_is_told_the_version_as_1_2c_or_3_however_it_is_stored() {
        for (stored, told) in [
            (Some("V1"), "1"),
            (Some("v1"), "1"),
            (Some("1"), "1"),
            (Some("V2c"), "2c"),
            (Some("v2c"), "2c"),
            (Some("2c"), "2c"),
            (Some("V3"), "3"),
            (Some(" v3 "), "3"),
            (Some("3"), "3"),
            (Some(""), "2c"),
            (Some("unknown"), "2c"),
            (None, "2c"),
        ] {
            let credentials = SnmpCredentialCarrier {
                snmp_version: stored.map(str::to_string),
                snmp_v3_username: Some("netops".to_string()),
                ..SnmpCredentialCarrier::default()
            };
            let config = build_snmp_monitor_config("10.0.0.1", &credentials, vec![], true, None);
            assert_eq!(config["snmpVersion"], told, "{stored:?}");
            // Only SNMPv3 is read with a user name alone.
            assert_eq!(credentials.has_usable_credentials(), told == "3");
        }
    }

    #[test]
    fn a_context_is_told_over_snmp_v3_only() {
        let of_version = |version: &str| SnmpCredentialCarrier {
            snmp_version: Some(version.to_string()),
            snmp_community_string: Some("read-only".to_string()),
            snmp_v3_username: Some("netops".to_string()),
            ..SnmpCredentialCarrier::default()
        };
        let told = |version: &str, context: &str| {
            let config = build_snmp_monitor_config(
                "10.0.0.1",
                &of_version(version),
                vec![],
                true,
                Some(context),
            );
            config.pointer("/snmpV3Auth/contextName").cloned()
        };
        assert_eq!(told("V3", " VF:20 "), Some(json!("VF:20")));
        assert_eq!(told("V3", "  "), None);
        assert_eq!(told("V2c", "VF:20"), None);
        // A user name without a level is one without authentication.
        let config = build_snmp_monitor_config("10.0.0.1", &of_version("V3"), vec![], true, None);
        assert_eq!(config["snmpV3Auth"]["securityLevel"], "noAuthNoPriv");
    }

    #[test]
    fn a_device_is_read_with_its_own_credentials_then_its_profiles_then_its_sites() {
        let community = |text: &str| SnmpCredentialCarrier {
            snmp_community_string: Some(text.to_string()),
            ..SnmpCredentialCarrier::default()
        };
        let [project, other_project] = [Uuid::new_v4(), Uuid::new_v4()];
        let [profile, site_profile, foreign_profile] =
            [Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4()];
        let [site, site_without_profile] = [Uuid::new_v4(), Uuid::new_v4()];
        let inherited = InheritedSnmpCredentials {
            profiles: HashMap::from([
                (profile, (project, community("profile"))),
                (site_profile, (project, community("site"))),
                (foreign_profile, (other_project, community("foreign"))),
            ]),
            site_profiles: HashMap::from([(site, site_profile)]),
        };
        let device =
            |own: &SnmpCredentialCarrier, profile: Option<Uuid>, site: Option<Uuid>| SnmpDevice {
                id: Uuid::new_v4(),
                project_id: project,
                hostname: "10.0.0.1".to_string(),
                snmp_v3_context_name: None,
                own_credentials: own.clone(),
                site_id: site,
                credential_profile_id: profile,
            };
        let read_with = |own: &SnmpCredentialCarrier, profile: Option<Uuid>, site: Option<Uuid>| {
            inherited
                .credentials_of(&device(own, profile, site))
                .and_then(|credentials| credentials.snmp_community_string)
        };
        let (own, none) = (community("own"), SnmpCredentialCarrier::default());

        assert_eq!(
            read_with(&own, Some(profile), Some(site)).as_deref(),
            Some("own")
        );
        assert_eq!(
            read_with(&none, Some(profile), Some(site)).as_deref(),
            Some("profile")
        );
        assert_eq!(read_with(&none, None, Some(site)).as_deref(), Some("site"));
        // Nothing comes from a site without a profile or from a profile of another project.
        assert_eq!(read_with(&none, None, Some(site_without_profile)), None);
        assert_eq!(read_with(&none, Some(foreign_profile), None), None);
        assert_eq!(
            read_with(&none, Some(foreign_profile), Some(site)).as_deref(),
            Some("site")
        );
    }

    #[test]
    fn a_port_typed_on_the_device_is_used_whichever_credentials_it_is_read_with() {
        let with_port = |text: &str, port: Option<i32>| SnmpCredentialCarrier {
            snmp_version: Some("V2c".to_string()),
            snmp_community_string: Some(text.to_string()),
            snmp_port: port,
            ..SnmpCredentialCarrier::default()
        };
        let project = Uuid::new_v4();
        let [profile, site_profile] = [Uuid::new_v4(), Uuid::new_v4()];
        let site = Uuid::new_v4();
        let inherited = InheritedSnmpCredentials {
            profiles: HashMap::from([
                (profile, (project, with_port("profile", Some(1161)))),
                (site_profile, (project, with_port("site", Some(3161)))),
            ]),
            site_profiles: HashMap::from([(site, site_profile)]),
        };
        let device = |own: SnmpCredentialCarrier,
                      port: Option<i32>,
                      profile: Option<Uuid>,
                      site: Option<Uuid>| SnmpDevice {
            id: Uuid::new_v4(),
            project_id: project,
            hostname: "10.0.0.1".to_string(),
            snmp_v3_context_name: None,
            own_credentials: SnmpCredentialCarrier {
                snmp_port: port,
                ..own
            },
            site_id: site,
            credential_profile_id: profile,
        };

        // Credentials of its own: on the port typed on the device, and on 161 without one.
        let walked = inherited
            .credentials_of(&device(
                with_port("own", Some(2161)),
                Some(2161),
                None,
                None,
            ))
            .unwrap_or_else(|| panic!("credentials_of should resolve"));
        assert_eq!(walked.snmp_community_string.as_deref(), Some("own"));
        assert_eq!(walked.snmp_port, Some(2161));
        let walked = inherited
            .credentials_of(&device(with_port("own", None), None, None, None))
            .unwrap_or_else(|| panic!("credentials_of should resolve"));
        assert_eq!(walked.snmp_community_string.as_deref(), Some("own"));
        assert_eq!(walked.snmp_port, None);

        // A profile gives the credentials: the port typed on the device wins over the
        // profile's, and without a port of its own the device is read on the profile's port.
        for (profile, site, community, profile_port) in [
            (Some(profile), None, "profile", 1161),
            (None, Some(site), "site", 3161),
        ] {
            let walked = inherited
                .credentials_of(&device(
                    SnmpCredentialCarrier::default(),
                    Some(2161),
                    profile,
                    site,
                ))
                .unwrap_or_else(|| panic!("credentials_of should resolve"));
            assert_eq!(walked.snmp_community_string.as_deref(), Some(community));
            assert_eq!(walked.snmp_port, Some(2161));
            let walked = inherited
                .credentials_of(&device(
                    SnmpCredentialCarrier::default(),
                    None,
                    profile,
                    site,
                ))
                .unwrap_or_else(|| panic!("credentials_of should resolve"));
            assert_eq!(walked.snmp_community_string.as_deref(), Some(community));
            assert_eq!(walked.snmp_port, Some(profile_port));
        }

        // A port left at the 161 both columns start at is not one of the device's, and a
        // port of 0 is no port at all: the profile's port is used for both.
        for device_port in [Some(161), Some(0)] {
            let walked = inherited
                .credentials_of(&device(
                    SnmpCredentialCarrier::default(),
                    device_port,
                    Some(profile),
                    None,
                ))
                .unwrap_or_else(|| panic!("credentials_of should resolve"));
            assert_eq!(walked.snmp_community_string.as_deref(), Some("profile"));
            assert_eq!(walked.snmp_port, Some(1161));
        }
    }
}
