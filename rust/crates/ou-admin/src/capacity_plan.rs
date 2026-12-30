//! The capacity plan of OneUptime Health > Capacity (#12915, #14868).
//!
//! From what every edition already measures - the telemetry of the last 30
//! complete UTC days, counted by the daily metering job in
//! `TelemetryUsageBilling`; the capacity checks, as Capacity reads them
//! (`instance_capacity_read`); the telemetry refused now; the monitors with
//! active monitoring and the probes; and how the server was installed - the
//! plan says whether the scale profile that runs still fits, each resource's
//! fit, ClickHouse's disk and what it settles at, and the changes to make,
//! ready to copy: a `helm upgrade` or the `config.env` lines.
//!
//! A server moves up only when something on it is short (#13095): a capacity
//! check near its limit, or telemetry refused because ClickHouse stores it
//! more slowly than it comes in. The telemetry a day each profile is the
//! starting tier for says where to start, not what the profile takes, so it
//! picks a profile only where none was chosen, or which one runs is not known.
//!
//! Each part is read on its own, so one that cannot be read is Unknown in
//! the plan and the others still count.
//!
//! `tests/fixtures/capacity_plans.json` holds the answers: this module's tests
//! compare them with the plan, the page's tests word and draw them, and
//! `Tests/Ops/CapacityPlan.test.js` holds the profiles, the commands and the
//! lines in them to the chart, both sizing pages and Docker Compose.

use chrono::{DateTime, Duration, SecondsFormat, TimeZone, Utc};
use ou_config::setup::InstallKind;
use ou_config::EnvSource;
use serde::Serialize;
use sqlx::PgPool;

use crate::instance_capacity::{
    is_critical, CapacityCheck, CapacityResult, CapacityState, ClickhouseDiskReading, ForecastBasis,
};
use crate::instance_capacity_read::{
    read_capacity_facts, read_near_limit_before, within, CapacitySources,
};
use crate::telemetry_refusals::TelemetryIngestRefusalsFleet;

// ============================================================================
// The scale profiles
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
    /// Every profile, smallest first.
    const ALL: [Self; 4] = [Self::Small, Self::Medium, Self::Large, Self::Petabyte];

    /// Its value, as the chart's `scale` takes it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Small => "small",
            Self::Medium => "medium",
            Self::Large => "large",
            Self::Petabyte => "petabyte",
        }
    }

    /// The profile a value names, in any case.
    fn read(value: &str) -> Option<Self> {
        let value = value.trim().to_lowercase();
        Self::ALL
            .into_iter()
            .find(|profile| profile.as_str() == value)
    }

    /// One up; none past the largest.
    const fn next(self) -> Option<Self> {
        match self {
            Self::Small => Some(Self::Medium),
            Self::Medium => Some(Self::Large),
            Self::Large => Some(Self::Petabyte),
            Self::Petabyte => None,
        }
    }

    /// The telemetry a day it is the starting tier for, in GB: where to
    /// start, not what it takes.
    const fn telemetry_up_to_gb_per_day(self) -> f64 {
        match self {
            Self::Small => 7.0,
            Self::Medium => 30.0,
            Self::Large => 100.0,
            Self::Petabyte => 400.0,
        }
    }

    /// The tiers Docker Compose runs it with, beside the app: none for small,
    /// none at all - Kubernetes only - past medium.
    fn compose_tiers(self) -> Option<&'static [ComposeTier]> {
        match self {
            Self::Small => Some(&[]),
            Self::Medium => Some(&MEDIUM_COMPOSE_TIERS),
            Self::Large | Self::Petabyte => None,
        }
    }

    /// The starting tier for the telemetry a day; none past the largest.
    fn for_telemetry(gb_per_day: f64) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|profile| gb_per_day <= profile.telemetry_up_to_gb_per_day())
    }
}

/// A tier Docker Compose runs a profile with: its service, the config.env
/// setting that sets its replicas, and the replicas the profile gives it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ComposeTier {
    service: &'static str,
    replicas_setting: Option<&'static str>,
    replicas: Option<u32>,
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

/// How telemetry is stored, as the sizing pages work it out: compressed three
/// to one, kept 15 days unless a project says otherwise, on a disk 1.3 times
/// what it settles at.
const TELEMETRY_COMPRESSION: f64 = 3.0;
const TELEMETRY_RETENTION_DAYS: f64 = 15.0;
const TELEMETRY_HEADROOM: f64 = 1.3;

// ============================================================================
// The changes
// ============================================================================

const HELM_CHART_REFERENCE: &str = "oneuptime/oneuptime";
const RELEASE_PLACEHOLDER: &str = "<release>";
const NAMESPACE_PLACEHOLDER: &str = "<namespace>";
const CHART_VERSION_PLACEHOLDER: &str = "<chart-version>";

/// The chart's value that sizes ClickHouse's volume, and the Altinity operator's.
const CLICKHOUSE_VOLUME_SETTING: &str = "clickhouse.persistence.size";
const ALTINITY_CLICKHOUSE_VOLUME_SETTING: &str = "clickhouseOperator.altinity.persistence.size";

const BASE_COMPOSE_FILE: &str = "docker-compose.yml";
const SCALE_OVERLAY_FILE: &str = "docker-compose.scale.yml";
const LOW_RAM_OVERLAY_FILE: &str = "docker-compose.low-ram.yml";
const OVERRIDE_FILES: [&str; 4] = [
    "compose.override.yml",
    "compose.override.yaml",
    "docker-compose.override.yml",
    "docker-compose.override.yaml",
];

/// What starts a Docker Compose server again.
const COMPOSE_START_COMMAND: &str = "npm start";

/// The settings that hand a tier its work.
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
#[cfg_attr(test, derive(serde::Deserialize))]
#[serde(rename_all = "camelCase")]
pub struct ComposeInstallFacts {
    pub compose_file: Option<String>,
    pub compose_profiles: Option<String>,
    pub path_separator: Option<String>,
    pub has_scale_overlay: bool,
    pub tiers_handed_work: Vec<String>,
}

/// The share of a volume its file system leaves to data.
const VOLUME_FILE_SYSTEM_SHARE: f64 = 0.97;

const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

/// A Kubernetes quantity's bytes: `50Gi`, `1Ti`, `200G`, `1073741824`; none
/// for anything else.
fn read_quantity_bytes(quantity: Option<&str>) -> Option<f64> {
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
/// `above_bytes`, the size it has, as a volume cannot shrink: in steps of
/// 10 Gi, and of 100 Gi from 1000 Gi.
fn volume_size_for(bytes: f64, above_bytes: Option<f64>) -> String {
    let wanted = (bytes / VOLUME_FILE_SYSTEM_SHARE)
        .max(above_bytes.unwrap_or(0.0) + 1.0)
        .max(1.0);
    let gib = (wanted / GIB).ceil();
    let step = if gib >= 1000.0 { 100.0 } else { 10.0 };
    format!("{}Gi", (gib / step).ceil() * step)
}

/// A `helm upgrade` to a profile and a ClickHouse volume, ready to copy: the
/// release keeps its values and the chart version it runs, and a placeholder
/// stands for what the server could not tell. None when it changes nothing.
fn helm_upgrade_command(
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

/// The `config.env` lines that run a Docker Compose server as `profile`, only
/// what changes; none - Kubernetes only - past medium. The low-RAM overlay
/// goes out, as its limits are for a server of 4 to 8 GB. The files and
/// profiles config.env names stay, but for an override, which `npm start` adds
/// by itself. A tier config.env hands work to already keeps its replicas.
fn compose_lines(compose: &ComposeInstallFacts, profile: ScaleProfileName) -> Option<Vec<String>> {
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
// The plan
// ============================================================================

/// The days of telemetry the plan reads: complete UTC days, today left out.
const CAPACITY_PLAN_WINDOW_DAYS: i64 = 30;
/// ClickHouse's volume holds half again what its disk settles at.
const CAPACITY_PLAN_DISK_ROOM: f64 = 1.5;
/// Telemetry is tight from four fifths of what the profile is the starting
/// tier for.
const CAPACITY_PLAN_TELEMETRY_TIGHT_SHARE: f64 = 0.8;
/// A usage count's GB, in bytes: the metering job counts 1024^3.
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
    /// What a day takes on the disk and how long it stays, from its partitions.
    Partitions,
    /// The sizing pages' formula, from the telemetry counted and its retention.
    Formula,
}

/// Why the plan names the profile it names (`CapacityPlanReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum CapacityPlanReason {
    /// Something on this server is short, and the next profile gives it room.
    Limits,
    /// Something is short on the largest profile: its own setting gives it room.
    LargestShort,
    /// The Helm chart runs no profile: its stock defaults, not sized for production.
    StockDefaults,
    /// The profile that runs fits: nothing on this server is short.
    Fits,
    /// Which profile runs could not be told: the telemetry's tier is named.
    CurrentUnknown,
    /// The telemetry could not be read, so no profile is named.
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

/// The telemetry the server counted.
#[derive(Debug, Clone, PartialEq)]
struct TelemetryFacts {
    start_day: String,
    end_day: String,
    days: i64,
    /// Each day's GB before compression, all projects together.
    daily_gb: Vec<(String, f64)>,
    /// What stays on disk, in GB days.
    gb_days_on_disk: f64,
}

/// What the plan is made from.
#[derive(Debug, Clone, PartialEq)]
struct PlanFacts {
    now: DateTime<Utc>,
    telemetry: Option<TelemetryFacts>,
    /// Whether a process refuses telemetry now for its buffer on disk, which
    /// fills while ClickHouse stores less than comes in.
    is_buffer_refusing: bool,
    /// Those read, with their forecasts.
    clickhouse_disks: Vec<ClickhouseDiskReading>,
    limits: Vec<CapacityResult>,
    monitors: Option<i64>,
    probes: Option<ProbeCounts>,
    install: PlanInstall,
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
#[serde(rename_all = "camelCase")]
pub struct PlanMeasured {
    pub telemetry: Option<PlanTelemetry>,
    /// Whether telemetry is refused now because it comes in faster than
    /// ClickHouse stores it.
    pub is_telemetry_refused: bool,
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

/// What the telemetry counted comes to.
fn plan_telemetry(facts: &TelemetryFacts) -> PlanTelemetry {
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
/// than 1.3 times is over: too small.
fn disk_fit(steady_state_bytes: f64, total_bytes: Option<f64>) -> CapacityPlanFit {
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

/// What a disk settles at, where its partitions say.
fn settles_at(disk: &ClickhouseDiskReading) -> Option<f64> {
    disk.forecast
        .as_ref()
        .filter(|forecast| forecast.basis == Some(ForecastBasis::Partitions))
        .and_then(|forecast| forecast.settles_at.flatten())
        .filter(|settles_at| settles_at.is_finite())
}

/// ClickHouse's disk: what its fullest disk settles at and what it holds. From
/// the partitions where they say, of the disk whose settling comes nearest its
/// size; else by the sizing pages' formula, from the telemetry counted and its
/// retention, spread over the shards. None when neither can be told.
fn plan_disk(
    telemetry: Option<&TelemetryFacts>,
    disks: &[ClickhouseDiskReading],
    helm: Option<&HelmInstall>,
) -> Option<PlanDisk> {
    let sized = || {
        disks
            .iter()
            .filter(|disk| disk.total_bytes.is_finite() && disk.total_bytes > 0.0)
    };
    let share = |(settles_at, total): &(f64, f64)| settles_at / total;
    let by_partitions = sized()
        .filter_map(|disk| Some((settles_at(disk)?, disk.total_bytes)))
        .max_by(|one, other| share(one).total_cmp(&share(other)));
    let (steady_state_bytes, total_bytes, basis) = match by_partitions {
        Some((settles_at, total)) => (settles_at, Some(total), SteadyStateBasis::Partitions),
        None => {
            let telemetry = telemetry?;
            let shards = f64::from(helm.map_or(1, |helm| helm.clickhouse_shards).max(1));
            let settles_at = telemetry.gb_days_on_disk.max(0.0) / telemetry.days.max(1) as f64
                * USAGE_GB_IN_BYTES
                / TELEMETRY_COMPRESSION
                / shards;
            // The smallest disk read; else the volume the chart sets.
            let total = sized()
                .map(|disk| disk.total_bytes)
                .reduce(f64::min)
                .or_else(|| read_quantity_bytes(helm?.clickhouse_volume_size.as_deref()));
            (settles_at, total, SteadyStateBasis::Formula)
        }
    };
    let needed_bytes = steady_state_bytes * CAPACITY_PLAN_DISK_ROOM;
    let fit = disk_fit(steady_state_bytes, total_bytes);
    Some(PlanDisk {
        steady_state_bytes,
        basis,
        total_bytes,
        needed_bytes,
        set_to: matches!(fit, CapacityPlanFit::Tight | CapacityPlanFit::Over)
            .then(|| volume_size_for(needed_bytes, total_bytes)),
    })
}

/// How the telemetry a day fits a profile: over while telemetry is refused;
/// tight from four fifths of what the profile is the starting tier for, or once
/// its busiest day was past it. Being past the tier alone is never over.
fn telemetry_fit(
    telemetry: Option<&PlanTelemetry>,
    profile: ScaleProfileName,
    is_refused: bool,
) -> CapacityPlanFit {
    let up_to = profile.telemetry_up_to_gb_per_day();
    match telemetry {
        _ if is_refused => CapacityPlanFit::Over,
        None => CapacityPlanFit::Unknown,
        Some(telemetry)
            if telemetry.per_day_gb > up_to * CAPACITY_PLAN_TELEMETRY_TIGHT_SHARE
                || telemetry.busiest_day_gb > up_to =>
        {
            CapacityPlanFit::Tight
        }
        Some(_) => CapacityPlanFit::Ok,
    }
}

/// A capacity check's result as a fit: near its limit is tight, at its
/// critical point over.
fn limit_fit(result: &CapacityResult) -> CapacityPlanFit {
    match result.state {
        CapacityState::Healthy => CapacityPlanFit::Ok,
        CapacityState::NearLimit if is_critical(result) => CapacityPlanFit::Over,
        CapacityState::NearLimit => CapacityPlanFit::Tight,
        CapacityState::Unknown => CapacityPlanFit::Unknown,
    }
}

/// Whether a capacity check is tight or over that one more profile gives room.
/// Neither disk is among them: a profile sizes a new volume only, so the volume
/// grows instead.
fn is_limit_short(limits: &[CapacityResult]) -> bool {
    limits.iter().any(|limit| {
        !matches!(
            limit.check,
            CapacityCheck::ClickhouseDisk | CapacityCheck::PostgresDisk
        ) && matches!(
            limit_fit(limit),
            CapacityPlanFit::Tight | CapacityPlanFit::Over
        )
    })
}

/// How each resource fits: the telemetry, ClickHouse's disk, then each
/// capacity check that applies.
fn plan_fits(
    limits: &[CapacityResult],
    telemetry: CapacityPlanFit,
    disk: Option<&PlanDisk>,
) -> Vec<PlanFitRow> {
    let (disk_checks, others): (Vec<&CapacityResult>, Vec<&CapacityResult>) = limits
        .iter()
        .filter(|limit| !limit.is_not_applicable)
        .partition(|limit| limit.check == CapacityCheck::ClickhouseDisk);
    // The check says how full the disk is, where what it settles at cannot be told.
    let disk_check = disk_checks.first().filter(|_| disk.is_none()).copied();
    let mut fits = vec![
        PlanFitRow {
            resource: TELEMETRY,
            fit: telemetry,
            limit: None,
        },
        PlanFitRow {
            resource: CapacityCheck::ClickhouseDisk.as_str(),
            fit: match disk {
                Some(disk) => disk_fit(disk.steady_state_bytes, disk.total_bytes),
                None => disk_check.map_or(CapacityPlanFit::Unknown, limit_fit),
            },
            limit: disk_check.cloned(),
        },
    ];
    fits.extend(others.into_iter().map(|limit| PlanFitRow {
        resource: limit.check.as_str(),
        fit: limit_fit(limit),
        limit: Some(limit.clone()),
    }));
    fits
}

/// The profile that fits, and why. Where the profile that runs is known, only
/// what is short on this server asks for the next one. The telemetry's tier
/// picks where none was chosen, or which one runs is not known.
fn recommendation(
    current: Option<ScaleProfileName>,
    is_current_known: bool,
    by_telemetry: Option<ScaleProfileName>,
    is_short: bool,
) -> (Option<ScaleProfileName>, CapacityPlanReason) {
    match (current, by_telemetry) {
        (Some(current), _) if is_short => match current.next() {
            Some(next) => (Some(next), CapacityPlanReason::Limits),
            None => (Some(current), CapacityPlanReason::LargestShort),
        },
        (Some(current), Some(_)) => (Some(current), CapacityPlanReason::Fits),
        (None, Some(tier)) if is_current_known => (Some(tier), CapacityPlanReason::StockDefaults),
        (None, Some(tier)) => (Some(tier), CapacityPlanReason::CurrentUnknown),
        (_, None) => (None, CapacityPlanReason::Unknown),
    }
}

/// The profile a Docker Compose server runs: medium with the scale overlay and
/// the tiers that set it apart handed their work; small otherwise.
fn compose_profile(compose: &ComposeInstallFacts) -> ScaleProfileName {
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

/// The changes, ready to copy: a profile to move to, and ClickHouse's volume
/// where it should grow. Empty when nothing changes.
fn plan_changes(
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

/// The plan, from what the server read.
fn plan(facts: &PlanFacts) -> CapacityPlan {
    let install = &facts.install;
    let helm = install.helm.as_ref();
    let telemetry = facts.telemetry.as_ref().map(plan_telemetry);

    // What runs now: the chart's profile, or the tiers Compose runs.
    let (current, is_current_known) = match install.kind {
        InstallKind::Kubernetes => (helm.and_then(|helm| helm.profile), helm.is_some()),
        InstallKind::DockerCompose => {
            let compose = install.compose.as_ref();
            let profile = compose.map_or(ScaleProfileName::Small, compose_profile);
            (Some(profile), true)
        }
        InstallKind::DockerComposeQuickstart => (Some(ScaleProfileName::Small), true),
        InstallKind::Unknown => (None, false),
    };
    // The starting tier for the telemetry a day; petabyte past the largest.
    let by_telemetry = telemetry.as_ref().map(|telemetry| {
        ScaleProfileName::for_telemetry(telemetry.per_day_gb).unwrap_or(ScaleProfileName::Petabyte)
    });
    let telemetry_profile = current
        .or(by_telemetry.filter(|_| !is_current_known))
        .unwrap_or(ScaleProfileName::Small);
    // Refused while ClickHouse answers and its disk has room: it stores less
    // than comes in, which a bigger profile mends. A ClickHouse that is down,
    // or a disk that fills, is mended itself.
    let is_telemetry_refused = facts.is_buffer_refusing
        && facts.limits.iter().any(|limit| {
            limit.check == CapacityCheck::ClickhouseDisk && limit.state == CapacityState::Healthy
        });
    let (recommended, reason) = recommendation(
        current,
        is_current_known,
        by_telemetry,
        is_telemetry_refused || is_limit_short(&facts.limits),
    );
    let disk = plan_disk(facts.telemetry.as_ref(), &facts.clickhouse_disks, helm);
    CapacityPlan {
        checked_at: facts.now.to_rfc3339_opts(SecondsFormat::Millis, true),
        install: install.clone(),
        current,
        is_current_known,
        telemetry_profile,
        fits: plan_fits(
            &facts.limits,
            telemetry_fit(telemetry.as_ref(), telemetry_profile, is_telemetry_refused),
            disk.as_ref(),
        ),
        recommended,
        reason,
        // A server that runs the largest and keeps up needs nothing more.
        is_past_largest: recommended == Some(ScaleProfileName::Petabyte)
            && reason != CapacityPlanReason::Fits
            && telemetry.as_ref().is_some_and(|telemetry| {
                ScaleProfileName::for_telemetry(telemetry.per_day_gb).is_none()
            }),
        changes: plan_changes(
            install,
            recommended.filter(|_| recommended != current),
            disk.as_ref(),
        ),
        measured: PlanMeasured {
            telemetry,
            is_telemetry_refused,
            monitors: facts.monitors,
            probes: facts.probes,
        },
        disk,
    }
}

// ============================================================================
// Reading
// ============================================================================

/// The last 30 complete UTC days before `now`: today is still being sent, so
/// it is never counted yet.
fn plan_window(now: DateTime<Utc>) -> (DateTime<Utc>, DateTime<Utc>) {
    let end = now
        .date_naive()
        .and_hms_opt(0, 0, 0)
        .map_or(now, |midnight| Utc.from_utc_datetime(&midnight));
    (end - Duration::days(CAPACITY_PLAN_WINDOW_DAYS), end)
}

/// A UTC day as YYYY-MM-DD.
fn plan_day(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d").to_string()
}

/// The day's usage counts, all projects together.
const DAILY_USAGE_SQL: &str = r#"SELECT "createdAt" AS "at", SUM("dataIngestedInGB")::float8 AS "gb"
FROM "TelemetryUsageBilling"
WHERE "deletedAt" IS NULL AND "createdAt" >= $1 AND "createdAt" < $2
GROUP BY "createdAt""#;

/// What stays on disk, in GB days: each resource's GB of each signal, times
/// the days it is now kept plus the day being written.
const ON_DISK_SQL: &str = r#"SELECT COALESCE(SUM("gb" * ("retention" + 1)), 0)::float8 AS "gbDays"
FROM (
  SELECT SUM("dataIngestedInGB") AS "gb",
    COALESCE((ARRAY_AGG("retainTelemetryDataForDays" ORDER BY "createdAt" DESC))[1], $3) AS "retention"
  FROM "TelemetryUsageBilling"
  WHERE "deletedAt" IS NULL AND "createdAt" >= $1 AND "createdAt" < $2
  GROUP BY "projectId", "productType", "primaryEntityId"
) AS "resources""#;

/// The probes, and those connected.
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

/// The telemetry facts from the two reads: the days are from the first counted
/// to the last, so a server younger than the window does not count as days of
/// nothing.
fn telemetry_facts(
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

/// The telemetry counted in `window`; none when the counts could not be read.
async fn read_plan_telemetry(
    pool: &PgPool,
    window: (DateTime<Utc>, DateTime<Utc>),
) -> Option<TelemetryFacts> {
    let (daily, on_disk) = tokio::join!(
        within(
            "the telemetry counted each day",
            sqlx::query_as::<_, (DateTime<Utc>, Option<f64>)>(DAILY_USAGE_SQL)
                .bind(window.0)
                .bind(window.1)
                .fetch_all(pool),
        ),
        within(
            "how long the telemetry counted is kept",
            sqlx::query_scalar::<_, Option<f64>>(ON_DISK_SQL)
                .bind(window.0)
                .bind(window.1)
                .bind(TELEMETRY_RETENTION_DAYS as i32)
                .fetch_one(pool),
        ),
    );
    Some(telemetry_facts(window, &daily?, on_disk?))
}

/// The monitors with active monitoring, and the probes; none when they could
/// not be counted.
async fn read_plan_counts(pool: &PgPool) -> Option<(i64, ProbeCounts)> {
    let (monitors, probes) = tokio::join!(
        within(
            "the monitors",
            sqlx::query_scalar::<_, i64>(ENABLED_MONITORS_SQL).fetch_one(pool),
        ),
        within(
            "the probes",
            sqlx::query_as::<_, (i64, i64)>(PROBE_COUNTS_SQL).fetch_one(pool),
        ),
    );
    let (total, connected) = probes?;
    Some((monitors?, ProbeCounts { total, connected }))
}

/// Whether a process refuses telemetry now for its buffer on disk. Not when
/// that cannot be read: only what is known to be short asks for a bigger profile.
async fn read_is_buffer_refusing(refusals: &TelemetryIngestRefusalsFleet) -> bool {
    within("the telemetry that is refused", refusals.read_snapshots())
        .await
        .is_some_and(|processes| {
            processes
                .iter()
                .any(|process| process.write.is_refusing_for_wal())
        })
}

/// The plan, from what this server measures now, and what its processes
/// refuse of the telemetry sent to it.
pub async fn read_capacity_plan(
    sources: &CapacitySources<'_>,
    refusals: Option<&TelemetryIngestRefusalsFleet>,
    install: &PlanInstall,
) -> CapacityPlan {
    let now = Utc::now();
    let window = plan_window(now);
    let pool = sources.pool;
    let (telemetry, counts, is_buffer_refusing, facts, before) = tokio::join!(
        async { read_plan_telemetry(pool?, window).await },
        async { read_plan_counts(pool?).await },
        async {
            match refusals {
                Some(refusals) => read_is_buffer_refusing(refusals).await,
                None => false,
            }
        },
        read_capacity_facts(sources, now),
        async { read_near_limit_before(pool?).await },
    );
    let limits = crate::instance_capacity::evaluate(&facts, &before.unwrap_or_default());
    plan(&PlanFacts {
        now,
        telemetry,
        is_buffer_refusing,
        clickhouse_disks: facts
            .clickhouse_disks
            .map(|disks| disks.readings)
            .unwrap_or_default(),
        limits,
        monitors: counts.map(|(monitors, _)| monitors),
        probes: counts.map(|(_, probes)| probes),
        install: install.clone(),
    })
}

// ============================================================================
// How the server was installed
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
mod tests;
