//! A script written for the Runbook Agent, the Runner's name before version 12, works on: its
//! addresses answer as the Runner's do (#18750).

use axum::http::{Method, StatusCode};
use axum::Router;
use serde_json::{json, Value};
use sqlx::AssertSqlSafe;
use uuid::Uuid;

use crate::project_mail_server::{api_key, ask};
use crate::support::{
    compose, image, mounted, on_a_stack_of_its_own, post_json, signed_in_owner, Services,
    TestResult,
};

const ENCRYPTION_SECRET: &str = concat!("old-addresses-", "encryption-0123456789");

/// What the records are called in their address: before, and today.
const RECORDS: [(&str, &str); 4] = [
    ("runbook-agent", "runner"),
    ("runbook-agent-job", "runner-job"),
    ("runbook-agent-owner-team", "runner-owner-team"),
    ("runbook-agent-owner-user", "runner-owner-user"),
];

/// What the caller that `headers` name is answered when they send `body` to `address`.
async fn answered(
    server: &Router,
    address: &str,
    body: &Value,
    headers: &[(&str, &str)],
) -> TestResult<(StatusCode, Value)> {
    let answer = post_json(server, address, body, headers).await?;
    Ok((answer.status, answer.json()?))
}

#[test]
fn a_script_written_for_the_runbook_agent_works_on() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let pool = services.db.connect().await?;
        let env = services.env(&[("ENCRYPTION_SECRET", ENCRYPTION_SECRET)]);
        let files = image()?;
        let server = compose(&env, files.path(), Vec::new()).await?;
        mounted(&server).await?;
        let server = &server.router;
        let (project, person) = (Uuid::new_v4(), Uuid::new_v4());
        let owner = signed_in_owner(&pool, &env, person, project).await?;
        let project = project.to_string();
        let tenant = ("tenantid", project.as_str());
        let key = api_key(server, [("cookie", owner.as_str()), tenant]).await?;
        let script = [("apikey", key.as_str()), tenant];

        // It makes an agent, which gets a job, a person and a team that own it.
        let agent = json!({ "name": "edge" });
        let made = ask(server, script, Method::POST, "/api/runbook-agent", agent).await?;
        assert_eq!(made.status, StatusCode::OK, "{}", made.body);
        let made = made.json()?;
        let agent = made["_id"].as_str().ok_or("the agent has no id")?;
        sqlx::raw_sql(AssertSqlSafe(format!(
            r#"INSERT INTO "RunnerJob"
                 ("version", "projectId", "targetAgentId", "stepId", "stepType", "status",
                  "script", "timeoutInMs", "claimDeadlineAt")
               VALUES (1, '{project}', '{agent}', 'restart', 'Bash', 'Succeeded', 'uptime', 30000,
                       now());
               INSERT INTO "RunnerOwnerUser" ("version", "projectId", "runnerId", "userId")
               VALUES (1, '{project}', '{agent}', '{person}');
               INSERT INTO "RunnerOwnerTeam" ("version", "projectId", "runnerId", "teamId")
               SELECT 1, '{project}', '{agent}', "_id" FROM "Team" WHERE "projectId" = '{project}'"#
        )))
        .execute(&pool)
        .await?;

        // It reads what today's address has, and nobody else is let in there.
        let id_only = json!({ "select": { "_id": true } });
        for (before, now) in RECORDS {
            let list = format!("/api/{now}/get-list");
            let (status, listed) = answered(server, &list, &id_only, &script).await?;
            assert_eq!(status, StatusCode::OK, "{list}: {listed}");
            assert_eq!(listed["count"], 1, "{list}: {listed}");
            let id = listed["data"][0]["_id"].as_str().ok_or("no id")?;
            for behind in ["get-list", "count", &format!("{id}/get-item")] {
                for caller in [&script[..], &[]] {
                    let today = format!("/api/{now}/{behind}");
                    let expected = answered(server, &today, &id_only, caller).await?;
                    let address = format!("/api/{before}/{behind}");
                    let given = answered(server, &address, &id_only, caller).await?;
                    assert_eq!(given, expected, "{address}");
                }
            }
        }

        // It changes and deletes the agent.
        let address = format!("/api/runbook-agent/{agent}");
        let name = json!({ "name": "core" });
        let changed = ask(server, script, Method::PUT, &address, name).await?;
        assert_eq!(changed.status, StatusCode::OK, "{}", changed.body);
        let item = format!("/api/runner/{agent}/get-item");
        let select = json!({ "select": { "name": true } });
        let (_, read) = answered(server, &item, &select, &script).await?;
        assert_eq!(read["name"], "core", "{read}");
        let deleted = ask(server, script, Method::DELETE, &address, json!({})).await?;
        assert_eq!(deleted.status, StatusCode::OK, "{}", deleted.body);
        let (_, left) = answered(server, "/api/runner/count", &json!({}), &script).await?;
        assert_eq!(left["count"], 0, "{left}");

        // A name that only begins alike is nobody's.
        for other in [
            "/api/runbook-agents/get-list",
            "/api/runbook-agent-jobs/count",
        ] {
            let answer = post_json(server, other, &json!({}), &script).await?;
            assert_eq!(answer.status, StatusCode::NOT_FOUND, "{other}");
        }
        Ok(())
    })
}
