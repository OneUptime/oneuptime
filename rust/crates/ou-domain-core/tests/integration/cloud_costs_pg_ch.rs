//! Live PostgreSQL + ClickHouse tests of what a cloud connection's read (`CloudConnection:Read`)
//! reads of its accounts' costs (#14468), against a fake cloud, as Node's
//! `CloudConnectionLanes.runCosts` read them:
//! - an AWS account's costs come from Cost Explorer on each basis: kept in `CloudCostV1`,
//!   summed up on the account (`costSummary`), and the project's budgets are checked against
//!   them. A read within twelve hours leaves them alone; a refused credential fails the read
//!   and keeps what was read before;
//! - the first read that finds costs brings the months before too, however many found none; one
//!   that is more than a read takes comes in parts (#18726);
//! - the accounts of an organization that a connection reads now, and a project it reads later,
//!   have the months before too (#19200);
//! - a Google Cloud project's costs come from its billing export to BigQuery, with its labels;
//! - an Azure subscription's costs come from Cost Management - amortized at every read, actual
//!   once a day - each cost given its resource's Region; a subscription Cost Management's limits
//!   put off is queued, says when it is read, and is read then;
//! - once a day, the ways to spend less each cloud recommends - AWS Cost Optimization Hub,
//!   Azure Advisor, Google Cloud's Recommender - are kept in step as Node's
//!   `CloudConnectionLanes.runSavings` kept them: a recommendation read again is brought up to
//!   date and linked to its resource, one no longer made is removed (OneUptime's own are not),
//!   and each account's summary counts what it holds; a recommender that refuses says so.

use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;
use base64::Engine as _;
use chrono::{DateTime, Datelike, Duration, NaiveDate, NaiveTime, SecondsFormat, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_ch::{testing::fresh_clickhouse, ClickHouseClient};
use ou_db_pg::{testing::fresh_pool, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_core::cloud_costs::azure_pacing::forget_pacers;
use ou_domain_core::cloud_costs::records::cost_window;
use ou_domain_core::cloud_savings::aws::{external_id_for_project, AwsKeys};
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_core::infra_jobs::connection_reads::{read_single_cloud_connection, CloudReading};
use ou_domain_incidents::hooks::{register_model_hooks, IncidentsHookDeps};
use ou_jobs::PgJobQueue;
use ou_model_hooks::{register_model_hooks as register_base_model_hooks, ModelHookDeps};
use ou_testkit::or_skip;
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use uuid::Uuid;

type AnyError = Box<dyn std::error::Error + Send + Sync>;
type TestResult = Result<(), AnyError>;
/// What a test reads of a savings change after the bill: its resource, its measurement, and its
/// daily cost before and after with the monthly saving it made.
type Measured = (String, String, Option<f64>, Option<f64>, Option<f64>);

const SECRET: &str = "cloud-costs-test-secret";
const AWS_ACCOUNT: &str = "123456789012";
/// The other account of `AWS_ACCOUNT`'s organization.
const AWS_MEMBER: &str = "210987654321";
const GCP_PROJECT: &str = "office-dev-1";
const SUBSCRIPTION: &str = "0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0";
const SUBSCRIPTION_B: &str = "1a2b3c4d-5e6f-4a1b-8c2d-3e4f5a6b7c8d";
const VM: &str = "/subscriptions/0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0/resourcegroups/web/providers/microsoft.compute/virtualmachines/web-01";
const BILLING_EXPORT: &str = "billing-admin.billing.gcp_billing_export_v1_0A1B2C_3D4E5F_6A7B8C";

// ---------------------------------------------------------------------------------------
// The fake cloud
// ---------------------------------------------------------------------------------------

/// A request the fake cloud was sent.
#[derive(Debug, Clone)]
struct Seen {
    path: String,
    /// The AWS JSON API operation (`x-amz-target`).
    target: String,
    body: String,
}

/// One group of one day, as Cost Explorer answers it.
#[derive(Debug, Clone)]
struct AwsCost {
    day: String,
    service: &'static str,
    region: &'static str,
    billed: f64,
    amortized: f64,
    net: f64,
}

/// One day's cost of one resource, the same on every basis, as Cost Explorer answers it.
#[derive(Debug, Clone)]
struct AwsResourceCost {
    day: String,
    service: &'static str,
    resource: &'static str,
    amount: f64,
}

#[derive(Default)]
struct FakeCloud {
    seen: Mutex<Vec<Seen>>,
    /// The external id the connections' roles trust.
    external_id: Mutex<String>,
    aws_costs: Mutex<Vec<AwsCost>>,
    /// The costs of `AWS_MEMBER`, on the bill of `AWS_ACCOUNT`.
    aws_member_costs: Mutex<Vec<AwsCost>>,
    /// Costs per resource; `None` while resource-level data is not turned on.
    aws_resource_costs: Mutex<Option<Vec<AwsResourceCost>>>,
    /// The error Cost Explorer answers with, by its code.
    cost_error: Mutex<Option<&'static str>>,
    /// The most days whose costs fit in the pages one read takes; any number when `None`.
    cost_days_at_once: Mutex<Option<i64>>,
    /// The billing export's rows, each as its cells.
    gcp_rows: Mutex<Vec<Vec<String>>>,
    /// Cost Management's costs.
    azure_costs: Mutex<Vec<AzureCost>>,
    /// Subscriptions whose own request limit is spent: answered 429 for 50 minutes.
    azure_limited: Mutex<Vec<String>>,
    /// Cost Optimization Hub's recommendations, a page each.
    aws_recommendations: Mutex<Vec<Vec<Value>>>,
    /// Cost Optimization Hub refuses the role.
    refuse_recommendations: Mutex<bool>,
    /// Azure Advisor's recommendations, by subscription.
    azure_recommendations: Mutex<Vec<(String, Value)>>,
    /// The Recommender's recommendations, by recommender.
    gcp_recommendations: Mutex<Vec<(String, Value)>>,
}

/// One day's cost of one resource and service of a subscription, in one dataset.
#[derive(Debug, Clone)]
struct AzureCost {
    subscription: &'static str,
    /// `AmortizedCost` or `ActualCost`.
    kind: &'static str,
    day: NaiveDate,
    resource: &'static str,
    service: &'static str,
    cost: f64,
}

impl FakeCloud {
    /// The Cost Explorer requests, in order, as their JSON bodies.
    fn cost_requests(&self) -> Vec<Value> {
        self.seen
            .lock()
            .iter()
            .filter(|seen| seen.target == "AWSInsightsIndexService.GetCostAndUsage")
            .filter_map(|seen| serde_json::from_str(&seen.body).ok())
            .collect()
    }

    /// The requests for costs per resource, as their JSON bodies.
    fn resource_cost_requests(&self) -> Vec<Value> {
        self.seen
            .lock()
            .iter()
            .filter(|seen| seen.target == "AWSInsightsIndexService.GetCostAndUsageWithResources")
            .filter_map(|seen| serde_json::from_str(&seen.body).ok())
            .collect()
    }

    /// The Cost Management queries of a subscription, as their JSON bodies.
    fn cost_queries(&self, subscription: &str) -> Vec<Value> {
        let path =
            format!("/azure/subscriptions/{subscription}/providers/Microsoft.CostManagement/query");
        self.seen
            .lock()
            .iter()
            .filter(|seen| seen.path == path)
            .filter_map(|seen| serde_json::from_str::<Value>(&seen.body).ok())
            // A commitments' query is over the whole window.
            .filter(|query| query["dataset"]["granularity"] != "None")
            .collect()
    }

    /// The Cost Management queries of a subscription's commitments, as their JSON bodies.
    fn commitment_queries(&self, subscription: &str) -> Vec<Value> {
        let path =
            format!("/azure/subscriptions/{subscription}/providers/Microsoft.CostManagement/query");
        self.seen
            .lock()
            .iter()
            .filter(|seen| seen.path == path)
            .filter_map(|seen| serde_json::from_str::<Value>(&seen.body).ok())
            .filter(|query| query["dataset"]["granularity"] == "None")
            .collect()
    }

    /// The Cost Optimization Hub requests, in order: their operation and JSON body.
    fn recommendation_requests(&self) -> Vec<(String, Value)> {
        self.seen
            .lock()
            .iter()
            .filter(|seen| seen.target.starts_with("CostOptimizationHubService."))
            .map(|seen| {
                (
                    seen.target.clone(),
                    serde_json::from_str(&seen.body).unwrap_or(Value::Null),
                )
            })
            .collect()
    }

    /// The paths the Recommender was asked at.
    fn recommender_paths(&self) -> Vec<String> {
        self.seen
            .lock()
            .iter()
            .filter(|seen| seen.path.starts_with("/gcp-recommender/"))
            .map(|seen| seen.path.clone())
            .collect()
    }

    /// The billing export queries, as their JSON bodies.
    fn export_queries(&self) -> Vec<Value> {
        self.seen
            .lock()
            .iter()
            .filter(|seen| seen.path.starts_with("/gcp-bigquery/"))
            .filter_map(|seen| serde_json::from_str::<Value>(&seen.body).ok())
            // Not the commitments' own query.
            .filter(|query| !query["query"].to_string().contains("commitment_credits"))
            .collect()
    }
}

fn xml(body: String) -> Response {
    (StatusCode::OK, [("content-type", "text/xml")], body).into_response()
}

fn json_response(status: StatusCode, body: Value) -> Response {
    (status, axum::Json(body)).into_response()
}

/// The days a Cost Explorer request asks for: its first, and the one after its last.
fn asked_days(request: &Value) -> (String, String) {
    let edge = |name: &str| {
        request["TimePeriod"][name]
            .as_str()
            .unwrap_or_default()
            .to_string()
    };
    (edge("Start"), edge("End"))
}

/// How many days there are from `start` to before `end`.
fn days_between(start: &str, end: &str) -> i64 {
    let day = |text: &str| text.parse::<NaiveDate>().unwrap_or_default();
    (day(end) - day(start)).num_days()
}

/// The account a request was signed for: a session's key names it.
fn signed_account(headers: &HeaderMap) -> String {
    headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split("Credential=ASIA").nth(1))
        .and_then(|value| value.split('/').next())
        .unwrap_or(AWS_ACCOUNT)
        .to_string()
}

/// AWS' sign-in: a session of a role that trusts the project, or who the caller is.
fn security_token_service(fake: &FakeCloud, headers: &HeaderMap, body: &str) -> Response {
    let field = |name: &str| {
        url::form_urlencoded::parse(body.as_bytes())
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.into_owned())
            .unwrap_or_default()
    };
    if field("Action") != "AssumeRole" {
        let account = signed_account(headers);
        return xml(format!(
            "<GetCallerIdentityResponse><GetCallerIdentityResult><Arn>arn:aws:iam::{account}:user/reader</Arn><UserId>AIDAREADER</UserId><Account>{account}</Account></GetCallerIdentityResult></GetCallerIdentityResponse>"
        ));
    }
    if field("ExternalId") != *fake.external_id.lock() {
        let refusal = "<ErrorResponse><Error><Type>Sender</Type><Code>AccessDenied</Code><Message>User is not authorized to perform: sts:AssumeRole</Message></Error></ErrorResponse>";
        return (
            StatusCode::FORBIDDEN,
            [("content-type", "text/xml")],
            refusal,
        )
            .into_response();
    }
    let role = field("RoleArn");
    let account = role.split(':').nth(4).unwrap_or_default();
    xml(format!(
        "<AssumeRoleResponse><AssumeRoleResult><Credentials><AccessKeyId>ASIA{account}</AccessKeyId><SecretAccessKey>session-secret</SecretAccessKey><SessionToken>session-token</SessionToken><Expiration>2099-01-01T00:00:00Z</Expiration></Credentials></AssumeRoleResult></AssumeRoleResponse>"
    ))
}

/// The only account whose costs a request of Cost Explorer asks for, if it names one.
fn asked_account(request: &Value) -> Option<&str> {
    let filter = &request["Filter"];
    let parts = filter["And"].as_array();
    parts
        .map_or(std::slice::from_ref(filter), Vec::as_slice)
        .iter()
        .find(|part| part["Dimensions"]["Key"] == "LINKED_ACCOUNT")
        .and_then(|part| part["Dimensions"]["Values"][0].as_str())
}

/// Cost Explorer's answer to `GetCostAndUsage`: the groups of each day asked for, by service
/// and Region or by account and service, with the metrics the request asked for.
fn cost_and_usage(costs: &[(&str, AwsCost)], request: &Value) -> Value {
    let (start, end) = asked_days(request);
    let is_by_account = request["GroupBy"][0]["Key"] == "LINKED_ACCOUNT";
    let only = asked_account(request);
    let costs: Vec<&(&str, AwsCost)> = costs
        .iter()
        .filter(|(account, _)| only.is_none_or(|only| only == *account))
        .filter(|(_, cost)| (start.as_str()..end.as_str()).contains(&cost.day.as_str()))
        .collect();
    let metrics: Vec<String> = request["Metrics"]
        .as_array()
        .map(|metrics| {
            metrics
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let mut days: Vec<String> = costs.iter().map(|(_, cost)| cost.day.clone()).collect();
    days.sort();
    days.dedup();
    let results: Vec<Value> = days
        .iter()
        .map(|day| {
            let groups: Vec<Value> = costs
                .iter()
                .filter(|(_, cost)| &cost.day == day)
                .map(|(account, cost)| {
                    let mut figures = serde_json::Map::new();
                    for metric in &metrics {
                        let amount = match metric.as_str() {
                            "UnblendedCost" => cost.billed,
                            "AmortizedCost" => cost.amortized,
                            _ => cost.net,
                        };
                        figures.insert(
                            metric.clone(),
                            json!({"Amount": amount.to_string(), "Unit": "USD"}),
                        );
                    }
                    let keys = if is_by_account {
                        [*account, cost.service]
                    } else {
                        [cost.service, cost.region]
                    };
                    json!({"Keys": keys, "Metrics": figures})
                })
                .collect();
            json!({"TimePeriod": {"Start": day, "End": day}, "Groups": groups, "Estimated": false})
        })
        .collect();
    json!({ "ResultsByTime": results })
}

async fn handle(
    State(fake): State<Arc<FakeCloud>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let path = uri.path().to_string();
    let target = headers
        .get("x-amz-target")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let body = String::from_utf8_lossy(&body).to_string();
    fake.seen.lock().push(Seen {
        path: path.clone(),
        target: target.clone(),
        body: body.clone(),
    });
    // The connection's sign-in, and the VM that each cloud has.
    if path.starts_with("/aws/sts/") {
        return security_token_service(&fake, &headers, &body);
    }
    if target == "AWSOrganizationsV20161128.ListAccounts" {
        return json_response(
            StatusCode::OK,
            json!({"Accounts": [
                {"Id": AWS_ACCOUNT, "Name": "Management", "State": "ACTIVE"},
                {"Id": AWS_MEMBER, "Name": "Production", "State": "ACTIVE"},
            ]}),
        );
    }
    if target == "GraniteServiceVersion20100801.ListMetrics" {
        let is_of_vms = path == "/aws/monitoring/us-east-1/" && body.contains("AWS/EC2");
        let vm = json!({
            "Namespace": "AWS/EC2",
            "MetricName": "CPUUtilization",
            "Dimensions": [{ "Name": "InstanceId", "Value": "i-0000000000000001" }],
        });
        let metrics = if is_of_vms { json!([vm]) } else { json!([]) };
        return json_response(StatusCode::OK, json!({ "Metrics": metrics }));
    }
    if path.ends_with("/oauth2/v2.0/token") || path == "/gcp-token" {
        return json_response(
            StatusCode::OK,
            json!({"access_token": "fake-token", "token_type": "Bearer", "expires_in": 3600}),
        );
    }
    if path == format!("/gcp-monitoring/projects/{GCP_PROJECT}/timeSeries") {
        return json_response(
            StatusCode::OK,
            json!({"timeSeries": [{
                "metric": {"type": "compute.googleapis.com/instance/cpu/utilization"},
                "resource": {"type": "gce_instance", "labels": {"project_id": GCP_PROJECT, "instance_id": "4567", "zone": "europe-west1-b"}},
                "points": [{"interval": {"endTime": "2026-12-01T10:00:00Z"}, "value": {"doubleValue": 0.25}}],
            }]}),
        );
    }
    if path == "/azure/subscriptions" && method == Method::GET {
        return json_response(
            StatusCode::OK,
            json!({"value": [
                {"subscriptionId": SUBSCRIPTION, "displayName": "Production", "state": "Enabled"},
                {"subscriptionId": SUBSCRIPTION_B, "displayName": "Data", "state": "Enabled"},
            ]}),
        );
    }
    if let Some(subscription) = path.strip_suffix("/resources") {
        let id = format!(
            "{}/resourceGroups/web/providers/Microsoft.Compute/virtualMachines/web-01",
            subscription.trim_start_matches("/azure")
        );
        return json_response(
            StatusCode::OK,
            json!({"value": [{"id": id, "name": "web-01", "type": "Microsoft.Compute/virtualMachines", "location": "westeurope"}]}),
        );
    }
    // Cost Explorer.
    if path.starts_with("/aws/ce/") && target == "AWSInsightsIndexService.GetCostAndUsage" {
        if let Some(code) = *fake.cost_error.lock() {
            return json_response(
                StatusCode::BAD_REQUEST,
                json!({"__type": code, "message": "Cost Explorer does not answer this."}),
            );
        }
        let request: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        let (start, end) = asked_days(&request);
        let own = fake.aws_costs.lock().clone();
        let of_member = fake.aws_member_costs.lock().clone();
        let costs: Vec<(&str, AwsCost)> = own
            .into_iter()
            .map(|cost| (AWS_ACCOUNT, cost))
            .chain(of_member.into_iter().map(|cost| (AWS_MEMBER, cost)))
            .collect();
        let mut answer = cost_and_usage(&costs, &request);
        let most = *fake.cost_days_at_once.lock();
        if most.is_some_and(|most| days_between(&start, &end) > most) {
            answer["NextPageToken"] = json!(Uuid::new_v4().to_string());
        }
        return json_response(StatusCode::OK, answer);
    }
    if path.starts_with("/aws/ce/")
        && target == "AWSInsightsIndexService.GetCostAndUsageWithResources"
    {
        let Some(costs) = fake.aws_resource_costs.lock().clone() else {
            return json_response(
                StatusCode::BAD_REQUEST,
                json!({"__type": "DataUnavailableException", "Message": "Resource-level data is not available."}),
            );
        };
        let results: Vec<Value> = costs
            .iter()
            .map(|cost| {
                let figure = json!({"Amount": cost.amount.to_string(), "Unit": "USD"});
                json!({
                    "TimePeriod": {"Start": cost.day, "End": cost.day},
                    "Groups": [{
                        "Keys": [cost.service, cost.resource],
                        "Metrics": {"UnblendedCost": figure, "AmortizedCost": figure, "NetAmortizedCost": figure},
                    }],
                })
            })
            .collect();
        return json_response(StatusCode::OK, json!({ "ResultsByTime": results }));
    }
    // Cost Optimization Hub: its pages, and what a commitment would buy.
    if target == "CostOptimizationHubService.ListRecommendations" {
        if *fake.refuse_recommendations.lock() {
            return json_response(
                StatusCode::BAD_REQUEST,
                json!({"__type": "AccessDeniedException", "message": "User is not authorized to perform: cost-optimization-hub:ListRecommendations"}),
            );
        }
        let request: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        let pages = fake.aws_recommendations.lock().clone();
        let page: usize = request["nextToken"]
            .as_str()
            .and_then(|token| token.strip_prefix("page-"))
            .and_then(|page| page.parse().ok())
            .unwrap_or(0);
        let items = pages.get(page).cloned().unwrap_or_default();
        let next = if page + 1 < pages.len() {
            json!(format!("page-{}", page + 1))
        } else {
            Value::Null
        };
        return json_response(StatusCode::OK, json!({"items": items, "nextToken": next}));
    }
    if target.starts_with("AWSInsightsIndexService.Get")
        && (target.contains("SavingsPlans") || target.contains("Reservation"))
    {
        if *fake.refuse_recommendations.lock() {
            return json_response(
                StatusCode::BAD_REQUEST,
                json!({"__type": "AccessDeniedException", "message": "User is not authorized to perform: ce:GetSavingsPlansCoverage"}),
            );
        }
        let answer = match target.as_str() {
            "AWSInsightsIndexService.GetSavingsPlansCoverage" => json!({"SavingsPlansCoverages": [
                {"Coverage": {"SpendCoveredBySavingsPlans": "100", "OnDemandCost": "20"}}]}),
            "AWSInsightsIndexService.GetSavingsPlansUtilization" => {
                json!({"Total": {"Utilization": {
                "TotalCommitment": "95", "UnusedCommitment": "5"}}})
            }
            "AWSInsightsIndexService.GetReservationCoverage" => {
                json!({"Total": {"CoverageCost": {"OnDemandCost": "7"}}})
            }
            _ => {
                json!({"Total": {"OnDemandCostOfRIHoursUsed": "50", "TotalAmortizedFee": "30", "RICostForUnusedHours": "1"}})
            }
        };
        return json_response(StatusCode::OK, answer);
    }
    if target == "CostOptimizationHubService.GetRecommendation" {
        return json_response(
            StatusCode::OK,
            json!({"recommendedResourceDetails": {"computeSavingsPlans": {
                "configuration": {"term": "ThreeYears", "paymentOption": "NoUpfront", "hourlyCommitment": "0.125"},
                "costCalculation": {"pricing": {"estimatedMonthlyCommitment": 91.25}},
            }}}),
        );
    }
    // AWS Savings Plans REST API.
    if path.ends_with("/DescribeSavingsPlans") {
        return json_response(StatusCode::OK, json!({"savingsPlans": []}));
    }
    // Azure tenant commitments.
    if path == "/azure/providers/Microsoft.Capacity/reservations"
        || path == "/azure/providers/Microsoft.BillingBenefits/savingsPlans"
    {
        return json_response(StatusCode::OK, json!({"value": []}));
    }
    // Google Cloud Asset Inventory (Compute Engine commitments).
    if path.starts_with("/gcp-asset/projects/") && path.ends_with("/assets") {
        return json_response(StatusCode::OK, json!({"assets": []}));
    }
    // Azure Advisor.
    if path.starts_with("/azure/subscriptions/")
        && path.ends_with("/providers/Microsoft.Advisor/recommendations")
    {
        let subscription = path
            .trim_start_matches("/azure/subscriptions/")
            .split('/')
            .next()
            .unwrap_or_default()
            .to_string();
        let value: Vec<Value> = fake
            .azure_recommendations
            .lock()
            .iter()
            .filter(|(of, _)| *of == subscription)
            .map(|(_, recommendation)| recommendation.clone())
            .collect();
        return json_response(StatusCode::OK, json!({ "value": value }));
    }
    // Google Cloud's Recommender.
    if path.starts_with("/gcp-recommender/") {
        let recommendations: Vec<Value> = fake
            .gcp_recommendations
            .lock()
            .iter()
            .filter(|(recommender, _)| path.contains(&format!("/recommenders/{recommender}/")))
            .map(|(_, recommendation)| recommendation.clone())
            .collect();
        return json_response(StatusCode::OK, json!({"recommendations": recommendations}));
    }
    // BigQuery's billing export.
    if path == format!("/gcp-bigquery/projects/{GCP_PROJECT}/queries") && method == Method::POST {
        let request: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        let asked = |parameter: usize| {
            request["queryParameters"][parameter]["parameterValue"]["value"].as_str()
        };
        // Of the days a query asks for.
        let is_asked = |cells: &[String]| match (asked(0), asked(1), cells.first()) {
            (Some(start), Some(end), Some(day)) => (start..end).contains(&day.as_str()),
            _ => true,
        };
        let rows: Vec<Value> = fake
            .gcp_rows
            .lock()
            .iter()
            .filter(|cells| is_asked(cells))
            .map(|cells| json!({"f": cells.iter().map(|cell| json!({"v": cell})).collect::<Vec<_>>()}))
            .collect();
        return json_response(
            StatusCode::OK,
            json!({
                "jobComplete": true,
                "jobReference": {"projectId": GCP_PROJECT, "jobId": "job-1", "location": "US"},
                "rows": rows,
                "totalRows": rows.len().to_string(),
            }),
        );
    }
    // Azure Cost Management.
    if let Some(rest) = path.strip_prefix("/azure/subscriptions/") {
        let subscription = rest.split('/').next().unwrap_or_default().to_string();
        if fake.azure_limited.lock().contains(&subscription) {
            return (
                StatusCode::TOO_MANY_REQUESTS,
                [(
                    "x-ms-ratelimit-microsoft.costmanagement-entity-retry-after",
                    "3000",
                )],
                axum::Json(json!({"error": {"code": "429", "message": "Too many requests."}})),
            )
                .into_response();
        }
        let request: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        let kind = request["type"].as_str().unwrap_or_default().to_string();
        let day_of =
            |text: &str| NaiveDate::parse_from_str(text.get(0..10).unwrap_or(""), "%Y-%m-%d").ok();
        let from = request["timePeriod"]["from"].as_str().and_then(day_of);
        let to = request["timePeriod"]["to"].as_str().and_then(day_of);
        let rows: Vec<Value> = fake
            .azure_costs
            .lock()
            .iter()
            .filter(|cost| cost.subscription == subscription && cost.kind == kind)
            .filter(|cost| {
                from.is_some_and(|from| cost.day >= from) && to.is_some_and(|to| cost.day <= to)
            })
            .map(|cost| {
                let usage: i64 = cost.day.format("%Y%m%d").to_string().parse().unwrap_or(0);
                json!([
                    cost.cost,
                    cost.cost,
                    usage,
                    cost.resource,
                    cost.service,
                    "USD"
                ])
            })
            .collect();
        return (
            StatusCode::OK,
            [("x-ms-ratelimit-microsoft.costmanagement-qpu-consumed", "1")],
            axum::Json(json!({"properties": {
                "columns": [
                    {"name": "Cost", "type": "Number"},
                    {"name": "CostUSD", "type": "Number"},
                    {"name": "UsageDate", "type": "Number"},
                    {"name": "ResourceId", "type": "String"},
                    {"name": "ServiceName", "type": "String"},
                    {"name": "Currency", "type": "String"},
                ],
                "rows": rows,
                "nextLink": null,
            }})),
        )
            .into_response();
    }
    StatusCode::NOT_FOUND.into_response()
}

async fn start_fake_cloud() -> Result<(Arc<FakeCloud>, String), AnyError> {
    let fake = Arc::new(FakeCloud::default());
    let app = Router::new().fallback(handle).with_state(Arc::clone(&fake));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((fake, format!("http://{address}")))
}

// ---------------------------------------------------------------------------------------
// The world: a project, its connection, its budget
// ---------------------------------------------------------------------------------------

/// The stores a read is given, with the hooks a budget's alerts are raised through.
async fn deps_for(pool: &PgPool, clickhouse: ClickHouseClient) -> Result<ExecutorDeps, AnyError> {
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let mut hooks = PgHookRegistry::new();
    register_base_model_hooks(
        &mut hooks,
        &ModelHookDeps::default().with_postgres(pool.clone()),
    )?;
    register_model_hooks(
        &mut hooks,
        &IncidentsHookDeps::default().with_postgres(pool.clone()),
    )?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    );
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    Ok(
        ExecutorDeps::new(pool.clone(), Arc::new(service), cache.clone())
            .with_pubsub(cache)
            .with_clickhouse(clickhouse),
    )
}

struct World {
    pool: PgPool,
    clickhouse: ClickHouseClient,
    fake: Arc<FakeCloud>,
    costs: CloudReading,
    project_id: Uuid,
}

async fn world(pool: PgPool, clickhouse: ClickHouseClient) -> Result<World, AnyError> {
    let (fake, base) = start_fake_cloud().await?;
    let project_id = Uuid::new_v4();
    *fake.external_id.lock() = external_id_for_project(&project_id.to_string());
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Costs', $2)"#,
    )
    .bind(project_id)
    .bind(format!("costs-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    let deps = deps_for(&pool, clickhouse.clone()).await?;
    let costs = CloudReading {
        deps,
        clouds: Ok(Clouds::local(
            &base,
            AwsKeys {
                access_key_id: "AKIASERVER".to_string(),
                secret_access_key: "server-secret".to_string(),
                session_token: None,
            },
        )?),
        base_url: "https://oneuptime.example.com".to_string(),
    };
    Ok(World {
        pool,
        clickhouse,
        fake,
        costs,
        project_id,
    })
}

/// What a read wrote on its connection.
#[derive(Debug)]
struct Pulled {
    last_error: Option<String>,
    last_successful_pull_at: Option<DateTime<Utc>>,
    summary: Value,
    state: Value,
}

impl World {
    async fn connection(
        &self,
        provider: &str,
        config: Value,
        secrets: Value,
    ) -> Result<Uuid, AnyError> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider",
                   "config", "secrets", "isEnabled")
               VALUES ($1, 1, $2, $3, $3, $4, $5, TRUE)"#,
        )
        .bind(id)
        .bind(self.project_id)
        .bind(provider)
        .bind(config)
        .bind(ou_crypto::encrypt(&secrets.to_string(), SECRET))
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// The connection read as the worker reads it, at `now`.
    async fn read(&self, connection_id: Uuid, now: DateTime<Utc>) -> Result<Pulled, AnyError> {
        let ran =
            read_single_cloud_connection(&self.pool, connection_id, SECRET, Some(&self.costs), now)
                .await?;
        assert!(ran, "the connection is read");
        let row = sqlx::query(
            r#"SELECT "lastError", "lastSuccessfulPullAt", "lastPullResult", "pullState"
               FROM "CloudConnection" WHERE "_id" = $1"#,
        )
        .bind(connection_id)
        .fetch_one(&self.pool)
        .await?;
        Ok(Pulled {
            last_error: row.try_get("lastError")?,
            last_successful_pull_at: row.try_get("lastSuccessfulPullAt")?,
            summary: row
                .try_get::<Option<Value>, _>("lastPullResult")?
                .unwrap_or(Value::Null),
            state: row
                .try_get::<Option<Value>, _>("pullState")?
                .unwrap_or(Value::Null),
        })
    }

    /// An account's row: its id and its summary of costs.
    async fn account(&self, provider: &str, account_id: &str) -> Result<(Uuid, Value), AnyError> {
        let row = sqlx::query(
            r#"SELECT "_id", "costSummary" FROM "CloudAccount"
               WHERE "projectId" = $1 AND "provider" = $2 AND lower("accountId") = lower($3)
                 AND "deletedAt" IS NULL"#,
        )
        .bind(self.project_id)
        .bind(provider)
        .bind(account_id)
        .fetch_one(&self.pool)
        .await?;
        Ok((
            row.try_get("_id")?,
            row.try_get::<Option<Value>, _>("costSummary")?
                .unwrap_or(Value::Null),
        ))
    }

    /// The costs kept of an account, summed by service and Region: billed, amortized, net.
    async fn kept(&self, cloud_account_id: Uuid) -> Result<Vec<Value>, AnyError> {
        let sql = format!(
            "SELECT service, region, toString(toDate(day)) AS day, sum(cost) AS billed, \
             sum(amortizedCost) AS amortized, sum(netCost) AS net, any(tags) AS tags \
             FROM CloudCostV1 WHERE projectId = '{}' AND cloudAccountId = '{cloud_account_id}' \
             GROUP BY service, region, day ORDER BY day, service",
            self.project_id
        );
        Ok(self.clickhouse.query_json_rows(&sql).await?)
    }

    /// What an account's costs were billed to, over every day: a resource's id, or nothing.
    async fn billed_to(&self, cloud_account_id: Uuid) -> Result<Vec<(String, f64)>, AnyError> {
        let sql = format!(
            "SELECT resourceId, sum(cost) AS billed FROM CloudCostV1 \
             WHERE projectId = '{}' AND cloudAccountId = '{cloud_account_id}' \
             GROUP BY resourceId HAVING abs(billed) > 0.000001 ORDER BY resourceId",
            self.project_id
        );
        let rows: Vec<Value> = self.clickhouse.query_json_rows(&sql).await?;
        Ok(rows
            .iter()
            .map(|row| {
                let id = row["resourceId"].as_str().unwrap_or_default().to_string();
                (id, (number(&row["billed"]) * 1e6).round() / 1e6)
            })
            .collect())
    }

    /// The connection's settings, changed since its last read.
    async fn configure(&self, connection_id: Uuid, config: Value) -> Result<(), AnyError> {
        sqlx::query(r#"UPDATE "CloudConnection" SET "config" = $2 WHERE "_id" = $1"#)
            .bind(connection_id)
            .bind(config)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Keeps the accounts of its organization on the connection's read state, as the read of its
    /// resources does before the costs are read. These tests read no resources.
    async fn keep_organization(&self, connection_id: Uuid, ids: &[&str]) -> Result<(), AnyError> {
        let accounts: Vec<Value> = ids.iter().map(|id| json!({ "id": id })).collect();
        sqlx::query(
            r#"UPDATE "CloudConnection"
               SET "pullState" = "pullState" || jsonb_build_object('organizationAccounts', $2::jsonb)
               WHERE "_id" = $1"#,
        )
        .bind(connection_id)
        .bind(Value::Array(accounts))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn budget(&self, amount: f64) -> Result<Uuid, AnyError> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "CloudBudget" ("_id", "version", "projectId", "name", "isEnabled",
                   "scope", "monthlyAmount", "currency", "period", "fiscalYearStartMonth",
                   "alertThresholds", "alertOnProjection", "alertOnAnomaly")
               VALUES ($1, 1, $2, 'Every account', TRUE, 'allAccounts', $3::float8::numeric,
                       'USD', 'month', 1, '80,100', FALSE, FALSE)"#,
        )
        .bind(id)
        .bind(self.project_id)
        .bind(amount)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    async fn spent_this_month(&self, budget_id: Uuid) -> Result<Option<f64>, AnyError> {
        Ok(sqlx::query_scalar(
            r#"SELECT "spentThisMonth"::float8 FROM "CloudBudget" WHERE "_id" = $1"#,
        )
        .bind(budget_id)
        .fetch_one(&self.pool)
        .await?)
    }
}

fn day_of(date: NaiveDate) -> String {
    date.format("%Y-%m-%d").to_string()
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn number(value: &Value) -> f64 {
    match value {
        Value::Number(number) => number.as_f64().unwrap_or(f64::NAN),
        Value::String(text) => text.parse().unwrap_or(f64::NAN),
        _ => f64::NAN,
    }
}

fn close(value: &Value, expected: f64) -> bool {
    (number(value) - expected).abs() < 1e-6
}

/// The first of the month before `today`'s.
fn first_of_last_month(today: NaiveDate) -> NaiveDate {
    let first = today.with_day(1).unwrap_or(today);
    (first - Duration::days(1)).with_day(1).unwrap_or(first)
}

/// The first of the month two before `today`'s: where a first read of costs starts.
fn first_read_start(today: NaiveDate) -> NaiveDate {
    let last = first_of_last_month(today);
    first_of_last_month(last + Duration::days(1))
}

// ---------------------------------------------------------------------------------------
// The tests
// ---------------------------------------------------------------------------------------

/// An AWS account's first read of costs: Cost Explorer is asked for every day since the start
/// of the month before last, on each basis - charges without credits and refunds, and the net
/// cost - and each day's cost by service and Region is kept. The account gets its row and its
/// summary, the read state says when the costs were read, and the project's budget counts
/// this month's costs. A read an hour later does not ask again. A refused credential fails the
/// read, and what was read before stays.
#[tokio::test]
async fn an_aws_accounts_costs_are_read_kept_and_counted_by_its_budgets() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse().await?);
    let w = world(pool, clickhouse).await?;
    let now = Utc::now();
    let today = now.date_naive();
    let last_month = first_of_last_month(today);
    *w.fake.aws_costs.lock() = vec![
        AwsCost {
            day: day_of(last_month),
            service: "Amazon Elastic Compute Cloud - Compute",
            region: "us-east-1",
            billed: 40.0,
            amortized: 38.0,
            net: 36.0,
        },
        AwsCost {
            day: day_of(today),
            service: "Amazon Elastic Compute Cloud - Compute",
            region: "us-east-1",
            billed: 12.5,
            amortized: 11.0,
            net: 10.0,
        },
        AwsCost {
            day: day_of(today),
            service: "Amazon Simple Storage Service",
            region: "global",
            billed: 2.25,
            amortized: 2.25,
            net: 2.0,
        },
    ];
    let budget = w.budget(1_000_000.0).await?;
    let connection = w
        .connection(
            "aws",
            json!({"authMethod": "aws-access-key", "accessKeyId": "AKIAREADER0000000001"}),
            json!({"secretAccessKey": "reader-secret"}),
        )
        .await?;

    let first = w.read(connection, now).await?;
    assert_eq!(first.last_error, None);
    assert_eq!(first.summary["status"], "success", "{}", first.summary);
    assert_eq!(first.summary["accounts"], json!([AWS_ACCOUNT]));
    assert_eq!(first.summary["warnings"], json!([]));
    assert_eq!(first.state["costsReadAt"], json!(iso(now)));
    // None of the month before last: they may still come, so the next read asks for them again.
    assert_eq!(first.state["costsFoundAt"], json!(iso(now)));
    assert!(first.state.get("costsVersion").is_none());
    assert_eq!(first.state["accounts"], json!([AWS_ACCOUNT]));

    // Asked over the first read's days: billed and amortized without credits, then net.
    let asked = w.fake.cost_requests();
    assert_eq!(asked.len(), 2, "{asked:?}");
    let window =
        json!({"Start": day_of(first_read_start(today)), "End": day_of(today + Duration::days(1))});
    assert_eq!(asked[0]["TimePeriod"], window);
    assert_eq!(
        asked[0]["Metrics"],
        json!(["UnblendedCost", "AmortizedCost"])
    );
    assert_eq!(
        asked[0]["Filter"],
        json!({"Not": {"Dimensions": {"Key": "RECORD_TYPE", "Values": ["Credit", "Refund"]}}})
    );
    assert_eq!(asked[0]["Granularity"], "DAILY");
    assert_eq!(
        asked[0]["GroupBy"],
        json!([{"Type": "DIMENSION", "Key": "SERVICE"}, {"Type": "DIMENSION", "Key": "REGION"}])
    );
    assert_eq!(asked[1]["TimePeriod"], window);
    assert_eq!(asked[1]["Metrics"], json!(["NetAmortizedCost"]));
    assert!(
        asked[1].get("Filter").is_none(),
        "the net cost keeps its credits"
    );

    // Kept by day, service and Region, on each basis; a global service has no Region.
    let (account_id, summary) = w.account("aws", AWS_ACCOUNT).await?;
    let kept = w.kept(account_id).await?;
    assert_eq!(kept.len(), 3, "{kept:?}");
    assert_eq!(kept[0]["day"], json!(day_of(last_month)));
    assert_eq!(kept[0]["service"], "Amazon Elastic Compute Cloud - Compute");
    assert_eq!(kept[0]["region"], "us-east-1");
    assert!(close(&kept[0]["billed"], 40.0), "{kept:?}");
    assert!(close(&kept[0]["amortized"], 38.0), "{kept:?}");
    assert!(close(&kept[0]["net"], 36.0), "{kept:?}");
    let storage = kept
        .iter()
        .find(|row| row["service"] == "Amazon Simple Storage Service")
        .ok_or("the storage costs are kept")?;
    assert_eq!(storage["region"], "");
    assert!(close(&storage["billed"], 2.25), "{storage}");
    assert!(close(&storage["net"], 2.0), "{storage}");

    // The account's summary (billed), and the budget counting this month on the basis a
    // budget naming none watches: amortized.
    assert_eq!(summary["state"], "reading", "{summary}");
    assert_eq!(summary["currency"], "USD");
    assert!(close(&summary["monthToDate"], 14.75), "{summary}");
    assert!(close(&summary["lastMonth"], 40.0), "{summary}");
    assert_eq!(
        summary["topServices"][0]["service"],
        "Amazon Elastic Compute Cloud - Compute"
    );
    let spent = w
        .spent_this_month(budget)
        .await?
        .ok_or("the budget was checked")?;
    assert!((spent - 13.25).abs() < 1e-6, "spent {spent}");

    // An hour later the costs are not due: Cost Explorer is not asked again.
    let later = now + Duration::hours(1);
    let second = w.read(connection, later).await?;
    assert_eq!(second.summary["status"], "success");
    assert_eq!(w.fake.cost_requests().len(), 2);
    assert_eq!(second.state["costsReadAt"], json!(iso(now)));
    assert_eq!(w.kept(account_id).await?.len(), 3);

    // Thirteen hours on, the credential is refused: the read fails, and what was read stays.
    *w.fake.cost_error.lock() = Some("UnrecognizedClientException");
    let refused = w.read(connection, now + Duration::hours(13)).await?;
    assert_eq!(refused.summary["status"], "failed", "{}", refused.summary);
    assert_eq!(refused.summary["failureKind"], "authentication");
    assert_eq!(refused.summary["accounts"], json!([AWS_ACCOUNT]));
    let error = refused.last_error.ok_or("the read says why it failed")?;
    assert!(error.contains("UnrecognizedClientException"), "{error}");
    assert_eq!(
        refused
            .last_successful_pull_at
            .map(|at| at.timestamp_millis()),
        second
            .last_successful_pull_at
            .map(|at| at.timestamp_millis())
    );
    assert_eq!(refused.state["costsReadAt"], json!(iso(now)));
    assert_eq!(w.kept(account_id).await?.len(), 3);
    let (_, kept_summary) = w.account("aws", AWS_ACCOUNT).await?;
    assert!(close(&kept_summary["monthToDate"], 14.75), "{kept_summary}");
    Ok(())
}

/// Cost Explorer has nothing to give at first: the role may not read it, then nobody has turned
/// it on, and once somebody did, it has the newest costs, and those of the months before some
/// days later. Each read asks from the start of the month before last until costs of that month
/// came, and the reads after ask for the last days. A budget counts the month from its first day.
#[tokio::test]
async fn the_read_that_finds_an_aws_accounts_costs_brings_the_months_before() -> TestResult {
    const EC2: &str = "Amazon Elastic Compute Cloud - Compute";
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse().await?);
    let w = world(pool, clickhouse).await?;
    let now = Utc::now();
    let today = now.date_naive();
    let cost = |day: NaiveDate, service: &'static str, amount: f64| AwsCost {
        day: day_of(day),
        service,
        region: "us-east-1",
        billed: amount,
        amortized: amount,
        net: amount,
    };
    let budget = w.budget(1_000_000.0).await?;
    let connection = w
        .connection(
            "aws",
            json!({"authMethod": "aws-access-key", "accessKeyId": "AKIAREADER0000000001"}),
            json!({"secretAccessKey": "reader-secret"}),
        )
        .await?;
    let asked_from = |fake: &FakeCloud| {
        let requests = fake.cost_requests();
        requests.last().map(|request| asked_days(request).0)
    };
    let from_the_first = |at: DateTime<Utc>| Some(day_of(first_read_start(at.date_naive())));

    for (hours, code, state) in [
        (39, "AccessDeniedException", "not-allowed"),
        (26, "DataUnavailableException", "not-set-up"),
    ] {
        *w.fake.cost_error.lock() = Some(code);
        let at = now - Duration::hours(hours);
        let read = w.read(connection, at).await?;
        assert_eq!(read.state["costsReadAt"], json!(iso(at)));
        assert!(read.state.get("costsVersion").is_none(), "{}", read.state);
        let (_, summary) = w.account("aws", AWS_ACCOUNT).await?;
        assert_eq!(summary["state"], state, "{summary}");
        assert_eq!(asked_from(&w.fake), from_the_first(at));
    }

    // Turned on: the newest costs first.
    *w.fake.cost_error.lock() = None;
    let found_at = now - Duration::hours(13);
    let newest = found_at.date_naive();
    *w.fake.aws_costs.lock() = vec![cost(newest, EC2, 12.5)];
    let found = w.read(connection, found_at).await?;
    assert_eq!(found.state["costsFoundAt"], json!(iso(found_at)));
    assert_eq!(asked_from(&w.fake), from_the_first(found_at));
    let (account_id, summary) = w.account("aws", AWS_ACCOUNT).await?;
    assert_eq!(summary["state"], "reading", "{summary}");
    assert_eq!(w.kept(account_id).await?.len(), 1);

    // Then those of the months before.
    let month = today.with_day(1).unwrap_or(today);
    let before_last = first_read_start(today);
    *w.fake.aws_costs.lock() = vec![
        cost(before_last, EC2, 30.0),
        cost(month, "Amazon Simple Storage Service", 5.0),
        cost(newest, EC2, 12.5),
    ];
    let read = w.read(connection, now).await?;
    assert_eq!(asked_from(&w.fake), from_the_first(now));
    assert_eq!(read.state["costsVersion"], json!(5));
    assert!(read.state.get("costsFoundAt").is_none(), "{}", read.state);
    let kept = w.kept(account_id).await?;
    assert_eq!(kept.len(), 3, "{kept:?}");
    assert_eq!(kept[0]["day"], json!(day_of(before_last)));
    assert!(close(&kept[0]["billed"], 30.0), "{kept:?}");
    let expected = if newest >= month { 17.5 } else { 5.0 };
    let spent = w
        .spent_this_month(budget)
        .await?
        .ok_or("the budget was checked")?;
    assert!((spent - expected).abs() < 1e-6, "spent {spent}");

    // The next read asks for the last days only.
    let later = now + Duration::hours(13);
    w.read(connection, later).await?;
    let recent = cost_window(later.date_naive(), false).start;
    let start = recent.min(today - Duration::days(7));
    assert_eq!(asked_from(&w.fake), Some(day_of(start)));
    assert_eq!(w.kept(account_id).await?.len(), 3);
    Ok(())
}

/// A bill that is more than one read takes comes in parts: a read that was too large is followed
/// by one over half of its days, the newest first, until each day was read once. The connection
/// says which days are still to come. The costs per resource, which Cost Explorer has of the
/// last days, are read once, with those.
#[tokio::test]
async fn a_bill_that_is_more_than_one_read_takes_comes_in_parts() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse().await?);
    let w = world(pool, clickhouse).await?;
    // The reads follow one another within this day.
    let today = Utc::now().date_naive();
    let now = today.and_time(NaiveTime::MIN).and_utc() + Duration::hours(10);
    let days = [first_read_start(today), first_of_last_month(today), today];
    *w.fake.aws_costs.lock() = days
        .iter()
        .map(|day| AwsCost {
            day: day_of(*day),
            service: "Amazon Elastic Compute Cloud - Compute",
            region: "us-east-1",
            billed: 10.0,
            amortized: 10.0,
            net: 10.0,
        })
        .collect();
    *w.fake.aws_resource_costs.lock() = Some(Vec::new());
    *w.fake.cost_days_at_once.lock() = Some(40);
    let connection = w
        .connection(
            "aws",
            json!({"authMethod": "aws-access-key", "accessKeyId": "AKIAREADER0000000001", "resourceCosts": "on"}),
            json!({"secretAccessKey": "reader-secret"}),
        )
        .await?;

    let mut read = w.read(connection, now).await?;
    let (account_id, summary) = w.account("aws", AWS_ACCOUNT).await?;
    assert_eq!(summary["state"], "failed", "{summary}");
    assert!(w.kept(account_id).await?.is_empty());
    let mut said = 0;
    let mut reads = 1;
    let mut fitted_at = now;
    while read.state["costsToRead"]["days"]
        .as_array()
        .is_some_and(|days| !days.is_empty())
    {
        assert!(reads < 12, "{}", read.state);
        assert!(read.state.get("costsVersion").is_none(), "{}", read.state);
        let at = now + Duration::minutes(10 * reads);
        read = w.read(connection, at).await?;
        reads += 1;
        let warnings = read.summary["warnings"].to_string();
        if warnings.contains("are still to be read") {
            if said == 0 {
                fitted_at = at;
            }
            said += 1;
        }
    }
    assert_eq!(read.state["costsVersion"], json!(5));
    assert_eq!(read.state["costsReadAt"], json!(iso(now)));

    // Each read asked for other days, and those that fitted are all the days there are.
    let mut asked: Vec<(String, String)> = w.fake.cost_requests().iter().map(asked_days).collect();
    asked.dedup();
    assert_eq!(i64::try_from(asked.len())?, reads, "{asked:?}");
    let fitted: Vec<&(String, String)> = asked
        .iter()
        .filter(|(start, end)| days_between(start, end) <= 40)
        .collect();
    assert!(fitted.len() > 1, "{asked:?}");
    assert_eq!(said, fitted.len() - 1);
    assert_eq!(fitted[0].1, day_of(today + Duration::days(1)));
    for pair in fitted.windows(2) {
        assert_eq!(pair[0].0, pair[1].1, "{asked:?}");
    }
    assert_eq!(fitted[fitted.len() - 1].0, day_of(days[0]));
    let resources_asked = w.fake.resource_cost_requests();
    assert!(!resources_asked.is_empty());
    for request in &resources_asked {
        assert_eq!(asked_days(request).1, day_of(today + Duration::days(1)));
    }
    assert_eq!(read.state["resourceCostsReadAt"], json!(iso(fitted_at)));
    assert_eq!(w.kept(account_id).await?.len(), 3);
    let (_, summary) = w.account("aws", AWS_ACCOUNT).await?;
    assert_eq!(summary["state"], "reading", "{summary}");
    Ok(())
}

/// With Costs per resource on, what each resource cost is read once a day and laid over the
/// account's own figures: under the id OneUptime holds the resource by, the rest billed to
/// none, and both adding up to what the account cost. A day the next read does not cover keeps
/// its resources. Without resource-level data, the account says so and its costs are kept.
#[tokio::test]
async fn what_each_aws_resource_costs_is_laid_over_the_accounts_own_figures() -> TestResult {
    const EC2: &str = "Amazon Elastic Compute Cloud - Compute";
    const INSTANCE: &str = "arn:aws:ec2:us-east-1:123456789012:instance/i-0abc";
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse().await?);
    let w = world(pool, clickhouse).await?;
    let now = Utc::now();
    let today = now.date_naive();
    let of_today = |billed: f64| AwsCost {
        day: day_of(today),
        service: EC2,
        region: "us-east-1",
        billed,
        amortized: billed,
        net: billed,
    };
    *w.fake.aws_costs.lock() = vec![of_today(10.0)];
    let connection = w
        .connection(
            "aws",
            json!({"authMethod": "aws-access-key", "accessKeyId": "AKIAREADER0000000001", "resourceCosts": "on"}),
            json!({"secretAccessKey": "reader-secret"}),
        )
        .await?;
    sqlx::query(
        r#"INSERT INTO "CloudResource" ("version", "projectId", "name", "slug", "resourceIdentifier",
               "cloudResourceKind", "cloudConnectionId", "providerResourceId", "cloudRegion", "cloudAccountId")
           VALUES (1, $1, 'web', 'web', 'web', 'resource', $2, $3, 'us-east-1', $4)"#,
    )
    .bind(w.project_id)
    .bind(connection)
    .bind(INSTANCE)
    .bind(AWS_ACCOUNT)
    .execute(&w.pool)
    .await?;

    // Resource-level data is not turned on: the account's costs are kept, and it says so.
    let first = w.read(connection, now).await?;
    assert_eq!(first.last_error, None);
    let (account_id, summary) = w.account("aws", AWS_ACCOUNT).await?;
    assert_eq!(summary["resources"]["state"], "not-set-up", "{summary}");
    assert_eq!(
        w.billed_to(account_id).await?,
        [(String::new(), 10.0)],
        "{summary}"
    );
    assert!(first.state.get("resourceCostsReadAt").is_none());

    // Turned on: the next read of costs, half a day on, takes the 14 days Cost Explorer keeps.
    *w.fake.aws_resource_costs.lock() = Some(vec![
        AwsResourceCost {
            day: day_of(today),
            service: EC2,
            resource: "i-0abc",
            amount: 4.0,
        },
        AwsResourceCost {
            day: day_of(today),
            service: EC2,
            resource: "NoResourceId",
            amount: 6.0,
        },
    ]);
    let later = now + Duration::hours(13);
    let second = w.read(connection, later).await?;
    let asked = w.fake.resource_cost_requests();
    let last = asked.last().ok_or("the costs per resource are asked for")?;
    let end = later.date_naive() + Duration::days(1);
    assert_eq!(
        last["TimePeriod"],
        json!({"Start": day_of(end - Duration::days(14)), "End": day_of(end)})
    );
    assert_eq!(
        last["Filter"]["And"][0]["Dimensions"]["Values"],
        json!([EC2])
    );
    assert_eq!(second.state["resourceCostsReadAt"], json!(iso(later)));
    let (_, summary) = w.account("aws", AWS_ACCOUNT).await?;
    assert_eq!(summary["resources"], json!({"state": "reading"}));
    let split = [(String::new(), 6.0), (INSTANCE.to_string(), 4.0)];
    assert_eq!(w.billed_to(account_id).await?, split);

    // Half a day after that they are not due: what the day was split into stays, and the rest
    // takes what the account's own figure moved by.
    *w.fake.aws_costs.lock() = vec![of_today(12.0)];
    let third = w.read(connection, later + Duration::hours(13)).await?;
    assert_eq!(w.fake.resource_cost_requests().len(), asked.len());
    assert_eq!(third.state["resourceCostsReadAt"], json!(iso(later)));
    let (_, summary) = w.account("aws", AWS_ACCOUNT).await?;
    assert_eq!(summary["resources"], json!({"state": "reading"}));
    assert_eq!(
        w.billed_to(account_id).await?,
        [(String::new(), 8.0), (INSTANCE.to_string(), 4.0)]
    );
    Ok(())
}

/// A change made for a saving is proved by the bill. After a read of the costs, one whose
/// resource costs less is realised, with what it cost a day before and after; one whose
/// resource costs as much is not seen. The Savings page adds up only the first.
#[tokio::test]
async fn a_savings_change_is_proved_by_the_costs_read_after_it() -> TestResult {
    const EBS: &str = "EC2 - Other";
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse().await?);
    let w = world(pool, clickhouse).await?;
    let now = Utc::now();
    let today = now.date_naive();
    // vol-1 cost 3 a day until it was deleted six days ago; vol-2 costs 1 a day all along.
    let deleted = 6;
    let (mut account, mut resources) = (Vec::new(), Vec::new());
    for back in 0..14 {
        let day = day_of(today - Duration::days(back));
        let first = if back >= deleted { 3.0 } else { 0.0 };
        for (resource, amount) in [("vol-1", first), ("vol-2", 1.0)] {
            if amount > 0.0 {
                resources.push(AwsResourceCost {
                    day: day.clone(),
                    service: EBS,
                    resource,
                    amount,
                });
            }
        }
        account.push(AwsCost {
            day,
            service: EBS,
            region: "us-east-1",
            billed: first + 1.0,
            amortized: first + 1.0,
            net: first + 1.0,
        });
    }
    *w.fake.aws_costs.lock() = account;
    *w.fake.aws_resource_costs.lock() = Some(resources);
    let connection = w
        .connection(
            "aws",
            json!({"authMethod": "aws-access-key", "accessKeyId": "AKIAREADER0000000001", "resourceCosts": "on"}),
            json!({"secretAccessKey": "reader-secret"}),
        )
        .await?;
    w.read(connection, now).await?;
    let (account_id, _) = w.account("aws", AWS_ACCOUNT).await?;
    for (resource, kind, promised) in [
        ("vol-1", "DeleteVolume", 90.0),
        ("vol-2", "ChangeVolumeType", 10.0),
    ] {
        sqlx::query(
            r#"INSERT INTO "CloudSavingsAction" ("_id", "version", "projectId", "cloudAccountId",
                   "provider", "kind", "status", "origin", "resourceId", "undo",
                   "monthlySavings", "currency", "measurement", "appliedAt")
               VALUES ($1, 1, $2, $3, 'aws', $4, 'Applied', 'Person', $5, 'Undoable',
                   $6::float8::numeric, 'USD', 'Measuring', $7)"#,
        )
        .bind(Uuid::new_v4())
        .bind(w.project_id)
        .bind(account_id)
        .bind(kind)
        .bind(resource)
        .bind(promised)
        .bind(now - Duration::days(deleted))
        .execute(&w.pool)
        .await?;
    }

    // The next read of costs reads both against the bill.
    let later = now + Duration::hours(13);
    w.read(connection, later).await?;
    let measured: Vec<Measured> = sqlx::query_as(
        r#"SELECT "resourceId", "measurement", "costBeforeDaily"::float8,
                  "costAfterDaily"::float8, "realisedMonthlySavings"::float8
           FROM "CloudSavingsAction" WHERE "projectId" = $1 ORDER BY "resourceId""#,
    )
    .bind(w.project_id)
    .fetch_all(&w.pool)
    .await?;
    assert_eq!(
        measured,
        [
            (
                "vol-1".to_string(),
                "Realised".to_string(),
                Some(3.0),
                Some(0.0),
                Some(91.31)
            ),
            (
                "vol-2".to_string(),
                "NotSeen".to_string(),
                Some(1.0),
                Some(1.0),
                Some(0.0)
            ),
        ]
    );
    Ok(())
}

/// A service account key Google would accept: a real RSA key, in the JSON Google Cloud gives.
fn service_account_json() -> Result<String, AnyError> {
    let key = PrivateDecryptingKey::generate(KeySize::Rsa2048)?;
    let der: Pkcs8V1Der<'static> = key.as_der()?;
    let body = base64::engine::general_purpose::STANDARD.encode(der.as_ref());
    let pem = format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        body.as_bytes()
            .chunks(64)
            .map(|c| String::from_utf8_lossy(c).to_string())
            .collect::<Vec<_>>()
            .join("\n")
    );
    Ok(json!({
        "type": "service_account",
        "project_id": GCP_PROJECT,
        "client_email": format!("costs@{GCP_PROJECT}.iam.gserviceaccount.com"),
        "private_key": pem,
        "token_uri": "https://oauth2.googleapis.com/token",
    })
    .to_string())
}

/// A Google Cloud project's costs come from the billing export the connection names: one
/// query over the first read's days, run in the service account's own project, its rows kept
/// with their labels as tags.
#[tokio::test]
async fn google_clouds_billing_export_is_read_with_its_labels() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse().await?);
    let w = world(pool, clickhouse).await?;
    let now = Utc::now();
    let today = now.date_naive();
    let cells =
        |day: &str, service: &str, billed: &str, amortized: &str, net: &str, labels: &str| {
            vec![
                day.to_string(),
                GCP_PROJECT.to_string(),
                service.to_string(),
                "us-central1".to_string(),
                String::new(),
                "USD".to_string(),
                billed.to_string(),
                labels.to_string(),
                amortized.to_string(),
                net.to_string(),
                billed.to_string(),
                amortized.to_string(),
                net.to_string(),
                "true".to_string(),
            ]
        };
    *w.fake.gcp_rows.lock() = vec![
        cells(
            &day_of(today),
            "Compute Engine",
            "21.5",
            "20",
            "19.5",
            r#"[{"key":"team","value":"web"}]"#,
        ),
        cells(&day_of(today), "Cloud Storage", "3", "3", "2.5", "[]"),
    ];
    let gcp = w
        .connection(
            "gcp",
            json!({"projectIds": GCP_PROJECT, "billingExportTable": BILLING_EXPORT}),
            json!({"serviceAccountJson": service_account_json()?}),
        )
        .await?;

    let read = w.read(gcp, now).await?;
    assert_eq!(read.summary["status"], "success", "{}", read.summary);
    assert_eq!(read.summary["accounts"], json!([GCP_PROJECT]));
    assert_eq!(read.state["costsFoundAt"], json!(iso(now)));

    let queries = w.fake.export_queries();
    assert_eq!(queries.len(), 1, "{queries:?}");
    let query = queries[0]["query"].as_str().unwrap_or_default();
    assert!(
        query.contains(&format!("FROM `{BILLING_EXPORT}`")),
        "{query}"
    );
    assert_eq!(queries[0]["useLegacySql"], false);
    assert_eq!(
        queries[0]["queryParameters"],
        json!([
            {"name": "start", "parameterType": {"type": "STRING"}, "parameterValue": {"value": day_of(first_read_start(today))}},
            {"name": "end", "parameterType": {"type": "STRING"}, "parameterValue": {"value": day_of(today + Duration::days(1))}},
        ])
    );

    let (project_account, summary) = w.account("gcp", GCP_PROJECT).await?;
    let kept = w.kept(project_account).await?;
    assert_eq!(kept.len(), 2, "{kept:?}");
    let compute = kept
        .iter()
        .find(|row| row["service"] == "Compute Engine")
        .ok_or("Compute Engine's costs are kept")?;
    assert_eq!(compute["region"], "us-central1");
    assert!(close(&compute["billed"], 21.5), "{compute}");
    assert!(close(&compute["amortized"], 20.0), "{compute}");
    assert!(close(&compute["net"], 19.5), "{compute}");
    assert_eq!(compute["tags"], json!({"team": "web"}));
    assert_eq!(summary["state"], "reading", "{summary}");
    assert!(close(&summary["monthToDate"], 24.5), "{summary}");

    Ok(())
}

/// The costs of an organization's management account hold those of all of its accounts while the
/// connection reads it alone. Once it reads the organization, each account has its own, over the
/// days of a first read.
#[tokio::test]
async fn a_connection_that_reads_its_organization_now_gives_each_account_its_costs() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse().await?);
    let w = world(pool, clickhouse).await?;
    let now = Utc::now();
    let start = first_read_start(now.date_naive());
    let cost = |amount: f64| AwsCost {
        day: day_of(start),
        service: "Amazon Elastic Compute Cloud - Compute",
        region: "us-east-1",
        billed: amount,
        amortized: amount,
        net: amount,
    };
    *w.fake.aws_costs.lock() = vec![cost(10.0)];
    *w.fake.aws_member_costs.lock() = vec![cost(20.0)];
    let reads = |scope: &str| {
        json!({
            "authMethod": "aws-role",
            "roleArn": format!("arn:aws:iam::{AWS_ACCOUNT}:role/OneUptimeReader"),
            "readScope": scope,
        })
    };
    let asked_from = |fake: &FakeCloud| {
        let requests = fake.cost_requests();
        requests.last().map(|request| asked_days(request).0)
    };
    let billed = |amount: f64| vec![(String::new(), amount)];
    let connection = w.connection("aws", reads("account"), json!({})).await?;
    let read = w.read(connection, now).await?;
    assert_eq!(read.state["costsVersion"], json!(5), "{}", read.state);
    let (management, _) = w.account("aws", AWS_ACCOUNT).await?;
    assert_eq!(w.billed_to(management).await?, billed(30.0));

    w.configure(connection, reads("organization")).await?;
    w.keep_organization(connection, &[AWS_ACCOUNT, AWS_MEMBER])
        .await?;
    w.fake.seen.lock().clear();
    let read = w.read(connection, now).await?;
    assert_eq!(asked_from(&w.fake), Some(day_of(start)), "{}", read.summary);
    assert_eq!(read.state["costsOfOrganization"], json!(AWS_ACCOUNT));
    assert_eq!(w.billed_to(management).await?, billed(10.0));
    let (member, summary) = w.account("aws", AWS_MEMBER).await?;
    assert_eq!(summary["state"], "reading", "{summary}");
    assert_eq!(w.billed_to(member).await?, billed(20.0));

    // Each account was read: the last days are enough again.
    w.read(connection, now + Duration::hours(13)).await?;
    assert_ne!(asked_from(&w.fake), Some(day_of(start)));
    assert_eq!(w.billed_to(member).await?, billed(20.0));
    Ok(())
}

/// A connection that read an organization and reads its management account alone again leaves that
/// account its own costs, also on the last days, which are read again, and the others' as they were
/// (#19988).
#[tokio::test]
async fn a_management_account_read_alone_again_goes_on_with_its_own_costs() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse().await?);
    let w = world(pool, clickhouse).await?;
    let now = Utc::now();
    let today = now.date_naive();
    let costs = |amount: f64| {
        [first_read_start(today), today - Duration::days(2)]
            .map(|day| AwsCost {
                day: day_of(day),
                service: "Amazon Elastic Compute Cloud - Compute",
                region: "us-east-1",
                billed: amount,
                amortized: amount,
                net: amount,
            })
            .to_vec()
    };
    *w.fake.aws_costs.lock() = costs(10.0);
    *w.fake.aws_member_costs.lock() = costs(20.0);
    *w.fake.aws_resource_costs.lock() = Some(Vec::new());
    let reads = |scope: &str| {
        json!({
            "authMethod": "aws-role",
            "roleArn": format!("arn:aws:iam::{AWS_ACCOUNT}:role/OneUptimeReader"),
            "readScope": scope,
            "resourceCosts": "on",
        })
    };
    let billed = |amount: f64| vec![(String::new(), amount)];
    let connection = w
        .connection("aws", reads("organization"), json!({}))
        .await?;
    let read = w.read(connection, now).await?;
    assert_eq!(read.state["costsOfOrganization"], json!(AWS_ACCOUNT));
    let (management, _) = w.account("aws", AWS_ACCOUNT).await?;
    let (member, _) = w.account("aws", AWS_MEMBER).await?;
    assert_eq!(w.billed_to(management).await?, billed(20.0));

    w.configure(connection, reads("account")).await?;
    w.fake.seen.lock().clear();
    w.read(connection, now + Duration::days(2)).await?;
    let mut asked = w.fake.cost_requests();
    asked.extend(w.fake.resource_cost_requests());
    assert_eq!(asked.len(), 3, "{asked:?}");
    for request in &asked {
        assert_eq!(asked_account(request), Some(AWS_ACCOUNT), "{request}");
    }
    assert_eq!(w.billed_to(management).await?, billed(20.0));
    assert_eq!(w.billed_to(member).await?, billed(40.0));
    Ok(())
}

/// A project connected before its billing export was named has the costs of the month before
/// last with the first read that finds the export; and so has one the connection names later,
/// whose read leaves the others as they are.
#[tokio::test]
async fn a_billing_export_named_later_brings_the_months_before() -> TestResult {
    const LATER_PROJECT: &str = "office-prod-2";
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse().await?);
    let w = world(pool, clickhouse).await?;
    let now = Utc::now();
    let row = |day: NaiveDate, project: &str| {
        let day = day_of(day);
        [
            day.as_str(),
            project,
            "Compute Engine",
            "us-central1",
            "",
            "USD",
            "20",
            "[]",
            "20",
            "20",
            "20",
            "20",
            "20",
            "true",
        ]
        .map(str::to_string)
        .to_vec()
    };
    let asked_from = |fake: &FakeCloud| {
        let queries = fake.export_queries();
        queries
            .last()
            .map(|query| query["queryParameters"][0]["parameterValue"]["value"].clone())
    };
    let gcp = w
        .connection(
            "gcp",
            json!({"projectIds": GCP_PROJECT}),
            json!({"serviceAccountJson": service_account_json()?}),
        )
        .await?;
    let first = w.read(gcp, now - Duration::hours(13)).await?;
    assert!(first.state.get("costsVersion").is_none(), "{}", first.state);
    assert_eq!(asked_from(&w.fake), None);
    let (account_id, summary) = w.account("gcp", GCP_PROJECT).await?;
    assert_eq!(summary["state"], "not-set-up", "{summary}");

    let start = first_read_start(now.date_naive());
    *w.fake.gcp_rows.lock() = vec![row(start, GCP_PROJECT), row(now.date_naive(), GCP_PROJECT)];
    w.configure(
        gcp,
        json!({"projectIds": GCP_PROJECT, "billingExportTable": BILLING_EXPORT}),
    )
    .await?;
    let read = w.read(gcp, now).await?;
    assert_eq!(asked_from(&w.fake), Some(json!(day_of(start))));
    assert_eq!(read.state["costsVersion"], json!(5));
    let kept = w.kept(account_id).await?;
    assert_eq!(kept.len(), 2, "{kept:?}");
    assert_eq!(kept[0]["day"], json!(day_of(start)));

    // Another project of the same export, which has dropped its oldest days by now.
    let later = now + Duration::hours(13);
    let start = first_read_start(later.date_naive());
    *w.fake.gcp_rows.lock() = vec![
        row(now.date_naive(), GCP_PROJECT),
        row(start, LATER_PROJECT),
    ];
    w.configure(
        gcp,
        json!({
            "projectIds": format!("{GCP_PROJECT}, {LATER_PROJECT}"),
            "billingExportTable": BILLING_EXPORT,
        }),
    )
    .await?;
    let read = w.read(gcp, later).await?;
    assert_ne!(asked_from(&w.fake), Some(json!(day_of(start))));
    let left = &read.state["costsToRead"];
    assert_eq!(left["accounts"], json!([LATER_PROJECT]), "{left}");

    // The next read takes the days before, for it alone.
    let read = w.read(gcp, later + Duration::minutes(5)).await?;
    assert_eq!(asked_from(&w.fake), Some(json!(day_of(start))));
    assert!(read.state.get("costsToRead").is_none(), "{}", read.state);
    let (later_id, _) = w.account("gcp", LATER_PROJECT).await?;
    let kept = w.kept(later_id).await?;
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert_eq!(kept[0]["day"], json!(day_of(start)));
    let kept = w.kept(account_id).await?;
    assert_eq!(kept.len(), 2, "{kept:?}");
    assert!(
        kept.iter().all(|row| close(&row["billed"], 20.0)),
        "{kept:?}"
    );

    // Each project was read: the last days are enough again.
    w.read(gcp, later + Duration::hours(13)).await?;
    assert_ne!(asked_from(&w.fake), Some(json!(day_of(start))));
    Ok(())
}

/// An Azure connection's subscriptions are read from Cost Management, one after another:
/// amortized cost and actual cost over the first read's days, each cost given its resource's
/// Region, kept on every basis. A subscription whose own request limit is spent is queued: its
/// summary says when it is read, and the read state keeps it pending. Thirteen hours on, the
/// first subscription's actual cost is not due (once a day) and only its amortized cost is
/// asked; the queued one is read then, whole.
#[tokio::test]
async fn azure_subscriptions_are_read_from_cost_management_at_the_pace_it_allows() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse().await?);
    let w = world(pool, clickhouse).await?;
    let now = Utc::now();
    let today = now.date_naive();
    let last_month = first_of_last_month(today);
    *w.fake.azure_costs.lock() = vec![
        AzureCost {
            subscription: SUBSCRIPTION,
            kind: "ActualCost",
            day: today,
            resource: VM,
            service: "Virtual Machines",
            cost: 30.0,
        },
        AzureCost {
            subscription: SUBSCRIPTION,
            kind: "AmortizedCost",
            day: today,
            resource: VM,
            service: "Virtual Machines",
            cost: 24.0,
        },
        AzureCost {
            subscription: SUBSCRIPTION,
            kind: "AmortizedCost",
            day: last_month,
            resource: VM,
            service: "Virtual Machines",
            cost: 100.0,
        },
        AzureCost {
            subscription: SUBSCRIPTION,
            kind: "ActualCost",
            day: last_month,
            resource: VM,
            service: "Virtual Machines",
            cost: 120.0,
        },
        AzureCost {
            subscription: SUBSCRIPTION_B,
            kind: "AmortizedCost",
            day: today,
            resource: "/subscriptions/1a2b3c4d-5e6f-4a1b-8c2d-3e4f5a6b7c8d/resourcegroups/data/providers/microsoft.sql/servers/db",
            service: "SQL Database",
            cost: 7.0,
        },
        AzureCost {
            subscription: SUBSCRIPTION_B,
            kind: "ActualCost",
            day: today,
            resource: "/subscriptions/1a2b3c4d-5e6f-4a1b-8c2d-3e4f5a6b7c8d/resourcegroups/data/providers/microsoft.sql/servers/db",
            service: "SQL Database",
            cost: 8.0,
        },
    ];
    w.fake.azure_limited.lock().push(SUBSCRIPTION_B.to_string());
    let azure = w
        .connection(
            "azure",
            json!({
                "tenantId": "6f2b5c3a-1d4e-4f8a-9b7c-2e1d0a9b8c7d",
                "clientId": "2c1b0a9f-8e7d-4c6b-a5f4-e3d2c1b0a9f8",
            }),
            json!({"clientSecret": "app-secret"}),
        )
        .await?;
    // The VM as OneUptime holds it: its Region is the cost's.
    let resource_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudResource" ("_id", "projectId", "name", "slug", "resourceIdentifier",
               "cloudProvider", "cloudResourceType", "cloudAccountId", "cloudRegion",
               "providerResourceId", "cloudConnectionId", "cloudResourceKind", "version")
           VALUES ($1, $2, 'web-01', $3, 'web-01', 'azure', 'Microsoft.Compute/virtualMachines', $5,
                   'westeurope', $4, $6, 'resource', 1)"#,
    )
    .bind(resource_id)
    .bind(w.project_id)
    .bind(format!("cr-{resource_id}"))
    .bind("/subscriptions/0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0/resourceGroups/web/providers/Microsoft.Compute/virtualMachines/web-01")
    .bind(SUBSCRIPTION)
    .bind(azure)
    .execute(&w.pool)
    .await?;

    let first = w.read(azure, now).await?;
    assert_eq!(first.summary["status"], "success", "{}", first.summary);
    assert_eq!(
        first.summary["accounts"],
        json!([SUBSCRIPTION, SUBSCRIPTION_B])
    );
    let warnings = first.summary["warnings"].to_string();
    assert!(
        warnings.contains("Azure Cost Management limits how fast a tenant's costs are read: 1 subscription's costs are read from"),
        "{warnings}"
    );

    // Both datasets over the first read's days, amortized first.
    let asked = w.fake.cost_queries(SUBSCRIPTION);
    assert_eq!(asked.len(), 2, "{asked:?}");
    let period = json!({
        "from": format!("{}T00:00:00Z", day_of(first_read_start(today))),
        "to": format!("{}T23:59:59Z", day_of(today)),
    });
    assert_eq!(asked[0]["type"], "AmortizedCost");
    assert_eq!(asked[1]["type"], "ActualCost");
    for query in &asked {
        assert_eq!(query["timePeriod"], period);
        assert_eq!(query["dataset"]["granularity"], "Daily");
        assert_eq!(
            query["dataset"]["grouping"],
            json!([{"type": "Dimension", "name": "ResourceId"}, {"type": "Dimension", "name": "ServiceName"}])
        );
    }

    // Billed from actual cost, amortized and net from amortized; the VM's Region.
    let (account, summary) = w.account("azure", SUBSCRIPTION).await?;
    let kept = w.kept(account).await?;
    assert_eq!(kept.len(), 2, "{kept:?}");
    let latest = kept
        .iter()
        .find(|row| row["day"] == json!(day_of(today)))
        .ok_or("today's cost is kept")?;
    assert_eq!(latest["region"], "westeurope");
    assert_eq!(latest["service"], "Virtual Machines");
    assert!(close(&latest["billed"], 30.0), "{latest}");
    assert!(close(&latest["amortized"], 24.0), "{latest}");
    assert!(close(&latest["net"], 24.0), "{latest}");
    assert_eq!(summary["state"], "reading", "{summary}");
    assert!(close(&summary["monthToDate"], 30.0), "{summary}");
    assert!(close(&summary["lastMonth"], 120.0), "{summary}");

    // The limited subscription waits its turn, and says when it is read.
    let (queued_account, queued) = w.account("azure", SUBSCRIPTION_B).await?;
    assert_eq!(queued["state"], "queued", "{queued}");
    let message = queued["message"].as_str().unwrap_or_default();
    assert!(
        message.starts_with("Azure Cost Management limits how fast the tenant's costs are read: these are read from"),
        "{message}"
    );
    assert!(queued.get("nextReadAt").is_some(), "{queued}");
    assert!(w.kept(queued_account).await?.is_empty());
    assert_eq!(
        first.state["costsPending"]["accounts"],
        json!([SUBSCRIPTION_B.to_lowercase()])
    );
    assert!(first.state["azureActualCostsReadAt"]
        .get(SUBSCRIPTION.to_lowercase())
        .is_some());

    // Thirteen hours on: amortized cost only for the first; the second, whole. The tenant's
    // hold on the second has long passed.
    w.fake.azure_limited.lock().clear();
    forget_pacers();
    let later = now + Duration::hours(13);
    let second = w.read(azure, later).await?;
    assert_eq!(second.summary["warnings"], json!([]), "{}", second.summary);
    let asked = w.fake.cost_queries(SUBSCRIPTION);
    assert_eq!(asked.len(), 3, "{asked:?}");
    assert_eq!(asked[2]["type"], "AmortizedCost");
    let asked_b = w.fake.cost_queries(SUBSCRIPTION_B);
    let answered_b: Vec<&Value> = asked_b.iter().skip(1).collect();
    assert_eq!(
        answered_b
            .iter()
            .map(|query| query["type"].clone())
            .collect::<Vec<_>>(),
        vec![json!("AmortizedCost"), json!("ActualCost")]
    );
    let (_, read_b) = w.account("azure", SUBSCRIPTION_B).await?;
    assert_eq!(read_b["state"], "reading", "{read_b}");
    // On a month's last day, thirteen hours on is the next month.
    let month_of_the_cost = match day_of(later.date_naive())[..7] == day_of(today)[..7] {
        true => "monthToDate",
        false => "lastMonth",
    };
    assert!(close(&read_b[month_of_the_cost], 8.0), "{read_b}");
    assert!(
        second.state.get("costsPending").is_none(),
        "{}",
        second.state
    );
    // The first's billed cost stays as its actual cost said.
    let kept = w.kept(account).await?;
    let latest = kept
        .iter()
        .find(|row| row["day"] == json!(day_of(today)))
        .ok_or("today's cost is kept")?;
    assert!(close(&latest["billed"], 30.0), "{latest}");
    Ok(())
}

// ---------------------------------------------------------------------------------------
// The ways to spend less
// ---------------------------------------------------------------------------------------

const INSTANCE: &str = "arn:aws:ec2:us-east-1:123456789012:instance/i-0abc";

/// A Cost Optimization Hub item.
fn hub_item(id: &str, action: &str, savings: f64, resource_arn: &str) -> Value {
    json!({
        "recommendationId": id,
        "accountId": AWS_ACCOUNT,
        "region": "us-east-1",
        "resourceArn": resource_arn,
        "resourceId": resource_arn.rsplit('/').next().unwrap_or_default(),
        "currentResourceType": "Ec2Instance",
        "actionType": action,
        "currentResourceSummary": "m5.xlarge",
        "recommendedResourceSummary": "m5.large",
        "estimatedMonthlySavings": savings,
        "estimatedMonthlyCost": 90.0,
        "currencyCode": "USD",
        "implementationEffort": "VeryLow",
    })
}

impl World {
    /// An account's row, as the project knows it before any read.
    async fn add_account(
        &self,
        provider: &str,
        account_id: &str,
        savings: Value,
    ) -> Result<Uuid, AnyError> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "CloudAccount" ("_id", "version", "projectId", "name", "provider",
                   "accountId", "savingsSummary")
               VALUES ($1, 1, $2, $3, $4, $3, $5)"#,
        )
        .bind(id)
        .bind(self.project_id)
        .bind(account_id)
        .bind(provider)
        .bind(savings)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// A resource the project holds.
    async fn add_resource(
        &self,
        provider: &str,
        provider_resource_id: &str,
        connection_id: Option<Uuid>,
        account_id: &str,
    ) -> Result<Uuid, AnyError> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "CloudResource" ("_id", "version", "projectId", "name", "slug",
                   "resourceIdentifier", "cloudProvider", "providerResourceId",
                   "cloudConnectionId", "cloudAccountId", "cloudResourceKind", "isArchived")
               VALUES ($1, 1, $2, $3, $3, $3, $4, $5, $6, $7, 'resource', FALSE)"#,
        )
        .bind(id)
        .bind(self.project_id)
        .bind(format!("r-{}", id.simple()))
        .bind(provider)
        .bind(provider_resource_id)
        .bind(connection_id)
        .bind(account_id)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// A recommendation the project already holds.
    async fn add_recommendation(
        &self,
        cloud_account_id: Uuid,
        recommendation_id: &str,
        source: &str,
        last_seen_at: DateTime<Utc>,
    ) -> Result<Uuid, AnyError> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "CloudCostRecommendation" ("_id", "version", "projectId",
                   "cloudAccountId", "provider", "recommendationId", "kind", "action",
                   "monthlySavings", "currency", "source", "lastSeenAt", "monthlyCost")
               VALUES ($1, 1, $2, $3, 'aws', $4, 'idle', 'Stop', 7, 'USD', $5, $6, 55)"#,
        )
        .bind(id)
        .bind(self.project_id)
        .bind(cloud_account_id)
        .bind(recommendation_id)
        .bind(source)
        .bind(last_seen_at)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// The recommendations an account holds, by the recommender's id.
    async fn recommendations(&self, cloud_account_id: Uuid) -> Result<Vec<Value>, AnyError> {
        let rows = sqlx::query(
            r#"SELECT "recommendationId", "kind", "action", "monthlySavings"::float8 AS "monthlySavings",
                      "monthlyCost"::float8 AS "monthlyCost", "currency", "source",
                      "cloudResourceId", "resourceId", "resourceType", "resourceName", "region",
                      "currentConfiguration", "recommendedConfiguration", "effort",
                      "commitmentDetails", "lastSeenAt"
               FROM "CloudCostRecommendation"
               WHERE "projectId" = $1 AND "cloudAccountId" = $2
               ORDER BY "recommendationId""#,
        )
        .bind(self.project_id)
        .bind(cloud_account_id)
        .fetch_all(&self.pool)
        .await?;
        let mut kept = Vec::new();
        for row in rows {
            kept.push(json!({
                "recommendationId": row.try_get::<String, _>("recommendationId")?,
                "kind": row.try_get::<String, _>("kind")?,
                "action": row.try_get::<String, _>("action")?,
                "monthlySavings": row.try_get::<f64, _>("monthlySavings")?,
                "monthlyCost": row.try_get::<Option<f64>, _>("monthlyCost")?,
                "currency": row.try_get::<String, _>("currency")?,
                "source": row.try_get::<String, _>("source")?,
                "cloudResourceId": row.try_get::<Option<Uuid>, _>("cloudResourceId")?.map(|id| id.to_string()),
                "resourceId": row.try_get::<Option<String>, _>("resourceId")?,
                "resourceType": row.try_get::<Option<String>, _>("resourceType")?,
                "resourceName": row.try_get::<Option<String>, _>("resourceName")?,
                "region": row.try_get::<Option<String>, _>("region")?,
                "currentConfiguration": row.try_get::<Option<String>, _>("currentConfiguration")?,
                "recommendedConfiguration": row.try_get::<Option<String>, _>("recommendedConfiguration")?,
                "effort": row.try_get::<Option<String>, _>("effort")?,
                "commitmentDetails": row.try_get::<Option<Value>, _>("commitmentDetails")?,
                "lastSeenAt": row.try_get::<Option<DateTime<Utc>>, _>("lastSeenAt")?.map(iso),
            }));
        }
        Ok(kept)
    }

    /// An account's savings summary.
    async fn savings_summary(&self, cloud_account_id: Uuid) -> Result<Value, AnyError> {
        Ok(sqlx::query_scalar::<_, Option<Value>>(
            r#"SELECT "savingsSummary" FROM "CloudAccount" WHERE "_id" = $1"#,
        )
        .bind(cloud_account_id)
        .fetch_one(&self.pool)
        .await?
        .unwrap_or(Value::Null))
    }
}

fn find<'a>(rows: &'a [Value], recommendation_id: &str) -> Option<&'a Value> {
    rows.iter()
        .find(|row| row["recommendationId"] == recommendation_id)
}

/// Once a day, the account's Cost Optimization Hub recommendations are kept in step: one read
/// again is brought up to date and linked to the resource it is about, a new one is made - a
/// "commit to use" one with what it would buy - and one no longer made is removed, while
/// OneUptime's own right-sizing stays. The account's summary counts what it holds and keeps the
/// commitments read before. A day later a role that may not read the recommendations is told so
/// on the account, and what was read stays.
#[tokio::test]
async fn an_aws_accounts_recommendations_are_kept_in_step_once_a_day() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse().await?);
    let w = world(pool, clickhouse).await?;
    let now = Utc::now();
    let commitments = json!({"state": "reading", "currency": "USD", "days": 30, "kinds": [
        {"kind": "savings-plans", "coveredSpend": 100, "onDemandSpend": 20, "commitmentSpend": 90, "unusedSpend": 5}
    ], "readAt": "2026-12-01T00:00:00.000Z"});
    let account = w
        .add_account(
            "aws",
            AWS_ACCOUNT,
            json!({"state": "reading", "count": 9, "monthlySavings": 1, "byKind": {}, "currency": "USD", "readAt": "x", "commitments": commitments}),
        )
        .await?;
    let instance = w.add_resource("aws", INSTANCE, None, AWS_ACCOUNT).await?;
    let yesterday = now - Duration::days(1);
    w.add_recommendation(account, "r-1", "AWS Cost Optimization Hub", yesterday)
        .await?;
    w.add_recommendation(account, "r-gone", "AWS Cost Optimization Hub", yesterday)
        .await?;
    let mine = w
        .add_recommendation(account, "r-mine", "OneUptime", yesterday)
        .await?;
    // Tied to an active resource so OneUptime's right-sizing pass does not sweep it as an orphan.
    sqlx::query(r#"UPDATE "CloudCostRecommendation" SET "cloudResourceId" = $2 WHERE "_id" = $1"#)
        .bind(mine)
        .bind(instance)
        .execute(&w.pool)
        .await?;
    // A recommendation the recommender still makes, whose row cannot be brought up to date.
    w.add_recommendation(account, "r-stuck", "AWS Cost Optimization Hub", yesterday)
        .await?;
    sqlx::query(
        r#"CREATE FUNCTION refuse_stuck() RETURNS trigger AS $$
           BEGIN
             IF OLD."recommendationId" = 'r-stuck' THEN RAISE EXCEPTION 'not now'; END IF;
             RETURN NEW;
           END $$ LANGUAGE plpgsql"#,
    )
    .execute(&w.pool)
    .await?;
    sqlx::query(
        r#"CREATE TRIGGER refuse_stuck BEFORE UPDATE ON "CloudCostRecommendation"
           FOR EACH ROW EXECUTE FUNCTION refuse_stuck()"#,
    )
    .execute(&w.pool)
    .await?;
    *w.fake.aws_recommendations.lock() = vec![
        vec![
            hub_item("r-1", "Rightsize", 42.5, INSTANCE),
            hub_item("r-3", "PurchaseSavingsPlans", 120.0, ""),
        ],
        vec![
            hub_item(
                "r-2",
                "Delete",
                3.456,
                "arn:aws:ec2:us-east-1:123456789012:volume/vol-1",
            ),
            hub_item("r-stuck", "Rightsize", 1.0, ""),
        ],
    ];
    let connection = w
        .connection(
            "aws",
            json!({"authMethod": "aws-access-key", "accessKeyId": "AKIAREADER0000000001"}),
            json!({"secretAccessKey": "reader-secret"}),
        )
        .await?;

    let first = w.read(connection, now).await?;
    assert_eq!(first.last_error, None);
    assert_eq!(first.summary["warnings"], json!([]), "{}", first.summary);
    assert_eq!(first.state["savingsReadAt"], json!(iso(now)));
    // Both pages, then what the one commitment would buy.
    let asked = w.fake.recommendation_requests();
    assert_eq!(
        asked,
        vec![
            (
                "CostOptimizationHubService.ListRecommendations".to_string(),
                json!({"maxResults": 1000})
            ),
            (
                "CostOptimizationHubService.ListRecommendations".to_string(),
                json!({"maxResults": 1000, "nextToken": "page-1"})
            ),
            (
                "CostOptimizationHubService.GetRecommendation".to_string(),
                json!({"recommendationId": "r-3"})
            ),
        ]
    );

    let rows = w.recommendations(account).await?;
    assert_eq!(rows.len(), 5, "{rows:?}");
    assert!(find(&rows, "r-gone").is_none(), "{rows:?}");
    // Still made, but its row could not be brought up to date: kept as it was, not removed as
    // one the recommender no longer makes (which Node's writer did).
    let stuck = find(&rows, "r-stuck").ok_or("r-stuck is kept")?;
    assert_eq!(stuck["monthlySavings"], json!(7.0));
    assert_eq!(stuck["lastSeenAt"], json!(iso(yesterday)));
    // Read again: brought up to date and linked to the instance; its cost said again.
    let updated = find(&rows, "r-1").ok_or("r-1 is kept")?;
    assert_eq!(updated["kind"], "rightsize");
    assert_eq!(updated["action"], "Rightsize");
    assert_eq!(updated["monthlySavings"], json!(42.5));
    assert_eq!(updated["monthlyCost"], json!(90.0));
    assert_eq!(updated["cloudResourceId"], json!(instance.to_string()));
    assert_eq!(updated["resourceType"], "EC2 instance");
    assert_eq!(updated["resourceName"], "i-0abc");
    assert_eq!(updated["currentConfiguration"], "m5.xlarge");
    assert_eq!(updated["recommendedConfiguration"], "m5.large");
    assert_eq!(updated["effort"], "VeryLow");
    assert_eq!(updated["lastSeenAt"], json!(iso(now)));
    // New: the saving to the cent; a commitment with what it would buy.
    let deleted = find(&rows, "r-2").ok_or("r-2 is made")?;
    assert_eq!(deleted["kind"], "idle");
    assert_eq!(deleted["monthlySavings"], json!(3.46));
    assert_eq!(deleted["cloudResourceId"], Value::Null);
    let commitment = find(&rows, "r-3").ok_or("r-3 is made")?;
    assert_eq!(commitment["kind"], "commitment");
    assert_eq!(commitment["action"], "Purchase Savings Plans");
    assert_eq!(commitment["resourceId"], "");
    assert_eq!(
        commitment["commitmentDetails"],
        json!({"termMonths": 36, "paymentOption": "no-upfront", "hourlyCommitment": 0.125, "quantity": null,
               "configuration": "Compute Savings Plans", "upfrontCost": null, "monthlyRecurringCost": null, "monthlyCost": 91.25})
    );
    // OneUptime's own right-sizing is not the recommender's to remove.
    assert_eq!(
        find(&rows, "r-mine").ok_or("r-mine stays")?["source"],
        "OneUptime"
    );

    // The summary counts what the account holds, and keeps the commitments read before.
    let summary = w.savings_summary(account).await?;
    assert_eq!(summary["state"], "reading", "{summary}");
    assert_eq!(summary["count"], json!(5), "{summary}");
    assert!(
        close(&summary["monthlySavings"], 42.5 + 3.46 + 120.0 + 7.0 + 7.0),
        "{summary}"
    );
    assert_eq!(summary["byKind"]["idle"]["count"], json!(3), "{summary}");
    assert_eq!(
        summary["byKind"]["commitment"]["count"],
        json!(1),
        "{summary}"
    );
    assert_eq!(summary["currency"], "USD");
    assert_eq!(summary["readAt"], json!(iso(now)));
    // What the commitments cover, read now, replaces what was kept.
    let read_commitments = json!([
        {"kind": "savings-plans", "coveredSpend": 100, "onDemandSpend": 20, "commitmentSpend": 95, "unusedSpend": 5},
        {"kind": "reservations", "coveredSpend": 50, "onDemandSpend": 7, "commitmentSpend": 30, "unusedSpend": 1}
    ]);
    assert_eq!(summary["commitments"]["state"], "reading", "{summary}");
    assert_eq!(
        summary["commitments"]["kinds"], read_commitments,
        "{summary}"
    );
    assert_eq!(
        summary["commitments"]["readAt"],
        json!(iso(now)),
        "{summary}"
    );
    assert_ne!(read_commitments, commitments["kinds"]);

    // An hour later they are not due.
    w.read(connection, now + Duration::hours(1)).await?;
    assert_eq!(w.fake.recommendation_requests().len(), 3);

    // A day later the role may not read them: the account is told so, and its rows stay.
    *w.fake.refuse_recommendations.lock() = true;
    let later = now + Duration::hours(25);
    let refused = w.read(connection, later).await?;
    assert_eq!(refused.last_error, None, "{}", refused.summary);
    let message = "The role may not read Cost Optimization Hub (cost-optimization-hub:ListRecommendations). Run the setup command again to allow it.";
    assert!(
        refused.summary["warnings"].to_string().contains(message),
        "{}",
        refused.summary
    );
    assert_eq!(refused.state["savingsReadAt"], json!(iso(later)));
    let summary = w.savings_summary(account).await?;
    assert_eq!(summary["state"], "not-allowed", "{summary}");
    assert_eq!(summary["message"], message, "{summary}");
    assert_eq!(summary["count"], json!(5), "{summary}");
    // The commitments could not be read either: what was read before stays, said to be so.
    assert_eq!(summary["commitments"]["state"], "not-allowed", "{summary}");
    let refused_commitments = "The role may not read Savings Plans and Reserved Instances from Cost Explorer (ce:GetSavingsPlansCoverage, ce:GetSavingsPlansUtilization, ce:GetReservationCoverage, ce:GetReservationUtilization). Run the setup command again to allow it.";
    assert_eq!(
        summary["commitments"]["message"], refused_commitments,
        "{summary}"
    );
    assert_eq!(
        summary["commitments"]["kinds"], read_commitments,
        "{summary}"
    );
    assert!(
        refused.summary["warnings"]
            .to_string()
            .contains(refused_commitments),
        "{}",
        refused.summary
    );
    assert_eq!(w.recommendations(account).await?.len(), 5);
    Ok(())
}

/// An Azure subscription's Advisor cost recommendations are kept, each with what it saves a
/// month - its annual saving over twelve when Advisor says only that - and the subscription's
/// summary counts them.
#[tokio::test]
async fn an_azure_subscriptions_advisor_recommendations_are_kept() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse().await?);
    let w = world(pool, clickhouse).await?;
    forget_pacers();
    let now = Utc::now();
    *w.fake.azure_recommendations.lock() = vec![
        (
            SUBSCRIPTION.to_string(),
            json!({"id": format!("/subscriptions/{SUBSCRIPTION}/providers/Microsoft.Advisor/recommendations/a1"), "properties": {
            "category": "Cost", "impact": "High", "impactedField": "Microsoft.Compute/virtualMachines", "impactedValue": "web-01",
            "shortDescription": {"solution": "Right-size or shutdown underutilized virtual machines"},
            "extendedProperties": {"annualSavingsAmount": "1200", "savingsCurrency": "EUR", "recommendationType": "SkuChange",
                                   "currentSku": "Standard_D4s_v3", "targetSku": "Standard_D2s_v3", "regionId": "westeurope"},
            "resourceMetadata": {"resourceId": VM}}}),
        ),
        (
            SUBSCRIPTION.to_string(),
            json!({"id": "a-security", "properties": {"category": "Security", "extendedProperties": {"savingsAmount": "5"}}}),
        ),
    ];
    let connection = w
        .connection(
            "azure",
            json!({
                "tenantId": "6f2b5c3a-1d4e-4f8a-9b7c-2e1d0a9b8c7d",
                "clientId": "2c1b0a9f-8e7d-4c6b-a5f4-e3d2c1b0a9f8",
            }),
            json!({"clientSecret": "app-secret"}),
        )
        .await?;
    let first = w.read(connection, now).await?;
    assert_eq!(first.last_error, None, "{}", first.summary);
    assert_eq!(
        first.state["savingsReadAt"],
        json!(iso(now)),
        "{}",
        first.state
    );
    let (account, _) = w.account("azure", SUBSCRIPTION).await?;
    let rows = w.recommendations(account).await?;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["kind"], "rightsize");
    assert_eq!(rows[0]["monthlySavings"], json!(100.0));
    assert_eq!(rows[0]["currency"], "EUR");
    assert_eq!(rows[0]["source"], "Azure Advisor");
    assert_eq!(
        rows[0]["action"],
        "Right-size or shutdown underutilized virtual machines"
    );
    let summary = w.savings_summary(account).await?;
    assert_eq!(summary["count"], json!(1), "{summary}");
    assert_eq!(summary["currency"], "EUR", "{summary}");
    assert!(close(&summary["monthlySavings"], 100.0), "{summary}");
    // Its commitments: two amortized-cost queries over the last 30 full days.
    let asked = w.fake.commitment_queries(SUBSCRIPTION);
    assert_eq!(asked.len(), 2, "{asked:?}");
    assert_eq!(asked[0]["type"], "AmortizedCost");
    assert_eq!(
        asked[0]["dataset"]["grouping"],
        json!([{"type": "Dimension", "name": "PricingModel"}, {"type": "Dimension", "name": "ServiceName"}])
    );
    assert_eq!(
        asked[1]["dataset"]["filter"]["dimensions"]["values"],
        json!(["SavingsPlan", "Reservation"])
    );
    assert_eq!(summary["commitments"]["state"], "reading", "{summary}");
    assert!(
        first.state["azureCommitmentsReadAt"]
            .get(SUBSCRIPTION.to_lowercase())
            .is_some(),
        "{}",
        first.state
    );
    Ok(())
}

/// A Google Cloud project's Recommender is asked in the zones its machines are in and their
/// Regions, and for its images; what it recommends is kept with its monthly saving.
#[tokio::test]
async fn a_google_cloud_projects_recommendations_are_asked_where_its_machines_are() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse().await?);
    let w = world(pool, clickhouse).await?;
    let now = Utc::now();
    *w.fake.gcp_recommendations.lock() = vec![(
        "google.compute.instance.MachineTypeRecommender".to_string(),
        json!({"name": format!("projects/{GCP_PROJECT}/locations/us-central1-a/recommenders/r/recommendations/1"),
               "recommenderSubtype": "CHANGE_MACHINE_TYPE", "priority": "P2",
               "primaryImpact": {"category": "COST", "costProjection": {"cost": {"units": "-30", "currencyCode": "USD"}, "duration": "2592000s"}},
               "content": {"overview": {"resourceName": format!("//compute.googleapis.com/projects/{GCP_PROJECT}/zones/us-central1-a/instances/web-1"),
                                        "currentMachineType": {"name": "n1-standard-4"}, "recommendedMachineType": {"name": "e2-standard-2"}}}}),
    )];
    let connection = w
        .connection(
            "gcp",
            json!({"projectIds": GCP_PROJECT, "billingExportTable": BILLING_EXPORT}),
            json!({"serviceAccountJson": service_account_json()?}),
        )
        .await?;
    w.add_resource(
        "gcp",
        &format!(
            "//compute.googleapis.com/projects/{GCP_PROJECT}/zones/us-central1-a/instances/web-1"
        ),
        Some(connection),
        GCP_PROJECT,
    )
    .await?;
    let first = w.read(connection, now).await?;
    assert_eq!(first.last_error, None, "{}", first.summary);
    assert_eq!(
        first.state["savingsReadAt"],
        json!(iso(now)),
        "{}",
        first.state
    );
    let base = format!("/gcp-recommender/projects/{GCP_PROJECT}/locations");
    assert_eq!(
        w.fake.recommender_paths(),
        vec![
            format!("{base}/us-central1-a/recommenders/google.compute.instance.MachineTypeRecommender/recommendations"),
            format!("{base}/us-central1-a/recommenders/google.compute.instance.IdleResourceRecommender/recommendations"),
            format!("{base}/us-central1-a/recommenders/google.compute.disk.IdleResourceRecommender/recommendations"),
            format!("{base}/us-central1/recommenders/google.compute.address.IdleResourceRecommender/recommendations"),
            format!("{base}/global/recommenders/google.compute.image.IdleResourceRecommender/recommendations"),
        ]
    );
    let (account, _) = w.account("gcp", GCP_PROJECT).await?;
    let rows = w.recommendations(account).await?;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["action"], "Change machine type");
    assert_eq!(rows[0]["kind"], "rightsize");
    assert_eq!(rows[0]["monthlySavings"], json!(30.0));
    assert_eq!(rows[0]["region"], "us-central1");
    assert_eq!(rows[0]["resourceName"], "web-1");
    assert_eq!(rows[0]["currentConfiguration"], "n1-standard-4");
    Ok(())
}
