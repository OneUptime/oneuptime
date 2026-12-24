//! When a status page's email reports go out, and whether its visitors may subscribe by SMS:
//! what a write to a page is held to, and the report columns it has to carry besides the ones
//! it was sent (Node's `StatusPageReportScheduleUtil` and `StatusPageService.onBeforeUpdate`).
//!
//! A schedule is two columns: when the first report goes out (`reportStartDateTime`) and how
//! often one follows it (`reportRecurringInterval`), both read in the report's time zone. The
//! worker sends on a third, `sendNextReportBy`, which is worked out from them here whenever the
//! schedule changes, reports are switched on, or the worker moves it on. A page whose reports
//! are switched on without a schedule gets the default one: every month, on the 1st at 09:00.

use super::status_page_users::object_of;
use super::*;
use crate::column_value::to_stored_boolean;
use crate::report_schedule::{
    date_value, default_first_send_date, known_zone, next_date_after, to_date, to_recurring,
    IntervalType, Recurring,
};

const SWITCH: &str = "isReportEnabled";
const FIRST_REPORT: &str = "reportStartDateTime";
const INTERVAL: &str = "reportRecurringInterval";
const TIMEZONE: &str = "reportTimezone";
const PERIOD_TYPE: &str = "reportPeriodType";
const NEXT_REPORT: &str = "sendNextReportBy";

/// Each report covering the whole calendar period before it
/// (`StatusPageReportPeriodType.PreviousCalendarPeriod`).
const DEFAULT_PERIOD_TYPE: &str = "Previous Calendar Period";

/// How often reports go out when nothing says.
const EVERY_MONTH: Recurring = Recurring {
    interval_type: IntervalType::Month,
    interval_count: 1.0,
};

const FIRST_REPORT_PROBLEM: &str = "reportStartDateTime is not a date and time. Send it as an ISO 8601 string, such as 2026-11-01T09:00:00.000Z.";
const INTERVAL_PROBLEM: &str = "reportRecurringInterval is not a recurring interval. Send it as {\"_type\": \"Recurring\", \"value\": {\"intervalType\": \"Month\", \"intervalCount\": 1}}, with an interval type of Hour, Day, Week, Month or Year and a count of 1 or more.";

/// Refusal when visitors are let subscribe to a status page by SMS while the project sends none
/// (`STATUS_PAGE_SMS_SUBSCRIPTIONS_SMS_OFF_MESSAGE`).
const STATUS_PAGE_SMS_SUBSCRIPTIONS_SMS_OFF_MESSAGE: &str = "Visitors can't subscribe by SMS while SMS is off in this project. A Project Owner, a Billing Admin or someone with Manage Billing can turn it on in Project Settings > Notifications > Notification Channels.";

/// The report columns of the pages one update wrote, for pages that need different ones.
pub(super) struct ReportColumnsOfPages(Vec<(Uuid, PgRow)>);

/// Refuses a first report date or an interval nobody could read back
/// (`StatusPageReportScheduleUtil.getWriteProblem`). Null clears the column.
fn check_schedule_can_be_read(write: &PgRow) -> Result<(), DbError> {
    let sent = |column: &str| write.get(column).filter(|value| !value.is_null());
    let is_date = |value: &Value| !value.is_number() && to_date(Some(value)).is_some();
    let problem = if sent(FIRST_REPORT).is_some_and(|value| !is_date(value)) {
        FIRST_REPORT_PROBLEM
    } else if sent(INTERVAL).is_some_and(|value| to_recurring(Some(value)).is_none()) {
        INTERVAL_PROBLEM
    } else {
        return Ok(());
    };
    Err(DbError::BadData(problem.to_string()))
}

/// Whether a write touches what reports are sent on (`isReportWrite`): any other needs no
/// report column.
fn is_report_write(write: &PgRow) -> bool {
    [SWITCH, FIRST_REPORT, INTERVAL, TIMEZONE, NEXT_REPORT]
        .iter()
        .any(|column| write.contains_key(*column))
}

/// The report columns a write to a status page has to carry as well, for one page: `write` is
/// what is sent, `stored` what the page holds now - nothing, for a page being created
/// (`getScheduleWrite`).
///
/// - Reports switched on, or rescheduled while on, get the parts of the default schedule that
///   are missing. One the page holds or the caller sends is kept.
/// - The next report's time is worked out again whenever the schedule changes, reports are
///   switched on - a page switched back on after a month off sends nothing for the month it
///   missed - or the worker moves it on.
/// - Switching reports off adds nothing, and the page keeps its schedule for the next time.
///
/// A null counts as sent: it clears the column, and while reports are on the default takes its
/// place.
fn report_columns_to_add(write: &PgRow, stored: &PgRow, now: DateTime<Utc>) -> PgRow {
    let mut added = PgRow::new();
    if !is_report_write(write) {
        return added;
    }
    let writes = |column: &str| write.contains_key(column);
    let after_write = |column: &str| write.get(column).or_else(|| stored.get(column));

    let is_on = to_stored_boolean(after_write(SWITCH)) == Some(true);
    let was_on = to_stored_boolean(stored.get(SWITCH)) == Some(true);
    let zone = known_zone(
        after_write(TIMEZONE)
            .and_then(Value::as_str)
            .unwrap_or_default(),
    );
    let mut first_report = to_date(after_write(FIRST_REPORT));
    let mut interval = to_recurring(after_write(INTERVAL));
    let mut is_rescheduled = writes(FIRST_REPORT) || writes(INTERVAL) || writes(TIMEZONE);

    if is_on && (is_rescheduled || writes(SWITCH)) {
        if first_report.is_none() && interval.is_none() && !writes(PERIOD_TYPE) {
            added.insert(PERIOD_TYPE.to_string(), json!(DEFAULT_PERIOD_TYPE));
        }
        let every = *interval.get_or_insert_with(|| {
            added.insert(INTERVAL.to_string(), EVERY_MONTH.to_json());
            is_rescheduled = true;
            EVERY_MONTH
        });
        first_report.get_or_insert_with(|| {
            let first = default_first_send_date(zone, now, every.interval_type);
            added.insert(FIRST_REPORT.to_string(), date_value(first));
            is_rescheduled = true;
            first
        });
    }

    let is_turning_on = writes(SWITCH) && is_on && !was_on;
    if let (Some(first_report), Some(interval)) = (first_report, interval) {
        if is_rescheduled || is_turning_on || writes(NEXT_REPORT) {
            added.insert(
                NEXT_REPORT.to_string(),
                date_value(next_date_after(first_report, &interval, now, zone)),
            );
        }
    }
    added
}

/// Gives a status page created with its reports on its schedule - the default one where it was
/// sent none - and the time its first report goes out, which the worker waits for.
pub(super) fn add_report_columns_to_create(data: &mut PgRow) -> Result<(), DbError> {
    check_schedule_can_be_read(data)?;
    let added = report_columns_to_add(data, &PgRow::new(), Utc::now());
    data.extend(added);
    Ok(())
}

/// Works out the report columns an update has to carry as well, for each page from what it
/// holds, and holds the update to the pages it read. Pages that need the same get them in the
/// same write; what is returned, for pages that need different ones, is written once the update
/// is ([`write_report_columns_of_pages`]).
pub(super) async fn add_report_columns_to_update(
    ctx: HookContext<'_>,
    update_by: &mut UpdateBy,
) -> Result<Option<ReportColumnsOfPages>, DbError> {
    if !is_report_write(&update_by.data) {
        return Ok(None);
    }
    check_schedule_can_be_read(&update_by.data)?;
    let select = ["_id", SWITCH, FIRST_REPORT, INTERVAL, TIMEZONE];
    let pages = ctx
        .service
        .find_rows_and_hold_update_to_them(
            ctx.table,
            update_by,
            &object_of(select.map(|column| (column, json!(true)))),
        )
        .await?;
    let now = Utc::now();
    let mut of_pages: Vec<(Uuid, PgRow)> = pages
        .iter()
        .filter_map(|page| {
            let id = relation_id::read(page.get("_id")?)?;
            let added = report_columns_to_add(&update_by.data, page, now);
            Some((Uuid::parse_str(&id).ok()?, added))
        })
        .collect();
    let Some((_, first)) = of_pages.first() else {
        return Ok(None);
    };
    if of_pages.iter().all(|(_, added)| added == first) {
        for (column, value) in first.clone() {
            // Nobody but OneUptime writes the next report's time; the schedule is held to who
            // may set one, and to the plan it needs.
            if column == NEXT_REPORT {
                update_by.server_set_columns.insert(column, value);
            } else {
                update_by.data.insert(column, value);
            }
        }
        return Ok(None);
    }
    of_pages.retain(|(_, added)| !added.is_empty());
    Ok(Some(ReportColumnsOfPages(of_pages)))
}

/// Writes each page's own report columns, for the pages the update wrote. Without the hooks:
/// they are worked out already.
pub(super) async fn write_report_columns_of_pages(
    ctx: HookContext<'_>,
    of_pages: ReportColumnsOfPages,
    updated_ids: &[Uuid],
) -> Result<(), DbError> {
    for (page_id, columns) in of_pages.0 {
        if updated_ids.contains(&page_id) {
            ctx.service
                .update_one_by_id(
                    ctx.table,
                    page_id,
                    columns,
                    None,
                    &InteractionProps::root_no_hooks(),
                )
                .await?;
        }
    }
    Ok(())
}

/// Refuses an update that lets visitors subscribe by SMS on a page whose project sends none,
/// and holds the update to the pages it looked at.
pub(super) async fn check_sms_is_on_where_visitors_subscribe_by_it(
    ctx: HookContext<'_>,
    update_by: &mut UpdateBy,
) -> Result<(), DbError> {
    if to_stored_boolean(update_by.data.get("enableSmsSubscribers")) != Some(true) {
        return Ok(());
    }
    let select = object_of([("_id", json!(true)), ("projectId", json!(true))]);
    let pages = ctx
        .service
        .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
        .await?;
    let projects: HashSet<String> = pages
        .iter()
        .filter_map(|page| page.get("projectId").and_then(relation_id::read))
        .collect();
    if projects.is_empty() {
        return Ok(());
    }
    let ids: Vec<&String> = projects.iter().collect();
    let sending = ctx
        .service
        .count_by(
            table_named("Project")?,
            object_of([
                ("_id", json!({"_type": "Includes", "value": ids})),
                ("enableSmsNotifications", json!(true)),
            ]),
            None,
            &root_props(),
            false,
        )
        .await?
        .count;
    if sending < projects.len() as u64 {
        return Err(DbError::BadData(
            STATUS_PAGE_SMS_SUBSCRIPTIONS_SMS_OFF_MESSAGE.to_string(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A Sunday. The expected times are the ones Node's own tests of these writes give for it.
    fn now() -> DateTime<Utc> {
        to_date(Some(&json!("2026-10-04T12:00:00.000Z"))).unwrap_or_default()
    }

    fn every(interval_type: &str, count: u32) -> Value {
        json!({
            "_type": "Recurring",
            "value": {
                "intervalType": interval_type,
                "intervalCount": {"_type": "PositiveNumber", "value": count},
            }
        })
    }

    fn added(write: Value, stored: Value) -> Value {
        let row = |value: Value| value.as_object().cloned().unwrap_or_default();
        Value::Object(report_columns_to_add(&row(write), &row(stored), now()))
    }

    #[test]
    fn reports_switched_on_without_a_schedule_get_the_default_one() {
        assert_eq!(
            added(
                json!({"isReportEnabled": true}),
                json!({"isReportEnabled": false, "reportTimezone": "UTC"}),
            ),
            json!({
                "reportPeriodType": "Previous Calendar Period",
                "reportRecurringInterval": every("Month", 1),
                "reportStartDateTime": "2026-11-01T09:00:00.000Z",
                "sendNextReportBy": "2026-11-01T09:00:00.000Z",
            })
        );
        // 09:00 where the page's reports are read, whatever its clock did in between.
        assert_eq!(
            added(
                json!({"isReportEnabled": true}),
                json!({"reportTimezone": "America/New_York"}),
            )["sendNextReportBy"],
            json!("2026-11-01T14:00:00.000Z")
        );
        assert_eq!(
            added(
                json!({"isReportEnabled": true, "reportTimezone": "Asia/Kolkata"}),
                json!({}),
            )["reportStartDateTime"],
            json!("2026-11-01T03:30:00.000Z")
        );
    }

    #[test]
    fn a_schedule_that_is_sent_or_held_is_kept_and_only_its_next_report_worked_out() {
        // Sent whole.
        assert_eq!(
            added(
                json!({
                    "isReportEnabled": true,
                    "reportStartDateTime": "2026-10-10T07:30:00.000Z",
                    "reportRecurringInterval": every("Day", 1),
                    "reportPeriodType": "Rolling",
                }),
                json!({}),
            ),
            json!({"sendNextReportBy": "2026-10-10T07:30:00.000Z"})
        );
        // Sent with only how often: the first report is at the next start of that period.
        assert_eq!(
            added(
                json!({"isReportEnabled": true, "reportRecurringInterval": every("Day", 1)}),
                json!({}),
            ),
            json!({
                "reportStartDateTime": "2026-10-05T09:00:00.000Z",
                "sendNextReportBy": "2026-10-05T09:00:00.000Z",
            })
        );
        // Held from before, and switched on again: nothing for the time it was off.
        let held = json!({
            "isReportEnabled": false,
            "reportStartDateTime": "2026-01-05T08:00:00.000Z",
            "reportRecurringInterval": every("Week", 2),
            "reportTimezone": "UTC",
        });
        assert_eq!(
            added(json!({"isReportEnabled": true}), held),
            json!({"sendNextReportBy": "2026-10-12T08:00:00.000Z"})
        );
    }

    #[test]
    fn a_report_on_a_month_s_last_day_stays_there_when_the_worker_moves_it_on() {
        let held = json!({
            "isReportEnabled": true,
            "reportStartDateTime": "2026-08-31T09:00:00.000Z",
            "reportRecurringInterval": every("Month", 1),
            "sendNextReportBy": "2026-09-30T09:00:00.000Z",
        });
        // From the day it was due, the 30th, the next would be the 30th of October.
        assert_eq!(
            added(
                json!({"sendNextReportBy": "2026-10-30T09:00:00.000Z"}),
                held
            ),
            json!({"sendNextReportBy": "2026-10-31T09:00:00.000Z"})
        );
    }

    #[test]
    fn a_write_adds_nothing_while_reports_are_off_or_stay_as_they_are() {
        let on = json!({
            "isReportEnabled": true,
            "reportStartDateTime": "2026-11-01T09:00:00.000Z",
            "reportRecurringInterval": every("Month", 1),
            "reportTimezone": "UTC",
        });
        for (write, stored) in [
            (json!({"isReportEnabled": false}), on.clone()),
            (json!({"isReportEnabled": true}), on.clone()),
            (json!({"name": "Acme Status"}), on),
            (
                json!({"reportStartDateTime": "2026-10-15T10:00:00.000Z"}),
                json!({"isReportEnabled": false}),
            ),
        ] {
            assert_eq!(added(write.clone(), stored), json!({}), "{write}");
        }
    }

    #[test]
    fn a_part_cleared_while_reports_are_on_gets_its_default_back() {
        let held = |is_on: bool| {
            json!({
                "isReportEnabled": is_on,
                "reportStartDateTime": "2026-10-15T10:00:00.000Z",
                "reportRecurringInterval": every("Week", 1),
                "reportTimezone": "UTC",
            })
        };
        let cleared = json!({"reportStartDateTime": null});
        assert_eq!(added(cleared.clone(), held(false)), json!({}));
        // Weekly: the next Monday.
        assert_eq!(
            added(cleared, held(true)),
            json!({
                "reportStartDateTime": "2026-10-05T09:00:00.000Z",
                "sendNextReportBy": "2026-10-05T09:00:00.000Z",
            })
        );
    }

    #[test]
    fn a_schedule_nobody_could_read_back_is_refused() {
        let problem = |write: Value| {
            let write = write.as_object().cloned().unwrap_or_default();
            check_schedule_can_be_read(&write)
                .err()
                .map(|err| err.to_string())
        };
        for interval in [
            json!({}),
            json!({"_type": "Recurring", "value": {"intervalType": "Fortnight"}}),
            json!({"intervalType": "Week", "intervalCount": 1}),
            json!("every week"),
        ] {
            assert_eq!(
                problem(json!({"reportRecurringInterval": interval})).as_deref(),
                Some(INTERVAL_PROBLEM)
            );
        }
        for first in [json!("soon"), json!(true), json!(1_790_000_000_000_i64)] {
            assert_eq!(
                problem(json!({"reportStartDateTime": first})).as_deref(),
                Some(FIRST_REPORT_PROBLEM)
            );
        }
        assert_eq!(
            problem(json!({"reportStartDateTime": null, "reportRecurringInterval": null})),
            None
        );
    }
}
