//! A fix of commands a person approved: run one after the other by the cluster's AI agent, judged
//! by its incident's monitor, and undone, the last command first, when it did not help - unless
//! the cluster had put it back by itself. The agent is a task that takes jobs as the real one
//! does, a command at a time from `RunnerJob`, and answers for one deployment.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration as StdDuration;

use chrono::{DateTime, Duration, Utc};
use ou_ai::auto_remediation::approved_plan::run_approved_plan;
use ou_ai::auto_remediation::verifier::{verify_remediations, VerificationReport};
use ou_model_hooks::feed::{GREEN_500, RED_500};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::support::{Entry, TestResult, World};

/// How the agent answers a command: what it exits with, and what it prints.
pub(crate) type Answers = HashMap<&'static str, (i32, &'static str)>;

/// A cluster and its AI agent, taking commands while it is kept.
pub(crate) struct Cluster {
    pub(crate) id: Uuid,
    agent_id: Uuid,
    ran: Arc<Mutex<Vec<String>>>,
    /// Its one deployment, "checkout", which Argo CD declares with two replicas.
    deployment: Arc<Mutex<Value>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Cluster {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Cluster {
    /// The cluster "prod" of `world`, whose fixes run in `mode`, and its agent, which answers
    /// each command with `answers`, else that it did it.
    pub(crate) async fn new(world: &World, mode: &str, answers: Answers) -> TestResult<Self> {
        let id: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "KubernetesCluster" (version, "projectId", name, slug,
                   "clusterIdentifier", "aiRemediationMode")
               VALUES (1, $1, 'prod', 'prod', 'prod', $2) RETURNING "_id""#,
        )
        .bind(world.project_id)
        .bind(mode)
        .fetch_one(&world.pool)
        .await?;
        let agent_id: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "KubernetesAiAgent" (version, "projectId", "kubernetesClusterId",
                   "connectionStatus", "lastAliveAt")
               VALUES (1, $1, $2, 'connected', now()) RETURNING "_id""#,
        )
        .bind(world.project_id)
        .bind(id)
        .fetch_one(&world.pool)
        .await?;
        let ran = Arc::new(Mutex::new(Vec::new()));
        let deployment = Arc::new(Mutex::new(json!({
            "kind": "Deployment",
            "metadata": {
                "name": "checkout",
                "annotations": {
                    "argocd.argoproj.io/tracking-id": "shop:apps/Deployment:shop/checkout"
                }
            },
            "spec": { "replicas": 2 }
        })));
        let task = tokio::spawn(work(
            world.pool.clone(),
            agent_id,
            ran.clone(),
            deployment.clone(),
            answers,
        ));
        Ok(Self {
            id,
            agent_id,
            ran,
            deployment,
            task,
        })
    }

    /// Argo CD applies git again: the deployment has the two replicas it declares.
    pub(crate) fn sync(&self) {
        self.deployment.lock()["spec"]["replicas"] = json!(2);
    }

    /// The changes the agent made, the first first.
    pub(crate) fn ran(&self) -> Vec<String> {
        self.ran.lock().clone()
    }

    pub(crate) fn command(&self, sequence: i64, command: &str, undo: Option<&str>) -> Value {
        json!({
            "sequence": sequence,
            "stepType": "Kubectl",
            "runnerId": self.agent_id.to_string(),
            "runnerNameSnapshot": "Kubernetes AI agent",
            "kubernetesClusterId": self.id.to_string(),
            "kubernetesClusterNameSnapshot": "prod",
            "kubectlTier": "SafeWrite",
            "command": command,
            "timeoutInMs": 20000,
            "rationale": "Checkout stopped answering.",
            "expectedEffect": "Fresh pods answer.",
            "rollbackCommand": undo,
            "policyVerdict": "RequiresApproval",
            "wasAutoExecuted": false
        })
    }
}

/// Takes the agent's jobs one at a time and answers them, until it is stopped: a read with the
/// deployment as it is, a change by making it.
async fn work(
    pool: PgPool,
    agent: Uuid,
    ran: Arc<Mutex<Vec<String>>>,
    deployment: Arc<Mutex<Value>>,
    answers: Answers,
) {
    loop {
        let job: Result<Option<(Uuid, String)>, sqlx::Error> = sqlx::query_as(
            r#"UPDATE "RunnerJob" SET "status" = 'Running', "claimedAt" = now(),
                   "startedAt" = now(), "leaseExpiresAt" = now() + interval '1 minute'
               WHERE "_id" = (SELECT "_id" FROM "RunnerJob"
                              WHERE "targetKubernetesAiAgentId" = $1 AND "status" = 'Pending'
                              ORDER BY "createdAt" LIMIT 1)
               RETURNING "_id", "script""#,
        )
        .bind(agent)
        .fetch_optional(&pool)
        .await;
        let Ok(Some((id, command))) = job else {
            tokio::time::sleep(StdDuration::from_millis(50)).await;
            continue;
        };
        let (exit_code, output) = if command.starts_with("kubectl get ") {
            (0, format!("[stdout]\n{}", deployment.lock()))
        } else {
            let replicas = command
                .split_once("--replicas=")
                .and_then(|(_, rest)| rest.split(' ').next()?.parse::<i64>().ok());
            if let Some(replicas) = replicas {
                deployment.lock()["spec"]["replicas"] = json!(replicas);
            }
            let answer = answers.get(command.as_str()).copied();
            ran.lock().push(command);
            let (exit_code, output) = answer.unwrap_or((0, "done"));
            (exit_code, output.to_string())
        };
        let status = if exit_code == 0 {
            "Succeeded"
        } else {
            "Failed"
        };
        let answered = sqlx::query(
            r#"UPDATE "RunnerJob" SET "status" = $2, "exitCode" = $3, "output" = $4,
                   "errorMessage" = $5, "completedAt" = now()
               WHERE "_id" = $1"#,
        )
        .bind(id)
        .bind(status)
        .bind(exit_code)
        .bind(&output)
        .bind((exit_code != 0).then(|| format!("Exit code {exit_code}: {output}")))
        .execute(&pool)
        .await;
        assert!(answered.is_ok(), "{answered:?}");
    }
}

const RESTART: &str = "kubectl rollout restart deployment/checkout -n shop";
pub(crate) const SCALE: &str = "kubectl scale deployment/checkout --replicas=4 -n shop";
pub(crate) const SCALE_BACK: &str = "kubectl scale deployment/checkout --replicas=2 -n shop";
const UNDO_RESTART: &str = "kubectl rollout undo deployment/checkout -n shop";

/// The fix of the incident with `commands`, as the OneUptime AI run that composed it proposed
/// it and a person approved it a moment ago.
pub(crate) async fn approved(world: &World, commands: &[Value]) -> TestResult<Uuid> {
    Ok(sqlx::query_scalar(
        r#"WITH run AS (
               INSERT INTO "AIRun" (version, "projectId", "runType", status, "attemptCount",
                   "handedBackCount", "triggeredByIncidentId", "completedAt")
               VALUES (1, $1, 'RemediationExecution', 'Completed', 1, 0, $2, now())
               RETURNING "_id"
           )
           INSERT INTO "AutoRemediationSuggestion" (version, "projectId", "incidentId", "status",
               "executionMode", "suggestionType", "commandPlan", "approvedAt",
               "verificationStatus", "verificationWindowMinutes", "verificationDeadlineAt",
               "aiRunId")
           SELECT 1, $1, $2, 'Approved', 'Suggest', 'CommandPlan', $3, now(), 'Pending', 15,
                  now() + interval '15 minutes', run."_id"
           FROM run
           RETURNING "_id""#,
    )
    .bind(world.project_id)
    .bind(world.incident_id)
    .bind(json!({ "commands": commands }))
    .fetch_one(&world.pool)
    .await?)
}

async fn sweep(world: &World, now: DateTime<Utc>) -> TestResult<VerificationReport> {
    Ok(verify_remediations(&world.services, now, &|| true).await?)
}

/// How the commands of the fix `id`, or their undos, stand.
async fn stand(world: &World, id: Uuid, of: &str) -> TestResult<Vec<Value>> {
    let fix = world.fix(id).await?;
    let commands = fix["commandPlan"]["commands"].as_array().cloned();
    Ok(commands
        .unwrap_or_default()
        .iter()
        .map(|command| command[of]["status"].clone())
        .collect())
}

#[tokio::test]
async fn an_approved_fix_runs_its_commands_one_after_the_other() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let monitor = world.monitor_down().await?;
    let cluster = Cluster::new(&world, "RequireApproval", Answers::new()).await?;
    let commands = [
        cluster.command(1, SCALE, Some(SCALE_BACK)),
        cluster.command(2, RESTART, None),
    ];
    let fix_id = approved(&world, &commands).await?;

    run_approved_plan(&world.services, fix_id).await;
    assert_eq!(cluster.ran(), [SCALE, RESTART]);
    let plan = world.fix(fix_id).await?["commandPlan"].take();
    assert_eq!(plan["executionStatus"], json!("Completed"));
    let first = &plan["commands"][0]["execution"];
    assert_eq!(first["status"], json!("Succeeded"));
    assert_eq!(
        (&first["exitCode"], &first["output"]),
        (&json!(0), &json!("done"))
    );
    assert!(first["runnerJobId"].is_string() && first["startedAt"].is_string());

    let said = world.incident_feed().await?;
    let last = said.last().cloned();
    assert_eq!(
        last,
        Some(Entry {
            event_type: "AutoRemediation".to_string(),
            markdown: "⚡ **Approved AI command plan executed** (2 command(s)). Verification is watching the monitors for recovery.".to_string(),
            color: GREEN_500.to_string(),
        })
    );
    // Approved twice, or run again after a restart: it runs once.
    run_approved_plan(&world.services, fix_id).await;
    assert_eq!(cluster.ran().len(), 2);

    world.bring_up(monitor).await?;
    // Argo CD declares the replica count the fix changed: a monitor that recovered right after it
    // proves nothing until its window ends.
    assert_eq!(sweep(&world, Utc::now()).await?.waiting, 1);
    assert_eq!(
        sweep(&world, Utc::now() + Duration::minutes(16))
            .await?
            .verified,
        1
    );
    // It helped: nothing is undone.
    assert_eq!(cluster.ran().len(), 2);
    Ok(())
}

#[tokio::test]
async fn a_command_that_failed_stops_the_rest_and_what_ran_is_undone() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    world.monitor_down().await?;
    let answers = Answers::from([(RESTART, (1, "Error from server (NotFound)"))]);
    let cluster = Cluster::new(&world, "RequireApproval", answers).await?;
    let commands = [
        cluster.command(1, SCALE, Some(SCALE_BACK)),
        cluster.command(2, RESTART, Some(UNDO_RESTART)),
        cluster.command(3, RESTART, Some(UNDO_RESTART)),
    ];
    let fix_id = approved(&world, &commands).await?;

    run_approved_plan(&world.services, fix_id).await;
    assert_eq!(cluster.ran(), [SCALE, RESTART]);
    assert_eq!(
        stand(&world, fix_id, "execution").await?,
        [json!("Succeeded"), json!("Failed"), json!("Skipped")]
    );
    let told = world.channels.posted();
    assert_eq!(
        told.last().map(|message| message.markdown.as_str()),
        Some("⚠️ **Approved AI command plan did not complete** — command 2 failed: Exit code 1: Error from server (NotFound); the remaining commands were skipped. Review the per-command output on the suggestion. Verification will judge (and roll back) what ran.")
    );

    assert_eq!(sweep(&world, Utc::now()).await?.failed, 1);
    // Only the command that did something is undone.
    assert_eq!(cluster.ran(), [SCALE, RESTART, SCALE_BACK]);
    assert_eq!(
        stand(&world, fix_id, "rollbackExecution").await?,
        [json!("Succeeded"), json!(null), json!(null)]
    );
    let fix = world.fix(fix_id).await?;
    assert_eq!(fix["commandPlan"]["rollbackStatus"], json!("Completed"));
    assert_eq!(
        fix["verificationNote"],
        json!("The AI command plan did not complete — a command failed. Rollback completed: 1 command(s) undone.")
    );
    let said = world.incident_feed().await?;
    assert_eq!(
        said.last().map(|entry| (entry.markdown.as_str(), entry.color.as_str())),
        Some((
            "↩️ **Auto-remediation rolled back** — the executed commands' rollback commands ran after verification failed. Escalation continues as normal.",
            GREEN_500
        ))
    );
    Ok(())
}

#[tokio::test]
async fn a_fix_that_did_not_help_is_undone_the_last_command_first() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    world.monitor_down().await?;
    let cluster = Cluster::new(&world, "RequireApproval", Answers::new()).await?;
    let commands = [
        cluster.command(1, SCALE, Some(SCALE_BACK)),
        cluster.command(2, RESTART, Some(UNDO_RESTART)),
    ];
    let fix_id = approved(&world, &commands).await?;
    run_approved_plan(&world.services, fix_id).await;

    let after_its_window = Utc::now() + Duration::minutes(16);
    assert_eq!(sweep(&world, after_its_window).await?.failed, 1);
    assert_eq!(cluster.ran(), [SCALE, RESTART, UNDO_RESTART, SCALE_BACK]);
    // Undone once.
    assert_eq!(
        sweep(&world, after_its_window + Duration::minutes(15)).await?,
        VerificationReport::default()
    );
    assert_eq!(cluster.ran().len(), 4);
    Ok(())
}

#[tokio::test]
async fn an_undo_the_cluster_no_longer_allows_is_left_for_a_person() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    world.monitor_down().await?;
    let cluster = Cluster::new(&world, "RequireApproval", Answers::new()).await?;
    let image = "kubectl set image deployment/checkout app=shop:2 -n shop";
    let image_back = "kubectl set image deployment/checkout app=shop:1 -n shop";
    let commands = [
        cluster.command(1, image, Some(image_back)),
        cluster.command(2, RESTART, Some(UNDO_RESTART)),
    ];
    let fix_id = approved(&world, &commands).await?;
    run_approved_plan(&world.services, fix_id).await;
    assert_eq!(cluster.ran(), [image, RESTART]);

    let after_its_window = Utc::now() + Duration::minutes(16);
    assert_eq!(sweep(&world, after_its_window).await?.failed, 1);
    // A safe change is undone; an image is changed only where somebody lets it.
    assert_eq!(cluster.ran(), [image, RESTART, UNDO_RESTART]);
    let fix = world.fix(fix_id).await?;
    assert_eq!(fix["commandPlan"]["rollbackStatus"], json!("Failed"));
    let left = &fix["commandPlan"]["commands"][0]["rollbackExecution"];
    assert_eq!(left["status"], json!("Skipped"));
    let why = left["errorMessage"].as_str().unwrap_or_default();
    assert!(
        why.starts_with("Rollback not run: cluster \"prod\" no longer allows this change unattended (its AI remediation mode is now RequireApproval): Requires human approval: ")
            && why.ends_with(&format!(". Undo it manually: {image_back}")),
        "{why}"
    );
    let told = world.channels.posted();
    let last = told
        .last()
        .map(|message| message.markdown.clone())
        .unwrap_or_default();
    assert!(
        last.starts_with("⚠️ **Auto-remediation rollback was not run for 1 command(s)** — the cluster no longer allows them unattended")
            && last.contains(image_back),
        "{last}"
    );
    Ok(())
}

#[tokio::test]
async fn nothing_runs_on_a_cluster_whose_fixes_were_turned_off() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    world.monitor_down().await?;
    let cluster = Cluster::new(&world, "Disabled", Answers::new()).await?;
    let fix_id = approved(&world, &[cluster.command(1, RESTART, None)]).await?;

    run_approved_plan(&world.services, fix_id).await;

    assert_eq!(cluster.ran(), Vec::<String>::new());
    let fix = world.fix(fix_id).await?;
    assert_eq!(
        fix["commandPlan"]["commands"][0]["execution"]["errorMessage"],
        json!("Refused at execution time: cluster \"prod\" no longer allows AI remediation (AI fixes are turned off for it).")
    );
    let changes: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "RunnerJob" WHERE origin = 'AiRemediation'"#)
            .fetch_one(&world.pool)
            .await?;
    assert_eq!(changes, 0);
    let said = world.incident_feed().await?;
    assert_eq!(said.last().map(|entry| entry.color.as_str()), Some(RED_500));
    Ok(())
}

#[tokio::test]
async fn an_undo_a_restart_cut_short_is_taken_up_and_run_once() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    world.monitor_down().await?;
    let cluster = Cluster::new(&world, "RequireApproval", Answers::new()).await?;
    let commands = [
        cluster.command(1, SCALE, Some(SCALE_BACK)),
        cluster.command(2, RESTART, Some(UNDO_RESTART)),
    ];
    let fix_id = approved(&world, &commands).await?;
    run_approved_plan(&world.services, fix_id).await;
    // The server stopped after it handed the first undo over: the agent did it, and nobody
    // wrote that down.
    let job: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "RunnerJob" (version, "projectId", "stepId", status, "stepType", origin,
               script, "timeoutInMs", "claimDeadlineAt", "autoRemediationSuggestionId",
               "exitCode", "completedAt")
           VALUES (1, $1, 'ai-rollback-2', 'Succeeded', 'Kubectl', 'AiRemediation', $2, 20000,
                   now(), $3, 0, now())
           RETURNING "_id""#,
    )
    .bind(world.project_id)
    .bind(UNDO_RESTART)
    .bind(fix_id)
    .fetch_one(&world.pool)
    .await?;
    sqlx::query(
        r#"UPDATE "AutoRemediationSuggestion"
           SET "verificationStatus" = 'Failed', "verificationNote" = 'It did not help.',
               "verificationCompletedAt" = now() - interval '12 minutes',
               "commandPlan" = jsonb_set(jsonb_set("commandPlan", '{rollbackHeartbeatAt}', $2),
                   '{commands,1,rollbackExecution}', $3)
           WHERE "_id" = $1"#,
    )
    .bind(fix_id)
    .bind(json!((Utc::now() - Duration::minutes(5)).to_rfc3339()))
    .bind(json!({ "status": "Pending" }))
    .execute(&world.pool)
    .await?;

    // It showed a sign of life five minutes ago: it may still be at work.
    sweep(&world, Utc::now()).await?;
    assert_eq!(cluster.ran(), [SCALE, RESTART]);
    // It did not since.
    sweep(&world, Utc::now() + Duration::minutes(6)).await?;
    assert_eq!(cluster.ran(), [SCALE, RESTART, SCALE_BACK]);
    let fix = world.fix(fix_id).await?;
    assert_eq!(fix["commandPlan"]["rollbackStatus"], json!("Completed"));
    assert_eq!(
        fix["commandPlan"]["commands"][1]["rollbackExecution"]["runnerJobId"],
        json!(job.to_string())
    );
    assert_eq!(
        fix["verificationNote"],
        json!("It did not help. Rollback completed: 2 command(s) undone.")
    );
    Ok(())
}

#[tokio::test]
async fn a_change_argo_cd_put_back_did_not_hold_and_is_not_undone() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let monitor = world.monitor_down().await?;
    let cluster = Cluster::new(&world, "RequireApproval", Answers::new()).await?;
    let fix_id = approved(&world, &[cluster.command(1, SCALE, Some(SCALE_BACK))]).await?;
    run_approved_plan(&world.services, fix_id).await;

    // Who declares the deployment, and what the command changed on it, are kept to be watched.
    let command = world.fix(fix_id).await?["commandPlan"]["commands"][0].take();
    assert_eq!(command["gitOps"]["controller"], json!("ArgoCD"));
    assert_eq!(command["gitOps"]["putsBack"], json!(true));
    assert_eq!(
        command["revertWatch"]["fields"],
        json!([{ "path": "spec.replicas", "before": "2", "after": "4" }])
    );

    // The service is back, and the change still stands: Argo CD may yet take it away.
    world.bring_up(monitor).await?;
    let now = Utc::now();
    assert_eq!(sweep(&world, now + Duration::minutes(3)).await?.waiting, 1);
    cluster.sync();
    assert_eq!(sweep(&world, now + Duration::minutes(8)).await?.failed, 1);

    let said = world.incident_feed().await?;
    let verification = said
        .iter()
        .find(|entry| entry.markdown.contains("verification:**"))
        .map(|entry| entry.markdown.as_str());
    assert_eq!(
        verification,
        Some("⚠️ **Auto-remediation verification:** The fix did not hold: Argo CD Application \"shop\" declares deployment/checkout and put back what \"kubectl scale deployment/checkout --replicas=4 -n shop\" changed (spec.replicas (4 → back to 2)); verification found it back about 8 minutes after the fix ran. A kubectl change of what it declares cannot last there: the lasting fix is the same change in git (the manifest, Helm values or Kustomize overlay it is built from). Escalation continues as normal.")
    );
    // Undoing it now could start it over.
    assert_eq!(cluster.ran(), [SCALE]);
    let plan = world.fix(fix_id).await?["commandPlan"].take();
    assert_eq!(plan["rollbackStatus"], json!("NotApplicable"));
    assert_eq!(
        plan["commands"][0]["revertWatch"]["putBackFields"],
        json!(["spec.replicas"])
    );
    Ok(())
}
