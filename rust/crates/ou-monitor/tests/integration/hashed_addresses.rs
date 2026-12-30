//! Monitors that look for an IP address, in a project whose scrub rules hash addresses (#17343):
//! its logs, spans and exceptions hold a token where the address was.

use crate::anomalies::Project;
use crate::checks_at_once::clickhouse_that_notes;
use crate::complete_monitoring::{
    build_evaluator_and_store, seed_monitor, seed_project_fixture, single_criteria_steps,
};
use crate::exceptions::{keep, State};
use chrono::{Duration as ChronoDuration, Utc};
use data_encoding::HEXLOWER;
use ou_cache::LocalCacheBackend;
use ou_db_pg::testing::fresh_pool;
use ou_monitor::criteria_types::monitor_type;
use ou_monitor::monitor_keys::KeySecrets;
use ou_monitor::telemetry_monitor::TelemetryMonitorEvaluator;
use ou_telemetry::scrub_hash_token;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::error::Error;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn Error + Send + Sync>>;

const SECRET: &str = "the secret of this server";
const SECRET_BEFORE: &str = "the secret before it";
const ADDRESS: &str = "203.0.113.7";
const ANOTHER_ADDRESS: &str = "198.51.100.9";

/// How many records hold an address in each of the ways they can: the number of those that a
/// check counts says which they are.
const HASHED: u64 = 1;
const SENT_BEFORE_THE_RULE: u64 = 2;
const HASHED_UNDER_THE_SECRET_BEFORE: u64 = 4;
const OF_ANOTHER_ADDRESS: u64 = 8;
const OF_THE_ADDRESS: u64 = HASHED + SENT_BEFORE_THE_RULE + HASHED_UNDER_THE_SECRET_BEFORE;

fn token(secret: &str, project: &Uuid, address: &str) -> String {
    scrub_hash_token(secret, &project.to_string(), address)
}

fn secrets() -> KeySecrets {
    KeySecrets::new(SECRET, Some(SECRET_BEFORE.to_string()))
}

/// A rule that hashes the addresses in what a project sends.
async fn add_rule(pool: &PgPool, table: &str, project: Uuid, is_enabled: bool) -> TestResult {
    let statement = format!(
        r#"INSERT INTO "{table}" ("_id", "version", "projectId", "name", "patternType",
               "scrubAction", "fieldsToScrub", "isEnabled", "sortOrder")
           VALUES ($1, 1, $2, 'Addresses', 'ipAddress', 'hash', 'both', $3, 1)"#
    );
    sqlx::query(sqlx::AssertSqlSafe(statement))
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(is_enabled)
        .execute(pool)
        .await?;
    Ok(())
}

/// A project with a rule for its logs, and one for its spans that was switched off again: what it
/// hashed stays hashed. A service sent logs, spans and exceptions with both addresses.
async fn project_that_hashes() -> TestResult<Option<(Project, Uuid)>> {
    let Some(mut project) = Project::open().await? else {
        return Ok(None);
    };
    let evaluator = project.telemetry.evaluator().clone();
    project.telemetry = TelemetryMonitorEvaluator::new(
        project.pool.clone(),
        project.clickhouse.clone(),
        evaluator.with_secret_values_hidden(secrets()),
    );
    let id = project.seeded.project_id;
    add_rule(&project.pool, "LogScrubRule", id, true).await?;
    add_rule(&project.pool, "TraceScrubRule", id, false).await?;

    let (service, at) = (Uuid::new_v4(), project.now - ChronoDuration::seconds(90));
    let is_new = State {
        is_new: true,
        ..State::default()
    };
    let (mut logs, mut spans, mut exceptions) = (vec![], vec![], vec![]);
    for (records, address) in [
        (HASHED, token(SECRET, &id, ADDRESS)),
        (SENT_BEFORE_THE_RULE, ADDRESS.to_string()),
        (
            HASHED_UNDER_THE_SECRET_BEFORE,
            token(SECRET_BEFORE, &id, ADDRESS),
        ),
        (OF_ANOTHER_ADDRESS, token(SECRET, &id, ANOTHER_ADDRESS)),
    ] {
        let text = format!("refused a login of ip:{address}");
        let attributes = json!({ "client.address": address });
        let log = json!({ "body": text, "severityText": "Error", "attributes": attributes });
        let span = json!({
            "endTime": at.format("%Y-%m-%d %H:%M:%S%.9f").to_string(),
            "traceId": "t", "spanId": "s", "name": text, "statusCode": 1, "attributes": attributes,
        });
        for number in 0..records {
            logs.push(project.row(service, "time", at, log.clone()));
            spans.push(project.row(service, "startTime", at, span.clone()));
            let fingerprint = format!("{address} {number}");
            let kept = keep(&project, (service, &fingerprint), is_new, None).await?;
            sqlx::query(r#"UPDATE "TelemetryException" SET "message" = $2 WHERE "_id" = $1"#)
                .bind(kept)
                .bind(&text)
                .execute(&project.pool)
                .await?;
            let exception = json!({
                "fingerprint": fingerprint, "exceptionType": "LoginError", "message": text,
            });
            exceptions.push(project.row(service, "time", at, exception));
        }
    }
    project.insert("LogItemV3", &logs).await?;
    project.insert("SpanItemV3", &spans).await?;
    project.insert("ExceptionItemV3", &exceptions).await?;
    Ok(Some((project, service)))
}

/// The check of a new monitor on the last five minutes of a service.
async fn check_of(
    project: &Project,
    service: Uuid,
    monitor_type: &str,
    mut filters: Value,
) -> TestResult<Value> {
    let (step, lookback, check_on) = match monitor_type {
        monitor_type::LOGS => ("logMonitor", "lastXSecondsOfLogs", "Log Count"),
        monitor_type::TRACES => ("traceMonitor", "lastXSecondsOfSpans", "Span Count"),
        _ => (
            "exceptionMonitor",
            "lastXSecondsOfExceptions",
            "New Exceptions",
        ),
    };
    filters["telemetryServiceIds"] = json!([service]);
    filters[lookback] = json!(300);
    let any = json!({ "checkOn": check_on, "filterType": "Greater Than", "value": 0 });
    let monitor = project.monitor(monitor_type, (step, filters), any).await?;
    project.judge(monitor, project.now).await?;
    project.log_of_check(monitor, project.now).await
}

/// The Logs page found such a line, and the monitor on the same address counted none: it never
/// alerted, and what it had open resolved.
#[tokio::test]
async fn an_address_is_found_in_the_records_in_which_a_rule_hashed_it() -> TestResult {
    let Some((project, service)) = project_that_hashes().await? else {
        return Ok(());
    };
    let is = |operator: &str, value: Value| json!({ "_type": operator, "value": value });
    for (filter, expected) in [
        (json!(ADDRESS), OF_THE_ADDRESS),
        (is("EqualTo", json!(ADDRESS)), OF_THE_ADDRESS),
        (is("NotEqual", json!(ADDRESS)), OF_ANOTHER_ADDRESS),
        (is("Includes", json!(["x", ADDRESS])), OF_THE_ADDRESS),
        (
            is("IncludesNone", json!(["x", ADDRESS])),
            OF_ANOTHER_ADDRESS,
        ),
        (is("Search", json!(ADDRESS)), OF_THE_ADDRESS),
        (is("NotContains", json!(ADDRESS)), OF_ANOTHER_ADDRESS),
        (is("StartsWith", json!(ADDRESS)), OF_THE_ADDRESS),
        (is("EndsWith", json!(ADDRESS)), OF_THE_ADDRESS),
        (
            is("Wildcard", json!(["x*", "*203.0.113.7"])),
            OF_THE_ADDRESS,
        ),
        (
            is("NotWildcard", json!(["x*", "*203.0.113.7"])),
            OF_ANOTHER_ADDRESS,
        ),
        (json!(ANOTHER_ADDRESS), OF_ANOTHER_ADDRESS),
        // A part of an address is none, and nobody knows its token.
        (is("StartsWith", json!("203.0.113")), SENT_BEFORE_THE_RULE),
    ] {
        for (monitor_type, number) in [
            (monitor_type::LOGS, "logCount"),
            (monitor_type::TRACES, "spanCount"),
        ] {
            let filters = json!({ "attributes": { "client.address": filter } });
            let check = check_of(&project, service, monitor_type, filters).await?;
            assert_eq!(check[number], expected, "{monitor_type}: {filter}");
        }
    }

    for (text, expected) in [
        ("a login of IP:203.0.113.7", OF_THE_ADDRESS),
        (ANOTHER_ADDRESS, OF_ANOTHER_ADDRESS),
        ("a login", OF_THE_ADDRESS + OF_ANOTHER_ADDRESS),
    ] {
        for (monitor_type, field, numbers) in [
            (monitor_type::LOGS, "body", vec!["logCount"]),
            (monitor_type::TRACES, "spanName", vec!["spanCount"]),
            // Those that happened are counted in ClickHouse, the new ones in PostgreSQL.
            (
                monitor_type::EXCEPTIONS,
                "message",
                vec!["exceptionCount", "newExceptionCount"],
            ),
        ] {
            let check = check_of(&project, service, monitor_type, json!({ field: text })).await?;
            for number in numbers {
                assert_eq!(check[number], expected, "{number} of \"{text}\"");
            }
        }
    }
    Ok(())
}

/// The log line with the address closes the group of its device, and an incident says which
/// exceptions it is about.
#[tokio::test]
async fn a_hashed_address_resolves_a_group_and_is_named_in_an_incident() -> TestResult {
    let Some((project, service)) = project_that_hashes().await? else {
        return Ok(());
    };
    let id = project.seeded.project_id;
    let switch = Uuid::new_v4();
    let logs = [(90, "Error", ANOTHER_ADDRESS), (60, "Information", ADDRESS)].map(
        |(seconds, severity, address)| {
            let at = project.now - ChronoDuration::seconds(seconds);
            let attributes = json!({
                "device": "switch-1", "client.address": token(SECRET, &id, address),
            });
            let log = json!({ "body": "port", "severityText": severity, "attributes": attributes });
            project.row(switch, "time", at, log)
        },
    );
    project.insert("LogItemV3", &logs).await?;
    for (resolves, still_open) in [(ADDRESS, 0), ("192.0.2.1", 1)] {
        let filters = json!({
            "severityTexts": ["Error"], "groupByAttributes": ["device"],
            "resolvedByAttributes": { "client.address": resolves },
        });
        let check = check_of(&project, switch, monitor_type::LOGS, filters).await?;
        assert_eq!(check["logCount"], still_open, "resolved by {resolves}");
    }

    let any = json!([{ "checkOn": "Exception Count", "filterType": "Greater Than", "value": 0 }]);
    let filters = json!({
        "telemetryServiceIds": [service], "lastXSecondsOfExceptions": 300,
        "message": ANOTHER_ADDRESS,
    });
    let asked = Some(("exceptionMonitor", filters));
    let mut steps = single_criteria_steps("step", "logins", &project.seeded, any, asked);
    let title = steps
        .pointer_mut("/value/monitorStepsInstanceArray/0/value/monitorCriteria/value/monitorCriteriaInstanceArray/0/value/incidents/0/title")
        .ok_or("the title of the incident")?;
    *title = json!("{{exceptions[0].message}}");
    let monitor = project
        .monitor_with_steps(monitor_type::EXCEPTIONS, steps)
        .await?;
    let opened = project.judge(monitor, project.now).await?;
    let title: String =
        sqlx::query_scalar(r#"SELECT "title" FROM "Incident" WHERE "_id" = ANY($1)"#)
            .bind(&opened.incidents_opened)
            .fetch_one(&project.pool)
            .await?;
    let named = token(SECRET, &id, ANOTHER_ADDRESS);
    assert_eq!(title, format!("refused a login of ip:{named}"));
    Ok(())
}

/// ClickHouse keeps the statements it ran: none of them may say which token an address has. A
/// project without a rule is asked what it always was, and its rules are not read for each check.
#[tokio::test]
async fn no_statement_tells_which_token_an_address_has() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let seeded = seed_project_fixture(&pool).await?;
    let (clickhouse, sent) =
        clickhouse_that_notes(Duration::from_millis(50), "200 OK", "{\"cnt\":\"0\"}\n").await?;
    let clickhouse = clickhouse.writing_behind();
    let lock = Arc::new(LocalCacheBackend::new(100));
    let (_, store) = build_evaluator_and_store(&pool, lock)?;
    let asked = json!({
        "body": ADDRESS, "attributes": { "client.address": ADDRESS }, "lastXSecondsOfLogs": 300,
    });
    let any = json!([{ "checkOn": "Log Count", "filterType": "Greater Than", "value": 0 }]);
    let steps = single_criteria_steps("step", "logins", &seeded, any, Some(("logMonitor", asked)));
    let kind = monitor_type::LOGS;
    let monitor = seed_monitor(&pool, &store, &seeded, kind, steps, None, true).await?;

    // One that has read no rules yet.
    let started = || -> TestResult<TelemetryMonitorEvaluator> {
        let lock = Arc::new(LocalCacheBackend::new(100));
        let (evaluator, _) = build_evaluator_and_store(&pool, lock)?;
        let evaluator = evaluator
            .with_clickhouse(clickhouse.clone())
            .with_secret_values_hidden(secrets());
        let (pool, clickhouse) = (pool.clone(), clickhouse.clone());
        Ok(TelemetryMonitorEvaluator::new(pool, clickhouse, evaluator))
    };
    let statement_of_check = async |server: &TelemetryMonitorEvaluator| -> TestResult<String> {
        sent.lock().clear();
        server.evaluate_monitor(monitor, Utc::now()).await?;
        let counts = sent
            .lock()
            .iter()
            .find(|one| one.contains("FROM LogItemV3"))
            .cloned();
        counts.ok_or_else(|| "the logs were not counted".into())
    };

    let as_always = "positionCaseInsensitiveUTF8(ifNull(body, ''), '203.0.113.7') > 0 \
                     AND (indexHint(hasAny(mapValues(attributes), ['203.0.113.7'])) \
                     AND if(mapContains(attributes, 'client.address'), \
                     attributes['client.address'], attributes['resource.client.address']) \
                     = '203.0.113.7')";
    let token = token(SECRET, &seeded.project_id, ADDRESS);
    let server = started()?;
    assert!(statement_of_check(&server).await?.contains(as_always));
    add_rule(&pool, "LogScrubRule", seeded.project_id, true).await?;
    assert!(statement_of_check(&server).await?.contains(as_always));

    let after_a_minute = statement_of_check(&started()?).await?;
    for text in [ADDRESS, &token] {
        assert!(!after_a_minute.contains(text), "{after_a_minute}");
        let written = HEXLOWER.encode(text.as_bytes());
        let times = after_a_minute.matches(&written).count();
        assert_eq!(
            times, 3,
            "in the body, in the attribute and for its index: {after_a_minute}"
        );
    }
    Ok(())
}
