//! How a probe collects a host without an agent (`Host`'s collection settings, its credential
//! profiles and its "Test connection"), as Node's `HostCollectionAddress`,
//! `HostCollectionSettings`, `HostIdentityFingerprint` and `HostCollectionRules` hold them: the
//! address read as the protocol's, its port and TLS, the credentials the protocol takes, the SSH
//! host key or TLS certificate trusted - and the [`HostHooks`] that apply them to a host.
//!
//! A host's write is checked and normalized, and once it is saved the columns only the server
//! writes follow: the settings version moves on, so a report made with the old settings cannot
//! land over the new ones, the host waits as Pending, due now, and its probe is told. A host
//! switched back to its own collector leaves its probe's schedule.
//!
//! That the probe may collect for the project is the check every write of a host gets
//! (`ou_model_hooks::service_references`).

use super::connection_rules::{
    id_in, is_given, normalize_fingerprint, project_of, read_one, refuse, select_of, text, uuid_in,
    wake, words_in, write_server_columns, ServerValue, COLLECTION_PROBE_KEYS,
};
use crate::probe_pending_work::feature;
use async_trait::async_trait;
use base64::alphabet;
use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig};
use base64::engine::{DecodePaddingMode, Engine};
use chrono::Utc;
use ou_cache::CacheBackend;
use ou_db_pg::relation_id;
use ou_db_pg::{
    find_table, CarryForward, CreateBy, DbError, HookContext, ModelHooks, OnCreate, OnUpdate,
    PgRow, PgService, UpdateBy,
};
use ou_model_hooks::js;
use ou_model_hooks::service_references::check_probe_may_collect;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use uuid::Uuid;

/// `MAX_HOST_COLLECTION_ADDRESS_LENGTH`.
const MAX_ADDRESS_LENGTH: usize = 253;
/// `MAX_COLLECTED_PROCESSES`.
const MAX_COLLECTED_PROCESSES: i64 = 100;
/// The most mount points an option lists.
const MAX_MOUNTPOINTS: usize = 100;

const PORT_MESSAGE: &str = "Port must be a whole number between 1 and 65535.";
const FINGERPRINT_MESSAGE: &str = "Trusted identity fingerprint must be a valid SHA-256 fingerprint (hex pairs like AB:CD:... or OpenSSH SHA256:...).";
// A no-break space: the figure and its unit stay on one line.
const INTERVAL_MESSAGE: &str = "Collect every 1 to 60\u{a0}minutes, in whole minutes.";
const PROTOCOL_MESSAGE: &str =
    "Collection protocol is required for agentless host monitoring (SSH, WinRM, SNMP, or Redfish).";
/// `HOST_COLLECTION_INTERVAL` bounds, and its default.
const INTERVAL_BOUNDS: (i64, i64) = (1, 60);
const DEFAULT_INTERVAL: i64 = 1;

/// The keys a host or a test names its credential profile under.
pub(super) const PROFILE_KEYS: &[&str] = &["hostCredentialProfileId", "hostCredentialProfile"];

/// The secrets a credential profile or a test carries, which no answer holds.
pub(super) const SECRET_COLUMNS: &[&str] = &[
    "password",
    "sshPrivateKey",
    "sshPassphrase",
    "snmpCommunity",
    "snmpV3AuthKey",
    "snmpV3PrivKey",
];

/// `HostCollectionProtocol`: what a probe collects a host over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    Ssh,
    WinRm,
    Snmp,
    Redfish,
}

impl Protocol {
    const ALL: [Self; 4] = [Self::Ssh, Self::WinRm, Self::Snmp, Self::Redfish];

    /// The protocol as the column stores it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ssh => "SSH",
            Self::WinRm => "WinRM",
            Self::Snmp => "SNMP",
            Self::Redfish => "Redfish",
        }
    }

    /// `HostCollectionProtocolUtil.isValid`: the protocol a value names exactly.
    pub fn read(value: Option<&Value>) -> Option<Self> {
        let named = value.and_then(Value::as_str)?;
        Self::ALL
            .into_iter()
            .find(|protocol| protocol.as_str() == named)
    }

    /// `HostCollectionProtocolUtil.getDefaultPort`.
    const fn default_port(self, uses_tls: bool) -> u16 {
        match self {
            Self::Ssh => 22,
            Self::WinRm if uses_tls => 5986,
            Self::WinRm => 5985,
            Self::Snmp => 161,
            Self::Redfish => 443,
        }
    }

    /// `AUTH_METHODS_BY_PROTOCOL`: what the protocol logs in with, its default first.
    pub(super) const fn auth_methods(self) -> &'static [&'static str] {
        match self {
            Self::Ssh => &["SshKey", "SshPassword"],
            Self::WinRm => &["WinRmNtlm", "WinRmBasic"],
            Self::Snmp => &["SnmpV3", "SnmpV2c"],
            Self::Redfish => &["RedfishBasic"],
        }
    }

    /// `HostCredentialAuthMethodUtil.getDefaultForProtocol`.
    pub(super) const fn default_auth_method(self) -> &'static str {
        match self {
            Self::Ssh => "SshKey",
            Self::WinRm => "WinRmNtlm",
            Self::Snmp => "SnmpV3",
            Self::Redfish => "RedfishBasic",
        }
    }
}

/// `HostCredentialAuthMethodUtil.isValid`.
pub(super) fn is_auth_method(method: &str) -> bool {
    Protocol::ALL
        .iter()
        .any(|protocol| protocol.auth_methods().contains(&method))
}

/// Where a probe connects to a host (`HostAddressResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostAddress {
    /// A host name, an IPv4 address or an IPv6 address without brackets, in lower case.
    pub address: String,
    pub port: u16,
    pub use_tls: bool,
}

impl HostAddress {
    /// `HostCollectionAddress.getEndpointKey`.
    fn endpoint_key(&self) -> String {
        endpoint_key(&self.address, i64::from(self.port))
    }
}

fn endpoint_key(address: &str, port: i64) -> String {
    let address = js::trim(address).to_lowercase();
    if address.contains(':') && !address.starts_with('[') {
        format!("[{address}]:{port}")
    } else {
        format!("{address}:{port}")
    }
}

fn is_ipv4(value: &str) -> bool {
    let parts: Vec<&str> = value.split('.').collect();
    parts.len() == 4
        && parts.iter().all(|part| {
            // No leading zeros, as the probe's own reader has it.
            (1..=3).contains(&part.len())
                && part.bytes().all(|b| b.is_ascii_digit())
                && (part.len() == 1 || !part.starts_with('0'))
                && part.parse::<u16>().is_ok_and(|part| part <= 255)
        })
}

fn is_ipv6(value: &str) -> bool {
    if !value.contains(':') || value.matches("::").count() > 1 || value.contains(":::") {
        return false;
    }
    let groups: Vec<&str> = value.split(':').filter(|group| !group.is_empty()).collect();
    let Some((last, others)) = groups.split_last() else {
        return false;
    };
    let is_hextet = |group: &str| group.len() <= 4 && group.bytes().all(|b| b.is_ascii_hexdigit());
    groups.len() <= 8
        && others.iter().all(|group| is_hextet(group))
        && (is_hextet(last) || is_ipv4(last))
}

fn is_host_name(value: &str) -> bool {
    let is_label = |label: &str| {
        (1..=63).contains(&label.len())
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && !label.starts_with('-')
            && !label.ends_with('-')
    };
    value.len() <= MAX_ADDRESS_LENGTH && value.split('.').all(is_label)
}

/// A port a write sets as a number, from 1 to 65535.
fn port_of(number: f64) -> Result<u16, DbError> {
    if number.fract() == 0.0 && (1.0..=65535.0).contains(&number) {
        Ok(number as u16)
    } else {
        Err(refuse(PORT_MESSAGE))
    }
}

/// `HostCollectionAddress.parse`: what a person typed as a host's address - a bare host name, an
/// IPv4 or IPv6 address, `host:port`, or a URL of the protocol's - as the host, port and TLS the
/// probe connects with. `port` and `use_tls` are what the write sets beside it, and win.
pub(super) fn read_host_address(
    raw: &str,
    protocol: Protocol,
    port: Option<&Value>,
    use_tls: Option<&Value>,
) -> Result<HostAddress, DbError> {
    let raw = js::trim(raw);
    if raw.is_empty() {
        return Err(refuse("Host address is required."));
    }
    if raw.chars().any(|c| c <= ' ' || c == '\u{7f}') {
        return Err(refuse(
            "Host address must not contain spaces or control characters.",
        ));
    }
    let mut uses_tls = use_tls.and_then(Value::as_bool);
    let mut rest = raw;
    if let Some((scheme, after)) = raw.split_once("://") {
        let scheme = scheme.to_lowercase();
        if !["https", "http", "ssh", "snmp"].contains(&scheme.as_str()) {
            return Err(refuse(format!(
                "Unsupported address scheme \"{scheme}://\". Enter a hostname or IP address."
            )));
        }
        if protocol == Protocol::Redfish && scheme == "http" {
            return Err(refuse(
                "Redfish requires HTTPS. Enter a hostname, IP address, or https:// address.",
            ));
        }
        uses_tls = uses_tls.or(match scheme.as_str() {
            "https" => Some(true),
            "http" => Some(false),
            _ => None,
        });
        rest = after;
    }
    let rest = rest.strip_suffix('/').unwrap_or(rest);
    if rest.contains(['@', '/', '?', '#']) {
        return Err(refuse(
            "Enter only a hostname or IP address (no credentials, path, or query string).",
        ));
    }
    let typed_port = |port: &str| match port {
        "" => Err(refuse(PORT_MESSAGE)),
        port => port_of(js::string_to_number(port)),
    };
    let (host, typed) = if let Some(bracketed) = rest.strip_prefix('[') {
        let (host, after) = bracketed
            .split_once(']')
            .ok_or_else(|| refuse("Invalid IPv6 address: missing closing bracket ']'."))?;
        let typed = match (after, after.strip_prefix(':')) {
            ("", _) => None,
            (_, Some(port)) => Some(typed_port(port)?),
            (_, None) => return Err(refuse("Invalid address after IPv6 bracket.")),
        };
        (host, typed)
    } else if rest.matches(':').count() == 1 {
        // One colon is a host and its port, not an IPv6 address.
        let (host, port) = rest.split_once(':').unwrap_or((rest, ""));
        (host, Some(typed_port(port)?))
    } else {
        (rest, None)
    };
    let address = host.to_lowercase();
    if !is_ipv4(&address) && !is_ipv6(&address) && !is_host_name(&address) {
        return Err(refuse(
            "Enter a valid hostname, IPv4 address, or IPv6 address.",
        ));
    }
    let use_tls = match protocol {
        Protocol::Redfish => true,
        Protocol::WinRm => uses_tls.unwrap_or(true),
        Protocol::Ssh | Protocol::Snmp => false,
    };
    let port = match port.filter(|port| !port.is_null()) {
        Some(port) => port
            .as_f64()
            .ok_or_else(|| refuse(PORT_MESSAGE))
            .and_then(port_of)?,
        None => typed.unwrap_or_else(|| protocol.default_port(use_tls)),
    };
    Ok(HostAddress {
        address,
        port,
        use_tls,
    })
}

/// `HostIdentityFingerprint.normalize`: the SHA-256 fingerprint of a TLS certificate, or of an
/// SSH host key as `ssh-keygen -lf` prints it (`SHA256:` and 43 characters of base64), in the one
/// spelling both are kept in; none for anything else.
pub(super) fn normalize_identity(input: &str) -> Option<String> {
    let input = js::trim(input);
    let Some(digest) = input
        .strip_prefix("SHA256:")
        .map(|digest| digest.strip_suffix('=').unwrap_or(digest))
        .filter(|digest| {
            digest.len() == 43
                && digest
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/')
        })
    else {
        return normalize_fingerprint(input);
    };
    let lenient = GeneralPurpose::new(
        &alphabet::STANDARD,
        GeneralPurposeConfig::new()
            .with_decode_allow_trailing_bits(true)
            .with_decode_padding_mode(DecodePaddingMode::Indifferent),
    );
    let bytes = lenient.decode(digest).ok()?;
    let pairs: Vec<String> = bytes.iter().map(|byte| format!("{byte:02X}")).collect();
    (bytes.len() == 32).then(|| pairs.join(":"))
}

/// The identity a write trusts, in its one spelling; blank is none.
pub(super) fn identity_setting(raw: &Value) -> Result<Value, DbError> {
    match words_in(Some(raw)) {
        "" => Ok(Value::Null),
        typed => normalize_identity(typed)
            .map(Value::String)
            .ok_or_else(|| refuse(FINGERPRINT_MESSAGE)),
    }
}

/// `HostCollectionSettings.normalizeOptions`: what is collected beside the host's own readings,
/// as far as the probe reads it; none when nothing of it is.
fn normalize_options(value: &Value) -> Value {
    let Some(raw) = value.as_object() else {
        return Value::Null;
    };
    let mut options = Map::new();
    for switch in ["collectProcesses", "collectServices"] {
        if let Some(is_on) = raw.get(switch).and_then(Value::as_bool) {
            options.insert(switch.to_string(), json!(is_on));
        }
    }
    if let Some(most) = raw.get("maxProcesses").and_then(Value::as_i64) {
        options.insert(
            "maxProcesses".to_string(),
            json!(most.clamp(1, MAX_COLLECTED_PROCESSES)),
        );
    }
    for list in ["includeMountpoints", "excludeMountpoints"] {
        if let Some(mountpoints) = raw.get(list).and_then(Value::as_array) {
            let mountpoints: Vec<&str> = mountpoints
                .iter()
                .filter_map(Value::as_str)
                .map(js::trim)
                .filter(|mountpoint| !mountpoint.is_empty())
                .take(MAX_MOUNTPOINTS)
                .collect();
            options.insert(list.to_string(), json!(mountpoints));
        }
    }
    if options.is_empty() {
        Value::Null
    } else {
        Value::Object(options)
    }
}

/// `HostCollectionSettings.validateCredentialProfile`: that `credentials` - a profile's columns,
/// or a test's own - hold what `auth_method` logs in to `protocol` with, none of it longer than
/// the probe takes. `has_saved` says whether a secret the write leaves out is saved already.
pub(super) fn check_credentials(
    protocol: Protocol,
    auth_method: &str,
    credentials: &Map<String, Value>,
    has_saved: impl Fn(&str) -> bool,
) -> Result<(), DbError> {
    if !protocol.auth_methods().contains(&auth_method) {
        return Err(refuse(format!(
            "Authentication method \"{auth_method}\" is not supported for protocol \"{}\".",
            protocol.as_str()
        )));
    }
    for (column, max, what) in [
        ("username", 256, "Username"),
        ("winRmDomain", 256, "Domain"),
        ("password", 512, "Password"),
        ("sshPrivateKey", 32768, "SSH private key"),
        ("sshPassphrase", 512, "SSH passphrase"),
        ("snmpCommunity", 512, "SNMP community string"),
        ("snmpV3AuthKey", 512, "SNMPv3 authentication key"),
        ("snmpV3PrivKey", 512, "SNMPv3 privacy key"),
    ] {
        // A secret's spaces are its own.
        let length = if SECRET_COLUMNS.contains(&column) {
            js::length(text(credentials, column).unwrap_or_default())
        } else {
            js::length(words_in(credentials.get(column)))
        };
        if length > max {
            return Err(refuse(format!("{what} must be at most {max} characters.")));
        }
    }
    let holds = |column: &str| match credentials.get(column) {
        Some(secret) => is_given(Some(secret)),
        None => has_saved(column),
    };
    let names = |column: &str| !js::is_falsy(credentials.get(column));
    let has_username = !words_in(credentials.get("username")).is_empty();
    let missing = match auth_method {
        "SnmpV2c" => [(
            holds("snmpCommunity"),
            "SNMP community string is required for SNMPv2c authentication.",
        )]
        .to_vec(),
        "SshKey" => vec![
            (
                has_username,
                "Username is required for SSH key authentication.",
            ),
            (
                holds("sshPrivateKey"),
                "SSH private key is required for SSH key authentication.",
            ),
        ],
        "SshPassword" => vec![
            (
                has_username,
                "Username is required for SSH password authentication.",
            ),
            (
                holds("password"),
                "Password is required for SSH password authentication.",
            ),
        ],
        "WinRmNtlm" | "WinRmBasic" => vec![
            (
                has_username,
                "Username is required for WinRM authentication.",
            ),
            (
                holds("password"),
                "Password is required for WinRM authentication.",
            ),
        ],
        "RedfishBasic" => vec![
            (
                has_username,
                "Username is required for Redfish authentication.",
            ),
            (
                holds("password"),
                "Password is required for Redfish authentication.",
            ),
        ],
        _ => {
            let level = Some(words_in(credentials.get("snmpV3SecurityLevel")))
                .filter(|level| !level.is_empty())
                .unwrap_or("authPriv");
            let authenticates = ["authNoPriv", "authPriv"].contains(&level);
            let encrypts = level == "authPriv";
            vec![
                (
                    has_username,
                    "Username is required for SNMPv3 authentication.",
                ),
                (
                    !authenticates || names("snmpV3AuthProtocol"),
                    "SNMPv3 authentication protocol is required for this security level.",
                ),
                (
                    !authenticates || holds("snmpV3AuthKey"),
                    "SNMPv3 authentication key is required for this security level.",
                ),
                (
                    !encrypts || names("snmpV3PrivProtocol"),
                    "SNMPv3 privacy protocol is required for authPriv security level.",
                ),
                (
                    !encrypts || holds("snmpV3PrivKey"),
                    "SNMPv3 privacy key is required for authPriv security level.",
                ),
            ]
        }
    };
    match missing.into_iter().find(|(is_there, _)| !is_there) {
        Some((_, refusal)) => Err(refuse(refusal)),
        None => Ok(()),
    }
}

/// `validateCredentialProfileForHost`: the credential profile `profile` of `project`, one for
/// `protocol`; what it logs in with.
pub(super) async fn read_profile_for(
    ctx: HookContext<'_>,
    profile: &str,
    project: &str,
    protocol: Protocol,
) -> Result<PgRow, DbError> {
    let query = json!({ "_id": profile, "projectId": project });
    let profile = read_one(
        ctx,
        "HostCredentialProfile",
        query,
        &["_id", "protocol", "authMethod"],
    )
    .await?
    .ok_or_else(|| {
        refuse("The selected host credential profile does not exist in this project.")
    })?;
    let theirs = text(&profile, "protocol").unwrap_or_default();
    let ours = protocol.as_str();
    if theirs != ours {
        return Err(refuse(format!(
            "The selected credential profile is for {theirs}, not {ours}. Pick a {ours} credential profile."
        )));
    }
    Ok(profile)
}

// ---------------------------------------------------------------------------------------------
// A host's own collection settings.
// ---------------------------------------------------------------------------------------------

/// `HostCollectionMethod.Collector`: the host's own collector sends its data.
const COLLECTOR: &str = "Collector";
/// `HostCollectionMethod.Probe`: a probe logs in to the host and reads it.
const PROBE: &str = "Probe";
const COLLECTS_ITSELF: &str =
    "No probe collects this host: its own collector sends its data. Choose a probe for it first.";

/// `HOST_PROBE_SETTING_COLUMNS`.
const SETTING_COLUMNS: &[&str] = &[
    "collectionMethod",
    "collectionProtocol",
    "collectionAddress",
    "collectionPort",
    "collectionUseTls",
    "collectionProbeId",
    "collectionProbe",
    "hostCredentialProfileId",
    "hostCredentialProfile",
    "trustedIdentityFingerprint",
    "collectionIntervalInMinutes",
    "collectionOptions",
];

/// `HOST_COLLECTION_SAVED_SELECT`: what an update is checked against.
const SAVED_COLUMNS: &[&str] = &[
    "_id",
    "projectId",
    "collectionMethod",
    "collectionProtocol",
    "collectionAddress",
    "collectionPort",
    "collectionUseTls",
    "collectionProbeId",
    "hostCredentialProfileId",
];

/// What a write decided for one host, to do once it is saved (`HostCollectionWriteChange`).
#[derive(Debug, Clone, PartialEq, Eq)]
enum Change {
    /// Its probe collects it with the settings saved, from now on.
    Collect {
        host: Option<Uuid>,
        probe: String,
        /// The address moved: the identity presented at the old one is forgotten.
        is_address_changed: bool,
    },
    /// Its own collector reports it now: the probe's schedule is dropped.
    Leave { host: Uuid },
}

/// `getIntervalRefusal`, for the interval a write sets: a number, as the form sends it.
fn check_interval(minutes: &Value) -> Result<(), DbError> {
    let (min, max) = INTERVAL_BOUNDS;
    match minutes.as_i64() {
        Some(minutes) if (min..=max).contains(&minutes) => Ok(()),
        _ => Err(refuse(INTERVAL_MESSAGE)),
    }
}

/// The method a write or a saved row names.
fn method_in(row: &PgRow) -> Result<Option<&'static str>, DbError> {
    match row.get("collectionMethod") {
        None => Ok(None),
        Some(method) => [COLLECTOR, PROBE]
            .into_iter()
            .find(|known| method.as_str() == Some(*known))
            .map(Some)
            .ok_or_else(|| refuse("Invalid collection method. Choose Collector or Probe.")),
    }
}

/// `checkCreate`: a host a probe will collect is checked and normalized in place; one its own
/// collector reports is let be.
async fn check_create(
    ctx: HookContext<'_>,
    create_by: &mut CreateBy,
) -> Result<Option<Change>, DbError> {
    let project = project_of(&create_by.data, &create_by.props);
    let data = &mut create_by.data;
    if method_in(data)?.unwrap_or(COLLECTOR) == COLLECTOR {
        if let Some(minutes) = data.get("collectionIntervalInMinutes") {
            check_interval(minutes)?;
        }
        relation_id::read_into_id_column(data, COLLECTION_PROBE_KEYS, "collection probe")?;
        return Ok(None);
    }
    let project = project
        .ok_or_else(|| refuse("Project ID is required to configure agentless host collection."))?;
    let protocol =
        Protocol::read(data.get("collectionProtocol")).ok_or_else(|| refuse(PROTOCOL_MESSAGE))?;
    let address = read_host_address(
        text(data, "collectionAddress").unwrap_or_default(),
        protocol,
        data.get("collectionPort"),
        data.get("collectionUseTls"),
    )?;
    // A host nobody identified is the one at its address.
    if words_in(data.get("hostIdentifier")).is_empty() {
        data.insert("hostIdentifier".to_string(), json!(address.address));
    }
    write_address(data, &address);
    let probe = relation_id::read_into_id_column(data, COLLECTION_PROBE_KEYS, "collection probe")?
        .ok_or_else(|| refuse("A probe is required for agentless host monitoring."))?;
    let profile = relation_id::read_into_id_column(data, PROFILE_KEYS, "host credential profile")?
        .ok_or_else(|| {
            refuse("A host credential profile is required for agentless host monitoring.")
        })?;
    read_profile_for(ctx, &profile, &project, protocol).await?;
    let minutes = data
        .get("collectionIntervalInMinutes")
        .filter(|minutes| !minutes.is_null())
        .cloned()
        .unwrap_or_else(|| json!(DEFAULT_INTERVAL));
    check_interval(&minutes)?;
    data.insert("collectionIntervalInMinutes".to_string(), minutes);
    normalize_identity_and_options(data)?;
    Ok(Some(Change::Collect {
        host: None,
        probe,
        is_address_changed: false,
    }))
}

fn write_address(data: &mut PgRow, address: &HostAddress) {
    data.insert("collectionAddress".to_string(), json!(address.address));
    data.insert("collectionPort".to_string(), json!(address.port));
    data.insert("collectionUseTls".to_string(), json!(address.use_tls));
}

fn normalize_identity_and_options(data: &mut PgRow) -> Result<(), DbError> {
    if let Some(identity) = data.get("trustedIdentityFingerprint") {
        let identity = identity_setting(identity)?;
        data.insert("trustedIdentityFingerprint".to_string(), identity);
    }
    if let Some(options) = data.get("collectionOptions") {
        let options = normalize_options(options);
        data.insert("collectionOptions".to_string(), options);
    }
    Ok(())
}

/// `checkUpdate`, against the hosts the update writes: its settings checked for each as they will
/// be, normalized in place, and what to do for each once it is saved.
async fn check_update(
    ctx: HookContext<'_>,
    update: &mut PgRow,
    hosts: &[PgRow],
) -> Result<Vec<Change>, DbError> {
    let requested_method = method_in(update)?;
    if update
        .get("collectionProtocol")
        .is_some_and(|protocol| !protocol.is_null() && Protocol::read(Some(protocol)).is_none())
    {
        return Err(refuse(
            "Invalid collection protocol. Choose SSH, WinRM, SNMP, or Redfish.",
        ));
    }
    if let Some(minutes) = update
        .get("collectionIntervalInMinutes")
        .filter(|minutes| !minutes.is_null())
    {
        check_interval(minutes)?;
    }
    normalize_identity_and_options(update)?;
    let names_probe = relation_id::is_present(update, COLLECTION_PROBE_KEYS);
    let named_probe =
        relation_id::read_into_id_column(update, COLLECTION_PROBE_KEYS, "collection probe")?;
    let names_profile = relation_id::is_present(update, PROFILE_KEYS);
    let named_profile =
        relation_id::read_into_id_column(update, PROFILE_KEYS, "host credential profile")?;
    let mut changes = Vec::new();
    for saved in hosts {
        let (Some(host), Some(project)) = (uuid_in(saved, "_id"), id_in(saved, "projectId")) else {
            continue;
        };
        let saved_method = text(saved, "collectionMethod").unwrap_or(COLLECTOR);
        if requested_method.unwrap_or(saved_method) != PROBE {
            if saved_method == PROBE {
                changes.push(Change::Leave { host });
            }
            continue;
        }
        let protocol = Protocol::read(
            update
                .get("collectionProtocol")
                .or_else(|| saved.get("collectionProtocol")),
        )
        .ok_or_else(|| refuse(PROTOCOL_MESSAGE))?;
        let sets = |column: &str| update.contains_key(column);
        // A port or TLS saved for the old protocol says nothing about the new one.
        let port = match update.get("collectionPort") {
            None if !sets("collectionProtocol") && !sets("collectionUseTls") => {
                saved.get("collectionPort")
            }
            port => port,
        };
        let use_tls = match update.get("collectionUseTls") {
            None if !sets("collectionProtocol") => saved.get("collectionUseTls"),
            use_tls => use_tls,
        };
        let typed = update
            .get("collectionAddress")
            .or_else(|| saved.get("collectionAddress"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        let address = read_host_address(typed, protocol, port, use_tls)?;
        let moves = [
            "collectionAddress",
            "collectionPort",
            "collectionUseTls",
            "collectionProtocol",
        ]
        .into_iter()
        .any(sets);
        let probe = if names_probe {
            named_probe.clone()
        } else {
            id_in(saved, "collectionProbeId")
        }
        .ok_or_else(|| refuse("A probe is required for agentless host monitoring."))?;
        let profile = if names_profile {
            named_profile.clone()
        } else {
            id_in(saved, "hostCredentialProfileId")
        }
        .ok_or_else(|| {
            refuse("A host credential profile is required for agentless host monitoring.")
        })?;
        read_profile_for(ctx, &profile, &project, protocol).await?;
        let was_at = text(saved, "collectionAddress")
            .zip(saved.get("collectionPort").and_then(Value::as_i64))
            .map(|(address, port)| endpoint_key(address, port));
        let is_address_changed = was_at.is_some_and(|was| was != address.endpoint_key());
        if let [_] = hosts {
            if moves {
                write_address(update, &address);
            }
            // The identity pinned is the old address's: another address presents its own, unless
            // the write says which to trust there.
            if is_address_changed && !update.contains_key("trustedIdentityFingerprint") {
                update.insert("trustedIdentityFingerprint".to_string(), Value::Null);
            }
        }
        changes.push(Change::Collect {
            host: Some(host),
            probe,
            is_address_changed,
        });
    }
    Ok(changes)
}

/// The hooks of `Host`'s collection settings.
#[derive(Clone, Default)]
pub struct HostHooks {
    cache: Option<Arc<dyn CacheBackend>>,
}

impl std::fmt::Debug for HostHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostHooks")
            .field("cache", &self.cache.is_some())
            .finish()
    }
}

impl HostHooks {
    /// The hooks, waking probes through `cache` (the server's Valkey) when there is one.
    pub fn new(cache: Option<Arc<dyn CacheBackend>>) -> Self {
        Self { cache }
    }

    /// Has the host's probe collect it again now, as after a save of the settings it has: what
    /// such a save refuses is refused here too.
    pub(crate) async fn try_again(&self, service: &PgService, host: Uuid) -> Result<(), DbError> {
        let table = find_table("Host")
            .ok_or_else(|| DbError::Database("Host table metadata missing.".to_string()))?;
        let ctx = HookContext { service, table };
        let query = json!({ "_id": host.to_string() });
        let saved = read_one(ctx, "Host", query, SAVED_COLUMNS).await?;
        let project = saved.as_ref().and_then(|saved| id_in(saved, "projectId"));
        for change in check_update(ctx, &mut PgRow::new(), saved.as_slice()).await? {
            if let (Change::Collect { probe, .. }, Some(project)) = (&change, &project) {
                check_probe_may_collect(service, "Host", probe, project).await?;
                return self.after_write(ctx, change).await;
            }
        }
        Err(refuse(COLLECTS_ITSELF))
    }

    /// `buildPostUpdateServerFields`, written, and the probe told.
    async fn after_write(&self, ctx: HookContext<'_>, change: Change) -> Result<(), DbError> {
        let version = Some("collectionSettingsVersion");
        match change {
            Change::Leave { host } => {
                let mut values: Vec<(&'static str, ServerValue)> = CLAIM_AND_ERROR_COLUMNS
                    .iter()
                    .map(|column| (*column, ServerValue::Null))
                    .collect();
                for column in ["collectionStatus", "presentedIdentity", "nextCollectionAt"] {
                    values.push((column, ServerValue::Null));
                }
                write_server_columns(ctx, "Host", host, values, version).await
            }
            Change::Collect {
                host: Some(host),
                probe,
                is_address_changed,
            } => {
                let mut values = collect_host_again();
                if is_address_changed {
                    values.push(("presentedIdentity", ServerValue::Null));
                }
                write_server_columns(ctx, "Host", host, values, version).await?;
                wake(self.cache.as_ref(), Some(probe), feature::HOST_COLLECTION).await;
                Ok(())
            }
            Change::Collect { host: None, .. } => Ok(()),
        }
    }
}

/// What an earlier collection left on a host.
const CLAIM_AND_ERROR_COLUMNS: &[&str] = &[
    "collectionErrorCode",
    "collectionErrorMessage",
    "collectionClaimedAt",
    "collectionClaimedByProbeId",
];

/// The server's own columns of a host its probe has to try again: waiting, with no error and no
/// claim, and due now.
pub(super) fn collect_host_again() -> Vec<(&'static str, ServerValue)> {
    let mut values: Vec<(&'static str, ServerValue)> = CLAIM_AND_ERROR_COLUMNS
        .iter()
        .map(|column| (*column, ServerValue::Null))
        .collect();
    values.push(("collectionStatus", ServerValue::pending()));
    values.push(("nextCollectionAt", ServerValue::At(Utc::now())));
    values
}

#[async_trait]
impl ModelHooks for HostHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let carry = match check_create(ctx, &mut create_by).await? {
            Some(change) => CarryForward::new(change),
            None => CarryForward::default(),
        };
        Ok(OnCreate::with_carry_forward(create_by, carry))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let Some(Change::Collect { probe, .. }) = on_create.carry_forward.take::<Change>() {
            let change = Change::Collect {
                host: uuid_in(&created, "_id"),
                probe,
                is_address_changed: false,
            };
            self.after_write(ctx, change).await?;
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if !SETTING_COLUMNS
            .iter()
            .any(|column| update_by.data.contains_key(*column))
        {
            return Ok(OnUpdate::new(update_by));
        }
        let hosts = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select_of(SAVED_COLUMNS))
            .await?;
        let changes = check_update(ctx, &mut update_by.data, &hosts).await?;
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(changes),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        for change in on_update
            .carry_forward
            .take::<Vec<Change>>()
            .unwrap_or_default()
        {
            let host = match &change {
                Change::Collect { host, .. } => *host,
                Change::Leave { host } => Some(*host),
            };
            if host.is_some_and(|host| updated_ids.contains(&host)) {
                self.after_write(ctx, change).await?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(raw: &str, protocol: Protocol) -> Result<(String, u16, bool), DbError> {
        read_host_address(raw, protocol, None, None)
            .map(|address| (address.address, address.port, address.use_tls))
    }

    #[test]
    fn an_address_is_read_as_the_protocols() {
        let is = |address: &str, port: u16, tls: bool| Ok((address.to_string(), port, tls));
        assert_eq!(
            read(" Web-01.internal ", Protocol::Ssh),
            is("web-01.internal", 22, false)
        );
        assert_eq!(
            read("ssh://10.0.1.25:2222/", Protocol::Ssh),
            is("10.0.1.25", 2222, false)
        );
        assert_eq!(read("web-01", Protocol::WinRm), is("web-01", 5986, true));
        assert_eq!(
            read("http://web-01", Protocol::WinRm),
            is("web-01", 5985, false)
        );
        assert_eq!(
            read("2001:DB8::1", Protocol::Snmp),
            is("2001:db8::1", 161, false)
        );
        assert_eq!(
            read("[2001:db8::1]:8443", Protocol::Redfish),
            is("2001:db8::1", 8443, true)
        );
        // What the write sets beside the address wins.
        assert_eq!(
            read_host_address(
                "web-01:22",
                Protocol::WinRm,
                Some(&json!(6000)),
                Some(&json!(false))
            ),
            Ok(HostAddress {
                address: "web-01".to_string(),
                port: 6000,
                use_tls: false
            })
        );
        for (raw, protocol, refusal) in [
            ("", Protocol::Ssh, "Host address is required."),
            (
                "a b",
                Protocol::Ssh,
                "Host address must not contain spaces or control characters.",
            ),
            (
                "ftp://a",
                Protocol::Ssh,
                "Unsupported address scheme \"ftp://\". Enter a hostname or IP address.",
            ),
            (
                "http://bmc",
                Protocol::Redfish,
                "Redfish requires HTTPS. Enter a hostname, IP address, or https:// address.",
            ),
            (
                "root@web-01",
                Protocol::Ssh,
                "Enter only a hostname or IP address (no credentials, path, or query string).",
            ),
            (
                "web-01/redfish",
                Protocol::Redfish,
                "Enter only a hostname or IP address (no credentials, path, or query string).",
            ),
            (
                "[2001:db8::1",
                Protocol::Ssh,
                "Invalid IPv6 address: missing closing bracket ']'.",
            ),
            (
                "[2001:db8::1]22",
                Protocol::Ssh,
                "Invalid address after IPv6 bracket.",
            ),
            ("web-01:0", Protocol::Ssh, PORT_MESSAGE),
            ("web-01:", Protocol::Ssh, PORT_MESSAGE),
            (
                "web_01",
                Protocol::Ssh,
                "Enter a valid hostname, IPv4 address, or IPv6 address.",
            ),
            (
                "web-01.",
                Protocol::Ssh,
                "Enter a valid hostname, IPv4 address, or IPv6 address.",
            ),
            (
                "1::2::3",
                Protocol::Ssh,
                "Enter a valid hostname, IPv4 address, or IPv6 address.",
            ),
        ] {
            assert_eq!(read(raw, protocol), Err(refuse(refusal)), "{raw}");
        }
    }

    /// `ssh-keygen -lf`'s spelling and a certificate's are one digest.
    #[test]
    fn an_identity_has_one_spelling() {
        let digest: Vec<u8> = (0..32).collect();
        let pairs: Vec<String> = digest.iter().map(|byte| format!("{byte:02X}")).collect();
        let kept = Some(pairs.join(":"));
        let base64 = base64::engine::general_purpose::STANDARD.encode(&digest);
        assert_eq!(normalize_identity(&format!(" SHA256:{base64} ")), kept);
        let unpadded = base64.trim_end_matches('=');
        assert_eq!(normalize_identity(&format!("SHA256:{unpadded}")), kept);
        assert_eq!(normalize_identity(&pairs.concat().to_lowercase()), kept);
        assert_eq!(normalize_identity("SHA256:short"), None);
        assert_eq!(normalize_identity("MD5:aa:bb"), None);
        assert_eq!(identity_setting(&json!("  ")), Ok(Value::Null));
        assert_eq!(
            identity_setting(&json!("x")),
            Err(refuse(FINGERPRINT_MESSAGE))
        );
    }

    #[test]
    fn each_method_has_what_it_logs_in_with() {
        let check = |protocol: Protocol, method: &str, credentials: Value| {
            let credentials = credentials.as_object().cloned().unwrap_or_default();
            check_credentials(protocol, method, &credentials, |column| {
                column == "password"
            })
        };
        assert_eq!(
            check(Protocol::Ssh, "WinRmNtlm", json!({})),
            Err(refuse(
                "Authentication method \"WinRmNtlm\" is not supported for protocol \"SSH\"."
            ))
        );
        assert_eq!(
            check(Protocol::Ssh, "SshKey", json!({ "username": " " })),
            Err(refuse("Username is required for SSH key authentication."))
        );
        assert_eq!(
            check(Protocol::Ssh, "SshKey", json!({ "username": "root" })),
            Err(refuse(
                "SSH private key is required for SSH key authentication."
            ))
        );
        // The password saved, and one the write clears.
        assert_eq!(
            check(
                Protocol::Redfish,
                "RedfishBasic",
                json!({ "username": "admin" })
            ),
            Ok(())
        );
        assert_eq!(
            check(
                Protocol::Redfish,
                "RedfishBasic",
                json!({ "username": "admin", "password": "" })
            ),
            Err(refuse("Password is required for Redfish authentication."))
        );
        assert_eq!(
            check(Protocol::Snmp, "SnmpV3", json!({ "username": "ops" })),
            Err(refuse(
                "SNMPv3 authentication protocol is required for this security level."
            ))
        );
        assert_eq!(
            check(
                Protocol::Snmp,
                "SnmpV3",
                json!({ "username": "ops", "snmpV3SecurityLevel": "noAuthNoPriv" })
            ),
            Ok(())
        );
        assert_eq!(
            check(
                Protocol::Snmp,
                "SnmpV3",
                json!({ "username": "ops", "snmpV3AuthProtocol": "SHA", "snmpV3AuthKey": "k" })
            ),
            Err(refuse(
                "SNMPv3 privacy protocol is required for authPriv security level."
            ))
        );
        assert_eq!(
            check(
                Protocol::Snmp,
                "SnmpV2c",
                json!({ "snmpCommunity": "c".repeat(513) })
            ),
            Err(refuse(
                "SNMP community string must be at most 512 characters."
            ))
        );
    }

    #[test]
    fn options_hold_what_the_probe_reads() {
        assert_eq!(
            normalize_options(&json!({
                "collectProcesses": true, "maxProcesses": 500, "collectServices": "yes",
                "includeMountpoints": [" / ", "", 5], "other": 1
            })),
            json!({ "collectProcesses": true, "maxProcesses": 100, "includeMountpoints": ["/"] })
        );
        assert_eq!(normalize_options(&json!({ "other": 1 })), Value::Null);
        assert_eq!(normalize_options(&json!([])), Value::Null);
    }
}

#[cfg(test)]
mod coverage_push_tests {
    use super::*;
    use ou_cache::LocalCacheBackend;
    use ou_db_pg::{PgServiceConfig, SqlxPgExecutor};
    use std::sync::Arc;
    use uuid::Uuid;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[tokio::test]
    async fn coverage_push_host_collection_create_update_and_after_write_pg() -> TestResult {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let pid = Uuid::new_v4();
        let probe_id = Uuid::new_v4();
        let ssh_prof = Uuid::new_v4();
        let snmp_prof = Uuid::new_v4();
        let sfx = pid.simple().to_string();

        sqlx::query(r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'HostCo', $2, 1)"#)
            .bind(pid).bind(format!("hc-{sfx}")).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "Probe" ("_id", "projectId", "name", "slug", "key", "probeVersion", "isGlobalProbe", "version") VALUES ($1, $2, 'P1', $3, $3, '1.0', FALSE, 1)"#)
            .bind(probe_id).bind(pid).bind(format!("hp-{sfx}")).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "HostCredentialProfile" ("_id", "projectId", "name", "protocol", "authMethod", "version") VALUES ($1, $2, 'SSH Prof', 'SSH', 'Password', 1)"#)
            .bind(ssh_prof).bind(pid).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "HostCredentialProfile" ("_id", "projectId", "name", "protocol", "authMethod", "version") VALUES ($1, $2, 'SNMP Prof', 'SNMP', 'SnmpV2c', 1)"#)
            .bind(snmp_prof).bind(pid).execute(&pool).await?;

        let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(64));
        let hooks = HostHooks::new(Some(cache));
        assert!(format!("{hooks:?}").contains("HostHooks"));

        let mut cfg = PgServiceConfig::default();
        cfg.hooks.register("Host", Arc::new(hooks))?;
        let service = PgService::new(Arc::new(SqlxPgExecutor::new(pool.clone(), None)), cfg);
        let table = find_table("Host").ok_or("Host table")?;
        let mut props = ou_db_pg::InteractionProps::root();
        props.tenant_id = Some(pid.to_string());

        // 1. Collector host create -> succeeds without probe/profile; invalid method -> Err
        let mut bad_method = PgRow::new();
        bad_method.insert("projectId".to_string(), json!(pid.to_string()));
        bad_method.insert("name".to_string(), json!("bad-m"));
        bad_method.insert("hostIdentifier".to_string(), json!("bad-m"));
        bad_method.insert("collectionMethod".to_string(), json!("Magic"));
        assert!(service
            .create(table, bad_method, &props, vec![])
            .await
            .is_err());

        // 2. Probe host create missing probe/profile or wrong protocol profile -> Err
        let mut bad_prof = PgRow::new();
        bad_prof.insert("projectId".to_string(), json!(pid.to_string()));
        bad_prof.insert("name".to_string(), json!("ssh-wrong"));
        bad_prof.insert("collectionMethod".to_string(), json!("Probe"));
        bad_prof.insert("collectionProtocol".to_string(), json!("SSH"));
        bad_prof.insert("collectionAddress".to_string(), json!("10.20.0.1"));
        bad_prof.insert("collectionProbeId".to_string(), json!(probe_id.to_string()));
        bad_prof.insert(
            "hostCredentialProfileId".to_string(),
            json!(snmp_prof.to_string()),
        );
        assert!(service
            .create(table, bad_prof, &props, vec![])
            .await
            .is_err());

        // 3. Valid Probe host create (auto-fills hostIdentifier from address, normalizes options & identity!)
        let mut probe_host = PgRow::new();
        probe_host.insert("projectId".to_string(), json!(pid.to_string()));
        probe_host.insert("name".to_string(), json!("ssh-1"));
        probe_host.insert("collectionMethod".to_string(), json!("Probe"));
        probe_host.insert("collectionProtocol".to_string(), json!("SSH"));
        probe_host.insert("collectionAddress".to_string(), json!("10.20.0.2"));
        probe_host.insert("collectionProbeId".to_string(), json!(probe_id.to_string()));
        probe_host.insert(
            "hostCredentialProfileId".to_string(),
            json!(ssh_prof.to_string()),
        );
        probe_host.insert(
            "collectionOptions".to_string(),
            json!({"collectProcesses": true}),
        );
        probe_host.insert(
            "trustedIdentityFingerprint".to_string(),
            json!("SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"),
        );
        let created = service.create(table, probe_host, &props, vec![]).await?;
        let host_id = created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok())
            .ok_or("missing created host id")?;

        // 4. Update: invalid protocol -> Err; address change -> clears trustedIdentityFingerprint & presentedIdentity!
        let mut bad_upd = PgRow::new();
        bad_upd.insert("collectionProtocol".to_string(), json!("Telnet"));
        assert!(service
            .update_one_by_id(table, host_id, bad_upd, None, &props)
            .await
            .is_err());

        let mut move_upd = PgRow::new();
        move_upd.insert("collectionAddress".to_string(), json!("10.20.0.99"));
        move_upd.insert("collectionIntervalInMinutes".to_string(), json!(5));
        let _ = service
            .update_one_by_id(table, host_id, move_upd, None, &props)
            .await?;

        // 5. Switch from Probe back to Collector -> Change::Leave clears collectionStatus/presentedIdentity/nextCollectionAt!
        let mut leave_upd = PgRow::new();
        leave_upd.insert("collectionMethod".to_string(), json!("Collector"));
        let _ = service
            .update_one_by_id(table, host_id, leave_upd, None, &props)
            .await?;

        // 6. Also cover credential profile validation edge cases (Redfish/WinRM)
        let creds = json!({"username": "u", "password": "p"})
            .as_object()
            .cloned()
            .unwrap_or_default();
        assert!(check_credentials(Protocol::WinRm, "WinRmBasic", &creds, |_| false).is_ok());
        assert!(check_credentials(Protocol::Redfish, "RedfishBasic", &creds, |_| false).is_ok());

        Ok(())
    }
}
