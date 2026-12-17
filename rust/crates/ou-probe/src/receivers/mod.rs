//! Passive network telemetry receivers for `ou-probe`:
//! - `snmp_trap`: UDP SNMP v1/v2c/v3 Trap & Inform receiver
//! - `syslog`: UDP + TCP (RFC 6587) RFC 5424 & RFC 3164 Syslog receiver
//! - `netflow`: UDP NetFlow v5, NetFlow v9, IPFIX, and sFlow v5 collector + aggregator
//! - `flow_address_namer`: DNS names for the addresses in those flows

pub mod flow_address_namer;
pub mod netflow;
pub mod snmp_trap;
pub mod syslog;

use parking_lot::Mutex;
use std::collections::HashMap;
use std::net::IpAddr;
use std::time::{Duration, Instant};

const RATE_WINDOW: Duration = Duration::from_secs(60);
const MAX_TRACKED_SOURCES: usize = 4096;

/// Unwraps IPv4-mapped IPv6 addresses (`::ffff:10.0.0.1` -> `"10.0.0.1"`).
pub fn normalize_source_ip(ip: IpAddr) -> String {
    match ip {
        IpAddr::V4(v4) => v4.to_string(),
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => v4.to_string(),
            None => v6.to_string(),
        },
    }
}

#[derive(Debug)]
struct LimiterWindow {
    started_at: Instant,
    global_count: u32,
    per_source: HashMap<String, u32>,
    dropped_total: u64,
}

/// Bounded per-source and global per-minute rate limiter for passive UDP/TCP receivers.
#[derive(Debug)]
pub struct PerSourceRateLimiter {
    global_limit_per_minute: u32,
    per_source_limit_per_minute: u32,
    window: Mutex<LimiterWindow>,
}

impl PerSourceRateLimiter {
    /// Creates a rate limiter enforcing `global_limit_per_minute` overall and
    /// `per_source_limit_per_minute` per source IP (clamped to `<= global_limit`).
    pub fn new(global_limit_per_minute: u32, per_source_limit_per_minute: u32) -> Self {
        let global = global_limit_per_minute.max(1);
        let per_src = per_source_limit_per_minute.max(1).min(global);
        Self {
            global_limit_per_minute: global,
            per_source_limit_per_minute: per_src,
            window: Mutex::new(LimiterWindow {
                started_at: Instant::now(),
                global_count: 0,
                per_source: HashMap::new(),
                dropped_total: 0,
            }),
        }
    }

    /// Returns `true` if an event from `source_ip` is permitted, or `false` if rate-limited.
    pub fn allow(&self, source_ip: &str) -> bool {
        self.allow_at(source_ip, Instant::now())
    }

    fn allow_at(&self, source_ip: &str, now: Instant) -> bool {
        let mut guard = self.window.lock();
        if now.saturating_duration_since(guard.started_at) >= RATE_WINDOW {
            guard.started_at = now;
            guard.global_count = 0;
            guard.per_source.clear();
        }

        if guard.global_count >= self.global_limit_per_minute {
            guard.dropped_total = guard.dropped_total.saturating_add(1);
            return false;
        }

        if !guard.per_source.contains_key(source_ip)
            && guard.per_source.len() >= MAX_TRACKED_SOURCES
        {
            guard.dropped_total = guard.dropped_total.saturating_add(1);
            return false;
        }

        let count = guard.per_source.entry(source_ip.to_string()).or_insert(0);
        if *count >= self.per_source_limit_per_minute {
            guard.dropped_total = guard.dropped_total.saturating_add(1);
            return false;
        }

        *count += 1;
        guard.global_count += 1;
        true
    }

    /// Total events rejected by this rate limiter since creation.
    pub fn dropped_total(&self) -> u64 {
        self.window.lock().dropped_total
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, Ipv6Addr};

    #[test]
    fn normalizes_ipv4_mapped_and_enforces_per_source_and_global_limits() {
        let mapped = Ipv4Addr::new(10, 0, 0, 5).to_ipv6_mapped();
        assert_eq!(normalize_source_ip(IpAddr::V6(mapped)), "10.0.0.5");
        assert_eq!(normalize_source_ip(IpAddr::V6(Ipv6Addr::LOCALHOST)), "::1");

        let limiter = PerSourceRateLimiter::new(3, 2);
        assert!(limiter.allow("10.0.0.1"));
        assert!(limiter.allow("10.0.0.1"));
        // Per-source limit hit
        assert!(!limiter.allow("10.0.0.1"));
        // Different source allowed up to global cap (3)
        assert!(limiter.allow("10.0.0.2"));
        // Global limit hit
        assert!(!limiter.allow("10.0.0.3"));
        assert_eq!(limiter.dropped_total(), 2);
    }

    #[test]
    fn a_new_minute_resets_both_the_global_and_per_source_budgets() {
        let limiter = PerSourceRateLimiter::new(2, 1);
        let start = Instant::now();
        assert!(limiter.allow_at("10.0.0.1", start));
        assert!(limiter.allow_at("10.0.0.2", start));
        assert!(!limiter.allow_at("10.0.0.1", start));
        assert!(!limiter.allow_at("10.0.0.3", start + Duration::from_secs(59)));

        let next_window = start + RATE_WINDOW + Duration::from_secs(1);
        assert!(limiter.allow_at("10.0.0.1", next_window));
        assert!(limiter.allow_at("10.0.0.3", next_window));
        assert!(!limiter.allow_at("10.0.0.1", next_window));
        // Drops from the earlier window are still counted.
        assert_eq!(limiter.dropped_total(), 3);
    }

    #[test]
    fn sources_beyond_the_tracking_cap_are_dropped_but_known_ones_still_pass() {
        let limiter = PerSourceRateLimiter::new(u32::MAX, 2);
        for i in 0..MAX_TRACKED_SOURCES {
            assert!(limiter.allow(&format!("source-{i}")));
        }
        assert!(!limiter.allow("one-source-too-many"));
        assert_eq!(limiter.dropped_total(), 1);
        // An already-tracked source keeps its own per-source budget.
        assert!(limiter.allow("source-0"));
        assert!(!limiter.allow("source-0"));
        assert_eq!(limiter.dropped_total(), 2);
    }
}
