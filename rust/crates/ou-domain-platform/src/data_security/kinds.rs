//! Every kind of place Data Security treats as a data store, what identifies one in a project,
//! and which environment it serves (Node's `Types/DataSecurity/DataStoreKind.ts`,
//! `DataStoreKey.ts` and `DataStoreEnvironment.ts`, and
//! `Server/Utils/DataSecurity/DataStoreSources.ts`, at `9d77202ce4e`).
//!
//! Cloud buckets, databases and warehouses; databases teams run themselves; the telemetry a
//! project sends OneUptime, which holds whatever its code writes into it; and the records
//! OneUptime itself keeps for a project's security, which it declares, knowing what they hold
//! by design: those are never scanned, and no check applies to them.

use crate::text_start::strip_prefix_ascii_case;
use ou_database_agent::js::{js_trim, utf16_prefix};
use serde_json::{Map, Value};

/// Where a store lives.
pub mod provider {
    /// Amazon Web Services.
    pub const AWS: &str = "aws";
    /// Microsoft Azure.
    pub const AZURE: &str = "azure";
    /// Google Cloud.
    pub const GCP: &str = "gcp";
    /// A team's own machines.
    pub const SELF_MANAGED: &str = "self-managed";
    /// OneUptime.
    pub const ONEUPTIME: &str = "oneuptime";
}

/// What family of store a kind belongs to.
pub mod family {
    /// Buckets and storage accounts.
    pub const OBJECT_STORAGE: &str = "Object storage";
    /// Databases.
    pub const DATABASE: &str = "Database";
    /// Data warehouses.
    pub const WAREHOUSE: &str = "Warehouse";
    /// Search clusters.
    pub const SEARCH: &str = "Search";
    /// Caches.
    pub const CACHE: &str = "Cache";
    /// File systems.
    pub const FILE_SYSTEM: &str = "File system";
    /// Snapshots.
    pub const SNAPSHOT: &str = "Snapshot";
    /// A service's telemetry.
    pub const TELEMETRY: &str = "Telemetry";
    /// What OneUptime keeps for a project's network and information security.
    pub const SECURITY_RECORDS: &str = "Security records";
}

/// The kinds, as `DataStore.kind` holds them.
pub mod kind {
    /// An S3 bucket.
    pub const AWS_S3_BUCKET: &str = "AWS S3 Bucket";
    /// An RDS instance.
    pub const AWS_RDS_INSTANCE: &str = "AWS RDS Instance";
    /// An Aurora cluster.
    pub const AWS_RDS_CLUSTER: &str = "AWS Aurora Cluster";
    /// An RDS snapshot.
    pub const AWS_RDS_SNAPSHOT: &str = "AWS RDS Snapshot";
    /// A DynamoDB table.
    pub const AWS_DYNAMODB_TABLE: &str = "AWS DynamoDB Table";
    /// A Redshift cluster.
    pub const AWS_REDSHIFT_CLUSTER: &str = "AWS Redshift Cluster";
    /// A DocumentDB cluster.
    pub const AWS_DOCUMENTDB_CLUSTER: &str = "AWS DocumentDB Cluster";
    /// An OpenSearch domain.
    pub const AWS_OPENSEARCH_DOMAIN: &str = "AWS OpenSearch Domain";
    /// An ElastiCache cluster.
    pub const AWS_ELASTICACHE_CLUSTER: &str = "AWS ElastiCache Cluster";
    /// An EFS file system.
    pub const AWS_EFS_FILE_SYSTEM: &str = "AWS EFS File System";
    /// A storage account.
    pub const AZURE_STORAGE_ACCOUNT: &str = "Azure Storage Account";
    /// An Azure SQL database.
    pub const AZURE_SQL_DATABASE: &str = "Azure SQL Database";
    /// A Cosmos DB account.
    pub const AZURE_COSMOSDB_ACCOUNT: &str = "Azure Cosmos DB Account";
    /// An Azure PostgreSQL server.
    pub const AZURE_POSTGRESQL_SERVER: &str = "Azure PostgreSQL Server";
    /// An Azure MySQL server.
    pub const AZURE_MYSQL_SERVER: &str = "Azure MySQL Server";
    /// A Cloud Storage bucket.
    pub const GCP_STORAGE_BUCKET: &str = "Google Cloud Storage Bucket";
    /// A Cloud SQL instance.
    pub const GCP_CLOUDSQL_INSTANCE: &str = "Google Cloud SQL Instance";
    /// A BigQuery dataset.
    pub const GCP_BIGQUERY_DATASET: &str = "Google BigQuery Dataset";
    /// A Firestore database.
    pub const GCP_FIRESTORE_DATABASE: &str = "Google Firestore Database";
    /// A Spanner instance.
    pub const GCP_SPANNER_INSTANCE: &str = "Google Spanner Instance";
    /// A Bigtable instance.
    pub const GCP_BIGTABLE_INSTANCE: &str = "Google Bigtable Instance";
    /// PostgreSQL.
    pub const POSTGRESQL: &str = "PostgreSQL";
    /// MySQL or MariaDB.
    pub const MYSQL: &str = "MySQL";
    /// MongoDB.
    pub const MONGODB: &str = "MongoDB";
    /// SQL Server.
    pub const SQL_SERVER: &str = "SQL Server";
    /// Oracle.
    pub const ORACLE: &str = "Oracle";
    /// Redis.
    pub const REDIS: &str = "Redis";
    /// Elasticsearch.
    pub const ELASTICSEARCH: &str = "Elasticsearch";
    /// An OpenSearch cluster a team runs itself.
    pub const OPENSEARCH: &str = "OpenSearch";
    /// Snowflake.
    pub const SNOWFLAKE: &str = "Snowflake";
    /// ClickHouse.
    pub const CLICKHOUSE: &str = "ClickHouse";
    /// Databricks.
    pub const DATABRICKS: &str = "Databricks";
    /// Athena.
    pub const AWS_ATHENA: &str = "Amazon Athena";
    /// Microsoft Dataverse.
    pub const DATAVERSE: &str = "Microsoft Dataverse";
    /// A service's logs.
    pub const TELEMETRY_LOGS: &str = "Logs";
    /// A service's traces.
    pub const TELEMETRY_TRACES: &str = "Traces";
    /// A service's exceptions.
    pub const TELEMETRY_EXCEPTIONS: &str = "Exceptions";
    /// An application's session replays.
    pub const TELEMETRY_SESSION_REPLAYS: &str = "Session Replays";
    /// A service's AI conversations.
    pub const TELEMETRY_AI_CONVERSATIONS: &str = "AI Conversations";
    /// A service's metrics.
    pub const TELEMETRY_METRICS: &str = "Metrics";
    /// Security Events' events.
    pub const SECURITY_EVENTS: &str = "Security Events";
    /// The network flows a project's devices report.
    pub const NETWORK_FLOWS: &str = "Network Flows";
    /// The vault hashed addresses are kept in.
    pub const SECURITY_ADDRESS_VAULT: &str = "Security Address Vault";
    /// The vault hashed users are kept in.
    pub const SECURITY_USER_VAULT: &str = "Security User Vault";
}

/// What is known of a kind of store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DataStoreKindInfo {
    /// The kind.
    pub kind: &'static str,
    /// Where it lives.
    pub provider: &'static str,
    /// Its family.
    pub family: &'static str,
    /// The cloud inventory type a store of this kind is discovered from.
    pub cloud_resource_type: Option<&'static str>,
    /// Whether Data Security can read samples of its content.
    pub content_scannable: bool,
    /// Whether OneUptime declares it, rather than finding it.
    pub is_declared: bool,
}

const fn cloud(
    kind: &'static str,
    provider: &'static str,
    family: &'static str,
    cloud_resource_type: &'static str,
    content_scannable: bool,
) -> DataStoreKindInfo {
    DataStoreKindInfo {
        kind,
        provider,
        family,
        cloud_resource_type: Some(cloud_resource_type),
        content_scannable,
        is_declared: false,
    }
}

const fn own(
    kind: &'static str,
    family: &'static str,
    content_scannable: bool,
) -> DataStoreKindInfo {
    DataStoreKindInfo {
        kind,
        provider: provider::SELF_MANAGED,
        family,
        cloud_resource_type: None,
        content_scannable,
        is_declared: false,
    }
}

const fn telemetry(kind: &'static str) -> DataStoreKindInfo {
    DataStoreKindInfo {
        kind,
        provider: provider::ONEUPTIME,
        family: family::TELEMETRY,
        cloud_resource_type: None,
        content_scannable: true,
        is_declared: false,
    }
}

const fn declared(kind: &'static str) -> DataStoreKindInfo {
    DataStoreKindInfo {
        kind,
        provider: provider::ONEUPTIME,
        family: family::SECURITY_RECORDS,
        cloud_resource_type: None,
        content_scannable: false,
        is_declared: true,
    }
}

/// `DATA_STORE_KINDS`.
pub const DATA_STORE_KINDS: &[DataStoreKindInfo] = &[
    cloud(
        kind::AWS_S3_BUCKET,
        provider::AWS,
        family::OBJECT_STORAGE,
        "AWS::S3::Bucket",
        true,
    ),
    cloud(
        kind::AWS_RDS_INSTANCE,
        provider::AWS,
        family::DATABASE,
        "AWS::RDS::DBInstance",
        false,
    ),
    cloud(
        kind::AWS_RDS_CLUSTER,
        provider::AWS,
        family::DATABASE,
        "AWS::RDS::DBCluster",
        false,
    ),
    cloud(
        kind::AWS_RDS_SNAPSHOT,
        provider::AWS,
        family::SNAPSHOT,
        "AWS::RDS::DBSnapshot",
        false,
    ),
    cloud(
        kind::AWS_DYNAMODB_TABLE,
        provider::AWS,
        family::DATABASE,
        "AWS::DynamoDB::Table",
        false,
    ),
    cloud(
        kind::AWS_REDSHIFT_CLUSTER,
        provider::AWS,
        family::WAREHOUSE,
        "AWS::Redshift::Cluster",
        false,
    ),
    cloud(
        kind::AWS_DOCUMENTDB_CLUSTER,
        provider::AWS,
        family::DATABASE,
        "AWS::DocDB::DBCluster",
        false,
    ),
    cloud(
        kind::AWS_OPENSEARCH_DOMAIN,
        provider::AWS,
        family::SEARCH,
        "AWS::OpenSearchService::Domain",
        false,
    ),
    cloud(
        kind::AWS_ELASTICACHE_CLUSTER,
        provider::AWS,
        family::CACHE,
        "AWS::ElastiCache::ReplicationGroup",
        false,
    ),
    cloud(
        kind::AWS_EFS_FILE_SYSTEM,
        provider::AWS,
        family::FILE_SYSTEM,
        "AWS::EFS::FileSystem",
        false,
    ),
    cloud(
        kind::AZURE_STORAGE_ACCOUNT,
        provider::AZURE,
        family::OBJECT_STORAGE,
        "Microsoft.Storage/storageAccounts",
        true,
    ),
    cloud(
        kind::AZURE_SQL_DATABASE,
        provider::AZURE,
        family::DATABASE,
        "Microsoft.Sql/servers/databases",
        false,
    ),
    cloud(
        kind::AZURE_COSMOSDB_ACCOUNT,
        provider::AZURE,
        family::DATABASE,
        "Microsoft.DocumentDB/databaseAccounts",
        false,
    ),
    cloud(
        kind::AZURE_POSTGRESQL_SERVER,
        provider::AZURE,
        family::DATABASE,
        "Microsoft.DBforPostgreSQL/flexibleServers",
        false,
    ),
    cloud(
        kind::AZURE_MYSQL_SERVER,
        provider::AZURE,
        family::DATABASE,
        "Microsoft.DBforMySQL/flexibleServers",
        false,
    ),
    cloud(
        kind::GCP_STORAGE_BUCKET,
        provider::GCP,
        family::OBJECT_STORAGE,
        "gcs_bucket",
        true,
    ),
    cloud(
        kind::GCP_CLOUDSQL_INSTANCE,
        provider::GCP,
        family::DATABASE,
        "cloudsql_database",
        false,
    ),
    cloud(
        kind::GCP_BIGQUERY_DATASET,
        provider::GCP,
        family::WAREHOUSE,
        "bigquery_dataset",
        true,
    ),
    cloud(
        kind::GCP_FIRESTORE_DATABASE,
        provider::GCP,
        family::DATABASE,
        "firestore_instance",
        false,
    ),
    cloud(
        kind::GCP_SPANNER_INSTANCE,
        provider::GCP,
        family::DATABASE,
        "spanner_instance",
        false,
    ),
    cloud(
        kind::GCP_BIGTABLE_INSTANCE,
        provider::GCP,
        family::DATABASE,
        "bigtable_table",
        false,
    ),
    own(kind::POSTGRESQL, family::DATABASE, true),
    own(kind::MYSQL, family::DATABASE, true),
    own(kind::MONGODB, family::DATABASE, false),
    own(kind::SQL_SERVER, family::DATABASE, true),
    own(kind::ORACLE, family::DATABASE, false),
    own(kind::REDIS, family::CACHE, false),
    own(kind::ELASTICSEARCH, family::SEARCH, true),
    own(kind::OPENSEARCH, family::SEARCH, true),
    own(kind::SNOWFLAKE, family::WAREHOUSE, false),
    own(kind::CLICKHOUSE, family::WAREHOUSE, false),
    own(kind::DATABRICKS, family::WAREHOUSE, false),
    cloud(
        kind::AWS_ATHENA,
        provider::AWS,
        family::WAREHOUSE,
        "AWS::Glue::Database",
        false,
    ),
    own(kind::DATAVERSE, family::DATABASE, false),
    telemetry(kind::TELEMETRY_LOGS),
    telemetry(kind::TELEMETRY_TRACES),
    telemetry(kind::TELEMETRY_EXCEPTIONS),
    telemetry(kind::TELEMETRY_SESSION_REPLAYS),
    telemetry(kind::TELEMETRY_AI_CONVERSATIONS),
    telemetry(kind::TELEMETRY_METRICS),
    declared(kind::SECURITY_EVENTS),
    declared(kind::NETWORK_FLOWS),
    declared(kind::SECURITY_ADDRESS_VAULT),
    declared(kind::SECURITY_USER_VAULT),
];

/// `getDataStoreKindInfo`.
pub fn kind_info(value: &str) -> Option<&'static DataStoreKindInfo> {
    DATA_STORE_KINDS.iter().find(|info| info.kind == value)
}

/// `getDataStoreKindForCloudResourceType`: the kind a cloud inventory row of this type becomes.
pub fn kind_for_cloud_resource_type(cloud_resource_type: &str) -> Option<&'static str> {
    DATA_STORE_KINDS
        .iter()
        .find(|info| info.cloud_resource_type == Some(cloud_resource_type))
        .map(|info| info.kind)
}

/// `isDeclaredDataStoreKind`.
pub fn is_declared_kind(value: &str) -> bool {
    kind_info(value).is_some_and(|info| info.is_declared)
}

/// `TELEMETRY_DATA_STORE_KINDS`.
pub const TELEMETRY_KINDS: [&str; 6] = [
    kind::TELEMETRY_LOGS,
    kind::TELEMETRY_TRACES,
    kind::TELEMETRY_EXCEPTIONS,
    kind::TELEMETRY_SESSION_REPLAYS,
    kind::TELEMETRY_AI_CONVERSATIONS,
    kind::TELEMETRY_METRICS,
];

/// `DECLARED_DATA_STORE_KINDS`.
pub const DECLARED_KINDS: [&str; 4] = [
    kind::SECURITY_EVENTS,
    kind::NETWORK_FLOWS,
    kind::SECURITY_ADDRESS_VAULT,
    kind::SECURITY_USER_VAULT,
];

/// `SEARCH_ENGINE_DATA_STORE_KINDS`: search clusters read over their HTTP API.
pub const SEARCH_ENGINE_KINDS: [&str; 2] = [kind::ELASTICSEARCH, kind::OPENSEARCH];

/// `PROBE_SCANNABLE_DATA_STORE_KINDS`: the kinds a customer's probe samples the content of.
pub const PROBE_SCANNABLE_KINDS: [&str; 5] = [
    kind::POSTGRESQL,
    kind::MYSQL,
    kind::SQL_SERVER,
    kind::ELASTICSEARCH,
    kind::OPENSEARCH,
];

/// `WORKER_CLAIMED_DATA_STORE_KINDS`: the kinds OneUptime's workers sample the content of.
pub const WORKER_CLAIMED_KINDS: [&str; 9] = [
    kind::AWS_S3_BUCKET,
    kind::AZURE_STORAGE_ACCOUNT,
    kind::GCP_STORAGE_BUCKET,
    kind::GCP_BIGQUERY_DATASET,
    kind::POSTGRESQL,
    kind::MYSQL,
    kind::SQL_SERVER,
    kind::ELASTICSEARCH,
    kind::OPENSEARCH,
];

/// `CLOUD_POSTURE_READ_DATA_STORE_KINDS`: the kinds whose configuration a cloud's own API says.
pub const CLOUD_POSTURE_READ_KINDS: [&str; 18] = [
    kind::AWS_S3_BUCKET,
    kind::AWS_RDS_INSTANCE,
    kind::AWS_RDS_CLUSTER,
    kind::AWS_RDS_SNAPSHOT,
    kind::AWS_DYNAMODB_TABLE,
    kind::AWS_REDSHIFT_CLUSTER,
    kind::AWS_DOCUMENTDB_CLUSTER,
    kind::AWS_OPENSEARCH_DOMAIN,
    kind::AWS_ELASTICACHE_CLUSTER,
    kind::AWS_EFS_FILE_SYSTEM,
    kind::AZURE_STORAGE_ACCOUNT,
    kind::AZURE_SQL_DATABASE,
    kind::AZURE_COSMOSDB_ACCOUNT,
    kind::AZURE_POSTGRESQL_SERVER,
    kind::AZURE_MYSQL_SERVER,
    kind::GCP_STORAGE_BUCKET,
    kind::GCP_CLOUDSQL_INSTANCE,
    kind::GCP_BIGQUERY_DATASET,
];

/// How OneUptime learns how exposed a kind of store is (`DataStoreExposureCheck`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExposureCheck {
    /// Its cloud's own API, through a cloud connection.
    CloudApi,
    /// The store's own address, with each content scan.
    Endpoint,
    /// OneUptime holds it: only the project's members reach it.
    HeldByOneUptime,
    /// Nothing reads it.
    None,
}

/// `getDataStoreExposureCheck`.
pub fn exposure_check_of(value: &str) -> ExposureCheck {
    let Some(info) = kind_info(value) else {
        return ExposureCheck::None;
    };
    if info.is_declared || info.provider == provider::ONEUPTIME {
        ExposureCheck::HeldByOneUptime
    } else if CLOUD_POSTURE_READ_KINDS.contains(&info.kind) {
        ExposureCheck::CloudApi
    } else if SEARCH_ENGINE_KINDS.contains(&info.kind) {
        ExposureCheck::Endpoint
    } else {
        ExposureCheck::None
    }
}

/// `DATABASE_ENGINE_STORE_KINDS`: the kind of store each engine of the Database product is.
pub fn kind_of_database_engine(system: &str) -> Option<&'static str> {
    Some(match system.to_lowercase().as_str() {
        "postgresql" | "postgres" => kind::POSTGRESQL,
        "mysql" | "mariadb" => kind::MYSQL,
        "mongodb" => kind::MONGODB,
        "sqlserver" | "mssql" => kind::SQL_SERVER,
        "oracledb" | "oracle" => kind::ORACLE,
        "redis" => kind::REDIS,
        "elasticsearch" => kind::ELASTICSEARCH,
        "opensearch" => kind::OPENSEARCH,
        _ => return None,
    })
}

/// A store's key is at most this many UTF-16 units.
const MAX_KEY_LENGTH: usize = 500;

/// Canonicalizes a Google Cloud Storage bucket resource name to Google's Cloud Asset Inventory
/// form (`//storage.googleapis.com/<bucket>`), collapsing Cloud Monitoring / audit-log forms such
/// as `//storage.googleapis.com/projects/_/buckets/<bucket>` and
/// `//storage.googleapis.com/projects/<project>/buckets/<bucket>` so inventory and cloud reads
/// produce one data store key.
pub fn canonical_gcp_bucket_resource_id(provider_resource_id: &str) -> Option<String> {
    let rest = provider_resource_id
        .trim()
        .strip_prefix("//storage.googleapis.com/")?;
    let bucket = if let Some(after_projects) = rest.strip_prefix("projects/") {
        let (_, after_buckets) = after_projects.split_once("/buckets/")?;
        after_buckets.split('/').next()?
    } else {
        rest.split('/').next()?
    };
    let bucket = bucket.trim();
    if bucket.is_empty() {
        return None;
    }
    Some(format!("//storage.googleapis.com/{bucket}"))
}

/// `cloudDataStoreKey`: a cloud store, by its provider's own id.
pub fn cloud_store_key(provider: &str, kind: &str, provider_resource_id: &str) -> String {
    let id = if provider == provider::AZURE {
        provider_resource_id.to_lowercase()
    } else if provider == provider::GCP && kind == kind::GCP_STORAGE_BUCKET {
        canonical_gcp_bucket_resource_id(provider_resource_id)
            .unwrap_or_else(|| provider_resource_id.to_string())
    } else {
        provider_resource_id.to_string()
    };
    utf16_prefix(&format!("cloud:{provider}:{kind}:{id}"), MAX_KEY_LENGTH).to_string()
}

/// What a store is called in its own cloud, read from its provider's id: what a request or a
/// command there has to name, whatever people call the store here. A snapshot's whole id, which
/// may hold a colon; the server of an Azure SQL database, which is what its commands name; else
/// the id's last part. `None` for a store without an id.
pub fn name_in_cloud<'a>(kind: &str, provider_resource_id: &'a str) -> Option<&'a str> {
    let id = provider_resource_id.trim();
    let last_part = || id.rsplit(['/', ':']).next().unwrap_or(id);
    let name = match kind {
        kind::AWS_RDS_SNAPSHOT => [":snapshot:", ":cluster-snapshot:"]
            .iter()
            .find_map(|mark| id.split_once(mark))
            .map_or(id, |(_, name)| name),
        kind::AZURE_SQL_DATABASE => {
            let mut parts = id.split('/');
            parts
                .find(|part| part.eq_ignore_ascii_case("servers"))
                .and_then(|_| parts.next())
                .unwrap_or_else(last_part)
        }
        _ => last_part(),
    };
    (!name.is_empty()).then_some(name)
}

/// `telemetryDataStoreKey`: a service's telemetry of one signal.
pub fn telemetry_store_key(service_id: &str, kind: &str) -> String {
    format!("telemetry:{service_id}:{kind}")
}

/// `readTelemetryDataStoreKeyOwnerId`: the service - or RUM application - a telemetry store's
/// key names.
pub fn telemetry_store_key_owner(store_key: &str) -> Option<&str> {
    let mut parts = store_key.split(':');
    match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some("telemetry"), Some(owner), Some(_), None) if !owner.is_empty() => Some(owner),
        _ => None,
    }
}

/// `databaseServerDataStoreKey`: a database server of the Database product.
pub fn database_server_store_key(database_server_id: &str) -> String {
    format!("database:{database_server_id}")
}

/// `declaredDataStoreKey`: a store OneUptime declares, one of each kind in a project.
pub fn declared_store_key(kind: &str) -> String {
    format!("oneuptime:{}", kind.to_lowercase().replace(' ', "-"))
}

/// `tracedDatabaseDataStoreKey`: a database seen only in traces.
pub fn traced_database_store_key(system: &str, address: &str, namespace: Option<&str>) -> String {
    let key = format!(
        "traced:{system}:{address}:{}",
        namespace.unwrap_or_default()
    );
    utf16_prefix(&key.to_lowercase(), MAX_KEY_LENGTH).to_string()
}

/// `DATA_STORE_ENTITY_PREFIX`: what a store is named behind in Security Operations.
pub const DATA_STORE_ENTITY_PREFIX: &str = "data-store:";

/// `dataStoreEntityValue`.
pub fn data_store_entity_value(store_key: &str) -> String {
    format!("{DATA_STORE_ENTITY_PREFIX}{store_key}")
}

/// The key of the store that `entity_value` names, "data-store:" in any case before it
/// (`getDataStoreKeyOfEntityValue`). None for whatever else a case is about: a person, a host,
/// an address, named in any script.
pub fn data_store_key_of_entity(entity_value: &str) -> Option<&str> {
    strip_prefix_ascii_case(js_trim(entity_value), DATA_STORE_ENTITY_PREFIX)
        .map(js_trim)
        .filter(|key| !key.is_empty())
}

/// Where a store discovery keeps says it came from (`DataStore.discoveredFrom`).
pub mod source {
    /// The project's cloud inventory.
    pub const CLOUD_INVENTORY: &str = "Cloud inventory";
    /// The Database product.
    pub const DATABASE_PRODUCT: &str = "Database product";
    /// The service map.
    pub const SERVICE_MAP: &str = "Service map";
    /// A cloud connection's read.
    pub const CLOUD_READ: &str = "Cloud read";
    /// OneUptime declares it.
    pub const ONEUPTIME: &str = "OneUptime";
    /// A telemetry scan.
    pub const TELEMETRY: &str = "Telemetry";
}

/// `SWEEP_STORE_SOURCES`: a store one of these found is archived once its source no longer
/// lists it.
pub const SWEEP_STORE_SOURCES: [&str; 3] = [
    source::CLOUD_INVENTORY,
    source::DATABASE_PRODUCT,
    source::SERVICE_MAP,
];

/// Which environment a store serves (`DataStoreEnvironment`).
pub mod environment {
    /// Production.
    pub const PRODUCTION: &str = "Production";
    /// Staging.
    pub const STAGING: &str = "Staging";
    /// Development.
    pub const DEVELOPMENT: &str = "Development";
    /// Test.
    pub const TEST: &str = "Test";
    /// Not known.
    pub const UNKNOWN: &str = "Unknown";
    /// `ALL_DATA_STORE_ENVIRONMENTS`.
    pub const ALL: [&str; 5] = [PRODUCTION, STAGING, DEVELOPMENT, TEST, UNKNOWN];
}

const TAG_KEYS: [&str; 8] = [
    "env",
    "environment",
    "stage",
    "tier",
    "deployment-environment",
    "deployment_environment",
    "deployment.environment",
    "app-env",
];

const ENVIRONMENT_WORDS: [(&str, &[&str]); 4] = [
    (
        environment::PRODUCTION,
        &["prod", "production", "prd", "live"],
    ),
    (
        environment::STAGING,
        &["staging", "stage", "stg", "preprod", "uat"],
    ),
    (
        environment::DEVELOPMENT,
        &["dev", "development", "sandbox", "scratch", "playground"],
    ),
    (environment::TEST, &["test", "testing", "qa", "ci", "e2e"]),
];

fn environment_of_words(text: &str) -> Option<&'static str> {
    let lower = text.to_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit()))
        .collect();
    ENVIRONMENT_WORDS
        .iter()
        .find(|(_, names)| names.iter().any(|name| words.contains(name)))
        .map(|(environment, _)| *environment)
}

/// `inferDataStoreEnvironment`: the environment a store's tags name, else the one its name
/// names, else Unknown.
pub fn infer_environment(name: &str, tags: &Map<String, Value>) -> &'static str {
    tags.iter()
        .filter(|(key, _)| TAG_KEYS.contains(&key.to_lowercase().as_str()))
        .filter_map(|(_, value)| value.as_str())
        .find_map(environment_of_words)
        .or_else(|| environment_of_words(name))
        .unwrap_or(environment::UNKNOWN)
}

/// `isNonProduction`.
pub fn is_non_production(value: &str) -> bool {
    matches!(
        value,
        environment::STAGING | environment::DEVELOPMENT | environment::TEST
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_store_is_told_from_whatever_else_a_case_is_about_in_any_script() {
        for (value, key) in [
            (" data-store: aws:s3:example-store ", "aws:s3:example-store"),
            ("DATA-STORE:k1", "k1"),
            ("data-store:売上", "売上"),
        ] {
            assert_eq!(data_store_key_of_entity(value), Some(key), "{value}");
        }
        for value in [
            "",
            "data-store:",
            "data-store: ",
            "host:example",
            "Иванов Пётр",
            "山田太郎",
            "王小明的电脑",
        ] {
            assert_eq!(data_store_key_of_entity(value), None, "{value}");
        }
    }

    #[test]
    fn each_source_builds_the_same_key_for_the_same_store() {
        assert_eq!(
            cloud_store_key("azure", kind::AZURE_STORAGE_ACCOUNT, "/Subscriptions/A/B"),
            "cloud:azure:Azure Storage Account:/subscriptions/a/b"
        );
        assert_eq!(
            cloud_store_key("aws", kind::AWS_S3_BUCKET, "arn:aws:s3:::Logs"),
            "cloud:aws:AWS S3 Bucket:arn:aws:s3:::Logs"
        );
        // Google Cloud Storage bucket: asset-inventory and monitoring-inventory names share one key.
        let gcp_expected =
            "cloud:gcp:Google Cloud Storage Bucket://storage.googleapis.com/acme-exports";
        for resource_id in [
            "//storage.googleapis.com/acme-exports",
            "//storage.googleapis.com/projects/_/buckets/acme-exports",
            "//storage.googleapis.com/projects/my-gcp-project/buckets/acme-exports",
        ] {
            assert_eq!(
                cloud_store_key("gcp", kind::GCP_STORAGE_BUCKET, resource_id),
                gcp_expected,
                "{resource_id}"
            );
        }
        assert_eq!(
            traced_database_store_key("PostgreSQL", "DB.internal", Some("Shop")),
            "traced:postgresql:db.internal:shop"
        );
        assert_eq!(
            declared_store_key(kind::SECURITY_ADDRESS_VAULT),
            "oneuptime:security-address-vault"
        );
        let key = telemetry_store_key("svc-1", kind::TELEMETRY_LOGS);
        assert_eq!(telemetry_store_key_owner(&key), Some("svc-1"));
        assert_eq!(telemetry_store_key_owner("database:1"), None);
        assert_eq!(
            cloud_store_key("aws", kind::AWS_S3_BUCKET, &"x".repeat(600)).len(),
            500
        );
    }

    #[test]
    fn a_store_s_id_says_what_its_cloud_calls_it() {
        // The Dashboard reads an id the same way (getDataStoreNameInCloud of DataStoreKey.ts).
        for (of_kind, id, name) in [
            (
                kind::AWS_S3_BUCKET,
                "arn:aws:s3:::acme-prod-7f3a",
                "acme-prod-7f3a",
            ),
            (
                kind::AWS_RDS_INSTANCE,
                "arn:aws:rds:eu-west-1:111122223333:db:orders",
                "orders",
            ),
            (
                kind::AWS_RDS_SNAPSHOT,
                "arn:aws:rds:eu-west-1:111122223333:snapshot:rds:orders-2026-12-01",
                "rds:orders-2026-12-01",
            ),
            (
                kind::AWS_RDS_SNAPSHOT,
                "arn:aws:rds:eu-west-1:111122223333:cluster-snapshot:ledger-copy",
                "ledger-copy",
            ),
            (
                kind::AWS_RDS_SNAPSHOT,
                "rds:orders-2026-12-01",
                "rds:orders-2026-12-01",
            ),
            (
                kind::AWS_DYNAMODB_TABLE,
                "arn:aws:dynamodb:eu-west-1:111122223333:table/sessions",
                "sessions",
            ),
            (
                kind::AZURE_STORAGE_ACCOUNT,
                "/subscriptions/0000/resourceGroups/Data/providers/Microsoft.Storage/storageAccounts/acmestore",
                "acmestore",
            ),
            (
                kind::AZURE_SQL_DATABASE,
                "/subscriptions/0000/resourceGroups/Data/providers/Microsoft.Sql/Servers/acme-sql/databases/orders",
                "acme-sql",
            ),
            (
                kind::GCP_STORAGE_BUCKET,
                "//storage.googleapis.com/acme-exports",
                "acme-exports",
            ),
            (
                kind::GCP_CLOUDSQL_INSTANCE,
                "//cloudsql.googleapis.com/projects/acme/instances/orders",
                "orders",
            ),
            (
                kind::GCP_BIGQUERY_DATASET,
                "//bigquery.googleapis.com/projects/acme/datasets/sales",
                "sales",
            ),
            (kind::AWS_S3_BUCKET, " acme-prod-7f3a ", "acme-prod-7f3a"),
        ] {
            assert_eq!(name_in_cloud(of_kind, id), Some(name), "{of_kind}: {id}");
        }
        for of_kind in [
            kind::AWS_S3_BUCKET,
            kind::AWS_RDS_SNAPSHOT,
            kind::AZURE_SQL_DATABASE,
        ] {
            assert_eq!(name_in_cloud(of_kind, ""), None, "{of_kind}");
        }
    }

    #[test]
    fn an_environment_is_read_from_tags_before_the_name() {
        let tags = |value: Value| value.as_object().cloned().unwrap_or_default();
        assert_eq!(
            infer_environment("prod-orders", &tags(json!({ "Env": "stg" }))),
            environment::STAGING
        );
        assert_eq!(
            infer_environment("prod-orders", &tags(json!({ "team": "dev" }))),
            environment::PRODUCTION
        );
        assert_eq!(
            infer_environment("product-orders", &Map::new()),
            environment::UNKNOWN
        );
        assert!(is_non_production(environment::TEST));
        assert!(!is_non_production(environment::UNKNOWN));
    }

    #[test]
    fn the_kinds_the_workers_claim_are_the_scannable_ones_outside_telemetry() {
        let mut scannable: Vec<&str> = DATA_STORE_KINDS
            .iter()
            .filter(|info| info.content_scannable && info.family != family::TELEMETRY)
            .map(|info| info.kind)
            .collect();
        scannable.sort_unstable();
        let mut claimed = WORKER_CLAIMED_KINDS.to_vec();
        claimed.sort_unstable();
        assert_eq!(scannable, claimed);
        for info in DATA_STORE_KINDS {
            assert_eq!(info.is_declared, DECLARED_KINDS.contains(&info.kind));
            assert_eq!(
                info.family == family::TELEMETRY,
                TELEMETRY_KINDS.contains(&info.kind)
            );
        }
        assert_eq!(exposure_check_of(kind::POSTGRESQL), ExposureCheck::None);
        assert_eq!(exposure_check_of(kind::OPENSEARCH), ExposureCheck::Endpoint);
        assert_eq!(
            kind_for_cloud_resource_type("AWS::S3::Bucket"),
            Some(kind::AWS_S3_BUCKET)
        );
    }
}
