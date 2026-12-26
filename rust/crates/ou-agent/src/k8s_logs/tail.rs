//! Reads the log of one container, run after run, as `kubectl logs -f` does.
//!
//! A read ends when the container does, when the connection breaks, or when an API server is
//! replaced. The next one goes on after the last line, so that each line is taken once.

use super::api::{ApiError, KubernetesApi, ReadSince};
use super::lines::{parse_timestamped_line, BoundedLineSplitter, K8sLogEntry, LogSource};
use super::pods::{Run, Runs};
use super::shipper::{Queue, Standing};
use super::{stopping, K8sLogsConfig, Pace};
use crate::severity::{
    derive_severity, should_drop_by_min_severity, LogStreamKind, MultilineRecombiner,
};
use crate::trust::told;
use chrono::Utc;
use reqwest::{Response, StatusCode};
use std::collections::VecDeque;
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::{sleep_until, Instant};
use tracing::{debug, warn};

const NANOS_PER_SECOND: i64 = 1_000_000_000;

/// How far a node's clock may be from the tailer's. A run that ended that much earlier than
/// logs are read is still asked for; what is too old in it, the node leaves out itself.
const CLOCKS_APART: Duration = Duration::from_secs(300);

/// How often the log of the run before the newest one is tried.
const EARLIER_RUN_TRIES: u32 = 5;

/// What all readers share.
#[derive(Debug)]
pub(super) struct Tools {
    pub(super) api: Arc<KubernetesApi>,
    pub(super) cfg: Arc<K8sLogsConfig>,
    pub(super) queue: Queue,
    pub(super) standing: Arc<Standing>,
    pub(super) pace: Pace,
}

/// Why a container's log is read no further.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Over {
    /// The pod is gone.
    Gone,
    /// Its logs are not wanted any more.
    Unwanted,
    /// The tailer stops.
    Stopping,
}

/// How it stands with a container, as the watch of the pods tells.
#[derive(Debug, Clone)]
pub(super) struct ContainerView {
    pub(super) source: Arc<LogSource>,
    pub(super) runs: Runs,
    pub(super) over: Option<Over>,
}

/// From when on logs are read.
#[derive(Debug, Clone, Copy)]
pub(super) struct Since {
    now: Instant,
    before: Duration,
}

impl Since {
    /// That much before this moment.
    pub(super) fn before_now(before: Duration) -> Self {
        Self {
            now: Instant::now(),
            before,
        }
    }

    /// How many seconds ago that is, rounded up; the API takes no less than one.
    fn seconds(&self) -> u64 {
        let ago = self.before + self.now.elapsed();
        (ago.as_secs() + u64::from(ago.subsec_nanos() > 0)).max(1)
    }

    /// Whether a run that has ended may have written anything since then.
    pub(super) fn reaches(&self, run: &Run) -> bool {
        run.ended_at.is_none_or(|ended_at| {
            let ago = Utc::now().signed_duration_since(ended_at);
            ago.to_std().unwrap_or_default() <= Duration::from_secs(self.seconds()) + CLOCKS_APART
        })
    }
}

/// How far the container's log was read.
#[derive(Debug, Clone, Copy)]
struct Position {
    /// The time of the newest line.
    newest: i64,
    /// How many lines of that second were taken. The API takes whole seconds only, so a read
    /// that goes on there gives them once more.
    of_its_second: u64,
}

impl Position {
    fn second(&self) -> i64 {
        self.newest.div_euclid(NANOS_PER_SECOND)
    }

    /// The position after one more line.
    fn after(position: Option<Self>, nanos: i64) -> Self {
        let second = nanos.div_euclid(NANOS_PER_SECOND);
        match position {
            Some(at) if second < at.second() => at,
            Some(at) if second == at.second() => Self {
                newest: at.newest.max(nanos),
                of_its_second: at.of_its_second + 1,
            },
            _ => Self {
                newest: nanos,
                of_its_second: 1,
            },
        }
    }
}

/// The beginning of a read that goes on where an earlier one ended.
#[derive(Debug)]
struct Resumed {
    from: Option<Position>,
    /// How many lines of the position's second came again.
    again: u64,
    /// Whether the last line read is among them.
    follows_on: bool,
    /// Whether it has to be: else a line may be missing in between.
    must_follow_on: bool,
}

impl Resumed {
    /// Whether an earlier read took the line.
    fn has(&mut self, nanos: i64) -> bool {
        let Some(from) = self.from else {
            return false;
        };
        if nanos.div_euclid(NANOS_PER_SECOND) < from.second() {
            return true;
        }
        if nanos > from.newest || self.again == from.of_its_second {
            return false;
        }
        self.again += 1;
        self.follows_on |= nanos == from.newest;
        true
    }
}

/// A log that is being read.
struct OpenLog {
    response: Response,
    lines: BoundedLineSplitter,
    /// Lines that came and were not taken yet.
    came: VecDeque<String>,
    /// Until its first new line.
    resumed: Option<Resumed>,
    /// Whether the run it belongs to had ended before it was opened.
    is_complete: bool,
    /// How it ended, once all that came is taken.
    end: Option<ReadEnd>,
}

/// How a read ended.
#[derive(Debug)]
enum ReadEnd {
    /// The node closed the log after its last line.
    Closed,
    /// It broke off, or could not be opened.
    Broken(String),
    /// Nothing was added to it for a long while.
    Quiet,
    /// The node has no such log.
    NoLog(String),
    /// Its first new line does not follow the last line read.
    Elsewhere,
}

impl ReadEnd {
    /// What a node says instead of a log, in the place of one.
    fn said(words: String) -> Self {
        let is_gone = ["unable to retrieve container logs", "no such file"]
            .iter()
            .any(|gone| words.contains(gone));
        if is_gone {
            Self::NoLog(words)
        } else {
            Self::Broken(words)
        }
    }
}

impl From<ApiError> for ReadEnd {
    fn from(error: ApiError) -> Self {
        match error.status {
            Some(StatusCode::BAD_REQUEST | StatusCode::NOT_FOUND) => Self::NoLog(error.message),
            _ => Self::Broken(error.message),
        }
    }
}

/// The reader of one container's log.
#[derive(Debug)]
pub(super) struct Tail {
    tools: Arc<Tools>,
    view: watch::Receiver<ContainerView>,
    stop: watch::Receiver<bool>,
    since: Since,
    position: Option<Position>,
    /// How many lines were taken.
    taken: u64,
    /// The run that is read.
    reading: Option<Run>,
    /// The newest run that was read to its end.
    finished: Option<Run>,
    /// Whether this node puts the time before each line, as every kubelet does.
    has_times: bool,
    /// The record whose next lines may still come, with the time of its first one.
    record: MultilineRecombiner<i64>,
    /// When that record is sent as it is.
    send_record_at: Option<Instant>,
    /// What came after the last line's end when the log was closed.
    unfinished: Option<(i64, String)>,
}

impl Tail {
    pub(super) fn new(
        tools: Arc<Tools>,
        since: Since,
        view: watch::Receiver<ContainerView>,
        stop: watch::Receiver<bool>,
    ) -> Self {
        let cfg = &tools.cfg;
        Self {
            record: MultilineRecombiner::new(cfg.recombine_enabled, cfg.recombine_max_bytes),
            tools,
            view,
            stop,
            since,
            position: None,
            taken: 0,
            reading: None,
            finished: None,
            has_times: false,
            send_record_at: None,
            unfinished: None,
        }
    }

    /// Reads the container's log until its pod is gone or the tailer stops. Nothing is asked
    /// for before `open_at`.
    pub(super) async fn run(mut self, open_at: Instant) {
        let Err(over) = self.read_runs(open_at).await;
        if over == Over::Gone {
            // It will not come again as a whole line.
            if let Some((nanos, body)) = self.unfinished.take() {
                let _ = self.take(nanos, body).await;
            }
        }
        let _ = self.send_record().await;
    }

    async fn read_runs(&mut self, open_at: Instant) -> Result<Infallible, Over> {
        self.news_until(Some(open_at)).await?;
        let mut runs = self.view.borrow_and_update().runs.clone();
        let mut failures = 0;
        loop {
            let (run, earlier) = self.next_run(runs).await?;
            let taken_before = self.taken;
            let end = self.read_run(&run, earlier).await?;
            self.send_record().await?;
            let brought_lines = self.taken > taken_before;
            let is_read = match &end {
                // A node that was lost also closes the log: once more, until nothing new comes.
                ReadEnd::Closed => run.ended && !brought_lines,
                ReadEnd::NoLog(_) => run.ended,
                _ => false,
            };
            if is_read {
                debug!(source = ?self.source(), ?end, "read a container's run to its end");
                self.finished = Some(run);
                failures = 0;
                runs = Runs::default();
                continue;
            }
            failures = match end {
                ReadEnd::Quiet => 0,
                _ if brought_lines => 1,
                _ => failures + 1,
            };
            let mut pause = self.tools.pace.pause_after(failures);
            match end {
                ReadEnd::Quiet => pause = Duration::ZERO,
                ReadEnd::Closed if run.ended => pause = Duration::ZERO,
                ReadEnd::Closed | ReadEnd::Elsewhere => {}
                ReadEnd::Broken(why) | ReadEnd::NoLog(why) => self.note_failure(&why, failures),
            }
            runs = loop {
                self.news_until(Some(Instant::now() + pause)).await?;
                match self.ask_for_runs().await? {
                    Ok(runs) => break runs,
                    Err(why) => {
                        failures += 1;
                        self.note_failure(&why.message, failures);
                        pause = self.tools.pace.pause_after(failures);
                    }
                }
            };
        }
    }

    fn source(&self) -> Arc<LogSource> {
        self.view.borrow().source.clone()
    }

    fn note_failure(&self, why: &str, failures: u32) {
        if self.view.borrow().over.is_some() {
            return;
        }
        let source = self.source();
        let (namespace, pod, container) = (
            source.namespace.as_str(),
            source.pod_name.as_str(),
            source.container_name.as_str(),
        );
        let message = "reading a container's log failed; will retry";
        // Not one line a minute for each container of a node that is down.
        if failures % 10 == 1 {
            warn!(message, namespace, pod, container, failures, why);
        } else {
            debug!(message, namespace, pod, container, failures, why);
        }
    }

    /// Waits for `until`, or for news of the container.
    async fn news_until(&mut self, until: Option<Instant>) -> Result<(), Over> {
        if let Some(over) = self.view.borrow().over {
            return Err(over);
        }
        tokio::select! {
            () = stopping(&mut self.stop) => return Err(Over::Stopping),
            changed = self.view.changed() => changed.map_err(|_| Over::Stopping)?,
            () = sleep_until_some(until) => {}
        }
        self.view.borrow().over.map_or(Ok(()), Err)
    }

    /// The run to read next with the one before it: of `runs`, else of what the watch tells.
    async fn next_run(&mut self, mut runs: Runs) -> Result<(Run, Option<Run>), Over> {
        loop {
            let is_finished = |run: &Run| self.finished.as_ref().is_some_and(|done| done.is(run));
            if let Some(run) = runs.newest.take().filter(|run| !is_finished(run)) {
                return Ok((run, runs.earlier));
            }
            runs = self.view.borrow_and_update().runs.clone();
            if runs.newest.as_ref().is_none_or(is_finished) {
                self.news_until(None).await?;
            }
        }
    }

    /// Asks for the pod itself: the watch may be behind, and another pod of the same name, as
    /// a StatefulSet makes one, has another log.
    async fn ask_for_runs(&mut self) -> Result<Result<Runs, ApiError>, Over> {
        let source = self.source();
        let asked = self.tools.api.pod(&source.namespace, &source.pod_name);
        let answer = tokio::select! {
            () = stopping(&mut self.stop) => return Err(Over::Stopping),
            answer = asked => answer,
        };
        match answer {
            Ok(Some(pod)) if pod.pod_uid == source.pod_uid => {
                Ok(Ok(pod.runs_of(&source.container_name)))
            }
            Ok(_) => Err(Over::Gone),
            Err(error) => Ok(Err(error)),
        }
    }

    /// Reads on in the container's newest run, after what is left of the one before it.
    async fn read_run(&mut self, run: &Run, earlier: Option<Run>) -> Result<ReadEnd, Over> {
        let before = self.reading.replace(run.clone());
        let mut must_follow_on = before.is_some();
        if !before.as_ref().is_some_and(|before| before.is(run)) {
            // The run before this one ended while nobody read it, or before the first read.
            let is_unread = earlier.as_ref().is_some_and(|earlier| match &before {
                None => self.since.reaches(earlier),
                Some(_) => !self.finished.as_ref().is_some_and(|done| done.is(earlier)),
            });
            if is_unread {
                self.read_earlier_run().await?;
            }
            must_follow_on &= earlier.is_none();
        }
        let mut log = match self.open(false, run.ended, must_follow_on).await? {
            Ok(log) => log,
            Err(end) => return Ok(end),
        };
        let _followed = (!run.ended).then(|| self.tools.standing.followed());
        let end = self.read(&mut log, Some(run)).await?;
        if !matches!(end, ReadEnd::Elsewhere) {
            return Ok(end);
        }
        // The container was started again, or its log was rotated, before the pod said so.
        self.read_earlier_run().await?;
        log.resumed = None;
        self.read(&mut log, Some(run)).await
    }

    /// Reads what the run before the newest one wrote after the last line read.
    async fn read_earlier_run(&mut self) -> Result<(), Over> {
        for failures in 1..=EARLIER_RUN_TRIES {
            let end = match self.open(true, true, false).await? {
                Ok(mut log) => self.read(&mut log, None).await?,
                Err(end) => end,
            };
            self.send_record().await?;
            let ReadEnd::Broken(why) = end else {
                return Ok(());
            };
            self.note_failure(&why, failures);
            let until = Instant::now() + self.tools.pace.pause_after(failures);
            if self.news_until(Some(until)).await.is_err() {
                break;
            }
        }
        Ok(())
    }

    /// Opens the log of the newest run, or of the one before it, after the last line read.
    async fn open(
        &mut self,
        previous: bool,
        is_complete: bool,
        must_follow_on: bool,
    ) -> Result<Result<OpenLog, ReadEnd>, Over> {
        self.unfinished = None;
        let since = self
            .position
            .map_or(ReadSince::Seconds(self.since.seconds()), |at| {
                ReadSince::Time(at.second())
            });
        let source = self.source();
        let answer_within = self.tools.pace.log_opens_within;
        let api = &self.tools.api;
        let asked = api.log(&source, previous, !is_complete, since, answer_within);
        let answer = tokio::select! {
            () = stopping(&mut self.stop) => return Err(Over::Stopping),
            answer = asked => answer,
        };
        Ok(answer.map_err(ReadEnd::from).map(|response| OpenLog {
            response,
            lines: BoundedLineSplitter::new(self.tools.cfg.max_line_bytes()),
            came: VecDeque::new(),
            resumed: Some(Resumed {
                from: self.position,
                again: 0,
                follows_on: false,
                must_follow_on,
            }),
            is_complete,
            end: None,
        }))
    }

    /// Takes the lines of an open log until it ends. `run` is the run it belongs to while more
    /// may be added to it.
    async fn read(&mut self, log: &mut OpenLog, run: Option<&Run>) -> Result<ReadEnd, Over> {
        let pace = self.tools.pace;
        let mut is_ending = log.is_complete;
        let mut hears_news = true;
        let mut heard_at = Instant::now();
        loop {
            while let Some(line) = log.came.pop_front() {
                if !self.take_line(log, line).await? {
                    return Ok(ReadEnd::Elsewhere);
                }
                heard_at = Instant::now();
            }
            if let Some(end) = log.end.take() {
                return Ok(end);
            }
            // The last lines of a run come within seconds. A log that nothing is added to is
            // opened anew now and then, in case its connection leads nowhere.
            let quiet_for = if is_ending {
                pace.last_lines_within
            } else {
                pace.quiet_for
            };
            tokio::select! {
                () = stopping(&mut self.stop) => return Err(Over::Stopping),
                chunk = log.response.chunk() => match chunk {
                    Ok(Some(chunk)) => {
                        heard_at = Instant::now();
                        log.came.extend(log.lines.push_chunk(&chunk));
                    }
                    Ok(None) => self.close(log),
                    Err(error) => return Ok(ReadEnd::Broken(told(&error))),
                },
                () = sleep_until_some(self.send_record_at) => self.send_record().await?,
                news = self.view.changed(), if hears_news => {
                    hears_news = news.is_ok();
                    let view = self.view.borrow();
                    match view.over {
                        None => {}
                        Some(Over::Gone) => is_ending = true,
                        Some(over) => return Err(over),
                    }
                    is_ending |= run.is_some_and(|run| {
                        let newest = view.runs.newest.as_ref();
                        !newest.is_some_and(|newest| newest.is(run) && !newest.ended)
                    });
                }
                () = sleep_until(heard_at + quiet_for) => {
                    if !is_ending {
                        return Ok(ReadEnd::Quiet);
                    }
                    let seconds = quiet_for.as_secs();
                    let why = format!("the node gave nothing for {seconds} s");
                    return Ok(ReadEnd::Broken(why));
                }
            }
        }
    }

    /// Takes a line that came, unless an earlier read has taken it. `false` when it does not
    /// follow the last line read although it has to: it is left for later.
    async fn take_line(&mut self, log: &mut OpenLog, line: String) -> Result<bool, Over> {
        let Some((nanos, body)) = parse_timestamped_line(&line) else {
            if self.has_times {
                // The end of a line that began before the time asked for.
                debug!(bytes = line.len(), "left out a line without a time");
            } else {
                let now = Utc::now().timestamp_nanos_opt().unwrap_or_default();
                self.take(now, line).await?;
            }
            return Ok(true);
        };
        self.has_times = true;
        if let Some(resumed) = &mut log.resumed {
            if resumed.has(nanos) {
                return Ok(true);
            }
            if resumed.must_follow_on && !resumed.follows_on {
                log.came.push_front(line);
                return Ok(false);
            }
            log.resumed = None;
        }
        self.take(nanos, body.to_string()).await?;
        Ok(true)
    }

    /// The log was closed: what came after its last line's end is either the last thing the
    /// container wrote, a line that was cut and comes again, or what the node has to say.
    fn close(&mut self, log: &mut OpenLog) {
        log.end = Some(ReadEnd::Closed);
        let Some(rest) = log.lines.finish() else {
            return;
        };
        let wrote_lines = !self.has_times && self.taken > 0;
        match parse_timestamped_line(&rest) {
            Some((nanos, body)) if !log.is_complete => {
                let is_taken = log
                    .resumed
                    .as_mut()
                    .is_some_and(|resumed| resumed.has(nanos));
                self.unfinished = (!is_taken).then(|| (nanos, body.to_string()));
            }
            None if !wrote_lines => log.end = Some(ReadEnd::said(rest)),
            _ => log.came.push_back(rest),
        }
    }

    /// Takes a new line: a record is sent once the next one begins, or after a while.
    async fn take(&mut self, nanos: i64, body: String) -> Result<(), Over> {
        self.taken += 1;
        self.position = Some(Position::after(self.position, nanos));
        let had_record = self.record.has_pending();
        let ended = self.record.push(body, nanos);
        if !self.record.has_pending() {
            self.send_record_at = None;
        } else if !had_record || ended.is_some() {
            let wait = Duration::from_millis(self.tools.cfg.recombine_flush_ms);
            self.send_record_at = Some(Instant::now() + wait);
        }
        match ended {
            Some((body, nanos)) => self.send(nanos, body).await,
            None => Ok(()),
        }
    }

    /// Sends the record that is held for its next lines.
    async fn send_record(&mut self) -> Result<(), Over> {
        self.send_record_at = None;
        match self.record.flush() {
            Some((body, nanos)) => self.send(nanos, body).await,
            None => Ok(()),
        }
    }

    async fn send(&self, timestamp_nanos: i64, body: String) -> Result<(), Over> {
        let severity = derive_severity(&body, LogStreamKind::Stdout);
        if should_drop_by_min_severity(&severity, self.tools.cfg.min_severity) {
            return Ok(());
        }
        let entry = K8sLogEntry {
            source: self.source(),
            timestamp_nanos,
            body,
            severity,
        };
        let sent = self.tools.queue.push(entry).await;
        sent.map_err(|_| Over::Stopping)
    }
}

/// Sleeps until then, or for ever.
async fn sleep_until_some(until: Option<Instant>) {
    match until {
        Some(until) => sleep_until(until).await,
        None => std::future::pending().await,
    }
}
