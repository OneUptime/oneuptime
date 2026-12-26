//! Signing in to a MySQL that has just started and remembers nobody's login: each way that an
//! account can have, with TLS and without.

use ou_http_kit::testing::{TestCa, TestError};
use ou_sqlx::mysql::{MySqlConnectOptions, MySqlSslMode};
use ou_sqlx::{ConnectOptions, Connection, Error, Row};
use ou_testkit::{FreshMySql, MySqlLogin};

type TestResult = Result<(), TestError>;

/// Signs in, and reads one row.
async fn read_as_user(
    database: &FreshMySql,
    mode: MySqlSslMode,
    password: &str,
) -> Result<String, Error> {
    let options = MySqlConnectOptions::new()
        .host("127.0.0.1")
        .port(database.port())
        .username(FreshMySql::USER)
        .password(password)
        .ssl_mode(mode);
    let mut connection = options.connect().await?;
    let row = ou_sqlx::raw_sql("SELECT 1")
        .fetch_one(&mut connection)
        .await?;
    connection.close().await?;
    row.try_get_unchecked(0)
}

#[tokio::test]
async fn the_first_login_after_mysql_started_gets_in_without_tls() -> TestResult {
    use MySqlLogin::{CachingSha2, Native, Sha256};
    // MySQL 8's own default, and that of MySQL 5.7 and MariaDB.
    for default in [CachingSha2, Native] {
        for account in [CachingSha2, Sha256, Native] {
            let database = FreshMySql::start(default, account, None).await?;
            for mode in [MySqlSslMode::Disabled, MySqlSslMode::Preferred] {
                let read = read_as_user(&database, mode, FreshMySql::PASSWORD).await;
                assert_eq!(read.ok().as_deref(), Some("1"), "{account:?}, {mode:?}");
                let refusal = read_as_user(&database, mode, "another").await.err();
                let refusal = refusal.ok_or("the wrong password let someone in")?;
                assert!(refusal.to_string().contains("Access denied"), "{refusal}");
            }
            assert_eq!(database.signed_in(), 2, "{account:?} after {default:?}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn every_account_gets_in_over_tls() -> TestResult {
    use MySqlLogin::{CachingSha2, ClearText, Native, Sha256};
    let ca = TestCa::new("Database CA")?;
    for default in [CachingSha2, Native, Sha256] {
        for account in [CachingSha2, Sha256, Native, ClearText] {
            let tls = ca.server_config(&["127.0.0.1"])?;
            let database = FreshMySql::start(default, account, Some(tls)).await?;
            let mode = MySqlSslMode::Required;
            let read = read_as_user(&database, mode, FreshMySql::PASSWORD).await;
            assert_eq!(read.ok().as_deref(), Some("1"), "{account:?}, {default:?}");
            assert!(read_as_user(&database, mode, "another").await.is_err());
            assert_eq!(database.signed_in(), 1, "{account:?} after {default:?}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_login_that_cannot_be_done_says_what_to_change() -> TestResult {
    use MySqlLogin::{CachingSha2, ClearText, Ed25519, Native, Sha256};
    for (default, account, words) in [
        (Native, ClearText, ["mysql_clear_password", "Turn on TLS"]),
        (Native, Ed25519, ["client_ed25519", "mysql_native_password"]),
        (Sha256, CachingSha2, ["Bad handshake", "Turn on TLS"]),
    ] {
        let database = FreshMySql::start(default, account, None).await?;
        for mode in [MySqlSslMode::Disabled, MySqlSslMode::Preferred] {
            let refusal = read_as_user(&database, mode, FreshMySql::PASSWORD).await;
            let refusal = refusal.err().ok_or("it got in")?;
            let said = refusal
                .as_database_error()
                .ok_or("not a refusal in plain words")?
                .message();
            assert!(words.iter().all(|word| said.contains(word)), "{said}");
            assert!(
                !said.contains("sqlx") && !said.contains("feature"),
                "{said}"
            );
        }
        assert_eq!(database.signed_in(), 0);
    }
    Ok(())
}
