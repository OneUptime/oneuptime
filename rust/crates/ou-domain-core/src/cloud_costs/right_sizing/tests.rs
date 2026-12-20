use super::*;
use chrono::TimeZone;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn now() -> Result<DateTime<Utc>, Box<dyn std::error::Error>> {
    Utc.with_ymd_and_hms(2026, 11, 20, 12, 0, 0)
        .single()
        .ok_or_else(|| "valid date".into())
}

fn obs(cpu_p95: f64, cpu_max: f64, memory_peak: Option<f64>) -> UsageObservation {
    UsageObservation {
        cpu_p95_percent: Some(cpu_p95),
        cpu_max_percent: Some(cpu_max),
        memory_peak_percent: memory_peak,
        samples: 4032,
        observed_hours: 14.0 * 24.0,
        memory_samples: memory_peak.map(|_| 4032),
        memory_source: memory_peak.map(|_| MemorySource::Cloud),
        memory_host: None,
    }
}

#[test]
fn profiles_and_stored_metric_names_match_node() -> TestResult {
    let profiles = right_sizing_profiles();
    assert_eq!(profiles.len(), 10);
    let ec2 = get_right_sizing_profile("AWS", "aws::ec2::instance").ok_or("ec2")?;
    assert_eq!(ec2.cpu.names, vec!["amazonaws.com/aws/ec2/cpuutilization"]);
    assert_eq!(ec2.cpu.to_percent, 1.0);
    assert!(ec2.memory.is_none());
    assert!(is_host_vm_profile(&ec2));

    let cache = get_right_sizing_profile("aws", "AWS::ElastiCache::CacheCluster").ok_or("cache")?;
    assert_eq!(
        cache.memory.as_ref().map(|m| m.names.clone()),
        Some(vec![
            "amazonaws.com/aws/elasticache/databasememoryusagepercentage".to_string()
        ])
    );
    assert!(!is_host_vm_profile(&cache));

    let azure_vm =
        get_right_sizing_profile("azure", "Microsoft.Compute/virtualMachines").ok_or("az")?;
    assert_eq!(
        azure_vm.cpu.names,
        vec![
            "azure_percentage_cpu_average",
            "azure_percentage_cpu_maximum",
            "azure_percentage_cpu_minimum",
            "azure_percentage_cpu_total",
        ]
    );
    assert!(is_host_vm_profile(&azure_vm));

    let gce = get_right_sizing_profile("gcp", "gce_instance").ok_or("gce")?;
    assert_eq!(gce.cpu.to_percent, 100.0);
    assert_eq!(
        read_cloud_resource_size(
            &gce,
            Some(&json!({
                "machineType": "https://www.googleapis.com/compute/v1/projects/acme/zones/europe-west1-b/machineTypes/n2-standard-16"
            }))
        ),
        Some("n2-standard-16".to_string())
    );
    assert!(read_cloud_resource_size(&ec2, Some(&json!({ "InstanceType": "   " }))).is_none());
    Ok(())
}

#[test]
fn all_five_size_ladders_match_node() {
    // AWS
    assert_eq!(
        get_cloud_size_steps(SizeLadder::Aws, Some("m5.2xlarge")),
        SizeSteps {
            is_known: true,
            is_burstable: false,
            smaller: Some("m5.xlarge".to_string()),
            larger: Some("m5.4xlarge".to_string()),
        }
    );
    assert_eq!(
        get_cloud_size_steps(SizeLadder::Aws, Some("db.r6g.4xlarge")).smaller,
        Some("db.r6g.2xlarge".to_string())
    );
    assert_eq!(
        get_cloud_size_steps(SizeLadder::Aws, Some("m5.24xlarge")).smaller,
        Some("m5.12xlarge".to_string())
    );
    assert_eq!(
        get_cloud_size_steps(SizeLadder::Aws, Some("m6g.medium")).larger,
        Some("m6g.large".to_string())
    );
    assert!(get_cloud_size_steps(SizeLadder::Aws, Some("t3.large")).is_burstable);
    assert!(get_cloud_size_steps(SizeLadder::Aws, Some("db.t3.medium")).is_burstable);
    assert!(!get_cloud_size_steps(SizeLadder::Aws, Some("m5.metal")).is_known);

    // Azure VM
    assert_eq!(
        get_cloud_size_steps(SizeLadder::AzureVm, Some("Standard_D8s_v5")),
        SizeSteps {
            is_known: true,
            is_burstable: false,
            smaller: Some("Standard_D4s_v5".to_string()),
            larger: Some("Standard_D16s_v5".to_string()),
        }
    );
    assert_eq!(
        get_cloud_size_steps(SizeLadder::AzureVm, Some("Standard_D4ds_v4")).smaller,
        Some("Standard_D2ds_v4".to_string())
    );
    assert!(get_cloud_size_steps(SizeLadder::AzureVm, Some("Standard_B2ms")).is_burstable);
    assert!(!get_cloud_size_steps(SizeLadder::AzureVm, Some("Standard_D3_v2")).is_known);
    assert!(!get_cloud_size_steps(SizeLadder::AzureVm, Some("Standard_E16-4s_v5")).is_known);

    // Azure App Service plan
    assert_eq!(
        get_cloud_size_steps(SizeLadder::AzureAppServicePlan, Some("p1v3")).smaller,
        Some("P0v3".to_string())
    );
    assert!(!get_cloud_size_steps(SizeLadder::AzureAppServicePlan, Some("EP1")).is_known);

    // GCP Machine
    assert_eq!(
        get_cloud_size_steps(SizeLadder::GcpMachine, Some("n2-standard-16")),
        SizeSteps {
            is_known: true,
            is_burstable: false,
            smaller: Some("n2-standard-8".to_string()),
            larger: Some("n2-standard-32".to_string()),
        }
    );
    assert_eq!(
        get_cloud_size_steps(SizeLadder::GcpMachine, Some("e2-highmem-16")).larger,
        None
    );
    assert_eq!(
        get_cloud_size_steps(SizeLadder::GcpMachine, Some("n2-custom-8-32768")).smaller,
        Some("n2-custom-4-16384".to_string())
    );
    assert_eq!(
        get_cloud_size_steps(SizeLadder::GcpMachine, Some("n2-custom-6-24576")).smaller,
        None
    );
    assert!(get_cloud_size_steps(SizeLadder::GcpMachine, Some("e2-micro")).is_burstable);

    // GCP Cloud SQL
    assert_eq!(
        get_cloud_size_steps(SizeLadder::GcpCloudSql, Some("db-custom-4-16384")).smaller,
        Some("db-custom-2-8192".to_string())
    );
    assert_eq!(
        get_cloud_size_steps(SizeLadder::GcpCloudSql, Some("db-custom-2-7680")).smaller,
        Some("db-custom-1-3840".to_string())
    );
    assert!(get_cloud_size_steps(SizeLadder::GcpCloudSql, Some("db-f1-micro")).is_burstable);
}

#[test]
fn verdict_host_memory_and_evidence_match_node() -> TestResult {
    let ec2 = get_right_sizing_profile("aws", "AWS::EC2::Instance").ok_or("ec2")?;
    let cost = ResourceDailyCost {
        amount: 9.2,
        currency: "USD".to_string(),
        days: 30,
    };
    // Peak 30%: 4x = 120% > 100% -> steps down only once (factor 2: m5.xlarge).
    let sizing = build_cloud_right_sizing(
        &ec2,
        Some("m5.2xlarge"),
        &obs(14.0, 30.0, None),
        Some(&cost),
    );
    assert_eq!(sizing.verdict, RightSizingVerdict::Overprovisioned);
    assert_eq!(sizing.recommended_size.as_deref(), Some("m5.xlarge"));
    assert_eq!(sizing.factor, 2);
    let expected_monthly = round_money(9.2 * CLOUD_DAYS_IN_AVERAGE_MONTH);
    assert_eq!(sizing.monthly_cost, Some(expected_monthly));
    assert_eq!(sizing.monthly_savings, round_money(expected_monthly * 0.5));

    // Host memory 60% prevents halving (60 * 2 = 120 > 70); host memory 12% allows quartering.
    let host_high = MemoryReading {
        source: MemorySource::Host,
        peak_percent: Some(60.0),
        samples: 2016,
        observed_hours: 7.0 * 24.0,
        host: Some(MemoryHost {
            id: "h1".to_string(),
            name: "web-1".to_string(),
        }),
    };
    let blocked = build_cloud_right_sizing(
        &ec2,
        Some("m5.2xlarge"),
        &with_memory_reading(&obs(10.0, 20.0, None), Some(&host_high)),
        None,
    );
    assert_eq!(blocked.verdict, RightSizingVerdict::RightSized);

    let host_low = MemoryReading {
        peak_percent: Some(12.34),
        ..host_high
    };
    let shrunk = build_cloud_right_sizing(
        &ec2,
        Some("m5.2xlarge"),
        &with_memory_reading(&obs(10.0, 20.0, None), Some(&host_low)),
        None,
    );
    assert_eq!(shrunk.verdict, RightSizingVerdict::Overprovisioned);
    assert_eq!(shrunk.recommended_size.as_deref(), Some("m5.large"));
    assert_eq!(shrunk.factor, 4);
    assert_eq!(
        to_right_sizing_evidence(&shrunk),
        json!({
            "cpuP95Percent": 10,
            "cpuMaxPercent": 20,
            "memoryPeakPercent": 12.3,
            "observedDays": 14,
            "factor": 4,
            "isSavingUpperBound": false,
            "memorySource": "host",
            "memoryHostName": "web-1",
        })
    );

    // Host with < 6 days of history is ignored.
    let young_host = MemoryReading {
        observed_hours: 48.0,
        ..host_low
    };
    assert!(!is_memory_reading_usable(Some(&young_host)));
    Ok(())
}

#[test]
fn daily_cost_rows_and_grouping_match_node() -> TestResult {
    let costs = read_daily_cost_rows(&[
        json!({ "resourceKey": "a", "currencyCode": "USD", "total": 140, "days": 14 }),
        json!({ "resourceKey": "a", "currencyCode": "EUR", "total": 2, "days": 1 }),
        json!({ "resourceKey": "b", "currencyCode": "EUR", "total": "60", "days": "30" }),
        json!({ "resourceKey": "c", "currencyCode": "USD", "total": 0, "days": 3 }),
        json!({ "resourceKey": "e", "total": 31, "days": 31 }),
    ]);
    assert_eq!(
        costs.get("a"),
        Some(&ResourceDailyCost {
            amount: 10.0,
            currency: "USD".to_string(),
            days: 14,
        })
    );
    assert_eq!(
        costs.get("b"),
        Some(&ResourceDailyCost {
            amount: 2.0,
            currency: "EUR".to_string(),
            days: 30,
        })
    );
    assert!(!costs.contains_key("c"));
    assert_eq!(
        costs.get("e"),
        Some(&ResourceDailyCost {
            amount: 1.0,
            currency: "USD".to_string(),
            days: 30,
        })
    );

    let stmt = build_daily_costs_statement(
        Uuid::nil(),
        &["arn:aws:ec2:us-east-1:123456789012:instance/i-1".to_string()],
        now()? - ChronoDuration::days(30),
        now()?,
    );
    assert!(stmt.sql.contains("sum(cost) AS total"));
    assert!(stmt.sql.contains("uniqExact(toDate(day, 'UTC')) AS days"));
    assert!(stmt.sql.contains("GROUP BY resourceKey, currencyCode"));
    Ok(())
}
