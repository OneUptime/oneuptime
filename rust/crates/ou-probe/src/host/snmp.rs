//! Read-only SNMP (v2c / v3) agentless host collector
//! (`packages/Probe/Utils/Host/SnmpHostCollector.ts` at `9d77202ce4e`).
//!
//! Polls standard HOST-RESOURCES-MIB, UCD-SNMP-MIB (when available),
//! SNMPv2-MIB, and IF-MIB OIDs via `ou-probe`'s native SNMPv2c/v3 engine and
//! emits standard OpenTelemetry host metrics via [`build_host_otlp_metrics`].

use crate::host::otlp::{
    build_host_otlp_metrics, HostCpuUtilizationSnapshot, HostFilesystemSnapshot,
    HostLoadAverageSnapshot, HostMemorySnapshot, HostMetricsSnapshot, HostNetworkInterfaceSnapshot,
    HostSwapSnapshot,
};
use crate::host::ssh::{compute_cpu_utilization_from_counters, RawCpuCounters};
use crate::host::types::{
    HostCollectionCredentials, HostCollectionErrorCode, HostCollectionJob, HostCollectionOptions,
    HostCollectionProtocol, HostCollectionReport, HostCollectionSummary, HostConnectionTestJob,
    HostConnectionTestReport, HostCredentialAuthMethod,
};
use crate::monitors::snmp::{
    parse_snmp_v3_auth_protocol, parse_snmp_v3_priv_protocol, parse_snmp_v3_security_level,
    SnmpPollConfig, SnmpSession, SnmpV3AuthProtocol, SnmpV3PollAuth, SnmpV3PrivProtocol, SnmpValue,
    SnmpVarbind, SnmpVersion,
};
use crate::wire::SnmpSecurityLevel;
use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use parking_lot::Mutex;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

const SNMP_REQUEST_TIMEOUT: Duration = Duration::from_secs(6);
const SNMP_WALK_MAX_OIDS: usize = 1_500;
const MAX_CACHED_SNMP_HOSTS: usize = 2_000;
const MAX_DELTA_AGE_MS: i64 = 15 * 60 * 1000;

// SNMPv2-MIB system scalars
const OID_SYS_DESCR: &str = "1.3.6.1.2.1.1.1.0";
const OID_SYS_UPTIME: &str = "1.3.6.1.2.1.1.3.0";
const OID_SYS_NAME: &str = "1.3.6.1.2.1.1.5.0";

// HOST-RESOURCES-MIB scalars & tables
const OID_HR_SYSTEM_UPTIME: &str = "1.3.6.1.2.1.25.1.1.0";
const OID_HR_SYSTEM_PROCESSES: &str = "1.3.6.1.2.1.25.1.6.0";
const OID_HR_STORAGE_TABLE: &str = "1.3.6.1.2.1.25.2.3.1";
const OID_HR_PROCESSOR_LOAD: &str = "1.3.6.1.2.1.25.3.3.1.2";

// hrStorageTypes
const STORAGE_TYPE_RAM: &str = "1.3.6.1.2.1.25.2.1.2";
const STORAGE_TYPE_VIRTUAL_MEM: &str = "1.3.6.1.2.1.25.2.1.3";
const STORAGE_TYPE_FIXED_DISK: &str = "1.3.6.1.2.1.25.2.1.4";

// UCD-SNMP-MIB (optional: Linux/BSD net-snmpd)
const OID_UCD_MEM_TOTAL_SWAP: &str = "1.3.6.1.4.1.2021.4.3.0";
const OID_UCD_MEM_AVAIL_SWAP: &str = "1.3.6.1.4.1.2021.4.4.0";
const OID_UCD_MEM_TOTAL_REAL: &str = "1.3.6.1.4.1.2021.4.5.0";
const OID_UCD_MEM_AVAIL_REAL: &str = "1.3.6.1.4.1.2021.4.6.0";
const OID_UCD_MEM_BUFFER: &str = "1.3.6.1.4.1.2021.4.14.0";
const OID_UCD_MEM_CACHED: &str = "1.3.6.1.4.1.2021.4.15.0";

const OID_UCD_LOAD_1M: &str = "1.3.6.1.4.1.2021.10.1.3.1";
const OID_UCD_LOAD_5M: &str = "1.3.6.1.4.1.2021.10.1.3.2";
const OID_UCD_LOAD_15M: &str = "1.3.6.1.4.1.2021.10.1.3.3";

const OID_UCD_CPU_RAW_USER: &str = "1.3.6.1.4.1.2021.11.50.0";
const OID_UCD_CPU_RAW_NICE: &str = "1.3.6.1.4.1.2021.11.51.0";
const OID_UCD_CPU_RAW_SYSTEM: &str = "1.3.6.1.4.1.2021.11.52.0";
const OID_UCD_CPU_RAW_IDLE: &str = "1.3.6.1.4.1.2021.11.53.0";
const OID_UCD_CPU_RAW_WAIT: &str = "1.3.6.1.4.1.2021.11.54.0";
const OID_UCD_CPU_RAW_IRQ: &str = "1.3.6.1.4.1.2021.11.56.0";
const OID_UCD_CPU_RAW_SOFTIRQ: &str = "1.3.6.1.4.1.2021.11.61.0";
const OID_UCD_CPU_RAW_STEAL: &str = "1.3.6.1.4.1.2021.11.64.0";

// IF-MIB
const OID_IF_DESCR: &str = "1.3.6.1.2.1.2.2.1.2";
const OID_IF_TYPE: &str = "1.3.6.1.2.1.2.2.1.3";
const OID_IF_IN_OCTETS: &str = "1.3.6.1.2.1.2.2.1.10";
const OID_IF_OUT_OCTETS: &str = "1.3.6.1.2.1.2.2.1.16";
const OID_IF_X_NAME: &str = "1.3.6.1.2.1.31.1.1.1.1";
const OID_IF_X_HC_IN_OCTETS: &str = "1.3.6.1.2.1.31.1.1.1.6";
const OID_IF_X_HC_OUT_OCTETS: &str = "1.3.6.1.2.1.31.1.1.1.10";

const PSEUDO_MOUNT_PREFIXES: &[&str] = &[
    "/proc",
    "/sys",
    "/dev",
    "/run",
    "/snap/",
    "/var/lib/docker/overlay2/",
    "/var/lib/containerd/",
];

#[derive(Debug, Clone)]
struct SnmpHostCacheEntry {
    collected_at_ms: i64,
    cpu_counters: Option<RawCpuCounters>,
    counter_start_time_ms: i64,
}

/// Bounded FIFO delta cache for SNMP host collections (`MAX_CACHED_SNMP_HOSTS = 2000`).
#[derive(Debug, Default, Clone)]
pub struct SnmpHostCache {
    inner: Arc<Mutex<SnmpHostCacheInner>>,
}

#[derive(Debug, Default)]
struct SnmpHostCacheInner {
    entries: HashMap<String, SnmpHostCacheEntry>,
    order: VecDeque<String>,
}

impl SnmpHostCache {
    /// Clears all cached SNMP host samples.
    pub fn clear(&self) {
        let mut guard = self.inner.lock();
        guard.entries.clear();
        guard.order.clear();
    }

    fn get(&self, host_id: &str) -> Option<SnmpHostCacheEntry> {
        self.inner.lock().entries.get(host_id).cloned()
    }

    fn set(&self, host_id: String, entry: SnmpHostCacheEntry) {
        let mut guard = self.inner.lock();
        if !guard.entries.contains_key(&host_id) {
            while guard.entries.len() >= MAX_CACHED_SNMP_HOSTS {
                if let Some(oldest) = guard.order.pop_front() {
                    guard.entries.remove(&oldest);
                } else {
                    break;
                }
            }
            guard.order.push_back(host_id.clone());
        }
        guard.entries.insert(host_id, entry);
    }
}

/// Abstract SNMP host client (live UDP `SnmpSession` in production, mockable in tests).
#[async_trait]
pub trait SnmpHostClient: Send + Sync + std::fmt::Debug {
    /// Fetches a batch of scalar OIDs.
    async fn get_scalars(
        &self,
        oids: &[String],
    ) -> Result<BTreeMap<String, SnmpVarbind>, (String, bool)>;
    /// Walks an OID subtree returning varbinds strictly under `root_oid`.
    async fn walk_subtree(&self, root_oid: &str) -> Result<Vec<SnmpVarbind>, (String, bool)>;
}

/// Live SNMPv2c/v3 host client backed by [`SnmpSession`].
#[derive(Debug)]
pub struct LiveSnmpHostClient {
    session: tokio::sync::Mutex<SnmpSession>,
}

impl LiveSnmpHostClient {
    /// Resolves `address:port` and builds an authenticated [`SnmpSession`].
    pub async fn connect(
        address: &str,
        port: u16,
        credentials: &HostCollectionCredentials,
    ) -> Result<Self, (String, bool)> {
        let clean_host = address
            .trim()
            .trim_start_matches('[')
            .trim_end_matches(']')
            .trim();
        let pinned_ips = crate::host::tls::resolve_pinned_addresses(clean_host, port)
            .await
            .map_err(|err| (err.to_string(), false))?;
        let ip = pinned_ips.first().copied().ok_or_else(|| {
            (
                format!("Host collection target '{clean_host}' resolved to no addresses."),
                false,
            )
        })?;
        let target = SocketAddr::new(ip, port);

        let config =
            build_snmp_poll_config(clean_host, port, credentials).map_err(|msg| (msg, false))?;
        let session = SnmpSession::from_config(target, &config).map_err(|msg| (msg, false))?;
        Ok(Self {
            session: tokio::sync::Mutex::new(session),
        })
    }
}

fn build_snmp_poll_config(
    hostname: &str,
    port: u16,
    credentials: &HostCollectionCredentials,
) -> Result<SnmpPollConfig, String> {
    let mut cfg = SnmpPollConfig {
        hostname: hostname.to_string(),
        port,
        version: SnmpVersion::V2c,
        community: String::new(),
        v3_auth: None,
        config_error: None,
        oids: Vec::new(),
        timeout: SNMP_REQUEST_TIMEOUT,
        retries: 1,
        monitor_interfaces: false,
        collect_transceivers: false,
        collect_endpoints: false,
        tables: Vec::new(),
        read_system_info: false,
        get_chunk_size: 20,
        inventory_cache_key: None,
    };

    if credentials.auth_method == HostCredentialAuthMethod::SnmpV3 {
        let username = credentials
            .username
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "SNMPv3 requires a username.".to_string())?;
        let security_level = credentials
            .snmp_v3_security_level
            .as_deref()
            .and_then(|s| parse_snmp_v3_security_level(s).ok())
            .unwrap_or(SnmpSecurityLevel::AuthPriv);
        let auth_protocol = if security_level != SnmpSecurityLevel::NoAuthNoPriv {
            Some(
                credentials
                    .snmp_v3_auth_protocol
                    .as_deref()
                    .and_then(|s| parse_snmp_v3_auth_protocol(s).ok())
                    .unwrap_or(SnmpV3AuthProtocol::Sha1),
            )
        } else {
            None
        };
        let priv_protocol = if security_level == SnmpSecurityLevel::AuthPriv {
            Some(
                credentials
                    .snmp_v3_priv_protocol
                    .as_deref()
                    .and_then(|s| parse_snmp_v3_priv_protocol(s).ok())
                    .unwrap_or(SnmpV3PrivProtocol::Aes128),
            )
        } else {
            None
        };
        cfg.version = SnmpVersion::V3;
        cfg.v3_auth = Some(SnmpV3PollAuth {
            username: username.to_string(),
            security_level,
            auth_protocol,
            auth_key: credentials.snmp_v3_auth_key.clone(),
            priv_protocol,
            priv_key: credentials.snmp_v3_priv_key.clone(),
            context_name: String::new(),
            engine_id: Vec::new(),
        });
    } else {
        let community = credentials
            .snmp_community
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "SNMPv2c requires a community string.".to_string())?;
        cfg.version = SnmpVersion::V2c;
        cfg.community = community.to_string();
    }

    Ok(cfg)
}

#[async_trait]
impl SnmpHostClient for LiveSnmpHostClient {
    async fn get_scalars(
        &self,
        oids: &[String],
    ) -> Result<BTreeMap<String, SnmpVarbind>, (String, bool)> {
        let mut session = self.session.lock().await;
        let vbs = session.get_scalars(oids, SNMP_REQUEST_TIMEOUT).await?;
        let mut map = BTreeMap::new();
        for vb in vbs {
            let oid = vb.oid.trim_start_matches('.').to_string();
            map.insert(oid, vb);
        }
        Ok(map)
    }

    async fn walk_subtree(&self, root_oid: &str) -> Result<Vec<SnmpVarbind>, (String, bool)> {
        let mut session = self.session.lock().await;
        session
            .walk_subtree(root_oid, SNMP_WALK_MAX_OIDS, SNMP_REQUEST_TIMEOUT, 20)
            .await
    }
}

fn varbind_to_string(vb: Option<&SnmpVarbind>) -> Option<String> {
    let vb = vb?;
    match &vb.value {
        SnmpValue::OctetString(bytes) => {
            let decoded = String::from_utf8_lossy(bytes);
            let s = ou_wire::strip_nul(&decoded);
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        }
        SnmpValue::ObjectIdentifier(oid) => Some(oid.trim_start_matches('.').to_string()),
        SnmpValue::Integer(v) => Some(v.to_string()),
        SnmpValue::Counter32(v) | SnmpValue::Gauge32(v) | SnmpValue::TimeTicks(v) => {
            Some(v.to_string())
        }
        SnmpValue::Counter64(v) => Some(v.to_string()),
        SnmpValue::IpAddress(ip) => Some(ip.to_string()),
        _ => None,
    }
}

fn varbind_to_f64(vb: Option<&SnmpVarbind>) -> Option<f64> {
    let vb = vb?;
    match &vb.value {
        SnmpValue::Integer(v) => Some(*v as f64),
        SnmpValue::Counter32(v) | SnmpValue::Gauge32(v) | SnmpValue::TimeTicks(v) => {
            Some(f64::from(*v))
        }
        SnmpValue::Counter64(v) => Some(*v as f64),
        SnmpValue::OctetString(bytes) => {
            let s = String::from_utf8_lossy(bytes);
            s.trim().parse::<f64>().ok().filter(|n| n.is_finite())
        }
        _ => None,
    }
}

/// Infers OS type and optional CPU architecture from `sysDescr` (`inferOsFromSysDescr`).
pub fn infer_os_from_sys_descr(sys_descr: Option<&str>) -> (String, Option<String>) {
    let raw = sys_descr.unwrap_or("");
    let lower = raw.to_ascii_lowercase();
    let os_type = if lower.contains("windows") {
        "windows"
    } else if lower.contains("freebsd") {
        "freebsd"
    } else if lower.contains("openbsd") {
        "openbsd"
    } else if lower.contains("darwin") || lower.contains("macos") {
        "darwin"
    } else if lower.contains("sunos") || lower.contains("solaris") {
        "solaris"
    } else if lower.contains("aix") {
        "aix"
    } else {
        "linux"
    };

    let has_word = |needle: &str| {
        lower
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .any(|tok| tok == needle)
    };
    let arch = if has_word("x86_64") || has_word("amd64") || has_word("x64") {
        Some("x86_64".to_string())
    } else if has_word("aarch64") || has_word("arm64") {
        Some("arm64".to_string())
    } else {
        None
    };

    (os_type.to_string(), arch)
}

/// Classifies an SNMP error message into [`HostCollectionErrorCode`] (`classifySnmpError`).
pub fn classify_snmp_error(msg: &str, is_timeout: bool) -> (HostCollectionErrorCode, String) {
    let lower = msg.to_ascii_lowercase();
    // Both quote the host's name, which may hold any of the words below.
    let is_of_its_name =
        lower.starts_with("could not resolve") || lower.starts_with("timed out resolving");
    let says_credentials = lower.contains("usm")
        || lower.contains("authentication")
        || lower.contains("authorization")
        || lower.contains("unknown user")
        || lower.contains("wrong digest")
        || lower.contains("decryption")
        || lower.contains("requires a username")
        || lower.contains("requires a community");
    if says_credentials && !is_of_its_name {
        return (
            HostCollectionErrorCode::AuthenticationFailed,
            format!("SNMPv3 authentication failed: {msg}"),
        );
    }
    let says_timeout = lower.contains("timed out") || lower.contains("timeout");
    if is_timeout || (says_timeout && !is_of_its_name) {
        return (
            HostCollectionErrorCode::Timeout,
            format!(
                "SNMP request timed out (check host reachability, UDP port, and SNMP community/credentials): {msg}"
            ),
        );
    }
    if is_of_its_name
        || lower.contains("enotfound")
        || lower.contains("unreachable")
        || lower.contains("refused")
    {
        return (
            HostCollectionErrorCode::Unreachable,
            format!("Could not reach SNMP host: {msg}"),
        );
    }
    (HostCollectionErrorCode::ProtocolError, msg.to_string())
}

/// Raw varbinds collected from SNMPv2-MIB, HOST-RESOURCES-MIB, UCD-SNMP-MIB, and IF-MIB.
#[derive(Debug, Default)]
pub struct SnmpRawPollData {
    /// Merged core + UCD scalar varbinds keyed by OID string.
    pub scalars: BTreeMap<String, SnmpVarbind>,
    /// `hrProcessorLoad` subtree.
    pub hr_processor_load: Vec<SnmpVarbind>,
    /// `hrStorageTable` subtree.
    pub hr_storage: Vec<SnmpVarbind>,
    /// `ifDescr` subtree.
    pub if_descr: Vec<SnmpVarbind>,
    /// `ifType` subtree.
    pub if_type: Vec<SnmpVarbind>,
    /// `ifInOctets` subtree.
    pub if_in_octets: Vec<SnmpVarbind>,
    /// `ifOutOctets` subtree.
    pub if_out_octets: Vec<SnmpVarbind>,
    /// `ifXName` subtree.
    pub if_x_name: Vec<SnmpVarbind>,
    /// `ifHCInOctets` subtree.
    pub if_x_hc_in_octets: Vec<SnmpVarbind>,
    /// `ifHCOutOctets` subtree.
    pub if_x_hc_out_octets: Vec<SnmpVarbind>,
}

fn index_by_suffix<'a>(
    varbinds: &'a [SnmpVarbind],
    prefix: &str,
) -> BTreeMap<String, &'a SnmpVarbind> {
    let mut map = BTreeMap::new();
    let dot_prefix = if prefix.ends_with('.') {
        prefix.to_string()
    } else {
        format!("{prefix}.")
    };
    for vb in varbinds {
        let oid = vb.oid.trim_start_matches('.');
        if let Some(suffix) = oid.strip_prefix(&dot_prefix) {
            map.insert(suffix.to_string(), vb);
        }
    }
    map
}

/// Converts raw SNMP varbinds into [`HostMetricsSnapshot`], [`HostCollectionSummary`],
/// and optional raw UCD CPU counters (`buildSnmpHostSnapshot`).
pub fn build_snmp_host_snapshot(
    raw: &SnmpRawPollData,
    host_identifier: &str,
    collected_at_ms: i64,
    previous_cpu_counters: Option<RawCpuCounters>,
    counter_start_time_ms: Option<i64>,
    options: &HostCollectionOptions,
) -> (
    HostMetricsSnapshot,
    HostCollectionSummary,
    Option<RawCpuCounters>,
) {
    let start_time_ms = counter_start_time_ms.unwrap_or(collected_at_ms);

    let sys_descr = varbind_to_string(raw.scalars.get(OID_SYS_DESCR));
    let sys_name = varbind_to_string(raw.scalars.get(OID_SYS_NAME));
    let (os_type, arch) = infer_os_from_sys_descr(sys_descr.as_deref());

    // Prefer hrSystemUptime (OS uptime) over sysUpTime (snmpd uptime).
    let uptime_ticks = varbind_to_f64(raw.scalars.get(OID_HR_SYSTEM_UPTIME))
        .or_else(|| varbind_to_f64(raw.scalars.get(OID_SYS_UPTIME)));
    let uptime_seconds = uptime_ticks.map(|t| (t / 100.0).floor());

    // Processor count + hrProcessorLoad fallback
    let processor_loads: Vec<f64> = raw
        .hr_processor_load
        .iter()
        .filter_map(|vb| varbind_to_f64(Some(vb)))
        .filter(|load| (0.0..=100.0).contains(load))
        .collect();
    let cpu_cores = (!processor_loads.is_empty()).then_some(processor_loads.len() as f64);

    let (cpu_utilization, raw_cpu_counters) =
        extract_snmp_cpu_utilization(raw, &processor_loads, previous_cpu_counters);
    let (memory, swap, filesystems) = extract_snmp_memory_swap_and_filesystems(raw, options);

    // Load average (UCD-SNMP)
    let load_average = varbind_to_f64(raw.scalars.get(OID_UCD_LOAD_1M))
        .filter(|v| *v >= 0.0)
        .map(|m1| HostLoadAverageSnapshot {
            m1,
            m5: varbind_to_f64(raw.scalars.get(OID_UCD_LOAD_5M)).filter(|v| *v >= 0.0),
            m15: varbind_to_f64(raw.scalars.get(OID_UCD_LOAD_15M)).filter(|v| *v >= 0.0),
        });

    // Process count (HOST-RESOURCES-MIB)
    let mut process_counts_by_status = BTreeMap::new();
    if let Some(procs) =
        varbind_to_f64(raw.scalars.get(OID_HR_SYSTEM_PROCESSES)).filter(|v| *v > 0.0)
    {
        process_counts_by_status.insert("running".to_string(), procs.round() as u64);
    }

    let network_interfaces = extract_snmp_network_interfaces(raw, start_time_ms);

    let cpu_percent = cpu_utilization
        .as_ref()
        .map(|c| ((c.user + c.system) * 1000.0).round() / 10.0);
    let (total_memory_bytes, memory_percent) = match &memory {
        Some(m) if m.total_bytes > 0.0 => (
            Some(m.total_bytes.round() as u64),
            Some(((m.used_bytes / m.total_bytes) * 1000.0).round() / 10.0),
        ),
        _ => (None, None),
    };

    let summary = HostCollectionSummary {
        hostname: sys_name,
        os_type: Some(os_type.clone()),
        os_description: sys_descr.clone(),
        arch: arch.clone(),
        cpu_cores: cpu_cores.map(|c| c as u64),
        cpu_percent,
        memory_percent,
        total_memory_bytes,
        filesystem_count: Some(filesystems.len()),
        ..HostCollectionSummary::default()
    };

    let snapshot = HostMetricsSnapshot {
        host_identifier: host_identifier.to_string(),
        collected_at_ms,
        protocol: HostCollectionProtocol::Snmp,
        os_type: Some(os_type),
        os_description: sys_descr,
        os_version: None,
        arch,
        ip_addresses: Vec::new(),
        cpu_cores,
        cpu_utilization,
        memory,
        swap,
        load_average,
        uptime_seconds,
        filesystems,
        network_interfaces,
        disks: Vec::new(),
        process_counts_by_status,
        processes: Vec::new(),
        systemd_units: Vec::new(),
        windows_services: Vec::new(),
        hardware_metrics: Vec::new(),
        extra_resource_attributes: BTreeMap::new(),
    };

    (snapshot, summary, raw_cpu_counters)
}

fn extract_snmp_cpu_utilization(
    raw: &SnmpRawPollData,
    processor_loads: &[f64],
    previous_cpu_counters: Option<RawCpuCounters>,
) -> (Option<HostCpuUtilizationSnapshot>, Option<RawCpuCounters>) {
    // CPU utilization: prefer UCD-SNMP raw ticks, fallback to hrProcessorLoad average.
    let ucd_user = varbind_to_f64(raw.scalars.get(OID_UCD_CPU_RAW_USER));
    let ucd_idle = varbind_to_f64(raw.scalars.get(OID_UCD_CPU_RAW_IDLE));
    if let (Some(user), Some(idle)) = (ucd_user, ucd_idle) {
        let counters = RawCpuCounters {
            user,
            nice: varbind_to_f64(raw.scalars.get(OID_UCD_CPU_RAW_NICE)).unwrap_or(0.0),
            system: varbind_to_f64(raw.scalars.get(OID_UCD_CPU_RAW_SYSTEM)).unwrap_or(0.0),
            idle,
            iowait: varbind_to_f64(raw.scalars.get(OID_UCD_CPU_RAW_WAIT)).unwrap_or(0.0),
            irq: varbind_to_f64(raw.scalars.get(OID_UCD_CPU_RAW_IRQ)).unwrap_or(0.0),
            softirq: varbind_to_f64(raw.scalars.get(OID_UCD_CPU_RAW_SOFTIRQ)).unwrap_or(0.0),
            steal: varbind_to_f64(raw.scalars.get(OID_UCD_CPU_RAW_STEAL)).unwrap_or(0.0),
        };
        (
            compute_cpu_utilization_from_counters(counters, previous_cpu_counters),
            Some(counters),
        )
    } else if !processor_loads.is_empty() {
        let avg_pct = processor_loads.iter().sum::<f64>() / processor_loads.len() as f64;
        let busy = (avg_pct / 100.0).clamp(0.0, 1.0);
        (
            Some(HostCpuUtilizationSnapshot {
                user: busy,
                system: 0.0,
                idle: (1.0 - busy).max(0.0),
                wait: None,
                nice: None,
                steal: None,
                interrupt: None,
            }),
            None,
        )
    } else {
        (None, None)
    }
}

fn extract_snmp_memory_swap_and_filesystems(
    raw: &SnmpRawPollData,
    options: &HostCollectionOptions,
) -> (
    Option<HostMemorySnapshot>,
    Option<HostSwapSnapshot>,
    Vec<HostFilesystemSnapshot>,
) {
    // Parse hrStorageTable (RAM, Swap, FixedDisks)
    #[derive(Default)]
    struct StorageRow {
        row_type: Option<String>,
        descr: Option<String>,
        units: Option<f64>,
        size: Option<f64>,
        used: Option<f64>,
    }
    let mut storage_rows: BTreeMap<String, StorageRow> = BTreeMap::new();
    let storage_prefix = format!("{OID_HR_STORAGE_TABLE}.");
    for vb in &raw.hr_storage {
        let oid = vb.oid.trim_start_matches('.');
        let Some(tail) = oid.strip_prefix(&storage_prefix) else {
            continue;
        };
        let Some((col, idx)) = tail.split_once('.') else {
            continue;
        };
        if col.is_empty() || idx.is_empty() {
            continue;
        }
        let row = storage_rows.entry(idx.to_string()).or_default();
        match col {
            "2" => row.row_type = varbind_to_string(Some(vb)),
            "3" => row.descr = varbind_to_string(Some(vb)),
            "4" => row.units = varbind_to_f64(Some(vb)),
            "5" => row.size = varbind_to_f64(Some(vb)),
            "6" => row.used = varbind_to_f64(Some(vb)),
            _ => {}
        }
    }

    // Memory: prefer UCD-SNMP (buffers/cache breakdown), fallback to hrStorageRam.
    let mut memory: Option<HostMemorySnapshot> = None;
    let mut swap: Option<HostSwapSnapshot> = None;

    if let Some(ucd_total_kb) =
        varbind_to_f64(raw.scalars.get(OID_UCD_MEM_TOTAL_REAL)).filter(|v| *v > 0.0)
    {
        let free_kb = varbind_to_f64(raw.scalars.get(OID_UCD_MEM_AVAIL_REAL))
            .unwrap_or(0.0)
            .min(ucd_total_kb);
        let buffer_kb = varbind_to_f64(raw.scalars.get(OID_UCD_MEM_BUFFER)).unwrap_or(0.0);
        let cached_kb = varbind_to_f64(raw.scalars.get(OID_UCD_MEM_CACHED)).unwrap_or(0.0);
        let used_kb = (ucd_total_kb - free_kb - buffer_kb - cached_kb).max(0.0);
        memory = Some(HostMemorySnapshot {
            total_bytes: ucd_total_kb * 1024.0,
            used_bytes: used_kb * 1024.0,
            free_bytes: free_kb * 1024.0,
            inactive_bytes: None,
            buffered_bytes: Some(buffer_kb * 1024.0),
            cached_bytes: Some(cached_kb * 1024.0),
            slab_reclaimable_bytes: None,
            slab_unreclaimable_bytes: None,
        });
    }

    if let Some(ucd_swap_total_kb) =
        varbind_to_f64(raw.scalars.get(OID_UCD_MEM_TOTAL_SWAP)).filter(|v| *v > 0.0)
    {
        let free_kb = varbind_to_f64(raw.scalars.get(OID_UCD_MEM_AVAIL_SWAP))
            .unwrap_or(0.0)
            .min(ucd_swap_total_kb);
        swap = Some(HostSwapSnapshot {
            used_bytes: (ucd_swap_total_kb - free_kb).max(0.0) * 1024.0,
            free_bytes: free_kb * 1024.0,
            device: Some("swap".to_string()),
        });
    }

    let include_set: Option<HashSet<&str>> = options
        .include_mountpoints
        .as_ref()
        .filter(|v| !v.is_empty())
        .map(|v| v.iter().map(String::as_str).collect());
    let exclude_set: HashSet<&str> = options
        .exclude_mountpoints
        .as_ref()
        .map(|v| v.iter().map(String::as_str).collect())
        .unwrap_or_default();

    let mut filesystems = Vec::new();
    let mut seen_mounts: HashSet<String> = HashSet::new();

    for row in storage_rows.values() {
        let units = row.units.unwrap_or(0.0);
        let size = row.size.unwrap_or(0.0);
        let used = row.used.unwrap_or(0.0);
        if units <= 0.0 || size <= 0.0 {
            continue;
        }
        let total_bytes = units * size;
        let used_bytes = (units * used).max(0.0).min(total_bytes);
        let free_bytes = (total_bytes - used_bytes).max(0.0);

        if row.row_type.as_deref() == Some(STORAGE_TYPE_RAM) && memory.is_none() {
            memory = Some(HostMemorySnapshot {
                total_bytes,
                used_bytes,
                free_bytes,
                inactive_bytes: None,
                cached_bytes: None,
                buffered_bytes: None,
                slab_reclaimable_bytes: None,
                slab_unreclaimable_bytes: None,
            });
            continue;
        }

        if row.row_type.as_deref() == Some(STORAGE_TYPE_VIRTUAL_MEM) && swap.is_none() {
            let descr = row.descr.as_deref().unwrap_or("");
            let descr_lower = descr.to_ascii_lowercase();
            if descr_lower.contains("swap") || descr_lower.contains("virtual") {
                swap = Some(HostSwapSnapshot {
                    used_bytes,
                    free_bytes,
                    device: Some(if descr.is_empty() {
                        "swap".to_string()
                    } else {
                        descr.to_string()
                    }),
                });
            }
            continue;
        }

        if row.row_type.as_deref() == Some(STORAGE_TYPE_FIXED_DISK) {
            let Some(mountpoint) = row
                .descr
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            if seen_mounts.contains(mountpoint) || exclude_set.contains(mountpoint) {
                continue;
            }
            if include_set
                .as_ref()
                .is_some_and(|inc| !inc.contains(mountpoint))
            {
                continue;
            }
            if include_set.is_none()
                && PSEUDO_MOUNT_PREFIXES
                    .iter()
                    .any(|p| mountpoint == *p || mountpoint.starts_with(p))
            {
                continue;
            }
            seen_mounts.insert(mountpoint.to_string());
            filesystems.push(HostFilesystemSnapshot {
                mountpoint: mountpoint.to_string(),
                device: mountpoint.to_string(),
                fs_type: None,
                total_bytes,
                used_bytes,
                free_bytes,
                inodes_used: None,
                inodes_free: None,
            });
        }
    }

    (memory, swap, filesystems)
}

fn extract_snmp_network_interfaces(
    raw: &SnmpRawPollData,
    start_time_ms: i64,
) -> Vec<HostNetworkInterfaceSnapshot> {
    // Network interfaces (IF-MIB, preferring 64-bit HC counters)
    let descr_by_idx = index_by_suffix(&raw.if_descr, OID_IF_DESCR);
    let type_by_idx = index_by_suffix(&raw.if_type, OID_IF_TYPE);
    let in32_by_idx = index_by_suffix(&raw.if_in_octets, OID_IF_IN_OCTETS);
    let out32_by_idx = index_by_suffix(&raw.if_out_octets, OID_IF_OUT_OCTETS);
    let x_name_by_idx = index_by_suffix(&raw.if_x_name, OID_IF_X_NAME);
    let hc_in_by_idx = index_by_suffix(&raw.if_x_hc_in_octets, OID_IF_X_HC_IN_OCTETS);
    let hc_out_by_idx = index_by_suffix(&raw.if_x_hc_out_octets, OID_IF_X_HC_OUT_OCTETS);

    let mut all_if_indexes: Vec<String> = descr_by_idx
        .keys()
        .chain(x_name_by_idx.keys())
        .cloned()
        .collect();
    all_if_indexes.sort();
    all_if_indexes.dedup();

    let mut network_interfaces = Vec::new();
    for idx in &all_if_indexes {
        if varbind_to_f64(type_by_idx.get(idx).copied()) == Some(24.0) {
            continue; // softwareLoopback
        }
        let Some(name) = varbind_to_string(x_name_by_idx.get(idx).copied())
            .or_else(|| varbind_to_string(descr_by_idx.get(idx).copied()))
            .filter(|n| !n.is_empty() && n != "lo" && !n.starts_with("veth"))
        else {
            continue;
        };
        let rx = varbind_to_f64(hc_in_by_idx.get(idx).copied())
            .or_else(|| varbind_to_f64(in32_by_idx.get(idx).copied()));
        let tx = varbind_to_f64(hc_out_by_idx.get(idx).copied())
            .or_else(|| varbind_to_f64(out32_by_idx.get(idx).copied()));
        let (Some(rx), Some(tx)) = (rx, tx) else {
            continue;
        };
        network_interfaces.push(HostNetworkInterfaceSnapshot {
            device: name,
            receive_bytes: rx,
            transmit_bytes: tx,
            start_time_ms: Some(start_time_ms),
        });
    }
    network_interfaces
}

async fn safe_walk(client: &dyn SnmpHostClient, root_oid: &str) -> Vec<SnmpVarbind> {
    client.walk_subtree(root_oid).await.unwrap_or_default()
}

async fn safe_get_scalars(
    client: &dyn SnmpHostClient,
    oids: &[&str],
) -> BTreeMap<String, SnmpVarbind> {
    let owned: Vec<String> = oids.iter().map(|s| (*s).to_string()).collect();
    client.get_scalars(&owned).await.unwrap_or_default()
}

/// Runs a full read-only SNMP host collection (`SnmpHostCollector.collect`).
pub async fn collect_snmp_host<F, Fut>(
    job: &HostCollectionJob,
    cache: &SnmpHostCache,
    now: &(dyn Fn() -> DateTime<Utc> + Send + Sync),
    create_client: F,
) -> HostCollectionReport
where
    F: FnOnce(&str, u16, &HostCollectionCredentials) -> Fut,
    Fut: std::future::Future<Output = Result<Arc<dyn SnmpHostClient>, (String, bool)>>,
{
    let started_at = now();
    let res = collect_snmp_inner(job, cache, now, create_client).await;
    let finished_at = now();
    let duration_ms =
        u64::try_from((finished_at - started_at).num_milliseconds().max(0)).unwrap_or(0);

    match res {
        Ok(report) => report,
        Err((msg, is_timeout)) => {
            let (error_code, error_message) = classify_snmp_error(&msg, is_timeout);
            HostCollectionReport {
                host_id: job.host_id.clone(),
                settings_version: job.settings_version,
                succeeded: false,
                collected_at: finished_at.to_rfc3339_opts(SecondsFormat::Millis, true),
                duration_ms,
                resource_metrics: None,
                summary: None,
                error_code: Some(error_code),
                error_message: Some(error_message),
                presented_identity: None,
            }
        }
    }
}

async fn collect_snmp_inner<F, Fut>(
    job: &HostCollectionJob,
    cache: &SnmpHostCache,
    now: &(dyn Fn() -> DateTime<Utc> + Send + Sync),
    create_client: F,
) -> Result<HostCollectionReport, (String, bool)>
where
    F: FnOnce(&str, u16, &HostCollectionCredentials) -> Fut,
    Fut: std::future::Future<Output = Result<Arc<dyn SnmpHostClient>, (String, bool)>>,
{
    let started_at = now();
    let client = create_client(&job.address, job.port, &job.credentials).await?;

    let core_oids: Vec<String> = [
        OID_SYS_DESCR,
        OID_SYS_UPTIME,
        OID_SYS_NAME,
        OID_HR_SYSTEM_UPTIME,
        OID_HR_SYSTEM_PROCESSES,
    ]
    .into_iter()
    .map(ToString::to_string)
    .collect();
    let mut merged_scalars = client.get_scalars(&core_oids).await?;

    let ucd_scalars = safe_get_scalars(
        client.as_ref(),
        &[
            OID_UCD_MEM_TOTAL_SWAP,
            OID_UCD_MEM_AVAIL_SWAP,
            OID_UCD_MEM_TOTAL_REAL,
            OID_UCD_MEM_AVAIL_REAL,
            OID_UCD_MEM_BUFFER,
            OID_UCD_MEM_CACHED,
            OID_UCD_LOAD_1M,
            OID_UCD_LOAD_5M,
            OID_UCD_LOAD_15M,
            OID_UCD_CPU_RAW_USER,
            OID_UCD_CPU_RAW_NICE,
            OID_UCD_CPU_RAW_SYSTEM,
            OID_UCD_CPU_RAW_IDLE,
            OID_UCD_CPU_RAW_WAIT,
            OID_UCD_CPU_RAW_IRQ,
            OID_UCD_CPU_RAW_SOFTIRQ,
            OID_UCD_CPU_RAW_STEAL,
        ],
    )
    .await;
    merged_scalars.extend(ucd_scalars);

    let hr_processor_load = safe_walk(client.as_ref(), OID_HR_PROCESSOR_LOAD).await;
    let hr_storage = safe_walk(client.as_ref(), OID_HR_STORAGE_TABLE).await;
    let if_descr = safe_walk(client.as_ref(), OID_IF_DESCR).await;
    let if_type = safe_walk(client.as_ref(), OID_IF_TYPE).await;
    let if_in_octets = safe_walk(client.as_ref(), OID_IF_IN_OCTETS).await;
    let if_out_octets = safe_walk(client.as_ref(), OID_IF_OUT_OCTETS).await;
    let if_x_name = safe_walk(client.as_ref(), OID_IF_X_NAME).await;
    let if_x_hc_in_octets = safe_walk(client.as_ref(), OID_IF_X_HC_IN_OCTETS).await;
    let if_x_hc_out_octets = safe_walk(client.as_ref(), OID_IF_X_HC_OUT_OCTETS).await;

    let finished_at = now();
    let finished_at_ms = finished_at.timestamp_millis();
    let duration_ms =
        u64::try_from((finished_at - started_at).num_milliseconds().max(0)).unwrap_or(0);

    let cached = cache.get(&job.host_id);
    let has_fresh_previous = cached.as_ref().is_some_and(|c| {
        finished_at_ms >= c.collected_at_ms
            && finished_at_ms - c.collected_at_ms <= MAX_DELTA_AGE_MS
    });
    let prev_cpu = if has_fresh_previous {
        cached.as_ref().and_then(|c| c.cpu_counters)
    } else {
        None
    };
    let counter_start_ms = cached
        .as_ref()
        .map(|c| c.counter_start_time_ms)
        .unwrap_or(finished_at_ms);

    let raw = SnmpRawPollData {
        scalars: merged_scalars,
        hr_processor_load,
        hr_storage,
        if_descr,
        if_type,
        if_in_octets,
        if_out_octets,
        if_x_name,
        if_x_hc_in_octets,
        if_x_hc_out_octets,
    };

    let (snapshot, mut summary, raw_cpu) = build_snmp_host_snapshot(
        &raw,
        &job.host_identifier,
        finished_at_ms,
        prev_cpu,
        Some(counter_start_ms),
        &job.options,
    );

    cache.set(
        job.host_id.clone(),
        SnmpHostCacheEntry {
            collected_at_ms: finished_at_ms,
            cpu_counters: raw_cpu,
            counter_start_time_ms: counter_start_ms,
        },
    );

    let otlp = build_host_otlp_metrics(&snapshot);
    if otlp.datapoint_count == 0 {
        return Ok(HostCollectionReport {
            host_id: job.host_id.clone(),
            settings_version: job.settings_version,
            succeeded: false,
            collected_at: finished_at.to_rfc3339_opts(SecondsFormat::Millis, true),
            duration_ms,
            resource_metrics: None,
            summary: Some(summary),
            error_code: Some(HostCollectionErrorCode::UnsupportedOs),
            error_message: Some(
                "SNMP agent responded, but HOST-RESOURCES-MIB and UCD-SNMP-MIB returned no host metrics."
                    .to_string(),
            ),
            presented_identity: None,
        });
    }

    summary.resource_count = Some(otlp.resource_count);
    summary.datapoint_count = Some(otlp.datapoint_count);

    Ok(HostCollectionReport {
        host_id: job.host_id.clone(),
        settings_version: job.settings_version,
        succeeded: true,
        collected_at: finished_at.to_rfc3339_opts(SecondsFormat::Millis, true),
        duration_ms,
        resource_metrics: Some(otlp.resource_metrics),
        summary: Some(summary),
        error_code: None,
        error_message: None,
        presented_identity: None,
    })
}

/// Runs a lightweight SNMP host connection test (`SnmpHostCollector.test`).
pub async fn test_snmp_host<F, Fut>(
    job: &HostConnectionTestJob,
    now: &(dyn Fn() -> DateTime<Utc> + Send + Sync),
    create_client: F,
) -> HostConnectionTestReport
where
    F: FnOnce(&str, u16, &HostCollectionCredentials) -> Fut,
    Fut: std::future::Future<Output = Result<Arc<dyn SnmpHostClient>, (String, bool)>>,
{
    let started_at = now();
    let res = test_snmp_inner(job, now, create_client).await;
    let finished_at = now();
    let duration_ms =
        u64::try_from((finished_at - started_at).num_milliseconds().max(0)).unwrap_or(0);

    match res {
        Ok(summary) => HostConnectionTestReport {
            host_connection_test_id: job.host_connection_test_id.clone(),
            succeeded: true,
            duration_ms,
            summary: Some(summary),
            error_code: None,
            error_message: None,
            presented_identity: None,
        },
        Err((msg, is_timeout)) => {
            let (error_code, error_message) = classify_snmp_error(&msg, is_timeout);
            HostConnectionTestReport {
                host_connection_test_id: job.host_connection_test_id.clone(),
                succeeded: false,
                duration_ms,
                summary: None,
                error_code: Some(error_code),
                error_message: Some(error_message),
                presented_identity: None,
            }
        }
    }
}

async fn test_snmp_inner<F, Fut>(
    job: &HostConnectionTestJob,
    now: &(dyn Fn() -> DateTime<Utc> + Send + Sync),
    create_client: F,
) -> Result<HostCollectionSummary, (String, bool)>
where
    F: FnOnce(&str, u16, &HostCollectionCredentials) -> Fut,
    Fut: std::future::Future<Output = Result<Arc<dyn SnmpHostClient>, (String, bool)>>,
{
    let client = create_client(&job.address, job.port, &job.credentials).await?;
    let core_oids: Vec<String> = [
        OID_SYS_DESCR,
        OID_SYS_UPTIME,
        OID_SYS_NAME,
        OID_HR_SYSTEM_UPTIME,
    ]
    .into_iter()
    .map(ToString::to_string)
    .collect();
    let scalars = client.get_scalars(&core_oids).await?;
    let hr_processor_load = safe_walk(client.as_ref(), OID_HR_PROCESSOR_LOAD).await;
    let hr_storage = safe_walk(client.as_ref(), OID_HR_STORAGE_TABLE).await;

    let raw = SnmpRawPollData {
        scalars,
        hr_processor_load,
        hr_storage,
        ..SnmpRawPollData::default()
    };
    let (_, summary, _) = build_snmp_host_snapshot(
        &raw,
        &job.address,
        now().timestamp_millis(),
        None,
        None,
        &HostCollectionOptions::default(),
    );
    Ok(summary)
}
