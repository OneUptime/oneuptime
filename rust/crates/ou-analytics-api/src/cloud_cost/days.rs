//! The days a cost read covers (`Types/Cloud/CloudCostAllocation`,
//! `CloudCostReport` and `CloudCostBreakdownAnswer`'s windows).
//!
//! A read covers whole UTC days, as the clouds bill: the days from its
//! start's to its end's, both included (`CloudCost.day` is a day's start).

use chrono::{DateTime, Datelike, Duration, NaiveDate, TimeZone, Utc};
use ou_tz::Tz;

/// The longest window a cost read covers: as far back as costs are kept
/// (`CLOUD_COST_ALLOCATION_MAX_DAYS`).
pub const CLOUD_COST_MAX_DAYS: i64 = 400;

/// The longest window read day by day, and the most a FOCUS export covers
/// (`CLOUD_COST_ALLOCATION_MAX_DAYS_BY_DAY`).
pub const CLOUD_COST_MAX_DAYS_BY_DAY: i64 = 93;

/// The first and last day a read covers, both included.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CostWindow {
    /// The first day read.
    pub start: NaiveDate,
    /// The last day read.
    pub last_day: NaiveDate,
}

impl CostWindow {
    /// How many days the window covers (`getCloudCostWindowDays`).
    pub fn days(&self) -> i64 {
        (self.last_day - self.start).num_days() + 1
    }

    /// The window's first moment: its first day's start.
    pub fn start_at(&self) -> DateTime<Utc> {
        day_start(self.start)
    }

    /// The window's last moment: a millisecond before the day after its
    /// last day starts, so the last day's rows are read.
    pub fn end_at(&self) -> DateTime<Utc> {
        day_start(self.last_day + Duration::days(1)) - Duration::milliseconds(1)
    }

    /// `{ start: "2026-11-16", lastDay: "2026-11-22" }` (`toCloudCostReportDays`).
    pub fn day_texts(&self) -> (String, String) {
        (day_text(self.start), day_text(self.last_day))
    }
}

/// A day as the costs keep it: "2026-11-02" (`toCloudCostDay`).
pub fn day_text(day: NaiveDate) -> String {
    day.format("%Y-%m-%d").to_string()
}

/// The start of a day, in UTC (`fromCloudCostDay`).
pub fn day_start(day: NaiveDate) -> DateTime<Utc> {
    Utc.from_utc_datetime(&day.and_time(chrono::NaiveTime::MIN))
}

/// The first of a day's month.
pub fn month_start(day: NaiveDate) -> NaiveDate {
    day.with_day(1).unwrap_or(day)
}

/// The first of the month `months` from `day`'s (`addUtcMonths`).
pub fn add_months(day: NaiveDate, months: i32) -> NaiveDate {
    let index = day.year() * 12 + i32::try_from(day.month0()).unwrap_or(0) + months;
    let year = index.div_euclid(12);
    let month0 = u32::try_from(index.rem_euclid(12)).unwrap_or(0);
    NaiveDate::from_ymd_opt(year, month0 + 1, 1).unwrap_or(day)
}

/// How many days `day`'s month has (`daysInUtcMonth`).
pub fn days_in_month(day: NaiveDate) -> u32 {
    let first = month_start(day);
    let next = add_months(first, 1);
    u32::try_from((next - first).num_days()).unwrap_or(30)
}

/// The days from `start`'s to `end`'s, both included; refused when they end
/// before they start or cover more than costs are kept for
/// (`toCloudCostAllocationWindow`).
pub fn to_window(start: DateTime<Utc>, end: DateTime<Utc>) -> Result<CostWindow, String> {
    let window = CostWindow {
        start: start.date_naive(),
        last_day: end.date_naive(),
    };
    if window.last_day < window.start {
        return Err(
            "The window ends before it starts. Choose an end date after the start date."
                .to_string(),
        );
    }
    if window.days() > CLOUD_COST_MAX_DAYS {
        return Err(format!(
            "A cost read covers at most {CLOUD_COST_MAX_DAYS}\u{a0}days, which is as far back as costs are kept. Choose a shorter window."
        ));
    }
    Ok(window)
}

/// The window a read is compared with (`getPreviousCloudCostWindow`): for
/// a window from a month's first day, the same days as many months before;
/// for any other, as many days just before it.
pub fn previous_window(window: CostWindow) -> CostWindow {
    if window.start.day() == 1 {
        let months = (window.last_day.year() - window.start.year()) * 12
            + (i32::try_from(window.last_day.month()).unwrap_or(1)
                - i32::try_from(window.start.month()).unwrap_or(1))
            + 1;
        let start = add_months(window.start, -months);
        let last_month = add_months(month_start(window.last_day), -months);
        let ends_a_month = window.last_day.day() == days_in_month(window.last_day);
        let day = if ends_a_month {
            days_in_month(last_month)
        } else {
            window.last_day.day().min(days_in_month(last_month))
        };
        let last_day = last_month.with_day(day).unwrap_or(last_month);
        return CostWindow { start, last_day };
    }
    let days = window.days();
    CostWindow {
        start: window.start - Duration::days(days),
        last_day: window.start - Duration::days(1),
    }
}

/// What a scheduled report covers (`CloudCostReportPeriod`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReportPeriod {
    /// Monday to Sunday of the week before.
    LastWeek,
    /// The calendar month before.
    LastMonth,
    /// The 1st of the month to the day it is sent.
    MonthToDate,
}

impl ReportPeriod {
    /// The period a stored value names, `None` for any other value.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "LastWeek" => Some(Self::LastWeek),
            "LastMonth" => Some(Self::LastMonth),
            "MonthToDate" => Some(Self::MonthToDate),
            _ => None,
        }
    }

    /// The value a report stores.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LastWeek => "LastWeek",
            Self::LastMonth => "LastMonth",
            Self::MonthToDate => "MonthToDate",
        }
    }
}

/// The zone a report is read in: the one named, UTC for a name the time
/// zone database does not know.
pub fn report_zone(timezone: Option<&str>) -> Tz {
    timezone
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .and_then(|name| name.parse::<Tz>().ok())
        .unwrap_or(Tz::UTC)
}

/// The day a report is sent on, as its time zone's calendar has it
/// (`getCloudCostReportLocalDay`).
pub fn report_local_day(at: DateTime<Utc>, timezone: Option<&str>) -> NaiveDate {
    at.with_timezone(&report_zone(timezone)).date_naive()
}

/// The whole UTC days a report sent at `at` covers (`getCloudCostReportWindow`).
pub fn report_window(
    period: ReportPeriod,
    at: DateTime<Utc>,
    timezone: Option<&str>,
) -> CostWindow {
    let day = report_local_day(at, timezone);
    match period {
        ReportPeriod::LastWeek => {
            let since_monday = i64::from(day.weekday().num_days_from_monday());
            let this_monday = day - Duration::days(since_monday);
            CostWindow {
                start: this_monday - Duration::days(7),
                last_day: this_monday - Duration::days(1),
            }
        }
        ReportPeriod::LastMonth => {
            let first = month_start(day);
            CostWindow {
                start: add_months(first, -1),
                last_day: first - Duration::days(1),
            }
        }
        ReportPeriod::MonthToDate => CostWindow {
            start: month_start(day),
            last_day: day,
        },
    }
}

/// What a breakdown's or an export's `period` takes (`CloudCostBreakdownPeriod`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BreakdownPeriod {
    /// This month so far.
    ThisMonth,
    /// Last month.
    LastMonth,
    /// Last week, Monday to Sunday.
    LastWeek,
    /// The last 30 days, today included.
    Last30Days,
}

/// The days a period covers on `now`'s UTC calendar
/// (`getCloudCostBreakdownPeriodWindow`).
pub fn breakdown_period_window(period: BreakdownPeriod, now: DateTime<Utc>) -> CostWindow {
    match period {
        BreakdownPeriod::Last30Days => {
            let today = now.date_naive();
            CostWindow {
                start: today - Duration::days(29),
                last_day: today,
            }
        }
        BreakdownPeriod::LastMonth => report_window(ReportPeriod::LastMonth, now, Some("UTC")),
        BreakdownPeriod::LastWeek => report_window(ReportPeriod::LastWeek, now, Some("UTC")),
        BreakdownPeriod::ThisMonth => report_window(ReportPeriod::MonthToDate, now, Some("UTC")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(text: &str) -> NaiveDate {
        NaiveDate::parse_from_str(text, "%Y-%m-%d").unwrap_or_default()
    }

    fn window(start: &str, last_day: &str) -> CostWindow {
        CostWindow {
            start: day(start),
            last_day: day(last_day),
        }
    }

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|moment| moment.with_timezone(&Utc))
            .unwrap_or_default()
    }

    #[test]
    fn a_window_is_compared_with_the_same_days_before() {
        // A whole month against the month before, its last day its own.
        assert_eq!(
            previous_window(window("2026-11-01", "2026-11-30")),
            window("2026-10-01", "2026-10-31")
        );
        // Month to date against last month by the same day, kept within it.
        assert_eq!(
            previous_window(window("2026-03-01", "2026-03-30")),
            window("2026-02-01", "2026-02-28")
        );
        // A quarter against the quarter before.
        assert_eq!(
            previous_window(window("2026-01-01", "2026-03-31")),
            window("2025-10-01", "2025-12-31")
        );
        // A week against the week before.
        assert_eq!(
            previous_window(window("2026-11-16", "2026-11-22")),
            window("2026-11-09", "2026-11-15")
        );
    }

    #[test]
    fn a_report_covers_the_period_its_time_zone_just_ended() {
        // 09:00 on Monday 30 November in Sydney is still Sunday in UTC.
        let sent = at("2026-11-29T22:00:00Z");
        assert_eq!(
            report_window(ReportPeriod::LastWeek, sent, Some("Australia/Sydney")),
            window("2026-11-23", "2026-11-29")
        );
        assert_eq!(
            report_window(ReportPeriod::LastWeek, sent, Some("UTC")),
            window("2026-11-16", "2026-11-22")
        );
        assert_eq!(
            report_window(ReportPeriod::LastMonth, at("2026-12-01T09:00:00Z"), None),
            window("2026-11-01", "2026-11-30")
        );
        assert_eq!(
            report_window(
                ReportPeriod::MonthToDate,
                at("2026-12-01T09:00:00Z"),
                Some("Nowhere/Else")
            ),
            window("2026-12-01", "2026-12-01")
        );
        assert_eq!(
            breakdown_period_window(BreakdownPeriod::Last30Days, at("2026-12-16T10:00:00Z")),
            window("2026-11-17", "2026-12-16")
        );
    }

    #[test]
    fn a_window_is_refused_when_it_ends_first_or_runs_too_long() {
        assert!(to_window(at("2026-11-02T00:00:00Z"), at("2026-11-01T23:00:00Z")).is_err());
        assert!(to_window(at("2025-01-01T00:00:00Z"), at("2026-11-01T00:00:00Z")).is_err());
        let read = to_window(at("2026-11-01T10:00:00Z"), at("2026-11-30T05:00:00Z"));
        assert_eq!(read, Ok(window("2026-11-01", "2026-11-30")));
        assert_eq!(read.map(|w| w.days()), Ok(30));
        assert_eq!(
            window("2026-11-01", "2026-11-30").end_at(),
            at("2026-11-30T23:59:59.999Z")
        );
        for (raw, p) in [
            ("LastWeek", ReportPeriod::LastWeek),
            ("LastMonth", ReportPeriod::LastMonth),
            ("MonthToDate", ReportPeriod::MonthToDate),
        ] {
            assert_eq!(ReportPeriod::parse(raw), Some(p));
            assert_eq!(p.as_str(), raw);
        }
        assert_eq!(ReportPeriod::parse("Nope"), None);
    }
}
