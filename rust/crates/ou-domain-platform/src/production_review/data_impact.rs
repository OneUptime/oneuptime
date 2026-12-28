//! What a pull request does to the data, and who depends on it (the reads of Node's
//! `ProductionReview/ProductionReviewDataImpact.ts` at `9d77202ce4e`).
//!
//! A migration that drops or renames a column breaks whatever reads it, and nobody sees that
//! until after the merge. The change's migrations and dbt models are read for what they change
//! of a table ([`super::data_changes`]); each table Data Observability watches is then looked up
//! for what depends on it:
//!
//! - the services seen reading and writing it, from their database spans, and for a column
//!   change, how many of each one's queries of the last day name the column;
//! - the tables built from it (lineage);
//! - the data products it is part of, with their owners;
//! - the BI dashboards built on it;
//! - how its copy on staging differs, with its checks run there.
//!
//! A table name several databases hold is narrowed to the ones the repository's own services
//! use, when any does. Read as OneUptime: what a reader may see of the review is decided where it
//! is read.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_ai::production_review::limits::PRODUCTION_REVIEW_LIMITS;
use ou_ai::production_review::report::{
    ProductionReviewDataDashboardJson, ProductionReviewDataImpactJson,
    ProductionReviewDataProductJson, ProductionReviewDataServiceJson,
    ProductionReviewDataTableJson,
};
use ou_code_host::hosts::types::CodeHostChangedFile;
use ou_database_agent::js::js_trim;
use ou_db_ch::query::granules_with_any_attribute_key;
use ou_db_ch::statement::{format_clickhouse_datetime, ParamOptions};
use ou_db_ch::{ChParamType, ClickHouseClient, QuerySettings, Statement};
use ou_model_hooks::feed::names_in_lines;
use serde_json::Value;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::data_changes::{column_pattern, read_data_changes, PullRequestDataChange};
use crate::data_observability::staging_comparison::StagingTableComparison;
use crate::data_observability::table_reads::table_dashboards_as_oneuptime;

/// How far back a service's queries are searched for a changed column.
const COLUMN_QUERY_WINDOW_IN_HOURS: i64 = 24;
/// The dependents of each change kept.
const MAX_TABLES_PER_CHANGE: usize = 3;
const MAX_SERVICES: usize = 10;
const MAX_DOWNSTREAM: usize = 10;
const MAX_DATA_PRODUCTS: i64 = 5;
const MAX_DASHBOARDS: usize = 10;

/// The attributes a client span keeps its statement in (`STATEMENT_TEXT_ATTRIBUTES`).
pub const STATEMENT_TEXT_ATTRIBUTES: &[&str] = &["db.query.text", "db.statement"];

/// A watched table, as the review reads it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WatchedTable {
    pub id: Uuid,
    pub name: String,
    pub schema_name: String,
    pub asset_key: String,
    pub data_store_name: String,
}

/// One usage of a table by a service (`DataAssetUsage`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TableUsage {
    pub service_id: Option<Uuid>,
    pub service_name: String,
    pub access_kind: String,
    pub last_seen_at: Option<DateTime<Utc>>,
}

/// `groupServices`: a table's usages, one row per service - whether it reads, writes, or both.
pub fn group_services(usages: &[TableUsage]) -> Vec<ProductionReviewDataServiceJson> {
    let mut by_service: Vec<(String, ProductionReviewDataServiceJson)> = Vec::new();
    for usage in usages {
        let key = usage.service_id.map_or_else(
            || format!("name:{}", usage.service_name),
            |id| id.to_string(),
        );
        let at = match by_service.iter().position(|(known, _)| *known == key) {
            Some(at) => at,
            None => {
                by_service.push((
                    key,
                    ProductionReviewDataServiceJson {
                        service_id: usage.service_id.map(|id| id.to_string()),
                        name: if usage.service_name.is_empty() {
                            "A service".to_string()
                        } else {
                            usage.service_name.clone()
                        },
                        ..ProductionReviewDataServiceJson::default()
                    },
                ));
                by_service.len() - 1
            }
        };
        let known = &mut by_service[at].1;
        match usage.access_kind.as_str() {
            "Read" => known.reads = true,
            "Write" => known.writes = true,
            _ => {}
        }
        let seen = usage
            .last_seen_at
            .map(|at| at.to_rfc3339_opts(SecondsFormat::Millis, true));
        if let Some(seen) = seen {
            if known.last_seen_at.as_ref().is_none_or(|last| seen > *last) {
                known.last_seen_at = Some(seen);
            }
        }
    }
    by_service.into_iter().map(|(_, service)| service).collect()
}

/// `buildColumnQueryStatement`: the services' client spans of the window whose statement names
/// the table and, as a whole word, the column, counted per service. Only the granules holding a
/// span that keeps a statement are read.
pub fn build_column_query_statement(
    database: &str,
    project_id: Uuid,
    service_ids: &[String],
    table: &str,
    column: &str,
    since: DateTime<Utc>,
) -> Statement {
    let mut statement = Statement::from_sql(
        "SELECT serviceId, count() AS queryCount FROM (SELECT toString(primaryEntityId) AS serviceId, multiIf(attributes['db.query.text'] != '', attributes['db.query.text'], attributes['db.statement']) AS statementText FROM ",
    );
    statement.push_identifier(database);
    statement.push_sql(".");
    statement.push_identifier(ou_telemetry::otlp_codec::TABLE_SPAN_V3);
    statement.push_sql(" WHERE projectId = ");
    statement.push_param(ChParamType::String, project_id.to_string());
    // Written so idx_service_type skips the granules of other types.
    statement.push_sql(" AND assumeNotNull(primaryEntityType) = ");
    statement.push_param(ChParamType::String, "OpenTelemetry".to_string());
    statement.push_sql(" AND kind = ");
    statement.push_param(ChParamType::String, "SPAN_KIND_CLIENT".to_string());
    statement.push_sql(" AND startTime >= ");
    statement.push_param(ChParamType::DateTime, format_clickhouse_datetime(since));
    statement.push_sql(" AND has(");
    statement.push_text_array_param(service_ids, ParamOptions::plain());
    statement.push_sql(", toString(primaryEntityId)) AND ");
    let keys: Vec<String> = STATEMENT_TEXT_ATTRIBUTES
        .iter()
        .map(|key| key.to_string())
        .collect();
    statement.append(&granules_with_any_attribute_key(&keys));
    statement.push_sql(") WHERE statementText != '' AND positionCaseInsensitive(statementText, ");
    statement.push_param(ChParamType::String, table.to_string());
    statement.push_sql(") > 0 AND match(statementText, ");
    statement.push_param(ChParamType::String, column_pattern(column));
    statement.push_sql(") GROUP BY serviceId");
    statement
}

/// What the Data section reads: the project's database, and its analytics.
#[derive(Clone)]
pub struct DataImpactReads {
    pool: PgPool,
    clickhouse: Option<ClickHouseClient>,
    staging: StagingTableComparison,
}

impl std::fmt::Debug for DataImpactReads {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DataImpactReads")
            .field("reads_spans", &self.clickhouse.is_some())
            .finish_non_exhaustive()
    }
}

impl DataImpactReads {
    pub fn new(
        pool: PgPool,
        clickhouse: Option<ClickHouseClient>,
        staging: StagingTableComparison,
    ) -> Self {
        Self {
            pool,
            clickhouse,
            staging,
        }
    }

    /// `find`: the watched tables a pull request's files change, each with what depends on it,
    /// at most `max_data_impacts`.
    pub async fn find(
        &self,
        project_id: Uuid,
        files: &[CodeHostChangedFile],
        service_ids: &[Uuid],
        now: DateTime<Utc>,
    ) -> Result<Vec<ProductionReviewDataImpactJson>, String> {
        let mut impacts = Vec::new();
        for change in read_data_changes(files) {
            if impacts.len() >= PRODUCTION_REVIEW_LIMITS.max_data_impacts {
                break;
            }
            let tables = self
                .find_tables(project_id, &change, service_ids)
                .await
                .map_err(|error| error.to_string())?;
            for table in tables {
                if impacts.len() >= PRODUCTION_REVIEW_LIMITS.max_data_impacts {
                    break;
                }
                impacts.push(
                    self.describe(project_id, &table, &change, now)
                        .await
                        .map_err(|error| error.to_string())?,
                );
            }
        }
        Ok(impacts)
    }

    /// `findTables`: the watched tables a change names - by schema and name, or a Django model's
    /// table.
    pub async fn find_tables(
        &self,
        project_id: Uuid,
        change: &PullRequestDataChange,
        service_ids: &[Uuid],
    ) -> Result<Vec<WatchedTable>, sqlx::Error> {
        let table = change.table.to_lowercase();
        let name_condition = if change.is_model_name {
            r#"CAST("name" AS TEXT) ILIKE $2"#
        } else {
            r#"LOWER("name") = $2"#
        };
        let name_value = if change.is_model_name {
            format!("%{}%", escape_like(&js_trim(&table).to_lowercase()))
        } else {
            js_trim(&change.table).to_lowercase()
        };
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT "_id", "name", "schemaName", "assetKey", "dataStoreName" FROM "DataAsset"
               WHERE "projectId" = $1 AND "isDropped" = false AND {name_condition}
                 AND "deletedAt" IS NULL
               ORDER BY "rowCount" DESC
               LIMIT 50"#
        )))
        .bind(project_id)
        .bind(name_value)
        .fetch_all(&self.pool)
        .await?;
        let candidates: Vec<WatchedTable> = rows
            .iter()
            .filter_map(|row| {
                let text = |column: &str| {
                    row.try_get::<Option<String>, _>(column)
                        .ok()
                        .flatten()
                        .unwrap_or_default()
                };
                Some(WatchedTable {
                    id: row.try_get("_id").ok()?,
                    name: text("name"),
                    schema_name: text("schemaName"),
                    asset_key: text("assetKey"),
                    data_store_name: text("dataStoreName"),
                })
            })
            .collect();
        let named: Vec<WatchedTable> = candidates
            .into_iter()
            .filter(|asset| {
                let name = asset.name.to_lowercase();
                if change.is_model_name {
                    return name == table || name.ends_with(&format!("_{table}"));
                }
                name == table
                    && change.schema.as_deref().is_none_or(|schema| {
                        schema.is_empty()
                            || asset.schema_name.to_lowercase() == schema.to_lowercase()
                    })
            })
            .collect();
        if named.len() <= 1 {
            return Ok(named);
        }
        // Several databases hold a table of that name: the ones this repository's services use.
        if !service_ids.is_empty() {
            let ids: Vec<Uuid> = named.iter().map(|asset| asset.id).collect();
            let used: Vec<Option<Uuid>> = sqlx::query_scalar(
                r#"SELECT "dataAssetId" FROM "DataAssetUsage"
                   WHERE "projectId" = $1 AND "dataAssetId" = ANY($2) AND "serviceId" = ANY($3)
                     AND "deletedAt" IS NULL
                   ORDER BY "createdAt" DESC
                   LIMIT 100"#,
            )
            .bind(project_id)
            .bind(&ids)
            .bind(service_ids)
            .fetch_all(&self.pool)
            .await?;
            let used: HashSet<Uuid> = used.into_iter().flatten().collect();
            let ours: Vec<WatchedTable> = named
                .iter()
                .filter(|asset| used.contains(&asset.id))
                .cloned()
                .collect();
            if !ours.is_empty() {
                return Ok(ours.into_iter().take(MAX_TABLES_PER_CHANGE).collect());
            }
        }
        // A Django model's table is a guess by name: only when one table fits.
        Ok(if change.is_model_name {
            Vec::new()
        } else {
            named.into_iter().take(MAX_TABLES_PER_CHANGE).collect()
        })
    }

    /// `describe`: one table's change, and what depends on it.
    pub async fn describe(
        &self,
        project_id: Uuid,
        asset: &WatchedTable,
        change: &PullRequestDataChange,
        now: DateTime<Utc>,
    ) -> Result<ProductionReviewDataImpactJson, sqlx::Error> {
        let usages: Vec<TableUsage> = sqlx::query(
            r#"SELECT "serviceId", "serviceName", "accessKind", "lastSeenAt" FROM "DataAssetUsage"
               WHERE "projectId" = $1 AND "dataAssetId" = $2 AND "deletedAt" IS NULL
               ORDER BY "callCount" DESC
               LIMIT 100"#,
        )
        .bind(project_id)
        .bind(asset.id)
        .fetch_all(&self.pool)
        .await?
        .iter()
        .map(|row| TableUsage {
            service_id: row.try_get::<Option<Uuid>, _>("serviceId").ok().flatten(),
            service_name: row
                .try_get::<Option<String>, _>("serviceName")
                .ok()
                .flatten()
                .unwrap_or_default(),
            access_kind: row
                .try_get::<Option<String>, _>("accessKind")
                .ok()
                .flatten()
                .unwrap_or_default(),
            last_seen_at: row
                .try_get::<Option<DateTime<Utc>>, _>("lastSeenAt")
                .ok()
                .flatten(),
        })
        .collect();
        let edges = sqlx::query(
            r#"SELECT l."downstreamDataAssetId", d."assetKey", d."name"
               FROM "DataAssetLineage" l
               LEFT JOIN "DataAsset" d ON d."_id" = l."downstreamDataAssetId" AND d."deletedAt" IS NULL
               WHERE l."projectId" = $1 AND l."upstreamDataAssetId" = $2
                 AND l."downstreamDataAssetId" IS NOT NULL AND l."deletedAt" IS NULL
               ORDER BY l."lastSeenAt" DESC
               LIMIT 100"#,
        )
        .bind(project_id)
        .bind(asset.id)
        .fetch_all(&self.pool)
        .await?;
        let products = sqlx::query(
            r#"SELECT p."_id", p."name", t."name" AS "teamName", p."ownerUserId"
               FROM "DataProduct" p
               LEFT JOIN "Team" t ON t."_id" = p."ownerTeamId" AND t."deletedAt" IS NULL
               WHERE p."projectId" = $1 AND p."deletedAt" IS NULL
                 AND p."_id" IN (SELECT "dataProductId" FROM "DataProductDataAsset" WHERE "dataAssetId" = $2)
               ORDER BY p."createdAt" DESC
               LIMIT $3"#,
        )
        .bind(project_id)
        .bind(asset.id)
        .bind(MAX_DATA_PRODUCTS)
        .fetch_all(&self.pool)
        .await?;
        // As a chat line names them: a review is read by whoever may read the pull request.
        let owner_of = |product: &sqlx::postgres::PgRow| {
            product
                .try_get::<Option<Uuid>, _>("ownerUserId")
                .ok()
                .flatten()
        };
        let owners: Vec<Uuid> = products.iter().filter_map(owner_of).collect();
        let people = names_in_lines(&self.pool, project_id, &owners).await?;
        let mut services = group_services(&usages);
        let dashboards = table_dashboards_as_oneuptime(&self.pool, project_id, asset.id)
            .await
            .unwrap_or_default();
        if let Some(column) = change.column.as_deref().filter(|_| !services.is_empty()) {
            let service_ids: Vec<String> = services
                .iter()
                .filter_map(|service| service.service_id.clone())
                .filter(|id| !id.is_empty())
                .collect();
            let table = if asset.name.is_empty() {
                change.table.as_str()
            } else {
                asset.name.as_str()
            };
            let counts = self
                .count_column_queries(project_id, &service_ids, table, column, now)
                .await;
            for service in &mut services {
                if let Some(count) = service
                    .service_id
                    .as_ref()
                    .and_then(|id| counts.as_ref().and_then(|counts| counts.get(id)))
                {
                    service.column_query_count = Some(*count);
                }
            }
            // The services whose queries name the column first.
            services.sort_by(|a, b| {
                b.column_query_count
                    .unwrap_or(0)
                    .cmp(&a.column_query_count.unwrap_or(0))
            });
        }
        let mut downstream: Vec<ProductionReviewDataTableJson> = Vec::new();
        let mut downstream_ids: HashSet<Uuid> = HashSet::new();
        for edge in &edges {
            let Ok(Some(id)) = edge.try_get::<Option<Uuid>, _>("downstreamDataAssetId") else {
                continue;
            };
            if id == asset.id || !downstream_ids.insert(id) {
                continue;
            }
            if downstream.len() < MAX_DOWNSTREAM {
                let text = |column: &str| {
                    edge.try_get::<Option<String>, _>(column)
                        .ok()
                        .flatten()
                        .filter(|text| !text.is_empty())
                };
                downstream.push(ProductionReviewDataTableJson {
                    data_asset_id: id.to_string(),
                    table: text("assetKey")
                        .or_else(|| text("name"))
                        .unwrap_or_else(|| id.to_string()),
                });
            }
        }
        let staging = self.staging.compare(project_id, asset).await;
        let first_of = |values: [&str; 3]| {
            values
                .into_iter()
                .find(|value| !value.is_empty())
                .unwrap_or_default()
                .to_string()
        };
        Ok(ProductionReviewDataImpactJson {
            data_asset_id: asset.id.to_string(),
            table: first_of([&asset.asset_key, &asset.name, &change.table]),
            store_name: asset.data_store_name.clone(),
            change: change.change,
            column: change.column.clone(),
            new_name: change.new_name.clone(),
            path: change.path.clone(),
            services: services.into_iter().take(MAX_SERVICES).collect(),
            downstream_tables: downstream,
            downstream_count: u64::try_from(downstream_ids.len()).unwrap_or(0),
            data_products: products
                .iter()
                .filter_map(|product| {
                    let text = |column: &str| {
                        product
                            .try_get::<Option<String>, _>(column)
                            .ok()
                            .flatten()
                            .filter(|text| !text.is_empty())
                    };
                    let owner =
                        text("teamName").or_else(|| people.get(&owner_of(product)?).cloned());
                    Some(ProductionReviewDataProductJson {
                        data_product_id: product.try_get::<Uuid, _>("_id").ok()?.to_string(),
                        name: text("name").unwrap_or_default(),
                        owner,
                    })
                })
                .collect(),
            dashboards: Some(
                dashboards
                    .iter()
                    .take(MAX_DASHBOARDS)
                    .map(|dashboard| {
                        let text = |key: &str| {
                            dashboard
                                .get(key)
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_string()
                        };
                        ProductionReviewDataDashboardJson {
                            data_dashboard_id: text("dataDashboardId"),
                            name: text("name"),
                            tool: text("tool"),
                            url: Some(text("url")).filter(|url| !url.is_empty()),
                        }
                    })
                    .collect(),
            ),
            staging,
        })
    }

    /// `countColumnQueries`: how many of each service's queries of the last day name the column,
    /// from the statements its database spans carry - none when they could not be read.
    async fn count_column_queries(
        &self,
        project_id: Uuid,
        service_ids: &[String],
        table: &str,
        column: &str,
        now: DateTime<Utc>,
    ) -> Option<HashMap<String, u64>> {
        if service_ids.is_empty() {
            return Some(HashMap::new());
        }
        let clickhouse = self.clickhouse.as_ref()?;
        let statement = build_column_query_statement(
            clickhouse.database(),
            project_id,
            service_ids,
            table,
            column,
            now - Duration::hours(COLUMN_QUERY_WINDOW_IN_HOURS),
        );
        let rows = clickhouse
            .query_statement_json_values(&statement, &QuerySettings::interactive())
            .await
            .ok()?;
        let mut counts = HashMap::new();
        for row in rows {
            let count = match row.get("queryCount") {
                Some(Value::Number(number)) => number.as_f64(),
                Some(Value::String(text)) => text.trim().parse::<f64>().ok(),
                _ => None,
            };
            if let Some(count) = count.filter(|count| count.is_finite() && *count > 0.0) {
                let service = row
                    .get("serviceId")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                counts.insert(service, count.floor() as u64);
            }
        }
        Some(counts)
    }
}

/// `escapeLikePattern`.
fn escape_like(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        if matches!(character, '\\' | '%' | '_') {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_observability::collection::DatabaseHostGuard;
    use async_trait::async_trait;
    use chrono::TimeZone;
    use ou_ai::production_review::report::ProductionReviewDataChange;

    #[derive(Debug)]
    struct AllowAnyHost;

    #[async_trait]
    impl DatabaseHostGuard for AllowAnyHost {
        async fn refusal(&self, _host: &str) -> Option<String> {
            None
        }
    }

    #[test]
    fn group_services_escape_like_and_column_query_statement_work() {
        let s1 = Uuid::new_v4();
        let t1 = Utc.with_ymd_and_hms(2026, 6, 1, 10, 0, 0).single();
        let t2 = Utc.with_ymd_and_hms(2026, 6, 1, 12, 0, 0).single();
        let grouped = group_services(&[
            TableUsage {
                service_id: Some(s1),
                service_name: "checkout".into(),
                access_kind: "Read".into(),
                last_seen_at: t1,
            },
            TableUsage {
                service_id: Some(s1),
                service_name: "checkout".into(),
                access_kind: "Write".into(),
                last_seen_at: t2,
            },
            TableUsage {
                service_id: None,
                service_name: "".into(),
                access_kind: "Other".into(),
                last_seen_at: None,
            },
        ]);
        assert_eq!(grouped.len(), 2);
        assert!(grouped[0].reads && grouped[0].writes);
        assert_eq!(
            grouped[0].last_seen_at.as_deref(),
            Some("2026-06-01T12:00:00.000Z")
        );
        assert_eq!(grouped[1].name, "A service");
        assert!(!grouped[1].reads && !grouped[1].writes);

        assert_eq!(escape_like(r"a_b%c\d"), r"a\_b\%c\\d");

        let proj = Uuid::new_v4();
        let stmt = build_column_query_statement(
            "oneuptime",
            proj,
            &[s1.to_string()],
            "orders",
            "legacy_code",
            Utc::now(),
        );
        let sql = format!("{stmt:?}");
        assert!(sql.contains("SPAN_KIND_CLIENT"), "{sql}");
        assert!(sql.contains("positionCaseInsensitive"), "{sql}");
    }

    #[tokio::test]
    async fn live_pg_ch_data_impact_reads_finds_tables_usages_lineage_products_and_column_counts(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_pg_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let ch_fixture =
            ou_db_ch::testing::fresh_clickhouse_tables(&[ou_telemetry::otlp_codec::TABLE_SPAN_V3])
                .await?;
        let ch_client = ch_fixture.as_ref().map(|(_, c)| c.clone());

        let project_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
               VALUES ($1, 1, 'Impact Co', $2)"#,
        )
        .bind(project_id)
        .bind(format!("impact-{}", project_id.simple()))
        .execute(&pool)
        .await?;

        let svc_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
               VALUES ($1, 1, $2, 'billing-api', $3)"#,
        )
        .bind(svc_id)
        .bind(project_id)
        .bind(format!("billing-{}", svc_id.simple()))
        .execute(&pool)
        .await?;

        let team_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
               VALUES ($1, 1, $2, 'Data Eng', $3)"#,
        )
        .bind(team_id)
        .bind(project_id)
        .bind(format!("data-eng-{}", team_id.simple()))
        .execute(&pool)
        .await?;

        // Two tables named `orders` across two databases so service_ids disambiguation runs,
        // plus one downstream table in lineage, plus a DataProduct owning the primary table.
        let asset_primary = Uuid::new_v4();
        let asset_other = Uuid::new_v4();
        let ds_prod = Uuid::new_v4();
        let ds_bi = Uuid::new_v4();
        for (dsid, name, skey) in [
            (ds_prod, "prod-pg", "postgres:prod-pg"),
            (ds_bi, "bi-pg", "postgres:bi-pg"),
        ] {
            sqlx::query(
                r#"INSERT INTO "DataStore"
                     ("_id", "version", "projectId", "name", "kind", "storeKey", "sensitivity", "exposure")
                   VALUES ($1, 1, $2, $3, 'PostgreSQL', $4, 'Internal', 'Private')"#,
            )
            .bind(dsid)
            .bind(project_id)
            .bind(name)
            .bind(skey)
            .execute(&pool)
            .await?;
        }
        let asset_down = Uuid::new_v4();
        for (aid, dsid, name, schema, key, store, rows) in [
            (
                asset_primary,
                ds_prod,
                "orders",
                "public",
                "prod.public.orders",
                "prod-pg",
                5000_i64,
            ),
            (
                asset_other,
                ds_bi,
                "orders",
                "public",
                "analytics.public.orders",
                "bi-pg",
                1000_i64,
            ),
            (
                asset_down,
                ds_prod,
                "orders_summary",
                "public",
                "prod.public.orders_summary",
                "prod-pg",
                200_i64,
            ),
        ] {
            sqlx::query(
                r#"INSERT INTO "DataAsset"
                     ("_id", "version", "projectId", "dataStoreId", "name", "schemaName", "assetKey",
                      "dataStoreName", "rowCount", "isDropped")
                   VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, FALSE)"#,
            )
            .bind(aid)
            .bind(project_id)
            .bind(dsid)
            .bind(name)
            .bind(schema)
            .bind(key)
            .bind(store)
            .bind(rows)
            .execute(&pool)
            .await?;
        }

        // Only asset_primary is used by svc_id -> narrows to asset_primary!
        let now = Utc::now();
        sqlx::query(
            r#"INSERT INTO "DataAssetUsage"
                 ("_id", "version", "projectId", "dataAssetId", "dataStoreId", "serviceId",
                  "serviceName", "accessKind", "usageKey", "callCount", "firstSeenAt", "lastSeenAt")
               VALUES ($1, 1, $2, $3, $4, $5, 'billing-api', 'Read', 'uk-billing-orders', 42, $6, $6)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(asset_primary)
        .bind(ds_prod)
        .bind(svc_id)
        .bind(now)
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "DataAssetLineage"
                 ("_id", "version", "projectId", "upstreamDataAssetId",
                  "downstreamDataAssetId", "edgeKey", "firstSeenAt", "lastSeenAt")
               VALUES ($1, 1, $2, $3, $4, 'edge-orders-summary', $5, $5)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(asset_primary)
        .bind(asset_down)
        .bind(now)
        .execute(&pool)
        .await?;

        let product_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "DataProduct"
                 ("_id", "version", "projectId", "name", "ownerTeamId", "createdAt")
               VALUES ($1, 1, $2, 'Revenue Mart', $3, now())"#,
        )
        .bind(product_id)
        .bind(project_id)
        .bind(team_id)
        .execute(&pool)
        .await?;
        // An older one, of somebody who gave no name.
        let (ada, her_product) = (Uuid::new_v4(), Uuid::new_v4());
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "email", "slug")
               VALUES ($1, 1, 'ada@acme.test', 'ada')"#,
        )
        .bind(ada)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "DataProduct"
                 ("_id", "version", "projectId", "name", "ownerUserId", "createdAt")
               VALUES ($1, 1, $2, 'Orders Mart', $3, now() - INTERVAL '1 day')"#,
        )
        .bind(her_product)
        .bind(project_id)
        .bind(ada)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "DataProductDataAsset" ("dataProductId", "dataAssetId")
               VALUES ($1, $3), ($2, $3)"#,
        )
        .bind(product_id)
        .bind(her_product)
        .bind(asset_primary)
        .execute(&pool)
        .await?;

        // Seed ClickHouse SpanItemV3 row referencing `orders.legacy_code`
        if let Some(ref ch) = ch_client {
            let at_start = (now - Duration::minutes(5))
                .format("%Y-%m-%d %H:%M:%S")
                .to_string();
            let at_end = (now - Duration::minutes(4))
                .format("%Y-%m-%d %H:%M:%S")
                .to_string();
            ch.execute(&format!(
                "INSERT INTO SpanItemV3 (projectId, primaryEntityId, primaryEntityType, traceId, spanId, name, kind, startTime, endTime, durationUnixNano, attributes, attributeKeys, retentionDate, _id, createdAt) \
                 VALUES ('{project_id}', '{svc_id}', 'OpenTelemetry', 'trace-impact-1', 'span-impact-1', 'SELECT orders', 'SPAN_KIND_CLIENT', \
                         toDateTime64('{at_start}', 9), toDateTime64('{at_end}', 9), 1000000, \
                         map('db.query.text', 'SELECT legacy_code FROM orders'), ['db.query.text'], \
                         now() + INTERVAL 30 DAY, toString(generateUUIDv4()), now())"
            ))
            .await?;
        }

        let staging = StagingTableComparison::new(
            pool.clone(),
            std::sync::Arc::new(AllowAnyHost),
            "test-secret",
            None,
        );
        let reads = DataImpactReads::new(pool.clone(), ch_client.clone(), staging);
        assert!(format!("{reads:?}").contains("DataImpactReads"));

        let files = vec![CodeHostChangedFile {
            filename: "migrations/001_drop_legacy.sql".into(),
            previous_filename: None,
            status: "added".into(),
            additions: 1,
            deletions: 0,
            patch: Some(
                "@@ -0,0 +1 @@\n+ALTER TABLE public.orders DROP COLUMN legacy_code;".into(),
            ),
        }];
        let impacts = reads
            .find(project_id, &files, &[svc_id], now)
            .await
            .map_err(|e| format!("find failed: {e}"))?;
        assert_eq!(impacts.len(), 1);
        assert_eq!(impacts[0].data_asset_id, asset_primary.to_string());
        assert_eq!(impacts[0].table, "prod.public.orders");
        assert_eq!(impacts[0].services.len(), 1);
        assert_eq!(impacts[0].downstream_count, 1);
        assert_eq!(
            impacts[0].downstream_tables[0].table,
            "prod.public.orders_summary"
        );
        let owners = impacts[0].data_products.iter();
        let owners: Vec<Option<&str>> = owners.map(|product| product.owner.as_deref()).collect();
        assert_eq!(owners, [Some("Data Eng"), Some("ada")]);
        if ch_client.is_some() {
            assert_eq!(impacts[0].services[0].column_query_count, Some(1));
        }

        // Without service_ids, both matching tables are returned (for non-model change),
        // while Django model name returns empty when ambiguous!
        let change_sql = PullRequestDataChange {
            path: "m.sql".into(),
            change: ProductionReviewDataChange::DropColumn,
            schema: Some("public".into()),
            table: "orders".into(),
            column: Some("legacy_code".into()),
            new_name: None,
            is_model_name: false,
        };
        assert_eq!(
            reads.find_tables(project_id, &change_sql, &[]).await?.len(),
            2
        );
        let change_model = PullRequestDataChange {
            is_model_name: true,
            schema: None,
            ..change_sql
        };
        assert!(reads
            .find_tables(project_id, &change_model, &[])
            .await?
            .is_empty());
        Ok(())
    }
}
