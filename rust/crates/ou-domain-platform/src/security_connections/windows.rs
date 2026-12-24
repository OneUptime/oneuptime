//! Which stretch of a product's creation time a run reads, and where the connection's cursor goes
//! after it (`SecurityEventConnectionPoller.getWindow`, `getLateSweepWindow`, `planPollCursor`).
//!
//! In the order of what each rule protects against:
//!
//! - The first poll looks back a whole day, so a new connection shows its recent records at once
//!   and not an empty window that reads as broken.
//! - Every later one starts its product's overlap before the cursor, so a record made on the edge
//!   of a window, or readable a little late, is not missed; what is read twice is stored once.
//! - It reads at most a day past the cursor - the overlap is extra, or a chunk shorter than it
//!   could never get past the cursor.
//! - A window read to its end moves the cursor there. One that holds more than a run can read must
//!   not hold the connection up for good: it goes on from where the read got to, when the product
//!   is read oldest first; else the next window is half as long; and one minute that still holds
//!   too much is moved past, loudly.
//! - After that, no window starts before the end of that minute until the overlap is past it, or
//!   each poll would read it again and stop on it again.
//! - A run that failed holds the cursor and its chunk: a refused sign-in says nothing of how much
//!   there is. Only a request that timed out on a wide window asks for half of it next.
//!
//! So every poll that does not fail moves the cursor or halves the window.
//!
//! An import reads the range a person picked and leaves the cursor where it is. What of the range
//! no poll has read yet is told apart, as no poll makes up for it once it is stored: the alerts in
//! it open their cases (#18882).

use super::run::{RunOptions, RunResult, RunStatus, RunType, MAX_RANGE_DAYS};
use chrono::{DateTime, Duration, Utc};
use ou_security::log_parsers::js::js_date_parse;
use ou_security_connectors::redaction::is_request_timeout_message;
use ou_security_connectors::{iso, FetchWindow, Provider};
use serde_json::{Map, Value};

/// How far back a first poll looks (`DEFAULT_INITIAL_LOOKBACK_IN_MINUTES`).
pub const INITIAL_LOOKBACK_MINUTES: i64 = 24 * 60;
/// The longest stretch past the cursor one poll reads, and the first one's.
pub const MAX_CHUNK_MINUTES: i64 = 24 * 60;
/// The shortest: one that still holds too much is moved past.
pub const MIN_CHUNK_MINUTES: i64 = 1;

/// Where a connection's polls have got to, as its row keeps it.
#[derive(Debug, Clone, Copy)]
pub struct Progress<'a> {
    /// The product.
    pub provider: Provider,
    /// The end of the last window read to its end.
    pub cursor: Option<&'a str>,
    /// The last poll's result, which says how long the next window may be.
    pub last_poll_result: &'a Map<String, Value>,
}

/// The stretch a run reads (`PollWindow`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunWindow {
    /// What it reads.
    pub read: FetchWindow,
    /// For an import, the end of it that no poll has read yet.
    pub unread: Option<FetchWindow>,
    /// What there is to know of how it was chosen.
    pub warnings: Vec<String>,
    /// For a poll, what its cursor is weighed by after it.
    pub poll: Option<PollWindow>,
}

/// What a poll's window was made of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PollWindow {
    /// Whether the saved cursor could be used.
    pub has_usable_cursor: bool,
    /// The product's overlap.
    pub overlap: Duration,
    /// Where its new ground starts: the cursor, or the window's start without one.
    pub progress_from: DateTime<Utc>,
    /// The minutes of new ground it reads.
    pub chunk_minutes: i64,
    /// The minutes it was given, more than those once it is caught up: what the next one's are
    /// worked out from, so a healthy poll never shortens the next.
    pub requested_chunk_minutes: i64,
    /// The end of the minute moved past that its start was held to.
    pub overlap_floor: Option<DateTime<Utc>>,
    /// What came before the window it reads again.
    pub late_sweep: Option<FetchWindow>,
}

/// The chunk the last poll gave the next; a day when it gave none that makes sense
/// (`getChunkLimitInMinutes`).
fn chunk_limit(last_poll_result: &Map<String, Value>) -> i64 {
    last_poll_result
        .get("nextChunkMinutes")
        .and_then(Value::as_f64)
        .filter(|minutes| minutes.fract() == 0.0)
        .map(|minutes| minutes as i64)
        .filter(|minutes| (MIN_CHUNK_MINUTES..=MAX_CHUNK_MINUTES).contains(minutes))
        .unwrap_or(MAX_CHUNK_MINUTES)
}

/// The stretch `options` reads at `now`, from where `progress` got to (`getWindow`).
///
/// # Errors
///
/// When the range a person picked is not one that can be read.
pub fn run_window(
    progress: Progress<'_>,
    options: RunOptions,
    now: DateTime<Utc>,
) -> Result<RunWindow, String> {
    let day_ago = now - Duration::minutes(INITIAL_LOOKBACK_MINUTES);
    match options.run_type {
        RunType::Preview | RunType::Backfill => {
            let range = options.range.filter(|(start, end)| {
                start < end
                    && *end <= now + Duration::minutes(1)
                    && *end - *start <= Duration::days(MAX_RANGE_DAYS)
            });
            let (start, end) =
                range.ok_or("Select a valid past time range of at most seven days.")?;
            let since = unread_since(progress, now, day_ago).max(start);
            Ok(RunWindow {
                read: FetchWindow { start, end },
                unread: (options.run_type == RunType::Backfill && since < end)
                    .then_some(FetchWindow { start: since, end }),
                warnings: Vec::new(),
                poll: None,
            })
        }
        RunType::Test => Ok(RunWindow {
            read: FetchWindow {
                start: day_ago,
                end: now,
            },
            unread: None,
            warnings: Vec::new(),
            poll: None,
        }),
        RunType::Poll => Ok(poll_window(progress, now, day_ago)),
    }
}

/// Where the last poll got to, when the connection keeps a place to go on from; else what to say
/// of the one it keeps.
fn usable_cursor(
    progress: Progress<'_>,
    now: DateTime<Utc>,
) -> Result<Option<DateTime<Utc>>, &'static str> {
    let Some(saved) = progress.cursor.filter(|cursor| !cursor.is_empty()) else {
        return Ok(None);
    };
    match js_date_parse(saved) {
        None => Err("The saved cursor is unreadable; polling the default 24 hour window."),
        Some(cursor) if cursor >= now => {
            Err("The saved cursor is in the future; polling the default 24 hour window.")
        }
        Some(cursor) => Ok(Some(cursor)),
    }
}

/// From when on the polls after `now` read what the product made: from as far before the cursor
/// as they look back for late records, or as a first poll does.
fn unread_since(
    progress: Progress<'_>,
    now: DateTime<Utc>,
    day_ago: DateTime<Utc>,
) -> DateTime<Utc> {
    let definition = progress.provider.definition();
    let sweeps_back = definition
        .late_sweep
        .map_or(0, |sweep| sweep.look_back_minutes);
    let looks_back = definition.cursor_overlap_in_minutes.max(sweeps_back);
    match usable_cursor(progress, now) {
        Ok(Some(cursor)) => cursor - Duration::minutes(looks_back),
        Ok(None) | Err(_) => day_ago,
    }
}

fn poll_window(progress: Progress<'_>, now: DateTime<Utc>, day_ago: DateTime<Utc>) -> RunWindow {
    let overlap = Duration::minutes(progress.provider.definition().cursor_overlap_in_minutes);
    let limit = chunk_limit(progress.last_poll_result);
    let mut warnings = Vec::new();
    let mut start = day_ago;
    let mut progress_from = day_ago;
    let mut has_usable_cursor = false;
    let mut overlap_floor = None;

    match usable_cursor(progress, now) {
        Ok(None) => {}
        Err(why) => warnings.push(why.to_string()),
        Ok(Some(cursor)) => {
            has_usable_cursor = true;
            progress_from = cursor;
            start = cursor - overlap;
            // A floor past the cursor is none a poll wrote: never let it skip ground.
            overlap_floor = progress
                .last_poll_result
                .get("overlapFloor")
                .and_then(Value::as_str)
                .and_then(js_date_parse)
                .filter(|floor| *floor <= cursor && start < *floor);
            start = overlap_floor.unwrap_or(start);
        }
    }

    let chunk_end = progress_from + Duration::minutes(limit);
    let end = chunk_end.min(now);
    if chunk_end < now {
        let from = if has_usable_cursor {
            "the saved cursor"
        } else {
            "the start of the default 24 hour window"
        };
        let length = if limit == MAX_CHUNK_MINUTES {
            "24 hour".to_string()
        } else {
            format!("{limit} minute")
        };
        warnings.push(format!("Catching up from {from} in {length} windows. Later records will be fetched by subsequent polls."));
    }
    let read = FetchWindow { start, end };
    let sweeps = has_usable_cursor && end == now && overlap_floor.is_none();
    RunWindow {
        read,
        unread: None,
        warnings,
        poll: Some(PollWindow {
            has_usable_cursor,
            overlap,
            progress_from,
            chunk_minutes: minutes_up(end - progress_from).max(MIN_CHUNK_MINUTES),
            requested_chunk_minutes: limit,
            overlap_floor,
            late_sweep: sweeps
                .then(|| late_sweep_window(progress.provider, progress_from, read))
                .flatten(),
        }),
    }
}

/// `length` in whole minutes, rounded up.
fn minutes_up(length: Duration) -> i64 {
    let ms = length.num_milliseconds();
    ms.div_euclid(60_000) + i64::from(ms.rem_euclid(60_000) > 0)
}

/// What a caught-up poll that reads `window`, on from `progress_from`, reads again before it for
/// records its product made readable late (`getLateSweepWindow`): when its new ground takes in a
/// beat of the catalog's sweep. Polls follow each other, so one does for each beat whatever the
/// interval.
fn late_sweep_window(
    provider: Provider,
    progress_from: DateTime<Utc>,
    window: FetchWindow,
) -> Option<FetchWindow> {
    let sweep = provider.definition().late_sweep?;
    let every_ms = sweep.every_minutes * 60_000;
    let beat_ms = window.end.timestamp_millis().div_euclid(every_ms) * every_ms;
    let has_beat =
        (progress_from.timestamp_millis()..window.end.timestamp_millis()).contains(&beat_ms);
    let start = progress_from - Duration::minutes(sweep.look_back_minutes);
    (has_beat && start < window.start).then_some(FetchWindow {
        start,
        end: window.start,
    })
}

/// How a poll's fetch ended, as its cursor is weighed by.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FetchEnding {
    /// Where the connector said a read that stopped got to.
    pub resume_after: Option<DateTime<Utc>>,
    /// Whether the window was read to its end, and only some of its records could not be used.
    pub only_records_failed: bool,
    /// Whether the check for records stored before ran out of time.
    pub duplicate_check_timed_out: bool,
}

/// Where the connection's cursor goes after the poll `result` says the end of, if anywhere, with
/// what the next poll does written on `result` (`planPollCursor`).
///
/// A cursor written after a usable one is always later than it.
pub fn plan_poll_cursor(
    window: &RunWindow,
    result: &mut RunResult,
    ending: FetchEnding,
) -> Option<DateTime<Utc>> {
    let poll = window.poll.as_ref()?;
    // With no cursor to hold, one an overlap into the window makes the next poll start where this
    // one did, and not a day before whenever it runs.
    let anchor = (!poll.has_usable_cursor).then(|| window.read.start + poll.overlap);
    let halved = (poll.chunk_minutes / 2).max(MIN_CHUNK_MINUTES);
    result.chunk_minutes = Some(poll.chunk_minutes);
    result.overlap_floor = poll.overlap_floor.map(iso);

    if result.status == RunStatus::Failed {
        let timed_out = ending.duplicate_check_timed_out
            || result
                .error
                .as_deref()
                .is_some_and(is_request_timeout_message);
        if poll.chunk_minutes > MIN_CHUNK_MINUTES && timed_out {
            result.next_chunk_minutes = Some(halved);
            let what = if ending.duplicate_check_timed_out {
                "Checking which records were imported before did not finish in time for this window"
            } else {
                "The source did not answer in time for this window"
            };
            result.warnings.push(format!(
                "{what}; the next poll reads a {halved} minute window from the same starting point."
            ));
        } else {
            result.next_chunk_minutes = Some(poll.requested_chunk_minutes);
        }
        return anchor;
    }

    if result.complete {
        result.next_chunk_minutes = Some(
            poll.requested_chunk_minutes
                .max(poll.chunk_minutes * 2)
                .min(MAX_CHUNK_MINUTES),
        );
        return Some(window.read.end);
    }

    // Progress is past the cursor, not past the window's start: what lies in the overlap was read
    // before, and going on from inside it would read the same records for good.
    let cursor = anchor.unwrap_or(poll.progress_from);
    let resume = ending
        .resume_after
        .filter(|at| *at > cursor && *at <= window.read.end);
    if let Some(resume) = resume {
        result.next_chunk_minutes = Some(poll.requested_chunk_minutes);
        // Without the overlap: it is for records that come late to a poll that is caught up, and
        // behind on a backlog it would read only what this poll just did.
        result.overlap_floor = Some(iso(resume));
        result.warnings.push(format!("This poll stopped before the end of its window after reading records created up to {}; the next poll resumes from there.", iso(resume)));
        return Some(resume);
    }

    if poll.chunk_minutes > MIN_CHUNK_MINUTES {
        result.next_chunk_minutes = Some(halved);
        result.warnings.push(if ending.only_records_failed {
            format!("Some records in this window could not be normalized; the next poll reads a {halved} minute window from the same starting point to retry them.")
        } else {
            format!("This window holds more records than one poll can read; the next poll reads a {halved} minute window from the same starting point.")
        });
        return anchor;
    }

    // One minute that still cannot be read: holding would stop the connection for good. Said
    // first, so it leads the connection's error too.
    let (from, to) = (iso(poll.progress_from), result.window_end.clone());
    result.forced_advance = Some(true);
    result.next_chunk_minutes = Some(MIN_CHUNK_MINUTES);
    result.overlap_floor = Some(to.clone());
    result.warnings.insert(
        0,
        if ending.only_records_failed {
            format!("{} records created in the one minute from {from} to {to} could not be normalized. Polling moved past this minute so newer records keep arriving; use Import this time range in Diagnostics on this minute to retry them.", result.failed_count)
        } else {
            format!("More records were created in the one minute from {from} to {to} than one poll can read. Polling moved past this minute so newer records keep arriving; use Import this time range in Diagnostics on this minute to recover what one run can read.")
        },
    );
    Some(window.read.end)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const NOW: &str = "2026-09-10T12:00:00.000Z";

    fn at(text: &str) -> DateTime<Utc> {
        js_date_parse(text).unwrap_or_default()
    }

    fn minutes(count: i64) -> Duration {
        Duration::minutes(count)
    }

    fn overlap(provider: Provider) -> Duration {
        minutes(provider.definition().cursor_overlap_in_minutes)
    }

    /// The window a poll of `provider` at `now` reads.
    fn window_of(
        provider: Provider,
        cursor: Option<&str>,
        last: Value,
        now: DateTime<Utc>,
    ) -> (RunWindow, PollWindow) {
        let last = last.as_object().cloned().unwrap_or_default();
        let progress = Progress {
            provider,
            cursor,
            last_poll_result: &last,
        };
        let window = run_window(progress, RunOptions::POLL, now).unwrap_or_else(|_| RunWindow {
            read: FetchWindow {
                start: now,
                end: now,
            },
            unread: None,
            warnings: Vec::new(),
            poll: None,
        });
        let poll = window.poll.clone().unwrap_or(PollWindow {
            has_usable_cursor: false,
            overlap: Duration::zero(),
            progress_from: now,
            chunk_minutes: 0,
            requested_chunk_minutes: 0,
            overlap_floor: None,
            late_sweep: None,
        });
        (window, poll)
    }

    fn okta(cursor: Option<&str>, last: Value) -> (RunWindow, PollWindow) {
        window_of(Provider::OktaSystemLog, cursor, last, at(NOW))
    }

    #[test]
    fn a_first_poll_looks_back_a_day_and_a_later_one_an_overlap_before_its_cursor() {
        let (window, poll) = okta(None, json!({}));
        assert_eq!(
            window.read,
            FetchWindow {
                start: at("2026-09-09T12:00:00Z"),
                end: at(NOW)
            }
        );
        assert!(!poll.has_usable_cursor && window.warnings.is_empty());
        assert_eq!(poll.progress_from, window.read.start);
        assert_eq!(poll.chunk_minutes, MAX_CHUNK_MINUTES);

        let cursor = "2026-09-10T11:55:00.000Z";
        let (window, poll) = okta(Some(cursor), json!({}));
        assert_eq!(
            window.read.start,
            at(cursor) - overlap(Provider::OktaSystemLog)
        );
        assert_eq!(window.read.end, at(NOW));
        assert!(poll.has_usable_cursor && window.warnings.is_empty());
        assert_eq!((poll.progress_from, poll.chunk_minutes), (at(cursor), 5));

        // The minutes of new ground are rounded up, and what the poll was given is kept.
        let (window, poll) = okta(
            Some("2026-09-10T11:55:30.000Z"),
            json!({ "nextChunkMinutes": 720 }),
        );
        assert_eq!(window.read.end, at(NOW));
        assert_eq!((poll.chunk_minutes, poll.requested_chunk_minutes), (5, 720));
    }

    #[test]
    fn a_poll_that_is_behind_reads_a_chunk_past_its_cursor_and_says_so() {
        let behind = |cursor: &str, last: Value, ends: &str, length: &str| {
            let (window, poll) = okta(Some(cursor), last);
            assert_eq!(
                window.read.start,
                at(cursor) - overlap(Provider::OktaSystemLog)
            );
            assert_eq!(window.read.end, at(ends), "{length}");
            assert!(window.read.end > at(cursor));
            assert_eq!(window.warnings, [format!("Catching up from the saved cursor in {length} windows. Later records will be fetched by subsequent polls.")]);
            poll.chunk_minutes
        };
        let (week, three_days) = ("2026-09-03T12:00:00.000Z", "2026-09-07T12:00:00.000Z");
        assert_eq!(
            behind(week, json!({}), "2026-09-04T12:00:00Z", "24 hour"),
            1440
        );
        assert_eq!(
            behind(
                three_days,
                json!({ "nextChunkMinutes": 90 }),
                "2026-09-07T13:30:00Z",
                "90 minute"
            ),
            90
        );
        // Shorter than the overlap, it still ends after the cursor.
        assert_eq!(
            behind(
                three_days,
                json!({ "nextChunkMinutes": 1 }),
                "2026-09-07T12:01:00Z",
                "1 minute"
            ),
            1
        );
        // A chunk no poll writes is none.
        for nonsense in [json!(0), json!(1441), json!(1.5), json!("90"), json!(null)] {
            let (window, _) = okta(Some(week), json!({ "nextChunkMinutes": nonsense }));
            assert_eq!(window.read.end, at("2026-09-04T12:00:00Z"));
        }
        // Exactly a day behind is caught up.
        let (window, poll) = okta(Some("2026-09-09T12:00:00.000Z"), json!({}));
        assert_eq!((window.read.end, poll.chunk_minutes), (at(NOW), 1440));
        assert!(window.warnings.is_empty());
    }

    #[test]
    fn a_cursor_that_cannot_be_used_is_said_and_the_day_is_read() {
        let unreadable = "The saved cursor is unreadable; polling the default 24 hour window.";
        let future = "The saved cursor is in the future; polling the default 24 hour window.";
        for (cursor, warning) in [
            ("yesterday-ish", unreadable),
            ("2026-09-10T13:00:00.000Z", future),
        ] {
            let (window, poll) = okta(Some(cursor), json!({}));
            assert_eq!(window.read.start, at("2026-09-09T12:00:00Z"));
            assert!(!poll.has_usable_cursor);
            assert_eq!(window.warnings, [warning]);
        }
        let (window, poll) = okta(Some("yesterday-ish"), json!({ "nextChunkMinutes": 30 }));
        assert_eq!(window.read.end, at("2026-09-09T12:30:00Z"));
        assert_eq!(poll.chunk_minutes, 30);
        assert_eq!(
            window.warnings,
            [
                unreadable,
                "Catching up from the start of the default 24 hour window in 30 minute windows. Later records will be fetched by subsequent polls."
            ]
        );
    }

    #[test]
    fn a_range_a_person_picked_is_read_as_it_is_whatever_the_cursor() {
        let last = Map::new();
        let progress = Progress {
            provider: Provider::OktaSystemLog,
            cursor: Some("2026-09-10T11:55:00.000Z"),
            last_poll_result: &last,
        };
        let of = |run_type, range| {
            let options = RunOptions {
                run_type,
                run_id: None,
                range,
            };
            run_window(progress, options, at(NOW)).map(|window| {
                assert!(window.poll.is_none() && window.warnings.is_empty());
                window.read
            })
        };
        let picked = (at("2026-09-08T00:00:00Z"), at("2026-09-09T00:00:00Z"));
        for run_type in [RunType::Preview, RunType::Backfill] {
            assert_eq!(
                of(run_type, Some(picked)),
                Ok(FetchWindow {
                    start: picked.0,
                    end: picked.1
                })
            );
            // A queued range is judged again by the worker's clock, which may be a little behind.
            assert!(of(run_type, Some((picked.0, at(NOW) + Duration::seconds(59)))).is_ok());
            let refused = Err("Select a valid past time range of at most seven days.".to_string());
            for range in [
                None,
                Some((picked.1, picked.0)),
                Some((picked.0, picked.0)),
                Some((picked.0, at(NOW) + minutes(2))),
                Some((at("2026-09-01T00:00:00Z"), at("2026-09-08T00:00:01Z"))),
            ] {
                assert_eq!(of(run_type, range), refused);
            }
        }
        assert_eq!(
            of(RunType::Test, None),
            Ok(FetchWindow {
                start: at("2026-09-09T12:00:00Z"),
                end: at(NOW)
            })
        );
    }

    #[test]
    fn an_import_knows_what_of_its_range_no_poll_has_read_yet() {
        let last = Map::new();
        let unread = |provider, cursor, run_type, (start, end): (&str, &str)| {
            let progress = Progress {
                provider,
                cursor,
                last_poll_result: &last,
            };
            let options = RunOptions {
                run_type,
                run_id: None,
                range: Some((at(start), at(end))),
            };
            let window = run_window(progress, options, at(NOW)).ok()?.unread?;
            Some((iso(window.start), iso(window.end)))
        };
        let two_days = ("2026-09-08T12:00:00.000Z", NOW);
        let since = |start: &str| Some((start.to_string(), NOW.to_string()));
        let falcon = Provider::CrowdStrikeFalcon;
        let import = RunType::Backfill;

        // From the overlap before the cursor, or from where a late sweep starts.
        let cursor = Some("2026-09-10T11:55:00.000Z");
        let of = unread(falcon, cursor, import, two_days);
        assert_eq!(of, since("2026-09-10T11:54:00.000Z"));
        let of = unread(Provider::AwsSecurityHub, cursor, import, two_days);
        assert_eq!(of, since("2026-09-10T08:55:00.000Z"));
        // All that an outage left unread, and no more than was picked.
        let before = Some("2026-09-09T06:00:00.000Z");
        let of = unread(falcon, before, import, two_days);
        assert_eq!(of, since("2026-09-09T05:59:00.000Z"));
        let long_ago = Some("2026-09-01T00:00:00.000Z");
        let of = unread(falcon, long_ago, import, two_days);
        assert_eq!(of, since(two_days.0));
        // What the first poll looks back to, also after a cursor that says nothing.
        for cursor in [None, Some(""), Some("soon"), Some("2027-01-01T00:00:00Z")] {
            let of = unread(falcon, cursor, import, two_days);
            assert_eq!(of, since("2026-09-09T12:00:00.000Z"), "{cursor:?}");
        }

        let a_day_before = ("2026-09-08T12:00:00.000Z", "2026-09-09T12:00:00.000Z");
        assert_eq!(unread(falcon, cursor, import, a_day_before), None);
        assert_eq!(unread(falcon, cursor, RunType::Preview, two_days), None);
    }

    #[test]
    fn a_window_after_a_minute_moved_past_starts_at_its_end_until_the_overlap_clears_it() {
        let floor = at("2026-09-10T08:00:00.000Z");
        let overlap = overlap(Provider::OktaSystemLog);
        let start_of = |cursor: DateTime<Utc>, floor: &str| {
            let last = json!({ "nextChunkMinutes": 2, "overlapFloor": floor });
            let (window, poll) = okta(Some(&iso(cursor)), last);
            (window.read.start, poll.overlap_floor)
        };
        let saved = iso(floor);
        assert_eq!(start_of(floor, &saved), (floor, Some(floor)));
        let inside = floor + overlap - minutes(1);
        assert_eq!(start_of(inside, &saved), (floor, Some(floor)));
        assert_eq!(start_of(floor + overlap, &saved), (floor, None));
        // One no poll writes never lets a window skip ground.
        for bad in [iso(floor + minutes(60)), "not a date".to_string()] {
            assert_eq!(start_of(floor, &bad), (floor - overlap, None));
        }
    }

    #[test]
    fn one_poll_an_hour_reads_again_what_google_workspace_makes_readable_late() {
        let sweep_of = |cursor: &str, now: &str, last: Value| {
            let (_, poll) = window_of(Provider::GoogleWorkspace, Some(cursor), last, at(now));
            poll.late_sweep
        };
        let window = |start: &str, end: &str| {
            Some(FetchWindow {
                start: at(start),
                end: at(end),
            })
        };
        let caught_up = |cursor: &str, now: &str| sweep_of(cursor, now, json!({}));
        assert_eq!(
            caught_up("2026-11-02T11:58:00Z", "2026-11-02T12:03:00Z"),
            window("2026-11-02T08:58:00Z", "2026-11-02T11:53:00Z")
        );
        assert_eq!(
            caught_up("2026-11-02T12:03:00Z", "2026-11-02T12:08:00Z"),
            None
        );
        // The hour's start is in the poll that starts on it, not the one that ends there.
        assert_eq!(
            caught_up("2026-11-02T11:55:00Z", "2026-11-02T12:00:00Z"),
            None
        );
        assert_eq!(
            caught_up("2026-11-02T12:00:00Z", "2026-11-02T12:05:00Z"),
            window("2026-11-02T09:00:00Z", "2026-11-02T11:55:00Z")
        );
        // One a day for each hour, whatever the interval.
        for interval in [1, 5, 15, 60] {
            let (mut cursor, end) = (at("2026-11-02T00:01:00Z"), at("2026-11-03T00:01:00Z"));
            let mut sweeps = 0;
            while cursor + minutes(interval) <= end {
                let now = cursor + minutes(interval);
                sweeps += usize::from(caught_up(&iso(cursor), &iso(now)).is_some());
                cursor = now;
            }
            assert_eq!(sweeps, 24, "every {interval} minutes");
        }
        // Not while it catches up, nor held to a floor, nor on a first poll, nor for a product
        // whose records are not late.
        assert_eq!(
            sweep_of(
                "2026-11-02T08:58:00Z",
                "2026-11-02T12:03:00Z",
                json!({ "nextChunkMinutes": 62 })
            ),
            None
        );
        assert_eq!(
            sweep_of(
                "2026-11-02T11:59:00Z",
                "2026-11-02T12:03:00Z",
                json!({ "overlapFloor": "2026-11-02T11:58:00Z" })
            ),
            None
        );
        let now = at("2026-11-02T12:03:00Z");
        let (_, first) = window_of(Provider::GoogleWorkspace, None, json!({}), now);
        let cursor = Some("2026-11-02T11:58:00Z");
        let (_, other) = window_of(Provider::OktaSystemLog, cursor, json!({}), now);
        assert_eq!((first.late_sweep, other.late_sweep), (None, None));
    }

    /// What a poll over `window` came to, before its cursor is weighed.
    fn ended(window: &RunWindow, status: RunStatus, complete: bool) -> RunResult {
        RunResult {
            run_type: RunType::Poll,
            provider: Provider::OktaSystemLog.as_str().to_string(),
            run_id: None,
            status,
            started_at: NOW.to_string(),
            completed_at: NOW.to_string(),
            duration_ms: 0,
            window_start: iso(window.read.start),
            window_end: iso(window.read.end),
            fetched_count: 0,
            ingested_count: 0,
            duplicate_count: 0,
            rejected_count: 0,
            failed_count: 0,
            complete,
            request_count: 1,
            warnings: Vec::new(),
            samples: Vec::new(),
            checks: Vec::new(),
            event_time_start: None,
            event_time_end: None,
            error: None,
            chunk_minutes: None,
            next_chunk_minutes: None,
            forced_advance: None,
            overlap_floor: None,
            late_sweep: None,
            provider_details: None,
        }
    }

    const THREE_DAYS_AGO: &str = "2026-09-07T12:00:00.000Z";

    #[test]
    fn a_window_read_to_its_end_moves_the_cursor_there_and_widens_the_next() {
        for (cursor, given, next) in [
            // Caught up: five minutes were read, and the next poll may still read what it could.
            ("2026-09-10T11:55:00.000Z", 1440, 1440),
            (THREE_DAYS_AGO, 90, 180),
            (THREE_DAYS_AGO, 900, 1440),
        ] {
            let (window, _) = okta(Some(cursor), json!({ "nextChunkMinutes": given }));
            let mut result = ended(&window, RunStatus::Success, true);
            let cursor = plan_poll_cursor(&window, &mut result, FetchEnding::default());
            assert_eq!(cursor, Some(window.read.end));
            assert_eq!(result.next_chunk_minutes, Some(next));
            assert!(result.warnings.is_empty());
        }
    }

    #[test]
    fn a_poll_that_stopped_goes_on_from_where_it_got_to_or_reads_half_as_much() {
        let cursor = at(THREE_DAYS_AGO);
        let (window, _) = okta(Some(THREE_DAYS_AGO), json!({ "nextChunkMinutes": 60 }));
        let stopped = |resume_after, only_records_failed| {
            let mut result = ended(&window, RunStatus::Partial, false);
            let ending = FetchEnding {
                resume_after,
                only_records_failed,
                ..FetchEnding::default()
            };
            (plan_poll_cursor(&window, &mut result, ending), result)
        };
        let got_to = cursor + minutes(20);
        let (next, result) = stopped(Some(got_to), false);
        assert_eq!(next, Some(got_to));
        assert_eq!(result.next_chunk_minutes, Some(60));
        assert_eq!(result.overlap_floor, Some(iso(got_to)));
        assert_eq!(result.warnings, ["This poll stopped before the end of its window after reading records created up to 2026-09-07T12:20:00.000Z; the next poll resumes from there."]);

        // What the overlap holds was read before, so stopping there is no progress.
        for no_progress in [
            None,
            Some(cursor - minutes(5)),
            Some(cursor),
            Some(window.read.end + minutes(1)),
        ] {
            let (next, result) = stopped(no_progress, false);
            assert_eq!((next, result.next_chunk_minutes), (None, Some(30)));
            assert_eq!(result.warnings, ["This window holds more records than one poll can read; the next poll reads a 30 minute window from the same starting point."]);
        }
        let (_, result) = stopped(None, true);
        assert_eq!(result.warnings, ["Some records in this window could not be normalized; the next poll reads a 30 minute window from the same starting point to retry them."]);
    }

    #[test]
    fn a_minute_that_cannot_be_read_is_moved_past_and_said_first() {
        let (window, _) = okta(Some(THREE_DAYS_AGO), json!({ "nextChunkMinutes": 1 }));
        for (only_records_failed, said) in [
            (false, "More records were created in the one minute from 2026-09-07T12:00:00.000Z to 2026-09-07T12:01:00.000Z than one poll can read. Polling moved past this minute so newer records keep arriving; use Import this time range in Diagnostics on this minute to recover what one run can read."),
            (true, "3 records created in the one minute from 2026-09-07T12:00:00.000Z to 2026-09-07T12:01:00.000Z could not be normalized. Polling moved past this minute so newer records keep arriving; use Import this time range in Diagnostics on this minute to retry them."),
        ] {
            let mut result = ended(&window, RunStatus::Partial, false);
            result.failed_count = 3;
            result.warnings = vec!["Stopped after 20 requests.".to_string()];
            let ending = FetchEnding { only_records_failed, ..FetchEnding::default() };
            let next = plan_poll_cursor(&window, &mut result, ending);
            assert_eq!(next, Some(at("2026-09-07T12:01:00Z")));
            assert_eq!(result.forced_advance, Some(true));
            assert_eq!(result.next_chunk_minutes, Some(1));
            assert_eq!(result.overlap_floor.as_deref(), Some("2026-09-07T12:01:00.000Z"));
            assert_eq!(result.warnings, [said, "Stopped after 20 requests."]);
        }
    }

    #[test]
    fn a_failed_poll_keeps_its_place_and_reads_less_next_only_when_it_ran_out_of_time() {
        let timeout =
            "Splunk Enterprise Security search did not complete: timeout of 60000ms exceeded";
        let refused = "Okta System Log events request failed (HTTP 500)";
        let failed = |given: i64, error: &str, duplicate_check_timed_out| {
            let (window, _) = okta(Some(THREE_DAYS_AGO), json!({ "nextChunkMinutes": given }));
            let mut result = ended(&window, RunStatus::Failed, false);
            result.error = Some(error.to_string());
            let ending = FetchEnding {
                duplicate_check_timed_out,
                ..FetchEnding::default()
            };
            assert_eq!(plan_poll_cursor(&window, &mut result, ending), None);
            (result.next_chunk_minutes, result.warnings)
        };
        assert_eq!(failed(90, refused, false), (Some(90), vec![]));
        assert_eq!(
            failed(90, timeout, false),
            (
                Some(45),
                vec!["The source did not answer in time for this window; the next poll reads a 45 minute window from the same starting point.".to_string()]
            )
        );
        assert_eq!(
            failed(90, refused, true),
            (
                Some(45),
                vec!["Checking which records were imported before did not finish in time for this window; the next poll reads a 45 minute window from the same starting point.".to_string()]
            )
        );
        assert_eq!(failed(1, timeout, false), (Some(1), vec![]));

        // With no cursor to keep, its start is written, so the next poll reads from there too.
        let (window, _) = okta(None, json!({}));
        let mut result = ended(&window, RunStatus::Failed, false);
        result.error = Some(refused.to_string());
        let next = plan_poll_cursor(&window, &mut result, FetchEnding::default());
        assert_eq!(
            next,
            Some(window.read.start + overlap(Provider::OktaSystemLog))
        );
    }
}
