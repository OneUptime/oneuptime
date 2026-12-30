//! What the accounts' commitments cover, and how much of them is used, over the last 30 full
//! days (`CloudCommitments`): read with the ways to spend less, once a day, and kept on each
//! account's savings summary (`savingsSummary.commitments`), which the Savings page draws.
//!
//! - AWS: Savings Plans and Reserved Instances from Cost Explorer (`AwsCommitments.ts`). An
//!   organization's management account's figures are every account's of the organization.
//! - Azure: each subscription's savings plans and reservations from Cost Management's amortized
//!   costs (`AzureCommitments.ts`), the least recently read first, at the pace the tenant's
//!   quotas allow.
//! - Google Cloud: committed use discounts from the billing export (`GcpCosts.readCommitments`,
//!   `summarizeGcpCommitmentRows`).

use super::aws::{send_json, JsonCall};
use super::azure_pacing::{query_qpu, CostReader, QueryError};
use super::records::{CostState, ReadBudget, ReadError, CLOUD_COST_DEFAULT_CURRENCY};
use super::savings::{amount, array, object, text};
use super::summary::iso;
use crate::cloud_budgets::costs::add_days;
use crate::cloud_budgets::words::round_cost;
use crate::cloud_savings::aws::{error_code, AwsKeys};
use crate::cloud_savings::cloud::{CloudError, FailureKind};
use crate::cloud_savings::clouds::Clouds;
use chrono::{DateTime, NaiveDate, Utc};
use ou_model_hooks::js;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashSet};

/// The days the figures are over: the last 30 full days (`CLOUD_COMMITMENT_WINDOW_DAYS`).
pub const CLOUD_COMMITMENT_WINDOW_DAYS: i64 = 30;

/// AWS Savings Plans; Azure savings plans.
pub const KIND_SAVINGS_PLANS: &str = "savings-plans";
/// AWS Reserved Instances; Azure reservations.
pub const KIND_RESERVATIONS: &str = "reservations";
/// Google Cloud's committed use discounts.
pub const KIND_COMMITTED_USE_DISCOUNTS: &str = "committed-use-discounts";

/// One kind of commitment's figures over the window, in the summary's currency
/// (`CloudCommitmentKindFigures`).
#[derive(Debug, Clone, PartialEq)]
pub struct KindFigures {
    /// Which kind.
    pub kind: &'static str,
    /// Spend the commitments paid for.
    pub covered_spend: f64,
    /// Spend they could have paid for that ran at on-demand rates.
    pub on_demand_spend: f64,
    /// What the commitments cost over the window; `None` when the cloud does not say.
    pub commitment_spend: Option<f64>,
    /// Of that, what paid for nothing; `None` when the cloud does not say.
    pub unused_spend: Option<f64>,
}

impl KindFigures {
    /// As a summary keeps it.
    pub fn to_json(&self) -> Value {
        let optional = |value: Option<f64>| value.map_or(Value::Null, js::number_value);
        json!({
            "kind": self.kind,
            "coveredSpend": js::number_value(self.covered_spend),
            "onDemandSpend": js::number_value(self.on_demand_spend),
            "commitmentSpend": optional(self.commitment_spend),
            "unusedSpend": optional(self.unused_spend),
        })
    }
}

/// A commitments summary (`CloudCommitmentSummary`): whether they could be read, or why not, and
/// each kind's figures.
pub fn summary(
    state: CostState,
    message: Option<&str>,
    currency: &str,
    organization: bool,
    kinds: &[KindFigures],
    now: DateTime<Utc>,
) -> Map<String, Value> {
    let mut summary = Map::new();
    summary.insert("state".to_string(), json!(state.as_str()));
    if let Some(message) = message {
        summary.insert("message".to_string(), json!(message));
    }
    summary.insert("currency".to_string(), json!(currency));
    summary.insert("days".to_string(), json!(CLOUD_COMMITMENT_WINDOW_DAYS));
    if organization {
        summary.insert("isOrganization".to_string(), Value::Bool(true));
    }
    summary.insert(
        "kinds".to_string(),
        Value::Array(kinds.iter().map(KindFigures::to_json).collect()),
    );
    summary.insert("readAt".to_string(), json!(iso(now)));
    summary
}

/// `getCloudCommitmentWindow`: the 30 full UTC days before today (Azure, Google Cloud), as its
/// first day and the day after its last.
pub fn commitment_window(now: DateTime<Utc>) -> (NaiveDate, NaiveDate) {
    let end = now.date_naive();
    (add_days(end, -CLOUD_COMMITMENT_WINDOW_DAYS), end)
}

/// `getAwsCommitmentWindow`: AWS's ends a day earlier - Cost Explorer takes an end before today
/// only.
pub fn aws_commitment_window(now: DateTime<Utc>) -> (NaiveDate, NaiveDate) {
    let end = add_days(now.date_naive(), -1);
    (add_days(end, -CLOUD_COMMITMENT_WINDOW_DAYS), end)
}

fn day(day: NaiveDate) -> String {
    day.format("%Y-%m-%d").to_string()
}

/// `getMostCommonCloudCurrency` of the counts given.
fn most_common_currency(counts: &BTreeMap<String, u64>) -> String {
    counts
        .iter()
        .max_by(|a, b| a.1.cmp(b.1).then_with(|| b.0.cmp(a.0)))
        .map_or_else(
            || CLOUD_COST_DEFAULT_CURRENCY.to_string(),
            |(currency, _)| currency.clone(),
        )
}

// ---------------------------------------------------------------------------------------------
// AWS
// ---------------------------------------------------------------------------------------------

const SAVINGS_PLANS_COVERAGE_TARGET: &str = "AWSInsightsIndexService.GetSavingsPlansCoverage";
const SAVINGS_PLANS_UTILIZATION_TARGET: &str = "AWSInsightsIndexService.GetSavingsPlansUtilization";
const RESERVATION_COVERAGE_TARGET: &str = "AWSInsightsIndexService.GetReservationCoverage";
const RESERVATION_UTILIZATION_TARGET: &str = "AWSInsightsIndexService.GetReservationUtilization";

/// The services Reserved Instances are read for (`AWS_RESERVATION_SERVICES`).
pub const AWS_RESERVATION_SERVICES: [&str; 2] = [
    "Amazon Elastic Compute Cloud - Compute",
    "Amazon Relational Database Service",
];
/// Pages of Savings Plans coverage one read takes at most (`AWS_COMMITMENT_MAX_PAGES`).
pub const AWS_COMMITMENT_MAX_PAGES: usize = 5;
/// What the role must be allowed (`AWS_COMMITMENT_ACTIONS`).
pub const AWS_COMMITMENT_ACTIONS: [&str; 4] = [
    "ce:GetSavingsPlansCoverage",
    "ce:GetSavingsPlansUtilization",
    "ce:GetReservationCoverage",
    "ce:GetReservationUtilization",
];
/// A read that ran out of its budget before the commitments.
pub const AWS_COMMITMENTS_BUDGET_SPENT: &str =
    "The read reached its limit before the commitments: they are read again tomorrow.";
/// A GovCloud account's commitments.
pub const AWS_GOV_CLOUD_COMMITMENTS: &str =
    "A GovCloud account's commitments are read from the standard AWS account it is billed through.";

/// What Cost Explorer is asked with, for the commitments.
#[derive(Debug, Clone, Copy)]
pub struct AwsCommitmentCall<'a> {
    /// The clouds' clients.
    pub clouds: &'a Clouds,
    /// The connection's credential.
    pub keys: &'a AwsKeys,
    /// Where Cost Explorer answers.
    pub region: &'a str,
    /// What the read may take.
    pub budget: &'a ReadBudget,
}

/// `isDataUnavailable`: Cost Explorer has no such data yet - no commitment of that kind.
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

/// `sendOrNothing`: Cost Explorer's answer, or nothing when it has no such data.
async fn send_or_nothing(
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

fn time_period(window: (NaiveDate, NaiveDate)) -> Value {
    json!({ "Start": day(window.0), "End": day(window.1) })
}

fn reservation_filter() -> Value {
    json!({ "Dimensions": { "Key": "SERVICE", "Values": AWS_RESERVATION_SERVICES } })
}

/// `readAwsSavingsPlans`: what Savings Plans covered of the spend they could have, and what
/// they cost and left unused.
pub async fn read_aws_savings_plans(
    call: AwsCommitmentCall<'_>,
    window: (NaiveDate, NaiveDate),
) -> Result<KindFigures, ReadError> {
    let mut covered_spend = 0.0;
    let mut on_demand_spend = 0.0;
    let mut token = String::new();
    for _ in 0..AWS_COMMITMENT_MAX_PAGES {
        let mut body = json!({ "TimePeriod": time_period(window), "Granularity": "MONTHLY" });
        if !token.is_empty() {
            body["NextToken"] = Value::from(token.as_str());
        }
        let Some(answer) = send_or_nothing(
            call,
            SAVINGS_PLANS_COVERAGE_TARGET,
            &body,
            "Savings Plans coverage request",
        )
        .await?
        else {
            break;
        };
        for raw in array(answer.get("SavingsPlansCoverages")) {
            let coverage = object(object(Some(raw)).get("Coverage"));
            covered_spend += amount(coverage.get("SpendCoveredBySavingsPlans"));
            on_demand_spend += amount(coverage.get("OnDemandCost"));
        }
        let next = text(answer.get("NextToken"));
        if next.is_empty() || next == token {
            break;
        }
        token = next;
    }
    let utilization = send_or_nothing(
        call,
        SAVINGS_PLANS_UTILIZATION_TARGET,
        &json!({ "TimePeriod": time_period(window), "Granularity": "MONTHLY" }),
        "Savings Plans utilization request",
    )
    .await?;
    let total = object(
        object(utilization.as_ref().and_then(|answer| answer.get("Total"))).get("Utilization"),
    );
    Ok(KindFigures {
        kind: KIND_SAVINGS_PLANS,
        covered_spend: round_cost(covered_spend),
        on_demand_spend: round_cost(on_demand_spend),
        commitment_spend: Some(round_cost(amount(total.get("TotalCommitment")))),
        unused_spend: Some(round_cost(amount(total.get("UnusedCommitment")))),
    })
}

/// `readAwsReservations`: what Reserved Instances covered of EC2's and RDS's on-demand spend,
/// and what they cost and left unused.
pub async fn read_aws_reservations(
    call: AwsCommitmentCall<'_>,
    window: (NaiveDate, NaiveDate),
) -> Result<KindFigures, ReadError> {
    let coverage = send_or_nothing(
        call,
        RESERVATION_COVERAGE_TARGET,
        &json!({
            "TimePeriod": time_period(window),
            "Granularity": "MONTHLY",
            "Metrics": ["Hour", "Cost"],
            "Filter": reservation_filter(),
        }),
        "reservation coverage request",
    )
    .await?;
    let total = object(coverage.as_ref().and_then(|answer| answer.get("Total")));
    let coverage_cost = object(total.get("CoverageCost"));
    let on_demand_spend = if coverage_cost.is_empty() {
        array(
            coverage
                .as_ref()
                .and_then(|answer| answer.get("CoveragesByTime")),
        )
        .iter()
        .map(|raw| {
            amount(
                object(object(object(Some(raw)).get("Total")).get("CoverageCost"))
                    .get("OnDemandCost"),
            )
        })
        .sum()
    } else {
        amount(coverage_cost.get("OnDemandCost"))
    };
    let utilization = send_or_nothing(
        call,
        RESERVATION_UTILIZATION_TARGET,
        &json!({
            "TimePeriod": time_period(window),
            "Granularity": "MONTHLY",
            "Filter": reservation_filter(),
        }),
        "reservation utilization request",
    )
    .await?;
    let used = object(utilization.as_ref().and_then(|answer| answer.get("Total")));
    Ok(KindFigures {
        kind: KIND_RESERVATIONS,
        covered_spend: round_cost(amount(used.get("OnDemandCostOfRIHoursUsed"))),
        on_demand_spend: round_cost(on_demand_spend),
        commitment_spend: Some(round_cost(amount(used.get("TotalAmortizedFee")))),
        unused_spend: Some(round_cost(amount(used.get("RICostForUnusedHours")))),
    })
}

/// `describeAwsCommitmentFailure`: why the commitments could not be read.
pub fn describe_aws_commitment_failure(error: &ReadError) -> (CostState, String) {
    match error {
        ReadError::BudgetSpent => (CostState::Failed, AWS_COMMITMENTS_BUDGET_SPENT.to_string()),
        ReadError::Cloud(error) if error.kind == FailureKind::Permission => (
            CostState::NotAllowed,
            format!(
                "The role may not read Savings Plans and Reserved Instances from Cost Explorer ({}). Run the setup command again to allow it.",
                AWS_COMMITMENT_ACTIONS.join(", ")
            ),
        ),
        ReadError::Cloud(error) => (CostState::Failed, js::slice(&error.message, 500).to_string()),
    }
}

/// `readAwsCommitments`: Savings Plans and Reserved Instances over the window, or why they could
/// not be read. A refused credential is the error.
pub async fn read_aws_commitments(
    call: AwsCommitmentCall<'_>,
    now: DateTime<Utc>,
    organization: bool,
) -> Result<Map<String, Value>, CloudError> {
    let window = aws_commitment_window(now);
    let read = async {
        let savings_plans = read_aws_savings_plans(call, window).await?;
        let reservations = read_aws_reservations(call, window).await?;
        Ok::<_, ReadError>(vec![savings_plans, reservations])
    };
    match read.await {
        Ok(kinds) => Ok(summary(
            CostState::Reading,
            None,
            CLOUD_COST_DEFAULT_CURRENCY,
            organization,
            &kinds,
            now,
        )),
        Err(ReadError::Cloud(error)) if error.kind == FailureKind::Authentication => Err(error),
        Err(error) => {
            let (state, message) = describe_aws_commitment_failure(&error);
            Ok(summary(
                state,
                Some(&message),
                CLOUD_COST_DEFAULT_CURRENCY,
                organization,
                &[],
                now,
            ))
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Azure
// ---------------------------------------------------------------------------------------------

/// Each kind, as Cost Management's pricing models and charges name it, and the services a kind
/// can cover when none of its usage was read (`KIND_PRICING_MODELS`).
const AZURE_KIND_PRICING_MODELS: [(&str, &str, &str, [&str; 4]); 2] = [
    (
        KIND_SAVINGS_PLANS,
        "SavingsPlan",
        "UnusedSavingsPlan",
        [
            "Virtual Machines",
            "Azure App Service",
            "Container Instances",
            "Functions",
        ],
    ),
    (
        KIND_RESERVATIONS,
        "Reservation",
        "UnusedReservation",
        [
            "Virtual Machines",
            "SQL Database",
            "Azure Cosmos DB",
            "Azure App Service",
        ],
    ),
];
const ON_DEMAND_PRICING_MODEL: &str = "OnDemand";

/// `buildAzureCommitmentQuery`: one amortized-cost query over the window, grouped and filtered.
pub fn build_azure_commitment_query(
    window: (NaiveDate, NaiveDate),
    grouping: &[&str],
    dimension: &str,
    values: &[&str],
) -> Value {
    json!({
        "type": "AmortizedCost",
        "timeframe": "Custom",
        "timePeriod": {
            "from": format!("{}T00:00:00Z", day(window.0)),
            "to": format!("{}T23:59:59Z", day(add_days(window.1, -1))),
        },
        "dataset": {
            "granularity": "None",
            "aggregation": { "totalCost": { "name": "Cost", "function": "Sum" } },
            "grouping": grouping.iter().map(|name| json!({ "type": "Dimension", "name": name })).collect::<Vec<_>>(),
            "filter": { "dimensions": { "name": dimension, "operator": "In", "values": values } },
        },
    })
}

/// A row of Cost Management's answer, by its columns' names in lower case.
pub type CostRow = Map<String, Value>;

/// `queryAzureCostRows`: every row of one query, by column.
async fn query_cost_rows(
    costs: &CostReader<'_>,
    subscription_id: &str,
    body: &Value,
    window: (NaiveDate, NaiveDate),
    step: &str,
) -> Result<Vec<CostRow>, QueryError> {
    let mut rows: Vec<CostRow> = Vec::new();
    let scope = format!(
        "/subscriptions/{}",
        percent_encoding::utf8_percent_encode(
            subscription_id,
            crate::cloud_savings::cloud::URI_COMPONENT
        )
    );
    let mut on_page = |properties: &Map<String, Value>| {
        let columns: Vec<String> = array(properties.get("columns"))
            .iter()
            .map(|column| text(object(Some(column)).get("name")).to_lowercase())
            .collect();
        for raw in array(properties.get("rows")) {
            let cells = raw.as_array().map_or(&[][..], Vec::as_slice);
            let mut row = Map::new();
            for (index, column) in columns.iter().enumerate() {
                if let Some(cell) = cells.get(index) {
                    row.insert(column.clone(), cell.clone());
                }
            }
            rows.push(row);
        }
    };
    costs
        .query(
            &scope,
            super::azure::COST_MANAGEMENT_API_VERSION,
            body,
            query_qpu(window.0, add_days(window.1, -1)),
            step,
            super::azure::COST_MAX_PAGES,
            &mut on_page,
        )
        .await?;
    Ok(rows)
}

/// A row's cost (`readAmount`): `cost`, else `pretaxcost`.
fn row_amount(row: &CostRow) -> f64 {
    let value = row.get("cost").or_else(|| row.get("pretaxcost"));
    let number = value.map_or(f64::NAN, js::to_number);
    if number.is_finite() {
        number
    } else {
        0.0
    }
}

fn row_word(row: &CostRow, column: &str) -> String {
    text(row.get(column))
}

/// `summarizeAzureCommitmentRows`: each kind's figures from a subscription's usage by pricing
/// model and service, and its commitments' charges, in the currency most rows are in.
pub fn summarize_azure_commitment_rows(
    usage_rows: &[CostRow],
    charge_rows: &[CostRow],
) -> (Vec<KindFigures>, String) {
    let mut currencies: BTreeMap<String, u64> = BTreeMap::new();
    for row in usage_rows.iter().chain(charge_rows) {
        let currency = row_word(row, "currency").to_uppercase();
        if !currency.is_empty() {
            *currencies.entry(currency).or_default() += 1;
        }
    }
    let currency = most_common_currency(&currencies);
    let in_currency = |row: &&CostRow| {
        let row_currency = row_word(row, "currency").to_uppercase();
        row_currency.is_empty() || row_currency == currency
    };
    let same = |a: &str, b: &str| a.to_lowercase() == b.to_lowercase();
    let kinds = AZURE_KIND_PRICING_MODELS
        .iter()
        .map(|(kind, pricing_model, unused_charge_type, services)| {
            let covered: Vec<&CostRow> = usage_rows
                .iter()
                .filter(in_currency)
                .filter(|row| same(&row_word(row, "pricingmodel"), pricing_model))
                .collect();
            let covered_services: HashSet<String> = if covered.is_empty() {
                services
                    .iter()
                    .map(|service| service.to_lowercase())
                    .collect()
            } else {
                covered
                    .iter()
                    .map(|row| row_word(row, "servicename").to_lowercase())
                    .collect()
            };
            let on_demand: f64 = usage_rows
                .iter()
                .filter(in_currency)
                .filter(|row| {
                    same(&row_word(row, "pricingmodel"), ON_DEMAND_PRICING_MODEL)
                        && covered_services.contains(&row_word(row, "servicename").to_lowercase())
                })
                .map(row_amount)
                .sum();
            let charges: Vec<&CostRow> = charge_rows
                .iter()
                .filter(in_currency)
                .filter(|row| same(&row_word(row, "pricingmodel"), pricing_model))
                .collect();
            let commitment: f64 = charges.iter().map(|row| row_amount(row)).sum();
            let unused: f64 = charges
                .iter()
                .filter(|row| same(&row_word(row, "chargetype"), unused_charge_type))
                .map(|row| row_amount(row))
                .sum();
            KindFigures {
                kind,
                covered_spend: round_cost(
                    covered
                        .iter()
                        .map(|row| row_amount(row))
                        .sum::<f64>()
                        .max(0.0),
                ),
                on_demand_spend: round_cost(on_demand.max(0.0)),
                commitment_spend: Some(round_cost(commitment.max(0.0))),
                unused_spend: Some(round_cost(unused.max(0.0))),
            }
        })
        .collect();
    (kinds, currency)
}

/// `readAzureCommitments`: a subscription's savings plans and reservations over the window, or
/// why they could not be read. A refused credential, Cost Management's limits and the read's
/// budget are the error: the subscriptions not read wait for the next read.
pub async fn read_azure_commitments(
    costs: &CostReader<'_>,
    subscription_id: &str,
    now: DateTime<Utc>,
) -> Result<Map<String, Value>, QueryError> {
    let window = commitment_window(now);
    let read = async {
        let usage = query_cost_rows(
            costs,
            subscription_id,
            &build_azure_commitment_query(
                window,
                &["PricingModel", "ServiceName"],
                "ChargeType",
                &["Usage"],
            ),
            window,
            "commitment coverage query",
        )
        .await?;
        let charges = query_cost_rows(
            costs,
            subscription_id,
            &build_azure_commitment_query(
                window,
                &["PricingModel", "ChargeType"],
                "PricingModel",
                &["SavingsPlan", "Reservation"],
            ),
            window,
            "commitment utilization query",
        )
        .await?;
        Ok::<_, QueryError>(summarize_azure_commitment_rows(&usage, &charges))
    };
    match read.await {
        Ok((kinds, currency)) => Ok(summary(
            CostState::Reading,
            None,
            &currency,
            false,
            &kinds,
            now,
        )),
        Err(QueryError::Cloud(error)) if error.kind != FailureKind::Authentication => {
            let (state, message) = super::azure::describe_cost_failure(&error);
            Ok(summary(
                state,
                Some(&message),
                CLOUD_COST_DEFAULT_CURRENCY,
                false,
                &[],
                now,
            ))
        }
        Err(error) => Err(error),
    }
}

// ---------------------------------------------------------------------------------------------
// Google Cloud
// ---------------------------------------------------------------------------------------------

/// The credits a committed use discount gives (`GCP_COMMITMENT_CREDIT_TYPES`).
pub const GCP_COMMITMENT_CREDIT_TYPES: [&str; 2] = [
    "COMMITTED_USAGE_DISCOUNT",
    "COMMITTED_USAGE_DISCOUNT_DOLLAR_BASE",
];
/// The services a committed use discount can cover, whatever the window's credits say
/// (`GCP_COMMITMENT_SERVICES`).
pub const GCP_COMMITMENT_SERVICES: [&str; 4] = [
    "Compute Engine",
    "Cloud SQL",
    "Cloud Run",
    "Kubernetes Engine",
];

/// `buildGcpCommitmentQuery`: each project's, service's and currency's usage, commitment fees
/// and committed use credits over the window.
pub fn build_gcp_commitment_query(table: &str) -> String {
    let types = GCP_COMMITMENT_CREDIT_TYPES
        .iter()
        .map(|kind| format!("'{kind}'"))
        .collect::<Vec<_>>()
        .join(", ");
    let is_fee = "STARTS_WITH(LOWER(IFNULL(sku.description, '')), 'commitment')";
    [
        "SELECT IFNULL(project.id, '') AS project_id,".to_string(),
        "IFNULL(service.description, '') AS service,".to_string(),
        "currency,".to_string(),
        format!("SUM(IF({is_fee}, 0, cost)) AS usage_cost,"),
        format!("SUM(IF({is_fee}, cost, 0)) AS fees,"),
        format!("SUM((SELECT IFNULL(SUM(credit.amount), 0) FROM UNNEST(credits) AS credit WHERE credit.type IN ({types}))) AS commitment_credits"),
        format!("FROM `{}`", js::trim(table)),
        "WHERE usage_start_time >= TIMESTAMP(@start)".to_string(),
        "AND usage_start_time < TIMESTAMP(@end)".to_string(),
        "AND _PARTITIONTIME >= TIMESTAMP_SUB(TIMESTAMP(@start), INTERVAL 1 DAY)".to_string(),
        "GROUP BY project_id, service, currency".to_string(),
        "HAVING usage_cost != 0 OR fees != 0 OR commitment_credits != 0".to_string(),
    ]
    .join(" ")
}

/// One row of the commitments query (`GcpCommitmentRow`).
#[derive(Debug, Clone, PartialEq)]
pub struct GcpCommitmentRow {
    /// The project.
    pub project_id: String,
    /// The service.
    pub service: String,
    /// The currency.
    pub currency: String,
    /// What its usage cost, fees aside.
    pub usage_cost: f64,
    /// What its commitments' fees came to.
    pub fees: f64,
    /// Its committed use credits: negative.
    pub credits: f64,
}

impl GcpCommitmentRow {
    /// A row of the query's answer, as its cells' text.
    pub fn from_cells(cells: &[String]) -> Self {
        let number = |index: usize| {
            let number = cells
                .get(index)
                .map_or(f64::NAN, |cell| js::string_to_number(cell));
            if number.is_finite() {
                number
            } else {
                0.0
            }
        };
        let cell = |index: usize| cells.get(index).cloned().unwrap_or_default();
        Self {
            project_id: cell(0),
            service: cell(1),
            currency: cell(2),
            usage_cost: number(3),
            fees: number(4),
            credits: number(5),
        }
    }
}

/// `summarizeGcpCommitmentRows`: committed use discounts' figures from one project's rows, in
/// the currency most are in.
pub fn summarize_gcp_commitment_rows(rows: &[&GcpCommitmentRow]) -> (String, KindFigures) {
    let mut currencies: BTreeMap<String, u64> = BTreeMap::new();
    for row in rows {
        if !row.currency.is_empty() {
            *currencies.entry(row.currency.to_uppercase()).or_default() += 1;
        }
    }
    let currency = most_common_currency(&currencies);
    let in_currency: Vec<&&GcpCommitmentRow> = rows
        .iter()
        .filter(|row| row.currency.is_empty() || row.currency.to_uppercase() == currency)
        .collect();
    let services: HashSet<String> = GCP_COMMITMENT_SERVICES
        .iter()
        .map(|service| (*service).to_string())
        .chain(
            in_currency
                .iter()
                .filter(|row| row.credits < 0.0)
                .map(|row| row.service.clone()),
        )
        .map(|service| service.to_lowercase())
        .collect();
    let mut covered = 0.0;
    let mut usage = 0.0;
    let mut fees = 0.0;
    for row in &in_currency {
        covered += (-row.credits).max(0.0);
        fees += row.fees.max(0.0);
        if services.contains(&row.service.to_lowercase()) {
            usage += row.usage_cost.max(0.0);
        }
    }
    (
        currency,
        KindFigures {
            kind: KIND_COMMITTED_USE_DISCOUNTS,
            covered_spend: round_cost(covered),
            on_demand_spend: round_cost((usage - covered).max(0.0)),
            commitment_spend: Some(round_cost(fees)),
            unused_spend: None,
        },
    )
}

/// What a project with no figures is told, the same for each project.
pub fn each_project(
    projects: &[String],
    state: CostState,
    message: &str,
    now: DateTime<Utc>,
) -> Vec<(String, Map<String, Value>)> {
    projects
        .iter()
        .map(|project| {
            (
                project.clone(),
                summary(
                    state,
                    Some(message),
                    CLOUD_COST_DEFAULT_CURRENCY,
                    false,
                    &[],
                    now,
                ),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::savings::tests_fixture;
    use super::*;
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::any;
    use axum::Router;
    use tokio::net::TcpListener;

    /// A query's failure, as `describeGcpCostFailure` of the costs says it.
    fn describe_gcp_commitment_failure(
        error: &ReadError,
        table: &str,
        query_project: &str,
    ) -> (CostState, String) {
        super::super::gcp::describe_cost_failure(error, table, query_project)
    }

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn fixture() -> Result<Value, Box<dyn std::error::Error>> {
        Ok(tests_fixture()?["commitmentFixture"].clone())
    }

    fn cases<'a>(
        fixture: &'a Value,
        key: &str,
    ) -> Result<&'a Vec<Value>, Box<dyn std::error::Error>> {
        fixture[key]
            .as_array()
            .ok_or_else(|| format!("the fixture has no {key}").into())
    }

    #[test]
    fn the_windows_are_nodes() -> TestResult {
        let now = DateTime::parse_from_rfc3339("2026-12-18T10:07:30.000Z")?.with_timezone(&Utc);
        let fixture = fixture()?;
        let sent = cases(&fixture, "ceSent")?;
        assert_eq!(
            time_period(aws_commitment_window(now)),
            sent[0]["body"]["TimePeriod"]
        );
        let azure = cases(&fixture, "azureQueries")?;
        // Node's own query was built over the window `getCloudCommitmentWindow` gives at `now`.
        let window = commitment_window(now);
        assert_eq!(
            build_azure_commitment_query(
                window,
                &["PricingModel", "ServiceName"],
                "ChargeType",
                &["Usage"]
            ),
            azure[0]
        );
        assert_eq!(
            build_azure_commitment_query(
                window,
                &["PricingModel", "ChargeType"],
                "PricingModel",
                &["SavingsPlan", "Reservation"]
            ),
            azure[1]
        );
        assert_eq!(
            build_gcp_commitment_query("  project.dataset.table  "),
            fixture["gcpCommitmentQuery"]
        );
        // What each Cost Explorer request asked: the bodies Node sent.
        let reservation = sent
            .iter()
            .find(|seen| seen["target"] == RESERVATION_COVERAGE_TARGET)
            .ok_or("a reservation coverage request")?;
        assert_eq!(reservation["body"]["Filter"], reservation_filter());
        Ok(())
    }

    #[test]
    fn a_failure_is_said_as_node_said_it() -> TestResult {
        let fixture = fixture()?;
        for case in cases(&fixture, "awsCommitmentFailures")? {
            let error = if case[0]["budgetSpent"] == true {
                ReadError::BudgetSpent
            } else {
                ReadError::Cloud(super::super::savings::json::error(&case[0]))
            };
            let (state, message) = describe_aws_commitment_failure(&error);
            assert_eq!(
                json!({ "state": state.as_str(), "message": message }),
                case[1]
            );
        }
        Ok(())
    }

    fn rows(value: &Value) -> Vec<CostRow> {
        value
            .as_array()
            .map(|rows| rows.iter().filter_map(Value::as_object).cloned().collect())
            .unwrap_or_default()
    }

    #[test]
    fn azures_rows_are_summed_as_node_summed_them() -> TestResult {
        let fixture = fixture()?;
        for case in cases(&fixture, "azureSummaries")? {
            let (kinds, currency) = summarize_azure_commitment_rows(
                &rows(&case[0]["usageRows"]),
                &rows(&case[0]["chargeRows"]),
            );
            assert_eq!(
                json!({ "kinds": kinds.iter().map(KindFigures::to_json).collect::<Vec<_>>(), "currency": currency }),
                case[1],
                "{}",
                case[0]
            );
        }
        Ok(())
    }

    #[test]
    fn google_clouds_rows_are_summed_as_node_summed_them() -> TestResult {
        let fixture = fixture()?;
        for case in cases(&fixture, "gcpSummaries")? {
            let read: Vec<GcpCommitmentRow> = case[0]
                .as_array()
                .ok_or("no rows")?
                .iter()
                .map(|row| GcpCommitmentRow {
                    project_id: row["projectId"].as_str().unwrap_or_default().to_string(),
                    service: row["service"].as_str().unwrap_or_default().to_string(),
                    currency: row["currency"].as_str().unwrap_or_default().to_string(),
                    usage_cost: row["usageCost"].as_f64().unwrap_or_default(),
                    fees: row["fees"].as_f64().unwrap_or_default(),
                    credits: row["credits"].as_f64().unwrap_or_default(),
                })
                .collect();
            let own: Vec<&GcpCommitmentRow> = read.iter().collect();
            let (currency, figures) = summarize_gcp_commitment_rows(&own);
            assert_eq!(
                json!({ "currency": currency, "figures": figures.to_json() }),
                case[1],
                "{}",
                case[0]
            );
        }
        Ok(())
    }

    #[test]
    fn a_summary_is_written_as_node_wrote_it() -> TestResult {
        let now = DateTime::parse_from_rfc3339("2026-12-18T10:07:30.000Z")?.with_timezone(&Utc);
        let fixture = fixture()?;
        let read = &fixture["awsCommitmentsRead"];
        let kinds: Vec<KindFigures> = read["kinds"]
            .as_array()
            .ok_or("no kinds")?
            .iter()
            .map(|kind| KindFigures {
                kind: if kind["kind"] == KIND_SAVINGS_PLANS {
                    KIND_SAVINGS_PLANS
                } else {
                    KIND_RESERVATIONS
                },
                covered_spend: kind["coveredSpend"].as_f64().unwrap_or_default(),
                on_demand_spend: kind["onDemandSpend"].as_f64().unwrap_or_default(),
                commitment_spend: kind["commitmentSpend"].as_f64(),
                unused_spend: kind["unusedSpend"].as_f64(),
            })
            .collect();
        assert_eq!(
            Value::Object(summary(CostState::Reading, None, "USD", true, &kinds, now)),
            *read
        );
        // describe_gcp_commitment_failure covers lines 793-799
        let (st, msg) = describe_gcp_commitment_failure(
            &ReadError::Cloud(CloudError::from_status("denied", 403, String::new())),
            "proj.ds.tbl",
            "proj",
        );
        assert_eq!(st, CostState::NotAllowed);
        assert!(!msg.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn azure_query_cost_rows_and_aws_coverages_by_time_fallback_coverage_push() -> TestResult
    {
        let app = Router::new().route(
            "/{*rest}",
            any(|headers: HeaderMap| async move {
                let target = headers
                    .get("x-amz-target")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or_default();
                let mut h = HeaderMap::new();
                if let Ok(v) = "0".parse() {
                    h.insert("x-ms-ratelimit-microsoft.costmanagement-qpu-consumed", v);
                }
                if target.contains("GetReservationCoverage") {
                    return (
                        StatusCode::OK,
                        h,
                        json!({
                            "CoveragesByTime": [{
                                "Total": { "CoverageCost": { "OnDemandCost": "12.50" } }
                            }]
                        })
                        .to_string(),
                    );
                }
                if target.contains("GetReservationUtilization") {
                    return (
                        StatusCode::OK,
                        h,
                        json!({
                            "Total": { "AmortizedRecurringFee": "10.00", "UnusedAmortizedFee": "1.00" }
                        })
                        .to_string(),
                    );
                }
                (
                    StatusCode::OK,
                    h,
                    json!({
                        "properties": {
                            "columns": [{"name": "Cost"}, {"name": "PricingModel"}],
                            "rows": [[45.5, "Reservation"]]
                        }
                    })
                    .to_string(),
                )
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let keys = crate::cloud_savings::aws::AwsKeys {
            access_key_id: "AKIA1234567890123456".into(),
            secret_access_key: "secret".into(),
            session_token: None,
        };
        let clouds = Clouds::local(&base, keys.clone())?;
        let budget = ReadBudget::new(30, std::time::Duration::from_secs(10));
        let win = (
            NaiveDate::from_ymd_opt(2026, 11, 1).ok_or("d1")?,
            NaiveDate::from_ymd_opt(2026, 12, 1).ok_or("d2")?,
        );

        // 1. query_cost_rows covers lines 457-464
        let costs = CostReader::new(
            &clouds,
            crate::cloud_costs::azure_pacing::Management {
                base: base.clone(),
                token: "tok".into(),
                secret: "sec".into(),
                tenant_key: format!("cmt-{}", uuid::Uuid::new_v4()),
            },
            &budget,
        );
        let rows = query_cost_rows(&costs, "sub-1", &json!({}), win, "commitments")
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert_eq!(rows.len(), 1);
        assert_eq!(row_amount(&rows[0]), 45.5);

        // 2. read_aws_reservations with CoveragesByTime (no top-level Total) covers lines 294-299
        let call = AwsCommitmentCall {
            clouds: &clouds,
            keys: &keys,
            region: "us-east-1",
            budget: &budget,
        };
        let res = read_aws_reservations(call, win)
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert_eq!(res.on_demand_spend, 12.5);

        srv.abort();
        Ok(())
    }
}
