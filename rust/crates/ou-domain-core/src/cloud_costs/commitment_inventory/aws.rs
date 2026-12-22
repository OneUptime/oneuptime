use super::*;

// ---------------------------------------------------------------------------------------------
// AWS (`Aws/AwsCommitmentInventory.ts`)
// ---------------------------------------------------------------------------------------------

pub(super) const AWS_PROVIDER_TITLE: &str = "AWS";
pub(super) const SAVINGS_PLANS_DETAILS_TARGET: &str =
    "AWSInsightsIndexService.GetSavingsPlansUtilizationDetails";
pub(super) const RESERVATION_UTILIZATION_TARGET: &str =
    "AWSInsightsIndexService.GetReservationUtilization";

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

pub(super) fn arn_tail(arn: &str) -> String {
    match arn.rfind('/') {
        Some(slash) => arn[slash + 1..].to_string(),
        None => arn.to_string(),
    }
}

pub(super) fn arn_account(arn: &str) -> String {
    let parts: Vec<&str> = arn.split(':').collect();
    if parts.len() >= 5 {
        parts[4].to_string()
    } else {
        String::new()
    }
}

pub(super) fn day_text(date: NaiveDate) -> String {
    date.format("%Y-%m-%d").to_string()
}

pub(super) fn time_period(window: (NaiveDate, NaiveDate)) -> Value {
    json!({ "Start": day_text(window.0), "End": day_text(window.1) })
}

pub(super) fn is_data_unavailable(error: &ReadError) -> bool {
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

pub(super) async fn send_ce_or_nothing(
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

pub(super) fn months_between(
    start: Option<DateTime<Utc>>,
    end: Option<DateTime<Utc>>,
) -> Option<i32> {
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
    pub(super) order: Vec<String>,
    pub(super) by_arn: HashMap<String, AwsSavingsPlanDetail>,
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

fn build_aws_savings_plan_record(
    detail: &AwsSavingsPlanDetail,
    described: Option<&AwsDescribedSavingsPlan>,
    input: &AwsCommitmentBuildInput<'_>,
    scope: CommitmentScope,
    window_hours: f64,
) -> CommitmentRecord {
    let attributes = &detail.attributes;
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

    CommitmentRecord {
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
            .or_else(|| read_optional_amount_str(&read_aws_attribute(attributes, &["UpfrontFee"]))),
        recurring_hourly_cost: described
            .and_then(|plan| plan.recurring_payment_amount)
            .or_else(|| {
                read_optional_amount_str(&read_aws_attribute(attributes, &["RecurringHourlyFee"]))
            }),
        currency,
        utilization_percent: read_optional_amount(detail.utilization.get("UtilizationPercentage")),
        week_utilization_percent: week
            .and_then(|w| read_optional_amount(w.utilization.get("UtilizationPercentage"))),
        figures: Some(CommitmentFigures {
            days: input.window_days,
            commitment_cost: read_optional_amount(detail.amortized.get("TotalAmortizedCommitment"))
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
    }
}

fn build_aws_described_plan_record(
    plan: &AwsDescribedSavingsPlan,
    read_account_id: &str,
    scope: CommitmentScope,
) -> CommitmentRecord {
    let account_id = {
        let from_arn = arn_account(&plan.arn);
        if from_arn.is_empty() {
            read_account_id.to_string()
        } else {
            from_arn
        }
    };
    let currency = if plan.currency.is_empty() {
        CLOUD_COST_DEFAULT_CURRENCY.to_string()
    } else {
        plan.currency.clone()
    };
    CommitmentRecord {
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
    }
}

fn build_aws_reservation_record(
    reservation: &AwsReservationDetail,
    input: &AwsCommitmentBuildInput<'_>,
    scope: CommitmentScope,
    window_hours: f64,
) -> CommitmentRecord {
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

    CommitmentRecord {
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
    }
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
        let described = described_by_arn.get(detail.arn.as_str()).copied();
        records.push(build_aws_savings_plan_record(
            detail,
            described,
            input,
            scope,
            window_hours,
        ));
    }

    // Plans Cost Explorer does not list yet: queued to start, or awaiting payment.
    for plan in input.described {
        if input.savings_plans.contains(&plan.arn) {
            continue;
        }
        records.push(build_aws_described_plan_record(
            plan,
            input.read_account_id,
            scope,
        ));
    }

    for reservation in input.reservations {
        records.push(build_aws_reservation_record(
            reservation,
            input,
            scope,
            window_hours,
        ));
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud_savings::aws::AwsKeys;
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::any;
    use axum::Router;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn aws_commitment_inventory_reads_plans_reservations_and_classifies_failures(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Failure classifiers
        assert_eq!(
            describe_aws_commitment_inventory_failure(&ReadError::BudgetSpent).0,
            CostState::Failed
        );
        assert_eq!(
            describe_aws_commitment_inventory_failure(&ReadError::Cloud(CloudError {
                kind: FailureKind::Permission,
                ..CloudError::settings("denied")
            }))
            .0,
            CostState::NotAllowed
        );
        assert_eq!(
            describe_aws_commitment_inventory_failure(&ReadError::Cloud(CloudError::settings(
                "other"
            )))
            .0,
            CostState::Failed
        );

        let desc_mode = Arc::new(AtomicUsize::new(0));
        let dm = desc_mode.clone();
        let app = Router::new().route(
            "/{*rest}",
            any(move |headers: HeaderMap, body: String| {
                let dm = dm.clone();
                async move {
                    let target = headers
                        .get("x-amz-target")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    if target.ends_with(".GetSavingsPlansUtilizationDetails") {
                        return (
                            StatusCode::OK,
                            HeaderMap::new(),
                            json!({
                                "SavingsPlansUtilizationDetails": [{
                                    "SavingsPlanArn": "arn:aws:savingsplans::123456789012:savingsplan/sp-1",
                                    "Attributes": {
                                        "Region": "us-east-1",
                                        "InstanceFamily": "m6i",
                                        "SavingsPlansType": "ComputeSavingsPlans",
                                        "PaymentOption": "No Upfront",
                                        "PurchaseTerm": "1yr",
                                        "StartDateTime": "2026-01-01T00:00:00Z",
                                        "EndDateTime": "2027-01-01T00:00:00Z"
                                    },
                                    "Utilization": {
                                        "TotalCommitment": "720.0",
                                        "UsedCommitment": "600.0",
                                        "UnusedCommitment": "120.0",
                                        "UtilizationPercentage": "83.33"
                                    },
                                    "Savings": {
                                        "NetSavings": "180.0",
                                        "OnDemandCostEquivalent": "900.0"
                                    }
                                }]
                            })
                            .to_string(),
                        );
                    }
                    if target.ends_with(".GetReservationUtilization") {
                        if body.contains("Amazon Elastic Compute Cloud") {
                            return (
                                StatusCode::OK,
                                HeaderMap::new(),
                                json!({
                                    "UtilizationsByTime": [{
                                        "Groups": [{
                                            "Key": "sub-ec2-1",
                                            "Attributes": {
                                                "subscriptionId": "sub-ec2-1",
                                                "instanceType": "m5.large",
                                                "region": "us-east-1",
                                                "platform": "Linux",
                                                "startDateTime": "2026-01-01T00:00:00Z",
                                                "endDateTime": "2027-01-01T00:00:00Z",
                                                "leaseContractLength": "1yr",
                                                "paymentOption": "All Upfront"
                                            },
                                            "Utilization": {
                                                "UtilizationPercentage": "90.0",
                                                "PurchasedHours": "720",
                                                "TotalActualHours": "648",
                                                "UnusedHours": "72",
                                                "AmortizedUpfrontFee": "100.0",
                                                "AmortizedRecurringFee": "50.0",
                                                "TotalAmortizedFee": "150.0",
                                                "NetRISavings": "80.0",
                                                "OnDemandCostOfRIHoursUsed": "230.0"
                                            }
                                        }]
                                    }]
                                })
                                .to_string(),
                            );
                        }
                        return (
                            StatusCode::OK,
                            HeaderMap::new(),
                            json!({ "UtilizationsByTime": [] }).to_string(),
                        );
                    }
                    // DescribeSavingsPlans REST endpoint
                    match dm.fetch_add(1, Ordering::SeqCst) {
                        0 => (
                            StatusCode::OK,
                            HeaderMap::new(),
                            json!({
                                "savingsPlans": [
                                    {
                                        "savingsPlanArn": "arn:aws:savingsplans::123456789012:savingsplan/sp-1",
                                        "savingsPlanId": "sp-1",
                                        "state": "active",
                                        "start": "2026-01-01T00:00:00Z",
                                        "end": "2027-01-01T00:00:00Z",
                                        "commitment": "1.0",
                                        "paymentOption": "No Upfront",
                                        "termDurationInSeconds": 31536000,
                                        "savingsPlanType": "Compute",
                                        "region": "us-east-1",
                                        "ec2InstanceFamily": "m6i",
                                        "currency": "USD"
                                    },
                                    {
                                        "savingsPlanArn": "arn:aws:savingsplans::123456789012:savingsplan/sp-queued",
                                        "savingsPlanId": "sp-queued",
                                        "state": "queued",
                                        "start": "2027-01-01T00:00:00Z",
                                        "end": "2028-01-01T00:00:00Z",
                                        "commitment": "2.0",
                                        "paymentOption": "All Upfront",
                                        "termDurationInSeconds": 31536000,
                                        "savingsPlanType": "EC2Instance",
                                        "region": "us-east-1",
                                        "ec2InstanceFamily": "c6i",
                                        "currency": "USD"
                                    }
                                ]
                            })
                            .to_string(),
                        ),
                        1 => {
                            let mut h = HeaderMap::new();
                            if let Ok(v) = "AccessDeniedException".parse() {
                                h.insert("x-amzn-errortype", v);
                            }
                            (StatusCode::FORBIDDEN, h, "denied".to_string())
                        }
                        _ => (StatusCode::INTERNAL_SERVER_ERROR, HeaderMap::new(), "err".to_string()),
                    }
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let keys = AwsKeys {
            access_key_id: "AKIAEXAMPLE".into(),
            secret_access_key: "SECRETEXAMPLE".into(),
            session_token: None,
        };
        let clouds = Clouds::local(&base, keys.clone())?;
        let budget = ReadBudget::new(200, std::time::Duration::from_secs(10));
        let call = AwsCommitmentCall {
            clouds: &clouds,
            keys: &keys,
            region: "us-east-1",
            budget: &budget,
        };
        let now = DateTime::parse_from_rfc3339("2026-11-20T00:00:00Z")?.with_timezone(&Utc);

        let inv1 = read_aws_commitment_inventory(call, now, "123456789012", true)
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert_eq!(inv1.state, CostState::Reading);
        assert!(inv1.message.is_none());
        assert_eq!(inv1.records.len(), 3); // sp-1 + queued sp-queued + EC2 RI

        let inv2 = read_aws_commitment_inventory(call, now, "123456789012", false)
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert!(inv2
            .message
            .as_deref()
            .is_some_and(|m| m.contains("DescribeSavingsPlans")));

        let inv3 = read_aws_commitment_inventory(call, now, "123456789012", false)
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert!(inv3.message.is_some());
        Ok(())
    }
}
