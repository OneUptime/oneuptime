//! The reads of the holiday calendars' links: the one place that reads a link and keeps what it
//! gave, for the daily job as for Read now.
//!
//! A calendar is claimed before it is read, so that of two readers that reach it together one reads
//! it. What a read gave is compared with the holidays the calendar has from its link then, whatever
//! read it last, and kept only while the calendar still has the link that was read.

use crate::live_notifications::parse_calendar_read_error;
use crate::pg::PgOnCallStore;
use crate::schedule_math::HolidayDates;
use crate::state::{
    DomainClock, DomainError, HolidayCalendarRead, HolidayCalendarRecord, NotificationDispatcher,
    OnCallStore, SystemClock,
};
use chrono::{Duration, Utc};
use ou_runtime::job_places::WaitsOutside;
use ou_workers::execution::JobDeadline;
use std::time::{Duration as StdDuration, Instant};

/// How long after a read a link is read again.
const READ_AGAIN_AFTER: Duration = Duration::hours(24);

/// How long after a read that failed it is.
const TRIED_AGAIN_AFTER: Duration = Duration::minutes(60);

/// How long one run of the job goes on claiming calendars before it leaves the rest to the next
/// run, a minute later.
const RUN_BUDGET: StdDuration = StdDuration::from_secs(45);

/// A holiday with its name as it is kept: trimmed, of at most 100 characters, "Holiday" for one
/// without a name (Node's `HolidayCalendarUtil.fromCalendarEvents`).
fn named(holiday: HolidayDates) -> HolidayDates {
    let title = holiday.name.as_deref().unwrap_or_default().trim();
    let name: String = title.chars().take(100).collect();
    let name = match name.trim() {
        "" => "Holiday",
        name => name,
    };
    HolidayDates {
        name: Some(name.to_owned()),
        ..holiday
    }
}

/// Reads the link of a calendar that was claimed for it, and keeps what it gave: its holidays, or
/// why it could not be read. `false` where nothing is kept, as the calendar has another link by
/// then, or another read claimed it since.
pub(crate) async fn read_claimed(
    store: &dyn OnCallStore,
    links: &dyn NotificationDispatcher,
    clock: &dyn DomainClock,
    calendar: &HolidayCalendarRecord,
) -> Result<bool, DomainError> {
    let answer = links.refresh_holiday_calendar(calendar).outside().await;
    let at = clock.now();
    let (outcome, again_after) = match answer {
        Ok((holidays, _http_status)) => {
            let holidays = holidays.into_iter().map(named).collect();
            (Ok(holidays), READ_AGAIN_AFTER)
        }
        Err(error) => (Err(parse_calendar_read_error(&error)), TRIED_AGAIN_AFTER),
    };
    let read = HolidayCalendarRead {
        at,
        next_read_at: at + again_after,
        outcome,
    };
    store.keep_holiday_calendar_read(calendar, read).await
}

/// Reads the calendars whose link is due, each claimed right before, until none is left or the
/// run's time is up. How many were read.
pub(crate) async fn read_due(
    store: &PgOnCallStore,
    links: &dyn NotificationDispatcher,
    deadline: &JobDeadline,
) -> Result<u64, DomainError> {
    let started_at = Instant::now();
    let mut read = 0;
    while started_at.elapsed() < RUN_BUDGET && !deadline.has_passed() {
        let Some(calendar) = store.claim_due_holiday_calendar(Utc::now()).await? else {
            break;
        };
        match read_claimed(store, links, &SystemClock, &calendar).await {
            Ok(is_kept) => read += u64::from(is_kept),
            // It is claimed until its lease is over, and does not keep the others from being read.
            Err(error) => tracing::error!(
                calendar_id = %calendar.id,
                %error,
                "What a holiday calendar's link gave could not be kept"
            ),
        }
    }
    Ok(read)
}
