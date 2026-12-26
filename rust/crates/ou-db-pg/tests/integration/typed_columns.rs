//! An email address, a phone number, a link, a domain or a version is saved as its type reads it
//! (Node's `DatabaseProperty`), completed or refused, over a real PostgreSQL holding the Node
//! release's schema (`OU_TEST_PG_URL`; skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`).
//! What each type reads of a text is held to Node's own answers in `src/typed_columns.rs`.

use ou_db_pg::{
    DbError, InteractionProps, PgRow, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission,
};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const STATUS_PAGE: &str = "22222222-2222-4222-8222-222222222222";

fn table(name: &str) -> Result<&'static PgTableDescriptor, String> {
    find_pg_table(name).ok_or_else(|| format!("no table {name}"))
}

fn row(value: Value) -> PgRow {
    value.as_object().cloned().unwrap_or_default()
}

fn typed(kind: &str, value: &str) -> Value {
    json!({ "_type": kind, "value": value })
}

async fn seeded(pool: &PgPool) -> TestResult<PgService> {
    for sql in [
        format!("INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{PROJECT}', 1, 'Acme', 'acme')"),
        format!("INSERT INTO \"StatusPage\" (_id, version, \"projectId\", name, slug) VALUES ('{STATUS_PAGE}', 1, '{PROJECT}', 'Acme', 'acme')"),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .execute(pool)
            .await?;
    }
    let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
    Ok(PgService::new(executor, PgServiceConfig::default()))
}

/// The columns of the one row of `table`, as the database holds them.
async fn stored(pool: &PgPool, table: &str, columns: &[&str]) -> TestResult<Vec<Option<String>>> {
    let mut values = Vec::new();
    for column in columns {
        let sql = format!(r#"SELECT "{column}"::text FROM "{table}""#);
        values.push(
            sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
                .fetch_one(pool)
                .await?,
        );
    }
    Ok(values)
}

#[tokio::test]
async fn links_numbers_and_addresses_are_saved_completed() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = seeded(&pool).await?;
    let root = InteractionProps::root();
    let https = "https://wiki.example.com/runbook";
    // What is made, what it is stored as, what it is changed to, and what that is stored as.
    let records = [
        (
            "Service",
            json!({
                "name": "Shop",
                "runbookUrl": "wiki.example.com/runbook",
                "repositoryUrl": typed("URL", "GIT.example.com/acme/shop"),
            }),
            vec![Some(https), Some("https://GIT.example.com/acme/shop")],
            json!({ "runbookUrl": "", "repositoryUrl": "HTTP://git.example.com" }),
            vec![None, Some("http://git.example.com/")],
        ),
        (
            "ProjectSMTPConfig",
            json!({
                "name": "Mail",
                "fromName": "Acme",
                "fromEmail": typed("Email", " Alerts@Example.COM "),
            }),
            vec![Some("alerts@example.com")],
            json!({ "fromEmail": "Team@Example.com" }),
            vec![Some("team@example.com")],
        ),
        (
            "StatusPageSubscriber",
            json!({
                "statusPageId": STATUS_PAGE,
                "subscriberPhone": typed("Phone", "+1 (415) 555-0100"),
                "subscriberEmail": "Ada@Example.com",
            }),
            vec![Some("+14155550100"), Some("ada@example.com")],
            json!({ "subscriberPhone": "(415) 555-0100", "subscriberEmail": "" }),
            vec![Some("(415) 555-0100"), None],
        ),
    ];
    let columns = [
        vec!["runbookUrl", "repositoryUrl"],
        vec!["fromEmail"],
        vec!["subscriberPhone", "subscriberEmail"],
    ];
    for ((name, made, as_made, change, as_changed), columns) in records.into_iter().zip(columns) {
        let mut made = row(made);
        made.insert("projectId".to_string(), json!(PROJECT));
        let created = service.create(table(name)?, made, &root, vec![]).await?;
        let owned = |values: Vec<Option<&str>>| -> Vec<Option<String>> {
            values.into_iter().map(|v| v.map(str::to_string)).collect()
        };
        assert_eq!(stored(&pool, name, &columns).await?, owned(as_made));
        let id = Uuid::parse_str(created.record["_id"].as_str().ok_or("no id")?)?;
        service
            .update_one_by_id(table(name)?, id, row(change), None, &root)
            .await?;
        assert_eq!(stored(&pool, name, &columns).await?, owned(as_changed));
    }
    Ok(())
}

/// A link kept as a secret is completed before it is encrypted, and an update that sends it empty
/// leaves it.
#[tokio::test]
async fn a_secret_link_is_completed_and_kept() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = seeded(&pool).await?;
    let root = InteractionProps::root();
    let subscribers = table("StatusPageSubscriber")?;
    let made = row(json!({
        "projectId": PROJECT,
        "statusPageId": STATUS_PAGE,
        "subscriberWebhook": "hooks.example.com/x",
    }));
    let created = service.create(subscribers, made, &root, vec![]).await?;
    let id = Uuid::parse_str(created.record["_id"].as_str().ok_or("no id")?)?;
    let query = row(json!({ "_id": id.to_string() }));
    let select = row(json!({ "subscriberWebhook": true }));
    for change in [
        None,
        Some(json!("")),
        Some(typed("URL", "")),
        Some(json!("https://hooks.example.com/x")),
    ] {
        if let Some(change) = change {
            let change = row(json!({ "subscriberWebhook": change }));
            service
                .update_one_by_id(subscribers, id, change, None, &root)
                .await?;
        }
        let found = service
            .find_by(
                subscribers,
                query.clone(),
                Some(&select),
                None,
                0,
                1,
                &root,
                false,
            )
            .await?;
        assert_eq!(
            found.rows[0]["subscriberWebhook"],
            json!("https://hooks.example.com/x")
        );
        let kept = stored(&pool, "StatusPageSubscriber", &["subscriberWebhook"]).await?;
        assert!(!kept[0].as_deref().unwrap_or_default().contains("hooks"));
    }
    Ok(())
}

/// Whoever reads a secret may ask which records have one, as the list of a status page's webhook
/// subscribers does. Nobody finds a record by what the secret says.
#[tokio::test]
async fn records_are_found_by_whether_they_have_a_secret() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = seeded(&pool).await?;
    let subscribers = table("StatusPageSubscriber")?;
    for (column, contact) in [
        ("subscriberWebhook", "https://hooks.example.com/x"),
        ("subscriberEmail", "jane@example.com"),
        ("subscriberEmail", "john@example.com"),
    ] {
        let made = row(json!({
            "projectId": PROJECT,
            "statusPageId": STATUS_PAGE,
            column: contact,
        }));
        service
            .create(subscribers, made, &InteractionProps::root(), vec![])
            .await?;
    }
    let mut member =
        InteractionProps::for_user("33333333-3333-4333-8333-333333333333", Some(PROJECT));
    member.user_tenant_access_permission.insert(
        PROJECT.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectMember")],
            is_sso_sign_in_awaited: false,
        },
    );
    for (filter, expected) in [
        (json!({ "_type": "NotNull", "value": null }), Ok(1)),
        (json!({ "_type": "IsNull", "value": null }), Ok(2)),
        (
            json!("https://hooks.example.com/x"),
            Err("Cannot query protected column 'subscriberWebhook' on Status Page Subscriber."),
        ),
    ] {
        let query = row(json!({ "subscriberWebhook": filter }));
        let found = service
            .count_by(subscribers, query, None, &member, false)
            .await
            .map(|found| found.count)
            .map_err(|refusal| refusal.to_string());
        assert_eq!(found, expected.map_err(str::to_string), "{filter}");
    }
    Ok(())
}

/// Every kind of record in which the audit of the two servers found one of these values saved as
/// it came: each is refused with Node's sentence, made and changed.
#[tokio::test]
async fn what_is_no_address_is_refused_with_nodes_sentence() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = seeded(&pool).await?;
    let links = [
        ("AIAgentTaskPullRequest", "pullRequestUrl"),
        ("CodeRepository", "repositoryUrl"),
        ("DashboardOIDC", "discoveryURL"),
        ("DashboardSSO", "signOnURL"),
        ("FormOIDC", "discoveryURL"),
        ("FormSSO", "signOnURL"),
        ("GlobalOIDC", "discoveryURL"),
        ("GlobalSSO", "signOnURL"),
        ("OpenStackProjectNotice", "webhookUrl"),
        ("ProjectOIDC", "discoveryURL"),
        ("ProjectSSO", "signOnURL"),
        ("ProjectSSO", "singleLogoutURL"),
        ("Service", "repositoryUrl"),
        ("Service", "runbookUrl"),
        ("StatusPageFooterLink", "link"),
        ("StatusPageHeaderLink", "link"),
        ("StatusPageOIDC", "discoveryURL"),
        ("StatusPageSSO", "signOnURL"),
        ("StatusPageSubscriber", "subscriberWebhook"),
    ];
    let phones = [
        ("IncomingCallLogItem", "userPhoneNumber"),
        ("ProjectCallSMSConfig", "twilioPrimaryPhoneNumber"),
        ("StatusPageSubscriber", "subscriberPhone"),
    ];
    let emails = [
        ("OpenStackProjectNotice", "email"),
        ("ProjectSMTPConfig", "fromEmail"),
        ("StatusPageSubscriber", "subscriberEmail"),
    ];
    let versions = [
        ("AIAgent", "aiAgentVersion"),
        ("Probe", "probeVersion"),
        ("Runner", "agentVersion"),
    ];
    let script = "javascript:alert(document.domain)";
    let two = "two@example.com, three@example.com";
    let refused = [
        (
            &links[..],
            json!("x y"),
            "Hostname x y is not in valid format.",
        ),
        (
            &links[..],
            typed("URL", "x y"),
            "URL x y is not in valid format.",
        ),
        (
            &links[..],
            typed("URL", "ftp://example.com"),
            "URL ftp://example.com is not in valid format.",
        ),
        (
            &links[..],
            typed("URL", script),
            "URL javascript:alert(document.domain) is not in valid format.",
        ),
        (
            &links[..],
            json!(script),
            "URL scheme javascript: is not supported.",
        ),
        (
            &phones[..],
            typed("Phone", ""),
            "Phone is not in valid format: ",
        ),
        (
            &phones[..],
            json!("415"),
            "Phone is not in valid format: 415",
        ),
        (
            &emails[..],
            typed("Email", ""),
            "Email  is not in valid format.",
        ),
        (
            &emails[..],
            typed("Email", two),
            "Email two@example.com, three@example.com is not in valid format.",
        ),
        (
            &emails[..],
            json!("a@b"),
            "Email a@b is not in valid format.",
        ),
        (
            &versions[..],
            typed("Version", "x y"),
            "Version is not in valid format.",
        ),
    ];
    let root = InteractionProps::root();
    for (columns, sent, words) in refused {
        for (name, column) in columns {
            let data = row(json!({ *column: sent }));
            let refusal = Some(DbError::BadData(words.to_string()));
            let created = service.create(table(name)?, data.clone(), &root, vec![]);
            assert_eq!(created.await.err(), refusal, "{name}.{column} {sent}");
            let changed = service.update_one_by_id(table(name)?, Uuid::new_v4(), data, None, &root);
            assert_eq!(changed.await.err(), refusal, "{name}.{column} {sent}");
        }
    }
    Ok(())
}
