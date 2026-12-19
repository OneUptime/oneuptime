//! A name OneUptime picks for the person is numbered when it is taken, in a project that
//! requires unique names (Node's `RequiredUniqueNames` with `numbersTakenName`): "web - High CPU",
//! then "web - High CPU 2" and on, up to ten of them, keeping to the column's length. A name a
//! person typed is still refused. Written through the service, on PostgreSQL.

use ou_db_pg::unique_constraints::{numbered_name, NUMBERS_TAKEN_NAME_KEY};
use ou_db_pg::{
    CreateBy, DbError, InteractionProps, PgService, PgServiceConfig, PlanType, SqlxPgExecutor,
    UpdateBy, UserPermission, UserTenantAccessPermission,
};
use ou_schema_ir::find_pg_table;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "21111111-1111-4111-8111-111111111111";
const OWNER: &str = "24444444-4444-4444-8444-444444444444";

fn project_owner() -> InteractionProps {
    let mut props = InteractionProps::for_user(OWNER, Some(PROJECT));
    props.current_plan = Some(PlanType::Enterprise);
    props.user_tenant_access_permission.insert(
        PROJECT.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

async fn seed(pool: &PgPool) -> Result<(), sqlx::Error> {
    let statements = [
        format!("INSERT INTO \"Project\" (_id, version, name, slug, \"requireUniqueNames\") VALUES ('{PROJECT}', 1, 'Acme', 'acme', true)"),
        format!("INSERT INTO \"User\" (_id, version, email, slug) VALUES ('{OWNER}', 1, 'owner@example.com', 'owner')"),
    ];
    for sql in statements {
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .execute(pool)
            .await?;
    }
    Ok(())
}

fn numbers_taken_name() -> Map<String, Value> {
    Map::from_iter([(NUMBERS_TAKEN_NAME_KEY.to_string(), Value::Bool(true))])
}

/// The names of the project's incident note templates, in the order they were made.
async fn names(pool: &PgPool) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT "templateName" FROM "IncidentNoteTemplate" WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL ORDER BY "createdAt", "templateName""#,
    )
    .bind(PROJECT)
    .fetch_all(pool)
    .await
}

#[tokio::test]
async fn a_name_oneuptime_picked_is_numbered_when_it_is_taken() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    seed(&pool).await?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let templates = find_pg_table("IncidentNoteTemplate").ok_or("no IncidentNoteTemplate table")?;
    let template = |name: &str| {
        json!({ "projectId": PROJECT, "templateName": name, "templateDescription": "d", "note": "n" })
            .as_object()
            .cloned()
            .unwrap_or_default()
    };
    let owner = project_owner();
    let create = |name: &str, picked: bool| {
        let mut create_by = CreateBy::new(template(name), owner.clone());
        if picked {
            create_by.misc_data_props = numbers_taken_name();
        }
        service.create_with(templates, create_by)
    };

    // A person's name, taken: refused.
    create("web - High CPU", false).await?;
    let typed = create("Web -  high cpu", false).await;
    assert!(matches!(typed, Err(DbError::NameTaken { .. })), "{typed:?}");

    // OneUptime's: the next free number, as the name reads.
    create("web - High CPU", true).await?;
    create(" web  -  High CPU ", true).await?;
    assert_eq!(
        names(&pool).await?,
        ["web - High CPU", "web - High CPU 2", "web - High CPU 3"]
    );

    // A rename OneUptime makes takes the next free one, and the record's own name is no
    // other's: renamed to what it is, it keeps it.
    let other = create("db - High CPU", true).await?;
    let other_id = other.record["_id"].as_str().ok_or("no id")?.to_string();
    let rename = |name: &str| {
        let query = Map::from_iter([("_id".to_string(), json!(other_id))]);
        let data = Map::from_iter([("templateName".to_string(), json!(name))]);
        let mut update_by = UpdateBy::new(query, data, owner.clone());
        update_by.misc_data_props = numbers_taken_name();
        service.update_by(templates, update_by)
    };
    assert_eq!(rename("web - High CPU").await?, 1);
    assert!(names(&pool)
        .await?
        .contains(&"web - High CPU 4".to_string()));
    assert_eq!(rename("web - High CPU 4").await?, 1);
    assert!(names(&pool)
        .await?
        .contains(&"web - High CPU 4".to_string()));

    // Ten tries, then refused as any taken name is.
    for number in 5..=10 {
        create(&format!("web - High CPU {number}"), false).await?;
    }
    let none_free = create("web - High CPU", true).await;
    assert!(
        matches!(none_free, Err(DbError::NameTaken { .. })),
        "{none_free:?}"
    );

    // OneUptime's own writes are trusted, and a project that does not require unique names
    // lets the name repeat.
    let root = CreateBy::new(template("web - High CPU"), InteractionProps::root());
    service.create_with(templates, root).await?;
    sqlx::query(r#"UPDATE "Project" SET "requireUniqueNames" = false WHERE _id = $1::uuid"#)
        .bind(PROJECT)
        .execute(&pool)
        .await?;
    let repeated = create("web - High CPU", true).await?;
    assert_eq!(repeated.record["templateName"], "web - High CPU");
    Ok(())
}

#[test]
fn a_numbered_name_keeps_its_number_and_the_columns_length() {
    assert_eq!(numbered_name("web", 1, Some(3)), "web");
    assert_eq!(numbered_name("  web   cpu ", 2, None), "web cpu 2");
    assert_eq!(numbered_name("abcdefgh", 12, Some(8)), "abcde 12");
    assert_eq!(numbered_name("ab cdefgh", 12, Some(6)), "ab 12");
    assert_eq!(numbered_name("abc", 1234, Some(4)), "a 1234");
    assert_eq!(numbered_name("é".repeat(10).as_str(), 2, Some(6)), "éééé 2");
    let id = Uuid::new_v4().to_string();
    assert_eq!(numbered_name(&id, 3, Some(100)), format!("{id} 3"));
}
