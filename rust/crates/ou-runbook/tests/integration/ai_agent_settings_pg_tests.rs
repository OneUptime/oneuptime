//! What AI may do in a cluster or on a resource once its AI agent says what it was told where it
//! runs, and what the feed says of it, held to what Node's own code did with the same rows
//! (`tests/fixtures/ai_agent_settings.json`, recorded from `KubernetesAiAgentService` and
//! `ResourceAiAgentService` at 18.8.0).

use super::in_cluster_runner_registration_pg_tests::{Project, Server};
use axum::http::StatusCode;
use ou_jobs::PgJobQueue;
use ou_runbook::pg_store::deterministic_resource_uuid;
use serde_json::{json, Value};
use sqlx::{AssertSqlSafe, PgPool};
use std::error::Error;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

const RECORDED: &str = include_str!("../fixtures/ai_agent_settings.json");
/// The id of the agent, and the identity of an XCP-ng pool, in the recording.
const RECORDED_AGENT: &str = "5b1f0a0e-00aa-4c1e-9a1e-0000000000a1";
const RECORDED_POOL: &str = "5b1f0a0e-00aa-4c1e-9a1e-0000000000c1";
const CLUSTER: &str = "KubernetesCluster";

/// The table of the places of `kind`, what an agent calls one, and the columns that say so.
fn known_as(kind: &str) -> (&str, &'static str, Value) {
    let of_a_cloud = |provider: &str| {
        let row = json!({ "provider": provider, "accountId": "one_1" });
        ("CloudAccount", "one_1", row)
    };
    match kind {
        CLUSTER => (kind, "prod_eu", json!({ "clusterIdentifier": "prod_eu" })),
        "Host" | "DockerHost" | "PodmanHost" => {
            (kind, "one_1", json!({ "hostIdentifier": "one_1" }))
        }
        "DatabaseServer" => {
            let row = json!({ "databaseIdentifier": "one_1", "dbSystem": "postgresql" });
            (kind, "one_1", row)
        }
        "XcpNgPool" => {
            let row = json!({ "poolIdentifier": RECORDED_POOL });
            (kind, RECORDED_POOL, row)
        }
        "AwsAccount" => of_a_cloud("aws"),
        "AzureSubscription" => of_a_cloud("azure"),
        "GoogleCloudProject" => of_a_cloud("gcp"),
        _ => (kind, "one_1", json!({})),
    }
}

/// A cluster or a resource with its agent.
struct Place<'a> {
    server: &'a Server,
    pool: &'a PgPool,
    project: Project,
    kind: &'a str,
    table: &'a str,
    identity: &'static str,
    /// Its agent's id and key, once it registered.
    agent: Option<(Value, Value)>,
}

impl<'a> Place<'a> {
    async fn new(server: &'a Server, pool: &'a PgPool, kind: &'a str) -> TestResult<Self> {
        let (table, identity, _) = known_as(kind);
        Ok(Self {
            server,
            pool,
            project: server.project().await?,
            kind,
            table,
            identity,
            agent: None,
        })
    }

    /// OneUptime sees the place.
    async fn is_seen(&self) -> TestResult {
        let (_, _, mut row) = known_as(self.kind);
        row["version"] = json!(1);
        row["projectId"] = json!(self.project.id);
        row["name"] = json!(self.identity);
        if self.table != "CloudAccount" {
            row["slug"] = json!(Uuid::new_v4().simple().to_string());
        }
        let columns = row.as_object().ok_or("no row")?.keys();
        let columns: Vec<String> = columns.map(|column| format!("\"{column}\"")).collect();
        let (table, columns) = (self.table, columns.join(", "));
        sqlx::query(AssertSqlSafe(format!(
            r#"INSERT INTO "{table}" ({columns})
               SELECT {columns} FROM jsonb_populate_record(NULL::"{table}", $1)"#
        )))
        .bind(row)
        .execute(self.pool)
        .await?;
        Ok(())
    }

    /// OneUptime does not have the place, and its agent stands for it as on an older server.
    async fn is_not_seen(&self) -> TestResult {
        let table = self.table;
        for table in [format!("{table}Feed"), table.to_string()] {
            sqlx::query(AssertSqlSafe(format!(
                r#"DELETE FROM "{table}" WHERE "projectId" = $1"#
            )))
            .bind(self.project.id)
            .execute(self.pool)
            .await?;
        }
        let made_up = deterministic_resource_uuid(self.project.id, self.kind, self.identity);
        sqlx::query(r#"UPDATE "ResourceAiAgent" SET "resourceId" = $2 WHERE "projectId" = $1"#)
            .bind(self.project.id)
            .bind(made_up)
            .execute(self.pool)
            .await?;
        Ok(())
    }

    /// Lets AI do there what `now` says, with an empty feed.
    async fn allows(&self, now: &Value) -> TestResult {
        let table = self.table;
        sqlx::query(AssertSqlSafe(format!(
            r#"UPDATE "{table}"
               SET "isAiInvestigationEnabled" = $2, "aiRemediationMode" = $3,
                   "aiAccessConfiguredAt" = CASE WHEN $4 THEN now() - interval '1 day' END
               WHERE "projectId" = $1"#
        )))
        .bind(self.project.id)
        .bind(now["investigation"].as_bool())
        .bind(now["fixes"].as_str())
        .bind(now["isChosen"].as_bool())
        .execute(self.pool)
        .await?;
        sqlx::query(AssertSqlSafe(format!(
            r#"DELETE FROM "{table}Feed" WHERE "projectId" = $1"#
        )))
        .bind(self.project.id)
        .execute(self.pool)
        .await?;
        Ok(())
    }

    /// The agent registers, showing the key it holds, or checks in, and is answered `OK`.
    async fn hears(&mut self, request: &str, posture: &Value, version: &Value) -> TestResult {
        let mut body = json!({ "agentVersion": version, "posture": posture });
        match (request, &self.agent) {
            ("heartbeat", Some((id, key))) => {
                body["agentId"] = id.clone();
                body["agentKey"] = key.clone();
            }
            (_, agent) => {
                body["previousAgentKey"] = json!(agent.as_ref().map(|(_, key)| key));
                body["clusterName"] = json!(self.identity);
                body["resourceType"] = json!(self.kind);
                body["resourceIdentifier"] = json!(self.identity);
            }
        }
        let agents = match self.kind {
            CLUSTER => "kubernetes-ai-agent-ingest",
            _ => "resource-ai-agent-ingest",
        };
        let uri = format!("/{agents}/{request}");
        let (status, _, answer) = self.server.post(&uri, &self.project, &body).await?;
        assert_eq!(status, StatusCode::OK, "{} {request}: {answer}", self.kind);
        if request == "register" {
            self.agent = Some((answer["agentId"].clone(), answer["agentKey"].clone()));
        }
        Ok(())
    }

    /// What AI may do there, and whether somebody chose that in OneUptime.
    async fn allowed(&self) -> TestResult<Value> {
        let table = self.table;
        Ok(sqlx::query_scalar(AssertSqlSafe(format!(
            r#"SELECT jsonb_build_object('investigation', "isAiInvestigationEnabled",
                        'fixes', "aiRemediationMode",
                        'isChosen', "aiAccessConfiguredAt" IS NOT NULL)
               FROM "{table}" WHERE "projectId" = $1"#
        )))
        .bind(self.project.id)
        .fetch_one(self.pool)
        .await?)
    }

    /// The lines of its feed, in the recording's words.
    async fn feed(&self) -> TestResult<Vec<Value>> {
        let table = self.table;
        let rows: Vec<Value> = sqlx::query_scalar(AssertSqlSafe(format!(
            r#"SELECT to_jsonb(line) FROM "{table}Feed" line WHERE "projectId" = $1"#
        )))
        .bind(self.project.id)
        .fetch_all(self.pool)
        .await?;
        let agent = self.agent.as_ref().and_then(|(id, _)| id.as_str());
        let line = |row: Value| {
            let event = row
                .as_object()?
                .iter()
                .find(|(column, _)| column.ends_with("FeedEventType"));
            let mut line = json!({
                "event": event?.1,
                "colour": row["displayColor"],
                "says": row["feedInfoInMarkdown"],
            });
            if let Some(more) = row["moreInformationInMarkdown"].as_str() {
                line["more"] = json!(more.replace(agent?, RECORDED_AGENT));
            }
            Some(line)
        };
        let lines: Option<Vec<Value>> = rows.into_iter().map(line).collect();
        Ok(lines.ok_or("a line of no kind")?)
    }

    /// Why OneUptime AI is to decide again how to fix what waited for this place, and it alone,
    /// since this was asked last: each cause once, whatever comes of it.
    async fn decided_again_for(&self) -> TestResult<Vec<String>> {
        let table = self.table;
        let id: Uuid = sqlx::query_scalar(AssertSqlSafe(format!(
            r#"SELECT "_id" FROM "{table}" WHERE "projectId" = $1"#
        )))
        .bind(self.project.id)
        .fetch_one(self.pool)
        .await?;
        let place = match self.kind {
            CLUSTER => json!({ CLUSTER: id }),
            _ => json!({ "Resource": id }),
        };
        let queued: Vec<Value> = sqlx::query_scalar(
            r#"WITH queued AS (
                   DELETE FROM "ou_jobs" WHERE payload->>'jobName' = 'AutoRemediation:DecideAgain'
                   RETURNING id, payload->'data' AS data)
               SELECT data FROM queued ORDER BY id"#,
        )
        .fetch_all(self.pool)
        .await?;
        let mut causes = Vec::new();
        for data in queued {
            assert_eq!(data["projectId"], json!(self.project.id), "{data}");
            let cause = data["cause"].as_object().ok_or("no cause")?;
            for (cause, of) in cause {
                assert_eq!(of, &place, "{data}");
                causes.push(cause.clone());
            }
        }
        Ok(causes)
    }

    /// Runs `sql` for its agent, which it calls `agent`.
    async fn change_agent(&self, sql: &str) -> TestResult {
        let agents = match self.kind {
            CLUSTER => "KubernetesAiAgent",
            _ => "ResourceAiAgent",
        };
        let sql = sql.replace("agent", &format!("\"{agents}\""));
        sqlx::query(AssertSqlSafe(format!(r#"{sql} WHERE "projectId" = $1"#)))
            .bind(self.project.id)
            .execute(self.pool)
            .await?;
        Ok(())
    }

    /// What the agent of a cluster says of itself, as its row keeps it.
    async fn posture(&self) -> TestResult<Value> {
        Ok(
            sqlx::query_scalar(r#"SELECT posture FROM "KubernetesAiAgent" WHERE "projectId" = $1"#)
                .bind(self.project.id)
                .fetch_one(self.pool)
                .await?,
        )
    }
}

#[tokio::test]
async fn an_agents_settings_do_what_they_did_on_node() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let server = Server::new(&pool);
    let cases: Vec<Value> = serde_json::from_str(RECORDED)?;
    assert_eq!(cases.len(), 132);
    for case in &cases {
        let kind = case["place"].as_str().ok_or("no place")?;
        let name = format!("{} ({kind}): {}", case["name"], case["posture"]);
        let mut place = Place::new(&server, &pool, kind).await?;
        place.is_seen().await?;
        if case["earlier"].is_object() {
            place
                .hears("register", &case["earlier"], &json!("18.7.0"))
                .await?;
        }
        place.allows(&case["now"]).await?;

        let request = case["request"].as_str().ok_or("no request")?;
        place
            .hears(request, &case["posture"], &case["version"])
            .await?;

        let mut then = case["then"].clone();
        // Nobody chose anything by it.
        then["isChosen"] = case["now"]["isChosen"].clone();
        assert_eq!(place.allowed().await?, then, "{name}");
        let line = case.get("feed").cloned();
        assert_eq!(place.feed().await?, Vec::from_iter(line), "{name}");
        if kind == CLUSTER {
            assert_eq!(place.posture().await?, case["kept"], "{name}");
        }
    }
    Ok(())
}

/// By the time the settings are applied the agent's new key is stored, and its old one opens
/// nothing any more: it gets the key whatever becomes of them.
#[tokio::test]
async fn settings_that_cannot_be_applied_fail_no_registration_and_are_applied_later() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let server = Server::new(&pool);
    let posture = json!({
        "allowWrites": true,
        "aiSettings": { "investigation": true, "fixes": "Automatic", "isConfigured": true },
    });
    for kind in [CLUSTER, "Host"] {
        let mut place = Place::new(&server, &pool, kind).await?;
        place.is_seen().await?;
        sqlx::query(AssertSqlSafe(format!(
            r#"ALTER TABLE "{kind}" ADD CONSTRAINT refuses CHECK ("aiRemediationMode" = 'Disabled')"#
        )))
        .execute(&pool)
        .await?;
        place.hears("register", &posture, &Value::Null).await?;
        place.hears("heartbeat", &posture, &Value::Null).await?;
        assert_eq!(place.allowed().await?["fixes"], "Disabled", "{kind}");
        assert_eq!(place.feed().await?, Vec::<Value>::new(), "{kind}");

        sqlx::query(AssertSqlSafe(format!(
            r#"ALTER TABLE "{kind}" DROP CONSTRAINT refuses"#
        )))
        .execute(&pool)
        .await?;
        for _ in 0..2 {
            place.hears("heartbeat", &posture, &Value::Null).await?;
            assert_eq!(place.allowed().await?["fixes"], "Automatic", "{kind}");
            let lines = place.feed().await?;
            let says: Vec<&str> = lines
                .iter()
                .filter_map(|line| line["says"].as_str())
                .collect();
            assert_eq!(says.len(), 1, "{kind}: {says:?}");
            assert!(
                says[0].contains("fixes Off → Automatic"),
                "{kind}: {says:?}"
            );
        }
    }
    Ok(())
}

/// The resource gets its agent's settings, and its feed says that the agent connected, once
/// OneUptime has seen it.
#[tokio::test]
async fn an_agent_that_registers_before_its_resource_is_seen_is_listened_to_afterwards(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let server = Server::new(&pool);
    let mut place = Place::new(&server, &pool, "Host").await?;
    let posture = json!({
        "allowWrites": true,
        "reachable": true,
        "aiSettings": { "investigation": false, "fixes": "RequireApproval", "isConfigured": true },
    });
    place.hears("register", &posture, &Value::Null).await?;
    place.is_not_seen().await?;
    place.hears("heartbeat", &posture, &Value::Null).await?;
    assert_eq!(place.feed().await?, Vec::<Value>::new());

    place.is_seen().await?;
    // A check-in that says nothing of the agent does: it is known what it said last.
    for said in [&Value::Null, &posture] {
        place.hears("heartbeat", said, &Value::Null).await?;
        assert_eq!(
            place.allowed().await?,
            json!({ "investigation": false, "fixes": "RequireApproval", "isChosen": false })
        );
        let lines = place.feed().await?;
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert_eq!(
            lines[0]["says"],
            "🤖 The Host AI agent connected (can make changes to anything but its protected targets). What AI may do here follows the agent's configuration: investigation off, fixes Ask for approval. Change it with ONEUPTIME_AI_INVESTIGATION and ONEUPTIME_AI_FIXES where the agent runs; the host's AI agent page shows how."
        );
    }
    Ok(())
}

/// Incidents and alerts whose fixes waited for an AI agent go on once it registers, or reports
/// again after it had stopped, and those that found Fixes off once its configuration turns them
/// on. An agent that goes on reporting has nothing decided again.
#[tokio::test]
async fn an_agent_that_connects_has_what_waited_for_it_decided_again() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let server = Server::new(&pool);
    let nothing = Vec::<String>::new();
    let told = |fixes: &str| {
        json!({
            "allowWrites": true,
            "aiSettings": { "investigation": true, "fixes": fixes, "isConfigured": true },
        })
    };
    for kind in [CLUSTER, "DockerHost", "AwsAccount"] {
        let mut place = Place::new(&server, &pool, kind).await?;
        place.is_seen().await?;
        for _ in 0..2 {
            place
                .hears("register", &told("Disabled"), &Value::Null)
                .await?;
            assert_eq!(
                place.decided_again_for().await?,
                ["AgentConnected"],
                "{kind}"
            );
        }
        for said in [&Value::Null, &told("Disabled")] {
            place.hears("heartbeat", said, &Value::Null).await?;
            assert_eq!(place.decided_again_for().await?, nothing, "{kind}");
        }
        // It signed off, or was not heard for a while.
        for stops in [
            r#"UPDATE agent SET "connectionStatus" = 'disconnected'"#,
            r#"UPDATE agent SET "lastAliveAt" = now() - interval '1 hour'"#,
        ] {
            place.change_agent(stops).await?;
            place.hears("heartbeat", &Value::Null, &Value::Null).await?;
            assert_eq!(
                place.decided_again_for().await?,
                ["AgentConnected"],
                "{kind}: {stops}"
            );
        }
        // Its configuration turns Fixes on, changes their mode, and turns them off.
        for (fixes, expected) in [
            ("RequireApproval", vec!["FixesTurnedOn".to_string()]),
            ("RequireApproval", Vec::new()),
            ("Automatic", vec!["FixesTurnedOn".to_string()]),
            ("Disabled", Vec::new()),
        ] {
            place.hears("heartbeat", &told(fixes), &Value::Null).await?;
            assert_eq!(place.allowed().await?["fixes"], fixes, "{kind}");
            assert_eq!(
                place.decided_again_for().await?,
                expected,
                "{kind}: {fixes}"
            );
        }
    }

    // An agent that was online before OneUptime saw its resource is the resource's from then on.
    let mut place = Place::new(&server, &pool, "DockerHost").await?;
    place
        .hears("register", &told("Disabled"), &Value::Null)
        .await?;
    place.is_not_seen().await?;
    sqlx::query(r#"DELETE FROM "ou_jobs""#)
        .execute(&pool)
        .await?;
    place.hears("heartbeat", &Value::Null, &Value::Null).await?;
    let left: i64 = sqlx::query_scalar(r#"SELECT count(*) FROM "ou_jobs""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(left, 0);
    place.is_seen().await?;
    place.hears("heartbeat", &Value::Null, &Value::Null).await?;
    assert_eq!(place.decided_again_for().await?, ["AgentConnected"]);
    Ok(())
}
