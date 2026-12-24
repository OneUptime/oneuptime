//! A database of a test's own on real MySQL and MariaDB servers.

use crate::{run_detached, unique_name, TestkitError};
use sqlx::{AssertSqlSafe, Connection, MySqlConnection};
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

async fn connect(url: &str) -> Result<MySqlConnection, TestkitError> {
    MySqlConnection::connect(url)
        .await
        .map_err(TestkitError::MySql)
}

async fn execute(url: &str, statement: &str) -> Result<(), TestkitError> {
    let mut connection = connect(url).await?;
    sqlx::raw_sql(AssertSqlSafe(statement))
        .execute(&mut connection)
        .await
        .map_err(TestkitError::MySql)?;
    connection.close().await.map_err(TestkitError::MySql)
}
