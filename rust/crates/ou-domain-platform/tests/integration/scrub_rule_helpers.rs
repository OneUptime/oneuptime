//! What the scrub rule lists ask of the server (`POST /api/telemetry/scrub-rule-value-counts`,
//! `scrub-rules-hiding-addresses` and `scrub-rule-hash-instead`), through the router over a
//! PostgreSQL and a ClickHouse database of the test's own: what the ingest counted, which rules
//! hide an address Security Events reads, and the switch to Hash, for whoever may and no one else.
use crate::common;
use crate::common::{
    api_key_headers, member_headers, outsider_headers, send_json, user_headers, HttpResponse,
    TestResult,
};
use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::{DateTime, Duration, Utc};
use ou_db_ch::statement::format_clickhouse_datetime;
use ou_db_ch::ClickHouseConfig;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryHealthProbe, InMemoryOAuthProvider, PlatformConfig,
    PlatformDomainState, PlatformStore,
};
use ou_domain_platform::testing::TwinStore;
use ou_testkit::TestClickHouseDatabase;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

const COUNTS: &str = "/api/telemetry/scrub-rule-value-counts";
const HIDING: &str = "/api/telemetry/scrub-rules-hiding-addresses";
const HASH_INSTEAD: &str = "/api/telemetry/scrub-rule-hash-instead";

const NOT_A_MEMBER: &str = "You are not authorized to access this project's data.";

/// The platform's router over `pool`, counting from `clickhouse` when there is one.
fn platform_over(
    pool: &PgPool,
    clickhouse: Option<&TestClickHouseDatabase>,
) -> (Router, Arc<TwinStore>) {
    let mut config = PlatformConfig::default();
    if let Some(db) = clickhouse {
        let mut ch = ClickHouseConfig::new(db.server().base_url.clone());
        ch.database = db.database().to_string();
        ch.username = db.server().username.clone();
        ch.password = db.server().password.clone();
        config = config.with_clickhouse(ch);
    }
    let store = TwinStore::over(pool.clone(), &config);
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let state = PlatformDomainState::with_components(
        config,
        Arc::clone(&store) as Arc<dyn PlatformStore>,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
        Arc::new(InMemoryHealthProbe::default()),
    )
    .with_hooked_service(Arc::new(service));
    (common::router(Arc::new(state)), store)
}

async fn post(
    router: &Router,
    uri: &str,
    headers: &[(&str, &str)],
    body: Value,
) -> TestResult<(StatusCode, Value)> {
    let response: HttpResponse = send_json(router, Method::POST, uri, headers, &body).await?;
    Ok((response.status, response.json()?))
}

fn thrown(status: StatusCode, message: &str) -> (StatusCode, Value) {
    (status, json!({ "error": message }))
}

/// A rule of the project, with `fields` beside its name and order.
async fn seed_rule(
    store: &TwinStore,
    table: &str,
    project: &str,
    name: &str,
    fields: Value,
) -> TestResult<String> {
    let id = Uuid::new_v4().to_string();
    let mut row = json!({
        "_id": id, "projectId": project, "name": name, "sortOrder": 1, "isEnabled": true,
        "patternType": "ipAddress", "scrubAction": "redact",
        "fieldsToScrub": if table == "LogScrubRule" { "both" } else { "all" },
    });
    for (column, value) in fields.as_object().into_iter().flatten() {
        row[column] = value.clone();
    }
    store.seed_row(table, row).await?;
    Ok(id)
}

#[tokio::test]
async fn a_rules_count_is_what_the_ingest_counted_in_the_last_week() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (ch_db, ch) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let (router, store) = platform_over(&pool, Some(&ch_db));
    let project = Uuid::new_v4().to_string();
    let other_project = Uuid::new_v4().to_string();
    let service = Uuid::new_v4().to_string();
    store
        .seed_row(
            "Service",
            json!({ "_id": service, "projectId": project, "name": "checkout" }),
        )
        .await?;
    let rule = seed_rule(&store, "LogScrubRule", &project, "Addresses", json!({})).await?;
    let quiet = seed_rule(&store, "LogScrubRule", &project, "Quiet", json!({})).await?;

    let now = Utc::now();
    let last = DateTime::from_timestamp(now.timestamp() - 3_600, 0).ok_or("last")?;
    let counted = |project: &str, service: &str, version: &str, count: u64, at: DateTime<Utc>| {
        json!({
            "projectId": project, "scrubRuleId": rule, "signal": "log", "serviceId": service,
            "serviceVersion": version, "hour": format_clickhouse_datetime(at),
            "valueCount": count, "lastChangedAt": format_clickhouse_datetime(at),
        })
    };
    let rows = [
        counted(&project, &service, "1.2", 4, last - Duration::days(2)),
        counted(&project, &service, "1.2", 3, last - Duration::days(1)),
        counted(&project, "", "", 20, last),
        // Before the week, and another project's.
        counted(&project, &service, "1.1", 900, now - Duration::days(9)),
        counted(&other_project, &service, "1.2", 900, last),
    ];
    let written: Vec<String> = rows.iter().map(Value::to_string).collect();
    ch.insert_json_each_row_bytes("ScrubRuleValueCountV1Local", written.join("\n").as_bytes())
        .await?;

    let owner = Uuid::new_v4().to_string();
    let owner = user_headers(&owner, &project);
    let request = json!({ "signal": "log", "scrubRuleIds": [rule, quiet, "not an id"] });
    let (status, answer) = post(&router, COUNTS, &owner, request.clone()).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["isChecked"], json!(true));
    assert_eq!(answer["days"], json!(7));
    let iso = |at: DateTime<Utc>| at.format("%Y-%m-%dT%H:%M:%S.000Z").to_string();
    assert_eq!(
        answer["rules"],
        json!([{
            "scrubRuleId": rule,
            "valueCount": 27,
            "lastChangedAt": iso(last),
            "services": [
                { "serviceId": "", "serviceName": "", "serviceVersion": "", "valueCount": 20, "lastChangedAt": iso(last) },
                { "serviceId": service, "serviceName": "checkout", "serviceVersion": "1.2", "valueCount": 7, "lastChangedAt": iso(last - Duration::days(1)) },
            ],
        }])
    );

    // Who reads the rules and not the services sees the counts without a name.
    let reader = Uuid::new_v4().to_string();
    let reader = member_headers(&reader, &project, "ReadProjectLogScrubRule");
    let (_, answer) = post(&router, COUNTS, &reader, request.clone()).await?;
    assert_eq!(answer["rules"][0]["services"][1]["serviceName"], json!(""));
    assert_eq!(answer["rules"][0]["valueCount"], json!(27));

    // No rule asked about.
    let none = json!({ "signal": "log", "scrubRuleIds": [] });
    assert_eq!(
        post(&router, COUNTS, &owner, none).await?.1["rules"],
        json!([])
    );
    Ok(())
}

/// A rule that was only for a service that is deleted now is answered with the name the service's
/// telemetry comes under, whether or not its counts can be read (#20395).
#[tokio::test]
async fn a_rule_of_a_deleted_service_is_answered_with_the_services_name() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (router, store) = platform_over(&pool, None);
    let [project, other_project] = [(); 2].map(|()| Uuid::new_v4().to_string());
    let mut services = Vec::new();
    for (project, name) in [
        (&project, "checkout"),
        (&project, "web"),
        (&other_project, "checkout"),
    ] {
        let service = Uuid::new_v4().to_string();
        let row = json!({
            "_id": service, "projectId": project, "name": name, "telemetryServiceName": name,
        });
        store.seed_row("Service", row).await?;
        services.push(service);
    }
    let mut rules = Vec::new();
    for (table, project, of) in [
        ("LogScrubRule", &project, json!(services[0])),
        ("LogScrubRule", &project, json!(services[1])),
        ("LogScrubRule", &project, Value::Null),
        ("LogScrubRule", &other_project, json!(services[2])),
        ("TraceScrubRule", &project, json!(services[0])),
    ] {
        let of = json!({ "serviceId": of });
        rules.push(seed_rule(&store, table, project, "Emails", of).await?);
    }
    for gone in [&services[0], &services[2]] {
        sqlx::query(r#"DELETE FROM "Service" WHERE "_id" = $1::uuid"#)
            .bind(gone)
            .execute(&pool)
            .await?;
    }

    let owner = Uuid::new_v4().to_string();
    let owner = user_headers(&owner, &project);
    for (signal, rule) in [("log", &rules[0]), ("trace", &rules[4])] {
        let request = json!({ "signal": signal, "scrubRuleIds": rules });
        let (status, answer) = post(&router, COUNTS, &owner, request).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(
            answer["rulesOfDeletedServices"],
            json!([{ "scrubRuleId": rule, "serviceName": "checkout" }]),
            "{signal}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn counts_are_for_who_may_read_that_kind_of_rule() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (router, _store) = platform_over(&pool, None);
    let project = Uuid::new_v4().to_string();
    let request = |signal: &str| json!({ "signal": signal, "scrubRuleIds": [Uuid::new_v4()] });
    let user = Uuid::new_v4().to_string();
    let reader = member_headers(&user, &project, "ReadProjectLogScrubRule");
    assert_eq!(
        post(&router, COUNTS, &reader, request("trace")).await?,
        thrown(
            StatusCode::UNPROCESSABLE_ENTITY,
            "You do not have permission to read trace scrub rules, so OneUptime does not say how many values they changed."
        )
    );
    assert_eq!(
        post(&router, COUNTS, &reader, request("metric")).await?,
        thrown(
            StatusCode::BAD_REQUEST,
            "Say which scrub rules to count: signal \"log\" or \"trace\", and their ids."
        )
    );
    // A server that cannot read its counts says so, rather than that nothing changed.
    let (status, answer) = post(&router, COUNTS, &reader, request("log")).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        (&answer["isChecked"], &answer["rules"]),
        (&json!(false), &json!([]))
    );
    for uri in [COUNTS, HIDING, HASH_INSTEAD] {
        let stranger = Uuid::new_v4().to_string();
        let stranger = outsider_headers(&stranger, &project);
        assert_eq!(
            post(&router, uri, &stranger, request("log")).await?,
            thrown(StatusCode::UNPROCESSABLE_ENTITY, NOT_A_MEMBER),
            "{uri}"
        );
        // A person asks, not the project's key.
        let key = api_key_headers(&project);
        let (status, _) = post(&router, uri, &key, request("log")).await?;
        assert!(status.is_client_error(), "{uri}: {status}");
        let (status, _) = post(&router, uri, &[], request("log")).await?;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{uri}");
    }
    Ok(())
}

/// The rules that keep Security Events from naming an address, of the records it reads.
#[tokio::test]
async fn the_rules_that_hide_addresses_are_those_of_records_security_events_reads() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (router, store) = platform_over(&pool, None);
    let project = Uuid::new_v4().to_string();
    let service = Uuid::new_v4().to_string();
    // A rule of one service names a service of the project.
    store
        .seed_row(
            "Service",
            json!({ "_id": service, "projectId": project, "name": "checkout" }),
        )
        .await?;
    let redacts = seed_rule(
        &store,
        "LogScrubRule",
        &project,
        "Redacts",
        json!({ "sortOrder": 2, "serviceId": service }),
    )
    .await?;
    let masks = seed_rule(
        &store,
        "LogScrubRule",
        &project,
        "Masks",
        json!({ "sortOrder": 1, "scrubAction": "mask", "fieldsToScrub": "body" }),
    )
    .await?;
    for (name, fields) in [
        ("Hashes", json!({ "scrubAction": "hash" })),
        ("Off", json!({ "isEnabled": false })),
        ("Emails", json!({ "patternType": "email" })),
    ] {
        seed_rule(&store, "LogScrubRule", &project, name, fields).await?;
    }
    let of_spans = seed_rule(&store, "TraceScrubRule", &project, "Spans", json!({})).await?;
    seed_rule(
        &store,
        "TraceScrubRule",
        &project,
        "Names",
        json!({ "fieldsToScrub": "name" }),
    )
    .await?;

    let owner = Uuid::new_v4().to_string();
    let owner = user_headers(&owner, &project);
    let ok = |signals: Value, rules: Value| {
        let answer = json!({ "isChecked": true, "signalsRead": signals, "rules": rules });
        (StatusCode::OK, answer)
    };
    // Security Events reads nothing of the project yet.
    assert_eq!(
        post(&router, HIDING, &owner, json!({})).await?,
        ok(json!([]), json!([]))
    );
    // The Traces source reads spans alone.
    let rule_of_spans = json!({ "signal": "trace", "ruleId": of_spans, "ruleName": "Spans", "scrubAction": "redact" });
    store
        .seed_row(
            "SecurityTelemetrySource",
            json!({ "projectId": project, "kind": "traces", "isEnabled": true }),
        )
        .await?;
    assert_eq!(
        post(&router, HIDING, &owner, json!({})).await?,
        ok(json!(["trace"]), json!([rule_of_spans]))
    );
    // "Your logs" reads every line, and follows one into its span.
    store
        .seed_row(
            "SecurityLogSource",
            json!({ "projectId": project, "isEnabled": true }),
        )
        .await?;
    assert_eq!(
        post(&router, HIDING, &owner, json!({})).await?,
        ok(
            json!(["log", "trace"]),
            json!([
                { "signal": "log", "ruleId": masks, "ruleName": "Masks", "scrubAction": "mask" },
                { "signal": "log", "ruleId": redacts, "ruleName": "Redacts", "scrubAction": "redact", "serviceId": service },
                rule_of_spans,
            ])
        )
    );
    // A kind of rule the person may not read says nothing to them.
    let reader = Uuid::new_v4().to_string();
    let reader = member_headers(&reader, &project, "ReadProjectTraceScrubRule");
    assert_eq!(
        post(&router, HIDING, &reader, json!({})).await?,
        ok(json!(["log", "trace"]), json!([rule_of_spans]))
    );
    let other = Uuid::new_v4().to_string();
    let other = member_headers(&other, &project, "ReadService");
    assert_eq!(
        post(&router, HIDING, &other, json!({})).await?,
        thrown(
            StatusCode::UNPROCESSABLE_ENTITY,
            "You do not have permission to read scrub rules, so OneUptime does not say which of them hide addresses from Security Events."
        )
    );
    Ok(())
}

/// Hash Instead changes what the rule does, and what Scrub It wrote of it, for whoever may edit it.
#[tokio::test]
async fn hash_instead_switches_the_rule_for_who_may_edit_it() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (router, store) = platform_over(&pool, None);
    let project = Uuid::new_v4().to_string();
    let made = "Made by Data Security (\"Scrub it\"). It redacts every ip address in log bodies from now on.";
    let rule = seed_rule(
        &store,
        "LogScrubRule",
        &project,
        "Addresses",
        json!({ "description": made }),
    )
    .await?;
    let emails = seed_rule(
        &store,
        "LogScrubRule",
        &project,
        "Emails",
        json!({ "patternType": "email" }),
    )
    .await?;
    let elsewhere = Uuid::new_v4().to_string();
    let others = seed_rule(&store, "LogScrubRule", &elsewhere, "Others", json!({})).await?;
    let action = |id: String| {
        let pool = pool.clone();
        async move {
            let id = Uuid::try_parse(&id)?;
            let read: (String, Option<String>) = sqlx::query_as(
                r#"SELECT "scrubAction", "description" FROM "LogScrubRule" WHERE "_id" = $1"#,
            )
            .bind(id)
            .fetch_one(&pool)
            .await?;
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(read)
        }
    };
    let ask = |rule: &str| json!({ "signal": "log", "ruleId": rule });

    let reader = Uuid::new_v4().to_string();
    let reader = member_headers(&reader, &project, "ReadProjectLogScrubRule");
    assert_eq!(
        post(&router, HASH_INSTEAD, &reader, ask(&rule)).await?,
        thrown(
            StatusCode::UNPROCESSABLE_ENTITY,
            "You do not have permission to edit log scrub rules, so this rule cannot be switched to Hash. Ask a Project Owner or Project Admin, or for Edit Project Log Scrub Rule."
        )
    );
    assert_eq!(action(rule.clone()).await?.0, "redact");

    let owner = Uuid::new_v4().to_string();
    let owner = user_headers(&owner, &project);
    let refused = |message: &str| thrown(StatusCode::BAD_REQUEST, message);
    for (body, message) in [
        (
            json!({ "signal": "metric", "ruleId": rule }),
            "Say which scrub rule this is: signal \"log\" or \"trace\".",
        ),
        (
            json!({ "signal": "log", "ruleId": "this one" }),
            "Say which scrub rule to switch to Hash.",
        ),
        (
            ask(&emails),
            "Hash Instead is for IP Address scrub rules: this rule finds something else.",
        ),
        // Another project's, and another kind's.
        (ask(&others), "Scrub rule not found."),
        (
            json!({ "signal": "trace", "ruleId": rule }),
            "Scrub rule not found.",
        ),
    ] {
        assert_eq!(
            post(&router, HASH_INSTEAD, &owner, body.clone()).await?,
            refused(message),
            "{body}"
        );
    }
    assert_eq!(action(others).await?.0, "redact");

    let hashed =
        json!({ "signal": "log", "ruleId": rule, "ruleName": "Addresses", "scrubAction": "hash" });
    assert_eq!(
        post(&router, HASH_INSTEAD, &owner, ask(&rule)).await?,
        (StatusCode::OK, hashed.clone())
    );
    let (now_does, description) = action(rule.clone()).await?;
    assert_eq!(now_does, "hash");
    assert_eq!(
        description.as_deref(),
        Some("Made by Data Security (\"Scrub it\"). It hashes every ip address in log bodies from now on, rather than redacting it: people see a token instead of the address, and Security Events, which reads these logs, still sees the address behind it, so it can say which one to block.")
    );
    // One that hashes already stays as it is.
    assert_eq!(
        post(&router, HASH_INSTEAD, &owner, ask(&rule)).await?,
        (StatusCode::OK, hashed)
    );
    Ok(())
}
