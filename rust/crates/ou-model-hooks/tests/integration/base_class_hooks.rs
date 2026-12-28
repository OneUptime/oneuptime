//! The hooks of Node's generic base classes, which `ou-model-hooks` registers under the tables
//! of their subclasses, run by `PgService` over a real PostgreSQL holding the Node release's
//! schema (`OU_TEST_PG_URL`; skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`).

use async_trait::async_trait;
use ou_db_pg::{
    CreateBy, DbError, HookContext, InteractionProps, ModelHooks, OnCreate, PgHookRegistry, PgRow,
    PgService, PgServiceConfig, PlanType, SqlxPgExecutor, UpdateBy, UserPermission,
    UserTenantAccessPermission,
};
use ou_model_hooks::label_and_owner_rules::{
    CREATOR_TEAM_OWNER_RULE_ADDS_NOTHING_MESSAGE, INHERITING_LABEL_RULE_ADDS_NOTHING_MESSAGE,
    INHERITING_OWNER_RULE_ADDS_NOTHING_MESSAGE, LABEL_RULE_ADDS_NOTHING_MESSAGE,
    OWNER_RULE_ADDS_NOTHING_MESSAGE,
};
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const OTHER_PROJECT: &str = "22222222-2222-4222-8222-222222222222";
const OWNER: &str = "33333333-3333-4333-8333-333333333333";
const LABEL: &str = "44444444-4444-4444-8444-444444444444";
const THEIR_LABEL: &str = "55555555-5555-4555-8555-555555555555";
const TEAM: &str = "66666666-6666-4666-8666-666666666666";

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

/// A rule's own hooks, as a crate that ports them registers them: they hear of each create
/// that reaches them.
#[derive(Default)]
struct OwnRuleHooks {
    heard: Mutex<Vec<String>>,
}

#[async_trait]
impl ModelHooks for OwnRuleHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let name = create_by.data.get("name").and_then(Value::as_str);
        self.heard.lock().push(name.unwrap_or_default().to_string());
        Ok(OnCreate::new(create_by))
    }
}

/// A service with this crate's hooks over `pool`, and its own hooks on `IncidentLabelRule`,
/// registered first; the pool holds two projects, a label of each, a team of the first and
/// its owner.
async fn seeded(
    pool: &PgPool,
) -> Result<(PgService, Arc<OwnRuleHooks>), Box<dyn std::error::Error>> {
    let statements = [
        format!("INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{PROJECT}', 1, 'Acme', 'acme')"),
        format!("INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{OTHER_PROJECT}', 1, 'Globex', 'globex')"),
        format!("INSERT INTO \"User\" (_id, version, email, slug) VALUES ('{OWNER}', 1, 'owner@example.com', 'owner')"),
        format!("INSERT INTO \"Label\" (_id, version, \"projectId\", name, slug, color) VALUES ('{LABEL}', 1, '{PROJECT}', 'Prod', 'prod', '#000000')"),
        format!("INSERT INTO \"Label\" (_id, version, \"projectId\", name, slug, color) VALUES ('{THEIR_LABEL}', 1, '{OTHER_PROJECT}', 'Prod', 'prod', '#000000')"),
        format!("INSERT INTO \"Team\" (_id, version, \"projectId\", name, slug) VALUES ('{TEAM}', 1, '{PROJECT}', 'SRE', 'sre')"),
    ];
    for sql in statements {
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .execute(pool)
            .await?;
    }
    let own = Arc::new(OwnRuleHooks::default());
    let mut hooks = PgHookRegistry::new();
    hooks.register("IncidentLabelRule", own.clone())?;
    register_model_hooks(&mut hooks, &ModelHookDeps::default())?;
    let config = PgServiceConfig {
        hooks,
        ..PgServiceConfig::default()
    };
    let service = PgService::new(Arc::new(SqlxPgExecutor::new(pool.clone(), None)), config);
    Ok((service, own))
}

/// Why a create of `data` in `table` by `props` is refused; an error when it is not refused so.
async fn refusal(
    service: &PgService,
    table_name: &str,
    data: Value,
    props: &InteractionProps,
) -> Result<String, Box<dyn std::error::Error>> {
    let mut data = row(data);
    data.insert("projectId".to_string(), json!(PROJECT));
    match service
        .create(table(table_name)?, data, props, vec![])
        .await
    {
        Err(DbError::BadData(message)) => Ok(message),
        Err(other) => Err(format!("refused otherwise: {other}").into()),
        Ok(created) => Err(format!("created {:?}", created.record).into()),
    }
}

/// Creates `data` in `table` by `props`, returning the row.
async fn create(
    service: &PgService,
    table_name: &str,
    data: Value,
    props: &InteractionProps,
) -> Result<PgRow, Box<dyn std::error::Error>> {
    let mut data = row(data);
    data.insert("projectId".to_string(), json!(PROJECT));
    Ok(service
        .create(table(table_name)?, data, props, vec![])
        .await?
        .record)
}

#[tokio::test]
async fn a_new_label_or_owner_rule_that_adds_nothing_is_refused() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (service, own) = seeded(&pool).await?;
    let root = InteractionProps::root();
    let owner = project_owner();

    // Whoever creates it, OneUptime included, in the words of the fields it names.
    for (rule, message) in [
        ("MonitorLabelRule", LABEL_RULE_ADDS_NOTHING_MESSAGE),
        (
            "IncidentLabelRule",
            INHERITING_LABEL_RULE_ADDS_NOTHING_MESSAGE,
        ),
        ("MonitorOwnerRule", OWNER_RULE_ADDS_NOTHING_MESSAGE),
        (
            "ScheduledMaintenanceOwnerRule",
            INHERITING_OWNER_RULE_ADDS_NOTHING_MESSAGE,
        ),
        (
            "IncidentOwnerRule",
            CREATOR_TEAM_OWNER_RULE_ADDS_NOTHING_MESSAGE,
        ),
    ] {
        for props in [&root, &owner] {
            let refused = refusal(&service, rule, json!({"name": "Empty"}), props).await?;
            assert_eq!(refused, message, "{rule}");
        }
    }

    // An empty list, and a switch that is off, add nothing.
    for empty in [
        json!({"name": "Blank", "labelsToAdd": []}),
        json!({"name": "Blank", "inheritLabelsFromMonitors": false}),
    ] {
        let refused = refusal(&service, "IncidentLabelRule", empty, &owner).await?;
        assert_eq!(refused, INHERITING_LABEL_RULE_ADDS_NOTHING_MESSAGE);
    }

    // It reads nothing, so it answers first: before the records the rule names are looked
    // up, and before the table's own hooks.
    let foreign = json!({"name": "Foreign", "monitorLabels": [THEIR_LABEL]});
    let refused = refusal(&service, "IncidentLabelRule", foreign, &owner).await?;
    assert_eq!(refused, INHERITING_LABEL_RULE_ADDS_NOTHING_MESSAGE);
    assert!(own.heard.lock().is_empty());

    // A rule that adds a label, a team, or inherits, is created - and the table's own hooks
    // run as they would without the base class.
    for added in [
        json!({"name": "By id", "labelsToAdd": [LABEL]}),
        json!({"name": "By record", "labelsToAdd": [{"_id": LABEL}]}),
        json!({"name": "As the wire writes it", "labelsToAdd": [{"_type": "ObjectID", "value": LABEL}]}),
        json!({"name": "Inheriting", "inheritLabelsFromServices": true}),
    ] {
        create(&service, "IncidentLabelRule", added, &owner).await?;
    }
    assert_eq!(
        own.heard.lock().clone(),
        vec!["By id", "By record", "As the wire writes it", "Inheriting"]
    );
    create(
        &service,
        "MonitorOwnerRule",
        json!({"name": "Team", "ownerTeams": [TEAM]}),
        &owner,
    )
    .await?;
    let teams = json!({"name": "Creator's team", "creatorTeams": [{"id": TEAM}]});
    let created = create(&service, "IncidentOwnerRule", teams, &owner).await?;

    // An update is not held to it: an edit may empty a rule.
    let id = created.get("_id").and_then(Value::as_str).ok_or("no _id")?;
    let emptied = UpdateBy::new(
        row(json!({"_id": id})),
        row(json!({"creatorTeams": []})),
        owner.clone(),
    );
    assert_eq!(
        service
            .update_by(table("IncidentOwnerRule")?, emptied)
            .await?,
        1
    );

    // Past the hooks, as Node's ignoreHooks: nothing is checked.
    let mut quiet = root.clone();
    quiet.ignore_hooks = true;
    create(
        &service,
        "MonitorLabelRule",
        json!({"name": "Unchecked"}),
        &quiet,
    )
    .await?;
    let (count,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM \"MonitorLabelRule\" WHERE name = 'Unchecked' AND \"deletedAt\" IS NULL",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(count, 1);
    Ok(())
}
