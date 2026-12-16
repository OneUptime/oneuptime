//! TEMPORARY: what the real server answers each command, printed.

use crate::support::*;
use ou_cli::CliOutput;

fn show(label: &str, out: &CliOutput) {
    let cut = |text: &str| text.chars().take(900).collect::<String>();
    eprintln!(
        "=== {label}\n  exit={:?}\n  stdout={}\n  stderr={}",
        out.exit_code,
        cut(&out.stdout),
        cut(&out.stderr)
    );
}

fn show_sent(server: &RealServer) {
    for sent in server.sent() {
        let body = sent.body.to_string();
        eprintln!(
            "  SENT {} {} key={:?} body={}",
            sent.method,
            sent.path,
            sent.api_key,
            body.chars().take(400).collect::<String>()
        );
    }
    server.forget_sent();
}

const LIMITED_KEY: &str = "5e000000-0000-4000-8000-0000000000c2";

#[tokio::test]
async fn explore_crud() -> TestResult {
    let Some(server) = RealServer::start().await? else {
        return Ok(());
    };
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "ApiKey" ("_id", "version", "projectId", "name", "slug", "expiresAt", "apiKey", "isEnabled") VALUES
  ('90000000-0000-4000-8000-0000000000c2', 1, '{PROJECT_ID}', 'Limited', 'limited', now() + interval '1 year',
   encode(sha256(convert_to('cli-real-server-secret' || '{LIMITED_KEY}', 'UTF8')), 'hex'), true);
INSERT INTO "ApiKeyPermission" ("version", "apiKeyId", "projectId", "permission", "isBlockPermission") VALUES
  (1, '90000000-0000-4000-8000-0000000000c2', '{PROJECT_ID}', 'ReadIncident', false);"#
    )))
    .execute(&server.pool)
    .await?;
    let run = |args: Vec<&'static str>| args;
    let cases: Vec<Vec<&str>> = vec![
        run(vec!["incident", "list", "--limit", "5", "-o", "json"]),
        run(vec!["incident", "list", "--all", "-q"]),
        vec!["incident", "get", INCIDENT_1, "--fields", "title", "-o", "json"],
        run(vec!["incident", "create", "--title", "Outage 2", "-o", "json"]),
        vec!["incident", "create", "--title", "Outage 3", "--incident-severity-id", INCIDENT_HIGH, "-o", "json"],
        vec!["incident", "update", INCIDENT_1, "--title", "Fixed", "-o", "json"],
        run(vec!["incident", "count"]),
        run(vec!["incident", "count", "--query", "{\"title\":\"Search is slow\"}"]),
        run(vec!["incident", "count-by-group", "--group-by", "currentIncidentStateId", "-o", "json"]),
        run(vec!["incident", "count-by-group", "--group-by", "currentIncidentStateId", "--query", "{\"title\":\"Search is slow\"}", "-o", "json"]),
        run(vec!["incident", "list", "--fields", "", "-o", "json"]),
        vec!["incident", "get", INCIDENT_1, "--fields", "", "-o", "json"],
        run(vec!["incident", "get", "6f1c2a40-3b1e-4c55-9a0b-3e2f8d7c1a11"]),
        run(vec!["incident", "get", "gone"]),
        run(vec!["incident", "delete", "6f1c2a40-3b1e-4c55-9a0b-3e2f8d7c1a11", "--force"]),
        run(vec!["incident", "create", "--data", "{\"description\":\"Disk at 99%\"}"]),
        vec!["incident", "create", "--data", "{\"title\":\"Disk full\",\"createdAt\":\"2020-01-01T00:00:00.000Z\",\"slug\":\"mine\"}", "--incident-severity-id", INCIDENT_HIGH, "-o", "json"],
        vec!["incident", "update", INCIDENT_1, "--data", "{\"title\":\"\"}"],
        vec!["incident", "update", INCIDENT_1, "--data", "{\"title\":\"Disk full\"}", "-q"],
        vec!["incident", "delete", INCIDENT_3, "--force"],
        vec!["incident", "delete", INCIDENT_3, "--force"],
        run(vec!["custom-role", "create", "--data", "{\"name\":\"Responders\"}", "-o", "json"]),
        vec!["team-member", "create", "--data", "{}", "--team-id", TEAM_ID, "--user-email", "ADA@example.com", "-o", "json"],
        vec!["team-member", "create", "--team-id", TEAM_ID, "--user-email", "new@example.com", "-o", "json"],
        run(vec!["incident-owner-rule", "create", "--data", "{\"name\":\"R\"}", "--owner-user-emails", "ada@example.com, BOB@example.com", "-o", "json"]),
        run(vec!["user-override", "create", "--override-user-email", "ADA@example.com", "--route-alerts-to-user-email", "bob@example.com", "-o", "json"]),
        run(vec!["user-override", "create", "--override-user-email", "eve@example.com"]),
        vec!["incident", "add-note", INCIDENT_1, "--note", "  Rolled back  "],
        vec!["incident", "add-note", INCIDENT_1, "--note", "Paged", "--json"],
        run(vec!["incident", "acknowledge", "INC-99"]),
        run(vec!["incident", "acknowledge", "#007"]),
        run(vec!["incident", "add-note", "inc-2", "--note", "Seen"]),
        run(vec!["incident", "add-note", "#2", "--note", "Seen"]),
        run(vec!["alert", "add-note", "ALT-7", "--note", "Seen"]),
        run(vec!["incident", "list", "--limit", "99999999999999999999", "-o", "json"]),
        run(vec!["incident", "list", "--limit", " 7 ", "--skip=2", "-o", "json"]),
        run(vec!["incident", "list", "--query", "0", "--sort", "null", "-o", "json"]),
        run(vec!["cloud-cost", "list"]),
        run(vec!["incident", "get", "i1", "i2"]),
    ];
    for args in cases {
        let out = server.cli(&args).await;
        show(&args.join(" "), &out);
        show_sent(&server);
    }
    for args in [
        vec!["incident", "list", "-o", "json"],
        vec!["incident", "get", INCIDENT_1, "-o", "json"],
        vec!["incident", "list", "--all", "-q"],
        vec!["team-member", "create", "--team-id", TEAM_ID, "--user-email", "ada@example.com"],
    ] {
        let mut line = args.clone();
        line.extend(["--url", &server.url, "--api-key", LIMITED_KEY]);
        let out = server.cli_with(&line, &server.runtime()).await;
        show(&format!("LIMITED {}", args.join(" ")), &out);
        show_sent(&server);
    }
    let custom_role: Vec<String> = server
        .texts(r#"SELECT "_id"::text FROM "CustomRole" WHERE "projectId" = $1::uuid"#, PROJECT_ID)
        .await?;
    eprintln!("custom roles {custom_role:?}");
    if let Some(role) = custom_role.first() {
        let out = server.cli(&["custom-role", "delete", role, "--force"]).await;
        show("custom-role delete --force", &out);
        show_sent(&server);
        let out = server
            .cli(&["custom-role", "delete", role, "--force", "--workflows-run-as", "Default"])
            .await;
        show("custom-role delete --force --workflows-run-as Default", &out);
        show_sent(&server);
    }
    let path_url = format!("{}/oneuptime/", server.url);
    let out = server
        .cli_with(
            &["incident", "list", "--json", "--fields", "_id", "--url", &path_url, "--api-key", API_KEY],
            &server.runtime(),
        )
        .await;
    show("url with path", &out);
    show_sent(&server);
    Ok(())
}

#[tokio::test]
async fn explore_session() -> TestResult {
    let Some(server) = RealServer::start().await? else {
        return Ok(());
    };
    let mut runtime = server.runtime();
    runtime.stdin_data = Some(format!("{API_KEY}\n"));
    let out = server
        .cli_with(&["login", "--url", &server.url, "--api-key-stdin", "--json"], &runtime)
        .await;
    show("login stdin", &out);
    show_sent(&server);
    for args in [
        vec!["context", "list", "-o", "json"],
        vec!["context", "current"],
        vec!["whoami", "--check"],
        vec!["whoami", "--check", "--json"],
        vec!["doctor"],
        vec!["doctor", "--json"],
    ] {
        let out = server.cli_with(&args, &server.runtime()).await;
        show(&args.join(" "), &out);
        show_sent(&server);
    }
    for key in [MASTER_API_KEY, "5e000000-0000-4000-8000-0000000000ff", "not-a-uuid"] {
        let runtime = server.runtime_with(&[("ONEUPTIME_URL", &server.url), ("ONEUPTIME_API_KEY", key)]);
        for args in [vec!["doctor"], vec!["doctor", "--json"], vec!["whoami", "--check"]] {
            let out = server.cli_with(&args, &runtime).await;
            show(&format!("{key} {}", args.join(" ")), &out);
            show_sent(&server);
        }
    }
    let wrong = server
        .cli_with(&["login", "5e000000-0000-4000-8000-0000000000ff", &server.url], &server.runtime())
        .await;
    show("login wrong key", &wrong);
    show_sent(&server);
    let (status, body) = server
        .ask(reqwest::Method::GET, "/api/admin/health/doctor?live=true", MASTER_API_KEY, None)
        .await?;
    eprintln!("ADMIN HEALTH {status} {}", body.to_string().chars().take(3000).collect::<String>());
    Ok(())
}


#[tokio::test]
async fn explore_round3() -> TestResult {
    let Some(server) = RealServer::start_with_clickhouse().await? else {
        return Ok(());
    };
    let ch = server.clickhouse()?;
    ch.execute(&format!(
        "INSERT INTO LogItemV3 (projectId, primaryEntityId, primaryEntityType, time, timeUnixNano, severityText, severityNumber, body, retentionDate, _id, createdAt) VALUES \
         ('{PROJECT_ID}', 'd0000000-0000-4000-8000-000000000001', 'Service', now64(9) - INTERVAL 300 SECOND, toUnixTimestamp64Nano(now64(9) - INTERVAL 300 SECOND), 'Error', 17, 'card declined', now() + INTERVAL 30 DAY, 'l1', now())"
    ))
    .await?;
    let direct: Vec<serde_json::Value> = ch
        .query_json_rows("SELECT body FROM LogItemV3 WHERE body ILIKE '%declined%'")
        .await?;
    eprintln!("DIRECT {direct:?}");
    let costs = ch.execute("SELECT sum(billedCost) FROM CloudCostV1").await;
    eprintln!("COSTS {costs:?}");
    for args in [
        vec!["logs", "--json", "--search", "declined"],
        vec!["logs", "--json", "--search", "card declined"],
        vec!["logs", "--json", "--search", "card"],
    ] {
        let out = server.cli(&args).await;
        show(&args.join(" "), &out);
        show_sent(&server);
    }
    let (status, body) = server
        .ask(
            reqwest::Method::POST,
            "/api/logs/get-list",
            API_KEY,
            Some(serde_json::json!({"query": {"body": {"_type": "Search", "value": "declined"}}, "select": {"body": true}, "limit": 5, "skip": 0, "sort": {}})),
        )
        .await?;
    eprintln!("ASK search {status} {body}");
    let (status, body) = server
        .ask(
            reqwest::Method::POST,
            "/api/logs/get-list",
            API_KEY,
            Some(serde_json::json!({"query": {}, "select": {"body": true}, "limit": 5, "skip": 0, "sort": {}})),
        )
        .await?;
    eprintln!("ASK all {status} {body}");
    for (index, permission) in ["ProjectMember", "Viewer"].iter().enumerate() {
        let key = format!("5e000000-0000-4000-8000-0000000001{index:02}");
        let id = format!("90000000-0000-4000-8000-0000000001{index:02}");
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "ApiKey" ("_id", "version", "projectId", "name", "slug", "expiresAt", "apiKey", "isEnabled") VALUES
  ('{id}', 1, '{PROJECT_ID}', 'Key {index}', 'key-{index}', now() + interval '1 year',
   encode(sha256(convert_to('cli-real-server-secret' || '{key}', 'UTF8')), 'hex'), true);
INSERT INTO "ApiKeyPermission" ("version", "apiKeyId", "projectId", "permission", "isBlockPermission") VALUES
  (1, '{id}', '{PROJECT_ID}', '{permission}', false);"#
        )))
        .execute(&server.pool)
        .await?;
        for resource in ["project", "team", "api-key", "telemetry-ingestion-key", "team-member", "alert", "scheduled-maintenance", "status-page", "monitor", "on-call-duty-policy", "label", "service", "incident-severity", "incident-state"] {
            let mut line = vec![resource, "list", "-o", "json"];
            line.extend(["--url", &server.url, "--api-key", &key]);
            let out = server.cli_with(&line, &server.runtime()).await;
            let cut = |text: &str| text.chars().take(300).collect::<String>();
            eprintln!("=== {permission} {resource} list -> {:?}\n  err={}", out.exit_code, cut(&out.stderr));
            server.forget_sent();
        }
    }
    Ok(())
}
