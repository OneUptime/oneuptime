//! Live PostgreSQL tests, through `PgService`, of the names a label and an incident custom field
//! hold unique in their project, refused in their own words as Node's services refused them
//! (#15149):
//! - a label (`LabelService`, `UniqueNameInProject`): names that differ only in white space or
//!   case are one; a create or a rename onto a taken name is refused with "There is already a
//!   label called ...", onto an archived label's name with where to unarchive it, and several
//!   labels renamed to one name at once are refused; a label saved with its own name - or a
//!   change of its case - is never refused;
//! - an incident custom field (`IncidentCustomFieldService.prepareRename`): a rename touches one
//!   field, onto a name no other field of the project has, whatever the case.

use ou_db_pg::{
    DbError, InteractionProps, PgHookRegistry, PgRow, PgService, PgServiceConfig, SqlxPgExecutor,
    TakenBy, UpdateBy, UserPermission, UserTenantAccessPermission,
};
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "b1111111-1111-4111-8111-111111111111";
const USER: &str = "b2222222-2222-4222-8222-222222222222";

fn table(name: &str) -> Result<&'static PgTableDescriptor, String> {
    find_pg_table(name).ok_or_else(|| format!("missing table descriptor: {name}"))
}

fn row(v: Value) -> PgRow {
    v.as_object().cloned().unwrap_or_default()
}

fn owner() -> InteractionProps {
    let mut props = InteractionProps::for_user(USER, Some(PROJECT));
    let mut tenants = HashMap::new();
    tenants.insert(
        PROJECT.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );
    props.user_tenant_access_permission = tenants;
    props
}

async fn setup_service(pool: &PgPool) -> Result<PgService, Box<dyn std::error::Error>> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{PROJECT}', 1, 'NamesCo', 'namesco')"
    )))
    .execute(pool)
    .await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO \"User\" (_id, version, name, email, slug) VALUES ('{USER}', 1, 'Ada', 'ada@example.com', 'ada')"
    )))
    .execute(pool)
    .await?;
    let mut hooks = PgHookRegistry::new();
    let deps = ModelHookDeps::new().with_postgres(pool.clone());
    register_model_hooks(&mut hooks, &deps)?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    ))
}

async fn create(
    service: &PgService,
    tbl: &'static PgTableDescriptor,
    data: Value,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    let created = service.create(tbl, row(data), &owner(), vec![]).await?;
    let id = created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("missing _id")?;
    Ok(Uuid::parse_str(id)?)
}

async fn rename(
    service: &PgService,
    tbl: &'static PgTableDescriptor,
    id: Uuid,
    data: Value,
) -> Result<u64, DbError> {
    service
        .update_by(tbl, UpdateBy::by_id(id, row(data), owner()))
        .await
}

async fn name_of(pool: &PgPool, tbl: &str, id: Uuid) -> Result<String, sqlx::Error> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT \"name\" FROM \"{tbl}\" WHERE \"_id\" = $1"
    )))
    .bind(id)
    .fetch_one(pool)
    .await
}

/// Who a refusal says holds the name (#15074).
fn holder_of(result: &Result<u64, DbError>) -> Option<TakenBy> {
    match result {
        Err(DbError::NameTaken { taken_by, .. } | DbError::ValueTaken { taken_by, .. }) => {
            taken_by.as_deref().cloned()
        }
        _ => None,
    }
}

fn refused_with(result: Result<u64, DbError>) -> String {
    match result {
        Err(DbError::NameTaken { message, .. } | DbError::BadData(message)) => message,
        other => format!("not refused: {other:?}"),
    }
}

#[tokio::test]
async fn a_labels_name_is_held_unique_in_its_project_in_its_own_words() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = setup_service(&pool).await?;
    let labels = table("Label")?;
    let production = create(
        &service,
        labels,
        json!({ "projectId": PROJECT, "name": "Production", "color": "#112233" }),
    )
    .await?;
    let staging = create(
        &service,
        labels,
        json!({ "projectId": PROJECT, "name": "Staging", "color": "#223344" }),
    )
    .await?;
    let old = create(
        &service,
        labels,
        json!({ "projectId": PROJECT, "name": "Old West", "color": "#334455" }),
    )
    .await?;
    rename(&service, labels, old, json!({ "isArchived": true })).await?;

    // A create onto a taken name, whatever its white space and case, in the label's words.
    let taken = service
        .create(
            labels,
            row(json!({ "projectId": PROJECT, "name": "  production ", "color": "#445566" })),
            &owner(),
            vec![],
        )
        .await;
    match taken {
        Err(DbError::NameTaken { message, .. }) => assert_eq!(
            message,
            "There is already a label called production in this project. Pick another name."
        ),
        other => return Err(format!("not refused: {other:?}").into()),
    }

    // A rename onto another label's name is refused in the label's words, naming the label
    // that has it (#15074).
    let onto_taken = rename(&service, labels, staging, json!({ "name": "PRODUCTION" })).await;
    assert_eq!(
        holder_of(&onto_taken),
        Some(TakenBy {
            is_archived: false,
            id: Some(production.to_string())
        })
    );
    assert_eq!(
        refused_with(onto_taken),
        "There is already a label called PRODUCTION in this project. Pick another name."
    );
    // Onto an archived label's name: where to unarchive it, and the code that says only an
    // archived label has it.
    let onto_archived = rename(&service, labels, staging, json!({ "name": "old  west" })).await;
    assert_eq!(
        holder_of(&onto_archived),
        Some(TakenBy {
            is_archived: true,
            id: Some(old.to_string())
        })
    );
    assert_eq!(
        refused_with(onto_archived),
        "An archived label is already called \"old west\". Unarchive it in Project Settings > Labels, or choose another name."
    );
    assert_eq!(name_of(&pool, "Label", staging).await?, "Staging");

    // Saved with its own name, or a change of its case alone: never refused.
    assert_eq!(
        rename(
            &service,
            labels,
            production,
            json!({ "name": "Production", "color": "#000000" })
        )
        .await?,
        1
    );
    assert_eq!(
        rename(
            &service,
            labels,
            production,
            json!({ "name": "PRODUCTION" })
        )
        .await?,
        1
    );
    assert_eq!(name_of(&pool, "Label", production).await?, "PRODUCTION");

    // Several labels renamed to one name at once.
    let together = service
        .update_by(
            labels,
            UpdateBy::new(
                Map::from_iter([("projectId".to_string(), json!(PROJECT))]),
                row(json!({ "name": "Together" })),
                owner(),
            ),
        )
        .await;
    assert_eq!(
        refused_with(together),
        "Several labels cannot be given one name. Rename one label at a time."
    );

    // A free name is taken.
    assert_eq!(
        rename(
            &service,
            labels,
            staging,
            json!({ "name": "Pre-production" })
        )
        .await?,
        1
    );
    Ok(())
}

#[tokio::test]
async fn an_incident_custom_field_is_renamed_alone_onto_a_free_name() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = setup_service(&pool).await?;
    let fields = table("IncidentCustomField")?;
    let customer = create(
        &service,
        fields,
        json!({ "projectId": PROJECT, "name": "Customer", "customFieldType": "Text" }),
    )
    .await?;
    let region = create(
        &service,
        fields,
        json!({ "projectId": PROJECT, "name": "Region", "customFieldType": "Text" }),
    )
    .await?;

    // Onto another field's name, whatever the case, naming the field that has it (#15074).
    let onto_taken = rename(&service, fields, region, json!({ "name": "customer" })).await;
    assert_eq!(
        holder_of(&onto_taken),
        Some(TakenBy {
            is_archived: false,
            id: Some(customer.to_string())
        })
    );
    assert_eq!(
        refused_with(onto_taken),
        "Another incident custom field already has this name. Choose a different name."
    );
    assert_eq!(
        name_of(&pool, "IncidentCustomField", region).await?,
        "Region"
    );

    // Saved with its own name: never refused.
    assert_eq!(
        rename(
            &service,
            fields,
            customer,
            json!({ "name": "Customer", "description": "Who it is for" })
        )
        .await?,
        1
    );

    // One update renaming several fields.
    let together = service
        .update_by(
            fields,
            UpdateBy::new(
                Map::from_iter([("projectId".to_string(), json!(PROJECT))]),
                row(json!({ "name": "Shared" })),
                owner(),
            ),
        )
        .await;
    assert_eq!(
        refused_with(together),
        "Incident custom fields can only be renamed one at a time. Update a single field to change its name."
    );

    // A free name is taken.
    assert_eq!(
        rename(&service, fields, region, json!({ "name": "Area" })).await?,
        1
    );
    assert_eq!(name_of(&pool, "IncidentCustomField", region).await?, "Area");
    Ok(())
}
