//! A database added by hand has an address its calls are matched by, in a project with
//! Kubernetes clusters too, or it is not added (#17457).

use crate::support::{refusal, TestResult, World};
use serde_json::json;
use uuid::Uuid;

#[tokio::test]
async fn a_database_inside_a_cluster_is_added_with_the_clusters_name() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let owner = world.as_owner();
    let at = |address: &str| json!({"dbSystem": "postgresql", "serverAddress": address});
    let add = async |address: &str| world.create("DatabaseServer", at(address), &owner).await;
    // Without clusters in the project, its applications name none either.
    add("db.shop.svc.cluster.local").await?;
    let cluster =
        json!({"name": "Production", "slug": "production", "clusterIdentifier": "prod-eu"});
    world.insert("KubernetesCluster", cluster).await?;
    let refused = refusal(add("pg.shop.svc.cluster.local").await);
    let hint = "pg.shop.svc.cluster.local:5432 only resolves inside one Kubernetes cluster";
    assert!(refused.starts_with(hint), "{refused}");
    let example =
        "for example pg.shop.svc.cluster.local:5432@prod-eu (this project's clusters: prod-eu)";
    assert!(refused.contains(example), "{refused}");
    let id = add("pg.shop.svc.cluster.local@prod-eu").await?;
    let endpoints: Vec<String> = sqlx::query_scalar(
        r#"SELECT "endpoint" FROM "DatabaseServerEndpoint" WHERE "databaseServerId" = $1"#,
    )
    .bind(id)
    .fetch_all(&world.pool)
    .await?;
    assert_eq!(endpoints, ["pg.shop.svc.cluster.local:5432@prod-eu"]);
    Ok(())
}

/// When a second database gets the address while a new one is written, the new one would never
/// get data: it is taken back.
#[tokio::test]
async fn a_database_whose_address_is_taken_meanwhile_is_not_kept() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let discovered = json!({
        "name": "Found first", "slug": "found-first", "dbSystem": "postgresql",
        "databaseIdentifier": "postgresql|found-first",
    });
    let discovered = world.insert("DatabaseServer", discovered).await?;
    let meanwhile = format!(
        r#"CREATE FUNCTION "take_address"() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
             INSERT INTO "DatabaseServerEndpoint" ("version", "projectId", "databaseServerId", "endpoint")
             VALUES (1, NEW."projectId", '{discovered}', 'orders-db.example.com:5432');
             RETURN NEW;
           END $$;
           CREATE TRIGGER "take_address" BEFORE INSERT ON "DatabaseServer"
           FOR EACH ROW EXECUTE FUNCTION "take_address"()"#
    );
    sqlx::raw_sql(sqlx::AssertSqlSafe(meanwhile))
        .execute(&world.pool)
        .await?;
    let typed = json!({"dbSystem": "postgresql", "serverAddress": "orders-db.example.com"});
    let refused = world
        .create("DatabaseServer", typed, &world.as_owner())
        .await;
    let refused = refusal(refused);
    let taken =
        "orders-db.example.com:5432 already belongs to the database \"Found first\". An endpoint";
    assert!(refused.starts_with(taken), "{refused}");
    let kept: Vec<Uuid> =
        sqlx::query_scalar(r#"SELECT "_id" FROM "DatabaseServer" WHERE "deletedAt" IS NULL"#)
            .fetch_all(&world.pool)
            .await?;
    assert_eq!(kept, [discovered]);
    Ok(())
}
