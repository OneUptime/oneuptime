//! Node's `ContainerStatsPercentUnit` (`Common/Utils/Metrics/ContainerStatsPercentUnit.ts`):
//! the container stats receivers that send a percent under the unit `"1"`.
//!
//! The OpenTelemetry collector's docker_stats and podman_stats receivers send
//! these metrics as a percent (0 to 100) but declare `"1"`, which OneUptime
//! reads as a 0-1 fraction. Ingest records the unit their numbers are in,
//! `"%"`, and the metric catalog keeps a `"%"` one of them set when another
//! producer of the same name declares `"1"`.

/// The docker_stats receiver's instrumentation scope.
pub const DOCKER_STATS_RECEIVER_SCOPE_NAME: &str =
    "github.com/open-telemetry/opentelemetry-collector-contrib/receiver/dockerstatsreceiver";
/// The podman_stats receiver's instrumentation scope.
pub const PODMAN_STATS_RECEIVER_SCOPE_NAME: &str =
    "github.com/open-telemetry/opentelemetry-collector-contrib/receiver/podmanreceiver";
const LEGACY_DOCKER_STATS_RECEIVER_SCOPE_NAME: &str = "otelcol/dockerstatsreceiver";
const LEGACY_PODMAN_STATS_RECEIVER_SCOPE_NAME: &str = "otelcol/podmanreceiver";

/// docker_stats' CPU percent.
pub const CONTAINER_CPU_UTILIZATION_METRIC: &str = "container.cpu.utilization";
/// Both receivers' memory percent.
pub const CONTAINER_MEMORY_PERCENT_METRIC: &str = "container.memory.percent";
/// podman_stats' CPU percent.
pub const CONTAINER_CPU_PERCENT_METRIC: &str = "container.cpu.percent";

const DOCKER_STATS_PERCENT_METRICS: &[&str] = &[
    CONTAINER_CPU_UTILIZATION_METRIC,
    CONTAINER_MEMORY_PERCENT_METRIC,
];
const PODMAN_STATS_PERCENT_METRICS: &[&str] = &[
    CONTAINER_CPU_PERCENT_METRIC,
    CONTAINER_MEMORY_PERCENT_METRIC,
];

/// Every metric name above, each once: whatever producer sends one of them, a
/// stored `"%"` for it was set by a container stats receiver
/// (`CONTAINER_STATS_PERCENT_METRIC_NAMES`).
pub const CONTAINER_STATS_PERCENT_METRIC_NAMES: &[&str] = &[
    CONTAINER_CPU_UTILIZATION_METRIC,
    CONTAINER_MEMORY_PERCENT_METRIC,
    CONTAINER_CPU_PERCENT_METRIC,
];

use crate::pipelines::trim_js;

const PERCENT_UNIT: &str = "%";
const FRACTION_UNIT: &str = "1";

/// The unit a metric's values are in, given the unit its producer declared:
/// `"%"` for a container stats receiver's percent declared `"1"`, the declared
/// unit for everything else (`getStoredUnit`).
pub fn stored_unit<'a>(
    scope_name: Option<&str>,
    metric_name: &str,
    declared_unit: Option<&'a str>,
) -> Option<&'a str> {
    if is_percent_declared_as_fraction(scope_name, metric_name, declared_unit) {
        Some(PERCENT_UNIT)
    } else {
        declared_unit
    }
}

/// Whether this metric is one of a container stats receiver's percents, sent
/// with the fraction unit `"1"` (`isPercentDeclaredAsFraction`).
pub fn is_percent_declared_as_fraction(
    scope_name: Option<&str>,
    metric_name: &str,
    declared_unit: Option<&str>,
) -> bool {
    if trim_js(declared_unit.unwrap_or_default()) != FRACTION_UNIT {
        return false;
    }
    let percent_metrics = match trim_js(scope_name.unwrap_or_default()) {
        DOCKER_STATS_RECEIVER_SCOPE_NAME | LEGACY_DOCKER_STATS_RECEIVER_SCOPE_NAME => {
            DOCKER_STATS_PERCENT_METRICS
        }
        PODMAN_STATS_RECEIVER_SCOPE_NAME | LEGACY_PODMAN_STATS_RECEIVER_SCOPE_NAME => {
            PODMAN_STATS_PERCENT_METRICS
        }
        _ => return false,
    };
    percent_metrics.contains(&trim_js(metric_name).to_lowercase().as_str())
}

/// Whether the metric catalog keeps a stored `"%"` when a batch declares `"1"`
/// for the same metric name (`keepsStoredPercentUnit`).
pub fn keeps_stored_percent_unit(
    metric_name: &str,
    stored_unit: Option<&str>,
    incoming_unit: Option<&str>,
) -> bool {
    CONTAINER_STATS_PERCENT_METRIC_NAMES.contains(&trim_js(metric_name).to_lowercase().as_str())
        && trim_js(stored_unit.unwrap_or_default()) == PERCENT_UNIT
        && trim_js(incoming_unit.unwrap_or_default()) == FRACTION_UNIT
}
