//! ICMP pre-sweep, Reverse DNS (PTR), and NetBIOS (NBSTAT) host name resolvers.

use super::scanner::truncate_str;
use super::*;
use futures::future::join_all;
use std::collections::{HashSet, VecDeque};

// ============================================================================
// 4. DiscoveryPing (`fping` batch + per-host `ping` fallback)
// ============================================================================

/// Computes sweep concurrency matching `SubnetScanner.getSweepConcurrency`.
pub fn get_sweep_concurrency(
    host_count: usize,
    max_concurrency: usize,
    override_conc: usize,
) -> usize {
    if override_conc > 0 {
        return override_conc.clamp(1, MAX_OVERRIDE_SWEEP_CONCURRENCY);
    }
    let sized =
        (host_count.saturating_mul(SECONDS_PER_DEAD_HOST)).div_ceil(TARGET_PASS_DURATION_SECS);
    sized
        .max(MIN_SWEEP_CONCURRENCY)
        .min(max_concurrency)
        .min(host_count.max(1))
}

/// Computes segment size matching `SubnetScanner.getSegmentSize`.
pub fn get_segment_size(concurrency: usize) -> usize {
    MIN_SEGMENT_SIZE.max(concurrency.saturating_mul(SEGMENT_WAVES))
}

/// Computes fping echo spacing matching `SubnetScanner.getIcmpBatchIntervalInMs`.
pub fn get_icmp_batch_interval_ms(icmp_concurrency: usize) -> u64 {
    let workers = u64::try_from(icmp_concurrency.max(1)).unwrap_or(1);
    1_000u64
        .div_ceil(workers)
        .clamp(1, FPING_DEFAULT_INTERVAL_MS)
}

/// Pings a batch of addresses using a single `fping` process (`DiscoveryPing.probeMany` parity).
/// Returns `Ok(None)` if `fping` is not installed (`NotFound`).
///
/// A system may let fping send its pings and keep the answers from it, and fping then ends as if
/// nobody were there. So where nobody answers, it has to hear this machine itself.
pub async fn probe_hosts_fping(
    hosts: &[String],
    interval_ms: u64,
    fping_bin: &str,
) -> Result<Option<HashSet<String>>, String> {
    if hosts.is_empty() {
        return Ok(Some(HashSet::new()));
    }
    let answered = run_fping(hosts, interval_ms, fping_bin).await?;
    if answered.as_ref().is_some_and(HashSet::is_empty)
        && hears_itself(fping_bin).await? == Some(false)
    {
        return Err(
            "fping hears nobody, not even this probe itself, so its answers were not used."
                .to_string(),
        );
    }
    Ok(answered)
}

/// Whether `fping` hears this machine itself answer. `None` where it is not installed.
async fn hears_itself(fping_bin: &str) -> Result<Option<bool>, String> {
    let itself = [Ipv4Addr::LOCALHOST.to_string()];
    let heard = run_fping(&itself, FPING_DEFAULT_INTERVAL_MS, fping_bin).await?;
    Ok(heard.map(|heard| !heard.is_empty()))
}

/// Whether a scan can ping its addresses with one `fping`, as far as can be told before.
///
/// Without raw sockets, which the Helm chart's probes do not have, an `fping` from before 5.2
/// hears no answer (#16332). The probe's own image has a newer one, but an image of somebody's
/// own may have Debian's 5.1. It shows that in two seconds when it is asked about this machine
/// itself, and with the first addresses of a large scan only after a minute.
pub(super) async fn can_ping_with_fping(
    privileges: Option<ProcessPrivilegeInfo>,
    fping_bin: &str,
) -> bool {
    if privileges.is_none_or(ProcessPrivilegeInfo::has_effective_net_raw) {
        return true;
    }
    // Any other failure shows at once with the addresses themselves, and is logged there.
    if hears_itself(fping_bin).await != Ok(Some(false)) {
        return true;
    }
    tracing::info!("This probe's fping hears no answers without raw sockets (the NET_RAW capability). From version 5.2 on it needs none. This scan runs one ping per address.");
    false
}

async fn run_fping(
    hosts: &[String],
    interval_ms: u64,
    fping_bin: &str,
) -> Result<Option<HashSet<String>>, String> {
    let asked: HashSet<&str> = hosts.iter().map(String::as_str).collect();
    let interval = interval_ms.max(1);
    let sending_ms = (hosts.len() as u64)
        .saturating_mul(BATCH_ECHOES_PER_HOST)
        .saturating_mul(interval);
    let deadline_ms = sending_ms
        .saturating_mul(2)
        .saturating_add(BATCH_ECHOES_PER_HOST * BATCH_REPLY_TIMEOUT_MS)
        .saturating_add(BATCH_DEADLINE_SLACK_MS);

    let mut cmd = Command::new(fping_bin);
    cmd.args([
        "-a",
        "-q",
        "-r",
        &(BATCH_ECHOES_PER_HOST - 1).to_string(),
        "-B",
        "1",
        "-t",
        &BATCH_REPLY_TIMEOUT_MS.to_string(),
        "-i",
        &interval.to_string(),
        "-f",
        "-",
    ])
    .env("LANG", "C")
    .env("LC_ALL", "C")
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .kill_on_drop(true);

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(format!("could not spawn {fping_bin}: {err}")),
    };

    let mut input = String::with_capacity(hosts.len() * 16);
    for h in hosts {
        input.push_str(h);
        input.push('\n');
    }
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(input.as_bytes()).await;
        let _ = stdin.shutdown().await;
    }

    let output =
        match tokio::time::timeout(Duration::from_millis(deadline_ms), child.wait_with_output())
            .await
        {
            Ok(Ok(out)) => out,
            Ok(Err(err)) => return Err(format!("fping wait error: {err}")),
            Err(_) => return Err("fping did not finish in time, so it was stopped.".to_string()),
        };

    let code = output.status.code();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if !matches!(code, Some(0) | Some(1)) {
        return Err(format!(
            "fping stopped with {}. It said: {}",
            code.map(|c| c.to_string())
                .unwrap_or_else(|| "signal".to_string()),
            stderr
        ));
    }
    if !stderr.is_empty() {
        return Err(format!(
            "fping reported an error, so its answers were not used. It said: {stderr}"
        ));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut answered = HashSet::new();
    for line in stdout.lines() {
        let host = line.trim();
        if host.is_empty() {
            continue;
        }
        if !asked.contains(host) {
            return Err(format!(
                "fping printed {host}, which it was not asked to ping, so its answers were not used."
            ));
        }
        answered.insert(host.to_string());
    }
    Ok(Some(answered))
}

/// Pings a single IPv4 host via OS `ping` (`DiscoveryPing.probe` parity).
/// Returns `Ok(true)` if alive, `Ok(false)` if unreachable, or `Err(...)` if `ping` is unusable.
pub async fn probe_host_ping(host: &str) -> Result<bool, String> {
    let mut cmd = Command::new("ping");
    #[cfg(target_os = "macos")]
    cmd.args(["-n", "-c", "1", "-W", "1000", "-t", "2", host]);
    #[cfg(not(target_os = "macos"))]
    cmd.args(["-n", "-c", "1", "-W", "1", "-w", "2", host]);
    cmd.env("LANG", "C")
        .env("LC_ALL", "C")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let output = match tokio::time::timeout(Duration::from_millis(2_500), cmd.output()).await {
        Ok(Ok(out)) => out,
        Ok(Err(err)) => {
            return Err(format!("ICMP ping is not usable: {err}"));
        }
        Err(_) => return Ok(false),
    };
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let combined = format!("{stdout}\n{stderr}").to_ascii_lowercase();
    if PING_FAILURE_MARKERS.iter().any(|m| combined.contains(m)) {
        let detail = if !stderr.trim().is_empty() {
            stderr.trim()
        } else {
            stdout.trim()
        };
        return Err(format!("ICMP ping is not usable: {detail}"));
    }
    Ok(output.status.success())
}

// ============================================================================
// 5. Reverse DNS Resolver (`ReverseDnsResolver.ts` parity)
// ============================================================================

/// Outcome of the post-sweep reverse DNS enrichment pass.
#[derive(Debug, Clone, Default)]
pub struct ReverseDnsOutcome {
    pub resolved_count: usize,
    pub address_count: usize,
    pub named_address_count: usize,
    pub not_looked_up_count: usize,
    pub failed_address_count: usize,
    pub is_time_budget_exhausted: bool,
    pub is_reverse_dns_available: bool,
    pub total_budget_ms: u64,
    pub failure_reason: Option<String>,
}

/// Computes the automatic reverse-DNS total budget in ms (`getReverseDnsTotalBudgetInMs` parity).
pub fn get_reverse_dns_total_budget_ms(
    address_count: usize,
    concurrency: usize,
    timeout_ms: u64,
) -> u64 {
    let conc = concurrency.max(1);
    let waves = u64::try_from(address_count.div_ceil(conc)).unwrap_or(u64::MAX);
    let base = waves.saturating_mul(timeout_ms.max(1));
    // 1.1x headroom without floating point precision issues.
    let with_headroom = base.saturating_add(base.div_ceil(10));
    with_headroom.clamp(
        DEFAULT_REVERSE_DNS_TOTAL_BUDGET_MS,
        MAX_AUTOMATIC_REVERSE_DNS_TOTAL_BUDGET_MS,
    )
}

/// Converts a canonical IPv4 address into `<d>.<c>.<b>.<a>.in-addr.arpa`.
pub fn to_reverse_lookup_name(ip: &str) -> Option<String> {
    let addr = ip.parse::<Ipv4Addr>().ok()?;
    if addr.to_string() != ip {
        return None;
    }
    Some(reverse_name(IpAddr::V4(addr)))
}

/// The name a PTR question about an address is asked under.
pub(crate) fn reverse_name(address: IpAddr) -> String {
    match address {
        IpAddr::V4(address) => {
            let [a, b, c, d] = address.octets();
            format!("{d}.{c}.{b}.{a}.in-addr.arpa")
        }
        IpAddr::V6(address) => {
            let digits = address.octets().into_iter().rev();
            let digits: String = digits
                .map(|octet| format!("{:x}.{:x}.", octet & 0x0f, octet >> 4))
                .collect();
            format!("{digits}ip6.arpa")
        }
    }
}

/// The name a hosts file gives each address: the first of its names that is one, on the first
/// line that has any. A file that cannot be read gives none.
pub(crate) fn hosts_file_names(path: &Path) -> HashMap<IpAddr, String> {
    let Ok(contents) = std::fs::read_to_string(path) else {
        return HashMap::new();
    };
    let mut names = HashMap::new();
    for line in contents.lines() {
        let stripped = line.split('#').next().unwrap_or("").trim();
        let mut parts = stripped.split_whitespace();
        let Some(address) = parts.next().and_then(|it| it.parse::<IpAddr>().ok()) else {
            continue;
        };
        if let Some(name) = parts.find_map(normalize_reverse_dns_name) {
            names.entry(address.to_canonical()).or_insert(name);
        }
    }
    names
}

#[derive(Debug, Clone)]
pub(super) enum PtrAttempt {
    Named(String),
    NoRecord,
    UnusableName,
    Failure {
        status: &'static str,
        server_responded: bool,
        reason: String,
    },
}

impl PtrAttempt {
    fn failure(status: &'static str, server_responded: bool, reason: &str) -> Self {
        Self::Failure {
            status,
            server_responded,
            reason: reason.to_string(),
        }
    }

    /// Whether a server said anything at all, be it that it could not tell.
    fn is_answer(&self) -> bool {
        !matches!(
            self,
            Self::Failure {
                server_responded: false,
                ..
            }
        )
    }
}

pub(super) async fn query_ptr_on_server(
    reverse_name: &str,
    server: SocketAddr,
    timeout: Duration,
) -> PtrAttempt {
    match query_dns_wire(server, reverse_name, DNS_PTR_TYPE, false, false, timeout).await {
        Ok(msg) => match msg.rcode {
            0 => {
                let mut saw_any = false;
                for ans in &msg.answers {
                    if ans.rtype == DNS_PTR_TYPE {
                        saw_any = true;
                        if let Some(clean) = normalize_reverse_dns_name(&ans.display_value) {
                            return PtrAttempt::Named(clean);
                        }
                    }
                }
                if saw_any {
                    PtrAttempt::UnusableName
                } else {
                    PtrAttempt::NoRecord
                }
            }
            3 => PtrAttempt::NoRecord, // NXDOMAIN
            2 => PtrAttempt::Failure {
                status: "server-failure",
                server_responded: true,
                reason: "SERVFAIL".to_string(),
            },
            5 => PtrAttempt::Failure {
                status: "refused",
                server_responded: true,
                reason: "REFUSED".to_string(),
            },
            other => PtrAttempt::Failure {
                status: "failed",
                server_responded: true,
                reason: format!("DNS RCODE {other}"),
            },
        },
        Err(DnsWireError::Transport(msg)) => {
            let lower = msg.to_ascii_lowercase();
            let status = if lower.contains("timed out") || lower.contains("timeout") {
                "timeout"
            } else if lower.contains("refused") || lower.contains("unreachable") {
                "unreachable"
            } else {
                "failed"
            };
            PtrAttempt::Failure {
                status,
                server_responded: false,
                reason: msg,
            }
        }
        Err(err) => PtrAttempt::Failure {
            status: "failed",
            server_responded: false,
            reason: err.to_string(),
        },
    }
}

/// How many DNS servers are asked for a name, one after the other.
const NAME_SERVERS_ASKED: usize = 2;

/// The names these addresses have in the hosts file, or else by the first DNS server that
/// answers. They are all looked up at once, and one that has no name `within` that time is left
/// out.
pub(crate) async fn names_of(
    addresses: impl IntoIterator<Item = IpAddr>,
    hosts_file: &Path,
    resolv_conf: &Path,
    within: Duration,
) -> HashMap<IpAddr, String> {
    let listed = &hosts_file_names(hosts_file);
    let servers = &system_dns_servers(resolv_conf).await;
    let lookups = addresses.into_iter().map(|address| async move {
        if let Some(name) = listed.get(&address) {
            return Some((address, name.clone()));
        }
        let name = tokio::time::timeout(within, name_by_dns(address, servers, within));
        Some((address, name.await.ok()??))
    });
    join_all(lookups).await.into_iter().flatten().collect()
}

async fn name_by_dns(address: IpAddr, servers: &[SocketAddr], within: Duration) -> Option<String> {
    let name = reverse_name(address);
    for server in servers.iter().take(NAME_SERVERS_ASKED) {
        match query_ptr_on_server(&name, *server, within / 2).await {
            PtrAttempt::Named(name) => return Some(name),
            PtrAttempt::NoRecord | PtrAttempt::UnusableName => return None,
            PtrAttempt::Failure { .. } => {}
        }
    }
    None
}

/// Configuration knobs for [`attach_reverse_dns_hostnames`].
#[derive(Debug, Clone)]
pub struct ReverseDnsConfig {
    pub total_budget_override_ms: Option<u64>,
    pub timeout_ms: u64,
    pub retry_timeout_ms: u64,
    pub concurrency: usize,
    pub failure_budget: usize,
    pub servers_override: Option<Vec<SocketAddr>>,
    pub hosts_file_override: Option<std::path::PathBuf>,
}

impl Default for ReverseDnsConfig {
    fn default() -> Self {
        Self {
            total_budget_override_ms: None,
            timeout_ms: DEFAULT_REVERSE_DNS_TIMEOUT_MS,
            retry_timeout_ms: DEFAULT_REVERSE_DNS_RETRY_TIMEOUT_MS,
            concurrency: DEFAULT_REVERSE_DNS_CONCURRENCY,
            failure_budget: DEFAULT_REVERSE_DNS_FAILURE_BUDGET,
            servers_override: None,
            hosts_file_override: None,
        }
    }
}

/// How a lookup asks the probe's DNS servers for the name of an address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PtrLookup {
    /// The first server alone, with a short wait: the first try for an address.
    Quick,
    /// Each server in turn, with a longer wait. That an address has no name counts only from the
    /// first one: a public server says so of every private address.
    Thorough,
    /// The same past a first server that has not answered yet: it goes last, and the servers that
    /// gave a private address its name go first and count as much as it does.
    PastSilentServer,
}

/// The reverse DNS pass after a scan, and what came of it so far.
struct ReverseDnsPass<'a> {
    cfg: &'a ReverseDnsConfig,
    /// The probe's DNS servers, in their order, as many as a lookup may ask.
    servers: Vec<SocketAddr>,
    deadline: Instant,
    /// The servers that gave a private address its name, which no public server does.
    naming_servers: Mutex<HashSet<SocketAddr>>,
    names: HashMap<String, String>,
    statuses: HashMap<String, &'static str>,
    /// The addresses whose first lookup failed. Each gets one more.
    failed_once: Vec<String>,
    has_answer: bool,
    /// First lookups that no server answered.
    unanswered_count: usize,
    not_looked_up_count: usize,
    is_time_budget_exhausted: bool,
    first_failure: Option<String>,
}

impl ReverseDnsPass<'_> {
    fn is_out_of_time(&self) -> bool {
        Instant::now() >= self.deadline
    }

    /// Whether so many lookups met silence, and none an answer, that the probe seems to have no
    /// DNS server that works.
    fn is_dns_unusable(&self) -> bool {
        !self.has_answer && self.unanswered_count >= self.cfg.failure_budget
    }

    async fn look_up(&self, ip: &str, lookup: PtrLookup) -> PtrAttempt {
        let Some(name) = to_reverse_lookup_name(ip) else {
            return PtrAttempt::failure("failed", true, "invalid IPv4 address");
        };
        let Some(&first) = self.servers.first() else {
            return PtrAttempt::failure("unreachable", false, "no DNS nameserver configured");
        };
        if lookup == PtrLookup::Quick {
            let timeout = Duration::from_millis(self.cfg.timeout_ms.max(1));
            return query_ptr_on_server(&name, first, timeout).await;
        }

        let timeout = Duration::from_millis(self.cfg.retry_timeout_ms.max(1));
        let is_past_silent = lookup == PtrLookup::PastSilentServer;
        let has_named = |server: &SocketAddr| self.naming_servers.lock().contains(server);
        let mut order = self.servers.clone();
        if is_past_silent {
            order.sort_by_key(|server| (!has_named(server), *server == first));
        }
        let mut failures: Vec<(SocketAddr, PtrAttempt)> = Vec::new();
        for (index, server) in order.into_iter().enumerate() {
            if index > 0 && self.is_out_of_time() {
                break;
            }
            let attempt = query_ptr_on_server(&name, server, timeout).await;
            match &attempt {
                PtrAttempt::Named(_) | PtrAttempt::UnusableName => {
                    if is_netbios_query_address_allowed(ip) {
                        self.naming_servers.lock().insert(server);
                    }
                    return attempt;
                }
                PtrAttempt::NoRecord
                    if server == first || (is_past_silent && has_named(&server)) =>
                {
                    return attempt;
                }
                PtrAttempt::NoRecord => {}
                PtrAttempt::Failure { .. } => failures.push((server, attempt)),
            }
        }
        // The failure of the first server that failed says most of the probe's DNS.
        let of_first = self.servers.iter().find_map(|server| {
            let at = failures.iter().position(|(failed, _)| failed == server)?;
            Some(failures.swap_remove(at).1)
        });
        of_first.unwrap_or_else(|| {
            PtrAttempt::failure("timeout", false, "the time for reverse DNS lookups ran out")
        })
    }

    /// Looks up `addresses` side by side.
    async fn look_up_each(&self, addresses: &[String], lookup: PtrLookup) -> Vec<PtrAttempt> {
        join_all(addresses.iter().map(|ip| self.look_up(ip, lookup))).await
    }

    /// Keeps the name of `ip`, or why it has none. False when the lookup failed.
    fn keep(&mut self, ip: &str, attempt: PtrAttempt) -> bool {
        let status = match attempt {
            PtrAttempt::Named(name) => {
                self.statuses.remove(ip);
                self.names.insert(ip.to_string(), name);
                return true;
            }
            PtrAttempt::NoRecord => "no-record",
            PtrAttempt::UnusableName => "unusable-name",
            PtrAttempt::Failure { status, reason, .. } => {
                self.statuses.insert(ip.to_string(), status);
                self.first_failure
                    .get_or_insert_with(|| truncate_str(&reason, 200));
                return false;
            }
        };
        self.statuses.insert(ip.to_string(), status);
        true
    }

    /// Before the pass ends because nobody answers, three addresses are asked of every server,
    /// with more time (`rescueFromBreaker`): the first that failed, and the next and the last of
    /// `left`, as all lookups so far may lie in a zone that nobody answers for. True when one of
    /// them got its name, or a "no such name" that counts.
    async fn finds_another_way(&mut self, left: &mut VecDeque<String>) -> bool {
        if self.servers.is_empty() {
            return false;
        }
        let failed = (!self.failed_once.is_empty()).then(|| self.failed_once.remove(0));
        let asked: Vec<String> = [failed.clone(), left.pop_front(), left.pop_back()]
            .into_iter()
            .flatten()
            .collect();
        let attempts = self.look_up_each(&asked, PtrLookup::PastSilentServer).await;
        for (ip, attempt) in asked.into_iter().zip(attempts) {
            if self.keep(&ip, attempt) {
                self.has_answer = true;
            } else if failed.as_ref() != Some(&ip) {
                self.failed_once.push(ip);
            }
        }
        if self.has_answer {
            tracing::warn!(
                reason = self.first_failure,
                "the probe's first DNS server did not answer the reverse DNS lookups of a scan; the others are asked before it now"
            );
        }
        self.has_answer
    }

    fn skip(&mut self, addresses: VecDeque<String>, status: &'static str) {
        self.not_looked_up_count += addresses.len();
        let skipped = addresses.into_iter().map(|ip| (ip, status));
        self.statuses.extend(skipped);
    }

    /// Looks up `left` in waves, and once more what failed. No wave begins after the deadline.
    async fn run(&mut self, mut left: VecDeque<String>) {
        let concurrency = self.cfg.concurrency.max(1);
        let (mut first_lookup, mut second_lookup) = (PtrLookup::Quick, PtrLookup::Thorough);
        while !left.is_empty() {
            if self.is_out_of_time() {
                self.is_time_budget_exhausted = true;
                return self.skip(left, "skipped-time-budget");
            }
            if self.is_dns_unusable() {
                if !self.finds_another_way(&mut left).await {
                    return self.skip(left, "skipped-no-resolver");
                }
                first_lookup = PtrLookup::PastSilentServer;
                second_lookup = PtrLookup::PastSilentServer;
                continue;
            }
            let wave: Vec<String> = left.drain(..concurrency.min(left.len())).collect();
            let attempts = self.look_up_each(&wave, first_lookup).await;
            for (ip, attempt) in wave.into_iter().zip(attempts) {
                if attempt.is_answer() {
                    self.has_answer = true;
                } else {
                    self.unanswered_count += 1;
                }
                if !self.keep(&ip, attempt) {
                    self.failed_once.push(ip);
                }
            }
        }
        let failed = std::mem::take(&mut self.failed_once);
        for wave in failed.chunks(concurrency) {
            if self.is_out_of_time() {
                return;
            }
            let attempts = self.look_up_each(wave, second_lookup).await;
            for (ip, attempt) in wave.iter().zip(attempts) {
                self.has_answer |= attempt.is_answer();
                self.keep(ip, attempt);
            }
        }
    }
}

/// Enriches `hosts` with `dns_hostname` (and `dns_hostname_status` when unnamed). Never fails.
pub async fn attach_reverse_dns_hostnames(
    hosts: &mut [DiscoveredHost],
    cfg: &ReverseDnsConfig,
) -> ReverseDnsOutcome {
    let mut distinct_ips: Vec<String> = Vec::new();
    let mut seen_ips: HashSet<String> = HashSet::new();
    for h in hosts.iter() {
        if seen_ips.insert(h.ip_address.clone()) {
            distinct_ips.push(h.ip_address.clone());
        }
    }
    let address_count = distinct_ips.len();
    let total_budget_ms = cfg
        .total_budget_override_ms
        .filter(|&v| v > 0)
        .unwrap_or_else(|| {
            get_reverse_dns_total_budget_ms(address_count, cfg.concurrency, cfg.timeout_ms)
        });
    if address_count == 0 {
        return ReverseDnsOutcome {
            is_reverse_dns_available: true,
            total_budget_ms,
            ..ReverseDnsOutcome::default()
        };
    }

    let hosts_file = cfg
        .hosts_file_override
        .as_deref()
        .unwrap_or(Path::new("/etc/hosts"));
    let hosts_names = hosts_file_names(hosts_file);

    let servers: Vec<SocketAddr> = match &cfg.servers_override {
        Some(list) => list.clone(),
        None => system_dns_servers(Path::new("/etc/resolv.conf")).await,
    };
    let mut pass = ReverseDnsPass {
        cfg,
        servers: servers
            .into_iter()
            .take(MAX_REVERSE_DNS_RETRY_SERVERS)
            .collect(),
        deadline: Instant::now() + Duration::from_millis(total_budget_ms),
        naming_servers: Mutex::default(),
        names: HashMap::new(),
        statuses: HashMap::new(),
        failed_once: Vec::new(),
        has_answer: false,
        unanswered_count: 0,
        not_looked_up_count: 0,
        is_time_budget_exhausted: false,
        first_failure: None,
    };
    let mut to_query = VecDeque::new();
    for ip in distinct_ips {
        let local_name = ip.parse().ok().and_then(|ip: IpAddr| hosts_names.get(&ip));
        if let Some(local_name) = local_name {
            pass.names.insert(ip, local_name.clone());
        } else {
            to_query.push_back(ip);
        }
    }
    pass.run(to_query).await;

    let mut resolved_count = 0usize;
    for host in hosts.iter_mut() {
        if let Some(name) = pass.names.get(&host.ip_address) {
            host.dns_hostname = Some(name.clone());
            host.dns_hostname_status = None;
            resolved_count += 1;
        } else if !host.has_usable_sys_name() {
            if let Some(&status) = pass.statuses.get(&host.ip_address) {
                host.dns_hostname_status = Some(status.to_string());
            }
        }
    }

    let failed_address_count = pass
        .statuses
        .values()
        .filter(|&&st| {
            matches!(
                st,
                "timeout" | "server-failure" | "refused" | "unreachable" | "failed"
            )
        })
        .count();

    ReverseDnsOutcome {
        resolved_count,
        address_count,
        named_address_count: pass.names.len(),
        not_looked_up_count: pass.not_looked_up_count,
        failed_address_count,
        is_time_budget_exhausted: pass.is_time_budget_exhausted,
        is_reverse_dns_available: !pass.is_dns_unusable(),
        total_budget_ms,
        failure_reason: pass.first_failure,
    }
}

// ============================================================================
// 6. NetBIOS NBSTAT Resolver (`NetbiosNameResolver.ts` parity)
// ============================================================================

/// Outcome of the post-sweep NetBIOS NBSTAT enrichment pass.
#[derive(Debug, Clone, Default)]
pub struct NetbiosOutcome {
    pub resolved_count: usize,
    pub candidate_address_count: usize,
    pub named_address_count: usize,
    pub eligible_address_count: usize,
    pub queried_address_count: usize,
    pub is_host_cap_reached: bool,
    pub max_hosts: usize,
    pub is_time_budget_exhausted: bool,
    pub total_budget_ms: u64,
    pub failure_reason: Option<String>,
}

/// Computes the automatic NetBIOS total budget in ms (`getNetbiosTotalBudgetInMs` parity).
pub fn get_netbios_total_budget_ms(
    target_count: usize,
    send_interval_ms: u64,
    per_host_timeout_ms: u64,
    retry_passes: usize,
) -> u64 {
    let passes = u64::try_from(1 + retry_passes).unwrap_or(2);
    let one_pass = u64::try_from(target_count.saturating_sub(1))
        .unwrap_or(0)
        .saturating_mul(send_interval_ms)
        .saturating_add(per_host_timeout_ms);
    let base = passes.saturating_mul(one_pass);
    // 1.25x headroom.
    let with_headroom = base.saturating_add(base.div_ceil(4));
    with_headroom.clamp(
        DEFAULT_NETBIOS_TOTAL_BUDGET_MS,
        MAX_AUTOMATIC_NETBIOS_TOTAL_BUDGET_MS,
    )
}

/// Configuration knobs for [`attach_netbios_names`].
#[derive(Debug, Clone)]
pub struct NetbiosConfig {
    pub port: u16,
    pub per_host_timeout_ms: u64,
    pub send_interval_ms: u64,
    pub max_hosts: usize,
    pub retry_passes: usize,
    pub total_budget_override_ms: Option<u64>,
    /// Test-only override allowing 127.0.0.1 loopback responders. Production always sets `false`.
    pub allow_loopback_for_tests: bool,
}

impl Default for NetbiosConfig {
    fn default() -> Self {
        Self {
            port: NETBIOS_NAME_SERVICE_PORT,
            per_host_timeout_ms: DEFAULT_NETBIOS_PER_HOST_TIMEOUT_MS,
            send_interval_ms: DEFAULT_NETBIOS_SEND_INTERVAL_MS,
            max_hosts: DEFAULT_NETBIOS_MAX_HOSTS,
            retry_passes: DEFAULT_NETBIOS_RETRY_PASSES,
            total_budget_override_ms: None,
            allow_loopback_for_tests: false,
        }
    }
}

pub(super) struct NetbiosHostState {
    addr: SocketAddr,
    tx_id: u16,
    query: [u8; NBSTAT_QUERY_LENGTH],
    has_queried: bool,
    has_responded: bool,
    send_count: usize,
    failed_send_count: usize,
    resolved_name: Option<String>,
}

/// Enriches hosts without a usable `sys_name` via unicast UDP NBSTAT. Never fails.
pub async fn attach_netbios_names(
    hosts: &mut [DiscoveredHost],
    cfg: &NetbiosConfig,
) -> NetbiosOutcome {
    // Ask every host with no usable SNMP sysName, prioritizing hosts that also have no PTR name first.
    let mut candidate_ips: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for pass_unnamed_only in [true, false] {
        for h in hosts.iter() {
            if h.has_usable_sys_name() {
                continue;
            }
            let has_dns = h.dns_hostname.is_some();
            if pass_unnamed_only && has_dns {
                continue;
            }
            if seen.insert(h.ip_address.clone()) {
                candidate_ips.push(h.ip_address.clone());
            }
        }
    }

    let candidate_address_count = candidate_ips.len();
    let max_hosts = cfg.max_hosts.max(1);
    let mut eligible_ips = Vec::new();
    let mut status_by_ip: HashMap<String, &'static str> = HashMap::new();

    for ip in &candidate_ips {
        let allowed = is_netbios_query_address_allowed(ip)
            || (cfg.allow_loopback_for_tests && ip == "127.0.0.1");
        if allowed {
            eligible_ips.push(ip.clone());
        } else {
            status_by_ip.insert(ip.clone(), "skipped-ineligible-address");
        }
    }

    let eligible_address_count = eligible_ips.len();
    let is_host_cap_reached = eligible_address_count > max_hosts;
    let target_ips: Vec<String> = if is_host_cap_reached {
        for capped in &eligible_ips[max_hosts..] {
            status_by_ip.insert(capped.clone(), "skipped-host-cap");
        }
        eligible_ips[..max_hosts].to_vec()
    } else {
        eligible_ips
    };

    let total_budget_ms = cfg.total_budget_override_ms.unwrap_or_else(|| {
        get_netbios_total_budget_ms(
            target_ips.len(),
            cfg.send_interval_ms,
            cfg.per_host_timeout_ms,
            cfg.retry_passes,
        )
    });

    if target_ips.is_empty() {
        apply_netbios_results(hosts, &HashMap::new(), &status_by_ip);
        return NetbiosOutcome {
            candidate_address_count,
            eligible_address_count,
            is_host_cap_reached,
            max_hosts,
            total_budget_ms,
            ..NetbiosOutcome::default()
        };
    }

    let sock = match UdpSocket::bind("0.0.0.0:0").await {
        Ok(s) => s,
        Err(err) => {
            for ip in &target_ips {
                status_by_ip.insert(ip.clone(), "skipped");
            }
            apply_netbios_results(hosts, &HashMap::new(), &status_by_ip);
            return NetbiosOutcome {
                candidate_address_count,
                eligible_address_count,
                is_host_cap_reached,
                max_hosts,
                total_budget_ms,
                failure_reason: Some(truncate_str(&err.to_string(), 200)),
                ..NetbiosOutcome::default()
            };
        }
    };

    let mut states: HashMap<String, NetbiosHostState> = HashMap::with_capacity(target_ips.len());
    for ip in &target_ips {
        if let Ok(v4) = ip.parse::<Ipv4Addr>() {
            let tx_id: u16 = rand::thread_rng().gen();
            states.insert(
                ip.clone(),
                NetbiosHostState {
                    addr: SocketAddr::from((v4, cfg.port)),
                    tx_id,
                    query: encode_nbstat_query(tx_id),
                    has_queried: false,
                    has_responded: false,
                    send_count: 0,
                    failed_send_count: 0,
                    resolved_name: None,
                },
            );
        }
    }

    let deadline = Instant::now() + Duration::from_millis(total_budget_ms);
    let mut is_time_budget_exhausted = false;
    let mut buf = [0u8; 2048];
    let total_passes = 1 + cfg.retry_passes;

    for _pass in 0..total_passes {
        let pending_ips: Vec<String> = target_ips
            .iter()
            .filter(|ip| states.get(*ip).is_some_and(|st| !st.has_responded))
            .cloned()
            .collect();
        if pending_ips.is_empty() {
            break;
        }
        for (i, ip) in pending_ips.iter().enumerate() {
            if Instant::now() >= deadline {
                is_time_budget_exhausted = true;
                break;
            }
            if let Some(st) = states.get_mut(ip) {
                if st.has_responded {
                    continue;
                }
                st.send_count += 1;
                match sock.send_to(&st.query, st.addr).await {
                    Ok(_) => st.has_queried = true,
                    Err(_) => st.failed_send_count += 1,
                }
            }
            // Drain replies while pacing sends so kernel buffers don't drop datagrams.
            if i + 1 < pending_ips.len() && cfg.send_interval_ms > 0 {
                let pace_until =
                    (Instant::now() + Duration::from_millis(cfg.send_interval_ms)).min(deadline);
                drain_nbstat_replies(&sock, &mut buf, &mut states, cfg.port, pace_until).await;
            } else {
                drain_nbstat_replies_nonblocking(&sock, &mut buf, &mut states, cfg.port);
            }
        }
        if is_time_budget_exhausted {
            break;
        }
        let listen_until =
            (Instant::now() + Duration::from_millis(cfg.per_host_timeout_ms)).min(deadline);
        drain_nbstat_replies(&sock, &mut buf, &mut states, cfg.port, listen_until).await;
        if Instant::now() >= deadline && states.values().any(|st| !st.has_responded) {
            is_time_budget_exhausted = true;
            break;
        }
    }

    let mut name_by_ip: HashMap<String, String> = HashMap::new();
    let mut queried_address_count = 0usize;
    for (ip, st) in states {
        if st.has_queried {
            queried_address_count += 1;
        }
        if let Some(name) = st.resolved_name {
            name_by_ip.insert(ip, name);
        } else if st.has_responded {
            status_by_ip.insert(ip, "no-usable-name");
        } else if st.send_count == 0 {
            status_by_ip.insert(ip, "skipped");
        } else if st.failed_send_count >= st.send_count {
            status_by_ip.insert(ip, "send-failed");
        } else {
            status_by_ip.insert(ip, "no-reply");
        }
    }

    let resolved_count = apply_netbios_results(hosts, &name_by_ip, &status_by_ip);
    NetbiosOutcome {
        resolved_count,
        candidate_address_count,
        named_address_count: name_by_ip.len(),
        eligible_address_count,
        queried_address_count,
        is_host_cap_reached,
        max_hosts,
        is_time_budget_exhausted,
        total_budget_ms,
        failure_reason: None,
    }
}

pub(super) fn process_nbstat_datagram(
    datagram: &[u8],
    peer: SocketAddr,
    expected_port: u16,
    states: &mut HashMap<String, NetbiosHostState>,
) {
    if peer.port() != expected_port {
        return;
    }
    let ip = peer.ip().to_string();
    let Some(st) = states.get_mut(&ip) else {
        return;
    };
    if st.has_responded {
        return;
    }
    let Some(parsed) = parse_nbstat_response(datagram) else {
        return;
    };
    if parsed.transaction_id != st.tx_id {
        return;
    }
    st.has_responded = true;
    st.resolved_name = choose_netbios_name(&parsed.names);
}

pub(super) fn drain_nbstat_replies_nonblocking(
    sock: &UdpSocket,
    buf: &mut [u8],
    states: &mut HashMap<String, NetbiosHostState>,
    expected_port: u16,
) {
    while let Ok((len, peer)) = sock.try_recv_from(buf) {
        process_nbstat_datagram(&buf[..len], peer, expected_port, states);
    }
}

pub(super) async fn drain_nbstat_replies(
    sock: &UdpSocket,
    buf: &mut [u8],
    states: &mut HashMap<String, NetbiosHostState>,
    expected_port: u16,
    until: Instant,
) {
    while states.values().any(|st| !st.has_responded) {
        let now = Instant::now();
        if now >= until {
            break;
        }
        let rem = until.saturating_duration_since(now);
        match tokio::time::timeout(rem, sock.recv_from(buf)).await {
            Ok(Ok((len, peer))) => {
                process_nbstat_datagram(&buf[..len], peer, expected_port, states);
            }
            Ok(Err(_)) | Err(_) => break,
        }
    }
}

pub(super) fn apply_netbios_results(
    hosts: &mut [DiscoveredHost],
    name_by_ip: &HashMap<String, String>,
    status_by_ip: &HashMap<String, &'static str>,
) -> usize {
    let mut resolved = 0usize;
    for h in hosts.iter_mut() {
        if h.has_usable_sys_name() {
            continue;
        }
        if let Some(name) = name_by_ip.get(&h.ip_address) {
            h.netbios_name = Some(name.clone());
            h.netbios_name_status = None;
            resolved += 1;
        } else if let Some(&st) = status_by_ip.get(&h.ip_address) {
            h.netbios_name_status = Some(st.to_string());
        }
    }
    resolved
}

pub(super) fn stamp_netbios_skipped_global_probe(hosts: &mut [DiscoveredHost]) -> usize {
    let mut count = 0usize;
    for h in hosts.iter_mut() {
        if !h.has_usable_sys_name() && h.dns_hostname.is_none() && h.netbios_name.is_none() {
            h.netbios_name_status = Some("skipped-global-probe".to_string());
            count += 1;
        }
    }
    count
}

pub(super) fn count_unnamed_hosts_whose_rdns_failed(hosts: &[DiscoveredHost]) -> usize {
    let mut ips = HashSet::new();
    for h in hosts {
        if !h.has_usable_sys_name() && h.dns_hostname.is_none() && h.netbios_name.is_none() {
            if let Some(st) = h.dns_hostname_status.as_deref() {
                if matches!(
                    st,
                    "timeout" | "server-failure" | "refused" | "unreachable" | "failed"
                ) {
                    ips.insert(h.ip_address.as_str());
                }
            }
        }
    }
    ips.len()
}
