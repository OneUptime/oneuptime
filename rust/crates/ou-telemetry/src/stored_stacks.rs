//! Which call stacks of profiles are stored, as far as this server knows (Node's `ProfileStackStore`).
//!
//! The frames of a stack are stored once for each project, by the hash that its samples name, and
//! most stacks come again with every profile. So a server remembers which ones it has stored and
//! until when they are kept, and stores one again only for samples that are kept longer. All
//! servers keep a stack until the end of the same week: their rows are in one partition, where
//! ClickHouse folds them.
//!
//! A sample goes without its frames once every read finds them by its hash: ClickHouse took the
//! stack from this server ten minutes ago, and keeps it for as long as the sample. A server that
//! does not know that of a stack, as after a restart or when ClickHouse refused it, leaves its
//! samples their frames.

use crate::otlp_codec::{
    format_ch_datetime, ProfileSampleItemV3, ProfileStackV1, PROFILE_STACK_FRAME_SEPARATOR,
    TABLE_PROFILE_STACK_V1,
};
use crate::ttl_cache::{CacheClock, TtlCache};
use crate::wal_writer::WalFlushObserver;
use chrono::{DateTime, Utc};
use ou_db_ch::parse_datetime_str;
use ou_wire::ndjson_rows;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The most stacks that are remembered (`MAX_REMEMBERED_PROFILE_STACKS`).
const MOST_REMEMBERED: usize = 100_000;

/// How long it takes at most until a stack that ClickHouse took is on each of its servers, however
/// it gets there (`PROFILE_STACK_SETTLE_TIME_MS`), and until ClickHouse takes one that is in the
/// write-ahead log: one it has not taken by then is stored again.
const SETTLED_AFTER: Duration = Duration::from_secs(10 * 60);

const DAY_SECONDS: i64 = 24 * 60 * 60;

/// How long a sample may stay on the disk once its retention is over
/// (`PROFILE_SAMPLE_ON_DISK_PAST_RETENTION_IN_DAYS`).
const SAMPLE_STAYS_SECONDS: i64 = 2 * DAY_SECONDS;

/// The weeks at whose ends stacks are deleted, counted from 1970
/// (`PROFILE_STACK_RETENTION_STEP_IN_DAYS`).
const WEEK_SECONDS: i64 = 7 * DAY_SECONDS;

/// Until when a stack is kept, in seconds since 1970, whose samples are kept until
/// `samples_until`: the end of the week in which the last of them leaves the disk
/// (`getStoredUntil`).
fn kept_until(samples_until: DateTime<Utc>) -> i64 {
    let last_on_disk = samples_until.timestamp() + SAMPLE_STAYS_SECONDS;
    let into_week = last_on_disk.rem_euclid(WEEK_SECONDS);
    if into_week == 0 {
        last_on_disk
    } else {
        last_on_disk - into_week + WEEK_SECONDS
    }
}

/// Whether `frames` are found by their hash: there are some, and the hash is no other stack's. It
/// joins them with a character, so that two stacks can have the same one when a frame holds it.
fn are_found_by_hash(frames: &[String]) -> bool {
    let is_joined_with = |frame: &String| frame.contains(PROFILE_STACK_FRAME_SEPARATOR);
    !frames.is_empty() && !frames.iter().any(is_joined_with)
}

fn key(project_id: &str, stacktrace_hash: &str) -> String {
    format!("{project_id}:{stacktrace_hash}")
}

/// A stack that this server has stored.
#[derive(Debug, Clone, Copy)]
struct StoredStack {
    /// Until when it is kept, in seconds since 1970.
    until: i64,
    /// From when on every read finds it: not known before ClickHouse took it.
    found_from: Option<Instant>,
}

/// The stacks that this server has stored.
#[derive(Debug)]
pub(crate) struct StoredStacks {
    stacks: Mutex<TtlCache<StoredStack>>,
    clock: Arc<dyn CacheClock>,
}

impl StoredStacks {
    /// None yet, by the time of `clock`.
    pub(crate) fn new(clock: Arc<dyn CacheClock>) -> Self {
        Self {
            stacks: Mutex::new(TtlCache::new(MOST_REMEMBERED)),
            clock,
        }
    }

    /// For the stacks of one request.
    pub(crate) fn of_request(&self) -> StacksOfRequest<'_> {
        StacksOfRequest {
            stored: self,
            new: HashMap::new(),
        }
    }

    /// Whether every read finds the frames of `sample`, kept until `samples_until`, by its hash,
    /// for as long as it is kept.
    pub(crate) fn have_frames_of(
        &self,
        sample: &ProfileSampleItemV3,
        samples_until: DateTime<Utc>,
    ) -> bool {
        let now = self.clock.now();
        let key = key(&sample.project_id, &sample.stacktrace_hash);
        let stored = self.stacks.lock().get(&key, now);
        let is_found = |stack: StoredStack| {
            stack.until >= kept_until(samples_until)
                && stack.found_from.is_some_and(|from| from <= now)
        };
        stored.is_some_and(is_found) && are_found_by_hash(&sample.stacktrace)
    }
}

impl WalFlushObserver for StoredStacks {
    /// Remembers the stacks that ClickHouse took, whichever server they came from.
    fn on_flushed(&self, table: &str, rows: &[u8]) {
        if table != TABLE_PROFILE_STACK_V1 {
            return;
        }
        let now = self.clock.now();
        let found_from = Some(now + SETTLED_AFTER);
        for row in ndjson_rows(rows) {
            let Ok(stack) = serde_json::from_slice::<ProfileStackV1>(row) else {
                continue;
            };
            let Ok(until) = parse_datetime_str(&stack.retention_date) else {
                continue;
            };
            let kept_for = (until - Utc::now()).to_std().unwrap_or_default();
            let until = until.timestamp();
            let key = key(&stack.project_id, &stack.stacktrace_hash);
            let mut stacks = self.stacks.lock();
            // The first row of a stack that ClickHouse took counts, not one written for less long.
            let is_known = stacks.get(&key, now).is_some_and(|known| {
                known.until > until || (known.until == until && known.found_from.is_some())
            });
            if !is_known {
                stacks.set(&key, StoredStack { until, found_from }, kept_for, now);
            }
        }
    }
}

/// The stacks of a request, those that are to be stored and those that are.
#[derive(Debug)]
pub(crate) struct StacksOfRequest<'a> {
    stored: &'a StoredStacks,
    /// What the request stores, and until when it is kept.
    new: HashMap<String, i64>,
}

impl StacksOfRequest<'_> {
    /// The row to store for `stack`, whose samples are kept until `samples_until`: none where one
    /// that is kept for long enough is stored, or where its hash does not lead to its frames.
    pub(crate) fn row(
        &mut self,
        stack: ProfileStackV1,
        samples_until: DateTime<Utc>,
    ) -> Option<ProfileStackV1> {
        if !are_found_by_hash(&stack.stacktrace) {
            return None;
        }
        let until = kept_until(samples_until);
        let retention_date = format_ch_datetime(DateTime::from_timestamp(until, 0)?);
        let key = key(&stack.project_id, &stack.stacktrace_hash);
        let known = self.stored.stacks.lock().get(&key, self.stored.clock.now());
        let stored = self.new.get(&key).copied();
        if stored.max(known.map(|stack| stack.until)) >= Some(until) {
            return None;
        }
        self.new.insert(key, until);
        Some(ProfileStackV1 {
            retention_date,
            ..stack
        })
    }

    /// Remembers what the request stored, once its rows are in the write-ahead log.
    pub(crate) fn remember(self) {
        let now = self.stored.clock.now();
        let mut stacks = self.stored.stacks.lock();
        for (key, until) in self.new {
            // ClickHouse may have taken it already, or another request stored it for longer.
            if stacks
                .get(&key, now)
                .is_none_or(|known| known.until < until)
            {
                let written = StoredStack {
                    until,
                    found_from: None,
                };
                stacks.set(&key, written, SETTLED_AFTER, now);
            }
        }
    }
}

#[cfg(test)]
mod clickhouse_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ttl_cache::ManualClock;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn stack(project_id: &str, frames: &[&str]) -> ProfileStackV1 {
        ProfileStackV1 {
            project_id: project_id.to_string(),
            stacktrace_hash: frames.join(PROFILE_STACK_FRAME_SEPARATOR),
            stacktrace: frames.iter().map(ToString::to_string).collect(),
            retention_date: "2098-12-24 00:00:00".to_string(),
        }
    }

    /// Until when the request stores `main` of `project`, for samples that are kept until `text`.
    fn stored_for(
        request: &mut StacksOfRequest<'_>,
        project: &str,
        text: &str,
    ) -> Result<Option<String>, chrono::ParseError> {
        let row = request.row(stack(project, &["main", "run"]), text.parse()?);
        Ok(row.map(|row| row.retention_date))
    }

    /// A sample of `stack`, with its frames.
    fn sample_of(stack: &ProfileStackV1) -> Result<ProfileSampleItemV3, serde_json::Error> {
        serde_json::from_value(serde_json::json!({
            "_id": "", "createdAt": "", "projectId": stack.project_id, "primaryEntityId": "",
            "primaryEntityType": null, "profileId": "", "time": "", "timeUnixNano": 0,
            "stacktrace": stack.stacktrace, "stacktraceHash": stack.stacktrace_hash,
            "frameTypes": [], "value": 1, "profileType": "cpu", "labels": {}, "entityKeys": [],
            "serviceEntityKey": "", "hostEntityKey": "", "k8sPodEntityKey": "",
            "k8sNodeEntityKey": "", "k8sClusterEntityKey": "", "containerEntityKey": "",
            "retentionDate": "",
        }))
    }

    /// Whether a sample of `stack` that is kept until `text` goes without its frames.
    fn goes_without_frames(
        stored: &StoredStacks,
        stack: &ProfileStackV1,
        text: &str,
    ) -> Result<bool, Box<dyn std::error::Error>> {
        Ok(stored.have_frames_of(&sample_of(stack)?, text.parse()?))
    }

    /// Stores `stack` for samples that are kept until `text`, as far as the write-ahead log, and
    /// answers with its row as the log holds it.
    fn write(
        stored: &StoredStacks,
        stack: &ProfileStackV1,
        text: &str,
    ) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        let mut request = stored.of_request();
        let row = request.row(stack.clone(), text.parse()?);
        request.remember();
        let row = row.ok_or("the stack is stored already")?;
        Ok(format!("{}\n", serde_json::to_string(&row)?).into_bytes())
    }

    /// 1 January 2099 is a Thursday, as 1 January 1970 was: the end of a week.
    #[test]
    fn a_stack_is_stored_again_only_for_samples_that_are_kept_longer() -> TestResult {
        let stored = StoredStacks::new(ManualClock::new());
        let end_of_week = Some("2099-01-01 00:00:00".to_string());

        let mut fails = stored.of_request();
        assert_eq!(
            stored_for(&mut fails, "shop", "2098-12-23T00:00:01Z")?,
            end_of_week
        );
        assert_eq!(
            stored_for(&mut fails, "shop", "2098-12-30T00:00:00Z")?,
            None
        );
        drop(fails);

        // What a request could not store is not remembered.
        let mut first = stored.of_request();
        assert_eq!(
            stored_for(&mut first, "shop", "2098-12-23T00:00:01Z")?,
            end_of_week
        );
        first.remember();

        let mut next = stored.of_request();
        assert_eq!(stored_for(&mut next, "shop", "2098-12-30T00:00:00Z")?, None);
        assert_eq!(
            stored_for(&mut next, "bank", "2098-12-30T00:00:00Z")?,
            end_of_week
        );
        assert_eq!(
            stored_for(&mut next, "shop", "2098-12-30T00:00:01Z")?,
            Some("2099-01-08 00:00:00".to_string())
        );
        next.remember();

        // The samples of another service may be kept for less long.
        let mut last = stored.of_request();
        assert_eq!(stored_for(&mut last, "shop", "2098-12-23T00:00:01Z")?, None);
        assert_eq!(stored_for(&mut last, "shop", "2099-01-06T00:00:00Z")?, None);
        Ok(())
    }

    /// Two stacks can have the hash of one whose frame has the character that joins them.
    #[test]
    fn a_stack_whose_hash_may_be_that_of_another_is_not_stored() -> TestResult {
        let clock = ManualClock::new();
        let stored = StoredStacks::new(clock.clone());
        let mut request = stored.of_request();
        let text = "2098-12-23T00:00:01Z";
        let until: DateTime<Utc> = text.parse()?;
        assert!(request
            .row(stack("shop", &["operator|", "run"]), until)
            .is_none());
        assert!(request.row(stack("shop", &[]), until).is_none());
        assert!(request.row(stack("shop", &["run"]), until).is_some());
        drop(request);

        // Its samples keep their frames, also when the other stack is stored under that hash.
        let (one, other) = (stack("shop", &["a", "b"]), stack("shop", &["a|b"]));
        assert_eq!(one.stacktrace_hash, other.stacktrace_hash);
        let row = write(&stored, &one, text)?;
        stored.on_flushed(TABLE_PROFILE_STACK_V1, &row);
        clock.advance(SETTLED_AFTER);
        assert!(goes_without_frames(&stored, &one, text)?);
        assert!(!goes_without_frames(&stored, &other, text)?);
        assert!(!goes_without_frames(&stored, &stack("shop", &[]), text)?);
        Ok(())
    }

    #[test]
    fn a_sample_goes_without_its_frames_ten_minutes_after_clickhouse_took_its_stack() -> TestResult
    {
        let clock = ManualClock::new();
        let stored = StoredStacks::new(clock.clone());
        let main = stack("shop", &["main", "run"]);
        let text = "2098-12-23T00:00:01Z";
        assert!(!goes_without_frames(&stored, &main, text)?, "never stored");

        let row = write(&stored, &main, text)?;
        clock.advance(SETTLED_AFTER);
        assert!(!goes_without_frames(&stored, &main, text)?, "only written");

        stored.on_flushed(TABLE_PROFILE_STACK_V1, &row);
        assert!(!goes_without_frames(&stored, &main, text)?, "just taken");
        clock.advance(SETTLED_AFTER - Duration::from_millis(1));
        assert!(!goes_without_frames(&stored, &main, text)?, "too early");
        // It is written once more by another server: the first row counts.
        stored.on_flushed(TABLE_PROFILE_STACK_V1, &row);
        clock.advance(Duration::from_millis(1));
        assert!(goes_without_frames(&stored, &main, text)?);

        // The stack is kept until 1 January: long enough for what leaves the disk by then.
        assert!(goes_without_frames(&stored, &main, "2098-12-30T00:00:00Z")?);
        assert!(!goes_without_frames(
            &stored,
            &main,
            "2098-12-30T00:00:01Z"
        )?);
        // Another project has not stored it, and this one no other stack.
        assert!(!goes_without_frames(
            &stored,
            &stack("bank", &["main", "run"]),
            text
        )?);
        assert!(!goes_without_frames(
            &stored,
            &stack("shop", &["main"]),
            text
        )?);
        Ok(())
    }

    /// The parts of a large request are drained while it is still read.
    #[test]
    fn a_stack_may_be_taken_before_its_request_is_done() -> TestResult {
        let clock = ManualClock::new();
        let stored = StoredStacks::new(clock.clone());
        let main = stack("shop", &["main", "run"]);
        let text = "2098-12-23T00:00:01Z";
        let mut request = stored.of_request();
        let row = request.row(main.clone(), text.parse()?);
        let row = serde_json::to_vec(&row.ok_or("it is not stored yet")?)?;
        stored.on_flushed(TABLE_PROFILE_STACK_V1, &row);
        request.remember();
        clock.advance(SETTLED_AFTER);
        assert!(goes_without_frames(&stored, &main, text)?);
        Ok(())
    }

    /// ClickHouse refused it, or a job that stored it failed and is run again.
    #[test]
    fn a_stack_that_clickhouse_does_not_take_is_stored_again() -> TestResult {
        let clock = ManualClock::new();
        let stored = StoredStacks::new(clock.clone());
        let main = stack("shop", &["main", "run"]);
        let text = "2098-12-23T00:00:01Z";
        write(&stored, &main, text)?;
        clock.advance(SETTLED_AFTER);
        assert!(write(&stored, &main, text).is_err(), "it is on its way");
        clock.advance(Duration::from_millis(1));
        write(&stored, &main, text)?;
        assert!(!goes_without_frames(&stored, &main, text)?);
        Ok(())
    }

    /// The row that is kept for less long goes at the end of its week.
    #[test]
    fn a_stack_stored_for_longer_counts_once_clickhouse_took_that_row() -> TestResult {
        let clock = ManualClock::new();
        let stored = StoredStacks::new(clock.clone());
        let main = stack("shop", &["main", "run"]);
        let (short, long) = ("2098-12-23T00:00:01Z", "2098-12-30T00:00:01Z");
        let for_short = write(&stored, &main, short)?;
        stored.on_flushed(TABLE_PROFILE_STACK_V1, &for_short);
        clock.advance(SETTLED_AFTER);
        assert!(goes_without_frames(&stored, &main, short)?);

        let for_long = write(&stored, &main, long)?;
        // Another server stores it for less long meanwhile.
        stored.on_flushed(TABLE_PROFILE_STACK_V1, &for_short);
        clock.advance(SETTLED_AFTER);
        assert!(!goes_without_frames(&stored, &main, long)?);
        stored.on_flushed(TABLE_PROFILE_STACK_V1, &for_long);
        clock.advance(SETTLED_AFTER);
        assert!(goes_without_frames(&stored, &main, long)?);
        assert!(goes_without_frames(&stored, &main, short)?);
        Ok(())
    }

    #[test]
    fn only_rows_of_stacks_are_remembered() -> TestResult {
        let clock = ManualClock::new();
        let stored = StoredStacks::new(clock.clone());
        let main = stack("shop", &["main", "run"]);
        let row = serde_json::to_string(&main)?;
        stored.on_flushed("ProfileSampleItemV3", row.as_bytes());
        let undated = row.replace("2098-12-24 00:00:00", "never");
        let past = row.replace("2098", "1998");
        stored.on_flushed(
            TABLE_PROFILE_STACK_V1,
            format!("\n{{}}\n{undated}\n{past}\n").as_bytes(),
        );
        clock.advance(SETTLED_AFTER);
        assert!(!goes_without_frames(
            &stored,
            &main,
            "1998-12-20T00:00:00Z"
        )?);
        assert!(!goes_without_frames(
            &stored,
            &main,
            "2098-12-16T00:00:00Z"
        )?);

        stored.on_flushed(TABLE_PROFILE_STACK_V1, row.as_bytes());
        clock.advance(SETTLED_AFTER);
        assert!(goes_without_frames(&stored, &main, "2098-12-16T00:00:00Z")?);
        Ok(())
    }
}
