//! Subnet sweep orchestration, SNMP probing, progress reporting, and scan execution.

use super::resolvers::{
    can_ping_with_fping, count_unnamed_hosts_whose_rdns_failed, stamp_netbios_skipped_global_probe,
};
use super::status_message::clip_status_message;
use super::*;
use std::cmp::Reverse;
use std::collections::HashSet;
use tokio::time::MissedTickBehavior;

// ============================================================================
// 7. SubnetScanner and Progress Reporting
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
#[derive(Debug, Clone, Default)]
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

pub(super) fn is_snmp_timeout_error(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("timed out") || lower.contains("timeout")
}

/// One attempt at a host with one set of credentials: most addresses of a sweep never answer.
fn poll_config_of(host: &str, cfg: &DiscoverySnmpConfig, timeout_ms: u64) -> SnmpPollConfig {
    SnmpPollConfig {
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
    }
}

pub(super) async fn probe_host_with_snmp_config(
    poll_cfg: &SnmpPollConfig,
    snmp_config_id: &str,
) -> (Option<DiscoveredHost>, Option<String>) {
    let res = poll_snmp_monitor(poll_cfg).await;
    if res.is_online {
        let sys = res.system_info.as_ref();
        let discovered = DiscoveredHost {
            ip_address: poll_cfg.hostname.clone(),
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
            snmp_config_id: Some(snmp_config_id.to_string()),
            hardware: ScannedHardware::default(),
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

/// How often a running sweep says how far it is.
const PROGRESS_EVERY: Duration = Duration::from_secs(1);

/// The step a sweep is in, and how many of the step's addresses are done.
#[derive(Debug, Default)]
struct SweepStep {
    phase: &'static str,
    done: usize,
    total: usize,
}

/// What a sweep has done and found so far. Its workers write it down as they go, and each report
/// is read from it.
#[derive(Debug, Default)]
struct SweepRecord {
    step: Mutex<SweepStep>,
    is_ping_broken: AtomicBool,
    ping_failure_reason: Mutex<String>,
    ping_alive: Mutex<HashSet<String>>,
    discovered: Mutex<Vec<DiscoveredHost>>,
    probed_hosts: Mutex<HashSet<String>>,
    swept_hosts: Mutex<HashSet<String>>,
    snmp_error_counts: Mutex<BTreeMap<String, usize>>,
    success_by_config: Mutex<HashMap<String, usize>>,
    snmp_responder_count: AtomicUsize,
    snmp_error_host_count: AtomicUsize,
}

impl SweepRecord {
    fn of(params: &SubnetScanParams) -> Self {
        let no_success = params.snmp_configs.iter().map(|c| (c.id.clone(), 0));
        Self {
            is_ping_broken: AtomicBool::new(params.force_ping_unavailable_for_tests),
            success_by_config: Mutex::new(no_success.collect()),
            ..Self::default()
        }
    }

    fn begin_step(&self, phase: &'static str, total: usize) {
        *self.step.lock() = SweepStep {
            phase,
            done: 0,
            total,
        };
    }

    /// From now on the reports count the address as swept.
    fn mark_swept(&self, host: &str) {
        self.swept_hosts.lock().insert(host.to_string());
    }

    fn is_ping_available(&self) -> bool {
        !self.is_ping_broken.load(Ordering::Relaxed)
    }

    fn mark_ping_broken(&self, reason: &str) {
        if !self.is_ping_broken.swap(true, Ordering::Relaxed) {
            *self.ping_failure_reason.lock() = truncate_str(reason, SNMP_ERROR_EXCERPT_LEN);
        }
    }

    /// One address's answer to ping, however it was pinged. One that answered is still to be asked
    /// over SNMP when the scan does that.
    fn note_ping(&self, host: &str, is_alive: bool, is_snmp_enabled: bool) {
        if is_alive {
            self.ping_alive.lock().insert(host.to_string());
            if !is_snmp_enabled {
                let found = DiscoveredHost::ping_only(host.to_string());
                self.discovered.lock().push(found);
            }
        }
        if !is_alive || !is_snmp_enabled {
            self.mark_swept(host);
        }
        self.step.lock().done += 1;
    }

    /// How many hosts answered ping, while this probe can ping at all.
    fn responded_to_ping_count(&self) -> Option<usize> {
        self.is_ping_available()
            .then(|| self.ping_alive.lock().len())
    }

    fn hosts_by_address(&self) -> Vec<DiscoveredHost> {
        let mut found = self.discovered.lock().clone();
        sort_hosts_by_address(&mut found);
        found
    }

    fn progress(&self, is_snmp_enabled: bool, total_host_count: usize) -> SubnetScanProgress {
        let (phase, done, total) = {
            let step = self.step.lock();
            (step.phase, step.done, step.total)
        };
        SubnetScanProgress {
            swept_host_count: self.swept_hosts.lock().len(),
            phase,
            phase_completed_host_count: done,
            phase_total_host_count: total,
            total_host_count,
            discovered_hosts: self.hosts_by_address(),
            snmp_responder_count: self.snmp_responder_count.load(Ordering::Relaxed),
            responded_to_ping_count: self.responded_to_ping_count(),
            is_icmp_only_sweep: !is_snmp_enabled,
        }
    }
}

/// Runs the segmented ICMP + multi-credential SNMP sweep (`SubnetScanner.scan` parity). While it
/// runs, `on_progress` is told each second how far it is, so that one slow host does not hide what
/// is done, and at the end of each segment.
pub async fn sweep_subnet<F>(
    params: &SubnetScanParams,
    cancel: Arc<AtomicBool>,
    on_progress: F,
) -> Result<SubnetScanResult, String>
where
    F: FnMut(SubnetScanProgress) + Send,
{
    let hosts = validate_and_expand_scan_target(&params.cidr, MAX_SCAN_HOSTS)?;
    if hosts.is_empty() {
        return Err(format!(
            "Scan target expands to no addresses: {}",
            params.cidr
        ));
    }
    if params.is_snmp_enabled && params.snmp_configs.is_empty() {
        return Err(
            "This scan has no SNMP credentials to try. Edit the scan and add at least one set, or choose ICMP to run it as a ping sweep."
                .to_string(),
        );
    }

    let record = SweepRecord::of(params);
    let on_progress = Mutex::new(on_progress);
    let report = || {
        if !cancel.load(Ordering::Relaxed) {
            let progress = record.progress(params.is_snmp_enabled, hosts.len());
            let mut on_progress = on_progress.lock();
            (*on_progress)(progress);
        }
    };
    let mut sweep = std::pin::pin!(sweep_hosts(params, &hosts, &cancel, &record, &report));
    let mut each_second = tokio::time::interval(PROGRESS_EVERY);
    each_second.set_missed_tick_behavior(MissedTickBehavior::Delay);
    // The first tick is at once, when there is nothing to tell yet.
    each_second.reset();
    loop {
        tokio::select! {
            biased;
            result = &mut sweep => return result,
            _ = each_second.tick() => report(),
        }
    }
}

async fn sweep_hosts(
    params: &SubnetScanParams,
    hosts: &[String],
    cancel: &AtomicBool,
    record: &SweepRecord,
    report: &(dyn Fn() + Sync),
) -> Result<SubnetScanResult, String> {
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
    let mut ping = PingSweep {
        params,
        hosts,
        cancel,
        record,
        concurrency: icmp_concurrency,
        batch_host_count: segment_size * (ICMP_BATCH_SIZE / segment_size).max(1),
        batch_interval_ms: get_icmp_batch_interval_ms(icmp_concurrency),
        is_batch_available: true,
        batch_answered: HashSet::new(),
        batch_pinged_until: 0,
    };
    let snmp = SnmpSweep {
        params,
        cancel,
        record,
        concurrency: snmp_concurrency,
    };

    let mut segment_start = 0usize;
    while segment_start < hosts.len() {
        if cancel.load(Ordering::Relaxed) {
            return Err("Scan cancelled.".to_string());
        }
        let segment_end = (segment_start + segment_size).min(hosts.len());
        let segment = &hosts[segment_start..segment_end];

        // Phase 1: ICMP pre-sweep (fping batch -> per-host ping fallback).
        if record.is_ping_available() {
            record.begin_step("icmp", segment.len());
            ping.sweep_segment(segment_start, segment).await;
        }

        // Phase 2: SNMP probing of ping-alive hosts (or entire segment if ping unavailable).
        if params.is_snmp_enabled {
            let first_pass_hosts: Vec<String> = if record.is_ping_available() {
                let alive_g = record.ping_alive.lock();
                segment
                    .iter()
                    .filter(|h| alive_g.contains(*h))
                    .cloned()
                    .collect()
            } else {
                segment.to_vec()
            };
            if !first_pass_hosts.is_empty() {
                record.begin_step("snmp", first_pass_hosts.len());
                snmp.probe(&first_pass_hosts).await;
            }
        }
        report();

        if !params.is_snmp_enabled && !record.is_ping_available() {
            break;
        }
        segment_start = segment_end;
    }

    if cancel.load(Ordering::Relaxed) {
        return Err("Scan cancelled.".to_string());
    }

    if !params.is_snmp_enabled {
        return result_of_ping_sweep(hosts, record);
    }

    // Phase 3: ICMP-filtered fallback OR unprobed addresses when ping broke partway.
    let is_ping_available = record.is_ping_available();
    let skipped_hosts: Vec<String> = {
        let probed_g = record.probed_hosts.lock();
        hosts
            .iter()
            .filter(|h| !probed_g.contains(*h))
            .cloned()
            .collect()
    };
    let mut icmp_filtered_fallback_host_count = 0usize;
    if !skipped_hosts.is_empty()
        && (!is_ping_available || record.snmp_responder_count.load(Ordering::Relaxed) == 0)
    {
        if is_ping_available {
            icmp_filtered_fallback_host_count = skipped_hosts.len();
        }
        record.begin_step("snmp-fallback", skipped_hosts.len());
        for segment in skipped_hosts.chunks(segment_size) {
            if cancel.load(Ordering::Relaxed) {
                return Err("Scan cancelled.".to_string());
            }
            snmp.probe(segment).await;
            report();
        }
    }

    let scanned_ports: Vec<u16> = params
        .snmp_configs
        .iter()
        .map(|c| c.port)
        .collect::<BTreeSet<u16>>()
        .into_iter()
        .collect();
    let responder_count_by_config_id: BTreeMap<String, usize> = record
        .success_by_config
        .lock()
        .iter()
        .map(|(k, &v)| (k.clone(), v))
        .collect();
    // Of several that are equally common the first by its text, which is the same in each scan.
    let most_common_snmp_error = record
        .snmp_error_counts
        .lock()
        .iter()
        .min_by_key(|(_, &count)| Reverse(count))
        .map(|(error, _)| error.clone());

    Ok(SubnetScanResult {
        discovered_hosts: record.hosts_by_address(),
        scanned_host_count: hosts.len(),
        scanned_ports,
        responder_count_by_config_id,
        responded_to_ping_count: record.responded_to_ping_count(),
        snmp_error_host_count: record.snmp_error_host_count.load(Ordering::Relaxed),
        most_common_snmp_error,
        icmp_filtered_fallback_host_count,
        is_icmp_only_sweep: false,
        is_icmp_sweep_incomplete: false,
        reverse_dns_outcome: None,
        netbios_outcome: None,
        is_netbios_lookup_skipped_on_global_probe: false,
    })
}

/// What a scan that asks by ping alone found, or why it could not ask.
fn result_of_ping_sweep(
    hosts: &[String],
    record: &SweepRecord,
) -> Result<SubnetScanResult, String> {
    let alive_count = record.ping_alive.lock().len();
    if !record.is_ping_available() && alive_count == 0 {
        let reason = record.ping_failure_reason.lock();
        return Err(format!(
            "This scan checks ICMP only, but this probe could not send ICMP echo requests at all, so it has no way to find anything. The probe needs the ping program, and either the NET_RAW capability or a net.ipv4.ping_group_range that includes its user. OneUptime's own compose file and Helm chart see to that, so this usually means a hardened runtime took it away, or a custom probe image left iputils-ping out. Edit the scan and pick SNMP if this probe cannot be given ICMP at all. Ping reported: {}",
            if reason.is_empty() {
                "unknown error"
            } else {
                &reason
            }
        ));
    }
    Ok(SubnetScanResult {
        discovered_hosts: record.hosts_by_address(),
        scanned_host_count: hosts.len(),
        scanned_ports: Vec::new(),
        responder_count_by_config_id: BTreeMap::new(),
        responded_to_ping_count: Some(alive_count),
        snmp_error_host_count: 0,
        most_common_snmp_error: None,
        icmp_filtered_fallback_host_count: 0,
        is_icmp_only_sweep: true,
        is_icmp_sweep_incomplete: !record.is_ping_available(),
        reverse_dns_outcome: None,
        netbios_outcome: None,
        is_netbios_lookup_skipped_on_global_probe: false,
    })
}

/// The part of a sweep that pings: many addresses with one `fping`, or each with a `ping` of its
/// own where there is no `fping`, or it hears nobody.
struct PingSweep<'a> {
    params: &'a SubnetScanParams,
    hosts: &'a [String],
    cancel: &'a AtomicBool,
    record: &'a SweepRecord,
    concurrency: usize,
    batch_host_count: usize,
    batch_interval_ms: u64,
    is_batch_available: bool,
    batch_answered: HashSet<String>,
    batch_pinged_until: usize,
}

impl PingSweep<'_> {
    async fn sweep_segment(&mut self, segment_start: usize, segment: &[String]) {
        let is_snmp_enabled = self.params.is_snmp_enabled;
        if self.is_batch_available && segment_start >= self.batch_pinged_until {
            self.ping_batch(segment_start).await;
        }
        if self.is_batch_available {
            for host in segment {
                let is_alive = self.batch_answered.contains(host);
                self.record.note_ping(host, is_alive, is_snmp_enabled);
            }
            return;
        }
        let (cancel, record) = (self.cancel, self.record);
        stream::iter(segment)
            .for_each_concurrent(self.concurrency, |host| async move {
                if cancel.load(Ordering::Relaxed) || !record.is_ping_available() {
                    return;
                }
                match probe_host_ping(host).await {
                    Ok(is_alive) => record.note_ping(host, is_alive, is_snmp_enabled),
                    Err(err) => record.mark_ping_broken(&err),
                }
            })
            .await;
    }

    /// Pings the next addresses with one `fping`, from `start` on.
    async fn ping_batch(&mut self, start: usize) {
        if start == 0
            && !can_ping_with_fping(current_process_privileges(), &self.params.fping_bin).await
        {
            self.is_batch_available = false;
            return;
        }
        let end = (start + self.batch_host_count).min(self.hosts.len());
        let batch = &self.hosts[start..end];
        let answered =
            probe_hosts_fping(batch, self.batch_interval_ms, &self.params.fping_bin).await;
        match answered {
            Ok(Some(answered)) => {
                self.batch_answered = answered;
                self.batch_pinged_until = end;
            }
            Ok(None) => self.is_batch_available = false,
            Err(err) => {
                tracing::warn!(error = %err, "fping batch sweep failed; falling back to per-host ping");
                self.is_batch_available = false;
            }
        }
    }
}

/// The part of a sweep that asks over SNMP, with one set of credentials after the other until the
/// host answers one.
struct SnmpSweep<'a> {
    params: &'a SubnetScanParams,
    cancel: &'a AtomicBool,
    record: &'a SweepRecord,
    concurrency: usize,
}

impl SnmpSweep<'_> {
    async fn probe(&self, hosts: &[String]) {
        let Self {
            params,
            cancel,
            record,
            concurrency,
        } = *self;
        stream::iter(hosts.iter().cloned())
            .for_each_concurrent(concurrency.max(1), |host| async move {
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                record.probed_hosts.lock().insert(host.clone());
                let ordered = {
                    let counts = record.success_by_config.lock();
                    order_configs_by_success(&params.snmp_configs, &counts)
                };
                let mut host_errors: HashSet<String> = HashSet::new();
                let mut matched = false;
                for cfg in &ordered {
                    if cancel.load(Ordering::Relaxed) {
                        return;
                    }
                    let poll_cfg = poll_config_of(&host, cfg, params.snmp_timeout_ms);
                    let (found, err) = probe_host_with_snmp_config(&poll_cfg, &cfg.id).await;
                    if let Some(mut disc) = found {
                        record.snmp_responder_count.fetch_add(1, Ordering::Relaxed);
                        *record
                            .success_by_config
                            .lock()
                            .entry(cfg.id.clone())
                            .or_insert(0) += 1;
                        // A rule may import the host as soon as a report lists it, and names it
                        // then, by its MAC address for example. So none lists it without.
                        disc.hardware =
                            read_scanned_hardware(&poll_cfg, disc.sys_object_id.as_deref()).await;
                        record.discovered.lock().push(disc);
                        matched = true;
                        break;
                    }
                    if let Some(msg) = err {
                        host_errors.insert(msg);
                    }
                }
                if !matched {
                    if !host_errors.is_empty() {
                        record.snmp_error_host_count.fetch_add(1, Ordering::Relaxed);
                        let mut err_g = record.snmp_error_counts.lock();
                        for msg in host_errors {
                            *err_g.entry(msg).or_insert(0) += 1;
                        }
                    }
                    if record.ping_alive.lock().contains(&host) {
                        record
                            .discovered
                            .lock()
                            .push(DiscoveredHost::ping_only(host.clone()));
                    }
                }
                record.mark_swept(&host);
                record.step.lock().done += 1;
            })
            .await;
    }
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
}

/// Executes one claimed discovery scan end-to-end (`FetchScans.runScan` parity) and reports
/// partial progress plus final completion or failure to `POST /probe/discovery-scan/result`.
/// An error in the probe's own code ends that scan alone, which is reported as failed.
pub async fn execute_and_report_discovery_scan(
    config: &ProbeConfig,
    client: &ProbeApiClient,
    scan_id: &str,
    scan: &Value,
    overrides: &DiscoveryRunOverrides,
) {
    let run = run_and_report_discovery_scan(config, client, scan_id, scan, overrides);
    answer_for(client, scan_id, run).await;
}

/// Waits for the `run` of a scan, and reports the scan as failed when an error in the probe's own
/// code ended it.
pub(super) async fn answer_for(
    client: &ProbeApiClient,
    scan_id: &str,
    run: impl Future<Output = ()>,
) {
    let what = format!("Discovery scan {scan_id}");
    let ran = unreadable::checking(what, unreadable::part(run)).await;
    if ran.is_none() {
        report_discovery_failure(client, scan_id, SCAN_NOT_FINISHED).await;
    }
}

/// A scan is how a probe finds the machines of its own network, so it sweeps whatever range it
/// is given, whatever `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS` says. Only a probe OneUptime hosts,
/// where projects that do not trust each other share that network, runs none at all.
async fn run_and_report_discovery_scan(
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
    let mut rdns_cfg = overrides.rdns_config.clone().unwrap_or_default();
    if rdns_cfg.total_budget_override_ms.is_none() && config.discovery_reverse_dns_budget_ms > 0 {
        rdns_cfg.total_budget_override_ms = Some(config.discovery_reverse_dns_budget_ms);
    }
    let mut rdns_outcome =
        attach_reverse_dns_hostnames(&mut result.discovered_hosts, &rdns_cfg).await;

    // Post-sweep NetBIOS enrichment (opt-in, refused on global probes, private IPv4 only).
    if is_netbios_enabled {
        if config.is_global_probe() {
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
    rdns_outcome.failed_address_count =
        rdns_outcome
            .failed_address_count
            .min(count_unnamed_hosts_whose_rdns_failed(
                &result.discovered_hosts,
            ));
    result.reverse_dns_outcome = Some(rdns_outcome);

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

/// What is said of a scan that the probe's own code failed in.
const SCAN_NOT_FINISHED: &str = "The probe could not finish this scan. The probe's log says why.";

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mark_ping_broken_records_first_reason_once_and_truncates() {
        let record = SweepRecord::default();
        assert!(record.is_ping_available());
        let long_reason = "x".repeat(SNMP_ERROR_EXCERPT_LEN + 40);
        record.mark_ping_broken(&long_reason);
        assert!(!record.is_ping_available());
        let recorded = record.ping_failure_reason.lock().clone();
        assert_eq!(recorded.len(), SNMP_ERROR_EXCERPT_LEN + 3);
        assert!(recorded.ends_with('…'), "{recorded}");

        // Subsequent failures do not overwrite the initial root cause.
        record.mark_ping_broken("second reason");
        assert!(!record.ping_failure_reason.lock().contains("second reason"));
    }
}
