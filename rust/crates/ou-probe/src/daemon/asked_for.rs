//! What somebody waits for at a page of the Dashboard: the tests of monitors
//! (`Jobs/Monitor/FetchMonitorTest.ts`) and the diagnostics of network devices
//! (`Jobs/NetworkDevice/FetchDiagnostics.ts`). They run together, and the next ones are taken
//! while they run, so nobody waits for what somebody else asked for.

use super::device_polls::next_round;
use super::*;
use crate::monitors::not_checked;
use crate::network_device::{run_network_device_diagnostic, unread_diagnostic};
use crate::wire::ProbeMonitorResponse;

/// The most tests of monitors that run at once, where the probe is set to make as many checks.
const MOST_TESTS_AT_ONCE: usize = 100;

/// How many tests may always run at once, on a probe that is set to make fewer checks, too.
const FEWEST_TESTS_AT_ONCE: usize = 10;

/// The time that a test is given. The page waits two and a half minutes for its result.
const TEST_TIME: Duration = Duration::from_secs(2 * 60);

/// How long a test of a synthetic monitor waits for a browser. A script has a minute by default,
/// which is left for it then.
const WAIT_FOR_BROWSER: Duration = Duration::from_secs(60);

/// What a test says when the synthetic monitors' checks kept the browsers for that long.
const NO_BROWSER_FREE: &str = "The probe's browsers were busy with other checks for a minute, so \
                               the test did not run. Test again later, or pick another probe.";

/// How many diagnostics run at once, which is also the most that OneUptime hands out at a time.
const DIAGNOSTICS_AT_ONCE: usize = 20;

impl ProbeDaemon {
    /// Runs the tests of monitors that are asked for, for as long as the probe runs. The tests
    /// that run when it stops are waited for.
    pub(super) async fn keep_monitor_tests_running(
        &self,
        wake: &Notify,
        shutdown: &ShutdownSignal,
    ) {
        let mut tests = JoinSet::new();
        let mut ticks = tokio::time::interval(self.poll_interval);
        ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
        while next_round(&mut ticks, wake, shutdown).await {
            let round = cron_runs::counted_carrying_on(
                true,
                cron_runs::MONITOR_TEST,
                self.start_monitor_tests(&mut tests),
            );
            if let Err(error) = round.await {
                tracing::debug!(%error, "monitor test poll failed");
            }
        }
        while tests.join_next().await.is_some() {}
    }

    /// Runs the diagnostics of network devices that are asked for, for as long as the probe runs.
    /// Those that run when it stops are waited for.
    pub(super) async fn keep_diagnostics_running(&self, wake: &Notify, shutdown: &ShutdownSignal) {
        let mut diagnostics = JoinSet::new();
        let mut ticks = tokio::time::interval(self.auxiliary_fast_interval);
        ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
        while next_round(&mut ticks, wake, shutdown).await {
            let round = cron_runs::counted_carrying_on(
                true,
                cron_runs::NETWORK_DEVICE_DIAGNOSTICS,
                self.start_diagnostics(&mut diagnostics),
            );
            if let Err(error) = round.await {
                tracing::debug!(%error, "network device diagnostic poll failed");
            }
        }
        while diagnostics.join_next().await.is_some() {}
    }

    /// Asks once for the tests that wait (`POST /monitor-test/list`), runs them and sends what
    /// they found. Returns how many it ran.
    #[cfg(test)]
    pub async fn poll_and_execute_monitor_tests_once(&self) -> Result<usize, ProbeClientError> {
        let mut tests = JoinSet::new();
        let started = self.start_monitor_tests(&mut tests).await;
        while tests.join_next().await.is_some() {}
        started
    }

    /// Asks once for the diagnostics that wait (`POST /probe/network-device-diagnostic/list`),
    /// runs them and sends what they found. Returns how many it was handed.
    #[cfg(test)]
    pub async fn poll_and_execute_network_device_diagnostics_once(
        &self,
    ) -> Result<usize, ProbeClientError> {
        let mut diagnostics = JoinSet::new();
        let started = self.start_diagnostics(&mut diagnostics).await;
        while diagnostics.join_next().await.is_some() {}
        started
    }

    /// Takes the tests that wait, as many as there is room for, and starts them in `tests`.
    /// Returns how many it started.
    pub(super) async fn start_monitor_tests(
        &self,
        tests: &mut JoinSet<()>,
    ) -> Result<usize, ProbeClientError> {
        while tests.try_join_next().is_some() {}
        let checks_at_once = self.config.max_concurrent_monitor_checks();
        let tests_at_once = checks_at_once.clamp(FEWEST_TESTS_AT_ONCE, MOST_TESTS_AT_ONCE);
        let room = tests_at_once.saturating_sub(tests.len());
        let feature = ProbePendingWorkFeature::MonitorTests;
        let now_ms = now_epoch_ms();
        if room == 0
            || !self.pending_work.should_poll(feature, false, None, now_ms)
            || self.server_busy.is_backing_off(WORK_MONITOR_TESTS)
        {
            return Ok(0);
        }
        let probe_id = self
            .client
            .probe_id()
            .ok_or_else(|| ProbeClientError::Config("probe not registered".to_string()))?;
        self.pending_work.mark_polled(feature, now_ms);
        let answer = match self.client.fetch_monitor_test_list(room).await {
            Ok(answer) => answer,
            Err(err) if ServerBusyTracker::is_busy_error(&err) => {
                self.server_busy.note(WORK_MONITOR_TESTS, &err);
                return Ok(0);
            }
            Err(err) => return Err(err),
        };
        let count = answer.list.data.len();
        for test in answer.list.data {
            let run = self.clone().run_and_report_test(test, probe_id.clone());
            tests.spawn(run.with_current_subscriber());
        }
        Ok(count)
    }

    /// Runs `test` and sends what each of its steps found.
    async fn run_and_report_test(self, test: Value, probe_id: String) {
        let _kept_out = keep_out_of_logs(secret_values_in(&test));
        let results = self.results_of_test(&test, &probe_id).await;
        let test_id = monitor_id_of(&test).unwrap_or_else(|| "unknown-test".to_string());
        for result in results {
            let sent = self.batcher.send_test_result(&test_id, &result);
            if let Err(err) = sent.await {
                tracing::warn!(test_id, error = %err, "failed to report monitor test result");
            }
        }
    }

    /// Runs `test`: what each of its steps found. Somebody waits for it, so it always says
    /// something.
    pub(super) async fn results_of_test(
        &self,
        test: &Value,
        probe_id: &str,
    ) -> Vec<ProbeMonitorResponse> {
        let time = Duration::from_millis(self.config.monitor_check_timeout_ms).min(TEST_TIME);
        let limit = CheckLimit::of_a_test(time);
        let mut browser = None;
        if is_synthetic_monitor(test) {
            let slot = self.synthetic_lane.slot_for_test();
            match tokio::time::timeout(WAIT_FOR_BROWSER, slot).await {
                Ok(slot) => browser = slot,
                Err(_) => return not_checked(test, probe_id, NO_BROWSER_FREE),
            }
        }
        let steps = self
            .executor
            .execute_monitor_within(Some(limit), test, probe_id);
        let steps = check_budget::run(Some(limit.left()), steps);
        let results = answers_memory::counted(steps).await;
        drop(browser);
        results
    }

    /// Takes the diagnostics that wait (**Ping**, **Traceroute** and **SNMP Walk**), as many as
    /// there is room for, and starts them in `diagnostics`. Returns how many it was handed.
    async fn start_diagnostics(
        &self,
        diagnostics: &mut JoinSet<()>,
    ) -> Result<usize, ProbeClientError> {
        while diagnostics.try_join_next().is_some() {}
        let room = DIAGNOSTICS_AT_ONCE.saturating_sub(diagnostics.len());
        let feature = ProbePendingWorkFeature::NetworkDeviceDiagnostics;
        let now_ms = now_epoch_ms();
        if room == 0
            || !self.pending_work.should_poll(feature, false, None, now_ms)
            || self
                .server_busy
                .is_backing_off(WORK_NETWORK_DEVICE_DIAGNOSTICS)
        {
            return Ok(0);
        }
        self.pending_work.mark_polled(feature, now_ms);
        let mut answer = match self.client.fetch_network_device_diagnostics(room).await {
            Ok(answer) => answer,
            Err(err) if ServerBusyTracker::is_busy_error(&err) => {
                self.server_busy.note(WORK_NETWORK_DEVICE_DIAGNOSTICS, &err);
                return Ok(0);
            }
            Err(err) => return Err(err),
        };
        let jobs = match answer.get_mut("diagnostics").map(Value::take) {
            Some(Value::Array(jobs)) => jobs,
            _ => Vec::new(),
        };
        let count = jobs.len();
        for job in jobs {
            let run = run_diagnostic(self.executor.clone(), self.client.clone(), job);
            diagnostics.spawn(run.with_current_subscriber());
        }
        Ok(count)
    }
}

/// Runs the diagnostic `job` and sends what it found.
async fn run_diagnostic(executor: MonitorExecutor, client: ProbeApiClient, job: Value) {
    let ran = unreadable::checking(
        "A network device diagnostic".to_string(),
        unreadable::part(run_network_device_diagnostic(&executor, &job)),
    );
    if let Some(report) = ran.await.unwrap_or_else(|| unread_diagnostic(&job)) {
        if let Err(err) = client.ingest_network_device_diagnostic(report).await {
            tracing::warn!(error = %err, "failed to report network device diagnostic");
        }
    }
}
