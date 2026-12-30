//! What the probe makes of a MySQL that has just started, without TLS: it remembers nobody's login
//! yet, and is up and read all the same.

use crate::monitors::database::{execute_database_monitor, CounterHistory, DatabaseMonitorConfig};
use crate::monitors::online_check::OnlineCheck;
use crate::monitors::sql::query::{execute_sql_query, SqlQueryConfig};
use crate::trusted_ca::TrustedCas;
use crate::{data_observability, data_security};
use ou_http_kit::SsrfPolicy;
use ou_testkit::{FreshMySql, MySqlLogin};
use serde_json::json;

const VARIABLE: &str = "ORDERS_DB_URL";

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[tokio::test]
async fn a_mysql_that_has_just_started_is_up() -> TestResult {
    for account in [MySqlLogin::CachingSha2, MySqlLogin::Sha256] {
        let database = FreshMySql::start(MySqlLogin::CachingSha2, account, None).await?;
        let step = json!({
            "databaseType": "MySQL",
            "host": "127.0.0.1",
            "port": database.port(),
            "username": FreshMySql::USER,
            "password": FreshMySql::PASSWORD,
            "query": "SELECT 1",
        });
        let online = OnlineCheck::new(false, true, SsrfPolicy::default());
        let query = SqlQueryConfig::from_json(&step);
        let query = execute_sql_query(&query, 0, &online, "mon-1").await;
        let query = query.ok_or("the SQL Query monitor reported nothing")?;
        assert!(query.is_online, "{account:?}: {}", query.failure_cause);
        assert_eq!(query.row_count, Some(1));

        let monitor = DatabaseMonitorConfig::from_json(&step);
        let history = CounterHistory::default();
        let monitor = execute_database_monitor(&monitor, 0, &online, &history, "mon-1").await;
        let monitor = monitor.ok_or("the Database monitor reported nothing")?;
        assert!(monitor.is_online, "{account:?}: {}", monitor.failure_cause);
        assert_eq!(database.signed_in(), 2);
    }
    Ok(())
}

#[tokio::test]
async fn a_mysql_that_has_just_started_is_read_for_its_data() -> TestResult {
    for account in [MySqlLogin::CachingSha2, MySqlLogin::Sha256] {
        let database = FreshMySql::start(MySqlLogin::CachingSha2, account, None).await?;
        let url = database.url();
        let connection = |name: &str| (name == VARIABLE).then(|| url.clone());
        let work = json!({
            "dataStoreId": "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
            "engine": "mysql",
            "probeConnectionVariable": VARIABLE,
        });
        let trusted = TrustedCas::default();
        let health = data_observability::collect_store(&work, &connection, &trusted).await;
        assert!(health.is_some());
        assert_eq!(database.signed_in(), 1, "Data Observability, {account:?}");
        let scan = data_security::scan_store(&work, &connection, &trusted).await;
        assert!(scan.is_some());
        assert_eq!(database.signed_in(), 2, "Data Security, {account:?}");
    }
    Ok(())
}
