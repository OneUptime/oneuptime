//! What the Data Observability checks' tests share: a database of their own,
//! the records they seed as Node's models keep them, a writer that keeps
//! the metric rows a check hands it, and what a check logs.

use std::io;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_database_agent::rows::CheckValue;
use ou_domain_platform::data_observability::metric_rows::{
    MetricDefinition, MetricRowsWriter, MetricWriteError,
};
use ou_domain_platform::data_observability::table_health::DataCheckRunResult;
use parking_lot::Mutex;
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

pub type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// What the code under test logs on the test's thread, kept while the guard
/// it is started with lives.
#[derive(Clone, Default)]
pub struct Logged(Arc<Mutex<Vec<u8>>>);

impl io::Write for Logged {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Logged {
    /// Keeps what is logged on this thread until the guard is dropped.
    pub fn start() -> (Self, tracing::subscriber::DefaultGuard) {
        let logged = Self::default();
        let writer = logged.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .with_ansi(false)
            .without_time()
            .finish();
        (logged, tracing::subscriber::set_default(subscriber))
    }

    /// The messages logged at `level` ("ERROR", "WARN"...), without the
    /// level and the target.
    pub fn at(&self, level: &str) -> Vec<String> {
        String::from_utf8_lossy(&self.0.lock())
            .lines()
            .filter_map(|line| {
                let rest = line.trim_start().strip_prefix(level)?;
                let (_, message) = rest.split_once(": ")?;
                Some(message.to_string())
            })
            .collect()
    }
}

/// A database of its own holding the baseline, or nothing when none is configured.
pub async fn database() -> TestResult<Option<(ou_testkit::TestPgDatabase, PgPool)>> {
    Ok(ou_db_pg::testing::fresh_pool().await?)
}

/// A moment, from its RFC 3339 text (a text that is none reads as the
/// epoch, which no test expects).
pub fn at(text: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(text)
        .map(|moment| moment.with_timezone(&Utc))
        .unwrap_or_default()
}

/// An id, from its text (a text that is none reads as the nil id, which no
/// test expects).
pub fn id(text: &str) -> Uuid {
    Uuid::parse_str(text).unwrap_or_default()
}

/// Runs `sql` with no parameters.
pub async fn run(pool: &PgPool, sql: &str) -> Result<(), sqlx::Error> {
    sqlx::query(sqlx::AssertSqlSafe(sql)).execute(pool).await?;
    Ok(())
}

/// A project.
pub async fn project(pool: &PgPool, project_id: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query(r#"INSERT INTO "Project" (_id, version, name, slug) VALUES ($1, 1, 'Acme', $2)"#)
        .bind(project_id)
        .bind(format!("acme-{project_id}"))
        .execute(pool)
        .await?;
    Ok(())
}

/// A data store of `project_id`.
pub async fn data_store(
    pool: &PgPool,
    project_id: Uuid,
    store_id: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "DataStore" (_id, version, "projectId", name, "storeKey", kind)
           VALUES ($1, 1, $2, 'warehouse', $3, 'Postgres')"#,
    )
    .bind(store_id)
    .bind(project_id)
    .bind(format!("store-{store_id}"))
    .execute(pool)
    .await?;
    Ok(())
}

/// A table of `store_id` that its database has read, last seen changing at `last_changed_at`.
pub async fn data_asset(
    pool: &PgPool,
    project_id: Uuid,
    store_id: Uuid,
    asset_id: Uuid,
    last_changed_at: Option<DateTime<Utc>>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "DataAsset" (_id, version, "projectId", "dataStoreId", "assetKey", name, "lastChangedAt",
                                    "lastCollectedAt")
           VALUES ($1, 1, $2, $3, $4, 'orders', $5, now())"#,
    )
    .bind(asset_id)
    .bind(project_id)
    .bind(store_id)
    .bind(format!("public.orders.{asset_id}"))
    .bind(last_changed_at)
    .execute(pool)
    .await?;
    Ok(())
}

/// A data check of `asset_id`, named by its id (a table's checks have names of their own).
pub async fn data_check(
    pool: &PgPool,
    project_id: Uuid,
    asset_id: Uuid,
    check_id: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "DataCheck" (_id, version, "projectId", "dataAssetId", name, "checkType")
           VALUES ($1, 1, $2, $3, 'orders - ' || $1::text, 'Row Count')"#,
    )
    .bind(check_id)
    .bind(project_id)
    .bind(asset_id)
    .execute(pool)
    .await?;
    Ok(())
}

/// A table named `orders` of `store_id`, a monitor that is not told anything yet, and a daily
/// check of the one that the other alerts on.
pub async fn daily_check(
    pool: &PgPool,
    project_id: Uuid,
    store_id: Uuid,
) -> Result<Uuid, sqlx::Error> {
    let [asset, check, monitor, status] = [(); 4].map(|()| Uuid::new_v4());
    data_asset(pool, project_id, store_id, asset, None).await?;
    data_check(pool, project_id, asset, check).await?;
    for statement in [
        format!(
            r##"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color",
                                             "priority")
                VALUES ('{status}', 1, '{project_id}', 'Up', 'up', '#00ff00', 1)"##
        ),
        format!(
            r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType",
                                      "currentMonitorStatusId")
               VALUES ('{monitor}', 1, '{project_id}', 'Orders', 'orders', 'Metrics', '{status}')"#
        ),
        format!(
            r#"UPDATE "DataCheck"
               SET "dataStoreId" = '{store_id}', "monitorId" = '{monitor}',
                   "intervalInMinutes" = 1440, "isEnabled" = true
               WHERE "_id" = '{check}'"#
        ),
    ] {
        run(pool, &statement).await?;
    }
    Ok(check)
}

/// What the check `check` read: `value`.
pub fn check_read(check: Uuid, value: f64) -> DataCheckRunResult {
    DataCheckRunResult {
        check_id: check.to_string(),
        values: vec![CheckValue {
            segment: None,
            value,
        }],
        error: None,
        failing_rows: None,
        restarted_after: None,
    }
}

/// What a writer was handed: each insert's rows, and each catalog listing.
#[derive(Debug, Default)]
pub struct RecordingWriter {
    /// Each insert's rows, in order.
    pub inserts: Mutex<Vec<Vec<Value>>>,
    /// Each project whose metrics were listed, with the metrics.
    pub indexed: Mutex<Vec<(Uuid, Vec<MetricDefinition>)>>,
    /// Projects whose rows the writer refuses, as a ClickHouse that fails.
    pub refused: Mutex<Vec<Uuid>>,
}

impl RecordingWriter {
    /// A writer that refuses the rows of `projects`.
    pub fn refusing(projects: &[Uuid]) -> Self {
        let writer = Self::default();
        writer.refused.lock().extend_from_slice(projects);
        writer
    }

    /// Every row inserted, in order.
    pub fn rows(&self) -> Vec<Value> {
        self.inserts.lock().iter().flatten().cloned().collect()
    }

    /// Each row as `<primaryEntityId> <name> = <value>`, in order.
    pub fn summary(&self) -> Vec<String> {
        self.rows()
            .iter()
            .map(|row| {
                format!(
                    "{} {} = {}",
                    row["primaryEntityId"].as_str().unwrap_or_default(),
                    row["name"].as_str().unwrap_or_default(),
                    row["value"]
                )
            })
            .collect()
    }
}

#[async_trait]
impl MetricRowsWriter for RecordingWriter {
    async fn insert_rows(&self, rows: &[Value]) -> Result<(), MetricWriteError> {
        let refused = self.refused.lock();
        if rows.iter().any(|row| {
            row["projectId"]
                .as_str()
                .and_then(|text| Uuid::parse_str(text).ok())
                .is_some_and(|project| refused.contains(&project))
        }) {
            return Err(MetricWriteError(
                "ClickHouse refused the insert".to_string(),
            ));
        }
        drop(refused);
        self.inserts.lock().push(rows.to_vec());
        Ok(())
    }

    async fn index_metrics(&self, project_id: Uuid, metrics: &[MetricDefinition]) {
        self.indexed.lock().push((project_id, metrics.to_vec()));
    }
}
