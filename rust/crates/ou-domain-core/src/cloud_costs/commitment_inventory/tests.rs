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
