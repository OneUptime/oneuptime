//! A many-to-one reference written by its relation (`{"statusPage": {"_id": ...}}`), as the
//! dashboard's forms send one, over a real PostgreSQL holding the Node release's schema
//! (`OU_TEST_PG_URL`; skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`). TypeORM stores the
//! relation's id in the column it joins on, so `PgService` does too, on a create and an update,
//! with Node's `fillIdColumnsFromRelations` and `enforceTenantRelationMatchesScalar` around it,
//! and holds the two names of a reference to one record (`assertRelationNamesAgree`).

use ou_db_pg::relation_id::conflict_message;
use ou_db_pg::{
    DbError, InMemoryPgExecutor, InteractionProps, PgRow, PgService, PgServiceConfig, PlanType,
    SqlxPgExecutor, UserPermission, UserTenantAccessPermission,
};
use ou_schema_ir::{find_pg_table, pg_tables, PgTableDescriptor};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const OTHER_PROJECT: &str = "22222222-2222-4222-8222-222222222222";
const OWNER: &str = "33333333-3333-4333-8333-333333333333";
const SOMEONE_ELSE: &str = "34343434-3434-4434-8434-343434343434";
const TEAM: &str = "44444444-4444-4444-8444-444444444444";
const OTHER_TEAM: &str = "55555555-5555-4555-8555-555555555555";
const PAGE: &str = "66666666-6666-4666-8666-666666666666";
const PRODUCT: &str = "77777777-7777-4777-8777-777777777777";

fn table(name: &str) -> Result<&'static PgTableDescriptor, String> {
    find_pg_table(name).ok_or_else(|| format!("no table {name}"))
}

fn row(value: Value) -> PgRow {
    value.as_object().cloned().unwrap_or_default()
}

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

type Seeded = (ou_testkit::TestPgDatabase, PgPool, PgService);

/// A fresh database holding two projects, the owner's team and another, a status page and a
/// data product with an owner and no owning team; and a service with no table's hooks.
async fn seeded() -> Result<Option<Seeded>, Box<dyn std::error::Error>> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let statements = [
        format!("INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{PROJECT}', 1, 'Acme', 'acme'), ('{OTHER_PROJECT}', 1, 'Globex', 'globex')"),
        format!("INSERT INTO \"User\" (_id, version, email, slug) VALUES ('{OWNER}', 1, 'owner@example.com', 'owner'), ('{SOMEONE_ELSE}', 1, 'someone@example.com', 'someone')"),
        format!("INSERT INTO \"Team\" (_id, version, \"projectId\", name, slug) VALUES ('{TEAM}', 1, '{PROJECT}', 'SRE', 'sre'), ('{OTHER_TEAM}', 1, '{PROJECT}', 'Ops', 'ops')"),
        format!("INSERT INTO \"TeamMember\" (_id, version, \"projectId\", \"teamId\", \"userId\") VALUES ('{}', 1, '{PROJECT}', '{TEAM}', '{OWNER}')", Uuid::new_v4()),
        format!("INSERT INTO \"StatusPage\" (_id, version, \"projectId\", name, slug) VALUES ('{PAGE}', 1, '{PROJECT}', 'Public', 'public')"),
        format!("INSERT INTO \"DataProduct\" (_id, version, \"projectId\", name, \"ownerUserId\") VALUES ('{PRODUCT}', 1, '{PROJECT}', 'Orders', '{OWNER}')"),
    ];
    for sql in statements {
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .execute(&pool)
            .await?;
    }
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    Ok(Some((db, pool, service)))
}

/// The text of `column` in the row `id` of `table`, as PostgreSQL holds it.
async fn stored(
    pool: &PgPool,
    table_name: &str,
    column: &str,
    id: &str,
) -> Result<Option<String>, sqlx::Error> {
    let sql = format!("SELECT \"{column}\"::text FROM \"{table_name}\" WHERE _id = $1::uuid");
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(id)
        .fetch_one(pool)
        .await
}

fn id_of(record: &PgRow) -> Result<String, String> {
    record
        .get("_id")
        .and_then(Value::as_str)
        .map(ToString::to_string)
        .ok_or_else(|| "the created record has no _id".to_string())
}

#[tokio::test]
async fn a_create_stores_a_record_named_by_its_relation_in_the_column_it_joins_on() -> TestResult {
    let (_db, pool, service) = ou_testkit::or_skip!(seeded().await?);
    let owner = project_owner();

    // A column the row needs, named only by its relation, as the dashboard's form sends it.
    let group = row(json!({ "name": "APIs", "order": 1, "statusPage": { "_id": PAGE } }));
    let created = service
        .create(table("StatusPageGroup")?, group, &owner, vec![])
        .await?;
    let group_id = id_of(&created.record)?;
    assert_eq!(created.record.get("statusPageId"), Some(&json!(PAGE)));
    assert_eq!(
        stored(&pool, "StatusPageGroup", "statusPageId", &group_id).await?,
        Some(PAGE.to_string())
    );

    // A relation's id as the wire writes one, and a relation sent as its id alone.
    let product = row(json!({
        "name": "Payments",
        "ownerTeam": { "_id": { "_type": "ObjectID", "value": TEAM } },
        "ownerUser": OWNER,
    }));
    let created = service
        .create(table("DataProduct")?, product, &owner, vec![])
        .await?;
    let product_id = id_of(&created.record)?;
    assert_eq!(
        stored(&pool, "DataProduct", "ownerTeamId", &product_id).await?,
        Some(TEAM.to_string())
    );
    assert_eq!(
        stored(&pool, "DataProduct", "ownerUserId", &product_id).await?,
        Some(OWNER.to_string())
    );

    // A relation over a column only OneUptime writes writes nothing: the creator is the caller,
    // and the relation is named among the fields the create leaves out.
    let product = row(json!({ "name": "Billing", "createdByUser": { "_id": SOMEONE_ELSE } }));
    let created = service
        .create(table("DataProduct")?, product, &owner, vec![])
        .await?;
    assert!(created
        .fields_left_out
        .contains(&"createdByUser".to_string()));
    assert_eq!(
        stored(
            &pool,
            "DataProduct",
            "createdByUserId",
            &id_of(&created.record)?
        )
        .await?,
        Some(OWNER.to_string())
    );

    // OneUptime's own write, made in no project, names the project by its relation.
    let product = row(json!({ "name": "Ledger", "project": { "_id": PROJECT } }));
    let created = service
        .create(
            table("DataProduct")?,
            product,
            &InteractionProps::root(),
            vec![],
        )
        .await?;
    assert_eq!(
        stored(&pool, "DataProduct", "projectId", &id_of(&created.record)?).await?,
        Some(PROJECT.to_string())
    );
    Ok(())
}

#[tokio::test]
async fn an_update_writes_and_clears_the_column_a_relation_joins_on() -> TestResult {
    let (_db, pool, service) = ou_testkit::or_skip!(seeded().await?);
    let owner = project_owner();
    let products = table("DataProduct")?;
    let product = Uuid::parse_str(PRODUCT)?;

    let set_team = row(json!({ "ownerTeam": { "_id": OTHER_TEAM } }));
    assert_eq!(
        service
            .update_one_by_id(products, product, set_team, None, &owner)
            .await?,
        1
    );
    assert_eq!(
        stored(&pool, "DataProduct", "ownerTeamId", PRODUCT).await?,
        Some(OTHER_TEAM.to_string())
    );

    // A relation cleared clears its column, as TypeORM's UPDATE does.
    let clear_owner = row(json!({ "ownerUser": null }));
    assert_eq!(
        service
            .update_one_by_id(products, product, clear_owner, None, &owner)
            .await?,
        1
    );
    assert_eq!(
        stored(&pool, "DataProduct", "ownerUserId", PRODUCT).await?,
        None
    );
    Ok(())
}

#[tokio::test]
async fn the_project_relation_names_the_request_project_or_is_refused() -> TestResult {
    let (_db, pool, service) = ou_testkit::or_skip!(seeded().await?);
    let owner = project_owner();
    let products = table("DataProduct")?;
    let product = Uuid::parse_str(PRODUCT)?;
    let refusal = DbError::BadData("The project relation does not belong to this project.".into());

    // Another project, on a create or an update: refused in Node's words.
    let elsewhere = row(json!({ "name": "Payments", "project": { "_id": OTHER_PROJECT } }));
    assert_eq!(
        service
            .create(products, elsewhere, &owner, vec![])
            .await
            .err(),
        Some(refusal.clone())
    );
    let moved = row(json!({ "project": { "_id": OTHER_PROJECT } }));
    assert_eq!(
        service
            .update_one_by_id(products, product, moved, None, &owner)
            .await
            .err(),
        Some(refusal)
    );

    // The request's own project, as a form sends it back: taken out, and the write goes on.
    let here = row(json!({ "name": "Payments", "project": { "_id": PROJECT } }));
    let created = service.create(products, here, &owner, vec![]).await?;
    assert_eq!(
        stored(&pool, "DataProduct", "projectId", &id_of(&created.record)?).await?,
        Some(PROJECT.to_string())
    );
    let renamed = row(json!({ "name": "Orders v2", "project": { "_id": PROJECT } }));
    assert_eq!(
        service
            .update_one_by_id(products, product, renamed, None, &owner)
            .await?,
        1
    );
    assert_eq!(
        stored(&pool, "DataProduct", "name", PRODUCT).await?,
        Some("Orders v2".to_string())
    );
    Ok(())
}

/// What a create and an update of `table` with `data` are refused with, if they are.
async fn refusals(
    service: &PgService,
    table: &'static PgTableDescriptor,
    data: &PgRow,
    props: &InteractionProps,
) -> Result<[Option<DbError>; 2], uuid::Error> {
    let id = Uuid::parse_str(PRODUCT)?;
    let created = service.create(table, data.clone(), props, vec![]).await;
    let updated = service
        .update_one_by_id(table, id, data.clone(), None, props)
        .await;
    Ok([created.err(), updated.err()])
}

/// A record has two names in a write, the relation (`monitor`), which the dashboard's forms send,
/// and the column that it joins on (`monitorId`), which the API reference and Terraform use. They
/// are one column, so a write made in a project names one record by the two, whatever the table:
/// were they two, a check that reads one name would weigh another record than the row gets.
#[tokio::test]
async fn every_reference_sent_under_both_its_names_is_one_record() -> TestResult {
    let service = PgService::new(
        Arc::new(InMemoryPgExecutor::new()),
        PgServiceConfig::default(),
    );
    // Made in a project, by a writer whom no permission of a column holds back.
    let mut writer = InteractionProps::root();
    writer.tenant_id = Some(PROJECT.to_string());
    let mut references = 0;
    let mut wrong = Vec::new();
    for table in pg_tables() {
        for relation in table.relations() {
            let name = relation.property_name;
            let Some(column) = relation
                .join_column
                .filter(|column| *column != name && Some(*column) != table.tenant_column)
            else {
                continue;
            };
            references += 1;
            let title = relation.title.unwrap_or(name);
            let refusal = DbError::BadData(conflict_message(title, &[column, name]));
            let sent = |by_column: Value| {
                PgRow::from_iter([
                    (column.to_string(), by_column),
                    (name.to_string(), json!({ "_id": TEAM })),
                ])
            };
            for two in [json!(OTHER_TEAM), Value::Null] {
                let refused = refusals(&service, table, &sent(two), &writer).await?;
                if refused
                    .iter()
                    .any(|refused| *refused != Some(refusal.clone()))
                {
                    wrong.push(format!("{}.{name}: {refused:?}", table.table_name));
                }
            }
            let one = sent(json!(TEAM.to_uppercase()));
            let refused = refusals(&service, table, &one, &writer).await?;
            if refused.contains(&Some(refusal)) {
                wrong.push(format!(
                    "{}.{name}: one record is refused",
                    table.table_name
                ));
            }
        }
    }
    assert!(references > 2_000, "{references} references");
    assert!(wrong.is_empty(), "{} of them: {wrong:#?}", wrong.len());
    Ok(())
}

/// The same for a person's request, which leaves the record as it was; OneUptime names its records
/// in code, and what it sets in the column is what is stored.
#[tokio::test]
async fn a_request_that_names_two_records_as_one_changes_nothing() -> TestResult {
    let (_db, pool, service) = ou_testkit::or_skip!(seeded().await?);
    let products = table("DataProduct")?;
    let product = Uuid::parse_str(PRODUCT)?;
    let two = row(json!({ "ownerTeamId": TEAM, "ownerTeam": { "_id": OTHER_TEAM } }));
    let mut named = two.clone();
    named.insert("name".to_string(), json!("Payments"));
    let owner = project_owner();
    let created = service.create(products, named, &owner, vec![]).await;
    let refusal = created.err().ok_or("the create went through")?;
    assert_eq!(refusal.http_status(), 400);
    assert!(refusal.to_string().contains("ownerTeamId and ownerTeam"));
    let updated = service
        .update_one_by_id(products, product, two.clone(), None, &owner)
        .await;
    assert_eq!(updated.err(), Some(refusal));
    assert_eq!(
        stored(&pool, "DataProduct", "ownerTeamId", PRODUCT).await?,
        None
    );

    let root = InteractionProps::root();
    let updated = service
        .update_one_by_id(products, product, two, None, &root)
        .await?;
    assert_eq!(updated, 1);
    assert_eq!(
        stored(&pool, "DataProduct", "ownerTeamId", PRODUCT).await?,
        Some(TEAM.to_string())
    );
    Ok(())
}
