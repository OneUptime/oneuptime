//! A record says who created it and who last changed it (Node's `RecordActor`, #10290), in the
//! words the dashboard reads: a person, an API key, a workflow, an assistant for the person it
//! acts for, a server admin or OneUptime itself - over a real PostgreSQL holding the Node release's
//! schema (`OU_TEST_PG_URL`; skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`).

use chrono::{DateTime, Utc};
use ou_db_pg::{
    InteractionProps, PgRow, PgService, PgServiceConfig, PlanType, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission, UserType,
};
use ou_schema_ir::find_pg_table;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const PERSON: &str = "22222222-2222-4222-8222-222222222222";
const ADMIN: &str = "33333333-3333-4333-8333-333333333333";
const KEY: &str = "44444444-4444-4444-8444-444444444444";
const CONNECTION: &str = "55555555-5555-4555-8555-555555555555";
const WORKFLOW: &str = "66666666-6666-4666-8666-666666666666";

/// Whom a record names: what kind of caller, the key's, the workflow's or the connection's ID, and
/// the person.
type By = (Option<String>, Option<Uuid>, Option<Uuid>);

const NOBODY: By = (None, None, None);

fn by(kind: &str, actor: Option<&str>, person: Option<&str>) -> Result<By, uuid::Error> {
    let id = |id: Option<&str>| id.map(Uuid::parse_str).transpose();
    Ok((Some(kind.to_string()), id(actor)?, id(person)?))
}

/// `props`, allowed everything in the project.
fn allowed(mut props: InteractionProps) -> InteractionProps {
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

/// Everybody who writes a record, and whom Node's record then names.
fn callers() -> Result<Vec<(InteractionProps, By)>, uuid::Error> {
    let person = allowed(InteractionProps::for_user(PERSON, Some(PROJECT)));
    let assistant = InteractionProps {
        mcp_oauth_grant_id: Some(CONNECTION.to_string()),
        mcp_client_name: Some("Claude".to_string()),
        ..person.clone()
    };
    let workflow = allowed(InteractionProps {
        user_type: UserType::Workflow,
        workflow_id: Some(WORKFLOW.to_string()),
        tenant_id: Some(PROJECT.to_string()),
        ..InteractionProps::public()
    });
    let admin = InteractionProps {
        tenant_id: Some(PROJECT.to_string()),
        ..InteractionProps::master_admin(Some(ADMIN))
    };
    let assistant_said = by("McpClient", Some(CONNECTION), Some(PERSON))?;
    Ok(vec![
        (person, by("User", None, Some(PERSON))?),
        (
            allowed(InteractionProps::for_api_key(PROJECT, KEY, Some("CI"))),
            by("ApiKey", Some(KEY), None)?,
        ),
        (assistant.clone(), assistant_said.clone()),
        (workflow, by("Workflow", Some(WORKFLOW), None)?),
        (admin, by("MasterAdmin", None, Some(ADMIN))?),
        // What OneUptime writes because an assistant asked for it is the assistant's.
        (assistant.on_behalf_of(), assistant_said),
        // A note posted from Slack, say, is the person's who posted it.
        (
            InteractionProps {
                user_id: Some(PERSON.to_string()),
                ..InteractionProps::root()
            },
            by("User", None, Some(PERSON))?,
        ),
    ])
}

/// What a label says of who made it and who last changed it.
#[derive(Debug, Clone, PartialEq)]
struct Said {
    created: By,
    changed: By,
    changed_at: Option<DateTime<Utc>>,
}

struct Labels {
    pool: PgPool,
    service: PgService,
}

impl Labels {
    async fn seed(pool: PgPool) -> TestResult<Self> {
        for sql in [
            format!("INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{PROJECT}', 1, 'Acme', 'acme')"),
            format!("INSERT INTO \"User\" (_id, version, email, slug) VALUES ('{PERSON}', 1, 'person@example.com', 'person')"),
            format!("INSERT INTO \"User\" (_id, version, email, slug) VALUES ('{ADMIN}', 1, 'admin@example.com', 'admin')"),
        ] {
            sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .execute(&pool)
                .await?;
        }
        let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
        let service = PgService::new(executor, PgServiceConfig::default());
        Ok(Self { pool, service })
    }

    async fn create(
        &self,
        name: &str,
        more: &[(&str, &str)],
        by: &InteractionProps,
    ) -> TestResult<Uuid> {
        let table = find_pg_table("Label").ok_or("no labels")?;
        let mut data = PgRow::from_iter([
            ("projectId".to_string(), json!(PROJECT)),
            ("name".to_string(), json!(name)),
            ("color".to_string(), json!("#000000")),
        ]);
        for (column, value) in more {
            data.insert((*column).to_string(), json!(value));
        }
        let created = self.service.create(table, data, by, Vec::new()).await?;
        let id = created.record.get("_id").and_then(Value::as_str);
        Ok(Uuid::parse_str(id.ok_or("no id")?)?)
    }

    /// `by` gives the label another description, and it says so.
    async fn describe(&self, label: Uuid, words: &str, by: &InteractionProps) -> TestResult<Said> {
        let table = find_pg_table("Label").ok_or("no labels")?;
        let data = PgRow::from_iter([("description".to_string(), json!(words))]);
        self.service
            .update_one_by_id(table, label, data, None, by)
            .await?;
        self.said(label).await
    }

    async fn said(&self, label: Uuid) -> TestResult<Said> {
        type Row = (Option<String>, Option<Uuid>, Option<Uuid>);
        let created: Row = sqlx::query_as(
            r#"SELECT "createdByActorType", "createdByActorId", "createdByUserId"
               FROM "Label" WHERE _id = $1"#,
        )
        .bind(label)
        .fetch_one(&self.pool)
        .await?;
        let changed: Row = sqlx::query_as(
            r#"SELECT "lastModifiedByActorType", "lastModifiedByActorId", "lastModifiedByUserId"
               FROM "Label" WHERE _id = $1"#,
        )
        .bind(label)
        .fetch_one(&self.pool)
        .await?;
        let changed_at =
            sqlx::query_scalar(r#"SELECT "lastModifiedAt" FROM "Label" WHERE _id = $1"#)
                .bind(label)
                .fetch_one(&self.pool)
                .await?;
        Ok(Said {
            created,
            changed,
            changed_at,
        })
    }
}

/// A new record names who made it, and nobody who changed it.
#[tokio::test]
async fn a_new_record_names_who_made_it() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let labels = Labels::seed(pool).await?;
    let mut cases = callers()?;
    cases.push((InteractionProps::root(), by("System", None, None)?));
    for (index, (props, created)) in cases.into_iter().enumerate() {
        let label = labels
            .create(&format!("Label {index}"), &[], &props)
            .await?;
        let said = Said {
            created,
            changed: NOBODY,
            changed_at: None,
        };
        assert_eq!(labels.said(label).await?, said);
    }

    // OneUptime's own write may name the person it acts for in the record, and the kind of caller.
    let root = InteractionProps::root();
    let named = [("createdByUserId", PERSON)];
    let label = labels.create("From Slack", &named, &root).await?;
    let said = labels.said(label).await?;
    assert_eq!(said.created, by("User", None, Some(PERSON))?);
    let named = [("createdByActorType", "ApiKey"), ("createdByActorId", KEY)];
    let label = labels.create("From a key", &named, &root).await?;
    let said = labels.said(label).await?;
    assert_eq!(said.created, by("ApiKey", Some(KEY), None)?);
    Ok(())
}

/// A record names the last who changed it, whole: nothing of who changed it before stays. What
/// OneUptime writes on its own - a status, a last report - and a write that leaves the record as
/// it is are no one's change.
#[tokio::test]
async fn a_change_names_whoever_made_it_and_nobody_before() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let labels = Labels::seed(pool).await?;
    let callers = callers()?;
    let (person, created) = &callers[0];
    let label = labels.create("Payments", &[], person).await?;
    let mut last = labels.said(label).await?.changed_at;
    for (index, (props, changed)) in callers.iter().chain([&callers[0]]).enumerate() {
        let words = format!("Words {index}");
        let said = labels.describe(label, &words, props).await?;
        assert_eq!((&said.created, &said.changed), (created, changed));
        assert!(said.changed_at > last, "{said:?} after {last:?}");
        last = said.changed_at;

        // The same again, by somebody else.
        let (other, _) = &callers[(index + 1) % callers.len()];
        assert_eq!(labels.describe(label, &words, other).await?, said);
        let own = format!("Words {index}, and OneUptime's");
        let root = InteractionProps::root();
        assert_eq!(labels.describe(label, &own, &root).await?, said);
    }
    Ok(())
}
