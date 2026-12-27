//! What telemetry usage counts and bills, as Node's
//! `Types/Telemetry/TelemetryUsage`, `TelemetryBillingExclusions`,
//! `ExceptionSource`, `TELEMETRY_BILLING_EXCLUDED_METRIC_NAMES` and
//! `TelemetryMeteredPlan` say it: the products, the telemetry tables each one
//! reads, the rows none of them counts (the ingest's own list, which its
//! budgets go by too), and what a GB of each costs where billing is on.

pub use ou_telemetry::billable::{
    is_billing_excluded_entity_type, SESSION_REPLAY_BUDGET_METRIC_NAMES,
    TELEMETRY_BILLING_EXCLUDED_ENTITY_TYPES, TELEMETRY_BILLING_EXCLUDED_METRIC_NAMES,
    TELEMETRY_INGESTION_BUDGET_METRIC_NAMES, TELEMETRY_USAGE_METRIC_NAMES,
};
/// The attribute an exception row says where it was found under, and the source the logs
/// ingest writes in it: the ingest's own, so what it writes and what is billed cannot disagree.
pub use ou_telemetry::billable::{EXCEPTION_SOURCE_ATTRIBUTE, EXCEPTION_SOURCE_LOG};
use ou_telemetry::service_resolution::TelemetryPillar;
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

    /// The type of telemetry it is in the retention settings. None for session
    /// replay, which its application says the days of.
    pub fn pillar(self) -> Option<TelemetryPillar> {
        match self {
            Self::Logs => Some(TelemetryPillar::Logs),
            Self::Metrics => Some(TelemetryPillar::Metrics),
            Self::Traces => Some(TelemetryPillar::Traces),
            Self::Profiles => Some(TelemetryPillar::Profiles),
            Self::SecurityEvents => Some(TelemetryPillar::SecurityEvents),
            Self::SessionReplay => None,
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

/// How long a row is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct KeptFor {
    /// The days, as it was stamped when it arrived.
    pub days: i64,
    /// Whether OneUptime keeps it by a rule of its own, whatever the project has set: an exception
    /// as long as the log or span it was found in, and see [`is_kept_by_own_rule`].
    pub by_own_rule: bool,
}

/// How long somebody has set the telemetry of one product to be kept that a service or resource
/// sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SetRetention {
    /// Its general days: its own, or else its project's.
    pub general_in_days: i64,
    /// The most days that any of it is set to be kept, by a setting for the type of telemetry, a
    /// severity or a status.
    pub longest_in_days: i64,
}

/// The days telemetry is billed for: the days it is kept.
///
/// What a setting for its type, its severity or its status keeps shorter than the rest costs less,
/// and what one keeps longer costs more (#17989). But nobody pays for days that nobody has set:
/// what OneUptime keeps longer by a rule of its own is billed for the general days, and nothing for
/// more than the longest days that are set.
pub fn billed_days(kept: KeptFor, set: SetRetention) -> i64 {
    let most = if kept.by_own_rule {
        set.general_in_days
    } else {
        set.general_in_days.max(set.longest_in_days)
    };
    kept.days.min(most)
}

/// Whether the telemetry of a resource of `primary_entity_type` is kept by a rule of OneUptime's
/// own: what a probe reads of a network device is kept as long as the readings of monitors.
pub fn is_kept_by_own_rule(primary_entity_type: Option<&str>) -> bool {
    primary_entity_type == Some("NetworkDevice")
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
    fn telemetry_is_billed_for_the_days_it_is_kept_and_for_none_that_nobody_has_set() {
        let set = SetRetention {
            general_in_days: 30,
            longest_in_days: 90,
        };
        let billed = |days, by_own_rule, set| billed_days(KeptFor { days, by_own_rule }, set);
        assert_eq!(billed(14, false, set), 14);
        assert_eq!(billed(30, false, set), 30);
        assert_eq!(billed(60, false, set), 60);
        assert_eq!(billed(90, false, set), 90);
        assert_eq!(billed(400, false, set), 90);
        // All of the type is set to be kept shorter than the rest.
        let shorter = SetRetention {
            general_in_days: 30,
            longest_in_days: 14,
        };
        assert_eq!(billed(14, false, shorter), 14);
        assert_eq!(billed(60, false, shorter), 30);
        // By a rule of OneUptime's own.
        assert_eq!(billed(7, true, set), 7);
        assert_eq!(billed(90, true, set), 30);
        assert!(is_kept_by_own_rule(Some("NetworkDevice")));
        assert!(!is_kept_by_own_rule(Some("Host")));
        assert!(!is_kept_by_own_rule(None));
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
        for product in UsageProduct::ALL {
            assert_eq!(product.to_string(), product.as_str());
        }
    }
}
