//! The rounds of the network device polls (`Jobs/NetworkDevice/FetchList.ts`) and the look for
//! discovery scans (`Jobs/Discovery/FetchScans.ts`): one each a minute, and one at once when
//! OneUptime says that there is work. What a round starts runs on beside the next ones.

use super::*;
use crate::device_poll_places::RunningPoll;
use crate::network_device::{
    poll_network_device, read_inventory_again, DevicePollBatch, DevicePollConfig,
    DeviceReachabilityCheck, NetworkDevicePollReport,
};
#[cfg(test)]
use ou_runtime::ShutdownController;
use rand::Rng;
use std::pin::pin;

impl ProbeDaemon {
    /// Polls the network devices that are due, for as long as the probe runs. The polls that run
    /// when it stops are waited for.
    pub(super) async fn keep_network_devices_polled(
        &self,
        wake: &Notify,
        shutdown: &ShutdownSignal,
    ) {
        let mut polls = JoinSet::new();
        let mut minutes = self.every_minute();
        while next_round(&mut minutes, wake, shutdown).await {
            let round = cron_runs::counted_carrying_on(
                true,
                cron_runs::NETWORK_DEVICE_FETCH_LIST,
                self.start_device_polls(&mut polls, shutdown),
            );
            if let Err(error) = round.await {
                tracing::debug!(%error, "network device list poll failed");
            }
        }
        while polls.join_next().await.is_some() {}
    }

    /// Starts the discovery scans that are asked for, for as long as the probe runs. The scans
    /// that run when it stops are waited for.
    pub(super) async fn keep_discovery_scans_running(
        &self,
        wake: &Notify,
        shutdown: &ShutdownSignal,
    ) {
        let mut minutes = self.every_minute();
        while next_round(&mut minutes, wake, shutdown).await {
            let round = cron_runs::counted_carrying_on(
                true,
                cron_runs::DISCOVERY_SCAN_FETCH,
                self.agentless.poll_discovery_scans_once(now_epoch_ms()),
            );
            if let Err(error) = round.await {
                tracing::debug!(%error, "discovery scan list poll failed");
            }
        }
        self.agentless.wait_for_discovery_scans().await;
    }

    /// One tick a minute, the first in a minute, at a moment of this probe's own: many probes
    /// that start together do not ask together.
    pub(super) fn every_minute(&self) -> tokio::time::Interval {
        let minute = self.auxiliary_minute_interval;
        let moment = rand::thread_rng().gen_range(Duration::ZERO..=minute / 4);
        let first = tokio::time::Instant::now() + minute + moment;
        let mut minutes = tokio::time::interval_at(first, minute);
        minutes.set_missed_tick_behavior(MissedTickBehavior::Skip);
        minutes
    }

    /// Asks once for the network devices that are due (`POST /probe/network-device/list`), polls
    /// them and waits for the polls. Returns how many it polled.
    #[cfg(test)]
    pub async fn poll_and_execute_network_devices_once(&self) -> Result<usize, ProbeClientError> {
        let mut polls = JoinSet::new();
        let goes_on = ShutdownController::new();
        let started = self
            .start_device_polls(&mut polls, &goes_on.subscribe())
            .await;
        while polls.join_next().await.is_some() {}
        started
    }

    /// One round: asks OneUptime for devices whenever there is room for them, until no more are
    /// due, and starts a poll of each in `polls`. Returns how many it started. Once the probe
    /// stops, it polls what it was handed and asks for no more.
    pub(super) async fn start_device_polls(
        &self,
        polls: &mut JoinSet<()>,
        shutdown: &ShutdownSignal,
    ) -> Result<usize, ProbeClientError> {
        let feature = ProbePendingWorkFeature::NetworkDevices;
        let now_ms = now_epoch_ms();
        if !self.pending_work.should_poll(feature, false, None, now_ms)
            || self.server_busy.is_backing_off(WORK_NETWORK_DEVICES)
        {
            return Ok(0);
        }
        self.pending_work.mark_polled(feature, now_ms);

        let round = self.device_poll_places.begin_round();
        let mut started = 0;
        loop {
            while polls.try_join_next().is_some() {}
            let room = tokio::select! {
                biased;
                () = shutdown.clone().wait() => return Ok(started),
                room = round.room() => room,
            };
            // Nobody closes the places.
            let Ok(mut room) = room else {
                return Ok(started);
            };
            let limit = room.num_permits();
            let body = match self.client.fetch_network_device_list(limit).await {
                Ok(body) => body,
                Err(err) if ServerBusyTracker::is_busy_error(&err) => {
                    self.server_busy.note(WORK_NETWORK_DEVICES, &err);
                    return Ok(started);
                }
                Err(err) => return Err(err),
            };
            let batch = DevicePollBatch::from_json(&body, limit);
            for device in batch.devices {
                // An older OneUptime hands out more devices than it was asked for.
                let place = match room.split(1) {
                    Some(place) => Ok(place),
                    None => round.places(1).await,
                };
                let id = &device.network_device_id;
                let Some(running) = place
                    .ok()
                    .and_then(|place| self.device_poll_places.begin_poll(id, place))
                else {
                    tracing::debug!("Network device {id} is not polled now: its last poll runs.");
                    continue;
                };
                started += 1;
                let poll = poll_and_report(
                    self.executor.clone(),
                    self.network_device_batcher.clone(),
                    self.network_device_poll_deadline,
                    device,
                    running,
                );
                polls.spawn(poll.with_current_subscriber());
            }
            if !batch.is_full_batch {
                return Ok(started);
            }
            round.more_are_due();
        }
    }
}

/// Waits for the next round: a tick of `ticks`, or `wake`. `false` once the probe stops.
pub(super) async fn next_round(
    ticks: &mut tokio::time::Interval,
    wake: &Notify,
    shutdown: &ShutdownSignal,
) -> bool {
    tokio::select! {
        biased;
        () = shutdown.clone().wait() => false,
        _ = ticks.tick() => true,
        () = wake.notified() => true,
    }
}

/// Polls `device` (ping and, where it is asked for, SNMP) and hands on what it found. It keeps its
/// place until that is taken, or until `deadline`: one that takes longer goes on without, and is
/// reported when it ends, as every other.
async fn poll_and_report(
    executor: MonitorExecutor,
    batcher: NetworkDeviceResponseBatcher,
    deadline: Duration,
    device: DevicePollConfig,
    mut running: RunningPoll,
) {
    let started = Instant::now();
    let mode = || {
        let of_config = match device.snmp_monitor {
            Some(_) => "snmp",
            None => "ping",
        };
        device.poll_mode.as_deref().unwrap_or(of_config).to_string()
    };
    let mut poll = pin!(unreadable::checking(
        format!("Network device {}", device.network_device_id),
        unreadable::part(poll_network_device(&executor, &device)),
    ));
    let polled = match tokio::time::timeout(deadline, &mut poll).await {
        Ok(polled) => polled,
        Err(_) => {
            tracing::warn!(
                device_id = %device.network_device_id,
                deadline_secs = deadline.as_secs(),
                "the poll of a network device takes long: its place goes to another device, and it is reported when it ends"
            );
            record_device_poll(&mode(), "timeout", started.elapsed());
            running.give_back_place();
            poll.await
        }
    };
    let mut has_arrived = polled.is_some();
    let report = match polled {
        // A device whose polls never came to an end would keep its status.
        None => {
            let mode = mode();
            record_device_poll(&mode, "error", started.elapsed());
            let cause = unreadable::not_read("this device");
            Some(failed_device_poll(&device, mode, cause))
        }
        Some(report) => {
            if let Some(report) = &report {
                let outcome = if report.is_online {
                    "online"
                } else {
                    "offline"
                };
                record_device_poll(&report.poll_mode, outcome, started.elapsed());
            }
            report
        }
    };
    if let Some(report) = report {
        if let Err(err) = batcher.enqueue(report).await {
            tracing::warn!(error = %err, "failed to report network device poll");
            has_arrived = false;
        }
    }
    if !has_arrived {
        read_inventory_again(&device);
    }
}

/// The report of a poll of `device` that found nothing out, because of `cause`.
fn failed_device_poll(
    device: &DevicePollConfig,
    poll_mode: String,
    cause: String,
) -> NetworkDevicePollReport {
    NetworkDevicePollReport {
        network_device_id: device.network_device_id.clone(),
        is_online: false,
        poll_mode,
        ping_response: DeviceReachabilityCheck {
            is_online: false,
            avg_rtt_ms: None,
            packet_loss_percent: Some(100.0),
            failure_cause: Some(cause),
            resolved_host: None,
            resolved_address: None,
            packets_sent: None,
            packets_received: None,
            ping_fallback: None,
        },
        snmp_response: None,
        monitored_at: Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
    }
}

/// Records a network device poll as the TS probe's `recordDevicePollMetrics` does.
fn record_device_poll(poll_mode: &str, outcome: &str, took: Duration) {
    let attributes = [("poll_mode", poll_mode), ("outcome", outcome)];
    ou_runtime::app_metrics::probe::NETWORK_DEVICE_POLL_COUNT.add(1.0, &attributes);
    ou_runtime::app_metrics::probe::NETWORK_DEVICE_POLL_DURATION
        .record(took.as_secs_f64() * 1000.0, &attributes);
}
