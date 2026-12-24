//! A runbook's steps are one list that is saved as it is sent, so two steps of one that was saved
//! before a save looked at their IDs may have the same, or none. Its runs go right as it stands
//! (#18622): each step is sent to its Runner and shows what that Runner answered, and a person
//! completes or skips the step they see.

use crate::run_access_pg_tests::row;
use crate::runs_at_work_tests::{database, runner, Server, TestResult};
use axum::body::Body;
use axum::http::{request, Request, StatusCode};
use chrono::Utc;
use http_body_util::BodyExt as _;
use ou_runbook::{generate_webhook_secret_key, Runbook, RunbookExecutionStatus};
use serde_json::{json, Value};
use sqlx::PgPool;
use tower::ServiceExt as _;
use uuid::Uuid;

/// The IDs two steps were saved with; `null` for a step without one. A step's job keeps the first
/// 100 characters of its ID.
fn saved_ids() -> [[Value; 2]; 4] {
    let alike = "a".repeat(100);
    [
        [json!("step"), json!("step")],
        [Value::Null, Value::Null],
        [json!(1), json!("1")],
        [json!(format!("{alike}1")), json!(format!("{alike}2"))],
    ]
}

/// `steps` as they were saved with `ids`.
fn saved_with(ids: &[Value; 2], mut steps: [Value; 2]) -> Value {
    for (step, id) in steps.iter_mut().zip(ids) {
        if !id.is_null() {
            step["id"] = id.clone();
        }
    }
    json!(steps)
}

struct Project {
    pool: PgPool,
    server: Server,
    id: Uuid,
    person: Uuid,
}

impl Project {
    async fn new(pool: PgPool, id: Uuid) -> TestResult<Self> {
        let person = json!({ "name": "Someone", "email": "someone@example.com", "slug": "one" });
        Ok(Self {
            person: row(&pool, "User", person).await?,
            server: Server::new(&pool, "server").await?,
            pool,
            id,
        })
    }

    async fn post(&self, path: String) -> TestResult<Value> {
        self.send(self.of_the_person(Request::post(path))).await
    }

    fn of_the_person(&self, request: request::Builder) -> request::Builder {
        request
            .header("x-user-id", self.person.to_string())
            .header("x-project-id", self.id.to_string())
            .header("x-permissions", "runbook:execute")
    }

    async fn send(&self, request: request::Builder) -> TestResult<Value> {
        let router = self.server.state.router();
        let response = router.oneshot(request.body(Body::empty())?).await?;
        let status = response.status();
        let answer = response.into_body().collect().await?.to_bytes();
        let answer: Value = serde_json::from_slice(&answer)?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        Ok(answer)
    }

    /// Starts a run of a runbook that holds `steps`, the way `started_by` starts one: a person and
    /// a webhook ask the server for it, a schedule and a rule write its row themselves.
    async fn start(&self, steps: &Value, started_by: &str) -> TestResult<Uuid> {
        let key = generate_webhook_secret_key();
        let runbook = Runbook {
            id: Uuid::new_v4(),
            project_id: self.id,
            name: "Recover the API".to_owned(),
            is_enabled: true,
            is_webhook_enabled: true,
            webhook_secret_key: Some(key.clone()),
            steps: Vec::new(),
            next_scheduled_run_at: None,
            schedule_interval_secs: None,
        };
        self.server.state.store().upsert_runbook(&runbook).await?;
        sqlx::query(r#"UPDATE "Runbook" SET "steps" = $2 WHERE "_id" = $1"#)
            .bind(runbook.id)
            .bind(steps)
            .execute(&self.pool)
            .await?;
        let answer = match started_by {
            "Manual" => self.post(format!("/runbook/run/{}", runbook.id)).await?,
            "Webhook" => {
                let address = format!("/runbook/webhook/{}/{key}", runbook.id);
                self.send(Request::post(address)).await?
            }
            _ => {
                let states: Vec<Value> = steps
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|step| json!({ "step": step, "status": "Pending", "runnerJobId": null }))
                    .collect();
                let run = json!({
                    "projectId": self.id, "runbookId": runbook.id,
                    "runbookNameSnapshot": runbook.name, "status": "Scheduled",
                    "triggerType": started_by, "stepExecutions": states,
                });
                return row(&self.pool, "RunbookExecution", run).await;
            }
        };
        Ok(answer["runbookExecutionId"]
            .as_str()
            .ok_or("no run")?
            .parse()?)
    }

    /// Has a worker take the run as far as it goes.
    async fn go_on(&self, run: Uuid) -> TestResult<RunbookExecutionStatus> {
        let engine = self.server.state.engine();
        Ok(engine.run_execution(run, Utc::now()).await?.status)
    }

    /// `field` of each step of the run, as its page shows it.
    async fn shown(&self, run: Uuid, field: &str) -> TestResult<Vec<Value>> {
        let row = self.server.row(run).await?;
        let states = row["stepExecutions"].as_array().ok_or("no steps")?;
        Ok(states.iter().map(|state| state[field].clone()).collect())
    }
}

#[tokio::test]
async fn each_step_is_sent_to_its_runner_and_shows_what_that_answered() -> TestResult {
    let (_db, pool, project) = ou_testkit::or_skip!(database().await?);
    let project = Project::new(pool, project).await?;
    let runner = runner(&project.server, project.id).await?;
    let bash = |title: &str| {
        json!({
            "title": title, "type": "Bash", "continueOnFailure": true,
            "config": { "script": format!("run {title}"), "agentId": runner },
        })
    };
    for ids in saved_ids() {
        // Whether the first step fails, the second is sent all the same.
        for (started_by, first_ends) in [
            ("Manual", "Completed"),
            ("Webhook", "Failed"),
            ("Schedule", "Completed"),
            ("Rule", "Failed"),
        ] {
            let steps = saved_with(&ids, [bash("diagnostics"), bash("failover")]);
            let run = project.start(&steps, started_by).await?;
            for (title, ends, shown) in [
                ("diagnostics", first_ends, ["Running", "Pending"]),
                ("failover", "Completed", [first_ends, "Running"]),
            ] {
                let waits = project.go_on(run).await?;
                assert_eq!(waits, RunbookExecutionStatus::WaitingOnRunner, "{ids:?}");
                assert_eq!(project.shown(run, "status").await?, shown, "{ids:?}");
                let asked = project
                    .server
                    .answer_runner(runner, "claim-next-job", json!({}))
                    .await?;
                assert_eq!(asked["job"]["script"], format!("run {title}"), "{ids:?}");
                let job = asked["job"]["jobId"].as_str().ok_or("no job")?;
                let result = json!({
                    "success": ends == "Completed", "output": format!("did {title}"),
                    "exitCode": i32::from(ends != "Completed"),
                });
                project
                    .server
                    .answer_runner(runner, &format!("job/{job}/result"), result)
                    .await?;
            }
            let ended = project.go_on(run).await?;
            assert_eq!(ended, RunbookExecutionStatus::Completed, "{ids:?}");
            let statuses = project.shown(run, "status").await?;
            assert_eq!(statuses, [first_ends, "Completed"], "{ids:?}");
            let outputs = project.shown(run, "output").await?;
            assert_eq!(outputs, ["did diagnostics", "did failover"], "{ids:?}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn each_manual_step_is_completed_or_skipped_by_the_id_it_is_shown_with() -> TestResult {
    let (_db, pool, project) = ou_testkit::or_skip!(database().await?);
    let project = Project::new(pool, project).await?;
    for ids in saved_ids() {
        for started_by in ["Manual", "Webhook", "Schedule", "Rule"] {
            let steps =
                ["Check", "Confirm"].map(|title| json!({ "title": title, "type": "Manual" }));
            let run = project.start(&saved_with(&ids, steps), started_by).await?;
            for (step, action) in [(0, "complete"), (1, "skip")] {
                let waits = project.go_on(run).await?;
                assert_eq!(waits, RunbookExecutionStatus::WaitingForManualStep);
                let steps = project.shown(run, "step").await?;
                let id = steps[step]["id"].as_str().ok_or("no ID")?;
                let path = format!("/runbook/execution/{run}/step/{id}/{action}");
                project.post(path).await?;
            }
            let ended = project.go_on(run).await?;
            assert_eq!(ended, RunbookExecutionStatus::Completed, "{ids:?}");
            let statuses = project.shown(run, "status").await?;
            assert_eq!(statuses, ["Completed", "Skipped"], "{ids:?}");
        }
    }
    Ok(())
}
