//! The monitor on real databases, each with a login that may write: what the database reads as
//! one `SELECT` is answered, and nothing else runs.

use super::query::{execute_sql_query, SqlQueryConfig};
use super::validator::READ_AS_SQL_SERVER;
use super::{mssql, mysql, postgres};
use crate::monitors::online_check::OnlineCheck;
use ou_http_kit::SsrfPolicy;
use ou_testkit::{or_skip, unique_name, TestMySqlDatabase, TestPgDatabase};
use serde_json::{json, Value};
use url::Url;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Where the test of SQL Server finds one, as `mssql://login:password@host:port`. Without it the
/// test passes: `Scripts/GHA/test_sql_server_kerberos.sh` starts one.
const SQL_SERVER_URL: &str = "OU_TEST_MSSQL_URL";

/// Two orders.
const ORDERS: [&str; 2] = [
    "CREATE TABLE orders (id INT, note VARCHAR(20))",
    "INSERT INTO orders VALUES (1, 'a'), (2, 'b; -- it''s /*')",
];

/// The step of a monitor that asks `query` of the database at `url`.
fn step(engine: &str, url: &Url, query: &str) -> SqlQueryConfig {
    SqlQueryConfig::from_json(&json!({
        "databaseType": engine,
        "host": url.host_str(),
        "port": url.port(),
        "databaseName": url.path().trim_start_matches('/'),
        "username": url.username(),
        "password": url.password(),
        "query": query,
    }))
}

/// What the monitor reports: the first value, as text, or why there is none.
async fn ask(engine: &str, url: &Url, query: &str) -> Result<String, String> {
    let online = OnlineCheck::new(false, true, SsrfPolicy::default());
    let response = execute_sql_query(&step(engine, url, query), 0, &online, "orders").await;
    let response = response.ok_or("nothing is reported")?;
    match (response.query_error, response.scalar_value) {
        (Some(error), _) => Err(error),
        (None, Some(Value::String(value))) => Ok(value),
        (None, value) => Ok(value.unwrap_or_default().to_string()),
    }
}

/// The second order. MySQL knows `WITH` since version 8.
const WITH: &str = "WITH late AS (SELECT id FROM orders WHERE id > 1) SELECT id FROM late";

async fn answers_one_select_alone(engine: &str, url: &Url) -> TestResult {
    for (query, value) in [
        ("SELECT COUNT(*) AS n FROM orders", "2"),
        (
            "/* all; it's */ SELECT COUNT(*) AS n FROM orders; -- done",
            "2",
        ),
        ("SELECT id FROM orders WHERE note = 'b; -- it''s /*'", "2"),
        (
            "SELECT 2 AS n FROM orders WHERE id = 1 UNION ALL\nSELECT 2 AS n FROM orders WHERE id = 1",
            "2",
        ),
    ] {
        assert_eq!(ask(engine, url, query).await.as_deref(), Ok(value), "{query}");
    }
    for query in [
        "SELECT 1; SELECT 2",
        "SELECT 1; DELETE FROM orders",
        "DELETE FROM orders",
        "SELECT * INTO copies FROM orders",
        "SELECT 1 /*! + 1 */",
        "SELECT 1 /* a /* b */ + 1 */",
        "SELECT 'a\\'b'",
        "SELECT 1\0",
        "SELECT nothing FROM nowhere",
    ] {
        assert!(ask(engine, url, query).await.is_err(), "{query}");
    }
    let count = ask(engine, url, "SELECT COUNT(*) AS n FROM orders").await?;
    assert_eq!(count, "2");
    Ok(())
}

#[tokio::test]
async fn postgresql_answers_one_select_and_nothing_is_written() -> TestResult {
    let database = or_skip!(TestPgDatabase::create_empty().await?);
    let pool = database.connect().await?;
    for statement in ORDERS.into_iter().chain(["CREATE SEQUENCE numbers"]) {
        sqlx::query(statement).execute(&pool).await?;
    }
    let url = Url::parse(database.url())?;
    answers_one_select_alone("PostgreSQL", &url).await?;
    assert_eq!(ask("PostgreSQL", &url, WITH).await.as_deref(), Ok("2"));
    let quoted = "SELECT LENGTH($$it's; $a$$) AS n -- it's\r";
    assert_eq!(ask("PostgreSQL", &url, quoted).await.as_deref(), Ok("8"));

    // The database itself takes one query that reads, whatever its text says.
    for (query, code) in [
        ("SELECT 1; SELECT 2", "42601"),
        ("SELECT 1; DELETE FROM orders", "42601"),
        ("SELECT nextval('numbers')", "25006"),
    ] {
        let config = step("PostgreSQL", &url, query).connection;
        let error = postgres::run_query(&config, query, 10).await.err();
        let refused = error.and_then(|error| error.code);
        assert_eq!(refused.as_deref(), Some(code), "{query}");
    }
    let count = ask("PostgreSQL", &url, "SELECT COUNT(*) FROM orders").await?;
    assert_eq!(count, "2");
    pool.close().await;
    Ok(())
}

#[tokio::test]
async fn mysql_and_mariadb_answer_one_select_and_nothing_is_written() -> TestResult {
    for database in TestMySqlDatabase::on_each_server().await? {
        for statement in ORDERS {
            database.execute(statement).await?;
        }
        let url = Url::parse(database.url())?;
        answers_one_select_alone("MySQL", &url).await?;
        if database.number("SELECT VERSION() LIKE '5.%'").await? == 0 {
            assert_eq!(ask("MySQL", &url, WITH).await.as_deref(), Ok("2"));
        }
        let query = "SELECT 5--3 AS n # it's";
        assert_eq!(ask("MySQL", &url, query).await.as_deref(), Ok("8"));

        // The server itself takes one query that reads, whatever its text says.
        for query in ["SELECT 1; SELECT 2", "DELETE FROM orders"] {
            let config = step("MySQL", &url, query).connection;
            assert!(
                mysql::run_query(&config, query, 10).await.is_err(),
                "{query}"
            );
        }
        assert_eq!(database.number("SELECT COUNT(*) FROM orders").await?, 2);
    }
    Ok(())
}

#[tokio::test]
async fn sql_server_answers_one_select_and_nothing_is_written() -> TestResult {
    let Ok(server) = std::env::var(SQL_SERVER_URL) else {
        eprintln!("skipped: {SQL_SERVER_URL} is not set, so this test has no server to read");
        return Ok(());
    };
    let mut url = Url::parse(&server)?;
    let name = unique_name("ou_test");
    let config = step("Microsoft SQL Server", &url, "").connection;
    let mut session = mssql::connect(&config)
        .await
        .map_err(|error| error.message)?;
    for statement in [
        format!("CREATE DATABASE {name}").as_str(),
        format!("USE {name}").as_str(),
        "CREATE SEQUENCE numbers AS INT START WITH 7",
    ]
    .into_iter()
    .chain(ORDERS)
    {
        let done = session.execute(statement).await;
        done.map_err(|error| error.message)?;
    }

    url.set_path(&name);
    let engine = "Microsoft SQL Server";
    answers_one_select_alone(engine, &url).await?;
    assert_eq!(ask(engine, &url, WITH).await.as_deref(), Ok("2"));
    for (query, _, number) in READ_AS_SQL_SERVER {
        let number = number.map(|number| number.to_string());
        assert_eq!(ask(engine, &url, query).await.ok(), number, "{query:?}");
    }
    for query in [
        "SELECT 1 AS n SELECT 2 AS n",
        "SELECT 1 AS n PRINT 'a'",
        "SELECT NEXT VALUE FOR numbers AS n",
    ] {
        assert!(ask(engine, &url, query).await.is_err(), "{query}");
    }
    let next = "SELECT CAST(current_value AS INT) AS n FROM sys.sequences WHERE name = 'numbers'";
    assert_eq!(ask(engine, &url, next).await.as_deref(), Ok("7"));
    let count = ask(engine, &url, "SELECT COUNT(*) AS n FROM orders").await?;
    assert_eq!(count, "2");

    for statement in [
        "USE master",
        &format!("ALTER DATABASE {name} SET SINGLE_USER WITH ROLLBACK IMMEDIATE"),
        &format!("DROP DATABASE {name}"),
    ] {
        let done = session.execute(statement).await;
        done.map_err(|error| error.message)?;
    }
    session.close().await;
    Ok(())
}
