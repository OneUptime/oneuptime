//! What a cluster's in-cluster Runner is answered when it registers, what that changes and what
//! the cluster's feed says of it, held to what Node's own code did with the same rows
//! (`tests/fixtures/in_cluster_runner_registrations.json`, recorded from
//! `KubernetesClusterAiAccessService.registerKubernetesAgentRunner` at 18.8.0).

use super::registration_key_pg_tests::ingestion_keys;
use axum::{
    body::Body,
    http::{header, HeaderMap, Method, Request, StatusCode},
    Router,
};
use chrono::{DateTime, Duration, Utc};
use http_body_util::BodyExt as _;
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::{
    install_server_service, PgService, PgServiceConfig, RecordingAuditEmitter, SqlxPgExecutor,
};
use ou_runbook::{
    DefaultWorkerStepExecutor, PgRunbookServerState, PgRunbookStore, RegisteredRunner,
    RunnerCapabilitySet, RunnerConfig, RunnerConnectionStatus, RunnerRuntime, ServerSecurityConfig,
};
use serde_json::{json, Value};
use sqlx::{AssertSqlSafe, PgPool, Row as _};
use std::error::Error;
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::sync::watch;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error>>;

const RECORDED: &str = include_str!("../fixtures/in_cluster_runner_registrations.json");
const REGISTER: &str = "/runner-ingest/register-kubernetes-agent";
/// The id of the cluster's own Runner in the recording.
const RECORDED_RUNNER: &str = "5b1f0a0e-00aa-4c1e-9a1e-0000000000a1";
/// How long a case may take on a slow machine, in seconds.
const TOLERANCE: i64 = 45;

/// A server process, which others share its database with.
pub(super) struct Server {
    router: Router,
    state: PgRunbookServerState,
    pool: PgPool,
}

/// A project with its telemetry ingestion key.
pub(super) struct Project {
    pub(super) id: Uuid,
    pub(super) key: String,
}

impl Server {
    pub(super) fn new(pool: &PgPool) -> Self {
        let store = PgRunbookStore::new(pool.clone()).with_encryption_secrets("test-secret", None);
        let state = PgRunbookServerState::with_store(
            Arc::new(store),
            Arc::new(DefaultWorkerStepExecutor::default()),
            ServerSecurityConfig::default(),
            None,
            None,
            "registrations:",
            Arc::new(LocalCacheBackend::new(64)),
        );
        state
            .server_state()
            .set_ingestion_keys(ingestion_keys(pool, "test-secret", None));
        Self {
            router: state.router(),
            state,
            pool: pool.clone(),
        }
    }

    pub(super) async fn project(&self) -> Result<Project, Box<dyn Error>> {
        let slug = format!("clusters-{}", Uuid::new_v4().simple());
        let id: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Project" (version, name, slug) VALUES (1, 'Clusters', $1) RETURNING _id"#,
        )
        .bind(&slug)
        .fetch_one(&self.pool)
        .await?;
        let project = Project { id, key: slug };
        self.knows(&project);
        Ok(project)
    }

    fn knows(&self, project: &Project) {
        self.state
            .server_state()
            .add_telemetry_ingest_key(&project.key, project.id);
    }

    pub(super) async fn post(
        &self,
        uri: &str,
        project: &Project,
        body: &Value,
    ) -> Result<(StatusCode, HeaderMap, Value), Box<dyn Error>> {
        let request = Request::builder()
            .method(Method::POST)
            .uri(uri)
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-oneuptime-token", &project.key)
            .body(Body::from(serde_json::to_vec(body)?))?;
        let response = self.router.clone().oneshot(request).await?;
        let (parts, body) = response.into_parts();
        let bytes = body.collect().await?.to_bytes();
        Ok((
            parts.status,
            parts.headers,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        ))
    }

    /// The project's Runners, clusters and feed lines as they are stored.
    async fn stored(&self, project: &Project) -> Result<Vec<Value>, Box<dyn Error>> {
        let mut stored = Vec::new();
        for table in ["Runner", "KubernetesCluster", "KubernetesClusterFeed"] {
            let rows: Vec<Value> = sqlx::query_scalar(AssertSqlSafe(format!(
                r#"SELECT to_jsonb(t) FROM "{table}" t WHERE "projectId" = $1 ORDER BY "_id""#
            )))
            .bind(project.id)
            .fetch_all(&self.pool)
            .await?;
            stored.push(Value::from(rows));
        }
        Ok(stored)
    }
}

fn seconds_ago(seconds: Option<i64>) -> Option<DateTime<Utc>> {
    seconds.map(|seconds| Utc::now() - Duration::seconds(seconds))
}

/// The rows a case starts with.
struct Rows {
    cluster: Uuid,
    own: Uuid,
    other: Uuid,
}

async fn runner(
    pool: &PgPool,
    project: &Project,
    id: Uuid,
    row: &Value,
) -> Result<(), Box<dyn Error>> {
    // No two Runners of a server have one key: that of the case before gives it up.
    sqlx::query(r#"UPDATE "Runner" SET key = "_id"::text WHERE key = $1"#)
        .bind(row["key"].as_str())
        .execute(pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "Runner" ("_id", version, "projectId", name, slug, key, "connectionStatus",
             "lastAlive", "canRunRunbooks", "canRunAiCommands", "hostInfo")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, TRUE, $9)"#,
    )
    .bind(id)
    .bind(project.id)
    .bind(row["name"].as_str())
    .bind(id.simple().to_string())
    .bind(row["key"].as_str())
    .bind(row["status"].as_str())
    .bind(seconds_ago(row["secondsSilent"].as_i64()))
    .bind(row["canRunRunbooks"].as_bool())
    .bind(row.get("hostInfo").filter(|info| !info.is_null()))
    .execute(pool)
    .await?;
    Ok(())
}

async fn cluster(
    pool: &PgPool,
    project: &Project,
    identifier: &str,
    row: &Value,
    runner: Option<Uuid>,
) -> Result<Uuid, Box<dyn Error>> {
    Ok(sqlx::query_scalar(
        r#"INSERT INTO "KubernetesCluster" (version, "projectId", name, slug, "clusterIdentifier",
             "aiAccessRunnerId", "isAiInvestigationEnabled", "aiRemediationMode",
             "aiAccessConfiguredAt", "aiAccessRunnerBoundAt", "aiAccessLastVerifiedAt",
             "aiAccessLastError")
           VALUES (1, $1, $2, $3, $2, $4, $5, $6,
             CASE WHEN $7 THEN now() - interval '1 day' END,
             CASE WHEN $8 THEN now() - interval '1 day' END,
             CASE WHEN $9 THEN now() - interval '1 hour' END, $10)
           RETURNING _id"#,
    )
    .bind(project.id)
    .bind(identifier)
    .bind(Uuid::new_v4().simple().to_string())
    .bind(runner)
    .bind(row["investigation"].as_bool().unwrap_or(true))
    .bind(row["mode"].as_str().unwrap_or("Disabled"))
    .bind(row["configuredAt"].as_bool() == Some(true))
    .bind(row["boundAt"].as_bool() == Some(true))
    .bind(row["verifiedAt"].as_bool() == Some(true))
    .bind(row["lastError"].as_str())
    .fetch_one(pool)
    .await?)
}

/// What an operator gave the cluster's own Runner, and what counts as nothing given.
async fn holdings(
    pool: &PgPool,
    project: &Project,
    holds: &Value,
    own: Uuid,
) -> Result<(), Box<dyn Error>> {
    let number = |what: &str| holds[what].as_i64().unwrap_or(0);
    let picks_none = (0..1).map(|_| None);
    let repositories = (0..number("repositories")).map(|_| Some(own));
    for runner in picks_none.chain(repositories) {
        sqlx::query(
            r#"INSERT INTO "CodeRepository" (version, "projectId", name, slug, "repositoryHostedAt",
                 "organizationName", "repositoryName", "runnerId")
               VALUES (1, $1, 'shop', $2, 'GitHub', 'example', 'shop', $3)"#,
        )
        .bind(project.id)
        .bind(Uuid::new_v4().simple().to_string())
        .bind(runner)
        .execute(pool)
        .await?;
    }
    let secrets = (0..number("secrets")).map(|_| true);
    for (n, is_secret) in std::iter::once(false).chain(secrets).enumerate() {
        sqlx::query(
            r#"WITH variable AS (
                 INSERT INTO "RunbookVariable" (version, "projectId", name, "isSecret")
                 VALUES (1, $1, $2, $3) RETURNING _id
               )
               INSERT INTO "RunbookVariableRunner" ("runbookVariableId", "runnerId")
               SELECT _id, $4 FROM variable"#,
        )
        .bind(project.id)
        .bind(format!("VARIABLE_{n}"))
        .bind(is_secret)
        .bind(own)
        .execute(pool)
        .await?;
    }
    for n in 0..number("clusters") {
        cluster(
            pool,
            project,
            &format!("other-{n}"),
            &Value::Null,
            Some(own),
        )
        .await?;
    }
    Ok(())
}

/// The rows of a case, in a project of its own.
async fn rows(pool: &PgPool, project: &Project, case: &Value) -> Result<Rows, Box<dyn Error>> {
    let (own, other) = (Uuid::new_v4(), Uuid::new_v4());
    if case["own"].is_object() {
        runner(pool, project, own, &case["own"]).await?;
    }
    let bound = match case["cluster"]["runner"].as_str() {
        Some("own") => Some(own),
        Some("other") => {
            let build_host = json!({ "name": "build-host", "key": "other-key", "status": "connected", "secondsSilent": 5, "canRunRunbooks": true });
            runner(pool, project, other, &build_host).await?;
            Some(other)
        }
        _ => None,
    };
    let cluster = cluster(pool, project, "prod-eu", &case["cluster"], bound).await?;
    if case["own"].is_object() {
        holdings(pool, project, &case["holds"], own).await?;
    }
    if case["agent"].is_object() {
        sqlx::query(
            r#"INSERT INTO "KubernetesAiAgent" (version, "projectId", "kubernetesClusterId",
                 "connectionStatus", "lastAliveAt", posture)
               VALUES (1, $1, $2, $3, $4, $5)"#,
        )
        .bind(project.id)
        .bind(cluster)
        .bind(case["agent"]["status"].as_str())
        .bind(seconds_ago(case["agent"]["secondsSilent"].as_i64()))
        .bind(Some(&case["agent"]["posture"]).filter(|posture| !posture.is_null()))
        .execute(pool)
        .await?;
    }
    if let (Some(total), Some(lately)) = (case["count"][0].as_i64(), case["count"][1].as_i64()) {
        sqlx::query(
            r#"INSERT INTO "Runner" (version, "projectId", name, slug, key, "canRunRunbooks", "createdAt")
               SELECT 1, $1, 'Kubernetes-Agent/other-' || n, $2 || n, $2 || n, FALSE,
                      now() - CASE WHEN n <= $4 THEN interval '1 minute' ELSE interval '2 days' END
               FROM generate_series(1, $3) AS n"#,
        )
        .bind(project.id)
        .bind(format!("{}-", project.id.simple()))
        .bind(total)
        .bind(lately)
        .execute(pool)
        .await?;
    }
    Ok(Rows {
        cluster,
        own,
        other,
    })
}

/// Holds an admitted registration, its rows and its feed line to what Node made of the case.
async fn hold_to_the_recording(
    server: &Server,
    rows: &Rows,
    case: &Value,
    answer: &Value,
) -> TestResult {
    let name = case["name"].as_str().unwrap_or("");
    let runner_id = answer["runnerId"].as_str().ok_or("no runnerId")?;
    let cluster_id = Uuid::parse_str(answer["clusterId"].as_str().ok_or("no clusterId")?)?;
    let is_named = |id: &str| match id {
        id if id == rows.own.to_string() => "own",
        id if id == rows.other.to_string() => "other",
        _ => "new",
    };
    assert_eq!(
        json!({
            "runner": is_named(runner_id),
            "binding": answer["bindingState"],
            "isBound": answer["isBoundToCluster"],
        }),
        case["answers"],
        "{name}"
    );
    if case["asks"]["clusterName"].as_str().map(str::len) != Some(100) {
        assert_eq!(cluster_id, rows.cluster, "{name}");
    }

    let row = sqlx::query(r#"SELECT to_jsonb(r) AS "row" FROM "Runner" r WHERE "_id" = $1::uuid"#)
        .bind(runner_id)
        .fetch_one(&server.pool)
        .await?;
    let row: Value = row.try_get("row")?;
    for (field, recorded) in case["runner"].as_object().ok_or("no Runner recorded")? {
        assert_eq!(&row[field], recorded, "{name}: {field}");
    }

    let after = sqlx::query(
        r#"SELECT "aiAccessRunnerId"::text AS "runner", "isAiInvestigationEnabled",
                  "aiRemediationMode",
                  COALESCE("aiAccessRunnerBoundAt" > now() - interval '1 hour', FALSE) AS "isBoundNow",
                  COALESCE("aiAccessConfiguredAt" > now() - interval '1 hour', FALSE) AS "isConfiguredNow"
           FROM "KubernetesCluster" WHERE "_id" = $1"#,
    )
    .bind(cluster_id)
    .fetch_one(&server.pool)
    .await?;
    let bound: Option<String> = after.try_get("runner")?;
    assert_eq!(
        json!({
            "runner": bound.as_deref().map(is_named),
            "investigation": after.try_get::<bool, _>("isAiInvestigationEnabled")?,
            "mode": after.try_get::<String, _>("aiRemediationMode")?,
            "isBoundNow": after.try_get::<bool, _>("isBoundNow")?,
            "isConfiguredNow": after.try_get::<bool, _>("isConfiguredNow")?,
        }),
        case["after"],
        "{name}"
    );

    let lines: Vec<Value> = sqlx::query_scalar(
        r#"SELECT jsonb_build_object('event', "kubernetesClusterFeedEventType",
                    'colour', "displayColor", 'says', "feedInfoInMarkdown",
                    'more', "moreInformationInMarkdown")
           FROM "KubernetesClusterFeed"
           WHERE "kubernetesClusterId" = $1
             AND "kubernetesClusterFeedEventType" <> 'KubernetesClusterCreated'"#,
    )
    .bind(cluster_id)
    .fetch_all(&server.pool)
    .await?;
    let mut line = case["feed"].clone();
    let more = line["more"].as_str().unwrap_or("");
    line["more"] = json!(more
        .replace("NEW_RUNNER", runner_id)
        .replace(RECORDED_RUNNER, runner_id));
    assert_eq!(lines, [line], "{name}");

    // The key it is given is the one that lets it in from now on.
    let stored = server.state.store().get_runner(runner_id.parse()?).await?;
    let stored = stored.ok_or("no Runner")?;
    assert_eq!(answer["runnerKey"], json!(stored.key), "{name}");
    assert_ne!(answer["runnerKey"], case["own"]["key"], "{name}");
    Ok(())
}

#[tokio::test]
async fn a_registration_does_what_it_did_on_node() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let server = Server::new(&pool);
    let recorded: Value = serde_json::from_str(RECORDED)?;
    let cases = recorded["cases"].as_array().ok_or("no cases")?;
    assert_eq!(cases.len(), 43);
    for case in cases {
        let name = case["name"].as_str().unwrap_or("");
        let project = server.project().await?;
        let rows = rows(&pool, &project, case).await?;
        let before = server.stored(&project).await?;

        let (status, headers, answer) = server.post(REGISTER, &project, &case["asks"]).await?;

        let Some(refused) = case["refused"].as_object() else {
            assert_eq!(status, StatusCode::OK, "{name}: {answer}");
            hold_to_the_recording(&server, &rows, case, &answer).await?;
            continue;
        };
        assert_eq!(
            json!(status.as_u16()),
            refused["status"],
            "{name}: {answer}"
        );
        assert_eq!(answer["message"], refused["message"], "{name}");
        assert_eq!(answer.get("reason"), refused.get("reason"), "{name}");
        let waits = refused
            .get("retryAfterSeconds")
            .and_then(Value::as_i64)
            .map(|seconds| (seconds - TOLERANCE).max(1)..=seconds);
        let wait = answer.get("retryAfterSeconds").and_then(Value::as_i64);
        assert_eq!(wait.is_some(), waits.is_some(), "{name}: {answer}");
        if let (Some(wait), Some(waits)) = (wait, waits) {
            assert!(waits.contains(&wait), "{name}: {wait} s");
        }
        assert_eq!(
            headers
                .get(header::RETRY_AFTER)
                .map(header::HeaderValue::as_bytes),
            wait.map(|seconds| seconds.to_string())
                .as_deref()
                .map(str::as_bytes),
            "{name}"
        );
        // Nothing was changed for it: the Runner keeps its key.
        assert_eq!(server.stored(&project).await?, before, "{name}");
    }
    Ok(())
}

/// What a registration changes of what a person may set themselves is in the project's audit log,
/// as a change of OneUptime's own: the Runner it made, how AI reaches the cluster and, the first
/// time, what AI may do there. The cluster's own Runner that comes back changes none of it.
#[tokio::test]
async fn what_a_registration_sets_up_is_in_the_audit_log() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let audit_log = Arc::new(RecordingAuditEmitter::default());
    let config = PgServiceConfig {
        audit_emitter: Some(audit_log.clone()),
        ..PgServiceConfig::default()
    };
    let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
    install_server_service(Arc::new(PgService::new(executor, config)));
    let server = Server::new(&pool);
    let project = server.project().await?;
    let nobody_set_up = json!({ "investigation": false, "mode": "Disabled" });
    let set_up = json!({ "investigation": false, "mode": "Automatic", "configuredAt": true });

    let mut made = Vec::new();
    let mut changed = Vec::new();
    for (name, row, before, mut after) in [
        (
            "prod-eu",
            nobody_set_up,
            json!({ "aiAccessRunnerId": null, "isAiInvestigationEnabled": false, "aiRemediationMode": "Disabled" }),
            json!({ "isAiInvestigationEnabled": true, "aiRemediationMode": "RequireApproval" }),
        ),
        (
            "prod-us",
            set_up,
            json!({ "aiAccessRunnerId": null }),
            json!({}),
        ),
    ] {
        let cluster = cluster(&pool, &project, name, &row, None).await?;
        let mut asked = json!({ "clusterName": name, "allowWrites": true });
        let (status, _, answer) = server.post(REGISTER, &project, &asked).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        after["aiAccessRunnerId"] = answer["runnerId"].clone();
        made.push(answer["runnerId"].clone());
        changed.push(json!([cluster, "System", project.id, before, after]));

        asked["previousRunnerKey"] = answer["runnerKey"].clone();
        let (status, _, again) = server.post(REGISTER, &project, &asked).await?;
        assert_eq!(status, StatusCode::OK, "{again}");
        assert_eq!(again["bindingState"], "already_bound");
    }

    let told: Vec<Value> = (audit_log.updates().into_iter())
        .filter(|told| told.event.table_name == "KubernetesCluster")
        .map(|told| {
            let event = told.event;
            json!([
                event.record_id,
                event.actor_type,
                event.tenant_id,
                told.before,
                told.after
            ])
        })
        .collect();
    assert_eq!(told, changed);
    let told: Vec<Value> = (audit_log.events().into_iter())
        .filter(|event| {
            (event.table_name.as_str(), event.operation.as_str()) == ("Runner", "create")
        })
        .map(|event| json!(event.record_id))
        .collect();
    assert_eq!(told, made);
    Ok(())
}

#[tokio::test]
async fn of_two_registrations_at_once_one_makes_the_clusters_runner() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (one, two) = (Server::new(&pool), Server::new(&pool));
    let project = one.project().await?;
    two.knows(&project);

    let body = json!({ "clusterName": "prod-eu", "agentVersion": "14.0.8" });
    let (first, second) = tokio::join!(
        one.post(REGISTER, &project, &body),
        two.post(REGISTER, &project, &body),
    );

    let mut answers = [first?, second?].map(|(status, _, answer)| (status, answer));
    answers.sort_by_key(|(status, _)| *status);
    let [(made, _), (refused, why)] = &answers;
    assert_eq!((*made, *refused), (StatusCode::OK, StatusCode::FORBIDDEN));
    assert_eq!(why["reason"], "previous_instance_online");
    for table in ["Runner", "KubernetesCluster"] {
        let rows: i64 = sqlx::query_scalar(AssertSqlSafe(format!(
            r#"SELECT COUNT(*) FROM "{table}" WHERE "projectId" = $1"#
        )))
        .bind(project.id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(rows, 1, "{table}");
    }
    Ok(())
}

/// Before it gave them Node's names, this server called a cluster's in-cluster Runner
/// `k8s-runner-<cluster>`. A Runner that merely has such a name is not the cluster's.
#[tokio::test]
async fn a_runner_this_server_named_otherwise_before_is_still_its_clusters() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let server = Server::new(&pool);
    for is_in_cluster in [true, false] {
        let project = server.project().await?;
        let id = Uuid::new_v4();
        server
            .state
            .store()
            .upsert_runner(&RegisteredRunner {
                id,
                project_id: Some(project.id),
                key: "own-key".to_string(),
                is_global_runner: false,
                is_kubernetes_agent: true,
                cluster_identifier: Some("prod-eu".to_string()),
                capabilities: RunnerCapabilitySet {
                    can_run_runbooks: false,
                    can_run_code_fix_tasks: false,
                    can_run_ai_commands: true,
                },
                version: None,
                host_info: json!({}),
                takes_code_fixes: None,
                connection_status: RunnerConnectionStatus::Connected,
                last_alive: seconds_ago(Some(600)),
                diagnostic_log_lines: Vec::new(),
            })
            .await?;
        if !is_in_cluster {
            sqlx::query(r#"UPDATE "Runner" SET "hostInfo" = '{"isKubernetesAgentMode": false}' WHERE "_id" = $1"#)
                .bind(id)
                .execute(&pool)
                .await?;
        }

        let body = json!({ "clusterName": "PROD-EU" });
        let (status, _, answer) = server.post(REGISTER, &project, &body).await?;

        assert_eq!(status, StatusCode::OK, "{answer}");
        let (binding, is_the_same) = match is_in_cluster {
            true => ("already_bound", true),
            false => ("bound_to_other_runner", false),
        };
        assert_eq!(answer["bindingState"], binding);
        assert_eq!(answer["runnerId"] == json!(id), is_the_same);
        let runner_id = answer["runnerId"].as_str().ok_or("no runnerId")?;
        let name: String =
            sqlx::query_scalar(r#"SELECT name FROM "Runner" WHERE "_id" = $1::uuid"#)
                .bind(runner_id)
                .fetch_one(&pool)
                .await?;
        assert_eq!(name, "kubernetes-agent/PROD-EU");
    }
    Ok(())
}

/// The Kubernetes AI agent that replaces a cluster's in-cluster Runner waits for that Runner
/// alone, bound or not, and however its chart wrote the cluster's name.
#[tokio::test]
async fn a_clusters_ai_agent_waits_for_its_in_cluster_runner_and_no_other() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let server = Server::new(&pool);
    let in_cluster = |identifier: &str| json!({ "kubernetes": { "inCluster": true, "clusterIdentifier": identifier } });
    for (name, host_info, is_bound, waits) in [
        ("Kubernetes-Agent/prod-eu", Value::Null, false, true),
        (
            "kubernetes-agent/prod-eu",
            in_cluster("prod-us"),
            true,
            false,
        ),
        ("renamed", in_cluster("PROD-eu"), true, true),
        ("renamed", in_cluster("prod-eu"), false, false),
        (
            "build-host",
            json!({ "hostname": "build-host" }),
            true,
            false,
        ),
    ] {
        let project = server.project().await?;
        let id = Uuid::new_v4();
        let row = json!({
            "name": name, "key": "own-key", "status": "connected", "secondsSilent": 5,
            "canRunRunbooks": false, "hostInfo": host_info,
        });
        runner(&pool, &project, id, &row).await?;
        cluster(
            &pool,
            &project,
            "prod-eu",
            &Value::Null,
            is_bound.then_some(id),
        )
        .await?;

        let body = json!({ "clusterName": "PROD-EU" });
        let (status, _, answer) = server
            .post("/kubernetes-ai-agent-ingest/register", &project, &body)
            .await?;

        let expected = match waits {
            true => (StatusCode::FORBIDDEN, json!("legacy_runner_online")),
            false => (StatusCode::OK, Value::Null),
        };
        assert_eq!((status, answer["reason"].clone()), expected, "{row}");
    }
    Ok(())
}

/// The Kubernetes AI agent of the cluster `prod-eu`, registered `hours` ago: what it signs its
/// heartbeats with.
async fn ai_agent(server: &Server, project: &Project, hours: i32) -> Result<Value, Box<dyn Error>> {
    let body = json!({ "clusterName": "prod-eu" });
    let (status, _, agent) = server
        .post("/kubernetes-ai-agent-ingest/register", project, &body)
        .await?;
    assert_eq!(status, StatusCode::OK, "{agent}");
    sqlx::query(
        r#"UPDATE "KubernetesAiAgent" SET "createdAt" = now() - $2 * interval '1 hour'
           WHERE "_id" = $1::uuid"#,
    )
    .bind(agent["agentId"].as_str())
    .bind(hours)
    .execute(&server.pool)
    .await?;
    Ok(agent)
}

/// Whether the Runner `id` is still one of its project's after a heartbeat of `agent`.
async fn stays_after_a_heartbeat(
    server: &Server,
    project: &Project,
    agent: &Value,
    id: Uuid,
) -> Result<bool, Box<dyn Error>> {
    let (status, _, answer) = server
        .post("/kubernetes-ai-agent-ingest/heartbeat", project, agent)
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let stays = r#"SELECT "deletedAt" IS NULL FROM "Runner" WHERE "_id" = $1"#;
    Ok(sqlx::query_scalar(stays)
        .bind(id)
        .fetch_one(&server.pool)
        .await?)
}

/// A rule for automatic fixes that names the Runner `id`.
async fn rule_for(pool: &PgPool, project: &Project, id: Uuid) -> Result<(), Box<dyn Error>> {
    sqlx::query(
        r#"WITH rule AS (
             INSERT INTO "AutoRemediationRule" (version, "projectId", name, "triggerEntityType")
             VALUES (1, $1, 'Restart', 'Incident') RETURNING _id
           )
           INSERT INTO "AutoRemediationRuleRunner" ("autoRemediationRuleId", "runnerId")
           SELECT _id, $2 FROM rule"#,
    )
    .bind(project.id)
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

/// The Runner that an older chart ran in the cluster is removed once the Kubernetes AI agent that
/// replaced it has been there for a day and nothing was heard from it for a week. The feed says
/// so. It stays where somebody may still need it.
#[tokio::test]
async fn the_runner_of_an_older_chart_is_removed_once_nobody_needs_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let server = Server::new(&pool);
    let days = |days: i64| Some(days * 24 * 60 * 60);
    let nothing = || json!({});
    for (case, hours, silent, runs_runbooks, holds, is_in_a_rule, stays) in [
        (
            "nobody needs it",
            25,
            days(8),
            false,
            nothing(),
            false,
            false,
        ),
        ("a new agent", 23, days(8), false, nothing(), false, true),
        ("here this week", 25, days(6), false, nothing(), false, true),
        ("never connected", 25, None, false, nothing(), false, true),
        ("runs runbooks", 25, days(8), true, nothing(), false, true),
        (
            "a repository's",
            25,
            days(8),
            false,
            json!({ "repositories": 1 }),
            false,
            true,
        ),
        (
            "has a secret",
            25,
            days(8),
            false,
            json!({ "secrets": 1 }),
            false,
            true,
        ),
        (
            "another cluster's",
            25,
            days(8),
            false,
            json!({ "clusters": 1 }),
            false,
            true,
        ),
        ("in a rule", 25, days(8), false, nothing(), true, true),
    ] {
        let project = server.project().await?;
        let id = Uuid::new_v4();
        let row = json!({
            "name": "kubernetes-agent/prod-eu", "key": id, "status": "disconnected",
            "secondsSilent": silent, "canRunRunbooks": runs_runbooks,
        });
        runner(&pool, &project, id, &row).await?;
        let was_bound = json!({ "boundAt": true });
        let cluster_id = cluster(&pool, &project, "prod-eu", &was_bound, Some(id)).await?;
        holdings(&pool, &project, &holds, id).await?;
        if is_in_a_rule {
            rule_for(&pool, &project, id).await?;
        }
        let agent = ai_agent(&server, &project, hours).await?;
        let stayed = stays_after_a_heartbeat(&server, &project, &agent, id).await?;
        assert_eq!(stayed, stays, "{case}");

        let (bound_to, is_bound_once): (Option<Uuid>, bool) = sqlx::query_as(
            r#"SELECT "aiAccessRunnerId", "aiAccessRunnerBoundAt" IS NOT NULL
               FROM "KubernetesCluster" WHERE "_id" = $1"#,
        )
        .bind(cluster_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(
            (bound_to, is_bound_once),
            (stays.then_some(id), true),
            "{case}"
        );
        let said: Vec<String> = sqlx::query_scalar(
            r#"SELECT "feedInfoInMarkdown" FROM "KubernetesClusterFeed"
               WHERE "kubernetesClusterId" = $1 AND "feedInfoInMarkdown" LIKE '🧹%'"#,
        )
        .bind(cluster_id)
        .fetch_all(&pool)
        .await?;
        let removed = "🧹 The previous in-cluster Runner **kubernetes-agent/prod-eu** was removed. The Kubernetes AI agent replaced it, and it had been offline for over 7 days.";
        let expected: &[&str] = if stays { &[] } else { &[removed] };
        assert_eq!(said, expected, "{case}");
    }
    Ok(())
}

/// A server looks at a cluster once an hour, and the agent is answered when that fails.
#[tokio::test]
async fn a_heartbeat_looks_for_an_unused_runner_once_an_hour_and_never_fails_for_it() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let server = Server::new(&pool);
    let project = server.project().await?;
    let id = Uuid::new_v4();
    let row = json!({
        "name": "kubernetes-agent/prod-eu", "key": id, "status": "connected",
        "secondsSilent": 8 * 24 * 60 * 60, "canRunRunbooks": false,
    });
    runner(&pool, &project, id, &row).await?;
    rule_for(&pool, &project, id).await?;
    let agent = ai_agent(&server, &project, 25).await?;
    assert!(stays_after_a_heartbeat(&server, &project, &agent, id).await?);

    // Nobody needs it from now on, which this server sees in an hour.
    sqlx::query(r#"UPDATE "AutoRemediationRule" SET "deletedAt" = now()"#)
        .execute(&pool)
        .await?;
    assert!(stays_after_a_heartbeat(&server, &project, &agent, id).await?);
    let rename = |from: &str, to: &str| {
        let sql = format!(r#"ALTER TABLE "{from}" RENAME TO "{to}""#);
        sqlx::query(AssertSqlSafe(sql)).execute(&pool)
    };
    rename("AutoRemediationRuleRunner", "Elsewhere").await?;
    let another = Server::new(&pool);
    assert!(stays_after_a_heartbeat(&another, &project, &agent, id).await?);
    rename("Elsewhere", "AutoRemediationRuleRunner").await?;
    let another = Server::new(&pool);
    assert!(!stays_after_a_heartbeat(&another, &project, &agent, id).await?);
    Ok(())
}

/// What it is registered for: `kubectl` on its own cluster, however its chart wrote the
/// cluster's name. A command for another is failed at once, saying so.
#[tokio::test]
async fn a_registered_runner_is_handed_the_commands_of_its_own_cluster() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let server = Server::new(&pool);
    let project = server.project().await?;
    let own = cluster(&pool, &project, "prod-eu", &Value::Null, None).await?;
    let other = cluster(&pool, &project, "prod-us", &Value::Null, None).await?;
    let body = json!({ "clusterName": "PROD-EU" });
    let (status, _, runner) = server.post(REGISTER, &project, &body).await?;
    assert_eq!(status, StatusCode::OK, "{runner}");
    assert_eq!(runner["clusterId"], json!(own));

    let mut jobs = Vec::new();
    for cluster in [other, own] {
        let job: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "RunnerJob" (version, "projectId", "targetAgentId", "kubernetesClusterId",
                 origin, "stepId", "stepType", status, script, payload, "timeoutInMs", "claimDeadlineAt")
               VALUES (1, $1, $2::uuid, $3, 'AiInvestigation', 'step-1', 'Kubectl', 'Pending',
                 '', '{"args": ["get", "pods"]}', 30000, now() + interval '5 minutes')
               RETURNING _id"#,
        )
        .bind(project.id)
        .bind(runner["runnerId"].as_str())
        .bind(cluster)
        .fetch_one(&pool)
        .await?;
        jobs.push(job);
    }

    let asks = json!({
        "agentId": runner["runnerId"],
        "agentKey": runner["runnerKey"],
        "allowedOrigins": ["AiInvestigation", "AiRemediation"],
        "stepTypes": ["Kubectl"],
    });
    let mut claimed = Vec::new();
    for _ in 0..2 {
        let (status, _, answer) = server
            .post("/runner-ingest/claim-next-job", &project, &asks)
            .await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        claimed.push(answer["job"]["jobId"].clone());
    }
    assert_eq!(claimed, [Value::Null, json!(jobs[1])]);
    let refused: (String, Option<String>) =
        sqlx::query_as(r#"SELECT status, "errorMessage" FROM "RunnerJob" WHERE "_id" = $1"#)
            .bind(jobs[0])
            .fetch_one(&pool)
            .await?;
    let why = "This kubectl command is for cluster \"prod-us\" but this Runner is the in-cluster Runner of cluster \"PROD-EU\", so it was not run. Install the Kubernetes AI agent on cluster \"prod-us\".";
    assert_eq!(refused, ("Failed".to_string(), Some(why.to_string())));
    Ok(())
}

/// A Runner is the chart's by its name or by what it reports of its pod, never because a cluster
/// is bound to it. A project's own one goes on with its runbooks' steps and their variables, and
/// is handed no `kubectl` of the cluster's; the chart's is handed `kubectl` alone, bound or not.
#[tokio::test]
async fn a_cluster_bound_to_a_projects_own_runner_takes_no_work_from_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let server = Server::new(&pool);
    let project = server.project().await?;
    sqlx::query(
        r#"INSERT INTO "RunbookVariable" (version, "projectId", name, value)
           VALUES (1, $1, 'REGION', 'eu')"#,
    )
    .bind(project.id)
    .execute(&pool)
    .await?;
    let own = Uuid::new_v4();
    let build_host = json!({
        "name": "build-host", "key": "build-hosts-key", "status": "connected",
        "secondsSilent": 1, "canRunRunbooks": true, "hostInfo": { "hostname": "build-host" },
    });
    runner(&pool, &project, own, &build_host).await?;
    let bound = cluster(&pool, &project, "prod-eu", &Value::Null, Some(own)).await?;
    let body = json!({ "clusterName": "prod-us" });
    let (status, _, charts) = server.post(REGISTER, &project, &body).await?;
    assert_eq!(status, StatusCode::OK, "{charts}");
    sqlx::query(
        r#"UPDATE "Runner" SET "canRunRunbooks" = TRUE, "canRunAiCommands" = TRUE
           WHERE "projectId" = $1"#,
    )
    .bind(project.id)
    .execute(&pool)
    .await?;

    let script = "deploy {{global.variables.REGION}}";
    let mut jobs = Vec::new();
    for (target, origin, step_type, of) in [
        (json!(own), "Runbook", "Bash", None),
        (json!(own), "AiInvestigation", "Kubectl", Some(bound)),
        (charts["runnerId"].clone(), "Runbook", "Bash", None),
    ] {
        let job: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "RunnerJob" (version, "projectId", "targetAgentId", origin, "stepId",
                 "stepType", status, script, payload, "timeoutInMs", "claimDeadlineAt",
                 "kubernetesClusterId")
               VALUES (1, $1, $2::uuid, $3, 'step-1', $4, 'Pending', $5, $6, 30000,
                 now() + interval '5 minutes', $7)
               RETURNING _id"#,
        )
        .bind(project.id)
        .bind(target.as_str())
        .bind(origin)
        .bind(step_type)
        .bind(script)
        .bind(json!({ "script": script }))
        .bind(of)
        .fetch_one(&pool)
        .await?;
        jobs.push(job);
    }
    let claims = |id: &Value, key: &Value| json!({ "agentId": id, "agentKey": key });
    let own_claims = claims(&json!(own), &build_host["key"]);
    let charts_claims = claims(&charts["runnerId"], &charts["runnerKey"]);
    let claim = "/runner-ingest/claim-next-job";
    let (status, _, answer) = server.post(claim, &project, &own_claims).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["job"]["script"], json!("deploy eu"), "{answer}");
    let (status, _, answer) = server.post(claim, &project, &own_claims).await?;
    assert_eq!((status, &answer["job"]), (StatusCode::OK, &Value::Null));
    let why: Option<String> =
        sqlx::query_scalar(r#"SELECT "errorMessage" FROM "RunnerJob" WHERE "_id" = $1"#)
            .bind(jobs[1])
            .fetch_one(&pool)
            .await?;
    assert!(
        why.as_deref()
            .is_some_and(|why| why.contains("this Runner is not one, so it was not run")),
        "{why:?}"
    );
    for is_bound in [true, false] {
        if !is_bound {
            sqlx::query(r#"UPDATE "KubernetesCluster" SET "aiAccessRunnerId" = NULL"#)
                .execute(&pool)
                .await?;
        }
        let (status, _, answer) = server.post(claim, &project, &charts_claims).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(answer["job"], Value::Null, "bound: {is_bound}");
    }
    Ok(())
}

/// The Runner itself against this server. What a heartbeat says of the host takes the place of
/// what is known of it, so each says what the registration said of the cluster. When somebody
/// deletes the Runner, the pod that is still running makes the cluster another one.
#[tokio::test]
async fn an_in_cluster_runner_stays_its_clusters_and_comes_back_when_it_is_deleted() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let server = Server::new(&pool);
    let project = server.project().await?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let home = tempfile::TempDir::new()?;
    let port = std::net::TcpListener::bind("0.0.0.0:0")?
        .local_addr()?
        .port();
    let mut env = EnvSource::new();
    env.set(
        "ONEUPTIME_URL",
        format!("http://{}", listener.local_addr()?),
    );
    env.set("ONEUPTIME_INGESTION_KEY", &project.key);
    env.set("TMPDIR", home.path().display().to_string());
    env.set("PORT", port.to_string());
    for (name, value) in [
        ("ONEUPTIME_KUBERNETES_CLUSTER_NAME", "Prod-EU"),
        ("ONEUPTIME_KUBERNETES_AGENT_CHART_VERSION", "14.0.8"),
        ("ONEUPTIME_KUBECTL_ALLOW_WRITES", "true"),
        ("ONEUPTIME_KUBECTL_WRITE_NAMESPACES", "web"),
    ] {
        env.set(name, value);
    }
    let mut config = RunnerConfig::from_env(&env)?;
    config.heartbeat_interval_ms = 50;
    let router = server.router.clone();
    tokio::spawn(async move { axum::serve(listener, router).await });
    let (stop, stopped) = watch::channel(false);
    let running = tokio::spawn(RunnerRuntime::from_config(config)?.run_until(stopped));

    let mut before = None;
    for _ in 0..2 {
        let mut heard = None;
        for _ in 0..400 {
            heard = sqlx::query_as::<_, (Uuid, String, Value)>(
                r#"SELECT "_id", name, "hostInfo" FROM "Runner"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "hostInfo" ? 'hostname'"#,
            )
            .bind(project.id)
            .fetch_optional(&pool)
            .await?;
            if heard.is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        let (id, name, host_info) = heard.ok_or("no Runner's heartbeat came")?;
        assert_eq!(name, "kubernetes-agent/Prod-EU");
        assert_ne!(before, Some(id));
        let known = &host_info["kubernetes"];
        assert_eq!(known["clusterIdentifier"], "Prod-EU");
        assert_eq!(known["agentChartVersion"], "14.0.8");
        assert_eq!(known["allowWrites"], true);
        assert_eq!(known["writeNamespaces"], json!(["web"]));
        sqlx::query(r#"UPDATE "Runner" SET "deletedAt" = now() WHERE "_id" = $1"#)
            .bind(id)
            .execute(&pool)
            .await?;
        before = Some(id);
    }
    stop.send(true)?;
    running.await??;
    Ok(())
}
