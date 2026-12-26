//! A database of a test's own on real MySQL and MariaDB servers.

use crate::{run_detached, unique_name, TestkitError};
use sqlx::mysql::MySqlConnectOptions;
use sqlx::{AssertSqlSafe, ConnectOptions, Connection, MySqlConnection};
use std::str::FromStr;
use url::Url;

/// Where tests find MySQL and MariaDB: the URL of each server, with a blank between two.
pub const MYSQL_URLS_VAR: &str = "OU_TEST_MYSQL_URLS";

/// A database of a test's own, dropped with the fixture. The login of its URL may write in it.
#[derive(Debug)]
pub struct TestMySqlDatabase {
    name: String,
    url: String,
    server_url: String,
}

impl TestMySqlDatabase {
    /// The documentation's query for a SQL monitor: how many orders were cancelled in the last
    /// five minutes. After [`Self::cancel_orders`] it is one, in the server's time zone.
    pub const CANCELLED_ORDERS: &'static str = "SELECT COUNT(*) AS cancelled
FROM orders
WHERE status = 'CANCELLED'
  AND created_at > NOW() - INTERVAL 5 MINUTE;";

    /// One on each server that `OU_TEST_MYSQL_URLS` names. Without the variable there is none,
    /// and the test passes, whatever `OU_TEST_REQUIRE_SERVICES` says: CI starts these servers
    /// only for the crates that read them.
    pub async fn on_each_server() -> Result<Vec<Self>, TestkitError> {
        let servers = std::env::var(MYSQL_URLS_VAR).unwrap_or_default();
        if servers.trim().is_empty() {
            eprintln!("skipped: {MYSQL_URLS_VAR} is not set, so this test has no server to read");
        }
        let mut databases = Vec::new();
        for server in servers.split_whitespace() {
            databases.push(Self::create_on(server).await?);
        }
        Ok(databases)
    }

    async fn create_on(server_url: &str) -> Result<Self, TestkitError> {
        let name = unique_name("ou_test");
        let mut url = Url::parse(server_url).map_err(|error| TestkitError::InvalidUrl {
            var: MYSQL_URLS_VAR,
            reason: error.to_string(),
        })?;
        url.set_path(&name);
        let statement = format!("CREATE DATABASE `{name}` CHARACTER SET utf8mb4");
        execute(server_url, &statement).await?;
        Ok(Self {
            name,
            url: url.to_string(),
            server_url: server_url.to_string(),
        })
    }

    /// A connection URL of the database.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// Runs one statement in the database.
    pub async fn execute(&self, statement: &str) -> Result<(), TestkitError> {
        execute(&self.url, statement).await
    }

    /// Cancels an order a minute ago and one an hour ago: `created_at` holds the time by the
    /// server's clock (a DATETIME), `noted_at` the moment (a TIMESTAMP).
    pub async fn cancel_orders(&self) -> Result<(), TestkitError> {
        self.execute(
            "CREATE TABLE orders (status VARCHAR(20), created_at DATETIME, noted_at TIMESTAMP NULL)",
        )
        .await?;
        self.execute(
            "INSERT INTO orders VALUES
             ('CANCELLED', NOW() - INTERVAL 1 MINUTE, NOW() - INTERVAL 1 MINUTE),
             ('CANCELLED', NOW() - INTERVAL 1 HOUR, NOW() - INTERVAL 1 HOUR)",
        )
        .await
    }

    /// The whole number that `query` reads.
    pub async fn number(&self, query: &str) -> Result<i64, TestkitError> {
        let mut connection = connect(&self.url).await?;
        let number = sqlx::query_scalar(AssertSqlSafe(query))
            .fetch_one(&mut connection)
            .await
            .map_err(TestkitError::MySql)?;
        connection.close().await.map_err(TestkitError::MySql)?;
        Ok(number)
    }
}

impl Drop for TestMySqlDatabase {
    fn drop(&mut self) {
        let server_url = self.server_url.clone();
        let statement = format!("DROP DATABASE IF EXISTS `{}`", self.name);
        run_detached(move || async move {
            let _ = execute(&server_url, &statement).await;
        });
    }
}

/// A session as MySQL's own client has one: in the time zone and the SQL mode of the server.
async fn connect(url: &str) -> Result<MySqlConnection, TestkitError> {
    let connecting = async {
        MySqlConnectOptions::from_str(url)?
            .timezone(None)
            .pipes_as_concat(false)
            .no_engine_substitution(false)
            .connect()
            .await
    };
    connecting.await.map_err(TestkitError::MySql)
}

async fn execute(url: &str, statement: &str) -> Result<(), TestkitError> {
    let mut connection = connect(url).await?;
    sqlx::raw_sql(AssertSqlSafe(statement))
        .execute(&mut connection)
        .await
        .map_err(TestkitError::MySql)?;
    connection.close().await.map_err(TestkitError::MySql)
}
