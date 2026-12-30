//! Proved by the bill (Node's `CloudSavingsBillReader` and `Types/Cloud/CloudSavingsMeasure`):
//! whether a savings change saved what it promised, from what its cloud billed its resource
//! before and after it. Read after each read of a project's costs
//! ([`crate::cloud_costs::lane`]); the Savings page adds up only what the bill showed
//! ([`super::summary`]).
//!
//! - Before: the resource's cost a day over the seven full UTC days before the day of the change.
//! - After: its cost a day over the full days after it, up to two days ago - a cloud's bill for
//!   the last day or two still moves - once there are three of them. A day the account's costs
//!   were read but the resource has none cost it nothing: a deleted disk is billed nothing.
//! - Realised when the cost a day fell by at least a quarter of what was promised, the fall made
//!   a month; not seen when it did not; and not measurable when the resource was never billed by
//!   name (its cloud does not, or AWS's costs per resource are off) or the account's costs
//!   stopped being read.

use super::runner::{STATUS_APPLIED, STATUS_APPLIED_WITHOUT_ASKING, STATUS_UNDONE};
use crate::cloud_costs::lane::resource_key;
use crate::cloud_costs::writer::COST_TABLE;
use chrono::{DateTime, Days, NaiveDate, NaiveTime, Utc};
use ou_analytics_api::cloud_cost::reader::json_number;
use ou_db_ch::{
    format_clickhouse_datetime, ChParamType, ClickHouseClient, ParamOptions, QuerySettings,
    Statement, TimeoutOverflowMode,
};
use ou_runtime::job_failures::one_failed;
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use uuid::Uuid;

/// The full days before a change its resource's cost is compared with
/// (`CLOUD_SAVINGS_BASELINE_DAYS`).
const BASELINE_DAYS: u64 = 7;
/// The full days of cost after a change before its saving is said realised
/// (`CLOUD_SAVINGS_MEASURE_DAYS`).
const MEASURE_DAYS: i64 = 3;
/// How long a change is measured at most (`CLOUD_SAVINGS_MEASURE_GIVE_UP_DAYS`).
const GIVE_UP_DAYS: i64 = 21;
/// A fall smaller than this share of what was promised is the bill's noise
/// (`CLOUD_SAVINGS_REALISED_MIN_SHARE`).
const REALISED_MIN_SHARE: f64 = 0.25;
/// `CLOUD_DAYS_IN_AVERAGE_MONTH`.
const DAYS_IN_AVERAGE_MONTH: f64 = 365.25 / 12.0;
/// The changes measured in one project in one run, at most (`CLOUD_SAVINGS_MEASURED_PER_RUN`).
const MEASURED_PER_RUN: i64 = 100;

/// What the bill says of a change (`CloudSavingsMeasurement`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Measurement {
    /// Waiting for enough days of the resource's cost after the change.
    Measuring,
    /// The resource's cost fell.
    Realised,
    /// It did not.
    NotSeen,
    /// The bill does not name the resource, or stopped being read.
    CannotMeasure,
}

impl Measurement {
    /// As a change keeps it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Measuring => "Measuring",
            Self::Realised => "Realised",
            Self::NotSeen => "NotSeen",
            Self::CannotMeasure => "CannotMeasure",
        }
    }
}

/// The days a change is measured over, each range without its end
/// (`CloudSavingsMeasureWindows`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MeasureWindows {
    /// The days before it.
    pub before: Range<NaiveDate>,
    /// The full days after it whose bill has settled; none yet when empty.
    pub after: Range<NaiveDate>,
    /// Whether `after` can grow no more: the change was undone, and that day has settled.
    pub is_closed: bool,
}

impl MeasureWindows {
    /// The windows of a change made at `applied_at`, as they are at `now`
    /// (`getCloudSavingsMeasureWindows`).
    pub fn of(
        applied_at: DateTime<Utc>,
        undone_at: Option<DateTime<Utc>>,
        now: DateTime<Utc>,
    ) -> Self {
        let changed = applied_at.date_naive();
        let after_start = changed + Days::new(1);
        // A cloud's bill still moves for two days: the day before yesterday is the last settled.
        let settled = now.date_naive() - Days::new(1);
        let undone = undone_at.map(|at| at.date_naive());
        let after_end = undone.map_or(settled, |undone| undone.min(settled));
        Self {
            before: changed - Days::new(BASELINE_DAYS)..changed,
            after: after_start..after_end.max(after_start),
            is_closed: undone.is_some_and(|undone| undone <= settled),
        }
    }

    fn after_days(&self) -> i64 {
        (self.after.end - self.after.start).num_days()
    }
}

/// What a change's resource was billed in its windows (`CloudSavingsCostRead`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CostRead {
    /// Before the change.
    pub before: f64,
    /// On how many days before it something was billed.
    pub before_days: u32,
    /// After it.
    pub after: f64,
    /// Whether the account's costs were read up to the end of the days after it.
    pub is_read_through: bool,
}

/// What the bill says of a change, and its figures (`CloudSavingsJudgement`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Judgement {
    /// What it says.
    pub measurement: Measurement,
    /// The resource's cost a day before the change.
    pub cost_before_daily: Option<f64>,
    /// Its cost a day after it.
    pub cost_after_daily: Option<f64>,
    /// The fall, made a month.
    pub realised_monthly_savings: Option<f64>,
}

fn cents(amount: f64) -> f64 {
    (amount * 100.0).round() / 100.0
}

/// What the bill says of a change promised to save `promised_monthly` a month
/// (`judgeCloudSavings`).
pub fn judge(
    windows: &MeasureWindows,
    costs: CostRead,
    promised_monthly: f64,
    applied_at: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Judgement {
    let said = |measurement| Judgement {
        measurement,
        cost_before_daily: None,
        cost_after_daily: None,
        realised_monthly_savings: None,
    };
    // Never billed by name before the change: nothing to compare with.
    if costs.before_days == 0 || costs.before <= 0.0 {
        return said(Measurement::CannotMeasure);
    }
    let before_daily = costs.before / f64::from(costs.before_days);
    let days = windows.after_days();
    if days < MEASURE_DAYS || !costs.is_read_through {
        // Undone too soon to prove, or never read in time: it never will be.
        let is_too_late = now - applied_at > chrono::Duration::days(GIVE_UP_DAYS);
        let never = is_too_late || (windows.is_closed && days < MEASURE_DAYS);
        return Judgement {
            cost_before_daily: Some(cents(before_daily)),
            ..said(if never {
                Measurement::CannotMeasure
            } else {
                Measurement::Measuring
            })
        };
    }
    let after_daily = costs.after.max(0.0) / days as f64;
    let realised = ((before_daily - after_daily) * DAYS_IN_AVERAGE_MONTH).max(0.0);
    let is_seen = realised > 0.0 && realised >= promised_monthly.max(0.0) * REALISED_MIN_SHARE;
    Judgement {
        cost_before_daily: Some(cents(before_daily)),
        cost_after_daily: Some(cents(after_daily)),
        realised_monthly_savings: Some(cents(realised)),
        ..said(if is_seen {
            Measurement::Realised
        } else {
            Measurement::NotSeen
        })
    }
}

/// A change still being measured.
#[derive(Debug, Clone)]
struct Change {
    id: Uuid,
    applied_at: DateTime<Utc>,
    promised_monthly: f64,
    /// The ids its resource may be billed under (`getCostKeys`): the saving's own, the bare one
    /// its change was made to, its ARM id, and the one OneUptime holds the resource by.
    keys: BTreeSet<String>,
    windows: MeasureWindows,
}

/// What one of an account's resources was billed on one day.
#[derive(Debug, Clone, PartialEq)]
struct CostDay {
    key: String,
    /// The UTC day, as "2026-11-03".
    day: String,
    cost: f64,
    is_billed: bool,
}

fn day_text(day: NaiveDate) -> String {
    day.format("%Y-%m-%d").to_string()
}

/// One change's figures, from its account's days (`readCosts`): what its ids were billed in its
/// windows, on how many days before it they billed something, and whether the account has costs
/// on the last day after it (`read_days`).
fn costs_of(change: &Change, cost_days: &[CostDay], read_days: &BTreeSet<String>) -> CostRead {
    let within = |days: &Range<NaiveDate>, day: &str| {
        (day_text(days.start).as_str()..day_text(days.end).as_str()).contains(&day)
    };
    let mut costs = CostRead::default();
    let mut billed_days: BTreeSet<&str> = BTreeSet::new();
    for cost in cost_days
        .iter()
        .filter(|cost| change.keys.contains(&cost.key))
    {
        if within(&change.windows.before, &cost.day) {
            costs.before += cost.cost;
            if cost.is_billed {
                billed_days.insert(&cost.day);
            }
        }
        if within(&change.windows.after, &cost.day) {
            costs.after += cost.cost;
        }
    }
    costs.before_days = u32::try_from(billed_days.len()).unwrap_or(u32::MAX);
    costs.is_read_through = !change.keys.is_empty()
        && change.windows.after_days() > 0
        && read_days.contains(&day_text(change.windows.after.end - Days::new(1)));
    costs
}

fn day_start(day: NaiveDate) -> String {
    format_clickhouse_datetime(day.and_time(NaiveTime::MIN).and_utc())
}

/// The costs of an account on the days of `days`, as far as `WHERE` goes.
fn account_days(
    select: &str,
    project_id: Uuid,
    account: Uuid,
    days: Range<NaiveDate>,
) -> Statement {
    let mut statement = Statement::from_sql(format!(
        "SELECT {select} FROM {COST_TABLE} WHERE projectId = "
    ));
    statement.push_text_param(&project_id.to_string(), ParamOptions::plain());
    statement.push_sql(" AND cloudAccountId = ");
    statement.push_text_param(&account.to_string(), ParamOptions::plain());
    statement.push_sql(" AND day >= ");
    statement.push_param(ChParamType::DateTime, day_start(days.start));
    statement.push_sql(" AND day < ");
    statement.push_param(ChParamType::DateTime, day_start(days.end));
    statement
}

/// What each of `keys` was billed on each of `days` (`buildCostDaysStatement`).
fn cost_days_statement(
    project_id: Uuid,
    account: Uuid,
    keys: &[String],
    days: Range<NaiveDate>,
) -> Statement {
    let mut statement = account_days(
        "resourceId AS resourceKey, toString(toDate(day, 'UTC')) AS dayText, sum(cost) AS total, countIf(cost != 0) AS billedRows",
        project_id,
        account,
        days,
    );
    // `IN`, so that the index on resourceId prunes what is read.
    statement.push_sql(" AND resourceId IN ");
    statement.push_text_in_list(keys, false);
    statement.push_sql(" GROUP BY resourceKey, dayText");
    statement
}

/// The days of `days` an account has costs on (`buildAccountDaysStatement`).
fn read_days_statement(project_id: Uuid, account: Uuid, days: Range<NaiveDate>) -> Statement {
    let mut statement = account_days(
        "DISTINCT toString(toDate(day, 'UTC')) AS dayText",
        project_id,
        account,
        days,
    );
    statement.push_sql(" ORDER BY dayText");
    statement
}

async fn read_rows(
    clickhouse: &ClickHouseClient,
    statement: &Statement,
) -> Result<Vec<Value>, String> {
    let settings = QuerySettings {
        max_execution_time_secs: Some(60),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        ..QuerySettings::default()
    };
    clickhouse
        .query_statement_json_values(statement, &settings)
        .await
        .map_err(|error| error.to_string())
}

fn text_of(row: &Value, key: &str) -> String {
    row.get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// The changes of a project still being measured, by account, the ones read longest ago first.
async fn load_changes(
    pool: &PgPool,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> Result<BTreeMap<Uuid, Vec<Change>>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT change."_id", change."cloudAccountId", change."provider", change."resourceId",
                  change."target"->>'armId' AS "armId", change."target"->>'id' AS "targetId",
                  resource."providerResourceId", change."monthlySavings"::float8 AS "promised",
                  change."appliedAt", change."undoneAt"
           FROM "CloudSavingsAction" AS change
           LEFT JOIN "CloudResource" AS resource
             ON resource."_id" = change."cloudResourceId" AND resource."deletedAt" IS NULL
           WHERE change."projectId" = $1 AND change."deletedAt" IS NULL
             AND change."measurement" = 'Measuring' AND change."status" = ANY($2)
             AND change."appliedAt" IS NOT NULL
           ORDER BY change."measuredAt" ASC NULLS FIRST, change."_id" ASC
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind([STATUS_APPLIED, STATUS_APPLIED_WITHOUT_ASKING, STATUS_UNDONE])
    .bind(MEASURED_PER_RUN)
    .fetch_all(pool)
    .await?;
    let mut changes: BTreeMap<Uuid, Vec<Change>> = BTreeMap::new();
    for row in &rows {
        let provider: String = row.try_get("provider")?;
        let mut keys = BTreeSet::new();
        for column in ["resourceId", "armId", "targetId", "providerResourceId"] {
            let id: Option<String> = row.try_get(column)?;
            let key = resource_key(&provider, id.as_deref().unwrap_or_default());
            if !key.is_empty() {
                keys.insert(key);
            }
        }
        let applied_at: DateTime<Utc> = row.try_get("appliedAt")?;
        changes
            .entry(row.try_get("cloudAccountId")?)
            .or_default()
            .push(Change {
                id: row.try_get("_id")?,
                applied_at,
                promised_monthly: row.try_get("promised")?,
                keys,
                windows: MeasureWindows::of(applied_at, row.try_get("undoneAt")?, now),
            });
    }
    Ok(changes)
}

/// One account's changes, read against its bill and each one's judgement kept: how many the bill
/// settled (`measureAccount`).
async fn measure_account(
    pool: &PgPool,
    clickhouse: &ClickHouseClient,
    (project_id, account): (Uuid, Uuid),
    changes: &[Change],
    now: DateTime<Utc>,
) -> Result<usize, String> {
    let keys: BTreeSet<&String> = changes.iter().flat_map(|change| &change.keys).collect();
    let keys: Vec<String> = keys.into_iter().cloned().collect();
    let start = changes.iter().map(|change| change.windows.before.start);
    let end = changes.iter().map(|change| change.windows.after.end);
    let mut cost_days = Vec::new();
    let mut read_days = BTreeSet::new();
    if let (Some(start), Some(end), false) = (start.min(), end.max(), keys.is_empty()) {
        let statement = cost_days_statement(project_id, account, &keys, start..end);
        for row in read_rows(clickhouse, &statement).await? {
            cost_days.push(CostDay {
                key: text_of(&row, "resourceKey"),
                day: text_of(&row, "dayText"),
                cost: json_number(row.get("total")),
                is_billed: json_number(row.get("billedRows")) > 0.0,
            });
        }
        let statement = read_days_statement(project_id, account, start..end);
        for row in read_rows(clickhouse, &statement).await? {
            read_days.insert(text_of(&row, "dayText"));
        }
    }
    let mut settled = 0;
    for change in changes {
        let judgement = judge(
            &change.windows,
            costs_of(change, &cost_days, &read_days),
            change.promised_monthly,
            change.applied_at,
            now,
        );
        // A figure the bill did not give this time keeps what it was.
        sqlx::query(
            r#"UPDATE "CloudSavingsAction"
               SET "measurement" = $2, "measuredAt" = $3,
                   "costBeforeDaily" = COALESCE($4::float8::numeric, "costBeforeDaily"),
                   "costAfterDaily" = COALESCE($5::float8::numeric, "costAfterDaily"),
                   "realisedMonthlySavings" =
                       COALESCE($6::float8::numeric, "realisedMonthlySavings"),
                   "updatedAt" = $3, "version" = "version" + 1
               WHERE "_id" = $1 AND "measurement" = 'Measuring' AND "deletedAt" IS NULL"#,
        )
        .bind(change.id)
        .bind(judgement.measurement.as_str())
        .bind(now)
        .bind(judgement.cost_before_daily)
        .bind(judgement.cost_after_daily)
        .bind(judgement.realised_monthly_savings)
        .execute(pool)
        .await
        .map_err(|error| error.to_string())?;
        settled += usize::from(judgement.measurement != Measurement::Measuring);
    }
    Ok(settled)
}

/// Reads the savings changes of a project that are still being measured against the costs just
/// read (`measureProject`): how many the bill settled. An account whose changes could not be
/// read leaves the others' measured, and is read again after the next read of costs.
pub async fn measure_project(
    pool: &PgPool,
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> usize {
    let changes = match load_changes(pool, project_id, now).await {
        Ok(changes) => changes,
        Err(error) => {
            tracing::error!(
                "Cloud savings: the changes of project {project_id} could not be read against the bill: {error}"
            );
            one_failed("projects", &error);
            return 0;
        }
    };
    let mut settled = 0;
    for (account, changes) in &changes {
        let measured =
            measure_account(pool, clickhouse, (project_id, *account), changes, now).await;
        match measured {
            Ok(count) => settled += count,
            Err(error) => {
                tracing::error!(
                "Cloud savings: the changes in account {account} of project {project_id} could not be read against the bill: {error}"
            );
                one_failed("cloud accounts", &error);
            }
        }
    }
    settled
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default()
    }

    fn day(text: &str) -> NaiveDate {
        NaiveDate::parse_from_str(text, "%Y-%m-%d").unwrap_or_default()
    }

    #[test]
    fn a_change_is_measured_over_the_week_before_and_the_settled_days_after() {
        let applied = at("2026-12-08T15:30:00Z");
        let windows = MeasureWindows::of(applied, None, at("2026-12-14T02:00:00Z"));
        assert_eq!(windows.before, day("2026-12-01")..day("2026-12-08"));
        assert_eq!(windows.after, day("2026-12-09")..day("2026-12-13"));
        assert!(!windows.is_closed);
        // The day after it: nothing has settled.
        let fresh = MeasureWindows::of(applied, None, at("2026-12-09T02:00:00Z"));
        assert_eq!(fresh.after_days(), 0);
        // Undone on the 11th: the days it stood, and no more.
        let undone = at("2026-12-11T09:00:00Z");
        let windows = MeasureWindows::of(applied, Some(undone), at("2026-12-14T02:00:00Z"));
        assert_eq!(windows.after, day("2026-12-09")..day("2026-12-11"));
        assert!(windows.is_closed);
        let windows = MeasureWindows::of(applied, Some(undone), at("2026-12-11T10:00:00Z"));
        assert!(!windows.is_closed, "that day's bill still moves");
    }

    #[test]
    fn a_saving_is_realised_when_the_cost_a_day_fell_by_a_quarter_of_what_was_promised() {
        let applied = at("2026-12-01T12:00:00Z");
        let now = at("2026-12-08T12:00:00Z");
        let windows = MeasureWindows::of(applied, None, now);
        assert_eq!(windows.after_days(), 5);
        let read = |before: f64, after: f64| CostRead {
            before,
            before_days: 7,
            after,
            is_read_through: true,
        };
        let judged = |costs, promised| judge(&windows, costs, promised, applied, now);
        // From 2 a day to 0.5 a day: 1.5 a day is 45.66 a month.
        let seen = judged(read(14.0, 2.5), 60.0);
        assert_eq!(seen.measurement, Measurement::Realised);
        assert_eq!(seen.cost_before_daily, Some(2.0));
        assert_eq!(seen.cost_after_daily, Some(0.5));
        assert_eq!(seen.realised_monthly_savings, Some(45.66));
        // Less than a quarter of 200 a month is the bill's noise.
        assert_eq!(
            judged(read(14.0, 2.5), 200.0).measurement,
            Measurement::NotSeen
        );
        // It rose: nothing was saved.
        let rose = judged(read(14.0, 20.0), 0.0);
        assert_eq!(rose.measurement, Measurement::NotSeen);
        assert_eq!(rose.realised_monthly_savings, Some(0.0));
        // Never billed by name.
        let nameless = judged(CostRead::default(), 60.0);
        assert_eq!(nameless.measurement, Measurement::CannotMeasure);
        assert_eq!(nameless.cost_before_daily, None);
    }

    #[test]
    fn a_change_waits_for_its_days_and_is_given_up_after_three_weeks() {
        let applied = at("2026-12-01T12:00:00Z");
        let before = CostRead {
            before: 7.0,
            before_days: 7,
            ..CostRead::default()
        };
        let judged = |undone: Option<&str>, now: &str, costs| {
            let windows = MeasureWindows::of(applied, undone.map(at), at(now));
            judge(&windows, costs, 10.0, applied, at(now)).measurement
        };
        assert_eq!(
            judged(None, "2026-12-04T12:00:00Z", before),
            Measurement::Measuring
        );
        // Its days are there, and the account's costs are not read up to them.
        assert_eq!(
            judged(None, "2026-12-10T12:00:00Z", before),
            Measurement::Measuring
        );
        assert_eq!(
            judged(None, "2026-12-23T12:00:00Z", before),
            Measurement::CannotMeasure
        );
        // Undone the day after: it never stands for three days.
        assert_eq!(
            judged(Some("2026-12-02T12:00:00Z"), "2026-12-05T12:00:00Z", before),
            Measurement::CannotMeasure
        );
    }

    #[test]
    fn a_resources_days_are_added_up_under_every_id_the_bill_names_it_by() {
        let applied = at("2026-12-08T15:30:00Z");
        let change = Change {
            id: Uuid::nil(),
            applied_at: applied,
            promised_monthly: 10.0,
            keys: BTreeSet::from(["i-1".to_string(), "arn:i-1".to_string()]),
            windows: MeasureWindows::of(applied, None, at("2026-12-14T02:00:00Z")),
        };
        let cost = |key: &str, day: &str, cost: f64| CostDay {
            key: key.to_string(),
            day: day.to_string(),
            cost,
            is_billed: cost != 0.0,
        };
        let days = [
            cost("i-1", "2026-12-06", 2.0),
            cost("arn:i-1", "2026-12-06", 1.0),
            cost("i-1", "2026-12-07", 3.0),
            // The day of the change is in neither window, and another's cost is not its.
            cost("i-1", "2026-12-08", 9.0),
            cost("i-2", "2026-12-07", 9.0),
            cost("i-1", "2026-12-12", 1.0),
            cost("i-1", "2026-12-13", 9.0),
        ];
        let read_days = BTreeSet::from(["2026-12-12".to_string()]);
        assert_eq!(
            costs_of(&change, &days, &read_days),
            CostRead {
                before: 6.0,
                before_days: 2,
                after: 1.0,
                is_read_through: true,
            }
        );
        assert!(!costs_of(&change, &days, &BTreeSet::new()).is_read_through);
    }
}
