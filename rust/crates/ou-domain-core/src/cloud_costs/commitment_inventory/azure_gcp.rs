use super::*;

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

pub(super) fn pick_azure_account(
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

pub(super) fn read_gcp_vcpus(commitment: &Map<String, Value>) -> Option<f64> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud_savings::aws::AwsKeys;
    use axum::extract::Path;
    use axum::http::StatusCode;
    use axum::routing::get;
    use axum::Router;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tokio::net::TcpListener;
    use uuid::Uuid;

    #[tokio::test]
    async fn azure_and_gcp_commitment_inventory_cover_parsing_and_error_states(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // GCP helpers
        let gcp_map = json!({
            "name": "cud-1",
            "region": "https://compute.googleapis.com/compute/v1/projects/p1/regions/us-central1",
            "status": "ACTIVE",
            "type": "GENERAL_PURPOSE_N2",
            "plan": "TWELVE_MONTH",
            "startTimestamp": "2026-01-01T00:00:00Z",
            "endTimestamp": "2027-01-01T00:00:00Z",
            "resources": [
                { "type": "VCPU", "amount": "16" },
                { "type": "MEMORY", "amount": "65536" },
                { "type": "LOCAL_SSD", "amount": "375" },
                { "type": "ACCELERATOR", "amount": "2", "acceleratorType": "zones/us-central1-a/acceleratorTypes/nvidia-l4" },
                { "type": "VCPU", "amount": "0" }
            ],
            "licenseResource": {
                "license": "https://www.googleapis.com/compute/v1/projects/suse/global/licenses/sles-15",
                "amount": ""
            }
        })
        .as_object()
        .cloned()
        .ok_or("obj")?;
        let desc = describe_gcp_commitment_resources(&gcp_map);
        assert!(
            desc.contains("vCPU")
                && desc.contains("GB memory")
                && desc.contains("local SSD")
                && desc.contains("nvidia-l4")
                && desc.contains("sles-15")
        );
        assert_eq!(read_gcp_vcpus(&gcp_map), Some(16.0));
        assert_eq!(read_gcp_commitment_state("ACTIVE"), CommitmentState::Active);
        assert_eq!(
            read_gcp_commitment_state("NOT_YET_ACTIVE"),
            CommitmentState::Queued
        );
        assert_eq!(
            read_gcp_commitment_state("EXPIRED"),
            CommitmentState::Expired
        );
        assert_eq!(
            read_gcp_commitment_state("RETIRED"),
            CommitmentState::Retired
        );
        let rec = read_gcp_commitment(&gcp_map, "p1").ok_or("rec")?;
        assert_eq!(rec.name, "cud-1");
        assert_eq!(rec.region, "us-central1");
        assert!(read_gcp_commitment(&Map::new(), "p1").is_none());

        // read_gcp_commitment_inventory across success, partial permission, all permission, budget spent, failure, auth error
        let projects = vec!["p1".to_string(), "p2".to_string()];
        let partial = read_gcp_commitment_inventory(&projects, |p| {
            let p = p.to_string();
            let gcp_map = gcp_map.clone();
            async move {
                if p == "p1" {
                    Ok((vec![gcp_map], true))
                } else {
                    Err(ReadError::Cloud(CloudError {
                        kind: FailureKind::Permission,
                        ..CloudError::settings("denied")
                    }))
                }
            }
        })
        .await
        .map_err(|e| format!("{e:?}"))?;
        assert_eq!(partial.state, CostState::Reading);
        assert_eq!(partial.records.len(), 1);
        assert!(partial.message.is_some());

        let all_refused = read_gcp_commitment_inventory(&["p1".to_string()], |_| async {
            Err(ReadError::Cloud(CloudError {
                kind: FailureKind::Permission,
                ..CloudError::settings("denied")
            }))
        })
        .await
        .map_err(|e| format!("{e:?}"))?;
        assert_eq!(all_refused.state, CostState::NotAllowed);

        let budget_out = read_gcp_commitment_inventory(&["p1".to_string()], |_| async {
            Err(ReadError::BudgetSpent)
        })
        .await
        .map_err(|e| format!("{e:?}"))?;
        assert_eq!(budget_out.state, CostState::Failed);

        let other_err = read_gcp_commitment_inventory(&["p1".to_string()], |_| async {
            Err(ReadError::Cloud(CloudError::settings("boom")))
        })
        .await
        .map_err(|e| format!("{e:?}"))?;
        assert_eq!(other_err.state, CostState::Failed);

        let auth_err = read_gcp_commitment_inventory(&["p1".to_string()], |_| async {
            Err(ReadError::Cloud(CloudError {
                kind: FailureKind::Authentication,
                ..CloudError::settings("bad auth")
            }))
        })
        .await;
        assert!(auth_err.is_err());

        // Azure commitment inventory against local Axum (success, partial 403, all 403, 500 failure)
        let mode = Arc::new(AtomicUsize::new(0));
        let m = mode.clone();
        let app = Router::new().route(
            "/{*rest}",
            get(move |Path(rest): Path<String>| {
                let m = m.clone();
                async move {
                    let cur = m.load(Ordering::SeqCst);
                    if cur == 1 && rest.contains("savingsPlans") {
                        return (StatusCode::FORBIDDEN, r#"{"error":{"message":"denied"}}"#.to_string());
                    }
                    if cur == 2 {
                        return (StatusCode::FORBIDDEN, r#"{"error":{"message":"denied"}}"#.to_string());
                    }
                    if cur == 3 {
                        return (StatusCode::INTERNAL_SERVER_ERROR, "boom".to_string());
                    }
                    if rest.contains("reservations") {
                        return (
                            StatusCode::OK,
                            json!({
                                "value": [{
                                    "id": "/providers/Microsoft.Capacity/reservationOrders/o1/reservations/r1",
                                    "name": "r1",
                                    "location": "eastus",
                                    "sku": { "name": "Standard_D2s_v3" },
                                    "properties": {
                                        "displayName": "VM RI",
                                        "reservedResourceType": "VirtualMachines",
                                        "appliedScopeType": "Single",
                                        "appliedScopes": ["/subscriptions/sub-1"],
                                        "provisioningState": "Succeeded",
                                        "term": "P1Y",
                                        "billingPlan": "Upfront",
                                        "quantity": 2,
                                        "effectiveDateTime": "2026-01-01T00:00:00Z",
                                        "expiryDateTime": "2027-01-01T00:00:00Z",
                                        "renew": true,
                                        "utilization": {
                                            "aggregates": [
                                                { "grain": 30, "grainUnit": "days", "value": 85.0 },
                                                { "grain": 7, "grainUnit": "days", "value": 90.0 }
                                            ]
                                        }
                                    }
                                }]
                            })
                            .to_string(),
                        );
                    }
                    (
                        StatusCode::OK,
                        json!({
                            "value": [{
                                "id": "/providers/Microsoft.BillingBenefits/savingsPlanOrders/o2/savingsPlans/sp1",
                                "name": "sp1",
                                "properties": {
                                    "displayName": "Compute SP",
                                    "appliedScopeType": "Shared",
                                    "provisioningState": "Succeeded",
                                    "term": "P3Y",
                                    "billingPlan": "P1M",
                                    "effectiveDateTime": "2026-01-01T00:00:00Z",
                                    "expiryDateTime": "2029-01-01T00:00:00Z",
                                    "commitment": { "amount": 5.0, "currencyCode": "USD", "grain": "Hourly" },
                                    "utilization": {
                                        "aggregates": [
                                            { "grain": 30, "grainUnit": "days", "value": 75.0 }
                                        ]
                                    }
                                }
                            }]
                        })
                        .to_string(),
                    )
                }
            })
            .post(|| async {
                (
                    StatusCode::OK,
                    json!({"access_token": "az-tok", "expires_in": 3600}).to_string(),
                )
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let clouds = Clouds::local(
            &base,
            AwsKeys {
                access_key_id: "k".into(),
                secret_access_key: "s".into(),
                session_token: None,
            },
        )?;
        let budget = ReadBudget::new(100, std::time::Duration::from_secs(10));
        let az_settings = ConnectionSettings {
            project_id: Uuid::nil(),
            connection_id: Uuid::nil(),
            provider: "azure".into(),
            config: Map::from_iter([
                ("tenantId".into(), json!("contoso.onmicrosoft.com")),
                (
                    "clientId".into(),
                    json!("22222222-3333-4444-5555-666666666666"),
                ),
            ]),
            secrets: Map::from_iter([("clientSecret".into(), json!("az-secret"))]),
        };
        let arm = Arm::signed_in(&clouds, &az_settings, &budget)
            .await
            .map_err(|e| format!("{e:?}"))?;
        let subs = vec!["sub-1".to_string()];
        let now = Utc::now();

        let az_ok = read_azure_commitment_inventory(&arm, &subs, now)
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert_eq!(az_ok.state, CostState::Reading);
        assert_eq!(az_ok.records.len(), 2);

        mode.store(1, Ordering::SeqCst);
        let az_partial = read_azure_commitment_inventory(&arm, &subs, now)
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert_eq!(az_partial.state, CostState::Reading);
        assert!(az_partial.message.is_some());

        mode.store(2, Ordering::SeqCst);
        let az_refused = read_azure_commitment_inventory(&arm, &subs, now)
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert_eq!(az_refused.state, CostState::NotAllowed);

        mode.store(3, Ordering::SeqCst);
        let az_fail = read_azure_commitment_inventory(&arm, &subs, now)
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert_eq!(az_fail.state, CostState::Failed);
        Ok(())
    }
}
