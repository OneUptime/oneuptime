//! Whether this probe reaches the internet, and the failed checks a self-hosted probe holds
//! while it has lost the access it had (`ProbeEgress.ts` and `ProbeEgressTarget.ts`, #12957).
//!
//! The probe asks the reference sites over HTTPS as it starts and every ten minutes. Once a
//! self-hosted probe has reached them, a failed scheduled check of a public address asks them
//! again before it is reported, and while none answers the result is held, so the monitor
//! keeps its status instead of every monitor reading down at once
//! (`PROBE_HOLD_RESULTS_WHEN_OFFLINE`, on by default). A check of a private address, a monitor
//! test, and every check of a probe that never reached the internet (air-gapped) are reported
//! as they are. What is known goes to OneUptime with each heartbeat. None of it happens with
//! `PROBE_INTERNET_ACCESS_CHECK_ENABLED=false` (`OnlineCheck`).

use crate::monitors::network::{HostResolver, SystemResolver};
use chrono::{DateTime, SecondsFormat, Utc};
use ou_http_kit::ssrf::{classify_ip, AddressTier};
use ou_log_redaction::redact_log_string;
use parking_lot::Mutex;
use serde::Serialize;
use serde_json::Value;
use std::cell::RefCell;
use std::collections::HashSet;
use std::future::Future;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use std::time::Duration;
use url::Url;

/// How often the probe asks whether it reaches the internet (`PROBE_EGRESS_CHECK_INTERVAL_MS`).
pub(crate) const PROBE_EGRESS_CHECK_INTERVAL: Duration = Duration::from_secs(10 * 60);

/// The most held monitors counted (`MAX_HELD_MONITORS_COUNTED`).
const MAX_HELD_MONITORS_COUNTED: usize = 100_000;

/// Endings of names that are never on the internet (`INTERNAL_NAME_SUFFIXES`).
const INTERNAL_NAME_SUFFIXES: [&str; 12] = [
    ".local",
    ".localhost",
    ".localdomain",
    ".internal",
    ".intranet",
    ".private",
    ".corp",
    ".lan",
    ".home",
    ".home.arpa",
    ".svc",
    ".cluster.local",
];

/// How long a name's addresses are waited for (`NAME_RESOLVE_TIMEOUT_IN_MS`).
const NAME_RESOLVE_TIMEOUT: Duration = Duration::from_secs(3);

/// What asking the reference sites found (`ReferenceSitesVerdict`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReferenceSitesVerdict {
    pub(crate) is_online: bool,
    /// Why the last site asked did not answer.
    pub(crate) error: Option<String>,
}

impl ReferenceSitesVerdict {
    /// A site answered (`ONLINE_VERDICT`).
    pub(crate) const ONLINE: Self = Self {
        is_online: true,
        error: None,
    };
}

/// What a step of a scheduled check checks (`ProbeEgressCheckTarget`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CheckTarget {
    monitor_id: String,
    hosts: Vec<String>,
    /// A Domain check asks registries, always on the internet.
    is_always_public: bool,
}

impl CheckTarget {
    /// What a step of a monitor of `monitor_type` checks (`getTarget`).
    pub(crate) fn of(monitor_id: &str, monitor_type: &str, step: &Value) -> Self {
        let text = |pointer: &str| {
            step.pointer(pointer)
                .and_then(Value::as_str)
                .map(str::to_string)
        };
        let destinations: Vec<String> = match monitor_type {
            "Website" | "API" | "SSL Certificate" | "Ping" | "IP" | "Port" | "NTP" => {
                super::extract_wrapped_str(step.get("monitorDestination"))
                    .into_iter()
                    .collect()
            }
            "DNS" => text("/dnsMonitor/hostname")
                .filter(|server| !server.is_empty())
                .or_else(|| text("/dnsMonitor/queryName"))
                .into_iter()
                .collect(),
            "DNSSEC" => step
                .get("dnssecMonitor")
                .map(super::dnssec_resolver_entries)
                .unwrap_or_default()
                .into_iter()
                .map(str::to_string)
                .collect(),
            "SQL Query" => text("/sqlMonitor/host").into_iter().collect(),
            "Database" => text("/databaseMonitor/host").into_iter().collect(),
            "External Status Page" => text("/externalStatusPageMonitor/statusPageUrl")
                .into_iter()
                .collect(),
            "Synthetic Monitor" | "Custom JavaScript Code" => {
                text("/customCode").map_or_else(Vec::new, |script| addresses_in(&script))
            }
            _ => Vec::new(),
        };
        let mut hosts: Vec<String> = Vec::new();
        for host in destinations
            .iter()
            .filter_map(|destination| host_of(destination))
        {
            if !hosts.contains(&host) {
                hosts.push(host);
            }
        }
        Self {
            monitor_id: monitor_id.to_string(),
            hosts,
            is_always_public: monitor_type == "Domain",
        }
    }
}

/// The addresses written in `script`: the web addresses, and every IPv4 address. None when the
/// script puts a web address together as it runs (`https://${host}/`): nobody can tell from its
/// text where that leads.
fn addresses_in(script: &str) -> Vec<String> {
    let mut addresses: Vec<String> = script
        .split(|c: char| !c.is_ascii_digit() && c != '.')
        .filter(|word| word.parse::<Ipv4Addr>().is_ok())
        .map(str::to_string)
        .collect();
    let mut parts = script.split("://");
    let mut before = parts.next().unwrap_or_default();
    for after in parts {
        let scheme = before
            .rsplit(|c: char| !c.is_ascii_alphabetic())
            .next()
            .unwrap_or_default();
        before = after;
        if !["http", "https", "ws", "wss"].contains(&scheme.to_ascii_lowercase().as_str()) {
            continue;
        }
        let host = after
            .split(|c: char| c.is_whitespace() || "/?#\"'`\\<>(),;".contains(c))
            .next()
            .unwrap_or_default();
        let address = format!("https://{host}");
        if host.contains(['$', '{']) || host_of(&address).is_none() {
            return Vec::new();
        }
        addresses.push(address);
    }
    addresses
}

/// The host `destination` names, lower-cased, without brackets or a final dot (`getHost`).
fn host_of(destination: &str) -> Option<String> {
    let destination = destination.trim();
    let host = if destination.contains("://") {
        Url::parse(destination).ok()?.host_str()?.to_string()
    } else {
        let host = destination.split('/').next().unwrap_or_default();
        if let Some(bracketed) = host.strip_prefix('[') {
            bracketed
                .split_once(']')
                .map_or("", |(inside, _)| inside)
                .to_string()
        } else if host.parse::<IpAddr>().is_err() && host.split(':').count() == 2 {
            host.split(':').next().unwrap_or_default().to_string()
        } else {
            host.to_string()
        }
    };
    let host = host.strip_prefix('[').unwrap_or(&host);
    let host = host.strip_suffix(']').unwrap_or(host);
    let host = host.strip_suffix('.').unwrap_or(host).to_lowercase();
    (!host.is_empty()).then_some(host)
}

tokio::task_local! {
    /// What the step of the scheduled check now running checks (`scheduledCheck`).
    static SCHEDULED_CHECK: RefCell<Option<CheckTarget>>;
}

/// Runs `check`, a scheduled check of a monitor (`runForCheck`); a monitor test runs outside
/// one.
pub(crate) async fn run_scheduled<F: Future>(check: F) -> F::Output {
    SCHEDULED_CHECK.scope(RefCell::new(None), check).await
}

/// The scheduled check running, if one is, starts a step checking `target`.
pub(crate) fn start_step(target: impl FnOnce() -> CheckTarget) {
    let _ = SCHEDULED_CHECK.try_with(|current| current.replace(Some(target())));
}

/// What the step of the scheduled check running checks.
fn scheduled_target() -> Option<CheckTarget> {
    SCHEDULED_CHECK
        .try_with(|current| current.borrow().clone())
        .ok()
        .flatten()
}

/// What is known of this probe's internet access, sent with each heartbeat (`ProbeEgress`
/// in `Common/Types/Probe/ProbeEgress.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct EgressReport {
    /// Whether a reference site answered the last time they were asked.
    pub(crate) reachable: bool,
    /// Whether one ever did.
    pub(crate) has_reached: bool,
    /// When the probe lost the access it had, while it is lost.
    pub(crate) lost_at: Option<String>,
    /// Why the last site asked did not answer, while none does.
    pub(crate) error: Option<String>,
    /// Whether failed checks of public addresses are held while the access is lost.
    pub(crate) holds_results: bool,
    /// The monitors whose failed checks were held since the access was lost.
    pub(crate) held_monitor_count: usize,
    /// When the sites were last asked.
    pub(crate) checked_at: String,
}

/// What is known (`ProbeEgress`'s state).
#[derive(Debug, Default)]
struct Known {
    has_reached: bool,
    reachable: bool,
    lost_at: Option<DateTime<Utc>>,
    error: Option<String>,
    checked_at: Option<DateTime<Utc>>,
    held_monitor_ids: HashSet<String>,
}

/// Whether this probe reaches the internet, shared by every clone.
#[derive(Debug, Clone)]
pub(crate) struct ProbeEgress {
    /// Whether failed checks of public addresses are held while the access is lost
    /// (`PROBE_HOLD_RESULTS_WHEN_OFFLINE`).
    holds_results: bool,
    known: Arc<Mutex<Known>>,
    /// Looks up the names checks target.
    resolver: Arc<dyn HostResolver>,
}

impl ProbeEgress {
    pub(crate) fn new(holds_results: bool) -> Self {
        Self::resolving_with(holds_results, Arc::new(SystemResolver))
    }

    /// A probe's egress looking names up with `resolver` (a fake in tests).
    pub(crate) fn resolving_with(holds_results: bool, resolver: Arc<dyn HostResolver>) -> Self {
        Self {
            holds_results,
            known: Arc::default(),
            resolver,
        }
    }

    /// Records what asking the reference sites found at `now` (`record`).
    pub(crate) fn record(&self, verdict: &ReferenceSitesVerdict, now: DateTime<Utc>) {
        let mut known = self.known.lock();
        known.checked_at = Some(now);
        known.reachable = verdict.is_online;
        if verdict.is_online {
            known.error = None;
            if let Some(lost_at) = known.lost_at {
                let judged_again = if self.holds_results {
                    format!(
                        " The {} monitors of public addresses whose failed checks it held are \
                         judged again.",
                        known.held_monitor_ids.len()
                    )
                } else {
                    String::new()
                };
                let message = format!(
                    "This probe reaches the internet again, after losing its access at {}.{judged_again}",
                    iso(lost_at)
                );
                tracing::info!("{message}");
            }
            known.has_reached = true;
            known.lost_at = None;
            known.held_monitor_ids.clear();
            return;
        }
        let redacted_error = verdict.error.as_deref().map(redact_log_string);
        known.error.clone_from(&redacted_error);
        if !known.has_reached || known.lost_at.is_some() {
            return;
        }
        known.lost_at = Some(now);
        let error = redacted_error
            .as_deref()
            .filter(|error| !error.is_empty())
            .unwrap_or("no answer");
        let holding = if self.holds_results {
            "Until it reaches them again it holds the results of failed checks of public \
             addresses, so their monitors keep their status, and still reports those of private \
             addresses. Set PROBE_HOLD_RESULTS_WHEN_OFFLINE=false to report them all."
        } else {
            "Its failed checks of public addresses are reported as they are \
             (PROBE_HOLD_RESULTS_WHEN_OFFLINE=false)."
        };
        let message = format!(
            "This probe lost its internet access: it reached none of the reference sites it \
             reached before ({error}). {holding}"
        );
        tracing::warn!("{message}");
    }

    /// Whether a failed check is reported (`canReportFailedCheck`): not one of a scheduled
    /// check of a public address while this probe holds results and has lost the internet
    /// access it had, which `check_reference_sites` asks again (`None` when it could not).
    pub(crate) async fn can_report_failed_check<F>(
        &self,
        check_reference_sites: impl FnOnce() -> F,
    ) -> bool
    where
        F: Future<Output = Option<ReferenceSitesVerdict>>,
    {
        let Some(target) = scheduled_target() else {
            return true;
        };
        if !self.holds_results || !self.known.lock().has_reached {
            return true;
        }
        if !self.is_public(&target).await {
            return true;
        }
        let Some(verdict) = check_reference_sites().await else {
            return true;
        };
        self.record(&verdict, Utc::now());
        if verdict.is_online {
            return true;
        }
        let mut known = self.known.lock();
        if known.held_monitor_ids.len() < MAX_HELD_MONITORS_COUNTED {
            known.held_monitor_ids.insert(target.monitor_id);
        }
        false
    }

    /// Whether every host `target` checks is on the internet (`isPublic`).
    async fn is_public(&self, target: &CheckTarget) -> bool {
        if target.is_always_public {
            return true;
        }
        if target.hosts.is_empty() {
            return false;
        }
        for host in &target.hosts {
            if !self.is_public_host(host).await {
                return false;
            }
        }
        true
    }

    /// Whether `host` is on the internet (`isPublicHost`): a name that cannot be looked up in
    /// time is taken for one.
    async fn is_public_host(&self, host: &str) -> bool {
        if let Ok(ip) = host.parse::<IpAddr>() {
            return classify_ip(ip) == AddressTier::Public;
        }
        if !host.contains('.')
            || INTERNAL_NAME_SUFFIXES
                .iter()
                .any(|suffix| host.ends_with(suffix))
        {
            return false;
        }
        match tokio::time::timeout(NAME_RESOLVE_TIMEOUT, self.resolver.lookup(host, 0)).await {
            Ok(Ok(addrs)) => addrs
                .iter()
                .all(|addr| classify_ip(addr.ip()) == AddressTier::Public),
            _ => true,
        }
    }

    /// What is known, once the sites were asked (`getReport`).
    pub(crate) fn report(&self) -> Option<EgressReport> {
        let known = self.known.lock();
        let checked_at = known.checked_at?;
        Some(EgressReport {
            reachable: known.reachable,
            has_reached: known.has_reached,
            lost_at: known.lost_at.map(iso),
            error: known.error.as_deref().map(redact_log_string),
            holds_results: self.holds_results,
            held_monitor_count: known.held_monitor_ids.len(),
            checked_at: iso(checked_at),
        })
    }
}

/// `time` as JavaScript's `toISOString` writes it.
fn iso(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::Millis, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{capture_logs, FakeResolver};
    use chrono::TimeZone;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const OFFLINE: ReferenceSitesVerdict = ReferenceSitesVerdict {
        is_online: false,
        error: None,
    };

    fn egress(holds_results: bool, resolver: FakeResolver) -> ProbeEgress {
        ProbeEgress::resolving_with(holds_results, Arc::new(resolver))
    }

    fn at(hour: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 13, hour, 0, 0)
            .single()
            .unwrap_or_default()
    }

    fn target(hosts: &[&str]) -> CheckTarget {
        CheckTarget {
            monitor_id: "mon-1".to_string(),
            hosts: hosts.iter().map(ToString::to_string).collect(),
            is_always_public: false,
        }
    }

    #[test]
    fn hosts_are_read_as_the_ts_probe_reads_them() {
        for (destination, host) in [
            ("https://Example.COM./status", Some("example.com")),
            ("http://[2606:4700::1111]:8080/", Some("2606:4700::1111")),
            ("mysql://db.example.com:3306/app", Some("db.example.com")),
            ("http://", None),
            ("file:///etc/hosts", None),
            ("  Example.com:443/path ", Some("example.com")),
            ("1.1.1.1", Some("1.1.1.1")),
            ("1.1.1.1:53", Some("1.1.1.1")),
            ("2606:4700::1111", Some("2606:4700::1111")),
            ("[2606:4700::1111]:53", Some("2606:4700::1111")),
            ("[2606:4700::1111", None),
            ("[]", None),
            ("a:b:c", Some("a:b:c")),
            ("", None),
            ("/path", None),
        ] {
            assert_eq!(host_of(destination).as_deref(), host, "{destination}");
        }
    }

    #[test]
    fn a_step_s_target_is_what_its_monitor_type_checks() {
        let hosts = |monitor_type: &str, step: Value| CheckTarget::of("m", monitor_type, &step);
        for monitor_type in [
            "Website",
            "API",
            "SSL Certificate",
            "Ping",
            "IP",
            "Port",
            "NTP",
        ] {
            let step =
                json!({ "monitorDestination": { "_type": "URL", "value": "https://a.example/" } });
            assert_eq!(
                hosts(monitor_type, step).hosts,
                vec!["a.example"],
                "{monitor_type}"
            );
        }
        assert!(hosts("Website", json!({})).hosts.is_empty());
        // A DNS step's server, else the name it asks about.
        let dns = json!({ "dnsMonitor": { "hostname": "1.1.1.1", "queryName": "a.example" } });
        assert_eq!(hosts("DNS", dns).hosts, vec!["1.1.1.1"]);
        let dns = json!({ "dnsMonitor": { "hostname": "", "queryName": "a.example" } });
        assert_eq!(hosts("DNS", dns).hosts, vec!["a.example"]);
        // Every DNSSEC resolver, the defaults when it lists none, each once.
        let dnssec =
            json!({ "dnssecMonitor": { "resolvers": ["9.9.9.9", "9.9.9.9:53", "8.8.8.8"] } });
        assert_eq!(hosts("DNSSEC", dnssec).hosts, vec!["9.9.9.9", "8.8.8.8"]);
        let dnssec = json!({ "dnssecMonitor": { "resolvers": [] } });
        assert_eq!(
            hosts("DNSSEC", dnssec).hosts,
            vec!["1.1.1.1", "8.8.8.8", "9.9.9.9"]
        );
        assert!(hosts("DNSSEC", json!({})).hosts.is_empty());
        let sql = json!({ "sqlMonitor": { "host": "db.example" } });
        assert_eq!(hosts("SQL Query", sql).hosts, vec!["db.example"]);
        let database = json!({ "databaseMonitor": { "host": "10.0.0.5" } });
        assert_eq!(hosts("Database", database).hosts, vec!["10.0.0.5"]);
        let page = json!({ "externalStatusPageMonitor": { "statusPageUrl": "https://status.example/api" } });
        assert_eq!(
            hosts("External Status Page", page).hosts,
            vec!["status.example"]
        );
        // A Domain check asks registries; a type the probe does not check checks nothing.
        let domain = hosts("Domain", json!({}));
        assert!(domain.is_always_public && domain.hosts.is_empty());
        let manual = hosts(
            "Manual",
            json!({ "monitorDestination": "https://a.example/" }),
        );
        assert!(!manual.is_always_public && manual.hosts.is_empty());
    }

    #[test]
    fn a_script_checks_the_addresses_written_in_it() {
        for (script, hosts) in [
            (
                "await page.goto('https://www.example.com/login');\n\
                 await axios.get(\"HTTP://api.example.com:8443?a=1\");\n\
                 new WebSocket(`wss://live.example.com`); // https://www.example.com",
                vec!["www.example.com", "api.example.com", "live.example.com"],
            ),
            (
                "http.request({ host: '10.0.0.5' }); // As https://www.example.com.",
                vec!["10.0.0.5", "www.example.com"],
            ),
            ("await axios.get('http://intranet/')", vec!["intranet"]),
            // Put together as the script runs.
            (
                "axios.get('https://www.example.com'); axios.get(`https://${host}/`)",
                vec![],
            ),
            ("axios.get('https://' + host)", vec![]),
            ("return { data: 1.5, page: 'mailto://nobody' };", vec![]),
        ] {
            for monitor_type in ["Synthetic Monitor", "Custom JavaScript Code"] {
                let step = json!({ "customCode": script });
                let target = CheckTarget::of("m", monitor_type, &step);
                assert_eq!(target.hosts, hosts, "{script}");
                assert!(!target.is_always_public);
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn public_targets_are_told_from_private_ones() {
        let public = egress(true, FakeResolver::answering(&[[1, 1, 1, 1].into()]));
        assert!(
            public
                .is_public(&target(&["1.1.1.1", "2606:4700::1111"]))
                .await
        );
        assert!(public.is_public(&target(&["status.example"])).await);
        for private in [
            "10.0.0.5",
            "127.0.0.1",
            "::1",
            "203.0.113.7",
            "intranet",
            "db.corp",
            "printer.home.arpa",
            "api.svc",
        ] {
            assert!(!public.is_public(&target(&[private])).await, "{private}");
        }
        assert!(!public.is_public(&target(&["1.1.1.1", "10.0.0.5"])).await);
        assert!(!public.is_public(&target(&[])).await);
        let mut always = target(&[]);
        always.is_always_public = true;
        assert!(public.is_public(&always).await);
        // A name of a private address is private; one that cannot be looked up, public.
        let private_name = egress(
            true,
            FakeResolver::answering(&[[1, 1, 1, 1].into(), [192, 168, 1, 9].into()]),
        );
        assert!(!private_name.is_public(&target(&["db.example"])).await);
        let unknown = egress(true, FakeResolver::failing("no such host"));
        assert!(unknown.is_public(&target(&["db.example"])).await);
        let nameless = egress(true, FakeResolver::answering(&[]));
        assert!(nameless.is_public(&target(&["db.example"])).await);
        let slow = egress(true, FakeResolver::hanging());
        let started = tokio::time::Instant::now();
        assert!(slow.is_public(&target(&["db.example"])).await);
        let waited = started.elapsed();
        assert!(
            (NAME_RESOLVE_TIMEOUT..NAME_RESOLVE_TIMEOUT + Duration::from_secs(1)).contains(&waited),
            "{waited:?}"
        );
    }

    #[test]
    fn losing_and_regaining_the_internet_is_recorded_and_said() -> TestResult {
        let (logs, _guard) = capture_logs();
        let holding = egress(true, FakeResolver::failing("unused"));
        assert_eq!(holding.report(), None);
        // A probe that never reached the internet has not lost it.
        holding.record(&OFFLINE, at(1));
        assert_eq!(
            serde_json::to_value(holding.report())?,
            json!({
                "reachable": false,
                "hasReached": false,
                "lostAt": null,
                "error": null,
                "holdsResults": true,
                "heldMonitorCount": 0,
                "checkedAt": "2026-12-13T01:00:00.000Z",
            })
        );
        holding.record(&ReferenceSitesVerdict::ONLINE, at(2));
        let lost = ReferenceSitesVerdict {
            is_online: false,
            error: Some("google.com: Request timed out".to_string()),
        };
        holding.record(&lost, at(3));
        holding
            .known
            .lock()
            .held_monitor_ids
            .insert("mon-1".to_string());
        holding.record(&OFFLINE, at(4));
        assert_eq!(
            serde_json::to_value(holding.report())?,
            json!({
                "reachable": false,
                "hasReached": true,
                "lostAt": "2026-12-13T03:00:00.000Z",
                "error": null,
                "holdsResults": true,
                "heldMonitorCount": 1,
                "checkedAt": "2026-12-13T04:00:00.000Z",
            })
        );
        assert_eq!(logs.count("WARN message=This probe lost its internet access: it reached none of the reference sites it reached before (google.com: Request timed out). Until it reaches them again it holds the results of failed checks of public addresses, so their monitors keep their status, and still reports those of private addresses. Set PROBE_HOLD_RESULTS_WHEN_OFFLINE=false to report them all."), 1);
        holding.record(&ReferenceSitesVerdict::ONLINE, at(5));
        assert_eq!(logs.count("INFO message=This probe reaches the internet again, after losing its access at 2026-12-13T03:00:00.000Z. The 1 monitors of public addresses whose failed checks it held are judged again."), 1);
        let report = holding.report();
        assert_eq!(
            report.map(|r| (r.reachable, r.lost_at, r.held_monitor_count)),
            Some((true, None, 0))
        );

        let reporting = egress(false, FakeResolver::failing("unused"));
        reporting.record(&ReferenceSitesVerdict::ONLINE, at(1));
        reporting.record(&OFFLINE, at(2));
        assert_eq!(logs.count("WARN message=This probe lost its internet access: it reached none of the reference sites it reached before (no answer). Its failed checks of public addresses are reported as they are (PROBE_HOLD_RESULTS_WHEN_OFFLINE=false)."), 1);
        reporting.record(&ReferenceSitesVerdict::ONLINE, at(3));
        assert_eq!(logs.count("INFO message=This probe reaches the internet again, after losing its access at 2026-12-13T02:00:00.000Z."), 1);
        Ok(())
    }

    #[tokio::test]
    async fn only_failed_scheduled_checks_of_public_addresses_are_held() {
        let asked = AtomicUsize::new(0);
        // What the sites are found to say, when they are asked (`None`: it could not ask).
        let sites_say = Mutex::new(Some(OFFLINE));
        let ask = || async {
            asked.fetch_add(1, Ordering::SeqCst);
            sites_say.lock().clone()
        };
        let holding = egress(true, FakeResolver::answering(&[[1, 1, 1, 1].into()]));
        // Outside a scheduled check (a monitor test) every failure is reported.
        assert!(holding.can_report_failed_check(ask).await);
        let held = run_scheduled(async {
            // A step's target is set only inside a scheduled check.
            start_step(|| target(&["1.1.1.1"]));
            // Before the probe ever reached the internet, a failure is reported.
            let before = holding.can_report_failed_check(ask).await;
            holding.record(&ReferenceSitesVerdict::ONLINE, Utc::now());
            let held = holding.can_report_failed_check(ask).await;
            let again = holding.can_report_failed_check(ask).await;
            start_step(|| target(&["10.0.0.5"]));
            let private = holding.can_report_failed_check(ask).await;
            start_step(|| target(&["1.1.1.1"]));
            *sites_say.lock() = None;
            let unasked = holding.can_report_failed_check(ask).await;
            *sites_say.lock() = Some(ReferenceSitesVerdict::ONLINE);
            let back = holding.can_report_failed_check(ask).await;
            (before, held, again, private, unasked, back)
        })
        .await;
        assert_eq!(held, (true, false, false, true, true, true));
        // Only the public target was asked about, and the monitor held counted once.
        assert_eq!(asked.load(Ordering::SeqCst), 4);
        assert_eq!(holding.report().map(|r| r.held_monitor_count), Some(0));

        // The monitors held are counted up to a bound.
        *sites_say.lock() = Some(OFFLINE);
        holding
            .known
            .lock()
            .held_monitor_ids
            .extend((0..MAX_HELD_MONITORS_COUNTED).map(|n| n.to_string()));
        let held = run_scheduled(async {
            start_step(|| target(&["1.1.1.1"]));
            holding.can_report_failed_check(ask).await
        })
        .await;
        assert!(!held);
        let counted = holding.report().map(|r| r.held_monitor_count);
        assert_eq!(counted, Some(MAX_HELD_MONITORS_COUNTED));

        let reporting = egress(false, FakeResolver::answering(&[[1, 1, 1, 1].into()]));
        reporting.record(&ReferenceSitesVerdict::ONLINE, Utc::now());
        let reported = run_scheduled(async {
            start_step(|| target(&["1.1.1.1"]));
            reporting.can_report_failed_check(ask).await
        })
        .await;
        assert!(reported);
        assert_eq!(asked.load(Ordering::SeqCst), 5);
    }

    #[test]
    fn egress_errors_are_redacted_before_logging_and_reporting() {
        let probe = egress(true, FakeResolver::answering(&[]));
        probe.record(&ReferenceSitesVerdict::ONLINE, at(1));

        let (logs, _guard) = capture_logs();
        let secret_err = "proxy http://alice:supersecret@proxy.internal:3128 failed with Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.payload.sig";
        probe.record(
            &ReferenceSitesVerdict {
                is_online: false,
                error: Some(secret_err.to_string()),
            },
            at(2),
        );

        let report_err = probe.report().and_then(|r| r.error).unwrap_or_default();
        assert!(
            !report_err.contains("supersecret"),
            "report leaked password: {report_err}"
        );
        assert!(
            !report_err.contains("eyJhbGciOiJIUzI1NiJ9"),
            "report leaked bearer token: {report_err}"
        );
        assert!(
            report_err.contains("[REDACTED]"),
            "expected redacted placeholder in report: {report_err}"
        );
        assert_eq!(logs.count("supersecret"), 0, "logs leaked password");
        assert_eq!(
            logs.count("eyJhbGciOiJIUzI1NiJ9"),
            0,
            "logs leaked bearer token"
        );
        assert!(
            logs.count("[REDACTED]") >= 1,
            "expected redacted placeholder in logs"
        );
    }
}
