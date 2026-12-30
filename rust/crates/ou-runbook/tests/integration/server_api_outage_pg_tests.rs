//! What a Runner or an AI agent is answered while PostgreSQL cannot be read or written for it:
//! that the server failed, so that it tries again, as Node answered it. Not that its key is
//! wrong, and not that what it said was kept. And what whoever runs a runbook is answered then.

use super::in_cluster_runner_registration_pg_tests::{Project, Server};
use crate::run_access_pg_tests::{member, row, webhook_runbook, Grant};
use crate::run_audit_tests::Acme;
use crate::runs_at_work_tests;
use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use chrono::Utc;
use http_body_util::BodyExt as _;
use ou_runbook::{
    generate_webhook_secret_key, sha256_hex, PgRunbookStore, RunbookVariableRecord,
    HTTP_STEP_VARIABLES_UNREAD_MESSAGE,
};
use ou_runtime::{build_runtime_router, RuntimeState};
use ou_testkit::CapturedLog;
use ou_wire::{build_error_response, ErrorField, ExceptionCode, HEADER_REQUEST_ID};
use serde_json::{json, Value};
use sqlx::{AssertSqlSafe, PgPool};
use std::error::Error;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

const RUNNER_KEY: &str = "outage-runner-key";
/// Where each of them calls, and the table that says who it is.
const CALLERS: [(&str, &str); 3] = [
    ("runner-ingest", "Runner"),
    ("kubernetes-ai-agent-ingest", "KubernetesAiAgent"),
    ("resource-ai-agent-ingest", "ResourceAiAgent"),
];

/// Takes `tables` away from the server, or gives them back.
async fn take(pool: &PgPool, tables: &[&str], is_away: bool) -> TestResult {
    for table in tables {
        let away = format!("{table} away");
        let (from, to) = if is_away {
            (*table, away.as_str())
        } else {
            (away.as_str(), *table)
        };
        sqlx::query(AssertSqlSafe(format!(
            r#"ALTER TABLE "{from}" RENAME TO "{to}""#
        )))
        .execute(pool)
        .await?;
    }
    Ok(())
}

/// A project whose keys only PostgreSQL knows: its telemetry ingestion key, and that of its
/// cloud account's AI agent.
async fn project(pool: &PgPool) -> TestResult<(Project, Project)> {
    let key = Uuid::new_v4().to_string();
    let id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug) VALUES (1, 'Outage', $1) RETURNING _id"#,
    )
    .bind(&key)
    .fetch_one(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TelemetryIngestionKey" (version, "projectId", name, "secretKey", "isEnabled")
           VALUES (1, $1, 'Agents', $2, TRUE)"#,
    )
    .bind(id)
    .bind(&key)
    .execute(pool)
    .await?;
    let account = Uuid::new_v4();
    let account_key = format!("ouca_{account}_{}", "a".repeat(64));
    sqlx::query(
        r#"INSERT INTO "CloudAccount" ("_id", version, "projectId", name, provider, "accountId", "aiAgentKeys")
           VALUES ($1, 1, $2, 'Production', 'AWS', '123456789012', $3)"#,
    )
    .bind(account)
    .bind(id)
    .bind(json!({ "current": { "hash": sha256_hex(&account_key) }, "pending": [] }))
    .execute(pool)
    .await?;
    let account = Project {
        id,
        key: account_key,
    };
    Ok((Project { id, key }, account))
}

async fn runner(pool: &PgPool, project: &Project) -> TestResult<Uuid> {
    Ok(sqlx::query_scalar(
        r#"INSERT INTO "Runner" (version, "projectId", name, slug, key, "canRunRunbooks")
           VALUES (1, $1, 'Outage', $2, $3, TRUE) RETURNING _id"#,
    )
    .bind(project.id)
    .bind(Uuid::new_v4().simple().to_string())
    .bind(RUNNER_KEY)
    .fetch_one(pool)
    .await?)
}

#[tokio::test]
async fn while_postgresql_is_away_every_call_is_a_server_error() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    // One server process that knows the callers, and one that starts during the outage.
    let (server, other) = (Server::new(&pool), Server::new(&pool));
    let (project, account) = project(&pool).await?;
    let register = |name: &str| {
        let cluster = json!({ "clusterName": name });
        let runner = json!({ "clusterName": format!("runner-{name}") });
        let host = json!({ "resourceType": "Host", "resourceIdentifier": name });
        let cloud = json!({ "resourceType": "AwsAccount", "resourceIdentifier": "123456789012" });
        [
            ("/kubernetes-ai-agent-ingest/register", &project, cluster),
            ("/resource-ai-agent-ingest/register", &project, host),
            ("/runner-ingest/register-kubernetes-agent", &project, runner),
            ("/resource-ai-agent-ingest/register", &account, cloud),
        ]
    };

    let runner = json!({ "agentId": runner(&pool, &project).await?, "agentKey": RUNNER_KEY });
    let mut callers = vec![runner.clone()];
    let [cluster, host, ..] = register("before");
    for (uri, project, body) in [cluster, host] {
        let (status, _, agent) = server.post(uri, project, &body).await?;
        assert_eq!(status, StatusCode::OK, "{uri}: {agent}");
        callers.push(json!({ "agentId": agent["agentId"], "agentKey": agent["agentKey"] }));
    }
    let calls = |routes: &[&str]| {
        let mut calls = Vec::new();
        for ((ingress, _), caller) in CALLERS.iter().zip(&callers) {
            for route in routes {
                calls.push((format!("/{ingress}/{route}"), caller.clone()));
            }
        }
        calls
    };
    let (heartbeat, sign_off) = ("heartbeat", "disconnect");
    let work = [heartbeat, "claim-next-job", sign_off];
    for (uri, body) in calls(&work) {
        let (status, _, answer) = server.post(&uri, &project, &body).await?;
        assert_eq!(status, StatusCode::OK, "{uri}: {answer}");
    }

    let mut tables = vec!["TelemetryIngestionKey", "CloudAccount"];
    tables.extend(CALLERS.map(|(_, table)| table));
    take(&pool, &tables, true).await?;
    let job = Uuid::new_v4();
    let of_a_job = ["heartbeat", "result"].map(|route| format!("job/{job}/{route}"));
    let mut routes = work.to_vec();
    routes.extend(of_a_job.iter().map(String::as_str));
    for (server, knows_key) in [(&server, true), (&other, false)] {
        for (uri, caller_project, body) in register("during") {
            let (status, headers, answer) = server.post(uri, caller_project, &body).await?;
            if knows_key || std::ptr::eq(caller_project, &account) {
                assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{uri}: {answer}");
            } else {
                // Uncached telemetry ingestion key lookups answer 503 with Retry-After during PostgreSQL outages (#21746).
                assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{uri}: {answer}");
                assert_eq!(
                    headers
                        .get(header::RETRY_AFTER)
                        .and_then(|value| value.to_str().ok()),
                    Some("5"),
                    "{uri}: {headers:?}"
                );
            }
        }
        for (uri, body) in calls(&routes) {
            let (status, _, answer) = server.post(&uri, &project, &body).await?;
            assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{uri}: {answer}");
        }
        // As many keys as end in a refusal of every key, its own too, when they count as wrong.
        for key in 0..12 {
            let mut body = runner.clone();
            body["agentKey"] = json!(format!("wrong-{key}"));
            let uri = "/runner-ingest/heartbeat";
            let (status, _, answer) = server.post(uri, &project, &body).await?;
            assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{key}: {answer}");
        }
    }

    take(&pool, &tables, false).await?;
    for (uri, project, body) in register("after") {
        let (status, _, answer) = server.post(uri, project, &body).await?;
        assert_eq!(status, StatusCode::OK, "{uri}: {answer}");
    }
    for server in [&server, &other] {
        for (uri, body) in calls(&work) {
            let (status, _, answer) = server.post(&uri, &project, &body).await?;
            assert_eq!(status, StatusCode::OK, "{uri}: {answer}");
        }
    }

    // A database that is read, and takes no writes: a standby, or a full disk.
    let refusal = r#"CREATE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql
                     AS $$ BEGIN RAISE EXCEPTION 'read-only'; END $$"#;
    sqlx::query(refusal).execute(&pool).await?;
    for (_, table) in CALLERS {
        sqlx::query(AssertSqlSafe(format!(
            r#"CREATE TRIGGER refuse BEFORE UPDATE ON "{table}" EXECUTE FUNCTION refuse()"#
        )))
        .execute(&pool)
        .await?;
    }
    for (uri, body) in calls(&[heartbeat, sign_off]) {
        let (status, _, answer) = server.post(&uri, &project, &body).await?;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{uri}: {answer}");
    }
    Ok(())
}

/// Whoever runs a runbook, by hand or through its webhook, reads that the server ran into a
/// problem, and the reference of its line in the log. What the database said is in that line.
#[tokio::test]
async fn a_failure_of_the_servers_own_gives_a_reference_and_not_the_databases_words() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = Acme::new(pool.clone()).await?;
    let server = RuntimeState::new("api", "OneUptime", "18.8.0", "sha");
    server.gate().open();
    let routes = build_runtime_router(server, acme.routes.clone());

    let label = json!({
        "projectId": acme.project, "name": "payments", "slug": "payments", "color": "#000000",
    });
    let label = row(&pool, "Label", label).await?;
    let key = generate_webhook_secret_key();
    let runbook = webhook_runbook(&pool, acme.project, "refund", label, Some(&key)).await?;
    let grants = [Grant {
        permission: "RunbookAdmin",
        is_block: false,
        labels: &[label],
    }];
    let person = format!("Bearer {}", member(&pool, acme.project, &grants).await?);
    let start = format!("run/{runbook}");
    let run = acme.ask(("authorization", &person), &start).await?;
    let run = run["runbookExecutionId"].as_str().ok_or("no run")?;
    let complete = format!("execution/{run}/step/check/complete");
    let cancel = format!("execution/{run}/cancel");
    let webhook = format!("webhook/{runbook}/{key}");
    let webhook_url = format!("webhook-secret/{runbook}");

    let id = "0f1e2d3c-4b5a-4697-8877-665544332211";
    let failure = ExceptionCode::ServerException;
    let unexplained = build_error_response(failure, "", ErrorField::Error, None, Some(id), None);
    for (table, path) in [
        ("Runbook", &start),
        // Its labels, which say whether the member's grant reaches it.
        ("RunbookLabel", &start),
        ("RunbookExecution", &start),
        ("RunbookExecution", &complete),
        ("RunbookExecution", &cancel),
        ("Runbook", &webhook_url),
        ("Runbook", &webhook),
        ("Project", &webhook),
        ("RunbookExecution", &webhook),
    ] {
        let request = Request::post(format!("/runbook/{path}"))
            .header("authorization", &person)
            .header("tenantid", acme.project.to_string())
            .header("content-type", "application/json")
            .header(HEADER_REQUEST_ID, id)
            .body(Body::from("{}"))?;
        take(&pool, &[table], true).await?;
        let log = CapturedLog::default();
        let listening = log.listen();
        let answer = routes.clone().oneshot(request).await?;
        drop(listening);
        take(&pool, &[table], false).await?;
        let status = answer.status();
        let said = answer.into_body().collect().await?.to_bytes();
        let said: Value = serde_json::from_slice(&said)?;
        let asked = format!("{table} for {path}");
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{asked}: {said}");
        assert_eq!(said, json!(unexplained.body), "{asked}");
        let why = format!("relation \"{table}\" does not exist");
        let lines = log.lines();
        let is_told = |line: &String| line.contains("was answered 500") && line.contains(&why);
        assert!(lines.iter().any(is_told), "{asked}: {lines:?}");
    }
    Ok(())
}

/// Its status, output and error.
async fn stored(pool: &PgPool, job: Uuid) -> TestResult<(String, Option<String>, Option<String>)> {
    Ok(
        sqlx::query_as(r#"SELECT status, output, "errorMessage" FROM "RunnerJob" WHERE _id = $1"#)
            .bind(job)
            .fetch_one(pool)
            .await?,
    )
}

/// A step's secrets are read when it is handed out and when its result comes, those kept for the
/// project's workflows as well. Neither goes on without them: the step would fail for a variable
/// that is there, and the result would be stored with the secret in it.
#[tokio::test]
async fn a_step_whose_secrets_cannot_be_read_waits_for_them() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    // One server process hands the steps out, and another takes their results.
    let (server, other) = (Server::new(&pool), Server::new(&pool));
    let (project, _) = project(&pool).await?;
    let runner = runner(&pool, &project).await?;
    let secret = "correct-horse-battery";
    PgRunbookStore::new(pool.clone())
        .with_encryption_secrets("test-secret", None)
        .upsert_runbook_variable(&RunbookVariableRecord {
            id: Uuid::new_v4(),
            project_id: project.id,
            runbook_id: None,
            name: "TOKEN".to_string(),
            is_secret: true,
            value: None,
            secret_value: Some(secret.to_string()),
            is_available_to_global_runners: false,
            allow_all_project_runners: false,
            runner_ids: vec![runner],
        })
        .await?;
    let shared = json!({
        "projectId": project.id, "name": "SHARED", "content": secret, "isSecret": true,
    });
    row(&pool, "WorkflowVariable", shared).await?;
    let mcp_server: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "ExternalMcpServer" (version, "projectId", name, url, "isEnabled")
           VALUES (1, $1, 'Private', 'http://mcp.example.com/mcp', TRUE) RETURNING _id"#,
    )
    .bind(project.id)
    .fetch_one(&pool)
    .await?;
    let caller = json!({
        "agentId": runner,
        "agentKey": RUNNER_KEY,
        "features": ["mcp-proxy"],
    });
    let claim = "/runner-ingest/claim-next-job";

    let script = "login {{global.variables.TOKEN}}";
    let shared = "login {{global.variables.SHARED}}";
    let mcp_call = json!({
        "serverId": mcp_server,
        "transportMode": "PrivateHttp",
        "isConnectionTest": true,
    });
    for (table, step_type, script, payload) in [
        ("ExternalMcpServer", "McpProxy", "", mcp_call),
        ("RunbookVariable", "Bash", script, json!({})),
        ("WorkflowVariable", "Bash", shared, json!({})),
    ] {
        let job: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "RunnerJob" (version, "projectId", "targetAgentId", origin, "stepId",
                 "stepType", status, script, payload, "timeoutInMs", "claimDeadlineAt")
               VALUES (1, $1, $2, 'Runbook', 'step-1', $3, 'Pending', $4, $5, 30000,
                 now() + interval '5 minutes')
               RETURNING _id"#,
        )
        .bind(project.id)
        .bind(runner)
        .bind(step_type)
        .bind(script)
        .bind(payload)
        .fetch_one(&pool)
        .await?;
        take(&pool, &[table], true).await?;
        let (status, _, answer) = server.post(claim, &project, &caller).await?;
        assert_eq!(
            status,
            StatusCode::INTERNAL_SERVER_ERROR,
            "{step_type}: {answer}"
        );
        assert_eq!(
            stored(&pool, job).await?,
            ("Claimed".to_string(), None, None),
            "{step_type}"
        );
        take(&pool, &[table], false).await?;

        sqlx::query(r#"UPDATE "RunnerJob" SET status = 'Pending' WHERE _id = $1"#)
            .bind(job)
            .execute(&pool)
            .await?;
        let (status, _, answer) = server.post(claim, &project, &caller).await?;
        assert_eq!(status, StatusCode::OK, "{step_type}: {answer}");
        assert_eq!(answer["job"]["jobId"], json!(job), "{step_type}");

        let mut result = caller.clone();
        result["success"] = json!(true);
        result["output"] = json!(format!("signed in with {secret}"));
        let uri = format!("/runner-ingest/job/{job}/result");
        take(&pool, &[table], true).await?;
        let (status, _, answer) = other.post(&uri, &project, &result).await?;
        assert_eq!(
            status,
            StatusCode::INTERNAL_SERVER_ERROR,
            "{step_type}: {answer}"
        );
        assert_eq!(
            stored(&pool, job).await?,
            ("Claimed".to_string(), None, None),
            "{step_type}"
        );
        take(&pool, &[table], false).await?;
        let (status, _, answer) = other.post(&uri, &project, &result).await?;
        assert_eq!(
            (status, &answer["accepted"]),
            (StatusCode::OK, &json!(true))
        );
        let (status, output, _) = stored(&pool, job).await?;
        assert_eq!(status, "Succeeded", "{step_type}");
        if step_type == "Bash" {
            let output = output.unwrap_or_default();
            assert!(output.starts_with("signed in with "), "{output}");
            assert!(!output.contains(secret), "{output}");
        }
    }
    Ok(())
}

/// Why a step that sends a request to the address in the variable `name` did not send it.
async fn unsent(
    server: &runs_at_work_tests::Server,
    project: Uuid,
    name: &str,
) -> TestResult<String> {
    let url = format!("{{{{global.variables.{name}}}}}");
    let step = json!({
        "id": "call", "order": 0, "type": "HttpRequest", "title": "Call",
        "config": { "method": "GET", "url": url },
    });
    let run = server.start(project, json!([step])).await?;
    let engine = server.state.engine();
    let run = engine.run_execution(run, Utc::now()).await?;
    let step = run.step_executions.first().ok_or("no step")?;
    Ok(step.error_message.clone().ok_or("it was sent")?)
}

/// A step the server carries out itself may name a variable of the project's workflows. It says
/// when that could not be read, and names as missing only what the database says is not there.
#[tokio::test]
async fn an_http_step_tells_an_unread_variable_from_a_missing_one() -> TestResult {
    let Some((_db, pool, project)) = runs_at_work_tests::database().await? else {
        return Ok(());
    };
    let server = runs_at_work_tests::Server::new(&pool, "unread").await?;
    let shared = json!({
        "projectId": project, "name": "SHARED", "content": "ftp://files.example.com", "isSecret": false,
    });
    row(&pool, "WorkflowVariable", shared).await?;

    take(&pool, &["WorkflowVariable"], true).await?;
    for name in ["SHARED", "GONE"] {
        assert_eq!(
            unsent(&server, project, name).await?,
            HTTP_STEP_VARIABLES_UNREAD_MESSAGE,
            "{name}"
        );
    }
    take(&pool, &["WorkflowVariable"], false).await?;
    assert_eq!(
        unsent(&server, project, "SHARED").await?,
        "Runbook HTTP step URL must use http or https (got ftp)."
    );
    assert_eq!(
        unsent(&server, project, "GONE").await?,
        "This step names variables it cannot use, so it was not run: there is no global variable named \"GONE\" (Runbooks → Settings → Global Variables)."
    );
    Ok(())
}
