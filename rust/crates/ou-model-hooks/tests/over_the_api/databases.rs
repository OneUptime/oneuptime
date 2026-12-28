//! A database and its addresses, as a person adds and removes them: kept in the one form its
//! calls are matched by, or refused with what to enter instead (`DatabaseServerService`,
//! `DatabaseServerEndpointService`).

use crate::server::{allow, Caller, Server, TestResult};
use http::{Method, StatusCode};
use serde_json::{json, Value};

const DATABASES: &str = "/database-server";
const ENDPOINTS: &str = "/database-server-endpoint";

/// The addresses of a database: each, whether the database was made with it, and who gave it.
async fn endpoints_of(server: &Server, database: &str) -> TestResult<Vec<(String, bool, String)>> {
    let endpoints = sqlx::query_as(
        r#"SELECT "endpoint", "isPrimary", "source" FROM "DatabaseServerEndpoint" WHERE "databaseServerId" = $1::uuid ORDER BY "createdAt""#,
    );
    Ok(endpoints.bind(database).fetch_all(&server.pool).await?)
}

/// What the feed of a database says, the last first, and what it says beside.
async fn feed_of(server: &Server, database: &str) -> TestResult<Vec<(String, String)>> {
    let feed = sqlx::query_as(
        r#"SELECT "feedInfoInMarkdown", COALESCE("moreInformationInMarkdown", '') FROM "DatabaseServerFeed" WHERE "databaseServerId" = $1::uuid ORDER BY "createdAt" DESC"#,
    );
    Ok(feed.bind(database).fetch_all(&server.pool).await?)
}

/// What `caller` is told instead of having `data` added.
async fn refusal(
    server: &Server,
    caller: &Caller,
    path: &str,
    data: Value,
) -> TestResult<(StatusCode, String)> {
    let asked = json!({ "data": data });
    let (status, answer) = server.ask(caller, Method::POST, path, asked).await?;
    Ok((status, answer["error"].as_str().unwrap_or("").to_string()))
}

async fn remove(
    server: &Server,
    caller: &Caller,
    endpoint: &str,
) -> TestResult<(StatusCode, Value)> {
    let path = format!("{ENDPOINTS}/{endpoint}");
    server.ask(caller, Method::DELETE, &path, json!({})).await
}

#[tokio::test]
async fn a_database_is_found_by_the_address_it_was_added_with() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let owners = server.team(&[allow("ProjectOwner", &[])]).await?;
    let owner = server.member_of(&owners).await?;
    let database = |address: &str| json!({ "dbSystem": "PostgreSQL", "serverAddress": address });

    let orders = server
        .create(&owner, DATABASES, database("Orders-DB.example.com"))
        .await?;
    let stored: (String, String, String, i32, String) = sqlx::query_as(
        r#"SELECT "name", "databaseIdentifier", "serverAddress", "serverPort", "discoverySource" FROM "DatabaseServer" WHERE "_id" = $1::uuid"#,
    )
    .bind(&orders)
    .fetch_one(&server.pool)
    .await?;
    let its_name = "PostgreSQL orders-db.example.com:5432".to_string();
    assert_eq!(
        stored,
        (
            its_name.clone(),
            "postgresql|orders-db.example.com:5432".to_string(),
            "orders-db.example.com".to_string(),
            5432,
            "manual".to_string(),
        )
    );
    let its_own = ("orders-db.example.com:5432", true, "user");
    let endpoint = |(address, is_primary, source): (&str, bool, &str)| {
        (address.to_string(), is_primary, source.to_string())
    };
    assert_eq!(endpoints_of(&server, &orders).await?, [endpoint(its_own)]);
    let (_, beside) = &feed_of(&server, &orders).await?[0];
    let found_by = "**Discovered from**: Added manually";
    assert!(beside.ends_with(found_by), "{beside}");

    // Its address tells a database apart, not its name.
    let mut namesake = database("10.0.0.7:6432");
    namesake["name"] = json!(its_name);
    let namesake = server.create(&owner, DATABASES, namesake).await?;
    let its_own = ("10.0.0.7:6432", true, "user");
    assert_eq!(endpoints_of(&server, &namesake).await?, [endpoint(its_own)]);

    let no_engine = json!({ "dbSystem": " ", "serverAddress": "db.example.com" });
    let mut no_port = database("db.example.com");
    no_port["serverPort"] = json!(0);
    for (data, sentence) in [
        (no_engine, "Database engine is required. Choose the engine this database runs, for example PostgreSQL or MySQL."),
        (database(" "), "Server address is required. Enter the host name or IP address applications use to reach this database, for example orders-db.example.com:5432."),
        (no_port, "Server port must be a whole number between 1 and 65535."),
    ] {
        let refused = refusal(&server, &owner, DATABASES, data).await?;
        assert_eq!(refused, (StatusCode::BAD_REQUEST, sentence.to_string()));
    }

    // An address is refused for a new database as for one more of a database there is.
    let taken = format!("orders-db.example.com:5432 already belongs to the database \"{its_name}\". An endpoint can belong to only one database in a project - remove it from that database first.");
    for (address, sentence) in [
        ("localhost", "\"localhost\" is a loopback or host-local address, such as localhost or host.docker.internal. Every application reaches its own, so it cannot identify one database. Enter the host name or IP address the database is reached at from other machines."),
        ("app@db.example.com", "\"app@db.example.com\" looks like user@host. Remove \"app@\": the database user does not belong in an endpoint. \"@\" is only used after an address that resolves inside one Kubernetes cluster, to name that cluster, for example pg.shop.svc.cluster.local:5432@prod-eu."),
        ("db.example.com:70000", "\"db.example.com:70000\" has a port outside 1-65535. Enter a port between 1 and 65535."),
        ("orders db", "\"orders db\" is not a valid host[:port] endpoint. Enter a host name or IP address with an optional port, for example orders-db.example.com:5432. A SQL Server named instance is written host\\instance, and an address that resolves inside one Kubernetes cluster can name that cluster: pg.shop.svc.cluster.local:5432@prod-eu."),
        (" ORDERS-db.example.com:5432", taken.as_str()),
    ] {
        let expected = (StatusCode::BAD_REQUEST, sentence.to_string());
        let added = refusal(&server, &owner, DATABASES, database(address)).await?;
        assert_eq!(added, expected);
        let alias = json!({ "databaseServerId": namesake, "endpoint": address });
        assert_eq!(refusal(&server, &owner, ENDPOINTS, alias).await?, expected);
    }
    let its_own_again = json!({ "databaseServerId": namesake, "endpoint": "10.0.0.7:6432" });
    let refused = refusal(&server, &owner, ENDPOINTS, its_own_again).await?;
    assert_eq!(
        refused.1,
        "10.0.0.7:6432 is already an endpoint of this database."
    );

    // Who may add a database and read none is not told whose the address is.
    let makers = server.team(&[allow("CreateDatabaseServer", &[])]).await?;
    let maker = server.member_of(&makers).await?;
    let (_, refused) = refusal(
        &server,
        &maker,
        DATABASES,
        database("orders-db.example.com"),
    )
    .await?;
    let unnamed = "orders-db.example.com:5432 already belongs to another database. An endpoint";
    assert!(refused.starts_with(unnamed), "{refused}");
    let databases = r#"SELECT COUNT(*) FROM "DatabaseServer" WHERE "projectId" = $1::uuid"#;
    assert_eq!(server.count(databases).await?, 2);
    Ok(())
}

/// The address is somebody's own whatever they send beside it, so OneUptime neither moves it to
/// another database nor counts the database as one nobody looked after.
#[tokio::test]
async fn an_address_added_to_a_database_is_kept_in_the_one_form_and_told_on_its_feed() -> TestResult
{
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let owners = server.team(&[allow("ProjectOwner", &[])]).await?;
    let owner = server.member_of(&owners).await?;
    let billing =
        json!({ "name": "Billing", "dbSystem": "postgresql", "serverAddress": "10.0.0.7" });
    let billing = server.create(&owner, DATABASES, billing).await?;
    let typed = json!({
        "databaseServerId": billing, "endpoint": " Orders-DB.example.com",
        "source": "auto", "isPrimary": true,
    });
    let alias = server.create(&owner, ENDPOINTS, typed).await?;
    let by_hand = "user".to_string();
    let its_own = ("10.0.0.7:5432".to_string(), true, by_hand.clone());
    let second = ("orders-db.example.com:5432".to_string(), false, by_hand);
    assert_eq!(
        endpoints_of(&server, &billing).await?,
        [its_own.clone(), second]
    );
    let page = format!(
        "http://localhost/dashboard/{}/databases/{billing}",
        server.project
    );
    let line = |said: &str, beside: &str| {
        (
            format!("🔗 {said} [Database Billing]({page})."),
            format!("**Endpoint**: `orders-db.example.com:5432`\n\n{beside}"),
        )
    };
    let added = line("Added the endpoint `orders-db.example.com:5432` to", "Calls applications make to this endpoint now count as this database's traffic, and no other database can claim it.");
    assert_eq!(feed_of(&server, &billing).await?[0], added);

    let (status, answer) = remove(&server, &owner, &alias).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(endpoints_of(&server, &billing).await?, [its_own]);
    let removed = line("Removed the endpoint `orders-db.example.com:5432` from", "Calls to this endpoint no longer count as this database's traffic, and another database may claim it.");
    assert_eq!(feed_of(&server, &billing).await?[0], removed);
    Ok(())
}

#[tokio::test]
async fn only_whoever_may_edit_a_database_adds_and_removes_its_addresses() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let owners = server.team(&[allow("ProjectOwner", &[])]).await?;
    let owner = server.member_of(&owners).await?;
    let label = json!({ "name": "Shop", "color": "#000000" });
    let shop = server.create(&owner, "/label", label).await?;
    let editors = server
        .team(&[
            allow("ReadDatabaseServer", &[]),
            allow("EditDatabaseServer", &[&shop]),
        ])
        .await?;
    let editor = server.member_of(&editors).await?;
    let database = |address: &str| json!({ "dbSystem": "mysql", "serverAddress": address });
    let mut theirs = database("shop-db.example.com");
    theirs["labels"] = json!([shop]);
    let theirs = server.create(&owner, DATABASES, theirs).await?;
    let another = server
        .create(&owner, DATABASES, database("billing-db.example.com"))
        .await?;

    let alias = |database: &str, address: &str| json!({ "databaseServerId": database, "endpoint": address });
    let refused = refusal(&server, &editor, ENDPOINTS, alias(&another, "10.0.0.8")).await?;
    let not_theirs = "Database not found, or you do not have permission to edit it. Adding an endpoint to a database needs permission to edit that database.";
    assert_eq!(
        refused,
        (StatusCode::UNPROCESSABLE_ENTITY, not_theirs.to_string())
    );
    let kept = server
        .create(&owner, ENDPOINTS, alias(&another, "10.0.0.8"))
        .await?;
    let refused = remove(&server, &editor, &kept).await?;
    let not_theirs = "You do not have permission to delete this database endpoint.";
    assert_eq!(
        refused,
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({ "error": not_theirs })
        )
    );
    assert_eq!(endpoints_of(&server, &another).await?.len(), 2);

    let added = server
        .create(&editor, ENDPOINTS, alias(&theirs, "10.0.0.9"))
        .await?;
    assert_eq!(endpoints_of(&server, &theirs).await?.len(), 2);
    let (status, answer) = remove(&server, &editor, &added).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(endpoints_of(&server, &theirs).await?.len(), 1);
    Ok(())
}
