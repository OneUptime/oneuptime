//! The ways to spend less AWS recommends (`AwsCloudConnector.readSavings`): every
//! recommendation Cost Optimization Hub has for the accounts the connection's credential
//! reaches - one account's, or an organization's from its management account - with what each
//! "commit to use" recommendation would buy (`readAwsCostOptimizationHub`, `AwsCosts.ts`).
//!
//! A GovCloud account's recommendations are read from the standard account it is billed
//! through. Cost Optimization Hub not turned on, or a role that may not read it, is said to
//! each account in words it can act on.

use super::aws::{cost_accounts, cost_region, is_organization, send_json, sts_region, JsonCall};
use super::commitment_inventory::read_aws_commitment_inventory;
use super::commitments::{
    read_aws_commitments, summary, AwsCommitmentCall, AWS_GOV_CLOUD_COMMITMENTS,
};
use super::records::{
    AccountOutcome, CostState, ReadBudget, ReadError, CLOUD_COST_DEFAULT_CURRENCY,
};
use super::savings::{
    amount, array, object, read_payment_option, read_term_months, text, CommitmentDetails,
    SavingKind, SavingRecord, SavingsRead, SAVINGS_SOURCE_AWS,
};
use crate::cloud_savings::aws::{caller_identity, sign_in, AwsKeys};
use crate::cloud_savings::cloud::{CloudError, ConnectionSettings, FailureKind};
use crate::cloud_savings::clouds::Clouds;
use chrono::{DateTime, Utc};
use ou_model_hooks::js;
use serde_json::{json, Map, Value};

const PROVIDER_TITLE: &str = "AWS";
const SERVICE: &str = "cost-optimization-hub";
const SAVINGS_TARGET: &str = "CostOptimizationHubService.ListRecommendations";
const RECOMMENDATION_TARGET: &str = "CostOptimizationHubService.GetRecommendation";
/// Pages of recommendations one read takes at most (`AWS_SAVINGS_MAX_PAGES`).
pub const AWS_SAVINGS_MAX_PAGES: usize = 10;
/// The most commitment recommendations whose details one read asks for
/// (`AWS_COMMITMENT_DETAILS_MAX`).
pub const AWS_COMMITMENT_DETAILS_MAX: usize = 50;

/// What a GovCloud account is told.
pub const GOV_CLOUD_SAVINGS: &str = "A GovCloud account's recommendations are read from the standard AWS account it is billed through.";
/// A read that stopped at its last page.
pub const TOO_MANY_RECOMMENDATIONS: &str =
    "There were more recommendations than one read takes: they are read again tomorrow.";
/// A read that ran out of its budget before the recommendations.
pub const BUDGET_SPENT_BEFORE_RECOMMENDATIONS: &str =
    "The read reached its limit before the recommendations: they are read again tomorrow.";

/// `getAwsSavingKind`: what a Cost Optimization Hub action asks.
pub fn saving_kind(action_type: &str) -> SavingKind {
    match js::trim(action_type) {
        "Rightsize" | "ScaleIn" => SavingKind::Rightsize,
        "Stop" | "Delete" => SavingKind::Idle,
        "Upgrade" | "MigrateToGraviton" => SavingKind::Upgrade,
        "PurchaseSavingsPlans" | "PurchaseReservedInstances" => SavingKind::Commitment,
        _ => SavingKind::Other,
    }
}

/// `describeAwsSavingAction`: an action as people say it ("MigrateToGraviton" -> "Migrate to
/// Graviton"), one of the words the Dashboard draws in the reader's language.
pub fn describe_action(action_type: &str) -> String {
    let action = js::trim(action_type);
    match action {
        "Rightsize" => "Rightsize",
        "ScaleIn" => "Scale in",
        "Stop" => "Stop",
        "Delete" => "Delete",
        "Upgrade" => "Upgrade",
        "MigrateToGraviton" => "Migrate to Graviton",
        "PurchaseSavingsPlans" => "Purchase Savings Plans",
        "PurchaseReservedInstances" => "Purchase Reserved Instances",
        other => other,
    }
    .to_string()
}

/// `describeAwsSavingResourceType`: a resource type as Cost Optimization Hub names it, as
/// people say it ("Ec2Instance" -> "EC2 instance").
pub fn describe_resource_type(resource_type: &str) -> String {
    let resource_type = js::trim(resource_type);
    match resource_type {
        "Ec2Instance" => "EC2 instance",
        "Ec2AutoScalingGroup" => "EC2 Auto Scaling group",
        "EbsVolume" => "EBS volume",
        "LambdaFunction" => "Lambda function",
        "EcsService" => "ECS service",
        "RdsDbInstance" => "RDS DB instance",
        "RdsDbInstanceStorage" => "RDS DB instance storage",
        "AuroraDbClusterStorage" => "Aurora DB cluster storage",
        "DynamoDbReservedCapacity" => "DynamoDB reserved capacity",
        "Ec2InstanceSavingsPlans" => "EC2 Instance Savings Plans",
        "ComputeSavingsPlans" => "Compute Savings Plans",
        "SageMakerSavingsPlans" => "SageMaker Savings Plans",
        "Ec2ReservedInstances" => "EC2 Reserved Instances",
        "RdsReservedInstances" => "RDS Reserved Instances",
        "OpenSearchReservedInstances" => "OpenSearch Reserved Instances",
        "RedshiftReservedInstances" => "Redshift Reserved Instances",
        "ElastiCacheReservedInstances" => "ElastiCache Reserved Instances",
        "MemoryDbReservedInstances" => "MemoryDB Reserved Instances",
        other => other,
    }
    .to_string()
}

/// One item of `ListRecommendations` as OneUptime keeps it; `None` for one without its ids or
/// that saves nothing.
pub fn read_recommendation(item: &Value) -> Option<SavingRecord> {
    let item = object(Some(item));
    let recommendation_id = text(item.get("recommendationId"));
    let account_id = text(item.get("accountId"));
    let savings = amount(item.get("estimatedMonthlySavings"));
    if recommendation_id.is_empty() || account_id.is_empty() || savings <= 0.0 {
        return None;
    }
    let action_type = text(item.get("actionType"));
    let cost = amount(item.get("estimatedMonthlyCost"));
    let action = describe_action(&action_type);
    let arn = text(item.get("resourceArn"));
    let resource_name = text(item.get("resourceId"));
    let currency = text(item.get("currencyCode"));
    Some(SavingRecord {
        recommendation_id,
        account_id,
        region: text(item.get("region")),
        resource_id: if arn.is_empty() {
            resource_name.clone()
        } else {
            arn
        },
        resource_type: describe_resource_type(&text(item.get("currentResourceType"))),
        resource_name,
        kind: saving_kind(&action_type),
        action: if action.is_empty() {
            "Review".to_string()
        } else {
            action
        },
        current_configuration: text(item.get("currentResourceSummary")),
        recommended_configuration: text(item.get("recommendedResourceSummary")),
        monthly_savings: savings,
        monthly_cost: (cost > 0.0).then_some(cost),
        currency: if currency.is_empty() {
            CLOUD_COST_DEFAULT_CURRENCY.to_string()
        } else {
            currency
        },
        effort: text(item.get("implementationEffort")),
        source: SAVINGS_SOURCE_AWS,
        commitment_details: None,
    })
}

/// A figure of a recommendation's details: nothing for none, else the amount it says (0 for
/// one that is no number).
fn detail_number(value: Option<&Value>) -> Option<f64> {
    match value {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) if text.is_empty() => None,
        other => Some(amount(other)),
    }
}

/// `readAwsCommitmentRecommendationDetails`: what a Savings Plans or Reserved Instances purchase
/// recommendation would buy, from `GetRecommendation`'s answer - its one member of
/// `recommendedResourceDetails` (`computeSavingsPlans`, `ec2ReservedInstances`, ...) with its
/// configuration and pricing. `None` for any other answer. (Of several members, the first by
/// name; AWS answers with one.)
pub fn read_commitment_details(answer: &Value) -> Option<CommitmentDetails> {
    let members = object(answer.get("recommendedResourceDetails"));
    for (member_name, raw_member) in members {
        let member = object(Some(raw_member));
        let configuration = object(member.get("configuration"));
        if configuration.is_empty() {
            continue;
        }
        let pricing = object(object(member.get("costCalculation")).get("pricing"));
        let monthly_cost = detail_number(pricing.get("estimatedMonthlyCommitment"))
            .or_else(|| detail_number(pricing.get("estimatedMonthlyAmortizedReservationCost")));
        let instance_type = text(configuration.get("instanceType"));
        let instance_family = text(configuration.get("instanceFamily"));
        let configuration_words = if !instance_type.is_empty() {
            instance_type
        } else if !instance_family.is_empty() {
            instance_family
        } else {
            let mut name = member_name.chars();
            let capitalized: String = name
                .next()
                .map(|first| first.to_uppercase().chain(name).collect())
                .unwrap_or_default();
            describe_resource_type(&capitalized)
        };
        return Some(CommitmentDetails {
            term_months: read_term_months(Some(&Value::from(text(configuration.get("term"))))),
            payment_option: read_payment_option(Some(&Value::from(text(
                configuration.get("paymentOption"),
            )))),
            hourly_commitment: detail_number(configuration.get("hourlyCommitment")),
            quantity: detail_number(configuration.get("numberOfInstancesToPurchase")),
            configuration: configuration_words,
            upfront_cost: detail_number(configuration.get("upfrontCost")),
            monthly_recurring_cost: detail_number(configuration.get("monthlyRecurringCost")),
            monthly_cost,
        });
    }
    None
}

fn call<'a>(target: &'static str, region: &'a str, step: &'static str) -> JsonCall<'a> {
    JsonCall {
        service: SERVICE,
        region,
        target,
        step,
        json_version: "1.0",
        provider_title: PROVIDER_TITLE,
    }
}

/// `readAwsCostOptimizationHub`: every recommendation Cost Optimization Hub has for the
/// accounts the credential reaches, a thousand a page, ten pages at most; then what each
/// "commit to use" recommendation would buy (`GetRecommendation`, free), fifty at most - one
/// whose details cannot be read keeps its saving alone. Whether every page was read.
pub async fn read_cost_optimization_hub(
    clouds: &Clouds,
    keys: &AwsKeys,
    region: &str,
    budget: &ReadBudget,
) -> Result<(Vec<SavingRecord>, bool), ReadError> {
    let mut recommendations: Vec<SavingRecord> = Vec::new();
    let mut token = String::new();
    let mut complete = false;
    for _ in 0..AWS_SAVINGS_MAX_PAGES {
        let mut body = json!({ "maxResults": 1000 });
        if !token.is_empty() {
            body["nextToken"] = Value::from(token.as_str());
        }
        let answer = send_json(
            clouds,
            keys,
            call(SAVINGS_TARGET, region, "recommendations request"),
            &body,
            budget,
        )
        .await?;
        recommendations.extend(
            array(answer.get("items"))
                .iter()
                .filter_map(read_recommendation),
        );
        let next = text(answer.get("nextToken"));
        if next.is_empty() || next == token {
            complete = true;
            break;
        }
        token = next;
    }

    let mut details_read = 0;
    for recommendation in &mut recommendations {
        if recommendation.kind != SavingKind::Commitment
            || details_read >= AWS_COMMITMENT_DETAILS_MAX
        {
            continue;
        }
        details_read += 1;
        let body = json!({ "recommendationId": recommendation.recommendation_id });
        match send_json(
            clouds,
            keys,
            call(
                RECOMMENDATION_TARGET,
                region,
                "recommendation details request",
            ),
            &body,
            budget,
        )
        .await
        {
            Ok(answer) => {
                if let Some(details) = read_commitment_details(&answer) {
                    recommendation.commitment_details = Some(details);
                }
            }
            Err(ReadError::Cloud(error)) if error.kind == FailureKind::Authentication => {
                return Err(ReadError::Cloud(error));
            }
            Err(ReadError::BudgetSpent) => break,
            Err(ReadError::Cloud(_)) => {}
        }
    }
    Ok((recommendations, complete))
}

/// `describeAwsCostFailure` of the savings: Cost Optimization Hub not turned on is turned on
/// once, a refusal is fixed by running the setup command again, anything else is tried again.
pub fn describe_savings_failure(error: &CloudError) -> (CostState, String) {
    let body = if error.body.is_empty() {
        error.message.as_str()
    } else {
        error.body.as_str()
    };
    let lower = body.to_lowercase();
    if lower.contains("enroll") || lower.contains("opt in") || lower.contains("opted in") {
        return (
            CostState::NotSetUp,
            "Cost Optimization Hub is not turned on for this account. Turn it on once, free: aws cost-optimization-hub update-enrollment-status --status Active --region us-east-1 (add --include-member-accounts in an organization's management account).".to_string(),
        );
    }
    if error.kind == FailureKind::Permission {
        return (
            CostState::NotAllowed,
            "The role may not read Cost Optimization Hub (cost-optimization-hub:ListRecommendations). Run the setup command again to allow it.".to_string(),
        );
    }
    (
        CostState::Failed,
        js::slice(&error.message, 500).to_string(),
    )
}

/// `readRecommendations`: the recommendations of the accounts read - an organization's every
/// account's, one account's its own - or why they could not be read, said to each account. A
/// refused credential is the error.
async fn read_recommendations(
    clouds: &Clouds,
    keys: &AwsKeys,
    region: &str,
    accounts: &[String],
    organization: bool,
    budget: &ReadBudget,
) -> Result<SavingsRead, CloudError> {
    let failed = |state: CostState, message: String| SavingsRead {
        accounts: AccountOutcome::all(accounts, state, Some(&message)),
        warnings: vec![message],
        complete: false,
        ..SavingsRead::default()
    };
    match read_cost_optimization_hub(clouds, keys, region, budget).await {
        Ok((_, false)) => Ok(SavingsRead {
            accounts: AccountOutcome::all(
                accounts,
                CostState::Failed,
                Some(TOO_MANY_RECOMMENDATIONS),
            ),
            complete: false,
            ..SavingsRead::default()
        }),
        Ok((recommendations, true)) => {
            let mut read: Vec<String> = accounts.to_vec();
            if organization {
                for recommendation in &recommendations {
                    if !read.contains(&recommendation.account_id) {
                        read.push(recommendation.account_id.clone());
                    }
                }
            }
            let recommendations = recommendations
                .into_iter()
                .filter(|recommendation| {
                    organization || accounts.contains(&recommendation.account_id)
                })
                .collect();
            Ok(SavingsRead {
                recommendations,
                accounts: AccountOutcome::all(&read, CostState::Reading, None),
                warnings: Vec::new(),
                complete: true,
                commitments: Vec::new(),
                commitment_inventory: None,
            })
        }
        Err(ReadError::Cloud(error)) if error.kind == FailureKind::Authentication => Err(error),
        Err(ReadError::BudgetSpent) => Ok(failed(
            CostState::Failed,
            BUDGET_SPENT_BEFORE_RECOMMENDATIONS.to_string(),
        )),
        Err(ReadError::Cloud(error)) => {
            let (state, message) = describe_savings_failure(&error);
            Ok(failed(state, message))
        }
    }
}

/// `getManagementAccountId`: the account of the role an organization is read through.
pub fn management_account_id(settings: &ConnectionSettings) -> String {
    let role_arn = settings.config_text("roleArn");
    let parts: Vec<&str> = role_arn.split(':').collect();
    if parts.len() >= 6 && parts[0] == "arn" {
        parts[4].to_string()
    } else {
        String::new()
    }
}

/// The AWS connector's `readSavings`: Cost Optimization Hub's recommendations for the
/// connection's accounts, and what their Savings Plans and Reserved Instances cover, read with
/// the connection's own credential - an organization's management account's, which reads every
/// account's. A refused credential is the error that fails the read.
pub async fn read_savings(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    state: &Map<String, Value>,
    now: DateTime<Utc>,
    budget: &ReadBudget,
) -> Result<SavingsRead, CloudError> {
    let Some(region) = cost_region(settings) else {
        let accounts = cost_accounts(settings, state);
        return Ok(SavingsRead {
            accounts: AccountOutcome::all(&accounts, CostState::NotSetUp, Some(GOV_CLOUD_SAVINGS)),
            complete: true,
            commitments: accounts
                .iter()
                .take(1)
                .map(|account| {
                    (
                        account.clone(),
                        summary(
                            CostState::NotSetUp,
                            Some(AWS_GOV_CLOUD_COMMITMENTS),
                            CLOUD_COST_DEFAULT_CURRENCY,
                            false,
                            &[],
                            now,
                        ),
                    )
                })
                .collect(),
            ..SavingsRead::default()
        });
    };
    // `getCostCredentials`: the connection's own credential, and the account it is in, asked
    // when no read has said it yet.
    let home_region = sts_region(settings);
    let signed_in = sign_in(clouds, settings, home_region, "").await?;
    let keys = signed_in.keys();
    let organization = is_organization(settings);
    let mut accounts = cost_accounts(settings, state);
    if !organization && accounts.first().is_none_or(String::is_empty) {
        accounts = vec![caller_identity(clouds, keys, home_region).await?.account];
    }
    let mut result =
        read_recommendations(clouds, keys, region, &accounts, organization, budget).await?;
    let call = AwsCommitmentCall {
        clouds,
        keys,
        region,
        budget,
    };
    let commitments = read_aws_commitments(call, now, organization).await?;
    let management = if organization {
        management_account_id(settings)
    } else {
        String::new()
    };
    let account_id = if management.is_empty() {
        accounts.first().cloned().unwrap_or_default()
    } else {
        management
    };
    let reading =
        commitments.get("state").and_then(Value::as_str) == Some(CostState::Reading.as_str());
    let message = commitments
        .get("message")
        .and_then(Value::as_str)
        .filter(|message| !message.is_empty())
        .map(str::to_string);
    if !account_id.is_empty() {
        result.commitments.push((account_id.clone(), commitments));
    }
    if let (false, Some(message)) = (reading, message) {
        result.warnings.push(message);
    }
    // Every plan and reservation, with its term, end and use (`AwsCommitmentInventory`).
    let inventory = read_aws_commitment_inventory(call, now, &account_id, organization).await?;
    if let Some(message) = inventory.message.as_ref().filter(|m| !m.is_empty()) {
        result.warnings.push(message.clone());
    }
    result.commitment_inventory = Some(inventory);
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::super::savings::json;
    use super::super::savings::tests_fixture;
    use super::*;
    use crate::cloud_savings::aws::AwsKeys;
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::any;
    use axum::Router;
    use serde_json::json as sjson;
    use std::time::Duration;
    use tokio::net::TcpListener;
    use uuid::Uuid;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn cases<'a>(
        fixture: &'a Value,
        key: &str,
    ) -> Result<&'a Vec<Value>, Box<dyn std::error::Error>> {
        fixture[key]
            .as_array()
            .ok_or_else(|| format!("the fixture has no {key}").into())
    }

    #[test]
    fn actions_and_types_are_said_as_node_said_them() -> TestResult {
        let fixture = tests_fixture()?;
        for case in cases(&fixture, "awsKinds")? {
            let action = case[0].as_str().unwrap_or_default();
            assert_eq!(saving_kind(action).as_str(), case[1], "{action}");
            assert_eq!(describe_action(action), case[2], "{action}");
        }
        for case in cases(&fixture, "awsTypes")? {
            let resource_type = case[0].as_str().unwrap_or_default();
            assert_eq!(
                describe_resource_type(resource_type),
                case[1],
                "{resource_type}"
            );
        }
        Ok(())
    }

    #[test]
    fn what_a_commitment_would_buy_is_read_as_node_read_it() -> TestResult {
        let fixture = tests_fixture()?;
        for case in cases(&fixture, "details")? {
            assert_eq!(
                read_commitment_details(&case[0]).map_or(Value::Null, |details| details.to_json()),
                case[1],
                "{}",
                case[0]
            );
        }
        Ok(())
    }

    #[test]
    fn a_failure_is_said_as_node_said_it() -> TestResult {
        let fixture = tests_fixture()?;
        for case in cases(&fixture, "awsFailures")? {
            assert_eq!(
                json::failure(describe_savings_failure(&json::error(&case[0]))),
                case[1],
                "{}",
                case[0]
            );
        }
        Ok(())
    }

    #[test]
    fn each_item_becomes_the_recommendation_node_made_of_it() -> TestResult {
        let fixture = tests_fixture()?;
        let hub = &fixture["awsHub"];
        let read: Vec<Value> = cases(hub, "items")?
            .iter()
            .filter_map(read_recommendation)
            .map(|record| json::record(&record))
            .collect();
        // Node's own read also asked what each commitment would buy: its answers are read
        // by `read_commitment_details`, checked above.
        let node: Vec<Value> = cases(hub, "recommendations")?
            .iter()
            .map(|record| {
                let mut record = record.clone();
                if let Some(record) = record.as_object_mut() {
                    record.remove("commitmentDetails");
                }
                record
            })
            .collect();
        assert_eq!(read, node);
        Ok(())
    }

    #[tokio::test]
    async fn read_savings_handles_govcloud_org_non_org_and_budget_spent() -> TestResult {
        let now = Utc::now();
        // 1. GovCloud -> NotSetUp with commitments warning
        let mut gov_cfg = Map::new();
        gov_cfg.insert("regions".into(), sjson!("us-gov-west-1"));
        gov_cfg.insert("accountId".into(), sjson!("111122223333"));
        let gov_settings = ConnectionSettings {
            project_id: Uuid::new_v4(),
            connection_id: Uuid::new_v4(),
            provider: "aws".into(),
            config: gov_cfg,
            secrets: Map::new(),
        };
        let keys = AwsKeys {
            access_key_id: "AKIA1234567890123456".into(),
            secret_access_key: "secret".into(),
            session_token: None,
        };
        let app = Router::new()
            .route(
                "/aws/sts/{region}/",
                any(|| async {
                    (
                        StatusCode::OK,
                        "<GetCallerIdentityResponse><GetCallerIdentityResult><Account>111122223333</Account><Arn>arn:aws:iam::111122223333:user/u</Arn><UserId>AIDA</UserId></GetCallerIdentityResult></GetCallerIdentityResponse>",
                    )
                }),
            )
            .route(
                "/aws/{service}/{region}/",
                any(|headers: HeaderMap| async move {
                    let target = headers
                        .get("x-amz-target")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or_default();
                    if target.contains("ListRecommendations") {
                        return (
                            StatusCode::OK,
                            sjson!({
                                "items": [{
                                    "recommendationId": "rec-1",
                                    "accountId": "111122223333",
                                    "region": "us-east-1",
                                    "resourceId": "i-0123456789abcdef0",
                                    "resourceArn": "arn:aws:ec2:us-east-1:111122223333:instance/i-0123456789abcdef0",
                                    "currentResourceType": "Ec2Instance",
                                    "recommendedResourceType": "Ec2Instance",
                                    "actionType": "Rightsize",
                                    "estimatedMonthlySavings": 45.0,
                                    "estimatedMonthlyCost": 120.0,
                                    "currencyCode": "USD",
                                    "currentResourceSummary": "m5.large",
                                    "recommendedResourceSummary": "m5.medium",
                                    "source": "ComputeOptimizer"
                                }]
                            })
                            .to_string(),
                        );
                    }
                    if target.contains("GetSavingsPlansCoverage") {
                        return (StatusCode::OK, sjson!({"SavingsPlansCoverages": []}).to_string());
                    }
                    if target.contains("GetReservationCoverage") {
                        return (StatusCode::OK, sjson!({"CoveragesByTime": []}).to_string());
                    }
                    if target.contains("GetSavingsPlansUtilization") {
                        return (StatusCode::OK, sjson!({"SavingsPlansUtilizationsByTime": []}).to_string());
                    }
                    if target.contains("GetReservationUtilization") {
                        return (StatusCode::OK, sjson!({"UtilizationsByTime": []}).to_string());
                    }
                    (StatusCode::OK, sjson!({}).to_string())
                }),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let clouds = Clouds::local(&format!("http://{addr}"), keys)?;

        let budget = ReadBudget::new(50, Duration::from_secs(20));
        let gov_res = read_savings(&clouds, &gov_settings, &Map::new(), now, &budget)
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert!(gov_res.complete);
        assert_eq!(gov_res.accounts[0].state, CostState::NotSetUp);
        assert_eq!(gov_res.commitments.len(), 1);

        // management_account_id helper
        let mut org_cfg = Map::new();
        org_cfg.insert("authMethod".into(), sjson!("aws-access-key"));
        org_cfg.insert("scope".into(), sjson!("organization"));
        org_cfg.insert(
            "roleArn".into(),
            sjson!("arn:aws:iam::999988887777:role/OrgRead"),
        );
        let mut aws_sec = Map::new();
        aws_sec.insert("accessKeyId".into(), sjson!("AKIA1234567890123456"));
        aws_sec.insert("secretAccessKey".into(), sjson!("secret"));
        let org_settings = ConnectionSettings {
            project_id: Uuid::new_v4(),
            connection_id: Uuid::new_v4(),
            provider: "aws".into(),
            config: org_cfg,
            secrets: aws_sec.clone(),
        };
        assert_eq!(management_account_id(&org_settings), "999988887777");
        assert_eq!(management_account_id(&gov_settings), "");

        // 2. Commercial single account (caller_identity fallback when state/config has no accountId)
        let mut single_cfg = Map::new();
        single_cfg.insert("authMethod".into(), sjson!("aws-access-key"));
        let single_settings = ConnectionSettings {
            project_id: Uuid::new_v4(),
            connection_id: Uuid::new_v4(),
            provider: "aws".into(),
            config: single_cfg,
            secrets: aws_sec,
        };
        let res_single = read_savings(&clouds, &single_settings, &Map::new(), now, &budget)
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert!(res_single.complete);
        assert_eq!(res_single.recommendations.len(), 1);
        assert!(res_single.commitment_inventory.is_some());

        // 3. Organization read + zero-call budget spent path
        let res_org = read_savings(&clouds, &org_settings, &Map::new(), now, &budget)
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert!(res_org.complete);
        let zero_budget = ReadBudget::new(0, Duration::from_secs(10));
        let res_spent = read_savings(&clouds, &org_settings, &Map::new(), now, &zero_budget)
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert!(!res_spent.complete);

        // 4. Commitment recommendation (triggers GetRecommendation details) + non-enrolled / permission errors
        let mode = std::sync::Arc::new(std::sync::atomic::AtomicU8::new(0));
        let mode_srv = std::sync::Arc::clone(&mode);
        let app2 = Router::new()
            .route(
                "/aws/sts/{region}/",
                any(|| async {
                    (
                        StatusCode::OK,
                        "<GetCallerIdentityResponse><GetCallerIdentityResult><Account>111122223333</Account><Arn>arn:aws:iam::111122223333:user/u</Arn><UserId>AIDA</UserId></GetCallerIdentityResult></GetCallerIdentityResponse>",
                    )
                }),
            )
            .route(
                "/aws/{service}/{region}/",
                any(move |headers: HeaderMap| {
                    let mode_srv = std::sync::Arc::clone(&mode_srv);
                    async move {
                        let target = headers
                            .get("x-amz-target")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or_default();
                        let cur = mode_srv.load(std::sync::atomic::Ordering::SeqCst);
                        if target.contains("ListRecommendations") {
                            if cur == 1 {
                                return (
                                    StatusCode::BAD_REQUEST,
                                    sjson!({"message": "Account is not enrolled in Cost Optimization Hub"}).to_string(),
                                );
                            }
                            if cur == 2 {
                                return (
                                    StatusCode::FORBIDDEN,
                                    sjson!({"__type": "AccessDeniedException", "message": "denied"}).to_string(),
                                );
                            }
                            if cur >= 3 {
                                let n = mode_srv.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                                return (
                                    StatusCode::OK,
                                    sjson!({"items": [], "nextToken": format!("more-{n}")}).to_string(),
                                );
                            }
                            return (
                                StatusCode::OK,
                                sjson!({
                                    "items": [{
                                        "recommendationId": "rec-sp-1",
                                        "accountId": "111122223333",
                                        "region": "us-east-1",
                                        "resourceId": "sp-1",
                                        "currentResourceType": "Ec2InstanceSavingsPlans",
                                        "recommendedResourceType": "Ec2InstanceSavingsPlans",
                                        "actionType": "PurchaseSavingsPlans",
                                        "estimatedMonthlySavings": 150.0,
                                        "estimatedMonthlyCost": 400.0,
                                        "currencyCode": "USD",
                                        "source": "BillingAndCostManagement"
                                    }]
                                })
                                .to_string(),
                            );
                        }
                        if target.contains("GetRecommendation") {
                            return (
                                StatusCode::OK,
                                sjson!({
                                    "recommendedResourceDetails": {
                                        "ec2InstanceSavingsPlans": {
                                            "configuration": {
                                                "term": "OneYear",
                                                "paymentOption": "NoUpfront",
                                                "hourlyCommitment": "0.50",
                                                "instanceFamily": "m5",
                                                "accountScope": "Linked"
                                            }
                                        }
                                    }
                                })
                                .to_string(),
                            );
                        }
                        (
                            StatusCode::FORBIDDEN,
                            sjson!({"__type": "AccessDeniedException", "message": "no ce"}).to_string(),
                        )
                    }
                }),
            );
        let listener2 = TcpListener::bind("127.0.0.1:0").await?;
        let addr2 = listener2.local_addr()?;
        let srv2 = tokio::spawn(async move {
            let _ = axum::serve(listener2, app2).await;
        });
        let clouds2 = Clouds::local(
            &format!("http://{addr2}"),
            AwsKeys {
                access_key_id: "AKIA1234567890123456".into(),
                secret_access_key: "secret".into(),
                session_token: None,
            },
        )?;
        let res_commit = read_savings(&clouds2, &single_settings, &Map::new(), now, &budget)
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert_eq!(res_commit.recommendations.len(), 1);
        assert!(res_commit.recommendations[0].commitment_details.is_some());
        assert!(!res_commit.warnings.is_empty());

        mode.store(1, std::sync::atomic::Ordering::SeqCst);
        let res_unenrolled = read_savings(&clouds2, &single_settings, &Map::new(), now, &budget)
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert!(!res_unenrolled.complete);
        assert_eq!(res_unenrolled.accounts[0].state, CostState::NotSetUp);

        mode.store(2, std::sync::atomic::Ordering::SeqCst);
        let res_denied = read_savings(&clouds2, &single_settings, &Map::new(), now, &budget)
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert!(!res_denied.complete);
        assert_eq!(res_denied.accounts[0].state, CostState::NotAllowed);

        // Mode 3: endless nextToken hits MAX_RECOMMENDATION_PAGES -> Ok((_, false)) -> TOO_MANY_RECOMMENDATIONS (lines 341-349)
        mode.store(3, std::sync::atomic::Ordering::SeqCst);
        let big_budget = ReadBudget::new(200, std::time::Duration::from_secs(10));
        let res_many = read_savings(&clouds2, &single_settings, &Map::new(), now, &big_budget)
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert!(!res_many.complete);
        assert_eq!(res_many.accounts[0].state, CostState::Failed);

        // Cover every describe_resource_type branch
        for raw in [
            "Ec2Instance",
            "Ec2AutoScalingGroup",
            "EbsVolume",
            "LambdaFunction",
            "EcsService",
            "RdsDbInstance",
            "RdsDbInstanceStorage",
            "AuroraDbClusterStorage",
            "DynamoDbReservedCapacity",
            "Ec2InstanceSavingsPlans",
            "ComputeSavingsPlans",
            "SageMakerSavingsPlans",
            "Ec2ReservedInstances",
            "RdsReservedInstances",
            "OpenSearchReservedInstances",
            "RedshiftReservedInstances",
            "ElastiCacheReservedInstances",
            "MemoryDbReservedInstances",
            "CustomResource",
        ] {
            assert!(!describe_resource_type(raw).is_empty());
        }

        srv2.abort();
        Ok(())
    }
}
