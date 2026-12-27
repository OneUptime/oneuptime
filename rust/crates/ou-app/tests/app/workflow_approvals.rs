//! What a workflow waits for somebody to approve is in PostgreSQL on every server (#18762): it is
//! still asked after the server was given a Valkey, and what an older release keeps in one is
//! taken over from there. Whichever server is answered, that counts once, and the run goes on
//! with it.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use axum::Router;
use chrono::Utc;
use ou_admin::fleet_processes::{process_seen_now, FLEET_PROCESSES_KEY};
use ou_app::features::Composition;
use ou_cache::{CacheBackend, CacheStructures};
use ou_workflow::{ApprovalDecision, ApprovalStore, ValkeyApprovalStorage};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::kept_beside_valkey::{
    database_of_its_own, made_by_an_older_release, server, valkey_itself,
};
use crate::support::{
    get, on_a_stack_of_its_own, post_json, signed_in_owner, Answer, Services, TestResult, LIMIT,
};

/// A workflow that asks for an approval and says which way it went on.
fn graph() -> Value {
    let step = |id: &str, component: &str, settings: Value| {
        json!({ "id": id, "type": "node", "position": { "x": 0, "y": 0 }, "data": {
            "id": id,
            "nodeType": "Node",
            "componentType": if component == "manual" { "Trigger" } else { "Component" },
            "metadataId": component,
            "arguments": settings,
        }})
    };
    let connection = |from: &str, output: &str, to: &str| {
        json!({
            "id": format!("{from}-{to}"),
            "source": from,
            "sourceHandle": output,
            "target": to,
            "targetHandle": "in",
        })
    };
    let asked = json!({ "title": "Roll out 1.5", "summary": "To every region" });
    json!({
        "nodes": [
            step("start", "manual", json!({})),
            step("ask", "request-approval", asked),
            step("yes", "log", json!({ "value": "It went ahead" })),
            step("no", "log", json!({ "value": "It was stopped" })),
            step("late", "log", json!({ "value": "Nobody answered" })),
        ],
        "edges": [
            connection("start", "success", "ask"),
            connection("ask", "approved", "yes"),
            connection("ask", "rejected", "no"),
            connection("ask", "timed-out", "late"),
        ],
    })
}

/// A run that waits for `person`, who owns its project, to approve it.
struct Waiting {
    person: String,
    project: String,
    cookie: String,
    /// The request, as their inbox shows it.
    request: Value,
}

impl Waiting {
    /// On a server without a Valkey, which is stopped then.
    async fn asked(services: &Services, pool: &PgPool) -> TestResult<Self> {
        let first = server(services, None).await?;
        let (routes, _) = first.mount().await?;
        let [person, project, workflow] = [(); 3].map(|()| Uuid::new_v4());
        let mut waiting = Self {
            person: person.to_string(),
            project: project.to_string(),
            cookie: signed_in_owner(pool, &first.env, person, project).await?,
            request: Value::Null,
        };
        sqlx::query(
            r#"INSERT INTO "Workflow" ("_id", "version", "projectId", "name", "slug", "isEnabled",
                   "isArchived", "triggerId", "graph")
               VALUES ($1, 1, $2, 'Deploy', $1::text, true, false, 'manual', $3)"#,
        )
        .bind(workflow)
        .bind(project)
        .bind(graph())
        .execute(pool)
        .await?;
        let path = format!("/workflow/manual/run/{workflow}");
        let started = post_json(&routes, &path, &json!({}), &waiting.headers()).await?;
        assert_eq!(started.status, StatusCode::OK, "{}", started.body);
        let since = Instant::now();
        while waiting.request.is_null() {
            assert!(since.elapsed() < LIMIT, "nothing is asked");
            tokio::time::sleep(Duration::from_millis(50)).await;
            waiting.request = waiting.shown(&routes).await?.pop().unwrap_or_default();
        }
        stop(first).await;
        Ok(waiting)
    }

    fn headers(&self) -> [(&str, &str); 2] {
        [
            ("cookie", self.cookie.as_str()),
            ("tenantid", self.project.as_str()),
        ]
    }

    /// The requests that the inbox shows them.
    async fn shown(&self, routes: &Router) -> TestResult<Vec<Value>> {
        let path = "/api/unified-approval/pending";
        let answer = get(routes, path, &self.headers()).await?;
        assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
        let mut listing = answer.json()?;
        let unread = listing["degradedEngines"].to_string();
        assert!(!unread.contains("Workflow"), "{listing}");
        Ok(serde_json::from_value(listing["items"].take())?)
    }

    async fn approve(&self, routes: &Router) -> TestResult<Answer> {
        let decision = json!({
            "engine": "Workflow",
            "sourceRecordId": self.request["sourceRecordId"],
            "action": "Approve",
            "planFingerprint": self.request["planFingerprint"],
        });
        let path = "/api/unified-approval/decide";
        post_json(routes, path, &decision, &self.headers()).await
    }

    /// Waits until the run has gone on, which it does as somebody approved it.
    async fn went_ahead(&self, pool: &PgPool) -> TestResult {
        let since = Instant::now();
        loop {
            let (status, logs): (String, String) = sqlx::query_as(
                r#"SELECT "workflowStatus"::text, COALESCE("logs", '') FROM "WorkflowLog"
                   WHERE "projectId" = $1::uuid"#,
            )
            .bind(&self.project)
            .fetch_one(pool)
            .await?;
            if status == "Success" {
                assert!(logs.contains("It went ahead"), "{logs}");
                assert!(!logs.contains("Nobody answered"), "{logs}");
                return Ok(());
            }
            assert!(since.elapsed() < LIMIT, "{status}: {logs}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

async fn stop(server: Composition) {
    server.gate.begin_shutdown();
    server.drain_background_tasks(Duration::from_secs(5)).await;
}

/// One server has the Valkey already and one has not, and both are answered at the same moment.
#[test]
fn an_approval_is_still_asked_after_the_server_was_given_a_valkey() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let pool = services.db.connect().await?;
        let waiting = Waiting::asked(&services, &pool).await?;
        let with = server(&services, Some(0)).await?;
        let without = server(&services, None).await?;
        let (with_routes, _) = with.mount().await?;
        let (without_routes, _) = without.mount().await?;
        let asked = std::slice::from_ref(&waiting.request);
        for routes in [&with_routes, &without_routes] {
            assert_eq!(waiting.shown(routes).await?, asked);
        }

        let answers = tokio::join!(
            waiting.approve(&with_routes),
            waiting.approve(&without_routes)
        );
        let answers = [answers.0?, answers.1?];
        let taken = answers
            .iter()
            .filter(|answer| answer.status == StatusCode::OK);
        assert_eq!(taken.count(), 1, "{answers:?}");
        waiting.went_ahead(&pool).await?;
        for routes in [&with_routes, &without_routes] {
            assert_eq!(waiting.shown(routes).await?, Vec::<Value>::new());
        }
        stop(with).await;
        stop(without).await;
        pool.close().await;
        Ok(())
    })
}

/// Such a release kept what is asked in Valkey alone. While one of its servers runs, it knows what
/// is answered here. Then the request is taken over, with the time it has left.
#[test]
fn an_approval_that_an_older_release_asked_for_is_answered_once() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let pool = services.db.connect().await?;
        made_by_an_older_release(&pool).await?;
        let number = database_of_its_own().await?;
        let valkey = valkey_itself(number).await?;
        let older = process_seen_now("app", "web-1", Some("18.7.6"), None, None, Utc::now());
        let older = older.ok_or("no process")?;
        for an_older_one_runs in [true, false] {
            let waiting = Waiting::asked(&services, &pool).await?;
            let kept: Vec<(String, String, f64)> = sqlx::query_as(
                r#"DELETE FROM "ou_workflow_approvals"
                   RETURNING "key", "value", EXTRACT(EPOCH FROM "expires_at" - NOW())::float8"#,
            )
            .fetch_all(&pool)
            .await?;
            assert_eq!(kept.len(), 2, "the request and the list: {kept:?}");
            for (key, value, left) in &kept {
                let left = Duration::from_secs_f64(*left);
                valkey.set(key, value.clone(), left).await?;
            }
            if an_older_one_runs {
                let entry = serde_json::to_string(&older)?;
                valkey
                    .hash_set_with_expiry(FLEET_PROCESSES_KEY, &older.field(), &entry, LIMIT * 4)
                    .await?;
            }

            let next = server(&services, Some(number)).await?;
            let (routes, _) = next.mount().await?;
            let asked = std::slice::from_ref(&waiting.request);
            assert_eq!(waiting.shown(&routes).await?, asked);
            let answer = waiting.approve(&routes).await?;
            assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);

            let there = ApprovalStore::new(Arc::new(ValkeyApprovalStorage::new(&valkey)));
            let id = waiting.request["sourceRecordId"].as_str();
            let no = ApprovalDecision {
                project_id: &waiting.project,
                approval_id: id.ok_or("the request has no id")?,
                actor_user_id: &waiting.person,
                approve: false,
                reason: None,
                plan_fingerprint: None,
            };
            let refused = there.record_decision(&no, Utc::now()).await;
            let refused = refused.err().ok_or("it is answered twice")?.to_string();
            let why = if an_older_one_runs {
                "no longer pending"
            } else {
                "not found"
            };
            assert!(refused.contains(why), "{refused}");
            waiting.went_ahead(&pool).await?;
            assert_eq!(waiting.shown(&routes).await?, Vec::<Value>::new());
            stop(next).await;
            for (key, ..) in &kept {
                valkey.delete(key).await?;
            }
            valkey
                .hash_delete(FLEET_PROCESSES_KEY, &[older.field()])
                .await?;
        }
        pool.close().await;
        Ok(())
    })
}
