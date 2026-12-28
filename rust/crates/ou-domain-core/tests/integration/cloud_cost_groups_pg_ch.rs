//! Live PostgreSQL + ClickHouse tests of cost views and their groups as they are written
//! (Node's `CloudCostGroupService`, `CloudCostViewService` and `CloudCostViewSync`; #14468,
//! #14524):
//! - a group is checked and tidied as it is written - its rules, its split, the percentages of
//!   its view's other groups - and the rules of one OneUptime made are not a person's to change
//!   while it makes the groups of the view;
//! - a view made per tag value or owner team queues the making of its groups when it is saved,
//!   and `Cloud:MakeCloudCostGroups`, run as the worker runs it, makes one per value in the
//!   costs, or per team that owns cloud resources, once;
//! - a view changed to another tag, or between a tag and owner teams, has the groups of what it
//!   names now in the place of those made before, and is refused the change while one of those is
//!   somebody's;
//! - a group OneUptime made that a person deletes, or gives rules of their own, gets no second
//!   one in its place from a run or a save;
//! - `POST /cloud-cost-view/:viewId/make-groups` makes the missing ones now, those that were
//!   deleted too, for whoever may create a group.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_cache::LocalCacheBackend;
use ou_db_ch::{testing::fresh_clickhouse, ClickHouseClient};
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{
    find_table, testing::fresh_pool, DbError, InteractionProps, PermissionScope, PgHookRegistry,
    PgRow, PgService, PgServiceConfig, SqlxPgExecutor, UpdateBy, UserGlobalAccessPermission,
    UserPermission, UserTenantAccessPermission,
};
use ou_domain_core::cloud_cost_groups::hooks::{
    CloudCostGroupHooks, CloudCostViewMakesGroups, AUTOMATIC_RULES_ERROR, PERCENTAGES_VIEW_ERROR,
    SPLIT_ERROR,
};
use ou_domain_core::cloud_cost_groups::job::MAKE_GROUPS_JOB;
use ou_domain_core::cloud_cost_groups::routes::{
    routes, CostGroupRoutesState, MAY_NOT_MAKE_GROUPS,
};
use ou_jobs::PgJobQueue;
use ou_model_hooks::resource_rules::testing::seed;
use ou_testkit::or_skip;
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry, JobExecutionResult};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::execution::JobDeadline;
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type AnyError = Box<dyn std::error::Error + Send + Sync>;
type TestResult = Result<(), AnyError>;

/// A service with the two tables' hooks, as the server registers them.
fn hooked(pool: &PgPool) -> Result<Arc<PgService>, AnyError> {
    let mut hooks = PgHookRegistry::new();
    hooks.register_additional("CloudCostGroup", Arc::new(CloudCostGroupHooks))?;
    hooks.register_additional("CloudCostView", Arc::new(CloudCostViewMakesGroups))?;
    Ok(Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    )))
}

fn data(pairs: Value) -> Map<String, Value> {
    pairs.as_object().cloned().unwrap_or_default()
}

async fn seed_project(pool: &PgPool) -> Result<Uuid, AnyError> {
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Acme', $2)"#,
    )
    .bind(project)
    .bind(format!("p-{}", project.simple()))
    .execute(pool)
    .await?;
    Ok(project)
}

fn id_of(row: &PgRow) -> Result<Uuid, AnyError> {
    Ok(Uuid::parse_str(row["_id"].as_str().ok_or("an id")?)?)
}

async fn create(
    service: &PgService,
    table: &str,
    fields: Value,
    props: &InteractionProps,
) -> Result<Uuid, AnyError> {
    let table = find_table(table).ok_or("the table")?;
    let created = service
        .create(table, data(fields), props, Vec::new())
        .await?
        .record;
    id_of(&created)
}

/// A person of the project, who may change its groups.
fn person_of(project: Uuid) -> InteractionProps {
    InteractionProps {
        is_root: false,
        is_master_admin: true,
        tenant_id: Some(project.to_string()),
        ..InteractionProps::root()
    }
}

/// A view's groups as they are stored, in their order: name, what it was made for, its rules
/// and its team.
async fn groups_of(pool: &PgPool, view: Uuid) -> Result<Vec<Value>, AnyError> {
    Ok(sqlx::query_scalar(
        r#"SELECT jsonb_build_object(
               'name', "name", 'key', "automaticKey", 'rules', "rules", 'team', "teamId"::text)
           FROM "CloudCostGroup"
           WHERE "cloudCostViewId" = $1 AND "deletedAt" IS NULL ORDER BY "order", "createdAt""#,
    )
    .bind(view)
    .fetch_all(pool)
    .await?)
}

/// Their names.
async fn names_of(pool: &PgPool, view: Uuid) -> Result<Vec<String>, AnyError> {
    let groups = groups_of(pool, view).await?;
    Ok(groups
        .iter()
        .map(|group| group["name"].as_str().unwrap_or_default().to_string())
        .collect())
}

/// The rules of a group that takes the costs with this value of a tag.
fn tag_rule(key: &str, value: &str) -> Value {
    json!([{"conditions": [
        {"field": "tag", "operator": "is", "key": key, "values": [value]}
    ]}])
}

/// The runs queued to make a view's groups.
async fn queued_for(pool: &PgPool, view: Uuid) -> Result<Vec<Value>, AnyError> {
    let payloads: Vec<Value> =
        sqlx::query_scalar(r#"SELECT "payload" FROM "ou_jobs" WHERE "payload"->>'jobName' = $1"#)
            .bind(MAKE_GROUPS_JOB)
            .fetch_all(pool)
            .await?;
    Ok(payloads
        .into_iter()
        .filter(|payload| payload["data"]["cloudCostViewId"] == json!(view.to_string()))
        .collect())
}

/// A team of the project that owns one of its cloud resources.
async fn seed_owner_team(pool: &PgPool, project: Uuid, name: &str) -> Result<Uuid, AnyError> {
    let p = project.to_string();
    let team = seed(pool, &p, "Team", json!({"name": name})).await?;
    let resource = json!({"name": "db", "resourceIdentifier": "i-db"});
    let resource = seed(pool, &p, "CloudResource", resource).await?;
    let owner = json!({"cloudResourceId": resource, "teamId": team});
    seed(pool, &p, "CloudResourceOwnerTeam", owner).await?;
    Ok(Uuid::parse_str(&team)?)
}

async fn insert_costs(
    client: &ClickHouseClient,
    project: Uuid,
    costs: &[(&str, Value, f64)],
) -> TestResult {
    let day = chrono::Utc::now().date_naive() - chrono::Duration::days(3);
    let day = format!("{} 00:00:00", day.format("%Y-%m-%d"));
    let body: String = costs
        .iter()
        .map(|(currency, tags, cost)| {
            let row = json!({
                "projectId": project.to_string(),
                "cloudAccountId": Uuid::nil().to_string(),
                "cloudConnectionId": "", "provider": "aws", "accountId": "123456789012",
                "day": day, "service": "Amazon EC2", "region": "us-east-1", "resourceId": "",
                "cost": cost, "amortizedCost": cost, "netCost": cost, "currency": currency,
                "costInUsd": 0.0, "amortizedCostInUsd": 0.0, "netCostInUsd": 0.0,
                "readAt": day, "tags": tags, "_id": Uuid::new_v4().to_string(),
                "createdAt": day,
            });
            format!("{row}\n")
        })
        .collect();
    client
        .insert_json_each_row_bytes("CloudCostV1", body.as_bytes())
        .await?;
    Ok(())
}

/// One run of the job, as the worker runs it with `payload`.
async fn run(
    pool: &PgPool,
    service: &Arc<PgService>,
    clickhouse: &ClickHouseClient,
    payload: Value,
) -> Result<Result<JobExecutionResult, HandlerError>, AnyError> {
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let deps = ExecutorDeps::new(pool.clone(), Arc::clone(service), cache.clone())
        .with_pubsub(cache)
        .with_clickhouse(clickhouse.clone());
    let mut registry = DomainExecutorRegistry::ported_only();
    ou_domain_core::register_executors(&mut registry, &deps);
    let spec = find_job_spec(MAKE_GROUPS_JOB, false).ok_or("the catalog has the job")?;
    assert!(registry.runs(spec), "the job is scheduled");
    let ctx = WorkerJobContext::new(MAKE_GROUPS_JOB, spec.queue, payload, JobDeadline::none());
    Ok(registry.resolve(spec).execute(spec, &ctx).await)
}

fn refusal<T>(result: Result<T, DbError>) -> String {
    result
        .err()
        .map(|error| error.to_string())
        .unwrap_or_default()
}

/// A group keeps its rules as they are read and its split, in proportion unless it says; one
/// that cannot be read, a split nobody knows and percentages of a group of another view are
/// refused with what to fix. A group OneUptime made is renamed by whoever likes, but its rules
/// stay what it is made for.
#[tokio::test]
async fn a_group_is_checked_and_tidied_as_it_is_written() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let project = seed_project(&pool).await?;
    let service = hooked(&pool)?;
    let root = InteractionProps::root();
    let table = find_table("CloudCostGroup").ok_or("CloudCostGroup is a table")?;
    let p = project.to_string();
    let view_of = |name: &str| json!({"projectId": p, "name": name, "grouping": "Rules"});
    let view = create(&service, "CloudCostView", view_of("By team"), &root).await?;
    let other_view = create(&service, "CloudCostView", view_of("By product"), &root).await?;

    let payments = create(
        &service,
        "CloudCostGroup",
        json!({
            "projectId": p, "cloudCostView": {"_id": view.to_string()}, "name": "Payments",
            "rules": [{"conditions": [
                {"field": "tag", "operator": "is", "key": " team ", "values": [" payments ", "Payments"]}
            ]}],
        }),
        &root,
    )
    .await?;
    let elsewhere = create(
        &service,
        "CloudCostGroup",
        json!({"projectId": p, "cloudCostViewId": other_view.to_string(), "name": "Checkout"}),
        &root,
    )
    .await?;
    let stored = groups_of(&pool, view).await?;
    assert_eq!(
        stored[0]["rules"],
        json!([{"conditions": [
            {"field": "tag", "operator": "is", "key": "team", "values": ["payments"]}
        ]}])
    );
    let split: String =
        sqlx::query_scalar(r#"SELECT "sharedSplit" FROM "CloudCostGroup" WHERE "_id" = $1"#)
            .bind(payments)
            .fetch_one(&pool)
            .await?;
    assert_eq!(split, "Proportional");

    let shared = |more: Value| {
        let mut fields = data(json!({
            "projectId": p, "cloudCostViewId": view.to_string(), "name": "Support",
            "isShared": true,
        }));
        fields.extend(data(more));
        fields
    };
    for (sent, error) in [
        (
            json!({"rules": [{"conditions": [{"field": "colour", "operator": "is", "values": ["red"]}]}]}),
            "Rule 1, condition 1 has no field OneUptime knows.",
        ),
        (json!({"sharedSplit": "Randomly"}), SPLIT_ERROR),
        (
            json!({"sharedSplit": "Fixed", "sharedPercentages": {payments.to_string(): 60}}),
            "A shared group's percentages must add up to 100. These add up to 60.",
        ),
        (
            json!({"sharedSplit": "Fixed", "sharedPercentages": {elsewhere.to_string(): 100}}),
            PERCENTAGES_VIEW_ERROR,
        ),
    ] {
        let refused = refusal(service.create(table, shared(sent), &root, Vec::new()).await);
        assert!(refused.contains(error), "{refused}");
    }
    let support = service
        .create(
            table,
            shared(
                json!({"sharedSplit": "Fixed", "sharedPercentages": {payments.to_string(): "100"}}),
            ),
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let support = id_of(&support)?;
    // It cannot be split onto itself.
    let refused = refusal(
        service
            .update_one_by_id(
                table,
                support,
                data(json!({"sharedPercentages": {support.to_string(): 100}})),
                None,
                &root,
            )
            .await,
    );
    assert!(refused.contains(PERCENTAGES_VIEW_ERROR), "{refused}");

    // A group OneUptime made in a view by tag, and a person who may edit it: a new name, sent
    // with its rules as the form sends them, is theirs to give; other rules are not.
    for made in [
        r#"UPDATE "CloudCostGroup" SET "automaticKey" = 'payments' WHERE "name" = 'Payments'"#,
        r#"UPDATE "CloudCostView" SET "grouping" = 'TagValue', "tagKey" = 'team'
           WHERE "name" = 'By team'"#,
    ] {
        sqlx::query(made).execute(&pool).await?;
    }
    let person = person_of(project);
    service
        .update_one_by_id(
            table,
            payments,
            data(json!({"name": "Payments and checkout", "rules": tag_rule("team", "payments ")})),
            None,
            &person,
        )
        .await?;
    let refused = refusal(
        service
            .update_one_by_id(
                table,
                payments,
                data(json!({"rules": tag_rule("team", "everything")})),
                None,
                &person,
            )
            .await,
    );
    assert!(refused.contains(AUTOMATIC_RULES_ERROR), "{refused}");
    assert_eq!(
        groups_of(&pool, view).await?[0]["name"],
        "Payments and checkout"
    );
    Ok(())
}

/// A view made per value of a tag gets a group for each value its costs carry, the costliest
/// first, and one made per owner team a group for each team that owns cloud resources: queued
/// as the view is saved, and made once however often the job runs. The hourly run makes the
/// group of a value that came since.
#[tokio::test]
async fn a_views_groups_are_made_as_its_tag_and_owners_say() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse().await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let project = seed_project(&pool).await?;
    let service = hooked(&pool)?;
    let root = InteractionProps::root();
    let p = project.to_string();
    insert_costs(
        &clickhouse,
        project,
        &[
            ("USD", json!({"team": "payments"}), 10.0),
            // Every currency's costs: a value is a value.
            ("EUR", json!({"team": " core "}), 40.0),
            ("USD", json!({"team": "Payments"}), 1.0),
            ("USD", json!({"team": ""}), 99.0),
            ("USD", json!({"owner": "nobody"}), 99.0),
        ],
    )
    .await?;
    insert_costs(
        &clickhouse,
        Uuid::new_v4(),
        &[("USD", json!({"team": "elsewhere"}), 500.0)],
    )
    .await?;

    let by_tag = create(
        &service,
        "CloudCostView",
        json!({"projectId": p, "name": "By team", "grouping": "TagValue", "tagKey": "team"}),
        &root,
    )
    .await?;
    let by_hand = create(
        &service,
        "CloudCostView",
        json!({"projectId": p, "name": "By hand", "grouping": "Rules"}),
        &root,
    )
    .await?;
    assert!(queued_for(&pool, by_hand).await?.is_empty());
    let queued = queued_for(&pool, by_tag).await?;
    assert_eq!(queued.len(), 1, "{queued:?}");

    let made = run(&pool, &service, &clickhouse, queued[0].clone())
        .await?
        .map_err(|error| format!("{error:?}"))?;
    assert_eq!(made.records_processed, 2, "{}", made.summary);
    let groups = groups_of(&pool, by_tag).await?;
    let names: Vec<&str> = groups
        .iter()
        .filter_map(|group| group["name"].as_str())
        .collect();
    assert_eq!(
        names,
        ["core", "payments"],
        "the costliest first, one a value"
    );
    assert_eq!(
        groups[0]["rules"],
        json!([{"conditions": [
            {"field": "tag", "operator": "is", "key": "team", "values": ["core"]}
        ]}])
    );
    assert_eq!(groups[0]["key"], "core");

    // An hour later: a resource got an owner, and a new value came with a read of the costs.
    let team = seed_owner_team(&pool, project, "Platform").await?;
    let by_owner = create(
        &service,
        "CloudCostView",
        json!({"projectId": p, "name": "By owner", "grouping": "OwnerTeam"}),
        &root,
    )
    .await?;
    insert_costs(
        &clickhouse,
        project,
        &[("USD", json!({"team": "data"}), 5.0)],
    )
    .await?;
    sqlx::query(
        r#"INSERT INTO "CloudAccount" ("_id", "version", "projectId", "name", "provider", "accountId", "costSummary")
           VALUES ($1, 1, $2, 'web', 'aws', '123456789012', $3)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(json!({"state": "reading", "currency": "USD", "readAt": chrono::Utc::now().to_rfc3339()}))
    .execute(&pool)
    .await?;
    let made = run(&pool, &service, &clickhouse, json!({}))
        .await?
        .map_err(|error| format!("{error:?}"))?;
    assert_eq!(made.records_processed, 2, "{}", made.summary);
    assert_eq!(groups_of(&pool, by_tag).await?.len(), 3);
    let owned = groups_of(&pool, by_owner).await?;
    assert_eq!(owned.len(), 1, "{owned:?}");
    assert_eq!(owned[0]["name"], "Platform");
    assert_eq!(owned[0]["team"], json!(team.to_string()));
    assert_eq!(
        owned[0]["rules"][0]["conditions"][0]["field"], "ownerTeam",
        "{owned:?}"
    );

    // Run again: nothing is made twice.
    let made = run(&pool, &service, &clickhouse, json!({}))
        .await?
        .map_err(|error| format!("{error:?}"))?;
    assert_eq!(made.records_processed, 0, "{}", made.summary);
    assert!(groups_of(&pool, by_hand).await?.is_empty());
    Ok(())
}

/// Saves `fields` of a view and runs what that queued.
async fn save_view(
    pool: &PgPool,
    service: &Arc<PgService>,
    clickhouse: &ClickHouseClient,
    view: Uuid,
    fields: Value,
) -> Result<u64, AnyError> {
    let table = find_table("CloudCostView").ok_or("CloudCostView is a table")?;
    service
        .update_one_by_id(table, view, data(fields), None, &InteractionProps::root())
        .await?;
    make_groups(pool, service, clickhouse, view).await
}

/// Makes a view's groups as the run queued by its save does, and says how many it made.
async fn make_groups(
    pool: &PgPool,
    service: &Arc<PgService>,
    clickhouse: &ClickHouseClient,
    view: Uuid,
) -> Result<u64, AnyError> {
    let queued = queued_for(pool, view).await?;
    let queued = queued.last().cloned().ok_or("a run is queued")?;
    let made = run(pool, service, clickhouse, queued)
        .await?
        .map_err(|error| format!("{error:?}"))?;
    Ok(made.records_processed)
}

/// A view changed to another tag, to owner teams and back sorts by what it names now: its groups
/// come in the place of those made before, a value both tags have gets its group, and the groups
/// a person wrote keep their place and their rules. A save that changes none of it changes no
/// group.
#[tokio::test]
async fn a_changed_view_has_the_groups_of_what_it_names_now() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse().await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let project = seed_project(&pool).await?;
    let service = hooked(&pool)?;
    let root = InteractionProps::root();
    let p = project.to_string();
    let costs = [
        (
            "USD",
            json!({"team": "platform", "cost-center": "cc-100"}),
            40.0,
        ),
        (
            "USD",
            json!({"team": "payments", "cost-center": "platform"}),
            10.0,
        ),
        ("USD", json!({"cost-center": "cc-200"}), 5.0),
    ];
    insert_costs(&clickhouse, project, &costs).await?;
    let view = create(
        &service,
        "CloudCostView",
        json!({"projectId": p, "name": "By team", "grouping": "TagValue", "tagKey": "team"}),
        &root,
    )
    .await?;
    let written = |name: &str, tag: &str| {
        json!({
            "projectId": p, "cloudCostViewId": view.to_string(), "name": name,
            "rules": tag_rule(tag, "yes"),
        })
    };
    create(
        &service,
        "CloudCostGroup",
        written("Marketplace", "marketplace"),
        &root,
    )
    .await?;
    assert_eq!(make_groups(&pool, &service, &clickhouse, view).await?, 2);
    create(
        &service,
        "CloudCostGroup",
        written("The rest", "billed"),
        &root,
    )
    .await?;
    let by_team = ["Marketplace", "platform", "payments", "The rest"];
    assert_eq!(names_of(&pool, view).await?, by_team);

    let ids = || {
        sqlx::query_scalar::<_, Uuid>(
            r#"SELECT "_id" FROM "CloudCostGroup" WHERE "cloudCostViewId" = $1 ORDER BY "order""#,
        )
        .bind(view)
        .fetch_all(&pool)
    };
    let before = ids().await?;
    let same = json!({"name": "By team, still", "grouping": "TagValue", "tagKey": "team"});
    assert_eq!(
        save_view(&pool, &service, &clickhouse, view, same).await?,
        0
    );
    assert_eq!(ids().await?, before);

    // Three in the place of two: the group behind them moves on.
    let another_tag = json!({"tagKey": "cost-center"});
    assert_eq!(
        save_view(&pool, &service, &clickhouse, view, another_tag).await?,
        3
    );
    assert_eq!(
        names_of(&pool, view).await?,
        ["Marketplace", "cc-100", "platform", "cc-200", "The rest"]
    );
    let groups = groups_of(&pool, view).await?;
    assert_eq!(groups[0]["rules"], tag_rule("marketplace", "yes"));
    assert_eq!(groups[2]["rules"], tag_rule("cost-center", "platform"));
    assert_eq!(groups[4]["rules"], tag_rule("billed", "yes"));

    let team = seed_owner_team(&pool, project, "Checkout").await?;
    let owners = json!({"grouping": "OwnerTeam"});
    assert_eq!(
        save_view(&pool, &service, &clickhouse, view, owners).await?,
        1
    );
    assert_eq!(
        names_of(&pool, view).await?,
        ["Marketplace", "Checkout", "The rest"]
    );
    assert_eq!(
        groups_of(&pool, view).await?[1]["key"],
        json!(team.to_string())
    );

    let back = json!({"grouping": "TagValue", "tagKey": "team"});
    assert_eq!(
        save_view(&pool, &service, &clickhouse, view, back).await?,
        2
    );
    assert_eq!(names_of(&pool, view).await?, by_team);

    // A view that was changed already when a budget came to name one of its groups keeps that
    // one, and the tag's value of the same name still gets its own.
    let named: Uuid = ids().await?[1];
    let budget = json!({"name": "Platform", "monthlyAmount": 100, "scope": "costGroup", "cloudCostGroupId": named.to_string()});
    seed(&pool, &p, "CloudBudget", budget).await?;
    sqlx::query(r#"UPDATE "CloudCostView" SET "tagKey" = 'cost-center' WHERE "_id" = $1"#)
        .bind(view)
        .execute(&pool)
        .await?;
    let with_the_named = [
        "Marketplace",
        "platform",
        "cc-100",
        "platform (2)",
        "cc-200",
        "The rest",
    ];
    for made in [3, 0] {
        assert_eq!(make_groups(&pool, &service, &clickhouse, view).await?, made);
        assert_eq!(names_of(&pool, view).await?, with_the_named);
    }
    assert_eq!(ids().await?[1], named);
    Ok(())
}

/// Deletes the group of a view that is called `name`.
async fn delete_group(
    pool: &PgPool,
    service: &Arc<PgService>,
    view: Uuid,
    name: &str,
) -> TestResult {
    let id: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "CloudCostGroup" WHERE "cloudCostViewId" = $1 AND "name" = $2"#,
    )
    .bind(view)
    .bind(name)
    .fetch_one(pool)
    .await?;
    let table = find_table("CloudCostGroup").ok_or("CloudCostGroup is a table")?;
    let root = InteractionProps::root();
    service.delete_one_by_id(table, id, false, &root).await?;
    Ok(())
}

/// A group OneUptime made that a person deletes stays deleted, through the hourly run and a save
/// of its view, while a new value gets its group (#20683).
#[tokio::test]
async fn a_made_group_that_a_person_deletes_is_not_made_again() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse().await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let project = seed_project(&pool).await?;
    let service = hooked(&pool)?;
    let costs = [
        ("USD", json!({"team": "Core"}), 40.0),
        ("USD", json!({"team": "payments"}), 10.0),
    ];
    insert_costs(&clickhouse, project, &costs).await?;
    let view = create(
        &service,
        "CloudCostView",
        json!({"projectId": project.to_string(), "name": "By team",
            "grouping": "TagValue", "tagKey": "team"}),
        &InteractionProps::root(),
    )
    .await?;
    assert_eq!(make_groups(&pool, &service, &clickhouse, view).await?, 2);

    delete_group(&pool, &service, view, "Core").await?;
    let new_value = [("USD", json!({"team": "data"}), 5.0)];
    insert_costs(&clickhouse, project, &new_value).await?;
    let same = json!({"name": "By team, still", "grouping": "TagValue", "tagKey": "team"});
    assert_eq!(
        save_view(&pool, &service, &clickhouse, view, same).await?,
        1
    );
    assert_eq!(names_of(&pool, view).await?, ["payments", "data"]);

    // The hourly run reads the values again, as after a read of the costs.
    sqlx::query(r#"UPDATE "CloudCostView" SET "groupsMadeAt" = NULL"#)
        .execute(&pool)
        .await?;
    let made = run(&pool, &service, &clickhouse, json!({}))
        .await?
        .map_err(|error| format!("{error:?}"))?;
    assert_eq!(made.records_processed, 0, "{}", made.summary);
    assert_eq!(names_of(&pool, view).await?, ["payments", "data"]);
    Ok(())
}

/// Gives the groups of a view that have one of these names the rule that takes the costs of
/// `team`, as a person does.
async fn rewrite(
    service: &Arc<PgService>,
    (project, view): (Uuid, Uuid),
    names: &[&str],
    team: &str,
) -> Result<u64, DbError> {
    let table = find_table("CloudCostGroup")
        .ok_or_else(|| DbError::BadData("CloudCostGroup is a table".to_string()))?;
    let groups = data(json!({
        "cloudCostViewId": view.to_string(),
        "name": {"_type": "Includes", "value": names},
    }));
    let rules = data(json!({"rules": tag_rule("team", team)}));
    let update = UpdateBy::new(groups, rules, person_of(project));
    service.update_by(table, update).await
}

/// In a view that a person has changed to groups of their own, the rules of the groups that
/// OneUptime made may be changed, and such a group is the person's. When OneUptime makes the
/// view's groups again, it leaves that one as it is and makes none in its place (#20682).
#[tokio::test]
async fn the_rules_of_a_made_group_may_be_changed_in_a_view_of_own_groups() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse().await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let project = seed_project(&pool).await?;
    let service = hooked(&pool)?;
    let costs = [
        ("USD", json!({"team": "core"}), 40.0),
        ("USD", json!({"team": "payments"}), 10.0),
    ];
    insert_costs(&clickhouse, project, &costs).await?;
    let view = create(
        &service,
        "CloudCostView",
        json!({"projectId": project.to_string(), "name": "By team",
            "grouping": "TagValue", "tagKey": "team"}),
        &InteractionProps::root(),
    )
    .await?;
    assert_eq!(make_groups(&pool, &service, &clickhouse, view).await?, 2);
    let of = (project, view);
    let refused = refusal(rewrite(&service, of, &["core"], "payments").await);
    assert!(refused.contains(AUTOMATIC_RULES_ERROR), "{refused}");

    // Of two that are given the same rule, the one that has it already stays OneUptime's.
    let own_groups = json!({"grouping": "Rules"});
    save_view(&pool, &service, &clickhouse, view, own_groups).await?;
    rewrite(&service, of, &["core", "payments"], "payments").await?;
    let group = |name: &str, key: Value| json!({"name": name, "key": key, "rules": tag_rule("team", "payments"), "team": null});
    let groups = [
        group("core", Value::Null),
        group("payments", json!("payments")),
    ];
    assert_eq!(groups_of(&pool, view).await?, groups);

    let by_team = json!({"grouping": "TagValue", "tagKey": "team"});
    assert_eq!(
        save_view(&pool, &service, &clickhouse, view, by_team).await?,
        0
    );
    assert_eq!(groups_of(&pool, view).await?, groups);
    let refused = refusal(rewrite(&service, of, &["payments"], "data").await);
    assert!(refused.contains(AUTOMATIC_RULES_ERROR), "{refused}");
    rewrite(&service, of, &["core"], "data").await?;
    assert_eq!(
        groups_of(&pool, view).await?[0]["rules"],
        tag_rule("team", "data")
    );
    Ok(())
}

/// A group OneUptime made that was changed since, or that something names, is not taken away
/// without a word: the change of the view that would do it is refused, naming the group, and
/// nothing is saved. Once nothing names it any more, the view is changed.
#[tokio::test]
async fn a_view_is_not_changed_while_that_takes_a_group_of_somebodys_away() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let project = seed_project(&pool).await?;
    let service = hooked(&pool)?;
    let root = InteractionProps::root();
    let p = project.to_string();
    let views = find_table("CloudCostView").ok_or("CloudCostView is a table")?;
    let groups = find_table("CloudCostGroup").ok_or("CloudCostGroup is a table")?;
    let widget = |id: Value| json!({"components": [{"arguments": {"cloudCostGroupId": id}}]});
    // What names the group `id` of the view `view`: a record of this table.
    let naming = |id: &str, view: &str| {
        [
            (
                "CloudBudget",
                json!({"name": "Payments", "monthlyAmount": 100, "scope": "costGroup", "cloudCostGroupId": id}),
            ),
            (
                "CloudCostLineItem",
                json!({"name": "Support", "amount": 5, "startDate": "2026-01-01T00:00:00Z", "cloudCostGroupId": id}),
            ),
            (
                "CloudCostReport",
                json!({"name": "Payments", "recurringInterval": {}, "cloudCostGroupId": id}),
            ),
            (
                "CloudCostGroup",
                json!({"name": "Shared", "order": 9, "cloudCostViewId": view, "sharedPercentages": {id: 100}}),
            ),
            (
                "Dashboard",
                json!({"name": "Spend", "dashboardViewConfig": widget(json!(id))}),
            ),
            (
                "Dashboard",
                json!({"name": "Spend", "dashboardViewConfig": widget(json!({"_type": "ObjectID", "value": id}))}),
            ),
        ]
    };
    for case in 0..7 {
        let view = json!({"projectId": p, "name": format!("View {case}"), "grouping": "TagValue", "tagKey": "team"});
        let view = create(&service, "CloudCostView", view, &root).await?;
        let mut payments = Uuid::nil();
        for value in ["core", "payments"] {
            let made = json!({
                "projectId": p, "cloudCostViewId": view.to_string(), "name": value,
                "automaticKey": value, "rules": tag_rule("team", value),
            });
            payments = create(&service, "CloudCostGroup", made, &root).await?;
        }
        let named_by = naming(&payments.to_string(), &view.to_string());
        let named_by = match named_by.into_iter().nth(case) {
            Some((table, record)) => {
                let id = seed(&pool, &p, table, record).await?;
                Some((find_table(table).ok_or("a table")?, Uuid::parse_str(&id)?))
            }
            // The last case: a person renamed it.
            None => {
                let renamed = data(json!({"name": "payments and checkout"}));
                service
                    .update_one_by_id(groups, payments, renamed, None, &person_of(project))
                    .await?;
                None
            }
        };
        let before = groups_of(&pool, view).await?;
        for change in [
            json!({"tagKey": "cost-center"}),
            json!({"grouping": "OwnerTeam"}),
        ] {
            let refused = refusal(
                service
                    .update_one_by_id(views, view, data(change), None, &root)
                    .await,
            );
            assert!(refused.contains("name: payments"), "{case}: {refused}");
            assert!(refused.contains("Make a new view instead."), "{refused}");
        }
        let held: (String, Option<String>) =
            sqlx::query_as(r#"SELECT "grouping", "tagKey" FROM "CloudCostView" WHERE "_id" = $1"#)
                .bind(view)
                .fetch_one(&pool)
                .await?;
        assert_eq!(held, ("TagValue".to_string(), Some("team".to_string())));
        assert_eq!(groups_of(&pool, view).await?, before);

        // Its groups are written by hand from now on: they stay as they are.
        let by_hand = data(json!({"grouping": "Rules"}));
        service
            .update_one_by_id(views, view, by_hand, None, &root)
            .await?;
        let another_tag = json!({"grouping": "TagValue", "tagKey": "cost-center"});
        if let Some((table, id)) = named_by {
            service.delete_one_by_id(table, id, false, &root).await?;
            service
                .update_one_by_id(views, view, data(another_tag), None, &root)
                .await?;
        } else {
            let refused = service.update_one_by_id(views, view, data(another_tag), None, &root);
            assert!(refusal(refused.await).contains("payments and checkout"));
        }
    }
    Ok(())
}

fn grant(permission: &str) -> UserPermission {
    UserPermission {
        permission: permission.to_string(),
        label_ids: Vec::new(),
        is_block_permission: false,
        scope: None::<PermissionScope>,
        team_id: None,
        team_name: None,
    }
}

fn bearer(
    resolver: &InMemoryAuthResolver,
    project: Uuid,
    permission: &str,
) -> Result<String, AnyError> {
    let user = Uuid::new_v4().to_string();
    resolver.set_user_global_permissions(
        user.clone(),
        UserGlobalAccessPermission {
            project_ids: vec![project.to_string()],
            global_permissions: Vec::new(),
        },
    );
    resolver.set_user_tenant_permissions(
        user.clone(),
        project.to_string(),
        UserTenantAccessPermission {
            permissions: vec![grant(permission)],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let token = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: user,
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;
    Ok(format!("Bearer {token}"))
}

/// The page's button makes a view's groups now, and says how many; someone who may only read
/// the costs is refused, and nothing is made.
#[tokio::test]
async fn the_button_makes_a_views_groups_for_whoever_may_create_one() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse().await?);
    let project = seed_project(&pool).await?;
    let service = hooked(&pool)?;
    insert_costs(
        &clickhouse,
        project,
        &[("USD", json!({"cost-center": "R&D"}), 10.0)],
    )
    .await?;
    let view = create(
        &service,
        "CloudCostView",
        json!({"projectId": project.to_string(), "name": "By cost center",
            "grouping": "TagValue", "tagKey": "cost-center"}),
        &InteractionProps::root(),
    )
    .await?;
    let resolver = Arc::new(InMemoryAuthResolver::new(concat!(
        "cost-groups",
        "-signing"
    )));
    resolver.add_project(ProjectAuthState {
        project_id: project.to_string(),
        is_blocked: false,
        current_plan: None,
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let router = routes(Arc::new(CostGroupRoutesState {
        auth: resolver.clone(),
        service: Arc::clone(&service),
        pool: pool.clone(),
        clickhouse: Some(clickhouse),
        products: Arc::new(ServerProducts::new(Arc::clone(&service), "", false)),
    }));
    let ask = |view: String, authorization: String| {
        let router = router.clone();
        async move {
            let request = Request::builder()
                .method(Method::POST)
                .uri(format!("/cloud-cost-view/{view}/make-groups"))
                .header("authorization", authorization)
                .header("tenantid", project.to_string())
                .header("content-type", "application/json")
                .body(Body::from("{}"))?;
            let response = router.oneshot(request).await?;
            let status = response.status();
            let body = response.into_body().collect().await?.to_bytes();
            Ok::<_, AnyError>((
                status,
                serde_json::from_slice::<Value>(&body).unwrap_or(Value::Null),
            ))
        }
    };
    let reader = bearer(&resolver, project, "CloudViewer")?;
    let owner = bearer(&resolver, project, "ProjectOwner")?;

    let (status, refused) = ask(view.to_string(), reader).await?;
    assert!(status.is_client_error(), "{status} {refused}");
    assert_eq!(refused["message"], MAY_NOT_MAKE_GROUPS, "{refused}");
    assert!(groups_of(&pool, view).await?.is_empty());

    let (status, made) = ask(view.to_string(), owner.clone()).await?;
    assert_eq!(status, StatusCode::OK, "{made}");
    assert_eq!(made, json!({"made": 1}));
    assert_eq!(groups_of(&pool, view).await?[0]["name"], "R&D");
    let (status, made) = ask(view.to_string(), owner.clone()).await?;
    assert_eq!((status, made), (StatusCode::OK, json!({"made": 0})));
    // One that a person deleted is made again, as the button is pressed for the missing ones.
    delete_group(&pool, &service, view, "R&D").await?;
    let (status, made) = ask(view.to_string(), owner.clone()).await?;
    assert_eq!((status, made), (StatusCode::OK, json!({"made": 1})));

    let (status, gone) = ask(Uuid::new_v4().to_string(), owner).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{gone}");
    Ok(())
}
