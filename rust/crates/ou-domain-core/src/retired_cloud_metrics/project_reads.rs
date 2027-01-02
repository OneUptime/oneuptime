//! Which deprecated metrics a project's connections still read, and of what (Node's
//! `Server/Utils/CloudConnection/CloudRetiredMetricReads`, #9739's gap).
//!
//! A Metrics monitor or a dashboard's widget still on Cosmos DB's ServerSideLatency or
//! Pub/Sub's `send_message_operation_count` - one the moves could not move yet - keeps the
//! metric read of the resources it reads ([`super::reads`]), so it is never left with nothing
//! new to judge or draw. They are found from the project's monitors and dashboards whose
//! stored queries name one (an `ILIKE` on their JSON, then the queries themselves), at most
//! [`CLOUD_RETIRED_READ_SOURCES_MAX`] of each, and kept for [`CLOUD_RETIRED_READS_MEMO_MS`]: a
//! connection read every few minutes asks PostgreSQL once in that time, and a monitor moved
//! is read as it is at the next read, as the move forgets its project
//! ([`CloudRetiredMetricReads::forget`]).
//!
//! Only Azure's and Google Cloud's connections read either; any other's gets none, and asks
//! nothing.

use super::chart_moves::find_retired_cloud_metric_queries_of_dashboard;
use super::moves::{find_retired_cloud_metric_queries, RetiredCloudMetricQuery};
use super::reads::get_retired_cloud_metric_reads;
use crate::cloud_connections::CloudAddedMetric;
use chrono::{DateTime, Utc};
use futures::TryStreamExt;
use parking_lot::Mutex;
use serde_json::Value;
use sqlx::PgPool;
use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::sync::OnceLock;
use uuid::Uuid;

/// How long a project's reads are kept (`CLOUD_RETIRED_READS_MEMO_MS`).
pub const CLOUD_RETIRED_READS_MEMO_MS: i64 = 10 * 60 * 1000;

/// The monitors, and the dashboards, a project's reads are found from, at most
/// (`CLOUD_RETIRED_READ_SOURCES_MAX`).
pub const CLOUD_RETIRED_READ_SOURCES_MAX: i64 = 1000;

/// Projects whose reads are kept at once, at most: past it, the oldest go
/// (`CLOUD_RETIRED_READS_MEMO_MAX_PROJECTS`).
pub const CLOUD_RETIRED_READS_MEMO_MAX_PROJECTS: usize = 5000;

/// What a stored query's text holds when it may name one: wide on purpose (an `ILIKE`, `_` any
/// one character); which query reads a deprecated metric is the moves' to say
/// (`NAMES_RETIRED_PUBSUB_METRIC`).
pub const NAMES_RETIRED_PUBSUB_METRIC: &str = "%send_message_operation_count%";

/// The same of Cosmos DB's (`NAMES_RETIRED_COSMOS_METRIC`): `\_` is an underscore itself, so a
/// moved query's replacement (`serversidelatencydirect_`) is never one.
pub const NAMES_RETIRED_COSMOS_METRIC: &str = "%serversidelatency\\_%";

/// `MonitorType.Metrics`.
const METRICS: &str = "Metrics";

/// The providers whose connections read a deprecated metric for what still reads it.
const PROVIDERS_WITH_RETIRED_READS: [&str; 2] = ["azure", "gcp"];

/// A stored JSON column read back (`readJSON`): text parsed, or nothing when it is no JSON.
fn read_json(value: Value) -> Value {
    match value {
        Value::String(text) => serde_json::from_str(&text).unwrap_or(Value::Null),
        other => other,
    }
}

/// Every query of a deprecated metric in the project's Metrics monitors and dashboards
/// (`findRetiredCloudMetricQueriesOfProject`): the ones not deleted whose stored JSON names
/// one. That JSON can be long, so each is read once the one before it is gone.
pub async fn find_retired_cloud_metric_queries_of_project(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Vec<RetiredCloudMetricQuery>, sqlx::Error> {
    let mut queries: Vec<RetiredCloudMetricQuery> = Vec::new();
    let mut monitors = sqlx::query_scalar::<_, Option<Value>>(
        r#"SELECT "monitorSteps" FROM "Monitor" WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "monitorType" = $2 AND "monitorSteps" IS NOT NULL AND ("monitorSteps"::text ILIKE $3 OR "monitorSteps"::text ILIKE $4) LIMIT $5"#,
    )
    .bind(project_id)
    .bind(METRICS)
    .bind(NAMES_RETIRED_PUBSUB_METRIC)
    .bind(NAMES_RETIRED_COSMOS_METRIC)
    .bind(CLOUD_RETIRED_READ_SOURCES_MAX)
    .fetch(pool);
    while let Some(steps) = monitors.try_next().await? {
        let steps = steps.map(read_json).unwrap_or_default();
        queries.extend(find_retired_cloud_metric_queries(&steps));
    }
    let mut dashboards = sqlx::query_scalar::<_, Option<Value>>(
        r#"SELECT "dashboardViewConfig" FROM "Dashboard" WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "dashboardViewConfig" IS NOT NULL AND ("dashboardViewConfig"::text ILIKE $2 OR "dashboardViewConfig"::text ILIKE $3) LIMIT $4"#,
    )
    .bind(project_id)
    .bind(NAMES_RETIRED_PUBSUB_METRIC)
    .bind(NAMES_RETIRED_COSMOS_METRIC)
    .bind(CLOUD_RETIRED_READ_SOURCES_MAX)
    .fetch(pool);
    while let Some(config) = dashboards.try_next().await? {
        let config = config.map(read_json).unwrap_or_default();
        queries.extend(find_retired_cloud_metric_queries_of_dashboard(&config));
    }
    Ok(queries)
}

/// A project's reads, and when they were found.
#[derive(Debug, Clone)]
struct MemoEntry {
    at_ms: i64,
    reads: Vec<CloudAddedMetric>,
}

/// The projects' reads, the oldest kept first (`OldestKeyMap`).
#[derive(Debug, Default)]
struct Memo {
    entries: HashMap<Uuid, (u64, MemoEntry)>,
    order: BTreeMap<u64, Uuid>,
    next: u64,
}

impl Memo {
    fn get(&self, project_id: &Uuid) -> Option<&MemoEntry> {
        self.entries.get(project_id).map(|(_, entry)| entry)
    }

    fn delete(&mut self, project_id: &Uuid) {
        if let Some((sequence, _)) = self.entries.remove(project_id) {
            self.order.remove(&sequence);
        }
    }

    /// Keeps `entry` as the project's newest, the oldest let go past the most kept.
    fn set(&mut self, project_id: Uuid, entry: MemoEntry) {
        self.delete(&project_id);
        if self.entries.len() >= CLOUD_RETIRED_READS_MEMO_MAX_PROJECTS {
            if let Some(oldest) = self.order.values().next().copied() {
                self.delete(&oldest);
            }
        }
        let sequence = self.next;
        self.next += 1;
        self.order.insert(sequence, project_id);
        self.entries.insert(project_id, (sequence, entry));
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries.len()
    }
}

/// The deprecated metrics a project's connections read (`CloudRetiredMetricReads`), kept a
/// while a project.
#[derive(Debug, Default)]
pub struct CloudRetiredMetricReads {
    memo: Mutex<Memo>,
}

impl CloudRetiredMetricReads {
    /// None kept yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// What a connection of the project reads besides its key metrics, for what still reads a
    /// deprecated metric (`find`): none for a provider that reads neither. The project's
    /// queries are found by `find_queries`, at most once in [`CLOUD_RETIRED_READS_MEMO_MS`].
    pub async fn find_with<F, Fut, E>(
        &self,
        project_id: Uuid,
        provider: Option<&str>,
        now: DateTime<Utc>,
        find_queries: F,
    ) -> Result<Vec<CloudAddedMetric>, E>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<Vec<RetiredCloudMetricQuery>, E>>,
    {
        let Some(provider) =
            provider.filter(|provider| PROVIDERS_WITH_RETIRED_READS.contains(provider))
        else {
            return Ok(Vec::new());
        };
        let of_provider = |reads: &[CloudAddedMetric]| -> Vec<CloudAddedMetric> {
            reads
                .iter()
                .filter(|read| read.provider == provider)
                .cloned()
                .collect()
        };
        let now_ms = now.timestamp_millis();
        if let Some(known) = self.memo.lock().get(&project_id) {
            let age = now_ms - known.at_ms;
            // A clock that went back reads again rather than trusting the future.
            if (0..CLOUD_RETIRED_READS_MEMO_MS).contains(&age) {
                return Ok(of_provider(&known.reads));
            }
        }
        let reads = get_retired_cloud_metric_reads(&find_queries().await?);
        let found = of_provider(&reads);
        self.memo.lock().set(
            project_id,
            MemoEntry {
                at_ms: now_ms,
                reads,
            },
        );
        Ok(found)
    }

    /// [`Self::find_with`] the project's monitors and dashboards
    /// ([`find_retired_cloud_metric_queries_of_project`]).
    pub async fn find(
        &self,
        pool: &PgPool,
        project_id: Uuid,
        provider: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<Vec<CloudAddedMetric>, sqlx::Error> {
        self.find_with(project_id, provider, now, || {
            find_retired_cloud_metric_queries_of_project(pool, project_id)
        })
        .await
    }

    /// A project's reads are found again at its next read - a query just moved, or saved -
    /// or every project's, for none (`forget`).
    pub fn forget(&self, project_id: Option<Uuid>) {
        let mut memo = self.memo.lock();
        match project_id {
            Some(project_id) => memo.delete(&project_id),
            None => memo.clear(),
        }
    }
}

/// The reads this process keeps: what its connection reads ask, and what its moves forget.
pub fn shared() -> &'static CloudRetiredMetricReads {
    static SHARED: OnceLock<CloudRetiredMetricReads> = OnceLock::new();
    SHARED.get_or_init(CloudRetiredMetricReads::new)
}

#[cfg(test)]
mod tests {
    use super::super::moves::RetiredCloudMetric;
    use super::*;
    use chrono::Duration;
    use std::cell::Cell;
    use std::convert::Infallible;

    const COSMOS_ID: &str = "/subscriptions/3f2b8c1e-5a6d-4e7f-9a0b-1c2d3e4f5a6b/resourceGroups/rg-prod/providers/Microsoft.DocumentDB/databaseAccounts/orders-db";

    fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-11-19T12:00:00.000Z")
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default()
    }

    fn cosmos(attributes: Value) -> RetiredCloudMetricQuery {
        RetiredCloudMetricQuery {
            metric: RetiredCloudMetric::CosmosServerSideLatency,
            metric_variable: Some("a".to_string()),
            metric_name: "azure_serversidelatency_average".to_string(),
            attributes,
        }
    }

    fn pub_sub() -> RetiredCloudMetricQuery {
        RetiredCloudMetricQuery {
            metric: RetiredCloudMetric::PubSubPublishOperations,
            metric_variable: Some("a".to_string()),
            metric_name: super::super::moves::PUBSUB_PUBLISH_OPERATIONS_METRIC.to_string(),
            attributes: serde_json::json!({
                "resource.gcp.resource_type": "pubsub_topic",
                "resource.project_id": "shop-prod",
                "resource.topic_id": "orders",
            }),
        }
    }

    #[tokio::test]
    async fn an_azure_connection_gets_the_azure_reads_and_a_google_cloud_one_google_cloud_s(
    ) -> Result<(), Infallible> {
        let reads = CloudRetiredMetricReads::new();
        let project = Uuid::new_v4();
        let queries = || async {
            Ok::<_, Infallible>(vec![
                cosmos(serde_json::json!({ "azuremonitor.resource_id": COSMOS_ID })),
                pub_sub(),
            ])
        };
        let azure = reads
            .find_with(project, Some("azure"), now(), queries)
            .await?;
        let gcp = reads
            .find_with(project, Some("gcp"), now(), queries)
            .await?;
        assert_eq!(
            azure
                .iter()
                .map(|read| (
                    read.scope.as_str(),
                    read.name.as_str(),
                    read.azure_resource_id.as_deref()
                ))
                .collect::<Vec<_>>(),
            vec![("resource", "ServerSideLatency", Some(COSMOS_ID))]
        );
        assert_eq!(
            gcp.iter()
                .map(|read| (read.scope.as_str(), read.name.as_str()))
                .collect::<Vec<_>>(),
            vec![(
                "resource",
                "pubsub.googleapis.com/topic/send_message_operation_count"
            )]
        );
        Ok(())
    }

    #[tokio::test]
    async fn an_aws_connection_or_one_of_no_provider_gets_none_and_asks_nothing(
    ) -> Result<(), Infallible> {
        let reads = CloudRetiredMetricReads::new();
        let asked = Cell::new(0);
        for provider in [Some("aws"), None, Some("other")] {
            let found = reads
                .find_with(Uuid::new_v4(), provider, now(), || async {
                    asked.set(asked.get() + 1);
                    Ok::<_, Infallible>(vec![pub_sub()])
                })
                .await?;
            assert!(found.is_empty());
        }
        assert_eq!(asked.get(), 0);
        Ok(())
    }

    #[tokio::test]
    async fn they_are_kept_ten_minutes_a_project_then_found_again() -> Result<(), Infallible> {
        let reads = CloudRetiredMetricReads::new();
        let project = Uuid::new_v4();
        let other = Uuid::new_v4();
        let asked = Cell::new(0);
        let found = std::cell::RefCell::new(vec![cosmos(
            serde_json::json!({ "azuremonitor.resource_id": COSMOS_ID }),
        )]);
        let count = |at: DateTime<Utc>, project: Uuid| {
            let reads = &reads;
            let asked = &asked;
            let found = &found;
            async move {
                reads
                    .find_with(project, Some("azure"), at, || async {
                        asked.set(asked.get() + 1);
                        Ok::<_, Infallible>(found.borrow().clone())
                    })
                    .await
                    .map(|reads| reads.len())
            }
        };
        assert_eq!(count(now(), project).await?, 1);
        assert_eq!(asked.get(), 1);

        // Moved meanwhile: still read until the ten minutes are up.
        found.borrow_mut().clear();
        let almost = now() + Duration::milliseconds(CLOUD_RETIRED_READS_MEMO_MS - 1);
        assert_eq!(count(almost, project).await?, 1);
        assert_eq!(asked.get(), 1);

        // Another project is its own.
        assert_eq!(count(now(), other).await?, 0);
        assert_eq!(asked.get(), 2);

        let later = now() + Duration::milliseconds(CLOUD_RETIRED_READS_MEMO_MS);
        assert_eq!(count(later, project).await?, 0);
        assert_eq!(asked.get(), 3);

        // A clock that went back reads again rather than trusting the future.
        *found.borrow_mut() = vec![cosmos(serde_json::json!({}))];
        assert_eq!(count(now() - Duration::seconds(1), project).await?, 1);
        assert_eq!(asked.get(), 4);
        Ok(())
    }

    #[tokio::test]
    async fn a_project_forgotten_is_found_again_at_its_next_read() -> Result<(), Infallible> {
        let reads = CloudRetiredMetricReads::new();
        let project = Uuid::new_v4();
        let asked = Cell::new(0);
        let find = || async {
            asked.set(asked.get() + 1);
            Ok::<_, Infallible>(Vec::new())
        };
        reads.find_with(project, Some("gcp"), now(), find).await?;
        reads.forget(Some(project));
        reads.find_with(project, Some("gcp"), now(), find).await?;
        assert_eq!(asked.get(), 2);
        // Forgetting every project forgets this one too.
        reads.forget(None);
        reads.find_with(project, Some("gcp"), now(), find).await?;
        assert_eq!(asked.get(), 3);
        Ok(())
    }

    #[test]
    fn past_the_most_projects_kept_the_oldest_goes() {
        let mut memo = Memo::default();
        let projects: Vec<Uuid> = (0..=CLOUD_RETIRED_READS_MEMO_MAX_PROJECTS)
            .map(|_| Uuid::new_v4())
            .collect();
        let entry = || MemoEntry {
            at_ms: 0,
            reads: Vec::new(),
        };
        for project in &projects[..CLOUD_RETIRED_READS_MEMO_MAX_PROJECTS] {
            memo.set(*project, entry());
        }
        // The first one found again is the newest now.
        memo.set(projects[0], entry());
        memo.set(projects[CLOUD_RETIRED_READS_MEMO_MAX_PROJECTS], entry());
        assert_eq!(memo.len(), CLOUD_RETIRED_READS_MEMO_MAX_PROJECTS);
        assert!(memo.get(&projects[0]).is_some());
        assert!(memo.get(&projects[1]).is_none());
        assert!(memo
            .get(&projects[CLOUD_RETIRED_READS_MEMO_MAX_PROJECTS])
            .is_some());
    }

    #[test]
    fn a_stored_column_is_read_as_jsonb_or_as_text() {
        assert_eq!(
            read_json(serde_json::json!({ "a": 1 })),
            serde_json::json!({ "a": 1 })
        );
        assert_eq!(
            read_json(serde_json::json!("{\"a\": 1}")),
            serde_json::json!({ "a": 1 })
        );
        assert_eq!(read_json(serde_json::json!("not json")), Value::Null);
        assert_eq!(NAMES_RETIRED_COSMOS_METRIC, "%serversidelatency\\_%");
        assert_eq!(
            NAMES_RETIRED_PUBSUB_METRIC,
            "%send_message_operation_count%"
        );
    }
}
