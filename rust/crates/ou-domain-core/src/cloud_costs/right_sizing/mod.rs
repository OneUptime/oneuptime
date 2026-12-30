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
//!
//! The resources are taken a page at a time until none is left ([`RightSizingRun`]). A run whose
//! time is over says how many it left, and the next one goes on behind the last it sized.

pub(super) use super::lane::resource_key;
pub(super) use super::records::CLOUD_COST_DEFAULT_CURRENCY;
pub(super) use super::savings::{SavingKind, SAVINGS_SOURCE_ONEUPTIME};
pub(super) use super::writer::COST_TABLE;
pub(super) use crate::cloud_budgets::costs::add_days;
pub(super) use crate::cloud_reads::aws_catalog::stored_metric_name as aws_stored_metric_name;
pub(super) use crate::cloud_reads::azure_catalog::stored_metric_name as azure_stored_metric_name;
pub(super) use crate::cloud_tags::hosts::{linked_hosts_of_vms, vm_type, LinkedHost, VmFacts};
pub(super) use chrono::{DateTime, Duration as ChronoDuration, Utc};
pub(super) use ou_db_ch::{
    distribution_aware_aggregation_expression, format_clickhouse_datetime,
    format_clickhouse_datetime64, percentile_sample_fanout_expression, AggregationType,
    ChParamType, ClickHouseClient, ParamOptions, QuerySettings, Statement, TimeoutOverflowMode,
    METRIC_ROW_HAS_RECORDED_VALUE_SQL,
};
pub(super) use ou_model_hooks::js;
pub(super) use serde_json::{json, Map, Value};
pub(super) use sqlx::{PgPool, Row};
pub(super) use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
pub(super) use std::time::Instant;
pub(super) use uuid::Uuid;

mod runner;
#[cfg(test)]
mod tests;

pub use runner::*;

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
/// How many of a connection's resources are read, judged and kept at a time
/// (`CLOUD_RIGHT_SIZING_MAX_RESOURCES`): the next ones follow until none is left.
pub const CLOUD_RIGHT_SIZING_RESOURCES_PER_PAGE: usize = 2000;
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
    let body = match size.get(..9) {
        Some(start) if start.eq_ignore_ascii_case("standard_") => &size[9..],
        _ => return SizeSteps::not_sized(),
    };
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
