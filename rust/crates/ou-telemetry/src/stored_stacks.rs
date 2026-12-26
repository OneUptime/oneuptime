//! Which call stacks of profiles this server has stored (Node's `ProfileStackStore`).
//!
//! The frames of a stack are stored once for each project, by the hash that its samples name, and
//! most stacks come again with every profile. So a server remembers which ones it has stored and
//! until when they are kept, and stores one again only for samples that are kept longer. All
//! servers keep a stack until the end of the same week: their rows are in one partition, where
//! ClickHouse folds them.
//!
//! Each sample still has its frames, too. So nobody misses a row that is lost after it was stored.

use crate::otlp_codec::{format_ch_datetime, ProfileStackV1, PROFILE_STACK_FRAME_SEPARATOR};
use crate::ttl_cache::TtlCache;
use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// The most stacks that are remembered (`MAX_REMEMBERED_PROFILE_STACKS`).
const MOST_REMEMBERED: usize = 100_000;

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

/// The stacks that this server has stored, each with the time until which it is kept.
#[derive(Debug)]
pub(crate) struct StoredStacks(Mutex<TtlCache<i64>>);

impl Default for StoredStacks {
    fn default() -> Self {
        Self(Mutex::new(TtlCache::new(MOST_REMEMBERED)))
    }
}

impl StoredStacks {
    /// For the stacks of one request.
    pub(crate) fn of_request(&self) -> StacksOfRequest<'_> {
        StacksOfRequest {
            stored: self,
            new: HashMap::new(),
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
    /// that is kept for long enough is stored, or where the hash may be another stack's, too. It
    /// joins the frames with a character that a frame of `stack` has itself then.
    pub(crate) fn row(
        &mut self,
        stack: ProfileStackV1,
        samples_until: DateTime<Utc>,
    ) -> Option<ProfileStackV1> {
        let frames = &stack.stacktrace;
        let is_joined_with = |frame: &String| frame.contains(PROFILE_STACK_FRAME_SEPARATOR);
        if frames.is_empty() || frames.iter().any(is_joined_with) {
            return None;
        }
        let until = kept_until(samples_until);
        let retention_date = format_ch_datetime(DateTime::from_timestamp(until, 0)?);
        let key = format!("{}:{}", stack.project_id, stack.stacktrace_hash);
        let stored = self.new.get(&key).copied();
        let stored = stored.or_else(|| self.stored.0.lock().get(&key, Instant::now()));
        if stored.is_some_and(|stored| stored >= until) {
            return None;
        }
        self.new.insert(key, until);
        Some(ProfileStackV1 {
            retention_date,
            ..stack
        })
    }

    /// Remembers what the request stored, once its rows are stored.
    pub(crate) fn remember(self) {
        let (now, at) = (Utc::now().timestamp(), Instant::now());
        let mut stored = self.stored.0.lock();
        for (key, until) in self.new {
            // Another request may have stored it for longer meanwhile.
            let until = stored.get(&key, at).map_or(until, |other| other.max(until));
            let left = u64::try_from(until - now).unwrap_or(0);
            stored.set(&key, until, Duration::from_secs(left), at);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    /// 1 January 2099 is a Thursday, as 1 January 1970 was: the end of a week.
    #[test]
    fn a_stack_is_stored_again_only_for_samples_that_are_kept_longer() -> TestResult {
        let stored = StoredStacks::default();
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
        let stored = StoredStacks::default();
        let mut request = stored.of_request();
        let until: DateTime<Utc> = "2098-12-23T00:00:01Z".parse()?;
        assert!(request
            .row(stack("shop", &["operator|", "run"]), until)
            .is_none());
        assert!(request.row(stack("shop", &[]), until).is_none());
        assert!(request.row(stack("shop", &["run"]), until).is_some());
        Ok(())
    }
}
