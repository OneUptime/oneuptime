//! Service hours: when a service is promised to work, such as a shop's Monday to Saturday from
//! 08:00 to 20:00, and what of a period counts because of them.
//!
//! Uptime and service level objectives can be measured over service hours alone: an outage while
//! the shop is closed costs nothing, and a night without one earns nothing. They measure, they
//! never silence: checks, incidents and alerts go on around the clock.
//!
//! Whoever measures asks [`CountedTime`] which parts of a stretch count. Without service hours that
//! is the stretch itself, so every figure is what it was before there were any.
//!
//! A window opens and closes when the clock of the hours' time zone reads its times: Saturday 22:00
//! to Sunday 06:00 lasts seven hours when the clocks go forward that night, and nine when they go
//! back. A time the clock skips is as much later as it skips, and of one it reads twice the first
//! is meant. A holiday is closed from midnight to midnight.

use crate::weekly_windows::{
    hours_problem, known_zone, minute_of_day, minute_of_week, RestrictionTimes, RestrictionType,
};
use chrono::{DateTime, Datelike, Days, NaiveDate, NaiveTime, TimeDelta, Utc};
use ou_tz::Tz;
use serde_json::{Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use std::borrow::Cow;
use uuid::Uuid;

const MINUTES_IN_A_DAY: i64 = 24 * 60;
const MINUTES_IN_A_WEEK: i64 = 7 * MINUTES_IN_A_DAY;

/// A stretch of time: its first moment, and the first moment after it.
pub type Period = (DateTime<Utc>, DateTime<Utc>);

/// A window of the week on a clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Window {
    /// When it opens, from Monday 00:00.
    opens: TimeDelta,
    /// How long the clock runs until it closes: less than a week.
    lasts: TimeDelta,
}

/// When a service is promised to work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceHours {
    /// As they are stored.
    written: Value,
    windows: Vec<Window>,
    zone: Tz,
    /// The first and the last day of each holiday.
    holidays: Vec<(NaiveDate, NaiveDate)>,
}

impl ServiceHours {
    /// The service hours of a record: `hours` as they are stored, in `timezone`, without the
    /// holidays of `calendar`. `None` is around the clock: there are none, or none that open.
    pub async fn load(
        pool: &PgPool,
        hours: Option<&Value>,
        timezone: Option<&str>,
        calendar: Option<Uuid>,
    ) -> Result<Option<Self>, sqlx::Error> {
        let Some(mut read) = Self::read(hours, timezone) else {
            return Ok(None);
        };
        if let Some(calendar) = calendar {
            let holidays: Vec<(String, String)> = sqlx::query_as(
                r#"SELECT h."startsOn", h."endsOn"
                   FROM "Holiday" h
                   JOIN "HolidayCalendar" c ON c."_id" = h."holidayCalendarId"
                   WHERE c."_id" = $1 AND c."deletedAt" IS NULL AND h."deletedAt" IS NULL"#,
            )
            .bind(calendar)
            .fetch_all(pool)
            .await?;
            read.holidays = holidays
                .iter()
                .filter_map(|(first, last)| Some((first.parse().ok()?, last.parse().ok()?)))
                .collect();
        }
        Ok(Some(read))
    }

    /// [`Self::load`] of a record whose three columns of service hours `row` has.
    pub async fn of_row(pool: &PgPool, row: &PgRow) -> Result<Option<Self>, sqlx::Error> {
        let hours: Option<Value> = row.try_get("serviceHours")?;
        let timezone: Option<String> = row.try_get("serviceHoursTimezone")?;
        let calendar = row.try_get("serviceHoursHolidayCalendarId")?;
        Self::load(pool, hours.as_ref(), timezone.as_deref(), calendar).await
    }

    /// The name of the time zone they are in.
    pub fn timezone(&self) -> &'static str {
        self.zone.name()
    }

    /// What a page is told of them, to say which hours its numbers are measured over: the hours,
    /// their time zone, and whether holidays are left out of them. Not which calendar those are
    /// from, which not every reader may know.
    pub fn told(&self) -> Map<String, Value> {
        let mut told = Map::new();
        told.insert("serviceHours".to_string(), self.written.clone());
        told.insert("serviceHoursTimezone".to_string(), self.timezone().into());
        if !self.holidays.is_empty() {
            told.insert("serviceHoursExceptHolidays".to_string(), true.into());
        }
        told
    }

    /// The time zone of the service hours of `record`, for who says what its numbers are measured
    /// over; `None` around the clock.
    pub fn timezone_of(record: &Map<String, Value>) -> Option<&'static str> {
        let timezone = record.get("serviceHoursTimezone").and_then(Value::as_str);
        Self::read(record.get("serviceHours"), timezone).map(|hours| hours.timezone())
    }

    /// `hours` as they are stored, in `timezone`.
    fn read(hours: Option<&Value>, timezone: Option<&str>) -> Option<Self> {
        if hours_problem(hours, timezone).is_some() {
            return None;
        }
        let zone = known_zone(timezone)?;
        let written = hours?.clone();
        let hours = RestrictionTimes::read(hours)?;
        let window = |opens: i64, lasts: i64| Window {
            opens: TimeDelta::minutes(opens),
            lasts: TimeDelta::minutes(lasts),
        };
        let windows = match hours.restriction_type {
            RestrictionType::None => return None,
            RestrictionType::Daily => {
                let opens = minute_of_day(hours.day.get("startTime"), zone)?;
                let closes = minute_of_day(hours.day.get("endTime"), zone)?;
                let lasts = (closes - opens).rem_euclid(MINUTES_IN_A_DAY);
                (0..7)
                    .map(|day| window(day * MINUTES_IN_A_DAY + opens, lasts))
                    .collect()
            }
            RestrictionType::Weekly => hours
                .weekly
                .iter()
                .filter_map(|written| {
                    let opens = minute_of_week(written.get("startTime"), zone)?;
                    let closes = minute_of_week(written.get("endTime"), zone)?;
                    Some(window(
                        opens,
                        (closes - opens).rem_euclid(MINUTES_IN_A_WEEK),
                    ))
                })
                .collect(),
        };
        Some(Self {
            written,
            windows,
            zone,
            holidays: Vec::new(),
        })
    }

    /// The stretches of `period` in which the service is promised to work, in order.
    fn open_in(&self, period: Period) -> Vec<Period> {
        let day_on_the_clock = |at: DateTime<Utc>| at.with_timezone(&self.zone).date_naive();
        let at_midnight = |day: NaiveDate| self.zone.moment_of(day.and_time(NaiveTime::MIN));
        let (first, last) = (day_on_the_clock(period.0), day_on_the_clock(period.1));

        let mut open = Vec::new();
        // A window that opened the week before may be open still.
        let days_back = u64::from(first.weekday().num_days_from_monday()) + 7;
        let mut monday = first.checked_sub_days(Days::new(days_back));
        while let Some(week) = monday.filter(|week| *week <= last) {
            for window in &self.windows {
                let opens = week
                    .and_time(NaiveTime::MIN)
                    .checked_add_signed(window.opens);
                let closes = opens.and_then(|opens| opens.checked_add_signed(window.lasts));
                if let Some((opens, closes)) = opens.zip(closes) {
                    open.push((self.zone.moment_of(opens), self.zone.moment_of(closes)));
                }
            }
            monday = week.checked_add_days(Days::new(7));
        }

        let closed = self
            .holidays
            .iter()
            .filter_map(|(first, last)| Some((at_midnight(*first), at_midnight(last.succ_opt()?))));
        let beyond = [
            (DateTime::<Utc>::MIN_UTC, period.0),
            (period.1, DateTime::<Utc>::MAX_UTC),
        ];
        without(joined(open), &joined(closed.chain(beyond).collect()))
    }
}

/// `stretches` in order, those that overlap or touch as one.
fn joined(mut stretches: Vec<Period>) -> Vec<Period> {
    stretches.sort_unstable();
    let mut joined: Vec<Period> = Vec::with_capacity(stretches.len());
    for (from, to) in stretches {
        match joined.last_mut() {
            Some(last) if from <= last.1 => last.1 = last.1.max(to),
            _ => joined.push((from, to)),
        }
    }
    joined
}

/// What `taken` leaves of `stretches`, both in order.
fn without(stretches: Vec<Period>, taken: &[Period]) -> Vec<Period> {
    let mut left = Vec::with_capacity(stretches.len());
    for (mut from, to) in stretches {
        let first = taken.partition_point(|taken| taken.1 <= from);
        for &(begins, ends) in taken[first..].iter().take_while(|taken| taken.0 < to) {
            if from < begins {
                left.push((from, begins));
            }
            from = ends;
        }
        if from < to {
            left.push((from, to));
        }
    }
    left
}

/// All time, as one stretch.
const ALL_TIME: &[Period] = &[(DateTime::<Utc>::MIN_UTC, DateTime::<Utc>::MAX_UTC)];

/// The time that counts: all of it, or the service hours of a period.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CountedTime(Cow<'static, [Period]>);

impl CountedTime {
    /// All time.
    pub const AROUND_THE_CLOCK: Self = Self(Cow::Borrowed(ALL_TIME));

    /// What of `period` counts for a record with these service hours; all time for one without.
    pub fn in_period(hours: Option<&ServiceHours>, period: Period) -> Self {
        hours.map_or(Self::AROUND_THE_CLOCK, |hours| {
            Self(Cow::Owned(hours.open_in(period)))
        })
    }

    /// Whether all time counts, as it does for a record without service hours.
    pub fn is_around_the_clock(&self) -> bool {
        matches!(self.0, Cow::Borrowed(_))
    }

    /// The stretches that count, in order. None of them touch.
    pub fn stretches(&self) -> &[Period] {
        &self.0
    }

    /// The parts of `stretch` that count, in order: all of it as one around the clock.
    pub fn parts_of(&self, (from, to): Period) -> impl Iterator<Item = Period> + '_ {
        let first = self.0.partition_point(|open| open.1 <= from);
        self.0[first..]
            .iter()
            .take_while(move |open| open.0 < to)
            .map(move |open| (open.0.max(from), open.1.min(to)))
    }

    /// How much of `stretch` counts.
    pub fn of(&self, stretch: Period) -> TimeDelta {
        self.parts_of(stretch).map(|(from, to)| to - from).sum()
    }

    /// Whether `at` counts.
    pub fn holds(&self, at: DateTime<Utc>) -> bool {
        let next = self.0.partition_point(|open| open.1 <= at);
        self.0.get(next).is_some_and(|open| open.0 <= at)
    }

    /// Up to when time had counted at `at`: `at` itself while it counts, else the end of the last
    /// stretch before it that did. `None` when none of the period before it counts.
    pub fn counted_until(&self, at: DateTime<Utc>) -> Option<DateTime<Utc>> {
        self.begun_before(at).last().map(|open| open.1.min(at))
    }

    /// From when to `end` as much time counts as `length` says. `None` when less of the period
    /// before `end` does.
    pub fn back_from(&self, end: DateTime<Utc>, length: TimeDelta) -> Option<DateTime<Utc>> {
        let mut left = length;
        for &(from, to) in self.begun_before(end).iter().rev() {
            let to = to.min(end);
            if left <= to - from {
                return Some(to - left);
            }
            left -= to - from;
        }
        None
    }

    /// The stretches that began before `at`.
    fn begun_before(&self, at: DateTime<Utc>) -> &[Period] {
        &self.0[..self.0.partition_point(|open| open.0 < at)]
    }
}

#[cfg(any(test, feature = "testing"))]
pub mod testing;
#[cfg(test)]
mod tests;
