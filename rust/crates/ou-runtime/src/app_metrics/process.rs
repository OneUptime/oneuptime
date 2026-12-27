//! What this process uses of its machine, and how late it runs what is due, as RuntimeMetrics.ts
//! defines them. The names are the Node.js releases', which people's dashboards and alerts read,
//! and those the chart brings. What only Node.js has, such as a JavaScript heap, is not here.
//!
//! A program that sends its metrics holds what [`measure`] answers. Lateness and shares are of
//! the last minute, so that two readers, such as Prometheus and an OpenTelemetry Collector, are
//! told the same.

use std::collections::VecDeque;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use parking_lot::Mutex;
use tokio::runtime::{Handle, RuntimeMetrics};
use tokio::task::JoinSet;
use tokio::time::Instant;

use super::{gauge, Attributes, Metric};
use crate::read_process_rss_bytes_async;

pub static EVENT_LOOP_LAG: Metric = gauge(
    "process.runtime.nodejs.eventloop.lag",
    "ms",
    &["quantile"],
    "How late the process ran what was due: mean, p99 and max over the last minute.",
);
pub static EVENT_LOOP_UTILIZATION: Metric = gauge(
    "process.runtime.nodejs.eventloop.utilization",
    "1",
    &[],
    "Share of the last minute the process's worker threads were busy, from 0 to 1.",
);
pub static CPU_UTILIZATION: Metric = gauge(
    "process.runtime.nodejs.cpu.utilization",
    "1",
    &[],
    "Share of one CPU core the process used over the last minute, above 1 on several cores.",
);
pub static MEMORY_RSS: Metric = gauge(
    "process.runtime.nodejs.memory.rss",
    "By",
    &[],
    "Resident set size: all the memory the process holds.",
);
pub static UPTIME: Metric = gauge(
    "process.runtime.nodejs.uptime",
    "s",
    &[],
    "Time elapsed since the process started.",
);

/// Every metric of the page's processes table, in its order.
#[cfg(any(test, feature = "testing"))]
pub static ALL: [&Metric; 5] = [
    &EVENT_LOOP_LAG,
    &EVENT_LOOP_UTILIZATION,
    &CPU_UTILIZATION,
    &MEMORY_RSS,
    &UPTIME,
];

/// How long ago what is told of may be.
const TOLD_OF: Duration = Duration::from_secs(60);
/// How often it wakes to see how late it is, as Node's monitorEventLoopDelay did.
const WAKES_EVERY: Duration = Duration::from_millis(20);
/// How much later than due is no more than usual (`EVENT_LOOP_STALL_MS`).
const USUALLY_LATE: Duration = Duration::from_millis(20);
/// How often what the process used is noted.
const NOTES_USE_EVERY: Duration = Duration::from_secs(5);

/// When this process started, or was first asked.
static STARTED: LazyLock<Instant> = LazyLock::new(Instant::now);

/// When it woke last, and how late, while it is measured.
static LAST_WAKE: Mutex<Option<(Instant, Duration)>> = Mutex::new(None);

/// Notes that this process starts now.
pub(crate) fn starts_now() {
    LazyLock::force(&STARTED);
}

/// The CPU time this process used, in all its threads. `None` on Windows.
fn cpu_time() -> Option<Duration> {
    #[cfg(unix)]
    {
        let used = rustix::time::clock_gettime(rustix::time::ClockId::ProcessCPUTime);
        Some(Duration::new(
            u64::try_from(used.tv_sec).ok()?,
            u32::try_from(used.tv_nsec).ok()?,
        ))
    }
    #[cfg(not(unix))]
    {
        None
    }
}

/// How long the worker threads of `runtime` were busy, together.
fn busy_time(runtime: &RuntimeMetrics) -> Duration {
    (0..runtime.num_workers())
        .map(|worker| runtime.worker_total_busy_duration(worker))
        .sum()
}

/// What the process had used by one moment.
#[derive(Debug, Clone, Copy)]
struct Used {
    at: Instant,
    cpu: Option<Duration>,
    busy: Duration,
}

impl Used {
    fn now(runtime: &RuntimeMetrics) -> Self {
        Self {
            at: Instant::now(),
            cpu: cpu_time(),
            busy: busy_time(runtime),
        }
    }
}

/// What was noted over the last minute.
#[derive(Debug, Default)]
struct Noted {
    /// How late it woke each time, and when.
    late: VecDeque<(Instant, Duration)>,
    /// What the process had used. The first is a minute old, or from the start.
    used: VecDeque<Used>,
    memory_bytes: u64,
}

impl Noted {
    fn woke(&mut self, at: Instant, late: Duration) {
        self.late.push_back((at, late));
        while self
            .late
            .front()
            .is_some_and(|(then, _)| at.saturating_duration_since(*then) > TOLD_OF)
        {
            self.late.pop_front();
        }
    }

    fn uses(&mut self, now: Used, memory_bytes: u64) {
        self.memory_bytes = memory_bytes;
        self.used.push_back(now);
        while self
            .used
            .get(1)
            .is_some_and(|second| now.at.saturating_duration_since(second.at) >= TOLD_OF)
        {
            self.used.pop_front();
        }
    }

    /// How late it woke: the mean, the 99th percentile and the longest, in ms.
    fn lateness(&self) -> Vec<(f64, Attributes)> {
        let mut late: Vec<Duration> = self.late.iter().map(|(_, late)| *late).collect();
        late.sort_unstable();
        let (Some(longest), Ok(wakes)) = (late.last(), u32::try_from(late.len())) else {
            return Vec::new();
        };
        let mean = late.iter().sum::<Duration>() / wakes;
        let p99 = late
            .get((late.len() * 99).div_ceil(100) - 1)
            .unwrap_or(longest);
        [("mean", &mean), ("p99", p99), ("max", longest)]
            .into_iter()
            .map(|(quantile, late)| {
                (
                    late.as_secs_f64() * 1000.0,
                    vec![("quantile".to_string(), quantile.to_string())],
                )
            })
            .collect()
    }

    /// The share of the time since the first note that went by in what `of` tells of.
    fn share(&self, now: Used, of: impl Fn(Used) -> Option<Duration>) -> Option<f64> {
        let first = *self.used.front()?;
        let took = of(now)?.saturating_sub(of(first)?);
        let since = now.at.saturating_duration_since(first.at);
        (!since.is_zero()).then_some(took.as_secs_f64() / since.as_secs_f64())
    }
}

/// Measures this process for the metrics of this module, until what it answers is dropped. A
/// later call takes the place of an earlier one.
#[must_use = "it measures until this is dropped"]
pub fn measure() -> JoinSet<()> {
    starts_now();
    let mut measuring = JoinSet::new();
    measuring.spawn(note_and_tell());
    measuring
}

/// Forgets the last wake once nobody measures the process any more.
struct Measuring;

impl Drop for Measuring {
    fn drop(&mut self) {
        *LAST_WAKE.lock() = None;
    }
}

/// For how long this process was held up right before now, if it was: what others answered it
/// meanwhile, it reads only now.
pub(crate) fn held_up_before_now() -> Option<Duration> {
    let (woke, late) = (*LAST_WAKE.lock())?;
    held_up(Instant::now().saturating_duration_since(woke), late)
}

/// As [`held_up_before_now`], when it last woke `since` ago and was `late` then: it is overdue to
/// wake again, or has only just woken.
fn held_up(since: Duration, late: Duration) -> Option<Duration> {
    let held_up = since.checked_sub(WAKES_EVERY).unwrap_or(late);
    (held_up > USUALLY_LATE).then_some(held_up)
}

async fn note_and_tell() {
    let _measuring = Measuring;
    let runtime = Handle::current().metrics();
    let noted = Arc::new(Mutex::new(Noted::default()));
    let memory_bytes = read_process_rss_bytes_async().await;
    noted.lock().uses(Used::now(&runtime), memory_bytes);
    tell_of(&noted, &runtime);

    let mut next_note = Instant::now() + NOTES_USE_EVERY;
    loop {
        let due = Instant::now() + WAKES_EVERY;
        tokio::time::sleep_until(due).await;
        let now = Instant::now();
        let late = now.saturating_duration_since(due);
        noted.lock().woke(now, late);
        *LAST_WAKE.lock() = Some((now, late));
        if now >= next_note {
            next_note = now + NOTES_USE_EVERY;
            // It is due to wake again only once this is read.
            *LAST_WAKE.lock() = None;
            let memory_bytes = read_process_rss_bytes_async().await;
            noted.lock().uses(Used::now(&runtime), memory_bytes);
        }
    }
}

/// Has the gauges read what `noted` holds.
fn tell_of(noted: &Arc<Mutex<Noted>>, runtime: &RuntimeMetrics) {
    let one = |value: Option<f64>| value.map_or_else(Vec::new, |value| vec![(value, Vec::new())]);

    let late = Arc::clone(noted);
    EVENT_LOOP_LAG.observe(move || late.lock().lateness());
    let (busy, workers) = (Arc::clone(noted), runtime.clone());
    EVENT_LOOP_UTILIZATION.observe(move || {
        let share = busy
            .lock()
            .share(Used::now(&workers), |used| Some(used.busy));
        // A worker's busy time is added up as it ends, so a long one may lie outside the minute.
        one(share.map(|share| (share / workers.num_workers() as f64).min(1.0)))
    });
    let (cpu, workers) = (Arc::clone(noted), runtime.clone());
    CPU_UTILIZATION.observe(move || one(cpu.lock().share(Used::now(&workers), |used| used.cpu)));
    let memory = Arc::clone(noted);
    MEMORY_RSS.observe(move || {
        let bytes = memory.lock().memory_bytes;
        one((bytes > 0).then_some(bytes as f64))
    });
    UPTIME.observe(move || one(Some(STARTED.elapsed().as_secs_f64())));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn told(metric: &'static Metric, quantile: Option<&str>) -> Option<f64> {
        metric
            .read_now()
            .into_iter()
            .find(|(_, attributes)| attributes.first().map(|(_, value)| value.as_str()) == quantile)
            .map(|(value, _)| value)
    }

    // One worker, so that whatever holds it up holds everything up.
    #[tokio::test(flavor = "current_thread")]
    async fn a_process_that_is_held_up_shows_it() {
        let measuring = measure();
        let give_up = Instant::now() + Duration::from_secs(20);
        while LAST_WAKE.lock().is_none() && Instant::now() < give_up {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let before = cpu_time().unwrap_or_default();
        let held_since = Instant::now();
        while held_since.elapsed() < Duration::from_millis(400)
            || cpu_time().unwrap_or_default() < before + Duration::from_millis(100)
        {
            std::hint::spin_loop();
        }
        let held_up = held_up_before_now().unwrap_or_default();
        assert!(held_up >= Duration::from_millis(350), "{held_up:?}");
        tokio::time::sleep(Duration::from_millis(60)).await;

        let late = |quantile| told(&EVENT_LOOP_LAG, Some(quantile)).unwrap_or_default();
        assert!(late("max") >= 350.0, "{}", late("max"));
        assert!(late("max") >= late("p99") && late("p99") >= late("mean"));
        assert!(late("mean") > 0.0);
        let busy = told(&EVENT_LOOP_UTILIZATION, None).unwrap_or_default();
        assert!(busy > 0.0 && busy <= 1.0, "{busy}");
        assert!(told(&CPU_UTILIZATION, None).unwrap_or_default() > 0.0);
        assert!(told(&MEMORY_RSS, None).unwrap_or_default() > 1_000_000.0);
        assert!(told(&UPTIME, None).unwrap_or_default() >= 0.4);

        // As it is sent and as it is scraped.
        let sent = crate::app_metrics::otlp_metrics(std::time::SystemTime::now());
        let scraped = crate::app_metrics::prometheus_text();
        for metric in ALL {
            assert!(
                sent.iter().any(|entry| entry["name"] == metric.name),
                "{}",
                metric.name
            );
            let name = metric.name.replace('.', "_");
            assert!(
                scraped.contains(&format!("\n# TYPE {name} gauge\n{name}")),
                "{name}: {scraped}"
            );
        }
        assert!(scraped.contains("\nprocess_runtime_nodejs_eventloop_lag{quantile=\"p99\"} "));

        // Nobody knows of a process that is no longer measured.
        drop(measuring);
        while LAST_WAKE.lock().is_some() && Instant::now() < give_up {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(*LAST_WAKE.lock(), None);
    }

    #[test]
    fn it_is_held_up_while_its_next_wake_is_overdue_and_just_after_a_late_one() {
        let ms = Duration::from_millis;
        for (since, late, held) in [
            (5, 1, None),
            (35, 1, None),
            (420, 1, Some(ms(400))),
            (2, 400, Some(ms(400))),
            (30, 400, None),
        ] {
            assert_eq!(held_up(ms(since), ms(late)), held, "{since} {late}");
        }
    }

    #[test]
    fn what_is_told_is_of_the_last_minute() {
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let mut noted = Noted::default();
        assert!(noted.lateness().is_empty());

        noted.woke(at(0), Duration::from_secs(9));
        for late_ms in 1..=200 {
            noted.woke(at(61), Duration::from_millis(late_ms));
        }
        let lateness: Vec<f64> = noted
            .lateness()
            .into_iter()
            .map(|(late, _)| (late * 10.0).round() / 10.0)
            .collect();
        assert_eq!(lateness, [100.5, 198.0, 200.0]);

        // A core's worth of work for half a minute, and none since.
        let used = |seconds, cpu_seconds| Used {
            at: at(seconds),
            cpu: Some(Duration::from_secs(cpu_seconds)),
            busy: Duration::ZERO,
        };
        let cpu = |noted: &Noted, now| noted.share(now, |used| used.cpu);
        assert_eq!(cpu(&noted, used(0, 0)), None);
        noted.uses(used(0, 0), 1);
        noted.uses(used(30, 30), 1);
        assert_eq!(cpu(&noted, used(40, 30)), Some(0.75));
        noted.uses(used(60, 30), 1);
        assert_eq!(cpu(&noted, used(60, 30)), Some(0.5));
        noted.uses(used(90, 30), 1);
        assert_eq!(cpu(&noted, used(90, 30)), Some(0.0));
    }
}
