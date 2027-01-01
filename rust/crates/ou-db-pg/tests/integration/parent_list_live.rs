//! Records read through a list of parents (`@CanAccessIfCanReadOn("statusPages")`: an
//! announcement's status pages), against a real PostgreSQL holding the Node release's schema
//! (`OU_TEST_PG_URL`; skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`): a caller reads the
//! announcements on a status page they read, none on a page their block on reading pages takes
//! away, and none at all without a read of status pages - as Node's `BasePermission`
//! (`isHeldToParentRead`, `addParentAccessToQuery`) and `ReadPermission` hold them. A grant on
//! announcements limited to labels reaches those on a page carrying one, and those on no page,
//! which are about none of them (`ReadPermission.getGrantedLabelsCondition`). A page that is deleted
//! goes on keeping them from whoever its labels did.

use ou_db_pg::{
    DbError, InteractionProps, PgService, PgServiceConfig, PlanType, SqlxPgExecutor,
    UserPermission, UserTenantAccessPermission,
};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use serde_json::{Map, Value};
use sqlx::PgPool;
use std::collections::BTreeSet;
use std::sync::Arc;
use uuid::Uuid;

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
const ANOTHER_PAGE_OF_PRODUCTION: &str = "d4000000-0000-4000-8000-000000000006";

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

/// The id of the record of `kind`, announcements or their templates, that is on the pages
/// `announcement` is on.
fn of_kind(kind: &str, announcement: &str) -> String {
    match kind {
        "StatusPageAnnouncementTemplate" => announcement.replacen('e', "f", 1),
        _ => announcement.to_string(),
    }
}

/// The project, its labels and pages, and the announcements on them - and for each announcement a
/// template of one, on the same pages.
async fn seed(pool: &PgPool) -> Result<(), sqlx::Error> {
    let every = [
        ON_PRODUCTION,
        ON_SECRET,
        ON_BOTH,
        ON_UNLABELLED,
        ON_NO_PAGE,
        ON_DELETED_PRODUCTION,
        ON_DELETED_SECRET,
    ];
    let announcements = every
        .map(|id| format!("('{id}', 1, '{PROJECT}', 'Planned work', 'seeded', now())"))
        .join(", ");
    let templates = every
        .map(|id| of_kind("StatusPageAnnouncementTemplate", id))
        .map(|id| format!("('{id}', 1, '{PROJECT}', '{id}', 'Planned work', 'seeded')"))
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
        format!("INSERT INTO \"StatusPageAnnouncementTemplate\" (_id, version, \"projectId\", \"templateName\", title, description) VALUES {templates}"),
        "INSERT INTO \"AnnouncementTemplateStatusPage\" (\"announcementTemplateId\", \"statusPageId\") SELECT overlay(\"announcementId\"::text placing 'f' from 1)::uuid, \"statusPageId\" FROM \"AnnouncementStatusPage\"".to_string(),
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
    read_ids_of(service, "StatusPageAnnouncement", props).await
}

/// The ids of the records of `kind`, announcements or their templates, `props` reads.
async fn read_ids_of(
    service: &PgService,
    kind: &str,
    props: &InteractionProps,
) -> Result<BTreeSet<String>, Box<dyn std::error::Error>> {
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    let found = service
        .find_by(
            table(kind)?,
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

/// The list that says which pages an announcement is on loses its line as a page is deleted. Whoever a
/// label of the page kept the announcement from goes on not reading it, nor changing it: by a block
/// with the label on the pages, on the announcements or on a role that reads both, and by a grant
/// limited to other labels. An announcement on pages without labels, or on none, is read as before.
/// A block still goes by the page's labels once the announcement is put on another page, and a grant
/// by the labels of that one.
#[tokio::test]
async fn a_deleted_status_page_keeps_its_announcements_from_whom_its_labels_did_in_postgres(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let kinds = ["StatusPageAnnouncement", "StatusPageAnnouncementTemplate"];
    let read = kinds.map(|kind| format!("Read{kind}"));
    let edit = kinds.map(|kind| format!("Edit{kind}"));
    let pages = || UserPermission::allow("ReadProjectStatusPage");
    let whoever_is_blocked = |blocked: Vec<String>| {
        let blocks = blocked
            .into_iter()
            .map(|permission| UserPermission::block(permission).with_labels([SECRET]));
        let grants = read.iter().chain(&edit).map(UserPermission::allow);
        caller(grants.chain([pages()]).chain(blocks).collect())
    };
    let blocked_from = [
        whoever_is_blocked(vec!["ReadProjectStatusPage".to_string()]),
        whoever_is_blocked(read.to_vec()),
        caller(vec![
            UserPermission::allow("Viewer"),
            UserPermission::block("Viewer").with_labels([SECRET]),
        ]),
    ];
    let blocked_from_changing = whoever_is_blocked(edit.to_vec());
    let limited_to_production = caller(
        read.iter()
            .map(|permission| UserPermission::allow(permission).with_labels([PRODUCTION]))
            .chain([pages()])
            .collect(),
    );
    let of_others = ids(&[
        ON_PRODUCTION,
        ON_UNLABELLED,
        ON_NO_PAGE,
        ON_DELETED_PRODUCTION,
    ]);
    let of_production = ids(&[ON_PRODUCTION, ON_BOTH, ON_NO_PAGE, ON_DELETED_PRODUCTION]);
    let mut of_no_page_with_labels = of_production.clone();
    of_no_page_with_labels.insert(ON_UNLABELLED.to_string());

    for (when, limited) in [
        ("on the pages", of_production),
        ("once they are deleted", of_no_page_with_labels),
    ] {
        for kind in kinds {
            let named = |announcements: &BTreeSet<String>| -> BTreeSet<String> {
                let id = |announcement: &String| of_kind(kind, announcement);
                announcements.iter().map(id).collect()
            };
            for (number, blocked) in blocked_from.iter().enumerate() {
                assert_eq!(
                    read_ids_of(&service, kind, blocked).await?,
                    named(&of_others),
                    "{kind} {when}, block {number}"
                );
            }
            assert_eq!(
                read_ids_of(&service, kind, &limited_to_production).await?,
                named(&limited),
                "{kind} {when}"
            );
            let title = Map::from_iter([("title".to_string(), Value::from("Changed"))]);
            for (announcement, changed) in [(ON_SECRET, 0), (ON_BOTH, 0), (ON_PRODUCTION, 1)] {
                let id = Uuid::parse_str(&of_kind(kind, announcement))?;
                let asked = service
                    .update_one_by_id(
                        table(kind)?,
                        id,
                        title.clone(),
                        None,
                        &blocked_from_changing,
                    )
                    .await?;
                assert_eq!(asked, changed, "{kind} {announcement} {when}");
            }
        }
        for page in [PAGE_OF_PRODUCTION, PAGE_OF_SECRET, PAGE_UNLABELLED] {
            let id = Uuid::parse_str(page)?;
            service
                .delete_one_by_id(table("StatusPage")?, id, false, &InteractionProps::root())
                .await?;
        }
    }

    for sql in [
        format!("INSERT INTO \"StatusPage\" (_id, version, \"projectId\", name, slug) VALUES ('{ANOTHER_PAGE_OF_PRODUCTION}', 1, '{PROJECT}', 'Another', 'another')"),
        format!("INSERT INTO \"StatusPageLabel\" (\"statusPageId\", \"labelId\") VALUES ('{ANOTHER_PAGE_OF_PRODUCTION}', '{PRODUCTION}')"),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(sql)).execute(&pool).await?;
    }
    for kind in kinds {
        let announcement = of_kind(kind, ON_SECRET);
        let moved = Map::from_iter([(
            "statusPages".to_string(),
            Value::from(vec![ANOTHER_PAGE_OF_PRODUCTION]),
        )]);
        let (id, root) = (Uuid::parse_str(&announcement)?, InteractionProps::root());
        service
            .update_one_by_id(table(kind)?, id, moved, None, &root)
            .await?;
        for (number, blocked) in blocked_from.iter().enumerate() {
            let read = read_ids_of(&service, kind, blocked).await?;
            assert!(!read.contains(&announcement), "{kind}, block {number}");
        }
        let read = read_ids_of(&service, kind, &limited_to_production).await?;
        assert!(read.contains(&announcement), "{kind}");
    }
    Ok(())
}
