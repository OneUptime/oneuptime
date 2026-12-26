//! A project's data stores, as Data Security evaluates them (the store columns of Node's
//! `DataSecurityEvaluator.readStores`, at `9d77202ce4e`).

use super::checks::counted_since;
use super::kinds::{environment, is_declared_kind, TELEMETRY_KINDS};
use super::posture::Posture;
use super::risk::Sensitivity;
use chrono::{DateTime, Duration, Utc};
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

/// Where a store's `contentScanState` keeps when the scan before its last one was.
pub(super) const SCAN_BEFORE_KEY: &str = "scanBeforeAt";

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

    /// Since when a scan must have seen what counts toward it at `now` ([`counted_since`]), where
    /// the project's stores are scanned every `scan_interval`. Telemetry is scanned every hour.
    pub(super) fn counted_since(
        &self,
        now: DateTime<Utc>,
        scan_interval: Duration,
    ) -> DateTime<Utc> {
        let is_telemetry = TELEMETRY_KINDS.contains(&self.kind.as_str());
        let interval = if is_telemetry {
            Duration::hours(1)
        } else {
            scan_interval
        };
        let before = self
            .content_scan_state
            .as_ref()
            .and_then(|state| state.get(SCAN_BEFORE_KEY)?.as_str())
            .and_then(|text| DateTime::parse_from_rfc3339(text).ok())
            .map(|at| at.with_timezone(&Utc))
            .or(self.content_scanned_at);
        counted_since(now, interval, before)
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

#[cfg(test)]
mod tests {
    use super::super::kinds::kind;
    use super::*;
    use serde_json::json;

    #[test]
    fn what_the_last_two_scans_saw_counts_where_scans_are_further_apart() {
        let now = DateTime::from_timestamp(1_800_000_000, 0).unwrap_or_default();
        let ago = |days: i64| now - Duration::days(days);
        let (bucket, logs) = (kind::AWS_S3_BUCKET, kind::TELEMETRY_LOGS);
        for (kind, interval, before, last, since) in [
            (bucket, 1, Some(2), Some(1), 30),
            (bucket, 30, None, None, 30),
            // The first scan, and the second one is late.
            (bucket, 30, None, Some(31), 31),
            (bucket, 30, Some(35), Some(5), 35),
            // The third one is late: what the first one saw has had its time.
            (bucket, 30, Some(61), Some(31), 60),
            // They were a day apart until now: what they did not see for a month stays away.
            (bucket, 30, Some(1), Some(0), 30),
            (logs, 30, Some(35), Some(31), 30),
        ] {
            let store = Store {
                kind: kind.to_string(),
                content_scanned_at: last.map(ago),
                content_scan_state: before
                    .map(|days| json!({ SCAN_BEFORE_KEY: ago(days).to_rfc3339() })),
                ..Store::default()
            };
            assert_eq!(
                store.counted_since(now, Duration::days(interval)),
                ago(since),
                "{kind} {interval} {before:?} {last:?}"
            );
        }
    }
}
