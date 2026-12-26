//! A scrub rule that is only for one service stays when the service is deleted, with the name the
//! service's telemetry came under, and is for the service that has the name next (#20395), over a
//! real PostgreSQL.

use super::deleted_resource_limits::{id, service, stored};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{find_table, DeleteBy, InteractionProps};
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const RULES: [&str; 2] = ["LogScrubRule", "TraceScrubRule"];

/// The rule `rule` of each kind, for the service `of`.
async fn store_rules(pool: &PgPool, project: Uuid, rule: Uuid, of: Option<Uuid>) -> TestResult {
    for table in RULES {
        stored(pool, table, rule, project, json!({ "serviceId": of })).await?;
    }
    Ok(())
}

/// The service the log rule and the trace rule `rule` are for, and the name they keep of one that
/// was deleted. None once they are gone.
async fn scope(pool: &PgPool, rule: Uuid) -> TestResult<Option<(Option<Uuid>, Option<String>)>> {
    let mut scopes = Vec::new();
    for table in RULES {
        let sql =
            format!(r#"SELECT "serviceId", "deletedServiceName" FROM "{table}" WHERE "_id" = $1"#);
        let read = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(rule)
            .fetch_optional(pool)
            .await?;
        scopes.push(read);
    }
    assert_eq!(scopes.first(), scopes.last());
    Ok(scopes.into_iter().next().flatten())
}

/// Adds the service `record`, which goes by `name` and whose telemetry comes under `sent_as`, with
/// what the database does itself when one is added. ([`stored`] writes a record without that.)
async fn add_service(
    pool: &PgPool,
    record: Uuid,
    project: Uuid,
    name: &str,
    sent_as: Option<&str>,
) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", version, "projectId", name, slug, "telemetryServiceName")
           VALUES ($1, 1, $2, $3, $4, $5)"#,
    )
    .bind(record)
    .bind(project)
    .bind(name)
    .bind(record.to_string())
    .bind(sent_as)
    .execute(pool)
    .await?;
    Ok(())
}

async fn delete_service(pool: &PgPool, record: Uuid) -> TestResult {
    let table = find_table("Service").ok_or("no table")?;
    let by_id = DeleteBy::by_id(record, InteractionProps::root());
    assert_eq!(service(pool).delete_by(table, by_id).await?, 1);
    Ok(())
}

#[tokio::test]
async fn the_rules_of_a_deleted_service_stay_for_the_next_service_of_its_name() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let (project, elsewhere) = (id(1), id(2));
    for project in [project, elsewhere] {
        stored(&pool, "Project", project, project, json!({})).await?;
    }
    // One that telemetry added and somebody renamed, one that somebody added, and one that
    // somebody added whose name another service's telemetry has.
    let [renamed, by_hand, namesake] = [id(3), id(4), id(5)];
    for (service, name, sent_as) in [
        (renamed, "Shop checkout", Some("Checkout")),
        (by_hand, "billing", None),
        (namesake, "search", None),
        (id(6), "Search API", Some("Search")),
    ] {
        add_service(&pool, service, project, name, sent_as).await?;
    }
    for (rule, of) in [(11, renamed), (12, by_hand), (13, namesake)] {
        store_rules(&pool, project, id(rule), Some(of)).await?;
    }
    store_rules(&pool, project, id(14), None).await?;

    for gone in [renamed, by_hand, namesake] {
        delete_service(&pool, gone).await?;
    }
    let kept = |of: Uuid, name: &str| Some((Some(of), Some(name.to_string())));
    assert_eq!(scope(&pool, id(11)).await?, kept(renamed, "Checkout"));
    assert_eq!(scope(&pool, id(12)).await?, kept(by_hand, "billing"));
    // Not for the service that has the name already.
    assert_eq!(scope(&pool, id(13)).await?, Some((Some(namesake), None)));
    assert_eq!(scope(&pool, id(14)).await?, Some((None, None)));

    // Another project's service of the name is another service.
    add_service(&pool, id(7), elsewhere, "checkout", Some("checkout")).await?;
    assert_eq!(scope(&pool, id(11)).await?, kept(renamed, "Checkout"));
    add_service(&pool, id(8), project, "checkout", Some("checkout")).await?;
    assert_eq!(scope(&pool, id(11)).await?, Some((Some(id(8)), None)));
    // One that is given the name takes them over as one that is added.
    sqlx::query(r#"UPDATE "Service" SET "telemetryServiceName" = 'Billing' WHERE "_id" = $1"#)
        .bind(id(6))
        .execute(&pool)
        .await?;
    assert_eq!(scope(&pool, id(12)).await?, Some((Some(id(6)), None)));
    assert_eq!(scope(&pool, id(13)).await?, Some((Some(namesake), None)));
    assert_eq!(scope(&pool, id(14)).await?, Some((None, None)));
    Ok(())
}

/// Somebody gives the rule of a deleted service another service, or every one: the service that is
/// added back does not take it from them.
#[tokio::test]
async fn a_rule_that_is_given_another_service_is_no_longer_the_deleted_ones() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let (project, checkout, web) = (id(1), id(2), id(3));
    stored(&pool, "Project", project, project, json!({})).await?;
    for (service, name) in [(checkout, "checkout"), (web, "web")] {
        add_service(&pool, service, project, name, Some(name)).await?;
    }
    for rule in [11, 12, 13] {
        store_rules(&pool, project, id(rule), Some(checkout)).await?;
    }
    delete_service(&pool, checkout).await?;

    for (rule, given) in [(11, Some(web)), (12, None), (13, Some(checkout))] {
        for table in RULES {
            let sql = format!(r#"UPDATE "{table}" SET "serviceId" = $2 WHERE "_id" = $1"#);
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(id(rule))
                .bind(given)
                .execute(&pool)
                .await?;
        }
    }
    add_service(&pool, id(4), project, "checkout", Some("checkout")).await?;
    assert_eq!(scope(&pool, id(11)).await?, Some((Some(web), None)));
    assert_eq!(scope(&pool, id(12)).await?, Some((None, None)));
    // Saved without a change of its service.
    assert_eq!(scope(&pool, id(13)).await?, Some((Some(id(4)), None)));
    Ok(())
}

#[tokio::test]
async fn a_deleted_project_leaves_no_rule_of_its_services() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let (project, api, gone) = (id(1), id(2), id(3));
    stored(&pool, "Project", project, project, json!({})).await?;
    for service in [api, gone] {
        stored(&pool, "Service", service, project, json!({})).await?;
    }
    store_rules(&pool, project, id(11), Some(api)).await?;
    store_rules(&pool, project, id(12), Some(gone)).await?;
    delete_service(&pool, gone).await?;
    assert!(scope(&pool, id(12)).await?.is_some());

    sqlx::query(r#"DELETE FROM "Project" WHERE "_id" = $1"#)
        .bind(project)
        .execute(&pool)
        .await?;
    assert_eq!(scope(&pool, id(11)).await?, None);
    assert_eq!(scope(&pool, id(12)).await?, None);
    Ok(())
}
