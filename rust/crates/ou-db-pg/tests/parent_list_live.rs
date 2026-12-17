//! Records read through a list of parents (`@CanAccessIfCanReadOn("statusPages")`: an
//! announcement's status pages), against a real PostgreSQL holding the Node release's schema
//! (`OU_TEST_PG_URL`; skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`): a caller reads the
//! announcements on a status page they read, none on a page their block on reading pages takes
//! away, and none at all without a read of status pages - as Node's `BasePermission`
//! (`isHeldToParentRead`, `addParentAccessToQuery`) and `ReadPermission` hold them. A grant on
//! announcements limited to labels reaches those on a page carrying one, and those on no page,
//! which are about none of them (`ReadPermission.getGrantedLabelsCondition`).

use ou_db_pg::{
    DbError, InteractionProps, PgService, PgServiceConfig, PlanType, SqlxPgExecutor,
    UserPermission, UserTenantAccessPermission,
};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use serde_json::{Map, Value};
use sqlx::PgPool;
use std::collections::BTreeSet;
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "b4000000-0000-4000-8000-000000000001";
const CALLER: &str = "a4000000-0000-4000-8000-000000000001";
const PRODUCTION: &str = "c4000000-0000-4000-8000-000000000001";
const SECRET: &str = "c4000000-0000-4000-8000-000000000002";

// The pages: one carrying each label, one carrying none.
const PAGE_OF_PRODUCTION: &str = "d4000000-0000-4000-8000-000000000001";
const PAGE_OF_SECRET: &str = "d4000000-0000-4000-8000-000000000002";
const PAGE_UNLABELLED: &str = "d4000000-0000-4000-8000-000000000003";
const PAGE_DELETED: &str = "d4000000-0000-4000-8000-000000000004";
const SECRET_PAGE_DELETED: &str = "d4000000-0000-4000-8000-000000000005";

// The announcements, on the pages their names say.
const ON_PRODUCTION: &str = "e4000000-0000-4000-8000-000000000001";
const ON_SECRET: &str = "e4000000-0000-4000-8000-000000000002";
const ON_BOTH: &str = "e4000000-0000-4000-8000-000000000003";
const ON_UNLABELLED: &str = "e4000000-0000-4000-8000-000000000004";
const ON_NO_PAGE: &str = "e4000000-0000-4000-8000-000000000005";
const ON_DELETED_PRODUCTION: &str = "e4000000-0000-4000-8000-000000000006";
const ON_DELETED_SECRET: &str = "e4000000-0000-4000-8000-000000000007";

fn table(name: &str) -> Result<&'static PgTableDescriptor, String> {
    find_pg_table(name).ok_or_else(|| format!("no table {name}"))
}

/// The project, its labels and pages, and the announcements on them.
async fn seed(pool: &PgPool) -> Result<(), sqlx::Error> {
    let announcement =
        |id: &str| format!("('{id}', 1, '{PROJECT}', 'Planned work', 'seeded', now())");
    let announcements = [
        ON_PRODUCTION,
        ON_SECRET,
        ON_BOTH,
        ON_UNLABELLED,
        ON_NO_PAGE,
        ON_DELETED_PRODUCTION,
        ON_DELETED_SECRET,
    ]
    .map(announcement)
    .join(", ");
    let statements = [
        format!("INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{PROJECT}', 1, 'Acme', 'acme')"),
        format!("INSERT INTO \"User\" (_id, version, email, slug) VALUES ('{CALLER}', 1, 'caller@example.com', 'caller')"),
        format!("INSERT INTO \"Label\" (_id, version, \"projectId\", name, slug, color) VALUES ('{PRODUCTION}', 1, '{PROJECT}', 'Production', 'production', '#0000ff'), ('{SECRET}', 1, '{PROJECT}', 'Secret', 'secret', '#ff0000')"),
        format!("INSERT INTO \"StatusPage\" (_id, version, \"projectId\", name, slug) VALUES ('{PAGE_OF_PRODUCTION}', 1, '{PROJECT}', 'Production', 'production'), ('{PAGE_OF_SECRET}', 1, '{PROJECT}', 'Secret', 'secret'), ('{PAGE_UNLABELLED}', 1, '{PROJECT}', 'Plain', 'plain')"),
        format!("INSERT INTO \"StatusPage\" (_id, version, \"projectId\", name, slug, \"deletedAt\") VALUES ('{PAGE_DELETED}', 1, '{PROJECT}', 'Gone', 'gone', now()), ('{SECRET_PAGE_DELETED}', 1, '{PROJECT}', 'Secret, gone', 'secret-gone', now())"),
        format!("INSERT INTO \"StatusPageLabel\" (\"statusPageId\", \"labelId\") VALUES ('{PAGE_OF_PRODUCTION}', '{PRODUCTION}'), ('{PAGE_OF_SECRET}', '{SECRET}'), ('{PAGE_DELETED}', '{PRODUCTION}'), ('{SECRET_PAGE_DELETED}', '{SECRET}')"),
        format!("INSERT INTO \"StatusPageAnnouncement\" (_id, version, \"projectId\", title, description, \"showAnnouncementAt\") VALUES {announcements}"),
        format!("INSERT INTO \"AnnouncementStatusPage\" (\"announcementId\", \"statusPageId\") VALUES ('{ON_PRODUCTION}', '{PAGE_OF_PRODUCTION}'), ('{ON_SECRET}', '{PAGE_OF_SECRET}'), ('{ON_BOTH}', '{PAGE_OF_PRODUCTION}'), ('{ON_BOTH}', '{PAGE_OF_SECRET}'), ('{ON_UNLABELLED}', '{PAGE_UNLABELLED}'), ('{ON_DELETED_PRODUCTION}', '{PAGE_DELETED}'), ('{ON_DELETED_SECRET}', '{SECRET_PAGE_DELETED}')"),
    ];
    for sql in statements {
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .execute(pool)
            .await?;
    }
    Ok(())
}

/// A caller of the project holding `permissions`.
fn caller(permissions: Vec<UserPermission>) -> InteractionProps {
    let mut props = InteractionProps::for_user(CALLER, Some(PROJECT));
    props.current_plan = Some(PlanType::Enterprise);
    props.is_enterprise_edition = true;
    props.user_tenant_access_permission.insert(
        PROJECT.to_string(),
        UserTenantAccessPermission {
            permissions,
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

/// The ids of the announcements `props` reads.
async fn read_ids(
    service: &PgService,
    props: &InteractionProps,
) -> Result<BTreeSet<String>, Box<dyn std::error::Error>> {
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    let found = service
        .find_by(
            table("StatusPageAnnouncement")?,
            Map::new(),
            Some(&select),
            None,
            0,
            100,
            props,
            false,
        )
        .await?;
    Ok(found
        .rows
        .iter()
        .filter_map(|row| row.get("_id").and_then(Value::as_str))
        .map(str::to_lowercase)
        .collect())
}

fn ids(of: &[&str]) -> BTreeSet<String> {
    of.iter().map(|id| id.to_string()).collect()
}

#[tokio::test]
async fn announcements_are_read_through_the_status_pages_they_are_on_in_postgres() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let announcements = || UserPermission::allow("ReadStatusPageAnnouncement");

    // Pages read by a label: the announcements on a live page carrying it.
    let production_pages = caller(vec![
        announcements(),
        UserPermission::allow("ReadProjectStatusPage").with_labels([PRODUCTION]),
    ]);
    assert_eq!(
        read_ids(&service, &production_pages).await?,
        ids(&[ON_PRODUCTION, ON_BOTH])
    );

    // Every page but those a block takes away: no announcement on one of them, deleted or not.
    let not_secret = caller(vec![
        announcements(),
        UserPermission::allow("ReadProjectStatusPage"),
        UserPermission::block("ReadProjectStatusPage").with_labels([SECRET]),
    ]);
    assert_eq!(
        read_ids(&service, &not_secret).await?,
        ids(&[
            ON_PRODUCTION,
            ON_UNLABELLED,
            ON_NO_PAGE,
            ON_DELETED_PRODUCTION
        ])
    );

    // Announcements read by a label, every page read: those on a page carrying it, deleted or
    // not, and the one on no page.
    let production_announcements = caller(vec![
        announcements().with_labels([PRODUCTION]),
        UserPermission::allow("ReadProjectStatusPage"),
    ]);
    assert_eq!(
        read_ids(&service, &production_announcements).await?,
        ids(&[ON_PRODUCTION, ON_BOTH, ON_NO_PAGE, ON_DELETED_PRODUCTION])
    );

    // No read of status pages: refused.
    match read_ids(&service, &caller(vec![announcements()])).await {
        Err(error) => match error.downcast_ref::<DbError>() {
            Some(DbError::NotAuthorized(message)) => assert!(
                message.starts_with("You do not have permissions to read "),
                "{message}"
            ),
            other => return Err(format!("{other:?}").into()),
        },
        Ok(found) => return Err(format!("read {found:?}").into()),
    }
    Ok(())
}
