//! What a probe found for one step of a "Test Monitor" run: judged by that step's criteria and
//! kept with the test, for the people who look at its result (the `monitor-test` jobs of Node's
//! `ProcessProbeIngest`).

use async_trait::async_trait;
use chrono::{SecondsFormat, Utc};
use ou_monitor::criteria::stored_id;
use ou_monitor::evaluator::PgMonitorEvaluator;
use ou_monitor::evidence_redaction::{
    configured_destination_of_step, find_check_step, to_stored_check,
};
use ou_monitor::incoming_request::to_storable_json;
use ou_monitor::url_in_text::write_probe_response;
use ou_workers::cron::{HandlerError, WorkerJobContext, WorkerJobHandler};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::borrow::Cow;
use uuid::Uuid;

/// The project, the monitor, the monitor's type and its steps, as the test was written.
type TestedMonitor = (Uuid, Option<Uuid>, String, Option<Value>);

pub(super) struct ProbeMonitorTestConsumer {
    pub(super) pool: PgPool,
    pub(super) evaluator: PgMonitorEvaluator,
}

impl std::fmt::Debug for ProbeMonitorTestConsumer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProbeMonitorTestConsumer")
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl WorkerJobHandler for ProbeMonitorTestConsumer {
    async fn run(&self, ctx: WorkerJobContext) -> Result<(), HandlerError> {
        let body = ctx.payload.get("data").unwrap_or(&ctx.payload);
        let id = |field: &str| Uuid::parse_str(body.get(field)?.as_str()?).ok();
        let (Some(probe_id), Some(test_id)) = (id("probeId"), id("testId")) else {
            return Ok(());
        };
        let now = Utc::now();
        let payload = body.get("payload").unwrap_or(body);
        let mut check = payload
            .get("probeMonitorResponse")
            .unwrap_or(payload)
            .clone();
        if let Some(check) = check.as_object_mut() {
            check.remove("probeKey");
            check
                .entry("monitoredAt")
                .or_insert_with(|| json!(now.to_rfc3339()));
        }

        // A probe from before 18.0.0 names the whole URL in what it says of a failure.
        write_probe_response(&mut check);

        let failed = |error: sqlx::Error| HandlerError::caused_by(&error);
        let test: Option<TestedMonitor> = sqlx::query_as(
            r#"SELECT "projectId", "monitorId", "monitorType", "monitorSteps"
               FROM "MonitorTest"
               WHERE "_id" = $1
                 AND "probeId" = $2
                 AND "deletedAt" IS NULL"#,
        )
        .bind(test_id)
        .bind(probe_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        let Some((project_id, monitor_id, monitor_type, steps)) = test else {
            tracing::warn!(
                %probe_id,
                %test_id,
                "a probe sent a result for a monitor test that was not handed to it or no longer exists; nothing was recorded"
            );
            return Ok(());
        };
        let steps = steps.unwrap_or_default();

        // What the check carries of the secrets it ran with is hidden before its criteria
        // read it or its result is kept (`MonitorCheckSecretValues.hideInMonitorTestCheck`).
        check = self
            .evaluator
            .hide_monitor_test_secret_values(
                (test_id, probe_id),
                project_id,
                monitor_id,
                &steps,
                &check,
            )
            .await
            .map_err(|e| HandlerError::caused_by(&e))?;
        // A probe that cannot ping reports what a connection to the host told it instead.
        check = self
            .evaluator
            .read_without_ping(probe_id, Cow::Owned(check), None)
            .await
            .into_owned();

        // A probe names the step by an id object, `{"_type": "ObjectID", "value": ...}`. A result
        // for a step the test does not have is not judged by another step's criteria.
        let step_id = stored_id(check.get("monitorStepId"));
        let step = step_id
            .as_deref()
            .and_then(|step_id| find_check_step(&steps, step_id));
        if !steps.is_null() && (step.is_some() || step_id.is_none()) {
            let evaluation = self
                .evaluator
                .evaluate_monitor_test_response(
                    project_id,
                    monitor_id.unwrap_or(test_id),
                    &monitor_type,
                    &steps,
                    step_id.as_deref(),
                    &check,
                    now,
                )
                .await;
            match (check.as_object_mut(), evaluation) {
                (Some(check), Ok(Value::Object(evaluation))) => check.extend(evaluation),
                (_, Ok(_)) => {}
                (_, Err(err)) => tracing::warn!(
                    %test_id,
                    error = %err,
                    "the criteria of a monitor test could not be judged; its result is kept without them"
                ),
            }
        }

        // Everybody who may read the project's monitors may read it: masked as the monitor's logs
        // are, with the destination its step was written with. Its content is kept, for that is
        // what a test is run to see (`MonitorRecordEvidence.toStoredTestResult`).
        let destination = step.and_then(configured_destination_of_step);
        let masked = to_stored_check(&check, None, destination.as_deref(), true, true);
        let mut result = to_storable_json(&masked);
        if let Some(result) = result.as_object_mut() {
            let monitored_at = now.to_rfc3339_opts(SecondsFormat::Millis, true);
            result.insert("monitoredAt".to_string(), json!(monitored_at));
        }
        let step_key = step_id.as_deref().unwrap_or("default");

        // One statement, so that the answers of two steps at the same moment are both kept.
        sqlx::query(
            r#"UPDATE "MonitorTest"
               SET "monitorStepProbeResponse" = COALESCE("monitorStepProbeResponse", '{}'::jsonb) || $2::jsonb,
                   "isInQueue" = FALSE,
                   "testedAt" = NOW(),
                   "updatedAt" = NOW(),
                   "version" = "version" + 1
               WHERE "_id" = $1
                 AND "probeId" = $3
                 AND "deletedAt" IS NULL"#,
        )
        .bind(test_id)
        .bind(json!({ step_key: result }))
        .bind(probe_id)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core_domain;
    use crate::database::AppDatabase;
    use crate::datastores::Datastores;
    use crate::edition::decide;
    use axum::body::Body;
    use axum::http::Request;
    use axum::Router;
    use http_body_util::BodyExt;
    use ou_base_api::InMemoryAuthResolver;
    use ou_cache::CacheBackend;
    use ou_config::{AppConfig, EnvSource};
    use ou_db_pg::metadata::find_table;
    use ou_db_pg::{
        extract_uuid, DbError, InteractionProps, UserPermission, UserTenantAccessPermission,
    };
    use ou_monitor::evaluator::CoreStatusWriter;
    use ou_monitor::records::MonitorRecords;
    use ou_testkit::TestPgDatabase;
    use ou_workers::execution::JobDeadline;
    use ou_workers::queues::QueueName;
    use ou_workers::PgQueueBackend;
    use ou_workflow::principal::{RunAsGrant, RunPrincipal};
    use std::sync::Arc;
    use std::time::Duration;
    use tower::ServiceExt;

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

    /// The two steps of the monitor under test, and the criteria each is judged by.
    const UP: &str = "7d1f0c52-6b0e-4a57-9a55-0c5b1f0d1a01";
    const DOWN: &str = "7d1f0c52-6b0e-4a57-9a55-0c5b1f0d1a02";
    const UP_IS_ONLINE: &str = "7d1f0c52-6b0e-4a57-9a55-0c5b1f0d1b01";
    const DOWN_IS_OFFLINE: &str = "7d1f0c52-6b0e-4a57-9a55-0c5b1f0d1b02";

    /// A server with a project and a probe, which has registered itself.
    struct World {
        _db: TestPgDatabase,
        pool: PgPool,
        database: AppDatabase,
        cache: Arc<dyn CacheBackend>,
        routes: Router,
        consumer: ProbeMonitorTestConsumer,
        project: Uuid,
        probe: Uuid,
    }

    const PROBE_KEY: &str = concat!("probe-own-", "2b6f1c9e8d7a5f4e3c1b");

    impl World {
        async fn new() -> TestResult<Option<Self>> {
            crate::test_logged();
            let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
                return Ok(None);
            };
            let register_key = concat!("probe-registration-", "5d2c7e1f9a0b3c4d6e8f");
            let url = url::Url::parse(db.url())?;
            let env = EnvSource::from_pairs([
                ("DATABASE_HOST", url.host_str().unwrap_or("127.0.0.1")),
                ("DATABASE_PORT", &url.port().unwrap_or(5432).to_string()),
                ("DATABASE_USERNAME", url.username()),
                ("DATABASE_PASSWORD", url.password().unwrap_or_default()),
                ("DATABASE_NAME", url.path().trim_start_matches('/')),
                ("BLOB_STORE_BACKEND", "memory"),
                ("REGISTER_PROBE_KEY", register_key),
            ]);
            let stores = Datastores::connect(&env, Duration::from_secs(5)).await?;
            let database = AppDatabase::new(&env, &stores)?;
            let core = core_domain::state(
                &AppConfig::from_env(&env, None, None)?,
                &env,
                &stores,
                &database,
                &decide(&env, None)?,
                Arc::new(InMemoryAuthResolver::new("s")),
                stores.app_cache(),
            );
            let evaluator = PgMonitorEvaluator::new(
                pool.clone(),
                Arc::new(CoreStatusWriter::new(core)),
                MonitorRecords::new(pool.clone(), database.service(), &env),
                stores.distributed_lock(),
            );
            PgQueueBackend::new(pool.clone()).ensure_schema().await?;
            let routes = crate::probes::router(&env, &stores, &database, "test-signing-key", None);

            let project = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
                   VALUES ($1, 1, 'Acme', 'acme')"#,
            )
            .bind(project)
            .execute(&pool)
            .await?;
            let mut world = Self {
                _db: db,
                database,
                cache: stores.app_cache(),
                routes,
                consumer: ProbeMonitorTestConsumer {
                    pool: pool.clone(),
                    evaluator,
                },
                pool,
                project,
                probe: Uuid::nil(),
            };
            let registration = json!({
                "registerProbeKey": register_key, "probeKey": PROBE_KEY, "probeName": "Berlin",
            });
            let registered = world.post("/probe-ingest/register", registration).await?;
            world.probe = serde_json::from_value(registered["_id"].clone())?;
            Ok(Some(world))
        }

        async fn post(&self, path: &str, body: Value) -> TestResult<Value> {
            let request = Request::post(path)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))?;
            let answer = self.routes.clone().oneshot(request).await?;
            let status = answer.status();
            let bytes = answer.into_body().collect().await?.to_bytes();
            let text = String::from_utf8_lossy(&bytes);
            assert!(status.is_success(), "{path}: {status} {text}");
            Ok(serde_json::from_str(&text)?)
        }

        /// Whether the probe is told that a monitor test waits for it.
        async fn says_a_test_waits(&self) -> TestResult<bool> {
            let asked = json!({"probeId": self.probe, "probeKey": PROBE_KEY});
            let answer = self.post("/probe-ingest/probe/pending-work", asked).await?;
            Ok(answer["pendingWork"]["monitorTests"] == json!(true))
        }

        /// Somebody presses "Test Monitor" on a monitor with two steps.
        async fn start_test(&self) -> TestResult<Uuid> {
            Ok(self.start_test_as(&InteractionProps::root()).await?)
        }

        async fn start_test_as(&self, props: &InteractionProps) -> Result<Uuid, DbError> {
            let table = find_table("MonitorTest").ok_or_else(no_table)?;
            let step = |id: &str, url: &str, criteria: &str, is_online: &str| {
                json!({"_type": "MonitorStep", "value": {
                    "id": id,
                    "monitorDestination": {"_type": "URL", "value": url},
                    "monitorCriteria": {"_type": "MonitorCriteria", "value": {
                        "monitorCriteriaInstanceArray": [{
                            "_type": "MonitorCriteriaInstance",
                            "value": {
                                "id": criteria, "name": criteria, "filterCondition": "All",
                                "filters": [{"checkOn": "Is Online", "filterType": is_online}],
                            },
                        }],
                    }},
                }})
            };
            let shop = "https://{{monitorSecrets.ShopHost}}/health?token={{monitorSecrets.Token}}";
            let steps = json!({"_type": "MonitorSteps", "value": {"monitorStepsInstanceArray": [
                step(UP, shop, UP_IS_ONLINE, "True"),
                step(DOWN, "https://status.example.com", DOWN_IS_OFFLINE, "False"),
            ]}});
            let test = json!({
                "projectId": self.project, "probeId": self.probe,
                "monitorType": "API", "monitorSteps": steps, "isInQueue": true,
            });
            let created = self
                .database
                .service()
                .create(
                    table,
                    test.as_object().cloned().unwrap_or_default(),
                    props,
                    Vec::new(),
                )
                .await?;
            extract_uuid(&created.record["_id"])
        }

        async fn change_test_as(
            &self,
            props: &InteractionProps,
            test: Uuid,
            data: Value,
        ) -> Result<u64, DbError> {
            let table = find_table("MonitorTest").ok_or_else(no_table)?;
            let data = data.as_object().cloned().unwrap_or_default();
            let service = self.database.service();
            service
                .update_one_by_id(table, test, data, None, props)
                .await
        }

        /// The tests that the probe is handed when it asks.
        async fn handed_out(&self) -> TestResult<Vec<Value>> {
            let asked = json!({"probeId": self.probe, "probeKey": PROBE_KEY, "limit": 10});
            let answer = self.post("/probe-ingest/monitor-test/list", asked).await?;
            let tests = answer["data"].as_array().ok_or("no list")?;
            Ok(tests.iter().map(|test| test["_id"].clone()).collect())
        }

        /// The probe sends its answer for one step, and the server queues it.
        async fn send_answer(&self, test: Uuid, answer: Value) -> TestResult {
            let path = format!("/probe-ingest/probe/response/monitor-test-ingest/{test}");
            let sent = json!({
                "probeId": self.probe, "probeKey": PROBE_KEY, "probeMonitorResponse": answer,
            });
            self.post(&path, sent).await?;
            Ok(())
        }

        /// The queued answers, in the order they came.
        async fn queued(&self) -> TestResult<Vec<WorkerJobContext>> {
            let payloads: Vec<Value> = sqlx::query_scalar(
                r#"WITH "taken" AS (
                       DELETE FROM "ou_jobs" WHERE "queue" = 'probe-monitor-test'
                       RETURNING "id", "payload")
                   SELECT "payload" FROM "taken" ORDER BY "id""#,
            )
            .fetch_all(&self.pool)
            .await?;
            let jobs = payloads.into_iter().map(|payload| {
                let deadline = JobDeadline::with_timeout(Duration::from_secs(30));
                let queue = QueueName::MonitorIngest;
                WorkerJobContext::new("probe-monitor-test", queue, payload, deadline)
            });
            Ok(jobs.collect())
        }

        async fn results_of(&self, test: Uuid) -> TestResult<Value> {
            let results: Option<Value> = sqlx::query_scalar(
                r#"SELECT "monitorStepProbeResponse" FROM "MonitorTest" WHERE "_id" = $1"#,
            )
            .bind(test)
            .fetch_one(&self.pool)
            .await?;
            Ok(results.unwrap_or_default())
        }
    }

    fn no_table() -> DbError {
        DbError::Database("no MonitorTest table".to_string())
    }

    /// What a probe says of the step that answers: a session cookie, an access token and
    /// a customer's data among what the monitored API sent.
    fn answer_of_up() -> Value {
        json!({
            "monitorStepId": {"_type": "ObjectID", "value": UP},
            "monitorDestination": {
                "_type": "URL", "value": "https://shop.example.com/health?token=abc123456",
            },
            "isOnline": true, "responseCode": 200, "responseTimeInMs": 12,
            "responseHeaders": {
                "content-type": "application/json",
                "set-cookie": "sid=abcdef0123456789; Path=/",
                "authorization": "Bearer abc.def.ghi",
            },
            "responseBody": "{\n  \"status\": \"ok\",\n  \"access_token\": \"tok_live_1234567890\",\n  \
                \"user\": {\"email\": \"jane.customer@example.com\", \"plan\": \"free\"}\n}",
            "monitoredAt": "2001-01-01T00:00:00.000Z",
        })
    }

    /// The step that does not, its id as a text.
    fn answer_of_down() -> Value {
        json!({
            "monitorStepId": DOWN, "isOnline": false, "responseCode": 503,
            "failureCause": "Bearer abc.def.ghi was refused",
            "monitoredAt": "2001-01-01T00:00:00.000Z",
        })
    }

    #[tokio::test]
    async fn each_step_of_a_monitor_test_has_a_masked_answer_judged_by_its_own_criteria(
    ) -> TestResult {
        let Some(world) = World::new().await? else {
            return Ok(());
        };
        assert!(!world.says_a_test_waits().await?);
        for is_down_first in [false, true] {
            let test = world.start_test().await?;
            assert!(world.says_a_test_waits().await?);
            let mut answers = vec![answer_of_up(), answer_of_down()];
            if is_down_first {
                answers.reverse();
            }
            for answer in answers {
                world.send_answer(test, answer).await?;
            }
            let jobs = world.queued().await?;
            assert_eq!(jobs.len(), 2);
            for job in jobs {
                world.consumer.run(job).await?;
            }

            let results = world.results_of(test).await?;
            let steps: Vec<&String> = results.as_object().ok_or("no results")?.keys().collect();
            assert_eq!(
                steps,
                [UP, DOWN],
                "the answer of a step is kept under its id"
            );
            let (up, down) = (&results[UP], &results[DOWN]);
            assert_eq!(up["criteriaMetId"], UP_IS_ONLINE);
            assert_eq!(down["criteriaMetId"], DOWN_IS_OFFLINE);
            for (result, criteria) in [(up, UP_IS_ONLINE), (down, DOWN_IS_OFFLINE)] {
                let judged = &result["evaluationSummary"]["criteriaResults"];
                assert_eq!(judged[0]["criteriaName"], criteria, "{judged}");
                assert_eq!(judged[0]["met"], true, "{judged}");
                // By the server's clock, not the probe's.
                assert_ne!(result["monitoredAt"], "2001-01-01T00:00:00.000Z");
            }

            // What everybody who may read monitors sees is masked, and the rest is as it came.
            assert_eq!(
                up["responseHeaders"],
                json!({
                    "content-type": "application/json",
                    "set-cookie": "[REDACTED]", "authorization": "[REDACTED]",
                })
            );
            assert_eq!(
                up["responseBody"],
                "{\n  \"status\": \"ok\",\n  \"access_token\": \"[REDACTED]\",\n  \
                 \"user\": {\"email\": \"[REDACTED]\", \"plan\": \"free\"}\n}"
            );
            assert_eq!(
                up["monitorDestination"],
                "https://{{monitorSecrets.ShopHost}}/health?token=[REDACTED]"
            );
            assert_eq!(up["responseCode"], 200);
            let cause = down["failureCause"].as_str().unwrap_or_default();
            assert!(
                cause.ends_with("was refused") && !cause.contains("abc.def.ghi"),
                "{cause}"
            );
        }
        Ok(())
    }

    /// However it is run: a person's, an API key's and a workflow's runs each count.
    #[tokio::test]
    async fn a_monitor_test_that_is_run_again_counts_as_a_new_one() -> TestResult {
        let Some(world) = World::new().await? else {
            return Ok(());
        };
        let project = world.project.to_string();
        let id = Uuid::new_v4().to_string();
        let mut person = InteractionProps::for_user(id.as_str(), Some(project.as_str()));
        let mut api_key = InteractionProps::for_api_key(project.as_str(), id, Some("CI"));
        for somebody in [&mut person, &mut api_key] {
            let member = UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectMember")],
                ..UserTenantAccessPermission::default()
            };
            let access = &mut somebody.user_tenant_access_permission;
            access.insert(project.clone(), member);
        }
        let workflow = RunPrincipal {
            project_id: project.clone(),
            workflow_id: Uuid::new_v4().to_string(),
            ..RunPrincipal::default()
        };
        let workflow = workflow.props(&RunAsGrant::default());

        let again = json!({"isInQueue": true, "monitorStepProbeResponse": null});
        let too_many = DbError::TooManyRequests(
            "This project has already run 30 monitor tests in the last 10 minutes. Wait a few minutes and try again."
                .to_string(),
        );
        for props in [&person, &api_key, &workflow] {
            let test = world.start_test_as(props).await?;
            assert_eq!(world.handed_out().await?, [json!(test)]);
            for _ in 0..29 {
                world.change_test_as(props, test, again.clone()).await?;
            }
            assert_eq!(world.handed_out().await?, [json!(test)]);
            // The one after the thirtieth is refused, made or run again, and nothing is run.
            let refused = world.change_test_as(props, test, again.clone()).await;
            assert_eq!(refused, Err(too_many.clone()));
            assert_eq!(world.start_test_as(props).await, Err(too_many.clone()));
            assert_eq!(world.handed_out().await?, Vec::<Value>::new());
            // What runs nothing is no run.
            let tested = json!({"testedAt": "2026-12-27T00:00:00.000Z"});
            assert_eq!(world.change_test_as(props, test, tested).await?, 1);

            // The ten minutes are over.
            let runs = format!("monitor-test-runs-{project}");
            assert_eq!(world.cache.get(&runs).await?.as_deref(), Some("30"));
            world.cache.delete(&runs).await?;
            world.change_test_as(props, test, again.clone()).await?;
            assert_eq!(world.handed_out().await?, [json!(test)]);
            assert_eq!(world.cache.get(&runs).await?.as_deref(), Some("1"));

            // A change has as many steps as a new one may have, and no more.
            let empty_step = json!({
                "_type": "MonitorStep",
                "value": {
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": { "monitorCriteriaInstanceArray": [] },
                    },
                },
            });
            let steps = |count: usize| {
                json!({"monitorSteps": {"_type": "MonitorSteps", "value": {
                    "monitorStepsInstanceArray": vec![empty_step.clone(); count],
                }}})
            };
            assert_eq!(world.change_test_as(props, test, steps(100)).await?, 1);
            assert_eq!(
                world.change_test_as(props, test, steps(101)).await,
                Err(DbError::BadData(
                    "A monitor can have at most 100 steps, and this one has 101. Split the checks across more monitors."
                        .to_string()
                ))
            );
            world.cache.delete(&runs).await?;
        }
        Ok(())
    }

    /// The probe of a server that registered itself is a global one: its reason is for the server's
    /// admins (#13049). A host that is silent on port 80 may well be up.
    #[tokio::test]
    async fn a_probe_that_cannot_ping_says_only_what_the_host_answered() -> TestResult {
        let Some(world) = World::new().await? else {
            return Ok(());
        };
        let answer = |step: &str, phase: &str, code: &str| {
            json!({
                "monitorStepId": step, "isOnline": false, "failureCause": code,
                "requestFailedDetails": { "failedPhase": phase, "errorCode": code },
                "pingFallback": {
                    "port": 80, "cause": "no-icmp-on-probe", "reason": "It has no CAP_NET_RAW.",
                },
            })
        };
        let test = world.start_test().await?;
        for answer in [
            answer(UP, "TCP Connection", "ECONNREFUSED"),
            answer(DOWN, "Request Timeout", "ETIMEDOUT"),
        ] {
            world.send_answer(test, answer).await?;
        }
        for job in world.queued().await? {
            world.consumer.run(job).await?;
        }
        let results = world.results_of(test).await?;
        let (refused, silent) = (&results[UP], &results[DOWN]);
        assert_eq!(refused["isOnline"], true);
        assert_eq!(refused["criteriaMetId"], UP_IS_ONLINE);
        assert!(silent.get("isOnline").is_none(), "{silent}");
        assert_eq!(silent["criteriaMetId"], Value::Null);
        let event = &silent["evaluationSummary"]["events"][0];
        assert_eq!(event["title"], "Not evaluated: the probe cannot send pings");
        for result in [refused, silent] {
            assert_eq!(
                result["pingFallback"],
                json!({
                    "port": 80, "cause": "no-icmp-on-probe", "reason": "", "isGlobalProbe": true,
                })
            );
        }
        Ok(())
    }

    /// The errors of a monitor's own checks name a URL so. A probe from before 18.0.0 sends it
    /// whole.
    #[tokio::test]
    async fn an_error_names_a_url_by_its_scheme_host_and_port_alone() -> TestResult {
        let Some(world) = World::new().await? else {
            return Ok(());
        };
        let error = |url: &str| format!("Request to {url} did not finish in time.");
        let sent = error("https://shop.example.com:8443/orders/42?page=2");
        let mut answer = answer_of_down();
        answer["failureCause"] = json!(sent);
        answer["probeAttempts"] = json!([{ "attemptNumber": 1, "failureCause": sent }]);
        answer["requestFailedDetails"] = json!({
            "failedPhase": "Request Timeout", "errorCode": "ETIMEDOUT",
            "errorDescription": sent, "rawErrorMessage": sent,
        });
        let test = world.start_test().await?;
        world.send_answer(test, answer).await?;
        for job in world.queued().await? {
            world.consumer.run(job).await?;
        }
        let results = world.results_of(test).await?;
        let kept = &results[DOWN];
        for told in [
            &kept["failureCause"],
            &kept["probeAttempts"][0]["failureCause"],
            &kept["requestFailedDetails"]["errorDescription"],
            &kept["requestFailedDetails"]["rawErrorMessage"],
        ] {
            assert_eq!(
                told,
                &json!(error("https://shop.example.com:8443")),
                "{kept}"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn answers_of_two_steps_at_the_same_moment_are_both_kept() -> TestResult {
        let Some(world) = World::new().await? else {
            return Ok(());
        };
        for _ in 0..5 {
            let test = world.start_test().await?;
            world.send_answer(test, answer_of_up()).await?;
            world.send_answer(test, answer_of_down()).await?;
            let runs = world.queued().await?.into_iter();
            futures::future::try_join_all(runs.map(|job| world.consumer.run(job))).await?;
            let results = world.results_of(test).await?;
            assert_eq!(results[UP]["isOnline"], true, "{results}");
            assert_eq!(results[DOWN]["isOnline"], false, "{results}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn an_answer_for_a_step_or_a_test_the_probe_was_not_given_is_judged_by_nothing(
    ) -> TestResult {
        let Some(world) = World::new().await? else {
            return Ok(());
        };
        let test = world.start_test().await?;
        let mut of_no_step = answer_of_up();
        of_no_step["monitorStepId"] = json!("7d1f0c52-6b0e-4a57-9a55-0c5b1f0d1a03");
        world.send_answer(test, of_no_step).await?;
        // A test that was deleted since.
        world.send_answer(Uuid::new_v4(), answer_of_up()).await?;
        for job in world.queued().await? {
            world.consumer.run(job).await?;
        }
        let results = world.results_of(test).await?;
        let result = &results["7d1f0c52-6b0e-4a57-9a55-0c5b1f0d1a03"];
        assert_eq!(result["isOnline"], true, "{results}");
        assert_eq!(result.get("evaluationSummary"), None, "{results}");
        // The destination it was sent to, for it names no step to have it from.
        let destination = &result["monitorDestination"];
        assert_eq!(
            destination,
            "https://shop.example.com/health?token=[REDACTED]"
        );
        Ok(())
    }
}
