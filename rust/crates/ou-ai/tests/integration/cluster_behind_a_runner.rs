//! A cluster whose Kubernetes agent was installed by an older chart (#18365): no Kubernetes AI
//! agent runs there, but the Runner that chart put in the cluster does. What runs kubectl on the
//! cluster's page and for a fix runs it for an investigation and for a person who asks as well,
//! and is named for what it is. One that is away, that takes no command of OneUptime AI, or that
//! is of another cluster is sent none, and the model is told why.

use std::sync::Arc;

use ou_ai::*;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::commands_of_a_run::{
    ai_service, answer, kubectl, no_limits, play_agents, prints, queued, told, tools_of, Does, NOW,
    PODS,
};
use crate::runs_a_limit_stops::{Failure, Reply, Scripted, Shop};

type TestResult = Result<(), Failure>;

/// The cluster `prod` of the project, where its incidents are, and the Runner in it.
pub(crate) async fn cluster_with_a_runner(
    pool: &PgPool,
    project: Uuid,
) -> Result<(Uuid, Uuid), sqlx::Error> {
    ai_service(pool, project).await?;
    let runner: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Runner" (version, "projectId", name, slug, key, "connectionStatus",
               "lastAlive", "canRunAiCommands", "hostInfo")
           VALUES (1, $1, 'kubernetes-agent/prod', 'prod', $2, 'connected', now(), TRUE, $3)
           RETURNING "_id""#,
    )
    .bind(project)
    .bind(Uuid::new_v4().to_string())
    .bind(json!({ "kubernetes": { "inCluster": true, "clusterIdentifier": "prod" } }))
    .fetch_one(pool)
    .await?;
    let cluster: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "KubernetesCluster" (version, "projectId", name, slug, "clusterIdentifier",
               "aiAccessRunnerId")
           VALUES (1, $1, 'prod', 'prod', 'prod', $2) RETURNING "_id""#,
    )
    .bind(project)
    .bind(runner)
    .fetch_one(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentKubernetesCluster" ("incidentId", "kubernetesClusterId")
           SELECT "_id", $2 FROM "Incident" WHERE "projectId" = $1"#,
    )
    .bind(project)
    .bind(cluster)
    .execute(pool)
    .await?;
    Ok((cluster, runner))
}

/// Whom each command was sent to: a Runner, or a Kubernetes AI agent.
pub(crate) async fn sent_to(
    pool: &PgPool,
) -> Result<Vec<(Option<Uuid>, Option<Uuid>)>, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "targetAgentId", "targetKubernetesAiAgentId" FROM "RunnerJob"
            ORDER BY "createdAt""#,
    )
    .fetch_all(pool)
    .await
}

/// The question a run began with.
fn question(model: &Scripted) -> String {
    let asked = model.asked();
    let messages = asked.iter().flat_map(|request| &request.messages);
    let mut questions = messages.filter(|message| message.role == MessageRole::User);
    let question = questions.next();
    question.map_or_else(String::new, |message| message.content.clone())
}

#[tokio::test]
async fn an_investigation_reads_a_cluster_through_the_runner_in_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let shop = Shop::new(pool.clone()).await?;
    let (prod, runner) = cluster_with_a_runner(&pool, shop.project).await?;
    play_agents(&pool, &[("%", prints(PODS))]).await?;
    let model = Arc::new(Scripted::new(vec![
        (
            NOW,
            Reply::Tools(vec![
                ("list_command_targets", json!({})),
                kubectl(prod, "kubectl get pods -n shop"),
            ]),
        ),
        (NOW, Reply::Says("**Summary** — checkout restarts [C2].")),
    ]));
    let run = shop.investigation().await?;
    shop.work_on(Some(run), &model, &no_limits()).await?;

    let question = question(&model);
    assert!(
        question.contains("kubectl READ access available via run_kubectl (in-cluster Runner)"),
        "{question}"
    );
    let answers = told(&model);
    assert!(
        answers[0].contains("kubernetes-agent/prod") && answers[0].contains(&prod.to_string()),
        "{answers:?}"
    );
    assert!(answers[1].contains(PODS), "{answers:?}");
    assert_eq!(sent_to(&pool).await?, [(Some(runner), None)]);
    let report = shop.report().await?.ok_or("a report is posted")?;
    let evidence = "- **[C2]** kubectl get pods -n shop on cluster \"prod\" — succeeded";
    assert!(report.contains(evidence), "{report}");
    Ok(())
}

#[tokio::test]
async fn a_runner_that_does_not_answer_is_named_and_asked_once() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let shop = Shop::new(pool.clone()).await?;
    let (prod, _) = cluster_with_a_runner(&pool, shop.project).await?;
    play_agents(&pool, &[("%", Does::Nothing)]).await?;
    let model = Arc::new(Scripted::new(vec![
        (
            NOW,
            Reply::Tools(vec![
                kubectl(prod, "kubectl get pods -n shop"),
                kubectl(prod, "kubectl get nodes"),
                ("list_command_targets", json!({})),
            ]),
        ),
        (NOW, Reply::Says("**Summary** — nothing was seen.")),
    ]));
    let run = shop.investigation().await?;
    shop.work_on(Some(run), &model, &no_limits()).await?;

    assert_eq!(queued(&pool).await?, ["kubectl get pods -n shop"]);
    let answers = told(&model);
    assert_eq!(answers.len(), 3);
    for (answer, said) in answers.iter().zip([
        "The command was NOT run on cluster \"prod\": its Runner did not pick up \"kubectl get pods -n shop\" within 60s",
        "The Runner of cluster \"prod\" did not pick up an earlier command within 60s",
        "its Runner did not pick up an earlier command. Do not call run_kubectl on it again.",
    ]) {
        assert!(answer.contains(said), "{said}\n{answer}");
        assert!(!answer.contains("Kubernetes AI agent"), "{answer}");
    }
    Ok(())
}

/// The Kubernetes AI agent of the newer chart takes over as it connects, and the Runner again
/// where the chart is rolled back and the agent is gone.
#[tokio::test]
async fn the_agent_of_a_newer_chart_goes_before_the_runner() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let shop = Shop::new(pool.clone()).await?;
    let (prod, runner) = cluster_with_a_runner(&pool, shop.project).await?;
    play_agents(&pool, &[("%", prints(PODS))]).await?;
    let agent: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "KubernetesAiAgent" (version, "projectId", "kubernetesClusterId",
               "connectionStatus", "lastAliveAt")
           VALUES (1, $1, $2, 'connected', now()) RETURNING "_id""#,
    )
    .bind(shop.project)
    .bind(prod)
    .fetch_one(&pool)
    .await?;
    let tools = tools_of(&shop, shop.investigation().await?);
    let ask = || kubectl(prod, "kubectl get pods -n shop");
    assert!(answer(&tools, &shop, ask()).await?.success);
    sqlx::query(r#"UPDATE "KubernetesAiAgent" SET "connectionStatus" = 'disconnected'"#)
        .execute(&pool)
        .await?;
    assert!(answer(&tools, &shop, ask()).await?.success);
    assert_eq!(
        sent_to(&pool).await?,
        [(None, Some(agent)), (Some(runner), None)]
    );
    Ok(())
}

/// What a Runner says of itself, and what is said of its cluster then.
struct NotServed {
    /// What is changed of it.
    but: &'static str,
    /// Its name.
    name: &'static str,
    host: Value,
    /// Why nothing of the cluster is looked at, to the model.
    why: &'static str,
    /// The same to one that asks for a command all the same.
    refusal: &'static str,
}

#[tokio::test]
async fn a_runner_that_cannot_serve_the_cluster_is_sent_nothing_and_the_model_is_told_why(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let shop = Shop::new(pool.clone()).await?;
    let (prod, _) = cluster_with_a_runner(&pool, shop.project).await?;
    play_agents(&pool, &[("%", prints(PODS))]).await?;
    let of = |cluster: &str| json!({ "kubernetes": { "inCluster": true, "clusterIdentifier": cluster } });
    let not_its_own = "No connected Kubernetes AI Agent is currently online for this cluster. The Runner selected for it is not the one in this cluster, so OneUptime AI does not use it.";
    for case in [
        NotServed {
            but: r#""connectionStatus" = 'disconnected'"#,
            name: "kubernetes-agent/prod",
            host: of("prod"),
            why: "The previous in-cluster Runner is offline",
            refusal: "The previous in-cluster Runner is offline.",
        },
        // It stopped without a word.
        NotServed {
            but: r#""lastAlive" = now() - interval '10 minutes'"#,
            name: "kubernetes-agent/prod",
            host: of("prod"),
            why: "The previous in-cluster Runner is offline",
            refusal: "The previous in-cluster Runner is offline.",
        },
        NotServed {
            but: r#""canRunAiCommands" = FALSE"#,
            name: "kubernetes-agent/prod",
            host: of("prod"),
            why: "The Runner does not accept AI commands",
            refusal: "The Runner does not accept AI commands.",
        },
        NotServed {
            but: "version = version",
            name: "kubernetes-agent/prod",
            host: json!({}),
            why: "The previous in-cluster Runner has not reported this cluster",
            refusal: "The previous in-cluster Runner has not reported this cluster.",
        },
        // It is in another cluster, whatever it is called.
        NotServed {
            but: "version = version",
            name: "kubernetes-agent/prod",
            host: of("staging"),
            why: "The Kubernetes AI agent is not connected",
            refusal: not_its_own,
        },
        NotServed {
            but: "version = version",
            name: "kubernetes-agent/staging",
            host: of("staging"),
            why: "The Kubernetes AI agent is not connected",
            refusal: not_its_own,
        },
        // It is in none.
        NotServed {
            but: "version = version",
            name: "deploys",
            host: json!({}),
            why: "The Kubernetes AI agent is not connected",
            refusal: not_its_own,
        },
    ] {
        let sql = format!(
            r#"UPDATE "Runner" SET "connectionStatus" = 'connected', "lastAlive" = now(),
                   "canRunAiCommands" = TRUE;
               UPDATE "Runner" SET {};"#,
            case.but
        );
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(&pool)
            .await?;
        sqlx::query(r#"UPDATE "Runner" SET name = $1, "hostInfo" = $2"#)
            .bind(case.name)
            .bind(&case.host)
            .execute(&pool)
            .await?;
        let told_of = format!("{} {} {}", case.name, case.but, case.host);

        // An investigation is told so at its start, and refused a command it asks for.
        let model = Arc::new(Scripted::new(vec![
            (NOW, Reply::Tools(vec![kubectl(prod, "kubectl get pods")])),
            (NOW, Reply::Says("**Summary** — nothing was seen.")),
        ]));
        let run = shop.investigation().await?;
        shop.work_on(Some(run), &model, &no_limits()).await?;
        let question = question(&model);
        assert!(
            question.contains(&format!("NO kubectl access — {}", case.why)),
            "{told_of}\n{question}"
        );

        // So is whoever is offered commands on every cluster of the project.
        let tools = tools_of(&shop, run);
        let refused = answer(&tools, &shop, kubectl(prod, "kubectl get pods")).await?;
        assert!(
            !refused.success
                && refused.text.contains(&format!(
                    "The command could not be run on cluster \"prod\": {}",
                    case.refusal
                )),
            "{told_of}\n{}",
            refused.text
        );
        let targets = answer(&tools, &shop, ("list_command_targets", json!({}))).await?;
        assert!(
            !targets.text.contains(&prod.to_string()),
            "{told_of}\n{}",
            targets.text
        );
        assert!(queued(&pool).await?.is_empty(), "{told_of}");
    }
    Ok(())
}
