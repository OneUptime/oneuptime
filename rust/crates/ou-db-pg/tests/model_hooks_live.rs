//! A model's hooks over a real PostgreSQL holding the Node release's schema (`OU_TEST_PG_URL`;
//! skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`): a hook writes and reads other
//! tables through the service its write runs through, and hears of a write PostgreSQL refuses.

use async_trait::async_trait;
use ou_db_pg::{
    CarryForward, CreateBy, DbError, DeleteBy, FailedStatement, FindBy, HookContext,
    InteractionProps, ModelHooks, OnCreate, OnDelete, PgHookRegistry, PgRow, PgService,
    PgServiceConfig, PlanType, SqlxPgExecutor, UserPermission, UserTenantAccessPermission,
    WriteStep,
};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const OWNER: &str = "44444444-4444-4444-8444-444444444444";
const NO_PROJECT: &str = "99999999-9999-4999-8999-999999999999";

fn table(name: &str) -> Result<&'static PgTableDescriptor, DbError> {
    find_pg_table(name).ok_or_else(|| DbError::BadData(format!("no table {name}")))
}

fn row(value: Value) -> PgRow {
    value.as_object().cloned().unwrap_or_default()
}

async fn seed(pool: &PgPool) -> Result<(), sqlx::Error> {
    let statements = [
        format!("INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{PROJECT}', 1, 'Acme', 'acme')"),
        format!("INSERT INTO \"User\" (_id, version, email, slug) VALUES ('{OWNER}', 1, 'owner@example.com', 'owner')"),
    ];
    for sql in statements {
        sqlx::query(&sql).execute(pool).await?;
    }
    Ok(())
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

/// A team's hooks: its creator joins it, and its members leave with it.
#[derive(Default)]
struct TeamHooks {
    failures: Mutex<Vec<(String, FailedStatement, bool)>>,
}

#[async_trait]
impl ModelHooks for TeamHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let name = create_by
            .data
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        create_by.data.insert(
            "description".to_string(),
            Value::String(format!("The {name} team")),
        );
        let creator = create_by.props.user_id.clone();
        Ok(OnCreate::with_carry_forward(
            create_by,
            CarryForward::new(creator),
        ))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let Some(Some(creator)) = on_create.carry_forward.get::<Option<String>>() else {
            return Ok(created);
        };
        let member = row(json!({
            "teamId": created.get("_id"),
            "projectId": created.get("projectId"),
            "userId": creator,
            "hasAcceptedInvitation": true,
        }));
        ctx.service
            .create_with(
                table("TeamMember")?,
                CreateBy::new(member, InteractionProps::root()),
            )
            .await?;
        Ok(created)
    }

    async fn on_create_error(
        &self,
        _ctx: HookContext<'_>,
        error: &DbError,
        on_create: Option<&mut OnCreate>,
        statement: FailedStatement,
    ) {
        self.failures
            .lock()
            .push((error.to_string(), statement, on_create.is_some()));
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        // The members, read before the team goes, for onDeleteSuccess.
        let mut members = FindBy::new(Map::new(), InteractionProps::root());
        if let Some(team) = delete_by.query.get("_id") {
            members.query.insert("teamId".to_string(), team.clone());
        }
        let found = ctx.service.find_with(table("TeamMember")?, members).await?;
        let ids: Vec<Value> = found
            .rows
            .iter()
            .filter_map(|member| member.get("_id").cloned())
            .collect();
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(ids),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let ids = on_delete
            .carry_forward
            .take::<Vec<Value>>()
            .unwrap_or_default();
        let query = row(json!({"_id": {"_type": "Includes", "value": ids}}));
        ctx.service
            .delete_by(
                table("TeamMember")?,
                DeleteBy::new(query, InteractionProps::root()),
            )
            .await?;
        Ok(())
    }
}

#[tokio::test]
async fn hooks_write_other_tables_through_the_service_and_hear_of_refused_writes() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let hooks = Arc::new(TeamHooks::default());
    let mut registry = PgHookRegistry::new();
    registry.register("Team", hooks.clone())?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: registry,
            ..PgServiceConfig::default()
        },
    );
    let teams = table("Team")?;

    // The team as onBeforeCreate left it, and its creator a member of it.
    let created = service
        .create(teams, row(json!({"name": "SRE"})), &project_owner(), vec![])
        .await?;
    let team = Uuid::parse_str(created.record["_id"].as_str().ok_or("no _id")?)?;
    let (description,): (Option<String>,) =
        sqlx::query_as("SELECT description FROM \"Team\" WHERE _id = $1")
            .bind(team)
            .fetch_one(&pool)
            .await?;
    assert_eq!(description.as_deref(), Some("The SRE team"));
    let members: Vec<(Uuid, bool)> = sqlx::query_as(
        "SELECT \"userId\", \"hasAcceptedInvitation\" FROM \"TeamMember\" WHERE \"teamId\" = $1 AND \"deletedAt\" IS NULL",
    )
    .bind(team)
    .fetch_all(&pool)
    .await?;
    assert_eq!(members, vec![(Uuid::parse_str(OWNER)?, true)]);

    // Its members leave with it.
    assert_eq!(
        service
            .delete_one_by_id(teams, team, false, &project_owner())
            .await?,
        1
    );
    let (left,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM \"TeamMember\" WHERE \"teamId\" = $1 AND \"deletedAt\" IS NULL",
    )
    .bind(team)
    .fetch_one(&pool)
    .await?;
    assert_eq!(left, 0);

    // A write PostgreSQL refuses: onCreateError hears it was the INSERT, in its own
    // transaction, with the create onBeforeCreate left.
    let refused = service
        .create(
            teams,
            row(json!({"name": "Ghost", "projectId": NO_PROJECT})),
            &InteractionProps::root(),
            vec![],
        )
        .await;
    assert!(refused.is_err());
    let failures = hooks.failures.lock().clone();
    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0].1, FailedStatement::write(true));
    assert_eq!(failures[0].1.failed_step, WriteStep::Write);
    assert!(failures[0].2);
    Ok(())
}
