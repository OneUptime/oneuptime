//! What telemetry usage counts and bills, as Node's
//! `Types/Telemetry/TelemetryUsage`, `TelemetryBillingExclusions`,
//! `ExceptionSource`, `TELEMETRY_BILLING_EXCLUDED_METRIC_NAMES` and
//! `TelemetryMeteredPlan` say it: the products, the telemetry tables each one
//! reads, the rows none of them counts, and what a GB of each costs where
//! billing is on.

use std::fmt;

/// A product usage is counted for (`TELEMETRY_USAGE_PRODUCT_TYPES`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum UsageProduct {
    /// `Logs`: log records, and the exceptions found in them.
    Logs,
    /// `Metrics`.
    Metrics,
    /// `Traces`: spans, and the exceptions found in them.
    Traces,
    /// `Profiles`: profiles and their samples.
    Profiles,
    /// `Session Replay`: the recordings of finalized sessions.
    SessionReplay,
    /// `Security Events`.
    SecurityEvents,
}

impl UsageProduct {
    /// Every product, in the order usage is counted
    /// (`TELEMETRY_USAGE_PRODUCT_TYPES`).
    pub const ALL: [Self; 6] = [
        Self::Logs,
        Self::Metrics,
        Self::Traces,
        Self::Profiles,
        Self::SessionReplay,
        Self::SecurityEvents,
    ];

    /// Its `productType`, as a usage row stores it (`ProductType`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Logs => "Logs",
            Self::Metrics => "Metrics",
            Self::Traces => "Traces",
            Self::Profiles => "Profiles",
            Self::SessionReplay => "Session Replay",
            Self::SecurityEvents => "Security Events",
        }
    }

    /// The product a stored `productType` names, or none.
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|product| product.as_str() == value)
    }

    /// Whether it bills the exceptions found in it: Traces and Logs
    /// (`isExceptionBillingProductType`).
    pub fn bills_exceptions(self) -> bool {
        matches!(self, Self::Traces | Self::Logs)
    }

    /// The exception rows it bills, as its scans read them
    /// (`getBilledExceptionsFilter`): Logs the ones found in logs, Traces
    /// every other one - found in spans, or written with no source, as every
    /// row was before exceptions were found in logs - so each row is billed by
    /// one of them. None for a product that bills no exceptions.
    pub fn billed_exceptions(self) -> Option<AttributeFilter> {
        match self {
            Self::Logs => Some(AttributeFilter {
                key: EXCEPTION_SOURCE_ATTRIBUTE,
                value: EXCEPTION_SOURCE_LOG,
                is_equal: true,
            }),
            Self::Traces => Some(AttributeFilter {
                key: EXCEPTION_SOURCE_ATTRIBUTE,
                value: EXCEPTION_SOURCE_LOG,
                is_equal: false,
            }),
            _ => None,
        }
    }

    /// What a row of `data_ingested_in_gb` kept `retention_in_days` costs,
    /// in USD, where billing is on: the product's price for everything the
    /// row is billed for (`TelemetryMeteredPlan.getTotalCostInUSD`).
    pub fn cost_in_usd(self, data_ingested_in_gb: f64, retention_in_days: i64) -> f64 {
        let (unit_cost_in_usd, minimum_billable_retention_in_days) = match self {
            Self::SessionReplay => (
                SESSION_REPLAY_PRICE_IN_USD_PER_GB / TELEMETRY_PRICE_RETENTION_IN_DAYS,
                0,
            ),
            _ => (
                TELEMETRY_PRICE_IN_USD_PER_GB / TELEMETRY_PRICE_RETENTION_IN_DAYS,
                TELEMETRY_MINIMUM_BILLABLE_RETENTION_IN_DAYS,
            ),
        };
        let billable_retention_in_days = retention_in_days.max(minimum_billable_retention_in_days);
        data_ingested_in_gb * billable_retention_in_days as f64 * unit_cost_in_usd
    }
}

impl fmt::Display for UsageProduct {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// What a GB of telemetry costs, kept for the retention below
/// (`TELEMETRY_PRICE_IN_USD_PER_GB`).
pub const TELEMETRY_PRICE_IN_USD_PER_GB: f64 = 0.1;

/// What a GB of session replay costs, kept for the retention below
/// (`SESSION_REPLAY_PRICE_IN_USD_PER_GB`).
pub const SESSION_REPLAY_PRICE_IN_USD_PER_GB: f64 = 2.0;

/// The retention the per-GB prices are quoted for
/// (`TELEMETRY_PRICE_RETENTION_IN_DAYS`).
pub const TELEMETRY_PRICE_RETENTION_IN_DAYS: f64 = 15.0;

/// The fewest days telemetry but session replay is billed for, however
/// briefly it is kept (`TELEMETRY_MINIMUM_BILLABLE_RETENTION_IN_DAYS`).
pub const TELEMETRY_MINIMUM_BILLABLE_RETENTION_IN_DAYS: i64 = 7;

/// The attribute an exception row says where it was found under
/// (`EXCEPTION_SOURCE_ATTRIBUTE`).
pub const EXCEPTION_SOURCE_ATTRIBUTE: &str = "exception.source";

/// An exception found in a log (`ExceptionSource.Log`).
pub const EXCEPTION_SOURCE_LOG: &str = "log";

/// The rows a scan reads by one attribute (`TelemetryUsageAttributeFilter`):
/// those whose `attributes` hold `value` under `key` (`is_equal`), or every
/// other row. A row without the key reads it as `''`, never equal to a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AttributeFilter {
    /// The attribute.
    pub key: &'static str,
    /// Its value.
    pub value: &'static str,
    /// The rows that hold it, or every other one.
    pub is_equal: bool,
}

/// The resource types whose telemetry is never billed as ingested volume
/// (`TELEMETRY_BILLING_EXCLUDED_ENTITY_TYPES`): a monitor's readings are
/// billed as active monitoring, and alert, incident, SLO, Data Observability
/// and device management readings are OneUptime's own.
pub const TELEMETRY_BILLING_EXCLUDED_ENTITY_TYPES: &[&str] = &[
    "Monitor",
    "Alert",
    "Incident",
    "ServiceLevelObjective",
    "DataStore",
    "DataPipeline",
    "DataProduct",
    "DataReconciliation",
    "DataBiConnection",
    "DeviceManagementConnection",
];

/// Whether a resource of `primary_entity_type` is never billed: a row of no
/// type is a real Service's, and always is
/// (`isTelemetryBillingExcludedEntityType`).
pub fn is_billing_excluded_entity_type(primary_entity_type: Option<&str>) -> bool {
    primary_entity_type
        .filter(|kind| !kind.is_empty())
        .is_some_and(|kind| TELEMETRY_BILLING_EXCLUDED_ENTITY_TYPES.contains(&kind))
}

/// The session replay budget series (`SessionReplayBudgetMetricType`).
pub const SESSION_REPLAY_BUDGET_METRIC_NAMES: [&str; 4] = [
    "oneuptime.rum.session.replay.budget.project.daily.used.bytes",
    "oneuptime.rum.session.replay.budget.project.daily.used.percent",
    "oneuptime.rum.session.replay.budget.application.monthly.used.bytes",
    "oneuptime.rum.session.replay.budget.application.monthly.used.percent",
];

/// The telemetry ingestion budget series (`TelemetryIngestionBudgetMetricType`).
pub const TELEMETRY_INGESTION_BUDGET_METRIC_NAMES: [&str; 4] = [
    "oneuptime.telemetry.budget.used.bytes",
    "oneuptime.telemetry.budget.used.percent",
    "oneuptime.telemetry.budget.dropped.bytes",
    "oneuptime.telemetry.budget.throttled.requests",
];

/// The telemetry usage series (`TelemetryUsageMetricType`).
pub const TELEMETRY_USAGE_METRIC_NAMES: [&str; 1] = ["oneuptime.telemetry.usage.bytes"];

/// The metric names whose rows are never billed (`TELEMETRY_BILLING_EXCLUDED_METRIC_NAMES`):
/// the budget and usage series OneUptime posts about a project, the product
/// analytics counts, the Kubernetes costs and the VMware swap rates worked
/// out from what a project already sent, and the count of sessions that hit
/// each replay signal. Only OneUptime can write a name of them, so no
/// customer telemetry is kept for free under one.
pub const TELEMETRY_BILLING_EXCLUDED_METRIC_NAMES: &[&str] = &[
    SESSION_REPLAY_BUDGET_METRIC_NAMES[0],
    SESSION_REPLAY_BUDGET_METRIC_NAMES[1],
    SESSION_REPLAY_BUDGET_METRIC_NAMES[2],
    SESSION_REPLAY_BUDGET_METRIC_NAMES[3],
    TELEMETRY_INGESTION_BUDGET_METRIC_NAMES[0],
    TELEMETRY_INGESTION_BUDGET_METRIC_NAMES[1],
    TELEMETRY_INGESTION_BUDGET_METRIC_NAMES[2],
    TELEMETRY_INGESTION_BUDGET_METRIC_NAMES[3],
    TELEMETRY_USAGE_METRIC_NAMES[0],
    "oneuptime.rum.product.events",
    "oneuptime.rum.product.sessions",
    "oneuptime.rum.product.page.views",
    "oneuptime.kubernetes.cost.total",
    "oneuptime.kubernetes.cost.idle",
    "oneuptime.kubernetes.cost.workload",
    "oneuptime.kubernetes.cost.efficiency",
    "oneuptime.vmware.vm.memory.swap_out.rate",
    "oneuptime.vmware.vm.memory.swap_in.rate",
    "oneuptime.vmware.resource_pool.memory.swap_out.rate",
    "oneuptime.vmware.resource_pool.memory.swap_in.rate",
    "oneuptime.rum.session.replay.signal.sessions",
];

/// A telemetry table a product reads, and the column that times its rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UsageTable {
    /// The table, as ClickHouse names it.
    pub table: &'static str,
    /// The column a row's time is in.
    pub timestamp_column: &'static str,
}

/// Log records (`LogService`, `time`).
pub const LOG_TABLE: UsageTable = UsageTable {
    table: "LogItemV3",
    timestamp_column: "time",
};

/// Spans (`SpanService`, `startTime`).
pub const SPAN_TABLE: UsageTable = UsageTable {
    table: "SpanItemV3",
    timestamp_column: "startTime",
};

/// Metric points (`MetricService`, `time`).
pub const METRIC_TABLE: UsageTable = UsageTable {
    table: "MetricItemV3",
    timestamp_column: "time",
};

/// Exception occurrences (`ExceptionInstanceService`, `time`).
pub const EXCEPTION_TABLE: UsageTable = UsageTable {
    table: "ExceptionItemV3",
    timestamp_column: "time",
};

/// Security events (`SecurityEventService`, `time`).
pub const SECURITY_EVENT_TABLE: UsageTable = UsageTable {
    table: "SecurityEventItemV1",
    timestamp_column: "time",
};

/// Session headers (`RumSessionService`, `startTime`).
pub const RUM_SESSION_TABLE: UsageTable = UsageTable {
    table: "RumSessionV1",
    timestamp_column: "startTime",
};

/// Profiles (`ProfileService`, `startTime`).
pub const PROFILE_TABLE: UsageTable = UsageTable {
    table: "ProfileItemV3",
    timestamp_column: "startTime",
};

/// Profile samples (`ProfileSampleService`, `time`).
pub const PROFILE_SAMPLE_TABLE: UsageTable = UsageTable {
    table: "ProfileSampleItemV3",
    timestamp_column: "time",
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn products_are_named_and_ordered_as_node_counts_them() {
        let names: Vec<&str> = UsageProduct::ALL.iter().map(|p| p.as_str()).collect();
        assert_eq!(
            names,
            [
                "Logs",
                "Metrics",
                "Traces",
                "Profiles",
                "Session Replay",
                "Security Events"
            ]
        );
        assert_eq!(
            UsageProduct::parse("Session Replay"),
            Some(UsageProduct::SessionReplay)
        );
        assert_eq!(UsageProduct::parse("Exceptions"), None);
        assert!(UsageProduct::Traces.bills_exceptions());
        assert!(UsageProduct::Logs.bills_exceptions());
        assert!(!UsageProduct::Metrics.bills_exceptions());
    }

    #[test]
    fn each_exception_row_is_billed_by_one_product() {
        let logs = UsageProduct::Logs.billed_exceptions();
        let traces = UsageProduct::Traces.billed_exceptions();
        assert_eq!(
            logs.map(|f| (f.key, f.value, f.is_equal)),
            Some(("exception.source", "log", true))
        );
        assert_eq!(
            traces.map(|f| (f.key, f.value, f.is_equal)),
            Some(("exception.source", "log", false))
        );
        assert_eq!(UsageProduct::Profiles.billed_exceptions(), None);
    }

    #[test]
    fn a_row_costs_its_product_price_for_its_retention() {
        // 0.10 per GB for 15 days, never under 7 days.
        let cost = UsageProduct::Logs.cost_in_usd(3.0, 30);
        assert!((cost - 0.6).abs() < 1e-12, "{cost}");
        let short = UsageProduct::Traces.cost_in_usd(1.5, 1);
        assert!((short - 0.07).abs() < 1e-12, "{short}");
        // Session replay: 2.00 per GB for 15 days, kept as briefly as a day.
        let replay = UsageProduct::SessionReplay.cost_in_usd(1.5, 1);
        assert!((replay - 0.2).abs() < 1e-12, "{replay}");
    }

    #[test]
    fn oneuptimes_own_resources_and_metrics_are_never_billed() {
        assert!(is_billing_excluded_entity_type(Some("Monitor")));
        assert!(is_billing_excluded_entity_type(Some(
            "DeviceManagementConnection"
        )));
        assert!(!is_billing_excluded_entity_type(Some("OpenTelemetry")));
        assert!(!is_billing_excluded_entity_type(Some("")));
        assert!(!is_billing_excluded_entity_type(None));
        assert_eq!(TELEMETRY_BILLING_EXCLUDED_METRIC_NAMES.len(), 21);
        assert!(
            TELEMETRY_BILLING_EXCLUDED_METRIC_NAMES.contains(&"oneuptime.telemetry.usage.bytes")
        );
    }
}
