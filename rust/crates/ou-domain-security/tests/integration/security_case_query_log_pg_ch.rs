//! Whom a security case is about, its people, hosts and addresses, is in none of the queries that
//! ClickHouse writes into its own log, whoever reads the case's events: its playbooks, or
//! OneUptime AI with a language model that answers from a script (#18724).

use chrono::{Duration, Utc};
use ou_ai::shared_tool_reads::install_shared_tool_reader;
use ou_ai::HttpClickHouseQueryClient;
use ou_db_ch::testing::{fresh_clickhouse_tables, logged_queries};
use ou_db_ch::{format_clickhouse_datetime, format_clickhouse_datetime64};
use ou_db_pg::testing::{fresh_pool, RecordedChannels};
use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_platform::security_case_ingest::SecurityDetectionSignal;
use ou_domain_platform::security_signals::entities::SecurityEntity;
use ou_domain_platform::testing::security_case_ai_project::{
    prompt_text, AiProject, Answer, TestResult,
};
use ou_domain_security::playbook::engine::execute_run;
use ou_domain_security::playbook::run_hooks::EngineOneStepRunStarter;
use ou_mcp::SharedToolReads;
use serde_json::json;
use std::sync::Arc;
use uuid::Uuid;

/// Whom the case is about: an address, a user and a host.
const NAMED: [&str; 3] = ["203.0.113.9", "mallory@example.com", "laptop-7.example.com"];
/// How many events the project has that are about others. ClickHouse reads blocks of 8,192 rows:
/// the case's, and by chance, for each value, one in a hundred of the others. Of 200,000 events
/// that was now and then more than a tenth.
const OTHERS: u32 = 1_000_000;
/// A rule about the address each web attack comes from.
const RULE: &str = "
title: Web attack
status: stable
logsource:
  category: webserver
detection:
  selection:
    targetResource|contains:
      - 'UNION SELECT'
  condition: selection
";

#[tokio::test]
async fn no_query_that_clickhouse_logs_holds_whom_a_security_case_is_about() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let (database, clickhouse) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["SecurityEventItemV1"]).await?);
    let mut hooks = PgHookRegistry::new();
    ou_domain_security::register_model_hooks(
        &mut hooks,
        Some(pool.clone()),
        Arc::new(RecordedChannels::default()),
    )?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "query-log-test-secret".to_string(),
            hooks,
            ..PgServiceConfig::default()
        },
    ));
    let starter = Arc::new(EngineOneStepRunStarter::new(Arc::clone(&service)));
    let mut project = AiProject::over(&pool, service, starter).await?;
    // OneUptime AI reads with the tools the server's app installs, from the same store.
    install_shared_tool_reader(Arc::new(SharedToolReads::default()));
    let server = database.server();
    let reads = HttpClickHouseQueryClient::new(
        server.base_url.clone(),
        server.username.clone(),
        server.password.clone(),
        database.database(),
    )?;
    project.services.runs.clickhouse = Some(Arc::new(reads.with_native_client(clickhouse.clone())));
    let deps = project.services.deps.clone();
    project.services.deps = deps.with_clickhouse(clickhouse.clone());

    // A day of events about others, and three about the case.
    clickhouse
        .execute(&format!(
            "INSERT INTO SecurityEventItemV1 (_id, createdAt, projectId, time, eventUid, classUid, \
             severityId, principalIp, observables, retentionDate) \
             SELECT toString(number), now(), '{}', now64(9) - toIntervalSecond(number % 80000), \
             toString(number), 3002, 1, \
             concat('198.18.', toString(intDiv(number, 250) % 250), '.', toString(number % 250)) AS address, \
             [address], now() + INTERVAL 30 DAY FROM numbers({OTHERS})",
            project.id
        ))
        .await?;
    let now = Utc::now();
    let [address, user, host] = NAMED;
    let events: Vec<String> = (1..=3)
        .map(|minutes| {
            let event = json!({
                "_id": Uuid::now_v7(),
                "createdAt": format_clickhouse_datetime(now),
                "projectId": project.id,
                "time": format_clickhouse_datetime64(now - Duration::minutes(minutes)),
                "eventUid": format!("attack-{minutes}"),
                "classUid": 6002,
                "className": "HTTP Activity",
                "severityId": 4,
                "severityName": "High",
                "targetResource": "/search?q=UNION SELECT",
                "principalIp": address,
                "principalUser": user,
                "principalHost": host,
                "observables": NAMED,
                "traceId": format!("trace-{minutes}"),
                "retentionDate": format_clickhouse_datetime(now + Duration::days(30)),
            });
            format!("{event}\n")
        })
        .collect();
    clickhouse
        .insert_json_each_row_bytes("SecurityEventItemV1", events.concat().as_bytes())
        .await?;

    // The case opens, and its playbook looks up who it is about and keeps the evidence.
    let rule: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "DetectionRule" ("_id", "version", "projectId", "name", "sigmaRuleYaml",
               "isEnabled", "groupByField", "matchCountThreshold", "evaluationIntervalInMinutes",
               "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), 1, $1, 'Web attack', $2, true, 'principalIp', 1, 15, NOW(), NOW())
           RETURNING "_id""#,
    )
    .bind(project.id)
    .bind(RULE)
    .fetch_one(&pool)
    .await?;
    let steps = json!([
        { "id": "look", "action": "Look Up Entity Activity", "config": { "lookbackInHours": 24 } },
        { "id": "keep", "action": "Preserve Evidence", "config": {} },
    ]);
    project
        .add_playbook("Look, then keep", "Case Opened", steps)
        .await?;
    let case = project
        .detect(SecurityDetectionSignal {
            title: "Web attack".to_string(),
            severity: "High".to_string(),
            fingerprint: format!("{rule}:{address}"),
            group_value: Some(address.to_string()),
            entities: vec![
                SecurityEntity::new("IP Address", address),
                SecurityEntity::new("User", user),
                SecurityEntity::new("Host", host),
            ],
            rule_name: Some("Web attack".to_string()),
            detection_rule_id: Some(rule),
            ..project.signal()
        })
        .await?;
    let run: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "SecurityPlaybookRun" WHERE "securityCaseId" = $1"#,
    )
    .bind(case)
    .fetch_one(&pool)
    .await?;
    execute_run(&project.services.deps, run).await?;
    let results: serde_json::Value =
        sqlx::query_scalar(r#"SELECT "stepResults" FROM "SecurityPlaybookRun" WHERE "_id" = $1"#)
            .bind(run)
            .fetch_one(&pool)
            .await?;
    for (step, says) in [(0, "3 had events"), (1, "noted 3 traces")] {
        assert_eq!(results[step]["status"], "Succeeded", "{results:#}");
        let said = results[step]["message"].as_str().unwrap_or_default();
        assert!(said.contains(says), "{results:#}");
    }

    // OneUptime AI looks them up too, and is told how active they were.
    let looks = json!({ "values": NAMED, "hours": 24 });
    project
        .triage(
            case,
            [
                Answer::Calls("security_entity_activity", looks),
                Answer::Writes("**Summary**\nA web attack.\n\nVerdict: inconclusive".to_string()),
            ],
        )
        .await?;
    let asked = project.model.asked();
    let told = asked.last().map(prompt_text).unwrap_or_default();
    assert_eq!(told.matches(" | events=3 | ").count(), 3, "{told}");

    let log = logged_queries(&clickhouse).await?;
    for value in NAMED {
        let naming: Vec<_> = (log.iter().filter(|logged| logged.query.contains(value))).collect();
        assert!(naming.is_empty(), "{value} is in {naming:#?}");
    }
    // Both steps and OneUptime AI asked, and each read little more than the case's events.
    let asked: Vec<_> = (log.iter())
        .filter(|logged| logged.query.contains("hasAny(observables, "))
        .collect();
    assert!(asked.len() >= 3, "{log:#?}");
    for logged in asked {
        assert!(logged.query.contains(&project.id.to_string()), "{logged:?}");
        assert!(logged.rows < OTHERS / 10, "{logged:#?}");
    }
    Ok(())
}
