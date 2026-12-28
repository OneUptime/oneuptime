//! Whether this probe can ping (`ProbeCapabilityCheck.ts`, its ICMP half, and the ICMP part of
//! `Register.reportIfOffline`).
//!
//! As the probe starts it pings its own loopback address once, before its first checks, and, if
//! that works, the reference sites while they run. A probe that cannot ping, or whose pings are
//! blocked on their way out while it still reaches the sites over HTTPS, checks its Ping and IP
//! monitors over TCP port 80 instead, saying why in each result's `pingFallback`; every ten
//! minutes it checks again, and pings once it can.

use crate::monitors::online_check::OnlineCheck;
use crate::monitors::ping::js_prefix;
use crate::packet_capture::runner::{current_process_privileges, ProcessPrivilegeInfo};
use crate::wire::{PingFallback, PingFallbackCause};
use parking_lot::Mutex;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::MissedTickBehavior;

/// The port a Ping or IP check connects to instead (`PING_FALLBACK_PORT`).
pub(crate) const PING_FALLBACK_PORT: u16 = 80;

/// How often a probe that cannot ping checks again (`ICMP_RECHECK_INTERVAL_MS`).
pub(crate) const ICMP_RECHECK_INTERVAL: Duration = Duration::from_secs(10 * 60);

/// How long the loopback ping may take (`ICMP_CHECK_TIMEOUT_MS`).
const ICMP_CHECK_TIMEOUT: Duration = Duration::from_millis(2500);

/// The longest `pingFallback.reason` (`MAX_PING_FALLBACK_REASON_LENGTH`).
const MAX_PING_FALLBACK_REASON_LENGTH: usize = 500;

/// The most of ping's output a finding quotes.
const MAX_DETAIL_LENGTH: usize = 240;

/// Where the loopback ping is looked for (`UNIX_PING_CANDIDATES`).
const UNIX_PING_CANDIDATES: [&str; 3] = ["/bin/ping", "/usr/bin/ping", "/sbin/ping"];

/// The loopback ping: one echo request, a second's wait (`defaultPingArgs` on Linux).
const LOOPBACK_PING_ARGS: [&str; 6] = ["-n", "-c", "1", "-W", "1", "127.0.0.1"];

/// Words that mean ping lacks the privileges to send (`ICMP_PERMISSION_FAILURE_MARKERS`).
const ICMP_PERMISSION_FAILURE_MARKERS: [&str; 8] = [
    "operation not permitted",
    "permission denied",
    "must be superuser",
    "lacks privilege",
    "cap_net_raw",
    "socket:",
    "eperm",
    "eacces",
];

const NO_PING_BINARY: &str = "ICMP ping binary (/bin/ping) was not found. Install iputils-ping or use the official OneUptime probe image.";
const SELF_CHECK_FAILED: &str = "ICMP capability self-check failed.";
const OUTBOUND_BLOCKED_AT_START: &str = "Outbound ICMP checks are blocked by the network or cloud provider; temporarily falling back to TCP port 80 checks until ICMP recovers.";
const OUTBOUND_STILL_BLOCKED: &str = "Outbound ICMP is blocked by the network or cloud provider; temporarily falling back to TCP port 80 checks until ICMP recovers.";

/// What is known of this probe's pings (`IcmpCapabilityStatus`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct IcmpStatus {
    /// Whether the loopback ping worked.
    pub(crate) icmp_capable: bool,
    /// What kept it from working, or why the probe does not ping.
    pub(crate) icmp_error: Option<String>,
    /// Whether Ping and IP monitors are checked over TCP port 80.
    pub(crate) icmp_fallback_active: bool,
}

impl IcmpStatus {
    fn healthy() -> Self {
        Self {
            icmp_capable: true,
            icmp_error: None,
            icmp_fallback_active: false,
        }
    }
}

/// What is known, shared by every clone.
#[derive(Debug)]
struct Known {
    status: IcmpStatus,
    /// Whether the probe pings its loopback address but not the reference sites.
    outbound_blocked: bool,
    recheck_in_progress: bool,
}

/// Whether this probe can ping, and how it finds out.
#[derive(Debug, Clone)]
pub(crate) struct IcmpCapability {
    /// Where the loopback ping is looked for.
    candidates: Arc<[PathBuf]>,
    /// The port a check connects to instead (another in tests).
    fallback_port: u16,
    /// What this process may do, so that a `ping` without a right to its socket is told apart
    /// from a container without the capability.
    privileges: Option<ProcessPrivilegeInfo>,
    known: Arc<Mutex<Known>>,
}

impl Default for IcmpCapability {
    fn default() -> Self {
        Self {
            privileges: current_process_privileges(),
            ..Self::looking_at(UNIX_PING_CANDIDATES.iter().map(PathBuf::from).collect())
        }
    }
}

/// What lets a `ping` that has no right to its socket ping again, for a probe with `privileges`.
fn what_lets_it_ping(privileges: Option<ProcessPrivilegeInfo>) -> &'static str {
    if privileges.is_some_and(|own| own.no_new_privs && own.is_net_raw_out_of_reach()) {
        "The container has CAP_NET_RAW, but no-new-privileges keeps it from the probe: start the container without no-new-privileges, or configure net.ipv4.ping_group_range to enable native ICMP monitoring."
    } else {
        "Grant CAP_NET_RAW or configure net.ipv4.ping_group_range to enable native ICMP monitoring."
    }
}

/// What the loopback ping printed and how it ended (`ExecPingResult`).
#[derive(Debug, Default)]
struct LoopbackPing {
    ok: bool,
    stdout: String,
    stderr: String,
    error_message: String,
    error_code: Option<&'static str>,
}

impl IcmpCapability {
    /// A probe's check looking for ping at `candidates`, in order.
    pub(crate) fn looking_at(candidates: Vec<PathBuf>) -> Self {
        Self {
            candidates: candidates.into(),
            fallback_port: PING_FALLBACK_PORT,
            privileges: None,
            known: Arc::new(Mutex::new(Known {
                status: IcmpStatus::healthy(),
                outbound_blocked: false,
                recheck_in_progress: false,
            })),
        }
    }

    /// This check, its checks over TCP connecting to `port` (a local one in tests).
    #[cfg(test)]
    pub(crate) fn with_fallback_port(mut self, port: u16) -> Self {
        self.fallback_port = port;
        self
    }

    /// The port a Ping or IP check connects to when the probe does not ping.
    pub(crate) fn fallback_port(&self) -> u16 {
        self.fallback_port
    }

    /// What is known now.
    pub(crate) fn status(&self) -> IcmpStatus {
        self.known.lock().status.clone()
    }

    /// Whether Ping and IP monitors are checked over TCP port 80 (`isIcmpFallbackActive`).
    pub(crate) fn is_fallback_active(&self) -> bool {
        self.known.lock().status.icmp_fallback_active
    }

    /// What a check made over TCP port 80 says of why (`getPingFallback`).
    pub(crate) fn ping_fallback(&self) -> PingFallback {
        let known = self.known.lock();
        let error = known
            .status
            .icmp_error
            .as_deref()
            .unwrap_or_default()
            .trim();
        let reason = js_prefix(error, MAX_PING_FALLBACK_REASON_LENGTH);
        PingFallback {
            port: self.fallback_port,
            cause: if known.outbound_blocked {
                PingFallbackCause::IcmpBlockedOutbound
            } else {
                PingFallbackCause::NoIcmpOnProbe
            },
            reason: if reason.is_empty() {
                SELF_CHECK_FAILED.to_string()
            } else {
                reason
            },
        }
    }

    /// The probe cannot ping (`markIcmpDegraded`).
    fn mark_degraded(&self, error: String, fallback_active: bool) {
        let mut known = self.known.lock();
        known.outbound_blocked = false;
        known.status = IcmpStatus {
            icmp_capable: false,
            icmp_error: Some(error),
            icmp_fallback_active: fallback_active,
        };
    }

    /// The probe pings itself but not the reference sites (`markOutboundIcmpBlocked`).
    fn mark_outbound_blocked(&self, error: &str) {
        let mut known = self.known.lock();
        known.outbound_blocked = true;
        known.status = IcmpStatus {
            icmp_capable: false,
            icmp_error: Some(error.to_string()),
            icmp_fallback_active: true,
        };
    }

    /// The probe pings (`markIcmpHealthy`).
    fn mark_healthy(&self) {
        let was_degraded = {
            let mut known = self.known.lock();
            let was_degraded = !known.status.icmp_capable || known.status.icmp_fallback_active;
            known.outbound_blocked = false;
            known.status = IcmpStatus::healthy();
            was_degraded
        };
        if was_degraded {
            tracing::info!("ICMP ping capability recovered on this probe; resuming native ICMP checks instead of TCP port 80 fallback.");
        }
    }

    /// The loopback ping failed for `error`: the fallback stays as it was.
    fn mark_incapable(&self, error: String) -> IcmpStatus {
        let mut known = self.known.lock();
        known.status.icmp_capable = false;
        known.status.icmp_error = Some(error);
        known.status.clone()
    }

    /// Pings the loopback address once (`checkIcmpCapability`).
    pub(crate) async fn check(&self) -> IcmpStatus {
        let Some(binary) = self.candidates.iter().find(|path| path.exists()) else {
            return self.mark_incapable(NO_PING_BINARY.to_string());
        };
        let run = ping_loopback(binary).await;
        let combined = [&run.stderr, &run.stdout, &run.error_message]
            .into_iter()
            .filter(|part| !part.trim().is_empty())
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(" ");
        let combined = combined.trim();
        let lower = combined.to_lowercase();
        let code = run.error_code.unwrap_or_default();
        let binary = binary.display();
        if code == "ENOENT"
            || ["enoent", "not found", "no such file"]
                .iter()
                .any(|marker| lower.contains(marker))
        {
            // A run that failed always has words: the fallbacks only keep the TS probe's.
            let shown = Some(combined)
                .filter(|words| !words.is_empty())
                .unwrap_or("ENOENT");
            return self.mark_incapable(format!("ICMP ping binary ({binary}) could not be executed: {shown}. Install iputils-ping or use the official OneUptime probe image."));
        }
        if code == "EPERM"
            || code == "EACCES"
            || ICMP_PERMISSION_FAILURE_MARKERS
                .iter()
                .any(|marker| lower.contains(marker))
        {
            let detail = js_prefix(combined, MAX_DETAIL_LENGTH);
            let fix = what_lets_it_ping(self.privileges);
            return self.mark_incapable(format!(
                "ICMP ping lacks CAP_NET_RAW / raw socket privileges ({detail}). {fix}"
            ));
        }
        if !run.ok {
            let detail = Some(combined)
                .filter(|words| !words.is_empty())
                .unwrap_or("ping exited non-zero");
            let detail = js_prefix(detail, MAX_DETAIL_LENGTH);
            return self.mark_incapable(format!(
                "ICMP loopback self-check against 127.0.0.1 failed: {detail}"
            ));
        }
        let outbound_blocked = self.known.lock().outbound_blocked;
        if !outbound_blocked {
            self.mark_healthy();
        }
        self.status()
    }

    /// Pings the loopback address before the first checks run. A probe that cannot ping checks
    /// over TCP port 80 from then on: a ping would fail at once, and a host that is up would be
    /// reported offline.
    pub(crate) async fn ping_itself(&self) {
        if !self.check().await.icmp_capable {
            self.known.lock().status.icmp_fallback_active = true;
        }
    }

    /// What the probe decides once it has pinged itself (`Register.reportIfOffline`): with no
    /// usable ping it checks over TCP port 80 if it reaches the reference sites over HTTPS, and
    /// so it does when it pings itself but not them.
    async fn ask_the_sites(&self, online_check: &OnlineCheck) {
        let status = self.status();
        let website = online_check.can_probe_website_monitors().await;
        let ping = status.icmp_capable && online_check.can_probe_ping_monitors().await;
        // A loopback ping that failed always says why.
        let failure = status.icmp_error.filter(|_| !status.icmp_capable);
        if let Some(error) = failure {
            if website {
                let message = format!("ICMP ping self-check failed ({error}). Temporarily falling back to TCP port 80 checks for Ping/IP monitors; native ICMP will be re-checked periodically and restored automatically once available.");
                tracing::warn!("{message}");
            } else {
                let message = format!("ICMP ping self-check failed: {error}");
                tracing::error!("{message}");
            }
            self.mark_degraded(error, website);
        } else if !ping && website {
            self.mark_outbound_blocked(OUTBOUND_BLOCKED_AT_START);
            tracing::warn!("Ping monitoring is currently blocked outbound on this machine (often restricted by cloud providers such as Azure, AWS, or GCP). Temporarily falling back to TCP port 80 checks; outbound ICMP will be re-checked periodically and restored automatically once available.");
        } else if ping {
            self.mark_healthy();
        }
    }

    /// Both, as the probe starts.
    #[cfg(test)]
    pub(crate) async fn decide_at_start(&self, online_check: &OnlineCheck) {
        self.ping_itself().await;
        self.ask_the_sites(online_check).await;
    }

    /// Checks again whether a probe that does not ping can (`recheckIcmpIfDegraded`).
    pub(crate) async fn recheck_if_degraded(&self, online_check: &OnlineCheck) -> IcmpStatus {
        let was_outbound_blocked = {
            let mut known = self.known.lock();
            let healthy = known.status.icmp_capable && !known.status.icmp_fallback_active;
            if healthy || known.recheck_in_progress {
                return known.status.clone();
            }
            known.recheck_in_progress = true;
            std::mem::take(&mut known.outbound_blocked)
        };
        let status = self.recheck(online_check, was_outbound_blocked).await;
        self.known.lock().recheck_in_progress = false;
        status
    }

    async fn recheck(&self, online_check: &OnlineCheck, was_outbound_blocked: bool) -> IcmpStatus {
        if !self.check().await.icmp_capable {
            let mut known = self.known.lock();
            known.status.icmp_fallback_active = true;
            return known.status.clone();
        }
        // A self-hosted probe never finds its pings blocked: its online check always says yes.
        if was_outbound_blocked && !online_check.can_probe_ping_monitors().await {
            // The loopback ping that just worked left no error to give.
            self.mark_outbound_blocked(OUTBOUND_STILL_BLOCKED);
            return self.status();
        }
        self.mark_healthy();
        self.status()
    }

    /// Decides once the probe has pinged itself, then checks again every `interval`
    /// (`startPeriodicRecheck`), a tick that comes while a check runs skipped.
    pub(crate) async fn watch(&self, online_check: &OnlineCheck, interval: Duration) {
        self.ask_the_sites(online_check).await;
        let mut ticks = tokio::time::interval_at(tokio::time::Instant::now() + interval, interval);
        ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            ticks.tick().await;
            self.recheck_if_degraded(online_check).await;
        }
    }
}

/// Runs the loopback ping at `binary` as Node's `execFile` would, with its words for how it
/// ended (`defaultExecPing`).
async fn ping_loopback(binary: &Path) -> LoopbackPing {
    let command = format!("{} {}", binary.display(), LOOPBACK_PING_ARGS.join(" "));
    let run = tokio::process::Command::new(binary)
        .args(LOOPBACK_PING_ARGS)
        .env("LANG", "C")
        .env("LC_ALL", "C")
        .kill_on_drop(true)
        .output();
    match tokio::time::timeout(ICMP_CHECK_TIMEOUT, run).await {
        Ok(Ok(output)) => {
            let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
            let ok = output.status.success();
            LoopbackPing {
                ok,
                stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
                error_message: if ok {
                    String::new()
                } else {
                    format!("Command failed: {command}\n{stderr}")
                },
                stderr,
                error_code: None,
            }
        }
        Ok(Err(error)) => {
            let code = match error.kind() {
                std::io::ErrorKind::NotFound => Some("ENOENT"),
                std::io::ErrorKind::PermissionDenied => Some("EACCES"),
                _ => None,
            };
            let reason = code.map_or_else(|| error.to_string(), ToString::to_string);
            LoopbackPing {
                error_message: format!("spawn {} {reason}", binary.display()),
                error_code: code,
                ..LoopbackPing::default()
            }
        }
        // Killed for taking too long: what it printed is not kept.
        Err(_) => LoopbackPing {
            error_message: format!("Command failed: {command}\n"),
            ..LoopbackPing::default()
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitors::ping::PingProgram;
    use crate::test_support::{capture_logs, serve, write_script};
    use axum::routing::get;
    use axum::Router;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A script at `dir/name` that prints `stdout` and `stderr` and exits with `status`.
    fn fake_ping(
        dir: &Path,
        name: &str,
        stdout: &str,
        stderr: &str,
        status: u8,
    ) -> std::io::Result<PathBuf> {
        write_script(
            dir,
            name,
            &format!("printf '%s' '{stdout}'\nprintf '%s' '{stderr}' >&2\nexit {status}"),
        )
    }

    /// A ping at `dir/ping` that answers for every host, and records what it was asked.
    fn answering_ping(dir: &Path) -> std::io::Result<PathBuf> {
        write_script(
            dir,
            "ping",
            "printf '%s LANG=%s LC_ALL=%s\\n' \"$*\" \"$LANG\" \"$LC_ALL\" >> \"$0.args\"\n\
             echo 'PING 127.0.0.1 (127.0.0.1) 56(84) bytes of data.'\n\
             echo '64 bytes from 127.0.0.1: icmp_seq=1 ttl=64 time=0.040 ms'",
        )
    }

    /// A cloud probe's online check whose site answers when `website`, and whose ping round
    /// pings 127.0.0.1 with the scripts in `ping_dir`.
    async fn online_check(
        website: bool,
        ping_dir: &Path,
    ) -> Result<OnlineCheck, Box<dyn std::error::Error>> {
        let site = if website {
            let addr = serve(Router::new().route("/", get(|| async { "up" }))).await?;
            format!("http://{addr}/")
        } else {
            let closed = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?;
            format!("http://{closed}/")
        };
        let program = PingProgram::in_dir(ping_dir, Duration::from_secs(5));
        Ok(OnlineCheck::asking(vec![site]).pinging(vec!["127.0.0.1".into()], program))
    }

    /// What the loopback ping of a script printing `stdout` and `stderr` and exiting with
    /// `status` found, and the script's path.
    /// Writes `content` to `path` from a child process, as `write_script` does, with `mode`.
    fn write_file(path: &Path, content: &str, mode: u32) -> std::io::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        std::process::Command::new("/bin/sh")
            .args(["-c", r#"printf '%s' "$1" > "$0""#])
            .arg(path)
            .arg(content)
            .status()?
            .success()
            .then_some(())
            .ok_or(std::io::Error::other("could not write the file"))?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
    }

    async fn checked(
        dir: &Path,
        stdout: &str,
        stderr: &str,
        status: u8,
    ) -> Result<(String, PathBuf), Box<dyn std::error::Error>> {
        let ping = fake_ping(dir, "ping", stdout, stderr, status)?;
        let status = IcmpCapability::looking_at(vec![ping.clone()]).check().await;
        assert!(!status.icmp_capable);
        Ok((status.icmp_error.ok_or("no error")?, ping))
    }

    fn blocked(error: &str) -> IcmpStatus {
        IcmpStatus {
            icmp_capable: false,
            icmp_error: Some(error.to_string()),
            icmp_fallback_active: true,
        }
    }

    #[tokio::test]
    async fn the_loopback_ping_is_run_once_with_the_c_locale() -> TestResult {
        let dir = tempfile::tempdir()?;
        let ping = answering_ping(dir.path())?;
        let capability = IcmpCapability::looking_at(vec![dir.path().join("missing"), ping]);
        assert_eq!(capability.check().await, IcmpStatus::healthy());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("ping.args"))?,
            "-n -c 1 -W 1 127.0.0.1 LANG=C LC_ALL=C\n"
        );
        assert_eq!(
            IcmpCapability::default().candidates[..],
            [
                PathBuf::from("/bin/ping"),
                PathBuf::from("/usr/bin/ping"),
                PathBuf::from("/sbin/ping")
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn what_kept_the_loopback_ping_from_working_is_said() -> TestResult {
        let none = IcmpCapability::looking_at(Vec::new()).check().await;
        assert_eq!(none.icmp_error.as_deref(), Some(NO_PING_BINARY));
        assert!(!none.icmp_fallback_active);

        let dir = tempfile::tempdir()?;
        let (error, ping) =
            checked(dir.path(), "", "ping: socket: Operation not permitted\n", 2).await?;
        let command = format!("{} -n -c 1 -W 1 127.0.0.1", ping.display());
        assert_eq!(
            error,
            format!("ICMP ping lacks CAP_NET_RAW / raw socket privileges (ping: socket: Operation not permitted\n Command failed: {command}\nping: socket: Operation not permitted). Grant CAP_NET_RAW or configure net.ipv4.ping_group_range to enable native ICMP monitoring.")
        );

        // The container has the capability, and no-new-privileges keeps it from the probe.
        let held_back = ProcessPrivilegeInfo {
            effective_uid: 65532,
            cap_eff: Some(0),
            cap_bnd: Some(1 << 13),
            no_new_privs: true,
        };
        let capability = IcmpCapability {
            privileges: Some(held_back),
            ..IcmpCapability::looking_at(vec![ping.clone()])
        };
        let error = capability.check().await.icmp_error.ok_or("no error")?;
        assert!(
            error.ends_with(" The container has CAP_NET_RAW, but no-new-privileges keeps it from the probe: start the container without no-new-privileges, or configure net.ipv4.ping_group_range to enable native ICMP monitoring."),
            "{error}"
        );
        for elsewhere in [
            ProcessPrivilegeInfo {
                no_new_privs: false,
                ..held_back
            },
            ProcessPrivilegeInfo {
                cap_bnd: Some(0),
                ..held_back
            },
            ProcessPrivilegeInfo {
                effective_uid: 0,
                ..held_back
            },
        ] {
            assert!(what_lets_it_ping(Some(elsewhere)).starts_with("Grant CAP_NET_RAW or "));
        }

        let missing = "ping: error while loading shared libraries: libcap.so.2: cannot open shared object file: No such file or directory\n";
        let (error, _) = checked(dir.path(), "", missing, 127).await?;
        assert_eq!(
            error,
            format!("ICMP ping binary ({}) could not be executed: {missing} Command failed: {command}\n{}. Install iputils-ping or use the official OneUptime probe image.", ping.display(), missing.trim_end())
        );

        let (error, _) = checked(dir.path(), "PING 127.0.0.1\n", "", 1).await?;
        assert_eq!(
            error,
            format!("ICMP loopback self-check against 127.0.0.1 failed: PING 127.0.0.1\n Command failed: {command}")
        );

        // A long finding quotes 240 characters of ping's words.
        let long = "x".repeat(300);
        let (error, _) = checked(dir.path(), &long, "", 1).await?;
        assert_eq!(
            error,
            format!(
                "ICMP loopback self-check against 127.0.0.1 failed: {}",
                "x".repeat(240)
            )
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_ping_that_cannot_be_run_is_named() -> TestResult {
        let dir = tempfile::tempdir()?;
        // An interpreter that is not there: the run fails as a missing file.
        let lost = dir.path().join("lost");
        write_file(&lost, "#!/no/such/interpreter\n", 0o755)?;
        let status = IcmpCapability::looking_at(vec![lost.clone()]).check().await;
        let lost = lost.display();
        assert_eq!(
            status.icmp_error,
            Some(format!("ICMP ping binary ({lost}) could not be executed: spawn {lost} ENOENT. Install iputils-ping or use the official OneUptime probe image."))
        );

        let locked = dir.path().join("locked");
        write_file(&locked, "#!/bin/sh\n", 0o644)?;
        let status = IcmpCapability::looking_at(vec![locked.clone()])
            .check()
            .await;
        let locked = locked.display();
        assert_eq!(
            status.icmp_error,
            Some(format!("ICMP ping lacks CAP_NET_RAW / raw socket privileges (spawn {locked} EACCES). Grant CAP_NET_RAW or configure net.ipv4.ping_group_range to enable native ICMP monitoring."))
        );

        // Words, not a program.
        let garbled = dir.path().join("garbled");
        write_file(&garbled, "not a program\n", 0o755)?;
        let status = IcmpCapability::looking_at(vec![garbled.clone()])
            .check()
            .await;
        let error = status.icmp_error.unwrap_or_default();
        let prefix = format!(
            "ICMP loopback self-check against 127.0.0.1 failed: spawn {} ",
            garbled.display()
        );
        assert!(error.starts_with(&prefix), "{error}");
        assert!(error.len() > prefix.len());
        Ok(())
    }

    #[tokio::test]
    async fn a_loopback_ping_that_never_ends_is_killed() -> TestResult {
        let dir = tempfile::tempdir()?;
        let ping = write_script(dir.path(), "ping", "exec sleep 30")?;
        let status = tokio::time::timeout(
            Duration::from_secs(10),
            IcmpCapability::looking_at(vec![ping.clone()]).check(),
        )
        .await?;
        assert_eq!(
            status.icmp_error,
            Some(format!(
                "ICMP loopback self-check against 127.0.0.1 failed: Command failed: {} -n -c 1 -W 1 127.0.0.1",
                ping.display()
            ))
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_probe_that_cannot_ping_checks_over_port_80_if_it_reaches_the_sites() -> TestResult {
        let dir = tempfile::tempdir()?;
        let (logs, _guard) = capture_logs();
        for website in [true, false] {
            let capability = IcmpCapability::looking_at(Vec::new());
            capability
                .decide_at_start(&online_check(website, dir.path()).await?)
                .await;
            assert_eq!(
                capability.status(),
                IcmpStatus {
                    icmp_capable: false,
                    icmp_error: Some(NO_PING_BINARY.to_string()),
                    icmp_fallback_active: website,
                }
            );
            assert_eq!(capability.is_fallback_active(), website);
        }
        assert_eq!(logs.count("WARN message=ICMP ping self-check failed (ICMP ping binary (/bin/ping) was not found."), 1);
        assert_eq!(logs.count("ERROR message=ICMP ping self-check failed: ICMP ping binary (/bin/ping) was not found."), 1);
        // Its checks over port 80 say why.
        let capability = IcmpCapability::looking_at(Vec::new());
        capability
            .decide_at_start(&online_check(true, dir.path()).await?)
            .await;
        assert_eq!(
            capability.ping_fallback(),
            PingFallback {
                port: 80,
                cause: PingFallbackCause::NoIcmpOnProbe,
                reason: NO_PING_BINARY.to_string(),
            }
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_probe_whose_pings_do_not_get_out_checks_over_port_80() -> TestResult {
        let dir = tempfile::tempdir()?;
        let ping = answering_ping(dir.path())?;
        // The reference sites are pinged with a program that is not there.
        let nowhere = tempfile::tempdir()?;
        let (logs, _guard) = capture_logs();
        let capability = IcmpCapability::looking_at(vec![ping.clone()]);
        capability
            .decide_at_start(&online_check(true, nowhere.path()).await?)
            .await;
        assert_eq!(capability.status(), blocked(OUTBOUND_BLOCKED_AT_START));
        assert_eq!(
            capability.ping_fallback(),
            PingFallback {
                port: 80,
                cause: PingFallbackCause::IcmpBlockedOutbound,
                reason: OUTBOUND_BLOCKED_AT_START.to_string(),
            }
        );
        assert_eq!(
            logs.count(
                "WARN message=Ping monitoring is currently blocked outbound on this machine"
            ),
            1
        );
        // A loopback ping that works keeps it so: it says nothing of the way out.
        assert_eq!(capability.check().await, blocked(OUTBOUND_BLOCKED_AT_START));

        // Pings that get out, or a probe that reaches nothing at all: it pings.
        for (website, pings_dir) in [(true, dir.path()), (false, nowhere.path())] {
            let capability = IcmpCapability::looking_at(vec![ping.clone()]);
            capability
                .decide_at_start(&online_check(website, pings_dir).await?)
                .await;
            assert_eq!(capability.status(), IcmpStatus::healthy());
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_probe_that_does_not_ping_checks_again() -> TestResult {
        let dir = tempfile::tempdir()?;
        let nowhere = tempfile::tempdir()?;
        let candidate = dir.path().join("ping");
        let (logs, _guard) = capture_logs();

        // One that pings is not checked again.
        answering_ping(dir.path())?;
        let healthy = IcmpCapability::looking_at(vec![candidate.clone()]);
        let online = online_check(false, nowhere.path()).await?;
        assert_eq!(
            healthy.recheck_if_degraded(&online).await,
            IcmpStatus::healthy()
        );
        assert!(!dir.path().join("ping.args").exists());

        // One that still cannot ping checks over port 80 now, though it did not reach the
        // sites when it started.
        let capability = IcmpCapability::looking_at(vec![dir.path().join("missing")]);
        capability.decide_at_start(&online).await;
        assert!(!capability.is_fallback_active());
        let status = capability.recheck_if_degraded(&online).await;
        assert_eq!(status, blocked(NO_PING_BINARY));

        // One that can now pings again.
        let capability = IcmpCapability::looking_at(vec![candidate.clone()]);
        capability.mark_degraded("gone".to_string(), true);
        assert_eq!(
            capability.recheck_if_degraded(&online).await,
            IcmpStatus::healthy()
        );
        assert_eq!(
            logs.count("INFO message=ICMP ping capability recovered on this probe"),
            1
        );

        // One whose pings did not get out asks the sites again.
        let capability = IcmpCapability::looking_at(vec![candidate.clone()]);
        capability.mark_outbound_blocked(OUTBOUND_BLOCKED_AT_START);
        assert_eq!(
            capability.recheck_if_degraded(&online).await,
            blocked(OUTBOUND_STILL_BLOCKED)
        );
        let reaching = online_check(false, dir.path()).await?;
        assert_eq!(
            capability.recheck_if_degraded(&reaching).await,
            IcmpStatus::healthy()
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_check_already_running_is_not_run_twice() -> TestResult {
        let dir = tempfile::tempdir()?;
        let ping = write_script(
            dir.path(),
            "ping",
            "echo run >> \"$0.runs\"\nsleep 0.5\necho 'PING 127.0.0.1'",
        )?;
        let capability = IcmpCapability::looking_at(vec![ping]);
        capability.mark_degraded("gone".to_string(), true);
        let online = online_check(false, dir.path()).await?;
        let (first, second) = tokio::time::timeout(Duration::from_secs(10), async {
            tokio::join!(capability.recheck_if_degraded(&online), async {
                tokio::time::sleep(Duration::from_millis(100)).await;
                capability.recheck_if_degraded(&online).await
            })
        })
        .await?;
        assert_eq!(first, IcmpStatus::healthy());
        assert_eq!(second, blocked("gone"));
        assert_eq!(
            std::fs::read_to_string(dir.path().join("ping.runs"))?,
            "run\n"
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_watched_probe_pings_once_it_can() -> TestResult {
        let dir = tempfile::tempdir()?;
        let candidate = dir.path().join("ping");
        let capability = IcmpCapability::looking_at(vec![candidate.clone()]);
        let online = online_check(true, dir.path()).await?;
        let aside = tempfile::tempdir()?;
        capability.ping_itself().await;
        let watching = capability.watch(&online, Duration::from_millis(50));
        let ping_appears = async {
            while !capability.is_fallback_active() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            // Written aside and moved in whole, so no check runs half a script.
            let script = answering_ping(aside.path())?;
            std::fs::rename(script, &candidate)?;
            while !capability.status().icmp_capable {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Ok::<(), std::io::Error>(())
        };
        tokio::time::timeout(Duration::from_secs(10), async {
            tokio::select! {
                () = watching => Ok(()),
                appeared = ping_appears => appeared,
            }
        })
        .await??;
        assert_eq!(capability.status(), IcmpStatus::healthy());
        Ok(())
    }

    #[test]
    fn a_check_over_port_80_without_a_finding_says_the_self_check_failed() {
        assert_eq!(
            IcmpCapability::default().ping_fallback().reason,
            SELF_CHECK_FAILED
        );
    }
}
