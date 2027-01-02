//! What a resource telemetry discovers is held to when a person adds one or edits what its
//! telemetry is matched on (`ou_model_hooks::discovered_names`, #14885), through the service
//! every write of the Dashboard and the API runs through, over a real PostgreSQL holding the
//! Node release's schema (`OU_TEST_PG_URL`; skipped without it unless
//! `OU_TEST_REQUIRE_SERVICES=1`): the names Node's `DiscoveredResourceCreate.fillName` gave,
//! the values it trimmed, and the refusals of `refuseClash` and
//! `DiscoveredResourceUpdate.checkMatchColumn`, in their words and with their codes.

use ou_db_pg::{
    find_table, DbError, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, PlanType,
    SqlxPgExecutor, UpdateBy, UserPermission, UserTenantAccessPermission,
};
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
/// The project's owner, who adds and changes the resources.
const BO: &str = "a0000000-0000-4000-8000-000000000002";

fn table(name: &str) -> TestResult<&'static ou_schema_ir::PgTableDescriptor> {
    find_table(name).ok_or_else(|| format!("no table is named {name}").into())
}

fn row(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

async fn execute(pool: &PgPool, sql: &str) -> TestResult {
    sqlx::query(sqlx::AssertSqlSafe(sql)).execute(pool).await?;
    Ok(())
}

/// A database copied from Node's baseline, holding the project and its owner Bo.
async fn database() -> TestResult<Option<(ou_testkit::TestPgDatabase, PgPool)>> {
    let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    for sql in [
        format!("INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{PROJECT}', 1, 'Acme', 'acme')"),
        format!("INSERT INTO \"User\" (_id, version, name, email, slug) VALUES ('{BO}', 1, 'Bo Owner', 'bo@example.com', 'bo')"),
    ] {
        execute(&pool, &sql).await?;
    }
    Ok(Some((database, pool)))
}

/// A `PgService` on `pool` running this crate's hooks, as the app registers them.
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

/// Bo, the project's owner, as a request of theirs is made.
fn bo() -> InteractionProps {
    let mut props = InteractionProps::for_user(BO, Some(PROJECT));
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

/// `extra`'s columns in the project, with a value for every other column the schema requires
/// but the name.
fn resource_data(table_name: &str, extra: Value) -> TestResult<Map<String, Value>> {
    let descriptor = table(table_name)?;
    let mut data = row(extra);
    data.insert("projectId".to_string(), json!(PROJECT));
    for column in descriptor.columns() {
        if column.nullable
            || column.default_value.is_some()
            || column.primary
            || data.contains_key(column.name)
            || [
                "name",
                "createdAt",
                "updatedAt",
                "deletedAt",
                "version",
                "slug",
            ]
            .contains(&column.name)
        {
            continue;
        }
        let value = if column.sql_type == "uuid" {
            json!(Uuid::new_v4().to_string())
        } else {
            json!(format!("{table_name}-{}", column.name))
        };
        data.insert(column.name.to_string(), value);
    }
    Ok(data)
}

/// Adds a resource of `table_name` as `props`: the row as stored, or the refusal.
async fn add(
    service: &PgService,
    table_name: &str,
    extra: Value,
    props: &InteractionProps,
) -> TestResult<Result<Map<String, Value>, DbError>> {
    let created = service
        .create(
            table(table_name)?,
            resource_data(table_name, extra)?,
            props,
            Vec::new(),
        )
        .await;
    Ok(created.map(|created| created.record))
}

/// Adds a resource that must be added: its id.
async fn added(
    service: &PgService,
    table_name: &str,
    extra: Value,
    props: &InteractionProps,
) -> TestResult<String> {
    let created = add(service, table_name, extra, props)
        .await?
        .map_err(|error| format!("{table_name}: {error}"))?;
    Ok(created
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("the row has no id")?
        .to_string())
}

/// Writes `data` to the resource `id` of `table_name` as `props`.
async fn change(
    service: &PgService,
    table_name: &str,
    id: &str,
    data: Value,
    props: &InteractionProps,
) -> TestResult<Result<(), DbError>> {
    let written = service
        .update_by(
            table(table_name)?,
            UpdateBy::by_id(Uuid::parse_str(id)?, row(data), props.clone()),
        )
        .await;
    Ok(written.map(|_| ()))
}

/// `column` of the resource `id` of `table_name`, as stored.
async fn stored(pool: &PgPool, table_name: &str, id: &str, column: &str) -> TestResult<String> {
    let sql = format!("SELECT \"{column}\"::text FROM \"{table_name}\" WHERE _id = '{id}'");
    let value: Option<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .fetch_one(pool)
        .await?;
    Ok(value.unwrap_or_default())
}

/// What a refusal answers: its message, and its code and field as the API sends them.
fn answer(error: &DbError) -> (String, Option<String>, Option<String>) {
    let wire = error.to_wire_error(ou_wire::ErrorField::Error, None).body;
    let read = |key: &str| wire.get(key).and_then(Value::as_str).map(str::to_string);
    (error.to_string(), read("refusalCode"), read("field"))
}

#[tokio::test]
async fn a_resource_added_without_a_name_is_named_after_its_identifier_and_stored_trimmed(
) -> TestResult {
    let Some((_database, pool)) = database().await? else {
        return Ok(());
    };
    let service = service(&pool)?;
    let host = added(
        &service,
        "Host",
        json!({"hostIdentifier": "  web-01  "}),
        &bo(),
    )
    .await?;
    assert_eq!(stored(&pool, "Host", &host, "name").await?, "web-01");
    assert_eq!(
        stored(&pool, "Host", &host, "hostIdentifier").await?,
        "web-01"
    );

    // A name a person gives is kept, without the spaces around it.
    let cluster = added(
        &service,
        "KubernetesCluster",
        json!({"clusterIdentifier": " prod-eu ", "name": "  Production (EU) "}),
        &bo(),
    )
    .await?;
    assert_eq!(
        stored(&pool, "KubernetesCluster", &cluster, "name").await?,
        "Production (EU)"
    );
    assert_eq!(
        stored(&pool, "KubernetesCluster", &cluster, "clusterIdentifier").await?,
        "prod-eu"
    );

    // A cloud environment, the only kind a person adds (the kind is the server's to set), is
    // named as ingest names one.
    let environment = added(
        &service,
        "CloudResource",
        json!({"resourceIdentifier": "aws_ecs|123456789012|us-east-1"}),
        &bo(),
    )
    .await?;
    assert_eq!(
        stored(&pool, "CloudResource", &environment, "cloudResourceKind").await?,
        "environment"
    );
    assert_eq!(
        stored(&pool, "CloudResource", &environment, "name").await?,
        "AWS ECS · us-east-1 · 123456789012"
    );

    // A pool after the start of its UUID, which is kept in lower case.
    let pool_id = added(
        &service,
        "XcpNgPool",
        json!({"poolIdentifier": " 3F2A9C1E-1111-4111-8111-111111111111 "}),
        &bo(),
    )
    .await?;
    assert_eq!(
        stored(&pool, "XcpNgPool", &pool_id, "name").await?,
        "Pool 3f2a9c1e"
    );
    assert_eq!(
        stored(&pool, "XcpNgPool", &pool_id, "poolIdentifier").await?,
        "3f2a9c1e-1111-4111-8111-111111111111"
    );

    // OneUptime's own create keeps its identifier as sent.
    let discovered = added(
        &service,
        "ServerlessFunction",
        json!({"functionIdentifier": "checkout-fn"}),
        &InteractionProps::root(),
    )
    .await?;
    assert_eq!(
        stored(&pool, "ServerlessFunction", &discovered, "name").await?,
        "checkout-fn"
    );
    Ok(())
}

#[tokio::test]
async fn a_resource_that_is_already_there_is_refused_by_its_identifier_then_its_name() -> TestResult
{
    let Some((_database, pool)) = database().await? else {
        return Ok(());
    };
    let service = service(&pool)?;
    let first = added(
        &service,
        "Host",
        json!({"hostIdentifier": "web-01", "name": "Web"}),
        &bo(),
    )
    .await?;

    // The identifier first, whatever its case and spaces: the host is already there.
    let Err(refusal) = add(
        &service,
        "Host",
        json!({"hostIdentifier": " WEB-01 ", "name": "Web"}),
        &bo(),
    )
    .await?
    else {
        return Err("a second host with the same host name was added".into());
    };
    assert_eq!(
        answer(&refusal),
        (
            "A host with the host name \"WEB-01\" already exists.".to_string(),
            Some("value_taken".to_string()),
            Some("hostIdentifier".to_string())
        )
    );

    // Then the name, with what to do about it.
    let Err(refusal) = add(
        &service,
        "Host",
        json!({"hostIdentifier": "web-02", "name": " web "}),
        &bo(),
    )
    .await?
    else {
        return Err("a second host named Web was added".into());
    };
    assert_eq!(
        answer(&refusal),
        (
            "Another host is already named \"web\". Give this one a different display name."
                .to_string(),
            Some("name_taken".to_string()),
            None
        )
    );

    // An archived holder is said to be archived, since no list shows it.
    change(&service, "Host", &first, json!({"isArchived": true}), &bo())
        .await?
        .map_err(|error| format!("archiving: {error}"))?;
    let Err(refusal) = add(&service, "Host", json!({"hostIdentifier": "web-01"}), &bo()).await?
    else {
        return Err("an archived host's host name was taken".into());
    };
    assert_eq!(
        refusal.to_string(),
        "A host with the host name \"web-01\" already exists. It is archived: unarchive it instead of adding it again."
    );
    let Err(refusal) = add(
        &service,
        "Host",
        json!({"hostIdentifier": "web-03", "name": "Web"}),
        &bo(),
    )
    .await?
    else {
        return Err("an archived host's name was taken".into());
    };
    assert_eq!(
        refusal.to_string(),
        "An archived host is already named \"Web\". Unarchive it, or give this one a different display name."
    );
    Ok(())
}

#[tokio::test]
async fn an_edit_of_what_telemetry_is_matched_on_is_trimmed_never_blank_and_never_taken(
) -> TestResult {
    let Some((_database, pool)) = database().await? else {
        return Ok(());
    };
    let service = service(&pool)?;
    let web = added(
        &service,
        "Host",
        json!({"hostIdentifier": "web-01", "name": "Web"}),
        &bo(),
    )
    .await?;
    added(
        &service,
        "Host",
        json!({"hostIdentifier": "db-01", "name": "Database"}),
        &bo(),
    )
    .await?;

    change(
        &service,
        "Host",
        &web,
        json!({"hostIdentifier": "  web-1  "}),
        &bo(),
    )
    .await?
    .map_err(|error| format!("renaming: {error}"))?;
    assert_eq!(
        stored(&pool, "Host", &web, "hostIdentifier").await?,
        "web-1"
    );

    let Err(blank) = change(
        &service,
        "Host",
        &web,
        json!({"hostIdentifier": "   "}),
        &bo(),
    )
    .await?
    else {
        return Err("a blank host name was saved".into());
    };
    assert_eq!(
        blank.to_string(),
        "Enter the host name this host's telemetry reports."
    );

    let Err(taken) = change(
        &service,
        "Host",
        &web,
        json!({"hostIdentifier": "DB-01"}),
        &bo(),
    )
    .await?
    else {
        return Err("another host's host name was saved".into());
    };
    assert_eq!(
        answer(&taken),
        (
            "A host with the host name \"DB-01\" already exists.".to_string(),
            Some("value_taken".to_string()),
            Some("hostIdentifier".to_string())
        )
    );
    assert_eq!(
        stored(&pool, "Host", &web, "hostIdentifier").await?,
        "web-1"
    );

    // The value sent back unchanged with a save is not looked up.
    change(
        &service,
        "Host",
        &web,
        json!({"hostIdentifier": "WEB-1", "description": "The web tier"}),
        &bo(),
    )
    .await?
    .map_err(|error| format!("saving the description: {error}"))?;

    // A resource matched by its name is refused in its own words, with the name's code.
    let checkout = added(&service, "Service", json!({"name": "checkout"}), &bo()).await?;
    added(&service, "Service", json!({"name": "payments"}), &bo()).await?;
    let Err(taken) = change(
        &service,
        "Service",
        &checkout,
        json!({"name": " Payments "}),
        &bo(),
    )
    .await?
    else {
        return Err("another service's name was saved".into());
    };
    assert_eq!(
        answer(&taken),
        (
            "Another service is already named \"Payments\".".to_string(),
            Some("name_taken".to_string()),
            None
        )
    );
    let Err(blank) = change(&service, "Service", &checkout, json!({"name": ""}), &bo()).await?
    else {
        return Err("a blank service name was saved".into());
    };
    assert_eq!(
        blank.to_string(),
        "Enter the name this service's telemetry reports."
    );

    // OneUptime's own writes are left as they come.
    change(
        &service,
        "Host",
        &web,
        json!({"hostIdentifier": " web-1 "}),
        &InteractionProps::root(),
    )
    .await?
    .map_err(|error| format!("OneUptime's write: {error}"))?;
    assert_eq!(
        stored(&pool, "Host", &web, "hostIdentifier").await?,
        " web-1 "
    );
    Ok(())
}

/// Two resources whose matched values differ only in case - which the database's index lets
/// through, and OneUptime itself may write - can each still be saved from their Settings page
/// with the value sent back unchanged, and renamed apart, as Node saved them (#15149): the
/// generic check of an update compares values whatever their case, and refused the save. A
/// rename onto another's value is refused once, in the hook's words.
#[tokio::test]
async fn a_resource_sharing_its_matched_value_is_saved_unchanged_and_refused_only_a_change(
) -> TestResult {
    let Some((_database, pool)) = database().await? else {
        return Ok(());
    };
    let service = service(&pool)?;
    let prod = added(
        &service,
        "KubernetesCluster",
        json!({"clusterIdentifier": "prod-k8s", "name": "Production"}),
        &bo(),
    )
    .await?;
    let twin = added(
        &service,
        "KubernetesCluster",
        json!({"clusterIdentifier": "staging-k8s", "name": "Staging"}),
        &bo(),
    )
    .await?;
    let other = added(
        &service,
        "KubernetesCluster",
        json!({"clusterIdentifier": "dev-k8s", "name": "Development"}),
        &bo(),
    )
    .await?;
    // OneUptime gave the twin the same cluster name in capitals, as an agent may report it.
    execute(
        &pool,
        &format!(
            "UPDATE \"KubernetesCluster\" SET \"clusterIdentifier\" = 'PROD-K8S' WHERE _id = '{twin}'"
        ),
    )
    .await?;

    // Saved with its own value again: no change, never refused.
    for (id, sent) in [(&prod, "prod-k8s"), (&twin, "PROD-K8S")] {
        change(
            &service,
            "KubernetesCluster",
            id,
            json!({"clusterIdentifier": sent, "description": "Saved"}),
            &bo(),
        )
        .await?
        .map_err(|error| format!("saving {id} unchanged: {error}"))?;
    }
    // Renamed apart.
    change(
        &service,
        "KubernetesCluster",
        &twin,
        json!({"clusterIdentifier": "staging-k8s"}),
        &bo(),
    )
    .await?
    .map_err(|error| format!("renaming the twin apart: {error}"))?;
    // Onto another's value: refused once, in the hook's words.
    let Err(taken) = change(
        &service,
        "KubernetesCluster",
        &other,
        json!({"clusterIdentifier": "Prod-K8s"}),
        &bo(),
    )
    .await?
    else {
        return Err("another cluster's cluster name was saved".into());
    };
    assert_eq!(
        answer(&taken),
        (
            "A Kubernetes cluster with the cluster name \"Prod-K8s\" already exists.".to_string(),
            Some("value_taken".to_string()),
            Some("clusterIdentifier".to_string())
        )
    );
    Ok(())
}

/// PostgreSQL, which finds the resource that telemetry names, lower-cases an `İ` to an `i`, and
/// this process to one with a dot above it. The dotted name is free, and from there to the `İ` was
/// taken for no change: another resource's telemetry went to the one renamed so.
#[tokio::test]
async fn a_name_is_not_taken_from_another_resource_in_two_steps() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(database().await?);
    let service = service(&pool)?;
    for (number, (table_name, column, code)) in [
        ("KubernetesCluster", "clusterIdentifier", "value_taken"),
        ("CephCluster", "name", "name_taken"),
        ("Service", "name", "name_taken"),
        ("Service", "telemetryServiceName", "value_taken"),
    ]
    .into_iter()
    .enumerate()
    {
        let named = |name: String| json!({ column: name });
        // The services are added by hand, without a service name: their names are what telemetry
        // finds them by.
        let added_as = |name: String| match table_name {
            "Service" => json!({ "name": name }),
            _ => named(name),
        };
        let billing = format!("billing-{number}");
        let target = added(&service, table_name, added_as(billing.clone()), &bo()).await?;
        let staging = added_as(format!("staging-{number}"));
        let other = added(&service, table_name, staging, &bo()).await?;

        let dotted = named(format!("bi\u{307}lling-{number}"));
        change(&service, table_name, &other, dotted, &bo())
            .await?
            .map_err(|error| format!("{table_name}.{column}, a free name: {error}"))?;
        let taken = named(format!("bİlling-{number}"));
        let Err(refusal) = change(&service, table_name, &other, taken, &bo()).await? else {
            return Err(format!("{table_name}.{column} was taken").into());
        };
        assert_eq!(answer(&refusal).1.as_deref(), Some(code), "{refusal}");

        // Its own name in another case is nobody else's.
        change(
            &service,
            table_name,
            &target,
            named(billing.to_uppercase()),
            &bo(),
        )
        .await?
        .map_err(|error| format!("{table_name}.{column}, its own name: {error}"))?;
    }
    Ok(())
}

#[tokio::test]
async fn a_resource_is_not_added_under_a_name_that_telemetry_finds_another_by() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(database().await?);
    let service = service(&pool)?;
    added(
        &service,
        "CephCluster",
        json!({"name": "ceph-india"}),
        &bo(),
    )
    .await?;
    let Err(taken) = add(
        &service,
        "CephCluster",
        json!({"name": "ceph-İndia"}),
        &bo(),
    )
    .await?
    else {
        return Err("another cluster's name was given to a new one".into());
    };
    assert_eq!(
        answer(&taken),
        (
            "Another Ceph cluster is already named \"ceph-İndia\".".to_string(),
            Some("name_taken".to_string()),
            None
        )
    );

    // What comes as `checkout` is filed under the service that is shown as Shop: one added as
    // "checkout" would never get it.
    let shop = json!({"name": "Shop", "telemetryServiceName": "checkout"});
    added(&service, "Service", shop, &bo()).await?;
    let Err(taken) = add(&service, "Service", json!({"name": "Checkout"}), &bo()).await? else {
        return Err("a service was added under another's service name".into());
    };
    assert_eq!(
        answer(&taken),
        (
            "A service with the service name \"Checkout\" already exists.".to_string(),
            Some("value_taken".to_string()),
            Some("telemetryServiceName".to_string())
        )
    );
    // With a service name of its own it can be shown so.
    let own = json!({"name": "Checkout", "telemetryServiceName": "checkout-v2"});
    added(&service, "Service", own, &bo()).await?;
    Ok(())
}
