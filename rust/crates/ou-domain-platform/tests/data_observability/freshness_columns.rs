//! Tables whose change time comes from a column of their own, more of them in one database than
//! a collection reads.

use std::collections::{BTreeSet, HashSet};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use ou_cache::LocalCacheBackend;
use ou_database_agent::work::{DatabaseAgentDataObservabilityPosture, DatabaseAgentEngine};
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_platform::data_observability::check_planner::plan_due_checks;
use ou_domain_platform::data_observability::database_agents::{
    accept_result, hand_out_work, AgentCollectContext, AuthenticatedDatabaseAgent,
    DATABASE_SERVER_RESOURCE_TYPE,
};
use ou_domain_platform::data_observability::table_health_ingest::NoWatchedTableLimit;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::support::{at, database, project, run, Logged, RecordingWriter, TestResult};

const TABLES: i32 = 120;

/// A database that a Database Agent reads, and its 120 tables, `t1` to `t120`: the column
/// `updated_at` of each says when it changed, at the last collection three days ago.
struct Watched {
    project_id: Uuid,
    store_id: Uuid,
    agent: AuthenticatedDatabaseAgent,
    service: PgService,
    cache: LocalCacheBackend,
}

async fn watched(pool: &PgPool) -> TestResult<Watched> {
    let [project_id, store_id, server_id] = [(); 3].map(|()| Uuid::new_v4());
    project(pool, project_id).await?;
    sqlx::query(
        r#"INSERT INTO "DatabaseServer" (_id, version, "projectId", name, slug,
                                         "databaseIdentifier", "dbSystem")
           VALUES ($1, 1, $2, 'pg-1', 'pg-1', 'pg-1', 'postgresql')"#,
    )
    .bind(server_id)
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataStore" (_id, version, "projectId", name, "storeKey", kind,
                                    "isTableHealthEnabled", "tableHealthDatabaseServerId",
                                    "tableHealthDatabaseName")
           VALUES ($1, 1, $2, 'Shop', 'shop', 'PostgreSQL', true, $3, 'shop')"#,
    )
    .bind(store_id)
    .bind(project_id)
    .bind(server_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataAsset" (version, "projectId", "dataStoreId", "assetKey", "schemaName",
                                    name, "freshnessColumn", "lastChangedAt")
           SELECT 1, $1, $2, 'public.t' || n, 'public', 't' || n, 'updated_at',
                  now() - interval '3 days'
           FROM generate_series(1, $3) n"#,
    )
    .bind(project_id)
    .bind(store_id)
    .bind(TABLES)
    .execute(pool)
    .await?;
    Ok(Watched {
        project_id,
        store_id,
        agent: AuthenticatedDatabaseAgent {
            id: Uuid::new_v4(),
            project_id,
            resource_id: Some(server_id),
            resource_type: DATABASE_SERVER_RESOURCE_TYPE.to_string(),
            posture: Some(DatabaseAgentDataObservabilityPosture {
                is_on: true,
                setting: None,
                off_reason: None,
                engine: Some(DatabaseAgentEngine::Postgresql),
                runs_checks: true,
                runs_custom_sql: false,
                work_version: 2,
            }),
        },
        service: PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ),
        cache: LocalCacheBackend::new(16),
    })
}

#[tokio::test]
async fn every_freshness_column_has_its_turn() -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    let watched = watched(&pool).await?;
    // The tables that a collection at `now` reads, and how many it leaves.
    let collection = async |engine: &str, now: DateTime<Utc>| -> TestResult<(Vec<String>, usize)> {
        let (pool, service, cache) = (&pool, &watched.service, &watched.cache);
        let plan = plan_due_checks(pool, service, cache, watched.store_id, engine, now).await?;
        let (read, left): (Vec<_>, Vec<_>) = plan
            .freshness_reads
            .into_iter()
            .partition(|planned| planned.sql.is_some());
        let read = read.into_iter().map(|planned| planned.table_key).collect();
        Ok((read, left.len()))
    };
    let (logged, _listening) = Logged::start();
    let mut had_their_turn = BTreeSet::new();
    for _ in 0..3 {
        let (read, left) = collection("postgresql", Utc::now()).await?;
        assert_eq!((read.len(), left), (50, 70));
        had_their_turn.extend(read);
    }
    assert_eq!(had_their_turn.len(), 120);
    assert!(
        logged
            .at("INFO")
            .iter()
            .any(|line| line.contains("70 of 120 are left for the next collection")),
        "{:?}",
        logged.at("INFO")
    );

    // BigQuery bills by what is read: it is read once an hour, and no table loses its turn at
    // the collections in between.
    let mut had_their_turn = BTreeSet::new();
    for hour in ["2026-12-24T10", "2026-12-24T11", "2026-12-24T12"] {
        let (read, left) = collection("bigquery", at(&format!("{hour}:01:00Z"))).await?;
        assert_eq!((read.len(), left), (50, 70));
        had_their_turn.extend(read);
        let (read, left) = collection("bigquery", at(&format!("{hour}:31:00Z"))).await?;
        assert_eq!((read.len(), left), (0, 120));
    }
    assert_eq!(had_their_turn.len(), 120);
    Ok(())
}

/// The database says that every table was written to a moment ago, their columns that nothing
/// new came for two days. That is what a late table looks like, also while others are read.
#[tokio::test]
async fn a_table_that_was_not_read_keeps_its_time() -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    let watched = watched(&pool).await?;
    let writer = RecordingWriter::default();
    let ctx = AgentCollectContext {
        pool: &pool,
        service: &watched.service,
        cache: &watched.cache,
        writer: &writer,
        watched_tables: &NoWatchedTableLimit,
    };
    for days_since_change in [
        vec![(2, 50), (3, 70)],
        vec![(2, 100), (3, 20)],
        vec![(2, 120)],
    ] {
        let work = hand_out_work(&ctx, &watched.agent).await?;
        let [work] = work.as_slice() else {
            return Err(format!("{work:?}").into());
        };
        let asked: HashSet<&str> = work
            .freshness_reads
            .iter()
            .map(|read| read.table_name.as_str())
            .collect();
        assert_eq!(asked.len(), 50);
        let tables: Vec<Value> = (1..=TABLES)
            .map(|n| {
                let name = format!("t{n}");
                let is_read = asked.contains(name.as_str());
                json!({
                    "schema": "public",
                    "name": name,
                    "kind": "Table",
                    "estimatedRows": 42,
                    "columns": [],
                    "secondsSinceChange": if is_read { 2 * 24 * 60 * 60 } else { 5 },
                    "isChangeTimeFromData": is_read,
                })
            })
            .collect();
        let report = json!({
            "dataStoreId": watched.store_id.to_string(),
            "snapshot": { "engine": "postgresql", "isComplete": true, "tables": tables },
        });
        let accepted = accept_result(&ctx, &watched.agent, &report).await?;
        assert!(accepted.is_ok(), "{accepted:?}");
        let found: Vec<(i64, i64)> = sqlx::query_as(
            r#"SELECT round(extract(epoch FROM now() - "lastChangedAt") / 86400)::bigint AS days,
                      count(*)
               FROM "DataAsset" WHERE "projectId" = $1 GROUP BY days ORDER BY days"#,
        )
        .bind(watched.project_id)
        .fetch_all(&pool)
        .await?;
        assert_eq!(found, days_since_change);
        // Due again.
        run(
            &pool,
            r#"UPDATE "DataStore" SET "nextTableHealthCollectionAt" = NULL"#,
        )
        .await?;
    }
    Ok(())
}
