//! SSRF IP validation, bounded body reading, and network/TLS/proxy error classification.

use super::*;

/// Classifies a literal IPv4 address using Node `DataSourceEgressGuard.checkIpv4`'s exact
/// reason strings and whether the block is private-network-only (so the private-network hint
/// applies).
pub(super) fn ipv4_refusal_verdict(
    ip: Ipv4Addr,
    allow_private: bool,
) -> Option<(&'static str, bool)> {
    let o = ip.octets();
    if o == [255, 255, 255, 255] {
        return Some(("broadcast address", false));
    }
    if o[0] == 127 {
        return Some(("loopback address", false));
    }
    if o[0] == 169 && o[1] == 254 {
        return Some(("link-local address (cloud metadata range)", false));
    }
    if o == [100, 100, 100, 200] || o == [192, 0, 0, 192] {
        return Some(("cloud metadata address", false));
    }
    if o == [168, 63, 129, 16] {
        return Some(("cloud platform metadata address", false));
    }
    if o[0] == 0 {
        return Some(("unspecified address", false));
    }
    if (224..=239).contains(&o[0]) {
        return Some(("multicast address", false));
    }
    if o[0] >= 240 {
        return Some(("reserved address", false));
    }
    if !allow_private {
        if o[0] == 10 || (o[0] == 172 && (16..=31).contains(&o[1])) || (o[0] == 192 && o[1] == 168)
        {
            return Some(("private network address", true));
        }
        if o[0] == 100 && (64..=127).contains(&o[1]) {
            return Some(("carrier-grade NAT address", true));
        }
        if o[0] == 192 && o[1] == 0 && o[2] == 0 {
            return Some(("IETF protocol assignment address", true));
        }
        if o[0] == 198 && (18..=19).contains(&o[1]) {
            return Some(("benchmarking address", true));
        }
        if (o[0] == 192 && o[1] == 0 && o[2] == 2)
            || (o[0] == 198 && o[1] == 51 && o[2] == 100)
            || (o[0] == 203 && o[1] == 0 && o[2] == 113)
        {
            return Some(("documentation address", true));
        }
        if o[0] == 34 && o[1] == 118 && (o[2] & 0xf0) == 224 {
            return Some(("GKE cluster service address", true));
        }
    }
    None
}

/// Classifies a literal IPv6 address using Node `DataSourceEgressGuard.checkIpv6`'s exact
/// reason strings and whether the block is private-network-only.
pub(super) fn ipv6_refusal_verdict(
    ip: Ipv6Addr,
    allow_private: bool,
) -> Option<(&'static str, bool)> {
    let s = ip.segments();
    // IPv4-mapped (::ffff:a.b.c.d) or NAT64 (64:ff9b::/96)
    if (s[0..5] == [0, 0, 0, 0, 0] && s[5] == 0xffff)
        || (s[0] == 0x0064 && s[1] == 0xff9b && s[2..6] == [0, 0, 0, 0])
    {
        let embedded = Ipv4Addr::new(
            (s[6] >> 8) as u8,
            (s[6] & 0xff) as u8,
            (s[7] >> 8) as u8,
            (s[7] & 0xff) as u8,
        );
        return ipv4_refusal_verdict(embedded, allow_private);
    }
    if ip.is_unspecified() {
        return Some(("unspecified address", false));
    }
    if ip.is_loopback() {
        return Some(("loopback address", false));
    }
    if (s[0] == 0xfd00 && s[1] == 0x0ec2) || s == [0xfd20, 0x00ce, 0, 0, 0, 0, 0, 0x0254] {
        return Some(("cloud metadata address", false));
    }
    // RFC 8215 64:ff9b:1::/48 and RFC 2765 ::ffff:0:0:0/96
    if (s[0] == 0x0064 && s[1] == 0xff9b && s[2] == 0x0001)
        || (s[0..4] == [0, 0, 0, 0] && s[4] == 0xffff && s[5] == 0)
    {
        return Some(("IPv4 translation address", false));
    }
    // Deprecated IPv4-compatible ::/96
    if s[0..6] == [0, 0, 0, 0, 0, 0] {
        let embedded = Ipv4Addr::new(
            (s[6] >> 8) as u8,
            (s[6] & 0xff) as u8,
            (s[7] >> 8) as u8,
            (s[7] & 0xff) as u8,
        );
        return ipv4_refusal_verdict(embedded, allow_private);
    }
    // 6to4 (2002::/16)
    if s[0] == 0x2002 {
        let embedded = Ipv4Addr::new(
            (s[1] >> 8) as u8,
            (s[1] & 0xff) as u8,
            (s[2] >> 8) as u8,
            (s[2] & 0xff) as u8,
        );
        return ipv4_refusal_verdict(embedded, allow_private);
    }
    // Teredo (2001:0000::/32)
    if s[0] == 0x2001 && s[1] == 0 {
        let srv = Ipv4Addr::new(
            (s[2] >> 8) as u8,
            (s[2] & 0xff) as u8,
            (s[3] >> 8) as u8,
            (s[3] & 0xff) as u8,
        );
        let cli = Ipv4Addr::new(
            ((s[6] ^ 0xffff) >> 8) as u8,
            ((s[6] ^ 0xffff) & 0xff) as u8,
            ((s[7] ^ 0xffff) >> 8) as u8,
            ((s[7] ^ 0xffff) & 0xff) as u8,
        );
        let left = ipv4_refusal_verdict(srv, allow_private);
        let right = ipv4_refusal_verdict(cli, allow_private);
        return match (left, right) {
            (Some((r, false)), _) => Some((r, false)),
            (_, Some((r, false))) => Some((r, false)),
            (Some(v), _) => Some(v),
            (_, Some(v)) => Some(v),
            (None, None) => None,
        };
    }
    if (s[0] & 0xffc0) == 0xfe80 {
        return Some(("link-local address", false));
    }
    if (s[0] & 0xff00) == 0xff00 {
        return Some(("multicast address", false));
    }
    if !allow_private {
        if (s[0] & 0xfe00) == 0xfc00 || (s[0] & 0xffc0) == 0xfec0 {
            return Some(("private network address", true));
        }
        if s[0] == 0x2001 && s[1] == 0x0db8 {
            return Some(("documentation address", true));
        }
        if s[0..4] == [0x2600, 0x2d00, 0, 4] {
            return Some(("GKE cluster service address", true));
        }
    }
    None
}

/// Formats Node's exact `DataSourceEgressGuard` refusal wording for a blocked literal IP address.
///
/// Echoing a literal IP leaks no DNS information (it only names what the monitor itself
/// configured), matching `EgressGuard.ts` (`Monitor target host <ip> is not allowed: <reason>.`).
pub(crate) fn format_literal_ip_refusal(
    target_label: &str,
    ip: IpAddr,
    allow_private: bool,
    private_network_hint: Option<&str>,
) -> Option<String> {
    let reason = address_refusal_reason(ip, allow_private, private_network_hint)?;
    Some(format!("{target_label} host {ip} is not allowed: {reason}"))
}

/// Why the probe does not connect to `ip`, as the end of a sentence: what kind of address it
/// is, and which setting allows it when one does.
fn address_refusal_reason(
    ip: IpAddr,
    allow_private: bool,
    private_network_hint: Option<&str>,
) -> Option<String> {
    let (reason, is_private) = match ip {
        IpAddr::V4(v4) => ipv4_refusal_verdict(v4, allow_private)?,
        IpAddr::V6(v6) => ipv6_refusal_verdict(v6, allow_private)?,
    };
    let hint = private_network_hint.filter(|_| is_private).unwrap_or("");
    Some(format!("{reason}.{hint}"))
}

pub(super) fn is_ipv6_destination(bare_host: &str, resolved_ips: &[IpAddr]) -> bool {
    if !resolved_ips.is_empty() {
        return resolved_ips.iter().all(IpAddr::is_ipv6);
    }
    bare_host.parse::<IpAddr>().is_ok_and(|ip| ip.is_ipv6())
}

pub(super) fn is_private_only_ssrf_block(
    policy: &SsrfPolicy,
    bare_host: &str,
    resolved_ips: &[IpAddr],
) -> bool {
    let tier = policy.tier_of_name(bare_host);
    if policy.allow_private_networks || tier == AddressTier::Forbidden {
        return false;
    }
    if policy.allowlist.iter().any(|e| e.matches_host(bare_host)) {
        return false;
    }
    if resolved_ips.is_empty() {
        return tier == AddressTier::Private;
    }
    let mut saw_private = false;
    for &ip in resolved_ips {
        if policy.allowlist.iter().any(|e| e.matches_ip(ip)) {
            continue;
        }
        match classify_ip(ip) {
            AddressTier::Forbidden => return false,
            AddressTier::Private => saw_private = true,
            AddressTier::Public => {}
        }
    }
    saw_private
}

/// What a refusal of a monitor's own URL calls it (`MONITOR_TARGET_LABEL`).
pub(crate) const MONITOR_TARGET_LABEL: &str = "Monitor target";

/// What a check with `opaque_errors` says of a host name it cannot reach, whatever the reason.
pub(crate) const OPAQUE_TARGET_FAILURE: &str = "Target could not be reached.";

/// Outcome of checking a non-HTTP target host against [`SsrfPolicy`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TargetHostCheck {
    /// Host and all resolved IP addresses are permitted by policy.
    Allowed(Vec<IpAddr>),
    /// Hostname is not blocked by literal/suffix rules, and DNS lookup failed or timed out.
    Unresolved { timed_out: bool },
    /// Hostname or at least one resolved IP violates [`SsrfPolicy`].
    Refused(String),
    /// With `opaque_errors`: the name did not resolve, or not in time, or to an address the
    /// policy refuses. Which of them is not said: a tenant of a shared probe that could tell
    /// them apart could list the names of the network the probe is in, one guess at a time.
    Unreachable,
}

/// `raw_host` without spaces around it and without the brackets of an IPv6 address in a URL.
fn bare_target_host(raw_host: &str) -> &str {
    raw_host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
}

/// The addresses `resolver` gives for the name `host` within `timeout`, or, when it gives none,
/// whether that was because the time ran out.
async fn look_up_addresses(
    host: &str,
    port: u16,
    resolver: &dyn HostResolver,
    timeout: Duration,
) -> Result<Vec<IpAddr>, bool> {
    match tokio::time::timeout(timeout, resolver.lookup(host, port)).await {
        Ok(Ok(addrs)) if !addrs.is_empty() => Ok(addrs.iter().map(SocketAddr::ip).collect()),
        Ok(_) => Err(false),
        Err(_) => Err(true),
    }
}

/// What a check may connect to for `raw_host` when no address is refused: the address it is, or
/// those `resolver` gives for the name within `timeout`. It is looked up here, once, so that every
/// attempt of the check goes to the same machine.
pub(crate) async fn look_up_target_host(
    raw_host: &str,
    port: u16,
    resolver: &dyn HostResolver,
    timeout: Duration,
) -> TargetHostCheck {
    let bare_host = bare_target_host(raw_host);
    if bare_host.is_empty() {
        return TargetHostCheck::Unresolved { timed_out: false };
    }
    if let Ok(ip) = bare_host.parse::<IpAddr>() {
        return TargetHostCheck::Allowed(vec![ip]);
    }
    match look_up_addresses(bare_host, port, resolver, timeout).await {
        Ok(ips) => TargetHostCheck::Allowed(ips),
        Err(timed_out) => TargetHostCheck::Unresolved { timed_out },
    }
}

/// Validates a non-HTTP target host (IP literal or hostname, brackets optional) against `policy`,
/// resolving hostnames through `resolver` within `timeout` when needed.
pub(crate) async fn validate_target_host(
    raw_host: &str,
    port: u16,
    policy: &SsrfPolicy,
    private_network_hint: Option<&str>,
    target_label: &str,
    resolver: &dyn HostResolver,
    timeout: Duration,
) -> TargetHostCheck {
    let bare_host = bare_target_host(raw_host);
    if bare_host.is_empty() {
        return TargetHostCheck::Unresolved { timed_out: false };
    }

    if let Ok(ip) = bare_host.parse::<IpAddr>() {
        let allowlisted = policy
            .allowlist
            .iter()
            .any(|e| e.matches_ip(ip) || e.matches_host(bare_host));
        if allowlisted {
            return TargetHostCheck::Allowed(vec![ip]);
        }
        return match classify_ip(ip) {
            AddressTier::Public => TargetHostCheck::Allowed(vec![ip]),
            AddressTier::Private if policy.allow_private_networks => {
                TargetHostCheck::Allowed(vec![ip])
            }
            tier => {
                let msg = format_literal_ip_refusal(
                    target_label,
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
                    format!("{target_label} host {ip} is not allowed: {reason}.{hint}")
                });
                TargetHostCheck::Refused(msg)
            }
        };
    }

    if let Err(SsrfError::Blocked(mut msg)) = policy.validate_hostname(bare_host) {
        if !policy.allow_private_networks && policy.tier_of_name(bare_host) == AddressTier::Private
        {
            if let Some(hint) = private_network_hint.filter(|h| !h.is_empty()) {
                msg.push_str(hint);
            }
        }
        return TargetHostCheck::Refused(msg);
    }

    let ips = match look_up_addresses(bare_host, port, resolver, timeout).await {
        Ok(ips) => ips,
        Err(_) if policy.opaque_errors => return TargetHostCheck::Unreachable,
        Err(timed_out) => return TargetHostCheck::Unresolved { timed_out },
    };
    match resolved_address_refusal(policy, target_label, bare_host, &ips, private_network_hint) {
        None => TargetHostCheck::Allowed(ips),
        Some(_) if policy.opaque_errors => TargetHostCheck::Unreachable,
        Some(reason) => TargetHostCheck::Refused(reason),
    }
}

/// Whether `policy` lets a check connect to `ip`.
pub(crate) fn is_address_allowed(policy: &SsrfPolicy, ip: IpAddr) -> bool {
    policy.allowlist.iter().any(|entry| entry.matches_ip(ip))
        || match classify_ip(ip) {
            AddressTier::Public => true,
            AddressTier::Private => policy.allow_private_networks,
            AddressTier::Forbidden => false,
        }
}

/// Why `policy` keeps a check from `host`, a name that resolved to `ips`, in the words of the TS
/// guard (`EgressGuard.assertHostnameAllowed`): every address must be allowed, since the check
/// may connect to any of them. `None` when all of them are.
fn resolved_address_refusal(
    policy: &SsrfPolicy,
    target_label: &str,
    host: &str,
    ips: &[IpAddr],
    private_network_hint: Option<&str>,
) -> Option<String> {
    if policy
        .allowlist
        .iter()
        .any(|entry| entry.matches_host(host))
    {
        return None;
    }
    let refused = ips
        .iter()
        .copied()
        .find(|&ip| !is_address_allowed(policy, ip))?;
    let reason =
        address_refusal_reason(refused, policy.allow_private_networks, private_network_hint)
            .unwrap_or_else(|| "forbidden address.".to_string());
    Some(format!(
        "{target_label} host {host} resolves to {refused}, which is not allowed: {reason}"
    ))
}

/// Looks up the names a check connects to by itself (on each attempt, or a domain's own
/// nameservers), and gives only addresses `policy` allows: what the check connects to is what
/// was checked.
#[derive(Debug, Clone)]
pub(crate) struct GuardedHostResolver {
    pub(crate) resolver: Arc<dyn HostResolver>,
    pub(crate) policy: SsrfPolicy,
    pub(crate) private_network_hint: String,
}

impl GuardedHostResolver {
    /// `looked_up`, or with `opaque_errors` one failure for every reason there is no address:
    /// see [`TargetHostCheck::Unreachable`].
    fn disclosed(
        &self,
        looked_up: std::io::Result<Vec<SocketAddr>>,
    ) -> std::io::Result<Vec<SocketAddr>> {
        match looked_up {
            Ok(addrs) if addrs.is_empty() && self.policy.opaque_errors => Err(opaque_error()),
            Err(_) if self.policy.opaque_errors => Err(opaque_error()),
            looked_up => looked_up,
        }
    }
}

fn opaque_error() -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::HostUnreachable, OPAQUE_TARGET_FAILURE)
}

#[async_trait]
impl HostResolver for GuardedHostResolver {
    async fn lookup(&self, host: &str, port: u16) -> std::io::Result<Vec<SocketAddr>> {
        let looked_up = self.resolver.lookup(host, port).await.and_then(|addrs| {
            let ips: Vec<IpAddr> = addrs.iter().map(SocketAddr::ip).collect();
            match resolved_address_refusal(
                &self.policy,
                MONITOR_TARGET_LABEL,
                host,
                &ips,
                Some(&self.private_network_hint),
            ) {
                None => Ok(addrs),
                Some(reason) => Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    reason,
                )),
            }
        });
        self.disclosed(looked_up)
    }

    async fn lookup_within(
        &self,
        timeout: Duration,
        host: &str,
        port: u16,
    ) -> std::io::Result<Vec<SocketAddr>> {
        let looked_up = tokio::time::timeout(timeout, self.lookup(host, port)).await;
        self.disclosed(looked_up.unwrap_or_else(|elapsed| Err(elapsed.into())))
    }
}

fn map_ssrf_validation_error(
    err: SsrfError,
    policy: &SsrfPolicy,
    bare_host: &str,
    resolved_ips: &[IpAddr],
    private_network_hint: Option<&str>,
    target_label: &str,
) -> AttemptFailure {
    let (mut msg, refusal) = match err {
        SsrfError::Blocked(msg) => {
            // For a literal IP address, preserve the guard's exact refusal wording
            // (`Monitor target host <ip> is not allowed: <reason>.`) even under
            // `opaque_errors: true`, matching Node `DataSourceEgressGuard.assertHostnameAllowed`
            // and `ProbeExecution.spec.ts:397`.
            if let Ok(ip) = bare_host.parse::<IpAddr>() {
                if let Some(exact) = format_literal_ip_refusal(
                    target_label,
                    ip,
                    policy.allow_private_networks,
                    private_network_hint,
                ) {
                    (exact, Refusal::Unreachable)
                } else {
                    (msg, Refusal::Unreachable)
                }
            } else {
                (msg, Refusal::Unreachable)
            }
        }
        SsrfError::ResolutionFailed(msg) => (msg, Refusal::Unreachable),
        SsrfError::Unreachable => (SsrfError::Unreachable.to_string(), Refusal::Unreachable),
        SsrfError::DisallowedProtocol(msg) | SsrfError::InvalidUrl(msg) => {
            (msg, Refusal::InvalidTarget)
        }
    };
    // Append private-network hint for syntactic private hostnames (zero DNS info leaked)
    // or post-DNS private-IP blocks when opaque_errors is off. Under `opaque_errors: true`,
    // keep post-DNS private-IP failures identical to NXDOMAIN so tenants cannot distinguish
    // existing internal DNS names from non-existent ones.
    let allow_hostname_hint =
        policy.tier_of_name(bare_host) == AddressTier::Private || !policy.opaque_errors;
    if refusal == Refusal::Unreachable
        && bare_host.parse::<IpAddr>().is_err()
        && allow_hostname_hint
        && is_private_only_ssrf_block(policy, bare_host, resolved_ips)
    {
        if let Some(hint) = private_network_hint.filter(|h| !h.is_empty()) {
            msg.push_str(hint);
        }
    }
    let (error_code, error_description) = match refusal {
        Refusal::InvalidTarget => (
            "INVALID_TARGET",
            format!(
                "The monitor's target is not a valid HTTP or HTTPS destination, so no request was attempted. {msg}"
            ),
        ),
        _ => ("TARGET_UNREACHABLE", DESC_TARGET_UNREACHABLE.to_string()),
    };
    AttemptFailure {
        phase: RequestFailedPhase::TargetResolution,
        error_code: Some(error_code.to_string()),
        failure_cause: msg.clone(),
        error_description,
        raw_error_message: Some(msg),
        is_timeout: false,
        refusal: Some(refusal),
    }
}

/// How often the host of a request is looked up before its name counts as one that does not
/// resolve, how long apart, and how long all of it may take (`EgressGuard.defaultResolve`): one
/// failed lookup is not to be an incident, and a request whose host was not found is not tried
/// again.
const LOOKUP_ATTEMPTS: u32 = 3;
const LOOKUP_RETRY_PAUSE: Duration = Duration::from_millis(150);
const LOOKUP_BUDGET: Duration = Duration::from_secs(15);

/// The addresses `resolver` gives for the host of a request, or `None` when it gave none.
async fn look_up_request_host(
    host: &str,
    port: u16,
    resolver: &dyn HostResolver,
) -> Option<Vec<SocketAddr>> {
    let lookups = async {
        let mut attempt = 1;
        loop {
            let looked_up = resolver.lookup(host, port).await;
            if looked_up.is_ok() || attempt == LOOKUP_ATTEMPTS {
                return looked_up.ok();
            }
            attempt += 1;
            tokio::time::sleep(LOOKUP_RETRY_PAUSE).await;
        }
    };
    tokio::time::timeout(LOOKUP_BUDGET, lookups)
        .await
        .ok()
        .flatten()
}

/// Resolves `raw_url`'s host and holds its addresses to `policy`, which a refusal names
/// `target_label`. Answers the URL, the addresses approved, and how long the lookup took.
pub(crate) async fn resolve_and_validate_ssrf(
    raw_url: &str,
    policy: &SsrfPolicy,
    private_network_hint: Option<&str>,
    target_label: &str,
) -> Result<(Url, Vec<IpAddr>, Option<Duration>), AttemptFailure> {
    resolve_and_validate_ssrf_with_resolver(
        raw_url,
        policy,
        private_network_hint,
        target_label,
        &SystemResolver,
    )
    .await
}

/// Same as [`resolve_and_validate_ssrf`] using an injectable [`HostResolver`].
pub(crate) async fn resolve_and_validate_ssrf_with_resolver(
    raw_url: &str,
    policy: &SsrfPolicy,
    private_network_hint: Option<&str>,
    target_label: &str,
    resolver: &dyn HostResolver,
) -> Result<(Url, Vec<IpAddr>, Option<Duration>), AttemptFailure> {
    let parsed = Url::parse(raw_url).map_err(|e| {
        let msg = format!("invalid URL '{raw_url}': {e}");
        AttemptFailure {
            phase: RequestFailedPhase::TargetResolution,
            error_code: Some("INVALID_TARGET".to_string()),
            failure_cause: msg.clone(),
            error_description: format!(
                "The monitor's target is not a valid HTTP or HTTPS destination, so no request was attempted. {msg}"
            ),
            raw_error_message: Some(msg),
            is_timeout: false,
            refusal: Some(Refusal::InvalidTarget),
        }
    })?;

    let host = parsed.host_str().ok_or_else(|| {
        let msg = "URL missing host".to_string();
        AttemptFailure {
            phase: RequestFailedPhase::TargetResolution,
            error_code: Some("INVALID_TARGET".to_string()),
            failure_cause: msg.clone(),
            error_description: format!(
                "The monitor's target is not a valid HTTP or HTTPS destination, so no request was attempted. {msg}"
            ),
            raw_error_message: Some(msg),
            is_timeout: false,
            refusal: Some(Refusal::InvalidTarget),
        }
    })?;
    let bare_host = host.trim_start_matches('[').trim_end_matches(']');

    // Validate URL scheme, forbidden/private hostnames, and literal IP addresses BEFORE
    // issuing any DNS lookup (closes disallowed-scheme DNS leaks and internal-hostname probes).
    let validated = policy.validate_url(raw_url).map_err(|err| {
        map_ssrf_validation_error(
            err,
            policy,
            bare_host,
            &[],
            private_network_hint,
            target_label,
        )
    })?;

    if let Ok(ip) = bare_host.parse::<IpAddr>() {
        return Ok((validated, vec![ip], None));
    }

    let port = validated.port_or_known_default().unwrap_or(80);
    let dns_start = Instant::now();
    let looked_up = look_up_request_host(bare_host, port, resolver).await;
    let addrs = looked_up.ok_or_else(|| {
        if policy.opaque_errors {
            let msg = "Target could not be reached.".to_string();
            AttemptFailure {
                phase: RequestFailedPhase::TargetResolution,
                error_code: Some("TARGET_UNREACHABLE".to_string()),
                failure_cause: msg.clone(),
                error_description: DESC_TARGET_UNREACHABLE.to_string(),
                raw_error_message: Some(msg),
                is_timeout: false,
                // Share Refusal::Unreachable with post-DNS policy refusals so retry count
                // cannot leak whether an internal hostname exists in DNS.
                refusal: Some(Refusal::Unreachable),
            }
        } else {
            let raw = format!("getaddrinfo ENOTFOUND {bare_host}");
            AttemptFailure {
                phase: RequestFailedPhase::DnsResolution,
                error_code: Some("ENOTFOUND".to_string()),
                failure_cause: "Cannot Find Host.".to_string(),
                error_description: DESC_DNS_RESOLUTION_FAILED.to_string(),
                raw_error_message: Some(raw),
                is_timeout: false,
                refusal: Some(Refusal::Unresolved),
            }
        }
    })?;
    let elapsed = dns_start.elapsed();
    let resolved_ips: Vec<IpAddr> = addrs.into_iter().map(|sa| sa.ip()).collect();

    let validated = policy
        .validate_url_and_ips(raw_url, &resolved_ips)
        .map_err(|err| {
            map_ssrf_validation_error(
                err,
                policy,
                bare_host,
                &resolved_ips,
                private_network_hint,
                target_label,
            )
        })?;

    Ok((validated, resolved_ips, Some(elapsed)))
}

/// Reads an answer's body, up to `max_bytes`.
pub(crate) async fn read_bounded_bytes(
    mut resp: reqwest::Response,
    max_bytes: usize,
) -> Result<Bytes, AttemptFailure> {
    let too_large = || {
        let words = "Remote response exceeded the allowed size.";
        answered_badly(RESPONSE_TOO_LARGE, words, words.to_string())
    };
    if resp
        .content_length()
        .is_some_and(|length| length > max_bytes as u64)
    {
        return Err(too_large());
    }
    let no_memory = |_| {
        let words = "The probe had no memory left to read the answer.";
        AttemptFailure {
            refusal: Some(Refusal::NoMemory),
            ..answered_badly("NO_MEMORY_LEFT", words, words.to_string())
        }
    };
    let mut body = Vec::new();
    loop {
        match resp.chunk().await {
            Ok(Some(chunk)) if body.len().saturating_add(chunk.len()) > max_bytes => {
                return Err(too_large());
            }
            Ok(Some(chunk)) => {
                body.extend_from_slice(&chunk);
                answers_memory::hold(body.len(), max_bytes).map_err(no_memory)?;
            }
            Ok(None) => break,
            Err(error) => match classify_body_error(&error) {
                Some(failure) => return Err(failure),
                None => break,
            },
        }
    }
    Ok(Bytes::from(body))
}

/// Why reading a body failed with `error`. `None` for a compressed one that only lacks its end, or
/// has something after it: a browser shows it, and so did the Node probe.
fn classify_body_error(error: &reqwest::Error) -> Option<AttemptFailure> {
    use std::io::ErrorKind;
    if error.is_timeout() {
        return Some(attempt_timeout_failure());
    }
    let raw = innermost_words(error);
    let kind = reasons_of(error)
        .find_map(|reason| reason.downcast_ref::<std::io::Error>())
        .map(std::io::Error::kind);
    let is_of_the_connection = reasons_of(error).any(|reason| reason.is::<hyper::Error>());
    match kind {
        None | Some(ErrorKind::UnexpectedEof) if !is_of_the_connection => None,
        Some(ErrorKind::InvalidInput | ErrorKind::InvalidData) if is_of_the_connection => {
            let words = "The server's answer is not valid HTTP/1.1.";
            Some(answered_badly("INVALID_HTTP_RESPONSE", words, raw))
        }
        _ if is_of_the_connection => {
            let words = "The connection closed before the whole response arrived.";
            Some(AttemptFailure {
                phase: RequestFailedPhase::TcpConnection,
                error_code: Some("ECONNRESET".to_string()),
                failure_cause: words.to_string(),
                error_description: DESC_CONNECTION_RESET.to_string(),
                raw_error_message: Some(raw),
                is_timeout: false,
                refusal: None,
            })
        }
        _ => {
            let words = "The response could not be decompressed. It is not compressed as its Content-Encoding header says.";
            Some(answered_badly("Z_DATA_ERROR", words, raw))
        }
    }
}

/// Formats a proxy `CONNECT` tunnel refusal in `ProxyTunnelRefusal.ts`'s exact
/// address-free words (never leaking the outbound proxy's `host:port`).
pub(crate) fn format_proxy_tunnel_refusal(
    destination: &str,
    answer: Option<&str>,
    status_code: Option<u16>,
) -> String {
    if status_code == Some(407) {
        if let Some(ans) = answer.filter(|s| !s.is_empty()) {
            return format!(
                "The outbound proxy answered {ans}: it did not take OneUptime's user name and password, so the request to {destination} was not sent. Ask whoever runs this OneUptime server to check the user name and password in HTTPS_PROXY, HTTP_PROXY or ALL_PROXY."
            );
        }
    }
    match answer.filter(|s| !s.is_empty()) {
        Some(ans) => format!(
            "The outbound proxy did not open a connection to {destination}: it answered {ans}. The request was not sent. Ask whoever runs this OneUptime server to let the proxy reach that host."
        ),
        None => format!(
            "The outbound proxy did not open a connection to {destination}, so the request was not sent. Ask whoever runs this OneUptime server to let the proxy reach that host."
        ),
    }
}

pub(super) fn classify_tunnel_error(err: &TunnelError, destination: &str) -> AttemptFailure {
    match err.kind() {
        TunnelErrorKind::Refused {
            status_line,
            status_code,
        } => {
            let answer = status_code.map(|_| status_line.as_str());
            let cause = format_proxy_tunnel_refusal(destination, answer, *status_code);
            AttemptFailure {
                phase: RequestFailedPhase::TcpConnection,
                error_code: Some("ERR_PROXY_TUNNEL".to_string()),
                failure_cause: cause.clone(),
                error_description: format!("Request failed: {cause}"),
                raw_error_message: Some(format!(
                    "Failed to establish tunnel to {destination}: {status_line}"
                )),
                is_timeout: false,
                refusal: None,
            }
        }
        TunnelErrorKind::Unanswered { eof: true, .. } => {
            let msg = "Proxy connection ended before receiving CONNECT response".to_string();
            AttemptFailure {
                phase: RequestFailedPhase::TcpConnection,
                error_code: Some("ECONNRESET".to_string()),
                failure_cause: msg.clone(),
                error_description: DESC_CONNECTION_RESET.to_string(),
                raw_error_message: Some(msg),
                is_timeout: false,
                refusal: None,
            }
        }
        TunnelErrorKind::TlsFailed => AttemptFailure {
            phase: RequestFailedPhase::TlsHandshake,
            error_code: Some("TLS_ERROR".to_string()),
            failure_cause: "TLS/SSL handshake failed.".to_string(),
            error_description: DESC_TLS_HANDSHAKE_FAILED.to_string(),
            raw_error_message: Some("TLS handshake with outbound proxy failed".to_string()),
            is_timeout: false,
            refusal: None,
        },
        TunnelErrorKind::ConnectFailed { io_kind }
        | TunnelErrorKind::Unanswered {
            eof: false,
            io_kind,
        } => {
            let synthetic = std::io::Error::from(*io_kind);
            classify_io_error(&synthetic, destination, false, None)
        }
    }
}

/// Probe-side network failure classification matching `ProbeNetworkFailureUtil` and
/// `RequestFailedDetailsUtil.getProbeNetworkFailureDescription`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProbeNetworkFailureKind {
    NoSourceAddress,
    AddressFamilyNotSupported,
    NetworkUnreachable,
}

pub(super) fn probe_network_failure_kind(
    io_err: &std::io::Error,
) -> Option<ProbeNetworkFailureKind> {
    if io_err.kind() == std::io::ErrorKind::AddrNotAvailable {
        return Some(ProbeNetworkFailureKind::NoSourceAddress);
    }
    if io_err.kind() == std::io::ErrorKind::NetworkUnreachable {
        return Some(ProbeNetworkFailureKind::NetworkUnreachable);
    }
    if let Some(code) = io_err.raw_os_error() {
        // Linux: EAFNOSUPPORT=97, EADDRNOTAVAIL=99, ENETUNREACH=101
        // macOS/BSD: EAFNOSUPPORT=47, EADDRNOTAVAIL=49, ENETUNREACH=51
        if matches!(code, 99 | 49) {
            return Some(ProbeNetworkFailureKind::NoSourceAddress);
        }
        if matches!(code, 97 | 47) {
            return Some(ProbeNetworkFailureKind::AddressFamilyNotSupported);
        }
        if matches!(code, 101 | 51) {
            return Some(ProbeNetworkFailureKind::NetworkUnreachable);
        }
    }
    let lower = io_err.to_string().to_ascii_lowercase();
    if lower.contains("cannot assign requested address")
        || lower.contains("can't assign requested address")
    {
        return Some(ProbeNetworkFailureKind::NoSourceAddress);
    }
    if lower.contains("address family not supported") {
        return Some(ProbeNetworkFailureKind::AddressFamilyNotSupported);
    }
    if lower.contains("network is unreachable") {
        return Some(ProbeNetworkFailureKind::NetworkUnreachable);
    }
    None
}

/// Builds the Node-parity failure cause and `RequestFailedDetails` for a probe-side
/// socket connect error (`EADDRNOTAVAIL`, `EAFNOSUPPORT`, `ENETUNREACH`).
pub(crate) fn classify_probe_network_failure(
    kind: ProbeNetworkFailureKind,
    host: &str,
    is_ipv6_dest: bool,
    detail: &str,
) -> (String, RequestFailedDetails) {
    let clean_detail = detail.trim().trim_end_matches('.');
    let code = match kind {
        ProbeNetworkFailureKind::NoSourceAddress => "EADDRNOTAVAIL",
        ProbeNetworkFailureKind::AddressFamilyNotSupported => "EAFNOSUPPORT",
        ProbeNetworkFailureKind::NetworkUnreachable => "ENETUNREACH",
    };
    let (cause, description) = match (kind, is_ipv6_dest) {
        (ProbeNetworkFailureKind::NoSourceAddress, true) => (
            format!(
                "This probe could not open an IPv6 connection from its own side ({clean_detail}), so {host} was never contacted. This usually means the probe has no usable IPv6 address or route (less often, that it has run out of local ports); this says nothing about whether {host} is up. Monitor IPv6 destinations from a probe that has IPv6 connectivity."
            ),
            DESC_PROBE_COULD_NOT_CONNECT_IPV6,
        ),
        (ProbeNetworkFailureKind::AddressFamilyNotSupported, true) => (
            format!(
                "This probe cannot send IPv6 traffic ({clean_detail}), so {host} was never contacted. The probe has no usable IPv6 address or route; this says nothing about whether {host} is up. Monitor IPv6 destinations from a probe that has IPv6 connectivity."
            ),
            DESC_PROBE_CANNOT_SEND_IPV6,
        ),
        (ProbeNetworkFailureKind::NetworkUnreachable, true) => (
            format!(
                "This probe could not reach {host} over IPv6 ({clean_detail}). Most likely this probe has no IPv6 route rather than {host} being down. Monitor IPv6 destinations from a probe that has IPv6 connectivity."
            ),
            DESC_NO_IPV6_ROUTE,
        ),
        (ProbeNetworkFailureKind::NoSourceAddress | ProbeNetworkFailureKind::AddressFamilyNotSupported, false) => (
            format!(
                "This probe could not send traffic to {host} ({clean_detail}), so {host} was never contacted. The failure is on the probe, not on {host}."
            ),
            DESC_PROBE_COULD_NOT_CONNECT,
        ),
        (ProbeNetworkFailureKind::NetworkUnreachable, false) => (
            detail.to_string(),
            DESC_NETWORK_UNREACHABLE,
        ),
    };
    (
        cause,
        RequestFailedDetails {
            failed_phase: RequestFailedPhase::TcpConnection,
            error_code: Some(code.to_string()),
            error_description: description.to_string(),
            raw_error_message: Some(detail.to_string()),
        },
    )
}

pub(super) fn classify_io_error(
    io_err: &std::io::Error,
    host: &str,
    is_ipv6_dest: bool,
    port: Option<u16>,
) -> AttemptFailure {
    // As Node says it.
    let connect = |code: &str| match port {
        Some(port) => format!("connect {code} {host}:{port}"),
        None => format!("connect {code} {host}"),
    };
    let raw = io_err.to_string();
    if let Some(probe_kind) = probe_network_failure_kind(io_err) {
        let code = match probe_kind {
            ProbeNetworkFailureKind::NoSourceAddress => "EADDRNOTAVAIL",
            ProbeNetworkFailureKind::AddressFamilyNotSupported => "EAFNOSUPPORT",
            ProbeNetworkFailureKind::NetworkUnreachable => "ENETUNREACH",
        };
        let (cause, details) =
            classify_probe_network_failure(probe_kind, host, is_ipv6_dest, &connect(code));
        return AttemptFailure {
            phase: details.failed_phase,
            error_code: details.error_code,
            failure_cause: cause,
            error_description: details.error_description,
            raw_error_message: details.raw_error_message,
            is_timeout: false,
            refusal: None,
        };
    }

    match io_err.kind() {
        std::io::ErrorKind::ConnectionRefused => AttemptFailure {
            phase: RequestFailedPhase::TcpConnection,
            error_code: Some("ECONNREFUSED".to_string()),
            failure_cause: "Connection Refused.".to_string(),
            error_description: DESC_CONNECTION_REFUSED.to_string(),
            raw_error_message: Some(connect("ECONNREFUSED")),
            is_timeout: false,
            refusal: None,
        },
        std::io::ErrorKind::ConnectionReset => AttemptFailure {
            phase: RequestFailedPhase::TcpConnection,
            error_code: Some("ECONNRESET".to_string()),
            failure_cause: "Connection Reset.".to_string(),
            error_description: DESC_CONNECTION_RESET.to_string(),
            raw_error_message: Some("read ECONNRESET".to_string()),
            is_timeout: false,
            refusal: None,
        },
        std::io::ErrorKind::ConnectionAborted => AttemptFailure {
            phase: RequestFailedPhase::RequestAborted,
            error_code: Some("ECONNABORTED".to_string()),
            failure_cause: "Connection Aborted.".to_string(),
            error_description: DESC_CONNECTION_ABORTED.to_string(),
            raw_error_message: Some("ECONNABORTED".to_string()),
            is_timeout: false,
            refusal: None,
        },
        std::io::ErrorKind::HostUnreachable => AttemptFailure {
            phase: RequestFailedPhase::TcpConnection,
            error_code: Some("EHOSTUNREACH".to_string()),
            failure_cause: connect("EHOSTUNREACH"),
            error_description: DESC_HOST_UNREACHABLE.to_string(),
            raw_error_message: Some(raw),
            is_timeout: false,
            refusal: None,
        },
        std::io::ErrorKind::TimedOut => AttemptFailure {
            phase: RequestFailedPhase::RequestTimeout,
            error_code: Some("ETIMEDOUT".to_string()),
            failure_cause: "Timeout Error.".to_string(),
            error_description: DESC_REQUEST_TIMED_OUT.to_string(),
            raw_error_message: Some(raw),
            is_timeout: true,
            refusal: None,
        },
        std::io::ErrorKind::UnexpectedEof => AttemptFailure {
            phase: RequestFailedPhase::TcpConnection,
            error_code: Some("ECONNRESET".to_string()),
            failure_cause: "socket hang up".to_string(),
            error_description: DESC_CONNECTION_RESET.to_string(),
            raw_error_message: Some("socket hang up".to_string()),
            is_timeout: false,
            refusal: None,
        },
        _ => {
            // The number of the system's error says nothing to a person.
            let words = raw.split(" (os error ").next().unwrap_or(&raw);
            classify_error_text(words, false)
        }
    }
}

/// Why a request failed over a certificate with `fault`.
pub(super) fn classify_certificate_fault(fault: CertificateFault) -> AttemptFailure {
    let (error_code, error_description) = match fault.code {
        "CERT_HAS_EXPIRED" => (fault.code, DESC_CERTIFICATE_EXPIRED),
        "DEPTH_ZERO_SELF_SIGNED_CERT" | "SELF_SIGNED_CERT_IN_CHAIN" => {
            ("SELF_SIGNED_CERT", DESC_SELF_SIGNED_CERT)
        }
        "UNABLE_TO_VERIFY_LEAF_SIGNATURE" | "UNABLE_TO_GET_ISSUER_CERT_LOCALLY" => {
            ("CERT_UNKNOWN_AUTHORITY", DESC_CERT_UNKNOWN_AUTHORITY)
        }
        code => (code, DESC_TLS_HANDSHAKE_FAILED),
    };
    AttemptFailure {
        phase: if error_description == DESC_TLS_HANDSHAKE_FAILED {
            RequestFailedPhase::TlsHandshake
        } else {
            RequestFailedPhase::CertificateError
        },
        error_code: Some(error_code.to_string()),
        failure_cause: fault.words,
        error_description: error_description.to_string(),
        raw_error_message: Some(fault.raw),
        is_timeout: false,
        refusal: None,
    }
}

/// Port of `API.getFriendlyErrorMessage` (`packages/Common/Utils/API.ts`).
pub(crate) fn friendly_error_message(raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    if lower.contains("network error") {
        return "Network Error.".to_string();
    }
    if lower.contains("timeout") {
        return "Timeout Error.".to_string();
    }
    if lower.contains("request aborted") {
        return "Request Aborted.".to_string();
    }
    if lower.contains("canceled") {
        return "Request Canceled.".to_string();
    }
    if lower.contains("connection refused") || lower.contains("econnrefused") {
        return "Connection Refused.".to_string();
    }
    if lower.contains("connection reset") || lower.contains("econnreset") {
        return "Connection Reset.".to_string();
    }
    if lower.contains("connection closed") {
        return "Connection Closed.".to_string();
    }
    if lower.contains("connection failed") {
        return "Connection Failed.".to_string();
    }
    if lower.contains("enotfound") {
        return "Cannot Find Host.".to_string();
    }
    if lower.contains("econnaborted") {
        return "Connection Aborted.".to_string();
    }
    if lower.contains("certificate has expired") {
        return "SSL Certificate Expired.".to_string();
    }
    if lower.contains("certificate signed by unknown authority") {
        return "SSL Certificate Signed By Unknown Authority.".to_string();
    }
    if lower.contains("self-signed certificate") {
        return "Self Signed Certificate.".to_string();
    }
    raw.to_string()
}

pub(super) fn classify_error_text(raw: &str, is_timeout: bool) -> AttemptFailure {
    let lower = raw.to_ascii_lowercase();
    let friendly = friendly_error_message(raw);
    if lower.contains("enotfound") {
        return AttemptFailure {
            phase: RequestFailedPhase::DnsResolution,
            error_code: Some("ENOTFOUND".to_string()),
            failure_cause: "Cannot Find Host.".to_string(),
            error_description: DESC_DNS_RESOLUTION_FAILED.to_string(),
            raw_error_message: Some(raw.to_string()),
            is_timeout: false,
            refusal: None,
        };
    }
    if lower.contains("econnrefused") || lower.contains("connection refused") {
        return AttemptFailure {
            phase: RequestFailedPhase::TcpConnection,
            error_code: Some("ECONNREFUSED".to_string()),
            failure_cause: "Connection Refused.".to_string(),
            error_description: DESC_CONNECTION_REFUSED.to_string(),
            raw_error_message: Some(raw.to_string()),
            is_timeout: false,
            refusal: None,
        };
    }
    if lower.contains("econnreset") || lower.contains("connection reset") {
        return AttemptFailure {
            phase: RequestFailedPhase::TcpConnection,
            error_code: Some("ECONNRESET".to_string()),
            failure_cause: "Connection Reset.".to_string(),
            error_description: DESC_CONNECTION_RESET.to_string(),
            raw_error_message: Some(raw.to_string()),
            is_timeout: false,
            refusal: None,
        };
    }
    if lower.contains("econnaborted") || lower.contains("connection aborted") {
        return AttemptFailure {
            phase: RequestFailedPhase::RequestAborted,
            error_code: Some("ECONNABORTED".to_string()),
            failure_cause: "Connection Aborted.".to_string(),
            error_description: DESC_CONNECTION_ABORTED.to_string(),
            raw_error_message: Some(raw.to_string()),
            is_timeout: false,
            refusal: None,
        };
    }
    if is_timeout || lower.contains("timeout") || lower.contains("timed out") {
        return AttemptFailure {
            phase: RequestFailedPhase::RequestTimeout,
            error_code: Some("ETIMEDOUT".to_string()),
            failure_cause: "Timeout Error.".to_string(),
            error_description: DESC_REQUEST_TIMED_OUT.to_string(),
            raw_error_message: Some(raw.to_string()),
            is_timeout: true,
            refusal: None,
        };
    }
    if lower.contains("certificate has been revoked") || lower.contains("cert_revoked") {
        return AttemptFailure {
            phase: RequestFailedPhase::CertificateError,
            error_code: Some("CERT_REVOKED".to_string()),
            failure_cause: friendly,
            error_description: DESC_CERTIFICATE_REVOKED.to_string(),
            raw_error_message: Some(raw.to_string()),
            is_timeout: false,
            refusal: None,
        };
    }
    if lower.contains("certificate has expired") || lower.contains("cert_has_expired") {
        return AttemptFailure {
            phase: RequestFailedPhase::CertificateError,
            error_code: Some("CERT_HAS_EXPIRED".to_string()),
            failure_cause: "SSL Certificate Expired.".to_string(),
            error_description: DESC_CERTIFICATE_EXPIRED.to_string(),
            raw_error_message: Some(raw.to_string()),
            is_timeout: false,
            refusal: None,
        };
    }
    if lower.contains("self-signed certificate")
        || lower.contains("self signed certificate")
        || lower.contains("depth_zero_self_signed_cert")
    {
        return AttemptFailure {
            phase: RequestFailedPhase::CertificateError,
            error_code: Some("SELF_SIGNED_CERT".to_string()),
            failure_cause: "Self Signed Certificate.".to_string(),
            error_description: DESC_SELF_SIGNED_CERT.to_string(),
            raw_error_message: Some(raw.to_string()),
            is_timeout: false,
            refusal: None,
        };
    }
    if lower.contains("certificate signed by unknown authority")
        || lower.contains("unable_to_verify_leaf_signature")
        || lower.contains("unable to verify")
    {
        return AttemptFailure {
            phase: RequestFailedPhase::CertificateError,
            error_code: Some("CERT_UNKNOWN_AUTHORITY".to_string()),
            failure_cause: "SSL Certificate Signed By Unknown Authority.".to_string(),
            error_description: DESC_CERT_UNKNOWN_AUTHORITY.to_string(),
            raw_error_message: Some(raw.to_string()),
            is_timeout: false,
            refusal: None,
        };
    }
    if lower.contains("ssl")
        || lower.contains("tls")
        || lower.contains("certificate")
        || lower.contains("handshake")
        || lower.contains("corruptmessage")
        || lower.contains("invalidcontenttype")
    {
        return AttemptFailure {
            phase: RequestFailedPhase::TlsHandshake,
            error_code: Some("TLS_ERROR".to_string()),
            failure_cause: friendly,
            error_description: DESC_TLS_HANDSHAKE_FAILED.to_string(),
            raw_error_message: Some(raw.to_string()),
            is_timeout: false,
            refusal: None,
        };
    }
    if lower.contains("host unreachable") {
        return AttemptFailure {
            phase: RequestFailedPhase::TcpConnection,
            error_code: Some("EHOSTUNREACH".to_string()),
            failure_cause: friendly,
            error_description: DESC_HOST_UNREACHABLE.to_string(),
            raw_error_message: Some(raw.to_string()),
            is_timeout: false,
            refusal: None,
        };
    }
    if lower.contains("network unreachable") {
        return AttemptFailure {
            phase: RequestFailedPhase::TcpConnection,
            error_code: Some("ENETUNREACH".to_string()),
            failure_cause: friendly,
            error_description: DESC_NETWORK_UNREACHABLE.to_string(),
            raw_error_message: Some(raw.to_string()),
            is_timeout: false,
            refusal: None,
        };
    }
    AttemptFailure {
        phase: RequestFailedPhase::Unknown,
        error_code: None,
        failure_cause: friendly.clone(),
        error_description: format!("Request failed: {friendly}"),
        raw_error_message: Some(raw.to_string()),
        is_timeout,
        refusal: None,
    }
}

/// Why a request to `host` failed with `err`.
pub(super) fn classify_reqwest_error(
    err: &reqwest::Error,
    host: &str,
    is_ipv6_dest: bool,
    timeout: Duration,
) -> AttemptFailure {
    // Of a site with several addresses the most telling one decides, and each is named.
    let of_a_site = |none: &&NotConnected| !none.is_of_the_proxy();
    let none_connected = causes(err).find_map(NotConnected::inside);
    if let Some(none_connected) = none_connected.filter(of_a_site) {
        if let Some(one) = most_telling(none_connected.unreached()) {
            let failure = classify_io_error(&one.error, host, one.address.is_ipv6(), None);
            return AttemptFailure {
                raw_error_message: Some(unanswered_reason(err, &[]).to_string()),
                ..failure
            };
        }
    }
    if err.is_timeout() {
        let timeout_ms = u64::try_from(timeout.as_millis()).unwrap_or(0);
        return AttemptFailure {
            phase: RequestFailedPhase::RequestTimeout,
            error_code: Some("ETIMEDOUT".to_string()),
            failure_cause: "Timeout Error.".to_string(),
            error_description: DESC_REQUEST_TIMED_OUT.to_string(),
            raw_error_message: Some(format!("timeout of {timeout_ms}ms exceeded")),
            is_timeout: true,
            refusal: None,
        };
    }

    let hung_up = |words: &str| AttemptFailure {
        phase: RequestFailedPhase::TcpConnection,
        error_code: Some("ECONNRESET".to_string()),
        failure_cause: words.to_string(),
        error_description: DESC_CONNECTION_RESET.to_string(),
        raw_error_message: Some(words.to_string()),
        is_timeout: false,
        refusal: None,
    };
    match causes(err).find_map(|cause| cause.downcast_ref::<TlsError>()) {
        Some(TlsError::Closed) => return hung_up(CLOSED_IN_HANDSHAKE),
        Some(error) => {
            if let Some(fault) = CertificateFault::of(error) {
                return classify_certificate_fault(fault);
            }
            return AttemptFailure {
                phase: RequestFailedPhase::TlsHandshake,
                error_code: Some("TLS_ERROR".to_string()),
                failure_cause: handshake_words(error),
                error_description: DESC_TLS_HANDSHAKE_FAILED.to_string(),
                raw_error_message: Some(error.to_string()),
                is_timeout: false,
                refusal: None,
            };
        }
        None => {}
    }
    let told = causes(err).filter_map(|cause| cause.downcast_ref::<std::io::Error>());
    // The innermost is what the connection said.
    if let Some(error) = told.last() {
        if err.is_connect() && error.kind() == std::io::ErrorKind::UnexpectedEof {
            return hung_up(CLOSED_IN_HANDSHAKE);
        }
        return classify_io_error(error, host, is_ipv6_dest, None);
    }
    match reasons_of(err).find_map(|reason| reason.downcast_ref::<hyper::Error>()) {
        Some(error) if error.is_parse() => not_http(error),
        Some(error)
            if error.is_incomplete_message() || error.is_closed() || error.is_canceled() =>
        {
            hung_up("socket hang up")
        }
        _ => classify_error_text(&innermost_words(err), false),
    }
}

/// What is behind `error`, one below the other.
fn reasons_of(error: &reqwest::Error) -> impl Iterator<Item = &(dyn StdError + 'static)> {
    let mut next = error.source();
    std::iter::from_fn(move || {
        let reason = next?;
        next = reason.source();
        Some(reason)
    })
}

/// What the innermost reason of `error` says. The HTTP client's own words name the URL, and a
/// monitor's secrets may be part of that.
fn innermost_words(error: &reqwest::Error) -> String {
    reasons_of(error)
        .last()
        .map_or_else(|| "Network Error.".to_string(), ToString::to_string)
}

/// The failure for an answer that `error` could not make out.
pub(super) fn not_http(error: &hyper::Error) -> AttemptFailure {
    let words = if error.is_parse_too_large() {
        "The server's answer has more headers than the probe reads."
    } else {
        "The server did not answer in HTTP/1.1. The port may be one for HTTPS or another protocol."
    };
    answered_badly("INVALID_HTTP_RESPONSE", words, error.to_string())
}

/// The failure for an answer the probe cannot use, `words` saying why, and `raw` what the reader of
/// it said.
pub(super) fn answered_badly(error_code: &str, words: &str, raw: String) -> AttemptFailure {
    AttemptFailure {
        phase: RequestFailedPhase::ServerResponse,
        error_code: Some(error_code.to_string()),
        failure_cause: words.to_string(),
        error_description: format!("Request failed: {words}"),
        raw_error_message: Some(raw),
        is_timeout: false,
        refusal: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy_tunnel::open_tunnel;
    use tokio::io::AsyncWriteExt;
    use tokio::net::TcpListener;

    #[test]
    fn is_private_only_ssrf_block_distinguishes_private_forbidden_and_allowlisted_ips() {
        let strict = SsrfPolicy::default();
        assert!(is_private_only_ssrf_block(
            &strict,
            "app.example.com",
            &[IpAddr::from([10, 0, 0, 5])]
        ));
        assert!(is_private_only_ssrf_block(
            &strict,
            "app.example.com",
            &[
                IpAddr::from([93, 184, 216, 34]),
                IpAddr::from([10, 0, 0, 5])
            ]
        ));
        assert!(!is_private_only_ssrf_block(
            &strict,
            "app.example.com",
            &[IpAddr::from([10, 0, 0, 5]), IpAddr::from([127, 0, 0, 1])]
        ));
        assert!(!is_private_only_ssrf_block(
            &strict,
            "app.example.com",
            &[IpAddr::from([93, 184, 216, 34])]
        ));

        let allow_private = SsrfPolicy {
            allow_private_networks: true,
            ..SsrfPolicy::default()
        };
        assert!(!is_private_only_ssrf_block(
            &allow_private,
            "app.example.com",
            &[IpAddr::from([10, 0, 0, 5])]
        ));
    }

    #[tokio::test]
    async fn classify_tunnel_error_maps_tls_failure_to_tls_handshake_phase(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        tokio::spawn(async move {
            if let Ok((mut socket, _)) = listener.accept().await {
                let _ = socket.write_all(b"not-a-tls-server-hello\r\n").await;
                let _ = socket.shutdown().await;
            }
        });
        let proxy_url = Url::parse(&format!("https://127.0.0.1:{port}"))?;
        let err = open_tunnel(&proxy_url, "example.com:443", &[])
            .await
            .err()
            .ok_or("expected TLS tunnel failure")?;
        assert!(matches!(err.kind(), TunnelErrorKind::TlsFailed));

        let classified = classify_tunnel_error(&err, "example.com:443");
        assert_eq!(classified.phase, RequestFailedPhase::TlsHandshake);
        assert_eq!(classified.error_code.as_deref(), Some("TLS_ERROR"));
        assert!(!classified.is_timeout);
        Ok(())
    }
}
