//! When a maintenance's subscribers are reminded next, and periodic/test status page uptime
//! reports.

use super::delivery::query_subscribers_batch;
use super::pages::{
    database, load_page_templates, load_status_pages, page_mail_server, PageMailServer,
    PageTemplate,
};
use super::undelivered_reports;
use super::*;
use crate::begun_notices::{BegunNotice, BegunNoticeKind};
use crate::cron::HandlerError;
use crate::execution::JobDeadline;
use crate::executors::support::{failed, ExecutorDeps};
use crate::node_dates::date_in_timezone;
use crate::uptime_precision::{average, UptimePrecision};
use crate::user_notifications::{ChannelDispatcher, NotificationAbout};
use chrono::{
    DateTime, Datelike, Days, Duration as ChronoDuration, NaiveDate, TimeZone, Timelike, Utc,
};
use futures::stream::{self, StreamExt};
use ou_config::js::number_to_string;
use ou_db_pg::page_addresses::PageAddresses;
use ou_db_pg::DbError;
use ou_i18n::dates::{write_digits, write_month, DateShape};
use ou_i18n::figures::{write_duration, write_percent};
use ou_i18n::ServerTranslator;
use ou_kubernetes::js_builtins::to_fixed;
use ou_model_hooks::report_schedule::{
    known_zone, occurrence, occurrence_index_after, read_stored_recurring, IntervalType, Recurring,
};
use ou_model_hooks::service_hours::{CountedTime, ServiceHours};
use ou_notifications::email::{list_unsubscribe_headers, status_page_one_click_unsubscribe_url};
use ou_notifications::email_log::EmailAbout;
use ou_notifications::email_service::{EmailSendOptions, MailService, OutgoingEmail};
use ou_notifications::email_settings::EmailServer;
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::subscriber_messages::subscriber_email_footer;
use ou_runtime::faults::{caught, Panicked};
use ou_tz::Tz;
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use uuid::Uuid;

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

/// Computes the union duration in seconds of possibly overlapping `[start, end]` intervals.
pub fn merge_time_intervals_secs(intervals: &[(DateTime<Utc>, DateTime<Utc>)]) -> f64 {
    if intervals.is_empty() {
        return 0.0;
    }
    let mut sorted: Vec<(DateTime<Utc>, DateTime<Utc>)> =
        intervals.iter().copied().filter(|(s, e)| e > s).collect();
    if sorted.is_empty() {
        return 0.0;
    }
    sorted.sort_by_key(|(s, _)| *s);
    let mut total_ms: i64 = 0;
    let mut cur_start = sorted[0].0;
    let mut cur_end = sorted[0].1;
    for (s, e) in sorted.into_iter().skip(1) {
        if s <= cur_end {
            if e > cur_end {
                cur_end = e;
            }
        } else {
            total_ms = total_ms.saturating_add((cur_end - cur_start).num_milliseconds());
            cur_start = s;
            cur_end = e;
        }
    }
    total_ms = total_ms.saturating_add((cur_end - cur_start).num_milliseconds());
    (total_ms as f64) / 1000.0
}

/// The uptime over the seconds that were measured, or none where nothing was.
fn uptime_percent(covered_secs: f64, downtime_secs: f64) -> Option<f64> {
    (covered_secs > 0.0).then_some((covered_secs - downtime_secs) / covered_secs * 100.0)
}

/// The page's average of its resources' figures, "96.03%". It reads 100% only for a page on which
/// nothing was down.
fn write_average_uptime(percents: &[f64]) -> Option<String> {
    let average = average(percents)?;
    let written = to_fixed(average, 2);
    let is_rounded_up_to_100 = average < 100.0 && written == "100.00";
    Some(if is_rounded_up_to_100 {
        "99.99%".to_string()
    } else {
        format!("{written}%")
    })
}

pub(super) fn downtime_minutes_ceil(downtime_secs: f64) -> u64 {
    let ms = (downtime_secs.max(0.0) * 1000.0).round();
    (ms / 60_000.0).ceil() as u64
}

#[derive(Debug, Clone)]
struct ReportTimelineSpan {
    status_id: Uuid,
    starts_at: DateTime<Utc>,
    ends_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub(super) struct ReportResourceData {
    pub(super) display_name: String,
    pub(super) status_page_group_id: Option<Uuid>,
    pub(super) monitor_ids: Vec<Uuid>,
    /// As it is shown, rounded down to the resource's precision.
    pub(super) uptime_percent: Option<f64>,
    /// In English, "99.95%", or a dash for none.
    pub(super) uptime_percent_as_string: String,
    pub(super) downtime_secs: f64,
    /// How long it was down, in whole minutes; `None` where nothing was measured.
    pub(super) downtime_minutes: Option<u64>,
    pub(super) total_incident_count: i64,
    pub(super) not_monitored_key: Option<&'static str>,
}

#[derive(Debug, Clone)]
pub(super) struct ReportGroupRow {
    pub(super) id: Uuid,
    pub(super) name: String,
    pub(super) parent_id: Option<Uuid>,
    pub(super) precision: UptimePrecision,
}

/// The pages that send reports: `sp`, of the project `p`.
const PAGES_WITH_REPORTS: &str = r#""StatusPage" sp
    JOIN "Project" p ON p."_id" = sp."projectId" AND p."deletedAt" IS NULL
    WHERE sp."deletedAt" IS NULL
      AND COALESCE(sp."isArchived", FALSE) = FALSE
      AND COALESCE(p."isBlocked", FALSE) = FALSE
      AND sp."isReportEnabled" = TRUE"#;

/// Job #17: `StatusPage:SendReportToSubscribers`. How many reports are over: with every
/// subscriber, or of a page that sends none.
///
/// A report that is due is begun ([`BegunNotice`]) as the page's date moves to its next one. Until
/// that one is due, each run goes on with what the one before it could not send, and the page's
/// Email Reports card says so. The reports of the other pages are sent, whatever one of them ends
/// with: a panic too.
pub async fn send_status_page_reports(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let mut problem = begin_due_reports(deps, now).await.err();
    let dispatcher = ChannelDispatcher::from_executor_deps(deps);
    let mut processed = 0;
    while !deadline.has_passed() {
        let next = BegunNotice::next(&deps.pool, BegunNoticeKind::StatusPageReport, now).await;
        let Some(report) = next.map_err(failed)? else {
            break;
        };
        let sending = send_page_report(deps, &dispatcher, deadline, report.clone());
        match caught(sending).await {
            Ok(Ok(is_over)) => processed += u64::from(is_over),
            // The next run goes on with it, and those of the other pages are not held back.
            Ok(Err(error)) => problem = problem.or(Some(error)),
            Err(panicked) => {
                let ended = undelivered_reports::ENDED_TOO_SOON;
                undelivered_reports::note(&deps.pool, &report, ended).await;
                problem = problem.or(Some(ended_on(&panicked)));
            }
        }
    }
    problem.map_or(Ok(processed), Err)
}

/// Begins the reports that are due. One that cannot be begun is due still, and those of the other
/// pages are not held back.
async fn begin_due_reports(deps: &ExecutorDeps, now: DateTime<Utc>) -> Result<(), HandlerError> {
    let due = format!(
        r#"SELECT sp."_id", sp."sendNextReportBy", sp."reportStartDateTime",
                  sp."reportRecurringInterval", sp."reportTimezone"
           FROM {PAGES_WITH_REPORTS}
             AND sp."sendNextReportBy" <= $1
           ORDER BY sp."_id" ASC
           LIMIT $2"#
    );
    let due = sqlx::query(sqlx::AssertSqlSafe(due))
        .bind(now)
        .bind(BATCH_LIMIT)
        .fetch_all(&deps.pool)
        .await
        .map_err(failed)?;
    let mut problem = None;
    for row in &due {
        let beginning = async { begin_report(deps, now, row).await.map_err(failed) };
        let ended = caught(beginning).await;
        if let Err(error) = ended.unwrap_or_else(|panicked| Err(ended_on(&panicked))) {
            problem = problem.or(Some(error));
        }
    }
    problem.map_or(Ok(()), Err)
}

/// How a run fails that ended on `panicked` with the report of one page.
fn ended_on(panicked: &Panicked) -> HandlerError {
    HandlerError::Failed(panicked.with_place())
}

/// Begins the report that is due of one page, and sets when the next one is.
async fn begin_report(
    deps: &ExecutorDeps,
    now: DateTime<Utc>,
    row: &PgRow,
) -> Result<(), sqlx::Error> {
    let page_id: Uuid = row.try_get("_id")?;
    let due: DateTime<Utc> = row.try_get("sendNextReportBy")?;
    let first_report: Option<DateTime<Utc>> = row.try_get("reportStartDateTime")?;
    let interval: Option<Value> = row.try_get("reportRecurringInterval")?;
    let timezone: Option<String> = row.try_get("reportTimezone")?;
    let next_due = next_report_date(
        first_report,
        interval.as_ref(),
        timezone.as_deref(),
        due,
        now,
    );
    let mut transaction = deps.pool.begin().await?;
    let claimed = sqlx::query(
        r#"UPDATE "StatusPage"
           SET "sendNextReportBy" = $2,
               "updatedAt" = $1
           WHERE "_id" = $3
             AND "sendNextReportBy" <= $1
             AND "deletedAt" IS NULL"#,
    )
    .bind(now)
    .bind(next_due)
    .bind(page_id)
    .execute(&mut *transaction)
    .await?;
    if claimed.rows_affected() == 0 {
        // Another run was first.
        return Ok(());
    }
    let kind = BegunNoticeKind::StatusPageReport;
    let given_up = BegunNotice::begin(&mut transaction, kind, page_id, due, now).await?;
    undelivered_reports::next_is_due(&mut transaction, page_id, given_up.as_ref(), now).await?;
    transaction.commit().await?;
    (deps.service)
        .announce_update("StatusPage", &[page_id], &["sendNextReportBy"])
        .await;
    Ok(())
}

/// A page's report, ready to be sent.
struct PreparedReport {
    page: LoadedStatusPage,
    period: StatusPageReportPeriod,
    data: ComputedStatusPageReport,
    template: Option<PageTemplate>,
    /// The page's own mail server. None: OneUptime's.
    mail_server: Option<EmailServer>,
}

/// What becomes of a page's report.
enum Prepared {
    Ready(Box<PreparedReport>),
    /// The page is gone, or sends its subscribers nothing.
    SendsNothing,
    /// The page's own mail server cannot be used, and why.
    NoMailServer(String),
}

/// Reads all that a page's report needs, the figures last.
async fn prepare_report(deps: &ExecutorDeps, report: &BegunNotice) -> Result<Prepared, DbError> {
    let pool = &deps.pool;
    let row = format!(
        r#"SELECT sp."projectId", sp."reportRecurringInterval", sp."reportDataInDays",
                  sp."reportPeriodType", sp."reportTimezone"
           FROM {PAGES_WITH_REPORTS} AND sp."_id" = $1"#
    );
    let row = sqlx::query(sqlx::AssertSqlSafe(row))
        .bind(report.about)
        .fetch_optional(pool)
        .await
        .map_err(database)?;
    let Some(row) = row else {
        return Ok(Prepared::SendsNothing);
    };
    let project_id: Uuid = row.try_get("projectId").map_err(database)?;
    let base_url = deps.public_base_url();
    let ids = [report.about];
    let pages = load_status_pages(pool, &base_url, project_id, &ids, "isReportEnabled").await?;
    let page = pages
        .into_iter()
        .find(|page| page.shows_event && page.send_subscriber_notifications);
    let Some(mut page) = page else {
        return Ok(Prepared::SendsNothing);
    };
    let address = deps.page_addresses().of_status_page(pool, page.id).await;
    page.url = address.map_err(database)?;
    let mail = deps.mail_service.as_deref();
    let (mail_server, template) = report_mail_server_and_template(pool, mail, &page).await?;
    let mail_server = match mail_server {
        PageMailServer::Installation => None,
        PageMailServer::Own(server) => Some(*server),
        PageMailServer::Unusable(problem) => return Ok(Prepared::NoMailServer(problem)),
    };
    let interval: Option<Value> = row.try_get("reportRecurringInterval").map_err(database)?;
    let data_in_days: Option<i32> = row.try_get("reportDataInDays").map_err(database)?;
    let period_type: Option<String> = row.try_get("reportPeriodType").map_err(database)?;
    let timezone: Option<String> = row.try_get("reportTimezone").map_err(database)?;
    // The run that began it says what it covers, whichever run sends it.
    let period = resolve_status_page_report_period(
        period_type.as_deref(),
        interval.as_ref(),
        data_in_days,
        timezone.as_deref(),
        report.began_at,
    );
    let data = build_status_page_report_data(pool, &page, &period)
        .await
        .map_err(database)?;
    Ok(Prepared::Ready(Box::new(PreparedReport {
        page,
        period,
        data,
        template,
        mail_server,
    })))
}

/// What the reports of `page` go through, and the page's own template for them, which goes only
/// through its own mail server.
async fn report_mail_server_and_template(
    pool: &PgPool,
    mail: Option<&MailService>,
    page: &LoadedStatusPage,
) -> Result<(PageMailServer, Option<PageTemplate>), DbError> {
    let mail_server = page_mail_server(mail, page.smtp_config_id).await?;
    let mut templates =
        load_page_templates(pool, page.project_id, &[page.id], "Subscriber Report").await?;
    let templates = templates.remove(&page.id).unwrap_or_default();
    let template = templates.through_own_providers(page, &mail_server).email;
    Ok((mail_server, template))
}

/// What came of one run of [`PreparedReport::send`].
#[derive(Debug, Default)]
struct SendReportOutcome {
    /// Stopped before the last subscriber (deadline passed or could not write to DB).
    ended_early: bool,
    /// Subscribers whose delivery failed with `another_try.is_due()` and were given back for the
    /// next run, with the first error message seen.
    retryable_count: usize,
    retryable_reason: Option<String>,
}

/// Emails a page's report to the subscribers who were not sent it yet. Whether it is over: all of
/// them were reached or refused for good, or the page sends none.
async fn send_page_report(
    deps: &ExecutorDeps,
    dispatcher: &ChannelDispatcher,
    deadline: &JobDeadline,
    notice: BegunNotice,
) -> Result<bool, HandlerError> {
    let pool = &deps.pool;
    let outcome = match prepare_report(deps, &notice).await {
        Ok(Prepared::Ready(report)) => report.send(deps, dispatcher, deadline, &notice).await,
        Ok(Prepared::SendsNothing) => {
            undelivered_reports::forget(pool, &notice)
                .await
                .map_err(failed)?;
            notice.finish(pool).await.map_err(failed)?;
            return Ok(true);
        }
        Ok(Prepared::NoMailServer(problem)) => {
            let problem = undelivered_reports::no_mail_server(&problem);
            undelivered_reports::note(pool, &notice, &problem).await;
            return Ok(false);
        }
        Err(error) => {
            undelivered_reports::note(pool, &notice, undelivered_reports::NO_FIGURES).await;
            return Err(failed(error));
        }
    };
    let outcome = match outcome {
        Ok(outcome) => outcome,
        Err(error) => {
            undelivered_reports::note(pool, &notice, undelivered_reports::ENDED_TOO_SOON).await;
            return Err(failed(error));
        }
    };
    if outcome.ended_early {
        undelivered_reports::note(pool, &notice, undelivered_reports::ENDED_TOO_SOON).await;
        return Ok(false);
    }

    let readers = notice.readers(pool).await.map_err(failed)?;
    let reached = readers.values().filter(|problem| problem.is_none()).count();
    let mut missed_count = 0usize;
    let mut missed_reason: Option<&str> = None;
    for problem in readers.values().flatten() {
        missed_count += 1;
        if missed_reason.is_none() {
            missed_reason = Some(problem.as_str());
        }
    }

    if outcome.retryable_count > 0 {
        let not_reached = outcome.retryable_count + missed_count;
        let reason = outcome
            .retryable_reason
            .as_deref()
            .or(missed_reason)
            .unwrap_or_default();
        let problem = if reached == 0 {
            undelivered_reports::went_to_nobody(reason)
        } else {
            undelivered_reports::not_reached(not_reached, reason)
        };
        undelivered_reports::note(pool, &notice, &problem).await;
        return Ok(false);
    }

    if missed_count > 0 {
        let reason = missed_reason.unwrap_or_default();
        let problem = if reached == 0 {
            undelivered_reports::went_to_nobody(reason)
        } else {
            undelivered_reports::not_reached(missed_count, reason)
        };
        undelivered_reports::note_given_up(pool, &notice, &problem, Utc::now()).await;
        notice.finish(pool).await.map_err(failed)?;
        return Ok(true);
    }

    undelivered_reports::forget(pool, &notice)
        .await
        .map_err(failed)?;
    notice.finish(pool).await.map_err(failed)?;
    Ok(true)
}

/// Outcome of trying to deliver a report to one subscriber.
enum SubscriberSend {
    /// Delivered, already sent in an earlier run, or refused for good and noted with `miss`.
    Done,
    /// Transient failure: given back for the next run, with why it failed.
    Retry(String),
    /// Stopped early because the deadline passed or another write failed.
    EndedEarly,
}

impl PreparedReport {
    /// Sends it to every subscriber who gets the page's reports and was not sent it yet.
    async fn send(
        &self,
        deps: &ExecutorDeps,
        dispatcher: &ChannelDispatcher,
        deadline: &JobDeadline,
        notice: &BegunNotice,
    ) -> Result<SendReportOutcome, sqlx::Error> {
        let concurrency = deps
            .env
            .get_non_empty("SUBSCRIBER_NOTIFICATION_SEND_CONCURRENCY")
            .and_then(|s| s.parse::<usize>().ok())
            .filter(|&n| n > 0)
            .unwrap_or(DEFAULT_SEND_CONCURRENCY);
        let about = NotificationAbout {
            project_id: Some(self.page.project_id),
            status_page_id: Some(self.page.id),
            ..NotificationAbout::default()
        };
        // It could not be noted whom it goes to: it goes to nobody else.
        let cannot_note = &AtomicBool::new(false);
        // What each email says, by its reader's language.
        let mut words: HashMap<String, (Map<String, Value>, String)> = HashMap::new();
        let mut summary = SendReportOutcome::default();
        let mut after = None;
        loop {
            if deadline.has_passed() {
                summary.ended_early = true;
                return Ok(summary);
            }
            let mut batch = query_subscribers_batch(deps, &self.page, after).await?;
            batch.subscribers.retain(LoadedSubscriber::gets_reports);
            for subscriber in &batch.subscribers {
                let language = self.language_of(subscriber);
                if !words.contains_key(language) {
                    words.insert(language.to_owned(), self.words(language));
                }
            }
            let base_url = deps.public_base_url();
            let emails: Vec<(
                Uuid,
                String,
                EmailEnvelope,
                std::collections::BTreeMap<String, String>,
            )> = batch
                .subscribers
                .into_iter()
                .filter_map(|subscriber| {
                    let language = self.language_of(&subscriber);
                    let (mut values, subject) = words.get(language)?.clone();
                    let unsubscribe_url = format!(
                        "{}/unsubscribe/{}-{}",
                        self.page.url, subscriber.id, subscriber.unsubscribe_token
                    );
                    let one_click_url = status_page_one_click_unsubscribe_url(
                        &base_url,
                        &self.page.url,
                        &self.page.id.to_string(),
                        &subscriber.id.to_string(),
                        &subscriber.unsubscribe_token,
                    );
                    let manage_url = format!(
                        "{}/update-subscription/{}-{}",
                        self.page.url, subscriber.id, subscriber.unsubscribe_token
                    );
                    values.insert("unsubscribeUrl".to_string(), json!(unsubscribe_url));
                    values.insert("manageSubscriptionUrl".to_string(), json!(manage_url));
                    let language = language.to_owned();
                    let template = self.template.as_ref();
                    let envelope = report_email_envelope(template, values, subject, language);
                    Some((
                        subscriber.id,
                        subscriber.email?,
                        envelope,
                        list_unsubscribe_headers(&one_click_url),
                    ))
                })
                .collect();
            let sent: Vec<Result<SubscriberSend, sqlx::Error>> = stream::iter(emails)
                .map(|(subscriber, address, envelope, headers)| {
                    let (about, server) = (&about, self.mail_server.clone());
                    async move {
                        if deadline.has_passed() || cannot_note.load(Ordering::Relaxed) {
                            return Ok(SubscriberSend::EndedEarly);
                        }
                        let reader = subscriber.to_string();
                        match notice.take(&deps.pool, &reader).await {
                            Ok(true) => {
                                let outcome = dispatcher
                                    .send_email_with_headers(
                                        &address, envelope, about, server, headers,
                                    )
                                    .await;
                                if outcome.sent {
                                    Ok(SubscriberSend::Done)
                                } else if outcome.another_try.is_due() {
                                    if let Err(error) = notice.give_back(&deps.pool, &reader).await
                                    {
                                        cannot_note.store(true, Ordering::Relaxed);
                                        return Err(error);
                                    }
                                    Ok(SubscriberSend::Retry(outcome.status_message))
                                } else {
                                    if let Err(error) = notice
                                        .miss(&deps.pool, &reader, &outcome.status_message)
                                        .await
                                    {
                                        cannot_note.store(true, Ordering::Relaxed);
                                        return Err(error);
                                    }
                                    Ok(SubscriberSend::Done)
                                }
                            }
                            Ok(false) => Ok(SubscriberSend::Done),
                            Err(error) => {
                                cannot_note.store(true, Ordering::Relaxed);
                                Err(error)
                            }
                        }
                    }
                })
                .buffer_unordered(concurrency)
                .collect()
                .await;
            for result in sent {
                match result? {
                    SubscriberSend::Done => {}
                    SubscriberSend::Retry(reason) => {
                        summary.retryable_count += 1;
                        if summary.retryable_reason.is_none() {
                            summary.retryable_reason = Some(reason);
                        }
                    }
                    SubscriberSend::EndedEarly => {
                        summary.ended_early = true;
                        return Ok(summary);
                    }
                }
            }
            let is_last =
                i64::try_from(batch.rows_fetched).unwrap_or(i64::MAX) < SUBSCRIBER_BATCH_SIZE;
            after = batch.last_id;
            if is_last || after.is_none() {
                return Ok(summary);
            }
        }
    }

    fn language_of<'a>(&'a self, subscriber: &'a LoadedSubscriber) -> &'a str {
        let language = subscriber.language.as_deref();
        language.unwrap_or(&self.page.default_language)
    }

    /// The report's values and OneUptime's own subject for a reader of `language`.
    fn words(&self, language: &str) -> (Map<String, Value>, String) {
        let is_own_template = self.template.is_some();
        report_email_words(
            &self.page,
            &self.period,
            &self.data,
            language,
            is_own_template,
        )
    }
}

/// A report's values and OneUptime's own subject, for a reader of `language`. The values of a
/// page's own template are in the page's language: everyone it goes to reads the same text.
pub(super) fn report_email_words(
    page: &LoadedStatusPage,
    period: &StatusPageReportPeriod,
    report: &ComputedStatusPageReport,
    language: &str,
    is_own_template: bool,
) -> (Map<String, Value>, String) {
    let reader = ServerTranslator::for_reader(Some(language));
    let vars = if is_own_template {
        let page_language = ServerTranslator::for_reader(Some(&page.default_language));
        report.to_template_vars(page, period, &page_language)
    } else {
        report.to_template_vars(page, period, &reader)
    };
    let subject = reader.translate_template(
        "[Report] {{statusPageName}}",
        &[("statusPageName", &page.name)],
    );
    (vars, subject)
}

/// A report's email (Node's `sendEmailReport`'s `sendEmail`): the page's custom report template
/// when it has one - with its own subject, a Handlebars template like its body, else OneUptime's
/// - or the built-in report, its words in `language`.
pub(super) fn report_email_envelope(
    template: Option<&PageTemplate>,
    vars: Map<String, Value>,
    default_subject: String,
    language: String,
) -> EmailEnvelope {
    match template {
        Some(template) => EmailEnvelope {
            subject: template.subject.clone().unwrap_or(default_subject),
            is_subject_literal: template.subject.is_none(),
            template_type: None,
            vars,
            body: Some(template.body.clone()),
            language: None,
        },
        None => EmailEnvelope {
            subject: default_subject,
            is_subject_literal: true,
            template_type: Some("StatusPageSubscriberReport.hbs".to_string()),
            vars,
            body: None,
            language: (language != "en").then_some(language),
        },
    }
}

/// What a page of a blocked project is refused a report with
/// (`STATUS_PAGE_OF_BLOCKED_PROJECT_SENDS_NOTHING_MESSAGE`).
pub const STATUS_PAGE_OF_BLOCKED_PROJECT_SENDS_NOTHING_MESSAGE: &str = "This project has been blocked, so its status pages send nothing to their subscribers. Please contact your administrator.";

/// What an archived page is refused a report with (`STATUS_PAGE_ARCHIVED_SENDS_NOTHING_MESSAGE`).
pub const STATUS_PAGE_ARCHIVED_SENDS_NOTHING_MESSAGE: &str =
    "This status page is archived, so it sends nothing to its subscribers. Unarchive it first.";

/// What a page that is no more is refused a report with (`STATUS_PAGE_GONE_MESSAGE`).
pub const STATUS_PAGE_GONE_MESSAGE: &str =
    "This status page no longer exists. It may have been deleted.";

/// Why a status page's test report goes to no one: the page sends nothing at all, so Node's
/// `getStatusPagesToSendNotification` leaves it out, or it cannot send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TestReportRefusal {
    /// The page's project is blocked.
    ProjectBlocked,
    /// The page is archived.
    Archived,
    /// The page is deleted, or was never there.
    Gone,
    /// The page's own mail server cannot be used, and why: the settings to repair.
    MailServer(String),
}

impl TestReportRefusal {
    /// What the sender is told (`StatusPageService.sendEmailReport`).
    pub fn message(&self) -> &str {
        match self {
            Self::ProjectBlocked => STATUS_PAGE_OF_BLOCKED_PROJECT_SENDS_NOTHING_MESSAGE,
            Self::Archived => STATUS_PAGE_ARCHIVED_SENDS_NOTHING_MESSAGE,
            Self::Gone => STATUS_PAGE_GONE_MESSAGE,
            Self::MailServer(problem) => problem,
        }
    }
}

/// A status page's test report: the one email Node's `StatusPageService.sendEmailReport` sends
/// when it is given an address, and how it is sent.
#[derive(Debug)]
pub struct TestStatusPageReport {
    /// The report, to the address asked for.
    pub email: OutgoingEmail,
    /// About the page, through its own SMTP server when it has one.
    pub options: EmailSendOptions,
}

/// The test report of `page_id`, a page of `project_id`, to `to_email`
/// (`StatusPageService.sendEmailReport({ email })`): the report its subscribers get next - the
/// period its report settings give, measured up to `now` - as one without a language of their
/// own reads it, in the page's default language, with no link to a subscription. It is built whether
/// or not the page sends its subscribers anything or has its reports switched on; a page that
/// sends nothing at all is refused, saying why. The page's custom report template is used, as for
/// its subscribers, only through the page's own SMTP server.
pub async fn build_test_status_page_report(
    pool: &PgPool,
    mail: &MailService,
    addresses: &PageAddresses,
    project_id: Uuid,
    page_id: Uuid,
    to_email: &str,
    now: DateTime<Utc>,
) -> Result<Result<TestStatusPageReport, TestReportRefusal>, DbError> {
    let ids = [page_id];
    let base_url = addresses.installation();
    let mut pages = load_status_pages(pool, base_url, project_id, &ids, "isReportEnabled").await?;
    let Some(page) = pages.first_mut() else {
        let refusal = test_report_refusal(pool, page_id).await;
        return refusal.map(Err).map_err(database);
    };
    let address = addresses.of_status_page(pool, page_id).await;
    page.url = address.map_err(database)?;
    let page = &*page;
    let settings = sqlx::query(
        r#"SELECT "reportRecurringInterval", "reportDataInDays", "reportPeriodType",
                  "reportTimezone"
           FROM "StatusPage"
           WHERE "_id" = $1"#,
    )
    .bind(page_id)
    .fetch_optional(pool)
    .await
    .map_err(database)?;
    let Some(settings) = settings else {
        return Ok(Err(TestReportRefusal::Gone));
    };
    let interval: Option<Value> = settings.try_get("reportRecurringInterval").ok().flatten();
    let data_in_days: Option<i32> = settings.try_get("reportDataInDays").ok().flatten();
    let period_type: Option<String> = settings.try_get("reportPeriodType").ok().flatten();
    let tz_name: Option<String> = settings.try_get("reportTimezone").ok().flatten();
    let period = resolve_status_page_report_period(
        period_type.as_deref(),
        interval.as_ref(),
        data_in_days,
        tz_name.as_deref(),
        now,
    );
    let report_data = build_status_page_report_data(pool, page, &period)
        .await
        .map_err(database)?;

    let (mail_server, template) = report_mail_server_and_template(pool, Some(mail), page).await?;
    let email_server = match mail_server {
        PageMailServer::Installation => None,
        PageMailServer::Own(server) => Some(*server),
        PageMailServer::Unusable(problem) => {
            return Ok(Err(TestReportRefusal::MailServer(problem)));
        }
    };

    let language = page.default_language.clone();
    let (mut vars, subject) =
        report_email_words(page, &period, &report_data, &language, template.is_some());
    // It belongs to no subscription.
    for link in ["unsubscribeUrl", "manageSubscriptionUrl"] {
        vars.insert(link.to_string(), json!(""));
    }
    let envelope = report_email_envelope(template.as_ref(), vars, subject, language);
    Ok(Ok(TestStatusPageReport {
        email: OutgoingEmail {
            to_email: to_email.to_string(),
            envelope,
            ..OutgoingEmail::default()
        },
        options: EmailSendOptions {
            email_server,
            project_id: Some(project_id.to_string()),
            about: EmailAbout {
                status_page_id: Some(page_id.to_string()),
                ..EmailAbout::default()
            },
            ..EmailSendOptions::default()
        },
    }))
}

/// Why `page_id` sends nothing, as Node says it: its project's block first, which unarchiving
/// would not lift, then its archiving; else it is gone.
async fn test_report_refusal(
    pool: &PgPool,
    page_id: Uuid,
) -> Result<TestReportRefusal, sqlx::Error> {
    let row: Option<(bool, bool)> = sqlx::query_as(
        r#"SELECT COALESCE(p."isBlocked", FALSE), COALESCE(sp."isArchived", FALSE)
           FROM "StatusPage" sp
           LEFT JOIN "Project" p ON p."_id" = sp."projectId" AND p."deletedAt" IS NULL
           WHERE sp."_id" = $1 AND sp."deletedAt" IS NULL"#,
    )
    .bind(page_id)
    .fetch_optional(pool)
    .await?;
    Ok(match row {
        Some((true, _)) => TestReportRefusal::ProjectBlocked,
        Some((false, true)) => TestReportRefusal::Archived,
        _ => TestReportRefusal::Gone,
    })
}

#[derive(Debug, Clone)]
pub(super) struct ComputedStatusPageReport {
    /// The time zone of the service hours the page is measured over; `None` around the clock.
    pub(super) service_hours_timezone: Option<&'static str>,
    pub(super) total_resources: usize,
    pub(super) total_incidents: i64,
    pub(super) has_uptime: bool,
    pub(super) average_uptime_percent: String,
    pub(super) total_downtime_minutes: Option<u64>,
    pub(super) has_groups: bool,
    pub(super) resources: Vec<ReportResourceData>,
    pub(super) groups: Vec<ReportGroupRow>,
    pub(super) group_metrics: HashMap<Uuid, ComputedGroupMetrics>,
}

#[derive(Debug, Clone)]
pub(super) struct ComputedGroupMetrics {
    pub(super) total_resources: usize,
    pub(super) uptime_percent_as_string: String,
    pub(super) downtime_minutes: Option<u64>,
    pub(super) total_incident_count: i64,
}

/// A report's downtime in `language`: "4 hours, 39 minutes", or a dash where nothing was
/// measured.
pub(super) fn write_downtime(minutes: Option<u64>, language: &str) -> String {
    minutes.map_or_else(
        || EMPTY_VALUE_MARK.to_string(),
        |minutes| write_duration(minutes, language),
    )
}

impl ComputedStatusPageReport {
    pub(super) fn to_template_vars(
        &self,
        page: &LoadedStatusPage,
        period: &StatusPageReportPeriod,
        translator: &ServerTranslator,
    ) -> Map<String, Value> {
        let language = translator.language();
        let mut resource_values = Vec::with_capacity(self.resources.len());
        let mut group_by_id: HashMap<Uuid, &ReportGroupRow> = HashMap::new();
        for g in &self.groups {
            group_by_id.insert(g.id, g);
        }

        let mut resources_by_group: HashMap<Uuid, Vec<Value>> = HashMap::new();
        let mut ungrouped_resources: Vec<Value> = Vec::new();

        for res in &self.resources {
            let group_name = res
                .status_page_group_id
                .and_then(|gid| group_by_id.get(&gid))
                .map(|g| g.name.clone())
                .unwrap_or_default();
            let mut item = Map::new();
            item.insert("isGroup".to_string(), json!(false));
            item.insert("name".to_string(), json!(res.display_name));
            item.insert("resourceName".to_string(), json!(res.display_name));
            item.insert("groupName".to_string(), json!(group_name));
            item.insert("depth".to_string(), json!(0));
            item.insert("indentInPixels".to_string(), json!(0));
            item.insert(
                "uptimePercentAsString".to_string(),
                json!(write_percent(&res.uptime_percent_as_string, language)),
            );
            item.insert(
                "downtimeInHoursAndMinutes".to_string(),
                json!(write_downtime(res.downtime_minutes, language)),
            );
            item.insert(
                "totalIncidentCount".to_string(),
                json!(res.total_incident_count),
            );
            if let Some(key) = res.not_monitored_key {
                item.insert(
                    "notMonitoredText".to_string(),
                    json!(translator.translate_text(key)),
                );
            }
            let item_val = Value::Object(item);
            resource_values.push(item_val.clone());

            match res.status_page_group_id {
                Some(gid) if group_by_id.contains_key(&gid) => {
                    resources_by_group.entry(gid).or_default().push(item_val);
                }
                _ => ungrouped_resources.push(item_val),
            }
        }

        // Build cycle-safe group tree & flattened render rows (matching StatusPageReportTreeUtil).
        let mut children_by_parent: HashMap<Option<Uuid>, Vec<Uuid>> = HashMap::new();
        for g in &self.groups {
            let parent = g.parent_id.filter(|pid| group_by_id.contains_key(pid));
            children_by_parent.entry(parent).or_default().push(g.id);
        }

        struct GroupTreeBuilder<'a> {
            group_by_id: &'a HashMap<Uuid, &'a ReportGroupRow>,
            group_metrics: &'a HashMap<Uuid, ComputedGroupMetrics>,
            resources_by_group: &'a HashMap<Uuid, Vec<Value>>,
            children_by_parent: &'a HashMap<Option<Uuid>, Vec<Uuid>>,
            language: &'a str,
            visited: HashSet<Uuid>,
            rows: Vec<Value>,
        }

        impl GroupTreeBuilder<'_> {
            fn push_group_rows(&mut self, gid: Uuid, depth: i64) {
                if !self.visited.insert(gid) {
                    return;
                }
                let Some(group) = self.group_by_id.get(&gid) else {
                    return;
                };
                let metrics = self.group_metrics.get(&gid);
                self.rows.push(json!({
                    "isGroup": true,
                    "name": group.name,
                    "depth": depth,
                    "indentInPixels": depth * REPORT_GROUP_INDENT_PX,
                    "totalResources": metrics.map_or(0, |m| m.total_resources),
                    "uptimePercentAsString": metrics.map_or_else(
                        || EMPTY_VALUE_MARK.to_string(),
                        |m| write_percent(&m.uptime_percent_as_string, self.language),
                    ),
                    "downtimeInHoursAndMinutes":
                        write_downtime(metrics.and_then(|m| m.downtime_minutes), self.language),
                    "totalIncidentCount": metrics.map_or(0, |m| m.total_incident_count),
                }));
                if let Some(group_res) = self.resources_by_group.get(&gid) {
                    for r in group_res {
                        let mut r_obj = r.clone();
                        if let Some(map) = r_obj.as_object_mut() {
                            map.insert("depth".to_string(), json!(depth + 1));
                            map.insert(
                                "indentInPixels".to_string(),
                                json!((depth + 1) * REPORT_GROUP_INDENT_PX),
                            );
                        }
                        self.rows.push(r_obj);
                    }
                }
                if let Some(sub_ids) = self.children_by_parent.get(&Some(gid)) {
                    for sub_id in sub_ids {
                        self.push_group_rows(*sub_id, depth + 1);
                    }
                }
            }
        }

        let mut tree = GroupTreeBuilder {
            group_by_id: &group_by_id,
            group_metrics: &self.group_metrics,
            resources_by_group: &resources_by_group,
            children_by_parent: &children_by_parent,
            language,
            visited: HashSet::new(),
            rows: ungrouped_resources.clone(),
        };

        if let Some(roots) = children_by_parent.get(&None) {
            for root_id in roots {
                tree.push_group_rows(*root_id, 0);
            }
        }
        // Promote any cyclic groups so none silently disappear.
        for g in &self.groups {
            if !tree.visited.contains(&g.id) {
                tree.push_group_rows(g.id, 0);
            }
        }

        let period_texts = period.texts(translator);
        let average_uptime = write_percent(&self.average_uptime_percent, language);
        let total_downtime = write_downtime(self.total_downtime_minutes, language);
        let mut vars = build_status_page_report_template_vars(StatusPageReportTemplateInput {
            page,
            translator,
            period: &period_texts,
            report_timezone: &period.timezone,
            service_hours_timezone: self.service_hours_timezone,
            average_uptime_percent: &average_uptime,
            total_downtime_in_hours_and_minutes: &total_downtime,
            total_incidents: self.total_incidents,
            has_resources: self.total_resources > 0,
            has_uptime: self.has_uptime,
            report_resources: resource_values,
            report_rows: tree.rows,
        });
        if let Some(Value::Object(ref mut rep)) = vars.get_mut("report") {
            rep.insert("hasGroups".to_string(), json!(self.has_groups));
        }
        vars
    }
}

pub(super) async fn build_status_page_report_data(
    pool: &PgPool,
    page: &LoadedStatusPage,
    period: &StatusPageReportPeriod,
) -> Result<ComputedStatusPageReport, sqlx::Error> {
    let start_at = period.start_date;
    let end_at = period.end_date;
    let service_hours = load_service_hours(pool, page.id).await?;
    let service_hours_timezone = service_hours.as_ref().map(ServiceHours::timezone);
    let counted = CountedTime::in_period(service_hours.as_ref(), (start_at, end_at));

    let downtime_status_ids: HashSet<Uuid> = sqlx::query_scalar::<_, Uuid>(
        r#"SELECT "monitorStatusId" FROM "StatusPageDownMonitorStatus"
           WHERE "statusPageId" = $1"#,
    )
    .bind(page.id)
    .fetch_all(pool)
    .await?
    .into_iter()
    .collect();

    let resource_rows = sqlx::query(
        r#"SELECT r."_id", r."displayName", r."monitorId", r."monitorGroupId",
                  r."statusPageGroupId", r."uptimePercentPrecision"
           FROM "StatusPageResource" r
           LEFT JOIN "Monitor" m ON m."_id" = r."monitorId" AND m."deletedAt" IS NULL
           WHERE r."statusPageId" = $1
             AND r."deletedAt" IS NULL
             AND COALESCE(m."isArchived", false) = false
           ORDER BY r."order" ASC, r."_id" ASC"#,
    )
    .bind(page.id)
    .fetch_all(pool)
    .await?;

    if resource_rows.is_empty() {
        return Ok(ComputedStatusPageReport {
            service_hours_timezone,
            total_resources: 0,
            total_incidents: 0,
            has_uptime: false,
            average_uptime_percent: EMPTY_VALUE_MARK.to_string(),
            total_downtime_minutes: None,
            has_groups: false,
            resources: Vec::new(),
            groups: Vec::new(),
            group_metrics: HashMap::new(),
        });
    }

    let group_rows_db: Vec<(Uuid, String, Option<Uuid>, Option<String>)> = sqlx::query_as(
        r#"SELECT "_id", "name", "parentStatusPageGroupId", "uptimePercentPrecision"
           FROM "StatusPageGroup"
           WHERE "statusPageId" = $1 AND "deletedAt" IS NULL
           ORDER BY "order" ASC, "_id" ASC"#,
    )
    .bind(page.id)
    .fetch_all(pool)
    .await?;
    let groups: Vec<ReportGroupRow> = group_rows_db
        .into_iter()
        .map(|(id, name, parent_id, precision)| ReportGroupRow {
            id,
            name,
            parent_id,
            precision: report_precision(precision.as_deref()),
        })
        .collect();

    // Expand monitor groups referenced by StatusPageResources.
    let mut monitor_group_ids: Vec<Uuid> = Vec::new();
    for r in &resource_rows {
        if let Ok(Some(mgid)) = r.try_get::<Option<Uuid>, _>("monitorGroupId") {
            if !monitor_group_ids.contains(&mgid) {
                monitor_group_ids.push(mgid);
            }
        }
    }
    let mut monitors_in_group: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    if !monitor_group_ids.is_empty() {
        let mgr_rows: Vec<(Uuid, Uuid)> = sqlx::query_as(
            r#"SELECT mgr."monitorGroupId", mgr."monitorId"
               FROM "MonitorGroupResource" mgr
               JOIN "Monitor" m
                 ON m."_id" = mgr."monitorId"
                AND m."deletedAt" IS NULL
                AND COALESCE(m."isArchived", false) = false
               WHERE mgr."monitorGroupId" = ANY($1::uuid[])
                 AND mgr."deletedAt" IS NULL"#,
        )
        .bind(&monitor_group_ids)
        .fetch_all(pool)
        .await?;
        for (mgid, mid) in mgr_rows {
            monitors_in_group.entry(mgid).or_default().push(mid);
        }
    }

    // Collect every distinct monitor ID across direct resources and monitor groups.
    let mut all_monitor_ids: Vec<Uuid> = Vec::new();
    let mut all_monitor_set: HashSet<Uuid> = HashSet::new();
    let mut resource_monitor_lists: Vec<Vec<Uuid>> = Vec::with_capacity(resource_rows.len());
    for r in &resource_rows {
        let mut mids: Vec<Uuid> = Vec::new();
        if let Ok(Some(mid)) = r.try_get::<Option<Uuid>, _>("monitorId") {
            mids.push(mid);
        }
        if let Ok(Some(mgid)) = r.try_get::<Option<Uuid>, _>("monitorGroupId") {
            if let Some(members) = monitors_in_group.get(&mgid) {
                for &m in members {
                    if !mids.contains(&m) {
                        mids.push(m);
                    }
                }
            }
        }
        for &m in &mids {
            if all_monitor_set.insert(m) {
                all_monitor_ids.push(m);
            }
        }
        resource_monitor_lists.push(mids);
    }

    // Fetch monitor firstMeasuredAt + monitorType so unmeasured monitors distinguish
    // "Not monitored yet" vs "Not monitored".
    let mut monitor_measured_by_end: HashMap<Uuid, bool> = HashMap::new();
    if !all_monitor_ids.is_empty() {
        let mon_meta: Vec<(Uuid, Option<String>, Option<DateTime<Utc>>)> = sqlx::query_as(
            r#"SELECT "_id", "monitorType", "firstMeasuredAt"
               FROM "Monitor"
               WHERE "_id" = ANY($1::uuid[]) AND "deletedAt" IS NULL"#,
        )
        .bind(&all_monitor_ids)
        .fetch_all(pool)
        .await?;
        for (mid, mtype, first_measured) in mon_meta {
            let was_checked =
                mtype.as_deref() == Some("Manual") || first_measured.is_some_and(|ts| ts <= end_at);
            monitor_measured_by_end.insert(mid, was_checked);
        }
    }

    // Query uncapped MonitorStatusTimeline spans using Node's exact `getTimelineSourceCtes` logic.
    let spans_by_monitor =
        load_report_monitor_timelines(pool, &all_monitor_ids, start_at, end_at, &counted).await?;

    // Load all visible, non-private incidents scoped to this status page in `[start_at, end_at]`.
    let (incidents_by_monitor, page_incidents) =
        load_report_page_incidents(pool, page, &all_monitor_ids, start_at, end_at).await?;

    let merged_totals_for = |mids: &[Uuid]| -> (f64, f64) {
        merged_report_totals_for(&spans_by_monitor, &downtime_status_ids, mids)
    };

    let incident_count_for =
        |mids: &[Uuid]| -> i64 { report_incident_count_for(&incidents_by_monitor, mids) };

    let mut resources: Vec<ReportResourceData> = Vec::with_capacity(resource_rows.len());
    let mut measured_uptimes: Vec<f64> = Vec::new();
    let mut resource_downtimes: Vec<f64> = Vec::with_capacity(resource_rows.len());

    for (idx, row) in resource_rows.iter().enumerate() {
        let display_name: String = row
            .try_get::<Option<String>, _>("displayName")
            .ok()
            .flatten()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "Resource".to_string());
        let status_page_group_id: Option<Uuid> = row.try_get("statusPageGroupId").ok().flatten();
        let precision_str: Option<String> = row.try_get("uptimePercentPrecision").ok().flatten();
        let precision = report_precision(precision_str.as_deref());
        let mids = &resource_monitor_lists[idx];

        let (covered_secs, downtime_secs) = merged_totals_for(mids);
        let uptime_percent = uptime_percent(covered_secs, downtime_secs)
            .map(|percent| precision.round_down(percent));
        let inc_count = incident_count_for(mids);

        let (uptime_str, downtime_minutes, not_monitored_key, effective_down) =
            if let Some(pct) = uptime_percent {
                measured_uptimes.push(pct);
                (
                    format!("{}%", number_to_string(pct)),
                    Some(downtime_minutes_ceil(downtime_secs)),
                    None,
                    downtime_secs,
                )
            } else {
                let not_monitored = if mids.is_empty() {
                    Some("Not monitored")
                } else if counted.of((start_at, end_at)).is_zero() {
                    Some("Outside service hours")
                } else {
                    let any_checked = mids
                        .iter()
                        .any(|m| monitor_measured_by_end.get(m).copied().unwrap_or(false));
                    if any_checked {
                        Some("Not monitored")
                    } else {
                        Some("Not monitored yet")
                    }
                };
                (EMPTY_VALUE_MARK.to_string(), None, not_monitored, 0.0)
            };

        resource_downtimes.push(effective_down);
        resources.push(ReportResourceData {
            display_name,
            status_page_group_id,
            monitor_ids: mids.clone(),
            uptime_percent,
            uptime_percent_as_string: uptime_str,
            downtime_secs: effective_down,
            downtime_minutes,
            total_incident_count: inc_count,
            not_monitored_key,
        });
    }

    let has_uptime = !measured_uptimes.is_empty();
    let average_uptime_percent =
        write_average_uptime(&measured_uptimes).unwrap_or_else(|| EMPTY_VALUE_MARK.to_string());

    let (_, merged_page_down) = merged_totals_for(&all_monitor_ids);
    let page_down_secs = resource_downtimes
        .iter()
        .copied()
        .fold(merged_page_down, f64::max);
    let total_downtime_minutes = has_uptime.then(|| downtime_minutes_ceil(page_down_secs));

    // Compute rolled-up metrics for every StatusPageGroup (including descendants).
    let group_metrics = compute_report_group_metrics(
        &groups,
        &resources,
        &spans_by_monitor,
        &downtime_status_ids,
        &incidents_by_monitor,
    );

    Ok(ComputedStatusPageReport {
        service_hours_timezone,
        total_resources: resources.len(),
        total_incidents: page_incidents.len() as i64,
        has_uptime,
        average_uptime_percent,
        total_downtime_minutes,
        has_groups: !groups.is_empty(),
        resources,
        groups,
        group_metrics,
    })
}

/// The hours the uptime of a page is measured over; none around the clock.
async fn load_service_hours(
    pool: &PgPool,
    page_id: Uuid,
) -> Result<Option<ServiceHours>, sqlx::Error> {
    let page = sqlx::query(
        r#"SELECT "serviceHours", "serviceHoursTimezone", "serviceHoursHolidayCalendarId"
           FROM "StatusPage" WHERE "_id" = $1"#,
    )
    .bind(page_id)
    .fetch_optional(pool)
    .await?;
    match page {
        Some(page) => ServiceHours::of_row(pool, &page).await,
        None => Ok(None),
    }
}

/// The time each monitor was in a status, as far as it counts.
async fn load_report_monitor_timelines(
    pool: &PgPool,
    all_monitor_ids: &[Uuid],
    start_at: DateTime<Utc>,
    end_at: DateTime<Utc>,
    counted: &CountedTime,
) -> Result<HashMap<Uuid, Vec<ReportTimelineSpan>>, sqlx::Error> {
    let mut spans_by_monitor: HashMap<Uuid, Vec<ReportTimelineSpan>> = HashMap::new();
    if all_monitor_ids.is_empty() {
        return Ok(spans_by_monitor);
    }
    let timeline_rows = sqlx::query(
        r#"WITH measured AS (
             SELECT m."_id" AS monitor_id,
                    CASE
                      WHEN m."monitorType" IS NULL
                        OR m."monitorType" = 'Manual'
                        OR NOT EXISTS (
                          SELECT 1
                          FROM "DataMigrations" dm
                          WHERE dm."name" = 'BackfillMonitorFirstMeasuredAtForUptimeHistory'
                            AND dm."executed" = true
                            AND dm."deletedAt" IS NULL
                        )
                        THEN '-infinity'::timestamptz
                      ELSE COALESCE(m."firstMeasuredAt", 'infinity'::timestamptz)
                    END AS measured_from
             FROM "Monitor" m
             WHERE m."_id" = ANY($1::uuid[])
           ),
           src AS (
             SELECT t."monitorId" AS "monitorId",
                    t."monitorStatusId" AS "monitorStatusId",
                    GREATEST(
                      COALESCE(t."startsAt", t."createdAt"),
                      $2,
                      CASE
                        WHEN COALESCE(t."isMonitoringOff", false)
                          OR COALESCE(t."startsAt", t."createdAt")
                             >= COALESCE(mf.measured_from, '-infinity'::timestamptz)
                          THEN '-infinity'::timestamptz
                        WHEN EXISTS (
                          SELECT 1
                          FROM "MonitorStatus" ms
                          WHERE ms."_id" = t."monitorStatusId"
                            AND ms."isOperationalState" IS TRUE
                            AND ms."isOfflineState" IS NOT TRUE
                        ) THEN mf.measured_from
                        ELSE '-infinity'::timestamptz
                      END
                    ) AS "clampedStart",
                    LEAST(
                      COALESCE(
                        t."endsAt",
                        LEAD(COALESCE(t."startsAt", t."createdAt")) OVER (
                          PARTITION BY t."monitorId"
                          ORDER BY COALESCE(t."startsAt", t."createdAt") ASC,
                                   t."endsAt" ASC NULLS LAST,
                                   t."_id" ASC
                        ),
                        $3
                      ),
                      $3
                    ) AS "clampedEnd",
                    COALESCE(t."isMonitoringOff", false) AS "isMonitoringOff"
             FROM "MonitorStatusTimeline" t
             LEFT JOIN measured mf ON mf.monitor_id = t."monitorId"
             WHERE t."deletedAt" IS NULL
               AND t."monitorId" = ANY($1::uuid[])
               AND COALESCE(t."startsAt", t."createdAt") < $3
               AND (t."endsAt" IS NULL OR t."endsAt" > $2)
           )
           SELECT "monitorId", "monitorStatusId", "clampedStart", "clampedEnd"
           FROM src
           WHERE "clampedEnd" > "clampedStart"
             AND "isMonitoringOff" = FALSE
           ORDER BY "monitorId" ASC, "clampedStart" ASC"#,
    )
    .bind(all_monitor_ids)
    .bind(start_at)
    .bind(end_at)
    .fetch_all(pool)
    .await?;

    for tr in timeline_rows {
        let monitor_id: Uuid = tr.try_get("monitorId")?;
        let status_id: Uuid = tr.try_get("monitorStatusId")?;
        let starts_at: DateTime<Utc> = tr.try_get("clampedStart")?;
        let ends_at: DateTime<Utc> = tr.try_get("clampedEnd")?;
        if ends_at > starts_at {
            let parts = counted.parts_of((starts_at, ends_at));
            spans_by_monitor
                .entry(monitor_id)
                .or_default()
                .extend(parts.map(|(starts_at, ends_at)| ReportTimelineSpan {
                    status_id,
                    starts_at,
                    ends_at,
                }));
        }
    }
    Ok(spans_by_monitor)
}

async fn load_report_page_incidents(
    pool: &PgPool,
    page: &LoadedStatusPage,
    all_monitor_ids: &[Uuid],
    start_at: DateTime<Utc>,
    end_at: DateTime<Utc>,
) -> Result<(HashMap<Uuid, HashSet<Uuid>>, HashSet<Uuid>), sqlx::Error> {
    let mut incidents_by_monitor: HashMap<Uuid, HashSet<Uuid>> = HashMap::new();
    let mut page_incidents: HashSet<Uuid> = HashSet::new();
    if !page.show_incidents || all_monitor_ids.is_empty() {
        return Ok((incidents_by_monitor, page_incidents));
    }
    let inc_rows: Vec<(Uuid, Uuid)> = if page.only_show_scoped_incidents {
        sqlx::query_as(
            r#"SELECT DISTINCT i."_id", im."monitorId"
               FROM "Incident" i
               JOIN "IncidentMonitor" im ON im."incidentId" = i."_id"
               JOIN "IncidentStatusPage" isp
                 ON isp."incidentId" = i."_id" AND isp."statusPageId" = $5
               WHERE i."projectId" = $1
                 AND i."deletedAt" IS NULL
                 AND i."isVisibleOnStatusPage" = TRUE
                 AND COALESCE(i."isPrivate", FALSE) = FALSE
                 AND COALESCE(i."isScopedToStatusPages", FALSE) = TRUE
                 AND i."createdAt" >= $2
                 AND i."createdAt" <= $3
                 AND im."monitorId" = ANY($4::uuid[])"#,
        )
        .bind(page.project_id)
        .bind(start_at)
        .bind(end_at)
        .bind(all_monitor_ids)
        .bind(page.id)
        .fetch_all(pool)
        .await?
    } else {
        sqlx::query_as(
            r#"SELECT DISTINCT i."_id", im."monitorId"
               FROM "Incident" i
               JOIN "IncidentMonitor" im ON im."incidentId" = i."_id"
               WHERE i."projectId" = $1
                 AND i."deletedAt" IS NULL
                 AND i."isVisibleOnStatusPage" = TRUE
                 AND COALESCE(i."isPrivate", FALSE) = FALSE
                 AND (
                     COALESCE(i."isScopedToStatusPages", FALSE) = FALSE
                     OR EXISTS (
                         SELECT 1 FROM "IncidentStatusPage" isp
                         WHERE isp."incidentId" = i."_id" AND isp."statusPageId" = $5
                     )
                 )
                 AND i."createdAt" >= $2
                 AND i."createdAt" <= $3
                 AND im."monitorId" = ANY($4::uuid[])"#,
        )
        .bind(page.project_id)
        .bind(start_at)
        .bind(end_at)
        .bind(all_monitor_ids)
        .bind(page.id)
        .fetch_all(pool)
        .await?
    };
    for (inc_id, mon_id) in inc_rows {
        page_incidents.insert(inc_id);
        incidents_by_monitor
            .entry(mon_id)
            .or_default()
            .insert(inc_id);
    }
    Ok((incidents_by_monitor, page_incidents))
}

/// The precision a report shows a resource or a group with: two decimals where none is chosen.
fn report_precision(stored: Option<&str>) -> UptimePrecision {
    UptimePrecision::from_stored(stored).unwrap_or(UptimePrecision::TwoDecimal)
}

fn merged_report_totals_for(
    spans_by_monitor: &HashMap<Uuid, Vec<ReportTimelineSpan>>,
    downtime_status_ids: &HashSet<Uuid>,
    mids: &[Uuid],
) -> (f64, f64) {
    let mut covered = Vec::new();
    let mut down = Vec::new();
    for mid in mids {
        if let Some(spans) = spans_by_monitor.get(mid) {
            for sp in spans {
                covered.push((sp.starts_at, sp.ends_at));
                if downtime_status_ids.contains(&sp.status_id) {
                    down.push((sp.starts_at, sp.ends_at));
                }
            }
        }
    }
    (
        merge_time_intervals_secs(&covered),
        merge_time_intervals_secs(&down),
    )
}

fn report_incident_count_for(
    incidents_by_monitor: &HashMap<Uuid, HashSet<Uuid>>,
    mids: &[Uuid],
) -> i64 {
    let mut distinct = HashSet::new();
    for mid in mids {
        if let Some(set) = incidents_by_monitor.get(mid) {
            distinct.extend(set.iter().copied());
        }
    }
    distinct.len() as i64
}

fn compute_report_group_metrics(
    groups: &[ReportGroupRow],
    resources: &[ReportResourceData],
    spans_by_monitor: &HashMap<Uuid, Vec<ReportTimelineSpan>>,
    downtime_status_ids: &HashSet<Uuid>,
    incidents_by_monitor: &HashMap<Uuid, HashSet<Uuid>>,
) -> HashMap<Uuid, ComputedGroupMetrics> {
    let mut children_map: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    for g in groups {
        if let Some(pid) = g.parent_id {
            children_map.entry(pid).or_default().push(g.id);
        }
    }
    let mut group_metrics: HashMap<Uuid, ComputedGroupMetrics> = HashMap::new();
    for g in groups {
        let mut subtree: HashSet<Uuid> = HashSet::new();
        let mut stack = vec![g.id];
        while let Some(cur) = stack.pop() {
            if subtree.insert(cur) {
                if let Some(kids) = children_map.get(&cur) {
                    stack.extend(kids.iter().copied());
                }
            }
        }
        let mut sub_res_count = 0usize;
        let mut sub_uptimes: Vec<f64> = Vec::new();
        let mut sub_down_max: f64 = 0.0;
        let mut sub_monitors: Vec<Uuid> = Vec::new();
        let mut sub_mon_set: HashSet<Uuid> = HashSet::new();

        for res in resources {
            if res
                .status_page_group_id
                .is_some_and(|gid| subtree.contains(&gid))
            {
                sub_res_count += 1;
                if let Some(pct) = res.uptime_percent {
                    sub_uptimes.push(pct);
                }
                sub_down_max = sub_down_max.max(res.downtime_secs);
                for &m in &res.monitor_ids {
                    if sub_mon_set.insert(m) {
                        sub_monitors.push(m);
                    }
                }
            }
        }

        let (_, merged_sub_down) =
            merged_report_totals_for(spans_by_monitor, downtime_status_ids, &sub_monitors);
        let group_down = merged_sub_down.max(sub_down_max);
        let group_uptime = g.precision.average(&sub_uptimes);
        let group_uptime_str = group_uptime.map_or_else(
            || EMPTY_VALUE_MARK.to_string(),
            |percent| format!("{}%", number_to_string(percent)),
        );
        let downtime_minutes = group_uptime.map(|_| downtime_minutes_ceil(group_down));

        group_metrics.insert(
            g.id,
            ComputedGroupMetrics {
                total_resources: sub_res_count,
                uptime_percent_as_string: group_uptime_str,
                downtime_minutes,
                total_incident_count: report_incident_count_for(
                    incidents_by_monitor,
                    &sub_monitors,
                ),
            },
        );
    }
    group_metrics
}

pub(super) struct StatusPageReportTemplateInput<'a> {
    pub(super) page: &'a LoadedStatusPage,
    pub(super) translator: &'a ServerTranslator,
    pub(super) period: &'a StatusPageReportPeriodTexts,
    pub(super) report_timezone: &'a str,
    /// The time zone of the service hours it is measured over; `None` around the clock.
    pub(super) service_hours_timezone: Option<&'a str>,
    pub(super) average_uptime_percent: &'a str,
    pub(super) total_downtime_in_hours_and_minutes: &'a str,
    pub(super) total_incidents: i64,
    pub(super) has_resources: bool,
    pub(super) has_uptime: bool,
    pub(super) report_resources: Vec<Value>,
    pub(super) report_rows: Vec<Value>,
}

pub(super) fn build_status_page_report_template_vars(
    input: StatusPageReportTemplateInput<'_>,
) -> Map<String, Value> {
    let StatusPageReportTemplateInput {
        page,
        translator,
        period,
        report_timezone,
        service_hours_timezone,
        average_uptime_percent,
        total_downtime_in_hours_and_minutes,
        total_incidents,
        has_resources,
        has_uptime,
        report_resources,
        report_rows,
    } = input;
    let total_resources = report_resources.len();
    let mut vars = Map::new();
    vars.insert("statusPageName".to_string(), json!(page.name));
    vars.insert("statusPageUrl".to_string(), json!(page.url));
    // Node's report gives the page's address as its details too, for a custom template to link.
    vars.insert("detailsUrl".to_string(), json!(page.url));
    vars.insert("logoUrl".to_string(), json!(page.logo_url));
    vars.insert(
        "isPublicStatusPage".to_string(),
        json!(if page.is_public { "true" } else { "false" }),
    );
    vars.insert(
        "hasResources".to_string(),
        json!(if has_resources { "true" } else { "false" }),
    );
    vars.insert(
        "hasUptime".to_string(),
        json!(if has_uptime { "true" } else { "false" }),
    );
    vars.insert(
        "subscriberEmailNotificationFooterText".to_string(),
        json!(subscriber_email_footer(
            page.footer_text.as_deref(),
            translator
        )),
    );
    vars.insert("reportPeriod".to_string(), json!(period.period_name));
    vars.insert(
        "report".to_string(),
        json!({
            "reportDates": period.report_dates,
            "reportPeriodName": period.period_name,
            "averageUptimePercent": average_uptime_percent,
            "reportStartDate": period.start_date,
            "reportEndDate": period.end_date,
            "reportTimezone": report_timezone,
            "serviceHoursTimezone": service_hours_timezone,
            "totalDowntimeInHoursAndMinutes": total_downtime_in_hours_and_minutes,
            "totalIncidents": total_incidents,
            "totalResources": total_resources,
            "resources": report_resources,
            "rows": report_rows,
            "hasGroups": false,
        }),
    );
    vars
}
