//! One AI agent for each resource, against a real PostgreSQL (Node's `admitReRegistration`):
//! another one that does not know the agent's key takes its place when the agent signed off, is
//! offline, or sent nothing for 40 seconds after that one was refused. Until then the agent keeps
//! its place, whatever it does meanwhile, and the refusal is kept for the AI agent page.

use super::in_cluster_runner_registration_pg_tests::{Project, Server};
use axum::http::{header, HeaderMap, StatusCode};
use chrono::{DateTime, Duration, Utc};
use serde_json::{json, Value};
use sqlx::{AssertSqlSafe, PgPool};
use std::error::Error;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

/// The agents of a kind of resource: where they register, how, and where they are kept.
struct Kind {
    ingest: &'static str,
    table: &'static str,
    registration: Value,
}

fn kinds() -> [Kind; 2] {
    [
        Kind {
            ingest: "/kubernetes-ai-agent-ingest",
            table: "KubernetesAiAgent",
            registration: json!({ "clusterName": "prod-1" }),
        },
        Kind {
            ingest: "/resource-ai-agent-ingest",
            table: "ResourceAiAgent",
            registration: json!({ "resourceType": "DockerHost", "resourceIdentifier": "prod-1" }),
        },
    ]
}

/// When an agent was last heard from and another was last refused its place, and why.
type Kept = (Option<DateTime<Utc>>, Option<DateTime<Utc>>, Option<String>);

/// A resource with its AI agent.
struct Scene<'a> {
    pool: &'a PgPool,
    server: Server,
    project: Project,
    kind: Kind,
    /// How the agent signs its requests.
    identity: Value,
}

impl<'a> Scene<'a> {
    async fn new(pool: &'a PgPool, kind: Kind) -> TestResult<Self> {
        let server = Server::new(pool);
        let project = server.project().await?;
        let mut scene = Self {
            pool,
            server,
            project,
            kind,
            identity: Value::Null,
        };
        scene.is_let_in(json!({})).await?;
        Ok(scene)
    }

    /// Another agent of the resource registers, and says `more` of itself.
    async fn registers(&self, more: Value) -> TestResult<(StatusCode, HeaderMap, Value)> {
        let mut body = self.kind.registration.clone();
        for (field, value) in more.as_object().into_iter().flatten() {
            body[field] = value.clone();
        }
        let uri = format!("{}/register", self.kind.ingest);
        self.server.post(&uri, &self.project, &body).await
    }

    /// Another agent registers and is the resource's from now on.
    async fn is_let_in(&mut self, more: Value) -> TestResult {
        let (status, _, answer) = self.registers(more).await?;
        assert_eq!(status, StatusCode::OK, "{}: {answer}", self.kind.table);
        if let Some(before) = self.identity.get("agentId") {
            assert_eq!(answer["agentId"], *before, "{}", self.kind.table);
            assert_ne!(answer["agentKey"], self.identity["agentKey"]);
            // The one it replaces is no longer listened to.
            assert_eq!(self.sends("heartbeat").await?, StatusCode::UNAUTHORIZED);
        }
        self.identity = json!({ "agentId": answer["agentId"], "agentKey": answer["agentKey"] });
        Ok(())
    }

    /// Another agent registers and is refused: in how many seconds it may ask again.
    async fn is_refused(&self) -> TestResult<i64> {
        let (status, headers, answer) = self.registers(json!({})).await?;
        let table = self.kind.table;
        assert_eq!(status, StatusCode::FORBIDDEN, "{table}: {answer}");
        assert_eq!(answer["reason"], "previous_instance_online", "{table}");
        let seconds = answer["retryAfterSeconds"].as_i64().ok_or("no seconds")?;
        let header = headers[header::RETRY_AFTER].to_str()?;
        assert_eq!(header, seconds.to_string(), "{table}");
        Ok(seconds)
    }

    /// The agent sends one of its requests.
    async fn sends(&self, request: &str) -> TestResult<StatusCode> {
        let uri = format!("{}/{request}", self.kind.ingest);
        let (status, ..) = self
            .server
            .post(&uri, &self.project, &self.identity)
            .await?;
        Ok(status)
    }

    /// All that is kept of the agent happened `seconds` earlier.
    async fn passes(&self, seconds: i32) -> TestResult {
        sqlx::query(AssertSqlSafe(format!(
            r#"UPDATE "{}" SET "lastAliveAt" = "lastAliveAt" - make_interval(secs => $1),
                 "lastRefusedRegistrationAt" = "lastRefusedRegistrationAt" - make_interval(secs => $1)
               WHERE "projectId" = $2"#,
            self.kind.table
        )))
        .bind(f64::from(seconds))
        .bind(self.project.id)
        .execute(self.pool)
        .await?;
        Ok(())
    }

    async fn kept(&self) -> TestResult<Kept> {
        Ok(sqlx::query_as(AssertSqlSafe(format!(
            r#"SELECT "lastAliveAt", "lastRefusedRegistrationAt", "lastRefusedRegistrationReason"
               FROM "{}" WHERE "projectId" = $1"#,
            self.kind.table
        )))
        .bind(self.project.id)
        .fetch_one(self.pool)
        .await?)
    }
}

#[tokio::test]
async fn an_agent_that_is_heard_from_keeps_its_place() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    for kind in kinds() {
        let table = kind.table;
        let scene = Scene::new(&pool, kind).await?;
        let job = format!("job/{}/heartbeat", Uuid::new_v4());
        // It waited for work or ran a command for two minutes, and sent no heartbeat.
        for request in ["claim-next-job", &job, "heartbeat"] {
            scene.passes(120).await?;
            let (alive_at, ..) = scene.kept().await?;
            assert_eq!(scene.is_refused().await?, 41, "{table}");
            let (still_alive_at, refused_at, reason) = scene.kept().await?;
            assert_eq!(still_alive_at, alive_at, "{table}");
            assert_eq!(reason.as_deref(), Some("previous_instance_online"));
            let refused_at = refused_at.ok_or("no refusal is kept")?;
            assert!(Utc::now() - refused_at < Duration::seconds(30), "{table}");

            // Asking again does not move the time it has to answer.
            scene.passes(20).await?;
            let seconds = scene.is_refused().await?;
            assert!((1..=21).contains(&seconds), "{table}: {seconds}");
            let (_, asked_at, _) = scene.kept().await?;
            assert_eq!(asked_at, Some(refused_at - Duration::seconds(20)));

            // Whatever it sends is an answer, and the next refusal asks it anew.
            let status = scene.sends(request).await?;
            assert_ne!(status, StatusCode::UNAUTHORIZED, "{table}: {request}");
            scene.passes(60).await?;
            assert_eq!(scene.is_refused().await?, 41, "{table}: {request}");
            scene.sends(request).await?;
        }
    }
    Ok(())
}

#[tokio::test]
async fn an_agent_that_is_gone_gives_its_place_up() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    for kind in kinds() {
        let mut scene = Scene::new(&pool, kind).await?;
        // It stopped without a word: 40 seconds after another was refused.
        scene.is_refused().await?;
        scene.passes(30).await?;
        scene.is_refused().await?;
        scene.passes(11).await?;
        scene.is_let_in(json!({})).await?;
        // The new one holds the place like any other.
        scene.is_refused().await?;

        // At once: with its key, when it signed off, and when it is offline.
        let its_key = scene.identity["agentKey"].clone();
        scene
            .is_let_in(json!({ "previousAgentKey": its_key }))
            .await?;
        assert_eq!(scene.sends("disconnect").await?, StatusCode::OK);
        scene.is_let_in(json!({})).await?;
        scene.passes(6 * 60).await?;
        scene.is_let_in(json!({})).await?;
        scene.is_refused().await?;
    }
    Ok(())
}
