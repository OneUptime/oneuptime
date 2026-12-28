//! Every commitment of an AWS, Azure or Google Cloud connection, kept as `CloudCommitment`
//! rows so commitment alerts (`cloud_budgets::commitments`) can judge expiry and under-use
//! against them (Node's `AwsCommitmentInventory.ts`, `AzureCommitmentInventory.ts`,
//! `GcpCommitmentInventory.ts`, and `CloudCommitmentWriter.ts`).
//!
//! - **AWS**: Cost Explorer's `GetSavingsPlansUtilizationDetails` and `GetReservationUtilization`
//!   (grouped by `SUBSCRIPTION_ID` across EC2, RDS, ElastiCache, OpenSearch and Redshift) over
//!   the last 30 full days and — only for what the 30-day read found — the last 7 days, plus
//!   optional `savingsplans:DescribeSavingsPlans` for queued/pending plans and exact terms.
//! - **Azure**: tenant-level `Microsoft.Capacity/reservations` and
//!   `Microsoft.BillingBenefits/savingsPlans` (api-version `2022-11-01`). Each list says which
//!   role it needs if refused while the other is still read.
//! - **Google Cloud**: each project's `compute.googleapis.com/Commitment` assets from Cloud
//!   Asset Inventory (read with the Cloud Asset Viewer role the connection already holds).
//! - **Writer**: keeps `CloudCommitment` rows in step (never touching `alertState`), removes
//!   commitments no longer listed only when the list was complete among accounts read in full,
//!   and resolves the alerts that those had open.

pub(super) use super::aws::{partition, post_rest_to, send_json, JsonCall};
pub(super) use super::commitments::{
    aws_commitment_window, AwsCommitmentCall, KIND_COMMITTED_USE_DISCOUNTS, KIND_RESERVATIONS,
    KIND_SAVINGS_PLANS,
};
pub(super) use super::gcp::{sign_in, Key};
pub(super) use super::records::{CostState, ReadBudget, ReadError, CLOUD_COST_DEFAULT_CURRENCY};
pub(super) use super::savings::{array, object, read_payment_option, read_term_months, text};
use crate::cloud_budgets::alerts::{write_and_resolve, OverAlert};
use crate::cloud_budgets::commitments::Resolution;
pub(super) use crate::cloud_budgets::commitments::{CommitmentAlertState, CommitmentState};
pub(super) use crate::cloud_budgets::costs::add_days;
pub(super) use crate::cloud_budgets::words::round_cost;
pub(super) use crate::cloud_reads::azure_inventory::{is_budget_spent, Arm};
pub(super) use crate::cloud_reads::gcp_inventory::list_assets_of_type;
pub(super) use crate::cloud_savings::aws::error_code;
pub(super) use crate::cloud_savings::azure::explain_expired_secret;
pub(super) use crate::cloud_savings::cloud::{
    js_string, number_json, CloudError, ConnectionSettings, FailureKind, NO_BREAK_SPACE,
};
pub(super) use crate::cloud_savings::clouds::Clouds;
pub(super) use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
pub(super) use ou_model_hooks::js;
use ou_workers::ExecutorDeps;
pub(super) use serde_json::{json, Map, Value};
pub(super) use sqlx::{PgPool, Row};
pub(super) use std::collections::{HashMap, HashSet};
pub(super) use std::future::Future;
pub(super) use uuid::Uuid;

mod aws;
mod azure_gcp;
#[cfg(test)]
mod tests;

pub use aws::*;
pub use azure_gcp::*;

const COLUMN_LONG_TEXT: usize = 500;
const COLUMN_SHORT_TEXT: usize = 100;
const BUDGET_SPENT_MESSAGE: &str =
    "The read reached its limit before every commitment was listed: they are listed again tomorrow.";

// ---------------------------------------------------------------------------------------------
// Shared types (`CloudCommitmentInventory.ts`, `CloudConnectorTypes.ts`)
// ---------------------------------------------------------------------------------------------

/// Who a commitment applies to (`CloudCommitmentScope`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommitmentScope {
    /// Every account of an organization or billing scope.
    Shared,
    /// One account, subscription, or project.
    Account,
    /// One Azure resource group.
    ResourceGroup,
    /// One Azure management group.
    ManagementGroup,
}

impl CommitmentScope {
    /// As stored in `CloudCommitment.scope`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Shared => "shared",
            Self::Account => "account",
            Self::ResourceGroup => "resource-group",
            Self::ManagementGroup => "management-group",
        }
    }
}

/// One commitment's cost and usage figures over its window (`CloudCommitmentFigures`).
#[derive(Debug, Clone, PartialEq)]
pub struct CommitmentFigures {
    /// Days in the main window (30).
    pub days: i64,
    /// What the commitment cost over the window.
    pub commitment_cost: Option<f64>,
    /// What of that paid for usage.
    pub used_cost: Option<f64>,
    /// What of that went unused.
    pub unused_cost: Option<f64>,
    /// What the covered usage would have cost on demand.
    pub covered_on_demand_cost: Option<f64>,
    /// Net savings over the window.
    pub net_savings: Option<f64>,
    /// What the commitment cost over the last 7 days.
    pub week_commitment_cost: Option<f64>,
    /// What of the last 7 days went unused.
    pub week_unused_cost: Option<f64>,
}

impl CommitmentFigures {
    /// As stored in `CloudCommitment.figures`.
    pub fn to_json(&self) -> Value {
        let optional = |value: Option<f64>| {
            value
                .filter(|number| number.is_finite())
                .map_or(Value::Null, js::number_value)
        };
        json!({
            "days": self.days,
            "commitmentCost": optional(self.commitment_cost),
            "usedCost": optional(self.used_cost),
            "unusedCost": optional(self.unused_cost),
            "coveredOnDemandCost": optional(self.covered_on_demand_cost),
            "netSavings": optional(self.net_savings),
            "weekCommitmentCost": optional(self.week_commitment_cost),
            "weekUnusedCost": optional(self.week_unused_cost),
        })
    }
}

/// One commitment read from a cloud (`CloudCommitmentRecord`).
#[derive(Debug, Clone, PartialEq)]
pub struct CommitmentRecord {
    /// Account, subscription, or project ID in the cloud.
    pub account_id: String,
    /// Stable ID in the cloud (ARN, service/subscriptionId, ARM ID, selfLink).
    pub commitment_id: String,
    /// `savings-plans`, `reservations`, or `committed-use-discounts`.
    pub kind: &'static str,
    /// Display name.
    pub name: String,
    /// Offering / product type.
    pub commitment_type: String,
    /// What resources it covers, as people read it.
    pub covers: String,
    /// Region, or empty when global/shared.
    pub region: String,
    /// Scope of application.
    pub scope: Option<CommitmentScope>,
    /// Named scope target (subscription, resource group, management group).
    pub applies_to: String,
    /// Term length in months.
    pub term_months: Option<i32>,
    /// `all-upfront`, `partial-upfront`, `no-upfront`.
    pub payment_option: Option<&'static str>,
    /// Start timestamp.
    pub starts_at: Option<DateTime<Utc>>,
    /// End timestamp.
    pub ends_at: Option<DateTime<Utc>>,
    /// Lifecycle state.
    pub state: CommitmentState,
    /// Whether the cloud will auto-renew it.
    pub is_auto_renew: Option<bool>,
    /// Hourly commitment amount (Savings Plans).
    pub hourly_commitment: Option<f64>,
    /// Quantity of instances/nodes/vCPUs.
    pub quantity: Option<f64>,
    /// Upfront payment amount.
    pub upfront_cost: Option<f64>,
    /// Recurring hourly payment amount.
    pub recurring_hourly_cost: Option<f64>,
    /// Currency code.
    pub currency: String,
    /// 30-day utilization percentage.
    pub utilization_percent: Option<f64>,
    /// 7-day utilization percentage (used by under-use alerts).
    pub week_utilization_percent: Option<f64>,
    /// Detailed window figures.
    pub figures: Option<CommitmentFigures>,
    /// Cloud service name (AWS reservations).
    pub service: String,
}

/// Outcome of listing a connection's commitments (`CloudCommitmentInventoryRead`).
#[derive(Debug, Clone, PartialEq)]
pub struct CommitmentInventoryRead {
    /// Every commitment read.
    pub records: Vec<CommitmentRecord>,
    /// Whether every list completed without hitting a page limit or failing.
    pub complete: bool,
    /// Reading, not-allowed, or failed.
    pub state: CostState,
    /// Warning or failure explanation, when any.
    pub message: Option<String>,
}

/// Outcome of syncing `CloudCommitment` rows (`CloudCommitmentWriteResult`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommitmentWriteResult {
    /// Rows created.
    pub created: usize,
    /// Rows updated.
    pub updated: usize,
    /// Gone rows removed.
    pub removed: usize,
    /// Records skipped because neither their account nor a fallback row exists.
    pub without_account: usize,
}

fn format_js_number(number: f64) -> String {
    js_string(&number_json(number))
}

fn read_optional_amount(value: Option<&Value>) -> Option<f64> {
    match value {
        None | Some(Value::Null) => None,
        Some(Value::Number(number)) => number.as_f64().filter(|number| number.is_finite()),
        Some(Value::String(raw)) => read_optional_amount_str(raw),
        Some(other) => {
            let s = text(Some(other));
            read_optional_amount_str(&s)
        }
    }
}

fn read_optional_amount_str(raw: &str) -> Option<f64> {
    let trimmed = js::trim(raw);
    if trimmed.is_empty() {
        return None;
    }
    let parsed = js::string_to_number(trimmed);
    parsed.is_finite().then_some(parsed)
}

fn read_optional_number(value: Option<&Value>) -> Option<f64> {
    match value {
        None | Some(Value::Null) => None,
        Some(Value::String(raw)) if raw.is_empty() => None,
        Some(other) => {
            let number = js::to_number(other);
            number.is_finite().then_some(number)
        }
    }
}

fn read_date_str(raw: &str) -> Option<DateTime<Utc>> {
    let trimmed = js::trim(raw);
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Some(dt.with_timezone(&Utc));
    }
    if let Ok(naive) = NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%dT%H:%M:%S%.f") {
        return Some(naive.and_utc());
    }
    if let Ok(date) = NaiveDate::parse_from_str(trimmed, "%Y-%m-%d") {
        return date.and_hms_opt(0, 0, 0).map(|naive| naive.and_utc());
    }
    None
}

fn read_date(value: Option<&Value>) -> Option<DateTime<Utc>> {
    read_date_str(&text(value))
}

fn term_months_from_value(value: Option<&Value>) -> Option<i32> {
    read_term_months(value)
        .filter(|months| months.is_finite())
        .map(|months| js::round(months) as i32)
}

fn clamp_raw(value: &str, max: usize) -> String {
    js::slice(value, max).to_string()
}

// ---------------------------------------------------------------------------------------------
// Postgres writer (`CloudCommitmentWriter.ts`)
// ---------------------------------------------------------------------------------------------

struct ExistingCommitment {
    id: Uuid,
    commitment_id: String,
    cloud_account_id: Uuid,
    alert_state: Option<Value>,
}

struct CommitmentFields {
    cloud_account_id: Uuid,
    kind: &'static str,
    name: String,
    commitment_type: String,
    covers: String,
    region: String,
    scope: Option<&'static str>,
    applies_to: String,
    term_months: Option<i32>,
    payment_option: Option<&'static str>,
    starts_at: Option<DateTime<Utc>>,
    ends_at: Option<DateTime<Utc>>,
    state: &'static str,
    is_auto_renew: Option<bool>,
    hourly_commitment: Option<f64>,
    quantity: Option<f64>,
    upfront_cost: Option<f64>,
    recurring_hourly_cost: Option<f64>,
    currency: String,
    utilization_percent: Option<f64>,
    week_utilization_percent: Option<f64>,
    figures: Option<Value>,
}

fn finite_or_none(value: Option<f64>) -> Option<f64> {
    value.filter(|number| number.is_finite())
}

fn to_fields(record: &CommitmentRecord, cloud_account_id: Uuid) -> CommitmentFields {
    let name = {
        let clamped = clamp_raw(&record.name, COLUMN_LONG_TEXT);
        if clamped.is_empty() {
            clamp_raw(&record.commitment_id, COLUMN_LONG_TEXT)
        } else {
            clamped
        }
    };
    let currency = if record.currency.is_empty() {
        CLOUD_COST_DEFAULT_CURRENCY
    } else {
        record.currency.as_str()
    };
    CommitmentFields {
        cloud_account_id,
        kind: record.kind,
        name,
        commitment_type: clamp_raw(&record.commitment_type, COLUMN_LONG_TEXT),
        covers: clamp_raw(&record.covers, COLUMN_LONG_TEXT),
        region: clamp_raw(&record.region, COLUMN_SHORT_TEXT),
        scope: record.scope.map(CommitmentScope::as_str),
        applies_to: clamp_raw(&record.applies_to, COLUMN_LONG_TEXT),
        term_months: record.term_months,
        payment_option: record.payment_option,
        starts_at: record.starts_at,
        ends_at: record.ends_at,
        state: record.state.as_str(),
        is_auto_renew: record.is_auto_renew,
        hourly_commitment: finite_or_none(record.hourly_commitment),
        quantity: finite_or_none(record.quantity),
        upfront_cost: finite_or_none(record.upfront_cost),
        recurring_hourly_cost: finite_or_none(record.recurring_hourly_cost),
        currency: clamp_raw(currency, COLUMN_SHORT_TEXT),
        utilization_percent: finite_or_none(record.utilization_percent).map(round_cost),
        week_utilization_percent: finite_or_none(record.week_utilization_percent).map(round_cost),
        figures: record.figures.as_ref().map(CommitmentFigures::to_json),
    }
}

async fn update_commitment_row(
    pool: &PgPool,
    id: Uuid,
    fields: &CommitmentFields,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    // Never touch `alertState` (owned by `CommitmentEvaluator`), and explicitly overwrite every
    // other column (including NULLs) so figures no longer read are not kept stale.
    sqlx::query(
        r#"UPDATE "CloudCommitment"
           SET "cloudAccountId" = $2, "kind" = $3, "name" = $4, "commitmentType" = $5,
               "covers" = $6, "region" = $7, "scope" = $8, "appliesTo" = $9,
               "termMonths" = $10, "paymentOption" = $11, "startsAt" = $12, "endsAt" = $13,
               "state" = $14, "isAutoRenew" = $15,
               "hourlyCommitment" = $16::float8::numeric,
               "quantity" = $17::float8::numeric,
               "upfrontCost" = $18::float8::numeric,
               "recurringHourlyCost" = $19::float8::numeric,
               "currency" = $20,
               "utilizationPercent" = $21::float8::numeric,
               "weekUtilizationPercent" = $22::float8::numeric,
               "figures" = $23, "lastSeenAt" = $24,
               "version" = "version" + 1, "updatedAt" = $24
           WHERE "_id" = $1"#,
    )
    .bind(id)
    .bind(fields.cloud_account_id)
    .bind(fields.kind)
    .bind(&fields.name)
    .bind(&fields.commitment_type)
    .bind(&fields.covers)
    .bind(&fields.region)
    .bind(fields.scope)
    .bind(&fields.applies_to)
    .bind(fields.term_months)
    .bind(fields.payment_option)
    .bind(fields.starts_at)
    .bind(fields.ends_at)
    .bind(fields.state)
    .bind(fields.is_auto_renew)
    .bind(fields.hourly_commitment)
    .bind(fields.quantity)
    .bind(fields.upfront_cost)
    .bind(fields.recurring_hourly_cost)
    .bind(&fields.currency)
    .bind(fields.utilization_percent)
    .bind(fields.week_utilization_percent)
    .bind(fields.figures.as_ref())
    .bind(now)
    .execute(pool)
    .await?;
    Ok(())
}

async fn insert_commitment_row(
    pool: &PgPool,
    project_id: Uuid,
    provider: &str,
    commitment_id: &str,
    fields: &CommitmentFields,
    now: DateTime<Utc>,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudCommitment"
             ("_id", "createdAt", "updatedAt", "version", "projectId", "provider",
              "commitmentId", "cloudAccountId", "kind", "name", "commitmentType", "covers",
              "region", "scope", "appliesTo", "termMonths", "paymentOption", "startsAt",
              "endsAt", "state", "isAutoRenew", "hourlyCommitment", "quantity", "upfrontCost",
              "recurringHourlyCost", "currency", "utilizationPercent", "weekUtilizationPercent",
              "figures", "lastSeenAt", "createdByActorType")
           VALUES ($1, $2, $2, 1, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16,
                   $17, $18, $19, $20::float8::numeric, $21::float8::numeric,
                   $22::float8::numeric, $23::float8::numeric, $24, $25::float8::numeric,
                   $26::float8::numeric, $27, $2, 'System')"#,
    )
    .bind(id)
    .bind(now)
    .bind(project_id)
    .bind(provider)
    .bind(commitment_id)
    .bind(fields.cloud_account_id)
    .bind(fields.kind)
    .bind(&fields.name)
    .bind(&fields.commitment_type)
    .bind(&fields.covers)
    .bind(&fields.region)
    .bind(fields.scope)
    .bind(&fields.applies_to)
    .bind(fields.term_months)
    .bind(fields.payment_option)
    .bind(fields.starts_at)
    .bind(fields.ends_at)
    .bind(fields.state)
    .bind(fields.is_auto_renew)
    .bind(fields.hourly_commitment)
    .bind(fields.quantity)
    .bind(fields.upfront_cost)
    .bind(fields.recurring_hourly_cost)
    .bind(&fields.currency)
    .bind(fields.utilization_percent)
    .bind(fields.week_utilization_percent)
    .bind(fields.figures.as_ref())
    .execute(pool)
    .await?;
    Ok(id)
}

/// `CloudCommitmentWriter.write`: keeps a project's `CloudCommitment` rows in step with one
/// read's inventory, preserving `alertState` and removing gone commitments, whose open alerts are
/// resolved, only when the list completed across covered accounts.
#[allow(clippy::too_many_arguments)]
pub async fn write_commitments(
    deps: &ExecutorDeps,
    project_id: Uuid,
    provider: &str,
    inventory: &CommitmentInventoryRead,
    account_rows: &HashMap<String, Uuid>,
    accounts_read: &HashSet<String>,
    fallback_account_id: Option<&str>,
    now: DateTime<Utc>,
) -> Result<CommitmentWriteResult, sqlx::Error> {
    let pool = &deps.pool;
    let mut result = CommitmentWriteResult::default();
    let fallback_row = fallback_account_id
        .map(|id| js::trim(id).to_lowercase())
        .and_then(|key| account_rows.get(&key).copied());
    let covered_rows: HashSet<Uuid> = accounts_read
        .iter()
        .filter_map(|account_id| account_rows.get(account_id).copied())
        .collect();

    let rows = sqlx::query(
        r#"SELECT "_id", "commitmentId", "cloudAccountId", "alertState"
           FROM "CloudCommitment"
           WHERE "projectId" = $1 AND "provider" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(provider)
    .fetch_all(pool)
    .await?;

    let mut existing: Vec<ExistingCommitment> = Vec::with_capacity(rows.len());
    let mut existing_by_id: HashMap<String, Uuid> = HashMap::with_capacity(rows.len());
    for row in rows {
        let id: Uuid = row.try_get("_id")?;
        let commitment_id: String = row.try_get("commitmentId")?;
        let cloud_account_id: Uuid = row.try_get("cloudAccountId")?;
        let alert_state: Option<Value> = row.try_get("alertState")?;
        if !commitment_id.is_empty() {
            existing_by_id.insert(commitment_id.clone(), id);
        }
        existing.push(ExistingCommitment {
            id,
            commitment_id,
            cloud_account_id,
            alert_state,
        });
    }

    let mut seen: HashSet<String> = HashSet::new();
    for record in &inventory.records {
        let commitment_id = clamp_raw(&record.commitment_id, COLUMN_LONG_TEXT);
        if commitment_id.is_empty() {
            continue;
        }
        let cloud_account_id = account_rows
            .get(&js::trim(&record.account_id).to_lowercase())
            .copied()
            .or(fallback_row);
        let Some(cloud_account_id) = cloud_account_id else {
            result.without_account += 1;
            continue;
        };
        seen.insert(commitment_id.clone());
        let fields = to_fields(record, cloud_account_id);
        let written = match existing_by_id.get(&commitment_id).copied() {
            Some(id) => update_commitment_row(pool, id, &fields, now)
                .await
                .map(|()| result.updated += 1),
            None => insert_commitment_row(pool, project_id, provider, &commitment_id, &fields, now)
                .await
                .map(|id| {
                    existing_by_id.insert(commitment_id.clone(), id);
                    result.created += 1;
                }),
        };
        if let Err(error) = written {
            tracing::error!("Cloud commitments: {commitment_id} could not be kept: {error}");
        }
    }

    // What the cloud no longer lists, among the accounts read in full.
    if inventory.complete && !covered_rows.is_empty() {
        let mut gone_ids: Vec<Uuid> = Vec::new();
        let mut over: Vec<OverAlert> = Vec::new();
        for row in &existing {
            if !row.commitment_id.is_empty()
                && !seen.contains(&row.commitment_id)
                && covered_rows.contains(&row.cloud_account_id)
            {
                let state = CommitmentAlertState::read(row.alert_state.as_ref());
                let named = [state.expiry_alert_id, state.under_use_alert_id];
                let named = named.iter().flatten();
                over.extend(named.filter_map(|id| Resolution::Gone.ends(project_id, id)));
                gone_ids.push(row.id);
            }
        }
        if !gone_ids.is_empty() {
            let delete = sqlx::query(r#"DELETE FROM "CloudCommitment" WHERE "_id" = ANY($1)"#)
                .bind(&gone_ids);
            write_and_resolve(deps, delete, &over).await?;
            result.removed = gone_ids.len();
        }
    }

    Ok(result)
}

#[cfg(test)]
mod read_date_coverage_tests {
    use super::*;

    #[test]
    fn read_date_str_parses_rfc3339_naive_datetime_date_only_and_rejects_invalid() {
        assert!(read_date_str("2026-12-01T10:20:30Z").is_some());
        assert!(read_date_str("2026-12-01T10:20:30.500").is_some());
        assert!(read_date_str("2026-12-01").is_some());
        assert!(read_date_str("   ").is_none());
        assert!(read_date_str("not-a-date").is_none());
    }
}
