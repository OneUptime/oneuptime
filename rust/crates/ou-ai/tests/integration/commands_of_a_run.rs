//! The commands a run of OneUptime AI sends to the agents of a project's clusters and other
//! infrastructure (#18145, #18148): as many as it needs, held to what an hour allows; a long
//! output read to its end; an agent that does not answer asked once; none that no longer fits
//! into the run's time; and what came of each said as it was, to the model, in the run's
//! activity, in its report and on the page of the agent. The cases of Node's toolkits for the
//! two and of their job runners, on PostgreSQL.

use std::sync::Arc;
use std::time::{Duration, Instant};

use ou_ai::*;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::runs_a_limit_stops::{tool, Failure, Limits, Reply, Scripted, Shop};

type TestResult = Result<(), Failure>;

pub(crate) const NOW: Duration = Duration::ZERO;
pub(crate) const PODS: &str =
    "NAME      READY   STATUS             RESTARTS\ncheckout  0/1     CrashLoopBackOff   12";
const NOT_FOUND: &str =
    "[stdout]\n\n[stderr]\nError from server (NotFound): pods \"made-up-pod\" not found";
const FORBIDDEN: &str = "[stdout]\n\n[stderr]\nError from server (Forbidden): events is forbidden: User \"system:serviceaccount:oneuptime:agent\" cannot list resource \"events\"";

/// What the agents of a project do with a command.
#[derive(Debug, Clone)]
pub(crate) enum Does {
    /// Run it: what it exits with, and what it prints.
    Run(i32, String),
    /// Refuse it, in these words.
    Refuse(&'static str),
    /// Take it, and go silent.
    TakeIt,
    /// Not look for it.
    Nothing,
}

pub(crate) fn prints(output: &str) -> Does {
    Does::Run(0, output.to_string())
}

/// Plays the agents of `pool`'s projects: a command has ended, or was given up on, by the time
/// it is waited for, as the first of `does` says whose pattern it is `LIKE`.
pub(crate) async fn play_agents(pool: &PgPool, does: &[(&str, Does)]) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(
        r#"CREATE TABLE IF NOT EXISTS "Played" (
               place serial, pattern text, status text, code int, output text, why text, taken bool);
           TRUNCATE "Played";
           CREATE OR REPLACE FUNCTION play_agent() RETURNS trigger LANGUAGE plpgsql AS $$
           DECLARE does "Played";
           BEGIN
             SELECT * INTO does FROM "Played" WHERE NEW.script LIKE pattern ORDER BY place LIMIT 1;
             IF NOT FOUND THEN RETURN NEW; END IF;
             NEW.status := does.status;
             NEW."exitCode" := does.code;
             NEW.output := does.output;
             NEW."errorMessage" := does.why;
             IF does.taken THEN
               NEW."claimedAt" := now();
               NEW."leaseExpiresAt" := now() - interval '1 second';
             ELSE
               NEW."claimDeadlineAt" := now() - interval '1 second';
             END IF;
             RETURN NEW;
           END $$;
           CREATE OR REPLACE TRIGGER play_agent BEFORE INSERT ON "RunnerJob"
             FOR EACH ROW EXECUTE FUNCTION play_agent();"#,
    )
    .execute(pool)
    .await?;
    for (pattern, does) in does {
        let (status, code, output, why, is_taken) = match does {
            Does::Run(0, output) => ("Succeeded", Some(0), Some(output.clone()), None, true),
            Does::Run(code, output) => {
                let why = Some(format!("Exit code {code}"));
                ("Failed", Some(*code), Some(output.clone()), why, true)
            }
            Does::Refuse(why) => ("Failed", None, None, Some(why.to_string()), true),
            Does::TakeIt => ("Running", None, None, None, true),
            Does::Nothing => ("Pending", None, None, None, false),
        };
        sqlx::query(
            r#"INSERT INTO "Played" (pattern, status, code, output, why, taken)
               VALUES ($1, $2, $3, $4, $5, $6)"#,
        )
        .bind(pattern)
        .bind(status)
        .bind(code)
        .bind(output)
        .bind(why)
        .bind(is_taken)
        .execute(pool)
        .await?;
    }
    Ok(())
}

/// An AI service of the project's own, unless it has one: without any, an investigation looks at
/// nothing of the project's infrastructure.
pub(crate) async fn ai_service(pool: &PgPool, project: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "LlmProvider" (version, "projectId", name, slug, "llmType", "isGlobalLlm")
           SELECT 1, $1, 'Model', 'model', 'OpenAI', FALSE
            WHERE NOT EXISTS (SELECT 1 FROM "LlmProvider" WHERE "projectId" = $1)"#,
    )
    .bind(project)
    .execute(pool)
    .await?;
    Ok(())
}

/// A cluster `name` of the project, with a connected agent, where its incidents are.
pub(crate) async fn cluster(pool: &PgPool, project: Uuid, name: &str) -> Result<Uuid, sqlx::Error> {
    ai_service(pool, project).await?;
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "KubernetesCluster" ("_id", version, "projectId", name, slug, "clusterIdentifier")
           VALUES ($1, 1, $2, $3, $3, $3)"#,
    )
    .bind(id)
    .bind(project)
    .bind(name)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "KubernetesAiAgent" (version, "projectId", "kubernetesClusterId", "connectionStatus", "lastAliveAt")
           VALUES (1, $1, $2, 'connected', now())"#,
    )
    .bind(project)
    .bind(id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentKubernetesCluster" ("incidentId", "kubernetesClusterId")
           SELECT "_id", $2 FROM "Incident" WHERE "projectId" = $1"#,
    )
    .bind(project)
    .bind(id)
    .execute(pool)
    .await?;
    Ok(id)
}

/// A Docker host `name` of the project, with a connected agent, where its incidents are.
async fn docker_host(pool: &PgPool, project: Uuid, name: &str) -> Result<Uuid, sqlx::Error> {
    ai_service(pool, project).await?;
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DockerHost" ("_id", version, "projectId", name, slug, "hostIdentifier")
           VALUES ($1, 1, $2, $3, $3, $3)"#,
    )
    .bind(id)
    .bind(project)
    .bind(name)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ResourceAiAgent" (version, "projectId", "resourceType", "resourceId", "resourceIdentifier", "connectionStatus", "lastAliveAt", posture)
           VALUES (1, $1, 'DockerHost', $2, $3, 'connected', now(), $4)"#,
    )
    .bind(project)
    .bind(id)
    .bind(name)
    .bind(json!({ "resourceType": "DockerHost", "resourceIdentifier": name }))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentDockerHost" ("incidentId", "dockerHostId")
           SELECT "_id", $2 FROM "Incident" WHERE "projectId" = $1"#,
    )
    .bind(project)
    .bind(id)
    .execute(pool)
    .await?;
    Ok(id)
}

/// `run_kubectl` on `cluster`, as the model asks for it.
pub(crate) fn kubectl(cluster: Uuid, command: &str) -> (&'static str, Value) {
    let arguments = json!({ "clusterId": cluster, "command": command, "rationale": "To see it" });
    ("run_kubectl", arguments)
}

/// `run_infrastructure_command` on the Docker host `host`.
fn docker(host: Uuid, command: &str) -> (&'static str, Value) {
    let arguments = json!({
        "resourceType": "DockerHost", "resourceId": host, "command": command, "rationale": "To see it"
    });
    ("run_infrastructure_command", arguments)
}

/// The tools of the run `run` of the project.
pub(crate) fn tools_of(shop: &Shop, run: Uuid) -> PgClickHouseToolExecutor {
    PgClickHouseToolExecutor::new(
        shop.pool.clone(),
        None,
        ToolCallerContext {
            project_id: shop.project,
            user_id: None,
            ai_run_id: Some(run),
            allow_mutations: false,
            shared_report_of: Some(shop.incident),
        },
    )
}

/// What `tools` answer to `call`.
pub(crate) async fn answer(
    tools: &PgClickHouseToolExecutor,
    shop: &Shop,
    call: (&'static str, Value),
) -> Result<ToolExecutionOutcome, String> {
    let arguments: Map<String, Value> = call.1.as_object().cloned().unwrap_or_default();
    tools
        .execute_observability_tool(&shop.project.to_string(), call.0, &arguments)
        .await
}

/// The commands that were queued, the first first.
pub(crate) async fn queued(pool: &PgPool) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT script FROM "RunnerJob" WHERE length(script) > 0 ORDER BY "createdAt""#,
    )
    .fetch_all(pool)
    .await
}

/// What the model was told of each call of its run, in order.
pub(crate) fn told(model: &Scripted) -> Vec<String> {
    let asked = model.asked();
    let last = asked
        .iter()
        .map(|request| request.messages.as_slice())
        .max_by_key(|messages| messages.len())
        .unwrap_or_default();
    last.iter()
        .filter(|message| message.role == MessageRole::Tool)
        .map(|message| message.content.clone())
        .collect()
}

pub(crate) fn no_limits() -> Arc<Limits> {
    Arc::new(Limits(AIAgentRunLimits::default()))
}

/// An investigation runs the commands it needs, thirty here, and its report counts them.
#[tokio::test]
async fn an_investigation_sends_as_many_commands_as_it_needs() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let shop = Shop::new(pool.clone()).await?;
    let prod = cluster(&pool, shop.project, "prod").await?;
    play_agents(&pool, &[("%", prints(PODS))]).await?;
    let ten = |from: usize| {
        let calls = (from..from + 10)
            .map(|area| kubectl(prod, &format!("kubectl get pods -n shop-{area}")))
            .collect();
        (NOW, Reply::Tools(calls))
    };
    let model = Arc::new(Scripted::new(vec![
        ten(1),
        ten(11),
        ten(21),
        (
            NOW,
            Reply::Says("**Summary** — every shop restarts [C1][C30]."),
        ),
    ]));
    let run = shop.investigation().await?;
    let done = shop.work_on(Some(run), &model, &no_limits()).await?;
    assert_eq!(done.tool_calls, 30);
    assert_eq!(queued(&pool).await?.len(), 30);
    let answers = told(&model);
    assert!(
        answers.len() == 30 && answers.iter().all(|answer| answer.contains(PODS)),
        "{answers:?}"
    );
    let report = shop.report().await?.ok_or("a report is posted")?;
    for part in [
        "- **[C1]** kubectl get pods -n shop-1 on cluster \"prod\" — succeeded",
        "read-only, 30 kubectl commands run on your Kubernetes clusters",
    ] {
        assert!(report.contains(part), "{part}\n{report}");
    }
    Ok(())
}

/// Queues, `minutes` ago, `count` commands of `lane` that `origin` asked for, with nothing to
/// run: [`queued`] leaves them out.
async fn queued_before(
    shop: &Shop,
    lane: &str,
    origin: &str,
    (run, fix): (Option<Uuid>, Option<Uuid>),
    (count, minutes): (i32, i32),
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "RunnerJob" (version, "projectId", "stepId", "runsOnGlobalRunner", status,
               script, "timeoutInMs", "claimDeadlineAt",
               "stepType", origin, "aiRunId", "autoRemediationSuggestionId", "createdAt")
           SELECT 1, $1, 'ai-' || at, FALSE, 'Succeeded', '', 30000, now(), $2, $3, $4, $5,
                  now() - make_interval(mins => $6)
             FROM generate_series(1, $7) at"#,
    )
    .bind(shop.project)
    .bind(lane)
    .bind(origin)
    .bind(run)
    .bind(fix)
    .bind(minutes)
    .bind(count)
    .execute(&shop.pool)
    .await?;
    Ok(())
}

/// A fix of the project, which reads and changes with commands of its own.
async fn a_fix(shop: &Shop) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "AutoRemediationSuggestion" (version, "projectId", "incidentId", status, "executionMode", "suggestionType")
           VALUES (1, $1, $2, 'Planning', 'FullAuto', 'CommandPlan') RETURNING "_id""#,
    )
    .bind(shop.project)
    .bind(shop.incident)
    .fetch_one(&shop.pool)
    .await
}

/// 240 commands an hour on the clusters and 240 on everything else (#18145): then the model is
/// told so and goes on with what it has. What a person tests, and what a fix asks for, is
/// neither counted nor held back.
#[tokio::test]
async fn an_hour_allows_so_many_commands_on_clusters_and_on_the_rest() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let shop = Shop::new(pool.clone()).await?;
    let prod = cluster(&pool, shop.project, "prod").await?;
    let web = docker_host(&pool, shop.project, "web-1").await?;
    let run = shop.investigation().await?;
    let fix = a_fix(&shop).await?;
    let investigation = "AiInvestigation";
    for (lane, origin, of, how_many) in [
        ("Kubectl", investigation, (Some(run), None), (238, 59)),
        // None of these counts: a connection test, what a fix reads and changes, and what is
        // more than an hour ago.
        ("Kubectl", investigation, (None, None), (300, 1)),
        ("Kubectl", investigation, (Some(run), Some(fix)), (300, 1)),
        ("Kubectl", "AiRemediation", (Some(run), Some(fix)), (300, 1)),
        ("Kubectl", investigation, (Some(run), None), (300, 61)),
        (
            "ResourceCommand",
            investigation,
            (Some(run), None),
            (239, 5),
        ),
    ] {
        queued_before(&shop, lane, origin, of, how_many).await?;
    }
    play_agents(&pool, &[("%", prints(PODS))]).await?;

    let tools = tools_of(&shop, run);
    let pods = || kubectl(prod, "kubectl get pods -n shop");
    let containers = || docker(web, "docker ps -a");
    // Two of the project's runs ask for the 240th and the 241st at once: one of them is sent.
    assert!(answer(&tools, &shop, pods()).await?.success);
    let others = tools_of(&shop, shop.investigation().await?);
    let (one, two) = tokio::join!(
        answer(&tools, &shop, pods()),
        answer(&others, &shop, pods())
    );
    let (one, two) = (one?, two?);
    let refused = match (one.success, two.success) {
        (true, false) => two,
        (false, true) => one,
        sent => return Err(format!("{sent:?} were sent").into()),
    };
    let limit = "This project has run 240 AI investigation commands in the last hour, which is its limit (240). No further cluster commands can run this hour.";
    assert!(refused.text.contains(limit), "{}", refused.text);
    assert!(
        refused.text.contains("Continue with OneUptime telemetry"),
        "{}",
        refused.text
    );
    assert_eq!(
        refused.error_message.as_deref(),
        Some(format!("No command was run on cluster \"prod\": {limit}").as_str())
    );
    assert_eq!(queued(&pool).await?.len(), 2);

    // The rest of the infrastructure has a limit of its own.
    assert!(answer(&tools, &shop, containers()).await?.success);
    let refused = answer(&tools, &shop, containers()).await?;
    let limit = "This project has run 240 AI investigation commands on its infrastructure in the last hour, which is its limit (240). No further infrastructure commands can run this hour.";
    assert!(
        !refused.success && refused.text.contains(limit),
        "{}",
        refused.text
    );

    // A connection test and what a fix reads go on.
    for (ai_run_id, suggestion_id) in [(None, None), (Some(run), Some(fix))] {
        enqueue_kubectl_job(
            &pool,
            EnqueueKubectlJobRequest {
                project_id: shop.project,
                cluster_id: prod,
                command: "kubectl version".to_string(),
                origin: investigation.to_string(),
                ai_run_id,
                suggestion_id,
                timeout_in_ms: None,
                allow_writes: false,
            },
        )
        .await?;
    }

    // An hour later the investigations go on too.
    sqlx::query(r#"UPDATE "RunnerJob" SET "createdAt" = "createdAt" - interval '1 hour'"#)
        .execute(&pool)
        .await?;
    assert!(answer(&tools, &shop, pods()).await?.success);
    assert!(answer(&tools, &shop, containers()).await?.success);
    Ok(())
}

/// An agent that leaves a command unanswered is waited for once: the run sends it no other, says
/// so where it lists what it can reach, and goes on elsewhere.
#[tokio::test]
async fn an_agent_that_does_not_answer_is_asked_once() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let shop = Shop::new(pool.clone()).await?;
    let quiet = cluster(&pool, shop.project, "quiet").await?;
    let prod = cluster(&pool, shop.project, "prod").await?;
    play_agents(&pool, &[("%quiet%", Does::Nothing), ("%", prints(PODS))]).await?;
    let model = Arc::new(Scripted::new(vec![
        (
            NOW,
            Reply::Tools(vec![
                kubectl(quiet, "kubectl get pods -n quiet"),
                kubectl(quiet, "kubectl get events -n shop"),
                kubectl(quiet, "kubectl get nodes"),
                ("list_command_targets", json!({})),
                kubectl(prod, "kubectl get pods -n shop"),
            ]),
        ),
        (NOW, Reply::Says("**Summary** — checkout restarts [C2].")),
    ]));
    let run = shop.investigation().await?;
    shop.work_on(Some(run), &model, &no_limits()).await?;

    // One command for the agent that is down, and one for the other cluster's.
    assert_eq!(
        queued(&pool).await?,
        ["kubectl get pods -n quiet", "kubectl get pods -n shop"]
    );
    let answers = told(&model);
    assert!(
        answers[0].contains("The command was NOT run on cluster \"quiet\": its Kubernetes AI agent did not pick up \"kubectl get pods -n quiet\" within 60s"),
        "{answers:?}"
    );
    for refused in &answers[1..3] {
        assert!(
            refused.contains("is treated as unreachable for the rest of this investigation")
                && refused.contains(
                    "say in **Cluster access** that its Kubernetes AI agent did not respond"
                ),
            "{refused}"
        );
    }
    assert_eq!(
        answers[3]
            .matches("UNREACHABLE for the rest of this investigation")
            .count(),
        1,
        "{}",
        answers[3]
    );
    assert!(answers[4].contains(PODS), "{answers:?}");

    // However often it is asked, it costs the run no more of its time.
    let tools = tools_of(&shop, run);
    let ask = || kubectl(quiet, "kubectl get pods -n quiet");
    assert!(!answer(&tools, &shop, ask()).await?.success);
    let since = Instant::now();
    for _ in 0..50 {
        assert!(!answer(&tools, &shop, ask()).await?.success);
    }
    assert!(
        since.elapsed() < Duration::from_secs(10),
        "{:?}",
        since.elapsed()
    );
    assert_eq!(queued(&pool).await?.len(), 3);
    Ok(())
}

/// A command cannot be interrupted: one that could end after the run is given the time that is
/// left, and not sent when that is too little for any.
#[tokio::test]
async fn a_command_that_no_longer_fits_into_the_runs_time_is_not_sent() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let shop = Shop::new(pool.clone()).await?;
    let prod = cluster(&pool, shop.project, "prod").await?;
    play_agents(&pool, &[("%", prints(PODS))]).await?;
    let limited = |seconds: u64| {
        Arc::new(Limits(AIAgentRunLimits {
            max_wall_clock_ms: seconds * 1_000,
            ..AIAgentRunLimits::default()
        }))
    };
    let script = || {
        let (name, mut arguments) = kubectl(prod, "kubectl get pods -n shop");
        arguments["timeoutInMs"] = json!(120_000);
        Arc::new(Scripted::new(vec![
            (NOW, tool(name, arguments)),
            (NOW, Reply::Says("**Summary** — nothing was found.")),
        ]))
    };

    let model = script();
    let run = shop.investigation().await?;
    shop.work_on(Some(run), &model, &limited(16)).await?;
    let answers = told(&model);
    assert!(
        answers[0].contains("Not enough time is left before this investigation's time limit to run another command (about ")
            && answers[0].contains("a command needs at least 17s including the wait for the agent). Nothing was run."),
        "{answers:?}"
    );
    assert_eq!(queued(&pool).await?.len(), 0);

    let model = script();
    let run = shop.investigation().await?;
    shop.work_on(Some(run), &model, &limited(60)).await?;
    assert!(told(&model)[0].contains(PODS));
    let (timeout_ms, claim_window): (i32, f64) = sqlx::query_as(
        r#"SELECT "timeoutInMs", extract(epoch FROM "claimDeadlineAt" - "createdAt")::float8 FROM "RunnerJob""#,
    )
    .fetch_one(&pool)
    .await?;
    // Ten seconds for its agent to take it, and what is left of the minute to run.
    assert!((35_000..=44_000).contains(&timeout_ms), "{timeout_ms}");
    assert!((9.9..=10.1).contains(&claim_window), "{claim_window}");
    Ok(())
}

/// One line of a run's activity: how a call ended, its citation, its rows and its error.
type ActivityLine = (String, Option<String>, Option<i64>, Option<String>);

/// What the activity of `run` says of the calls that ended, and all of it as it is stored.
async fn activity_of(pool: &PgPool, run: Uuid) -> Result<(Vec<ActivityLine>, String), sqlx::Error> {
    let lines = sqlx::query_as(
        r#"SELECT "eventType", "resultSummary" ->> 'citationLabel',
                  ("resultSummary" ->> 'rowCount')::bigint, "resultSummary" ->> 'errorMessage'
             FROM "AIRunEvent"
            WHERE "aiRunId" = $1 AND "eventType" IN ('ToolCallCompleted', 'ToolCallFailed')
            ORDER BY sequence"#,
    )
    .bind(run)
    .fetch_all(pool)
    .await?;
    let all: String = sqlx::query_scalar(
        r#"SELECT string_agg(to_jsonb(e)::text, E'\n') FROM "AIRunEvent" e WHERE "aiRunId" = $1"#,
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    Ok((lines, all))
}

/// Ended with an error, printed nothing, no result, not picked up, refused: each is told as what
/// it was, to the model, in the activity and in the evidence of the report. What a command
/// printed is in none of what others read.
#[tokio::test]
async fn what_came_of_a_command_is_said_as_it_was() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let shop = Shop::new(pool.clone()).await?;
    let prod = cluster(&pool, shop.project, "prod").await?;
    let quiet = cluster(&pool, shop.project, "quiet").await?;
    let web = docker_host(&pool, shop.project, "web-1").await?;
    play_agents(
        &pool,
        &[
            ("%made-up-pod%", Does::Run(1, NOT_FOUND.to_string())),
            ("%events%", prints("")),
            ("%logs%", Does::TakeIt),
            ("%quiet%", Does::Nothing),
            (
                "%nodes%",
                Does::Refuse("Refused by the agent: made-up words."),
            ),
            (
                "docker container inspect%",
                Does::Run(
                    125,
                    "[stderr]\nmade-up-container: no such container".to_string(),
                ),
            ),
            ("%", prints("made-up-row")),
        ],
    )
    .await?;
    let commands = vec![
        kubectl(prod, "kubectl get pod made-up-pod -n shop"),
        kubectl(prod, "kubectl get events -n shop"),
        kubectl(prod, "kubectl logs checkout -n shop"),
        kubectl(prod, "kubectl get nodes"),
        kubectl(quiet, "kubectl get pods -n quiet"),
        docker(web, "docker ps -a"),
        docker(web, "docker container inspect checkout"),
        docker(web, "docker logs --tail 200 checkout"),
    ];
    let model = Arc::new(Scripted::new(vec![
        (NOW, Reply::Tools(commands)),
        (NOW, Reply::Says("**Summary** — checkout is gone [C1].")),
    ]));
    let run = shop.investigation().await?;
    shop.work_on(Some(run), &model, &no_limits()).await?;

    let answers = told(&model);
    for (answer, parts) in answers.iter().zip([
        vec![
            "FAILED (exit code: 1, error: Exit code 1).",
            "pods \"made-up-pod\" not found",
        ],
        vec!["SUCCEEDED (exit code: 0).", "(no output)"],
        vec![
            "The Kubernetes AI agent took this command but did not report a result in time",
            "Whether it ran, and what it did, is unknown.",
            "Nothing from this command is evidence.",
        ],
        vec![
            "Refused by the agent: made-up words.",
            "mention in **Cluster access** that the command could not run",
        ],
        vec!["The command was NOT run on cluster \"quiet\""],
        vec!["SUCCEEDED (exit code: 0).", "made-up-row"],
        vec![
            "FAILED (exit code: 125, error: Exit code 125).",
            "no such container",
        ],
        vec![
            "The Docker AI agent took this command",
            "mention in **Infrastructure access** that its Docker AI agent stopped responding",
        ],
    ]) {
        for part in parts {
            assert!(answer.contains(part), "{part}\n{answer}");
        }
    }

    let (lines, all) = activity_of(&pool, run).await?;
    let ran = |label: &str, rows| {
        (
            "ToolCallCompleted".to_string(),
            Some(label.to_string()),
            Some(rows),
            None,
        )
    };
    let no_result = |why: &str| {
        (
            "ToolCallFailed".to_string(),
            None,
            None,
            Some(why.to_string()),
        )
    };
    assert_eq!(
        lines,
        [
            ran("kubectl get pod made-up-pod -n shop on cluster \"prod\"", 0),
            ran("kubectl get events -n shop on cluster \"prod\"", 1),
            no_result("kubectl result unknown: the Kubernetes AI agent of cluster \"prod\" took the command, but no result came back, so whether it ran is unknown."),
            no_result("No result came back from cluster \"prod\": the command was refused, or the Kubernetes AI agent did not run it."),
            no_result("No command was run on cluster \"quiet\": its Kubernetes AI agent did not pick up the command in time."),
            ran("`docker ps -a` on Docker host \"web-1\"", 1),
            ran("`docker container inspect checkout` on Docker host \"web-1\"", 0),
            no_result("infrastructure command result unknown: the Docker AI agent of Docker host \"web-1\" took the command, but no result came back, so whether it ran is unknown."),
        ]
    );
    // The commands are there, never what they printed or what an agent said of them.
    for printed in [
        "not found",
        "no such container",
        "made-up-row",
        "made-up words",
    ] {
        assert!(!all.contains(printed), "{printed} is in the activity");
    }

    let report = shop.report().await?.ok_or("a report is posted")?;
    let evidence = "**Evidence checked**\n- **[C1]** kubectl get pod made-up-pod -n shop on cluster \"prod\" — kubectl returned an error\n- **[C2]** kubectl get events -n shop on cluster \"prod\" — succeeded\n- **[C3]** `docker ps -a` on Docker host \"web-1\" — succeeded\n- **[C4]** `docker container inspect checkout` on Docker host \"web-1\" — command returned an error\n";
    assert!(report.contains(evidence), "{report}");
    // Only what ran is counted as run, and no command as a query.
    let counts = "read-only, 2 kubectl commands run on your Kubernetes clusters and 2 infrastructure commands run on your infrastructure";
    assert!(report.contains(counts), "{report}");
    assert!(!report.contains("made-up-row"), "{report}");
    Ok(())
}

/// The model reads the first page of a long output, is told where the errors start that it does
/// not see, and reads on to them.
#[tokio::test]
async fn an_investigation_reads_a_long_output_to_its_end() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let shop = Shop::new(pool.clone()).await?;
    let prod = cluster(&pool, shop.project, "prod").await?;
    let listing = "checkout  1/1  Running  0  90d\n".repeat(3_000);
    let whole =
        format!("[stdout]\n{listing}\n[stderr]\nError from server: the last page timed out");
    let starts_at = whole.rfind("[stderr]").ok_or("it has errors")?;
    play_agents(&pool, &[("%", Does::Run(1, whole.clone()))]).await?;
    let model = Arc::new(Scripted::new(vec![
        (
            NOW,
            Reply::Tools(vec![kubectl(prod, "kubectl get pods -A")]),
        ),
        (
            NOW,
            tool(
                "read_tool_output",
                json!({ "outputId": "out-1", "offset": starts_at }),
            ),
        ),
        (
            NOW,
            tool(
                "read_tool_output",
                json!({ "outputId": "out-7", "offset": 0 }),
            ),
        ),
        (NOW, Reply::Says("**Summary** — the list timed out [C2].")),
    ]));
    let run = shop.investigation().await?;
    shop.work_on(Some(run), &model, &no_limits()).await?;

    let asked = model.asked();
    let offered: Vec<&str> = asked[0]
        .tools
        .iter()
        .flatten()
        .map(|tool| tool.name.as_str())
        .collect();
    assert!(offered.contains(&"read_tool_output"), "{offered:?}");
    let answers = told(&model);
    assert!(
        !answers[0].contains("the last page timed out")
            && answers[0].contains("read_tool_output with outputId=\"out-1\" and offset=40000")
            && answers[0].contains(&format!("kubectl's stderr starts at offset {starts_at}.")),
        "{}",
        answers[0]
    );
    assert!(
        answers[1].contains("[stderr]\nError from server: the last page timed out")
            && answers[1].contains("[End of output.]"),
        "{}",
        answers[1]
    );
    // One that is not there is said not to be, and ends nothing.
    assert!(answers[2].contains("out-7"), "{}", answers[2]);

    let (lines, all) = activity_of(&pool, run).await?;
    let label = lines[1].1.clone().unwrap_or_default();
    assert!(
        label.starts_with("kubectl get pods -A on cluster \"prod\" (characters "),
        "{label}"
    );
    assert!(!all.contains("the last page timed out"), "{all}");
    let report = shop.report().await?.ok_or("a report is posted")?;
    assert!(
        report.contains("- **[C1]** kubectl get pods -A on cluster \"prod\" — kubectl returned an error\n- **[C2]** kubectl get pods -A on cluster \"prod\" (characters "),
        "{report}"
    );
    Ok(())
}

/// The access the AI agent page of `table` shows: whether a command worked, and the last error.
async fn access_of(
    pool: &PgPool,
    table: &str,
    id: Uuid,
) -> Result<(bool, Option<String>), sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT "aiAccessLastVerifiedAt" IS NOT NULL, "aiAccessLastError" FROM "{table}" WHERE "_id" = $1"#
    )))
    .bind(id)
    .fetch_one(pool)
    .await
}

/// "Last command error" on the page of a cluster's or resource's AI agent follows every command
/// a run sends there: the access that fails is written there, the one that works clears it, and
/// a command that is about something that is gone says nothing of the access.
#[tokio::test]
async fn the_agents_page_follows_every_command_of_a_run() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let shop = Shop::new(pool.clone()).await?;
    let prod = cluster(&pool, shop.project, "prod").await?;
    let web = docker_host(&pool, shop.project, "web-1").await?;
    let cannot_connect = "[stderr]\nCannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?";
    play_agents(
        &pool,
        &[
            ("%made-up-pod%", Does::Run(1, NOT_FOUND.to_string())),
            ("%events%", Does::Run(1, FORBIDDEN.to_string())),
            (
                "docker container inspect gone",
                Does::Run(1, "[stderr]\nError: No such container: gone".to_string()),
            ),
            ("docker info", Does::Run(1, cannot_connect.to_string())),
            ("%", prints(PODS)),
        ],
    )
    .await?;
    let run = shop.investigation().await?;
    let tools = tools_of(&shop, run);
    let exit_code = Some("Exit code 1".to_string());
    for (table, id, commands) in [
        (
            "KubernetesCluster",
            prod,
            [
                "kubectl get pod made-up-pod -n shop",
                "kubectl get events -n shop",
                "kubectl get pods -n shop",
            ],
        ),
        (
            "DockerHost",
            web,
            [
                "docker container inspect gone",
                "docker info",
                "docker ps -a",
            ],
        ),
    ] {
        let [of_something_gone, without_access, that_works] = commands;
        for (command, shown) in [
            (of_something_gone, (false, None)),
            (without_access, (false, exit_code.clone())),
            // Nothing new of the access: the error stands.
            (of_something_gone, (false, exit_code.clone())),
            (that_works, (true, None)),
            (of_something_gone, (true, None)),
        ] {
            let call = if table == "DockerHost" {
                docker(id, command)
            } else {
                kubectl(id, command)
            };
            let told = answer(&tools, &shop, call).await?;
            assert!(told.success, "{command}: {told:?}");
            assert_eq!(access_of(&pool, table, id).await?, shown, "{command}");
        }
    }
    Ok(())
}
