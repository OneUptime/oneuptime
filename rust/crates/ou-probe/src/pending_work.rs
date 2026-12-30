//! Probe-side pending-work gate driven by optional hints returned in `POST /alive`
//! and `POST /probe/pending-work` (`#11745`, `#12300`, `#12311`, `#14297`).
//!
//! Backward compatible with older servers: when `pendingWork` is omitted or stale,
//! [`ProbePendingWorkGate::should_poll`] fails open and returns `true`.

use parking_lot::Mutex;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// Default periodic safety fallback interval (5 minutes).
pub const DEFAULT_PENDING_WORK_FALLBACK_INTERVAL_MS: u64 = 5 * 60 * 1000;
/// Interactive feature safety fallback interval (60 seconds).
pub const INTERACTIVE_PENDING_WORK_FALLBACK_INTERVAL_MS: u64 = 60 * 1000;
/// Hints older than 3 minutes fail open so probes never stall if hints stop arriving.
pub const PENDING_WORK_HINT_STALE_AFTER_MS: u64 = 3 * 60 * 1000;
/// Jitter/timer tolerance so a fallback tick at 4:59.998 still counts as due.
pub const PENDING_WORK_FALLBACK_TOLERANCE_MS: u64 = 2 * 1000;
/// Maximum due-in horizon accepted from the server (24 hours).
pub const MAX_PROBE_PENDING_WORK_DUE_IN_MS: u64 = 24 * 60 * 60 * 1000;
/// Minimum allowed `/probe/pending-work` refresh cadence (5 seconds).
pub const MIN_PROBE_PENDING_WORK_REFRESH_MS: u64 = 5 * 1000;
/// Maximum allowed `/probe/pending-work` refresh cadence (10 minutes).
pub const MAX_PROBE_PENDING_WORK_REFRESH_MS: u64 = 10 * 60 * 1000;
/// How long after its due time a feature woken when due is run (Node's `DUE_WAKE_MARGIN_MS`):
/// a timer may fire a moment before the clock its due time was set on reaches it, and the tick
/// must find the due time come ([`ProbePendingWorkGate::should_poll`]).
pub const DUE_WAKE_MARGIN_MS: u64 = 1000;

/// Feature keys matching `ProbePendingWorkFeature` in `Common/Types/Probe/ProbePendingWork.ts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ProbePendingWorkFeature {
    /// Interactive monitor tests (`/monitor-test/list`).
    MonitorTests,
    /// VMware vCenter collections & tests (`/probe/vmware/work`).
    VMware,
    /// XCP-ng collections & tests (`/probe/xcp-ng/work`).
    XcpNg,
    /// Storage array collections & tests (`/probe/storage-array/work`).
    StorageArray,
    /// Agentless host collections & tests (`/probe/host/work`).
    HostCollection,
    /// OpenStack cloud collections & tests (`/probe/openstack/work`).
    OpenStackWork,
    /// OpenStack API & lifecycle checks (`/probe/openstack/checks/work`).
    OpenStackChecks,
    /// On-demand network device diagnostics (`/probe/network-device-diagnostic/list`).
    NetworkDeviceDiagnostics,
    /// On-demand packet captures (`/probe/packet-capture/list`).
    PacketCaptures,
    /// Network discovery scans (`/probe/discovery-scan/list`).
    DiscoveryScans,
    /// Scheduled network device polls (`/probe/network-device/list`).
    NetworkDevices,
    /// Data Security database/search scans (`/probe/data-security/work`).
    DataSecurity,
    /// Data Observability table-health collections (`/probe/data-observability/work`).
    DataObservability,
    /// Classic monitor checks (`/monitor/list`).
    Monitors,
}

impl ProbePendingWorkFeature {
    /// Wire key name used in `pendingWork` and `pendingWorkDueInMs`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MonitorTests => "monitorTests",
            Self::VMware => "vmware",
            Self::XcpNg => "xcpNg",
            Self::StorageArray => "storageArray",
            Self::HostCollection => "hostCollection",
            Self::OpenStackWork => "openStackWork",
            Self::OpenStackChecks => "openStackChecks",
            Self::NetworkDeviceDiagnostics => "networkDeviceDiagnostics",
            Self::PacketCaptures => "packetCaptures",
            Self::DiscoveryScans => "discoveryScans",
            Self::NetworkDevices => "networkDevices",
            Self::DataSecurity => "dataSecurity",
            Self::DataObservability => "dataObservability",
            Self::Monitors => "monitors",
        }
    }

    /// Parses a wire key name into a `ProbePendingWorkFeature`.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "monitorTests" => Some(Self::MonitorTests),
            "vmware" => Some(Self::VMware),
            "xcpNg" => Some(Self::XcpNg),
            "storageArray" => Some(Self::StorageArray),
            "hostCollection" => Some(Self::HostCollection),
            "openStackWork" => Some(Self::OpenStackWork),
            "openStackChecks" => Some(Self::OpenStackChecks),
            "networkDeviceDiagnostics" => Some(Self::NetworkDeviceDiagnostics),
            "packetCaptures" => Some(Self::PacketCaptures),
            "discoveryScans" => Some(Self::DiscoveryScans),
            "networkDevices" => Some(Self::NetworkDevices),
            "dataSecurity" => Some(Self::DataSecurity),
            "dataObservability" => Some(Self::DataObservability),
            "monitors" => Some(Self::Monitors),
            _ => None,
        }
    }

    /// Returns `true` for interactive features that use the shorter 60s fallback interval.
    pub const fn is_interactive(self) -> bool {
        matches!(
            self,
            Self::MonitorTests | Self::NetworkDeviceDiagnostics | Self::PacketCaptures
        )
    }

    /// Whether the feature's job is also woken when its next work comes due, as the hints say
    /// (Node's `setWaker` with `whenDue`, #12511): the jobs that tick less often than their work
    /// comes due - Data Security's scans and Data Observability's collections, every five
    /// minutes - so a scan due a minute after a tick does not wait four more.
    pub const fn wakes_when_due(self) -> bool {
        matches!(self, Self::DataSecurity | Self::DataObservability)
    }

    /// Default safety fallback interval in milliseconds.
    pub const fn default_fallback_interval_ms(self) -> u64 {
        if self.is_interactive() {
            INTERACTIVE_PENDING_WORK_FALLBACK_INTERVAL_MS
        } else {
            DEFAULT_PENDING_WORK_FALLBACK_INTERVAL_MS
        }
    }
}

/// What a feature's own list answer said about remaining work (`#12311`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnswerDueHint {
    /// Answer did not claim everything due (full batch, older server, or failure): keep polling.
    WorkMayRemain,
    /// Answer claimed everything due and nothing else is scheduled.
    NoneDue,
    /// Answer claimed everything due; next item comes due after `ms`.
    DueInMs(u64),
}

#[derive(Debug, Default)]
struct GateState {
    last_hints: Option<BTreeMap<ProbePendingWorkFeature, bool>>,
    last_hints_at_ms: u64,
    last_polled_at_ms: BTreeMap<ProbePendingWorkFeature, u64>,
    due_at_ms: BTreeMap<ProbePendingWorkFeature, u64>,
    had_local_work: BTreeSet<ProbePendingWorkFeature>,
    refresh_in_ms: Option<u64>,
    last_refresh_asked_at_ms: u64,
    answer_left_work: BTreeMap<ProbePendingWorkFeature, bool>,
    answer_due_at_ms: BTreeMap<ProbePendingWorkFeature, u64>,
}

/// Thread-safe pending-work gate shared across a probe daemon's poll loops.
#[derive(Debug, Clone, Default)]
pub struct ProbePendingWorkGate {
    state: Arc<Mutex<GateState>>,
}

impl ProbePendingWorkGate {
    /// Creates an empty gate (fails open until hints arrive).
    pub fn new() -> Self {
        Self::default()
    }

    /// Parses optional `pendingWork`, `pendingWorkDueInMs`, and `pendingWorkRefreshInMs`
    /// fields from a `POST /alive` or `POST /probe/pending-work` JSON body.
    ///
    /// Returns the list of features whose hint transitioned from `false` to `true`,
    /// so the daemon can wake them immediately instead of waiting for their next tick.
    pub fn update_from_alive_response(
        &self,
        response_data: &Value,
        now_ms: u64,
    ) -> Vec<ProbePendingWorkFeature> {
        let hints = extract_pending_work_flags(response_data);
        let refresh_in_ms = extract_refresh_in_ms(response_data);
        let due_in = extract_due_in_ms(response_data);

        let mut guard = self.state.lock();
        let previous = guard.last_hints.clone();
        guard.due_at_ms.clear();
        guard.refresh_in_ms = refresh_in_ms;

        let Some(hints) = hints else {
            guard.last_hints = None;
            guard.last_hints_at_ms = 0;
            return Vec::new();
        };

        guard.last_hints = Some(hints.clone());
        guard.last_hints_at_ms = now_ms;

        if let Some(due_map) = due_in {
            for (feature, ms) in due_map {
                guard.due_at_ms.insert(feature, now_ms.saturating_add(ms));
            }
        }

        let mut woken = Vec::new();
        if let Some(prev) = previous {
            for (&feature, &has_work) in &hints {
                if has_work && prev.get(&feature) == Some(&false) {
                    woken.push(feature);
                }
            }
        }
        woken
    }

    /// The timers the latest hints call for (Node's `armDueWakes`), each in place of the one an
    /// earlier answer set: for every feature woken when due
    /// ([`ProbePendingWorkFeature::wakes_when_due`]) whose hint says nothing is waiting, how long
    /// from `now_ms` until its job is woken - its due time and [`DUE_WAKE_MARGIN_MS`]. The tick
    /// run then polls, as the due time has come since the last poll. A due time past the
    /// feature's fallback poll is left to a later answer, which comes before it; without hints
    /// there is none.
    pub fn due_wakes(&self, now_ms: u64) -> Vec<(ProbePendingWorkFeature, u64)> {
        let guard = self.state.lock();
        let Some(hints) = &guard.last_hints else {
            return Vec::new();
        };
        guard
            .due_at_ms
            .iter()
            .filter(|(feature, _)| feature.wakes_when_due() && hints.get(feature) == Some(&false))
            .filter_map(|(&feature, &due_at_ms)| {
                let delay_ms = due_at_ms
                    .saturating_sub(now_ms)
                    .saturating_add(DUE_WAKE_MARGIN_MS);
                (delay_ms <= feature.default_fallback_interval_ms()).then_some((feature, delay_ms))
            })
            .collect()
    }

    /// Records what a feature's own list endpoint answered (`x-oneuptime-monitors-due-in-ms`).
    pub fn note_answer(
        &self,
        feature: ProbePendingWorkFeature,
        asked_at_ms: u64,
        hint: AnswerDueHint,
    ) {
        let mut guard = self.state.lock();
        match hint {
            AnswerDueHint::WorkMayRemain => {
                guard.answer_left_work.insert(feature, true);
            }
            AnswerDueHint::NoneDue => {
                guard.answer_left_work.insert(feature, false);
            }
            AnswerDueHint::DueInMs(ms) => {
                guard.answer_left_work.insert(feature, false);
                let due_at = asked_at_ms.saturating_add(ms.min(MAX_PROBE_PENDING_WORK_DUE_IN_MS));
                guard
                    .answer_due_at_ms
                    .entry(feature)
                    .and_modify(|existing| *existing = (*existing).min(due_at))
                    .or_insert(due_at);
            }
        }
    }

    /// Returns whether `feature` should poll on this tick.
    pub fn should_poll(
        &self,
        feature: ProbePendingWorkFeature,
        has_local_work: bool,
        fallback_override_ms: Option<u64>,
        now_ms: u64,
    ) -> bool {
        let mut guard = self.state.lock();

        let had_local = guard.had_local_work.contains(&feature);
        if has_local_work {
            guard.had_local_work.insert(feature);
            return true;
        }
        guard.had_local_work.remove(&feature);
        if had_local {
            return true;
        }

        let Some(ref hints) = guard.last_hints else {
            return true;
        };

        // Fail open when hints are stale or clock moved backwards.
        if now_ms < guard.last_hints_at_ms
            || now_ms.saturating_sub(guard.last_hints_at_ms) >= PENDING_WORK_HINT_STALE_AFTER_MS
        {
            return true;
        }

        // Absent key or explicit true -> poll immediately.
        if hints.get(&feature) != Some(&false) {
            return true;
        }

        // Previous poll answer did not report draining all due items.
        if guard.answer_left_work.get(&feature) == Some(&true) {
            return true;
        }

        let Some(&last_polled_at) = guard.last_polled_at_ms.get(&feature) else {
            return true;
        };
        if now_ms < last_polled_at {
            return true;
        }

        if let Some(&due_at) = guard.due_at_ms.get(&feature) {
            if due_at <= now_ms && last_polled_at < due_at {
                return true;
            }
        }

        if let Some(&answer_due_at) = guard.answer_due_at_ms.get(&feature) {
            if answer_due_at <= now_ms {
                return true;
            }
        }

        let fallback_ms =
            fallback_override_ms.unwrap_or_else(|| feature.default_fallback_interval_ms());
        now_ms.saturating_sub(last_polled_at)
            >= fallback_ms.saturating_sub(PENDING_WORK_FALLBACK_TOLERANCE_MS)
    }

    /// Marks `feature` as polled at `now_ms`, clearing any answer due-time now reached.
    pub fn mark_polled(&self, feature: ProbePendingWorkFeature, now_ms: u64) {
        let mut guard = self.state.lock();
        guard.last_polled_at_ms.insert(feature, now_ms);
        if guard
            .answer_due_at_ms
            .get(&feature)
            .is_some_and(|&due| due <= now_ms)
        {
            guard.answer_due_at_ms.remove(&feature);
        }
    }

    /// Returns whether `POST /probe/pending-work` should be queried at `now_ms`.
    pub fn should_refresh(&self, now_ms: u64) -> bool {
        let guard = self.state.lock();
        let Some(refresh_ms) = guard.refresh_in_ms else {
            return false;
        };
        if guard.last_hints.is_none() {
            return false;
        }
        if now_ms < guard.last_refresh_asked_at_ms {
            return true;
        }
        now_ms.saturating_sub(guard.last_refresh_asked_at_ms)
            >= refresh_ms.saturating_sub(PENDING_WORK_FALLBACK_TOLERANCE_MS)
    }

    /// Records that `POST /probe/pending-work` was queried at `now_ms`.
    pub fn mark_refresh_asked(&self, now_ms: u64) {
        self.state.lock().last_refresh_asked_at_ms = now_ms;
    }

    /// Stops refreshing `POST /probe/pending-work` (e.g. after HTTP 404) until `/alive` re-enables it.
    pub fn stop_refreshing(&self) {
        self.state.lock().refresh_in_ms = None;
    }
}

fn extract_pending_work_flags(
    response_data: &Value,
) -> Option<BTreeMap<ProbePendingWorkFeature, bool>> {
    let map = response_data.get("pendingWork")?.as_object()?;
    let mut parsed = BTreeMap::new();
    for (key, value) in map {
        if let (Some(feature), Some(flag)) = (ProbePendingWorkFeature::parse(key), value.as_bool())
        {
            parsed.insert(feature, flag);
        }
    }
    (!parsed.is_empty()).then_some(parsed)
}

fn extract_due_in_ms(response_data: &Value) -> Option<BTreeMap<ProbePendingWorkFeature, u64>> {
    let map = response_data.get("pendingWorkDueInMs")?.as_object()?;
    let mut parsed = BTreeMap::new();
    for (key, value) in map {
        let Some(feature) = ProbePendingWorkFeature::parse(key) else {
            continue;
        };
        if let Some(num) = value.as_f64().filter(|n| n.is_finite()) {
            let clamped = num.max(0.0).floor() as u64;
            parsed.insert(feature, clamped.min(MAX_PROBE_PENDING_WORK_DUE_IN_MS));
        }
    }
    (!parsed.is_empty()).then_some(parsed)
}

fn extract_refresh_in_ms(response_data: &Value) -> Option<u64> {
    let num = response_data
        .get("pendingWorkRefreshInMs")?
        .as_f64()
        .filter(|n| n.is_finite() && *n > 0.0)?;
    let ms = num.floor() as u64;
    Some(ms.clamp(
        MIN_PROBE_PENDING_WORK_REFRESH_MS,
        MAX_PROBE_PENDING_WORK_REFRESH_MS,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    impl ProbePendingWorkGate {
        /// Returns the server-advertised refresh cadence, if active.
        fn refresh_interval_ms(&self) -> Option<u64> {
            self.state.lock().refresh_in_ms
        }
    }

    /// A job that ticks less often than its work comes due is woken when it comes due (Node's
    /// `armDueWakes`, #12511): Data Security's and Data Observability's, while their hints say
    /// nothing is waiting, at their due time and the margin; a due time past their fallback
    /// poll is left to a later answer, and so is every feature without hints.
    #[test]
    fn the_scans_are_woken_when_their_work_comes_due() {
        let gate = ProbePendingWorkGate::new();
        assert!(gate.due_wakes(0).is_empty(), "no hints, no timers");
        gate.update_from_alive_response(
            &json!({
                "pendingWork": {
                    "dataSecurity": false,
                    "dataObservability": true,
                    "networkDevices": false
                },
                "pendingWorkDueInMs": {
                    "dataSecurity": 60_000,
                    "dataObservability": 30_000,
                    "networkDevices": 20_000
                }
            }),
            10_000,
        );
        // Data Observability has work waiting, so it polls at its tick anyway; network devices
        // tick every minute and are not woken when due.
        assert_eq!(
            gate.due_wakes(10_000),
            vec![(
                ProbePendingWorkFeature::DataSecurity,
                60_000 + DUE_WAKE_MARGIN_MS
            )]
        );
        // Asked later, the timer is set for what is left of the wait; a due time already
        // passed wakes the job after the margin alone.
        assert_eq!(
            gate.due_wakes(40_000),
            vec![(
                ProbePendingWorkFeature::DataSecurity,
                30_000 + DUE_WAKE_MARGIN_MS
            )]
        );
        assert_eq!(
            gate.due_wakes(90_000),
            vec![(ProbePendingWorkFeature::DataSecurity, DUE_WAKE_MARGIN_MS)]
        );
        // The tick the timer runs polls: the due time has come since the last poll.
        gate.mark_polled(ProbePendingWorkFeature::DataSecurity, 10_000);
        assert!(!gate.should_poll(ProbePendingWorkFeature::DataSecurity, false, None, 69_000));
        assert!(gate.should_poll(
            ProbePendingWorkFeature::DataSecurity,
            false,
            None,
            70_000 + DUE_WAKE_MARGIN_MS
        ));

        // A due time past the five-minute fallback poll: no timer, a later answer comes first.
        gate.update_from_alive_response(
            &json!({
                "pendingWork": { "dataSecurity": false },
                "pendingWorkDueInMs": { "dataSecurity": DEFAULT_PENDING_WORK_FALLBACK_INTERVAL_MS }
            }),
            100_000,
        );
        assert!(gate.due_wakes(100_000).is_empty());

        // An answer without hints clears every timer.
        gate.update_from_alive_response(&json!({}), 110_000);
        assert!(gate.due_wakes(110_000).is_empty());
        assert!(ProbePendingWorkFeature::DataObservability.wakes_when_due());
        assert!(!ProbePendingWorkFeature::Monitors.wakes_when_due());
    }

    #[test]
    fn fails_open_when_absent_or_stale_and_wakes_on_false_to_true() {
        let gate = ProbePendingWorkGate::new();
        assert!(gate.should_poll(ProbePendingWorkFeature::NetworkDevices, false, None, 1_000));
        assert!(!gate.should_refresh(1_000));

        // Hints say nothing pending, refresh every 10s, next network device due in 20s.
        let woken = gate.update_from_alive_response(
            &json!({
                "pendingWork": {
                    "networkDevices": false,
                    "monitorTests": false
                },
                "pendingWorkDueInMs": {
                    "networkDevices": 20_000
                },
                "pendingWorkRefreshInMs": 10_000
            }),
            10_000,
        );
        assert!(woken.is_empty());
        assert_eq!(gate.refresh_interval_ms(), Some(10_000));
        assert!(gate.should_refresh(10_000));
        gate.mark_refresh_asked(10_000);
        assert!(!gate.should_refresh(15_000));
        assert!(gate.should_refresh(18_500));

        // First poll after hints always allowed because never polled yet.
        assert!(gate.should_poll(ProbePendingWorkFeature::NetworkDevices, false, None, 10_000));
        gate.mark_polled(ProbePendingWorkFeature::NetworkDevices, 10_000);

        // Before due time -> skip.
        assert!(!gate.should_poll(ProbePendingWorkFeature::NetworkDevices, false, None, 25_000));
        // At due time (30_000) -> poll.
        assert!(gate.should_poll(ProbePendingWorkFeature::NetworkDevices, false, None, 30_000));
        gate.mark_polled(ProbePendingWorkFeature::NetworkDevices, 30_000);
        assert!(!gate.should_poll(ProbePendingWorkFeature::NetworkDevices, false, None, 35_000));

        // Local work keeps polling and forces one extra poll after finishing.
        assert!(gate.should_poll(ProbePendingWorkFeature::NetworkDevices, true, None, 35_000));
        assert!(gate.should_poll(ProbePendingWorkFeature::NetworkDevices, false, None, 36_000));
        assert!(!gate.should_poll(ProbePendingWorkFeature::NetworkDevices, false, None, 37_000));

        // Transition false -> true wakes immediately.
        let woken = gate.update_from_alive_response(
            &json!({
                "pendingWork": {
                    "networkDevices": false,
                    "monitorTests": true
                },
                "pendingWorkRefreshInMs": 10_000
            }),
            40_000,
        );
        assert_eq!(woken, vec![ProbePendingWorkFeature::MonitorTests]);

        // Stale hints (> 3m) fail open.
        assert!(gate.should_poll(
            ProbePendingWorkFeature::NetworkDevices,
            false,
            None,
            40_000 + PENDING_WORK_HINT_STALE_AFTER_MS
        ));

        // Stop refreshing disables refresh until next /alive.
        gate.stop_refreshing();
        assert_eq!(gate.refresh_interval_ms(), None);
        assert!(!gate.should_refresh(100_000));
    }

    #[test]
    fn note_answer_tracks_monitor_due_times_and_keeps_soonest() {
        let gate = ProbePendingWorkGate::new();
        gate.update_from_alive_response(&json!({ "pendingWork": { "monitors": false } }), 1_000);
        gate.mark_polled(ProbePendingWorkFeature::Monitors, 1_000);
        gate.note_answer(
            ProbePendingWorkFeature::Monitors,
            1_000,
            AnswerDueHint::DueInMs(30_000),
        );
        gate.note_answer(
            ProbePendingWorkFeature::Monitors,
            1_000,
            AnswerDueHint::DueInMs(15_000),
        );

        assert!(!gate.should_poll(ProbePendingWorkFeature::Monitors, false, None, 10_000));
        assert!(gate.should_poll(ProbePendingWorkFeature::Monitors, false, None, 16_000));
        gate.mark_polled(ProbePendingWorkFeature::Monitors, 16_000);
        assert!(!gate.should_poll(ProbePendingWorkFeature::Monitors, false, None, 17_000));

        // WorkMayRemain forces immediate polling.
        gate.note_answer(
            ProbePendingWorkFeature::Monitors,
            17_000,
            AnswerDueHint::WorkMayRemain,
        );
        assert!(gate.should_poll(ProbePendingWorkFeature::Monitors, false, None, 17_000));
    }
}
