//! Recurrence rules (RRULE, RFC 5545 section 3.3.10): the times on a wall clock a rule says an
//! event happens, from its start on, in their order.
//!
//! A rule is worked out one period after another - a year, a month, a week, a day or an hour,
//! every INTERVAL of them - each period's times at once: its BY parts expand or limit them, then
//! BYSETPOS picks among them. DTSTART gives what the rule leaves open (the day of the month, the
//! time of day), and the times before it are left out.
//!
//! An event happens when it starts: the parts that only limit a rule (BYDAY in a daily one, BYMONTH
//! in a monthly one) do not hold its first time. Where a part says on which days it happens
//! instead (BYDAY in a weekly one), DTSTART is a time of the event only when the rule gives it.

use crate::component::Property;
use crate::time::Time;
use crate::zone::Zones;
use chrono::{Datelike, Duration as Span, NaiveDate, NaiveDateTime, NaiveTime, Timelike, Weekday};
use std::cell::Cell;
use std::collections::VecDeque;

/// How often a rule repeats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Frequency {
    Secondly,
    Minutely,
    Hourly,
    Daily,
    Weekly,
    Monthly,
    Yearly,
}

impl Frequency {
    fn parse(value: &str) -> Option<Self> {
        Some(match value.trim().to_ascii_uppercase().as_str() {
            "SECONDLY" => Self::Secondly,
            "MINUTELY" => Self::Minutely,
            "HOURLY" => Self::Hourly,
            "DAILY" => Self::Daily,
            "WEEKLY" => Self::Weekly,
            "MONTHLY" => Self::Monthly,
            "YEARLY" => Self::Yearly,
            _ => return None,
        })
    }
}

/// A weekday of a BYDAY part, and which one of the month or the year it is: `MO` is every one,
/// `1MO` the first, `-1SU` the last.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ByDay {
    position: i32,
    weekday: Weekday,
}

/// A recurrence rule.
#[derive(Debug, Clone)]
pub(crate) struct Rule {
    pub(crate) frequency: Frequency,
    interval: i64,
    count: Option<u64>,
    /// The last moment an occurrence may be at.
    pub(crate) until: Option<Time>,
    pub(crate) by_second: Vec<i32>,
    pub(crate) by_minute: Vec<i32>,
    pub(crate) by_hour: Vec<i32>,
    by_day: Vec<ByDay>,
    /// Precomputed 7-bit weekday mask (`1 << num_days_from_monday()`) for `O(1)` `lets_day_through`.
    by_day_weekday_mask: u8,
    by_month_day: Vec<i32>,
    /// Precomputed positive (`bit (d-1)`) and negative (`bit (abs-1)`) day-of-month bitmasks for
    /// `O(1)` `lets_day_through` without heap allocation.
    by_month_day_pos_mask: u32,
    by_month_day_neg_mask: u32,
    by_year_day: Vec<i32>,
    by_week: Vec<i32>,
    by_month: Vec<i32>,
    by_set_position: Vec<i32>,
    /// Whether `by_set_position` selects position `1` or `-1` (for `O(1)` single-item `BYSETPOS`).
    has_unit_set_position: bool,
    week_start: Weekday,
}

impl Rule {
    /// `None` for a rule that is none: a part that cannot be read, or parts that do not go
    /// together (BYMONTHDAY in a weekly rule).
    pub(crate) fn parse(value: &str) -> Option<Self> {
        let mut frequency = None;
        let mut rule = Self {
            frequency: Frequency::Daily,
            interval: 1,
            count: None,
            until: None,
            by_second: Vec::new(),
            by_minute: Vec::new(),
            by_hour: Vec::new(),
            by_day: Vec::new(),
            by_day_weekday_mask: 0,
            by_month_day: Vec::new(),
            by_month_day_pos_mask: 0,
            by_month_day_neg_mask: 0,
            by_year_day: Vec::new(),
            by_week: Vec::new(),
            by_month: Vec::new(),
            by_set_position: Vec::new(),
            has_unit_set_position: false,
            week_start: Weekday::Mon,
        };
        for part in value.split(';').filter(|part| !part.trim().is_empty()) {
            let (name, value) = part.split_once('=')?;
            let value = value.trim();
            match name.trim().to_ascii_uppercase().as_str() {
                "FREQ" => frequency = Some(Frequency::parse(value)?),
                // Some write an interval of 0, and mean every one.
                "INTERVAL" => rule.interval = value.parse::<i64>().ok()?.max(1),
                "COUNT" => rule.count = Some(value.parse().ok()?).filter(|count| *count > 0),
                "UNTIL" => {
                    let until = Time::parse(value, &Property::default(), &Zones::default())?;
                    rule.until = Some(until);
                }
                "BYSECOND" => rule.by_second = numbers(value, 0, 60)?,
                "BYMINUTE" => rule.by_minute = numbers(value, 0, 59)?,
                "BYHOUR" => rule.by_hour = numbers(value, 0, 23)?,
                "BYDAY" => {
                    let mut parsed: Vec<ByDay> =
                        value.split(',').map(parse_by_day).collect::<Option<_>>()?;
                    parsed.sort_unstable_by_key(|b| (b.weekday.num_days_from_monday(), b.position));
                    parsed.dedup();
                    rule.by_day_weekday_mask = parsed.iter().fold(0u8, |mask, b| {
                        mask | (1u8 << b.weekday.num_days_from_monday())
                    });
                    rule.by_day = parsed;
                }
                "BYMONTHDAY" => {
                    let parsed = positions(value, 31)?;
                    let (mut pos_mask, mut neg_mask) = (0u32, 0u32);
                    for &d in &parsed {
                        if (1..=31).contains(&d) {
                            pos_mask |= 1u32 << (d - 1);
                        } else if (-31..=-1).contains(&d) {
                            neg_mask |= 1u32 << (d.unsigned_abs() - 1);
                        }
                    }
                    rule.by_month_day_pos_mask = pos_mask;
                    rule.by_month_day_neg_mask = neg_mask;
                    rule.by_month_day = parsed;
                }
                "BYYEARDAY" => rule.by_year_day = positions(value, 366)?,
                "BYWEEKNO" => rule.by_week = positions(value, 53)?,
                "BYMONTH" => rule.by_month = numbers(value, 1, 12)?,
                "BYSETPOS" => {
                    let parsed = positions(value, 366)?;
                    rule.has_unit_set_position = parsed.iter().any(|&p| p == 1 || p == -1);
                    rule.by_set_position = parsed;
                }
                "WKST" => rule.week_start = parse_weekday(value)?,
                // A part nobody knows says nothing.
                _ => {}
            }
        }
        rule.frequency = frequency?;
        rule.fits_together().then_some(rule)
    }

    /// The rule without the parts that limit its times, which the first of them is not held to;
    /// `None` when it has none. The others expand a period to more times.
    fn without_limits(&self) -> Option<Self> {
        let limits_days = matches!(self.frequency, Frequency::Hourly | Frequency::Daily);
        let is_limited = match self.frequency {
            Frequency::Yearly => false,
            _ => {
                !self.by_month.is_empty()
                    || limits_days && !(self.by_day.is_empty() && self.by_month_day.is_empty())
                    || self.frequency == Frequency::Hourly && !self.by_hour.is_empty()
            }
        };
        if !is_limited {
            return None;
        }
        let mut unlimited = self.clone();
        unlimited.by_month.clear();
        if limits_days {
            unlimited.by_day.clear();
            unlimited.by_day_weekday_mask = 0;
            unlimited.by_month_day.clear();
            unlimited.by_month_day_pos_mask = 0;
            unlimited.by_month_day_neg_mask = 0;
        }
        if self.frequency == Frequency::Hourly {
            unlimited.by_hour.clear();
        }
        Some(unlimited)
    }

    /// Whether the rule's parts go together, as RFC 5545 says which do.
    fn fits_together(&self) -> bool {
        let is_yearly = self.frequency == Frequency::Yearly;
        let names_weeks = !self.by_week.is_empty();
        let names_year_days = !self.by_year_day.is_empty();
        let names_month_days = !self.by_month_day.is_empty();
        let positions_in_month = self.by_day.iter().all(|day| day.position.abs() <= 5);
        (is_yearly || !(names_weeks || names_year_days))
            && !(names_year_days && (names_weeks || names_month_days || !self.by_month.is_empty()))
            && !(names_weeks && names_month_days)
            && !(self.frequency == Frequency::Weekly && names_month_days)
            && (self.frequency != Frequency::Monthly || positions_in_month)
    }

    /// The times of an event that starts at `start` - a date's midnight, for a `is_date` one -
    /// that the rule gives, none past `horizon`.
    pub(crate) fn occurrences<'r>(
        &'r self,
        start: NaiveDateTime,
        is_date: bool,
        horizon: NaiveDateTime,
        periods_left: &'r Cell<u64>,
    ) -> Occurrences<'r> {
        let (cached_times_of_day, cached_subhour_offsets, exceeds_time_cap) = if is_date {
            (Some(vec![Span::zero()]), None, false)
        } else if matches!(
            self.frequency,
            Frequency::Hourly | Frequency::Minutely | Frequency::Secondly
        ) {
            match self.subhour_offsets(start) {
                Some(offsets) => (None, Some(offsets), false),
                None => (None, None, true),
            }
        } else {
            match self.times_of_day(start, None) {
                Some(times) => (Some(times), None, false),
                None => (None, None, true),
            }
        };
        Occurrences {
            rule: self,
            start,
            is_date,
            horizon,
            periods_left,
            period: 0,
            found: VecDeque::new(),
            given: 0,
            cached_times_of_day,
            cached_subhour_offsets,
            exceeds_time_cap,
        }
    }

    /// Whether the rule's BYMONTH and, when a period is a day or less, its BYMONTHDAY and BYDAY
    /// let `day` through (O(1) bitmask checks with zero heap allocation).
    fn lets_day_through(&self, day: NaiveDate) -> bool {
        self.is_in_months(day)
            && self.matches_month_day(day)
            && (self.by_day_weekday_mask == 0
                || (self.by_day_weekday_mask & (1u8 << day.weekday().num_days_from_monday())) != 0)
    }

    fn matches_month_day(&self, day: NaiveDate) -> bool {
        if self.by_month_day.is_empty() {
            return true;
        }
        let d = day.day();
        if (1..=31).contains(&d) && (self.by_month_day_pos_mask & (1u32 << (d - 1))) != 0 {
            return true;
        }
        if self.by_month_day_neg_mask != 0 {
            let month_len = first_of_next_month(day.year(), day.month())
                .and_then(|next| next.pred_opt())
                .map_or(31, |last| last.day());
            let from_end = month_len.saturating_sub(d) + 1;
            if (1..=31).contains(&from_end)
                && (self.by_month_day_neg_mask & (1u32 << (from_end - 1))) != 0
            {
                return true;
            }
        }
        false
    }

    fn is_in_months(&self, day: NaiveDate) -> bool {
        self.by_month.is_empty() || self.by_month.iter().any(|month| is_month(*month, day))
    }

    /// The days a month of a monthly rule, or one named in a yearly one, has.
    fn days_of_month(&self, year: i32, month: u32, start: NaiveDate) -> Vec<NaiveDate> {
        match (self.by_day.is_empty(), self.by_month_day.is_empty()) {
            (true, true) => NaiveDate::from_ymd_opt(year, month, start.day())
                .into_iter()
                .collect(),
            (true, false) => month_days(year, month, &self.by_month_day),
            (false, is_any_day) => {
                let days = days_between(
                    NaiveDate::from_ymd_opt(year, month, 1),
                    first_of_next_month(year, month),
                );
                positioned(&days, &self.by_day)
                    .into_iter()
                    .filter(|day| is_any_day || self.matches_month_day(*day))
                    .collect()
            }
        }
    }

    /// The days a year of a yearly rule has.
    fn days_of_year(&self, year: i32, start: NaiveDate) -> Vec<NaiveDate> {
        if !self.by_week.is_empty() {
            return self.days_of_weeks(year, start);
        }
        let of_year = || {
            days_between(
                NaiveDate::from_ymd_opt(year, 1, 1),
                year.checked_add(1)
                    .and_then(|next| NaiveDate::from_ymd_opt(next, 1, 1)),
            )
        };
        if !self.by_year_day.is_empty() {
            let days = of_year();
            return self
                .by_year_day
                .iter()
                .filter_map(|position| at_position(&days, *position))
                .filter(|day| {
                    self.by_day.is_empty()
                        || self.by_day.iter().any(|by| by.weekday == day.weekday())
                })
                .collect();
        }
        if !self.by_month.is_empty() {
            return self
                .by_month
                .iter()
                .filter_map(|month| u32::try_from(*month).ok())
                .flat_map(|month| self.days_of_month(year, month, start))
                .collect();
        }
        if self.by_day.is_empty() {
            // The day of the month it names, or DTSTART's, in DTSTART's month.
            return self.days_of_month(year, start.month(), start);
        }
        positioned(&of_year(), &self.by_day)
            .into_iter()
            .filter(|day| self.matches_month_day(*day))
            .collect()
    }

    /// The days of the weeks of `year` a yearly rule names by number: the first is the first
    /// with four days of the year in it.
    fn days_of_weeks(&self, year: i32, start: NaiveDate) -> Vec<NaiveDate> {
        let first_week = |year: i32| {
            NaiveDate::from_ymd_opt(year, 1, 4).map(|day| start_of_week(day, self.week_start))
        };
        let next = year.checked_add(1).and_then(first_week);
        let (Some(first), Some(next)) = (first_week(year), next) else {
            return Vec::new();
        };
        let weeks: Vec<NaiveDate> = first.iter_weeks().take_while(|week| *week < next).collect();
        self.by_week
            .iter()
            .filter_map(|position| at_position(&weeks, *position))
            .flat_map(|week| week.iter_days().take(7))
            .filter(|day| self.is_in_months(*day))
            .filter(|day| {
                if self.by_day.is_empty() {
                    day.weekday() == start.weekday()
                } else {
                    self.by_day.iter().any(|by| by.weekday == day.weekday())
                }
            })
            .collect()
    }

    /// The minute/second offsets within an hour, bounded by `MAX_TIMES_OF_DAY` before allocation.
    fn subhour_offsets(&self, start: NaiveDateTime) -> Option<Vec<Span>> {
        let minutes = or_start(&self.by_minute, start.minute());
        let seconds = or_start(&self.by_second, start.second());
        let count = minutes.len().saturating_mul(seconds.len());
        if count > MAX_TIMES_OF_DAY {
            return None;
        }
        let mut offsets = Vec::with_capacity(count);
        for minute in &minutes {
            for second in &seconds {
                offsets.push(Span::seconds(minute * 60 + second));
            }
        }
        offsets.sort_unstable();
        offsets.dedup();
        Some(offsets)
    }

    /// The times of a day it happens at, in their order; every hour named, or the one given.
    /// Returns `None` if `hours x minutes x seconds` exceeds `MAX_TIMES_OF_DAY` (checked before
    /// allocation).
    fn times_of_day(&self, start: NaiveDateTime, hour: Option<u32>) -> Option<Vec<Span>> {
        let hours = match hour {
            Some(hour) => vec![i64::from(hour)],
            None => or_start(&self.by_hour, start.hour()),
        };
        let minutes = or_start(&self.by_minute, start.minute());
        let seconds = or_start(&self.by_second, start.second());
        let count = hours
            .len()
            .saturating_mul(minutes.len())
            .saturating_mul(seconds.len());
        if count > MAX_TIMES_OF_DAY {
            return None;
        }
        let mut times = Vec::with_capacity(count);
        for hour in &hours {
            for minute in &minutes {
                for second in &seconds {
                    times.push(Span::seconds(hour * 3600 + minute * 60 + second));
                }
            }
        }
        times.sort_unstable();
        times.dedup();
        Some(times)
    }

    /// Of a period's `times`, in their order, the ones BYSETPOS names - every one without it.
    fn at_set_positions(&self, times: Vec<NaiveDateTime>) -> Vec<NaiveDateTime> {
        if self.by_set_position.is_empty() || times.is_empty() {
            return times;
        }
        if times.len() == 1 {
            return if self.has_unit_set_position {
                times
            } else {
                Vec::new()
            };
        }
        let mut picked: Vec<NaiveDateTime> = self
            .by_set_position
            .iter()
            .filter_map(|position| at_position(&times, *position))
            .collect();
        picked.sort_unstable();
        picked.dedup();
        picked
    }
}

/// Hard ceiling on per-day `BYHOUR x BYMINUTE x BYSECOND` expansion so crafted sub-day rules
/// cannot allocate and sort tens of thousands of entries per period.
const MAX_TIMES_OF_DAY: usize = 1_000;
/// Hard ceiling on per-period `days x times` Cartesian candidates before allocating datetimes.
const MAX_PERIOD_CANDIDATES: usize = 10_000;

/// The times a rule gives an event, in their order ([`Rule::occurrences`]).
#[derive(Debug)]
pub(crate) struct Occurrences<'r> {
    rule: &'r Rule,
    start: NaiveDateTime,
    is_date: bool,
    horizon: NaiveDateTime,
    /// How many more periods may be worked out, of every rule of the calendar: one that never
    /// matches is looked through up to the horizon, and that may be far.
    periods_left: &'r Cell<u64>,
    /// The next period to work out.
    period: i64,
    found: VecDeque<NaiveDateTime>,
    given: u64,
    /// Precomputed times of day for non-hourly rules (avoids per-period alloc + sort).
    cached_times_of_day: Option<Vec<Span>>,
    /// Precomputed minute/second offsets for hourly rules.
    cached_subhour_offsets: Option<Vec<Span>>,
    /// Set when the rule's `BYHOUR x BYMINUTE x BYSECOND` exceeds `MAX_TIMES_OF_DAY`.
    exceeds_time_cap: bool,
}

impl Occurrences<'_> {
    /// The times of the next period; `None` once it is past the horizon. The first time of the
    /// first period is one whatever limits the rest, if it is not before the event's start.
    fn next_period(&mut self) -> Option<Vec<NaiveDateTime>> {
        if self.exceeds_time_cap {
            return None;
        }
        let period = self.period;
        self.period = self.period.checked_add(1)?;
        let mut times = self.times_of_period(self.rule, period, true)?;
        let unlimited = self.rule.without_limits().filter(|_| period == 0);
        let first = unlimited
            .and_then(|rule| self.times_of_period(&rule, period, false)?.first().copied())
            .filter(|first| *first >= self.start && !times.contains(first));
        if let Some(first) = first {
            times.push(first);
            times.sort_unstable();
        }
        Some(times)
    }

    /// The times `rule` gives in its period number `period`; `None` for one past the horizon.
    fn times_of_period(
        &self,
        rule: &Rule,
        period: i64,
        use_cached_times: bool,
    ) -> Option<Vec<NaiveDateTime>> {
        let start = self.start.date();
        let step = rule.interval.checked_mul(period)?;
        let mut hour = None;
        let days = match rule.frequency {
            Frequency::Yearly => {
                let year = i32::try_from(i64::from(start.year()).checked_add(step)?).ok()?;
                if year > self.horizon.year() {
                    return None;
                }
                // Charge multi-month / full-year day scans before filtering/short-circuiting so
                // rules that scan 365 days per year and filter to empty (or fail BYSETPOS) cannot
                // exhaust CPU, while leaving single-month VTIMEZONE DST rules (e.g. BYMONTH=3;
                // BYDAY=-1SU since 1601) at 1 step per year.
                if (rule.by_month.is_empty()
                    && (!rule.by_week.is_empty()
                        || !rule.by_year_day.is_empty()
                        || !rule.by_day.is_empty()))
                    || rule.by_month.len() > 2
                {
                    let scan_cost = 45u64;
                    self.periods_left
                        .set(self.periods_left.get().saturating_sub(scan_cost));
                    if self.periods_left.get() == 0 {
                        return None;
                    }
                }
                rule.days_of_year(year, start)
            }
            Frequency::Monthly => {
                let month = i64::from(start.year()) * 12 + i64::from(start.month0());
                let month = month.checked_add(step)?;
                let year = i32::try_from(month.div_euclid(12)).ok()?;
                let month = u32::try_from(month.rem_euclid(12)).ok()? + 1;
                if (year, month) > (self.horizon.year(), self.horizon.month()) {
                    return None;
                }
                if rule.by_month.is_empty() || rule.by_month.contains(&i32::try_from(month).ok()?) {
                    rule.days_of_month(year, month, start)
                } else {
                    Vec::new()
                }
            }
            Frequency::Weekly => {
                let week = start_of_week(start, rule.week_start)
                    .checked_add_signed(Span::try_days(step.checked_mul(7)?)?)?;
                if week > self.horizon.date() {
                    return None;
                }
                week.iter_days()
                    .take(7)
                    .filter(|day| {
                        if rule.by_day.is_empty() {
                            day.weekday() == start.weekday() && rule.is_in_months(*day)
                        } else {
                            rule.lets_day_through(*day)
                        }
                    })
                    .collect()
            }
            Frequency::Daily => {
                let day = start.checked_add_signed(Span::try_days(step)?)?;
                if day > self.horizon.date() {
                    return None;
                }
                Some(day)
                    .filter(|day| rule.lets_day_through(*day))
                    .into_iter()
                    .collect()
            }
            // A rule that steps by the minute or the second is never a calendar's event, and is
            // left out before this.
            Frequency::Hourly | Frequency::Minutely | Frequency::Secondly => {
                let first =
                    start.and_time(NaiveTime::MIN) + Span::hours(i64::from(self.start.hour()));
                let at = first.checked_add_signed(Span::try_hours(step)?)?;
                if at > self.horizon {
                    return None;
                }
                hour = Some(at.hour());
                let is_named = rule.by_hour.is_empty()
                    || rule
                        .by_hour
                        .iter()
                        .any(|named| u32::try_from(*named) == Ok(at.hour()));
                Some(at.date())
                    .filter(|day| is_named && rule.lets_day_through(*day))
                    .into_iter()
                    .collect()
            }
        };
        // Short-circuit empty-day periods immediately before touching time-of-day expansion so
        // unsatisfiable date filters (e.g. Feb 30) never perform per-period time expansion.
        if days.is_empty() {
            return Some(Vec::new());
        }
        let owned_times: Vec<Span>;
        let times: &[Span] = if self.is_date {
            static ZERO: [Span; 1] = [Span::zero()];
            &ZERO
        } else if use_cached_times {
            if let Some(cached) = self.cached_times_of_day.as_deref() {
                cached
            } else if let (Some(h), Some(subhour)) = (hour, self.cached_subhour_offsets.as_deref())
            {
                let hour_offset = Span::hours(i64::from(h));
                owned_times = subhour.iter().map(|offset| hour_offset + *offset).collect();
                &owned_times
            } else {
                owned_times = rule.times_of_day(self.start, hour)?;
                &owned_times
            }
        } else {
            owned_times = rule.times_of_day(self.start, hour)?;
            &owned_times
        };
        let candidates = days.len().saturating_mul(times.len());
        if candidates > MAX_PERIOD_CANDIDATES {
            return None;
        }
        // Charge large per-period candidate expansions and multi-item BYSETPOS scans against the
        // shared calendar period budget so CPU stays strictly bounded.
        let mut extra_work = (candidates.saturating_sub(1) / 8) as u64;
        if candidates > 1 && !rule.by_set_position.is_empty() {
            extra_work = extra_work.saturating_add((rule.by_set_position.len() / 8) as u64);
        }
        if rule.frequency == Frequency::Hourly {
            extra_work = extra_work.saturating_add(3);
        }
        if extra_work > 0 {
            self.periods_left
                .set(self.periods_left.get().saturating_sub(extra_work));
        }
        let mut found: Vec<NaiveDateTime> = days
            .iter()
            .flat_map(|day| {
                let midnight = day.and_time(NaiveTime::MIN);
                times
                    .iter()
                    .filter_map(move |time| midnight.checked_add_signed(*time))
            })
            .collect();
        found.sort_unstable();
        found.dedup();
        Some(rule.at_set_positions(found))
    }
}

impl Iterator for Occurrences<'_> {
    type Item = NaiveDateTime;

    fn next(&mut self) -> Option<NaiveDateTime> {
        if self.rule.count.is_some_and(|count| self.given >= count) {
            return None;
        }
        loop {
            while let Some(at) = self.found.pop_front() {
                if at > self.horizon {
                    return None;
                }
                if at >= self.start {
                    self.given += 1;
                    return Some(at);
                }
            }
            let left = self.periods_left.get().checked_sub(1)?;
            self.periods_left.set(left);
            self.found = self.next_period()?.into();
        }
    }
}

/// A list of numbers from `least` to `most`.
fn numbers(value: &str, least: i32, most: i32) -> Option<Vec<i32>> {
    let mut numbers = value
        .split(',')
        .map(|number| {
            let number: i32 = number.trim().parse().ok()?;
            (least..=most).contains(&number).then_some(number)
        })
        .collect::<Option<Vec<i32>>>()?;
    numbers.sort_unstable();
    numbers.dedup();
    Some(numbers)
}

/// A list of positions: the first is 1, the last -1. One of 0 is none, and is left out.
fn positions(value: &str, most: i32) -> Option<Vec<i32>> {
    let mut numbers = numbers(value, -most, most)?;
    numbers.retain(|number| *number != 0);
    Some(numbers)
}

fn parse_weekday(value: &str) -> Option<Weekday> {
    Some(match value.trim().to_ascii_uppercase().as_str() {
        "MO" => Weekday::Mon,
        "TU" => Weekday::Tue,
        "WE" => Weekday::Wed,
        "TH" => Weekday::Thu,
        "FR" => Weekday::Fri,
        "SA" => Weekday::Sat,
        "SU" => Weekday::Sun,
        _ => return None,
    })
}

/// `MO`, `1MO`, `-1SU`.
fn parse_by_day(value: &str) -> Option<ByDay> {
    let value = value.trim();
    let (position, weekday) = value.split_at_checked(value.len().checked_sub(2)?)?;
    let position = if position.is_empty() {
        0
    } else {
        position
            .parse::<i32>()
            .ok()
            .filter(|position| (1..=53).contains(&position.abs()))?
    };
    Some(ByDay {
        position,
        weekday: parse_weekday(weekday)?,
    })
}

/// The one of `values` at `position`: the first is 1, the last -1.
fn at_position<T: Copy>(values: &[T], position: i32) -> Option<T> {
    let index = usize::try_from(position.unsigned_abs()).ok()?;
    let index = if position > 0 {
        index.checked_sub(1)?
    } else {
        values.len().checked_sub(index)?
    };
    values.get(index).copied()
}

/// What a part names, or what DTSTART has when the rule has no such part.
fn or_start(named: &[i32], start: u32) -> Vec<i64> {
    if named.is_empty() {
        vec![i64::from(start)]
    } else {
        named.iter().map(|number| i64::from(*number)).collect()
    }
}

fn is_month(month: i32, day: NaiveDate) -> bool {
    u32::try_from(month) == Ok(day.month())
}

/// The first day of the week `day` is in, of weeks that start on `week_start`.
fn start_of_week(day: NaiveDate, week_start: Weekday) -> NaiveDate {
    let past = day.weekday().days_since(week_start);
    day.checked_sub_signed(Span::days(i64::from(past)))
        .unwrap_or(day)
}

fn first_of_next_month(year: i32, month: u32) -> Option<NaiveDate> {
    if month == 12 {
        NaiveDate::from_ymd_opt(year.checked_add(1)?, 1, 1)
    } else {
        NaiveDate::from_ymd_opt(year, month + 1, 1)
    }
}

/// Every day from `first` up to, not including, `end`.
fn days_between(first: Option<NaiveDate>, end: Option<NaiveDate>) -> Vec<NaiveDate> {
    let (Some(first), Some(end)) = (first, end) else {
        return Vec::new();
    };
    first.iter_days().take_while(|day| *day < end).collect()
}

/// The days of a month at `positions`, the ones it has.
fn month_days(year: i32, month: u32, positions: &[i32]) -> Vec<NaiveDate> {
    let length = first_of_next_month(year, month)
        .and_then(|next| next.pred_opt())
        .map_or(0, |last| last.day());
    let mut days: Vec<NaiveDate> = positions
        .iter()
        .filter_map(|position| {
            let day = if *position > 0 {
                position.unsigned_abs()
            } else {
                (length + 1).checked_sub(position.unsigned_abs())?
            };
            NaiveDate::from_ymd_opt(year, month, day)
        })
        .collect();
    days.sort_unstable();
    days.dedup();
    days
}

/// Of `days`, a month's or a year's, the weekdays a BYDAY part names.
fn positioned(days: &[NaiveDate], by_day: &[ByDay]) -> Vec<NaiveDate> {
    let mut by_weekday: [Vec<NaiveDate>; 7] = Default::default();
    for &day in days {
        by_weekday[day.weekday().num_days_from_monday() as usize].push(day);
    }
    let mut named = Vec::new();
    for by in by_day {
        let bucket = &by_weekday[by.weekday.num_days_from_monday() as usize];
        if by.position == 0 {
            named.extend_from_slice(bucket);
        } else {
            named.extend(at_position(bucket, by.position));
        }
    }
    named.sort_unstable();
    named.dedup();
    named
}

#[cfg(test)]
mod tests {
    use super::*;

    const START: &str = "20261005T090000";

    fn wall(value: &str) -> Option<NaiveDateTime> {
        Time::parse(value, &Property::default(), &Zones::default()).map(|time| time.wall)
    }

    /// The first `most` times of an event starting at `start` the rule gives by the end of 2030,
    /// written short: `1005` for 5 October of the first year, `20271005` for another year's.
    fn times(start: &str, rule: &str, most: usize) -> Result<Vec<String>, String> {
        let rule = Rule::parse(rule).ok_or_else(|| format!("no rule: {rule}"))?;
        let first = wall(start).ok_or("no start")?;
        let horizon = wall("20310101T000000").ok_or("no horizon")?;
        let periods = Cell::new(1_000_000);
        let is_date = !start.contains('T');
        Ok(rule
            .occurrences(first, is_date, horizon, &periods)
            .take(most)
            .map(|at| {
                let day = if at.year() == first.year() {
                    at.format("%m%d")
                } else {
                    at.format("%Y%m%d")
                };
                if at.time() == first.time() {
                    day.to_string()
                } else {
                    format!("{day}T{}", at.format("%H%M"))
                }
            })
            .collect())
    }

    #[test]
    fn rules_of_every_frequency() -> Result<(), String> {
        for (rule, expected) in [
            ("FREQ=DAILY;COUNT=3", &["1005", "1006", "1007"][..]),
            ("FREQ=DAILY;INTERVAL=10", &["1005", "1015", "1025", "1104"]),
            ("FREQ=DAILY;INTERVAL=0;COUNT=2", &["1005", "1006"]),
            // Its first time is when it starts, whatever limits the rest.
            ("FREQ=DAILY;BYDAY=SA,SU", &["1005", "1010", "1011", "1017"]),
            ("FREQ=DAILY;BYMONTH=1;COUNT=2", &["1005", "20270101"]),
            ("FREQ=DAILY;BYMONTHDAY=-1", &["1005", "1031", "1130"]),
            (
                "FREQ=DAILY;BYDAY=MO,TU;BYMONTH=10",
                &["1005", "1006", "1012"],
            ),
            ("FREQ=WEEKLY", &["1005", "1012", "1019"]),
            (
                "FREQ=WEEKLY;INTERVAL=2;BYDAY=MO,FR",
                &["1005", "1009", "1019", "1023"],
            ),
            ("FREQ=WEEKLY;BYDAY=WE", &["1007", "1014"]),
            ("FREQ=WEEKLY;BYDAY=MO;BYMONTH=12", &["1005", "1207", "1214"]),
            ("FREQ=WEEKLY;BYMONTH=11", &["1005", "1102", "1109"]),
            ("FREQ=MONTHLY", &["1005", "1105", "1205", "20270105"]),
            ("FREQ=MONTHLY;BYDAY=2TU", &["1013", "1110", "1208"]),
            ("FREQ=MONTHLY;BYDAY=-1FR", &["1030", "1127", "1225"]),
            ("FREQ=MONTHLY;BYDAY=FR;BYMONTHDAY=13", &["1113", "20270813"]),
            ("FREQ=MONTHLY;BYMONTHDAY=31", &["1031", "1231", "20270131"]),
            ("FREQ=MONTHLY;BYMONTHDAY=1,-1", &["1031", "1101", "1130"]),
            ("FREQ=MONTHLY;INTERVAL=5;BYMONTH=3", &["1005", "20270305"]),
            // The first Friday of October is before it starts.
            (
                "FREQ=MONTHLY;BYDAY=1FR;BYMONTH=3",
                &["20270305", "20280303"],
            ),
            // The last working day, and the last day, of the month.
            (
                "FREQ=MONTHLY;BYDAY=MO,TU,WE,TH,FR;BYSETPOS=-1",
                &["1030", "1130", "1231"],
            ),
            (
                "FREQ=MONTHLY;BYMONTHDAY=28,29,30,31;BYSETPOS=-1",
                &["1031", "1130", "1231", "20270131", "20270228"],
            ),
            ("FREQ=YEARLY", &["1005", "20271005"]),
            (
                "FREQ=YEARLY;BYMONTH=3,10",
                &["1005", "20270305", "20271005"],
            ),
            ("FREQ=YEARLY;BYMONTH=10;BYDAY=-1SU", &["1025", "20271031"]),
            ("FREQ=YEARLY;BYMONTHDAY=25", &["1025", "20271025"]),
            (
                "FREQ=YEARLY;BYMONTH=12;BYMONTHDAY=25",
                &["1225", "20271225"],
            ),
            ("FREQ=YEARLY;BYDAY=1MO", &["20270104", "20280103"]),
            ("FREQ=YEARLY;BYDAY=-1MO", &["1228", "20271227"]),
            (
                "FREQ=YEARLY;BYYEARDAY=1,-1",
                &["1231", "20270101", "20271231"],
            ),
            ("FREQ=YEARLY;BYWEEKNO=1;BYDAY=MO", &["20270104", "20280103"]),
            ("FREQ=YEARLY;BYWEEKNO=-1", &["1228", "20271227"]),
            (
                "FREQ=YEARLY;BYMONTH=11;BYDAY=TU;BYMONTHDAY=2,3,4,5,6,7,8",
                &["1103", "20271102"],
            ),
        ] {
            assert_eq!(times(START, rule, expected.len())?, expected, "{rule}");
        }
        // A rule ends where it says, or with the horizon.
        assert_eq!(times(START, "FREQ=YEARLY", 100)?.len(), 5);
        assert_eq!(times(START, "FREQ=DAILY;COUNT=3", 100)?.len(), 3);
        Ok(())
    }

    #[test]
    fn a_rule_names_the_times_of_a_day() -> Result<(), String> {
        assert_eq!(
            times(START, "FREQ=DAILY;BYHOUR=8,9,17;BYMINUTE=0,30", 5)?,
            ["1005", "1005T0930", "1005T1700", "1005T1730", "1006T0800"]
        );
        assert_eq!(
            times(START, "FREQ=HOURLY;INTERVAL=6;COUNT=4", 9)?,
            ["1005", "1005T1500", "1005T2100", "1006T0300"]
        );
        assert_eq!(
            times(START, "FREQ=HOURLY;BYHOUR=10,11;BYDAY=WE", 3)?,
            ["1005", "1007T1000", "1007T1100"]
        );
        // An all-day event happens on a day, whatever hours its rule names.
        assert_eq!(
            times("20261005", "FREQ=DAILY;BYHOUR=8,17;COUNT=2", 9)?,
            ["1005", "1006"]
        );
        Ok(())
    }

    /// A date the month or the year does not have is none of its times, as RFC 5545 says.
    #[test]
    fn a_day_a_month_does_not_have_is_skipped() -> Result<(), String> {
        assert_eq!(
            times("20260131T090000", "FREQ=MONTHLY", 3)?,
            ["0131", "0331", "0531"]
        );
        assert_eq!(
            times("20240229T090000", "FREQ=YEARLY", 9)?,
            ["0229", "20280229"]
        );
        Ok(())
    }

    /// The week a rule steps by starts on WKST's day.
    #[test]
    fn weeks_start_where_the_rule_says() -> Result<(), String> {
        let rule =
            |week_start| format!("FREQ=WEEKLY;INTERVAL=2;BYDAY=TU,SU;WKST={week_start};COUNT=4");
        // RFC 5545's own example, from 5 August 1997.
        assert_eq!(
            times("19970805T090000", &rule("MO"), 9)?,
            ["0805", "0810", "0819", "0824"]
        );
        assert_eq!(
            times("19970805T090000", &rule("SU"), 9)?,
            ["0805", "0817", "0819", "0831"]
        );
        Ok(())
    }

    #[test]
    fn what_is_no_rule_is_none() {
        for rule in [
            "",
            "COUNT=3",
            "FREQ",
            "FREQ=FORTNIGHTLY",
            "FREQ=DAILY;COUNT=many",
            "FREQ=DAILY;INTERVAL=x",
            "FREQ=DAILY;UNTIL=later",
            "FREQ=DAILY;BYHOUR=24",
            "FREQ=DAILY;BYDAY=XX",
            "FREQ=DAILY;BYDAY=M",
            "FREQ=MONTHLY;BYDAY=0MO",
            "FREQ=MONTHLY;BYDAY=6MO",
            "FREQ=DAILY;BYMONTHDAY=32",
            "FREQ=DAILY;WKST=XX",
            // Parts that do not go together.
            "FREQ=WEEKLY;BYMONTHDAY=3",
            "FREQ=MONTHLY;BYYEARDAY=3",
            "FREQ=DAILY;BYWEEKNO=3",
            "FREQ=YEARLY;BYYEARDAY=3;BYMONTH=1",
            "FREQ=YEARLY;BYWEEKNO=3;BYMONTHDAY=1",
        ] {
            assert!(Rule::parse(rule).is_none(), "{rule}");
        }
        assert!(Rule::parse("freq=daily;x-anything=1;").is_some());
    }

    /// February has no 30th: looked for up to the horizon, and no further than the calendar's
    /// rules may be.
    #[test]
    fn a_rule_that_never_matches_ends() -> Result<(), String> {
        let never = "FREQ=DAILY;BYMONTH=2;BYMONTHDAY=30";
        assert_eq!(times(START, never, 2)?, ["1005"]);
        let rule = Rule::parse(never).ok_or("no rule")?;
        let start = wall(START).ok_or("no start")?;
        let far = wall("99990101T000000").ok_or("no horizon")?;
        let periods = Cell::new(1_000);
        assert_eq!(rule.occurrences(start, false, far, &periods).count(), 1);
        assert_eq!(periods.get(), 0);
        Ok(())
    }

    #[test]
    fn huge_cartesian_period_expansion_is_capped_before_allocation() -> Result<(), String> {
        // 12 months * 31 days * 24 hours * 60 minutes * 60 seconds would allocate >31M entries
        // in a single period without MAX_PERIOD_CANDIDATES.
        let months = (1..=12)
            .map(|n| n.to_string())
            .collect::<Vec<_>>()
            .join(",");
        let days = (1..=31)
            .map(|n| n.to_string())
            .collect::<Vec<_>>()
            .join(",");
        let hours = (0..24).map(|n| n.to_string()).collect::<Vec<_>>().join(",");
        let mins = (0..60).map(|n| n.to_string()).collect::<Vec<_>>().join(",");
        let secs = (0..60).map(|n| n.to_string()).collect::<Vec<_>>().join(",");
        let text = format!(
            "FREQ=YEARLY;BYMONTH={months};BYMONTHDAY={days};BYHOUR={hours};BYMINUTE={mins};BYSECOND={secs}"
        );
        let rule = Rule::parse(&text).ok_or("no rule")?;
        let start = wall(START).ok_or("no start")?;
        let far = wall("20300101T000000").ok_or("no horizon")?;
        let periods = Cell::new(100);
        // Must terminate immediately without allocating millions of candidates.
        assert_eq!(rule.occurrences(start, false, far, &periods).count(), 0);
        Ok(())
    }

    #[test]
    fn unsatisfiable_date_with_full_time_expansion_terminates_immediately() -> Result<(), String> {
        let hours = (0..24).map(|n| n.to_string()).collect::<Vec<_>>().join(",");
        let mins = (0..60).map(|n| n.to_string()).collect::<Vec<_>>().join(",");
        let secs = (0..61).map(|n| n.to_string()).collect::<Vec<_>>().join(",");
        let text = format!(
            "FREQ=DAILY;BYMONTH=2;BYMONTHDAY=30;BYHOUR={hours};BYMINUTE={mins};BYSECOND={secs}"
        );
        let rule = Rule::parse(&text).ok_or("no rule")?;
        let start = wall("00010101T000000").ok_or("no start")?;
        let far = wall("20300101T000000").ok_or("no horizon")?;
        let periods = Cell::new(2_000_000);
        // Must short-circuit on the very first step without burning periods or allocating 87,840 spans.
        assert_eq!(rule.occurrences(start, false, far, &periods).count(), 0);
        assert_eq!(periods.get(), 1_999_999);
        Ok(())
    }
}
