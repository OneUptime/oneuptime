//! Comprehensive coverage tests for `database_ai` (MySQL/MariaDB, PostgreSQL, MongoDB, Redis,
//! BSON, RESP, Mongo wire, TLS/net, drivers, settings, value, and error formatting).

use super::super::bson::{bson_of, decimal128_text, decode_document, doc, encode_document, Bson};
use super::super::drivers::{
    escape_mysql_string, format_mysql_statement, mysql_connect_options, postgres_connect_options,
    sql_error, DatabaseConnectOptions, DatabaseDrivers, MongoConnection, NativeDrivers,
    RedisConnection, SqlConnection, SqlParam,
};
use super::super::mongo::{describe_mongo_error, probe_mongo, run_mongo_diagnostic};
use super::super::mongo_wire::{
    decode_op_msg_body, encode_op_msg, reply_error, MongoWireConnection,
};
use super::super::mysql::{
    describe_mysql_error, describe_mysql_server, normalize_innodb_status_statements,
    parse_mysql_server, probe_mysql, run_mysql_diagnostic,
};
use super::super::net::{
    connect_stream, io_code, io_failure, lookup_failure, tls_client_config, tls_failure,
    DatabaseTlsOptions,
};
use super::super::postgres::{describe_postgres_error, probe_postgres, run_postgres_diagnostic};
use super::super::redis::{describe_redis_error, probe_redis, run_redis_diagnostic};
use super::super::resp::{
    encode_command, parse_reply, RespConnectOptions, RespConnection, RespReply,
};
use super::super::settings::{
    default_database_port, describe_database_system, describe_unsupported_database_system,
    format_database_endpoint, resolve_database_settings, DatabaseTlsMode,
};
use super::super::types::{DbError, DiagnosticOutcome, DiagnosticRun};
use super::super::value::{
    iso_from_millis, js_number_text, js_string_order, locale_compare, millis_from_iso, Obj, Val,
};
use super::super::*;
use crate::resource_ai::{evaluate_resource_argv, GuardedCommand};
use async_trait::async_trait;
use ou_config::EnvSource;
use ou_resource_policy::database::{parse_database_command, DatabaseEngine};
use ou_resource_policy::{AiResourceType, ResourceCommandTier};
use std::io::{Error as IoError, ErrorKind};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

fn obj(pairs: &[(&str, Val)]) -> Obj {
    let mut o = Obj::new();
    for (k, v) in pairs {
        o.insert(*k, v.clone());
    }
    o
}

fn s(v: &str) -> Val {
    Val::Str(v.to_string())
}

fn instant_sleep() -> types::DiagnosticSleep {
    Arc::new(|_| Box::pin(async {}))
}

type SqlHandler = Box<dyn FnMut(&str, &[SqlParam]) -> Result<Vec<Obj>, DbError> + Send>;
type MongoHandler = Box<dyn FnMut(&str, Obj) -> Result<Obj, DbError> + Send>;
type RedisHandler = Box<dyn FnMut(&str, &[String]) -> Result<Val, DbError> + Send>;

struct MockSql {
    handler: SqlHandler,
}

impl MockSql {
    fn new(f: impl FnMut(&str, &[SqlParam]) -> Result<Vec<Obj>, DbError> + Send + 'static) -> Self {
        Self {
            handler: Box::new(f),
        }
    }
}

#[async_trait]
impl SqlConnection for MockSql {
    async fn query(&mut self, sql: &str, params: &[SqlParam]) -> Result<Vec<Obj>, DbError> {
        (self.handler)(sql, params)
    }
    async fn close(self: Box<Self>) {}
}

struct MockMongo {
    handler: MongoHandler,
}

impl MockMongo {
    fn new(f: impl FnMut(&str, Obj) -> Result<Obj, DbError> + Send + 'static) -> Self {
        Self {
            handler: Box::new(f),
        }
    }
}

#[async_trait]
impl MongoConnection for MockMongo {
    async fn command(&mut self, database: &str, command: Obj) -> Result<Obj, DbError> {
        (self.handler)(database, command)
    }
    async fn close(self: Box<Self>) {}
}

struct MockRedis {
    handler: RedisHandler,
}

impl MockRedis {
    fn new(f: impl FnMut(&str, &[String]) -> Result<Val, DbError> + Send + 'static) -> Self {
        Self {
            handler: Box::new(f),
        }
    }
}

#[async_trait]
impl RedisConnection for MockRedis {
    async fn command(&mut self, name: &str, args: &[String]) -> Result<Val, DbError> {
        (self.handler)(name, args)
    }
    async fn close(self: Box<Self>) {}
}

fn parse_db(
    _engine: DatabaseEngine,
    cmd: &str,
) -> Result<ou_resource_policy::database::ParsedDatabaseCommand, String> {
    let words: Vec<String> = cmd.split_whitespace().map(str::to_string).collect();
    parse_database_command(&words)
}

fn db_settings(system: &str) -> Result<settings::DatabaseSettings, String> {
    let e = EnvSource::from_pairs([
        ("DATABASE_SYSTEM", system),
        ("DATABASE_ENDPOINT", "127.0.0.1:3306"),
        ("DATABASE_USERNAME", "agent"),
        ("DATABASE_PASSWORD", "pw"),
    ]);
    resolve_database_settings(&e)
}

// =================================================================================================
// MySQL / MariaDB / Percona diagnostics (all reads, writes, probe, error messages)
// =================================================================================================

#[tokio::test]
async fn mysql_and_mariadb_all_diagnostics_writes_probe_and_errors() -> TestResult {
    // 1. Server flavor parsing & descriptions
    let m8 = parse_mysql_server(&s("8.4.2"), &s("MySQL Community Server - GPL"));
    assert_eq!(describe_mysql_server(&m8), "MySQL 8.4.2");
    let maria = parse_mysql_server(&s("5.5.5-11.4.2-MariaDB"), &s("mariadb.org binary"));
    assert!(maria.is_mariadb);
    assert_eq!(describe_mysql_server(&maria), "MariaDB 11.4.2");
    let percona = parse_mysql_server(&s("8.0.36-28"), &s("Percona Server (GPL)"));
    assert!(percona.is_percona);
    assert_eq!(describe_mysql_server(&percona), "Percona Server 8.0.36-28");
    let weird = parse_mysql_server(&s("x.y"), &s(""));
    assert_eq!(weird.major, 0);

    // 2. InnoDB status statement normalization
    let innodb_raw = "\
=====================================
LATEST DETECTED DEADLOCK
=====================================
*** (1) TRANSACTION:
TRANSACTION 12345, ACTIVE 4 sec starting index read
mysql tables in use 1, locked 1
LOCK WAIT 2 lock struct(s), heap size 1136
MySQL thread id 42, OS thread handle 1400, query id 99 localhost app updating
UPDATE orders
SET amount = 999, note = 'secret-customer'
WHERE id = 1234
*** (1) HOLDS THE LOCK(S):
RECORD LOCKS space id 1
END OF INNODB MONITOR OUTPUT";
    let norm = normalize_innodb_status_statements(innodb_raw);
    assert!(
        norm.contains("UPDATE orders") && !norm.contains("secret-customer"),
        "{norm}"
    );

    // 3. Probe MySQL (versioned and empty version)
    let mut pconn = MockSql::new(|_, _| {
        Ok(vec![obj(&[
            ("version", s("8.4.2")),
            ("version_comment", s("MySQL")),
            ("read_only", Val::Num(1.0)),
        ])])
    });
    let probed = probe_mysql(&mut pconn).await?;
    assert_eq!(probed.tool_version.as_deref(), Some("MySQL 8.4.2"));
    let mut empty_pconn = MockSql::new(|_, _| Ok(vec![obj(&[])]));
    let empty_probed = probe_mysql(&mut empty_pconn).await?;
    assert_eq!(empty_probed.tool_version.as_deref(), Some("MySQL"));

    // 4. All read operations across BOTH MySQL 8.4 and MariaDB 10.11
    let settings = db_settings("mysql")?;
    for (ver, comment, perf_enabled, log_output) in [
        ("8.4.2", "MySQL Community Server", 1.0, "TABLE"),
        ("10.11.6-MariaDB", "MariaDB Server", 0.0, "FILE"),
    ] {
        for cmd_text in [
            "db ping",
            "db version",
            "db sessions",
            "db sessions --state active --user app --database shop",
            "db sessions --state idle",
            "db sessions --state idle-in-transaction",
            "db long-queries --min-seconds 10",
            "db blocking",
            "db locks",
            "db replication",
            "db connections",
            "db database-sizes",
            "db table-sizes",
            "db table-sizes --database shop",
            "db top-statements",
            "db settings",
            "db settings max_connections",
            "db settings no_such_var",
            "db slowlog",
            "db innodb-status",
        ] {
            let parsed = parse_db(DatabaseEngine::MySql, cmd_text)?;
            let run = DiagnosticRun {
                command: &parsed,
                settings: &settings,
                statement_timeout_ms: 5_000,
                lock_timeout_ms: 2_000,
                settle_ms: 1,
                sleep: instant_sleep(),
            };
            let ver = ver.to_string();
            let comment = comment.to_string();
            let log_output = log_output.to_string();
            let mut conn = MockSql::new(move |sql, params| {
                if sql.starts_with("SET SESSION") {
                    return Ok(vec![]);
                }
                if sql.contains("SELECT VERSION()") {
                    return Ok(vec![obj(&[
                        ("version", s(&ver)),
                        ("version_comment", s(&comment)),
                    ])]);
                }
                if sql.contains("CURRENT_USER()") {
                    return Ok(vec![obj(&[
                        ("ok", Val::Num(1.0)),
                        ("user_name", s("agent@%")),
                    ])]);
                }
                if sql.contains("@@version_compile_os") {
                    return Ok(vec![obj(&[
                        ("os", s("Linux")),
                        ("machine", s("x86_64")),
                        ("read_only", Val::Num(0.0)),
                    ])]);
                }
                if sql.contains("LIKE 'Uptime'") {
                    return Ok(vec![obj(&[
                        ("Variable_name", s("Uptime")),
                        ("Value", s("1234")),
                    ])]);
                }
                if sql.contains("SHOW GLOBAL STATUS WHERE") {
                    return Ok(vec![obj(&[
                        ("Variable_name", s("Threads_connected")),
                        ("Value", s("10")),
                    ])]);
                }
                if sql.contains("@@max_connections") {
                    return Ok(vec![obj(&[
                        (
                            "max_connections",
                            Val::Num(if perf_enabled > 0.0 { 100.0 } else { 0.0 }),
                        ),
                        ("max_user_connections", Val::Num(0.0)),
                    ])]);
                }
                if sql.contains("@@performance_schema") {
                    return Ok(vec![obj(&[("enabled", Val::Num(perf_enabled))])]);
                }
                if sql.contains("events_statements_summary_by_digest") {
                    return Ok(vec![obj(&[
                        ("schema_name", s("shop")),
                        ("calls", Val::Num(10.0)),
                        ("total_ms", Val::Num(55.2)),
                        ("mean_ms", Val::Num(5.52)),
                        ("rows_examined", Val::Num(100.0)),
                        ("rows_sent", Val::Num(10.0)),
                        ("no_index_used", Val::Num(1.0)),
                        ("query", s("SELECT * FROM orders WHERE id = ?")),
                    ])]);
                }
                if sql.contains("SHOW GLOBAL VARIABLES WHERE") {
                    if params.first() == Some(&SqlParam::Text(Some("no_such_var".to_string()))) {
                        return Ok(vec![]);
                    }
                    return Ok(vec![obj(&[
                        ("Variable_name", s("max_connections")),
                        ("Value", s("100")),
                    ])]);
                }
                if sql == "SHOW GLOBAL VARIABLES" {
                    return Ok(vec![
                        obj(&[("Variable_name", s("max_connections")), ("Value", s("100"))]),
                        obj(&[("Variable_name", s("ssl_key")), ("Value", s("/secret"))]),
                    ]);
                }
                if sql.contains("@@slow_query_log") {
                    return Ok(vec![obj(&[
                        ("slow_query_log", Val::Num(1.0)),
                        ("log_output", s(&log_output)),
                        ("long_query_time", Val::Num(1.0)),
                    ])]);
                }
                if sql.contains("mysql.slow_log") {
                    return Ok(vec![obj(&[
                        ("start_time", s("2026-01-01 00:00:00")),
                        ("user_host", s("app[app] @ localhost")),
                        ("query_time", s("00:00:05")),
                        ("lock_time", s("00:00:00")),
                        ("rows_sent", Val::Num(1.0)),
                        ("rows_examined", Val::Num(1000.0)),
                        ("database_name", s("shop")),
                        ("query", s("SELECT 1")),
                    ])]);
                }
                if sql == "SHOW ENGINE INNODB STATUS" {
                    return Ok(vec![obj(&[(
                        "Status",
                        if perf_enabled > 0.0 {
                            s(innodb_raw)
                        } else {
                            Val::Null
                        },
                    )])]);
                }
                if sql == "SHOW REPLICA STATUS" || sql == "SHOW SLAVE STATUS" {
                    return Ok(if perf_enabled > 0.0 {
                        vec![obj(&[
                            ("Replica_IO_Running", s("Yes")),
                            ("Last_SQL_Error", s("SELECT 1")),
                            ("Empty_Col", s("")),
                        ])]
                    } else {
                        vec![]
                    });
                }
                if sql == "SHOW BINARY LOG STATUS" || sql == "SHOW MASTER STATUS" {
                    return Ok(if perf_enabled > 0.0 {
                        vec![obj(&[
                            ("File", s("binlog.000001")),
                            ("Position", Val::Num(154.0)),
                        ])]
                    } else {
                        vec![]
                    });
                }
                if sql.contains("@@server_id") {
                    return Ok(vec![obj(&[
                        ("server_id", Val::Num(1.0)),
                        ("read_only", Val::Num(0.0)),
                    ])]);
                }
                if sql.contains("information_schema.TABLES") {
                    return Ok(vec![obj(&[
                        ("database_name", s("shop")),
                        ("schema_name", s("shop")),
                        ("table_name", s("orders")),
                        ("engine", s("InnoDB")),
                        ("estimated_rows", Val::Num(500.0)),
                        ("size_bytes", Val::Num(10240.0)),
                        ("total_bytes", Val::Num(10240.0)),
                        ("data_bytes", Val::Num(8192.0)),
                        ("index_bytes", Val::Num(2048.0)),
                        ("free_bytes", Val::Num(0.0)),
                        ("tables", Val::Num(3.0)),
                    ])]);
                }
                if sql.contains("GROUP BY USER") {
                    return Ok(vec![obj(&[
                        ("user_name", s("app")),
                        ("database_name", s("shop")),
                        ("command", s("Query")),
                        ("connections", Val::Num(4.0)),
                    ])]);
                }
                Ok(vec![obj(&[
                    ("id", Val::Num(42.0)),
                    ("user_name", s("app")),
                    ("host", s("10.0.0.1:5000")),
                    ("database_name", s("shop")),
                    ("seconds", Val::Num(12.0)),
                    ("command", s("Query")),
                    ("state", s("Sending data")),
                    ("query", s("SELECT * FROM orders")),
                ])])
            });
            let out = run_mysql_diagnostic(&mut conn, &run).await?;
            if cmd_text.ends_with("no_such_var") {
                assert!(
                    matches!(out, DiagnosticOutcome::Failed { .. }),
                    "{cmd_text}: {out:?}"
                );
            } else {
                assert!(
                    matches!(out, DiagnosticOutcome::Ok(_)),
                    "{cmd_text}: {out:?}"
                );
            }
        }
    }

    // 5. MySQL writes: cancel-query & terminate-session across all guard & post-kill states
    for (cmd_text, own_id, before_row, kill_err, after_row, expect_variant) in [
        ("db cancel-query 10", 10.0, None, None, None, "refused"),
        ("db cancel-query 42", 10.0, None, None, None, "not_run"),
        (
            "db cancel-query 42",
            10.0,
            Some(obj(&[
                ("id", Val::Num(42.0)),
                ("user_name", s("event_scheduler")),
                ("command", s("Daemon")),
            ])),
            None,
            None,
            "refused",
        ),
        (
            "db cancel-query 42",
            10.0,
            Some(obj(&[
                ("id", Val::Num(42.0)),
                ("user_name", s("app")),
                ("command", s("Sleep")),
            ])),
            None,
            None,
            "not_run",
        ),
        (
            "db cancel-query 42",
            10.0,
            Some(obj(&[
                ("id", Val::Num(42.0)),
                ("user_name", s("app")),
                ("command", s("Query")),
            ])),
            Some(DbError {
                errno: Some(1094),
                code: Some("ER_NO_SUCH_THREAD".to_string()),
                mongo_code: None,
                message: "Unknown thread id".to_string(),
            }),
            None,
            "failed",
        ),
        (
            "db cancel-query 42",
            10.0,
            Some(obj(&[
                ("id", Val::Num(42.0)),
                ("user_name", s("app")),
                ("command", s("Query")),
            ])),
            None,
            Some(obj(&[("id", Val::Num(42.0)), ("command", s("Killed"))])),
            "ok",
        ),
        (
            "db terminate-session 42",
            10.0,
            Some(obj(&[
                ("id", Val::Num(42.0)),
                ("user_name", s("app")),
                ("command", s("Sleep")),
            ])),
            None,
            None,
            "ok",
        ),
        (
            "db cancel-query 42",
            10.0,
            Some(obj(&[
                ("id", Val::Num(42.0)),
                ("user_name", s("app")),
                ("command", s("Query")),
            ])),
            None,
            Some(obj(&[
                ("id", Val::Num(42.0)),
                ("command", Val::Null),
                ("state", Val::Null),
            ])),
            "ok",
        ),
    ] {
        let parsed = parse_db(DatabaseEngine::MySql, cmd_text)?;
        let run = DiagnosticRun {
            command: &parsed,
            settings: &settings,
            statement_timeout_ms: 5_000,
            lock_timeout_ms: 2_000,
            settle_ms: 1,
            sleep: instant_sleep(),
        };
        let lookup_n = Arc::new(AtomicUsize::new(0));
        let ln = Arc::clone(&lookup_n);
        let mut conn = MockSql::new(move |sql, _| {
            if sql.starts_with("SET SESSION") {
                return Ok(vec![]);
            }
            if sql.contains("SELECT VERSION()") {
                return Ok(vec![obj(&[
                    ("version", s("8.4.2")),
                    ("version_comment", s("MySQL")),
                ])]);
            }
            if sql.contains("CONNECTION_ID()") {
                return Ok(vec![obj(&[("id", Val::Num(own_id))])]);
            }
            if sql.starts_with("KILL ") {
                if let Some(e) = &kill_err {
                    return Err(e.clone());
                }
                return Ok(vec![]);
            }
            if ln.fetch_add(1, Ordering::SeqCst) == 0 {
                Ok(before_row.clone().into_iter().collect())
            } else {
                Ok(after_row.clone().into_iter().collect())
            }
        });
        let out = run_mysql_diagnostic(&mut conn, &run).await?;
        match expect_variant {
            "ok" => assert!(
                matches!(out, DiagnosticOutcome::Ok(_)),
                "{cmd_text}: {out:?}"
            ),
            "failed" => assert!(
                matches!(out, DiagnosticOutcome::Failed { .. }),
                "{cmd_text}: {out:?}"
            ),
            "not_run" | "refused" => assert!(
                matches!(out, DiagnosticOutcome::NotRun { .. }),
                "{cmd_text}: {out:?}"
            ),
            _ => unreachable!(),
        }
    }

    // 6. All MySQL errno error descriptions
    for errno in [
        1045, 1044, 1227, 1142, 1143, 1095, 1094, 3024, 1969, 1205, 1040, 1129, 3159, 1146, 1054,
        1064,
    ] {
        let err = DbError {
            code: None,
            errno: Some(errno),
            mongo_code: None,
            message: "msg".to_string(),
        };
        assert!(
            describe_mysql_error(&err, "u", "env").is_some(),
            "errno {errno}"
        );
    }
    assert!(describe_mysql_error(
        &DbError::coded("HANDSHAKE_NO_SSL_SUPPORT", "no ssl"),
        "u",
        "env"
    )
    .is_some());
    assert!(describe_mysql_error(&DbError::message("other"), "u", "env").is_none());
    Ok(())
}

// =================================================================================================
// PostgreSQL, MongoDB, Redis uncovered diagnostics & error mappers
// =================================================================================================

#[tokio::test]
async fn postgres_mongo_and_redis_uncovered_diagnostics_and_errors() -> TestResult {
    // --- PostgreSQL: standby replication, top-statements (PG12, PG14, 55000), settings masking, probe, errors ---
    let pg_settings = db_settings("postgresql")?;
    for (cmd_text, pg_ver, ext_schema, fail_55000) in [
        ("db replication", "160000", "public", false),
        ("db top-statements", "120000", "public", false),
        ("db top-statements", "160000", "public", false),
        ("db top-statements", "160000", "public", true),
        ("db top-statements", "160000", "", false),
        ("db settings", "160000", "public", false),
        ("db settings primary_conninfo", "160000", "public", false),
        ("db settings no_such_guc", "160000", "public", false),
    ] {
        let parsed = parse_db(DatabaseEngine::PostgreSql, cmd_text)?;
        let run = DiagnosticRun {
            command: &parsed,
            settings: &pg_settings,
            statement_timeout_ms: 5_000,
            lock_timeout_ms: 2_000,
            settle_ms: 1,
            sleep: instant_sleep(),
        };
        let pg_ver = pg_ver.to_string();
        let ext_schema = ext_schema.to_string();
        let mut conn = MockSql::new(move |sql, params| {
            if sql.starts_with("BEGIN") || sql.starts_with("ROLLBACK") || sql.contains("set_config")
            {
                return Ok(vec![]);
            }
            if sql.contains("pg_is_in_recovery()") && !sql.contains("pg_last_wal") {
                return Ok(vec![obj(&[("in_recovery", Val::Bool(true))])]);
            }
            if sql.contains("pg_last_wal_receive_lsn") {
                return Ok(vec![obj(&[
                    ("receive_lsn", s("0/1")),
                    ("replay_lsn", s("0/1")),
                ])]);
            }
            if sql.contains("pg_stat_wal_receiver") || sql.contains("pg_replication_slots") {
                return Ok(vec![]);
            }
            if sql.contains("current_database()") {
                return Ok(vec![obj(&[("database_name", s("app"))])]);
            }
            if sql.contains("pg_extension") {
                return Ok(if ext_schema.is_empty() {
                    vec![]
                } else {
                    vec![obj(&[("schema_name", s(&ext_schema))])]
                });
            }
            if sql.contains("server_version_num") {
                return Ok(vec![obj(&[("server_version_num", s(&pg_ver))])]);
            }
            if sql.contains("pg_stat_statements") {
                if fail_55000 {
                    return Err(DbError::coded("55000", "not loaded"));
                }
                return Ok(vec![obj(&[
                    ("query_id", s("1")),
                    ("user_name", s("app")),
                    ("database_name", s("app")),
                    ("calls", Val::Num(3.0)),
                    ("total_ms", Val::Num(12.0)),
                    ("mean_ms", Val::Num(4.0)),
                    ("rows", Val::Num(3.0)),
                    ("shared_blks_hit", Val::Num(10.0)),
                    ("shared_blks_read", Val::Num(0.0)),
                    ("query", s("SELECT 1")),
                ])]);
            }
            if sql.contains("pg_settings") {
                if params.first() == Some(&SqlParam::Text(Some("no_such_guc".to_string()))) {
                    return Ok(vec![]);
                }
                return Ok(vec![
                    obj(&[
                        ("name", s("primary_conninfo")),
                        ("setting", s("host=p password=sec")),
                        ("unit", Val::Null),
                        ("source", s("conf")),
                    ]),
                    obj(&[
                        ("name", s("ssl_passphrase_command")),
                        ("setting", s("secret")),
                        ("unit", Val::Null),
                        ("source", s("conf")),
                    ]),
                ]);
            }
            Ok(vec![])
        });
        let out = run_postgres_diagnostic(&mut conn, &run).await?;
        if fail_55000 || cmd_text.ends_with("no_such_guc") {
            assert!(
                matches!(out, DiagnosticOutcome::Failed { .. }),
                "{cmd_text}: {out:?}"
            );
        } else {
            assert!(
                matches!(out, DiagnosticOutcome::Ok(_)),
                "{cmd_text}: {out:?}"
            );
        }
    }
    let mut pg_empty_probe = MockSql::new(|_, _| Ok(vec![obj(&[])]));
    assert_eq!(
        probe_postgres(&mut pg_empty_probe)
            .await?
            .tool_version
            .as_deref(),
        Some("PostgreSQL")
    );
    for code in [
        "28P01", "28000", "3D000", "42501", "57014", "55P03", "53300", "57P03", "42P01", "42883",
        "42703",
    ] {
        assert!(describe_postgres_error(&DbError::coded(code, "m"), "u", "env", "db").is_some());
    }
    assert!(describe_postgres_error(&DbError::message("x"), "u", "env", "db").is_none());

    // --- MongoDB: long-queries, blocking, locks, probe, cancel-query post-states, errors ---
    let mongo_settings = db_settings("mongodb")?;
    for cmd_text in ["db long-queries --min-seconds 3", "db blocking", "db locks"] {
        let parsed = parse_db(DatabaseEngine::MongoDb, cmd_text)?;
        let run = DiagnosticRun {
            command: &parsed,
            settings: &mongo_settings,
            statement_timeout_ms: 5_000,
            lock_timeout_ms: 2_000,
            settle_ms: 1,
            sleep: instant_sleep(),
        };
        let mut conn = MockMongo::new(|_, _| {
            Ok(obj(&[(
                "cursor",
                Val::Obj(obj(&[(
                    "firstBatch",
                    Val::Arr(vec![Val::Obj(obj(&[
                        ("opid", Val::Num(77.0)),
                        ("active", Val::Bool(true)),
                        ("secs_running", Val::Num(9.0)),
                        ("op", s("query")),
                        ("ns", s("app.orders")),
                        ("waitingForLock", Val::Bool(true)),
                        ("desc", s("conn1")),
                    ]))]),
                )])),
            )]))
        });
        assert!(matches!(
            run_mongo_diagnostic(&mut conn, &run).await?,
            DiagnosticOutcome::Ok(_)
        ));
    }
    let mut mp = MockMongo::new(|_, cmd| {
        if cmd.has("buildInfo") {
            Ok(obj(&[("ok", Val::Num(1.0))]))
        } else {
            Ok(obj(&[
                ("ok", Val::Num(1.0)),
                ("isWritablePrimary", Val::Bool(true)),
            ]))
        }
    });
    assert_eq!(
        probe_mongo(&mut mp).await?.tool_version.as_deref(),
        Some("MongoDB")
    );
    for code in [18, 13, 50, 59, 11600, 91] {
        let err = DbError {
            code: None,
            errno: None,
            mongo_code: Some(code),
            message: "m".to_string(),
        };
        assert!(
            describe_mongo_error(&err, "", "env").is_some(),
            "mongo {code}"
        );
    }
    assert!(describe_mongo_error(&DbError::message("x"), "u", "env").is_none());

    // --- Redis: terminate-session guards/post-states, probe, errors ---
    let redis_settings = db_settings("redis")?;
    for (target_line, kill_ans, after_line, expect) in [
        ("id=10 addr=1.1.1.1:1 name=app flags=N", 1.0, "", "refused"), // self id=10
        ("id=99 addr=1.1.1.1:1 name=app flags=N", 1.0, "", "not_run"), // missing id=42
        (
            "id=42 addr=1.1.1.1:1 name=oneuptime-database-ai-agent flags=N",
            1.0,
            "",
            "refused",
        ),
        ("id=42 addr=1.1.1.1:1 name=repl flags=S", 1.0, "", "refused"),
        ("id=42 addr=1.1.1.1:1 name=app flags=N", 0.0, "", "failed"),
        (
            "id=42 addr=1.1.1.1:1 name=app flags=N",
            1.0,
            "id=42 addr=1.1.1.1:1 name=app flags=N",
            "ok",
        ),
        ("id=42 addr=1.1.1.1:1 name=app flags=N", 1.0, "", "ok"),
    ] {
        let id = if expect == "refused" && target_line.starts_with("id=10") {
            "10"
        } else {
            "42"
        };
        let parsed = parse_db(DatabaseEngine::Redis, &format!("db terminate-session {id}"))?;
        let run = DiagnosticRun {
            command: &parsed,
            settings: &redis_settings,
            statement_timeout_ms: 5_000,
            lock_timeout_ms: 2_000,
            settle_ms: 1,
            sleep: instant_sleep(),
        };
        let list_n = Arc::new(AtomicUsize::new(0));
        let ln = Arc::clone(&list_n);
        let tline = target_line.to_string();
        let aline = after_line.to_string();
        let mut rconn = MockRedis::new(move |cmd, args| {
            if cmd == "CLIENT" && args.first().map(String::as_str) == Some("ID") {
                return Ok(Val::Num(10.0));
            }
            if cmd == "CLIENT" && args.first().map(String::as_str) == Some("LIST") {
                if ln.fetch_add(1, Ordering::SeqCst) == 0 {
                    return Ok(s(&tline));
                }
                return Ok(s(&aline));
            }
            if cmd == "CLIENT" && args.first().map(String::as_str) == Some("KILL") {
                return Ok(Val::Num(kill_ans));
            }
            Ok(s("OK"))
        });
        let out = run_redis_diagnostic(&mut rconn, &run).await?;
        match expect {
            "ok" => assert!(matches!(out, DiagnosticOutcome::Ok(_)), "{out:?}"),
            "failed" => assert!(matches!(out, DiagnosticOutcome::Failed { .. }), "{out:?}"),
            _ => assert!(matches!(out, DiagnosticOutcome::NotRun { .. }), "{out:?}"),
        }
    }
    let mut rprobe = MockRedis::new(|cmd, _| {
        if cmd == "PING" {
            Ok(s("PONG"))
        } else {
            Ok(s("dragonfly_version:1.15.0\r\nserver_mode:standalone\r\n"))
        }
    });
    assert_eq!(
        probe_redis(&mut rprobe, "Dragonfly")
            .await?
            .tool_version
            .as_deref(),
        Some("Dragonfly 1.15.0")
    );
    for msg in [
        "NOAUTH Authentication required",
        "WRONGPASS invalid username-password pair",
        "NOPERM this user has no permissions",
        "ERR unknown command 'FOO'",
        "LOADING Redis is loading the dataset",
    ] {
        assert!(describe_redis_error(&DbError::message(msg), "u", "env", "Redis").is_some());
    }
    assert!(describe_redis_error(&DbError::message("other"), "", "env", "Redis").is_none());
    Ok(())
}

// =================================================================================================
// Network/TLS (`net.rs`), Drivers (`drivers.rs`), BSON (`bson.rs`), RESP (`resp.rs`), Value/Settings
// =================================================================================================

#[tokio::test]
async fn net_tls_drivers_bson_resp_and_settings_edge_cases() -> TestResult {
    // 1. net.rs: io_code, tls_failure, io_failure, lookup_failure, tls_client_config
    for (kind, expected) in [
        (ErrorKind::ConnectionRefused, Some("ECONNREFUSED")),
        (ErrorKind::HostUnreachable, Some("EHOSTUNREACH")),
        (ErrorKind::NetworkUnreachable, Some("ENETUNREACH")),
        (ErrorKind::TimedOut, Some("ETIMEDOUT")),
        (ErrorKind::ConnectionReset, Some("ECONNRESET")),
        (ErrorKind::BrokenPipe, Some("EPIPE")),
        (ErrorKind::AddrNotAvailable, Some("EADDRNOTAVAIL")),
        (ErrorKind::Other, None),
    ] {
        assert_eq!(io_code(&IoError::new(kind, "x")), expected);
    }
    for err in [
        rustls::Error::InvalidCertificate(rustls::CertificateError::NotValidForName),
        rustls::Error::InvalidCertificate(rustls::CertificateError::UnknownIssuer),
        rustls::Error::InvalidCertificate(rustls::CertificateError::Expired),
        rustls::Error::InvalidCertificate(rustls::CertificateError::NotValidYet),
        rustls::Error::InvalidCertificate(rustls::CertificateError::Revoked),
        rustls::Error::InvalidMessage(rustls::InvalidMessage::InvalidContentType),
        rustls::Error::General("other".to_string()),
    ] {
        assert!(tls_failure(&err).code.is_some());
    }
    assert_eq!(
        io_failure(&IoError::new(ErrorKind::ConnectionReset, "r"), "h:1")
            .code
            .as_deref(),
        Some("ECONNRESET")
    );
    assert_eq!(
        io_failure(&IoError::new(ErrorKind::BrokenPipe, "p"), "h:1")
            .code
            .as_deref(),
        Some("EPIPE")
    );
    assert_eq!(
        io_failure(&IoError::new(ErrorKind::AddrNotAvailable, "a"), "h:1")
            .code
            .as_deref(),
        Some("EADDRNOTAVAIL")
    );
    assert!(
        io_failure(&IoError::new(ErrorKind::UnexpectedEof, "eof"), "h:1")
            .message
            .contains("closed")
    );
    assert_eq!(
        io_failure(
            &IoError::other(rustls::Error::InvalidCertificate(
                rustls::CertificateError::Expired
            )),
            "h:1"
        )
        .code
        .as_deref(),
        Some("CERT_HAS_EXPIRED")
    );
    assert_eq!(
        lookup_failure(
            "db.local",
            &IoError::other("Temporary failure in name resolution")
        )
        .code
        .as_deref(),
        Some("EAI_AGAIN")
    );
    assert_eq!(
        lookup_failure("db.local", &IoError::other("Name or service not known"))
            .code
            .as_deref(),
        Some("ENOTFOUND")
    );

    // Real local TLS server with rcgen cert -> test connect_stream with NoVerify, Verify+CA, and plain-EOF
    let cert =
        rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_string(), "localhost".to_string()])?;
    let pem = cert.cert.pem();
    let cert_der = rustls_pki_types::CertificateDer::from(cert.cert.der().to_vec());
    let key_der = rustls_pki_types::PrivateKeyDer::try_from(cert.signing_key.serialize_der())
        .map_err(|e| format!("{e:?}"))?;
    let server_cfg = Arc::new(
        rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(vec![cert_der], key_der)?,
    );
    let tls_listener = TcpListener::bind("127.0.0.1:0").await?;
    let tls_port = tls_listener.local_addr()?.port();
    let acceptor = tokio_rustls::TlsAcceptor::from(server_cfg);
    let tls_task = tokio::spawn(async move {
        for _ in 0..2 {
            if let Ok((sock, _)) = tls_listener.accept().await {
                let acc = acceptor.clone();
                tokio::spawn(async move {
                    if let Ok(mut s) = acc.accept(sock).await {
                        let _ = s.write_all(b"ok").await;
                    }
                });
            }
        }
    });
    // NoVerify succeeds
    let mut s1 = connect_stream(
        "127.0.0.1",
        tls_port,
        &DatabaseTlsOptions {
            mode: DatabaseTlsMode::NoVerify,
            ca: None,
        },
    )
    .await?;
    let mut b = [0u8; 2];
    s1.read_exact(&mut b).await?;
    assert_eq!(&b, b"ok");
    // Verify with matching CA PEM succeeds
    let mut s2 = connect_stream(
        "localhost",
        tls_port,
        &DatabaseTlsOptions {
            mode: DatabaseTlsMode::Verify,
            ca: Some(pem.clone()),
        },
    )
    .await?;
    s2.read_exact(&mut b).await?;
    assert_eq!(&b, b"ok");
    tls_task.abort();

    // Server closing immediately on ClientHello -> ECONNRESET
    let eof_listener = TcpListener::bind("127.0.0.1:0").await?;
    let eof_port = eof_listener.local_addr()?.port();
    let eof_task = tokio::spawn(async move {
        if let Ok((sock, _)) = eof_listener.accept().await {
            drop(sock);
        }
    });
    let eof_err = connect_stream(
        "127.0.0.1",
        eof_port,
        &DatabaseTlsOptions {
            mode: DatabaseTlsMode::NoVerify,
            ca: None,
        },
    )
    .await
    .err()
    .ok_or("expected eof error")?;
    assert!(eof_err.code.is_some());
    eof_task.abort();
    assert!(tls_client_config(&DatabaseTlsOptions {
        mode: DatabaseTlsMode::Off,
        ca: None
    })?
    .is_none());

    // 2. drivers.rs: escape_mysql_string, format_mysql_statement, sql_error, connect_options
    assert_eq!(
        escape_mysql_string("a\0\u{8}\t\n\r\u{1a}\"'\\z"),
        r#"'a\0\b\t\n\r\Z\"\'\\z'"#
    );
    assert_eq!(
        format_mysql_statement(
            "SELECT ?, ?, ?, ?, ?, ?, ?",
            &[
                SqlParam::Int(7),
                SqlParam::Float(1.5),
                SqlParam::Text(None),
                SqlParam::Text(Some("hi".to_string())),
                SqlParam::TextArray(Some(vec!["a".to_string(), "b".to_string()])),
                SqlParam::TextArray(None),
            ]
        ),
        "SELECT 7, 1.5, NULL, 'hi', 'a', 'b', NULL, ?"
    );
    let opts = DatabaseConnectOptions {
        host: "127.0.0.1".to_string(),
        port: 5432,
        username: "u".to_string(),
        password: "p".to_string(),
        database: "db".to_string(),
        tls: DatabaseTlsOptions {
            mode: DatabaseTlsMode::Verify,
            ca: Some(pem.clone()),
        },
        connect_timeout: Duration::from_secs(1),
        application_name: "app".to_string(),
    };
    assert!(format!("{opts:?}").contains("127.0.0.1"));
    let _ = postgres_connect_options(&opts);
    let _ = mysql_connect_options(&opts);
    let mut opts_nv = opts.clone();
    opts_nv.tls.mode = DatabaseTlsMode::NoVerify;
    let _ = postgres_connect_options(&opts_nv);
    let _ = mysql_connect_options(&opts_nv);
    let mut opts_off = opts.clone();
    opts_off.tls.mode = DatabaseTlsMode::Off;
    let _ = postgres_connect_options(&opts_off);
    let _ = mysql_connect_options(&opts_off);

    assert_eq!(
        sql_error(
            sqlx::Error::Tls("server does not support TLS".into()),
            "h:1",
            true
        )
        .code
        .as_deref(),
        Some("HANDSHAKE_NO_SSL_SUPPORT")
    );
    assert!(sql_error(
        sqlx::Error::Tls("server does not support TLS".into()),
        "h:1",
        false
    )
    .message
    .contains("SSL"));
    assert_eq!(
        sql_error(
            sqlx::Error::Tls(Box::new(IoError::new(ErrorKind::ConnectionRefused, "x"))),
            "h:1",
            false
        )
        .code
        .as_deref(),
        Some("ECONNREFUSED")
    );
    assert_eq!(
        sql_error(
            sqlx::Error::Tls(Box::new(rustls::Error::InvalidCertificate(
                rustls::CertificateError::UnknownIssuer
            ))),
            "h:1",
            false
        )
        .code
        .as_deref(),
        Some("UNABLE_TO_GET_ISSUER_CERT_LOCALLY")
    );
    assert_eq!(
        sql_error(sqlx::Error::Tls("generic".into()), "h:1", false)
            .code
            .as_deref(),
        Some("EPROTO")
    );
    assert_eq!(
        sql_error(sqlx::Error::PoolTimedOut, "h:1", false)
            .code
            .as_deref(),
        Some("ETIMEDOUT")
    );
    let _ = sql_error(sqlx::Error::RowNotFound, "h:1", false);

    // Real Postgres rich column types through NativeDrivers::connect_postgres
    if let Ok(pg_url) = std::env::var("OU_TEST_PG_URL") {
        if let Ok(parsed) = url::Url::parse(&pg_url) {
            let pg_opts = DatabaseConnectOptions {
                host: parsed.host_str().unwrap_or("127.0.0.1").to_string(),
                port: parsed.port().unwrap_or(5432),
                username: parsed.username().to_string(),
                password: parsed.password().unwrap_or_default().to_string(),
                database: parsed.path().trim_start_matches('/').to_string(),
                tls: DatabaseTlsOptions {
                    mode: DatabaseTlsMode::Off,
                    ca: None,
                },
                connect_timeout: Duration::from_secs(5),
                application_name: "ou-agent-cov".to_string(),
            };
            let mut pg = NativeDrivers.connect_postgres(&pg_opts).await?;
            let rows = pg
                .query(
                    "SELECT true::bool AS b, 2::int2 AS i2, 4::int4 AS i4, 8::int8 AS i8, \
                     1::oid AS oid, 1.5::float4 AS f4, 2.5::float8 AS f8, 12.34::numeric AS num, \
                     NOW() AS tz, NOW()::timestamp AS ts, CURRENT_DATE AS d, \
                     E'\\\\xdeadbeef'::bytea AS bin, NULL::text AS n",
                    &[],
                )
                .await?;
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].at("b"), Val::Bool(true));
            assert_eq!(rows[0].at("num"), s("12.34"));
            pg.close().await;
        }
    }

    // 3. BSON & OP_MSG wire helpers
    let all_bson = doc(vec![
        ("dbl", Bson::Double(3.5)),
        ("str", Bson::Str("hi".to_string())),
        ("sub", doc(vec![("x", Bson::Int32(1))])),
        (
            "arr",
            Bson::Arr(vec![Bson::Int32(2), Bson::Int64(9_000_000_000)]),
        ),
        ("bin", Bson::Binary(0, vec![1, 2, 3])),
        ("bool", Bson::Bool(true)),
        ("null", Bson::Null),
        ("i32", Bson::Int32(42)),
        ("i64", Bson::Int64(99)),
    ]);
    let enc = encode_document(&all_bson);
    let (dec, used) = decode_document(&enc)?;
    assert_eq!(used, enc.len());
    assert_eq!(dec.at("str"), s("hi"));
    assert_eq!(dec.at("bool"), Val::Bool(true));
    assert!(decode_document(&[0, 0]).is_err());
    let _ = bson_of(&Val::Arr(vec![
        Val::Bool(false),
        Val::Null,
        Val::Num(1.5),
        Val::Obj(obj(&[("k", s("v"))])),
    ]));
    assert!(!decimal128_text(&[0u8; 16]).is_empty());

    let msg = encode_op_msg(1, &doc(vec![("ok", Bson::Double(1.0))]));
    let op_body = decode_op_msg_body(&msg[16..])?;
    assert_eq!(op_body.at("ok"), Val::Num(1.0));
    assert!(decode_op_msg_body(&[0, 0]).is_err());
    assert!(reply_error(&obj(&[
        ("ok", Val::Num(0.0)),
        ("code", Val::Num(13.0)),
        ("errmsg", s("denied"))
    ]))
    .is_some());
    assert!(reply_error(&obj(&[("ok", Val::Num(1.0))])).is_none());

    // 4. RESP parser & local mock RESP TCP server (AUTH + CLIENT SETNAME + error/null replies)
    assert!(!encode_command(&["PING"]).is_empty());
    assert!(matches!(
        parse_reply(b"+OK\r\n")?,
        Some((RespReply::Value(Val::Str(_)), 5))
    ));
    assert!(matches!(
        parse_reply(b"-ERR boom\r\n")?,
        Some((RespReply::Error(_), _))
    ));
    assert!(matches!(
        parse_reply(b":42\r\n")?,
        Some((RespReply::Value(Val::Num(_)), _))
    ));
    assert!(matches!(
        parse_reply(b"$-1\r\n")?,
        Some((RespReply::Value(Val::Null), _))
    ));
    assert!(matches!(
        parse_reply(b"*-1\r\n")?,
        Some((RespReply::Value(Val::Null), _))
    ));
    assert!(matches!(
        parse_reply(b"*2\r\n$3\r\nfoo\r\n:1\r\n")?,
        Some((RespReply::Value(Val::Arr(_)), _))
    ));
    assert!(parse_reply(b"+partial")?.is_none());
    assert!(parse_reply(b"?bad\r\n").is_err());

    let resp_listener = TcpListener::bind("127.0.0.1:0").await?;
    let resp_port = resp_listener.local_addr()?.port();
    let resp_task = tokio::spawn(async move {
        if let Ok((mut sock, _)) = resp_listener.accept().await {
            let mut buf = [0u8; 1024];
            for _ in 0..4 {
                let n = sock.read(&mut buf).await.unwrap_or(0);
                if n == 0 {
                    break;
                }
                let _ = sock.write_all(b"+OK\r\n").await;
            }
        }
    });
    let mut rc = RespConnection::connect(&RespConnectOptions {
        host: "127.0.0.1".to_string(),
        port: resp_port,
        username: "u".to_string(),
        password: "p".to_string(),
        tls: DatabaseTlsOptions {
            mode: DatabaseTlsMode::Off,
            ca: None,
        },
        client_name: "agent".to_string(),
    })
    .await?;
    assert_eq!(rc.command("PING", &[]).await?, s("OK"));
    rc.quit().await;
    resp_task.abort();

    // 5. Value, Settings & Types edge cases
    assert_eq!(default_database_port(DatabaseEngine::PostgreSql), 5432);
    assert_eq!(default_database_port(DatabaseEngine::MySql), 3306);
    assert_eq!(default_database_port(DatabaseEngine::Redis), 6379);
    assert_eq!(default_database_port(DatabaseEngine::MongoDb), 27017);
    assert_eq!(DatabaseTlsMode::Off.as_str(), "off");
    assert_eq!(DatabaseTlsMode::Verify.as_str(), "verify");
    assert_eq!(DatabaseTlsMode::NoVerify.as_str(), "no-verify");
    assert!(!describe_database_system("mariadb").is_empty());
    assert!(!describe_database_system("valkey").is_empty());
    assert!(!describe_database_system("custom").is_empty());
    assert!(!describe_unsupported_database_system("oracle").is_empty());
    assert_eq!(format_database_endpoint("::1", 5432), "[::1]:5432");
    assert!(iso_from_millis(0.0).is_some());
    assert!(iso_from_millis(f64::NAN).is_none());
    assert!(millis_from_iso("2026-01-01T00:00:00Z").is_some());
    assert!(millis_from_iso("not-a-date").is_none());
    assert_eq!(js_string_order("a", "b"), std::cmp::Ordering::Less);
    assert_eq!(locale_compare("a", "b"), std::cmp::Ordering::Less);
    let _ = evaluate_resource_argv(
        AiResourceType::DatabaseServer,
        &["db".to_string(), "ping".to_string()],
    );
    assert_eq!(ResourceCommandTier::Read.as_str(), "Read");
    Ok(())
}

// =================================================================================================
// Precision coverage for database_ai.rs, bson.rs, mongo_wire.rs, redis.rs, value.rs
// =================================================================================================

#[derive(Clone, Copy)]
enum MockDriverMode {
    Ok,
    ConnectErr,
    ConnectHang,
    QueryErr,
    QueryHang,
}

struct ScriptedDrivers {
    mode: MockDriverMode,
}

#[async_trait]
impl DatabaseDrivers for ScriptedDrivers {
    async fn connect_postgres(
        &self,
        _options: &DatabaseConnectOptions,
    ) -> Result<Box<dyn SqlConnection>, DbError> {
        match self.mode {
            MockDriverMode::ConnectErr => Err(DbError::message("ECONNREFUSED")),
            MockDriverMode::ConnectHang => {
                tokio::time::sleep(Duration::from_secs(5)).await;
                Err(DbError::message("late"))
            }
            MockDriverMode::QueryErr => Ok(Box::new(MockSql::new(|_, _| {
                Err(DbError::message("permission denied"))
            }))),
            MockDriverMode::QueryHang => {
                struct HangSql;
                #[async_trait]
                impl SqlConnection for HangSql {
                    async fn query(
                        &mut self,
                        _: &str,
                        _: &[SqlParam],
                    ) -> Result<Vec<Obj>, DbError> {
                        tokio::time::sleep(Duration::from_secs(5)).await;
                        Ok(vec![])
                    }
                    async fn close(self: Box<Self>) {}
                }
                Ok(Box::new(HangSql))
            }
            MockDriverMode::Ok => Ok(Box::new(MockSql::new(|sql, _| {
                if sql.contains("version()") {
                    return Ok(vec![obj(&[
                        ("version", s("PostgreSQL 16.2")),
                        ("server_version", s("16.2")),
                        ("in_recovery", Val::Bool(false)),
                    ])]);
                }
                Ok(vec![obj(&[("ok", Val::Num(1.0))])])
            }))),
        }
    }

    async fn connect_mysql(
        &self,
        _options: &DatabaseConnectOptions,
    ) -> Result<Box<dyn SqlConnection>, DbError> {
        Ok(Box::new(MockSql::new(|sql, _| {
            if sql.contains("@@version") {
                return Ok(vec![obj(&[
                    ("version", s("8.0.36")),
                    ("version_comment", s("MySQL")),
                    ("read_only", Val::Num(0.0)),
                ])]);
            }
            Ok(vec![obj(&[("ok", Val::Num(1.0))])])
        })))
    }

    async fn connect_redis(
        &self,
        _options: &DatabaseConnectOptions,
    ) -> Result<Box<dyn RedisConnection>, DbError> {
        Ok(Box::new(MockRedis::new(|cmd, _| match cmd {
            "PING" => Ok(s("PONG")),
            "INFO" => Ok(s(
                "# Server\r\nredis_version:7.2.4\r\n# Replication\r\nrole:master\r\n",
            )),
            _ => Ok(s("OK")),
        })))
    }

    async fn connect_mongo(
        &self,
        _options: &DatabaseConnectOptions,
    ) -> Result<Box<dyn MongoConnection>, DbError> {
        Ok(Box::new(MockMongo::new(|_, cmd| {
            if cmd.has("buildInfo") {
                return Ok(obj(&[("version", s("7.0.5")), ("ok", Val::Num(1.0))]));
            }
            if cmd.has("hello") {
                return Ok(obj(&[
                    ("isWritablePrimary", Val::Bool(true)),
                    ("ok", Val::Num(1.0)),
                ]));
            }
            Ok(obj(&[("ok", Val::Num(1.0))]))
        })))
    }
}

fn db_guarded(cmd: &str) -> GuardedCommand {
    let argv: Vec<String> = cmd.split_whitespace().map(str::to_string).collect();
    let policy = evaluate_resource_argv(AiResourceType::DatabaseServer, &argv);
    GuardedCommand {
        display_command: cmd.to_string(),
        program: "db".to_string(),
        args: argv.get(1..).map(<[String]>::to_vec).unwrap_or_default(),
        argv,
        tier: policy.tier,
        policy,
        timeout_in_ms: 5_000,
        resource_type: AiResourceType::DatabaseServer,
    }
}

#[tokio::test]
async fn database_executor_ca_errors_timeouts_posture_bson_mongo_wire_and_redis() -> TestResult {
    // 1. `describe_connection_error` variants
    let pg_env = EnvSource::from_pairs([
        ("DATABASE_SYSTEM", "postgresql"),
        ("DATABASE_ENDPOINT", "db.internal:5432"),
        ("DATABASE_USERNAME", "reader"),
        ("DATABASE_PASSWORD", "s3cr3t"),
        ("ONEUPTIME_AI_DATABASE_TLS_INSECURE", "true"),
    ]);
    let mut pg_settings = resolve_database_settings(&pg_env)?;
    for (msg, code, expected) in [
        (
            "no pg_hba.conf entry for host, SSL off",
            None,
            "only accepts this login over TLS",
        ),
        ("lookup failed", Some("ENOTFOUND"), "does not resolve"),
        ("no route", Some("EHOSTUNREACH"), "no network route"),
        ("self signed certificate in chain", None, "not trusted"),
        ("does not support SSL", None, "protocol level"),
        ("connect timed out", Some("ETIMEDOUT"), "no answer from"),
        ("socket hang up", Some("ECONNRESET"), "was closed"),
        ("", None, "gave no reason"),
    ] {
        let mut e = DbError::message(msg);
        e.code = code.map(str::to_string);
        let desc = describe_connection_error(&e, &pg_settings, 1000);
        assert!(desc.contains(expected), "{expected} vs {desc}");
    }
    pg_settings.tls = DatabaseTlsMode::Verify;
    assert!(describe_connection_error(
        &DbError::message("wrong version number"),
        &pg_settings,
        1000
    )
    .contains("does not speak TLS"));

    // 2. `DatabaseExecutor` default/Debug + CA validation (missing, dir, non-PEM, valid PEM)
    let def_exec = DatabaseExecutor::default();
    let _ = format!("{def_exec:?}");
    let tmp = tempfile::tempdir()?;
    let bad_pem = tmp.path().join("bad.pem");
    std::fs::write(&bad_pem, "not a certificate")?;
    let good_pem = tmp.path().join("good.pem");
    std::fs::write(
        &good_pem,
        "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n",
    )?;

    let ok_exec = DatabaseExecutor::with_drivers(Arc::new(ScriptedDrivers {
        mode: MockDriverMode::Ok,
    }))
    .with_settle(instant_sleep(), 0)
    .with_connect_timeout_ms(200)
    .with_posture_timeouts_ms(80, 120);

    for (ca_path, expected) in [
        (
            tmp.path().join("missing.pem").display().to_string(),
            "cannot be read",
        ),
        (tmp.path().display().to_string(), "not a PEM file"),
        (bad_pem.display().to_string(), "holds no PEM certificate"),
    ] {
        let ca_env = EnvSource::from_pairs([
            ("DATABASE_SYSTEM", "postgresql"),
            ("DATABASE_ENDPOINT", "db.internal:5432"),
            ("DATABASE_USERNAME", "reader"),
            ("DATABASE_PASSWORD", "p"),
            (DATABASE_TLS_INSECURE_ENV, "false"),
            (AI_DATABASE_CA_FILE_ENV, ca_path.as_str()),
        ]);
        let res = ok_exec.execute(&ca_env, &db_guarded("db ping")).await;
        assert!(!res.success);
        assert!(
            res.error.as_deref().unwrap_or_default().contains(expected),
            "{expected} vs {:?}",
            res.error
        );
        let probe = ok_exec.probe_posture(&ca_env).await;
        assert!(!probe.reachable);
    }

    // Valid PEM + successful execute & probe across PG, MySQL, Redis, Mongo
    for (sys, extra) in [
        ("postgresql", Some(good_pem.display().to_string())),
        ("mysql", None),
        ("redis", None),
        ("mongodb", None),
    ] {
        let mut pairs = vec![
            ("DATABASE_SYSTEM", sys.to_string()),
            ("DATABASE_ENDPOINT", "db.internal:5432".to_string()),
            ("DATABASE_SERVER_ADDRESS", "db.internal:5432".to_string()),
            ("DATABASE_USERNAME", "reader".to_string()),
            ("DATABASE_PASSWORD", "s3cr3t".to_string()),
        ];
        if let Some(ca) = extra {
            pairs.push((DATABASE_TLS_INSECURE_ENV, "false".to_string()));
            pairs.push((AI_DATABASE_CA_FILE_ENV, ca));
        } else {
            pairs.push((DATABASE_TLS_INSECURE_ENV, "true".to_string()));
        }
        let env = EnvSource::from_pairs(pairs.iter().map(|(k, v)| (*k, v.as_str())));
        let res = ok_exec.execute(&env, &db_guarded("db ping")).await;
        assert!(res.success, "{sys}: {res:?}");
        let probe = ok_exec.probe_posture(&env).await;
        assert!(probe.reachable, "{sys}: {probe:?}");
    }

    // Error & timeout modes for `run()` and `probe_posture()`
    for (mode, expect_run, expect_probe) in [
        (
            MockDriverMode::ConnectErr,
            "Could not connect",
            "Could not connect",
        ),
        (
            MockDriverMode::ConnectHang,
            "no answer from",
            "no answer from",
        ),
        (MockDriverMode::QueryErr, "answered", "did not answer"),
        (
            MockDriverMode::QueryHang,
            "Killed (timeout",
            "did not answer",
        ),
    ] {
        let exec = DatabaseExecutor::with_drivers(Arc::new(ScriptedDrivers { mode }))
            .with_connect_timeout_ms(40)
            .with_posture_timeouts_ms(40, 60);
        let mut g = db_guarded("db ping");
        g.timeout_in_ms = 60;
        let res = exec.execute(&pg_env, &g).await;
        assert!(!res.success);
        assert!(
            res.error
                .as_deref()
                .unwrap_or_default()
                .contains(expect_run),
            "{expect_run} vs {:?}",
            res.error
        );
        let probe = exec.probe_posture(&pg_env).await;
        assert!(!probe.reachable);
        assert!(
            probe
                .reach_error
                .as_deref()
                .unwrap_or_default()
                .contains(expect_probe),
            "{expect_probe} vs {:?}",
            probe.reach_error
        );
    }

    // `probe_posture` with bad config & `execute_database_command` wrapper
    let bad_env = EnvSource::from_pairs([("DATABASE_SYSTEM", "oracle")]);
    assert!(!ok_exec.probe_posture(&bad_env).await.reachable);
    let _ = execute_database_command(&bad_env, &db_guarded("db ping")).await;

    // 3. Raw BSON decoding of extended types + error paths (`bson.rs`)
    let mut elements = Vec::new();
    // 0x05 old binary subtype 0x02 (4-byte inner length + payload)
    elements.push(0x05);
    elements.extend_from_slice(b"ob\0");
    elements.extend_from_slice(&6i32.to_le_bytes());
    elements.push(0x02);
    elements.extend_from_slice(&2i32.to_le_bytes());
    elements.extend_from_slice(b"hi");
    // 0x09 negative date (pre-1970 -> $numberLong)
    elements.push(0x09);
    elements.extend_from_slice(b"dt\0");
    elements.extend_from_slice(&(-5000i64).to_le_bytes());
    // 0x0B regex (unsorted options -> sorted)
    elements.push(0x0B);
    elements.extend_from_slice(b"rx\0");
    elements.extend_from_slice(b"^a$\0mi\0");
    // 0x0C DBPointer
    elements.push(0x0C);
    elements.extend_from_slice(b"dp\0");
    elements.extend_from_slice(&4i32.to_le_bytes());
    elements.extend_from_slice(b"a.b\0");
    elements.extend_from_slice(&[0x11; 12]);
    // 0x0D JS code
    elements.push(0x0D);
    elements.extend_from_slice(b"cd\0");
    elements.extend_from_slice(&3i32.to_le_bytes());
    elements.extend_from_slice(b"x;\0");
    // 0x0F JS code with scope
    let empty_doc = [5, 0, 0, 0, 0];
    let code_scope_len = 4 + 4 + 3 + empty_doc.len();
    elements.push(0x0F);
    elements.extend_from_slice(b"cs\0");
    elements.extend_from_slice(&(code_scope_len as i32).to_le_bytes());
    elements.extend_from_slice(&3i32.to_le_bytes());
    elements.extend_from_slice(b"y;\0");
    elements.extend_from_slice(&empty_doc);
    // 0x13 Decimal128
    elements.push(0x13);
    elements.extend_from_slice(b"dc\0");
    let mut dec = [0u8; 16];
    dec[0] = 123;
    dec[14] = 0x38; // biased_exp = 6176 - 2 -> small decimal
    elements.extend_from_slice(&dec);
    // 0xFF MinKey & 0x7F MaxKey
    elements.push(0xFF);
    elements.extend_from_slice(b"mn\0");
    elements.push(0x7F);
    elements.extend_from_slice(b"mx\0");
    elements.push(0); // terminator
    let mut raw_doc = ((elements.len() + 4) as i32).to_le_bytes().to_vec();
    raw_doc.extend_from_slice(&elements);
    let (decoded, used) = decode_document(&raw_doc)?;
    assert_eq!(used, raw_doc.len());
    assert!(
        decoded.has("rx")
            && decoded.has("dp")
            && decoded.has("cs")
            && decoded.has("mn")
            && decoded.has("mx")
    );

    // Decimal128 special values (Inf, -Inf, NaN, scientific, sub-1 radix)
    let mut inf = [0u8; 16];
    inf[15] = 0x78;
    assert_eq!(decimal128_text(&inf), "Infinity");
    inf[15] = 0xF8;
    assert_eq!(decimal128_text(&inf), "-Infinity");
    let mut nan = [0u8; 16];
    nan[15] = 0x7C;
    assert_eq!(decimal128_text(&nan), "NaN");
    let mut non_canon = [0u8; 16];
    non_canon[15] = 0x60;
    assert!(!decimal128_text(&non_canon).is_empty());
    let mut sci = [0u8; 16];
    sci[0] = 5;
    sci[14] = 0x50;
    sci[15] = 0x30;
    assert!(decimal128_text(&sci).contains('E'));

    // Invalid BSON type / zero-len string / mismatched doc length
    assert!(decode_document(&[9, 0, 0, 0, 0x55, b'a', 0, 0, 0]).is_err());
    assert!(decode_document(&[12, 0, 0, 0, 0x02, b'a', 0, 0, 0, 0, 0, 0]).is_err());
    assert!(decode_document(&[6, 0, 0, 0, 0, 0]).is_err());

    // 4. Mock TCP Mongo wire server: `hello` -> code 59 -> `isMaster` (replica set) -> `run_command`
    let m_listener = TcpListener::bind("127.0.0.1:0").await?;
    let m_port = m_listener.local_addr()?.port();
    let m_task = tokio::spawn(async move {
        if let Ok((mut sock, _)) = m_listener.accept().await {
            for step in 0..3 {
                let mut hdr = [0u8; 16];
                if sock.read_exact(&mut hdr).await.is_err() {
                    break;
                }
                let len = i32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as usize;
                let req_id = i32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
                let mut body = vec![0u8; len.saturating_sub(16)];
                if sock.read_exact(&mut body).await.is_err() {
                    break;
                }
                let reply_doc = match step {
                    0 => doc(vec![
                        ("ok", Bson::Double(0.0)),
                        ("code", Bson::Int32(59)),
                        ("errmsg", Bson::Str("no such cmd: hello".to_string())),
                    ]),
                    1 => doc(vec![
                        ("ok", Bson::Double(1.0)),
                        ("setName", Bson::Str("rs0".to_string())),
                    ]),
                    _ => doc(vec![("ok", Bson::Double(1.0)), ("ping", Bson::Int32(1))]),
                };
                let mut msg = encode_op_msg(req_id + 100, &reply_doc);
                // Put responseTo = req_id at bytes 8..12
                msg[8..12].copy_from_slice(&req_id.to_le_bytes());
                let _ = sock.write_all(&msg).await;
            }
        }
    });
    let mut mc = MongoWireConnection::connect(&DatabaseConnectOptions {
        host: "127.0.0.1".to_string(),
        port: m_port,
        username: String::new(),
        password: String::new(),
        database: "admin".to_string(),
        tls: DatabaseTlsOptions {
            mode: DatabaseTlsMode::Off,
            ca: None,
        },
        connect_timeout: Duration::from_secs(2),
        application_name: "ou-agent".to_string(),
    })
    .await?;
    let ping_res = mc
        .run_command("admin", &obj(&[("ping", Val::Num(1.0))]))
        .await?;
    assert_eq!(ping_res.at("ok"), Val::Num(1.0));
    m_task.abort();

    // 5. Redis diagnostics (`sessions`, `connections` fallback + CONFIG err, `slowlog`, `replication`, `version`, `settings`)
    let redis_env = EnvSource::from_pairs([
        ("DATABASE_SYSTEM", "redis"),
        ("DATABASE_ENDPOINT", "127.0.0.1:6379"),
        ("ONEUPTIME_AI_DATABASE_TLS_INSECURE", "true"),
    ]);
    let redis_settings = resolve_database_settings(&redis_env)?;
    for cmd_str in [
        "db ping",
        "db version",
        "db sessions --limit 5",
        "db replication",
        "db connections",
        "db slowlog --limit 5",
        "db settings maxmemory",
        "db memory",
        "db database-sizes",
    ] {
        let words: Vec<String> = cmd_str.split_whitespace().map(str::to_string).collect();
        let parsed = parse_database_command(&words)?;
        let run = DiagnosticRun {
            command: &parsed,
            settings: &redis_settings,
            statement_timeout_ms: 2_000,
            lock_timeout_ms: 1_000,
            settle_ms: 0,
            sleep: instant_sleep(),
        };
        let mut conn = MockRedis::new(|cmd, args| {
            match cmd {
            "PING" => Ok(s("PONG")),
            "INFO" => Ok(s(
                "# Server\r\nredis_version:7.2.4\r\n# Clients\r\nconnected_clients:3\r\n# Replication\r\nrole:master\r\n# Memory\r\nused_memory:1024\r\n# Keyspace\r\ndb0:keys=10,expires=1,avg_ttl=0\r\n",
            )),
            "CLIENT" if args.first().map(String::as_str) == Some("ID") => Ok(Val::Num(1.0)),
            "CLIENT" => Ok(s("id=1 addr=127.0.0.1:1 db=0 user=default idle=0\nid=2 addr=127.0.0.1:2 db=0 user=app idle=5\nid=3 addr=127.0.0.1:3 db=0 user=app idle=1\n")),
            "CONFIG" if args.get(1).map(String::as_str) == Some("maxclients") => {
                Err(DbError::message("NOPERM"))
            }
            "CONFIG" => Ok(Val::Arr(vec![s("maxmemory"), s("0")])),
            "SLOWLOG" => Ok(Val::Arr(vec![Val::Arr(vec![
                Val::Num(1.0),
                Val::Num(1_700_000_000.0),
                Val::Num(2500.0),
                Val::Arr(vec![s("SET"), s("k"), s("secret")]),
            ])])),
            "MEMORY" => Ok(Val::Arr(vec![
                s("peak.allocated"),
                Val::Num(4096.0),
                s("db.0"),
                Val::Arr(vec![s("overhead"), Val::Num(128.0)]),
            ])),
            _ => Ok(Val::Null),
        }
        });
        let outcome = run_redis_diagnostic(&mut conn, &run).await?;
        assert!(
            !matches!(outcome, DiagnosticOutcome::NotRun(_)),
            "{cmd_str}: {outcome:?}"
        );
    }

    // 6. Value helpers (`Obj` integer key ordering, `Val::is_truthy`, `js_string`, `js_number_text`)
    let mut ordered = Obj::new();
    ordered.insert("b", s("two"));
    ordered.insert("10", Val::Num(10.0));
    ordered.insert("2", Val::Num(2.0));
    ordered.insert("0", Val::Num(0.0));
    ordered.insert("2", Val::Num(22.0));
    assert_eq!(ordered.entries()[0].0, "0");
    assert_eq!(ordered.entries()[1].0, "2");
    assert_eq!(ordered.entries()[2].0, "10");
    assert!(!ordered.is_empty() && ordered.len() == 4);
    assert!(!Val::Null.is_truthy());
    assert!(Val::Bool(true).is_truthy());
    assert!(!Val::Num(0.0).is_truthy() && Val::Num(1.0).is_truthy());
    assert!(!s("").is_truthy() && s("x").is_truthy());
    assert!(Val::Arr(vec![]).is_truthy());
    assert_eq!(Val::Null.js_string(), "null");
    assert_eq!(Val::Arr(vec![Val::Null, s("a")]).js_string(), ",a");
    assert_eq!(Val::Obj(Obj::new()).js_string(), "[object Object]");
    assert_eq!(js_number_text(f64::NAN), "NaN");
    assert_eq!(js_number_text(f64::INFINITY), "Infinity");
    assert_eq!(js_number_text(f64::NEG_INFINITY), "-Infinity");

    // 7. NativeDrivers.connect_mysql connection refused + Mongo wire wrong-opcode & responseTo skip
    let mysql_refused = NativeDrivers
        .connect_mysql(&DatabaseConnectOptions {
            host: "127.0.0.1".to_string(),
            port: 1,
            username: "u".to_string(),
            password: "p".to_string(),
            database: String::new(),
            tls: DatabaseTlsOptions {
                mode: DatabaseTlsMode::Off,
                ca: None,
            },
            connect_timeout: Duration::from_millis(200),
            application_name: "ou-agent".to_string(),
        })
        .await;
    assert!(mysql_refused.is_err());

    let m2_listener = TcpListener::bind("127.0.0.1:0").await?;
    let m2_port = m2_listener.local_addr()?.port();
    let m2_task = tokio::spawn(async move {
        if let Ok((mut sock, _)) = m2_listener.accept().await {
            let mut hdr = [0u8; 16];
            if sock.read_exact(&mut hdr).await.is_ok() {
                let len = i32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as usize;
                let req_id = i32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
                let mut body = vec![0u8; len.saturating_sub(16)];
                let _ = sock.read_exact(&mut body).await;
                // First send a stray message with wrong responseTo, then wrong opcode 1
                let mut stray = encode_op_msg(99, &doc(vec![("ok", Bson::Double(1.0))]));
                stray[8..12].copy_from_slice(&(req_id + 55).to_le_bytes());
                let _ = sock.write_all(&stray).await;
                let mut bad_op = encode_op_msg(100, &doc(vec![("ok", Bson::Double(1.0))]));
                bad_op[8..12].copy_from_slice(&req_id.to_le_bytes());
                bad_op[12..16].copy_from_slice(&1i32.to_le_bytes());
                let _ = sock.write_all(&bad_op).await;
            }
        }
    });
    let bad_op_err = MongoWireConnection::connect(&DatabaseConnectOptions {
        host: "127.0.0.1".to_string(),
        port: m2_port,
        username: String::new(),
        password: String::new(),
        database: "admin".to_string(),
        tls: DatabaseTlsOptions {
            mode: DatabaseTlsMode::Off,
            ca: None,
        },
        connect_timeout: Duration::from_secs(2),
        application_name: "ou-agent".to_string(),
    })
    .await
    .err()
    .ok_or("expected bad opcode err")?;
    assert!(bad_op_err.message.contains("not OP_MSG"));
    m2_task.abort();

    Ok(())
}
