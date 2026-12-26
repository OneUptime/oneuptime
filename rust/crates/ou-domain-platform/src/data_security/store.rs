//! A project's data stores, as Data Security evaluates them (the store columns of Node's
//! `DataSecurityEvaluator.readStores`, at `9d77202ce4e`).

use super::kinds::{environment, is_declared_kind};
use super::posture::Posture;
use super::risk::Sensitivity;
use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

/// The most stores one evaluation reaches (`MAX_STORES_PER_EVALUATION`).
pub const MAX_STORES_PER_EVALUATION: i64 = 10_000;

/// A store's row.
#[derive(Debug, Clone, Default)]
pub struct Store {
    /// The store.
    pub id: Uuid,
    /// Its name.
    pub name: Option<String>,
    /// What identifies it in its project.
    pub store_key: String,
    /// Its kind.
    pub kind: String,
    /// Where it lives.
    pub provider: Option<String>,
    /// Its region.
    pub region: Option<String>,
    /// The environment it serves.
    pub environment: String,
    /// How sensitive its scans found it.
    pub sensitivity: Option<String>,
    /// How sensitive a person says it is.
    pub sensitivity_override: Option<String>,
    /// Its configuration's facts.
    pub posture: Option<Value>,
    /// Whether a person says anyone may read it.
    pub is_public_by_design: bool,
    /// Whether it is tagged for AI use.
    pub is_ai_data: bool,
    /// When a service was last seen using it, as the evaluation before could tell.
    pub last_activity_at: Option<DateTime<Utc>>,
    /// About how many records it holds.
    pub estimated_records: Option<i64>,
    /// What its content scans keep between them.
    pub content_scan_state: Option<Value>,
    /// When a scan last read what it holds.
    pub content_scanned_at: Option<DateTime<Utc>>,
    /// The columns added lately whose names say they hold personal data.
    pub new_personal_data_columns: Option<Value>,
    /// When its tables were last collected.
    pub table_health_collected_at: Option<DateTime<Utc>>,
    /// The service whose telemetry it is.
    pub service_id: Option<Uuid>,
    /// The fingerprints it keeps of its values, by data type.
    pub fingerprints: Option<Value>,
    /// When OneUptime first knew of it.
    pub first_seen_at: Option<DateTime<Utc>>,
    /// The database server it is.
    pub database_server_id: Option<Uuid>,
    /// The cloud resource it is.
    pub cloud_resource_id: Option<Uuid>,
    /// What its scans found in it.
    pub data_type_ids: Option<Value>,
}

impl<'r> sqlx::FromRow<'r, sqlx::postgres::PgRow> for Store {
    fn from_row(row: &'r sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
        use sqlx::Row as _;
        Ok(Self {
            id: row.try_get("_id")?,
            name: row.try_get("name")?,
            store_key: row.try_get("storeKey")?,
            kind: row.try_get("kind")?,
            provider: row.try_get("provider")?,
            region: row.try_get("region")?,
            environment: row.try_get("environment")?,
            sensitivity: row.try_get("sensitivity")?,
            sensitivity_override: row.try_get("sensitivityOverride")?,
            posture: row.try_get("posture")?,
            is_public_by_design: row.try_get("isPublicByDesign")?,
            is_ai_data: row.try_get("isAiData")?,
            last_activity_at: row.try_get("lastActivityAt")?,
            estimated_records: row.try_get("estimatedRecords")?,
            content_scan_state: row.try_get("contentScanState")?,
            content_scanned_at: row.try_get("contentScannedAt")?,
            new_personal_data_columns: row.try_get("newPersonalDataColumns")?,
            table_health_collected_at: row.try_get("tableHealthCollectedAt")?,
            service_id: row.try_get("serviceId")?,
            fingerprints: row.try_get("fingerprints")?,
            first_seen_at: row.try_get("firstSeenAt")?,
            database_server_id: row.try_get("databaseServerId")?,
            cloud_resource_id: row.try_get("cloudResourceId")?,
            data_type_ids: row.try_get("dataTypeIds")?,
        })
    }
}

const STORE_COLUMNS: &str = r#""_id", "name", "storeKey", "kind", "provider", "region", COALESCE("environment", 'Unknown') AS "environment", "sensitivity", "sensitivityOverride", "posture", COALESCE("isPublicByDesign", false) AS "isPublicByDesign", COALESCE("isAiData", false) AS "isAiData", "lastActivityAt", "estimatedRecords"::bigint AS "estimatedRecords", "contentScanState", "contentScannedAt", "newPersonalDataColumns", "tableHealthCollectedAt", "serviceId", "fingerprints", "firstSeenAt", "databaseServerId", "cloudResourceId", "dataTypeIds""#;

impl Store {
    /// Its name, or nothing.
    pub fn name(&self) -> &str {
        self.name.as_deref().unwrap_or_default()
    }

    /// Its posture's facts.
    pub fn facts(&self) -> Posture {
        Posture::of(self.posture.as_ref())
    }

    /// How sensitive it is held to be now: a person's word, else its scans' (`sensitivityOf`).
    pub fn held_sensitivity(&self) -> Sensitivity {
        [&self.sensitivity_override, &self.sensitivity]
            .into_iter()
            .flatten()
            .find_map(|value| Sensitivity::parse(value))
            .unwrap_or_default()
    }

    /// The first `most` data types its scans found in it.
    pub fn first_data_types(&self, most: usize) -> Vec<String> {
        self.data_type_ids
            .as_ref()
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .take(most)
            .map(str::to_string)
            .collect()
    }

    /// Whether it serves production.
    pub fn is_production(&self) -> bool {
        self.environment == environment::PRODUCTION
    }
}

/// `readStores`: the project's stores, newest first - not the archived ones, nor those OneUptime
/// declares, whose data is known by design.
pub async fn read_stores(pool: &PgPool, project_id: Uuid) -> Result<Vec<Store>, sqlx::Error> {
    let sql = format!(
        r#"SELECT {STORE_COLUMNS} FROM "DataStore"
           WHERE "projectId" = $1 AND "isArchived" = false AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC, "_id" LIMIT $2"#
    );
    let stores: Vec<Store> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(project_id)
        .bind(MAX_STORES_PER_EVALUATION)
        .fetch_all(pool)
        .await?;
    Ok(stores
        .into_iter()
        .filter(|store| !is_declared_kind(&store.kind))
        .collect())
}
