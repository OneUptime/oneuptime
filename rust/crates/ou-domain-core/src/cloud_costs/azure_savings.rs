//! The ways to spend less Azure recommends (`AzureCloudConnector.readSavings`): each
//! subscription's Azure Advisor cost recommendations, eight subscriptions at a time
//! (`readAzureAdvisor`, `AzureCosts.ts`).
//!
//! A subscription whose recommendations could not all be read keeps what it has, and says why.
//! Then each subscription's commitments ([`super::commitments`]), the least recently read first,
//! until Cost Management's limits or the read's budget stop them: the others are read next time.
//! An app whose secret has expired, or that is refused, fails the read.

use super::azure::MAX_SUBSCRIPTIONS;
use super::azure_pacing::{CostReader, QueryError};
use super::commitment_inventory::read_azure_commitment_inventory;
use super::commitments::read_azure_commitments;
use super::records::{
    order_least_recently_read, AccountOutcome, CostState, ReadBudget, CLOUD_COST_DEFAULT_CURRENCY,
};
use super::savings::{
    amount, object, text, SavingKind, SavingRecord, SavingsRead, SAVINGS_SOURCE_AZURE,
};
use super::summary::iso;
use crate::cloud_reads::azure_inventory::{is_budget_spent, Arm};
use crate::cloud_savings::azure::explain_expired_secret;
use crate::cloud_savings::cloud::{CloudError, ConnectionSettings, FailureKind, URI_COMPONENT};
use crate::cloud_savings::clouds::Clouds;
use chrono::{DateTime, Utc};
use futures::stream::{self, StreamExt};
use ou_model_hooks::js;
use percent_encoding::utf8_percent_encode;
use serde_json::{json, Map, Value};

/// Advisor's API version (`AZURE_ADVISOR_API_VERSION`).
pub const AZURE_ADVISOR_API_VERSION: &str = "2023-01-01";
/// How many subscriptions are read at once (`CONCURRENCY`).
const CONCURRENCY: usize = 8;

/// A subscription whose recommendations had more pages than one read takes.
pub const TOO_MANY_RECOMMENDATIONS: &str =
    "There were more recommendations than one read takes: they are read again tomorrow.";
/// `CloudReadBudgetSpent`'s own words.
const BUDGET_SPENT: &str = "The read reached its limit for this run.";

/// `getAzureSavingKind`: what an Advisor cost recommendation asks, from its type and its words.
pub fn saving_kind(recommendation_type: &str, solution: &str) -> SavingKind {
    let kind = js::trim(recommendation_type).to_lowercase();
    let words = solution.to_lowercase();
    if kind == "skuchange" {
        return SavingKind::Rightsize;
    }
    if kind == "shutdown" {
        return SavingKind::Idle;
    }
    let says = |phrases: &[&str]| phrases.iter().any(|phrase| words.contains(phrase));
    if says(&["reserved instance", "reservation", "savings plan"]) {
        return SavingKind::Commitment;
    }
    if says(&["right-size", "right size", "resize"]) {
        return SavingKind::Rightsize;
    }
    if says(&["delete", "unattached", "unused", "idle", "shut down"]) {
        return SavingKind::Idle;
    }
    if says(&["upgrade", "newer"]) {
        return SavingKind::Upgrade;
    }
    SavingKind::Other
}

/// `readAzureAdvisorRecommendation`: one Advisor recommendation as OneUptime keeps it; `None`
/// for one that is not about cost, or saves nothing.
pub fn read_recommendation(item: &Value, subscription_id: &str) -> Option<SavingRecord> {
    let item = object(Some(item));
    let id = text(item.get("id"));
    let properties = object(item.get("properties"));
    if id.is_empty() || text(properties.get("category")).to_lowercase() != "cost" {
        return None;
    }
    let extended = object(properties.get("extendedProperties"));
    let monthly = amount(extended.get("savingsAmount"));
    let annual = amount(extended.get("annualSavingsAmount"));
    let savings = if monthly > 0.0 {
        monthly
    } else if annual > 0.0 {
        annual / 12.0
    } else {
        0.0
    };
    if savings <= 0.0 {
        return None;
    }
    let description = object(properties.get("shortDescription"));
    let solution = {
        let solution = text(description.get("solution"));
        if solution.is_empty() {
            text(description.get("problem"))
        } else {
            solution
        }
    };
    let or = |first: String, second: String| if first.is_empty() { second } else { first };
    let currency = text(extended.get("savingsCurrency"));
    Some(SavingRecord {
        recommendation_id: id,
        account_id: subscription_id.to_string(),
        region: or(
            text(extended.get("regionId")),
            text(extended.get("location")),
        ),
        resource_id: text(object(properties.get("resourceMetadata")).get("resourceId")),
        resource_type: text(properties.get("impactedField")),
        resource_name: text(properties.get("impactedValue")),
        kind: saving_kind(&text(extended.get("recommendationType")), &solution),
        action: if solution.is_empty() {
            "Review".to_string()
        } else {
            solution
        },
        current_configuration: text(extended.get("currentSku")),
        recommended_configuration: text(extended.get("targetSku")),
        monthly_savings: savings,
        monthly_cost: None,
        currency: if currency.is_empty() {
            CLOUD_COST_DEFAULT_CURRENCY.to_string()
        } else {
            currency
        },
        effort: text(properties.get("impact")),
        source: SAVINGS_SOURCE_AZURE,
        commitment_details: None,
    })
}

/// `readAzureAdvisor`: a subscription's cost recommendations, every page to Advisor's last or
/// fifty, and whether every page was read.
pub(crate) async fn read_advisor(
    arm: &Arm<'_>,
    subscription_id: &str,
) -> Result<(Vec<SavingRecord>, bool), CloudError> {
    let encode = |text: &str| utf8_percent_encode(text, URI_COMPONENT).to_string();
    let url = format!(
        "{}/subscriptions/{}/providers/Microsoft.Advisor/recommendations?api-version={AZURE_ADVISOR_API_VERSION}&$filter={}",
        arm.management(),
        encode(subscription_id),
        encode("Category eq 'Cost'"),
    );
    let (items, complete) = arm.list_all(&url, "Advisor recommendations").await?;
    Ok((
        items
            .iter()
            .filter_map(|item| read_recommendation(item, subscription_id))
            .collect(),
        complete,
    ))
}

/// `describeAzureCostFailure` of the savings: a refusal is fixed by running the setup command
/// again; anything else is tried again.
pub fn describe_savings_failure(error: &CloudError) -> (CostState, String) {
    if error.kind == FailureKind::Permission {
        return (
            CostState::NotAllowed,
            "The app may not read Azure Advisor's recommendations: run the setup command again."
                .to_string(),
        );
    }
    let message = if is_budget_spent(error) {
        BUDGET_SPENT
    } else {
        error.message.as_str()
    };
    (CostState::Failed, js::slice(message, 500).to_string())
}

/// `getCostSubscriptions`: the subscriptions the read reached, else those the connection
/// names, else every one the app may see that is not turned off - fifty at most.
async fn cost_subscriptions(
    arm: &Arm<'_>,
    settings: &ConnectionSettings,
    state: &Map<String, Value>,
) -> Result<Vec<String>, CloudError> {
    let reached: Vec<String> = state
        .get("accounts")
        .and_then(Value::as_array)
        .map(|accounts| {
            accounts
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let mut subscriptions = if reached.is_empty() {
        arm.subscriptions(settings).await?
    } else {
        reached
    };
    subscriptions.truncate(MAX_SUBSCRIPTIONS);
    Ok(subscriptions)
}

/// The Azure connector's `readCommitments`: each subscription's commitments, the least recently
/// read first, until Cost Management's limits or the read's budget stop them; when each was
/// read is kept (`azureCommitmentsReadAt`), for the subscriptions the read is about.
async fn read_commitments(
    clouds: &Clouds,
    arm: &Arm<'_>,
    settings: &ConnectionSettings,
    state: &mut Map<String, Value>,
    subscriptions: &[String],
    now: DateTime<Utc>,
    budget: &ReadBudget,
) -> Result<Vec<(String, Map<String, Value>)>, CloudError> {
    let costs = CostReader::new(clouds, arm.cost_management(settings), budget);
    let mut read_at: Map<String, Value> = state
        .get("azureCommitmentsReadAt")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let ordered = order_least_recently_read(subscriptions.to_vec(), |id: &String| {
        read_at
            .get(&id.to_lowercase())
            .and_then(Value::as_str)
            .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
            .map(|at| at.with_timezone(&Utc))
    });
    let mut commitments = Vec::new();
    for subscription_id in ordered {
        match read_azure_commitments(&costs, &subscription_id, now).await {
            Ok(summary) => {
                read_at.insert(subscription_id.to_lowercase(), json!(iso(now)));
                commitments.push((subscription_id, summary));
            }
            Err(QueryError::Throttled(_) | QueryError::BudgetSpent) => break,
            Err(QueryError::Cloud(error)) => return Err(explain_expired_secret(error)),
        }
    }
    let kept: Map<String, Value> = subscriptions
        .iter()
        .filter_map(|id| {
            let key = id.to_lowercase();
            read_at
                .get(&key)
                .filter(|at| !js::is_falsy(Some(at)))
                .map(|at| (key, at.clone()))
        })
        .collect();
    state.insert("azureCommitmentsReadAt".to_string(), Value::Object(kept));
    Ok(commitments)
}

/// The Azure connector's `readSavings`: each subscription's Advisor recommendations, or why
/// they could not be read, and what its commitments cover. An expired secret, or a refused app,
/// is the error that fails the read.
pub async fn read_savings(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    state: &mut Map<String, Value>,
    now: DateTime<Utc>,
    budget: &ReadBudget,
) -> Result<SavingsRead, CloudError> {
    let arm = Arm::signed_in(clouds, settings, budget)
        .await
        .map_err(explain_expired_secret)?;
    let subscriptions = cost_subscriptions(&arm, settings, state)
        .await
        .map_err(explain_expired_secret)?;
    let outcomes: Vec<Result<(Vec<SavingRecord>, bool), CloudError>> = stream::iter(
        subscriptions
            .iter()
            .map(|subscription_id| read_advisor(&arm, subscription_id))
            .collect::<Vec<_>>(),
    )
    .buffered(CONCURRENCY)
    .collect()
    .await;

    let mut result = SavingsRead {
        complete: true,
        ..SavingsRead::default()
    };
    for (subscription_id, outcome) in subscriptions.iter().zip(outcomes) {
        let (state, message) = match outcome {
            Ok((recommendations, true)) => {
                result.recommendations.extend(recommendations);
                result.accounts.push(AccountOutcome::new(
                    subscription_id,
                    CostState::Reading,
                    None,
                ));
                continue;
            }
            Ok((_, false)) => (CostState::Failed, TOO_MANY_RECOMMENDATIONS.to_string()),
            Err(error) => {
                let explained = explain_expired_secret(error.clone());
                if explained.kind == FailureKind::Authentication {
                    return Err(explained);
                }
                describe_savings_failure(&error)
            }
        };
        result
            .accounts
            .push(AccountOutcome::new(subscription_id, state, Some(&message)));
        result.warnings.push(message);
        result.complete = false;
    }
    result.commitments =
        read_commitments(clouds, &arm, settings, state, &subscriptions, now, budget).await?;
    // The tenant's reservations and savings plans (`AzureCommitmentInventory`).
    let inventory = read_azure_commitment_inventory(&arm, &subscriptions, now)
        .await
        .map_err(explain_expired_secret)?;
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
    fn advisors_recommendations_are_read_as_node_read_them() -> TestResult {
        let fixture = tests_fixture()?;
        for case in cases(&fixture, "azureKinds")? {
            let kind = saving_kind(
                case[0].as_str().unwrap_or_default(),
                case[1].as_str().unwrap_or_default(),
            );
            assert_eq!(kind.as_str(), case[2], "{case}");
        }
        for case in cases(&fixture, "advisor")? {
            assert_eq!(
                json::or_null(read_recommendation(&case[0], "sub-1")),
                case[1],
                "{}",
                case[0]
            );
        }
        for case in cases(&fixture, "azureFailures")? {
            assert_eq!(
                json::failure(describe_savings_failure(&json::error(&case[0]))),
                case[1],
                "{}",
                case[0]
            );
        }
        Ok(())
    }
}
