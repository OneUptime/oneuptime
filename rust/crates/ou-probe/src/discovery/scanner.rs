//! Subnet sweep orchestration, SNMP probing, progress reporting, and scan execution.

use super::resolvers::{count_unnamed_hosts_whose_rdns_failed, stamp_netbios_skipped_global_probe};
use super::*;

// ============================================================================
// 7. SubnetScanner, Progress Reporting, and Status Messages
// ============================================================================

/// Incremental snapshot emitted during a discovery sweep (`SubnetScanProgress` parity).
#[derive(Debug, Clone)]
pub struct SubnetScanProgress {
    pub swept_host_count: usize,
    pub phase: &'static str,
    pub phase_completed_host_count: usize,
    pub phase_total_host_count: usize,
    pub total_host_count: usize,
    pub discovered_hosts: Vec<DiscoveredHost>,
    pub snmp_responder_count: usize,
    pub responded_to_ping_count: Option<usize>,
    pub is_icmp_only_sweep: bool,
}

/// Complete sweep result before/after post-sweep enrichment (`SubnetScanResult` parity).
#[derive(Debug, Clone)]
pub struct SubnetScanResult {
    pub discovered_hosts: Vec<DiscoveredHost>,
    pub scanned_host_count: usize,
    pub scanned_ports: Vec<u16>,
    pub responder_count_by_config_id: BTreeMap<String, usize>,
    pub responded_to_ping_count: Option<usize>,
    pub snmp_error_host_count: usize,
    pub most_common_snmp_error: Option<String>,
    pub icmp_filtered_fallback_host_count: usize,
    pub is_icmp_only_sweep: bool,
    pub is_icmp_sweep_incomplete: bool,
    pub reverse_dns_outcome: Option<ReverseDnsOutcome>,
    pub netbios_outcome: Option<NetbiosOutcome>,
    pub is_netbios_lookup_skipped_on_global_probe: bool,
}

/// Sweep execution parameters.
#[derive(Debug, Clone)]
pub struct SubnetScanParams {
    pub cidr: String,
    pub is_snmp_enabled: bool,
    pub snmp_configs: Vec<DiscoverySnmpConfig>,
    pub max_concurrency_override: usize,
    pub snmp_timeout_ms: u64,
    pub fping_bin: String,
    /// Optional test override to skip spawning OS `fping`/`ping` when testing SNMP/progress logic.
    pub force_ping_unavailable_for_tests: bool,
    /// SSRF policy enforced against every target address before any packet is sent.
    pub ssrf_policy: SsrfPolicy,
    /// Optional operator hint appended when private-tier targets are refused.
    pub private_network_hint: Option<String>,
}

/// Validates a single IP address against `policy` for discovery sweeps.
fn check_discovery_ip_ssrf(
    ip: IpAddr,
    policy: &SsrfPolicy,
    private_network_hint: Option<&str>,
) -> Result<(), String> {
    if policy.allowlist.iter().any(|entry| entry.matches_ip(ip)) {
        return Ok(());
    }
    match classify_ip(ip) {
        AddressTier::Public => Ok(()),
        AddressTier::Private if policy.allow_private_networks => Ok(()),
        tier => {
            let msg = format_literal_ip_refusal(
                "Discovery scan target",
                ip,
                policy.allow_private_networks,
                private_network_hint,
            )
            .unwrap_or_else(|| {
                let hint = if tier == AddressTier::Private {
                    private_network_hint.filter(|h| !h.is_empty()).unwrap_or("")
                } else {
                    ""
                };
                let reason = if tier == AddressTier::Private {
                    "private network address"
                } else {
                    "forbidden address"
                };
                format!("Discovery scan target host {ip} is not allowed: {reason}.{hint}")
            });
            Err(msg)
        }
    }
}

/// Pre-validates raw IPv4/IPv6 CIDR or literal inputs (e.g. `fc00::/120`, `::ffff:127.0.0.1/128`)
/// against `policy` before target expansion.
fn validate_raw_scan_target_ssrf(
    raw_cidr: &str,
    policy: &SsrfPolicy,
    private_network_hint: Option<&str>,
) -> Result<(), String> {
    let trimmed = raw_cidr.trim();
    let addr_part = trimmed.split('/').next().unwrap_or(trimmed).trim();
    let bare = addr_part
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(addr_part);
    if let Ok(ip) = bare.parse::<IpAddr>() {
        check_discovery_ip_ssrf(ip, policy, private_network_hint)?;
    }
    Ok(())
}

/// Validates every expanded discovery target IP against `policy`.
fn validate_scan_targets_ssrf(
    hosts: &[String],
    policy: &SsrfPolicy,
    private_network_hint: Option<&str>,
) -> Result<(), String> {
    for host in hosts {
        let ip = host
            .parse::<IpAddr>()
            .map_err(|_| format!("Invalid discovery target IP address: {host}"))?;
        check_discovery_ip_ssrf(ip, policy, private_network_hint)?;
    }
    Ok(())
}

pub(super) fn ip_sort_key(ip: &str) -> u32 {
    ip.parse::<Ipv4Addr>().map(u32::from).unwrap_or(u32::MAX)
}

pub(super) fn sort_hosts_by_address(hosts: &mut [DiscoveredHost]) {
    hosts.sort_by_key(|h| ip_sort_key(&h.ip_address));
}

pub(super) fn truncate_str(s: &str, max_chars: usize) -> String {
    let trimmed = s.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_string();
    }
    let mut out: String = trimmed.chars().take(max_chars).collect();
    out.push('…');
    out
}

pub(super) fn clip_status_message(s: &str) -> String {
    if s.chars().count() <= MAX_STATUS_MESSAGE_LEN {
        return s.to_string();
    }
    let mut out: String = s.chars().take(MAX_STATUS_MESSAGE_LEN - 1).collect();
    out.push('…');
    out
}

/// Computes SHA-256 hex digest of the serialized host list (`getHostListDigest` parity).
pub fn host_list_digest(hosts: &[DiscoveredHost]) -> String {
    let json = serde_json::to_vec(hosts).unwrap_or_default();
    let digest = Sha256::digest(&json);
    let mut hex = String::with_capacity(64);
    for b in digest {
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

/// Builds the operator-facing in-progress status message (`buildScanProgressMessage` parity).
pub fn build_scan_progress_message(progress: &SubnetScanProgress) -> String {
    let swept = format_number_en_us(progress.swept_host_count as u64);
    let total = format_number_en_us(progress.total_host_count as u64);
    let phase_label = match progress.phase {
        "icmp" => "Checking ping reachability",
        "snmp" => "Checking SNMP credentials",
        "snmp-fallback" => "Checking SNMP on addresses that did not answer ping",
        _ => "",
    };
    let phase_msg = if phase_label.is_empty() {
        String::new()
    } else {
        format!(
            "{phase_label} ({} of {}). ",
            format_number_en_us(progress.phase_completed_host_count as u64),
            format_number_en_us(progress.phase_total_host_count as u64),
        )
    };
    if progress.is_icmp_only_sweep {
        return clip_status_message(&format!(
            "Scan in progress: {swept} of {total} addresses swept so far. {phase_msg}{} answered ICMP ping (Scan method is ICMP, so no SNMP). These results update as the sweep continues.",
            progress.responded_to_ping_count.unwrap_or(0),
        ));
    }
    let ping_part = match progress.responded_to_ping_count {
        None => "the ICMP pre-sweep is unavailable on this probe, so every address is being probed over SNMP".to_string(),
        Some(n) => format!("{n} answered ICMP ping"),
    };
    clip_status_message(&format!(
        "Scan in progress: {swept} of {total} addresses swept so far. {phase_msg}{ping_part}, {} answered SNMP. These results update as the sweep continues.",
        progress.snmp_responder_count,
    ))
}

/// Builds the final operator-facing status summary (`buildScanStatusMessage` parity), <= 500 chars.
pub fn build_scan_status_message(
    result: &SubnetScanResult,
    snmp_configs: &[DiscoverySnmpConfig],
) -> String {
    let snmp_responders = result
        .discovered_hosts
        .iter()
        .filter(|h| h.snmp_reachable)
        .count();
    let mut parts: Vec<String> = Vec::new();

    if result.is_icmp_only_sweep {
        let alive = result.responded_to_ping_count.unwrap_or(0);
        if result.is_icmp_sweep_incomplete {
            parts.push(
                "This ping sweep stopped early - the probe could not keep sending ICMP echo requests, so an unknown part of the range was never checked. The hosts reported are the ones confirmed before it stopped.".to_string(),
            );
        }
        parts.push(format!(
            "Swept {} hosts with ICMP ping only (Scan method is ICMP, so no SNMP): {alive} answered ping.",
            result.scanned_host_count,
        ));
        if alive == 0 {
            parts.push(
                "Nothing answered ICMP ping. Check that this probe can reach the range and that ICMP echo is permitted to it.".to_string(),
            );
        }
    } else {
        if let Some(ping_count) = result.responded_to_ping_count {
            parts.push(format!(
                "Swept {} hosts: {ping_count} answered ICMP ping, {snmp_responders} answered SNMP.",
                result.scanned_host_count,
            ));
        } else {
            parts.push(format!(
                "Swept {} hosts via SNMP (ICMP pre-sweep unavailable on this probe): {snmp_responders} answered SNMP.",
                result.scanned_host_count,
            ));
        }

        if result.icmp_filtered_fallback_host_count > 0 {
            parts.push(format!(
                "No host answered SNMP among those that replied to ICMP, so all {} ICMP-silent hosts were probed over SNMP as well (ICMP is likely filtered on this network).",
                result.icmp_filtered_fallback_host_count,
            ));
        }

        if result.snmp_error_host_count > 0 {
            if let Some(err) = &result.most_common_snmp_error {
                parts.push(format!(
                    "{} host(s) replied with an SNMP error rather than silence; most common: {err}.",
                    result.snmp_error_host_count,
                ));
            }
        }

        if snmp_configs.len() > 1 {
            let mut answered = Vec::new();
            let mut silent = Vec::new();
            for cfg in snmp_configs {
                let count = result
                    .responder_count_by_config_id
                    .get(&cfg.id)
                    .copied()
                    .unwrap_or(0);
                if count > 0 {
                    answered.push(format!("{} on {count}", cfg.label));
                } else {
                    silent.push(cfg.label.clone());
                }
            }
            if !answered.is_empty() {
                parts.push(format!("Answered by credentials: {}.", answered.join(", ")));
            }
            if !silent.is_empty() {
                parts.push(format!("No host answered: {}.", silent.join(", ")));
            }
        }

        if snmp_responders == 0 && result.snmp_error_host_count == 0 {
            let ports: Vec<String> = if result.scanned_ports.is_empty() {
                vec!["161".to_string()]
            } else {
                result
                    .scanned_ports
                    .iter()
                    .map(ToString::to_string)
                    .collect()
            };
            let port_list = ports.join(", ");
            let label = if ports.len() > 1 { "ports" } else { "port" };
            parts.push(format!(
                "Nothing answered SNMP on {label} {port_list}. Check that this probe can reach the range, that UDP/{port_list} is permitted to it, and that the devices' SNMP ACL allows the probe's IP address."
            ));
        }
    }

    // Append host naming notes if Reverse DNS or NetBIOS was cut short or refused.
    if let Some(rdns) = &result.reverse_dns_outcome {
        if rdns.address_count > 0 {
            if !rdns.is_reverse_dns_available {
                let reason = rdns
                    .failure_reason
                    .as_deref()
                    .map(|r| format!(" ({r})"))
                    .unwrap_or_default();
                parts.push(format!(
                    "Reverse DNS lookups from this probe got no answers{reason} - check the probe's DNS resolver and the reverse DNS zone for this range."
                ));
            } else {
                if rdns.is_time_budget_exhausted {
                    parts.push(format!(
                        "Reverse DNS hit its time limit after naming {} of {} hosts.",
                        rdns.named_address_count, rdns.address_count
                    ));
                }
                if rdns.failed_address_count > 0 {
                    parts.push(format!(
                        "Reverse DNS lookups failed for {} of {} hosts; rescan to retry.",
                        rdns.failed_address_count, rdns.address_count
                    ));
                }
            }
        }
    }

    if result.is_netbios_lookup_skipped_on_global_probe {
        parts.push(
            "NetBIOS names were not looked up: this is a global probe, and global probes never send NetBIOS queries.".to_string(),
        );
    } else if let Some(nb) = &result.netbios_outcome {
        if nb.is_host_cap_reached {
            let left_out = nb.eligible_address_count.saturating_sub(nb.max_hosts);
            parts.push(format!(
                "NetBIOS lookups are capped at {} hosts per scan, so {left_out} were not asked.",
                nb.max_hosts
            ));
        }
        if let Some(reason) = &nb.failure_reason {
            parts.push(format!(
                "NetBIOS lookups stopped because the probe's UDP socket failed ({reason})."
            ));
        } else if nb.is_time_budget_exhausted {
            parts.push(format!(
                "NetBIOS hit its time limit after naming {} hosts.",
                nb.named_address_count
            ));
        }
    }

    clip_status_message(&parts.join(" "))
}

pub(super) fn is_snmp_timeout_error(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("timed out") || lower.contains("timeout")
}

pub(super) async fn probe_host_with_snmp_config(
    host: &str,
    cfg: &DiscoverySnmpConfig,
    timeout_ms: u64,
) -> (Option<DiscoveredHost>, Option<String>) {
    let poll_cfg = SnmpPollConfig {
        hostname: host.to_string(),
        port: cfg.port,
        version: cfg.version,
        community: cfg.community.clone(),
        v3_auth: cfg.v3_auth.clone(),
        config_error: None,
        oids: Vec::new(),
        tables: Vec::new(),
        monitor_interfaces: false,
        collect_transceivers: false,
        collect_endpoints: false,
        timeout: Duration::from_millis(timeout_ms.max(200)),
        retries: 0,
        read_system_info: true,
        get_chunk_size: 20,
        inventory_cache_key: None,
    };
    let res = poll_snmp_monitor(&poll_cfg).await;
    if res.is_online {
        let sys = res.system_info.as_ref();
        let entity = res.entity_info.as_ref();
        let discovered = DiscoveredHost {
            ip_address: host.to_string(),
            sys_name: sys.and_then(|s| s.sys_name.clone()),
            sys_descr: sys.and_then(|s| s.sys_descr.clone()),
            dns_hostname: None,
            netbios_name: None,
            dns_hostname_status: None,
            netbios_name_status: None,
            sys_object_id: sys.and_then(|s| s.sys_object_id.clone()),
            sys_location: sys.and_then(|s| s.sys_location.clone()),
            sys_contact: sys.and_then(|s| s.sys_contact.clone()),
            sys_up_time_seconds: sys.and_then(|s| s.sys_up_time_seconds),
            snmp_reachable: true,
            snmp_config_id: Some(cfg.id.clone()),
            mac_address: None,
            model: entity
                .and_then(|v| v.get("modelName"))
                .and_then(Value::as_str)
                .map(ToString::to_string),
            serial_number: entity
                .and_then(|v| v.get("serialNumber"))
                .and_then(Value::as_str)
                .map(ToString::to_string),
            firmware_version: entity
                .and_then(|v| v.get("firmwareRev").or_else(|| v.get("softwareRev")))
                .and_then(Value::as_str)
                .map(ToString::to_string),
        };
        return (Some(discovered), None);
    }
    let err = if !res.failure_cause.trim().is_empty() && !is_snmp_timeout_error(&res.failure_cause)
    {
        Some(truncate_str(&res.failure_cause, SNMP_ERROR_EXCERPT_LEN))
    } else {
        None
    };
    (None, err)
}

/// Runs the segmented ICMP + multi-credential SNMP sweep (`SubnetScanner.scan` parity).
pub async fn sweep_subnet<F>(
    params: &SubnetScanParams,
    cancel: Arc<AtomicBool>,
    mut on_progress: F,
) -> Result<SubnetScanResult, String>
where
    F: FnMut(SubnetScanProgress) + Send,
{
    validate_raw_scan_target_ssrf(
        &params.cidr,
        &params.ssrf_policy,
        params.private_network_hint.as_deref(),
    )?;
    let hosts = validate_and_expand_scan_target(&params.cidr, MAX_SCAN_HOSTS)?;
    if hosts.is_empty() {
        return Err(format!(
            "Scan target expands to no addresses: {}",
            params.cidr
        ));
    }
    validate_scan_targets_ssrf(
        &hosts,
        &params.ssrf_policy,
        params.private_network_hint.as_deref(),
    )?;
    if params.is_snmp_enabled && params.snmp_configs.is_empty() {
        return Err(
            "This scan has no SNMP credentials to try. Edit the scan and add at least one set, or choose ICMP to run it as a ping sweep."
                .to_string(),
        );
    }

    let icmp_concurrency = get_sweep_concurrency(
        hosts.len(),
        MAX_ICMP_SWEEP_CONCURRENCY,
        params.max_concurrency_override,
    );
    let snmp_concurrency = get_sweep_concurrency(
        hosts.len(),
        MAX_SNMP_SWEEP_CONCURRENCY,
        params.max_concurrency_override,
    );
    let segment_size = get_segment_size(icmp_concurrency.max(snmp_concurrency));
    let icmp_batch_host_count = segment_size * (ICMP_BATCH_SIZE / segment_size).max(1);
    let icmp_batch_interval_ms = get_icmp_batch_interval_ms(icmp_concurrency);

    let mut is_ping_available = !params.force_ping_unavailable_for_tests;
    let mut ping_failure_reason = String::new();
    let mut is_batch_ping_available = !params.force_ping_unavailable_for_tests;
    let mut batch_pinged_until = 0usize;
    let mut batch_answered: HashSet<String> = HashSet::new();

    let ping_alive: Arc<Mutex<HashSet<String>>> = Arc::default();
    let discovered: Arc<Mutex<Vec<DiscoveredHost>>> = Arc::default();
    let probed_hosts: Arc<Mutex<HashSet<String>>> = Arc::default();
    let swept_hosts: Arc<Mutex<HashSet<String>>> = Arc::default();
    let snmp_error_counts: Arc<Mutex<HashMap<String, usize>>> = Arc::default();
    let success_by_config: Arc<Mutex<HashMap<String, usize>>> = Arc::new(Mutex::new(
        params
            .snmp_configs
            .iter()
            .map(|c| (c.id.clone(), 0usize))
            .collect(),
    ));
    let snmp_responder_count = Arc::new(AtomicUsize::new(0));
    let snmp_error_host_count = Arc::new(AtomicUsize::new(0));

    let mut segment_start = 0usize;
    while segment_start < hosts.len() {
        if cancel.load(Ordering::Relaxed) {
            return Err("Scan cancelled.".to_string());
        }
        let segment_end = (segment_start + segment_size).min(hosts.len());
        let segment = &hosts[segment_start..segment_end];

        // Phase 1: ICMP pre-sweep (fping batch -> per-host ping fallback).
        if is_ping_available {
            sweep_segment_icmp(
                IcmpSegmentSweepInput {
                    hosts: &hosts,
                    segment_start,
                    segment,
                    icmp_batch_host_count,
                    icmp_batch_interval_ms,
                    icmp_concurrency,
                    params,
                    cancel: &cancel,
                    ping_alive: &ping_alive,
                    discovered: &discovered,
                    swept_hosts: &swept_hosts,
                },
                IcmpSweepState {
                    is_ping_available: &mut is_ping_available,
                    is_batch_ping_available: &mut is_batch_ping_available,
                    batch_answered: &mut batch_answered,
                    batch_pinged_until: &mut batch_pinged_until,
                    ping_failure_reason: &mut ping_failure_reason,
                },
            )
            .await;
        }

        // Phase 2: SNMP probing of ping-alive hosts (or entire segment if ping unavailable).
        let mut snmp_phase_total = 0usize;
        if params.is_snmp_enabled {
            let first_pass_hosts: Vec<String> = if is_ping_available {
                let alive_g = ping_alive.lock();
                segment
                    .iter()
                    .filter(|h| alive_g.contains(*h))
                    .cloned()
                    .collect()
            } else {
                segment.to_vec()
            };
            snmp_phase_total = first_pass_hosts.len();
            probe_snmp_hosts_concurrently(SnmpHostProbeBatch {
                hosts: &first_pass_hosts,
                snmp_configs: &params.snmp_configs,
                timeout_ms: params.snmp_timeout_ms,
                concurrency: snmp_concurrency,
                cancel: &cancel,
                ping_alive: &ping_alive,
                discovered: &discovered,
                probed_hosts: &probed_hosts,
                swept_hosts: &swept_hosts,
                snmp_error_counts: &snmp_error_counts,
                success_by_config: &success_by_config,
                snmp_responder_count: &snmp_responder_count,
                snmp_error_host_count: &snmp_error_host_count,
            })
            .await;
        }

        if !cancel.load(Ordering::Relaxed) {
            let mut snap = discovered.lock().clone();
            sort_hosts_by_address(&mut snap);
            on_progress(SubnetScanProgress {
                swept_host_count: swept_hosts.lock().len(),
                phase: if params.is_snmp_enabled {
                    "snmp"
                } else {
                    "icmp"
                },
                phase_completed_host_count: if params.is_snmp_enabled {
                    snmp_phase_total
                } else {
                    segment.len()
                },
                phase_total_host_count: if params.is_snmp_enabled {
                    snmp_phase_total
                } else {
                    segment.len()
                },
                total_host_count: hosts.len(),
                discovered_hosts: snap,
                snmp_responder_count: snmp_responder_count.load(Ordering::Relaxed),
                responded_to_ping_count: is_ping_available.then(|| ping_alive.lock().len()),
                is_icmp_only_sweep: !params.is_snmp_enabled,
            });
        }

        if !params.is_snmp_enabled && !is_ping_available {
            break;
        }
        segment_start = segment_end;
    }

    if cancel.load(Ordering::Relaxed) {
        return Err("Scan cancelled.".to_string());
    }

    if !params.is_snmp_enabled {
        let alive_count = ping_alive.lock().len();
        if !is_ping_available && alive_count == 0 {
            return Err(format!(
                "This scan checks ICMP only, but this probe could not send ICMP echo requests at all, so it has no way to find anything. The probe needs the ping binary and the NET_RAW capability - OneUptime's own compose file and Helm chart grant both, so this usually means a hardened runtime dropped the capability, or a custom probe image left iputils-ping out. Edit the scan and pick SNMP if this probe cannot be given ICMP at all. Ping reported: {}",
                if ping_failure_reason.is_empty() {
                    "unknown error"
                } else {
                    &ping_failure_reason
                }
            ));
        }
        let mut final_hosts = discovered.lock().clone();
        sort_hosts_by_address(&mut final_hosts);
        return Ok(SubnetScanResult {
            discovered_hosts: final_hosts,
            scanned_host_count: hosts.len(),
            scanned_ports: Vec::new(),
            responder_count_by_config_id: BTreeMap::new(),
            responded_to_ping_count: Some(alive_count),
            snmp_error_host_count: 0,
            most_common_snmp_error: None,
            icmp_filtered_fallback_host_count: 0,
            is_icmp_only_sweep: true,
            is_icmp_sweep_incomplete: !is_ping_available,
            reverse_dns_outcome: None,
            netbios_outcome: None,
            is_netbios_lookup_skipped_on_global_probe: false,
        });
    }

    // Phase 3: ICMP-filtered fallback OR unprobed addresses when ping broke partway.
    let skipped_hosts: Vec<String> = {
        let probed_g = probed_hosts.lock();
        hosts
            .iter()
            .filter(|h| !probed_g.contains(*h))
            .cloned()
            .collect()
    };
    let mut icmp_filtered_fallback_host_count = 0usize;
    if !skipped_hosts.is_empty()
        && (!is_ping_available || snmp_responder_count.load(Ordering::Relaxed) == 0)
    {
        if is_ping_available {
            icmp_filtered_fallback_host_count = skipped_hosts.len();
        }
        let mut fb_start = 0usize;
        while fb_start < skipped_hosts.len() {
            if cancel.load(Ordering::Relaxed) {
                return Err("Scan cancelled.".to_string());
            }
            let fb_end = (fb_start + segment_size).min(skipped_hosts.len());
            probe_snmp_hosts_concurrently(SnmpHostProbeBatch {
                hosts: &skipped_hosts[fb_start..fb_end],
                snmp_configs: &params.snmp_configs,
                timeout_ms: params.snmp_timeout_ms,
                concurrency: snmp_concurrency,
                cancel: &cancel,
                ping_alive: &ping_alive,
                discovered: &discovered,
                probed_hosts: &probed_hosts,
                swept_hosts: &swept_hosts,
                snmp_error_counts: &snmp_error_counts,
                success_by_config: &success_by_config,
                snmp_responder_count: &snmp_responder_count,
                snmp_error_host_count: &snmp_error_host_count,
            })
            .await;
            let mut snap = discovered.lock().clone();
            sort_hosts_by_address(&mut snap);
            on_progress(SubnetScanProgress {
                swept_host_count: swept_hosts.lock().len(),
                phase: "snmp-fallback",
                phase_completed_host_count: fb_end,
                phase_total_host_count: skipped_hosts.len(),
                total_host_count: hosts.len(),
                discovered_hosts: snap,
                snmp_responder_count: snmp_responder_count.load(Ordering::Relaxed),
                responded_to_ping_count: is_ping_available.then(|| ping_alive.lock().len()),
                is_icmp_only_sweep: false,
            });
            fb_start = fb_end;
        }
    }

    let mut final_hosts = discovered.lock().clone();
    sort_hosts_by_address(&mut final_hosts);
    let scanned_ports: Vec<u16> = params
        .snmp_configs
        .iter()
        .map(|c| c.port)
        .collect::<BTreeSet<u16>>()
        .into_iter()
        .collect();
    let responder_count_by_config_id: BTreeMap<String, usize> = success_by_config
        .lock()
        .iter()
        .map(|(k, &v)| (k.clone(), v))
        .collect();
    let most_common_snmp_error = snmp_error_counts
        .lock()
        .iter()
        .max_by_key(|(_, &cnt)| cnt)
        .map(|(msg, _)| msg.clone());

    Ok(SubnetScanResult {
        discovered_hosts: final_hosts,
        scanned_host_count: hosts.len(),
        scanned_ports,
        responder_count_by_config_id,
        responded_to_ping_count: is_ping_available.then(|| ping_alive.lock().len()),
        snmp_error_host_count: snmp_error_host_count.load(Ordering::Relaxed),
        most_common_snmp_error,
        icmp_filtered_fallback_host_count,
        is_icmp_only_sweep: false,
        is_icmp_sweep_incomplete: false,
        reverse_dns_outcome: None,
        netbios_outcome: None,
        is_netbios_lookup_skipped_on_global_probe: false,
    })
}

struct IcmpSegmentSweepInput<'a> {
    hosts: &'a [String],
    segment_start: usize,
    segment: &'a [String],
    icmp_batch_host_count: usize,
    icmp_batch_interval_ms: u64,
    icmp_concurrency: usize,
    params: &'a SubnetScanParams,
    cancel: &'a Arc<AtomicBool>,
    ping_alive: &'a Arc<Mutex<HashSet<String>>>,
    discovered: &'a Arc<Mutex<Vec<DiscoveredHost>>>,
    swept_hosts: &'a Arc<Mutex<HashSet<String>>>,
}

struct IcmpSweepState<'a> {
    is_ping_available: &'a mut bool,
    is_batch_ping_available: &'a mut bool,
    batch_answered: &'a mut HashSet<String>,
    batch_pinged_until: &'a mut usize,
    ping_failure_reason: &'a mut String,
}

async fn sweep_segment_icmp(input: IcmpSegmentSweepInput<'_>, state: IcmpSweepState<'_>) {
    let IcmpSegmentSweepInput {
        hosts,
        segment_start,
        segment,
        icmp_batch_host_count,
        icmp_batch_interval_ms,
        icmp_concurrency,
        params,
        cancel,
        ping_alive,
        discovered,
        swept_hosts,
    } = input;
    let IcmpSweepState {
        is_ping_available,
        is_batch_ping_available,
        batch_answered,
        batch_pinged_until,
        ping_failure_reason,
    } = state;
    let mut pinged_in_batch = false;
    if *is_batch_ping_available {
        if segment_start >= *batch_pinged_until {
            let batch_end = (segment_start + icmp_batch_host_count).min(hosts.len());
            match probe_hosts_fping(
                &hosts[segment_start..batch_end],
                icmp_batch_interval_ms,
                &params.fping_bin,
            )
            .await
            {
                Ok(Some(ans)) => {
                    *batch_answered = ans;
                    *batch_pinged_until = batch_end;
                    pinged_in_batch = true;
                }
                Ok(None) => {
                    *is_batch_ping_available = false;
                }
                Err(err) => {
                    tracing::warn!(error = %err, "fping batch sweep failed; falling back to per-host ping");
                    *is_batch_ping_available = false;
                }
            }
        } else {
            pinged_in_batch = true;
        }
    }

    if pinged_in_batch {
        let mut alive_g = ping_alive.lock();
        let mut disc_g = discovered.lock();
        let mut swept_g = swept_hosts.lock();
        for host in segment {
            if batch_answered.contains(host) {
                alive_g.insert(host.clone());
                if !params.is_snmp_enabled {
                    disc_g.push(DiscoveredHost::ping_only(host.clone()));
                    swept_g.insert(host.clone());
                }
            } else {
                swept_g.insert(host.clone());
            }
        }
    } else {
        let ping_results: Vec<(String, Result<bool, String>)> =
            stream::iter(segment.iter().cloned())
                .map(|host| {
                    let cancel_c = Arc::clone(cancel);
                    async move {
                        if cancel_c.load(Ordering::Relaxed) {
                            return (host, Ok(false));
                        }
                        let r = probe_host_ping(&host).await;
                        (host, r)
                    }
                })
                .buffer_unordered(icmp_concurrency)
                .collect()
                .await;
        let mut alive_g = ping_alive.lock();
        let mut disc_g = discovered.lock();
        let mut swept_g = swept_hosts.lock();
        for (host, res) in ping_results {
            match res {
                Ok(true) => {
                    alive_g.insert(host.clone());
                    if !params.is_snmp_enabled {
                        disc_g.push(DiscoveredHost::ping_only(host.clone()));
                        swept_g.insert(host);
                    }
                }
                Ok(false) => {
                    swept_g.insert(host);
                }
                Err(err) => {
                    if *is_ping_available {
                        *is_ping_available = false;
                        *ping_failure_reason = truncate_str(&err, SNMP_ERROR_EXCERPT_LEN);
                    }
                }
            }
        }
    }
}

pub(super) struct SnmpHostProbeBatch<'a> {
    pub(super) hosts: &'a [String],
    pub(super) snmp_configs: &'a [DiscoverySnmpConfig],
    pub(super) timeout_ms: u64,
    pub(super) concurrency: usize,
    pub(super) cancel: &'a Arc<AtomicBool>,
    pub(super) ping_alive: &'a Arc<Mutex<HashSet<String>>>,
    pub(super) discovered: &'a Arc<Mutex<Vec<DiscoveredHost>>>,
    pub(super) probed_hosts: &'a Arc<Mutex<HashSet<String>>>,
    pub(super) swept_hosts: &'a Arc<Mutex<HashSet<String>>>,
    pub(super) snmp_error_counts: &'a Arc<Mutex<HashMap<String, usize>>>,
    pub(super) success_by_config: &'a Arc<Mutex<HashMap<String, usize>>>,
    pub(super) snmp_responder_count: &'a Arc<AtomicUsize>,
    pub(super) snmp_error_host_count: &'a Arc<AtomicUsize>,
}

pub(super) async fn probe_snmp_hosts_concurrently(batch: SnmpHostProbeBatch<'_>) {
    let SnmpHostProbeBatch {
        hosts,
        snmp_configs,
        timeout_ms,
        concurrency,
        cancel,
        ping_alive,
        discovered,
        probed_hosts,
        swept_hosts,
        snmp_error_counts,
        success_by_config,
        snmp_responder_count,
        snmp_error_host_count,
    } = batch;
    stream::iter(hosts.iter().cloned())
        .for_each_concurrent(concurrency.max(1), |host| async move {
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            probed_hosts.lock().insert(host.clone());
            let ordered = {
                let counts = success_by_config.lock();
                order_configs_by_success(snmp_configs, &counts)
            };
            let mut host_errors: HashSet<String> = HashSet::new();
            let mut matched = false;
            for cfg in &ordered {
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                let (found, err) = probe_host_with_snmp_config(&host, cfg, timeout_ms).await;
                if let Some(disc) = found {
                    snmp_responder_count.fetch_add(1, Ordering::Relaxed);
                    *success_by_config.lock().entry(cfg.id.clone()).or_insert(0) += 1;
                    discovered.lock().push(disc);
                    matched = true;
                    break;
                }
                if let Some(msg) = err {
                    host_errors.insert(msg);
                }
            }
            if !matched {
                if !host_errors.is_empty() {
                    snmp_error_host_count.fetch_add(1, Ordering::Relaxed);
                    let mut err_g = snmp_error_counts.lock();
                    for msg in host_errors {
                        *err_g.entry(msg).or_insert(0) += 1;
                    }
                }
                if ping_alive.lock().contains(&host) {
                    discovered
                        .lock()
                        .push(DiscoveredHost::ping_only(host.clone()));
                }
            }
            swept_hosts.lock().insert(host);
        })
        .await;
}

// ============================================================================
// 8. ScanProgressReporter & Full Scan Execution (`FetchScans.runScan` parity)
// ============================================================================

#[derive(Debug)]
pub(super) struct ProgressState {
    last_reported_at: Option<Instant>,
    in_flight: bool,
    pending: Option<SubnetScanProgress>,
    closed: bool,
    accepted_host_list_digest: Option<String>,
}

/// Throttled, non-blocking incremental progress uploader (`ScanProgressReporter` parity).
#[derive(Debug, Clone)]
pub struct ScanProgressReporter {
    scan_id: String,
    client: ProbeApiClient,
    interval: Duration,
    state: Arc<Mutex<ProgressState>>,
    settled: Arc<Notify>,
}

impl ScanProgressReporter {
    /// Creates a new reporter throttled by `interval`.
    pub fn new(scan_id: String, client: ProbeApiClient, interval: Duration) -> Self {
        Self {
            scan_id,
            client,
            interval,
            state: Arc::new(Mutex::new(ProgressState {
                last_reported_at: None,
                in_flight: false,
                pending: None,
                closed: false,
                accepted_host_list_digest: None,
            })),
            settled: Arc::new(Notify::new()),
        }
    }

    /// Records a progress snapshot and spawns an upload when the throttle window permits.
    pub fn report(&self, progress: SubnetScanProgress) {
        let should_upload = {
            let mut g = self.state.lock();
            if g.closed {
                return;
            }
            g.pending = Some(progress);
            if g.in_flight {
                return;
            }
            let now = Instant::now();
            if let Some(last) = g.last_reported_at {
                if now.saturating_duration_since(last) < self.interval {
                    return;
                }
            }
            g.last_reported_at = Some(now);
            g.in_flight = true;
            g.pending.take()
        };

        if let Some(snap) = should_upload {
            let this = self.clone();
            tokio::spawn(async move {
                let accepted = this.upload(&snap).await;
                let mut g = this.state.lock();
                if !accepted && g.pending.is_none() && !g.closed {
                    g.pending = Some(snap);
                }
                g.in_flight = false;
                this.settled.notify_waiters();
            });
        }
    }

    /// Waits for any in-flight partial upload, and optionally flushes the newest pending snapshot.
    pub async fn close(&self, flush_pending: bool) {
        {
            self.state.lock().closed = true;
        }
        loop {
            let notified = self.settled.notified();
            if !self.state.lock().in_flight {
                break;
            }
            notified.await;
        }
        let pending = self.state.lock().pending.take();
        if flush_pending {
            if let Some(snap) = pending {
                if !self.upload(&snap).await {
                    tracing::warn!(
                        scan_id = %self.scan_id,
                        "final partial discovery progress upload failed"
                    );
                }
            }
        }
    }

    async fn upload(&self, progress: &SubnetScanProgress) -> bool {
        let digest = host_list_digest(&progress.discovered_hosts);
        let is_new = self.state.lock().accepted_host_list_digest.as_deref() != Some(&digest);
        let mut payload = json!({
            "scanId": self.scan_id,
            "isPartial": true,
            "success": true,
            "statusMessage": build_scan_progress_message(progress),
            "scannedHostCount": progress.swept_host_count,
        });
        if is_new {
            if let Ok(devices) = serde_json::to_value(&progress.discovered_hosts) {
                payload["discoveredDevices"] = devices;
            }
        }
        match self.client.ingest_discovery_scan_result(payload).await {
            Ok(()) => {
                if is_new {
                    self.state.lock().accepted_host_list_digest = Some(digest);
                }
                true
            }
            Err(err) => {
                tracing::debug!(scan_id = %self.scan_id, error = %err, "discovery partial progress upload failed");
                false
            }
        }
    }
}

/// Optional test/runtime overrides for [`execute_and_report_discovery_scan`].
#[derive(Debug, Clone, Default)]
pub struct DiscoveryRunOverrides {
    pub rdns_config: Option<ReverseDnsConfig>,
    pub netbios_config: Option<NetbiosConfig>,
    pub fping_bin: Option<String>,
    pub force_ping_unavailable: bool,
    pub snmp_timeout_ms: Option<u64>,
    pub progress_interval_override: Option<Duration>,
    pub scan_timeout_override: Option<Duration>,
    pub ssrf_policy: Option<SsrfPolicy>,
}

/// Executes one claimed discovery scan end-to-end (`FetchScans.runScan` parity) and reports
/// partial progress plus final completion or failure to `POST /probe/discovery-scan/result`.
pub async fn execute_and_report_discovery_scan(
    config: &ProbeConfig,
    client: &ProbeApiClient,
    scan_id: &str,
    scan: &Value,
    overrides: &DiscoveryRunOverrides,
) {
    if config.is_multi_tenant_global_probe() {
        report_discovery_failure(
            client,
            scan_id,
            "Network discovery scans are not allowed on multi-tenant global probes. Select a private probe deployed on the target network instead.",
        )
        .await;
        return;
    }

    let ssrf_policy = overrides.ssrf_policy.clone().unwrap_or_else(|| SsrfPolicy {
        allow_private_networks: config.allow_private_network_monitors,
        opaque_errors: !config.allow_private_network_monitors,
        ..SsrfPolicy::default()
    });
    let progress_interval = overrides
        .progress_interval_override
        .unwrap_or_else(|| Duration::from_millis(config.discovery_progress_interval_ms));
    let scan_deadline = overrides
        .scan_timeout_override
        .unwrap_or_else(|| Duration::from_millis(config.discovery_scan_timeout_ms));
    let reporter =
        ScanProgressReporter::new(scan_id.to_string(), client.clone(), progress_interval);

    let cidr = scan
        .get("cidr")
        .or_else(|| scan.get("ipRange"))
        .or_else(|| scan.get("cidrRange"))
        .or_else(|| scan.get("targetRange"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let is_snmp_enabled = scan
        .get("isSnmpEnabled")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let is_netbios_enabled = scan
        .get("isNetbiosLookupEnabled")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let scan_label = scan
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&cidr)
        .to_string();

    let snmp_configs = if is_snmp_enabled {
        match resolve_snmp_configs(scan, &scan_label) {
            Ok(cfgs) => cfgs,
            Err(err) => {
                reporter.close(true).await;
                report_discovery_failure(client, scan_id, &err).await;
                return;
            }
        }
    } else {
        Vec::new()
    };

    let params = SubnetScanParams {
        cidr: cidr.clone(),
        is_snmp_enabled,
        snmp_configs: snmp_configs.clone(),
        max_concurrency_override: config.discovery_scan_concurrency,
        snmp_timeout_ms: overrides.snmp_timeout_ms.unwrap_or(2_000),
        fping_bin: overrides
            .fping_bin
            .clone()
            .unwrap_or_else(|| "fping".to_string()),
        force_ping_unavailable_for_tests: overrides.force_ping_unavailable,
        ssrf_policy: ssrf_policy.clone(),
        private_network_hint: Some(config.private_network_refusal_hint().to_string()),
    };

    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_for_sweep = Arc::clone(&cancel);
    let reporter_for_sweep = reporter.clone();
    let sweep_fut = sweep_subnet(&params, cancel_for_sweep, move |progress| {
        reporter_for_sweep.report(progress);
    });

    let mut result = match tokio::time::timeout(scan_deadline, sweep_fut).await {
        Ok(Ok(res)) => res,
        Ok(Err(err)) => {
            reporter.close(true).await;
            report_discovery_failure(client, scan_id, &err).await;
            return;
        }
        Err(_) => {
            cancel.store(true, Ordering::Relaxed);
            let mins = (scan_deadline.as_millis() as f64 / 60_000.0).round() as u64;
            let msg = format!(
                "The sweep of {cidr} did not finish within {mins} minutes and was abandoned. Narrow the scan target, or raise PROBE_DISCOVERY_SCAN_TIMEOUT_IN_MS on the probe if this range legitimately needs longer."
            );
            reporter.close(true).await;
            report_discovery_failure(client, scan_id, &msg).await;
            return;
        }
    };

    // Post-sweep Reverse DNS enrichment (outside sweep deadline, matching Node).
    // Never read probe `/etc/hosts` or query internal PTR resolvers unless private-network
    // discovery is permitted on this probe.
    let mut rdns_outcome = if ssrf_policy.allow_private_networks {
        let mut rdns_cfg = overrides.rdns_config.clone().unwrap_or_default();
        if rdns_cfg.total_budget_override_ms.is_none() && config.discovery_reverse_dns_budget_ms > 0
        {
            rdns_cfg.total_budget_override_ms = Some(config.discovery_reverse_dns_budget_ms);
        }
        Some(attach_reverse_dns_hostnames(&mut result.discovered_hosts, &rdns_cfg).await)
    } else {
        None
    };

    // Post-sweep NetBIOS enrichment (opt-in, refused on global probes, private IPv4 only).
    if is_netbios_enabled {
        if config.is_global_probe() || !ssrf_policy.allow_private_networks {
            let skipped = stamp_netbios_skipped_global_probe(&mut result.discovered_hosts);
            if skipped > 0 {
                result.is_netbios_lookup_skipped_on_global_probe = true;
            }
        } else {
            let mut nb_cfg = overrides.netbios_config.clone().unwrap_or_default();
            if config.discovery_netbios_max_hosts > 0 && overrides.netbios_config.is_none() {
                nb_cfg.max_hosts = config.discovery_netbios_max_hosts;
            }
            let nb_outcome = attach_netbios_names(&mut result.discovered_hosts, &nb_cfg).await;
            result.netbios_outcome = Some(nb_outcome);
        }
    }

    // Narrow reported reverse-DNS failure count to hosts still unnamed after NetBIOS (#3916).
    if let Some(ref mut outcome) = rdns_outcome {
        outcome.failed_address_count =
            outcome
                .failed_address_count
                .min(count_unnamed_hosts_whose_rdns_failed(
                    &result.discovered_hosts,
                ));
    }
    result.reverse_dns_outcome = rdns_outcome;

    let status_message = build_scan_status_message(&result, &snmp_configs);
    reporter.close(false).await;

    let final_payload = json!({
        "scanId": scan_id,
        "success": true,
        "statusMessage": status_message,
        "discoveredDevices": result.discovered_hosts,
        "scannedHostCount": result.scanned_host_count,
    });
    if let Err(err) = client.ingest_discovery_scan_result(final_payload).await {
        tracing::error!(scan_id, error = %err, "failed to upload discovery scan result");
    }
}

pub(super) async fn report_discovery_failure(
    client: &ProbeApiClient,
    scan_id: &str,
    message: &str,
) {
    // Deliberately omits `discoveredDevices` so already-uploaded partial hosts stay preserved.
    let payload = json!({
        "scanId": scan_id,
        "success": false,
        "statusMessage": clip_status_message(message),
    });
    if let Err(err) = client.ingest_discovery_scan_result(payload).await {
        tracing::error!(scan_id, error = %err, "failed to upload discovery scan failure report");
    }
}
