//! The databases Data Observability collects, and the engine each is read
//! with (Node's `DATA_OBSERVABILITY_KINDS` and `getCollectorEngineOfKind`, of
//! `DataObservabilityEngines.ts`).
//!
//! Every database Data Security samples - PostgreSQL, MySQL and MariaDB, SQL
//! Server - and the warehouses it does not: Amazon Redshift, Snowflake,
//! Google BigQuery, ClickHouse, Databricks, Amazon Athena, Oracle, MongoDB and
//! Microsoft Dataverse. A search cluster has no tables to watch.

/// The `DataStore.kind`s Data Observability collects (`DATA_OBSERVABILITY_KINDS`).
pub const DATA_OBSERVABILITY_KINDS: [&str; 12] = [
    "PostgreSQL",
    "MySQL",
    "SQL Server",
    "AWS Redshift Cluster",
    "Snowflake",
    "Google BigQuery Dataset",
    "ClickHouse",
    "Databricks",
    "Amazon Athena",
    "Oracle",
    "MongoDB",
    "Microsoft Dataverse",
];

/// The object stores whose watched paths Data Observability follows (`OBJECT_STORE_KINDS`).
pub const OBJECT_STORE_KINDS: [&str; 3] = [
    "AWS S3 Bucket",
    "Google Cloud Storage Bucket",
    "Azure Storage Account",
];

/// The stores OneUptime declares by itself for a project's security (`DECLARED_DATA_STORE_KINDS`).
pub const DECLARED_DATA_STORE_KINDS: [&str; 4] = [
    "Security Events",
    "Network Flows",
    "Security Address Vault",
    "Security User Vault",
];

/// `getCollectorEngineOfKind`: the engine a store of `kind` is read with,
/// none for a kind Data Observability does not collect.
pub fn collector_engine_of_kind(kind: Option<&str>) -> Option<&'static str> {
    match kind? {
        "AWS Redshift Cluster" => Some("redshift"),
        "Snowflake" => Some("snowflake"),
        "Google BigQuery Dataset" => Some("bigquery"),
        "ClickHouse" => Some("clickhouse"),
        "Databricks" => Some("databricks"),
        "Amazon Athena" => Some("athena"),
        "Oracle" => Some("oracle"),
        "MongoDB" => Some("mongodb"),
        "Microsoft Dataverse" => Some("dataverse"),
        // `getDatabaseEngineOfKind`: the databases a probe samples.
        "PostgreSQL" => Some("postgresql"),
        "MySQL" => Some("mysql"),
        "SQL Server" => Some("sqlserver"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_collected_has_an_engine_and_no_other_does() {
        for kind in DATA_OBSERVABILITY_KINDS {
            assert!(collector_engine_of_kind(Some(kind)).is_some(), "{kind}");
        }
        assert_eq!(collector_engine_of_kind(Some("Elasticsearch")), None);
        assert_eq!(collector_engine_of_kind(Some("AWS S3 Bucket")), None);
        assert_eq!(collector_engine_of_kind(None), None);
        assert_eq!(
            collector_engine_of_kind(Some("SQL Server")),
            Some("sqlserver")
        );
    }
}
