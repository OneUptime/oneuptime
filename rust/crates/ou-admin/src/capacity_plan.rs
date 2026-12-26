//! The capacity plan, as OneUptime Health > Capacity plan reads it (#14868,
//! Node's `Types/Capacity/{CapacityPlan,CapacityPlanChange,ScaleProfiles}.ts`
//! and `Server/Utils/InstanceHealth/{CapacityPlanReader,CapacityPlanInstall}.ts`,
//! #12915).
//!
//! From what every edition already measures - the telemetry of the last 30
//! complete UTC days, counted by the daily metering job in
//! `TelemetryUsageBilling`; the capacity checks, as Capacity reads them
//! (`instance_capacity_read`); the monitors with active monitoring and the
//! probes; and how the server was installed - the plan says which scale
//! profile fits, each resource's fit, ClickHouse's disk and what it settles
//! at, and the changes to make, ready to copy: a `helm upgrade` or the
//! `config.env` lines.
//!
//! Each part is read on its own, so one that cannot be read is Unknown in
//! the plan and the others still count.

use chrono::{DateTime, Duration, SecondsFormat, TimeZone, Utc};
use ou_config::setup::InstallKind;
use ou_config::EnvSource;
use serde::Serialize;
use sqlx::PgPool;

use crate::instance_capacity::{
    is_critical, CapacityCheck, CapacityResult, CapacityState, ClickhouseDiskReading,
};
use crate::instance_capacity_read::{
    read_capacity_facts, read_near_limit_before, CapacitySources, READ_TIMEOUT,
};

// ============================================================================
// The scale profiles (`ScaleProfiles.ts`)
// ============================================================================

/// A scale profile of the Helm chart (`ScaleProfileName`), smallest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ScaleProfileName {
    Small,
    Medium,
    Large,
    Petabyte,
}

impl ScaleProfileName {
    /// Every profile, smallest first (`SCALE_PROFILE_NAMES`).
    pub const ALL: [Self; 4] = [Self::Small, Self::Medium, Self::Large, Self::Petabyte];

    /// Its value, as the chart's `scale` takes it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Small => "small",
            Self::Medium => "medium",
            Self::Large => "large",
            Self::Petabyte => "petabyte",
        }
    }

    /// The profile a value names (`readScaleProfileName`).
    pub fn read(value: &str) -> Option<Self> {
        let value = value.trim().to_lowercase();
        Self::ALL
            .into_iter()
            .find(|profile| profile.as_str() == value)
    }

    /// How far up it is (`getScaleProfileRank`): -1 for none.
    pub fn rank(profile: Option<Self>) -> i32 {
        profile.map_or(-1, |profile| match profile {
            Self::Small => 0,
            Self::Medium => 1,
            Self::Large => 2,
            Self::Petabyte => 3,
        })
    }

    /// The profile of a rank, if any.
    fn of_rank(rank: i32) -> Option<Self> {
        usize::try_from(rank)
            .ok()
            .and_then(|rank| Self::ALL.get(rank).copied())
    }

    /// One up (`getNextScaleProfile`): small from none.
    pub fn next(profile: Option<Self>) -> Option<Self> {
        Self::of_rank(Self::rank(profile) + 1)
    }

    /// The telemetry a day it is the starting tier for, in GB
    /// (`telemetryUpToGbPerDay`).
    pub const fn telemetry_up_to_gb_per_day(self) -> f64 {
        match self {
            Self::Small => 7.0,
            Self::Medium => 30.0,
            Self::Large => 100.0,
            Self::Petabyte => 400.0,
        }
    }

    /// The tiers Docker Compose runs it with, beside the app: none for small,
    /// none at all - Kubernetes only - past medium (`composeTiers`).
    pub fn compose_tiers(self) -> Option<&'static [ComposeTier]> {
        match self {
            Self::Small => Some(&[]),
            Self::Medium => Some(&MEDIUM_COMPOSE_TIERS),
            Self::Large | Self::Petabyte => None,
        }
    }

    /// The starting tier for the telemetry a day (`getScaleProfileForTelemetry`).
    pub fn for_telemetry(gb_per_day: f64) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|profile| gb_per_day <= profile.telemetry_up_to_gb_per_day())
    }
}

/// A tier Docker Compose runs a profile with (`ScaleProfileComposeTier`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ComposeTier {
    pub service: &'static str,
    pub replicas_setting: Option<&'static str>,
    pub replicas: Option<u32>,
}

const MEDIUM_COMPOSE_TIERS: [ComposeTier; 4] = [
    ComposeTier {
        service: "worker",
        replicas_setting: Some("WORKER_REPLICAS"),
        replicas: Some(2),
    },
    ComposeTier {
        service: "critical-worker",
        replicas_setting: Some("CRITICAL_WORKER_REPLICAS"),
        replicas: Some(2),
    },
    ComposeTier {
        service: "telemetry-writer",
        replicas_setting: Some("TELEMETRY_WRITER_REPLICAS"),
        replicas: Some(2),
    },
    ComposeTier {
        service: "pgbouncer",
        replicas_setting: None,
        replicas: None,
    },
];

/// How telemetry is stored (`TELEMETRY_STORAGE`): compressed three to one,
/// kept 15 days unless a project says otherwise, on a disk 1.3 times what it
/// settles at.
pub const TELEMETRY_COMPRESSION: f64 = 3.0;
pub const TELEMETRY_RETENTION_DAYS: f64 = 15.0;
pub const TELEMETRY_HEADROOM: f64 = 1.3;

// ============================================================================
// The changes (`CapacityPlanChange.ts`)
// ============================================================================

const HELM_CHART_REFERENCE: &str = "oneuptime/oneuptime";
const RELEASE_PLACEHOLDER: &str = "<release>";
const NAMESPACE_PLACEHOLDER: &str = "<namespace>";
const CHART_VERSION_PLACEHOLDER: &str = "<chart-version>";

/// The chart's value that sizes ClickHouse's volume (`CLICKHOUSE_VOLUME_SETTING`),
/// and the Altinity operator's (`ALTINITY_CLICKHOUSE_VOLUME_SETTING`).
pub const CLICKHOUSE_VOLUME_SETTING: &str = "clickhouse.persistence.size";
pub const ALTINITY_CLICKHOUSE_VOLUME_SETTING: &str = "clickhouseOperator.altinity.persistence.size";

const BASE_COMPOSE_FILE: &str = "docker-compose.yml";
const SCALE_OVERLAY_FILE: &str = "docker-compose.scale.yml";
const LOW_RAM_OVERLAY_FILE: &str = "docker-compose.low-ram.yml";
const OVERRIDE_FILES: [&str; 4] = [
    "compose.override.yml",
    "compose.override.yaml",
    "docker-compose.override.yml",
    "docker-compose.override.yaml",
];

/// What starts a Docker Compose server again (`COMPOSE_START_COMMAND`).
pub const COMPOSE_START_COMMAND: &str = "npm start";

/// The settings that hand a tier its work (`TIER_SETTINGS`).
fn tier_settings(service: &str) -> &'static [&'static str] {
    match service {
        "worker" => &["DISABLE_QUEUE_WORKERS=true"],
        "critical-worker" => &["WORKER_QUEUES=-critical"],
        "telemetry-writer" => &["TELEMETRY_WRITER_URL=http://telemetry-writer:3002"],
        "pgbouncer" => &["DATABASE_HOST=pgbouncer", "DATABASE_PORT=6432"],
        _ => &[],
    }
}

/// How `npm start` ran a Docker Compose server (`ComposeInstallFacts`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ComposeInstallFacts {
    pub compose_file: Option<String>,
    pub compose_profiles: Option<String>,
    pub path_separator: Option<String>,
    pub has_scale_overlay: bool,
    pub tiers_handed_work: Vec<String>,
}

/// A volume's file system takes this share of it (`VOLUME_FILE_SYSTEM_SHARE`).
const VOLUME_FILE_SYSTEM_SHARE: f64 = 0.97;

const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

/// A Kubernetes quantity's bytes (`readQuantityBytes`): `50Gi`, `1Ti`,
/// `200G`, `1073741824`; none for anything else.
pub fn read_quantity_bytes(quantity: Option<&str>) -> Option<f64> {
    let quantity = quantity?.trim();
    let digits = quantity
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(quantity.len());
    let (amount, unit) = quantity.split_at(digits);
    let (whole, fraction) = amount
        .split_once('.')
        .map_or((amount, None), |(w, f)| (w, Some(f)));
    if whole.is_empty() || fraction.is_some_and(|f| f.is_empty() || f.contains('.')) {
        return None;
    }
    let amount: f64 = amount.parse().ok()?;
    let power = |base: f64, exponent: i32| amount * base.powi(exponent);
    Some(match unit {
        "" => amount,
        "Ki" => power(1024.0, 1),
        "Mi" => power(1024.0, 2),
        "Gi" => power(1024.0, 3),
        "Ti" => power(1024.0, 4),
        "Pi" => power(1024.0, 5),
        "Ei" => power(1024.0, 6),
        "k" => power(1000.0, 1),
        "M" => power(1000.0, 2),
        "G" => power(1000.0, 3),
        "T" => power(1000.0, 4),
        "P" => power(1000.0, 5),
        "E" => power(1000.0, 6),
        _ => return None,
    })
}

/// The size to set a volume to so its file system holds `bytes`, above
/// `above_bytes`, in steps of 10 Gi - of 100 Gi from 1000 Gi
/// (`getVolumeSizeFor`).
pub fn volume_size_for(bytes: f64, above_bytes: Option<f64>) -> String {
    let wanted = (bytes / VOLUME_FILE_SYSTEM_SHARE)
        .max(above_bytes.unwrap_or(0.0) + 1.0)
        .max(1.0);
    let gib = (wanted / GIB).ceil();
    let step = if gib >= 1000.0 { 100.0 } else { 10.0 };
    format!("{}Gi", (gib / step).ceil() * step)
}

/// A `helm upgrade` to a profile and a ClickHouse volume, ready to copy
/// (`getHelmUpgradeCommand`); none when it changes nothing.
pub fn helm_upgrade_command(
    release: Option<&str>,
    namespace: Option<&str>,
    chart_version: Option<&str>,
    scale: Option<ScaleProfileName>,
    clickhouse_volume: Option<(&str, &str)>,
) -> Option<String> {
    let mut sets = Vec::new();
    if let Some(scale) = scale {
        sets.push(format!("--set scale={}", scale.as_str()));
    }
    if let Some((setting, size)) = clickhouse_volume {
        sets.push(format!("--set {setting}={size}"));
    }
    if sets.is_empty() {
        return None;
    }
    let mut parts = vec![
        format!(
            "helm upgrade {} {HELM_CHART_REFERENCE} --namespace {} --version {}",
            release.unwrap_or(RELEASE_PLACEHOLDER),
            namespace.unwrap_or(NAMESPACE_PLACEHOLDER),
            chart_version.unwrap_or(CHART_VERSION_PLACEHOLDER)
        ),
        "--reset-then-reuse-values".to_string(),
    ];
    parts.extend(sets);
    Some(parts.join(" \\\n  "))
}

/// A path's file name, either slash.
fn file_name_of(file: &str) -> &str {
    file.rsplit(['/', '\\']).next().unwrap_or_default()
}

/// A list, split and trimmed, with no empty items.
fn list_of(value: Option<&str>, separator: &str) -> Vec<String> {
    value
        .unwrap_or_default()
        .split(separator)
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(str::to_string)
        .collect()
}

/// The `config.env` lines that run a Docker Compose server as `profile`
/// (`getComposeLines`): none - Kubernetes only - past medium.
pub fn compose_lines(
    compose: &ComposeInstallFacts,
    profile: ScaleProfileName,
) -> Option<Vec<String>> {
    let tiers = profile.compose_tiers()?;
    let separator = compose
        .path_separator
        .as_deref()
        .map(str::trim)
        .filter(|separator| !separator.is_empty())
        .unwrap_or(":");
    let named = list_of(compose.compose_file.as_deref(), separator);
    let files: Vec<String> = if named.is_empty() {
        vec![BASE_COMPOSE_FILE.to_string()]
    } else {
        named
    }
    .into_iter()
    .filter(|file| !OVERRIDE_FILES.contains(&file_name_of(file)))
    .collect();
    let is_low_ram = files
        .iter()
        .any(|file| file_name_of(file) == LOW_RAM_OVERLAY_FILE);
    let missing: Vec<&ComposeTier> = tiers
        .iter()
        .filter(|tier| {
            !compose
                .tiers_handed_work
                .iter()
                .any(|handed| handed == tier.service)
        })
        .collect();
    let mut lines = Vec::new();
    if is_low_ram {
        lines.push("ONEUPTIME_COMPOSE_OVERLAY=none".to_string());
    }
    let mut kept: Vec<String> = files
        .into_iter()
        .filter(|file| file_name_of(file) != LOW_RAM_OVERLAY_FILE)
        .collect();
    let has_overlay = kept
        .iter()
        .any(|file| file_name_of(file) == SCALE_OVERLAY_FILE);
    if !tiers.is_empty() && !has_overlay {
        let base = kept
            .iter()
            .position(|file| file_name_of(file) == BASE_COMPOSE_FILE);
        kept.insert(
            base.map_or(kept.len(), |base| base + 1),
            SCALE_OVERLAY_FILE.to_string(),
        );
    }
    if is_low_ram || (!tiers.is_empty() && !has_overlay) {
        lines.push(format!("COMPOSE_FILE={}", kept.join(separator)));
    }
    let profiles = list_of(compose.compose_profiles.as_deref(), ",");
    let not_listed: Vec<&str> = missing
        .iter()
        .map(|tier| tier.service)
        .filter(|service| !profiles.iter().any(|profile| profile == service))
        .collect();
    if !not_listed.is_empty() {
        let mut all = profiles.clone();
        all.extend(not_listed.iter().map(|service| (*service).to_string()));
        lines.push(format!("COMPOSE_PROFILES={}", all.join(",")));
    }
    for tier in missing {
        lines.extend(
            tier_settings(tier.service)
                .iter()
                .map(|line| (*line).to_string()),
        );
        if let (Some(setting), Some(replicas)) = (tier.replicas_setting, tier.replicas) {
            lines.push(format!("{setting}={replicas}"));
        }
    }
    Some(lines)
}

// ============================================================================
// The plan (`CapacityPlan.ts`)
// ============================================================================

/// The days of telemetry the plan reads: complete UTC days, today left out
/// (`CAPACITY_PLAN_WINDOW_DAYS`).
pub const CAPACITY_PLAN_WINDOW_DAYS: i64 = 30;
/// ClickHouse's volume holds half again what its disk settles at (`CAPACITY_PLAN_DISK_ROOM`).
pub const CAPACITY_PLAN_DISK_ROOM: f64 = 1.5;
/// Telemetry is tight from four fifths of what the profile is the starting
/// tier for (`CAPACITY_PLAN_TELEMETRY_TIGHT_SHARE`).
pub const CAPACITY_PLAN_TELEMETRY_TIGHT_SHARE: f64 = 0.8;
/// A usage count's GB, in bytes (`USAGE_GB_IN_BYTES`): the metering job counts 1024^3.
const USAGE_GB_IN_BYTES: f64 = 1024.0 * 1024.0 * 1024.0;

/// How a resource fits (`CapacityPlanFit`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum CapacityPlanFit {
    Ok,
    Tight,
    Over,
    Unknown,
}

/// What ClickHouse's disk settling was worked out from (`CapacityPlanSteadyStateBasis`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SteadyStateBasis {
    Partitions,
    Formula,
}

/// Why the plan names the profile it names (`CapacityPlanReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum CapacityPlanReason {
    Telemetry,
    Limits,
    StockDefaults,
    Fits,
    CurrentUnknown,
    Unknown,
}

/// What a change is (`CapacityPlanChangeKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum CapacityPlanChangeKind {
    HelmUpgrade,
    ConfigEnv,
    GrowDisk,
    KubernetesOnly,
    Quickstart,
}

/// What the Helm chart told its app (`CapacityPlanHelmInstall`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HelmInstall {
    /// The scale value as set: "" for none, auto, or a profile.
    pub scale: String,
    /// The profile it runs; none for none.
    pub profile: Option<ScaleProfileName>,
    pub release: Option<String>,
    pub namespace: Option<String>,
    pub chart_version: Option<String>,
    pub clickhouse_volume_setting: Option<String>,
    pub clickhouse_volume_size: Option<String>,
    pub clickhouse_shards: u32,
}

/// How the server was installed (`CapacityPlanInstall`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanInstall {
    pub kind: InstallKind,
    pub helm: Option<HelmInstall>,
    pub compose: Option<ComposeInstallFacts>,
}

/// The telemetry the server counted (`CapacityPlanTelemetryFacts`).
#[derive(Debug, Clone, PartialEq)]
pub struct TelemetryFacts {
    pub start_day: String,
    pub end_day: String,
    pub days: i64,
    /// Each day's GB before compression, all projects together.
    pub daily_gb: Vec<(String, f64)>,
    /// What stays on disk, in GB days.
    pub gb_days_on_disk: f64,
}

/// What the plan is made from (`CapacityPlanFacts`).
#[derive(Debug, Clone, PartialEq)]
pub struct PlanFacts {
    pub now: DateTime<Utc>,
    pub telemetry: Option<TelemetryFacts>,
    pub clickhouse_disks: Option<Vec<ClickhouseDiskReading>>,
    pub limits: Vec<CapacityResult>,
    pub monitors: Option<i64>,
    pub probes: Option<ProbeCounts>,
    pub install: PlanInstall,
}

/// The probes, and those connected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ProbeCounts {
    pub total: i64,
    pub connected: i64,
}

/// What the telemetry counted comes to (`CapacityPlanTelemetry`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanTelemetry {
    pub start_day: String,
    pub end_day: String,
    pub days: i64,
    pub total_gb: f64,
    pub per_day_gb: f64,
    pub busiest_day_gb: f64,
    /// Each GB's days kept, on average; none when nothing was counted.
    pub retention_days: Option<f64>,
}

/// What was measured (`CapacityPlanMeasured`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlanMeasured {
    pub telemetry: Option<PlanTelemetry>,
    pub monitors: Option<i64>,
    pub probes: Option<ProbeCounts>,
}

/// ClickHouse's disk: what it settles at, what it holds, and the size to set
/// (`CapacityPlanDisk`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanDisk {
    pub steady_state_bytes: f64,
    pub basis: SteadyStateBasis,
    pub total_bytes: Option<f64>,
    pub needed_bytes: f64,
    pub set_to: Option<String>,
}

/// One resource's fit (`CapacityPlanFitRow`): the telemetry a day, or a
/// capacity check, with what was measured.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlanFitRow {
    /// "telemetry", or a capacity check's value.
    pub resource: &'static str,
    pub fit: CapacityPlanFit,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<CapacityResult>,
}

/// A change to make (`CapacityPlanChange`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanChange {
    pub kind: CapacityPlanChangeKind,
    /// The command or the `config.env` lines; none for a change made by hand.
    pub code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub then: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub is_external_clickhouse: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub is_for_either_install: bool,
}

impl PlanChange {
    fn of(kind: CapacityPlanChangeKind, code: Option<String>) -> Self {
        Self {
            kind,
            code,
            then: None,
            size: None,
            is_external_clickhouse: false,
            is_for_either_install: false,
        }
    }
}

/// The plan (`CapacityPlan`), in the keys the Capacity plan page parses.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CapacityPlan {
    pub checked_at: String,
    pub install: PlanInstall,
    pub current: Option<ScaleProfileName>,
    pub is_current_known: bool,
    pub telemetry_profile: ScaleProfileName,
    pub measured: PlanMeasured,
    pub disk: Option<PlanDisk>,
    pub fits: Vec<PlanFitRow>,
    pub recommended: Option<ScaleProfileName>,
    pub reason: CapacityPlanReason,
    pub is_past_largest: bool,
    pub changes: Vec<PlanChange>,
}

const TELEMETRY: &str = "telemetry";

/// What the telemetry counted comes to (`getTelemetry`).
pub fn plan_telemetry(facts: &TelemetryFacts) -> PlanTelemetry {
    let days = facts.days.max(1);
    let mut total_gb = 0.0;
    let mut busiest_day_gb: f64 = 0.0;
    for (_, gb) in &facts.daily_gb {
        let gb = if gb.is_finite() && *gb > 0.0 {
            *gb
        } else {
            0.0
        };
        total_gb += gb;
        busiest_day_gb = busiest_day_gb.max(gb);
    }
    PlanTelemetry {
        start_day: facts.start_day.clone(),
        end_day: facts.end_day.clone(),
        days,
        total_gb,
        per_day_gb: total_gb / days as f64,
        busiest_day_gb,
        retention_days: (total_gb > 0.0 && facts.gb_days_on_disk > total_gb)
            .then(|| (facts.gb_days_on_disk / total_gb - 1.0).max(0.0)),
    }
}

/// A disk holding half again what it settles at is OK; less is tight; less
/// than 1.3 times is over (`getDiskFit`).
pub fn disk_fit(steady_state_bytes: f64, total_bytes: Option<f64>) -> CapacityPlanFit {
    let Some(total) = total_bytes else {
        return CapacityPlanFit::Unknown;
    };
    if total >= steady_state_bytes * CAPACITY_PLAN_DISK_ROOM {
        CapacityPlanFit::Ok
    } else if total >= steady_state_bytes * TELEMETRY_HEADROOM {
        CapacityPlanFit::Tight
    } else {
        CapacityPlanFit::Over
    }
}

/// ClickHouse's disk (`getDisk`): what its fullest disk settles at and what
/// it holds, by the sizing pages' formula from the telemetry counted and its
/// retention, spread over the shards; none when the telemetry could not be
/// read. Node read each disk's settling from its partitions first, where
/// they said; this release forecasts no disk from its partitions.
pub fn plan_disk(
    telemetry: Option<&TelemetryFacts>,
    disks: Option<&[ClickhouseDiskReading]>,
    helm: Option<&HelmInstall>,
) -> Option<PlanDisk> {
    let telemetry_facts = telemetry?;
    let telemetry = plan_telemetry(telemetry_facts);
    let shards = f64::from(helm.map_or(1, |helm| helm.clickhouse_shards).max(1));
    let steady_state_bytes = telemetry_facts.gb_days_on_disk.max(0.0) / telemetry.days as f64
        * USAGE_GB_IN_BYTES
        / TELEMETRY_COMPRESSION
        / shards;
    // The smallest disk read; else the volume the chart sets.
    let total_bytes = disks
        .unwrap_or_default()
        .iter()
        .map(|disk| disk.total_bytes)
        .filter(|total| total.is_finite() && *total > 0.0)
        .reduce(f64::min)
        .or_else(|| {
            read_quantity_bytes(helm.and_then(|helm| helm.clickhouse_volume_size.as_deref()))
        });
    let needed_bytes = steady_state_bytes * CAPACITY_PLAN_DISK_ROOM;
    let fit = disk_fit(steady_state_bytes, total_bytes);
    Some(PlanDisk {
        steady_state_bytes,
        basis: SteadyStateBasis::Formula,
        total_bytes,
        needed_bytes,
        set_to: matches!(fit, CapacityPlanFit::Tight | CapacityPlanFit::Over)
            .then(|| volume_size_for(needed_bytes, total_bytes)),
    })
}

/// The telemetry a day against what a profile is the starting tier for
/// (`getTelemetryFit`).
pub fn telemetry_fit(telemetry: &PlanTelemetry, profile: ScaleProfileName) -> CapacityPlanFit {
    let up_to = profile.telemetry_up_to_gb_per_day();
    if telemetry.per_day_gb > up_to {
        CapacityPlanFit::Over
    } else if telemetry.per_day_gb > up_to * CAPACITY_PLAN_TELEMETRY_TIGHT_SHARE
        || telemetry.busiest_day_gb > up_to
    {
        CapacityPlanFit::Tight
    } else {
        CapacityPlanFit::Ok
    }
}

/// A capacity check's result as a fit: near its limit is tight, at its
/// critical point over (`getLimitFit`).
pub fn limit_fit(result: &CapacityResult) -> CapacityPlanFit {
    match result.state {
        CapacityState::Healthy => CapacityPlanFit::Ok,
        CapacityState::NearLimit if is_critical(result) => CapacityPlanFit::Over,
        CapacityState::NearLimit => CapacityPlanFit::Tight,
        CapacityState::Unknown => CapacityPlanFit::Unknown,
    }
}

/// Whether a capacity check is tight or over: one more profile gives it
/// room. Neither disk is among them (`isLimitShort`).
fn is_limit_short(fits: &[PlanFitRow]) -> bool {
    fits.iter().any(|row| {
        row.resource != TELEMETRY
            && row.resource != CapacityCheck::ClickhouseDisk.as_str()
            && row.resource != CapacityCheck::PostgresDisk.as_str()
            && matches!(row.fit, CapacityPlanFit::Tight | CapacityPlanFit::Over)
    })
}

/// The profile a Docker Compose server runs (`getComposeProfile`): medium
/// with the scale overlay and the tiers that set it apart handed their work.
pub fn compose_profile(compose: &ComposeInstallFacts) -> ScaleProfileName {
    let is_medium = compose.has_scale_overlay
        && MEDIUM_COMPOSE_TIERS
            .iter()
            .filter(|tier| tier.service != "pgbouncer")
            .all(|tier| {
                compose
                    .tiers_handed_work
                    .iter()
                    .any(|handed| handed == tier.service)
            });
    if is_medium {
        ScaleProfileName::Medium
    } else {
        ScaleProfileName::Small
    }
}

/// The changes, ready to copy (`getChanges`): a profile to move to, and
/// ClickHouse's volume where it should grow. Empty when nothing changes.
pub fn plan_changes(
    install: &PlanInstall,
    profile: Option<ScaleProfileName>,
    disk: Option<&PlanDisk>,
) -> Vec<PlanChange> {
    let mut changes = Vec::new();
    let size = disk.and_then(|disk| disk.set_to.clone());
    if profile.is_none() && size.is_none() {
        return changes;
    }
    let kind = install.kind;
    if kind == InstallKind::DockerComposeQuickstart {
        changes.push(PlanChange::of(CapacityPlanChangeKind::Quickstart, None));
        return changes;
    }
    let is_either = kind == InstallKind::Unknown;
    if kind == InstallKind::Kubernetes || is_either {
        let helm = install.helm.as_ref();
        let setting: Option<&str> = match helm {
            Some(helm) => helm.clickhouse_volume_setting.as_deref(),
            None => Some(CLICKHOUSE_VOLUME_SETTING),
        };
        let command = helm_upgrade_command(
            helm.and_then(|helm| helm.release.as_deref()),
            helm.and_then(|helm| helm.namespace.as_deref()),
            helm.and_then(|helm| helm.chart_version.as_deref()),
            profile,
            size.as_deref()
                .zip(setting)
                .map(|(size, setting)| (setting, size)),
        );
        if let Some(command) = command {
            changes.push(PlanChange {
                is_for_either_install: is_either,
                ..PlanChange::of(CapacityPlanChangeKind::HelmUpgrade, Some(command))
            });
        }
        // A ClickHouse the chart does not run: its disk grows where it runs.
        if let (Some(size), None) = (&size, setting) {
            changes.push(PlanChange {
                size: Some(size.clone()),
                is_external_clickhouse: true,
                ..PlanChange::of(CapacityPlanChangeKind::GrowDisk, None)
            });
        }
    }
    if kind == InstallKind::DockerCompose || is_either {
        let stock = ComposeInstallFacts::default();
        let compose = if is_either {
            &stock
        } else {
            install.compose.as_ref().unwrap_or(&stock)
        };
        let lines = match profile {
            Some(profile) => compose_lines(compose, profile),
            None => Some(Vec::new()),
        };
        match lines {
            None => changes.push(PlanChange {
                is_for_either_install: is_either,
                ..PlanChange::of(CapacityPlanChangeKind::KubernetesOnly, None)
            }),
            Some(lines) if !lines.is_empty() => changes.push(PlanChange {
                then: Some(COMPOSE_START_COMMAND.to_string()),
                is_for_either_install: is_either,
                ..PlanChange::of(CapacityPlanChangeKind::ConfigEnv, Some(lines.join("\n")))
            }),
            Some(_) => {}
        }
        if let (Some(size), false) = (&size, is_either) {
            changes.push(PlanChange {
                size: Some(size.clone()),
                ..PlanChange::of(CapacityPlanChangeKind::GrowDisk, None)
            });
        }
    }
    changes
}

/// The plan, from what the server read (`CapacityPlanUtil.plan`).
pub fn plan(facts: &PlanFacts) -> CapacityPlan {
    let install = &facts.install;
    let helm = install
        .helm
        .as_ref()
        .filter(|_| install.kind == InstallKind::Kubernetes);
    let telemetry = facts.telemetry.as_ref().map(plan_telemetry);

    // What runs now: the chart's profile, or the tiers Compose runs. This
    // release's docker-compose.base.yml hands the app no ONEUPTIME_COMPOSE_*
    // facts (#15298), so which profile a Docker Compose server runs cannot be
    // told without them: the plan names the one that fits.
    let (current, is_current_known) = match install.kind {
        InstallKind::Kubernetes => (helm.and_then(|helm| helm.profile), helm.is_some()),
        InstallKind::DockerCompose => match install.compose.as_ref() {
            Some(compose) => (Some(compose_profile(compose)), true),
            None => (None, false),
        },
        InstallKind::DockerComposeQuickstart => (Some(ScaleProfileName::Small), true),
        InstallKind::Unknown => (None, false),
    };
    let disk = plan_disk(
        facts.telemetry.as_ref(),
        facts.clickhouse_disks.as_deref(),
        helm,
    );
    // The starting tier for the telemetry a day; petabyte past the largest.
    let by_telemetry = telemetry.as_ref().map(|telemetry| {
        ScaleProfileName::for_telemetry(telemetry.per_day_gb).unwrap_or(ScaleProfileName::Petabyte)
    });
    let telemetry_profile = if is_current_known {
        current.unwrap_or(ScaleProfileName::Small)
    } else {
        by_telemetry.unwrap_or(ScaleProfileName::Small)
    };

    // The rows: the telemetry, ClickHouse's disk, then each check that applies.
    let mut fits = vec![PlanFitRow {
        resource: TELEMETRY,
        fit: telemetry
            .as_ref()
            .map_or(CapacityPlanFit::Unknown, |telemetry| {
                telemetry_fit(telemetry, telemetry_profile)
            }),
        limit: None,
    }];
    let disk_check = facts
        .limits
        .iter()
        .find(|result| result.check == CapacityCheck::ClickhouseDisk);
    fits.push(PlanFitRow {
        resource: CapacityCheck::ClickhouseDisk.as_str(),
        fit: match (&disk, disk_check) {
            (Some(disk), _) => disk_fit(disk.steady_state_bytes, disk.total_bytes),
            (None, Some(check)) if !check.is_not_applicable => limit_fit(check),
            _ => CapacityPlanFit::Unknown,
        },
        limit: disk_check.filter(|_| disk.is_none()).cloned(),
    });
    for result in &facts.limits {
        if result.check == CapacityCheck::ClickhouseDisk || result.is_not_applicable {
            continue;
        }
        fits.push(PlanFitRow {
            resource: result.check.as_str(),
            fit: limit_fit(result),
            limit: Some(result.clone()),
        });
    }

    // The profile that fits: the telemetry's tier, and one up from what runs while a limit is short.
    let by_limits = is_limit_short(&fits)
        .then(|| ScaleProfileName::next(current).unwrap_or(ScaleProfileName::Petabyte));
    let current_rank = if is_current_known {
        ScaleProfileName::rank(current)
    } else {
        -1
    };
    let mut recommended = None;
    let mut reason = CapacityPlanReason::Unknown;
    if let Some(by_telemetry) = by_telemetry {
        let rank = current_rank
            .max(ScaleProfileName::rank(Some(by_telemetry)))
            .max(ScaleProfileName::rank(by_limits));
        recommended = ScaleProfileName::of_rank(rank);
        reason = if !is_current_known {
            CapacityPlanReason::CurrentUnknown
        } else if ScaleProfileName::rank(recommended) <= current_rank {
            CapacityPlanReason::Fits
        } else if current.is_none() {
            CapacityPlanReason::StockDefaults
        } else if ScaleProfileName::rank(Some(by_telemetry)) > current_rank {
            CapacityPlanReason::Telemetry
        } else {
            CapacityPlanReason::Limits
        };
    }
    let is_profile_change = recommended.is_some()
        && (!is_current_known || ScaleProfileName::rank(recommended) > current_rank);
    CapacityPlan {
        checked_at: facts.now.to_rfc3339_opts(SecondsFormat::Millis, true),
        install: install.clone(),
        current,
        is_current_known,
        telemetry_profile,
        is_past_largest: telemetry.as_ref().is_some_and(|telemetry| {
            telemetry.per_day_gb > ScaleProfileName::Petabyte.telemetry_up_to_gb_per_day()
        }),
        measured: PlanMeasured {
            telemetry,
            monitors: facts.monitors,
            probes: facts.probes,
        },
        changes: plan_changes(
            install,
            recommended.filter(|_| is_profile_change),
            disk.as_ref(),
        ),
        disk,
        fits,
        recommended,
        reason,
    }
}

// ============================================================================
// Reading
// ============================================================================

/// The last 30 complete UTC days before `now` (`getCapacityPlanWindow`):
/// today is still being sent, so it is never counted yet.
pub fn plan_window(now: DateTime<Utc>) -> (DateTime<Utc>, DateTime<Utc>) {
    let end = now
        .date_naive()
        .and_hms_opt(0, 0, 0)
        .map_or(now, |midnight| Utc.from_utc_datetime(&midnight));
    (end - Duration::days(CAPACITY_PLAN_WINDOW_DAYS), end)
}

/// A UTC day as YYYY-MM-DD (`toCapacityPlanDay`).
fn plan_day(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d").to_string()
}

/// The day's usage counts, all projects together (`DAILY_USAGE_SQL`).
const DAILY_USAGE_SQL: &str = r#"SELECT "createdAt" AS "at", SUM("dataIngestedInGB")::float8 AS "gb"
FROM "TelemetryUsageBilling"
WHERE "deletedAt" IS NULL AND "createdAt" >= $1 AND "createdAt" < $2
GROUP BY "createdAt""#;

/// What stays on disk, in GB days (`ON_DISK_SQL`): each resource's GB of
/// each signal, times the days it is now kept plus the day being written.
const ON_DISK_SQL: &str = r#"SELECT COALESCE(SUM("gb" * ("retention" + 1)), 0)::float8 AS "gbDays"
FROM (
  SELECT SUM("dataIngestedInGB") AS "gb",
    COALESCE((ARRAY_AGG("retainTelemetryDataForDays" ORDER BY "createdAt" DESC))[1], $3) AS "retention"
  FROM "TelemetryUsageBilling"
  WHERE "deletedAt" IS NULL AND "createdAt" >= $1 AND "createdAt" < $2
  GROUP BY "projectId", "productType", "primaryEntityId"
) AS "resources""#;

/// The probes, and those connected (`PROBE_COUNTS_SQL`).
const PROBE_COUNTS_SQL: &str = r#"SELECT
  (SELECT count(*) FROM "Probe" WHERE "deletedAt" IS NULL)::bigint AS "probes",
  (SELECT count(*) FROM "Probe" WHERE "deletedAt" IS NULL AND "connectionStatus" = 'connected')::bigint AS "connectedProbes""#;

/// The monitors with active monitoring, by the one rule for them
/// (`MonitorService.getEnabledMonitorQuery`): not archived, not paused, in a
/// project that is not blocked.
const ENABLED_MONITORS_SQL: &str = r#"SELECT count(*)::bigint FROM "Monitor" m
INNER JOIN "Project" p ON p."_id" = m."projectId"
WHERE m."deletedAt" IS NULL
  AND COALESCE(m."isArchived", FALSE) = FALSE
  AND COALESCE(m."disableActiveMonitoring", FALSE) = FALSE
  AND COALESCE(m."disableActiveMonitoringBecauseOfManualIncident", FALSE) = FALSE
  AND COALESCE(m."disableActiveMonitoringBecauseOfScheduledMaintenanceEvent", FALSE) = FALSE
  AND p."deletedAt" IS NULL
  AND COALESCE(p."isBlocked", FALSE) = FALSE"#;

/// The telemetry facts from the two reads (`toCapacityPlanTelemetryFacts`):
/// the days are from the first counted to the last, so a server younger
/// than the window does not count as days of nothing.
pub fn telemetry_facts(
    window: (DateTime<Utc>, DateTime<Utc>),
    daily: &[(DateTime<Utc>, Option<f64>)],
    gb_days_on_disk: Option<f64>,
) -> TelemetryFacts {
    let mut by_day: std::collections::BTreeMap<String, f64> = std::collections::BTreeMap::new();
    for (at, gb) in daily {
        let Some(gb) = gb.filter(|gb| gb.is_finite() && *gb >= 0.0) else {
            continue;
        };
        if *at < window.0 || *at >= window.1 {
            continue;
        }
        *by_day.entry(plan_day(*at)).or_default() += gb;
    }
    let start_day = by_day
        .keys()
        .next()
        .cloned()
        .unwrap_or_else(|| plan_day(window.0));
    let end_day = by_day
        .keys()
        .next_back()
        .cloned()
        .unwrap_or_else(|| plan_day(window.1 - Duration::days(1)));
    let midnight = |day: &str| {
        chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d")
            .ok()
            .and_then(|date| date.and_hms_opt(0, 0, 0))
            .map(|at| Utc.from_utc_datetime(&at))
    };
    let days = match (midnight(&start_day), midnight(&end_day)) {
        (Some(start), Some(end)) => (end - start).num_days() + 1,
        _ => CAPACITY_PLAN_WINDOW_DAYS,
    };
    TelemetryFacts {
        start_day,
        end_day,
        days,
        daily_gb: by_day.into_iter().collect(),
        gb_days_on_disk: gb_days_on_disk.unwrap_or(0.0).max(0.0),
    }
}

/// The telemetry counted in `window`; none when the counts could not be read
/// (`readCapacityPlanTelemetry`).
pub async fn read_plan_telemetry(
    pool: &PgPool,
    window: (DateTime<Utc>, DateTime<Utc>),
) -> Option<TelemetryFacts> {
    let daily = tokio::time::timeout(
        READ_TIMEOUT,
        sqlx::query_as::<_, (DateTime<Utc>, Option<f64>)>(DAILY_USAGE_SQL)
            .bind(window.0)
            .bind(window.1)
            .fetch_all(pool),
    );
    let on_disk = tokio::time::timeout(
        READ_TIMEOUT,
        sqlx::query_scalar::<_, Option<f64>>(ON_DISK_SQL)
            .bind(window.0)
            .bind(window.1)
            .bind(TELEMETRY_RETENTION_DAYS as i32)
            .fetch_one(pool),
    );
    match tokio::join!(daily, on_disk) {
        (Ok(Ok(daily)), Ok(Ok(on_disk))) => Some(telemetry_facts(window, &daily, on_disk)),
        (daily, on_disk) => {
            let why = [
                daily.err().map(|_| "took too long".to_string()),
                on_disk.err().map(|_| "took too long".to_string()),
            ];
            tracing::warn!(?why, "CapacityPlan: could not read the telemetry usage counts; the plan names no profile.");
            None
        }
    }
}

/// The monitors with active monitoring, and the probes; none when they could
/// not be counted (`readCapacityPlanCounts`).
pub async fn read_plan_counts(pool: &PgPool) -> Option<(i64, ProbeCounts)> {
    let monitors = tokio::time::timeout(
        READ_TIMEOUT,
        sqlx::query_scalar::<_, i64>(ENABLED_MONITORS_SQL).fetch_one(pool),
    );
    let probes = tokio::time::timeout(
        READ_TIMEOUT,
        sqlx::query_as::<_, (i64, i64)>(PROBE_COUNTS_SQL).fetch_one(pool),
    );
    match tokio::join!(monitors, probes) {
        (Ok(Ok(monitors)), Ok(Ok((total, connected)))) => {
            Some((monitors, ProbeCounts { total, connected }))
        }
        _ => {
            tracing::warn!("CapacityPlan: could not count the monitors and probes.");
            None
        }
    }
}

/// The plan, from what this server measures now (`getCapacityPlan`).
pub async fn read_capacity_plan(
    sources: &CapacitySources<'_>,
    install: &PlanInstall,
) -> CapacityPlan {
    let now = Utc::now();
    let window = plan_window(now);
    let pool = sources.pool;
    let (telemetry, counts, facts, before) = tokio::join!(
        async {
            match pool {
                Some(pool) => read_plan_telemetry(pool, window).await,
                None => None,
            }
        },
        async {
            match pool {
                Some(pool) => read_plan_counts(pool).await,
                None => None,
            }
        },
        read_capacity_facts(sources, now),
        async {
            match pool {
                Some(pool) => read_near_limit_before(pool).await,
                None => None,
            }
        },
    );
    let limits = crate::instance_capacity::evaluate(&facts, &before.unwrap_or_default());
    plan(&PlanFacts {
        now,
        telemetry,
        clickhouse_disks: facts.clickhouse_disks.map(|disks| disks.readings),
        limits,
        monitors: counts.map(|(monitors, _)| monitors),
        probes: counts.map(|(_, probes)| probes),
        install: install.clone(),
    })
}

// ============================================================================
// How the server was installed (`CapacityPlanInstall.ts`)
// ============================================================================

/// The chart's value for no scale profile (`HELM_NO_SCALE_PROFILE`).
const HELM_NO_SCALE_PROFILE: &str = "none";

/// A value of `env` among `allowed`, as `parseEnumEnvVar` reads one: lower
/// case and trimmed unless `is_exact`; "" when it is none of them.
fn enum_value(env: &EnvSource, name: &str, allowed: &[&str], is_exact: bool) -> String {
    let value = env.get(name).unwrap_or_default().trim();
    let value = if is_exact {
        value.to_string()
    } else {
        value.to_lowercase()
    };
    if allowed.contains(&value.as_str()) {
        value
    } else {
        String::new()
    }
}

/// A chart version, as `helm upgrade --version` takes one (`readChartVersion`).
fn chart_version(value: Option<&str>) -> Option<String> {
    let version = value.unwrap_or_default().trim();
    let core = version.strip_prefix('v').unwrap_or(version);
    let core = core.split(['-', '+']).next().unwrap_or_default();
    let parts: Vec<&str> = core.split('.').collect();
    let is_version = parts.len() == 3
        && parts
            .iter()
            .all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()));
    is_version.then(|| version.to_string())
}

impl HelmInstall {
    /// What the chart told its app (`readCapacityPlanHelmInstall`,
    /// `templates/_capacity-plan.tpl`); none when it told nothing.
    pub fn from_env(env: &EnvSource) -> Option<Self> {
        let profiles: Vec<&str> = std::iter::once(HELM_NO_SCALE_PROFILE)
            .chain(ScaleProfileName::ALL.iter().map(|profile| profile.as_str()))
            .collect();
        let profile = enum_value(env, "ONEUPTIME_SCALE_PROFILE", &profiles, false);
        if profile.is_empty() {
            return None;
        }
        let volume_setting = enum_value(
            env,
            "ONEUPTIME_CLICKHOUSE_VOLUME_SETTING",
            &[
                CLICKHOUSE_VOLUME_SETTING,
                ALTINITY_CLICKHOUSE_VOLUME_SETTING,
            ],
            true,
        );
        let volume_size = env
            .get("ONEUPTIME_CLICKHOUSE_VOLUME_SIZE")
            .unwrap_or_default()
            .trim()
            .to_string();
        let scales: Vec<&str> = std::iter::once("auto")
            .chain(ScaleProfileName::ALL.iter().map(|profile| profile.as_str()))
            .collect();
        let mut warnings = Vec::new();
        Some(Self {
            scale: enum_value(env, "ONEUPTIME_SCALE", &scales, false),
            profile: ScaleProfileName::read(&profile),
            release: crate::health_findings::kubernetes_name(env.get("HELM_RELEASE_NAME")),
            namespace: crate::health_findings::kubernetes_name(env.get("POD_NAMESPACE")),
            chart_version: chart_version(env.get("ONEUPTIME_HELM_CHART_VERSION")),
            clickhouse_volume_size: (!volume_setting.is_empty() && !volume_size.is_empty())
                .then_some(volume_size),
            clickhouse_volume_setting: (!volume_setting.is_empty()).then_some(volume_setting),
            clickhouse_shards: u32::try_from(env.parse_int(
                "ONEUPTIME_CLICKHOUSE_SHARDS",
                1,
                Some(1),
                None,
                &mut warnings,
            ))
            .unwrap_or(1),
        })
    }
}

impl Default for PlanInstall {
    /// An install that could not be told, of which nothing is known.
    fn default() -> Self {
        Self {
            kind: InstallKind::Unknown,
            helm: None,
            compose: None,
        }
    }
}

/// The queues the critical workers take (`CRITICAL_WORKER_QUEUES`, #13072).
const CRITICAL_WORKER_QUEUES: [&str; 4] = [
    "WorkerCritical",
    "MonitorIngest",
    "TelemetryMonitorEvaluation",
    "RecordCreatedFollowUp",
];

/// The critical queues this process's `WORKER_QUEUES` leaves to critical
/// workers of their own (`readCriticalWorkerQueues`): `-critical`, or a
/// critical queue with a `-` before it. A critical worker's own queues are
/// not read here.
pub fn left_to_critical_workers(env: &EnvSource) -> Vec<String> {
    let left_out: Vec<String> = env
        .get("WORKER_QUEUES")
        .unwrap_or_default()
        .split(',')
        .filter_map(|entry| entry.trim().strip_prefix('-'))
        .map(|queue| queue.trim().to_lowercase())
        .collect();
    CRITICAL_WORKER_QUEUES
        .iter()
        .filter(|queue| {
            left_out
                .iter()
                .any(|left| left == "critical" || *left == queue.to_lowercase())
        })
        .map(|queue| (*queue).to_string())
        .collect()
}

/// The scale overlay's tiers this process's settings hand work to
/// (`readTiersHandedWork`), read as the server reads them: the queue workers
/// `DISABLE_QUEUE_WORKERS` leaves to the workers, the critical queues
/// `WORKER_QUEUES` leaves to the critical workers, the telemetry writers
/// `TELEMETRY_WRITER_URL` names, and PgBouncer as `DATABASE_HOST`.
pub fn tiers_handed_work(env: &EnvSource) -> Vec<String> {
    let mut tiers = Vec::new();
    if env.parse_switch("DISABLE_QUEUE_WORKERS", false, false, &mut Vec::new()) {
        tiers.push("worker".to_string());
    }
    if !left_to_critical_workers(env).is_empty() {
        tiers.push("critical-worker".to_string());
    }
    let writer_host = env
        .get("TELEMETRY_WRITER_URL")
        .and_then(|raw| url::Url::parse(ou_config::js::trim(raw)).ok())
        .and_then(|url| url.host_str().map(str::to_lowercase));
    if writer_host.as_deref() == Some("telemetry-writer") {
        tiers.push("telemetry-writer".to_string());
    }
    if env
        .get("DATABASE_HOST")
        .is_some_and(|host| ou_config::js::trim(host).to_lowercase() == "pgbouncer")
    {
        tiers.push("pgbouncer".to_string());
    }
    tiers
}

impl ComposeInstallFacts {
    /// How `npm start` ran this Docker Compose server
    /// (`readCapacityPlanComposeInstall`): the `COMPOSE_FILE`,
    /// `COMPOSE_PROFILES` and `COMPOSE_PATH_SEPARATOR` it ran Compose with,
    /// which docker-compose.base.yml hands the app as `ONEUPTIME_COMPOSE_FILE`,
    /// `_PROFILES` and `_PATH_SEPARATOR`; whether the scale overlay runs, which
    /// sets `ONEUPTIME_COMPOSE_SCALE_OVERLAY`; and the tiers handed their work.
    pub fn from_env(env: &EnvSource) -> Self {
        let text = |key: &str| {
            env.get(key)
                .map(ou_config::js::trim)
                .filter(|value| !value.is_empty())
                .map(ToString::to_string)
        };
        Self {
            compose_file: text("ONEUPTIME_COMPOSE_FILE"),
            compose_profiles: text("ONEUPTIME_COMPOSE_PROFILES"),
            path_separator: text("ONEUPTIME_COMPOSE_PATH_SEPARATOR"),
            has_scale_overlay: env.parse_switch(
                "ONEUPTIME_COMPOSE_SCALE_OVERLAY",
                false,
                false,
                &mut Vec::new(),
            ),
            tiers_handed_work: tiers_handed_work(env),
        }
    }
}

impl PlanInstall {
    /// How the server was installed (`readCapacityPlanInstall`): what the
    /// Helm chart told the app, or how `npm start` ran a Docker Compose
    /// server (#15298).
    pub fn from_env(env: &EnvSource) -> Self {
        let kind = InstallKind::from_env(env);
        Self {
            kind,
            helm: (kind == InstallKind::Kubernetes)
                .then(|| HelmInstall::from_env(env))
                .flatten(),
            compose: (kind == InstallKind::DockerCompose)
                .then(|| ComposeInstallFacts::from_env(env)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::instance_capacity::{
        evaluate, CapacityFacts, CapacityValkey, ClickhouseDisks, NearLimitBefore,
        PostgresDiskReading, PostgresReading, ProbeReading, QueueReading, ValkeyReading,
        CAPACITY_QUEUES,
    };

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const GB: f64 = 1000.0 * 1000.0 * 1000.0;

    fn now() -> Result<DateTime<Utc>, chrono::ParseError> {
        Ok(DateTime::parse_from_rfc3339("2026-12-06T09:30:00Z")?.with_timezone(&Utc))
    }

    /// `days` complete days of `per_day` GB, each kept `retention` days.
    fn telemetry_at(
        per_day: f64,
        days: i64,
        retention: f64,
        busiest: Option<f64>,
    ) -> Result<TelemetryFacts, chrono::ParseError> {
        let end = plan_window(now()?).1;
        let mut daily: Vec<(String, f64)> = (1..=days)
            .rev()
            .map(|index| (plan_day(end - Duration::days(index)), per_day))
            .collect();
        if let (Some(busiest), Some(first)) = (busiest, daily.first_mut()) {
            first.1 = busiest;
        }
        let total: f64 = daily.iter().map(|(_, gb)| gb).sum();
        Ok(TelemetryFacts {
            start_day: daily
                .first()
                .map(|(day, _)| day.clone())
                .unwrap_or_default(),
            end_day: daily.last().map(|(day, _)| day.clone()).unwrap_or_default(),
            days,
            daily_gb: daily,
            gb_days_on_disk: total * (retention + 1.0),
        })
    }

    /// The capacity checks with every limit far from its own.
    fn capacity_facts() -> CapacityFacts {
        CapacityFacts {
            valkey: vec![ValkeyReading {
                instance: CapacityValkey::Valkey,
                used_bytes: Some(GB),
                max_bytes: Some(4.0 * GB),
            }],
            queues: CAPACITY_QUEUES
                .iter()
                .map(|queue| QueueReading {
                    queue: (*queue).to_string(),
                    oldest_waiting_ms: Some(0.0),
                })
                .collect(),
            postgres: Some(PostgresReading {
                in_use: 20.0,
                max: 100.0,
            }),
            clickhouse_disks: Some(ClickhouseDisks {
                readings: vec![ClickhouseDiskReading {
                    host: "clickhouse-0".to_string(),
                    disk_name: "default".to_string(),
                    used_bytes: 20.0 * GB,
                    total_bytes: 100.0 * GB,
                    forecast: None,
                }],
                is_partial: false,
            }),
            probes: Some(vec![ProbeReading {
                probe_id: "probe-1".to_string(),
                probe_name: "Probe EU".to_string(),
                monitors: 100.0,
                late: 0.0,
            }]),
            has_global_probes: Some(true),
            valkey_refuse_percent: 85.0,
            ..CapacityFacts::default()
        }
    }

    fn helm(
        scale: &str,
        profile: Option<ScaleProfileName>,
        volume: &str,
        shards: u32,
    ) -> PlanInstall {
        PlanInstall {
            kind: InstallKind::Kubernetes,
            helm: Some(HelmInstall {
                scale: scale.to_string(),
                profile,
                release: Some("oneuptime".to_string()),
                namespace: Some("oneuptime".to_string()),
                chart_version: Some("9.1.0".to_string()),
                clickhouse_volume_setting: Some(CLICKHOUSE_VOLUME_SETTING.to_string()),
                clickhouse_volume_size: Some(volume.to_string()),
                clickhouse_shards: shards,
            }),
            compose: None,
        }
    }

    fn facts_of(
        telemetry: TelemetryFacts,
        limits: Vec<CapacityResult>,
        install: PlanInstall,
    ) -> Result<PlanFacts, chrono::ParseError> {
        Ok(PlanFacts {
            now: now()?,
            telemetry: Some(telemetry),
            clickhouse_disks: None,
            limits,
            monitors: Some(120),
            probes: Some(ProbeCounts {
                total: 2,
                connected: 2,
            }),
            install,
        })
    }

    fn row<'a>(plan: &'a CapacityPlan, resource: &str) -> Option<&'a PlanFitRow> {
        plan.fits.iter().find(|row| row.resource == resource)
    }

    fn limits(change: impl FnOnce(&mut CapacityFacts)) -> Vec<CapacityResult> {
        let mut facts = capacity_facts();
        change(&mut facts);
        evaluate(&facts, &NearLimitBefore::new())
    }

    #[test]
    fn twenty_gb_a_day_on_a_50gi_volume_moves_to_medium_and_grows_the_disk() -> TestResult {
        let plan = plan(&facts_of(
            telemetry_at(20.0, 30, 15.0, None)?,
            limits(|_| {}),
            helm("small", Some(ScaleProfileName::Small), "50Gi", 1),
        )?);
        let disk = plan.disk.as_ref().ok_or("a disk")?;
        assert_eq!(disk.basis, SteadyStateBasis::Formula);
        assert!((disk.steady_state_bytes - 20.0 / 3.0 * 16.0 * GIB).abs() < 1.0);
        assert_eq!(disk.total_bytes, Some(50.0 * GIB));
        assert_eq!(
            row(&plan, "clickhouse-disk").map(|row| row.fit),
            Some(CapacityPlanFit::Over)
        );
        assert_eq!(disk.set_to.as_deref(), Some("170Gi"));
        assert_eq!(plan.current, Some(ScaleProfileName::Small));
        assert_eq!(plan.recommended, Some(ScaleProfileName::Medium));
        assert_eq!(plan.reason, CapacityPlanReason::Telemetry);
        assert_eq!(
            row(&plan, "telemetry").map(|row| row.fit),
            Some(CapacityPlanFit::Over)
        );
        assert_eq!(
            plan.changes,
            vec![PlanChange::of(
                CapacityPlanChangeKind::HelmUpgrade,
                Some(
                    [
                        "helm upgrade oneuptime oneuptime/oneuptime --namespace oneuptime --version 9.1.0 \\",
                        "  --reset-then-reuse-values \\",
                        "  --set scale=medium \\",
                        "  --set clickhouse.persistence.size=170Gi",
                    ]
                    .join("\n")
                )
            )]
        );
        let telemetry = plan.measured.telemetry.as_ref().ok_or("telemetry")?;
        assert_eq!(
            (telemetry.start_day.as_str(), telemetry.end_day.as_str()),
            ("2026-11-06", "2026-12-05")
        );
        assert_eq!(telemetry.retention_days, Some(15.0));
        Ok(())
    }

    #[test]
    fn the_telemetry_a_day_fits_up_to_four_fifths_of_the_profiles_tier() -> TestResult {
        let fit =
            |per_day: f64, busiest: Option<f64>| -> Result<CapacityPlanFit, chrono::ParseError> {
                Ok(telemetry_fit(
                    &plan_telemetry(&telemetry_at(per_day, 30, 15.0, busiest)?),
                    ScaleProfileName::Small,
                ))
            };
        assert_eq!(fit(5.0, None)?, CapacityPlanFit::Ok);
        assert_eq!(fit(6.0, None)?, CapacityPlanFit::Tight);
        assert_eq!(fit(5.0, Some(8.0))?, CapacityPlanFit::Tight);
        assert_eq!(fit(8.0, None)?, CapacityPlanFit::Over);
        // A day in the middle with nothing counted still counts.
        let mut ten = telemetry_at(10.0, 10, 15.0, None)?;
        ten.daily_gb.remove(1);
        assert_eq!(plan_telemetry(&ten).per_day_gb, 9.0);
        Ok(())
    }

    #[test]
    fn a_limit_near_its_line_asks_for_the_next_profile_but_a_disk_does_not() -> TestResult {
        let near = plan(&facts_of(
            telemetry_at(3.0, 30, 15.0, None)?,
            limits(|facts| {
                facts.postgres = Some(PostgresReading {
                    in_use: 85.0,
                    max: 100.0,
                })
            }),
            helm("small", Some(ScaleProfileName::Small), "50Gi", 1),
        )?);
        assert_eq!(
            row(&near, "postgres-connections").map(|row| row.fit),
            Some(CapacityPlanFit::Tight)
        );
        assert_eq!(near.recommended, Some(ScaleProfileName::Medium));
        assert_eq!(near.reason, CapacityPlanReason::Limits);
        // At 90%: over.
        let over = plan(&facts_of(
            telemetry_at(3.0, 30, 15.0, None)?,
            limits(|facts| {
                facts.postgres = Some(PostgresReading {
                    in_use: 95.0,
                    max: 100.0,
                })
            }),
            helm("small", Some(ScaleProfileName::Small), "50Gi", 1),
        )?);
        assert_eq!(
            row(&over, "postgres-connections").map(|row| row.fit),
            Some(CapacityPlanFit::Over)
        );
        // On the largest profile, nothing changes.
        let largest = plan(&facts_of(
            telemetry_at(200.0, 30, 15.0, None)?,
            limits(|facts| {
                facts.postgres = Some(PostgresReading {
                    in_use: 85.0,
                    max: 100.0,
                })
            }),
            helm("petabyte", Some(ScaleProfileName::Petabyte), "4Ti", 4),
        )?);
        assert_eq!(largest.recommended, Some(ScaleProfileName::Petabyte));
        assert_eq!(largest.reason, CapacityPlanReason::Fits);
        assert_eq!(largest.changes, Vec::new());
        // Nothing to measure is left out; PostgreSQL's disk asks for no profile.
        let none = plan(&facts_of(
            telemetry_at(3.0, 30, 15.0, None)?,
            limits(|facts| {
                facts.probes = Some(Vec::new());
                facts.has_global_probes = Some(false);
                facts.postgres_disk = Some(PostgresDiskReading {
                    total_bytes: Some(100.0 * GB),
                    used_bytes: Some(85.0 * GB),
                    source: None,
                });
            }),
            helm("small", Some(ScaleProfileName::Small), "50Gi", 1),
        )?);
        assert!(row(&none, "probe-backlog").is_none());
        assert_eq!(
            row(&none, "postgres-disk").map(|row| row.fit),
            Some(CapacityPlanFit::Tight)
        );
        assert_eq!(none.recommended, Some(ScaleProfileName::Small));
        assert_eq!(none.reason, CapacityPlanReason::Fits);
        assert_eq!(none.changes, Vec::new());
        Ok(())
    }

    #[test]
    fn the_charts_stock_defaults_and_a_chart_that_did_not_say() -> TestResult {
        let stock = plan(&facts_of(
            telemetry_at(2.0, 30, 15.0, None)?,
            limits(|_| {}),
            helm("", None, "25Gi", 1),
        )?);
        assert_eq!(stock.current, None);
        assert!(stock.is_current_known);
        assert_eq!(stock.recommended, Some(ScaleProfileName::Small));
        assert_eq!(stock.reason, CapacityPlanReason::StockDefaults);
        assert_eq!(
            stock.changes.first().map(|change| change.kind),
            Some(CapacityPlanChangeKind::HelmUpgrade)
        );
        // A chart that told nothing: the profile that fits, with placeholders.
        let unknown = plan(&facts_of(
            telemetry_at(20.0, 30, 15.0, None)?,
            limits(|_| {}),
            PlanInstall {
                kind: InstallKind::Kubernetes,
                helm: None,
                compose: None,
            },
        )?);
        assert!(!unknown.is_current_known);
        assert_eq!(unknown.telemetry_profile, ScaleProfileName::Medium);
        assert_eq!(unknown.reason, CapacityPlanReason::CurrentUnknown);
        let code = unknown
            .changes
            .first()
            .and_then(|change| change.code.clone())
            .unwrap_or_default();
        assert!(code.starts_with("helm upgrade <release> oneuptime/oneuptime --namespace <namespace> --version <chart-version>"), "{code}");
        // An external ClickHouse: its disk grows where it runs.
        let mut external = helm("small", Some(ScaleProfileName::Small), "", 1);
        if let Some(helm) = external.helm.as_mut() {
            helm.clickhouse_volume_setting = None;
            helm.clickhouse_volume_size = None;
        }
        let mut facts = facts_of(
            telemetry_at(20.0, 30, 15.0, None)?,
            limits(|_| {}),
            external,
        )?;
        facts.clickhouse_disks = Some(vec![ClickhouseDiskReading {
            host: "ch".to_string(),
            disk_name: "default".to_string(),
            used_bytes: 10.0 * GIB,
            total_bytes: 50.0 * GIB,
            forecast: None,
        }]);
        let grows = plan(&facts);
        assert_eq!(
            grows
                .changes
                .iter()
                .map(|change| change.kind)
                .collect::<Vec<_>>(),
            vec![
                CapacityPlanChangeKind::HelmUpgrade,
                CapacityPlanChangeKind::GrowDisk
            ]
        );
        assert!(grows.changes[1].is_external_clickhouse);
        // Past the largest profile's tier.
        let past = plan(&facts_of(
            telemetry_at(500.0, 30, 15.0, None)?,
            limits(|_| {}),
            helm("small", Some(ScaleProfileName::Small), "50Gi", 1),
        )?);
        assert!(past.is_past_largest);
        assert_eq!(past.recommended, Some(ScaleProfileName::Petabyte));
        Ok(())
    }

    #[test]
    fn docker_compose_moves_to_medium_with_config_env_lines_and_runs_kubernetes_only_past_it(
    ) -> TestResult {
        let compose = |facts: ComposeInstallFacts| PlanInstall {
            kind: InstallKind::DockerCompose,
            helm: None,
            compose: Some(facts),
        };
        let small = plan(&facts_of(
            telemetry_at(20.0, 30, 15.0, None)?,
            limits(|_| {}),
            compose(ComposeInstallFacts::default()),
        )?);
        assert_eq!(small.current, Some(ScaleProfileName::Small));
        assert_eq!(small.recommended, Some(ScaleProfileName::Medium));
        assert_eq!(
            small.changes,
            vec![PlanChange {
                then: Some("npm start".to_string()),
                ..PlanChange::of(
                    CapacityPlanChangeKind::ConfigEnv,
                    Some(
                        [
                            "COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml",
                            "COMPOSE_PROFILES=worker,critical-worker,telemetry-writer,pgbouncer",
                            "DISABLE_QUEUE_WORKERS=true",
                            "WORKER_REPLICAS=2",
                            "WORKER_QUEUES=-critical",
                            "CRITICAL_WORKER_REPLICAS=2",
                            "TELEMETRY_WRITER_URL=http://telemetry-writer:3002",
                            "TELEMETRY_WRITER_REPLICAS=2",
                            "DATABASE_HOST=pgbouncer",
                            "DATABASE_PORT=6432",
                        ]
                        .join("\n")
                    )
                )
            }]
        );
        let medium_facts = ComposeInstallFacts {
            compose_file: Some("docker-compose.yml:docker-compose.scale.yml".to_string()),
            compose_profiles: Some("worker,critical-worker,telemetry-writer,pgbouncer".to_string()),
            path_separator: None,
            has_scale_overlay: true,
            tiers_handed_work: ["worker", "critical-worker", "telemetry-writer", "pgbouncer"]
                .iter()
                .map(|tier| (*tier).to_string())
                .collect(),
        };
        assert_eq!(compose_profile(&medium_facts), ScaleProfileName::Medium);
        let past = plan(&facts_of(
            telemetry_at(60.0, 30, 15.0, None)?,
            limits(|_| {}),
            compose(medium_facts),
        )?);
        assert_eq!(past.recommended, Some(ScaleProfileName::Large));
        assert_eq!(
            past.changes.first().map(|change| change.kind),
            Some(CapacityPlanChangeKind::KubernetesOnly)
        );
        // How Docker Compose runs could not be told: the profile that fits,
        // and the lines of a stock install.
        let unknown = plan(&facts_of(
            telemetry_at(20.0, 30, 15.0, None)?,
            limits(|_| {}),
            PlanInstall {
                kind: InstallKind::DockerCompose,
                helm: None,
                compose: None,
            },
        )?);
        assert!(!unknown.is_current_known);
        assert_eq!(unknown.reason, CapacityPlanReason::CurrentUnknown);
        assert_eq!(unknown.recommended, Some(ScaleProfileName::Medium));
        assert_eq!(unknown.changes, small.changes);
        // The quickstart runs one size.
        let quickstart = plan(&facts_of(
            telemetry_at(20.0, 30, 15.0, None)?,
            limits(|_| {}),
            PlanInstall {
                kind: InstallKind::DockerComposeQuickstart,
                helm: None,
                compose: None,
            },
        )?);
        assert_eq!(
            quickstart.changes,
            vec![PlanChange::of(CapacityPlanChangeKind::Quickstart, None)]
        );
        Ok(())
    }

    #[test]
    fn a_docker_compose_server_says_how_npm_start_ran_it_and_its_plan_knows_its_profile(
    ) -> TestResult {
        // What docker-compose.base.yml and the scale overlay hand the app, with
        // config.env's lines for the overlay's tiers (#15298).
        let medium_env = EnvSource::from_pairs([
            ("INSTALLED_WITH", "docker-compose"),
            (
                "ONEUPTIME_COMPOSE_FILE",
                " docker-compose.yml:docker-compose.scale.yml ",
            ),
            (
                "ONEUPTIME_COMPOSE_PROFILES",
                "worker,critical-worker,telemetry-writer,pgbouncer",
            ),
            ("ONEUPTIME_COMPOSE_PATH_SEPARATOR", ""),
            ("ONEUPTIME_COMPOSE_SCALE_OVERLAY", "true"),
            ("DISABLE_QUEUE_WORKERS", "TRUE"),
            ("WORKER_QUEUES", "-critical"),
            ("TELEMETRY_WRITER_URL", "http://Telemetry-Writer:3002"),
            ("DATABASE_HOST", " PgBouncer "),
        ]);
        let install = PlanInstall::from_env(&medium_env);
        assert_eq!(install.kind, InstallKind::DockerCompose);
        assert_eq!(install.helm, None);
        let facts = install.compose.clone().ok_or("no compose facts")?;
        assert_eq!(
            facts,
            ComposeInstallFacts {
                compose_file: Some("docker-compose.yml:docker-compose.scale.yml".to_string()),
                compose_profiles: Some(
                    "worker,critical-worker,telemetry-writer,pgbouncer".to_string()
                ),
                path_separator: None,
                has_scale_overlay: true,
                tiers_handed_work: ["worker", "critical-worker", "telemetry-writer", "pgbouncer"]
                    .iter()
                    .map(|tier| (*tier).to_string())
                    .collect(),
            }
        );
        assert_eq!(compose_profile(&facts), ScaleProfileName::Medium);
        // The telemetry medium holds: medium runs, and nothing is to change.
        let medium = plan(&facts_of(
            telemetry_at(20.0, 30, 15.0, None)?,
            limits(|_| {}),
            install,
        )?);
        assert!(medium.is_current_known);
        assert_eq!(medium.current, Some(ScaleProfileName::Medium));
        assert_eq!(medium.recommended, Some(ScaleProfileName::Medium));
        assert_eq!(medium.changes, Vec::new());

        // The stock install: no overlay, so small, whatever config.env hands work to.
        let stock = PlanInstall::from_env(&EnvSource::from_pairs([
            ("INSTALLED_WITH", "docker-compose"),
            ("ONEUPTIME_COMPOSE_SCALE_OVERLAY", "false"),
            ("DISABLE_QUEUE_WORKERS", "true"),
        ]));
        let stock_facts = stock.compose.ok_or("no compose facts")?;
        assert_eq!(stock_facts.tiers_handed_work, vec!["worker".to_string()]);
        assert_eq!(compose_profile(&stock_facts), ScaleProfileName::Small);
        // The overlay with a tier left to the app: small too.
        let mut partly = facts.clone();
        partly
            .tiers_handed_work
            .retain(|tier| tier != "telemetry-writer");
        assert_eq!(compose_profile(&partly), ScaleProfileName::Small);
        // A telemetry writer elsewhere, or a host named otherwise, is no tier of the overlay's.
        for url in ["http://writers.internal:3002", "telemetry-writer:3002", ""] {
            let env = EnvSource::from_pairs([("TELEMETRY_WRITER_URL", url)]);
            assert_eq!(tiers_handed_work(&env), Vec::<String>::new(), "{url}");
        }
        // The quickstart, and Kubernetes, say nothing of Compose's files.
        for kind in [
            vec![
                ("INSTALLED_WITH", "docker-compose-quickstart"),
                ("ONEUPTIME_COMPOSE_SCALE_OVERLAY", "true"),
            ],
            vec![
                ("KUBERNETES_SERVICE_HOST", "10.0.0.1"),
                ("ONEUPTIME_COMPOSE_SCALE_OVERLAY", "true"),
            ],
        ] {
            assert_eq!(
                PlanInstall::from_env(&EnvSource::from_pairs(kind)).compose,
                None
            );
        }
        Ok(())
    }

    #[test]
    fn what_could_not_be_read_is_unknown_and_changes_nothing() -> TestResult {
        let mut facts = facts_of(
            telemetry_at(3.0, 30, 15.0, None)?,
            Vec::new(),
            helm("small", Some(ScaleProfileName::Small), "50Gi", 1),
        )?;
        facts.telemetry = None;
        facts.monitors = None;
        facts.probes = None;
        let plan = plan(&facts);
        assert_eq!(plan.recommended, None);
        assert_eq!(plan.reason, CapacityPlanReason::Unknown);
        assert_eq!(plan.disk, None);
        assert_eq!(plan.changes, Vec::new());
        assert_eq!(
            row(&plan, "telemetry").map(|row| row.fit),
            Some(CapacityPlanFit::Unknown)
        );
        assert_eq!(
            row(&plan, "clickhouse-disk").map(|row| row.fit),
            Some(CapacityPlanFit::Unknown)
        );
        Ok(())
    }

    #[test]
    fn the_plan_is_in_the_keys_the_page_parses() -> TestResult {
        let plan = plan(&facts_of(
            telemetry_at(20.0, 30, 15.0, None)?,
            limits(|_| {}),
            helm("small", Some(ScaleProfileName::Small), "50Gi", 1),
        )?);
        let json = serde_json::to_value(&plan)?;
        assert_eq!(json["checkedAt"], "2026-12-06T09:30:00.000Z");
        assert_eq!(json["install"]["kind"], "kubernetes");
        assert_eq!(
            json["install"]["helm"]["clickhouseVolumeSetting"],
            CLICKHOUSE_VOLUME_SETTING
        );
        assert_eq!(json["install"]["compose"], serde_json::Value::Null);
        assert_eq!(json["current"], "small");
        assert_eq!(json["isCurrentKnown"], true);
        assert_eq!(json["telemetryProfile"], "small");
        assert_eq!(json["measured"]["telemetry"]["startDay"], "2026-11-06");
        assert_eq!(json["measured"]["monitors"], 120);
        assert_eq!(
            json["measured"]["probes"],
            serde_json::json!({"total": 2, "connected": 2})
        );
        assert_eq!(json["disk"]["basis"], "formula");
        assert_eq!(json["disk"]["setTo"], "170Gi");
        assert_eq!(
            json["fits"][0],
            serde_json::json!({"resource": "telemetry", "fit": "over"})
        );
        assert_eq!(json["fits"][1]["resource"], "clickhouse-disk");
        assert_eq!(json["fits"][2]["limit"]["check"], "valkey-memory");
        assert_eq!(json["recommended"], "medium");
        assert_eq!(json["reason"], "telemetry");
        assert_eq!(json["isPastLargest"], false);
        assert_eq!(json["changes"][0]["kind"], "helm-upgrade");
        assert!(json["changes"][0].get("isForEitherInstall").is_none());
        Ok(())
    }

    #[test]
    fn the_days_a_plan_reads_are_the_last_30_complete_utc_days() -> TestResult {
        let (start, end) = plan_window(now()?);
        assert_eq!(
            start.to_rfc3339_opts(SecondsFormat::Secs, true),
            "2026-11-06T00:00:00Z"
        );
        assert_eq!(
            end.to_rfc3339_opts(SecondsFormat::Secs, true),
            "2026-12-06T00:00:00Z"
        );
        // Counted from the first day counted to the last; a day outside the window is not read.
        let at = |text: &str| DateTime::parse_from_rfc3339(text).map(|at| at.with_timezone(&Utc));
        let facts = telemetry_facts(
            (start, end),
            &[
                (at("2026-11-20T00:00:00Z")?, Some(2.0)),
                (at("2026-11-22T00:00:00Z")?, Some(4.0)),
                (at("2026-12-06T00:00:00Z")?, Some(100.0)),
                (at("2026-11-21T00:00:00Z")?, None),
            ],
            Some(90.0),
        );
        assert_eq!(
            (facts.start_day.as_str(), facts.end_day.as_str(), facts.days),
            ("2026-11-20", "2026-11-22", 3)
        );
        assert_eq!(
            facts.daily_gb,
            vec![
                ("2026-11-20".to_string(), 2.0),
                ("2026-11-22".to_string(), 4.0)
            ]
        );
        assert_eq!(facts.gb_days_on_disk, 90.0);
        // Nothing counted: the whole window.
        let none = telemetry_facts((start, end), &[], None);
        assert_eq!(
            (none.start_day.as_str(), none.end_day.as_str(), none.days),
            ("2026-11-06", "2026-12-05", 30)
        );
        Ok(())
    }

    #[test]
    fn the_critical_queues_left_to_critical_workers_are_read_from_worker_queues() {
        let left = |value: &str| {
            left_to_critical_workers(&EnvSource::from_pairs([("WORKER_QUEUES", value)]))
        };
        assert_eq!(left("all,-critical"), CRITICAL_WORKER_QUEUES.to_vec());
        assert_eq!(
            left("all, -MonitorIngest, -Telemetry"),
            vec!["MonitorIngest"]
        );
        assert_eq!(left("WorkerCritical"), Vec::<String>::new());
        assert_eq!(
            left_to_critical_workers(&EnvSource::new()),
            Vec::<String>::new()
        );
    }

    #[test]
    fn quantities_volumes_and_the_install_read_as_node_read_them() {
        assert_eq!(read_quantity_bytes(Some("50Gi")), Some(50.0 * GIB));
        assert_eq!(read_quantity_bytes(Some("200G")), Some(200.0 * GB));
        assert_eq!(read_quantity_bytes(Some("1.5Ti")), Some(1.5 * GIB * 1024.0));
        assert_eq!(read_quantity_bytes(Some("1024")), Some(1024.0));
        assert_eq!(read_quantity_bytes(Some("lots")), None);
        assert_eq!(read_quantity_bytes(None), None);
        assert_eq!(volume_size_for(100.0 * GIB, Some(50.0 * GIB)), "110Gi");
        assert_eq!(volume_size_for(1000.0 * GIB, None), "1100Gi");
        let env = EnvSource::from_pairs([
            ("KUBERNETES_SERVICE_HOST", "10.0.0.1"),
            ("ONEUPTIME_SCALE_PROFILE", "Medium"),
            ("ONEUPTIME_SCALE", "auto"),
            (
                "ONEUPTIME_CLICKHOUSE_VOLUME_SETTING",
                CLICKHOUSE_VOLUME_SETTING,
            ),
            ("ONEUPTIME_CLICKHOUSE_VOLUME_SIZE", "200Gi"),
            ("ONEUPTIME_CLICKHOUSE_SHARDS", "2"),
            ("ONEUPTIME_HELM_CHART_VERSION", "9.1.0"),
            ("HELM_RELEASE_NAME", "oneuptime"),
            ("POD_NAMESPACE", "Not A Name"),
        ]);
        let install = PlanInstall::from_env(&env);
        assert_eq!(install.kind, InstallKind::Kubernetes);
        let helm = install.helm.unwrap_or_else(|| HelmInstall {
            scale: String::new(),
            profile: None,
            release: None,
            namespace: None,
            chart_version: None,
            clickhouse_volume_setting: None,
            clickhouse_volume_size: None,
            clickhouse_shards: 0,
        });
        assert_eq!(helm.profile, Some(ScaleProfileName::Medium));
        assert_eq!(helm.scale, "auto");
        assert_eq!(helm.release.as_deref(), Some("oneuptime"));
        assert_eq!(helm.namespace, None);
        assert_eq!(helm.chart_version.as_deref(), Some("9.1.0"));
        assert_eq!(helm.clickhouse_volume_size.as_deref(), Some("200Gi"));
        assert_eq!(helm.clickhouse_shards, 2);
        // The chart told nothing: none.
        assert_eq!(
            HelmInstall::from_env(&EnvSource::from_pairs([("KUBERNETES_SERVICE_HOST", "x")])),
            None
        );
        // How Docker Compose runs is read (#15298): told nothing, a stock
        // install, which runs small.
        let compose = PlanInstall::from_env(&EnvSource::from_pairs([(
            "INSTALLED_WITH",
            "docker-compose",
        )]));
        assert_eq!(compose.kind, InstallKind::DockerCompose);
        assert_eq!(compose.compose, Some(ComposeInstallFacts::default()));
        assert_eq!(
            compose.compose.as_ref().map(compose_profile),
            Some(ScaleProfileName::Small)
        );
    }
}
