//! The probe's half of packet capture (Node's `Jobs/PacketCapture/FetchPacketCaptures.ts` and
//! `Jobs/PacketCapture/ReportCapability.ts`).
//!
//! Every ten seconds while captures are turned on (`PROBE_PACKET_CAPTURE_ENABLED`):
//!
//! 1. ask for work, naming the captures this probe is running - which also tells OneUptime they
//!    are alive - and how many more it can take;
//! 2. stop the running ones the answer names (someone pressed Stop, or the capture was
//!    deleted);
//! 3. start the new ones, at most [`PACKET_CAPTURE_PROBE_CONCURRENCY`] at once, each in a task of
//!    its own, so the next tick still asks;
//! 4. as each one ends, upload its file - or say why it failed.
//!
//! A capture that was handed out is ALWAYS answered: whatever goes wrong running it becomes a
//! Failed report with the reason, because the only alternative is a capture that says Running
//! until the server gives up on it.
//!
//! And when the probe starts and every five minutes, whether or not captures are on, it tells
//! OneUptime what it can capture on ([`PacketCaptures::report_capability_once`]).

use super::limits::PacketCaptureLimits;
use super::runner::{
    detect_capture_tool, failed, run_packet_capture, CaptureCommand, CaptureToolInfo,
    PacketCaptureRunResult, RunPacketCaptureOptions, DEFAULT_STOP_GRACE,
};
use super::settings::PacketCaptureSettings;
use crate::client::{ProbeApiClient, ProbeClientError};
use crate::interface_addresses::{list_capture_interfaces, CaptureInterfaceInfo};
use crate::pending_work::{ProbePendingWorkFeature, ProbePendingWorkGate};
use crate::server_busy::{ServerBusyTracker, WORK_PACKET_CAPTURES};
use base64::Engine as _;
use futures::future::BoxFuture;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use tracing::instrument::WithSubscriber as _;

/// How many captures a probe runs at once, and so the most one list request hands out
/// (`PACKET_CAPTURE_PROBE_CONCURRENCY`).
pub const PACKET_CAPTURE_PROBE_CONCURRENCY: usize = 2;

/// How long one upload may take: 25 MB over a slow site link, and then some
/// (`UPLOAD_TIMEOUT_IN_MS`).
pub const UPLOAD_TIMEOUT: Duration = Duration::from_secs(8 * 60);

/// What runs one capture: [`run_packet_capture`], unless a test says otherwise.
pub type CaptureRunner = Arc<
    dyn Fn(RunPacketCaptureOptions) -> BoxFuture<'static, PacketCaptureRunResult> + Send + Sync,
>;

/// What one list request handed out (`PacketCaptureListResponse`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PacketCaptureList {
    /// The captures to start, as the server handed them out.
    pub packet_captures: Vec<Value>,
    /// Of the captures the probe said it is running, the ones to stop now.
    pub stop_packet_capture_ids: Vec<String>,
}

/// The packet captures one probe runs, and its reports of what it can capture on.
#[derive(Clone)]
pub struct PacketCaptures {
    client: ProbeApiClient,
    settings: PacketCaptureSettings,
    pending_work: ProbePendingWorkGate,
    server_busy: ServerBusyTracker,
    upload_timeout: Duration,
    command: CaptureCommand,
    stop_grace: Duration,
    runner: CaptureRunner,
    /// The captures running now, until each one's report is posted.
    running: Arc<Mutex<BTreeMap<String, CancellationToken>>>,
    /// One list request at a time: a stuck request must not pile up more.
    fetch_in_progress: Arc<AtomicBool>,
    /// What the server last said the operator should hear, so it is logged once.
    last_server_message: Arc<Mutex<Option<String>>>,
}

impl std::fmt::Debug for PacketCaptures {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The running captures are left out: reading them takes a lock that may be held.
        f.debug_struct("PacketCaptures")
            .field("settings", &self.settings)
            .field("command", &self.command)
            .finish_non_exhaustive()
    }
}

/// Resets the fetch-in-progress flag when the fetch ends, however it ends.
struct FetchInProgress(Arc<AtomicBool>);

impl Drop for FetchInProgress {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// `HTTP 404 - Not Found`, as a refusal is logged (`describeRejection`).
fn describe_rejection(status: http::StatusCode, stated: &str) -> String {
    if stated.is_empty() {
        format!("HTTP {}", status.as_u16())
    } else {
        format!("HTTP {} - {stated}", status.as_u16())
    }
}

/// An interface as the capability report names it (`PacketCaptureInterface`).
fn interface_json(interface: &CaptureInterfaceInfo) -> Value {
    let mut item = json!({
        "name": interface.name,
        "addresses": interface.addresses,
    });
    if let Some(is_up) = interface.is_up {
        item["isUp"] = Value::Bool(is_up);
    }
    if let Some(is_loopback) = interface.is_loopback {
        item["isLoopback"] = Value::Bool(is_loopback);
    }
    item
}

/// What a probe says about packet capture (`PacketCaptureCapability`): with captures off,
/// exactly that and nothing about its interfaces - its operator did not ask for them to be
/// shown.
pub fn capability_json(
    settings: &PacketCaptureSettings,
    tool: &CaptureToolInfo,
    interfaces: &[CaptureInterfaceInfo],
) -> Value {
    let limits: &PacketCaptureLimits = &settings.limits;
    if !settings.is_enabled {
        return json!({
            "isEnabled": false,
            "isToolAvailable": false,
            "interfaces": [],
            "limits": limits,
        });
    }
    let mut capability = json!({
        "isEnabled": true,
        "isToolAvailable": tool.is_available,
        "interfaces": interfaces.iter().map(interface_json).collect::<Vec<_>>(),
        "limits": limits,
    });
    if let Some(version) = &tool.version {
        capability["toolVersion"] = Value::String(version.clone());
    }
    capability
}

/// The report a capture's run becomes (`toReport`).
pub fn to_report(packet_capture_id: &str, result: &PacketCaptureRunResult) -> Value {
    if result.is_failure {
        return json!({
            "packetCaptureId": packet_capture_id,
            "status": "Failed",
            "statusMessage": result
                .failure_message
                .as_deref()
                .filter(|message| !message.is_empty())
                .unwrap_or("The probe could not run this capture."),
        });
    }
    let mut report = json!({
        "packetCaptureId": packet_capture_id,
        "status": "Completed",
    });
    if let Some(end_reason) = result.end_reason {
        report["endReason"] = Value::String(end_reason.as_str().to_string());
    }
    if let Some(message) = result.status_message.as_deref().filter(|m| !m.is_empty()) {
        report["statusMessage"] = Value::String(message.to_string());
    }
    if let Some(pcap) = result.pcap.as_deref().filter(|pcap| !pcap.is_empty()) {
        report["pcapBase64"] =
            Value::String(base64::engine::general_purpose::STANDARD.encode(pcap));
    }
    report
}

/// The list request's answer, read as Node read it: the captures to start, and the ids to
/// stop that are text.
fn read_list(body: &Value) -> PacketCaptureList {
    PacketCaptureList {
        packet_captures: body
            .get("packetCaptures")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
        stop_packet_capture_ids: body
            .get("stopPacketCaptureIds")
            .and_then(Value::as_array)
            .map(|ids| {
                ids.iter()
                    .filter_map(Value::as_str)
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default(),
    }
}

/// The text of a field of a capture, for the log.
fn text_of<'a>(job: &'a Value, field: &str) -> &'a str {
    job.get(field).and_then(Value::as_str).unwrap_or_default()
}

/// Why a capture's task ended without a result: what it panicked with, if it did.
fn describe_join_error(error: tokio::task::JoinError) -> String {
    if !error.is_panic() {
        return error.to_string();
    }
    let payload = error.into_panic();
    payload
        .downcast_ref::<&str>()
        .map(ToString::to_string)
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "it stopped unexpectedly".to_string())
}

impl PacketCaptures {
    /// The packet captures of a probe with `settings`, talking to OneUptime through `client`.
    /// Uploads may take `api_request_timeout`, or [`UPLOAD_TIMEOUT`] when that is longer.
    pub fn new(
        settings: PacketCaptureSettings,
        client: ProbeApiClient,
        pending_work: ProbePendingWorkGate,
        server_busy: ServerBusyTracker,
        api_request_timeout: Duration,
    ) -> Self {
        Self {
            client,
            settings,
            pending_work,
            server_busy,
            upload_timeout: api_request_timeout.max(UPLOAD_TIMEOUT),
            command: CaptureCommand::tcpdump(),
            stop_grace: DEFAULT_STOP_GRACE,
            runner: Arc::new(|options| Box::pin(run_packet_capture(options))),
            running: Arc::default(),
            fetch_in_progress: Arc::default(),
            last_server_message: Arc::default(),
        }
    }

    /// Runs captures with `command` instead of tcpdump, for tests.
    #[cfg(test)]
    pub(crate) fn with_command(mut self, command: CaptureCommand, stop_grace: Duration) -> Self {
        self.command = command;
        self.stop_grace = stop_grace;
        self
    }

    /// Runs captures with `runner`, for tests.
    #[cfg(test)]
    pub(crate) fn with_runner(mut self, runner: CaptureRunner) -> Self {
        self.runner = runner;
        self
    }

    /// The settings captures run with.
    pub fn settings(&self) -> &PacketCaptureSettings {
        &self.settings
    }

    /// The ids of the captures this probe is running (`getRunningPacketCaptureIds`).
    pub fn running_ids(&self) -> Vec<String> {
        self.running.lock().keys().cloned().collect()
    }

    /// What this probe can capture on (`buildPacketCaptureCapability`). With captures off,
    /// neither tcpdump nor the interfaces are looked at.
    pub async fn capability(&self) -> Value {
        if !self.settings.is_enabled {
            return capability_json(&self.settings, &CaptureToolInfo::default(), &[]);
        }
        let tool = detect_capture_tool(&self.command).await;
        let interfaces = list_capture_interfaces().await;
        capability_json(&self.settings, &tool, &interfaces)
    }

    /// Tells OneUptime what this probe can capture on (`reportPacketCaptureCapability`), and
    /// logs, once, what the server says the operator should hear.
    pub async fn report_capability_once(&self) -> Result<Value, ProbeClientError> {
        let capability = self.capability().await;
        match self
            .client
            .report_packet_capture_capability(capability)
            .await
        {
            Ok(answer) => {
                if let Some(message) = answer.get("message").and_then(Value::as_str) {
                    let mut last = self.last_server_message.lock();
                    if self.settings.is_enabled && last.as_deref() != Some(message) {
                        *last = Some(message.to_string());
                        tracing::warn!("Packet capture: {message}");
                    }
                }
                Ok(answer)
            }
            Err(error) => {
                if let ProbeClientError::HttpStatus { status, stated, .. } = &error {
                    tracing::warn!(
                        "Packet capture report was not accepted: {}. A server older than packet capture answers 404 here; upgrade it to start captures from the dashboard.",
                        describe_rejection(*status, stated)
                    );
                } else {
                    tracing::error!(
                        error = %error,
                        "Failed to report this probe's packet capture capability"
                    );
                }
                Err(error)
            }
        }
    }

    /// Asks for new captures and which running ones to stop (`fetchPacketCaptures`). A failed
    /// request is an empty answer, logged: nothing was claimed, and the next tick asks again.
    ///
    /// Too busy to hand out captures is an empty answer too. Unlike every other work fetch it
    /// does not wait out a Retry-After: this request is also what keeps the running captures
    /// alive on the server.
    pub async fn fetch(&self, limit: usize, running_ids: &[String]) -> PacketCaptureList {
        match self.client.fetch_packet_captures(limit, running_ids).await {
            Ok(body) => read_list(&body),
            Err(error) if ServerBusyTracker::is_busy_error(&error) => {
                self.server_busy.note(WORK_PACKET_CAPTURES, &error);
                PacketCaptureList::default()
            }
            Err(ProbeClientError::HttpStatus { status, stated, .. }) => {
                tracing::warn!(
                    "Packet capture list request failed: {}. A server older than packet capture answers 404 here.",
                    describe_rejection(status, &stated)
                );
                PacketCaptureList::default()
            }
            Err(error) => {
                tracing::error!(error = %error, "Error fetching packet captures");
                PacketCaptureList::default()
            }
        }
    }

    /// Posts how a capture ended (`reportPacketCapture`). A rejected report is logged, not
    /// retried: the server refuses a capture that was deleted or timed out meanwhile, and
    /// nothing the probe sends again would change that.
    pub async fn report(&self, report: Value) {
        let id = text_of(&report, "packetCaptureId").to_string();
        match self
            .client
            .ingest_packet_capture_result(report, self.upload_timeout)
            .await
        {
            Ok(()) => {}
            Err(ProbeClientError::HttpStatus { status, stated, .. }) => {
                tracing::error!(
                    "Packet capture {id} report was rejected: {}",
                    describe_rejection(status, &stated)
                );
            }
            Err(error) => {
                tracing::error!("Failed to report packet capture {id}: {error}");
            }
        }
    }

    /// Runs one capture and reports how it ended; whatever happens, the capture is answered.
    async fn run_and_report(self, id: String, job: Value, stop: CancellationToken) {
        let options = RunPacketCaptureOptions {
            job: job.clone(),
            limits: self.settings.limits,
            stop,
            command: self.command.clone(),
            stop_grace: self.stop_grace,
        };
        let run = (self.runner)(options);
        let result = match tokio::spawn(run.with_current_subscriber()).await {
            Ok(result) => result,
            Err(error) => failed(format!(
                "The probe could not run this capture: {}",
                describe_join_error(error)
            )),
        };

        if result.is_failure {
            tracing::info!(
                "Packet capture {id} failed: {}",
                result.failure_message.as_deref().unwrap_or_default()
            );
        } else {
            tracing::info!(
                "Packet capture {id} on {} ended ({}): {} packet(s).",
                text_of(&job, "interfaceName"),
                result
                    .end_reason
                    .map_or("undefined", |reason| reason.as_str()),
                result.packet_count
            );
        }

        self.report(to_report(&id, &result)).await;
        self.running.lock().remove(&id);
    }

    /// Starts one capture the server handed out (`startCapture`), unless it has no id or is
    /// already running.
    fn start_capture(&self, job: Value) {
        let Some(id) = job
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .map(ToString::to_string)
        else {
            tracing::warn!("Skipping a packet capture the server handed out with no id.");
            return;
        };
        let stop = CancellationToken::new();
        {
            let mut running = self.running.lock();
            if running.contains_key(&id) {
                return;
            }
            running.insert(id.clone(), stop.clone());
        }

        let filter = text_of(&job, "bpfFilter");
        tracing::info!(
            "Packet capture {id} started on {}{}.",
            text_of(&job, "interfaceName"),
            if filter.is_empty() {
                String::new()
            } else {
                format!(" ({filter})")
            }
        );

        let this = self.clone();
        tokio::spawn(this.run_and_report(id, job, stop).with_current_subscriber());
    }

    /// One tick, exactly as the schedule runs it (`fetchAndRunPacketCaptures`): asks for work,
    /// stops what the answer names, and starts the rest. Returns how many captures were handed
    /// out.
    pub async fn fetch_and_run(&self) -> usize {
        if self.fetch_in_progress.swap(true, Ordering::SeqCst) {
            tracing::debug!(
                "Previous packet capture fetch is still in flight. Skipping this tick."
            );
            return 0;
        }
        let response = {
            let _in_progress = FetchInProgress(Arc::clone(&self.fetch_in_progress));
            let running_ids = self.running_ids();
            let limit = PACKET_CAPTURE_PROBE_CONCURRENCY.saturating_sub(running_ids.len());
            self.fetch(limit, &running_ids).await
        };

        for id in &response.stop_packet_capture_ids {
            let running = self.running.lock();
            if let Some(stop) = running.get(id).filter(|stop| !stop.is_cancelled()) {
                tracing::info!(
                    "Stopping packet capture {id}: it was stopped, deleted or failed on the server."
                );
                stop.cancel();
            }
        }

        let handed_out = response.packet_captures.len();
        for job in response.packet_captures {
            if self.running.lock().len() >= PACKET_CAPTURE_PROBE_CONCURRENCY {
                // The server hands out no more than the slots this probe said it had, so this
                // is a capture it cannot have meant; say so rather than drop it.
                self.report(json!({
                    "packetCaptureId": job.get("id").cloned().unwrap_or(Value::Null),
                    "status": "Failed",
                    "statusMessage": format!(
                        "The probe is already running {PACKET_CAPTURE_PROBE_CONCURRENCY} captures."
                    ),
                }))
                .await;
                continue;
            }
            self.start_capture(job);
        }
        handed_out
    }

    /// The schedule's tick (`Probe:PacketCaptures`): nothing while captures are off, and only
    /// when the pending-work hints say there may be work - or this probe is running captures,
    /// whose ids keep them alive on the server.
    pub async fn poll_once(&self, now_ms: u64) -> usize {
        if !self.settings.is_enabled {
            return 0;
        }
        let has_local_work = !self.running.lock().is_empty();
        if !self.pending_work.should_poll(
            ProbePendingWorkFeature::PacketCaptures,
            has_local_work,
            None,
            now_ms,
        ) {
            return 0;
        }
        self.pending_work
            .mark_polled(ProbePendingWorkFeature::PacketCaptures, now_ms);
        self.fetch_and_run().await
    }
}
