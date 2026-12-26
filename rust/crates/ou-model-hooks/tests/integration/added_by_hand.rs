//! A database added by hand has an address its calls are matched by, in a project with
//! Kubernetes clusters too, or it is not added (#17457). A queue added by hand is the one its
//! messages are counted on, and a pool is only switched to a way it can be read (#17002).

use crate::support::{refusal, TestResult, World};
use serde_json::{json, Value};
use uuid::Uuid;

#[tokio::test]
async fn a_queue_added_by_hand_is_the_one_its_messages_are_counted_on() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let owner = world.as_owner();
    let queue = |system: &str, destination: &str| json!({"messagingSystem": system, "destinationName": destination});
    let url = "https://sqs.us-east-1.amazonaws.com/123456789012/orders";
    let id = world
        .create("MessageQueue", queue("AmazonSQS", url), &owner)
        .await?;
    let row = world.row("MessageQueue", id).await?;
    for (column, value) in [
        ("messagingSystem", "aws_sqs"),
        ("destinationName", "orders"),
        ("queueIdentifier", "aws_sqs||orders"),
        ("discoverySource", "manual"),
        ("name", "orders"),
    ] {
        assert_eq!(row[column], value, "{column}");
    }

    let again = || queue("aws_sqs", " Orders ");
    let refused = world.create("MessageQueue", again(), &owner).await;
    let already = "The Amazon SQS queue \"Orders\" already exists";
    assert_eq!(refusal(refused), format!("{already}: \"orders\"."));
    // Who may not read the queue is not told its name.
    let bo = world.add_member("bo").await?;
    let bo = world.as_person(bo, "CreateMessageQueue");
    let refused = world.create("MessageQueue", again(), &bo).await;
    assert_eq!(refusal(refused), format!("{already}."));
    let refused = world
        .create("MessageQueue", queue("kafka", "  "), &owner)
        .await;
    assert!(refusal(refused).starts_with("Destination is required: "));
    Ok(())
}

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

#[tokio::test]
async fn a_pool_is_only_read_through_a_connection_that_reads_it() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let owner = world.as_owner();
    let identifier = "0b1f2c3d-1111-4222-8333-444455556666";
    let pool = json!({"name": "Rack 1", "slug": "rack-1", "poolIdentifier": identifier});
    let pool = world.insert("XcpNgPool", pool).await?;
    let connect = async |name: &str, more: Value| {
        let mut row = json!({"name": name, "address": "https://xo.example.com"});
        for (column, value) in more.as_object().into_iter().flatten() {
            row[column] = value.clone();
        }
        world.insert("XcpNgConnection", row).await
    };
    let reports = |pool: &str| json!({"connectionType": "XenOrchestra", "collectionSummary": {"pools": [{"poolId": pool}]}});
    let another = "99999999-1111-4222-8333-444455556666";
    let master = json!({"connectionType": "Xapi", "xapiPoolId": another});
    let master = connect("Another pool's master", master).await?;
    let elsewhere = connect("Another Orchestra", reports(another)).await?;
    let its_own = connect("Its Orchestra", reports(&identifier.to_uppercase())).await?;

    let switch = async |written: Value| {
        let written = world.update("XcpNgPool", &[pool], written, &owner).await;
        written.map_or_else(|error| refusal::<u64>(Err(error)), |rows| rows.to_string())
    };
    let nameless = "A pool a probe reads names the XCP-ng connection it is read through: pick one, or connect its Xen Orchestra first.";
    for (written, answer) in [
        (
            json!({"collectionMethod": ""}),
            "Collection method must be one of Agent, Probe.",
        ),
        (json!({"collectionMethod": "Probe"}), nameless),
        (
            json!({"collectionMethod": "Probe", "xcpNgConnectionId": master}),
            "This XAPI connection reads another pool. Pick the connection of this pool's master, or connect it.",
        ),
        (
            json!({"collectionMethod": "Probe", "xcpNgConnectionId": elsewhere}),
            "This Xen Orchestra does not report this pool. Pick the connection of the Xen Orchestra that manages it.",
        ),
        (
            json!({"collectionMethod": "Probe", "xcpNgConnection": {"_id": its_own}}),
            "1",
        ),
        (
            json!({"collectionMethod": "Probe", "xcpNgConnectionId": its_own}),
            "1",
        ),
        (json!({"xcpNgConnectionId": null}), nameless),
        (json!({"name": "Rack 2"}), "1"),
        (
            json!({"collectionMethod": "Agent", "xcpNgConnectionId": null}),
            "1",
        ),
    ] {
        assert_eq!(switch(written.clone()).await, answer, "{written}");
    }

    // Its Feed says how it is read from now on, once for each switch (#18004).
    let told: Vec<(String, String, String, Option<Uuid>)> = sqlx::query_as(
        r#"SELECT "xcpNgPoolFeedEventType", "displayColor", "feedInfoInMarkdown", "userId"
           FROM "XcpNgPoolFeed"
           WHERE "xcpNgPoolId" = $1 AND "feedInfoInMarkdown" LIKE '🔌 %'
           ORDER BY "postedAt""#,
    )
    .bind(pool)
    .fetch_all(&world.pool)
    .await?;
    let line = |color: &str, says: &str| {
        let says = format!("🔌 Data collection changed. {says}");
        let event = "XcpNgPoolUpdated".to_string();
        (event, color.to_string(), says, Some(world.owner))
    };
    assert_eq!(
        told,
        [
            line("#3b82f6", "A probe now reads it through `Its Orchestra`, with nothing to install. Stop the XCP-ng Agent if it still runs for this pool: OneUptime leaves out what the agent sends for it from now on, and says so here once a day while it does."),
            line("#ffbf53", "Its data now comes from the XCP-ng Agent: what a probe reads of it through `Its Orchestra` is left out from now on."),
        ]
    );
    Ok(())
}
