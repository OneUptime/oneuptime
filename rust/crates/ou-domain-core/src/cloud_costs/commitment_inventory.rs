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
//!   and returns orphaned alert IDs so the commitment evaluator resolves them as gone.

use super::aws::{partition, post_rest_to, send_json, JsonCall};
use super::commitments::{
    aws_commitment_window, AwsCommitmentCall, KIND_COMMITTED_USE_DISCOUNTS, KIND_RESERVATIONS,
    KIND_SAVINGS_PLANS,
};
use super::gcp::{sign_in, Key};
use super::records::{CostState, ReadBudget, ReadError, CLOUD_COST_DEFAULT_CURRENCY};
use super::savings::{array, object, read_payment_option, read_term_months, text};
use crate::cloud_budgets::commitments::{CommitmentAlertState, CommitmentState};
use crate::cloud_budgets::costs::add_days;
use crate::cloud_budgets::words::round_cost;
use crate::cloud_reads::azure_inventory::{is_budget_spent, Arm};
use crate::cloud_reads::gcp_inventory::list_assets_of_type;
use crate::cloud_savings::aws::error_code;
use crate::cloud_savings::azure::explain_expired_secret;
use crate::cloud_savings::cloud::{
    js_string, number_json, CloudError, ConnectionSettings, FailureKind, NO_BREAK_SPACE,
};
use crate::cloud_savings::clouds::Clouds;
use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use ou_model_hooks::js;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use uuid::Uuid;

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
    /// Open alert IDs left behind by removed commitments, handed to `resolve_gone`.
    pub orphaned_alert_ids: Vec<String>,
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
// AWS (`Aws/AwsCommitmentInventory.ts`)
// ---------------------------------------------------------------------------------------------

const AWS_PROVIDER_TITLE: &str = "AWS";
const SAVINGS_PLANS_DETAILS_TARGET: &str =
    "AWSInsightsIndexService.GetSavingsPlansUtilizationDetails";
const RESERVATION_UTILIZATION_TARGET: &str = "AWSInsightsIndexService.GetReservationUtilization";

/// Services whose reservations are listed (`AWS_RESERVATION_INVENTORY_SERVICES`).
pub const AWS_RESERVATION_INVENTORY_SERVICES: [&str; 5] = [
    "Amazon Elastic Compute Cloud - Compute",
    "Amazon Relational Database Service",
    "Amazon ElastiCache",
    "Amazon OpenSearch Service",
    "Amazon Redshift",
];

/// Pages of one list at most (`AWS_COMMITMENT_INVENTORY_MAX_PAGES`).
pub const AWS_COMMITMENT_INVENTORY_MAX_PAGES: usize = 10;

/// Days the under-use alert judges (`AWS_COMMITMENT_WEEK_DAYS`).
pub const AWS_COMMITMENT_WEEK_DAYS: i64 = 7;

/// IAM actions the inventory is read with (`AWS_COMMITMENT_INVENTORY_ACTIONS`).
pub const AWS_COMMITMENT_INVENTORY_ACTIONS: [&str; 3] = [
    "ce:GetSavingsPlansUtilizationDetails",
    "ce:GetReservationUtilization",
    "savingsplans:DescribeSavingsPlans",
];

/// States requested from `savingsplans:DescribeSavingsPlans`.
pub const AWS_DESCRIBED_SAVINGS_PLAN_STATES: [&str; 3] = ["active", "queued", "payment-pending"];

/// One Savings Plan's utilization detail (`AwsSavingsPlanDetail`).
#[derive(Debug, Clone, PartialEq)]
pub struct AwsSavingsPlanDetail {
    /// Savings Plan ARN.
    pub arn: String,
    /// Cost Explorer attributes map.
    pub attributes: Map<String, Value>,
    /// Utilization figures.
    pub utilization: Map<String, Value>,
    /// Savings figures.
    pub savings: Map<String, Value>,
    /// Amortized commitment figures.
    pub amortized: Map<String, Value>,
}

/// One reservation's utilization group (`AwsReservationDetail`).
#[derive(Debug, Clone, PartialEq)]
pub struct AwsReservationDetail {
    /// Subscription ID.
    pub subscription_id: String,
    /// Cost Explorer service name.
    pub service: String,
    /// Cost Explorer attributes map.
    pub attributes: Map<String, Value>,
    /// Utilization figures.
    pub utilization: Map<String, Value>,
}

/// One Savings Plan as `savingsplans:DescribeSavingsPlans` describes it.
#[derive(Debug, Clone, PartialEq)]
pub struct AwsDescribedSavingsPlan {
    /// Savings Plan ARN.
    pub arn: String,
    /// Savings Plan ID.
    pub id: String,
    /// State (`active`, `queued`, `payment-pending`, ...).
    pub state: String,
    /// Start timestamp string.
    pub start: String,
    /// End timestamp string.
    pub end: String,
    /// Hourly commitment.
    pub commitment: Option<f64>,
    /// Upfront payment amount.
    pub upfront_payment_amount: Option<f64>,
    /// Recurring hourly payment amount.
    pub recurring_payment_amount: Option<f64>,
    /// Payment option string.
    pub payment_option: String,
    /// Term duration in seconds.
    pub term_duration_in_seconds: Option<f64>,
    /// Savings Plan type string.
    pub savings_plan_type: String,
    /// Region string.
    pub region: String,
    /// EC2 instance family.
    pub ec2_instance_family: String,
    /// Currency code.
    pub currency: String,
}

/// `readAwsAttribute`: reads the first matching attribute regardless of key casing.
pub fn read_aws_attribute(attributes: &Map<String, Value>, names: &[&str]) -> String {
    let by_lower: HashMap<String, &Value> = attributes
        .iter()
        .map(|(key, value)| (key.to_lowercase(), value))
        .collect();
    for name in names {
        if let Some(value) = by_lower.get(&name.to_lowercase()) {
            let found = text(Some(value));
            if !found.is_empty() {
                return found;
            }
        }
    }
    String::new()
}

fn arn_tail(arn: &str) -> String {
    match arn.rfind('/') {
        Some(slash) => arn[slash + 1..].to_string(),
        None => arn.to_string(),
    }
}

fn arn_account(arn: &str) -> String {
    let parts: Vec<&str> = arn.split(':').collect();
    if parts.len() >= 5 {
        parts[4].to_string()
    } else {
        String::new()
    }
}

fn day_text(date: NaiveDate) -> String {
    date.format("%Y-%m-%d").to_string()
}

fn time_period(window: (NaiveDate, NaiveDate)) -> Value {
    json!({ "Start": day_text(window.0), "End": day_text(window.1) })
}

fn is_data_unavailable(error: &ReadError) -> bool {
    match error {
        ReadError::Cloud(error) => {
            let body = if error.body.is_empty() {
                &error.message
            } else {
                &error.body
            };
            error_code(body) == "DataUnavailableException"
        }
        ReadError::BudgetSpent => false,
    }
}

async fn send_ce_or_nothing(
    call: AwsCommitmentCall<'_>,
    target: &'static str,
    body: &Value,
    step: &'static str,
) -> Result<Option<Value>, ReadError> {
    match send_json(
        call.clouds,
        call.keys,
        JsonCall::v1_1("ce", call.region, target, step),
        body,
        call.budget,
    )
    .await
    {
        Ok(answer) => Ok(Some(answer)),
        Err(error) if is_data_unavailable(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

/// `getAwsSavingsPlansEndpoint`: host and signing Region for the Savings Plans REST API.
pub fn aws_savings_plans_endpoint(cost_region: &str) -> (String, String) {
    if partition(cost_region) == "aws" {
        return (
            "savingsplans.amazonaws.com".to_string(),
            "us-east-1".to_string(),
        );
    }
    let trimmed = cost_region.trim();
    let domain = if trimmed.to_lowercase().starts_with("cn-") {
        "amazonaws.com.cn"
    } else {
        "amazonaws.com"
    };
    (
        format!("savingsplans.{trimmed}.{domain}"),
        trimmed.to_string(),
    )
}

/// `describeAwsSavingsPlanType`: human-readable Savings Plan product name.
pub fn describe_aws_savings_plan_type(kind: &str) -> String {
    let key: String = kind
        .to_lowercase()
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect();
    if key.starts_with("compute") {
        "Compute Savings Plans".to_string()
    } else if key.starts_with("ec2instance") {
        "EC2 Instance Savings Plans".to_string()
    } else if key.starts_with("sagemaker") {
        "SageMaker Savings Plans".to_string()
    } else if key.starts_with("database") {
        "Database Savings Plans".to_string()
    } else if kind.is_empty() {
        "Savings Plans".to_string()
    } else {
        kind.to_string()
    }
}

/// `readAwsSavingsPlanState`: Savings Plans API state as [`CommitmentState`].
pub fn read_aws_savings_plan_state(state: &str) -> CommitmentState {
    match js::trim(state).to_lowercase().as_str() {
        "active" => CommitmentState::Active,
        "queued" => CommitmentState::Queued,
        "payment-pending" | "payment-failed" | "pending-return" => CommitmentState::Pending,
        _ => CommitmentState::Retired,
    }
}

/// `readAwsReservationState`: Cost Explorer reservation status as [`CommitmentState`].
pub fn read_aws_reservation_state(status: &str) -> CommitmentState {
    let normalized = js::trim(status).to_lowercase();
    if normalized.is_empty() || normalized == "active" {
        CommitmentState::Active
    } else if normalized.contains("pending") {
        CommitmentState::Pending
    } else if normalized.contains("expired") {
        CommitmentState::Expired
    } else {
        CommitmentState::Retired
    }
}

/// `getAwsCommitmentWeekWindow`: the last 7 days of AWS's 30-day commitment window.
pub fn aws_commitment_week_window(now: DateTime<Utc>) -> (NaiveDate, NaiveDate) {
    let (_, end) = aws_commitment_window(now);
    (add_days(end, -AWS_COMMITMENT_WEEK_DAYS), end)
}

fn months_between(start: Option<DateTime<Utc>>, end: Option<DateTime<Utc>>) -> Option<i32> {
    let (Some(start), Some(end)) = (start, end) else {
        return None;
    };
    let ms = (end - start).num_milliseconds();
    if ms <= 0 {
        return None;
    }
    let days = (ms as f64) / (24.0 * 3600.0 * 1000.0);
    let years = js::round(days / 365.0) as i32;
    if years > 0 {
        Some(years * 12)
    } else {
        Some((js::round(days / 30.44) as i32).max(1))
    }
}

/// Ordered collection of Savings Plan details (preserving Cost Explorer order, keyed by ARN).
#[derive(Debug, Default, Clone)]
pub struct OrderedPlans {
    order: Vec<String>,
    by_arn: HashMap<String, AwsSavingsPlanDetail>,
}

impl OrderedPlans {
    /// Insert or replace a plan detail by ARN.
    pub fn insert(&mut self, detail: AwsSavingsPlanDetail) {
        if !self.by_arn.contains_key(&detail.arn) {
            self.order.push(detail.arn.clone());
        }
        self.by_arn.insert(detail.arn.clone(), detail);
    }

    /// Number of plans.
    pub fn is_empty(&self) -> bool {
        self.by_arn.is_empty()
    }

    /// Look up a plan by ARN.
    pub fn get(&self, arn: &str) -> Option<&AwsSavingsPlanDetail> {
        self.by_arn.get(arn)
    }

    /// Whether an ARN is present.
    pub fn contains(&self, arn: &str) -> bool {
        self.by_arn.contains_key(arn)
    }

    /// Iterate in insertion order.
    pub fn iter(&self) -> impl Iterator<Item = &AwsSavingsPlanDetail> {
        self.order.iter().filter_map(|arn| self.by_arn.get(arn))
    }
}

/// `readAwsSavingsPlansDetails`: every Savings Plan's figures over a window.
pub async fn read_aws_savings_plans_details(
    call: AwsCommitmentCall<'_>,
    window: (NaiveDate, NaiveDate),
) -> Result<(OrderedPlans, bool), ReadError> {
    let mut plans = OrderedPlans::default();
    let mut token = String::new();
    for _ in 0..AWS_COMMITMENT_INVENTORY_MAX_PAGES {
        let mut body = json!({ "TimePeriod": time_period(window) });
        if !token.is_empty() {
            body["NextToken"] = Value::from(token.as_str());
        }
        let Some(answer) = send_ce_or_nothing(
            call,
            SAVINGS_PLANS_DETAILS_TARGET,
            &body,
            "Savings Plans list request",
        )
        .await?
        else {
            return Ok((plans, true));
        };
        for raw in array(answer.get("SavingsPlansUtilizationDetails")) {
            let detail = object(Some(raw));
            let arn = text(detail.get("SavingsPlanArn"));
            if arn.is_empty() {
                continue;
            }
            plans.insert(AwsSavingsPlanDetail {
                arn,
                attributes: object(detail.get("Attributes")).clone(),
                utilization: object(detail.get("Utilization")).clone(),
                savings: object(detail.get("Savings")).clone(),
                amortized: object(detail.get("AmortizedCommitment")).clone(),
            });
        }
        let next = text(answer.get("NextToken"));
        if next.is_empty() || next == token {
            return Ok((plans, true));
        }
        token = next;
    }
    Ok((plans, false))
}

/// `readAwsReservationDetails`: every reservation of one service over a window.
pub async fn read_aws_reservation_details(
    call: AwsCommitmentCall<'_>,
    window: (NaiveDate, NaiveDate),
    service: &str,
) -> Result<(Vec<AwsReservationDetail>, bool), ReadError> {
    let mut order: Vec<String> = Vec::new();
    let mut by_id: HashMap<String, AwsReservationDetail> = HashMap::new();
    let mut token = String::new();
    for _ in 0..AWS_COMMITMENT_INVENTORY_MAX_PAGES {
        let mut body = json!({
            "TimePeriod": time_period(window),
            "GroupBy": [{ "Type": "DIMENSION", "Key": "SUBSCRIPTION_ID" }],
            "Filter": { "Dimensions": { "Key": "SERVICE", "Values": [service] } },
        });
        if !token.is_empty() {
            body["NextPageToken"] = Value::from(token.as_str());
        }
        let Some(answer) = send_ce_or_nothing(
            call,
            RESERVATION_UTILIZATION_TARGET,
            &body,
            "reservation list request",
        )
        .await?
        else {
            let reservations = order
                .into_iter()
                .filter_map(|id| by_id.remove(&id))
                .collect();
            return Ok((reservations, true));
        };
        for raw_period in array(answer.get("UtilizationsByTime")) {
            for raw_group in array(object(Some(raw_period)).get("Groups")) {
                let group = object(Some(raw_group));
                let attributes = object(group.get("Attributes"));
                let subscription_id = {
                    let value = text(group.get("Value"));
                    if value.is_empty() {
                        read_aws_attribute(attributes, &["SubscriptionId"])
                    } else {
                        value
                    }
                };
                if subscription_id.is_empty() {
                    continue;
                }
                if !by_id.contains_key(&subscription_id) {
                    order.push(subscription_id.clone());
                }
                by_id.insert(
                    subscription_id.clone(),
                    AwsReservationDetail {
                        subscription_id,
                        service: service.to_string(),
                        attributes: attributes.clone(),
                        utilization: object(group.get("Utilization")).clone(),
                    },
                );
            }
        }
        let next = text(answer.get("NextPageToken"));
        if next.is_empty() || next == token {
            let reservations = order
                .into_iter()
                .filter_map(|id| by_id.remove(&id))
                .collect();
            return Ok((reservations, true));
        }
        token = next;
    }
    let reservations = order
        .into_iter()
        .filter_map(|id| by_id.remove(&id))
        .collect();
    Ok((reservations, false))
}

/// `describeAwsSavingsPlans`: the calling account's own Savings Plans (active, queued,
/// payment-pending) from the Savings Plans REST JSON API.
pub async fn describe_aws_savings_plans(
    call: AwsCommitmentCall<'_>,
) -> Result<Vec<AwsDescribedSavingsPlan>, ReadError> {
    let mut plans = Vec::new();
    let (base, signing_region) = call.clouds.endpoints.aws_savings_plans(call.region);
    let mut token = String::new();
    for _ in 0..AWS_COMMITMENT_INVENTORY_MAX_PAGES {
        let mut body = json!({
            "states": AWS_DESCRIBED_SAVINGS_PLAN_STATES,
            "maxResults": 1000,
        });
        if !token.is_empty() {
            body["nextToken"] = Value::from(token.as_str());
        }
        let answer = post_rest_to(
            call.clouds,
            call.keys,
            &base,
            "savingsplans",
            &signing_region,
            "/DescribeSavingsPlans",
            &body,
            "Savings Plans describe request",
            AWS_PROVIDER_TITLE,
            call.budget,
        )
        .await?;
        for raw in array(answer.get("savingsPlans")) {
            let plan = object(Some(raw));
            let arn = text(plan.get("savingsPlanArn"));
            if arn.is_empty() {
                continue;
            }
            let id = {
                let raw_id = text(plan.get("savingsPlanId"));
                if raw_id.is_empty() {
                    arn_tail(&arn)
                } else {
                    raw_id
                }
            };
            plans.push(AwsDescribedSavingsPlan {
                arn,
                id,
                state: text(plan.get("state")),
                start: text(plan.get("start")),
                end: text(plan.get("end")),
                commitment: read_optional_amount(plan.get("commitment")),
                upfront_payment_amount: read_optional_amount(plan.get("upfrontPaymentAmount")),
                recurring_payment_amount: read_optional_amount(plan.get("recurringPaymentAmount")),
                payment_option: text(plan.get("paymentOption")),
                term_duration_in_seconds: read_optional_amount(plan.get("termDurationInSeconds")),
                savings_plan_type: text(plan.get("savingsPlanType")),
                region: text(plan.get("region")),
                ec2_instance_family: text(plan.get("ec2InstanceFamily")),
                currency: text(plan.get("currency")),
            });
        }
        let next = text(answer.get("nextToken"));
        if next.is_empty() || next == token {
            break;
        }
        token = next;
    }
    Ok(plans)
}

/// Inputs to [`build_aws_commitment_records`].
#[derive(Debug)]
pub struct AwsCommitmentBuildInput<'a> {
    /// 30-day Savings Plans utilization details.
    pub savings_plans: &'a OrderedPlans,
    /// 7-day Savings Plans utilization details.
    pub savings_plans_week: &'a OrderedPlans,
    /// 30-day Reserved Instances details.
    pub reservations: &'a [AwsReservationDetail],
    /// 7-day Reserved Instances details keyed by `"{service}|{subscriptionId}"`.
    pub reservations_week: &'a HashMap<String, AwsReservationDetail>,
    /// Savings Plans returned by `DescribeSavingsPlans`.
    pub described: &'a [AwsDescribedSavingsPlan],
    /// Account read, or organization's management account.
    pub read_account_id: &'a str,
    /// Whether the read covers an AWS Organization.
    pub is_organization: bool,
    /// Days in the main window (30).
    pub window_days: i64,
}

/// `buildAwsCommitmentRecords`: maps Cost Explorer details and described Savings Plans into
/// [`CommitmentRecord`]s.
pub fn build_aws_commitment_records(input: &AwsCommitmentBuildInput<'_>) -> Vec<CommitmentRecord> {
    let mut records = Vec::new();
    let described_by_arn: HashMap<&str, &AwsDescribedSavingsPlan> = input
        .described
        .iter()
        .map(|plan| (plan.arn.as_str(), plan))
        .collect();
    let scope = if input.is_organization {
        CommitmentScope::Shared
    } else {
        CommitmentScope::Account
    };
    let window_hours = (input.window_days * 24) as f64;

    for detail in input.savings_plans.iter() {
        let attributes = &detail.attributes;
        let described = described_by_arn.get(detail.arn.as_str()).copied();
        let week = input.savings_plans_week.get(&detail.arn);
        let total_commitment = read_optional_amount(detail.utilization.get("TotalCommitment"));
        let starts_at = described
            .map(|plan| plan.start.as_str())
            .filter(|s| !s.is_empty())
            .and_then(read_date_str)
            .or_else(|| {
                read_date_str(&read_aws_attribute(
                    attributes,
                    &["StartDateTime", "StartDate", "Start"],
                ))
            });
        let ends_at = described
            .map(|plan| plan.end.as_str())
            .filter(|s| !s.is_empty())
            .and_then(read_date_str)
            .or_else(|| {
                read_date_str(&read_aws_attribute(
                    attributes,
                    &["EndDateTime", "EndDate", "End"],
                ))
            });
        let hourly = described
            .and_then(|plan| plan.commitment)
            .or_else(|| {
                read_optional_amount_str(&read_aws_attribute(attributes, &["HourlyCommitment"]))
            })
            .or_else(|| total_commitment.map(|total| total / window_hours));
        let instance_family = described
            .map(|plan| plan.ec2_instance_family.clone())
            .filter(|family| !family.is_empty())
            .unwrap_or_else(|| {
                read_aws_attribute(attributes, &["InstanceFamily", "InstanceTypeFamily"])
            });
        let week_commitment =
            week.and_then(|w| read_optional_amount(w.utilization.get("TotalCommitment")));
        let account_id = {
            let from_attr = read_aws_attribute(attributes, &["AccountId", "LinkedAccount"]);
            if !from_attr.is_empty() {
                from_attr
            } else {
                let from_arn = arn_account(&detail.arn);
                if !from_arn.is_empty() {
                    from_arn
                } else {
                    input.read_account_id.to_string()
                }
            }
        };
        let name = described
            .map(|plan| plan.id.clone())
            .filter(|id| !id.is_empty())
            .unwrap_or_else(|| arn_tail(&detail.arn));
        let raw_type = described
            .map(|plan| plan.savings_plan_type.clone())
            .filter(|kind| !kind.is_empty())
            .unwrap_or_else(|| {
                read_aws_attribute(attributes, &["SavingsPlansType", "SavingsPlanType"])
            });
        let region = described
            .map(|plan| plan.region.clone())
            .filter(|r| !r.is_empty())
            .unwrap_or_else(|| read_aws_attribute(attributes, &["Region"]));
        let term_months = match described.and_then(|plan| plan.term_duration_in_seconds) {
            Some(seconds) => term_months_from_value(Some(&json!(seconds))),
            None => {
                let raw = read_aws_attribute(attributes, &["PurchaseTerm", "Term"]);
                term_months_from_value(Some(&Value::from(raw)))
            }
        };
        let raw_payment = described
            .map(|plan| plan.payment_option.clone())
            .filter(|opt| !opt.is_empty())
            .unwrap_or_else(|| read_aws_attribute(attributes, &["PaymentOption"]));
        let currency = described
            .map(|plan| plan.currency.clone())
            .filter(|c| !c.is_empty())
            .unwrap_or_else(|| CLOUD_COST_DEFAULT_CURRENCY.to_string());

        records.push(CommitmentRecord {
            account_id,
            commitment_id: detail.arn.clone(),
            kind: KIND_SAVINGS_PLANS,
            name,
            commitment_type: describe_aws_savings_plan_type(&raw_type),
            covers: instance_family,
            region,
            scope: Some(scope),
            applies_to: String::new(),
            term_months,
            payment_option: read_payment_option(Some(&Value::from(raw_payment))),
            starts_at,
            ends_at,
            state: described.map_or(CommitmentState::Active, |plan| {
                read_aws_savings_plan_state(&plan.state)
            }),
            is_auto_renew: None,
            hourly_commitment: hourly.map(round_cost),
            quantity: None,
            upfront_cost: described
                .and_then(|plan| plan.upfront_payment_amount)
                .or_else(|| {
                    read_optional_amount_str(&read_aws_attribute(attributes, &["UpfrontFee"]))
                }),
            recurring_hourly_cost: described
                .and_then(|plan| plan.recurring_payment_amount)
                .or_else(|| {
                    read_optional_amount_str(&read_aws_attribute(
                        attributes,
                        &["RecurringHourlyFee"],
                    ))
                }),
            currency,
            utilization_percent: read_optional_amount(
                detail.utilization.get("UtilizationPercentage"),
            ),
            week_utilization_percent: week
                .and_then(|w| read_optional_amount(w.utilization.get("UtilizationPercentage"))),
            figures: Some(CommitmentFigures {
                days: input.window_days,
                commitment_cost: read_optional_amount(
                    detail.amortized.get("TotalAmortizedCommitment"),
                )
                .or(total_commitment),
                used_cost: read_optional_amount(detail.utilization.get("UsedCommitment")),
                unused_cost: read_optional_amount(detail.utilization.get("UnusedCommitment")),
                covered_on_demand_cost: read_optional_amount(
                    detail.savings.get("OnDemandCostEquivalent"),
                ),
                net_savings: read_optional_amount(detail.savings.get("NetSavings")),
                week_commitment_cost: week_commitment,
                week_unused_cost: week
                    .and_then(|w| read_optional_amount(w.utilization.get("UnusedCommitment"))),
            }),
            service: String::new(),
        });
    }

    // Plans Cost Explorer does not list yet: queued to start, or awaiting payment.
    for plan in input.described {
        if input.savings_plans.contains(&plan.arn) {
            continue;
        }
        let account_id = {
            let from_arn = arn_account(&plan.arn);
            if from_arn.is_empty() {
                input.read_account_id.to_string()
            } else {
                from_arn
            }
        };
        let currency = if plan.currency.is_empty() {
            CLOUD_COST_DEFAULT_CURRENCY.to_string()
        } else {
            plan.currency.clone()
        };
        records.push(CommitmentRecord {
            account_id,
            commitment_id: plan.arn.clone(),
            kind: KIND_SAVINGS_PLANS,
            name: plan.id.clone(),
            commitment_type: describe_aws_savings_plan_type(&plan.savings_plan_type),
            covers: plan.ec2_instance_family.clone(),
            region: plan.region.clone(),
            scope: Some(scope),
            applies_to: String::new(),
            term_months: plan
                .term_duration_in_seconds
                .and_then(|seconds| term_months_from_value(Some(&json!(seconds)))),
            payment_option: read_payment_option(Some(&Value::from(plan.payment_option.as_str()))),
            starts_at: read_date_str(&plan.start),
            ends_at: read_date_str(&plan.end),
            state: read_aws_savings_plan_state(&plan.state),
            is_auto_renew: None,
            hourly_commitment: plan.commitment,
            quantity: None,
            upfront_cost: plan.upfront_payment_amount,
            recurring_hourly_cost: plan.recurring_payment_amount,
            currency,
            utilization_percent: None,
            week_utilization_percent: None,
            figures: None,
            service: String::new(),
        });
    }

    for reservation in input.reservations {
        let attributes = &reservation.attributes;
        let utilization = &reservation.utilization;
        let week_key = format!("{}|{}", reservation.service, reservation.subscription_id);
        let week = input.reservations_week.get(&week_key);
        let starts_at = read_date_str(&read_aws_attribute(
            attributes,
            &["StartDateTime", "StartDate"],
        ));
        let ends_at = read_date_str(&read_aws_attribute(attributes, &["EndDateTime", "EndDate"]));
        let term_months = months_between(starts_at, ends_at);
        let count = read_optional_amount_str(&read_aws_attribute(
            attributes,
            &["NumberOfInstances", "NumberOfNodes"],
        ));
        let instance_type = read_aws_attribute(attributes, &["InstanceType", "NodeType"]);
        let platform = read_aws_attribute(attributes, &["Platform"]);
        let zone = read_aws_attribute(attributes, &["AvailabilityZone"]);
        let total_fee = read_optional_amount(utilization.get("TotalAmortizedFee"));
        let unused = read_optional_amount(utilization.get("RICostForUnusedHours"));
        let upfront_in_window = read_optional_amount(utilization.get("AmortizedUpfrontFee"));
        let recurring_in_window = read_optional_amount(utilization.get("AmortizedRecurringFee"));
        let offering = read_aws_attribute(attributes, &["OfferingType", "OfferingClass"]);
        let head = match (count, instance_type.is_empty()) {
            (Some(count), false) => format!("{} × {instance_type}", format_js_number(count)),
            _ => instance_type,
        };
        let covers = [head, platform, zone]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(", ");
        let account_id = {
            let from_attr = read_aws_attribute(attributes, &["AccountId", "LinkedAccount", ""]);
            if from_attr.is_empty() {
                input.read_account_id.to_string()
            } else {
                from_attr
            }
        };
        let name = {
            let lease = read_aws_attribute(attributes, &["LeaseId", "ReservationId"]);
            if lease.is_empty() {
                reservation.subscription_id.clone()
            } else {
                lease
            }
        };
        let commitment_type = if offering.is_empty() {
            reservation.service.clone()
        } else {
            format!("{} ({offering})", reservation.service)
        };
        let upfront_cost = match (upfront_in_window, term_months) {
            (Some(upfront), Some(months)) if months > 0 => Some(round_cost(
                (upfront / (input.window_days as f64)) * ((months as f64) * 30.4375),
            )),
            _ => None,
        };
        let used_cost = match (total_fee, unused) {
            (Some(total), Some(unused)) => Some(round_cost(total - unused)),
            _ => None,
        };

        records.push(CommitmentRecord {
            account_id,
            commitment_id: format!("{}/{}", reservation.service, reservation.subscription_id),
            kind: KIND_RESERVATIONS,
            name,
            commitment_type,
            covers,
            region: read_aws_attribute(attributes, &["Region"]),
            scope: Some(scope),
            applies_to: String::new(),
            term_months,
            payment_option: read_payment_option(Some(&Value::from(read_aws_attribute(
                attributes,
                &["SubscriptionType", "PaymentOption"],
            )))),
            starts_at,
            ends_at,
            state: read_aws_reservation_state(&read_aws_attribute(
                attributes,
                &["SubscriptionStatus", "Status"],
            )),
            is_auto_renew: None,
            hourly_commitment: None,
            quantity: count,
            upfront_cost,
            recurring_hourly_cost: recurring_in_window
                .map(|recurring| round_cost(recurring / window_hours)),
            currency: CLOUD_COST_DEFAULT_CURRENCY.to_string(),
            utilization_percent: read_optional_amount(utilization.get("UtilizationPercentage")),
            week_utilization_percent: week
                .and_then(|w| read_optional_amount(w.utilization.get("UtilizationPercentage"))),
            figures: Some(CommitmentFigures {
                days: input.window_days,
                commitment_cost: total_fee,
                used_cost,
                unused_cost: unused,
                covered_on_demand_cost: read_optional_amount(
                    utilization.get("OnDemandCostOfRIHoursUsed"),
                ),
                net_savings: read_optional_amount(utilization.get("NetRISavings")),
                week_commitment_cost: week
                    .and_then(|w| read_optional_amount(w.utilization.get("TotalAmortizedFee"))),
                week_unused_cost: week
                    .and_then(|w| read_optional_amount(w.utilization.get("RICostForUnusedHours"))),
            }),
            service: reservation.service.clone(),
        });
    }

    records
}

/// `describeAwsCommitmentInventoryFailure`: why AWS commitments could not be listed.
pub fn describe_aws_commitment_inventory_failure(error: &ReadError) -> (CostState, String) {
    match error {
        ReadError::BudgetSpent => (CostState::Failed, BUDGET_SPENT_MESSAGE.to_string()),
        ReadError::Cloud(error) if error.kind == FailureKind::Permission => (
            CostState::NotAllowed,
            format!(
                "The role may not list Savings Plans and Reserved Instances ({}). Run the setup command again to allow it.",
                AWS_COMMITMENT_INVENTORY_ACTIONS.join(", ")
            ),
        ),
        ReadError::Cloud(error) => (CostState::Failed, js::slice(&error.message, 500).to_string()),
    }
}

/// `readAwsCommitmentInventory`: every commitment the AWS credential reaches. A refused
/// credential (`FailureKind::Authentication` on Cost Explorer) is returned as `Err`.
pub async fn read_aws_commitment_inventory(
    call: AwsCommitmentCall<'_>,
    now: DateTime<Utc>,
    read_account_id: &str,
    is_organization: bool,
) -> Result<CommitmentInventoryRead, CloudError> {
    let window = aws_commitment_window(now);
    let week_window = aws_commitment_week_window(now);
    let window_days = (window.1 - window.0).num_days();

    let read = async {
        let (month_plans, month_complete) = read_aws_savings_plans_details(call, window).await?;
        let (week_plans, week_complete) = if month_plans.is_empty() {
            (OrderedPlans::default(), true)
        } else {
            read_aws_savings_plans_details(call, week_window).await?
        };
        let mut reservations = Vec::new();
        let mut reservations_week: HashMap<String, AwsReservationDetail> = HashMap::new();
        let mut complete = month_complete && week_complete;

        for service in AWS_RESERVATION_INVENTORY_SERVICES {
            let (service_reservations, service_complete) =
                read_aws_reservation_details(call, window, service).await?;
            complete = complete && service_complete;
            let found_any = !service_reservations.is_empty();
            reservations.extend(service_reservations);
            if !found_any {
                continue;
            }
            let (week_reservations, week_service_complete) =
                read_aws_reservation_details(call, week_window, service).await?;
            complete = complete && week_service_complete;
            for detail in week_reservations {
                reservations_week.insert(format!("{service}|{}", detail.subscription_id), detail);
            }
        }

        // Optional: queued / pending Savings Plans and exact purchased commitment terms.
        let (described, message) = match describe_aws_savings_plans(call).await {
            Ok(described) => (described, None),
            Err(ReadError::BudgetSpent) => return Err(ReadError::BudgetSpent),
            Err(ReadError::Cloud(error)) if error.kind == FailureKind::Permission => (
                Vec::new(),
                Some(
                    "The role may not read the Savings Plans API (savingsplans:DescribeSavingsPlans), so plans queued to start are not listed. Run the setup command again to allow it."
                        .to_string(),
                ),
            ),
            Err(ReadError::Cloud(error)) => (
                Vec::new(),
                Some(format!(
                    "The Savings Plans API could not be read, so plans queued to start are not listed: {}",
                    js::slice(&error.message, 400)
                )),
            ),
        };

        Ok::<_, ReadError>(CommitmentInventoryRead {
            records: build_aws_commitment_records(&AwsCommitmentBuildInput {
                savings_plans: &month_plans,
                savings_plans_week: &week_plans,
                reservations: &reservations,
                reservations_week: &reservations_week,
                described: &described,
                read_account_id,
                is_organization,
                window_days,
            }),
            complete,
            state: CostState::Reading,
            message,
        })
    };

    match read.await {
        Ok(inventory) => Ok(inventory),
        Err(ReadError::Cloud(error)) if error.kind == FailureKind::Authentication => Err(error),
        Err(error) => {
            let (state, message) = describe_aws_commitment_inventory_failure(&error);
            Ok(CommitmentInventoryRead {
                records: Vec::new(),
                complete: false,
                state,
                message: Some(message),
            })
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Azure (`Azure/AzureCommitmentInventory.ts`)
// ---------------------------------------------------------------------------------------------

/// `AZURE_RESERVATIONS_API_VERSION`.
pub const AZURE_RESERVATIONS_API_VERSION: &str = "2022-11-01";
/// `AZURE_SAVINGS_PLANS_API_VERSION`.
pub const AZURE_SAVINGS_PLANS_API_VERSION: &str = "2022-11-01";
/// Tenant roles required to list Azure reservations and savings plans (`AZURE_COMMITMENT_ROLES`).
pub const AZURE_COMMITMENT_ROLES: [&str; 2] = ["Reservations Reader", "Savings plan Reader"];

/// `readAzureUtilization`: utilization aggregate of a grain (7 or 30 days), clamped to 0..=100.
pub fn read_azure_utilization(properties: &Map<String, Value>, grain_days: i64) -> Option<f64> {
    for raw in array(object(properties.get("utilization")).get("aggregates")) {
        let aggregate = object(Some(raw));
        if read_optional_number(aggregate.get("grain")) == Some(grain_days as f64) {
            return read_optional_number(aggregate.get("value"))
                .map(|value| value.clamp(0.0, 100.0));
        }
    }
    None
}

/// `readAzureSubscriptionId`: extracts a lowercased subscription ID from an ARM path.
pub fn read_azure_subscription_id(value: &str) -> String {
    let lower = value.to_lowercase();
    let marker = "/subscriptions/";
    let Some(start) = lower.find(marker) else {
        return String::new();
    };
    let rest = &lower[start + marker.len()..];
    rest.split('/')
        .next()
        .filter(|segment| !segment.is_empty())
        .map(str::to_string)
        .unwrap_or_default()
}

/// `readAzureCommitmentState`: Azure provisioning state as [`CommitmentState`].
pub fn read_azure_commitment_state(
    provisioning_state: &str,
    starts_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> CommitmentState {
    match js::trim(provisioning_state).to_lowercase().as_str() {
        "expired" => CommitmentState::Expired,
        "cancelled" | "failed" | "billingfailed" | "split" | "merged" => CommitmentState::Retired,
        "succeeded" => match starts_at {
            Some(start) if start > now => CommitmentState::Queued,
            _ => CommitmentState::Active,
        },
        _ => CommitmentState::Pending,
    }
}

/// Scope read off an Azure reservation or savings plan (`readAzureCommitmentScope`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AzureCommitmentScope {
    /// Scope kind.
    pub scope: CommitmentScope,
    /// Human-readable target name.
    pub applies_to: String,
    /// Extracted subscription ID, if scoped to one.
    pub subscription_id: String,
}

/// `readAzureCommitmentScope`: determines scope, target name, and subscription ID.
pub fn read_azure_commitment_scope(properties: &Map<String, Value>) -> AzureCommitmentScope {
    let scope_type = text(properties.get("appliedScopeType")).to_lowercase();
    let scope_properties = object(properties.get("appliedScopeProperties"));
    let subscription_id = {
        let from_props = read_azure_subscription_id(&text(scope_properties.get("subscriptionId")));
        if !from_props.is_empty() {
            from_props
        } else {
            let first_scope = array(properties.get("appliedScopes"))
                .first()
                .map(|value| text(Some(value)))
                .unwrap_or_default();
            read_azure_subscription_id(&first_scope)
        }
    };
    if scope_type == "managementgroup" {
        let applies_to = {
            let display = text(scope_properties.get("displayName"));
            if display.is_empty() {
                text(scope_properties.get("managementGroupId"))
            } else {
                display
            }
        };
        return AzureCommitmentScope {
            scope: CommitmentScope::ManagementGroup,
            applies_to,
            subscription_id: String::new(),
        };
    }
    if scope_type == "single" {
        let resource_group = text(scope_properties.get("resourceGroupId"));
        if !resource_group.is_empty() {
            let applies_to = resource_group
                .rsplit('/')
                .next()
                .filter(|segment| !segment.is_empty())
                .unwrap_or(&resource_group)
                .to_string();
            let sub = if subscription_id.is_empty() {
                read_azure_subscription_id(&resource_group)
            } else {
                subscription_id
            };
            return AzureCommitmentScope {
                scope: CommitmentScope::ResourceGroup,
                applies_to,
                subscription_id: sub,
            };
        }
        let applies_to = {
            let display = text(scope_properties.get("displayName"));
            if display.is_empty() {
                subscription_id.clone()
            } else {
                display
            }
        };
        return AzureCommitmentScope {
            scope: CommitmentScope::Account,
            applies_to,
            subscription_id,
        };
    }
    AzureCommitmentScope {
        scope: CommitmentScope::Shared,
        applies_to: String::new(),
        subscription_id,
    }
}

fn pick_azure_account(
    applies_to: &str,
    billing_scope_id: &str,
    subscriptions: &[String],
) -> String {
    let held: HashSet<String> = subscriptions
        .iter()
        .map(|subscription| subscription.to_lowercase())
        .collect();
    for candidate in [
        applies_to.to_string(),
        read_azure_subscription_id(billing_scope_id),
    ] {
        let lower = candidate.to_lowercase();
        if !lower.is_empty() && held.contains(&lower) {
            return lower;
        }
    }
    subscriptions
        .first()
        .map(|subscription| subscription.to_lowercase())
        .unwrap_or_default()
}

/// `readAzureReservation`: maps one ARM reservation; `None` if without ID or archived.
pub fn read_azure_reservation(
    item: &Value,
    subscriptions: &[String],
    now: DateTime<Utc>,
) -> Option<CommitmentRecord> {
    let item = object(Some(item));
    let properties = object(item.get("properties"));
    let id = text(item.get("id")).to_lowercase();
    if id.is_empty() || properties.get("archived") == Some(&Value::Bool(true)) {
        return None;
    }
    let starts_at = read_date(properties.get("benefitStartTime"))
        .or_else(|| read_date(properties.get("effectiveDateTime")));
    let ends_at = read_date(properties.get("expiryDateTime"))
        .or_else(|| read_date(properties.get("expiryDate")));
    let scope = read_azure_commitment_scope(properties);
    let quantity = read_optional_number(properties.get("quantity"));
    let sku = text(object(item.get("sku")).get("name"));
    let covers = match (quantity, sku.is_empty()) {
        (Some(quantity), false) => format!("{} × {sku}", format_js_number(quantity)),
        _ => sku,
    };
    let name = {
        let display = text(properties.get("displayName"));
        if display.is_empty() {
            text(item.get("name"))
        } else {
            display
        }
    };
    let provisioning_state = {
        let state = text(properties.get("provisioningState"));
        if state.is_empty() {
            text(properties.get("displayProvisioningState"))
        } else {
            state
        }
    };
    let payment_option = if text(properties.get("billingPlan")).to_lowercase() == "monthly" {
        Some("no-upfront")
    } else {
        Some("all-upfront")
    };
    Some(CommitmentRecord {
        account_id: pick_azure_account(
            &scope.subscription_id,
            &text(properties.get("billingScopeId")),
            subscriptions,
        ),
        commitment_id: id,
        kind: KIND_RESERVATIONS,
        name,
        commitment_type: text(properties.get("reservedResourceType")),
        covers,
        region: text(item.get("location")),
        scope: Some(scope.scope),
        applies_to: scope.applies_to,
        term_months: term_months_from_value(Some(&Value::from(text(properties.get("term"))))),
        payment_option,
        starts_at,
        ends_at,
        state: read_azure_commitment_state(&provisioning_state, starts_at, now),
        is_auto_renew: Some(properties.get("renew") == Some(&Value::Bool(true))),
        hourly_commitment: None,
        quantity,
        upfront_cost: None,
        recurring_hourly_cost: None,
        currency: CLOUD_COST_DEFAULT_CURRENCY.to_string(),
        utilization_percent: read_azure_utilization(properties, 30),
        week_utilization_percent: read_azure_utilization(properties, 7),
        figures: None,
        service: String::new(),
    })
}

/// `readAzureSavingsPlan`: maps one ARM savings plan; `None` if without ID or archived.
pub fn read_azure_savings_plan(
    item: &Value,
    subscriptions: &[String],
    now: DateTime<Utc>,
) -> Option<CommitmentRecord> {
    let item = object(Some(item));
    let properties = object(item.get("properties"));
    let id = text(item.get("id")).to_lowercase();
    if id.is_empty() || properties.get("archived") == Some(&Value::Bool(true)) {
        return None;
    }
    let starts_at = read_date(properties.get("benefitStartTime"))
        .or_else(|| read_date(properties.get("effectiveDateTime")));
    let scope = read_azure_commitment_scope(properties);
    let commitment = object(properties.get("commitment"));
    let amount = read_optional_number(commitment.get("amount"));
    let grain = text(commitment.get("grain")).to_lowercase();
    let hourly = amount.filter(|_| grain.is_empty() || grain == "hourly");
    let utilization = read_azure_utilization(properties, 30);
    let week_utilization = read_azure_utilization(properties, 7);
    let figures = hourly.map(|hourly| CommitmentFigures {
        days: 30,
        commitment_cost: Some(round_cost(hourly * 24.0 * 30.0)),
        used_cost: utilization.map(|u| round_cost((hourly * 24.0 * 30.0 * u) / 100.0)),
        unused_cost: utilization.map(|u| round_cost((hourly * 24.0 * 30.0 * (100.0 - u)) / 100.0)),
        covered_on_demand_cost: None,
        net_savings: None,
        week_commitment_cost: Some(round_cost(hourly * 24.0 * 7.0)),
        week_unused_cost: week_utilization
            .map(|u| round_cost((hourly * 24.0 * 7.0 * (100.0 - u)) / 100.0)),
    });
    let name = {
        let display = text(properties.get("displayName"));
        if display.is_empty() {
            text(item.get("name"))
        } else {
            display
        }
    };
    let provisioning_state = {
        let state = text(properties.get("provisioningState"));
        if state.is_empty() {
            text(properties.get("displayProvisioningState"))
        } else {
            state
        }
    };
    let payment_option = if text(properties.get("billingPlan")).is_empty() {
        Some("all-upfront")
    } else {
        Some("no-upfront")
    };
    let currency = {
        let code = text(commitment.get("currencyCode"));
        if code.is_empty() {
            CLOUD_COST_DEFAULT_CURRENCY.to_string()
        } else {
            code
        }
    };
    Some(CommitmentRecord {
        account_id: pick_azure_account(
            &scope.subscription_id,
            &text(properties.get("billingScopeId")),
            subscriptions,
        ),
        commitment_id: id,
        kind: KIND_SAVINGS_PLANS,
        name,
        commitment_type: text(object(item.get("sku")).get("name")),
        covers: String::new(),
        region: String::new(),
        scope: Some(scope.scope),
        applies_to: scope.applies_to,
        term_months: term_months_from_value(Some(&Value::from(text(properties.get("term"))))),
        payment_option,
        starts_at,
        ends_at: read_date(properties.get("expiryDateTime")),
        state: read_azure_commitment_state(&provisioning_state, starts_at, now),
        is_auto_renew: Some(properties.get("renew") == Some(&Value::Bool(true))),
        hourly_commitment: hourly,
        quantity: None,
        upfront_cost: None,
        recurring_hourly_cost: None,
        currency,
        utilization_percent: utilization,
        week_utilization_percent: week_utilization,
        figures,
        service: String::new(),
    })
}

/// `readAzureCommitmentInventory`: lists the tenant's reservations and savings plans.
pub(crate) async fn read_azure_commitment_inventory(
    arm: &Arm<'_>,
    subscriptions: &[String],
    now: DateTime<Utc>,
) -> Result<CommitmentInventoryRead, CloudError> {
    let base = arm.management();
    let lists: [(String, &'static str, &'static str, bool); 2] = [
        (
            format!("{base}/providers/Microsoft.Capacity/reservations?api-version={AZURE_RESERVATIONS_API_VERSION}"),
            "reservations",
            AZURE_COMMITMENT_ROLES[0],
            true,
        ),
        (
            format!("{base}/providers/Microsoft.BillingBenefits/savingsPlans?api-version={AZURE_SAVINGS_PLANS_API_VERSION}"),
            "savings plans",
            AZURE_COMMITMENT_ROLES[1],
            false,
        ),
    ];

    let mut records = Vec::new();
    let mut refused: Vec<&'static str> = Vec::new();
    let mut complete = true;
    let mut failure = String::new();

    for (url, step, role, is_reservation) in &lists {
        match arm.list_all(url, step).await {
            Ok((items, listed_complete)) => {
                complete = complete && listed_complete;
                for item in &items {
                    let parsed = if *is_reservation {
                        read_azure_reservation(item, subscriptions, now)
                    } else {
                        read_azure_savings_plan(item, subscriptions, now)
                    };
                    if let Some(record) = parsed {
                        records.push(record);
                    }
                }
            }
            Err(error) => {
                let explained = explain_expired_secret(error.clone());
                if explained.kind == FailureKind::Authentication {
                    return Err(explained);
                }
                complete = false;
                if error.kind == FailureKind::Permission {
                    refused.push(*role);
                    continue;
                }
                failure = if is_budget_spent(&error) {
                    BUDGET_SPENT_MESSAGE.to_string()
                } else {
                    js::slice(&error.message, 500).to_string()
                };
            }
        }
    }

    if refused.len() == lists.len() {
        return Ok(CommitmentInventoryRead {
            records,
            complete: false,
            state: CostState::NotAllowed,
            message: Some(format!(
                "The app may not list the tenant's reservations and savings plans. Give it {} at the tenant: run the setup command's optional step as a Global Administrator with elevated access.",
                AZURE_COMMITMENT_ROLES.join(" and ")
            )),
        });
    }

    if !failure.is_empty() {
        return Ok(CommitmentInventoryRead {
            records,
            complete: false,
            state: CostState::Failed,
            message: Some(failure),
        });
    }

    let message = if refused.is_empty() {
        None
    } else {
        let which = if refused[0] == AZURE_COMMITMENT_ROLES[0] {
            "reservations"
        } else {
            "savings plans"
        };
        Some(format!(
            "The app may not list the tenant's {which}. Give it {} at the tenant: run the setup command's optional step as a Global Administrator with elevated access.",
            refused.join(" and ")
        ))
    };

    Ok(CommitmentInventoryRead {
        records,
        complete,
        state: CostState::Reading,
        message,
    })
}

// ---------------------------------------------------------------------------------------------
// Google Cloud (`Gcp/GcpCommitmentInventory.ts`)
// ---------------------------------------------------------------------------------------------

/// Cloud Asset Inventory's asset type for Compute Engine commitments (`GCP_COMMITMENT_ASSET_TYPE`).
pub const GCP_COMMITMENT_ASSET_TYPE: &str = "compute.googleapis.com/Commitment";

/// `describeGcpCommitmentResources`: human-readable description of a GCP commitment's resources.
pub fn describe_gcp_commitment_resources(commitment: &Map<String, Value>) -> String {
    let mut parts = Vec::new();
    for raw in array(commitment.get("resources")) {
        let resource = object(Some(raw));
        let kind = text(resource.get("type")).to_uppercase();
        let amount = js::string_to_number(&text(resource.get("amount")));
        if !amount.is_finite() || amount <= 0.0 {
            continue;
        }
        match kind.as_str() {
            "VCPU" => parts.push(format!("{}{NO_BREAK_SPACE}vCPU", format_js_number(amount))),
            "MEMORY" => {
                // Memory is in MB.
                let gb = js::round((amount / 1024.0) * 10.0) / 10.0;
                parts.push(format!("{}{NO_BREAK_SPACE}GB memory", format_js_number(gb)));
            }
            "LOCAL_SSD" => {
                parts.push(format!(
                    "{}{NO_BREAK_SPACE}GB local SSD",
                    format_js_number(amount)
                ));
            }
            "ACCELERATOR" => {
                let raw_acc = text(resource.get("acceleratorType"));
                let acc = raw_acc
                    .rsplit('/')
                    .next()
                    .filter(|part| !part.is_empty())
                    .unwrap_or("GPU");
                parts.push(format!("{} × {acc}", format_js_number(amount)));
            }
            _ => {}
        }
    }
    let license = object(commitment.get("licenseResource"));
    let license_url = text(license.get("license"));
    if !license_url.is_empty() {
        let license_amount = {
            let raw = text(license.get("amount"));
            if raw.is_empty() {
                "1".to_string()
            } else {
                raw
            }
        };
        let license_name = license_url.rsplit('/').next().unwrap_or(&license_url);
        parts.push(format!("{license_amount} × {license_name}"));
    }
    parts.join(", ")
}

/// `readGcpCommitmentState`: Compute Engine commitment status as [`CommitmentState`].
pub fn read_gcp_commitment_state(status: &str) -> CommitmentState {
    match js::trim(status).to_uppercase().as_str() {
        "ACTIVE" => CommitmentState::Active,
        "NOT_YET_ACTIVE" => CommitmentState::Queued,
        "EXPIRED" => CommitmentState::Expired,
        _ => CommitmentState::Retired,
    }
}

fn read_gcp_vcpus(commitment: &Map<String, Value>) -> Option<f64> {
    for raw in array(commitment.get("resources")) {
        let resource = object(Some(raw));
        if text(resource.get("type")).to_uppercase() == "VCPU" {
            let amount = js::string_to_number(&text(resource.get("amount")));
            return amount.is_finite().then_some(amount);
        }
    }
    None
}

/// `readGcpCommitment`: maps one Compute Engine commitment asset; `None` if without an ID.
pub fn read_gcp_commitment(
    commitment: &Map<String, Value>,
    project: &str,
) -> Option<CommitmentRecord> {
    let name = text(commitment.get("name"));
    let region = text(commitment.get("region"))
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .to_string();
    let commitment_id = {
        let self_link = text(commitment.get("selfLink"));
        if !self_link.is_empty() {
            self_link
        } else if !name.is_empty() {
            format!("projects/{project}/regions/{region}/commitments/{name}")
        } else {
            String::new()
        }
    };
    if commitment_id.is_empty() {
        return None;
    }
    let display_name = if name.is_empty() {
        text(commitment.get("id"))
    } else {
        name
    };
    let commitment_type = {
        let kind = text(commitment.get("type"));
        if kind.is_empty() {
            text(commitment.get("category"))
        } else {
            kind
        }
    };
    Some(CommitmentRecord {
        account_id: project.to_string(),
        commitment_id,
        kind: KIND_COMMITTED_USE_DISCOUNTS,
        name: display_name,
        commitment_type,
        covers: describe_gcp_commitment_resources(commitment),
        region,
        scope: Some(CommitmentScope::Account),
        applies_to: String::new(),
        term_months: term_months_from_value(Some(&Value::from(text(commitment.get("plan"))))),
        // Google charges a commitment monthly, as it runs.
        payment_option: Some("no-upfront"),
        starts_at: read_date(commitment.get("startTimestamp")),
        ends_at: read_date(commitment.get("endTimestamp")),
        state: read_gcp_commitment_state(&text(commitment.get("status"))),
        is_auto_renew: Some(commitment.get("autoRenew") == Some(&Value::Bool(true))),
        hourly_commitment: None,
        quantity: read_gcp_vcpus(commitment),
        upfront_cost: None,
        recurring_hourly_cost: None,
        currency: CLOUD_COST_DEFAULT_CURRENCY.to_string(),
        utilization_percent: None,
        week_utilization_percent: None,
        figures: None,
        service: String::new(),
    })
}

/// `readGcpCommitmentInventory`: lists Compute Engine commitments across `projects` using
/// `list_commitments`. A refused credential (`FailureKind::Authentication`) is returned as `Err`.
pub async fn read_gcp_commitment_inventory<F, Fut>(
    projects: &[String],
    mut list_commitments: F,
) -> Result<CommitmentInventoryRead, CloudError>
where
    F: FnMut(&str) -> Fut,
    Fut: Future<Output = Result<(Vec<Map<String, Value>>, bool), ReadError>>,
{
    let mut records = Vec::new();
    let mut refused: Vec<String> = Vec::new();
    let mut complete = true;
    let mut failure = String::new();

    for project in projects {
        match list_commitments(project).await {
            Ok((commitments, listed_complete)) => {
                complete = complete && listed_complete;
                for commitment in &commitments {
                    if let Some(record) = read_gcp_commitment(commitment, project) {
                        records.push(record);
                    }
                }
            }
            Err(ReadError::Cloud(error)) if error.kind == FailureKind::Authentication => {
                return Err(error);
            }
            Err(ReadError::Cloud(error)) if error.kind == FailureKind::Permission => {
                complete = false;
                refused.push(project.clone());
            }
            Err(ReadError::BudgetSpent) => {
                complete = false;
                failure = BUDGET_SPENT_MESSAGE.to_string();
                break;
            }
            Err(ReadError::Cloud(error)) => {
                complete = false;
                failure = js::slice(&error.message, 500).to_string();
                break;
            }
        }
    }

    let refused_message = if refused.is_empty() {
        String::new()
    } else {
        format!(
            "The service account may not list Compute Engine commitments in {}: it needs Cloud Asset Viewer there (roles/cloudasset.viewer). Run the setup command again to allow it.",
            refused.join(", ")
        )
    };

    if !refused.is_empty() && refused.len() == projects.len() {
        return Ok(CommitmentInventoryRead {
            records,
            complete: false,
            state: CostState::NotAllowed,
            message: Some(refused_message),
        });
    }

    if !failure.is_empty() {
        return Ok(CommitmentInventoryRead {
            records,
            complete: false,
            state: CostState::Failed,
            message: Some(failure),
        });
    }

    Ok(CommitmentInventoryRead {
        records,
        complete,
        state: CostState::Reading,
        message: (!refused_message.is_empty()).then_some(refused_message),
    })
}

/// Live Cloud Asset Inventory call for [`read_gcp_commitment_inventory`].
pub(crate) async fn read_gcp_commitment_inventory_live(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    key: &Key,
    projects: &[String],
    budget: &ReadBudget,
) -> Result<CommitmentInventoryRead, CloudError> {
    read_gcp_commitment_inventory(projects, |project| {
        let project = project.to_string();
        async move {
            let token = sign_in(clouds, settings, key).await?;
            list_assets_of_type(clouds, &token, &project, GCP_COMMITMENT_ASSET_TYPE, budget).await
        }
    })
    .await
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
              "figures", "lastSeenAt")
           VALUES ($1, $2, $2, 1, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16,
                   $17, $18, $19, $20::float8::numeric, $21::float8::numeric,
                   $22::float8::numeric, $23::float8::numeric, $24, $25::float8::numeric,
                   $26::float8::numeric, $27, $2)"#,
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
/// read's inventory, preserving `alertState` and removing gone commitments only when the list
/// completed across covered accounts.
#[allow(clippy::too_many_arguments)]
pub async fn write_commitments(
    pool: &PgPool,
    project_id: Uuid,
    provider: &str,
    inventory: &CommitmentInventoryRead,
    account_rows: &HashMap<String, Uuid>,
    accounts_read: &HashSet<String>,
    fallback_account_id: Option<&str>,
    now: DateTime<Utc>,
) -> Result<CommitmentWriteResult, sqlx::Error> {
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
        for row in &existing {
            if !row.commitment_id.is_empty()
                && !seen.contains(&row.commitment_id)
                && covered_rows.contains(&row.cloud_account_id)
            {
                let state = CommitmentAlertState::read(row.alert_state.as_ref());
                for alert_id in [state.expiry_alert_id, state.under_use_alert_id]
                    .into_iter()
                    .flatten()
                {
                    if !alert_id.is_empty() {
                        result.orphaned_alert_ids.push(alert_id);
                    }
                }
                gone_ids.push(row.id);
            }
        }
        if !gone_ids.is_empty() {
            sqlx::query(r#"DELETE FROM "CloudCommitment" WHERE "_id" = ANY($1)"#)
                .bind(&gone_ids)
                .execute(pool)
                .await?;
            result.removed = gone_ids.len();
        }
    }

    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn now() -> Result<DateTime<Utc>, Box<dyn std::error::Error>> {
        Utc.with_ymd_and_hms(2026, 11, 20, 12, 0, 0)
            .single()
            .ok_or_else(|| "valid date".into())
    }

    #[test]
    fn aws_attributes_plan_types_states_and_endpoints_match_node() -> TestResult {
        let mut attrs = Map::new();
        attrs.insert("endDateTime".to_string(), json!("2026-12-20"));
        attrs.insert("PaymentOption".to_string(), json!("No Upfront"));
        attrs.insert(String::new(), json!("0123"));
        attrs.insert("AccountName".to_string(), Value::Null);
        assert_eq!(read_aws_attribute(&attrs, &["EndDateTime"]), "2026-12-20");
        assert_eq!(read_aws_attribute(&attrs, &["AccountId", ""]), "0123");
        assert_eq!(read_aws_attribute(&attrs, &["AccountName"]), "");

        assert_eq!(
            describe_aws_savings_plan_type("ComputeSavingsPlans"),
            "Compute Savings Plans"
        );
        assert_eq!(
            describe_aws_savings_plan_type("Compute"),
            "Compute Savings Plans"
        );
        assert_eq!(
            describe_aws_savings_plan_type("EC2Instance"),
            "EC2 Instance Savings Plans"
        );
        assert_eq!(
            describe_aws_savings_plan_type("SageMaker"),
            "SageMaker Savings Plans"
        );
        assert_eq!(describe_aws_savings_plan_type(""), "Savings Plans");

        assert_eq!(
            read_aws_savings_plan_state("active"),
            CommitmentState::Active
        );
        assert_eq!(
            read_aws_savings_plan_state("queued"),
            CommitmentState::Queued
        );
        assert_eq!(
            read_aws_savings_plan_state("payment-pending"),
            CommitmentState::Pending
        );
        assert_eq!(
            read_aws_savings_plan_state("retired"),
            CommitmentState::Retired
        );
        assert_eq!(
            read_aws_reservation_state("Active"),
            CommitmentState::Active
        );
        assert_eq!(
            read_aws_reservation_state("Expired"),
            CommitmentState::Expired
        );
        assert_eq!(
            read_aws_reservation_state("retired"),
            CommitmentState::Retired
        );

        assert_eq!(
            aws_savings_plans_endpoint("us-east-1"),
            (
                "savingsplans.amazonaws.com".to_string(),
                "us-east-1".to_string()
            )
        );
        assert_eq!(
            aws_savings_plans_endpoint("cn-northwest-1"),
            (
                "savingsplans.cn-northwest-1.amazonaws.com.cn".to_string(),
                "cn-northwest-1".to_string()
            )
        );

        let week = aws_commitment_week_window(now()?);
        assert_eq!(day_text(week.0), "2026-11-12");
        assert_eq!(day_text(week.1), "2026-11-19");

        let (state, message) = describe_aws_commitment_inventory_failure(&ReadError::Cloud(
            CloudError::from_status("denied", 403, String::new()),
        ));
        assert_eq!(state, CostState::NotAllowed);
        assert!(message.contains("ce:GetSavingsPlansUtilizationDetails"));
        assert!(message.contains("savingsplans:DescribeSavingsPlans"));
        Ok(())
    }

    #[test]
    fn aws_record_building_handles_plans_queued_plans_and_reservations() -> TestResult {
        let plan_arn =
            "arn:aws:savingsplans::210987654321:savingsplan/0a1b2c3d-0000-4000-8000-0000000000a1";
        let queued_arn =
            "arn:aws:savingsplans::210987654321:savingsplan/0a1b2c3d-0000-4000-8000-0000000000a2";

        let mut month = OrderedPlans::default();
        month.insert(AwsSavingsPlanDetail {
            arn: plan_arn.to_string(),
            attributes: object(Some(&json!({
                "AccountId": "210987654321",
                "StartDateTime": "2025-12-20T00:00:00.000Z",
                "EndDateTime": "2026-12-20T00:00:00.000Z",
                "PaymentOption": "All Upfront",
                "PurchaseTerm": "1yr",
                "RecurringHourlyFee": "0",
                "SavingsPlansType": "ComputeSavingsPlans",
                "UpfrontFee": "87600",
            })))
            .clone(),
            utilization: object(Some(&json!({
                "TotalCommitment": "7200",
                "UsedCommitment": "7200",
                "UnusedCommitment": "0",
                "UtilizationPercentage": "100",
            })))
            .clone(),
            savings: object(Some(&json!({
                "NetSavings": "2700",
                "OnDemandCostEquivalent": "9900",
            })))
            .clone(),
            amortized: object(Some(&json!({
                "TotalAmortizedCommitment": "7200",
            })))
            .clone(),
        });

        let mut week = OrderedPlans::default();
        week.insert(AwsSavingsPlanDetail {
            arn: plan_arn.to_string(),
            attributes: Map::new(),
            utilization: object(Some(&json!({
                "TotalCommitment": "1680",
                "UsedCommitment": "1680",
                "UnusedCommitment": "0",
                "UtilizationPercentage": "100",
            })))
            .clone(),
            savings: Map::new(),
            amortized: Map::new(),
        });

        let described = vec![
            AwsDescribedSavingsPlan {
                arn: plan_arn.to_string(),
                id: "0a1b2c3d-0000-4000-8000-0000000000a1".to_string(),
                state: "active".to_string(),
                start: "2025-12-20T00:00:00.000Z".to_string(),
                end: "2026-12-20T00:00:00.000Z".to_string(),
                commitment: Some(10.0),
                upfront_payment_amount: Some(87600.0),
                recurring_payment_amount: Some(0.0),
                payment_option: "All Upfront".to_string(),
                term_duration_in_seconds: Some(31_536_000.0),
                savings_plan_type: "Compute".to_string(),
                region: String::new(),
                ec2_instance_family: String::new(),
                currency: "USD".to_string(),
            },
            AwsDescribedSavingsPlan {
                arn: queued_arn.to_string(),
                id: "0a1b2c3d-0000-4000-8000-0000000000a2".to_string(),
                state: "queued".to_string(),
                start: "2026-12-20T00:00:00.000Z".to_string(),
                end: "2027-12-20T00:00:00.000Z".to_string(),
                commitment: Some(8.0),
                upfront_payment_amount: Some(0.0),
                recurring_payment_amount: Some(8.0),
                payment_option: "No Upfront".to_string(),
                term_duration_in_seconds: Some(31_536_000.0),
                savings_plan_type: "Compute".to_string(),
                region: String::new(),
                ec2_instance_family: String::new(),
                currency: "USD".to_string(),
            },
        ];

        let reservations = vec![AwsReservationDetail {
            subscription_id: "353571154".to_string(),
            service: "Amazon Elastic Compute Cloud - Compute".to_string(),
            attributes: object(Some(&json!({
                "": "0123456789",
                "AvailabilityZone": "us-west-2a",
                "EndDateTime": "2027-09-20T04:06:02.000Z",
                "InstanceType": "t2.nano",
                "NumberOfInstances": "3",
                "OfferingType": "Standard",
                "Platform": "Linux/UNIX",
                "Region": "us-west-2",
                "StartDateTime": "2024-09-20T04:06:03.000Z",
                "SubscriptionStatus": "Active",
                "SubscriptionType": "Partial Upfront",
            })))
            .clone(),
            utilization: object(Some(&json!({
                "UtilizationPercentage": 60,
                "TotalAmortizedFee": "90",
                "AmortizedUpfrontFee": "45",
                "AmortizedRecurringFee": "45",
                "RICostForUnusedHours": "36",
                "OnDemandCostOfRIHoursUsed": "81",
                "NetRISavings": "-9",
            })))
            .clone(),
        }];
        let mut reservations_week = HashMap::new();
        reservations_week.insert(
            "Amazon Elastic Compute Cloud - Compute|353571154".to_string(),
            AwsReservationDetail {
                subscription_id: "353571154".to_string(),
                service: "Amazon Elastic Compute Cloud - Compute".to_string(),
                attributes: Map::new(),
                utilization: object(Some(&json!({
                    "UtilizationPercentage": 60,
                    "TotalAmortizedFee": "21",
                    "RICostForUnusedHours": "8.4",
                })))
                .clone(),
            },
        );

        let records = build_aws_commitment_records(&AwsCommitmentBuildInput {
            savings_plans: &month,
            savings_plans_week: &week,
            reservations: &reservations,
            reservations_week: &reservations_week,
            described: &described,
            read_account_id: "111111111111",
            is_organization: true,
            window_days: 30,
        });
        assert_eq!(records.len(), 3);

        let active_plan = &records[0];
        assert_eq!(active_plan.account_id, "210987654321");
        assert_eq!(active_plan.commitment_type, "Compute Savings Plans");
        assert_eq!(active_plan.scope, Some(CommitmentScope::Shared));
        assert_eq!(active_plan.term_months, Some(12));
        assert_eq!(active_plan.payment_option, Some("all-upfront"));
        assert_eq!(active_plan.hourly_commitment, Some(10.0));
        assert_eq!(active_plan.upfront_cost, Some(87600.0));
        assert_eq!(active_plan.utilization_percent, Some(100.0));
        assert_eq!(active_plan.week_utilization_percent, Some(100.0));
        let figures = active_plan.figures.as_ref().ok_or("plan figures")?;
        assert_eq!(figures.commitment_cost, Some(7200.0));
        assert_eq!(figures.net_savings, Some(2700.0));
        assert_eq!(figures.week_commitment_cost, Some(1680.0));

        let queued = &records[1];
        assert_eq!(queued.commitment_id, queued_arn);
        assert_eq!(queued.state, CommitmentState::Queued);
        assert_eq!(queued.hourly_commitment, Some(8.0));
        assert_eq!(queued.payment_option, Some("no-upfront"));
        assert!(queued.figures.is_none());

        let ri = &records[2];
        assert_eq!(ri.account_id, "0123456789");
        assert_eq!(
            ri.commitment_id,
            "Amazon Elastic Compute Cloud - Compute/353571154"
        );
        assert_eq!(
            ri.commitment_type,
            "Amazon Elastic Compute Cloud - Compute (Standard)"
        );
        assert_eq!(ri.covers, "3 × t2.nano, Linux/UNIX, us-west-2a");
        assert_eq!(ri.term_months, Some(36));
        assert_eq!(ri.payment_option, Some("partial-upfront"));
        assert_eq!(ri.quantity, Some(3.0));
        let ri_figures = ri.figures.as_ref().ok_or("ri figures")?;
        assert_eq!(ri_figures.used_cost, Some(54.0));
        assert_eq!(ri_figures.unused_cost, Some(36.0));
        assert_eq!(ri_figures.week_unused_cost, Some(8.4));
        Ok(())
    }

    #[test]
    fn azure_reservation_savings_plan_and_scope_match_node() -> TestResult {
        let now = now()?;
        let sub = "20000000-0000-0000-0000-000000000005";
        let reservation_item = json!({
            "name": "ord/res",
            "id": "/providers/microsoft.capacity/reservationOrders/ord/reservations/res",
            "location": "westus",
            "sku": { "name": "Standard_D1" },
            "properties": {
                "appliedScopeType": "Shared",
                "displayName": "VM_RI_07-21-2020_12-06",
                "effectiveDateTime": "2024-12-21T22:46:32.7632798Z",
                "expiryDateTime": "2026-12-21T22:46:32.7632798Z",
                "provisioningState": "Succeeded",
                "quantity": 2,
                "renew": false,
                "reservedResourceType": "VirtualMachines",
                "term": "P3Y",
                "utilization": {
                    "aggregates": [
                        { "grain": 1, "value": 100 },
                        { "grain": 7, "value": 55 },
                        { "grain": 30, "value": 72.5 }
                    ]
                }
            }
        });
        let reservation =
            read_azure_reservation(&reservation_item, &[sub.to_string()], now).ok_or("res")?;
        assert_eq!(reservation.account_id, sub);
        assert_eq!(reservation.covers, "2 × Standard_D1");
        assert_eq!(reservation.term_months, Some(36));
        assert_eq!(reservation.payment_option, Some("all-upfront"));
        assert_eq!(reservation.utilization_percent, Some(72.5));
        assert_eq!(reservation.week_utilization_percent, Some(55.0));
        assert_eq!(reservation.state, CommitmentState::Active);
        assert!(reservation.figures.is_none());

        let plan_item = json!({
            "name": "ord/sp",
            "id": "/providers/microsoft.billingbenefits/savingsPlanOrders/ord/savingsPlans/sp",
            "sku": { "name": "Compute_Savings_Plan" },
            "properties": {
                "appliedScopeType": "Single",
                "appliedScopeProperties": {
                    "displayName": "Azure subscription 1",
                    "subscriptionId": format!("/subscriptions/{sub}")
                },
                "commitment": { "amount": 0.5, "currencyCode": "USD", "grain": "Hourly" },
                "displayName": "Compute_SavingsPlan_10-19-2025",
                "effectiveDateTime": "2025-10-19T18:05:37.1034288Z",
                "expiryDateTime": "2026-12-19T18:05:36.5252231Z",
                "provisioningState": "Succeeded",
                "billingPlan": "P1M",
                "renew": false,
                "term": "P1Y",
                "utilization": {
                    "aggregates": [
                        { "grain": 7, "value": 78 },
                        { "grain": 30, "value": 78.12 }
                    ]
                }
            }
        });
        let plan = read_azure_savings_plan(&plan_item, &[sub.to_string()], now).ok_or("plan")?;
        assert_eq!(plan.scope, Some(CommitmentScope::Account));
        assert_eq!(plan.applies_to, "Azure subscription 1");
        assert_eq!(plan.payment_option, Some("no-upfront"));
        assert_eq!(plan.hourly_commitment, Some(0.5));
        let figures = plan.figures.as_ref().ok_or("plan figures")?;
        assert_eq!(figures.commitment_cost, Some(360.0));
        assert_eq!(figures.week_commitment_cost, Some(84.0));
        assert_eq!(figures.week_unused_cost, Some(18.48));
        assert!(figures.covered_on_demand_cost.is_none());

        // Archived is skipped.
        let archived = json!({ "id": "/x", "properties": { "archived": true } });
        assert!(read_azure_reservation(&archived, &[sub.to_string()], now).is_none());

        // Scope variants.
        let rg = read_azure_commitment_scope(object(Some(&json!({
            "appliedScopeType": "Single",
            "appliedScopeProperties": {
                "resourceGroupId": format!("/subscriptions/{sub}/resourceGroups/web-prod")
            }
        }))));
        assert_eq!(rg.scope, CommitmentScope::ResourceGroup);
        assert_eq!(rg.applies_to, "web-prod");
        assert_eq!(rg.subscription_id, sub);

        let mg = read_azure_commitment_scope(object(Some(&json!({
            "appliedScopeType": "ManagementGroup",
            "appliedScopeProperties": {
                "managementGroupId": "/providers/Microsoft.Management/managementGroups/mg1",
                "displayName": "Engineering"
            }
        }))));
        assert_eq!(mg.scope, CommitmentScope::ManagementGroup);
        assert_eq!(mg.applies_to, "Engineering");
        assert_eq!(mg.subscription_id, "");
        Ok(())
    }

    #[tokio::test]
    async fn gcp_commitment_mapping_and_inventory_failures_match_node() -> TestResult {
        let commitment = object(Some(&json!({
            "name": "e2-commitment-web",
            "region": "https://www.googleapis.com/compute/v1/projects/web-prod/regions/us-central1",
            "selfLink": "https://www.googleapis.com/compute/v1/projects/web-prod/regions/us-central1/commitments/e2-commitment-web",
            "status": "ACTIVE",
            "plan": "THIRTY_SIX_MONTH",
            "startTimestamp": "2024-01-15T00:00:00.000-08:00",
            "endTimestamp": "2027-01-15T00:00:00.000-08:00",
            "resources": [
                { "type": "VCPU", "amount": "96" },
                { "type": "MEMORY", "amount": "393216" }
            ],
            "type": "GENERAL_PURPOSE_E2",
            "category": "MACHINE",
            "autoRenew": false
        })))
        .clone();

        let record = read_gcp_commitment(&commitment, "web-prod").ok_or("record")?;
        assert_eq!(record.account_id, "web-prod");
        assert_eq!(record.kind, KIND_COMMITTED_USE_DISCOUNTS);
        assert_eq!(
            record.covers,
            format!("96{NO_BREAK_SPACE}vCPU, 384{NO_BREAK_SPACE}GB memory")
        );
        assert_eq!(record.region, "us-central1");
        assert_eq!(record.term_months, Some(36));
        assert_eq!(record.payment_option, Some("no-upfront"));
        assert_eq!(record.quantity, Some(96.0));
        assert_eq!(record.state, CommitmentState::Active);
        assert!(record.figures.is_none());

        let license_covers = describe_gcp_commitment_resources(object(Some(&json!({
            "category": "LICENSE",
            "licenseResource": {
                "license": "https://www.googleapis.com/compute/v1/projects/suse-cloud/global/licenses/sles-12",
                "amount": "4"
            }
        }))));
        assert_eq!(license_covers, "4 × sles-12");

        // Partial permission refusal keeps reading other projects and marks incomplete.
        let projects = vec!["web-prod".to_string(), "data-prod".to_string()];
        let partial = read_gcp_commitment_inventory(&projects, |project| {
            let project = project.to_string();
            let commitment = commitment.clone();
            async move {
                if project == "data-prod" {
                    return Err(ReadError::Cloud(CloudError::from_status(
                        "denied",
                        403,
                        String::new(),
                    )));
                }
                Ok((vec![commitment], true))
            }
        })
        .await
        .map_err(|e| e.message)?;
        assert_eq!(partial.state, CostState::Reading);
        assert!(!partial.complete);
        assert_eq!(partial.records.len(), 1);
        let msg = partial.message.as_deref().unwrap_or_default();
        assert!(msg.contains("data-prod") && msg.contains("roles/cloudasset.viewer"));

        // All projects refused -> NotAllowed.
        let all_refused = read_gcp_commitment_inventory(&["web-prod".to_string()], |_| async {
            Err(ReadError::Cloud(CloudError::from_status(
                "denied",
                403,
                String::new(),
            )))
        })
        .await
        .map_err(|e| e.message)?;
        assert_eq!(all_refused.state, CostState::NotAllowed);
        Ok(())
    }
}
