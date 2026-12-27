//! OneUptime Cloud's marketplace billing jobs: the hourly usage report
//! (`Marketplace:ReportUsage`, Node's `MarketplaceUsageReporter.ts` and
//! `MarketplaceUsageCalculator.ts`) and the daily read-back of purchases
//! (`Marketplace:SyncPurchases`, `MarketplacePurchaseSync.ts` and
//! `MarketplacePurchases.updatePurchase`).
//!
//! For each purchase in force, the period since its last report - normally the
//! last whole hour - is priced (the plan's per-user price and every active
//! monitor's, accrued by the hour; the telemetry staged for the project; its
//! balance top-ups), written down as a `MarketplaceUsageReport` in the
//! transaction that claims what it bills, and only then sent. A report the
//! marketplace does not take now is sent again, as the same record, on the next
//! run; one it will not take any more is marked `Failed` and logged "was NOT
//! billed".

use crate::cloud_marketplace_adapters::{
    CloudMarketplaceAdapters, MarketplaceAdapter, MarketplacePurchase, MarketplacePurchaseFacts,
    MarketplaceUsageRecord, MarketplaceUsageResult, PurchaseStatus, UsageOutcome,
};
use crate::marketplace::{marketplace_usage_hour, CloudMarketplaceKind};
use crate::plan_change_notices::SubscriptionNotices;
use chrono::{DateTime, Datelike, Duration as ChronoDuration, NaiveDate, TimeZone, Timelike, Utc};
use ou_billing::SubscriptionPlans;
use ou_cache::redis_semaphore::{LockRequest, Semaphore};
use ou_cache::CacheBackend;
use ou_domain_core::projects_served_again::{may_serve_again, read_served_before, resume};
use ou_runtime::app_metrics::access::{
    count_marketplace_usage_report, MarketplaceUsageReportOutcome,
};
use ou_runtime::job_failures::one_failed;
use ou_workers::execution::JobDeadline;
use ou_workers::rotation::{order_for_rotation, read_cursor, RotationRun};
use serde_json::{json, Map, Value};
use sqlx::postgres::PgArguments;
use sqlx::query::Query;
use sqlx::{PgPool, Postgres, Row, Transaction};
use std::fmt;
use std::time::Duration;
use uuid::Uuid;

/// A usage unit: one cent (`MARKETPLACE_USAGE_UNIT_IN_USD`).
const MICROS_PER_USD: i64 = 1_000_000;
const MICROS_PER_UNIT: i64 = 10_000;
const MS_PER_HOUR: i64 = 60 * 60 * 1000;
/// A report covers at most this much time (`MAX_PERIOD_IN_HOURS`).
const MAX_PERIOD_IN_HOURS: i64 = 31 * 24 * 3;
/// Every marketplace stops accepting a usage record about a day after its time.
const MAX_REPORT_AGE_IN_HOURS: i64 = 23;
/// An active monitor's price (`ACTIVE_MONITOR_PRICE_IN_USD_PER_MONTH`).
pub const ACTIVE_MONITOR_PRICE_IN_USD_PER_MONTH: f64 = 1.0;
const REPORT_LOCK_NAMESPACE: &str = "marketplace-usage-report";

/// Why a purchase's waiting reports are left to the report that holds its lock.
const ANOTHER_REPORT_IS_RUNNING: &str = "another report of the purchase is running";
/// Every marketplace API rate-limits; a daily sweep has no hurry.
const SYNC_PAUSE: Duration = Duration::from_millis(250);
const MAX_ERROR_LENGTH: usize = 480;

// ============================================================================
// Pricing (`MarketplaceUsageCalculator`)
// ============================================================================

/// What a period is priced from (`MarketplaceUsageInput`).
#[derive(Debug, Clone, PartialEq)]
pub struct UsageInput {
    pub period_start: DateTime<Utc>,
    pub period_end: DateTime<Utc>,
    pub seats: f64,
    pub seat_price_per_month_in_usd: f64,
    /// Seats and monitors are free until then (the plan's trial).
    pub trial_ends_at: Option<DateTime<Utc>>,
    pub active_monitors: f64,
    pub active_monitor_price_per_month_in_usd: f64,
    pub telemetry_in_usd: f64,
    /// One-off charges (balance top-ups).
    pub charges_in_usd: f64,
    pub carried_in_usd: f64,
}

/// What a period costs (`MarketplaceUsageCharge`): whole units, and the fraction
/// of a cent carried into the next report.
#[derive(Debug, Clone, PartialEq)]
pub struct UsageCharge {
    pub quantity: i64,
    pub carried_out_in_usd: f64,
    pub total_in_usd: f64,
    pub breakdown: Map<String, Value>,
}

/// An error, in its own words.
fn said(err: impl fmt::Display) -> String {
    err.to_string()
}

fn non_negative(value: f64) -> f64 {
    if value.is_finite() && value > 0.0 {
        value
    } else {
        0.0
    }
}

/// `Math.round(amount * 1e6)`: half up, as JavaScript rounds.
fn to_micros(amount_in_usd: f64) -> i64 {
    // Amounts in dollars: far inside i64 in millionths.
    (amount_in_usd * MICROS_PER_USD as f64 + 0.5).floor() as i64
}

fn micros_to_usd(micros: i64) -> f64 {
    micros as f64 / MICROS_PER_USD as f64
}

/// What `input` costs (`MarketplaceUsageCalculator.calculate`), added up in
/// millionths of a dollar so repeated small charges do not drift.
pub fn calculate_usage(input: &UsageInput) -> UsageCharge {
    let billable_months =
        months_in_period(input.period_start, input.period_end, input.trial_ends_at);
    let seats_micros = to_micros(
        non_negative(input.seats)
            * non_negative(input.seat_price_per_month_in_usd)
            * billable_months,
    );
    let monitors_micros = to_micros(
        non_negative(input.active_monitors)
            * non_negative(input.active_monitor_price_per_month_in_usd)
            * billable_months,
    );
    let telemetry_micros = to_micros(non_negative(input.telemetry_in_usd));
    let charges_micros = to_micros(non_negative(input.charges_in_usd));
    let carried_in_micros = to_micros(non_negative(input.carried_in_usd));
    let total_micros =
        seats_micros + monitors_micros + telemetry_micros + charges_micros + carried_in_micros;
    let quantity = total_micros.div_euclid(MICROS_PER_UNIT);
    let carried_out_micros = total_micros - quantity * MICROS_PER_UNIT;
    let mut breakdown = Map::new();
    for (key, value) in [
        ("seats", json!(input.seats)),
        (
            "seatPricePerMonthInUSD",
            json!(input.seat_price_per_month_in_usd),
        ),
        ("seatsInUSD", json!(micros_to_usd(seats_micros))),
        ("activeMonitors", json!(input.active_monitors)),
        (
            "activeMonitorPricePerMonthInUSD",
            json!(input.active_monitor_price_per_month_in_usd),
        ),
        ("activeMonitorsInUSD", json!(micros_to_usd(monitors_micros))),
        ("telemetryInUSD", json!(micros_to_usd(telemetry_micros))),
        ("chargesInUSD", json!(micros_to_usd(charges_micros))),
        ("carriedInUSD", json!(micros_to_usd(carried_in_micros))),
        ("carriedOutInUSD", json!(micros_to_usd(carried_out_micros))),
        ("totalInUSD", json!(micros_to_usd(total_micros))),
        ("units", json!(quantity)),
    ] {
        breakdown.insert(key.to_string(), value);
    }
    UsageCharge {
        quantity,
        carried_out_in_usd: micros_to_usd(carried_out_micros),
        total_in_usd: micros_to_usd(total_micros),
        breakdown,
    }
}

/// How many months the period is, each hour counted against the length of the
/// month it falls in (UTC), none before `not_before` (`getMonthsInPeriod`).
pub fn months_in_period(
    period_start: DateTime<Utc>,
    period_end: DateTime<Utc>,
    not_before: Option<DateTime<Utc>>,
) -> f64 {
    let mut start = period_start.timestamp_millis();
    let end = period_end
        .timestamp_millis()
        .min(start + MAX_PERIOD_IN_HOURS * MS_PER_HOUR);
    if let Some(not_before) = not_before.map(|moment| moment.timestamp_millis()) {
        start = start.max(not_before);
    }
    let mut months = 0.0;
    let mut cursor = start;
    while cursor < end {
        let moment = DateTime::from_timestamp_millis(cursor).unwrap_or_default();
        let month_start = month_start_ms(moment.year(), moment.month());
        let next_month = if moment.month() == 12 {
            month_start_ms(moment.year() + 1, 1)
        } else {
            month_start_ms(moment.year(), moment.month() + 1)
        };
        let slice_end = end.min(next_month);
        months += (slice_end - cursor) as f64 / (next_month - month_start) as f64;
        cursor = slice_end;
    }
    months
}

fn month_start_ms(year: i32, month: u32) -> i64 {
    Utc.with_ymd_and_hms(year, month, 1, 0, 0, 0)
        .single()
        .map_or(0, |moment| moment.timestamp_millis())
}

// ============================================================================
// Trial days of staged telemetry (`isTrialDay`, `readStagedDay`)
// ============================================================================

const MONTH_ABBREVIATIONS: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];

/// The start (UTC) of a staged telemetry day: `"Oct 15, 2026"`, as the staging
/// writes it, or `"15-10-2026"`, as the model describes it (`readStagedDay`).
pub fn read_staged_day(day: &str) -> Option<DateTime<Utc>> {
    let digits = |text: &str, lengths: std::ops::RangeInclusive<usize>| {
        (lengths.contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit()))
            .then(|| text.parse::<u32>().ok())
            .flatten()
    };
    let day = day.trim();
    // `^([A-Za-z]{3}) (\d{1,2}), (\d{4})$`, then `^(\d{2})-(\d{2})-(\d{4})$`.
    let staged = day.split_once(' ').and_then(|(month, rest)| {
        let (day_of_month, year) = rest.split_once(", ")?;
        let month = (month.len() == 3 && month.bytes().all(|b| b.is_ascii_alphabetic()))
            .then(|| {
                MONTH_ABBREVIATIONS
                    .iter()
                    .position(|name| name.eq_ignore_ascii_case(month))
            })
            .flatten()
            .map_or(0, |index| index as u32 + 1);
        Some((digits(year, 4..=4)?, month, digits(day_of_month, 1..=2)?))
    });
    let numeric = || match day.split('-').collect::<Vec<_>>().as_slice() {
        [day_of_month, month, year] => Some((
            digits(year, 4..=4)?,
            digits(month, 2..=2)?,
            digits(day_of_month, 2..=2)?,
        )),
        _ => None,
    };
    let (year, month, day_of_month) = staged.or_else(numeric)?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day_of_month) {
        return None;
    }
    // Date.UTC rolls a day past the month's end into the next month.
    let first = NaiveDate::from_ymd_opt(i32::try_from(year).ok()?, month, 1)?;
    let date = first.checked_add_days(chrono::Days::new(u64::from(day_of_month - 1)))?;
    Some(date.and_hms_opt(0, 0, 0)?.and_utc())
}

/// Whether a day of staged telemetry falls in the plan's trial (`isTrialDay`): the
/// day the trial ends counts as one, and a day that cannot be read is billed.
pub fn is_trial_day(day: Option<&str>, trial_ends_at: Option<DateTime<Utc>>) -> bool {
    match (day.and_then(read_staged_day), trial_ends_at) {
        (Some(day_start), Some(trial_ends_at)) => day_start < trial_ends_at,
        _ => false,
    }
}

// ============================================================================
// The purchases (`MarketplaceSubscriptionService`)
// ============================================================================

/// The purchases that meet `$condition`, with every column a caller may read off
/// one (`getPurchaseSelect`).
macro_rules! select_purchases {
    ($condition:literal) => {
        concat!(
            r#"SELECT "_id", "marketplace", "externalSubscriptionId", "externalCustomerId",
                      "externalEntitlementId", "externalOfferId", "externalPlanId", "quantity",
                      "usageReportingId", "status", "externalState", "projectId", "linkedAt",
                      "isUsageMetered", "usageReportedUntil",
                      COALESCE("unreportedUsageInUSD", 0)::float8 AS "unreportedUsageInUSD",
                      "details"
               FROM "MarketplaceSubscription" WHERE "deletedAt" IS NULL AND "#,
            $condition
        )
    };
}
pub(crate) use select_purchases;

pub(crate) fn purchase_of(
    row: &sqlx::postgres::PgRow,
) -> Result<Option<MarketplacePurchase>, sqlx::Error> {
    let marketplace: String = row.try_get("marketplace")?;
    let status: String = row.try_get("status")?;
    crate::pg_marketplace::parse_marketplace_kind(&marketplace)
        .map(|marketplace| {
            Ok(MarketplacePurchase {
                id: row.try_get("_id")?,
                marketplace,
                external_subscription_id: row.try_get("externalSubscriptionId")?,
                external_customer_id: row.try_get("externalCustomerId")?,
                external_entitlement_id: row.try_get("externalEntitlementId")?,
                external_offer_id: row.try_get("externalOfferId")?,
                external_plan_id: row.try_get("externalPlanId")?,
                quantity: row.try_get("quantity")?,
                usage_reporting_id: row.try_get("usageReportingId")?,
                status: PurchaseStatus::parse(&status),
                external_state: row.try_get("externalState")?,
                project_id: row.try_get("projectId")?,
                linked_at: row.try_get("linkedAt")?,
                is_usage_metered: row.try_get("isUsageMetered")?,
                usage_reported_until: row.try_get("usageReportedUntil")?,
                unreported_usage_in_usd: row.try_get("unreportedUsageInUSD")?,
                details: row.try_get("details")?,
            })
        })
        .transpose()
}

pub(crate) fn opt_purchase_of(
    row: Option<&sqlx::postgres::PgRow>,
) -> Result<Option<MarketplacePurchase>, sqlx::Error> {
    Ok(row.map(purchase_of).transpose()?.flatten())
}

pub(crate) fn purchases_of(
    rows: &[sqlx::postgres::PgRow],
) -> Result<Vec<MarketplacePurchase>, sqlx::Error> {
    Ok(rows
        .iter()
        .map(purchase_of)
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .flatten()
        .collect())
}

/// A report written down and not yet confirmed, as `resend_pending_reports` reads it: `_id`,
/// `projectId`, `periodStart`, `periodEnd`, `quantity` and `attempts`.
type PendingReportRow = (Uuid, Uuid, DateTime<Utc>, DateTime<Utc>, i32, i32);

/// One `MarketplaceUsageReport`, as the reporter reads it back.
#[derive(Debug, Clone, PartialEq, Eq)]
struct WrittenReport {
    id: Uuid,
    project_id: Uuid,
    period_start: DateTime<Utc>,
    period_end: DateTime<Utc>,
    quantity: i32,
    attempts: i32,
}

/// How a run went (`MarketplaceUsageRunResult`, #13242): the purchases started,
/// how many an error stopped, and the first of the errors.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MarketplaceRunResult {
    pub started: u64,
    pub failed: u64,
    pub first_error: Option<String>,
}

impl MarketplaceRunResult {
    /// What a read-back run did (`syncAll`): a purchase its marketplace could not be
    /// asked about is logged and read again by the next day's run, as Node's sync
    /// left it, so the run names how many and the first error.
    pub fn sync_summary(&self) -> String {
        let read = self.started - self.failed;
        let read_back = format!(
            "read back {read} of {} marketplace purchase(s)",
            self.started
        );
        match &self.first_error {
            Some(error) => format!(
                "{read_back}; {} could not be read, the first: {error}",
                self.failed
            ),
            None => read_back,
        }
    }
}

/// Node's words for a purchase whose report failed (`reportAll`'s `onError`).
fn report_failed(purchase: &MarketplacePurchase) -> String {
    format!(
        "Marketplace usage report failed for purchase {} ({}).",
        purchase.id,
        purchase.marketplace.as_db_str()
    )
}

/// Node's words for a purchase that could not be read back (`syncAll`'s `onError`).
fn sync_failed(purchase: &MarketplacePurchase) -> String {
    format!(
        "Could not read marketplace purchase {} ({}) back from the marketplace.",
        purchase.id,
        purchase.marketplace.as_db_str()
    )
}

pub(crate) fn clip(message: &str) -> String {
    if message.chars().count() > MAX_ERROR_LENGTH {
        format!(
            "{}...",
            message.chars().take(MAX_ERROR_LENGTH).collect::<String>()
        )
    } else {
        message.to_string()
    }
}

fn iso(moment: DateTime<Utc>) -> String {
    crate::marketplace_api::iso_millis(moment)
}

fn start_of_hour(moment: DateTime<Utc>) -> DateTime<Utc> {
    moment
        .with_nanosecond(0)
        .and_then(|moment| moment.with_second(0))
        .and_then(|moment| moment.with_minute(0))
        .unwrap_or(moment)
}

/// OneUptime Cloud's marketplace billing: the hourly usage report and the daily
/// read-back of purchases.
pub(crate) struct CloudMarketplaceBilling<'a> {
    pub pool: &'a PgPool,
    pub adapters: &'a CloudMarketplaceAdapters,
    pub plans: &'a SubscriptionPlans,
    pub semaphore: &'a Semaphore,
    pub cache: &'a dyn CacheBackend,
    /// Who hears that a purchase, and with it its project's subscription, has another status.
    pub notices: &'a SubscriptionNotices,
}

impl CloudMarketplaceBilling<'_> {
    async fn purchases_where(
        &self,
        query: &'static str,
    ) -> Result<Vec<MarketplacePurchase>, String> {
        let rows = sqlx::query(query)
            .fetch_all(self.pool)
            .await
            .map_err(said)?;
        purchases_of(&rows).map_err(said)
    }

    async fn purchase_by_id(&self, id: Uuid) -> Result<Option<MarketplacePurchase>, String> {
        let row = sqlx::query(select_purchases!(r#""_id" = $1"#))
            .bind(id)
            .fetch_optional(self.pool)
            .await
            .map_err(said)?;
        opt_purchase_of(row.as_ref()).map_err(said)
    }
}

/// Every item of `items`, in the job's rotation from where its last run started last, until
/// `deadline` passes (`JobRotation.forEach`).
pub(crate) async fn rotate<T, Fut>(
    cache: &dyn CacheBackend,
    job_name: &str,
    deadline: &JobDeadline,
    items: Vec<T>,
    key_of: fn(&T) -> String,
    failed: fn(&T) -> String,
    work: impl Fn(T) -> Fut,
) -> MarketplaceRunResult
where
    Fut: std::future::Future<Output = Result<(), String>>,
{
    let cursor = read_cursor(cache, job_name).await;
    let items = order_for_rotation(items, |item| Some(key_of(item)), cursor.as_deref());
    let total = items.len();
    let mut rotation = RotationRun::new(cache, job_name);
    let mut result = MarketplaceRunResult::default();
    for (key, item) in items {
        if !rotation.begin(&key, deadline).await {
            break;
        }
        let what = failed(&item);
        if let Err(err) = work(item).await {
            tracing::error!("{what} {err}");
            result.first_error.get_or_insert(err);
            result.failed += 1;
        }
    }
    result.started = rotation.started;
    rotation.finish(total);
    result
}

// ============================================================================
// The hourly usage report (`MarketplaceUsageReporter`)
// ============================================================================

impl CloudMarketplaceBilling<'_> {
    /// The hourly job (`reportAll`): every purchase that bills a project now, and
    /// every purchase - whatever has happened to it since - with a report still
    /// waiting to be confirmed. A purchase whose report failed does not stop the
    /// others; the run says how many failed.
    pub(crate) async fn report_all(
        &self,
        job_name: &str,
        deadline: &JobDeadline,
    ) -> Result<MarketplaceRunResult, String> {
        let mut purchases = self
            .purchases_where(select_purchases!(
                r#""projectId" IS NOT NULL AND LOWER("status") = 'active'"#
            ))
            .await?;
        let waiting: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT DISTINCT "marketplaceSubscriptionId" FROM "MarketplaceUsageReport"
               WHERE "status" = 'Pending' AND "deletedAt" IS NULL"#,
        )
        .fetch_all(self.pool)
        .await
        .map_err(said)?;
        for id in waiting {
            if purchases.iter().any(|purchase| purchase.id == id) {
                continue;
            }
            if let Some(purchase) = self.purchase_by_id(id).await? {
                purchases.push(purchase);
            }
        }
        Ok(rotate(
            self.cache,
            job_name,
            deadline,
            purchases,
            |purchase| purchase.id.to_string(),
            report_failed,
            |purchase| async move { self.report_for_purchase(&purchase, false).await },
        )
        .await)
    }

    /// The purchase's waiting reports, then the period since its last report
    /// (`reportForPurchase`), under the purchase's report lock.
    pub(crate) async fn report_for_purchase(
        &self,
        purchase: &MarketplacePurchase,
        is_final: bool,
    ) -> Result<(), String> {
        let Some((lock, current, adapter)) = self.lock_purchase(purchase).await? else {
            return Ok(());
        };
        let result = async {
            self.resend_pending_reports(&current, adapter).await?;
            let billed = current
                .project_id
                .filter(|_| current.status == Some(PurchaseStatus::Active));
            let Some(project_id) = billed else {
                return Ok(());
            };
            // A deal whose fee the marketplace charges in full meters no usage; a
            // balance top-up bought on top of it is still billed.
            let charges_only = !current.is_usage_metered;
            if let Some(report) = self
                .write_next_report(&current, project_id, adapter, is_final, charges_only)
                .await?
            {
                self.send(&current, &report, adapter).await?;
            }
            Ok(())
        }
        .await;
        self.release(lock).await;
        result
    }

    /// The purchase is ending: bill what it used up to now (`reportFinalUsage`).
    /// Best effort - an ending never waits on, or fails because of, a report.
    pub(crate) async fn report_final_usage(&self, purchase: &MarketplacePurchase) {
        if let Err(err) = self.report_for_purchase(purchase, true).await {
            tracing::error!(
                "Final marketplace usage report failed for purchase {} ({}): {err}",
                purchase.id,
                purchase.marketplace.as_db_str()
            );
        }
    }

    /// The project is about to be deleted (`ProjectService.onBeforeDelete`): what it used since
    /// its last hourly report, and the balance top-ups bought since, are written down in one
    /// final report while it is still there to be priced - the report reads its plan, its
    /// seats and its monitors (`reportFinalUsageOfProject`). Once it is gone its purchase is
    /// unlinked, and no report would ever bill that time. The report is written before this
    /// returns and sent after ([`Self::send_waiting_reports`]), so the delete never waits on a
    /// marketplace: one the marketplace does not take now stays Pending, and the hourly job
    /// sends it again. Best effort: a delete never fails because of a report. The purchase to
    /// send it for, when one was written.
    pub(crate) async fn write_final_report_of_project(
        &self,
        project_id: Uuid,
    ) -> Option<MarketplacePurchase> {
        self.final_report_of_project(project_id)
            .await
            .unwrap_or_else(|err| {
                tracing::error!("Final marketplace usage report failed for project {project_id}, which is being deleted: {err}");
                None
            })
    }

    async fn final_report_of_project(
        &self,
        project_id: Uuid,
    ) -> Result<Option<MarketplacePurchase>, String> {
        // A purchase that bills the project now, as the hourly job reads it.
        let is_billing = |purchase: &MarketplacePurchase| {
            purchase.project_id == Some(project_id)
                && purchase.status == Some(PurchaseStatus::Active)
        };
        let row = sqlx::query(select_purchases!(
            r#""projectId" = $1 AND LOWER("status") = 'active' LIMIT 1"#
        ))
        .bind(project_id)
        .fetch_optional(self.pool)
        .await
        .map_err(said)?;
        let Some(purchase) = opt_purchase_of(row.as_ref())
            .map_err(said)?
            .filter(is_billing)
        else {
            return Ok(None);
        };
        if self.adapters.get(purchase.marketplace).is_none() {
            return Ok(None);
        }
        let not_billed = format!(
            "Marketplace usage of project {project_id} since its last report was NOT billed"
        );
        let locked = match self.lock_purchase(&purchase).await {
            Ok(locked) => locked,
            Err(err) => {
                tracing::error!("{not_billed}: when the project was deleted, {err}");
                return Ok(None);
            }
        };
        let Some((lock, current, adapter)) = locked else {
            tracing::error!(
                "{not_billed}: another report of purchase {} ({}) was running when the project was deleted.",
                purchase.id,
                purchase.marketplace.as_db_str()
            );
            return Ok(None);
        };
        // Read again under the lock: a webhook may have just ended it.
        let written = if is_billing(&current) {
            let charges_only = !current.is_usage_metered;
            self.write_next_report(&current, project_id, adapter, true, charges_only)
                .await
        } else {
            Ok(None)
        };
        self.release(lock).await;
        Ok(written?.map(|_| current))
    }

    /// Sends the purchase's reports still waiting, as the hourly job would
    /// (`sendWaitingReports`): the final report of a project being deleted, after the delete
    /// has moved on. What the marketplace does not take now, the hourly job sends again.
    pub(crate) async fn send_waiting_reports(&self, purchase: &MarketplacePurchase) {
        let sent = async {
            let (lock, current, adapter) = self
                .lock_purchase(purchase)
                .await?
                .ok_or(ANOTHER_REPORT_IS_RUNNING)?;
            let sent = self.resend_pending_reports(&current, adapter).await;
            self.release(lock).await;
            sent
        }
        .await;
        report_unsent(purchase.id, purchase.marketplace, sent.err());
    }

    /// The purchase as it stands now, read again under its report lock, and its
    /// adapter (`underLock`): `None` when this server is not set up for the
    /// marketplace, another report of the purchase holds the lock, or the purchase
    /// is gone. `Err` when the lock could not be asked for (#13242).
    async fn lock_purchase(
        &self,
        purchase: &MarketplacePurchase,
    ) -> Result<
        Option<(
            ou_cache::redis_semaphore::HeldLock,
            MarketplacePurchase,
            &dyn MarketplaceAdapter,
        )>,
        String,
    > {
        let Some(adapter) = self.adapters.get(purchase.marketplace) else {
            return Ok(None);
        };
        let lock = match self
            .semaphore
            .lock(LockRequest {
                lock_timeout: Some(Duration::from_secs(120)),
                acquire_timeout: Some(Duration::from_secs(30)),
                ..LockRequest::new(REPORT_LOCK_NAMESPACE, purchase.id.to_string())
            })
            .await
        {
            Ok(lock) => lock,
            Err(err) if err.is_timeout() => {
                tracing::debug!("Marketplace usage report for {} is already running.", purchase.id);
                return Ok(None);
            }
            Err(err) => {
                return Err(format!(
                    "the report lock of purchase {} could not be asked for, so its usage was not reported: {err}",
                    purchase.id
                ))
            }
        };
        match self.purchase_by_id(purchase.id).await {
            Ok(Some(current)) => Ok(Some((lock, current, adapter))),
            gone => {
                self.release(lock).await;
                gone.map(|_| None)
            }
        }
    }

    pub(crate) async fn release(&self, lock: ou_cache::redis_semaphore::HeldLock) {
        report_unreleased(
            "marketplace usage report",
            self.semaphore.release(&lock).await.err(),
        );
    }
}

/// Says that a purchase's waiting reports could not be sent now: the hourly job sends them.
fn report_unsent(purchase_id: Uuid, marketplace: CloudMarketplaceKind, err: Option<String>) {
    if let Some(err) = err {
        tracing::error!(
            "Marketplace usage reports of purchase {purchase_id} ({}) could not be sent now; the hourly report sends them: {err}",
            marketplace.as_db_str()
        );
    }
}

/// Says that a lock of a purchase was not given back: what waits on it waits until it expires.
pub(crate) fn report_unreleased(what: &str, err: Option<impl fmt::Display>) {
    if let Some(err) = err {
        tracing::error!("A {what} lock was not released: {err}");
    }
}

/// Claims a report's telemetry rows (`CLAIM_UNREPORTED_USAGE_STATEMENT`): the ones of
/// $3, in project $4, that cost something and nobody has reported.
const CLAIM_UNREPORTED_USAGE_STATEMENT: &str = r#"WITH "claimed" AS (UPDATE "TelemetryUsageBilling" SET "isReportedToBillingProvider" = true, "reportedToBillingProviderAt" = $1, "billingReportId" = $2, "updatedAt" = $1 WHERE "_id" = ANY($3::uuid[]) AND "projectId" = $4 AND "isReportedToBillingProvider" = false AND "totalCostInUSD" > 0 AND "deletedAt" IS NULL RETURNING "_id", "totalCostInUSD") SELECT "_id", "totalCostInUSD"::float8 AS "totalCostInUSD" FROM "claimed""#;

/// Claims a report's top-ups (`CLAIM_UNBILLED_CHARGES_STATEMENT`).
const CLAIM_UNBILLED_CHARGES_STATEMENT: &str = r#"WITH "claimed" AS (UPDATE "MarketplaceCharge" SET "marketplaceUsageReportId" = $1, "updatedAt" = $2, "version" = "version" + 1 WHERE "_id" = ANY($3::uuid[]) AND "marketplaceSubscriptionId" = $4 AND "marketplaceUsageReportId" IS NULL AND "deletedAt" IS NULL RETURNING "_id", "balanceType", "amountInUSD") SELECT "_id", "balanceType", "amountInUSD"::float8 AS "amountInUSD" FROM "claimed""#;

/// Moves a purchase's billed period on, carrying the fraction of a unit
/// (`MOVE_USAGE_REPORTED_UNTIL_STATEMENT`).
const MOVE_USAGE_REPORTED_UNTIL_STATEMENT: &str = r#"WITH "moved" AS (UPDATE "MarketplaceSubscription" SET "usageReportedUntil" = $1, "unreportedUsageInUSD" = $2::numeric, "updatedAt" = $3, "version" = "version" + 1 WHERE "_id" = $4 AND "deletedAt" IS NULL RETURNING "_id") SELECT "_id" FROM "moved""#;

/// The project a report prices.
#[derive(Debug, Clone, PartialEq)]
struct PricedProject {
    plan_id: Option<String>,
    trial_ends_at: Option<DateTime<Utc>>,
    active_monitors: Option<i32>,
}

impl CloudMarketplaceBilling<'_> {
    /// The plan's per-user monthly price (`getSeatPricePerMonth`): whatever plan ID
    /// the project is on, as a marketplace bills month to month; nothing for a plan
    /// priced by agreement.
    pub(crate) fn seat_price_per_month(&self, plan_id: Option<&str>) -> f64 {
        plan_id
            .and_then(|plan_id| self.plans.by_id(plan_id))
            .filter(|plan| !plan.is_custom_pricing())
            .and_then(|plan| plan.monthly_subscription_amount_in_usd())
            .filter(|price| *price > 0)
            .map_or(0.0, |price| price as f64)
    }

    /// Whether one of the purchase's reports is already filed in the hour a report
    /// for this period would be (`isHourTaken`): only one that ended part way
    /// through that hour can be.
    async fn is_hour_taken(
        &self,
        purchase: &MarketplacePurchase,
        period_start: DateTime<Utc>,
        period_end: DateTime<Utc>,
    ) -> Result<bool, String> {
        let hour = marketplace_usage_hour(period_end);
        if period_start <= hour {
            return Ok(false);
        }
        let last: Option<DateTime<Utc>> = sqlx::query_scalar(
            r#"SELECT "periodEnd" FROM "MarketplaceUsageReport"
               WHERE "marketplaceSubscriptionId" = $1 AND "deletedAt" IS NULL
               ORDER BY "periodEnd" DESC LIMIT 1"#,
        )
        .bind(purchase.id)
        .fetch_optional(self.pool)
        .await
        .map_err(said)?;
        Ok(last.is_some_and(|last| marketplace_usage_hour(last) == hour))
    }
}

impl CloudMarketplaceBilling<'_> {
    /// Prices the period since the last report, and the top-ups since, and writes
    /// it down (`writeNextReport`): the report to send, or `None` when there is
    /// nothing to bill yet. What the report bills is claimed for it, and the report
    /// written, in one transaction: a report that cannot be written claims nothing.
    async fn write_next_report(
        &self,
        purchase: &MarketplacePurchase,
        project_id: Uuid,
        adapter: &dyn MarketplaceAdapter,
        is_final: bool,
        charges_only: bool,
    ) -> Result<Option<WrittenReport>, String> {
        let now = Utc::now();
        let period_start = purchase
            .usage_reported_until
            .or(purchase.linked_at)
            .unwrap_or(now);
        let period_end = if is_final { now } else { start_of_hour(now) };
        if period_end <= period_start {
            return Ok(None);
        }
        let marketplace = purchase.marketplace.as_db_str();
        // AWS and Microsoft would refuse a second report in the hour as a duplicate.
        if adapter.keeps_one_report_per_hour()
            && self
                .is_hour_taken(purchase, period_start, period_end)
                .await?
        {
            if is_final {
                tracing::error!(
                    "Marketplace usage of purchase {} ({marketplace}, project {project_id}) for {} - {} was NOT billed: another report of the purchase is filed in the same hour, and {marketplace} keeps one report per hour.",
                    purchase.id, iso(period_start), iso(period_end)
                );
            } else {
                tracing::debug!(
                    "Marketplace usage of purchase {} waits for the next hour: another report of the purchase is filed in this one.",
                    purchase.id
                );
            }
            return Ok(None);
        }
        let project = sqlx::query(
            r#"SELECT "paymentProviderPlanId", "trialEndsAt", "currentActiveMonitorsCount"
               FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_optional(self.pool)
        .await
        .map_err(said)?
        .map(|row| -> Result<PricedProject, sqlx::Error> {
            Ok(PricedProject {
                plan_id: row.try_get("paymentProviderPlanId")?,
                trial_ends_at: row.try_get("trialEndsAt")?,
                active_monitors: row.try_get("currentActiveMonitorsCount")?,
            })
        })
        .transpose()
        .map_err(said)?;
        let Some(project) = project else {
            return Ok(None);
        };
        let (seats, active_monitors, telemetry_rows) = if charges_only {
            (0, 0, Vec::new())
        } else {
            let seats: i32 = sqlx::query_scalar(
                r#"SELECT COUNT(DISTINCT "userId")::int FROM "TeamMember"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(project_id)
            .fetch_one(self.pool)
            .await
            .map_err(said)?;
            let monitors = match project.active_monitors {
                Some(count) => count,
                None => self.refresh_active_monitor_count(project_id).await?,
            };
            let rows: Vec<(Uuid, String)> = sqlx::query_as(
                r#"SELECT "_id", "day" FROM "TelemetryUsageBilling"
                   WHERE "projectId" = $1 AND "isReportedToBillingProvider" = false
                     AND "totalCostInUSD" > 0 AND "deletedAt" IS NULL"#,
            )
            .bind(project_id)
            .fetch_all(self.pool)
            .await
            .map_err(said)?;
            (seats, monitors, rows)
        };
        let charges: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "MarketplaceCharge"
               WHERE "marketplaceSubscriptionId" = $1 AND "marketplaceUsageReportId" IS NULL
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC"#,
        )
        .bind(purchase.id)
        .fetch_all(self.pool)
        .await
        .map_err(said)?;
        // The report's id, given before anything is claimed for it.
        let report_id = Uuid::new_v4();
        let seat_price = if charges_only {
            0.0
        } else {
            self.seat_price_per_month(project.plan_id.as_deref())
        };
        let written = self
            .write_report_in_transaction(ReportToWrite {
                purchase,
                project_id,
                report_id,
                period_start,
                period_end,
                seats,
                seat_price,
                active_monitors,
                telemetry_rows: &telemetry_rows,
                charges: &charges,
                plan_id: project.plan_id.as_deref(),
                trial_ends_at: project.trial_ends_at,
                charges_only,
                is_final,
            })
            .await;
        let report = match written {
            Ok(report) => report,
            Err(err) => {
                tracing::error!(
                    "Marketplace usage of purchase {} ({marketplace}, project {project_id}) for {} - {} was NOT billed: its report {report_id} could not be written, so nothing was claimed for it. {}",
                    purchase.id,
                    iso(period_start),
                    iso(period_end),
                    if is_final {
                        "The purchase is ending, so only a later report of the purchase, if it is billed again, bills the period, its telemetry and its top-ups."
                    } else {
                        "The next report bills the period, its telemetry and its top-ups."
                    }
                );
                return Err(err);
            }
        };
        if !charges_only {
            // What the Billing page shows as the project's seats.
            sqlx::query(
                r#"UPDATE "Project" SET "paymentProviderSubscriptionSeats" = $2 WHERE "_id" = $1"#,
            )
            .bind(project_id)
            .bind(seats)
            .execute(self.pool)
            .await
            .map_err(said)?;
        }
        Ok(report)
    }

    /// The project's active monitors, counted and written down
    /// (`ActiveMonitorLimit.refreshCount`).
    async fn refresh_active_monitor_count(&self, project_id: Uuid) -> Result<i32, String> {
        let count: i32 = sqlx::query_scalar(
            r#"SELECT COUNT(*)::int FROM "Monitor"
               WHERE "projectId" = $1 AND "monitorType" <> 'Manual' AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_one(self.pool)
        .await
        .map_err(said)?;
        sqlx::query(
            r#"UPDATE "Project" SET "currentActiveMonitorsCount" = $1
               WHERE "_id" = $2 AND "currentActiveMonitorsCount" IS DISTINCT FROM $1"#,
        )
        .bind(count)
        .bind(project_id)
        .execute(self.pool)
        .await
        .map_err(said)?;
        Ok(count)
    }
}

/// What one report is written from.
struct ReportToWrite<'a> {
    purchase: &'a MarketplacePurchase,
    project_id: Uuid,
    report_id: Uuid,
    period_start: DateTime<Utc>,
    period_end: DateTime<Utc>,
    seats: i32,
    seat_price: f64,
    active_monitors: i32,
    telemetry_rows: &'a [(Uuid, String)],
    charges: &'a [Uuid],
    plan_id: Option<&'a str>,
    trial_ends_at: Option<DateTime<Utc>>,
    charges_only: bool,
    is_final: bool,
}

impl CloudMarketplaceBilling<'_> {
    /// The transaction that claims what a report bills and writes it (#12575).
    async fn write_report_in_transaction(
        &self,
        data: ReportToWrite<'_>,
    ) -> Result<Option<WrittenReport>, String> {
        let now = Utc::now();
        let mut tx: Transaction<'_, Postgres> = self.pool.begin().await.map_err(said)?;
        let row_ids: Vec<Uuid> = data.telemetry_rows.iter().map(|(id, _)| *id).collect();
        let claimed_rows: Vec<(Uuid, f64)> = if row_ids.is_empty() {
            Vec::new()
        } else {
            sqlx::query_as(CLAIM_UNREPORTED_USAGE_STATEMENT)
                .bind(now)
                .bind(data.report_id)
                .bind(&row_ids)
                .bind(data.project_id)
                .fetch_all(&mut *tx)
                .await
                .map_err(said)?
        };
        let claimed_charges: Vec<(Uuid, String, f64)> = if data.charges.is_empty() {
            Vec::new()
        } else {
            sqlx::query_as(CLAIM_UNBILLED_CHARGES_STATEMENT)
                .bind(data.report_id)
                .bind(now)
                .bind(data.charges)
                .bind(data.purchase.id)
                .fetch_all(&mut *tx)
                .await
                .map_err(said)?
        };
        // Each row's cost is the claim's answer; its day is the read's.
        let (mut telemetry_in_usd, mut trial_in_usd) = (0.0, 0.0);
        for (id, cost) in &claimed_rows {
            let cost = non_negative(*cost);
            let day = data
                .telemetry_rows
                .iter()
                .find(|(row_id, _)| row_id == id)
                .map(|(_, day)| day.as_str());
            if is_trial_day(day, data.trial_ends_at) {
                trial_in_usd += cost;
            } else {
                telemetry_in_usd += cost;
            }
        }
        let (mut sms_or_call_in_usd, mut ai_in_usd) = (0.0, 0.0);
        for (_, balance_type, amount) in &claimed_charges {
            let amount = non_negative(*amount);
            if balance_type == "AI" {
                ai_in_usd += amount;
            } else {
                sms_or_call_in_usd += amount;
            }
        }
        let charge = calculate_usage(&UsageInput {
            period_start: data.period_start,
            period_end: data.period_end,
            seats: f64::from(data.seats),
            seat_price_per_month_in_usd: data.seat_price,
            trial_ends_at: data.trial_ends_at,
            active_monitors: f64::from(data.active_monitors),
            active_monitor_price_per_month_in_usd: ACTIVE_MONITOR_PRICE_IN_USD_PER_MONTH,
            telemetry_in_usd,
            charges_in_usd: sms_or_call_in_usd + ai_in_usd,
            carried_in_usd: data.purchase.unreported_usage_in_usd,
        });
        let moved: Option<Uuid> = sqlx::query_scalar(MOVE_USAGE_REPORTED_UNTIL_STATEMENT)
            .bind(data.period_end)
            .bind(charge.carried_out_in_usd.to_string())
            .bind(now)
            .bind(data.purchase.id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(said)?;
        if moved.is_none() {
            return Err(format!(
                "Marketplace purchase {} is gone, so its billed period was not moved on.",
                data.purchase.id
            ));
        }
        if charge.quantity <= 0 {
            tx.commit().await.map_err(said)?;
            return Ok(None);
        }
        let mut breakdown = charge.breakdown;
        for (key, value) in [
            ("planId", json!(data.plan_id)),
            ("trialEndsAt", json!(data.trial_ends_at.map(iso))),
            ("trialTelemetryWaivedInUSD", json!(trial_in_usd)),
            ("telemetryRows", json!(claimed_rows.len())),
            ("smsOrCallBalanceInUSD", json!(sms_or_call_in_usd)),
            ("aiBalanceInUSD", json!(ai_in_usd)),
            ("charges", json!(claimed_charges.len())),
            ("isUsageMetered", json!(!data.charges_only)),
            ("isFinal", json!(data.is_final)),
        ] {
            breakdown.insert(key.to_string(), value);
        }
        // Whole cents of a period: far inside i32.
        let quantity = i32::try_from(charge.quantity).unwrap_or(i32::MAX);
        sqlx::query(
            r#"INSERT INTO "MarketplaceUsageReport" (
                   "_id", "version", "marketplaceSubscriptionId", "projectId", "marketplace",
                   "periodStart", "periodEnd", "quantity", "status", "attempts",
                   "createdByActorType", "breakdown"
               )
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, 'Pending', 0, 'System', $8)"#,
        )
        .bind(data.report_id)
        .bind(data.purchase.id)
        .bind(data.project_id)
        .bind(data.purchase.marketplace.as_db_str())
        .bind(data.period_start)
        .bind(data.period_end)
        .bind(quantity)
        .bind(Value::Object(breakdown))
        .execute(&mut *tx)
        .await
        .map_err(said)?;
        tx.commit().await.map_err(said)?;
        Ok(Some(WrittenReport {
            id: data.report_id,
            project_id: data.project_id,
            period_start: data.period_start,
            period_end: data.period_end,
            quantity,
            attempts: 0,
        }))
    }

    /// Reports written down but not yet confirmed go out again first, as they are
    /// (`resendPendingReports`).
    async fn resend_pending_reports(
        &self,
        purchase: &MarketplacePurchase,
        adapter: &dyn MarketplaceAdapter,
    ) -> Result<(), String> {
        let pending: Vec<PendingReportRow> = sqlx::query_as(
            r#"SELECT "_id", "projectId", "periodStart", "periodEnd", "quantity", "attempts"
               FROM "MarketplaceUsageReport"
               WHERE "marketplaceSubscriptionId" = $1 AND "status" = 'Pending' AND "deletedAt" IS NULL
               ORDER BY "periodEnd" ASC"#,
        )
        .bind(purchase.id)
        .fetch_all(self.pool)
        .await
        .map_err(said)?;
        for (id, project_id, period_start, period_end, quantity, attempts) in pending {
            let report = WrittenReport {
                id,
                project_id,
                period_start,
                period_end,
                quantity,
                attempts,
            };
            self.send(purchase, &report, adapter).await?;
        }
        Ok(())
    }

    /// Sends one report and writes down what the marketplace said (`send`).
    async fn send(
        &self,
        purchase: &MarketplacePurchase,
        report: &WrittenReport,
        adapter: &dyn MarketplaceAdapter,
    ) -> Result<(), String> {
        let provider = purchase.marketplace.as_db_str();
        let age = Utc::now() - report.period_end;
        if age > ChronoDuration::hours(MAX_REPORT_AGE_IN_HOURS) {
            self.mark_failed(
                purchase,
                report,
                "Not accepted before the marketplace's 24-hour deadline.",
                None,
            )
            .await?;
            count_marketplace_usage_report(provider, MarketplaceUsageReportOutcome::Expired);
            return Ok(());
        }
        let result: MarketplaceUsageResult = adapter
            .report_usage(
                purchase,
                &MarketplaceUsageRecord {
                    report_id: report.id,
                    quantity: u64::try_from(report.quantity).unwrap_or(0),
                    period_start: report.period_start,
                    period_end: report.period_end,
                    project_id: report.project_id,
                },
            )
            .await;
        let attempts = report.attempts.saturating_add(1);
        match result.outcome {
            UsageOutcome::Accepted => {
                sqlx::query(
                    r#"UPDATE "MarketplaceUsageReport"
                       SET "status" = 'Reported', "reportedAt" = NOW(), "externalReportId" = $2,
                           "attempts" = $3, "lastError" = NULL, "updatedAt" = NOW()
                       WHERE "_id" = $1"#,
                )
                .bind(report.id)
                .bind(result.external_report_id.as_deref())
                .bind(attempts)
                .execute(self.pool)
                .await
                .map_err(said)?;
                count_marketplace_usage_report(provider, MarketplaceUsageReportOutcome::Accepted);
            }
            UsageOutcome::Retry => {
                sqlx::query(
                    r#"UPDATE "MarketplaceUsageReport"
                       SET "attempts" = $2, "lastError" = $3, "updatedAt" = NOW()
                       WHERE "_id" = $1"#,
                )
                .bind(report.id)
                .bind(attempts)
                .bind(clip(result.error.as_deref().unwrap_or_default()))
                .execute(self.pool)
                .await
                .map_err(said)?;
                count_marketplace_usage_report(provider, MarketplaceUsageReportOutcome::Retry);
            }
            UsageOutcome::Rejected => {
                let error = result
                    .error
                    .as_deref()
                    .unwrap_or("Refused by the marketplace.");
                self.mark_failed(purchase, report, error, Some(attempts))
                    .await?;
                count_marketplace_usage_report(provider, MarketplaceUsageReportOutcome::Failed);
                if result.is_purchase_inactive {
                    self.refresh_status(purchase, adapter).await;
                }
            }
        }
        Ok(())
    }

    /// A report the marketplace will not take: revenue someone has to look at (`markFailed`).
    async fn mark_failed(
        &self,
        purchase: &MarketplacePurchase,
        report: &WrittenReport,
        error: &str,
        attempts: Option<i32>,
    ) -> Result<(), String> {
        tracing::error!(
            "Marketplace usage report {} for purchase {} ({}, project {}) was NOT billed: {} units for {} - {}. {error}",
            report.id,
            purchase.id,
            purchase.marketplace.as_db_str(),
            report.project_id,
            report.quantity,
            iso(report.period_start),
            iso(report.period_end)
        );
        sqlx::query(
            r#"UPDATE "MarketplaceUsageReport"
               SET "status" = 'Failed', "lastError" = $2, "attempts" = COALESCE($3, "attempts"),
                   "updatedAt" = NOW()
               WHERE "_id" = $1"#,
        )
        .bind(report.id)
        .bind(clip(error))
        .bind(attempts)
        .execute(self.pool)
        .await
        .map_err(said)?;
        Ok(())
    }

    /// The marketplace refused a report because the purchase is no longer billable:
    /// read where it stands now (`refreshStatus`).
    async fn refresh_status(
        &self,
        purchase: &MarketplacePurchase,
        adapter: &dyn MarketplaceAdapter,
    ) {
        let refreshed = match adapter.fetch_status(purchase).await {
            Ok(Some(status)) => {
                self.update_purchase(purchase, &status.facts, Some(status.status))
                    .await
            }
            Ok(None) => Ok(()),
            Err(err) => Err(err.message),
        };
        if let Err(err) = refreshed {
            tracing::error!(
                "Marketplace purchase {} could not be read again: {err}",
                purchase.id
            );
            one_failed("marketplace purchases", &err);
        }
    }
}

// ============================================================================
// The daily read-back of purchases (`MarketplacePurchaseSync`, `updatePurchase`)
// ============================================================================

/// The status a purchase takes when its marketplace reports `reported`
/// (`effectiveStatus`): active but linked to no project is still pending here,
/// and a purchase billing a project is never taken back to pending. `None` when
/// nothing changes.
pub fn effective_status(
    current: Option<PurchaseStatus>,
    reported: Option<PurchaseStatus>,
    is_linked: bool,
) -> Option<PurchaseStatus> {
    let status = match reported? {
        PurchaseStatus::Active if !is_linked => PurchaseStatus::Pending,
        other => other,
    };
    let moves_back = status == PurchaseStatus::Pending && current == Some(PurchaseStatus::Active);
    (Some(status) != current && !moves_back).then_some(status)
}

/// Whether moving a purchase from `current` to `new_status` resumes billing after a pause
/// (`Cancelled` or `Suspended` back to `Active`): when it does, `usageReportedUntil` moves
/// to now and `unreportedUsageInUSD` resets to zero so the next hourly report bills only
/// from reactivation onward, never across the cancelled or suspended gap (#16295).
pub fn resumes_billing(
    current: Option<PurchaseStatus>,
    new_status: Option<PurchaseStatus>,
) -> bool {
    new_status == Some(PurchaseStatus::Active)
        && matches!(
            current,
            Some(PurchaseStatus::Cancelled | PurchaseStatus::Suspended)
        )
}

impl CloudMarketplaceBilling<'_> {
    /// Every purchase that has not ended, read back from its marketplace
    /// (`syncAll`), so one whose webhook or event never arrived still ends, or
    /// resumes, within a day. Every marketplace API rate-limits: a quarter of a
    /// second between purchases. Then the projects are given the status of their
    /// purchase, where they have another.
    pub(crate) async fn sync_all(
        &self,
        job_name: &str,
        deadline: &JobDeadline,
    ) -> Result<MarketplaceRunResult, String> {
        let purchases = self
            .purchases_where(select_purchases!(
                r#"LOWER("status") IN ('pending', 'active', 'suspended')"#
            ))
            .await?;
        let result = rotate(
            self.cache,
            job_name,
            deadline,
            purchases,
            |purchase| purchase.id.to_string(),
            sync_failed,
            |purchase| async move {
                let synced = self.sync_purchase(&purchase).await;
                tokio::time::sleep(SYNC_PAUSE).await;
                synced
            },
        )
        .await;
        self.bring_projects_along().await?;
        Ok(result)
    }

    /// Gives every project the status of the purchase that bills it, where it has another: the
    /// two were once written one after the other, so a server that stopped in between left the
    /// project behind, and a purchase that ends while it is being linked still does. Nothing
    /// else would find it: a marketplace that says the same again changes no purchase.
    async fn bring_projects_along(&self) -> Result<(), String> {
        type BilledProject = (Uuid, Option<String>, Option<String>, Uuid, String);
        // The purchase in force if there is one, else the last one (`findPurchaseForProject`).
        let projects: Vec<BilledProject> = sqlx::query_as(
            r#"SELECT DISTINCT ON (project."_id")
                      project."_id", project."paymentProviderSubscriptionStatus",
                      project."paymentProviderMeteredSubscriptionStatus",
                      purchase."_id", purchase."status"
               FROM "Project" project
               JOIN "MarketplaceSubscription" purchase
                 ON purchase."projectId" = project."_id" AND purchase."deletedAt" IS NULL
               WHERE project."billingMarketplace" IS NOT NULL AND project."deletedAt" IS NULL
               ORDER BY project."_id", LOWER(purchase."status") IN ('cancelled', 'canceled'),
                        purchase."linkedAt" DESC NULLS LAST"#,
        )
        .fetch_all(self.pool)
        .await
        .map_err(said)?;
        for (project_id, plan, usage, purchase_id, stored) in projects {
            let Some(status) = PurchaseStatus::parse(&stored) else {
                continue;
            };
            let followed = Some(status.project_subscription_status());
            if plan.as_deref() == followed && usage.as_deref() == followed {
                continue;
            }
            // Unless the purchase has moved on meanwhile, and taken its project along.
            let still = sqlx::query(
                r#"SELECT 1 FROM "MarketplaceSubscription"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "status" = $3 FOR SHARE"#,
            )
            .bind(purchase_id)
            .bind(project_id)
            .bind(&stored);
            let project = Some((project_id, status));
            let written =
                write_purchase(self.pool, self.notices, purchase_id, still, project).await;
            if let Err(err) = written {
                tracing::error!(
                    "Project {project_id} could not be given the status of marketplace purchase {purchase_id}, {stored}. {err}"
                );
                one_failed("projects", &err);
            }
        }
        Ok(())
    }

    /// One purchase read back (`syncPurchase`): billed for what it used when the
    /// marketplace says it ended, then written down.
    pub(crate) async fn sync_purchase(&self, purchase: &MarketplacePurchase) -> Result<(), String> {
        let Some(adapter) = self.adapters.get(purchase.marketplace) else {
            return Ok(());
        };
        let Some(status) = adapter
            .fetch_status(purchase)
            .await
            .map_err(|err| err.message)?
        else {
            return Ok(());
        };
        if status.status == PurchaseStatus::Cancelled
            && purchase.status == Some(PurchaseStatus::Active)
        {
            self.report_final_usage(purchase).await;
        }
        self.update_purchase(purchase, &status.facts, Some(status.status))
            .await
    }

    /// A new status and facts for a purchase on record (`updatePurchase`): only the
    /// columns the marketplace spoke of change, and the linked project takes a new
    /// status with the purchase.
    pub(crate) async fn update_purchase(
        &self,
        purchase: &MarketplacePurchase,
        facts: &MarketplacePurchaseFacts,
        reported: Option<PurchaseStatus>,
    ) -> Result<(), String> {
        let new_status = effective_status(purchase.status, reported, purchase.project_id.is_some());
        let reset_usage_cursor = resumes_billing(purchase.status, new_status);
        let update = sqlx::query(
            r#"UPDATE "MarketplaceSubscription"
               SET "externalCustomerId" = COALESCE($2, "externalCustomerId"),
                   "externalEntitlementId" = COALESCE($3, "externalEntitlementId"),
                   "externalOfferId" = COALESCE($4, "externalOfferId"),
                   "externalPlanId" = COALESCE($5, "externalPlanId"),
                   "quantity" = COALESCE($6, "quantity"),
                   "usageReportingId" = COALESCE($7, "usageReportingId"),
                   "purchaserEmail" = COALESCE($8, "purchaserEmail"),
                   "isFreeTrial" = COALESCE($9, "isFreeTrial"),
                   "externalState" = COALESCE($10, "externalState"),
                   "details" = COALESCE($11, "details"),
                   "status" = COALESCE($12, "status"),
                   "usageReportedUntil" = CASE WHEN $13 THEN NOW() ELSE "usageReportedUntil" END,
                   "unreportedUsageInUSD" = CASE WHEN $13 THEN 0 ELSE "unreportedUsageInUSD" END,
                   "lastSyncedAt" = NOW(),
                   "updatedAt" = NOW()
               WHERE "_id" = $1"#,
        )
        .bind(purchase.id)
        .bind(facts.external_customer_id.as_deref())
        .bind(facts.external_entitlement_id.as_deref())
        .bind(facts.external_offer_id.as_deref())
        .bind(facts.external_plan_id.as_deref())
        .bind(facts.quantity)
        .bind(facts.usage_reporting_id.as_deref())
        .bind(facts.purchaser_email.as_deref())
        .bind(facts.is_free_trial)
        .bind(facts.external_state.as_deref())
        .bind(facts.details.as_ref())
        .bind(new_status.map(PurchaseStatus::as_str))
        .bind(reset_usage_cursor);
        let project = purchase.project_id.zip(new_status);
        write_purchase(self.pool, self.notices, purchase.id, update, project)
            .await
            .map_err(said)
    }
}

/// Writes what a marketplace said of the purchase `purchase_id`, `purchase`, and with it the new
/// status of the `project` it bills, if it has one: the project's subscription columns follow its
/// purchase (`ProjectService.setMarketplaceBillingStatus`). Both are written or neither is, so
/// whatever stops the one, the marketplace's next word still finds a purchase to change; and a
/// `purchase` that touches no row changes no project, nor does late news of one that ended and
/// that the project has left since. Then `notices` are told, and a project paid for again has its
/// probes' work made due now (#12697).
pub(crate) async fn write_purchase(
    pool: &PgPool,
    notices: &SubscriptionNotices,
    purchase_id: Uuid,
    purchase: Query<'_, Postgres, PgArguments>,
    project: Option<(Uuid, PurchaseStatus)>,
) -> Result<(), sqlx::Error> {
    let Some((project_id, status)) = project else {
        return purchase.execute(pool).await.map(|_| ());
    };
    let status = status.project_subscription_status();
    let may_serve = may_serve_again(None, Some(Some(status)), None);
    let served_before = read_served_before(pool, &[project_id], may_serve).await;
    let mut transaction = pool.begin().await?;
    let written = purchase.execute(&mut *transaction).await?;
    if written.rows_affected() == 0 {
        return Ok(());
    }
    let followed = sqlx::query(
        r#"UPDATE "Project"
           SET "paymentProviderSubscriptionStatus" = $2,
               "paymentProviderMeteredSubscriptionStatus" = $2,
               "updatedAt" = NOW()
           WHERE "_id" = $1 AND "deletedAt" IS NULL AND "billingMarketplace" IS NOT NULL
             AND EXISTS (SELECT 1 FROM "MarketplaceSubscription"
                         WHERE "_id" = $3 AND "projectId" = $1)"#,
    )
    .bind(project_id)
    .bind(status)
    .bind(purchase_id)
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    if followed.rows_affected() > 0 {
        // First of all: a project nobody pays for uses nothing more from here on.
        notices.subscription_changed(pool, project_id, &[]).await;
        let cache = notices.cache.as_deref();
        resume(pool, cache, &[project_id], served_before.as_ref()).await;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lock_not_given_back_is_said_and_costs_the_run_nothing() {
        ou_testkit::trace_everything();
        report_unreleased("marketplace usage report", Some("Valkey is gone"));
        report_unreleased("marketplace usage report", None::<&str>);
        report_unsent(
            Uuid::new_v4(),
            CloudMarketplaceKind::Aws,
            Some("Valkey is gone".to_string()),
        );
        report_unsent(Uuid::new_v4(), CloudMarketplaceKind::Aws, None);
    }

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|moment| moment.with_timezone(&Utc))
            .unwrap_or_default()
    }

    fn close(left: f64, right: f64) -> bool {
        (left - right).abs() < 1e-12
    }

    #[test]
    fn an_hour_is_its_share_of_the_month_it_falls_in() {
        let december_hour = 1.0 / 744.0;
        assert!(close(
            months_in_period(at("2026-12-10T09:00:00Z"), at("2026-12-10T10:00:00Z"), None),
            december_hour
        ));
        // An hour across the new year is half of each month's share.
        assert!(close(
            months_in_period(at("2026-12-31T23:30:00Z"), at("2027-01-01T00:30:00Z"), None),
            december_hour
        ));
        assert!(close(
            months_in_period(at("2027-02-01T00:00:00Z"), at("2027-02-01T01:00:00Z"), None),
            1.0 / 672.0
        ));
        // Nothing before the trial ends.
        let trial_ends = Some(at("2026-12-10T09:30:00Z"));
        assert!(close(
            months_in_period(
                at("2026-12-10T09:00:00Z"),
                at("2026-12-10T10:00:00Z"),
                trial_ends
            ),
            december_hour / 2.0
        ));
        let later = Some(at("2026-12-11T00:00:00Z"));
        assert_eq!(
            months_in_period(
                at("2026-12-10T09:00:00Z"),
                at("2026-12-10T10:00:00Z"),
                later
            ),
            0.0
        );
        // At most 93 days at once.
        assert!(close(
            months_in_period(at("2026-01-01T00:00:00Z"), at("2027-01-01T00:00:00Z"), None),
            months_in_period(at("2026-01-01T00:00:00Z"), at("2026-04-04T00:00:00Z"), None)
        ));
    }

    #[test]
    fn a_period_is_billed_in_whole_cents_and_the_rest_carried() {
        let hour = UsageInput {
            period_start: at("2026-12-10T09:00:00Z"),
            period_end: at("2026-12-10T10:00:00Z"),
            seats: 3.0,
            seat_price_per_month_in_usd: 22.0,
            trial_ends_at: None,
            active_monitors: 2.0,
            active_monitor_price_per_month_in_usd: ACTIVE_MONITOR_PRICE_IN_USD_PER_MONTH,
            telemetry_in_usd: 0.5,
            charges_in_usd: 10.0,
            carried_in_usd: 0.004,
        };
        // 88,710 + 2,688 + 500,000 + 10,000,000 + 4,000 millionths of a dollar.
        let charge = calculate_usage(&hour);
        assert_eq!(charge.quantity, 1059);
        assert!(close(charge.carried_out_in_usd, 0.005398));
        assert!(close(charge.total_in_usd, 10.595398));
        assert_eq!(charge.breakdown["seatsInUSD"], json!(0.08871));
        assert_eq!(charge.breakdown["activeMonitorsInUSD"], json!(0.002688));
        assert_eq!(charge.breakdown["units"], json!(1059));
        // Nothing negative, endless or unknown is billed.
        let nothing = calculate_usage(&UsageInput {
            seats: -3.0,
            seat_price_per_month_in_usd: f64::NAN,
            active_monitors: f64::INFINITY,
            telemetry_in_usd: -1.0,
            charges_in_usd: f64::NEG_INFINITY,
            carried_in_usd: 0.0,
            ..hour.clone()
        });
        assert_eq!(nothing.quantity, 0);
        assert_eq!(nothing.carried_out_in_usd, 0.0);
        // In the trial, seats and monitors are free.
        let trial = calculate_usage(&UsageInput {
            trial_ends_at: Some(at("2026-12-31T00:00:00Z")),
            telemetry_in_usd: 0.0,
            charges_in_usd: 0.0,
            carried_in_usd: 0.0,
            ..hour
        });
        assert_eq!(trial.quantity, 0);
    }

    #[test]
    fn a_staged_day_is_read_as_the_staging_or_the_model_writes_it() {
        for (day, start) in [
            ("Oct 15, 2026", "2026-10-15T00:00:00Z"),
            (" dec 1, 2026 ", "2026-12-01T00:00:00Z"),
            ("15-10-2026", "2026-10-15T00:00:00Z"),
            // Date.UTC rolls a day past the month's end on.
            ("Feb 30, 2027", "2027-03-02T00:00:00Z"),
        ] {
            assert_eq!(read_staged_day(day), Some(at(start)), "{day}");
        }
        for unread in [
            "",
            "Octo 15, 2026",
            "Oct 15 2026",
            "Xyz 15, 2026",
            "Oct 155, 2026",
            "Oct 0, 2026",
            "Oct 15, 26",
            "1-10-2026",
            "15-13-2026",
            "15-10-26",
            "15-10-2026-1",
        ] {
            assert_eq!(read_staged_day(unread), None, "{unread}");
        }
        let trial_ends = Some(at("2026-12-10T12:00:00Z"));
        // The day the trial ends counts as one of it.
        assert!(is_trial_day(Some("Dec 10, 2026"), trial_ends));
        assert!(!is_trial_day(Some("Dec 11, 2026"), trial_ends));
        assert!(!is_trial_day(Some("not a day"), trial_ends));
        assert!(!is_trial_day(None, trial_ends));
        assert!(!is_trial_day(Some("Dec 9, 2026"), None));
    }

    #[test]
    fn a_purchase_billing_a_project_is_never_taken_back_to_pending() {
        use PurchaseStatus::{Active, Cancelled, Pending, Suspended};
        for (current, reported, is_linked, becomes) in [
            // Active, in OneUptime's words, means billing a project.
            (Some(Pending), Some(Active), false, None),
            (Some(Pending), Some(Active), true, Some(Active)),
            (Some(Active), Some(Pending), true, None),
            (Some(Active), Some(Suspended), true, Some(Suspended)),
            (Some(Suspended), Some(Active), true, Some(Active)),
            (Some(Cancelled), Some(Active), true, Some(Active)),
            (Some(Cancelled), Some(Active), false, Some(Pending)),
            (Some(Active), Some(Active), true, None),
            (Some(Active), None, true, None),
            (None, Some(Cancelled), false, Some(Cancelled)),
        ] {
            assert_eq!(
                effective_status(current, reported, is_linked),
                becomes,
                "{current:?} {reported:?} {is_linked}"
            );
        }
        for (current, new_status, expected) in [
            (Some(Cancelled), Some(Active), true),
            (Some(Suspended), Some(Active), true),
            (Some(Active), Some(Active), false),
            (Some(Active), None, false),
            (Some(Pending), Some(Active), false),
            (Some(Cancelled), Some(Pending), false),
            (Some(Cancelled), None, false),
            (Some(Active), Some(Cancelled), false),
            (Some(Active), Some(Suspended), false),
            (Some(Cancelled), Some(Suspended), false),
            (None, Some(Active), false),
        ] {
            assert_eq!(
                resumes_billing(current, new_status),
                expected,
                "{current:?} -> {new_status:?}"
            );
        }
    }

    #[test]
    fn a_run_says_how_many_purchases_it_did_and_what_stopped_the_others() {
        let clean = MarketplaceRunResult {
            started: 2,
            ..MarketplaceRunResult::default()
        };
        assert_eq!(
            clean.sync_summary(),
            "read back 2 of 2 marketplace purchase(s)"
        );
        let failed = MarketplaceRunResult {
            started: 3,
            failed: 1,
            first_error: Some("Microsoft is down".to_string()),
        };
        assert_eq!(
            failed.sync_summary(),
            "read back 2 of 3 marketplace purchase(s); 1 could not be read, the first: Microsoft is down"
        );
        // What a report's error column holds.
        assert_eq!(clip("short"), "short");
        assert_eq!(clip(&"x".repeat(600)).chars().count(), MAX_ERROR_LENGTH + 3);
        assert_eq!(
            start_of_hour(at("2026-12-10T09:59:59Z")),
            at("2026-12-10T09:00:00Z")
        );
    }

    #[tokio::test]
    async fn purchase_row_reader_handles_nullable_columns_and_errors_without_panicking(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "MarketplaceSubscription" (
                   "_id", "version", "marketplace", "externalSubscriptionId", "status",
                   "externalCustomerId", "externalEntitlementId", "externalOfferId",
                   "externalPlanId", "quantity", "usageReportingId", "externalState",
                   "projectId", "linkedAt", "isUsageMetered", "usageReportedUntil",
                   "unreportedUsageInUSD", "details"
               ) VALUES (
                   $1, 1, 'AWS', $2, 'Active',
                   NULL, NULL, NULL,
                   NULL, NULL, NULL, NULL,
                   NULL, NULL, TRUE, NULL,
                   NULL, NULL
               )"#,
        )
        .bind(id)
        .bind(format!("sub-null-{}", id.simple()))
        .execute(&pool)
        .await?;

        let row = sqlx::query(select_purchases!(r#""_id" = $1"#))
            .bind(id)
            .fetch_one(&pool)
            .await?;
        let parsed = purchase_of(&row)?.ok_or("expected MarketplacePurchase")?;
        assert_eq!(parsed.id, id);
        assert!(parsed.external_customer_id.is_none());
        assert!(parsed.project_id.is_none());
        assert!(parsed.details.is_none());
        assert_eq!(parsed.unreported_usage_in_usd, 0.0);

        let bad_row = sqlx::query(r#"SELECT 1 AS "wrong""#)
            .fetch_one(&pool)
            .await?;
        assert!(purchase_of(&bad_row).is_err());
        Ok(())
    }
}
