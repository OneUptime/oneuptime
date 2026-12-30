//! What OneUptime does not take waits here until it does, or until the monitor is due again: the
//! check that follows says the same then, and newer.
//!
//! While OneUptime takes no results, one batch every few seconds asks whether it does again. All
//! the others go when that one was taken.

use super::{
    BatcherConfig, BatcherError, ProbeResponseBatcher, QueueState, QueuedItem, MONITOR_BATCHES,
};
use crate::client::ProbeClientError;
use crate::registration::describe_wait;
use crate::wire::ProbeMonitorResponse;
use ou_runtime::faults::essential;
use std::collections::VecDeque;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

/// After how long OneUptime hands out a monitor again that has no interval.
const DUE_AGAIN_WITHOUT_INTERVAL: Duration = Duration::from_secs(60);

/// No result waits longer, however seldom its monitor is checked.
const LONGEST_WAIT: Duration = Duration::from_secs(24 * 60 * 60);

/// How often OneUptime may fail on a result while it takes other things of this probe. Then the
/// result is lost, so that it does not hold up the others for good. The last time it goes by
/// itself: it can be another one of its batch that OneUptime fails on.
const MOST_FAILURES: u32 = 3;

/// OneUptime takes no results.
#[derive(Debug, Clone, Copy)]
pub(super) struct Outage {
    since: Instant,
    /// How many results were left out meanwhile, because they said nothing new any more.
    left_out: usize,
    /// True when OneUptime cannot be reached at the transport layer (no HTTP response at all),
    /// as opposed to returning an HTTP status like 502/503 during a restart (#21663).
    is_unreachable: bool,
}

/// Whether `error` indicates OneUptime could not be reached at the transport layer at all
/// (no HTTP response was received), rather than an HTTP status response.
fn is_unreachable_error(error: &ProbeClientError) -> bool {
    matches!(
        error,
        ProbeClientError::NotDelivered(_) | ProbeClientError::Transport(_)
    )
}

/// Whether `response` is a failed check (`isOnline == false`).
fn is_failed_check(response: &ProbeMonitorResponse) -> bool {
    response.is_online == Some(false)
}

/// A step of a monitor, by the ids of both.
pub(super) type Step = (String, String);

pub(super) fn step_of(response: &ProbeMonitorResponse) -> Step {
    let (monitor, step) = (&response.monitor_id, &response.monitor_step_id);
    (monitor.as_str().to_string(), step.as_str().to_string())
}

/// Until when a result waits at most whose monitor is due again after `due_again_in`.
pub(super) fn waits_until(due_again_in: Option<Duration>) -> Instant {
    let wait = due_again_in.unwrap_or(DUE_AGAIN_WITHOUT_INTERVAL);
    Instant::now() + wait.min(LONGEST_WAIT)
}

/// What a failure says about the results that were sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    /// OneUptime, or what is in front of it, takes nothing now.
    NotNow,
    /// It failed: on these results, or on everything.
    Failed,
    /// It does not want them.
    Refused,
}

impl Verdict {
    fn of(error: &ProbeClientError) -> Self {
        match error {
            ProbeClientError::NotDelivered(_) => Self::NotNow,
            ProbeClientError::Transport(_) => Self::Failed,
            ProbeClientError::HttpStatus { status, .. } => match status.as_u16() {
                // Every OneUptime has the route, so a 404 comes from a proxy that has none to it.
                404 | 405 | 500 | 501 | 520 => Self::Failed,
                408 | 425 | 429 | 502.. => Self::NotNow,
                _ => Self::Refused,
            },
            ProbeClientError::Config(_)
            | ProbeClientError::Json(_)
            | ProbeClientError::Panicked(_) => Self::Refused,
        }
    }
}

impl QueuedItem {
    /// Tells the check what became of its result, and answers whether it still waits for that.
    pub(super) fn settle(&mut self, became: Result<(), BatcherError>) -> bool {
        let check = self.tx.take();
        check.is_some_and(|check| check.send(became).is_ok())
    }

    /// Whether it is lost when OneUptime fails on it once more.
    pub(super) fn is_on_its_last_try(&self) -> bool {
        self.failures + 1 >= MOST_FAILURES
    }

    /// Whether it is sent again after `error`. OneUptime last took something of this probe at
    /// `last_taken_at`.
    fn may_go_again(
        &mut self,
        error: &ProbeClientError,
        now: Instant,
        last_taken_at: Option<Instant>,
    ) -> bool {
        match Verdict::of(error) {
            Verdict::NotNow => return true,
            Verdict::Refused => return false,
            Verdict::Failed => {}
        }
        // While OneUptime takes nothing else either, it is not for this result that it fails.
        let failed_before = self.failed_at.replace(now);
        let took_others = |before| last_taken_at.is_some_and(|taken_at| taken_at > before);
        if failed_before.is_none_or(took_others) {
            self.failures += 1;
        }
        self.failures < MOST_FAILURES
    }
}

impl QueueState {
    /// Whether OneUptime takes no results, so that what comes in waits.
    pub(super) fn is_away(&self) -> bool {
        self.outage.is_some() && !self.is_stopping
    }

    /// Whether OneUptime is currently unreachable at the transport layer (no HTTP answer).
    pub(super) fn is_unreachable(&self) -> bool {
        self.outage
            .is_some_and(|outage| outage.is_unreachable && !self.is_stopping)
    }

    /// Drops queued failed (`isOnline == false`) checks when OneUptime becomes unreachable at
    /// the transport layer so checks taken while the probe lost network do not flip monitors
    /// offline later (#21663).
    fn drop_queued_failed_checks(&mut self) -> usize {
        let items = std::mem::take(&mut self.items);
        let mut kept = VecDeque::with_capacity(items.len());
        let mut dropped = 0usize;
        for mut item in items {
            if is_failed_check(&item.response) {
                item.settle(Ok(()));
                dropped += 1;
            } else {
                kept.push_back(item);
            }
        }
        self.queued_bytes = kept.iter().map(|item| item.estimated_bytes).sum();
        self.items = kept;
        dropped
    }

    /// Whether one more result of `bytes` may wait. The first may whatever its size.
    pub(super) fn has_room_for(&self, bytes: usize, config: &BatcherConfig) -> bool {
        let waiting = self.items.len();
        let bytes = self.queued_bytes.saturating_add(bytes);
        waiting < config.max_queue_size && (waiting == 0 || bytes <= config.max_queued_bytes)
    }

    pub(super) fn push(&mut self, item: QueuedItem) {
        self.queued_bytes = self.queued_bytes.saturating_add(item.estimated_bytes);
        self.items.push_back(item);
    }

    /// Whether `item` still says something new: its monitor is not due again, and was not checked
    /// again since.
    fn is_worth_sending(&self, item: &QueuedItem, now: Instant) -> bool {
        let newest = self.newest.get(&step_of(&item.response));
        now < item.waits_until && newest.is_none_or(|newest| *newest <= item.number)
    }

    /// Leaves out what says nothing new any more, and answers how many results that were.
    fn leave_out_old(&mut self, now: Instant) -> usize {
        let mut items = std::mem::take(&mut self.items);
        let waited = items.len();
        items.retain(|item| self.is_worth_sending(item, now));
        let left_out = waited - items.len();
        self.queued_bytes = items.iter().map(|item| item.estimated_bytes).sum();
        self.items = items;
        if let Some(outage) = &mut self.outage {
            outage.left_out += left_out;
        }
        left_out
    }

    /// Has all that is in the queue wait until OneUptime takes results again. Answers how many
    /// were left out, and whether it is news that it takes none.
    fn wait_for_oneuptime(&mut self, now: Instant, is_unreachable: bool) -> (usize, bool) {
        for item in &mut self.items {
            // The check does not wait with its result.
            item.settle(Ok(()));
        }
        let left_out = self.leave_out_old(now);
        if let Some(outage) = self.outage.as_mut().filter(|_| is_unreachable) {
            outage.is_unreachable = true;
        }
        let is_news = self.outage.is_none() && !self.items.is_empty();
        if is_news {
            self.outage = Some(Outage {
                since: now,
                left_out: 0,
                is_unreachable,
            });
        }
        (left_out, is_news)
    }
}

impl ProbeResponseBatcher {
    /// Keeps `results`, which OneUptime did not take, until it does. Those are lost that it
    /// refuses, and all of them when the probe stops. Failed (`isOnline == false`) checks taken
    /// while OneUptime cannot be reached at the transport layer at all are discarded instead of
    /// replayed later (#21663).
    pub(super) fn not_taken(&self, results: Vec<QueuedItem>, error: &ProbeClientError) {
        let now = Instant::now();
        let last_taken_at = self.client.last_taken_at();
        let last_taken_at = last_taken_at.map(tokio::time::Instant::into_std);
        let unreachable = is_unreachable_error(error);
        let mut lost = Vec::new();
        let mut discarded_offline = 0usize;
        let mut is_kept = false;
        let (left_out, is_news) = {
            let mut state = self.state.lock();
            for mut result in results {
                if unreachable && is_failed_check(&result.response) {
                    result.settle(Ok(()));
                    discarded_offline += 1;
                } else if !state.is_stopping && result.may_go_again(error, now, last_taken_at) {
                    state.push(result);
                    is_kept = true;
                } else {
                    lost.push(result);
                }
            }
            if unreachable {
                discarded_offline += state.drop_queued_failed_checks();
                if let Some(outage) = &mut state.outage {
                    outage.is_unreachable = true;
                }
            }
            if state.is_stopping && state.outage.is_some() {
                // The others would not be taken either, and the probe does not wait for each.
                state.queued_bytes = 0;
                lost.extend(state.items.drain(..));
            }
            if is_kept {
                state.wait_for_oneuptime(now, unreachable)
            } else {
                (0, false)
            }
        };
        if discarded_offline > 0 {
            self.dropped_count
                .fetch_add(discarded_offline as u64, Ordering::Relaxed);
            MONITOR_BATCHES.dropped(discarded_offline, "probe_offline");
            tracing::warn!(
                "OneUptime could not be reached ({}): discarded {} failed check(s) so monitors are checked fresh once connectivity returns.",
                without_full_stop(error),
                discarded_offline
            );
        }
        self.count_dropped(left_out);
        if is_news {
            tracing::warn!(
                "OneUptime does not take the results of checks now: {}. This probe keeps them until it does, each until its monitor is due again.",
                without_full_stop(error)
            );
            let watch = self.clone().send_when_it_is_back(now);
            tokio::spawn(essential("The report of the checks", watch));
        }
        self.lose(lost, error);
    }

    /// Counts what is lost and says so: to the check that still waits for its result, or in the
    /// log.
    fn lose(&self, results: Vec<QueuedItem>, error: &ProbeClientError) {
        self.count_dropped(results.len());
        let mut untold = 0;
        for mut result in results {
            let failed = BatcherError::DeliveryFailed {
                what: std::mem::take(&mut result.what),
                step_id: result.response.monitor_step_id.as_str().to_string(),
                reason: error.to_string(),
            };
            if !result.settle(Err(failed)) {
                untold += 1;
            }
        }
        if untold == 0 {
            return;
        }
        let is_stopping = {
            let mut state = self.state.lock();
            if state.is_stopping {
                state.lost_at_the_end += untold;
            }
            state.is_stopping
        };
        if !is_stopping {
            tracing::warn!(
                "This probe throws away {} that OneUptime did not take: {}.",
                results_of_checks(untold),
                without_full_stop(error)
            );
        }
    }

    fn count_dropped(&self, results: usize) {
        self.dropped_count
            .fetch_add(results as u64, Ordering::Relaxed);
        MONITOR_BATCHES.dropped(results, "delivery_failed");
    }

    /// Sends one batch every few seconds until OneUptime takes one, and the others with it.
    async fn send_when_it_is_back(self, since: Instant) {
        loop {
            tokio::time::sleep(self.config.max_retry_delay).await;
            let Some(batch) = self.next_try(since) else {
                return;
            };
            self.deliver_batch(batch).await;
            self.batch_ended();
        }
    }

    /// The batch to ask with. `None` once the outage that began at `since` is over, or nothing
    /// waits any more.
    fn next_try(&self, since: Instant) -> Option<Vec<QueuedItem>> {
        let (left_out, batch, ended) = {
            let mut state = self.state.lock();
            state.outage.filter(|outage| outage.since == since)?;
            let left_out = state.leave_out_old(Instant::now());
            let batch = state.next_batch(&self.config);
            let ended = if batch.is_empty() {
                state.outage.take()
            } else {
                None
            };
            (left_out, batch, ended)
        };
        self.count_dropped(left_out);
        let Some(outage) = ended else {
            return Some(batch);
        };
        if outage.left_out > 0 {
            tracing::warn!(
                "This probe leaves out {} that waited for OneUptime until their monitors were due again: they are checked as soon as it is back.",
                results_of_checks(outage.left_out)
            );
        }
        None
    }

    /// Notes that OneUptime took results. After an outage it says so, once.
    pub(super) fn note_taken(&self) {
        let ended = self.state.lock().outage.take();
        let Some(outage) = ended else {
            return;
        };
        let away = outage.since.elapsed().as_secs();
        // Whole minutes, once there are two.
        let away = if away < 120 { away } else { away - away % 60 };
        let left_out = match outage.left_out {
            0 => String::new(),
            left_out => format!(
                ", without {} that said nothing new any more",
                results_of_checks(left_out)
            ),
        };
        tracing::info!(
            "OneUptime takes the results of checks again, after {}. What this probe kept is sent now{left_out}.",
            describe_wait(Duration::from_secs(away))
        );
    }
}

/// Says how many results are lost because the probe stops while OneUptime does not take them.
pub(super) fn say_lost_at_the_end(lost: usize) {
    if lost > 0 {
        tracing::warn!(
            "This probe stops while OneUptime does not take the results of checks: {lost} of them are lost."
        );
    }
}

/// What went wrong, for the middle of a line.
fn without_full_stop(error: &ProbeClientError) -> String {
    error.to_string().trim_end_matches('.').to_string()
}

fn results_of_checks(count: usize) -> String {
    let results = if count == 1 { "result" } else { "results" };
    format!("{count} {results} of checks")
}

#[cfg(test)]
mod tests;
