//! OneUptime's own right-sizing of cloud resources from their CPU and memory metrics
//! (Node's `Types/Cloud/CloudRightSizing.ts` and `CloudRightSizingWriter.ts`).
//!
//! Once a day, right after a cloud connection keeps its cloud recommender's recommendations
//! (`cloud_costs::savings`), every right-sizable resource linked to that connection that no
//! recommender speaks for (`rightsize`, `idle`, or `upgrade`) is judged from the last 14 days
//! of its CPU and memory metrics in `MetricItemV3` (plus, for VMs where OneUptime's host
//! collector runs, the linked host's `system.memory.utilization` in `state = 'used'`) and what
//! it cost a day over the last 30 days in `CloudCostV1`.
//!
//! Over-provisioned resources with a smaller step on their cloud's size ladder are kept as
//! `CloudCostRecommendation` rows with `source = "OneUptime"`,
//! `recommendationId = "oneuptime-rightsize:<cloudResourceId>"`, and structured `evidence`,
//! counted right alongside the cloud recommender's rows in `CloudAccount.savingsSummary`.

use super::lane::resource_key;
use super::records::CLOUD_COST_DEFAULT_CURRENCY;
use super::savings::{SavingKind, SAVINGS_SOURCE_ONEUPTIME};
use super::writer::COST_TABLE;
use crate::cloud_budgets::costs::add_days;
use crate::cloud_reads::aws_catalog::stored_metric_name as aws_stored_metric_name;
use crate::cloud_reads::azure_catalog::stored_metric_name as azure_stored_metric_name;
use crate::cloud_tags::hosts::{linked_hosts_of_vms, vm_type, LinkedHost, VmFacts};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_db_ch::{
    distribution_aware_aggregation_expression, format_clickhouse_datetime,
    format_clickhouse_datetime64, percentile_sample_fanout_expression, AggregationType,
    ChParamType, ClickHouseClient, ParamOptions, QuerySettings, Statement, TimeoutOverflowMode,
    METRIC_ROW_HAS_RECORDED_VALUE_SQL,
};
use ou_model_hooks::js;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use uuid::Uuid;

const METRIC_TABLE: &str = "MetricItemV3";
const LIMIT_MAX: usize = 100_000;
const COLUMN_SHORT_TEXT: usize = 100;
const COLUMN_LONG_TEXT: usize = 500;
const HOUR_MS: f64 = 60.0 * 60.0 * 1000.0;

/// Days of readings evaluated (`CLOUD_RIGHT_SIZING_WINDOW_DAYS`).
pub const CLOUD_RIGHT_SIZING_WINDOW_DAYS: i64 = 14;
/// Minimum history in hours: 6 days (`CLOUD_RIGHT_SIZING_MIN_OBSERVED_HOURS`).
pub const CLOUD_RIGHT_SIZING_MIN_OBSERVED_HOURS: f64 = 6.0 * 24.0;
/// Minimum CPU readings: 1 day of 5-minute samples (`CLOUD_RIGHT_SIZING_MIN_SAMPLES`).
pub const CLOUD_RIGHT_SIZING_MIN_SAMPLES: u64 = 288;
/// Target CPU p95 ceiling at the smaller size (`CLOUD_RIGHT_SIZING_CPU_TARGET_PERCENT`).
pub const CLOUD_RIGHT_SIZING_CPU_TARGET_PERCENT: f64 = 60.0;
/// Target CPU peak ceiling at the smaller size (`CLOUD_RIGHT_SIZING_CPU_PEAK_PERCENT`).
pub const CLOUD_RIGHT_SIZING_CPU_PEAK_PERCENT: f64 = 100.0;
/// Target memory peak ceiling at the smaller size (`CLOUD_RIGHT_SIZING_MEMORY_TARGET_PERCENT`).
pub const CLOUD_RIGHT_SIZING_MEMORY_TARGET_PERCENT: f64 = 70.0;
/// CPU p95 floor above which a resource is under-provisioned (`CLOUD_RIGHT_SIZING_CPU_HOT_PERCENT`).
pub const CLOUD_RIGHT_SIZING_CPU_HOT_PERCENT: f64 = 85.0;
/// Memory peak floor above which a resource is under-provisioned (`CLOUD_RIGHT_SIZING_MEMORY_HOT_PERCENT`).
pub const CLOUD_RIGHT_SIZING_MEMORY_HOT_PERCENT: f64 = 90.0;
/// Maximum size halvings at once: to a quarter (`CLOUD_RIGHT_SIZING_MAX_STEPS_DOWN`).
pub const CLOUD_RIGHT_SIZING_MAX_STEPS_DOWN: usize = 2;
/// Average days per month (`CLOUD_DAYS_IN_AVERAGE_MONTH`).
pub const CLOUD_DAYS_IN_AVERAGE_MONTH: f64 = 365.25 / 12.0;
/// Prefix of OneUptime right-sizing recommendation IDs (`CLOUD_RIGHT_SIZING_RECOMMENDATION_PREFIX`).
pub const CLOUD_RIGHT_SIZING_RECOMMENDATION_PREFIX: &str = "oneuptime-rightsize:";
/// Maximum resources sized per connection per day (`CLOUD_RIGHT_SIZING_MAX_RESOURCES`).
pub const CLOUD_RIGHT_SIZING_MAX_RESOURCES: usize = 2000;
/// Maximum attributes grouped by in one ClickHouse read (`CLOUD_RIGHT_SIZING_MAX_GROUP_KEYS`).
pub const CLOUD_RIGHT_SIZING_MAX_GROUP_KEYS: usize = 10;
/// Maximum linked hosts per host-memory ClickHouse read (`CLOUD_RIGHT_SIZING_HOSTS_PER_READ`).
pub const CLOUD_RIGHT_SIZING_HOSTS_PER_READ: usize = 200;
/// Days over which a resource's daily cost is computed (`CLOUD_RIGHT_SIZING_COST_DAYS`).
pub const CLOUD_RIGHT_SIZING_COST_DAYS: i64 = 30;
/// Effort level stored on OneUptime right-sizing rows (`CLOUD_RIGHT_SIZING_EFFORT`).
pub const CLOUD_RIGHT_SIZING_EFFORT: &str = "Medium";
/// Action stored on OneUptime right-sizing rows (`CLOUD_RIGHT_SIZING_ACTION`).
pub const CLOUD_RIGHT_SIZING_ACTION: &str = "Rightsize";
/// Host collector memory utilization metric (`CLOUD_HOST_MEMORY_METRIC`).
pub const CLOUD_HOST_MEMORY_METRIC: &str = "system.memory.utilization";
/// Attribute naming the memory state (`CLOUD_HOST_MEMORY_STATE_ATTRIBUTE`).
pub const CLOUD_HOST_MEMORY_STATE_ATTRIBUTE: &str = "state";
/// State value for active memory excluding cache/buffers (`CLOUD_HOST_MEMORY_STATE_USED`).
pub const CLOUD_HOST_MEMORY_STATE_USED: &str = "used";
/// Attribute naming the host (`CLOUD_HOST_NAME_ATTRIBUTE`).
pub const CLOUD_HOST_NAME_ATTRIBUTE: &str = "resource.host.name";
/// Scale factor from 0..1 ratio to percent (`CLOUD_HOST_MEMORY_TO_PERCENT`).
pub const CLOUD_HOST_MEMORY_TO_PERCENT: f64 = 100.0;
/// Maximum host name length kept in evidence (`CLOUD_RIGHT_SIZING_HOST_NAME_MAX_LENGTH`).
pub const CLOUD_RIGHT_SIZING_HOST_NAME_MAX_LENGTH: usize = 200;

/// Recommendation ID for OneUptime's right-sizing of `cloud_resource_id`.
pub fn right_sizing_recommendation_id(cloud_resource_id: Uuid) -> String {
    format!("{CLOUD_RIGHT_SIZING_RECOMMENDATION_PREFIX}{cloud_resource_id}")
}

/// Whether a recommendation ID is OneUptime's own right-sizing.
pub fn is_right_sizing_recommendation_id(recommendation_id: &str) -> bool {
    recommendation_id.starts_with(CLOUD_RIGHT_SIZING_RECOMMENDATION_PREFIX)
}

/// Whether a recommendation is a cloud recommender's word on a resource's size (`rightsize`,
/// `idle`, or `upgrade` — never `commitment`, and never OneUptime's own right-sizing).
pub fn is_recommender_size_recommendation(kind: &str, recommendation_id: &str) -> bool {
    !is_right_sizing_recommendation_id(recommendation_id)
        && matches!(kind, "rightsize" | "idle" | "upgrade")
}

// ---------------------------------------------------------------------------------------------
// Profiles & size ladders (`Types/Cloud/CloudRightSizing.ts`)
// ---------------------------------------------------------------------------------------------

/// How a cloud names its sizes (`CloudSizeLadder`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SizeLadder {
    /// AWS EC2, RDS, ElastiCache (`m5.2xlarge`, `db.r6g.xlarge`, `cache.r6g.large`).
    Aws,
    /// Azure VMs and flexible servers (`Standard_D8s_v5`, `Standard_D4ds_v4`).
    AzureVm,
    /// Azure App Service plans (`P1v3`, `S2`).
    AzureAppServicePlan,
    /// Google Compute Engine machine types (`n2-standard-16`, `n2-custom-8-32768`).
    GcpMachine,
    /// Google Cloud SQL tiers (`db-custom-4-16384`, `db-n1-standard-4`).
    GcpCloudSql,
}

/// Stored metric names and percent scale (`CloudRightSizingMetric`).
#[derive(Debug, Clone, PartialEq)]
pub struct RightSizingMetric {
    /// Stored metric names in lowercase.
    pub names: Vec<String>,
    /// Multiplier to express readings as a percentage (`1.0` or `100.0`).
    pub to_percent: f64,
}

/// Right-sizing profile for one cloud resource type (`CloudRightSizingProfile`).
#[derive(Debug, Clone, PartialEq)]
pub struct RightSizingProfile {
    /// Cloud provider (`aws`, `azure`, `gcp`).
    pub provider: &'static str,
    /// Resource type as the catalog spells it.
    pub resource_type: &'static str,
    /// Property in `cloudProperties` holding the size.
    pub size_property: &'static str,
    /// Size ladder.
    pub ladder: SizeLadder,
    /// CPU metric spec.
    pub cpu: RightSizingMetric,
    /// Optional cloud memory percentage metric spec.
    pub memory: Option<RightSizingMetric>,
    /// Whether the resource's bill also includes storage (databases).
    pub bill_holds_more_than_size: bool,
    /// Resource type label used on `CloudCostRecommendation.resourceType`.
    pub saving_resource_type: &'static str,
}

fn aws_names(namespace: &str, metric: &str) -> Vec<String> {
    vec![aws_stored_metric_name(namespace, metric).to_lowercase()]
}

fn azure_names(metric: &str) -> Vec<String> {
    ["Average", "Maximum", "Minimum", "Total"]
        .iter()
        .map(|agg| azure_stored_metric_name(metric, agg))
        .collect()
}

/// All 10 right-sizing profiles (`CLOUD_RIGHT_SIZING_PROFILES`).
pub fn right_sizing_profiles() -> Vec<RightSizingProfile> {
    vec![
        RightSizingProfile {
            provider: "aws",
            resource_type: "AWS::EC2::Instance",
            saving_resource_type: "EC2 instance",
            size_property: "InstanceType",
            ladder: SizeLadder::Aws,
            cpu: RightSizingMetric {
                names: aws_names("AWS/EC2", "CPUUtilization"),
                to_percent: 1.0,
            },
            memory: None,
            bill_holds_more_than_size: false,
        },
        RightSizingProfile {
            provider: "aws",
            resource_type: "AWS::RDS::DBInstance",
            saving_resource_type: "RDS DB instance",
            size_property: "DBInstanceClass",
            ladder: SizeLadder::Aws,
            cpu: RightSizingMetric {
                names: aws_names("AWS/RDS", "CPUUtilization"),
                to_percent: 1.0,
            },
            memory: None,
            bill_holds_more_than_size: true,
        },
        RightSizingProfile {
            provider: "aws",
            resource_type: "AWS::ElastiCache::CacheCluster",
            saving_resource_type: "ElastiCache cluster",
            size_property: "CacheNodeType",
            ladder: SizeLadder::Aws,
            cpu: RightSizingMetric {
                names: aws_names("AWS/ElastiCache", "CPUUtilization"),
                to_percent: 1.0,
            },
            memory: Some(RightSizingMetric {
                names: aws_names("AWS/ElastiCache", "DatabaseMemoryUsagePercentage"),
                to_percent: 1.0,
            }),
            bill_holds_more_than_size: false,
        },
        RightSizingProfile {
            provider: "aws",
            resource_type: "AWS::ElastiCache::ReplicationGroup",
            saving_resource_type: "ElastiCache replication group",
            size_property: "CacheNodeType",
            ladder: SizeLadder::Aws,
            cpu: RightSizingMetric {
                names: aws_names("AWS/ElastiCache", "CPUUtilization"),
                to_percent: 1.0,
            },
            memory: Some(RightSizingMetric {
                names: aws_names("AWS/ElastiCache", "DatabaseMemoryUsagePercentage"),
                to_percent: 1.0,
            }),
            bill_holds_more_than_size: false,
        },
        RightSizingProfile {
            provider: "azure",
            resource_type: "Microsoft.Compute/virtualMachines",
            saving_resource_type: "Virtual machine",
            size_property: "vmSize",
            ladder: SizeLadder::AzureVm,
            cpu: RightSizingMetric {
                names: azure_names("Percentage CPU"),
                to_percent: 1.0,
            },
            memory: None,
            bill_holds_more_than_size: false,
        },
        RightSizingProfile {
            provider: "azure",
            resource_type: "Microsoft.DBforPostgreSQL/flexibleServers",
            saving_resource_type: "PostgreSQL flexible server",
            size_property: "skuName",
            ladder: SizeLadder::AzureVm,
            cpu: RightSizingMetric {
                names: azure_names("cpu_percent"),
                to_percent: 1.0,
            },
            memory: Some(RightSizingMetric {
                names: azure_names("memory_percent"),
                to_percent: 1.0,
            }),
            bill_holds_more_than_size: true,
        },
        RightSizingProfile {
            provider: "azure",
            resource_type: "Microsoft.DBforMySQL/flexibleServers",
            saving_resource_type: "MySQL flexible server",
            size_property: "skuName",
            ladder: SizeLadder::AzureVm,
            cpu: RightSizingMetric {
                names: azure_names("cpu_percent"),
                to_percent: 1.0,
            },
            memory: Some(RightSizingMetric {
                names: azure_names("memory_percent"),
                to_percent: 1.0,
            }),
            bill_holds_more_than_size: true,
        },
        RightSizingProfile {
            provider: "azure",
            resource_type: "Microsoft.Web/serverfarms",
            saving_resource_type: "App Service plan",
            size_property: "skuName",
            ladder: SizeLadder::AzureAppServicePlan,
            cpu: RightSizingMetric {
                names: azure_names("CpuPercentage"),
                to_percent: 1.0,
            },
            memory: Some(RightSizingMetric {
                names: azure_names("MemoryPercentage"),
                to_percent: 1.0,
            }),
            bill_holds_more_than_size: false,
        },
        RightSizingProfile {
            provider: "gcp",
            resource_type: "gce_instance",
            saving_resource_type: "Compute Engine instance",
            size_property: "machineType",
            ladder: SizeLadder::GcpMachine,
            cpu: RightSizingMetric {
                names: vec!["compute.googleapis.com/instance/cpu/utilization".to_string()],
                to_percent: 100.0,
            },
            memory: Some(RightSizingMetric {
                names: vec!["agent.googleapis.com/memory/percent_used".to_string()],
                to_percent: 1.0,
            }),
            bill_holds_more_than_size: false,
        },
        RightSizingProfile {
            provider: "gcp",
            resource_type: "cloudsql_database",
            saving_resource_type: "Cloud SQL instance",
            size_property: "settings.tier",
            ladder: SizeLadder::GcpCloudSql,
            cpu: RightSizingMetric {
                names: vec!["cloudsql.googleapis.com/database/cpu/utilization".to_string()],
                to_percent: 100.0,
            },
            memory: Some(RightSizingMetric {
                names: vec!["cloudsql.googleapis.com/database/memory/utilization".to_string()],
                to_percent: 100.0,
            }),
            bill_holds_more_than_size: true,
        },
    ]
}

/// Look up the right-sizing profile for `(provider, resource_type)` case-insensitively.
pub fn get_right_sizing_profile(provider: &str, resource_type: &str) -> Option<RightSizingProfile> {
    let provider = js::trim(provider).to_lowercase();
    let resource_type = js::trim(resource_type).to_lowercase();
    right_sizing_profiles().into_iter().find(|profile| {
        profile.provider == provider && profile.resource_type.to_lowercase() == resource_type
    })
}

/// Whether `profile` describes cloud VMs that a host collector can run on (`isCloudHostVmProfile`).
pub fn is_host_vm_profile(profile: &RightSizingProfile) -> bool {
    vm_type(profile.provider) == Some(profile.resource_type)
}

/// `readCloudResourceSize`: extracts the size name from `cloudProperties`, taking the tail after
/// the last `/` for URL-valued properties such as GCE `machineType`.
pub fn read_cloud_resource_size(
    profile: &RightSizingProfile,
    properties: Option<&Value>,
) -> Option<String> {
    let raw = properties
        .and_then(Value::as_object)?
        .get(profile.size_property)
        .and_then(Value::as_str)?;
    let trimmed = js::trim(raw);
    let tail = match trimmed.rfind('/') {
        Some(slash) => js::trim(&trimmed[slash + 1..]),
        None => trimmed,
    };
    if tail.is_empty() || tail.chars().count() > 100 {
        None
    } else {
        Some(tail.to_string())
    }
}

/// Neighboring sizes on a ladder (`CloudSizeSteps`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SizeSteps {
    /// Whether the size is recognized on this ladder.
    pub is_known: bool,
    /// Burstable / shared-core sizes are never right-sized here.
    pub is_burstable: bool,
    /// Size half as big, if one exists.
    pub smaller: Option<String>,
    /// Size twice as big, if one exists.
    pub larger: Option<String>,
}

impl SizeSteps {
    const fn not_sized() -> Self {
        Self {
            is_known: false,
            is_burstable: false,
            smaller: None,
            larger: None,
        }
    }

    const fn burstable() -> Self {
        Self {
            is_known: true,
            is_burstable: true,
            smaller: None,
            larger: None,
        }
    }
}

fn aws_half_of(step: &str) -> Option<&'static str> {
    match step {
        "xlarge" => Some("large"),
        "2xlarge" => Some("xlarge"),
        "4xlarge" => Some("2xlarge"),
        "8xlarge" => Some("4xlarge"),
        "16xlarge" => Some("8xlarge"),
        "32xlarge" => Some("16xlarge"),
        "24xlarge" => Some("12xlarge"),
        "48xlarge" => Some("24xlarge"),
        "18xlarge" => Some("9xlarge"),
        _ => None,
    }
}

fn aws_twice_of(step: &str) -> Option<&'static str> {
    match step {
        "medium" => Some("large"),
        "large" => Some("xlarge"),
        "xlarge" => Some("2xlarge"),
        "2xlarge" => Some("4xlarge"),
        "4xlarge" => Some("8xlarge"),
        "8xlarge" => Some("16xlarge"),
        "16xlarge" => Some("32xlarge"),
        "12xlarge" => Some("24xlarge"),
        "24xlarge" => Some("48xlarge"),
        "9xlarge" => Some("18xlarge"),
        _ => None,
    }
}

fn is_aws_known_size(step: &str) -> bool {
    matches!(
        step,
        "nano"
            | "micro"
            | "small"
            | "medium"
            | "large"
            | "xlarge"
            | "2xlarge"
            | "4xlarge"
            | "8xlarge"
            | "16xlarge"
            | "32xlarge"
            | "12xlarge"
            | "24xlarge"
            | "48xlarge"
            | "9xlarge"
            | "18xlarge"
            | "3xlarge"
            | "6xlarge"
            | "10xlarge"
            | "56xlarge"
            | "96xlarge"
            | "112xlarge"
    )
}

fn aws_steps(size: &str) -> SizeSteps {
    let lower = size.to_lowercase();
    let (prefix, rest) = if let Some(rest) = lower.strip_prefix("db.") {
        ("db.", rest)
    } else if let Some(rest) = lower.strip_prefix("cache.") {
        ("cache.", rest)
    } else {
        ("", lower.as_str())
    };
    let Some((family, step)) = rest.split_once('.') else {
        return SizeSteps::not_sized();
    };
    let valid_family = family.starts_with(|c: char| c.is_ascii_lowercase())
        && family
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    let valid_step = !step.is_empty()
        && step
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if !valid_family || !valid_step || !is_aws_known_size(step) {
        return SizeSteps::not_sized();
    }
    let is_burstable = family.as_bytes().first().is_some_and(|&b| b == b't')
        && family.as_bytes().get(1).is_some_and(u8::is_ascii_digit);
    if is_burstable {
        return SizeSteps::burstable();
    }
    SizeSteps {
        is_known: true,
        is_burstable: false,
        smaller: aws_half_of(step).map(|s| format!("{prefix}{family}.{s}")),
        larger: aws_twice_of(step).map(|s| format!("{prefix}{family}.{s}")),
    }
}

fn azure_vm_steps(size: &str) -> SizeSteps {
    let lower = size.to_lowercase();
    if let Some(after_b) = lower.strip_prefix("standard_b") {
        if after_b.as_bytes().first().is_some_and(u8::is_ascii_digit) {
            return SizeSteps::burstable();
        }
    }
    // Preserve exact casing of series and features as in Node's `Standard_${series}${count}${features}_v${version}`.
    if size.len() < "standard_".len() || !size[..9].eq_ignore_ascii_case("standard_") {
        return SizeSteps::not_sized();
    }
    let body = &size[9..];
    let Some((head, version_str)) = body.rsplit_once("_v").or_else(|| body.rsplit_once("_V"))
    else {
        return SizeSteps::not_sized();
    };
    if version_str.is_empty() || !version_str.bytes().all(|b| b.is_ascii_digit()) {
        return SizeSteps::not_sized();
    }
    let Ok(version) = version_str.parse::<u32>() else {
        return SizeSteps::not_sized();
    };
    let series_len = head.bytes().take_while(u8::is_ascii_alphabetic).count();
    if series_len == 0 {
        return SizeSteps::not_sized();
    }
    let series = &head[..series_len];
    let after_series = &head[series_len..];
    let digits_len = after_series.bytes().take_while(u8::is_ascii_digit).count();
    if digits_len == 0 {
        return SizeSteps::not_sized();
    }
    let Ok(vcpus) = after_series[..digits_len].parse::<u32>() else {
        return SizeSteps::not_sized();
    };
    let features = &after_series[digits_len..];
    if !features.bytes().all(|b| b.is_ascii_alphabetic()) {
        return SizeSteps::not_sized();
    }
    let min_version = match series.to_lowercase().as_str() {
        "d" | "e" | "dc" => Some(3),
        "ec" => Some(5),
        "f" | "l" => Some(2),
        _ => None,
    };
    if min_version.is_none_or(|min| version < min) {
        return SizeSteps::not_sized();
    }
    let smaller = match vcpus {
        4 => Some(2),
        8 => Some(4),
        16 => Some(8),
        32 => Some(16),
        64 => Some(32),
        96 => Some(48),
        _ => None,
    };
    let larger = match vcpus {
        2 => Some(4),
        4 => Some(8),
        8 => Some(16),
        16 => Some(32),
        32 => Some(64),
        48 => Some(96),
        _ => None,
    };
    if smaller.is_none() && larger.is_none() {
        return SizeSteps::not_sized();
    }
    SizeSteps {
        is_known: true,
        is_burstable: false,
        smaller: smaller.map(|count| format!("Standard_{series}{count}{features}_v{version}")),
        larger: larger.map(|count| format!("Standard_{series}{count}{features}_v{version}")),
    }
}

const APP_SERVICE_PLAN_TIERS: [&[&str]; 6] = [
    &["B1", "B2", "B3"],
    &["S1", "S2", "S3"],
    &["P1v2", "P2v2", "P3v2"],
    &["P0v3", "P1v3", "P2v3", "P3v3"],
    &["P1mv3", "P2mv3", "P3mv3", "P4mv3", "P5mv3"],
    &["I1v2", "I2v2", "I3v2"],
];

fn app_service_plan_steps(size: &str) -> SizeSteps {
    let wanted = js::trim(size).to_lowercase();
    for tier in APP_SERVICE_PLAN_TIERS {
        if let Some(index) = tier.iter().position(|sku| sku.to_lowercase() == wanted) {
            return SizeSteps {
                is_known: true,
                is_burstable: false,
                smaller: (index > 0).then(|| tier[index - 1].to_string()),
                larger: (index + 1 < tier.len()).then(|| tier[index + 1].to_string()),
            };
        }
    }
    SizeSteps::not_sized()
}

fn is_power_of_two(value: u32) -> bool {
    value > 0 && (value & (value - 1)) == 0
}

fn gcp_machine_steps(size: &str) -> SizeSteps {
    let name = js::trim(size).to_lowercase();
    if matches!(
        name.as_str(),
        "e2-micro" | "e2-small" | "e2-medium" | "f1-micro" | "g1-small"
    ) {
        return SizeSteps::burstable();
    }
    let parts: Vec<&str> = name.split('-').collect();
    if parts.len() == 3 {
        let (family, kind, vcpu_str) = (parts[0], parts[1], parts[2]);
        let valid_family = family.starts_with(|c: char| c.is_ascii_lowercase())
            && family
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
        if valid_family && matches!(kind, "standard" | "highmem" | "highcpu") {
            if let Ok(vcpus) = vcpu_str.parse::<u32>() {
                let range = match family {
                    "n1" => Some((1, 64)),
                    "n2" | "n2d" => Some((2, 128)),
                    "n4" => Some((2, 64)),
                    "e2" => Some((2, 32)),
                    "t2d" => Some((1, 32)),
                    "c2d" => Some((2, 32)),
                    _ => None,
                };
                if let Some((min_v, max_v)) = range {
                    if is_power_of_two(vcpus) && vcpus >= min_v && vcpus <= max_v {
                        let largest = if family == "e2" && kind == "highmem" {
                            16
                        } else {
                            max_v
                        };
                        return SizeSteps {
                            is_known: true,
                            is_burstable: false,
                            smaller: (vcpus / 2 >= min_v)
                                .then(|| format!("{family}-{kind}-{}", vcpus / 2)),
                            larger: (vcpus * 2 <= largest)
                                .then(|| format!("{family}-{kind}-{}", vcpus * 2)),
                        };
                    }
                }
            }
        }
    }
    if parts.len() == 4 && parts[1] == "custom" {
        let (family, vcpu_str, mem_str) = (parts[0], parts[2], parts[3]);
        let valid_family = family.starts_with(|c: char| c.is_ascii_lowercase())
            && family
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
        if valid_family {
            if let (Ok(vcpus), Ok(megabytes)) = (vcpu_str.parse::<u32>(), mem_str.parse::<u32>()) {
                let range = match family {
                    "n1" => Some((2, 64)),
                    "n2" => Some((2, 80)),
                    "n2d" => Some((2, 96)),
                    "e2" => Some((2, 32)),
                    _ => None,
                };
                if let Some((min_v, max_v)) = range {
                    if vcpus.is_multiple_of(2) && megabytes.is_multiple_of(256) {
                        let can_halve = vcpus / 2 >= min_v
                            && (vcpus / 2).is_multiple_of(2)
                            && megabytes.is_multiple_of(512);
                        return SizeSteps {
                            is_known: true,
                            is_burstable: false,
                            smaller: can_halve.then(|| {
                                format!("{family}-custom-{}-{}", vcpus / 2, megabytes / 2)
                            }),
                            larger: (vcpus * 2 <= max_v).then(|| {
                                format!("{family}-custom-{}-{}", vcpus * 2, megabytes * 2)
                            }),
                        };
                    }
                }
            }
        }
    }
    SizeSteps::not_sized()
}

fn is_cloud_sql_vcpu_count(vcpus: u32) -> bool {
    vcpus == 1 || (vcpus >= 2 && vcpus.is_multiple_of(2))
}

fn cloud_sql_steps(size: &str) -> SizeSteps {
    let tier = js::trim(size).to_lowercase();
    if matches!(tier.as_str(), "db-f1-micro" | "db-g1-small") {
        return SizeSteps::burstable();
    }
    let parts: Vec<&str> = tier.split('-').collect();
    if parts.len() == 4 && parts[0] == "db" && parts[1] == "custom" {
        if let (Ok(vcpus), Ok(megabytes)) = (parts[2].parse::<u32>(), parts[3].parse::<u32>()) {
            if is_cloud_sql_vcpu_count(vcpus) && megabytes.is_multiple_of(256) {
                let can_halve = vcpus >= 2
                    && is_cloud_sql_vcpu_count(vcpus / 2)
                    && megabytes.is_multiple_of(512);
                return SizeSteps {
                    is_known: true,
                    is_burstable: false,
                    smaller: can_halve
                        .then(|| format!("db-custom-{}-{}", vcpus / 2, megabytes / 2)),
                    larger: (vcpus * 2 <= 96)
                        .then(|| format!("db-custom-{}-{}", vcpus * 2, megabytes * 2)),
                };
            }
        }
    }
    if parts.len() == 4
        && parts[0] == "db"
        && parts[1] == "n1"
        && matches!(parts[2], "standard" | "highmem")
    {
        if let Ok(vcpus) = parts[3].parse::<u32>() {
            if is_power_of_two(vcpus) && vcpus <= 64 {
                return SizeSteps {
                    is_known: true,
                    is_burstable: false,
                    smaller: (vcpus >= 2).then(|| format!("db-n1-{}-{}", parts[2], vcpus / 2)),
                    larger: (vcpus * 2 <= 64).then(|| format!("db-n1-{}-{}", parts[2], vcpus * 2)),
                };
            }
        }
    }
    SizeSteps::not_sized()
}

/// `getCloudSizeSteps`: one step down or up `size` on `ladder`.
pub fn get_cloud_size_steps(ladder: SizeLadder, size: Option<&str>) -> SizeSteps {
    let name = size.map(js::trim).unwrap_or_default();
    if name.is_empty() {
        return SizeSteps::not_sized();
    }
    match ladder {
        SizeLadder::Aws => aws_steps(name),
        SizeLadder::AzureVm => azure_vm_steps(name),
        SizeLadder::AzureAppServicePlan => app_service_plan_steps(name),
        SizeLadder::GcpMachine => gcp_machine_steps(name),
        SizeLadder::GcpCloudSql => cloud_sql_steps(name),
    }
}

// ---------------------------------------------------------------------------------------------
// Verdict, host memory selection, and evidence (`Types/Cloud/CloudRightSizing.ts`)
// ---------------------------------------------------------------------------------------------

/// Right-sizing verdict (`CloudRightSizingVerdict`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RightSizingVerdict {
    /// A smaller size would still have headroom.
    Overprovisioned,
    /// Current size runs hot; a larger size would keep up.
    Underprovisioned,
    /// Current size fits usage.
    RightSized,
    /// Too few readings or too little history to judge.
    NotEnoughHistory,
    /// Size unknown, burstable, or off ladder.
    NotSized,
}

/// Where memory readings came from (`CloudMemorySource`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemorySource {
    /// Cloud provider monitoring (or cloud agent such as Ops Agent).
    Cloud,
    /// Linked OneUptime host collector.
    Host,
}

impl MemorySource {
    /// Wire value stored in `CloudCostRecommendation.evidence`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cloud => "cloud",
            Self::Host => "host",
        }
    }
}

/// Host identity attached to a host-memory reading (`CloudMemoryHost`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryHost {
    /// `Host` row ID.
    pub id: String,
    /// Display name (or `hostIdentifier`).
    pub name: String,
}

/// Memory reading from one source (`CloudMemoryReading`).
#[derive(Debug, Clone, PartialEq)]
pub struct MemoryReading {
    /// Source of reading.
    pub source: MemorySource,
    /// Peak memory utilization percentage.
    pub peak_percent: Option<f64>,
    /// Number of samples.
    pub samples: u64,
    /// Hours between first reading and window end.
    pub observed_hours: f64,
    /// Host info when `source == MemorySource::Host`.
    pub host: Option<MemoryHost>,
}

/// Observed CPU and memory over the 14-day window (`CloudUsageObservation`).
#[derive(Debug, Clone, PartialEq)]
pub struct UsageObservation {
    /// CPU p95 percentage.
    pub cpu_p95_percent: Option<f64>,
    /// CPU maximum percentage.
    pub cpu_max_percent: Option<f64>,
    /// Memory peak percentage.
    pub memory_peak_percent: Option<f64>,
    /// CPU sample count.
    pub samples: u64,
    /// Hours between first CPU reading and window end.
    pub observed_hours: f64,
    /// Memory sample count, when counted.
    pub memory_samples: Option<u64>,
    /// Memory source.
    pub memory_source: Option<MemorySource>,
    /// Linked host when memory came from host.
    pub memory_host: Option<MemoryHost>,
}

/// Daily cost over billed days in the last 30 (`CloudResourceDailyCost`).
#[derive(Debug, Clone, PartialEq)]
pub struct ResourceDailyCost {
    /// Daily average cost over billed days.
    pub amount: f64,
    /// Currency code.
    pub currency: String,
    /// Billed days (1..=30).
    pub days: i64,
}

/// Computed right-sizing result (`CloudRightSizing`).
#[derive(Debug, Clone, PartialEq)]
pub struct RightSizing {
    /// Verdict.
    pub verdict: RightSizingVerdict,
    /// Current size.
    pub current_size: Option<String>,
    /// Recommended size, if a step exists.
    pub recommended_size: Option<String>,
    /// Factor smaller (2 or 4) or larger (2); 1 if unchanged.
    pub factor: u32,
    /// Observed CPU p95 percent.
    pub cpu_p95_percent: Option<f64>,
    /// Observed CPU max percent.
    pub cpu_max_percent: Option<f64>,
    /// Observed memory peak percent.
    pub memory_peak_percent: Option<f64>,
    /// Memory source if read.
    pub memory_source: Option<MemorySource>,
    /// Linked host if memory came from host.
    pub memory_host: Option<MemoryHost>,
    /// Whole days observed (`floor(observed_hours / 24)`).
    pub observed_days: u64,
    /// CPU sample count.
    pub samples: u64,
    /// Estimated monthly cost, when billed by resource ID.
    pub monthly_cost: Option<f64>,
    /// Currency of monthly cost.
    pub currency: Option<String>,
    /// Estimated monthly savings (0 when unknown).
    pub monthly_savings: f64,
    /// Whether the resource's bill includes storage (`isSavingUpperBound`).
    pub is_saving_upper_bound: bool,
}

fn finite_non_neg(value: Option<f64>) -> Option<f64> {
    value.filter(|v| v.is_finite()).map(|v| v.max(0.0))
}

fn round_money(amount: f64) -> f64 {
    js::round(amount * 100.0) / 100.0
}

/// `isCloudMemoryReadingUsable`: cloud memory is usable as soon as it has a reading; host memory
/// requires the same minimum history as CPU (6 days, 288 samples).
pub fn is_memory_reading_usable(reading: Option<&MemoryReading>) -> bool {
    let Some(reading) = reading else {
        return false;
    };
    if finite_non_neg(reading.peak_percent).is_none() {
        return false;
    }
    if reading.source == MemorySource::Cloud {
        return true;
    }
    reading.samples >= CLOUD_RIGHT_SIZING_MIN_SAMPLES
        && reading.observed_hours.is_finite()
        && reading.observed_hours >= CLOUD_RIGHT_SIZING_MIN_OBSERVED_HOURS
}

/// `chooseCloudMemoryReading`: picks the usable source, or the one with more samples (cloud wins ties).
pub fn choose_memory_reading<'a>(
    cloud: Option<&'a MemoryReading>,
    host: Option<&'a MemoryReading>,
) -> Option<&'a MemoryReading> {
    let cloud = cloud.filter(|r| is_memory_reading_usable(Some(r)));
    let host = host.filter(|r| is_memory_reading_usable(Some(r)));
    match (cloud, host) {
        (Some(c), Some(h)) => {
            if h.samples > c.samples {
                Some(h)
            } else {
                Some(c)
            }
        }
        (Some(c), None) => Some(c),
        (None, Some(h)) => Some(h),
        (None, None) => None,
    }
}

/// `withCloudMemoryReading`: merges an optional host memory reading into a cloud observation.
pub fn with_memory_reading(
    observation: &UsageObservation,
    host: Option<&MemoryReading>,
) -> UsageObservation {
    let cloud = observation.memory_peak_percent.map(|peak| MemoryReading {
        source: MemorySource::Cloud,
        peak_percent: Some(peak),
        samples: observation.memory_samples.unwrap_or(0),
        observed_hours: observation.observed_hours,
        host: None,
    });
    let chosen = choose_memory_reading(cloud.as_ref(), host);
    let mut merged = observation.clone();
    match chosen {
        None => {
            merged.memory_peak_percent = None;
            merged.memory_source = None;
            merged.memory_host = None;
        }
        Some(chosen) => {
            merged.memory_peak_percent = chosen.peak_percent;
            merged.memory_samples = Some(chosen.samples);
            merged.memory_source = Some(chosen.source);
            merged.memory_host = if chosen.source == MemorySource::Host {
                chosen.host.clone()
            } else {
                None
            };
        }
    }
    merged
}

fn fits_smaller(factor: f64, cpu_p95: f64, cpu_max: Option<f64>, memory_peak: Option<f64>) -> bool {
    if cpu_p95 * factor > CLOUD_RIGHT_SIZING_CPU_TARGET_PERCENT {
        return false;
    }
    if cpu_max.is_some_and(|max| max * factor > CLOUD_RIGHT_SIZING_CPU_PEAK_PERCENT) {
        return false;
    }
    if memory_peak.is_some_and(|mem| mem * factor > CLOUD_RIGHT_SIZING_MEMORY_TARGET_PERCENT) {
        return false;
    }
    true
}

/// `buildCloudRightSizing`: computes a resource's right-sizing verdict, target size, and saving.
pub fn build_cloud_right_sizing(
    profile: &RightSizingProfile,
    size: Option<&str>,
    observation: &UsageObservation,
    daily_cost: Option<&ResourceDailyCost>,
) -> RightSizing {
    let cpu_p95 = finite_non_neg(observation.cpu_p95_percent);
    let cpu_max = finite_non_neg(observation.cpu_max_percent);
    let is_memory_from_host =
        observation.memory_source == Some(MemorySource::Host) && is_host_vm_profile(profile);
    let memory_peak = if profile.memory.is_some() || is_memory_from_host {
        finite_non_neg(observation.memory_peak_percent)
    } else {
        None
    };
    let memory_source = if memory_peak.is_none() {
        None
    } else if is_memory_from_host {
        Some(MemorySource::Host)
    } else {
        Some(MemorySource::Cloud)
    };
    let observed_hours = if observation.observed_hours.is_finite() {
        observation.observed_hours.max(0.0)
    } else {
        0.0
    };
    let cost = daily_cost.filter(|c| c.amount.is_finite() && c.amount > 0.0 && c.days > 0);
    let monthly_cost = cost.map(|c| round_money(c.amount * CLOUD_DAYS_IN_AVERAGE_MONTH));

    let mut result = RightSizing {
        verdict: RightSizingVerdict::NotSized,
        current_size: size.map(str::to_string),
        recommended_size: None,
        factor: 1,
        cpu_p95_percent: cpu_p95,
        cpu_max_percent: cpu_max,
        memory_peak_percent: memory_peak,
        memory_source,
        memory_host: if memory_source == Some(MemorySource::Host) {
            observation.memory_host.clone()
        } else {
            None
        },
        observed_days: (observed_hours / 24.0).floor() as u64,
        samples: observation.samples,
        monthly_cost,
        currency: cost.map(|c| c.currency.clone()),
        monthly_savings: 0.0,
        is_saving_upper_bound: profile.bill_holds_more_than_size,
    };

    let Some(size) = size.filter(|s| !s.is_empty()) else {
        return result;
    };
    let steps = get_cloud_size_steps(profile.ladder, Some(size));
    if steps.is_burstable || !steps.is_known {
        return result;
    }

    let Some(cpu_p95) = cpu_p95 else {
        result.verdict = RightSizingVerdict::NotEnoughHistory;
        return result;
    };
    if observation.samples < CLOUD_RIGHT_SIZING_MIN_SAMPLES
        || observed_hours < CLOUD_RIGHT_SIZING_MIN_OBSERVED_HOURS
    {
        result.verdict = RightSizingVerdict::NotEnoughHistory;
        return result;
    }

    let is_hot = cpu_p95 >= CLOUD_RIGHT_SIZING_CPU_HOT_PERCENT
        || memory_peak.is_some_and(|mem| mem >= CLOUD_RIGHT_SIZING_MEMORY_HOT_PERCENT);
    if is_hot {
        result.verdict = RightSizingVerdict::Underprovisioned;
        result.factor = if steps.larger.is_some() { 2 } else { 1 };
        result.recommended_size = steps.larger;
        return result;
    }

    let mut recommended: Option<String> = None;
    let mut factor: u32 = 1;
    let mut current = steps.clone();
    for _ in 0..CLOUD_RIGHT_SIZING_MAX_STEPS_DOWN {
        let Some(smaller) = current.smaller.clone() else {
            break;
        };
        if !fits_smaller(f64::from(factor * 2), cpu_p95, cpu_max, memory_peak) {
            break;
        }
        recommended = Some(smaller.clone());
        factor *= 2;
        current = get_cloud_size_steps(profile.ladder, Some(&smaller));
    }

    let Some(recommended) = recommended else {
        if steps.smaller.is_none() && fits_smaller(2.0, cpu_p95, cpu_max, memory_peak) {
            result.verdict = RightSizingVerdict::Overprovisioned;
        } else {
            result.verdict = RightSizingVerdict::RightSized;
        }
        return result;
    };

    result.verdict = RightSizingVerdict::Overprovisioned;
    result.recommended_size = Some(recommended);
    result.factor = factor;
    result.monthly_savings = monthly_cost
        .map(|cost| round_money(cost * (1.0 - 1.0 / f64::from(factor))))
        .unwrap_or(0.0);
    result
}

/// `hasCloudRightSizingChange`: whether a sizing has an actionable target size.
pub fn has_right_sizing_change(sizing: &RightSizing) -> bool {
    matches!(
        sizing.verdict,
        RightSizingVerdict::Overprovisioned | RightSizingVerdict::Underprovisioned
    ) && sizing
        .recommended_size
        .as_deref()
        .is_some_and(|s| !s.is_empty())
}

/// `toCloudRightSizingEvidence`: JSON stored in `CloudCostRecommendation.evidence`.
pub fn to_right_sizing_evidence(sizing: &RightSizing) -> Value {
    let round_tenth = |value: Option<f64>| {
        value.map_or(Value::Null, |v| {
            js::number_value(js::round(v * 10.0) / 10.0)
        })
    };
    let mut evidence = Map::new();
    evidence.insert(
        "cpuP95Percent".to_string(),
        round_tenth(sizing.cpu_p95_percent),
    );
    evidence.insert(
        "cpuMaxPercent".to_string(),
        round_tenth(sizing.cpu_max_percent),
    );
    evidence.insert(
        "memoryPeakPercent".to_string(),
        round_tenth(sizing.memory_peak_percent),
    );
    evidence.insert("observedDays".to_string(), json!(sizing.observed_days));
    evidence.insert("factor".to_string(), json!(sizing.factor));
    evidence.insert(
        "isSavingUpperBound".to_string(),
        Value::Bool(sizing.is_saving_upper_bound),
    );
    if sizing.memory_peak_percent.is_some() && sizing.memory_source == Some(MemorySource::Host) {
        evidence.insert(
            "memorySource".to_string(),
            json!(MemorySource::Host.as_str()),
        );
        if let Some(host) = &sizing.memory_host {
            let host_name = js::slice(
                js::trim(&host.name),
                CLOUD_RIGHT_SIZING_HOST_NAME_MAX_LENGTH,
            );
            if !host_name.is_empty() {
                evidence.insert("memoryHostName".to_string(), json!(host_name));
            }
        }
    }
    Value::Object(evidence)
}

// ---------------------------------------------------------------------------------------------
// Candidate selection, grouping, ClickHouse reads, and Postgres writer
// ---------------------------------------------------------------------------------------------

/// A `CloudResource` row loaded for right-sizing.
#[derive(Debug, Clone)]
pub struct ResourceRow {
    /// Row ID.
    pub id: Uuid,
    /// Display name.
    pub name: String,
    /// Provider (`aws`, `azure`, `gcp`).
    pub provider: String,
    /// Catalog resource type.
    pub resource_type: String,
    /// `cloudProperties` JSON.
    pub cloud_properties: Option<Value>,
    /// `telemetryAttributes` JSON.
    pub telemetry_attributes: Option<Value>,
    /// Provider resource ID (ARN, ARM ID, GCP full name).
    pub provider_resource_id: String,
    /// Cloud account / subscription / project ID.
    pub cloud_account_id: String,
    /// Cloud region.
    pub cloud_region: String,
    /// Whether archived.
    pub is_archived: bool,
}

/// Candidate resource eligible for right-sizing (`CloudRightSizingCandidate`).
#[derive(Debug, Clone)]
pub struct Candidate {
    /// `CloudResource` row ID.
    pub id: Uuid,
    /// Trimmed name.
    pub name: String,
    /// Provider.
    pub provider: &'static str,
    /// Catalog resource type.
    pub resource_type: &'static str,
    /// Right-sizing profile.
    pub profile: RightSizingProfile,
    /// Current size string.
    pub size: String,
    /// Cloud account / subscription / project ID.
    pub account_id: String,
    /// Cloud region.
    pub region: String,
    /// Provider resource ID.
    pub provider_resource_id: String,
    /// Non-empty string telemetry attributes.
    pub telemetry_attributes: BTreeMap<String, String>,
    /// VM facts for linking to a `Host` row.
    pub vm: VmFacts,
}

/// Candidates sharing a type and attribute key schema (`CloudRightSizingReadGroup`).
#[derive(Debug, Clone)]
pub struct ReadGroup {
    /// Profile shared by all candidates in the group.
    pub profile: RightSizingProfile,
    /// Sorted attribute keys identifying each candidate.
    pub keys: Vec<String>,
    /// Attributes shared identically by every candidate in the group.
    pub filter: BTreeMap<String, String>,
    /// Candidates in this group.
    pub candidates: Vec<Candidate>,
}

/// One right-sizing recommendation row (`CloudRightSizingRecord`).
#[derive(Debug, Clone, PartialEq)]
pub struct RightSizingRecord {
    /// Resource row ID.
    pub cloud_resource_id: Uuid,
    /// Account ID in its cloud.
    pub account_id: String,
    /// `"oneuptime-rightsize:<cloudResourceId>"`.
    pub recommendation_id: String,
    /// Cloud region.
    pub region: String,
    /// Provider resource ID.
    pub resource_id: String,
    /// Human-readable resource type matching cloud recommenders.
    pub resource_type: &'static str,
    /// Resource display name.
    pub resource_name: String,
    /// Current size.
    pub current_configuration: String,
    /// Recommended smaller size.
    pub recommended_configuration: String,
    /// Estimated monthly savings.
    pub monthly_savings: f64,
    /// Estimated monthly cost (if known).
    pub monthly_cost: Option<f64>,
    /// Currency code.
    pub currency: String,
    /// Structured evidence JSON.
    pub evidence: Value,
}

/// Summary of one right-sizing pass (`CloudRightSizingWriteResult`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RightSizingWriteResult {
    /// Resources judged (had enough history).
    pub judged: usize,
    /// Of those judged, sized on linked host memory.
    pub sized_on_host_memory: usize,
    /// Over-provisioned recommendations created or updated.
    pub kept: usize,
    /// Stale or orphaned right-sizing rows deleted.
    pub removed: usize,
}

fn read_attributes(value: Option<&Value>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Some(map) = value.and_then(Value::as_object) else {
        return out;
    };
    for (key, entry) in map {
        if let Some(text) = entry.as_str() {
            if !key.is_empty() && !js::trim(text).is_empty() {
                out.insert(key.clone(), text.to_string());
            }
        }
    }
    out
}

/// `CloudRightSizingWriter.selectCandidates`: selects up to [`CLOUD_RIGHT_SIZING_MAX_RESOURCES`]
/// active, known-size, non-burstable resources not already covered by a cloud recommender.
pub fn select_candidates(
    resources: &[ResourceRow],
    covered_by_recommender: &HashSet<Uuid>,
) -> Vec<Candidate> {
    let mut candidates = Vec::new();
    for resource in resources {
        if candidates.len() >= CLOUD_RIGHT_SIZING_MAX_RESOURCES {
            break;
        }
        if resource.is_archived || covered_by_recommender.contains(&resource.id) {
            continue;
        }
        let Some(profile) = get_right_sizing_profile(&resource.provider, &resource.resource_type)
        else {
            continue;
        };
        let Some(size) = read_cloud_resource_size(&profile, resource.cloud_properties.as_ref())
        else {
            continue;
        };
        let steps = get_cloud_size_steps(profile.ladder, Some(&size));
        let telemetry_attributes = read_attributes(resource.telemetry_attributes.as_ref());
        if !steps.is_known || steps.is_burstable || telemetry_attributes.is_empty() {
            continue;
        }
        let vm = VmFacts {
            id: resource.id.to_string(),
            provider: resource.provider.clone(),
            resource_type: resource.resource_type.clone(),
            account_id: resource.cloud_account_id.clone(),
            region: resource.cloud_region.clone(),
            provider_resource_id: resource.provider_resource_id.clone(),
            telemetry_attributes: resource.telemetry_attributes.clone(),
            properties: resource.cloud_properties.clone(),
            is_archived: resource.is_archived,
        };
        candidates.push(Candidate {
            id: resource.id,
            name: js::trim(&resource.name).to_string(),
            provider: profile.provider,
            resource_type: profile.resource_type,
            profile,
            size,
            account_id: js::trim(&resource.cloud_account_id).to_string(),
            region: js::trim(&resource.cloud_region).to_string(),
            provider_resource_id: js::trim(&resource.provider_resource_id).to_string(),
            telemetry_attributes,
            vm,
        });
    }
    candidates
}

/// `CloudRightSizingWriter.groupForReads`: groups candidates by `(provider, type, sorted keys)`
/// and extracts attributes shared by every member of each group as its filter.
pub fn group_for_reads(candidates: Vec<Candidate>) -> Vec<ReadGroup> {
    let mut order: Vec<String> = Vec::new();
    let mut groups: HashMap<String, ReadGroup> = HashMap::new();
    for candidate in candidates {
        let keys: Vec<String> = candidate.telemetry_attributes.keys().cloned().collect();
        let group_key = json!([candidate.provider, candidate.resource_type, &keys]).to_string();
        if !groups.contains_key(&group_key) {
            order.push(group_key.clone());
            groups.insert(
                group_key.clone(),
                ReadGroup {
                    profile: candidate.profile.clone(),
                    keys,
                    filter: BTreeMap::new(),
                    candidates: Vec::new(),
                },
            );
        }
        if let Some(group) = groups.get_mut(&group_key) {
            group.candidates.push(candidate);
        }
    }

    let mut result = Vec::with_capacity(order.len());
    for group_key in order {
        let Some(mut group) = groups.remove(&group_key) else {
            continue;
        };
        for key in &group.keys {
            let values: BTreeSet<&str> = group
                .candidates
                .iter()
                .map(|c| c.telemetry_attributes.get(key).map_or("", String::as_str))
                .collect();
            if values.len() == 1 {
                if let Some(only) = values.into_iter().next() {
                    group.filter.insert(key.clone(), only.to_string());
                }
            }
        }
        result.push(group);
    }
    result
}

/// One aggregated group row returned by [`query_window_by_attributes`].
#[derive(Debug, Clone)]
pub struct WindowGroupRow {
    /// Earliest reading timestamp in the window (Unix ms).
    pub first_time_ms: i64,
    /// Aggregated values in the exact order requested.
    pub values: Vec<Option<f64>>,
    /// Grouped attribute values in the exact order of `group_by_keys`.
    pub group_values: Vec<String>,
}

/// Inputs to [`build_window_statement`].
#[derive(Debug)]
pub struct WindowQuery<'a> {
    /// Owning project.
    pub project_id: Uuid,
    /// Metric names to scan.
    pub names: &'a [String],
    /// Aggregations to compute in one scan.
    pub aggregations: &'a [AggregationType],
    /// Exact `attributes[k] = v` filters.
    pub filter: &'a BTreeMap<String, String>,
    /// Optional `attributes[k] IN (...)` filter.
    pub in_filter: Option<(&'a str, &'a [String])>,
    /// Attribute keys to group by.
    pub group_by_keys: &'a [String],
    /// Window start (inclusive).
    pub start: DateTime<Utc>,
    /// Window end (inclusive).
    pub end: DateTime<Utc>,
}

/// Parameterized ClickHouse statement matching Node's `MetricService.aggregateWindowByAttributes`:
/// computes all requested aggregations over `[start, end]` in a single scan of `MetricItemV3`,
/// excluding expired rows and stale markers (`isNotNull(value) OR isNotNull(count)`).
pub fn build_window_statement(query: &WindowQuery<'_>) -> Statement {
    let needs_p95 = query.aggregations.contains(&AggregationType::P95);

    let mut statement = Statement::from_sql("SELECT ");
    for (index, agg) in query.aggregations.iter().enumerate() {
        let expr = match agg {
            AggregationType::P95 => {
                "quantileExactWeightedArray(0.95)(arrayMap(__pcl_pair -> __pcl_pair.1, __pcl_pairs_0), arrayMap(__pcl_pair -> toUInt64(greatest(0, round(__pcl_pair.2))), __pcl_pairs_0))".to_string()
            }
            other => distribution_aware_aggregation_expression(*other, "value"),
        };
        statement.push_sql(&format!("{expr} AS __window_value_{index}, "));
    }
    statement.push_sql("toUnixTimestamp64Milli(min(time)) AS firstTimeMs");
    for index in 0..query.group_by_keys.len() {
        statement.push_sql(&format!(", __attr_grp_{index}"));
    }
    statement.push_sql(" FROM (SELECT time, value, sum, count, min, max");
    if needs_p95 {
        statement.push_sql(&format!(
            ", {} AS __pcl_pairs_0",
            percentile_sample_fanout_expression(0.95)
        ));
    }
    for (index, key) in query.group_by_keys.iter().enumerate() {
        statement.push_sql(", attributes[");
        statement.push_text_param(key, ParamOptions::plain());
        statement.push_sql(&format!("] AS __attr_grp_{index}"));
    }
    statement.push_sql(&format!(" FROM {METRIC_TABLE} WHERE projectId = "));
    statement.push_text_param(&query.project_id.to_string(), ParamOptions::plain());
    statement.push_sql(" AND name IN ");
    statement.push_text_in_list(query.names, false);
    statement.push_sql(" AND time >= ");
    statement.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(query.start),
    );
    statement.push_sql(" AND time <= ");
    statement.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(query.end),
    );
    statement.push_sql(&format!(
        " AND retentionDate >= now() AND {METRIC_ROW_HAS_RECORDED_VALUE_SQL}"
    ));
    for (key, value) in query.filter {
        statement.push_sql(" AND attributes[");
        statement.push_text_param(key, ParamOptions::plain());
        statement.push_sql("] = ");
        statement.push_text_param(value, ParamOptions::plain());
    }
    if let Some((key, values)) = query.in_filter {
        statement.push_sql(" AND attributes[");
        statement.push_text_param(key, ParamOptions::plain());
        statement.push_sql("] IN ");
        statement.push_text_in_list(values, false);
    }
    statement.push_sql(") GROUP BY ");
    for index in 0..query.group_by_keys.len() {
        if index > 0 {
            statement.push_sql(", ");
        }
        statement.push_sql(&format!("__attr_grp_{index}"));
    }
    statement.push_sql(&format!(" ORDER BY min(time) DESC LIMIT {LIMIT_MAX}"));
    statement
}

fn read_ch_f64(value: Option<&Value>) -> Option<f64> {
    match value {
        Some(Value::Number(n)) => n.as_f64().filter(|v| v.is_finite()),
        Some(Value::String(s)) => s.trim().parse::<f64>().ok().filter(|v| v.is_finite()),
        _ => None,
    }
}

fn read_ch_i64(value: Option<&Value>) -> Option<i64> {
    match value {
        Some(Value::Number(n)) => n
            .as_i64()
            .or_else(|| n.as_f64().filter(|v| v.is_finite()).map(|v| v as i64)),
        Some(Value::String(s)) => s.trim().parse::<i64>().ok().or_else(|| {
            s.trim()
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite())
                .map(|v| v as i64)
        }),
        _ => None,
    }
}

async fn query_window_by_attributes(
    clickhouse: &ClickHouseClient,
    statement: &Statement,
    agg_count: usize,
    group_key_count: usize,
) -> Result<Vec<WindowGroupRow>, ou_db_ch::ClickHouseError> {
    let settings = QuerySettings {
        max_execution_time_secs: Some(45),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        ..QuerySettings::default()
    };
    let rows = clickhouse
        .query_statement_json_values(statement, &settings)
        .await?;
    let mut parsed = Vec::with_capacity(rows.len());
    for row in rows {
        let Some(first_time_ms) = read_ch_i64(row.get("firstTimeMs")) else {
            continue;
        };
        let values = (0..agg_count)
            .map(|i| read_ch_f64(row.get(format!("__window_value_{i}"))))
            .collect();
        let group_values = (0..group_key_count)
            .map(|i| {
                row.get(format!("__attr_grp_{i}"))
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .unwrap_or_default()
            })
            .collect();
        parsed.push(WindowGroupRow {
            first_time_ms,
            values,
            group_values,
        });
    }
    Ok(parsed)
}

fn candidate_attr_key(keys: &[String], attrs: &BTreeMap<String, String>) -> Vec<String> {
    keys.iter()
        .map(|k| attrs.get(k).cloned().unwrap_or_default())
        .collect()
}

/// Converts grouped ClickHouse CPU and memory rows into per-candidate [`UsageObservation`]s.
pub fn to_observations(
    group: &ReadGroup,
    cpu_rows: &[WindowGroupRow],
    memory_rows: &[WindowGroupRow],
    end: DateTime<Utc>,
) -> HashMap<Uuid, UsageObservation> {
    let mut by_attrs: HashMap<Vec<String>, Uuid> = HashMap::with_capacity(group.candidates.len());
    for candidate in &group.candidates {
        by_attrs.insert(
            candidate_attr_key(&group.keys, &candidate.telemetry_attributes),
            candidate.id,
        );
    }

    let mut cpu_matched: HashMap<Uuid, &WindowGroupRow> = HashMap::new();
    for row in cpu_rows {
        if let Some(&id) = by_attrs.get(&row.group_values) {
            cpu_matched.entry(id).or_insert(row);
        }
    }
    let mut mem_matched: HashMap<Uuid, &WindowGroupRow> = HashMap::new();
    for row in memory_rows {
        if let Some(&id) = by_attrs.get(&row.group_values) {
            mem_matched.entry(id).or_insert(row);
        }
    }

    let cpu_scale = group.profile.cpu.to_percent;
    let memory_scale = group
        .profile
        .memory
        .as_ref()
        .map_or(1.0, |metric| metric.to_percent);
    let end_ms = end.timestamp_millis() as f64;
    let mut observations = HashMap::new();

    for candidate in &group.candidates {
        let Some(cpu_row) = cpu_matched.get(&candidate.id) else {
            continue;
        };
        let cpu_p95 = cpu_row.values.first().copied().flatten();
        let cpu_max = cpu_row.values.get(1).copied().flatten();
        let cpu_count = cpu_row.values.get(2).copied().flatten();
        let mem_row = mem_matched.get(&candidate.id);
        let mem_peak = mem_row.and_then(|r| r.values.first().copied().flatten());
        let mem_count = mem_row.and_then(|r| r.values.get(1).copied().flatten());

        let observed_hours = ((end_ms - (cpu_row.first_time_ms as f64)) / HOUR_MS).max(0.0);
        let samples = cpu_count.map_or(0, |c| js::round(c).max(0.0) as u64);

        let mut observation = UsageObservation {
            cpu_p95_percent: cpu_p95.map(|v| v * cpu_scale),
            cpu_max_percent: cpu_max.map(|v| v * cpu_scale),
            memory_peak_percent: mem_peak.map(|v| v * memory_scale),
            samples,
            observed_hours,
            memory_samples: None,
            memory_source: None,
            memory_host: None,
        };
        if mem_peak.is_some() {
            observation.memory_source = Some(MemorySource::Cloud);
            observation.memory_samples =
                Some(mem_count.map_or(0, |c| js::round(c).max(0.0) as u64));
        }
        observations.insert(candidate.id, observation);
    }

    observations
}

async fn read_observations(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    candidates: &[Candidate],
    now: DateTime<Utc>,
) -> HashMap<Uuid, UsageObservation> {
    let start = now - ChronoDuration::days(CLOUD_RIGHT_SIZING_WINDOW_DAYS);
    let mut observations = HashMap::new();
    for group in group_for_reads(candidates.to_vec()) {
        if group.keys.len() > CLOUD_RIGHT_SIZING_MAX_GROUP_KEYS {
            continue;
        }
        let cpu_aggs = [
            AggregationType::P95,
            AggregationType::Max,
            AggregationType::Count,
        ];
        let cpu_stmt = build_window_statement(&WindowQuery {
            project_id,
            names: &group.profile.cpu.names,
            aggregations: &cpu_aggs,
            filter: &group.filter,
            in_filter: None,
            group_by_keys: &group.keys,
            start,
            end: now,
        });
        let cpu_rows = match query_window_by_attributes(
            clickhouse,
            &cpu_stmt,
            cpu_aggs.len(),
            group.keys.len(),
        )
        .await
        {
            Ok(rows) => rows,
            Err(error) => {
                tracing::error!(
                    resource_type = group.profile.resource_type,
                    "Cloud right-sizing: the readings of {} could not be read: {error}",
                    group.profile.resource_type
                );
                continue;
            }
        };
        if cpu_rows.is_empty() {
            continue;
        }

        let is_vm = is_host_vm_profile(&group.profile);
        let memory_rows = if let Some(memory) = &group.profile.memory {
            let mem_aggs: &[AggregationType] = if is_vm {
                &[AggregationType::Max, AggregationType::Count]
            } else {
                &[AggregationType::Max]
            };
            let mem_stmt = build_window_statement(&WindowQuery {
                project_id,
                names: &memory.names,
                aggregations: mem_aggs,
                filter: &group.filter,
                in_filter: None,
                group_by_keys: &group.keys,
                start,
                end: now,
            });
            match query_window_by_attributes(
                clickhouse,
                &mem_stmt,
                mem_aggs.len(),
                group.keys.len(),
            )
            .await
            {
                Ok(rows) => rows,
                Err(error) => {
                    tracing::error!(
                        resource_type = group.profile.resource_type,
                        "Cloud right-sizing: the readings of {} could not be read: {error}",
                        group.profile.resource_type
                    );
                    continue;
                }
            }
        } else {
            Vec::new()
        };

        observations.extend(to_observations(&group, &cpu_rows, &memory_rows, now));
    }
    observations
}

/// Converts grouped host-memory ClickHouse rows into per-host [`MemoryReading`]s.
pub fn to_host_memory_readings(
    hosts: &[LinkedHost],
    rows: &[WindowGroupRow],
    end: DateTime<Utc>,
) -> HashMap<String, MemoryReading> {
    let mut by_name: HashMap<String, &WindowGroupRow> = HashMap::new();
    for row in rows {
        if let Some(name) = row.group_values.first() {
            let key = js::trim(name).to_lowercase();
            if !key.is_empty() {
                by_name.entry(key).or_insert(row);
            }
        }
    }
    let end_ms = end.timestamp_millis() as f64;
    let mut readings = HashMap::new();
    for host in hosts {
        let key = js::trim(&host.host_identifier).to_lowercase();
        if key.is_empty() {
            continue;
        }
        let Some(row) = by_name.get(&key) else {
            continue;
        };
        let Some(peak) = row.values.first().copied().flatten() else {
            continue;
        };
        let samples = row
            .values
            .get(1)
            .copied()
            .flatten()
            .map_or(0, |c| js::round(c).max(0.0) as u64);
        let observed_hours = ((end_ms - (row.first_time_ms as f64)) / HOUR_MS).max(0.0);
        let name = if host.name.is_empty() {
            host.host_identifier.clone()
        } else {
            host.name.clone()
        };
        readings.insert(
            host.id.clone(),
            MemoryReading {
                source: MemorySource::Host,
                peak_percent: Some((peak * CLOUD_HOST_MEMORY_TO_PERCENT).max(0.0)),
                samples,
                observed_hours,
                host: Some(MemoryHost {
                    id: host.id.clone(),
                    name,
                }),
            },
        );
    }
    readings
}

async fn read_host_memory(
    pool: &PgPool,
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    candidates: &[&Candidate],
    now: DateTime<Utc>,
) -> HashMap<Uuid, MemoryReading> {
    let vms: Vec<VmFacts> = candidates
        .iter()
        .filter(|c| is_host_vm_profile(&c.profile))
        .map(|c| c.vm.clone())
        .collect();
    if vms.is_empty() {
        return HashMap::new();
    }
    let hosts_by_vm = match linked_hosts_of_vms(pool, project_id, &vms).await {
        Ok(map) => map,
        Err(error) => {
            tracing::error!(
                "Cloud right-sizing: the memory of the hosts the VMs are could not be read: {error}"
            );
            return HashMap::new();
        }
    };
    if hosts_by_vm.is_empty() {
        return HashMap::new();
    }

    let start = now - ChronoDuration::days(CLOUD_RIGHT_SIZING_WINDOW_DAYS);
    let linked: Vec<LinkedHost> = hosts_by_vm.values().cloned().collect();
    let mut readings_by_host_id: HashMap<String, MemoryReading> = HashMap::new();
    let names = vec![CLOUD_HOST_MEMORY_METRIC.to_string()];
    let mut filter = BTreeMap::new();
    filter.insert(
        CLOUD_HOST_MEMORY_STATE_ATTRIBUTE.to_string(),
        CLOUD_HOST_MEMORY_STATE_USED.to_string(),
    );
    let group_keys = vec![CLOUD_HOST_NAME_ATTRIBUTE.to_string()];
    let aggs = [AggregationType::Max, AggregationType::Count];

    for batch in linked.chunks(CLOUD_RIGHT_SIZING_HOSTS_PER_READ) {
        let host_names: Vec<String> = batch.iter().map(|h| h.host_identifier.clone()).collect();
        let stmt = build_window_statement(&WindowQuery {
            project_id,
            names: &names,
            aggregations: &aggs,
            filter: &filter,
            in_filter: Some((CLOUD_HOST_NAME_ATTRIBUTE, &host_names)),
            group_by_keys: &group_keys,
            start,
            end: now,
        });
        match query_window_by_attributes(clickhouse, &stmt, aggs.len(), group_keys.len()).await {
            Ok(rows) if !rows.is_empty() => {
                readings_by_host_id.extend(to_host_memory_readings(batch, &rows, now));
            }
            Ok(_) => {}
            Err(error) => {
                tracing::error!(
                    "Cloud right-sizing: the memory of the hosts the VMs are could not be read: {error}"
                );
                return HashMap::new();
            }
        }
    }

    let mut result = HashMap::new();
    for (vm_id_str, host) in hosts_by_vm {
        if let (Ok(vm_id), Some(reading)) = (
            Uuid::parse_str(&vm_id_str),
            readings_by_host_id.get(&host.id),
        ) {
            result.insert(vm_id, reading.clone());
        }
    }
    result
}

/// `CloudRightSizingWriter.buildDailyCostsStatement`: parameterized ClickHouse query for each
/// candidate's total billed cost and billed day count over `[start, end)`.
pub fn build_daily_costs_statement(
    project_id: Uuid,
    resource_keys: &[String],
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Statement {
    let mut statement = Statement::from_sql(format!(
        "SELECT resourceId AS resourceKey, currency AS currencyCode, sum(cost) AS total, uniqExact(toDate(day, 'UTC')) AS days FROM {COST_TABLE} WHERE projectId = "
    ));
    statement.push_text_param(&project_id.to_string(), ParamOptions::plain());
    statement.push_sql(" AND resourceId IN ");
    statement.push_text_in_list(resource_keys, false);
    statement.push_sql(" AND day >= ");
    statement.push_param(ChParamType::DateTime, format_clickhouse_datetime(start));
    statement.push_sql(" AND day < ");
    statement.push_param(ChParamType::DateTime, format_clickhouse_datetime(end));
    statement.push_sql(" GROUP BY resourceKey, currencyCode");
    statement
}

/// `CloudRightSizingWriter.readDailyCostRows`: keeps the currency with the highest total spend
/// per resource key.
pub fn read_daily_cost_rows(rows: &[Value]) -> HashMap<String, ResourceDailyCost> {
    let mut costs: HashMap<String, (f64, ResourceDailyCost)> = HashMap::new();
    for row in rows {
        let key = row
            .get("resourceKey")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let Some(total) = read_ch_f64(row.get("total")) else {
            continue;
        };
        let days = read_ch_f64(row.get("days"))
            .map(|d| js::round(d) as i64)
            .unwrap_or(0);
        if key.is_empty() || total <= 0.0 || days <= 0 {
            continue;
        }
        let currency = row
            .get("currencyCode")
            .and_then(Value::as_str)
            .filter(|c| !c.is_empty())
            .unwrap_or(CLOUD_COST_DEFAULT_CURRENCY)
            .to_string();
        let amount = total / (days as f64);
        let capped_days = days.min(CLOUD_RIGHT_SIZING_COST_DAYS);
        let replace = costs
            .get(&key)
            .is_none_or(|(prev_total, _)| *prev_total < total);
        if replace {
            costs.insert(
                key,
                (
                    total,
                    ResourceDailyCost {
                        amount,
                        currency,
                        days: capped_days,
                    },
                ),
            );
        }
    }
    costs.into_iter().map(|(k, (_, v))| (k, v)).collect()
}

async fn read_daily_costs(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    candidates: &[&Candidate],
    now: DateTime<Utc>,
) -> HashMap<String, ResourceDailyCost> {
    let mut keys: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for candidate in candidates {
        let key = resource_key(candidate.provider, &candidate.provider_resource_id);
        if !key.is_empty() && seen.insert(key.clone()) {
            keys.push(key);
        }
    }
    if keys.is_empty() {
        return HashMap::new();
    }
    let end_day = add_days(now.date_naive(), 1);
    let start_day = add_days(end_day, -CLOUD_RIGHT_SIZING_COST_DAYS);
    let Some(start) = start_day.and_hms_opt(0, 0, 0).map(|dt| dt.and_utc()) else {
        return HashMap::new();
    };
    let Some(end) = end_day.and_hms_opt(0, 0, 0).map(|dt| dt.and_utc()) else {
        return HashMap::new();
    };
    let stmt = build_daily_costs_statement(project_id, &keys, start, end);
    let settings = QuerySettings {
        max_execution_time_secs: Some(60),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        ..QuerySettings::default()
    };
    match clickhouse
        .query_statement_json_values(&stmt, &settings)
        .await
    {
        Ok(rows) => read_daily_cost_rows(&rows),
        Err(error) => {
            tracing::error!(
                "Cloud right-sizing: what the resources cost could not be read: {error}"
            );
            HashMap::new()
        }
    }
}

/// `CloudRightSizingWriter.toRecord`: turns an over-provisioned sizing with a target size into
/// the recommendation row to persist; `None` for any other verdict.
pub fn to_record(candidate: &Candidate, sizing: &RightSizing) -> Option<RightSizingRecord> {
    if sizing.verdict != RightSizingVerdict::Overprovisioned || !has_right_sizing_change(sizing) {
        return None;
    }
    Some(RightSizingRecord {
        cloud_resource_id: candidate.id,
        account_id: candidate.account_id.clone(),
        recommendation_id: right_sizing_recommendation_id(candidate.id),
        region: candidate.region.clone(),
        resource_id: candidate.provider_resource_id.clone(),
        resource_type: candidate.profile.saving_resource_type,
        resource_name: candidate.name.clone(),
        current_configuration: sizing.current_size.clone().unwrap_or_default(),
        recommended_configuration: sizing.recommended_size.clone().unwrap_or_default(),
        monthly_savings: sizing.monthly_savings,
        monthly_cost: sizing.monthly_cost,
        currency: sizing
            .currency
            .clone()
            .filter(|c| !c.is_empty())
            .unwrap_or_else(|| CLOUD_COST_DEFAULT_CURRENCY.to_string()),
        evidence: to_right_sizing_evidence(sizing),
    })
}

async fn load_resources(
    pool: &PgPool,
    project_id: Uuid,
    connection_id: Uuid,
    provider: &str,
) -> Result<Vec<ResourceRow>, sqlx::Error> {
    let types: Vec<String> = right_sizing_profiles()
        .into_iter()
        .filter(|profile| profile.provider == provider)
        .map(|profile| profile.resource_type.to_string())
        .collect();
    if types.is_empty() {
        return Ok(Vec::new());
    }
    let rows = sqlx::query(
        r#"SELECT "_id", COALESCE("name", '') AS "name", COALESCE("cloudProvider", '') AS "cloudProvider",
                  COALESCE("cloudResourceType", '') AS "cloudResourceType",
                  "cloudProperties", "telemetryAttributes",
                  COALESCE("providerResourceId", '') AS "providerResourceId",
                  COALESCE("cloudAccountId", '') AS "cloudAccountId",
                  COALESCE("cloudRegion", '') AS "cloudRegion",
                  COALESCE("isArchived", FALSE) AS "isArchived"
           FROM "CloudResource"
           WHERE "projectId" = $1
             AND "cloudConnectionId" = $2
             AND "cloudResourceKind" = 'resource'
             AND "cloudResourceType" = ANY($3)
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC, "_id" ASC
           LIMIT $4"#,
    )
    .bind(project_id)
    .bind(connection_id)
    .bind(&types)
    .bind(LIMIT_MAX as i64)
    .fetch_all(pool)
    .await?;

    let mut resources = Vec::with_capacity(rows.len());
    for row in rows {
        resources.push(ResourceRow {
            id: row.try_get("_id")?,
            name: row.try_get("name")?,
            provider: row.try_get("cloudProvider")?,
            resource_type: row.try_get("cloudResourceType")?,
            cloud_properties: row.try_get("cloudProperties")?,
            telemetry_attributes: row.try_get("telemetryAttributes")?,
            provider_resource_id: row.try_get("providerResourceId")?,
            cloud_account_id: row.try_get("cloudAccountId")?,
            cloud_region: row.try_get("cloudRegion")?,
            is_archived: row.try_get("isArchived")?,
        });
    }
    Ok(resources)
}

async fn keep_records(
    pool: &PgPool,
    project_id: Uuid,
    provider: &str,
    account_rows: &HashMap<String, Uuid>,
    records: &[RightSizingRecord],
    existing: &HashMap<String, Uuid>,
    now: DateTime<Utc>,
) -> usize {
    let mut kept = 0;
    for record in records {
        let Some(&cloud_account_id) =
            account_rows.get(&js::trim(&record.account_id).to_lowercase())
        else {
            continue;
        };
        let region = js::slice(&record.region, COLUMN_SHORT_TEXT);
        let resource_id = js::slice(&record.resource_id, COLUMN_LONG_TEXT);
        let resource_type = js::slice(record.resource_type, COLUMN_SHORT_TEXT);
        let resource_name = js::slice(&record.resource_name, COLUMN_SHORT_TEXT);
        let current_config = js::slice(&record.current_configuration, COLUMN_LONG_TEXT);
        let recommended_config = js::slice(&record.recommended_configuration, COLUMN_LONG_TEXT);
        let currency = js::slice(&record.currency, COLUMN_SHORT_TEXT);
        let rec_id = js::slice(&record.recommendation_id, COLUMN_LONG_TEXT);

        let written = match existing.get(&record.recommendation_id).copied() {
            Some(existing_id) => sqlx::query(
                r#"UPDATE "CloudCostRecommendation"
                   SET "cloudAccountId" = $2, "cloudResourceId" = $3, "region" = $4,
                       "resourceId" = $5, "resourceType" = $6, "resourceName" = $7,
                       "kind" = $8, "action" = $9, "currentConfiguration" = $10,
                       "recommendedConfiguration" = $11,
                       "monthlySavings" = $12::float8::numeric,
                       "monthlyCost" = COALESCE($13::float8::numeric, "monthlyCost"),
                       "currency" = $14, "effort" = $15, "source" = $16,
                       "evidence" = $17, "lastSeenAt" = $18,
                       "version" = "version" + 1, "updatedAt" = $18
                   WHERE "_id" = $1"#,
            )
            .bind(existing_id)
            .bind(cloud_account_id)
            .bind(record.cloud_resource_id)
            .bind(region)
            .bind(resource_id)
            .bind(resource_type)
            .bind(resource_name)
            .bind(SavingKind::Rightsize.as_str())
            .bind(CLOUD_RIGHT_SIZING_ACTION)
            .bind(current_config)
            .bind(recommended_config)
            .bind(record.monthly_savings)
            .bind(record.monthly_cost)
            .bind(currency)
            .bind(CLOUD_RIGHT_SIZING_EFFORT)
            .bind(SAVINGS_SOURCE_ONEUPTIME)
            .bind(&record.evidence)
            .bind(now)
            .execute(pool)
            .await
            .map(|_| ()),
            None => sqlx::query(
                r#"INSERT INTO "CloudCostRecommendation"
                     ("_id", "createdAt", "updatedAt", "version", "projectId", "provider",
                      "recommendationId", "cloudAccountId", "cloudResourceId", "region",
                      "resourceId", "resourceType", "resourceName", "kind", "action",
                      "currentConfiguration", "recommendedConfiguration", "monthlySavings",
                      "monthlyCost", "currency", "effort", "source", "evidence", "lastSeenAt")
                   VALUES ($1, $2, $2, 1, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14,
                           $15, $16::float8::numeric, $17::float8::numeric, $18, $19, $20, $21,
                           $2)"#,
            )
            .bind(Uuid::new_v4())
            .bind(now)
            .bind(project_id)
            .bind(provider)
            .bind(rec_id)
            .bind(cloud_account_id)
            .bind(record.cloud_resource_id)
            .bind(region)
            .bind(resource_id)
            .bind(resource_type)
            .bind(resource_name)
            .bind(SavingKind::Rightsize.as_str())
            .bind(CLOUD_RIGHT_SIZING_ACTION)
            .bind(current_config)
            .bind(recommended_config)
            .bind(record.monthly_savings)
            .bind(record.monthly_cost)
            .bind(currency)
            .bind(CLOUD_RIGHT_SIZING_EFFORT)
            .bind(SAVINGS_SOURCE_ONEUPTIME)
            .bind(&record.evidence)
            .execute(pool)
            .await
            .map(|_| ()),
        };
        match written {
            Ok(()) => kept += 1,
            Err(error) => {
                tracing::error!("Cloud right-sizing: a right-sizing could not be kept: {error}");
            }
        }
    }
    kept
}

async fn run_right_sizing_inner(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    connection_id: Uuid,
    provider: &str,
    account_rows: &HashMap<String, Uuid>,
    now: DateTime<Utc>,
) -> Result<RightSizingWriteResult, sqlx::Error> {
    let Some(ch) = clickhouse else {
        return Ok(RightSizingWriteResult::default());
    };
    let mut result = RightSizingWriteResult::default();
    let resources = load_resources(pool, project_id, connection_id, provider).await?;
    let resource_ids: Vec<Uuid> = resources.iter().map(|r| r.id).collect();

    let mut covered: HashSet<Uuid> = HashSet::new();
    let mut kept_rows: HashMap<String, Uuid> = HashMap::new();
    if !resource_ids.is_empty() {
        let existing = sqlx::query(
            r#"SELECT "_id", "recommendationId", "cloudResourceId", "kind"
               FROM "CloudCostRecommendation"
               WHERE "projectId" = $1
                 AND "cloudResourceId" = ANY($2)
                 AND "deletedAt" IS NULL
               LIMIT $3"#,
        )
        .bind(project_id)
        .bind(&resource_ids)
        .bind(LIMIT_MAX as i64)
        .fetch_all(pool)
        .await?;
        for row in existing {
            let id: Uuid = row.try_get("_id")?;
            let rec_id: String = row.try_get("recommendationId")?;
            let Some(resource_id) = row.try_get::<Option<Uuid>, _>("cloudResourceId")? else {
                continue;
            };
            let kind: String = row.try_get("kind")?;
            if is_right_sizing_recommendation_id(&rec_id) {
                kept_rows.insert(rec_id, id);
            } else if is_recommender_size_recommendation(&kind, &rec_id) {
                covered.insert(resource_id);
            }
        }
    }

    let candidates = select_candidates(&resources, &covered);
    let mut records: Vec<RightSizingRecord> = Vec::new();
    if !candidates.is_empty() {
        let observations = read_observations(ch, project_id, &candidates, now).await;
        let read_candidates: Vec<&Candidate> = candidates
            .iter()
            .filter(|c| observations.contains_key(&c.id))
            .collect();
        let costs = if read_candidates.is_empty() {
            HashMap::new()
        } else {
            read_daily_costs(ch, project_id, &read_candidates, now).await
        };
        let host_memory = if read_candidates.is_empty() {
            HashMap::new()
        } else {
            read_host_memory(pool, ch, project_id, &read_candidates, now).await
        };

        for candidate in &candidates {
            let Some(cloud_obs) = observations.get(&candidate.id) else {
                continue;
            };
            let observation = match host_memory.get(&candidate.id) {
                Some(host_reading) => with_memory_reading(cloud_obs, Some(host_reading)),
                None => cloud_obs.clone(),
            };
            let cost_key = resource_key(candidate.provider, &candidate.provider_resource_id);
            let sizing = build_cloud_right_sizing(
                &candidate.profile,
                Some(&candidate.size),
                &observation,
                costs.get(&cost_key),
            );
            if sizing.verdict == RightSizingVerdict::NotEnoughHistory {
                continue;
            }
            result.judged += 1;
            if sizing.memory_source == Some(MemorySource::Host) {
                result.sized_on_host_memory += 1;
            }
            if let Some(record) = to_record(candidate, &sizing) {
                records.push(record);
            }
        }
    }

    result.kept = keep_records(
        pool,
        project_id,
        provider,
        account_rows,
        &records,
        &kept_rows,
        now,
    )
    .await;

    // Remove stale OneUptime right-sizing rows (no longer over-provisioned, covered by cloud
    // recommender, archived, or too few readings) and orphaned rows whose resource was deleted.
    let written: HashSet<&str> = records
        .iter()
        .map(|r| r.recommendation_id.as_str())
        .collect();
    let stale: Vec<Uuid> = kept_rows
        .iter()
        .filter(|(rec_id, _)| !written.contains(rec_id.as_str()))
        .map(|(_, id)| *id)
        .collect();
    if !stale.is_empty() {
        let deleted = sqlx::query(
            r#"DELETE FROM "CloudCostRecommendation"
               WHERE "projectId" = $1 AND "_id" = ANY($2)"#,
        )
        .bind(project_id)
        .bind(&stale)
        .execute(pool)
        .await?
        .rows_affected();
        result.removed += deleted as usize;
    }
    let orphaned = sqlx::query(
        r#"DELETE FROM "CloudCostRecommendation"
           WHERE "projectId" = $1
             AND "provider" = $2
             AND "source" = $3
             AND "cloudResourceId" IS NULL"#,
    )
    .bind(project_id)
    .bind(provider)
    .bind(SAVINGS_SOURCE_ONEUPTIME)
    .execute(pool)
    .await?
    .rows_affected();
    result.removed += orphaned as usize;

    Ok(result)
}

/// `CloudRightSizingWriter.run`: computes OneUptime's own right-sizing recommendations for a
/// connection's resources and keeps `CloudCostRecommendation` (`source = "OneUptime"`) in step.
/// Never fails the surrounding savings read: any error is logged and a zeroed result returned.
pub async fn run_right_sizing(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    connection_id: Uuid,
    provider: &str,
    account_rows: &HashMap<String, Uuid>,
    now: DateTime<Utc>,
) -> RightSizingWriteResult {
    match run_right_sizing_inner(
        pool,
        clickhouse,
        project_id,
        connection_id,
        provider,
        account_rows,
        now,
    )
    .await
    {
        Ok(result) => result,
        Err(error) => {
            tracing::error!(
                connection_id = %connection_id,
                "Cloud connection {connection_id}: OneUptime's right-sizing could not be kept: {error}"
            );
            RightSizingWriteResult::default()
        }
    }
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

        let cache =
            get_right_sizing_profile("aws", "AWS::ElastiCache::CacheCluster").ok_or("cache")?;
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
}
