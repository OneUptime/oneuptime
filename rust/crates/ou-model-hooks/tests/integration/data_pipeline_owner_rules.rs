//! A data pipeline's owner rules, applied when OneUptime first sees the pipeline
//! (`ou_model_hooks::resource_rules`, #14522, #15340), through the service a create runs
//! through, over a real PostgreSQL holding the Node release's schema (`OU_TEST_PG_URL`; skipped
//! without it unless `OU_TEST_REQUIRE_SERVICES=1`): the owners a matching rule names are added,
//! told or not as the rule says, once each; the people and teams that are not the project's are
//! skipped; a rule that is off or does not match adds nobody.

use ou_db_pg::{
    find_table, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor,
};
use ou_model_hooks::resource_rules::{apply_rules_to_new_resource, ruled_resource};
use ou_model_hooks::{register_model_hooks, DashboardUrl, ModelHookDeps};
use ou_testkit::TestPgDatabase;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const OTHER_PROJECT: &str = "11111111-1111-4111-8111-111111111112";
/// Members of the project.
const ADA: &str = "a0000000-0000-4000-8000-000000000001";
const BO: &str = "a0000000-0000-4000-8000-000000000002";
/// Invited, not a member yet.
const CY: &str = "a0000000-0000-4000-8000-000000000003";
/// A member, named only by a rule that is off.
const DEE: &str = "a0000000-0000-4000-8000-000000000004";
/// A member, named only by a rule that does not match.
const EVE: &str = "a0000000-0000-4000-8000-000000000005";
const SRE: &str = "33333333-3333-4333-8333-333333333333";
/// A team of another project.
const OTHERS: &str = "33333333-3333-4333-8333-333333333334";

async fn execute(pool: &PgPool, sql: &str) -> TestResult {
    sqlx::query(sqlx::AssertSqlSafe(sql)).execute(pool).await?;
    Ok(())
}

/// A database copied from Node's baseline, holding the project, its people and teams, and its
/// pipeline owner rules.
async fn database() -> TestResult<Option<(TestPgDatabase, PgPool)>> {
    let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let mut statements = vec![
        format!("INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{PROJECT}', 1, 'Acme', 'acme')"),
        format!("INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{OTHER_PROJECT}', 1, 'Other', 'other')"),
        format!("INSERT INTO \"Team\" (_id, version, \"projectId\", name, slug) VALUES ('{SRE}', 1, '{PROJECT}', 'SRE', 'sre')"),
        format!("INSERT INTO \"Team\" (_id, version, \"projectId\", name, slug) VALUES ('{OTHERS}', 1, '{OTHER_PROJECT}', 'Others', 'others')"),
    ];
    for (user, name, accepted) in [
        (ADA, "Ada", true),
        (BO, "Bo", true),
        (CY, "Cy", false),
        (DEE, "Dee", true),
        (EVE, "Eve", true),
    ] {
        statements.push(format!("INSERT INTO \"User\" (_id, version, name, email, slug) VALUES ('{user}', 1, '{name}', '{name}@example.com', '{name}')"));
        statements.push(format!("INSERT INTO \"TeamMember\" (version, \"projectId\", \"teamId\", \"userId\", \"hasAcceptedInvitation\") VALUES (1, '{PROJECT}', '{SRE}', '{user}', {accepted})"));
    }
    for sql in statements {
        execute(&pool, &sql).await?;
    }
    Ok(Some((database, pool)))
}

/// A pipeline owner rule of the project, with its people and teams.
#[allow(clippy::too_many_arguments)]
async fn insert_rule(
    pool: &PgPool,
    name: &str,
    enabled: bool,
    notify: bool,
    name_pattern: Option<&str>,
    criteria: Option<Value>,
    users: &[&str],
    teams: &[&str],
) -> TestResult {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataPipelineOwnerRule" (_id, version, "projectId", name, "isEnabled", "notifyOwners", "nameRegexPattern", criteria) VALUES ($1, 1, $2::uuid, $3, $4, $5, $6, $7)"#,
    )
    .bind(id)
    .bind(PROJECT)
    .bind(name)
    .bind(enabled)
    .bind(notify)
    .bind(name_pattern)
    .bind(criteria)
    .execute(pool)
    .await?;
    for user in users {
        sqlx::query(r#"INSERT INTO "DataPipelineOwnerRuleUser" ("dataPipelineOwnerRuleId", "userId") VALUES ($1, $2::uuid)"#)
            .bind(id)
            .bind(*user)
            .execute(pool)
            .await?;
    }
    for team in teams {
        sqlx::query(r#"INSERT INTO "DataPipelineOwnerRuleTeam" ("dataPipelineOwnerRuleId", "teamId") VALUES ($1, $2::uuid)"#)
            .bind(id)
            .bind(*team)
            .execute(pool)
            .await?;
    }
    Ok(())
}

/// A `PgService` on `pool` running this crate's hooks.
fn service(pool: &PgPool) -> TestResult<PgService> {
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &ModelHookDeps::default().with_postgres(pool.clone()),
    )?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    ))
}

/// The pipeline's owners of `owner_table` by `column`: each id, and whether it was told.
async fn owners(
    pool: &PgPool,
    owner_table: &str,
    column: &str,
    pipeline: &str,
) -> TestResult<Vec<(String, bool)>> {
    let sql = format!(
        "SELECT \"{column}\"::text AS owner, \"isOwnerNotified\" AS told FROM \"{owner_table}\" WHERE \"dataPipelineId\" = '{pipeline}' AND \"deletedAt\" IS NULL ORDER BY \"{column}\""
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .fetch_all(pool)
        .await?;
    let mut found = Vec::new();
    for row in rows {
        found.push((row.try_get("owner")?, row.try_get("told")?));
    }
    Ok(found)
}

/// Creates the pipeline `namespace`/`name` as OneUptime's ingest does, through the service.
async fn create_pipeline(service: &PgService, namespace: &str, name: &str) -> TestResult<String> {
    let table = find_table("DataPipeline").ok_or("no DataPipeline")?;
    let mut row = Map::new();
    row.insert("projectId".to_string(), json!(PROJECT));
    row.insert("jobNamespace".to_string(), json!(namespace));
    row.insert("jobName".to_string(), json!(name));
    row.insert(
        "pipelineKey".to_string(),
        json!(format!("{namespace}/{name}")),
    );
    let created = service
        .create(table, row, &InteractionProps::root(), Vec::new())
        .await?;
    Ok(created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("the pipeline has no id")?
        .to_string())
}

#[tokio::test]
async fn a_new_pipeline_gets_the_owners_its_project_s_matching_rules_name() -> TestResult {
    let Some((_database, pool)) = database().await? else {
        return Ok(());
    };
    // Telling its owners, by a pattern of the job's name: Ada, Cy (not a member), SRE, and a
    // team of another project.
    insert_rule(
        &pool,
        "Orders",
        true,
        true,
        Some("ORDERS"),
        None,
        &[ADA, CY],
        &[SRE, OTHERS],
    )
    .await?;
    // Not telling them, by a condition on the namespace that takes the pattern over: Bo, and
    // Ada again - whom the telling rule adds, told.
    let starts_with_airflow = json!({
        "schemaVersion": 1,
        "filterCondition": "All",
        "filters": [{"field": "namespaceRegexPattern", "operator": "StartsWith", "value": "airflow"}],
    });
    insert_rule(
        &pool,
        "Airflow",
        true,
        false,
        Some("never-matches"),
        Some(starts_with_airflow),
        &[BO, ADA],
        &[],
    )
    .await?;
    // Off.
    insert_rule(&pool, "Off", false, true, None, None, &[DEE], &[]).await?;
    // Not matching.
    insert_rule(
        &pool,
        "Billing",
        true,
        true,
        Some("^billing"),
        None,
        &[EVE],
        &[],
    )
    .await?;

    let service = service(&pool)?;
    let pipeline = create_pipeline(&service, "airflow://prod", "daily_orders").await?;
    assert_eq!(
        owners(&pool, "DataPipelineOwnerUser", "userId", &pipeline).await?,
        vec![(ADA.to_string(), false), (BO.to_string(), true)]
    );
    assert_eq!(
        owners(&pool, "DataPipelineOwnerTeam", "teamId", &pipeline).await?,
        vec![(SRE.to_string(), false)]
    );

    // Applied again (another ingest naming it), nobody is added twice and non-project owners stay excluded.
    let kind = ruled_resource("DataPipeline").ok_or("DataPipeline ruled resource missing")?;
    apply_rules_to_new_resource(
        &pool,
        &service,
        &DashboardUrl::default(),
        kind,
        Uuid::parse_str(PROJECT)?,
        Uuid::parse_str(&pipeline)?,
    )
    .await?;
    assert_eq!(
        owners(&pool, "DataPipelineOwnerUser", "userId", &pipeline).await?,
        vec![(ADA.to_string(), false), (BO.to_string(), true)]
    );
    assert_eq!(
        owners(&pool, "DataPipelineOwnerTeam", "teamId", &pipeline).await?,
        vec![(SRE.to_string(), false)]
    );

    // A pipeline no rule matches gets no owner.
    let other = create_pipeline(&service, "dagster://dev", "export_billing").await?;
    assert_eq!(
        owners(&pool, "DataPipelineOwnerUser", "userId", &other).await?,
        Vec::new()
    );
    Ok(())
}

#[tokio::test]
async fn a_project_without_rules_gives_its_pipelines_no_owner() -> TestResult {
    let Some((_database, pool)) = database().await? else {
        return Ok(());
    };
    let service = service(&pool)?;
    let pipeline = create_pipeline(&service, "airflow://prod", "daily_orders").await?;
    assert_eq!(
        owners(&pool, "DataPipelineOwnerUser", "userId", &pipeline).await?,
        Vec::new()
    );
    let kind = ruled_resource("DataPipeline").ok_or("DataPipeline ruled resource missing")?;
    apply_rules_to_new_resource(
        &pool,
        &service,
        &DashboardUrl::default(),
        kind,
        Uuid::parse_str(PROJECT)?,
        Uuid::parse_str(&pipeline)?,
    )
    .await?;
    assert_eq!(
        owners(&pool, "DataPipelineOwnerUser", "userId", &pipeline).await?,
        Vec::new()
    );
    assert_eq!(
        owners(&pool, "DataPipelineOwnerTeam", "teamId", &pipeline).await?,
        Vec::new()
    );
    Ok(())
}
