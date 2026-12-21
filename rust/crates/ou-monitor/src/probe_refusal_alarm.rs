//! An App replica that answers most probe requests busy for minutes on end (Node's
//! `ProbeSchedulingRefusalAlarm`, OneUptime issues #11321, #11322 and #11323).
//!
//! A request answered busy now and then is the probe scheduling limit doing its job:
//! what it would have handed out stays due for the probe's next request. But a replica
//! whose limit lost its slots answers every request busy, and every probe falls behind.
//! So each lane of a replica counts, minute by minute of the clock, the requests it gave
//! a slot and the ones it answered busy. A refusing minute is one in which it refused at
//! least [`REFUSAL_ALARM_SHARE`] of them, and at least [`REFUSAL_ALARM_MIN_REFUSED`].
//! Refusing minutes in a row that have lasted [`REFUSAL_ALARM_AFTER_MS`] raise the alarm
//! (an error line), raised again every [`REFUSAL_ALARM_EVERY_MS`] while they go on. A
//! minute that is not refusing ends the run, and so does a whole minute in which no probe
//! asked. A run that raised the alarm says once that it is over.
//!
//! Each lane also keeps its episode: from the first request refused by a run that raised
//! the alarm, through every run that raises it again within [`REFUSAL_EPISODE_QUIET_MS`]
//! of the last one's end, with the requests asked and refused and how many probes it
//! refused, each once. The view this replica writes to Valkey carries the episodes, and a
//! probe's page reads them there: it then says OneUptime is not handing the probe its
//! work, rather than telling its owner to resize it.
//!
//! It judges a minute once the next request comes, so nothing runs on a timer, and its
//! clock is handed in.

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// At least this share of a minute's requests refused: a refusing minute.
pub const REFUSAL_ALARM_SHARE: f64 = 0.5;
/// And at least this many of them.
pub const REFUSAL_ALARM_MIN_REFUSED: u64 = 3;
/// Refusing minutes in a row for this long: the alarm.
pub const REFUSAL_ALARM_AFTER_MS: i64 = 3 * 60 * 1000;
/// Raised again this often while the run goes on.
pub const REFUSAL_ALARM_EVERY_MS: i64 = 5 * 60 * 1000;
/// The most probes an episode, or a minute, counts by id.
pub const REFUSAL_EPISODE_MAX_PROBES: usize = 10_000;
/// A raised run whose latest refusing minute ended this long ago, with no request since
/// closing the minute after it, refuses no more.
pub const REFUSING_NOW_WITHIN_MS: i64 = 2 * 60 * 1000;
/// A replica that refuses again within this long of its last refusing minute is in the
/// same episode (`REFUSAL_EPISODE_QUIET_MS`).
pub const REFUSAL_EPISODE_QUIET_MS: i64 = 30 * 60 * 1000;
/// The alarm's name, as its log lines carry it (`ProbeAlarm.SchedulingRefused`).
pub const PROBE_SCHEDULING_REFUSED_ALARM: &str = "probe-scheduling-refused";

const MINUTE_MS: i64 = 60 * 1000;

/// What became of a request of a lane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchedulingOutcome {
    /// It was given a slot.
    Granted,
    /// It was answered busy.
    Refused,
}

/// What a closed minute said of the alarm.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefusalNoticeKind {
    /// Raised, or raised again.
    Raised,
    /// The run that raised it is over.
    Over,
}

/// The alarm raised, or over (`RefusalAlarmNotice`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefusalNotice {
    pub kind: RefusalNoticeKind,
    pub lane: String,
    /// The first request the run refused, in ms since the epoch.
    pub since_ms: i64,
    /// The end of the run's latest refusing minute.
    pub until_ms: i64,
    /// The requests of the run's minutes, and how many of them were refused.
    pub asked: u64,
    pub refused: u64,
}

/// Where a lane's episode stands, as the view this replica writes to Valkey says it
/// (`ProbeSchedulingRefusalEpisodeSnapshot`): times in ms since the epoch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RefusalEpisode {
    pub lane: String,
    /// The first request the episode refused.
    pub since: i64,
    /// The end of its latest refusing minute.
    pub last_refusing_at: i64,
    /// A run that raised the alarm still goes on.
    pub is_refusing_now: bool,
    /// The requests of its runs that raised the alarm, and how many were refused.
    pub asked: u64,
    pub refused: u64,
    /// The probes it refused, each once, up to [`REFUSAL_EPISODE_MAX_PROBES`].
    pub probes: u64,
}

/// One minute of the clock's requests in a lane.
#[derive(Debug, Default)]
struct LaneMinute {
    minute: i64,
    granted: u64,
    refused: u64,
    first_refused_at: Option<i64>,
    refused_probes: HashSet<String>,
}

/// Refusing minutes in a row.
#[derive(Debug, Default)]
struct RefusingRun {
    since: i64,
    until: i64,
    asked: u64,
    refused: u64,
    raised_at: Option<i64>,
    probes: HashSet<String>,
}

/// Runs that raised the alarm, each within the quiet time of the one before.
#[derive(Debug, Default)]
struct Episode {
    since: i64,
    last_refusing_at: i64,
    asked: u64,
    refused: u64,
    probes: HashSet<String>,
}

fn add_probes(to: &mut HashSet<String>, from: &HashSet<String>) {
    for probe in from {
        if to.len() >= REFUSAL_EPISODE_MAX_PROBES {
            return;
        }
        to.insert(probe.clone());
    }
}

/// The order the episodes are told in: the work lane first.
fn lane_priority(lane: &str) -> u8 {
    match lane {
        "work" => 0,
        "monitor-list" => 1,
        "network-devices" => 2,
        _ => 3,
    }
}

/// Each lane's minutes, refusing runs and episodes.
#[derive(Debug, Default)]
pub struct ProbeSchedulingRefusalAlarm {
    minutes: HashMap<String, LaneMinute>,
    runs: HashMap<String, RefusingRun>,
    episodes: HashMap<String, Episode>,
}

impl ProbeSchedulingRefusalAlarm {
    /// A request of `lane`, of the probe `probe_key`, was given a slot or answered busy
    /// at `now_ms`. Whatever it says of the minute it closed - the alarm raised, or over -
    /// is handed back to be said.
    pub fn record(
        &mut self,
        lane: &str,
        outcome: SchedulingOutcome,
        probe_key: Option<&str>,
        now_ms: i64,
    ) -> Vec<RefusalNotice> {
        let minute = now_ms.div_euclid(MINUTE_MS);
        let mut notices = Vec::new();
        if self
            .minutes
            .get(lane)
            .is_some_and(|current| current.minute != minute)
        {
            if let Some(closed) = self.minutes.remove(lane) {
                notices = self.close(lane, &closed, minute, now_ms);
            }
        }
        let current = self
            .minutes
            .entry(lane.to_string())
            .or_insert_with(|| LaneMinute {
                minute,
                ..LaneMinute::default()
            });
        match outcome {
            SchedulingOutcome::Refused => {
                current.refused += 1;
                current.first_refused_at.get_or_insert(now_ms);
                if let Some(key) = probe_key.filter(|key| !key.is_empty()) {
                    if current.refused_probes.len() < REFUSAL_EPISODE_MAX_PROBES {
                        current.refused_probes.insert(key.to_string());
                    }
                }
            }
            SchedulingOutcome::Granted => current.granted += 1,
        }
        notices
    }

    /// Each lane's episode at `now_ms`, the work lane first: while a run that raised the
    /// alarm goes on, and for [`REFUSAL_EPISODE_QUIET_MS`] after its latest refusing
    /// minute. One whose quiet time has passed is forgotten.
    pub fn episodes(&mut self, now_ms: i64) -> Vec<RefusalEpisode> {
        let mut told = Vec::new();
        let mut forgotten = Vec::new();
        for (lane, episode) in &self.episodes {
            let is_refusing_now = self.runs.get(lane).is_some_and(|run| {
                run.raised_at.is_some() && now_ms - run.until < REFUSING_NOW_WITHIN_MS
            });
            if !is_refusing_now && now_ms - episode.last_refusing_at >= REFUSAL_EPISODE_QUIET_MS {
                forgotten.push(lane.clone());
                continue;
            }
            told.push(RefusalEpisode {
                lane: lane.clone(),
                since: episode.since,
                last_refusing_at: episode.last_refusing_at,
                is_refusing_now,
                asked: episode.asked,
                refused: episode.refused,
                probes: episode.probes.len() as u64,
            });
        }
        for lane in forgotten {
            self.episodes.remove(&lane);
        }
        told.sort_by_key(|episode| lane_priority(&episode.lane));
        told
    }

    /// A run raised the alarm for the first time: it joins its lane's episode when it
    /// began within the quiet time of that episode's latest refusing minute, and starts
    /// one otherwise, with all it counted so far.
    fn join_episode(&mut self, lane: &str) {
        let Some(run) = self.runs.get(lane) else {
            return;
        };
        let is_new = self
            .episodes
            .get(lane)
            .is_none_or(|episode| run.since - episode.last_refusing_at >= REFUSAL_EPISODE_QUIET_MS);
        if is_new {
            self.episodes.insert(
                lane.to_string(),
                Episode {
                    since: run.since,
                    last_refusing_at: run.until,
                    ..Episode::default()
                },
            );
        }
        if let Some(episode) = self.episodes.get_mut(lane) {
            episode.asked += run.asked;
            episode.refused += run.refused;
            episode.last_refusing_at = episode.last_refusing_at.max(run.until);
            add_probes(&mut episode.probes, &run.probes);
        }
    }

    /// The lane's minute `closed` is over: the next request came in `next_minute`.
    fn close(
        &mut self,
        lane: &str,
        closed: &LaneMinute,
        next_minute: i64,
        now_ms: i64,
    ) -> Vec<RefusalNotice> {
        let mut notices = Vec::new();
        let asked = closed.granted + closed.refused;
        let is_refusing = closed.refused >= REFUSAL_ALARM_MIN_REFUSED
            && closed.refused as f64 >= asked as f64 * REFUSAL_ALARM_SHARE;
        if !is_refusing {
            self.end(lane, &mut notices);
            return notices;
        }
        let run = self
            .runs
            .entry(lane.to_string())
            .or_insert_with(|| RefusingRun {
                since: closed.first_refused_at.unwrap_or(closed.minute * MINUTE_MS),
                ..RefusingRun::default()
            });
        run.asked += asked;
        run.refused += closed.refused;
        run.until = (closed.minute + 1) * MINUTE_MS;
        add_probes(&mut run.probes, &closed.refused_probes);
        let was_raised = run.raised_at.is_some();
        if run.until - run.since >= REFUSAL_ALARM_AFTER_MS
            && run
                .raised_at
                .is_none_or(|raised| now_ms - raised >= REFUSAL_ALARM_EVERY_MS)
        {
            run.raised_at = Some(now_ms);
            notices.push(notice(RefusalNoticeKind::Raised, lane, run));
        }
        let is_raised = run.raised_at.is_some();
        let until = run.until;
        match self.episodes.get_mut(lane) {
            Some(episode) if was_raised => {
                episode.asked += asked;
                episode.refused += closed.refused;
                episode.last_refusing_at = until;
                add_probes(&mut episode.probes, &closed.refused_probes);
            }
            // Raised now, or raised long ago with its episode since forgotten.
            _ if is_raised => self.join_episode(lane),
            _ => {}
        }
        // A whole minute in which no probe asked: nothing was refused then.
        if next_minute > closed.minute + 1 {
            self.end(lane, &mut notices);
        }
        notices
    }

    fn end(&mut self, lane: &str, notices: &mut Vec<RefusalNotice>) {
        if let Some(run) = self.runs.remove(lane) {
            if run.raised_at.is_some() {
                notices.push(notice(RefusalNoticeKind::Over, lane, &run));
            }
        }
    }
}

fn notice(kind: RefusalNoticeKind, lane: &str, run: &RefusingRun) -> RefusalNotice {
    RefusalNotice {
        kind,
        lane: lane.to_string(),
        since_ms: run.since,
        until_ms: run.until,
        asked: run.asked,
        refused: run.refused,
    }
}

/// The lane's name in words.
fn lane_in_words(lane: &str) -> &'static str {
    match lane {
        "work" => "work",
        "monitor-list" => "monitor list",
        "network-devices" => "network device list",
        _ => "monitor test",
    }
}

/// What the probes go without while a lane refuses them.
fn what_waits(lane: &str) -> &'static str {
    match lane {
        "work" => "so the probes that ask it are refused most of the monitors and other work they ask for, and their checks wait past their time",
        "monitor-list" => "so the probes that ask it are refused most of the monitors they ask for, and their checks wait past their time",
        "network-devices" => "so the probes that ask it are refused most of the network devices they ask for, and their device polls wait past their time",
        _ => "so the Test Monitor runs people asked for wait for a probe",
    }
}

fn iso(ms: i64) -> String {
    chrono::DateTime::<chrono::Utc>::from_timestamp_millis(ms)
        .map(|at| at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
        .unwrap_or_default()
}

/// The alarm's words (`getRefusalAlarmText`), with the lane as the limiter holds it now:
/// its requests running, those waiting for a slot, and its slots.
pub fn refusal_alarm_text(
    notice: &RefusalNotice,
    running: u64,
    waiting: u64,
    slots: u64,
) -> String {
    let minutes = ((notice.until_ms - notice.since_ms) as f64 / MINUTE_MS as f64)
        .round()
        .max(1.0);
    let name = lane_in_words(&notice.lane);
    match notice.kind {
        RefusalNoticeKind::Over => format!(
            "this App replica hands out probe work again in its {name} lane. It had answered {} of {} probe requests busy there from {} to {} ({minutes} min).",
            notice.refused,
            notice.asked,
            iso(notice.since_ms),
            iso(notice.until_ms)
        ),
        RefusalNoticeKind::Raised => format!(
            "this App replica has answered {} of {} probe requests busy in its {name} lane since {} ({minutes} min), {}. Now {running} requests are running and {waiting} waiting for its {slots} slots. /metrics/probe-scheduling shows how every App replica hands out probe work.",
            notice.refused,
            notice.asked,
            iso(notice.since_ms),
            what_waits(&notice.lane)
        ),
    }
}

/// Says a notice as Node's `ProbeAlarmLog` does: an error line when the alarm is raised,
/// a warning when it is over, each naming the alarm.
pub fn log_refusal_notice(notice: &RefusalNotice, running: u64, waiting: u64, slots: u64) {
    let text = refusal_alarm_text(notice, running, waiting, slots);
    match notice.kind {
        RefusalNoticeKind::Raised => tracing::error!(
            oneuptime.probe.alarm = PROBE_SCHEDULING_REFUSED_ALARM,
            "Probe alarm: {text}"
        ),
        RefusalNoticeKind::Over => tracing::warn!(
            oneuptime.probe.alarm = PROBE_SCHEDULING_REFUSED_ALARM,
            "Probe alarm over: {text}"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const START: i64 = 1_800_000_000_000;

    /// `refused` of `asked` requests of one minute, from `start` on.
    fn minute(
        alarm: &mut ProbeSchedulingRefusalAlarm,
        start: i64,
        asked: u64,
        refused: u64,
        probe: &str,
    ) -> Vec<RefusalNotice> {
        let mut notices = Vec::new();
        for n in 0..asked {
            let outcome = if n < refused {
                SchedulingOutcome::Refused
            } else {
                SchedulingOutcome::Granted
            };
            let at = start + i64::try_from(n).unwrap_or(0) * 100;
            notices.extend(alarm.record("work", outcome, Some(probe), at));
        }
        notices
    }

    #[test]
    fn three_refusing_minutes_raise_the_alarm_and_an_episode_the_page_reads() {
        let mut alarm = ProbeSchedulingRefusalAlarm::default();
        let mut notices = Vec::new();
        for m in 0..4 {
            notices.extend(minute(&mut alarm, START + m * MINUTE_MS, 10, 8, "probe-a"));
        }
        // The fourth minute closed the third: three minutes in a row, raised.
        let raised: Vec<_> = notices
            .iter()
            .filter(|notice| notice.kind == RefusalNoticeKind::Raised)
            .collect();
        assert_eq!(raised.len(), 1, "{notices:?}");
        assert_eq!(raised[0].since_ms, START);
        assert_eq!(raised[0].asked, 30);
        assert_eq!(raised[0].refused, 24);
        let episodes = alarm.episodes(START + 4 * MINUTE_MS);
        assert_eq!(episodes.len(), 1);
        let episode = &episodes[0];
        assert_eq!(episode.lane, "work");
        assert_eq!(episode.since, START);
        assert!(episode.is_refusing_now);
        assert_eq!(episode.probes, 1);
        // Quiet for the quiet time: forgotten.
        assert!(alarm
            .episodes(START + 3 * MINUTE_MS + REFUSAL_EPISODE_QUIET_MS + MINUTE_MS)
            .is_empty());
    }

    #[test]
    fn a_busy_minute_now_and_then_raises_nothing_and_a_good_minute_ends_the_run() {
        let mut alarm = ProbeSchedulingRefusalAlarm::default();
        let mut notices = minute(&mut alarm, START, 10, 2, "p");
        notices.extend(minute(&mut alarm, START + MINUTE_MS, 10, 1, "p"));
        notices.extend(minute(&mut alarm, START + 2 * MINUTE_MS, 1, 0, "p"));
        assert!(notices.is_empty());
        assert!(alarm.episodes(START + 3 * MINUTE_MS).is_empty());

        // Raised, then a minute handing out most of the work: over.
        let mut alarm = ProbeSchedulingRefusalAlarm::default();
        let mut notices = Vec::new();
        for m in 0..4 {
            notices.extend(minute(&mut alarm, START + m * MINUTE_MS, 6, 6, "p"));
        }
        notices.extend(minute(&mut alarm, START + 4 * MINUTE_MS, 10, 1, "p"));
        notices.extend(minute(&mut alarm, START + 5 * MINUTE_MS, 1, 0, "p"));
        assert_eq!(
            notices.iter().map(|notice| notice.kind).collect::<Vec<_>>(),
            vec![RefusalNoticeKind::Raised, RefusalNoticeKind::Over]
        );
        let episodes = alarm.episodes(START + 6 * MINUTE_MS);
        assert_eq!(episodes.len(), 1);
        assert!(!episodes[0].is_refusing_now);
    }

    #[test]
    fn the_alarm_says_what_waits_and_since_when() {
        let notice = RefusalNotice {
            kind: RefusalNoticeKind::Raised,
            lane: "monitor-list".to_string(),
            since_ms: START,
            until_ms: START + 3 * MINUTE_MS,
            asked: 30,
            refused: 27,
        };
        let text = refusal_alarm_text(&notice, 32, 7, 32);
        assert!(
            text.starts_with("this App replica has answered 27 of 30 probe requests busy in its monitor list lane since 2027-01-15T08:00:00.000Z (3 min)"),
            "{text}"
        );
        assert!(text.contains("Now 32 requests are running and 7 waiting for its 32 slots."));

        // Exercise lane_priority and alarm text across all lanes + log_refusal_notice
        assert!(lane_priority("work") < lane_priority("monitor-tests"));
        let _ = lane_priority("network-devices");
        let _ = lane_priority("other");
        for lane in ["network-devices", "monitor-tests"] {
            let n = RefusalNotice {
                kind: RefusalNoticeKind::Raised,
                lane: lane.to_string(),
                since_ms: START,
                until_ms: START + 3 * MINUTE_MS,
                asked: 20,
                refused: 18,
            };
            let t = refusal_alarm_text(&n, 16, 4, 16);
            assert!(!t.is_empty());
            log_refusal_notice(&n, 16, 4, 16);
        }
    }
}
