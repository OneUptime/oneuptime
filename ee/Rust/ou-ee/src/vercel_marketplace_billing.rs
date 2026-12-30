//! Billing a Vercel team for its OneUptime resources (`Marketplace:VercelBilling`, every
//! hour; Node's `ee/Server/CloudMarketplace/Vercel/VercelMarketplaceBilling.ts`,
//! `VercelMarketplacePlans.ts`, and the deprovisioning of
//! `VercelMarketplaceResources.ts`).
//!
//! The hourly usage report prices each resource's project as it does for every
//! marketplace, and writes each hour down as a `MarketplaceUsageReport`, in usage units of
//! one cent. From those reports, for each installation:
//!
//! - every hour, the running totals of the current month go to Vercel, which shows them to
//!   the team and charges nothing;
//! - once a month has ended - and its last hour has been reported - its invoice goes to
//!   Vercel, which charges the team's card and handles the tax. The invoice's ID is the
//!   installation and the month, so one sent again (its answer lost) is recognised, not
//!   charged twice;
//! - when the team uninstalled OneUptime, its projects are deleted - each billed first for
//!   what it used since its last hourly report - and the final invoice, for the month so
//!   far, is sent before Vercel is told billing is finalized.
//!
//! Each resource is a line on the invoice per kind of charge and plan, in usage units
//! ($0.01 each) - the same units, at the same prices, as on AWS, Microsoft and Google
//! Cloud. A resource whose plan changed during the month has lines for each plan it was on.

use crate::cloud_marketplace_adapters::{
    MarketplacePurchase, MarketplacePurchaseFacts, PurchaseStatus,
};
use crate::cloud_marketplace_usage::{
    clip, opt_purchase_of, purchases_of, rotate, select_purchases, CloudMarketplaceBilling,
    MarketplaceRunResult, ACTIVE_MONITOR_PRICE_IN_USD_PER_MONTH,
};
use crate::marketplace_api::{iso_millis, MarketplaceApiError};
use crate::pg_marketplace::one_billing_change_at_a_time;
use crate::vercel_marketplace_api::{VercelCredentials, VercelMarketplaceApi};
use chrono::{DateTime, Datelike, Duration as ChronoDuration, TimeZone, Utc};
use ou_billing::{SubscriptionPlan, SubscriptionPlans};
use ou_cache::redis_semaphore::LockRequest;
use ou_crypto::read_stored_value;
use ou_db_pg::{find_table, DbError, DeleteBy, InteractionProps, PgService};
use ou_runtime::job_failures::one_failed;
use ou_workers::execution::JobDeadline;
use serde_json::{json, Map, Value};
use sqlx::Row;
use std::fmt;
use std::time::Duration;
use uuid::Uuid;

const BILLING_LOCK_NAMESPACE: &str = "vercel-marketplace-billing";
/// The table of the keys telemetry is sent with, of which every resource has one.
pub(crate) const INGESTION_KEYS: &str = "TelemetryIngestionKey";
/// A month's last hour is reported a minute after it ends; its invoice waits a little
/// longer than that.
const INVOICE_DELAY_IN_HOURS: i64 = 2;
/// Vercel waits 24 hours for the final invoice of an uninstalled team.
const FINAL_INVOICE_DEADLINE_IN_HOURS: i64 = 23;
/// Vercel takes 10 billing calls a minute.
const VERCEL_PAUSE: Duration = Duration::from_millis(500);
const USAGE_UNIT_IN_MICROS: i64 = 10_000;
const MICROS_PER_USD: f64 = 1_000_000.0;

/// Why a project went with its Vercel resource (`DELETED_FROM_VERCEL_REASON`).
pub const DELETED_FROM_VERCEL_REASON: &str = "Deleted from Vercel Marketplace: the team deleted the OneUptime resource or uninstalled OneUptime.";

// ============================================================================
// The plans sold on Vercel (`VercelMarketplacePlans`)
// ============================================================================

/// A plan's ID on Vercel: its name, lowercased (`getVercelPlanId`) - readable on the
/// team's invoices, and the same on every server.
pub fn vercel_plan_id(plan: &SubscriptionPlan) -> String {
    let mut id = String::new();
    for character in plan.name().trim().to_lowercase().chars() {
        if character.is_ascii_lowercase() || character.is_ascii_digit() {
            id.push(character);
        } else if !id.ends_with('-') {
            id.push('-');
        }
    }
    let id = id.strip_prefix('-').unwrap_or(&id);
    id.strip_suffix('-').unwrap_or(id).to_string()
}

/// OneUptime's plans that are sold on Vercel, cheapest first (`getSellablePlans`): not one
/// priced by agreement.
pub fn sellable_plans(plans: &SubscriptionPlans) -> impl Iterator<Item = &SubscriptionPlan> {
    plans.plans().iter().filter(|plan| {
        !plan.is_custom_pricing()
            && plan.monthly_plan_id().is_some_and(|id| !id.is_empty())
            && !vercel_plan_id(plan).is_empty()
    })
}

/// The OneUptime plan a Vercel plan ID names (`findPlan`).
pub fn find_vercel_plan<'a>(
    plans: &'a SubscriptionPlans,
    plan_id: &str,
) -> Option<&'a SubscriptionPlan> {
    sellable_plans(plans).find(|plan| vercel_plan_id(plan) == plan_id)
}

/// The Vercel plan ID of a OneUptime plan ID (`getVercelPlanIdOfPlanId`): none for a plan
/// this server does not sell, or one priced by agreement.
fn vercel_plan_id_of(plans: &SubscriptionPlans, plan_id: &str) -> Option<String> {
    plans
        .by_id(plan_id)
        .filter(|plan| !plan.is_custom_pricing())
        .map(vercel_plan_id)
        .filter(|id| !id.is_empty())
}

// ============================================================================
// The invoice's lines and the usage Vercel shows (`buildItems`, `buildUsage`)
// ============================================================================

/// One report of a resource's usage, as it was written down.
#[derive(Debug, Clone, PartialEq)]
pub struct ReportedUsage {
    /// The start of the period it bills.
    pub period_start: DateTime<Utc>,
    /// Its end.
    pub period_end: DateTime<Utc>,
    /// Usage units billed.
    pub quantity: i64,
    /// What they were made of.
    pub breakdown: Value,
}

/// A usage report as [`VercelBilling::resource_usage`] reads it: its period's start and end, its
/// usage units and its breakdown.
type ReportRow = (DateTime<Utc>, DateTime<Utc>, i32, Option<Value>);

/// A resource's reports on one plan (`ResourceUsage`).
#[derive(Debug, Clone, PartialEq)]
pub struct ResourceUsage {
    /// Vercel's ID for the resource.
    pub resource_id: String,
    /// Its name.
    pub resource_name: String,
    /// The Vercel plan the reports were priced on.
    pub vercel_plan_id: String,
    /// That plan, when this server sells it.
    pub plan: Option<SubscriptionPlan>,
    /// The reports, oldest first.
    pub reports: Vec<ReportedUsage>,
}

/// A kind of charge on the invoice (`ChargeKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChargeKind {
    /// The plan's per-user price.
    Users,
    /// Active monitors.
    Monitors,
    /// Telemetry.
    Telemetry,
    /// Balance top-ups.
    TopUps,
}

/// Every kind, in the invoice's order (`CHARGE_KINDS`).
pub const CHARGE_KINDS: [ChargeKind; 4] = [
    ChargeKind::Users,
    ChargeKind::Monitors,
    ChargeKind::Telemetry,
    ChargeKind::TopUps,
];

/// A price as the pricing page writes it (`formatPriceInUSD`): `$1`, not `$1.00`.
fn format_price_in_usd(amount_in_usd: f64) -> String {
    if amount_in_usd.fract() == 0.0 {
        format!("${amount_in_usd:.0}")
    } else {
        format!("${amount_in_usd:.2}")
    }
}

impl ChargeKind {
    /// Where a report's breakdown holds what it cost.
    fn breakdown_key(self) -> &'static str {
        match self {
            Self::Users => "seatsInUSD",
            Self::Monitors => "activeMonitorsInUSD",
            Self::Telemetry => "telemetryInUSD",
            Self::TopUps => "chargesInUSD",
        }
    }

    /// The line's name (`getItemName`).
    fn item_name(self, plan: Option<&SubscriptionPlan>) -> String {
        match (self, plan) {
            (Self::Users, Some(plan)) => format!("Users ({} plan)", plan.name()),
            (Self::Users, None) => "Users".to_string(),
            (Self::Monitors, _) => "Active monitors".to_string(),
            (Self::Telemetry, _) => "Telemetry".to_string(),
            (Self::TopUps, _) => "Balance top-ups".to_string(),
        }
    }

    /// What the line charges for (`getItemDetails`).
    fn item_details(self, plan: Option<&SubscriptionPlan>) -> String {
        match self {
            Self::Users => {
                let price = plan
                    .and_then(SubscriptionPlan::monthly_subscription_amount_in_usd)
                    .unwrap_or(0);
                format!(
                    "{} per user per month, by the hour",
                    format_price_in_usd(price as f64)
                )
            }
            Self::Monitors => format!(
                "{} per active monitor per month, by the hour",
                format_price_in_usd(ACTIVE_MONITOR_PRICE_IN_USD_PER_MONTH)
            ),
            Self::Telemetry => "logs, traces, metrics and session replay, by the GB".to_string(),
            Self::TopUps => "SMS, call and AI credit balance top-ups".to_string(),
        }
    }
}

/// A positive amount of a breakdown, 0 for anything else (`readUSD`).
fn read_usd(breakdown: &Value, key: &str) -> f64 {
    breakdown[key]
        .as_f64()
        .filter(|amount| amount.is_finite() && *amount > 0.0)
        .unwrap_or(0.0)
}

/// Shares the reports' units out to the kinds of charge they were made of, by largest
/// remainder (`shareUnits`): each kind gets the whole cents of what it cost, and the cents
/// left over - from the fractions each hour carried to the next - go to the kinds with the
/// largest fractions. The shares always add up to the units the reports billed.
pub fn share_units(reports: &[ReportedUsage]) -> [i64; 4] {
    let billed: i64 = reports.iter().map(|report| report.quantity.max(0)).sum();
    let micros = CHARGE_KINDS.map(|kind| {
        reports
            .iter()
            .map(|report| {
                // Dollars of an hour: far inside i64 in millionths.
                (read_usd(&report.breakdown, kind.breakdown_key()) * MICROS_PER_USD).round() as i64
            })
            .sum::<i64>()
    });
    let mut units = micros.map(|cost| cost / USAGE_UNIT_IN_MICROS);
    let mut left = billed - units.iter().sum::<i64>();
    let mut by_remainder = [0usize, 1, 2, 3];
    by_remainder.sort_by_key(|kind| std::cmp::Reverse(micros[*kind] % USAGE_UNIT_IN_MICROS));
    for kind in by_remainder {
        if left > 0 && micros[kind] % USAGE_UNIT_IN_MICROS > 0 {
            units[kind] += 1;
            left -= 1;
        }
    }
    // Whatever is still left over (a fraction carried in from an earlier period) goes to
    // the largest charge.
    if left > 0 {
        let mut by_cost = [0usize, 1, 2, 3];
        by_cost.sort_by_key(|kind| std::cmp::Reverse(micros[*kind]));
        units[by_cost[0]] += left;
    }
    // More whole cents than were billed: taken back from the largest charges. While any is
    // owed back, the shares add up to more than the units billed, which are never fewer than
    // none: the largest share has a cent to give.
    while left < 0 {
        let mut largest = [0usize, 1, 2, 3];
        largest.sort_by_key(|kind| std::cmp::Reverse(units[*kind]));
        units[largest[0]] -= 1;
        left += 1;
    }
    units
}

/// Units as dollars, with two decimals (`unitsToUSD`).
fn units_to_usd(units: i64) -> String {
    format!("{}.{:02}", units / 100, units % 100)
}

/// The invoice's lines (`buildItems`): per resource and plan, one line per kind of charge,
/// in usage units.
pub fn build_invoice_items(
    usage: &[ResourceUsage],
    period_start: DateTime<Utc>,
    period_end: DateTime<Utc>,
) -> Vec<Value> {
    let mut items = Vec::new();
    for entry in usage {
        let units = share_units(&entry.reports);
        let start = entry
            .reports
            .first()
            .map(|report| report.period_start)
            .filter(|start| *start > period_start);
        let end = entry
            .reports
            .last()
            .map(|report| report.period_end)
            .filter(|end| *end < period_end);
        for (kind, units) in CHARGE_KINDS.into_iter().zip(units) {
            if units <= 0 {
                continue;
            }
            let plan = entry.plan.as_ref();
            let mut item = Map::new();
            item.insert("billingPlanId".to_string(), json!(entry.vercel_plan_id));
            item.insert("resourceId".to_string(), json!(entry.resource_id));
            if let Some(start) = start {
                item.insert("start".to_string(), json!(iso_millis(start)));
            }
            if let Some(end) = end {
                item.insert("end".to_string(), json!(iso_millis(end)));
            }
            item.insert("name".to_string(), json!(kind.item_name(plan)));
            item.insert(
                "details".to_string(),
                json!(format!(
                    "{}: {}",
                    entry.resource_name,
                    kind.item_details(plan)
                )),
            );
            item.insert("price".to_string(), json!("0.01"));
            item.insert("quantity".to_string(), json!(units));
            item.insert("units".to_string(), json!("usage units ($0.01)"));
            item.insert("total".to_string(), json!(units_to_usd(units)));
            items.push(Value::Object(item));
        }
    }
    items
}

/// A count of a breakdown: whole, 0 for anything that is not one (`readCount`).
fn read_count(breakdown: &Value, key: &str) -> i64 {
    // People and monitors: far inside i64.
    read_usd(breakdown, key).round() as i64
}

fn round_to_cents(amount: f64) -> f64 {
    (amount * 100.0).round() / 100.0
}

/// The latest count of people and active monitors of each resource, and its telemetry
/// spend today and this period, for the usage Vercel shows on the resource's page
/// (`buildUsage`).
pub fn build_usage_items(usage: &[ResourceUsage], now: DateTime<Utc>) -> Vec<Value> {
    let mut by_resource: Vec<(&str, Vec<&ReportedUsage>)> = Vec::new();
    for entry in usage {
        match by_resource
            .iter_mut()
            .find(|(resource, _)| *resource == entry.resource_id)
        {
            Some((_, reports)) => reports.extend(&entry.reports),
            None => by_resource.push((&entry.resource_id, entry.reports.iter().collect())),
        }
    }
    let day_start = start_of_day(now);
    let mut items = Vec::new();
    for (resource_id, mut reports) in by_resource {
        reports.sort_by_key(|report| report.period_end);
        let latest = reports
            .last()
            .map(|report| report.breakdown.clone())
            .unwrap_or_default();
        let telemetry = |since: Option<DateTime<Utc>>| {
            reports
                .iter()
                .filter(|report| since.is_none_or(|since| report.period_end > since))
                .map(|report| read_usd(&report.breakdown, "telemetryInUSD"))
                .sum::<f64>()
        };
        for (name, kind, units, day_value, period_value) in [
            (
                "Users",
                "total",
                "users",
                json!(read_count(&latest, "seats")),
                json!(read_count(&latest, "seats")),
            ),
            (
                "Active monitors",
                "total",
                "monitors",
                json!(read_count(&latest, "activeMonitors")),
                json!(read_count(&latest, "activeMonitors")),
            ),
            (
                "Telemetry",
                "interval",
                "USD",
                json!(round_to_cents(telemetry(Some(day_start)))),
                json!(round_to_cents(telemetry(None))),
            ),
        ] {
            items.push(json!({
                "resourceId": resource_id,
                "name": name,
                "type": kind,
                "units": units,
                "dayValue": day_value,
                "periodValue": period_value,
            }));
        }
    }
    items
}

fn start_of_day(moment: DateTime<Utc>) -> DateTime<Utc> {
    moment
        .date_naive()
        .and_time(chrono::NaiveTime::MIN)
        .and_utc()
}

/// The first moment of `moment`'s month (UTC).
fn start_of_month(moment: DateTime<Utc>) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(moment.year(), moment.month(), 1, 0, 0, 0)
        .single()
        .unwrap_or(moment)
}

/// The first moment of the month after `moment`'s (UTC) (`getStartOfNextMonth`).
pub fn start_of_next_month(moment: DateTime<Utc>) -> DateTime<Utc> {
    start_of_month(start_of_month(moment) + ChronoDuration::days(32))
}

// ============================================================================
// The installations (`VercelMarketplaceInstallationService`)
// ============================================================================

/// An installation of OneUptime on a Vercel team (`VercelMarketplaceInstallation`).
#[derive(Clone)]
pub struct VercelInstallation {
    /// Its row.
    pub id: Uuid,
    /// Vercel's ID for it.
    pub installation_id: String,
    /// The team's account.
    pub vercel_account_id: Option<String>,
    /// The team's name.
    pub account_name: Option<String>,
    /// The access token, as stored: encrypted.
    access_token: Option<String>,
    /// `Active`, `DeletePending` or `Deleted`.
    pub status: String,
    /// When Vercel asked to delete it.
    pub delete_requested_at: Option<DateTime<Utc>>,
    /// The end of the last invoice sent.
    pub invoiced_until: Option<DateTime<Utc>>,
    /// Why its last billing failed.
    pub last_billing_error: Option<String>,
    /// When it was made.
    pub created_at: DateTime<Utc>,
}

/// Never prints the token.
impl fmt::Debug for VercelInstallation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VercelInstallation")
            .field("installation_id", &self.installation_id)
            .field("status", &self.status)
            .finish_non_exhaustive()
    }
}

/// `VercelInstallationStatus.Active`: OneUptime is installed.
pub const INSTALLATION_ACTIVE: &str = "Active";
/// `VercelInstallationStatus.DeletePending`: uninstalled, and its final invoice still owed.
pub const INSTALLATION_DELETE_PENDING: &str = "DeletePending";
/// `VercelInstallationStatus.Deleted`: done with.
pub const INSTALLATION_DELETED: &str = "Deleted";

macro_rules! select_installations {
    ($condition:literal) => {
        concat!(
            r#"SELECT "_id", "installationId", "vercelAccountId", "accountName", "accessToken",
                      "status", "deleteRequestedAt", "invoicedUntil", "lastBillingError",
                      "createdAt"
               FROM "VercelMarketplaceInstallation" WHERE "deletedAt" IS NULL AND "#,
            $condition
        )
    };
}

fn installation_of(row: &sqlx::postgres::PgRow) -> Result<VercelInstallation, sqlx::Error> {
    Ok(VercelInstallation {
        id: row.try_get("_id")?,
        installation_id: row.try_get("installationId")?,
        vercel_account_id: row.try_get("vercelAccountId")?,
        account_name: row.try_get("accountName")?,
        access_token: row.try_get("accessToken")?,
        status: row.try_get("status")?,
        delete_requested_at: row.try_get("deleteRequestedAt")?,
        invoiced_until: row.try_get("invoicedUntil")?,
        last_billing_error: row.try_get("lastBillingError")?,
        created_at: row.try_get("createdAt")?,
    })
}

impl VercelInstallation {
    /// Where the next invoice starts (`getUninvoicedStart`): the end of the last one, or,
    /// for an installation never invoiced, when it was made.
    pub fn uninvoiced_start(&self) -> DateTime<Utc> {
        self.invoiced_until.unwrap_or(self.created_at)
    }
}

// ============================================================================
// The job (`VercelMarketplaceBilling`)
// ============================================================================

/// What billing an installation needs beside the marketplaces' usage reports.
pub struct VercelBilling<'a> {
    /// The usage reports, the purchases and the locks they are written under.
    pub(crate) marketplace: CloudMarketplaceBilling<'a>,
    /// Vercel's API.
    pub api: &'a VercelMarketplaceApi,
    /// The server's `ENCRYPTION_SECRET`, which the access tokens are encrypted with.
    pub encryption_secret: &'a str,
    /// The one before it, during a rotation.
    pub previous_encryption_secret: Option<&'a str>,
}

impl fmt::Debug for VercelBilling<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VercelBilling").finish_non_exhaustive()
    }
}

fn billing_failed(installation: &VercelInstallation) -> String {
    format!(
        "Vercel billing failed for installation {}.",
        installation.installation_id
    )
}

/// What went wrong, in its own words.
pub(crate) fn said(err: impl fmt::Display) -> String {
    err.to_string()
}

fn vercel_said(err: MarketplaceApiError) -> String {
    err.message
}

/// Changes `column` of the ingestion key `id` through `records`, as its page in the Dashboard
/// does, so that every server that remembers the key hears of it. One that is gone needs no
/// change.
pub(crate) async fn change_ingestion_key(
    records: &PgService,
    id: Uuid,
    column: &str,
    value: Value,
) -> Result<(), String> {
    let keys = find_table(INGESTION_KEYS).ok_or(DbError::NotFound(INGESTION_KEYS.to_string()));
    let change = Map::from_iter([(column.to_string(), value)]);
    let root = InteractionProps::root();
    let changed = records.update_one_by_id(keys.map_err(said)?, id, change, None, &root);
    changed.await.map(|_| ()).map_err(said)
}

impl VercelBilling<'_> {
    /// The hourly job (`runAll`): starts no installation once its deadline has passed, and
    /// its next run starts with the ones this one did not reach. One passed over loses
    /// nothing: the invoices of the months that have ended are sent from where its last
    /// invoice stopped, the running totals are this month's whole, and an uninstalled
    /// team's final invoice is tried again every hour of Vercel's 24. The projects of ended
    /// resources, deleted from `records`, wait for a run that has time left for them. An
    /// installation whose billing failed does not stop the others.
    pub async fn run_all(
        &self,
        records: &PgService,
        job_name: &str,
        deadline: &JobDeadline,
    ) -> Result<MarketplaceRunResult, String> {
        let rows = sqlx::query(select_installations!(
            r#""status" IN ('Active', 'DeletePending')"#
        ))
        .fetch_all(self.marketplace.pool)
        .await
        .map_err(said)?;
        let installations = rows
            .iter()
            .map(installation_of)
            .collect::<Result<Vec<_>, _>>()
            .map_err(said)?;
        let result = rotate(
            self.marketplace.cache,
            job_name,
            deadline,
            installations,
            |installation| installation.id.to_string(),
            billing_failed,
            |installation| async move {
                let billed = if installation.status == INSTALLATION_DELETE_PENDING {
                    self.finish_deletion(records, &installation).await
                } else {
                    self.bill_installation(&installation).await
                };
                tokio::time::sleep(VERCEL_PAUSE).await;
                billed
            },
        )
        .await;
        // Each project is deleted only while the run has time left.
        self.delete_projects_of_ended_resources(records, deadline)
            .await?;
        Ok(result)
    }

    /// The installation Vercel calls `id`.
    pub async fn find_installation(&self, id: &str) -> Result<Option<VercelInstallation>, String> {
        let row = sqlx::query(select_installations!(r#""installationId" = $1"#))
            .bind(id)
            .fetch_optional(self.marketplace.pool)
            .await
            .map_err(said)?;
        row.as_ref().map(installation_of).transpose().map_err(said)
    }

    /// The team uninstalled OneUptime (`requestDeletion`): its resources' telemetry stops at
    /// once, their keys turned off in `records`; deleting their projects and the final invoice
    /// are [`Self::finish_deletion`]'s.
    /// Answers whether the installation is done with already - no resource was ever added -
    /// which is Vercel's `finalized`.
    pub async fn request_deletion(
        &self,
        records: &PgService,
        installation: &VercelInstallation,
    ) -> Result<bool, String> {
        if installation.status == INSTALLATION_DELETED {
            return Ok(true);
        }
        let purchases = self.list_purchases(&installation.installation_id).await?;
        if purchases.is_empty() {
            self.mark_deleted(installation).await?;
            return Ok(true);
        }
        sqlx::query(
            r#"UPDATE "VercelMarketplaceInstallation"
               SET "status" = 'DeletePending', "deleteRequestedAt" = NOW(), "updatedAt" = NOW(),
                   "version" = "version" + 1
               WHERE "_id" = $1 AND "status" = 'Active'"#,
        )
        .bind(installation.id)
        .execute(self.marketplace.pool)
        .await
        .map_err(said)?;
        for purchase in &purchases {
            stop_telemetry(records, purchase).await;
        }
        Ok(false)
    }

    /// [`Self::finish_deletion`], as soon as the team uninstalled; the hourly job carries on
    /// with what it could not do.
    pub async fn finish_deletion_now(
        &self,
        records: &PgService,
        installation: &VercelInstallation,
    ) {
        if let Err(err) = self.finish_deletion(records, installation).await {
            tracing::error!(
                "Uninstalling Vercel installation {} did not finish now; the hourly billing job carries on. {err}",
                installation.installation_id
            );
        }
    }

    /// An invoice of the team's is unpaid, or was paid after all (`setStatusOfInstallation`):
    /// its resources that were `from` become `to`, and Vercel reads them again.
    pub async fn set_status_of_installation(
        &self,
        installation_id: &str,
        from: PurchaseStatus,
        to: PurchaseStatus,
        external_state: &str,
    ) -> Result<(), String> {
        for purchase in self.list_purchases(installation_id).await? {
            if purchase.status != Some(from) {
                continue;
            }
            let facts = MarketplacePurchaseFacts {
                external_state: Some(external_state.to_string()),
                ..MarketplacePurchaseFacts::default()
            };
            self.marketplace
                .update_purchase(&purchase, &facts, Some(to))
                .await?;
            let resource = &purchase.external_subscription_id;
            tracing::info!("Vercel resource {resource} (installation {installation_id}) is now {}: {external_state}.", to.as_str());
            // Best effort: Vercel reads it again some day anyway.
            if let Err(err) = self.tell_resource_changed(installation_id, resource).await {
                tracing::error!("Could not tell Vercel that resource {resource} changed. {err}");
            }
        }
        Ok(())
    }

    /// Vercel reads the resource again: its plan, its status (`tellVercelResourceChanged`).
    async fn tell_resource_changed(
        &self,
        installation_id: &str,
        resource_id: &str,
    ) -> Result<(), String> {
        let Some(installation) = self.find_installation(installation_id).await? else {
            return Ok(());
        };
        let credentials = self.credentials(&installation)?;
        let told = self.api.send_resource_updated(&credentials, resource_id);
        told.await.map_err(vercel_said)
    }

    /// The invoices of the months that have ended, then the running totals of this one
    /// (`billInstallation`), under the installation's lock, so the hourly job and an
    /// uninstall never bill the same month at once.
    pub async fn bill_installation(&self, installation: &VercelInstallation) -> Result<(), String> {
        let locked = self.lock_installation(installation, INSTALLATION_ACTIVE);
        let Some((lock, mut current)) = locked.await? else {
            return Ok(());
        };
        let now = Utc::now();
        let sent = async {
            self.send_due_invoices(&mut current, now, INVOICE_DELAY_IN_HOURS)
                .await?;
            self.send_running_totals(&current, now).await
        }
        .await;
        self.record_error(&current, sent.as_ref().err()).await;
        self.marketplace.release(lock).await;
        sent
    }

    /// An uninstalled team (`finishDeletion`): each resource's project deleted after what it
    /// used since its last hourly report is billed, the invoices still owed sent - the final
    /// one for the month so far - and Vercel told billing is finalized. Then the installation
    /// is `Deleted` and its token forgotten.
    pub async fn finish_deletion(
        &self,
        records: &PgService,
        installation: &VercelInstallation,
    ) -> Result<(), String> {
        let locked = self.lock_installation(installation, INSTALLATION_DELETE_PENDING);
        let Some((lock, current)) = locked.await? else {
            return Ok(());
        };
        let result = self.finish_deletion_locked(records, current).await;
        self.marketplace.release(lock).await;
        result
    }

    async fn finish_deletion_locked(
        &self,
        records: &PgService,
        current: VercelInstallation,
    ) -> Result<(), String> {
        self.finish_deletion_locked_at(records, current, Utc::now)
            .await
    }

    async fn finish_deletion_locked_at(
        &self,
        records: &PgService,
        mut current: VercelInstallation,
        clock: impl FnOnce() -> DateTime<Utc>,
    ) -> Result<(), String> {
        for purchase in self.list_purchases(&current.installation_id).await? {
            if purchase.status != Some(PurchaseStatus::Cancelled) || purchase.project_id.is_some() {
                self.deprovision(records, &purchase).await?;
            }
        }
        // Read the clock after every resource has written its final usage report (and claimed
        // pending prepaid balance charges) so each final report's periodEnd is <= now and lands
        // on the final invoice.
        let now = clock();
        let finalized = async {
            // Every resource has already had its final usage reported above, so completed
            // calendar months do not need to wait for the hourly report lag and are always
            // billed under `oneuptime-{id}-YYYY-MM` rather than folded into `-final`.
            self.send_due_invoices(&mut current, now, 0).await?;
            self.send_final_invoice(&mut current, now).await?;
            let credentials = self.credentials(&current)?;
            self.api
                .finalize_billing(&credentials)
                .await
                .map_err(vercel_said)
        }
        .await;
        if let Err(err) = finalized {
            let requested_at = current.delete_requested_at.unwrap_or(now);
            if now - requested_at < ChronoDuration::hours(FINAL_INVOICE_DEADLINE_IN_HOURS) {
                self.record_error(&current, Some(&err)).await;
                return Err(err);
            }
            let team = current
                .account_name
                .as_deref()
                .or(current.vercel_account_id.as_deref())
                .unwrap_or_default();
            let since = iso_millis(current.invoiced_until.unwrap_or(requested_at));
            tracing::error!(
                "The final invoice of Vercel installation {} ({team}) could not be sent within Vercel's 24 hours: its usage since {since} was NOT billed. {err}",
                current.installation_id
            );
        }
        self.mark_deleted(&current).await?;
        tracing::info!(
            "Vercel installation {} is uninstalled and its billing finalized.",
            current.installation_id
        );
        Ok(())
    }

    /// The invoice of every whole month since the last one (`sendDueInvoices`). Hourly runs wait
    /// `delay_hours` after month-end so the last hour is reported first; uninstall has already
    /// reported final usage for every resource and passes `0`.
    async fn send_due_invoices(
        &self,
        installation: &mut VercelInstallation,
        now: DateTime<Utc>,
        delay_hours: i64,
    ) -> Result<(), String> {
        loop {
            let period_start = installation.uninvoiced_start();
            let period_end = start_of_next_month(period_start);
            if period_end + ChronoDuration::hours(delay_hours) > now {
                return Ok(());
            }
            let external_id = format!(
                "oneuptime-{}-{}",
                installation.installation_id,
                period_start.format("%Y-%m")
            );
            self.send_invoice(installation, period_start, period_end, &external_id, false)
                .await?;
        }
    }

    /// The uninstalled team's last invoice, for the month so far (`sendFinalInvoice`).
    async fn send_final_invoice(
        &self,
        installation: &mut VercelInstallation,
        now: DateTime<Utc>,
    ) -> Result<(), String> {
        let period_start = installation.uninvoiced_start();
        if now <= period_start {
            return Ok(());
        }
        let external_id = format!("oneuptime-{}-final", installation.installation_id);
        self.send_invoice(installation, period_start, now, &external_id, true)
            .await
    }

    /// One period's invoice, when anything was used in it, and how far the installation is
    /// invoiced (`sendInvoice`).
    async fn send_invoice(
        &self,
        installation: &mut VercelInstallation,
        period_start: DateTime<Utc>,
        period_end: DateTime<Utc>,
        external_id: &str,
        is_final: bool,
    ) -> Result<(), String> {
        let usage = self
            .resource_usage(&installation.installation_id, period_start, period_end)
            .await?;
        let items = build_invoice_items(&usage, period_start, period_end);
        if !items.is_empty() {
            let cents: i64 = items
                .iter()
                .filter_map(|item| item["quantity"].as_i64())
                .sum();
            let (start, end) = (iso_millis(period_start), iso_millis(period_end));
            let mut invoice = Map::new();
            invoice.insert("externalId".to_string(), json!(external_id));
            // Inside the period, as Vercel requires: its last second.
            invoice.insert(
                "invoiceDate".to_string(),
                json!(iso_millis(period_end - ChronoDuration::seconds(1))),
            );
            invoice.insert(
                "memo".to_string(),
                json!(format!("OneUptime usage, {start} to {end}.")),
            );
            invoice.insert("period".to_string(), json!({ "start": start, "end": end }));
            invoice.insert("items".to_string(), Value::Array(items));
            if is_final {
                invoice.insert("final".to_string(), json!(true));
            }
            let credentials = self.credentials(installation)?;
            let sent = self
                .api
                .submit_invoice(&credentials, &Value::Object(invoice))
                .await
                .map_err(vercel_said)?;
            let went = if sent.is_duplicate {
                "was sent before".to_string()
            } else {
                format!("sent ({})", sent.invoice_id.as_deref().unwrap_or("no ID"))
            };
            tracing::info!(
                "Vercel installation {}: invoice {external_id} {went}, {} USD.",
                installation.installation_id,
                units_to_usd(cents)
            );
        }
        sqlx::query(
            r#"UPDATE "VercelMarketplaceInstallation"
               SET "invoicedUntil" = $2, "updatedAt" = NOW(), "version" = "version" + 1
               WHERE "_id" = $1"#,
        )
        .bind(installation.id)
        .bind(period_end)
        .execute(self.marketplace.pool)
        .await
        .map_err(said)?;
        installation.invoiced_until = Some(period_end);
        Ok(())
    }

    /// This month's totals so far, for the team to see in Vercel (`sendRunningTotals`).
    async fn send_running_totals(
        &self,
        installation: &VercelInstallation,
        now: DateTime<Utc>,
    ) -> Result<(), String> {
        // A team that has added no resource yet has nothing to show.
        if self
            .list_purchases(&installation.installation_id)
            .await?
            .is_empty()
        {
            return Ok(());
        }
        // This month only: the month before may still be waiting for its invoice.
        let period_start = installation.uninvoiced_start().max(start_of_month(now));
        let period_end = start_of_next_month(now);
        let usage = self
            .resource_usage(&installation.installation_id, period_start, now)
            .await?;
        let data = json!({
            "timestamp": iso_millis(now),
            "eod": iso_millis(now),
            "period": { "start": iso_millis(period_start), "end": iso_millis(period_end) },
            "billing": build_invoice_items(&usage, period_start, period_end),
            "usage": build_usage_items(&usage, now),
        });
        let credentials = self.credentials(installation)?;
        self.api
            .submit_billing_data(&credentials, &data)
            .await
            .map_err(vercel_said)?;
        sqlx::query(
            r#"UPDATE "VercelMarketplaceInstallation"
               SET "billingDataSentAt" = $2, "updatedAt" = NOW(), "version" = "version" + 1
               WHERE "_id" = $1"#,
        )
        .bind(installation.id)
        .bind(now)
        .execute(self.marketplace.pool)
        .await
        .map_err(said)?;
        Ok(())
    }

    /// Each resource's reports that end in the period - a report belongs to the period its
    /// usage ends in, `(start, end]` - by the plan each was priced on (`getResourceUsage`).
    /// Only reports written down as accepted: the Vercel adapter accepts a report as soon as
    /// it is written.
    async fn resource_usage(
        &self,
        installation_id: &str,
        period_start: DateTime<Utc>,
        period_end: DateTime<Utc>,
    ) -> Result<Vec<ResourceUsage>, String> {
        let mut usage = Vec::new();
        for purchase in self.list_purchases(installation_id).await? {
            let reports: Vec<ReportRow> = sqlx::query_as(
                r#"SELECT "periodStart", "periodEnd", "quantity", "breakdown"
                   FROM "MarketplaceUsageReport"
                   WHERE "marketplaceSubscriptionId" = $1 AND "status" = 'Reported'
                     AND "periodEnd" > $2 AND "periodEnd" <= $3 AND "deletedAt" IS NULL
                   ORDER BY "periodEnd" ASC"#,
            )
            .bind(purchase.id)
            .bind(period_start)
            .bind(period_end)
            .fetch_all(self.marketplace.pool)
            .await
            .map_err(said)?;
            usage.extend(
                self.group_by_plan(
                    &purchase,
                    reports
                        .into_iter()
                        .map(
                            |(period_start, period_end, quantity, breakdown)| ReportedUsage {
                                period_start,
                                period_end,
                                quantity: i64::from(quantity),
                                breakdown: breakdown.unwrap_or_default(),
                            },
                        ),
                ),
            );
        }
        Ok(usage)
    }

    /// A resource's reports by the Vercel plan each was priced on (`groupByPlan`).
    fn group_by_plan(
        &self,
        purchase: &MarketplacePurchase,
        reports: impl Iterator<Item = ReportedUsage>,
    ) -> Vec<ResourceUsage> {
        let plans = self.marketplace.plans;
        let mut by_plan: Vec<ResourceUsage> = Vec::new();
        for report in reports.filter(|report| report.quantity > 0) {
            let plan_id = report.breakdown["planId"]
                .as_str()
                .and_then(|plan_id| vercel_plan_id_of(plans, plan_id))
                .or_else(|| purchase.external_plan_id.clone())
                .or_else(|| sellable_plans(plans).next().map(vercel_plan_id))
                .unwrap_or_else(|| "free".to_string());
            match by_plan
                .iter_mut()
                .find(|entry| entry.vercel_plan_id == plan_id)
            {
                Some(entry) => entry.reports.push(report),
                None => by_plan.push(ResourceUsage {
                    resource_id: purchase.external_subscription_id.clone(),
                    resource_name: resource_name(purchase),
                    plan: find_vercel_plan(plans, &plan_id).cloned(),
                    vercel_plan_id: plan_id,
                    reports: vec![report],
                }),
            }
        }
        by_plan
    }

    /// A resource of the installation, by its ID (`VercelMarketplaceResources.findPurchase`).
    pub async fn find_resource(
        &self,
        installation_id: &str,
        resource_id: &str,
    ) -> Result<Option<MarketplacePurchase>, String> {
        let row = sqlx::query(select_purchases!(
            r#""marketplace" = 'Vercel' AND "externalCustomerId" = $1 AND "externalSubscriptionId" = $2"#
        ))
        .bind(installation_id)
        .bind(resource_id)
        .fetch_optional(self.marketplace.pool)
        .await
        .map_err(said)?;
        opt_purchase_of(row.as_ref()).map_err(said)
    }

    /// The installation's resources (`VercelMarketplaceResources.listPurchases`), the newest
    /// first.
    pub(crate) async fn list_purchases(
        &self,
        installation_id: &str,
    ) -> Result<Vec<MarketplacePurchase>, String> {
        let rows = sqlx::query(select_purchases!(
            r#""marketplace" = 'Vercel' AND "externalCustomerId" = $1 ORDER BY "createdAt" DESC"#
        ))
        .bind(installation_id)
        .fetch_all(self.marketplace.pool)
        .await
        .map_err(said)?;
        purchases_of(&rows).map_err(said)
    }

    /// The production domain of a Vercel project of the installation, as Vercel lists the
    /// project's domains (`lookUpProductionDomain`; the integration's "Projects: Read" scope):
    /// `None` while it has none.
    pub(crate) async fn production_domain(
        &self,
        installation_id: &str,
        vercel_project_id: &str,
    ) -> Result<Option<String>, String> {
        let installation = self.find_installation(installation_id).await?;
        let not_on_record = format!("Vercel installation {installation_id} is not on record.");
        let credentials = self.credentials(&installation.ok_or(not_on_record)?)?;
        let domain = self.api.production_domain(&credentials, vercel_project_id);
        domain.await.map_err(vercel_said)
    }

    /// The token OneUptime calls Vercel with for this installation (`getCredentials`).
    fn credentials(&self, installation: &VercelInstallation) -> Result<VercelCredentials, String> {
        let stored = installation
            .access_token
            .as_deref()
            .filter(|token| !token.is_empty())
            .ok_or_else(|| {
                format!(
                    "Vercel installation {} has no access token.",
                    installation.installation_id
                )
            })?;
        let access_token = read_stored_value(
            stored,
            self.encryption_secret,
            self.previous_encryption_secret,
        )
        .filter(|token| !token.is_empty())
        .ok_or_else(|| {
            format!(
                "The access token of Vercel installation {} could not be decrypted: it was encrypted with another ENCRYPTION_SECRET.",
                installation.installation_id
            )
        })?;
        Ok(VercelCredentials {
            installation_id: installation.installation_id.clone(),
            access_token,
        })
    }

    /// Why its last billing failed, or that it did not (`recordError`).
    async fn record_error(&self, installation: &VercelInstallation, err: Option<&String>) {
        let message = err.map(|err| clip(err));
        if message.is_none() && installation.last_billing_error.is_none() {
            return;
        }
        let written = sqlx::query(
            r#"UPDATE "VercelMarketplaceInstallation"
               SET "lastBillingError" = $2, "updatedAt" = NOW(), "version" = "version" + 1
               WHERE "_id" = $1"#,
        )
        .bind(installation.id)
        .bind(message)
        .execute(self.marketplace.pool)
        .await;
        if let Err(err) = written {
            tracing::error!(
                "How billing Vercel installation {} went could not be written down: {err}",
                installation.installation_id
            );
        }
    }

    /// The installation is done with, and its token forgotten (`markDeleted`).
    pub async fn mark_deleted(&self, installation: &VercelInstallation) -> Result<(), String> {
        sqlx::query(
            r#"UPDATE "VercelMarketplaceInstallation"
               SET "status" = 'Deleted', "accessToken" = NULL, "lastBillingError" = NULL,
                   "updatedAt" = NOW(), "version" = "version" + 1
               WHERE "_id" = $1"#,
        )
        .bind(installation.id)
        .execute(self.marketplace.pool)
        .await
        .map_err(said)?;
        Ok(())
    }

    /// The installation as it stands now, read again under its lock (`underLock`): `None`
    /// when another worker bills it, or when it is no longer `status` - gone, or moved on
    /// meanwhile. `Err` when Valkey could not be asked for the lock (#13242): nobody bills
    /// the team now.
    async fn lock_installation(
        &self,
        installation: &VercelInstallation,
        status: &str,
    ) -> Result<Option<(ou_cache::redis_semaphore::HeldLock, VercelInstallation)>, String> {
        let lock = match self
            .marketplace
            .semaphore
            .lock(LockRequest {
                lock_timeout: Some(Duration::from_secs(10 * 60)),
                acquire_timeout: Some(Duration::from_secs(30)),
                ..LockRequest::new(BILLING_LOCK_NAMESPACE, &installation.installation_id)
            })
            .await
        {
            Ok(lock) => lock,
            Err(err) if err.is_timeout() => {
                tracing::debug!(
                    "Vercel billing of installation {} is already running.",
                    installation.installation_id
                );
                return Ok(None);
            }
            Err(err) => {
                return Err(format!(
                    "the billing lock of Vercel installation {} could not be asked for, so it was not billed this run: {err}",
                    installation.installation_id
                ))
            }
        };
        match self.find_installation(&installation.installation_id).await {
            Ok(Some(current)) if current.status == status => Ok(Some((lock, current))),
            // Gone, or moved on meanwhile: not this run's to bill.
            found => {
                self.marketplace.release(lock).await;
                found.map(|_| None)
            }
        }
    }
}

/// The resource's name, as Vercel shows it (`VercelResource.readDetails`).
fn resource_name(purchase: &MarketplacePurchase) -> String {
    purchase
        .details
        .as_ref()
        .and_then(|details| details["name"].as_str())
        .filter(|name| !name.is_empty())
        .unwrap_or("OneUptime")
        .to_string()
}

// ============================================================================
// Ending a resource (`VercelMarketplaceResources`)
// ============================================================================

/// The resource's ingestion key is turned off in `records`: its telemetry stops at once. Its
/// project may already be gone, and the key with it.
async fn stop_telemetry(records: &PgService, purchase: &MarketplacePurchase) {
    let key = purchase
        .details
        .as_ref()
        .and_then(|details| details["telemetryIngestionKeyId"].as_str())
        .and_then(|key| Uuid::parse_str(key).ok());
    let Some(key) = key else {
        return;
    };
    if let Err(err) = change_ingestion_key(records, key, "isEnabled", json!(false)).await {
        tracing::warn!("The ingestion key {key} of a Vercel resource that ended could not be turned off: {err}");
    }
}

impl VercelBilling<'_> {
    /// The resource is gone from Vercel - deleted there, or OneUptime uninstalled
    /// (`deprovision`): stop taking its telemetry, bill what it used since the last hourly
    /// report (before its project goes, while it can still be priced), end the purchase, and
    /// delete the project from `records`, the server's with every table's hooks, and what is
    /// known of its connected Vercel projects. Done again, it does only what is left.
    pub async fn deprovision(
        &self,
        records: &PgService,
        purchase: &MarketplacePurchase,
    ) -> Result<(), String> {
        stop_telemetry(records, purchase).await;
        if purchase.status != Some(PurchaseStatus::Cancelled) {
            if purchase.status == Some(PurchaseStatus::Active) && purchase.project_id.is_some() {
                self.marketplace.report_final_usage(purchase).await;
            }
            self.marketplace
                .update_purchase(
                    purchase,
                    &MarketplacePurchaseFacts {
                        external_state: Some("deleted".to_string()),
                        ..MarketplacePurchaseFacts::default()
                    },
                    Some(PurchaseStatus::Cancelled),
                )
                .await?;
        }
        sqlx::query(
            r#"DELETE FROM "VercelMarketplaceConnection" WHERE "marketplaceSubscriptionId" = $1"#,
        )
        .bind(purchase.id)
        .execute(self.marketplace.pool)
        .await
        .map_err(said)?;
        match purchase.project_id {
            Some(project_id) => self.delete_project(records, purchase.id, project_id).await,
            None => Ok(()),
        }
    }

    /// Its project was deleted in OneUptime: the resource is deleted on Vercel too, which takes
    /// its environment variables out of the Vercel projects connected to it, at their next
    /// deployment (`VercelMarketplaceResources.onProjectDeleted`). The purchase is Cancelled
    /// (`project-deleted`) and its connected projects forgotten. Best effort: the project is
    /// gone whatever Vercel says. A resource Vercel deleted itself is Cancelled already, and
    /// nothing is sent.
    pub async fn on_project_deleted(&self, project_id: Uuid) -> Result<(), String> {
        let row = sqlx::query(select_purchases!(
            r#""projectId" = $1 AND "marketplace" = 'Vercel' AND "status" IS DISTINCT FROM 'Cancelled' LIMIT 1"#
        ))
        .bind(project_id)
        .fetch_optional(self.marketplace.pool)
        .await
        .map_err(said)?;
        let Some(purchase) = opt_purchase_of(row.as_ref()).map_err(said)? else {
            return Ok(());
        };
        let facts = MarketplacePurchaseFacts {
            external_state: Some("project-deleted".to_string()),
            ..MarketplacePurchaseFacts::default()
        };
        self.marketplace
            .update_purchase(&purchase, &facts, Some(PurchaseStatus::Cancelled))
            .await?;
        sqlx::query(
            r#"DELETE FROM "VercelMarketplaceConnection" WHERE "marketplaceSubscriptionId" = $1"#,
        )
        .bind(purchase.id)
        .execute(self.marketplace.pool)
        .await
        .map_err(said)?;
        let installation_id = purchase.external_customer_id.as_deref().unwrap_or_default();
        let installation = self.find_installation(installation_id).await?;
        let Some(credentials) = installation.and_then(|it| self.credentials(&it).ok()) else {
            return Ok(());
        };
        let resource = &purchase.external_subscription_id;
        if let Err(err) = self.api.delete_resource(&credentials, resource).await {
            tracing::error!("Could not delete Vercel resource {resource} (installation {installation_id}) after its OneUptime project was deleted. Delete it in the team's Vercel dashboard: {}", err.message);
        }
        Ok(())
    }

    /// Its project was moved to the plan `plan_id` in OneUptime: the resource's plan on Vercel
    /// follows, and Vercel is told the resource changed, so the team's dashboard shows it
    /// (`VercelMarketplaceResources.onPlanChanged`). A change Vercel asked for itself is on the
    /// purchase already, and nothing is sent back; nor for a plan Vercel does not sell (one
    /// priced by agreement). Telling Vercel is best effort.
    pub async fn on_plan_changed(&self, project_id: Uuid, plan_id: &str) -> Result<(), String> {
        let row = sqlx::query(select_purchases!(
            r#""projectId" = $1 AND "marketplace" = 'Vercel' AND "status" IS DISTINCT FROM 'Cancelled' LIMIT 1"#
        ))
        .bind(project_id)
        .fetch_optional(self.marketplace.pool)
        .await
        .map_err(said)?;
        let Some(purchase) = opt_purchase_of(row.as_ref()).map_err(said)? else {
            return Ok(());
        };
        let Some(vercel_plan) = vercel_plan_id_of(self.marketplace.plans, plan_id) else {
            return Ok(());
        };
        if purchase.external_plan_id.as_deref() == Some(vercel_plan.as_str()) {
            return Ok(());
        }
        let facts = MarketplacePurchaseFacts {
            external_plan_id: Some(vercel_plan),
            ..MarketplacePurchaseFacts::default()
        };
        self.marketplace
            .update_purchase(&purchase, &facts, None)
            .await?;
        let installation_id = purchase.external_customer_id.as_deref().unwrap_or_default();
        let resource = &purchase.external_subscription_id;
        if let Err(err) = self.tell_resource_changed(installation_id, resource).await {
            tracing::error!("Could not tell Vercel that resource {resource} changed. {err}");
        }
        Ok(())
    }

    /// The billing job's sweep (`deleteProjectsOfEndedResources`): every ended Vercel
    /// resource whose project is still there - its delete failed, or the process stopped -
    /// gets it deleted now.
    async fn delete_projects_of_ended_resources(
        &self,
        records: &PgService,
        deadline: &JobDeadline,
    ) -> Result<(), String> {
        let rows = sqlx::query(select_purchases!(
            r#""marketplace" = 'Vercel' AND "status" = 'Cancelled' AND "projectId" IS NOT NULL
               ORDER BY "createdAt" DESC"#
        ))
        .fetch_all(self.marketplace.pool)
        .await
        .map_err(said)?;
        let ended = purchases_of(&rows).map_err(said)?.into_iter();
        for (purchase, project_id) in
            ended.filter_map(|ended| ended.project_id.map(|id| (ended, id)))
        {
            // Past the hourly run's deadline: the next run deletes the rest.
            if deadline.has_passed() {
                return Ok(());
            }
            if let Err(err) = self.delete_project(records, purchase.id, project_id).await {
                tracing::error!(
                    "Could not delete project {project_id} of ended Vercel resource {}. {err}",
                    purchase.external_subscription_id
                );
                one_failed("projects", &err);
            }
        }
        Ok(())
    }

    /// The project of the ended resource `purchase_id` (`deleteProject`), unless it is paid for
    /// in another way by now, which nobody changes while it is deleted.
    async fn delete_project(
        &self,
        records: &PgService,
        purchase_id: Uuid,
        project_id: Uuid,
    ) -> Result<(), String> {
        let delete = async {
            let is_still_its_project: bool = sqlx::query_scalar(
                r#"SELECT EXISTS (SELECT 1 FROM "MarketplaceSubscription"
                   WHERE "_id" = $1 AND "projectId" = $2
                     AND LOWER("status") IN ('cancelled', 'canceled'))"#,
            )
            .bind(purchase_id)
            .bind(project_id)
            .fetch_one(self.marketplace.pool)
            .await
            .map_err(said)?;
            if !is_still_its_project {
                return Ok(());
            }
            self.delete_unpaid_project(records, project_id).await
        };
        one_billing_change_at_a_time(self.marketplace.semaphore, project_id, delete)
            .await
            .map_err(said)?
    }

    /// Deletes the project like one that is deleted in the Dashboard, and for that reason; the
    /// purchase then names none, also where the project was gone already.
    async fn delete_unpaid_project(
        &self,
        records: &PgService,
        project_id: Uuid,
    ) -> Result<(), String> {
        let projects = find_table("Project").ok_or(DbError::NotFound("Project".to_string()));
        let mut delete = DeleteBy::by_id(project_id, InteractionProps::root());
        delete.misc_data_props.insert(
            "deletionReason".to_string(),
            json!(DELETED_FROM_VERCEL_REASON),
        );
        let deleted = records.delete_by(projects.map_err(said)?, delete).await;
        deleted.map_err(said)?;
        sqlx::query(
            r#"UPDATE "MarketplaceSubscription" SET "projectId" = NULL, "updatedAt" = NOW()
               WHERE "projectId" = $1"#,
        )
        .bind(project_id)
        .execute(self.marketplace.pool)
        .await
        .map_err(said)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud_marketplace_adapters::CloudMarketplaceAdapters;
    use crate::marketplace::CloudMarketplaceKind;
    use crate::plan_change_notices::SubscriptionNotices;
    use axum::body::Bytes;
    use axum::http::{StatusCode, Uri};
    use axum::Router;
    use ou_cache::redis_semaphore::Semaphore;
    use ou_cache::LocalCacheBackend;
    use ou_db_pg::{PgServiceConfig, SqlxPgExecutor};
    use parking_lot::Mutex;
    use std::collections::VecDeque;
    use std::sync::Arc;

    fn plan(value: &str) -> SubscriptionPlan {
        SubscriptionPlan::from_env_value(value)
    }

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default()
    }

    fn report(start: &str, end: &str, quantity: i64, breakdown: Value) -> ReportedUsage {
        ReportedUsage {
            period_start: at(start),
            period_end: at(end),
            quantity,
            breakdown,
        }
    }

    #[test]
    fn a_plans_vercel_id_is_its_name_in_lowercase_words() {
        for (name, id) in [
            ("Growth", "growth"),
            (" Scale  Plus! ", "scale-plus"),
            ("Pro 2", "pro-2"),
            ("!!!", ""),
        ] {
            assert_eq!(
                vercel_plan_id(&plan(&format!("{name},price_m")),),
                id,
                "{name}"
            );
        }
        let plans = SubscriptionPlans::from_env([
            (
                "SUBSCRIPTION_PLAN_FREE",
                "Free,price_free,price_free_y,0,0,1,0",
            ),
            (
                "SUBSCRIPTION_PLAN_GROWTH",
                "Growth,price_growth,price_growth_y,22,220,2,14",
            ),
            (
                "SUBSCRIPTION_PLAN_ENTERPRISE",
                "Enterprise,price_ent,price_ent_y,-1,-1,4,0",
            ),
            ("SUBSCRIPTION_PLAN_NOPRICE", "Hidden,,,5,50,5,0"),
            (
                "SUBSCRIPTION_PLAN_NONAME",
                "!!!,price_bang,price_bang_y,5,50,6,0",
            ),
        ]);
        let sold: Vec<&str> = sellable_plans(&plans).map(SubscriptionPlan::name).collect();
        assert_eq!(sold, ["Free", "Growth"]);
        assert_eq!(
            find_vercel_plan(&plans, "growth").map(SubscriptionPlan::name),
            Some("Growth")
        );
        assert!(find_vercel_plan(&plans, "enterprise").is_none());
        assert_eq!(
            vercel_plan_id_of(&plans, "price_growth_y").as_deref(),
            Some("growth")
        );
        assert_eq!(vercel_plan_id_of(&plans, "price_ent"), None);
        assert_eq!(vercel_plan_id_of(&plans, "price_bang"), None);
        assert_eq!(vercel_plan_id_of(&plans, "price_unknown"), None);
    }

    #[test]
    fn each_line_is_named_and_priced_as_the_pricing_page_says() {
        let growth = plan("Growth,price_growth,price_growth_y,22,220,2,14");
        let unpriced = plan("Growth,price_growth");
        assert_eq!(format_price_in_usd(22.0), "$22");
        assert_eq!(format_price_in_usd(1.5), "$1.50");
        let named: Vec<String> = CHARGE_KINDS
            .iter()
            .map(|kind| kind.item_name(Some(&growth)))
            .collect();
        assert_eq!(
            named,
            [
                "Users (Growth plan)",
                "Active monitors",
                "Telemetry",
                "Balance top-ups"
            ]
        );
        assert_eq!(ChargeKind::Users.item_name(None), "Users");
        let details: Vec<String> = CHARGE_KINDS
            .iter()
            .map(|kind| kind.item_details(Some(&growth)))
            .collect();
        assert_eq!(
            details,
            [
                "$22 per user per month, by the hour",
                "$1 per active monitor per month, by the hour",
                "logs, traces, metrics and session replay, by the GB",
                "SMS, call and AI credit balance top-ups",
            ]
        );
        assert_eq!(
            ChargeKind::Users.item_details(Some(&unpriced)),
            "$0 per user per month, by the hour"
        );
        assert_eq!(
            ChargeKind::Users.item_details(None),
            "$0 per user per month, by the hour"
        );
    }

    #[test]
    fn the_units_billed_are_shared_out_to_what_they_were_made_of() {
        let hour = |quantity: i64, breakdown: Value| {
            report(
                "2026-11-01T00:00:00Z",
                "2026-11-01T01:00:00Z",
                quantity,
                breakdown,
            )
        };
        // Whole cents: each kind gets its own.
        let whole = hour(
            125,
            json!({ "seatsInUSD": 1.0, "activeMonitorsInUSD": 0.2, "chargesInUSD": 0.05 }),
        );
        assert_eq!(share_units(&[whole]), [100, 20, 0, 5]);
        // The cents the hours' fractions made go to the largest fractions.
        let fractions = [
            hour(
                2,
                json!({ "seatsInUSD": 0.006, "activeMonitorsInUSD": 0.004, "telemetryInUSD": 0.0001 }),
            ),
            hour(
                1,
                json!({ "seatsInUSD": 0.006, "activeMonitorsInUSD": 0.004, "telemetryInUSD": -1.0 }),
            ),
        ];
        assert_eq!(share_units(&fractions), [2, 1, 0, 0]);
        // A fraction carried in from before: to the largest charge.
        let carried = hour(
            3,
            json!({ "seatsInUSD": 0.01, "activeMonitorsInUSD": 0.005, "telemetryInUSD": "x" }),
        );
        assert_eq!(share_units(&[carried]), [2, 1, 0, 0]);
        let more = hour(
            5,
            json!({ "seatsInUSD": 0.02, "activeMonitorsInUSD": 0.01 }),
        );
        assert_eq!(share_units(&[more]), [4, 1, 0, 0]);
        // More whole cents than were billed (one carried out): taken back from the largest.
        let fewer = hour(
            2,
            json!({ "seatsInUSD": 0.02, "activeMonitorsInUSD": 0.01 }),
        );
        assert_eq!(share_units(&[fewer]), [1, 1, 0, 0]);
        // Nothing billed: nothing shared.
        assert_eq!(share_units(&[hour(-3, json!({}))]), [0, 0, 0, 0]);
        assert_eq!(share_units(&[]), [0, 0, 0, 0]);
        assert_eq!(units_to_usd(1234), "12.34");
        assert_eq!(units_to_usd(5), "0.05");
    }

    #[test]
    fn a_resource_billed_for_part_of_the_period_says_which_part() {
        let growth = plan("Growth,price_growth,price_growth_y,22,220,2,14");
        let usage = [ResourceUsage {
            resource_id: "res_1".to_string(),
            resource_name: "Shop".to_string(),
            vercel_plan_id: "growth".to_string(),
            plan: Some(growth),
            reports: vec![
                report(
                    "2026-11-03T10:00:00Z",
                    "2026-11-03T11:00:00Z",
                    100,
                    json!({ "seatsInUSD": 1.0 }),
                ),
                report("2026-11-20T10:00:00Z", "2026-11-20T11:00:00Z", 0, json!({})),
            ],
        }];
        let items = build_invoice_items(
            &usage,
            at("2026-11-01T00:00:00Z"),
            at("2026-12-01T00:00:00Z"),
        );
        assert_eq!(items.len(), 1, "no line for a kind it did not use");
        assert_eq!(items[0]["start"], json!("2026-11-03T10:00:00.000Z"));
        assert_eq!(items[0]["end"], json!("2026-11-20T11:00:00.000Z"));
        assert_eq!(items[0]["total"], json!("1.00"));
        // The whole period: neither is said.
        let items = build_invoice_items(
            &usage,
            at("2026-11-03T10:00:00Z"),
            at("2026-11-20T11:00:00Z"),
        );
        assert!(items[0].get("start").is_none() && items[0].get("end").is_none());
    }

    #[test]
    fn a_resource_on_two_plans_shows_its_latest_counts_and_all_its_telemetry() {
        let entry = |plan: &str, reports: Vec<ReportedUsage>| ResourceUsage {
            resource_id: "res_1".to_string(),
            resource_name: "Shop".to_string(),
            vercel_plan_id: plan.to_string(),
            plan: None,
            reports,
        };
        let usage = [
            entry(
                "growth",
                vec![report(
                    "2026-11-03T10:00:00Z",
                    "2026-11-03T11:00:00Z",
                    10,
                    json!({ "seats": 2, "activeMonitors": 4, "telemetryInUSD": 0.25 }),
                )],
            ),
            entry(
                "scale",
                vec![report(
                    "2026-11-03T11:00:00Z",
                    "2026-11-03T12:00:00Z",
                    10,
                    json!({ "seats": 3, "activeMonitors": 5, "telemetryInUSD": 0.5 }),
                )],
            ),
        ];
        let items = build_usage_items(&usage, at("2026-11-03T11:30:00Z"));
        let values: Vec<(&str, &Value, &Value)> = items
            .iter()
            .map(|item| {
                assert_eq!(item["resourceId"], json!("res_1"));
                (
                    item["name"].as_str().unwrap_or_default(),
                    &item["dayValue"],
                    &item["periodValue"],
                )
            })
            .collect();
        assert_eq!(
            values,
            [
                ("Users", &json!(3), &json!(3)),
                ("Active monitors", &json!(5), &json!(5)),
                ("Telemetry", &json!(0.75), &json!(0.75)),
            ]
        );
    }

    #[test]
    fn counts_and_days_are_read_as_vercel_shows_them() {
        assert_eq!(read_count(&json!({ "seats": 2.6 }), "seats"), 3);
        assert_eq!(read_count(&json!({ "seats": "2" }), "seats"), 0);
        assert!((round_to_cents(0.845) - 0.85).abs() < 1e-9);
        let moment = at("2026-12-31T23:59:59Z");
        assert_eq!(start_of_day(moment), at("2026-12-31T00:00:00Z"));
        assert_eq!(start_of_month(moment), at("2026-12-01T00:00:00Z"));
        assert_eq!(start_of_next_month(moment), at("2027-01-01T00:00:00Z"));
    }

    #[tokio::test]
    async fn no_token_is_ever_printed() -> Result<(), Box<dyn std::error::Error>> {
        let installation = VercelInstallation {
            id: Uuid::nil(),
            installation_id: "icfg_1".to_string(),
            vercel_account_id: None,
            account_name: None,
            access_token: Some("the-token".to_string()),
            status: INSTALLATION_ACTIVE.to_string(),
            delete_requested_at: None,
            invoiced_until: None,
            last_billing_error: None,
            created_at: Utc::now(),
        };
        let printed = format!("{installation:?}");
        assert!(printed.contains("icfg_1") && !printed.contains("the-token"));
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://nobody@127.0.0.1:9/none")?;
        let adapters = CloudMarketplaceAdapters::default();
        let plans = SubscriptionPlans::default();
        let semaphore = Semaphore::from_backend(None);
        let cache = LocalCacheBackend::new(1);
        let api = VercelMarketplaceApi::new(reqwest::Client::new());
        let billing = VercelBilling {
            marketplace: CloudMarketplaceBilling {
                pool: &pool,
                adapters: &adapters,
                plans: &plans,
                semaphore: &semaphore,
                cache: &cache,
                notices: &SubscriptionNotices::default(),
            },
            api: &api,
            encryption_secret: "the-secret",
            previous_encryption_secret: None,
        };
        assert!(!format!("{billing:?}").contains("the-secret"));
        Ok(())
    }

    /// What a [`VercelBilling`] is made of, owned by the test.
    struct Parts {
        pool: sqlx::PgPool,
        adapters: CloudMarketplaceAdapters,
        plans: SubscriptionPlans,
        semaphore: Semaphore,
        cache: LocalCacheBackend,
        notices: SubscriptionNotices,
        api: VercelMarketplaceApi,
    }

    impl Parts {
        fn new(pool: sqlx::PgPool, plans: SubscriptionPlans, semaphore: Semaphore) -> Self {
            Self {
                pool,
                adapters: CloudMarketplaceAdapters::default(),
                plans,
                semaphore,
                cache: LocalCacheBackend::new(8),
                notices: SubscriptionNotices::default(),
                api: VercelMarketplaceApi::new(reqwest::Client::new()),
            }
        }

        /// A database nothing answers at, at once.
        fn unreached(plans: SubscriptionPlans) -> Result<Self, sqlx::Error> {
            let pool = sqlx::postgres::PgPoolOptions::new()
                .acquire_timeout(Duration::from_millis(300))
                .connect_lazy("postgres://nobody@127.0.0.1:1/none")?;
            Ok(Self::new(pool, plans, Semaphore::in_process()))
        }

        fn billing(&self) -> VercelBilling<'_> {
            VercelBilling {
                marketplace: CloudMarketplaceBilling {
                    pool: &self.pool,
                    adapters: &self.adapters,
                    plans: &self.plans,
                    semaphore: &self.semaphore,
                    cache: &self.cache,
                    notices: &self.notices,
                },
                api: &self.api,
                encryption_secret: "secret",
                previous_encryption_secret: None,
            }
        }
    }

    fn sold() -> SubscriptionPlans {
        SubscriptionPlans::from_env([
            (
                "SUBSCRIPTION_PLAN_FREE",
                "Free,price_free,price_free_y,0,0,1,0",
            ),
            (
                "SUBSCRIPTION_PLAN_GROWTH",
                "Growth,price_growth,price_growth_y,22,220,2,14",
            ),
            (
                "SUBSCRIPTION_PLAN_SCALE",
                "Scale,price_scale,price_scale_y,49,490,3,14",
            ),
        ])
    }

    fn purchase(plan: Option<&str>, details: Option<Value>) -> MarketplacePurchase {
        MarketplacePurchase {
            id: Uuid::nil(),
            marketplace: CloudMarketplaceKind::Vercel,
            external_subscription_id: "res_1".to_string(),
            external_customer_id: Some("icfg_1".to_string()),
            external_entitlement_id: None,
            external_offer_id: None,
            external_plan_id: plan.map(str::to_string),
            quantity: None,
            usage_reporting_id: None,
            status: Some(PurchaseStatus::Active),
            external_state: None,
            project_id: None,
            linked_at: None,
            is_usage_metered: true,
            usage_reported_until: None,
            unreported_usage_in_usd: 0.0,
            details,
        }
    }

    #[tokio::test]
    async fn reports_are_grouped_by_the_plan_each_was_priced_on(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let hour = |plan_id: &str, quantity: i64| {
            report(
                "2026-11-03T10:00:00Z",
                "2026-11-03T11:00:00Z",
                quantity,
                json!({ "planId": plan_id }),
            )
        };
        let parts = Parts::unreached(sold())?;
        let billing = parts.billing();
        let named = purchase(Some("scale"), Some(json!({ "name": "Shop" })));
        let grouped = billing.group_by_plan(
            &named,
            vec![
                hour("price_growth", 5),
                hour("price_growth_y", 3),
                hour("price_retired", 2),
                hour("price_growth", 0),
            ]
            .into_iter(),
        );
        let plans: Vec<(&str, usize, Option<&str>)> = grouped
            .iter()
            .map(|entry| {
                assert_eq!(entry.resource_name, "Shop");
                (
                    entry.vercel_plan_id.as_str(),
                    entry.reports.len(),
                    entry.plan.as_ref().map(SubscriptionPlan::name),
                )
            })
            .collect();
        assert_eq!(
            plans,
            [("growth", 2, Some("Growth")), ("scale", 1, Some("Scale"))]
        );
        // No plan the report or the purchase names: the cheapest sold, or `free`.
        let unnamed = purchase(None, None);
        let grouped = billing.group_by_plan(&unnamed, vec![hour("price_retired", 1)].into_iter());
        assert_eq!(grouped[0].vercel_plan_id, "free");
        assert_eq!(grouped[0].resource_name, "OneUptime");
        let none_sold = Parts::unreached(SubscriptionPlans::default())?;
        let grouped = none_sold
            .billing()
            .group_by_plan(&unnamed, vec![hour("price_retired", 1)].into_iter());
        assert_eq!(grouped[0].vercel_plan_id, "free");
        assert_eq!(grouped[0].plan, None);
        Ok(())
    }

    #[tokio::test]
    async fn installation_row_reader_handles_nullable_columns_and_errors_without_panicking(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let id = Uuid::new_v4();
        let inst_id = format!("icfg_null_{}", id.simple());
        sqlx::query(
            r#"INSERT INTO "VercelMarketplaceInstallation" (
                   "_id", "version", "installationId", "status",
                   "vercelAccountId", "accountName", "accessToken",
                   "deleteRequestedAt", "invoicedUntil", "lastBillingError"
               ) VALUES ($1, 1, $2, 'Active', NULL, NULL, NULL, NULL, NULL, NULL)"#,
        )
        .bind(id)
        .bind(&inst_id)
        .execute(&pool)
        .await?;

        let row = sqlx::query(select_installations!(r#""_id" = $1"#))
            .bind(id)
            .fetch_one(&pool)
            .await?;
        let parsed = installation_of(&row)?;
        assert_eq!(parsed.id, id);
        assert_eq!(parsed.installation_id, inst_id);
        assert!(parsed.vercel_account_id.is_none());
        assert!(parsed.account_name.is_none());
        assert!(parsed.access_token.is_none());
        assert!(parsed.delete_requested_at.is_none());
        assert!(parsed.invoiced_until.is_none());
        assert!(parsed.last_billing_error.is_none());

        let bad_row = sqlx::query(r#"SELECT 1 AS "wrong""#)
            .fetch_one(&pool)
            .await?;
        assert!(installation_of(&bad_row).is_err());
        Ok(())
    }

    #[tokio::test]
    async fn uninstall_within_two_hours_of_month_start_never_double_bills_prior_month(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let seen: Arc<Mutex<Vec<(String, Value)>>> = Arc::new(Mutex::new(Vec::new()));
        let answers: Arc<Mutex<VecDeque<(u16, String)>>> = Arc::new(Mutex::new(VecDeque::new()));
        let seen_srv = Arc::clone(&seen);
        let answers_srv = Arc::clone(&answers);
        let app = Router::new().fallback(move |uri: Uri, body: Bytes| {
            let seen_srv = Arc::clone(&seen_srv);
            let answers_srv = Arc::clone(&answers_srv);
            async move {
                let parsed = serde_json::from_slice(&body).unwrap_or(Value::Null);
                seen_srv.lock().push((uri.to_string(), parsed));
                let (status, resp) = answers_srv
                    .lock()
                    .pop_front()
                    .unwrap_or((200, "{}".to_string()));
                (StatusCode::from_u16(status).unwrap_or(StatusCode::OK), resp)
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let origin = format!("http://{}", listener.local_addr()?);
        let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async move {
                    let _ = shutdown_rx.await;
                })
                .await;
        });

        let inst_id = "icfg_month_edge";
        let inst_uuid = Uuid::new_v4();
        let token = ou_crypto::encrypt("vercel-token", "secret");
        let created_at = at("2026-01-10T00:00:00Z");
        let uninstall_at = at("2026-02-01T00:30:00Z");
        let retry_at = at("2026-02-01T02:15:00Z");

        sqlx::query(
            r#"INSERT INTO "VercelMarketplaceInstallation" (
                   "_id", "version", "installationId", "status", "accessToken",
                   "deleteRequestedAt", "invoicedUntil", "createdAt"
               ) VALUES ($1, 1, $2, 'DeletePending', $3, $4, NULL, $5)"#,
        )
        .bind(inst_uuid)
        .bind(inst_id)
        .bind(&token)
        .bind(uninstall_at)
        .bind(created_at)
        .execute(&pool)
        .await?;

        let sub_id = Uuid::new_v4();
        let project_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" (_id, version, name, slug) VALUES ($1, 1, 'Edge', $2)"#,
        )
        .bind(project_id)
        .bind(format!("edge-{project_id}"))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "MarketplaceSubscription" (
                   _id, version, marketplace, "externalSubscriptionId", "externalCustomerId",
                   "externalPlanId", status, "projectId", "isUsageMetered", details
               ) VALUES ($1, 1, 'Vercel', 'res_1', $2, 'growth', 'Cancelled', NULL, true, $3)"#,
        )
        .bind(sub_id)
        .bind(inst_id)
        .bind(json!({ "name": "Shop" }))
        .execute(&pool)
        .await?;

        for (start, end, units, usd) in [
            (
                at("2026-01-20T10:00:00Z"),
                at("2026-01-20T11:00:00Z"),
                500_i32,
                5.0,
            ),
            (
                at("2026-02-01T00:00:00Z"),
                at("2026-02-01T00:30:00Z"),
                100_i32,
                1.0,
            ),
        ] {
            sqlx::query(
                r#"INSERT INTO "MarketplaceUsageReport" (
                       _id, version, "marketplaceSubscriptionId", "projectId", marketplace,
                       "periodStart", "periodEnd", quantity, breakdown, status, attempts,
                       "reportedAt", "createdByActorType"
                   ) VALUES ($1, 1, $2, $3, 'Vercel', $4, $5, $6, $7, 'Reported', 1, NOW(), 'System')"#,
            )
            .bind(Uuid::new_v4())
            .bind(sub_id)
            .bind(project_id)
            .bind(start)
            .bind(end)
            .bind(units)
            .bind(json!({ "units": units, "planId": "price_growth", "seatsInUSD": usd }))
            .execute(&pool)
            .await?;
        }

        let mut parts = Parts::new(pool.clone(), sold(), Semaphore::in_process());
        parts.api = VercelMarketplaceApi::new(reqwest::Client::new()).with_base_url(&origin);
        let billing = parts.billing();
        let records = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::without_key(),
        );

        // Regular hourly billing at 00:30Z still honours INVOICE_DELAY_IN_HOURS (2h) and waits.
        let mut hourly = billing
            .find_installation(inst_id)
            .await?
            .ok_or("installation")?;
        billing
            .send_due_invoices(&mut hourly, uninstall_at, INVOICE_DELAY_IN_HOURS)
            .await?;
        assert!(seen.lock().is_empty());
        assert_eq!(hourly.invoiced_until, None);

        // Uninstall attempt 1 at 2026-02-01T00:30Z: simulate transient 503 after Vercel sees the
        // request so invoicedUntil is not saved yet.
        answers.lock().push_back((503, "try again".to_string()));
        let first = billing
            .find_installation(inst_id)
            .await?
            .ok_or("installation")?;
        assert!(billing
            .finish_deletion_locked_at(&records, first, || uninstall_at)
            .await
            .is_err());

        let attempt_one: Vec<(String, Value)> = seen.lock().drain(..).collect();
        assert_eq!(attempt_one.len(), 1);
        assert_eq!(
            attempt_one[0].0,
            format!("/v1/installations/{inst_id}/billing/invoices")
        );
        assert_eq!(
            attempt_one[0].1["externalId"],
            json!(format!("oneuptime-{inst_id}-2026-01"))
        );
        assert!(attempt_one[0].1.get("final").is_none());
        assert_eq!(
            attempt_one[0].1["period"],
            json!({
                "start": "2026-01-10T00:00:00.000Z",
                "end": "2026-02-01T00:00:00.000Z",
            })
        );
        assert_eq!(attempt_one[0].1["items"][0]["total"], json!("5.00"));

        // Retry at 2026-02-01T02:15Z (after the 2-hour delay): January is retried with the exact
        // same externalId (409 duplicate deduplicated by Vercel), then only February goes on
        // `-final`, and billing finalizes.
        answers.lock().push_back((409, "{}".to_string()));
        answers
            .lock()
            .push_back((200, json!({ "invoiceId": "inv_feb" }).to_string()));
        answers.lock().push_back((200, "{}".to_string()));
        let second = billing
            .find_installation(inst_id)
            .await?
            .ok_or("installation")?;
        assert_eq!(second.invoiced_until, None);
        billing
            .finish_deletion_locked_at(&records, second, || retry_at)
            .await?;

        let attempt_two: Vec<(String, Value)> = seen.lock().drain(..).collect();
        assert_eq!(attempt_two.len(), 3);
        assert_eq!(
            attempt_two[0].1["externalId"], attempt_one[0].1["externalId"],
            "January retry must use the identical externalId"
        );
        assert_eq!(attempt_two[0].1["items"][0]["total"], json!("5.00"));
        assert_eq!(
            attempt_two[1].1["externalId"],
            json!(format!("oneuptime-{inst_id}-final"))
        );
        assert_eq!(attempt_two[1].1["final"], json!(true));
        assert_eq!(
            attempt_two[1].1["period"],
            json!({
                "start": "2026-02-01T00:00:00.000Z",
                "end": "2026-02-01T02:15:00.000Z",
            })
        );
        assert_eq!(attempt_two[1].1["items"][0]["total"], json!("1.00"));
        assert_eq!(
            attempt_two[2].0,
            format!("/v1/installations/{inst_id}/billing/finalize")
        );

        let done = billing
            .find_installation(inst_id)
            .await?
            .ok_or("installation")?;
        assert_eq!(done.status, INSTALLATION_DELETED);
        assert_eq!(done.invoiced_until, Some(retry_at));
        let _ = shutdown_tx.send(());
        let _ = server.await;
        Ok(())
    }
}
