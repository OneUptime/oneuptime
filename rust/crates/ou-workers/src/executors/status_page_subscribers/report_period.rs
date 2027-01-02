//! When the report of a status page is due, and which days it covers.

use crate::node_dates::date_in_timezone;
use chrono::{
    DateTime, Datelike, Days, Duration as ChronoDuration, NaiveDate, TimeZone, Timelike, Utc,
};
use ou_i18n::dates::{write_digits, write_month, DateShape};
use ou_i18n::ServerTranslator;
use ou_model_hooks::report_schedule::{
    known_zone, occurrence, occurrence_index_after, read_stored_recurring, IntervalType, Recurring,
};
use ou_tz::Tz;
use serde_json::Value;

/// How often a report goes out when its page does not say: what saving the page fills in.
const EVERY_MONTH: Recurring = Recurring {
    interval_type: IntervalType::Month,
    interval_count: 1.0,
};

/// Adds `days` whole calendar days in `tz` while keeping local wall-clock time
/// across DST transitions (matching Node's `Recurring.getOccurrence`).
pub(super) fn add_calendar_days_tz(dt: DateTime<Tz>, days: i64) -> DateTime<Tz> {
    let target_date = if days >= 0 {
        dt.date_naive().checked_add_days(Days::new(days as u64))
    } else {
        dt.date_naive()
            .checked_sub_days(Days::new(days.unsigned_abs()))
    };
    let Some(target_date) = target_date else {
        // More days than the calendar holds: the first or the last time OneUptime keeps.
        let end = if days < 0 {
            ou_tz::EARLIEST
        } else {
            ou_tz::latest()
        };
        return end.with_timezone(&dt.timezone());
    };
    let naive = target_date.and_time(dt.time());
    dt.timezone()
        .from_local_datetime(&naive)
        .earliest()
        .or_else(|| {
            // Spring-forward gap: step forward 1 hour to the next valid local wall-clock time.
            let shifted = naive + ChronoDuration::hours(1);
            dt.timezone().from_local_datetime(&shifted).earliest()
        })
        .unwrap_or_else(|| ou_tz::later(dt, ChronoDuration::try_days(days)))
}

pub(super) fn parse_recurring_spec(interval_json: Option<&Value>) -> (&str, i64) {
    let val_obj = interval_json.and_then(|v| v.get("value").or(Some(v)));
    let interval_type = val_obj
        .and_then(|v| v.get("intervalType"))
        .and_then(Value::as_str)
        .unwrap_or("Week");
    let count = val_obj
        .and_then(|v| v.get("intervalCount"))
        .and_then(|c| c.get("value").or(Some(c)))
        .and_then(Value::as_i64)
        .unwrap_or(1)
        .max(1);
    (interval_type, count)
}

/// When a page's next report goes out, once the one due at `due` is sent: the first date of its
/// schedule after `now`, counted from its first report as saving the page counts it, or from
/// `due` when the page names none.
///
/// An earlier version counted from the date before, so a report for the 31st went out on the 28th
/// from March on. Such a date stands for the date of the schedule it comes shortly before: after
/// March 28 the next is April 30, and not March 31.
pub(super) fn next_report_date(
    first_report: Option<DateTime<Utc>>,
    interval: Option<&Value>,
    timezone: Option<&str>,
    due: DateTime<Utc>,
    now: DateTime<Utc>,
) -> DateTime<Utc> {
    let zone = known_zone(timezone.unwrap_or_default());
    let every = read_stored_recurring(interval).unwrap_or(EVERY_MONTH);
    let start = first_report.unwrap_or(due);
    let date = |index: i64| occurrence(start, &every, index, zone);
    if date(1) <= start {
        // An interval longer than the calendar: no report follows.
        return ou_tz::latest();
    }
    let next = occurrence_index_after(start, &every, now, zone);
    let stands_for_next = next > 0
        && occurrence_index_after(start, &every, due, zone) == next
        && date(next) - due < due - date(next - 1);
    date(if stands_for_next { next + 1 } else { next })
}

pub(super) fn add_months_tz(dt: DateTime<Tz>, months: i32) -> DateTime<Tz> {
    let total_months = (dt.year() * 12 + (dt.month0() as i32)).saturating_add(months);
    let new_year = total_months.div_euclid(12);
    let new_month0 = total_months.rem_euclid(12) as u32;
    let max_day = days_in_month(new_year, new_month0 + 1);
    let new_day = dt.day().min(max_day);
    let Some(date) = NaiveDate::from_ymd_opt(new_year, new_month0 + 1, new_day) else {
        // More months than the calendar holds: the first or the last time OneUptime keeps.
        let end = if months < 0 {
            ou_tz::EARLIEST
        } else {
            ou_tz::latest()
        };
        return end.with_timezone(&dt.timezone());
    };
    let naive = date.and_time(dt.time());
    dt.timezone()
        .from_local_datetime(&naive)
        .earliest()
        .or_else(|| {
            let shifted = naive + ChronoDuration::hours(1);
            dt.timezone().from_local_datetime(&shifted).earliest()
        })
        .unwrap_or_else(|| ou_tz::later(dt, ChronoDuration::try_days(i64::from(months) * 30)))
}

pub(super) fn days_in_month(year: i32, month: u32) -> u32 {
    let next = if month == 12 {
        NaiveDate::from_ymd_opt(year + 1, 1, 1)
    } else {
        NaiveDate::from_ymd_opt(year, month + 1, 1)
    };
    let cur = NaiveDate::from_ymd_opt(year, month, 1);
    match (cur, next) {
        (Some(c), Some(n)) => u32::try_from((n - c).num_days()).unwrap_or(28),
        _ => 28,
    }
}

/// Resolved reporting window for a status page email report (port of Node's
/// `Common/Utils/StatusPage/ReportPeriod.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusPageReportPeriod {
    /// Inclusive window start in UTC.
    pub start_date: DateTime<Utc>,
    /// Inclusive window end in UTC.
    pub end_date: DateTime<Utc>,
    /// Whole days spanned by the period (`>= 1`).
    pub number_of_days: i64,
    /// Canonical IANA timezone name used for boundaries & labels.
    pub timezone: String,
    /// `"Rolling"` or `"PreviousCalendarPeriod"`.
    pub period_type: String,
    /// Calendar interval type when `PreviousCalendarPeriod`.
    pub interval_type: Option<String>,
    /// Calendar interval count when `PreviousCalendarPeriod`.
    pub interval_count: i64,
}

/// What a report says it covers, in its reader's language (`StatusPageReportPeriodTexts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusPageReportPeriodTexts {
    /// After "your status summary for": "the last 30 days", "July 2026".
    pub period_name: String,
    /// "30 days (Jun 30, 2026 - Jul 30, 2026)", "Jul 1, 2026 - Jul 31, 2026".
    pub report_dates: String,
    /// The first day: "Jul 1, 2026".
    pub start_date: String,
    /// The last day: "Jul 31, 2026".
    pub end_date: String,
}

impl StatusPageReportPeriod {
    /// The period's name and its dates in `translator`'s language (`getPeriodTexts`): each day
    /// as the language writes one, read in the period's time zone.
    pub fn texts(&self, translator: &ServerTranslator) -> StatusPageReportPeriodTexts {
        let language = translator.language();
        let day =
            |at: DateTime<Utc>| date_in_timezone(at, &self.timezone, DateShape::DAY, language);
        let (start_date, end_date) = (day(self.start_date), day(self.end_date));
        let dates = [
            ("startDate", start_date.as_str()),
            ("endDate", end_date.as_str()),
        ];
        let range = translator.translate_template("{{startDate}} - {{endDate}}", &dates);
        let (period_name, report_dates) = if self.period_type == "PreviousCalendarPeriod" {
            (self.calendar_name(translator, &start_date, &range), range)
        } else {
            // One day is a sentence of its own: Russian's "one" form is for 21 and 31 too, and
            // names its count.
            let name = if self.number_of_days == 1 {
                translator.translate_text("the last day")
            } else {
                translator.translate_plural(
                    "the last {{count}} day",
                    "the last {{count}} days",
                    self.number_of_days,
                    &[],
                )
            };
            let dates = translator.translate_plural(
                "{{count}} day ({{startDate}} - {{endDate}})",
                "{{count}} days ({{startDate}} - {{endDate}})",
                self.number_of_days,
                &dates,
            );
            (name, dates)
        };
        StatusPageReportPeriodTexts {
            period_name,
            report_dates,
            start_date,
            end_date,
        }
    }

    /// A calendar period's name (`getCalendarPeriodName`). Only a single unit has one a reader
    /// already knows ("July 2026"); anything longer reads clearer as its dates.
    fn calendar_name(
        &self,
        translator: &ServerTranslator,
        start_date: &str,
        range: &str,
    ) -> String {
        let unit = self
            .interval_type
            .as_deref()
            .filter(|_| self.interval_count == 1);
        let zone = self.timezone.parse::<Tz>().unwrap_or(ou_tz::UTC);
        let start = self.start_date.with_timezone(&zone).naive_local();
        let language = translator.language();
        match unit {
            Some("Month" | "Months") => write_month(start, language),
            Some("Year" | "Years") => write_digits(&start.year().to_string(), language),
            Some("Week" | "Weeks") => {
                translator.translate_template("the week of {{date}}", &[("date", start_date)])
            }
            Some("Day" | "Days") => start_date.to_string(),
            _ => range.to_string(),
        }
    }
}

pub(super) fn start_of_local_midnight(tz: Tz, date: NaiveDate) -> DateTime<Tz> {
    let naive = date
        .and_hms_opt(0, 0, 0)
        .unwrap_or_else(|| date.and_time(chrono::NaiveTime::MIN));
    tz.from_local_datetime(&naive)
        .earliest()
        .or_else(|| {
            let shifted = naive + ChronoDuration::hours(1);
            tz.from_local_datetime(&shifted).earliest()
        })
        .unwrap_or_else(|| Utc::now().with_timezone(&tz))
}

/// Resolves the exact reporting period for a status page report, matching Node's
/// `StatusPageReportPeriodUtil.getReportPeriod` (`ReportPeriod.ts`).
pub fn resolve_status_page_report_period(
    period_type_raw: Option<&str>,
    interval_json: Option<&Value>,
    report_data_in_days: Option<i32>,
    tz_name: Option<&str>,
    sent_at: DateTime<Utc>,
) -> StatusPageReportPeriod {
    let tz: Tz = tz_name
        .and_then(|s| s.trim().parse::<Tz>().ok())
        .unwrap_or(ou_tz::UTC);
    let tz_str = tz.name().to_string();
    let is_previous_calendar = period_type_raw.is_some_and(|raw| {
        let norm = raw.trim().to_ascii_lowercase().replace(' ', "");
        norm == "previouscalendarperiod"
    });

    let (start_date, end_date, number_of_days, period_type, interval_type, interval_count) =
        if is_previous_calendar {
            let (itype, icount) = parse_recurring_spec(interval_json);
            let local_sent = sent_at.with_timezone(&tz);
            let end_exclusive_tz = match itype {
                "Hour" | "Hours" => {
                    let naive = local_sent
                        .date_naive()
                        .and_hms_opt(local_sent.hour(), 0, 0)
                        .unwrap_or_else(|| local_sent.naive_local());
                    tz.from_local_datetime(&naive)
                        .earliest()
                        .unwrap_or(local_sent)
                }
                "Day" | "Days" => start_of_local_midnight(tz, local_sent.date_naive()),
                "Week" | "Weeks" => {
                    let days_since_monday = i64::from(local_sent.weekday().num_days_from_monday());
                    let monday = local_sent
                        .date_naive()
                        .checked_sub_days(Days::new(days_since_monday as u64))
                        .unwrap_or_else(|| local_sent.date_naive());
                    start_of_local_midnight(tz, monday)
                }
                "Month" | "Months" => {
                    let first = NaiveDate::from_ymd_opt(local_sent.year(), local_sent.month(), 1)
                        .unwrap_or_else(|| local_sent.date_naive());
                    start_of_local_midnight(tz, first)
                }
                "Year" | "Years" => {
                    let jan1 = NaiveDate::from_ymd_opt(local_sent.year(), 1, 1)
                        .unwrap_or_else(|| local_sent.date_naive());
                    start_of_local_midnight(tz, jan1)
                }
                _ => start_of_local_midnight(tz, local_sent.date_naive()),
            };
            let start_tz = match itype {
                "Hour" | "Hours" => {
                    ou_tz::earlier(end_exclusive_tz, ChronoDuration::try_hours(icount))
                }
                "Day" | "Days" => add_calendar_days_tz(end_exclusive_tz, -icount),
                "Week" | "Weeks" => {
                    add_calendar_days_tz(end_exclusive_tz, (-icount).saturating_mul(7))
                }
                "Month" | "Months" => {
                    add_months_tz(end_exclusive_tz, -i32::try_from(icount).unwrap_or(1))
                }
                "Year" | "Years" => {
                    let months = i32::try_from(icount.saturating_mul(12)).unwrap_or(12);
                    add_months_tz(end_exclusive_tz, -months)
                }
                _ => add_calendar_days_tz(end_exclusive_tz, (-icount).saturating_mul(7)),
            };
            let start_utc = start_tz.with_timezone(&Utc);
            let end_exclusive_utc = end_exclusive_tz.with_timezone(&Utc);
            let end_utc = end_exclusive_utc - ChronoDuration::milliseconds(1);
            let days = (((end_exclusive_utc - start_utc).num_milliseconds() as f64)
                / (86_400_000.0))
                .round()
                .max(1.0) as i64;
            (
                start_utc,
                end_utc,
                days,
                "PreviousCalendarPeriod".to_string(),
                Some(itype.to_string()),
                icount,
            )
        } else {
            let days = i64::from(report_data_in_days.filter(|&d| d >= 1).unwrap_or(30));
            let start_utc = ou_tz::earlier(sent_at, ChronoDuration::try_days(days));
            (start_utc, sent_at, days, "Rolling".to_string(), None, 1)
        };

    StatusPageReportPeriod {
        start_date,
        end_date,
        number_of_days,
        timezone: tz_str,
        period_type,
        interval_type,
        interval_count,
    }
}
