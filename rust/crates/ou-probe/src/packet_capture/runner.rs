//! Runs one packet capture with tcpdump and hands back the pcap file (Node's
//! `Utils/PacketCapture/PacketCaptureRunner.ts`).
//!
//! tcpdump is started with an argument list and no shell, so nothing a person typed is ever
//! read by a shell. The filter is ONE argument, after "--", so tcpdump can only take it as a
//! filter, never as an option; the interface name is checked before it is passed. The pcap goes
//! to tcpdump's standard output (`-w -`), packet by packet (`-U`), and is held in memory: no
//! file is written on the probe, so there is nothing to clean up and nothing another process
//! on the host could read.
//!
//! Every capture stops at the first of:
//!
//! - its duration: the probe sends tcpdump SIGINT, which flushes and exits;
//! - its packet limit: tcpdump stops by itself (`-c`);
//! - its file size: the probe counts the bytes and sends SIGINT;
//! - a Stop from the dashboard (the stop token);
//!
//! and a tcpdump that does not exit within a few seconds of SIGINT is killed. Each limit is
//! held to this probe's maximums (its operator's `PROBE_PACKET_CAPTURE_MAX_*` settings) and the
//! hard maximums, whatever the server sent. The file is cut at the last whole packet under the
//! size limit, so it always opens in Wireshark.

use super::filter;
use super::js::number_from_json;
use super::limits::{
    to_bytes, PacketCaptureLimits, HARD_MAX_PACKET_CAPTURE_LIMITS,
    PACKET_CAPTURE_MIN_DURATION_IN_SECONDS,
};
use super::pcap;
use crate::interface_addresses::is_valid_capture_interface_name;
use serde_json::Value;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncReadExt as _;
use tokio_util::sync::CancellationToken;

/// How much of each packet tcpdump keeps: all of it (tcpdump's own default).
pub const TCPDUMP_SNAP_LENGTH: usize = 262_144;

/// How long tcpdump has to exit after SIGINT before it is killed.
pub const DEFAULT_STOP_GRACE: Duration = Duration::from_secs(5);

/// How much of tcpdump's own messages is kept for a failure reason.
const MAX_TOOL_OUTPUT_LENGTH: usize = 8192;

/// How far past the size limit the bytes are kept, so the last whole packet under the limit
/// can be found: at most one record past it.
const SIZE_LIMIT_SLACK_IN_BYTES: usize = TCPDUMP_SNAP_LENGTH + 64;

/// How long `tcpdump --version` has to answer before tcpdump counts as missing.
const DETECT_TIMEOUT: Duration = Duration::from_secs(5);

/// The longest version line kept for the capability report.
const MAX_TOOL_VERSION_LENGTH: usize = 120;

/// The program a capture runs, and anything to put before its arguments (`CaptureCommand`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureCommand {
    /// The program: `tcpdump`, found on the `PATH`.
    pub path: String,
    /// Arguments put before the capture's own.
    pub prefix_args: Vec<String>,
}

impl CaptureCommand {
    /// tcpdump itself, started by name, with no shell (`TCPDUMP_COMMAND`).
    pub fn tcpdump() -> Self {
        Self {
            path: "tcpdump".to_string(),
            prefix_args: Vec::new(),
        }
    }
}

/// Why a capture that ran stopped capturing (`PacketCaptureEndReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PacketCaptureEndReason {
    /// The duration the capture was started with ran out.
    DurationReached,
    /// The capture reached its packet limit.
    PacketLimitReached,
    /// The file reached its size limit; it was cut at the last whole packet.
    FileSizeLimitReached,
    /// Someone pressed Stop in the dashboard.
    StoppedFromDashboard,
    /// tcpdump stopped by itself before any limit; what it captured until then is kept.
    CaptureToolStopped,
}

impl PacketCaptureEndReason {
    /// As the `endReason` column stores it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DurationReached => "DurationReached",
            Self::PacketLimitReached => "PacketLimitReached",
            Self::FileSizeLimitReached => "FileSizeLimitReached",
            Self::StoppedFromDashboard => "StoppedFromDashboard",
            Self::CaptureToolStopped => "CaptureToolStopped",
        }
    }
}

/// How one capture went (`PacketCaptureRunResult`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PacketCaptureRunResult {
    /// True when nothing usable was captured; `failure_message` says why.
    pub is_failure: bool,
    /// Why the capture failed.
    pub failure_message: Option<String>,
    /// The pcap file, cut at a whole packet; `None` when it holds no packets.
    pub pcap: Option<Vec<u8>>,
    /// The whole packets in it.
    pub packet_count: usize,
    /// Why it stopped.
    pub end_reason: Option<PacketCaptureEndReason>,
    /// What tcpdump said when it stopped by itself, if it did.
    pub status_message: Option<String>,
}

/// A capture that produced nothing usable, and why.
pub fn failed(message: impl Into<String>) -> PacketCaptureRunResult {
    PacketCaptureRunResult {
        is_failure: true,
        failure_message: Some(message.into()),
        ..PacketCaptureRunResult::default()
    }
}

/// What one capture runs with (`RunPacketCaptureOptions`).
#[derive(Debug, Clone)]
pub struct RunPacketCaptureOptions {
    /// The capture as the server handed it out.
    pub job: Value,
    /// This probe's maximums: the operator's settings.
    pub limits: PacketCaptureLimits,
    /// Cancelled when the dashboard asks for the capture to stop.
    pub stop: CancellationToken,
    /// The program to run.
    pub command: CaptureCommand,
    /// How long tcpdump has to exit after SIGINT.
    pub stop_grace: Duration,
}

/// The limits a capture runs to: the job's, held to the probe's and the hard ones
/// (`HeldPacketCaptureJob`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldPacketCaptureJob {
    /// The interface, as JavaScript would write the value it was handed as.
    pub interface_name: String,
    /// Whether the interface was handed out as text at all.
    pub interface_name_is_text: bool,
    /// The BPF filter, trimmed with single spaces; `None` when it was not text.
    pub bpf_filter: Option<String>,
    /// The longest the capture runs.
    pub max_duration_in_seconds: u64,
    /// The packets it stops after.
    pub max_packets: u64,
    /// The largest file it makes.
    pub max_file_size_in_bytes: u64,
}

/// `Number(value)`, floored and held between `min` and `max`; `max` when it is not a number.
fn hold_to(value: Option<&Value>, max: u64, min: u64) -> u64 {
    let parsed = number_from_json(value);
    if !parsed.is_finite() {
        return max;
    }
    let held = parsed.floor().min(max as f64).max(min as f64);
    held as u64
}

/// A capture's limits held to `limits` and the hard maximums, whatever the server sent
/// (`holdJobToLimits`).
pub fn hold_job_to_limits(job: &Value, limits: &PacketCaptureLimits) -> HeldPacketCaptureJob {
    let maximums = limits.maximums();
    let (interface_name, interface_name_is_text) = match job.get("interfaceName") {
        Some(Value::String(name)) => (name.clone(), true),
        None => ("undefined".to_string(), false),
        Some(other) => (other.to_string(), false),
    };
    let bpf_filter = match job.get("bpfFilter") {
        None | Some(Value::Null) => Some(String::new()),
        Some(Value::String(expression)) => Some(filter::normalize(expression)),
        Some(_) => None,
    };
    HeldPacketCaptureJob {
        interface_name,
        interface_name_is_text,
        bpf_filter,
        max_duration_in_seconds: hold_to(
            job.get("maxDurationInSeconds"),
            maximums.max_duration_in_seconds,
            PACKET_CAPTURE_MIN_DURATION_IN_SECONDS,
        ),
        max_packets: hold_to(
            job.get("maxPackets"),
            maximums
                .max_packets
                .min(HARD_MAX_PACKET_CAPTURE_LIMITS.max_packets),
            1,
        ),
        max_file_size_in_bytes: hold_to(
            job.get("maxFileSizeInBytes"),
            to_bytes(maximums.max_file_size_in_mb),
            1,
        ),
    }
}

/// tcpdump's arguments for one capture (`buildTcpdumpArguments`). Refuses an interface name
/// tcpdump could read as anything but a name, or a filter that is not one - the server refuses
/// both too, so only a row written by hand gets here.
pub fn build_tcpdump_arguments(job: &HeldPacketCaptureJob) -> Result<Vec<String>, String> {
    if !job.interface_name_is_text || !is_valid_capture_interface_name(&job.interface_name) {
        return Err(format!(
            "\"{}\" is not a network interface name this probe can capture on.",
            job.interface_name
        ));
    }
    let Some(bpf_filter) = job.bpf_filter.as_deref() else {
        return Err("The filter must be text.".to_string());
    };
    if let Some(error) = filter::validate(bpf_filter) {
        return Err(error);
    }

    let mut args = vec![
        "-i".to_string(),
        job.interface_name.clone(),
        // Never look names up: the file is what matters, not tcpdump's printing.
        "-n".to_string(),
        // Write each packet as it arrives, so the byte count is current.
        "-U".to_string(),
        "-s".to_string(),
        TCPDUMP_SNAP_LENGTH.to_string(),
        "-c".to_string(),
        job.max_packets.to_string(),
        "-w".to_string(),
        "-".to_string(),
    ];
    let filter = filter::normalize(bpf_filter);
    if !filter.is_empty() {
        args.push("--".to_string());
        args.push(filter);
    }
    Ok(args)
}

/// Whether a line is one of the informative lines tcpdump prints on every run: "listening
/// on", "N packets captured", "N packets received by filter", "N packets dropped by kernel",
/// "verbose output suppressed".
fn is_routine_tool_line(line: &str) -> bool {
    let lower = line.to_lowercase();
    if lower.starts_with("listening on") || lower.starts_with("verbose output suppressed") {
        return true;
    }
    let rest = lower.trim_start_matches(|c: char| c.is_ascii_digit());
    if rest.len() == lower.len() {
        return false;
    }
    let Some(rest) = rest.strip_prefix(" packet") else {
        return false;
    };
    let rest = rest.strip_prefix('s').unwrap_or(rest);
    let Some(rest) = rest.strip_prefix(' ') else {
        return false;
    };
    ["captured", "received by filter", "dropped by kernel"]
        .iter()
        .any(|routine| rest.starts_with(routine))
}

/// What tcpdump said that was not routine, on one line, cut short: the words a failure shows
/// (`summarizeToolOutput`). Empty when it said nothing else.
pub fn summarize_tool_output(stderr: &str) -> String {
    const TOOL_PREFIX: &str = "tcpdump:";
    let said = stderr
        .lines()
        .map(|line| {
            let trimmed = ou_config::js::trim(line);
            // "tcpdump said: tcpdump: ..." says tcpdump twice.
            if trimmed.to_lowercase().starts_with(TOOL_PREFIX) {
                ou_config::js::trim(trimmed.get(TOOL_PREFIX.len()..).unwrap_or_default())
            } else {
                trimmed
            }
        })
        .filter(|line| !line.is_empty() && !is_routine_tool_line(line))
        .collect::<Vec<_>>()
        .join(" ");
    ou_config::js::substring(&said, 300)
}

/// Linux `CAP_NET_RAW` capability bit (`<linux/capability.h>`).
const CAP_NET_RAW_BIT: u32 = 13;

/// Effective UID and capability bitmasks parsed from Linux `/proc/self/status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ProcessPrivilegeInfo {
    /// Effective user ID (`Uid:` second field). `0` is root.
    pub effective_uid: u32,
    /// Effective capability mask (`CapEff:`), if present.
    pub cap_eff: Option<u64>,
    /// Bounding capability mask (`CapBnd:`), if present.
    pub cap_bnd: Option<u64>,
    /// `NoNewPrivs:`: a program this process starts gains no capability.
    pub no_new_privs: bool,
}

impl ProcessPrivilegeInfo {
    /// True when the container has `CAP_NET_RAW`, and it does not reach this process, which runs
    /// as a user other than root.
    pub(crate) fn is_net_raw_out_of_reach(self) -> bool {
        self.effective_uid != 0 && !self.has_effective_net_raw() && self.has_bounding_net_raw()
    }

    /// True when `CAP_NET_RAW` is set in `CapEff`.
    pub(crate) fn has_effective_net_raw(self) -> bool {
        self.cap_eff
            .is_some_and(|mask| (mask & (1_u64 << CAP_NET_RAW_BIT)) != 0)
    }

    /// True when `CAP_NET_RAW` is set in `CapBnd`.
    pub(crate) fn has_bounding_net_raw(self) -> bool {
        self.cap_bnd
            .is_some_and(|mask| (mask & (1_u64 << CAP_NET_RAW_BIT)) != 0)
    }
}

/// Parses `Uid:`, `CapEff:`, `CapBnd:` and `NoNewPrivs:` from Linux `/proc/self/status` text
/// without `unsafe`.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn parse_proc_status_privileges(status: &str) -> Option<ProcessPrivilegeInfo> {
    let mut effective_uid: Option<u32> = None;
    let mut cap_eff: Option<u64> = None;
    let mut cap_bnd: Option<u64> = None;
    let mut no_new_privs = false;

    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("Uid:") {
            // Format: real effective saved fs
            effective_uid = rest
                .split_whitespace()
                .nth(1)
                .and_then(|field| field.parse::<u32>().ok());
        } else if let Some(rest) = line.strip_prefix("CapEff:") {
            cap_eff = rest
                .split_whitespace()
                .next()
                .and_then(|hex| u64::from_str_radix(hex, 16).ok());
        } else if let Some(rest) = line.strip_prefix("CapBnd:") {
            cap_bnd = rest
                .split_whitespace()
                .next()
                .and_then(|hex| u64::from_str_radix(hex, 16).ok());
        } else if let Some(rest) = line.strip_prefix("NoNewPrivs:") {
            no_new_privs = rest.trim() == "1";
        }
    }

    Some(ProcessPrivilegeInfo {
        effective_uid: effective_uid?,
        cap_eff,
        cap_bnd,
        no_new_privs,
    })
}

/// Reads the current process's effective UID and capabilities on Linux (`/proc/self/status`).
pub(crate) fn current_process_privileges() -> Option<ProcessPrivilegeInfo> {
    #[cfg(target_os = "linux")]
    {
        let status = std::fs::read_to_string("/proc/self/status").ok()?;
        parse_proc_status_privileges(&status)
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

/// Why a capture produced nothing, in words someone can act on (`describeCaptureToolFailure`).
pub fn describe_capture_tool_failure(
    stderr: &str,
    exit_code: Option<i32>,
    interface_name: &str,
) -> String {
    describe_capture_tool_failure_for_privileges(
        stderr,
        exit_code,
        interface_name,
        current_process_privileges(),
    )
}

/// Pure formatting helper for [`describe_capture_tool_failure`], parameterized by process
/// privileges so tests do not depend on the test runner's UID.
pub(crate) fn describe_capture_tool_failure_for_privileges(
    stderr: &str,
    exit_code: Option<i32>,
    interface_name: &str,
    privileges: Option<ProcessPrivilegeInfo>,
) -> String {
    let said = summarize_tool_output(stderr);
    let quoted = if said.is_empty() {
        String::new()
    } else {
        format!(" tcpdump said: {said}")
    };
    let lower = said.to_lowercase();
    let says = |phrases: &[&str]| phrases.iter().any(|phrase| lower.contains(phrase));

    if says(&[
        "permission",
        "not permitted",
        "you don't have",
        "operation not permitted",
    ]) {
        if privileges.is_some_and(ProcessPrivilegeInfo::is_net_raw_out_of_reach) {
            return format!(
                "The probe is not allowed to capture packets on {interface_name}. Run it with the NET_RAW capability and as root (--user root with Docker, user: root with Docker Compose, or securityContext.runAsUser: 0 with Kubernetes), as the packet capture docs show.{quoted}"
            );
        }
        return format!(
            "The probe is not allowed to capture packets on {interface_name}. Run it with the NET_RAW capability, as the packet capture docs show.{quoted}"
        );
    }
    if says(&[
        "syntax error",
        "can't parse filter",
        "parse error",
        "unknown host",
        "illegal",
        "expression rejects",
        "unknown port",
        "unknown protocol",
        "unknown network",
    ]) {
        return format!("tcpdump could not use the filter.{quoted}");
    }
    if says(&[
        "no such device",
        "doesn't exist",
        "does not exist",
        "not found",
        "no such interface",
    ]) {
        return format!("The interface \"{interface_name}\" does not exist on the probe.{quoted}");
    }
    if says(&["not up", "network is down"]) {
        return format!("The interface \"{interface_name}\" is down.{quoted}");
    }
    if !said.is_empty() {
        return format!("tcpdump stopped with an error.{quoted}");
    }
    let code = exit_code.map_or_else(|| "none".to_string(), |code| code.to_string());
    format!("tcpdump stopped (exit code {code}) before it captured anything.")
}

/// Why tcpdump could not be started at all (`describeSpawnError`).
pub fn describe_spawn_error(error: &std::io::Error) -> String {
    match error.kind() {
        std::io::ErrorKind::NotFound => "tcpdump is not installed on this probe. Run the official probe image, or install tcpdump where the probe runs.".to_string(),
        std::io::ErrorKind::PermissionDenied => "The probe is not allowed to run tcpdump.".to_string(),
        _ => format!("The probe could not start tcpdump: {error}"),
    }
}

/// Sends `signal` to the capture's process. Only while it has not been waited for, so its
/// process id cannot have been handed to another process.
fn signal(pid: Option<rustix::process::Pid>, signal: rustix::process::Signal) {
    if let Some(pid) = pid {
        let _ = rustix::process::kill_process(pid, signal);
    }
}

/// Where one running capture is: why it is stopping, if it is, and whether tcpdump has exited.
struct CaptureState {
    pid: Option<rustix::process::Pid>,
    stop_grace: Duration,
    end_reason: Option<PacketCaptureEndReason>,
    /// tcpdump's exit code once it has exited (`None` inside: killed by a signal).
    exit: Option<Option<i32>>,
    /// Whether tcpdump is killed when the deadline passes.
    kill_armed: bool,
}

impl CaptureState {
    /// Stops the capture for `reason` (`stop`): SIGINT, which tcpdump answers by writing what it
    /// holds and exiting, and SIGKILL when `deadline` passes if it has not. Once it is stopping,
    /// or has exited, nothing changes.
    fn stop(
        &mut self,
        reason: PacketCaptureEndReason,
        deadline: std::pin::Pin<&mut tokio::time::Sleep>,
    ) {
        if self.end_reason.is_some() || self.exit.is_some() {
            return;
        }
        self.end_reason = Some(reason);
        signal(self.pid, rustix::process::Signal::INT);
        deadline.reset(tokio::time::Instant::now() + self.stop_grace);
        self.kill_armed = true;
    }
}

/// Appends what tcpdump printed to `text`, keeping at most [`MAX_TOOL_OUTPUT_LENGTH`] of it.
fn keep_tool_output(text: &mut String, chunk: &[u8]) {
    let length = ou_config::js::utf16_len(text);
    if length < MAX_TOOL_OUTPUT_LENGTH {
        text.push_str(&ou_config::js::substring(
            &String::from_utf8_lossy(chunk),
            MAX_TOOL_OUTPUT_LENGTH - length,
        ));
    }
}

/// Runs one capture (`runPacketCapture`).
pub async fn run_packet_capture(options: RunPacketCaptureOptions) -> PacketCaptureRunResult {
    let job = hold_job_to_limits(&options.job, &options.limits);
    let args = match build_tcpdump_arguments(&job) {
        Ok(args) => args,
        Err(message) => return failed(message),
    };

    let mut command = tokio::process::Command::new(&options.command.path);
    command
        .args(&options.command.prefix_args)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // None outlives the probe: a capture whose task goes away takes its tcpdump with it.
        .kill_on_drop(true);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => return failed(describe_spawn_error(&error)),
    };
    let pid = child
        .id()
        .and_then(|id| i32::try_from(id).ok())
        .and_then(rustix::process::Pid::from_raw);
    let (Some(mut stdout), Some(mut stderr)) = (child.stdout.take(), child.stderr.take()) else {
        let _ = child.start_kill();
        return failed("The probe could not read what tcpdump captured.");
    };

    let max_bytes = usize::try_from(job.max_file_size_in_bytes).unwrap_or(usize::MAX);
    let keep_limit = max_bytes.saturating_add(SIZE_LIMIT_SLACK_IN_BYTES);
    let mut kept: Vec<u8> = Vec::new();
    let mut received: usize = 0;
    let mut tool_output = String::new();
    let mut state = CaptureState {
        pid,
        stop_grace: options.stop_grace,
        end_reason: None,
        exit: None,
        kill_armed: false,
    };
    let mut stdout_open = true;
    let mut stderr_open = true;
    let mut duration_over = false;

    let duration = tokio::time::sleep(Duration::from_secs(job.max_duration_in_seconds));
    tokio::pin!(duration);
    // Armed when the capture is told to stop, and again when tcpdump has exited, for what it
    // left in its pipes.
    let deadline = tokio::time::sleep(Duration::from_secs(24 * 60 * 60));
    tokio::pin!(deadline);

    let mut out_buffer = vec![0u8; 64 * 1024];
    let mut err_buffer = vec![0u8; 4096];

    // Done when tcpdump has exited and both its pipes are closed (Node's "close").
    while stdout_open || stderr_open || state.exit.is_none() {
        tokio::select! {
            read = stdout.read(&mut out_buffer), if stdout_open => match read {
                Ok(0) | Err(_) => stdout_open = false,
                Ok(count) => {
                    received = received.saturating_add(count);
                    if kept.len() < keep_limit {
                        let take = count.min(keep_limit - kept.len());
                        kept.extend_from_slice(out_buffer.get(..take).unwrap_or_default());
                    }
                    if received >= max_bytes {
                        state.stop(PacketCaptureEndReason::FileSizeLimitReached, deadline.as_mut());
                    }
                }
            },
            read = stderr.read(&mut err_buffer), if stderr_open => match read {
                Ok(0) | Err(_) => stderr_open = false,
                Ok(count) => keep_tool_output(&mut tool_output, err_buffer.get(..count).unwrap_or_default()),
            },
            status = child.wait(), if state.exit.is_none() => {
                state.exit = Some(status.ok().and_then(|status| status.code()));
                state.kill_armed = false;
                // Whatever is still in its pipes comes now; a pipe something else holds open
                // is not waited for past the grace period.
                deadline.as_mut().reset(tokio::time::Instant::now() + options.stop_grace);
            },
            () = &mut duration, if !duration_over => {
                duration_over = true;
                state.stop(PacketCaptureEndReason::DurationReached, deadline.as_mut());
            },
            () = options.stop.cancelled(), if state.end_reason.is_none() && state.exit.is_none() => {
                state.stop(PacketCaptureEndReason::StoppedFromDashboard, deadline.as_mut());
            },
            () = &mut deadline, if state.kill_armed || state.exit.is_some() => {
                if state.exit.is_some() {
                    stdout_open = false;
                    stderr_open = false;
                } else {
                    state.kill_armed = false;
                    let _ = child.start_kill();
                }
            },
        }
    }

    let exit_code = state.exit.flatten();
    let truncation = pcap::truncate(&kept, max_bytes);
    let tool_message = summarize_tool_output(&tool_output);

    let end_reason = match state.end_reason {
        None => {
            // tcpdump stopped by itself: its packet limit, or an error. One that wrote no pcap
            // at all never started - the interface, the permissions, the filter.
            if exit_code == Some(0) && truncation.packet_count as u64 >= job.max_packets {
                PacketCaptureEndReason::PacketLimitReached
            } else if truncation.packet_count == 0 {
                return failed(describe_capture_tool_failure(
                    &tool_output,
                    exit_code,
                    &job.interface_name,
                ));
            } else {
                PacketCaptureEndReason::CaptureToolStopped
            }
        }
        Some(reason) => {
            if !pcap::is_pcap(&kept) && !tool_message.is_empty() {
                // Stopped by the probe before tcpdump got going, and it complained.
                return failed(describe_capture_tool_failure(
                    &tool_output,
                    exit_code,
                    &job.interface_name,
                ));
            }
            reason
        }
    };

    let status_message = (end_reason == PacketCaptureEndReason::CaptureToolStopped
        && !tool_message.is_empty())
    .then(|| format!("tcpdump stopped by itself: {tool_message}"));

    PacketCaptureRunResult {
        is_failure: false,
        failure_message: None,
        packet_count: truncation.packet_count,
        pcap: (truncation.packet_count > 0).then_some(truncation.buffer),
        end_reason: Some(end_reason),
        status_message,
    }
}

/// Whether tcpdump is installed, and its version line (`CaptureToolInfo`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CaptureToolInfo {
    /// Whether it answered.
    pub is_available: bool,
    /// Its version line ("tcpdump version 4.99.3").
    pub version: Option<String>,
}

/// Whether tcpdump is installed, and its version line, from `tcpdump --version`
/// (`detectCaptureTool`). Asked once a report; a tool that does not answer in five seconds
/// counts as missing.
pub async fn detect_capture_tool(command: &CaptureCommand) -> CaptureToolInfo {
    let mut process = tokio::process::Command::new(&command.path);
    process
        .args(&command.prefix_args)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let Ok(Ok(output)) = tokio::time::timeout(DETECT_TIMEOUT, process.output()).await else {
        return CaptureToolInfo::default();
    };
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let version = text
        .lines()
        .map(ou_config::js::trim)
        .find(|line| line.to_lowercase().contains("tcpdump version"))
        .map(|line| ou_config::js::substring(line, MAX_TOOL_VERSION_LENGTH));
    match version {
        Some(version) => CaptureToolInfo {
            is_available: true,
            version: Some(version),
        },
        None => CaptureToolInfo {
            is_available: output.status.success(),
            version: None,
        },
    }
}
